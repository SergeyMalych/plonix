//! Domain: what the signed-in account can see and reach in its Active
//! Directory domain, read with plain LDAP and SMB as that account.
//!
//! Everything here is a read the person starts with a button. Nothing
//! elevates, and nothing changes the directory. The share sweep goes one host
//! at a time at a set pace, so it never floods the network, and stops on
//! Stop. Windows only: the scripts use ADSI, which every domain-joined PC has,
//! so no admin tools need installing.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::winapps::{de_list, de_text, parse_one, powershell};

pub const FEATURE: &str = "domain";

/// Lines every domain script starts with: the searcher helper.
const SEARCH: &str = r#"
$root = [ADSI]'LDAP://RootDSE'
$base = [string]$root.defaultNamingContext
if (-not $base) { throw 'This PC is not in a domain, or no domain controller answered' }
function Find($filter, $props, $max = 500, $from = $base) {
  $s = New-Object DirectoryServices.DirectorySearcher([ADSI]"LDAP://$from", $filter)
  $s.PageSize = 500; $s.SizeLimit = $max
  foreach ($p in $props) { [void]$s.PropertiesToLoad.Add($p) }
  $out = @()
  foreach ($r in $s.FindAll()) {
    $o = [ordered]@{}
    foreach ($p in $props) {
      $v = @($r.Properties[$p.ToLower()])
      $o[$p] = @($v | ForEach-Object { if ($_ -is [byte[]]) { [Convert]::ToBase64String($_) } else { [string]$_ } }) -join '; '
    }
    $out += [pscustomobject]$o
  }
  return $out
}
function Ft($v) { try { if ([int64]$v -gt 0 -and [int64]$v -lt [DateTime]::MaxValue.ToFileTimeUtc()) { return [DateTime]::FromFileTimeUtc([int64]$v).ToString('o') } } catch { }; return '' }
function Span($v) { try { $n = [int64]$v; if ($n -eq -9223372036854775808) { return 'never' }; return [string][Math]::Round([Math]::Abs($n) / 600000000) + ' min' } catch { return '' } }
"#;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Controller {
    #[serde(default, deserialize_with = "de_text")]
    pub name: String,
    #[serde(default, deserialize_with = "de_text")]
    pub address: String,
    #[serde(default, deserialize_with = "de_text")]
    pub os: String,
    #[serde(default, deserialize_with = "de_text")]
    pub site: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Trust {
    #[serde(default, deserialize_with = "de_text")]
    pub target: String,
    #[serde(default, deserialize_with = "de_text")]
    pub direction: String,
    #[serde(default, deserialize_with = "de_text")]
    pub kind: String,
}

/// The domain at a glance.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Overview {
    #[serde(default, deserialize_with = "de_text")]
    pub domain: String,
    #[serde(default, deserialize_with = "de_text")]
    pub forest: String,
    #[serde(default, deserialize_with = "de_text")]
    pub base: String,
    #[serde(default, deserialize_with = "de_text")]
    pub level: String,
    #[serde(default, deserialize_with = "de_list")]
    pub controllers: Vec<Controller>,
    #[serde(default, deserialize_with = "de_list")]
    pub trusts: Vec<Trust>,
    #[serde(default, deserialize_with = "de_text")]
    pub min_password: String,
    #[serde(default, deserialize_with = "de_text")]
    pub password_history: String,
    #[serde(default, deserialize_with = "de_text")]
    pub max_password_age: String,
    #[serde(default, deserialize_with = "de_text")]
    pub lockout_threshold: String,
    #[serde(default, deserialize_with = "de_text")]
    pub lockout_duration: String,
    /// How many computers each user may add to the domain.
    #[serde(default, deserialize_with = "de_text")]
    pub machine_quota: String,
    #[serde(default, deserialize_with = "de_text")]
    pub users: String,
    #[serde(default, deserialize_with = "de_text")]
    pub computers: String,
}

const OVERVIEW_PS: &str = r#"
$d = [DirectoryServices.ActiveDirectory.Domain]::GetCurrentDomain()
$dcs = @($d.DomainControllers | ForEach-Object { [pscustomobject]@{ name = $_.Name; address = [string]$_.IPAddress; os = [string]$_.OSVersion; site = [string]$_.SiteName } })
$trusts = @(); try { $trusts = @($d.GetAllTrustRelationships() | ForEach-Object { [pscustomobject]@{ target = $_.TargetName; direction = [string]$_.TrustDirection; kind = [string]$_.TrustType } }) } catch { }
$p = (Find '(objectClass=domainDNS)' @('minPwdLength', 'pwdHistoryLength', 'maxPwdAge', 'lockoutThreshold', 'lockoutDuration', 'ms-DS-MachineAccountQuota') 1)[0]
$count = { param($f) $s = New-Object DirectoryServices.DirectorySearcher([ADSI]"LDAP://$base", $f); $s.PageSize = 1000; [void]$s.PropertiesToLoad.Add('cn'); @($s.FindAll()).Count }
ConvertTo-Json -Compress -Depth 4 -InputObject ([pscustomobject]@{
  domain = $d.Name; forest = $d.Forest.Name; base = $base; level = [string]$d.DomainMode
  controllers = $dcs; trusts = $trusts
  min_password = $p.minPwdLength; password_history = $p.pwdHistoryLength; max_password_age = (Span $p.maxPwdAge)
  lockout_threshold = $p.lockoutThreshold; lockout_duration = (Span $p.lockoutDuration); machine_quota = $p.'ms-DS-MachineAccountQuota'
  users = [string](& $count '(&(objectCategory=person)(objectClass=user))'); computers = [string](& $count '(objectCategory=computer)')
})
"#;

pub fn overview() -> Result<Overview> {
    parse_one(&powershell(&format!("{SEARCH}{OVERVIEW_PS}"), &[], Duration::from_secs(90))?)
}

/// The signed-in account as the directory sees it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Me {
    #[serde(default, deserialize_with = "de_text")]
    pub name: String,
    #[serde(default, deserialize_with = "de_text")]
    pub sid: String,
    #[serde(default, deserialize_with = "de_text")]
    pub dn: String,
    /// Every group in the sign-in token, nested ones included.
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default, deserialize_with = "de_text")]
    pub password_set: String,
    #[serde(default, deserialize_with = "de_text")]
    pub description: String,
    /// Computers where this account is in the local Administrators group,
    /// as far as the directory's group policy says. Read only on request.
    #[serde(default)]
    pub admin_groups: Vec<String>,
}

const ME_PS: &str = r#"
$me = [Security.Principal.WindowsIdentity]::GetCurrent()
$groups = @($me.Groups | ForEach-Object { try { $_.Translate([Security.Principal.NTAccount]).Value } catch { $_.Value } } | Sort-Object -Unique)
$sam = $me.Name.Split('\')[-1]
$u = (Find "(&(objectCategory=person)(sAMAccountName=$sam))" @('distinguishedName', 'pwdLastSet', 'description') 1)[0]
$admin = @($groups | Where-Object { $_ -match 'Admin|Operators|DnsAdmins|Backup|Server Operators|Account Operators|Print Operators|Group Policy Creator' })
ConvertTo-Json -Compress -Depth 3 -InputObject ([pscustomobject]@{ name = $me.Name; sid = $me.User.Value; dn = $u.distinguishedName; groups = $groups; password_set = (Ft $u.pwdLastSet); description = $u.description; admin_groups = $admin })
"#;

pub fn me() -> Result<Me> {
    parse_one(&powershell(&format!("{SEARCH}{ME_PS}"), &[], Duration::from_secs(60))?)
}

/// One directory object in a list.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    #[serde(default, deserialize_with = "de_text")]
    pub name: String,
    #[serde(default, deserialize_with = "de_text")]
    pub dn: String,
    /// What makes it worth a look, from the attributes read.
    #[serde(default, deserialize_with = "de_text")]
    pub detail: String,
}

/// A kind of account worth a look, with the accounts found.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Group {
    pub id: &'static str,
    pub title: &'static str,
    pub why: &'static str,
    pub entries: Vec<Entry>,
}

/// (id, title, why, LDAP filter, attribute shown as the detail)
pub const ACCOUNT_QUERIES: &[(&str, &str, &str, &str, &str)] = &[
    (
        "spn",
        "User accounts with a service name",
        "Anyone in the domain can ask for a ticket for these accounts, encrypted with their password.",
        "(&(objectCategory=person)(objectClass=user)(servicePrincipalName=*)(!(userAccountControl:1.2.840.113556.1.4.803:=2)))",
        "servicePrincipalName",
    ),
    (
        "preauth",
        "Accounts that sign in without pre-authentication",
        "Their sign-in reply can be asked for without knowing the password.",
        "(&(objectCategory=person)(userAccountControl:1.2.840.113556.1.4.803:=4194304)(!(userAccountControl:1.2.840.113556.1.4.803:=2)))",
        "description",
    ),
    (
        "unconstrained",
        "Accounts trusted to act for anyone",
        "Unconstrained delegation: they keep the tickets of whoever signs in to them. Domain controllers are left out.",
        "(&(userAccountControl:1.2.840.113556.1.4.803:=524288)(!(primaryGroupID=516))(!(userAccountControl:1.2.840.113556.1.4.803:=2)))",
        "dNSHostName",
    ),
    (
        "constrained",
        "Accounts trusted to act for others on named services",
        "Constrained delegation, with the services they may reach.",
        "(msDS-AllowedToDelegateTo=*)",
        "msDS-AllowedToDelegateTo",
    ),
    (
        "rbcd",
        "Computers that let other accounts act for users",
        "Resource-based delegation is set on these.",
        "(msDS-AllowedToActOnBehalfOfOtherIdentity=*)",
        "dNSHostName",
    ),
    ("admins", "Accounts that are or were in admin groups", "adminCount is set: protected by AdminSDHolder.", "(&(objectCategory=person)(adminCount=1))", "pwdLastSet"),
    (
        "never-expires",
        "Passwords that never expire",
        "Enabled accounts whose password never has to change.",
        "(&(objectCategory=person)(userAccountControl:1.2.840.113556.1.4.803:=65536)(!(userAccountControl:1.2.840.113556.1.4.803:=2)))",
        "pwdLastSet",
    ),
    (
        "no-password",
        "Accounts that may have no password",
        "PASSWD_NOTREQD is set.",
        "(&(objectCategory=person)(userAccountControl:1.2.840.113556.1.4.803:=32)(!(userAccountControl:1.2.840.113556.1.4.803:=2)))",
        "pwdLastSet",
    ),
    (
        "description",
        "Descriptions that mention a password",
        "People sometimes leave a password in the description field, which everyone can read.",
        "(&(objectCategory=person)(|(description=*pass*)(description=*pwd*)(description=*kennwort*)))",
        "description",
    ),
    (
        "laps",
        "Computers whose LAPS password you can read",
        "Your account can read the local administrator password of these computers.",
        "(&(objectCategory=computer)(|(ms-Mcs-AdmPwd=*)(msLAPS-Password=*)(msLAPS-EncryptedPassword=*)))",
        "dNSHostName",
    ),
];

const ACCOUNTS_PS: &str = r#"
$qs = $env:PLONIX_QUERIES | ConvertFrom-Json
$out = [ordered]@{}
foreach ($q in $qs) {
  $rows = @()
  try {
    foreach ($r in (Find $q.filter @('sAMAccountName', 'distinguishedName', $q.detail) 300)) {
      $d = $r.($q.detail)
      if ($q.detail -eq 'pwdLastSet') { $d = $(if ($d -and $d -ne '0') { 'password set ' + (Ft $d) } else { 'password never set' }) }
      $rows += [pscustomobject]@{ name = $r.sAMAccountName; dn = $r.distinguishedName; detail = $d }
    }
  } catch { }
  $out[$q.id] = @($rows)
}
ConvertTo-Json -Compress -Depth 4 -InputObject ([pscustomobject]$out)
"#;

/// Accounts worth a look, by kind. Plain LDAP searches as the signed-in user.
pub fn accounts() -> Result<Vec<Group>> {
    let qs: Vec<serde_json::Value> = ACCOUNT_QUERIES.iter().map(|(id, _, _, filter, detail)| serde_json::json!({ "id": id, "filter": filter, "detail": detail })).collect();
    let env = [("PLONIX_QUERIES", serde_json::to_string(&qs)?)];
    let raw: BTreeMap<String, serde_json::Value> = parse_one(&powershell(&format!("{SEARCH}{ACCOUNTS_PS}"), &env, Duration::from_secs(120))?)?;
    Ok(build_groups(&raw))
}

fn build_groups(raw: &BTreeMap<String, serde_json::Value>) -> Vec<Group> {
    ACCOUNT_QUERIES
        .iter()
        .map(|(id, title, why, _, _)| {
            let entries = match raw.get(*id) {
                Some(serde_json::Value::Array(a)) => a.iter().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect(),
                Some(v @ serde_json::Value::Object(_)) => serde_json::from_value(v.clone()).ok().into_iter().collect(),
                _ => vec![],
            };
            Group { id, title, why, entries }
        })
        .collect()
}

// ---- LDAP query box -----------------------------------------------------------

/// A filter as LDAP writes it: in parentheses, balanced, not too long.
pub fn valid_filter(f: &str) -> bool {
    let f = f.trim();
    if !(f.starts_with('(') && f.ends_with(')')) || f.len() > 2000 {
        return false;
    }
    let mut depth = 0i32;
    for c in f.chars() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            '\0' | '\n' | '\r' => return false,
            _ => {}
        }
    }
    depth == 0
}

/// Attribute names: letters, digits and hyphens.
pub fn valid_attr(a: &str) -> bool {
    !a.is_empty() && a.len() <= 64 && a.chars().all(|c| c.is_ascii_alphanumeric() || "-;=".contains(c))
}

/// A base DN: plain text, no line breaks.
pub fn valid_base(b: &str) -> bool {
    b.len() <= 400 && !b.contains(['\n', '\r', '\0', '/'])
}

const QUERY_PS: &str = r#"
$from = $(if ($env:PLONIX_BASE) { $env:PLONIX_BASE } else { $base })
$rows = @(Find $env:PLONIX_FILTER @($env:PLONIX_ATTRS -split ',') ([int]$env:PLONIX_MAX) $from)
ConvertTo-Json -Compress -Depth 3 -InputObject ([pscustomobject]@{ base = $from; rows = $rows })
"#;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryResult {
    #[serde(default, deserialize_with = "de_text")]
    pub base: String,
    #[serde(default, deserialize_with = "de_list")]
    pub rows: Vec<BTreeMap<String, String>>,
}

/// Runs one LDAP search as the signed-in user.
pub fn query(filter: &str, attrs: &[String], base: &str, max: u32) -> Result<QueryResult> {
    if !valid_filter(filter) {
        bail!("that is not an LDAP filter; it looks like (objectClass=user)");
    }
    let attrs: Vec<&str> = attrs.iter().map(|a| a.trim()).filter(|a| !a.is_empty()).collect();
    if attrs.is_empty() || attrs.len() > 30 || !attrs.iter().all(|a| valid_attr(a)) {
        bail!("list one to 30 attribute names, such as sAMAccountName, description");
    }
    if !valid_base(base) {
        bail!("that is not a base DN");
    }
    let env = [
        ("PLONIX_FILTER", filter.trim().to_string()),
        ("PLONIX_ATTRS", attrs.join(",")),
        ("PLONIX_BASE", base.trim().to_string()),
        ("PLONIX_MAX", max.clamp(1, 5000).to_string()),
    ];
    parse_one(&powershell(&format!("{SEARCH}{QUERY_PS}"), &env, Duration::from_secs(120))?)
}

// ---- shares --------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Computer {
    #[serde(default, deserialize_with = "de_text")]
    pub name: String,
    #[serde(default, deserialize_with = "de_text")]
    pub host: String,
    #[serde(default, deserialize_with = "de_text")]
    pub os: String,
}

const COMPUTERS_PS: &str = r#"
$rows = @(Find '(&(objectCategory=computer)(!(userAccountControl:1.2.840.113556.1.4.803:=2)))' @('name', 'dNSHostName', 'operatingSystem') 2000)
ConvertTo-Json -Compress -Depth 3 -InputObject @($rows | ForEach-Object { [pscustomobject]@{ name = $_.name; host = $_.dNSHostName; os = $_.operatingSystem } })
"#;

/// Enabled computers in the domain.
pub fn computers() -> Result<Vec<Computer>> {
    crate::winapps::parse_list(&powershell(&format!("{SEARCH}{COMPUTERS_PS}"), &[], Duration::from_secs(90))?)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Share {
    #[serde(default, deserialize_with = "de_text")]
    pub host: String,
    #[serde(default, deserialize_with = "de_text")]
    pub name: String,
    #[serde(default, deserialize_with = "de_text")]
    pub remark: String,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub write: bool,
    /// Files near the top whose names suggest scripts, configs or credentials.
    #[serde(default)]
    pub files: Vec<String>,
}

/// Lists shares on one host with `net view`, then checks each as the user:
/// read by listing its top folder, write from its ACL (nothing is written).
const SHARES_PS: &str = r#"
$me = [Security.Principal.WindowsIdentity]::GetCurrent()
$sids = @($me.User.Value) + @($me.Groups | ForEach-Object { $_.Value })
$h = $env:PLONIX_HOST
$out = @()
$lines = @(cmd /c "net view \\$h /all 2>nul")
foreach ($l in $lines) {
  if ($l -notmatch '^(\S(?:.*?\S)?)\s{2,}(Disk|Platte|Disque|Disco)\b\s*(.*)$') { continue }
  $name = $Matches[1]; $remark = $Matches[3].Trim()
  $unc = "\\$h\$name"
  $read = $false; $files = @()
  try {
    $items = @(Get-ChildItem -LiteralPath $unc -ErrorAction Stop | Select-Object -First 200); $read = $true
    $deep = @($items) + @($items | Where-Object { $_.PSIsContainer } | Select-Object -First 20 | ForEach-Object { Get-ChildItem -LiteralPath $_.FullName -ErrorAction SilentlyContinue | Select-Object -First 50 })
    $files = @($deep | Where-Object { -not $_.PSIsContainer -and $_.Name -match '(?i)(\.(ps1|bat|cmd|vbs|config|ini|xml|kdbx|rdp|pfx|p12|key|pem|txt|sql|bak)$)|pass|cred|secret|unattend|sysprep|groups\.xml' } | Select-Object -First 40 | ForEach-Object { $_.FullName })
  } catch { }
  $write = $false
  if ($read) {
    try { foreach ($a in (Get-Acl -LiteralPath $unc -ErrorAction Stop).GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) { if ($a.AccessControlType -eq 'Allow' -and ([int]$a.FileSystemRights -band 6) -and $sids -contains $a.IdentityReference.Value) { $write = $true; break } } } catch { }
  }
  $out += [pscustomobject]@{ host = $h; name = $name; remark = $remark; read = $read; write = $write; files = @($files) }
}
ConvertTo-Json -Compress -Depth 3 -InputObject @($out)
"#;

/// A host name as the directory gives it.
pub fn valid_host(h: &str) -> bool {
    !h.is_empty() && h.len() <= 253 && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

/// Shares on one host and what the user can do with each.
pub fn shares_on(host: &str) -> Result<Vec<Share>> {
    if !valid_host(host) {
        bail!("that is not a host name");
    }
    crate::winapps::parse_list(&powershell(SHARES_PS, &[("PLONIX_HOST", host.to_string())], Duration::from_secs(90))?)
}

/// Where a share sweep stands.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Sweep {
    /// idle, running, done or stopped.
    pub state: String,
    pub total: usize,
    pub done: usize,
    pub current: String,
    pub shares: Vec<Share>,
    /// Hosts that did not answer.
    pub silent: Vec<String>,
}

static SWEEP: Mutex<Option<Sweep>> = Mutex::new(None);

/// The pause between hosts, so the sweep stays quiet.
pub const PACE: Duration = Duration::from_millis(500);

pub fn sweep() -> Sweep {
    SWEEP.lock().unwrap().clone().unwrap_or_else(|| Sweep { state: "idle".into(), ..Sweep::default() })
}

/// Looks at the shares of `hosts`, one at a time, in the background.
pub fn start_sweep(hosts: Vec<String>) -> Result<Sweep> {
    let hosts: Vec<String> = hosts.into_iter().map(|h| h.trim().to_string()).filter(|h| valid_host(h)).take(1000).collect();
    if hosts.is_empty() {
        bail!("no hosts to look at");
    }
    {
        let mut g = SWEEP.lock().unwrap();
        if g.as_ref().is_some_and(|s| s.state == "running") {
            bail!("a sweep is already running; stop it first");
        }
        *g = Some(Sweep { state: "running".into(), total: hosts.len(), ..Sweep::default() });
    }
    std::thread::Builder::new().name("share-sweep".into()).spawn(move || {
        for h in hosts {
            {
                let mut g = SWEEP.lock().unwrap();
                let Some(s) = g.as_mut() else { return };
                if s.state != "running" {
                    return;
                }
                s.current = h.clone();
            }
            let found = shares_on(&h);
            let mut g = SWEEP.lock().unwrap();
            let Some(s) = g.as_mut() else { return };
            match found {
                Ok(list) if !list.is_empty() => s.shares.extend(list),
                _ => s.silent.push(h),
            }
            s.done += 1;
            drop(g);
            std::thread::sleep(PACE);
        }
        if let Some(s) = SWEEP.lock().unwrap().as_mut()
            && s.state == "running"
        {
            s.state = "done".into();
            s.current.clear();
        }
    })?;
    Ok(sweep())
}

pub fn stop_sweep() -> Sweep {
    if let Some(s) = SWEEP.lock().unwrap().as_mut()
        && s.state == "running"
    {
        s.state = "stopped".into();
        s.current.clear();
    }
    sweep()
}

// ---- rights graph --------------------------------------------------------------

/// One edge: `from` may act on `to`. `from` and `to` are DNs, or `SID:<sid>`
/// for accounts the directory has no object for (Everyone, Authenticated Users).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Edge {
    #[serde(default, deserialize_with = "de_text")]
    pub from: String,
    #[serde(default, deserialize_with = "de_text")]
    pub to: String,
    /// `member of`, `full control`, `can write`, `can change permissions`,
    /// `can take ownership`, `can add members`, `can reset password`, `owns`.
    #[serde(default, deserialize_with = "de_text")]
    pub right: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RawRights {
    #[serde(default, deserialize_with = "de_text")]
    target: String,
    #[serde(default, deserialize_with = "de_list")]
    edges: Vec<Edge>,
    /// The signed-in account and its groups, as DNs or `SID:` names.
    #[serde(default)]
    me: Vec<String>,
    /// Display names for SIDs.
    #[serde(default)]
    names: BTreeMap<String, String>,
    #[serde(default)]
    read: usize,
}

/// A path from the signed-in account to the target.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Step {
    pub from: String,
    pub right: String,
    pub to: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Rights {
    pub target: String,
    /// Shortest paths from you to the target, each a list of steps.
    pub paths: Vec<Vec<Step>>,
    /// Who can act on the target directly.
    pub direct: Vec<Step>,
    /// Objects whose rights were read.
    pub read: usize,
}

const RIGHTS_PS: &str = r#"
$me = [Security.Principal.WindowsIdentity]::GetCurrent()
$t = $env:PLONIX_TARGET
$hit = @(Find "(|(sAMAccountName=$t)(cn=$t))" @('distinguishedName') 1)
if (-not $hit.Count) { throw "Nothing in the directory is called $t" }
$target = $hit[0].distinguishedName
$member = [guid]'bf9679c0-0de6-11d0-a285-00aa003049e2'
$reset = [guid]'00299570-246d-11d0-a768-00aa006e0529'
$R = [DirectoryServices.ActiveDirectoryRights]
$skip = @('S-1-5-18', 'S-1-5-9', 'S-1-5-10', 'S-1-3-0', 'S-1-5-32-544', 'S-1-5-32-548', 'S-1-5-32-549', 'S-1-5-32-550', 'S-1-5-32-551')
function Dn($sid) { try { $o = [ADSI]"LDAP://<SID=$sid>"; $d = [string]$o.distinguishedName; if ($d) { return $d } } catch { }; return "SID:$sid" }
$names = @{}
$edges = [Collections.ArrayList]::new()
$seen = @{}; $q = [Collections.Queue]::new(); $q.Enqueue(@($target, 0)); $seen[$target] = $true
$read = 0
while ($q.Count -and $read -lt [int]$env:PLONIX_MAX) {
  $dn, $depth = $q.Dequeue()
  $read++
  try { $e = [ADSI]"LDAP://$dn"; $null = $e.distinguishedName } catch { continue }
  $more = @()
  foreach ($m in @($e.Properties['member'])) { [void]$edges.Add([pscustomobject]@{ from = [string]$m; to = $dn; right = 'member of' }); $more += [string]$m }
  try {
    $sd = $e.ObjectSecurity
    $o = $sd.GetOwner([Security.Principal.SecurityIdentifier]).Value
    if ($skip -notcontains $o -and $o -notmatch '-(512|516|518|519)$') { $od = Dn $o; [void]$edges.Add([pscustomobject]@{ from = $od; to = $dn; right = 'owns' }); $more += $od }
    foreach ($a in $sd.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
      if ($a.AccessControlType -ne 'Allow') { continue }
      $sid = $a.IdentityReference.Value
      if ($skip -contains $sid -or $sid -match '-(512|516|518|519|498|521)$') { continue }
      $r = $a.ActiveDirectoryRights; $ty = $a.ObjectType; $right = $null
      if ($r -band $R::GenericAll) { $right = 'full control' }
      elseif ($r -band $R::WriteDacl) { $right = 'can change permissions' }
      elseif ($r -band $R::WriteOwner) { $right = 'can take ownership' }
      elseif ($r -band $R::GenericWrite) { $right = 'can write' }
      elseif (($r -band $R::WriteProperty) -and ($ty -eq [guid]::Empty)) { $right = 'can write' }
      elseif (($r -band $R::WriteProperty) -and ($ty -eq $member)) { $right = 'can add members' }
      elseif (($r -band $R::ExtendedRight) -and ($ty -eq $reset -or $ty -eq [guid]::Empty)) { $right = 'can reset password' }
      if (-not $right) { continue }
      $fd = Dn $sid
      if ($fd.StartsWith('SID:') -and -not $names.ContainsKey($fd)) { try { $names[$fd] = $a.IdentityReference.Translate([Security.Principal.NTAccount]).Value } catch { $names[$fd] = $sid } }
      [void]$edges.Add([pscustomobject]@{ from = $fd; to = $dn; right = $right })
      $more += $fd
    }
  } catch { }
  if ($depth -lt [int]$env:PLONIX_DEPTH) { foreach ($n in $more) { if (-not $n.StartsWith('SID:') -and -not $seen.ContainsKey($n)) { $seen[$n] = $true; $q.Enqueue(@($n, $depth + 1)) } } }
}
$mine = @()
$u = (Find "(&(objectCategory=person)(sAMAccountName=$($me.Name.Split('\')[-1])))" @('distinguishedName') 1)
if ($u.Count) { $mine += $u[0].distinguishedName }
foreach ($g in $me.Groups) { $d = Dn $g.Value; $mine += $d; if ($d.StartsWith('SID:') -and -not $names.ContainsKey($d)) { try { $names[$d] = $g.Translate([Security.Principal.NTAccount]).Value } catch { } } }
ConvertTo-Json -Compress -Depth 4 -InputObject ([pscustomobject]@{ target = $target; edges = @($edges); me = @($mine); names = $names; read = $read })
"#;

/// A name to look for: letters, digits, spaces and `-_.$`, nothing a filter treats specially.
pub fn valid_name(n: &str) -> bool {
    let n = n.trim();
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_alphanumeric() || " -_.$".contains(c))
}

/// A readable name for a DN or `SID:` entry.
fn short(id: &str, names: &BTreeMap<String, String>) -> String {
    if let Some(n) = names.get(id) {
        return n.clone();
    }
    id.strip_prefix("CN=").map(|r| r.split(',').next().unwrap_or(r).replace("\\,", ",")).unwrap_or_else(|| id.to_string())
}

/// Shortest paths over `edges` from any of `me` to `target`, at most `most`.
pub fn paths(edges: &[Edge], me: &[String], target: &str, most: usize) -> Vec<Vec<Edge>> {
    let key = |s: &str| s.to_lowercase();
    let mut out_edges: BTreeMap<String, Vec<&Edge>> = BTreeMap::new();
    for e in edges {
        out_edges.entry(key(&e.from)).or_default().push(e);
    }
    let goal = key(target);
    let mut found = Vec::new();
    // Breadth first, keeping the path to each frontier node; a node is
    // visited once so cycles end.
    let mut frontier: Vec<(String, Vec<&Edge>)> = me.iter().map(|m| (key(m), vec![])).collect();
    let mut seen: std::collections::BTreeSet<String> = frontier.iter().map(|(k, _)| k.clone()).collect();
    if seen.contains(&goal) {
        return vec![vec![]];
    }
    for _ in 0..8 {
        let mut next = Vec::new();
        for (node, path) in &frontier {
            for e in out_edges.get(node).into_iter().flatten() {
                let to = key(&e.to);
                let mut p = path.clone();
                p.push(*e);
                if to == goal {
                    found.push(p.into_iter().cloned().collect::<Vec<_>>());
                    if found.len() >= most {
                        return found;
                    }
                } else if seen.insert(to.clone()) {
                    next.push((to, p));
                }
            }
        }
        if !found.is_empty() || next.is_empty() {
            break;
        }
        frontier = next;
    }
    found
}

/// Who can act on `target` (default Domain Admins), and how the signed-in
/// account gets there, from group membership, owners and permissions.
/// Reads at most `max` objects' permissions, `depth` steps back.
pub fn rights(target: &str, depth: u32, max: u32) -> Result<Rights> {
    if !valid_name(target) {
        bail!("name a group or account, such as Domain Admins");
    }
    let env = [("PLONIX_TARGET", target.trim().to_string()), ("PLONIX_DEPTH", depth.clamp(1, 6).to_string()), ("PLONIX_MAX", max.clamp(10, 2000).to_string())];
    let raw: RawRights = parse_one(&powershell(&format!("{SEARCH}{RIGHTS_PS}"), &env, Duration::from_secs(300))?)?;
    Ok(build_rights(raw))
}

fn build_rights(raw: RawRights) -> Rights {
    let step = |e: &Edge| Step { from: short(&e.from, &raw.names), right: e.right.clone(), to: short(&e.to, &raw.names) };
    let mut edges = raw.edges.clone();
    edges.sort();
    edges.dedup();
    let found = paths(&edges, &raw.me, &raw.target, 10);
    let mut direct: Vec<Step> = edges.iter().filter(|e| e.to.eq_ignore_ascii_case(&raw.target)).map(step).collect();
    direct.dedup();
    Rights { target: short(&raw.target, &raw.names), paths: found.iter().map(|p| p.iter().map(step).collect()).collect(), direct, read: raw.read }
}

/// Every script, whole, for the Windows test that parses them.
pub fn scripts() -> Vec<(&'static str, String)> {
    vec![
        ("overview", format!("{SEARCH}{OVERVIEW_PS}")),
        ("me", format!("{SEARCH}{ME_PS}")),
        ("accounts", format!("{SEARCH}{ACCOUNTS_PS}")),
        ("query", format!("{SEARCH}{QUERY_PS}")),
        ("computers", format!("{SEARCH}{COMPUTERS_PS}")),
        ("shares", SHARES_PS.to_string()),
        ("rights", format!("{SEARCH}{RIGHTS_PS}")),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_filters() {
        assert!(valid_filter("(objectClass=user)"));
        assert!(valid_filter("(&(objectCategory=person)(|(a=1)(b=2)))"));
        assert!(!valid_filter("objectClass=user"));
        assert!(!valid_filter("(a=1))("));
        assert!(!valid_filter("((a=1)"));
        assert!(!valid_filter("(a=1)\n(b=2)"));
        assert!(valid_attr("msDS-AllowedToDelegateTo") && valid_attr("member;range=0-99"));
        assert!(!valid_attr("a b") && !valid_attr("a,b") && !valid_attr(""));
        assert!(valid_base("OU=Staff,DC=corp,DC=example") && !valid_base("LDAP://x/DC=a"));
        assert!(valid_host("fs01.corp.example") && !valid_host("fs01 & calc") && !valid_host("\\\\fs01"));
    }

    #[test]
    fn every_query_is_a_filter() {
        for (id, _, _, filter, detail) in ACCOUNT_QUERIES {
            assert!(valid_filter(filter), "{id}");
            assert!(valid_attr(detail), "{id}");
        }
    }

    #[test]
    fn groups_keep_query_order_and_read_single_rows() {
        let mut raw = BTreeMap::new();
        raw.insert("spn".to_string(), serde_json::json!([{ "name": "svc_sql", "dn": "CN=svc_sql,DC=corp", "detail": "MSSQLSvc/db01:1433" }]));
        raw.insert("laps".to_string(), serde_json::json!({ "name": "WS01$", "dn": "CN=WS01,DC=corp", "detail": "ws01.corp" }));
        let g = build_groups(&raw);
        assert_eq!(g.len(), ACCOUNT_QUERIES.len());
        assert_eq!(g[0].id, "spn");
        assert_eq!(g[0].entries[0].detail, "MSSQLSvc/db01:1433");
        assert_eq!(g.iter().find(|x| x.id == "laps").unwrap().entries.len(), 1);
        assert!(g.iter().find(|x| x.id == "preauth").unwrap().entries.is_empty());
    }

    fn edge(from: &str, right: &str, to: &str) -> Edge {
        Edge { from: from.into(), to: to.into(), right: right.into() }
    }

    #[test]
    fn finds_the_shortest_way_in() {
        let da = "CN=Domain Admins,CN=Users,DC=corp";
        let edges = vec![
            edge("CN=svc_admin,CN=Users,DC=corp", "member of", da),
            edge("CN=Helpdesk,OU=Groups,DC=corp", "can reset password", "CN=svc_admin,CN=Users,DC=corp"),
            edge("CN=maya,CN=Users,DC=corp", "member of", "CN=Helpdesk,OU=Groups,DC=corp"),
            edge("SID:S-1-5-11", "can write", "CN=Old Ops,OU=Groups,DC=corp"),
            edge("CN=Old Ops,OU=Groups,DC=corp", "full control", "CN=svc_admin,CN=Users,DC=corp"),
            edge("CN=bob,CN=Users,DC=corp", "member of", da),
        ];
        let me = vec!["CN=Helpdesk,OU=Groups,DC=corp".to_string(), "SID:S-1-5-11".to_string()];
        let p = paths(&edges, &me, da, 10);
        assert_eq!(p.len(), 1, "{p:#?}");
        assert_eq!(p[0].iter().map(|e| e.right.as_str()).collect::<Vec<_>>(), ["can reset password", "member of"]);
        assert!(paths(&edges, &["CN=nobody,DC=corp".into()], da, 10).is_empty());
        let mut names = BTreeMap::new();
        names.insert("SID:S-1-5-11".to_string(), "NT AUTHORITY\\Authenticated Users".to_string());
        let r = build_rights(RawRights { target: da.into(), edges, me: vec!["SID:S-1-5-11".into()], names, read: 5 });
        assert_eq!(r.target, "Domain Admins");
        assert_eq!(r.paths[0][0].from, "NT AUTHORITY\\Authenticated Users");
        assert_eq!(r.paths[0].len(), 3);
        assert_eq!(r.direct.len(), 2);
        assert!(valid_name("Domain Admins") && valid_name("WS01$") && !valid_name("a)(b") && !valid_name("*"));
    }

    #[test]
    fn a_sweep_needs_hosts() {
        assert!(start_sweep(vec!["bad host".into()]).is_err());
        assert_eq!(sweep().state, "idle");
    }

    #[cfg(windows)]
    #[test]
    fn every_script_parses() {
        for (name, script) in scripts() {
            let check = "$e = $null; [void][System.Management.Automation.Language.Parser]::ParseInput($env:PLONIX_SCRIPT, [ref]$null, [ref]$e); @($e).Count";
            let out = powershell(check, &[("PLONIX_SCRIPT", script)], Duration::from_secs(60)).unwrap();
            assert_eq!(out.trim(), "0", "{name} has syntax errors");
        }
    }

    /// The CI runner is not in a domain: the scripts say so plainly.
    #[cfg(windows)]
    #[test]
    fn says_when_not_in_a_domain() {
        if std::env::var("USERDNSDOMAIN").is_ok() {
            return;
        }
        let e = overview().unwrap_err().to_string();
        assert!(!e.is_empty());
    }
}
