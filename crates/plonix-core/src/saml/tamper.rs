//! The signature checks: changed copies of a captured SAML response, each
//! asking one question about how the app checks signatures, and how to read
//! the app's answers.
//!
//! Every copy that changes who signs in puts `user` in the `NameID`. With
//! no user given, a copy is changed in a way that keeps its meaning but no
//! longer matches its signature, so an app that takes it is not checking.

use serde::Serialize;

use super::dsig::{self, DSIG};
use super::xml::{Doc, Elem, Node};
use super::{ASSERTION, PROTOCOL};

/// One changed copy to send.
#[derive(Serialize, Clone, Debug)]
pub struct Variant {
    pub key: String,
    pub label: String,
    /// What it asks, in a sentence.
    pub what: String,
    #[serde(skip)]
    pub xml: String,
    /// Also takes the query string's own signature out.
    #[serde(skip)]
    pub drop_query_signature: bool,
    /// Sent to see what a refusal looks like; not a test.
    pub control: bool,
    /// Its signatures still check out, so an app that takes it is not
    /// wrong to; look at who it signed you in as.
    pub still_valid: bool,
}

fn is_assertion(e: &Elem) -> bool {
    e.is(ASSERTION, "Assertion")
}

fn no_signature(mut e: Elem) -> Elem {
    e.children.retain(|c| !matches!(c, Node::Elem(x) if dsig::is_signature(x)));
    e
}

fn new_id(old: &str) -> String {
    format!("{}-plonix", if old.is_empty() { "_x" } else { old })
}

/// Changes who the assertion is about, or, with no user, changes it in a
/// way that means the same and breaks its digest.
fn alter(a: &mut Elem, user: Option<&str>) {
    if let Some(u) = user
        && let Some(p) = a.find_path(&|e| e.is(ASSERTION, "NameID"))
    {
        a.at_mut(&p).expect("found").set_text(u);
        return;
    }
    let target: &mut Elem = match a.child_index(ASSERTION, "Subject") {
        Some(i) => match &mut a.children[i] {
            Node::Elem(e) => e,
            _ => unreachable!(),
        },
        None => a,
    };
    match target.children.last_mut() {
        Some(Node::Text(t)) => t.push('\n'),
        _ => target.children.push(Node::Text("\n".into())),
    }
}

/// Makes the evil twin of an assertion: changed, with a new id, its
/// signature kept or not.
fn twin(a: &Elem, user: Option<&str>, keep_signature: bool) -> Elem {
    let mut t = if keep_signature { a.clone() } else { no_signature(a.clone()) };
    alter(&mut t, user);
    let id = new_id(t.id().unwrap_or(""));
    t.set_attr(if t.attr("AssertionID").is_some() { "AssertionID" } else { "ID" }, &id);
    t
}

fn child_sig_index(e: &Elem) -> Option<usize> {
    e.child_index(DSIG, "Signature")
}

fn after_issuer(e: &Elem) -> usize {
    e.children.iter().position(|c| matches!(c, Node::Elem(x) if x.local == "Issuer")).map(|i| i + 1).unwrap_or(0)
}

/// The checks that fit this response. `user` is who the changed copies
/// claim to be.
pub fn variants(doc: &Doc, user: Option<&str>, query_signed: bool) -> Result<Vec<Variant>, String> {
    let r = &doc.root;
    if !r.is(PROTOCOL, "Response") {
        return Err(format!("the signature checks need a SAML Response; this is a {}", r.local));
    }
    let user = user.map(str::trim).filter(|u| !u.is_empty());
    let a_idx = r.children.iter().position(|c| matches!(c, Node::Elem(e) if is_assertion(e)));
    let resp_signed = child_sig_index(r).is_some();
    let a_signed = a_idx.is_some_and(|i| matches!(&r.children[i], Node::Elem(a) if child_sig_index(a).is_some()));
    let mut out = vec![];
    let mut push = |key: &str, label: &str, what: &str, d: Doc, control: bool, still_valid: bool| {
        out.push(Variant { key: key.into(), label: label.into(), what: what.into(), xml: d.to_xml(), drop_query_signature: query_signed && !control && !still_valid, control, still_valid });
    };
    let with_root = |root: Elem| Doc { decl: doc.decl, root };
    let altered = |root: &Elem| -> Elem {
        let mut root = root.clone();
        match a_idx {
            Some(i) => {
                if let Node::Elem(a) = &mut root.children[i] {
                    alter(a, user);
                }
            }
            None => alter(&mut root, None),
        }
        root
    };

    // What a refusal looks like.
    if resp_signed || a_signed {
        let mut root = r.clone();
        for p in root.all_paths(&dsig::is_signature) {
            dsig::spoil(root.at_mut(&p).expect("path"));
        }
        push("broken", "Broken signature", "Every signature spoiled, nothing else changed. The app should refuse this: it shows what a refusal looks like.", with_root(root), true, false);
    }
    // No signature at all.
    let mut root = altered(r);
    root.remove_all(&dsig::is_signature);
    push("unsigned", "No signature", "Every signature taken out and the message changed. An app that takes it does not require a signature.", with_root(root), false, false);
    if resp_signed || a_signed {
        push("changed", "Changed, signature kept", "The message changed and its signatures left as they were. An app that takes it does not check that the signature matches.", with_root(altered(r)), false, false);
        let mut d = with_root(altered(r));
        let orig_cert = dsig::signatures(doc).into_iter().find_map(|s| s.certificate.map(|c| c.der));
        let signer = dsig::Signer::like(orig_cert.as_deref())?;
        if let (Some(i), true) = (a_idx, a_signed) {
            let id = match &d.root.children[i] {
                Node::Elem(a) => a.id().unwrap_or("").to_string(),
                _ => String::new(),
            };
            dsig::sign(&mut d, &id, &signer)?;
        }
        if resp_signed {
            let id = d.root.id().unwrap_or("").to_string();
            dsig::sign(&mut d, &id, &signer)?;
        }
        push("own-key", "Signed with a new key", "The message changed and signed again with a fresh key, its certificate copying the original's names. An app that takes it trusts whatever certificate a message carries.", d, false, false);
    }
    // A comment in the name: signatures still hold, but some apps read only
    // the text before it.
    if let Some(i) = a_idx
        && let Node::Elem(a) = &r.children[i]
        && let Some(p) = a.find_path(&|e| e.is(ASSERTION, "NameID"))
    {
        let name = a.at(&p).expect("found").text();
        let chars: Vec<char> = name.chars().collect();
        if chars.len() >= 2 && (resp_signed || a_signed) {
            let cut = chars.iter().position(|c| *c == '@').filter(|&c| c > 0).unwrap_or(chars.len() / 2);
            let mut root = r.clone();
            if let Some(Node::Elem(a)) = root.children.get_mut(i) {
                let n = a.at_mut(&p).expect("found");
                n.children = vec![Node::Text(chars[..cut].iter().collect()), Node::Comment(String::new()), Node::Text(chars[cut..].iter().collect())];
            }
            push(
                "comment",
                "Comment in the name",
                "An empty comment inside the NameID, which leaves every signature valid. An app that reads only the text before it signs you in as someone else; check who you are on the answer.",
                with_root(root),
                false,
                true,
            );
        }
    }
    // Wrapping: the signed original kept somewhere a checker finds it, a
    // changed copy where the app reads.
    if resp_signed {
        let sig_i = child_sig_index(r).expect("signed");
        let original = no_signature(r.clone());
        let mut evil = altered(r);
        evil.set_attr("ID", &new_id(r.id().unwrap_or("")));
        let mut e1 = evil.clone();
        if let Some(Node::Elem(sig)) = e1.children.get_mut(sig_i) {
            sig.children.push(Node::Elem(original.clone()));
        }
        push("wrap-1", "Wrapped response 1", "A changed copy of the response with the signed original tucked inside its signature.", with_root(e1), false, false);
        let mut e2 = evil.clone();
        e2.children.insert(sig_i, Node::Elem(original));
        push("wrap-2", "Wrapped response 2", "A changed copy of the response with the signed original placed just before the signature.", with_root(e2), false, false);
    }
    if let (Some(i), true) = (a_idx, a_signed) {
        let Node::Elem(a) = &r.children[i] else { unreachable!() };
        let a_sig = child_sig_index(a).expect("signed");
        // 3: a changed unsigned copy before the signed original.
        let mut root = r.clone();
        root.children.insert(i, Node::Elem(twin(a, user, false)));
        push("wrap-3", "Wrapped assertion 3", "A changed, unsigned copy of the assertion placed before the signed original.", with_root(root), false, false);
        // 4: the signed original inside a changed unsigned copy.
        let mut root = r.clone();
        let mut t = twin(a, user, false);
        t.children.push(Node::Elem(a.clone()));
        root.children[i] = Node::Elem(t);
        push("wrap-4", "Wrapped assertion 4", "The signed original placed inside a changed, unsigned copy of the assertion.", with_root(root), false, false);
        // 5: the changed copy keeps the signature; the original, unsigned, at the end.
        let mut root = r.clone();
        root.children[i] = Node::Elem(twin(a, user, true));
        root.children.push(Node::Elem(no_signature(a.clone())));
        push("wrap-5", "Wrapped assertion 5", "The changed assertion keeps the signature and an unsigned copy of the original goes at the end of the response.", with_root(root), false, false);
        // 6: as 5, the original inside the signature.
        let mut root = r.clone();
        let mut t = twin(a, user, true);
        if let Some(Node::Elem(sig)) = t.children.get_mut(a_sig) {
            sig.children.push(Node::Elem(no_signature(a.clone())));
        }
        root.children[i] = Node::Elem(t);
        push("wrap-6", "Wrapped assertion 6", "The changed assertion keeps the signature, with an unsigned copy of the original inside that signature.", with_root(root), false, false);
        // 7: the signed original in an Extensions block, a changed copy in its place.
        let mut root = r.clone();
        root.children[i] = Node::Elem(twin(a, user, false));
        let mut ext = Elem::new(&r.prefix, "Extensions", PROTOCOL);
        ext.children.push(Node::Elem(a.clone()));
        let at = child_sig_index(&root).map(|s| s + 1).unwrap_or_else(|| after_issuer(&root));
        root.children.insert(at, Node::Elem(ext));
        push("wrap-7", "Wrapped assertion 7", "The signed original moved into an Extensions block, a changed, unsigned copy in its place.", with_root(root), false, false);
        // 8: as 6, inside a ds:Object.
        let mut root = r.clone();
        let mut t = twin(a, user, true);
        if let Some(Node::Elem(sig)) = t.children.get_mut(a_sig) {
            let mut obj = Elem::new("ds", "Object", DSIG);
            obj.children.push(Node::Elem(no_signature(a.clone())));
            sig.children.push(Node::Elem(obj));
        }
        root.children[i] = Node::Elem(t);
        push("wrap-8", "Wrapped assertion 8", "The changed assertion keeps the signature, with an unsigned copy of the original in an Object inside it.", with_root(root), false, false);
    }
    Ok(out)
}

/* ---------- reading the answers ---------- */

/// What an answer looked like, enough to tell a sign-in from a refusal.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Shape {
    pub status: Option<u16>,
    /// Where a redirect went, without its query.
    pub location: String,
    /// Names of the cookies it set.
    pub cookies: Vec<String>,
    /// The body's size, rounded.
    pub size: u64,
}

impl Shape {
    pub fn of(ex: &crate::model::Exchange) -> Shape {
        fn h<'a>(ex: &'a crate::model::Exchange, name: &'a str) -> impl Iterator<Item = &'a str> {
            ex.resp_headers.iter().filter(move |(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
        }
        let mut cookies: Vec<String> = h(ex, "set-cookie").filter_map(|c| c.split_once('=').map(|(n, _)| n.trim().to_string())).collect();
        cookies.sort();
        cookies.dedup();
        let location = h(ex, "location").next().map(|l| l.split(['?', '#']).next().unwrap_or("").to_string()).unwrap_or_default();
        let len = ex.resp_size.unwrap_or(ex.resp_body.len() as i64).max(0) as u64;
        Shape { status: ex.status, location, cookies, size: len }
    }

    fn same_way(&self, o: &Shape) -> bool {
        self.status == o.status && self.location == o.location && self.cookies == o.cookies
    }

    fn near_size(&self, o: &Shape) -> bool {
        let (a, b) = (self.size as f64, o.size as f64);
        (a - b).abs() <= 32.0 + 0.05 * a.max(b)
    }

    /// How much this answer looks like `o`: 3 same status, redirect and
    /// cookies and about the same size; 2 same but for size; else 0.
    fn likeness(&self, o: &Shape) -> u8 {
        match (self.same_way(o), self.near_size(o)) {
            (true, true) => 3,
            (true, false) => 2,
            _ => 0,
        }
    }
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    /// Answered like the original: the app took it.
    Accepted,
    /// Answered like the broken signature.
    Refused,
    /// Like neither: look at it.
    Different,
    /// The original was refused too, so nothing can be told apart.
    Unclear,
}

/// Reads one answer against the original's and the refusal's.
pub fn verdict(answer: &Shape, original: &Shape, refusal: Option<&Shape>) -> Verdict {
    let Some(refusal) = refusal else {
        return if answer.likeness(original) >= 2 { Verdict::Accepted } else { Verdict::Different };
    };
    if original.likeness(refusal) == 3 {
        return Verdict::Unclear;
    }
    let (a, b) = (answer.likeness(original), answer.likeness(refusal));
    if a > b {
        Verdict::Accepted
    } else if b > a {
        Verdict::Refused
    } else if a == 0 {
        Verdict::Different
    } else {
        Verdict::Unclear
    }
}
