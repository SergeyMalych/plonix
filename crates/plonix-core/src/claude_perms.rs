//! Keeps Claude Code's own permission list in step with Yolo mode.
//!
//! Claude Code asks the person before it runs each tool of an MCP server
//! unless its settings allow that server. When the person turns on Yolo mode,
//! Plonix adds the rule `mcp__plonix` (every Plonix tool) to the `allow` list
//! of Claude Code's user settings, `~/.claude/settings.json` (or
//! `$CLAUDE_CONFIG_DIR/settings.json`). Turning Yolo mode off takes the rule
//! away again, but only if Plonix put it there: a rule the person added
//! themselves stays.
//!
//! Ask Claude runs inside Plonix already allow the Plonix tools on their
//! command line, so this is for the person's own Claude Code sessions.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};

/// The Claude Code permission rule that allows every tool of the `plonix`
/// MCP server.
pub const RULE: &str = "mcp__plonix";

/// Set to a file path to use instead of Claude Code's user settings (tests).
pub const SETTINGS_ENV: &str = "PLONIX_CLAUDE_SETTINGS";

/// Claude Code's user settings file.
pub fn settings_path() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(p) = var(SETTINGS_ENV) {
        return Some(p);
    }
    if cfg!(test) {
        // Unit tests never touch the real settings of whoever runs them.
        return None;
    }
    var("CLAUDE_CONFIG_DIR").or_else(|| crate::paths::user_home().map(|h| h.join(".claude"))).map(|d| d.join("settings.json"))
}

/// Puts the rule in or takes it out to match `on`. `added` says whether
/// Plonix added the rule earlier; the result says whether it is Plonix's
/// rule now. Failing to write is logged, never fatal: the person can still
/// answer Claude Code's questions.
pub fn sync(on: bool, added: bool) -> bool {
    let Some(path) = settings_path() else { return added };
    let r = if on { allow(&path).map(|now| now || added) } else { disallow(&path, added).map(|_| false) };
    r.unwrap_or_else(|e| {
        tracing::warn!("could not update Claude Code's permissions in {}: {e:#}", path.display());
        added
    })
}

/// Whether Claude Code's settings allow every Plonix tool right now.
pub fn allowed() -> bool {
    settings_path().and_then(|p| read(&p).ok()).is_some_and(|v| has_rule(&v))
}

/// Adds the rule. True when it was added, false when it was there already.
pub fn allow(path: &Path) -> Result<bool> {
    let mut v = read(path)?;
    if has_rule(&v) {
        return Ok(false);
    }
    let obj = v.as_object_mut().ok_or_else(|| anyhow!("{} is not a JSON object", path.display()))?;
    let perms = obj.entry("permissions").or_insert_with(|| json!({}));
    let perms = perms.as_object_mut().ok_or_else(|| anyhow!("\"permissions\" in {} is not an object", path.display()))?;
    let list = perms.entry("allow").or_insert_with(|| json!([]));
    list.as_array_mut().ok_or_else(|| anyhow!("\"permissions.allow\" in {} is not a list", path.display()))?.push(json!(RULE));
    write(path, &v)?;
    Ok(true)
}

/// Takes the rule out again when Plonix added it.
pub fn disallow(path: &Path, added: bool) -> Result<()> {
    if !added || !path.exists() {
        return Ok(());
    }
    let mut v = read(path)?;
    let Some(list) = v.pointer_mut("/permissions/allow").and_then(Value::as_array_mut) else { return Ok(()) };
    let before = list.len();
    list.retain(|r| r.as_str() != Some(RULE));
    if list.len() != before {
        write(path, &v)?;
    }
    Ok(())
}

fn has_rule(v: &Value) -> bool {
    v.pointer("/permissions/allow").and_then(Value::as_array).is_some_and(|l| l.iter().any(|r| r.as_str() == Some(RULE)))
}

/// The settings, or an empty object when there is no file yet. A file that
/// does not parse is left alone.
fn read(path: &Path) -> Result<Value> {
    match std::fs::read(path) {
        Ok(b) if b.iter().all(u8::is_ascii_whitespace) => Ok(json!({})),
        Ok(b) => serde_json::from_slice(&b).with_context(|| format!("{} is not valid JSON; leaving it as it is", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Writes through a temporary file, so Claude Code never reads half a file.
fn write(path: &Path, v: &Value) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.plonix-tmp");
    let mut text = serde_json::to_string_pretty(v)?;
    text.push('\n');
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_and_removes_only_its_own_rule() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".claude/settings.json");
        // No file yet: one is made with just the rule.
        assert!(allow(&path).unwrap());
        let v = read(&path).unwrap();
        assert_eq!(v["permissions"]["allow"], json!([RULE]));
        // Twice is once.
        assert!(!allow(&path).unwrap());
        disallow(&path, true).unwrap();
        assert_eq!(read(&path).unwrap()["permissions"]["allow"], json!([]));

        // The person's own settings and rules are kept.
        std::fs::write(&path, r#"{"model":"opus","permissions":{"allow":["Bash(ls:*)"],"deny":["WebFetch"]},"env":{"A":"1"}}"#).unwrap();
        assert!(allow(&path).unwrap());
        let v = read(&path).unwrap();
        assert_eq!(v["permissions"]["allow"], json!(["Bash(ls:*)", RULE]));
        assert_eq!((v["model"].as_str(), v["env"]["A"].as_str(), v["permissions"]["deny"][0].as_str()), (Some("opus"), Some("1"), Some("WebFetch")));
        disallow(&path, true).unwrap();
        assert_eq!(read(&path).unwrap()["permissions"]["allow"], json!(["Bash(ls:*)"]));

        // A rule the person added themselves stays when Yolo mode goes off.
        std::fs::write(&path, format!(r#"{{"permissions":{{"allow":["{RULE}"]}}}}"#)).unwrap();
        assert!(!allow(&path).unwrap());
        disallow(&path, false).unwrap();
        assert_eq!(read(&path).unwrap()["permissions"]["allow"], json!([RULE]));
    }

    #[test]
    fn a_broken_file_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(allow(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
        std::fs::write(&path, r#"{"permissions":{"allow":"oops"}}"#).unwrap();
        assert!(allow(&path).is_err());
    }
}
