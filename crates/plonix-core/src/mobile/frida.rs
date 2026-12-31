//! Frida inside the app under test: certificate pinning and root checks
//! switched off, and what the script saw.
//!
//! Plonix runs `frida-inject`, from the open-source Frida project by Ole
//! André Vadla Ravnås (wxWindows Library Licence), downloaded on first use:
//! one pinned version per device kind, checked against a SHA-256 kept here.
//! On Android it is copied to the device and started there as root, spawning
//! the app with the script in it; on the iOS Simulator it runs on the Mac
//! and attaches to the app. The scripts are built from
//! `scripts/mobile-agent/` (the Android one carries Frida's Java bridge).

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::Child;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::chromium::{self, Progress, Stage};
use crate::paths::Home;

pub const VERSION: &str = crate::hooks::VERSION;
const RELEASES: &str = "https://github.com/frida/frida/releases/download";
const MAX_DOWNLOAD: u64 = 120 * 1024 * 1024;

pub const AGENT_ANDROID: &str = include_str!("agent-android.js");
pub const AGENT_IOS: &str = include_str!("agent-ios.js");

/// The frida-inject builds Plonix may download, with their pinned SHA-256.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Build {
    AndroidArm64,
    AndroidX64,
    MacArm64,
    MacX64,
}

impl Build {
    pub fn name(self) -> &'static str {
        match self {
            Build::AndroidArm64 => "android-arm64",
            Build::AndroidX64 => "android-x86_64",
            Build::MacArm64 => "macos-arm64",
            Build::MacX64 => "macos-x86_64",
        }
    }
    fn sha256(self) -> &'static str {
        match self {
            Build::AndroidArm64 => "58c79f124ecaec9e1b2993ceb7d8b37aeb7138cf30fd9362316b136bf90865c2",
            Build::AndroidX64 => "afd96e4173156566322efaffe43a83a1fa9954235391d1829a604cb008ff8ddc",
            Build::MacArm64 => "b47c9db84faeec4f712c2d554e2296e95e042fc8a0b46895fc2ceeb6ea480045",
            Build::MacX64 => "a05b474db6c51b99cc59b2912574dc38114571c6e0028142b3dde0f10a466ee0",
        }
    }
    /// What the download weighs, for the button.
    pub fn size(self) -> &'static str {
        match self {
            Build::AndroidArm64 => "25 MB",
            Build::AndroidX64 => "46 MB",
            Build::MacArm64 => "23 MB",
            Build::MacX64 => "16 MB",
        }
    }
    /// The build for an Android device's processor (`ro.product.cpu.abi`).
    pub fn for_abi(abi: &str) -> Option<Build> {
        match abi {
            "arm64-v8a" => Some(Build::AndroidArm64),
            "x86_64" => Some(Build::AndroidX64),
            _ => None,
        }
    }
    /// The build for this Mac.
    pub fn mac() -> Option<Build> {
        if !cfg!(target_os = "macos") {
            None
        } else if cfg!(target_arch = "aarch64") {
            Some(Build::MacArm64)
        } else {
            Some(Build::MacX64)
        }
    }
    pub fn parse(s: &str) -> Option<Build> {
        [Build::AndroidArm64, Build::AndroidX64, Build::MacArm64, Build::MacX64].into_iter().find(|b| b.name() == s)
    }
}

pub fn path(home: &Home, b: Build) -> PathBuf {
    home.tools_dir().join("frida").join(format!("frida-inject-{VERSION}-{}", b.name()))
}

pub fn installed(home: &Home, b: Build) -> bool {
    path(home, b).is_file()
}

/// Downloads one pinned build, checks it and unpacks it.
pub fn install(home: &Home, b: Build, on: &dyn Fn(&Progress)) -> Result<PathBuf> {
    let dest = path(home, b);
    let dir = dest.parent().context("no tools folder")?.to_path_buf();
    std::fs::create_dir_all(&dir)?;
    let mut p = Progress { stage: Stage::Downloading, version: VERSION.to_string(), ..Progress::default() };
    on(&p);
    let id = std::process::id();
    let xz = dir.join(format!("download-{id}.xz"));
    let staging = dir.join(format!("unpack-{id}"));
    let result = (|| -> Result<()> {
        let url = format!("{RELEASES}/{VERSION}/frida-inject-{VERSION}-{}.xz", b.name());
        let agent = chromium::agent(&url)?;
        let mut hash = Sha256::new();
        chromium::save(chromium::get(&agent, &url)?, &xz, MAX_DOWNLOAD, &mut p, on, &mut |c| hash.update(c))?;
        p.stage = Stage::Verifying;
        on(&p);
        let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if got != b.sha256() {
            bail!("Frida's download does not match its checksum (expected {}, got {got}); nothing was installed", b.sha256());
        }
        p.stage = Stage::Unpacking;
        on(&p);
        crate::hooks::unxz(&xz, &staging)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755))?;
        }
        if matches!(b, Build::MacArm64 | Build::MacX64) {
            chromium::unquarantine(&staging);
        }
        std::fs::rename(&staging, &dest)?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&xz);
    let _ = std::fs::remove_file(&staging);
    match result {
        Ok(()) => {
            p.stage = Stage::Done;
            on(&p);
            Ok(dest)
        }
        Err(e) => {
            p.stage = Stage::Failed;
            p.error = Some(format!("{e:#}"));
            on(&p);
            Err(e)
        }
    }
}

static DOWNLOAD: Mutex<Option<(Build, Progress)>> = Mutex::new(None);

pub fn download_progress(b: Build) -> Progress {
    match DOWNLOAD.lock().unwrap().as_ref() {
        Some((x, p)) if *x == b => p.clone(),
        _ => Progress::default(),
    }
}

/// Starts a download in the background, unless one is running.
pub fn start_install(home: &Home, b: Build) -> Progress {
    let mut job = DOWNLOAD.lock().unwrap();
    if let Some((_, p)) = job.as_ref()
        && p.stage.busy()
    {
        return p.clone();
    }
    let first = Progress { stage: Stage::Downloading, version: VERSION.to_string(), ..Progress::default() };
    *job = Some((b, first.clone()));
    drop(job);
    let home = home.clone();
    let spawned = std::thread::Builder::new().name("frida-mobile-install".into()).spawn(move || {
        if let Err(e) = install(&home, b, &|p| *DOWNLOAD.lock().unwrap() = Some((b, p.clone()))) {
            tracing::warn!("downloading Frida for {}: {e:#}", b.name());
        }
    });
    if let Err(e) = spawned {
        let failed = Progress { stage: Stage::Failed, error: Some(e.to_string()), ..Progress::default() };
        *DOWNLOAD.lock().unwrap() = Some((b, failed.clone()));
        return failed;
    }
    first
}

/// What the script runs, chosen on the screen.
#[derive(Debug, Clone, Copy, Serialize, serde::Deserialize, PartialEq)]
pub struct Options {
    #[serde(default = "yes")]
    pub unpin: bool,
    #[serde(default = "yes")]
    pub root: bool,
}

fn yes() -> bool {
    true
}

impl Default for Options {
    fn default() -> Self {
        Self { unpin: true, root: true }
    }
}

/// The script for a platform, with the options in front of it.
pub fn script(android: bool, o: Options) -> String {
    let config = serde_json::json!({ "unpin": o.unpin, "root": o.root && android });
    format!("globalThis.PLONIX = {config};\n{}", if android { AGENT_ANDROID } else { AGENT_IOS })
}

/// One thing the script said.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Event {
    /// Milliseconds since 1970.
    pub at: u64,
    /// ready, used, skipped, note, started, error or log.
    pub kind: String,
    pub what: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Reads one line frida-inject printed. Script messages come wrapped
/// (`{"type":"send","payload":…}`); script errors as `{"type":"error",…}`.
pub fn read_line(line: &str) -> Option<Event> {
    let line = line.trim().trim_end_matches('\r');
    if line.is_empty() {
        return None;
    }
    if line.starts_with('{')
        && let Ok(v) = serde_json::from_str::<Value>(line)
    {
        let s = |v: &Value| v.as_str().unwrap_or_default().chars().take(600).collect::<String>();
        match v["type"].as_str() {
            Some("send") if v["payload"]["plonix"] == 1 => {
                let p = &v["payload"];
                return Some(Event { at: now_ms(), kind: s(&p["kind"]), what: s(&p["what"]), detail: s(&p["detail"]) });
            }
            Some("error") => return Some(Event { at: now_ms(), kind: "error".into(), what: s(&v["description"]), detail: s(&v["stack"]) }),
            _ => return None,
        }
    }
    Some(Event { at: now_ms(), kind: "log".into(), what: line.chars().take(600).collect(), detail: String::new() })
}

/// A running Frida session, as the screen shows it.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Status {
    pub running: bool,
    pub platform: String,
    pub device: String,
    pub app: String,
    pub options: Option<Options>,
    pub started: u64,
    pub ended: Option<String>,
    pub events: Vec<Event>,
}

struct Session {
    status: Status,
    child: Option<Child>,
    /// Run when the session is stopped (ends the remote side).
    on_stop: Option<Box<dyn FnOnce() + Send>>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
const KEEP: usize = 2000;

pub fn status() -> Status {
    let mut g = SESSION.lock().unwrap();
    let Some(s) = g.as_mut() else { return Status::default() };
    if let Some(c) = s.child.as_mut()
        && let Ok(Some(code)) = c.try_wait()
    {
        s.status.running = false;
        if s.status.ended.is_none() {
            let failed = s.status.events.iter().rev().find(|e| e.kind == "error" || e.kind == "log").map(|e| e.what.clone());
            s.status.ended = Some(match (code.success(), failed) {
                (true, _) => "The app closed".into(),
                (false, Some(why)) => format!("Frida stopped: {why}"),
                (false, None) => "Frida stopped".into(),
            });
        }
        s.child = None;
    }
    s.status.clone()
}

fn push(e: Event) {
    if let Some(s) = SESSION.lock().unwrap().as_mut() {
        if s.status.events.len() >= KEEP {
            s.status.events.remove(0);
        }
        s.status.events.push(e);
    }
}

/// Keeps a started frida-inject (or the adb that runs it) as the session,
/// reading what it prints. Ends any session before it.
pub fn begin(platform: &str, device: &str, app: &str, options: Options, mut child: Child, on_stop: Option<Box<dyn FnOnce() + Send>>) -> Result<()> {
    stop();
    let out = child.stdout.take().ok_or_else(|| anyhow!("no output from Frida"))?;
    let err = child.stderr.take();
    *SESSION.lock().unwrap() = Some(Session {
        status: Status { running: true, platform: platform.into(), device: device.into(), app: app.into(), options: Some(options), started: now_ms(), ended: None, events: vec![] },
        child: Some(child),
        on_stop,
    });
    std::thread::Builder::new().name("frida-mobile-out".into()).spawn(move || read_into(out))?;
    if let Some(err) = err {
        std::thread::Builder::new().name("frida-mobile-err".into()).spawn(move || read_into(err))?;
    }
    Ok(())
}

/// Follows a log file frida-inject writes to (when it runs elevated on the Mac).
pub fn begin_file(platform: &str, device: &str, app: &str, options: Options, log: PathBuf, on_stop: Option<Box<dyn FnOnce() + Send>>) -> Result<()> {
    stop();
    let started = now_ms();
    *SESSION.lock().unwrap() = Some(Session {
        status: Status { running: true, platform: platform.into(), device: device.into(), app: app.into(), options: Some(options), started, ended: None, events: vec![] },
        child: None,
        on_stop,
    });
    std::thread::Builder::new().name("frida-mobile-log".into()).spawn(move || {
        let mut at = 0u64;
        let mut pending = String::new();
        loop {
            let alive = SESSION.lock().unwrap().as_ref().is_some_and(|s| s.status.running && s.status.started == started);
            if !alive {
                break;
            }
            if let Ok(mut f) = std::fs::File::open(&log) {
                use std::io::{Seek, SeekFrom};
                if f.seek(SeekFrom::Start(at)).is_ok() {
                    let mut buf = String::new();
                    if let Ok(n) = f.read_to_string(&mut buf) {
                        at += n as u64;
                        pending.push_str(&buf);
                        while let Some(i) = pending.find('\n') {
                            let line: String = pending.drain(..=i).collect();
                            if let Some(e) = read_line(&line) {
                                push(e);
                            }
                        }
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    })?;
    Ok(())
}

fn read_into(r: impl Read) {
    for line in BufReader::new(r).lines() {
        let Ok(line) = line else { break };
        if let Some(e) = read_line(&line) {
            push(e);
        }
    }
}

/// Ends the session; Frida takes its hooks out with it.
pub fn stop() {
    let taken = SESSION.lock().unwrap().as_mut().map(|s| (s.child.take(), s.on_stop.take()));
    if let Some((child, on_stop)) = taken {
        if let Some(f) = on_stop {
            f();
        }
        if let Some(mut c) = child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    if let Some(s) = SESSION.lock().unwrap().as_mut()
        && s.status.running
    {
        s.status.running = false;
        s.status.ended.get_or_insert_with(|| "Stopped".into());
    }
}

/// Recent events, newest last, for agents (fewer than the screen keeps).
pub fn recent(n: usize) -> Vec<Event> {
    let s = status();
    let skip = s.events.len().saturating_sub(n);
    s.events.into_iter().skip(skip).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_script_says() {
        let e = read_line(r#"{"type":"send","payload":{"plonix":1,"kind":"used","what":"OkHttp pins","detail":"api.shop.example"}}"#).unwrap();
        assert_eq!((e.kind.as_str(), e.what.as_str(), e.detail.as_str()), ("used", "OkHttp pins", "api.shop.example"));
        let e = read_line(r#"{"type":"error","description":"ReferenceError: x","stack":"at y"}"#).unwrap();
        assert_eq!(e.kind, "error");
        assert!(read_line(r#"{"type":"send","payload":{"other":1}}"#).is_none());
        assert!(read_line("   \r").is_none());
        assert_eq!(read_line("Failed to spawn: unable to find application\r").unwrap().what, "Failed to spawn: unable to find application");
    }

    #[test]
    fn scripts_carry_their_options() {
        let a = script(true, Options { unpin: true, root: false });
        assert!(a.starts_with(r#"globalThis.PLONIX = {"root":false,"unpin":true};"#), "{}", &a[..80]);
        assert!(a.contains("NetworkSecurityTrustManager"));
        let i = script(false, Options::default());
        assert!(i.contains(r#""root":false"#), "root hiding is Android only");
        assert!(i.contains("SecTrustEvaluateWithError"));
        assert_eq!(Build::for_abi("arm64-v8a"), Some(Build::AndroidArm64));
        assert_eq!(Build::for_abi("armeabi-v7a"), None);
        assert_eq!(Build::parse("macos-arm64"), Some(Build::MacArm64));
    }
}
