//! Tokens: the JSON web tokens seen in traffic, decoded, signed again, and
//! the checks for how the app verifies them (see [`crate::tokens`]).
//!
//! Reading is passive. Sending happens only when the user runs the checks:
//! each changed copy is a replay of the captured request with the token
//! swapped, through the same scope-gated path as the Bench.

use super::*;

use crate::saml::tamper;
use crate::tokens::{self, Sign};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/tokens", get(list))
        .route("/api/tokens/one", get(one))
        .route("/api/tokens/build", post(build))
        .route("/api/tokens/guess", post(guess))
        .route("/api/tokens/test", get(last_test).post(test))
}

/// How many of the newest candidate requests are read.
const MAX_SCANNED: usize = 3000;
const MAX_TOKEN: usize = 64 * 1024;

/// Whether this project has seen a token. Kept per engine and only new
/// requests are looked at, so the status poll stays cheap.
pub(super) fn seen_tokens(s: &AppState) -> bool {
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
    match s.engine.store.tokens_after(after) {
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

fn captured(ex: &Exchange) -> bool {
    !matches!(ex.source, Some(crate::model::Source::Replay | crate::model::Source::Scan))
}

/// Tokens are credentials: an agent sees where each one was and what it
/// says, never one it could send.
fn masked(token: &str) -> String {
    format!("{}…", token.split('.').next().unwrap_or("").chars().take(16).collect::<String>())
}

async fn list(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    let user = is_user(&caller);
    let st = s.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let rules = st.engine.rules();
        // Newest first, so each token's row points at the latest request that carried it.
        let mut rows: Vec<Value> = vec![];
        let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for ex in st.engine.store.token_candidates(MAX_SCANNED)? {
            if hidden_from(&st, &caller, &ex.host) || !captured(&ex) {
                continue;
            }
            for f in tokens::find(&ex) {
                if let Some(&i) = index.get(&f.token) {
                    let r = &mut rows[i];
                    r["count"] = json!(r["count"].as_i64().unwrap_or(1) + 1);
                    let in_scope = rules.in_scope(&ex.host);
                    if let Some(list) = r["requests"].as_array_mut()
                        && list.len() < 12
                        && !list.iter().any(|x| x["method"] == json!(ex.method) && x["path"] == json!(ex.path) && x["host"] == json!(ex.host))
                    {
                        list.push(json!({ "id": ex.id, "method": ex.method, "host": ex.host, "path": ex.path, "in_scope": in_scope }));
                    }
                    // Point at the newest GET that worked, on a host in scope:
                    // checks can run there, sending it a dozen times changes
                    // nothing, and it has an answer to tell a refusal from.
                    let good = |method: &Value, status: &Value, scoped: bool| scoped && method == "GET" && status.as_u64().is_some_and(|c| (200..300).contains(&c));
                    let better = good(&json!(ex.method), &json!(ex.status), in_scope) && !good(&r["method"], &r["status"], r["in_scope"] == json!(true));
                    if better || (r["in_scope"] == json!(false) && in_scope) {
                        for (k, v) in [("id", json!(ex.id)), ("ts", json!(ex.ts)), ("status", json!(ex.status)), ("method", json!(ex.method)), ("host", json!(ex.host)), ("path", json!(ex.path)), ("in_scope", json!(true)), ("place", json!(f.place)), ("name", json!(f.name))] {
                            r[k] = v;
                        }
                    }
                    continue;
                }
                let Ok(p) = tokens::parse(&f.token) else { continue };
                index.insert(f.token.clone(), rows.len());
                rows.push(json!({
                    "token": if user { f.token.clone() } else { masked(&f.token) },
                    "place": f.place,
                    "name": f.name,
                    "id": ex.id,
                    "ts": ex.ts,
                    "method": ex.method,
                    "status": ex.status,
                    "host": ex.host,
                    "path": ex.path,
                    "in_scope": rules.in_scope(&ex.host),
                    "summary": tokens::summary(&p),
                    "count": 1,
                    "requests": [{ "id": ex.id, "method": ex.method, "host": ex.host, "path": ex.path, "in_scope": rules.in_scope(&ex.host) }],
                }));
            }
        }
        Ok(json!({ "tokens": rows }))
    })
    .await;
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e.into()),
    }
}

/// The RSA public keys the app published in responses Plonix saw.
fn published_keys(s: &AppState) -> Vec<tokens::PublicKey> {
    let mut out: Vec<tokens::PublicKey> = vec![];
    let Ok(cands) = s.engine.store.public_key_candidates(40) else { return out };
    for ex in cands {
        let Some(body) = crate::codec::decode_whole(&ex.resp_headers, &ex.resp_body, s.engine.body_limit()) else { continue };
        let text = String::from_utf8_lossy(&body);
        for k in tokens::public_keys_in(&text, &format!("{}{}", ex.host, ex.path)) {
            if !out.iter().any(|o| o.pem == k.pem) {
                out.push(k);
            }
        }
        if out.len() >= 4 {
            break;
        }
    }
    out
}

#[derive(Deserialize)]
struct OneQuery {
    id: i64,
    token: String,
}

/// The exchange that carried a token, or an answer saying why not.
fn load(s: &AppState, caller: &MaybeCaller, id: i64, token: &str) -> Result<Exchange, Response> {
    let ex = match s.engine.store.get_exchange(id) {
        Ok(Some(ex)) => ex,
        Ok(None) => return Err(err(StatusCode::NOT_FOUND, "not_found", "that request is no longer in the traffic")),
        Err(e) => return Err(internal(e)),
    };
    if hidden_from(s, caller, &ex.host) {
        return Err(outside_agent_data());
    }
    if !tokens::find(&ex).iter().any(|f| f.token == token) {
        return Err(err(StatusCode::BAD_REQUEST, "bad_request", "that request does not carry this token"));
    }
    Ok(ex)
}

async fn one(State(s): State<AppState>, caller: MaybeCaller, Query(q): Query<OneQuery>) -> Response {
    let ex = match load(&s, &caller, q.id, &q.token) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let p = match tokens::parse(&q.token) {
        Ok(p) => p,
        Err(e) => return err(StatusCode::BAD_REQUEST, "bad_request", &e),
    };
    let st = s.clone();
    let keys = tokio::task::spawn_blocking(move || published_keys(&st)).await.unwrap_or_default();
    Json(json!({
        "id": ex.id,
        "url": ex.url(),
        "method": ex.method,
        "in_scope": s.engine.rules().in_scope(&ex.host),
        "token": q.token,
        "parts": p,
        "summary": tokens::summary(&p),
        "keys": keys,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct BuildBody {
    header: String,
    payload: String,
    /// `keep`, `empty`, `none`, `hmac` or `newkey`.
    sign: String,
    #[serde(default)]
    signature: String,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    alg: String,
}

/// Puts a token together. Nothing is sent.
async fn build(caller: MaybeCaller, Json(b): Json<BuildBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    if b.header.len() + b.payload.len() > MAX_TOKEN {
        return err(StatusCode::BAD_REQUEST, "bad_request", "that token is too large");
    }
    let how = match b.sign.as_str() {
        "keep" => Sign::Keep(b.signature),
        "empty" => Sign::Empty,
        "none" => Sign::None(if b.alg.is_empty() { "none".into() } else { b.alg }),
        "hmac" => Sign::Hmac { alg: if b.alg.starts_with("HS") { b.alg } else { "HS256".into() }, secret: b.secret.into_bytes() },
        "newkey" => Sign::NewKey,
        _ => return err(StatusCode::BAD_REQUEST, "bad_request", "sign must be keep, empty, none, hmac or newkey"),
    };
    let r = tokio::task::spawn_blocking(move || tokens::build(&b.header, &b.payload, &how)).await;
    match r {
        Ok(Ok(t)) => {
            let summary = tokens::parse(&t).map(|p| tokens::summary(&p)).ok();
            Json(json!({ "token": t, "summary": summary })).into_response()
        }
        Ok(Err(e)) => err(StatusCode::BAD_REQUEST, "bad_request", &e),
        Err(e) => internal(e.into()),
    }
}

#[derive(Deserialize)]
struct GuessBody {
    id: i64,
    token: String,
}

/// Tries common secrets offline against an HMAC-signed token.
async fn guess(State(s): State<AppState>, caller: MaybeCaller, Json(b): Json<GuessBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    let ex = match load(&s, &caller, b.id, &b.token) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let words = tokens::words_from_host(&ex.host);
    let secret = tokio::task::spawn_blocking(move || tokens::guess_secret(&b.token, &words)).await.ok().flatten();
    Json(json!({ "secret": secret })).into_response()
}

#[derive(Deserialize)]
struct TestBody {
    id: i64,
    token: String,
    /// Who the changed copies claim to be.
    #[serde(default)]
    user: Option<String>,
    /// A shared secret already known, for the properly signed rows.
    #[serde(default)]
    secret: Option<String>,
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
    token: String,
    cell: Cell,
    verdict: Value,
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct Report {
    id: i64,
    url: String,
    at: i64,
    token: String,
    user: String,
    original: Option<Cell>,
    rows: Vec<Row>,
    note: Option<String>,
}

fn test_key(id: i64) -> String {
    format!("tokens-test:{id}")
}

fn cell_of(ex: &Exchange) -> Cell {
    Cell { status: ex.status, len: ex.resp_size.unwrap_or(ex.resp_body.len() as i64), ms: ex.duration_ms, exchange_id: ex.id, location: tamper::Shape::of(ex).location, error: ex.error.clone() }
}

/// The captured request again, with `new` wherever it carried `old`.
fn swapped(ex: &Exchange, old: &str, new: &str) -> crate::engine::ReplayRequest {
    let target = {
        let t = if ex.query.is_empty() { ex.path.clone() } else { format!("{}?{}", ex.path, ex.query) };
        t.contains(old).then(|| t.replace(old, new))
    };
    let set_headers = ex.req_headers.iter().filter(|(_, v)| v.contains(old)).map(|(k, v)| (k.clone(), v.replace(old, new))).collect();
    let body = ex.req_body.windows(old.len()).any(|w| w == old.as_bytes()).then(|| String::from_utf8_lossy(&ex.req_body).replace(old, new));
    crate::engine::ReplayRequest { id: ex.id, method: None, target, set_headers, remove_headers: vec![], body, as_user: None }
}

/// Sends the request again as captured, then each changed copy of its
/// token, and reads every answer against the original's and a broken
/// signature's.
async fn test(State(s): State<AppState>, caller: MaybeCaller, headers: HeaderMap, Json(b): Json<TestBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    if let Err(e) = s.engine.check_automation("token checks") {
        return send_error(e);
    }
    let ex = match load(&s, &caller, b.id, &b.token) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = b.user.clone().map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
    let secret = b.secret.clone().filter(|x| !x.is_empty());
    let st = s.clone();
    let (tok, u) = (b.token.clone(), user.clone());
    let variants = match tokio::task::spawn_blocking(move || {
        let keys = published_keys(&st);
        tokens::variants(&tok, u.as_deref(), secret.as_deref(), &keys)
    })
    .await
    {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return err(StatusCode::BAD_REQUEST, "bad_request", &e),
        Err(e) => return internal(e.into()),
    };
    let who = initiator(&headers);
    let delay = std::time::Duration::from_millis(b.delay_ms.unwrap_or(0).min(crate::authcheck::MAX_DELAY_MS));
    let mut report = Report { id: ex.id, url: ex.url(), at: crate::model::now_ms(), token: b.token.clone(), user: user.unwrap_or_default(), ..Default::default() };
    let original = match s.engine.replay(swapped(&ex, &b.token, &b.token), &who).await {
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
        let cell = match s.engine.replay(swapped(&ex, &b.token, &v.token), &who).await {
            Ok(x) => {
                shapes.push((report.rows.len(), tamper::Shape::of(&x)));
                cell_of(&x)
            }
            Err(e) => Cell { status: None, len: 0, ms: 0, exchange_id: ex.id, location: String::new(), error: Some(e.to_string()) },
        };
        report.rows.push(Row { key: v.key.clone(), label: v.label.clone(), what: v.what.clone(), control: v.control, token: v.token.clone(), cell, verdict: Value::Null });
    }
    let refusal = report.rows.iter().position(|r| r.control).and_then(|i| shapes.iter().find(|(j, _)| *j == i).map(|(_, sh)| sh.clone()));
    let mut unclear = false;
    for (i, shape) in &shapes {
        let v = tamper::verdict(shape, &original_shape, refusal.as_ref());
        unclear |= v == tamper::Verdict::Unclear && !report.rows[*i].control;
        report.rows[*i].verdict = json!(v);
    }
    if refusal.is_some() && tamper::verdict(&original_shape, &original_shape, refusal.as_ref()) == tamper::Verdict::Unclear {
        report.note = Some("The app answered the original and the broken signature the same way. The token may have expired, or this request does not need it: pick a request that fails without it.".into());
    } else if refusal.is_none() {
        report.note = Some("This token is not signed, so there is no refusal to compare with. Read each answer yourself.".into());
    } else if unclear {
        report.note = Some("Some answers look like neither the original nor a refusal. Open them to see.".into());
    }
    if let Err(e) = s.engine.store.set_view_state(&test_key(ex.id), &serde_json::to_value(&report).unwrap_or_default()) {
        tracing::warn!("could not keep the token checks: {e:#}");
    }
    Json(report).into_response()
}

#[derive(Deserialize)]
struct LastQuery {
    id: i64,
    #[serde(default)]
    token: Option<String>,
}

async fn last_test(State(s): State<AppState>, caller: MaybeCaller, Query(q): Query<LastQuery>) -> Response {
    if let Ok(Some(ex)) = s.engine.store.get_exchange(q.id)
        && hidden_from(&s, &caller, &ex.host)
    {
        return outside_agent_data();
    }
    let user = is_user(&caller);
    match s.engine.store.view_state(&test_key(q.id)) {
        Ok(Some(mut v)) if v.get("rows").is_some() && q.token.as_deref().is_none_or(|t| v.get("token").and_then(Value::as_str) == Some(t)) => {
            if !user {
                if let Some(t) = v.get("token").and_then(Value::as_str).map(masked) {
                    v["token"] = json!(t);
                }
                if let Some(rows) = v.get_mut("rows").and_then(Value::as_array_mut) {
                    for r in rows {
                        r.as_object_mut().map(|o| o.remove("token"));
                    }
                }
            }
            Json(v).into_response()
        }
        Ok(_) => Json(json!({ "rows": [] })).into_response(),
        Err(e) => internal(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_the_token_wherever_the_request_carried_it() {
        let ex = Exchange {
            id: 3,
            path: "/a".into(),
            query: "t=OLD&x=1".into(),
            req_headers: vec![("Authorization".into(), "Bearer OLD".into()), ("Accept".into(), "*/*".into())],
            req_body: b"{\"t\":\"OLD\"}".to_vec(),
            ..Default::default()
        };
        let r = swapped(&ex, "OLD", "NEW");
        assert_eq!(r.target.as_deref(), Some("/a?t=NEW&x=1"));
        assert_eq!(r.set_headers, vec![("Authorization".to_string(), "Bearer NEW".to_string())]);
        assert_eq!(r.body.as_deref(), Some("{\"t\":\"NEW\"}"));
        let plain = Exchange { path: "/b".into(), req_headers: vec![("Cookie".into(), "s=OLD".into())], ..Default::default() };
        let r = swapped(&plain, "OLD", "NEW");
        assert!(r.target.is_none() && r.body.is_none());
    }
}
