//! Windows apps: looking at what a desktop app does on the Windows PC
//! Plonix runs on, without opening Event Viewer or mmc.
//!
//! Five views, each for the app the user picks (or every app):
//! - Events: what the app and Windows wrote to the event logs.
//! - LDAP: the directory servers the app talks to and, once recorded, the
//!   queries it makes (search base, filter, attributes).
//! - SMB: shares and sessions, connections to file servers, SMB client
//!   events, and the named pipes on this PC.
//! - Certificates: the user's and the machine's certificate stores.
//! - Certificate services (AD CS): the domain's certificate authorities, the
//!   templates they publish, and requesting a certificate for yourself.
//!
//! Everything is read through Windows' own PowerShell, which every Windows
//! has, so Plonix needs nothing installed. Values a script needs go in
//! through the environment, never into the script's text. Nothing here
//! sends anything to a target: the only thing that reaches another machine
//! is reading the directory (as the signed-in user) and a certificate
//! request, which goes out only when the user presses Request.
//!
//! Only recording LDAP queries needs administrator rights: Windows only
//! hands out query text through an event trace, which only an administrator
//! may start. Plonix asks Windows for them (one admin prompt) when the user
//! presses Record, and at no other time. The elevated helper starts the
//! trace, waits for Stop (or 30 minutes), stops it, removes the setting it
//! made and writes the events it read to a file Plonix reads back.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The id of the built-in feature (see [`crate::tool`]) that shows the
/// Windows apps screen.
pub const FEATURE: &str = "windows-apps";

/// Whether this build can look at Windows apps at all.
pub const AVAILABLE: bool = cfg!(windows);

/// Directory servers' ports: LDAP, LDAPS, Global Catalog and its TLS port.
pub const LDAP_PORTS: &[u16] = &[389, 636, 3268, 3269];
/// File servers' ports: SMB and NetBIOS session.
pub const SMB_PORTS: &[u16] = &[445, 139];

/// The SMB client's own logs.
pub const SMB_LOGS: &[&str] = &["Microsoft-Windows-SMBClient/Connectivity", "Microsoft-Windows-SMBClient/Operational", "Microsoft-Windows-SMBClient/Security"];

/// Logs read for an app unless the user picks others.
pub const DEFAULT_LOGS: &[&str] = &["Application", "System"];

const MAX_MESSAGE: usize = 4000;
const MAX_EVENTS: u32 = 2000;

/* ---------------- PowerShell ---------------- */

/// Lines every script starts with: UTF-8 output, errors stop the script.
#[cfg_attr(not(windows), allow(dead_code))]
const PRELUDE: &str = "$ProgressPreference='SilentlyContinue'; [Console]::OutputEncoding=[Text.Encoding]::UTF8; $ErrorActionPreference='Stop';\n";

/// PowerShell's -EncodedCommand form of a script: base64 of its UTF-16LE.
pub fn encode_command(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Runs a script in Windows PowerShell and returns what it printed.
#[cfg(windows)]
pub(crate) fn powershell(script: &str, env: &[(&str, String)], timeout: Duration) -> Result<String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand"])
        .arg(encode_command(&format!("{PRELUDE}{script}")))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let child = cmd.spawn().context("starting PowerShell")?;
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let out = match rx.recv_timeout(timeout) {
        Ok(out) => out.context("running PowerShell")?,
        Err(_) => {
            let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW).status();
            bail!("Windows took longer than {} seconds to answer", timeout.as_secs());
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout).trim_start_matches('\u{feff}').to_string();
    if !out.status.success() {
        bail!("{}", ps_error(&String::from_utf8_lossy(&out.stderr)));
    }
    Ok(stdout)
}

#[cfg(not(windows))]
pub(crate) fn powershell(_script: &str, _env: &[(&str, String)], _timeout: Duration) -> Result<String> {
    bail!("Windows apps works on Windows only")
}

/// The first useful line of a PowerShell error, without its position notes.
pub fn ps_error(stderr: &str) -> String {
    // PowerShell run from another process may write its errors as CLIXML.
    let plain;
    let stderr = if stderr.trim_start().starts_with("#< CLIXML") {
        plain = stderr
            .split("<S S=\"Error\">")
            .skip(1)
            .filter_map(|p| p.split("</S>").next())
            .collect::<String>()
            .replace("_x000D__x000A_", "\n")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&");
        plain.as_str()
    } else {
        stderr
    };
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("At line:") && !l.starts_with("+ ") && !l.starts_with("At "))
        .unwrap_or("PowerShell failed");
    let line = line.split_once(" : ").map(|(_, m)| m).unwrap_or(line);
    crate::detect::clean(line, 400)
}

/// Reads PowerShell's JSON for a list: nothing, one object or an array.
pub fn parse_list<T: DeserializeOwned>(json: &str) -> Result<Vec<T>> {
    let json = json.trim().trim_start_matches('\u{feff}');
    if json.is_empty() || json == "null" {
        return Ok(vec![]);
    }
    let v: Value = serde_json::from_str(json).context("reading what Windows answered")?;
    let items = match v {
        Value::Array(a) => a,
        Value::Null => vec![],
        other => vec![other],
    };
    Ok(items.into_iter().filter_map(|i| serde_json::from_value(i).ok()).collect())
}

pub(crate) fn parse_one<T: DeserializeOwned>(json: &str) -> Result<T> {
    serde_json::from_str(json.trim().trim_start_matches('\u{feff}')).context("reading what Windows answered")
}

/// A JSON number or string as text (PowerShell writes either).
pub(crate) fn de_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Null => String::new(),
        Value::String(s) => s,
        other => other.to_string(),
    })
}

/* ---------------- Apps ---------------- */

#[derive(Debug, Clone, Deserialize)]
struct RawProcess {
    pid: u32,
    name: String,
    #[serde(default, deserialize_with = "de_text")]
    path: String,
    #[serde(default, deserialize_with = "de_text")]
    title: String,
}

/// A running app: every process with the same program name.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct App {
    /// The program's name without `.exe`, as Windows names the process.
    pub name: String,
    /// The program file, `foo.exe`.
    pub exe: String,
    pub path: String,
    /// A window title, when the app shows a window.
    pub title: String,
    pub pids: Vec<u32>,
}

const APPS_PS: &str = r#"
$out = [System.Collections.ArrayList]::new()
foreach ($p in Get-Process) {
  $path = $null; try { $path = $p.Path } catch { }
  if (-not $path) { continue }
  [void]$out.Add([pscustomobject]@{ pid = $p.Id; name = $p.ProcessName; path = $path; title = $p.MainWindowTitle })
}
ConvertTo-Json -InputObject @($out) -Compress
"#;

/// The apps running now, the ones with a window first.
pub fn apps() -> Result<Vec<App>> {
    Ok(group_apps(parse_list(&powershell(APPS_PS, &[], Duration::from_secs(30))?)?))
}

fn group_apps(raw: Vec<RawProcess>) -> Vec<App> {
    let mut by: BTreeMap<String, App> = BTreeMap::new();
    for p in raw {
        let key = p.name.to_lowercase();
        let exe = p.path.rsplit(['\\', '/']).next().filter(|f| !f.is_empty()).map(str::to_string).unwrap_or_else(|| format!("{}.exe", p.name));
        let app = by.entry(key).or_insert_with(|| App { name: p.name.clone(), exe, path: p.path.clone(), title: String::new(), pids: vec![] });
        if app.title.is_empty() && !p.title.trim().is_empty() {
            app.title = p.title.trim().to_string();
        }
        app.pids.push(p.pid);
    }
    let mut apps: Vec<App> = by.into_values().collect();
    for a in &mut apps {
        a.pids.sort_unstable();
    }
    apps.sort_by(|a, b| a.title.is_empty().cmp(&b.title.is_empty()).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    apps
}

/// The app a view is about: its name and the processes it runs as now.
#[derive(Debug, Clone, Default)]
pub struct Target {
    /// Lower-case program name without `.exe`; empty means every app.
    pub name: String,
    pub pids: BTreeSet<u32>,
}

impl Target {
    /// The app named `name` (with or without `.exe`), and its processes now.
    pub fn find(name: &str) -> Result<Target> {
        let name = app_key(name);
        if name.is_empty() {
            return Ok(Target::default());
        }
        let pids = apps().unwrap_or_default().into_iter().find(|a| a.name.to_lowercase() == name).map(|a| a.pids.into_iter().collect()).unwrap_or_default();
        Ok(Target { name, pids })
    }

    pub fn any(&self) -> bool {
        self.name.is_empty()
    }

    /// Whether a process belongs to the app.
    pub fn owns(&self, pid: Option<u32>, process: &str) -> bool {
        self.any() || pid.is_some_and(|p| self.pids.contains(&p)) || app_key(process) == self.name
    }
}

/// `Foo.exe` → `foo`.
pub fn app_key(name: &str) -> String {
    let n = name.trim().to_lowercase();
    n.strip_suffix(".exe").unwrap_or(&n).to_string()
}

/// A program name Windows could have: no path, quotes or wildcards.
pub fn valid_exe(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty() && n.len() <= 200 && !n.chars().any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\'' | '`' | '$') || c.is_control())
}

/* ---------------- Events ---------------- */

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub time: String,
    pub log: String,
    #[serde(default, deserialize_with = "de_text")]
    pub provider: String,
    pub id: u32,
    /// 1 critical, 2 error, 3 warning, 4 information, 0 or 5 other.
    #[serde(default)]
    pub level: u8,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default, deserialize_with = "de_text")]
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Events {
    #[serde(default)]
    pub events: Vec<Event>,
    /// Logs only an administrator may read.
    #[serde(default)]
    pub denied: Vec<String>,
    /// Logs this PC does not have.
    #[serde(default)]
    pub missing: Vec<String>,
}

const EVENTS_PS: &str = r#"
$start = (Get-Date).AddMinutes(-[int]$env:PLONIX_MINUTES)
$max = [int]$env:PLONIX_MAX
$out = [System.Collections.ArrayList]::new(); $denied = @(); $missing = @()
foreach ($log in ($env:PLONIX_LOGS -split "`n" | Where-Object { $_ })) {
  try { $evs = @(Get-WinEvent -FilterHashtable @{ LogName = $log; StartTime = $start } -MaxEvents $max -ErrorAction Stop) }
  catch {
    $m = "$($_.Exception.Message) $($_.FullyQualifiedErrorId)"
    if ($m -match 'NoMatchingEventsFound|No events were found') { continue }
    if ($m -match 'unauthorized|denied') { $denied += $log } else { $missing += $log }
    continue
  }
  foreach ($e in $evs) {
    $msg = ''; try { $msg = $e.Message } catch { }
    [void]$out.Add([pscustomobject]@{ time = $e.TimeCreated.ToUniversalTime().ToString('o'); log = $e.LogName; provider = $e.ProviderName; id = $e.Id; level = [int]$e.Level; pid = $e.ProcessId; message = $msg })
  }
}
ConvertTo-Json -InputObject ([pscustomobject]@{ events = @($out); denied = @($denied); missing = @($missing) }) -Compress -Depth 3
"#;

/// Events written to `logs` in the last `minutes`, newest first, kept to the
/// ones about `target`.
pub fn events(logs: &[String], minutes: u32, max: u32, target: &Target) -> Result<Events> {
    let logs: Vec<&String> = logs.iter().filter(|l| valid_log(l)).collect();
    if logs.is_empty() {
        return Ok(Events::default());
    }
    let env = [
        ("PLONIX_LOGS", logs.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n")),
        ("PLONIX_MINUTES", minutes.clamp(1, 60 * 24 * 30).to_string()),
        ("PLONIX_MAX", max.clamp(1, MAX_EVENTS).to_string()),
    ];
    let mut out: Events = parse_one(&powershell(EVENTS_PS, &env, Duration::from_secs(60))?)?;
    out.events = filter_events(std::mem::take(&mut out.events), target);
    Ok(out)
}

/// The events about an app (its own source, its processes, or naming its
/// program), newest first, with long messages cut.
pub fn filter_events(mut events: Vec<Event>, target: &Target) -> Vec<Event> {
    let exe = format!("{}.exe", target.name);
    events.retain(|e| {
        if target.any() {
            return true;
        }
        let provider = e.provider.to_lowercase();
        (target.name.len() >= 3 && provider.contains(&target.name))
            || e.pid.is_some_and(|p| target.pids.contains(&p))
            || e.message.to_lowercase().contains(&exe)
    });
    for e in &mut events {
        if e.message.chars().count() > MAX_MESSAGE {
            e.message = e.message.chars().take(MAX_MESSAGE).collect::<String>() + "…";
        }
        e.message = e.message.trim().to_string();
    }
    events.sort_by(|a, b| b.time.cmp(&a.time));
    events
}

/// A log name as Windows spells them: letters, digits, spaces and `-_/.%`.
pub fn valid_log(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty() && n.len() <= 256 && n.chars().all(|c| c.is_alphanumeric() || " -_/.%()".contains(c))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Log {
    pub name: String,
    #[serde(default)]
    pub count: u64,
}

const LOGS_PS: &str = r#"
$out = [System.Collections.ArrayList]::new()
foreach ($l in @(Get-WinEvent -ListLog * -ErrorAction SilentlyContinue)) {
  if ($l.RecordCount -gt 0) { [void]$out.Add([pscustomobject]@{ name = $l.LogName; count = $l.RecordCount }) }
}
ConvertTo-Json -InputObject @($out) -Compress
"#;

/// The logs on this PC that hold anything.
pub fn logs() -> Result<Vec<Log>> {
    let mut logs: Vec<Log> = parse_list(&powershell(LOGS_PS, &[], Duration::from_secs(60))?)?;
    logs.sort_by_key(|l| l.name.to_lowercase());
    Ok(logs)
}

/// The logs worth reading for an app: the defaults, plus any log named
/// after it.
pub fn logs_for(all: &[Log], target: &Target) -> Vec<String> {
    let mut out: Vec<String> = DEFAULT_LOGS.iter().map(|s| s.to_string()).collect();
    if target.name.len() >= 3 {
        out.extend(all.iter().filter(|l| l.name.to_lowercase().contains(&target.name)).map(|l| l.name.clone()));
    }
    out
}

/* ---------------- Connections ---------------- */

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Connection {
    pub local: String,
    pub local_port: u16,
    pub remote: String,
    pub remote_port: u16,
    #[serde(default, deserialize_with = "de_text")]
    pub state: String,
    pub pid: u32,
    #[serde(default, deserialize_with = "de_text")]
    pub process: String,
}

const CONNECTIONS_PS: &str = r#"
$ports = @($env:PLONIX_PORTS -split ',' | ForEach-Object { [uint16]$_ })
$names = @{}; foreach ($p in Get-Process) { $names[[int]$p.Id] = $p.ProcessName }
$out = [System.Collections.ArrayList]::new()
foreach ($c in @(Get-NetTCPConnection -RemotePort $ports -ErrorAction SilentlyContinue)) {
  [void]$out.Add([pscustomobject]@{ local = $c.LocalAddress; local_port = $c.LocalPort; remote = $c.RemoteAddress; remote_port = $c.RemotePort; state = [string]$c.State; pid = [int]$c.OwningProcess; process = $names[[int]$c.OwningProcess] })
}
ConvertTo-Json -InputObject @($out) -Compress
"#;

/// Open TCP connections to the given remote ports, from the target app.
/// Needs no administrator rights.
pub fn connections(ports: &[u16], target: &Target) -> Result<Vec<Connection>> {
    let env = [("PLONIX_PORTS", ports.iter().map(u16::to_string).collect::<Vec<_>>().join(","))];
    let all: Vec<Connection> = parse_list(&powershell(CONNECTIONS_PS, &env, Duration::from_secs(30))?)?;
    Ok(all.into_iter().filter(|c| target.owns(Some(c.pid), &c.process)).collect())
}

/* ---------------- Domain ---------------- */

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Domain {
    #[serde(default)]
    pub joined: bool,
    #[serde(default, deserialize_with = "de_text")]
    pub domain: String,
    #[serde(default, deserialize_with = "de_text")]
    pub user: String,
    /// The domain controller that signed the user in.
    #[serde(default, deserialize_with = "de_text")]
    pub dc: String,
}

const DOMAIN_PS: &str = r#"
$cs = Get-CimInstance Win32_ComputerSystem
ConvertTo-Json -InputObject ([pscustomobject]@{ joined = [bool]$cs.PartOfDomain; domain = $cs.Domain; user = "$env:USERDOMAIN\$env:USERNAME"; dc = ($env:LOGONSERVER -replace '^\\\\', '') }) -Compress
"#;

/// Whether this PC is in a domain, and who is signed in.
pub fn domain() -> Result<Domain> {
    parse_one(&powershell(DOMAIN_PS, &[], Duration::from_secs(30))?)
}

/* ---------------- SMB ---------------- */

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Mapping {
    #[serde(default, deserialize_with = "de_text")]
    pub local: String,
    #[serde(default, deserialize_with = "de_text")]
    pub remote: String,
    #[serde(default, deserialize_with = "de_text")]
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SmbSession {
    #[serde(default, deserialize_with = "de_text")]
    pub server: String,
    #[serde(default, deserialize_with = "de_text")]
    pub share: String,
    #[serde(default, deserialize_with = "de_text")]
    pub user: String,
    #[serde(default, deserialize_with = "de_text")]
    pub dialect: String,
    #[serde(default)]
    pub opens: Option<u64>,
    #[serde(default)]
    pub signed: Option<bool>,
    #[serde(default)]
    pub encrypted: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SmbState {
    #[serde(default)]
    pub mappings: Vec<Mapping>,
    #[serde(default)]
    pub sessions: Vec<SmbSession>,
    /// Windows shows open sessions to administrators only.
    #[serde(default)]
    pub sessions_denied: bool,
    #[serde(default)]
    pub pipes: Vec<String>,
}

const SMB_PS: &str = r#"
$maps = @(); try { $maps = @(Get-SmbMapping -ErrorAction Stop | ForEach-Object { [pscustomobject]@{ local = $_.LocalPath; remote = $_.RemotePath; status = [string]$_.Status } }) } catch { }
$sessions = @(); $denied = $false
try { $sessions = @(Get-SmbConnection -ErrorAction Stop | ForEach-Object { [pscustomobject]@{ server = $_.ServerName; share = $_.ShareName; user = $_.UserName; dialect = [string]$_.Dialect; opens = $_.NumOpens; signed = $_.Signed; encrypted = $_.Encrypted } }) } catch { $denied = $true }
$pipes = @(); try { $pipes = @([System.IO.Directory]::GetFiles('\\.\pipe\') | ForEach-Object { $_ -replace '^\\\\\.\\pipe\\', '' }) } catch { }
ConvertTo-Json -InputObject ([pscustomobject]@{ mappings = $maps; sessions = $sessions; sessions_denied = $denied; pipes = $pipes }) -Compress -Depth 3
"#;

/// Mapped shares, open SMB sessions and this PC's named pipes.
pub fn smb() -> Result<SmbState> {
    let mut s: SmbState = parse_one(&powershell(SMB_PS, &[], Duration::from_secs(30))?)?;
    s.pipes.sort_by_key(|p| p.to_lowercase());
    s.pipes.dedup();
    Ok(s)
}

/* ---------------- Certificates ---------------- */

#[derive(Debug, Clone, Deserialize)]
struct RawCert {
    location: String,
    store: String,
    thumbprint: String,
    #[serde(default, deserialize_with = "de_text")]
    friendly: String,
    #[serde(default)]
    has_key: bool,
    der: String,
}

/// A certificate in one of Windows' stores, with what its contents say.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Cert {
    /// `CurrentUser` or `LocalMachine`.
    pub location: String,
    /// The store's name: `My` (Personal), `Root`, `CA`, ...
    pub store: String,
    pub thumbprint: String,
    pub subject: String,
    pub issuer: String,
    pub not_before: i64,
    pub not_after: i64,
    pub friendly: String,
    /// Windows holds the private key for it.
    pub has_key: bool,
    /// What it may be used for, in words.
    pub uses: Vec<String>,
    /// DNS names, e-mail addresses and sign-in names it carries.
    pub names: Vec<String>,
    pub key: String,
    pub self_signed: bool,
    pub is_ca: bool,
    /// The certificate itself (DER, base64), for exporting.
    pub der: String,
}

const CERTS_PS: &str = r#"
$out = [System.Collections.ArrayList]::new()
foreach ($loc in 'CurrentUser', 'LocalMachine') {
  foreach ($name in 'My', 'Root', 'CA', 'AuthRoot', 'TrustedPeople', 'TrustedPublisher', 'Disallowed', 'Remote Desktop', 'WebHosting', 'SmartCardRoot') {
    $st = [System.Security.Cryptography.X509Certificates.X509Store]::new($name, [System.Security.Cryptography.X509Certificates.StoreLocation]$loc)
    try { $st.Open([System.Security.Cryptography.X509Certificates.OpenFlags]'ReadOnly, OpenExistingOnly') } catch { continue }
    foreach ($c in $st.Certificates) {
      [void]$out.Add([pscustomobject]@{ location = $loc; store = $name; thumbprint = $c.Thumbprint; friendly = $c.FriendlyName; has_key = [bool]$c.HasPrivateKey; der = [Convert]::ToBase64String($c.RawData) })
    }
    $st.Close()
  }
}
ConvertTo-Json -InputObject @($out) -Compress
"#;

/// Every certificate in the user's and the machine's stores.
pub fn certs() -> Result<Vec<Cert>> {
    let raw: Vec<RawCert> = parse_list(&powershell(CERTS_PS, &[], Duration::from_secs(60))?)?;
    Ok(raw.into_iter().filter_map(describe_cert).collect())
}

/// Names for the extended key usages a tester meets.
const EKU_NAMES: &[(&str, &str)] = &[
    ("1.3.6.1.5.5.7.3.1", "Server"),
    ("1.3.6.1.5.5.7.3.2", "Client sign-in"),
    ("1.3.6.1.5.5.7.3.3", "Code signing"),
    ("1.3.6.1.5.5.7.3.4", "E-mail"),
    ("1.3.6.1.5.5.7.3.8", "Time stamping"),
    ("1.3.6.1.5.5.7.3.9", "OCSP signing"),
    ("1.3.6.1.4.1.311.20.2.2", "Smart card sign-in"),
    ("1.3.6.1.5.2.3.4", "Kerberos sign-in"),
    ("1.3.6.1.4.1.311.10.3.4", "File encryption"),
    ("1.3.6.1.4.1.311.20.2.1", "Certificate request agent"),
    ("2.5.29.37.0", "Any purpose"),
];

/// Usages that let a certificate sign someone in.
pub const SIGN_IN_EKUS: &[&str] = &["1.3.6.1.5.5.7.3.2", "1.3.6.1.4.1.311.20.2.2", "1.3.6.1.5.2.3.4", "2.5.29.37.0"];

pub fn eku_name(oid: &str) -> String {
    EKU_NAMES.iter().find(|(o, _)| *o == oid).map(|(_, n)| n.to_string()).unwrap_or_else(|| oid.to_string())
}

fn describe_cert(raw: RawCert) -> Option<Cert> {
    use x509_parser::prelude::*;
    let der = base64::engine::general_purpose::STANDARD.decode(raw.der.trim()).ok()?;
    let (_, c) = X509Certificate::from_der(&der).ok()?;
    let mut uses = vec![];
    let mut names = vec![];
    let mut is_ca = false;
    for ext in c.extensions() {
        match ext.parsed_extension() {
            ParsedExtension::ExtendedKeyUsage(eku) => {
                if eku.any {
                    uses.push(eku_name("2.5.29.37.0"));
                }
                let known = [
                    (eku.server_auth, "1.3.6.1.5.5.7.3.1"),
                    (eku.client_auth, "1.3.6.1.5.5.7.3.2"),
                    (eku.code_signing, "1.3.6.1.5.5.7.3.3"),
                    (eku.email_protection, "1.3.6.1.5.5.7.3.4"),
                    (eku.time_stamping, "1.3.6.1.5.5.7.3.8"),
                    (eku.ocsp_signing, "1.3.6.1.5.5.7.3.9"),
                ];
                uses.extend(known.iter().filter(|(on, _)| *on).map(|(_, o)| eku_name(o)));
                uses.extend(eku.other.iter().map(|o| eku_name(&o.to_id_string())));
            }
            ParsedExtension::SubjectAlternativeName(san) => {
                for n in &san.general_names {
                    match n {
                        GeneralName::DNSName(d) => names.push(d.to_string()),
                        GeneralName::RFC822Name(m) => names.push(m.to_string()),
                        GeneralName::IPAddress(ip) => match ip.len() {
                            4 => names.push(std::net::Ipv4Addr::new(ip[0], ip[1], ip[2], ip[3]).to_string()),
                            16 => names.push(std::net::Ipv6Addr::from(<[u8; 16]>::try_from(*ip).unwrap_or_default()).to_string()),
                            _ => {}
                        },
                        GeneralName::OtherName(oid, value) if oid.to_id_string() == "1.3.6.1.4.1.311.20.2.3" => {
                            if let Some(upn) = utf8_in(value) {
                                names.push(upn);
                            }
                        }
                        _ => {}
                    }
                }
            }
            ParsedExtension::BasicConstraints(bc) => is_ca = bc.ca,
            _ => {}
        }
    }
    let spki = c.public_key();
    let key = match spki.parsed() {
        Ok(x509_parser::public_key::PublicKey::RSA(r)) => format!("RSA {}", r.key_size()),
        Ok(x509_parser::public_key::PublicKey::EC(e)) => format!("EC {}", e.key_size()),
        _ => spki.algorithm.algorithm.to_id_string(),
    };
    let subject = c.subject().to_string();
    let issuer = c.issuer().to_string();
    Some(Cert {
        location: raw.location,
        store: raw.store,
        thumbprint: raw.thumbprint,
        self_signed: subject == issuer,
        subject,
        issuer,
        not_before: c.validity().not_before.timestamp(),
        not_after: c.validity().not_after.timestamp(),
        friendly: raw.friendly,
        has_key: raw.has_key,
        uses,
        names,
        key,
        is_ca,
        der: raw.der.trim().to_string(),
    })
}

/// The UTF-8 string inside an `[0] UTF8String` other-name value.
fn utf8_in(value: &[u8]) -> Option<String> {
    // [0] EXPLICIT { UTF8String } or the bare UTF8String.
    let mut v = value;
    if v.first() == Some(&0xa0) && v.len() > 2 {
        v = &v[2..];
    }
    if v.first() == Some(&0x0c) && v.len() >= 2 {
        let len = v[1] as usize;
        return v.get(2..2 + len).and_then(|s| std::str::from_utf8(s).ok()).map(str::to_string);
    }
    None
}

/// A certificate as PEM, for saving or copying.
pub fn pem(der_b64: &str) -> String {
    let body: Vec<String> = der_b64.as_bytes().chunks(64).map(|c| String::from_utf8_lossy(c).to_string()).collect();
    format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", body.join("\n"))
}

/* ---------------- Certificate services (AD CS) ---------------- */

/// A certificate authority in the domain.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Authority {
    pub name: String,
    #[serde(default, deserialize_with = "de_text")]
    pub host: String,
    /// The templates it publishes, by name.
    #[serde(default)]
    pub templates: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawTemplate {
    name: String,
    #[serde(default, deserialize_with = "de_text")]
    display: String,
    #[serde(default)]
    eku: Vec<String>,
    #[serde(default)]
    name_flag: i64,
    #[serde(default)]
    enroll_flag: i64,
    #[serde(default)]
    signatures: i64,
    #[serde(default)]
    can_enroll: bool,
    /// The signed-in user may change the template itself.
    #[serde(default)]
    can_write: bool,
}

/// EKU: certificate request agent, which requests certificates for others.
const REQUEST_AGENT_EKU: &str = "1.3.6.1.4.1.311.20.2.1";
/// EKU: any purpose.
const ANY_PURPOSE_EKU: &str = "2.5.29.37.0";

/// A certificate template, with what it allows in plain words.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Template {
    pub name: String,
    pub display: String,
    pub uses: Vec<String>,
    /// The signed-in user (or a group they are in) may request it.
    pub can_enroll: bool,
    /// The certificate authorities that publish it.
    pub authorities: Vec<String>,
    /// The requester names the certificate's subject, not the directory.
    pub you_name_subject: bool,
    /// A certificate manager approves each request.
    pub needs_approval: bool,
    /// Requests need another certificate's signature.
    pub needs_signatures: bool,
    /// A certificate from it can sign someone in.
    pub signs_in: bool,
    /// The signed-in user may change the template.
    pub can_write: bool,
    /// Why it is worth a look, in plain words; empty when it isn't.
    pub notes: Vec<String>,
    /// A request names any account it likes, can sign in and goes through
    /// without anyone approving it, or another of [`Template::notes`].
    pub worth_a_look: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CertServices {
    pub authorities: Vec<Authority>,
    pub templates: Vec<Template>,
}

/// msPKI-Certificate-Name-Flag: the requester supplies the subject.
const ENROLLEE_SUPPLIES_SUBJECT: i64 = 0x1;
/// msPKI-Enrollment-Flag: every request waits for a manager.
const PEND_ALL_REQUESTS: i64 = 0x2;

const CERT_SERVICES_PS: &str = r#"
$cfg = ([ADSI]'LDAP://RootDSE').configurationNamingContext
if (-not $cfg) { throw 'This PC is not in a domain' }
$pks = "CN=Public Key Services,CN=Services,$cfg"
$me = [Security.Principal.WindowsIdentity]::GetCurrent()
$sids = @($me.User.Value) + @($me.Groups | ForEach-Object { $_.Value })
$enroll = [guid]'0e10c968-78fb-11d2-90d4-00c04f79dc55'
$ext = [DirectoryServices.ActiveDirectoryRights]::ExtendedRight
$all = [DirectoryServices.ActiveDirectoryRights]::GenericAll
$wr = [DirectoryServices.ActiveDirectoryRights]::WriteDacl -bor [DirectoryServices.ActiveDirectoryRights]::WriteOwner -bor [DirectoryServices.ActiveDirectoryRights]::GenericWrite -bor [DirectoryServices.ActiveDirectoryRights]::WriteProperty
$cas = [System.Collections.ArrayList]::new()
$s = New-Object DirectoryServices.DirectorySearcher([ADSI]"LDAP://CN=Enrollment Services,$pks", '(objectClass=pKIEnrollmentService)')
foreach ($r in $s.FindAll()) {
  $p = $r.Properties
  [void]$cas.Add([pscustomobject]@{ name = [string]$p['name'][0]; host = [string]$p['dnshostname'][0]; templates = @($p['certificatetemplates'] | ForEach-Object { [string]$_ }) })
}
$tpls = [System.Collections.ArrayList]::new()
$t = New-Object DirectoryServices.DirectorySearcher([ADSI]"LDAP://CN=Certificate Templates,$pks", '(objectClass=pKICertificateTemplate)')
$t.PageSize = 500
foreach ($r in $t.FindAll()) {
  $p = $r.Properties
  $can = $false; $write = $false
  try {
    foreach ($a in $r.GetDirectoryEntry().ObjectSecurity.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
      if ($a.AccessControlType -ne 'Allow' -or $sids -notcontains $a.IdentityReference.Value) { continue }
      if (($a.ActiveDirectoryRights -band $all) -or (($a.ActiveDirectoryRights -band $ext) -and ($a.ObjectType -eq $enroll -or $a.ObjectType -eq [guid]::Empty))) { $can = $true }
      if ($a.ActiveDirectoryRights -band ($all -bor $wr)) { $write = $true }
    }
  } catch { }
  [void]$tpls.Add([pscustomobject]@{
    name = [string]$p['name'][0]; display = [string]$p['displayname'][0]
    eku = @($p['pkiextendedkeyusage'] | ForEach-Object { [string]$_ })
    name_flag = [int64]($p['mspki-certificate-name-flag'] | Select-Object -First 1)
    enroll_flag = [int64]($p['mspki-enrollment-flag'] | Select-Object -First 1)
    signatures = [int64]($p['mspki-ra-signature'] | Select-Object -First 1)
    can_enroll = $can; can_write = $write
  })
}
ConvertTo-Json -InputObject ([pscustomobject]@{ cas = @($cas); templates = @($tpls) }) -Compress -Depth 4
"#;

#[derive(Deserialize)]
struct RawServices {
    #[serde(default)]
    cas: Vec<Authority>,
    #[serde(default)]
    templates: Vec<RawTemplate>,
}

/// The domain's certificate authorities and the templates they publish,
/// read from the directory as the signed-in user.
pub fn cert_services() -> Result<CertServices> {
    let raw: RawServices = parse_one(&powershell(CERT_SERVICES_PS, &[], Duration::from_secs(60))?)?;
    Ok(build_services(raw.cas, raw.templates))
}

fn build_services(authorities: Vec<Authority>, raw: Vec<RawTemplate>) -> CertServices {
    let mut templates: Vec<Template> = raw
        .into_iter()
        .map(|t| {
            let published: Vec<String> = authorities.iter().filter(|a| a.templates.iter().any(|n| n.eq_ignore_ascii_case(&t.name))).map(|a| a.name.clone()).collect();
            // No usages listed means any purpose.
            let signs_in = t.eku.is_empty() || t.eku.iter().any(|e| SIGN_IN_EKUS.contains(&e.as_str()));
            let you_name_subject = t.name_flag & ENROLLEE_SUPPLIES_SUBJECT != 0;
            let needs_approval = t.enroll_flag & PEND_ALL_REQUESTS != 0;
            let needs_signatures = t.signatures > 0;
            let uses = if t.eku.is_empty() { vec![eku_name("2.5.29.37.0")] } else { t.eku.iter().map(|e| eku_name(e)).collect() };
            let open = t.can_enroll && !published.is_empty() && !needs_approval && !needs_signatures;
            let mut notes = Vec::new();
            if open && you_name_subject && signs_in {
                notes.push("You name the subject, it signs in, and nobody approves the request".to_string());
            }
            if open && (t.eku.is_empty() || t.eku.iter().any(|e| e == ANY_PURPOSE_EKU)) {
                notes.push("Good for any purpose, and you can request it".to_string());
            }
            if open && t.eku.iter().any(|e| e == REQUEST_AGENT_EKU) {
                notes.push("Lets you request certificates for other people".to_string());
            }
            if t.can_write {
                notes.push("You can change this template".to_string());
            }
            Template {
                display: if t.display.is_empty() { t.name.clone() } else { t.display },
                name: t.name,
                uses,
                can_enroll: t.can_enroll,
                worth_a_look: !notes.is_empty(),
                can_write: t.can_write,
                notes,
                authorities: published,
                you_name_subject,
                needs_approval,
                needs_signatures,
                signs_in,
            }
        })
        .collect();
    // Templates a CA offers and the user may request first.
    templates.sort_by(|a, b| {
        (b.can_enroll && !b.authorities.is_empty())
            .cmp(&(a.can_enroll && !a.authorities.is_empty()))
            .then_with(|| a.display.to_lowercase().cmp(&b.display.to_lowercase()))
    });
    CertServices { authorities, templates }
}

/// What came of a certificate request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Enrolled {
    /// `Issued`, or `Pending` when a manager must approve it.
    #[serde(default, deserialize_with = "de_text")]
    pub status: String,
    #[serde(default, deserialize_with = "de_text")]
    pub thumbprint: String,
}

const ENROLL_PS: &str = r#"
$r = Get-Certificate -Template $env:PLONIX_TEMPLATE -CertStoreLocation Cert:\CurrentUser\My -ErrorAction Stop
ConvertTo-Json -InputObject ([pscustomobject]@{ status = [string]$r.Status; thumbprint = $(if ($r.Certificate) { $r.Certificate.Thumbprint } else { '' }) }) -Compress
"#;

/// Requests a certificate from `template` for the signed-in user, through
/// the domain's own enrollment, into the user's Personal store. The
/// directory fills in the subject; nothing else is sent.
pub fn enroll(template: &str) -> Result<Enrolled> {
    if !valid_template(template) {
        bail!("that is not a template name");
    }
    parse_one(&powershell(ENROLL_PS, &[("PLONIX_TEMPLATE", template.to_string())], Duration::from_secs(120))?)
}

/// A template's name as the directory keeps it.
pub fn valid_template(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_alphanumeric() || " -_.".contains(c))
}

/* ---------------- LDAP recording ---------------- */

/// Where a recording keeps its files: `<home>/windows-apps/ldap`.
pub fn ldap_dir(home: &crate::paths::Home) -> PathBuf {
    home.root.join("windows-apps").join("ldap")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Recording {
    /// `asking` (waiting on the admin prompt), `recording`, `reading`,
    /// `done` or `failed`; empty when nothing was recorded.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub exe: String,
    #[serde(default)]
    pub started: String,
    #[serde(default)]
    pub message: String,
}

/// One event from the LDAP client trace.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LdapEvent {
    pub time: String,
    pub id: u32,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

/// A search the app made, from the trace.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LdapSearch {
    pub time: String,
    pub pid: Option<u32>,
    pub base: String,
    pub filter: String,
    pub scope: String,
    pub attributes: String,
}

/// The helper that runs with administrator rights. Its two values are
/// base64 inside the script, so no text can break out of them.
const LDAP_ELEVATED_PS: &str = r#"
$ErrorActionPreference = 'Continue'
$dir = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('__DIR__'))
$exe = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('__EXE__'))
$status = Join-Path $dir 'status.json'
$etl = Join-Path $dir 'ldap.etl'
$key = "HKLM:\SYSTEM\CurrentControlSet\Services\ldap\Tracing\$exe"
$started = ''
function Say($state, $msg) { ConvertTo-Json -InputObject ([pscustomobject]@{ state = $state; exe = $exe; started = $started; message = "$msg" }) -Compress | Set-Content -Encoding UTF8 -Path $status }
$ok = $true
try {
  New-Item -Path $key -Force -ErrorAction Stop | Out-Null
  & logman stop plonix-ldap -ets *> $null
  $r = & logman create trace plonix-ldap -ow -o $etl -p Microsoft-Windows-LDAP-Client 0x1a59afa3 0xff -nb 16 16 -bs 1024 -mode Circular -f bincirc -max 64 -ets 2>&1 | Out-String
  if ($LASTEXITCODE -ne 0) { throw "Windows would not start the trace: $r" }
  $started = (Get-Date).ToUniversalTime().ToString('o')
  Say 'recording' ''
  $deadline = (Get-Date).AddMinutes(30)
  while (-not (Test-Path (Join-Path $dir 'stop')) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
  Say 'reading' ''
} catch { $ok = $false; Say 'failed' $_.Exception.Message }
finally {
  & logman stop plonix-ldap -ets *> $null
  Remove-Item -Path $key -Force -ErrorAction SilentlyContinue
}
if ($ok) {
  try {
    $evs = [System.Collections.ArrayList]::new()
    try {
      foreach ($e in @(Get-WinEvent -Path $etl -Oldest -ErrorAction Stop)) {
        $f = [ordered]@{}
        foreach ($d in ([xml]$e.ToXml()).Event.EventData.Data) { if ($d.Name) { $f[[string]$d.Name] = [string]$d.'#text' } }
        [void]$evs.Add([pscustomobject]@{ time = $e.TimeCreated.ToUniversalTime().ToString('o'); id = $e.Id; pid = $e.ProcessId; fields = $f })
      }
    } catch { if ("$($_.FullyQualifiedErrorId) $($_.Exception.Message)" -notmatch 'NoMatchingEventsFound|No events were found') { throw } }
    ConvertTo-Json -InputObject @($evs) -Compress -Depth 4 | Set-Content -Encoding UTF8 -Path (Join-Path $dir 'events.json')
    Say 'done' ''
  } catch { Say 'failed' $_.Exception.Message }
}
Remove-Item -Path $etl -Force -ErrorAction SilentlyContinue
"#;

/// Starts the elevated helper. PowerShell's `Start-Process -Verb RunAs`
/// shows Windows' admin prompt.
const LDAP_LAUNCH_PS: &str = r#"
Start-Process -FilePath powershell.exe -Verb RunAs -WindowStyle Hidden -ArgumentList '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', $env:PLONIX_ELEVATED
'started'
"#;

/// The elevated helper's script for a recording in `dir` of `exe`.
pub fn ldap_helper_script(dir: &Path, exe: &str) -> String {
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
    LDAP_ELEVATED_PS.replace("__DIR__", &b64(&dir.to_string_lossy())).replace("__EXE__", &b64(exe))
}

/// Starts recording the LDAP queries `exe` makes. Shows Windows' admin
/// prompt; returns once the user answered it.
pub fn ldap_record(dir: &Path, exe: &str) -> Result<Recording> {
    let exe = exe.trim();
    if !valid_exe(exe) {
        bail!("pick the app to record first");
    }
    let exe = if exe.to_lowercase().ends_with(".exe") { exe.to_string() } else { format!("{exe}.exe") };
    if busy(&ldap_status(dir).state) {
        bail!("a recording is already running");
    }
    std::fs::create_dir_all(dir).context("making the recording folder")?;
    for f in ["stop", "events.json", "status.json"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let asking = Recording { state: "asking".into(), exe: exe.clone(), ..Default::default() };
    crate::paths::write_atomic(&dir.join("status.json"), &serde_json::to_vec(&asking)?)?;
    launch_elevated(dir, &ldap_helper_script(dir, &exe), &exe)
}

/// Asks the helper to stop; it then reads the trace and writes the events.
pub fn ldap_stop(dir: &Path) -> Result<Recording> {
    std::fs::write(dir.join("stop"), b"stop").context("asking the recording to stop")?;
    Ok(ldap_status(dir))
}

pub fn ldap_status(dir: &Path) -> Recording {
    helper_status(dir)
}

/// What an elevated helper (LDAP recording or Watch) last said about itself.
pub fn helper_status(dir: &Path) -> Recording {
    let file = dir.join("status.json");
    let mut r: Recording = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(strip_bom(&b)).ok()).unwrap_or_default();
    // The helper gives up after 30 minutes; one that has said nothing for
    // longer is gone (the PC restarted, or it was ended).
    let quiet = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).unwrap_or_default();
    if busy(&r.state) && quiet > Duration::from_secs(35 * 60) {
        r.state = "failed".into();
        r.message = "The recording stopped without finishing.".into();
    }
    r
}

/// A helper still at work: waiting on the admin prompt, recording or reading.
fn busy(state: &str) -> bool {
    matches!(state, "asking" | "recording" | "watching" | "reading")
}

fn strip_bom(b: &[u8]) -> &[u8] {
    b.strip_prefix(&[0xef, 0xbb, 0xbf][..]).unwrap_or(b)
}

/// The events of the last finished recording.
pub fn ldap_events(dir: &Path) -> Vec<LdapEvent> {
    std::fs::read(dir.join("events.json")).ok().and_then(|b| parse_list(&String::from_utf8_lossy(strip_bom(&b))).ok()).unwrap_or_default()
}

/// The searches among the trace's events. The trace names its fields in
/// words (SearchFilter, DistinguishedName, ScopeOfSearch, AttributeList),
/// so a search is any event carrying a filter.
pub fn ldap_searches(events: &[LdapEvent]) -> Vec<LdapSearch> {
    let field = |e: &LdapEvent, words: &[&str]| -> String {
        e.fields.iter().find(|(k, _)| { let k = k.to_lowercase(); words.iter().any(|w| k.contains(w)) }).map(|(_, v)| v.trim().to_string()).unwrap_or_default()
    };
    events
        .iter()
        .filter_map(|e| {
            let filter = field(e, &["filter"]);
            (!filter.is_empty()).then(|| LdapSearch {
                time: e.time.clone(),
                pid: e.pid,
                base: field(e, &["distinguishedname", "base", "dn"]),
                filter,
                scope: scope_name(&field(e, &["scope"])),
                attributes: field(e, &["attrib"]),
            })
        })
        .collect()
}

fn scope_name(s: &str) -> String {
    match s.trim() {
        "0" => "base".into(),
        "1" => "one level".into(),
        "2" => "subtree".into(),
        other => other.to_string(),
    }
}

/* ---------------- Process ---------------- */

/// A list PowerShell may write as nothing, one object or an array.
pub(crate) fn de_list<'de, D: serde::Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<Vec<T>, D::Error> {
    let items = match Value::deserialize(d)? {
        Value::Null => vec![],
        Value::Array(a) => a,
        other => vec![other],
    };
    Ok(items.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Module {
    #[serde(default, deserialize_with = "de_text")]
    pub name: String,
    #[serde(default, deserialize_with = "de_text")]
    pub path: String,
    /// Loaded from outside the Windows folder: the app's own code, or
    /// something it picked up from a folder someone else may write to.
    #[serde(default)]
    pub outside: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Child {
    pub pid: u32,
    #[serde(default, deserialize_with = "de_text")]
    pub name: String,
    #[serde(default, deserialize_with = "de_text")]
    pub command_line: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Port {
    pub proto: String,
    #[serde(default, deserialize_with = "de_text")]
    pub address: String,
    pub port: u16,
}

/// What one of an app's processes is made of, read without admin rights.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProcessInfo {
    pub pid: u32,
    #[serde(default, deserialize_with = "de_text")]
    pub name: String,
    #[serde(default, deserialize_with = "de_text")]
    pub path: String,
    #[serde(default, deserialize_with = "de_text")]
    pub command_line: String,
    #[serde(default)]
    pub parent_pid: Option<u32>,
    #[serde(default, deserialize_with = "de_text")]
    pub parent: String,
    #[serde(default, deserialize_with = "de_text")]
    pub user: String,
    #[serde(default, deserialize_with = "de_text")]
    pub started: String,
    #[serde(default, deserialize_with = "de_text")]
    pub company: String,
    #[serde(default, deserialize_with = "de_text")]
    pub product: String,
    #[serde(default, deserialize_with = "de_text")]
    pub version: String,
    /// `Valid`, `NotSigned`, `HashMismatch`, ... as Windows says it.
    #[serde(default, deserialize_with = "de_text")]
    pub signature: String,
    #[serde(default, deserialize_with = "de_text")]
    pub signer: String,
    #[serde(default, deserialize_with = "de_list")]
    pub modules: Vec<Module>,
    /// Why the modules could not be read (another user's or an elevated app).
    #[serde(default, deserialize_with = "de_text")]
    pub modules_error: String,
    #[serde(default, deserialize_with = "de_list")]
    pub children: Vec<Child>,
    #[serde(default, deserialize_with = "de_list")]
    pub listening: Vec<Port>,
    /// The signed-in user may write to the app's folder, so a DLL dropped
    /// there could be loaded by it.
    #[serde(default)]
    pub folder_writable: bool,
}

const PROCESS_PS: &str = r#"
$me = [Security.Principal.WindowsIdentity]::GetCurrent()
$sids = @($me.User.Value) + @($me.Groups | ForEach-Object { $_.Value } | Where-Object { $_ -ne 'S-1-5-32-544' })
$out = [System.Collections.ArrayList]::new()
foreach ($id in @($env:PLONIX_PIDS -split ',' | Where-Object { $_ } | ForEach-Object { [int]$_ })) {
  $p = Get-Process -Id $id -ErrorAction SilentlyContinue
  if (-not $p) { continue }
  $w = Get-CimInstance Win32_Process -Filter "ProcessId=$id" -ErrorAction SilentlyContinue
  $owner = ''; try { $o = Invoke-CimMethod -InputObject $w -MethodName GetOwner -ErrorAction Stop; if ($o.User) { $owner = "$($o.Domain)\$($o.User)" } } catch { }
  $parent = ''; $ppid = $null
  if ($w -and $w.ParentProcessId) { $ppid = [int]$w.ParentProcessId; $pp = Get-Process -Id $ppid -ErrorAction SilentlyContinue; if ($pp) { $parent = $pp.ProcessName } }
  $path = $null; try { $path = $p.Path } catch { }
  $vi = $null; try { $vi = $p.MainModule.FileVersionInfo } catch { }
  $sig = $null; if ($path) { try { $sig = Get-AuthenticodeSignature -FilePath $path -ErrorAction Stop } catch { } }
  $mods = @(); $modErr = ''
  try { $mods = @($p.Modules | ForEach-Object { [pscustomobject]@{ name = $_.ModuleName; path = $_.FileName; outside = -not "$($_.FileName)".StartsWith($env:SystemRoot, [StringComparison]::OrdinalIgnoreCase) } }) } catch { $modErr = $_.Exception.Message }
  $kids = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$id" -ErrorAction SilentlyContinue | ForEach-Object { [pscustomobject]@{ pid = [int]$_.ProcessId; name = $_.Name; command_line = $_.CommandLine } })
  $ports = @(Get-NetTCPConnection -OwningProcess $id -State Listen -ErrorAction SilentlyContinue | ForEach-Object { [pscustomobject]@{ proto = 'TCP'; address = $_.LocalAddress; port = [int]$_.LocalPort } })
  $ports += @(Get-NetUDPEndpoint -OwningProcess $id -ErrorAction SilentlyContinue | ForEach-Object { [pscustomobject]@{ proto = 'UDP'; address = $_.LocalAddress; port = [int]$_.LocalPort } })
  $writable = $false
  if ($path) {
    try {
      foreach ($a in (Get-Acl -Path (Split-Path $path)).GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
        if ($a.AccessControlType -eq 'Allow' -and ([int]$a.FileSystemRights -band 6) -and $sids -contains $a.IdentityReference.Value) { $writable = $true; break }
      }
    } catch { }
  }
  [void]$out.Add([pscustomobject]@{
    pid = $id; name = $p.ProcessName; path = $path; command_line = $(if ($w) { $w.CommandLine } else { '' })
    parent_pid = $ppid; parent = $parent; user = $owner
    started = $(try { $p.StartTime.ToUniversalTime().ToString('o') } catch { '' })
    company = $(if ($vi) { $vi.CompanyName } else { '' }); product = $(if ($vi) { $vi.ProductName } else { '' }); version = $(if ($vi) { $vi.FileVersion } else { '' })
    signature = $(if ($sig) { [string]$sig.Status } else { '' }); signer = $(if ($sig -and $sig.SignerCertificate) { $sig.SignerCertificate.Subject } else { '' })
    modules = $mods; modules_error = $modErr; children = $kids; listening = $ports; folder_writable = $writable
  })
}
ConvertTo-Json -InputObject @($out) -Compress -Depth 4
"#;

/// What the app's processes are made of: file, publisher, signature, who
/// runs it, its modules, children and open ports. Needs no admin rights.
pub fn processes(target: &Target) -> Result<Vec<ProcessInfo>> {
    if target.pids.is_empty() {
        return Ok(vec![]);
    }
    let env = [("PLONIX_PIDS", target.pids.iter().take(8).map(u32::to_string).collect::<Vec<_>>().join(","))];
    let mut out: Vec<ProcessInfo> = parse_list(&powershell(PROCESS_PS, &env, Duration::from_secs(60))?)?;
    for p in &mut out {
        p.modules.sort_by(|a, b| b.outside.cmp(&a.outside).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    }
    Ok(out)
}

/* ---------------- Named pipe sender ---------------- */

/// What came back from a named pipe.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PipeReply {
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub sent: u64,
    /// Base64 of what the pipe answered within the wait.
    #[serde(default, deserialize_with = "de_text")]
    pub reply: String,
    #[serde(default, deserialize_with = "de_text")]
    pub error: String,
    #[serde(default)]
    pub ms: u64,
}

const PIPE_PS: &str = r#"
$t = [Diagnostics.Stopwatch]::StartNew()
$c = [IO.Pipes.NamedPipeClientStream]::new('.', $env:PLONIX_PIPE, [IO.Pipes.PipeDirection]::InOut, [IO.Pipes.PipeOptions]::Asynchronous)
$out = [ordered]@{ connected = $false; sent = 0; reply = ''; error = ''; ms = 0 }
try {
  $c.Connect(3000); $out.connected = $true
  try { $c.ReadMode = [IO.Pipes.PipeTransmissionMode]::Message } catch { }
  $data = [Convert]::FromBase64String($env:PLONIX_DATA)
  if ($data.Length) { $c.Write($data, 0, $data.Length); $c.Flush(); $out.sent = $data.Length }
  $buf = New-Object byte[] 65536; $got = New-Object IO.MemoryStream
  $deadline = [DateTime]::UtcNow.AddMilliseconds([int]$env:PLONIX_WAIT)
  while ([DateTime]::UtcNow -lt $deadline -and $got.Length -lt 262144) {
    $task = $c.ReadAsync($buf, 0, $buf.Length)
    if (-not $task.Wait([Math]::Max(50, [int]($deadline - [DateTime]::UtcNow).TotalMilliseconds))) { break }
    if ($task.Result -le 0) { break }
    $got.Write($buf, 0, $task.Result)
  }
  $out.reply = [Convert]::ToBase64String($got.ToArray())
} catch { $out.error = $_.Exception.InnerException.Message; if (-not $out.error) { $out.error = $_.Exception.Message } }
finally { $c.Dispose() }
$out.ms = $t.ElapsedMilliseconds
ConvertTo-Json -InputObject ([pscustomobject]$out) -Compress
"#;

/// A pipe's name under `\\.\pipe\`: no path separators.
pub fn valid_pipe(name: &str) -> bool {
    !name.is_empty() && name.len() <= 256 && !name.contains(['\\', '/', '\0', '\n', '\r'])
}

/// Connects to a named pipe on this PC as the signed-in user, sends `data`,
/// and returns what it answers within `wait_ms`. Only on the person's click.
pub fn pipe_send(name: &str, data: &[u8], wait_ms: u32) -> Result<PipeReply> {
    let name = name.trim().trim_start_matches(r"\\.\pipe\");
    if !valid_pipe(name) {
        bail!("that is not a pipe name");
    }
    if data.len() > 64 * 1024 {
        bail!("send at most 64 KB");
    }
    let env = [
        ("PLONIX_PIPE", name.to_string()),
        ("PLONIX_DATA", base64::engine::general_purpose::STANDARD.encode(data)),
        ("PLONIX_WAIT", wait_ms.clamp(100, 10_000).to_string()),
    ];
    parse_one(&powershell(PIPE_PS, &env, Duration::from_secs(30))?)
}

/// Bytes from the sender's box: hex when it is only hex digits and spaces, else the text as UTF-8.
pub fn pipe_bytes(text: &str, hex: bool) -> Result<Vec<u8>> {
    if !hex {
        return Ok(text.as_bytes().to_vec());
    }
    let digits: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.len() % 2 != 0 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("hex needs pairs of digits, such as 01 00 ff");
    }
    Ok((0..digits.len()).step_by(2).map(|i| u8::from_str_radix(&digits[i..i + 2], 16).unwrap_or(0)).collect())
}

/* ---------------- Watch ---------------- */

/// Where Watch keeps its files: `<home>/windows-apps/watch`.
pub fn watch_dir(home: &crate::paths::Home) -> PathBuf {
    home.root.join("windows-apps").join("watch")
}

/// The elevated helper behind Watch. It traces Windows' own process, file,
/// registry and network providers in two sessions that take turns every
/// few seconds (so nothing is lost while one is read), keeps only what the
/// app's processes and their children did, and appends it to
/// `activity.jsonl`. Its values are base64 inside the script.
const WATCH_ELEVATED_PS: &str = r#"
# logman writes to stderr when there is nothing to stop; under 'Stop' that
# would end the script, so failures are checked one by one instead.
$ErrorActionPreference = 'Continue'
$dir = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('__DIR__'))
$exe = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('__EXE__'))
$pidText = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('__PIDS__'))
$pids = [System.Collections.Generic.HashSet[int]]::new()
foreach ($x in ($pidText -split ',')) { if ($x) { [void]$pids.Add([int]$x) } }
$status = Join-Path $dir 'status.json'
$out = Join-Path $dir 'activity.jsonl'
$started = ''
function Say($state, $msg) { ConvertTo-Json -InputObject ([pscustomobject]@{ state = $state; exe = $exe; started = $started; message = "$msg" }) -Compress | Set-Content -Encoding UTF8 -Path $status }
# Each provider's keywords are looked up by name, so only the events kept
# below are switched on: tracing every file and registry access on the PC
# would be too much to read every few seconds.
function Keywords($provider, $pattern, $fallback) {
  $mask = [uint64]0
  foreach ($line in (& logman query providers $provider 2>$null)) {
    if ($line -match '^\s*0x([0-9a-fA-F]+)\s+(\S+)') {
      $value = $Matches[1]; $name = $Matches[2]
      if ($name -match $pattern) { $mask = $mask -bor [Convert]::ToUInt64($value, 16) }
    }
  }
  if ($mask -eq 0) { $mask = [uint64]$fallback }
  '0x{0:x}' -f $mask
}
$providers = @()
$keep = @{
  'Microsoft-Windows-Kernel-Process' = @(1, 2, 5)
  'Microsoft-Windows-Kernel-File' = @(12, 26, 27, 30)
  'Microsoft-Windows-Kernel-Registry' = @(1, 3, 5, 6)
  'Microsoft-Windows-Kernel-Network' = @(12, 15, 28, 31)
}
function Start-Session($name, $file) {
  & logman stop $name -ets *> $null
  $r = & logman create trace $name -ow -o $file -nb 64 256 -bs 1024 -mode Sequential -max 512 -ets 2>&1 | Out-String
  if ($LASTEXITCODE -ne 0) { throw "Windows would not start the trace: $r" }
  foreach ($p in $providers) {
    $r = & logman update trace $name -p $p[0] $p[1] 0x5 -ets 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) { throw "Windows would not trace $($p[0]): $r" }
  }
}
$readMs = 0
function Read-Trace($file) {
  if (-not (Test-Path $file)) { return }
  $clock = [Diagnostics.Stopwatch]::StartNew()
  $xp = '*[System[(' + (($pids | ForEach-Object { "Execution[@ProcessID=$_]" }) -join ' or ') + ')]]'
  $evs = @()
  try { $evs = @(Get-WinEvent -Path $file -Oldest -FilterXPath $xp -ErrorAction Stop) }
  catch { if ("$($_.FullyQualifiedErrorId) $($_.Exception.Message)" -notmatch 'NoMatchingEventsFound|No events were found') { throw } }
  $lines = [System.Collections.Generic.List[string]]::new()
  foreach ($e in $evs) {
    $want = $keep[$e.ProviderName]
    if ($want -and $want -notcontains $e.Id) { continue }
    $f = [ordered]@{}
    foreach ($d in ([xml]$e.ToXml()).Event.EventData.Data) { if ($d.Name) { $f[[string]$d.Name] = Plain ([string]$d.'#text') } }
    if ($e.ProviderName -eq 'Microsoft-Windows-Kernel-Process' -and $e.Id -eq 1 -and $f['ProcessID']) { [void]$pids.Add([int]$f['ProcessID']) }
    $lines.Add((ConvertTo-Json -InputObject ([pscustomobject]@{ time = $e.TimeCreated.ToUniversalTime().ToString('o'); provider = $e.ProviderName; id = $e.Id; pid = $e.ProcessId; fields = $f }) -Compress -Depth 3))
  }
  if ($lines.Count) { [System.IO.File]::AppendAllLines($out, $lines) }
  Remove-Item -Path $file -Force -ErrorAction SilentlyContinue
  $script:readMs = [Math]::Max($script:readMs, $clock.ElapsedMilliseconds)
}
# Device paths (\Device\HarddiskVolume3\...) and registry paths as people write them.
$drives = @{}
try {
  Add-Type -Namespace Plonix -Name Dos -MemberDefinition '[DllImport("kernel32.dll", CharSet = CharSet.Unicode)] public static extern uint QueryDosDevice(string name, System.Text.StringBuilder path, int max);'
  foreach ($d in [System.IO.DriveInfo]::GetDrives()) {
    $letter = $d.Name.TrimEnd('\'); $sb = [System.Text.StringBuilder]::new(1024)
    if ([Plonix.Dos]::QueryDosDevice($letter, $sb, 1024) -gt 0) { $drives[$sb.ToString()] = $letter }
  }
} catch { }
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
function Plain($v) {
  foreach ($k in $drives.Keys) { if ($v.StartsWith($k + '\', [StringComparison]::OrdinalIgnoreCase)) { return $drives[$k] + $v.Substring($k.Length) } }
  if ($v.StartsWith("\REGISTRY\USER\$sid", [StringComparison]::OrdinalIgnoreCase)) { return 'HKCU' + $v.Substring(15 + $sid.Length) }
  if ($v.StartsWith('\REGISTRY\MACHINE', [StringComparison]::OrdinalIgnoreCase)) { return 'HKLM' + $v.Substring(17) }
  if ($v.StartsWith('\REGISTRY\USER', [StringComparison]::OrdinalIgnoreCase)) { return 'HKU' + $v.Substring(14) }
  return $v
}
$names = @('plonix-watch-a', 'plonix-watch-b')
try {
  $providers = @(
    @('Microsoft-Windows-Kernel-Process', (Keywords 'Microsoft-Windows-Kernel-Process' '^WINEVENT_KEYWORD_(PROCESS|IMAGE)$' 0x50)),
    @('Microsoft-Windows-Kernel-File', (Keywords 'Microsoft-Windows-Kernel-File' '^KERNEL_FILE_KEYWORD_(CREATE|CREATE_NEW_FILE|DELETE_PATH|RENAME_SETLINK_PATH)$' 0x1c80)),
    @('Microsoft-Windows-Kernel-Registry', (Keywords 'Microsoft-Windows-Kernel-Registry' '^(CreateKey|DeleteKey|SetValueKey|DeleteValueKey)$' 0x35000)),
    @('Microsoft-Windows-Kernel-Network', (Keywords 'Microsoft-Windows-Kernel-Network' '^KERNEL_NETWORK_KEYWORD_IPV(4|6)$' 0x30))
  )
  $n = 0; $cur = 0; $file = Join-Path $dir "w$n.etl"
  Start-Session $names[$cur] $file
  $started = (Get-Date).ToUniversalTime().ToString('o')
  Say 'watching' ''
  $deadline = (Get-Date).AddMinutes(30)
  while (-not (Test-Path (Join-Path $dir 'stop')) -and (Get-Date) -lt $deadline) {
    Start-Sleep -Seconds 3
    $n++; $next = 1 - $cur; $nfile = Join-Path $dir "w$n.etl"
    Start-Session $names[$next] $nfile
    & logman stop $names[$cur] -ets *> $null
    Read-Trace $file
    $cur = $next; $file = $nfile
  }
  Say 'reading' ''
  & logman stop $names[$cur] -ets *> $null
  Read-Trace $file
  Say 'done' "slowest read $readMs ms; $(($providers | ForEach-Object { $_[0].Split('-')[-1] + ' ' + $_[1] }) -join ', ')"
} catch { Say 'failed' $_.Exception.Message }
finally { foreach ($s in $names) { & logman stop $s -ets *> $null } }
Get-ChildItem -Path $dir -Filter 'w*.etl' -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
"#;

/// The Watch helper's script for `exe`'s processes `pids`, in `dir`.
pub fn watch_helper_script(dir: &Path, exe: &str, pids: &BTreeSet<u32>) -> String {
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
    let pids = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    WATCH_ELEVATED_PS.replace("__DIR__", &b64(&dir.to_string_lossy())).replace("__EXE__", &b64(exe)).replace("__PIDS__", &b64(&pids))
}

/// Starts watching what the app's running processes do. Shows Windows'
/// admin prompt; returns once the user answered it.
pub fn watch_start(dir: &Path, target: &Target, exe: &str) -> Result<Recording> {
    if target.any() || target.pids.is_empty() {
        bail!("pick a running app to watch first");
    }
    if !valid_exe(exe) {
        bail!("that is not an app name");
    }
    if busy(&helper_status(dir).state) {
        bail!("Watch is already running");
    }
    std::fs::create_dir_all(dir).context("making the watch folder")?;
    for f in ["stop", "activity.jsonl", "status.json"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let asking = Recording { state: "asking".into(), exe: exe.to_string(), ..Default::default() };
    crate::paths::write_atomic(&dir.join("status.json"), &serde_json::to_vec(&asking)?)?;
    launch_elevated(dir, &watch_helper_script(dir, exe, &target.pids), exe)
}

/// Runs a helper script with administrator rights (Windows' admin prompt).
fn launch_elevated(dir: &Path, script: &str, exe: &str) -> Result<Recording> {
    let elevated = encode_command(script);
    match powershell(LDAP_LAUNCH_PS, &[("PLONIX_ELEVATED", elevated)], Duration::from_secs(300)) {
        Ok(_) => Ok(helper_status(dir)),
        Err(e) => {
            let msg = e.to_string();
            let msg = if msg.to_lowercase().contains("canceled by the user") || msg.to_lowercase().contains("cancelled by the user") {
                "Windows' admin prompt was declined, so nothing was started".to_string()
            } else {
                msg
            };
            let failed = Recording { state: "failed".into(), exe: exe.to_string(), message: msg.clone(), ..Default::default() };
            let _ = crate::paths::write_atomic(&dir.join("status.json"), &serde_json::to_vec(&failed)?);
            Err(anyhow!(msg))
        }
    }
}

pub fn watch_stop(dir: &Path) -> Result<Recording> {
    std::fs::write(dir.join("stop"), b"stop").context("asking Watch to stop")?;
    Ok(helper_status(dir))
}

/// One event the Watch trace kept.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TraceEvent {
    pub time: String,
    #[serde(default)]
    pub provider: String,
    pub id: u32,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

/// Something the app did, with how often and when.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Activity {
    /// `file`, `registry`, `network`, `process` or `module`.
    pub kind: &'static str,
    /// `opened`, `created`, `deleted`, `set value`, `connected`, ...
    pub what: &'static str,
    pub target: String,
    pub count: u32,
    pub first: String,
    pub last: String,
    pub pids: Vec<u32>,
}

/// What a trace event says, in words: kind, action and target.
pub fn classify(e: &TraceEvent) -> Option<(&'static str, &'static str, String)> {
    let f = |k: &str| e.fields.get(k).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let any = |ks: &[&str]| ks.iter().find_map(|k| f(k));
    Some(match (e.provider.as_str(), e.id) {
        ("Microsoft-Windows-Kernel-Process", 1) => ("process", "started", format!("{} (process {})", any(&["ImageName"])?, f("ProcessID").unwrap_or_default())),
        ("Microsoft-Windows-Kernel-Process", 2) => ("process", "exited", format!("{} (process {})", any(&["ImageName"]).unwrap_or_else(|| "a process".into()), f("ProcessID").unwrap_or_default())),
        ("Microsoft-Windows-Kernel-Process", 5) => ("module", "loaded", any(&["ImageName"])?),
        ("Microsoft-Windows-Kernel-File", 12) => ("file", "opened", any(&["FileName"])?),
        ("Microsoft-Windows-Kernel-File", 30) => ("file", "created", any(&["FileName"])?),
        ("Microsoft-Windows-Kernel-File", 26) => ("file", "deleted", any(&["FilePath", "FileName"])?),
        ("Microsoft-Windows-Kernel-File", 27) => ("file", "renamed", any(&["FilePath", "FileName"])?),
        ("Microsoft-Windows-Kernel-Registry", id @ (1 | 2 | 3 | 5 | 6)) => {
            let key = any(&["RelativeName", "KeyName", "BaseName"])?;
            let target = match f("ValueName") {
                Some(v) if id >= 5 => format!("{key} \u{203a} {v}"),
                _ => key,
            };
            let what = match id {
                1 => "created key",
                2 => "opened key",
                3 => "deleted key",
                5 => "set value",
                _ => "deleted value",
            };
            ("registry", what, target)
        }
        ("Microsoft-Windows-Kernel-Network", id @ (12 | 15 | 28 | 31)) => {
            let accepted = id == 15 || id == 31;
            let (addr, port) = if accepted { (any(&["saddr"])?, f("sport").unwrap_or_default()) } else { (any(&["daddr"])?, f("dport").unwrap_or_default()) };
            let at = if addr.contains(':') { format!("[{addr}]:{port}") } else { format!("{addr}:{port}") };
            ("network", if accepted { "accepted" } else { "connected" }, if accepted { format!("from {at}") } else { at })
        }
        _ => return None,
    })
}

/// The trace's events grouped by what was done to what, in the order each
/// was first seen.
pub fn group_activity(events: &[TraceEvent]) -> Vec<Activity> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut rows: Vec<Activity> = vec![];
    let mut at: BTreeMap<(&'static str, &'static str, String), usize> = BTreeMap::new();
    for e in events {
        // The two sessions overlap for a moment; drop what both saw.
        if !seen.insert(format!("{}|{}|{}|{:?}|{:?}", e.time, e.provider, e.id, e.pid, e.fields)) {
            continue;
        }
        let Some((kind, what, target)) = classify(e) else { continue };
        let key = (kind, what, target.to_lowercase());
        match at.get(&key) {
            Some(&i) => {
                let r = &mut rows[i];
                r.count += 1;
                if e.time > r.last {
                    r.last = e.time.clone();
                }
                if let Some(p) = e.pid
                    && !r.pids.contains(&p)
                {
                    r.pids.push(p);
                }
            }
            None => {
                at.insert(key, rows.len());
                rows.push(Activity { kind, what, target, count: 1, first: e.time.clone(), last: e.time.clone(), pids: e.pid.into_iter().collect() });
            }
        }
    }
    rows
}

/// Everything the current or last Watch kept.
pub fn watch_events(dir: &Path) -> Vec<TraceEvent> {
    let Ok(text) = std::fs::read_to_string(dir.join("activity.jsonl")) else { return vec![] };
    text.lines().filter_map(|l| serde_json::from_str(l.trim().trim_start_matches('\u{feff}')).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_commands_as_utf16_base64() {
        // What PowerShell's documentation gives for `dir`.
        assert_eq!(encode_command("dir"), "ZABpAHIA");
    }

    #[test]
    fn reads_nothing_one_or_many() {
        #[derive(Deserialize, Debug, PartialEq)]
        struct X {
            a: u32,
        }
        assert!(parse_list::<X>("").unwrap().is_empty());
        assert!(parse_list::<X>("\u{feff}null").unwrap().is_empty());
        assert_eq!(parse_list::<X>(r#"{"a":1}"#).unwrap(), vec![X { a: 1 }]);
        assert_eq!(parse_list::<X>(r#"[{"a":1},{"b":2},{"a":3}]"#).unwrap(), vec![X { a: 1 }, X { a: 3 }]);
    }

    #[test]
    fn powershell_errors_lose_their_position_notes() {
        let e = "Get-Certificate : CertEnroll::CX509Enrollment::_CreateRequest: The requested certificate template is not supported by this CA.\r\nAt line:2 char:6\r\n+ $r = Get-Certificate -Template $env:PLONIX_TEMPLATE\r\n";
        assert_eq!(ps_error(e), "CertEnroll::CX509Enrollment::_CreateRequest: The requested certificate template is not supported by this CA.");
    }

    #[test]
    fn reads_clixml_errors() {
        let e = "#< CLIXML\r\n<Objs Version=\"1.1.0.1\"><S S=\"Error\">logman : Data Collector Set was not found._x000D__x000A_</S><S S=\"Error\">At line:1 char:1_x000D__x000A_</S></Objs>";
        assert_eq!(ps_error(e), "Data Collector Set was not found.");
    }

    #[test]
    fn groups_processes_into_apps_with_windows_first() {
        let raw = parse_list::<RawProcess>(
            r#"[{"pid":9,"name":"svc","path":"C:\\x\\svc.exe","title":""},
                {"pid":4,"name":"Thick","path":"C:\\Program Files\\Thick\\Thick.exe","title":""},
                {"pid":2,"name":"Thick","path":"C:\\Program Files\\Thick\\Thick.exe","title":"Thick Client"}]"#,
        )
        .unwrap();
        let apps = group_apps(raw);
        assert_eq!(apps[0], App { name: "Thick".into(), exe: "Thick.exe".into(), path: r"C:\Program Files\Thick\Thick.exe".into(), title: "Thick Client".into(), pids: vec![2, 4] });
        assert_eq!(apps[1].name, "svc");
    }

    fn ev(provider: &str, pid: Option<u32>, message: &str, time: &str) -> Event {
        Event { time: time.into(), log: "Application".into(), provider: provider.into(), id: 1, level: 4, pid, message: message.into() }
    }

    #[test]
    fn keeps_the_events_about_the_app() {
        let target = Target { name: "thick".into(), pids: [42].into() };
        let events = vec![
            ev("Thick Updater", None, "", "2026-01-01T00:00:01Z"),
            ev("Application Error", None, "Faulting application name: Thick.exe, version 1.0", "2026-01-01T00:00:03Z"),
            ev("Other", Some(42), "", "2026-01-01T00:00:02Z"),
            ev("Other", Some(7), "unrelated", "2026-01-01T00:00:04Z"),
        ];
        let kept = filter_events(events.clone(), &target);
        assert_eq!(kept.iter().map(|e| e.time.as_str()).collect::<Vec<_>>(), ["2026-01-01T00:00:03Z", "2026-01-01T00:00:02Z", "2026-01-01T00:00:01Z"]);
        assert_eq!(filter_events(events, &Target::default()).len(), 4);
    }

    #[test]
    fn checks_names_that_reach_powershell() {
        assert!(valid_exe("Thick Client.exe") && !valid_exe(r"..\x.exe") && !valid_exe("a$(b).exe") && !valid_exe("a'b"));
        assert!(valid_log("Microsoft-Windows-SMBClient/Connectivity") && !valid_log("x'; rm") && !valid_log(""));
        assert!(valid_template("User") && valid_template("Web Server 2") && !valid_template("x;y") && !valid_template(""));
        assert_eq!(app_key("Thick.EXE"), "thick");
    }

    #[test]
    fn logs_for_an_app_add_its_own() {
        let all = vec![Log { name: "Application".into(), count: 9 }, Log { name: "Thick/Operational".into(), count: 3 }, Log { name: "Other".into(), count: 1 }];
        assert_eq!(logs_for(&all, &Target { name: "thick".into(), pids: Default::default() }), ["Application", "System", "Thick/Operational"]);
    }

    #[test]
    fn describes_a_certificate() {
        let mut params = rcgen::CertificateParams::new(vec!["app.corp.example".to_string()]).unwrap();
        params.distinguished_name.push(rcgen::DnType::CommonName, "Thick Client");
        params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        let der = base64::engine::general_purpose::STANDARD.encode(cert.der());
        let c = describe_cert(RawCert { location: "CurrentUser".into(), store: "My".into(), thumbprint: "AB".into(), friendly: String::new(), has_key: true, der: der.clone() }).unwrap();
        assert_eq!(c.subject, "CN=Thick Client");
        assert!(c.self_signed && !c.is_ca && c.has_key);
        assert_eq!(c.uses, ["Client sign-in"]);
        assert_eq!(c.names, ["app.corp.example"]);
        assert_eq!(c.key, "EC 256");
        let p = pem(&der);
        assert!(p.starts_with("-----BEGIN CERTIFICATE-----\n") && p.lines().all(|l| l.len() <= 64));
    }

    #[test]
    fn reads_what_to_send_to_a_pipe() {
        assert_eq!(pipe_bytes("01 00 ff", true).unwrap(), [1, 0, 255]);
        assert!(pipe_bytes("0g", true).is_err() && pipe_bytes("123", true).is_err());
        assert_eq!(pipe_bytes("hi", false).unwrap(), b"hi");
        assert!(valid_pipe("spoolss") && valid_pipe("mojo.1234.5678") && !valid_pipe("..\\x") && !valid_pipe(""));
    }

    #[test]
    fn marks_templates_in_plain_words() {
        let cas = vec![Authority { name: "Corp CA".into(), host: "ca.corp".into(), templates: vec!["User".into(), "Open".into()] }];
        let t = |name: &str, eku: &[&str], name_flag, enroll_flag, can_enroll| RawTemplate {
            name: name.into(),
            display: String::new(),
            eku: eku.iter().map(|s| s.to_string()).collect(),
            name_flag,
            enroll_flag,
            signatures: 0,
            can_enroll,
            can_write: false,
        };
        let mut agent = t("Agent", &["1.3.6.1.4.1.311.20.2.1"], 0, 0, true);
        agent.name = "User".into();
        let mut mine = t("Mine", &["1.3.6.1.5.5.7.3.1"], 0, 0, false);
        mine.can_write = true;
        let s = build_services(
            cas.clone(),
            vec![
                t("WebServer", &["1.3.6.1.5.5.7.3.1"], 1, 0, true),
                t("User", &["1.3.6.1.5.5.7.3.2", "1.3.6.1.5.5.7.3.4"], 0, 0, true),
                t("Open", &["1.3.6.1.5.5.7.3.2"], 1, 0, true),
                t("Locked", &[], 1, 2, false),
            ],
        );
        let more = build_services(cas, vec![agent, mine, t("Any", &[], 0, 0, true)]);
        assert_eq!(more.templates.iter().find(|t| t.name == "User").unwrap().notes, ["Lets you request certificates for other people"]);
        assert_eq!(more.templates.iter().find(|t| t.name == "Mine").unwrap().notes, ["You can change this template"]);
        assert!(more.templates.iter().find(|t| t.name == "Any").unwrap().notes.is_empty(), "not published");
        let by = |n: &str| s.templates.iter().find(|t| t.name == n).unwrap();
        assert_eq!(s.templates[0].name, "Open", "published and requestable first");
        assert!(by("Open").worth_a_look);
        assert!(!by("User").worth_a_look && by("User").signs_in && by("User").uses == ["Client sign-in", "E-mail"]);
        assert!(!by("WebServer").worth_a_look && by("WebServer").authorities.is_empty());
        assert!(by("Locked").needs_approval && by("Locked").signs_in && by("Locked").uses == ["Any purpose"]);
    }

    #[test]
    fn finds_searches_in_the_trace() {
        let events = parse_list::<LdapEvent>(
            r#"[{"time":"t1","id":30,"pid":42,"fields":{"SearchFilter":"(sAMAccountName=maya)","DistinguishedName":"DC=corp,DC=example","ScopeOfSearch":"2","AttributeList":"memberOf;mail"}},
                {"time":"t2","id":1,"pid":42,"fields":{"ServerName":"dc1"}}]"#,
        )
        .unwrap();
        let s = ldap_searches(&events);
        assert_eq!(s, vec![LdapSearch { time: "t1".into(), pid: Some(42), base: "DC=corp,DC=example".into(), filter: "(sAMAccountName=maya)".into(), scope: "subtree".into(), attributes: "memberOf;mail".into() }]);
    }

    #[test]
    fn the_helper_script_carries_its_values_as_base64_only() {
        let s = ldap_helper_script(Path::new(r"C:\Users\o'neil\.plonix\windows-apps\ldap"), "Thick'.exe");
        assert!(!s.contains("o'neil") && !s.contains("Thick'"));
        assert!(!s.contains("__DIR__") && !s.contains("__EXE__"));
    }

    #[test]
    fn groups_what_the_app_did() {
        let ev = |provider: &str, id: u32, time: &str, fields: &[(&str, &str)]| TraceEvent {
            time: time.into(),
            provider: format!("Microsoft-Windows-Kernel-{provider}"),
            id,
            pid: Some(42),
            fields: fields.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        };
        let open = ev("File", 12, "t1", &[("FileName", r"\Device\HarddiskVolume3\Users\maya\AppData\Roaming\Acme\config.ini")]);
        let events = vec![
            open.clone(),
            open.clone(),
            ev("File", 12, "t3", &[("FileName", r"\Device\HarddiskVolume3\Users\maya\AppData\Roaming\Acme\Config.ini")]),
            ev("Registry", 5, "t4", &[("KeyName", r"\REGISTRY\USER\S-1-5-21\Software\Acme"), ("ValueName", "LastServer")]),
            ev("Network", 12, "t5", &[("daddr", "10.0.0.5"), ("dport", "443")]),
            ev("Process", 1, "t6", &[("ProcessID", "77"), ("ImageName", r"\Device\HarddiskVolume3\Windows\System32\cmd.exe")]),
            ev("File", 99, "t7", &[("FileName", "x")]),
        ];
        let rows = group_activity(&events);
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert_eq!((rows[0].kind, rows[0].what, rows[0].count, rows[0].last.as_str()), ("file", "opened", 2, "t3"), "the overlap's copy is dropped and case is ignored");
        assert_eq!(rows[1].target, "\\REGISTRY\\USER\\S-1-5-21\\Software\\Acme \u{203a} LastServer");
        assert_eq!((rows[2].kind, rows[2].target.as_str()), ("network", "10.0.0.5:443"));
        assert_eq!((rows[3].kind, rows[3].what), ("process", "started"));
    }

    #[test]
    fn the_watch_helper_carries_its_values_as_base64_only() {
        let s = watch_helper_script(Path::new(r"C:\Users\o'neil\.plonix\windows-apps\watch"), "Thick'.exe", &[42, 7].into());
        assert!(!s.contains("o'neil") && !s.contains("Thick'") && !s.contains("__PIDS__"));
    }

    #[test]
    fn reads_process_details() {
        let p = parse_list::<ProcessInfo>(r#"{"pid":42,"name":"AcmeLedger","path":"C:\\Acme\\AcmeLedger.exe","command_line":"\"C:\\Acme\\AcmeLedger.exe\" --server ledger","parent_pid":880,"parent":"explorer","user":"CORP\\maya","started":"2026-01-01T00:00:00Z","company":"Acme","product":"Ledger","version":"4.2","signature":"NotSigned","signer":"","modules":{"name":"ledgercore.dll","path":"C:\\Acme\\ledgercore.dll","outside":true},"modules_error":"","children":[],"listening":[{"proto":"TCP","address":"127.0.0.1","port":5050}],"folder_writable":true}"#).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].modules[0].name, "ledgercore.dll", "one module comes as an object, not a list");
        assert!(p[0].folder_writable && p[0].listening[0].port == 5050);
    }

    #[test]
    fn reads_a_finished_recording() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ldap_status(dir.path()).state, "");
        let mut status = vec![0xef, 0xbb, 0xbf];
        status.extend_from_slice(br#"{"state":"done","exe":"Thick.exe","started":"t0","message":""}"#);
        std::fs::write(dir.path().join("status.json"), status).unwrap();
        std::fs::write(dir.path().join("events.json"), r#"{"time":"t1","id":30,"pid":null,"fields":{"SearchFilter":"(cn=*)"}}"#).unwrap();
        assert_eq!(ldap_status(dir.path()).state, "done");
        assert_eq!(ldap_searches(&ldap_events(dir.path()))[0].filter, "(cn=*)");
        ldap_stop(dir.path()).unwrap();
        assert!(dir.path().join("stop").is_file());
    }

    /// These run on the Windows CI runner and read the real Windows.
    #[cfg(windows)]
    mod on_windows {
        use super::super::*;

        #[test]
        fn every_script_parses() {
            let helper = ldap_helper_script(Path::new(r"C:\Temp\plonix"), "x.exe");
            let watch = watch_helper_script(Path::new(r"C:\Temp\plonix"), "x.exe", &[4].into());
            for (name, script) in [
                ("apps", APPS_PS),
                ("events", EVENTS_PS),
                ("logs", LOGS_PS),
                ("connections", CONNECTIONS_PS),
                ("domain", DOMAIN_PS),
                ("smb", SMB_PS),
                ("certs", CERTS_PS),
                ("cert services", CERT_SERVICES_PS),
                ("enroll", ENROLL_PS),
                ("ldap launch", LDAP_LAUNCH_PS),
                ("ldap helper", helper.as_str()),
                ("process", PROCESS_PS),
                ("watch helper", watch.as_str()),
                ("checks", crate::appcheck::scripts()[0]),
                ("stored secrets", crate::appcheck::scripts()[1]),
                ("proxy", crate::appcheck::scripts()[2]),
                ("pipe", PIPE_PS),
            ] {
                let check = "$e = $null; [void][System.Management.Automation.Language.Parser]::ParseInput($env:PLONIX_SCRIPT, [ref]$null, [ref]$e); @($e).Count";
                let out = powershell(check, &[("PLONIX_SCRIPT", script.to_string())], Duration::from_secs(60)).unwrap();
                assert_eq!(out.trim(), "0", "{name} has syntax errors");
            }
        }

        #[test]
        fn reads_its_own_process() {
            let me = Target { name: "plonix-core".into(), pids: [std::process::id()].into() };
            let p = processes(&me).unwrap();
            assert_eq!(p.len(), 1);
            assert!(p[0].path.to_lowercase().ends_with(".exe") && !p[0].command_line.is_empty(), "{:?}", p[0]);
            assert!(p[0].modules.iter().any(|m| m.name.eq_ignore_ascii_case("kernel32.dll")), "{}", p[0].modules_error);
            let extra = crate::appcheck::extra(&p[0]).unwrap();
            assert!(!extra.me.is_empty());
            let checks = crate::appcheck::build(&p[0], &extra, Some(0));
            assert_eq!(checks.iter().find(|c| c.id == "account").unwrap().state, "ok", "{checks:#?}");
            crate::appcheck::secrets(&p[0]).unwrap();
        }

        /// A pipe server in this test answers what it is sent.
        #[test]
        fn sends_to_a_named_pipe() {
            let name = format!("plonix-test-{}", std::process::id());
            let ps = format!("$s = [IO.Pipes.NamedPipeServerStream]::new('{name}', 'InOut', 1, 'Byte'); $s.WaitForConnection(); $b = New-Object byte[] 5; $n = $s.Read($b, 0, 5); $s.Write([Text.Encoding]::ASCII.GetBytes('pong:'), 0, 5); $s.Write($b, 0, $n); $s.Flush(); Start-Sleep -Milliseconds 500; $s.Dispose()");
            let mut server = std::process::Command::new("powershell.exe").args(["-NoProfile", "-Command", &ps]).spawn().unwrap();
            std::thread::sleep(Duration::from_secs(3));
            let r = pipe_send(&name, b"hello", 2000).unwrap();
            let _ = server.wait();
            assert!(r.connected, "{r:?}");
            assert_eq!(r.sent, 5);
            let got = base64::engine::general_purpose::STANDARD.decode(&r.reply).unwrap();
            assert_eq!(got, b"pong:hello");
        }

        /// Points the runner's proxy at a made-up address and back.
        #[test]
        fn proxy_goes_on_and_back() {
            let tmp = tempfile::tempdir().unwrap();
            let home = crate::paths::Home { root: tmp.path().to_path_buf() };
            let before = crate::appcheck::proxy_state(&home, "127.0.0.1:1").unwrap();
            assert!(!before.on);
            let on = crate::appcheck::set_proxy(&home, "127.0.0.1:1", true).unwrap();
            assert!(on.on && on.server == "127.0.0.1:1", "{on:?}");
            let off = crate::appcheck::set_proxy(&home, "127.0.0.1:1", false).unwrap();
            assert!(!off.on);
            assert_eq!(off.server, before.server);
        }

        /// The CI runner is an administrator, so the Watch helper runs
        /// here directly, without the admin prompt.
        #[test]
        fn watch_sees_files_an_app_opens() {
            use std::os::windows::process::CommandExt;
            let dir = tempfile::tempdir().unwrap();
            let mark = dir.path().join("plonix-watch-mark.txt");
            let script = "Start-Sleep -Seconds 6; Set-Content -Path $env:PLONIX_MARK -Value hi; New-Item -Path HKCU:\\Software\\PlonixWatchTest -Force | Out-Null; Set-ItemProperty -Path HKCU:\\Software\\PlonixWatchTest -Name Seen -Value 1; Start-Sleep -Seconds 8";
            let mut app = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .env("PLONIX_MARK", &mark)
                .creation_flags(0x0800_0000)
                .spawn()
                .unwrap();
            let target = Target { name: "powershell".into(), pids: [app.id()].into() };
            let wdir = dir.path().join("watch");
            std::fs::create_dir_all(&wdir).unwrap();
            let helper = watch_helper_script(&wdir, "powershell.exe", &target.pids);
            let runner = std::thread::spawn(move || powershell(&helper, &[], Duration::from_secs(240)));
            std::thread::sleep(Duration::from_secs(20));
            watch_stop(&wdir).unwrap();
            let out = runner.join().unwrap();
            let _ = app.kill();
            for s in ["plonix-watch-a", "plonix-watch-b"] {
                let _ = std::process::Command::new("logman").args(["stop", s, "-ets"]).output();
            }
            let _ = std::process::Command::new("reg").args(["delete", r"HKCU\Software\PlonixWatchTest", "/f"]).output();
            let status = helper_status(&wdir);
            assert_eq!(status.state, "done", "{status:?} {out:?}");
            let rows = group_activity(&watch_events(&wdir));
            let kinds: BTreeSet<&str> = rows.iter().map(|r| r.kind).collect();
            eprintln!("watch saw {} rows of {kinds:?}; {}", rows.len(), status.message);
            assert!(rows.iter().any(|r| r.kind == "file" && r.target.to_lowercase().contains("plonix-watch-mark")), "{:#?}", rows.iter().take(40).collect::<Vec<_>>());
            assert!(rows.iter().any(|r| r.kind == "registry" && r.target.contains("PlonixWatchTest")), "no registry rows: {kinds:?}; {}", status.message);
        }

        #[test]
        fn reads_this_pc() {
            let apps = apps().unwrap();
            assert!(!apps.is_empty());
            let me = Target::find(&apps[0].name).unwrap();
            assert!(!me.pids.is_empty());
            let logs = logs().unwrap();
            assert!(logs.iter().any(|l| l.name == "Application" || l.name == "System"), "{logs:?}");
            events(&["Application".to_string(), "System".to_string(), "No-Such-Log/Plonix".to_string()], 7 * 24 * 60, 50, &Target::default()).unwrap();
            connections(&[443, 445, 389], &Target::default()).unwrap();
            let d = domain().unwrap();
            assert!(!d.user.is_empty());
            let smb = smb().unwrap();
            assert!(!smb.pipes.is_empty());
            let raw: Vec<RawCert> = parse_list(&powershell(CERTS_PS, &[], Duration::from_secs(60)).unwrap()).unwrap();
            let stores: std::collections::BTreeSet<String> = raw.iter().map(|c| format!("{}/{}", c.location, c.store)).collect();
            let certs = certs().unwrap();
            assert!(certs.iter().any(|c| c.store == "Root"), "no trusted roots read: {} raw from {stores:?}, {} described", raw.len(), certs.len());
        }
    }
}
