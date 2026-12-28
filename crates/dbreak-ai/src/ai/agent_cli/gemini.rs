//! X10: Gemini CLI (`gemini -p`), **off by default**. Google's terms for
//! Gemini CLI (geminicli.com: Terms of Service and Privacy Notice) do not
//! allow third-party software to use its OAuth login, and headless use from
//! another app has no clear exception, so the user must switch it on in
//! Settings → AI after reading the warning. DBreak only starts the
//! installed binary; it never reads `~/.gemini` and never sets
//! `GEMINI_API_KEY`. Tested with recorded fixtures only. Antigravity's
//! own CLI (`agy`) is not driven yet.
//!
//! ```text
//! cd <run>   (with .gemini/settings.json: the dbreak server, built-in tools excluded)
//! gemini --output-format stream-json --skip-trust --allowed-mcp-server-names dbreak
//!        -p "Answer the DBreak request above."  < prompt
//! ```

use std::path::PathBuf;

use serde_json::{Value, json};

use super::{CliEv, Plan, PlanIn, SERVER_NAME, StreamParser};
use crate::ai::Usage;

/// Built-in tools switched off (shell, files, web, memory).
pub const EXCLUDED: &[&str] = &[
    "run_shell_command",
    "write_file",
    "replace",
    "read_file",
    "read_many_files",
    "glob",
    "search_file_content",
    "grep_search",
    "list_directory",
    "web_fetch",
    "google_web_search",
    "save_memory",
    "write_todos",
];

/// The allowed server when DBreak's tools are off: a name nobody has.
const NO_SERVER: &str = "dbreak-tools-off";

/// The workspace `.gemini/settings.json` of a run.
pub fn settings(mcp: Option<(&str, &str)>, max_turns: usize) -> String {
    let mut v = json!({
        "tools": {"exclude": EXCLUDED},
        "model": {"maxSessionTurns": max_turns.max(1)},
    });
    if let Some((url, bearer)) = mcp {
        v["mcpServers"] = super::mcp_servers(super::CliKind::Gemini, url, bearer);
    }
    v.to_string()
}

pub fn plan(i: &PlanIn<'_>) -> Plan {
    let mut args: Vec<String> = [
        "--output-format",
        "stream-json",
        "--skip-trust",
        "--allowed-mcp-server-names",
        // Review G-16: without the flag every server of the user's own
        // settings would load, and one may be called `dbreak`.
        if i.mcp.is_some() {
            SERVER_NAME
        } else {
            NO_SERVER
        },
        "-p",
        "Answer the DBreak request above.",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    args.extend(super::model_args(i.model));
    let files = vec![(
        PathBuf::from("work/.gemini/settings.json"),
        settings(
            i.mcp.map(|m| (m.url.as_str(), m.bearer.as_str())),
            i.max_turns,
        ),
    )];
    Plan {
        args,
        env: Vec::new(),
        files,
        stdin: Some(i.prompt.to_owned()),
        cwd: PathBuf::from("work"),
    }
}

/// Reads `--output-format stream-json`.
#[derive(Default)]
pub struct Parser;

impl StreamParser for Parser {
    fn line(&mut self, line: &str, out: &mut Vec<CliEv>) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        match v["type"].as_str() {
            Some("message") if v["role"] == "assistant" => {
                if let Some(t) = v["content"].as_str() {
                    out.push(CliEv::Text(t.to_owned()));
                }
            }
            Some("tool_use") => out.push(CliEv::ToolStart {
                id: v["tool_id"].as_str().unwrap_or_default().to_owned(),
                name: v["tool_name"].as_str().unwrap_or_default().to_owned(),
                input: v["parameters"].clone(),
            }),
            Some("tool_result") => out.push(CliEv::ToolEnd {
                id: v["tool_id"].as_str().unwrap_or_default().to_owned(),
                text: v["output"]
                    .as_str()
                    .or(v["error"]["message"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
                is_error: v["status"] != "success",
            }),
            Some("error") => out.push(CliEv::Note(
                v["message"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(300)
                    .collect(),
            )),
            Some("result") => {
                let s = &v["stats"];
                out.push(CliEv::Usage(Usage {
                    input_tokens: s["input_tokens"].as_u64().unwrap_or(0),
                    output_tokens: s["output_tokens"].as_u64().unwrap_or(0),
                }));
                if v["status"] != "success" {
                    out.push(CliEv::Error(
                        v["error"]["message"]
                            .as_str()
                            .unwrap_or("Gemini CLI reported an error")
                            .to_owned(),
                    ));
                }
            }
            _ => {}
        }
    }
}
