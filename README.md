<img src="docs/logo.svg" alt="DataFastz" width="96" align="right">

# DataFastz

A database IDE written in Rust, built as a learning project: we studied how
DataGrip behaves (clean-room, by observing the running product and reading its
shipped bytecode for *behaviour*, never copying code) and rebuilt the parts we
like one release at a time. Named after the channel, breakfastz.

> DataFastz is not affiliated with or endorsed by JetBrains. DataGrip is a
> trademark of JetBrains s.r.o. No JetBrains code, assets or text are included.

![DataFastz R2: staged grid edits with the DML preview](docs/screenshots/r2-staged.png)

## Status — R4 "sessions, history, export"

New in R4:

- **several consoles**, each with its own connection and its own transaction
  (`+` or Cmd+T; a console in a manual transaction shows `[tx]`), exactly the
  multi-session behaviour we saw in the Postgres log when DataGrip opens a
  second console
- **query history** (History / Cmd+Shift+H): every statement run, with time
  and console, persisted to `~/.config/datafastz/history.jsonl` (last 500);
  filter, click to paste into the active console
- **export** of the current page from the result toolbar: copy as CSV / JSON
  to the clipboard or save to `~/Downloads/<tab>-<stamp>.csv|json` — CSV keeps
  NULL (`,,`) distinct from an empty string (`""`), JSON types numbers,
  booleans and `json[b]` values
- **`:name` parameters**: statements with `:min_price`-style placeholders open
  a Parameters prompt before running (values remembered for the session);
  `::type` casts, strings and comments are left alone
- **keymap**: Cmd+T new console, Cmd+W close result tab, Cmd+Shift+H history,
  Cmd+Shift+O output, F5 reload page

![DataFastz R4: two consoles, history panel and a parameter prompt](docs/screenshots/r4-history.png)

### R3 "schema explorer"

- the whole schema is introspected at connect time from `pg_catalog`
  (tables, views, materialized / partitioned / foreign tables, columns with
  defaults / identity / generated / comments, constraints, indexes, view
  definitions) — five queries, no per-table round trips; `reload` re-reads it
- explorer: filter box, per-table `columns` / `keys` / `indexes` nodes with
  definitions on hover, right-click → Open table / Show DDL / Paste name
- **Show DDL** generates `create table … (columns, constraints); create index …;
  comment on …` or `create or replace view … as …` from the model, in a tab
  you can copy or paste into the console
- **completion** in the console: type two letters, or Ctrl+Space; `alias.` /
  `table.` lists that table's columns, `schema.` its tables, otherwise columns
  of the tables in the statement, then tables, schemas and keywords;
  Up/Down, Tab/Enter, Esc

![DataFastz R3: completion after an alias](docs/screenshots/r3-complete.png)

R2 (editing works for any result that is a plain `select * from table`,
or a table opened from the explorer):

- edits are **staged** in the grid first: double-click a cell to edit, `<null>`
  / `<default>` as values, right-click for Set NULL / Set DEFAULT / Revert /
  Delete row / Clone row; `+ row` inserts a row prefilled with the column
  defaults; modified / deleted / inserted rows are coloured
- **Submit** (Cmd+Enter in the grid) sends DELETE → UPDATE → INSERT in one
  transaction, every value as a bind parameter cast to the column type, one
  statement per row with only the changed columns, and checks that each
  statement touched exactly one row (otherwise everything rolls back and the
  edits stay staged); **Revert** drops them; **Preview DML** shows the
  statements with literals before you commit
- rows are identified by the primary key; tables without one use `ctid` when
  opened from the explorer, or every comparable column from the console
- transaction mode **Auto / Manual**: in Manual, submits stay uncommitted
  until Commit / Rollback in the toolbar; any error on PostgreSQL rolls the
  open transaction back (as DataGrip does)
- explorer-opened tables page with `OFFSET … LIMIT page_size + 1` (the extra
  row turns the count into `500+`), sort by clicking a column header, filter
  with a `where` snippet, and the last page is read through a ring buffer
- server errors show code, message, detail and hint

R1:

- PostgreSQL only (more dialects planned)
- schema explorer: schemas → tables/views → columns (PK, type, nullability); double-click a table to open it
- SQL console with keyword highlighting; **Cmd/Ctrl+Enter** runs the statement under the caret, or every statement in the selection; `;` splitting understands strings, quoted identifiers, comments and `$$` bodies
- one result tab per statement, paged grid (default 500 rows a page, first/prev/next/last, `1-500 of 2,500`), numbers right-aligned, `<null>` distinct from empty strings, column types under the headers
- inline error panel (first 5 lines / 1,024 chars), output log with timings
- one connection per window, all requests queued on it; the UI never blocks

## Run

```sh
cargo run --release
```

Connection settings can be prefilled with the usual libpq variables; setting
`PGHOST` also connects at start:

```sh
PGHOST=localhost PGPORT=5432 PGUSER=me PGPASSWORD=secret PGDATABASE=mydb cargo run --release
```

Developer switches: `DATAFASTZ_AUTORUN=1` runs the console once after connecting,
`DATAFASTZ_EDITOR="select …"` presets the console text,
`DATAFASTZ_SCREENSHOT=path.png` saves a frame once results arrive and quits,
`DATAFASTZ_DEMO=stage|submit|table:<name>|ddl:<name>|complete|history` scripts grid
edits / an explorer-opened table / a DDL tab / the completion popup / a second console with the history panel and a parameter prompt (used for the screenshots in `docs/` and smoke tests).

## Roadmap

| Release | Scope |
|---|---|
| R1 | connect, run, paged grid |
| R2 | data grid editing: staged cell edits, submit / revert, DELETE → UPDATE → INSERT, transactions |
| R3 | schema explorer with DDL and completion |
| R4 | sessions, query history, export, `:name` parameters, keymap (this one) |
| R5 | in-editor results, explain plan, more dialects, our own redesign |

## Fonts

Bundles IBM Plex Sans Thai Looped (SIL Open Font License 1.1,
`assets/fonts/OFL-IBM-Plex.txt`) so Thai text renders.

## License

MIT — see `LICENSE`.
