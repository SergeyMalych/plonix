//! `plonix graphql`: the GraphQL operations seen in traffic and the schema
//! behind an endpoint. Reads only; loading a schema from the server is one
//! read-only request, sent only with `schema --load`.

use anyhow::{Result, bail};
use clap::Subcommand;
use serde_json::{Value, json};

use crate::Ctx;
use crate::client::Client;
use crate::render::{clip, safe};

#[derive(Subcommand)]
pub enum GraphqlCmd {
    /// The operations seen on each endpoint, with who sent them (the default)
    Ops {
        /// Only this endpoint
        url: Option<String>,
    },
    /// The schema behind an endpoint: root fields, how often traffic used each
    Schema {
        /// The endpoint (the busiest one when left out)
        url: Option<String>,
        /// Ask the server for its schema first: one read-only request, in scope only
        #[arg(long, conflicts_with = "import")]
        load: bool,
        /// Keep a schema file for the endpoint first (.graphql SDL or introspection JSON)
        #[arg(long, value_name = "FILE")]
        import: Option<std::path::PathBuf>,
    },
}

pub fn graphql_cmd(ctx: &Ctx, cmd: Option<GraphqlCmd>) -> Result<()> {
    match cmd.unwrap_or(GraphqlCmd::Ops { url: None }) {
        GraphqlCmd::Ops { url } => ops(ctx, url.as_deref()),
        GraphqlCmd::Schema { url, load, import } => schema(ctx, url.as_deref(), load, import),
    }
}

/// The endpoints seen, and the one asked for (the busiest when none is).
fn endpoint(c: &Client, url: Option<&str>) -> Result<(Vec<Value>, Value)> {
    let v = c.get("/api/graphql")?;
    let eps = v["endpoints"].as_array().cloned().unwrap_or_default();
    if eps.is_empty() {
        bail!("no GraphQL requests in this project's traffic yet");
    }
    let found = match url.map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => eps.iter().find(|e| e["url"].as_str() == Some(u)).cloned(),
        None => eps.first().cloned(),
    };
    match found {
        Some(ep) => Ok((eps, ep)),
        None => {
            let known: Vec<&str> = eps.iter().filter_map(|e| e["url"].as_str()).collect();
            bail!("no GraphQL requests to {} were captured; endpoints seen: {}", safe(url.unwrap_or("")), known.join(", "))
        }
    }
}

fn ops(ctx: &Ctx, url: Option<&str>) -> Result<()> {
    let c = ctx.client()?;
    let (eps, one) = endpoint(&c, url)?;
    let shown: Vec<Value> = if url.is_some() { vec![one] } else { eps };
    if ctx.json {
        return ctx.print_json(&json!(shown));
    }
    print!("{}", ops_text(&shown));
    Ok(())
}

/// One block per endpoint: a line per operation.
pub fn ops_text(eps: &[Value]) -> String {
    let mut out = String::new();
    for ep in eps {
        let ops = ep["operations"].as_array().cloned().unwrap_or_default();
        out.push_str(&format!("{}  ({} operation(s), {} request(s){})\n", safe(ep["url"].as_str().unwrap_or("")), ops.len(), ep["count"], if ep["in_scope"] == false { ", not in scope" } else { "" }));
        for o in &ops {
            let kind = match o["kind"].as_str() {
                Some("mutation") => "M",
                Some("subscription") => "S",
                _ => "Q",
            };
            let name = o["name"].as_str().map(str::to_string).unwrap_or_else(|| o["fields"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", "));
            let mut who: Vec<String> = o["users"].as_array().into_iter().flatten().filter_map(Value::as_str).map(safe).collect();
            if o["unknown_sender"] == true {
                who.push("unnamed session".into());
            }
            out.push_str(&format!(
                "  {kind} {:<28} x{:<4} #{:<6} {}{}\n",
                clip(&safe(&name), 28),
                o["count"],
                o["last_id"],
                who.join(", "),
                if o["errors"] == true { "  (errors)" } else { "" }
            ));
        }
    }
    out.push_str("\nOpen one on the Bench with `plonix replay <id>`; compare users with `plonix access --op <name>`.\n");
    out
}

fn schema(ctx: &Ctx, url: Option<&str>, load: bool, import: Option<std::path::PathBuf>) -> Result<()> {
    let c = ctx.client()?;
    let (_, ep) = endpoint(&c, url)?;
    let url = ep["url"].as_str().unwrap_or("").to_string();
    if load {
        let r = c.post("/api/graphql/schema/load", json!({ "url": url, "from": ep["sample_id"] }))?;
        if r["ok"] != true {
            eprintln!("{}", safe(r["message"].as_str().unwrap_or("The server did not hand over its schema.")));
        }
    }
    if let Some(path) = import {
        let text = std::fs::read_to_string(&path).map_err(|e| anyhow::anyhow!("could not read {}: {e}", path.display()))?;
        c.post("/api/graphql/schema/import", json!({ "url": url, "text": text }))?;
    }
    let v = c.get(&format!("/api/graphql/schema?url={}", encode(&url)))?;
    if ctx.json {
        return ctx.print_json(&v);
    }
    print!("{}", schema_text(&v));
    Ok(())
}

/// Percent-encodes a query parameter value.
fn encode(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The root fields of a schema, each with how often traffic used it.
pub fn schema_text(v: &Value) -> String {
    let source = match v["source"].as_str() {
        Some("server") => "from the server",
        Some("file") => "from a file",
        _ => "from traffic only (add --load to ask the server for the rest)",
    };
    let mut out = format!("{}  schema {source}\n", safe(v["url"].as_str().unwrap_or("")));
    let types = v["schema"]["types"].as_array().cloned().unwrap_or_default();
    let mut unseen = 0;
    for kind in ["query", "mutation", "subscription"] {
        let Some(root) = v["schema"][format!("{kind}_type")].as_str() else { continue };
        let Some(t) = types.iter().find(|t| t["name"].as_str() == Some(root)) else { continue };
        out.push_str(&format!("\n{kind} ({root})\n"));
        for f in t["fields"].as_array().into_iter().flatten() {
            let name = f["name"].as_str().unwrap_or("");
            let args: Vec<String> = f["args"].as_array().into_iter().flatten().map(|a| format!("{}: {}", a["name"].as_str().unwrap_or(""), a["type"].as_str().unwrap_or(""))).collect();
            let used = v["usage"][format!("{root}.{name}")].as_u64().unwrap_or(0);
            if used == 0 {
                unseen += 1;
            }
            let sig = if args.is_empty() { safe(name) } else { format!("{}({})", safe(name), safe(&args.join(", "))) };
            out.push_str(&format!("  {:<52} {:<16} {}\n", clip(&sig, 52), clip(&safe(f["type"].as_str().unwrap_or("")), 16), if used == 0 { "never seen".to_string() } else { format!("used {used}x") }));
        }
    }
    out.push_str(&format!("\n{unseen} root field(s) never seen in traffic. Try them as each user with `plonix access --graphql`.\n"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_operations_and_unused_fields() {
        let eps = json!([{ "url": "https://api.example/graphql", "count": 3, "in_scope": true, "operations": [
            { "kind": "mutation", "name": "UpdateProfile", "fields": ["updateProfile"], "count": 1, "last_id": 9, "users": ["Maya"], "unknown_sender": false },
            { "kind": "query", "name": null, "fields": ["me"], "count": 2, "last_id": 7, "users": [], "unknown_sender": true, "errors": true }
        ]}]);
        let out = ops_text(eps.as_array().unwrap());
        assert!(out.contains("M UpdateProfile") && out.contains("Maya") && out.contains("Q me") && out.contains("unnamed session") && out.contains("(errors)"), "{out}");
        let v = json!({ "url": "https://api.example/graphql", "source": "server",
            "schema": { "query_type": "Query", "types": [{ "name": "Query", "kind": "OBJECT", "fields": [
                { "name": "order", "type": "Order", "args": [{ "name": "id", "type": "ID!" }] }, { "name": "me", "type": "User" } ] }] },
            "usage": { "Query.me": 4 } });
        let out = schema_text(&v);
        assert!(out.contains("order(id: ID!)") && out.contains("never seen") && out.contains("used 4x") && out.contains("1 root field(s) never seen"), "{out}");
    }
}
