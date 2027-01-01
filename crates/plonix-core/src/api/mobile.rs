//! Mobile: Android devices and the iOS Simulator (see [`crate::mobile`]).
//! Everything that installs, starts or changes something is the user's
//! alone; agents may read the device list, app checks, logs and Frida's notes.

use axum::body::Bytes;

use super::*;
use crate::mobile::{self, android, frida, ios, sdk};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/mobile/status", get(status))
        .route("/api/mobile/plan", get(plan))
        .route("/api/mobile/setup", post(setup))
        .route("/api/mobile/start", post(start))
        .route("/api/mobile/stop", post(stop))
        .route("/api/mobile/prepare", post(prepare))
        .route("/api/mobile/look", get(look))
        .route("/api/mobile/proxy", post(proxy))
        .route("/api/mobile/apps", get(apps))
        .route("/api/mobile/install", post(install))
        .route("/api/mobile/app", post(app))
        .route("/api/mobile/files", get(files))
        .route("/api/mobile/file", get(file))
        .route("/api/mobile/logs", get(logs))
        .route("/api/mobile/checks", get(checks))
        .route("/api/mobile/frida", get(frida_status))
        .route("/api/mobile/frida/stop", post(frida_stop))
}

/// Reads are open to agents (the engine checks their access); the rest is the user's.
fn gate_read(s: &AppState) -> Option<Response> {
    let demo = this_project(s).is_some_and(|p| p.file.demo);
    if !demo && !crate::tool::ToolLibrary::new(&s.home).enabled_features().contains(mobile::FEATURE) {
        return Some(err(StatusCode::NOT_FOUND, "not_installed", "install Mobile from the Market first"));
    }
    None
}

fn gate(s: &AppState, caller: &MaybeCaller) -> Option<Response> {
    user_only(caller).or_else(|| gate_read(s))
}

async fn blocking<T: Serialize + Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> Response {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::BAD_GATEWAY, "mobile", &format!("{e:#}")),
        Err(e) => internal(anyhow::anyhow!("{e}")),
    }
}

#[derive(Deserialize, Default, Clone)]
struct Target {
    /// android or ios.
    #[serde(default)]
    platform: String,
    /// An adb serial or a simulator's udid.
    #[serde(default)]
    device: String,
    #[serde(default)]
    app: String,
}

impl Target {
    fn ios(&self) -> bool {
        self.platform == "ios"
    }
    fn serial(&self) -> anyhow::Result<&str> {
        let d = self.device.trim();
        if d.is_empty() || d.len() > 200 || !d.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':')) {
            anyhow::bail!("pick a device first");
        }
        Ok(d)
    }
}

fn ca(s: &AppState) -> String {
    s.engine.ca.ca_pem().to_string()
}

async fn status(State(s): State<AppState>, _caller: MaybeCaller) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    let home = s.home.clone();
    let proxy = s.proxy_addr();
    blocking(move || {
        let st = sdk::state(&home);
        let adb = android::Adb::find(&home).ok();
        let (devices, adb_error) = match &adb {
            Some(a) => match android::devices(a) {
                Ok(d) => (d, None),
                Err(e) => (vec![], Some(format!("{e:#}"))),
            },
            None => (vec![], None),
        };
        let ios_ok = ios::available();
        let ios_state = if ios_ok { ios::state().unwrap_or_default() } else { ios::State::default() };
        let ios_proxy = if ios_ok { ios::proxy_state().ok().map(|p| ios::proxy_is_plonix(&p, &proxy)) } else { None };
        Ok(json!({
            "android": {
                "tools": st,
                "adb": adb.is_some(),
                "adb_error": adb_error,
                "setup": sdk::setup_progress(),
                "devices": devices,
                "api": sdk::API,
                "serial": sdk::SERIAL,
            },
            "ios": { "available": ios_ok, "mac": cfg!(target_os = "macos"), "state": ios_state, "proxy": ios_proxy },
            "job": mobile::job(),
            "frida": frida::status(),
            "proxy": proxy,
        }))
    })
    .await
}

async fn plan(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let home = s.home.clone();
    blocking(move || sdk::plan(&home)).await
}

async fn setup(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    Json(sdk::start_setup(&s.home)).into_response()
}

fn job_response(r: anyhow::Result<mobile::Job>) -> Response {
    match r {
        Ok(j) => Json(j).into_response(),
        Err(e) => err(StatusCode::CONFLICT, "busy", &format!("{e:#}")),
    }
}

async fn start(State(s): State<AppState>, caller: MaybeCaller, Json(t): Json<Target>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let (home, ca, proxy) = (s.home.clone(), ca(&s), s.proxy_addr());
    if t.ios() {
        let udid = (!t.device.trim().is_empty()).then(|| t.device.trim().to_string());
        let label = udid.clone().unwrap_or_else(|| ios::NAME.to_string());
        return job_response(mobile::run_job("Start the iPhone simulator", &label, move |steps| ios::start(udid.as_deref(), &ca, steps)));
    }
    if proxy.is_empty() {
        return err(StatusCode::CONFLICT, "no_proxy", "Plonix's proxy is not running");
    }
    job_response(mobile::run_job("Start the Android emulator", sdk::SERIAL, move |steps| android::start_plonix(&home, &ca, &proxy, steps)))
}

async fn stop(State(s): State<AppState>, caller: MaybeCaller, Json(t): Json<Target>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let home = s.home.clone();
    blocking(move || {
        if t.ios() {
            ios::shutdown(t.serial()?)?;
        } else {
            android::stop_plonix(&home)?;
        }
        Ok(json!({ "ok": true }))
    })
    .await
}

async fn prepare(State(s): State<AppState>, caller: MaybeCaller, Json(t): Json<Target>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let (home, ca, proxy) = (s.home.clone(), ca(&s), s.proxy_addr());
    let serial = match t.serial() {
        Ok(x) => x.to_string(),
        Err(e) => return err(StatusCode::BAD_REQUEST, "device", &e.to_string()),
    };
    let device = serial.clone();
    job_response(mobile::run_job("Get the device ready", &device, move |steps| android::prepare(&home, &serial, &ca, &proxy, steps)))
}

async fn look(State(s): State<AppState>, _caller: MaybeCaller, Query(t): Query<Target>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    let (home, ca, proxy) = (s.home.clone(), ca(&s), s.proxy_addr());
    blocking(move || {
        if t.ios() {
            return Ok(json!({ "checks": ios::look(&home, &proxy, t.serial()?) }));
        }
        let adb = android::Adb::find(&home)?;
        Ok(serde_json::to_value(android::look(&adb, t.serial()?, &ca, &proxy)?)?)
    })
    .await
}

#[derive(Deserialize)]
struct ProxyBody {
    #[serde(flatten)]
    t: Target,
    on: bool,
}

async fn proxy(State(s): State<AppState>, caller: MaybeCaller, Json(b): Json<ProxyBody>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let (home, proxy) = (s.home.clone(), s.proxy_addr());
    blocking(move || {
        if b.t.ios() {
            if b.on {
                ios::proxy_on(&home, &proxy)?
            } else {
                ios::proxy_off(&home)?
            }
        } else {
            let adb = android::Adb::find(&home)?;
            if b.on {
                android::proxy_on(&adb, b.t.serial()?, &proxy)?;
            } else {
                android::proxy_off(&adb, b.t.serial()?, &proxy)?
            }
        }
        Ok(json!({ "ok": true }))
    })
    .await
}

async fn apps(State(s): State<AppState>, _caller: MaybeCaller, Query(t): Query<Target>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    let home = s.home.clone();
    blocking(move || {
        if t.ios() {
            return Ok(json!({ "apps": ios::apps(t.serial()?)? }));
        }
        let adb = android::Adb::find(&home)?;
        Ok(json!({ "apps": android::apps(&adb, t.serial()?)? }))
    })
    .await
}

#[derive(Deserialize)]
struct InstallParams {
    #[serde(flatten)]
    t: Target,
    #[serde(default)]
    name: String,
}

/// Installs the app in the body (an APK, split-APK bundle, .ipa or zipped .app).
async fn install(State(s): State<AppState>, caller: MaybeCaller, Query(p): Query<InstallParams>, body: Bytes) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    if body.is_empty() {
        return err(StatusCode::BAD_REQUEST, "empty", "pick an app file");
    }
    let serial = match p.t.serial() {
        Ok(x) => x.to_string(),
        Err(e) => return err(StatusCode::BAD_REQUEST, "device", &e.to_string()),
    };
    let ext = p.name.rsplit('.').next().filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or("bin").to_ascii_lowercase();
    let dir = s.home.tools_dir().join("mobile-uploads");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return internal(e.into());
    }
    let file = dir.join(format!("upload-{}.{ext}", std::process::id()));
    if let Err(e) = std::fs::write(&file, &body) {
        return internal(e.into());
    }
    let (home, ios) = (s.home.clone(), p.t.ios());
    let name = p.name.chars().filter(|c| !c.is_control()).take(120).collect::<String>();
    job_response(mobile::run_job("Install the app", &serial.clone(), move |steps| {
        steps.set("install", format!("Install {name}"), "busy", "");
        let r = if ios {
            ios::install(&serial, &file)
        } else {
            android::install(&android::Adb::find(&home)?, &serial, &file)
        };
        let _ = std::fs::remove_file(&file);
        let id = r?;
        steps.set("install", format!("Install {name}"), "ok", id.clone());
        steps.result(id);
        Ok(())
    }))
}

#[derive(Deserialize)]
struct AppBody {
    #[serde(flatten)]
    t: Target,
    /// open, frida, stop, uninstall, clear, link.
    action: String,
    #[serde(default)]
    link: String,
    #[serde(default)]
    options: Option<frida::Options>,
}

async fn app(State(s): State<AppState>, caller: MaybeCaller, Json(b): Json<AppBody>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let home = s.home.clone();
    blocking(move || {
        let (dev, id) = (b.t.serial()?.to_string(), b.t.app.clone());
        let o = b.options.unwrap_or_default();
        if b.t.ios() {
            match b.action.as_str() {
                "open" => ios::launch(&dev, &id).map(|_| ())?,
                "frida" => ios::start_frida(&home, &dev, &id, o)?,
                "stop" => ios::terminate(&dev, &id)?,
                "uninstall" => ios::uninstall(&dev, &id)?,
                "link" => ios::open_link(&dev, &b.link)?,
                a => anyhow::bail!("unknown action {a}"),
            }
        } else {
            let adb = android::Adb::find(&home)?;
            match b.action.as_str() {
                "open" => android::launch(&adb, &dev, &id)?,
                "frida" => android::start_frida(&home, &dev, &id, o)?,
                "stop" => android::force_stop(&adb, &dev, &id)?,
                "uninstall" => android::uninstall(&adb, &dev, &id)?,
                "clear" => android::clear_data(&adb, &dev, &id)?,
                "link" => android::open_link(&adb, &dev, &id, &b.link)?,
                a => anyhow::bail!("unknown action {a}"),
            }
        }
        Ok(json!({ "ok": true }))
    })
    .await
}

async fn files(State(s): State<AppState>, caller: MaybeCaller, Query(t): Query<Target>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let home = s.home.clone();
    blocking(move || {
        if t.ios() {
            let (root, files) = ios::files(t.serial()?, &t.app)?;
            return Ok(json!({ "root": root, "files": files }));
        }
        let adb = android::Adb::find(&home)?;
        Ok(json!({ "root": format!("/data/data/{}", t.app), "files": android::files(&adb, t.serial()?, &t.app)? }))
    })
    .await
}

#[derive(Deserialize)]
struct FileParams {
    #[serde(flatten)]
    t: Target,
    path: String,
}

const MAX_FILE: u64 = 20 * 1024 * 1024;

/// One file of the app's: as text, a hex preview, or a database's tables.
async fn file(State(s): State<AppState>, caller: MaybeCaller, Query(p): Query<FileParams>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let home = s.home.clone();
    blocking(move || {
        let read = |path: &str| -> anyhow::Result<Vec<u8>> {
            if p.t.ios() {
                ios::read_file(p.t.serial()?, &p.t.app, path, MAX_FILE)
            } else {
                android::read_file(&android::Adb::find(&home)?, p.t.serial()?, &p.t.app, path, MAX_FILE)
            }
        };
        let bytes = read(&p.path)?;
        // A database's newest rows may still be in its write-ahead log.
        let wal = bytes.starts_with(b"SQLite format 3\0").then(|| read(&format!("{}-wal", p.path)).ok()).flatten();
        Ok(describe_file(&p.path, &bytes, wal.as_deref()))
    })
    .await
}

fn describe_file(path: &str, bytes: &[u8], wal: Option<&[u8]>) -> Value {
    let size = bytes.len();
    if bytes.starts_with(b"SQLite format 3\0") {
        let tmp = std::env::temp_dir().join(format!("plonix-db-{}-{}.db", std::process::id(), size));
        let wal_path = std::path::PathBuf::from(format!("{}-wal", tmp.display()));
        if let Some(w) = wal {
            let _ = std::fs::write(&wal_path, w);
        }
        let tables = std::fs::write(&tmp, bytes).map_err(anyhow::Error::from).and_then(|_| mobile::read_database(&tmp));
        for p in [tmp.clone(), wal_path, std::path::PathBuf::from(format!("{}-shm", tmp.display()))] {
            let _ = std::fs::remove_file(p);
        }
        return match tables {
            Ok(t) => json!({ "path": path, "size": size, "database": t }),
            Err(e) => json!({ "path": path, "size": size, "error": format!("{e:#}") }),
        };
    }
    if bytes.starts_with(b"bplist00") && cfg!(target_os = "macos") {
        let tmp = std::env::temp_dir().join(format!("plonix-plist-{}.plist", std::process::id()));
        if std::fs::write(&tmp, bytes).is_ok() {
            let mut c = mobile::command("/usr/bin/plutil");
            c.args(["-convert", "xml1", "-o", "-"]).arg(&tmp);
            let o = mobile::exec(c, std::time::Duration::from_secs(20));
            let _ = std::fs::remove_file(&tmp);
            if let Ok(o) = o
                && o.ok
            {
                return json!({ "path": path, "size": size, "text": o.text() });
            }
        }
    }
    match std::str::from_utf8(bytes) {
        Ok(t) if !t.contains('\0') => json!({ "path": path, "size": size, "text": t.chars().take(400_000).collect::<String>() }),
        _ => {
            let head = &bytes[..size.min(4096)];
            let hex: Vec<String> = head.chunks(16).enumerate().map(|(i, c)| {
                let h: Vec<String> = c.iter().map(|b| format!("{b:02x}")).collect();
                let a: String = c.iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '.' }).collect();
                format!("{:08x}  {:<48} {a}", i * 16, h.join(" "))
            }).collect();
            json!({ "path": path, "size": size, "hex": hex.join("\n") })
        }
    }
}

async fn logs(State(s): State<AppState>, _caller: MaybeCaller, Query(t): Query<Target>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    let home = s.home.clone();
    blocking(move || {
        let text = if t.ios() { ios::logs(t.serial()?, &t.app)? } else { android::logs(&android::Adb::find(&home)?, t.serial()?, &t.app)? };
        Ok(json!({ "log": text }))
    })
    .await
}

async fn checks(State(s): State<AppState>, _caller: MaybeCaller, Query(t): Query<Target>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    let home = s.home.clone();
    blocking(move || {
        if t.ios() {
            return Ok(serde_json::to_value(ios::checks(t.serial()?, &t.app)?)?);
        }
        Ok(serde_json::to_value(android::checks(&android::Adb::find(&home)?, t.serial()?, &t.app)?)?)
    })
    .await
}

async fn frida_status(State(s): State<AppState>, _caller: MaybeCaller) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    Json(frida::status()).into_response()
}

async fn frida_stop(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    blocking(|| {
        frida::stop();
        Ok(frida::status())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_files_the_right_way() {
        assert_eq!(describe_file("/a/x.json", b"{\"a\":1}", None)["text"], "{\"a\":1}");
        let v = describe_file("/a/bin", &[0, 1, 2, b'A'], None);
        assert!(v["hex"].as_str().unwrap().starts_with("00000000  00 01 02 41"));
        assert!(v["hex"].as_str().unwrap().ends_with("...A"));
        let dir = std::env::temp_dir().join(format!("plonix-descr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x.db");
        rusqlite::Connection::open(&p).unwrap().execute_batch("CREATE TABLE t(a); INSERT INTO t VALUES('hi');").unwrap();
        let v = describe_file("/a/x.db", &std::fs::read(&p).unwrap(), None);
        assert_eq!(v["database"][0]["name"], "t");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
