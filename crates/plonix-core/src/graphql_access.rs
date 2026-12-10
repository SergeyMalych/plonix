//! The GraphQL access grid: each operation seen in traffic replayed as every
//! saved user and once signed out, the requests that carried an id replayed
//! once per person who sent them, and the operations nobody was seen calling
//! tried as one user (see [`crate::api`] for the route that sends).
//!
//! GraphQL usually answers 200 whoever asks and puts a refusal in `errors`,
//! so a cell here is read from the body: did it carry data, and which error
//! came back. This module is pure: it plans what to send and reads what came
//! back, and draws no conclusions beyond plain observations.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Value, json};

use crate::graphql::{self, Operation, Schema};

/// Most rows one check plans.
pub const MAX_ROWS: usize = 60;
/// Most requests one check sends, identities multiplied in.
pub const MAX_REQUESTS: usize = 400;
/// Most of each person's own requests replayed per operation.
pub const MAX_OWNERS: usize = 4;

/// Whether a variable or argument carries an id: typed `ID`, or named like one.
pub fn is_id(name: &str, ty: &str) -> bool {
    graphql::named(ty) == "ID" || name.eq_ignore_ascii_case("id") || name.ends_with("Id") || name.ends_with("ID") || name.to_ascii_lowercase().ends_with("_id")
}

/// The variables of an operation that carry an id.
pub fn id_vars(op: &Operation) -> Vec<String> {
    op.variables.iter().filter(|(n, t)| is_id(n, t)).map(|(n, _)| n.clone()).collect()
}

/// What one GraphQL answer carried.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Answer {
    /// Some field came back with a value.
    pub data: bool,
    /// The first error message, shortened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// A fingerprint of the data, to spot identical answers.
    #[serde(skip)]
    pub sig: String,
}

/// Reads one answer (the `index`th of a batch) from a response body.
pub fn answer(body: Option<&Value>, index: usize, batch: usize) -> Answer {
    let Some(v) = body else { return Answer::default() };
    let v = if batch > 1 || v.is_array() { v.get(index).unwrap_or(&Value::Null) } else { v };
    let data = v.get("data").and_then(Value::as_object).is_some_and(|d| d.values().any(|x| !x.is_null() && x != &json!([])));
    let message = v.get("errors").and_then(|e| e.get(0)).and_then(|e| e.get("message")).and_then(Value::as_str).map(|m| {
        let m = m.trim();
        if m.chars().count() > 120 { format!("{}…", m.chars().take(119).collect::<String>()) } else { m.to_string() }
    });
    let sig = if data { crate::graphql::fingerprint(v.get("data").unwrap_or(&Value::Null)) } else { String::new() };
    Answer { data, message, sig }
}

/// One identity a row was sent as. Header values are never included.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Identity {
    pub id: String,
    pub label: String,
    pub anon: bool,
}

/// One answer in the grid.
#[derive(Debug, Clone, Serialize)]
pub struct Cell {
    pub identity: String,
    pub status: Option<u16>,
    pub len: i64,
    pub ms: i64,
    pub exchange_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(flatten)]
    pub answer: Answer,
}

/// What a row is.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RowKind {
    /// An operation's newest request, sent as everyone.
    Op,
    /// One person's own request that carried an id, sent as everyone else.
    Owner,
    /// An operation nobody was seen calling, tried as one user.
    Unseen,
}

/// One row: what was sent and how each identity was answered.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub kind: RowKind,
    /// `query` or `mutation`.
    pub op_kind: String,
    /// The operation's key (see [`graphql::SeenOperation`]) or root field.
    pub key: String,
    /// The operation's name, for display.
    pub name: String,
    /// What this row tries, in a few words ("Dana's request, id 1043").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// For an owner row: whose request it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// The request replayed, or the endpoint's sample for an unseen one.
    pub target_id: i64,
    /// For the plain Access check printer: method and path stand for the
    /// operation kind and its label.
    pub method: String,
    pub host: String,
    pub path: String,
    pub cells: Vec<Cell>,
    pub notes: Vec<String>,
    /// Everyone, signed out too, got the same data.
    pub public: bool,
    /// Worth a look first.
    pub look: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub url: String,
    pub identities: Vec<Identity>,
    pub rows: Vec<Row>,
    pub planned: usize,
    pub sent: usize,
    pub truncated: bool,
    /// Left out: mutations (unless asked for), and unseen operations that
    /// need a value nobody was seen sending.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
}

/// The part of a name before " (", so "Dana (another customer)" reads "Dana".
pub fn short(name: &str) -> &str {
    name.split(" (").next().unwrap_or(name).trim()
}

fn join(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [a] => a.to_string(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

/// Writes the observations for a row once its cells are in. Pure.
pub fn notes_for(row: &mut Row, identities: &[Identity]) {
    let label = |id: &str| identities.iter().find(|i| i.id == id).map(|i| short(&i.label).to_string()).unwrap_or_else(|| id.to_string());
    let is_anon = |id: &str| identities.iter().any(|i| i.id == id && i.anon);
    let mut notes = vec![];
    match row.kind {
        RowKind::Unseen => {
            if let Some(c) = row.cells.iter().find(|c| c.answer.data) {
                notes.push(format!("{} got data, though nobody was seen calling it.", label(&c.identity)));
            }
        }
        RowKind::Op | RowKind::Owner => {
            let datas: Vec<&Cell> = row.cells.iter().filter(|c| c.answer.data).collect();
            let anon_data = datas.iter().any(|c| is_anon(&c.identity));
            row.public = anon_data && row.cells.len() > 1 && row.cells.iter().all(|c| c.answer.data && c.answer.sig == datas[0].answer.sig);
            if row.public {
                row.notes = vec!["Public: everyone got the same data, signed out too.".into()];
                row.look = false;
                return;
            }
            if anon_data {
                notes.push("Signed out: still got data.".into());
            }
            // The owner's own answer, when the owner is one of the saved users.
            let owner_cell = row.owner.as_deref().and_then(|o| row.cells.iter().find(|c| identities.iter().any(|i| i.id == c.identity && short(&i.label) == short(o))));
            if let (RowKind::Owner, Some(owner)) = (row.kind, row.owner.as_deref()) {
                let others: Vec<String> = datas
                    .iter()
                    .filter(|c| !is_anon(&c.identity) && owner_cell.is_none_or(|o| o.identity != c.identity))
                    .filter(|c| owner_cell.is_none_or(|o| o.answer.sig == c.answer.sig))
                    .map(|c| label(&c.identity))
                    .collect();
                if !others.is_empty() {
                    let names: Vec<&str> = others.iter().map(String::as_str).collect();
                    let what = row.detail.as_deref().map(|d| format!(" ({d})")).unwrap_or_default();
                    let same = if owner_cell.is_some() { "the same data as" } else { "data from" };
                    notes.push(format!("{} got {same} {}'s own request{what}.", join(&names), short(owner)));
                }
            } else {
                let mut groups: Vec<(&str, Vec<String>)> = vec![];
                for c in datas.iter().filter(|c| !is_anon(&c.identity)) {
                    match groups.iter_mut().find(|(s, _)| *s == c.answer.sig) {
                        Some((_, g)) => g.push(label(&c.identity)),
                        None => groups.push((&c.answer.sig, vec![label(&c.identity)])),
                    }
                }
                for (_, g) in groups.iter().filter(|(_, g)| g.len() > 1) {
                    let names: Vec<&str> = g.iter().map(String::as_str).collect();
                    notes.push(format!("Same data for {}.", join(&names)));
                }
            }
        }
    }
    row.look = !notes.is_empty();
    row.notes = notes;
}

/// The user most likely to have the fewest rights, to try unseen operations
/// as: not named like an administrator, then the one who sent the fewest
/// operations. `sent` counts operations by user name.
pub fn lowest<'a>(users: &'a [crate::users::SavedUser], sent: &BTreeMap<String, usize>) -> Option<&'a crate::users::SavedUser> {
    let high = |u: &crate::users::SavedUser| {
        let t = format!("{} {}", u.name, u.note).to_ascii_lowercase();
        ["admin", "support", "staff", "owner", "root", "manager"].iter().any(|w| t.contains(w))
    };
    users.iter().min_by_key(|u| (high(u), sent.get(&u.name).copied().unwrap_or(0)))
}

/// A query for one root field nobody was seen calling: every argument it
/// requires is a variable, filled from a value seen for an argument or
/// variable of that name. `Err` names the argument no value was found for.
pub fn probe(schema: &Schema, kind: &str, field: &str, seen: &BTreeMap<String, Value>) -> Result<(String, Value), String> {
    let root = schema.root(kind).and_then(|r| schema.get(r)).ok_or_else(|| format!("no {kind} type"))?;
    let f = root.fields.iter().find(|f| f.name == field).ok_or_else(|| format!("no field {field}"))?;
    let mut vars = vec![];
    let mut args = vec![];
    let mut values = serde_json::Map::new();
    for a in &f.args {
        if !a.ty.ends_with('!') {
            continue;
        }
        let v = seen.get(&a.name).cloned().ok_or_else(|| a.name.clone())?;
        vars.push(format!("${}: {}", a.name, a.ty));
        args.push(format!("{}: ${}", a.name, a.name));
        values.insert(a.name.clone(), v);
    }
    let name: String = field.chars().take(1).flat_map(char::to_uppercase).chain(field.chars().skip(1)).collect();
    let query = format!(
        "{kind} {name}{} {{\n  {field}{}{}\n}}",
        if vars.is_empty() { String::new() } else { format!("({})", vars.join(", ")) },
        if args.is_empty() { String::new() } else { format!("({})", args.join(", ")) },
        selection(schema, graphql::named(&f.ty), 1, &mut vec![]),
    );
    let body = json!({ "query": query, "operationName": name, "variables": values });
    Ok((query, body))
}

/// The plain fields of a type, one level of objects deep, like the GraphQL
/// screen's Build query.
fn selection(schema: &Schema, ty: &str, depth: usize, seen: &mut Vec<String>) -> String {
    let Some(t) = schema.get(ty) else { return String::new() };
    if t.fields.is_empty() || t.kind == "INPUT_OBJECT" || seen.iter().any(|s| s == ty) {
        return String::new();
    }
    seen.push(ty.to_string());
    let pad = "  ".repeat(depth + 1);
    let mut lines = vec![];
    for f in &t.fields {
        if f.args.iter().any(|a| a.ty.ends_with('!')) {
            continue;
        }
        let inner = schema.get(graphql::named(&f.ty)).filter(|i| !i.fields.is_empty());
        match inner {
            None if lines.len() < 16 => lines.push(format!("{pad}{}", f.name)),
            Some(i) if depth < 2 && lines.len() < 20 => {
                let sub = selection(schema, &i.name, depth + 1, seen);
                if !sub.is_empty() {
                    lines.push(format!("{pad}{}{sub}", f.name));
                }
            }
            _ => {}
        }
    }
    seen.pop();
    if lines.is_empty() {
        return format!(" {{\n{pad}__typename\n{}}}", "  ".repeat(depth));
    }
    format!(" {{\n{}\n{}}}", lines.join("\n"), "  ".repeat(depth))
}

/// Values seen for each variable name across the endpoint's operations, the
/// newest first, for filling an unseen operation's arguments.
pub fn seen_values(ops: &[graphql::SeenOperation]) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for o in ops {
        if let Some(m) = o.variables.as_object() {
            for (k, v) in m {
                if !v.is_null() {
                    out.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> Vec<Identity> {
        vec![
            Identity { id: "maya".into(), label: "Maya (customer)".into(), anon: false },
            Identity { id: "dana".into(), label: "Dana (another customer)".into(), anon: false },
            Identity { id: "signed-out".into(), label: "Signed out".into(), anon: true },
        ]
    }

    fn cell(id: &str, data: bool, sig: &str) -> Cell {
        Cell {
            identity: id.into(),
            status: Some(200),
            len: 10,
            ms: 1,
            exchange_id: 1,
            error: None,
            answer: Answer { data, message: (!data).then(|| "sign in to continue".into()), sig: sig.into() },
        }
    }

    fn row(kind: RowKind, owner: Option<&str>, cells: Vec<Cell>) -> Row {
        Row {
            kind,
            op_kind: "query".into(),
            key: "query:Order".into(),
            name: "Order".into(),
            detail: owner.map(|_| "id 1043".into()),
            owner: owner.map(str::to_string),
            target_id: 1,
            method: "QUERY".into(),
            host: "h".into(),
            path: "Order".into(),
            cells,
            notes: vec![],
            public: false,
            look: false,
        }
    }

    #[test]
    fn reads_data_and_errors_from_the_body() {
        let v = json!({ "data": { "order": null }, "errors": [{ "message": "sign in to continue" }] });
        let a = answer(Some(&v), 0, 1);
        assert!(!a.data);
        assert_eq!(a.message.as_deref(), Some("sign in to continue"));
        let v = json!([{ "data": { "me": null } }, { "data": { "products": [{ "id": 1 }] } }]);
        assert!(!answer(Some(&v), 0, 2).data);
        assert!(answer(Some(&v), 1, 2).data);
        assert!(!answer(Some(&json!({ "data": { "list": [] } })), 0, 1).data);
    }

    #[test]
    fn someone_elses_request_answered_the_same() {
        let mut r = row(RowKind::Owner, Some("Dana (another customer)"), vec![cell("maya", true, "d"), cell("dana", true, "d"), cell("signed-out", false, "")]);
        notes_for(&mut r, &ids());
        assert_eq!(r.notes, vec!["Maya got the same data as Dana's own request (id 1043).".to_string()]);
        assert!(r.look);
        // Refused for Maya: nothing to look at.
        let mut r = row(RowKind::Owner, Some("Dana (another customer)"), vec![cell("maya", false, ""), cell("dana", true, "d"), cell("signed-out", false, "")]);
        notes_for(&mut r, &ids());
        assert!(r.notes.is_empty() && !r.look);
    }

    #[test]
    fn signed_out_and_public() {
        let mut r = row(RowKind::Op, None, vec![cell("maya", true, "a"), cell("dana", true, "b"), cell("signed-out", true, "c")]);
        notes_for(&mut r, &ids());
        assert_eq!(r.notes, vec!["Signed out: still got data.".to_string()]);
        let mut r = row(RowKind::Op, None, vec![cell("maya", true, "p"), cell("dana", true, "p"), cell("signed-out", true, "p")]);
        notes_for(&mut r, &ids());
        assert!(r.public && !r.look);
        let mut r = row(RowKind::Op, None, vec![cell("maya", true, "x"), cell("dana", true, "x"), cell("signed-out", false, "")]);
        notes_for(&mut r, &ids());
        assert_eq!(r.notes, vec!["Same data for Maya and Dana.".to_string()]);
    }

    #[test]
    fn builds_a_probe_for_an_unseen_field() {
        let s = Schema::from_sdl("type Query { order(id: ID!): Order  adminOrders(status: String): [Order!]! }\ntype Order { id: ID! total: Int customer: Customer }\ntype Customer { name: String }").unwrap();
        let (q, body) = probe(&s, "query", "adminOrders", &BTreeMap::new()).unwrap();
        assert!(q.starts_with("query AdminOrders {\n  adminOrders {"), "{q}");
        assert!(q.contains("customer {") && q.contains("name"), "{q}");
        assert_eq!(body["operationName"], "AdminOrders");
        assert_eq!(probe(&s, "query", "order", &BTreeMap::new()), Err("id".to_string()));
        let seen = BTreeMap::from([("id".to_string(), json!("1042"))]);
        let (q, body) = probe(&s, "query", "order", &seen).unwrap();
        assert!(q.starts_with("query Order($id: ID!) {\n  order(id: $id) {"), "{q}");
        assert_eq!(body["variables"]["id"], "1042");
    }

    #[test]
    fn picks_the_least_privileged_user() {
        let u = |id: &str, name: &str| crate::users::SavedUser { id: id.into(), name: name.into(), note: String::new(), headers: vec![], scoped: vec![], cookies: vec![], keep_fresh: false };
        let users = vec![u("ari", "Ari (admin)"), u("maya", "Maya (customer)"), u("dana", "Dana (another customer)")];
        let sent = BTreeMap::from([("Maya (customer)".to_string(), 5), ("Dana (another customer)".to_string(), 1)]);
        assert_eq!(lowest(&users, &sent).unwrap().id, "dana");
    }

    #[test]
    fn id_variables() {
        assert!(is_id("id", "ID!") && is_id("orderId", "Int") && is_id("user_id", "String") && is_id("x", "ID"));
        assert!(!is_id("search", "String") && !is_id("paid", "Boolean"));
    }
}
