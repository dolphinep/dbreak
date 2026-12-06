//! Ollama (local models): streaming `POST /api/chat` (newline-delimited JSON)
//! and the model list from `GET /api/tags`. Works offline.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use super::{
    AiEvent, AiProvider, Block, ChatFuture, ChatRequest, LineBuffer, StepError, StepFuture,
    StepOut, StepRequest, StopReason, Usage,
};

pub struct Ollama {
    pub url: String,
    pub model: String,
}

pub fn request_body(req: &ChatRequest, model: &str) -> Value {
    let mut messages = vec![json!({"role": "system", "content": req.system})];
    messages.extend(
        req.turns
            .iter()
            .map(|t| json!({"role": t.role.wire(), "content": t.text})),
    );
    json!({"model": model, "messages": messages, "stream": true})
}

/// X9 (4): `/api/chat` with `tools` (models that support tool calling).
/// Tool results go back as `role: "tool"` messages, in call order.
pub fn step_body(req: &StepRequest, model: &str) -> Value {
    let mut messages = vec![json!({"role": "system", "content": req.system})];
    for m in &req.messages {
        let mut text = Vec::new();
        let mut calls = Vec::new();
        for b in &m.blocks {
            match b {
                Block::Text(t) => text.push(t.as_str()),
                Block::ToolUse { name, input, .. } => calls.push(json!({
                    "function": {"name": name, "arguments": if input.is_object() { input.clone() } else { json!({}) }}
                })),
                Block::ToolResult { content, .. } => {
                    messages.push(json!({"role": "tool", "content": content}));
                }
                Block::Thinking { .. } | Block::RedactedThinking(_) => {}
            }
        }
        if !text.is_empty() || !calls.is_empty() {
            let mut v = json!({"role": m.role.wire(), "content": text.join("\n\n")});
            if !calls.is_empty() {
                v["tool_calls"] = Value::Array(calls);
            }
            messages.push(v);
        }
    }
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.description, "parameters": t.schema}}))
        .collect();
    json!({"model": model, "messages": messages, "tools": tools, "stream": true})
}

/// Tool calls in one NDJSON line (`message.tool_calls`).
pub fn tool_calls(line: &str, n0: usize) -> Vec<Block> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    v["message"]["tool_calls"]
        .as_array()
        .map(|a| {
            a.iter()
                .enumerate()
                .map(|(i, c)| {
                    let args = &c["function"]["arguments"];
                    // Some servers send the arguments as a JSON string.
                    let input = match args {
                        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                        v => v.clone(),
                    };
                    Block::ToolUse {
                        id: c["id"]
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("call_{}", n0 + i)),
                        name: c["function"]["name"].as_str().unwrap_or("").into(),
                        invalid: !input.is_object(),
                        input,
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// An error that means "this model cannot call tools".
pub fn no_tools_error(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("does not support tools") || m.contains("tool") && m.contains("not supported")
}

/// One NDJSON line of a chat stream.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Text(String),
    Done(Usage),
    Error(String),
    Nothing,
}

pub fn parse_line(line: &str) -> Line {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Line::Nothing;
    };
    if let Some(e) = v["error"].as_str() {
        return Line::Error(e.to_owned());
    }
    if v["done"].as_bool() == Some(true) {
        return Line::Done(Usage {
            input_tokens: v["prompt_eval_count"].as_u64().unwrap_or(0),
            output_tokens: v["eval_count"].as_u64().unwrap_or(0),
        });
    }
    match v["message"]["content"].as_str() {
        Some(t) if !t.is_empty() => Line::Text(t.to_owned()),
        _ => Line::Nothing,
    }
}

/// Model names from a `/api/tags` body.
pub fn parse_tags(body: &str) -> Result<Vec<String>, String> {
    let v: Value = serde_json::from_str(body).map_err(|e| format!("tags: {e}"))?;
    let mut names: Vec<String> = v["models"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    Ok(names)
}

/// The installed models (blocking; call it off the UI thread).
pub fn list_models_blocking(url: &str) -> Result<Vec<String>, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let client = super::http_client()?;
        let resp = client
            .get(format!("{}/api/tags", url.trim_end_matches('/')))
            .timeout(std::time::Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| format!("Ollama at {url}: {e}"))?;
        let body = resp.text().await.map_err(|e| e.to_string())?;
        parse_tags(&body)
    })
}

impl AiProvider for Ollama {
    fn label(&self) -> String {
        format!("ollama · {}", self.model)
    }

    fn tools(&self) -> Option<bool> {
        None
    }

    fn step<'a>(
        &'a self,
        req: &'a StepRequest,
        on: &'a (dyn Fn(AiEvent) + Send + Sync),
        cancel: &'a AtomicBool,
    ) -> StepFuture<'a> {
        Box::pin(async move {
            if self.model.trim().is_empty() {
                return Err(StepError::Failed(
                    "pick an Ollama model in Settings → Assistant".into(),
                ));
            }
            let client = super::http_client()?;
            let mut resp = client
                .post(format!("{}/api/chat", self.url.trim_end_matches('/')))
                .header("content-type", "application/json")
                .body(step_body(req, &self.model).to_string())
                .send()
                .await
                .map_err(|e| format!("Ollama at {}: {e}", self.url))?;
            let status = resp.status();
            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                let msg = match parse_line(&text) {
                    Line::Error(e) => e,
                    _ => text.chars().take(200).collect(),
                };
                return Err(if no_tools_error(&msg) {
                    StepError::NoTools(format!("{} does not support tools", self.model))
                } else {
                    StepError::Failed(format!("Ollama: HTTP {}: {msg}", status.as_u16()))
                });
            }
            let mut lines = LineBuffer::default();
            let mut text = String::new();
            let mut blocks_calls: Vec<Block> = Vec::new();
            let mut usage = Usage::default();
            let mut handle = |line: &str| -> Result<(), StepError> {
                blocks_calls.extend(tool_calls(line, blocks_calls.len()));
                match parse_line(line) {
                    Line::Text(t) => {
                        text.push_str(&t);
                        on(AiEvent::Delta(t));
                    }
                    Line::Done(u) => usage = u,
                    Line::Error(e) if no_tools_error(&e) => {
                        return Err(StepError::NoTools(e));
                    }
                    Line::Error(e) => return Err(StepError::Failed(format!("Ollama: {e}"))),
                    Line::Nothing => {}
                }
                Ok(())
            };
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("Ollama stream: {e}"))?
            {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                for line in lines.push(&chunk) {
                    handle(&line)?;
                }
            }
            if let Some(rest) = lines.finish() {
                handle(&rest)?;
            }
            let mut blocks = Vec::new();
            if !text.is_empty() {
                blocks.push(Block::Text(text));
            }
            let stop = if blocks_calls.is_empty() {
                StopReason::EndTurn
            } else {
                StopReason::ToolUse
            };
            blocks.extend(blocks_calls);
            Ok(StepOut {
                blocks,
                stop,
                usage,
            })
        })
    }

    fn stream<'a>(
        &'a self,
        req: &'a ChatRequest,
        on: &'a (dyn Fn(AiEvent) + Send + Sync),
        cancel: &'a AtomicBool,
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            if self.model.trim().is_empty() {
                return Err("pick an Ollama model in Settings → Assistant".into());
            }
            let client = super::http_client()?;
            let mut resp = client
                .post(format!("{}/api/chat", self.url.trim_end_matches('/')))
                .header("content-type", "application/json")
                .body(request_body(req, &self.model).to_string())
                .send()
                .await
                .map_err(|e| format!("Ollama at {}: {e}", self.url))?;
            let status = resp.status();
            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                let msg = match parse_line(&text) {
                    Line::Error(e) => e,
                    _ => text.chars().take(200).collect(),
                };
                return Err(format!("Ollama: HTTP {}: {msg}", status.as_u16()));
            }
            let mut lines = LineBuffer::default();
            let mut usage = Usage::default();
            let handle = |line: &str, usage: &mut Usage| -> Result<(), String> {
                match parse_line(line) {
                    Line::Text(t) => on(AiEvent::Delta(t)),
                    Line::Done(u) => *usage = u,
                    Line::Error(e) => return Err(format!("Ollama: {e}")),
                    Line::Nothing => {}
                }
                Ok(())
            };
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("Ollama stream: {e}"))?
            {
                if cancel.load(Ordering::Relaxed) {
                    on(AiEvent::Note("stopped".into()));
                    return Ok(usage);
                }
                for line in lines.push(&chunk) {
                    handle(&line, &mut usage)?;
                }
            }
            if let Some(rest) = lines.finish() {
                handle(&rest, &mut usage)?;
            }
            Ok(usage)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{Role, Turn};
    use serde_json::json;

    const FIXTURE: &str = r#"{"model":"llama3.2","created_at":"2026-12-05T01:00:00Z","message":{"role":"assistant","content":"select"},"done":false}
{"model":"llama3.2","created_at":"2026-12-05T01:00:00Z","message":{"role":"assistant","content":" 1;"},"done":false}
{"model":"llama3.2","created_at":"2026-12-05T01:00:01Z","message":{"role":"assistant","content":""},"done":true,"done_reason":"stop","total_duration":812000000,"prompt_eval_count":356,"eval_count":9}
"#;

    #[test]
    fn parses_ndjson_stream() {
        let mut buf = LineBuffer::default();
        let mut text = String::new();
        let mut usage = None;
        for chunk in FIXTURE.as_bytes().chunks(11) {
            for line in buf.push(chunk) {
                match parse_line(&line) {
                    Line::Text(t) => text.push_str(&t),
                    Line::Done(u) => usage = Some(u),
                    Line::Error(e) => panic!("{e}"),
                    Line::Nothing => {}
                }
            }
        }
        assert_eq!(text, "select 1;");
        assert_eq!(
            usage,
            Some(Usage {
                input_tokens: 356,
                output_tokens: 9
            })
        );
        assert_eq!(
            parse_line(r#"{"error":"model \"x\" not found, try pulling it first"}"#),
            Line::Error("model \"x\" not found, try pulling it first".into())
        );
    }

    #[test]
    fn tool_calls_and_step_body() {
        let line = r#"{"model":"qwen3","message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"describe_table","arguments":{"table":"shop.orders"}}}]},"done":false}"#;
        let calls = tool_calls(line, 0);
        assert_eq!(
            calls,
            vec![Block::ToolUse {
                id: "call_0".into(),
                name: "describe_table".into(),
                input: json!({"table": "shop.orders"}),
                invalid: false
            }]
        );
        let req = StepRequest {
            system: "s".into(),
            messages: vec![
                crate::ai::Message::text(Role::User, "q"),
                crate::ai::Message {
                    role: Role::Assistant,
                    blocks: calls,
                },
                crate::ai::Message {
                    role: Role::User,
                    blocks: vec![Block::ToolResult {
                        id: "call_0".into(),
                        content: "{}".into(),
                        is_error: false,
                    }],
                },
            ],
            tools: vec![crate::ai::ToolSpec {
                name: "describe_table".into(),
                description: "d".into(),
                schema: json!({"type": "object"}),
            }],
        };
        let b = step_body(&req, "qwen3");
        assert_eq!(
            b["messages"][2]["tool_calls"][0]["function"]["name"],
            "describe_table"
        );
        assert_eq!(b["messages"][3]["role"], "tool");
        assert_eq!(b["tools"][0]["type"], "function");
        assert!(no_tools_error(
            "registry.ollama.ai/library/llama2:latest does not support tools"
        ));
        assert!(!no_tools_error("model not found"));
    }

    #[test]
    fn tags_and_request_body() {
        let tags = r#"{"models":[{"name":"qwen2.5-coder:7b","size":1},{"name":"llama3.2:latest","size":2}]}"#;
        assert_eq!(
            parse_tags(tags).unwrap(),
            vec!["llama3.2:latest".to_owned(), "qwen2.5-coder:7b".to_owned()]
        );
        let req = ChatRequest {
            system: "sys".into(),
            turns: vec![Turn {
                role: Role::User,
                text: "q".into(),
            }],
        };
        let b = request_body(&req, "llama3.2");
        assert_eq!(b["messages"][0]["role"], "system");
        assert_eq!(b["messages"][1]["content"], "q");
        assert_eq!(b["stream"], true);
    }
}
