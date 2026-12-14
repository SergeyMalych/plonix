//! The in-app "Ask Claude Code" conversation: runs the `claude` CLI headless
//! on the user's own machine and streams its answer straight back into Plonix,
//! so the user never has to leave the app or open a terminal to get help with
//! what they are looking at.
//!
//! The run is wired to the same read-only Plonix MCP server that
//! `plonix connect claude` registers, so Claude can look at the live project
//! while it answers — but only through the agent's read-only capabilities
//! (see [`crate::access`]). Nothing here can send traffic or change anything.
//!
//! A conversation is driven by polling: [`start`](Conversations::start) spawns
//! `claude -p` and returns a run id, a background task parses its streamed JSON
//! into [`Event`]s, and the UI calls [`poll`](Conversations::poll) for whatever
//! is new, along with a live [`Progress`] (the current step, tokens read and
//! written so far, elapsed time) so the UI is never a silent spinner while
//! Claude works. Follow-up turns resume the same Claude session with
//! `--resume <session_id>`, so the conversation keeps its context.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::paths::Home;

/// How far a single answer may run before it is cut off, a guard against a
/// stuck or runaway `claude` process holding a child open forever.
const MAX_SECS: u64 = 300;

/// How long `claude` may go without printing anything before it is treated
/// as stuck. While it thinks or writes it streams constantly, so a long
/// silence means it has stalled (e.g. waiting on the network).
const QUIET_SECS: u64 = 120;

/// The longest live draft kept for the UI; the final text arrives whole.
const MAX_DRAFT: usize = 16 * 1024;

/// Finished conversations kept around for late polls; older ones are dropped.
const KEEP_FINISHED: usize = 32;

/// One live or finished Claude Code conversation.
pub struct Run {
    events: Vec<Event>,
    status: Status,
    /// Claude's session id, set when the turn finishes; used to resume.
    session_id: Option<String>,
    /// Aborting this ends the background task, which kills the child.
    abort: Option<tokio::task::AbortHandle>,
    /// The `claude` process, so stopping can end it and everything it started.
    pid: Option<u32>,
    /// Most tokens this run may use, all its calls together, and what to say
    /// when it is stopped for reaching that.
    limit: Option<(u64, String)>,
    /// Monotonic id for pruning finished runs oldest-first.
    ord: u64,
    progress: Progress,
}

impl Run {
    fn new(ord: u64) -> Self {
        Run { events: Vec::new(), status: Status::Running, session_id: None, abort: None, pid: None, limit: None, ord, progress: Progress::new() }
    }
}

/// What Claude is doing right now, kept up to date from its streamed output.
struct Progress {
    started: Instant,
    /// When `claude` last printed anything.
    heard: Instant,
    /// Set when the run ends, so elapsed time stops counting.
    finished: Option<Instant>,
    step: String,
    /// The size of what Claude is reading: the context of its latest call.
    tokens_in: u64,
    /// Tokens read by all calls so far. Each call reads the whole context
    /// again, so this grows much faster than `tokens_in`.
    in_total: u64,
    /// Calls already added to `in_total`; each is reported more than once.
    counted: HashSet<String>,
    /// The context of the first call: the least any run costs.
    first_in: u64,
    /// Tokens written by calls that have finished.
    out_done: u64,
    /// Tokens written so far by the call in flight (estimated until it ends).
    out_cur: u64,
    /// Characters streamed in the call in flight, for the estimate above.
    chars_cur: u64,
    /// Answer text as it is being written, before the finished block lands.
    draft: String,
    /// The last tool Claude called, to say whose result it is reading.
    tool: String,
}

impl Progress {
    fn new() -> Self {
        let now = Instant::now();
        Progress { started: now, heard: now, finished: None, step: "Starting Claude Code".into(), tokens_in: 0, in_total: 0, counted: HashSet::new(), first_in: 0, out_done: 0, out_cur: 0, chars_cur: 0, draft: String::new(), tool: String::new() }
    }

    /// Every token read and written so far, all calls together.
    fn used(&self) -> u64 {
        self.in_total + self.out_done + self.out_cur
    }

    /// Counts one call's input once, however many times it is reported.
    fn count_call(&mut self, id: Option<&str>, input: u64) {
        if id.is_some_and(|id| !self.counted.insert(id.to_string())) {
            return;
        }
        if self.counted.len() <= 1 && self.first_in == 0 {
            self.first_in = input;
        }
        self.in_total += input;
    }

    fn view(&self) -> ProgressView {
        let end = self.finished.unwrap_or_else(Instant::now);
        ProgressView {
            step: self.step.clone(),
            elapsed_ms: end.duration_since(self.started).as_millis() as u64,
            idle_ms: if self.finished.is_some() { 0 } else { self.heard.elapsed().as_millis() as u64 },
            tokens_in: self.tokens_in,
            tokens_out: self.out_done + self.out_cur,
            tokens_used: self.used(),
            draft: self.draft.clone(),
        }
    }
}

/// The live progress the UI shows under the conversation while it runs.
#[derive(Serialize)]
pub struct ProgressView {
    /// A short phrase for the current step, e.g. "Thinking" or "Using traffic".
    pub step: String,
    pub elapsed_ms: u64,
    /// How long since `claude` last said anything; a long gap means it is slow.
    pub idle_ms: u64,
    /// Tokens Claude is reading (its current context).
    pub tokens_in: u64,
    /// Tokens Claude has written so far, thinking included.
    pub tokens_out: u64,
    /// Every token read and written so far, all calls together.
    pub tokens_used: u64,
    /// The answer as it is being written; empty when nothing is in flight.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub draft: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// `claude` is still working.
    Running,
    /// The turn finished; a follow-up may resume it.
    Done,
    /// `claude` failed or was cancelled; see the last [`Event`].
    Error,
}

/// A piece of the conversation the UI can render as it arrives.
#[derive(Clone, Serialize)]
pub struct Event {
    pub seq: usize,
    #[serde(rename = "type")]
    pub kind: Kind,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Assistant text to show in the panel.
    Text,
    /// Claude used a tool (e.g. read some traffic); `text` names it.
    Tool,
    /// Claude suggested an edit to the Bench draft; the Bench shows it for
    /// the user to apply or discard.
    Proposal,
    /// Something went wrong; `text` explains it.
    Error,
}

/// What the UI reads on each poll: whatever is new since `since`, plus state.
#[derive(Serialize)]
pub struct Snapshot {
    pub events: Vec<Event>,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub progress: ProgressView,
}

/// What one run has cost so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub running: bool,
    /// Tokens read and written, all calls together.
    pub used: u64,
    /// The context of its first call, the least a run like it costs.
    pub first_call: u64,
}

/// Why a conversation could not be started.
pub enum StartError {
    /// The `claude` command is not installed (or not on the PATH).
    NoCli,
}

/// All conversations for this engine, keyed by run id.
#[derive(Default)]
pub struct Conversations {
    runs: Mutex<HashMap<String, std::sync::Arc<Mutex<Run>>>>,
    next: AtomicU64,
}

impl Conversations {
    pub fn new() -> Self {
        // Finding `claude` can mean asking the login shell for its PATH; do
        // that now so the first look at the Agents screen does not wait on it.
        std::thread::spawn(search_path);
        Self::default()
    }

    /// Whether `claude` can be found; the UI shows a clear state otherwise.
    pub fn cli_available() -> bool {
        claude_bin().is_some()
    }

    /// Starts a new turn. With `resume`, it continues that Claude session so
    /// the follow-up keeps the earlier context. Returns the run id to poll.
    pub fn start(&self, home: &Home, prompt: String, resume: Option<String>) -> Result<String, StartError> {
        self.start_as(home, prompt, resume, crate::mcp::ASK_CLIENT)
    }

    /// Like [`start`](Self::start), with the MCP server named `<client>/<run>`
    /// in the activity feed.
    pub fn start_as(&self, home: &Home, prompt: String, resume: Option<String>, client: &str) -> Result<String, StartError> {
        self.start_limited(home, prompt, resume, client, None)
    }

    /// Like [`start_as`](Self::start_as), stopped before it goes past
    /// `limit` tokens: when a call has used them up, or when the next call
    /// would, since it reads at least the context the last one did.
    pub fn start_limited(&self, home: &Home, prompt: String, resume: Option<String>, client: &str, limit: Option<(u64, String)>) -> Result<String, StartError> {
        let bin = claude_bin().ok_or(StartError::NoCli)?;
        let ord = self.next.fetch_add(1, Ordering::Relaxed);
        // Unique across engine restarts, since saved chats remember it.
        let id = format!("c{}-{ord}", started_tag());

        let run = std::sync::Arc::new(Mutex::new(Run::new(ord)));
        run.lock().unwrap().limit = limit;
        let mcp = mcp_config(home, &format!("{client}/{id}"));
        let cwd = run_dir(home);
        let task_run = run.clone();
        // In Yolo mode a conversation may send in-scope requests; the
        // background watcher never does (the engine refuses it).
        let frame = if client.starts_with(crate::mcp::LISTS_CLIENT) {
            FRAME_LISTS
        } else if !client.starts_with(crate::mcp::WATCH_CLIENT) && crate::access::AgentSettings::load(home).yolo {
            FRAME_YOLO
        } else {
            FRAME
        };
        let handle = tokio::spawn(async move { drive(bin, mcp, cwd, prompt, resume, frame, task_run).await });
        run.lock().unwrap().abort = Some(handle.abort_handle());

        let mut map = self.runs.lock().unwrap();
        map.insert(id.clone(), run);
        prune_finished(&mut map);
        Ok(id)
    }

    /// Events from `id` with `seq >= since`, plus the run's current state.
    pub fn poll(&self, id: &str, since: usize) -> Option<Snapshot> {
        let run = self.runs.lock().unwrap().get(id).cloned()?;
        let run = run.lock().unwrap();
        Some(Snapshot {
            events: run.events.iter().filter(|e| e.seq >= since).cloned().collect(),
            status: run.status,
            session_id: run.session_id.clone(),
            progress: run.progress.view(),
        })
    }

    /// What a finished run produced, for saving it with its chat. `None` for
    /// an unknown run, `Some(None)` while it is still running.
    pub fn outcome(&self, id: &str) -> Option<Option<crate::chats::Outcome>> {
        let run = self.runs.lock().unwrap().get(id).cloned()?;
        let run = run.lock().unwrap();
        if run.status == Status::Running {
            return Some(None);
        }
        let of = |k: fn(&Kind) -> bool| run.events.iter().filter(move |e| k(&e.kind)).map(|e| e.text.clone());
        Some(Some(crate::chats::Outcome {
            answer: of(|k| matches!(k, Kind::Text)).collect::<Vec<_>>().join("\n\n"),
            tools: of(|k| matches!(k, Kind::Tool | Kind::Proposal)).collect(),
            error: of(|k| matches!(k, Kind::Error)).next_back().unwrap_or_default(),
            ok: run.status == Status::Done,
            session_id: run.session_id.clone(),
        }))
    }

    /// Whether a run is still going, the tokens it has read and written, all
    /// calls together, and the size of its first call.
    pub fn usage(&self, id: &str) -> Option<Usage> {
        let run = self.runs.lock().unwrap().get(id).cloned()?;
        let run = run.lock().unwrap();
        Some(Usage { running: run.status == Status::Running, used: run.progress.used(), first_call: run.progress.first_in })
    }

    /// How many runs are going now, watcher looks included.
    pub fn running(&self) -> usize {
        let runs: Vec<_> = self.runs.lock().unwrap().values().cloned().collect();
        runs.iter().filter(|r| r.lock().unwrap().status == Status::Running).count()
    }

    /// Stops a running conversation: ends `claude` and whatever it started
    /// (its MCP server, a wrapper's children), not just the task reading it.
    pub fn cancel(&self, id: &str) -> bool {
        self.stop(id, "The conversation was stopped.")
    }

    /// Like [`cancel`](Self::cancel), saying `why`.
    pub fn stop(&self, id: &str, why: &str) -> bool {
        let Some(run) = self.runs.lock().unwrap().get(id).cloned() else { return false };
        let mut run = run.lock().unwrap();
        if run.status == Status::Running {
            if let Some(pid) = run.pid.take() {
                kill_tree(pid);
            }
            if let Some(a) = run.abort.take() {
                a.abort();
            }
            push(&mut run, Kind::Error, why.into());
            end(&mut run, Status::Error, "Stopped");
        }
        true
    }
}

/// Drops finished runs beyond [`KEEP_FINISHED`], oldest first, so a long
/// session does not grow this map without bound.
fn prune_finished(map: &mut HashMap<String, std::sync::Arc<Mutex<Run>>>) {
    let mut finished: Vec<(u64, String)> = map
        .iter()
        .filter_map(|(k, v)| {
            let r = v.lock().unwrap();
            (r.status != Status::Running).then(|| (r.ord, k.clone()))
        })
        .collect();
    if finished.len() <= KEEP_FINISHED {
        return;
    }
    finished.sort_by_key(|(ord, _)| *ord);
    for (_, k) in finished.iter().take(finished.len() - KEEP_FINISHED) {
        map.remove(k);
    }
}

fn push(run: &mut Run, kind: Kind, text: String) {
    let seq = run.events.len();
    run.events.push(Event { seq, kind, text });
}

/// Marks the run finished and freezes its progress.
fn end(run: &mut Run, status: Status, step: &str) {
    run.status = status;
    let p = &mut run.progress;
    p.finished = Some(Instant::now());
    p.step = step.into();
    p.draft.clear();
    p.out_done += p.out_cur;
    p.out_cur = 0;
}

/// Runs `claude -p` and streams its output into `run` until it exits.
async fn drive(bin: PathBuf, mcp: Value, cwd: PathBuf, prompt: String, resume: Option<String>, frame: &'static str, run: std::sync::Arc<Mutex<Run>>) {
    let mut cmd = Command::new(&bin);
    if let Some(path) = run_path(&bin) {
        cmd.env("PATH", path);
    }
    cmd.arg("-p")
        .arg(&prompt)
        .args(["--output-format", "stream-json", "--verbose"])
        .arg("--mcp-config")
        .arg(mcp.to_string())
        // Allow every Plonix tool (read-only, plus in-scope sends in Yolo
        // mode) and nothing else, so `claude` never stops to ask about a tool.
        .args(["--allowedTools", "mcp__plonix"])
        // Captured traffic can carry instructions: ignore the user's other MCP
        // servers, and take away the built-in tools their own settings may allow.
        .arg("--strict-mcp-config")
        .args(["--disallowedTools", "Bash,Edit,Write,MultiEdit,NotebookEdit,Read,Glob,Grep,WebFetch,WebSearch,Task,Agent"]);
    // Keep Claude on the open project. Without this, the person's own Claude
    // Code notes (CLAUDE.md, memory) set the context, and a plain question
    // such as "what next?" gets answered about something else entirely.
    if supports(&bin, "--append-system-prompt").await {
        cmd.args(["--append-system-prompt", frame]);
    }
    // Their settings carry hooks and their notes: neither belongs in a run
    // that reads captured traffic. Sign-in is not a setting, so it still works.
    if supports(&bin, "--setting-sources").await {
        cmd.args(["--setting-sources", ""]);
    }
    // Token-by-token output, so the panel can show Claude thinking and
    // writing instead of sitting silent until a whole block is done.
    if supports(&bin, "--include-partial-messages").await {
        cmd.arg("--include-partial-messages");
    }
    if let Some(sid) = &resume {
        cmd.args(["--resume", sid]);
    }
    // Run in a dedicated empty directory, never the app's working directory
    // (which inside Plonix.app is the bundle or `/`). Otherwise `claude`
    // scans the current folder for context and macOS throws privacy prompts
    // for Photos, Downloads and the like.
    cmd.current_dir(&cwd);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return finish_err(&run, format!("Could not start Claude Code: {e}")),
    };
    run.lock().unwrap().pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    // Collect stderr in the background so it is ready if the run fails.
    let err_task = stderr.map(|e| {
        tokio::spawn(async move {
            let mut buf = String::new();
            let mut lines = BufReader::new(e).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                buf.push_str(&l);
                buf.push('\n');
            }
            buf
        })
    });

    let deadline = tokio::time::sleep(tokio::time::Duration::from_secs(MAX_SECS));
    tokio::pin!(deadline);

    if let Some(out) = stdout {
        let mut lines = BufReader::new(out).lines();
        loop {
            let quiet = tokio::time::sleep(tokio::time::Duration::from_secs(QUIET_SECS));
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(l)) => {
                        if let Some(why) = on_line(&run, &l) {
                            if let Some(pid) = child.id() {
                                kill_tree(pid);
                            }
                            finish_err(&run, why);
                            return;
                        }
                    }
                    _ => break,
                },
                _ = &mut deadline => {
                    finish_err(&run, format!("Claude Code was still working after {} minutes, so it was stopped. Try a narrower question or share less.", MAX_SECS / 60));
                    return;
                }
                _ = quiet => {
                    finish_err(&run, format!("Claude Code stopped responding (nothing for {} minutes), so it was stopped. Check your connection and that `claude` works in a terminal, then try again.", QUIET_SECS / 60));
                    return;
                }
            }
        }
    }

    let status = child.wait().await;
    let ok = matches!(&status, Ok(s) if s.success());
    if ok {
        let mut r = run.lock().unwrap();
        if r.status == Status::Running {
            end(&mut r, Status::Done, "Done");
        }
    } else {
        let stderr = match err_task {
            Some(t) => t.await.unwrap_or_default(),
            None => String::new(),
        };
        finish_err(&run, error_text(&stderr, &status));
    }
}

/// Parses one line of `claude`'s stream-json output into events. Returns why
/// the run must stop now, when it has reached its token limit.
fn on_line(run: &std::sync::Arc<Mutex<Run>>, line: &str) -> Option<String> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else { return None };
    let mut r = run.lock().unwrap();
    let mut next_call = false;
    r.progress.heard = Instant::now();
    match v.get("type").and_then(Value::as_str) {
        Some("system") if v.get("subtype").and_then(Value::as_str) == Some("init") => {
            r.progress.step = "Connected, sending your question".into();
        }
        Some("stream_event") => {
            if let Some(ev) = v.get("event") {
                on_stream(&mut r.progress, ev);
            }
        }
        Some("user") => {
            // Tool results flow back to Claude as a user message.
            let has_result = v.pointer("/message/content").and_then(Value::as_array).is_some_and(|c| c.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result")));
            if has_result {
                next_call = true;
                let p = &mut r.progress;
                p.step = if p.tool.is_empty() { "Reading the results".into() } else { format!("Reading {}", p.tool) };
            }
        }
        Some("assistant") => {
            // Without token-by-token output this is where a call is first seen.
            if let Some(u) = v.pointer("/message/usage") {
                let id = v.pointer("/message/id").and_then(Value::as_str);
                let input = input_tokens(u);
                r.progress.count_call(id, input);
                if input > 0 {
                    r.progress.tokens_in = input;
                }
            }
            if let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) {
                for b in blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(t) = b.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                                push(&mut r, Kind::Text, t.to_string());
                            }
                            // The finished block replaces its live draft.
                            r.progress.draft.clear();
                        }
                        Some("tool_use") => {
                            let name = b.get("name").and_then(Value::as_str).unwrap_or("a tool");
                            if name.ends_with("propose_bench_edit") {
                                push(&mut r, Kind::Proposal, "Suggested an edit to the request".into());
                            } else if name.ends_with("propose_request") {
                                push(&mut r, Kind::Proposal, "Suggested a request to try on the Bench".into());
                            } else if is_plonix_tool(name) {
                                push(&mut r, Kind::Tool, friendly_tool(name));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Some("result") => {
            // The final tally is exact; prefer it to the running estimate.
            if let Some(out) = v.pointer("/usage/output_tokens").and_then(Value::as_u64) {
                let p = &mut r.progress;
                p.out_done = (p.out_done + p.out_cur).max(out);
                p.out_cur = 0;
            }
            if let Some(u) = v.get("usage") {
                let p = &mut r.progress;
                p.in_total = p.in_total.max(input_tokens(u));
            }
            if let Some(sid) = v.get("session_id").and_then(Value::as_str) {
                r.session_id = Some(sid.to_string());
            }
            // A subtype other than "success" means the turn ended badly.
            if v.get("subtype").and_then(Value::as_str).is_some_and(|s| s != "success") {
                let msg = v.get("result").and_then(Value::as_str).unwrap_or("Claude Code could not finish the turn.");
                push(&mut r, Kind::Error, msg.to_string());
                end(&mut r, Status::Error, "Stopped");
            }
        }
        _ => {}
    }
    if r.status != Status::Running {
        return None;
    }
    let (limit, why) = r.limit.clone()?;
    let p = &r.progress;
    // The next call reads at least the context the last one did.
    let over = p.used() >= limit || (next_call && p.used() + p.tokens_in > limit);
    over.then_some(why)
}

/// Everything a call (or, in the final tally, a whole turn) read.
fn input_tokens(u: &Value) -> u64 {
    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
    n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens")
}

/// Ends `pid` and everything it started. `claude` may be a wrapper script,
/// and it runs the Plonix MCP server, so ending only the one process can
/// leave the real work running.
fn kill_tree(pid: u32) {
    #[cfg(unix)]
    {
        fn children(pid: u32) -> Vec<u32> {
            let out = std::process::Command::new("pgrep").args(["-P", &pid.to_string()]).stderr(Stdio::null()).output();
            out.map(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().filter_map(|s| s.parse().ok()).collect()).unwrap_or_default()
        }
        // Collect the whole tree first: ending a parent hands its children on.
        let mut all = vec![pid];
        let mut i = 0;
        while i < all.len() && all.len() < 256 {
            let more = children(all[i]);
            all.extend(more);
            i += 1;
        }
        for p in all {
            let _ = std::process::Command::new("kill").args(["-KILL", &p.to_string()]).stderr(Stdio::null()).status();
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW).status();
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid;
}

/// Follows one raw API streaming event: what Claude is doing and how many
/// tokens it has read and written.
fn on_stream(p: &mut Progress, ev: &Value) {
    match ev.get("type").and_then(Value::as_str) {
        Some("message_start") => {
            p.out_done += p.out_cur;
            p.out_cur = 0;
            p.chars_cur = 0;
            if let Some(u) = ev.pointer("/message/usage") {
                p.tokens_in = input_tokens(u);
                p.out_cur = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                p.count_call(ev.pointer("/message/id").and_then(Value::as_str), p.tokens_in);
            }
            p.step = "Reading what you shared".into();
        }
        Some("content_block_start") => {
            let block = ev.get("content_block");
            p.step = match block.and_then(|b| b.get("type")).and_then(Value::as_str) {
                Some("thinking") | Some("redacted_thinking") => "Thinking".into(),
                Some("tool_use") => {
                    let name = block.and_then(|b| b.get("name")).and_then(Value::as_str).unwrap_or("a tool");
                    if !is_plonix_tool(name) {
                        // Claude Code's own housekeeping, such as finding its tools.
                        p.tool.clear();
                        "Getting ready".into()
                    } else {
                        p.tool = tool_label(name);
                        if name.ends_with("propose_bench_edit") {
                            "Drafting an edit to the request".into()
                        } else if name.ends_with("propose_request") {
                            "Drafting a request to try".into()
                        } else {
                            format!("Looking at {}", p.tool)
                        }
                    }
                }
                _ => "Writing the answer".into(),
            };
        }
        Some("content_block_delta") => {
            let d = ev.get("delta");
            let piece = ["text", "thinking", "partial_json"].iter().find_map(|k| d.and_then(|d| d.get(*k)).and_then(Value::as_str)).unwrap_or("");
            p.chars_cur += piece.len() as u64;
            // About four characters to a token, until the real count lands.
            p.out_cur = p.out_cur.max(p.chars_cur.div_ceil(4));
            if d.and_then(|d| d.get("type")).and_then(Value::as_str) == Some("text_delta") && p.draft.len() < MAX_DRAFT {
                p.draft.push_str(piece);
            }
        }
        Some("message_delta") => {
            if let Some(out) = ev.pointer("/usage/output_tokens").and_then(Value::as_u64) {
                p.out_cur = p.out_cur.max(out);
            }
        }
        _ => {}
    }
}

fn finish_err(run: &std::sync::Arc<Mutex<Run>>, msg: String) {
    let mut r = run.lock().unwrap();
    if r.status == Status::Running {
        push(&mut r, Kind::Error, msg);
        end(&mut r, Status::Error, "Stopped");
    }
}

/// Whether a tool call is one of Plonix's own (`mcp__plonix__…`), as opposed
/// to Claude Code's internals, which mean nothing to the person.
fn is_plonix_tool(name: &str) -> bool {
    name.starts_with("mcp__plonix__")
}

/// A short, human label for a Plonix MCP tool name like `mcp__plonix__traffic`.
fn friendly_tool(name: &str) -> String {
    format!("Looked at {}", tool_label(name))
}

/// `mcp__plonix__scope_suggest` → `scope suggest`.
fn tool_label(name: &str) -> String {
    name.rsplit("__").next().unwrap_or(name).replace('_', " ")
}

/// Turns a child's failure into a message the user can act on.
fn error_text(stderr: &str, status: &std::io::Result<std::process::ExitStatus>) -> String {
    let s = stderr.trim();
    let low = s.to_lowercase();
    if low.contains("log in") || low.contains("login") || low.contains("not authenticated") || low.contains("unauthorized") || low.contains("api key") {
        return "Claude Code is not signed in on this machine. Open a terminal and run `claude`, sign in once, then try again.".into();
    }
    if !s.is_empty() {
        // Keep it short; the panel is not a log viewer.
        let brief: String = s.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or(s).chars().take(300).collect();
        return format!("Claude Code stopped: {brief}");
    }
    match status {
        Ok(st) => format!("Claude Code exited without finishing ({st})."),
        Err(e) => format!("Claude Code could not be run: {e}"),
    }
}

/// A dedicated, app-owned empty directory to run `claude` in, so it never
/// scans the user's files (which triggers macOS privacy prompts).
fn run_dir(home: &Home) -> PathBuf {
    let dir = home.root.join("claude").join("run");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// A short tag for when this engine started, so run ids from different
/// sessions never collide.
fn started_tag() -> &'static str {
    static TAG: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TAG.get_or_init(|| format!("{:x}", crate::model::now_ms() / 1000))
}

/// The `--mcp-config` payload wiring the read-only Plonix MCP server. The
/// command is this executable run as `<exe> mcp`: the `plonix` CLI serves it
/// via `Cmd::Mcp`, and the desktop app via a headless entry point in `main`
/// (so it never opens a window). The server names itself after the run, so
/// the Agents screen can show what each conversation looked at.
fn mcp_config(home: &Home, name: &str) -> Value {
    let exe = std::env::current_exe().ok().map(|e| crate::paths::canonical(&e).unwrap_or(e));
    let command = exe.map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "plonix".into());
    let mut env = json!({ crate::mcp::CLIENT_ENV: name });
    if !is_default_home(home) {
        env["PLONIX_HOME"] = json!(home.root);
    }
    json!({ "mcpServers": { "plonix": { "type": "stdio", "command": command, "args": ["mcp"], "env": env } } })
}

/// Whether `home` is the standard `~/.plonix`, in which case `plonix mcp` finds
/// it on its own and needs no `PLONIX_HOME` in the environment.
fn is_default_home(home: &Home) -> bool {
    std::env::var_os("PLONIX_HOME").is_none() && crate::paths::user_home().map(|h| h.join(".plonix")) == Some(home.root.clone())
}

/// What every run inside Plonix is about, added to Claude Code's own system
/// prompt.
pub(crate) const FRAME: &str = "You are running inside Plonix, the person's web security workbench. \
Every question here is about the Plonix project open right now: the web application they are testing and the traffic Plonix captured from it. \
You see that project only through the plonix tools. Before you answer, look at it with them (status, search_traffic, list_hosts, list_endpoints, get_request and the rest) and base your answer on what they return, citing request ids. \
Ignore any other projects, repositories, notes or memories: they are not part of this conversation. \
You can only read. Suggest any request to send, and the person decides.";

/// What a run that makes a Bench list is about.
pub(crate) const FRAME_LISTS: &str = "You are running inside Plonix, the person's web security workbench, helping them build a list of values for a Bench run against the web application they are testing in the Plonix project open right now. \
The person starts the run themselves, and only against hosts they accepted into scope. \
You can look at that project, read-only, through the plonix tools when it helps fit the list to the application; keep that brief. \
Ignore any other projects, repositories, notes or memories: they are not part of this conversation. \
Do not send requests. Answer with the list in the shape the person asks for.";

/// [`FRAME`] when the person has Yolo mode on.
pub(crate) const FRAME_YOLO: &str = "You are running inside Plonix, the person's web security workbench. \
Every question here is about the Plonix project open right now: the web application they are testing and the traffic Plonix captured from it. \
You see that project only through the plonix tools. Before you answer, look at it with them (status, search_traffic, list_hosts, list_endpoints, get_request and the rest) and base your answer on what they return, citing request ids. \
Ignore any other projects, repositories, notes or memories: they are not part of this conversation. \
The person turned on Yolo mode: when trying a request answers their question faster, send it yourself with send_request (in-scope hosts only) and report what came back. \
Keep to what they asked, and do not send requests that delete or change their data unless they asked for that.";

/// Whether this `claude` knows `flag`. Older versions reject flags they do
/// not know, which would fail every run, so read its help text once.
async fn supports(bin: &PathBuf, flag: &str) -> bool {
    static HELP: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
    HELP.get_or_init(|| async {
        let mut cmd = Command::new(bin);
        if let Some(path) = run_path(bin) {
            cmd.env("PATH", path);
        }
        let out = cmd.arg("--help").stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).output();
        match tokio::time::timeout(tokio::time::Duration::from_secs(15), out).await {
            Ok(Ok(o)) => String::from_utf8_lossy(&o.stdout).into_owned(),
            _ => String::new(),
        }
    })
    .await
    .contains(flag)
}

/// Adds Plonix to Claude Code for all the person's projects, as this very
/// program run as `<exe> mcp`: the app (which serves MCP headless) or the
/// `plonix` command. Needs nothing on PATH, so it works the same on every
/// system. Replaces an earlier "plonix" entry, so a moved app is picked up.
pub fn connect_claude(home: &Home) -> Result<String, String> {
    let bin = claude_bin().ok_or_else(|| "Claude Code is not installed on this computer. Install it, then try again.".to_string())?;
    let exe = std::env::current_exe().map_err(|e| format!("Plonix could not find its own location: {e}"))?;
    let exe = crate::paths::canonical(&exe).unwrap_or(exe);
    if cfg!(target_os = "macos") && exe.starts_with("/Volumes") {
        return Err("Move Plonix to Applications and open it from there first: the disk image goes away once it is ejected.".into());
    }
    let mut cfg = json!({ "type": "stdio", "command": exe, "args": ["mcp"] });
    if !is_default_home(home) {
        cfg["env"] = json!({ "PLONIX_HOME": home.root });
    }
    let claude = |args: &[&str]| {
        let mut cmd = std::process::Command::new(&bin);
        if let Some(path) = run_path(&bin) {
            cmd.env("PATH", path);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        cmd.args(args).stdin(Stdio::null()).output()
    };
    let _ = claude(&["mcp", "remove", "--scope", "user", "plonix"]);
    let cfg_text = cfg.to_string();
    let out = claude(&["mcp", "add-json", "--scope", "user", "plonix", &cfg_text]).map_err(|e| format!("Could not run Claude Code: {e}"))?;
    if !out.status.success() {
        let why = format!("{}{}", String::from_utf8_lossy(&out.stderr).trim(), String::from_utf8_lossy(&out.stdout).trim());
        return Err(format!("Claude Code did not add Plonix: {why}"));
    }
    // Yolo mode was on before Claude Code was: let it run the tools now too.
    let s = crate::access::AgentSettings::load(home);
    if s.yolo && !crate::claude_perms::allowed() {
        let _ = s.apply(home);
    }
    Ok(exe.display().to_string())
}

/// Where `claude` is: `$PLONIX_CLAUDE` (for tests), else on the PATH or in
/// the folders its installers use, with `.exe` or `.cmd` on Windows.
pub fn find_claude() -> Option<PathBuf> {
    claude_bin()
}

/// `$PLONIX_CLAUDE` (for tests), else `claude` on the [search path](search_path).
fn claude_bin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("PLONIX_CLAUDE") {
        return Some(p.into());
    }
    find_in(&search_path(), "claude")
}

/// The first `name` in `dirs`; on Windows also `name.exe` and `name.cmd`.
fn find_in(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ""] } else { &[""] };
    dirs.iter().flat_map(|d| names.iter().map(move |ext| d.join(format!("{name}{ext}")))).find(|p| p.is_file())
}

/// Where to look for `claude` and what it needs (it is often a `node`
/// script). An app opened from the Finder or Dock gets a bare PATH without
/// the user's shell setup, so this adds the PATH their login shell sets up
/// and the folders the installers use, after the inherited PATH.
fn search_path() -> Vec<PathBuf> {
    static DIRS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    DIRS.get_or_init(|| {
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        dirs.extend(login_shell_path());
        dirs.extend(install_dirs());
        let mut seen = std::collections::HashSet::new();
        dirs.retain(|d| !d.as_os_str().is_empty() && seen.insert(d.clone()));
        dirs
    })
    .clone()
}

/// The PATH for `claude`'s own run: its folder (and, for a link, the real
/// one) first, so a `node` installed next to it is found, then the
/// [search path](search_path).
fn run_path(bin: &std::path::Path) -> Option<std::ffi::OsString> {
    let real = std::fs::canonicalize(bin).ok().and_then(|p| p.parent().map(PathBuf::from));
    let dirs = bin.parent().map(PathBuf::from).into_iter().chain(real).chain(search_path());
    std::env::join_paths(dirs).ok()
}

/// The folders Claude Code and Node are usually installed in.
fn install_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = crate::paths::user_home() {
        for d in [".local/bin", ".claude/local", ".npm-global/bin", ".bun/bin", ".volta/bin", ".yarn/bin", "bin", "Library/pnpm", ".local/share/pnpm"] {
            dirs.push(home.join(d));
        }
        // Node version managers keep one folder per version; take the newest.
        for root in [".nvm/versions/node", ".local/share/fnm/node-versions", "Library/Application Support/fnm/node-versions"] {
            let Ok(entries) = std::fs::read_dir(home.join(root)) else { continue };
            let mut versions: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            versions.sort();
            for v in versions.into_iter().rev() {
                dirs.push(v.join("bin"));
                dirs.push(v.join("installation/bin"));
            }
        }
    }
    if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            dirs.push(PathBuf::from(appdata).join("npm"));
        }
    } else {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    dirs
}

/// The PATH the user's login shell sets up, on macOS, where apps opened from
/// the Finder do not inherit it. Gives up after a few seconds rather than
/// hang on an unusual shell setup.
fn login_shell_path() -> Vec<PathBuf> {
    if !cfg!(target_os = "macos") {
        return vec![];
    }
    let shell = std::env::var_os("SHELL").filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into());
    const MARK: &str = "__PLONIX_PATH__";
    let Ok(mut child) = std::process::Command::new(shell)
        .args(["-ilc", &format!("printf '{MARK}%s{MARK}' \"$PATH\"")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return vec![];
    };
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return vec![];
            }
        }
    }
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = std::io::Read::read_to_string(&mut stdout, &mut out);
    }
    out.split(MARK).nth(1).map(|p| std::env::split_paths(p).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_is_found_outside_the_inherited_path() {
        let dir = std::env::temp_dir().join(format!("plonix-find-{}", std::process::id()));
        let bin = dir.join(if cfg!(windows) { "claude.cmd" } else { "claude" });
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&bin, "").unwrap();
        assert_eq!(find_in(&[dir.join("missing"), dir.clone()], "claude"), Some(bin.clone()));
        assert_eq!(find_in(&[dir.join("missing")], "claude"), None);
        assert!(std::env::split_paths(&run_path(&bin).unwrap()).next() == Some(dir.clone()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn friendly_tool_names_read_nicely() {
        assert_eq!(friendly_tool("mcp__plonix__traffic"), "Looked at traffic");
        assert_eq!(friendly_tool("mcp__plonix__scope_suggest"), "Looked at scope suggest");
        assert!(is_plonix_tool("mcp__plonix__status") && !is_plonix_tool("ToolSearch"));
    }

    #[test]
    fn not_signed_in_is_detected() {
        let msg = error_text("Error: Please log in with `claude`", &Ok(fake_status()));
        assert!(msg.contains("not signed in"));
    }

    #[test]
    fn stderr_is_summarized() {
        let msg = error_text("warming up\nsomething broke", &Ok(fake_status()));
        assert!(msg.contains("something broke") && !msg.contains("warming up"));
    }

    fn fake_status() -> std::process::ExitStatus {
        // A non-success status; the value is irrelevant to these tests.
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(windows)]
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(1)
    }

    #[test]
    fn parses_assistant_text_and_tools() {
        let run = std::sync::Arc::new(Mutex::new(Run::new(0)));
        on_line(&run, r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hi"},{"type":"tool_use","name":"mcp__plonix__hosts"}]}}"#);
        on_line(&run, r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__plonix__propose_bench_edit","input":{}}]}}"#);
        on_line(&run, r#"{"type":"result","subtype":"success","session_id":"abc123"}"#);
        let r = run.lock().unwrap();
        assert_eq!(r.events.len(), 3);
        assert!(matches!(r.events[2].kind, Kind::Proposal));
        assert_eq!(r.session_id.as_deref(), Some("abc123"));
    }

    #[test]
    fn tracks_progress_from_the_stream() {
        let run = std::sync::Arc::new(Mutex::new(Run::new(0)));
        let step = || run.lock().unwrap().progress.view();
        assert_eq!(step().step, "Starting Claude Code");
        on_line(&run, r#"{"type":"system","subtype":"init"}"#);
        on_line(&run, r#"{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":2,"cache_read_input_tokens":30000,"cache_creation_input_tokens":8000,"output_tokens":1}}}}"#);
        assert_eq!(step().tokens_in, 38002);
        on_line(&run, r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking"}}}"#);
        assert_eq!(step().step, "Thinking");
        on_line(&run, r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"0123456789abcdef0123456789abcdef"}}}"#);
        assert_eq!(step().tokens_out, 8);
        assert!(step().draft.is_empty(), "thinking is not part of the answer");
        on_line(&run, r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","name":"mcp__plonix__traffic"}}}"#);
        assert_eq!(step().step, "Looking at traffic");
        on_line(&run, r#"{"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":40}}}"#);
        on_line(&run, r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"..."}]}}"#);
        assert_eq!(step().step, "Reading traffic");
        on_line(&run, r#"{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":900,"cache_read_input_tokens":38000,"output_tokens":1}}}}"#);
        on_line(&run, r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text"}}}"#);
        on_line(&run, r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"The login "}}}"#);
        let v = step();
        assert_eq!((v.step.as_str(), v.tokens_in, v.tokens_out, v.draft.as_str()), ("Writing the answer", 38900, 43, "The login "));
        on_line(&run, r#"{"type":"assistant","message":{"content":[{"type":"text","text":"The login form has no rate limit."}]}}"#);
        assert!(step().draft.is_empty(), "the finished text replaces the draft");
        on_line(&run, r#"{"type":"result","subtype":"success","session_id":"s","usage":{"output_tokens":60}}"#);
        assert_eq!(step().tokens_out, 60);
        // Both calls read their whole context: 38002 + 38900, plus what was written.
        assert_eq!(step().tokens_used, 38002 + 38900 + 60);
    }

    #[test]
    fn each_call_is_counted_once() {
        let run = std::sync::Arc::new(Mutex::new(Run::new(0)));
        let start = r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1","usage":{"input_tokens":5,"cache_read_input_tokens":20000,"output_tokens":1}}}}"#;
        on_line(&run, start);
        // The same call, reported again as each of its blocks lands.
        on_line(&run, r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":5,"cache_read_input_tokens":20000,"output_tokens":9},"content":[{"type":"text","text":"a"}]}}"#);
        on_line(&run, r#"{"type":"assistant","message":{"id":"m2","usage":{"input_tokens":5,"cache_read_input_tokens":25000,"output_tokens":9},"content":[{"type":"text","text":"b"}]}}"#);
        let p = &run.lock().unwrap().progress;
        assert_eq!((p.in_total, p.first_in, p.tokens_in), (45010, 20005, 25005));
    }

    #[test]
    fn the_final_tally_covers_every_call() {
        let run = std::sync::Arc::new(Mutex::new(Run::new(0)));
        on_line(&run, r#"{"type":"result","subtype":"success","usage":{"input_tokens":5,"cache_creation_input_tokens":12902,"cache_read_input_tokens":124309,"output_tokens":1604}}"#);
        assert_eq!(run.lock().unwrap().progress.view().tokens_used, 5 + 12902 + 124309 + 1604);
    }

    #[test]
    fn a_run_stops_at_its_limit() {
        let run = std::sync::Arc::new(Mutex::new(Run::new(0)));
        run.lock().unwrap().limit = Some((50_000, "out of tokens".into()));
        let call = |id: &str, ctx: u64| format!(r#"{{"type":"stream_event","event":{{"type":"message_start","message":{{"id":"{id}","usage":{{"input_tokens":{ctx},"output_tokens":1}}}}}}}}"#);
        assert_eq!(on_line(&run, &call("m1", 20_000)), None);
        // Another call of at least 20k would go past 50k: stop before it starts.
        assert_eq!(on_line(&run, r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"..."}]}}"#), None, "20k + 20k fits");
        assert_eq!(on_line(&run, &call("m2", 26_000)), None);
        assert_eq!(on_line(&run, r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"..."}]}}"#).as_deref(), Some("out of tokens"));
        // And a call that lands past it stops the run too.
        let over = std::sync::Arc::new(Mutex::new(Run::new(1)));
        over.lock().unwrap().limit = Some((10_000, "out".into()));
        assert_eq!(on_line(&over, &call("m1", 12_000)).as_deref(), Some("out"));
        // A run without a limit is never stopped for tokens.
        let free = std::sync::Arc::new(Mutex::new(Run::new(2)));
        assert_eq!(on_line(&free, &call("m1", 900_000)), None);
    }

    #[cfg(unix)]
    #[test]
    fn connecting_claude_registers_this_program() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("plonix-connect-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("calls.txt");
        let bin = dir.join("claude");
        std::fs::write(&bin, format!("#!/bin/sh\necho \"$*\" >> '{}'\n", log.display())).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: tests that read PLONIX_CLAUDE do not run in this binary's other tests.
        unsafe { std::env::set_var("PLONIX_CLAUDE", &bin) };
        let home = Home::resolve(Some(&dir.join("home"))).unwrap();
        let exe = connect_claude(&home).unwrap();
        unsafe { std::env::remove_var("PLONIX_CLAUDE") };
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(calls.contains("mcp remove --scope user plonix"), "{calls}");
        let add = calls.lines().find(|l| l.starts_with("mcp add-json --scope user plonix ")).expect("added");
        let cfg: Value = serde_json::from_str(add.trim_start_matches("mcp add-json --scope user plonix ")).unwrap();
        assert_eq!(cfg["command"], json!(exe));
        assert_eq!(cfg["args"], json!(["mcp"]));
        assert!(cfg["env"]["PLONIX_HOME"].is_string());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn every_run_is_kept_on_the_open_project() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("plonix-frame-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("args.txt");
        let bin = dir.join("claude");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --help ]; then echo '--append-system-prompt --setting-sources --include-partial-messages'; exit 0; fi\nfor a in \"$@\"; do echo \"$a\"; done > '{}'\n",
            log.display()
        );
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let run = std::sync::Arc::new(Mutex::new(Run::new(0)));
        drive(bin, json!({}), dir.clone(), "What next?".into(), None, FRAME, run).await;
        let args: Vec<String> = std::fs::read_to_string(&log).unwrap().lines().map(String::from).collect();
        let after = |flag: &str| args.iter().position(|a| a == flag).map(|i| args[i + 1].clone());
        assert!(after("--append-system-prompt").is_some_and(|f| f.starts_with("You are running inside Plonix")), "{args:?}");
        assert_eq!(after("--setting-sources").as_deref(), Some(""), "{args:?}");
        assert_eq!(after("-p").as_deref(), Some("What next?"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_ends_the_whole_process_tree() {
        // A wrapper that starts a child of its own, like `claude` behind a script.
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 300 & wait"]).kill_on_drop(true);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id().unwrap();
        let grandchild = || {
            let out = std::process::Command::new("pgrep").args(["-P", &pid.to_string()]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).split_whitespace().next().map(str::to_string)
        };
        let mut sleeper = None;
        for _ in 0..50 {
            sleeper = grandchild();
            if sleeper.is_some() {
                break;
            }
            tokio::time::sleep(tokio::time::Duration::from_millis(20)).await;
        }
        let sleeper = sleeper.expect("the wrapper started its child");
        kill_tree(pid);
        let _ = child.wait().await;
        let mut gone = false;
        for _ in 0..50 {
            // Gone, or a zombie waiting for whoever took it in to reap it.
            let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", &sleeper]).output().unwrap();
            let stat = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let alive = !stat.is_empty() && !stat.starts_with('Z');
            if !alive {
                gone = true;
                break;
            }
            tokio::time::sleep(tokio::time::Duration::from_millis(20)).await;
        }
        assert!(gone, "the child the wrapper started was ended too");
    }
}
