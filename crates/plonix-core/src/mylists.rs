//! Your own payload lists: lists the person uploaded, typed or made with
//! Claude on the Bench and saved under a name. They live in the Plonix home
//! (`~/.plonix/my-lists/`), so every project sees them, and they appear in
//! the Bench list picker and in `plonix bench lists` next to the built-in
//! lists.
//!
//! ```text
//! my-lists/<id>.json   {"plonix_my_list":1,"title":…,"values":[…],…}
//! ```
//!
//! A saved list is only data, like a list pack: values the person chooses to
//! send through the scope-gated Bench run. Agents cannot save or change one.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::detect::check_text;
use crate::listpack::{MAX_VALUE_LEN, MAX_VALUES_PER_LIST};
use crate::paths::{Home, write_private};

/// The most lists one person can keep.
pub const MAX_MY_LISTS: usize = 500;

/// Every saved list's id starts with this, so it never collides with a
/// built-in or Market list.
pub const ID_PREFIX: &str = "my-";

/// Which built-in and Market lists the person removed.
const HIDDEN_FILE: &str = "hidden.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MyList {
    pub plonix_my_list: u32,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Where it came from: "file", "typed" or "claude".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    pub values: Vec<String>,
}

/// What a client sends to save a list.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct NewList {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub source: String,
    pub values: Vec<String>,
}

/// A change to a saved list: a new name, new values, or both.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListChange {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub values: Option<Vec<String>>,
}

/// The saved lists in a Plonix home.
#[derive(Debug, Clone)]
pub struct MyLists {
    dir: PathBuf,
}

impl MyLists {
    pub fn new(home: &Home) -> Self {
        Self::at(&home.root.join("my-lists"))
    }

    pub fn at(dir: &Path) -> Self {
        Self { dir: dir.to_path_buf() }
    }

    /// Changes whenever a list is added, changed or removed.
    pub fn stamp(&self) -> Option<SystemTime> {
        let mut newest = std::fs::metadata(&self.dir).and_then(|m| m.modified()).ok()?;
        for e in std::fs::read_dir(&self.dir).ok()?.flatten() {
            if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                newest = newest.max(t);
            }
        }
        Some(newest)
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// Every saved list with its id, sorted by title. Files that fail to read
    /// are reported in the second value and left out.
    pub fn all(&self) -> (Vec<(String, MyList)>, Vec<String>) {
        let mut out = vec![];
        let mut problems = vec![];
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return (out, problems) };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".json") else { continue };
            if check_id(id).is_err() {
                continue;
            }
            match std::fs::read(e.path()).map_err(|e| e.to_string()).and_then(|b| parse(&b)) {
                Ok(l) => out.push((id.to_string(), l)),
                Err(e) => problems.push(format!("your list {id}: {e}")),
            }
        }
        out.sort_by(|a, b| a.1.title.to_lowercase().cmp(&b.1.title.to_lowercase()).then(a.0.cmp(&b.0)));
        (out, problems)
    }

    pub fn get(&self, id: &str) -> Result<Option<MyList>> {
        check_id(id).map_err(|e| anyhow!(e))?;
        match std::fs::read(self.path(id)) {
            Ok(b) => parse(&b).map(Some).map_err(|e| anyhow!(e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context("reading the list"),
        }
    }

    /// Saves a new list and returns its id.
    pub fn create(&self, new: NewList) -> Result<String> {
        let title = new.title.trim().to_string();
        let values = clean_values(new.values);
        check(&title, &values)?;
        check_text(&new.description, 300, true).map_err(|e| anyhow!("description: {e}"))?;
        let count = std::fs::read_dir(&self.dir).map(|d| d.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(ID_PREFIX)).count()).unwrap_or(0);
        if count >= MAX_MY_LISTS {
            bail!("you already have {MAX_MY_LISTS} saved lists; delete some first");
        }
        let id = self.free_id(&title);
        let now = crate::model::now_ms();
        let source = match new.source.as_str() {
            s @ ("file" | "typed" | "claude") => s.to_string(),
            _ => String::new(),
        };
        let list = MyList { plonix_my_list: 1, title, description: new.description, source, created_at: now, updated_at: now, values };
        self.write(&id, &list)?;
        Ok(id)
    }

    /// Renames a list or replaces its values. Its id stays the same, so runs
    /// that use it keep working.
    pub fn update(&self, id: &str, change: ListChange) -> Result<Option<MyList>> {
        let Some(mut list) = self.get(id)? else { return Ok(None) };
        if let Some(t) = change.title {
            list.title = t.trim().to_string();
        }
        if let Some(v) = change.values {
            list.values = clean_values(v);
        }
        check(&list.title, &list.values)?;
        list.updated_at = crate::model::now_ms();
        self.write(id, &list)?;
        Ok(Some(list))
    }

    pub fn remove(&self, id: &str) -> Result<bool> {
        check_id(id).map_err(|e| anyhow!(e))?;
        match std::fs::remove_file(self.path(id)) {
            Ok(()) => {
                // Touch the folder so the change is seen even where removing
                // a file leaves its modified time alone.
                let _ = std::fs::File::open(&self.dir).and_then(|f| f.set_modified(SystemTime::now()));
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e).context("removing the list"),
        }
    }

    fn hidden_path(&self) -> PathBuf {
        self.dir.join(HIDDEN_FILE)
    }

    /// Built-in and Market lists the person removed. They stay hidden until
    /// restored; an update of the pack does not bring them back.
    pub fn hidden(&self) -> BTreeSet<String> {
        std::fs::read(self.hidden_path()).ok().and_then(|b| serde_json::from_slice::<BTreeSet<String>>(&b).ok()).unwrap_or_default()
    }

    /// Removes a built-in or Market list from the picker.
    pub fn hide(&self, id: &str) -> Result<()> {
        let mut h = self.hidden();
        if h.insert(id.to_string()) {
            write_private(&self.hidden_path(), &serde_json::to_vec(&h)?)?;
        }
        Ok(())
    }

    /// Brings back one removed list, or all of them when `id` is `None`.
    /// Returns how many came back.
    pub fn restore(&self, id: Option<&str>) -> Result<usize> {
        let mut h = self.hidden();
        let before = h.len();
        match id {
            Some(id) => {
                h.remove(id);
            }
            None => h.clear(),
        }
        if h.len() != before {
            write_private(&self.hidden_path(), &serde_json::to_vec(&h)?)?;
        }
        Ok(before - h.len())
    }

    fn write(&self, id: &str, list: &MyList) -> Result<()> {
        let bytes = serde_json::to_vec(list)?;
        write_private(&self.path(id), &bytes)
    }

    /// `my-<slug of the title>`, numbered when that is taken.
    fn free_id(&self, title: &str) -> String {
        let mut slug = String::new();
        for c in title.chars().flat_map(char::to_lowercase) {
            if c.is_ascii_alphanumeric() {
                slug.push(c);
            } else if !slug.ends_with('-') && !slug.is_empty() {
                slug.push('-');
            }
        }
        let mut slug: String = slug.trim_matches('-').chars().take(30).collect();
        slug = slug.trim_end_matches('-').to_string();
        if slug.is_empty() {
            slug = "list".into();
        }
        let base = format!("{ID_PREFIX}{slug}");
        if !self.path(&base).exists() {
            return base;
        }
        (2..).map(|n| format!("{base}-{n}")).find(|id| !self.path(id).exists()).unwrap()
    }
}

/// Lines as they come from a file or a text box: trailing carriage returns
/// gone, empty lines dropped.
pub fn clean_values(values: Vec<String>) -> Vec<String> {
    values.into_iter().map(|v| v.strip_suffix('\r').map(str::to_string).unwrap_or(v)).filter(|v| !v.is_empty()).collect()
}

fn check(title: &str, values: &[String]) -> Result<()> {
    check_text(title, 80, false).map_err(|e| anyhow!("name: {e}"))?;
    if values.is_empty() {
        bail!("the list has no values");
    }
    if values.len() > MAX_VALUES_PER_LIST {
        bail!("the list has {} values; a list holds at most {MAX_VALUES_PER_LIST}", values.len());
    }
    for v in values {
        if v.len() > MAX_VALUE_LEN {
            bail!("a value is longer than {MAX_VALUE_LEN} bytes");
        }
        if v.chars().any(|c| c.is_control() && c != '\t') {
            bail!("a value contains control characters");
        }
    }
    Ok(())
}

fn parse(bytes: &[u8]) -> Result<MyList, String> {
    let l: MyList = serde_json::from_slice(bytes).map_err(|e| format!("not a saved list: {e}"))?;
    if l.plonix_my_list != 1 {
        return Err(format!("format {} is not supported", l.plonix_my_list));
    }
    check(&l.title, &l.values).map_err(|e| e.to_string())?;
    Ok(l)
}

fn check_id(id: &str) -> Result<(), String> {
    let ok = id.starts_with(ID_PREFIX) && id.len() <= 40 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok { Ok(()) } else { Err(format!("no saved list is called `{}`", crate::detect::clean(id, 40))) }
}

/// Values Claude wrote: the lines of the last fenced block in its answer, or
/// every line when it used none. Numbering and bullets are taken off, and
/// repeats dropped.
pub fn values_from_answer(answer: &str, max: usize) -> Vec<String> {
    let mut blocks = vec![];
    let mut cur: Option<Vec<&str>> = None;
    for line in answer.lines() {
        if line.trim_start().starts_with("```") {
            match cur.take() {
                Some(b) => blocks.push(b),
                None => cur = Some(vec![]),
            }
        } else if let Some(b) = cur.as_mut() {
            b.push(line);
        }
    }
    let lines: Vec<&str> = match blocks.pop() {
        Some(b) => b,
        None => answer.lines().collect(),
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for l in lines {
        let l = l.strip_suffix('\r').unwrap_or(l);
        if l.trim().is_empty() || l.len() > MAX_VALUE_LEN || l.chars().any(|c| c.is_control() && c != '\t') {
            continue;
        }
        if seen.insert(l.to_string()) {
            out.push(l.to_string());
        }
        if out.len() >= max {
            break;
        }
    }
    out
}

/// What the person tells Claude when asking for a list on the Bench.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListAsk {
    /// What the list is for, in their words.
    pub describe: String,
    /// How many values to aim for.
    #[serde(default)]
    pub count: Option<usize>,
    /// The request being run, for context: method and URL (marks removed).
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub url: String,
    /// The marked position: what it is ("id parameter"), where, and its value.
    #[serde(default)]
    pub position: String,
    #[serde(default)]
    pub value: String,
}

pub const DEFAULT_ASK_COUNT: usize = 50;
pub const MAX_ASK_COUNT: usize = 500;

/// The prompt that asks Claude Code for a list.
pub fn ask_prompt(ask: &ListAsk) -> Result<String> {
    let describe = ask.describe.trim();
    if describe.is_empty() {
        bail!("say what the list is for");
    }
    if describe.chars().count() > 1000 {
        bail!("keep the description under 1000 characters");
    }
    let count = ask.count.unwrap_or(DEFAULT_ASK_COUNT).clamp(1, MAX_ASK_COUNT);
    let one = |s: &str, max: usize| -> String { s.chars().filter(|c| !c.is_control()).take(max).collect() };
    let mut p = format!("Make a list of values for a Bench run in Plonix.\n\nWhat the person wants: {describe}\n\nAim for about {count} values.\n");
    if !ask.url.trim().is_empty() {
        p.push_str(&format!("\nThe request they are testing: {} {}\n", one(&ask.method, 10).to_uppercase(), one(&ask.url, 500)));
    }
    if !ask.position.trim().is_empty() {
        p.push_str(&format!("The values go into: {} (its value now: {})\n", one(&ask.position, 120), one(&ask.value, 200)));
    }
    p.push_str(
        "\nFit the list to this application where you can: a quick look at its hosts, endpoints or detected technology with the plonix tools helps, but keep it short. \
Order the values most useful first.\n\n\
Answer with one fenced code block that holds the list, one value per line, and nothing else inside it: no numbering, bullets, quotes or comments. \
You may add one short sentence after the block about what you included.",
    );
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new(title: &str, values: &[&str]) -> NewList {
        NewList { title: title.into(), values: values.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn create_rename_update_remove() {
        let dir = tempfile::tempdir().unwrap();
        let my = MyLists::at(&dir.path().join("my-lists"));
        assert!(my.all().0.is_empty());
        assert_eq!(my.stamp(), None);
        let id = my.create(new("API paths (Rails)", &["/admin\r", "", "/users"])).unwrap();
        assert_eq!(id, "my-api-paths-rails");
        assert!(my.stamp().is_some());
        assert_eq!(my.create(new("API paths (Rails)", &["x"])).unwrap(), "my-api-paths-rails-2");
        assert_eq!(my.create(new("Имена", &["x"])).unwrap(), "my-list");
        let l = my.get(&id).unwrap().unwrap();
        assert_eq!(l.values, vec!["/admin", "/users"]);

        let l = my.update(&id, ListChange { title: Some("Rails paths".into()), values: None }).unwrap().unwrap();
        assert_eq!(l.title, "Rails paths");
        assert_eq!(l.values.len(), 2);
        let (all, problems) = my.all();
        assert!(problems.is_empty());
        assert_eq!(all.len(), 3);
        assert!(my.update("my-nope", ListChange::default()).unwrap().is_none());
        assert!(my.update(&id, ListChange { title: Some(" ".into()), values: None }).is_err());

        assert!(my.remove(&id).unwrap());
        assert!(!my.remove(&id).unwrap());
        assert!(my.get("../etc").is_err());
        assert!(my.remove("digits").is_err());
    }

    #[test]
    fn hides_and_restores_other_lists() {
        let dir = tempfile::tempdir().unwrap();
        let my = MyLists::at(dir.path());
        assert!(my.hidden().is_empty());
        my.hide("digits").unwrap();
        my.hide("common-paths").unwrap();
        assert_eq!(my.hidden().into_iter().collect::<Vec<_>>(), vec!["common-paths", "digits"]);
        // The hidden set is not a saved list.
        assert!(my.all().0.is_empty() && my.all().1.is_empty());
        assert_eq!(my.restore(Some("digits")).unwrap(), 1);
        assert_eq!(my.restore(Some("digits")).unwrap(), 0);
        assert_eq!(my.restore(None).unwrap(), 1);
        assert!(my.hidden().is_empty());
    }

    #[test]
    fn refuses_bad_lists() {
        let dir = tempfile::tempdir().unwrap();
        let my = MyLists::at(dir.path());
        assert!(my.create(new("", &["a"])).is_err());
        assert!(my.create(new("x", &["", "\r"])).unwrap_err().to_string().contains("no values"));
        assert!(my.create(new("x", &["a\u{1b}[2J"])).unwrap_err().to_string().contains("control"));
        let big: Vec<String> = (0..=MAX_VALUES_PER_LIST).map(|n| n.to_string()).collect();
        let err = my.create(NewList { title: "big".into(), values: big, ..Default::default() }).unwrap_err().to_string();
        assert!(err.contains("at most 50000"), "{err}");
    }

    #[test]
    fn reads_values_from_claudes_answer() {
        let a = "Here you go:\n```text\n/admin\n/api/v1/users\n\n/admin\n```\nThese are common Rails routes.";
        assert_eq!(values_from_answer(a, 100), vec!["/admin", "/api/v1/users"]);
        assert_eq!(values_from_answer("a\nb\nc", 2), vec!["a", "b"]);
        // The last block wins, when Claude shows an example first.
        assert_eq!(values_from_answer("```\nx\n```\nbetter:\n```\ny\n```", 10), vec!["y"]);
    }

    #[test]
    fn prompt_carries_the_context() {
        assert!(ask_prompt(&ListAsk::default()).is_err());
        let p = ask_prompt(&ListAsk { describe: "usernames for an HR app".into(), count: Some(9999), method: "get".into(), url: "https://hr.example/api/users?name=bob".into(), position: "name parameter".into(), value: "bob".into() }).unwrap();
        assert!(p.contains("usernames for an HR app"));
        assert!(p.contains("about 500 values"));
        assert!(p.contains("GET https://hr.example/api/users?name=bob"));
        assert!(p.contains("name parameter (its value now: bob)"));
        assert!(p.contains("one fenced code block"));
    }
}
