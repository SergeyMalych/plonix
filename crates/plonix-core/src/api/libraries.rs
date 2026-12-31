//! Libraries: the JavaScript libraries in captured scripts and the known
//! issues of their versions (see [`crate::libraries`]). Passive: nothing is
//! sent.

use super::*;

use crate::libraries::{self, Found};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/libraries", get(list))
}

/// How many of the newest scripts are read.
const MAX_SCRIPTS: usize = 3000;

/// What each script was found to hold, kept per engine so a script is read
/// once.
fn found_in(s: &AppState, id: i64) -> Vec<Found> {
    type Cache = std::collections::HashMap<i64, Vec<Found>>;
    static CACHE: std::sync::Mutex<Option<(usize, Cache)>> = std::sync::Mutex::new(None);
    let me = Arc::as_ptr(&s.engine) as usize;
    {
        let g = CACHE.lock().unwrap();
        if let Some((who, c)) = g.as_ref()
            && *who == me
            && let Some(v) = c.get(&id)
        {
            return v.clone();
        }
    }
    let found = s.engine.store.get_exchange(id).ok().flatten().map(|ex| libraries::scan(&ex)).unwrap_or_default();
    let mut g = CACHE.lock().unwrap();
    if g.as_ref().is_none_or(|(who, _)| *who != me) {
        *g = Some((me, Cache::new()));
    }
    if let Some((_, c)) = g.as_mut() {
        c.insert(id, found.clone());
    }
    found
}

/// Every library and version seen, worst first, with the scripts it was in.
async fn list(State(s): State<AppState>, caller: MaybeCaller) -> Response {
    let st = s.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let rules = st.engine.rules();
        let only_scope = agent_in_scope_only(&st, &caller);
        let mut rows: Vec<Value> = vec![];
        let mut scripts = 0;
        for (id, host, path) in st.engine.store.script_responses(MAX_SCRIPTS)? {
            let in_scope = rules.in_scope(&host);
            if only_scope && !in_scope {
                continue;
            }
            scripts += 1;
            for f in found_in(&st, id) {
                let at = json!({ "id": id, "host": host, "path": path, "in_scope": in_scope });
                match rows.iter_mut().find(|r| r["name"] == f.name.as_str() && r["version"] == f.version.as_str()) {
                    Some(r) => {
                        r["count"] = json!(r["count"].as_u64().unwrap_or(1) + 1);
                        r["in_scope"] = json!(r["in_scope"].as_bool().unwrap_or(false) || in_scope);
                        if let Some(list) = r["scripts"].as_array_mut()
                            && list.len() < 12
                        {
                            list.push(at);
                        }
                    }
                    None => rows.push(json!({
                        "name": f.name,
                        "version": f.version,
                        "how": f.how,
                        "worst": libraries::worst(&f.issues),
                        "issues": f.issues,
                        "count": 1,
                        "in_scope": in_scope,
                        "scripts": [at],
                    })),
                }
            }
        }
        let rank = |r: &Value| match r["worst"].as_str() {
            Some("high") => 3,
            Some("medium") => 2,
            Some("low") => 1,
            _ => 0,
        };
        rows.sort_by(|a, b| {
            (b["in_scope"].as_bool(), rank(b), b["issues"].as_array().map_or(0, Vec::len))
                .cmp(&(a["in_scope"].as_bool(), rank(a), a["issues"].as_array().map_or(0, Vec::len)))
                .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
        });
        Ok(json!({ "known": libraries::known(), "scripts": scripts, "libraries": rows }))
    })
    .await;
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e.into()),
    }
}
