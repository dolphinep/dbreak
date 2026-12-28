# Data safety (X9)

What DBreak does to keep your data and your SQL safe: what it sends, how it
limits rows, how it cancels, which writes each access mode allows, how grid
edits are committed and how exports are written.

## 1. Your SQL is sent as written

**Invariant:** DBreak never rewrites the user's SQL silently. The full rule
and its three exceptions are in `ARCHITECTURE.md` → Invariants. Every place
that builds or changes a statement:

| Where | Whose SQL | What is sent | Visible how |
|---|---|---|---|
| Console Run / Run all | user | the statement byte for byte (split at `;`); row limit = stream cut, no `LIMIT` | "showing first N rows · more available" in the result toolbar |
| Console `:name` parameters (PG, MySQL) | user | `:name` → `$1` / `?` placeholders + typed values | parameter bar; inlined text in the log / title |
| Console Fetch more / Next page | user | open cursor: nothing is sent, the session reads on. Cursor closed: the statement again, the first rows skipped client-side | "· more exist" when the cursor was closed; tooltip says it re-runs |
| Console Last page | user | the statement, read to the end | — |
| Count (`# count`) | app wraps user | `select count(*) from (<sql>) t` (explorer table: `select count(*) from <table> t where …`) | logged `> …` |
| Explain / Explain analyze | app wraps user | `explain (format json) <sql>` · `explain format=json <sql>` / `explain analyze` · `explain query plan <sql>` | plan tab, logged |
| Column statistics | app wraps user | `select … from (select * from (<sql>) s0 limit 10000) s` (tables: `tablesample` or `limit`); not sent inside an open transaction on PostgreSQL / DuckDB or in manual transaction mode (S5a: an error would roll the transaction back) | "first 10,000 rows" / "~x% sample" note; "not run inside the console's open transaction" |
| Related rows counts, value picker (W4b, X1) | app | `select count(*) …` per referencing table / distinct values with counts, on the console session; same transaction rule as column statistics | counts in the popover / picker, or the same note |
| Explorer table open, filter, sort, pager | app | `select t.* from s.t t [where …] [order by …] offset o limit n+1` (+ `ctid` / `rowid` when there is no PK) | **"LIMIT n added by DBreak"** (click = statement sent + Copy) + "OFFSET n" (tooltip: what it costs) |
| Explorer table Fetch more, sorted by the PK (X9 (2)) | app | the select above with `and ((pk > last) or …)` after the last loaded row's key, `limit n+1`, no offset | "keyset" next to the LIMIT label |
| `Dialect::paging` / `Dialect::keyset_after` | app | only the explorer table paths above | same labels |
| Cut read inside your PostgreSQL transaction (X9 (2)) | app | `SAVEPOINT dbreak_cut` before the statement; `RELEASE SAVEPOINT dbreak_cut` when nothing was left open; on close: cancel + `ROLLBACK TO SAVEPOINT dbreak_cut; RELEASE SAVEPOINT dbreak_cut` | log line on close |
| Grid Submit | app | one `UPDATE` / `INSERT` / `DELETE` per staged change, keyed by PK / row id, each must affect exactly 1 row | **commit preview** (every statement, rows, checkboxes, Copy all) |
| Whole-result export | user (console) / app (explorer table) | console: the statement as written; table: the select above without `LIMIT` | export dialog; asks with an estimate when more rows exist than are loaded |
| Export schema (explorer menu) | app | `select * from s.t` per table | logged |
| MCP `run_query` | AI client | the single checked read-only statement as written; stream cut at `limit` | JSON `applied_limit`, `limit_method` |
| Settings → MCP Preview as agent (X17) | app | `select 1 as one` through MCP `run_query` on the chosen source (read-only session, memory-only password, not audited) | the preview box under the table |
| MCP `explain` | app wraps client | `Dialect::explain(sql, false)` | tool output |
| MCP `propose_change` (X9 (4)) | AI client | nothing: the statements are classified and queued in `<workspace>/proposals/` | `{proposal_id, status:"pending"}`; DBreak status bar "N proposed changes" |
| Proposed changes: row estimate (X9 (4)) | app wraps AI client | `Dialect::explain(sql, false)` per proposed DML statement on a read-only session (planned, never executed) | "≈ N rows (EXPLAIN)" next to each statement |
| Proposed changes: Apply (X9 (4)) | AI client, applied by the user | the checked statements as written, one `ApplyDdl` (one transaction for DML / transactional DDL), after the source's access mode is checked again | review window → confirm dialog → log line |
| Data generator | app | INSERT script, exactly as the confirmation showed it (S5a) | preview, Open in console / Save .sql, Apply = access mode + confirm |
| Structure tab / ERD Design Apply | app | DDL diff, exactly as the confirmation showed it; a diff that changed while the dialog was open is not applied (S5a) | Pending DDL pane, access mode + confirm |
| Import from CSV (W2c) | app | `CREATE TABLE` / `TRUNCATE` prelude + `COPY … FROM STDIN` (PostgreSQL) or 500-row INSERTs, the job the confirmation previewed (S5a) | access mode; confirm on prod / staging and whenever the mode asks (DML in read-write, TRUNCATE in full) |
| DDL viewer | app | catalog queries | read-only tab |
| Open data file (X9 (3), DuckDB) | app | per file, once when the in-memory source opens: `create or replace view <name> as select * from read_csv_auto('<path>')` (`read_parquet` / `read_json_auto` / `read_xlsx`; Excel first `load excel`, never `INSTALL`) — `dbreak_core::datafile::views` | each view's SQL in Output before connecting; the source's "files" badge lists the files |
| DuckDB read-only session (X9 (3)) | — | nothing: DuckDB has no per-connection read-only switch, so the driver refuses a non-read statement (`Dialect::class_of`) before it runs | error "read-only session: DBreak refused this statement" |
| Test connection stages (X9 (3)) | app | `select version()` (auth) and `select 1` on a read-only session | stage table in the source editor |
| Server source: list databases (X12) | app | on the source's read-only introspection session: PostgreSQL `select … from pg_catalog.pg_database where datallowconn and not datistemplate`; MySQL `select database()` + `select schema_name from information_schema.schemata where schema_name not in (…system…)`. Test connection runs the same list to count; the editor's Browse… (X12 C) runs it on a throw-away read-only session of the form's values (`driver::list_server_databases`), headless `--mcp` on the server's own MCP session | database nodes in the explorer; the count in the `auth` stage; the Browse… list; `list_sources` |

**Nothing is run twice behind your back.** Reload, paging, Last page, row
count, column statistics and whole-result export send a tab's statement
again, so they go through one gate (`DBreakApp::tab_refusal`): refused when
the statement writes (`insert … returning`), when the console has been
switched to another data source since the tab was filled, or when the access
mode refuses it. The worker refuses an export of a statement that writes
too, and a read-only MySQL / DuckDB session checks an export's text like any
other statement.

**Import, "truncate first".** `TRUNCATE` on PostgreSQL, `DELETE FROM` on
MySQL and SQLite: MySQL commits a `TRUNCATE` at once, so a failed import
could not bring the old rows back.

## 2. Row limit = stream cut

Console statements run in `RunMode::Stream`: the driver reads the result as
it streams in and stops after `page_size` rows. The rest stays on the
session ("more available"); Fetch more continues the **same** cursor. Any
other request on that session first closes it, transaction-aware:

| Engine | Outside a transaction | Inside a transaction |
|---|---|---|
| PostgreSQL | cancel request (`57014`), the rest is never computed | X9 (2): a `SAVEPOINT dbreak_cut` is set before the read; close = cancel + `ROLLBACK TO SAVEPOINT` (undoes only the cancelled read; earlier work in the transaction stays). Without the savepoint (it failed): drain, read and drop the remaining rows |
| MySQL | `KILL QUERY` from a second connection (error 1317), then drop the result | same (KILL QUERY ends the statement, not the transaction) |
| SQLite, DuckDB | the cursor thread stops reading and drops the statement | same |

The log says which happened ("open result closed: the query was stopped on
the server" / "… inside your transaction: the query was stopped and rolled
back to a savepoint" / "… n more rows read and dropped").
Writes (DML / DDL) are never cut: they run to the end, and get no savepoint.
Only statements that return rows (`select`, `with`, `values`, `table`,
`show`, `explain`) get it: transaction control typed by the user
(`rollback to savepoint`, `release`, `commit`, `set`) never does (review
#11).
A function with side effects called from a cut `SELECT` inside a
transaction has those effects undone by the savepoint rollback (outside a
transaction the cancel already undoes them).

**Idle timeout (X9 (2)).** An open result holds a snapshot and locks on the
server. When nobody presses Fetch more for 5 minutes (Settings → Editor →
Close open result: 1 / 5 / 15 / 60 min or never) the session closes it the
same way and the log says so; Fetch more then runs the statement again.

The **Cancel** button (stop icon after Run) cancels a running statement the
same way; its tooltip and the log say what that means for the session
state, and the status bar keeps showing "transaction open" while one is.

Live evidence (`crates/dbreak-driver/tests/live_stream.rs`, `#[ignore]`,
demo DBs): `select * from generate_series(1, 10000000)` on PostgreSQL returns
the first 500 rows in ~0.4 s, Fetch more in 0 ms, cut + next statement in
~75 ms, and `pg_stat_activity` shows the backend `idle` running the next
query afterwards. In a transaction (X9 (2)) closing a cut 10,000,000-row
read takes ~40 ms (cancel + rollback to the savepoint), a setting made
earlier in the same transaction is still there, and no savepoint is left
behind after a short read. MySQL: first 500 rows ~1.5 s, the query is in the
processlist before the cut and gone after. SQLite runs in the normal test
suite.

## 3. Access modes

Per data source, `access = "read-only" | "read-write" | "full"` in
`workspace.toml` (old files: `read_only = true` → read-only, prod group →
read-only, else full; the new field is written on the next save). New prod
sources default to read-only.

| Statement class | read-only | read-write | full |
|---|---|---|---|
| Read (`SELECT`, `SHOW`, `EXPLAIN` without ANALYZE, …) | runs | runs | runs |
| Lock (`SELECT … FOR UPDATE / SHARE`, `LOCK IN SHARE MODE`) | refused (it is a write) | runs | runs |
| DML (`INSERT` / `UPDATE` / `DELETE` / `MERGE`, `COPY … FROM`, `CALL`, CTE with DML, `EXPLAIN ANALYZE` of DML) | refused | confirm (always) | runs; destructive asks |
| DDL / admin (`CREATE`, `ALTER`, `DROP`, `TRUNCATE`, `GRANT`, `SET GLOBAL`, `PRAGMA x = …`, …) | refused | refused | runs; destructive asks |

Destructive = `DROP`, `TRUNCATE`, `UPDATE` / `DELETE` without a `WHERE` of
their own (one inside a CTE or a subquery does not count). `COPY … PROGRAM`
runs a command on the server and counts as DDL / admin.
Splitting, classifying, parameters, formatting and highlighting read the text
with one lexer (`dbreak-core/src/lex.rs`) and the source engine's own rules
for comments, strings and quoted names. A guarded source refuses text that
ends inside a string, a quoted name or a comment.
A statement that switches the server's read-only guard off (`set
default_transaction_read_only = off`, `begin read write`, MySQL `set
session transaction read write`, `set_config(…read_only…)`) counts as
DML, so a read-only source refuses it; SQLite / DuckDB `pragma x(v)` is a
setter like `pragma x = v`; MySQL `/*! … */` comment bodies and
backslash-escaped quotes are classified as MySQL runs them.
Read-only is enforced twice: the server session is read-only where the
engine allows it (PostgreSQL `default_transaction_read_only`, MySQL `SET
SESSION TRANSACTION READ ONLY`, SQLite a read-only open / `PRAGMA query_only`) and DBreak refuses the statement before it
is sent. "Allow writes" opens a temporary write window (full) on a guarded
source; what was refused then runs with the confirmation it was refused
with (an explorer Truncate / Drop still always asks, S5a).

**Every write path, one gate (S5a).** Console runs, ERD Design Apply,
Structure tab Apply, Generate data, CSV import and AI proposals all classify
each statement with `Dialect::class_of` and check it against the source's
access mode (`AccessMode::allows`; `apply_refusal` / `guard_check`): a
read-write source refuses the DDL of a design, structure change, new-table
import or TRUNCATE exactly as its console does. The statements sent after
a confirmation are the ones the dialog showed (captured when it opened,
never rebuilt on confirm). A dialog never takes the Enter that opened it:
`ui::dialog::confirm_key` / `command_enter` ignore the first frame a dialog
is drawn. The mode shows in the status bar (READ-ONLY / READ-WRITE / FULL
ACCESS / writes open) and as an RO / RW badge in the explorer; change it in
Settings → Data sources or the source editor.

## 4. Committing grid edits

Every Submit opens the **commit preview**: each statement the staged edits
become (DELETE, UPDATE, INSERT, in that order) with the rows it must affect,
a checkbox per statement and **Copy all**. Submit sends the checked ones in
one transaction; if any statement affects a different number of rows,
everything is rolled back. Unchecked edits stay staged (the page is patched
in place instead of reloaded). Only a `full` source outside prod with
"commit grid edits without the preview" on skips it (the W1a confirmation
for deletes / multi-row updates still applies).

Tables without a primary key and without a row id (`ctid`, `rowid`) refuse
grid edits: "has no primary key, so DBreak cannot tell its rows apart".
Matching rows on every column was removed — duplicates would be hit.

## 5. Exporting all rows

Export → Whole result asks first when more rows exist than are loaded:
"Export about 1,204,000 rows (≈ 310 MB)? Only 500 are loaded now." The
estimate is the engine's (`EXPLAIN`: PostgreSQL Plan Rows, MySQL rows per
scan; SQLite gives none and the dialog says so), the size is the loaded
rows rendered in the chosen format. Inside a PostgreSQL transaction no
EXPLAIN is sent (an error would abort it). The file is written as
`<name>.partial` and renamed when complete; Cancel or an error removes it.
Progress (rows of ~estimate, %) and Cancel show in the status bar and above
the result.

**Values as they are.** SQL exports are written for the source's engine
(quoting, escapes, bytes). JSON keeps every digit of a number, and an Excel
number of more than 15 digits goes out as text, because Excel would round it.
In a TSV an empty cell is NULL and `""` is empty text. CSV import never cuts a
value to a column's length: a value too long for `varchar(n)` is an error and
the import rolls back. Pasting DBreak's own copy gives back the values, not
the `'` of the formula guard.

**Spreadsheet formulas (security audit #21).** A CSV / TSV export (file,
clipboard, Export schema) and a grid copy (⌘C, Copy as CSV) put a `'` before
any value or column name that starts with `=`, `+`, `-`, `@`, a tab or a CR
(leading spaces looked through), so a spreadsheet that opens the file or gets
the paste shows it as text instead of running it (`=HYPERLINK(…)`, DDE). A
plain number such as `-5`, `+3.2` or `-1e3` is left as it is. The guard is on
by default: settings.json `grid.formula_guard: false` turns it off, and the
Export window's "guard formulas" box overrides it for one export. JSON, SQL,
Markdown and Excel are not changed (Excel cells are written as strings).
