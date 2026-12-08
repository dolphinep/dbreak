//! X9 (4): any OpenAI-compatible server (`POST {base}/v1/chat/completions`
//! with `stream: true`): hosted gateways, LM Studio, vLLM, llama.cpp
//! server… Written from the public Chat Completions spec: SSE `data:`
//! lines of `chat.completion.chunk` objects, `[DONE]` at the end; tool
//! calls stream as `delta.tool_calls[i]` pieces (id + name first, then
//! `function.arguments` fragments of a JSON string).

use crate::ai::AiResult;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use super::claude::{SseEvent, SseParser};
use super::{
    AiEvent, AiProvider, Block, ChatFuture, ChatRequest, StepError, StepFuture, StepOut,
    StepRequest, StopReason, Usage,
};

pub struct OpenAi {
    /// `https://host/v1` or `http://127.0.0.1:1234` (`/v1` is added).
    pub base_url: String,
    pub model: String,
    /// Bearer key; empty = none (local servers).
    pub key: String,
    /// Tool calling is tried (Settings; turned off after a 400 about tools).
    pub tools: bool,
}

/// `{base}/v1/chat/completions` (no double `/v1`).
pub fn endpoint(base: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    if b.ends_with("/v1") {
        format!("{b}/chat/completions")
    } else {
        format!("{b}/v1/chat/completions")
    }
}

pub fn request_body(req: &ChatRequest, model: &str) -> Value {
    let mut messages = vec![json!({"role": "system", "content": req.system})];
    messages.extend(
        req.turns
            .iter()
            .map(|t| json!({"role": t.role.wire(), "content": t.text})),
    );
    json!({
        "model": model,
        "messages": messages,
        "stream": true,
        "stream_options": {"include_usage": true},
    })
}

/// With `tools`: assistant tool calls carry `arguments` as a JSON string;
/// results go back as `role: "tool"` messages with their `tool_call_id`.
pub fn step_body(req: &StepRequest, model: &str) -> Value {
    let mut messages = vec![json!({"role": "system", "content": req.system})];
    for m in &req.messages {
        let mut text = Vec::new();
        let mut calls = Vec::new();
        for b in &m.blocks {
            match b {
                Block::Text(t) => text.push(t.as_str()),
                Block::ToolUse {
                    id, name, input, ..
                } => calls.push(json!({
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": if input.is_object() { input.to_string() } else { "{}".into() },
                    },
                })),
                Block::ToolResult { id, content, .. } => {
                    messages.push(json!({"role": "tool", "tool_call_id": id, "content": content}));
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
        .map(|t| {
            json!({"type": "function", "function": {
                "name": t.name, "description": t.description, "parameters": t.schema,
            }})
        })
        .collect();
    let mut body = request_body(
        &ChatRequest {
            system: String::new(),
            turns: Vec::new(),
        },
        model,
    );
    body["messages"] = Value::Array(messages);
    body["tools"] = Value::Array(tools);
    body
}

/// A 400 that says the model / server has no tool calling.
pub fn is_no_tools(status: u16, body: &str) -> bool {
    let b = body.to_ascii_lowercase();
    status == 400 && (b.contains("tool") || b.contains("function"))
}

pub fn http_error(status: u16, body: &str) -> String {
    let msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v["error"]["message"]
                .as_str()
                .or(v["error"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body.chars().take(200).collect());
    format!("OpenAI-compatible: HTTP {status}: {msg}")
}

/// One tool call being streamed.
#[derive(Default)]
struct Call {
    id: String,
    name: String,
    args: String,
}

/// Collects a streamed reply: text, tool calls by index, finish reason,
/// usage.
#[derive(Default)]
pub struct StreamAcc {
    text: String,
    calls: Vec<Call>,
    finish: Option<String>,
    pub usage: Usage,
    pub done: bool,
}

impl StreamAcc {
    /// One SSE event; returns text to show, or the server's error.
    pub fn push(&mut self, ev: &SseEvent) -> AiResult<Option<String>> {
        let data = ev.data.trim();
        if data == "[DONE]" {
            self.done = true;
            return Ok(None);
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Ok(None);
        };
        if let Some(e) = v.get("error") {
            return Err(e["message"]
                .as_str()
                .or(e.as_str())
                .unwrap_or("stream error")
                .into());
        }
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            self.usage.input_tokens = u["prompt_tokens"].as_u64().unwrap_or(0);
            self.usage.output_tokens = u["completion_tokens"].as_u64().unwrap_or(0);
        }
        let mut shown = String::new();
        for c in v["choices"].as_array().into_iter().flatten() {
            let d = &c["delta"];
            if let Some(t) = d["content"].as_str() {
                shown.push_str(t);
            }
            for tc in d["tool_calls"].as_array().into_iter().flatten() {
                let i = tc["index"].as_u64().unwrap_or(self.calls.len() as u64) as usize;
                // Review #8: the index comes from the server; a huge one
                // would allocate that many slots.
                if i >= super::MAX_STREAM_INDEX {
                    continue;
                }
                if self.calls.len() <= i {
                    self.calls.resize_with(i + 1, Call::default);
                }
                let call = &mut self.calls[i];
                if let Some(id) = tc["id"].as_str() {
                    call.id = id.to_owned();
                }
                if let Some(n) = tc["function"]["name"].as_str() {
                    // Review #35: OpenAI sends the name once; some compatible
                    // servers repeat the whole name in every chunk. A chunk
                    // that starts with what we have is the name again.
                    if n.starts_with(call.name.as_str()) {
                        n.clone_into(&mut call.name);
                    } else {
                        call.name.push_str(n);
                    }
                }
                if let Some(a) = tc["function"]["arguments"].as_str() {
                    call.args.push_str(a);
                }
            }
            if let Some(f) = c["finish_reason"].as_str() {
                self.finish = Some(f.to_owned());
            }
        }
        self.text.push_str(&shown);
        Ok((!shown.is_empty()).then_some(shown))
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn finish(self) -> StepOut {
        let mut blocks = Vec::new();
        if !self.text.is_empty() {
            blocks.push(Block::Text(self.text));
        }
        let mut any_call = false;
        for (i, c) in self.calls.into_iter().enumerate() {
            if c.name.is_empty() {
                continue;
            }
            any_call = true;
            // Arguments arrive as a JSON string, possibly cut short:
            // validated here, the agent loop answers INVALID_JSON.
            let input = if c.args.trim().is_empty() {
                Some(json!({}))
            } else {
                serde_json::from_str::<Value>(&c.args).ok()
            };
            let invalid = !input.as_ref().is_some_and(Value::is_object);
            blocks.push(Block::ToolUse {
                id: if c.id.is_empty() {
                    format!("call_{i}")
                } else {
                    c.id
                },
                name: c.name,
                input: input.unwrap_or(Value::Null),
                invalid,
            });
        }
        let stop = match self.finish.as_deref() {
            Some(f) => StopReason::parse(f),
            None if any_call => StopReason::ToolUse,
            None => StopReason::EndTurn,
        };
        StepOut {
            blocks,
            stop,
            usage: self.usage,
        }
    }
}

impl OpenAi {
    fn post(&self, client: &reqwest::Client, body: &Value) -> reqwest::RequestBuilder {
        let mut rb = client
            .post(endpoint(&self.base_url))
            .header("content-type", "application/json")
            .body(body.to_string());
        if !self.key.trim().is_empty() {
            rb = rb.bearer_auth(self.key.trim());
        }
        rb
    }

    async fn run(
        &self,
        body: Value,
        on: &(dyn Fn(AiEvent) + Send + Sync),
        cancel: &AtomicBool,
        tools: bool,
    ) -> Result<StepOut, StepError> {
        let client = super::http_client()?;
        let mut resp = self
            .post(&client, &body)
            .send()
            .await
            .map_err(|e| format!("OpenAI-compatible: {e}"))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            let msg = http_error(status.as_u16(), &text);
            return Err(if tools && is_no_tools(status.as_u16(), &text) {
                StepError::NoTools(msg)
            } else {
                StepError::Failed(msg)
            });
        }
        let mut parser = SseParser::default();
        let mut acc = StreamAcc::default();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("OpenAI-compatible stream: {e}"))?
        {
            if cancel.load(Ordering::Relaxed) {
                let mut out = acc.finish();
                out.stop = StopReason::Other("stopped".into());
                return Ok(out);
            }
            for ev in parser.push(&chunk) {
                match acc.push(&ev) {
                    Ok(Some(t)) => on(AiEvent::Delta(t)),
                    Ok(None) => {}
                    Err(e) => return Err(StepError::Failed(format!("OpenAI-compatible: {e}"))),
                }
            }
            if acc.done {
                break;
            }
        }
        let out = acc.finish();
        match out.stop {
            StopReason::MaxTokens => on(AiEvent::Note("reply cut at the token limit".into())),
            StopReason::Refusal => on(AiEvent::Note("the reply was filtered by the server".into())),
            _ => {}
        }
        Ok(out)
    }
}

impl AiProvider for OpenAi {
    fn label(&self) -> String {
        self.model.clone()
    }

    fn tools(&self) -> Option<bool> {
        // Depends on the model behind the URL: tried, and a 400 about
        // tools turns them off (`StepError::NoTools`).
        if self.tools { None } else { Some(false) }
    }

    fn step<'a>(
        &'a self,
        req: &'a StepRequest,
        on: &'a (dyn Fn(AiEvent) + Send + Sync),
        cancel: &'a AtomicBool,
    ) -> StepFuture<'a> {
        Box::pin(async move {
            if !self.tools {
                return Err(StepError::NoTools(
                    "tool calling is off for this server".into(),
                ));
            }
            self.run(step_body(req, &self.model), on, cancel, true)
                .await
        })
    }

    fn stream<'a>(
        &'a self,
        req: &'a ChatRequest,
        on: &'a (dyn Fn(AiEvent) + Send + Sync),
        cancel: &'a AtomicBool,
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            match self
                .run(request_body(req, &self.model), on, cancel, false)
                .await
            {
                Ok(out) => Ok(out.usage),
                Err(StepError::Failed(e) | StepError::NoTools(e)) => Err(e.into()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{Message, Role, ToolSpec};

    /// Written from the public Chat Completions streaming spec (no vendor
    /// sample file): text, then two tool calls whose arguments arrive in
    /// pieces, a finish reason, a usage-only chunk and `[DONE]`.
    const TOOL_STREAM: &str = concat!(
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Checking \"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"the table.\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"type\":\"function\",\"function\":{\"name\":\"describe_table\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"table\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"shop.orders\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_b\",\"type\":\"function\",\"function\":{\"name\":\"run_query\",\"arguments\":\"{\\\"sql\\\":\\\"select 1\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        ": keep-alive comment\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[],\"usage\":{\"prompt_tokens\":812,\"completion_tokens\":41,\"total_tokens\":853}}\n\n",
        "data: [DONE]\n\n",
    );

    fn feed(stream: &str, cut: usize) -> (StreamAcc, String) {
        let mut parser = SseParser::default();
        let mut acc = StreamAcc::default();
        let mut shown = String::new();
        // Odd chunk sizes: events split across reads.
        for chunk in stream.as_bytes().chunks(cut) {
            for ev in parser.push(chunk) {
                if let Some(t) = acc.push(&ev).unwrap() {
                    shown.push_str(&t);
                }
            }
        }
        (acc, shown)
    }

    #[test]
    fn a_name_repeated_in_every_chunk_is_kept_once() {
        let mut acc = StreamAcc::default();
        for (name, args) in [("run_query", "{\"sql\":"), ("run_query", "\"select 1\"}")] {
            let data = json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": "c", "function": {"name": name, "arguments": args}
            }]}}]});
            acc.push(&SseEvent {
                event: String::new(),
                data: data.to_string(),
            })
            .unwrap();
        }
        // A name split over chunks still joins.
        for name in ["describe_", "table"] {
            let data = json!({"choices": [{"delta": {"tool_calls": [{
                "index": 1, "id": "d", "function": {"name": name, "arguments": ""}
            }]}}]});
            acc.push(&SseEvent {
                event: String::new(),
                data: data.to_string(),
            })
            .unwrap();
        }
        let out = acc.finish();
        let names: Vec<&str> = out
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::ToolUse { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names, ["run_query", "describe_table"]);
    }

    #[test]
    fn a_huge_tool_call_index_is_ignored() {
        let mut acc = StreamAcc::default();
        acc.push(&SseEvent {
            event: String::new(),
            data: r#"{"choices":[{"delta":{"tool_calls":[{"index":1000000000000000,"id":"x","function":{"name":"run_query","arguments":"{}"}}]}}]}"#.into(),
        })
        .unwrap();
        assert!(acc.finish().blocks.is_empty());
    }

    #[test]
    fn tool_call_stream_builds_blocks() {
        for cut in [7, 64, 4096] {
            let (acc, shown) = feed(TOOL_STREAM, cut);
            assert!(acc.done);
            assert_eq!(shown, "Checking the table.");
            let out = acc.finish();
            assert_eq!(out.stop, StopReason::ToolUse);
            assert_eq!(out.usage.input_tokens, 812);
            assert_eq!(out.usage.output_tokens, 41);
            assert_eq!(out.blocks.len(), 3);
            assert_eq!(out.blocks[0], Block::Text("Checking the table.".into()));
            assert_eq!(
                out.blocks[1],
                Block::ToolUse {
                    id: "call_a".into(),
                    name: "describe_table".into(),
                    input: json!({"table": "shop.orders"}),
                    invalid: false,
                }
            );
            // Cut-short arguments: kept, marked invalid (never run).
            assert!(matches!(
                &out.blocks[2],
                Block::ToolUse { name, invalid: true, .. } if name == "run_query"
            ));
        }
    }

    #[test]
    fn text_stream_and_errors() {
        let s = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hi\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let (acc, shown) = feed(s, 5);
        assert_eq!(shown, "Hi");
        assert_eq!(acc.finish().stop, StopReason::MaxTokens);
        let mut acc = StreamAcc::default();
        let err = acc.push(&SseEvent {
            event: String::new(),
            data: "{\"error\":{\"message\":\"model overloaded\"}}".into(),
        });
        assert_eq!(err.unwrap_err().to_string(), "model overloaded");
    }

    #[test]
    fn bodies_endpoint_and_no_tools_detection() {
        assert_eq!(
            endpoint("http://127.0.0.1:1234"),
            "http://127.0.0.1:1234/v1/chat/completions"
        );
        assert_eq!(
            endpoint("https://gw.example/v1/"),
            "https://gw.example/v1/chat/completions"
        );
        let req = StepRequest {
            system: "sys".into(),
            messages: vec![
                Message::text(Role::User, "q"),
                Message {
                    role: Role::Assistant,
                    blocks: vec![
                        Block::Text("let me look".into()),
                        Block::ToolUse {
                            id: "call_a".into(),
                            name: "list_tables".into(),
                            input: json!({"schema": "shop"}),
                            invalid: false,
                        },
                    ],
                },
                Message {
                    role: Role::User,
                    blocks: vec![Block::ToolResult {
                        id: "call_a".into(),
                        content: "[]".into(),
                        is_error: false,
                    }],
                },
            ],
            tools: vec![ToolSpec {
                name: "list_tables".into(),
                description: "d".into(),
                schema: json!({"type": "object"}),
            }],
        };
        let b = step_body(&req, "m");
        assert_eq!(b["stream"], true);
        assert_eq!(b["stream_options"]["include_usage"], true);
        let m = b["messages"].as_array().unwrap();
        assert_eq!(m[0]["role"], "system");
        assert_eq!(
            m[2]["tool_calls"][0]["function"]["arguments"],
            "{\"schema\":\"shop\"}"
        );
        assert_eq!(m[2]["tool_calls"][0]["type"], "function");
        assert_eq!(
            m[3],
            json!({"role": "tool", "tool_call_id": "call_a", "content": "[]"})
        );
        assert_eq!(b["tools"][0]["function"]["parameters"]["type"], "object");
        assert!(
            request_body(
                &ChatRequest {
                    system: "s".into(),
                    turns: vec![]
                },
                "m"
            )
            .get("tools")
            .is_none()
        );

        assert!(is_no_tools(
            400,
            "{\"error\":{\"message\":\"this model does not support tools\"}}"
        ));
        assert!(is_no_tools(400, "'tool_choice' is not supported"));
        assert!(!is_no_tools(
            400,
            "{\"error\":{\"message\":\"context length exceeded\"}}"
        ));
        assert!(!is_no_tools(500, "tools exploded"));
        assert_eq!(
            http_error(401, "{\"error\":{\"message\":\"bad key\"}}"),
            "OpenAI-compatible: HTTP 401: bad key"
        );
    }
}
