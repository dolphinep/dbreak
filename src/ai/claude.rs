//! Claude Messages API over raw HTTP (no official Rust SDK): one streaming
//! `POST /v1/messages`, server-sent events parsed by [`SseParser`].
//!
//! The key goes in `x-api-key` and nowhere else: not in logs, errors or
//! `Debug` output.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use super::{AiEvent, AiProvider, ChatFuture, ChatRequest, LineBuffer, Usage};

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

impl AiProvider for Claude {
    fn label(&self) -> String {
        self.model.clone()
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
            // reqwest errors carry the URL, never the headers.
            let mut resp = rb.send().await.map_err(|e| format!("Claude API: {e}"))?;
            let status = resp.status();
            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                return Err(http_error(status.as_u16(), &text));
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
                        Step::Error(e) => return Err(format!("Claude API: {e}")),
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
