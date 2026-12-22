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

use dbreak_core::text;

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

    /// Everything DBreak knows about this CLI (review S15: one table).
    pub fn spec(self) -> &'static CliSpec {
        // `SPECS` is in declaration order (a test checks it).
        &SPECS[self as usize]
    }

    /// Settings key.
    pub fn id(self) -> &'static str {
        self.spec().id
    }

    pub fn label(self) -> &'static str {
        self.spec().label
    }

    /// Program names looked for on PATH.
    pub fn programs(self) -> &'static [&'static str] {
        self.spec().programs
    }

    /// What "Log in in Terminal" types (never runs).
    pub fn login_command(self) -> &'static str {
        self.spec().login_command
    }

    pub fn install_hint(self) -> &'static str {
        self.spec().install_hint
    }

    /// Where the vendor says what a subscription login may be used for.
    pub fn policy_url(self) -> &'static str {
        self.spec().policy_url
    }

    /// Needs an explicit opt-in in Settings → AI.
    pub fn config_env(self) -> &'static str {
        self.spec().config_env
    }

    pub fn model_hints(self) -> &'static [&'static str] {
        self.spec().model_hints
    }

    pub fn off_by_default(self) -> bool {
        self.spec().off_by_default
    }
}

/// How a CLI's login state is asked (never by reading its files).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginCheck {
    /// `claude auth status --json`-style: these args, then only `loggedIn`
    /// and `authMethod` of the JSON reply.
    ClaudeJson(&'static [&'static str]),
    /// These args; only the exit status counts.
    ExitStatus(&'static [&'static str]),
    /// No status command: the first question's auth error tells.
    None,
}

/// How a CLI's MCP config names DBreak's per-run HTTP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpShape {
    /// `{"type": "http", "url": …, "headers": …}` (Claude Code, Copilot).
    TypeHttp,
    /// `{"httpUrl": …, "headers": …}` (Gemini CLI).
    HttpUrl,
    /// Passed as `-c` flags, not a JSON file (Codex).
    Flags,
}

/// One row of [`SPECS`].
pub struct CliSpec {
    pub kind: CliKind,
    /// Settings key.
    pub id: &'static str,
    pub label: &'static str,
    /// Program names looked for on PATH and in the common install folders.
    pub programs: &'static [&'static str],
    /// What "Log in in Terminal" types (never runs).
    pub login_command: &'static str,
    pub install_hint: &'static str,
    /// Where the vendor says what a subscription login may be used for.
    pub policy_url: &'static str,
    /// Needs an explicit opt-in in Settings → AI.
    pub off_by_default: bool,
    pub login: LoginCheck,
    /// The variable naming the CLI's own config folder (where its login
    /// lives). Settings → AI can set it per CLI, so DBreak uses the same
    /// login as a terminal that sets it; DBreak never looks inside.
    pub config_env: &'static str,
    /// `--model` values offered in the pickers (any other can be typed;
    /// empty = the CLI's own default).
    pub model_hints: &'static [&'static str],
    pub mcp: McpShape,
    /// Extra keys of DBreak's server entry in the MCP config, after the
    /// shape's own (`url` / `headers`).
    pub mcp_extra: fn() -> Vec<(&'static str, Value)>,
    /// How to start it for one question.
    pub plan: fn(&PlanIn<'_>) -> Plan,
    /// A fresh reader of its output stream.
    pub parser: fn() -> Box<dyn StreamParser>,
}

/// The four CLIs, in [`CliKind::ALL`] order.
pub static SPECS: [CliSpec; 4] = [
    CliSpec {
        kind: CliKind::ClaudeCode,
        id: "claude-code",
        label: "Claude Code",
        programs: &["claude"],
        login_command: "claude auth login",
        install_hint: "https://code.claude.com/docs/en/setup",
        policy_url: "code.claude.com/docs/en/legal-and-compliance",
        off_by_default: false,
        login: LoginCheck::ClaudeJson(&["auth", "status", "--json"]),
        config_env: "CLAUDE_CONFIG_DIR",
        model_hints: &["sonnet", "opus", "haiku", "fable"],
        mcp: McpShape::TypeHttp,
        mcp_extra: Vec::new,
        plan: claude_code::plan,
        parser: || Box::<claude_code::Parser>::default(),
    },
    CliSpec {
        kind: CliKind::Codex,
        id: "codex",
        label: "Codex CLI",
        programs: &["codex"],
        login_command: "codex login",
        install_hint: "npm i -g @openai/codex (or brew install codex)",
        policy_url: "developers.openai.com/codex/auth",
        off_by_default: false,
        login: LoginCheck::ExitStatus(&["login", "status"]),
        config_env: "CODEX_HOME",
        model_hints: &[],
        mcp: McpShape::Flags,
        mcp_extra: Vec::new,
        plan: codex::plan,
        parser: || Box::<codex::Parser>::default(),
    },
    CliSpec {
        kind: CliKind::Copilot,
        id: "copilot",
        label: "GitHub Copilot CLI",
        programs: &["copilot"],
        // Interactive; then `/login` inside it.
        login_command: "copilot",
        install_hint: "npm i -g @github/copilot",
        policy_url: "github.blog: Copilot SDK generally available (2026-06-02)",
        off_by_default: false,
        login: LoginCheck::None,
        config_env: "COPILOT_HOME",
        model_hints: &[],
        mcp: McpShape::TypeHttp,
        mcp_extra: || vec![("tools", serde_json::json!(["*"]))],
        plan: copilot::plan,
        parser: || Box::<copilot::Parser>::default(),
    },
    CliSpec {
        kind: CliKind::Gemini,
        id: "gemini",
        label: "Gemini CLI",
        programs: &["gemini"],
        // Interactive; pick "Login with Google".
        login_command: "gemini",
        install_hint: "npm i -g @google/gemini-cli (or brew install gemini-cli)",
        policy_url: "geminicli.com: Terms of Service and Privacy Notice",
        // Using a consumer Google login from another app is a grey area.
        off_by_default: true,
        login: LoginCheck::None,
        config_env: "GEMINI_CLI_HOME",
        model_hints: &[],
        mcp: McpShape::HttpUrl,
        mcp_extra: || {
            vec![
                ("trust", Value::Bool(true)),
                ("timeout", serde_json::json!(60000)),
            ]
        },
        plan: gemini::plan,
        parser: || Box::<gemini::Parser>::default(),
    },
];

/// The `mcpServers` object for `kind`'s config: DBreak's per-run server at
/// `url` with its bearer, in the CLI's shape (review S15: one writer for
/// Claude Code, Copilot and Gemini).
pub fn mcp_servers(kind: CliKind, url: &str, bearer: &str) -> Value {
    let spec = kind.spec();
    let auth = serde_json::json!({"Authorization": format!("Bearer {bearer}")});
    let mut entry = serde_json::Map::new();
    match spec.mcp {
        McpShape::TypeHttp | McpShape::Flags => {
            entry.insert("type".into(), "http".into());
            entry.insert("url".into(), url.into());
        }
        McpShape::HttpUrl => {
            entry.insert("httpUrl".into(), url.into());
        }
    }
    entry.insert("headers".into(), auth);
    for (k, v) in (spec.mcp_extra)() {
        entry.insert(k.into(), v);
    }
    let mut servers = serde_json::Map::new();
    servers.insert(SERVER_NAME.into(), Value::Object(entry));
    Value::Object(servers)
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
    /// `--model`; `None` = the CLI's own default.
    pub model: Option<&'a str>,
}

/// `--model <m>` when a model is picked (every supported CLI spells it so).
pub fn model_args(model: Option<&str>) -> Vec<String> {
    match model.map(str::trim).filter(|m| !m.is_empty()) {
        Some(m) => vec!["--model".into(), m.to_owned()],
        None => Vec::new(),
    }
}

/// The child's config-folder variable for `kind` when one is set (the
/// folder name only: DBreak never reads what is in it). Pure.
pub fn config_env_pair(kind: CliKind, dir: Option<&Path>) -> Vec<(String, String)> {
    dir.filter(|d| !d.as_os_str().is_empty())
        .map(|d| {
            vec![(
                kind.config_env().to_owned(),
                d.to_string_lossy().into_owned(),
            )]
        })
        .unwrap_or_default()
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

/// The first line of `s`, trimmed.
fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or_default().trim()
}

/// A tool card from the text the CLI echoed (no record from the server:
/// demo runs, or a CLI that called something else). Pure.
pub fn output_from_text(name: &str, text: &str, is_error: bool) -> ToolOutput {
    if is_error {
        return ToolOutput {
            for_model: text.to_owned(),
            is_error: true,
            summary: text::clip(first_line(text), 160),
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
        // The card keeps the first rows, like the MCP path; the summary
        // still counts them all.
        rows: rows
            .iter()
            .take(super::agent::CARD_ROWS)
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
    let total = v["rows"].as_array().map_or(0, Vec::len);
    let summary = if shown.is_some() {
        format!("{total} row{}", if total == 1 { "" } else { "s" })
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
        text::clip(first_line(text), 80)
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
        "failed to authenticate",
        "oauth session expired",
        "could not be refreshed",
        "session expired",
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
    /// Where run folders go (default: [`default_scratch`]; the app passes
    /// an owner-only folder under its config root).
    pub scratch: Option<PathBuf>,
    /// `--model`; `None` = the CLI's default.
    pub model: Option<String>,
    /// The CLI's config folder ([`CliSpec::config_env`]); `None` = what
    /// DBreak's own environment says (usually the CLI's default).
    pub config_dir: Option<PathBuf>,
}

/// A per-user base for run folders when none is given (review #54): never
/// the shared temp folder, whose parents another local user can fill with
/// instruction files a CLI reads (`CLAUDE.md`, `GEMINI.md`). Unix:
/// `$XDG_RUNTIME_DIR/dbreak-agent`, else `~/.cache/dbreak/agent`; Windows:
/// the temp folder is already per user.
pub fn default_scratch() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(run) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
            return PathBuf::from(run).join("dbreak-agent");
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join(".cache")
                .join("dbreak")
                .join("agent");
        }
    }
    std::env::temp_dir().join("dbreak-agent")
}

/// Create `base` (owner-only on Unix) and check it is a real folder this
/// user owns, not a link or someone else's folder.
fn private_base(base: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(base)?;
    let meta = std::fs::symlink_metadata(base)?;
    if !meta.is_dir() {
        return Err(std::io::Error::other(format!(
            "{} is not a folder",
            base.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let me = std::fs::symlink_metadata(std::env::var_os("HOME").unwrap_or_default())
            .map(|m| m.uid())
            .ok();
        if me.is_some_and(|uid| uid != meta.uid()) {
            return Err(std::io::Error::other(format!(
                "{} belongs to another user",
                base.display()
            )));
        }
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(base, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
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
            model: None,
            config_dir: None,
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
        (self.kind.spec().plan)(input)
    }

    fn parser(&self) -> Box<dyn StreamParser> {
        (self.kind.spec().parser)()
    }

    /// A fresh, private run folder.
    fn run_dir(&self) -> AiResult<RunDir> {
        static N: AtomicU64 = AtomicU64::new(0);
        let base = self.scratch.clone().unwrap_or_else(default_scratch);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let dir = base.join(format!(
            "dbreak-agent-{}-{stamp}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        private_base(&base).map_err(|e| format!("agent CLI: scratch folder: {e}"))?;
        let mut b = std::fs::DirBuilder::new();
        // Not recursive: a fresh folder, never one that is already there.
        b.recursive(false);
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
            model: self.model.as_deref(),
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
            env: process::child_env(std::env::vars_os(), &extra, &{
                let mut e = config_env_pair(self.kind, self.config_dir.as_deref());
                e.extend(plan.env.iter().cloned());
                e
            }),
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
                    let folder = match &self.config_dir {
                        Some(_) => format!(
                            "the config folder set in Settings → AI ({})",
                            self.kind.config_env()
                        ),
                        None if std::env::var_os(self.kind.config_env()).is_some() => {
                            format!("the {} DBreak was started with", self.kind.config_env())
                        }
                        None => {
                            format!("its default config folder (no {})", self.kind.config_env())
                        }
                    };
                    return Err(format!(
                        "{label} is not logged in (or its login expired) for {folder}: Settings → AI \
                         → Log in in Terminal types `{}` with the same folder. A login made in a \
                         terminal that sets {} goes to another folder: put that folder in Settings \
                         → AI → Config folder. DBreak never sees that login.",
                        self.kind.login_command(),
                        self.kind.config_env()
                    ).into());
                }
                if let Some(e) = err {
                    return Err(format!("{label}: {}", text::clip(first_line(&e), 400)).into());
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

/// A recorded stream for tests and the `assistant-cli` demo (review S20:
/// not in a build without the `demo` feature).
#[cfg(any(test, feature = "demo"))]
pub fn fixture(kind: CliKind) -> &'static str {
    match kind {
        CliKind::ClaudeCode => include_str!("../../../tests/fixtures/claude-code-stream.jsonl"),
        CliKind::Codex => include_str!("../../../tests/fixtures/codex-exec.jsonl"),
        CliKind::Copilot => include_str!("../../../tests/fixtures/copilot-json.jsonl"),
        CliKind::Gemini => include_str!("../../../tests/fixtures/gemini-stream.jsonl"),
    }
}

/// Parse a whole recorded stream (tests only). Pure.
#[cfg(test)]
fn parse_all(kind: CliKind, text: &str) -> Vec<CliEv> {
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
