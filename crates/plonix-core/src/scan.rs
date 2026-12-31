//! Scanning: detectors decide relevance, tactics do the checks.
//!
//! The design is in `docs/scanning.md`. Two things are kept deliberately
//! apart (see also `detect.rs` for technology fingerprinting, which this
//! builds on):
//!
//! * A **detector** is passive. It reads only data Plonix already has —
//!   detected technologies and captured exchanges — and, when a class of
//!   checks is relevant, emits a **signal** (`jwt-present`, `php`, …) backed
//!   by evidence. A detector never sends a request, so detectors are
//!   declarative and ship in packs, matched with the exact same grammar and
//!   limits as detection rules (`detect::ConditionSet`).
//! * A **tactic** is an active check. It is **gated** by one or more signals
//!   (`requires`) and is selected only when every gating signal is active for
//!   a target. That is what makes scanning smart: a JWT tactic requires
//!   `jwt-present`, so it is never selected for an app with no JWT; a
//!   PHP-oriented tactic requires `php`, so it is skipped on a Node.js site.
//!
//! This module is the data model and the *selection* logic — pure functions
//! over already-captured data. Actually sending a tactic's requests is the
//! scan runner's job, and every such request goes through the engine's single
//! scope choke point (`engine::send`), so a scan can only ever reach a host
//! the user has accepted into scope.

use std::collections::BTreeSet;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::detect::{self, ConditionDef, ConditionSet, Detection, MatchMode, check_id, check_text, clean};
use crate::model::Exchange;

pub const FORMAT_VERSION: u32 = 1;
pub const MAX_PACK_BYTES: usize = 1024 * 1024;
pub const MAX_DETECTORS: usize = 500;
pub const MAX_TACTICS: usize = 500;
pub const MAX_REQUIRES: usize = 8;
pub const MAX_TECH: usize = 16;
pub const MAX_PAYLOADS: usize = 64;
pub const MAX_PAYLOAD_LEN: usize = 512;
/// A fixed-path probe's request body (e.g. a GraphQL introspection query) is
/// bounded so a pack can never ship a large payload.
pub const MAX_BODY_LEN: usize = 4096;
const MAX_PATTERN: usize = 1000;
const REGEX_SIZE_LIMIT: usize = 256 * 1024;

/// Most test proposals a single tactic may contribute to one plan, so a broad
/// tactic over many endpoints cannot flood the review list.
pub const MAX_PROPOSALS_PER_TACTIC: usize = 25;
/// Overall ceiling on proposals in one plan, so the review list stays readable.
pub const MAX_PLAN_PROPOSALS: usize = 300;
/// How many of an endpoint's query parameters a parameter check varies.
pub const MAX_PARAMS_PER_TARGET: usize = 6;

const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// Scan packs shipped with Plonix, so detectors and a few benign checks work
/// before anything is installed. Kept to relevance logic and clearly
/// non-destructive checks.
pub const BUILTIN: &[(&str, &str)] = &[
    ("baseline", include_str!("../../../store/scanpacks/baseline.json")),
    ("probes", include_str!("../../../store/scanpacks/probes.json")),
    ("graphql", include_str!("../../../store/scanpacks/graphql.json")),
];

/// The Market feature that adds [`MORE_CHECKS`] to the catalog.
pub const MORE_CHECKS_FEATURE: &str = "more-checks";

/// Extra active checks, in the catalog only while the More checks tool is
/// on: inputs that get evaluated, read files, split headers, or steer
/// links and redirects.
pub const MORE_CHECKS: (&str, &str) = ("more-checks", include_str!("../../../store/scanpacks/more-checks.json"));

/// How serious a finding from a tactic is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Low,
    Medium,
    High,
    Critical,
}

/// How much a tactic touches the target. The runner treats `Intrusive` as
/// off by default; the user turns it on per scan, deliberately.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Intrusiveness {
    /// No new requests: judges only traffic already captured.
    Passive,
    /// Well-formed, read-only requests a browser could make.
    Safe,
    /// Crafted but non-destructive requests.
    Active,
    /// Potentially heavier or state-touching. Off by default.
    Intrusive,
}

impl Intrusiveness {
    /// Whether this level is recommended on by default in a suggested profile.
    pub fn default_on(self) -> bool {
        !matches!(self, Intrusiveness::Intrusive)
    }
}

/// How deep a scan reaches when the caller does not hand-pick tactics. A
/// one-tap preset over the intrusiveness tiers: `Quick` keeps the low-volume,
/// high-signal reads (passive judgements and safe fixed-path probes) and holds
/// back the active, per-endpoint probes that drive most of the request count;
/// `Thorough` runs every non-intrusive tactic. Intrusive tactics stay a
/// separate opt-in (`include_intrusive`) on top of either depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ScanDepth {
    /// Passive + safe checks only — dozens of requests, not hundreds.
    Quick,
    /// Every applicable non-intrusive check (passive, safe, active).
    #[default]
    Thorough,
}

impl ScanDepth {
    /// Whether a tactic of this intrusiveness is part of this depth's default
    /// set. Intrusive is never included here; it is gated separately.
    pub fn includes(self, i: Intrusiveness) -> bool {
        match self {
            ScanDepth::Quick => matches!(i, Intrusiveness::Passive | Intrusiveness::Safe),
            ScanDepth::Thorough => true,
        }
    }
}

/// A detector as written in a pack. It activates when any listed technology
/// is detected on the target, or when its traffic conditions match. At least
/// one of `tech`/`conditions` must be set.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetectorDef {
    /// Stable id, e.g. `jwt`.
    pub id: String,
    /// The signal this detector emits when active, e.g. `jwt-present`.
    pub signal: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Detected technology ids that activate this detector (`detect.rs` ids).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tech: Vec<String>,
    /// Traffic conditions, using the detection-rule grammar.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<ConditionDef>,
    /// `any` (default) or `all`, for the conditions.
    #[serde(default, rename = "match")]
    pub mode: MatchMode,
}

/// Where a tactic places its payload, relative to a discovered target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectLocation {
    /// Send the target as-is (a path probe).
    #[default]
    None,
    /// Into a query-string parameter.
    Query,
    /// As a request header value.
    Header,
    /// Appended to the request path.
    PathSuffix,
    /// Into each query parameter the endpoint already takes, one at a time,
    /// keeping the others as captured. Built-in packs only.
    Param,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InjectDef {
    #[serde(default)]
    pub location: InjectLocation,
    /// Parameter or header name, when the location needs one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// What in a response indicates the finding. At least one of the three must
/// be set.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectDef {
    /// Any of these response status codes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<u16>,
    /// A regex that must match somewhere in the decoded response body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// The response body contains the payload that was sent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reflects_payload: bool,
    /// A regex that must match one response header line, `name: value`
    /// (name in lower case). Built-in packs only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
}

/// A tactic's bounded request plan plus how to judge the response.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckDef {
    #[serde(default = "get_method")]
    pub method: String,
    /// A fixed path to probe on the target host, e.g. `/.well-known/security.txt`.
    /// Mutually exclusive with `inject`: a tactic either probes a fixed path
    /// once per host, or mutates discovered endpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub inject: InjectDef,
    /// A small, fixed set of payload tokens from the pack.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub payloads: Vec<String>,
    /// A fixed request body for a path probe, e.g. a GraphQL introspection
    /// query. Only valid alongside `path` (a fixed probe), never with `inject`.
    /// Sent as `application/json` with the method the check declares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// The body's type when it is not JSON, e.g. a form post. Built-in
    /// packs only: older apps refuse a pack that names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub expect: ExpectDef,
}

fn get_method() -> String {
    "GET".into()
}

/// A tactic as written in a pack.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TacticDef {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Signal ids that gate this tactic. Every one must be active for a
    /// target before the tactic is selected.
    pub requires: Vec<String>,
    pub severity: Severity,
    /// Required: the author must declare how intrusive the check is.
    pub intrusiveness: Intrusiveness,
    /// Variant label, so one logical check can carry several request shapes
    /// that update independently.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub variant: String,
    pub check: CheckDef,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub remediation: String,
    /// OWASP categories this check maps to, e.g. `A05`, `API8`. Drives the
    /// coverage map and lets the Scans UI group proposals by category.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owasp: Vec<String>,
    /// Web Security Testing Guide ids, e.g. `WSTG-CONF-04`, for finer-grained
    /// coverage accounting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wstg: Vec<String>,
}

/// The pack document: `plonix_scanpack: 1`, alongside detection rule packs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanPackDoc {
    pub plonix_scanpack: u32,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub license: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub homepage: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detectors: Vec<DetectorDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tactics: Vec<TacticDef>,
}

/// A compiled, validated detector.
#[derive(Debug, Clone)]
pub struct Detector {
    pub def: DetectorDef,
    pub pack: String,
    conditions: Option<ConditionSet>,
}

/// A compiled, validated tactic.
#[derive(Debug, Clone)]
pub struct Tactic {
    pub def: TacticDef,
    pub pack: String,
    body_re: Option<Regex>,
    header_re: Option<Regex>,
}

impl Tactic {
    /// Compiled body regex from `expect.body`, for the runner.
    pub fn body_regex(&self) -> Option<&Regex> {
        self.body_re.as_ref()
    }
}

/// A signal that is active for a target, with the evidence behind it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActiveSignal {
    pub signal: String,
    pub detector: String,
    pub evidence: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exchange_id: Option<i64>,
}

/// A tactic selected to run against a target.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SelectedTactic {
    pub id: String,
    pub title: String,
    pub severity: Severity,
    pub intrusiveness: Intrusiveness,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub variant: String,
    pub pack: String,
    /// The gating signals (all active) that selected this tactic.
    pub requires: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owasp: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wstg: Vec<String>,
}

/// A fingerprint-driven suggestion for scanning one target.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanSuggestion {
    /// Signals the detectors found active, with evidence.
    pub signals: Vec<ActiveSignal>,
    /// Applicable, non-intrusive tactics: recommended on by default.
    pub recommended: Vec<SelectedTactic>,
    /// Applicable but intrusive tactics: off by default, shown for opt-in.
    pub optional: Vec<SelectedTactic>,
    /// How many tactics were skipped because their signals were not active.
    pub skipped: usize,
}

/// Where a proposed check would act, derived from captured traffic. A plan is
/// built without sending anything, so an insertion point only ever names an
/// endpoint Plonix has already seen (or a fixed path a tactic probes).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InsertionPoint {
    pub method: String,
    pub path: String,
    /// The parameter the check would vary, when it injects into one; empty for
    /// a fixed-path probe or a whole-request check.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub param: String,
    /// Where the input goes, mirroring the tactic's inject location.
    pub location: InjectLocation,
}

/// One concrete, self-describing test the analysis proposes. Produced purely
/// from already-captured data — nothing is sent to build it — so the user can
/// review every item, with its reason and evidence, and pick what runs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TestProposal {
    /// Stable id within a plan (tactic + insertion point), so a `ScanRequest`
    /// and the UI can refer to exactly this item.
    pub id: String,
    /// The tactic that executes if this proposal is approved.
    pub tactic: String,
    pub title: String,
    pub severity: Severity,
    pub intrusiveness: Intrusiveness,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub variant: String,
    pub pack: String,
    /// OWASP categories this check targets, e.g. `A05`, `API8`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owasp: Vec<String>,
    /// WSTG ids, finer-grained coverage.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wstg: Vec<String>,
    /// Where the check would act.
    pub insertion: InsertionPoint,
    /// Plain-English reason this was proposed, from the evidence.
    pub rationale: String,
    /// The gating signals (all active) behind it.
    pub requires: Vec<String>,
    /// Exchange ids this proposal was derived from, so the user can inspect.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<i64>,
    /// Recommended on by default (non-intrusive). Intrusive proposals are off.
    pub recommended: bool,
}

/// A group of proposals that share an OWASP category, for the review list.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProposalGroup {
    /// OWASP category id (`A01`…`A10`, `API1`…`API10`), or `other` when a
    /// check carries no tag yet.
    pub category: String,
    pub proposals: Vec<TestProposal>,
}

/// The analysis step's output for one target: the active signals, the proposed
/// tests grouped by OWASP category, and coverage counts. This is produced
/// without sending a single request; the user reviews it before anything runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanPlan {
    pub host: String,
    pub signals: Vec<ActiveSignal>,
    /// Proposals grouped by OWASP category, recommended first within a group.
    pub groups: Vec<ProposalGroup>,
    /// How many proposals are recommended on by default.
    pub recommended: usize,
    /// Total proposals across all groups.
    pub total: usize,
    /// Tactics whose gating signals were not active, so nothing was proposed.
    pub skipped: usize,
    /// Set when the per-plan proposal ceiling was reached and some endpoints
    /// were not expanded into proposals.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// A discovered endpoint the planner reasons over: a method, a path, the
/// parameters seen on it, and one sample exchange id for evidence.
#[derive(Debug, Clone)]
pub struct PlanEndpoint {
    pub method: String,
    pub path: String,
    pub params: Vec<String>,
    pub sample_id: i64,
}

/// Canonical sort rank for an OWASP category id, so groups read in a familiar
/// order (web Top 10, then API Top 10, then anything untagged).
fn owasp_rank(cat: &str) -> (u8, u32) {
    if let Some(n) = cat.strip_prefix("API") {
        (1, n.parse().unwrap_or(99))
    } else if let Some(n) = cat.strip_prefix('A') {
        (0, n.parse().unwrap_or(99))
    } else {
        (2, 0)
    }
}

/// Sort rank for a severity, high to low within a group.
fn sev_rank(s: Severity) -> u8 {
    match s {
        Severity::Info => 0,
        Severity::Low => 1,
        Severity::Medium => 2,
        Severity::High => 3,
        Severity::Critical => 4,
    }
}

/// What a user asks for when starting an active scan. The host must already
/// be accepted into scope; the runner refuses otherwise.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScanRequest {
    pub host: String,
    /// Explicit tactic ids to run. Empty means every applicable tactic the
    /// profile would recommend (non-intrusive, plus intrusive only when
    /// `include_intrusive` is set).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tactics: Vec<String>,
    /// Allow intrusive tactics. Off by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_intrusive: bool,
    /// How deep the default tactic set reaches when `tactics` is empty. An
    /// explicit `tactics` list is honored as-is and ignores this. Defaults to
    /// `Thorough`, so a request that omits the field behaves as before.
    #[serde(default)]
    pub depth: ScanDepth,
    /// A ceiling on how many requests the scan may send.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_requests: Option<usize>,
    /// When non-empty, the scan is focused on just these endpoints: injecting
    /// tactics are aimed only at the matching discovered endpoints rather than
    /// every endpoint on the host. This only ever narrows a scan, never widens
    /// it — scope is still enforced on every send. Paths are matched after the
    /// same folding the store applies to discovered endpoints, so a selector
    /// like `/orders/123` lines up with the folded `/orders/{id}`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<EndpointSel>,
    /// Send every request as this saved user (its cookies and headers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_user: Option<String>,
}

/// An endpoint a focused scan is aimed at: a method and a path. Used only to
/// narrow which discovered endpoints injecting tactics act on.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EndpointSel {
    pub method: String,
    pub path: String,
}

/// A finding a scan recorded.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanFindingRef {
    pub id: i64,
    pub title: String,
    pub severity: Severity,
}

/// One request a scan sent, kept so the scan report can show exactly what the
/// scan did. Each one is a real exchange in Traffic: `id` opens it in the Lens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanSent {
    /// The exchange id in Traffic (opens in the Lens).
    pub id: i64,
    /// The tactic that sent it.
    pub tactic: String,
    pub method: String,
    pub path: String,
    /// The response status, or None when the request did not get one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// The transport error, when the request never got a response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The outcome of an active scan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanReport {
    pub host: String,
    pub signals: Vec<ActiveSignal>,
    /// Ids of the tactics that actually ran.
    pub tactics_run: Vec<String>,
    /// How many requests the scan sent (all through the scope choke point).
    pub requests_sent: usize,
    /// Every request the scan sent, in order, so the user can see exactly what
    /// the scan did and open each one in the Lens.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requests: Vec<ScanSent>,
    pub findings: Vec<ScanFindingRef>,
    /// Human-readable notes (e.g. a budget was reached).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// The default ceiling on requests a single scan may send, so a scan is always
/// bounded even if a pack is broad.
pub const DEFAULT_REQUEST_BUDGET: usize = 500;

/// The compiled set of detectors and tactics from all loaded scan packs.
#[derive(Debug, Default, Clone)]
pub struct Catalog {
    pub detectors: Vec<Detector>,
    pub tactics: Vec<Tactic>,
}

/// A serializable summary of a detector, for the catalog view.
#[derive(Debug, Clone, Serialize)]
pub struct DetectorInfo {
    pub id: String,
    pub signal: String,
    pub description: String,
    pub pack: String,
}

/// A serializable summary of a tactic, for the catalog view.
#[derive(Debug, Clone, Serialize)]
pub struct TacticInfo {
    pub id: String,
    pub title: String,
    pub description: String,
    pub requires: Vec<String>,
    pub severity: Severity,
    pub intrusiveness: Intrusiveness,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub variant: String,
    pub pack: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owasp: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wstg: Vec<String>,
}

/// The whole catalog, described for a client (the Scans UI, an advising agent).
#[derive(Debug, Clone, Serialize)]
pub struct CatalogView {
    pub detectors: Vec<DetectorInfo>,
    pub tactics: Vec<TacticInfo>,
}

impl Catalog {
    /// A serializable description of every detector and tactic.
    pub fn describe(&self) -> CatalogView {
        CatalogView {
            detectors: self
                .detectors
                .iter()
                .map(|d| DetectorInfo { id: d.def.id.clone(), signal: d.def.signal.clone(), description: d.def.description.clone(), pack: d.pack.clone() })
                .collect(),
            tactics: self
                .tactics
                .iter()
                .map(|t| TacticInfo {
                    id: t.def.id.clone(),
                    title: t.def.title.clone(),
                    description: t.def.description.clone(),
                    requires: t.def.requires.clone(),
                    severity: t.def.severity,
                    intrusiveness: t.def.intrusiveness,
                    variant: t.def.variant.clone(),
                    pack: t.pack.clone(),
                    owasp: t.def.owasp.clone(),
                    wstg: t.def.wstg.clone(),
                })
                .collect(),
        }
    }

    /// Signals active for a target, from its detected technologies and
    /// captured exchanges. Pure: reads only what it is given.
    pub fn signals(&self, tech: &[Detection], exchanges: &[Exchange]) -> Vec<ActiveSignal> {
        let tech_ids: BTreeSet<&str> = tech.iter().map(|d| d.id.as_str()).collect();
        let mut out: Vec<ActiveSignal> = Vec::new();
        for d in &self.detectors {
            if out.iter().any(|s| s.signal == d.def.signal) {
                continue; // a signal, once active, needs no second detector
            }
            if let Some(sig) = d.evaluate(&tech_ids, exchanges) {
                out.push(sig);
            }
        }
        out
    }

    /// Tactics whose required signals are all in `active`.
    pub fn select(&self, active: &BTreeSet<String>) -> Vec<SelectedTactic> {
        self.tactics
            .iter()
            .filter(|t| t.def.requires.iter().all(|r| active.contains(r)))
            .map(|t| SelectedTactic {
                id: t.def.id.clone(),
                title: t.def.title.clone(),
                severity: t.def.severity,
                intrusiveness: t.def.intrusiveness,
                variant: t.def.variant.clone(),
                pack: t.pack.clone(),
                requires: t.def.requires.clone(),
                owasp: t.def.owasp.clone(),
                wstg: t.def.wstg.clone(),
            })
            .collect()
    }

    /// The full suggestion for a target: active signals, the tactics they
    /// gate split into recommended (non-intrusive) and optional (intrusive),
    /// and how many tactics did not apply.
    pub fn suggest(&self, tech: &[Detection], exchanges: &[Exchange]) -> ScanSuggestion {
        let signals = self.signals(tech, exchanges);
        let active: BTreeSet<String> = signals.iter().map(|s| s.signal.clone()).collect();
        let selected = self.select(&active);
        let selected_ids: BTreeSet<&str> = selected.iter().map(|s| s.id.as_str()).collect();
        let skipped = self.tactics.iter().filter(|t| !selected_ids.contains(t.def.id.as_str())).count();
        let (recommended, optional): (Vec<_>, Vec<_>) = selected.into_iter().partition(|t| t.intrusiveness.default_on());
        ScanSuggestion { signals, recommended, optional, skipped }
    }

    /// The analysis step: turn the gated tactics for a target into concrete,
    /// justified `TestProposal`s over its discovered insertion points, grouped
    /// by OWASP category. Pure — reads only captured data and sends nothing,
    /// so the user can review every proposed test before any of it runs.
    pub fn plan(&self, host: &str, tech: &[Detection], exchanges: &[Exchange], endpoints: &[PlanEndpoint]) -> ScanPlan {
        let signals = self.signals(tech, exchanges);
        let active: BTreeSet<String> = signals.iter().map(|s| s.signal.clone()).collect();
        let selected = self.select(&active);
        let selected_ids: BTreeSet<&str> = selected.iter().map(|s| s.id.as_str()).collect();
        let skipped = self.tactics.iter().filter(|t| !selected_ids.contains(t.def.id.as_str())).count();

        // Evidence for a fixed-path probe: the exchanges that lit its gating
        // signals, so the user sees why the tactic applies to this target.
        let signal_evidence = |requires: &[String]| -> Vec<i64> {
            signals.iter().filter(|s| requires.iter().any(|r| r == &s.signal)).filter_map(|s| s.exchange_id).collect()
        };

        let mut proposals: Vec<TestProposal> = Vec::new();
        let mut truncated = false;
        for t in &self.tactics {
            if !selected_ids.contains(t.def.id.as_str()) {
                continue;
            }
            let recommended = t.def.intrusiveness.default_on();
            let mut n = 0usize;
            let mut mk = |insertion: InsertionPoint, rationale: String, evidence: Vec<i64>| {
                let p = TestProposal {
                    id: format!("{}#{n}", t.def.id),
                    tactic: t.def.id.clone(),
                    title: t.def.title.clone(),
                    severity: t.def.severity,
                    intrusiveness: t.def.intrusiveness,
                    variant: t.def.variant.clone(),
                    pack: t.pack.clone(),
                    owasp: t.def.owasp.clone(),
                    wstg: t.def.wstg.clone(),
                    insertion,
                    rationale,
                    requires: t.def.requires.clone(),
                    evidence,
                    recommended,
                };
                n += 1;
                p
            };

            let before = proposals.len();
            if let Some(path) = &t.def.check.path {
                let insertion = InsertionPoint { method: t.def.check.method.to_ascii_uppercase(), path: path.clone(), param: String::new(), location: InjectLocation::None };
                let why = format!("Probes {path} on {host}; applicable because signal(s) {} are active.", t.def.requires.join(", "));
                let ev = signal_evidence(&t.def.requires);
                proposals.push(mk(insertion, why, ev));
            } else {
                let loc = t.def.check.inject.location;
                for e in endpoints {
                    if proposals.len() - before >= MAX_PROPOSALS_PER_TACTIC {
                        truncated = true;
                        break;
                    }
                    match loc {
                        InjectLocation::Query => {
                            // A query tactic carries its own probe parameter name
                            // (compile_tactic requires one), added to each endpoint.
                            let name = t.def.check.inject.name.clone().unwrap_or_default();
                            let insertion = InsertionPoint { method: e.method.clone(), path: e.path.clone(), param: name.clone(), location: loc };
                            let why = format!("{} {} would carry a `{name}` query parameter to probe.", e.method, e.path);
                            proposals.push(mk(insertion, why, vec![e.sample_id]));
                        }
                        InjectLocation::PathSuffix => {
                            let insertion = InsertionPoint { method: e.method.clone(), path: e.path.clone(), param: String::new(), location: loc };
                            let why = format!("{} {} is a discovered endpoint; {} would append to its path.", e.method, e.path, t.def.title);
                            proposals.push(mk(insertion, why, vec![e.sample_id]));
                        }
                        InjectLocation::Header => {
                            let name = t.def.check.inject.name.clone().unwrap_or_default();
                            let insertion = InsertionPoint { method: e.method.clone(), path: e.path.clone(), param: name.clone(), location: loc };
                            let why = format!("{} {} would be sent with a crafted `{name}` header.", e.method, e.path);
                            proposals.push(mk(insertion, why, vec![e.sample_id]));
                        }
                        InjectLocation::Param => {
                            let names: Vec<&str> = e.params.iter().filter_map(|p| p.strip_prefix("query:")).take(MAX_PARAMS_PER_TARGET).collect();
                            if names.is_empty() {
                                continue;
                            }
                            let insertion = InsertionPoint { method: e.method.clone(), path: e.path.clone(), param: names.join(", "), location: loc };
                            let why = format!("{} {} takes {}; {} would vary each one.", e.method, e.path, names.join(", "), t.def.title);
                            proposals.push(mk(insertion, why, vec![e.sample_id]));
                        }
                        InjectLocation::None => {
                            let insertion = InsertionPoint { method: e.method.clone(), path: e.path.clone(), param: String::new(), location: loc };
                            let why = format!("{} {} is a discovered endpoint {} would re-request.", e.method, e.path, t.def.title);
                            proposals.push(mk(insertion, why, vec![e.sample_id]));
                        }
                    }
                }
            }
            if proposals.len() >= MAX_PLAN_PROPOSALS {
                proposals.truncate(MAX_PLAN_PROPOSALS);
                truncated = true;
                break;
            }
        }

        let recommended = proposals.iter().filter(|p| p.recommended).count();
        let total = proposals.len();

        // Group by first OWASP tag (or "other"); recommended first, then
        // severity high-to-low within a group; groups in canonical order.
        let mut groups: Vec<ProposalGroup> = Vec::new();
        for p in proposals {
            let cat = p.owasp.first().cloned().unwrap_or_else(|| "other".into());
            match groups.iter_mut().find(|g| g.category == cat) {
                Some(g) => g.proposals.push(p),
                None => groups.push(ProposalGroup { category: cat, proposals: vec![p] }),
            }
        }
        for g in &mut groups {
            g.proposals.sort_by(|a, b| b.recommended.cmp(&a.recommended).then_with(|| sev_rank(b.severity).cmp(&sev_rank(a.severity))));
        }
        groups.sort_by(|a, b| owasp_rank(&a.category).cmp(&owasp_rank(&b.category)));

        ScanPlan { host: host.to_string(), signals, groups, recommended, total, skipped, truncated }
    }

    /// Signals that some tactic requires but no detector emits. A diagnostic
    /// for pack authors; not fatal, since a signal may come from another pack.
    pub fn unmet_requirements(&self) -> Vec<String> {
        let emitted: BTreeSet<&str> = self.detectors.iter().map(|d| d.def.signal.as_str()).collect();
        let mut unmet: BTreeSet<String> = BTreeSet::new();
        for t in &self.tactics {
            for r in &t.def.requires {
                if !emitted.contains(r.as_str()) {
                    unmet.insert(r.clone());
                }
            }
        }
        unmet.into_iter().collect()
    }
}

impl Detector {
    /// Whether this detector is active, and the evidence if so.
    fn evaluate(&self, tech_ids: &BTreeSet<&str>, exchanges: &[Exchange]) -> Option<ActiveSignal> {
        for t in &self.def.tech {
            if tech_ids.contains(t.as_str()) {
                return Some(ActiveSignal {
                    signal: self.def.signal.clone(),
                    detector: self.def.id.clone(),
                    evidence: format!("technology {} detected", clean(t, 64)),
                    exchange_id: None,
                });
            }
        }
        if let Some(cs) = &self.conditions {
            if let Some(hits) = cs.evaluate(exchanges) {
                let (id, ev) = hits.into_iter().next().unwrap_or((0, String::new()));
                return Some(ActiveSignal {
                    signal: self.def.signal.clone(),
                    detector: self.def.id.clone(),
                    evidence: ev,
                    exchange_id: (id != 0).then_some(id),
                });
            }
        }
        None
    }
}

/// Validates and compiles a detector. Errors name the offending field.
pub fn compile_detector(def: DetectorDef, pack: &str) -> Result<Detector, String> {
    check_id(&def.id).map_err(|e| format!("id: {e}"))?;
    check_id(&def.signal).map_err(|e| format!("signal: {e}"))?;
    check_text(&def.description, 500, true).map_err(|e| format!("description: {e}"))?;
    if def.tech.is_empty() && def.conditions.is_empty() {
        return Err("a detector needs at least one of `tech` or `conditions`".into());
    }
    if def.tech.len() > MAX_TECH {
        return Err(format!("tech: at most {MAX_TECH} entries"));
    }
    for (i, t) in def.tech.iter().enumerate() {
        check_id(t).map_err(|e| format!("tech[{i}]: {e}"))?;
    }
    let conditions =
        if def.conditions.is_empty() { None } else { Some(ConditionSet::compile(&def.conditions, def.mode)?) };
    Ok(Detector { def, pack: pack.to_string(), conditions })
}

/// Validates and compiles a tactic. Errors name the offending field.
pub fn compile_tactic(def: TacticDef, pack: &str) -> Result<Tactic, String> {
    check_id(&def.id).map_err(|e| format!("id: {e}"))?;
    check_text(&def.title, 120, false).map_err(|e| format!("title: {e}"))?;
    check_text(&def.description, 2000, true).map_err(|e| format!("description: {e}"))?;
    check_text(&def.remediation, 2000, true).map_err(|e| format!("remediation: {e}"))?;
    check_text(&def.variant, 64, true).map_err(|e| format!("variant: {e}"))?;
    if def.requires.is_empty() {
        return Err("requires: a tactic must be gated by at least one signal".into());
    }
    if def.requires.len() > MAX_REQUIRES {
        return Err(format!("requires: at most {MAX_REQUIRES} signals"));
    }
    for (i, r) in def.requires.iter().enumerate() {
        check_id(r).map_err(|e| format!("requires[{i}]: {e}"))?;
    }
    let method = def.check.method.to_ascii_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(format!("check.method: `{}` is not one of {}", clean(&def.check.method, 16), METHODS.join(", ")));
    }
    if def.check.payloads.len() > MAX_PAYLOADS {
        return Err(format!("check.payloads: at most {MAX_PAYLOADS} payloads"));
    }
    for (i, p) in def.check.payloads.iter().enumerate() {
        if p.len() > MAX_PAYLOAD_LEN {
            return Err(format!("check.payloads[{i}]: longer than {MAX_PAYLOAD_LEN} bytes"));
        }
    }
    let injecting = !matches!(def.check.inject.location, InjectLocation::None);
    if let Some(p) = &def.check.path {
        if injecting {
            return Err("check: set either `path` (probe a fixed path) or `inject` (mutate endpoints), not both".into());
        }
        if !p.starts_with('/') || p.len() > 1024 || p.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
            return Err("check.path: an absolute path (starting with `/`), up to 1024 bytes, no whitespace".into());
        }
    }
    if let Some(b) = &def.check.body {
        if def.check.path.is_none() {
            return Err("check.body: only a fixed-path probe (with `path`) may carry a body".into());
        }
        if b.len() > MAX_BODY_LEN {
            return Err(format!("check.body: longer than {MAX_BODY_LEN} bytes"));
        }
    }
    match def.check.inject.location {
        InjectLocation::Query | InjectLocation::Header => {
            let name = def
                .check
                .inject
                .name
                .as_deref()
                .filter(|n| !n.is_empty())
                .ok_or("check.inject.name: required for query and header injection")?;
            if name.len() > 128 || !name.bytes().all(|b| b.is_ascii_graphic() && b != b':' && b != b'=' && b != b';') {
                return Err("check.inject.name: 1-128 printable characters without `:`, `=` or `;`".into());
            }
        }
        InjectLocation::None | InjectLocation::PathSuffix | InjectLocation::Param => {}
    }
    if injecting && def.check.payloads.is_empty() {
        return Err("check.payloads: an injection location needs at least one payload".into());
    }
    let e = &def.check.expect;
    if e.status.is_empty() && e.body.is_none() && !e.reflects_payload && e.header.is_none() {
        return Err("check.expect: set at least one of status, body, header or reflects_payload".into());
    }
    for s in &e.status {
        if !(100..=599).contains(s) {
            return Err(format!("check.expect.status: {s} is not a valid status code"));
        }
    }
    let body_re = e.body.as_deref().map(build_regex).transpose().map_err(|e| format!("check.expect.body: {e}"))?;
    let header_re = e.header.as_deref().map(build_regex).transpose().map_err(|e| format!("check.expect.header: {e}"))?;
    Ok(Tactic { def, pack: pack.to_string(), body_re, header_re })
}

/// Parses and validates one scan-pack document into compiled detectors and
/// tactics. The bytes are untrusted: size-limited, strictly schema-checked
/// (unknown fields are errors), and every regex and payload is bounded.
pub fn parse_pack(bytes: &[u8], source: &str) -> Result<(ScanPackDoc, Vec<Detector>, Vec<Tactic>), String> {
    if bytes.len() > MAX_PACK_BYTES {
        return Err(format!("{source}: scan pack is larger than {} bytes", MAX_PACK_BYTES));
    }
    let doc: ScanPackDoc =
        serde_json::from_slice(bytes).map_err(|e| format!("{source}: invalid scan pack: {}", clean(&e.to_string(), 300)))?;
    if doc.plonix_scanpack != FORMAT_VERSION {
        return Err(format!("{source}: plonix_scanpack: format {} is not supported", doc.plonix_scanpack));
    }
    if doc.detectors.len() > MAX_DETECTORS {
        return Err(format!("{source}: at most {MAX_DETECTORS} detectors per pack"));
    }
    if doc.tactics.len() > MAX_TACTICS {
        return Err(format!("{source}: at most {MAX_TACTICS} tactics per pack"));
    }
    if doc.detectors.is_empty() && doc.tactics.is_empty() {
        return Err(format!("{source}: a scan pack must define at least one detector or tactic"));
    }
    check_text(&doc.description, 300, false).map_err(|e| format!("{source}: description: {e}"))?;
    check_text(&doc.author, 100, false).map_err(|e| format!("{source}: author: {e}"))?;
    let mut detectors = Vec::with_capacity(doc.detectors.len());
    let mut seen = BTreeSet::new();
    for d in &doc.detectors {
        if !seen.insert(d.id.clone()) {
            return Err(format!("{source}: detector id `{}` is listed twice", clean(&d.id, 64)));
        }
        detectors.push(compile_detector(d.clone(), &doc.name).map_err(|e| format!("{source}: detector `{}`: {e}", clean(&d.id, 64)))?);
    }
    let mut tactics = Vec::with_capacity(doc.tactics.len());
    seen.clear();
    for t in &doc.tactics {
        if !seen.insert(t.id.clone()) {
            return Err(format!("{source}: tactic id `{}` is listed twice", clean(&t.id, 64)));
        }
        tactics.push(compile_tactic(t.clone(), &doc.name).map_err(|e| format!("{source}: tactic `{}`: {e}", clean(&t.id, 64)))?);
    }
    Ok((doc, detectors, tactics))
}

/// The catalog built from the packs shipped with Plonix, so detectors work
/// before anything is installed. Panics only on a build bug (a malformed
/// built-in pack), which the tests catch.
pub fn builtin_catalog() -> Catalog {
    catalog_with(false)
}

/// The built-in catalog, with the More checks pack when `more` is set.
pub fn catalog_with(more: bool) -> Catalog {
    let mut cat = Catalog::default();
    for (name, body) in BUILTIN.iter().chain(more.then_some(&MORE_CHECKS)) {
        let (_, mut d, mut t) = parse_pack(body.as_bytes(), name).unwrap_or_else(|e| panic!("built-in scan pack `{name}` is invalid: {e}"));
        cat.detectors.append(&mut d);
        cat.tactics.append(&mut t);
    }
    cat
}

/// A target the runner can aim a tactic at: a discovered endpoint on a host.
#[derive(Debug, Clone)]
pub struct ScanTarget {
    pub method: String,
    pub path: String,
    /// The query a captured request sent here, still encoded, for checks
    /// that vary the parameters the endpoint takes.
    pub query: String,
}

/// One concrete request a tactic wants sent, already resolved against a host
/// and target. The runner hands `url` straight to the engine's `send`, so the
/// engine's scope check still applies — this struct grants no reach of its own.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// The payload this request carries, for the reflection check and evidence.
    pub payload: Option<String>,
    /// A request body, for a fixed-path probe that sends one (e.g. GraphQL
    /// introspection). `None` for every injecting check.
    pub body: Option<String>,
    /// The input this request varies, when a check varies several in turn:
    /// one finding per input is enough.
    pub input: Option<String>,
}

/// A host's catch-all fingerprint, learned by asking for paths that cannot
/// exist. Some hosts answer every unknown path with a friendly 200 page (a
/// single-page app, a custom error page), which makes a fixed-path file check
/// look like it found something when it did not. When a file-exposure probe
/// comes back looking just like this fingerprint, it is that catch-all page,
/// not a real exposure, so the finding is held back.
#[derive(Debug, Clone, PartialEq)]
pub struct Soft404 {
    status: u16,
    /// Representative body length of the catch-all page.
    len: usize,
    /// How far a body length may sit from `len` and still count as a match.
    tol: usize,
}

/// Two distinct paths that should not exist on any host, used to calibrate a
/// catch-all fingerprint. `nonce` keeps them from colliding with real content
/// or a cached response; the two differ in shape so a host that merely echoes
/// the path back produces visibly different bodies (and so is not fingerprinted).
pub fn calibration_paths(nonce: &str) -> [String; 2] {
    [format!("/plonix-calibration-{nonce}"), format!("/plonix-calibration-{nonce}/{nonce}-not-here.txt")]
}

impl Soft404 {
    /// Learns a fingerprint from calibration samples of `(status, body length)`.
    /// Returns `Some` only when the host answers unknown paths with a stable,
    /// success-looking page: a real 4xx/5xx is the correct answer to a missing
    /// path and needs no calibration, and samples that disagree in status or
    /// vary too much in length are not one page, so no fingerprint is formed.
    pub fn learn(samples: &[(Option<u16>, usize)]) -> Option<Soft404> {
        if samples.len() < 2 {
            return None;
        }
        let status = samples[0].0?;
        // Only a success-looking catch-all (2xx/3xx) causes false positives;
        // a proper "not found" needs no suppression.
        if !(200..400).contains(&status) {
            return None;
        }
        if samples.iter().any(|(s, _)| *s != Some(status)) {
            return None;
        }
        let max = samples.iter().map(|(_, l)| *l).max().unwrap_or(0);
        let min = samples.iter().map(|(_, l)| *l).min().unwrap_or(0);
        let spread = max - min;
        // Too variable between unknown paths to be one stable page.
        if spread > max.max(64) / 4 {
            return None;
        }
        let len = (min + max) / 2;
        let tol = (len / 10).max(spread).max(64);
        Some(Soft404 { status, len, tol })
    }

    /// Whether a response looks like the learned catch-all page: same status,
    /// and a body length within the learned tolerance.
    pub fn matches(&self, status: Option<u16>, body_len: usize) -> bool {
        status == Some(self.status) && body_len.abs_diff(self.len) <= self.tol
    }
}

/// A finding a tactic produced, ready to record once a person's scan recorded it.
#[derive(Debug, Clone, PartialEq)]
pub struct FindingDraft {
    pub title: String,
    pub severity: Severity,
    pub description: String,
    pub exchange_id: i64,
}

fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl Tactic {
    /// The concrete requests this tactic makes against one host. For a
    /// fixed-path tactic, `target` is ignored and one request is planned. For
    /// an injecting tactic, one request per payload is planned against the
    /// discovered `target` (none planned if there is no target to mutate).
    /// Every URL still goes through the engine's scope check when sent.
    pub fn plan(&self, scheme: &str, host: &str, target: Option<&ScanTarget>) -> Vec<PlannedRequest> {
        let base = format!("{scheme}://{host}");
        let method = self.def.check.method.to_ascii_uppercase();
        if let Some(path) = &self.def.check.path {
            // A fixed-path probe may carry a body (e.g. a GraphQL introspection
            // query); when it does, it is sent as JSON.
            let (headers, body) = match &self.def.check.body {
                Some(b) => (vec![("content-type".to_string(), self.def.check.content_type.clone().unwrap_or_else(|| "application/json".to_string()))], Some(b.clone())),
                None => (vec![], None),
            };
            return vec![PlannedRequest { method, url: format!("{base}{path}"), headers, payload: None, body, input: None }];
        }
        let Some(t) = target else { return vec![] };
        let path = if t.path.starts_with('/') { t.path.clone() } else { format!("/{}", t.path) };
        match self.def.check.inject.location {
            InjectLocation::None => {
                vec![PlannedRequest { method, url: format!("{base}{path}"), headers: vec![], payload: None, body: None, input: None }]
            }
            InjectLocation::PathSuffix => self
                .def
                .check
                .payloads
                .iter()
                .map(|p| PlannedRequest { method: method.clone(), url: format!("{base}{path}{}", encode_component(p)), headers: vec![], payload: Some(p.clone()), body: None, input: None })
                .collect(),
            InjectLocation::Query => {
                let name = self.def.check.inject.name.as_deref().unwrap_or("q");
                self.def
                    .check
                    .payloads
                    .iter()
                    .map(|p| PlannedRequest {
                        method: method.clone(),
                        url: format!("{base}{path}?{}={}", encode_component(name), encode_component(p)),
                        headers: vec![],
                        payload: Some(p.clone()),
                        body: None,
                        input: None,
                    })
                    .collect()
            }
            InjectLocation::Header => {
                let name = self.def.check.inject.name.clone().unwrap_or_default();
                self.def
                    .check
                    .payloads
                    .iter()
                    .map(|p| PlannedRequest { method: method.clone(), url: format!("{base}{path}"), headers: vec![(name.clone(), p.clone())], payload: Some(p.clone()), body: None, input: None })
                    .collect()
            }
            InjectLocation::Param => {
                let pairs: Vec<(&str, &str)> = t.query.split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').unwrap_or((p, ""))).collect();
                let mut out = vec![];
                for i in 0..pairs.len().min(MAX_PARAMS_PER_TARGET) {
                    // The same name twice is one input.
                    if pairs[..i].iter().any(|(k, _)| *k == pairs[i].0) {
                        continue;
                    }
                    for p in &self.def.check.payloads {
                        let q: Vec<String> = pairs.iter().enumerate().map(|(j, (k, v))| if j == i { format!("{k}={}", encode_component(p)) } else { format!("{k}={v}") }).collect();
                        out.push(PlannedRequest { method: method.clone(), url: format!("{base}{path}?{}", q.join("&")), headers: vec![], payload: Some(p.clone()), body: None, input: None });
                    }
                }
                out
            }
        }
    }

    /// Judges a response. Every expectation the tactic set must hold (AND),
    /// to keep false positives down. Returns a finding draft when it fires.
    pub fn evaluate(&self, req: &PlannedRequest, status: Option<u16>, resp_headers: &[(String, String)], resp_body: &[u8]) -> Option<FindingDraft> {
        let e = &self.def.check.expect;
        if !e.status.is_empty() && !status.is_some_and(|s| e.status.contains(&s)) {
            return None;
        }
        let text = crate::codec::body_text(&resp_headers.to_vec(), resp_body).unwrap_or_default();
        if let Some(re) = &self.body_re {
            if !re.is_match(&text) {
                return None;
            }
        }
        if let Some(re) = &self.header_re {
            if !resp_headers.iter().any(|(k, v)| re.is_match(&format!("{}: {v}", k.to_ascii_lowercase()))) {
                return None;
            }
        }
        if e.reflects_payload {
            match &req.payload {
                Some(p) if !p.is_empty() && text.contains(p.as_str()) => {}
                _ => return None,
            }
        }
        let mut description = self.def.description.clone();
        if let Some(p) = &req.payload {
            if !description.is_empty() {
                description.push_str("\n\n");
            }
            description.push_str(&format!("Payload: {}", clean(p, 200)));
        }
        if !self.def.remediation.is_empty() {
            if !description.is_empty() {
                description.push_str("\n\n");
            }
            description.push_str(&format!("Remediation: {}", self.def.remediation));
        }
        Some(FindingDraft { title: self.def.title.clone(), severity: self.def.severity, description, exchange_id: 0 })
    }
}

fn build_regex(p: &str) -> Result<Regex, String> {
    if p.is_empty() || p.len() > MAX_PATTERN {
        return Err(format!("pattern must be 1-{MAX_PATTERN} characters"));
    }
    RegexBuilder::new(p)
        .case_insensitive(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_SIZE_LIMIT * 4)
        .build()
        .map_err(|e| format!("invalid pattern: {}", detect::clean(&e.to_string(), 300)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Exchange;

    fn ex(host: &str, headers: &[(&str, &str)]) -> Exchange {
        Exchange {
            id: 1,
            host: host.into(),
            method: "GET".into(),
            path: "/".into(),
            req_headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            ..Default::default()
        }
    }

    fn tech(ids: &[&str]) -> Vec<Detection> {
        ids.iter()
            .map(|id| Detection {
                id: id.to_string(),
                name: id.to_string(),
                category: "framework".into(),
                version: None,
                confidence: 100,
                pack: "t".into(),
                evidence: "e".into(),
                exchange_id: None,
                implied_by: None,
            })
            .collect()
    }

    fn jwt_detector() -> Detector {
        compile_detector(
            DetectorDef {
                id: "jwt".into(),
                signal: "jwt-present".into(),
                description: String::new(),
                tech: vec![],
                conditions: vec![ConditionDef { request_header: Some("authorization".into()), regex: Some("bearer ".into()), ..Default::default() }],
                mode: MatchMode::Any,
            },
            "baseline",
        )
        .unwrap()
    }

    fn tech_detector(id: &str, signal: &str, techs: &[&str]) -> Detector {
        compile_detector(
            DetectorDef {
                id: id.into(),
                signal: signal.into(),
                description: String::new(),
                tech: techs.iter().map(|s| s.to_string()).collect(),
                conditions: vec![],
                mode: MatchMode::Any,
            },
            "baseline",
        )
        .unwrap()
    }

    fn tactic(id: &str, requires: &[&str], intr: Intrusiveness) -> Tactic {
        compile_tactic(
            TacticDef {
                id: id.into(),
                title: id.into(),
                description: String::new(),
                requires: requires.iter().map(|s| s.to_string()).collect(),
                severity: Severity::Medium,
                intrusiveness: intr,
                variant: String::new(),
                check: CheckDef { method: "GET".into(), path: None, inject: InjectDef::default(), payloads: vec![], body: None, content_type: None, expect: ExpectDef { status: vec![200], ..Default::default() } },
                remediation: String::new(),
                owasp: vec![],
                wstg: vec![],
            },
            "baseline",
        )
        .unwrap()
    }

    #[test]
    fn detector_emits_signal_from_condition() {
        let cat = Catalog { detectors: vec![jwt_detector()], tactics: vec![] };
        let sigs = cat.signals(&[], &[ex("api.example.com", &[("authorization", "Bearer eyJhbGc")])]);
        assert_eq!(sigs.len(), 1);
        assert_eq!(sigs[0].signal, "jwt-present");
        assert_eq!(sigs[0].exchange_id, Some(1));
    }

    #[test]
    fn detector_does_not_fire_without_evidence() {
        let cat = Catalog { detectors: vec![jwt_detector()], tactics: vec![] };
        assert!(cat.signals(&[], &[ex("api.example.com", &[("accept", "*/*")])]).is_empty());
    }

    #[test]
    fn jwt_tactic_only_runs_when_jwt_present() {
        let cat = Catalog { detectors: vec![jwt_detector()], tactics: vec![tactic("jwt-alg-none", &["jwt-present"], Intrusiveness::Active)] };
        let with = cat.suggest(&[], &[ex("api.example.com", &[("authorization", "Bearer eyJ")])]);
        assert_eq!(with.recommended.len() + with.optional.len(), 1);
        assert_eq!(with.skipped, 0);
        let without = cat.suggest(&[], &[ex("api.example.com", &[])]);
        assert_eq!(without.recommended.len() + without.optional.len(), 0);
        assert_eq!(without.skipped, 1);
    }

    #[test]
    fn php_checks_skipped_on_nodejs_site() {
        let cat = Catalog {
            detectors: vec![tech_detector("php", "php", &["php"]), tech_detector("nodejs", "nodejs", &["node", "express"])],
            tactics: vec![tactic("php-check", &["php"], Intrusiveness::Active), tactic("node-check", &["nodejs"], Intrusiveness::Safe)],
        };
        let node = cat.suggest(&tech(&["express"]), &[]);
        let picked: Vec<&str> = node.recommended.iter().chain(&node.optional).map(|t| t.id.as_str()).collect();
        assert_eq!(picked, vec!["node-check"], "PHP check must be skipped on a Node.js site");
        assert_eq!(node.skipped, 1);

        let php = cat.suggest(&tech(&["php"]), &[]);
        let picked: Vec<&str> = php.recommended.iter().chain(&php.optional).map(|t| t.id.as_str()).collect();
        assert_eq!(picked, vec!["php-check"]);
    }

    #[test]
    fn intrusive_tactics_are_optional_not_recommended() {
        let cat = Catalog {
            detectors: vec![jwt_detector()],
            tactics: vec![tactic("safe-one", &["jwt-present"], Intrusiveness::Safe), tactic("intrusive-one", &["jwt-present"], Intrusiveness::Intrusive)],
        };
        let s = cat.suggest(&[], &[ex("h", &[("authorization", "Bearer x")])]);
        assert_eq!(s.recommended.iter().map(|t| t.id.clone()).collect::<Vec<_>>(), vec!["safe-one"]);
        assert_eq!(s.optional.iter().map(|t| t.id.clone()).collect::<Vec<_>>(), vec!["intrusive-one"]);
    }

    #[test]
    fn tactic_requiring_two_signals_needs_both() {
        let cat = Catalog {
            detectors: vec![jwt_detector(), tech_detector("php", "php", &["php"])],
            tactics: vec![tactic("combo", &["jwt-present", "php"], Intrusiveness::Active)],
        };
        let jwt_only = cat.suggest(&[], &[ex("h", &[("authorization", "Bearer x")])]);
        assert_eq!(jwt_only.recommended.len() + jwt_only.optional.len(), 0);
        let both = cat.suggest(&tech(&["php"]), &[ex("h", &[("authorization", "Bearer x")])]);
        assert_eq!(both.recommended.len() + both.optional.len(), 1);
    }

    #[test]
    fn scan_depth_tiers_and_default() {
        // Quick keeps passive + safe; holds back active (and intrusive).
        assert!(ScanDepth::Quick.includes(Intrusiveness::Passive));
        assert!(ScanDepth::Quick.includes(Intrusiveness::Safe));
        assert!(!ScanDepth::Quick.includes(Intrusiveness::Active));
        assert!(!ScanDepth::Quick.includes(Intrusiveness::Intrusive));
        // Thorough includes every non-intrusive tier (intrusive is gated apart).
        assert!(ScanDepth::Thorough.includes(Intrusiveness::Passive));
        assert!(ScanDepth::Thorough.includes(Intrusiveness::Safe));
        assert!(ScanDepth::Thorough.includes(Intrusiveness::Active));
        // Default is Thorough, so a request that omits `depth` is unchanged.
        assert_eq!(ScanDepth::default(), ScanDepth::Thorough);
        let req: ScanRequest = serde_json::from_str(r#"{"host":"h"}"#).unwrap();
        assert_eq!(req.depth, ScanDepth::Thorough);
        let quick: ScanRequest = serde_json::from_str(r#"{"host":"h","depth":"quick"}"#).unwrap();
        assert_eq!(quick.depth, ScanDepth::Quick);
    }

    #[test]
    fn intrusiveness_is_required_in_the_schema() {
        let json = r#"{"id":"x","title":"x","requires":["s"],"severity":"low","check":{"expect":{"status":[200]}}}"#;
        assert!(serde_json::from_str::<TacticDef>(json).is_err(), "intrusiveness must be required");
    }

    #[test]
    fn injection_requires_a_payload_and_a_name() {
        let mut def = TacticDef {
            id: "x".into(),
            title: "x".into(),
            description: String::new(),
            requires: vec!["s".into()],
            severity: Severity::Low,
            intrusiveness: Intrusiveness::Active,
            variant: String::new(),
            check: CheckDef {
                method: "GET".into(),
                path: None,
                inject: InjectDef { location: InjectLocation::Query, name: None },
                payloads: vec![],
                body: None, content_type: None, expect: ExpectDef { reflects_payload: true, ..Default::default() },
            },
            remediation: String::new(),
            owasp: vec![],
            wstg: vec![],
        };
        assert!(compile_tactic(def.clone(), "p").is_err(), "query injection without a name must fail");
        def.check.inject.name = Some("q".into());
        assert!(compile_tactic(def.clone(), "p").is_err(), "injection without a payload must fail");
        def.check.payloads = vec!["probe".into()];
        assert!(compile_tactic(def, "p").is_ok());
    }

    #[test]
    fn expect_must_say_something() {
        let def = TacticDef {
            id: "x".into(),
            title: "x".into(),
            description: String::new(),
            requires: vec!["s".into()],
            severity: Severity::Low,
            intrusiveness: Intrusiveness::Safe,
            variant: String::new(),
            check: CheckDef { method: "GET".into(), path: None, inject: InjectDef::default(), payloads: vec![], body: None, content_type: None, expect: ExpectDef::default() },
            remediation: String::new(),
            owasp: vec![],
            wstg: vec![],
        };
        assert!(compile_tactic(def, "p").is_err());
    }

    #[test]
    fn builtin_packs_parse_and_fingerprint() {
        let cat = builtin_catalog();
        assert!(!cat.detectors.is_empty());
        // A Node.js app with a JWT lights up the right signals and no others.
        let sigs = cat.signals(
            &tech(&["express"]),
            &[ex("api.example.com", &[("authorization", "Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig")])],
        );
        let names: BTreeSet<&str> = sigs.iter().map(|s| s.signal.as_str()).collect();
        assert!(names.contains("web"));
        assert!(names.contains("jwt-present"));
        assert!(names.contains("nodejs"));
        assert!(!names.contains("php"), "php must not fire on a Node.js site");
    }

    #[test]
    fn builtin_tactics_have_their_gating_signals() {
        let cat = builtin_catalog();
        assert!(cat.tactics.iter().any(|t| t.def.id == "exposed-git-config"));
        assert!(cat.tactics.iter().any(|t| t.def.id == "reflected-parameter"));
        // Every signal a built-in tactic gates on is emitted by a built-in detector.
        assert!(cat.unmet_requirements().is_empty(), "built-in tactics gate on signals no built-in detector emits: {:?}", cat.unmet_requirements());
    }

    #[test]
    fn more_checks_join_only_when_switched_on() {
        let off = catalog_with(false);
        let on = catalog_with(true);
        assert!(!off.tactics.iter().any(|t| t.pack == "more-checks"));
        let more: Vec<&Tactic> = on.tactics.iter().filter(|t| t.pack == "more-checks").collect();
        assert!(more.len() >= 10);
        assert!(on.unmet_requirements().is_empty());
        assert!(more.iter().all(|t| t.def.intrusiveness == Intrusiveness::Active), "every probe is harmless");
        // The arithmetic checks look for the product, never the payload itself.
        for t in more.iter().filter(|t| t.def.check.expect.body.as_deref() == Some("9801547")) {
            assert!(t.def.check.payloads.iter().all(|p| !p.contains("9801547")));
        }
    }

    #[test]
    fn param_checks_vary_each_parameter_in_turn() {
        let cat = catalog_with(true);
        let t = cat.tactics.iter().find(|t| t.def.id == "template-expression").unwrap();
        let target = ScanTarget { method: "GET".into(), path: "/search".into(), query: "q=shoes&limit=20&q=x".into() };
        let reqs = t.plan("https", "h", Some(&target));
        let n = t.def.check.payloads.len();
        assert_eq!(reqs.len(), 2 * n, "q twice is one input");
        assert_eq!(reqs[0].url, "https://h/search?q=%7B%7B1337%2A7331%7D%7D&limit=20&q=x");
        assert_eq!(reqs[n].url, "https://h/search?q=shoes&limit=%7B%7B1337%2A7331%7D%7D&q=x");
        assert!(t.plan("https", "h", Some(&ScanTarget { query: String::new(), ..target })).is_empty());
        assert!(t.evaluate(&reqs[0], Some(200), &[], b"Results for 9801547").is_some());
        assert!(t.evaluate(&reqs[0], Some(200), &[], b"Results for {{1337*7331}}").is_none());
    }

    #[test]
    fn header_expectations_read_response_headers() {
        let cat = catalog_with(true);
        let t = cat.tactics.iter().find(|t| t.def.id == "redirect-param").unwrap();
        let req = &t.plan("https", "h", Some(&ScanTarget { method: "GET".into(), path: "/login".into(), query: "next=/".into() }))[0];
        let loc = |v: &str| vec![("Location".to_string(), v.to_string())];
        assert!(t.evaluate(req, Some(302), &loc("https://plonix-redirect.example/"), b"").is_some());
        assert!(t.evaluate(req, Some(302), &loc("/account"), b"").is_none());
        assert!(t.evaluate(req, Some(200), &loc("https://plonix-redirect.example/"), b"").is_none());
        let split = cat.tactics.iter().find(|t| t.def.id == "header-split").unwrap();
        let req = &split.plan("https", "h", Some(&ScanTarget { method: "GET".into(), path: "/x".into(), query: "a=1".into() }))[0];
        assert!(req.url.contains("plx%0D%0AX-Plonix-Check%3A%20crlf7q"));
        assert!(split.evaluate(req, Some(200), &[("X-Plonix-Check".into(), "crlf7q".into())], b"").is_some());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let json = br#"{"plonix_scanpack":1,"name":"x","version":"0.1.0","description":"d","author":"a","detectors":[{"id":"d","signal":"s","surprise":true,"tech":["php"]}]}"#;
        assert!(parse_pack(json, "test").is_err());
    }

    fn tactic_with_check(check: CheckDef, intr: Intrusiveness) -> Tactic {
        compile_tactic(
            TacticDef {
                id: "t".into(),
                title: "Test finding".into(),
                description: "desc".into(),
                requires: vec!["web".into()],
                severity: Severity::Medium,
                intrusiveness: intr,
                variant: String::new(),
                check,
                remediation: String::new(),
                owasp: vec![],
                wstg: vec![],
            },
            "p",
        )
        .unwrap()
    }

    #[test]
    fn fixed_path_plans_one_request_per_host() {
        let t = tactic_with_check(
            CheckDef { method: "GET".into(), path: Some("/.well-known/security.txt".into()), inject: InjectDef::default(), payloads: vec![], body: None, content_type: None, expect: ExpectDef { status: vec![200], ..Default::default() } },
            Intrusiveness::Safe,
        );
        let reqs = t.plan("https", "example.com", None);
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].url, "https://example.com/.well-known/security.txt");
        assert_eq!(reqs[0].payload, None);
    }

    #[test]
    fn query_injection_plans_one_request_per_payload_and_encodes() {
        let t = tactic_with_check(
            CheckDef {
                method: "GET".into(),
                path: None,
                inject: InjectDef { location: InjectLocation::Query, name: Some("q".into()) },
                payloads: vec!["a b".into(), "x&y".into()],
                body: None, content_type: None, expect: ExpectDef { reflects_payload: true, ..Default::default() },
            },
            Intrusiveness::Active,
        );
        let reqs = t.plan("https", "h", Some(&ScanTarget { method: "GET".into(), path: "/search".into(), query: String::new() }));
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].url, "https://h/search?q=a%20b");
        assert_eq!(reqs[1].url, "https://h/search?q=x%26y");
        assert_eq!(reqs[0].payload.as_deref(), Some("a b"));
    }

    #[test]
    fn injecting_tactic_plans_nothing_without_a_target() {
        let t = tactic_with_check(
            CheckDef { method: "GET".into(), path: None, inject: InjectDef { location: InjectLocation::PathSuffix, name: None }, payloads: vec!["~".into()], body: None, content_type: None, expect: ExpectDef { status: vec![200], ..Default::default() } },
            Intrusiveness::Active,
        );
        assert!(t.plan("https", "h", None).is_empty());
    }

    #[test]
    fn path_and_inject_are_mutually_exclusive() {
        let def = TacticDef {
            id: "t".into(),
            title: "x".into(),
            description: String::new(),
            requires: vec!["web".into()],
            severity: Severity::Low,
            intrusiveness: Intrusiveness::Safe,
            variant: String::new(),
            check: CheckDef {
                method: "GET".into(),
                path: Some("/x".into()),
                inject: InjectDef { location: InjectLocation::Query, name: Some("q".into()) },
                payloads: vec!["p".into()],
                body: None, content_type: None, expect: ExpectDef { status: vec![200], ..Default::default() },
            },
            remediation: String::new(),
            owasp: vec![],
            wstg: vec![],
        };
        assert!(compile_tactic(def, "p").is_err());
    }

    #[test]
    fn evaluate_requires_every_expectation() {
        let t = tactic_with_check(
            CheckDef {
                method: "GET".into(),
                path: None,
                inject: InjectDef { location: InjectLocation::Query, name: Some("q".into()) },
                payloads: vec!["<xyz>".into()],
                body: None, content_type: None, expect: ExpectDef { status: vec![200], body: Some("error".into()), reflects_payload: true, header: None },
            },
            Intrusiveness::Active,
        );
        let req = PlannedRequest { method: "GET".into(), url: "https://h/s?q=%3Cxyz%3E".into(), headers: vec![], payload: Some("<xyz>".into()), body: None, input: None };
        let hdr = vec![("content-type".to_string(), "text/html".to_string())];
        // All three hold: status 200, body has "error", payload reflected.
        assert!(t.evaluate(&req, Some(200), &hdr, b"<h1>error</h1> echo <xyz>").is_some());
        // Wrong status.
        assert!(t.evaluate(&req, Some(404), &hdr, b"<h1>error</h1> <xyz>").is_none());
        // Body regex misses.
        assert!(t.evaluate(&req, Some(200), &hdr, b"ok <xyz>").is_none());
        // Payload not reflected.
        assert!(t.evaluate(&req, Some(200), &hdr, b"<h1>error</h1>").is_none());
    }

    #[test]
    fn evaluate_status_only_fires_on_match() {
        let t = tactic_with_check(
            CheckDef { method: "GET".into(), path: Some("/.well-known/security.txt".into()), inject: InjectDef::default(), payloads: vec![], body: None, content_type: None, expect: ExpectDef { status: vec![200], ..Default::default() } },
            Intrusiveness::Safe,
        );
        let req = PlannedRequest { method: "GET".into(), url: "https://h/.well-known/security.txt".into(), headers: vec![], payload: None, body: None, input: None };
        assert!(t.evaluate(&req, Some(200), &[], b"Contact: mailto:x").is_some());
        assert!(t.evaluate(&req, Some(404), &[], b"not found").is_none());
    }

    #[test]
    fn unmet_requirements_are_reported() {
        let cat = Catalog { detectors: vec![jwt_detector()], tactics: vec![tactic("x", &["jwt-present", "graphql"], Intrusiveness::Safe)] };
        assert_eq!(cat.unmet_requirements(), vec!["graphql".to_string()]);
    }

    // ---- analysis (plan) -------------------------------------------------

    /// A tactic with explicit check + OWASP tags, for plan tests.
    fn tagged_tactic(id: &str, requires: &[&str], intr: Intrusiveness, check: CheckDef, owasp: &[&str]) -> Tactic {
        compile_tactic(
            TacticDef {
                id: id.into(),
                title: id.into(),
                description: String::new(),
                requires: requires.iter().map(|s| s.to_string()).collect(),
                severity: Severity::Medium,
                intrusiveness: intr,
                variant: String::new(),
                check,
                remediation: String::new(),
                owasp: owasp.iter().map(|s| s.to_string()).collect(),
                wstg: vec![],
            },
            "baseline",
        )
        .unwrap()
    }

    fn fixed_path_check(path: &str) -> CheckDef {
        CheckDef { method: "GET".into(), path: Some(path.into()), inject: InjectDef::default(), payloads: vec![], body: None, content_type: None, expect: ExpectDef { status: vec![200], ..Default::default() } }
    }

    fn query_check(name: Option<&str>) -> CheckDef {
        CheckDef {
            method: "GET".into(),
            path: None,
            inject: InjectDef { location: InjectLocation::Query, name: name.map(|s| s.to_string()) },
            payloads: vec!["m".into()],
            body: None, content_type: None, expect: ExpectDef { reflects_payload: true, ..Default::default() },
        }
    }

    fn endpoint(method: &str, path: &str, params: &[&str], id: i64) -> PlanEndpoint {
        PlanEndpoint { method: method.into(), path: path.into(), params: params.iter().map(|s| s.to_string()).collect(), sample_id: id }
    }

    #[test]
    fn plan_fixed_path_tactic_makes_one_proposal_with_signal_evidence() {
        let cat = Catalog {
            detectors: vec![tech_detector("web", "web", &["nginx"])],
            tactics: vec![tagged_tactic("exposed", &["web"], Intrusiveness::Safe, fixed_path_check("/.git/config"), &["A05"])],
        };
        let plan = cat.plan("h", &tech(&["nginx"]), &[], &[]);
        assert_eq!(plan.total, 1);
        assert_eq!(plan.recommended, 1);
        assert_eq!(plan.groups.len(), 1);
        assert_eq!(plan.groups[0].category, "A05");
        let p = &plan.groups[0].proposals[0];
        assert_eq!(p.tactic, "exposed");
        assert_eq!(p.insertion.path, "/.git/config");
        assert_eq!(p.insertion.location, InjectLocation::None);
        assert!(p.recommended);
    }

    #[test]
    fn fixed_path_probe_can_carry_a_json_body() {
        // A GraphQL introspection check is a fixed-path POST with a body; the
        // planned request carries that body and a JSON content-type.
        let mut check = fixed_path_check("/graphql");
        check.method = "POST".into();
        let query = "{\"query\":\"{ __schema { queryType { name } } }\"}";
        check.body = Some(query.into());
        let t = tagged_tactic("graphql-introspection", &["graphql-endpoint"], Intrusiveness::Safe, check, &["API9"]);
        let reqs = t.plan("https", "h", None);
        assert_eq!(reqs.len(), 1);
        let r = &reqs[0];
        assert_eq!(r.method, "POST");
        assert_eq!(r.url, "https://h/graphql");
        assert_eq!(r.body.as_deref(), Some(query));
        assert!(r.headers.iter().any(|(k, v)| k == "content-type" && v == "application/json"));
    }

    #[test]
    fn a_request_body_without_a_fixed_path_is_rejected() {
        let mut check = query_check(Some("q"));
        check.body = Some("x".into());
        let def = TacticDef {
            id: "bad".into(),
            title: "bad".into(),
            description: String::new(),
            requires: vec!["web".into()],
            severity: Severity::Low,
            intrusiveness: Intrusiveness::Safe,
            variant: String::new(),
            check,
            remediation: String::new(),
            owasp: vec![],
            wstg: vec![],
        };
        assert!(compile_tactic(def, "p").is_err());
    }

    #[test]
    fn graphql_introspection_is_gated_on_a_graphql_endpoint() {
        // The built-in GraphQL introspection check is recommended once a
        // GraphQL endpoint is detected, and skipped otherwise.
        let cat = builtin_catalog();
        let mut gql = ex("h", &[]);
        gql.method = "POST".into();
        gql.path = "/graphql".into();
        let with = cat.suggest(&[], std::slice::from_ref(&gql));
        assert!(with.recommended.iter().any(|t| t.id == "graphql-introspection"), "introspection should be recommended on a GraphQL host");
        let plain = ex("h", &[]);
        let without = cat.suggest(&[], std::slice::from_ref(&plain));
        assert!(!without.recommended.iter().any(|t| t.id == "graphql-introspection"));
        assert!(!without.optional.iter().any(|t| t.id == "graphql-introspection"));
    }

    #[test]
    fn plan_query_tactic_makes_one_per_endpoint_with_evidence() {
        // A query tactic carries its own probe parameter name; it proposes one
        // test per discovered endpoint and cites that endpoint's sample.
        let ex = ex("h", &[("authorization", "bearer x")]);
        let cat = Catalog {
            detectors: vec![jwt_detector()],
            tactics: vec![tagged_tactic("reflect", &["jwt-present"], Intrusiveness::Active, query_check(Some("plxprobe")), &["A03"])],
        };
        let endpoints = vec![endpoint("GET", "/a", &["x", "y"], 1), endpoint("GET", "/b", &[], 2)];
        let plan = cat.plan("h", &[], &[ex], &endpoints);
        assert_eq!(plan.total, 2);
        assert!(plan.groups[0].proposals.iter().all(|p| p.insertion.param == "plxprobe"));
        assert_eq!(plan.groups[0].proposals[0].evidence, vec![1]);
        assert_eq!(plan.groups[0].proposals[1].evidence, vec![2]);
    }

    #[test]
    fn plan_groups_by_owasp_and_counts_recommended() {
        let ex = ex("h", &[("authorization", "bearer x")]);
        let cat = Catalog {
            detectors: vec![jwt_detector(), tech_detector("web", "web", &["nginx"])],
            tactics: vec![
                tagged_tactic("conf", &["web"], Intrusiveness::Safe, fixed_path_check("/server-status"), &["A05"]),
                tagged_tactic("intrude", &["jwt-present"], Intrusiveness::Intrusive, fixed_path_check("/admin"), &["A01"]),
            ],
        };
        let plan = cat.plan("h", &tech(&["nginx"]), &[ex], &[]);
        assert_eq!(plan.total, 2);
        assert_eq!(plan.recommended, 1); // the intrusive one is off by default
        // A01 sorts before A05.
        assert_eq!(plan.groups[0].category, "A01");
        assert_eq!(plan.groups[1].category, "A05");
        assert!(!plan.groups[0].proposals[0].recommended);
    }

    #[test]
    fn plan_skips_tactics_whose_signals_are_inactive() {
        let cat = Catalog {
            detectors: vec![jwt_detector()],
            tactics: vec![tagged_tactic("needs-graphql", &["graphql"], Intrusiveness::Safe, fixed_path_check("/graphql"), &["API9"])],
        };
        let plan = cat.plan("h", &[], &[], &[]);
        assert_eq!(plan.total, 0);
        assert_eq!(plan.skipped, 1);
        assert!(plan.groups.is_empty());
    }

    #[test]
    fn plan_untagged_tactic_lands_in_other_group() {
        let cat = Catalog {
            detectors: vec![tech_detector("web", "web", &["nginx"])],
            tactics: vec![tagged_tactic("bare", &["web"], Intrusiveness::Safe, fixed_path_check("/x"), &[])],
        };
        let plan = cat.plan("h", &tech(&["nginx"]), &[], &[]);
        assert_eq!(plan.groups[0].category, "other");
    }

    #[test]
    fn graphql_checks_read_only_and_fire_on_their_sign() {
        let cat = builtin_catalog();
        let ids = ["graphql-field-suggestions", "graphql-batching", "graphql-get-queries", "graphql-form-post", "graphql-depth-limit", "graphql-debug-errors", "graphql-console"];
        for id in ids {
            let t = cat.tactics.iter().find(|t| t.def.id == id).unwrap_or_else(|| panic!("missing tactic {id}"));
            assert_eq!(t.def.intrusiveness, Intrusiveness::Safe, "{id}");
            assert_eq!(t.def.requires, vec!["graphql-endpoint".to_string()], "{id}");
            // Detection only: nothing that could change data is ever sent.
            assert!(!t.def.check.body.as_deref().unwrap_or("").to_ascii_lowercase().contains("mutation"), "{id}");
        }
        let fire = |id: &str, status: u16, body: &str| -> bool {
            let t = cat.tactics.iter().find(|t| t.def.id == id).unwrap();
            let req = t.plan("https", "h", None).remove(0);
            t.evaluate(&req, Some(status), &[], body.as_bytes()).is_some()
        };
        let form = cat.tactics.iter().find(|t| t.def.id == "graphql-form-post").unwrap().plan("https", "h", None).remove(0);
        assert_eq!(form.headers, vec![("content-type".to_string(), "application/x-www-form-urlencoded".to_string())]);
        assert!(fire("graphql-field-suggestions", 400, r#"{"errors":[{"message":"Cannot query field \"ordr\" on type \"Query\". Did you mean \"order\"?"}]}"#));
        assert!(!fire("graphql-field-suggestions", 400, r#"{"errors":[{"message":"Cannot query field \"ordr\" on type \"Query\"."}]}"#));
        assert!(fire("graphql-batching", 200, r#"[{"data":{"__typename":"Query"}},{"data":{"__typename":"Query"}}]"#));
        assert!(!fire("graphql-batching", 200, r#"{"errors":[{"message":"Batching is not allowed"}]}"#));
        assert!(fire("graphql-get-queries", 200, r#"{"data":{"__typename":"Query"}}"#));
        assert!(!fire("graphql-get-queries", 200, "<html>shop</html>"));
        assert!(fire("graphql-debug-errors", 400, r#"{"errors":[{"message":"Syntax Error","extensions":{"exception":{"stacktrace":["at parse (/srv/node_modules/x.js:1:1)"]}}}]}"#));
        assert!(!fire("graphql-debug-errors", 400, r#"{"errors":[{"message":"Syntax Error: Expected Name, found <EOF>."}]}"#));
        assert!(fire("graphql-console", 200, "<html><title>GraphiQL</title></html>"));
        assert!(fire("graphql-depth-limit", 200, r#"{"data":{"__schema":{"types":[]}}}"#));
    }

    #[test]
    fn builtin_probes_carry_owasp_tags() {
        let cat = builtin_catalog();
        let git = cat.tactics.iter().find(|t| t.def.id == "exposed-git-config").unwrap();
        assert_eq!(git.def.owasp, vec!["A05".to_string()]);
        assert_eq!(git.def.wstg, vec!["WSTG-CONF-04".to_string()]);
    }

    #[test]
    fn new_file_exposure_checks_fire_on_their_signature_only() {
        let cat = builtin_catalog();
        let fire = |id: &str, body: &[u8]| -> bool {
            let t = cat.tactics.iter().find(|t| t.def.id == id).unwrap_or_else(|| panic!("missing tactic {id}"));
            let req = PlannedRequest { method: "GET".into(), url: "https://h/x".into(), headers: vec![], payload: None, body: None, input: None };
            t.evaluate(&req, Some(200), &[], body).is_some()
        };
        // Each check fires on a real signature and stays quiet on a decoy page.
        assert!(fire("exposed-private-key", b"-----BEGIN OPENSSH PRIVATE KEY-----\nabcd\n"));
        assert!(!fire("exposed-private-key", b"<html>public key infrastructure</html>"));
        assert!(fire("exposed-htpasswd", b"admin:$apr1$abc$def\n"));
        assert!(!fire("exposed-htpasswd", b"just some text: not a hash"));
        assert!(fire("spring-actuator-env", br#"{"activeProfiles":["prod"],"propertySources":[]}"#));
        assert!(!fire("spring-actuator-env", b"{\"status\":\"ok\"}"));
        assert!(fire("exposed-sql-dump", b"CREATE TABLE users (id int);\nINSERT INTO users VALUES (1);"));
        assert!(!fire("exposed-sql-dump", b"<html>backup instructions</html>"));
        assert!(fire("exposed-dotenv-backup", b"SECRET_KEY=abc\nDB_PASS=xyz\n"));
        assert!(!fire("exposed-dotenv-backup", b"<html>nothing here</html>"));
        assert!(fire("exposed-dockerfile", b"FROM alpine:3.20\nRUN apk add curl\n"));
        assert!(!fire("exposed-dockerfile", b"<html>from our team</html>"));
    }

    #[test]
    fn soft404_calibration_paths_are_two_distinct_nonexistent_paths() {
        let [a, b] = calibration_paths("abc123");
        assert_ne!(a, b);
        assert!(a.starts_with("/plonix-calibration-abc123"));
        assert!(b.starts_with("/plonix-calibration-abc123"));
    }

    #[test]
    fn soft404_learns_a_stable_success_catch_all() {
        // Two unknown paths both answer 200 with near-identical bodies: a
        // catch-all page, so a fingerprint forms and a like-sized 200 matches.
        let sf = Soft404::learn(&[(Some(200), 1200), (Some(200), 1208)]).expect("a stable 200 catch-all is fingerprinted");
        assert!(sf.matches(Some(200), 1205), "a response just like the catch-all matches");
        assert!(!sf.matches(Some(404), 1205), "a different status never matches");
    }

    #[test]
    fn soft404_ignores_a_proper_not_found() {
        // A real 404 to an unknown path is the correct answer and needs no
        // suppression, so no fingerprint forms.
        assert!(Soft404::learn(&[(Some(404), 20), (Some(404), 22)]).is_none());
    }

    #[test]
    fn soft404_needs_a_stable_page() {
        // Disagreeing statuses, or bodies too different to be one page, are not
        // a catch-all fingerprint.
        assert!(Soft404::learn(&[(Some(200), 1200), (Some(302), 0)]).is_none());
        assert!(Soft404::learn(&[(Some(200), 100), (Some(200), 9000)]).is_none());
        assert!(Soft404::learn(&[(Some(200), 1200)]).is_none(), "one sample is not enough");
    }

    #[test]
    fn soft404_does_not_match_a_real_exposure() {
        // A catch-all of ~1.2 KB; a real /.git/config is tiny, so it sits well
        // outside the tolerance and is still reported.
        let sf = Soft404::learn(&[(Some(200), 1200), (Some(200), 1200)]).unwrap();
        assert!(!sf.matches(Some(200), 34), "a short real file is not the catch-all page");
    }
}
