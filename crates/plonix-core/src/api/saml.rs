//! SAML: the sign-on messages seen in traffic, decoded, and the signature
//! checks (see [`crate::saml`]).
//!
//! Reading is passive. Sending happens only when the user runs the checks:
//! each changed copy is a replay of the captured request with the message
//! swapped, through the same scope-gated path as the Bench.

use super::*;

use crate::saml::{self, Message, dsig, tamper, xml::Doc};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/saml", get(messages))
        .route("/api/saml/message", get(message))
        .route("/api/saml/edit", post(edit))
        .route("/api/saml/request", post(request))
        .route("/api/saml/test", get(last_test).post(test))
}

/// How many of the newest candidate requests are read.
const MAX_SCANNED: usize = 2000;
/// Largest edited message taken.
const MAX_XML: usize = 2 * 1024 * 1024;

/// Whether this project has seen a SAML message. Kept per engine and only
/// new requests are looked at, so the status poll stays cheap.
pub(super) fn seen_saml(s: &AppState) -> bool {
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
    match s.engine.store.saml_after(after) {
        Ok((now, max)) => {
            *g = Some((me, max, now));
            now
        }
        Err(_) => false,
    }
}

fn hidden_from(s: &AppState, caller: &MaybeCaller, host: &str) -> bool {
    agent_in_scope_only(s, caller) && !s.engine.rules().in_scope(host)
}

async fn messages(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    let st = s.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let rules = st.engine.rules();
        let mut out = vec![];
        for ex in st.engine.store.saml_candidates(MAX_SCANNED)? {
            // Only what was captured: the checks' own copies would bury it.
            if hidden_from(&st, &caller, &ex.host) || matches!(ex.source, Some(crate::model::Source::Replay | crate::model::Source::Scan)) {
                continue;
            }
            let Some(m) = saml::find(&ex) else { continue };
            let (kind, name_id, issuer, signed, problem) = match Doc::parse(&m.xml) {
                Ok(d) => {
                    let sum = saml::summary(&d);
                    (sum.kind, sum.name_id, sum.issuer, sum.signatures.len(), None)
                }
                Err(e) => (String::new(), String::new(), String::new(), 0, Some(e)),
            };
            out.push(json!({
                "id": ex.id,
                "ts": ex.ts,
                "method": ex.method,
                "host": ex.host,
                "path": ex.path,
                "url": ex.url(),
                "status": ex.status,
                "in_scope": rules.in_scope(&ex.host),
                "param": m.param,
                "place": m.place,
                "kind": kind,
                "name_id": name_id,
                "issuer": issuer,
                "signatures": signed,
                "query_signed": m.query_signed,
                "problem": problem,
            }));
        }
        Ok(json!({ "messages": out }))
    })
    .await;
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e.into()),
    }
}

#[derive(Deserialize)]
struct IdQuery {
    id: i64,
}

/// The exchange and the message it carries, or an answer saying why not.
fn load(s: &AppState, caller: &MaybeCaller, id: i64) -> Result<(Exchange, Message), Response> {
    let ex = match s.engine.store.get_exchange(id) {
        Ok(Some(ex)) => ex,
        Ok(None) => return Err(err(StatusCode::NOT_FOUND, "not_found", "that request is no longer in the traffic")),
        Err(e) => return Err(internal(e)),
    };
    if hidden_from(s, caller, &ex.host) {
        return Err(outside_agent_data());
    }
    match saml::find(&ex) {
        Some(m) => Ok((ex, m)),
        None => Err(err(StatusCode::BAD_REQUEST, "bad_request", "that request carries no SAML message")),
    }
}

/// What a message says, with its signatures checked.
fn described(xml: &str) -> Value {
    match Doc::parse(xml) {
        Ok(d) => json!({ "summary": saml::summary(&d), "pretty": saml::pretty(&d) }),
        Err(e) => json!({ "problem": e }),
    }
}

async fn message(State(s): State<AppState>, caller: MaybeCaller, Query(q): Query<IdQuery>) -> Response {
    let (ex, m) = match load(&s, &caller, q.id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let mut v = described(&m.xml);
    v["id"] = json!(ex.id);
    v["url"] = json!(ex.url());
    v["method"] = json!(ex.method);
    v["in_scope"] = json!(s.engine.rules().in_scope(&ex.host));
    v["message"] = json!(m);
    Json(v).into_response()
}

#[derive(Deserialize)]
struct EditBody {
    xml: String,
    /// `check` (read it again), `strip` (take every signature out) or
    /// `resign` (sign every signed element again with a fresh key).
    action: String,
}

/// Changes an edited message without sending anything.
async fn edit(State(_s): State<AppState>, caller: MaybeCaller, Json(b): Json<EditBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    if b.xml.len() > MAX_XML {
        return err(StatusCode::BAD_REQUEST, "bad_request", "that message is too large");
    }
    let mut doc = match Doc::parse(&b.xml) {
        Ok(d) => d,
        Err(e) => return Json(json!({ "xml": b.xml, "problem": e })).into_response(),
    };
    match b.action.as_str() {
        "check" => {}
        "strip" => {
            doc.root.remove_all(&dsig::is_signature);
        }
        "resign" => {
            let sigs = dsig::signatures(&doc);
            if sigs.is_empty() {
                return err(StatusCode::BAD_REQUEST, "bad_request", "the message has no signature to sign again");
            }
            let cert = sigs.iter().find_map(|s| s.certificate.as_ref().map(|c| c.der.clone()));
            let r = tokio::task::spawn_blocking(move || -> Result<Doc, String> {
                let signer = dsig::Signer::like(cert.as_deref())?;
                // Innermost first, so an outer signature covers the new inner one.
                let mut ids: Vec<(usize, String)> = vec![];
                for p in doc.root.all_paths(&dsig::is_signature) {
                    let parent = &p[..p.len() - 1];
                    if let Some(id) = doc.root.at(parent).and_then(|e| e.id()) {
                        ids.push((parent.len(), id.to_string()));
                    }
                }
                ids.sort_by(|a, b| b.0.cmp(&a.0));
                ids.dedup_by(|a, b| a.1 == b.1);
                for (_, id) in ids {
                    dsig::sign(&mut doc, &id, &signer)?;
                }
                Ok(doc)
            })
            .await;
            doc = match r {
                Ok(Ok(d)) => d,
                Ok(Err(e)) => return err(StatusCode::BAD_REQUEST, "bad_request", &e),
                Err(e) => return internal(e.into()),
            };
        }
        _ => return err(StatusCode::BAD_REQUEST, "bad_request", "action must be check, strip or resign"),
    }
    let xml = if b.action == "check" { b.xml } else { doc.to_xml() };
    let mut v = described(&xml);
    v["xml"] = json!(xml);
    Json(v).into_response()
}

#[derive(Deserialize)]
struct RequestBody {
    id: i64,
    xml: String,
    #[serde(default)]
    drop_query_signature: bool,
}

/// The captured request with `xml` in the message's place, for the Bench.
async fn request(State(s): State<AppState>, caller: MaybeCaller, Json(b): Json<RequestBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    let (ex, m) = match load(&s, &caller, b.id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let (target, body) = m.replay_parts(&ex, &b.xml, b.drop_query_signature);
    let full = ex.url();
    let host_end = full.find("://").map(|i| i + 3).and_then(|i| full[i..].find('/').map(|j| i + j)).unwrap_or(full.len());
    let url = match &target {
        Some(t) => format!("{}{t}", &full[..host_end]),
        None => full,
    };
    Json(json!({ "url": url, "method": ex.method, "body": body, "place": m.place })).into_response()
}

#[derive(Deserialize)]
struct TestBody {
    id: i64,
    /// Who the changed copies claim to be.
    #[serde(default)]
    user: Option<String>,
    /// An edited message to start from instead of the captured one.
    #[serde(default)]
    xml: Option<String>,
    /// Wait between requests, in milliseconds.
    #[serde(default)]
    delay_ms: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Cell {
    status: Option<u16>,
    len: i64,
    ms: i64,
    exchange_id: i64,
    location: String,
    error: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Row {
    key: String,
    label: String,
    what: String,
    control: bool,
    still_valid: bool,
    cell: Cell,
    /// `accepted`, `refused`, `different` or `unclear`.
    verdict: Value,
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct Report {
    id: i64,
    url: String,
    at: i64,
    user: String,
    original_user: String,
    original: Option<Cell>,
    rows: Vec<Row>,
    /// Something to know before reading the rows.
    note: Option<String>,
}

fn test_key(id: i64) -> String {
    format!("saml-test:{id}")
}

fn cell_of(ex: &Exchange) -> Cell {
    Cell { status: ex.status, len: ex.resp_size.unwrap_or(ex.resp_body.len() as i64), ms: ex.duration_ms, exchange_id: ex.id, location: tamper::Shape::of(ex).location, error: ex.error.clone() }
}

/// Sends the original message again, then each changed copy, and reads
/// every answer against the original's and a broken signature's.
async fn test(State(s): State<AppState>, caller: MaybeCaller, headers: HeaderMap, Json(b): Json<TestBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    if let Err(e) = s.engine.check_automation("SAML signature checks") {
        return send_error(e);
    }
    let (ex, m) = match load(&s, &caller, b.id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if m.param != "SAMLResponse" {
        return err(StatusCode::BAD_REQUEST, "bad_request", "the signature checks need a SAML response; this request carries a SAML request");
    }
    let start = b.xml.clone().unwrap_or_else(|| m.xml.clone());
    let doc = match Doc::parse(&start) {
        Ok(d) => d,
        Err(e) => return err(StatusCode::BAD_REQUEST, "bad_request", &e),
    };
    let user = b.user.clone().map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
    let original_user = saml::summary(&doc).name_id;
    let (u, qs) = (user.clone(), m.query_signed);
    let variants = match tokio::task::spawn_blocking(move || tamper::variants(&doc, u.as_deref(), qs)).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return err(StatusCode::BAD_REQUEST, "bad_request", &e),
        Err(e) => return internal(e.into()),
    };
    let who = initiator(&headers);
    let delay = std::time::Duration::from_millis(b.delay_ms.unwrap_or(0).min(crate::authcheck::MAX_DELAY_MS));
    let send = |xml: String, drop: bool| {
        let (target, body) = m.replay_parts(&ex, &xml, drop);
        let replay = crate::engine::ReplayRequest { id: ex.id, method: None, target, set_headers: vec![], remove_headers: vec![], body, as_user: None };
        let s = s.clone();
        let who = who.clone();
        async move { s.engine.replay(replay, &who).await }
    };
    let mut report = Report { id: ex.id, url: ex.url(), at: crate::model::now_ms(), user: user.clone().unwrap_or_default(), original_user, ..Default::default() };
    // The original, as captured: what being let in looks like.
    let original = match send(start.clone(), false).await {
        Ok(x) => x,
        Err(e) => return send_error(e),
    };
    report.original = Some(cell_of(&original));
    let original_shape = tamper::Shape::of(&original);
    let mut shapes: Vec<(usize, tamper::Shape)> = vec![];
    for v in &variants {
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let cell = match send(v.xml.clone(), v.drop_query_signature).await {
            Ok(x) => {
                shapes.push((report.rows.len(), tamper::Shape::of(&x)));
                cell_of(&x)
            }
            Err(e) => Cell { status: None, len: 0, ms: 0, exchange_id: ex.id, location: String::new(), error: Some(e.to_string()) },
        };
        report.rows.push(Row { key: v.key.clone(), label: v.label.clone(), what: v.what.clone(), control: v.control, still_valid: v.still_valid, cell, verdict: Value::Null });
    }
    let refusal = report.rows.iter().position(|r| r.control).and_then(|i| shapes.iter().find(|(j, _)| *j == i).map(|(_, sh)| sh.clone()));
    let mut unclear = false;
    for (i, shape) in &shapes {
        let v = tamper::verdict(shape, &original_shape, refusal.as_ref());
        unclear |= v == tamper::Verdict::Unclear && !report.rows[*i].control;
        report.rows[*i].verdict = json!(v);
    }
    if refusal.is_some() && tamper::verdict(&original_shape, &original_shape, refusal.as_ref()) == tamper::Verdict::Unclear {
        report.note = Some("The app answered the original and the broken signature the same way. It may refuse a message it has seen before, or this one has expired: sign in again for a fresh one and run the checks on that.".into());
    } else if unclear {
        report.note = Some("Some answers look like neither the original nor a refusal. Open them to see.".into());
    }
    if let Err(e) = s.engine.store.set_view_state(&test_key(ex.id), &serde_json::to_value(&report).unwrap_or_default()) {
        tracing::warn!("could not keep the SAML checks: {e:#}");
    }
    Json(report).into_response()
}

async fn last_test(State(s): State<AppState>, caller: MaybeCaller, Query(q): Query<IdQuery>) -> Response {
    if let Ok(Some(ex)) = s.engine.store.get_exchange(q.id)
        && hidden_from(&s, &caller, &ex.host)
    {
        return outside_agent_data();
    }
    match s.engine.store.view_state(&test_key(q.id)) {
        Ok(Some(v)) if v.get("rows").is_some() => Json(v).into_response(),
        Ok(_) => Json(json!({ "rows": [] })).into_response(),
        Err(e) => internal(e),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn places_serialize_plainly() {
        assert_eq!(serde_json::to_value(crate::saml::Place::Body).unwrap(), "body");
    }
}
