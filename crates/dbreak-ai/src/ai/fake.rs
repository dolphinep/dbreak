//! Canned replies for demo and screenshot runs: no network, no key.
//! X9 (4): also scripted tool calls, for the `assistant-tools` demo and the
//! agent-loop tests.

use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use serde_json::json;

use super::{
    AiEvent, AiProvider, Block, ChatFuture, ChatRequest, Role, StepError, StepFuture, StepOut,
    StepRequest, StopReason, Usage,
};

/// One scripted model reply.
#[derive(Debug, Clone, PartialEq)]
pub struct Scripted {
    pub blocks: Vec<Block>,
    pub stop: StopReason,
}

impl Scripted {
    pub fn text(t: &str) -> Self {
        Self {
            blocks: vec![Block::Text(t.into())],
            stop: StopReason::EndTurn,
        }
    }

    /// Calls to `names`, each with an empty input.
    pub fn tools(names: &[&str]) -> Self {
        Self {
            blocks: names
                .iter()
                .enumerate()
                .map(|(i, n)| Block::ToolUse {
                    id: format!("toolu_{i}_{n}"),
                    name: (*n).into(),
                    input: json!({}),
                    invalid: false,
                })
                .collect(),
            stop: StopReason::ToolUse,
        }
    }
}

/// The offline provider. `FakeProvider::default()` = the demo replies.
#[derive(Default)]
pub struct FakeProvider {
    script: Option<Mutex<std::collections::VecDeque<Scripted>>>,
    seen: Mutex<Vec<StepRequest>>,
    no_tools: bool,
    usage: Option<Usage>,
}

impl FakeProvider {
    /// Replies from `script`, one per model call (tests).
    pub fn scripted(script: Vec<Scripted>) -> Self {
        Self {
            script: Some(Mutex::new(script.into())),
            ..Default::default()
        }
    }

    /// Behaves like a backend without tool calling.
    pub fn without_tools(mut self) -> Self {
        self.no_tools = true;
        self
    }

    /// Usage reported by every step.
    pub fn with_usage(mut self, input: u64, output: u64) -> Self {
        self.usage = Some(Usage {
            input_tokens: input,
            output_tokens: output,
        });
        self
    }

    /// The step requests received so far.
    pub fn seen(&self) -> Vec<StepRequest> {
        self.seen.lock().map(|v| v.clone()).unwrap_or_default()
    }
}

/// The `assistant-tools` demo asks this (it starts the scripted tool calls).
pub const TOOLS_DEMO_PROMPT: &str =
    "Which order statuses are most common in shop.orders? Check the data before you answer.";

/// The scripted demo run: step `n` (0-based) after the question.
fn demo_tool_step(n: usize) -> Scripted {
    let call = |id: &str, name: &str, input: serde_json::Value| Block::ToolUse {
        id: id.into(),
        name: name.into(),
        input,
        invalid: false,
    };
    match n {
        0 => Scripted {
            blocks: vec![
                Block::Text("Let me look at the table first.\n".into()),
                call(
                    "toolu_demo_1",
                    "describe_table",
                    json!({"table": "shop.orders"}),
                ),
            ],
            stop: StopReason::ToolUse,
        },
        1 => Scripted {
            blocks: vec![
                Block::Text("status is a text column; counting its values:\n".into()),
                call(
                    "toolu_demo_2",
                    "run_query",
                    json!({"sql": "select status, count(*) as orders from shop.orders group by status order by orders desc", "limit": 20}),
                ),
            ],
            stop: StopReason::ToolUse,
        },
        _ => Scripted::text(concat!(
            "Almost even: paid 134, shipped 133, new 133 (the counts above). ",
            "The newest orders still in new:\n\n",
            "```sql\n",
            "select id, customer_id, placed_at\n",
            "from shop.orders\n",
            "where status = 'new'\n",
            "order by placed_at desc;\n",
            "```"
        )),
    }
}

const QUERY_REPLY: &str = concat!(
    "Join `orders` to `menu` on `menu_id`, keep the last 7 days and rank by quantity:\n\n",
    "```sql\n",
    "select m.name,\n",
    "       sum(o.qty)           as sold,\n",
    "       sum(o.qty * m.price) as revenue\n",
    "from orders o\n",
    "join menu m on m.id = o.menu_id\n",
    "where o.ordered_at >= now() - interval '7 days'\n",
    "group by m.name\n",
    "order by sold desc\n",
    "limit 5;\n",
    "```\n\n",
    "Read-only, so it is safe on prod. Add `m.id` to the `group by` if two items can share a name."
);

const ERROR_REPLY: &str = "PostgreSQL cannot find a column called `nme` in `menu` — it is a typo for `name` \
(the hint points at `menu.name`). The table has `id, name, price, calories, tags, created_at, photo`.\n\n\
```sql\n\
select name, price\n\
from menu\n\
where calories > 300\n\
order by price desc;\n\
```";

/// The canned inline (⌘I) rewrite: the demo asks for last week's new
/// orders, newest first.
const INLINE_REPLY: &str = "```sql\nselect id, customer_id, status, placed_at\nfrom shop.orders\nwhere status = 'new'\n  and placed_at >= now() - interval '7 days'\norder by placed_at desc;\n```";

/// The canned index advice: one useful index and one the pre-check drops
/// (the primary key already covers it).
const INDEX_REPLY: &str = r#"{"suggestions":[{"table":"shop.orders","columns":["status","placed_at"],"kind":"btree","why":"The plan filters shop.orders on status and sorts by placed_at with a sequential scan; this index serves both.","create_sql":"create index orders_status_placed_idx on shop.orders (status, placed_at)"},{"table":"shop.orders","columns":["id"],"kind":"btree","why":"Lookups by id.","create_sql":"create index orders_id_idx on shop.orders (id)"}]}"#;

const PLAN_REPLY: &str = "The planner reads all of `orders` with a sequential scan, then hashes `menu` \
to join. With a few thousand rows that is fine; on a large table filter first and index the join key:\n\n\
```sql\n\
create index if not exists orders_menu_id_idx on orders (menu_id);\n\
```";

const RESULT_REPLY: &str = "**main** leads with 3 of the 8 specials, and 2 of them are active. \
**dessert** has a single dish and it is not active (`active` is NULL), so the dessert slot is empty today. \
Nothing looks broken: the counts add up to 8 and no row has a NULL `kind`.\n\n\
A grouped bar chart shows listed against active dishes per kind:\n\n\
```json\n\
{\"chart\":\"bar\",\"x\":\"kind\",\"y\":[\"dishes\",\"active\"],\"agg\":\"none\"}\n\
```\n\n\
To see which dishes are off:\n\n\
```sql\n\
select title, kind from cafe.specials where active is not true order by kind;\n\
```";

const GENERATOR_REPLY: &str = "Most picks look right. Two changes: `products.sku` reads better as a \
short code than lorem words, and `payments.method` should come from a fixed list:\n\n\
```json\n\
{\"generators\": {\"products.sku\": \"uuid\", \"payments.method\": \"enum pick\", \"customers.full_name\": \"full name\"}}\n\
```\n\n\
Nothing here runs by itself: apply the choices, check the preview, then Apply or open the script in a console.";

fn reply_for(req: &ChatRequest) -> &'static str {
    let last = req
        .turns
        .last()
        .map(|t| t.text.to_ascii_lowercase())
        .unwrap_or_default();
    if last.contains(&super::index_advice::MARK.to_ascii_lowercase()) {
        INDEX_REPLY
    } else if last.contains(&super::inline::MARK.to_ascii_lowercase()) {
        INLINE_REPLY
    } else if last.contains("analyse this result") {
        RESULT_REPLY
    } else if last.contains("test-data generator") {
        GENERATOR_REPLY
    } else if last.contains("error") {
        ERROR_REPLY
    } else if last.contains("plan") {
        PLAN_REPLY
    } else {
        QUERY_REPLY
    }
}

/// Stream `text` word by word.
fn pace(text: &str, on: &(dyn Fn(AiEvent) + Send + Sync)) {
    for piece in text.split_inclusive(' ') {
        on(AiEvent::Delta(piece.to_owned()));
        // A little pacing so the stream is visible (own thread).
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
}

impl AiProvider for FakeProvider {
    fn label(&self) -> String {
        "demo".into()
    }

    fn tools(&self) -> Option<bool> {
        Some(!self.no_tools)
    }

    fn step<'a>(
        &'a self,
        req: &'a StepRequest,
        on: &'a (dyn Fn(AiEvent) + Send + Sync),
        _cancel: &'a AtomicBool,
    ) -> StepFuture<'a> {
        Box::pin(async move {
            if self.no_tools {
                return Err(StepError::NoTools("demo model has no tool calling".into()));
            }
            if let Ok(mut v) = self.seen.lock() {
                v.push(req.clone());
            }
            let next = match &self.script {
                Some(q) => q
                    .lock()
                    .ok()
                    .and_then(|mut q| q.pop_front())
                    .unwrap_or_else(|| Scripted::text("(script ended)")),
                None => {
                    // Demo: the tools script for its prompt, else the canned
                    // text replies of `stream`.
                    let asked = req
                        .messages
                        .iter()
                        .rposition(|m| {
                            m.role == Role::User
                                && m.blocks.iter().any(|b| matches!(b, Block::Text(_)))
                        })
                        .unwrap_or(0);
                    let question = req.messages.get(asked).and_then(|m| {
                        m.blocks.iter().find_map(|b| match b {
                            Block::Text(t) => Some(t.as_str()),
                            _ => None,
                        })
                    });
                    if question == Some(TOOLS_DEMO_PROMPT) {
                        let rounds = req.messages[asked..]
                            .iter()
                            .filter(|m| m.role == Role::Assistant)
                            .count();
                        demo_tool_step(rounds)
                    } else {
                        Scripted::text(reply_for(&req.as_chat()))
                    }
                }
            };
            for b in &next.blocks {
                if let Block::Text(t) = b {
                    if self.script.is_some() {
                        on(AiEvent::Delta(t.clone()));
                    } else {
                        pace(t, on);
                    }
                }
            }
            let usage = self.usage.unwrap_or(Usage {
                input_tokens: (req.system.len() as u64).div_ceil(4),
                output_tokens: 40,
            });
            Ok(StepOut {
                blocks: next.blocks,
                stop: next.stop,
                usage,
            })
        })
    }

    fn stream<'a>(
        &'a self,
        req: &'a ChatRequest,
        on: &'a (dyn Fn(AiEvent) + Send + Sync),
        _cancel: &'a AtomicBool,
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let text = match &self.script {
                Some(_) => "plain chat reply",
                None => reply_for(req),
            };
            pace(text, on);
            Ok(Usage {
                input_tokens: (req.system.len() as u64).div_ceil(4),
                output_tokens: (text.len() as u64).div_ceil(4),
            })
        })
    }
}
