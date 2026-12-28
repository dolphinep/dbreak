# MCP server

DBreak exposes its data sources to MCP clients (Claude Code, Claude
Desktop, Cursor, …) with a small tool set. Two transports, same tools:

* **stdio**: `dbreak --mcp` (add `-w <workspace>` for another workspace).
  Headless; logs go to stderr through `tracing` (the start line and one
  line per call at `info`, shown by default in this mode; `DBREAK_LOG`
  changes it), stdout is the protocol. A Save-mode source's password is
  read from the keychain the first time that source connects, never at
  start (`DBREAK_NO_KEYCHAIN=1` keeps it to memory only).
* **Streamable HTTP**: Settings → MCP → HTTP server, on
  `http://127.0.0.1:<port>/mcp` (loopback only, `Host` checked). Calls are
  logged in the Output panel.

Settings → MCP shows ready-to-paste client snippets for both.

X10 adds a third, private use of the HTTP transport: when the Assistant
runs through an agent CLI (`ASSISTANT.md` → "Using your subscription via
an agent CLI"), `HttpServer::start_agent` serves one question on a random
loopback port behind a per-run bearer, with only the agent tools bound to
the console's source. It stops with the answer; its calls are logged in
Settings → MCP prefixed `agent CLI`.

The in-app Assistant's agent uses the same implementation
(`dbreak-mcp/src/mcp/tools.rs` → `call_full`), so the rules below hold
for it too (`ASSISTANT.md`).

## Tools

| Tool | Read-only hint | What it does |
|---|---|---|
| `list_sources` | yes | name, `id`, engine, database, group, `read_only`, `access`, `ai_privacy`, `server`; a server source is followed by its databases (X12, below) |
| `list_tables` | yes | tables and views with row estimates, optional `schema` |
| `describe_table` | yes | columns, keys, foreign keys, indexes, constraints |
| `run_query` | yes | ONE read-only statement, up to `limit` rows (default 100, max 1000; sent as written, DBreak stops reading) |
| `explain` | yes | the plan, `EXPLAIN` without `ANALYZE` |
| `get_erd` | yes | tables + relations as JSON |
| `propose_change` | **no** (changes the inbox, never the database) | queue DDL / DML for review in DBreak |
| `get_proposal` | yes | status of a proposal |

No tool is destructive (`destructiveHint: false`). `run_query` refuses
writes, DDL and multiple statements, and its session is read-only too.
Review round (7 Dec 2026): on PostgreSQL the backend sets
`default_transaction_read_only` again before every query, and `run_query` /
`explain` also refuse `set_config`, MySQL `/*! … */` comments, functions
that read files (`read_text`, `read_csv`, … on DuckDB; `load_file`,
`pg_read_file`, `lo_import`, …), a quoted path anywhere a table goes on
DuckDB (`FROM`, `TABLE`, `DESCRIBE`, `t: 'path'` …), DuckDB's `query()`, and
text that ends inside a string, a quoted name or a comment. All of it is read
by the source engine's own rules (`dbreak-core/src/lex.rs`).
Sessions: one per source, opened on first use; at most 8 stay open (the
least recently used closes first) and one unused for 10 minutes closes
(X15: checked every 30 s by headless `dbreak --mcp` and by the app's frame
timer, not only at the next request). A lost connection reconnects
transparently (`docs/CONNECTIONS.md`).

## Server sources (X12)

A PostgreSQL / MySQL source saved without a database is a **server
source**. `list_sources` marks it `"server": true` and follows it with one
entry per database on the server (the same list the explorer shows:
PostgreSQL without templates and databases that refuse connections, MySQL
without `information_schema`, `performance_schema`, `mysql` and `sys`):

```json
[
  {"name": "pg16", "id": "ds-1", "engine": "PostgreSQL", "database": "",
   "server": true, "databases": 2, "group": "dev", "read_only": false,
   "access": "full", "ai_privacy": "schema_and_samples"},
  {"name": "pg16 / shop", "id": "ds-1/shop", "engine": "PostgreSQL",
   "database": "shop", "server": false, "parent": "pg16", "group": "dev",
   "read_only": false, "access": "full", "ai_privacy": "schema_and_samples"}
]
```

* Pass a database's `name` (`pg16 / shop`; spaces around `/` optional,
  case ignored like every source name) or `id` (`ds-1/shop`) as `source`
  to any tool. It connects to that database with every setting of the
  server (host, user, SSH, access mode, AI privacy) and the server's
  password, read-only, on first use, and keeps that session like any
  source (see Sessions above). The server's own session only lists the
  databases.
* Listing connects to the server (each `list_sources` call asks it again).
  When it cannot, the server entry carries `databases_error` instead of
  `databases` and the tools still take a database by name.
* A database the app has opened (in-app HTTP server) is listed once, under
  its server.
* X15: a server source that shows only some of its databases
  (`databases = [...]` in workspace.toml, chosen in the explorer) lists only
  those; `databases` counts them and `hidden` says how many more the server
  has (no `hidden` key when every database is shown). A hidden database
  still works as `source` when named.
* X18: the explorer's schema / table choice ("Choose what to show…":
  `schemas`, `tables`, `db_shown`, and the "everything" toggle `show_all`)
  is a view preference, not a privacy gate: `list_sources`, the schema
  tools and the `schema://` resources ignore it, and agents see every
  schema and table their See / privacy settings allow (X17). Hide a
  source from agents with **Agents see**, not with the explorer. The
  `databases` choice above keeps its X15 meaning whatever the toggle says.
* `id` and `server` are on every entry, `parent` only on databases; the
  older fields keep their names and meaning.

## Proposals: `propose_change` / `get_proposal`

An MCP client never applies anything. It proposes; the user reviews in
DBreak (Proposed changes window) and clicks Apply or Discard.

```json
// propose_change arguments
{
  "source": "shop",
  "statements": [
    "update shop.orders set status = 'paid' where id = 7",
    "create index orders_status_idx on shop.orders (status)"
  ],
  "reason": "Order 7 was paid by bank transfer; status lookups scan the table."
}
```

* 1 to 50 statements; an item may hold several statements separated by
  `;`, they are split and counted one by one.
* Each statement is classified with DBreak's own SQL classifier:
  reads are refused ("use run_query"), DML is `dml`, DDL is `ddl`, and
  `destructive` is recorded as the classifier sees it (e.g. DROP,
  TRUNCATE).
* Access mode of the source: `read-only` refuses every proposal;
  `read-write` refuses DDL; `full` takes both.
* AI privacy `nothing` refuses the call like every other tool.

```json
// propose_change result
{
  "proposal_id": "p19a3…-4242-1",
  "status": "pending",
  "open_in_app": true,
  "ddl_statements": 1,
  "dml_statements": 1,
  "note": "Nothing ran. The user reviews it in DBreak (Proposed changes) and applies or discards it."
}
```

```json
// get_proposal {"proposal_id": "p19a3…-4242-1"}
{
  "proposal_id": "p19a3…-4242-1",
  "source": "shop",
  "status": "partially_applied",
  "reason": "…",
  "statements": [
    {"sql": "update shop.orders set status = 'paid' where id = 7", "kind": "dml", "applied": true},
    {"sql": "create index orders_status_idx on shop.orders (status)", "kind": "ddl", "applied": false}
  ],
  "error": null
}
```

`status` is `pending`, `applied`, `partially_applied` (the user applied
only some, or an apply failed part way) or `discarded`. `error` holds the
last failed Apply.

### The inbox

Proposals live in `<workspace>/proposals/`, one JSON file per proposal
(the `Proposal` struct: id, source, statements with `sql` / `kind` /
`destructive` / `applied`, reason, status, `from` = `mcp` / `assistant` /
`assistant (index advice)`, created, error). The headless `dbreak --mcp`
server and a running app share it: the app checks the folder once a
second, re-reads it only when it changed (at least every 10 s) and toasts
new proposals. Decided proposals (applied, partially applied, discarded)
are deleted 7 days after their last change, and at most 200 are kept;
pending ones stay. Demo runs keep it in memory.

## AI privacy

Each data source has an AI privacy level (`ASSISTANT.md`), enforced in
`call_full` for every tool:

| Privacy | Tools | `run_query` result |
|---|---|---|
| `schema_and_samples` | all | columns + rows |
| `schema_only` (default for prod and staging) | all | column names and types, `rows_withheld: true` and a `privacy` note; no rows, no `row_count` / `truncated` (a count is a yes / no oracle); for a statement with `PIVOT` the column names are withheld too (`column_count`, `columns_withheld: true`), since PIVOT turns row values into names |
| `nothing` | every call refused: "refused: this data source's AI privacy is \"nothing\" in DBreak …"; no `schema://` resource | — |

The Assistant adds its *share sample rows* switch on top (off: the
agent's `run_query` gets column names + row count, `ASSISTANT.md`); MCP
clients you connect yourself are not affected by it.

The source is found the way the backend finds it (exact name, then
ignoring case), so another spelling gets the same policy. Under
`schema_only` (and while *share sample rows* is off in the app) a database
error reaches the model as its code and a fixed sentence (`[22P02] a value
did not fit the type or operation; …`): the message itself can be made to
hold a row value. That a query fails or not still tells one bit; the
database role is the boundary for that.

## Agent permissions: See, Data, Act (X17)

Three settings per data source decide what an agent (any MCP client, the
Assistant, an agent CLI) gets. The databases of a server source follow
the server. Data source editor → "Agents see", "AI privacy", "Agents may";
saved in `[source.ai]` of workspace.toml; missing = the group default.

| Setting | Values | Meaning |
|---|---|---|
| **See** `see` | `listed` · `on_request` · `hidden` | `listed`: in `list_sources` and the `schema://` resources. `on_request`: left out of both, usable when the client names it. `hidden`: every tool answers exactly as for a source that does not exist, and no "have: …" list names it |
| **Data** `privacy` | `schema_and_samples` · `schema_only` · `nothing` | the AI privacy above |
| **Act** `act` | `read` · `propose_dml` · `propose_ddl` | the most an agent may do. Agents never run writes: `propose_change` queues proposals you apply in DBreak. The access mode caps it: `read-only` = read, `read-write` = propose DML, `full` = propose DML / DDL; the lower of the two applies |

Defaults (decision D5): agents help on every source, but only see rows and
propose changes where that is safe.

| Group | See | Data | Act |
|---|---|---|---|
| dev, none | listed | schema_and_samples | propose_ddl |
| staging | listed | schema_only | propose_dml |
| prod | listed | schema_only | read |

```toml
[[source]]
name = "billing"
group = "prod"
[source.ai]
see = "on_request"     # not listed; "use billing" in a prompt still works
act = "read"           # the default for prod, written out
```

Before X17 a staging source without a privacy setting shared rows, and
agents could propose DDL wherever the access mode allowed it; both now
follow the table above. `list_sources` entries gain `agent_may` (the
effective Act). A refusal names the setting that caused it ("agents may
only read `x` … its agent setting is `read`").

### Session grants (X17)

Settings → MCP → "What the agent can see": the timer button beside a
source's **Preview as agent** lets agents do more there for 15, 30 or 60
minutes ("propose DML on prod for 30 min"); the row shows
`propose DML · until 11:18` and an × that ends it early. When the time
runs out it ends by itself.

* A grant lifts the source's **Act**, past its access mode too (that is
  its point on a read-only prod source). Agents still only propose: Apply
  in DBreak checks the access mode again, so on a read-only source you
  still Allow writes first, and DDL is still refused on `read-write`.
* It never unhides a source (`hidden` stays hidden), never changes Data,
  and never lifts a named client's own limit.
* It covers every MCP server of the workspace: the app's HTTP server, the
  Assistant and agent CLIs, and `dbreak --mcp`, which read
  `<workspace>/mcp-grants.toml` (0600, written whole) again whenever it
  changes. `until` is wall-clock time, capped at 8 hours from when it was
  made whatever the file says; a broken file grants nothing.
* `list_sources` shows `agent_may_until` while a grant raises
  `agent_may`; a proposal made under a grant says `session_grant_until`.
* The audit log has a line when a grant is made (`grant`), ended by hand
  or run out (`grant_end`), and the proposals it let through carry
  "session grant until …". A grant someone writes into the file by hand
  gets a `grant` line too ("found in mcp-grants.toml") the first time
  the app sees it.
* Known limits: a proposal made under a grant stays in the list after
  the grant ends (Apply still asks and checks the access mode), and the
  grant is not stored with it.

### AI off for a source (X17)

`see = "hidden"` also turns AI off for that source inside DBreak: while
a console is bound to it, the Assistant does not send (the note under the
input says why), ⌘I does not open, and Suggest indexes, Ask about this
result and the generator's "ask the Assistant" send nothing, not even
the console text. Describe for AI is disabled in its explorer menu. Use
`privacy = "nothing"` instead when the Assistant may still help with the
SQL text but should get nothing from the database. A reply still running
when the source turns hidden is stopped. Known limit: the Assistant's chat
history is one thread, so turns about a source you hide later can still go
out with a question about another source; clear the chat after hiding.

## Clients (X17)

Settings → MCP → Clients gives each app its own name, the data sources it
may use (all, or the ones ticked; a server source's databases come with
it) and an optional ceiling on what its agent may do (it only ever lowers
a source's own Act). Saved in `<workspace>/mcp-clients.toml` (0600), which
keeps the SHA-256 of each token, never the token: it is shown once when
the client is made, with the command to paste:

```sh
claude mcp add --transport http dbreak http://127.0.0.1:7341/mcp \
  --header "Authorization: Bearer dbk_…"
```

Sources are stored by id (`<server id>/<db>` for a database of a server
source), so renaming a source keeps it in the list and a new source that
reuses an old name does not join it.

* **HTTP.** A request with a client's token sees only that client's
  sources (the others, and names that do not resolve, answer like missing
  ones) and its ceiling. The header is `Authorization: Bearer <token>`
  (the scheme in any case); a token that is not a live client's, or an
  `Authorization` header in any other form, gets `401`. An MCP session
  stays with the token that opened it: the same `Mcp-Session-Id` with
  another token, or without one, is `401`. Without a token the server
  answers as before, unless **Refuse HTTP requests without a client
  token** is on (`"mcp": {"require_token": true}` in settings.json), then
  `401` too. Making the first client turns that switch on; turn it off by
  hand only if an app cannot send a header. The file is read on every
  request, so Revoke stops a token at its next request.
* **stdio.** `dbreak --mcp --client <name>` runs as that client (no token:
  the client's own config starts the process, so the scope is a setting,
  not a lock: whoever can start `dbreak` can leave `--client` out). The
  client is read once at start; restart the stdio server after a Revoke.
  Without `--client`, stdio sees what the sources allow.
* The audit log names the client as `<name> (token)`; an HTTP call without
  a token keeps the name the client gave in its handshake, marked
  `(no token)`.

## What the agent can see, and the audit log (X17)

Settings → MCP lists every data source with what an agent gets: See,
Data and the effective Act (hover it when the access mode caps the agent
setting). **Preview as agent** calls `list_sources`, `list_tables` and
`run_query` with `select 1 as one` through the same tool layer, on a
backend of its own (passwords from memory only, never the keychain; not
audited) and shows the answers, so a `schema_only` source shows "rows
withheld from the agent" and a `nothing` source shows the refusals.

Every tool call is written to `<workspace>/mcp-audit.jsonl`, one JSON line
each, from every way in (`stdio`, `http`, `assistant`, `agent-cli`):

```json
{"ts":"2026-12-18T16:14:26+07:00","via":"stdio","client":"claude-code","tool":"run_query","source":"prod","sql":"select email from shop.customers limit 5","outcome":"ok","rows":5,"withheld":true,"ms":11}
```

`client` is the name the MCP client gave in its handshake. `outcome` is
`ok`, `refused` (a safety rule said no; `reason` says which) or `error`.
`rows` is a count read from the database — the file never holds a row
value. Statements pass through `sql::redact_secrets` (passwords in
`ALTER USER … PASSWORD`, `IDENTIFIED BY`, connection strings become
`'***'`) and are clipped at 4000 characters. The file is 0600, rotated at
10 MB keeping 5 files (`mcp-audit.1.jsonl` is the one before). Turn it off
with the box in Settings → MCP or `"mcp": {"audit": false}` in
settings.json (`dbreak --mcp` reads the same setting). The viewer under the
box shows the last 200 calls, filtered by source and way in.

## Safety

Every row above is also in the audit table in `SAFETY.md`. The invariant:
**AI never executes writes; only a click in the app applies.**

How a read is kept a read, in layers:

1. DBreak's own check (`check_read_only`): one statement, a read keyword
   first, no write or session words, no file readers, no functions that act
   outside the query (`dblink*`, `pg_terminate_backend`, `query_to_xml` …),
   no `U&"…"` names, no MySQL executable comments.
2. The server counts the statements (0.1.2): a read-only session lets
   PostgreSQL / MySQL prepare the text first and DuckDB parse it, and refuses
   anything they see as more than one statement. DBreak's splitter cannot
   be fooled into running a hidden second statement by nested comments,
   `#` comments or backslash escapes it reads differently from the server.
3. The session itself is read-only (PostgreSQL `default_transaction_read_only`,
   set again before every query; MySQL `SET SESSION TRANSACTION READ ONLY`;
   SQLite opened read-only; DuckDB refused before running).

These are checks on text, so the real boundary is the database role: give
the source an account that can only read what agents may see (no superuser,
no `pg_read_server_files`, no `FILE` privilege in MySQL).
