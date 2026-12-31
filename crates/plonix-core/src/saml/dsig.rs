//! XML signatures in SAML messages: read and check the ones a message
//! carries, and sign an element again with a fresh key of Plonix's own.
//!
//! Checking says whether each signature matches the certificate the message
//! itself carries. Whether the app trusts that certificate is exactly what
//! the tampering checks find out.

use base64::Engine as _;
use serde::Serialize;

use super::xml::{self, C14n, C14nOpts, Doc, Elem, Node};

pub const DSIG: &str = "http://www.w3.org/2000/09/xmldsig#";
const EXC_NS: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
pub const ENVELOPED: &str = "http://www.w3.org/2000/09/xmldsig#enveloped-signature";
pub const RSA_SHA256: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
pub const SHA256: &str = "http://www.w3.org/2001/04/xmlenc#sha256";

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

/// One signature in a message and what checking it found.
#[derive(Serialize, Clone, Debug, Default)]
pub struct Signature {
    /// Where the signature sits: child element indexes from the root.
    #[serde(skip)]
    pub path: Vec<usize>,
    /// The element it covers (`Response`, `Assertion`…), when found.
    pub covers: String,
    /// The `URI` of its reference, e.g. `#_8e8dc5f69a98cc4c1ff3427e5ce34606fd672f91e6`.
    pub reference: String,
    /// How many elements carry the referenced id. More than one is a
    /// wrapping trick, or a message built to be confusing.
    pub id_count: usize,
    pub signature_method: String,
    pub digest_method: String,
    pub canonicalization: String,
    /// The digest of the covered element matches.
    pub digest_ok: bool,
    /// The signature value matches the certificate in the message.
    pub signature_ok: bool,
    /// Uses SHA-1, which no longer counts as safe for signatures.
    pub weak: bool,
    pub certificate: Option<Certificate>,
    /// Why it could not be checked, in plain words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Certificate {
    pub subject: String,
    pub issuer: String,
    pub not_before: String,
    pub not_after: String,
    pub expired: bool,
    pub self_signed: bool,
    /// e.g. `RSA 2048`.
    pub key: String,
    /// SHA-256 of the certificate, hex with colons.
    pub sha256: String,
    #[serde(skip)]
    pub der: Vec<u8>,
}

pub fn is_signature(e: &Elem) -> bool {
    e.is(DSIG, "Signature")
}

fn alg(e: Option<&Elem>) -> String {
    e.and_then(|e| e.attr("Algorithm")).unwrap_or("").to_string()
}

fn prefix_list(method: &Elem) -> Vec<String> {
    method.child(EXC_NS, "InclusiveNamespaces").and_then(|i| i.attr("PrefixList")).map(|l| l.split_whitespace().map(str::to_string).collect()).unwrap_or_default()
}

fn digest(alg: &str, data: &[u8]) -> Option<Vec<u8>> {
    let a = match alg {
        "http://www.w3.org/2000/09/xmldsig#sha1" => &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
        SHA256 | "http://www.w3.org/2001/04/xmldsig-more#sha256" => &ring::digest::SHA256,
        "http://www.w3.org/2001/04/xmldsig-more#sha384" => &ring::digest::SHA384,
        "http://www.w3.org/2001/04/xmlenc#sha512" | "http://www.w3.org/2001/04/xmldsig-more#sha512" => &ring::digest::SHA512,
        _ => return None,
    };
    Some(ring::digest::digest(a, data).as_ref().to_vec())
}

fn verify_alg(alg: &str) -> Option<&'static dyn ring::signature::VerificationAlgorithm> {
    use ring::signature::*;
    Some(match alg {
        "http://www.w3.org/2000/09/xmldsig#rsa-sha1" => &RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY,
        RSA_SHA256 => &RSA_PKCS1_2048_8192_SHA256,
        "http://www.w3.org/2001/04/xmldsig-more#rsa-sha384" => &RSA_PKCS1_2048_8192_SHA384,
        "http://www.w3.org/2001/04/xmldsig-more#rsa-sha512" => &RSA_PKCS1_2048_8192_SHA512,
        "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha256" => &ECDSA_P256_SHA256_FIXED,
        "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha384" => &ECDSA_P384_SHA384_FIXED,
        _ => return None,
    })
}

/// Base64 with any whitespace in it, as XML carries it.
pub fn b64_loose(s: &str) -> Option<Vec<u8>> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    B64.decode(clean).ok()
}

fn short_name(alg: &str) -> String {
    alg.rsplit(['#', '/']).next().unwrap_or(alg).to_string()
}

/// Reads one certificate (DER).
pub fn certificate(der: &[u8]) -> Option<Certificate> {
    let (_, c) = x509_parser::parse_x509_certificate(der).ok()?;
    let key = match c.public_key().parsed() {
        Ok(x509_parser::public_key::PublicKey::RSA(r)) => format!("RSA {}", r.key_size()),
        Ok(x509_parser::public_key::PublicKey::EC(p)) => format!("EC {}", p.key_size()),
        _ => "other".to_string(),
    };
    let fp = ring::digest::digest(&ring::digest::SHA256, der);
    let validity = c.validity();
    Some(Certificate {
        subject: c.subject().to_string(),
        issuer: c.issuer().to_string(),
        not_before: validity.not_before.to_datetime().date().to_string(),
        not_after: validity.not_after.to_datetime().date().to_string(),
        expired: !validity.is_valid(),
        self_signed: c.subject() == c.issuer(),
        key,
        sha256: fp.as_ref().iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":"),
        der: der.to_vec(),
    })
}

/// Every element whose SAML or signature id is `id`, in document order.
pub fn with_id(root: &Elem, id: &str) -> Vec<Vec<usize>> {
    root.all_paths(&|e| e.id() == Some(id))
}

/// Finds and checks every signature in the document.
pub fn signatures(doc: &Doc) -> Vec<Signature> {
    doc.root.all_paths(&is_signature).into_iter().map(|p| check(doc, p)).collect()
}

fn check(doc: &Doc, path: Vec<usize>) -> Signature {
    let root = &doc.root;
    let sig = root.at(&path).expect("path from all_paths");
    let mut out = Signature { path: path.clone(), ..Default::default() };
    let Some(si_idx) = sig.child_index(DSIG, "SignedInfo") else {
        out.problem = Some("it has no SignedInfo".into());
        return out;
    };
    let Some(Node::Elem(si)) = sig.children.get(si_idx) else { unreachable!() };
    let c14n_el = si.child(DSIG, "CanonicalizationMethod");
    out.canonicalization = short_name(&alg(c14n_el));
    out.signature_method = short_name(&alg(si.child(DSIG, "SignatureMethod")));
    let sig_alg = alg(si.child(DSIG, "SignatureMethod"));
    out.weak = sig_alg.ends_with("sha1");
    if let Some(der) = sig
        .child(DSIG, "KeyInfo")
        .and_then(|k| k.child(DSIG, "X509Data"))
        .and_then(|x| x.child(DSIG, "X509Certificate"))
        .and_then(|c| b64_loose(&c.text()))
    {
        out.certificate = certificate(&der);
    }
    let Some(reference) = si.child(DSIG, "Reference") else {
        out.problem = Some("it has no Reference".into());
        return out;
    };
    out.reference = reference.attr("URI").unwrap_or("").to_string();
    let digest_alg = alg(reference.child(DSIG, "DigestMethod"));
    out.digest_method = short_name(&digest_alg);
    out.weak |= digest_alg.ends_with("sha1");
    // What the reference points at.
    let target_path = if out.reference.is_empty() {
        out.id_count = 1;
        Some(vec![])
    } else if let Some(id) = out.reference.strip_prefix('#') {
        let found = with_id(root, id);
        out.id_count = found.len();
        found.into_iter().next()
    } else {
        out.problem = Some(format!("it points outside the message ({})", out.reference));
        return out;
    };
    let Some(target_path) = target_path else {
        out.problem = Some("nothing in the message carries the id it points at".into());
        return out;
    };
    let target = root.at(&target_path).expect("found path");
    out.covers = target.local.clone();
    // Transforms: the enveloped signature comes out, then one canonical form.
    let mut method = (C14n::Inclusive, false);
    let mut prefixes = vec![];
    let mut enveloped = false;
    for t in reference.child(DSIG, "Transforms").map(|t| t.elems().filter(|e| e.is(DSIG, "Transform")).collect::<Vec<_>>()).unwrap_or_default() {
        let a = t.attr("Algorithm").unwrap_or("");
        if a == ENVELOPED {
            enveloped = true;
        } else if let Some(m) = C14n::from_uri(a) {
            method = m;
            prefixes = prefix_list(t);
        } else {
            out.problem = Some(format!("it uses a transform Plonix does not apply ({})", short_name(a)));
            return out;
        }
    }
    let opts = C14nOpts { method: method.0, comments: false, inclusive_prefixes: &prefixes, skip: enveloped.then_some(sig as *const Elem) };
    let canon = xml::canonicalize(target, &xml::scope_at(root, &target_path), &opts);
    let Some(got) = digest(&digest_alg, canon.as_bytes()) else {
        out.problem = Some(format!("it uses a digest Plonix does not know ({})", out.digest_method));
        return out;
    };
    let want = reference.child(DSIG, "DigestValue").and_then(|d| b64_loose(&d.text()));
    out.digest_ok = want.as_deref() == Some(got.as_slice());
    // The signature over SignedInfo.
    let Some((m, comments)) = C14n::from_uri(&alg(c14n_el)) else {
        out.problem = Some(format!("it uses a canonical form Plonix does not know ({})", out.canonicalization));
        return out;
    };
    let si_prefixes = c14n_el.map(prefix_list).unwrap_or_default();
    let mut si_path = path.clone();
    si_path.push(si_idx);
    let si_canon = xml::canonicalize(si, &xml::scope_at(root, &si_path), &C14nOpts { method: m, comments, inclusive_prefixes: &si_prefixes, skip: None });
    let value = sig.child(DSIG, "SignatureValue").and_then(|v| b64_loose(&v.text())).unwrap_or_default();
    let (Some(cert), Some(va)) = (out.certificate.as_ref(), verify_alg(&sig_alg)) else {
        if out.certificate.is_none() {
            out.problem = Some("the message carries no certificate to check it with".into());
        } else {
            out.problem = Some(format!("it uses a signature method Plonix does not know ({})", out.signature_method));
        }
        return out;
    };
    out.signature_ok = x509_parser::parse_x509_certificate(&cert.der)
        .ok()
        .map(|(_, c)| ring::signature::UnparsedPublicKey::new(va, c.public_key().subject_public_key.data.to_vec()).verify(si_canon.as_bytes(), &value).is_ok())
        .unwrap_or(false);
    out
}

/* ---------- signing again ---------- */

/// A fresh RSA key of Plonix's own and a certificate for it that copies the
/// names (and dates and serial) of the original certificate, so it looks
/// like it on a quick glance. Made once per run of Plonix.
pub struct Signer {
    key: ring::signature::RsaKeyPair,
    pub cert_der: Vec<u8>,
}

pub(crate) fn fresh_key() -> Result<&'static [u8], String> {
    static KEY: std::sync::OnceLock<Result<Vec<u8>, String>> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        use rsa::pkcs8::EncodePrivateKey;
        let k = rsa::PrivateKey::new(&mut getrandom::SysRng, 2048).map_err(|e| format!("could not make a key: {e}"))?;
        k.to_pkcs8_der().map(|d| d.as_bytes().to_vec()).map_err(|e| format!("could not make a key: {e}"))
    })
    .as_ref()
    .map(|v| v.as_slice())
    .map_err(Clone::clone)
}

impl Signer {
    pub fn like(original: Option<&[u8]>) -> Result<Signer, String> {
        let pkcs8 = fresh_key()?;
        let key = ring::signature::RsaKeyPair::from_pkcs8(pkcs8).map_err(|e| format!("could not read the key: {e}"))?;
        let der = rustls_pki_types::PrivatePkcs8KeyDer::from(pkcs8.to_vec());
        let kp = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(&der, &rcgen::PKCS_RSA_SHA256).map_err(|e| format!("could not read the key: {e}"))?;
        let mut params = rcgen::CertificateParams::default();
        let mut dn = rcgen::DistinguishedName::new();
        let parsed = original.and_then(|d| x509_parser::parse_x509_certificate(d).ok().map(|(_, c)| c));
        match &parsed {
            Some(c) => {
                for a in c.subject().iter_attributes() {
                    let Ok(v) = a.as_str() else { continue };
                    let oid: Vec<u64> = a.attr_type().iter().map(|i| i.collect()).unwrap_or_default();
                    dn.push(rcgen::DnType::from_oid(&oid), v);
                }
                params.not_before = c.validity().not_before.to_datetime();
                params.not_after = c.validity().not_after.to_datetime();
                params.serial_number = Some(rcgen::SerialNumber::from_slice(c.raw_serial()));
            }
            None => {
                dn.push(rcgen::DnType::CommonName, "Plonix test signer");
            }
        }
        if dn.iter().next().is_none() {
            dn.push(rcgen::DnType::CommonName, "Plonix test signer");
        }
        params.distinguished_name = dn;
        let cert = params.self_signed(&kp).map_err(|e| format!("could not make a certificate: {e}"))?;
        Ok(Signer { key, cert_der: cert.der().to_vec() })
    }

    fn sign(&self, data: &[u8]) -> Vec<u8> {
        let mut sig = vec![0u8; self.key.public().modulus_len()];
        self.key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), data, &mut sig).expect("RSA signing");
        sig
    }
}

fn el(local: &str) -> Elem {
    Elem::new("ds", local, DSIG)
}

fn with_alg(local: &str, alg: &str) -> Node {
    let mut e = el(local);
    e.set_attr("Algorithm", alg);
    Node::Elem(e)
}

fn text_el(local: &str, t: &str) -> Node {
    let mut e = el(local);
    if !t.is_empty() {
        e.set_text(t);
    }
    Node::Elem(e)
}

/// Signs the element with this id again, with `signer`: any signature
/// directly inside it is replaced by a new enveloped one (RSA-SHA256,
/// exclusive canonical form), placed after its `Issuer` as SAML expects.
pub fn sign(doc: &mut Doc, id: &str, signer: &Signer) -> Result<(), String> {
    let path = with_id(&doc.root, id).into_iter().next().ok_or("nothing carries that id")?;
    let target = doc.root.at_mut(&path).expect("found path");
    target.children.retain(|c| !matches!(c, Node::Elem(e) if is_signature(e)));
    let at = target.children.iter().position(|c| matches!(c, Node::Elem(e) if e.local == "Issuer")).map(|i| i + 1).unwrap_or(0);
    let mut reference = el("Reference");
    reference.set_attr("URI", &format!("#{id}"));
    let mut transforms = el("Transforms");
    transforms.children = vec![with_alg("Transform", ENVELOPED), with_alg("Transform", xml::C14N_EXCLUSIVE)];
    reference.children = vec![Node::Elem(transforms), with_alg("DigestMethod", SHA256), text_el("DigestValue", "")];
    let mut si = el("SignedInfo");
    si.children = vec![with_alg("CanonicalizationMethod", xml::C14N_EXCLUSIVE), with_alg("SignatureMethod", RSA_SHA256), Node::Elem(reference)];
    let mut x509 = el("X509Data");
    x509.children = vec![text_el("X509Certificate", &B64.encode(&signer.cert_der))];
    let mut key_info = el("KeyInfo");
    key_info.children = vec![Node::Elem(x509)];
    let mut sig = el("Signature");
    sig.decls = vec![("ds".into(), DSIG.into())];
    sig.children = vec![Node::Elem(si), text_el("SignatureValue", ""), Node::Elem(key_info)];
    target.children.insert(at, Node::Elem(sig));
    // Read it back as a receiver would, then fill in the digest and value.
    let mut fresh = Doc::parse(&doc.to_xml())?;
    let path = with_id(&fresh.root, id).into_iter().next().ok_or("the id went missing")?;
    let target = fresh.root.at(&path).expect("found path");
    let sig_idx = target.child_index(DSIG, "Signature").ok_or("the signature went missing")?;
    let sig_ptr = match &target.children[sig_idx] {
        Node::Elem(e) => e as *const Elem,
        _ => unreachable!(),
    };
    let canon = xml::canonicalize(target, &xml::scope_at(&fresh.root, &path), &C14nOpts { method: C14n::Exclusive, comments: false, inclusive_prefixes: &[], skip: Some(sig_ptr) });
    let digest_b64 = B64.encode(digest(SHA256, canon.as_bytes()).expect("sha256"));
    let mut sig_path = path.clone();
    sig_path.push(sig_idx);
    {
        let sig = fresh.root.at_mut(&sig_path).expect("signature path");
        let si = sig.child_mut(DSIG, "SignedInfo").expect("SignedInfo");
        si.child_mut(DSIG, "Reference").and_then(|r| r.child_mut(DSIG, "DigestValue")).expect("DigestValue").set_text(&digest_b64);
    }
    let sig = fresh.root.at(&sig_path).expect("signature path");
    let si_idx = sig.child_index(DSIG, "SignedInfo").expect("SignedInfo");
    let mut si_path = sig_path.clone();
    si_path.push(si_idx);
    let si = fresh.root.at(&si_path).expect("SignedInfo path");
    let si_canon = xml::canonicalize(si, &xml::scope_at(&fresh.root, &si_path), &C14nOpts { method: C14n::Exclusive, comments: false, inclusive_prefixes: &[], skip: None });
    let value = B64.encode(signer.sign(si_canon.as_bytes()));
    fresh.root.at_mut(&sig_path).expect("signature path").child_mut(DSIG, "SignatureValue").expect("SignatureValue").set_text(&value);
    *doc = fresh;
    Ok(())
}

/// Spoils a signature's value without touching anything else, so it can no
/// longer match: what a refusal looks like.
pub fn spoil(sig: &mut Elem) {
    if let Some(v) = sig.child_mut(DSIG, "SignatureValue") {
        let mut bytes = b64_loose(&v.text()).unwrap_or_else(|| vec![0; 32]);
        let mid = bytes.len() / 2;
        if let Some(b) = bytes.get_mut(mid) {
            *b ^= 0x5a;
        }
        v.set_text(&B64.encode(bytes));
    }
}
