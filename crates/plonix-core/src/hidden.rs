//! Hidden inputs: finds the query parameters, body fields, headers and
//! cookies an endpoint reads although no captured request ever sends them.
//!
//! The pure half lives here: which names to try, how to put a batch of them
//! into a copy of a captured request, and how to tell an answer that changed
//! from ordinary noise. Sending is the API's job, through the same
//! scope-gated replay path as the Bench.
//!
//! Names go in batches, each with a value of its own, so a reflected value
//! names its input straight away; a batch that changes the answer in another
//! way is split in half until the input that did it is left, and that one is
//! sent once more on its own to make sure.

use crate::model::{header, Exchange, Headers};
use serde::{Deserialize, Serialize};

/// The Market feature this tool switches on.
pub const FEATURE: &str = "hidden-inputs";

/// How many names go in one request, per place.
pub const BATCH: usize = 24;
pub const HEADER_BATCH: usize = 8;
/// The most requests one run sends, baselines included.
pub const MAX_REQUESTS: usize = 400;
/// The most names one place tries.
pub const MAX_NAMES: usize = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    Query,
    Body,
    Header,
    Cookie,
}

impl Place {
    pub const ALL: [Place; 4] = [Place::Query, Place::Body, Place::Header, Place::Cookie];

    pub fn label(self) -> &'static str {
        match self {
            Place::Query => "Query",
            Place::Body => "Body",
            Place::Header => "Header",
            Place::Cookie => "Cookie",
        }
    }

    pub fn batch(self) -> usize {
        if self == Place::Header { HEADER_BATCH } else { BATCH }
    }
}

/// Parameter and field names apps commonly read without documenting.
pub const EXTRA_NAMES: &[&str] = &[
    "admin", "is_admin", "isAdmin", "role", "roles", "debug", "test", "dev", "preview", "draft", "internal", "verbose", "trace",
    "beta", "staff", "superuser", "su", "impersonate", "as", "act_as", "on_behalf_of", "tenant", "tenant_id", "org", "org_id",
    "organization", "team", "team_id", "group", "group_id", "owner", "owner_id", "user_role", "access", "access_level", "level",
    "permissions", "scope", "scopes", "plan", "tier", "premium", "price", "amount", "discount", "coupon", "promo", "total", "qty",
    "quantity", "currency", "free", "trial", "credit", "balance", "status", "state", "approved", "verified", "confirmed", "active",
    "enabled", "disabled", "deleted", "hidden", "visible", "public", "private", "include", "include_deleted", "expand", "embed",
    "with", "populate", "select", "columns", "raw", "pretty", "json", "xml", "output", "export", "download", "file", "path",
    "dir", "folder", "template", "theme", "skin", "layout", "redirect", "redirect_uri", "redirect_url", "return", "return_to",
    "returnUrl", "next", "url", "uri", "target", "dest", "destination", "continue", "goto", "ref", "referrer", "source", "origin",
    "host", "domain", "site", "env", "environment", "config", "settings", "options", "flags", "feature", "features", "version",
    "v", "api_version", "client", "client_id", "app", "app_id", "platform", "device", "device_id", "token", "access_token",
    "api_key", "apikey", "key", "secret", "auth", "signature", "sig", "hash", "nonce", "timestamp", "ts", "expires", "_method",
    "method", "action", "cmd", "command", "exec", "run", "op", "operation", "task", "job", "step", "stage", "phase", "force",
    "override", "bypass", "skip", "skip_validation", "nocache", "no_cache", "cache", "refresh", "reload", "reset", "sync",
    "async", "dry_run", "dryrun", "simulate", "sandbox", "mock", "fake", "demo", "show", "display", "hide", "all", "full",
    "details", "detail", "extended", "summary", "meta", "metadata", "info", "data", "payload", "content", "text", "message",
    "msg", "comment", "note", "notes", "description", "title", "label", "tag", "tags", "category", "cat", "parent", "parent_id",
    "child", "children", "related", "item", "item_id", "product", "product_id", "order", "order_id", "invoice", "invoice_id",
    "cart", "cart_id", "session", "session_id", "sid", "phone", "address", "zip", "date", "from", "to", "since", "until", "before",
    "after", "year", "month", "day", "time", "timezone", "tz", "jsonp", "cb", "_", "__debug", "_debug", "debug_mode", "testing",
];

/// Request headers apps and the proxies in front of them commonly read.
pub const HEADER_NAMES: &[&str] = &[
    "X-Forwarded-Host", "X-Forwarded-For", "X-Forwarded-Proto", "X-Forwarded-Scheme", "X-Forwarded-Port", "X-Forwarded-Server",
    "X-Forwarded-Prefix", "X-Original-URL", "X-Rewrite-URL", "X-Original-Host", "X-Host", "X-HTTP-Host-Override", "Forwarded",
    "X-Real-IP", "X-Client-IP", "True-Client-IP", "X-Originating-IP", "X-Remote-IP", "X-Remote-Addr", "X-Cluster-Client-IP",
    "X-HTTP-Method-Override", "X-HTTP-Method", "X-Method-Override", "X-Debug", "X-Debug-Mode", "X-Debug-Token", "X-Trace",
    "X-Test", "X-Dev", "X-Internal", "X-Admin", "X-Role", "X-User", "X-User-Id", "X-User-Role", "X-Account-Id", "X-Tenant",
    "X-Tenant-Id", "X-Org-Id", "X-Api-Key", "X-Api-Version", "Api-Version", "X-Version", "X-Env", "X-Environment",
    "X-Feature-Flag", "X-Features", "X-Beta", "X-Preview", "X-Requested-With", "X-Device-Id", "X-Client-Id", "X-App-Version",
    "X-Platform", "X-Locale", "X-Country", "X-Region", "X-Currency", "X-Request-Id", "X-Correlation-Id", "X-Cache-Bypass",
    "X-No-Cache", "X-Backend", "X-Upstream", "X-Server", "X-Proxy", "X-Wap-Profile", "X-Custom-IP-Authorization",
    "X-ProxyUser-Ip", "Client-IP", "Base-Url", "X-Base-Url", "Referer", "Origin", "X-Frame-Options", "X-Csrf-Token",
];

/// Cookie names apps commonly read.
pub const COOKIE_NAMES: &[&str] = &[
    "debug", "admin", "is_admin", "role", "test", "dev", "beta", "preview", "lang", "locale", "language", "country", "region",
    "currency", "theme", "tz", "timezone", "env", "environment", "version", "feature", "features", "flags", "ab", "variant",
    "experiment", "bucket", "group", "tenant", "org", "user", "user_id", "uid", "staff", "internal", "mode", "view", "layout",
    "redirect", "return_to", "next", "ref", "source", "utm_source", "tracking", "consent", "gdpr", "remember", "remember_me",
    "trusted", "device", "device_id", "plan", "tier", "premium", "trace", "verbose", "nocache", "cache", "sandbox", "demo",
];

/// The names one place tries: the ones this project's traffic already uses
/// first, then the built-in lists, without the ones the request carries.
pub fn names(place: Place, ex: &Exchange, seen: &[String]) -> Vec<String> {
    let have = carried(place, ex);
    let builtin: Vec<&str> = match place {
        Place::Query | Place::Body => crate::program::PARAM_NAMES.iter().chain(EXTRA_NAMES).copied().collect(),
        Place::Header => HEADER_NAMES.to_vec(),
        Place::Cookie => COOKIE_NAMES.iter().chain(crate::program::PARAM_NAMES.iter().take(40)).copied().collect(),
    };
    let from_traffic = if place == Place::Header { &[][..] } else { seen };
    let mut out: Vec<String> = vec![];
    for n in from_traffic.iter().map(String::as_str).chain(builtin) {
        let n = n.trim();
        if n.is_empty() || n.len() > 64 || !n.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'=' | b'&' | b';' | b',' | b'"')) {
            continue;
        }
        if have.iter().any(|h| h.eq_ignore_ascii_case(n)) || out.iter().any(|o| o.eq_ignore_ascii_case(n)) {
            continue;
        }
        out.push(n.to_string());
        if out.len() >= MAX_NAMES {
            break;
        }
    }
    out
}

/// The names a request already sends in one place.
pub fn carried(place: Place, ex: &Exchange) -> Vec<String> {
    match place {
        Place::Query => pair_names(&ex.query, '&'),
        Place::Body => match body_kind(ex) {
            Some(BodyKind::Form) => pair_names(&String::from_utf8_lossy(&ex.req_body), '&'),
            Some(BodyKind::Json) => match serde_json::from_slice::<serde_json::Value>(&ex.req_body) {
                Ok(serde_json::Value::Object(m)) => m.keys().cloned().collect(),
                _ => vec![],
            },
            None => vec![],
        },
        Place::Header => ex.req_headers.iter().map(|(k, _)| k.clone()).collect(),
        Place::Cookie => header(&ex.req_headers, "cookie").map(|c| pair_names(c, ';')).unwrap_or_default(),
    }
}

fn pair_names(s: &str, sep: char) -> Vec<String> {
    s.split(sep).filter_map(|p| p.split('=').next()).map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect()
}

/// Names seen anywhere in this host's traffic: query parameters, form
/// fields and top-level JSON keys.
pub fn names_in(exchanges: &[Exchange]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut add = |k: &str| {
        let k = crate::insight::percent_decode(k).trim().to_string();
        if !k.is_empty() && k.len() <= 64 && !out.contains(&k) {
            out.push(k);
        }
    };
    for ex in exchanges {
        for k in pair_names(&ex.query, '&') {
            add(&k);
        }
        match body_kind(ex) {
            Some(BodyKind::Form) => pair_names(&String::from_utf8_lossy(&ex.req_body), '&').iter().for_each(|k| add(k)),
            Some(BodyKind::Json) => {
                if let Ok(serde_json::Value::Object(m)) = serde_json::from_slice::<serde_json::Value>(&ex.req_body) {
                    m.keys().for_each(|k| add(k));
                }
            }
            None => {}
        }
        // Keys of JSON answers are names the app already uses.
        if header(&ex.resp_headers, "content-type").is_some_and(|c| c.to_ascii_lowercase().contains("json"))
            && let Ok(serde_json::Value::Object(m)) = serde_json::from_slice::<serde_json::Value>(&ex.resp_body)
        {
            m.keys().for_each(|k| add(k));
        }
    }
    out.truncate(300);
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    Form,
    Json,
}

/// The kind of body names can be added to, if any.
pub fn body_kind(ex: &Exchange) -> Option<BodyKind> {
    let ct = header(&ex.req_headers, "content-type").unwrap_or("").to_ascii_lowercase();
    let body = String::from_utf8_lossy(&ex.req_body);
    let t = body.trim();
    if ct.contains("json") || (ct.is_empty() && t.starts_with('{')) {
        return matches!(serde_json::from_str::<serde_json::Value>(t), Ok(serde_json::Value::Object(_))).then_some(BodyKind::Json);
    }
    if ct.contains("x-www-form-urlencoded") {
        return Some(BodyKind::Form);
    }
    if ex.req_body.is_empty() && !matches!(ex.method.as_str(), "GET" | "HEAD" | "OPTIONS" | "DELETE") {
        return Some(BodyKind::Form);
    }
    None
}

/// The places a request can take extra names in.
pub fn places_for(ex: &Exchange) -> Vec<Place> {
    Place::ALL.into_iter().filter(|p| *p != Place::Body || body_kind(ex).is_some()).collect()
}

/// A value that names its input: lower-case letters and digits only, so it
/// survives every place unencoded, and different on every run so no cache
/// answers it.
pub fn marker(run: &str, name: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in run.bytes().chain([0]).chain(name.bytes()) {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let mut s = String::from("zq");
    for i in 0..8 {
        let d = ((h >> (i * 5)) & 31) as u8;
        s.push(if d < 26 { (b'a' + d) as char } else { (b'2' + d - 26) as char });
    }
    s
}

/// The changes that put `pairs` into a copy of `ex` at one place: a new
/// target, headers to set, and a new body, as a replay takes them.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Change {
    pub target: Option<String>,
    pub set_headers: Headers,
    pub body: Option<String>,
}

pub fn change(ex: &Exchange, place: Place, pairs: &[(String, String)]) -> Result<Change, String> {
    let enc = crate::saml::pct_encode;
    let mut c = Change::default();
    match place {
        Place::Query => {
            let mut q = ex.query.clone();
            for (k, v) in pairs {
                if !q.is_empty() {
                    q.push('&');
                }
                q.push_str(&format!("{}={}", enc(k), enc(v)));
            }
            c.target = Some(if q.is_empty() { ex.path.clone() } else { format!("{}?{q}", ex.path) });
        }
        Place::Body => match body_kind(ex) {
            Some(BodyKind::Form) => {
                let mut b = String::from_utf8_lossy(&ex.req_body).trim_end_matches(['\r', '\n']).to_string();
                for (k, v) in pairs {
                    if !b.is_empty() {
                        b.push('&');
                    }
                    b.push_str(&format!("{}={}", enc(k), enc(v)));
                }
                if header(&ex.req_headers, "content-type").is_none() {
                    c.set_headers.push(("Content-Type".into(), "application/x-www-form-urlencoded".into()));
                }
                c.body = Some(b);
            }
            Some(BodyKind::Json) => {
                let mut v: serde_json::Value = serde_json::from_slice(&ex.req_body).map_err(|e| e.to_string())?;
                let m = v.as_object_mut().ok_or("the body is not a JSON object")?;
                for (k, val) in pairs {
                    m.insert(k.clone(), serde_json::Value::String(val.clone()));
                }
                c.body = Some(v.to_string());
            }
            None => return Err("this request's body is not form fields or JSON".into()),
        },
        Place::Header => {
            for (k, v) in pairs {
                c.set_headers.push((k.clone(), v.clone()));
            }
        }
        Place::Cookie => {
            let mut cookie = header(&ex.req_headers, "cookie").unwrap_or("").trim().trim_end_matches(';').to_string();
            for (k, v) in pairs {
                if !cookie.is_empty() {
                    cookie.push_str("; ");
                }
                cookie.push_str(&format!("{k}={v}"));
            }
            c.set_headers.push(("Cookie".into(), cookie));
        }
    }
    Ok(c)
}

/// What an answer looked like, for comparing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Shape {
    pub status: Option<u16>,
    pub len: i64,
    /// The header names of the answer, lower-case and sorted.
    pub headers: Vec<String>,
}

impl Shape {
    pub fn of(ex: &Exchange) -> Shape {
        let mut headers: Vec<String> = ex
            .resp_headers
            .iter()
            .map(|(k, _)| k.to_ascii_lowercase())
            .filter(|k| !matches!(k.as_str(), "date" | "age" | "expires" | "etag" | "last-modified" | "content-length" | "set-cookie" | "x-request-id" | "x-runtime"))
            .collect();
        headers.sort();
        headers.dedup();
        Shape { status: ex.status, len: ex.resp_body.len() as i64, headers }
    }
}

/// How the same request's answers vary on their own, learned from the
/// baselines and a calibration batch of made-up names.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Noise {
    pub base: Shape,
    /// How far the length moved between answers nothing should change.
    pub spread: i64,
    /// Whether the status or header names moved too: then only reflected
    /// values are trusted.
    pub unstable: bool,
}

impl Noise {
    pub fn learn(base: &Shape, others: &[Shape]) -> Noise {
        let spread = others.iter().map(|o| (o.len - base.len).abs()).max().unwrap_or(0);
        let unstable = others.iter().any(|o| o.status != base.status || o.headers != base.headers);
        Noise { base: base.clone(), spread, unstable }
    }

    /// How much the length must move to count.
    pub fn threshold(&self) -> i64 {
        (self.spread * 3).max(self.spread + 24).max(16)
    }
}

/// Why an answer counts as changed, if it does.
pub fn changed(noise: &Noise, shape: &Shape) -> Option<String> {
    if noise.unstable {
        return None;
    }
    if shape.status != noise.base.status {
        return Some(format!("status {} instead of {}", status_text(shape.status), status_text(noise.base.status)));
    }
    if shape.headers != noise.base.headers {
        let added: Vec<&String> = shape.headers.iter().filter(|h| !noise.base.headers.contains(h)).collect();
        let gone: Vec<&String> = noise.base.headers.iter().filter(|h| !shape.headers.contains(h)).collect();
        let mut parts = vec![];
        if !added.is_empty() {
            parts.push(format!("adds the header {}", join(&added)));
        }
        if !gone.is_empty() {
            parts.push(format!("drops the header {}", join(&gone)));
        }
        return Some(parts.join(", "));
    }
    let d = shape.len - noise.base.len;
    if d.abs() > noise.threshold() {
        return Some(format!("{} {} bytes", if d > 0 { "longer by" } else { "shorter by" }, d.abs()));
    }
    None
}

fn join(v: &[&String]) -> String {
    v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
}

fn status_text(s: Option<u16>) -> String {
    s.map(|s| s.to_string()).unwrap_or_else(|| "none".into())
}

/// Where in the answer a value came back: "body", or "header <name>".
pub fn reflected(ex: &Exchange, value: &str) -> Option<String> {
    if let Some((k, _)) = ex.resp_headers.iter().find(|(_, v)| v.contains(value)) {
        return Some(format!("header {k}"));
    }
    let body = String::from_utf8_lossy(&ex.resp_body);
    body.contains(value).then(|| "body".to_string())
}

/// One input that changed the answer.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Found {
    pub place: Place,
    pub name: String,
    /// What changed, in words.
    pub why: String,
    /// Whether the value came back in the answer.
    pub reflected: bool,
    /// The request that showed it, sent with only this input added.
    pub exchange_id: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(method: &str, query: &str, headers: &[(&str, &str)], body: &str) -> Exchange {
        Exchange {
            method: method.into(),
            scheme: "https".into(),
            host: "shop.test".into(),
            port: 443,
            path: "/v1/items".into(),
            query: query.into(),
            req_headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            req_body: body.as_bytes().to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn names_skip_what_the_request_sends_and_put_traffic_first() {
        let e = ex("GET", "id=1&debug=0", &[("Cookie", "lang=en")], "");
        let q = names(Place::Query, &e, &["coupon".into(), "ID".into()]);
        assert_eq!(q[0], "coupon");
        assert!(!q.iter().any(|n| n.eq_ignore_ascii_case("id") || n == "debug"));
        let c = names(Place::Cookie, &e, &[]);
        assert!(!c.contains(&"lang".to_string()) && c.contains(&"debug".to_string()));
        let h = names(Place::Header, &e, &["coupon".into()]);
        assert!(!h.contains(&"coupon".to_string()) && h.contains(&"X-Forwarded-Host".to_string()));
        assert!(q.len() <= MAX_NAMES);
    }

    #[test]
    fn changes_put_names_in_each_place() {
        let pairs = vec![("a b".to_string(), "zq1".to_string()), ("c".to_string(), "zq2".to_string())];
        let g = ex("GET", "id=1", &[("Cookie", "s=1;")], "");
        assert_eq!(change(&g, Place::Query, &pairs).unwrap().target.unwrap(), "/v1/items?id=1&a%20b=zq1&c=zq2");
        assert_eq!(change(&g, Place::Cookie, &pairs).unwrap().set_headers, vec![("Cookie".to_string(), "s=1; a b=zq1; c=zq2".to_string())]);
        assert!(change(&g, Place::Body, &pairs).is_err());
        assert_eq!(places_for(&g), vec![Place::Query, Place::Header, Place::Cookie]);
        let f = ex("POST", "", &[("Content-Type", "application/x-www-form-urlencoded")], "x=1\r\n");
        assert_eq!(change(&f, Place::Body, &pairs).unwrap().body.unwrap(), "x=1&a%20b=zq1&c=zq2");
        let j = ex("POST", "", &[("Content-Type", "application/json")], r#"{"x":1}"#);
        let body: serde_json::Value = serde_json::from_str(&change(&j, Place::Body, &pairs).unwrap().body.unwrap()).unwrap();
        assert_eq!(body, serde_json::json!({"x":1,"a b":"zq1","c":"zq2"}));
        let empty = ex("POST", "", &[], "");
        let c = change(&empty, Place::Body, &pairs[1..]).unwrap();
        assert_eq!(c.body.unwrap(), "c=zq2");
        assert_eq!(c.set_headers[0].0, "Content-Type");
        assert!(body_kind(&ex("POST", "", &[("Content-Type", "text/xml")], "<a/>")).is_none());
    }

    #[test]
    fn markers_are_plain_unique_and_change_per_run() {
        let a = marker("r1", "debug");
        assert_eq!(a.len(), 10);
        assert!(a.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
        assert_ne!(a, marker("r1", "debug2"));
        assert_ne!(a, marker("r2", "debug"));
        assert_eq!(a, marker("r1", "debug"));
    }

    #[test]
    fn noise_decides_what_counts() {
        let s = |status: u16, len: i64| Shape { status: Some(status), len, headers: vec!["content-type".into()] };
        let n = Noise::learn(&s(200, 1000), &[s(200, 1004), s(200, 998)]);
        assert_eq!(n.spread, 4);
        assert!(changed(&n, &s(200, 1020)).is_none());
        assert_eq!(changed(&n, &s(200, 1200)).unwrap(), "longer by 200 bytes");
        assert_eq!(changed(&n, &s(403, 1000)).unwrap(), "status 403 instead of 200");
        let mut h = s(200, 1000);
        h.headers.push("x-debug".into());
        assert_eq!(changed(&n, &h).unwrap(), "adds the header x-debug");
        let shaky = Noise::learn(&s(200, 1000), &[s(500, 10)]);
        assert!(changed(&shaky, &s(403, 1)).is_none());
    }

    #[test]
    fn reflection_names_where_it_came_back() {
        let mut e = ex("GET", "", &[], "");
        e.resp_body = b"<a href=\"https://zqabc/\">".to_vec();
        assert_eq!(reflected(&e, "zqabc").unwrap(), "body");
        e.resp_headers = vec![("Location".into(), "https://zqdef/x".into())];
        assert_eq!(reflected(&e, "zqdef").unwrap(), "header Location");
        assert!(reflected(&e, "zqnone").is_none());
    }

    #[test]
    fn traffic_names_come_from_queries_bodies_and_json() {
        let mut a = ex("GET", "page=2&sort%5Bby%5D=x", &[], "");
        a.resp_headers = vec![("Content-Type".into(), "application/json".into())];
        a.resp_body = br#"{"items":[],"next_cursor":"x"}"#.to_vec();
        let b = ex("POST", "", &[("Content-Type", "application/json")], r#"{"coupon":"A"}"#);
        let n = names_in(&[a, b]);
        assert_eq!(n, ["page", "sort[by]", "items", "next_cursor", "coupon"]);
    }
}
