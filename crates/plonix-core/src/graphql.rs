//! GraphQL: reading the operations in captured traffic, and the schema
//! behind them.
//!
//! Everything here is passive. It parses requests and responses that were
//! already captured, a schema file the user hands over, or the answer to a
//! schema request the user chose to send (see `api/graphql.rs`). It never
//! sends anything itself.
//!
//! - [`requests_in`] finds the GraphQL operations in one exchange: a JSON
//!   body (one operation or a batch), an `application/graphql` body, or the
//!   query string of a GET.
//! - [`parse_document`] reads an operation document well enough to list its
//!   operations, variables and the fields each one selects.
//! - [`Schema`] is one shape for a schema however it was learned: from an
//!   introspection answer ([`Schema::from_introspection`]), from a schema
//!   file in the schema language ([`Schema::from_sdl`]), or pieced together
//!   from traffic ([`infer`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::Exchange;

/// The standard read-only schema request. It asks for every type with its
/// fields, arguments, input fields, enum values and interfaces.
pub const INTROSPECTION_QUERY: &str = "query IntrospectionQuery { __schema { queryType { name } mutationType { name } subscriptionType { name } types { ...FullType } } }
fragment FullType on __Type { kind name description fields(includeDeprecated: true) { name args { ...InputValue } type { ...TypeRef } isDeprecated } inputFields { ...InputValue } interfaces { ...TypeRef } enumValues(includeDeprecated: true) { name } possibleTypes { ...TypeRef } }
fragment InputValue on __InputValue { name type { ...TypeRef } defaultValue }
fragment TypeRef on __Type { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } } } } }";

/// Deepest selection followed when reading a document, so a hostile or
/// enormous query cannot make the reader recurse without end.
const MAX_DEPTH: usize = 40;
/// Most tokens read from one document.
const MAX_TOKENS: usize = 200_000;

/* ---------------------------------------------------------------------
   Lexing
   --------------------------------------------------------------------- */

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Name(String),
    Var(String),
    Str(String),
    Num(String),
    Punct(char),
    Spread,
}

fn lex(src: &str) -> Vec<Tok> {
    let b: Vec<char> = src.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() && out.len() < MAX_TOKENS {
        let c = b[i];
        if c.is_whitespace() || c == ',' || c == '\u{feff}' {
            i += 1;
        } else if c == '#' {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if c == '.' && b.get(i + 1) == Some(&'.') && b.get(i + 2) == Some(&'.') {
            out.push(Tok::Spread);
            i += 3;
        } else if c == '"' {
            if b.get(i + 1) == Some(&'"') && b.get(i + 2) == Some(&'"') {
                // A block string: runs to the next unescaped """.
                i += 3;
                let start = i;
                while i < b.len() && !(b[i] == '"' && b.get(i + 1) == Some(&'"') && b.get(i + 2) == Some(&'"') && b[i - 1] != '\\') {
                    i += 1;
                }
                out.push(Tok::Str(b[start..i.min(b.len())].iter().collect()));
                i += 3;
            } else {
                i += 1;
                let mut s = String::new();
                while i < b.len() && b[i] != '"' && b[i] != '\n' {
                    if b[i] == '\\' && i + 1 < b.len() {
                        s.push(b[i + 1]);
                        i += 2;
                    } else {
                        s.push(b[i]);
                        i += 1;
                    }
                }
                out.push(Tok::Str(s));
                i += 1;
            }
        } else if c == '$' {
            i += 1;
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == '_') {
                i += 1;
            }
            out.push(Tok::Var(b[start..i].iter().collect()));
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == '_') {
                i += 1;
            }
            out.push(Tok::Name(b[start..i].iter().collect()));
        } else if c.is_ascii_digit() || c == '-' {
            let start = i;
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == '.' || b[i] == '+' || b[i] == '-') {
                i += 1;
            }
            out.push(Tok::Num(b[start..i].iter().collect()));
        } else {
            out.push(Tok::Punct(c));
            i += 1;
        }
    }
    out
}

struct Cursor {
    toks: Vec<Tok>,
    at: usize,
}

impl Cursor {
    fn new(src: &str) -> Self {
        Self { toks: lex(src), at: 0 }
    }
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at)
    }
    fn peek_at(&self, n: usize) -> Option<&Tok> {
        self.toks.get(self.at + n)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.at).cloned();
        if t.is_some() {
            self.at += 1;
        }
        t
    }
    fn is(&self, c: char) -> bool {
        self.peek() == Some(&Tok::Punct(c))
    }
    fn eat(&mut self, c: char) -> bool {
        if self.is(c) {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn name(&mut self) -> Option<String> {
        match self.peek() {
            Some(Tok::Name(n)) => {
                let n = n.clone();
                self.at += 1;
                Some(n)
            }
            _ => None,
        }
    }
    fn is_name(&self, word: &str) -> bool {
        matches!(self.peek(), Some(Tok::Name(n)) if n == word)
    }
    fn done(&self) -> bool {
        self.at >= self.toks.len()
    }
    /// Skips one value (a literal, a variable, a list or an object) and
    /// returns it as compact text.
    fn value(&mut self, depth: usize) -> String {
        match self.next() {
            Some(Tok::Var(v)) => format!("${v}"),
            Some(Tok::Str(s)) => serde_json::to_string(&s).unwrap_or_default(),
            Some(Tok::Num(n)) => n,
            Some(Tok::Name(n)) => n,
            Some(Tok::Punct('[')) => {
                let mut items = vec![];
                while !self.done() && !self.eat(']') && depth < MAX_DEPTH {
                    items.push(self.value(depth + 1));
                }
                format!("[{}]", items.join(", "))
            }
            Some(Tok::Punct('{')) => {
                let mut items = vec![];
                while !self.done() && !self.eat('}') && depth < MAX_DEPTH {
                    let Some(k) = self.name() else {
                        self.next();
                        continue;
                    };
                    self.eat(':');
                    items.push(format!("{k}: {}", self.value(depth + 1)));
                }
                format!("{{{}}}", items.join(", "))
            }
            _ => String::new(),
        }
    }
    /// Skips any `@directive(args)`.
    fn directives(&mut self) {
        while self.eat('@') {
            self.name();
            if self.is('(') {
                self.args(0);
            }
        }
    }
    /// Reads `(name: value, ...)`.
    fn args(&mut self, depth: usize) -> Vec<(String, String)> {
        let mut out = vec![];
        if !self.eat('(') {
            return out;
        }
        while !self.done() && !self.eat(')') {
            let Some(k) = self.name() else {
                self.next();
                continue;
            };
            self.eat(':');
            out.push((k, self.value(depth + 1)));
        }
        out
    }
    /// Reads a type reference such as `[Order!]!` as text.
    fn type_ref(&mut self) -> String {
        if self.eat('[') {
            let inner = self.type_ref();
            self.eat(']');
            let bang = if self.eat('!') { "!" } else { "" };
            return format!("[{inner}]{bang}");
        }
        let n = self.name().unwrap_or_default();
        if self.eat('!') { format!("{n}!") } else { n }
    }
}

/* ---------------------------------------------------------------------
   Operation documents
   --------------------------------------------------------------------- */

/// One field in a selection, or an inline fragment (`on` set, `name` empty).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Selection {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Arguments, with each value as written (`$id`, `"x"`, `7`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Selection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Operation {
    /// `query`, `mutation` or `subscription`.
    pub kind: String,
    pub name: Option<String>,
    /// Declared variables and their types.
    pub variables: Vec<(String, String)>,
    pub selections: Vec<Selection>,
}

impl Operation {
    /// The names of the top-level fields, in order, without repeats.
    pub fn root_fields(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = vec![];
        fn walk(sels: &[Selection], seen: &mut BTreeSet<String>, out: &mut Vec<String>) {
            for s in sels {
                if s.name.is_empty() {
                    walk(&s.children, seen, out);
                } else if seen.insert(s.name.clone()) {
                    out.push(s.name.clone());
                }
            }
        }
        walk(&self.selections, &mut seen, &mut out);
        out
    }
}

/// Reads an operation document: its operations, with fragment spreads
/// replaced by the fragment's fields. Errors when it holds no operation.
pub fn parse_document(src: &str) -> Result<Vec<Operation>, String> {
    let mut c = Cursor::new(src);
    let mut ops = vec![];
    let mut fragments: HashMap<String, (String, Vec<Selection>)> = HashMap::new();
    while !c.done() {
        if c.is('{') {
            ops.push(Operation { kind: "query".into(), name: None, variables: vec![], selections: selection_set(&mut c, 0) });
            continue;
        }
        match c.name().as_deref() {
            Some(kind @ ("query" | "mutation" | "subscription")) => {
                let kind = kind.to_string();
                let name = c.name();
                let mut variables = vec![];
                if c.eat('(') {
                    while !c.done() && !c.eat(')') {
                        match c.next() {
                            Some(Tok::Var(v)) => {
                                c.eat(':');
                                let ty = c.type_ref();
                                if c.eat('=') {
                                    c.value(0);
                                }
                                c.directives();
                                variables.push((v, ty));
                            }
                            Some(_) => {}
                            None => break,
                        }
                    }
                }
                c.directives();
                if !c.is('{') {
                    return Err(format!("expected {{ after {kind}"));
                }
                ops.push(Operation { kind, name, variables, selections: selection_set(&mut c, 0) });
            }
            Some("fragment") => {
                let name = c.name().unwrap_or_default();
                let on = if c.is_name("on") {
                    c.next();
                    c.name().unwrap_or_default()
                } else {
                    String::new()
                };
                c.directives();
                let sels = selection_set(&mut c, 0);
                fragments.insert(name, (on, sels));
            }
            _ => return Err("not a GraphQL operation".into()),
        }
    }
    if ops.is_empty() {
        return Err("no operation in the document".into());
    }
    for op in &mut ops {
        op.selections = expand(&op.selections, &fragments, 0);
    }
    Ok(ops)
}

/// Reads `{ ... }`. Fragment spreads come back as a selection named
/// `...Name`, expanded later.
fn selection_set(c: &mut Cursor, depth: usize) -> Vec<Selection> {
    let mut out = vec![];
    if !c.eat('{') {
        return out;
    }
    if depth > MAX_DEPTH {
        // Too deep to follow: skip to the matching close.
        let mut open = 1;
        while open > 0 {
            match c.next() {
                Some(Tok::Punct('{')) => open += 1,
                Some(Tok::Punct('}')) => open -= 1,
                Some(_) => {}
                None => break,
            }
        }
        return out;
    }
    while !c.done() && !c.eat('}') {
        if c.peek() == Some(&Tok::Spread) {
            c.next();
            if c.is_name("on") {
                c.next();
                let on = c.name();
                c.directives();
                out.push(Selection { on, children: selection_set(c, depth + 1), ..Default::default() });
            } else if c.is('{') || c.is('@') {
                c.directives();
                out.push(Selection { children: selection_set(c, depth + 1), ..Default::default() });
            } else if let Some(n) = c.name() {
                c.directives();
                out.push(Selection { name: format!("...{n}"), ..Default::default() });
            }
            continue;
        }
        let Some(first) = c.name() else {
            c.next();
            continue;
        };
        let (alias, name) = if c.is(':') && matches!(c.peek_at(1), Some(Tok::Name(_))) {
            c.next();
            (Some(first), c.name().unwrap_or_default())
        } else {
            (None, first)
        };
        let args = c.args(depth);
        c.directives();
        let children = if c.is('{') { selection_set(c, depth + 1) } else { vec![] };
        out.push(Selection { name, alias, args, on: None, children });
    }
    out
}

fn expand(sels: &[Selection], frags: &HashMap<String, (String, Vec<Selection>)>, depth: usize) -> Vec<Selection> {
    let mut out = vec![];
    for s in sels {
        if let Some(f) = s.name.strip_prefix("...") {
            if let Some((on, inner)) = frags.get(f)
                && depth < MAX_DEPTH
            {
                out.push(Selection { on: Some(on.clone()).filter(|o| !o.is_empty()), children: expand(inner, frags, depth + 1), ..Default::default() });
            }
            continue;
        }
        let mut s = s.clone();
        s.children = if depth < MAX_DEPTH { expand(&s.children, frags, depth + 1) } else { vec![] };
        out.push(s);
    }
    out
}

/* ---------------------------------------------------------------------
   Finding operations in an exchange
   --------------------------------------------------------------------- */

/// One GraphQL request in an exchange (a batch holds several).
#[derive(Debug, Clone, Serialize)]
pub struct Request {
    pub query: Option<String>,
    pub operation_name: Option<String>,
    pub variables: Value,
    /// The stored-query hash, for a request that sends only that.
    pub persisted: Option<String>,
    /// Its place in a batch, or 0.
    pub index: usize,
    /// How many requests the exchange carried.
    pub batch: usize,
}

impl Request {
    /// The operation this request runs: the one named, else the only one.
    pub fn operation(&self) -> Option<Operation> {
        let ops = parse_document(self.query.as_deref()?).ok()?;
        match &self.operation_name {
            Some(n) => ops.into_iter().find(|o| o.name.as_deref() == Some(n.as_str())),
            None => ops.into_iter().next(),
        }
    }
}

/// Whether a path names a GraphQL endpoint.
pub fn graphql_path(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.contains("graphql") || p.split('/').any(|seg| seg == "gql")
}

fn one_request(v: &Value, index: usize, batch: usize) -> Option<Request> {
    let o = v.as_object()?;
    let query = o.get("query").and_then(|q| q.as_str()).map(str::to_string);
    let persisted = o.get("extensions").and_then(|e| e.get("persistedQuery")).and_then(|p| p.get("sha256Hash")).and_then(|h| h.as_str()).map(str::to_string);
    if query.is_none() && persisted.is_none() {
        return None;
    }
    if let Some(q) = &query
        && parse_document(q).is_err()
    {
        return None;
    }
    let variables = match o.get("variables") {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
        Some(v) => v.clone(),
        None => Value::Null,
    };
    Some(Request { query, operation_name: o.get("operationName").and_then(|n| n.as_str()).map(str::to_string), variables, persisted, index, batch })
}

/// The GraphQL requests an exchange carries; empty when it is not GraphQL.
pub fn requests_in(ex: &Exchange) -> Vec<Request> {
    let ctype = ex.req_headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.to_ascii_lowercase()).unwrap_or_default();
    let body = crate::codec::decode_body(&ex.req_headers, &ex.req_body);
    if !body.is_empty() {
        if ctype.contains("application/graphql") {
            let q = String::from_utf8_lossy(&body).into_owned();
            if parse_document(&q).is_ok() {
                return vec![Request { query: Some(q), operation_name: None, variables: Value::Null, persisted: None, index: 0, batch: 1 }];
            }
            return vec![];
        }
        let first = body.iter().find(|b| !b.is_ascii_whitespace());
        if matches!(first, Some(b'{') | Some(b'[')) {
            let Ok(v) = serde_json::from_slice::<Value>(&body) else { return vec![] };
            return match &v {
                Value::Array(items) => {
                    let n = items.len();
                    items.iter().enumerate().filter_map(|(i, it)| one_request(it, i, n)).collect()
                }
                _ => one_request(&v, 0, 1).into_iter().collect(),
            };
        }
    }
    if !ex.query.is_empty() && (ex.method.eq_ignore_ascii_case("GET") || body.is_empty()) {
        let mut o = serde_json::Map::new();
        for pair in ex.query.split('&') {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let v = crate::insight::percent_decode(&v.replace('+', " "));
            match k {
                "query" | "operationName" => {
                    o.insert(k.into(), Value::String(v));
                }
                "variables" | "extensions" => {
                    o.insert(k.into(), serde_json::from_str(&v).unwrap_or(Value::Null));
                }
                _ => {}
            }
        }
        return one_request(&Value::Object(o), 0, 1).into_iter().collect();
    }
    vec![]
}

/* ---------------------------------------------------------------------
   Schemas
   --------------------------------------------------------------------- */

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Arg {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Field {
    pub name: String,
    /// The type as written, such as `[Order!]!`; empty when not known.
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<Arg>,
    /// For a schema pieced together from traffic: learned from an error
    /// message that suggested it, not from a request that used it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hinted: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Type {
    pub name: String,
    /// OBJECT, INPUT_OBJECT, INTERFACE, UNION, ENUM or SCALAR.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Field>,
    /// Enum values, or the members of a union.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Schema {
    pub query_type: Option<String>,
    pub mutation_type: Option<String>,
    pub subscription_type: Option<String>,
    pub types: Vec<Type>,
}

const BUILTIN_SCALARS: &[&str] = &["String", "Int", "Float", "Boolean", "ID"];

/// A type reference without its list brackets and `!`.
pub fn named(ty: &str) -> &str {
    ty.trim_matches(|c| c == '[' || c == ']' || c == '!')
}

impl Schema {
    pub fn get(&self, name: &str) -> Option<&Type> {
        self.types.iter().find(|t| t.name == name)
    }

    fn get_mut(&mut self, name: &str, kind: &str) -> &mut Type {
        if let Some(i) = self.types.iter().position(|t| t.name == name) {
            return &mut self.types[i];
        }
        self.types.push(Type { name: name.into(), kind: kind.into(), ..Default::default() });
        self.types.last_mut().unwrap()
    }

    /// The root type for an operation kind.
    pub fn root(&self, kind: &str) -> Option<&str> {
        match kind {
            "query" => self.query_type.as_deref(),
            "mutation" => self.mutation_type.as_deref(),
            "subscription" => self.subscription_type.as_deref(),
            _ => None,
        }
    }

    /// Fields across all types, for a quick size.
    pub fn field_count(&self) -> usize {
        self.types.iter().filter(|t| !t.name.starts_with("__")).map(|t| t.fields.len()).sum()
    }

    /// Reads an introspection answer: `{"data":{"__schema":…}}`,
    /// `{"__schema":…}` or the `__schema` object itself.
    pub fn from_introspection(v: &Value) -> Result<Self, String> {
        let s = v.get("data").and_then(|d| d.get("__schema")).or_else(|| v.get("__schema")).unwrap_or(v);
        let Some(types) = s.get("types").and_then(|t| t.as_array()) else {
            return Err("no types in the schema answer".into());
        };
        let root = |k: &str| s.get(k).and_then(|t| t.get("name")).and_then(|n| n.as_str()).map(str::to_string);
        let mut out = Schema { query_type: root("queryType"), mutation_type: root("mutationType"), subscription_type: root("subscriptionType"), types: vec![] };
        for t in types {
            let Some(name) = t.get("name").and_then(|n| n.as_str()) else { continue };
            let kind = t.get("kind").and_then(|k| k.as_str()).unwrap_or("OBJECT").to_string();
            let fields_of = |key: &str| -> Vec<Field> {
                t.get(key)
                    .and_then(|f| f.as_array())
                    .map(|fs| {
                        fs.iter()
                            .filter_map(|f| {
                                Some(Field {
                                    name: f.get("name")?.as_str()?.to_string(),
                                    ty: type_ref_text(f.get("type")),
                                    args: f
                                        .get("args")
                                        .and_then(|a| a.as_array())
                                        .map(|a| a.iter().filter_map(|a| Some(Arg { name: a.get("name")?.as_str()?.to_string(), ty: type_ref_text(a.get("type")) })).collect())
                                        .unwrap_or_default(),
                                    hinted: false,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let mut fields = fields_of("fields");
            if fields.is_empty() {
                fields = fields_of("inputFields");
            }
            let mut values: Vec<String> = t
                .get("enumValues")
                .and_then(|e| e.as_array())
                .map(|e| e.iter().filter_map(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_string)).collect())
                .unwrap_or_default();
            if values.is_empty() {
                values = t
                    .get("possibleTypes")
                    .and_then(|e| e.as_array())
                    .map(|e| e.iter().filter_map(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_string)).collect())
                    .unwrap_or_default();
            }
            out.types.push(Type { name: name.to_string(), kind, fields, values });
        }
        if out.query_type.is_none() && out.get("Query").is_some() {
            out.query_type = Some("Query".into());
        }
        Ok(out)
    }

    /// Reads a schema written in the schema language (SDL).
    pub fn from_sdl(src: &str) -> Result<Self, String> {
        let mut c = Cursor::new(src);
        let mut out = Schema::default();
        let mut roots: Vec<(String, String)> = vec![];
        while !c.done() {
            // Descriptions are strings in front of a definition.
            if matches!(c.peek(), Some(Tok::Str(_))) {
                c.next();
                continue;
            }
            let Some(word) = c.name() else {
                c.next();
                continue;
            };
            let word = if word == "extend" { c.name().unwrap_or_default() } else { word };
            match word.as_str() {
                "schema" => {
                    c.directives();
                    if c.eat('{') {
                        while !c.done() && !c.eat('}') {
                            let Some(k) = c.name() else {
                                c.next();
                                continue;
                            };
                            c.eat(':');
                            roots.push((k, c.name().unwrap_or_default()));
                        }
                    }
                }
                "type" | "interface" | "input" => {
                    let name = c.name().ok_or("a type without a name")?;
                    if c.is_name("implements") {
                        c.next();
                        while c.eat('&') || matches!(c.peek(), Some(Tok::Name(_))) && !c.is('{') {
                            if c.name().is_none() {
                                break;
                            }
                        }
                    }
                    c.directives();
                    let kind = match word.as_str() {
                        "interface" => "INTERFACE",
                        "input" => "INPUT_OBJECT",
                        _ => "OBJECT",
                    };
                    let mut fields = vec![];
                    if c.eat('{') {
                        while !c.done() && !c.eat('}') {
                            if matches!(c.peek(), Some(Tok::Str(_))) {
                                c.next();
                                continue;
                            }
                            let Some(fname) = c.name() else {
                                c.next();
                                continue;
                            };
                            let mut args = vec![];
                            if c.eat('(') {
                                while !c.done() && !c.eat(')') {
                                    if matches!(c.peek(), Some(Tok::Str(_))) {
                                        c.next();
                                        continue;
                                    }
                                    let Some(an) = c.name() else {
                                        c.next();
                                        continue;
                                    };
                                    c.eat(':');
                                    let ty = c.type_ref();
                                    if c.eat('=') {
                                        c.value(0);
                                    }
                                    c.directives();
                                    args.push(Arg { name: an, ty });
                                }
                            }
                            c.eat(':');
                            let ty = c.type_ref();
                            if c.eat('=') {
                                c.value(0);
                            }
                            c.directives();
                            fields.push(Field { name: fname, ty, args, hinted: false });
                        }
                    }
                    let t = out.get_mut(&name, kind);
                    t.fields.extend(fields);
                }
                "enum" => {
                    let name = c.name().ok_or("an enum without a name")?;
                    c.directives();
                    let mut values = vec![];
                    if c.eat('{') {
                        while !c.done() && !c.eat('}') {
                            match c.next() {
                                Some(Tok::Name(v)) => {
                                    c.directives();
                                    values.push(v)
                                }
                                Some(_) => {}
                                None => break,
                            }
                        }
                    }
                    out.get_mut(&name, "ENUM").values.extend(values);
                }
                "union" => {
                    let name = c.name().ok_or("a union without a name")?;
                    c.directives();
                    let mut values = vec![];
                    if c.eat('=') {
                        c.eat('|');
                        while let Some(n) = c.name() {
                            values.push(n);
                            if !c.eat('|') {
                                break;
                            }
                        }
                    }
                    out.get_mut(&name, "UNION").values.extend(values);
                }
                "scalar" => {
                    let name = c.name().ok_or("a scalar without a name")?;
                    c.directives();
                    out.get_mut(&name, "SCALAR");
                }
                "directive" => {
                    // directive @name(args) on LOCATIONS
                    c.eat('@');
                    c.name();
                    if c.is('(') {
                        c.args(0);
                    }
                    c.name(); // repeatable or on
                    if c.is_name("on") {
                        c.next();
                    }
                    c.eat('|');
                    while let Some(Tok::Name(n)) = c.peek() {
                        if !n.chars().all(|ch| ch.is_ascii_uppercase() || ch == '_') {
                            break;
                        }
                        c.next();
                        c.eat('|');
                    }
                }
                _ => return Err(format!("not a schema: unexpected `{}`", crate::detect::clean(&word, 40))),
            }
        }
        for (k, v) in roots {
            match k.as_str() {
                "query" => out.query_type = Some(v),
                "mutation" => out.mutation_type = Some(v),
                "subscription" => out.subscription_type = Some(v),
                _ => {}
            }
        }
        for (slot, default) in [(&mut out.query_type, "Query"), (&mut out.mutation_type, "Mutation"), (&mut out.subscription_type, "Subscription")] {
            if slot.is_none() && out.types.iter().any(|t| t.name == default) {
                *slot = Some(default.into());
            }
        }
        if out.types.is_empty() {
            return Err("no types in the schema".into());
        }
        Ok(out)
    }

    /// Reads a schema file: an introspection answer in JSON, or SDL.
    pub fn from_file(text: &str) -> Result<Self, String> {
        let t = text.trim_start_matches('\u{feff}').trim_start();
        if t.starts_with('{') {
            let v: Value = serde_json::from_str(t).map_err(|e| format!("not valid JSON: {e}"))?;
            return Self::from_introspection(&v);
        }
        Self::from_sdl(t)
    }

    /// This schema as an introspection answer (`{"data":{"__schema":…}}`).
    pub fn to_introspection(&self) -> Value {
        let tref = |ty: &str| type_ref_json(ty, self);
        let mut types: Vec<Value> = self
            .types
            .iter()
            .map(|t| {
                let fields: Vec<Value> = t
                    .fields
                    .iter()
                    .map(|f| {
                        json!({ "name": f.name, "args": f.args.iter().map(|a| json!({ "name": a.name, "type": tref(&a.ty), "defaultValue": null })).collect::<Vec<_>>(),
                                "type": tref(&f.ty), "isDeprecated": false })
                    })
                    .collect();
                let input = t.kind == "INPUT_OBJECT";
                json!({
                    "kind": t.kind, "name": t.name, "description": null,
                    "fields": if input || t.kind == "ENUM" || t.kind == "SCALAR" || t.kind == "UNION" { Value::Null } else { json!(fields) },
                    "inputFields": if input { json!(t.fields.iter().map(|f| json!({ "name": f.name, "type": tref(&f.ty), "defaultValue": null })).collect::<Vec<_>>()) } else { Value::Null },
                    "interfaces": if t.kind == "OBJECT" { json!([]) } else { Value::Null },
                    "enumValues": if t.kind == "ENUM" { json!(t.values.iter().map(|v| json!({ "name": v })).collect::<Vec<_>>()) } else { Value::Null },
                    "possibleTypes": if t.kind == "UNION" { json!(t.values.iter().map(|v| json!({ "kind": "OBJECT", "name": v, "ofType": null })).collect::<Vec<_>>()) } else { Value::Null },
                })
            })
            .collect();
        for s in BUILTIN_SCALARS {
            if self.get(s).is_none() {
                types.push(json!({ "kind": "SCALAR", "name": s, "description": null, "fields": null, "inputFields": null, "interfaces": null, "enumValues": null, "possibleTypes": null }));
            }
        }
        let root = |n: &Option<String>| n.as_ref().map(|n| json!({ "name": n })).unwrap_or(Value::Null);
        json!({ "data": { "__schema": { "queryType": root(&self.query_type), "mutationType": root(&self.mutation_type), "subscriptionType": root(&self.subscription_type), "types": types } } })
    }
}

fn type_ref_text(v: Option<&Value>) -> String {
    let Some(v) = v else { return String::new() };
    match v.get("kind").and_then(|k| k.as_str()) {
        Some("NON_NULL") => format!("{}!", type_ref_text(v.get("ofType"))),
        Some("LIST") => format!("[{}]", type_ref_text(v.get("ofType"))),
        _ => v.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string(),
    }
}

fn type_ref_json(ty: &str, schema: &Schema) -> Value {
    if let Some(inner) = ty.strip_suffix('!') {
        return json!({ "kind": "NON_NULL", "name": null, "ofType": type_ref_json(inner, schema) });
    }
    if let Some(inner) = ty.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
        return json!({ "kind": "LIST", "name": null, "ofType": type_ref_json(inner, schema) });
    }
    let kind = schema.get(ty).map(|t| t.kind.as_str()).unwrap_or("SCALAR");
    json!({ "kind": kind, "name": ty, "ofType": null })
}

/* ---------------------------------------------------------------------
   Operations seen in traffic, by endpoint
   --------------------------------------------------------------------- */

/// One operation as seen across the traffic of an endpoint.
#[derive(Debug, Clone, Serialize)]
pub struct SeenOperation {
    /// What groups requests into this operation: its name, else its fields.
    pub key: String,
    pub kind: String,
    pub name: Option<String>,
    pub fields: Vec<String>,
    pub count: usize,
    /// Who sent it, as far as Plonix can tell (saved users, found sessions).
    pub users: Vec<String>,
    /// Sent with no session Plonix recognizes.
    pub unknown_sender: bool,
    pub last_id: i64,
    pub last_status: Option<u16>,
    /// The newest request's text and variables.
    pub query: Option<String>,
    pub variables: Value,
    pub persisted: bool,
    /// Sent inside a batch at least once.
    pub batched: bool,
    /// The newest exchanges that carried it, newest first.
    pub ids: Vec<i64>,
    /// The newest response had errors.
    pub errors: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Endpoint {
    pub url: String,
    pub host: String,
    pub count: usize,
    pub operations: Vec<SeenOperation>,
    /// The newest exchange sent to it, to copy headers from.
    pub sample_id: i64,
}

/// The endpoint URL an exchange went to (no query string).
pub fn endpoint_of(ex: &Exchange) -> String {
    ex.url()
}

/// Groups the GraphQL operations in `exchanges` (newest first) by endpoint.
/// `sender` names who sent an exchange, when known.
pub fn operations(exchanges: &[Exchange], sender: impl Fn(&Exchange) -> Option<String>) -> Vec<Endpoint> {
    let mut eps: Vec<Endpoint> = vec![];
    for ex in exchanges {
        let reqs = requests_in(ex);
        if reqs.is_empty() {
            continue;
        }
        let url = endpoint_of(ex);
        let at = match eps.iter().position(|e| e.url == url) {
            Some(i) => i,
            None => {
                eps.push(Endpoint { url: url.clone(), host: ex.host.clone(), count: 0, operations: vec![], sample_id: ex.id });
                eps.len() - 1
            }
        };
        let ep = &mut eps[at];
        ep.count += 1;
        let who = sender(ex);
        let resp = response_json(ex);
        for r in &reqs {
            let op = r.operation();
            let (kind, name, fields) = match &op {
                Some(o) => (o.kind.clone(), o.name.clone(), o.root_fields()),
                None => ("query".to_string(), r.operation_name.clone(), vec![]),
            };
            let Some(key) = op_key(&kind, name.as_deref(), &fields, r.persisted.as_deref()) else { continue };
            let errors = resp
                .as_ref()
                .map(|v| if r.batch > 1 { v.get(r.index).cloned().unwrap_or(Value::Null) } else { v.clone() })
                .is_some_and(|v| v.get("errors").and_then(|e| e.as_array()).is_some_and(|e| !e.is_empty()));
            let o = match ep.operations.iter().position(|o| o.key == key) {
                Some(i) => &mut ep.operations[i],
                None => {
                    ep.operations.push(SeenOperation {
                        key,
                        kind,
                        name,
                        fields,
                        count: 0,
                        users: vec![],
                        unknown_sender: false,
                        last_id: ex.id,
                        last_status: ex.status,
                        query: r.query.clone(),
                        variables: r.variables.clone(),
                        persisted: r.persisted.is_some() && r.query.is_none(),
                        batched: false,
                        ids: vec![],
                        errors,
                    });
                    ep.operations.last_mut().unwrap()
                }
            };
            o.count += 1;
            o.batched |= r.batch > 1;
            if o.ids.len() < 20 && !o.ids.contains(&ex.id) {
                o.ids.push(ex.id);
            }
            if o.query.is_none() && r.query.is_some() {
                o.query = r.query.clone();
                o.persisted = false;
            }
            match &who {
                Some(w) if !o.users.contains(w) => o.users.push(w.clone()),
                Some(_) => {}
                None => o.unknown_sender = true,
            }
        }
    }
    for ep in &mut eps {
        // Mutations first (they change data), then queries; busiest first.
        ep.operations.sort_by(|a, b| rank(&a.kind).cmp(&rank(&b.kind)).then(b.count.cmp(&a.count)).then(a.key.cmp(&b.key)));
    }
    eps.sort_by_key(|e| std::cmp::Reverse(e.count));
    eps
}

/// What groups requests into one operation: its name, else its fields, else
/// its stored-query hash.
fn op_key(kind: &str, name: Option<&str>, fields: &[String], persisted: Option<&str>) -> Option<String> {
    match (name, persisted) {
        (Some(n), _) => Some(format!("{kind}:{n}")),
        (None, _) if !fields.is_empty() => Some(format!("{kind}:{{{}}}", fields.join(","))),
        (None, Some(h)) => Some(format!("persisted:{}", &h[..h.len().min(16)])),
        _ => None,
    }
}

impl Request {
    /// The operation kind and the key that groups it (see [`SeenOperation::key`]).
    pub fn key(&self) -> Option<(String, String)> {
        let op = self.operation();
        let (kind, name, fields) = match &op {
            Some(o) => (o.kind.clone(), o.name.clone(), o.root_fields()),
            None => ("query".to_string(), self.operation_name.clone(), vec![]),
        };
        op_key(&kind, name.as_deref(), &fields, self.persisted.as_deref()).map(|k| (kind, k))
    }
}

/// A short fingerprint of a JSON value, to spot identical answers.
pub fn fingerprint(v: &Value) -> String {
    use sha2::Digest;
    let d = sha2::Sha256::digest(serde_json::to_vec(v).unwrap_or_default());
    d.iter().take(12).map(|b| format!("{b:02x}")).collect()
}

fn rank(kind: &str) -> u8 {
    match kind {
        "mutation" => 0,
        "query" => 1,
        _ => 2,
    }
}

pub fn response_json(ex: &Exchange) -> Option<Value> {
    if ex.resp_body.is_empty() {
        return None;
    }
    let body = crate::codec::decode_body(&ex.resp_headers, &ex.resp_body);
    serde_json::from_slice(&body).ok()
}

/* ---------------------------------------------------------------------
   A schema pieced together from traffic
   --------------------------------------------------------------------- */

/// Builds the part of a schema the traffic shows: every field a captured
/// request selected, typed from the response where one came back, plus
/// fields that error messages suggested ("Did you mean …?").
pub fn infer(exchanges: &[Exchange], endpoint: &str) -> Schema {
    let mut s = Schema::default();
    for ex in exchanges.iter().filter(|e| endpoint_of(e) == endpoint) {
        let reqs = requests_in(ex);
        let resp = response_json(ex);
        for r in &reqs {
            let Some(op) = r.operation() else { continue };
            let body = resp.as_ref().map(|v| if r.batch > 1 { v.get(r.index).cloned().unwrap_or(Value::Null) } else { v.clone() });
            let root = match op.kind.as_str() {
                "mutation" => "Mutation",
                "subscription" => "Subscription",
                _ => "Query",
            };
            match op.kind.as_str() {
                "mutation" => s.mutation_type = Some(root.into()),
                "subscription" => s.subscription_type = Some(root.into()),
                _ => s.query_type = Some(root.into()),
            }
            let vars: HashMap<&str, &str> = op.variables.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let data = body.as_ref().and_then(|b| b.get("data")).cloned().unwrap_or(Value::Null);
            learn(&mut s, root, &op.selections, &data, &vars, 0);
            if let Some(errs) = body.as_ref().and_then(|b| b.get("errors")).and_then(|e| e.as_array()) {
                for e in errs {
                    if let Some(m) = e.get("message").and_then(|m| m.as_str()) {
                        learn_from_error(&mut s, m);
                    }
                }
            }
        }
    }
    let roots = [s.query_type.clone(), s.mutation_type.clone(), s.subscription_type.clone()];
    let place = |name: &str| roots.iter().position(|r| r.as_deref() == Some(name)).unwrap_or(3);
    s.types.sort_by(|a, b| place(&a.name).cmp(&place(&b.name)).then(a.name.cmp(&b.name)));
    s
}

fn upper_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// A type name for the objects a field returns: what `__typename` said, else
/// the field's name, singular and capitalized.
fn object_type_name(field: &str, data: &Value) -> String {
    let first = match data {
        Value::Array(a) => a.iter().find(|v| v.is_object()),
        v => Some(v),
    };
    if let Some(t) = first.and_then(|v| v.get("__typename")).and_then(|t| t.as_str()) {
        return t.to_string();
    }
    let base = if field.len() > 3 && field.ends_with("ies") {
        format!("{}y", &field[..field.len() - 3])
    } else if field.len() > 2 && field.ends_with('s') && !field.ends_with("ss") {
        field[..field.len() - 1].to_string()
    } else {
        field.to_string()
    };
    upper_first(&base)
}

fn leaf_type(field: &str, v: &Value) -> String {
    let idish = field == "id" || field.ends_with("Id") || field.ends_with("_id") || field.ends_with("ID");
    match v {
        Value::Array(a) => match a.iter().find(|x| !x.is_null()) {
            Some(x) => format!("[{}]", leaf_type(field, x)),
            None => "[?]".into(),
        },
        Value::Bool(_) => "Boolean".into(),
        Value::Number(n) if idish && n.is_i64() => "ID".into(),
        Value::Number(n) if n.is_i64() || n.is_u64() => "Int".into(),
        Value::Number(_) => "Float".into(),
        Value::String(_) if idish => "ID".into(),
        Value::String(_) => "String".into(),
        _ => String::new(),
    }
}

fn literal_type(v: &str) -> String {
    if v.starts_with('"') {
        "String".into()
    } else if v == "true" || v == "false" {
        "Boolean".into()
    } else if v.starts_with('[') {
        "[?]".into()
    } else if v.starts_with('{') {
        "Input".into()
    } else if v.contains('.') && v.parse::<f64>().is_ok() {
        "Float".into()
    } else if v.parse::<i64>().is_ok() {
        "Int".into()
    } else {
        String::new()
    }
}

fn learn(s: &mut Schema, ty: &str, sels: &[Selection], data: &Value, vars: &HashMap<&str, &str>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for sel in sels {
        if sel.name.is_empty() {
            learn(s, sel.on.as_deref().unwrap_or(ty), &sel.children, data, vars, depth + 1);
            continue;
        }
        if sel.name.starts_with("__") {
            continue;
        }
        let key = sel.alias.as_deref().unwrap_or(&sel.name);
        let value = match data {
            Value::Array(a) => a.iter().find_map(|v| v.get(key)).cloned().unwrap_or(Value::Null),
            v => v.get(key).cloned().unwrap_or(Value::Null),
        };
        let args: Vec<Arg> = sel
            .args
            .iter()
            .map(|(k, v)| {
                let t = match v.strip_prefix('$') {
                    Some(var) => vars.get(var).map(|t| t.to_string()).unwrap_or_default(),
                    None => literal_type(v),
                };
                Arg { name: k.clone(), ty: t }
            })
            .collect();
        let child_ty = if sel.children.is_empty() {
            leaf_type(&sel.name, &value)
        } else {
            let n = object_type_name(&sel.name, &value);
            if value.is_array() { format!("[{n}]") } else { n }
        };
        {
            let t = s.get_mut(ty, "OBJECT");
            match t.fields.iter_mut().find(|f| f.name == sel.name) {
                Some(f) => {
                    if f.ty.is_empty() || f.ty.contains('?') {
                        f.ty = child_ty.clone();
                    }
                    f.hinted = false;
                    for a in args {
                        match f.args.iter_mut().find(|x| x.name == a.name) {
                            Some(x) if x.ty.is_empty() => x.ty = a.ty,
                            Some(_) => {}
                            None => f.args.push(a),
                        }
                    }
                }
                None => t.fields.push(Field { name: sel.name.clone(), ty: child_ty.clone(), args, hinted: false }),
            }
        }
        if !sel.children.is_empty() {
            let inner = named(&child_ty).to_string();
            if !inner.is_empty() {
                learn(s, &inner, &sel.children, &value, vars, depth + 1);
            }
        }
    }
}

/// `Cannot query field "prce" on type "Product". Did you mean "price"?`
/// teaches that Product has a field `price`.
fn learn_from_error(s: &mut Schema, msg: &str) {
    let Some(rest) = msg.split("on type \"").nth(1) else { return };
    let Some(ty) = rest.split('"').next() else { return };
    let Some(sugg) = msg.split("Did you mean").nth(1) else { return };
    let names: Vec<&str> = sugg.split('"').skip(1).step_by(2).filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).collect();
    if names.is_empty() || ty.is_empty() || !ty.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return;
    }
    let t = s.get_mut(ty, "OBJECT");
    for n in names {
        if !t.fields.iter().any(|f| f.name == n) {
            t.fields.push(Field { name: n.to_string(), ty: String::new(), args: vec![], hinted: true });
        }
    }
}

/// How often each `Type.field` of `schema` was selected by the operations
/// seen on an endpoint.
pub fn usage(schema: &Schema, exchanges: &[Exchange], endpoint: &str) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for ex in exchanges.iter().filter(|e| endpoint_of(e) == endpoint) {
        for r in requests_in(ex) {
            let Some(op) = r.operation() else { continue };
            let Some(root) = schema.root(&op.kind) else { continue };
            count(schema, root, &op.selections, &mut out, 0);
        }
    }
    out
}

fn count(schema: &Schema, ty: &str, sels: &[Selection], out: &mut BTreeMap<String, usize>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for sel in sels {
        if sel.name.is_empty() {
            count(schema, sel.on.as_deref().unwrap_or(ty), &sel.children, out, depth + 1);
            continue;
        }
        *out.entry(format!("{ty}.{}", sel.name)).or_default() += 1;
        if let Some(f) = schema.get(ty).and_then(|t| t.fields.iter().find(|f| f.name == sel.name)) {
            let inner = named(&f.ty).to_string();
            count(schema, &inner, &sel.children, out, depth + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Exchange;

    fn ex(id: i64, body: Value, resp: Value) -> Exchange {
        Exchange {
            id,
            scheme: "https".into(),
            host: "api.test".into(),
            port: 443,
            method: "POST".into(),
            path: "/graphql".into(),
            req_headers: vec![("Content-Type".into(), "application/json".into())],
            req_body: body.to_string().into_bytes(),
            status: Some(200),
            resp_headers: vec![("Content-Type".into(), "application/json".into())],
            resp_body: resp.to_string().into_bytes(),
            ..Default::default()
        }
    }

    #[test]
    fn reads_operations_variables_and_fragments() {
        let ops = parse_document(
            r#"query Order($id: ID!, $n: Int = 3) @cached { order(id: $id) { id ...Who items(first: $n) { name } } }
               fragment Who on Order { customer { email } }
               mutation { setRole(user: "u1", role: ADMIN) { ok } }"#,
        )
        .unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].name.as_deref(), Some("Order"));
        assert_eq!(ops[0].variables, vec![("id".into(), "ID!".into()), ("n".into(), "Int".into())]);
        assert_eq!(ops[0].root_fields(), vec!["order"]);
        let order = &ops[0].selections[0];
        assert_eq!(order.args, vec![("id".into(), "$id".into())]);
        assert_eq!(order.children[1].on.as_deref(), Some("Order"));
        assert_eq!(order.children[1].children[0].name, "customer");
        assert_eq!(ops[1].kind, "mutation");
        assert_eq!(ops[1].selections[0].args[1], ("role".into(), "ADMIN".into()));
        assert!(parse_document("hello world").is_err());
        assert!(parse_document("").is_err());
    }

    #[test]
    fn deep_or_broken_documents_do_not_hang() {
        let deep = "{a".to_string() + &"{a".repeat(5000) + &"}".repeat(5001);
        assert!(parse_document(&deep).is_ok());
        assert!(parse_document("query { a(b: {c: [1, {d: \"x\"}]}) {").is_ok());
    }

    #[test]
    fn finds_requests_in_bodies_batches_and_get() {
        let one = ex(1, json!({ "query": "query Me { me { id } }", "operationName": "Me", "variables": { "x": 1 } }), json!({}));
        let r = requests_in(&one);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].operation().unwrap().name.as_deref(), Some("Me"));
        let batch = ex(2, json!([{ "query": "{ a }" }, { "query": "{ b }" }]), json!([]));
        assert_eq!(requests_in(&batch).len(), 2);
        let persisted = ex(3, json!({ "operationName": "Feed", "extensions": { "persistedQuery": { "version": 1, "sha256Hash": "abc123" } } }), json!({}));
        assert_eq!(requests_in(&persisted)[0].persisted.as_deref(), Some("abc123"));
        let mut get = ex(4, json!(null), json!({}));
        get.method = "GET".into();
        get.req_body.clear();
        get.query = "query=%7B%20me%20%7B%20id%20%7D%20%7D&variables=%7B%7D".into();
        assert_eq!(requests_in(&get)[0].operation().unwrap().root_fields(), vec!["me"]);
        let not = ex(5, json!({ "query": "red shoes" }), json!({}));
        assert!(requests_in(&not).is_empty());
    }

    const SDL: &str = r#"
        """The root"""
        schema { query: Root mutation: Mut }
        type Root { me: User order(id: ID!): Order }
        type Mut { setRole(userId: ID!, role: Role!): User }
        type User implements Node & Thing @key(fields: "id") { id: ID! email: String role: Role }
        type Order { id: ID! "who" owner: User items(first: Int = 10): [Item!]! }
        type Item { name: String }
        interface Node { id: ID! }
        interface Thing { id: ID! }
        enum Role { CUSTOMER ADMIN @deprecated }
        union Result = | User | Order
        input Filter { status: String }
        scalar Date
        directive @key(fields: String!) repeatable on OBJECT | INTERFACE
    "#;

    #[test]
    fn reads_sdl_and_round_trips_through_introspection() {
        let s = Schema::from_sdl(SDL).unwrap();
        assert_eq!(s.query_type.as_deref(), Some("Root"));
        assert_eq!(s.mutation_type.as_deref(), Some("Mut"));
        let order = s.get("Order").unwrap();
        assert_eq!(order.fields[2].ty, "[Item!]!");
        assert_eq!(order.fields[2].args[0], Arg { name: "first".into(), ty: "Int".into() });
        assert_eq!(s.get("Role").unwrap().values, vec!["CUSTOMER", "ADMIN"]);
        assert_eq!(s.get("Result").unwrap().values, vec!["User", "Order"]);
        assert_eq!(s.get("User").unwrap().fields.len(), 3);
        let back = Schema::from_introspection(&s.to_introspection()).unwrap();
        assert_eq!(back.query_type, s.query_type);
        assert_eq!(back.get("Order").unwrap().fields, order.fields);
        assert_eq!(back.get("Filter").unwrap().fields[0].name, "status");
        assert!(back.get("String").is_some());
        assert!(Schema::from_file("not a schema at all ;").is_err());
        assert_eq!(Schema::from_file(&s.to_introspection().to_string()).unwrap().get("Mut").unwrap().fields[0].name, "setRole");
    }

    #[test]
    fn groups_operations_by_endpoint_and_sender() {
        let a = ex(1, json!({ "query": "query Me { me { id } }", "operationName": "Me" }), json!({ "data": { "me": { "id": "u1" } } }));
        let b = ex(2, json!({ "query": "query Me { me { id } }", "operationName": "Me" }), json!({ "data": { "me": { "id": "u2" } } }));
        let m = ex(3, json!({ "query": "mutation { setRole(role: \"x\") { id } }" }), json!({ "errors": [{ "message": "no" }] }));
        let eps = operations(&[m, b, a], |e| (e.id == 1).then(|| "Maya".to_string()));
        assert_eq!(eps.len(), 1);
        let ops = &eps[0].operations;
        assert_eq!(ops[0].kind, "mutation");
        assert!(ops[0].errors);
        assert_eq!(ops[1].key, "query:Me");
        assert_eq!(ops[1].count, 2);
        assert_eq!(ops[1].users, vec!["Maya"]);
        assert!(ops[1].unknown_sender);
        assert_eq!(ops[1].ids, vec![2, 1]);
    }

    #[test]
    fn infers_a_schema_from_traffic_and_error_hints() {
        let a = ex(
            1,
            json!({ "query": "query O($id: ID!) { order(id: $id) { id total customer { email } items { name } } }", "variables": { "id": "7" } }),
            json!({ "data": { "order": { "id": "7", "total": 12, "customer": { "__typename": "Person", "email": "a@b" }, "items": [{ "name": "x" }] } } }),
        );
        let b = ex(2, json!({ "query": "{ me { prce } }" }), json!({ "errors": [{ "message": "Cannot query field \"prce\" on type \"User\". Did you mean \"price\" or \"priceCents\"?" }] }));
        let s = infer(&[a, b], "https://api.test/graphql");
        assert_eq!(s.query_type.as_deref(), Some("Query"));
        let q = s.get("Query").unwrap();
        let order = q.fields.iter().find(|f| f.name == "order").unwrap();
        assert_eq!(order.ty, "Order");
        assert_eq!(order.args, vec![Arg { name: "id".into(), ty: "ID!".into() }]);
        let o = s.get("Order").unwrap();
        assert_eq!(o.fields.iter().find(|f| f.name == "total").unwrap().ty, "Int");
        assert_eq!(o.fields.iter().find(|f| f.name == "customer").unwrap().ty, "Person");
        assert_eq!(o.fields.iter().find(|f| f.name == "items").unwrap().ty, "[Item]");
        let user = s.get("User").unwrap();
        assert!(user.fields.iter().any(|f| f.name == "price" && f.hinted));
        assert!(user.fields.iter().any(|f| f.name == "priceCents" && f.hinted));
    }

    #[test]
    fn counts_which_schema_fields_traffic_used() {
        let s = Schema::from_sdl(SDL).unwrap();
        let a = ex(1, json!({ "query": "{ order(id: 1) { id owner { email } } }" }), json!({}));
        let u = usage(&s, &[a], "https://api.test/graphql");
        assert_eq!(u.get("Root.order"), Some(&1));
        assert_eq!(u.get("User.email"), Some(&1));
        assert!(!u.contains_key("Root.me"));
    }
}
