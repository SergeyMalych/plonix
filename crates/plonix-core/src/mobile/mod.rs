//! Mobile: test an Android or iOS app the way you test a web app.
//!
//! A built-in Market tool. Plonix gets a test device ready by itself and
//! points it at Plonix, so the app's traffic shows up in Traffic:
//!
//! - **Android** ([`android`]): Plonix downloads Google's Android tools and a
//!   rootable emulator image into its own folder ([`sdk`]; no Android Studio
//!   or Java needed), starts the emulator, sends its traffic through Plonix,
//!   installs the Plonix certificate as a *system* certificate (Android 14
//!   keeps those in a module, which is handled too), and runs Frida inside the
//!   app to switch certificate pinning and root checks off ([`frida`]). A
//!   rooted phone plugged in over USB gets the same, and any phone gets the
//!   proxy. Then apps: install, open, stop, remove, their files and
//!   databases, their log, and checks read from their manifest ([`axml`]).
//! - **iOS** ([`ios`]): on a Mac with Xcode, the iOS Simulator: start one,
//!   trust the Plonix certificate in it, send its traffic through Plonix,
//!   install a simulator build, Frida inside it, its files and its log.
//!   The Simulator runs builds made for it, not App Store apps.
//!
//! Everything is the user's: the routes are user-only, and nothing is
//! installed, started or changed on a device until they press the button.

pub mod android;
pub mod axml;
pub mod frida;
pub mod ios;
pub mod sdk;
pub mod zip;

use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;

/// The tool feature this screen belongs to.
pub const FEATURE: &str = "mobile";

/// What a program printed and how it ended.
#[derive(Debug, Clone, Default)]
pub struct Out {
    pub ok: bool,
    pub out: Vec<u8>,
    pub err: String,
}

impl Out {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.out).replace("\r\n", "\n")
    }
    /// The first line worth showing when it failed.
    pub fn why(&self) -> String {
        let err = self.err.trim();
        let text = self.text();
        let s = if err.is_empty() { text.trim() } else { err };
        s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("no output").chars().take(300).collect()
    }
}

/// A command with no console window on Windows.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Runs a program to its end, or kills it after `timeout`.
pub fn exec(mut cmd: Command, timeout: Duration) -> Result<Out> {
    let name = cmd.get_program().to_string_lossy().to_string();
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => anyhow!("{} is not installed", Path::new(&name).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(name.clone())),
        _ => anyhow!("starting {name}: {e}"),
    })?;
    let mut so = child.stdout.take().context("no stdout")?;
    let se = child.stderr.take().context("no stderr")?;
    let out_t = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = so.read_to_end(&mut b);
        b
    });
    let err_t = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = se.take(256 * 1024).read_to_end(&mut b);
        b
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{} took longer than {} seconds", Path::new(&name).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(name), timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let out = out_t.join().unwrap_or_default();
    let err = String::from_utf8_lossy(&err_t.join().unwrap_or_default()).to_string();
    Ok(Out { ok: status.success(), out, err })
}

/// Quotes a value for a POSIX shell (the device's, or the Mac's).
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// An Android package name or an iOS bundle id: letters, digits, `.`, `_`, `-`.
pub fn valid_app_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 255 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) && !id.starts_with(['.', '-'])
}

/// One step of getting a device ready, as the screen lists it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Check {
    pub id: &'static str,
    pub title: String,
    /// "ok", "off", "warn", "fail" or (while a job runs it) "busy".
    pub state: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl Check {
    pub fn new(id: &'static str, title: impl Into<String>, state: &'static str, detail: impl Into<String>) -> Self {
        Self { id, title: title.into(), state, detail: detail.into() }
    }
}

/// A longer piece of work on a device (starting it, getting it ready,
/// installing an app), run in the background for the screen to follow.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Job {
    pub kind: String,
    pub device: String,
    pub running: bool,
    pub steps: Vec<Check>,
    pub error: Option<String>,
    /// Something to show when it went well, such as the app just installed.
    pub result: Option<String>,
}

static JOB: std::sync::Mutex<Option<Job>> = std::sync::Mutex::new(None);

pub fn job() -> Option<Job> {
    JOB.lock().unwrap().clone()
}

/// Lets a job tell the screen how far it is.
pub struct Steps;

impl Steps {
    /// Adds a step, or changes the one with this id.
    pub fn set(&self, id: &'static str, title: impl Into<String>, state: &'static str, detail: impl Into<String>) {
        if let Some(j) = JOB.lock().unwrap().as_mut() {
            let c = Check::new(id, title, state, detail);
            match j.steps.iter_mut().find(|s| s.id == id) {
                Some(s) => *s = c,
                None => j.steps.push(c),
            }
        }
    }
    pub fn result(&self, text: impl Into<String>) {
        if let Some(j) = JOB.lock().unwrap().as_mut() {
            j.result = Some(text.into());
        }
    }
}

/// Starts a job unless one is running.
pub fn run_job(kind: &str, device: &str, f: impl FnOnce(&Steps) -> Result<()> + Send + 'static) -> Result<Job> {
    let mut g = JOB.lock().unwrap();
    if let Some(j) = g.as_ref()
        && j.running
    {
        bail!("wait for “{}” to finish first", j.kind);
    }
    let job = Job { kind: kind.into(), device: device.into(), running: true, ..Job::default() };
    *g = Some(job.clone());
    drop(g);
    std::thread::Builder::new().name(format!("mobile-{kind}")).spawn(move || {
        let r = f(&Steps);
        if let Some(j) = JOB.lock().unwrap().as_mut() {
            j.running = false;
            if let Err(e) = r {
                tracing::warn!("mobile {}: {e:#}", j.kind);
                j.error = Some(format!("{e:#}"));
                for s in j.steps.iter_mut().filter(|s| s.state == "busy") {
                    s.state = "fail";
                }
            }
        }
    })?;
    Ok(job)
}

/// A file in an app's data, for the Files tab.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DataFile {
    pub path: String,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: i64,
    /// "database", "prefs", "text" or "file", from the name.
    pub kind: &'static str,
}

pub fn file_kind(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or("");
    if name.ends_with(".db") || name.ends_with(".sqlite") || name.ends_with(".sqlite3") || name.ends_with(".realm") {
        "database"
    } else if lower.contains("/shared_prefs/") || name.ends_with(".plist") {
        "prefs"
    } else if [".json", ".xml", ".txt", ".log", ".cfg", ".conf", ".ini", ".properties", ".yml", ".yaml", ".html", ".js", ".csv"].iter().any(|e| name.ends_with(e)) {
        "text"
    } else {
        "file"
    }
}

/// A SQLite database's tables and their first rows, read from a copy.
#[derive(Debug, Clone, Serialize)]
pub struct DbTable {
    pub name: String,
    pub rows: i64,
    pub columns: Vec<String>,
    pub sample: Vec<Vec<String>>,
}

/// `path` is a copy (with its `-wal` file next to it, if any), never the app's own file.
pub fn read_database(path: &Path) -> Result<Vec<DbTable>> {
    let conn = rusqlite::Connection::open(path).context("opening the database")?;
    let mut names: Vec<String> = vec![];
    {
        let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")?;
        for n in stmt.query_map([], |r| r.get::<_, String>(0))? {
            names.push(n?);
        }
    }
    let mut out = vec![];
    for name in names.into_iter().take(60) {
        let q = name.replace('"', "\"\"");
        let rows: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM \"{q}\""), [], |r| r.get(0)).unwrap_or(-1);
        let mut stmt = match conn.prepare(&format!("SELECT * FROM \"{q}\" LIMIT 50")) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let columns: Vec<String> = stmt.column_names().map(|c| c.to_string()).collect();
        let n = columns.len();
        let mut sample = vec![];
        let mut it = stmt.query([])?;
        while let Some(row) = it.next()? {
            let mut cells = vec![];
            for i in 0..n {
                use rusqlite::types::ValueRef;
                let v = match row.get_ref(i)? {
                    ValueRef::Null => String::new(),
                    ValueRef::Integer(i) => i.to_string(),
                    ValueRef::Real(f) => f.to_string(),
                    ValueRef::Text(t) => String::from_utf8_lossy(t).chars().take(400).collect(),
                    ValueRef::Blob(b) => format!("({} bytes)", b.len()),
                };
                cells.push(v);
            }
            sample.push(cells);
        }
        out.push(DbTable { name, rows, columns, sample });
    }
    Ok(out)
}

/// Words that make a stored value worth a look, for the Files tab and Checks.
pub fn looks_secret(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["password", "passwd", "secret", "token", "apikey", "api_key", "access_key", "private_key", "auth", "session", "jwt", "bearer", "credential", "pin_code"]
        .iter()
        .any(|w| n.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_and_ids() {
        assert_eq!(sh_quote("a'b"), "'a'\\''b'");
        assert!(valid_app_id("com.example.app"));
        assert!(valid_app_id("io.plonix.demo-1"));
        assert!(!valid_app_id("com.example;rm -rf /"));
        assert!(!valid_app_id(""));
        assert!(!valid_app_id("-x"));
    }

    #[test]
    fn kinds_of_file() {
        assert_eq!(file_kind("/data/data/a/databases/main.db"), "database");
        assert_eq!(file_kind("/data/data/a/shared_prefs/a.xml"), "prefs");
        assert_eq!(file_kind("/x/Library/Preferences/a.plist"), "prefs");
        assert_eq!(file_kind("/x/cfg.json"), "text");
        assert_eq!(file_kind("/x/blob"), "file");
        assert!(looks_secret("auth_token"));
        assert!(!looks_secret("theme"));
    }

    #[test]
    fn reads_a_database() {
        let dir = std::env::temp_dir().join(format!("plonix-mobile-db-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.db");
        let c = rusqlite::Connection::open(&p).unwrap();
        c.execute_batch("CREATE TABLE users(name TEXT, token TEXT); INSERT INTO users VALUES('maya','abc'); CREATE TABLE \"we\"\"ird\"(x BLOB); INSERT INTO \"we\"\"ird\" VALUES(x'0102');").unwrap();
        drop(c);
        let t = read_database(&p).unwrap();
        assert_eq!(t.len(), 2);
        let users = t.iter().find(|t| t.name == "users").unwrap();
        assert_eq!(users.rows, 1);
        assert_eq!(users.columns, vec!["name", "token"]);
        assert_eq!(users.sample[0], vec!["maya", "abc"]);
        assert_eq!(t.iter().find(|t| t.name == "we\"ird").unwrap().sample[0][0], "(2 bytes)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runs_a_program() {
        let mut c = command(if cfg!(windows) { "cmd" } else { "sh" });
        if cfg!(windows) {
            c.args(["/C", "echo hi"]);
        } else {
            c.args(["-c", "echo hi; echo oops >&2; exit 3"]);
        }
        let o = exec(c, Duration::from_secs(20)).unwrap();
        assert!(o.text().contains("hi"));
        if !cfg!(windows) {
            assert!(!o.ok);
            assert_eq!(o.why(), "oops");
        }
        assert!(exec(command("plonix-no-such-program"), Duration::from_secs(5)).unwrap_err().to_string().contains("not installed"));
    }
}
