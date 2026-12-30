//! SAML: the single sign-on messages in captured traffic, decoded, and
//! ready to change and send back.
//!
//! A message travels as a `SAMLResponse` or `SAMLRequest` parameter: in the
//! query string (base64 of raw-deflated XML, the redirect binding) or in a
//! form body (base64 XML, the POST binding). [`find`] reads one out of a
//! request, [`Message::rebuilt`] puts a changed one back the same way, and
//! [`summary`] says what it claims: who signed in, for which app, until
//! when, and whether its signatures hold. [`tamper`] builds the signature
//! checks.

pub mod dsig;
pub mod tamper;
pub mod xml;

use std::io::Read as _;

use base64::Engine as _;
use serde::Serialize;

use crate::model::Exchange;
use xml::{Doc, Elem, Node};

pub const PROTOCOL: &str = "urn:oasis:names:tc:SAML:2.0:protocol";
pub const ASSERTION: &str = "urn:oasis:names:tc:SAML:2.0:assertion";

/// Largest decoded message read.
const MAX_XML: u64 = 2 * 1024 * 1024;

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    Query,
    Body,
}

/// A SAML message found in a request.
#[derive(Serialize, Clone, Debug)]
pub struct Message {
    /// `SAMLResponse` or `SAMLRequest`.
    pub param: String,
    pub place: Place,
    /// Raw-deflated before base64 (the redirect binding).
    pub deflated: bool,
    pub xml: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_state: Option<String>,
    /// The query string carries its own `Signature` and `SigAlg`.
    pub query_signed: bool,
}

pub fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 3 <= b.len() => match std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                Some(v) => {
                    out.push(v);
                    i += 3;
                    continue;
                }
                None => out.push(b'%'),
            },
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3 / 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `name=value` pairs, still encoded, in order.
fn pairs(s: &str) -> Vec<(&str, &str)> {
    s.split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').unwrap_or((p, ""))).collect()
}

fn form_body(ex: &Exchange) -> Option<String> {
    let ct = ex.req_headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.to_ascii_lowercase()).unwrap_or_default();
    if !ct.is_empty() && !ct.contains("x-www-form-urlencoded") {
        return None;
    }
    std::str::from_utf8(&ex.req_body).ok().map(str::to_string)
}

/// The XML in a parameter value (already URL-decoded).
pub fn decode_value(v: &str) -> Option<(String, bool)> {
    // A `+` that reached here unescaped was read as a space.
    let v = v.trim().replace(' ', "+");
    let bytes = dsig::b64_loose(&v).or_else(|| base64::engine::general_purpose::URL_SAFE.decode(v.trim_end_matches('=')).ok()).or_else(|| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(v.trim_end_matches('=')).ok())?;
    let starts_xml = |b: &[u8]| b.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'<');
    if starts_xml(&bytes) {
        return String::from_utf8(bytes).ok().map(|s| (s, false));
    }
    let mut out = String::new();
    flate2::read::DeflateDecoder::new(&bytes[..]).take(MAX_XML).read_to_string(&mut out).ok()?;
    starts_xml(out.as_bytes()).then_some((out, true))
}

pub fn encode_value(xml: &str, deflated: bool) -> String {
    let b64 = base64::engine::general_purpose::STANDARD;
    if deflated {
        use std::io::Write as _;
        let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        let _ = z.write_all(xml.as_bytes());
        b64.encode(z.finish().unwrap_or_default())
    } else {
        b64.encode(xml.as_bytes())
    }
}

fn is_param(name: &str) -> bool {
    name == "SAMLResponse" || name == "SAMLRequest"
}

/// The SAML message a request carries, if any.
pub fn find(ex: &Exchange) -> Option<Message> {
    let from = |s: &str, place: Place| -> Option<Message> {
        let ps = pairs(s);
        let (name, v) = ps.iter().find(|(k, _)| is_param(&pct_decode(k)))?;
        let (xml, deflated) = decode_value(&pct_decode(v))?;
        let relay_state = ps.iter().find(|(k, _)| pct_decode(k) == "RelayState").map(|(_, v)| pct_decode(v));
        let query_signed = place == Place::Query && ps.iter().any(|(k, _)| *k == "Signature") && ps.iter().any(|(k, _)| *k == "SigAlg");
        Some(Message { param: pct_decode(name), place, deflated, xml, relay_state, query_signed })
    };
    from(&ex.query, Place::Query).or_else(|| form_body(ex).and_then(|b| from(&b, Place::Body)))
}

impl Message {
    /// The request's new query string or form body with `xml` in place of
    /// the message, encoded as it came. `drop_query_signature` also takes
    /// out the query string's `Signature` and `SigAlg`.
    pub fn rebuilt(&self, ex: &Exchange, xml: &str, drop_query_signature: bool) -> String {
        let src = match self.place {
            Place::Query => ex.query.clone(),
            Place::Body => form_body(ex).unwrap_or_default(),
        };
        let value = pct_encode(&encode_value(xml, self.deflated));
        pairs(&src)
            .into_iter()
            .filter(|(k, _)| !(drop_query_signature && (*k == "Signature" || *k == "SigAlg")))
            .map(|(k, v)| if is_param(&pct_decode(k)) { format!("{k}={value}") } else if v.is_empty() && !src.contains(&format!("{k}=")) { k.to_string() } else { format!("{k}={v}") })
            .collect::<Vec<_>>()
            .join("&")
    }

    /// The replay that sends `xml` in this message's place: a new target
    /// (path and query) or a new body.
    pub fn replay_parts(&self, ex: &Exchange, xml: &str, drop_query_signature: bool) -> (Option<String>, Option<String>) {
        let rebuilt = self.rebuilt(ex, xml, drop_query_signature);
        match self.place {
            Place::Query => (Some(format!("{}?{}", ex.path, rebuilt)), None),
            Place::Body => (None, Some(rebuilt)),
        }
    }
}

/* ---------- what a message says ---------- */

#[derive(Serialize, Clone, Debug, Default)]
pub struct Attribute {
    pub name: String,
    pub values: Vec<String>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Summary {
    /// `Response`, `AuthnRequest`, `LogoutRequest`…
    pub kind: String,
    pub id: String,
    pub issuer: String,
    pub destination: String,
    pub in_response_to: String,
    pub issue_instant: String,
    /// The status code's last part, e.g. `Success`.
    pub status: String,
    pub assertions: usize,
    /// Carries an `EncryptedAssertion`, which Plonix cannot open.
    pub encrypted: bool,
    pub name_id: String,
    pub name_id_format: String,
    pub audience: String,
    pub recipient: String,
    pub not_before: String,
    pub not_on_or_after: String,
    /// The validity window has passed.
    pub expired: bool,
    pub attributes: Vec<Attribute>,
    pub signatures: Vec<dsig::Signature>,
}

fn find_el<'a>(e: &'a Elem, ns: &str, local: &str) -> Option<&'a Elem> {
    e.find_path(&|x| x.is(ns, local)).and_then(|p| e.at(&p))
}

fn last_part(s: &str) -> String {
    s.rsplit(':').next().unwrap_or(s).to_string()
}

/// Whether an `xs:dateTime` is before now. Unreadable times count as not.
fn passed(t: &str) -> bool {
    time::OffsetDateTime::parse(t.trim(), &time::format_description::well_known::Rfc3339).is_ok_and(|t| t < time::OffsetDateTime::now_utc())
}

pub fn summary(doc: &Doc) -> Summary {
    let r = &doc.root;
    let mut s = Summary {
        kind: r.local.clone(),
        id: r.id().unwrap_or("").to_string(),
        issuer: r.child(ASSERTION, "Issuer").map(|i| i.text().trim().to_string()).unwrap_or_default(),
        destination: r.attr("Destination").unwrap_or("").to_string(),
        in_response_to: r.attr("InResponseTo").unwrap_or("").to_string(),
        issue_instant: r.attr("IssueInstant").unwrap_or("").to_string(),
        status: r.child(PROTOCOL, "Status").and_then(|st| st.child(PROTOCOL, "StatusCode")).and_then(|c| c.attr("Value")).map(last_part).unwrap_or_default(),
        assertions: r.all_paths(&|e| e.is(ASSERTION, "Assertion")).len(),
        encrypted: find_el(r, ASSERTION, "EncryptedAssertion").is_some(),
        signatures: dsig::signatures(doc),
        ..Default::default()
    };
    let a = if r.is(ASSERTION, "Assertion") { Some(r) } else { find_el(r, ASSERTION, "Assertion") };
    if let Some(a) = a {
        if s.issuer.is_empty() {
            s.issuer = a.child(ASSERTION, "Issuer").map(|i| i.text().trim().to_string()).unwrap_or_default();
        }
        if let Some(n) = find_el(a, ASSERTION, "NameID") {
            s.name_id = n.text().trim().to_string();
            s.name_id_format = n.attr("Format").map(last_part).unwrap_or_default();
        }
        if let Some(c) = find_el(a, ASSERTION, "SubjectConfirmationData") {
            s.recipient = c.attr("Recipient").unwrap_or("").to_string();
        }
        if let Some(c) = a.child(ASSERTION, "Conditions") {
            s.not_before = c.attr("NotBefore").unwrap_or("").to_string();
            s.not_on_or_after = c.attr("NotOnOrAfter").unwrap_or("").to_string();
            s.audience = find_el(c, ASSERTION, "Audience").map(|x| x.text().trim().to_string()).unwrap_or_default();
        }
        s.expired = !s.not_on_or_after.is_empty() && passed(&s.not_on_or_after);
        for st in a.elems().filter(|e| e.is(ASSERTION, "AttributeStatement")) {
            for at in st.elems().filter(|e| e.is(ASSERTION, "Attribute")) {
                let name = at.attr("FriendlyName").or_else(|| at.attr("Name")).unwrap_or("").to_string();
                let values = at.elems().filter(|v| v.is(ASSERTION, "AttributeValue")).map(|v| v.text().trim().to_string()).collect();
                s.attributes.push(Attribute { name, values });
            }
        }
    }
    s
}

/// The message laid out one element per line, for reading. Elements that
/// hold text keep it inline. Not for sending: the added whitespace changes
/// what signatures cover.
pub fn pretty(doc: &Doc) -> String {
    fn has_text(e: &Elem) -> bool {
        e.children.iter().any(|c| matches!(c, Node::Text(t) if !t.trim().is_empty()))
    }
    fn strip(e: &mut Elem) {
        if has_text(e) {
            return;
        }
        e.children.retain(|c| !matches!(c, Node::Text(_)));
        for c in &mut e.children {
            if let Node::Elem(ce) = c {
                strip(ce);
            }
        }
    }
    fn indent(e: &mut Elem, depth: usize) {
        if has_text(e) || e.children.is_empty() {
            return;
        }
        let pad = |d: usize| Node::Text(format!("\n{}", "  ".repeat(d)));
        let kids = std::mem::take(&mut e.children);
        for mut c in kids {
            if let Node::Elem(ce) = &mut c {
                indent(ce, depth + 1);
            }
            e.children.push(pad(depth + 1));
            e.children.push(c);
        }
        e.children.push(pad(depth));
    }
    let mut d = doc.clone();
    strip(&mut d.root);
    indent(&mut d.root, 0);
    d.decl = false;
    d.to_xml()
}

#[cfg(test)]
mod tests;
