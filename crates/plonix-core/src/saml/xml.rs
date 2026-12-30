//! A small, editable XML tree for SAML messages: parse, change, write back,
//! and canonicalize (C14N 1.0 and Exclusive C14N 1.0, without comments) the
//! way an XML signature is checked.
//!
//! Every element and attribute keeps the namespace it resolved to where it
//! was parsed, so a subtree moved somewhere else still means the same thing:
//! the writer declares a prefix again wherever the new place would read it
//! differently. Documents with a DTD are refused.

use std::collections::BTreeMap;

pub const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Elem(Elem),
    Text(String),
    Comment(String),
    Pi { target: String, value: Option<String> },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Elem {
    /// The prefix as written, `""` for none.
    pub prefix: String,
    pub local: String,
    /// The namespace the name resolved to, `""` for none.
    pub ns: String,
    /// Namespace declarations written on this element: prefix (`""` for the
    /// default namespace) and URI.
    pub decls: Vec<(String, String)>,
    pub attrs: Vec<Attr>,
    pub children: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attr {
    pub prefix: String,
    pub local: String,
    pub ns: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Doc {
    /// The text began with an `<?xml …?>` declaration.
    pub decl: bool,
    pub root: Elem,
}

/// Prefix to namespace, as in scope at some element.
pub type Scope = BTreeMap<String, String>;

impl Doc {
    pub fn parse(text: &str) -> Result<Doc, String> {
        let opts = roxmltree::ParsingOptions { allow_dtd: false, nodes_limit: 200_000, ..Default::default() };
        let doc = roxmltree::Document::parse_with_options(text, opts).map_err(|e| match e {
            roxmltree::Error::DtdDetected => "the message carries a DTD, which Plonix does not read".to_string(),
            e => format!("not well-formed XML: {e}"),
        })?;
        let root = doc.root_element();
        Ok(Doc { decl: text.trim_start().starts_with("<?xml"), root: elem_from(text, root, &Scope::new()) })
    }

    /// The document as text, with an XML declaration when it had one.
    pub fn to_xml(&self) -> String {
        let mut out = String::new();
        if self.decl {
            out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
        }
        write_elem(&self.root, &Scope::new(), &mut out);
        out
    }
}

fn split_qname(q: &str) -> (String, String) {
    match q.split_once(':') {
        Some((p, l)) => (p.to_string(), l.to_string()),
        None => (String::new(), q.to_string()),
    }
}

fn elem_from(src: &str, node: roxmltree::Node, parent: &Scope) -> Elem {
    let start = node.range().start + 1;
    let qname: &str = src[start..].split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or("");
    let (prefix, local) = split_qname(qname);
    let mut scope = Scope::new();
    for ns in node.namespaces() {
        let p = ns.name().unwrap_or("").to_string();
        if p == "xml" {
            continue;
        }
        scope.insert(p, ns.uri().to_string());
    }
    let mut decls: Vec<(String, String)> = scope.iter().filter(|(p, u)| parent.get(*p) != Some(*u)).map(|(p, u)| (p.clone(), u.clone())).collect();
    // A default namespace undeclared here (xmlns="").
    if parent.get("").is_some_and(|u| !u.is_empty()) && !scope.contains_key("") {
        decls.push((String::new(), String::new()));
    }
    let attrs = node
        .attributes()
        .map(|a| {
            let (p, l) = split_qname(&src[a.range_qname()]);
            Attr { prefix: p, local: l, ns: a.namespace().unwrap_or("").to_string(), value: a.value().to_string() }
        })
        .collect();
    let children = node
        .children()
        .filter_map(|c| match c.node_type() {
            roxmltree::NodeType::Element => Some(Node::Elem(elem_from(src, c, &scope))),
            roxmltree::NodeType::Text => Some(Node::Text(c.text().unwrap_or("").to_string())),
            roxmltree::NodeType::Comment => Some(Node::Comment(c.text().unwrap_or("").to_string())),
            roxmltree::NodeType::PI => c.pi().map(|pi| Node::Pi { target: pi.target.to_string(), value: pi.value.map(str::to_string) }),
            roxmltree::NodeType::Root => None,
        })
        .collect();
    Elem { prefix, local, ns: node.tag_name().namespace().unwrap_or("").to_string(), decls, attrs, children }
}

/* ---------- writing ---------- */

fn esc_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
}

fn esc_attr(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
}

fn qname(prefix: &str, local: &str) -> String {
    if prefix.is_empty() { local.to_string() } else { format!("{prefix}:{local}") }
}

fn write_elem(e: &Elem, parent: &Scope, out: &mut String) {
    let mut scope = parent.clone();
    let mut decls: Vec<(String, String)> = vec![];
    let mut declare = |p: &str, u: &str| {
        if p == "xml" || scope.get(p).map(String::as_str).unwrap_or("") == u {
            return;
        }
        decls.retain(|(dp, _)| dp != p);
        decls.push((p.to_string(), u.to_string()));
        if u.is_empty() {
            scope.remove(p);
        } else {
            scope.insert(p.to_string(), u.to_string());
        }
    };
    // What was written, then whatever the names here need in this place.
    for (p, u) in &e.decls {
        declare(p, u);
    }
    declare(&e.prefix, &e.ns);
    for a in &e.attrs {
        if !a.prefix.is_empty() {
            declare(&a.prefix, &a.ns);
        }
    }
    out.push('<');
    out.push_str(&qname(&e.prefix, &e.local));
    for (p, u) in &decls {
        out.push_str(if p.is_empty() { " xmlns" } else { " xmlns:" });
        out.push_str(p);
        out.push_str("=\"");
        esc_attr(u, out);
        out.push('"');
    }
    for a in &e.attrs {
        out.push(' ');
        out.push_str(&qname(&a.prefix, &a.local));
        out.push_str("=\"");
        esc_attr(&a.value, out);
        out.push('"');
    }
    if e.children.is_empty() {
        out.push_str("/>");
        return;
    }
    out.push('>');
    for c in &e.children {
        match c {
            Node::Elem(ce) => write_elem(ce, &scope, out),
            Node::Text(t) => esc_text(t, out),
            Node::Comment(t) => {
                out.push_str("<!--");
                out.push_str(t);
                out.push_str("-->");
            }
            Node::Pi { target, value } => write_pi(target, value.as_deref(), out),
        }
    }
    out.push_str("</");
    out.push_str(&qname(&e.prefix, &e.local));
    out.push('>');
}

fn write_pi(target: &str, value: Option<&str>, out: &mut String) {
    out.push_str("<?");
    out.push_str(target);
    if let Some(v) = value {
        out.push(' ');
        out.push_str(v);
    }
    out.push_str("?>");
}

/* ---------- canonical form ---------- */

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum C14n {
    /// Canonical XML 1.0 (inclusive).
    Inclusive,
    /// Exclusive XML Canonicalization 1.0.
    Exclusive,
}

pub const C14N_INCLUSIVE: &str = "http://www.w3.org/TR/2001/REC-xml-c14n-20010315";
pub const C14N_INCLUSIVE_COMMENTS: &str = "http://www.w3.org/TR/2001/REC-xml-c14n-20010315#WithComments";
pub const C14N_EXCLUSIVE: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
pub const C14N_EXCLUSIVE_COMMENTS: &str = "http://www.w3.org/2001/10/xml-exc-c14n#WithComments";

impl C14n {
    /// The method an algorithm URI names, and whether it keeps comments.
    pub fn from_uri(uri: &str) -> Option<(C14n, bool)> {
        match uri {
            C14N_INCLUSIVE => Some((C14n::Inclusive, false)),
            C14N_INCLUSIVE_COMMENTS => Some((C14n::Inclusive, true)),
            C14N_EXCLUSIVE => Some((C14n::Exclusive, false)),
            C14N_EXCLUSIVE_COMMENTS => Some((C14n::Exclusive, true)),
            _ => None,
        }
    }
}

/// How to canonicalize one subtree.
pub struct C14nOpts<'a> {
    pub method: C14n,
    pub comments: bool,
    /// Exclusive only: prefixes treated as in the inclusive method
    /// (`InclusiveNamespaces PrefixList`, `#default` for the default one).
    pub inclusive_prefixes: &'a [String],
    /// An element left out, with everything in it (the enveloped signature).
    pub skip: Option<*const Elem>,
}

/// The namespaces in scope at `path` (child element indexes from the root),
/// as a parser reading the written document would see them.
pub fn scope_at(root: &Elem, path: &[usize]) -> Scope {
    let mut scope = Scope::new();
    let mut e = root;
    apply_decls(e, &mut scope);
    for &i in path {
        let Some(Node::Elem(c)) = e.children.get(i) else { break };
        e = c;
        apply_decls(e, &mut scope);
    }
    scope
}

fn apply_decls(e: &Elem, scope: &mut Scope) {
    for (p, u) in &e.decls {
        if u.is_empty() {
            scope.remove(p);
        } else {
            scope.insert(p.clone(), u.clone());
        }
    }
}

/// The canonical bytes of `e`, which sits where `scope` (the namespaces in
/// scope at `e`, its own declarations included) says.
pub fn canonicalize(e: &Elem, scope: &Scope, opts: &C14nOpts) -> String {
    let mut out = String::new();
    c14n_elem(e, scope, &Scope::new(), true, opts, &mut out);
    out
}

fn visibly_used(e: &Elem) -> Vec<String> {
    let mut v = vec![e.prefix.clone()];
    for a in &e.attrs {
        if !a.prefix.is_empty() && a.prefix != "xml" {
            v.push(a.prefix.clone());
        }
    }
    v
}

fn c14n_elem(e: &Elem, scope: &Scope, rendered: &Scope, apex: bool, opts: &C14nOpts, out: &mut String) {
    // What this element's namespaces are, as a parser sees them here.
    let mut ns_out: Vec<(String, String)> = vec![];
    let mut now_rendered = rendered.clone();
    match opts.method {
        C14n::Inclusive => {
            for (p, u) in scope {
                if rendered.get(p) != Some(u) {
                    ns_out.push((p.clone(), u.clone()));
                }
            }
            // An empty default namespace, when an output ancestor set one.
            if !scope.contains_key("") && rendered.get("").is_some_and(|u| !u.is_empty()) {
                ns_out.push((String::new(), String::new()));
            }
            let _ = apex;
        }
        C14n::Exclusive => {
            let mut want: Vec<String> = visibly_used(e);
            for p in opts.inclusive_prefixes {
                let p = if p == "#default" { String::new() } else { p.clone() };
                if scope.contains_key(&p) {
                    want.push(p);
                }
            }
            want.sort();
            want.dedup();
            for p in want {
                match scope.get(&p) {
                    Some(u) => {
                        if rendered.get(&p) != Some(u) {
                            ns_out.push((p, u.clone()));
                        }
                    }
                    None if p.is_empty() => {
                        if rendered.get("").is_some_and(|u| !u.is_empty()) {
                            ns_out.push((String::new(), String::new()));
                        }
                    }
                    None => {}
                }
            }
        }
    }
    ns_out.sort_by(|a, b| a.0.cmp(&b.0));
    for (p, u) in &ns_out {
        now_rendered.insert(p.clone(), u.clone());
    }
    out.push('<');
    out.push_str(&qname(&e.prefix, &e.local));
    for (p, u) in &ns_out {
        out.push_str(if p.is_empty() { " xmlns" } else { " xmlns:" });
        out.push_str(p);
        out.push_str("=\"");
        esc_attr(u, out);
        out.push('"');
    }
    let mut attrs: Vec<&Attr> = e.attrs.iter().collect();
    attrs.sort_by(|a, b| (a.ns.as_str(), a.local.as_str()).cmp(&(b.ns.as_str(), b.local.as_str())));
    for a in attrs {
        out.push(' ');
        out.push_str(&qname(&a.prefix, &a.local));
        out.push_str("=\"");
        esc_attr(&a.value, out);
        out.push('"');
    }
    out.push('>');
    for c in &e.children {
        match c {
            Node::Elem(ce) => {
                if opts.skip.is_some_and(|s| std::ptr::eq(s, ce)) {
                    continue;
                }
                let mut cs = scope.clone();
                apply_decls(ce, &mut cs);
                c14n_elem(ce, &cs, &now_rendered, false, opts, out);
            }
            Node::Text(t) => esc_text(t, out),
            Node::Comment(t) => {
                if opts.comments {
                    out.push_str("<!--");
                    out.push_str(t);
                    out.push_str("-->");
                }
            }
            Node::Pi { target, value } => write_pi(target, value.as_deref(), out),
        }
    }
    out.push_str("</");
    out.push_str(&qname(&e.prefix, &e.local));
    out.push('>');
}

/* ---------- finding and changing ---------- */

impl Elem {
    pub fn new(prefix: &str, local: &str, ns: &str) -> Elem {
        Elem { prefix: prefix.into(), local: local.into(), ns: ns.into(), ..Default::default() }
    }

    pub fn is(&self, ns: &str, local: &str) -> bool {
        self.ns == ns && self.local == local
    }

    pub fn attr(&self, local: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.local == local && a.ns.is_empty()).map(|a| a.value.as_str())
    }

    pub fn set_attr(&mut self, local: &str, value: &str) {
        match self.attrs.iter_mut().find(|a| a.local == local && a.ns.is_empty()) {
            Some(a) => a.value = value.to_string(),
            None => self.attrs.push(Attr { prefix: String::new(), local: local.into(), ns: String::new(), value: value.into() }),
        }
    }

    /// The SAML or signature id of this element: `ID`, `AssertionID` or `Id`.
    pub fn id(&self) -> Option<&str> {
        self.attr("ID").or_else(|| self.attr("AssertionID")).or_else(|| self.attr("Id"))
    }

    pub fn elems(&self) -> impl Iterator<Item = &Elem> {
        self.children.iter().filter_map(|c| if let Node::Elem(e) = c { Some(e) } else { None })
    }

    pub fn child(&self, ns: &str, local: &str) -> Option<&Elem> {
        self.elems().find(|e| e.is(ns, local))
    }

    pub fn child_mut(&mut self, ns: &str, local: &str) -> Option<&mut Elem> {
        self.children.iter_mut().find_map(|c| match c {
            Node::Elem(e) if e.is(ns, local) => Some(e),
            _ => None,
        })
    }

    /// The index in `children` of the first child element named so.
    pub fn child_index(&self, ns: &str, local: &str) -> Option<usize> {
        self.children.iter().position(|c| matches!(c, Node::Elem(e) if e.is(ns, local)))
    }

    /// All text inside, comments left out.
    pub fn text(&self) -> String {
        let mut s = String::new();
        for c in &self.children {
            match c {
                Node::Text(t) => s.push_str(t),
                Node::Elem(e) => s.push_str(&e.text()),
                _ => {}
            }
        }
        s
    }

    pub fn set_text(&mut self, t: &str) {
        self.children = vec![Node::Text(t.to_string())];
    }

    /// The first element at or under this one, depth first, with its path
    /// of child indexes from here.
    pub fn find_path(&self, pred: &dyn Fn(&Elem) -> bool) -> Option<Vec<usize>> {
        if pred(self) {
            return Some(vec![]);
        }
        for (i, c) in self.children.iter().enumerate() {
            if let Node::Elem(e) = c
                && let Some(mut p) = e.find_path(pred)
            {
                p.insert(0, i);
                return Some(p);
            }
        }
        None
    }

    /// Every element at or under this one, depth first, with its path.
    pub fn all_paths(&self, pred: &dyn Fn(&Elem) -> bool) -> Vec<Vec<usize>> {
        let mut found = vec![];
        self.collect_paths(pred, &mut vec![], &mut found);
        found
    }

    fn collect_paths(&self, pred: &dyn Fn(&Elem) -> bool, here: &mut Vec<usize>, found: &mut Vec<Vec<usize>>) {
        if pred(self) {
            found.push(here.clone());
        }
        for (i, c) in self.children.iter().enumerate() {
            if let Node::Elem(e) = c {
                here.push(i);
                e.collect_paths(pred, here, found);
                here.pop();
            }
        }
    }

    pub fn at(&self, path: &[usize]) -> Option<&Elem> {
        let mut e = self;
        for &i in path {
            match e.children.get(i) {
                Some(Node::Elem(c)) => e = c,
                _ => return None,
            }
        }
        Some(e)
    }

    pub fn at_mut(&mut self, path: &[usize]) -> Option<&mut Elem> {
        let mut e = self;
        for &i in path {
            match e.children.get_mut(i) {
                Some(Node::Elem(c)) => e = c,
                _ => return None,
            }
        }
        Some(e)
    }

    /// Takes out every element under this one that `pred` picks.
    pub fn remove_all(&mut self, pred: &dyn Fn(&Elem) -> bool) -> usize {
        let before = self.children.len();
        self.children.retain(|c| !matches!(c, Node::Elem(e) if pred(e)));
        let mut n = before - self.children.len();
        for c in &mut self.children {
            if let Node::Elem(e) = c {
                n += e.remove_all(pred);
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(m: C14n) -> C14nOpts<'static> {
        C14nOpts { method: m, comments: false, inclusive_prefixes: &[], skip: None }
    }

    #[test]
    fn writes_back_what_it_read() {
        let src = r#"<?xml version="1.0"?><a:R xmlns:a="urn:a" xmlns:b="urn:b" ID="x&amp;1"><b:I b:k="v">t &lt; u</b:I><!-- c --><a:E/></a:R>"#;
        let d = Doc::parse(src).unwrap();
        let back = d.to_xml();
        assert_eq!(Doc::parse(&back).unwrap(), d);
        assert!(back.contains(r#"<b:I b:k="v">t &lt; u</b:I>"#), "{back}");
    }

    #[test]
    fn refuses_a_dtd() {
        let e = Doc::parse(r#"<!DOCTYPE a [<!ENTITY x "y">]><a>&x;</a>"#).unwrap_err();
        assert!(e.contains("DTD"), "{e}");
    }

    #[test]
    fn a_moved_subtree_keeps_its_namespaces() {
        let d = Doc::parse(r#"<r xmlns:p="urn:one"><p:x/><q xmlns:p="urn:two"/></r>"#).unwrap();
        let mut root = d.root.clone();
        let x = root.elems().next().unwrap().clone();
        root.at_mut(&[1]).unwrap().children.push(Node::Elem(x));
        let back = Doc { decl: false, root }.to_xml();
        let again = Doc::parse(&back).unwrap();
        let moved = again.root.at(&[1, 0]).unwrap();
        assert_eq!(moved.ns, "urn:one", "{back}");
    }

    #[test]
    fn exclusive_c14n_renders_only_used_namespaces() {
        let d = Doc::parse(r#"<r xmlns:a="urn:a" xmlns:b="urn:b"><a:x z="2" b:y="1" a="3">hi</a:x></r>"#).unwrap();
        let x = d.root.at(&[0]).unwrap();
        let sc = scope_at(&d.root, &[0]);
        assert_eq!(canonicalize(x, &sc, &opts(C14n::Exclusive)), r#"<a:x xmlns:a="urn:a" xmlns:b="urn:b" a="3" z="2" b:y="1">hi</a:x>"#);
        // Inclusive renders every namespace in scope at the apex.
        assert_eq!(canonicalize(x, &sc, &opts(C14n::Inclusive)), r#"<a:x xmlns:a="urn:a" xmlns:b="urn:b" a="3" z="2" b:y="1">hi</a:x>"#);
        let d = Doc::parse(r#"<r xmlns:a="urn:a" xmlns:c="urn:c"><a:x><a:y/></a:x></r>"#).unwrap();
        let x = d.root.at(&[0]).unwrap();
        let sc = scope_at(&d.root, &[0]);
        assert_eq!(canonicalize(x, &sc, &opts(C14n::Exclusive)), r#"<a:x xmlns:a="urn:a"><a:y></a:y></a:x>"#);
        assert_eq!(canonicalize(x, &sc, &opts(C14n::Inclusive)), r#"<a:x xmlns:a="urn:a" xmlns:c="urn:c"><a:y></a:y></a:x>"#);
        let keep = vec!["c".to_string()];
        let o = C14nOpts { inclusive_prefixes: &keep, ..opts(C14n::Exclusive) };
        assert_eq!(canonicalize(x, &sc, &o), r#"<a:x xmlns:a="urn:a" xmlns:c="urn:c"><a:y></a:y></a:x>"#);
    }

    #[test]
    fn c14n_drops_comments_and_escapes() {
        let d = Doc::parse("<r a=\"x&#10;y\">a<!--c-->&gt;b<![CDATA[<z>]]></r>").unwrap();
        assert_eq!(canonicalize(&d.root, &Scope::new(), &opts(C14n::Exclusive)), "<r a=\"x&#xA;y\">a&gt;b&lt;z&gt;</r>");
    }
}
