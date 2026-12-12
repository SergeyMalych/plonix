//! GraphQL: the operations seen in traffic and the schema behind each
//! endpoint (see [`crate::graphql`]).
//!
//! Reading is passive. The one route that sends, loading a schema from the
//! server, sends a single read-only schema request through the same
//! scope-gated path as the Bench, and only when the user asks.

use super::*;
use crate::engine::SendRequest;
use std::collections::BTreeMap;

use crate::graphql::{self, Schema};
use crate::graphql_access;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/graphql", get(endpoints))
        .route("/api/graphql/schema", get(schema))
        .route("/api/graphql/schema/load", post(load_schema))
        .route("/api/graphql/schema/import", post(import_schema))
        .route("/api/graphql/schema/forget", post(forget_schema))
        .route("/api/graphql/access", get(last_access).post(access))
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

/// The host of an endpoint URL.
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
    if authority.starts_with('[') { authority.split(']').next().map(|h| h.trim_start_matches('[')).unwrap_or("") } else { authority.split(':').next().unwrap_or("") }
}

/// An agent kept to in-scope traffic sees nothing about an endpoint outside it.
fn hidden_from(s: &AppState, caller: &MaybeCaller, url: &str) -> bool {
    agent_in_scope_only(s, caller) && !s.engine.rules().in_scope(host_of(url))
}

async fn endpoints(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    let in_scope_only = agent_in_scope_only(&s, &caller);
    let st = s.clone();
    let work = move || -> anyhow::Result<Value> {
        let exchanges = st.engine.store.graphql_candidates(MAX_SCANNED)?;
        let (found, users) = super::bench::found_sessions(&st)?;
        let eps = graphql::operations(&exchanges, sender(&users, &found));
        let list: Vec<Value> = eps
            .into_iter()
            .filter(|ep| !in_scope_only || st.engine.rules().in_scope(&ep.host))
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
async fn schema(State(s): State<AppState>, caller: MaybeCaller, Query(q): Query<UrlQuery>) -> Response {
    if hidden_from(&s, &caller, &q.url) {
        return outside_agent_data();
    }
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

/* ---------------------------------------------------------------------
   The access grid
   --------------------------------------------------------------------- */

#[derive(Deserialize)]
struct AccessBody {
    url: String,
    /// Operation keys to check; every operation seen when empty.
    #[serde(default)]
    keys: Vec<String>,
    /// Saved users to send as; all of them when empty.
    #[serde(default)]
    user_ids: Vec<String>,
    #[serde(default = "yes")]
    include_anon: bool,
    /// Also send mutations. Off unless the person ticks it.
    #[serde(default)]
    include_mutations: bool,
    /// Send each person's own request that carried an id as everyone else.
    #[serde(default = "yes")]
    owners: bool,
    /// Try the operations nobody was seen calling, as one user.
    #[serde(default = "yes")]
    unseen: bool,
    /// Who to try them as; the least privileged saved user when absent.
    #[serde(default)]
    unseen_as: Option<String>,
    #[serde(default)]
    delay_ms: Option<u64>,
}

fn yes() -> bool {
    true
}

fn access_key(url: &str) -> String {
    format!("graphql-access:{url}")
}

/// One row to send: which request, and with what body.
struct Planned {
    row: graphql_access::Row,
    index: usize,
    batch: usize,
    /// A new body (an unseen operation); the request's own otherwise.
    body: Option<String>,
    /// Send only as this identity.
    only: Option<String>,
}

/// Works out the rows from the traffic and the schema. Sends nothing.
/// What a check will send: who as, the saved users that takes, the rows,
/// and what was left out.
struct Plan {
    identities: Vec<graphql_access::Identity>,
    users: Vec<crate::users::SavedUser>,
    rows: Vec<Planned>,
    skipped: Vec<String>,
}

fn plan(s: &AppState, body: &AccessBody) -> anyhow::Result<Result<Plan, String>> {
    use graphql_access::{Row, RowKind};
    let exchanges = s.engine.store.graphql_candidates(MAX_SCANNED)?;
    let (found, all_users) = super::bench::found_sessions(s)?;
    let who = sender(&all_users, &found);
    let eps = graphql::operations(&exchanges, &who);
    let Some(ep) = eps.into_iter().find(|e| e.url == body.url) else {
        return Ok(Err("no GraphQL requests to that endpoint were found in the traffic".into()));
    };
    let users: Vec<_> = if body.user_ids.is_empty() { all_users.clone() } else { all_users.iter().filter(|u| body.user_ids.contains(&u.id)).cloned().collect() };
    let mut identities: Vec<graphql_access::Identity> = users.iter().map(|u| graphql_access::Identity { id: u.id.clone(), label: u.name.clone(), anon: false }).collect();
    if body.include_anon {
        identities.push(graphql_access::Identity { id: "signed-out".into(), label: "Signed out".into(), anon: true });
    }
    let mut planned = vec![];
    let mut skipped = vec![];
    let row = |kind: RowKind, o_kind: &str, key: &str, name: &str, target: i64| Row {
        kind,
        op_kind: o_kind.to_string(),
        key: key.to_string(),
        name: name.to_string(),
        detail: None,
        owner: None,
        target_id: target,
        method: o_kind.to_ascii_uppercase(),
        host: ep.host.clone(),
        path: name.to_string(),
        cells: vec![],
        notes: vec![],
        public: false,
        look: false,
    };
    // Every request on this endpoint, newest first, by operation. A batch
    // that also changes data is not replayed unless asked.
    let mut by_key: std::collections::HashMap<String, Vec<(&Exchange, graphql::Request)>> = Default::default();
    for ex in exchanges.iter().filter(|e| graphql::endpoint_of(e) == ep.url) {
        let reqs = graphql::requests_in(ex);
        let keys: Vec<Option<(String, String)>> = reqs.iter().map(|r| r.key()).collect();
        if !body.include_mutations && keys.iter().flatten().any(|(k, _)| k == "mutation") && reqs.len() > 1 {
            continue;
        }
        for (r, k) in reqs.into_iter().zip(keys) {
            if let Some((_, key)) = k {
                by_key.entry(key).or_default().push((ex, r));
            }
        }
    }
    let sent_by = sent_by(&by_key, &who);
    for o in ep.operations.iter().filter(|o| body.keys.is_empty() || body.keys.contains(&o.key)) {
        let name = o.name.clone().unwrap_or_else(|| o.fields.join(", "));
        // Subscriptions stay open; a schema request is not the app's own.
        if o.kind == "subscription" || (!o.fields.is_empty() && o.fields.iter().all(|f| f.starts_with("__"))) {
            continue;
        }
        if o.kind == "mutation" && !body.include_mutations {
            skipped.push(format!("mutation {name}"));
            continue;
        }
        // Each request that carried this operation, newest first, with its place in a batch.
        let mut carried: Vec<(&Exchange, graphql::Request)> = by_key.get(&o.key).cloned().unwrap_or_default();
        // The app's own requests, captured from the browser, before the ones
        // Plonix sent (earlier checks, the Bench): those are not anyone's own.
        if carried.iter().any(|(ex, _)| ex.initiator.is_none()) {
            carried.retain(|(ex, _)| ex.initiator.is_none());
        }
        let Some((newest, first)) = carried.first() else {
            skipped.push(format!("{} {name}: only sent in a batch with a mutation", o.kind));
            continue;
        };
        let ids = first.operation().map(|op| graphql_access::id_vars(&op)).unwrap_or_default();
        let mut owners: Vec<Planned> = vec![];
        if body.owners && !ids.is_empty() {
            let mut seen_owner: Vec<String> = vec![];
            // Only requests the app itself sent: one Plonix sent as someone is not theirs.
            for (ex, r) in carried.iter().filter(|(ex, _)| ex.initiator.is_none()) {
                let Some(owner) = who(ex) else { continue };
                if seen_owner.contains(&owner) || seen_owner.len() >= graphql_access::MAX_OWNERS {
                    continue;
                }
                seen_owner.push(owner.clone());
                let values: Vec<String> = ids
                    .iter()
                    .filter_map(|v| r.variables.get(v).map(|x| format!("{v} {}", x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string()))))
                    .collect();
                let mut rw = row(RowKind::Owner, &o.kind, &o.key, &name, ex.id);
                rw.detail = (!values.is_empty()).then(|| values.join(", "));
                rw.path = format!("{name} · {}'s request{}", graphql_access::short(&owner), rw.detail.as_deref().map(|d| format!(", {d}")).unwrap_or_default());
                rw.owner = Some(owner);
                owners.push(Planned { row: rw, index: r.index, batch: r.batch, body: None, only: None });
            }
        }
        if owners.is_empty() {
            planned.push(Planned { row: row(RowKind::Op, &o.kind, &o.key, &name, newest.id), index: first.index, batch: first.batch, body: None, only: None });
        } else {
            planned.extend(owners);
        }
    }
    if body.unseen {
        let schema = match kept(s, &body.url) {
            Some(k) => k.schema,
            None => graphql::infer(&exchanges, &body.url),
        };
        let usage = graphql::usage(&schema, &exchanges, &body.url);
        let seen = graphql_access::seen_values(&ep.operations);
        let as_user = match &body.unseen_as {
            Some(id) => all_users.iter().find(|u| &u.id == id),
            None => graphql_access::lowest(&users, &sent_by),
        };
        // A request that sends a JSON body, to send the new ones on.
        let sample = by_key.values().flatten().map(|(e, _)| *e).filter(|e| e.method.eq_ignore_ascii_case("POST")).max_by_key(|e| (e.initiator.is_none(), e.id));
        let kinds: &[&str] = if body.include_mutations { &["query", "mutation"] } else { &["query"] };
        for kind in kinds {
            let Some(root) = schema.root(kind).and_then(|r| schema.get(r)) else { continue };
            for f in &root.fields {
                if usage.get(&format!("{}.{}", root.name, f.name)).copied().unwrap_or(0) > 0 || f.name.starts_with("__") {
                    continue;
                }
                let Some(sample) = sample else {
                    skipped.push(format!("{kind} {}: no POST request to this endpoint to send it on", f.name));
                    continue;
                };
                // As the least privileged user, else signed out.
                let (only, label) = match as_user {
                    Some(u) => (u.id.clone(), graphql_access::short(&u.name).to_string()),
                    None if body.include_anon => ("signed-out".to_string(), "signed out".to_string()),
                    None => continue,
                };
                match graphql_access::probe(&schema, kind, &f.name, &seen) {
                    Ok((_, b)) => {
                        let mut rw = row(RowKind::Unseen, kind, &f.name, &f.name, sample.id);
                        rw.detail = Some(format!("never seen in traffic, tried as {label}"));
                        planned.push(Planned { row: rw, index: 0, batch: 1, body: Some(b.to_string()), only: Some(only) });
                    }
                    Err(arg) => skipped.push(format!("{kind} {}: needs a value for {arg}", f.name)),
                }
            }
        }
        // The one unseen user must be among the identities shown.
        if let Some(u) = as_user
            && planned.iter().any(|p| p.only.as_deref() == Some(u.id.as_str()))
            && !identities.iter().any(|i| i.id == u.id)
        {
            identities.insert(0, graphql_access::Identity { id: u.id.clone(), label: u.name.clone(), anon: false });
        }
    }
    if identities.is_empty() {
        return Ok(Err("choose at least one saved user, or keep the signed-out check on".into()));
    }
    planned.truncate(graphql_access::MAX_ROWS);
    // The unseen user might not be among those picked: keep every saved user it needs.
    let needed: Vec<crate::users::SavedUser> = all_users.iter().filter(|u| identities.iter().any(|i| i.id == u.id)).cloned().collect();
    Ok(Ok(Plan { identities, users: needed, rows: planned, skipped }))
}

/// How many operations each person sent from the app itself (not Plonix's
/// own sends), to find the one with the fewest rights.
fn sent_by(by_key: &std::collections::HashMap<String, Vec<(&Exchange, graphql::Request)>>, who: &impl Fn(&Exchange) -> Option<String>) -> BTreeMap<String, usize> {
    let mut out: BTreeMap<String, usize> = BTreeMap::new();
    for list in by_key.values() {
        let mut names: Vec<String> = list.iter().filter(|(ex, _)| ex.initiator.is_none()).filter_map(|(ex, _)| who(ex)).collect();
        names.sort();
        names.dedup();
        for n in names {
            *out.entry(n).or_default() += 1;
        }
    }
    out
}

/// The saved user unseen operations are tried as by default.
fn fewest_rights(s: &AppState, url: &str) -> anyhow::Result<Option<String>> {
    let exchanges = s.engine.store.graphql_candidates(MAX_SCANNED)?;
    let (found, users) = super::bench::found_sessions(s)?;
    let who = sender(&users, &found);
    let mut by_key: std::collections::HashMap<String, Vec<(&Exchange, graphql::Request)>> = Default::default();
    for ex in exchanges.iter().filter(|e| graphql::endpoint_of(e) == url) {
        for r in graphql::requests_in(ex) {
            if let Some((_, key)) = r.key() {
                by_key.entry(key).or_default().push((ex, r));
            }
        }
    }
    Ok(graphql_access::lowest(&users, &sent_by(&by_key, &who)).map(|u| u.id.clone()))
}

/// Sends each operation seen in traffic as every chosen identity and reads
/// the answers. User-only; every request is scope-gated in the engine.
async fn access(State(s): State<AppState>, caller: MaybeCaller, headers: HeaderMap, Json(body): Json<AccessBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    if let Err(e) = s.engine.check_automation("Access check") {
        return send_error(e);
    }
    let st = s.clone();
    let body = Arc::new(body);
    let b = body.clone();
    let planned = match tokio::task::spawn_blocking(move || plan(&st, &b)).await {
        Ok(Ok(Ok(p))) => p,
        Ok(Ok(Err(m))) => return err(StatusCode::BAD_REQUEST, "bad_request", &m),
        Ok(Err(e)) => return internal(e),
        Err(e) => return internal(e.into()),
    };
    let Plan { identities, users, rows: plan, skipped } = planned;
    if plan.is_empty() {
        let why = if skipped.is_empty() { "nothing to check on this endpoint".to_string() } else { format!("nothing to check: {}", skipped.join("; ")) };
        return err(StatusCode::BAD_REQUEST, "bad_request", &why);
    }
    crate::usage::record("access_check");
    let who = initiator(&headers);
    let delay = std::time::Duration::from_millis(body.delay_ms.unwrap_or(0).min(crate::authcheck::MAX_DELAY_MS));
    let mut report = graphql_access::Report { url: body.url.clone(), identities: identities.clone(), skipped, ..Default::default() };
    report.planned = plan.iter().map(|p| if p.only.is_some() { 1 } else { identities.len() }).sum();
    let mut first = true;
    'rows: for p in plan {
        let mut row = p.row;
        let Ok(Some(orig)) = s.engine.store.get_exchange(row.target_id) else { continue };
        let remove_auth: Vec<String> = crate::users::AUTH_HEADERS
            .iter()
            .map(|h| h.to_string())
            .chain(orig.req_headers.iter().map(|(k, _)| k.clone()).filter(|k| crate::users::is_auth_header(k)))
            .collect();
        for ident in identities.iter().filter(|i| p.only.as_ref().is_none_or(|o| *o == i.id)) {
            if report.sent >= graphql_access::MAX_REQUESTS {
                report.truncated = true;
                break 'rows;
            }
            if !first && !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            first = false;
            let user = if ident.anon { None } else { users.iter().find(|u| u.id == ident.id) };
            let mut set_headers = user.map(|u| u.request_headers(&orig.host, &orig.path, crate::users::now_secs())).unwrap_or_default();
            if p.body.is_some() {
                set_headers.push(("Content-Type".into(), "application/json".into()));
            }
            let replay = crate::engine::ReplayRequest { id: orig.id, method: None, target: None, set_headers, remove_headers: remove_auth.clone(), body: p.body.clone(), as_user: None };
            let cell = match s.engine.replay(replay, &who).await {
                Ok(ex) => {
                    report.sent += 1;
                    if let Some(u) = user
                        && let Err(e) = s.engine.store.absorb_cookies(&u.id, &ex.host, &ex.resp_headers)
                    {
                        tracing::warn!("saved user {}: could not keep its cookies: {e:#}", u.id);
                    }
                    let answer = graphql_access::answer(graphql::response_json(&ex).as_ref(), p.index, p.batch);
                    graphql_access::Cell { identity: ident.id.clone(), status: ex.status, len: ex.resp_size.unwrap_or(ex.resp_body.len() as i64), ms: ex.duration_ms, exchange_id: ex.id, error: ex.error, answer }
                }
                Err(e @ SendError::OutOfScope { .. }) if report.sent == 0 => return send_error(e),
                Err(e) => graphql_access::Cell { identity: ident.id.clone(), status: None, len: 0, ms: 0, exchange_id: orig.id, error: Some(e.to_string()), answer: Default::default() },
            };
            row.cells.push(cell);
        }
        graphql_access::notes_for(&mut row, &identities);
        report.rows.push(row);
    }
    if let Err(e) = s.engine.store.set_view_state(&access_key(&body.url), &serde_json::to_value(&report).unwrap_or_default()) {
        tracing::warn!("could not keep the GraphQL access check: {e:#}");
    }
    Json(report).into_response()
}

/// The last access check on an endpoint, kept so the screen shows it again.
async fn last_access(State(s): State<AppState>, caller: MaybeCaller, Query(q): Query<UrlQuery>) -> Response {
    if hidden_from(&s, &caller, &q.url) {
        return outside_agent_data();
    }
    let (st, url) = (s.clone(), q.url.clone());
    let lowest = tokio::task::spawn_blocking(move || fewest_rights(&st, &url)).await.ok().and_then(Result::ok).flatten();
    match s.engine.store.view_state(&access_key(&q.url)) {
        Ok(Some(v)) if v.get("rows").is_some() => {
            if hidden_from(&s, &caller, &q.url) {
                return outside_agent_data();
            }
            Json(json!({ "report": v, "fewest_rights": lowest })).into_response()
        }
        Ok(_) => Json(json!({ "report": null, "fewest_rights": lowest })).into_response(),
        Err(e) => internal(e),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn host_of_an_endpoint() {
        assert_eq!(super::host_of("https://api.example.com/graphql"), "api.example.com");
        assert_eq!(super::host_of("http://user@h.test:8080/gql?x=1"), "h.test");
        assert_eq!(super::host_of("https://[::1]:4000/graphql"), "::1");
    }
}
