//! Show a recorded response in the capture browser.
//!
//! The browser is sent to the response's own URL, and the proxy answers that
//! one navigation with the recorded response instead of asking the server.
//! The page keeps its real origin, so its relative links, styles, scripts and
//! cookies work as they did; everything it loads after that goes through the
//! proxy as usual. A response to a POST shows this way too, since the browser
//! only asks for the URL.
//!
//! A response waits here for a short while and is used once: a reload asks
//! the server again.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::codec;
use crate::model::{Exchange, Headers};
use crate::upstream::HOP_BY_HOP;

/// How long a response waits for the browser to ask for it.
pub const WAIT: Duration = Duration::from_secs(60);

/// A recorded response waiting for the browser.
#[derive(Clone, Debug)]
pub struct Shown {
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
}

struct Waiting {
    scheme: String,
    host: String,
    port: u16,
    target: String,
    shown: Shown,
    since: Instant,
}

#[derive(Default)]
pub struct Shows {
    waiting: Mutex<Vec<Waiting>>,
}

impl Shows {
    /// Holds `ex`'s response for the next browser request to its URL.
    /// `None` when there is no response to show.
    pub fn arm(&self, ex: &Exchange) -> Option<String> {
        let status = ex.status?;
        let target = target_of(&ex.path, &ex.query);
        let mut waiting = self.waiting.lock().unwrap();
        waiting.retain(|w| w.since.elapsed() < WAIT && !(w.scheme == ex.scheme && w.host == ex.host && w.port == ex.port && w.target == target));
        waiting.push(Waiting {
            scheme: ex.scheme.clone(),
            host: ex.host.clone(),
            port: ex.port,
            target,
            shown: shown_of(status, &ex.resp_headers, &ex.resp_body),
            since: Instant::now(),
        });
        Some(url_of(ex))
    }

    /// The response waiting for this request, taken so it is used once.
    pub fn take(&self, method: &str, scheme: &str, host: &str, port: u16, target: &str) -> Option<Shown> {
        if !method.eq_ignore_ascii_case("GET") {
            return None;
        }
        let mut waiting = self.waiting.lock().unwrap();
        waiting.retain(|w| w.since.elapsed() < WAIT);
        let i = waiting.iter().position(|w| w.scheme == scheme && w.host == host && w.port == port && w.target == target)?;
        Some(waiting.remove(i).shown)
    }
}

fn target_of(path: &str, query: &str) -> String {
    let path = if path.is_empty() { "/" } else { path };
    if query.is_empty() { path.to_string() } else { format!("{path}?{query}") }
}

/// The URL the browser opens for an exchange.
pub fn url_of(ex: &Exchange) -> String {
    let default = if ex.scheme == "https" { 443 } else { 80 };
    let host = if ex.host.contains(':') { format!("[{}]", ex.host) } else { ex.host.clone() };
    let port = if ex.port == default { String::new() } else { format!(":{}", ex.port) };
    format!("{}://{host}{port}{}", ex.scheme, target_of(&ex.path, &ex.query))
}

/// The recorded response as the browser gets it: the body decoded, with
/// headers that match it, and nothing kept in the browser's cache, so a
/// reload asks the server.
fn shown_of(status: u16, headers: &Headers, body: &[u8]) -> Shown {
    let encoded = crate::model::header(headers, "content-encoding").is_some();
    let body = if encoded { codec::decode_body(headers, body) } else { body.to_vec() };
    let mut out: Headers = headers
        .iter()
        .filter(|(k, _)| {
            let k = k.to_ascii_lowercase();
            !HOP_BY_HOP.contains(&k.as_str())
                && !matches!(k.as_str(), "content-length" | "content-encoding" | "cache-control" | "expires" | "etag" | "last-modified" | "age" | "pragma")
        })
        .cloned()
        .collect();
    out.push(("cache-control".into(), "no-store".into()));
    out.push(("content-length".into(), body.len().to_string()));
    Shown { status, headers: out, body }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex() -> Exchange {
        Exchange {
            scheme: "https".into(),
            host: "shop.example".into(),
            port: 443,
            method: "POST".into(),
            path: "/cart".into(),
            query: "a=1".into(),
            status: Some(200),
            resp_headers: vec![
                ("Content-Type".into(), "text/html".into()),
                ("Content-Length".into(), "999".into()),
                ("Cache-Control".into(), "max-age=600".into()),
                ("Transfer-Encoding".into(), "chunked".into()),
                ("Set-Cookie".into(), "s=1".into()),
            ],
            resp_body: b"<h1>Cart</h1>".to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn a_response_is_shown_once_for_a_get_to_its_url() {
        let shows = Shows::default();
        assert_eq!(shows.arm(&ex()).as_deref(), Some("https://shop.example/cart?a=1"));
        assert!(shows.take("GET", "https", "shop.example", 443, "/cart").is_none());
        assert!(shows.take("POST", "https", "shop.example", 443, "/cart?a=1").is_none());
        let s = shows.take("GET", "https", "shop.example", 443, "/cart?a=1").unwrap();
        assert_eq!(s.status, 200);
        assert_eq!(s.body, b"<h1>Cart</h1>");
        let names: Vec<_> = s.headers.iter().map(|(k, _)| k.to_ascii_lowercase()).collect();
        assert!(names.contains(&"set-cookie".to_string()));
        assert!(!names.contains(&"transfer-encoding".to_string()));
        assert!(s.headers.contains(&("content-length".into(), "13".into())));
        assert!(s.headers.contains(&("cache-control".into(), "no-store".into())));
        assert!(shows.take("GET", "https", "shop.example", 443, "/cart?a=1").is_none());
    }

    #[test]
    fn no_response_nothing_to_show() {
        let mut e = ex();
        e.status = None;
        assert!(Shows::default().arm(&e).is_none());
    }

    #[test]
    fn urls_keep_odd_ports_and_ipv6() {
        let mut e = ex();
        e.scheme = "http".into();
        e.host = "::1".into();
        e.port = 8080;
        e.path = String::new();
        e.query = String::new();
        assert_eq!(url_of(&e), "http://[::1]:8080/");
    }
}
