//! V6 assistant: chat providers behind one trait, the context sent with each
//! turn, and SQL extraction from replies.
//!
//! A request runs on its own thread, which drives the provider on the
//! process's one tokio runtime (a `Handle` passed in by the caller: the
//! binary and `dbreak-mcp` hand in `dbreak_driver::runtime()`), and streams
//! [`AiEvent`]s back over a channel, so the UI never blocks. Providers never
//! see connection details: only the dialect, the schema summary and the text
//! the user chose to share ([`context`]). API keys are never logged and never
//! appear in errors.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

use dbreak_core::limits;
use serde::{Deserialize, Serialize};

pub use error::{AiError, AiResult};

pub mod agent;
pub mod agent_cli;
pub mod claude;
pub mod context;
pub mod error;
pub mod fake;
pub mod index_advice;
pub mod inline;
pub mod ollama;
pub mod openai;

/// Keychain account of the Anthropic API key (service `dbreak`).
pub const ANTHROPIC_KEY_ID: &str = "ai-anthropic-api-key";
pub const DEFAULT_CLAUDE_MODEL: &str = "claude-sonnet-5-5";
/// X14: the Claude models Settings → AI offers in its model combo (the
/// default first); any other model id can still be typed.
pub const CLAUDE_MODELS: &[&str] = &[
    DEFAULT_CLAUDE_MODEL,
    "claude-sonnet-5-6",
    "claude-opus-5-6",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-haiku-5-5",
    "claude-fable-5-2",
    "claude-fable-5-1",
];
pub const DEFAULT_OLLAMA_URL: &str = "http://localhost:11434";
/// X9 (4): keychain account of the OpenAI-compatible server's key (same
/// rules as the Anthropic key: never in settings.json).
pub const OPENAI_KEY_ID: &str = "ai-openai-compatible-api-key";
/// Review #8: the highest content-block / tool-call index a streamed reply
/// may use; a larger one from a broken or hostile server is ignored.
pub const MAX_STREAM_INDEX: usize = 256;

/// Which backend answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    #[default]
    Claude,
    Ollama,
    /// X9 (4): any `/v1/chat/completions` server (`"openai"` in settings).
    #[serde(rename = "openai")]
    OpenAi,
    /// X10: the user's subscription through an official agent CLI
    /// (`"agent-cli"`; which one is [`AiSettings::cli`]).
    #[serde(rename = "agent-cli")]
    AgentCli,
}

/// Assistant settings, saved in the workspace's `settings.json` (never the key).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettings {
    pub provider: ProviderKind,
    pub claude_model: String,
    pub ollama_url: String,
    pub ollama_model: String,
    /// Replaces the built-in system prompt when not empty.
    pub system_prompt: String,
    /// Send the current result's column names + first 5 rows.
    pub share_sample_rows: bool,
    /// X9 (4): let the model call read-only tools on the console's source.
    pub agent_tools: bool,
    /// X9 (4): model calls per question.
    pub max_rounds: usize,
    /// X9 (4): tokens (input + output, all rounds) per question.
    pub token_budget: u64,
    /// X9 (4): OpenAI-compatible server: base URL (`…/v1` or the host).
    pub openai_url: String,
    pub openai_model: String,
    /// X9 (4): try tool calling there; turned off by a 400 about tools.
    pub openai_tools: bool,
    /// X10: which agent CLI ([`ProviderKind::AgentCli`]).
    pub cli: agent_cli::CliKind,
    /// X10: program path per CLI id (`claude-code`, …), when not on PATH.
    pub cli_programs: std::collections::BTreeMap<String, String>,
    /// X10: the user read the warning and switched Gemini CLI on.
    pub cli_gemini: bool,
    /// X10: seconds one question may take.
    pub cli_timeout_s: u64,
    /// `--model` per CLI id; missing = the CLI's own default.
    pub cli_models: std::collections::BTreeMap<String, String>,
    /// The CLI's config folder per CLI id (`CLAUDE_CONFIG_DIR`, …), for a
    /// login made in a terminal that sets it; missing = DBreak's own
    /// environment. A folder name only: DBreak never reads inside it.
    pub cli_config_dirs: std::collections::BTreeMap<String, String>,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            provider: ProviderKind::Claude,
            claude_model: DEFAULT_CLAUDE_MODEL.into(),
            ollama_url: DEFAULT_OLLAMA_URL.into(),
            ollama_model: String::new(),
            system_prompt: String::new(),
            share_sample_rows: false,
            agent_tools: true,
            max_rounds: agent::MAX_ROUNDS,
            token_budget: agent::TOKEN_BUDGET,
            openai_url: String::new(),
            openai_model: String::new(),
            openai_tools: true,
            cli: agent_cli::CliKind::ClaudeCode,
            cli_programs: Default::default(),
            cli_gemini: false,
            cli_timeout_s: agent_cli::DEFAULT_TIMEOUT_S,
            cli_models: Default::default(),
            cli_config_dirs: Default::default(),
        }
    }
}

/// The built-in system prompt; `{dialect}` is filled in.
pub const DEFAULT_SYSTEM: &str = "You are the assistant inside DBreak, a database IDE. \
The user works in a {dialect} database. Answer briefly and concretely. \
When you propose SQL, write it for the {dialect} dialect, put each statement in its own \
```sql block, and prefer read-only queries with a LIMIT. You cannot run anything: the user \
reviews each statement and runs it with a click. Use only tables and columns from the schema \
below; if something is missing, say so instead of guessing.";

/// X9 (4): added to the system prompt when tools are on.
pub const AGENT_SYSTEM: &str = "You can call read-only tools on the user's current data source \
(list_tables, describe_table, run_query, explain, get_erd) to check facts before you answer. \
Use as few calls as you need; run_query returns at most `limit` rows and only SELECT-style \
statements are allowed. Every call is shown to the user. You still never change anything: \
SQL meant for the user goes in ```sql blocks, and the user decides whether to run it.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    pub fn wire(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub role: Role,
    pub text: String,
}

/// One request: system prompt (instructions + context) and the conversation.
#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub system: String,
    pub turns: Vec<Turn>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AiEvent {
    /// More reply text.
    Delta(String),
    /// X9 (4): the agent loop is about to run tool `name` (`id` from the model).
    ToolStart {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    /// X9 (4): tool `id` finished.
    ToolEnd {
        id: String,
        ms: u128,
        out: agent::ToolOutput,
    },
    /// Something worth showing under the reply (stop reason, fallback).
    Note(String),
    Done {
        usage: Usage,
        ms: u128,
    },
    Error(String),
}

pub type ChatFuture<'a> = Pin<Box<dyn Future<Output = AiResult<Usage>> + Send + 'a>>;

/// X9 (4): one content block of a tool-using conversation. Thinking blocks
/// are kept only to be sent back unchanged (the API wants them before the
/// tool results that follow them); they are never shown.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Text(String),
    Thinking {
        thinking: String,
        signature: String,
    },
    RedactedThinking(String),
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
        /// The streamed input did not parse as a JSON object.
        invalid: bool,
    },
    ToolResult {
        id: String,
        content: String,
        is_error: bool,
    },
}

/// One message of a tool-using conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub role: Role,
    pub blocks: Vec<Block>,
}

impl Message {
    pub fn text(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            blocks: vec![Block::Text(text.into())],
        }
    }
}

/// A tool the model may call: name, description, JSON schema of its input.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: serde_json::Value,
}

/// One model call of the agent loop.
#[derive(Debug, Clone)]
pub struct StepRequest {
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
}

impl StepRequest {
    /// The same conversation as plain text turns (tool blocks dropped), for
    /// a provider without tool calling.
    pub fn as_chat(&self) -> ChatRequest {
        let turns = self
            .messages
            .iter()
            .filter_map(|m| {
                let text: Vec<&str> = m
                    .blocks
                    .iter()
                    .filter_map(|b| match b {
                        Block::Text(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect();
                (!text.is_empty()).then(|| Turn {
                    role: m.role,
                    text: text.join("\n\n"),
                })
            })
            .collect();
        ChatRequest {
            system: self.system.clone(),
            turns,
        }
    }
}

/// Why a model call ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    Refusal,
    Other(String),
}

impl StopReason {
    pub fn parse(s: &str) -> Self {
        match s {
            "end_turn" | "stop" | "stop_sequence" => StopReason::EndTurn,
            "tool_use" | "tool_calls" => StopReason::ToolUse,
            "max_tokens" | "length" => StopReason::MaxTokens,
            "refusal" | "content_filter" => StopReason::Refusal,
            o => StopReason::Other(o.to_owned()),
        }
    }
}

/// What one model call produced.
#[derive(Debug, Clone, PartialEq)]
pub struct StepOut {
    pub blocks: Vec<Block>,
    pub stop: StopReason,
    pub usage: Usage,
}

/// A failed model call. `NoTools`: the backend or model has no tool
/// calling (the loop falls back to a plain chat and says so).
#[derive(Debug, thiserror::Error)]
pub enum StepError {
    /// The backend cannot call tools; the agent falls back to plain chat.
    #[error("{0}")]
    NoTools(String),
    #[error("{0}")]
    Failed(String),
}

impl From<String> for StepError {
    fn from(s: String) -> Self {
        StepError::Failed(s)
    }
}

impl From<AiError> for StepError {
    fn from(e: AiError) -> Self {
        StepError::Failed(e.to_string())
    }
}

pub type StepFuture<'a> = Pin<Box<dyn Future<Output = Result<StepOut, StepError>> + Send + 'a>>;

/// A chat backend. `stream` reports text through `on` as it arrives and
/// returns the token usage; it stops early when `cancel` is set.
pub trait AiProvider: Send + Sync {
    /// "claude-sonnet-5-5", "ollama · llama3.2", "demo".
    fn label(&self) -> String;
    fn stream<'a>(
        &'a self,
        req: &'a ChatRequest,
        on: &'a (dyn Fn(AiEvent) + Send + Sync),
        cancel: &'a AtomicBool,
    ) -> ChatFuture<'a>;

    /// X9 (4): whether [`AiProvider::step`] can call tools. `None` = not
    /// known until tried (Ollama, OpenAI-compatible: depends on the model).
    fn tools(&self) -> Option<bool> {
        Some(false)
    }

    /// X9 (4): one model call with tools; text streams through `on`, the
    /// whole reply (tool calls included) comes back as blocks.
    fn step<'a>(
        &'a self,
        _req: &'a StepRequest,
        _on: &'a (dyn Fn(AiEvent) + Send + Sync),
        _cancel: &'a AtomicBool,
    ) -> StepFuture<'a> {
        let why = format!("{} has no tool calling", self.label());
        Box::pin(async move { Err(StepError::NoTools(why)) })
    }
}

/// A running request.
pub struct AiJob {
    pub rx: Receiver<AiEvent>,
    pub cancel: Arc<AtomicBool>,
}

impl AiJob {
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// The job-thread skeleton shared by [`spawn`] and [`agent::spawn`] (review
/// S16): a named thread (`logging::spawn`) runs `body` with the event sink
/// and the cancel flag, then sends `Done` (with the elapsed time) or
/// `Error`. `body` drives its future with `rt.block_on` on that thread, so
/// a provider that blocks (an agent CLI, a tool call) holds only its own
/// thread, never the shared runtime's workers.
pub(crate) fn job(
    name: &str,
    repaint: impl Fn() + Send + Sync + 'static,
    body: impl FnOnce(&(dyn Fn(AiEvent) + Send + Sync), &AtomicBool) -> AiResult<Usage> + Send + 'static,
) -> AiJob {
    let (tx, rx) = mpsc::channel::<AiEvent>();
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let repaint = Arc::new(repaint);
    let (failed_tx, failed_repaint) = (tx.clone(), repaint.clone());
    let started = dbreak_core::logging::spawn(name, move || {
        let started = Instant::now();
        let send = |e: AiEvent| {
            // The UI drops the receiver when the chat is cleared: nothing to tell.
            let _ = tx.send(e);
            repaint();
        };
        match body(&send, &stop) {
            Ok(usage) => send(AiEvent::Done {
                usage,
                ms: started.elapsed().as_millis(),
            }),
            Err(e) => send(AiEvent::Error(e.to_string())),
        }
    });
    if !started {
        // Same as above: a cleared chat has no receiver.
        let _ = failed_tx.send(AiEvent::Error(format!("could not start the {name} thread")));
        failed_repaint();
    }
    AiJob { rx, cancel }
}

/// Run `req` on `provider` on a background thread, on the runtime `rt`.
pub fn spawn(
    provider: Box<dyn AiProvider>,
    req: ChatRequest,
    rt: tokio::runtime::Handle,
    repaint: impl Fn() + Send + Sync + 'static,
) -> AiJob {
    job("dbreak-ai", repaint, move |send, stop| {
        rt.block_on(provider.stream(&req, send, stop))
    })
}

/// What every HTTP client of DBreak starts from: a bounded connect, and the
/// TLS of the OS.
pub fn http_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        // The TLS stacks of some systems still accept 1.0 by default.
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .connect_timeout(std::time::Duration::from_secs(15))
}

/// `url` sends what is asked (and a key) unencrypted to another machine:
/// `http://` with a host that is not this computer. Pure.
pub fn sent_in_the_clear(url: &str) -> bool {
    let url = url.trim();
    let Some(rest) = url
        .get(..7)
        .filter(|s| s.eq_ignore_ascii_case("http://"))
        .map(|_| &url[7..])
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    let here = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    !host.is_empty() && !here
}

/// HTTP client shared by the providers: no proxy surprises, bounded connect.
///
/// One for the process: the rounds of an agent loop reuse its connections.
/// Redirects are not followed: the request carries the API key in a header
/// of its own, which would go to the new address too.
pub(crate) fn http_client() -> AiResult<reqwest::Client> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c.clone());
    }
    let c = http_builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    Ok(CLIENT.get_or_init(|| c).clone())
}

/// How often a wait for the next chunk looks at the cancel flag.
const CANCEL_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// Reads a provider's response body chunk by chunk under three guards
/// (security audit #17 / #18): Stop is noticed within [`CANCEL_POLL`] even
/// while the server sends nothing, a gap longer than `idle` ends the reply
/// with an error, and more than `cap` bytes in total ends it with an error.
pub(crate) struct StreamRead {
    what: &'static str,
    read: u64,
    cap: u64,
    idle: std::time::Duration,
}

impl StreamRead {
    /// A streamed reply; `what` names the provider in errors.
    pub fn new(what: &'static str) -> Self {
        Self::with(
            what,
            limits::MAX_AI_STREAM_BYTES,
            std::time::Duration::from_secs(limits::AI_STREAM_IDLE_SECS),
        )
    }

    pub fn with(what: &'static str, cap: u64, idle: std::time::Duration) -> Self {
        Self {
            what,
            read: 0,
            cap,
            idle,
        }
    }

    /// The next chunk of `next` (`resp.chunk()`); `None` at the end. When
    /// `cancel` is set it returns an empty chunk at once, so the caller's
    /// own cancel check (after each chunk) runs.
    pub async fn next<T, E>(
        &mut self,
        next: impl Future<Output = Result<Option<T>, E>>,
        cancel: &AtomicBool,
    ) -> AiResult<Option<T>>
    where
        T: AsRef<[u8]> + Default,
        E: std::fmt::Display,
    {
        let r = match race(next, cancel, self.idle).await {
            Race::Done(r) => r,
            Race::Stopped => return Ok(Some(T::default())),
            Race::Idle => return Err(idle_error(self.what, self.idle)),
        };
        let chunk = r.map_err(|e| format!("{}: {e}", self.what))?;
        if let Some(c) = &chunk {
            self.read += c.as_ref().len() as u64;
            if self.read > self.cap {
                return Err(format!(
                    "{}: the reply is over the {} MB limit; stopped",
                    self.what,
                    self.cap.div_ceil(limits::MIB)
                )
                .into());
            }
        }
        Ok(chunk)
    }
}

/// How a [`race`] ended.
pub(crate) enum Race<T> {
    Done(T),
    /// The cancel flag was set first.
    Stopped,
    /// Nothing came within the idle limit.
    Idle,
}

/// `fut`, unless `cancel` is set (looked at every [`CANCEL_POLL`]) or
/// `idle` passes first.
pub(crate) async fn race<F: Future>(
    fut: F,
    cancel: &AtomicBool,
    idle: std::time::Duration,
) -> Race<F::Output> {
    let deadline = tokio::time::Instant::now() + idle;
    tokio::pin!(fut);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Race::Stopped;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Race::Idle;
        }
        tokio::select! {
            r = &mut fut => return Race::Done(r),
            () = tokio::time::sleep((deadline - now).min(CANCEL_POLL)) => {}
        }
    }
}

fn idle_error(what: &str, idle: std::time::Duration) -> AiError {
    format!(
        "{what}: no data for {} s; stopped waiting",
        idle.as_secs_f32().round()
    )
    .into()
}

/// Send a provider request: Stop ends the wait for the response head at
/// once, and a server that does not answer within the idle limit is an
/// error (security audit #17). `what` names the provider in errors.
pub(crate) async fn send(
    rb: reqwest::RequestBuilder,
    cancel: &AtomicBool,
    what: &str,
) -> AiResult<reqwest::Response> {
    let idle = std::time::Duration::from_secs(limits::AI_STREAM_IDLE_SECS);
    match race(rb.send(), cancel, idle).await {
        // reqwest errors carry the URL, never the headers.
        Race::Done(r) => r.map_err(|e| format!("{what}: {e}").into()),
        Race::Stopped => Err(format!("{what}: stopped").into()),
        Race::Idle => Err(idle_error(what, idle)),
    }
}

/// The start of an error response's body (at most
/// [`limits::MAX_AI_ERROR_BODY_BYTES`], same idle limit), as text. A body
/// that fails or stalls gives what was read so far.
pub(crate) async fn error_body(mut resp: reqwest::Response, cancel: &AtomicBool) -> String {
    let cap = limits::MAX_AI_ERROR_BODY_BYTES as usize;
    let mut read = StreamRead::with(
        "error body",
        u64::MAX,
        std::time::Duration::from_secs(limits::AI_STREAM_IDLE_SECS),
    );
    let mut buf: Vec<u8> = Vec::new();
    while buf.len() < cap && !cancel.load(Ordering::Relaxed) {
        match read.next(resp.chunk(), cancel).await {
            Ok(Some(c)) => buf.extend_from_slice(&c[..c.len().min(cap - buf.len())]),
            Ok(None) | Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Splits a byte stream into complete lines (UTF-8 safe across chunks).
#[derive(Default)]
pub(crate) struct LineBuffer {
    buf: Vec<u8>,
}

impl LineBuffer {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=i).collect();
            let text = String::from_utf8_lossy(&line[..line.len() - 1]);
            out.push(text.trim_end_matches('\r').to_owned());
        }
        out
    }

    /// What is left after the stream ended without a final newline.
    pub fn finish(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.buf);
        let text = String::from_utf8_lossy(&rest).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }
}

/// SQL statements proposed in a reply: the bodies of ```sql blocks, or of
/// plain ``` blocks that look like SQL. Joined with blank lines.
pub fn extract_sql(text: &str) -> Option<String> {
    let mut blocks: Vec<String> = Vec::new();
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        let t = l.trim_start();
        let Some(lang) = t.strip_prefix("```") else {
            continue;
        };
        let lang = lang.trim().to_ascii_lowercase();
        let mut body = Vec::new();
        for l in lines.by_ref() {
            if l.trim_start().starts_with("```") {
                break;
            }
            body.push(l);
        }
        let body = body.join("\n").trim().to_owned();
        let sqlish = matches!(
            lang.as_str(),
            "sql" | "postgresql" | "postgres" | "mysql" | "sqlite"
        ) || (lang.is_empty() && crate::sql::looks_like_query(&body));
        if sqlish && !body.is_empty() {
            blocks.push(body);
        }
    }
    (!blocks.is_empty()).then(|| blocks.join("\n\n"))
}

/// Reply text split into prose and code blocks, for drawing.
#[derive(Debug, Clone, PartialEq)]
pub enum Segment {
    Text(String),
    Code { lang: String, body: String },
}

pub fn segments(text: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut prose: Vec<&str> = Vec::new();
    let mut lines = text.lines();
    let flush = |prose: &mut Vec<&str>, out: &mut Vec<Segment>| {
        let t = prose.join("\n").trim().to_owned();
        if !t.is_empty() {
            out.push(Segment::Text(t));
        }
        prose.clear();
    };
    while let Some(l) = lines.next() {
        if let Some(lang) = l.trim_start().strip_prefix("```") {
            flush(&mut prose, &mut out);
            let mut body = Vec::new();
            for l in lines.by_ref() {
                if l.trim_start().starts_with("```") {
                    break;
                }
                body.push(l);
            }
            out.push(Segment::Code {
                lang: lang.trim().to_owned(),
                body: body.join("\n"),
            });
        } else {
            prose.push(l);
        }
    }
    flush(&mut prose, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_to_another_machine_is_noticed() {
        for url in [
            "http://ai.example.com/v1",
            "HTTP://192.168.1.5:8080",
            "http://127.0.0.1@evil.example/",
            "http://localhost.example.com",
        ] {
            assert!(sent_in_the_clear(url), "{url}");
        }
        for url in [
            "https://ai.example.com/v1",
            "http://localhost:11434",
            "http://127.0.0.1:1234/v1",
            "http://[::1]:8080",
            "",
            "ไทย",
        ] {
            assert!(!sent_in_the_clear(url), "{url}");
        }
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
    }

    type ChunkFut = Pin<Box<dyn Future<Output = Result<Option<Vec<u8>>, String>>>>;

    /// A chunk source that yields these chunks, then waits forever.
    fn stalls_after(chunks: &[&[u8]]) -> impl FnMut() -> ChunkFut {
        let mut left: Vec<Vec<u8>> = chunks.iter().map(|c| c.to_vec()).collect();
        left.reverse();
        move || match left.pop() {
            Some(c) => Box::pin(std::future::ready(Ok(Some(c)))),
            None => Box::pin(std::future::pending()),
        }
    }

    #[test]
    fn stream_read_stops_a_stalled_stream_when_cancelled() {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let setter = std::thread::Builder::new()
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(150));
                flag.store(true, Ordering::Relaxed);
            })
            .expect("thread");
        let mut next = stalls_after(&[b"ab"]);
        let mut read = StreamRead::with("test", 1024, std::time::Duration::from_secs(60));
        let started = Instant::now();
        let got = rt().block_on(async {
            let first = read.next(next(), &cancel).await;
            let second = read.next(next(), &cancel).await;
            (first, second)
        });
        setter.join().expect("join");
        assert_eq!(got.0, Ok(Some(b"ab".to_vec())));
        // Stop while nothing arrives: an empty chunk at once, not a hang.
        assert_eq!(got.1, Ok(Some(Vec::new())));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn stream_read_ends_a_silent_stream_after_the_idle_limit() {
        let cancel = AtomicBool::new(false);
        let mut next = stalls_after(&[]);
        let mut read = StreamRead::with("Test API", 1024, std::time::Duration::from_millis(200));
        let err = rt().block_on(read.next(next(), &cancel)).unwrap_err();
        assert!(err.to_string().contains("Test API: no data for"), "{err}");
    }

    #[test]
    fn stream_read_refuses_a_reply_over_the_cap() {
        let cancel = AtomicBool::new(false);
        let mut next = stalls_after(&[&[b'x'; 600], &[b'y'; 600]]);
        let mut read = StreamRead::with("Test API", 1024, std::time::Duration::from_secs(5));
        let (a, b) = rt().block_on(async {
            (
                read.next(next(), &cancel).await,
                read.next(next(), &cancel).await,
            )
        });
        assert!(a.is_ok());
        let err = b.unwrap_err().to_string();
        assert!(err.contains("over the 1 MB limit"), "{err}");
    }

    /// A provider whose server accepts the connection and never answers:
    /// Stop ends the request promptly (a local fake server, no real API).
    #[test]
    fn stop_ends_a_request_to_a_server_that_never_answers() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        let server = std::thread::Builder::new()
            .spawn(move || {
                // Hold the connection open without a reply until the test ends.
                let conn = listener.accept();
                std::thread::sleep(std::time::Duration::from_secs(3));
                drop(conn);
            })
            .expect("thread");
        let provider = ollama::Ollama {
            url,
            model: "m".into(),
        };
        let req = ChatRequest {
            system: "s".into(),
            turns: Vec::new(),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let setter = std::thread::Builder::new()
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                flag.store(true, Ordering::Relaxed);
            })
            .expect("thread");
        let started = Instant::now();
        let r = rt().block_on(provider.stream(&req, &|_| {}, &cancel));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(r.unwrap_err().to_string().contains("stopped"));
        setter.join().expect("join");
        server.join().expect("join");
    }

    /// The job skeleton streams on the runtime it is handed and ends with
    /// `Done` (P1: no runtime of its own).
    #[test]
    fn spawn_streams_then_done_on_the_given_runtime() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let job = spawn(
            Box::new(fake::FakeProvider::scripted(Vec::new())),
            ChatRequest {
                system: "s".into(),
                turns: vec![Turn {
                    role: Role::User,
                    text: "q".into(),
                }],
            },
            rt.handle().clone(),
            || {},
        );
        let mut text = String::new();
        loop {
            match job.rx.recv_timeout(std::time::Duration::from_secs(10)) {
                Ok(AiEvent::Delta(t)) => text.push_str(&t),
                Ok(AiEvent::Done { .. }) => break,
                Ok(AiEvent::Error(e)) => panic!("{e}"),
                Ok(_) => {}
                Err(e) => panic!("no Done: {e}"),
            }
        }
        assert_eq!(text, "plain chat reply");
    }

    #[test]
    fn extracts_sql_blocks_only() {
        let r = "Try this:\n\n```sql\nselect 1;\n```\n\nand\n```\nselect * from t\n```\n```python\nprint(1)\n```";
        assert_eq!(
            extract_sql(r).as_deref(),
            Some("select 1;\n\nselect * from t")
        );
        assert_eq!(extract_sql("no code here"), None);
        // An unterminated block (still streaming) counts as far as it goes.
        assert_eq!(extract_sql("```sql\nselect 2").as_deref(), Some("select 2"));
    }

    #[test]
    fn segments_split_prose_and_code() {
        let s = segments("Hi\n```sql\nselect 1\n```\nBye");
        assert_eq!(
            s,
            vec![
                Segment::Text("Hi".into()),
                Segment::Code {
                    lang: "sql".into(),
                    body: "select 1".into()
                },
                Segment::Text("Bye".into()),
            ]
        );
    }

    #[test]
    fn agent_cli_settings_round_trip_and_default_off() {
        let s = AiSettings {
            provider: ProviderKind::AgentCli,
            cli: agent_cli::CliKind::Codex,
            ..Default::default()
        };
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains("\"provider\":\"agent-cli\""), "{j}");
        assert!(j.contains("\"cli\":\"codex\""), "{j}");
        let back: AiSettings = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
        // Older settings files: Claude Code picked, Gemini off.
        let old: AiSettings = serde_json::from_str("{\"provider\":\"claude\"}").unwrap();
        assert_eq!(old.cli, agent_cli::CliKind::ClaudeCode);
        assert!(!old.cli_gemini);
    }

    #[test]
    fn line_buffer_handles_split_utf8_and_crlf() {
        let mut b = LineBuffer::default();
        let bytes = "ก\r\nb".as_bytes();
        assert!(b.push(&bytes[..2]).is_empty());
        assert_eq!(b.push(&bytes[2..]), vec!["ก".to_owned()]);
        assert_eq!(b.finish().as_deref(), Some("b"));
    }
}
