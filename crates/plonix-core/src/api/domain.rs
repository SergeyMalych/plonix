//! Domain: the signed-in account's Active Directory domain (see [`crate::domain`]).

use super::*;
use crate::domain;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/domain/overview", get(overview))
        .route("/api/domain/me", get(me))
        .route("/api/domain/accounts", get(accounts))
        .route("/api/domain/query", get(query))
        .route("/api/domain/computers", get(computers))
        .route("/api/domain/shares", get(shares))
        .route("/api/domain/shares/start", post(shares_start))
        .route("/api/domain/shares/stop", post(shares_stop))
        .route("/api/domain/adcs", get(adcs))
        .route("/api/domain/rights", get(rights))
        .route("/api/domain/adcs/request", post(adcs_request))
}

/// Once the tool is installed (the demo shows it without), on Windows only.
fn gate_read(s: &AppState) -> Option<Response> {
    let demo = this_project(s).is_some_and(|p| p.file.demo);
    if !demo && !crate::tool::ToolLibrary::new(&s.home).enabled_features().contains(domain::FEATURE) {
        return Some(err(StatusCode::NOT_FOUND, "not_installed", "install Domain from the Market first"));
    }
    (!crate::winapps::AVAILABLE).then(|| err(StatusCode::NOT_FOUND, "windows_only", "Domain works on a Windows PC in the domain"))
}

fn gate(s: &AppState, caller: &MaybeCaller) -> Option<Response> {
    user_only(caller).or_else(|| gate_read(s))
}

async fn blocking<T: Serialize + Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> Response {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::BAD_GATEWAY, "domain", &format!("{e:#}")),
        Err(e) => internal(anyhow::anyhow!("{e}")),
    }
}

async fn overview(State(s): State<AppState>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(domain::overview).await
}

async fn me(State(s): State<AppState>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(domain::me).await
}

async fn accounts(State(s): State<AppState>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(|| Ok(json!({ "groups": domain::accounts()? }))).await
}

#[derive(Deserialize)]
struct QueryParams {
    filter: String,
    /// Comma-separated attribute names.
    #[serde(default)]
    attributes: String,
    #[serde(default)]
    base: String,
    #[serde(default = "default_max")]
    max: u32,
}

fn default_max() -> u32 {
    500
}

/// One LDAP search as the signed-in user. A read, so agents may ask too.
async fn query(State(s): State<AppState>, Query(b): Query<QueryParams>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    let attrs: Vec<String> = b.attributes.split(',').map(str::to_string).collect();
    blocking(move || domain::query(&b.filter, &attrs, &b.base, b.max)).await
}

async fn computers(State(s): State<AppState>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(|| Ok(json!({ "computers": domain::computers()? }))).await
}

async fn shares(State(s): State<AppState>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    Json(domain::sweep()).into_response()
}

#[derive(Deserialize)]
struct SweepBody {
    hosts: Vec<String>,
}

/// Starts looking at shares, one host at a time. The person's button only.
async fn shares_start(State(s): State<AppState>, caller: MaybeCaller, Json(b): Json<SweepBody>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    match domain::start_sweep(b.hosts) {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, "bad_request", &format!("{e:#}")),
    }
}

async fn shares_stop(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    Json(domain::stop_sweep()).into_response()
}

/// The domain's certificate authorities and templates, as in Windows apps.
async fn adcs(State(s): State<AppState>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(|| {
        let domain = crate::winapps::domain().unwrap_or_default();
        if !domain.joined {
            return Ok(json!({ "domain": domain, "authorities": [], "templates": [] }));
        }
        let cs = crate::winapps::cert_services()?;
        Ok(json!({ "domain": domain, "authorities": cs.authorities, "templates": cs.templates }))
    })
    .await
}

#[derive(Deserialize)]
struct EnrollBody {
    template: String,
}

/// A certificate for the signed-in user, only on the person's click.
async fn adcs_request(State(s): State<AppState>, caller: MaybeCaller, Json(b): Json<EnrollBody>) -> Response {
    if let Some(r) = gate(&s, &caller) {
        return r;
    }
    blocking(move || crate::winapps::enroll(&b.template)).await
}

#[derive(Deserialize)]
struct RightsParams {
    #[serde(default = "default_target")]
    target: String,
    #[serde(default = "default_depth")]
    depth: u32,
    #[serde(default = "default_objects")]
    max: u32,
}

fn default_target() -> String {
    "Domain Admins".into()
}
fn default_depth() -> u32 {
    3
}
fn default_objects() -> u32 {
    400
}

/// Who can act on a group or account, and how the signed-in account gets there.
async fn rights(State(s): State<AppState>, Query(p): Query<RightsParams>) -> Response {
    if let Some(r) = gate_read(&s) {
        return r;
    }
    blocking(move || domain::rights(&p.target, p.depth, p.max)).await
}
