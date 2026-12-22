//! X10: Codex CLI (`codex exec --json`). Policy: signing in with ChatGPT is
//! how the CLI is meant to be used on a subscription
//! (developers.openai.com/codex/auth); DBreak never reads `~/.codex`
//! (`auth.json`) and never sets `OPENAI_API_KEY`.
//!
//! ```text
//! codex exec --json --skip-git-repo-check --ephemeral --ignore-user-config
//!            --sandbox read-only --color never -C <run>
//!            --disable shell_tool --disable unified_exec
//!            -c approval_policy="never" -c web_search="disabled"
//!            [-c mcp_servers.dbreak.url="http://127.0.0.1:<port>/mcp"
//!             -c mcp_servers.dbreak.bearer_token_env_var="DBREAK_MCP_BEARER"]
//!            -  < prompt
//! ```
//!
//! Review W1: `--ignore-user-config` keeps `$CODEX_HOME/config.toml` out
//! of the run, so the user's own `mcp_servers` (and model / provider
//! settings) never load next to DBreak's server; Codex still finds its
//! login in `CODEX_HOME` (DBreak never opens it). The flag is in Codex CLI
//! 0.174 (`codex exec --help`).
//!
//! The bearer of the per-run MCP server reaches Codex as the environment
//! variable it names (it is DBreak's own per-run secret, not a Codex
//! credential). Codex has no turn limit flag; the timeout bounds a run.

use std::path::PathBuf;

use serde_json::Value;

use super::{CliEv, Plan, PlanIn, SERVER_NAME, StreamParser};
use crate::ai::Usage;

/// Environment variable that carries the per-run bearer.
pub const BEARER_ENV: &str = "DBREAK_MCP_BEARER";

/// A TOML string literal for `-c key=value`. Pure.
fn toml_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if c.is_control() => o.push_str(&format!("\\u{:04X}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

pub fn plan(i: &PlanIn<'_>) -> Plan {
    let mut args: Vec<String> = [
        "exec",
        "--json",
        "--skip-git-repo-check",
        "--ephemeral",
        "--ignore-user-config",
        "--sandbox",
        "read-only",
        "--color",
        "never",
        "-C",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    args.push(i.dir.to_string_lossy().into_owned());
    for f in ["shell_tool", "unified_exec"] {
        args.push("--disable".into());
        args.push(f.into());
    }
    let mut cfg = vec![
        "approval_policy=\"never\"".to_owned(),
        "web_search=\"disabled\"".to_owned(),
    ];
    let mut env = Vec::new();
    if let Some(m) = i.mcp {
        cfg.push(format!(
            "mcp_servers.{SERVER_NAME}.url={}",
            toml_str(&m.url)
        ));
        cfg.push(format!(
            "mcp_servers.{SERVER_NAME}.bearer_token_env_var={}",
            toml_str(BEARER_ENV)
        ));
        env.push((BEARER_ENV.to_owned(), m.bearer.clone()));
    }
    for c in cfg {
        args.push("-c".into());
        args.push(c);
    }
    args.extend(super::model_args(i.model));
    args.push("-".into());
    Plan {
        args,
        env,
        files: Vec::new(),
        stdin: Some(i.prompt.to_owned()),
        cwd: PathBuf::new(),
    }
}

fn mcp_result_text(item: &Value) -> (String, bool) {
    if let Some(e) = item["error"]["message"].as_str().or(item["error"].as_str()) {
        return (e.to_owned(), true);
    }
    let r = &item["result"];
    let text = r["content"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_else(|| {
            r.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| r.to_string())
        });
    let failed = item["status"] == "failed" || r["isError"].as_bool().unwrap_or(false);
    (text, failed)
}

/// Reads `codex exec --json` (JSONL `thread.*` / `turn.*` / `item.*`).
#[derive(Default)]
pub struct Parser {
    started: std::collections::HashSet<String>,
    texts: usize,
}

impl Parser {
    fn start(&mut self, item: &Value, out: &mut Vec<CliEv>) {
        let id = item["id"].as_str().unwrap_or_default().to_owned();
        if self.started.insert(id.clone()) {
            let input = match &item["arguments"] {
                Value::String(s) => serde_json::from_str(s).unwrap_or(Value::String(s.clone())),
                v => v.clone(),
            };
            out.push(CliEv::ToolStart {
                id,
                name: item["tool"].as_str().unwrap_or_default().to_owned(),
                input,
            });
        }
    }
}

impl StreamParser for Parser {
    fn line(&mut self, line: &str, out: &mut Vec<CliEv>) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let item = &v["item"];
        match (v["type"].as_str(), item["type"].as_str()) {
            (Some("item.started"), Some("mcp_tool_call")) => self.start(item, out),
            (Some("item.completed"), Some("mcp_tool_call")) => {
                self.start(item, out);
                let (text, is_error) = mcp_result_text(item);
                out.push(CliEv::ToolEnd {
                    id: item["id"].as_str().unwrap_or_default().to_owned(),
                    text,
                    is_error,
                });
            }
            (Some("item.completed"), Some("agent_message")) => {
                if let Some(t) = item["text"].as_str() {
                    let sep = if self.texts > 0 { "\n\n" } else { "" };
                    self.texts += 1;
                    out.push(CliEv::Text(format!("{sep}{t}")));
                }
            }
            (Some("item.completed"), Some("command_execution")) => {
                out.push(CliEv::Note(format!(
                    "Codex ran a shell command although DBreak turned its shell off: {}",
                    item["command"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .take(120)
                        .collect::<String>()
                )));
            }
            (Some("item.completed"), Some("error")) => {
                if let Some(m) = item["message"].as_str() {
                    out.push(CliEv::Note(m.chars().take(300).collect()));
                }
            }
            (Some("turn.completed"), _) => {
                let u = &v["usage"];
                out.push(CliEv::Usage(Usage {
                    input_tokens: u["input_tokens"].as_u64().unwrap_or(0),
                    output_tokens: u["output_tokens"].as_u64().unwrap_or(0),
                }));
            }
            (Some("turn.failed"), _) => out.push(CliEv::Error(
                v["error"]["message"]
                    .as_str()
                    .unwrap_or("the turn failed")
                    .to_owned(),
            )),
            (Some("error"), _) => out.push(CliEv::Error(
                v["message"].as_str().unwrap_or("error").to_owned(),
            )),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn toml_strings_are_quoted() {
        assert_eq!(super::toml_str("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }
}
