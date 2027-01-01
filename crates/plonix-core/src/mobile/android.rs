//! Android devices through `adb`: the Plonix emulator, or a phone plugged in.
//!
//! Getting a device ready ([`prepare`]) means four things, each shown as a
//! step on the screen:
//! 1. **Root**: `adb root` (Google APIs emulator images and test builds
//!    allow it) or a working `su`.
//! 2. **Traffic through Plonix**: `adb reverse` makes the proxy's port on
//!    the device reach Plonix on this computer, and the device's global HTTP
//!    proxy points at it. Works for the emulator and a phone on USB alike.
//! 3. **The Plonix certificate as a system certificate**: apps ignore
//!    certificates a user installs, so the system store is copied into a
//!    tmpfs with the Plonix certificate added and mounted over
//!    `/system/etc/security/cacerts`; from Android 14 the store lives in the
//!    Conscrypt module, so that copy is also bound over
//!    `/apex/com.android.conscrypt/cacerts` in the mount namespace of zygote
//!    and of every app already running. Nothing on the device's disk changes:
//!    a restart takes it away, and Plonix puts it back each time it starts.
//! 4. **Frida**: the pinned `frida-inject` for the device's processor is
//!    copied to `/data/local/tmp/plonix/`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;

use super::{Check, DataFile, Out, Steps, command, exec, file_kind, sh_quote, valid_app_id};
use crate::mobile::axml::{self, Finding, Manifest};
use crate::mobile::frida::{self, Build, Options};
use crate::mobile::sdk;
use crate::paths::Home;

/// Plonix's folder on the device.
pub const DIR: &str = "/data/local/tmp/plonix";
const SHORT: Duration = Duration::from_secs(30);
const LONG: Duration = Duration::from_secs(600);

#[derive(Debug, Clone)]
pub struct Adb {
    pub exe: PathBuf,
}

impl Adb {
    pub fn find(home: &Home) -> Result<Adb> {
        sdk::adb(home).map(|exe| Adb { exe }).ok_or_else(|| anyhow!("set up the Android tools first (adb is not on this computer)"))
    }

    fn cmd(&self, serial: Option<&str>) -> std::process::Command {
        let mut c = command(&self.exe);
        if let Some(s) = serial {
            c.args(["-s", s]);
        }
        c
    }

    pub fn run(&self, serial: Option<&str>, args: &[&str], timeout: Duration) -> Result<Out> {
        let mut c = self.cmd(serial);
        c.args(args);
        exec(c, timeout)
    }

    /// Runs a shell script on the device as the shell user.
    pub fn shell(&self, serial: &str, script: &str, timeout: Duration) -> Result<Out> {
        self.run(Some(serial), &["shell", script], timeout)
    }

    /// Runs a shell script on the device as root, the way this device allows.
    pub fn root(&self, serial: &str, script: &str, timeout: Duration) -> Result<Out> {
        match root_mode(serial) {
            Some(Root::Adb) => self.shell(serial, script, timeout),
            Some(Root::Su) => self.shell(serial, &format!("su -c {}", sh_quote(script)), timeout),
            None => bail!("this device is not rooted, so Plonix cannot do that here"),
        }
    }

    /// A command that prints a file's bytes, as root (for exec-out).
    fn root_cat(&self, serial: &str, path: &str, max: u64) -> Result<Vec<u8>> {
        let script = format!("head -c {max} {}", sh_quote(path));
        let args: Vec<String> = match root_mode(serial) {
            Some(Root::Adb) => vec!["exec-out".into(), script],
            Some(Root::Su) => vec!["exec-out".into(), format!("su -c {}", sh_quote(&script))],
            None => bail!("this device is not rooted, so Plonix cannot read app files"),
        };
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let o = self.run(Some(serial), &refs, Duration::from_secs(120))?;
        if !o.ok {
            bail!("reading {path}: {}", o.why());
        }
        Ok(o.out)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Root {
    /// `adb root`: the shell itself runs as root.
    Adb,
    /// `su` on the device.
    Su,
}

static ROOT: Mutex<Option<HashMap<String, Option<Root>>>> = Mutex::new(None);

fn root_mode(serial: &str) -> Option<Root> {
    ROOT.lock().unwrap().as_ref().and_then(|m| m.get(serial).copied()).flatten()
}

fn set_root(serial: &str, r: Option<Root>) {
    ROOT.lock().unwrap().get_or_insert_with(HashMap::new).insert(serial.to_string(), r);
}

/// Finds out (and remembers) how to be root on a device, asking adb for a
/// root shell where the device allows it.
/// Waits until adb sees the device as online. Right after boot, and after
/// `adb root` restarts adbd, it drops to offline for a few seconds.
pub fn wait_online(adb: &Adb, serial: &str, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        let state = adb.run(Some(serial), &["get-state"], SHORT).map(|o| o.text().trim().to_string()).unwrap_or_default();
        if state == "device" {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(700));
    }
}

pub fn get_root(adb: &Adb, serial: &str) -> Result<Option<Root>> {
    let uid = |adb: &Adb| adb.shell(serial, "id -u", SHORT).map(|o| o.text().trim().to_string()).unwrap_or_default();
    wait_online(adb, serial, Duration::from_secs(60));
    if uid(adb) == "0" {
        set_root(serial, Some(Root::Adb));
        return Ok(Some(Root::Adb));
    }
    for _ in 0..3 {
        let o = adb.run(Some(serial), &["root"], SHORT)?;
        let said = format!("{} {}", o.text(), o.err);
        if said.contains("cannot run as root") {
            break;
        }
        let deadline = Instant::now() + Duration::from_secs(40);
        while Instant::now() < deadline {
            wait_online(adb, serial, Duration::from_secs(20));
            if uid(adb) == "0" {
                set_root(serial, Some(Root::Adb));
                return Ok(Some(Root::Adb));
            }
            std::thread::sleep(Duration::from_millis(700));
        }
    }
    let su = adb.shell(serial, "su -c 'id -u' 2>/dev/null || su 0 id -u 2>/dev/null", SHORT).map(|o| o.text()).unwrap_or_default();
    let r = (su.trim() == "0").then_some(Root::Su);
    set_root(serial, r);
    Ok(r)
}

/// A device adb can see.
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Device {
    pub serial: String,
    /// device, offline, unauthorized…
    pub state: String,
    pub model: String,
    pub emulator: bool,
    /// The Plonix emulator.
    pub plonix: bool,
    pub android: String,
    pub api: u32,
    pub abi: String,
}

/// Reads `adb devices -l`.
pub fn parse_devices(text: &str) -> Vec<Device> {
    text.lines()
        .skip_while(|l| !l.starts_with("List of devices"))
        .skip(1)
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let serial = parts.next()?.to_string();
            let state = parts.next()?.to_string();
            let model = l.split_whitespace().find_map(|p| p.strip_prefix("model:")).unwrap_or_default().replace('_', " ");
            Some(Device { emulator: serial.starts_with("emulator-"), plonix: serial == sdk::SERIAL, serial, state, model, ..Device::default() })
        })
        .collect()
}

pub fn devices(adb: &Adb) -> Result<Vec<Device>> {
    let o = adb.run(None, &["devices", "-l"], SHORT)?;
    if !o.ok {
        bail!("adb: {}", o.why());
    }
    let mut list = parse_devices(&o.text());
    for d in list.iter_mut().filter(|d| d.state == "device") {
        if let Ok(o) = adb.shell(&d.serial, "getprop ro.build.version.release; getprop ro.build.version.sdk; getprop ro.product.cpu.abi; getprop ro.product.model", SHORT) {
            let t = o.text();
            let mut l = t.lines().map(str::trim);
            d.android = l.next().unwrap_or_default().to_string();
            d.api = l.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            d.abi = l.next().unwrap_or_default().to_string();
            if let Some(m) = l.next().filter(|m| !m.is_empty()) {
                d.model = m.to_string();
            }
        }
    }
    Ok(list)
}

// ---- the Plonix certificate ------------------------------------------------------

/// The file name Android looks a CA up by: OpenSSL's old subject hash
/// (the first four bytes of the MD5 of the subject, little-endian), then `.0`.
pub fn ca_file_name(ca_pem: &str) -> Result<String> {
    let der = rustls_pki_types::pem::PemObject::from_pem_slice(ca_pem.as_bytes()).map(|c: rustls_pki_types::CertificateDer| c.to_vec()).map_err(|e| anyhow!("reading the Plonix certificate: {e:?}"))?;
    let (_, cert) = x509_parser::parse_x509_certificate(&der).map_err(|e| anyhow!("reading the Plonix certificate: {e}"))?;
    let d = md5(cert.tbs_certificate.subject.as_raw());
    Ok(format!("{:08x}.0", u32::from_le_bytes([d[0], d[1], d[2], d[3]])))
}

/// MD5, for the subject hash only (Android's file naming needs it).
fn md5(input: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32).collect();
    let (mut a0, mut b0, mut c0, mut d0) = (0x6745_2301u32, 0xefcd_ab89u32, 0x98ba_dcfeu32, 0x1032_5476u32);
    let mut msg = input.to_vec();
    let bits = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend(bits.to_le_bytes());
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk.chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, v) in [a0, b0, c0, d0].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

/// The script that adds the certificate to the system store (see the module notes).
pub fn ca_script(name: &str) -> String {
    format!(
        r#"set -e
CERT={DIR}/{name}
COPY={DIR}/cacerts
SYS=/system/etc/security/cacerts
APEX=/apex/com.android.conscrypt/cacerts
rm -rf "$COPY"; mkdir -p "$COPY"
if [ -d "$APEX" ]; then cp "$APEX"/* "$COPY"/; else cp "$SYS"/* "$COPY"/; fi
cp "$CERT" "$COPY"/
mount -t tmpfs tmpfs "$SYS"
cp "$COPY"/* "$SYS"/
chown root:root "$SYS"/*
chmod 644 "$SYS"/*
chcon u:object_r:system_file:s0 "$SYS"/* 2>/dev/null || true
if [ -d "$APEX" ]; then
  mount --bind "$SYS" "$APEX"
  for Z in $(pidof zygote zygote64 2>/dev/null); do
    nsenter --mount=/proc/$Z/ns/mnt -- /bin/mount --bind "$SYS" "$APEX"
    for P in $(ps -o PID= -P $Z 2>/dev/null); do
      nsenter --mount=/proc/$P/ns/mnt -- /bin/mount --bind "$SYS" "$APEX" 2>/dev/null || true
    done
  done
fi
rm -rf "$COPY"
echo plonix-ca-ok
"#
    )
}

/// What a quick look at a device says about each step.
#[derive(Debug, Clone, Serialize)]
pub struct Ready {
    pub root: Option<Root>,
    pub proxy: bool,
    pub proxy_now: String,
    pub cert: bool,
    pub frida: bool,
    pub checks: Vec<Check>,
}

fn proxy_port(proxy: &str) -> Result<u16> {
    proxy.rsplit(':').next().and_then(|p| p.parse().ok()).filter(|p| *p > 0).ok_or_else(|| anyhow!("Plonix's proxy is not running"))
}

/// Looks at a device without changing it.
pub fn look(adb: &Adb, serial: &str, ca_pem: &str, proxy: &str) -> Result<Ready> {
    let name = ca_file_name(ca_pem)?;
    let root = match root_mode(serial) {
        Some(r) => Some(r),
        None => {
            let uid = adb.shell(serial, "id -u", SHORT)?.text();
            if uid.trim() == "0" {
                set_root(serial, Some(Root::Adb));
                Some(Root::Adb)
            } else {
                None
            }
        }
    };
    let o = adb.shell(
        serial,
        &format!(
            "echo proxy=$(settings get global http_proxy); [ -e /apex/com.android.conscrypt/cacerts/{name} ] || [ -e /system/etc/security/cacerts/{name} ] && echo cert=1; [ -x {DIR}/frida-inject ] && echo frida=1"
        ),
        SHORT,
    )?;
    let t = o.text();
    let proxy_now = t.lines().find_map(|l| l.strip_prefix("proxy=")).unwrap_or_default().trim().to_string();
    let want = proxy_port(proxy).map(|p| format!("127.0.0.1:{p}")).unwrap_or_default();
    let reversed = adb.run(Some(serial), &["reverse", "--list"], SHORT).map(|o| o.text()).unwrap_or_default();
    let port = proxy_port(proxy).unwrap_or(0);
    let proxy_on = !want.is_empty() && proxy_now == want && reversed.contains(&format!("tcp:{port} tcp:{port}"));
    let cert = t.lines().any(|l| l.trim() == "cert=1");
    let frida = t.lines().any(|l| l.trim() == "frida=1");
    let checks = vec![
        Check::new("root", "Root", if root.is_some() { "ok" } else { "warn" }, if root.is_some() { "" } else { "Not rooted: traffic only. The certificate and Frida need root." }),
        Check::new("proxy", "Traffic through Plonix", if proxy_on { "ok" } else { "off" }, if proxy_on { want.clone() } else if proxy_now.is_empty() || proxy_now == "null" || proxy_now == ":0" { String::new() } else { format!("The device's proxy is {proxy_now}") }),
        Check::new("cert", "Plonix certificate trusted", if cert { "ok" } else { "off" }, if cert { "As a system certificate" } else { "" }),
        Check::new("frida", "Frida ready", if frida { "ok" } else { "off" }, ""),
    ];
    Ok(Ready { root, proxy: proxy_on, proxy_now, cert, frida, checks })
}

/// Points the device's traffic at Plonix.
pub fn proxy_on(adb: &Adb, serial: &str, proxy: &str) -> Result<String> {
    let port = proxy_port(proxy)?;
    let p = port.to_string();
    let spec = format!("tcp:{p}");
    wait_online(adb, serial, Duration::from_secs(30));
    let o = adb.run(Some(serial), &["reverse", &spec, &spec], SHORT)?;
    if !o.ok {
        bail!("adb reverse: {}", o.why());
    }
    let o = adb.shell(serial, &format!("settings put global http_proxy 127.0.0.1:{p}"), SHORT)?;
    if !o.ok {
        bail!("setting the device's proxy: {}", o.why());
    }
    Ok(format!("127.0.0.1:{p} on the device reaches Plonix"))
}

/// Takes the device's proxy away again.
pub fn proxy_off(adb: &Adb, serial: &str, proxy: &str) -> Result<()> {
    let o = adb.shell(serial, "settings put global http_proxy :0", SHORT)?;
    if !o.ok {
        bail!("clearing the device's proxy: {}", o.why());
    }
    if let Ok(port) = proxy_port(proxy) {
        let _ = adb.run(Some(serial), &["reverse", "--remove", &format!("tcp:{port}")], SHORT);
    }
    Ok(())
}

fn push_text(adb: &Adb, serial: &str, text: &str, remote: &str) -> Result<()> {
    let tmp = std::env::temp_dir().join(format!("plonix-push-{}-{}", std::process::id(), remote.rsplit('/').next().unwrap_or("f")));
    std::fs::write(&tmp, text)?;
    let r = push(adb, serial, &tmp, remote);
    let _ = std::fs::remove_file(&tmp);
    r
}

fn push(adb: &Adb, serial: &str, local: &Path, remote: &str) -> Result<()> {
    let _ = adb.shell(serial, &format!("mkdir -p {DIR}"), SHORT);
    let o = adb.run(Some(serial), &["push", &local.to_string_lossy(), remote], LONG)?;
    if !o.ok {
        bail!("copying to the device: {}", o.why());
    }
    Ok(())
}

/// Adds the Plonix certificate to the device's system store.
pub fn trust_ca(adb: &Adb, serial: &str, ca_pem: &str) -> Result<()> {
    let name = ca_file_name(ca_pem)?;
    push_text(adb, serial, ca_pem, &format!("{DIR}/{name}"))?;
    push_text(adb, serial, &ca_script(&name), &format!("{DIR}/ca.sh"))?;
    let o = adb.root(serial, &format!("sh {DIR}/ca.sh"), Duration::from_secs(90))?;
    if !o.text().contains("plonix-ca-ok") {
        bail!("adding the certificate: {}", o.why());
    }
    Ok(())
}

/// Copies Frida to the device, downloading it first if needed.
pub fn put_frida(home: &Home, adb: &Adb, serial: &str, abi: &str) -> Result<()> {
    let b = Build::for_abi(abi).ok_or_else(|| anyhow!("Frida has no build for this device's processor ({abi})"))?;
    let local = if frida::installed(home, b) { frida::path(home, b) } else { frida::install(home, b, &|_| {})? };
    let size = std::fs::metadata(&local)?.len();
    let there = adb.shell(serial, &format!("stat -c %s {DIR}/frida-inject 2>/dev/null"), SHORT).map(|o| o.text().trim().to_string()).unwrap_or_default();
    if there != size.to_string() {
        push(adb, serial, &local, &format!("{DIR}/frida-inject"))?;
    }
    let o = adb.root(serial, &format!("chmod 755 {DIR}/frida-inject && {DIR}/frida-inject --version"), SHORT)?;
    if !o.ok {
        bail!("Frida does not run on this device: {}", o.why());
    }
    Ok(())
}

/// Gets a device ready, step by step (see the module notes).
pub fn prepare(home: &Home, serial: &str, ca_pem: &str, proxy: &str, steps: &Steps) -> Result<()> {
    let adb = Adb::find(home)?;
    steps.set("root", "Root", "busy", "");
    let root = get_root(&adb, serial)?;
    steps.set("root", "Root", if root.is_some() { "ok" } else { "warn" }, if root.is_some() { "" } else { "Not rooted: only traffic goes through Plonix. Apps may refuse its certificate." });
    steps.set("proxy", "Traffic through Plonix", "busy", "");
    let detail = proxy_on(&adb, serial, proxy)?;
    steps.set("proxy", "Traffic through Plonix", "ok", detail);
    if root.is_none() {
        return Ok(());
    }
    steps.set("cert", "Plonix certificate trusted", "busy", "");
    trust_ca(&adb, serial, ca_pem)?;
    steps.set("cert", "Plonix certificate trusted", "ok", "As a system certificate");
    steps.set("frida", "Frida ready", "busy", format!("Frida {}", frida::VERSION));
    let abi = adb.shell(serial, "getprop ro.product.cpu.abi", SHORT)?.text().trim().to_string();
    put_frida(home, &adb, serial, &abi)?;
    steps.set("frida", "Frida ready", "ok", format!("Frida {}", frida::VERSION));
    Ok(())
}

/// Starts the Plonix emulator (unless it runs), waits for it, then gets it ready.
pub fn start_plonix(home: &Home, ca_pem: &str, proxy: &str, steps: &Steps) -> Result<()> {
    let adb = Adb::find(home)?;
    let running = devices(&adb).map(|d| d.iter().any(|d| d.plonix && d.state == "device")).unwrap_or(false);
    steps.set("boot", "Start the emulator", "busy", "The first start takes a minute or two");
    if !running {
        let mut child = sdk::start_emulator(home)?;
        let deadline = Instant::now() + Duration::from_secs(420);
        loop {
            if let Ok(Some(code)) = child.try_wait() {
                let why = sdk::emulator_log(home);
                bail!("the emulator stopped ({code}){}", if why.is_empty() { String::new() } else { format!(": {why}") });
            }
            let booted = adb.shell(sdk::SERIAL, "getprop sys.boot_completed", Duration::from_secs(10)).map(|o| o.text().trim() == "1").unwrap_or(false);
            if booted {
                break;
            }
            if Instant::now() > deadline {
                bail!("the emulator did not finish starting in 7 minutes");
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        // The emulator keeps running on its own, after this job and after Plonix.
        drop(child);
    }
    wait_online(&adb, sdk::SERIAL, Duration::from_secs(60));
    steps.set("boot", "Start the emulator", "ok", format!("Android {}", axml::android_name(sdk::API)));
    prepare(home, sdk::SERIAL, ca_pem, proxy, steps)
}

/// Shuts the Plonix emulator down.
pub fn stop_plonix(home: &Home) -> Result<()> {
    let adb = Adb::find(home)?;
    let o = adb.run(Some(sdk::SERIAL), &["emu", "kill"], SHORT)?;
    if !o.ok {
        bail!("{}", o.why());
    }
    set_root(sdk::SERIAL, None);
    Ok(())
}

// ---- apps ------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct App {
    pub id: String,
    pub apk: String,
    pub running: bool,
}

pub fn parse_packages(text: &str) -> Vec<App> {
    let mut out: Vec<App> = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .filter_map(|r| r.rsplit_once('='))
        .filter(|(_, id)| valid_app_id(id))
        .map(|(apk, id)| App { id: id.to_string(), apk: apk.to_string(), running: false })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Apps installed by the user (not the system's own).
pub fn apps(adb: &Adb, serial: &str) -> Result<Vec<App>> {
    let o = adb.shell(serial, "pm list packages -3 -f", SHORT)?;
    if !o.ok {
        bail!("{}", o.why());
    }
    let mut list = parse_packages(&o.text());
    let ps = adb.shell(serial, "ps -A -o NAME 2>/dev/null || ps", SHORT).map(|o| o.text()).unwrap_or_default();
    let running: std::collections::HashSet<&str> = ps.lines().map(|l| l.split_whitespace().last().unwrap_or("")).collect();
    for a in &mut list {
        a.running = running.contains(a.id.as_str());
    }
    Ok(list)
}

fn check_app(id: &str) -> Result<()> {
    if !valid_app_id(id) {
        bail!("that is not an app id");
    }
    Ok(())
}

/// Installs an APK, or every APK in a split bundle (.apks, .xapk, .apkm).
pub fn install(adb: &Adb, serial: &str, file: &Path) -> Result<String> {
    let mut z = super::zip::Zip::open(file).context("that file is not an Android app (APK or split APK bundle)")?;
    let o = if let Some(m) = z.find("AndroidManifest.xml").cloned() {
        let id = z.read(&m, 8 * 1024 * 1024).ok().and_then(|b| axml::parse(&b).ok()).and_then(|r| r.attr("package").map(str::to_string)).unwrap_or_default();
        let o = adb.run(Some(serial), &["install", "-r", "-t", "-g", &file.to_string_lossy()], LONG)?;
        (o, id)
    } else {
        let apks: Vec<_> = z.entries.iter().filter(|e| e.name.ends_with(".apk") && !e.name.contains("..")).cloned().collect();
        if apks.is_empty() {
            bail!("that file holds no APK");
        }
        let dir = std::env::temp_dir().join(format!("plonix-split-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let mut paths = vec![];
        let mut id = String::new();
        for (i, e) in apks.iter().enumerate() {
            let p = dir.join(format!("{i}.apk"));
            z.extract(e, &p, 2 * 1024 * 1024 * 1024)?;
            if id.is_empty()
                && let Ok(mut inner) = super::zip::Zip::open(&p)
                && let Some(m) = inner.find("AndroidManifest.xml").cloned()
                && let Ok(root) = inner.read(&m, 8 * 1024 * 1024).and_then(|b| axml::parse(&b))
            {
                id = root.attr("package").unwrap_or_default().to_string();
            }
            paths.push(p.to_string_lossy().to_string());
        }
        let mut args = vec!["install-multiple", "-r", "-t", "-g"];
        args.extend(paths.iter().map(String::as_str));
        let o = adb.run(Some(serial), &args, LONG);
        let _ = std::fs::remove_dir_all(&dir);
        (o?, id)
    };
    let (o, id) = o;
    if !o.ok || !o.text().contains("Success") {
        bail!("Android refused the app: {}", o.why());
    }
    Ok(id)
}

pub fn launch(adb: &Adb, serial: &str, id: &str) -> Result<()> {
    check_app(id)?;
    let o = adb.shell(serial, &format!("monkey -p {id} -c android.intent.category.LAUNCHER 1"), SHORT)?;
    if o.text().contains("No activities found") {
        bail!("{id} has no screen to open");
    }
    Ok(())
}

pub fn force_stop(adb: &Adb, serial: &str, id: &str) -> Result<()> {
    check_app(id)?;
    adb.shell(serial, &format!("am force-stop {id}"), SHORT)?;
    Ok(())
}

pub fn uninstall(adb: &Adb, serial: &str, id: &str) -> Result<()> {
    check_app(id)?;
    let o = adb.run(Some(serial), &["uninstall", id], Duration::from_secs(120))?;
    if !o.ok {
        bail!("{}", o.why());
    }
    Ok(())
}

pub fn clear_data(adb: &Adb, serial: &str, id: &str) -> Result<()> {
    check_app(id)?;
    let o = adb.shell(serial, &format!("pm clear {id}"), SHORT)?;
    if !o.text().contains("Success") {
        bail!("{}", o.why());
    }
    Ok(())
}

/// Opens a link in the app, the way another app or a web page would.
pub fn open_link(adb: &Adb, serial: &str, id: &str, link: &str) -> Result<()> {
    check_app(id)?;
    if link.len() > 4000 || link.chars().any(char::is_control) || !link.contains(':') {
        bail!("that is not a link");
    }
    let o = adb.shell(serial, &format!("am start -W -a android.intent.action.VIEW -d {} {id}", sh_quote(link)), SHORT)?;
    let t = o.text();
    if t.contains("Error") {
        bail!("{}", t.lines().find(|l| l.contains("Error")).unwrap_or("Android could not open it").trim());
    }
    Ok(())
}

/// Starts the app with Frida inside it.
pub fn start_frida(home: &Home, serial: &str, id: &str, options: Options) -> Result<()> {
    check_app(id)?;
    let adb = Adb::find(home)?;
    if root_mode(serial).is_none() && get_root(&adb, serial)?.is_none() {
        bail!("Frida needs a rooted device: use the Plonix emulator");
    }
    let ready = adb.shell(serial, &format!("[ -x {DIR}/frida-inject ] && echo yes"), SHORT)?.text();
    if ready.trim() != "yes" {
        let abi = adb.shell(serial, "getprop ro.product.cpu.abi", SHORT)?.text().trim().to_string();
        put_frida(home, &adb, serial, &abi)?;
    }
    push_text(&adb, serial, &frida::script(true, options), &format!("{DIR}/agent.js"))?;
    let _ = adb.shell(serial, &format!("am force-stop {id}"), SHORT);
    let run = format!("{DIR}/frida-inject -f {id} -s {DIR}/agent.js");
    let remote = match root_mode(serial) {
        Some(Root::Su) => format!("su -c {}", sh_quote(&run)),
        _ => run,
    };
    // A terminal on the device makes frida-inject print each line as it comes.
    let mut c = command(&adb.exe);
    c.args(["-s", serial, "shell", "-tt", &remote]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let child = c.spawn().context("starting Frida")?;
    let (adb2, serial2) = (adb.clone(), serial.to_string());
    let stop: Box<dyn FnOnce() + Send> = Box::new(move || {
        let _ = adb2.root(&serial2, "pkill -f frida-inject", SHORT);
    });
    frida::begin("android", serial, id, options, child, Some(stop))
}

// ---- files, logs and checks ----------------------------------------------------

fn data_roots(id: &str) -> [String; 3] {
    [format!("/data/data/{id}"), format!("/data/user_de/0/{id}"), format!("/sdcard/Android/data/{id}")]
}

/// A path is one of the app's own.
fn check_path(id: &str, path: &str) -> Result<()> {
    check_app(id)?;
    let ok = data_roots(id).iter().any(|r| path.starts_with(&format!("{r}/"))) && !path.contains("/../") && !path.ends_with("/..") && !path.chars().any(char::is_control);
    if !ok {
        bail!("that file is not in the app's data");
    }
    Ok(())
}

pub fn parse_files(text: &str) -> Vec<DataFile> {
    let mut out: Vec<DataFile> = text
        .lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, '|');
            let size = p.next()?.trim().parse().ok()?;
            let modified = p.next()?.trim().parse().ok()?;
            let path = p.next()?.to_string();
            Some(DataFile { kind: file_kind(&path), path, size, modified })
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Every file the app keeps, as root.
pub fn files(adb: &Adb, serial: &str, id: &str) -> Result<Vec<DataFile>> {
    check_app(id)?;
    let dirs = data_roots(id).iter().map(|d| sh_quote(d)).collect::<Vec<_>>().join(" ");
    let script = format!("for d in {dirs}; do [ -d \"$d\" ] && find \"$d\" -type f -exec stat -c '%s|%Y|%n' {{}} + 2>/dev/null; done | head -n 4000");
    let o = adb.root(serial, &script, Duration::from_secs(90))?;
    Ok(parse_files(&o.text()))
}

pub fn read_file(adb: &Adb, serial: &str, id: &str, path: &str, max: u64) -> Result<Vec<u8>> {
    check_path(id, path)?;
    adb.root_cat(serial, path, max)
}

/// The app's log lines: while it runs, its own; otherwise lines naming it.
pub fn logs(adb: &Adb, serial: &str, id: &str) -> Result<String> {
    check_app(id)?;
    let script = format!("P=$(pidof {id} | cut -d' ' -f1); if [ -n \"$P\" ]; then logcat -d -v time --pid=$P -t 1000; else logcat -d -v time -t 5000 | grep -F {id} | tail -n 500; fi");
    Ok(adb.shell(serial, &script, Duration::from_secs(60))?.text())
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub manifest: Option<Manifest>,
    pub manifest_error: Option<String>,
    pub data: Vec<Finding>,
}

/// Reads the app's manifest from its APK, and looks at how it keeps its data.
pub fn checks(adb: &Adb, serial: &str, id: &str) -> Result<Report> {
    check_app(id)?;
    let path = adb.shell(serial, &format!("pm path {id}"), SHORT)?.text();
    let base = path.lines().filter_map(|l| l.trim().strip_prefix("package:")).find(|p| p.ends_with("/base.apk")).or_else(|| path.lines().filter_map(|l| l.trim().strip_prefix("package:")).next()).map(str::to_string);
    let mut report = Report { manifest: None, manifest_error: None, data: vec![] };
    match base {
        Some(apk) => {
            let tmp = std::env::temp_dir().join(format!("plonix-apk-{}-{id}.apk", std::process::id()));
            let o = adb.run(Some(serial), &["pull", &apk, &tmp.to_string_lossy()], LONG)?;
            let read = (|| -> Result<Manifest> {
                if !o.ok {
                    bail!("copying the APK: {}", o.why());
                }
                let mut z = super::zip::Zip::open(&tmp)?;
                let m = z.find("AndroidManifest.xml").cloned().ok_or_else(|| anyhow!("the APK has no manifest"))?;
                Ok(axml::read_manifest(&axml::parse(&z.read(&m, 8 * 1024 * 1024)?)?))
            })();
            let _ = std::fs::remove_file(&tmp);
            match read {
                Ok(m) => report.manifest = Some(m),
                Err(e) => report.manifest_error = Some(format!("{e:#}")),
            }
        }
        None => report.manifest_error = Some(format!("{id} is not installed")),
    }
    if root_mode(serial).is_some() {
        let script = format!(
            "D=/data/data/{id}; [ -d $D/shared_prefs ] && grep -ilE 'password|passwd|secret|token|api_?key|bearer' $D/shared_prefs/* 2>/dev/null | head -n 20 | sed 's/^/prefs=/'; \
             find $D -type f -perm -o+r 2>/dev/null | head -n 20 | sed 's/^/world=/'; \
             [ -d /sdcard/Android/data/{id} ] && find /sdcard/Android/data/{id} -type f 2>/dev/null | head -n 20 | sed 's/^/shared=/'; true"
        );
        let t = adb.root(serial, &script, Duration::from_secs(60)).map(|o| o.text()).unwrap_or_default();
        let pick = |p: &str| -> Vec<String> { t.lines().filter_map(|l| l.strip_prefix(p)).map(|s| s.trim().to_string()).collect() };
        let names = |v: &[String]| v.iter().take(5).map(|p| p.rsplit('/').next().unwrap_or(p).to_string()).collect::<Vec<_>>().join(", ");
        let prefs = pick("prefs=");
        if !prefs.is_empty() {
            report.data.push(Finding { id: "prefs-secrets", level: "warn", title: "Secrets in settings files".into(), detail: format!("{} mention a password, token or key in plain text: {}. Open them on the Files tab.", prefs.len(), names(&prefs)) });
        }
        let world = pick("world=");
        if !world.is_empty() {
            report.data.push(Finding { id: "world-readable", level: "warn", title: "Files other apps can read".into(), detail: format!("{} file(s) in the app's private folder are readable by everyone: {}.", world.len(), names(&world)) });
        }
        let shared = pick("shared=");
        if !shared.is_empty() {
            report.data.push(Finding { id: "shared-storage", level: "info", title: "Files on shared storage".into(), detail: format!("The app keeps {} file(s) where other apps with storage access can read them: {}.", shared.len(), names(&shared)) });
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_CA: &str = "-----BEGIN CERTIFICATE-----
MIIBnzCCAUWgAwIBAgIUJBQRekkB9CJKZEjx6Xd7UyHA9HgwCgYIKoZIzj0EAwIw
JTESMBAGA1UEAwwJUGxvbml4IENBMQ8wDQYDVQQKDAZQbG9uaXgwHhcNMjYxMjMx
MTA1MTIyWhcNMzYxMjI4MTA1MTIyWjAlMRIwEAYDVQQDDAlQbG9uaXggQ0ExDzAN
BgNVBAoMBlBsb25peDBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABEbNp8vSGMUD
XOfbsKbzXm0Mpav9si1Vhp84BZa9KC32fpiDU/TdgYI9ymb4ZW9DMruekzPLeELW
QG/0MuqzImejUzBRMB0GA1UdDgQWBBTC7Onc0dbalVEayISZBNYbDoRzNzAfBgNV
HSMEGDAWgBTC7Onc0dbalVEayISZBNYbDoRzNzAPBgNVHRMBAf8EBTADAQH/MAoG
CCqGSM49BAMCA0gAMEUCIQDYmEDl4fFYVRkmaT0zcRmcp1Evue4gnhybGf9KhszJ
2wIgYG8lW+aqrtTae1DpxM7jA+HszvWf7B4sIcj3vgFppO8=
-----END CERTIFICATE-----
";

    #[test]
    fn names_the_certificate_the_way_android_looks_it_up() {
        // `openssl x509 -subject_hash_old` says 3b7d64f3 for this certificate.
        assert_eq!(ca_file_name(TEST_CA).unwrap(), "3b7d64f3.0");
        let hex: String = md5(b"").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "d41d8cd98f00b204e9800998ecf8427e");
        let hex: String = md5(b"The quick brown fox jumps over the lazy dog").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "9e107d9d372bb6826bd81d3542a419d6");
        let s = ca_script("3b7d64f3.0");
        assert!(s.contains("/apex/com.android.conscrypt/cacerts") && s.contains("nsenter --mount=/proc/$Z/ns/mnt"));
        assert!(s.contains("CERT=/data/local/tmp/plonix/3b7d64f3.0"));
    }

    #[test]
    fn reads_devices_packages_and_files() {
        let d = parse_devices("* daemon started successfully\nList of devices attached\nemulator-5580          device product:sdk_gphone64_arm64 model:sdk_gphone64_arm64 device:emu64a transport_id:1\nR58M12345 unauthorized usb:1-1 transport_id:2\n\n");
        assert_eq!(d.len(), 2);
        assert!(d[0].plonix && d[0].emulator && d[0].state == "device");
        assert_eq!(d[0].model, "sdk gphone64 arm64");
        assert_eq!((d[1].serial.as_str(), d[1].state.as_str(), d[1].emulator), ("R58M12345", "unauthorized", false));
        let a = parse_packages("package:/data/app/~~x==/io.plonix.shop-1/base.apk=io.plonix.shop\npackage:/data/app/a=b/base.apk=com.a.b\npackage:/x=bad;id\n");
        assert_eq!(a.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["com.a.b", "io.plonix.shop"]);
        assert_eq!(a[1].apk, "/data/app/~~x==/io.plonix.shop-1/base.apk");
        let f = parse_files("120|1735600000|/data/data/a/databases/x.db\n9|1735600001|/data/data/a/shared_prefs/p.xml\nbad line\n");
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].kind, "database");
        assert_eq!(f[1].size, 9);
    }

    #[test]
    fn only_the_apps_own_files_are_read() {
        assert!(check_path("io.plonix.shop", "/data/data/io.plonix.shop/shared_prefs/a.xml").is_ok());
        assert!(check_path("io.plonix.shop", "/sdcard/Android/data/io.plonix.shop/files/x").is_ok());
        assert!(check_path("io.plonix.shop", "/data/data/io.plonix.shop/../other/x").is_err());
        assert!(check_path("io.plonix.shop", "/data/data/io.plonix.shopper/x").is_err());
        assert!(check_path("io.plonix.shop", "/etc/hosts").is_err());
        assert!(check_path("a;b", "/data/data/a;b/x").is_err());
        assert_eq!(proxy_port("127.0.0.1:8080").unwrap(), 8080);
        assert!(proxy_port("").is_err());
    }

    /// The whole Android flow on a real emulator: downloads the Android tools
    /// and an image (about 2 GB), boots it, gets it ready, checks that apps see
    /// the Plonix certificate and that Frida runs the script inside an app.
    /// Run by .github/workflows/mobile.yml on a runner with KVM:
    /// `PLONIX_EMULATOR_HEADLESS=1 cargo test -p plonix-core --lib on_a_real_emulator -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn on_a_real_emulator() {
        use std::io::Read as _;
        let root = std::env::var_os("PLONIX_E2E_HOME").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("plonix-mobile-e2e"));
        let home = Home { root };
        std::fs::create_dir_all(&home.root).unwrap();
        let say = |s: &str| eprintln!("[e2e] {s}");

        // 1. The Android tools, from Google's lists.
        if !sdk::state(&home).ready() {
            let p = sdk::plan(&home).unwrap();
            say(&format!("downloading {} archives, {} bytes", p.archives.len(), p.total));
            sdk::start_setup(&home);
            let deadline = Instant::now() + Duration::from_secs(1800);
            loop {
                let s = sdk::setup_progress();
                if s.progress.stage == crate::chromium::Stage::Done {
                    break;
                }
                assert!(s.progress.stage != crate::chromium::Stage::Failed, "setup failed: {:?}", s.progress.error);
                assert!(Instant::now() < deadline, "setup took too long");
                std::thread::sleep(Duration::from_secs(5));
            }
        }
        assert!(sdk::state(&home).ready());

        // 2. A stand-in for Plonix's proxy, counting connections.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = listener.local_addr().unwrap().to_string();
        let seen = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let mut b = [0u8; 512];
                let n = s.read(&mut b).unwrap_or(0);
                seen2.lock().unwrap().push(String::from_utf8_lossy(&b[..n]).lines().next().unwrap_or("").to_string());
            }
        });
        let (ca_pem, _) = crate::ca::CertAuthority::generate_pem().unwrap();

        // 3. Start and get ready, as the Start button does.
        let (h2, c2, p2) = (home.clone(), ca_pem.clone(), proxy.clone());
        super::super::run_job("e2e", sdk::SERIAL, move |steps| start_plonix(&h2, &c2, &p2, steps)).unwrap();
        loop {
            let j = super::super::job().unwrap();
            if !j.running {
                for s in &j.steps {
                    say(&format!("{} {} {}", s.state, s.title, s.detail));
                }
                assert!(j.error.is_none(), "start failed: {:?}\n{}", j.error, sdk::emulator_log(&home));
                assert!(j.steps.iter().all(|s| s.state == "ok"), "{:?}", j.steps);
                break;
            }
            std::thread::sleep(Duration::from_secs(3));
        }
        let adb = Adb::find(&home).unwrap();
        let r = look(&adb, sdk::SERIAL, &ca_pem, &proxy).unwrap();
        assert!(r.root.is_some() && r.proxy && r.cert && r.frida, "{:?}", r.checks);

        // 4. A freshly started app sees the certificate in its own mount namespace.
        let name = ca_file_name(&ca_pem).unwrap();
        launch(&adb, sdk::SERIAL, "com.android.settings").unwrap_or_else(|_| {
            adb.shell(sdk::SERIAL, "am start -a android.settings.SETTINGS", SHORT).unwrap();
        });
        std::thread::sleep(Duration::from_secs(4));
        let check = format!("P=$(pidof com.android.settings | cut -d' ' -f1); ls /proc/$P/root/apex/com.android.conscrypt/cacerts/{name} /proc/$P/root/system/etc/security/cacerts/{name} 2>&1");
        let o = adb.root(sdk::SERIAL, &check, SHORT).unwrap().text();
        say(&o);
        assert!(o.contains(&format!("cacerts/{name}")) && !o.contains("No such file"), "the app does not see the certificate: {o}");

        // 5. What the screen reads about an app.
        let list = apps(&adb, sdk::SERIAL).unwrap();
        say(&format!("{} apps of the user's", list.len()));
        let report = checks(&adb, sdk::SERIAL, "com.android.settings").unwrap();
        let m = report.manifest.unwrap_or_else(|| panic!("no manifest: {:?}", report.manifest_error));
        assert_eq!(m.package, "com.android.settings");
        say(&format!("settings manifest: {} exported, {} checks", m.exported.len(), m.checks.len()));
        let files = files(&adb, sdk::SERIAL, "com.android.settings").unwrap();
        say(&format!("{} files", files.len()));
        assert!(logs(&adb, sdk::SERIAL, "com.android.settings").is_ok());

        // 6. Frida inside an app: the script starts and its hooks go in.
        start_frida(&home, sdk::SERIAL, "com.android.settings", Options::default()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let s = frida::status();
            let ready: Vec<&str> = s.events.iter().filter(|e| e.kind == "ready").map(|e| e.what.as_str()).collect();
            if s.events.iter().any(|e| e.kind == "started") && ready.contains(&"Android trust check") && ready.contains(&"Root files hidden") {
                say(&format!("frida ready: {ready:?}"));
                break;
            }
            assert!(Instant::now() < deadline, "Frida did not get going: running={} ended={:?} events={:?}", s.running, s.ended, s.events);
            std::thread::sleep(Duration::from_secs(2));
        }
        frida::stop();

        // 7. Traffic: the device's proxy reaches the stand-in (soft: needs an app that goes online).
        let _ = adb.shell(sdk::SERIAL, "am start -a android.intent.action.VIEW -d http://example.com/plonix-e2e", SHORT);
        std::thread::sleep(Duration::from_secs(20));
        say(&format!("proxy saw: {:?}", seen.lock().unwrap()));

        proxy_off(&adb, sdk::SERIAL, &proxy).unwrap();
        assert!(!look(&adb, sdk::SERIAL, &ca_pem, &proxy).unwrap().proxy);
        if std::env::var_os("PLONIX_E2E_KEEP").is_none() {
            let _ = stop_plonix(&home);
        }
    }

}
