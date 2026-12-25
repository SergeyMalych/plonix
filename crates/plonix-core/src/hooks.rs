//! Hooks inside a Windows app, through Frida.
//!
//! Watch (see [`crate::winapps`]) sees what an app asks Windows for. Hooks
//! look inside the app: the text it hands to TLS before it is encrypted, the
//! requests it builds, what it protects with DPAPI, the files it opens. They
//! use `frida-inject`, from the open-source Frida project by Ole André Vadla
//! Ravnås (wxWindows Library Licence), downloaded on first use: one pinned
//! version, checked against a SHA-256 kept here before it is unpacked.
//!
//! ```text
//! $PLONIX_HOME/tools/
//! ├── frida-inject.exe
//! └── frida-inject.json   version of this copy
//! ```
//!
//! A hook session runs `frida-inject -p <pid> -s <script>`: the script sends
//! one JSON line per call it sees, read here into a ring of recent calls.
//! Stopping ends frida-inject, and Frida takes its hooks out of the app.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::chromium::{self, Progress, Stage};
use crate::paths::Home;

/// The Frida release Plonix downloads. Pinned, so every copy is one that was tried.
pub const VERSION: &str = "17.32.3";

const RELEASES: &str = "https://github.com/frida/frida/releases/download";
const ASSET: &str = "frida-inject-17.32.3-windows-x86_64.exe.xz";
/// SHA-256 of [`ASSET`], taken from the release when the version was pinned.
const ASSET_SHA256: &str = "51b08b23d2e3c3bdf84323559cb67bec5b1c681f48b7094db91a2f72ddd1379d";

/// What the download weighs, for the button.
pub const SIZE: &str = "about 30 MB";

const MAX_DOWNLOAD: u64 = 80 * 1024 * 1024;
const MAX_UNPACKED: u64 = 300 * 1024 * 1024;
const MANIFEST: &str = "frida-inject.json";

/// Calls kept per session; older ones fall off.
const KEEP: usize = 5000;

/// The kinds of call a session can hook, with their names for people.
pub const GROUPS: &[(&str, &str)] = &[
    ("tls", "TLS"),
    ("http", "HTTP"),
    ("network", "Network"),
    ("dpapi", "DPAPI"),
    ("crypto", "Crypto"),
    ("process", "Processes"),
    ("files", "Files"),
    ("registry", "Registry"),
    ("library", "Libraries"),
];

/// Hooked unless the person picks others: the ones that show data.
pub const DEFAULT_GROUPS: &[&str] = &["tls", "http", "network", "dpapi", "process"];

/// Kinds that repeat the same call often: shown once with a count.
const GROUPED: &[&str] = &["files", "registry", "library", "network"];

/// Frida has a Windows build for x64 only.
pub fn available() -> bool {
    cfg!(all(windows, target_arch = "x86_64"))
}

pub fn exe_path(home: &Home) -> PathBuf {
    home.tools_dir().join("frida-inject.exe")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Installed {
    pub version: String,
}

/// The frida-inject Plonix downloaded, when there is one.
pub fn installed(home: &Home) -> Option<Installed> {
    if !exe_path(home).is_file() {
        return None;
    }
    let version = std::fs::read(home.tools_dir().join(MANIFEST)).ok().and_then(|b| serde_json::from_slice::<Installed>(&b).ok()).map(|i| i.version).unwrap_or_default();
    Some(Installed { version })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Downloads the pinned frida-inject, checks it, unpacks it into the tools folder.
pub fn install(home: &Home, on: &dyn Fn(&Progress)) -> Result<Installed> {
    if !available() {
        bail!("hooks need Windows on an x64 PC");
    }
    let mut p = Progress { stage: Stage::Downloading, version: VERSION.to_string(), ..Progress::default() };
    on(&p);
    let dir = home.tools_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let id = std::process::id();
    let xz = dir.join(format!("frida-download-{id}.xz"));
    let staging = dir.join(format!("frida-inject-{id}.exe"));
    let result = (|| -> Result<Installed> {
        let url = format!("{RELEASES}/{VERSION}/{ASSET}");
        let agent = chromium::agent(&url)?;
        let mut hash = Sha256::new();
        chromium::save(chromium::get(&agent, &url)?, &xz, MAX_DOWNLOAD, &mut p, on, &mut |chunk| hash.update(chunk))?;
        p.stage = Stage::Verifying;
        on(&p);
        let got = hex(&hash.finalize());
        if !got.eq_ignore_ascii_case(ASSET_SHA256) {
            bail!("{ASSET} does not match its checksum (expected {ASSET_SHA256}, got {got}); nothing was installed");
        }
        p.stage = Stage::Unpacking;
        on(&p);
        unxz(&xz, &staging)?;
        p.stage = Stage::Verifying;
        on(&p);
        check_starts(&staging)?;
        let dest = exe_path(home);
        std::fs::rename(&staging, &dest).with_context(|| format!("putting frida-inject in place (stop any hooks first): {}", dest.display()))?;
        std::fs::write(dir.join(MANIFEST), serde_json::to_vec_pretty(&Installed { version: VERSION.to_string() })?)?;
        installed(home).ok_or_else(|| anyhow!("frida-inject is not where it was put"))
    })();
    let _ = std::fs::remove_file(&xz);
    let _ = std::fs::remove_file(&staging);
    match result {
        Ok(found) => {
            p.stage = Stage::Done;
            on(&p);
            Ok(found)
        }
        Err(e) => {
            p.stage = Stage::Failed;
            p.error = Some(format!("{e:#}"));
            on(&p);
            Err(e)
        }
    }
}

/// Unpacks an .xz file, refusing one that grows past [`MAX_UNPACKED`].
pub fn unxz(src: &Path, dest: &Path) -> Result<()> {
    let input = std::io::BufReader::new(std::fs::File::open(src)?);
    let out = std::fs::File::create(dest).with_context(|| format!("creating {}", dest.display()))?;
    let mut limited = Limited { inner: std::io::BufWriter::new(out), left: MAX_UNPACKED };
    lzma_rs::xz_decompress(&mut input.take(MAX_DOWNLOAD), &mut limited).map_err(|e| anyhow!("unpacking {}: {e}", src.display()))?;
    use std::io::Write;
    limited.inner.flush()?;
    Ok(())
}

struct Limited<W> {
    inner: W,
    left: u64,
}

impl<W: std::io::Write> std::io::Write for Limited<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() as u64 > self.left {
            return Err(std::io::Error::other("the download unpacks to more than expected"));
        }
        self.left -= buf.len() as u64;
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn command(exe: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Runs `frida-inject --version`: proves the copy is whole and runs here.
fn check_starts(exe: &Path) -> Result<()> {
    let mut child = command(exe).arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().with_context(|| format!("frida-inject does not start ({})", exe.display()))?;
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            bail!("frida-inject did not answer when started; try again");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        bail!("frida-inject was downloaded but does not run here: {}", err.trim().lines().last().unwrap_or("no output"));
    }
    Ok(())
}

static DOWNLOAD: Mutex<Option<Progress>> = Mutex::new(None);

pub fn download_progress() -> Progress {
    DOWNLOAD.lock().unwrap().clone().unwrap_or_default()
}

/// Starts the download in the background, unless one is running.
pub fn start_install(home: &Home) -> Progress {
    let mut job = DOWNLOAD.lock().unwrap();
    if job.as_ref().is_some_and(|p| p.stage.busy()) {
        return job.clone().unwrap_or_default();
    }
    let first = Progress { stage: Stage::Downloading, version: VERSION.to_string(), ..Progress::default() };
    *job = Some(first.clone());
    drop(job);
    let home = home.clone();
    let spawned = std::thread::Builder::new().name("frida-install".into()).spawn(move || {
        if let Err(e) = install(&home, &|p| *DOWNLOAD.lock().unwrap() = Some(p.clone())) {
            tracing::warn!("downloading frida-inject: {e:#}");
        }
    });
    if let Err(e) = spawned {
        let failed = Progress { stage: Stage::Failed, error: Some(e.to_string()), ..Progress::default() };
        *DOWNLOAD.lock().unwrap() = Some(failed.clone());
        return failed;
    }
    first
}

// ---- the script ------------------------------------------------------------------

/// The Frida script. `__GROUPS__` becomes the JSON list of kinds to hook,
/// `__OUT__` the file it writes calls to.
/// Every hook is in a try block: a call Plonix can't read is skipped, never
/// a crash in the app.
pub const SCRIPT: &str = r#"'use strict';
const GROUPS = new Set(__GROUPS__);
const MAX = 2048;
const PS = Process.pointerSize;
const done = new Set();
// frida-inject holds its output back; a file shows calls as they happen.
let F = null;
try { F = new File(__OUT__, 'a'); } catch (e) {}
function emit(m) {
  if (F) { try { F.write(JSON.stringify(m) + '\n'); F.flush(); return; } catch (e) { F = null; } }
  send(m);
}
function out(k, api, d, data, dir) {
  const m = { k: k, api: api, d: d };
  if (data) m.data = data;
  if (dir) m.dir = dir;
  emit(m);
}
function wide(p) { try { return p.isNull() ? '' : p.readUtf16String(); } catch (e) { return ''; } }
function wideN(p, n) { try { return p.isNull() || n <= 0 ? '' : p.readUtf16String(n); } catch (e) { return ''; } }
function preview(p, n) {
  try {
    n = typeof n === 'number' ? n : Number(n);
    if (p.isNull() || !(n > 0)) return null;
    const take = Math.min(n, MAX);
    const b = new Uint8Array(p.readByteArray(take));
    let zeros = 0, plain = 0;
    for (let i = 0; i < b.length; i++) { const c = b[i]; if (i % 2 === 1 && c === 0) zeros++; if (c === 9 || c === 10 || c === 13 || (c >= 32 && c < 127)) plain++; }
    let text = null;
    if (b.length >= 4 && zeros >= Math.floor(b.length / 2) - 1) { try { text = p.readUtf16String(Math.floor(take / 2)); } catch (e) {} }
    if (text === null && plain >= b.length * 0.85) { let s = ''; for (let i = 0; i < b.length; i++) { const c = b[i]; s += (c === 9 || c === 10 || c === 13 || (c >= 32 && c < 127)) ? String.fromCharCode(c) : '.'; } text = s; }
    let hx = '';
    for (let i = 0; i < Math.min(b.length, 512); i++) hx += ('0' + b[i].toString(16)).slice(-2);
    return { size: n, text: text, hex: hx };
  } catch (e) { return null; }
}
function find(mods, name) {
  for (const m of mods) { try { const mod = Process.findModuleByName(m); if (!mod) continue; const a = mod.findExportByName(name); if (a) return a; } catch (e) {} }
  return null;
}
function hook(group, mods, name, cb) {
  if (!GROUPS.has(group)) return;
  const a = find(mods, name);
  if (!a || done.has(a.toString())) return;
  done.add(a.toString());
  try { Interceptor.attach(a, cb); } catch (e) {}
}
const K = ['kernelbase.dll', 'kernel32.dll'];
function secbufs(desc, cb) {
  if (desc.isNull()) return;
  const n = desc.add(4).readU32();
  const bufs = desc.add(8).readPointer();
  for (let i = 0; i < Math.min(n, 8); i++) {
    const b = bufs.add(i * (8 + PS));
    if ((b.add(4).readU32() & 0xfff) === 1) cb(b.add(8).readPointer(), b.readU32());
  }
}
function blob(p) { return p.isNull() ? null : preview(p.add(PS).readPointer(), p.readU32()); }
function sockaddr(p) {
  try {
    const fam = p.readU16();
    const port = (p.add(2).readU8() << 8) | p.add(3).readU8();
    if (fam === 2) { const a = [4, 5, 6, 7].map((i) => p.add(i).readU8()).join('.'); return a + ':' + port; }
    if (fam === 23) { let s = []; for (let i = 0; i < 16; i += 2) s.push(((p.add(8 + i).readU8() << 8) | p.add(9 + i).readU8()).toString(16)); return '[' + s.join(':') + ']:' + port; }
  } catch (e) {}
  return null;
}
const conn = new Map();
const req = new Map();
function install() {
  hook('tls', ['sspicli.dll', 'secur32.dll'], 'EncryptMessage', { onEnter(a) { try { secbufs(a[2], (p, n) => out('tls', 'EncryptMessage', 'sent', preview(p, n), 'out')); } catch (e) {} } });
  hook('tls', ['sspicli.dll', 'secur32.dll'], 'DecryptMessage', { onEnter(a) { this.d = a[1]; }, onLeave(r) { try { if (r.toInt32() === 0) secbufs(this.d, (p, n) => out('tls', 'DecryptMessage', 'received', preview(p, n), 'in')); } catch (e) {} } });
  for (const m of Process.enumerateModules()) sslIn(m);
  hook('http', ['winhttp.dll'], 'WinHttpConnect', { onEnter(a) { this.h = wide(a[1]) + ':' + a[2].toInt32(); }, onLeave(r) { if (!r.isNull()) conn.set(r.toString(), this.h); } });
  hook('http', ['winhttp.dll'], 'WinHttpOpenRequest', { onEnter(a) { this.c = conn.get(a[0].toString()) || ''; this.l = (wide(a[1]) || 'GET') + ' ' + this.c + (wide(a[2]) || '/'); }, onLeave(r) { if (!r.isNull()) { req.set(r.toString(), this.l); out('http', 'WinHttpOpenRequest', this.l); } } });
  hook('http', ['winhttp.dll'], 'WinHttpAddRequestHeaders', { onEnter(a) { const n = a[2].toInt32(); out('http', 'WinHttpAddRequestHeaders', req.get(a[0].toString()) || '', { size: 0, text: n > 0 ? wideN(a[1], n) : wide(a[1]), hex: '' }, 'out'); } });
  hook('http', ['winhttp.dll'], 'WinHttpSendRequest', { onEnter(a) { const n = a[2].toInt32(); const hd = n > 0 ? wideN(a[1], n) : wide(a[1]); const body = preview(a[3], a[4].toInt32()); out('http', 'WinHttpSendRequest', req.get(a[0].toString()) || '', { size: body ? body.size : 0, text: [hd, body ? body.text : ''].filter(Boolean).join('\r\n\r\n'), hex: body ? body.hex : '' }, 'out'); } });
  hook('http', ['wininet.dll'], 'InternetConnectW', { onEnter(a) { this.h = wide(a[1]) + ':' + a[2].toInt32(); }, onLeave(r) { if (!r.isNull()) conn.set(r.toString(), this.h); } });
  hook('http', ['wininet.dll'], 'HttpOpenRequestW', { onEnter(a) { this.l = (wide(a[1]) || 'GET') + ' ' + (conn.get(a[0].toString()) || '') + (wide(a[2]) || '/'); }, onLeave(r) { if (!r.isNull()) { req.set(r.toString(), this.l); out('http', 'HttpOpenRequestW', this.l); } } });
  hook('http', ['wininet.dll'], 'HttpSendRequestW', { onEnter(a) { const n = a[2].toInt32(); const hd = n > 0 ? wideN(a[1], n) : wide(a[1]); const body = preview(a[3], a[4].toInt32()); out('http', 'HttpSendRequestW', req.get(a[0].toString()) || '', { size: body ? body.size : 0, text: [hd, body ? body.text : ''].filter(Boolean).join('\r\n\r\n'), hex: body ? body.hex : '' }, 'out'); } });
  hook('network', ['ws2_32.dll'], 'connect', { onEnter(a) { const s = sockaddr(a[1]); if (s) out('network', 'connect', s); } });
  hook('network', ['ws2_32.dll'], 'WSAConnect', { onEnter(a) { const s = sockaddr(a[1]); if (s) out('network', 'WSAConnect', s); } });
  hook('network', ['ws2_32.dll'], 'GetAddrInfoW', { onEnter(a) { const n = wide(a[0]); if (n) out('network', 'GetAddrInfoW', n); } });
  hook('dpapi', ['crypt32.dll'], 'CryptProtectData', { onEnter(a) { out('dpapi', 'CryptProtectData', wide(a[1]) || 'protect', blob(a[0]), 'out'); } });
  hook('dpapi', ['crypt32.dll'], 'CryptUnprotectData', { onEnter(a) { this.o = a[6]; }, onLeave(r) { if (r.toInt32() !== 0) out('dpapi', 'CryptUnprotectData', 'unprotect', blob(this.o), 'in'); } });
  hook('crypto', ['bcrypt.dll'], 'BCryptEncrypt', { onEnter(a) { out('crypto', 'BCryptEncrypt', 'plain text in', preview(a[1], a[2].toInt32()), 'out'); } });
  hook('crypto', ['bcrypt.dll'], 'BCryptDecrypt', { onEnter(a) { this.o = a[6]; this.n = a[8]; }, onLeave(r) { if (r.toInt32() === 0 && !this.n.isNull()) out('crypto', 'BCryptDecrypt', 'plain text out', preview(this.o, this.n.readU32()), 'in'); } });
  hook('crypto', ['bcrypt.dll'], 'BCryptHashData', { onEnter(a) { out('crypto', 'BCryptHashData', 'hashed', preview(a[1], a[2].toInt32()), 'out'); } });
  hook('process', K, 'CreateProcessW', { onEnter(a) { out('process', 'CreateProcessW', wide(a[1]) || wide(a[0])); } });
  hook('process', ['shell32.dll'], 'ShellExecuteExW', { onEnter(a) { try { const i = a[0]; const off = 4 + 4 + PS + PS; out('process', 'ShellExecuteExW', [wide(i.add(off).readPointer()), wide(i.add(off + PS).readPointer())].filter(Boolean).join(' ')); } catch (e) {} } });
  hook('files', K, 'CreateFileW', { onEnter(a) { const acc = a[1].toUInt32(); out('files', 'CreateFileW', wide(a[0]), null, (acc & 0x40000000) || (acc & 0x10000000) ? 'write' : 'read'); } });
  hook('files', K, 'DeleteFileW', { onEnter(a) { out('files', 'DeleteFileW', wide(a[0]), null, 'write'); } });
  hook('registry', K.concat(['advapi32.dll']), 'RegOpenKeyExW', { onEnter(a) { const k = wide(a[1]); if (k) out('registry', 'RegOpenKeyExW', k); } });
  hook('registry', K.concat(['advapi32.dll']), 'RegCreateKeyExW', { onEnter(a) { const k = wide(a[1]); if (k) out('registry', 'RegCreateKeyExW', k, null, 'write'); } });
  hook('registry', K.concat(['advapi32.dll']), 'RegQueryValueExW', { onEnter(a) { out('registry', 'RegQueryValueExW', wide(a[1]) || '(default)'); } });
  hook('registry', K.concat(['advapi32.dll']), 'RegSetValueExW', { onEnter(a) { out('registry', 'RegSetValueExW', wide(a[1]) || '(default)', preview(a[4], a[5].toInt32()), 'write'); } });
  hook('library', K, 'LoadLibraryExW', { onEnter(a) { out('library', 'LoadLibraryExW', wide(a[0])); } });
}
function sslIn(m) {
  if (!GROUPS.has('tls')) return;
  try {
    const w = m.findExportByName('SSL_write'), r = m.findExportByName('SSL_read');
    if (w && !done.has(w.toString())) { done.add(w.toString()); Interceptor.attach(w, { onEnter(a) { out('tls', 'SSL_write', m.name, preview(a[1], a[2].toInt32()), 'out'); } }); }
    if (r && !done.has(r.toString())) { done.add(r.toString()); Interceptor.attach(r, { onEnter(a) { this.b = a[1]; }, onLeave(n) { const c = n.toInt32(); if (c > 0) out('tls', 'SSL_read', m.name, preview(this.b, c), 'in'); } }); }
  } catch (e) {}
}
install();
try { Process.attachModuleObserver({ onAdded(m) { sslIn(m); install(); } }); } catch (e) {}
emit({ k: 'ready', api: '', d: Array.from(GROUPS).join(','), n: done.size });
"#;

/// The script for `groups`, keeping only kinds Plonix knows, writing to `out`.
pub fn script(groups: &[String], out: &Path) -> String {
    let known: Vec<&str> = groups.iter().map(String::as_str).filter(|g| GROUPS.iter().any(|(k, _)| k == g)).collect();
    let out = serde_json::to_string(&out.to_string_lossy()).unwrap_or_else(|_| "''".into());
    SCRIPT.replace("__GROUPS__", &serde_json::to_string(&known).unwrap_or_else(|_| "[]".into())).replace("__OUT__", &out)
}

// ---- a hook session ------------------------------------------------------------

/// Data a call carried, cut to a preview.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Data {
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub hex: String,
}

/// One call the script saw.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Call {
    pub n: u64,
    /// Milliseconds since 1970.
    pub at: i64,
    pub kind: String,
    pub api: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Data>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub dir: String,
    /// Times this call was seen (grouped kinds only).
    pub count: u64,
}

/// A line frida-inject printed, read as a call. `None` for lines that aren't one.
/// Lines from frida-inject wrap the call (`{"type":"send","payload":…}`);
/// lines from the script's file are the call itself.
pub fn parse_line(line: &str) -> Option<Result<(String, String, String, Option<Data>, String), String>> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let p = match v["type"].as_str() {
        Some("send") => &v["payload"],
        Some("error") => return Some(Err(v["description"].as_str().unwrap_or("the hook script failed").to_string())),
        Some(_) => return None,
        None if v["k"].is_string() => &v,
        None => return None,
    };
    let s = |k: &str| p[k].as_str().unwrap_or("").to_string();
    let data = p.get("data").filter(|d| d.is_object()).and_then(|d| serde_json::from_value::<Data>(d.clone()).ok());
    Some(Ok((s("k"), s("api"), s("d"), data, s("dir"))))
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Status {
    /// idle, starting, hooked, failed or stopped.
    pub state: String,
    pub pid: u32,
    pub exe: String,
    pub groups: Vec<String>,
    pub started: i64,
    pub message: String,
    /// Calls seen in all, kept or not.
    pub seen: u64,
}

struct Session {
    child: Option<Child>,
    status: Status,
    calls: VecDeque<Call>,
    /// Grouped kinds: (kind, api, detail) → index into `calls` by `n`.
    groups: BTreeMap<(String, String, String), u64>,
    next: u64,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn hooks_dir(home: &Home) -> PathBuf {
    home.tools_dir().join("hooks")
}

/// Adds a call to the session, folding repeats of grouped kinds.
fn record(s: &mut Session, kind: String, api: String, detail: String, data: Option<Data>, dir: String) {
    let at = crate::model::now_ms();
    s.status.seen += 1;
    if GROUPED.contains(&kind.as_str()) {
        let key = (kind.clone(), api.clone(), detail.clone());
        if let Some(n) = s.groups.get(&key).copied()
            && let Some(c) = s.calls.iter_mut().rev().find(|c| c.n == n)
        {
            c.count += 1;
            c.at = at;
            if !dir.is_empty() {
                c.dir = dir;
            }
            return;
        }
        s.groups.insert(key, s.next);
    }
    s.calls.push_back(Call { n: s.next, at, kind, api, detail, data, dir, count: 1 });
    s.next += 1;
    while s.calls.len() > KEEP {
        s.calls.pop_front();
    }
}

/// Hooks into `pid` (a process of `exe`) for `groups`. Ends any session first.
pub fn start(home: &Home, pid: u32, exe: &str, groups: &[String]) -> Result<Status> {
    if !available() {
        bail!("hooks need Windows on an x64 PC");
    }
    if installed(home).is_none() {
        bail!("download Frida first");
    }
    let _ = stop();
    let dir = hooks_dir(home);
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("hooks.js");
    let log = dir.join(format!("calls-{pid}.jsonl"));
    let _ = std::fs::remove_file(&log);
    std::fs::write(&file, script(groups, &log))?;
    let mut child = command(&exe_path(home))
        .arg("-p")
        .arg(pid.to_string())
        .arg("-s")
        .arg(&file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("starting frida-inject")?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let status = Status { state: "starting".into(), pid, exe: exe.to_string(), groups: groups.to_vec(), started: crate::model::now_ms(), ..Status::default() };
    *SESSION.lock().unwrap() = Some(Session { child: Some(child), status: status.clone(), calls: VecDeque::new(), groups: BTreeMap::new(), next: 1 });
    if let Some(out) = stdout {
        std::thread::Builder::new().name("frida-out".into()).spawn(move || read_out(out, pid))?;
    }
    if let Some(err) = stderr {
        std::thread::Builder::new().name("frida-err".into()).spawn(move || read_err(err, pid))?;
    }
    std::thread::Builder::new().name("frida-calls".into()).spawn(move || tail(&log, pid))?;
    Ok(status)
}

fn with_session(pid: u32, f: impl FnOnce(&mut Session)) {
    if let Some(s) = SESSION.lock().unwrap().as_mut()
        && s.status.pid == pid
    {
        f(s);
    }
}

fn take_line(pid: u32, line: &str) {
    match parse_line(line) {
        Some(Ok((kind, api, detail, data, dir))) => with_session(pid, |s| {
            if kind == "ready" {
                if s.status.state == "starting" {
                    s.status.state = "hooked".into();
                }
            } else {
                record(s, kind, api, detail, data, dir);
            }
        }),
        Some(Err(e)) => with_session(pid, |s| s.status.message = e),
        None => {}
    }
}

fn read_out(out: impl Read, pid: u32) {
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        take_line(pid, &line);
    }
    finished(pid);
}

fn live(pid: u32) -> bool {
    SESSION.lock().unwrap().as_ref().is_some_and(|s| s.status.pid == pid && matches!(s.status.state.as_str(), "starting" | "hooked"))
}

/// Reads the calls the script writes to its file, as they come.
fn tail(log: &Path, pid: u32) {
    let mut at = 0u64;
    let mut rest = Vec::new();
    loop {
        let going = live(pid);
        if let Ok(mut f) = std::fs::File::open(log) {
            use std::io::{Seek, SeekFrom};
            if f.seek(SeekFrom::Start(at)).is_ok() {
                let mut buf = Vec::new();
                if let Ok(n) = f.take(8 * 1024 * 1024).read_to_end(&mut buf) {
                    at += n as u64;
                    rest.extend_from_slice(&buf);
                    while let Some(i) = rest.iter().position(|&b| b == b'\n') {
                        let line: Vec<u8> = rest.drain(..=i).collect();
                        take_line(pid, &String::from_utf8_lossy(&line));
                    }
                }
            }
        }
        if !going {
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let _ = std::fs::remove_file(log);
}

fn read_err(err: impl Read, pid: u32) {
    for line in BufReader::new(err).lines() {
        let Ok(line) = line else { break };
        let line = line.trim().to_string();
        if !line.is_empty() {
            with_session(pid, |s| s.status.message = line);
        }
    }
}

/// frida-inject ended: by Stop, because the app closed, or because it failed.
fn finished(pid: u32) {
    with_session(pid, |s| {
        if let Some(mut c) = s.child.take() {
            let _ = c.wait();
        }
        s.status.state = match s.status.state.as_str() {
            "stopped" => "stopped".into(),
            "hooked" => {
                if s.status.message.is_empty() {
                    s.status.message = "the app closed".into();
                }
                "stopped".into()
            }
            _ => "failed".into(),
        };
        if s.status.state == "failed" && s.status.message.is_empty() {
            s.status.message = "Frida could not hook into the app".into();
        }
    });
}

/// Ends the session. Frida takes its hooks out of the app.
pub fn stop() -> Result<Status> {
    let mut guard = SESSION.lock().unwrap();
    let Some(s) = guard.as_mut() else { return Ok(Status { state: "idle".into(), ..Status::default() }) };
    if let Some(mut c) = s.child.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
    if matches!(s.status.state.as_str(), "starting" | "hooked") {
        s.status.state = "stopped".into();
        s.status.message.clear();
    }
    Ok(s.status.clone())
}

/// The session's state and every call kept (newest last).
pub fn calls() -> (Status, Vec<Call>) {
    let guard = SESSION.lock().unwrap();
    match guard.as_ref() {
        Some(s) => (s.status.clone(), s.calls.iter().cloned().collect()),
        None => (Status { state: "idle".into(), ..Status::default() }, Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session { child: None, status: Status::default(), calls: VecDeque::new(), groups: BTreeMap::new(), next: 1 }
    }

    #[test]
    fn reads_frida_lines() {
        let Some(Ok((k, api, d, data, dir))) = parse_line(r#"{"type":"send","payload":{"k":"tls","api":"EncryptMessage","d":"sent","data":{"size":5,"text":"hello","hex":"68656c6c6f"},"dir":"out"}}"#) else { panic!() };
        assert_eq!((k.as_str(), api.as_str(), d.as_str(), dir.as_str()), ("tls", "EncryptMessage", "sent", "out"));
        assert_eq!(data.unwrap().text.as_deref(), Some("hello"));
        let Some(Ok((_, _, _, data, _))) = parse_line(r#"{"type":"send","payload":{"k":"files","api":"CreateFileW","d":"C:\\x"}}"#) else { panic!() };
        assert!(data.is_none());
        assert_eq!(parse_line(r#"{"type":"error","description":"ReferenceError: x"}"#), Some(Err("ReferenceError: x".into())));
        assert!(parse_line("Failed to attach: unable to access process").is_none());
        assert!(parse_line("hello").is_none());
        let Some(Ok((k, ..))) = parse_line(r#"{"k":"ready","api":"","d":"tls"}"#) else { panic!() };
        assert_eq!(k, "ready");
        assert!(parse_line(r#"{"type":"log","payload":"x"}"#).is_none());
    }

    #[test]
    fn folds_repeated_file_calls_but_keeps_data_calls() {
        let mut s = session();
        for _ in 0..3 {
            record(&mut s, "files".into(), "CreateFileW".into(), "C:\\a.txt".into(), None, "read".into());
        }
        record(&mut s, "files".into(), "CreateFileW".into(), "C:\\a.txt".into(), None, "write".into());
        record(&mut s, "tls".into(), "EncryptMessage".into(), "sent".into(), None, "out".into());
        record(&mut s, "tls".into(), "EncryptMessage".into(), "sent".into(), None, "out".into());
        assert_eq!(s.calls.len(), 3);
        assert_eq!(s.calls[0].count, 4);
        assert_eq!(s.calls[0].dir, "write");
        assert_eq!(s.status.seen, 6);
    }

    #[test]
    fn keeps_only_recent_calls() {
        let mut s = session();
        for i in 0..(KEEP + 10) {
            record(&mut s, "tls".into(), "SSL_write".into(), i.to_string(), None, String::new());
        }
        assert_eq!(s.calls.len(), KEEP);
        assert_eq!(s.calls[0].detail, "10");
    }

    #[test]
    fn script_names_only_known_groups() {
        let s = script(&["tls".into(), "files".into(), "\"]);alert(1);//".into()], Path::new("C:\\Users\\a'b\\calls.jsonl"));
        assert!(s.starts_with("'use strict';\nconst GROUPS = new Set([\"tls\",\"files\"]);"));
        assert!(!s.contains("alert"));
        assert!(s.contains(r#"new File("C:\\Users\\a'b\\calls.jsonl", 'a')"#));
        assert!(GROUPS.iter().all(|(k, _)| SCRIPT.contains(&format!("hook('{k}'"))));
    }

    #[test]
    fn unpacks_xz() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.xz");
        let mut packed = Vec::new();
        lzma_rs::xz_compress(&mut std::io::Cursor::new(b"frida".to_vec()), &mut packed).unwrap();
        std::fs::write(&src, packed).unwrap();
        let dest = dir.path().join("a");
        unxz(&src, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"frida");
    }

    #[test]
    fn pinned_asset_matches_version() {
        assert!(ASSET.contains(VERSION));
        assert_eq!(ASSET_SHA256.len(), 64);
    }

    /// Hooks a real PowerShell that opens a file and protects text with
    /// DPAPI, and sees both calls. Downloads Frida (about 30 MB) first.
    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn hooks_see_a_real_app() {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home { root: tmp.path().to_path_buf() };
        install(&home, &|_| {}).expect("downloading frida-inject");
        let mark = tmp.path().join("plonix-hook-mark.txt");
        let ps = format!(
            "Add-Type -AssemblyName System.Security; $end=(Get-Date).AddSeconds(90); while((Get-Date) -lt $end) {{ Set-Content -LiteralPath '{}' -Value x; $null=[Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::UTF8.GetBytes('plonix-secret'), $null, 'CurrentUser'); Start-Sleep -Milliseconds 300 }}",
            mark.display()
        );
        let mut app = Command::new("powershell.exe").args(["-NoProfile", "-Command", &ps]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_secs(3));
        start(&home, app.id(), "powershell.exe", &["files".into(), "dpapi".into()]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let (mut file, mut dpapi) = (false, false);
        while Instant::now() < deadline && !(file && dpapi) {
            std::thread::sleep(Duration::from_millis(500));
            let (st, calls) = calls();
            assert_ne!(st.state, "failed", "{}", st.message);
            file |= calls.iter().any(|c| c.kind == "files" && c.detail.to_lowercase().contains("plonix-hook-mark"));
            dpapi |= calls.iter().any(|c| c.kind == "dpapi" && c.data.as_ref().and_then(|d| d.text.as_deref()).is_some_and(|t| t.contains("plonix-secret")));
        }
        let st = stop().unwrap();
        let _ = app.kill();
        assert!(file, "no CreateFileW of the mark file ({st:?})");
        assert!(dpapi, "no CryptProtectData with the secret ({st:?})");
    }
}
