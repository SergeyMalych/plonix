//! The iOS Simulator, on a Mac with Xcode, through `xcrun simctl`.
//!
//! What works: start a simulated iPhone ("Plonix iPhone", made from the
//! newest iOS runtime Xcode has), trust the Plonix certificate in it
//! (`simctl keychain add-root-cert`), send its traffic through Plonix (the
//! Simulator uses the Mac's own network settings, so this sets the Mac's web
//! proxy, and Stop puts the old one back), install a build made for the
//! Simulator, Frida inside it, its files (the app's container is a folder on
//! the Mac) and its log.
//!
//! What it cannot do, said plainly on the screen: run App Store apps or
//! builds for real iPhones. Those are built for another processor mode and
//! encrypted; the Simulator runs only builds made for it, which the app's
//! developers can hand over. A real iPhone can still send its traffic through
//! Plonix: set its Wi-Fi proxy to this Mac and install the certificate from
//! http://plonix/ (see the Phone section of the screen).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Check, DataFile, Out, Steps, command, exec, file_kind, sh_quote, valid_app_id};
use crate::mobile::axml::Finding;
use crate::mobile::frida::{self, Build, Options};
use crate::paths::Home;

pub const NAME: &str = "Plonix iPhone";
const SHORT: Duration = Duration::from_secs(60);
const LONG: Duration = Duration::from_secs(600);

/// The Simulator is there: a Mac with Xcode (not only its command-line tools).
pub fn available() -> bool {
    cfg!(target_os = "macos") && Path::new("/usr/bin/xcrun").is_file() && simctl(&["help"], Duration::from_secs(20)).is_ok_and(|o| o.ok)
}

fn simctl(args: &[&str], timeout: Duration) -> Result<Out> {
    let mut c = command("/usr/bin/xcrun");
    c.arg("simctl").args(args);
    exec(c, timeout)
}

/// simctl puts the reason on the line after "An error was encountered".
fn full_why(o: &super::Out) -> String {
    let e = if o.err.trim().is_empty() { o.text() } else { o.err.clone() };
    let s: Vec<&str> = e.lines().map(str::trim).filter(|l| !l.is_empty()).take(3).collect();
    if s.is_empty() { o.why() } else { s.join(" ").chars().take(400).collect() }
}

fn simctl_ok(args: &[&str], timeout: Duration) -> Result<String> {
    let o = simctl(args, timeout)?;
    if !o.ok {
        bail!("{}", full_why(&o));
    }
    Ok(o.text())
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Sim {
    pub udid: String,
    pub name: String,
    pub state: String,
    pub runtime: String,
    pub plonix: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct State {
    pub xcode: bool,
    pub devices: Vec<Sim>,
    /// iOS runtimes Xcode has, newest last.
    pub runtimes: Vec<String>,
}

/// Reads `simctl list -j devices runtimes`.
pub fn parse_list(v: &Value) -> State {
    let mut runtimes: Vec<(String, String)> = v["runtimes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["isAvailable"].as_bool().unwrap_or(true) && r["platform"].as_str().unwrap_or("iOS") == "iOS" && r["identifier"].as_str().is_some_and(|i| i.contains("iOS")))
        .map(|r| (r["identifier"].as_str().unwrap_or_default().to_string(), r["name"].as_str().unwrap_or_default().to_string()))
        .collect();
    runtimes.sort_by_key(|(id, _)| version_key(id));
    let mut devices = vec![];
    if let Some(map) = v["devices"].as_object() {
        for (rt, list) in map {
            let Some((_, rname)) = runtimes.iter().find(|(id, _)| id == rt) else { continue };
            for d in list.as_array().into_iter().flatten() {
                if !d["isAvailable"].as_bool().unwrap_or(true) {
                    continue;
                }
                let name = d["name"].as_str().unwrap_or_default().to_string();
                devices.push(Sim { udid: d["udid"].as_str().unwrap_or_default().to_string(), plonix: name == NAME, name, state: d["state"].as_str().unwrap_or_default().to_string(), runtime: rname.clone() });
            }
        }
    }
    devices.sort_by(|a, b| b.plonix.cmp(&a.plonix).then((b.state == "Booted").cmp(&(a.state == "Booted"))).then(a.name.cmp(&b.name)));
    State { xcode: true, devices, runtimes: runtimes.into_iter().map(|(id, _)| id).collect() }
}

fn version_key(id: &str) -> Vec<u32> {
    id.rsplit("iOS-").next().unwrap_or("").split('-').filter_map(|p| p.parse().ok()).collect()
}

pub fn state() -> Result<State> {
    if !available() {
        return Ok(State::default());
    }
    let t = simctl_ok(&["list", "-j", "devices", "runtimes"], SHORT)?;
    Ok(parse_list(&serde_json::from_str(&t).context("reading simctl's list")?))
}

/// A plain current iPhone the runtime can run: the newest that is not a
/// Plus, Max, mini, SE or e. Taken from the runtime's own list, since a
/// newer iPhone than the runtime knows makes `simctl create` fail.
pub fn pick_iphone(runtimes: &Value, runtime: &str) -> Option<(String, String)> {
    let r = runtimes["runtimes"].as_array()?.iter().find(|r| r["identifier"].as_str() == Some(runtime))?;
    let types: Vec<(String, String)> = r["supportedDeviceTypes"]
        .as_array()?
        .iter()
        .filter(|d| d["productFamily"].as_str() == Some("iPhone") || d["name"].as_str().is_some_and(|n| n.starts_with("iPhone")))
        .map(|d| (d["identifier"].as_str().unwrap_or_default().to_string(), d["name"].as_str().unwrap_or_default().to_string()))
        .filter(|(id, _)| !id.is_empty())
        .collect();
    let plain = |n: &str| !["Max", "Plus", "mini", "SE", "Air"].iter().any(|w| n.contains(w)) && !n.ends_with('e');
    types.iter().rev().find(|(_, n)| plain(n)).or(types.last()).cloned()
}

/// The Plonix iPhone, made if there is none.
fn plonix_device() -> Result<Sim> {
    let st = state()?;
    if let Some(d) = st.devices.iter().find(|d| d.plonix) {
        return Ok(d.clone());
    }
    let runtime = st.runtimes.last().cloned().ok_or_else(|| anyhow!("Xcode has no iOS Simulator runtime yet: open Xcode › Settings › Components and get iOS, then try again"))?;
    let list: Value = serde_json::from_str(&simctl_ok(&["list", "-j", "runtimes"], SHORT)?)?;
    let pick = pick_iphone(&list, &runtime).ok_or_else(|| anyhow!("Xcode lists no iPhone for {runtime}"))?;
    let udid = simctl_ok(&["create", NAME, &pick.0, &runtime], SHORT).map_err(|e| anyhow!("making the Plonix iPhone ({} on {runtime}): {e}", pick.1))?.trim().to_string();
    Ok(Sim { udid, name: NAME.into(), state: "Shutdown".into(), runtime: runtime_name(&runtime), plonix: true })
}

/// "com.apple.CoreSimulator.SimRuntime.iOS-26-5" → "iOS 26.5".
fn runtime_name(id: &str) -> String {
    match id.rsplit_once("iOS-") {
        Some((_, v)) => format!("iOS {}", v.replace('-', ".")),
        None => id.to_string(),
    }
}

fn check_udid(udid: &str) -> Result<()> {
    if udid.len() != 36 || !udid.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        bail!("that is not a simulator");
    }
    Ok(())
}

/// Starts the Plonix iPhone (or the one given), shows it, trusts the certificate.
pub fn start(udid: Option<&str>, ca_pem: &str, steps: &Steps) -> Result<()> {
    if !available() {
        bail!("the iOS Simulator needs a Mac with Xcode");
    }
    steps.set("boot", "Start the simulator", "busy", "");
    let dev = match udid {
        Some(u) => {
            check_udid(u)?;
            state()?.devices.into_iter().find(|d| d.udid == u).ok_or_else(|| anyhow!("that simulator is gone"))?
        }
        None => plonix_device()?,
    };
    if dev.state != "Booted" {
        let o = simctl(&["boot", &dev.udid], SHORT)?;
        if !o.ok && !o.why().contains("current state: Booted") {
            bail!("starting the simulator: {}", full_why(&o));
        }
    }
    let mut open = command("/usr/bin/open");
    open.args(["-a", "Simulator", "--args", "-CurrentDeviceUDID", &dev.udid]);
    let _ = exec(open, SHORT);
    let _ = simctl(&["bootstatus", &dev.udid, "-b"], Duration::from_secs(300));
    steps.set("boot", "Start the simulator", "ok", format!("{} · {}", dev.name, dev.runtime));
    steps.set("cert", "Plonix certificate trusted", "busy", "");
    trust_ca(&dev.udid, ca_pem)?;
    steps.set("cert", "Plonix certificate trusted", "ok", "As a trusted root in the simulator");
    steps.result(dev.udid);
    Ok(())
}

pub fn trust_ca(udid: &str, ca_pem: &str) -> Result<()> {
    check_udid(udid)?;
    let tmp = std::env::temp_dir().join(format!("plonix-ca-{}.pem", std::process::id()));
    std::fs::write(&tmp, ca_pem)?;
    let o = simctl(&["keychain", udid, "add-root-cert", &tmp.to_string_lossy()], SHORT);
    let _ = std::fs::remove_file(&tmp);
    let o = o?;
    if !o.ok {
        bail!("adding the certificate: {}", full_why(&o));
    }
    Ok(())
}

pub fn shutdown(udid: &str) -> Result<()> {
    check_udid(udid)?;
    simctl_ok(&["shutdown", udid], SHORT).map(|_| ())
}

// ---- the Mac's proxy ---------------------------------------------------------

/// The Mac's web proxy settings on one network service, to put back later.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ProxyState {
    pub service: String,
    pub web: (bool, String, u16),
    pub secure: (bool, String, u16),
}

fn networksetup(args: &[&str]) -> Result<Out> {
    let mut c = command("/usr/sbin/networksetup");
    c.args(args);
    exec(c, SHORT)
}

/// Reads `networksetup -getwebproxy` output.
pub fn parse_proxy(t: &str) -> (bool, String, u16) {
    let get = |k: &str| t.lines().find_map(|l| l.strip_prefix(k)).map(|v| v.trim().to_string()).unwrap_or_default();
    (get("Enabled:") == "Yes", get("Server:"), get("Port:").parse().unwrap_or(0))
}

/// The network service the Mac's default route goes through, such as "Wi-Fi".
pub fn parse_service(order: &str, device: &str) -> Option<String> {
    let lines: Vec<&str> = order.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        if l.contains(&format!("Device: {device})")) {
            let name = lines.get(i.wrapping_sub(1))?.trim();
            let name = name.split_once(") ").map(|(_, n)| n).unwrap_or(name);
            return Some(name.trim_start_matches('*').trim().to_string());
        }
    }
    None
}

fn service() -> Result<String> {
    let mut route = command("/sbin/route");
    route.args(["-n", "get", "default"]);
    let r = exec(route, SHORT)?.text();
    let dev = r.lines().find_map(|l| l.trim().strip_prefix("interface:")).map(|s| s.trim().to_string()).ok_or_else(|| anyhow!("this Mac has no network connection"))?;
    let order = networksetup(&["-listnetworkserviceorder"])?.text();
    parse_service(&order, &dev).ok_or_else(|| anyhow!("could not tell which network service {dev} is"))
}

fn saved(home: &Home) -> PathBuf {
    home.tools_dir().join("ios").join("proxy-before.json")
}

/// Runs networksetup, asking macOS for admin rights if it needs them.
fn set(args: &[&str]) -> Result<()> {
    let o = networksetup(args)?;
    if o.ok && !o.text().contains("Error") {
        return Ok(());
    }
    let line = std::iter::once("/usr/sbin/networksetup".to_string()).chain(args.iter().map(|a| sh_quote(a))).collect::<Vec<_>>().join(" ");
    let script = format!("do shell script {} with administrator privileges", applescript_quote(&line));
    let mut c = command("/usr/bin/osascript");
    c.args(["-e", &script]);
    let o = exec(c, Duration::from_secs(300))?;
    if !o.ok {
        bail!("changing the Mac's proxy: {}", o.why());
    }
    Ok(())
}

fn applescript_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn proxy_state() -> Result<ProxyState> {
    let service = service()?;
    let web = parse_proxy(&networksetup(&["-getwebproxy", &service])?.text());
    let secure = parse_proxy(&networksetup(&["-getsecurewebproxy", &service])?.text());
    Ok(ProxyState { service, web, secure })
}

/// Whether the Mac's proxy points at Plonix now.
pub fn proxy_is_plonix(p: &ProxyState, proxy: &str) -> bool {
    let port = proxy.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(0);
    p.web.0 && p.secure.0 && p.web.2 == port && p.secure.2 == port && ["127.0.0.1", "localhost"].contains(&p.secure.1.as_str())
}

pub fn proxy_on(home: &Home, proxy: &str) -> Result<()> {
    let port = proxy.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()).filter(|p| *p > 0).ok_or_else(|| anyhow!("Plonix's proxy is not running"))?;
    let before = proxy_state()?;
    if !proxy_is_plonix(&before, proxy) {
        let f = saved(home);
        std::fs::create_dir_all(f.parent().unwrap())?;
        std::fs::write(&f, serde_json::to_vec_pretty(&before)?)?;
    }
    let p = port.to_string();
    set(&["-setwebproxy", &before.service, "127.0.0.1", &p])?;
    set(&["-setsecurewebproxy", &before.service, "127.0.0.1", &p])?;
    Ok(())
}

/// Puts the Mac's proxy back the way it was before Plonix changed it.
pub fn proxy_off(home: &Home) -> Result<()> {
    let f = saved(home);
    let before: Option<ProxyState> = std::fs::read(&f).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let service = before.as_ref().map(|b| b.service.clone()).map(Ok).unwrap_or_else(service)?;
    match &before {
        Some(b) if b.web.0 && !b.web.1.is_empty() => set(&["-setwebproxy", &service, &b.web.1, &b.web.2.to_string()])?,
        _ => set(&["-setwebproxystate", &service, "off"])?,
    }
    match &before {
        Some(b) if b.secure.0 && !b.secure.1.is_empty() => set(&["-setsecurewebproxy", &service, &b.secure.1, &b.secure.2.to_string()])?,
        _ => set(&["-setsecurewebproxystate", &service, "off"])?,
    }
    let _ = std::fs::remove_file(f);
    Ok(())
}

// ---- apps --------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub path: String,
}

/// Reads `simctl listapps` (converted to JSON): the user's own apps.
pub fn parse_apps(v: &Value) -> Vec<App> {
    let mut out: Vec<App> = v
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, a)| a["ApplicationType"].as_str() == Some("User"))
        .map(|(id, a)| App {
            id: id.clone(),
            name: a["CFBundleDisplayName"].as_str().or(a["CFBundleName"].as_str()).unwrap_or(id).to_string(),
            path: a["Path"].as_str().unwrap_or_default().to_string(),
        })
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// A property list file (or plist text from stdin) read as JSON.
fn plist_json(path: &Path) -> Result<Value> {
    let mut c = command("/usr/bin/plutil");
    c.args(["-convert", "json", "-o", "-"]).arg(path);
    let o = exec(c, SHORT)?;
    if !o.ok {
        bail!("reading {}: {}", path.display(), o.why());
    }
    serde_json::from_slice(&o.out).context("reading the property list")
}

pub fn apps(udid: &str) -> Result<Vec<App>> {
    check_udid(udid)?;
    let o = simctl(&["listapps", udid], SHORT)?;
    if !o.ok {
        bail!("{}", o.why());
    }
    let tmp = std::env::temp_dir().join(format!("plonix-apps-{}.plist", std::process::id()));
    std::fs::write(&tmp, &o.out)?;
    let v = plist_json(&tmp);
    let _ = std::fs::remove_file(&tmp);
    Ok(parse_apps(&v?))
}

/// Why an app bundle will not run in the Simulator, from its Info.plist.
pub fn simulator_build_problem(info: &Value) -> Option<String> {
    let platforms: Vec<&str> = info["CFBundleSupportedPlatforms"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let dt = info["DTPlatformName"].as_str().unwrap_or("");
    if platforms.contains(&"iPhoneSimulator") || dt == "iphonesimulator" {
        return None;
    }
    Some(
        "This is a build for real iPhones (from the App Store or for testers), and the iOS Simulator runs only builds made for it. Ask the app's developers for a simulator build (Xcode: build for “Any iOS Simulator Device” and zip the .app). A real iPhone's traffic can still go through Plonix: see Phone."
            .into(),
    )
}

/// Installs a simulator build: an .app folder, a zip of one, or an .ipa.
pub fn install(udid: &str, file: &Path) -> Result<String> {
    check_udid(udid)?;
    let dir = std::env::temp_dir().join(format!("plonix-ios-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let r = (|| -> Result<String> {
        let app = if file.is_dir() && file.extension().is_some_and(|e| e == "app") {
            file.to_path_buf()
        } else {
            crate::chromium::unzip(file, &dir).context("that file is not an iOS app (.ipa, or a zipped .app)")?;
            find_app(&dir, 0).ok_or_else(|| anyhow!("there is no .app inside that file"))?
        };
        let info = plist_json(&app.join("Info.plist"))?;
        if let Some(why) = simulator_build_problem(&info) {
            bail!("{why}");
        }
        let o = simctl(&["install", udid, &app.to_string_lossy()], LONG)?;
        if !o.ok {
            bail!("the simulator refused the app: {}", o.why());
        }
        Ok(info["CFBundleIdentifier"].as_str().unwrap_or_default().to_string())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    r
}

fn find_app(dir: &Path, depth: u32) -> Option<PathBuf> {
    if depth > 3 {
        return None;
    }
    let entries: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir() && !p.ends_with("__MACOSX")).collect();
    if let Some(a) = entries.iter().find(|p| p.extension().is_some_and(|e| e == "app")) {
        return Some(a.clone());
    }
    entries.iter().find_map(|p| find_app(p, depth + 1))
}

fn check_app(id: &str) -> Result<()> {
    if !valid_app_id(id) {
        bail!("that is not an app id");
    }
    Ok(())
}

/// Opens the app; its process id.
pub fn launch(udid: &str, id: &str) -> Result<u32> {
    check_udid(udid)?;
    check_app(id)?;
    // The first launch after a boot can take a minute or more on a busy Mac.
    let t = simctl_ok(&["launch", "--terminate-running-process", udid, id], Duration::from_secs(180))?;
    t.rsplit(':').next().and_then(|p| p.trim().parse().ok()).ok_or_else(|| anyhow!("the simulator did not say the app started"))
}

pub fn terminate(udid: &str, id: &str) -> Result<()> {
    check_udid(udid)?;
    check_app(id)?;
    // Right after a launch, or on a busy Mac, the simulator can take a while to answer.
    let _ = simctl(&["terminate", udid, id], Duration::from_secs(180))?;
    Ok(())
}

pub fn uninstall(udid: &str, id: &str) -> Result<()> {
    check_udid(udid)?;
    check_app(id)?;
    simctl_ok(&["uninstall", udid, id], SHORT).map(|_| ())
}

pub fn open_link(udid: &str, link: &str) -> Result<()> {
    check_udid(udid)?;
    if link.len() > 4000 || link.chars().any(char::is_control) || !link.contains(':') {
        bail!("that is not a link");
    }
    simctl_ok(&["openurl", udid, link], SHORT).map(|_| ())
}

/// Opens the app with Frida in it. Frida needs to reach into the app's
/// process; when macOS does not let it as the user, it asks for admin rights.
pub fn start_frida(home: &Home, udid: &str, id: &str, options: Options) -> Result<()> {
    check_udid(udid)?;
    check_app(id)?;
    let b = Build::mac().ok_or_else(|| anyhow!("the iOS Simulator needs a Mac"))?;
    let exe = if frida::installed(home, b) { frida::path(home, b) } else { frida::install(home, b, &|_| {})? };
    let dir = home.tools_dir().join("ios");
    std::fs::create_dir_all(&dir)?;
    let script = dir.join("agent.js");
    std::fs::write(&script, frida::script(false, options))?;
    let pid = launch(udid, id)?;
    let (u, i) = (udid.to_string(), id.to_string());
    let stop: Box<dyn FnOnce() + Send> = Box::new(move || {
        let _ = terminate(&u, &i);
    });
    // As the user first.
    let mut c = command(&exe);
    c.args(["-p", &pid.to_string(), "-s"]).arg(&script).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = c.spawn().context("starting Frida")?;
    let deadline = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < deadline {
        if child.try_wait()?.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if child.try_wait()?.is_none() {
        return frida::begin("ios", udid, id, options, child, Some(stop));
    }
    // macOS said no: once more with admin rights, writing to a log.
    let log = dir.join("frida.log");
    let _ = std::fs::remove_file(&log);
    let line = format!("{} -p {pid} -s {} > {} 2>&1 &", sh_quote(&exe.to_string_lossy()), sh_quote(&script.to_string_lossy()), sh_quote(&log.to_string_lossy()));
    let mut c = command("/usr/bin/osascript");
    c.args(["-e", &format!("do shell script {} with administrator privileges", applescript_quote(&line))]);
    let o = exec(c, Duration::from_secs(300))?;
    if !o.ok {
        bail!("Frida needs admin rights to look inside the app: {}", o.why());
    }
    frida::begin_file("ios", udid, id, options, log, Some(stop))
}

// ---- files, logs and checks --------------------------------------------------

fn container(udid: &str, id: &str, kind: &str) -> Result<PathBuf> {
    check_udid(udid)?;
    check_app(id)?;
    let p = PathBuf::from(simctl_ok(&["get_app_container", udid, id, kind], SHORT)?.trim());
    if !p.is_dir() {
        bail!("the app's {kind} folder is not there");
    }
    Ok(p)
}

pub fn files(udid: &str, id: &str) -> Result<(String, Vec<DataFile>)> {
    let root = container(udid, id, "data")?;
    let mut out = vec![];
    walk(&root, &mut out, 0);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((root.to_string_lossy().to_string(), out))
}

fn walk(dir: &Path, out: &mut Vec<DataFile>, depth: u32) {
    if depth > 12 || out.len() >= 4000 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.filter_map(|e| e.ok()) {
        let Ok(meta) = e.metadata() else { continue };
        let p = e.path();
        if meta.is_dir() {
            walk(&p, out, depth + 1);
        } else if meta.is_file() {
            let modified = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
            let path = p.to_string_lossy().to_string();
            out.push(DataFile { kind: file_kind(&path), path, size: meta.len(), modified });
        }
        if out.len() >= 4000 {
            return;
        }
    }
}

pub fn read_file(udid: &str, id: &str, path: &str, max: u64) -> Result<Vec<u8>> {
    let root = crate::paths::canonical(&container(udid, id, "data")?)?;
    let p = crate::paths::canonical(Path::new(path)).context("that file is gone")?;
    if !p.starts_with(&root) || !p.is_file() {
        bail!("that file is not in the app's data");
    }
    let mut f = std::fs::File::open(&p)?;
    let mut b = vec![];
    use std::io::Read;
    (&mut f).take(max).read_to_end(&mut b)?;
    Ok(b)
}

fn executable(udid: &str, id: &str) -> Result<String> {
    let app = container(udid, id, "app")?;
    let info = plist_json(&app.join("Info.plist"))?;
    Ok(info["CFBundleExecutable"].as_str().unwrap_or(id).to_string())
}

pub fn logs(udid: &str, id: &str) -> Result<String> {
    let exe = executable(udid, id)?;
    let pred = format!("process == \"{}\"", exe.replace('"', ""));
    let o = simctl(&["spawn", udid, "log", "show", "--last", "15m", "--style", "compact", "--predicate", &pred], Duration::from_secs(120))?;
    Ok(o.text().lines().rev().take(1000).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n"))
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Report {
    pub id: String,
    pub version: String,
    pub min_os: String,
    pub links: Vec<String>,
    pub checks: Vec<Finding>,
}

/// What an app's Info.plist and entitlements say.
pub fn read_info(info: &Value, entitlements: &str) -> Report {
    let mut r = Report {
        id: info["CFBundleIdentifier"].as_str().unwrap_or_default().to_string(),
        version: info["CFBundleShortVersionString"].as_str().unwrap_or_default().to_string(),
        min_os: info["MinimumOSVersion"].as_str().unwrap_or_default().to_string(),
        ..Report::default()
    };
    let ats = &info["NSAppTransportSecurity"];
    if ats["NSAllowsArbitraryLoads"].as_bool() == Some(true) {
        r.checks.push(Finding { id: "ats-off", level: "warn", title: "Plain HTTP allowed everywhere".into(), detail: "NSAllowsArbitraryLoads is on: App Transport Security does not require TLS for any host.".into() });
    }
    if let Some(domains) = ats["NSExceptionDomains"].as_object() {
        let open: Vec<&str> = domains.iter().filter(|(_, d)| d["NSExceptionAllowsInsecureHTTPLoads"].as_bool() == Some(true) || d["NSTemporaryExceptionAllowsInsecureHTTPLoads"].as_bool() == Some(true)).map(|(k, _)| k.as_str()).collect();
        if !open.is_empty() {
            r.checks.push(Finding { id: "ats-domains", level: "warn", title: format!("Plain HTTP allowed for {} host{}", open.len(), if open.len() == 1 { "" } else { "s" }), detail: open.join(", ") });
        }
    }
    for t in info["CFBundleURLTypes"].as_array().into_iter().flatten() {
        for s in t["CFBundleURLSchemes"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            r.links.push(format!("{s}://"));
        }
    }
    if !r.links.is_empty() {
        r.checks.push(Finding { id: "links", level: "info", title: format!("{} link scheme{} the app opens", r.links.len(), if r.links.len() == 1 { "" } else { "s" }), detail: "Links from web pages and other apps land in the app: test what each does with its parameters.".into() });
    }
    if entitlements.contains("<key>get-task-allow</key>") && entitlements.split("<key>get-task-allow</key>").nth(1).is_some_and(|s| s.trim_start().starts_with("<true/>")) {
        r.checks.push(Finding { id: "debuggable", level: "info", title: "Debug build".into(), detail: "get-task-allow is set: debuggers may attach. Normal for a simulator build; an App Store build must not have it.".into() });
    }
    r
}

pub fn checks(udid: &str, id: &str) -> Result<Report> {
    let app = container(udid, id, "app")?;
    let info = plist_json(&app.join("Info.plist"))?;
    let mut c = command("/usr/bin/codesign");
    c.args(["-d", "--entitlements", "-", "--xml"]).arg(&app);
    let ent = exec(c, SHORT).map(|o| o.text()).unwrap_or_default();
    let mut r = read_info(&info, &ent);
    if let Ok((_, files)) = files(udid, id) {
        let prefs: Vec<&DataFile> = files.iter().filter(|f| f.kind == "prefs").collect();
        let mut hits = vec![];
        for f in prefs.iter().take(40) {
            if let Ok(v) = plist_json(Path::new(&f.path))
                && v.as_object().is_some_and(|m| m.keys().any(|k| super::looks_secret(k)))
            {
                hits.push(f.path.rsplit('/').next().unwrap_or(&f.path).to_string());
            }
        }
        if !hits.is_empty() {
            r.checks.push(Finding { id: "prefs-secrets", level: "warn", title: "Secrets in settings files".into(), detail: format!("{} keep a password, token or key in plain text: {}. Open them on the Files tab.", hits.len(), hits.join(", ")) });
        }
    }
    Ok(r)
}

/// The steps on the screen for a simulator.
pub fn look(home: &Home, proxy: &str, udid: &str) -> Vec<Check> {
    let p = proxy_state().ok();
    let on = p.as_ref().is_some_and(|p| proxy_is_plonix(p, proxy));
    let _ = home;
    vec![
        Check::new("boot", "Simulator running", if state().ok().is_some_and(|s| s.devices.iter().any(|d| d.udid == udid && d.state == "Booted")) { "ok" } else { "off" }, ""),
        Check::new("proxy", "Traffic through Plonix", if on { "ok" } else { "off" }, if on { format!("The Mac's web proxy ({}) points at Plonix", p.map(|p| p.service).unwrap_or_default()) } else { "Sets this Mac's web proxy: your Mac's own browsing goes through Plonix too until you press Stop.".into() }),
        Check::new("cert", "Plonix certificate trusted", "ok", "Added when the simulator starts"),
        Check::new("frida", "Frida ready", if Build::mac().is_some_and(|b| frida::installed(home, b)) { "ok" } else { "off" }, "Downloaded the first time you open an app with it"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_simulators_and_apps() {
        let v = json!({
            "runtimes": [
                {"identifier": "com.apple.CoreSimulator.SimRuntime.iOS-17-5", "name": "iOS 17.5", "isAvailable": true, "platform": "iOS"},
                {"identifier": "com.apple.CoreSimulator.SimRuntime.iOS-18-2", "name": "iOS 18.2", "isAvailable": true, "platform": "iOS"},
                {"identifier": "com.apple.CoreSimulator.SimRuntime.watchOS-11-2", "name": "watchOS 11.2", "isAvailable": true, "platform": "watchOS"}
            ],
            "devices": {
                "com.apple.CoreSimulator.SimRuntime.iOS-18-2": [
                    {"udid": "A1B2C3D4-0000-0000-0000-000000000001", "name": "iPhone 16", "state": "Shutdown", "isAvailable": true},
                    {"udid": "A1B2C3D4-0000-0000-0000-000000000002", "name": "Plonix iPhone", "state": "Booted", "isAvailable": true}
                ],
                "com.apple.CoreSimulator.SimRuntime.watchOS-11-2": [
                    {"udid": "A1B2C3D4-0000-0000-0000-000000000003", "name": "Watch", "state": "Shutdown", "isAvailable": true}
                ]
            }
        });
        let s = parse_list(&v);
        assert_eq!(s.runtimes.last().unwrap(), "com.apple.CoreSimulator.SimRuntime.iOS-18-2");
        assert_eq!(s.devices.len(), 2);
        assert!(s.devices[0].plonix && s.devices[0].state == "Booted");
        assert_eq!(s.devices[1].runtime, "iOS 18.2");
        let apps = parse_apps(&json!({
            "com.apple.mobilesafari": {"ApplicationType": "System", "CFBundleName": "Safari"},
            "io.plonix.shop": {"ApplicationType": "User", "CFBundleDisplayName": "Shop", "Path": "/x/Shop.app"}
        }));
        assert_eq!(apps, vec![App { id: "io.plonix.shop".into(), name: "Shop".into(), path: "/x/Shop.app".into() }]);
        assert!(check_udid("A1B2C3D4-0000-0000-0000-000000000002").is_ok());
        assert!(check_udid("booted; rm").is_err());
    }

    #[test]
    fn tells_a_device_build_from_a_simulator_build() {
        assert!(simulator_build_problem(&json!({"CFBundleSupportedPlatforms": ["iPhoneSimulator"]})).is_none());
        assert!(simulator_build_problem(&json!({"DTPlatformName": "iphoneos", "CFBundleSupportedPlatforms": ["iPhoneOS"]})).unwrap().contains("real iPhones"));
    }

    #[test]
    fn reads_the_macs_proxy_settings() {
        assert_eq!(parse_proxy("Enabled: Yes\nServer: 127.0.0.1\nPort: 8080\nAuthenticated Proxy Enabled: 0\n"), (true, "127.0.0.1".into(), 8080));
        assert_eq!(parse_proxy("Enabled: No\nServer: \nPort: 0\n"), (false, String::new(), 0));
        let order = "An asterisk (*) denotes that a network service is disabled.\n(1) Ethernet\n(Hardware Port: Ethernet, Device: en0)\n\n(2) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en1)\n\n(*) Thunderbolt Bridge\n(Hardware Port: Thunderbolt Bridge, Device: bridge0)\n";
        assert_eq!(parse_service(order, "en1").as_deref(), Some("Wi-Fi"));
        assert_eq!(parse_service(order, "en0").as_deref(), Some("Ethernet"));
        assert_eq!(parse_service(order, "en9"), None);
        let p = ProxyState { service: "Wi-Fi".into(), web: (true, "127.0.0.1".into(), 8080), secure: (true, "127.0.0.1".into(), 8080) };
        assert!(proxy_is_plonix(&p, "127.0.0.1:8080"));
        assert!(!proxy_is_plonix(&p, "127.0.0.1:9090"));
        assert_eq!(applescript_quote(r#"a "b" \c"#), r#""a \"b\" \\c""#);
    }

    #[test]
    fn reads_an_apps_info() {
        let info = json!({
            "CFBundleIdentifier": "io.plonix.shop", "CFBundleShortVersionString": "3.0", "MinimumOSVersion": "16.0",
            "NSAppTransportSecurity": {"NSAllowsArbitraryLoads": true, "NSExceptionDomains": {"old.shop.example": {"NSExceptionAllowsInsecureHTTPLoads": true}}},
            "CFBundleURLTypes": [{"CFBundleURLSchemes": ["plonixshop", "fb123"]}]
        });
        let r = read_info(&info, "<dict><key>get-task-allow</key><true/></dict>");
        assert_eq!(r.links, vec!["plonixshop://", "fb123://"]);
        let ids: Vec<&str> = r.checks.iter().map(|c| c.id).collect();
        assert_eq!(ids, vec!["ats-off", "ats-domains", "links", "debuggable"]);
        assert!(read_info(&json!({}), "<key>get-task-allow</key><false/>").checks.is_empty());
    }

    #[test]
    fn picks_an_iphone_the_runtime_can_run() {
        let v = json!({"runtimes": [
            {"identifier": "com.apple.CoreSimulator.SimRuntime.iOS-18-2", "supportedDeviceTypes": [
                {"identifier": "t.iPhone-16", "name": "iPhone 16", "productFamily": "iPhone"},
                {"identifier": "t.iPhone-16-Pro-Max", "name": "iPhone 16 Pro Max", "productFamily": "iPhone"},
                {"identifier": "t.iPhone-16e", "name": "iPhone 16e", "productFamily": "iPhone"},
                {"identifier": "t.iPad", "name": "iPad Pro", "productFamily": "iPad"}
            ]},
            {"identifier": "com.apple.CoreSimulator.SimRuntime.iOS-17-5", "supportedDeviceTypes": [
                {"identifier": "t.iPhone-15", "name": "iPhone 15", "productFamily": "iPhone"}
            ]}
        ]});
        assert_eq!(pick_iphone(&v, "com.apple.CoreSimulator.SimRuntime.iOS-18-2").unwrap().0, "t.iPhone-16");
        assert_eq!(pick_iphone(&v, "com.apple.CoreSimulator.SimRuntime.iOS-17-5").unwrap().0, "t.iPhone-15");
        assert!(pick_iphone(&v, "nope").is_none());
        assert_eq!(runtime_name("com.apple.CoreSimulator.SimRuntime.iOS-26-5"), "iOS 26.5");
    }

    /// A real simulator: create, boot, trust the certificate, list and open an app.
    /// Leaves the Mac's proxy alone. Run by .github/workflows/mobile.yml on a Mac runner.
    #[test]
    #[ignore]
    fn on_a_real_simulator() {
        assert!(available(), "needs a Mac with Xcode");
        let (ca_pem, _) = crate::ca::CertAuthority::generate_pem().unwrap();
        let c2 = ca_pem.clone();
        super::super::run_job("e2e", "ios", move |steps| start(None, &c2, steps)).unwrap();
        let udid = loop {
            let j = super::super::job().unwrap();
            if !j.running {
                eprintln!("[e2e] {:?}", j.steps);
                assert!(j.error.is_none(), "start failed: {:?}", j.error);
                break j.result.clone().expect("no simulator id");
            }
            std::thread::sleep(std::time::Duration::from_secs(3));
        };
        let list = apps(&udid).unwrap();
        eprintln!("[e2e] {} apps of the user's", list.len());
        let pid = launch(&udid, "com.apple.Preferences").unwrap();
        assert!(pid > 0);
        std::thread::sleep(std::time::Duration::from_secs(5));
        terminate(&udid, "com.apple.Preferences").unwrap();
        assert!(logs(&udid, "com.apple.Preferences").is_ok());
        shutdown(&udid).unwrap();
    }

}
