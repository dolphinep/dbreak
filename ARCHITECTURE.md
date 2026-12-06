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
                    │   tokio runtime + one connection
                    ▼
             Driver (postgres.rs | mysql.rs | sqlite.rs)
```

* A **session** is a `driver::DbHandle`: one OS thread, one tokio runtime,
  one connection. Requests (`driver::Request`: connect, run, page, submit,
  export, import, cancel, …) are queued on it and answered in order as
  `driver::Response`s. The worker calls a repaint closure so egui wakes up.
* Each console owns its session; each data source has one more for
  introspection. One-off requests (related-row counts, enum labels) ride
  an existing session instead of opening a new connection.
* Other background work uses named threads and an `mpsc` channel the UI
  polls: the assistant (`ai/`), find in files, PNG export, connection tests.

## Code map

Workspace members:

* `crates/dbreak` — the app (binary `dbreak`).
* `crates/dbreak-term` — the terminal engine: PTY, `vt100` parser, key →
  bytes. UI-free; the app draws it in `app/termview.rs`.
* `xtask` — `cargo xtask check` (quality gate) and `cargo xtask shots`
  (screenshot demos).

Inside `crates/dbreak/src`:

* `main.rs` — arguments (`--workspace`, `--mcp`), logging, window options.
* `app/` — everything drawn. `mod.rs` holds `DBreakApp` (state, consoles,
  result view, explorer, demo driver); one file per area: `shell.rs` (bars,
  dock layout, palette actions), `grid.rs` / `table.rs` (data grid),
  `sources.rs` (data sources, prod guard, connection editor), `erd.rs` /
  `design.rs` / `compare.rs`, `editor.rs`, `history.rs`, `termview.rs`,
  `assistant.rs`, dialogs (`confirm.rs`, `export_dialog.rs`,
  `import_dialog.rs`, …).
* `ui/` — design system: tokens (colours, spacing, themes), fonts, widgets,
  toasts, command palette.
* `driver/` — the `Driver` (one session) and `Dialect` (pure SQL-text rules)
  traits, the request / response protocol, the worker; one file per engine.
  A new engine is a new `workspace::Kind` and one file here.
* `ai/` — `AiProvider` (Claude Messages API, Ollama, a fake for demos) and
  the schema summary sent as context.
* `mcp/` — the MCP server: a pure tool layer with the read-only check,
  read-only driver sessions, stdio and loopback HTTP transports.
* `erd/` — model, layout, geometry, graph, SVG / PNG, Design mode document
  and diff, DDL per dialect, schema compare. The egui painter is
  `erd/canvas.rs`.
* `workspace.rs`, `secrets.rs`, `env.rs`, `tunnel.rs` — data sources and
  `workspace.toml`, OS keychain, `DBREAK_*` switches and config dir, SSH
  port forwarding.
* `logging.rs` — tracing setup, `LogErr` for best-effort side effects,
  named thread spawn.

### Where the pure logic lives

These modules take data and return data; they have no egui state, no I/O
and most of the unit tests: `sql.rs` (split, statement under the caret,
`:name` parameters, read / write classifier), `complete.rs`, `ddl.rs`,
`export.rs`, `plan.rs`, `view.rs` (sort, filter chips → WHERE), `lint.rs`,
`format.rs`, `editing.rs`, `keymap.rs` (the one shortcut registry),
`import.rs`, `find.rs`, `datanav.rs`, `celledit.rs`, `chartspec.rs`, most
of `erd/`, `mcp/tools.rs`, and `dbreak-term`'s `state.rs` / `input.rs`.
New behaviour should land in a pure module with tests first and be wired
into `app/` second.

## Demos and screenshots

Every screenshot in `docs/screenshots/` comes from a demo mode, never from
hand-cropping. `DBREAK_DEMO=<mode>` makes `DBreakApp::run_demo` script the
UI (open tables, type, stage edits, open dialogs); `DBREAK_SCREENSHOT=path`
makes `maybe_screenshot` wait until the scene has settled, call
`request_screenshot` and quit. Demo and screenshot runs never read or write
the saved workspace, never touch the keychain, use `FakeProvider` for the
assistant and never start the MCP HTTP server. `cargo xtask shots` lists
the modes and their shots; `CLAUDE.md` has the full table. Most modes want
the demo databases from `demo/up.sh` (PostgreSQL), `demo/mysql.sh` and
`demo/sqlite.sh`.

## Invariants

* **Clean-room.** DBreak studies how DataGrip behaves. No decompiled or
  copied JetBrains code, text, icons or marks, ever.
* **No keychain in tests or demos.** Passwords stay in memory there; a
  keychain prompt would block unattended runs.
* **No network in tests.** Assistant tests use fixtures; live database
  tests are `#[ignore]` and need `DBREAK_TEST_*` URLs.
* **stdout is the MCP protocol** in `--mcp` mode: logs go to stderr only
  (enforced by `clippy::print_stdout`).
* **One session = one connection**, requests answered in order.
* **Every write goes through the prod guard** and, for explorer actions,
  a confirmation dialog.
* **Shortcuts only through `keymap.rs`**: never a literal chord for a
  command.
* Saved file formats (`settings.json`, `layout.json`, `history.jsonl`,
  `.design.json`, `keymap.toml`) change only with a migration.
