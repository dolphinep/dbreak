//! X10: GitHub Copilot CLI (`copilot -p`), best effort and **not tested
//! against the real CLI** (not installed where this was written). GitHub
//! made programmatic use of the Copilot CLI official with the Copilot SDK
//! (generally available 2026-06-02); the SDKs (a Rust one included) drive
//! the same `copilot` binary over JSON-RPC, so DBreak runs the binary
//! directly instead of adding a dependency. The login stays in the CLI;
//! DBreak never sets `GH_TOKEN` / `GITHUB_TOKEN`.
//!
//! ```text
//! copilot -p <prompt> --output-format json --no-color --no-custom-instructions
//!         --disable-builtin-mcps --excluded-tools=<every built-in tool>
//!         --deny-tool shell --deny-tool write --deny-tool read
//!         --deny-tool url --deny-tool memory
//!         [--additional-mcp-config @<run>/mcp.json --allow-tool dbreak]
//! ```
//!
//! Review W1: Copilot has no flag that replaces `~/.copilot/mcp-config.json`
//! (`--additional-mcp-config` adds to it), and moving `COPILOT_HOME` would
//! move its login too. So the user's own servers may still start, but none
//! of their tools is allowed: only `--allow-tool dbreak` is, a `-p` run
//! cannot ask for approval (Copilot refuses such a call), and the run
//! folder is new each time, so no saved per-folder approval applies. Every
//! built-in tool is hidden (`--excluded-tools`) and every built-in kind
//! denied (deny rules beat saved approvals). Names from GitHub's CLI command
//! reference (docs.github.com, Dec 2026).
//!
//! The prompt goes on the command line (the CLI has no stdin prompt), so it
//! is visible in the process list while the run lasts (security audit #14,
//! documented in `docs/ASSISTANT.md`; `read` is denied, so a prompt file is
//! no way out either). The
//! stream is read as JSONL session events (`assistant.message_delta`,
//! `tool.execution_start` / `_complete`, `assistant.usage`, `session.error`);
//! a line that is not JSON is taken as answer text, so a CLI that prints
//! plain text still works.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::{CliEv, Plan, PlanIn, SERVER_NAME, StreamParser};
use crate::ai::Usage;

pub fn mcp_config(url: &str, bearer: &str) -> String {
    json!({"mcpServers": super::mcp_servers(super::CliKind::Copilot, url, bearer)}).to_string()
}

/// Copilot's built-in tools, hidden from the model (`--excluded-tools`).
pub const BUILTIN_TOOLS: &[&str] = &[
    "bash",
    "powershell",
    "list_bash",
    "list_powershell",
    "read_bash",
    "read_powershell",
    "stop_bash",
    "stop_powershell",
    "write_bash",
    "write_powershell",
    "apply_patch",
    "create",
    "edit",
    "view",
    "list_agents",
    "read_agent",
    "task",
    "write_agent",
    "ask_user",
    "glob",
    "grep",
    "rg",
    "skill",
    "web_fetch",
];

/// Built-in permission kinds, all denied (deny beats any saved approval).
pub const DENIED_KINDS: &[&str] = &["shell", "write", "read", "url", "memory"];

pub fn plan(i: &PlanIn<'_>) -> Plan {
    let mut args: Vec<String> = vec!["-p".into(), i.prompt.to_owned()];
    args.extend(
        [
            "--output-format",
            "json",
            "--no-color",
            "--no-custom-instructions",
            "--disable-builtin-mcps",
        ]
        .iter()
        .map(|s| (*s).to_owned()),
    );
    args.push(format!("--excluded-tools={}", BUILTIN_TOOLS.join(",")));
    for k in DENIED_KINDS {
        args.push("--deny-tool".into());
        args.push((*k).to_owned());
    }
    let mut files = Vec::new();
    if let Some(m) = i.mcp {
        files.push((PathBuf::from("mcp.json"), mcp_config(&m.url, &m.bearer)));
        args.push("--additional-mcp-config".into());
        args.push(format!("@{}", i.dir.join("mcp.json").to_string_lossy()));
        args.push("--allow-tool".into());
        args.push(SERVER_NAME.into());
    }
    args.extend(super::model_args(i.model));
    Plan {
        args,
        env: Vec::new(),
        files,
        stdin: None,
        cwd: PathBuf::new(),
    }
}

/// Reads the CLI's JSONL events (or plain text).
#[derive(Default)]
pub struct Parser {
    deltas: bool,
}

fn data_text(d: &Value) -> String {
    let r = &d["result"];
    if let Some(s) = r["content"].as_str() {
        return s.to_owned();
    }
    if let Some(a) = r["content"].as_array() {
        return a
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
    }
    d["error"]["message"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| r.to_string())
}

impl StreamParser for Parser {
    fn line(&mut self, line: &str, out: &mut Vec<CliEv>) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            if !line.trim().is_empty() {
                out.push(CliEv::Text(format!("{line}\n")));
            }
            return;
        };
        let d = &v["data"];
        match v["type"].as_str() {
            Some("assistant.message_delta") => {
                if let Some(t) = d["deltaContent"].as_str() {
                    self.deltas = true;
                    out.push(CliEv::Text(t.to_owned()));
                }
            }
            Some("assistant.message") => {
                if !self.deltas
                    && let Some(t) = d["content"].as_str()
                {
                    out.push(CliEv::Text(t.to_owned()));
                }
                self.deltas = false;
            }
            Some("tool.execution_start") => out.push(CliEv::ToolStart {
                id: d["toolCallId"].as_str().unwrap_or_default().to_owned(),
                name: d["mcpToolName"]
                    .as_str()
                    .or(d["toolName"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
                input: d["arguments"].clone(),
            }),
            Some("tool.execution_complete") => out.push(CliEv::ToolEnd {
                id: d["toolCallId"].as_str().unwrap_or_default().to_owned(),
                text: data_text(d),
                is_error: !d["success"].as_bool().unwrap_or(true),
            }),
            Some("assistant.usage") => out.push(CliEv::Usage(Usage {
                input_tokens: d["inputTokens"].as_u64().unwrap_or(0),
                output_tokens: d["outputTokens"].as_u64().unwrap_or(0),
            })),
            Some("session.error") => out.push(CliEv::Error(
                d["message"].as_str().unwrap_or("session error").to_owned(),
            )),
            _ => {}
        }
    }
}
