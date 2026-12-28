# Connections (X15)

What opens a database connection in DBreak, when it closes again, and what
happens when one breaks. Every session is one `DbHandle` (a worker thread
that owns one engine connection) unless noted otherwise. The status bar
counts the sessions connected right now ("N connections"); a click lists
them (source, kind, state, idle for, last statement) with a Disconnect
button each.

![Connections popup](screenshots/x15-connections.png)

## What opens a connection

| Who | Sessions | Opened when |
|---|---|---|
| Console | one per console | the console is bound to a connected source (Connect in the explorer, the console's source picker, a restored workspace) |
| Explorer | one per data source | Connect; it loads schemas, tables, routines and runs the explorer's side queries (counts, statistics, enum labels) |
| Server source database | one per opened database | a database of a server source (saved without a database) is opened in the explorer; it is a child source with its own explorer session |
| Assistant | one read-only session per source | the first tool call of the Assistant on that source (a separate MCP backend, so the console's transaction is never touched) |
| MCP server (in-app or `dbreak --mcp`) | one read-only session per source, at most 8 | the first tool call on that source; the least recently used closes when a ninth is needed |
| One-off | short-lived | Test connection, Browse… (list the server's databases), schema compare scratch work; closed when the job ends |

Side requests of a console (a column's common values, related rows, the
row count) ride the console's own session; they never open another one. A
terminal tab with `psql` / `mysql` is a separate program with its own
connection, not counted here.

## When it closes

- **Disconnect** (explorer menu, console toolbar, or the popup): closes it
  at once. Disconnecting a data source closes its consoles' sessions and
  its databases too. A console with an open transaction cannot be
  disconnected from the popup: commit or roll back first. Nor can its data
  source (or the server source whose database the console is on): the
  source row's Disconnect is off, its tooltip names the console. An
  Assistant or MCP session that is running a query is not waited for: the
  popup says "… is busy with a query, try again" under its title (and in
  Output) and the session stays; while the query runs the popup keeps
  listing the sessions as last seen.
- **Hiding a database** of a server source (its count badge in the
  explorer → untick → Save) closes that database's sessions; consoles on it
  move to the server source (Output: "… database shop hidden in the
  explorer, its connection closed; 1 console now on …"). When a console on
  such a database has an open transaction or staged grid edits, Save first
  asks ("Hide databases with unsaved work?", listing them); Cancel goes back
  to the picker with nothing changed.
- **Idle close** (`connections.idle_close_min`, default 30 minutes, 0 =
  never; Settings → Data sources → "Close idle connections"). A console or
  explorer session unused that long is closed by its worker; the connection
  info is kept. The explorer and the status bar draw it with a hollow dot
  ("idle"), and the next statement or explorer action opens it again
  without asking (Output: "reopened the idle connection to …"). Never
  closed while idle:
  - a session with an open transaction,
  - a session running a request or holding an open result (a streamed
    result that is still being read; see the next point),
  - an in-memory database (SQLite `:memory:`, DuckDB data-file views),
    which would lose its data,
  - a session that has run a statement leaving **session state** behind:
    `SET` (search path, role, variables, MySQL `set autocommit = 0`; not
    `SET LOCAL` / `SET TRANSACTION`), MySQL `USE`, a temporary table / view
    / trigger, a named `PREPARE`, `DECLARE … WITH HOLD`, `LISTEN`, SQLite
    `ATTACH` or a `PRAGMA` that sets something (`sql::session_state`). A
    new connection would not have it. The session stays open until
    Disconnect.
- **Open result** (Settings → Editor → "Close open result", default 5
  minutes): a streamed result nobody reads for that long is closed; the rows
  already fetched stay in the grid (`docs/SAFETY.md`, section 2).
- **Assistant and MCP sessions** close after 10 minutes unused. The app
  checks every 30 seconds from its frame timer (only while such a session
  is open); headless `dbreak --mcp` checks every 30 seconds from a timer
  beside the stdio server. A backend busy with a call is skipped and
  checked again next time.
- Quitting DBreak closes everything (SSH tunnels and `ssh` children too).

## When a connection breaks

A request that fails because the connection is gone is detected by one
function, `driver::connection_lost`:

| Engine | Counts as lost |
|---|---|
| PostgreSQL | the client is closed; SQLSTATE class 08 (connection exception); 57P01 / 57P02 / 57P03 (admin shutdown, crash shutdown, cannot connect now); an I/O error under the error |
| MySQL / MariaDB | I/O and TLS errors, `ConnectionClosed`; server errors 2006 (gone away), 2013 (lost during query), 1053 (shutdown), 1927 (connection killed) |
| SSH tunnel | an I/O error, disconnect, hang-up, send error, connect / keepalive / inactivity timeout |
| Any | I/O kinds `ConnectionReset`, `ConnectionAborted`, `BrokenPipe`, `UnexpectedEof`, `NotConnected` |

Syntax errors, permission errors, constraint violations and every SQLite
or DuckDB error are not connection losses: they are shown as they are.

What the worker does next:

1. **No transaction open:** it connects again with the saved connection
   info (a password command runs again; read-only mode is applied again)
   and logs "connection lost; reconnected to … in N ms" in Output; the
   status bar says "reconnected" for 10 seconds.
2. It runs the request **once more only when that is harmless**
   (`sql::retry_safe`): one plain `SELECT`, `VALUES`, `TABLE`, `SHOW`,
   `EXPLAIN` (not `EXPLAIN ANALYZE` of a write), `DESCRIBE` or `WITH …
   SELECT` that locks nothing and calls no function except `count`, `sum`,
   `avg`, `min`, `max`, `coalesce`, `lower`, `upper`, `length` and `now`
   (`RETRY_SAFE_FUNCTIONS`; a schema-qualified or quoted call never
   counts, nor `:=`). Never transaction control, `SET`, `NOTIFY` / `LISTEN`,
   `DECLARE` / `FETCH`, `nextval` / `setval`, `pg_*` functions or any other
   function, which may have side effects. Schema, routine and database
   listings, exports of such a read and the read-only switch are retried
   too. Anything else that failed mid-flight is **never** run twice: the
   console shows the error with "the connection broke while this ran;
   DBreak reconnected but did not run it again (it may or may not have
   taken effect: check before running it again)". A retry is attempted
   once; a second failure is shown as it is.
   If the old session had **session state** (see "Idle close" above), the
   new one does not: Output says in red, with a toast, "Reconnected —
   session state (SET / temp tables) was lost, run them again"
   (`Response::Reconnected { state_lost: true }`), and the waiting request
   (a statement, submit, import, export or DDL batch) is **not sent**: after
   a lost `SET search_path` the same `delete from t` could reach another
   schema's table. It is answered with "not run: … set it again, then run
   this again" (`STATE_LOST_NOT_RUN`); the next request runs normally.
   A session whose read-only state cannot be restored is closed again
   instead of being left writable.
3. When the engine already knows before sending that its connection is gone
   (PostgreSQL: the server ended an idle session), the worker reconnects
   first, so even a write goes through normally (unless session state was
   lost, see point 2).
4. **Transaction open:** nothing is retried and nothing reconnects by
   itself. The error says "connection lost; the transaction was rolled back
   by the server" and the console shows Connect: the work of that
   transaction is gone and must be redone on purpose. When the connection
   broke **under a commit** (the Commit button, a typed `COMMIT` / `END` /
   `PREPARE TRANSACTION`, a committing grid submit, MySQL DDL or
   `set autocommit = 1`, which commit implicitly) the server may have
   committed before it went away, so the error says instead "connection
   lost while committing — the commit may or may not have been applied;
   check before redoing the work". MySQL `set autocommit = 0` counts as an
   open transaction from then on (the next statement after a COMMIT opens
   one again), until `set autocommit = 1`.
5. A streamed result whose connection broke is closed (rows already fetched
   stay); the next statement reconnects.

If reconnecting fails (the server is down, the password changed), the
console shows the connection error and is disconnected; Connect tries
again.

## Is a transaction open?

The console's Commit / Rollback state comes from the engine where it can
say: SQLite (autocommit flag) and MySQL / MariaDB (the status flag of its OK
packets, read with a ping after every statement that could have changed
it). For PostgreSQL and DuckDB, and when the engine does not answer, it is
read from the statement (`sql::tx_effect`): MySQL only commits implicitly
before the statements its manual lists (not before `DESCRIBE`, `USE`,
`SELECT … INTO @v` or `CREATE TEMPORARY TABLE`), and `COMMIT AND CHAIN`
leaves a new transaction open. When a COMMIT fails (a deferred constraint, a
busy SQLite file) the worker asks the engine again: a transaction that is
still open keeps its Commit button, otherwise it is rolled back.

## Settings

| Key (settings.json) | Where | Default | Meaning |
|---|---|---|---|
| `connections.idle_close_min` | Settings → Data sources | 30 | close an unused console / explorer session after this many minutes; 0 = never |
| `cursor_idle_min` | Settings → Editor → Close open result | 5 | close a streamed result nobody reads after this many minutes; 0 = never |

Both keys are optional: a settings file without them gets the defaults.
The Assistant / MCP limits (10 minutes, 8 sessions) are fixed.

## Tests

- `crates/dbreak-driver/src/driver/lost.rs`: the classification per engine,
  and worker tests against a scripted fake PostgreSQL server (read retried,
  write not retried, reconnect before a write, transaction lost, commit
  outcome unknown, `nextval` not retried, session state reported lost and
  never idle-closed); `retry_copy` per request.
- `crates/dbreak-core/src/sql.rs`: tables of SQL → `retry_safe`,
  `session_state`, `autocommit_set`.
- `crates/dbreak-driver/tests/idle_close.rs`: idle close and reopen on
  SQLite files, never with an open transaction, in memory, or after
  `create temp table`; a limit made shorter while the worker waits applies
  within its 2 s timer poll.
- `crates/dbreak-driver/tests/live_reconnect.rs` (`#[ignore]`, demo Docker
  databases): ends its own backend with `pg_terminate_backend` / MySQL
  `KILL CONNECTION` and checks the reconnect.
- App tests through egui frames: the idle close message, idle console
  and Assistant sessions closing while frames pass (no timer called by
  hand), the status bar count and the popup's Disconnect (busy while a
  slow query runs, then closed).
- `crates/dbreak-mcp/src/mcp/backend.rs`: a busy backend answers Close at
  once and lists its sessions as last seen.
