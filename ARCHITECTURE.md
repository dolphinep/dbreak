# Architecture

This document is a map of DBreak for someone about to change it. It says
where things live and which rules hold everywhere; the details are in the
code. (Style after matklad's
[ARCHITECTURE.md](https://matklad.github.io/2021/02/06/ARCHITECTURE.md.html).)

## Bird's-eye view

DBreak is one native window (eframe / egui 0.38, glow) that talks to
databases. Every frame egui calls `DBreakApp::ui`, which draws the whole
window from the app state and reads whatever the background workers have
answered since the last frame. Nothing on the UI thread waits on the
network.

```
 egui frame ──► DBreakApp::ui ──► views (explorer, consoles, grid, ERD, …)
                    │   ▲
        Request ────┘   └──── Response (try_recv each frame)
                    ▼   │
             DbHandle worker thread (one per session)
                    │   block_on the shared tokio runtime + one connection
                    ▼
             Driver (postgres.rs | mysql.rs | sqlite.rs | duckdb.rs)
```

* A **session** is a `driver::DbHandle`: one OS thread that drives its
  requests on the process's one tokio runtime, one connection. Requests (`driver::Request`: connect, run, page, submit,
  export, import, cancel, …) are queued on it and answered in order as
  `driver::Response`s. The worker calls a repaint closure so egui wakes up.
* Each console owns its session; each data source has one more for
  introspection. One-off requests (related-row counts, enum labels) ride
  an existing session instead of opening a new connection.
* X12: a PostgreSQL / MySQL source with an empty database is a **server
  source**. Its own session only lists databases (`Request::ListDatabases`;
  PostgreSQL logs in to a maintenance database, `postgres` → `template1` →
  the user's). PostgreSQL cannot switch databases on a session, so each
  opened database is a run-time child `SourceState` (`parent` = the
  server's id, id `<server>/<db>`, `DataSource::child`: every setting of
  the server, never saved) with its own introspection session; everything
  that binds to a source binds to the child by its id.
  X12 C: the MCP backend resolves `<server> / <db>` (or `<server id>/<db>`)
  the same way, so headless `dbreak --mcp` makes such a child on demand; a
  database the server no longer lists is closed when it lists them again.
* Other background work uses named threads (`logging::spawn`) and an
  `mpsc` channel the UI polls: the assistant (`ai/`), find in files, PNG
  export, connection tests.
* **One tokio runtime** (`dbreak_driver::runtime()`, 4 workers) for the
  whole process: sessions, the assistant (`dbreak-ai` gets its `Handle`
  from the caller, since it may not depend on the driver) and the MCP
  server (stdio, the in-app HTTP listener, each agent-CLI run). Blocking
  work never runs inside a task on it: a session or assistant job blocks on
  its own thread with `block_on`, MCP tool calls go to `spawn_blocking`.

## Code map

A Cargo workspace (X7). Layers, lowest first; `cargo xtask crate-graph`
prints the graph with line counts and fails if a rule below is broken.

```
 dbreak-term   dbreak-core                       (no egui, no tokio, no network)
                 │
     ┌───────────┼──────────────┬──────────┐
 dbreak-config  dbreak-erd   dbreak-ai     │      (erd: emath / ecolor only)
     │           │              │          │
 dbreak-driver ◄─┘ (tests only) │          │      (features: postgres mysql sqlite ssh duckdb)
     │                          │          │
 dbreak-mcp ◄── config, driver, erd, ai    │
                                           │
 dbreak-ui ◄── core, erd                          (the only library on egui)
     │
 dbreak (bin) ◄── every crate
```

* `crates/dbreak-core` — pure logic, data in / data out, most unit tests:
  `model` (engine, column / page / table types), `rows` (X9 (2): the packed
  row store behind `Page.rows` — 4,096-row chunks, one lane per column,
  typed ints / floats / bools / timestamps when they print back exactly,
  text in one byte buffer with offsets, NULL bitmap; cells read as
  `Cow<str>`), `dialect` (the `Dialect`
  trait: quoting, keywords, catalog SQL per engine), `sql` (split, statement
  under the caret, `:name` parameters, read / write classifier), `complete`,
  `suggest`, `ddl`, `export`, `import`, `plan` / `plangraph`, `view` (sort,
  filter chips → WHERE), `lint`, `format`, `editing`, `find`, `datanav`,
  `celledit`, `chartspec`, `parsecheck`, `logging`, `text` (Thai-safe
  `clip` / `clip_chars`, `with_commas`).
* `crates/dbreak-config` — the files and secrets: `env` (`DBREAK_*`
  switches, config dir, export dir, `expand_home`), `settings` (the
  `settings.json` schema + load / save; the app flattens it into its own
  struct with the UI-typed fields), `secrets` (backend choice: OS
  keychain / master-password file `secrets/file.rs` / memory; password
  commands `secrets/command.rs`), `connimport` (pure DataGrip / DBeaver /
  TablePlus parsers, never passwords), `workspace` (`workspace.toml`, data sources, `env_sources()` for PG* /
  `DBREAK_SQLITE` / `DBREAK_MYSQL`), `snippets`, `semantics` (descriptions
  of tables and columns for the AI), `mcp_clients` / `mcp_grants` (agent
  tokens and session grants, 0600 files),
  `history` (`history.jsonl`, append-only).
* `crates/dbreak-driver` — sessions: the `Driver` trait, the request /
  response protocol and the worker (`DbHandle`), one file per engine behind
  a cargo feature (`postgres`, `mysql`, `sqlite`, `duckdb`), `tunnel` (SSH
  port forwarding: built-in `russh` behind feature `ssh`, or `ssh_system`,
  which runs the OS `ssh -N -L` and needs no feature). Live
  database tests are in `tests/` (`#[ignore]` unless `DBREAK_TEST_*`).
  `tests/conformance.rs` is the spec every engine meets (see below).
* `crates/dbreak-erd` — ER diagrams without a UI: model, layout, geometry,
  graph, SVG / PNG export (colours passed in), Design documents and DDL
  diff, schema compare, DBML, SQL / migration import, and `datagen`.
* `crates/dbreak-ai` — `AiProvider` (Claude Messages API, Ollama,
  OpenAI-compatible, a fake for tests and demos), the agent loop behind
  `ToolExec`, inline edit, index advice, and the context builder (schema,
  samples, descriptions).
* `crates/dbreak-mcp` — the MCP server: the pure tool layer with the
  read-only check, read-only sessions, stdio and loopback HTTP; AI privacy
  at the tool boundary, per-client scope (`scope.rs`), the audit log
  (`audit.rs`), the proposal inbox, and `AgentTools` (the same tools
  for the in-app agent).
* `crates/dbreak-term` — the terminal engine: PTY, `vt100` state, key →
  bytes.
* `crates/dbreak-ui` — the design system on egui: tokens and themes
  (`theme/`: TOML presets, VS Code import), fonts, icons, widgets, toasts,
  command palette, dialogs, the suggestion popup, SQL highlighting, the
  keymap (`keymap.rs`, the one shortcut registry; the keymap in use lives in
  the egui context, see `keymap::of` / `install`), and the ER diagram canvas.
* `crates/dbreak` — the binary. `main.rs` (arguments `--workspace`,
  `--mcp`, `--update`, logging, window); `app/`:
  * `mod.rs` — `DBreakApp` (fields, `new`, the frame), small helpers.
  * `state/` — `console.rs` (a console: editor, session, chain), `results.rs`
    (result tabs, staged edits, the page query), `edits.rs` (grid edits and
    the DML that submits them), `groups.rs` (S21: the app's field groups
    `history`, `values`, `erd`, `term`, `dialogs`).
  * `action.rs` + `commands.rs` — console and result actions and the
    functions that apply them (run, explain, open table, load page,
    submit); `responses.rs` turns worker responses into state.
  * `views/` — one file per window or panel: `console.rs`, `results/`
    (toolbar / body / paging / actions), `grid.rs` / `table.rs`, `sources/`
    (explorer + the connection editor's sections + its pure
    `validate.rs`), `erd.rs` / `design.rs` /
    `compare.rs`, `history.rs`, `termview.rs`, `assistant.rs`, dialogs, …
    (`#[path]` keeps them direct children of `app`).
  * `shell.rs` (bars, dock layout, palette actions), `menus.rs`, `mcp.rs`,
    `parse_check.rs`, `update.rs` (software update, only when asked),
    `mac_menu.rs` (the macOS app menu).
  * `demo/` — demo / screenshot mode, compiled only with the `demo` cargo
    feature (on by default).
* `xtask` — `cargo xtask check` (fmt, clippy, test, crate graph, deny),
  `shots` (screenshot demos), `dist` (stripped release binary),
  `crate-graph`, `bench` (X9 (2): the `BENCHMARKS.md` table), `live` (the
  live database tests, one engine at a time), `sweep` (clears a large debug
  build), and on macOS `install` / `update-feed` (the update, tried locally).

### Where the pure logic lives

Everything in `dbreak-core`, most of `dbreak-erd`, `dbreak-mcp`'s
`tools.rs`, `dbreak-config`'s parsers and `dbreak-term`'s `state.rs` /
`input.rs` take data and return data, with no egui state and no I/O. New
behaviour should land in a pure crate with tests first and be wired into
`app/` second. `cargo test -p dbreak-core` builds no egui, tokio or
database driver.

## Demos and screenshots

Every screenshot in `docs/screenshots/` comes from a demo mode, never from
hand-cropping. `DBREAK_DEMO=<mode>` makes `DBreakApp::run_demo` (`app/demo/`) script the
UI (open tables, type, stage edits, open dialogs); `DBREAK_SCREENSHOT=path`
makes `maybe_screenshot` wait until the scene has settled, call
`request_screenshot` and quit. Demo and screenshot runs never read or write
the saved workspace, never touch the keychain, use `FakeProvider` for the
assistant and never start the MCP HTTP server. `cargo xtask shots` lists
the modes and their shots and is the source of truth (a test keeps it in
step with `app/demo/mod.rs`); a build without the `demo` feature has none
of this code. Most modes want
the demo databases from `demo/up.sh` (PostgreSQL), `demo/mysql.sh` and
`demo/sqlite.sh`.

## Engines

An engine is a `model::Engine` variant, a `Dialect` in
`crates/dbreak-core/src/dialect/<engine>.rs` (quoting, keywords, placeholders,
paging, `class_of`, explain), and a `Driver` in
`crates/dbreak-driver/src/driver/<engine>.rs` (connect, introspection, run with
stream cut, `fetch_more` / `close_cursor`, cancel, read-only, export,
`test_connection`), behind a cargo feature of `dbreak-driver`. `driver::connect`
dispatches on the engine. A build without the feature answers "no <engine>
support". Engines are never separate crates (the workspace stays ≤ 10 crates).

* Network engines (PostgreSQL, MySQL) are async on the shared tokio runtime.
  An SSH tunnel (`tunnel::open`: built-in `russh` or `ssh_system`) gives them a
  local port first.
* In-process engines (SQLite, DuckDB) are blocking: every call runs on
  `spawn_blocking` with the connection behind a mutex. A stream-cut read is a
  cursor thread that holds the connection and hands out batches on request.
  DuckDB keeps one database instance per source in a registry and gives each
  session a cloned connection, because DuckDB locks a file per process.
* `tests/conformance.rs` holds one `EngineSpec` per engine (scratch objects,
  typed-decode table, `Cap` → `Yes` / `No(reason)`). SQLite and DuckDB run in
  `cargo test`; PostgreSQL / MySQL run in `cargo xtask live` and the CI `live`
  job. A new engine adds a spec there, a row in `xtask/src/live.rs` and an
  entry in the CI `driver-features` matrix. The table is in `docs/ENGINES.md`.
* `driver::test_connection_stages` (Test connection) is engine-agnostic:
  password command → tunnel → TCP probe → the engine's `test_connection` →
  a read-only session through `connect`.

## AI

`docs/ASSISTANT.md` and `docs/MCP.md` have the details. The shape:

```
 chat / ⌘I / Suggest indexes            MCP client (stdio / HTTP)
            │                                     │
   dbreak-ai: provider + agent::run ──ToolExec──► dbreak-mcp: tools::call_full
                                                   ├ privacy_gate / privacy_filter
                                                   ├ read-only check + read-only session
                                                   └ propose_change ─► ProposalStore
                                                                     (<ws>/proposals/*.json)
                                                                           │
                         Proposed changes window ◄─────────────────────────┘
                         Apply = access mode + prod guard + confirm → ApplyDdl
```

* One tool implementation: the in-app agent (`mcp::agent::AgentTools`) and
  both MCP transports call `tools::call_full`, so read-only checks and AI
  privacy cannot differ between them.
* `dbreak-ai` depends on core only; it knows tools as `ToolSpec` + a
  `ToolExec` trait and never sees a database.
* Pure parts are tested without a provider: `inline::line_diff` / `apply`,
  `index_advice::parse` / `precheck`, `context::merge` / `build`,
  `proposals::classify`, the OpenAI SSE accumulator. The loop is tested
  with the Fake provider's scripted tool calls.

## Invariants

* **Independent code.** DBreak reimplements how DataGrip behaves. No
  decompiled or copied JetBrains code, text, icons or marks are ever
  committed; new work is written from behaviour and public docs.
* **No keychain in tests or demos.** Passwords stay in memory there; a
  keychain prompt would block unattended runs.
* **Layers hold** (`cargo xtask crate-graph`): core has no egui / tokio /
  network, only `dbreak-ui` and the binary use egui.
* **No network in tests.** Assistant tests use fixtures; live database
  tests are `#[ignore]` and need `DBREAK_TEST_*` URLs.
* **stdout is the MCP protocol** in `--mcp` mode: logs go to stderr only
  (enforced by `clippy::print_stdout`).
* **One session = one connection**, requests answered in order.
* **Every write goes through the prod guard** and, for explorer actions,
  a confirmation dialog.
* **AI never executes writes; only a click in the app applies (X9).** The
  agent and MCP clients have read-only tools on read-only sessions; a
  change is only ever *proposed* (`propose_change`, Suggest indexes) and
  waits in Proposed changes until the user clicks Apply. ⌘I edits text
  and runs nothing. AI privacy is enforced at the tool boundary.
* **DBreak never rewrites the user's SQL silently (X9).** A statement typed
  in a console is sent byte for byte: the row limit is a *stream cut* on
  the session (DBreak stops reading after N rows and keeps the cursor open
  for Fetch more), never a `LIMIT` added to the text. The only exceptions,
  each visible to the user:
  1. **Statement splitting**: a script is split at `;` and each statement
     is sent on its own (trimmed, without the separator).
  2. **`:name` parameters** on engines that bind them become `$1` / `?`
     placeholders with the values typed in the parameter bar (the
     inlined form is shown in the log and the result title).
  3. **App SQL that wraps the user's statement**, always shown in the log
     (`> …`) before it runs: Count (`select count(*) from (…) t`), Explain
     (`explain (format json) …` / `explain format=json …` / `explain query
     plan …`, also used for the export row estimate), column statistics
     (`select … from (select * from (…) s0 limit 10000) s`).

  SQL that DBreak writes itself (explorer table open, filters, sort, grid
  DML, DDL from Structure / ERD / generator, export of an explorer table)
  may carry limits, but they are visible: "LIMIT n added by DBreak" on the
  result (click = the statement sent), the commit preview for grid DML,
  the Pending DDL pane before Apply. MCP `run_query` sends the checked
  statement as written and returns `applied_limit` + `limit_method`.
  Audit table and access modes: `docs/SAFETY.md`.
* **Shortcuts only through `dbreak_ui::keymap`**: never a literal chord for
  a command, and never a global keymap (it lives in the egui context).
* **Secrets (X8).** No password, key or master password is ever written
  to a file in plain text or with a key stored beside it: the keychain, the
  Argon2id + XChaCha20-Poly1305 file `secrets.enc` (versioned header as
  AAD) or memory only. No store is read at start, only when a source in
  Save mode connects; that holds for headless `dbreak --mcp` too (the
  backend's `PasswordLookup` runs on a source's first connect). Password command output is never stored or logged,
  the child gets a minimal environment and placeholders travel as env
  vars. Importers never open another app's credential files or keychain
  items; imported sources get `password_mode = ask`. Tests grep written
  files for every test password.
* Saved file formats (`settings.json`, `layout.json`, `history.jsonl`,
  `.design.json`, `keymap.toml`, `security.toml`, `secrets.enc` v1,
  `mcp-clients.toml`, `mcp-grants.toml`, `mcp-audit.jsonl`,
  `recent-workspaces.json`) change only with a migration.
