//! Live encodings: text in a Bench request that is encoded only when it is
//! sent. `«base64:admin»` stays readable in the editor and goes out as
//! `YWRtaW4=`. Layers nest, innermost first: `«url:«base64:a&b»»`.
//!
//! The marks are « and », which almost never occur in a request, followed by
//! the name of an encoding this build knows and a colon. Anything else that
//! starts with « is left exactly as it was typed, so a stray « is harmless.

use base64::Engine as _;

/// Whether the Market tool that turns this on is installed.
pub const FEATURE: &str = "live-encodings";

const OPEN: char = '«';
const CLOSE: char = '»';

/// One encoding: the name used in a mark, and what it does.
pub struct Encoding {
    pub name: &'static str,
    pub title: &'static str,
    run: fn(&str) -> String,
}

/// Every encoding a mark may name, in the order the Bench menu lists them.
pub const ENCODINGS: &[Encoding] = &[
    Encoding { name: "url", title: "URL", run: url },
    Encoding { name: "url-all", title: "URL, every character", run: url_all },
    Encoding { name: "url2", title: "URL, twice", run: |s| url(&url(s)) },
    Encoding { name: "base64", title: "Base64", run: |s| base64::engine::general_purpose::STANDARD.encode(s) },
    Encoding { name: "base64url", title: "Base64 URL-safe", run: |s| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s) },
    Encoding { name: "html", title: "HTML entities", run: html },
    Encoding { name: "html-all", title: "HTML, every character", run: html_all },
    Encoding { name: "hex", title: "Hex", run: |s| hex(s.as_bytes()) },
    Encoding { name: "unicode", title: "Unicode escapes \\uXXXX", run: unicode },
    Encoding { name: "js", title: "JavaScript string escapes", run: js },
    Encoding { name: "upper", title: "UPPER CASE", run: |s| s.to_uppercase() },
    Encoding { name: "lower", title: "lower case", run: |s| s.to_lowercase() },
    Encoding { name: "sha1", title: "SHA-1 hash", run: |s| digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, s) },
    Encoding { name: "sha256", title: "SHA-256 hash", run: |s| digest(&ring::digest::SHA256, s) },
];

fn find(name: &str) -> Option<&'static Encoding> {
    ENCODINGS.iter().find(|e| e.name == name)
}

/// Whether `s` holds at least one mark this build would encode.
pub fn has_marks(s: &str) -> bool {
    s.match_indices(OPEN).any(|(i, _)| mark_at(&s[i + OPEN.len_utf8()..]).is_some())
}

/// The encoding named right after a «, and how many bytes the name and its colon take.
fn mark_at(rest: &str) -> Option<(&'static Encoding, usize)> {
    let end = rest.find(':')?;
    if end == 0 || end > 12 {
        return None;
    }
    find(&rest[..end]).map(|e| (e, end + 1))
}

/// Encodes every mark in `s`, innermost first. A mark that is opened but
/// never closed is an error, so a half-typed mark never goes out as is.
pub fn apply(s: &str) -> Result<String, String> {
    if !s.contains(OPEN) {
        return Ok(s.to_string());
    }
    // Each open mark keeps its encoding and the text gathered so far.
    let mut stack: Vec<(&'static Encoding, String)> = vec![];
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let rest = &s[i..];
        let c = rest.chars().next().unwrap_or_default();
        if c == OPEN {
            if let Some((enc, len)) = mark_at(&rest[OPEN.len_utf8()..]) {
                stack.push((enc, String::new()));
                i += OPEN.len_utf8() + len;
                continue;
            }
        }
        if c == CLOSE {
            if let Some((enc, text)) = stack.pop() {
                let done = (enc.run)(&text);
                match stack.last_mut() {
                    Some((_, parent)) => parent.push_str(&done),
                    None => out.push_str(&done),
                }
                i += CLOSE.len_utf8();
                continue;
            }
        }
        match stack.last_mut() {
            Some((_, parent)) => parent.push(c),
            None => out.push(c),
        }
        i += c.len_utf8();
    }
    if let Some((enc, _)) = stack.first() {
        return Err(format!("«{}: is never closed with »", enc.name));
    }
    Ok(out)
}

/// Encodes the marks in a request's URL, headers and body, in place.
pub fn apply_request(url: &mut String, headers: &mut [(String, String)], body: &mut Option<String>) -> Result<(), String> {
    *url = apply(url)?;
    for (k, v) in headers.iter_mut() {
        *k = apply(k)?;
        *v = apply(v)?;
    }
    if let Some(b) = body.as_mut() {
        *b = apply(b)?;
    }
    Ok(())
}

fn url(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn url_all(s: &str) -> String {
    s.bytes().map(|b| format!("%{b:02X}")).collect()
}

fn html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn html_all(s: &str) -> String {
    s.chars().map(|c| format!("&#x{:x};", c as u32)).collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn unicode(s: &str) -> String {
    s.encode_utf16().map(|u| format!("\\u{u:04x}")).collect()
}

fn js(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '<' || c == '>' => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn digest(alg: &'static ring::digest::Algorithm, s: &str) -> String {
    hex(ring::digest::digest(alg, s.as_bytes()).as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_untouched() {
        for s in ["", "GET / HTTP/1.1", "a « b » c", "«nope:x»", "«:x»", "»"] {
            assert_eq!(apply(s).unwrap(), s);
            assert!(!has_marks(s));
        }
    }

    #[test]
    fn encodes_one_mark() {
        assert_eq!(apply("id=«base64:admin»").unwrap(), "id=YWRtaW4=");
        assert_eq!(apply("«url:a b&c=d/é»").unwrap(), "a%20b%26c%3Dd%2F%C3%A9");
        assert_eq!(apply("«url-all:ab»").unwrap(), "%61%62");
        assert_eq!(apply("«url2:a b»").unwrap(), "a%2520b");
        assert_eq!(apply("«html:<a href='x'>»").unwrap(), "&lt;a href=&#39;x&#39;&gt;");
        assert_eq!(apply("«html-all:<a»").unwrap(), "&#x3c;&#x61;");
        assert_eq!(apply("«hex:AZ»").unwrap(), "415a");
        assert_eq!(apply("«unicode:a<»").unwrap(), "\\u0061\\u003c");
        assert_eq!(apply("«js:\"x\"\n<»").unwrap(), "\\\"x\\\"\\n\\x3c");
        assert_eq!(apply("«upper:abc»«lower:DEF»").unwrap(), "ABCdef");
        assert_eq!(apply("«sha256:abc»").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(apply("«sha1:abc»").unwrap(), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(apply("«base64url:??>»").unwrap(), "Pz8-");
        assert!(has_marks("x=«hex:1»"));
    }

    #[test]
    fn nests_innermost_first() {
        assert_eq!(apply("«url:«base64:a&b?»»").unwrap(), "YSZiPw%3D%3D");
        // Text around an inner mark belongs to the outer one.
        assert_eq!(apply("«upper:a«hex:b»c»").unwrap(), "A62C");
        // An unknown mark inside a known one is plain text.
        assert_eq!(apply("«upper:«x:y»»").unwrap(), "«X:Y»");
    }

    #[test]
    fn unclosed_mark_is_refused() {
        assert_eq!(apply("q=«base64:abc").unwrap_err(), "«base64: is never closed with »");
        assert!(apply("«url:«hex:a»").is_err());
    }

    #[test]
    fn whole_request() {
        let mut url = "https://x.example/?q=«url:a b»".to_string();
        let mut headers = vec![("X-«upper:id»".to_string(), "«base64:u:p»".to_string())];
        let mut body = Some("{\"n\":\"«hex:1»\"}".to_string());
        apply_request(&mut url, &mut headers, &mut body).unwrap();
        assert_eq!(url, "https://x.example/?q=a%20b");
        assert_eq!(headers[0], ("X-ID".into(), "dTpw".into()));
        assert_eq!(body.unwrap(), "{\"n\":\"31\"}");
    }

    #[test]
    fn names_are_unique_and_short() {
        for (i, e) in ENCODINGS.iter().enumerate() {
            assert!(e.name.len() <= 12 && !e.name.contains(':'));
            assert!(ENCODINGS[i + 1..].iter().all(|o| o.name != e.name));
        }
    }
}
