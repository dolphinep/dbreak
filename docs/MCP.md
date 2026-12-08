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
| `list_sources` | yes | name, engine, database, group, `read_only`, `access`, `ai_privacy` |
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
`pg_read_file`, `lo_import`, …) and DuckDB `FROM 'path'` scans.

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
server and a running app share it: the app re-reads the folder at most
once a second and toasts new proposals. Demo runs keep it in memory.

## AI privacy

Each data source has an AI privacy level (`ASSISTANT.md`), enforced in
`call_full` for every tool:

| Privacy | Tools | `run_query` result |
|---|---|---|
| `schema_and_samples` | all | columns + rows |
| `schema_only` (default for prod) | all | column names and types, `rows_withheld: true` and a `privacy` note; no rows, no `row_count` / `truncated` (a count is a yes / no oracle); for a statement with `PIVOT` the column names are withheld too (`column_count`, `columns_withheld: true`), since PIVOT turns row values into names |
| `nothing` | every call refused: "refused: this data source's AI privacy is \"nothing\" in DBreak …"; no `schema://` resource | — |

The Assistant adds its *share sample rows* switch on top (off: the
agent's `run_query` gets column names + row count, `ASSISTANT.md`); MCP
clients you connect yourself are not affected by it.

The source is found the way the backend finds it (exact name, then
ignoring case), so another spelling gets the same policy. Under
`schema_only` the values a database error quotes are hidden (`invalid
input syntax …: "…"`). The in-app server restarts when a source's settings
change, so a new policy applies at once.

## Safety

Every row above is also in the audit table in `SAFETY.md`. The invariant:
**AI never executes writes; only a click in the app applies.**
