//! Hidden inputs: sends copies of one captured request with extra query
//! parameters, body fields, headers or cookies, and keeps the ones that
//! change the answer (see [`crate::hidden`]).
//!
//! Every copy is a replay through the same scope-gated path as the Bench,
//! so each is recorded in Traffic and refused outside the scope.

use super::*;

use crate::hidden::{self, Found, Noise, Place, Shape};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/hidden", get(about)).route("/api/hidden/run", post(run))
}

fn hidden_from(s: &AppState, caller: &MaybeCaller, host: &str) -> bool {
    agent_in_scope_only(s, caller) && !s.engine.rules().in_scope(host)
}

fn report_key(id: i64) -> String {
    format!("hidden:{id}")
}

fn load(s: &AppState, caller: &MaybeCaller, id: i64) -> Result<Exchange, Response> {
    match s.engine.store.get_exchange(id) {
        Ok(Some(ex)) if hidden_from(s, caller, &ex.host) => Err(outside_agent_data()),
        Ok(Some(ex)) => Ok(ex),
        Ok(None) => Err(err(StatusCode::NOT_FOUND, "not_found", "that request is no longer in the traffic")),
        Err(e) => Err(internal(e)),
    }
}

/// The names this host's traffic already uses.
fn seen_names(s: &AppState, host: &str) -> Vec<String> {
    s.engine.store.exchanges_for_host(host, 1500).map(|v| hidden::names_in(&v)).unwrap_or_default()
}

#[derive(Deserialize)]
struct IdQuery {
    id: i64,
}

/// Where names can go in one request, how many each place would try, and
/// the last run's report.
async fn about(State(s): State<AppState>, caller: MaybeCaller, Query(q): Query<IdQuery>) -> Response {
    let ex = match load(&s, &caller, q.id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let st = s.clone();
    let res = tokio::task::spawn_blocking(move || {
        let seen = seen_names(&st, &ex.host);
        let places: Vec<Value> = hidden::places_for(&ex)
            .into_iter()
            .map(|p| json!({ "place": p, "label": p.label(), "names": hidden::names(p, &ex, &seen).len() }))
            .collect();
        let last = st.engine.store.view_state(&report_key(ex.id)).ok().flatten().filter(|v| v.get("found").is_some());
        json!({ "id": ex.id, "url": ex.url(), "method": ex.method, "places": places, "last": last })
    })
    .await;
    match res {
        Ok(v) => Json(v).into_response(),
        Err(e) => internal(e.into()),
    }
}

#[derive(Deserialize)]
struct RunBody {
    id: i64,
    #[serde(default)]
    places: Vec<Place>,
    /// Send as this saved user instead of with the captured credentials.
    #[serde(default)]
    as_user: Option<String>,
    /// Extra names to try first, one per line.
    #[serde(default)]
    names: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct Tried {
    place: Option<Place>,
    names: usize,
    sent: usize,
}

#[derive(Serialize, Deserialize, Default)]
struct Report {
    id: i64,
    url: String,
    at: i64,
    as_user: String,
    tried: Vec<Tried>,
    found: Vec<Found>,
    sent: usize,
    errors: usize,
    baseline_exchange: i64,
    /// Set when the run stopped at the request cap.
    capped: bool,
    note: Option<String>,
}

/// One copy of the request with these names added at one place.
fn copy(ex: &Exchange, place: Place, pairs: &[(String, String)], as_user: &Option<String>) -> Result<crate::engine::ReplayRequest, String> {
    let c = hidden::change(ex, place, pairs)?;
    Ok(crate::engine::ReplayRequest { id: ex.id, method: None, target: c.target, set_headers: c.set_headers, remove_headers: vec![], body: c.body, as_user: as_user.clone() })
}

struct Runner<'a> {
    s: &'a AppState,
    ex: &'a Exchange,
    who: String,
    as_user: Option<String>,
    sent: usize,
    errors: usize,
}

impl Runner<'_> {
    fn left(&self) -> bool {
        self.sent < hidden::MAX_REQUESTS
    }

    async fn send(&mut self, place: Place, pairs: &[(String, String)]) -> Result<Option<Exchange>, SendError> {
        let req = copy(self.ex, place, pairs, &self.as_user).map_err(SendError::BadRequest)?;
        self.sent += 1;
        match self.s.engine.replay(req, &self.who).await {
            Ok(x) if x.error.is_none() => Ok(Some(x)),
            Ok(_) => {
                self.errors += 1;
                Ok(None)
            }
            // Scope and rules are the same for every copy: a refusal stops the run.
            Err(e @ (SendError::OutOfScope { .. } | SendError::NotAllowed(_) | SendError::BadRequest(_) | SendError::NotFound(_))) => Err(e),
            Err(_) => {
                self.errors += 1;
                Ok(None)
            }
        }
    }
}

async fn run(State(s): State<AppState>, caller: MaybeCaller, headers: HeaderMap, Json(b): Json<RunBody>) -> Response {
    if let Some(r) = user_only(&caller) {
        return r;
    }
    if let Err(e) = s.engine.check_automation("hidden input searches") {
        return send_error(e);
    }
    let ex = match load(&s, &caller, b.id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let possible = hidden::places_for(&ex);
    let places: Vec<Place> = if b.places.is_empty() { possible.clone() } else { b.places.iter().copied().filter(|p| possible.contains(p)).collect() };
    if places.is_empty() {
        return err(StatusCode::BAD_REQUEST, "bad_request", "this request's body is not form fields or JSON, so names cannot go in it");
    }
    let mut seen = {
        let (st, host) = (s.clone(), ex.host.clone());
        tokio::task::spawn_blocking(move || seen_names(&st, &host)).await.unwrap_or_default()
    };
    if let Some(extra) = &b.names {
        let mut mine: Vec<String> = extra.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        mine.extend(seen);
        seen = mine;
    }
    let as_user = b.as_user.clone().map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
    let at = crate::model::now_ms();
    let run_id = format!("{}-{at}", ex.id);
    let mut r = Runner { s: &s, ex: &ex, who: initiator(&headers), as_user: as_user.clone(), sent: 0, errors: 0 };
    let mut report = Report { id: ex.id, url: ex.url(), at, as_user: as_user.clone().unwrap_or_default(), ..Default::default() };

    // Two plain copies show how much the answer moves on its own.
    let base = match r.send(Place::Query, &[]).await {
        Ok(Some(x)) => x,
        Ok(None) => return err(StatusCode::BAD_GATEWAY, "send_failed", "the request itself did not get an answer"),
        Err(e) => return send_error(e),
    };
    report.baseline_exchange = base.id;
    let base_shape = Shape::of(&base);
    let again = match r.send(Place::Query, &[]).await {
        Ok(x) => x.map(|x| Shape::of(&x)),
        Err(e) => return send_error(e),
    };
    let mut unstable_places = vec![];
    for place in places {
        let names = hidden::names(place, &ex, &seen);
        let mut tried = Tried { place: Some(place), names: names.len(), sent: 0 };
        let before = r.sent;
        // A batch of made-up names, to learn what an ignored batch looks like here.
        let calib: Vec<(String, String)> =
            (0..place.batch()).map(|i| (format!("{}{i}", hidden::marker(&run_id, &format!("{place:?}-name"))), hidden::marker(&run_id, &format!("{place:?}-{i}")))).collect();
        let calib = match r.send(place, &calib).await {
            Ok(x) => x.map(|x| Shape::of(&x)),
            Err(e) => return send_error(e),
        };
        let others: Vec<Shape> = again.iter().chain(calib.iter()).cloned().collect();
        let noise = Noise::learn(&base_shape, &others);
        if noise.unstable {
            unstable_places.push(place.label());
        }
        for batch in names.chunks(place.batch()) {
            if !r.left() {
                report.capped = true;
                break;
            }
            let pairs: Vec<(String, String)> = batch.iter().map(|n| (n.clone(), hidden::marker(&run_id, n))).collect();
            let x = match r.send(place, &pairs).await {
                Ok(Some(x)) => x,
                Ok(None) => continue,
                Err(e) => return send_error(e),
            };
            let mut rest: Vec<(String, String)> = vec![];
            for (n, v) in &pairs {
                match hidden::reflected(&x, v) {
                    Some(at) => report.found.push(Found { place, name: n.clone(), why: format!("the value comes back in the {at}"), reflected: true, exchange_id: x.id }),
                    None => rest.push((n.clone(), v.clone())),
                }
            }
            if hidden::changed(&noise, &Shape::of(&x)).is_none() || rest.is_empty() {
                continue;
            }
            // Something in the batch changed the answer: halve until one name is left.
            let mut stack = vec![rest];
            while let Some(group) = stack.pop() {
                if !r.left() {
                    report.capped = true;
                    break;
                }
                let x = match r.send(place, &group).await {
                    Ok(Some(x)) => x,
                    Ok(None) => continue,
                    Err(e) => return send_error(e),
                };
                let Some(why) = hidden::changed(&noise, &Shape::of(&x)) else { continue };
                if group.len() > 1 {
                    let (a, b) = group.split_at(group.len() / 2);
                    stack.push(b.to_vec());
                    stack.push(a.to_vec());
                    continue;
                }
                // One name left: once more on its own, so noise is not reported.
                let sure = match r.send(place, &group).await {
                    Ok(Some(y)) => hidden::changed(&noise, &Shape::of(&y)).is_some(),
                    Ok(None) => false,
                    Err(e) => return send_error(e),
                };
                if sure {
                    report.found.push(Found { place, name: group[0].0.clone(), why, reflected: false, exchange_id: x.id });
                }
            }
        }
        tried.sent = r.sent - before;
        report.tried.push(tried);
    }
    report.sent = r.sent;
    report.errors = r.errors;
    if !unstable_places.is_empty() {
        report.note = Some(format!(
            "The answer changed on its own between plain copies, so for {} only values that came back are reported. Pick a request whose answer stays the same.",
            unstable_places.join(", ")
        ));
    } else if report.capped {
        report.note = Some(format!("Stopped after {} requests. Run it again on fewer places to try the rest.", hidden::MAX_REQUESTS));
    }
    if let Err(e) = s.engine.store.set_view_state(&report_key(ex.id), &serde_json::to_value(&report).unwrap_or_default()) {
        tracing::warn!("could not keep the hidden inputs report: {e:#}");
    }
    Json(report).into_response()
}
