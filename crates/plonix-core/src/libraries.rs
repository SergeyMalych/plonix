//! Libraries: names the JavaScript libraries in captured scripts, with their
//! versions, and the known issues of those versions.
//!
//! The patterns and issues come from the Retire.js repository (Apache 2.0,
//! see `store/libraries/README.md`). Everything here is passive: it reads
//! responses Plonix already recorded.

use crate::model::{header, Exchange};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// The Market feature this tool switches on.
pub const FEATURE: &str = "libraries";

const DATA: &str = include_str!("../../../store/libraries/retire.json");
/// How much of a script the content patterns read.
const MAX_BODY: usize = 2 * 1024 * 1024;
/// What a version looks like where the patterns write `§§version§§`.
const VERSION: &str = r"[0-9][0-9.a-z_\-]+";

#[derive(Deserialize)]
struct RawLib {
    extractors: RawExtractors,
    vulnerabilities: Vec<Issue>,
}

#[derive(Deserialize, Default)]
struct RawExtractors {
    #[serde(default)]
    uri: Vec<String>,
    #[serde(default)]
    filename: Vec<String>,
    #[serde(default)]
    filecontent: Vec<String>,
}

/// One known issue of a library, for a range of versions.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Issue {
    /// Versions before this one have it.
    #[serde(default)]
    pub below: Option<String>,
    /// And from this one on, when set.
    #[serde(default, rename = "atOrAbove", skip_serializing_if = "Option::is_none")]
    pub at_or_above: Option<String>,
    pub severity: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub info: Vec<String>,
}

struct Lib {
    name: String,
    uri: Vec<Regex>,
    filename: Vec<Regex>,
    content: Vec<Regex>,
    issues: Vec<Issue>,
}

fn compile(patterns: &[String]) -> Vec<Regex> {
    // Patterns the regex engine cannot take (back-references) are left out.
    patterns.iter().filter_map(|p| regex::RegexBuilder::new(&p.replace("§§version§§", VERSION)).size_limit(1 << 20).build().ok()).collect()
}

fn libs() -> &'static [Lib] {
    static LIBS: OnceLock<Vec<Lib>> = OnceLock::new();
    LIBS.get_or_init(|| {
        let raw: BTreeMap<String, RawLib> = serde_json::from_str(DATA).unwrap_or_default();
        raw.into_iter()
            .map(|(name, r)| Lib { name, uri: compile(&r.extractors.uri), filename: compile(&r.extractors.filename), content: compile(&r.extractors.filecontent), issues: r.vulnerabilities })
            .collect()
    })
}

/// How many libraries the data knows.
pub fn known() -> usize {
    libs().len()
}

/// A library found in one script.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Found {
    pub name: String,
    pub version: String,
    /// Where the version was read: `address`, `file name` or `content`.
    pub how: String,
    pub issues: Vec<Issue>,
}

/// Whether a response is a script worth reading.
pub fn is_script(ex: &Exchange) -> bool {
    let ct = header(&ex.resp_headers, "content-type").unwrap_or("").to_ascii_lowercase();
    let path = ex.path.to_ascii_lowercase();
    ex.status.is_some_and(|s| (200..300).contains(&s)) && (ct.contains("javascript") || ct.contains("ecmascript") || path.ends_with(".js") || path.ends_with(".mjs"))
}

fn first_version(res: &[Regex], text: &str) -> Option<String> {
    res.iter().find_map(|re| re.captures(text).and_then(|c| c.get(1)).map(|m| tidy(m.as_str())))
}

/// A version as written, without the build words a greedy match takes
/// from a file name, such as `3.7.1.slim.min` → `3.7.1`.
fn tidy(v: &str) -> String {
    let mut v = v.trim_end_matches(['.', '-', '_']);
    loop {
        let cut = ["min", "slim", "js", "pack", "packed", "prod", "production", "umd", "bundle", "esm", "dist", "full", "core"]
            .iter()
            .find_map(|w| v.strip_suffix(w).and_then(|r| r.strip_suffix(['.', '-', '_'])));
        match cut {
            Some(r) => v = r,
            None => return v.to_string(),
        }
    }
}

/// The libraries in one script response, each with the known issues of the
/// version found.
pub fn scan(ex: &Exchange) -> Vec<Found> {
    if !is_script(ex) {
        return vec![];
    }
    let url = ex.url();
    let file = ex.path.rsplit('/').next().unwrap_or("");
    let body = crate::codec::body_text(&ex.resp_headers, &ex.resp_body).unwrap_or_default();
    let body = &body[..floor_char(&body, MAX_BODY)];
    let mut out: Vec<Found> = vec![];
    for lib in libs() {
        let found = first_version(&lib.uri, &url)
            .map(|v| (v, "address"))
            .or_else(|| first_version(&lib.filename, file).map(|v| (v, "file name")))
            .or_else(|| first_version(&lib.content, body).map(|v| (v, "content")));
        if let Some((version, how)) = found
            && !out.iter().any(|f| f.name == lib.name)
        {
            out.push(Found { name: lib.name.clone(), issues: issues_for(&lib.issues, &version), version, how: how.into() });
        }
    }
    out
}

fn floor_char(s: &str, max: usize) -> usize {
    if s.len() <= max {
        return s.len();
    }
    (0..=max).rev().find(|&i| s.is_char_boundary(i)).unwrap_or(0)
}

/// The issues that a version falls in.
pub fn issues_for(issues: &[Issue], version: &str) -> Vec<Issue> {
    issues
        .iter()
        .filter(|i| i.below.as_deref().is_none_or(|b| compare(version, b) == Ordering::Less) && i.at_or_above.as_deref().is_none_or(|a| compare(version, a) != Ordering::Less))
        .cloned()
        .collect()
}

/// Compares two versions part by part, numbers as numbers. A part that is a
/// number on one side and a word on the other counts as equal.
pub fn compare(a: &str, b: &str) -> Ordering {
    let pa: Vec<&str> = a.split(['.', '-']).collect();
    let pb: Vec<&str> = b.split(['.', '-']).collect();
    for i in 0..pa.len().max(pb.len()) {
        let (x, y) = (pa.get(i).copied().unwrap_or("0"), pb.get(i).copied().unwrap_or("0"));
        let o = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            (Err(_), Err(_)) => x.cmp(y),
            _ => Ordering::Equal,
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}

/// The worst severity among issues: `high`, `medium`, `low` or empty.
pub fn worst(issues: &[Issue]) -> &'static str {
    let rank = |s: &str| match s {
        "critical" | "high" => 3,
        "medium" => 2,
        "low" => 1,
        _ => 0,
    };
    match issues.iter().map(|i| rank(&i.severity)).max().unwrap_or(0) {
        3 => "high",
        2 => "medium",
        1 => "low",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(path: &str, body: &str) -> Exchange {
        Exchange {
            scheme: "https".into(),
            host: "shop.test".into(),
            port: 443,
            method: "GET".into(),
            path: path.into(),
            status: Some(200),
            resp_headers: vec![("Content-Type".into(), "application/javascript".into())],
            resp_body: body.as_bytes().to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn the_data_loads_and_most_patterns_compile() {
        assert!(known() > 50);
        let jq = libs().iter().find(|l| l.name == "jquery").unwrap();
        assert!(jq.content.len() >= 5 && !jq.issues.is_empty());
    }

    #[test]
    fn versions_compare_part_by_part() {
        assert_eq!(compare("1.8.3", "1.9.0"), Ordering::Less);
        assert_eq!(compare("1.10.0", "1.9.9"), Ordering::Greater);
        assert_eq!(compare("3.5", "3.5.0"), Ordering::Equal);
        assert_eq!(compare("2.0.0-beta", "2.0.0"), Ordering::Equal);
        assert_eq!(compare("1.12.4", "1.12.4"), Ordering::Equal);
    }

    #[test]
    fn finds_jquery_by_content_and_name_and_its_issues() {
        let f = scan(&script("/static/app.js", "/*! jQuery v1.8.3 jquery.com | jquery.org/license */\n(function(e){})"));
        let jq = f.iter().find(|x| x.name == "jquery").expect("jquery found");
        assert_eq!((jq.version.as_str(), jq.how.as_str()), ("1.8.3", "content"));
        assert!(jq.issues.iter().any(|i| i.ids.iter().any(|id| id.starts_with("CVE-"))));
        assert_eq!(worst(&jq.issues), "medium");
        let named = scan(&script("/js/jquery-3.7.1.min.js", "x"));
        assert_eq!(named[0].version, "3.7.1");
        assert!(named[0].issues.is_empty(), "a current jQuery has no known issues");
        assert_eq!(tidy("3.5.1.slim.min"), "3.5.1");
        assert_eq!(tidy("2.0.0-beta"), "2.0.0-beta");
        let mut html = script("/a.js", "/*! jQuery v1.8.3 */");
        html.resp_headers = vec![("Content-Type".into(), "text/html".into())];
        html.path = "/a".into();
        assert!(scan(&html).is_empty(), "only scripts are read");
    }

    #[test]
    fn issue_ranges_hold() {
        let i = |below: &str, from: Option<&str>| Issue { below: Some(below.into()), at_or_above: from.map(Into::into), severity: "high".into(), summary: String::new(), ids: vec![], info: vec![] };
        let all = [i("1.9.0", None), i("3.5.0", Some("1.2.0")), i("4.0.0", Some("3.6.0"))];
        assert_eq!(issues_for(&all, "1.8.3").len(), 2);
        assert_eq!(issues_for(&all, "1.1.0").len(), 1);
        assert_eq!(issues_for(&all, "3.6.1").len(), 1);
        assert!(issues_for(&all, "4.0.0").is_empty());
    }
}
