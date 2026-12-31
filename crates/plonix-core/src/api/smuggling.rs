//! The request smuggling check: timing probes on one captured request.

use super::*;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/smuggling", get(last_check)).route("/api/smuggling/run", post(run_check))
}

#[derive(Deserialize)]
struct IdQuery {
    id: i64,
}

fn key(id: i64) -> String {
    format!("smuggling:{id}")
}

/// Sends the probes. User only: they hold servers waiting on purpose.
async fn run_check(State(s): State<AppState>, caller: MaybeCaller, headers: HeaderMap, Json(q): Json<IdQuery>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    crate::usage::record("scan_run");
    match s.engine.smuggling_check(q.id, &initiator(&headers)).await {
        Ok(report) => Json(report).into_response(),
        Err(e) => send_error(e),
    }
}

/// The last check of a request, if it had one.
async fn last_check(State(s): State<AppState>, caller: MaybeCaller, Query(q): Query<IdQuery>) -> Response {
    if let Ok(Some(ex)) = s.engine.store.get_exchange(q.id)
        && agent_in_scope_only(&s, &caller)
        && !s.engine.rules().in_scope(&ex.host)
    {
        return outside_agent_data();
    }
    match s.engine.store.view_state(&key(q.id)) {
        Ok(Some(v)) => Json(json!({ "report": v })).into_response(),
        Ok(None) => Json(json!({ "report": null })).into_response(),
        Err(e) => internal(e),
    }
}
