use super::tamper::{self, Shape, Verdict};
use super::xml::Doc;
use super::*;

/// Signed by an independent XML signature library: response and
/// assertion both signed (exclusive canonical form, RSA-SHA256).
const BOTH: &str = include_str!("testdata/response-both-signed.xml");
/// Only the assertion signed (inclusive canonical form, RSA-SHA512).
const INCLUSIVE: &str = include_str!("testdata/response-assertion-signed-inclusive.xml");

fn ex(method: &str, query: &str, ct: Option<&str>, body: &str) -> Exchange {
    Exchange {
        method: method.into(),
        scheme: "https".into(),
        host: "sp.example.com".into(),
        port: 443,
        path: "/acs".into(),
        query: query.into(),
        req_headers: ct.map(|c| vec![("Content-Type".to_string(), c.to_string())]).unwrap_or_default(),
        req_body: body.as_bytes().to_vec(),
        ..Default::default()
    }
}

#[test]
fn checks_signatures_made_elsewhere() {
    for src in [BOTH, INCLUSIVE] {
        let doc = Doc::parse(src).unwrap();
        let sigs = dsig::signatures(&doc);
        assert!(!sigs.is_empty());
        for s in &sigs {
            assert!(s.problem.is_none(), "{:?}", s.problem);
            assert!(s.digest_ok && s.signature_ok, "{} {:?}", s.covers, s);
            assert_eq!(s.id_count, 1);
            assert!(s.certificate.as_ref().unwrap().subject.contains("idp.example.com"));
        }
    }
    let covers: Vec<String> = dsig::signatures(&Doc::parse(BOTH).unwrap()).into_iter().map(|s| s.covers).collect();
    assert_eq!(covers, ["Response", "Assertion"]);
}

#[test]
fn writing_back_keeps_signatures_valid() {
    let doc = Doc::parse(BOTH).unwrap();
    let again = Doc::parse(&doc.to_xml()).unwrap();
    assert!(dsig::signatures(&again).iter().all(|s| s.digest_ok && s.signature_ok));
}

#[test]
fn a_changed_name_breaks_the_digest_not_the_signature_value() {
    let changed = BOTH.replace("dana@example.com", "admin@example.com");
    let sigs = dsig::signatures(&Doc::parse(&changed).unwrap());
    let a = sigs.iter().find(|s| s.covers == "Assertion").unwrap();
    assert!(!a.digest_ok && a.signature_ok);
}

#[test]
fn signs_again_with_a_fresh_key() {
    let mut doc = Doc::parse(&BOTH.replace("dana@example.com", "admin@example.com")).unwrap();
    let orig = dsig::signatures(&doc)[0].certificate.clone().unwrap();
    let signer = dsig::Signer::like(Some(&orig.der)).unwrap();
    dsig::sign(&mut doc, "_assert1", &signer).unwrap();
    dsig::sign(&mut doc, "_resp1", &signer).unwrap();
    let sigs = dsig::signatures(&Doc::parse(&doc.to_xml()).unwrap());
    assert_eq!(sigs.len(), 2);
    for s in &sigs {
        assert!(s.digest_ok && s.signature_ok, "{s:?}");
        let c = s.certificate.as_ref().unwrap();
        assert_eq!(c.subject, orig.subject, "the new certificate copies the names");
        assert_ne!(c.sha256, orig.sha256);
    }
    // SAML wants the signature right after the Issuer.
    let a = doc.root.child(ASSERTION, "Assertion").unwrap();
    assert_eq!(a.elems().nth(1).map(|e| e.local.as_str()), Some("Signature"));
}

#[test]
fn finds_messages_in_both_bindings() {
    let xml = "<samlp:AuthnRequest xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" ID=\"_r\"/>";
    let q = format!("SAMLRequest={}&RelayState=%2Fhome&SigAlg=x&Signature=y", pct_encode(&encode_value(xml, true)));
    let m = find(&ex("GET", &q, None, "")).unwrap();
    assert_eq!((m.param.as_str(), m.place, m.deflated, m.query_signed), ("SAMLRequest", Place::Query, true, true));
    assert_eq!(m.xml, xml);
    assert_eq!(m.relay_state.as_deref(), Some("/home"));
    let (target, body) = m.replay_parts(&ex("GET", &q, None, ""), "<x/>", true);
    assert!(body.is_none());
    let t = target.unwrap();
    assert!(t.starts_with("/acs?SAMLRequest=") && t.ends_with("&RelayState=%2Fhome"), "{t}");
    assert_eq!(decode_value(&pct_decode(t.split('=').nth(1).unwrap().split('&').next().unwrap())).unwrap(), ("<x/>".to_string(), true));

    let b = format!("RelayState=abc&SAMLResponse={}", pct_encode(&encode_value(BOTH, false)));
    let e = ex("POST", "", Some("application/x-www-form-urlencoded"), &b);
    let m = find(&e).unwrap();
    assert_eq!((m.param.as_str(), m.place, m.deflated), ("SAMLResponse", Place::Body, false));
    assert_eq!(m.xml, BOTH);
    let (_, body) = m.replay_parts(&e, "<y/>", false);
    assert!(body.unwrap().starts_with("RelayState=abc&SAMLResponse=PHkvPg%3D%3D"));
    // Unescaped + read as spaces still decodes.
    let raw = format!("SAMLResponse={}", encode_value(BOTH, false));
    assert!(find(&ex("POST", "", Some("application/x-www-form-urlencoded"), &raw)).is_some());
    assert!(find(&ex("POST", "", Some("application/json"), &b)).is_none());
}

#[test]
fn sums_up_a_response() {
    let s = summary(&Doc::parse(BOTH).unwrap());
    assert_eq!(s.kind, "Response");
    assert_eq!(s.issuer, "https://idp.example.com");
    assert_eq!(s.name_id, "dana@example.com");
    assert_eq!(s.name_id_format, "emailAddress");
    assert_eq!(s.audience, "https://sp.example.com");
    assert_eq!(s.status, "Success");
    assert_eq!(s.assertions, 1);
    assert!(!s.expired);
    assert_eq!(s.attributes[0].name, "role");
    assert_eq!(s.signatures.len(), 2);
    let p = pretty(&Doc::parse(BOTH).unwrap());
    assert!(p.contains("\n  <saml:Issuer>https://idp.example.com</saml:Issuer>"), "{p}");
}

fn valid(xml: &str) -> Vec<(String, bool)> {
    dsig::signatures(&Doc::parse(xml).unwrap()).into_iter().map(|s| (s.covers, s.digest_ok && s.signature_ok)).collect()
}

fn names(xml: &str) -> Vec<String> {
    Doc::parse(xml).unwrap().root.all_paths(&|e| e.is(ASSERTION, "NameID")).into_iter().map(|p| Doc::parse(xml).unwrap().root.at(&p).unwrap().text()).collect()
}

#[test]
fn builds_every_check() {
    let doc = Doc::parse(BOTH).unwrap();
    let vs = tamper::variants(&doc, Some("admin@example.com"), false).unwrap();
    let keys: Vec<&str> = vs.iter().map(|v| v.key.as_str()).collect();
    assert_eq!(keys, ["broken", "unsigned", "changed", "own-key", "comment", "wrap-1", "wrap-2", "wrap-3", "wrap-4", "wrap-5", "wrap-6", "wrap-7", "wrap-8"]);
    let by = |k: &str| vs.iter().find(|v| v.key == k).unwrap();
    for v in &vs {
        Doc::parse(&v.xml).unwrap_or_else(|e| panic!("{}: {e}", v.key));
    }
    assert!(valid(&by("broken").xml).iter().all(|(_, ok)| !ok));
    assert!(valid(&by("unsigned").xml).is_empty());
    assert!(names(&by("unsigned").xml) == ["admin@example.com"]);
    assert!(valid(&by("own-key").xml).iter().all(|(_, ok)| *ok));
    assert!(valid(&by("comment").xml).iter().all(|(_, ok)| *ok), "a comment leaves signatures valid");
    assert!(by("comment").xml.contains("dana<!---->@example.com"));
    // Wrapping: the signed original still checks out, and a changed copy sits beside it.
    for k in ["wrap-1", "wrap-2"] {
        let v = valid(&by(k).xml);
        assert!(v.contains(&("Response".to_string(), true)), "{k}: {v:?}");
        assert!(names(&by(k).xml).contains(&"admin@example.com".to_string()));
    }
    for k in ["wrap-3", "wrap-4", "wrap-5", "wrap-6", "wrap-7", "wrap-8"] {
        let v = valid(&by(k).xml);
        assert!(v.contains(&("Assertion".to_string(), true)), "{k}: {v:?}");
        let n = names(&by(k).xml);
        assert!(n.contains(&"admin@example.com".to_string()) && n.contains(&"dana@example.com".to_string()), "{k}: {n:?}");
    }
    // With no user, the changed copies keep the name but not the digest.
    let vs = tamper::variants(&doc, None, false).unwrap();
    let changed = vs.iter().find(|v| v.key == "changed").unwrap();
    assert_eq!(names(&changed.xml), ["dana@example.com"]);
    assert!(valid(&changed.xml).iter().any(|(_, ok)| !ok));
    // Only a Response can be checked.
    assert!(tamper::variants(&Doc::parse("<samlp:AuthnRequest xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\"/>").unwrap(), None, false).is_err());
}

#[test]
fn reads_answers() {
    let shape = |status: u16, loc: &str, cookies: &[&str], size: u64| Shape { status: Some(status), location: loc.into(), cookies: cookies.iter().map(|c| c.to_string()).collect(), size };
    let ok = shape(302, "/home", &["session"], 0);
    let no = shape(403, "", &[], 120);
    assert_eq!(tamper::verdict(&ok, &ok, Some(&no)), Verdict::Accepted);
    assert_eq!(tamper::verdict(&no, &ok, Some(&no)), Verdict::Refused);
    assert_eq!(tamper::verdict(&shape(500, "", &[], 9000), &ok, Some(&no)), Verdict::Different);
    assert_eq!(tamper::verdict(&no, &no, Some(&no)), Verdict::Unclear);
    // Same status either way: the size tells them apart.
    let ok = shape(200, "", &[], 5000);
    let no = shape(200, "", &[], 300);
    assert_eq!(tamper::verdict(&shape(200, "", &[], 5050), &ok, Some(&no)), Verdict::Accepted);
    assert_eq!(tamper::verdict(&shape(200, "", &[], 310), &ok, Some(&no)), Verdict::Refused);
}
