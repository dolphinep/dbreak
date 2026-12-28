//! X9 (4): the Assistant's agent loop. The model may call read-only tools
//! (the MCP server's tool set, see `dbreak-mcp`'s `agent.rs`); DBreak runs
//! each call, sends the result back, and repeats until the model answers,
//! the round limit or the token budget is reached, or the user stops it.
//!
//! The loop never runs anything the model wrote for the *user*: SQL in the
//! final reply still arrives as ```sql blocks with Insert / Run buttons.
//! Every tool call is reported ([`AiEvent::ToolStart`] / [`AiEvent::ToolEnd`])
//! so the chat can show exactly what ran.

use crate::ai::AiResult;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde_json::Value;

use super::{
    AiEvent, AiJob, AiProvider, Block, Message, Role, StepError, StepRequest, StopReason, ToolSpec,
    Usage,
};

/// Default round limit (model calls) per question.
pub const MAX_ROUNDS: usize = 8;
/// Review #13: the most tool calls run from one model reply; the rest get
/// an error result without running.
pub const MAX_TOOLS_PER_ROUND: usize = 16;
/// Default token budget per question (input + output, all rounds).
pub const TOKEN_BUDGET: u64 = 80_000;
/// Review #8: the most characters of one tool result sent to the model
/// (~8k tokens); the rest is cut with a note, the tool card keeps it all.
pub const TOOL_RESULT_CHARS: usize = 32_000;

/// `text` cut to [`TOOL_RESULT_CHARS`] characters, saying so.
pub fn clip_for_model(text: &str) -> String {
    match text.char_indices().nth(TOOL_RESULT_CHARS) {
        None => text.to_owned(),
        Some((at, _)) => format!(
            "{}\n… [cut by DBreak: {} more characters; ask for fewer rows or columns]",
            &text[..at],
            text[at..].chars().count()
        ),
    }
}

/// Rows a tool card keeps for the user (MCP tools and agent CLIs alike).
pub const CARD_ROWS: usize = 50;

/// Rows shown to the user in a tool card.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ShownRows {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
}

/// The outcome of one tool call.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ToolOutput {
    /// What goes back to the model (`tool_result`).
    pub for_model: String,
    pub is_error: bool,
    /// One line for the card: "12 rows", "3 tables", the error.
    pub summary: String,
    /// Rows the card shows the user (also when they were withheld from
    /// the model by the source's privacy setting).
    pub shown: Option<ShownRows>,
    /// The rows did not go to the model (privacy `schema_only`).
    pub withheld: bool,
}

impl ToolOutput {
    pub fn error(msg: impl Into<String>) -> Self {
        let m = msg.into();
        Self {
            for_model: m.clone(),
            is_error: true,
            summary: m,
            ..Default::default()
        }
    }
}

/// Runs the tools the model asks for. Implementations must be read-only.
pub trait ToolExec: Send + Sync {
    fn specs(&self) -> Vec<ToolSpec>;
    fn call(&self, name: &str, input: &Value) -> ToolOutput;
}

/// No tools at all (privacy `nothing`, or no connected source).
pub struct NoTools;

impl ToolExec for NoTools {
    fn specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }
    fn call(&self, name: &str, _input: &Value) -> ToolOutput {
        ToolOutput::error(format!("no tool `{name}` here"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_rounds: usize,
    pub token_budget: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_rounds: MAX_ROUNDS,
            token_budget: TOKEN_BUDGET,
        }
    }
}

/// How a run ended (besides an error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The model answered.
    Answered,
    /// The user pressed Stop.
    Stopped,
    /// `max_rounds` model calls and it still wanted tools.
    RoundLimit,
    /// The token budget was used up.
    Budget,
    /// The reply was cut at the output limit or refused; no tools ran.
    Cut,
    /// The provider has no tool calling: answered as a plain chat.
    NoTools,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub end: End,
    pub rounds: usize,
    pub tool_calls: usize,
    pub usage: Usage,
}

fn add(u: &mut Usage, v: Usage) {
    u.input_tokens += v.input_tokens;
    u.output_tokens += v.output_tokens;
}

/// The loop. `req.messages` is the conversation so far (ending with the
/// user's question); `exec` runs the tools.
pub async fn run(
    provider: &dyn AiProvider,
    mut req: StepRequest,
    exec: &dyn ToolExec,
    limits: Limits,
    on: &(dyn Fn(AiEvent) + Send + Sync),
    cancel: &AtomicBool,
) -> AiResult<Outcome> {
    let mut out = Outcome {
        end: End::Answered,
        rounds: 0,
        tool_calls: 0,
        usage: Usage::default(),
    };
    let stopped = |o: &mut Outcome| {
        on(AiEvent::Note("stopped".into()));
        o.end = End::Stopped;
    };
    loop {
        if cancel.load(Ordering::Relaxed) {
            stopped(&mut out);
            return Ok(out);
        }
        out.rounds += 1;
        let step = match provider.step(&req, on, cancel).await {
            Ok(s) => s,
            Err(StepError::NoTools(why)) if out.tool_calls == 0 => {
                // Plain chat instead, and say so under the reply.
                on(AiEvent::Note(format!("tools off: {why}")));
                let u = provider.stream(&req.as_chat(), on, cancel).await?;
                add(&mut out.usage, u);
                out.end = End::NoTools;
                return Ok(out);
            }
            Err(StepError::NoTools(e) | StepError::Failed(e)) => return Err(e.into()),
        };
        let step_tokens = step.usage.input_tokens + step.usage.output_tokens;
        add(&mut out.usage, step.usage);
        let uses: Vec<(String, String, Value, bool)> = step
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::ToolUse {
                    id,
                    name,
                    input,
                    invalid,
                } => Some((id.clone(), name.clone(), input.clone(), *invalid)),
                _ => None,
            })
            .collect();
        req.messages.push(Message {
            role: Role::Assistant,
            blocks: step.blocks,
        });
        // Stopped while the reply came in: what arrived is not an answer.
        if cancel.load(Ordering::Relaxed) {
            stopped(&mut out);
            return Ok(out);
        }
        match step.stop {
            StopReason::MaxTokens | StopReason::Refusal if !uses.is_empty() => {
                on(AiEvent::Note(
                    "the reply was cut before its tool calls finished; nothing ran".into(),
                ));
                out.end = End::Cut;
                return Ok(out);
            }
            StopReason::ToolUse if !uses.is_empty() => {}
            _ => return Ok(out),
        }
        if cancel.load(Ordering::Relaxed) {
            stopped(&mut out);
            return Ok(out);
        }
        let used = out.usage.input_tokens + out.usage.output_tokens;
        if used >= limits.token_budget {
            on(AiEvent::Note(format!(
                "token budget used up ({used} of {}): stopped before running more tools",
                limits.token_budget
            )));
            out.end = End::Budget;
            return Ok(out);
        }
        if out.rounds >= limits.max_rounds {
            on(AiEvent::Note(format!(
                "stopped after {} rounds; ask again to continue",
                limits.max_rounds
            )));
            out.end = End::RoundLimit;
            return Ok(out);
        }
        let mut results = Vec::new();
        for (k, (id, name, input, invalid)) in uses.into_iter().enumerate() {
            if k >= MAX_TOOLS_PER_ROUND {
                // Every tool_use needs a result; these never run.
                results.push(Block::ToolResult {
                    id,
                    content: format!(
                        "TOO_MANY_TOOL_CALLS: at most {MAX_TOOLS_PER_ROUND} tool calls run per reply; this one did not run"
                    ),
                    is_error: true,
                });
                continue;
            }
            if cancel.load(Ordering::Relaxed) {
                // Every tool_use needs a result before the next call.
                results.push(Block::ToolResult {
                    id,
                    content: "stopped by the user".into(),
                    is_error: true,
                });
                continue;
            }
            on(AiEvent::ToolStart {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            });
            let t0 = Instant::now();
            let res = if invalid || !input.is_object() {
                ToolOutput::error("INVALID_JSON: the tool input was not a JSON object; call again")
            } else {
                exec.call(&name, &input)
            };
            out.tool_calls += 1;
            results.push(Block::ToolResult {
                id: id.clone(),
                content: clip_for_model(&res.for_model),
                is_error: res.is_error,
            });
            on(AiEvent::ToolEnd {
                id,
                ms: t0.elapsed().as_millis(),
                out: res,
            });
        }
        // Review #7: the next request carries this step's input and output
        // again plus the tool results, so check the budget against that
        // estimate (4 characters a token) before sending it, not after.
        let result_chars: usize = results
            .iter()
            .map(|b| match b {
                Block::ToolResult { content, .. } => content.len(),
                _ => 0,
            })
            .sum();
        let next = step_tokens + result_chars as u64 / 4;
        let used = out.usage.input_tokens + out.usage.output_tokens;
        if used.saturating_add(next) > limits.token_budget {
            on(AiEvent::Note(format!(
                "token budget: the next request would need about {next} more tokens \
                 ({used} of {} used); stopped before sending the tool results",
                limits.token_budget
            )));
            out.end = End::Budget;
            return Ok(out);
        }
        req.messages.push(Message {
            role: Role::User,
            blocks: results,
        });
    }
}

/// Run the loop on a background thread (on the runtime `rt`); events
/// (text, tool cards, notes, then `Done` or `Error`) arrive on the job's
/// channel.
pub fn spawn(
    provider: Box<dyn AiProvider>,
    req: StepRequest,
    exec: Arc<dyn ToolExec>,
    limits: Limits,
    rt: tokio::runtime::Handle,
    repaint: impl Fn() + Send + Sync + 'static,
) -> AiJob {
    super::job("dbreak-ai-agent", repaint, move |send, stop| {
        let o = rt.block_on(run(
            provider.as_ref(),
            req,
            exec.as_ref(),
            limits,
            send,
            stop,
        ))?;
        if o.tool_calls > 0 {
            send(AiEvent::Note(format!(
                "{} tool call{} in {} round{}",
                o.tool_calls,
                if o.tool_calls == 1 { "" } else { "s" },
                o.rounds,
                if o.rounds == 1 { "" } else { "s" }
            )));
        }
        Ok(o.usage)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::fake::{FakeProvider, Scripted};
    use serde_json::json;
    use std::sync::Mutex;

    /// Records the calls; `fail` makes that tool return an error.
    struct Tools {
        calls: Mutex<Vec<String>>,
        fail: &'static str,
        cancel_after: Option<Arc<AtomicBool>>,
    }

    impl Tools {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail: "",
                cancel_after: None,
            }
        }
    }

    impl ToolExec for Tools {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: "list_tables".into(),
                description: "d".into(),
                schema: json!({"type": "object"}),
            }]
        }
        fn call(&self, name: &str, _input: &Value) -> ToolOutput {
            self.calls.lock().unwrap().push(name.to_owned());
            if let Some(c) = &self.cancel_after {
                c.store(true, Ordering::Relaxed);
            }
            if name == self.fail {
                return ToolOutput::error("refused: not a read-only statement");
            }
            ToolOutput {
                for_model: format!("{name} ok"),
                summary: "ok".into(),
                ..Default::default()
            }
        }
    }

    fn use_(id: &str, name: &str) -> Block {
        Block::ToolUse {
            id: id.into(),
            name: name.into(),
            input: json!({}),
            invalid: false,
        }
    }

    fn req() -> StepRequest {
        StepRequest {
            system: "s".into(),
            messages: vec![Message::text(Role::User, "how many orders?")],
            tools: Vec::new(),
        }
    }

    fn drive(
        p: &FakeProvider,
        t: &Tools,
        limits: Limits,
        cancel: &AtomicBool,
    ) -> (AiResult<Outcome>, Vec<AiEvent>) {
        let events = Mutex::new(Vec::new());
        let on = |e: AiEvent| events.lock().unwrap().push(e);
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let r = rt.block_on(run(p, req(), t, limits, &on, cancel));
        (r, events.into_inner().unwrap())
    }

    #[test]
    fn tool_round_trip_then_answer() {
        let p = FakeProvider::scripted(vec![
            Scripted::tools(&["list_tables", "run_query"]),
            Scripted::text("There are 12 orders."),
        ]);
        let t = Tools::new();
        let (r, ev) = drive(&p, &t, Limits::default(), &AtomicBool::new(false));
        let o = r.unwrap();
        assert_eq!(o.end, End::Answered);
        assert_eq!((o.rounds, o.tool_calls), (2, 2));
        assert_eq!(*t.calls.lock().unwrap(), ["list_tables", "run_query"]);
        let starts = ev
            .iter()
            .filter(|e| matches!(e, AiEvent::ToolStart { .. }))
            .count();
        let ends = ev
            .iter()
            .filter(|e| matches!(e, AiEvent::ToolEnd { .. }))
            .count();
        assert_eq!((starts, ends), (2, 2));
        assert!(ev.contains(&AiEvent::Delta("There are 12 orders.".into())));
        // The second call saw both results, in one user message.
        let seen = p.seen();
        let last = seen.last().unwrap();
        let results: Vec<_> = last
            .messages
            .last()
            .unwrap()
            .blocks
            .iter()
            .filter(|b| matches!(b, Block::ToolResult { .. }))
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(last.messages.len(), 3);
    }

    /// Review #13: one reply asking for many tools runs the first
    /// MAX_TOOLS_PER_ROUND; the others get an error result and never run.
    #[test]
    fn one_reply_runs_at_most_the_per_round_cap() {
        let names = vec!["list_tables"; MAX_TOOLS_PER_ROUND + 5];
        let p = FakeProvider::scripted(vec![Scripted::tools(&names), Scripted::text("done")]);
        let t = Tools::new();
        let (r, _) = drive(&p, &t, Limits::default(), &AtomicBool::new(false));
        let o = r.unwrap();
        assert_eq!(o.tool_calls, MAX_TOOLS_PER_ROUND);
        assert_eq!(t.calls.lock().unwrap().len(), MAX_TOOLS_PER_ROUND);
        let seen = p.seen();
        let results: Vec<_> = seen
            .last()
            .unwrap()
            .messages
            .last()
            .unwrap()
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::ToolResult {
                    content, is_error, ..
                } => Some((content.clone(), *is_error)),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), MAX_TOOLS_PER_ROUND + 5);
        assert!(
            results[MAX_TOOLS_PER_ROUND..]
                .iter()
                .all(|(c, e)| *e && c.starts_with("TOO_MANY"))
        );
    }

    #[test]
    fn round_limit_stops_before_running_more_tools() {
        let p = FakeProvider::scripted(vec![Scripted::tools(&["list_tables"]); 10]);
        let t = Tools::new();
        let limits = Limits {
            max_rounds: 3,
            token_budget: u64::MAX,
        };
        let (r, ev) = drive(&p, &t, limits, &AtomicBool::new(false));
        let o = r.unwrap();
        assert_eq!(o.end, End::RoundLimit);
        assert_eq!(o.rounds, 3);
        // Tools ran after rounds 1 and 2 only.
        assert_eq!(t.calls.lock().unwrap().len(), 2);
        assert!(
            ev.iter()
                .any(|e| matches!(e, AiEvent::Note(n) if n.contains("stopped after 3 rounds")))
        );
    }

    #[test]
    fn stop_between_tools_answers_every_call() {
        let cancel = Arc::new(AtomicBool::new(false));
        let p = FakeProvider::scripted(vec![
            Scripted::tools(&["list_tables", "describe_table"]),
            Scripted::text("never"),
        ]);
        let mut t = Tools::new();
        t.cancel_after = Some(cancel.clone());
        let (r, ev) = drive(&p, &t, Limits::default(), &cancel);
        let o = r.unwrap();
        assert_eq!(o.end, End::Stopped);
        // The first tool ran and pressed Stop; the second never ran.
        assert_eq!(*t.calls.lock().unwrap(), ["list_tables"]);
        assert_eq!(p.seen().len(), 1, "no second model call");
        assert!(ev.contains(&AiEvent::Note("stopped".into())));
        // Stopped before the first round: nothing at all.
        let p = FakeProvider::scripted(vec![Scripted::text("x")]);
        let (r, _) = drive(&p, &Tools::new(), Limits::default(), &AtomicBool::new(true));
        assert_eq!(r.unwrap().rounds, 0);
        assert!(p.seen().is_empty());
    }

    #[test]
    fn a_tool_error_goes_back_to_the_model() {
        let p = FakeProvider::scripted(vec![
            Scripted::tools(&["run_query"]),
            Scripted::text("That statement was refused; here is a read-only one."),
        ]);
        let mut t = Tools::new();
        t.fail = "run_query";
        let (r, ev) = drive(&p, &t, Limits::default(), &AtomicBool::new(false));
        assert_eq!(r.unwrap().end, End::Answered);
        let end = ev
            .iter()
            .find_map(|e| match e {
                AiEvent::ToolEnd { out, .. } => Some(out.clone()),
                _ => None,
            })
            .unwrap();
        assert!(end.is_error);
        let seen = p.seen();
        assert!(seen[1].messages.last().unwrap().blocks.iter().any(|b| matches!(
            b,
            Block::ToolResult { is_error: true, content, .. } if content.starts_with("refused")
        )));
    }

    #[test]
    fn budget_exhausted_stops_the_loop() {
        // Each fake step reports ~1000 tokens.
        let p =
            FakeProvider::scripted(vec![Scripted::tools(&["list_tables"]); 5]).with_usage(900, 100);
        let t = Tools::new();
        let limits = Limits {
            max_rounds: 8,
            token_budget: 2500,
        };
        let (r, ev) = drive(&p, &t, limits, &AtomicBool::new(false));
        let o = r.unwrap();
        assert_eq!(o.end, End::Budget);
        // Review #7: after round 2 (2000 used) the third request would
        // carry ~2000 more, past 2500, so it is never sent.
        assert_eq!(o.rounds, 2);
        assert_eq!(o.usage.input_tokens + o.usage.output_tokens, 2000);
        assert_eq!(p.seen().len(), 2);
        assert_eq!(t.calls.lock().unwrap().len(), 2);
        assert!(
            ev.iter()
                .any(|e| matches!(e, AiEvent::Note(n) if n.starts_with("token budget")))
        );
    }

    #[test]
    fn invalid_input_and_cut_replies_never_run_tools() {
        let p = FakeProvider::scripted(vec![
            Scripted {
                blocks: vec![Block::ToolUse {
                    id: "t1".into(),
                    name: "run_query".into(),
                    input: Value::Null,
                    invalid: true,
                }],
                stop: StopReason::ToolUse,
            },
            Scripted::text("ok"),
        ]);
        let t = Tools::new();
        let (r, _) = drive(&p, &t, Limits::default(), &AtomicBool::new(false));
        assert_eq!(r.unwrap().end, End::Answered);
        assert!(t.calls.lock().unwrap().is_empty());
        let cut = FakeProvider::scripted(vec![Scripted {
            blocks: vec![use_("t1", "run_query")],
            stop: StopReason::MaxTokens,
        }]);
        let (r, _) = drive(&cut, &t, Limits::default(), &AtomicBool::new(false));
        assert_eq!(r.unwrap().end, End::Cut);
        assert!(t.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn a_provider_without_tools_falls_back_to_plain_chat() {
        let p = FakeProvider::scripted(Vec::new()).without_tools();
        let (r, ev) = drive(
            &p,
            &Tools::new(),
            Limits::default(),
            &AtomicBool::new(false),
        );
        assert_eq!(r.unwrap().end, End::NoTools);
        assert!(
            ev.iter()
                .any(|e| matches!(e, AiEvent::Note(n) if n.starts_with("tools off")))
        );
        assert!(ev.iter().any(|e| matches!(e, AiEvent::Delta(_))));
    }

    #[test]
    fn long_tool_results_are_cut_for_the_model() {
        let short = "abc";
        assert_eq!(clip_for_model(short), short);
        let long = "é".repeat(TOOL_RESULT_CHARS + 10);
        let cut = clip_for_model(&long);
        assert!(cut.starts_with(&"é".repeat(TOOL_RESULT_CHARS)));
        assert!(
            cut.ends_with("10 more characters; ask for fewer rows or columns]"),
            "{cut}"
        );
    }
}
