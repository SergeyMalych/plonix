//! The request smuggling check (see [`crate::smuggle`]): a plain copy of a
//! captured request, then probes whose length headers disagree, each timed.

use super::raw::Prepared;
use super::*;
use crate::smuggle::{self, Kind, Probe, Report, Timing};
use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;

impl Engine {
    /// Runs the smuggling check on a captured request. Every request goes
    /// through scope and the program's pace, and is recorded in Traffic.
    pub async fn smuggling_check(&self, exchange_id: i64, initiator: &str) -> Result<Report, SendError> {
        let ex = self.store.get_exchange(exchange_id).map_err(SendError::Other)?.ok_or_else(|| SendError::BadRequest(format!("no exchange {exchange_id}")))?;
        let default = (ex.scheme == "https" && ex.port == 443) || (ex.scheme == "http" && ex.port == 80);
        let authority = if default { ex.host.clone() } else { format!("{}:{}", ex.host, ex.port) };
        let target = if ex.query.is_empty() { ex.path.clone() } else { format!("{}?{}", ex.path, ex.query) };
        let url = format!("{}://{authority}{target}", ex.scheme);
        let headers: Headers = ex.req_headers.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("host") && !k.starts_with(':')).cloned().collect();
        // The plain copy: a POST with a small body, the length set as usual.
        let plain = self.prepare(SendRequest {
            method: "POST".into(),
            url: url.clone(),
            headers: smuggle::probe(Kind::ClTe, 0, &headers).0.into_iter().filter(|(k, _)| !k.trim().eq_ignore_ascii_case("content-length") && !k.trim().eq_ignore_ascii_case("transfer-encoding")).collect(),
            body: Some("x=1".into()),
            ..Default::default()
        })?;
        let mut requests = 0;
        let baseline = self.timed(&plain, Duration::from_millis(smuggle::MAX_WAIT_MS), initiator).await?;
        requests += 1;
        let wait = smuggle::wait_ms(baseline.ms);
        let mut probes = vec![];
        if baseline.status.is_some() {
            for (v, (name, _, _)) in smuggle::VARIANTS.iter().enumerate() {
                // CL.TE first: when the front end reads Content-Length, a TE.CL
                // probe could leave a stray byte for the next visitor, so it is
                // sent only when CL.TE was answered at once.
                for kind in [Kind::ClTe, Kind::TeCl] {
                    let (h, body) = smuggle::probe(kind, v, &plain.headers);
                    let p = Prepared { method: "POST".into(), headers: h, body, ..plain.clone_target() };
                    let first = self.timed(&p, Duration::from_millis(wait), initiator).await?;
                    requests += 1;
                    let mut again = None;
                    if first.left_waiting(&baseline) {
                        again = Some(self.timed(&p, Duration::from_millis(wait), initiator).await?);
                        requests += 1;
                    }
                    let flagged = first.left_waiting(&baseline) && again.as_ref().is_some_and(|a| a.left_waiting(&baseline));
                    let waited = first.left_waiting(&baseline);
                    probes.push(Probe { kind, variant: name.to_string(), first, again, flagged });
                    if kind == Kind::ClTe && waited {
                        break;
                    }
                }
            }
        }
        let report = Report { exchange_id, url, ran_at: now_ms(), wait_ms: wait, baseline, probes, requests };
        let _ = self.store.set_view_state(&format!("smuggling:{exchange_id}"), &serde_json::to_value(&report).unwrap_or_default());
        Ok(report)
    }

    /// Sends one request exactly as prepared, times it and records it.
    async fn timed(&self, p: &Prepared, wait: Duration, initiator: &str) -> Result<Timing, SendError> {
        if let Some(guard) = self.program() {
            guard.pace().await;
        }
        let mut ex = p.exchange(Source::Scan, initiator);
        let mut t = Timing::default();
        let started = Instant::now();
        if let Some(responder) = self.responder() {
            let ob = crate::upstream::OutboundRequest { scheme: p.scheme.clone(), host: p.host.clone(), port: p.port, method: p.method.clone(), target: p.target.clone(), headers: p.headers.clone(), body: p.body.clone().into(), extra_headers: vec![] };
            match responder(&ob) {
                Some(r) => {
                    ex.status = Some(r.status);
                    ex.resp_headers = r.headers;
                    ex.resp_body = r.body.to_vec();
                    // The demo's gateway gives up as a real one would, after the wait.
                    if r.status == 504 {
                        t.ms = wait.as_millis() as u64;
                    }
                }
                None => ex.error = Some("no answer".into()),
            }
        } else {
            let limit = self.body_limit();
            let r = async {
                let mut io = self.upstream().connect_raw(&p.scheme, &p.host, p.port).await.map_err(|e| format!("{e:#}"))?;
                io.write_all(&p.bytes()).await.map_err(|e| e.to_string())?;
                io.flush().await.map_err(|e| e.to_string())?;
                Ok::<_, String>(crate::rawhttp::read_response(&mut io, &p.method, limit, wait).await)
            }
            .await;
            match r {
                Ok(Ok(resp)) => {
                    ex.status = Some(resp.status);
                    ex.resp_headers = resp.headers;
                    ex.resp_body = resp.body;
                    ex.resp_truncated = resp.truncated;
                }
                Ok(Err(crate::rawhttp::ReadError::Timeout)) => {
                    t.timed_out = true;
                    ex.error = Some(format!("no answer in {} s", wait.as_secs()));
                }
                Ok(Err(e)) => ex.error = Some(e.to_string()),
                Err(e) => ex.error = Some(e),
            }
        }
        if t.ms == 0 {
            t.ms = started.elapsed().as_millis() as u64;
        }
        ex.duration_ms = t.ms as i64;
        t.status = ex.status;
        t.error = if t.timed_out { None } else { ex.error.clone() };
        t.exchange_id = Some(self.record(ex)?);
        Ok(t)
    }
}
