//! Checks for a Windows app: what Plonix already reads about it, turned into
//! a short list a tester goes through (see [`crate::winapps`]).
//!
//! Each check says `look` (something worth a closer look), `ok`, or
//! `unknown` (Windows would not say). Nothing here changes the PC, except
//! [`set_proxy`] and [`trust_ca`], which run only when the person presses
//! their buttons.
//!
//! Secrets at rest are found in Rust: config files in the app's folder and in
//! the data folders named after it, then its registry keys and saved Windows
//! credentials, matched against the same secret patterns as the traffic.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::winapps::{ProcessInfo, de_list, de_text, parse_one, powershell};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Check {
    pub id: &'static str,
    pub title: &'static str,
    /// `look`, `ok` or `unknown`.
    pub state: &'static str,
    pub detail: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Folder {
    #[serde(default, deserialize_with = "de_text")]
    pub path: String,
    #[serde(default)]
    pub writable: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Runner {
    #[serde(default, deserialize_with = "de_text")]
    pub name: String,
    #[serde(default, deserialize_with = "de_text")]
    pub path: String,
    #[serde(default, deserialize_with = "de_text")]
    pub account: String,
    /// The signed-in user may change the file it runs.
    #[serde(default)]
    pub writable: bool,
}

/// What [`EXTRA_PS`] reads besides the process itself.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Extra {
    #[serde(default, deserialize_with = "de_text")]
    pub me: String,
    /// Folders of the modules loaded from outside Windows.
    #[serde(default, deserialize_with = "de_list")]
    pub module_folders: Vec<Folder>,
    #[serde(default, deserialize_with = "de_list")]
    pub services: Vec<Runner>,
    #[serde(default, deserialize_with = "de_list")]
    pub tasks: Vec<Runner>,
}

/// Services and scheduled tasks that run files from the app's folder, and
/// which module folders the user can write to.
const EXTRA_PS: &str = r#"
$me = [Security.Principal.WindowsIdentity]::GetCurrent()
$sids = @($me.User.Value) + @($me.Groups | ForEach-Object { $_.Value } | Where-Object { $_ -ne 'S-1-5-32-544' })
function Test-Writable($p) {
  try {
    foreach ($a in (Get-Acl -LiteralPath $p -ErrorAction Stop).GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
      if ($a.AccessControlType -eq 'Allow' -and ([int]$a.FileSystemRights -band 6) -and $sids -contains $a.IdentityReference.Value) { return $true }
    }
  } catch { }
  return $false
}
function Get-Exe($cmd) {
  if (-not $cmd) { return '' }
  $c = [Environment]::ExpandEnvironmentVariables("$cmd").Trim()
  if ($c.StartsWith('"')) { return $c.Substring(1, [Math]::Max(0, $c.IndexOf('"', 1) - 1)) }
  $m = [regex]::Match($c, '^(.+?\.(exe|dll|bat|cmd|ps1))(\s|$)', 'IgnoreCase')
  if ($m.Success) { return $m.Groups[1].Value }
  return ($c -split ' ')[0]
}
$dir = $env:PLONIX_DIR
$folders = @()
foreach ($f in @($env:PLONIX_MODS -split "`n" | Where-Object { $_ } | ForEach-Object { Split-Path $_ } | Sort-Object -Unique)) { $folders += [pscustomobject]@{ path = $f; writable = (Test-Writable $f) } }
$svcs = @()
if ($dir) {
  foreach ($s in @(Get-CimInstance Win32_Service -ErrorAction SilentlyContinue)) {
    $exe = Get-Exe $s.PathName
    if ($exe -and $exe.StartsWith($dir, [StringComparison]::OrdinalIgnoreCase)) { $svcs += [pscustomobject]@{ name = $s.Name; path = $exe; account = $s.StartName; writable = ((Test-Writable $exe) -or (Test-Writable (Split-Path $exe))) } }
  }
}
$tasks = @()
if ($dir) {
  foreach ($t in @(Get-ScheduledTask -ErrorAction SilentlyContinue)) {
    foreach ($a in @($t.Actions)) {
      $exe = Get-Exe $a.Execute
      if ($exe -and $exe.StartsWith($dir, [StringComparison]::OrdinalIgnoreCase)) { $tasks += [pscustomobject]@{ name = "$($t.TaskPath)$($t.TaskName)"; path = $exe; account = $t.Principal.UserId; writable = ((Test-Writable $exe) -or (Test-Writable (Split-Path $exe))) } }
    }
  }
}
ConvertTo-Json -InputObject ([pscustomobject]@{ me = $me.Name; module_folders = @($folders); services = @($svcs); tasks = @($tasks) }) -Compress -Depth 4
"#;

fn folder_of(path: &str) -> String {
    match path.rfind(['\\', '/']) {
        Some(i) => path[..i].to_string(),
        None => String::new(),
    }
}

/// Reads what the checks need besides the process.
pub fn extra(p: &ProcessInfo) -> Result<Extra> {
    let mods: Vec<&str> = p.modules.iter().filter(|m| m.outside).map(|m| m.path.as_str()).take(200).collect();
    let env = [("PLONIX_DIR", folder_of(&p.path)), ("PLONIX_MODS", mods.join("\n"))];
    parse_one(&powershell(EXTRA_PS, &env, Duration::from_secs(90))?)
}

fn local_only(address: &str) -> bool {
    let a = address.trim_matches(['[', ']']);
    a.starts_with("127.") || a == "::1" || a.eq_ignore_ascii_case("localhost")
}

fn same_user(a: &str, b: &str) -> bool {
    let tail = |s: &str| s.rsplit('\\').next().unwrap_or(s).to_lowercase();
    !a.is_empty() && !b.is_empty() && tail(a) == tail(b)
}

/// The checks for one process. `secrets` is how many secrets at rest were found.
pub fn build(p: &ProcessInfo, x: &Extra, secrets: Option<usize>) -> Vec<Check> {
    let mut out = Vec::new();
    let look = |b: bool| if b { "look" } else { "ok" };

    let signed = p.signature == "Valid";
    out.push(Check {
        id: "signed",
        title: "Signed by its publisher",
        state: if p.signature.is_empty() { "unknown" } else { look(!signed) },
        detail: if signed { p.signer.clone() } else if p.signature.is_empty() { "Windows did not say".into() } else { p.signature.clone() },
        items: vec![],
    });

    out.push(Check {
        id: "folder",
        title: "Its folder is not writable by you",
        state: if p.path.is_empty() { "unknown" } else { look(p.folder_writable) },
        detail: if p.folder_writable { "You can put files next to the app, such as a DLL it may load.".into() } else { folder_of(&p.path) },
        items: vec![],
    });

    let open: Vec<String> = x.module_folders.iter().filter(|f| f.writable).map(|f| f.path.clone()).collect();
    out.push(Check {
        id: "modules",
        title: "Its DLLs come from folders you can't write to",
        state: if !p.modules_error.is_empty() { "unknown" } else { look(!open.is_empty()) },
        detail: if !p.modules_error.is_empty() {
            p.modules_error.clone()
        } else if open.is_empty() {
            format!("{} folders checked", x.module_folders.len())
        } else {
            format!("{} of {} folders are writable by you", open.len(), x.module_folders.len())
        },
        items: open,
    });

    for (id, title, list) in [("services", "Services that run its files are safe", &x.services), ("tasks", "Scheduled tasks that run its files are safe", &x.tasks)] {
        let bad: Vec<String> = list.iter().filter(|r| r.writable).map(|r| format!("{} · {} · {}", r.name, r.account, r.path)).collect();
        out.push(Check {
            id,
            title,
            state: look(!bad.is_empty()),
            detail: if list.is_empty() {
                "None found".into()
            } else if bad.is_empty() {
                format!("{} found, none writable by you", list.len())
            } else {
                "You can change a file that runs under another account.".into()
            },
            items: if bad.is_empty() { list.iter().map(|r| format!("{} · {} · {}", r.name, r.account, r.path)).collect() } else { bad },
        });
    }

    let other = !p.user.is_empty() && !x.me.is_empty() && !same_user(&p.user, &x.me);
    out.push(Check {
        id: "account",
        title: "Runs as you",
        state: if p.user.is_empty() { "unknown" } else { look(other) },
        detail: if other { format!("Runs as {}", p.user) } else { p.user.clone() },
        items: vec![],
    });

    let wide: Vec<String> = p.listening.iter().filter(|l| !local_only(&l.address)).map(|l| format!("{} {}:{}", l.proto, l.address, l.port)).collect();
    out.push(Check {
        id: "listening",
        title: "Listens on this PC only",
        state: look(!wide.is_empty()),
        detail: if wide.is_empty() { format!("{} ports, all local", p.listening.len()) } else { "Other machines can reach these ports.".into() },
        items: wide,
    });

    out.push(Check {
        id: "secrets",
        title: "No secrets in its files",
        state: match secrets {
            None => "unknown",
            Some(n) => look(n > 0),
        },
        detail: match secrets {
            None => "Not read yet".into(),
            Some(0) => "Nothing found in its config files, registry keys or saved credentials".into(),
            Some(n) => format!("{n} found; see Secrets"),
        },
        items: vec![],
    });
    out
}

// ---- secrets at rest -----------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Secret {
    /// A file path, a registry key, or `Windows credentials`.
    pub place: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    pub label: String,
    pub value: String,
    /// The line it was found on, cut.
    pub text: String,
}

const EXTS: &[&str] = &["config", "json", "ini", "xml", "yaml", "yml", "env", "properties", "conf", "cfg", "txt", "settings", "toml", "reg", "ps1", "bat", "cmd", "js", "sqlite-wal", "log"];
const MAX_FILES: usize = 3000;
const MAX_SIZE: u64 = 1024 * 1024;
const MAX_HITS: usize = 300;

/// Letters and digits only, lower case: `Acme Corp.` → `acmecorp`.
fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Folders worth reading for an app: its own folder, and folders under each
/// data root (`%APPDATA%`, `%LOCALAPPDATA%`, `%ProgramData%`, the profile)
/// named after its company, product or program, one or two levels down.
pub fn secret_roots(exe_path: &str, names: &[&str], data_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let dir = folder_of(exe_path);
    if !dir.is_empty() {
        out.push(PathBuf::from(dir));
    }
    let wanted: Vec<String> = names.iter().map(|n| squash(n)).filter(|n| n.len() >= 3 && n != "microsoft" && n != "windows").collect();
    let hit = |p: &Path| {
        let n = squash(&p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default());
        n.len() >= 3 && wanted.iter().any(|w| n == *w || (n.len() >= 4 && (w.contains(&n) || n.contains(w.as_str()))))
    };
    for root in data_roots {
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            if hit(&p) {
                out.push(p.clone());
                continue;
            }
            if let Ok(inner) = std::fs::read_dir(&p) {
                out.extend(inner.flatten().map(|e| e.path()).filter(|q| q.is_dir() && hit(q)));
            }
        }
    }
    out.sort();
    out.dedup();
    // A folder inside another one on the list is read with it.
    let all = out.clone();
    out.retain(|p| !all.iter().any(|q| q != p && p.starts_with(q)));
    out
}

fn keyval() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r#"(?i)\b(password|passwd|pwd|secret|client[_-]?secret|api[_-]?key|apikey|access[_-]?key|auth[_-]?token|access[_-]?token|refresh[_-]?token|token|private[_-]?key|connection[_-]?string)\b["']?\s*(?:=|:|\bvalue\s*=)\s*["']?([^"'\s<>,;}]{4,200})"#,
        )
        .unwrap()
    })
}

/// .NET config: `<add key="DbPassword" value="…" />`.
fn xml_setting() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r#"(?i)\bkey\s*=\s*"([^"]*(?:password|passwd|pwd|secret|token|apikey|api_key|accesskey)[^"]*)"\s+value\s*=\s*"([^"]{4,200})""#).unwrap())
}

/// Values that only look like a secret.
fn placeholder(v: &str) -> bool {
    let l = v.to_lowercase();
    ["true", "false", "null", "none", "empty", "changeme", "password", "xxxx", "****", "${", "{{", "%", "<", "your", "example", "string", "required", "optional", "secret", "token"].iter().any(|p| l.starts_with(p))
        || v.chars().all(|c| c == '*' || c == 'x' || c == 'X')
}

/// Secrets on one line of text.
pub fn secrets_in_line(line: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for c in xml_setting().captures_iter(line) {
        if !placeholder(&c[2]) {
            out.push((c[1].to_string(), c[2].to_string()));
        }
    }
    for c in keyval().captures_iter(line) {
        if out.iter().any(|(_, v)| v == &c[2]) {
            continue;
        }
        let v = c[2].to_string();
        if !placeholder(&v) {
            out.push((format!("{} value", c[1].to_lowercase().replace(['_', '-'], " ")), v));
        }
    }
    let cand = crate::insight::Candidate { side: crate::insight::Side::Request, location: String::new(), text: line, token: false };
    let mut found = Vec::new();
    for d in crate::insight::detectors() {
        d.scan(&cand, &mut found);
    }
    for i in found.into_iter().filter(|i| i.category == crate::insight::Category::Secret) {
        if !out.iter().any(|(_, v)| v.contains(&i.value) || i.value.contains(v.as_str())) {
            out.push((i.label, i.value));
        }
    }
    out
}

fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// Reads text files under `roots` and returns the secrets in them.
pub fn scan_files(roots: &[PathBuf]) -> Vec<Secret> {
    let mut out = Vec::new();
    let mut files = 0;
    let mut stack: Vec<(PathBuf, usize)> = roots.iter().map(|r| (r.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                if depth < 5 {
                    stack.push((p, depth + 1));
                }
                continue;
            }
            let ext = p.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
            if !EXTS.contains(&ext.as_str()) || meta.len() > MAX_SIZE {
                continue;
            }
            files += 1;
            if files > MAX_FILES || out.len() >= MAX_HITS {
                return out;
            }
            let Ok(bytes) = std::fs::read(&p) else { continue };
            let text = decode(&bytes);
            for (n, line) in text.lines().enumerate() {
                for (label, value) in secrets_in_line(line) {
                    out.push(Secret { place: p.display().to_string(), line: Some(n + 1), label, value, text: cut(line.trim(), 200) });
                }
            }
        }
    }
    out
}

/// Text from a file: UTF-16 with a byte order mark (as `.reg` files are), else UTF-8.
fn decode(b: &[u8]) -> String {
    if b.len() >= 2 && b[0] == 0xff && b[1] == 0xfe {
        let units: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(b).into_owned()
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RegValue {
    #[serde(default, deserialize_with = "de_text")]
    key: String,
    #[serde(default, deserialize_with = "de_text")]
    name: String,
    #[serde(default, deserialize_with = "de_text")]
    value: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct Stored {
    #[serde(default, deserialize_with = "de_list")]
    registry: Vec<RegValue>,
    #[serde(default, deserialize_with = "de_list")]
    credentials: Vec<String>,
}

/// String values under the app's registry keys, and saved Windows credentials.
const STORED_PS: &str = r#"
$names = @($env:PLONIX_NAMES -split "`n" | Where-Object { $_ })
$keys = @()
foreach ($hive in 'HKCU:\Software', 'HKLM:\SOFTWARE', 'HKLM:\SOFTWARE\WOW6432Node') {
  foreach ($k in @(Get-ChildItem -LiteralPath $hive -ErrorAction SilentlyContinue)) {
    $n = ($k.PSChildName -replace '[^A-Za-z0-9]', '').ToLower()
    if ($n.Length -lt 3) { continue }
    if ($names -contains $n) { $keys += $k.PSPath; continue }
    foreach ($k2 in @(Get-ChildItem -LiteralPath $k.PSPath -ErrorAction SilentlyContinue)) { if ($names -contains (($k2.PSChildName -replace '[^A-Za-z0-9]', '').ToLower())) { $keys += $k2.PSPath } }
  }
}
$vals = [System.Collections.ArrayList]::new()
foreach ($root in $keys) {
  foreach ($k in @(Get-Item -LiteralPath $root -ErrorAction SilentlyContinue) + @(Get-ChildItem -LiteralPath $root -Recurse -Depth 3 -ErrorAction SilentlyContinue)) {
    foreach ($v in @($k.GetValueNames())) {
      if ($vals.Count -ge 5000) { break }
      $x = $k.GetValue($v, $null, 'DoNotExpandEnvironmentNames')
      if ($x -is [string] -or $x -is [string[]]) { [void]$vals.Add([pscustomobject]@{ key = ($k.Name); name = $v; value = (@($x) -join ' ') }) }
    }
  }
}
$creds = @(cmdkey /list 2>$null | ForEach-Object { if ($_ -match '^\s*Target:\s*(.+)$') { $Matches[1].Trim() } })
ConvertTo-Json -InputObject ([pscustomobject]@{ registry = @($vals); credentials = @($creds) }) -Compress -Depth 3
"#;

/// Secrets found in registry values and saved credentials that name the app.
fn stored_secrets(s: &Stored, names: &[String]) -> Vec<Secret> {
    let mut out = Vec::new();
    for v in &s.registry {
        let line = format!("{}={}", v.name, v.value);
        for (label, value) in secrets_in_line(&line) {
            out.push(Secret { place: v.key.clone(), line: None, label, value, text: cut(&line, 200) });
        }
    }
    for c in &s.credentials {
        let t = squash(c);
        if names.iter().any(|n| t.contains(n.as_str())) {
            out.push(Secret { place: "Windows credentials".into(), line: None, label: "Saved credential".into(), value: c.clone(), text: c.clone() });
        }
    }
    out
}

fn data_roots() -> Vec<PathBuf> {
    ["APPDATA", "LOCALAPPDATA", "ProgramData", "USERPROFILE"].iter().filter_map(|v| std::env::var_os(v)).map(PathBuf::from).collect()
}

/// Everything secret-looking the app keeps: in its folders, its registry
/// keys and saved Windows credentials.
pub fn secrets(p: &ProcessInfo) -> Result<Vec<Secret>> {
    let stem = p.name.trim_end_matches(".exe").to_string();
    let names = [p.company.as_str(), p.product.as_str(), stem.as_str()];
    let roots = secret_roots(&p.path, &names, &data_roots());
    let mut out = scan_files(&roots);
    let squashed: Vec<String> = names.iter().map(|n| squash(n)).filter(|n| n.len() >= 3 && n != "microsoft" && n != "windows").collect();
    if crate::winapps::AVAILABLE && !squashed.is_empty() {
        let env = [("PLONIX_NAMES", squashed.join("\n"))];
        let stored: Stored = parse_one(&powershell(STORED_PS, &env, Duration::from_secs(60))?)?;
        out.extend(stored_secrets(&stored, &squashed));
    }
    out.truncate(MAX_HITS);
    Ok(out)
}

// ---- app traffic through Plonix ------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProxyState {
    /// The PC's proxy points at Plonix.
    #[serde(default)]
    pub on: bool,
    #[serde(default, deserialize_with = "de_text")]
    pub server: String,
    /// Plonix's certificate is trusted by this Windows user.
    #[serde(default)]
    pub trusted: bool,
}

const PROXY_PS: &str = r#"
$k = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings'
$saved = $env:PLONIX_SAVED
if ($env:PLONIX_SET -eq 'on') {
  $now = Get-ItemProperty -LiteralPath $k -ErrorAction SilentlyContinue
  if (-not (Test-Path -LiteralPath $saved)) { ConvertTo-Json -InputObject ([pscustomobject]@{ enable = [int]$now.ProxyEnable; server = [string]$now.ProxyServer; override = [string]$now.ProxyOverride }) -Compress | Set-Content -LiteralPath $saved -Encoding UTF8 }
  Set-ItemProperty -LiteralPath $k -Name ProxyEnable -Value 1 -Type DWord
  Set-ItemProperty -LiteralPath $k -Name ProxyServer -Value $env:PLONIX_PROXY
  Set-ItemProperty -LiteralPath $k -Name ProxyOverride -Value '<local>'
} elseif ($env:PLONIX_SET -eq 'off') {
  if (Test-Path -LiteralPath $saved) {
    $old = Get-Content -LiteralPath $saved -Raw | ConvertFrom-Json
    Set-ItemProperty -LiteralPath $k -Name ProxyEnable -Value ([int]$old.enable) -Type DWord
    if ($old.server) { Set-ItemProperty -LiteralPath $k -Name ProxyServer -Value $old.server } else { Remove-ItemProperty -LiteralPath $k -Name ProxyServer -ErrorAction SilentlyContinue }
    if ($old.override) { Set-ItemProperty -LiteralPath $k -Name ProxyOverride -Value $old.override } else { Remove-ItemProperty -LiteralPath $k -Name ProxyOverride -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $saved -ErrorAction SilentlyContinue
  } else { Set-ItemProperty -LiteralPath $k -Name ProxyEnable -Value 0 -Type DWord }
}
if ($env:PLONIX_SET) {
  Add-Type -Namespace Plonix -Name Inet -MemberDefinition '[DllImport("wininet.dll")] public static extern bool InternetSetOption(IntPtr h, int o, IntPtr b, int l);'
  [void][Plonix.Inet]::InternetSetOption([IntPtr]::Zero, 39, [IntPtr]::Zero, 0)
  [void][Plonix.Inet]::InternetSetOption([IntPtr]::Zero, 37, [IntPtr]::Zero, 0)
}
if ($env:PLONIX_TRUST -eq 'yes') { Import-Certificate -FilePath $env:PLONIX_CA -CertStoreLocation Cert:\CurrentUser\Root | Out-Null }
$now = Get-ItemProperty -LiteralPath $k -ErrorAction SilentlyContinue
$trusted = $false
try {
  $ca = [Security.Cryptography.X509Certificates.X509Certificate2]::new($env:PLONIX_CA)
  $st = [Security.Cryptography.X509Certificates.X509Store]::new('Root', 'CurrentUser'); $st.Open('ReadOnly')
  $trusted = @($st.Certificates | Where-Object { $_.Thumbprint -eq $ca.Thumbprint }).Count -gt 0; $st.Close()
} catch { }
ConvertTo-Json -InputObject ([pscustomobject]@{ on = ([int]$now.ProxyEnable -eq 1 -and [string]$now.ProxyServer -eq $env:PLONIX_PROXY); server = [string]$now.ProxyServer; trusted = $trusted }) -Compress
"#;

fn proxy_run(home: &crate::paths::Home, proxy: &str, set: &str, trust: bool) -> Result<ProxyState> {
    let dir = home.root.join("windows-apps");
    std::fs::create_dir_all(&dir)?;
    let env = [
        ("PLONIX_PROXY", proxy.to_string()),
        ("PLONIX_SET", set.to_string()),
        ("PLONIX_SAVED", dir.join("proxy-before.json").display().to_string()),
        ("PLONIX_CA", home.ca_cert().display().to_string()),
        ("PLONIX_TRUST", if trust { "yes" } else { "" }.to_string()),
    ];
    parse_one(&powershell(PROXY_PS, &env, Duration::from_secs(120))?)
}

/// Whether the PC's proxy points at Plonix and its certificate is trusted.
pub fn proxy_state(home: &crate::paths::Home, proxy: &str) -> Result<ProxyState> {
    proxy_run(home, proxy, "", false)
}

/// Points this Windows user's proxy at Plonix (`on`), or puts back what was
/// there before. Apps that use the Windows proxy settings follow it.
pub fn set_proxy(home: &crate::paths::Home, proxy: &str, on: bool) -> Result<ProxyState> {
    proxy_run(home, proxy, if on { "on" } else { "off" }, false)
}

/// Adds Plonix's certificate to this Windows user's trusted roots. Windows
/// asks the person to confirm.
pub fn trust_ca(home: &crate::paths::Home, proxy: &str) -> Result<ProxyState> {
    proxy_run(home, proxy, "", true)
}

/// Every PowerShell script here, for the Windows test that parses them.
pub fn scripts() -> [&'static str; 3] {
    [EXTRA_PS, STORED_PS, PROXY_PS]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winapps::{Module, Port};

    fn proc() -> ProcessInfo {
        ProcessInfo {
            pid: 7,
            name: "acme".into(),
            path: r"C:\Program Files\Acme\acme.exe".into(),
            user: r"PC\maya".into(),
            signature: "Valid".into(),
            signer: "CN=Acme".into(),
            company: "Acme Corp.".into(),
            product: "Acme Desk".into(),
            modules: vec![Module { name: "a.dll".into(), path: r"C:\Program Files\Acme\a.dll".into(), outside: true }],
            listening: vec![Port { proto: "TCP".into(), address: "127.0.0.1".into(), port: 5000 }],
            ..ProcessInfo::default()
        }
    }

    fn state(c: &[Check], id: &str) -> &'static str {
        c.iter().find(|c| c.id == id).unwrap().state
    }

    #[test]
    fn a_tidy_app_passes() {
        let x = Extra { me: r"PC\Maya".into(), module_folders: vec![Folder { path: r"C:\Program Files\Acme".into(), writable: false }], ..Extra::default() };
        let c = build(&proc(), &x, Some(0));
        assert!(c.iter().all(|c| c.state == "ok"), "{c:#?}");
    }

    #[test]
    fn marks_what_is_worth_a_look() {
        let mut p = proc();
        p.signature = "NotSigned".into();
        p.folder_writable = true;
        p.user = r"NT AUTHORITY\SYSTEM".into();
        p.listening.push(Port { proto: "TCP".into(), address: "0.0.0.0".into(), port: 8080 });
        let x = Extra {
            me: r"PC\maya".into(),
            module_folders: vec![Folder { path: r"C:\Users\maya\AppData\Local\Acme".into(), writable: true }],
            services: vec![Runner { name: "AcmeSvc".into(), path: r"C:\Program Files\Acme\svc.exe".into(), account: "LocalSystem".into(), writable: true }],
            tasks: vec![Runner { name: r"\Acme Update".into(), path: r"C:\Program Files\Acme\up.exe".into(), account: "SYSTEM".into(), writable: false }],
        };
        let c = build(&p, &x, Some(2));
        for id in ["signed", "folder", "modules", "services", "account", "listening", "secrets"] {
            assert_eq!(state(&c, id), "look", "{id}");
        }
        assert_eq!(state(&c, "tasks"), "ok");
        assert_eq!(c.iter().find(|c| c.id == "listening").unwrap().items, ["TCP 0.0.0.0:8080"]);
        assert_eq!(c.iter().find(|c| c.id == "services").unwrap().items, [r"AcmeSvc · LocalSystem · C:\Program Files\Acme\svc.exe"]);
    }

    #[test]
    fn says_when_windows_would_not_tell() {
        let mut p = proc();
        p.modules_error = "Access is denied".into();
        p.signature.clear();
        let c = build(&p, &Extra::default(), None);
        assert_eq!(state(&c, "modules"), "unknown");
        assert_eq!(state(&c, "signed"), "unknown");
        assert_eq!(state(&c, "secrets"), "unknown");
    }

    #[test]
    fn finds_secrets_on_a_line() {
        let got = secrets_in_line(r#"<add key="DbPassword" value="S3cr3t!x" />"#);
        assert_eq!(got, [("DbPassword".to_string(), "S3cr3t!x".to_string())]);
        let got = secrets_in_line(r#""api_key": "k_9f8e7d6c5b4a""#);
        assert_eq!(got, [("api key value".to_string(), "k_9f8e7d6c5b4a".to_string())]);
        let got = secrets_in_line("Server=db;User Id=sa;Password=Hunter22;");
        assert_eq!(got, [("password value".to_string(), "Hunter22".to_string())]);
        assert!(secrets_in_line("password = ${DB_PASSWORD}").is_empty());
        assert!(secrets_in_line(r#""password": """#).is_empty());
        assert!(secrets_in_line("token: true").is_empty());
        let got = secrets_in_line("aws = AKIAABCDEFGHIJKLMNOP");
        assert_eq!(got[0].0, "AWS access key");
    }

    #[test]
    fn reads_the_apps_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("Program Files").join("Acme");
        let data = tmp.path().join("AppData");
        let mine = data.join("Acme Corp").join("Acme Desk");
        let other = data.join("Contoso");
        for d in [&app, &mine, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(app.join("acme.exe.config"), "<add key=\"ApiKey\" value=\"live_1234abcd\"/>\n").unwrap();
        std::fs::write(app.join("readme.txt"), "nothing here\n").unwrap();
        std::fs::write(app.join("big.bin"), "password=notread\n").unwrap();
        std::fs::write(mine.join("settings.json"), "{\n  \"refresh_token\": \"rt-998877\"\n}\n").unwrap();
        std::fs::write(other.join("settings.json"), "{\"token\": \"not-ours-1\"}").unwrap();
        let exe = app.join("acme.exe").display().to_string();
        let roots = secret_roots(&exe, &["Acme Corp.", "Acme Desk", "acme"], std::slice::from_ref(&data));
        assert_eq!(roots, vec![data.join("Acme Corp"), app.clone()]);
        let found = scan_files(&roots);
        let vals: Vec<&str> = found.iter().map(|s| s.value.as_str()).collect();
        assert!(vals.contains(&"live_1234abcd"), "{found:#?}");
        assert!(vals.contains(&"rt-998877"));
        assert!(!vals.contains(&"not-ours-1") && !vals.contains(&"notread"));
        let rt = found.iter().find(|s| s.value == "rt-998877").unwrap();
        assert_eq!(rt.line, Some(2));
    }

    #[test]
    fn reads_registry_and_credentials() {
        let s = Stored {
            registry: vec![RegValue { key: r"HKEY_CURRENT_USER\Software\Acme".into(), name: "Password".into(), value: "pa55word9".into() }, RegValue { key: "k".into(), name: "Theme".into(), value: "dark".into() }],
            credentials: vec!["LegacyGeneric:target=AcmeDesk/maya".into(), "MicrosoftAccount:target=SSO_POP_Device".into()],
        };
        let got = stored_secrets(&s, &["acmedesk".into()]);
        assert_eq!(got.len(), 2, "{got:#?}");
        assert_eq!(got[0].value, "pa55word9");
        assert_eq!(got[1].place, "Windows credentials");
    }

    #[test]
    fn reads_utf16_files() {
        let mut b = vec![0xff, 0xfe];
        b.extend("pwd=Zz9yy8".encode_utf16().flat_map(|u| u.to_le_bytes()));
        assert_eq!(decode(&b), "pwd=Zz9yy8");
    }
}
