//! `plonix users` and `plonix access`: saved users and the Access check.

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use serde_json::{Value, json};

use crate::Ctx;
use crate::client::Client;
use crate::render::{clip, safe};

#[derive(Subcommand)]
pub enum UsersCmd {
    /// Sessions found in captured traffic that you can save as users
    Found,
    /// Save the session a captured request carries as a new user
    Save {
        /// Name for the new user, e.g. alice or "admin (staff)"
        name: String,
        /// A request id (from `plonix search`) that carries the session
        #[arg(long, value_name = "ID")]
        from: i64,
    },
}

/// Prints the saved users: name, id and which credentials each carries.
/// Values stay in the project; add or edit users on the Users screen.
pub fn users_cmd(ctx: &Ctx, cmd: Option<UsersCmd>) -> Result<()> {
    match cmd {
        None => list_users(ctx),
        Some(UsersCmd::Found) => found_cmd(ctx),
        Some(UsersCmd::Save { name, from }) => save_cmd(ctx, &name, from),
    }
}

/// One found session in a line or two: who, what it carries (names only).
fn print_found(f: &Value) {
    let label = f["label"].as_str().filter(|l| !l.is_empty()).unwrap_or("Unnamed session");
    let creds: Vec<String> = f["credentials"].as_array().into_iter().flatten().map(|c| format!("{} {}", c["kind"].as_str().unwrap_or(""), safe(c["name"].as_str().unwrap_or(""))).trim().to_string()).collect();
    let saved = f["user"].as_str().map(|u| format!("  (saved as {})", safe(u))).unwrap_or_default();
    println!("{}{saved}", safe(label));
    println!("  carries {} · in {} request(s), e.g. #{}", creds.join(", "), f["requests"], f["sample"]);
}

fn found_cmd(ctx: &Ctx) -> Result<()> {
    let v = ctx.client()?.get("/api/users/found")?;
    if ctx.json {
        return ctx.print_json(&v);
    }
    let found = v["sessions"].as_array().cloned().unwrap_or_default();
    if found.is_empty() {
        println!("No sessions found in captured traffic yet. Sign in to the target in the capture browser, then look again.");
        return Ok(());
    }
    for f in &found {
        print_found(f);
    }
    println!("\nSave one as a user with `plonix users save <name> --from <request id>`.");
    Ok(())
}

fn save_cmd(ctx: &Ctx, name: &str, from: i64) -> Result<()> {
    let client = ctx.client()?;
    let v = client.get(&format!("/api/users/found?exchange={from}"))?;
    let Some(f) = v["sessions"].as_array().and_then(|a| a.first()).cloned() else {
        bail!("request #{from} carries no session Plonix recognises; `plonix users found` lists the ones it does");
    };
    let out = client.post("/api/users/found/apply", json!({ "key": f["key"], "name": name }))?;
    if ctx.json {
        return ctx.print_json(&out);
    }
    println!("Saved {} as user {}, with {} credential(s).", safe(name), safe(out["user"].as_str().unwrap_or("")), out["added"]);
    println!("Replay a request as them with `plonix replay <id> --as {}`.", safe(out["user"].as_str().unwrap_or("")));
    Ok(())
}

fn list_users(ctx: &Ctx) -> Result<()> {
    let v = ctx.client()?.get("/api/users/summary")?;
    if ctx.json {
        return ctx.print_json(&v);
    }
    let users = v["users"].as_array().cloned().unwrap_or_default();
    if users.is_empty() {
        println!("No saved users yet. `plonix users found` lists sessions found in captured traffic to save; or add them on the Users screen (`plonix ui`).");
        return Ok(());
    }
    let acting = v["acting"].as_str().unwrap_or("");
    for u in &users {
        let id = u["id"].as_str().unwrap_or("");
        let names = |k: &str| u[k].as_array().into_iter().flatten().filter_map(Value::as_str).map(safe).collect::<Vec<_>>();
        let mut carries = vec![];
        let (headers, scoped, cookies) = (names("headers"), names("scoped"), names("cookies"));
        if !headers.is_empty() {
            carries.push(format!("headers {}", headers.join(", ")));
        }
        if !scoped.is_empty() {
            carries.push(format!("for parts of the app {}", scoped.join(", ")));
        }
        if !cookies.is_empty() {
            carries.push(format!("cookies {}", cookies.join(", ")));
        }
        println!(
            "{:<16} {}{}",
            safe(id),
            safe(u["name"].as_str().unwrap_or("")),
            if id == acting { "  (acting as)" } else { "" }
        );
        if !carries.is_empty() {
            println!("{:<16} {}", "", carries.join("; "));
        }
    }
    println!("\nReplay a request as one with `plonix replay <id> --as <user>`; compare them all with `plonix access`.");
    Ok(())
}

#[derive(Args)]
pub struct AccessArgs {
    /// Request ids to check (from `plonix search`)
    ids: Vec<i64>,
    /// Or check a whole branch: every endpoint seen on this host
    #[arg(long, conflicts_with = "ids")]
    host: Option<String>,
    /// With --host: only paths under this prefix, e.g. /api/admin
    #[arg(long, requires = "host")]
    prefix: Option<String>,
    /// Only these saved users (names or ids, comma-separated); all by default
    #[arg(long, value_delimiter = ',')]
    users: Vec<String>,
    /// Leave out the signed-out replay
    #[arg(long)]
    no_signed_out: bool,
    /// With --host: also replay requests that change data (POST, PUT, DELETE…)
    #[arg(long, requires = "host")]
    include_unsafe: bool,
    /// Wait this long between requests
    #[arg(long, value_name = "MS")]
    delay: Option<u64>,
    /// GraphQL: send each operation seen on this endpoint as everyone
    /// (the busiest endpoint when no URL is given)
    #[arg(long, value_name = "URL", num_args = 0..=1, default_missing_value = "", conflicts_with_all = ["ids", "host"])]
    graphql: Option<String>,
    /// GraphQL: only these operations (names, comma-separated); implies --graphql
    #[arg(long, value_delimiter = ',', value_name = "NAME", conflicts_with_all = ["ids", "host"])]
    op: Vec<String>,
    /// GraphQL: also send mutations, which change data
    #[arg(long)]
    mutations: bool,
    /// GraphQL: leave out sending each person's own request as everyone else
    #[arg(long)]
    no_owners: bool,
    /// GraphQL: leave out the operations nobody was seen calling
    #[arg(long)]
    no_unseen: bool,
    /// GraphQL: try unseen operations as this saved user (the one with the
    /// fewest rights by default)
    #[arg(long, value_name = "USER")]
    unseen_as: Option<String>,
}

/// Replays requests as every saved user (and signed out) and prints who got
/// what, the endpoints worth a look first.
pub fn access_cmd(ctx: &Ctx, a: AccessArgs) -> Result<()> {
    if a.graphql.is_some() || !a.op.is_empty() {
        return graphql_access(ctx, a);
    }
    if a.ids.is_empty() && a.host.is_none() {
        bail!("give request ids (`plonix access 12 15`), a branch (`plonix access --host api.example.com --prefix /api`) or a GraphQL endpoint (`plonix access --graphql`)");
    }
    let c = ctx.client()?;
    let user_ids = a.users.iter().map(|u| user_id(&c, u)).collect::<Result<Vec<_>>>()?;
    let v = c.post(
        "/api/access-check",
        json!({
            "targets": a.ids,
            "host": a.host,
            "prefix": a.prefix,
            "user_ids": user_ids,
            "include_anon": !a.no_signed_out,
            "include_unsafe": a.include_unsafe,
            "delay_ms": a.delay,
        }),
    )?;
    if ctx.json {
        return ctx.print_json(&v);
    }
    print!("{}", access_report(&v));
    Ok(())
}

/// The GraphQL access check: each operation seen on an endpoint as every
/// saved user and signed out.
fn graphql_access(ctx: &Ctx, a: AccessArgs) -> Result<()> {
    let c = ctx.client()?;
    let eps = c.get("/api/graphql")?;
    let eps = eps["endpoints"].as_array().cloned().unwrap_or_default();
    let want = a.graphql.as_deref().unwrap_or("").trim();
    let ep = if want.is_empty() { eps.first() } else { eps.iter().find(|e| e["url"].as_str() == Some(want)) };
    let Some(ep) = ep else {
        if eps.is_empty() {
            bail!("no GraphQL requests in this project's traffic yet");
        }
        let known: Vec<&str> = eps.iter().filter_map(|e| e["url"].as_str()).collect();
        bail!("no GraphQL requests to {} were captured; endpoints seen: {}", safe(want), known.join(", "));
    };
    let ops = ep["operations"].as_array().cloned().unwrap_or_default();
    let mut keys = vec![];
    for name in &a.op {
        let found = ops.iter().find(|o| o["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name.trim())) || o["key"].as_str() == Some(name.trim()));
        match found.and_then(|o| o["key"].as_str()) {
            Some(k) => keys.push(k.to_string()),
            None => {
                let known: Vec<&str> = ops.iter().filter_map(|o| o["name"].as_str()).collect();
                bail!("no operation named '{}' was seen on {}; seen: {}", safe(name), ep["url"].as_str().unwrap_or(""), known.join(", "));
            }
        }
    }
    let user_ids = a.users.iter().map(|u| user_id(&c, u)).collect::<Result<Vec<_>>>()?;
    let unseen_as = a.unseen_as.as_deref().map(|u| user_id(&c, u)).transpose()?;
    let v = c.post(
        "/api/graphql/access",
        json!({
            "url": ep["url"],
            "keys": keys,
            "user_ids": user_ids,
            "include_anon": !a.no_signed_out,
            "include_mutations": a.mutations,
            "owners": !a.no_owners,
            "unseen": !a.no_unseen && a.op.is_empty(),
            "unseen_as": unseen_as,
            "delay_ms": a.delay,
        }),
    )?;
    if ctx.json {
        return ctx.print_json(&v);
    }
    print!("{}", access_report(&v));
    Ok(())
}

/// A saved user's id from its id or name (case-insensitive).
pub fn user_id(c: &Client, who: &str) -> Result<String> {
    let who = who.trim();
    let v = c.get("/api/users/summary")?;
    let users = v["users"].as_array().cloned().unwrap_or_default();
    let found = users
        .iter()
        .find(|u| u["id"].as_str() == Some(who))
        .or_else(|| users.iter().find(|u| u["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(who))));
    match found.and_then(|u| u["id"].as_str()) {
        Some(id) => Ok(id.to_string()),
        None => {
            let known: Vec<&str> = users.iter().filter_map(|u| u["name"].as_str()).collect();
            if known.is_empty() {
                bail!("there are no saved users yet; add them on the Users screen")
            }
            bail!("there is no saved user '{}'; saved users: {}", safe(who), known.join(", "))
        }
    }
}

/// An Access check report as a table: one row per request, one column per
/// identity (status and size), with Plonix's notes underneath.
pub fn access_report(v: &Value) -> String {
    let ids = v["identities"].as_array().cloned().unwrap_or_default();
    let rows = v["rows"].as_array().cloned().unwrap_or_default();
    let mut out = String::new();
    let label = |i: &Value| clip(&safe(i["label"].as_str().unwrap_or("")), 14);
    out.push_str(&format!("{:<44}", "REQUEST"));
    for i in &ids {
        out.push_str(&format!(" {:<14}", label(i)));
    }
    out.push('\n');
    let mut looks = 0;
    for r in &rows {
        let line = match r["op_kind"].as_str() {
            Some(kind) => clip(&format!("{} {}", if kind == "mutation" { "M" } else { "Q" }, safe(r["path"].as_str().unwrap_or(""))), 43),
            None => clip(&format!("{} {}", r["method"].as_str().unwrap_or(""), safe(r["path"].as_str().unwrap_or(""))), 43),
        };
        out.push_str(&format!("{line:<44}"));
        for i in &ids {
            let cell = r["cells"].as_array().into_iter().flatten().find(|c| c["identity"] == i["id"]);
            let text = match cell {
                Some(c) if c["error"].is_string() => "error".to_string(),
                // A GraphQL answer: whether it carried data, else its error.
                Some(c) if c.get("data").is_some() => match (c["data"] == true, c["message"].as_str()) {
                    (true, _) => "data".to_string(),
                    (false, Some(m)) => clip(&safe(m), 13),
                    (false, None) => "no data".to_string(),
                },
                Some(c) => format!("{} {}", c["status"].as_u64().map(|s| s.to_string()).unwrap_or("-".into()), crate::render::human_size(c["len"].as_i64().unwrap_or(0))),
                None => "-".into(),
            };
            out.push_str(&format!(" {text:<14}"));
        }
        out.push('\n');
        let public = r["public"] == true;
        for n in r["notes"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            out.push_str(&format!("  {} {}\n", if public { " " } else { "!" }, safe(n)));
        }
        if !public && r["notes"].as_array().is_some_and(|n| !n.is_empty()) {
            looks += 1;
        }
    }
    let skipped: Vec<&str> = v["skipped"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if !skipped.is_empty() {
        if v.get("url").is_some() {
            out.push_str(&format!("\nLeft out {} (add --mutations to send mutations): {}\n", skipped.len(), safe(&skipped.join("; "))));
        } else {
            out.push_str(&format!("\nLeft out {} that change data (add --include-unsafe to replay them): {}\n", skipped.len(), skipped.join(", ")));
        }
    }
    out.push_str(&format!(
        "\n{} request(s), {} sent{}. {}\n",
        rows.len(),
        v["sent"].as_u64().unwrap_or(0),
        if v["truncated"] == true { ", stopped at the limit" } else { "" },
        match looks {
            0 => "Nothing stands out.".to_string(),
            1 => "1 is worth a look (marked !).".to_string(),
            n => format!("{n} are worth a look (marked !)."),
        }
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_marks_rows_to_look_at() {
        let v = json!({
            "identities": [{ "id": "alice", "label": "Alice" }, { "id": "anon", "label": "Signed out", "anon": true }],
            "rows": [
                { "method": "GET", "path": "/api/admin/users", "public": false, "notes": ["Signed out got the same page as Alice."],
                  "cells": [{ "identity": "alice", "status": 200, "len": 120 }, { "identity": "anon", "status": 200, "len": 120 }] },
                { "method": "GET", "path": "/", "public": true, "notes": ["Public: everyone got the same page, signed out too."],
                  "cells": [{ "identity": "alice", "status": 200, "len": 50 }] }
            ],
            "sent": 3, "truncated": false, "skipped": ["POST /api/orders"]
        });
        let out = access_report(&v);
        assert!(out.contains("GET /api/admin/users") && out.contains("! Signed out got"), "{out}");
        assert!(out.contains("1 is worth a look") && out.contains("Left out 1"), "{out}");
    }

    #[test]
    fn graphql_report_reads_answers() {
        let v = json!({
            "url": "https://api.example/graphql",
            "identities": [{ "id": "maya", "label": "Maya" }, { "id": "signed-out", "label": "Signed out", "anon": true }],
            "rows": [
                { "op_kind": "query", "method": "QUERY", "path": "Order · Dana's request, id 1043", "public": false, "notes": ["Maya got the same data as Dana's own request (id 1043)."],
                  "cells": [{ "identity": "maya", "status": 200, "len": 120, "data": true }, { "identity": "signed-out", "status": 200, "len": 60, "data": false, "message": "sign in to continue" }] }
            ],
            "sent": 2, "truncated": false, "skipped": ["mutation UpdateProfile"]
        });
        let out = access_report(&v);
        assert!(out.contains("Q Order · Dana's request") && out.contains("data") && out.contains("sign in to c"), "{out}");
        assert!(out.contains("add --mutations"), "{out}");
    }
}
