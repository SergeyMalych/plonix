//! Tokens: JSON web tokens seen in traffic, decoded, edited and signed again,
//! and the checks for how an app verifies them.
//!
//! Everything here is local work on text: finding tokens in a request,
//! taking them apart, putting them back together with a signature, and
//! guessing a weak shared secret offline. Sending the changed copies is the
//! API's job ([`crate::api`]), through the scope-gated replay path.

use base64::Engine as _;
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::OnceLock;

use crate::model::Exchange;

/// The Market tool that turns the Tokens screen on.
pub const FEATURE: &str = "tokens";

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub fn b64(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

/// Base64url, padded or not, also taking the standard alphabet.
fn unb64(s: &str) -> Option<Vec<u8>> {
    let t = s.trim_end_matches('=').replace('+', "-").replace('/', "_");
    B64.decode(t).ok()
}

fn token_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"eyJ[A-Za-z0-9_-]{6,}\.eyJ[A-Za-z0-9_-]*\.[A-Za-z0-9_-]*").expect("valid"))
}

/// One token and where a request carried it.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Found {
    pub token: String,
    /// `header`, `cookie`, `query` or `body`.
    pub place: String,
    /// The header, cookie or parameter name; empty for a body.
    pub name: String,
}

/// Every token a request carried, each once, in the order found.
pub fn find(ex: &Exchange) -> Vec<Found> {
    let mut out: Vec<Found> = vec![];
    let mut push = |token: &str, place: &str, name: &str| {
        if parse(token).is_ok() && !out.iter().any(|f| f.token == token) {
            out.push(Found { token: token.into(), place: place.into(), name: name.into() });
        }
    };
    for (k, v) in &ex.req_headers {
        if k.eq_ignore_ascii_case("cookie") {
            for part in v.split(';') {
                let (n, val) = part.split_once('=').unwrap_or(("", part));
                for m in token_re().find_iter(val) {
                    push(m.as_str(), "cookie", n.trim());
                }
            }
        } else {
            for m in token_re().find_iter(v) {
                push(m.as_str(), "header", k);
            }
        }
    }
    for part in ex.query.split('&') {
        let (n, val) = part.split_once('=').unwrap_or(("", part));
        for m in token_re().find_iter(val) {
            push(m.as_str(), "query", n);
        }
    }
    if ex.req_body.windows(3).any(|w| w == b"eyJ") {
        let body = String::from_utf8_lossy(&ex.req_body);
        for m in token_re().find_iter(&body) {
            push(m.as_str(), "body", "");
        }
    }
    out
}

/// A token taken apart. The header and claims are kept as the exact JSON
/// text they were, so an unchanged part encodes back to the same bytes.
#[derive(Serialize, Clone, Debug)]
pub struct Parts {
    pub header: String,
    pub payload: String,
    pub signature: String,
    pub alg: String,
}

pub fn parse(token: &str) -> Result<Parts, String> {
    let mut it = token.trim().split('.');
    let (Some(h), Some(p), Some(s), None) = (it.next(), it.next(), it.next(), it.next()) else {
        return Err("a token has three parts separated by dots".into());
    };
    let text = |part: &str, what: &str| -> Result<String, String> {
        let bytes = unb64(part).ok_or_else(|| format!("the {what} is not base64url"))?;
        let t = String::from_utf8(bytes).map_err(|_| format!("the {what} is not text"))?;
        match serde_json::from_str::<Value>(&t) {
            Ok(Value::Object(_)) => Ok(t),
            _ => Err(format!("the {what} is not a JSON object")),
        }
    };
    let header = text(h, "header")?;
    let payload = text(p, "payload")?;
    let alg = serde_json::from_str::<Value>(&header).ok().and_then(|v| v.get("alg").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
    Ok(Parts { header, payload, signature: s.to_string(), alg })
}

/// What a token says, for the list and the facts row.
#[derive(Serialize, Clone, Debug, Default)]
pub struct Summary {
    pub alg: String,
    pub kid: String,
    /// The claim that names the user: sub, email, username or name.
    pub who: String,
    pub issuer: String,
    /// Seconds since 1970, when it stops being valid.
    pub exp: Option<i64>,
    pub expired: bool,
    pub unsigned: bool,
}

pub fn summary(p: &Parts) -> Summary {
    let h: Value = serde_json::from_str(&p.header).unwrap_or_default();
    let c: Value = serde_json::from_str(&p.payload).unwrap_or_default();
    let s = |v: &Value, k: &str| v.get(k).map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).unwrap_or_default();
    let who = ["email", "preferred_username", "username", "name", "sub"].iter().map(|k| s(&c, k)).find(|v| !v.is_empty()).unwrap_or_default();
    let exp = c.get("exp").and_then(Value::as_i64);
    let now = crate::model::now_ms() / 1000;
    Summary {
        alg: p.alg.clone(),
        kid: s(&h, "kid"),
        who,
        issuer: s(&c, "iss"),
        exp,
        expired: exp.is_some_and(|e| e < now),
        unsigned: p.signature.is_empty() || p.alg.eq_ignore_ascii_case("none"),
    }
}

/// How to sign a token being put together.
#[derive(Clone, Debug)]
pub enum Sign {
    /// Keep the original signature.
    Keep(String),
    /// No signature, the header as it is.
    Empty,
    /// `alg` set to this spelling of none, no signature.
    None(String),
    /// An HMAC with this secret; `alg` set to HS256/384/512.
    Hmac { alg: String, secret: Vec<u8> },
    /// A fresh RSA key, its public half put in the header as a `jwk`.
    NewKey,
}

/// The header JSON with `alg` set, keeping the rest as it was written where it can.
fn with_alg(header: &str, alg: &str) -> Result<String, String> {
    let mut v: Value = serde_json::from_str(header).map_err(|e| format!("the header is not JSON: {e}"))?;
    let o = v.as_object_mut().ok_or("the header is not a JSON object")?;
    if o.get("alg").and_then(Value::as_str) == Some(alg) {
        return Ok(header.to_string());
    }
    o.insert("alg".into(), json!(alg));
    Ok(v.to_string())
}

fn hmac(alg: &str, secret: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let a = match alg {
        "HS256" => ring::hmac::HMAC_SHA256,
        "HS384" => ring::hmac::HMAC_SHA384,
        "HS512" => ring::hmac::HMAC_SHA512,
        _ => return Err(format!("{alg} is not an HMAC algorithm")),
    };
    Ok(ring::hmac::sign(&ring::hmac::Key::new(a, secret), data).as_ref().to_vec())
}

/// The JSON web key for the public half of the fresh key, and the key.
fn new_key() -> Result<(Value, ring::signature::RsaKeyPair), String> {
    let pkcs8 = crate::saml::dsig::fresh_key()?;
    let key = ring::signature::RsaKeyPair::from_pkcs8(pkcs8).map_err(|e| format!("could not read the key: {e}"))?;
    let c: ring::rsa::PublicKeyComponents<Vec<u8>> = key.public().into();
    let jwk = json!({ "kty": "RSA", "kid": "plonix", "use": "sig", "n": b64(&c.n), "e": b64(&c.e) });
    Ok((jwk, key))
}

/// Puts a token together from its header and claims JSON.
pub fn build(header: &str, payload: &str, how: &Sign) -> Result<String, String> {
    for (t, what) in [(header, "header"), (payload, "claims")] {
        match serde_json::from_str::<Value>(t) {
            Ok(Value::Object(_)) => {}
            Ok(_) => return Err(format!("the {what} must be a JSON object")),
            Err(e) => return Err(format!("the {what} is not JSON: {e}")),
        }
    }
    let join = |h: &str| format!("{}.{}", b64(h.as_bytes()), b64(payload.as_bytes()));
    Ok(match how {
        Sign::Keep(sig) => format!("{}.{sig}", join(header)),
        Sign::Empty => format!("{}.", join(header)),
        Sign::None(spelling) => format!("{}.", join(&with_alg(header, spelling)?)),
        Sign::Hmac { alg, secret } => {
            let data = join(&with_alg(header, alg)?);
            let sig = hmac(alg, secret, data.as_bytes())?;
            format!("{data}.{}", b64(&sig))
        }
        Sign::NewKey => {
            let (jwk, key) = new_key()?;
            let mut v: Value = serde_json::from_str(header).map_err(|e| e.to_string())?;
            let o = v.as_object_mut().ok_or("the header is not a JSON object")?;
            o.insert("alg".into(), json!("RS256"));
            o.insert("kid".into(), json!("plonix"));
            o.insert("jwk".into(), jwk);
            let data = join(&v.to_string());
            let mut sig = vec![0; key.public().modulus_len()];
            key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), data.as_bytes(), &mut sig).map_err(|_| "could not sign".to_string())?;
            format!("{data}.{}", b64(&sig))
        }
    })
}

/* ---------- weak secrets ---------- */

/// Secrets that turn up in tutorials, templates and default configs.
const COMMON_SECRETS: &[&str] = &[
    "secret", "Secret", "SECRET", "secretkey", "secret_key", "secret-key", "secretKey", "mysecret", "my_secret", "mysecretkey", "my-secret-key", "my_secret_key",
    "your-256-bit-secret", "your-384-bit-secret", "your-512-bit-secret", "your_jwt_secret", "your-secret-key", "yoursecretkey", "jwt", "jwtsecret", "jwt_secret",
    "jwt-secret", "JWT_SECRET", "jwtSecret", "jwtkey", "jwt_key", "jwt-key", "token", "tokensecret", "token_secret", "auth", "authsecret", "auth_secret", "key",
    "private", "privatekey", "private_key", "password", "Password", "password1", "pass", "passw0rd", "P@ssw0rd", "123456", "12345678", "1234567890", "qwerty",
    "admin", "administrator", "root", "test", "testing", "test123", "dev", "development", "prod", "production", "staging", "default", "changeme", "change_me",
    "changeit", "CHANGEME", "letmein", "welcome", "hello", "hello world", "helloworld", "foobar", "foo", "bar", "example", "demo", "sample", "app", "application",
    "api", "apikey", "api_key", "api-secret", "server", "node", "express", "nodejs", "django-insecure", "laravel", "rails", "spring", "flask", "supersecret",
    "super_secret", "super-secret", "topsecret", "top_secret", "shhhhh", "shhhhhared-secret", "s3cr3t", "s3cret", "secr3t", "keyboard cat", "keyboardcat",
    "abc123", "abcdef", "abcdefgh", "access", "accesstoken", "access_token", "refresh", "refreshsecret", "session", "sessionsecret", "session_secret",
    "cookie", "cookiesecret", "signing", "signingkey", "signing_key", "HS256", "hs256", "hmac", "hmacsecret", "null", "undefined", "none", "1", "0", "x", "a",
];

/// Tries the common secrets and `extra` words against an HMAC-signed token,
/// offline. Returns the secret that signs it, if any.
pub fn guess_secret(token: &str, extra: &[String]) -> Option<String> {
    let p = parse(token).ok()?;
    if !p.alg.starts_with("HS") || p.signature.is_empty() {
        return None;
    }
    let sig = unb64(&p.signature)?;
    let data = token.rsplit_once('.')?.0.as_bytes();
    let tries = std::iter::once("").chain(COMMON_SECRETS.iter().copied()).chain(extra.iter().map(String::as_str));
    for s in tries {
        if hmac(&p.alg, s.as_bytes(), data).ok().is_some_and(|m| m == sig) {
            return Some(s.to_string());
        }
    }
    None
}

/// Words worth trying from where a token was seen: the host's labels.
pub fn words_from_host(host: &str) -> Vec<String> {
    let mut out = vec![];
    for label in host.split('.').filter(|l| l.len() > 2 && !["www", "api", "com", "net", "org", "app", "example"].contains(l)) {
        for w in [label.to_string(), format!("{label}secret"), format!("{label}-secret"), format!("{label}_secret"), format!("{label}123")] {
            if !out.contains(&w) {
                out.push(w);
            }
        }
    }
    out
}

/* ---------- public keys seen in traffic ---------- */

/// A public key an app published, to test whether it also accepts it as an HMAC secret.
#[derive(Serialize, Clone, Debug)]
pub struct PublicKey {
    pub kid: String,
    /// Where it was seen.
    pub from: String,
    /// The key as PEM, the way a server library usually loads it.
    #[serde(skip)]
    pub pem: String,
}

fn der_len(n: usize) -> Vec<u8> {
    if n < 0x80 {
        vec![n as u8]
    } else {
        let b: Vec<u8> = n.to_be_bytes().iter().copied().skip_while(|x| *x == 0).collect();
        let mut v = vec![0x80 | b.len() as u8];
        v.extend(b);
        v
    }
}

fn der(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    v.extend(der_len(body.len()));
    v.extend_from_slice(body);
    v
}

fn der_uint(b: &[u8]) -> Vec<u8> {
    let b: Vec<u8> = b.iter().copied().skip_while(|x| *x == 0).collect();
    let mut body = if b.first().is_some_and(|x| x & 0x80 != 0) { vec![0] } else { vec![] };
    body.extend(b);
    der(0x02, &body)
}

/// SubjectPublicKeyInfo for an RSA key, as DER.
fn rsa_spki(n: &[u8], e: &[u8]) -> Vec<u8> {
    let rsa_key = der(0x30, &[der_uint(n), der_uint(e)].concat());
    let alg = der(0x30, &[der(0x06, &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01]), vec![0x05, 0x00]].concat());
    let mut bits = vec![0];
    bits.extend(rsa_key);
    der(0x30, &[alg, der(0x03, &bits)].concat())
}

fn pem(der: &[u8]) -> String {
    let b = base64::engine::general_purpose::STANDARD.encode(der);
    let lines: Vec<&str> = b.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap_or("")).collect();
    format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n", lines.join("\n"))
}

/// RSA public keys in a response body: a JSON web key set, or PEM text.
pub fn public_keys_in(body: &str, from: &str) -> Vec<PublicKey> {
    let mut out = vec![];
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        let keys: Vec<&Value> = match v.get("keys").and_then(Value::as_array) {
            Some(a) => a.iter().collect(),
            None => vec![&v],
        };
        for k in keys {
            if k.get("kty").and_then(Value::as_str) != Some("RSA") {
                continue;
            }
            let (Some(n), Some(e)) = (k.get("n").and_then(Value::as_str).and_then(unb64), k.get("e").and_then(Value::as_str).and_then(unb64)) else { continue };
            let kid = k.get("kid").and_then(Value::as_str).unwrap_or("").to_string();
            out.push(PublicKey { kid, from: from.into(), pem: pem(&rsa_spki(&n, &e)) });
        }
    }
    let mut rest = body;
    while let Some(i) = rest.find("-----BEGIN PUBLIC KEY-----") {
        let Some(j) = rest[i..].find("-----END PUBLIC KEY-----") else { break };
        let block = &rest[i..i + j + 24];
        let b64: String = block.lines().filter(|l| !l.starts_with("-----")).map(str::trim).collect();
        if let Ok(der) = base64::engine::general_purpose::STANDARD.decode(b64.replace("\\n", "")) {
            out.push(PublicKey { kid: String::new(), from: from.into(), pem: pem(&der) });
        }
        rest = &rest[i + j + 24..];
    }
    out
}

/* ---------- the checks ---------- */

/// One changed copy to send.
#[derive(Serialize, Clone, Debug)]
pub struct Variant {
    pub key: String,
    pub label: String,
    pub what: String,
    pub token: String,
    /// Sent to see what a refusal looks like; not a test.
    pub control: bool,
}

/// Claims that name the user, in the order a changed copy looks for them.
const USER_CLAIMS: &[&str] = &["sub", "email", "username", "preferred_username", "user", "user_id", "uid", "name"];

/// The claims changed: with a user, the claim that names the user (or sub)
/// set to it; without, one space added, which keeps the meaning and breaks
/// the signature.
pub fn alter(payload: &str, user: Option<&str>) -> String {
    let Some(u) = user else { return format!("{payload} ") };
    let Ok(Value::Object(mut o)) = serde_json::from_str::<Value>(payload) else { return format!("{payload} ") };
    let k = USER_CLAIMS.iter().find(|k| o.contains_key(**k)).copied().unwrap_or("sub");
    let keep_number = o.get(k).is_some_and(Value::is_number) && u.parse::<i64>().is_ok();
    o.insert(k.into(), if keep_number { json!(u.parse::<i64>().unwrap_or_default()) } else { json!(u) });
    Value::Object(o).to_string()
}

/// The claims with `exp` an hour in the past.
fn expired(payload: &str) -> String {
    let Ok(Value::Object(mut o)) = serde_json::from_str::<Value>(payload) else { return payload.to_string() };
    o.insert("exp".into(), json!(crate::model::now_ms() / 1000 - 3600));
    Value::Object(o).to_string()
}

/// Spoils a signature without changing its length.
fn spoil(sig: &str) -> String {
    let mut c: Vec<char> = sig.chars().collect();
    let mid = c.len() / 2;
    if let Some(m) = c.get_mut(mid) {
        *m = if *m == 'A' { 'B' } else { 'A' };
    }
    c.into_iter().collect()
}

/// The checks that fit this token. `secret` is a shared secret already
/// known (guessed or typed); `keys` are public keys the app published.
pub fn variants(token: &str, user: Option<&str>, secret: Option<&str>, keys: &[PublicKey]) -> Result<Vec<Variant>, String> {
    let p = parse(token)?;
    let user = user.map(str::trim).filter(|u| !u.is_empty());
    let changed = alter(&p.payload, user);
    let signed = !p.signature.is_empty() && !p.alg.eq_ignore_ascii_case("none");
    let mut out = vec![];
    let mut push = |key: &str, label: &str, what: &str, token: String, control: bool| out.push(Variant { key: key.into(), label: label.into(), what: what.into(), token, control });
    if signed {
        push(
            "broken",
            "Broken signature",
            "The signature spoiled, nothing else changed. The app should refuse this: it shows what a refusal looks like.",
            format!("{}.{}", token.rsplit_once('.').map(|(a, _)| a).unwrap_or(token), spoil(&p.signature)),
            true,
        );
        push("unsigned", "Signature removed", "The claims changed and the signature taken off. An app that takes it does not require one.", build(&p.header, &changed, &Sign::Empty)?, false);
        for (key, spelling) in [("none", "none"), ("none-cap", "None"), ("none-upper", "NONE")] {
            push(key, &format!("alg {spelling}"), &format!("The claims changed, alg set to \"{spelling}\" and no signature. An app that takes it lets the token choose not to be signed."), build(&p.header, &changed, &Sign::None(spelling.into()))?, false);
        }
        push("changed", "Changed, signature kept", "The claims changed and the old signature left on. An app that takes it does not check the signature.", build(&p.header, &changed, &Sign::Keep(p.signature.clone()))?, false);
    }
    push("own-key", "Signed with a key in the header", "The claims changed and signed with a fresh key whose public half is in the header as jwk. An app that takes it trusts whatever key a token brings.", build(&p.header, &changed, &Sign::NewKey)?, false);
    if p.alg.starts_with("RS") || p.alg.starts_with("PS") {
        for (i, k) in keys.iter().enumerate() {
            let name = if k.kid.is_empty() { format!("key {}", i + 1) } else { k.kid.clone() };
            push(
                &format!("confusion-{i}"),
                &format!("Public key as secret ({name})"),
                &format!("The claims changed and signed with HS256, using the app's own public key from {} as the secret. An app that takes it lets the token pick the algorithm.", k.from),
                build(&p.header, &changed, &Sign::Hmac { alg: "HS256".into(), secret: k.pem.as_bytes().to_vec() })?,
                false,
            );
        }
    }
    if let Some(s) = secret {
        let alg = if p.alg.starts_with("HS") { p.alg.clone() } else { "HS256".into() };
        push("secret", "Signed with the secret", &format!("The claims changed and signed properly with the secret \"{s}\". An app that takes it can be signed into as anyone."), build(&p.header, &changed, &Sign::Hmac { alg: alg.clone(), secret: s.as_bytes().to_vec() })?, false);
        push("expired", "Expired an hour ago", "Signed properly with the secret, its exp an hour in the past. An app that takes it does not check when tokens run out.", build(&p.header, &expired(&p.payload), &Sign::Hmac { alg, secret: s.as_bytes().to_vec() })?, false);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hs(header: &str, payload: &str, secret: &str) -> String {
        build(header, payload, &Sign::Hmac { alg: "HS256".into(), secret: secret.as_bytes().to_vec() }).unwrap()
    }

    #[test]
    fn parses_and_rebuilds_byte_for_byte() {
        // The token from the JWT spec examples, HS256 with "your-256-bit-secret".
        let t = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        let p = parse(t).unwrap();
        assert_eq!(p.alg, "HS256");
        assert_eq!(build(&p.header, &p.payload, &Sign::Keep(p.signature.clone())).unwrap(), t);
        assert_eq!(build(&p.header, &p.payload, &Sign::Hmac { alg: "HS256".into(), secret: b"your-256-bit-secret".to_vec() }).unwrap(), t);
        assert_eq!(guess_secret(t, &[]).as_deref(), Some("your-256-bit-secret"));
        let s = summary(&p);
        assert_eq!((s.who.as_str(), s.unsigned, s.exp), ("John Doe", false, None));
        assert!(parse("abc.def").is_err() && parse("eyJ.eyJ.x").is_err());
    }

    #[test]
    fn guesses_from_host_words_and_not_otherwise() {
        let t = hs(r#"{"alg":"HS256"}"#, r#"{"sub":"maya"}"#, "brightcart-secret");
        assert_eq!(guess_secret(&t, &[]), None);
        assert_eq!(guess_secret(&t, &words_from_host("api.brightcart.example")).as_deref(), Some("brightcart-secret"));
        assert_eq!(guess_secret(&hs(r#"{"alg":"HS256"}"#, "{}", ""), &[]).as_deref(), Some(""));
    }

    #[test]
    fn none_and_empty_signatures() {
        let t = build(r#"{"alg":"HS256","typ":"JWT"}"#, r#"{"sub":"a"}"#, &Sign::None("None".into())).unwrap();
        let p = parse(&t).unwrap();
        assert_eq!(p.alg, "None");
        assert!(p.signature.is_empty() && summary(&p).unsigned);
        assert!(t.ends_with('.'));
        assert!(build("[1]", "{}", &Sign::Empty).is_err());
    }

    #[test]
    fn new_key_puts_a_verifiable_jwk_in_the_header() {
        let t = build(r#"{"alg":"HS256"}"#, r#"{"sub":"a"}"#, &Sign::NewKey).unwrap();
        let p = parse(&t).unwrap();
        let h: Value = serde_json::from_str(&p.header).unwrap();
        assert_eq!(h["alg"], "RS256");
        let n = unb64(h["jwk"]["n"].as_str().unwrap()).unwrap();
        let e = unb64(h["jwk"]["e"].as_str().unwrap()).unwrap();
        let (data, sig) = t.rsplit_once('.').unwrap();
        ring::signature::RsaPublicKeyComponents { n, e }.verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, data.as_bytes(), &unb64(sig).unwrap()).unwrap();
    }

    #[test]
    fn finds_tokens_everywhere_once() {
        let t = hs(r#"{"alg":"HS256"}"#, r#"{"sub":"maya"}"#, "k");
        let ex = Exchange {
            query: format!("a=1&access_token={t}"),
            req_headers: vec![("Authorization".into(), format!("Bearer {t}")), ("Cookie".into(), format!("x=1; sess={t}"))],
            req_body: format!("{{\"id_token\":\"{t}\"}}").into_bytes(),
            ..Default::default()
        };
        let f = find(&ex);
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].place.as_str(), f[0].name.as_str()), ("header", "Authorization"));
        let ex2 = Exchange { req_headers: vec![("Cookie".into(), format!("sess={t}"))], ..Default::default() };
        assert_eq!(find(&ex2)[0], Found { token: t.clone(), place: "cookie".into(), name: "sess".into() });
        assert!(find(&Exchange { query: "x=eyJhbGciOi.eyJ.x".into(), ..Default::default() }).is_empty());
    }

    #[test]
    fn alter_changes_the_user_claim_or_breaks_quietly() {
        assert_eq!(alter(r#"{"email":"a@x","n":1}"#, Some("b@x")), r#"{"email":"b@x","n":1}"#);
        assert_eq!(alter(r#"{"sub":7}"#, Some("8")), r#"{"sub":8}"#);
        assert_eq!(alter(r#"{"n":1}"#, Some("bob")), r#"{"n":1,"sub":"bob"}"#);
        assert_eq!(alter(r#"{"n":1}"#, None), r#"{"n":1} "#);
    }

    #[test]
    fn public_keys_from_jwks_and_pem_match() {
        let (jwk, _) = new_key().unwrap();
        let body = json!({ "keys": [jwk.clone(), { "kty": "EC", "x": "a" }] }).to_string();
        let ks = public_keys_in(&body, "/jwks.json");
        assert_eq!(ks.len(), 1);
        assert_eq!(ks[0].kid, "plonix");
        assert!(ks[0].pem.starts_with("-----BEGIN PUBLIC KEY-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA"));
        // The same key written as PEM in a page reads back the same.
        let again = public_keys_in(&format!("const k = `{}`;", ks[0].pem), "/app.js");
        assert_eq!(again[0].pem, ks[0].pem);
    }

    #[test]
    fn variants_fit_the_token() {
        let t = hs(r#"{"alg":"HS256","typ":"JWT"}"#, r#"{"sub":"maya","exp":4102444800}"#, "secret");
        let v = variants(&t, Some("daniel"), Some("secret"), &[]).unwrap();
        let keys: Vec<&str> = v.iter().map(|x| x.key.as_str()).collect();
        assert_eq!(keys, ["broken", "unsigned", "none", "none-cap", "none-upper", "changed", "own-key", "secret", "expired"]);
        assert!(v[0].control && !v[1].control);
        for x in &v[1..] {
            let p = parse(&x.token).unwrap();
            if x.key != "expired" {
                assert!(p.payload.contains("daniel"), "{}", x.key);
            }
        }
        // The secret row really verifies with the secret.
        let sec = &v.iter().find(|x| x.key == "secret").unwrap().token;
        assert_eq!(guess_secret(sec, &[]).as_deref(), Some("secret"));
        // An RS256 token with a published key gets a confusion row; no secret, no secret rows.
        let rs = build(r#"{"alg":"RS256"}"#, r#"{"sub":"a"}"#, &Sign::NewKey).unwrap();
        let k = PublicKey { kid: "k1".into(), from: "/jwks".into(), pem: "PEM".into() };
        let keys: Vec<String> = variants(&rs, None, None, &[k]).unwrap().into_iter().map(|x| x.key).collect();
        assert!(keys.contains(&"confusion-0".to_string()) && !keys.contains(&"secret".to_string()));
        // An unsigned token has no refusal to compare with.
        let none = build(r#"{"alg":"none"}"#, "{}", &Sign::Empty).unwrap();
        assert!(variants(&none, None, None, &[]).unwrap().iter().all(|x| !x.control));
    }
}
