//! X10: the Assistant on the user's own subscription, through an official
//! agent CLI run as a subprocess (Claude Code, Codex CLI, GitHub Copilot
//! CLI, Gemini CLI). The CLI holds the login: DBreak never reads, stores,
//! copies, logs or forwards its OAuth token, API key or cookies, and never
//! sets one in the child's environment ([`process::child_env`]).
//!
//! The CLI runs its own agent loop. Its only tools are DBreak's, served by
//! a per-run MCP server on `127.0.0.1` (a random port and a random bearer
//! secret, started by the app; see `dbreak-mcp`'s `HttpServer::start_agent`),
//! so AI privacy, the access mode, read-only sessions and `propose_change`
//! are enforced in the one MCP tool layer, the same as for the in-app agent.
//! The CLI's built-in tools (shell, files, web) are switched off where the
//! CLI allows it.
//!
//! One file per CLI: how to start it ([`Plan`]) and how to read its
//! stream ([`StreamParser`]) into [`CliEv`]s, which [`AgentCli`] turns into
//! the chat's [`AiEvent`]s (text, tool cards, notes, usage).

pub mod claude_code;
pub mod codex;
pub mod copilot;
pub mod detect;
pub mod gemini;
pub mod process;

use crate::ai::AiResult;
use std::any::Any;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::agent::{ShownRows, ToolOutput};
use super::{AiEvent, AiProvider, ChatFuture, ChatRequest, Role, Usage};

/// The MCP server name the CLIs see (tools become `mcp__dbreak__…` etc.).
pub const SERVER_NAME: &str = "dbreak";
/// Default time one question may take.
pub const DEFAULT_TIMEOUT_S: u64 = 300;

/// Which CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CliKind {
    #[default]
    ClaudeCode,
    Codex,
    Copilot,
    /// Gemini CLI (Antigravity's CLI is not driven yet). Off by default:
    /// using a consumer Google login from another app is a grey area.
    Gemini,
}

impl CliKind {
    pub const ALL: [CliKind; 4] = [
        CliKind::ClaudeCode,
        CliKind::Codex,
        CliKind::Copilot,
        CliKind::Gemini,
    ];

    /// Settings key.
    pub fn id(self) -> &'static str {
        match self {
            CliKind::ClaudeCode => "claude-code",
            CliKind::Codex => "codex",
            CliKind::Copilot => "copilot",
            CliKind::Gemini => "gemini",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CliKind::ClaudeCode => "Claude Code",
            CliKind::Codex => "Codex CLI",
            CliKind::Copilot => "GitHub Copilot CLI",
            CliKind::Gemini => "Gemini CLI",
        }
    }

    /// Program names looked for on PATH.
    pub fn programs(self) -> &'static [&'static str] {
        match self {
            CliKind::ClaudeCode => &["claude"],
            CliKind::Codex => &["codex"],
            CliKind::Copilot => &["copilot"],
            CliKind::Gemini => &["gemini"],
        }
    }

    /// What "Log in in Terminal" types (never runs).
    pub fn login_command(self) -> &'static str {
        match self {
            CliKind::ClaudeCode => "claude auth login",
            CliKind::Codex => "codex login",
            // Interactive; then `/login` inside it.
            CliKind::Copilot => "copilot",
            // Interactive; pick "Login with Google".
            CliKind::Gemini => "gemini",
        }
    }

    pub fn install_hint(self) -> &'static str {
        match self {
            CliKind::ClaudeCode => "https://code.claude.com/docs/en/setup",
            CliKind::Codex => "npm i -g @openai/codex (or brew install codex)",
            CliKind::Copilot => "npm i -g @github/copilot",
            CliKind::Gemini => "npm i -g @google/gemini-cli (or brew install gemini-cli)",
        }
    }

    /// Where the vendor says what a subscription login may be used for.
    pub fn policy_url(self) -> &'static str {
        match self {
            CliKind::ClaudeCode => "code.claude.com/docs/en/legal-and-compliance",
            CliKind::Codex => "developers.openai.com/codex/auth",
            CliKind::Copilot => "github.blog: Copilot SDK generally available (2026-06-02)",
            CliKind::Gemini => "geminicli.com: Terms of Service and Privacy Notice",
        }
    }

    /// Needs an explicit opt-in in Settings → AI.
    pub fn off_by_default(self) -> bool {
        self == CliKind::Gemini
    }
}

/// The per-run MCP endpoint the CLI is pointed at.
#[derive(Clone, PartialEq, Eq)]
pub struct McpEndpoint {
    pub url: String,
    /// Random, per run; sent as `Authorization: Bearer …`.
    pub bearer: String,
}

// Review S23: never print the bearer (logs, panics, debug output).
impl std::fmt::Debug for McpEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpEndpoint")
            .field("url", &self.url)
            .field("bearer", &"<redacted>")
            .finish()
    }
}

/// One tool call as DBreak's MCP server ran it: the full output (with the
/// rows the card shows the user even when they were withheld from the
/// model). The tool card prefers it to what the CLI echoes.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolRecord {
    pub name: String,
    pub input: Value,
    pub out: ToolOutput,
}

/// What a CLI's stream says, independent of the CLI.
#[derive(Debug, Clone, PartialEq)]
pub enum CliEv {
    Text(String),
    ToolStart {
        id: String,
        name: String,
        input: Value,
    },
    ToolEnd {
        id: String,
        text: String,
        is_error: bool,
    },
    Note(String),
    Usage(Usage),
    /// The whole answer, when nothing was streamed before it.
    Final(String),
    Error(String),
}

/// Reads one CLI's stdout, line by line.
pub trait StreamParser {
    fn line(&mut self, line: &str, out: &mut Vec<CliEv>);
}

/// How to start one run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub args: Vec<String>,
    /// Added to the minimal environment.
    pub env: Vec<(String, String)>,
    /// Written (0600) under the run folder before the start: (relative path, text).
    pub files: Vec<(PathBuf, String)>,
    pub stdin: Option<String>,
    /// Working folder inside the run folder (relative), "" = the run folder.
    pub cwd: PathBuf,
}

/// What a [`Plan`] is built from.
pub struct PlanIn<'a> {
    pub prompt: &'a str,
    pub mcp: Option<&'a McpEndpoint>,
    pub max_turns: usize,
    pub dir: &'a Path,
}

/// The tools a CLI is told about (and the only ones DBreak serves it).
pub const TOOL_NOTE: &str = "Your only tools are those of the `dbreak` MCP server \
(list_tables, describe_table, run_query, explain, get_erd, propose_change). They are bound to \
the user's current data source: never pass a `source`. run_query and explain take ONE read-only \
statement. You cannot change anything: SQL meant for the user goes in ```sql blocks, and changes \
go through propose_change, which the user reviews in DBreak. Do not use any other tool, shell, \
file or web access.";

pub const NO_TOOL_NOTE: &str = "You have no tools in this run (DBreak did not give any): answer \
from the context above only.";

/// The whole request as one prompt: DBreak's system text and context,
/// the tool note, then the conversation. Pure.
pub fn prompt(req: &ChatRequest, tools: bool) -> String {
    let mut s = String::new();
    s.push_str(req.system.trim());
    s.push_str("\n\n");
    s.push_str(if tools { TOOL_NOTE } else { NO_TOOL_NOTE });
    let n = req.turns.len();
    if n > 1 {
        s.push_str("\n\n--- conversation so far ---\n");
        for t in &req.turns[..n - 1] {
            let who = match t.role {
                Role::User => "User",
                Role::Assistant => "Assistant",
            };
            s.push_str(&format!("\n{who}: {}\n", t.text.trim()));
        }
    }
    if let Some(last) = req.turns.last() {
        s.push_str("\n\n--- the user's question ---\n");
        s.push_str(last.text.trim());
        s.push('\n');
    }
    s
}

/// `mcp__dbreak__run_query`, `dbreak__run_query`, `dbreak-run_query`,
/// `dbreak/run_query` → `run_query`. Pure.
pub fn tool_name(raw: &str) -> String {
    for p in [
        "mcp__dbreak__",
        "dbreak__",
        "dbreak-",
        "dbreak/",
        "dbreak.",
        "dbreak_",
    ] {
        if let Some(r) = raw.strip_prefix(p) {
            return r.to_owned();
        }
    }
    raw.to_owned()
}

fn clip(s: &str, n: usize) -> String {
    let one = s.lines().next().unwrap_or_default().trim();
    if one.chars().count() <= n {
        one.to_owned()
    } else {
        format!("{}…", one.chars().take(n).collect::<String>())
    }
}

/// A tool card from the text the CLI echoed (no record from the server:
/// demo runs, or a CLI that called something else). Pure.
pub fn output_from_text(name: &str, text: &str, is_error: bool) -> ToolOutput {
    if is_error {
        return ToolOutput {
            for_model: text.to_owned(),
            is_error: true,
            summary: clip(text, 160),
            ..Default::default()
        };
    }
    let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let withheld = v["rows_withheld"].as_bool().unwrap_or(false);
    let shown = v["rows"].as_array().map(|rows| ShownRows {
        columns: v["columns"]
            .as_array()
            .map(|cs| {
                cs.iter()
                    .map(|c| {
                        c["name"]
                            .as_str()
                            .or(c.as_str())
                            .unwrap_or_default()
                            .to_owned()
                    })
                    .collect()
            })
            .unwrap_or_default(),
        rows: rows
            .iter()
            .map(|r| {
                r.as_array()
                    .map(|cells| {
                        cells
                            .iter()
                            .map(|c| match c {
                                Value::Null => None,
                                Value::String(s) => Some(s.clone()),
                                o => Some(o.to_string()),
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .collect(),
    });
    let summary = if let Some(s) = &shown {
        format!(
            "{} row{}",
            s.rows.len(),
            if s.rows.len() == 1 { "" } else { "s" }
        )
    } else if withheld {
        "rows withheld (privacy)".to_owned()
    } else if let (Some(n), Some(cols)) = (v["name"].as_str(), v["columns"].as_array()) {
        let schema = v["schema"]
            .as_str()
            .map(|s| format!("{s}."))
            .unwrap_or_default();
        format!(
            "{schema}{n}: {} column{}",
            cols.len(),
            if cols.len() == 1 { "" } else { "s" }
        )
    } else if let Some(a) = v.as_array() {
        let what = if name == "list_tables" {
            "table"
        } else {
            "item"
        };
        format!("{} {what}{}", a.len(), if a.len() == 1 { "" } else { "s" })
    } else {
        clip(text, 80)
    };
    ToolOutput {
        for_model: text.to_owned(),
        is_error: false,
        summary,
        shown,
        withheld,
    }
}

/// The CLI's text names a missing or expired login. Pure.
pub fn looks_like_auth_error(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    [
        "not logged in",
        "please run /login",
        "run /login",
        "please log in",
        "login required",
        "not authenticated",
        "unauthenticated",
        "invalid api key",
        "authentication_error",
        "authentication failed",
        "token has expired",
        "token expired",
        "codex login",
    ]
    .iter()
    .any(|w| low.contains(w))
}

/// The Assistant provider for one CLI.
pub struct AgentCli {
    pub kind: CliKind,
    pub program: PathBuf,
    /// DBreak's tools for this run; `None` = a plain chat.
    pub mcp: Option<McpEndpoint>,
    pub max_turns: usize,
    pub timeout: Duration,
    /// Full tool outputs from the per-run MCP server.
    pub records: Mutex<Option<Receiver<ToolRecord>>>,
    /// Lives as long as the run (the per-run MCP server): dropped when the
    /// job thread ends, so no listener outlives the answer.
    pub keep_alive: Mutex<Option<Box<dyn Any + Send>>>,
    /// Where run folders go (default: the system temp folder).
    pub scratch: Option<PathBuf>,
}

impl AgentCli {
    pub fn new(kind: CliKind, program: PathBuf) -> Self {
        Self {
            kind,
            program,
            mcp: None,
            max_turns: super::agent::MAX_ROUNDS,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_S),
            records: Mutex::new(None),
            keep_alive: Mutex::new(None),
            scratch: None,
        }
    }

    /// Give the CLI DBreak's tools at `mcp`; `records` carries the full
    /// outputs, `keep` (the server) is dropped with the provider.
    pub fn with_tools(
        mut self,
        mcp: McpEndpoint,
        records: Receiver<ToolRecord>,
        keep: Box<dyn Any + Send>,
    ) -> Self {
        self.mcp = Some(mcp);
        self.records = Mutex::new(Some(records));
        self.keep_alive = Mutex::new(Some(keep));
        self
    }

    fn plan(&self, input: &PlanIn<'_>) -> Plan {
        match self.kind {
            CliKind::ClaudeCode => claude_code::plan(input),
            CliKind::Codex => codex::plan(input),
            CliKind::Copilot => copilot::plan(input),
            CliKind::Gemini => gemini::plan(input),
        }
    }

    fn parser(&self) -> Box<dyn StreamParser> {
        match self.kind {
            CliKind::ClaudeCode => Box::<claude_code::Parser>::default(),
            CliKind::Codex => Box::<codex::Parser>::default(),
            CliKind::Copilot => Box::<copilot::Parser>::default(),
            CliKind::Gemini => Box::<gemini::Parser>::default(),
        }
    }

    /// A fresh, private run folder.
    fn run_dir(&self) -> AiResult<RunDir> {
        static N: AtomicU64 = AtomicU64::new(0);
        let base = self.scratch.clone().unwrap_or_else(std::env::temp_dir);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let dir = base.join(format!(
            "dbreak-agent-{}-{stamp}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        b.create(&dir)
            .map_err(|e| format!("agent CLI: scratch folder: {e}"))?;
        Ok(RunDir(dir))
    }

    /// The run, blocking (the job thread calls it).
    pub fn run_blocking(
        &self,
        req: &ChatRequest,
        on: &(dyn Fn(AiEvent) + Send + Sync),
        cancel: &AtomicBool,
    ) -> AiResult<Usage> {
        let dir = self.run_dir()?;
        let text = prompt(req, self.mcp.is_some());
        let plan = self.plan(&PlanIn {
            prompt: &text,
            mcp: self.mcp.as_ref(),
            max_turns: self.max_turns,
            dir: &dir.0,
        });
        for (rel, body) in &plan.files {
            write_private(&dir.0.join(rel), body)?;
        }
        let extra: Vec<PathBuf> = self
            .program
            .parent()
            .map(Path::to_path_buf)
            .into_iter()
            .collect();
        let spawn = process::Spawn {
            program: self.program.clone(),
            args: plan.args.clone(),
            env: process::child_env(std::env::vars_os(), &extra, &plan.env),
            cwd: dir.0.join(&plan.cwd),
            stdin: plan.stdin.clone(),
        };
        let mut parser = self.parser();
        let mut state = RunState::default();
        let records = self.records.lock().ok().and_then(|mut r| r.take());
        let exit = process::run(&spawn, self.timeout, cancel, |line| {
            let mut evs = Vec::new();
            parser.line(line, &mut evs);
            for e in evs {
                state.apply(e, on, records.as_ref());
            }
        });
        // Tool cards still open get an end.
        for (id, (name, _, t0)) in std::mem::take(&mut state.open) {
            on(AiEvent::ToolEnd {
                id,
                ms: t0.elapsed().as_millis(),
                out: ToolOutput::error(format!("{name}: no result from the CLI")),
            });
        }
        drop(dir);
        let label = self.kind.label();
        match exit? {
            process::Exit::Cancelled => {
                on(AiEvent::Note("stopped".into()));
                Ok(state.usage)
            }
            process::Exit::TimedOut => Err(format!(
                "{label} did not finish within {} s (Settings → AI → Timeout); stopped it",
                self.timeout.as_secs()
            )
            .into()),
            process::Exit::Done {
                success, stderr, ..
            } => {
                let tail = process::stderr_tail(&stderr);
                let err = state.error.clone();
                let auth = err.as_deref().is_some_and(looks_like_auth_error)
                    || (!success && looks_like_auth_error(&String::from_utf8_lossy(&stderr)));
                if auth {
                    return Err(format!(
                        "{label} is not logged in (or its login expired): Settings → AI → Log in in \
                         Terminal, or run `{}` in a terminal. DBreak never sees that login.",
                        self.kind.login_command()
                    ).into());
                }
                if let Some(e) = err {
                    return Err(format!("{label}: {}", clip(&e, 400)).into());
                }
                if !success {
                    return Err(if tail.is_empty() {
                        format!("{label} ended with an error and printed nothing")
                    } else {
                        format!("{label} ended with an error: {tail}")
                    }
                    .into());
                }
                if !state.any_text {
                    on(AiEvent::Note(format!("{label} sent no answer text")));
                }
                Ok(state.usage)
            }
        }
    }
}

/// Removed (with what the CLI got) when the run ends.
struct RunDir(PathBuf);

impl Drop for RunDir {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            tracing::debug!("agent CLI: remove the scratch folder: {e}");
        }
    }
}

fn write_private(path: &Path, body: &str) -> AiResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("agent CLI: {e}"))?;
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path).map_err(|e| format!("agent CLI: {e}"))?;
    std::io::Write::write_all(&mut f, body.as_bytes()).map_err(|e| format!("agent CLI: {e}").into())
}

/// Events → chat, with the tool cards matched to the server's records.
#[derive(Default)]
struct RunState {
    open: HashMap<String, (String, Value, Instant)>,
    pending: Vec<ToolRecord>,
    usage: Usage,
    any_text: bool,
    error: Option<String>,
}

fn without_source(v: &Value) -> Value {
    let mut v = v.clone();
    if let Some(m) = v.as_object_mut() {
        m.remove("source");
    }
    v
}

impl RunState {
    fn record(
        &mut self,
        name: &str,
        input: &Value,
        rx: Option<&Receiver<ToolRecord>>,
    ) -> Option<ToolOutput> {
        if let Some(rx) = rx {
            self.pending.extend(rx.try_iter());
        }
        let want = without_source(input);
        let i = self
            .pending
            .iter()
            .position(|r| r.name == name && without_source(&r.input) == want)
            .or_else(|| self.pending.iter().position(|r| r.name == name))?;
        Some(self.pending.remove(i).out)
    }

    fn apply(
        &mut self,
        e: CliEv,
        on: &(dyn Fn(AiEvent) + Send + Sync),
        rx: Option<&Receiver<ToolRecord>>,
    ) {
        match e {
            CliEv::Text(t) => {
                if !t.is_empty() {
                    self.any_text = true;
                    on(AiEvent::Delta(t));
                }
            }
            CliEv::Final(t) => {
                if !self.any_text && !t.trim().is_empty() {
                    self.any_text = true;
                    on(AiEvent::Delta(t));
                }
            }
            CliEv::ToolStart { id, name, input } => {
                let name = tool_name(&name);
                self.open
                    .insert(id.clone(), (name.clone(), input.clone(), Instant::now()));
                on(AiEvent::ToolStart { id, name, input });
            }
            CliEv::ToolEnd { id, text, is_error } => {
                let Some((name, input, t0)) = self.open.remove(&id) else {
                    return;
                };
                let out = self
                    .record(&name, &input, rx)
                    .unwrap_or_else(|| output_from_text(&name, &text, is_error));
                on(AiEvent::ToolEnd {
                    id,
                    ms: t0.elapsed().as_millis(),
                    out,
                });
            }
            CliEv::Note(n) => on(AiEvent::Note(n)),
            CliEv::Usage(u) => {
                self.usage.input_tokens += u.input_tokens;
                self.usage.output_tokens += u.output_tokens;
            }
            CliEv::Error(e) => {
                if self.error.is_none() {
                    self.error = Some(e);
                }
            }
        }
    }
}

impl AiProvider for AgentCli {
    fn label(&self) -> String {
        format!("{} · subscription", self.kind.label())
    }

    fn stream<'a>(
        &'a self,
        req: &'a ChatRequest,
        on: &'a (dyn Fn(AiEvent) + Send + Sync),
        cancel: &'a AtomicBool,
    ) -> ChatFuture<'a> {
        // The job thread is ours alone: blocking here is fine.
        Box::pin(async move { self.run_blocking(req, on, cancel) })
    }

    /// The CLI runs the agent loop itself (with DBreak's tools over MCP);
    /// DBreak's own loop is not used.
    fn tools(&self) -> Option<bool> {
        Some(false)
    }
}

/// A recorded stream for tests and the `assistant-cli` demo.
pub fn fixture(kind: CliKind) -> &'static str {
    match kind {
        CliKind::ClaudeCode => include_str!("../../../tests/fixtures/claude-code-stream.jsonl"),
        CliKind::Codex => include_str!("../../../tests/fixtures/codex-exec.jsonl"),
        CliKind::Copilot => include_str!("../../../tests/fixtures/copilot-json.jsonl"),
        CliKind::Gemini => include_str!("../../../tests/fixtures/gemini-stream.jsonl"),
    }
}

/// Parse a whole recorded stream (tests, demo). Pure.
pub fn parse_all(kind: CliKind, text: &str) -> Vec<CliEv> {
    let cli = AgentCli::new(kind, PathBuf::new());
    let mut p = cli.parser();
    let mut out = Vec::new();
    for l in text.lines() {
        p.line(l, &mut out);
    }
    out
}

#[cfg(test)]
mod tests;
