# The Assistant

DBreak's AI features: the chat (⌘⇧I), the agent loop behind it, inline edit
in the console (⌘I), index advice from a plan, and the semantic layer that
feeds them context. One rule holds for all of them:

> **AI never executes writes. Only a click in the app applies a change.**

The model may *read* through a fixed set of read-only tools and may
*propose* changes; DBreak shows every proposal with a preview, and nothing
reaches the database until the user presses Apply (through the prod guard
and the confirmation dialog).

## Providers

Settings → AI → Provider.

| Provider | Endpoint | Key | Tools |
|---|---|---|---|
| Claude | Anthropic Messages API | secret `ai-anthropic-api-key` (or `ANTHROPIC_API_KEY`) | native `tool_use` |
| Ollama | `http://localhost:11434` (configurable) | none | `/api/chat` tools when the model supports them, else plain chat |
| OpenAI-compatible | any base URL (`…/v1` or not, both work) | secret `ai-openai-compatible-api-key`, optional | `tools` / `tool_calls`, can be switched off |
| Fake | — | — | scripted; used by tests and demo modes only |

The OpenAI-compatible provider speaks `POST <base>/v1/chat/completions`
with `stream: true` and `stream_options.include_usage`. Tool calls arrive
as streamed `tool_calls` deltas joined by `index`; their `arguments` are a
JSON string (kept and marked invalid if they do not parse, so the model
sees its own mistake). Tool results go back as `role: "tool"` messages
with `tool_call_id`. A `400` that mentions tools or functions turns tools
off for that provider (`openai_tools = false`, logged) and the question is
answered as a plain chat, like Ollama models without tools. It works with
LM Studio, vLLM, llama.cpp server, OpenRouter and similar servers.

Keys are stored only through the secret store (keychain, encrypted file
or memory; see `SECRETS.md`). Tests and demo modes use the Fake provider
and recorded fixtures: no test makes a network call.

## Agent loop

With Settings → AI → "let the assistant read the database" on (default), a question
in the chat runs a loop (`dbreak-ai/src/ai/agent.rs`):

1. The model gets the conversation, the schema context (see below) and the
   agent tools.
2. If it asks for tools, DBreak runs each call through the same code as the
   MCP server (`dbreak-mcp/src/mcp/agent.rs` → `tools::call_full`), shows a
   **tool card** in the chat (tool, arguments, summary, rows for
   `run_query`), and sends the result back.
3. Repeat until the model answers, or a limit ends the run.

| Limit | Default | Setting |
|---|---|---|
| Rounds (model calls per question) | 8 | Settings → AI → Max rounds |
| Token budget (input + output, whole run; checked before each request against an estimate of it: last step + tool results at 4 characters a token) | 80 000 | Settings → AI → Token budget per question |
| Stop | — | the Stop button in the chat |
| One tool result sent to the model | 32,000 characters | — (the rest is cut with a note; the tool card keeps it all) |

Agent tools are bound to the active console's data source (`source` is
filled in, not chosen by the model): `list_tables`, `describe_table`,
`run_query`, `explain`, `get_erd`, `propose_change`. `run_query` and
`explain` run on a separate read-only session, never the console's. SQL
the model writes *for the user* still arrives as SQL blocks with Insert /
Run buttons; nothing in a reply runs by itself.

When a provider has no tool calling (an Ollama model without tools, or an
OpenAI-compatible server that rejects them), the question is asked again
without tools and answered as a plain chat.

## Proposed changes

`propose_change` (in the chat or from an MCP client) queues statements; it
never runs them. The proposal shows up as a toast, a status-bar badge
("N proposed changes") and a "Review proposed changes…" button on the tool
card. The **Proposed changes** window lists:

* **Pending DDL**: schema changes, one checkbox each.
* **Proposed changes (DML)**: row changes with "≈ N rows (EXPLAIN)", an
  estimate from `EXPLAIN` without `ANALYZE` on a read-only session.

Copy SQL, Discard, or **Apply N…**: Apply re-checks each statement against
the source's access mode, goes through the prod guard and the
confirmation dialog, then runs the checked statements in one transaction
when the engine allows it (all DML, or transactional DDL). The proposal is
marked `applied` / `partially_applied`, and the MCP client can read that
with `get_proposal`. JSON shapes: `MCP.md`.

## AI privacy per data source

Data source editor → "AI privacy", or Settings → AI → the per-source grid.
Saved as `[source.ai] privacy = "…"` in the workspace file; missing means
the default for the group.

| Privacy | Default for | Schema in context | Sample rows in context | Agent / MCP tools | `run_query` result to the model |
|---|---|---|---|---|---|
| `schema_and_samples` | every group but prod | yes | yes, if "share sample rows" is on | all | columns + rows |
| `schema_only` | prod group | yes | no | all | column names + types only (`rows_withheld: true`; no row count; PIVOT column names withheld); rows stay in DBreak's tool card |
| `nothing` | — | no | no | refused with a privacy error | — |

The rule is applied at the tool boundary (`call_full`: `privacy_gate`, then
`privacy_filter`), so the in-app agent, the stdio MCP server and the HTTP
MCP server all get it. The chat chip shows the source's privacy.
`nothing` still sends the text you type and the console text you attach,
but not the last error; under `schema_only` the values an error quotes are
hidden. Changing a source's privacy or access takes effect on the next
question (the agent's read-only session is rebuilt).

## Inline edit (⌘I)

In a console, ⌘I opens a prompt above the caret for the selection, or the
statement under the caret when nothing is selected. The model gets the
same schema context as the chat and must answer with SQL only. DBreak
shows a line diff (removed lines first, then added) with **Accept**,
**Reject** and **Edit** (edit the proposed SQL before accepting). Accept
replaces exactly that range, keeping the original trailing `;` and
whitespace, and is refused if the text changed meanwhile. Esc rejects.
Nothing is run (the log says "inline edit accepted (not run)"). ⌘I can be
rebound in Settings → Keymap (`console.inline_ai`); the chat moved to ⌘⇧I.

## Index advice

In the explain plan view, **Suggest indexes** sends the plan, the query and
the existing indexes of the tables in it, and asks for strict JSON:

```json
[{"table": "shop.orders", "columns": ["customer_id", "created_at"],
  "kind": "btree", "why": "Seq scan with filter on customer_id",
  "create_sql": "CREATE INDEX orders_customer_created_idx ON shop.orders (customer_id, created_at)"}]
```

Every suggestion is pre-checked before it is shown; a dropped one is listed
with its reason:

* `create_sql` must be a single `CREATE [UNIQUE] INDEX` statement;
* the table must exist, and every column in it;
* not equal to, or a leading prefix of, an existing index, primary key or
  unique constraint (e.g. `(id)` is dropped when `orders_pkey` covers it);
* not given twice.

Cards: **Add to Pending DDL** (a proposal from "assistant (index
advice)", applied from the Proposed changes window), Copy, Close.

## Semantic layer

Descriptions help the model use the right table. Two sources, merged per
table and column:

1. database comments (`COMMENT ON` / MySQL `COMMENT`), read with the schema;
2. `semantics.toml` in the workspace folder, which **overrides** a comment;
   a blank value there does not hide the comment.

```toml
[glossary]
GMV = "gross merchandise value: sum of orders.total before refunds"

[table."shop.orders"]
description = "One row per checkout"
columns.status = "new → paid → shipped; cancelled when never paid"
```

Explorer → table → **Describe for AI…** edits a table's entry and the
glossary. A broken `semantics.toml` is reported and never overwritten.
Descriptions go after the schema in the context, within what is left of
the context budget: table lines are cut at 200 characters, column lines at
120, and the rest is counted ("… N more description lines left out"). The
chat chip shows how many descriptions were sent.

## Where the code is

| Piece | Crate / file |
|---|---|
| Providers, agent loop, inline, index advice, context | `dbreak-ai/src/ai/` |
| Tools, privacy, proposals | `dbreak-mcp/src/mcp/` (`tools.rs`, `agent.rs`, `proposals.rs`) |
| Privacy setting, `semantics.toml` | `dbreak-config/src/workspace.rs`, `semantics.rs` |
| Chat, proposals window, inline popup, index advice, Describe | `dbreak/src/app/views/` |

Demo modes (Fake provider, no network): `assistant-tools`,
`proposal-preview`, `assistant-inline`, `index-advice`, `settings-privacy`.
