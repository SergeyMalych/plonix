//! `plonix saml`: the SAML sign-on messages seen in traffic, one decoded,
//! and the signature checks. Reads only, except `check`, which sends the
//! captured response again and changed copies of it, to hosts in scope.

use anyhow::{Result, bail};
use clap::Subcommand;
use serde_json::{Value, json};

use crate::Ctx;
use crate::render::{clip, safe};

#[derive(Subcommand)]
pub enum SamlCmd {
    /// The SAML messages in traffic, newest first (the default)
    List,
    /// One message decoded, with its signatures checked
    Show {
        /// The request id, as `plonix saml` lists it
        id: i64,
        /// Print the XML exactly as sent instead of laid out
        #[arg(long)]
        raw: bool,
    },
    /// Send the response again and changed copies of it, and say which the app took
    Check {
        /// The request id of a SAMLResponse
        id: i64,
        /// Who the changed copies claim to be
        #[arg(long = "as", value_name = "USER")]
        user: Option<String>,
    },
}

pub fn saml_cmd(ctx: &Ctx, cmd: Option<SamlCmd>) -> Result<()> {
    let c = ctx.client()?;
    match cmd.unwrap_or(SamlCmd::List) {
        SamlCmd::List => {
            let v = c.get("/api/saml")?;
            let ms = v["messages"].as_array().cloned().unwrap_or_default();
            if ctx.json {
                return ctx.print_json(&json!(ms));
            }
            if ms.is_empty() {
                bail!("no SAML messages in this project's traffic yet");
            }
            for m in &ms {
                println!(
                    "#{:<6} {:<12} {:<28} {} signature(s)  {} {}{}",
                    m["id"],
                    m["kind"].as_str().filter(|k| !k.is_empty()).or(m["param"].as_str()).unwrap_or(""),
                    clip(&safe(m["name_id"].as_str().unwrap_or("")), 28),
                    m["signatures"],
                    m["method"].as_str().unwrap_or(""),
                    safe(m["host"].as_str().unwrap_or("")),
                    safe(m["path"].as_str().unwrap_or("")),
                );
            }
            Ok(())
        }
        SamlCmd::Show { id, raw } => {
            let v = c.get(&format!("/api/saml/message?id={id}"))?;
            if ctx.json {
                return ctx.print_json(&v);
            }
            if let Some(p) = v["problem"].as_str() {
                bail!("{}", safe(p));
            }
            let s = &v["summary"];
            for (k, f) in [("Kind", "kind"), ("User", "name_id"), ("From", "issuer"), ("For", "audience"), ("Until", "not_on_or_after")] {
                if let Some(x) = s[f].as_str().filter(|x| !x.is_empty()) {
                    println!("{k:<6} {}", safe(x));
                }
            }
            for g in s["signatures"].as_array().cloned().unwrap_or_default() {
                println!("{}", signature_line(&g));
            }
            println!();
            let xml = if raw { v["message"]["xml"].as_str() } else { v["pretty"].as_str() };
            println!("{}", safe(xml.unwrap_or("")));
            Ok(())
        }
        SamlCmd::Check { id, user } => {
            let r = c.post("/api/saml/test", json!({ "id": id, "user": user }))?;
            if ctx.json {
                return ctx.print_json(&r);
            }
            if let Some(n) = r["note"].as_str() {
                println!("{}\n", safe(n));
            }
            println!("{:<26} {}", "Original", answer(&r["original"]));
            for row in r["rows"].as_array().cloned().unwrap_or_default() {
                let verdict = if row["control"] == true { "refusal".to_string() } else { row["verdict"].as_str().unwrap_or("").to_string() };
                println!("{:<26} {:<34} {}", row["label"].as_str().unwrap_or(""), answer(&row["cell"]), verdict);
            }
            Ok(())
        }
    }
}

fn signature_line(g: &Value) -> String {
    let ok = g["digest_ok"] == true && g["signature_ok"] == true;
    let cert = g["certificate"]["subject"].as_str().unwrap_or("no certificate");
    format!(
        "{} {:<9} {} · {}{}",
        if ok { "✓" } else { "✗" },
        g["covers"].as_str().unwrap_or("signature"),
        g["signature_method"].as_str().unwrap_or(""),
        safe(cert),
        g["problem"].as_str().map(|p| format!(" · {}", safe(p))).unwrap_or_default()
    )
}

fn answer(c: &Value) -> String {
    if let Some(e) = c["error"].as_str() {
        return clip(&safe(e), 34);
    }
    let loc = c["location"].as_str().filter(|l| !l.is_empty()).map(|l| format!(" → {}", safe(l))).unwrap_or_default();
    format!("{}{loc} · {} B", c["status"], c["len"])
}
