//! The demo shop's GraphQL API, answered live, so the walkthrough can load
//! a schema and send queries for real.
//!
//! It is built around one deliberate flaw for the Access check to find:
//! `order(id:)` hands back any order to anyone signed in, not only the
//! caller's own. It also answers a mistyped field the way many servers do,
//! with a "Did you mean" hint, and refuses the admin-only operations to
//! customers.

use std::sync::OnceLock;

use serde_json::{Map, Value, json};

use super::{API, SESSION_A, SESSION_B, SESSION_STAFF, STAFF_TOKEN, is_none_alg, order_value};
use crate::graphql::{self, Request, Schema, Selection};
use crate::model::{Exchange, Headers};

pub(super) const SDL: &str = r#"
type Query {
  me: User
  order(id: ID!): Order
  orders(limit: Int): [Order!]!
  product(id: ID!): Product
  products(search: String): [Product!]!
  adminOrders(status: String): [Order!]!
}

type Mutation {
  updateProfile(name: String, email: String): User
  applyCoupon(code: String!): Cart
  setUserRole(userId: ID!, role: String!): User
}

type User {
  id: ID!
  email: String!
  name: String
  role: String!
  wishlist: [Product!]!
  orders: [Order!]!
}

type Order {
  id: ID!
  status: String!
  total: Int!
  currency: String!
  customer: Customer!
  items: [OrderItem!]!
}

type Customer {
  name: String!
  email: String!
}

type OrderItem {
  product: Product!
  qty: Int!
  price: Int!
}

type Product {
  id: ID!
  name: String!
  price: Int!
}

type Cart {
  id: ID!
  items: Int!
  total: Int!
}
"#;

fn schema() -> &'static Schema {
    static S: OnceLock<Schema> = OnceLock::new();
    S.get_or_init(|| Schema::from_sdl(SDL).expect("the demo schema parses"))
}

const PRODUCTS: &[(i64, &str, i64)] = &[(1001, "Trail running shoes", 8900), (1002, "Merino hoodie", 7400), (1003, "Insulated bottle", 2400), (1004, "Rain shell", 11900)];

fn product(id: i64) -> Option<Value> {
    PRODUCTS.iter().find(|p| p.0 == id).map(|(id, name, price)| json!({ "id": id.to_string(), "name": name, "price": price }))
}

/// The order `id` in GraphQL's shape, from the same data as the REST API.
fn order(id: i64) -> Option<Value> {
    let o = order_value(id)?;
    let items: Vec<Value> = o["items"]
        .as_array()
        .map(|a| a.iter().map(|it| json!({ "product": product(it["product"].as_i64().unwrap_or(0)).unwrap_or(Value::Null), "qty": it["qty"], "price": it["price"] })).collect())
        .unwrap_or_default();
    // The two shoppers' own orders carry their names, as in the captured traffic.
    let customer = match id {
        1042 => json!({ "name": "Maya Lopez", "email": "maya.lopez@mail.example" }),
        1043 => json!({ "name": "Dana Quinn", "email": "dana.quinn@mail.example" }),
        _ => o["customer"].clone(),
    };
    Some(json!({ "id": id.to_string(), "status": o["status"], "total": o["total"], "currency": o["currency"], "customer": customer, "items": items }))
}

/// Who a request comes from: (id, name, email, role, their own order).
fn caller(headers: &Headers) -> Option<(&'static str, &'static str, &'static str, &'static str, i64)> {
    let get = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).unwrap_or("");
    let sess = get("cookie").split(';').find_map(|c| c.trim().strip_prefix("bc_session=")).unwrap_or("");
    let auth = get("authorization");
    if sess == SESSION_STAFF || auth == format!("Bearer {STAFF_TOKEN}") {
        return Some(("usr_a1d907", "Sam Ortiz", "sam.ortiz@brightcart.example", "support", 1040));
    }
    if sess == SESSION_B {
        return Some(("usr_3b91de", "Dana Quinn", "dana.quinn@mail.example", "customer", 1043));
    }
    if sess == SESSION_A || (auth.starts_with("Bearer ey") && !is_none_alg(auth) && !super::is_expired_admin(auth)) {
        return Some(("usr_8f2c41", "Maya Lopez", "maya.lopez@mail.example", "customer", 1042));
    }
    None
}

fn user(who: (&str, &str, &str, &str, i64), name: Option<String>, email: Option<String>) -> Value {
    let (id, n, e, role, own) = who;
    let wishlist: Vec<Value> = if id == "usr_8f2c41" { vec![product(1003).unwrap_or_default()] } else { vec![] };
    json!({
        "id": id, "name": name.unwrap_or_else(|| n.to_string()), "email": email.unwrap_or_else(|| e.to_string()), "role": role,
        "wishlist": wishlist, "orders": [order(own).unwrap_or_default()],
    })
}

/// An argument's value: a variable's, or the literal as written.
fn arg(sel: &Selection, name: &str, vars: &Value) -> Option<Value> {
    let raw = &sel.args.iter().find(|(k, _)| k == name)?.1;
    if let Some(v) = raw.strip_prefix('$') {
        return vars.get(v).cloned().filter(|v| !v.is_null());
    }
    if let Ok(v) = serde_json::from_str::<Value>(raw) {
        return Some(v);
    }
    Some(Value::String(raw.clone()))
}

fn as_id(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Edit distance, for the "Did you mean" hint.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != *cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

fn unknown_field(ty: &str, name: &str) -> String {
    let close: Vec<String> = schema()
        .get(ty)
        .map(|t| t.fields.iter().filter(|f| distance(&f.name, name) <= 2).map(|f| format!("\"{}\"", f.name)).collect())
        .unwrap_or_default();
    let hint = if close.is_empty() { String::new() } else { format!(" Did you mean {}?", close.join(" or ")) };
    format!("Cannot query field \"{name}\" on type \"{ty}\".{hint}")
}

/// Picks the selected fields out of a resolved value, checking each against
/// the schema.
fn project(v: &Value, ty: &str, sels: &[Selection], errors: &mut Vec<Value>) -> Value {
    match v {
        Value::Array(a) => Value::Array(a.iter().map(|x| project(x, ty, sels, errors)).collect()),
        Value::Object(o) if !sels.is_empty() => {
            let mut out = Map::new();
            for sel in sels {
                if sel.name.is_empty() {
                    if let Value::Object(more) = project(v, sel.on.as_deref().unwrap_or(ty), &sel.children, errors) {
                        out.extend(more);
                    }
                    continue;
                }
                let key = sel.alias.clone().unwrap_or_else(|| sel.name.clone());
                if sel.name == "__typename" {
                    out.insert(key, json!(ty));
                    continue;
                }
                let Some(f) = schema().get(ty).and_then(|t| t.fields.iter().find(|f| f.name == sel.name)) else {
                    errors.push(json!({ "message": unknown_field(ty, &sel.name) }));
                    continue;
                };
                let inner = graphql::named(&f.ty).to_string();
                out.insert(key, project(o.get(&sel.name).unwrap_or(&Value::Null), &inner, &sel.children, errors));
            }
            Value::Object(out)
        }
        v => v.clone(),
    }
}

/// Answers one GraphQL request.
fn answer(r: &Request, headers: &Headers) -> Value {
    let Some(query) = &r.query else {
        return json!({ "errors": [ { "message": "PersistedQueryNotFound" } ] });
    };
    if query.contains("__schema") {
        return schema().to_introspection();
    }
    let Some(op) = r.operation() else {
        return json!({ "errors": [ { "message": "Syntax Error: could not read the query" } ] });
    };
    let who = caller(headers);
    let root = if op.kind == "mutation" { "Mutation" } else { "Query" };
    let mut data = Map::new();
    let mut errors = vec![];
    for sel in &op.selections {
        if sel.name.is_empty() {
            continue;
        }
        let key = sel.alias.clone().unwrap_or_else(|| sel.name.clone());
        if sel.name == "__typename" {
            data.insert(key, json!(root));
            continue;
        }
        let Some(f) = schema().get(root).and_then(|t| t.fields.iter().find(|f| f.name == sel.name)) else {
            errors.push(json!({ "message": unknown_field(root, &sel.name) }));
            continue;
        };
        let refuse = |errors: &mut Vec<Value>, msg: &str, code: &str| errors.push(json!({ "message": msg, "path": [key.clone()], "extensions": { "code": code } }));
        let value: Option<Value> = match (root, sel.name.as_str(), who) {
            (_, _, None) if sel.name != "product" && sel.name != "products" => {
                refuse(&mut errors, "sign in to continue", "UNAUTHENTICATED");
                None
            }
            ("Query", "me", Some(w)) => Some(user(w, None, None)),
            // The flaw: any order, whoever asks.
            ("Query", "order", _) => arg(sel, "id", &r.variables).and_then(|v| as_id(&v)).and_then(order),
            ("Query", "orders", Some(w)) => Some(json!([order(w.4)])),
            ("Query", "product", _) => arg(sel, "id", &r.variables).and_then(|v| as_id(&v)).and_then(product),
            ("Query", "products", _) => {
                let q = arg(sel, "search", &r.variables).and_then(|v| v.as_str().map(str::to_lowercase)).unwrap_or_default();
                Some(Value::Array(PRODUCTS.iter().filter(|p| p.1.to_lowercase().contains(&q)).filter_map(|p| product(p.0)).collect()))
            }
            ("Query", "adminOrders", Some(w)) if w.3 == "support" => Some(json!([order(1037)])),
            ("Mutation", "updateProfile", Some(w)) => {
                let s = |n: &str| arg(sel, n, &r.variables).and_then(|v| v.as_str().map(str::to_string));
                Some(user(w, s("name"), s("email")))
            }
            ("Mutation", "applyCoupon", Some(_)) => Some(json!({ "id": "c_51d0", "items": 3, "total": 16920 })),
            (_, "adminOrders" | "setUserRole", Some(_)) => {
                refuse(&mut errors, "admin role required", "FORBIDDEN");
                None
            }
            _ => None,
        };
        let inner = graphql::named(&f.ty).to_string();
        data.insert(key, value.map(|v| project(&v, &inner, &sel.children, &mut errors)).unwrap_or(Value::Null));
    }
    let mut out = json!({ "data": data });
    if !errors.is_empty() {
        out["errors"] = Value::Array(errors);
    }
    out
}

/// Answers a request to the demo's GraphQL endpoint, or `None` for any other.
pub(super) fn respond(method: &str, host: &str, path: &str, query: &str, headers: &Headers, body: &[u8]) -> Option<(u16, String)> {
    if host != API || path != "/graphql" {
        return None;
    }
    let ex = Exchange { method: method.into(), path: path.into(), query: query.into(), req_headers: headers.clone(), req_body: body.to_vec(), ..Default::default() };
    let reqs = graphql::requests_in(&ex);
    if reqs.is_empty() {
        return Some((400, json!({ "errors": [ { "message": "Must provide query string." } ] }).to_string()));
    }
    let batch = reqs[0].batch > 1;
    let answers: Vec<Value> = reqs.iter().map(|r| answer(r, headers)).collect();
    let body = if batch { Value::Array(answers) } else { answers.into_iter().next().unwrap_or_default() };
    Some((200, body.to_string()))
}

/// The answer the demo API gives a request body, for seeding the captured
/// traffic with exactly what a live send would get.
pub(super) fn answer_body(body: &Value, headers: &Headers) -> Value {
    let bytes = body.to_string().into_bytes();
    let mut h = headers.clone();
    h.push(("Content-Type".into(), "application/json".into()));
    respond("POST", API, "/graphql", "", &h, &bytes).and_then(|(_, b)| serde_json::from_str(&b).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn maya() -> Headers {
        vec![("Cookie".into(), format!("bc_session={SESSION_A}"))]
    }

    #[test]
    fn answers_schema_queries_and_the_planted_flaw() {
        let s = answer_body(&json!({ "query": graphql::INTROSPECTION_QUERY }), &maya());
        let sc = Schema::from_introspection(&s).unwrap();
        assert_eq!(sc.query_type.as_deref(), Some("Query"));
        assert!(sc.get("Mutation").unwrap().fields.iter().any(|f| f.name == "setUserRole"));

        let me = answer_body(&json!({ "query": "{ me { id name __typename } }" }), &maya());
        assert_eq!(me["data"]["me"], json!({ "id": "usr_8f2c41", "name": "Maya Lopez", "__typename": "User" }));

        // Dana's order, asked for by Maya: handed over.
        let other = answer_body(&json!({ "query": "query O($id: ID!) { order(id: $id) { id customer { name } } }", "variables": { "id": "1043" } }), &maya());
        assert_eq!(other["data"]["order"]["customer"]["name"], "Dana Quinn");

        let typo = answer_body(&json!({ "query": "{ me { wishlist { prce } } }" }), &maya());
        assert!(typo["errors"][0]["message"].as_str().unwrap().contains("Did you mean \"price\"?"), "{typo}");

        let signed_out = answer_body(&json!({ "query": "{ me { id } }" }), &vec![]);
        assert_eq!(signed_out["data"]["me"], Value::Null);
        assert_eq!(signed_out["errors"][0]["extensions"]["code"], "UNAUTHENTICATED");

        let admin = answer_body(&json!({ "query": "mutation { setUserRole(userId: \"usr_8f2c41\", role: \"admin\") { role } }" }), &maya());
        assert_eq!(admin["errors"][0]["message"], "admin role required");

        let batch = respond("POST", API, "/graphql", "", &maya(), br#"[{"query":"{ products { name } }"},{"query":"{ me { id } }"}]"#).unwrap();
        assert!(batch.1.starts_with('['));
    }
}
