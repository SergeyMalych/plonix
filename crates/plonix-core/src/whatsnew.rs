//! "What's new": the highlights of a release, shown once after Plonix updates.
//!
//! The notes are `CHANGELOG.md`, built into the binary, so they work offline
//! and always match the version that is running. Each entry's bold lead
//! ("**Yolo mode.**") is its title and the sentence after it its summary. An
//! entry may end with `<!-- try: map -->` (hidden wherever the changelog is
//! rendered): the window then offers a "Try it" button that opens that screen,
//! or `settings/agents` for a section of Settings.
//!
//! The card shows in the first project window that opens after an update, for
//! every release since the one last seen (the newest three). A fresh install
//! never shows it: the first run has its own welcome and walkthrough. What was
//! seen is kept in `whatsnew.json` in the Plonix folder, nothing is sent.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::paths::{Home, write_atomic};

const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");
/// At most this many releases are shown after a long gap between updates.
const MAX_RELEASES: usize = 3;
/// A summary longer than this is cut at a word.
const SUMMARY_LIMIT: usize = 240;
const DAY_MS: i64 = 86_400_000;

/// The version that is running.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Item {
    /// `new`, `improved` or `fixed`.
    pub kind: &'static str,
    pub title: String,
    /// The first sentence after the title.
    pub summary: String,
    /// The screen the "Try it" button opens, such as `map` or `settings/agents`.
    #[serde(rename = "try", skip_serializing_if = "Option::is_none")]
    pub try_view: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Release {
    pub version: String,
    pub date: String,
    pub items: Vec<Item>,
}

/// What a project window hears when it opens.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Check {
    pub show: bool,
    pub version: &'static str,
    pub releases: Vec<Release>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// The newest version whose notes were shown, or that was installed fresh.
    seen: String,
}

fn path(home: &Home) -> std::path::PathBuf {
    home.root.join("whatsnew.json")
}

fn read(home: &Home) -> Option<State> {
    std::fs::read(path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

fn write(home: &Home, seen: &str) -> Result<()> {
    std::fs::create_dir_all(&home.root)?;
    write_atomic(&path(home), &serde_json::to_vec_pretty(&State { seen: seen.to_string() })?)
}

static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Whether to show the card now, and the notes it shows. A fresh install is
/// marked as seen here, so it never shows the notes of the version it started with.
pub fn check(home: &Home) -> Result<Check> {
    let _held = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let today = crate::model::now_ms() / DAY_MS;
    let used_before = crate::star::first_day(home).is_some_and(|d| d < today);
    let (releases, mark) = decide(read(home).map(|s| s.seen), used_before, VERSION, &releases());
    if mark {
        write(home, VERSION)?;
    }
    Ok(Check { show: !releases.is_empty(), version: VERSION, releases })
}

/// The window put the card on screen: it will not show again for this version.
pub fn seen(home: &Home) -> Result<()> {
    let _held = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    if read(home).is_some_and(|s| newer(&s.seen, VERSION)) {
        return Ok(());
    }
    write(home, VERSION)
}

/// The notes of the running version (or the newest before it), for
/// "What's new" in the Help and Feedback menus.
pub fn current() -> Vec<Release> {
    releases().into_iter().filter(|r| !newer(&r.version, VERSION)).take(1).collect()
}

/// Which releases to show, and whether to record the running version as seen
/// right away (nothing to show, or a fresh install).
fn decide(seen: Option<String>, used_before: bool, current: &str, all: &[Release]) -> (Vec<Release>, bool) {
    match seen {
        // Plonix ran before this file existed, on an earlier day: an update
        // from a version that kept no record. Its own notes only.
        None if used_before => {
            let r: Vec<Release> = all.iter().filter(|r| r.version == current).cloned().collect();
            let empty = r.is_empty();
            (r, empty)
        }
        None => (Vec::new(), true),
        Some(seen) if newer(current, &seen) => {
            let r: Vec<Release> = all.iter().filter(|r| newer(&r.version, &seen) && !newer(&r.version, current)).take(MAX_RELEASES).cloned().collect();
            let empty = r.is_empty();
            (r, empty)
        }
        Some(_) => (Vec::new(), false),
    }
}

/// `a` is a later version than `b`. Anything after a `-` or `+` is ignored.
fn newer(a: &str, b: &str) -> bool {
    parts(a) > parts(b)
}

fn parts(v: &str) -> Vec<u64> {
    v.trim().trim_start_matches('v').split(['-', '+']).next().unwrap_or("").split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Every release in the built-in changelog, newest first.
pub fn releases() -> Vec<Release> {
    parse(CHANGELOG)
}

fn parse(md: &str) -> Vec<Release> {
    let mut out: Vec<Release> = Vec::new();
    let mut in_release = false;
    let mut kind = "improved";
    let mut item: Option<String> = None;
    let flush = |item: &mut Option<String>, out: &mut Vec<Release>, kind: &'static str| {
        if let (Some(text), Some(r)) = (item.take(), out.last_mut())
            && let Some(it) = parse_item(&text, kind)
        {
            r.items.push(it);
        }
    };
    for line in md.lines() {
        if let Some(head) = line.strip_prefix("## ") {
            flush(&mut item, &mut out, kind);
            in_release = false;
            let Some((version, rest)) = head.trim().strip_prefix('[').and_then(|h| h.split_once(']')) else { continue };
            if !version.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                continue;
            }
            in_release = true;
            kind = "improved";
            out.push(Release { version: version.to_string(), date: rest.trim().trim_start_matches(['-', '–', ' ']).to_string(), items: Vec::new() });
            continue;
        }
        if !in_release {
            continue;
        }
        if let Some(sec) = line.strip_prefix("### ") {
            flush(&mut item, &mut out, kind);
            kind = match sec.trim() {
                "Added" => "new",
                "Fixed" | "Security" => "fixed",
                _ => "improved",
            };
        } else if let Some(text) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            flush(&mut item, &mut out, kind);
            item = Some(text.to_string());
        } else if line.starts_with(' ') && !line.trim().is_empty() {
            if let Some(t) = item.as_mut() {
                t.push(' ');
                t.push_str(line.trim());
            }
        } else if line.starts_with('[') && line.contains("]: ") {
            flush(&mut item, &mut out, kind);
            in_release = false;
        } else if line.trim().is_empty() {
            flush(&mut item, &mut out, kind);
        }
    }
    flush(&mut item, &mut out, kind);
    out.retain(|r| !r.items.is_empty());
    out
}

fn parse_item(text: &str, kind: &'static str) -> Option<Item> {
    let (text, try_view) = take_try(text);
    let text = strip_links(text.trim());
    // "**Yolo mode.** One switch…" and "**The Bench is colored**: the request…"
    // lead with a heading; "**Large files** no longer slow the app." is one
    // sentence, which then is the title.
    let heading = text.strip_prefix("**").and_then(|t| t.split_once("**")).filter(|(title, rest)| {
        title.trim_end().ends_with(['.', ':', '!', '?']) || rest.starts_with([':', '.'])
    });
    let (title, rest) = match heading {
        Some((title, rest)) => (title.trim().trim_end_matches(['.', ':']).to_string(), rest.trim_start_matches([':', '.']).trim().to_string()),
        None => {
            let plain = text.replace("**", "");
            let (first, rest) = first_sentence(&plain);
            (first.trim_end_matches('.').to_string(), rest.to_string())
        }
    };
    if title.is_empty() {
        return None;
    }
    let (summary, _) = first_sentence(&rest);
    Some(Item { kind, title, summary: shorten(&capitalize(summary), SUMMARY_LIMIT), try_view })
}

/// Takes `<!-- try: view -->` out of an entry.
fn take_try(text: &str) -> (String, Option<String>) {
    let Some(start) = text.find("<!--") else { return (text.to_string(), None) };
    let Some(len) = text[start..].find("-->") else { return (text.to_string(), None) };
    let inner = text[start + 4..start + len].trim();
    let view = inner
        .strip_prefix("try:")
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '/' || c == '-'))
        .map(str::to_string);
    let mut rest = text[..start].to_string();
    rest.push_str(&text[start + len + 3..]);
    (rest.trim().to_string(), view)
}

/// `[text](url)` becomes `text`.
fn strip_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        match after.find("](").and_then(|close| after[close + 2..].find(')').map(|end| (close, close + 2 + end))) {
            Some((close, end)) if !after[..close].contains('[') => {
                out.push_str(&rest[..open]);
                out.push_str(&after[..close]);
                rest = &after[end + 1..];
            }
            _ => {
                out.push_str(&rest[..open + 1]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The first sentence, and what follows. A sentence ends at `.`, `!` or `?`
/// followed by a space and a capital letter, a `*` or a backtick, outside `code`.
fn first_sentence(text: &str) -> (&str, &str) {
    let mut in_code = false;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (i, &(at, c)) in chars.iter().enumerate() {
        if c == '`' {
            in_code = !in_code;
        }
        if in_code || !matches!(c, '.' | '!' | '?') {
            continue;
        }
        if chars.get(i + 1).map(|x| x.1) == Some(' ')
            && chars.get(i + 2).is_some_and(|x| x.1.is_uppercase() || matches!(x.1, '*' | '`'))
        {
            let end = at + c.len_utf8();
            return (&text[..end], text[end..].trim_start());
        }
    }
    (text, "")
}

fn capitalize(text: &str) -> String {
    let mut c = text.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let cut: String = text.chars().take(limit).collect();
    let end = cut.rfind(' ').unwrap_or(cut.len());
    format!("{}…", cut[..end].trim_end_matches([',', ';', ' ']))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD: &str = "# Changelog\n\n## [Unreleased]\n\n### Added\n- **Not yet.** Hidden.\n\n\
## [0.6.0] - 2027-01-02\n\n### Added\n- **Yolo mode.** One switch in [Settings](docs/agents.md) lets Claude act. It is off by default. <!-- try: settings/agents -->\n\
- **Found in scripts on the Map.** Endpoints show under their host.\n  They come first. <!-- try: map -->\n\n### Changed\n- **The Bench is colored**: the request line in the accent color.\n\n\
### Fixed\n- **Large files** no longer slow the app.\n- Shortcuts on a Mac answer only to ⌘. Ctrl+B no longer acts.\n\n\
## [0.5.9] - 2026-12-20\n\n### Fixed\n- **Bench tabs** keep their place. Before, `e.g. x. Y` jumped.\n\n\
## [0.5.8] - 2026-12-13\n\n### Added\n- **Old.** Old thing.\n\n[0.5.8]: https://example.com\n";

    #[test]
    fn reads_entries() {
        let all = parse(MD);
        assert_eq!(all.iter().map(|r| r.version.as_str()).collect::<Vec<_>>(), ["0.6.0", "0.5.9", "0.5.8"]);
        let r = &all[0];
        assert_eq!(r.date, "2027-01-02");
        assert_eq!(r.items.len(), 5);
        assert_eq!(r.items[0], Item { kind: "new", title: "Yolo mode".into(), summary: "One switch in Settings lets Claude act.".into(), try_view: Some("settings/agents".into()) });
        assert_eq!(r.items[1].summary, "Endpoints show under their host.");
        assert_eq!(r.items[1].try_view.as_deref(), Some("map"));
        assert_eq!((r.items[2].kind, r.items[2].title.as_str()), ("improved", "The Bench is colored"));
        assert_eq!(r.items[2].summary, "The request line in the accent color.");
        assert_eq!((r.items[3].kind, r.items[3].title.as_str(), r.items[3].summary.as_str()), ("fixed", "Large files no longer slow the app", ""));
        assert_eq!((r.items[4].title.as_str(), r.items[4].summary.as_str()), ("Shortcuts on a Mac answer only to ⌘", "Ctrl+B no longer acts."));
        assert_eq!(all[1].items[0].summary, "Before, `e.g. x. Y` jumped.");
    }

    #[test]
    fn the_real_changelog_reads() {
        let all = releases();
        assert!(all.len() > 5);
        assert!(all.iter().all(|r| r.items.iter().all(|i| !i.title.is_empty() && !i.title.contains("**"))));
        let views = ["traffic", "bench", "scope", "map", "users", "access", "callbacks", "findings", "agents", "graphql", "saml", "tokens", "market", "scans", "programs", "rules", "settings", "winapps", "domain", "libraries", "mobile"];
        for it in all.iter().flat_map(|r| &r.items) {
            if let Some(v) = &it.try_view {
                assert!(views.contains(&v.split('/').next().unwrap()), "unknown try target {v} in CHANGELOG.md");
            }
        }
    }

    #[test]
    fn versions_compare() {
        assert!(newer("0.5.10", "0.5.9"));
        assert!(newer("1.0.0", "0.9.9"));
        assert!(!newer("0.5.8", "0.5.8"));
        assert!(!newer("0.5.8-beta", "0.5.8"));
    }

    #[test]
    fn what_shows_when() {
        let all = parse(MD);
        let vs = |r: &[Release]| r.iter().map(|x| x.version.clone()).collect::<Vec<_>>();
        // Fresh install: nothing, and the version is recorded.
        assert_eq!(decide(None, false, "0.6.0", &all), (vec![], true));
        // Updated from a version that kept no record: this version only.
        let (r, mark) = decide(None, true, "0.6.0", &all);
        assert_eq!((vs(&r), mark), (vec!["0.6.0".to_string()], false));
        // Skipped a release: both.
        let (r, mark) = decide(Some("0.5.8".into()), true, "0.6.0", &all);
        assert_eq!((vs(&r), mark), (vec!["0.6.0".to_string(), "0.5.9".to_string()], false));
        // Already seen, or went back to an older version: nothing, and no write.
        assert_eq!(decide(Some("0.6.0".into()), true, "0.6.0", &all), (vec![], false));
        assert_eq!(decide(Some("0.6.0".into()), true, "0.5.9", &all), (vec![], false));
        // A version the changelog has no notes for: recorded, nothing shown.
        assert_eq!(decide(Some("0.6.0".into()), true, "0.6.1", &all), (vec![], true));
    }

    #[test]
    fn seen_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home { root: dir.path().to_path_buf() };
        // First run: recorded as seen, nothing shows.
        let c = check(&home).unwrap();
        assert!(!c.show);
        assert_eq!(read(&home).unwrap().seen, VERSION);
        write(&home, "0.0.1").unwrap();
        seen(&home).unwrap();
        assert_eq!(read(&home).unwrap().seen, VERSION);
        write(&home, "99.0.0").unwrap();
        seen(&home).unwrap();
        assert_eq!(read(&home).unwrap().seen, "99.0.0");
    }
}
