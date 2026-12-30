//! The shop's staff sign-in, by SAML, answered live, so the walkthrough can
//! run the signature checks for real.
//!
//! The made-up sign-in service `login.brightcart-idp.example` signed one
//! response for Sam, a support agent; its key is not kept anywhere, only the
//! signed message and its certificate. The shop's sign-in endpoint trusts
//! that certificate and carries two deliberate flaws: it checks signatures
//! only when a message has one, and it reads whichever assertion comes
//! first, so a signed one moved behind a changed copy still lets the copy in.

use crate::saml::{self, ASSERTION, dsig, xml::Doc};

/// The signed response the demo captured.
pub(super) const RESPONSE: &str = include_str!("saml-response.xml");
pub(super) const ACS: &str = "/sso/acs";
pub(super) const IDP: &str = "login.brightcart-idp.example";
/// The staff session cookie a good sign-in sets.
const STAFF_COOKIE: &str = "bc_staff";

/// The fingerprint of the certificate the shop trusts.
fn trusted() -> &'static str {
    static FP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    FP.get_or_init(|| {
        let doc = Doc::parse(RESPONSE).expect("demo response");
        dsig::signatures(&doc).into_iter().find_map(|s| s.certificate.map(|c| c.sha256)).unwrap_or_default()
    })
}

/// How the shop answers a sign-in: status, extra headers, page.
pub(super) fn acs(body: &[u8]) -> (u16, Vec<(String, String)>, String) {
    let refuse = |why: &str| (403, vec![], format!("<!doctype html><title>Sign-in failed · Brightcart staff</title><h2>We could not sign you in</h2><p>{why}</p>"));
    let form = String::from_utf8_lossy(body);
    let Some(v) = form.split('&').find_map(|p| p.strip_prefix("SAMLResponse=")) else {
        return refuse("No sign-in response was sent.");
    };
    let Some((xml, _)) = saml::decode_value(&saml::pct_decode(v)) else {
        return refuse("The sign-in response could not be read.");
    };
    let Ok(doc) = Doc::parse(&xml) else {
        return refuse("The sign-in response could not be read.");
    };
    // Flaw one: a message with no signature is not checked at all.
    for s in dsig::signatures(&doc) {
        let trusted_cert = s.certificate.as_ref().is_some_and(|c| c.sha256 == trusted());
        if !(s.digest_ok && s.signature_ok && trusted_cert) {
            return refuse("The signature on the sign-in response is not valid.");
        }
    }
    // Flaw two: the first assertion in the message wins, signed or not.
    let Some(name) = doc.root.find_path(&|e| e.is(ASSERTION, "NameID")).and_then(|p| doc.root.at(&p)).map(|n| n.text().trim().to_string()) else {
        return refuse("The sign-in response does not say who you are.");
    };
    let who = name.split('@').next().unwrap_or(&name).to_string();
    let session: String = format!("{:x}", name.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3)));
    (
        302,
        vec![("Location".into(), "/staff".into()), ("Set-Cookie".into(), format!("{STAFF_COOKIE}=st_{session}; Path=/; Secure; HttpOnly; SameSite=Lax"))],
        format!("<!doctype html><title>Brightcart staff</title><p>Signed in as {who}. Taking you to the staff area…</p>"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::saml::{encode_value, pct_encode, tamper};

    fn send(xml: &str) -> u16 {
        acs(format!("SAMLResponse={}&RelayState=%2Fstaff", pct_encode(&encode_value(xml, false))).as_bytes()).0
    }

    #[test]
    fn the_shop_takes_its_own_response_and_falls_for_the_planted_flaws() {
        assert_eq!(send(RESPONSE), 302);
        let doc = Doc::parse(RESPONSE).unwrap();
        let vs = tamper::variants(&doc, Some("ari.chen@brightcart.example"), false).unwrap();
        let took: Vec<&str> = vs.iter().filter(|v| send(&v.xml) == 302).map(|v| v.key.as_str()).collect();
        assert_eq!(took, ["unsigned", "comment", "wrap-3", "wrap-4", "wrap-5", "wrap-6", "wrap-7", "wrap-8"]);
    }
}
