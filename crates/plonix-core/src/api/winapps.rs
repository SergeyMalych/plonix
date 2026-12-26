//! Windows apps: events, LDAP, SMB, certificates and certificate services
//! for a desktop app on this PC (see [`crate::winapps`]).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::*;
use crate::winapps::{self, Target};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/winapps/apps", get(apps))
        .route("/api/winapps/logs", get(logs))
        .route("/api/winapps/events", get(events))
        .route("/api/winapps/ldap", get(ldap))
        .route("/api/winapps/ldap/record", post(ldap_record))
        .route("/api/winapps/ldap/stop", post(ldap_stop))
        .route("/api/winapps/process", get(process))
        .route("/api/winapps/watch", get(watch))
        .route("/api/winapps/watch/start", post(watch_start))
        .route("/api/winapps/watch/stop", post(watch_stop))
        .route("/api/winapps/checks", get(checks))
        .route("/api/winapps/secrets", get(secrets))
        .route("/api/winapps/proxy", get(proxy).post(proxy_set))
        .route("/api/winapps/proxy/trust", post(proxy_trust))
        .route("/api/winapps/hooks", get(hooks))
        .route("/api/winapps/hooks/download", post(hooks_download))
        .route("/api/winapps/hooks/start", post(hooks_start))
        .route("/api/winapps/hooks/stop", post(hooks_stop))
        .route("/api/winapps/smb", get(smb))
        .route("/api/winapps/pipe", post(pipe))
        .route("/api/winapps/certs", get(certs))
        .route("/api/winapps/adcs", get(adcs))
        .route("/api/winapps/adcs/request", post(adcs_request))
}

/// The user's alone, once the tool is installed (the demo shows it without),
/// and on Windows only.
fn gate(s: &AppState, caller: &MaybeCaller) -> Option<Response> {
    if let Some(r) = user_only(caller) {
        return Some(r);
    }
    gate_read(s)
}

/// For reads agents may make too (the engine checks the agent's access).
fn gate_read(s: &AppState) -> Option<Response> {
    let demo = this_project(s).is_some_and(|p| p.file.demo);
    if !demo && !crate::tool::ToolLibrary::new(&s.home).enabled_features().contains(winapps::FEATURE) {
        return Some(err(StatusCode::NOT_FOUND, "not_installed", "install Windows apps from the Market first"));
    }
    (!winapps::AVAILABLE).then(|| err(StatusCode::NOT_FOUND, "windows_only", "Windows apps works on Windows only"))
}

/// Runs a blocking read of Windows and answers with it as JSON.
async fn blocking<T: Serialize + Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> Response {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::BAD_GATEWAY, "windows", &format!("{e:#}")),
        Err(e) => internal(anyhow::anyhow!("{e}")),
    }
}

#[derive(Deserialize, Default)]
struct AppParams {
    /// The app's program name; empty for every app.
    #[serde(default)]
    app: String,
}

fn target(app: &str) -> anyhow::Result<Target> {
    if !app.trim().is_empty() && !winapps::valid_exe(app) {
        anyhow::bail!("that is not an app name");
    }
    Target::find(app)
}

async fn apps(State(s): State<AppState>, _caller: MaybeCaller) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(|| Ok(json!({ "apps": winapps::apps()? }))).await
}

/// Listing every log takes Windows a few seconds, so it is kept a while.
static LOGS: Mutex<Option<(Instant, Vec<winapps::Log>)>> = Mutex::new(None);

fn cached_logs() -> anyhow::Result<Vec<winapps::Log>> {
    if let Some((at, logs)) = LOGS.lock().unwrap().as_ref()
        && at.elapsed() < Duration::from_secs(120)
    {
        return Ok(logs.clone());
    }
    let logs = winapps::logs()?;
    *LOGS.lock().unwrap() = Some((Instant::now(), logs.clone()));
    Ok(logs)
}

async fn logs(State(s): State<AppState>, _caller: MaybeCaller) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(|| Ok(json!({ "logs": cached_logs()? }))).await
}

#[derive(Deserialize)]
struct EventParams {
    #[serde(default)]
    app: String,
    /// Logs to read, comma-separated; empty picks the app's own and the usual ones.
    #[serde(default)]
    logs: String,
    #[serde(default = "default_minutes")]
    minutes: u32,
}

fn default_minutes() -> u32 {
    60
}

async fn events(State(s): State<AppState>, _caller: MaybeCaller, Query(p): Query<EventParams>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(move || {
        let t = target(&p.app)?;
        let mut logs: Vec<String> = p.logs.split(',').map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        if logs.is_empty() {
            logs = winapps::logs_for(&cached_logs().unwrap_or_default(), &t);
        }
        let ev = winapps::events(&logs, p.minutes, 500, &t)?;
        Ok(json!({ "events": ev.events, "denied": ev.denied, "missing": ev.missing, "logs": logs }))
    })
    .await
}

async fn ldap(State(s): State<AppState>, _caller: MaybeCaller, Query(p): Query<AppParams>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    let dir = winapps::ldap_dir(&s.home);
    blocking(move || {
        let t = target(&p.app)?;
        let events = winapps::ldap_events(&dir);
        let searches = winapps::ldap_searches(&events);
        Ok(json!({
            "domain": winapps::domain().ok(),
            "connections": winapps::connections(winapps::LDAP_PORTS, &t)?,
            "recording": winapps::ldap_status(&dir),
            "searches": searches,
            "events": events.len(),
        }))
    })
    .await
}

#[derive(Deserialize)]
struct RecordBody {
    app: String,
}

/// Shows Windows' admin prompt and starts recording, once the user said yes.
async fn ldap_record(State(s): State<AppState>, caller: MaybeCaller, Json(b): Json<RecordBody>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let dir = winapps::ldap_dir(&s.home);
    blocking(move || winapps::ldap_record(&dir, &b.app)).await
}

async fn ldap_stop(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let dir = winapps::ldap_dir(&s.home);
    blocking(move || winapps::ldap_stop(&dir)).await
}

async fn smb(State(s): State<AppState>, _caller: MaybeCaller, Query(p): Query<AppParams>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(move || {
        let t = target(&p.app)?;
        let state = winapps::smb()?;
        let logs: Vec<String> = winapps::SMB_LOGS.iter().map(|s| s.to_string()).collect();
        let ev = winapps::events(&logs, 24 * 60, 300, &Target::default()).unwrap_or_default();
        Ok(json!({
            "mappings": state.mappings,
            "sessions": state.sessions,
            "sessions_denied": state.sessions_denied,
            "pipes": state.pipes,
            "connections": winapps::connections(winapps::SMB_PORTS, &t)?,
            "events": ev.events,
            "events_denied": ev.denied,
        }))
    })
    .await
}

async fn certs(State(s): State<AppState>, _caller: MaybeCaller) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(|| Ok(json!({ "certs": winapps::certs()? }))).await
}

async fn adcs(State(s): State<AppState>, _caller: MaybeCaller) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(|| {
        let domain = winapps::domain().unwrap_or_default();
        if !domain.joined {
            return Ok(json!({ "domain": domain, "authorities": [], "templates": [] }));
        }
        let cs = winapps::cert_services()?;
        Ok(json!({ "domain": domain, "authorities": cs.authorities, "templates": cs.templates }))
    })
    .await
}

#[derive(Deserialize)]
struct EnrollBody {
    template: String,
}

/// Requests a certificate for the signed-in user: only ever on the user's click.
async fn adcs_request(State(s): State<AppState>, caller: MaybeCaller, Json(b): Json<EnrollBody>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    blocking(move || winapps::enroll(&b.template)).await
}

async fn process(State(s): State<AppState>, _caller: MaybeCaller, Query(p): Query<AppParams>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(move || {
        let t = target(&p.app)?;
        Ok(json!({ "processes": winapps::processes(&t)? }))
    })
    .await
}

/// What Watch saw so far, grouped, and whether it is still watching.
async fn watch(State(s): State<AppState>, _caller: MaybeCaller) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    let dir = winapps::watch_dir(&s.home);
    blocking(move || {
        let events = winapps::watch_events(&dir);
        Ok(json!({ "status": winapps::helper_status(&dir), "activity": winapps::group_activity(&events), "events": events.len() }))
    })
    .await
}

/// Shows Windows' admin prompt and starts watching the picked app.
async fn watch_start(State(s): State<AppState>, caller: MaybeCaller, Json(b): Json<RecordBody>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let dir = winapps::watch_dir(&s.home);
    blocking(move || {
        let t = target(&b.app)?;
        let exe = if b.app.to_lowercase().ends_with(".exe") { b.app.clone() } else { format!("{}.exe", b.app) };
        winapps::watch_start(&dir, &t, &exe)
    })
    .await
}

async fn watch_stop(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let dir = winapps::watch_dir(&s.home);
    blocking(move || winapps::watch_stop(&dir)).await
}

// ---- hooks inside the app (Frida) ---------------------------------------------

/// Whether hooks can run, the download, the session and its calls.
async fn hooks(State(s): State<AppState>, _caller: MaybeCaller) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    let (status, calls) = crate::hooks::calls();
    Json(json!({
        "available": crate::hooks::available(),
        "frida": crate::hooks::installed(&s.home),
        "version": crate::hooks::VERSION,
        "size": crate::hooks::SIZE,
        "download": crate::hooks::download_progress(),
        "groups": crate::hooks::GROUPS.iter().map(|(k, label)| json!({ "key": k, "label": label })).collect::<Vec<_>>(),
        "defaults": crate::hooks::DEFAULT_GROUPS,
        "status": status,
        "calls": calls,
    }))
    .into_response()
}

async fn hooks_download(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    if !crate::hooks::available() {
        return err(StatusCode::BAD_REQUEST, "unsupported", "hooks need Windows on an x64 PC");
    }
    Json(json!({ "download": crate::hooks::start_install(&s.home) })).into_response()
}

#[derive(Deserialize)]
struct HookBody {
    app: String,
    pid: u32,
    #[serde(default)]
    groups: Vec<String>,
}

/// Hooks into one process of the picked app, never any other process.
async fn hooks_start(State(s): State<AppState>, caller: MaybeCaller, Json(b): Json<HookBody>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let home = s.home.clone();
    blocking(move || {
        let t = target(&b.app)?;
        if b.app.trim().is_empty() || !t.pids.contains(&b.pid) {
            anyhow::bail!("that process is not part of {}", b.app);
        }
        let groups = if b.groups.is_empty() { crate::hooks::DEFAULT_GROUPS.iter().map(|g| g.to_string()).collect() } else { b.groups };
        crate::hooks::start(&home, b.pid, &b.app, &groups)
    })
    .await
}

async fn hooks_stop(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    blocking(crate::hooks::stop).await
}

// ---- checks, secrets at rest, app traffic ------------------------------------

#[derive(Deserialize, Default)]
struct PidParams {
    #[serde(default)]
    app: String,
    #[serde(default)]
    pid: Option<u32>,
}

/// The process the checks are for: `pid` when given, else the app's first.
fn one_process(p: &PidParams) -> anyhow::Result<winapps::ProcessInfo> {
    if p.app.trim().is_empty() {
        anyhow::bail!("pick an app first");
    }
    let t = target(&p.app)?;
    let mut procs = winapps::processes(&t)?;
    let i = p.pid.and_then(|pid| procs.iter().position(|x| x.pid == pid)).unwrap_or(0);
    if procs.is_empty() {
        anyhow::bail!("{} is not running", p.app);
    }
    Ok(procs.swap_remove(i))
}

/// Secrets found per process, kept a few minutes: reading the folders takes time.
static SECRETS: Mutex<Option<(u32, Instant, Vec<crate::appcheck::Secret>)>> = Mutex::new(None);

fn secrets_for(p: &winapps::ProcessInfo, fresh: bool) -> anyhow::Result<Vec<crate::appcheck::Secret>> {
    if !fresh
        && let Some((pid, at, found)) = SECRETS.lock().unwrap().as_ref()
        && *pid == p.pid
        && at.elapsed() < Duration::from_secs(300)
    {
        return Ok(found.clone());
    }
    let found = crate::appcheck::secrets(p)?;
    *SECRETS.lock().unwrap() = Some((p.pid, Instant::now(), found.clone()));
    Ok(found)
}

/// The checks for one of the app's processes.
async fn checks(State(s): State<AppState>, _caller: MaybeCaller, Query(p): Query<PidParams>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(move || {
        let proc = one_process(&p)?;
        let extra = crate::appcheck::extra(&proc)?;
        let secrets = secrets_for(&proc, false).ok().map(|v| v.len());
        Ok(json!({ "pid": proc.pid, "exe": proc.name, "checks": crate::appcheck::build(&proc, &extra, secrets) }))
    })
    .await
}

#[derive(Deserialize, Default)]
struct SecretParams {
    #[serde(default)]
    app: String,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    fresh: bool,
}

/// Secrets the app keeps in its folders, registry keys and saved credentials.
async fn secrets(State(s): State<AppState>, _caller: MaybeCaller, Query(p): Query<SecretParams>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(move || {
        let proc = one_process(&PidParams { app: p.app, pid: p.pid })?;
        Ok(json!({ "pid": proc.pid, "secrets": secrets_for(&proc, p.fresh)? }))
    })
    .await
}

/// Whether this Windows user's proxy points at Plonix, and Plonix's certificate is trusted.
async fn proxy(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let (home, addr) = (s.home.clone(), s.proxy_addr());
    blocking(move || Ok(json!({ "proxy": addr, "state": crate::appcheck::proxy_state(&home, &addr)? }))).await
}

#[derive(Deserialize)]
struct ProxyBody {
    on: bool,
}

/// Points apps at Plonix, or puts the earlier proxy back. The person's button only.
async fn proxy_set(State(s): State<AppState>, caller: MaybeCaller, Json(b): Json<ProxyBody>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let (home, addr) = (s.home.clone(), s.proxy_addr());
    if b.on && addr.is_empty() {
        return err(StatusCode::CONFLICT, "no_proxy", "Plonix's proxy is not running");
    }
    blocking(move || Ok(json!({ "proxy": addr, "state": crate::appcheck::set_proxy(&home, &addr, b.on)? }))).await
}

/// Trusts Plonix's certificate for this Windows user; Windows asks to confirm.
async fn proxy_trust(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    let (home, addr) = (s.home.clone(), s.proxy_addr());
    blocking(move || Ok(json!({ "proxy": addr, "state": crate::appcheck::trust_ca(&home, &addr)? }))).await
}

#[derive(Deserialize)]
struct PipeBody {
    name: String,
    #[serde(default)]
    data: String,
    #[serde(default)]
    hex: bool,
    #[serde(default)]
    wait_ms: Option<u32>,
}

/// Sends one message to a named pipe on this PC, as the user: their click only.
async fn pipe(State(s): State<AppState>, caller: MaybeCaller, Json(b): Json<PipeBody>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    blocking(move || {
        let data = winapps::pipe_bytes(&b.data, b.hex)?;
        winapps::pipe_send(&b.name, &data, b.wait_ms.unwrap_or(1500))
    })
    .await
}
