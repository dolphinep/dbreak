//! X10: Claude Code (`claude -p`). Policy: Anthropic allows a user to sign
//! in to the unmodified Claude Code binary with their own subscription and
//! forbids reusing its OAuth credentials elsewhere
//! (code.claude.com/docs/en/legal-and-compliance). So DBreak runs the
//! binary as installed, never reads `~/.claude*` or the keychain entry,
//! and never sets `ANTHROPIC_API_KEY` / `CLAUDE_CODE_OAUTH_TOKEN`.
//!
//! ```text
//! claude -p --output-format stream-json --verbose --include-partial-messages
//!        --no-session-persistence --strict-mcp-config
//!        --setting-sources user --tools ""
//!        [--mcp-config <run>/mcp.json --allowedTools mcp__dbreak]
//!        --permission-mode dontAsk --system-prompt <short> --max-turns N
//!        < prompt
//! ```
//!
//! `--tools ""` removes every built-in tool (shell, files, web);
//! `--strict-mcp-config` ignores the user's other MCP servers;
//! `--setting-sources user` leaves out project and local settings (the run
//! has no project); the user's own stay, since their login helper or proxy
//! may be set there. `dontAsk` denies whatever is not allowed instead of prompting.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::{CliEv, Plan, PlanIn, SERVER_NAME, StreamParser};
use crate::ai::Usage;

/// The replaced system prompt (DBreak's own instructions and context come
/// first in the prompt itself).
pub const SYSTEM: &str = "You are the assistant inside DBreak, a database IDE, answering one \
question about the user's database. DBreak's instructions, the schema context and the question \
follow in the message. Answer briefly and concretely.";

/// `--mcp-config` file: DBreak's per-run server over HTTP with its bearer.
pub fn mcp_config(url: &str, bearer: &str) -> String {
    json!({"mcpServers": super::mcp_servers(super::CliKind::ClaudeCode, url, bearer)}).to_string()
}

pub fn plan(i: &PlanIn<'_>) -> Plan {
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--setting-sources",
        "user",
        "--tools",
        "",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    let mut files = Vec::new();
    if let Some(m) = i.mcp {
        let path = i.dir.join("mcp.json");
        files.push((PathBuf::from("mcp.json"), mcp_config(&m.url, &m.bearer)));
        args.push("--mcp-config".into());
        args.push(path.to_string_lossy().into_owned());
        args.push("--allowedTools".into());
        args.push(format!("mcp__{SERVER_NAME}"));
    }
    args.extend(
        [
            "--permission-mode",
            "dontAsk",
            "--system-prompt",
            SYSTEM,
            "--max-turns",
        ]
        .iter()
        .map(|s| (*s).to_owned()),
    );
    args.push(i.max_turns.max(1).to_string());
    args.extend(super::model_args(i.model));
    Plan {
        args,
        env: Vec::new(),
        files,
        stdin: Some(i.prompt.to_owned()),
        cwd: PathBuf::new(),
    }
}

/// Text of a `tool_result` content (a string or text blocks).
fn result_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        o => o.to_string(),
    }
}

/// Reads `--output-format stream-json` lines.
#[derive(Default)]
pub struct Parser {
    /// Text deltas arrived for the current API message (its full
    /// `assistant` message then repeats them).
    streamed: bool,
    any_text: bool,
}

impl StreamParser for Parser {
    fn line(&mut self, line: &str, out: &mut Vec<CliEv>) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        match v["type"].as_str() {
            Some("system") if v["subtype"] == "init" => {
                for s in v["mcp_servers"].as_array().into_iter().flatten() {
                    let status = s["status"].as_str().unwrap_or("unknown");
                    if s["name"] == SERVER_NAME && status != "connected" {
                        out.push(CliEv::Note(format!(
                            "the dbreak MCP server is {status} in Claude Code: no database tools this time"
                        )));
                    }
                }
            }
            Some("stream_event") => {
                // A sub-agent's stream is not the answer.
                if !v["parent_tool_use_id"].is_null() {
                    return;
                }
                let e = &v["event"];
                match e["type"].as_str() {
                    Some("message_start") => self.streamed = false,
                    Some("content_block_delta") if e["delta"]["type"] == "text_delta" => {
                        if let Some(t) = e["delta"]["text"].as_str() {
                            self.streamed = true;
                            self.any_text = true;
                            out.push(CliEv::Text(t.to_owned()));
                        }
                    }
                    _ => {}
                }
            }
            Some("assistant") => {
                if !v["parent_tool_use_id"].is_null() {
                    return;
                }
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    match b["type"].as_str() {
                        Some("text") if !self.streamed => {
                            if let Some(t) = b["text"].as_str() {
                                self.any_text = true;
                                out.push(CliEv::Text(t.to_owned()));
                            }
                        }
                        Some("tool_use") => out.push(CliEv::ToolStart {
                            id: b["id"].as_str().unwrap_or_default().to_owned(),
                            name: b["name"].as_str().unwrap_or_default().to_owned(),
                            input: b["input"].clone(),
                        }),
                        _ => {}
                    }
                }
            }
            Some("user") => {
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    if b["type"] == "tool_result" {
                        out.push(CliEv::ToolEnd {
                            id: b["tool_use_id"].as_str().unwrap_or_default().to_owned(),
                            text: result_text(&b["content"]),
                            is_error: b["is_error"].as_bool().unwrap_or(false),
                        });
                    }
                }
            }
            Some("result") => {
                let u = &v["usage"];
                let n = |k: &str| u[k].as_u64().unwrap_or(0);
                out.push(CliEv::Usage(Usage {
                    input_tokens: n("input_tokens")
                        + n("cache_creation_input_tokens")
                        + n("cache_read_input_tokens"),
                    output_tokens: n("output_tokens"),
                }));
                let sub = v["subtype"].as_str().unwrap_or_default();
                let text = v["result"].as_str().unwrap_or_default();
                if sub == "error_max_turns" {
                    out.push(CliEv::Note(
                        "Claude Code stopped at the turn limit (Settings → AI → Max rounds); ask again to continue"
                            .into(),
                    ));
                } else if v["is_error"].as_bool().unwrap_or(false) || sub.starts_with("error") {
                    out.push(CliEv::Error(if text.is_empty() {
                        sub.to_owned()
                    } else {
                        text.to_owned()
                    }));
                } else if !self.any_text {
                    out.push(CliEv::Final(text.to_owned()));
                }
            }
            _ => {}
        }
    }
}
