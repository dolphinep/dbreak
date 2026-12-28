# The Assistant

DBreak's AI features: the chat (⌘⇧I), the agent loop behind it, inline edit
in the console (⌘I), index advice from a plan, and the semantic layer that
feeds them context. One rule holds for all of them:

> **AI never executes writes. Only a click in the app applies a change.**

The model may *read* through a fixed set of read-only tools and may
*propose* changes; DBreak shows every proposal with a preview, and nothing
reaches the database until the user presses Apply (through the prod guard
and the confirmation dialog).

**Opening it:** the sparkle toggle in the top bar, right next to the theme
switch (since X11; it used to sit in the activity bar), ⌘⇧I, or "Assistant"
in the command palette. The chat docks on the right of the window; turning
it on puts the cursor in its input. Inline edit stays on ⌘I in the console.

## Providers

Settings → AI → Provider. To switch quickly, click the model chip in the
Assistant's header (`Claude Code · opus`, `claude-sonnet-5-5`, …): it lists
the Claude API models, each enabled agent CLI with its models, the Ollama
models DBreak has seen and the OpenAI-compatible model, and links to
Settings → AI for the rest. A narrow panel hides the chip; the sparkle
icon opens the same menu.

| Provider | Endpoint | Key | Tools |
|---|---|---|---|
| Claude | Anthropic Messages API | secret `ai-anthropic-api-key` (or `ANTHROPIC_API_KEY`) | native `tool_use` |
| Ollama | `http://localhost:11434` (configurable) | none | `/api/chat` tools when the model supports them, else plain chat |
| OpenAI-compatible | any base URL (`…/v1` or not, both work) | secret `ai-openai-compatible-api-key`, optional | `tools` / `tool_calls`, can be switched off |
| Agent CLI (X10) | the CLI you installed (Claude Code, Codex CLI, GitHub Copilot CLI, Gemini CLI) | none in DBreak: the CLI holds its own login | DBreak's tools over a per-run MCP server (below) |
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

## Using your subscription via an agent CLI

Settings → AI → second row, "Your subscription, through its official CLI".
DBreak starts the agent CLI you installed and logged in to, as a
subprocess, and asks it one question at a time. The answer streams into
the chat like any other provider; tool calls show as the usual cards.

**Model.** Settings → AI → Model (or the header menu) passes
`--model <name>` to the CLI; empty = the CLI's own default. Claude Code
offers `sonnet`, `opus`, `haiku`, `fable`; any name the CLI accepts can be
typed.

**Config folder and expired logins.** A CLI keeps its login in its config
folder (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `COPILOT_HOME`,
`GEMINI_CLI_HOME`). DBreak started from the Dock does not have a variable
your terminal sets, so a login made in a terminal (or in another app's
profile) that sets one is not the login DBreak's runs see, and logging in
again there does not fix "OAuth session expired". Either log in with
Settings → AI → Log in in Terminal (or the button under the error, which
types the command with the same folder), or put that folder in Settings →
AI → Config folder. DBreak passes the folder name only and never reads
inside it.

**What DBreak never touches.** It never reads, stores or forwards the
CLI's login: it does not open `~/.claude*`, `~/.codex`, `~/.copilot` or
`~/.gemini`, does not read their keychain entries, and never sets
`ANTHROPIC_API_KEY`, `CLAUDE_CODE_OAUTH_TOKEN`, `OPENAI_API_KEY`,
`GH_TOKEN` / `GITHUB_TOKEN` or `GEMINI_API_KEY`. The child gets a minimal
environment, its own process group, and a private run folder (0700,
files 0600) that is deleted when the answer ends. The environment is
exactly (`agent_cli/process.rs`):

* passed through when set — Unix: `PATH`, `HOME`, `USER`, `LOGNAME`,
  `SHELL`, `LANG`, `LC_ALL`, `LC_CTYPE`, `TMPDIR`, `XDG_CONFIG_HOME`,
  `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_STATE_HOME`, `XDG_RUNTIME_DIR`;
  Windows: `PATH`, `PATHEXT`, `SystemRoot`, `SystemDrive`, `ComSpec`,
  `USERPROFILE`, `USERNAME`, `APPDATA`, `LOCALAPPDATA`, `TEMP`, `TMP`,
  `HOME`; both: the CLIs' config-folder names `CLAUDE_CONFIG_DIR`,
  `CODEX_HOME`, `COPILOT_HOME`, `GEMINI_CLI_HOME` (folder names only, so
  a CLI with a custom folder finds its own login; DBreak never looks
  inside);
* `PATH` with the common install folders (below) put in front;
* `NO_COLOR=1`;
* Codex only: `DBREAK_MCP_BEARER`, DBreak's own per-run secret for the
  per-run server (not a Codex credential). Tests grep that folder and the child's environment for
`sk-ant`, `oauth`, `token`, `api_key` and `cookie`.

**Status without a login.** The status line runs `claude --version` +
`claude auth status --json` (only `loggedIn` and `authMethod` are read;
the e-mail and organisation in that output are never shown or logged),
`codex login status` (exit code only), and only `--version` for Copilot
and Gemini (no status command: the first question tells). **Log in in
Terminal** opens a Terminal tab and *types* the login command
(`claude auth login`, `codex login`, `copilot`, `gemini`) without
pressing Enter; you run it yourself.

**Transport: a per-run MCP server.** For each question with tools allowed
(Settings → AI → "let the assistant read the database"), DBreak starts a
Streamable HTTP MCP server on `127.0.0.1`, port 0 (random), that answers
only requests with `Authorization: Bearer <secret>` (32 random bytes, new
per question, compared in constant time; anything else gets 401). It
serves only the agent tools (`list_tables`, `describe_table`,
`run_query`, `explain`, `get_erd`, `propose_change`), bound to the
console's data source (no `source` argument, no resources), so AI
privacy, the access mode, read-only sessions and `propose_change` apply in
the tool layer exactly as for the built-in providers. Every call's full
output is handed to the chat card, so rows that `schema_only` keeps from
the model still show in the app. The server lives inside the provider and
stops when the answer ends (Stop, timeout or done). Why not the
alternatives: a `dbreak --mcp` child per question would need the source's
password handed to another process and a new session each time; the
in-app MCP toggle (Settings → MCP) is long-lived, lists every source and
is meant for external clients. Each CLI is pointed at this one server;
how far each CLI lets DBreak switch off the user's own MCP servers and
its built-in tools (shell, files, web) differs, and the table says
exactly what is done (review W1):

* **Claude Code**: `--strict-mcp-config` loads only DBreak's server;
  `--setting-sources user` leaves project settings out (your own stay: a
  login helper or proxy may be set there, and so do hooks in them);
  `--tools ""` turns every built-in tool off.
* **Codex CLI**: `--ignore-user-config` (Codex 0.174+) leaves
  `$CODEX_HOME/config.toml` out of the run, so the user's own
  `mcp_servers` never load (nor its model / provider settings: Codex uses
  its default model); the login is still found in `CODEX_HOME`, which
  DBreak passes on as a folder name and never opens. Shell features,
  web search and approvals are switched off with `--disable` / `-c`.
* **GitHub Copilot CLI**: it has no flag that replaces
  `~/.copilot/mcp-config.json` (`--additional-mcp-config` adds to it),
  and a temporary `COPILOT_HOME` would move its login too. So the user's
  own servers may still **start**, but none of their tools is allowed:
  only `--allow-tool dbreak` is, a `-p` run cannot ask for approval
  (Copilot refuses the call), and the run folder is new every time, so
  no saved per-folder approval applies. Every built-in tool is hidden
  (`--excluded-tools`) and every built-in permission kind is denied
  (`--deny-tool shell|write|read|url|memory`; deny beats saved
  approvals). Not tested against the real CLI.
  **The prompt is visible to other local processes (security audit #14).**
  The other three CLIs get the prompt on stdin; Copilot's documented
  programmatic mode takes it only as `-p <prompt>`, with no stdin or
  prompt-file form, and the run cannot read a file instead (`read` is
  denied on purpose). So while a Copilot run is going, its command line —
  DBreak's instructions, the schema summary, sample rows when "share sample
  rows" is on, and the conversation — can be read by any process that can
  list processes (`ps`, `/proc/<pid>/cmdline`), including other accounts on
  a shared Linux host, and a very long conversation can exceed the OS
  argument limit. On a shared machine use another CLI or provider, or turn
  "share sample rows" off. DBreak switches to stdin as soon as the CLI
  documents a way to read the prompt there.
* **Gemini CLI**: `--allowed-mcp-server-names dbreak` and `tools.exclude`
  in the run's own settings file.

Headless `dbreak --mcp` is unchanged.

| CLI | Command | Built-ins off | Per-run server | Login status | Verified |
|---|---|---|---|---|---|
| Claude Code | `claude -p --output-format stream-json --include-partial-messages --no-session-persistence --max-turns N`, prompt on stdin | `--tools ""`, `--strict-mcp-config`, `--setting-sources user`, `--permission-mode dontAsk` | `--mcp-config <run>/mcp.json --allowedTools mcp__dbreak` | `claude auth status --json` | real run (below) + fixtures |
| Codex CLI | `codex exec --json --ephemeral --ignore-user-config --sandbox read-only -C <run> -`, prompt on stdin | `--ignore-user-config` (no user `mcp_servers`), `--disable shell_tool --disable unified_exec`, `approval_policy="never"`, `web_search="disabled"` | `-c mcp_servers.dbreak.url=…` + `bearer_token_env_var="DBREAK_MCP_BEARER"` (the bearer is in the child env, never on the command line) | `codex login status` | real run reached the model (below) + fixtures |
| GitHub Copilot CLI | `copilot -p <prompt> --output-format json` | `--disable-builtin-mcps`, `--excluded-tools=<every built-in tool>`, `--deny-tool` `shell` `write` `read` `url` `memory`, `--no-custom-instructions` (user MCP servers may start; their tools are not allowed) | `--additional-mcp-config @<run>/mcp.json --allow-tool dbreak` | none | fixtures only (not installed here) |
| Gemini CLI (**off by default**) | `gemini --output-format stream-json --skip-trust --allowed-mcp-server-names dbreak -p …` in `<run>/work`, prompt on stdin | `tools.exclude` in `<run>/work/.gemini/settings.json` | `mcpServers.dbreak` (`httpUrl` + header, trusted) in the same file | none | fixtures only |

Antigravity's own CLI (`agy`) is not driven. Program path: found on
`PATH` and in common install folders (`~/.local/bin`, `~/.npm-global/bin`,
Homebrew, …), or set per CLI in Settings. "Max rounds" becomes the CLI's
turn limit where it has one (Claude Code, Gemini); "Timeout per question"
(default 300 s, 30 – 3600) bounds every run. The token budget is not
enforced: the CLI reports usage only at the end. Stop kills the whole
process group. Errors show the CLI's message; a login problem says how to
log in; stderr is shown as a short tail with lines that look like
secrets, tokens or e-mail addresses removed.

**Policy notes (read the page for your own plan).**

- **Claude Code** — code.claude.com/docs/en/legal-and-compliance: a user
  may sign in to the unmodified Claude Code with their own subscription;
  reusing its OAuth credentials in other software is not allowed. DBreak
  runs the binary as installed and never touches its credentials.
- **Codex CLI** — developers.openai.com/codex/auth: signing in with
  ChatGPT is how Codex is used on a subscription. DBreak never reads
  `auth.json` or sets `OPENAI_API_KEY`.
- **GitHub Copilot CLI** — github.blog, "Copilot SDK generally available"
  (2026-06-02): programmatic use of the Copilot CLI is official through
  the SDK, which drives the same `copilot` binary; DBreak runs the binary
  directly (no new dependency). Best effort, untested against the real CLI.
- **Gemini CLI** — geminicli.com, Terms of Service and Privacy Notice:
  the terms do not allow other software to use Gemini CLI's login, and
  headless use from another app has no clear exception. Off by default;
  Settings → AI shows the warning next to the switch.

**Real checks (7 Dec 2026, demo PostgreSQL, privacy `schema_only`).**
Claude Code 2.1.337 on a claude.ai login, "list the tables": one
`list_tables` call through the per-run server (56 ms), a grouped table of
16 tables + 1 view, 6,922 input / 492 output tokens, 7.3 s. Codex CLI
0.174.0 (logged in): the run, server and status line worked; the account
refused the model set in Codex's own configuration (`gpt-5.3-codex` "is not
supported when using Codex with a ChatGPT account"), shown as the chat
error. DBreak passes no model. Since review W1 the run ignores Codex's
own `config.toml` (`--ignore-user-config`), so Codex uses its default
model for the account instead of the one set there. Tests and demos
never start a real CLI: they use a fake script that replays
`dbreak-ai/tests/fixtures/*.jsonl`.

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
| `schema_and_samples` | dev and no group | yes | yes, if "share sample rows" is on | all | Assistant: columns + rows if "share sample rows" is on, else column names + row count (`rows_withheld: true`); external MCP clients: columns + rows |
| `schema_only` | prod and (since X17) staging | yes | no | all | column names + types only (`rows_withheld: true`; no row count; PIVOT column names withheld); rows stay in DBreak's tool card |
| `nothing` | — | no | no | refused with a privacy error | — |

X17: a source whose **Agents see** is `hidden` (`docs/MCP.md` → Agent
permissions) turns AI off for it: while the active console is bound to
it, nothing is sent at all (no chat turn, no ⌘I, no index advice, no Ask
about this result; Describe for AI is disabled). `nothing` still lets
you chat about the SQL text without schema or rows. **Agents may** caps
the Assistant's `propose_change` like any MCP client's, and a session
grant (`docs/MCP.md` → Session grants) raises it for a while.

The rule is applied at the tool boundary (`call_full`: `privacy_gate`, then
`privacy_filter`), so the in-app agent, the stdio MCP server and the HTTP
MCP server all get it.

**Share sample rows** (the rows toggle in the chat header, Settings → AI;
off by default) is the Assistant's switch on top of that (review W2). On
it sends the current result's columns and first 5 rows with each
question, and lets the agent's `run_query` results carry their rows.
Off, no row value goes to the model from the Assistant: no samples in
the context, and `run_query` returns column names and the row count with
`rows_withheld: true` (`AgentTools` → `withhold_shared_rows`); the rows
still show in DBreak's tool card. This holds for every Assistant
provider, the agent CLIs (X10) included, since their per-run MCP server
uses the same `AgentTools`. It does not apply to MCP clients you connect
yourself (`dbreak --mcp`, Settings → MCP): those follow the source's AI
privacy only. The chat chip shows the source's privacy.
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
| Agent CLI provider (X10): process, detection, one parser per CLI | `dbreak-ai/src/ai/agent_cli/` |
| Per-run MCP server for agent CLIs | `dbreak-mcp/src/mcp/server.rs` (`HttpServer::start_agent`) |
| Tools, privacy, proposals | `dbreak-mcp/src/mcp/` (`tools.rs`, `agent.rs`, `proposals.rs`) |
| Privacy setting, `semantics.toml` | `dbreak-config/src/workspace.rs`, `semantics.rs` |
| Chat, proposals window, inline popup, index advice, Describe | `dbreak/src/app/views/` |

Demo modes (Fake provider, no network): `assistant-tools`,
`proposal-preview`, `assistant-inline`, `index-advice`, `settings-privacy`;
X10: `assistant-cli` (a fake `claude` script replays the fixture, no
server) and `settings-ai-cli` (status of the fake CLIs).
