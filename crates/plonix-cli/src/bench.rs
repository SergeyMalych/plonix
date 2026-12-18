//! `plonix bench`: Fuzz (payload runs) from the command line.
//!
//! Mark positions in the URL, a header or the body with `•…•`, point one or
//! more lists at them, and `bench run` sends the whole set through the engine.
//! Every request is a Bench send, so it only reaches hosts that are accepted
//! into scope.

use std::io::Read;

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use serde_json::{Value, json};

use plonix_core::listpack::ListLibrary;
use plonix_core::mylists::{ListChange, MyLists, NewList};

use crate::Ctx;

#[derive(Subcommand)]
pub enum BenchCmd {
    /// List the payload lists: your own, built-in and installed
    Lists,
    /// Save a list of your own from a file (one value per line) or '-' for stdin
    SaveList {
        /// What to call it, e.g. "Rails paths"
        name: String,
        /// The file to read, or '-' for stdin
        file: String,
    },
    /// Rename one of your own lists
    RenameList {
        /// Its id, as `plonix bench lists` shows it (my-…)
        id: String,
        /// The new name
        name: String,
    },
    /// Delete one of your own lists, or remove a built-in or Market list (restorable)
    DeleteList {
        /// Its id, as `plonix bench lists` shows it
        id: String,
    },
    /// Bring back removed built-in or Market lists (all of them, or one)
    RestoreLists {
        /// One list's id; all when left out
        id: Option<String>,
    },
    /// Fuzz: run payloads through the marked positions of a request (accepted hosts only)
    #[command(visible_alias = "fuzz")]
    Run(RunArgs),
}

#[derive(Args)]
pub struct RunArgs {
    /// The request URL; mark positions with •…•, e.g. 'https://h/api?id=•1•'
    pub url: String,
    /// HTTP method
    #[arg(short = 'X', long, default_value = "GET")]
    pub method: String,
    /// A request header (repeatable); values may contain •…•
    #[arg(short = 'H', long = "header", value_name = "NAME: VALUE")]
    pub headers: Vec<String>,
    /// The request body; may contain •…•, or '@file', or '-' for stdin
    #[arg(long, value_name = "TEXT|@FILE|-")]
    pub body: Option<String>,
    /// How to spread the values: sweep (one position at a time), parallel, matrix
    #[arg(long, default_value = "sweep")]
    pub mode: String,
    /// A list for the positions (repeatable): list:<id> (see `bench lists`), range:A-B[:STEP],
    /// values:a,b,c, @file (one per line) or - for stdin
    #[arg(long = "list", value_name = "SPEC")]
    pub lists: Vec<String>,
    /// Send the unmodified request first, as a baseline
    #[arg(long)]
    pub base: bool,
    /// Cap how many requests the run may send
    #[arg(long, value_name = "N")]
    pub max_requests: Option<usize>,
    /// Pause between requests, in milliseconds
    #[arg(long, value_name = "MS")]
    pub delay_ms: Option<u64>,
}

pub fn bench_cmd(ctx: &Ctx, cmd: BenchCmd) -> Result<()> {
    match cmd {
        BenchCmd::Lists => lists(ctx),
        BenchCmd::SaveList { name, file } => save_list(ctx, &name, &file),
        BenchCmd::RenameList { id, name } => {
            match MyLists::new(&ctx.home).update(&id, ListChange { title: Some(name), values: None })? {
                Some(l) => println!("Renamed {id} to \"{}\".", l.title),
                None => bail!("you have no list {id} (see `plonix bench lists`)"),
            }
            Ok(())
        }
        BenchCmd::DeleteList { id } => {
            let my = MyLists::new(&ctx.home);
            if !id.starts_with(plonix_core::mylists::ID_PREFIX) {
                if !ListLibrary::new(&ctx.home).load().lists.contains_key(&id) {
                    bail!("there is no list {id} (see `plonix bench lists`)");
                }
                ctx.home.ensure()?;
                my.hide(&id)?;
                println!("Removed {id}. Bring it back with `plonix bench restore-lists {id}`.");
                return Ok(());
            }
            if !my.remove(&id)? {
                bail!("you have no list {id} (see `plonix bench lists`)");
            }
            println!("Deleted {id}.");
            Ok(())
        }
        BenchCmd::RestoreLists { id } => {
            let n = MyLists::new(&ctx.home).restore(id.as_deref())?;
            println!("Restored {n} list{}.", if n == 1 { "" } else { "s" });
            Ok(())
        }
        BenchCmd::Run(a) => run(ctx, a),
    }
}

/// Reads the lists straight from the Plonix home, so this works with or
/// without a running engine.
fn lists(ctx: &Ctx) -> Result<()> {
    let set = ListLibrary::new(&ctx.home).load();
    let catalog = set.catalog();
    if ctx.json {
        let lists: Vec<Value> = catalog
            .iter()
            .map(|l| json!({ "id": l.id, "title": l.title, "description": l.description, "count": l.count, "pack": l.pack, "builtin": l.builtin, "mine": l.mine }))
            .collect();
        return ctx.print_json(&json!({ "lists": lists, "problems": set.problems }));
    }
    let print = |l: &&plonix_core::listpack::NamedList| {
        let about = if l.description.is_empty() { l.title.as_str() } else { l.description.as_str() };
        println!("  {:<24} {:>6}  {}", l.id, l.count, about);
    };
    let mine: Vec<_> = catalog.iter().filter(|l| l.mine).collect();
    if !mine.is_empty() {
        println!("Your lists:");
        mine.iter().for_each(|l| print(l));
        println!();
    }
    println!("Payload lists (use with --list list:<id>):");
    catalog.iter().filter(|l| !l.mine).for_each(|l| print(l));
    if mine.is_empty() {
        println!();
        println!("Save your own with: plonix bench save-list \"My list\" words.txt");
    }
    if !set.hidden.is_empty() {
        println!();
        println!("Removed ({}): {}. Bring them back with `plonix bench restore-lists`.", set.hidden.len(), set.hidden.iter().map(|l| l.id.as_str()).collect::<Vec<_>>().join(", "));
    }
    for p in &set.problems {
        eprintln!("warning: {p}");
    }
    Ok(())
}

fn save_list(ctx: &Ctx, name: &str, file: &str) -> Result<()> {
    let text = if file == "-" { read_source("-")? } else { std::fs::read_to_string(file).with_context(|| format!("reading {file}"))? };
    let values: Vec<String> = text.lines().map(str::to_string).collect();
    ctx.home.ensure()?;
    let id = MyLists::new(&ctx.home).create(NewList { title: name.to_string(), source: "file".into(), values, ..Default::default() })?;
    let count = MyLists::new(&ctx.home).get(&id)?.map_or(0, |l| l.values.len());
    if ctx.json {
        return ctx.print_json(&json!({ "id": id, "count": count }));
    }
    println!("Saved \"{name}\" as {id} ({count} values). Use it with --list list:{id}, or pick it on the Bench.");
    Ok(())
}

/// Builds the raw headers/body block the API expects from `--header`/`--body`.
fn raw_from(headers: &[String], body: Option<&str>) -> Result<String> {
    let mut out = String::new();
    for h in headers {
        if !h.contains(':') {
            bail!("header '{h}' is not 'Name: value'");
        }
        out.push_str(h);
        out.push('\n');
    }
    out.push('\n');
    if let Some(b) = body {
        out.push_str(&read_source(b)?);
    }
    Ok(out)
}

/// Resolves a value that may be inline text, `@file`, or `-` (stdin).
fn read_source(spec: &str) -> Result<String> {
    if spec == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s).context("reading stdin")?;
        Ok(s)
    } else if let Some(path) = spec.strip_prefix('@') {
        std::fs::read_to_string(path).with_context(|| format!("reading {path}"))
    } else {
        Ok(spec.to_string())
    }
}

/// Parses one `--list` spec into the API's list shape.
fn parse_list(spec: &str) -> Result<Value> {
    if let Some(id) = spec.strip_prefix("builtin:").or_else(|| spec.strip_prefix("list:")) {
        return Ok(json!({ "kind": "builtin", "id": id }));
    }
    if let Some(r) = spec.strip_prefix("range:") {
        let (range, step) = match r.split_once(':') {
            Some((a, b)) => (a, b.parse::<i64>().context("range step")?),
            None => (r, 1),
        };
        let (from, to) = range.split_once('-').context("a range looks like range:1-100[:step]")?;
        return Ok(json!({ "kind": "range", "from": from.trim().parse::<i64>().context("range start")?, "to": to.trim().parse::<i64>().context("range end")?, "step": step }));
    }
    let text = if let Some(v) = spec.strip_prefix("values:") {
        v.split(',').map(|s| s.to_string()).collect::<Vec<_>>()
    } else {
        // @file or - : one value per line.
        read_source(spec)?.lines().map(|l| l.to_string()).collect()
    };
    Ok(json!({ "kind": "values", "values": text }))
}

fn run(ctx: &Ctx, a: RunArgs) -> Result<()> {
    if a.lists.is_empty() {
        bail!("choose at least one list with --list (see `plonix bench lists`)");
    }
    let lists: Vec<Value> = a.lists.iter().map(|s| parse_list(s)).collect::<Result<_>>()?;
    let body = json!({
        "method": a.method.trim(),
        "url": a.url.trim(),
        "raw": raw_from(&a.headers, a.body.as_deref())?,
        "lists": lists,
        "mode": a.mode.trim(),
        "include_base": a.base,
        "max_requests": a.max_requests,
        "delay_ms": a.delay_ms,
    });
    let c = ctx.client()?;
    let v = c.post("/api/run", body)?;
    if ctx.json {
        return ctx.print_json(&v);
    }
    let sent = v["requests_sent"].as_u64().unwrap_or(0);
    let positions = v["positions"].as_u64().unwrap_or(0);
    println!("Ran {positions} position(s) in {} mode — {sent} request(s) sent (all in scope).", a.mode.trim());
    let rows = v["rows"].as_array().cloned().unwrap_or_default();
    if !rows.is_empty() {
        println!("\n{:<4} {:<7} {:>8} {:>8}  payload", "#", "status", "length", "ms");
        for row in &rows {
            let vals: Vec<&str> = row["values"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
            let tag = if row["baseline"].as_bool().unwrap_or(false) { " (baseline)" } else { "" };
            println!(
                "{:<4} {:<7} {:>8} {:>8}  {}{}",
                row["n"].as_u64().unwrap_or(0),
                row["status"].as_u64().map(|s| s.to_string()).unwrap_or_else(|| "ERR".into()),
                row["length"].as_u64().unwrap_or(0),
                row["duration_ms"].as_i64().unwrap_or(0),
                vals.join(" | "),
                tag,
            );
        }
        println!("\nEach request is in Traffic (search `source:replay`) and can become a finding.");
    }
    for note in v["notes"].as_array().cloned().unwrap_or_default() {
        if let Some(n) = note.as_str() {
            println!("Note: {n}");
        }
    }
    Ok(())
}
