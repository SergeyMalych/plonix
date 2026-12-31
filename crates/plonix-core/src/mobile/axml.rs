//! Android's binary XML, as an APK's `AndroidManifest.xml` is stored, read
//! into a small tree; and the checks a tester reads off a manifest.

use anyhow::{Result, anyhow, bail};
use serde::Serialize;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Element>,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
    pub fn flag(&self, name: &str) -> Option<bool> {
        self.attr(name).map(|v| v == "true")
    }
    pub fn kids<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }
}

/// Attribute names by resource id, for manifests whose names were stripped.
const NAMES: &[(u32, &str)] = &[
    (0x0101_0003, "name"),
    (0x0101_0006, "permission"),
    (0x0101_000f, "debuggable"),
    (0x0101_0010, "exported"),
    (0x0101_0018, "authorities"),
    (0x0101_001b, "grantUriPermissions"),
    (0x0101_0027, "scheme"),
    (0x0101_0028, "host"),
    (0x0101_002a, "path"),
    (0x0101_002b, "pathPrefix"),
    (0x0101_002c, "pathPattern"),
    (0x0101_020c, "minSdkVersion"),
    (0x0101_0270, "targetSdkVersion"),
    (0x0101_0280, "allowBackup"),
    (0x0101_021b, "versionCode"),
    (0x0101_021c, "versionName"),
    (0x0101_0272, "testOnly"),
    (0x0101_04ec, "usesCleartextTraffic"),
    (0x0101_0527, "networkSecurityConfig"),
    (0x0101_0001, "label"),
];

fn u16at(b: &[u8], at: usize) -> Result<u16> {
    b.get(at..at + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or_else(|| anyhow!("the manifest is cut short"))
}
fn u32at(b: &[u8], at: usize) -> Result<u32> {
    b.get(at..at + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| anyhow!("the manifest is cut short"))
}

fn strings(b: &[u8], at: usize) -> Result<Vec<String>> {
    let count = u32at(b, at + 8)? as usize;
    let flags = u32at(b, at + 16)?;
    let start = at + u32at(b, at + 20)? as usize;
    let utf8 = flags & 0x100 != 0;
    if count > 500_000 {
        bail!("the manifest's string table is too large");
    }
    let mut out = Vec::with_capacity(count);
    let header = u16at(b, at + 2)? as usize;
    for i in 0..count {
        let off = start + u32at(b, at + header + i * 4)? as usize;
        let s = if utf8 {
            // utf-16 length, then utf-8 length, each one or two bytes.
            let mut p = off;
            let skip = |p: &mut usize| -> Result<usize> {
                let first = *b.get(*p).ok_or_else(|| anyhow!("cut short"))? as usize;
                *p += 1;
                if first & 0x80 != 0 {
                    let second = *b.get(*p).ok_or_else(|| anyhow!("cut short"))? as usize;
                    *p += 1;
                    Ok(((first & 0x7f) << 8) | second)
                } else {
                    Ok(first)
                }
            };
            skip(&mut p)?;
            let len = skip(&mut p)?;
            String::from_utf8_lossy(b.get(p..p + len).ok_or_else(|| anyhow!("the manifest is cut short"))?).to_string()
        } else {
            let mut len = u16at(b, off)? as usize;
            let mut p = off + 2;
            if len & 0x8000 != 0 {
                len = ((len & 0x7fff) << 16) | u16at(b, p)? as usize;
                p += 2;
            }
            let units: Vec<u16> = (0..len).map(|k| u16at(b, p + k * 2)).collect::<Result<_>>()?;
            String::from_utf16_lossy(&units)
        };
        out.push(s);
    }
    Ok(out)
}

fn value(strs: &[String], raw: u32, kind: u8, data: u32) -> String {
    if raw != u32::MAX
        && let Some(s) = strs.get(raw as usize)
    {
        return s.clone();
    }
    match kind {
        0x12 => (data != 0).to_string(),
        0x10 => (data as i32).to_string(),
        0x11 => format!("0x{data:x}"),
        0x01 => format!("@0x{data:08x}"),
        0x03 => strs.get(data as usize).cloned().unwrap_or_default(),
        _ => data.to_string(),
    }
}

/// Reads binary XML into its root element.
pub fn parse(b: &[u8]) -> Result<Element> {
    if b.len() < 8 || u16at(b, 0)? != 0x0003 {
        if b.starts_with(b"<?xml") || b.starts_with(b"<manifest") {
            bail!("this manifest is plain XML, not the binary form an APK carries");
        }
        bail!("not an Android binary XML file");
    }
    let mut strs: Vec<String> = vec![];
    let mut ids: Vec<u32> = vec![];
    let mut stack: Vec<Element> = vec![Element::default()];
    let mut at = u16at(b, 2)? as usize;
    while at + 8 <= b.len() {
        let kind = u16at(b, at)?;
        let header = u16at(b, at + 2)? as usize;
        let size = u32at(b, at + 4)? as usize;
        if size < 8 || at + size > b.len() {
            bail!("the manifest is damaged");
        }
        match kind {
            0x0001 => strs = strings(b, at)?,
            0x0180 => ids = (0..(size - header) / 4).map(|i| u32at(b, at + header + i * 4)).collect::<Result<_>>()?,
            0x0102 => {
                let ext = at + header;
                let name = strs.get(u32at(b, ext + 4)? as usize).cloned().unwrap_or_default();
                let a_start = u16at(b, ext + 8)? as usize;
                let a_size = u16at(b, ext + 10)? as usize;
                let a_count = u16at(b, ext + 12)? as usize;
                let mut attrs = vec![];
                for i in 0..a_count {
                    let p = ext + a_start + i * a_size;
                    let ni = u32at(b, p + 4)? as usize;
                    let mut an = strs.get(ni).cloned().unwrap_or_default();
                    if let Some(id) = ids.get(ni)
                        && let Some((_, n)) = NAMES.iter().find(|(r, _)| r == id)
                        && (an.is_empty() || an != *n)
                    {
                        an = n.to_string();
                    }
                    let raw = u32at(b, p + 8)?;
                    let dtype = *b.get(p + 15).ok_or_else(|| anyhow!("cut short"))?;
                    let data = u32at(b, p + 16)?;
                    attrs.push((an, value(&strs, raw, dtype, data)));
                }
                if stack.len() > 64 {
                    bail!("the manifest nests too deep");
                }
                stack.push(Element { name, attrs, children: vec![] });
            }
            0x0103 => {
                if stack.len() > 1 {
                    let done = stack.pop().unwrap();
                    stack.last_mut().unwrap().children.push(done);
                }
            }
            _ => {}
        }
        at += size;
    }
    while stack.len() > 1 {
        let done = stack.pop().unwrap();
        stack.last_mut().unwrap().children.push(done);
    }
    stack.pop().and_then(|r| r.children.into_iter().next()).ok_or_else(|| anyhow!("the manifest has no elements"))
}

/// What a manifest says, for the Checks tab.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Manifest {
    pub package: String,
    pub version: String,
    pub min_sdk: Option<u32>,
    pub target_sdk: Option<u32>,
    pub permissions: Vec<String>,
    pub exported: Vec<Component>,
    /// scheme://host/path the app opens, from its intent filters.
    pub links: Vec<String>,
    pub checks: Vec<Finding>,
    pub launcher: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Component {
    /// activity, service, receiver or provider.
    pub kind: String,
    pub name: String,
    /// The permission a caller needs, if any.
    pub permission: String,
    /// For a provider, its authorities.
    pub authorities: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Finding {
    pub id: &'static str,
    pub title: String,
    /// "warn" (worth a look), "info" or "ok".
    pub level: &'static str,
    pub detail: String,
}

fn find(id: &'static str, level: &'static str, title: impl Into<String>, detail: impl Into<String>) -> Finding {
    Finding { id, title: title.into(), level, detail: detail.into() }
}

fn full_name(package: &str, name: &str) -> String {
    if name.starts_with('.') {
        format!("{package}{name}")
    } else if !name.contains('.') && !name.is_empty() {
        format!("{package}.{name}")
    } else {
        name.to_string()
    }
}

pub fn read_manifest(root: &Element) -> Manifest {
    let package = root.attr("package").unwrap_or_default().to_string();
    let sdk = root.kids("uses-sdk").next();
    let num = |n: &str| sdk.and_then(|s| s.attr(n)).and_then(|v| v.parse::<u32>().ok());
    let mut m = Manifest {
        package: package.clone(),
        version: root.attr("versionName").unwrap_or_default().to_string(),
        min_sdk: num("minSdkVersion"),
        target_sdk: num("targetSdkVersion"),
        ..Manifest::default()
    };
    let target = m.target_sdk.unwrap_or(1);
    m.permissions = root.kids("uses-permission").chain(root.kids("uses-permission-sdk-23")).filter_map(|p| p.attr("name")).map(str::to_string).collect();
    let Some(app) = root.kids("application").next() else {
        m.checks.push(find("no-application", "info", "No application element", "The manifest declares no app components."));
        return m;
    };
    if app.flag("debuggable") == Some(true) {
        m.checks.push(find("debuggable", "warn", "Debuggable", "android:debuggable is true: anyone with a USB cable can attach a debugger and run code as the app."));
    }
    if app.flag("testOnly") == Some(true) {
        m.checks.push(find("test-only", "info", "Test build", "android:testOnly is true: this is a build for testing."));
    }
    match app.flag("allowBackup") {
        Some(true) => m.checks.push(find("backup", "warn", "Backups allowed", "android:allowBackup is true: `adb backup` and device transfers can copy the app's private data.")),
        None if target < 31 => m.checks.push(find("backup", "warn", "Backups allowed (by default)", "allowBackup is not set and the app targets an Android before 12, where it defaults to true.")),
        _ => {}
    }
    let cleartext = app.flag("usesCleartextTraffic");
    let nsc = app.attr("networkSecurityConfig");
    match (cleartext, nsc) {
        (Some(true), _) => m.checks.push(find("cleartext", "warn", "Plain HTTP allowed", "android:usesCleartextTraffic is true: the app may send data without TLS.")),
        (None, None) if target < 28 => m.checks.push(find("cleartext", "warn", "Plain HTTP allowed (by default)", "The app targets an Android before 9, where plain HTTP is allowed unless a network security config says otherwise.")),
        _ => {}
    }
    if let Some(n) = nsc {
        m.checks.push(find("nsc", "info", "Network security config", format!("The app has its own network security config ({n}): it may pin certificates, trust extra ones or allow plain HTTP for some hosts.")));
    }
    for (tag, kind) in [("activity", "activity"), ("activity-alias", "activity"), ("service", "service"), ("receiver", "receiver"), ("provider", "provider")] {
        for c in app.kids(tag) {
            let name = full_name(&package, c.attr("name").or(c.attr("targetActivity")).unwrap_or_default());
            let filters: Vec<&Element> = c.kids("intent-filter").collect();
            for f in &filters {
                let launcher = f.kids("category").any(|x| x.attr("name") == Some("android.intent.category.LAUNCHER")) && f.kids("action").any(|x| x.attr("name") == Some("android.intent.action.MAIN"));
                if launcher && m.launcher.is_none() && kind == "activity" {
                    m.launcher = Some(name.clone());
                }
                let datas: Vec<&Element> = f.kids("data").collect();
                let schemes: Vec<&str> = datas.iter().filter_map(|d| d.attr("scheme")).collect();
                let hosts: Vec<&str> = datas.iter().filter_map(|d| d.attr("host")).collect();
                let paths: Vec<&str> = datas.iter().filter_map(|d| d.attr("path").or(d.attr("pathPrefix")).or(d.attr("pathPattern"))).collect();
                for s in &schemes {
                    let host = hosts.first().copied().unwrap_or("");
                    let path = paths.first().copied().unwrap_or("");
                    let link = format!("{s}://{host}{path}");
                    if !m.links.contains(&link) && m.links.len() < 200 {
                        m.links.push(link);
                    }
                }
            }
            let exported = match c.flag("exported") {
                Some(e) => e,
                // Before Android 12 a component with an intent filter was exported unless it said not.
                None => !filters.is_empty() && (target < 31 || kind == "provider" && target < 17),
            };
            if exported {
                m.exported.push(Component {
                    kind: kind.to_string(),
                    name,
                    permission: c.attr("permission").unwrap_or_default().to_string(),
                    authorities: c.attr("authorities").unwrap_or_default().to_string(),
                });
            }
        }
    }
    let open: Vec<&Component> = m.exported.iter().filter(|c| c.permission.is_empty() && Some(c.name.as_str()) != m.launcher.as_deref()).collect();
    if !open.is_empty() {
        let names: Vec<String> = open.iter().take(6).map(|c| format!("{} {}", c.kind, c.name.rsplit('.').next().unwrap_or(&c.name))).collect();
        m.checks.push(find("exported", "warn", format!("{} exported without a permission", open.len()), format!("Other apps can start these: {}{}.", names.join(", "), if open.len() > 6 { ", …" } else { "" })));
    }
    if let Some(p) = open.iter().find(|c| c.kind == "provider") {
        m.checks.push(find("provider", "warn", "Content provider open to other apps", format!("{} ({}) is exported with no permission: other apps may read or change its data.", p.name, p.authorities)));
    }
    if !m.links.is_empty() {
        m.checks.push(find("links", "info", format!("{} link{} the app opens", m.links.len(), if m.links.len() == 1 { "" } else { "s" }), "Links from web pages and other apps land in the app: test what each does with its parameters."));
    }
    if let Some(min) = m.min_sdk
        && min < 24
    {
        m.checks.push(find("min-sdk", "info", format!("Runs on Android {}", android_name(min)), "Old Android versions trust certificates a user installed, and miss newer protections."));
    }
    m
}

/// The Android release for an API level, for people.
pub fn android_name(api: u32) -> String {
    let r = match api {
        0..=15 => "4.0",
        16..=18 => "4.1–4.3",
        19..=20 => "4.4",
        21..=22 => "5",
        23 => "6",
        24..=25 => "7",
        26..=27 => "8",
        28 => "9",
        29 => "10",
        30 => "11",
        31..=32 => "12",
        33 => "13",
        34 => "14",
        35 => "15",
        36 => "16",
        _ => return format!("API {api}"),
    };
    r.to_string()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Writes binary XML for a tree, the way aapt2 lays it out.
    pub(crate) struct Writer {
        strs: Vec<String>,
        body: Vec<u8>,
    }

    impl Writer {
        pub(crate) fn new() -> Self {
            // Attribute names first, so the resource map lines up with them.
            Self { strs: NAMES.iter().map(|(_, n)| n.to_string()).collect(), body: vec![] }
        }
        fn idx(&mut self, s: &str) -> u32 {
            if let Some(i) = self.strs.iter().position(|x| x == s) {
                return i as u32;
            }
            self.strs.push(s.to_string());
            (self.strs.len() - 1) as u32
        }
        pub(crate) fn start(&mut self, name: &str, attrs: &[(&str, &str)]) {
            let n = self.idx(name);
            let mut a = vec![];
            for (k, v) in attrs {
                let ki = self.idx(k);
                let (raw, ty, data) = match *v {
                    "true" => (u32::MAX, 0x12u8, 0xffff_ffffu32),
                    "false" => (u32::MAX, 0x12, 0),
                    v if v.parse::<u32>().is_ok() => (u32::MAX, 0x10, v.parse().unwrap()),
                    v => {
                        let i = self.idx(v);
                        (i, 0x03, i)
                    }
                };
                let ns = if *k == "package" { u32::MAX } else { 0 };
                a.extend(ns.to_le_bytes());
                a.extend(ki.to_le_bytes());
                a.extend(raw.to_le_bytes());
                a.extend(8u16.to_le_bytes());
                a.push(0);
                a.push(ty);
                a.extend(data.to_le_bytes());
            }
            let size = 16 + 20 + a.len();
            self.body.extend(0x0102u16.to_le_bytes());
            self.body.extend(16u16.to_le_bytes());
            self.body.extend((size as u32).to_le_bytes());
            self.body.extend([0; 8]);
            self.body.extend(u32::MAX.to_le_bytes());
            self.body.extend(n.to_le_bytes());
            self.body.extend(20u16.to_le_bytes());
            self.body.extend(20u16.to_le_bytes());
            self.body.extend((attrs.len() as u16).to_le_bytes());
            self.body.extend([0; 6]);
            self.body.extend(a);
        }
        pub(crate) fn end(&mut self, name: &str) {
            let n = self.idx(name);
            self.body.extend(0x0103u16.to_le_bytes());
            self.body.extend(16u16.to_le_bytes());
            self.body.extend(24u32.to_le_bytes());
            self.body.extend([0; 8]);
            self.body.extend(u32::MAX.to_le_bytes());
            self.body.extend(n.to_le_bytes());
        }
        pub(crate) fn finish(self) -> Vec<u8> {
            let mut data = vec![];
            let mut offs = vec![];
            for s in &self.strs {
                offs.push(data.len() as u32);
                let u: Vec<u16> = s.encode_utf16().collect();
                data.extend((u.len() as u16).to_le_bytes());
                for c in u {
                    data.extend(c.to_le_bytes());
                }
                data.extend([0, 0]);
            }
            while data.len() % 4 != 0 {
                data.push(0);
            }
            let header = 28;
            let start = header + offs.len() * 4;
            let mut pool = vec![];
            pool.extend(0x0001u16.to_le_bytes());
            pool.extend((header as u16).to_le_bytes());
            pool.extend(((start + data.len()) as u32).to_le_bytes());
            pool.extend((offs.len() as u32).to_le_bytes());
            pool.extend(0u32.to_le_bytes());
            pool.extend(0u32.to_le_bytes());
            pool.extend((start as u32).to_le_bytes());
            pool.extend(0u32.to_le_bytes());
            for o in offs {
                pool.extend(o.to_le_bytes());
            }
            pool.extend(data);
            let mut map = vec![];
            map.extend(0x0180u16.to_le_bytes());
            map.extend(8u16.to_le_bytes());
            map.extend(((8 + NAMES.len() * 4) as u32).to_le_bytes());
            for (id, _) in NAMES {
                map.extend(id.to_le_bytes());
            }
            let mut out = vec![];
            out.extend(0x0003u16.to_le_bytes());
            out.extend(8u16.to_le_bytes());
            out.extend(((8 + pool.len() + map.len() + self.body.len()) as u32).to_le_bytes());
            out.extend(pool);
            out.extend(map);
            out.extend(self.body);
            out
        }
    }

    /// A manifest with one of everything the checks look at.
    pub(crate) fn sample() -> Vec<u8> {
        let mut w = Writer::new();
        w.start("manifest", &[("package", "io.plonix.shop"), ("versionName", "2.1")]);
        w.start("uses-sdk", &[("minSdkVersion", "21"), ("targetSdkVersion", "30")]);
        w.end("uses-sdk");
        w.start("uses-permission", &[("name", "android.permission.INTERNET")]);
        w.end("uses-permission");
        w.start("application", &[("debuggable", "true"), ("networkSecurityConfig", "@xml/nsc")]);
        w.start("activity", &[("name", ".Main")]);
        w.start("intent-filter", &[]);
        w.start("action", &[("name", "android.intent.action.MAIN")]);
        w.end("action");
        w.start("category", &[("name", "android.intent.category.LAUNCHER")]);
        w.end("category");
        w.end("intent-filter");
        w.end("activity");
        w.start("activity", &[("name", "io.plonix.shop.Deep")]);
        w.start("intent-filter", &[]);
        w.start("data", &[("scheme", "plonixshop"), ("host", "order")]);
        w.end("data");
        w.end("intent-filter");
        w.end("activity");
        w.start("provider", &[("name", "Files"), ("exported", "true"), ("authorities", "io.plonix.shop.files")]);
        w.end("provider");
        w.start("service", &[("name", ".Sync"), ("exported", "true"), ("permission", "io.plonix.SYNC")]);
        w.end("service");
        w.start("receiver", &[("name", ".Quiet"), ("exported", "false")]);
        w.start("intent-filter", &[]);
        w.end("intent-filter");
        w.end("receiver");
        w.end("application");
        w.end("manifest");
        w.finish()
    }

    #[test]
    fn reads_a_manifest_and_its_checks() {
        let root = parse(&sample()).unwrap();
        assert_eq!(root.name, "manifest");
        assert_eq!(root.attr("package"), Some("io.plonix.shop"));
        let m = read_manifest(&root);
        assert_eq!(m.package, "io.plonix.shop");
        assert_eq!(m.version, "2.1");
        assert_eq!((m.min_sdk, m.target_sdk), (Some(21), Some(30)));
        assert_eq!(m.permissions, vec!["android.permission.INTERNET"]);
        assert_eq!(m.launcher.as_deref(), Some("io.plonix.shop.Main"));
        assert_eq!(m.links, vec!["plonixshop://order"]);
        let names: Vec<&str> = m.exported.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["io.plonix.shop.Main", "io.plonix.shop.Deep", "io.plonix.shop.Sync", "io.plonix.shop.Files"]);
        let ids: Vec<&str> = m.checks.iter().map(|c| c.id).collect();
        for want in ["debuggable", "backup", "nsc", "exported", "provider", "links", "min-sdk"] {
            assert!(ids.contains(&want), "{want} in {ids:?}");
        }
        assert!(!ids.contains(&"cleartext"), "a network security config decides plain HTTP");
        let exported = m.checks.iter().find(|c| c.id == "exported").unwrap();
        assert!(exported.title.starts_with("2 "), "{}", exported.title);
    }

    /// testdata/fixture.apk was linked by Google's aapt2 from testdata/AndroidManifest.xml.
    #[test]
    fn reads_a_real_apk() {
        let apk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/mobile/testdata/fixture.apk");
        let mut z = crate::mobile::zip::Zip::open(&apk).unwrap();
        let e = z.find("AndroidManifest.xml").unwrap().clone();
        let m = read_manifest(&parse(&z.read(&e, 1 << 20).unwrap()).unwrap());
        assert_eq!((m.package.as_str(), m.version.as_str()), ("io.plonix.fixture", "1.2"));
        assert_eq!((m.min_sdk, m.target_sdk), (Some(21), Some(30)));
        assert_eq!(m.launcher.as_deref(), Some("io.plonix.fixture.Main"));
        assert_eq!(m.links, vec!["plonixfix://order/view"]);
        let ids: Vec<&str> = m.checks.iter().map(|c| c.id).collect();
        for want in ["debuggable", "backup", "cleartext", "nsc", "exported", "provider", "links"] {
            assert!(ids.contains(&want), "{want} in {ids:?}");
        }
        assert!(m.exported.iter().any(|c| c.name == "io.plonix.fixture.Sync" && c.permission == "io.plonix.SYNC"));
    }

    #[test]
    fn refuses_what_is_not_binary_xml() {
        assert!(parse(b"<?xml version='1.0'?><manifest/>").unwrap_err().to_string().contains("plain XML"));
        assert!(parse(b"\x03\x00\x08\x00\xff\xff\xff\xff").is_err());
        assert!(parse(&[]).is_err());
        let mut cut = sample();
        cut.truncate(cut.len() / 2);
        let _ = parse(&cut); // damaged input may fail, but never panics
        assert_eq!(android_name(34), "14");
    }
}
