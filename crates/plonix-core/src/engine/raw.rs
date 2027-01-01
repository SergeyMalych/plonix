//! Sends written by hand (see [`crate::rawhttp`]): requests that leave at the
//! same moment, to see how an app copes with them arriving together.

use super::*;
use std::time::Instant;

use base64::Engine as _;
use tokio::io::AsyncWriteExt;

/// The most requests one Send together sends.
pub const MAX_TOGETHER: usize = 30;

/// One request ready to go: where, and the exact bytes.
pub(crate) struct Prepared {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub method: String,
    pub target: String,
    pub headers: Headers,
    pub body: Vec<u8>,
    pub user: Option<crate::users::SavedUser>,
}

impl Prepared {
    pub fn authority(&self) -> String {
        let default = (self.scheme == "https" && self.port == 443) || (self.scheme == "http" && self.port == 80);
        if default { self.host.clone() } else { format!("{}:{}", self.host, self.port) }
    }

    /// The same place to send to, with nothing to send yet.
    pub fn clone_target(&self) -> Prepared {
        Prepared { scheme: self.scheme.clone(), host: self.host.clone(), port: self.port, method: String::new(), target: self.target.clone(), headers: vec![], body: vec![], user: None }
    }

    pub fn bytes(&self) -> Vec<u8> {
        crate::rawhttp::request_bytes(&self.method, &self.target, &self.authority(), &self.headers, &self.body)
    }

    /// The exchange to record for it, before the answer.
    pub fn exchange(&self, source: Source, initiator: &str) -> Exchange {
        let (path, query) = match self.target.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (self.target.clone(), String::new()),
        };
        Exchange {
            ts: now_ms(),
            scheme: self.scheme.clone(),
            host: self.host.clone(),
            port: self.port,
            method: self.method.clone(),
            path,
            query,
            req_headers: self.headers.clone(),
            req_body: self.body.clone(),
            source: Some(source),
            initiator: Some(initiator.to_string()),
            http_version: "HTTP/1.1".into(),
            ..Default::default()
        }
    }
}

impl Engine {
    /// Checks scope and the program's rules for a request, and fills in the
    /// saved user's credentials, without sending it.
    pub(crate) fn prepare(&self, mut req: SendRequest) -> Result<Prepared, SendError> {
        let url = req.url.trim();
        let (scheme, rest) = url.split_once("://").ok_or_else(|| SendError::BadRequest(format!("absolute URL required, got '{url}'")))?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(SendError::BadRequest(format!("unsupported scheme '{scheme}'")));
        }
        let (authority, target) = match rest.find(['/', '?']) {
            Some(i) if rest[i..].starts_with('/') => (&rest[..i], rest[i..].to_string()),
            Some(i) => (&rest[..i], format!("/{}", &rest[i..])),
            None => (rest, "/".to_string()),
        };
        let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
        let host = scope::normalize_host(authority);
        let port = authority
            .rsplit_once(':')
            .filter(|(h, _)| !h.contains(':') || h.ends_with(']'))
            .and_then(|(_, p)| p.parse().ok())
            .unwrap_or(if scheme == "https" { 443 } else { 80 });
        let decision = self.rules().decide(&host);
        if decision != Decision::Accepted {
            return Err(SendError::OutOfScope { host, decision: decision.as_str() });
        }
        let user = match req.as_user.take().filter(|u| !u.is_empty()) {
            Some(uid) => {
                let users = self.store.saved_users().map_err(SendError::Other)?;
                let Some(user) = users.into_iter().find(|u| u.id == uid) else {
                    return Err(SendError::BadRequest(format!("there is no saved user '{uid}'")));
                };
                req.headers.retain(|(k, _)| !crate::users::is_auth_header(k));
                let path = target.split('?').next().unwrap_or("/");
                req.headers.extend(user.request_headers(&host, path, crate::users::now_secs()));
                Some(user)
            }
            None => None,
        };
        if let Some(guard) = self.program() {
            guard.add_headers(&mut req.headers);
        }
        let body = match (&req.body_base64, &req.body) {
            (Some(b64), _) => base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| SendError::BadRequest(format!("body_base64: {e}")))?,
            (None, Some(s)) => s.clone().into_bytes(),
            (None, None) => vec![],
        };
        // Hop-by-hop headers belong to one connection; each copy has its own.
        req.headers.retain(|(k, _)| !k.eq_ignore_ascii_case("connection") && !k.eq_ignore_ascii_case("keep-alive"));
        Ok(Prepared { scheme, host, port, method: req.method.to_ascii_uppercase(), target, headers: req.headers, body, user })
    }

    /// Sends requests so they arrive at the same moment: each gets its own
    /// connection, everything but its last byte goes first, then the last
    /// bytes leave together. Every request is scope-checked and recorded.
    pub async fn send_together(&self, reqs: Vec<SendRequest>, initiator: &str) -> Result<Vec<Exchange>, SendError> {
        if reqs.len() < 2 || reqs.len() > MAX_TOGETHER {
            return Err(SendError::BadRequest(format!("send together takes 2 to {MAX_TOGETHER} requests")));
        }
        if self.program().is_some_and(|g| g.paced()) {
            return Err(SendError::NotAllowed("this project's program limits the request rate, so requests cannot leave together".into()));
        }
        let prepared: Vec<Prepared> = reqs.into_iter().map(|r| self.prepare(r)).collect::<Result<_, _>>()?;
        let limit = self.body_limit();

        // The demo has no network: its responder answers each copy in turn.
        if let Some(responder) = self.responder() {
            let mut out = vec![];
            for p in &prepared {
                let mut ex = p.exchange(Source::Replay, initiator);
                let ob = crate::upstream::OutboundRequest { scheme: p.scheme.clone(), host: p.host.clone(), port: p.port, method: p.method.clone(), target: p.target.clone(), headers: p.headers.clone(), body: p.body.clone().into(), extra_headers: vec![] };
                match responder(&ob) {
                    Some(r) => {
                        ex.status = Some(r.status);
                        ex.resp_headers = r.headers;
                        ex.resp_body = r.body.to_vec();
                    }
                    None => ex.error = Some("no answer".into()),
                }
                out.push(ex);
            }
            return self.record_sent(out, &prepared);
        }

        let up = self.upstream();
        let timeout = up.total_timeout();
        // Open every connection and send all but the last byte.
        let opened = futures_join(prepared.iter().map(|p| {
            let up = up.clone();
            let bytes = p.bytes();
            let (scheme, host, port) = (p.scheme.clone(), p.host.clone(), p.port);
            async move {
                let mut io = up.connect_raw(&scheme, &host, port).await.map_err(|e| format!("{e:#}"))?;
                let (head, last) = bytes.split_at(bytes.len() - 1);
                io.write_all(head).await.map_err(|e| e.to_string())?;
                io.flush().await.map_err(|e| e.to_string())?;
                Ok::<_, String>((io, last[0]))
            }
        }))
        .await;
        // A moment for the first parts to reach the server.
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        let started = Instant::now();
        let results = futures_join(opened.into_iter().zip(prepared.iter()).map(|(o, p)| {
            let method = p.method.clone();
            async move {
                let (mut io, last) = o?;
                io.write_all(&[last]).await.map_err(|e| e.to_string())?;
                io.flush().await.map_err(|e| e.to_string())?;
                let sent = started.elapsed();
                let r = crate::rawhttp::read_response(&mut io, &method, limit, timeout).await.map_err(|e| e.to_string())?;
                Ok::<_, String>((r, sent, started.elapsed()))
            }
        }))
        .await;
        let mut out = vec![];
        for (p, r) in prepared.iter().zip(results) {
            let mut ex = p.exchange(Source::Replay, initiator);
            match r {
                Ok((resp, _, took)) => {
                    ex.status = Some(resp.status);
                    ex.resp_headers = resp.headers;
                    ex.resp_body = crate::codec::decode_whole(&ex.resp_headers, &resp.body, limit).map_or(resp.body, |b| {
                        ex.resp_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-encoding"));
                        b
                    });
                    ex.resp_truncated = resp.truncated;
                    ex.duration_ms = took.as_millis() as i64;
                }
                Err(e) => ex.error = Some(e),
            }
            out.push(ex);
        }
        self.record_sent(out, &prepared)
    }

    fn record_sent(&self, list: Vec<Exchange>, prepared: &[Prepared]) -> Result<Vec<Exchange>, SendError> {
        let mut out = vec![];
        for (mut ex, p) in list.into_iter().zip(prepared) {
            if let Some(user) = &p.user {
                ex.replaced.insert(0, format!("{}{}", crate::users::SENT_AS, user.name));
                if let Err(e) = self.store.absorb_cookies(&user.id, &ex.host, &ex.resp_headers) {
                    tracing::warn!("saved user {}: could not keep its cookies: {e:#}", user.id);
                }
            }
            ex.id = self.record(ex.clone())?;
            out.push(ex);
        }
        Ok(out)
    }
}

/// Runs futures at the same time and returns their results in order.
pub(crate) async fn futures_join<F: std::future::Future>(futs: impl IntoIterator<Item = F>) -> Vec<F::Output>
where
    F: Send + 'static,
    F::Output: Send + 'static,
{
    let handles: Vec<_> = futs.into_iter().map(tokio::spawn).collect();
    let mut out = vec![];
    for h in handles {
        out.push(h.await.expect("a send task panicked"));
    }
    out
}
