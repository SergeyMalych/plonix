//! The Android tools Plonix uses, in its own folder, downloaded from Google
//! the way Android Studio gets them: from the SDK repository's package lists
//! (`repository2-3.xml` and the system image list), each archive checked
//! against the SHA-1 the list gives, after the person accepts Google's
//! licence. Nothing needs Java, Android Studio or a command-line installer:
//! the emulator, `adb` and one Google APIs system image (the kind `adb root`
//! works on) are unpacked where the emulator expects them, and the virtual
//! device is two small text files.
//!
//! ```text
//! $PLONIX_HOME/tools/android/
//! ├── sdk/
//! │   ├── platform-tools/adb
//! │   ├── emulator/emulator
//! │   ├── platforms/                         (empty: the emulator looks for it)
//! │   └── system-images/android-34/google_apis/arm64-v8a/
//! └── avd/
//!     ├── Plonix.ini
//!     └── Plonix.avd/config.ini
//! ```

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;

use crate::chromium::{self, Progress, Stage};
use crate::paths::Home;

pub const REPO: &str = "https://dl.google.com/android/repository/";
pub const PACKAGES: &str = "https://dl.google.com/android/repository/repository2-3.xml";
pub const IMAGES: &str = "https://dl.google.com/android/repository/sys-img/google_apis/sys-img2-3.xml";

/// The Android version the Plonix device runs: Android 14, well understood
/// by Frida and with the certificate module Android uses from 14 on.
pub const API: u32 = 34;
pub const AVD: &str = "Plonix";
/// The console port the Plonix emulator listens on, so its serial is known.
pub const PORT: u16 = 5580;
pub const SERIAL: &str = "emulator-5580";

const MAX_LIST: u64 = 20 * 1024 * 1024;
const MAX_ARCHIVE: u64 = 4 * 1024 * 1024 * 1024;

pub fn root(home: &Home) -> PathBuf {
    home.tools_dir().join("android")
}
pub fn sdk_dir(home: &Home) -> PathBuf {
    root(home).join("sdk")
}
pub fn avd_dir(home: &Home) -> PathBuf {
    root(home).join("avd")
}

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

/// The `adb` to use: Plonix's own, else one from an Android SDK the person
/// has (ANDROID_HOME, ANDROID_SDK_ROOT or the usual places), else the PATH.
pub fn adb(home: &Home) -> Option<PathBuf> {
    let own = sdk_dir(home).join("platform-tools").join(exe("adb"));
    if own.is_file() {
        return Some(own);
    }
    for dir in user_sdks() {
        let p = dir.join("platform-tools").join(exe("adb"));
        if p.is_file() {
            return Some(p);
        }
    }
    which(&exe("adb"))
}

pub fn emulator(home: &Home) -> PathBuf {
    sdk_dir(home).join("emulator").join(exe("emulator"))
}

/// Android SDKs the person installed themselves.
fn user_sdks() -> Vec<PathBuf> {
    let mut out = vec![];
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(v) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            out.push(PathBuf::from(v));
        }
    }
    if let Some(h) = crate::paths::user_home() {
        out.push(h.join("Library/Android/sdk"));
        out.push(h.join("Android/Sdk"));
        out.push(h.join("AppData/Local/Android/Sdk"));
    }
    out
}

pub(crate) fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}

/// The system image's ABI for this computer: the emulator runs only images
/// built for the processor it runs on.
pub fn abi() -> Option<&'static str> {
    if cfg!(target_arch = "aarch64") {
        Some("arm64-v8a")
    } else if cfg!(target_arch = "x86_64") {
        Some("x86_64")
    } else {
        None
    }
}

fn host_os() -> &'static str {
    if cfg!(target_os = "macos") {
        "macosx"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    }
}

fn host_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") { "aarch64" } else { "x64" }
}

pub fn image_dir(home: &Home) -> Option<PathBuf> {
    Some(sdk_dir(home).join("system-images").join(format!("android-{API}")).join("google_apis").join(abi()?))
}

/// What is there and what is missing.
#[derive(Debug, Clone, Serialize)]
pub struct State {
    pub adb: bool,
    pub emulator: bool,
    pub image: bool,
    pub device: bool,
    /// The machine can run the emulator at all.
    pub supported: bool,
}

impl State {
    pub fn ready(&self) -> bool {
        self.adb && self.emulator && self.image && self.device
    }
}

pub fn state(home: &Home) -> State {
    let image = image_dir(home).is_some_and(|d| d.join("system.img").is_file());
    State {
        adb: sdk_dir(home).join("platform-tools").join(exe("adb")).is_file(),
        emulator: emulator(home).is_file(),
        image,
        device: avd_dir(home).join(format!("{AVD}.avd")).join("config.ini").is_file(),
        supported: abi().is_some(),
    }
}

/// One package to download, from Google's lists.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Archive {
    /// The SDK path, such as `platform-tools`.
    pub path: String,
    pub title: String,
    pub url: String,
    pub size: u64,
    pub sha1: String,
    pub license: String,
}

fn text<'a>(n: roxmltree::Node<'a, 'a>, tag: &str) -> Option<&'a str> {
    n.children().find(|c| c.tag_name().name() == tag).and_then(|c| c.text())
}

/// The stable archive of `path` for this computer, from a package list.
/// `base` is where the list's relative URLs start.
pub fn pick(xml: &str, path: &str, base: &str, os: &str, arch: &str) -> Result<Archive> {
    let doc = roxmltree::Document::parse_with_options(xml, roxmltree::ParsingOptions { allow_dtd: false, ..Default::default() }).context("reading Google's package list")?;
    for p in doc.descendants().filter(|n| n.tag_name().name() == "remotePackage" && n.attribute("path") == Some(path)) {
        let channel = p.children().find(|c| c.tag_name().name() == "channelRef").and_then(|c| c.attribute("ref")).unwrap_or("channel-0");
        if channel != "channel-0" {
            continue;
        }
        let title = text(p, "display-name").unwrap_or(path).trim().to_string();
        let license = p.children().find(|c| c.tag_name().name() == "uses-license").and_then(|c| c.attribute("ref")).unwrap_or_default().to_string();
        let Some(archives) = p.children().find(|c| c.tag_name().name() == "archives") else { continue };
        for a in archives.children().filter(|c| c.tag_name().name() == "archive") {
            if text(a, "host-os").is_some_and(|o| o != os) || text(a, "host-arch").is_some_and(|h| h != arch) {
                continue;
            }
            let Some(c) = a.children().find(|c| c.tag_name().name() == "complete") else { continue };
            let url = text(c, "url").unwrap_or_default().trim();
            let size: u64 = text(c, "size").and_then(|s| s.trim().parse().ok()).unwrap_or(0);
            let sha1 = c.children().find(|x| x.tag_name().name() == "checksum").and_then(|x| x.text()).unwrap_or_default().trim().to_ascii_lowercase();
            if url.is_empty() || sha1.len() != 40 || !sha1.chars().all(|c| c.is_ascii_hexdigit()) {
                continue;
            }
            if url.contains("..") || url.contains("://") && !url.starts_with("https://dl.google.com/") {
                bail!("refusing a download from outside Google's repository: {url}");
            }
            let url = if url.starts_with("https://") { url.to_string() } else { format!("{base}{url}") };
            return Ok(Archive { path: path.to_string(), title, url, size, sha1, license });
        }
    }
    bail!("Google's package list has no {path} for this computer")
}

/// A licence's text from a package list.
pub fn license(xml: &str, id: &str) -> Option<String> {
    let doc = roxmltree::Document::parse_with_options(xml, roxmltree::ParsingOptions { allow_dtd: false, ..Default::default() }).ok()?;
    doc.descendants().find(|n| n.tag_name().name() == "license" && n.attribute("id") == Some(id)).and_then(|n| n.text()).map(|t| t.trim().to_string())
}

fn fetch(url: &str) -> Result<String> {
    let agent = chromium::agent(url)?;
    let resp = chromium::get(&agent, url)?;
    let mut body = String::new();
    use std::io::Read;
    resp.into_reader().take(MAX_LIST).read_to_string(&mut body).context("reading Google's package list")?;
    Ok(body)
}

/// What a download would fetch, with the licences to accept first.
#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub archives: Vec<Archive>,
    pub licenses: Vec<(String, String)>,
    pub total: u64,
}

pub fn plan(home: &Home) -> Result<Plan> {
    let abi = abi().ok_or_else(|| anyhow!("the Android emulator needs a 64-bit Intel or ARM computer"))?;
    let st = state(home);
    let (packages, images) = (fetch(PACKAGES)?, fetch(IMAGES)?);
    let mut archives = vec![];
    if !st.adb {
        archives.push(pick(&packages, "platform-tools", REPO, host_os(), host_arch())?);
    }
    if !st.emulator {
        archives.push(pick(&packages, "emulator", REPO, host_os(), host_arch())?);
    }
    if !st.image {
        let base = IMAGES.rsplit_once('/').map(|(b, _)| format!("{b}/")).unwrap_or_default();
        archives.push(pick(&images, &format!("system-images;android-{API};google_apis;{abi}"), &base, host_os(), host_arch())?);
    }
    let mut licenses: Vec<(String, String)> = vec![];
    for a in &archives {
        if a.license.is_empty() || licenses.iter().any(|(id, _)| id == &a.license) {
            continue;
        }
        let t = license(&packages, &a.license).or_else(|| license(&images, &a.license)).unwrap_or_default();
        licenses.push((a.license.clone(), t));
    }
    let total = archives.iter().map(|a| a.size).sum();
    Ok(Plan { archives, licenses, total })
}

/// Where an archive's top folder goes in the SDK.
fn destination(home: &Home, a: &Archive) -> Result<PathBuf> {
    let sdk = sdk_dir(home);
    Ok(match a.path.as_str() {
        "platform-tools" => sdk.join("platform-tools"),
        "emulator" => sdk.join("emulator"),
        p if p.starts_with("system-images;") => {
            let parts: Vec<&str> = p.split(';').collect();
            if parts.len() != 4 || !parts[1].starts_with("android-") || parts.iter().any(|s| s.is_empty() || s.contains(['/', '\\']) || s.contains("..")) {
                bail!("unexpected package {p}");
            }
            sdk.join("system-images").join(parts[1]).join(parts[2]).join(parts[3])
        }
        p => bail!("unexpected package {p}"),
    })
}

/// Downloads and unpacks one archive into its place.
fn install_one(home: &Home, a: &Archive, p: &mut Progress, on: &dyn Fn(&Progress)) -> Result<()> {
    let dir = root(home);
    std::fs::create_dir_all(&dir)?;
    let id = std::process::id();
    let zip = dir.join(format!("download-{id}.zip"));
    let staging = dir.join(format!("unpack-{id}"));
    let result = (|| -> Result<()> {
        p.stage = Stage::Downloading;
        p.version = a.title.clone();
        on(p);
        let agent = chromium::agent(&a.url)?;
        let mut hash = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
        chromium::save(chromium::get(&agent, &a.url)?, &zip, MAX_ARCHIVE, p, on, &mut |c| hash.update(c))?;
        p.stage = Stage::Verifying;
        on(p);
        let got: String = hash.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
        if got != a.sha1 {
            bail!("{} does not match the checksum Google lists (expected {}, got {got}); nothing was installed", a.title, a.sha1);
        }
        p.stage = Stage::Unpacking;
        on(p);
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging)?;
        chromium::unzip(&zip, &staging)?;
        // Each archive holds one top folder (platform-tools/, emulator/, arm64-v8a/).
        let top: Vec<PathBuf> = std::fs::read_dir(&staging)?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
        let [top] = top.as_slice() else { bail!("{} did not unpack as expected", a.title) };
        chromium::unquarantine(top);
        let dest = destination(home, a)?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::rename(top, &dest).with_context(|| format!("putting {} in place", a.title))?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&zip);
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Writes the Plonix virtual device: a phone-sized Google APIs device.
pub fn create_device(home: &Home) -> Result<()> {
    let abi = abi().ok_or_else(|| anyhow!("this computer cannot run the Android emulator"))?;
    let avd = avd_dir(home);
    let dir = avd.join(format!("{AVD}.avd"));
    std::fs::create_dir_all(&dir)?;
    let arch = if abi == "arm64-v8a" { "arm64" } else { "x86_64" };
    let config = format!(
        "AvdId={AVD}\n\
         avd.ini.displayname=Plonix Android\n\
         avd.ini.encoding=UTF-8\n\
         PlayStore.enabled=false\n\
         abi.type={abi}\n\
         hw.cpu.arch={arch}\n\
         hw.cpu.ncore=4\n\
         hw.ramSize=4096\n\
         disk.dataPartition.size=8G\n\
         hw.lcd.width=1080\n\
         hw.lcd.height=2340\n\
         hw.lcd.density=420\n\
         hw.keyboard=yes\n\
         hw.mainKeys=no\n\
         hw.gpu.enabled=yes\n\
         hw.gpu.mode=auto\n\
         hw.audioInput=no\n\
         showDeviceFrame=no\n\
         fastboot.forceColdBoot=no\n\
         image.sysdir.1=system-images/android-{API}/google_apis/{abi}/\n\
         tag.id=google_apis\n\
         tag.display=Google APIs\n\
         target=android-{API}\n"
    );
    std::fs::write(dir.join("config.ini"), config)?;
    let ini = format!("avd.ini.encoding=UTF-8\npath={}\npath.rel=avd/{AVD}.avd\ntarget=android-{API}\n", dir.display());
    std::fs::write(avd.join(format!("{AVD}.ini")), ini)?;
    std::fs::create_dir_all(sdk_dir(home).join("platforms"))?;
    Ok(())
}

/// The setup in the background, for the screen to follow.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Setup {
    #[serde(flatten)]
    pub progress: Progress,
    /// Which archive, counted from 1, of how many.
    pub step: usize,
    pub steps: usize,
}

static SETUP: Mutex<Option<Setup>> = Mutex::new(None);

pub fn setup_progress() -> Setup {
    SETUP.lock().unwrap().clone().unwrap_or_default()
}

/// Downloads what is missing and writes the device, in the background.
pub fn start_setup(home: &Home) -> Setup {
    let mut job = SETUP.lock().unwrap();
    if job.as_ref().is_some_and(|s| s.progress.stage.busy()) {
        return job.clone().unwrap_or_default();
    }
    let first = Setup { progress: Progress { stage: Stage::Looking, ..Progress::default() }, step: 0, steps: 0 };
    *job = Some(first.clone());
    drop(job);
    let home = home.clone();
    let spawned = std::thread::Builder::new().name("android-setup".into()).spawn(move || {
        let set = |s: Setup| *SETUP.lock().unwrap() = Some(s);
        let result = (|| -> Result<()> {
            let plan = plan(&home)?;
            let steps = plan.archives.len();
            for (i, a) in plan.archives.iter().enumerate() {
                let mut p = Progress::default();
                install_one(&home, a, &mut p, &|p| set(Setup { progress: p.clone(), step: i + 1, steps }))?;
            }
            create_device(&home)?;
            set(Setup { progress: Progress { stage: Stage::Done, ..Progress::default() }, step: steps, steps });
            Ok(())
        })();
        if let Err(e) = result {
            tracing::warn!("setting up the Android emulator: {e:#}");
            let mut s = setup_progress();
            s.progress.stage = Stage::Failed;
            s.progress.error = Some(format!("{e:#}"));
            set(s);
        }
    });
    if let Err(e) = spawned {
        let failed = Setup { progress: Progress { stage: Stage::Failed, error: Some(e.to_string()), ..Progress::default() }, step: 0, steps: 0 };
        *SETUP.lock().unwrap() = Some(failed.clone());
        return failed;
    }
    first
}

/// The emulator, started for the Plonix device, its window on screen.
pub fn start_emulator(home: &Home) -> Result<std::process::Child> {
    let exe = emulator(home);
    if !exe.is_file() {
        bail!("set up the Android emulator first");
    }
    let logs = root(home).join("emulator.log");
    let log = std::fs::File::create(&logs)?;
    let mut cmd = super::command(&exe);
    cmd.args(["-avd", AVD, "-port", &PORT.to_string(), "-no-boot-anim", "-netdelay", "none", "-netspeed", "full"]);
    // For machines with no screen, such as the CI test.
    if std::env::var_os("PLONIX_EMULATOR_HEADLESS").is_some() {
        cmd.args(["-no-window", "-gpu", "swiftshader_indirect", "-no-audio", "-no-snapshot"]);
    }
    cmd
        .env("ANDROID_HOME", sdk_dir(home))
        .env("ANDROID_SDK_ROOT", sdk_dir(home))
        .env("ANDROID_AVD_HOME", avd_dir(home))
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    cmd.spawn().with_context(|| format!("starting the emulator ({})", exe.display()))
}

/// The last lines the emulator wrote, to explain a failed start.
pub fn emulator_log(home: &Home) -> String {
    let t = std::fs::read_to_string(root(home).join("emulator.log")).unwrap_or_default();
    let lines: Vec<&str> = t.lines().filter(|l| l.contains("ERROR") || l.contains("FATAL") || l.contains("PANIC")).collect();
    lines.iter().rev().take(3).rev().cloned().collect::<Vec<_>>().join("\n")
}

pub fn is_dir_empty(p: &Path) -> bool {
    std::fs::read_dir(p).map(|mut d| d.next().is_none()).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"<?xml version='1.0' encoding='utf-8'?>
<sdk:sdk-repository xmlns:sdk="http://schemas.android.com/sdk/android/repo/repository2/03" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <license id="android-sdk-license" type="text">Terms and Conditions
This is the Android Software Development Kit License Agreement</license>
  <channel id="channel-0">stable</channel>
  <channel id="channel-2">dev</channel>
  <remotePackage path="platform-tools">
    <revision><major>38</major></revision>
    <display-name>Android SDK Platform-Tools</display-name>
    <uses-license ref="android-sdk-preview-license"/>
    <channelRef ref="channel-2"/>
    <archives><archive><complete><size>1</size><checksum type="sha1">ffffffffffffffffffffffffffffffffffffffff</checksum><url>platform-tools_r38-darwin.zip</url></complete><host-os>macosx</host-os></archive></archives>
  </remotePackage>
  <remotePackage path="platform-tools">
    <revision><major>37</major></revision>
    <display-name>Android SDK Platform-Tools</display-name>
    <uses-license ref="android-sdk-license"/>
    <channelRef ref="channel-0"/>
    <archives>
      <archive><complete><size>9562182</size><checksum type="sha1">EA47CB02C83C6194957D618FE62C3D68BCCD7F38</checksum><url>platform-tools_r37.0.4-linux.zip</url></complete><host-os>linux</host-os></archive>
      <archive><complete><size>16602139</size><checksum type="sha1">d3a7b6bec229a1f6d4a820ca5b22eefbafdeb08f</checksum><url>platform-tools_r37.0.4-darwin.zip</url></complete><host-os>macosx</host-os></archive>
    </archives>
  </remotePackage>
  <remotePackage path="emulator">
    <display-name>Android Emulator</display-name>
    <uses-license ref="android-sdk-license"/>
    <channelRef ref="channel-0"/>
    <archives>
      <archive><complete><size>3</size><checksum type="sha1">353722f5ea175d007df3dab42df06b362f51bead</checksum><url>emulator-darwin_x64.zip</url></complete><host-os>macosx</host-os><host-arch>x64</host-arch></archive>
      <archive><complete><size>4</size><checksum type="sha1">90554c4251af7af25f7fbce7e5652100dfba66e5</checksum><url>emulator-darwin_aarch64.zip</url></complete><host-os>macosx</host-os><host-arch>aarch64</host-arch></archive>
    </archives>
  </remotePackage>
  <remotePackage path="system-images;android-34;google_apis;arm64-v8a">
    <display-name>Google APIs ARM 64 v8a System Image</display-name>
    <uses-license ref="android-sdk-arm-dbt-license"/>
    <archives><archive><complete><size>5</size><checksum type="sha1">2fe8b46d419a3400e30f31b0152b241b50c8b99f</checksum><url>arm64-v8a-34_r14.zip</url></complete></archive></archives>
  </remotePackage>
  <remotePackage path="evil">
    <archives><archive><complete><size>5</size><checksum type="sha1">2fe8b46d419a3400e30f31b0152b241b50c8b99f</checksum><url>https://example.com/x.zip</url></complete></archive></archives>
  </remotePackage>
</sdk:sdk-repository>"#;

    #[test]
    fn picks_the_stable_archive_for_this_computer() {
        let a = pick(LIST, "platform-tools", REPO, "macosx", "aarch64").unwrap();
        assert_eq!(a.url, "https://dl.google.com/android/repository/platform-tools_r37.0.4-darwin.zip");
        assert_eq!(a.sha1, "d3a7b6bec229a1f6d4a820ca5b22eefbafdeb08f");
        assert_eq!(a.license, "android-sdk-license");
        let l = pick(LIST, "platform-tools", REPO, "linux", "x64").unwrap();
        assert_eq!(l.sha1, "ea47cb02c83c6194957d618fe62c3d68bccd7f38", "checksums are read in lower case");
        let e = pick(LIST, "emulator", REPO, "macosx", "aarch64").unwrap();
        assert!(e.url.ends_with("emulator-darwin_aarch64.zip"));
        assert!(pick(LIST, "emulator", REPO, "windows", "x64").is_err());
        let img = pick(LIST, "system-images;android-34;google_apis;arm64-v8a", "https://dl.google.com/android/repository/sys-img/google_apis/", "macosx", "aarch64").unwrap();
        assert_eq!(img.url, "https://dl.google.com/android/repository/sys-img/google_apis/arm64-v8a-34_r14.zip");
        assert!(pick(LIST, "evil", REPO, "linux", "x64").unwrap_err().to_string().contains("outside"));
        assert!(license(LIST, "android-sdk-license").unwrap().starts_with("Terms and Conditions"));
        assert!(pick("<!DOCTYPE x [<!ENTITY a 'b'>]><x/>", "emulator", REPO, "linux", "x64").is_err());
    }

    #[test]
    fn writes_the_device_and_knows_where_things_go() {
        let tmp = std::env::temp_dir().join(format!("plonix-sdk-{}", std::process::id()));
        let home = Home { root: tmp.clone() };
        if abi().is_some() {
            create_device(&home).unwrap();
            let cfg = std::fs::read_to_string(avd_dir(&home).join("Plonix.avd/config.ini")).unwrap();
            assert!(cfg.contains(&format!("image.sysdir.1=system-images/android-{API}/google_apis/")));
            assert!(cfg.contains("PlayStore.enabled=false"));
            assert!(state(&home).device);
            assert!(!state(&home).ready());
        }
        let a = Archive { path: "system-images;android-34;google_apis;x86_64".into(), title: String::new(), url: String::new(), size: 0, sha1: String::new(), license: String::new() };
        assert!(destination(&home, &a).unwrap().ends_with("sdk/system-images/android-34/google_apis/x86_64"));
        let bad = Archive { path: "system-images;../../x;y;z".into(), ..a.clone() };
        assert!(destination(&home, &bad).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
