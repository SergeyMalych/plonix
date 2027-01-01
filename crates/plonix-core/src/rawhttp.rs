//! HTTP/1.1 written and read by hand, for sends whose timing or framing
//! matters: requests that leave together, and requests whose length headers
//! disagree on purpose. Ordinary sends go through [`crate::upstream`].

use crate::model::Headers;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

/// The bytes of one request, headers exactly as given (a `Host` header is
/// added when missing, and a `Content-Length` when the body needs one and no
/// length header is set).
pub fn request_bytes(method: &str, target: &str, authority: &str, headers: &Headers, body: &[u8]) -> Vec<u8> {
    let mut out = format!("{method} {target} HTTP/1.1\r\n").into_bytes();
    let has = |n: &str| headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(n));
    if !has("host") {
        out.extend_from_slice(format!("Host: {authority}\r\n").as_bytes());
    }
    for (k, v) in headers {
        out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
    }
    if !has("content-length") && !has("transfer-encoding") && (!body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH")) {
        out.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    out
}

/// One response as read off the wire.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
    /// The body was longer than the limit and was cut.
    pub truncated: bool,
}

#[derive(Debug, PartialEq)]
pub enum ReadError {
    /// Nothing complete came back in time.
    Timeout,
    /// The server closed the connection before a whole response head.
    Closed,
    /// What came back is not HTTP/1.x.
    Bad(String),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Timeout => write!(f, "no answer in time"),
            ReadError::Closed => write!(f, "the server closed the connection without answering"),
            ReadError::Bad(e) => write!(f, "{e}"),
        }
    }
}

const MAX_HEAD: usize = 64 * 1024;

/// Reads one response, its body by `Content-Length`, chunks or to the close,
/// all within `timeout`. Keeps at most `limit` body bytes.
pub async fn read_response<R: AsyncRead + Unpin>(r: &mut R, method: &str, limit: usize, timeout: Duration) -> Result<Response, ReadError> {
    match tokio::time::timeout(timeout, read_inner(r, method, limit)).await {
        Ok(v) => v,
        Err(_) => Err(ReadError::Timeout),
    }
}

async fn read_inner<R: AsyncRead + Unpin>(r: &mut R, method: &str, limit: usize) -> Result<Response, ReadError> {
    let mut buf: Vec<u8> = Vec::with_capacity(8192);
    let mut chunk = [0u8; 8192];
    // 1xx answers come before the real one.
    let (head, mut rest) = loop {
        let end = loop {
            if let Some(i) = find(&buf, b"\r\n\r\n") {
                break i;
            }
            if buf.len() > MAX_HEAD {
                return Err(ReadError::Bad("the response head is too long".into()));
            }
            let n = r.read(&mut chunk).await.map_err(|e| ReadError::Bad(e.to_string()))?;
            if n == 0 {
                return Err(ReadError::Closed);
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let head = String::from_utf8_lossy(&buf[..end]).into_owned();
        let rest = buf[end + 4..].to_vec();
        let status = parse_status(&head)?;
        if (100..200).contains(&status) && status != 101 {
            buf = rest;
            continue;
        }
        break (head, rest);
    };
    let status = parse_status(&head)?;
    let headers: Headers = head.lines().skip(1).filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
    let get = |n: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.as_str());
    let mut resp = Response { status, headers: headers.clone(), ..Default::default() };
    if method.eq_ignore_ascii_case("HEAD") || status == 204 || status == 304 {
        return Ok(resp);
    }
    let mut body: Vec<u8> = vec![];
    if get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        loop {
            let line_end = loop {
                if let Some(i) = find(&rest, b"\r\n") {
                    break i;
                }
                let n = r.read(&mut chunk).await.map_err(|e| ReadError::Bad(e.to_string()))?;
                if n == 0 {
                    resp.body = body;
                    return Ok(resp);
                }
                rest.extend_from_slice(&chunk[..n]);
            };
            let size_text = String::from_utf8_lossy(&rest[..line_end]).to_string();
            let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16).map_err(|_| ReadError::Bad("a chunk size is not hex".into()))?;
            rest.drain(..line_end + 2);
            if size == 0 {
                break;
            }
            while rest.len() < size + 2 {
                let n = r.read(&mut chunk).await.map_err(|e| ReadError::Bad(e.to_string()))?;
                if n == 0 {
                    break;
                }
                rest.extend_from_slice(&chunk[..n]);
            }
            let take = size.min(rest.len());
            body.extend_from_slice(&rest[..take]);
            rest.drain(..(take + 2).min(rest.len()));
        }
    } else if let Some(len) = get("content-length").and_then(|v| v.parse::<usize>().ok()) {
        body = rest;
        while body.len() < len {
            let n = r.read(&mut chunk).await.map_err(|e| ReadError::Bad(e.to_string()))?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        body.truncate(len);
    } else {
        body = rest;
        loop {
            let n = r.read(&mut chunk).await.map_err(|e| ReadError::Bad(e.to_string()))?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
            if body.len() > limit {
                break;
            }
        }
    }
    if body.len() > limit {
        body.truncate(limit);
        resp.truncated = true;
    }
    resp.body = body;
    Ok(resp)
}

fn parse_status(head: &str) -> Result<u16, ReadError> {
    let line = head.lines().next().unwrap_or("");
    if !line.starts_with("HTTP/1.") {
        return Err(ReadError::Bad(format!("not an HTTP/1 response: {}", crate::detect::clean(line, 60))));
    }
    line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| ReadError::Bad("no status code".into()))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn requests_are_written_as_given() {
        let b = request_bytes("POST", "/a?b=1", "shop.test", &vec![("X-A".into(), "1".into())], b"hi");
        assert_eq!(String::from_utf8(b).unwrap(), "POST /a?b=1 HTTP/1.1\r\nHost: shop.test\r\nX-A: 1\r\nContent-Length: 2\r\n\r\nhi");
        let te = request_bytes("POST", "/", "h", &vec![("Host".into(), "h".into()), ("Content-Length".into(), "4".into()), ("Transfer-Encoding".into(), "chunked".into())], b"1\r\nA\r\nX");
        let t = String::from_utf8(te).unwrap();
        assert!(t.starts_with("POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nA\r\nX"), "{t}");
        assert!(!String::from_utf8(request_bytes("GET", "/", "h", &vec![], b"")).unwrap().contains("Content-Length"));
    }

    async fn read(wire: &[u8], method: &str) -> Result<Response, ReadError> {
        let (mut a, mut b) = tokio::io::duplex(1 << 16);
        a.write_all(wire).await.unwrap();
        drop(a);
        read_response(&mut b, method, 1 << 20, Duration::from_secs(2)).await
    }

    #[tokio::test]
    async fn responses_are_read_by_length_chunks_or_close() {
        let r = read(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nX: y\r\n\r\nhelloEXTRA", "GET").await.unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, &b"hello"[..]));
        let r = read(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\n", "POST").await.unwrap();
        assert_eq!((r.status, r.body.as_slice()), (201, &b"abcde"[..]));
        let r = read(b"HTTP/1.0 404 Not Found\r\n\r\nto the close", "GET").await.unwrap();
        assert_eq!(r.body, b"to the close");
        let r = read(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n", "HEAD").await.unwrap();
        assert!(r.body.is_empty());
        assert_eq!(read(b"", "GET").await.unwrap_err(), ReadError::Closed);
        assert!(matches!(read(b"SSH-2.0\r\n\r\n", "GET").await.unwrap_err(), ReadError::Bad(_)));
    }

    #[tokio::test]
    async fn a_silent_server_times_out() {
        let (_a, mut b) = tokio::io::duplex(64);
        let e = read_response(&mut b, "GET", 100, Duration::from_millis(50)).await.unwrap_err();
        assert_eq!(e, ReadError::Timeout);
    }
}
