//! Bench: send, replay and payload runs, saved users and the access check.

use super::*;
use crate::engine::{ReplayRequest, SendRequest};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/send", post(send))
        .route("/api/send/together", post(send_together))
        .route("/api/replay", post(replay))
        .route("/api/run", post(run))
        .route("/api/run/lists", get(run_lists).post(save_list))
        .route("/api/run/lists/ask", post(ask_for_list))
        .route("/api/run/lists/restore", post(restore_lists))
        .route("/api/run/lists/ask/{run}", get(ask_for_list_poll))
        .route("/api/run/lists/{id}", get(list_values).put(change_list).delete(delete_list))
        .route("/api/users", get(saved_users).put(set_saved_users))
        .route("/api/users/acting", put(set_acting_user))
        .route("/api/users/found", get(found_users))
        .route("/api/users/found/apply", post(apply_found_user))
        .route("/api/users/standing", get(user_standing))
        .route("/api/users/whose", post(whose_values))
        .route("/api/users/summary", get(users_summary))
        .route("/api/access-check", post(access_check))
        .route("/api/access-check/last", get(last_access_check))
}

fn send_result(s: &AppState, r: Result<Exchange, SendError>) -> Response {
    match r {
        Ok(ex) => {
            let in_scope = s.engine.rules().in_scope(&ex.host);
            Json(view(ex, in_scope)).into_response()
        }
        Err(e) => send_error(e),
    }
}

async fn send(State(s): State<AppState>, caller: MaybeCaller, headers: HeaderMap, Json(req): Json<SendRequest>) -> Response {
    let agent = caller.is_some_and(|c| c.0 == Caller::Agent);
    // An agent in Yolo mode sends as itself: a saved user's cookies and
    // tokens would come back to it in the request it sent.
    if agent && req.as_user.as_deref().is_some_and(|u| !u.is_empty()) {
        return err(StatusCode::FORBIDDEN, "agent_not_allowed", "agents cannot send as a saved user: their credentials stay with the user");
    }
    // Claude's background look at new traffic only reads, even in Yolo mode.
    if agent && initiator(&headers).starts_with(crate::mcp::WATCH_CLIENT) {
        return err(StatusCode::FORBIDDEN, "agent_not_allowed", "the background watcher only reads; ask Claude in a conversation to send requests");
    }
    // Making a list only reads too.
    if agent && initiator(&headers).starts_with(crate::mcp::LISTS_CLIENT) {
        return err(StatusCode::FORBIDDEN, "agent_not_allowed", "making a list only reads; ask Claude in a conversation to send requests");
    }
    let mut req = req;
    if live_encodings(&s) {
        if let Err(m) = crate::encodings::apply_request(&mut req.url, &mut req.headers, &mut req.body) {
            return err(StatusCode::BAD_REQUEST, "bad_request", &m);
        }
    }
    crate::usage::record("bench_send");
    let r = s.engine.send(req, &initiator(&headers)).await;
    send_result(&s, r)
}

#[derive(Deserialize)]
struct TogetherBody {
    request: SendRequest,
    /// How many copies leave together.
    count: usize,
}

/// Sends copies of one request so they arrive at the same moment, and
/// answers with each one's result in the order they were written.
async fn send_together(State(s): State<AppState>, caller: MaybeCaller, headers: HeaderMap, Json(b): Json<TogetherBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    let mut req = b.request;
    if live_encodings(&s) {
        if let Err(m) = crate::encodings::apply_request(&mut req.url, &mut req.headers, &mut req.body) {
            return err(StatusCode::BAD_REQUEST, "bad_request", &m);
        }
    }
    crate::usage::record("bench_send");
    let reqs = vec![req; b.count.min(crate::engine::MAX_TOGETHER + 1)];
    match s.engine.send_together(reqs, &initiator(&headers)).await {
        Ok(list) => {
            let rules = s.engine.rules();
            let items: Vec<Value> = list
                .into_iter()
                .map(|ex| {
                    let ins = rules.in_scope(&ex.host);
                    json!({ "id": ex.id, "status": ex.status, "len": ex.resp_body.len(), "ms": ex.duration_ms, "error": ex.error, "in_scope": ins })
                })
                .collect();
            Json(json!({ "items": items })).into_response()
        }
        Err(e) => send_error(e),
    }
}

/// Whether the Live encodings tool is installed, so «name:…» marks are encoded on send.
fn live_encodings(s: &AppState) -> bool {
    crate::tool::ToolLibrary::new(&s.home).enabled_features().contains(crate::encodings::FEATURE)
}

async fn replay(State(s): State<AppState>, headers: HeaderMap, Json(req): Json<ReplayRequest>) -> Response {
    crate::usage::record("bench_send");
    let r = s.engine.replay(req, &initiator(&headers)).await;
    send_result(&s, r)
}

/// Runs payloads through the marked positions of a request. User-only: this
/// route is in no agent mode's capabilities, so agents cannot start a run.
async fn run(State(s): State<AppState>, headers: HeaderMap, Json(mut req): Json<crate::runs::RunRequest>) -> Response {
    req.encode = live_encodings(&s);
    crate::usage::record("bench_run");
    match s.engine.run(req, &initiator(&headers)).await {
        Ok(report) => Json(report).into_response(),
        Err(e) => send_error(e),
    }
}

/// The payload lists available for a run: the built-in ones plus any installed
/// from the Market.
async fn run_lists(State(s): State<AppState>) -> Response {
    let engine = s.engine.clone();
    match tokio::task::spawn_blocking(move || engine.lists()).await {
        Ok(set) => {
            // Each list carries a small sample of its values so the Bench can
            // preview what a list holds without fetching all of it.
            let lists: Vec<_> = set
                .catalog()
                .into_iter()
                .map(|l| {
                    let sample: Vec<&String> = set.values.get(&l.id).map(|v| v.iter().take(6).collect()).unwrap_or_default();
                    json!({ "id": l.id, "title": l.title, "description": l.description, "count": l.count, "pack": l.pack, "builtin": l.builtin, "mine": l.mine, "sample": sample })
                })
                .collect();
            let hidden: Vec<_> = set.hidden.iter().map(|l| json!({ "id": l.id, "title": l.title, "count": l.count, "pack": l.pack, "builtin": l.builtin })).collect();
            Json(json!({ "lists": lists, "packs": set.packs, "problems": set.problems, "hidden": hidden })).into_response()
        }
        Err(e) => internal(e.into()),
    }
}

// ---- your own lists ----------------------------------------------------------
// User-only: none of these routes is in any agent mode's capabilities.

fn my_lists(s: &AppState) -> crate::mylists::MyLists {
    crate::mylists::MyLists::new(&s.home)
}

/// Saves a list the person uploaded, typed or made with Claude, so every
/// project's Bench can use it.
async fn save_list(State(s): State<AppState>, Json(new): Json<crate::mylists::NewList>) -> Response {
    let lists = my_lists(&s);
    match tokio::task::spawn_blocking(move || lists.create(new)).await {
        Ok(Ok(id)) => {
            s.engine.lists_changed();
            let count = s.engine.lists().lists.get(&id).map_or(0, |l| l.count);
            Json(json!({ "id": id, "count": count })).into_response()
        }
        Ok(Err(e)) => err(StatusCode::BAD_REQUEST, "bad_request", &e.to_string()),
        Err(e) => internal(e.into()),
    }
}

/// Every value of one list, for editing or downloading it.
async fn list_values(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let set = s.engine.lists();
    match (set.lists.get(&id), set.values.get(&id)) {
        (Some(l), Some(v)) => Json(json!({ "id": l.id, "title": l.title, "mine": l.mine, "pack": l.pack, "values": v })).into_response(),
        _ => err(StatusCode::NOT_FOUND, "not_found", "no such list"),
    }
}

/// Renames a saved list or replaces its values.
async fn change_list(State(s): State<AppState>, Path(id): Path<String>, Json(change): Json<crate::mylists::ListChange>) -> Response {
    let lists = my_lists(&s);
    match tokio::task::spawn_blocking(move || lists.update(&id, change)).await {
        Ok(Ok(Some(l))) => {
            s.engine.lists_changed();
            Json(json!({ "title": l.title, "count": l.values.len() })).into_response()
        }
        Ok(Ok(None)) => err(StatusCode::NOT_FOUND, "not_found", "no such list"),
        Ok(Err(e)) => err(StatusCode::BAD_REQUEST, "bad_request", &e.to_string()),
        Err(e) => internal(e.into()),
    }
}

/// Deletes one of your lists. A built-in or Market list is removed from the
/// picker instead, and can be restored.
async fn delete_list(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let lists = my_lists(&s);
    if !id.starts_with(crate::mylists::ID_PREFIX) {
        if !s.engine.lists().lists.contains_key(&id) {
            return err(StatusCode::NOT_FOUND, "not_found", "no such list");
        }
        return match tokio::task::spawn_blocking(move || lists.hide(&id)).await {
            Ok(Ok(())) => {
                s.engine.lists_changed();
                Json(json!({ "ok": true, "restorable": true })).into_response()
            }
            Ok(Err(e)) => internal(e),
            Err(e) => internal(e.into()),
        };
    }
    match tokio::task::spawn_blocking(move || lists.remove(&id)).await {
        Ok(Ok(true)) => {
            s.engine.lists_changed();
            Json(json!({ "ok": true })).into_response()
        }
        Ok(Ok(false)) => err(StatusCode::NOT_FOUND, "not_found", "no such list"),
        Ok(Err(e)) => err(StatusCode::BAD_REQUEST, "bad_request", &e.to_string()),
        Err(e) => internal(e.into()),
    }
}

#[derive(serde::Deserialize, Default)]
struct RestoreBody {
    /// One list to bring back; all of them when left out.
    #[serde(default)]
    id: Option<String>,
}

/// Brings back built-in or Market lists that were removed.
async fn restore_lists(State(s): State<AppState>, body: Option<Json<RestoreBody>>) -> Response {
    let lists = my_lists(&s);
    let id = body.and_then(|b| b.0.id);
    match tokio::task::spawn_blocking(move || lists.restore(id.as_deref())).await {
        Ok(Ok(n)) => {
            s.engine.lists_changed();
            Json(json!({ "restored": n })).into_response()
        }
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e.into()),
    }
}

/// Asks Claude Code for a list, the way Ask Claude runs: on this machine,
/// with read-only access to the project. Returns a run id to poll.
async fn ask_for_list(State(s): State<AppState>, Json(ask): Json<crate::mylists::ListAsk>) -> Response {
    if !s.agent_settings.get().enabled {
        return err(StatusCode::FORBIDDEN, "agents_disabled", "agent access is turned off in Settings › AI agents");
    }
    let prompt = match crate::mylists::ask_prompt(&ask) {
        Ok(p) => p,
        Err(e) => return err(StatusCode::BAD_REQUEST, "bad_request", &e.to_string()),
    };
    match s.conversations.start_as(&s.home, prompt, None, crate::mcp::LISTS_CLIENT) {
        Ok(id) => {
            tokio::spawn(super::agents::count_when_done(s.clone(), id.clone()));
            Json(json!({ "id": id })).into_response()
        }
        Err(crate::assistant::StartError::NoCli) => err(
            StatusCode::NOT_IMPLEMENTED,
            "no_cli",
            "Claude Code is not installed on this machine. Install it from claude.com/claude-code, then try again.",
        ),
    }
}

#[derive(serde::Deserialize)]
struct AskPollQuery {
    #[serde(default)]
    count: Option<usize>,
}

/// How a list from Claude is coming along; once Claude is done, the values
/// it wrote.
async fn ask_for_list_poll(State(s): State<AppState>, Path(run): Path<String>, Query(q): Query<AskPollQuery>) -> Response {
    let Some(snap) = s.conversations.poll(&run, usize::MAX) else { return err(StatusCode::NOT_FOUND, "not_found", "no such run") };
    let mut out = json!({ "status": snap.status, "progress": snap.progress });
    if let Some(Some(done)) = s.conversations.outcome(&run) {
        if done.ok {
            let max = q.count.unwrap_or(crate::mylists::MAX_ASK_COUNT).clamp(1, crate::mylists::MAX_ASK_COUNT) * 2;
            out["values"] = json!(crate::mylists::values_from_answer(&done.answer, max.min(crate::listpack::MAX_VALUES_PER_LIST)));
            out["answer"] = json!(done.answer);
        } else {
            out["error"] = json!(if done.error.is_empty() { "Claude Code stopped before it finished." } else { done.error.as_str() });
        }
    }
    Json(out).into_response()
}

#[derive(serde::Deserialize)]
struct SavedUsersBody {
    users: Vec<crate::users::SavedUser>,
}

/// The saved users for this project. User-only: these carry credentials, and
/// agents are refused here as they are for everything that is not read-only.
async fn saved_users(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    let acting = s.engine.store.acting_user().ok().flatten().map(|u| u.id);
    match s.engine.store.saved_users() {
        Ok(users) => Json(json!({ "users": users, "acting": acting })).into_response(),
        Err(e) => internal(e),
    }
}

#[derive(serde::Deserialize)]
struct ActingBody {
    id: Option<String>,
}

/// Picks the saved user the person acts as (or none: the browser's own
/// session). User-only. Changing it sends nothing by itself.
async fn set_acting_user(State(s): State<AppState>, caller: MaybeCaller, Json(body): Json<ActingBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    let id = body.id.filter(|i| !i.is_empty());
    if let Some(id) = &id {
        match s.engine.store.saved_users() {
            Ok(users) if users.iter().any(|u| &u.id == id) => {}
            Ok(_) => return err(StatusCode::BAD_REQUEST, "bad_request", &format!("there is no saved user '{}'", crate::detect::clean(id, 40))),
            Err(e) => return internal(e),
        }
    }
    match s.engine.store.set_acting_user(id.as_deref()) {
        Ok(()) => Json(json!({ "acting": id })).into_response(),
        Err(e) => internal(e),
    }
}

async fn set_saved_users(State(s): State<AppState>, caller: MaybeCaller, Json(body): Json<SavedUsersBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    let clean = match crate::users::check(&body.users) {
        Ok(u) => u,
        Err(e) => return err(StatusCode::BAD_REQUEST, "bad_request", &e),
    };
    match s.engine.store.set_saved_users(&clean) {
        Ok(()) => Json(json!({ "users": clean })).into_response(),
        Err(e) => internal(e),
    }
}

/// The sessions captured traffic carries, with the saved user each belongs
/// to. User-only: they are credentials.
pub(super) fn found_sessions(s: &AppState) -> anyhow::Result<(Vec<crate::gather::FoundSession>, Vec<crate::users::SavedUser>)> {
    // Reading the capture is the slow part, and the Lens asks on every request
    // it opens: the answer is kept until traffic, users or scope change, or
    // for half a minute (tokens expire with time).
    static CACHE: std::sync::Mutex<Option<(String, std::time::Instant, Vec<crate::gather::FoundSession>)>> = std::sync::Mutex::new(None);
    let users = s.engine.store.saved_users()?;
    let rules = s.engine.rules();
    let key = format!(
        "{:p}|{}|{}|{}|{}",
        Arc::as_ptr(&s.engine),
        s.engine.store.max_id()?,
        s.engine.store.count()?,
        serde_json::to_string(&users)?,
        serde_json::to_string(&rules)?
    );
    if let Some((k, at, found)) = CACHE.lock().unwrap().as_ref()
        && *k == key
        && at.elapsed() < std::time::Duration::from_secs(30)
    {
        return Ok((found.clone(), users));
    }
    let exchanges = s.engine.store.recent_exchanges(crate::gather::MAX_EXCHANGES)?;
    let found = crate::gather::sessions(&exchanges, &rules, &users, crate::users::now_secs());
    *CACHE.lock().unwrap() = Some((key, std::time::Instant::now(), found.clone()));
    Ok((found, users))
}

#[derive(serde::Deserialize)]
struct FoundQuery {
    /// Only the session this request carried.
    exchange: Option<i64>,
}

async fn found_users(State(s): State<AppState>, caller: MaybeCaller, Query(q): Query<FoundQuery>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    let st = s.clone();
    match tokio::task::spawn_blocking(move || found_sessions(&st)).await {
        Ok(Ok((found, _))) => {
            let found: Vec<_> = found.into_iter().filter(|f| q.exchange.is_none_or(|id| f.exchanges.contains(&id))).collect();
            Json(json!({ "sessions": found })).into_response()
        }
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e.into()),
    }
}

/// Whether each saved user's session still works, and what it may do, read
/// from its credentials and the traffic. User-only, and it sends nothing.
async fn user_standing(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    let st = s.clone();
    let work = move || -> anyhow::Result<Vec<crate::userstate::Standing>> {
        let users = st.engine.store.saved_users()?;
        let exchanges = st.engine.store.recent_exchanges(crate::gather::MAX_EXCHANGES)?;
        Ok(crate::userstate::standings(&exchanges, &st.engine.rules(), &users, crate::users::now_secs()))
    };
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(list)) => Json(json!({ "users": list })).into_response(),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e.into()),
    }
}

#[derive(serde::Deserialize)]
struct WhoseBody {
    values: Vec<String>,
}

/// Most values asked about at once.
const MAX_WHOSE: usize = 64;

/// Who each token belongs to, so the Bench can show a request as "JWT of
/// Maya". Answers with names only, never values. User-only.
async fn whose_values(State(s): State<AppState>, caller: MaybeCaller, Json(body): Json<WhoseBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    let values: Vec<String> = body.values.into_iter().take(MAX_WHOSE).map(|v| v.chars().take(8192).collect()).collect();
    let st = s.clone();
    match tokio::task::spawn_blocking(move || found_sessions(&st).map(|(found, users)| crate::gather::owners(&values, &users, &found))).await {
        Ok(Ok(owners)) => Json(json!({ "owners": owners })).into_response(),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e.into()),
    }
}

#[derive(serde::Deserialize)]
struct ApplyFoundBody {
    key: String,
    /// The saved user to add the session to. None makes a new user.
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

/// Keeps a session found in traffic with a saved user, or as a new one.
/// User-only, and it sends nothing.
async fn apply_found_user(State(s): State<AppState>, caller: MaybeCaller, Json(body): Json<ApplyFoundBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    let st = s.clone();
    let work = move || -> anyhow::Result<Result<serde_json::Value, String>> {
        let (found, _) = found_sessions(&st)?;
        let Some(f) = found.into_iter().find(|f| f.key == body.key) else {
            return Ok(Err("that session is no longer in the traffic".into()));
        };
        st.engine.store.update_saved_users(|users| {
            let now = crate::users::now_secs();
            let (at, added) = match body.user.as_deref().filter(|u| !u.is_empty()) {
                Some(id) => {
                    let Some(at) = users.iter().position(|u| u.id == id) else {
                        return Ok(Err(format!("there is no saved user '{}'", crate::detect::clean(id, 40))));
                    };
                    (at, crate::gather::apply(&mut users[at], &f, now))
                }
                None => {
                    if users.len() >= crate::users::MAX_USERS {
                        return Ok(Err(format!("at most {} saved users", crate::users::MAX_USERS)));
                    }
                    let name = body.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| crate::gather::user_name(&f, users));
                    let note = if f.label.is_empty() { "Found in captured traffic.".to_string() } else { format!("Found in captured traffic: {}.", f.label.chars().take(150).collect::<String>()) };
                    let mut u = crate::users::SavedUser { id: String::new(), name, note, headers: vec![], scoped: vec![], cookies: vec![], keep_fresh: true };
                    let added = crate::gather::apply(&mut u, &f, now);
                    users.push(u);
                    (users.len() - 1, added)
                }
            };
            match crate::users::check(users) {
                Ok(clean) => *users = clean,
                Err(e) => return Ok(Err(e)),
            }
            Ok(Ok(json!({ "user": users[at].id, "added": added, "users": users.clone() })))
        })
    };
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(Ok(v))) => Json(v).into_response(),
        Ok(Ok(Err(e))) => err(StatusCode::BAD_REQUEST, "bad_request", &e),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e.into()),
    }
}

#[derive(serde::Deserialize)]
struct AccessCheckBody {
    #[serde(default)]
    targets: Vec<i64>,
    /// A whole branch of an application: every endpoint on this host whose
    /// path starts with `prefix` is checked, one captured request each.
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    prefix: Option<String>,
    /// Which saved users to replay as. Empty means all of them.
    #[serde(default)]
    user_ids: Vec<String>,
    #[serde(default = "default_true")]
    include_anon: bool,
    #[serde(default)]
    delay_ms: Option<u64>,
    /// For a branch: also replay requests that change data (POST, PUT,
    /// PATCH, DELETE…). Off unless the person ticks it.
    #[serde(default)]
    include_unsafe: bool,
}

fn default_true() -> bool {
    true
}

/// Replays the chosen requests as each saved user and once signed out.
/// User-only, and every replay is scope-gated in the engine.
async fn access_check(State(s): State<AppState>, caller: MaybeCaller, headers: HeaderMap, Json(body): Json<AccessCheckBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    crate::usage::record("access_check");
    // Resolve a host+prefix branch to one representative request per endpoint.
    let mut targets = body.targets;
    let mut skipped = Vec::new();
    if targets.is_empty()
        && let Some(host) = body.host.as_deref()
    {
        let prefix = body.prefix.as_deref().unwrap_or("/");
        match s.engine.store.endpoints(host) {
            Ok(eps) => {
                for e in eps.into_iter().filter(|e| e.path.starts_with(prefix)) {
                    if body.include_unsafe || crate::authcheck::reads_only(&e.method) {
                        targets.push(e.sample_id);
                    } else {
                        skipped.push(format!("{} {}", e.method, e.path));
                    }
                }
            }
            Err(e) => return internal(e),
        }
        if targets.is_empty() && !skipped.is_empty() {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_request",
                &format!("every request on this branch changes data ({}); tick \"Also requests that change data\" to replay them", skipped.join(", ")),
            );
        }
    }
    let all = match s.engine.store.saved_users() {
        Ok(u) => u,
        Err(e) => return internal(e),
    };
    let users = if body.user_ids.is_empty() { all } else { all.into_iter().filter(|u| body.user_ids.contains(&u.id)).collect() };
    let req = crate::authcheck::AuthCheckRequest { targets, users, include_anon: body.include_anon, delay_ms: body.delay_ms };
    match s.engine.access_check(req, &initiator(&headers)).await {
        Ok(mut report) => {
            report.skipped = skipped;
            if let Ok(mut last) = s.last_access.lock() {
                *last = Some(report.clone());
            }
            Json(report).into_response()
        }
        Err(e) => send_error(e),
    }
}

/// The saved users without their secrets: names, notes and which headers and
/// cookies each one carries, never the values. Agents may read it.
async fn users_summary(State(s): State<AppState>) -> Response {
    let acting = s.engine.store.acting_user().ok().flatten().map(|u| u.id);
    match s.engine.store.saved_users() {
        Ok(users) => Json(json!({ "users": crate::users::summaries(&users), "acting": acting })).into_response(),
        Err(e) => internal(e),
    }
}

/// The last Access check the user ran in this engine, if any. An agent kept
/// to in-scope traffic sees only the rows for in-scope hosts.
async fn last_access_check(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    let Some(mut report) = s.last_access.lock().ok().and_then(|l| l.clone()) else {
        return Json(json!({ "report": null, "note": "no Access check has been run since Plonix started" })).into_response();
    };
    if agent_in_scope_only(&s, &caller) {
        let rules = s.engine.rules();
        report.rows.retain(|r| rules.in_scope(&r.host));
        report.skipped.clear();
    }
    Json(json!({ "report": report })).into_response()
}
