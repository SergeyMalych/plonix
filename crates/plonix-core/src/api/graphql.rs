//! GraphQL: the operations seen in traffic and the schema behind each
//! endpoint (see [`crate::graphql`]).
//!
//! Reading is passive. The one route that sends, loading a schema from the
//! server, sends a single read-only schema request through the same
//! scope-gated path as the Bench, and only when the user asks.

use super::*;
use crate::engine::SendRequest;
use crate::graphql::{self, Schema};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/graphql", get(endpoints))
        .route("/api/graphql/schema", get(schema))
        .route("/api/graphql/schema/load", post(load_schema))
        .route("/api/graphql/schema/import", post(import_schema))
        .route("/api/graphql/schema/forget", post(forget_schema))
}

/// How many of the newest candidate requests are read.
const MAX_SCANNED: usize = 4000;
/// Largest schema file or answer taken.
const MAX_SCHEMA_BYTES: usize = 16 * 1024 * 1024;

/// A schema kept for an endpoint, and where it came from.
#[derive(Serialize, Deserialize, Clone)]
struct Kept {
    /// `server` (loaded from it) or `file` (imported).
    source: String,
    at: i64,
    schema: Schema,
    /// The request that brought it, for a server schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exchange: Option<i64>,
}

fn key(url: &str) -> String {
    format!("graphql:{url}")
}

fn kept(s: &AppState, url: &str) -> Option<Kept> {
    s.engine.store.view_state(&key(url)).ok().flatten().and_then(|v| serde_json::from_value(v).ok())
}

fn keep(s: &AppState, url: &str, k: &Kept) -> anyhow::Result<()> {
    s.engine.store.set_view_state(&key(url), &serde_json::to_value(k)?)
}

/// Whether this project has seen a request to a GraphQL-looking path. Kept
/// per engine and only the new requests are looked at, so the status poll
/// stays cheap on large projects.
pub(super) fn seen_graphql(s: &AppState) -> bool {
    static SEEN: std::sync::Mutex<Option<(usize, i64, bool)>> = std::sync::Mutex::new(None);
    let me = Arc::as_ptr(&s.engine) as usize;
    let mut g = SEEN.lock().unwrap();
    let (after, found) = match *g {
        Some((who, after, found)) if who == me => (after, found),
        _ => (0, false),
    };
    if found {
        return true;
    }
    match s.engine.store.graphql_path_after(after) {
        Ok((now, max)) => {
            *g = Some((me, max, now));
            now
        }
        Err(_) => false,
    }
}

/// Who sent an exchange: the saved user it was sent as, else whoever its
/// session belongs to.
fn sender(users: &[crate::users::SavedUser], found: &[crate::gather::FoundSession]) -> impl Fn(&Exchange) -> Option<String> {
    move |ex: &Exchange| {
        if let Some(id) = ex.replaced.iter().find_map(|r| r.strip_prefix(crate::users::SENT_AS)) {
            return Some(users.iter().find(|u| u.id == id || u.name == id).map(|u| u.name.clone()).unwrap_or_else(|| id.to_string()));
        }
        let mut values = vec![];
        for (k, v) in &ex.req_headers {
            if k.eq_ignore_ascii_case("cookie") {
                values.extend(v.split(';').filter_map(|c| c.split_once('=')).map(|(_, v)| v.trim().to_string()));
            } else if crate::users::is_auth_header(k) {
                values.push(v.clone());
            }
        }
        crate::gather::owners(&values, users, found).into_iter().flatten().next().map(|o| o.name)
    }
}

async fn endpoints(State(s): State<AppState>) -> Response {
    let st = s.clone();
    let work = move || -> anyhow::Result<Value> {
        let exchanges = st.engine.store.graphql_candidates(MAX_SCANNED)?;
        let (found, users) = super::bench::found_sessions(&st)?;
        let eps = graphql::operations(&exchanges, sender(&users, &found));
        let list: Vec<Value> = eps
            .into_iter()
            .map(|ep| {
                let k = kept(&st, &ep.url);
                let mut v = serde_json::to_value(&ep).unwrap_or_default();
                v["in_scope"] = json!(st.engine.rules().in_scope(&ep.host));
                v["schema"] = match k {
                    Some(k) => json!({ "source": k.source, "at": k.at, "types": k.schema.types.len(), "fields": k.schema.field_count() }),
                    None => Value::Null,
                };
                v
            })
            .collect();
        Ok(json!({ "endpoints": list, "scanned": exchanges.len(), "limit": MAX_SCANNED }))
    };
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e.into()),
    }
}

#[derive(Deserialize)]
struct UrlQuery {
    url: String,
}

/// The schema for an endpoint: the one loaded or imported, else what the
/// traffic shows. With how often traffic used each field.
async fn schema(State(s): State<AppState>, Query(q): Query<UrlQuery>) -> Response {
    let st = s.clone();
    let work = move || -> anyhow::Result<Value> {
        let exchanges = st.engine.store.graphql_candidates(MAX_SCANNED)?;
        let (source, at, schema, exchange) = match kept(&st, &q.url) {
            Some(k) => (k.source, k.at, k.schema, k.exchange),
            None => ("traffic".to_string(), 0, graphql::infer(&exchanges, &q.url), None),
        };
        let usage = graphql::usage(&schema, &exchanges, &q.url);
        Ok(json!({ "url": q.url, "source": source, "at": at, "exchange": exchange, "schema": schema, "usage": usage }))
    };
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e.into()),
    }
}

#[derive(Deserialize)]
struct LoadBody {
    url: String,
    /// A captured request to this endpoint whose headers (sign-in included)
    /// the schema request copies.
    #[serde(default)]
    from: Option<i64>,
}

/// Headers a schema request leaves out of the copy: the body is new.
fn copied(name: &str) -> bool {
    !matches!(name.to_ascii_lowercase().as_str(), "content-length" | "content-type" | "transfer-encoding" | "content-encoding" | "host")
}

/// Sends one read-only schema request to the endpoint, as the user asked.
/// Scope and a followed program's rules apply as for any Bench send.
async fn load_schema(State(s): State<AppState>, headers: HeaderMap, caller: MaybeCaller, Json(body): Json<LoadBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    let mut req_headers: crate::model::Headers = vec![];
    if let Some(id) = body.from {
        match s.engine.store.get_exchange(id) {
            Ok(Some(ex)) => req_headers.extend(ex.req_headers.into_iter().filter(|(k, _)| copied(k))),
            Ok(None) => return err(StatusCode::NOT_FOUND, "not_found", "that request is no longer in the traffic"),
            Err(e) => return internal(e),
        }
    }
    req_headers.push(("Content-Type".into(), "application/json".into()));
    if !req_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("accept")) {
        req_headers.push(("Accept".into(), "application/json".into()));
    }
    let req = SendRequest {
        method: "POST".into(),
        url: body.url.clone(),
        headers: req_headers,
        body: Some(json!({ "query": graphql::INTROSPECTION_QUERY, "operationName": "IntrospectionQuery" }).to_string()),
        body_base64: None,
        as_user: None,
    };
    let ex = match s.engine.send(req, &initiator(&headers)).await {
        Ok(ex) => ex,
        Err(e) => return send_error(e),
    };
    let raw = codec::decode_body(&ex.resp_headers, &ex.resp_body);
    let parsed = (raw.len() <= MAX_SCHEMA_BYTES).then(|| serde_json::from_slice::<Value>(&raw).ok()).flatten();
    let schema = parsed.as_ref().and_then(|v| Schema::from_introspection(v).ok()).filter(|sc| sc.field_count() > 0);
    let Some(schema) = schema else {
        let why = parsed
            .as_ref()
            .and_then(|v| v.get("errors"))
            .and_then(|e| e.get(0))
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .map(|m| crate::detect::clean(m, 200));
        return Json(json!({
            "ok": false,
            "exchange": ex.id,
            "status": ex.status,
            "message": match why {
                Some(m) => format!("The server did not hand over its schema: “{m}”. Plonix keeps building it from your traffic."),
                None => "The server did not hand over its schema. Plonix keeps building it from your traffic.".to_string(),
            },
        }))
        .into_response();
    };
    let k = Kept { source: "server".into(), at: crate::model::now_ms(), schema, exchange: Some(ex.id) };
    if let Err(e) = keep(&s, &body.url, &k) {
        return internal(e);
    }
    Json(json!({ "ok": true, "exchange": ex.id, "types": k.schema.types.len(), "fields": k.schema.field_count() })).into_response()
}

#[derive(Deserialize)]
struct ImportBody {
    url: String,
    text: String,
}

/// Keeps a schema file the user picked: an introspection answer or SDL.
/// Sends nothing.
async fn import_schema(State(s): State<AppState>, caller: MaybeCaller, Json(body): Json<ImportBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    if body.text.len() > MAX_SCHEMA_BYTES {
        return err(StatusCode::BAD_REQUEST, "bad_request", "that schema file is larger than 16 MB");
    }
    let schema = match Schema::from_file(&body.text) {
        Ok(sc) if sc.field_count() > 0 => sc,
        Ok(_) => return err(StatusCode::BAD_REQUEST, "bad_request", "that file holds no fields"),
        Err(e) => return err(StatusCode::BAD_REQUEST, "bad_request", &format!("not a GraphQL schema: {}", crate::detect::clean(&e, 200))),
    };
    let k = Kept { source: "file".into(), at: crate::model::now_ms(), schema, exchange: None };
    match keep(&s, &body.url, &k) {
        Ok(()) => Json(json!({ "ok": true, "types": k.schema.types.len(), "fields": k.schema.field_count() })).into_response(),
        Err(e) => internal(e),
    }
}

/// Drops a kept schema; the endpoint goes back to what the traffic shows.
async fn forget_schema(State(s): State<AppState>, caller: MaybeCaller, Json(body): Json<UrlQuery>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    match s.engine.store.set_view_state(&key(&body.url), &json!({})) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => internal(e),
    }
}
