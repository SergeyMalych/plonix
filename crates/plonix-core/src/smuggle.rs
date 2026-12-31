//! Request smuggling, found by timing: requests whose two length headers
//! disagree on purpose, sent so that a server pair that reads them
//! differently is left waiting for bytes that never come. Nothing is
//! smuggled: each probe is built so the worst it can do is time out.

use crate::model::Headers;
use serde::{Deserialize, Serialize};

/// The tool that turns the check on.
pub const FEATURE: &str = "smuggling";

/// How long a probe may wait before it counts as left waiting, at least.
pub const MIN_WAIT_MS: u64 = 5_000;
/// ... and at most.
pub const MAX_WAIT_MS: u64 = 15_000;

/// Which disagreement a probe looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// The front end reads Content-Length, the back end reads chunks.
    #[serde(rename = "CL.TE")]
    ClTe,
    /// The front end reads chunks, the back end reads Content-Length.
    #[serde(rename = "TE.CL")]
    TeCl,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::ClTe => "CL.TE",
            Kind::TeCl => "TE.CL",
        }
    }
}

/// Ways of writing the Transfer-Encoding header: servers that disagree on
/// one of these read the same request differently.
pub const VARIANTS: &[(&str, &str, &str)] = &[
    ("plain", "Transfer-Encoding", "chunked"),
    ("tab", "Transfer-Encoding", "\tchunked"),
    ("space before colon", "Transfer-Encoding ", "chunked"),
    ("doubled", "Transfer-Encoding", "chunked\r\nTransfer-Encoding: identity"),
];

/// The headers and body of one probe, built on the captured request's own
/// headers (their length and connection headers taken out).
///
/// CL.TE: Content-Length covers only the start of a chunk, so a back end
/// that reads chunks waits for the rest. TE.CL: the chunked body ends at
/// once, but Content-Length asks for one byte more, so a back end that
/// reads the length waits for it. A server that reads both the same way
/// answers at once, or refuses the request.
pub fn probe(kind: Kind, variant: usize, headers: &Headers) -> (Headers, Vec<u8>) {
    let mut h: Headers = headers
        .iter()
        .filter(|(k, _)| {
            let k = k.trim();
            !["content-length", "transfer-encoding", "connection", "keep-alive", "expect"].iter().any(|n| k.eq_ignore_ascii_case(n))
        })
        .cloned()
        .collect();
    if !h.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
        h.push(("Content-Type".into(), "application/x-www-form-urlencoded".into()));
    }
    let (_, name, value) = VARIANTS[variant.min(VARIANTS.len() - 1)];
    let body: &[u8] = match kind {
        Kind::ClTe => b"1\r\nA\r\nX",
        Kind::TeCl => b"0\r\n\r\nX",
    };
    let cl = match kind {
        Kind::ClTe => 4,
        Kind::TeCl => 6,
    };
    h.push(("Content-Length".into(), cl.to_string()));
    h.push((name.into(), value.into()));
    (h, body.to_vec())
}

/// How long to wait for a probe, from how long the plain request took.
pub fn wait_ms(baseline_ms: u64) -> u64 {
    (MIN_WAIT_MS + baseline_ms * 4).min(MAX_WAIT_MS)
}

/// How one request was answered.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Timing {
    pub status: Option<u16>,
    pub ms: u64,
    /// No answer before the wait ran out.
    pub timed_out: bool,
    pub error: Option<String>,
    pub exchange_id: Option<i64>,
}

impl Timing {
    /// Whether this looks like a server left waiting: no answer in time, or
    /// a gateway that gave up (504) or a server that stopped waiting (408),
    /// when the plain request was answered.
    pub fn left_waiting(&self, baseline: &Timing) -> bool {
        if baseline.timed_out || matches!(baseline.status, Some(408 | 504)) {
            return false;
        }
        self.timed_out || matches!(self.status, Some(408 | 504))
    }
}

/// One probe and what came back.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Probe {
    pub kind: Kind,
    pub variant: String,
    pub first: Timing,
    /// The same probe again, sent only when the first was left waiting.
    pub again: Option<Timing>,
    /// Both were left waiting.
    pub flagged: bool,
}

/// The whole check for one request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub exchange_id: i64,
    pub url: String,
    pub ran_at: i64,
    pub wait_ms: u64,
    pub baseline: Timing,
    pub probes: Vec<Probe>,
    pub requests: usize,
}

impl Report {
    /// The disagreements found, as "CL.TE" or "TE.CL", each once.
    pub fn found(&self) -> Vec<&'static str> {
        let mut out = vec![];
        for p in self.probes.iter().filter(|p| p.flagged) {
            if !out.contains(&p.kind.label()) {
                out.push(p.kind.label());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_carry_disagreeing_lengths_and_drop_the_originals() {
        let h: Headers = vec![("Cookie".into(), "a=1".into()), ("Content-Length".into(), "99".into()), ("Connection".into(), "keep-alive".into())];
        let (ph, body) = probe(Kind::ClTe, 0, &h);
        assert_eq!(body, b"1\r\nA\r\nX");
        assert!(ph.contains(&("Content-Length".into(), "4".into())));
        assert!(ph.contains(&("Transfer-Encoding".into(), "chunked".into())));
        assert!(ph.contains(&("Cookie".into(), "a=1".into())));
        assert_eq!(ph.iter().filter(|(k, _)| k.eq_ignore_ascii_case("content-length")).count(), 1);
        assert!(!ph.iter().any(|(k, _)| k.eq_ignore_ascii_case("connection")));

        let (ph, body) = probe(Kind::TeCl, 2, &h);
        assert_eq!(body, b"0\r\n\r\nX");
        assert!(ph.contains(&("Content-Length".into(), "6".into())));
        assert!(ph.contains(&("Transfer-Encoding ".into(), "chunked".into())));
        // Content-Length covers less than the body for CL.TE, more for TE.CL.
        assert!(4 < b"1\r\nA\r\nX".len() && 6 > b"0\r\n\r\n".len());
    }

    #[test]
    fn waiting_counts_only_when_the_plain_request_was_answered() {
        let ok = Timing { status: Some(200), ms: 80, ..Default::default() };
        let slow = Timing { timed_out: true, ms: 9000, ..Default::default() };
        let gw = Timing { status: Some(504), ms: 9000, ..Default::default() };
        let refused = Timing { status: Some(400), ms: 50, ..Default::default() };
        assert!(slow.left_waiting(&ok));
        assert!(gw.left_waiting(&ok));
        assert!(!refused.left_waiting(&ok));
        assert!(!slow.left_waiting(&slow), "a host that never answers says nothing");
        assert_eq!(wait_ms(100), 5_400);
        assert_eq!(wait_ms(10_000), MAX_WAIT_MS);
    }
}
