//! Claude Messages API over raw HTTP (no official Rust SDK): one streaming
//! `POST /v1/messages`, server-sent events parsed by [`SseParser`].
//!
//! The key goes in `x-api-key` and nowhere else: not in logs, errors or
//! `Debug` output.

use crate::ai::AiResult;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use super::{
    AiEvent, AiProvider, Block, ChatFuture, ChatRequest, LineBuffer, StepError, StepFuture,
    StepOut, StepRequest, StopReason, Usage,
};

pub const API_URL: &str = "https://api.anthropic.com";
pub const API_VERSION: &str = "2026-10-21";
/// Output cap per reply (streaming, so no HTTP timeout concern).
pub const MAX_TOKENS: u32 = 16000;
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

pub struct Claude {
    pub key: String,
    pub model: String,
    pub base_url: String,
}

// Never print the key.
impl std::fmt::Debug for Claude {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Claude")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

/// Models that accept server-side refusal fallbacks (`fallbacks: "default"`).
fn takes_fallbacks(model: &str) -> bool {
    [
        "claude-fable-5-2",
        "claude-fable-5-1",
        "claude-opus-5-5",
        "claude-opus-5",
        "claude-sonnet-5-5",
    ]
    .contains(&model)
}

/// The JSON body of a streaming request.
pub fn request_body(req: &ChatRequest, model: &str) -> Value {
    let messages: Vec<Value> = req
        .turns
        .iter()
        .map(|t| json!({"role": t.role.wire(), "content": t.text}))
        .collect();
    let mut body = json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "stream": true,
        "system": req.system,
        "messages": messages,
    });
    if takes_fallbacks(model) {
        body["fallbacks"] = json!("default");
    }
    body
}

/// A content block as the Messages API wants it back.
pub fn block_json(b: &Block) -> Value {
    match b {
        Block::Text(t) => json!({"type": "text", "text": t}),
        Block::Thinking {
            thinking,
            signature,
        } => json!({"type": "thinking", "thinking": thinking, "signature": signature}),
        Block::RedactedThinking(d) => json!({"type": "redacted_thinking", "data": d}),
        Block::ToolUse {
            id, name, input, ..
        } => {
            let input = if input.is_object() {
                input.clone()
            } else {
                json!({})
            };
            json!({"type": "tool_use", "id": id, "name": name, "input": input})
        }
        Block::ToolResult {
            id,
            content,
            is_error,
        } => {
            let mut v = json!({"type": "tool_result", "tool_use_id": id, "content": content});
            if *is_error {
                v["is_error"] = json!(true);
            }
            v
        }
    }
}

/// X9 (4): the body of a streaming request with tools. Thinking blocks of
/// earlier rounds go back unchanged; `tool_choice` stays `auto` (forced
/// tool use is refused by current models).
pub fn step_body(req: &StepRequest, model: &str) -> Value {
    let messages: Vec<Value> = req
        .messages
        .iter()
        .map(|m| {
            json!({
                "role": m.role.wire(),
                "content": m.blocks.iter().map(block_json).collect::<Vec<_>>(),
            })
        })
        .collect();
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "input_schema": t.schema,
                // Inputs stream as they are written; validated before running.
                "eager_input_streaming": true,
            })
        })
        .collect();
    let mut body = json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "stream": true,
        "system": req.system,
        "messages": messages,
    });
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if takes_fallbacks(model) {
        body["fallbacks"] = json!("default");
    }
    body
}

/// Builds the reply's content blocks from the stream of a step.
#[derive(Default)]
pub struct StepAcc {
    blocks: Vec<(String, Block)>,
    /// `partial_json` of the tool_use block being streamed, by index.
    json: Vec<String>,
    pub stop: Option<StopReason>,
    pub usage: Usage,
}

impl StepAcc {
    fn slot(&mut self, i: usize) {
        while self.blocks.len() <= i {
            self.blocks
                .push((String::new(), Block::Text(String::new())));
            self.json.push(String::new());
        }
    }

    /// Feed one event; text deltas come back for streaming.
    pub fn push(&mut self, ev: &SseEvent) -> AiResult<Option<String>> {
        let Ok(v) = serde_json::from_str::<Value>(&ev.data) else {
            return Ok(None);
        };
        let kind = v["type"].as_str().unwrap_or(ev.event.as_str());
        let idx = v["index"].as_u64().unwrap_or(0) as usize;
        // Review #8: the index comes from the server; a huge one would
        // allocate (or loop) up to it.
        if idx >= super::MAX_STREAM_INDEX {
            return Err(format!("content block index {idx} out of range").into());
        }
        match kind {
            "message_start" => {
                let mut u = Usage::default();
                // Only the usage is wanted here; the text steps come later.
                if let Step::Error(e) = interpret(ev, &mut u) {
                    tracing::debug!("message_start: {e}");
                }
                self.usage = u;
            }
            "content_block_start" => {
                self.slot(idx);
                let cb = &v["content_block"];
                let t = cb["type"].as_str().unwrap_or("").to_owned();
                let b = match t.as_str() {
                    "thinking" => Block::Thinking {
                        thinking: cb["thinking"].as_str().unwrap_or("").into(),
                        signature: cb["signature"].as_str().unwrap_or("").into(),
                    },
                    "redacted_thinking" => {
                        Block::RedactedThinking(cb["data"].as_str().unwrap_or("").into())
                    }
                    "tool_use" => Block::ToolUse {
                        id: cb["id"].as_str().unwrap_or("").into(),
                        name: cb["name"].as_str().unwrap_or("").into(),
                        input: json!({}),
                        invalid: false,
                    },
                    _ => Block::Text(cb["text"].as_str().unwrap_or("").into()),
                };
                self.blocks[idx] = (t, b);
            }
            "content_block_delta" => {
                self.slot(idx);
                let d = &v["delta"];
                match (d["type"].as_str(), &mut self.blocks[idx].1) {
                    (Some("text_delta"), Block::Text(t)) => {
                        let s = d["text"].as_str().unwrap_or("");
                        t.push_str(s);
                        return Ok(Some(s.to_owned()));
                    }
                    (Some("thinking_delta"), Block::Thinking { thinking, .. }) => {
                        thinking.push_str(d["thinking"].as_str().unwrap_or(""));
                    }
                    (Some("signature_delta"), Block::Thinking { signature, .. }) => {
                        signature.push_str(d["signature"].as_str().unwrap_or(""));
                    }
                    (Some("input_json_delta"), Block::ToolUse { .. }) => {
                        self.json[idx].push_str(d["partial_json"].as_str().unwrap_or(""));
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                self.slot(idx);
                let raw = std::mem::take(&mut self.json[idx]);
                if let Block::ToolUse { input, invalid, .. } = &mut self.blocks[idx].1 {
                    if raw.trim().is_empty() {
                        *input = json!({});
                    } else {
                        // Eager input streaming: the client validates.
                        match serde_json::from_str::<Value>(&raw) {
                            Ok(v) if v.is_object() => *input = v,
                            _ => {
                                *input = Value::Null;
                                *invalid = true;
                            }
                        }
                    }
                }
            }
            "message_delta" => {
                if let Some(n) = v["usage"]["output_tokens"].as_u64() {
                    self.usage.output_tokens = n;
                }
                if let Some(r) = v["delta"]["stop_reason"].as_str() {
                    self.stop = Some(StopReason::parse(r));
                }
            }
            "error" => {
                return Err(v["error"]["message"]
                    .as_str()
                    .unwrap_or("stream error")
                    .into());
            }
            _ => {}
        }
        Ok(None)
    }

    pub fn finish(self) -> StepOut {
        StepOut {
            blocks: self
                .blocks
                .into_iter()
                .map(|(_, b)| b)
                .filter(|b| !matches!(b, Block::Text(t) if t.is_empty()))
                .collect(),
            stop: self.stop.unwrap_or(StopReason::EndTurn),
            usage: self.usage,
        }
    }
}

/// One server-sent event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

/// Turns lines of an SSE stream into events (blank line = dispatch).
#[derive(Default)]
pub struct SseParser {
    lines: LineBuffer,
    event: String,
    data: Vec<String>,
}

impl SseParser {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        let mut out = Vec::new();
        for line in self.lines.push(chunk) {
            if line.is_empty() {
                if !self.data.is_empty() || !self.event.is_empty() {
                    out.push(SseEvent {
                        event: std::mem::take(&mut self.event),
                        data: std::mem::take(&mut self.data).join("\n"),
                    });
                }
            } else if let Some(v) = line.strip_prefix("event:") {
                self.event = v.trim().to_owned();
            } else if let Some(v) = line.strip_prefix("data:") {
                self.data.push(v.strip_prefix(' ').unwrap_or(v).to_owned());
            }
            // `:` comments and unknown fields are ignored.
        }
        out
    }
}

/// What one event means for the chat.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Text(String),
    Note(String),
    Error(String),
    Stop,
    Nothing,
}

/// Interpret one event, updating `usage` from `message_start` / `message_delta`.
pub fn interpret(ev: &SseEvent, usage: &mut Usage) -> Step {
    let Ok(v) = serde_json::from_str::<Value>(&ev.data) else {
        return Step::Nothing;
    };
    let kind = v["type"].as_str().unwrap_or(ev.event.as_str());
    match kind {
        "message_start" => {
            let u = &v["message"]["usage"];
            usage.input_tokens = u["input_tokens"].as_u64().unwrap_or(0)
                + u["cache_read_input_tokens"].as_u64().unwrap_or(0)
                + u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
            usage.output_tokens = u["output_tokens"].as_u64().unwrap_or(0);
            Step::Nothing
        }
        "content_block_delta" => match v["delta"]["type"].as_str() {
            Some("text_delta") => Step::Text(v["delta"]["text"].as_str().unwrap_or("").to_owned()),
            // Thinking / tool deltas are not shown.
            _ => Step::Nothing,
        },
        "message_delta" => {
            if let Some(n) = v["usage"]["output_tokens"].as_u64() {
                usage.output_tokens = n;
            }
            match v["delta"]["stop_reason"].as_str() {
                Some("max_tokens") => Step::Note("reply cut at the token limit".into()),
                Some("refusal") => Step::Note("the model declined this request".into()),
                _ => Step::Nothing,
            }
        }
        "message_stop" => Step::Stop,
        "error" => Step::Error(
            v["error"]["message"]
                .as_str()
                .unwrap_or("stream error")
                .to_owned(),
        ),
        _ => Step::Nothing,
    }
}

/// `HTTP 401: invalid x-api-key` from an error response body.
pub fn http_error(status: u16, body: &str) -> String {
    let msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_owned))
        .unwrap_or_else(|| body.chars().take(200).collect());
    format!("Claude API: HTTP {status}: {msg}")
}

impl Claude {
    fn post(&self, client: &reqwest::Client, body: &Value) -> reqwest::RequestBuilder {
        let mut rb = client
            .post(format!(
                "{}/v1/messages",
                self.base_url.trim_end_matches('/')
            ))
            .header("x-api-key", &self.key)
            .header("anthropic-version", API_VERSION)
            .header("content-type", "application/json")
            .body(body.to_string());
        if takes_fallbacks(&self.model) {
            rb = rb.header("anthropic-beta", FALLBACK_BETA);
        }
        rb
    }
}

impl AiProvider for Claude {
    fn label(&self) -> String {
        self.model.clone()
    }

    fn tools(&self) -> Option<bool> {
        Some(true)
    }

    fn step<'a>(
        &'a self,
        req: &'a StepRequest,
        on: &'a (dyn Fn(AiEvent) + Send + Sync),
        cancel: &'a AtomicBool,
    ) -> StepFuture<'a> {
        Box::pin(async move {
            let client = super::http_client()?;
            let body = step_body(req, &self.model);
            let mut resp = self
                .post(&client, &body)
                .send()
                .await
                .map_err(|e| format!("Claude API: {e}"))?;
            let status = resp.status();
            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                return Err(StepError::Failed(http_error(status.as_u16(), &text)));
            }
            let mut parser = SseParser::default();
            let mut acc = StepAcc::default();
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("Claude API stream: {e}"))?
            {
                if cancel.load(Ordering::Relaxed) {
                    // Half a reply: no tool runs from it.
                    let mut out = acc.finish();
                    out.stop = StopReason::Other("stopped".into());
                    return Ok(out);
                }
                for ev in parser.push(&chunk) {
                    match acc.push(&ev) {
                        Ok(Some(t)) => on(AiEvent::Delta(t)),
                        Ok(None) => {}
                        Err(e) => return Err(StepError::Failed(format!("Claude API: {e}"))),
                    }
                }
            }
            let out = acc.finish();
            match out.stop {
                StopReason::MaxTokens => on(AiEvent::Note("reply cut at the token limit".into())),
                StopReason::Refusal => on(AiEvent::Note("the model declined this request".into())),
                _ => {}
            }
            Ok(out)
        })
    }

    fn stream<'a>(
        &'a self,
        req: &'a ChatRequest,
        on: &'a (dyn Fn(AiEvent) + Send + Sync),
        cancel: &'a AtomicBool,
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let client = super::http_client()?;
            let body = request_body(req, &self.model);
            // reqwest errors carry the URL, never the headers.
            let mut resp = self
                .post(&client, &body)
                .send()
                .await
                .map_err(|e| format!("Claude API: {e}"))?;
            let status = resp.status();
            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                return Err(http_error(status.as_u16(), &text).into());
            }
            let mut parser = SseParser::default();
            let mut usage = Usage::default();
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("Claude API stream: {e}"))?
            {
                if cancel.load(Ordering::Relaxed) {
                    on(AiEvent::Note("stopped".into()));
                    break;
                }
                for ev in parser.push(&chunk) {
                    match interpret(&ev, &mut usage) {
                        Step::Text(t) => on(AiEvent::Delta(t)),
                        Step::Note(n) => on(AiEvent::Note(n)),
                        Step::Error(e) => return Err(format!("Claude API: {e}").into()),
                        Step::Stop | Step::Nothing => {}
                    }
                }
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

    /// A recorded-shape stream: ping, a thinking block, two text deltas.
    const FIXTURE: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_01\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-5-5\",\"content\":[],\"usage\":{\"input_tokens\":1180,\"cache_read_input_tokens\":20,\"output_tokens\":1}}}\n\
\n\
event: ping\n\
data: {\"type\":\"ping\"}\n\
\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\
\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"\"}}\n\
\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Use \"}}\n\
\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"`limit`.\"}}\n\
\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":42}}\n\
\n\
event: message_stop\n\
data: {\"type\":\"message_stop\"}\n\
\n";

    #[test]
    fn parses_a_stream_split_anywhere() {
        // Feed the fixture in awkward 7-byte chunks.
        let mut p = SseParser::default();
        let mut usage = Usage::default();
        let mut text = String::new();
        let mut stopped = false;
        for chunk in FIXTURE.as_bytes().chunks(7) {
            for ev in p.push(chunk) {
                match interpret(&ev, &mut usage) {
                    Step::Text(t) => text.push_str(&t),
                    Step::Stop => stopped = true,
                    Step::Error(e) => panic!("{e}"),
                    _ => {}
                }
            }
        }
        assert_eq!(text, "Use `limit`.");
        assert!(stopped);
        assert_eq!(
            usage,
            Usage {
                input_tokens: 1200,
                output_tokens: 42
            }
        );
    }

    /// A tool-use turn as the public streaming docs describe it: thinking
    /// with a signature, text, a tool_use whose input arrives in pieces.
    const TOOL_FIXTURE: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_02\",\"role\":\"assistant\",\"content\":[],\"usage\":{\"input_tokens\":900,\"output_tokens\":1}}}\n\
\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\
\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig-abc\"}}\n\
\n\
event: content_block_stop\n\
data: {\"type\":\"content_block_stop\",\"index\":0}\n\
\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\
\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Checking.\"}}\n\
\n\
event: content_block_stop\n\
data: {\"type\":\"content_block_stop\",\"index\":1}\n\
\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_01\",\"name\":\"run_query\",\"input\":{}}}\n\
\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"sql\\\": \\\"select\"}}\n\
\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\" 1\\\"}\"}}\n\
\n\
event: content_block_stop\n\
data: {\"type\":\"content_block_stop\",\"index\":2}\n\
\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":61}}\n\
\n\
event: message_stop\n\
data: {\"type\":\"message_stop\"}\n\
\n";

    #[test]
    fn tool_use_stream_builds_blocks() {
        let mut p = SseParser::default();
        let mut acc = StepAcc::default();
        let mut text = String::new();
        for chunk in TOOL_FIXTURE.as_bytes().chunks(5) {
            for ev in p.push(chunk) {
                if let Some(t) = acc.push(&ev).unwrap() {
                    text.push_str(&t);
                }
            }
        }
        assert_eq!(text, "Checking.");
        let out = acc.finish();
        assert_eq!(out.stop, StopReason::ToolUse);
        assert_eq!(out.usage.output_tokens, 61);
        assert_eq!(
            out.blocks,
            vec![
                Block::Thinking {
                    thinking: String::new(),
                    signature: "sig-abc".into()
                },
                Block::Text("Checking.".into()),
                Block::ToolUse {
                    id: "toolu_01".into(),
                    name: "run_query".into(),
                    input: json!({"sql": "select 1"}),
                    invalid: false
                },
            ]
        );
        // Bad partial JSON marks the call invalid instead of guessing.
        let mut acc = StepAcc::default();
        for (e, d) in [
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t","name":"run_query","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"sql\": \"sel"}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":0}"#,
            ),
        ] {
            acc.push(&SseEvent {
                event: e.into(),
                data: d.into(),
            })
            .unwrap();
        }
        assert!(matches!(
            acc.finish().blocks[0],
            Block::ToolUse { invalid: true, .. }
        ));
    }

    #[test]
    fn a_huge_block_index_is_an_error() {
        let mut acc = StepAcc::default();
        let r = acc.push(&SseEvent {
            event: "content_block_start".into(),
            data: r#"{"type":"content_block_start","index":1000000000000,"content_block":{"type":"text","text":""}}"#.into(),
        });
        assert!(r.is_err());
    }

    #[test]
    fn step_body_replays_blocks_and_declares_tools() {
        let req = StepRequest {
            system: "sys".into(),
            messages: vec![
                crate::ai::Message::text(Role::User, "q"),
                crate::ai::Message {
                    role: Role::Assistant,
                    blocks: vec![
                        Block::Thinking {
                            thinking: String::new(),
                            signature: "s".into(),
                        },
                        Block::ToolUse {
                            id: "t1".into(),
                            name: "list_tables".into(),
                            input: json!({}),
                            invalid: false,
                        },
                    ],
                },
                crate::ai::Message {
                    role: Role::User,
                    blocks: vec![Block::ToolResult {
                        id: "t1".into(),
                        content: "boom".into(),
                        is_error: true,
                    }],
                },
            ],
            tools: vec![crate::ai::ToolSpec {
                name: "list_tables".into(),
                description: "d".into(),
                schema: json!({"type": "object", "properties": {}}),
            }],
        };
        let b = step_body(&req, "claude-sonnet-5-5");
        assert_eq!(b["messages"][1]["content"][0]["type"], "thinking");
        assert_eq!(b["messages"][1]["content"][0]["signature"], "s");
        assert_eq!(b["messages"][1]["content"][1]["type"], "tool_use");
        assert_eq!(b["messages"][2]["content"][0]["tool_use_id"], "t1");
        assert_eq!(b["messages"][2]["content"][0]["is_error"], true);
        assert_eq!(b["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(b["tools"][0]["eager_input_streaming"], true);
        assert!(b.get("tool_choice").is_none());
    }

    #[test]
    fn error_event_and_http_error() {
        let mut u = Usage::default();
        let ev = SseEvent {
            event: "error".into(),
            data: r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#
                .into(),
        };
        assert_eq!(interpret(&ev, &mut u), Step::Error("Overloaded".into()));
        assert_eq!(
            http_error(
                401,
                r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#
            ),
            "Claude API: HTTP 401: invalid x-api-key"
        );
    }

    #[test]
    fn request_body_shape() {
        let req = ChatRequest {
            system: "sys".into(),
            turns: vec![
                Turn {
                    role: Role::User,
                    text: "hi".into(),
                },
                Turn {
                    role: Role::Assistant,
                    text: "hello".into(),
                },
            ],
        };
        let b = request_body(&req, "claude-sonnet-5-5");
        assert_eq!(b["model"], "claude-sonnet-5-5");
        assert_eq!(b["stream"], true);
        assert_eq!(b["system"], "sys");
        assert_eq!(b["max_tokens"], MAX_TOKENS);
        assert_eq!(b["messages"][1]["role"], "assistant");
        assert_eq!(b["messages"][0]["content"], "hi");
        assert_eq!(b["fallbacks"], "default");
        // No sampling parameters (rejected by current API versions).
        assert!(b.get("temperature").is_none());
        let other = request_body(&req, "claude-haiku-5-5");
        assert!(other.get("fallbacks").is_none());
        // The key never appears in Debug output.
        let c = Claude {
            key: "sk-ant-secret".into(),
            model: "m".into(),
            base_url: API_URL.into(),
        };
        assert!(!format!("{c:?}").contains("sk-ant"));
    }
}
