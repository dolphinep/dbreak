# DBreak — notes for AI agents working in this repo

A database IDE in Rust (eframe/egui 0.38), built for the breakfastz channel as a
clean-room study of how DataGrip behaves. **DBreak** ("ดีเบรก", DB + breakfast)
was called DataFastz until 5 Dec 2026: the binary is `dbreak`, switches are
`DBREAK_*` (old `DATAFASTZ_*` names are a deprecated fallback in `src/env.rs`,
remove them next release), config is `~/.config/dbreak` (moved once from
`~/.config/datafastz`), keychain service `dbreak` (old `datafastz` entries move
lazily). Read `README.md` (status per release) and `docs/PLAN.md` (v2 roadmap +
the v3 row) before changing anything.

## Rules
- **Clean-room.** Never open, copy, quote or commit decompiled JetBrains code; use
  behaviour, names and numbers only. No JetBrains icons, names or marks in the UI.
  Never touch licensing or activation of any product.
- **Identity.** Commit as `dolphinep <42509012+dolphinep@users.noreply.github.com>`
  (`git -c user.name=dolphinep -c user.email=…`). Never a real name or e-mail.
  The remote is private (`dolphinep/dbreak` once the owner renames the GitHub repo; the git remote URL is left as it is). Commit **and push** every commit (owner's rule since 5 Dec 2026): `git pull --rebase --autostash` first, never force-push.
- **Secrets.** Never commit passwords, tokens, keys, `.env`, home paths
  (`/Users/...`). The demo DB creds (`breakfast`/`breakfast` on 127.0.0.1:55439)
  are local Docker only.
- **One build at a time.** Never run `cargo build`/`cargo test`/the app in
  parallel (it froze the owner's machine).
- **Quality gate** before every commit: `cargo fmt`, `cargo clippy -- -D warnings`,
  `cargo test`. Public code: English comments and test names.
- **Reply to the owner in Thai**; code, comments and commit messages in English.

## Running
```sh
demo/up.sh                                  # demo Postgres in Docker + seed
PGHOST=127.0.0.1 PGPORT=55439 PGUSER=breakfast PGPASSWORD=breakfast PGDATABASE=breakfast cargo run --release
```
Dev switches (`README.md` → Run): `DBREAK_AUTORUN=1`, `DBREAK_EDITOR="…"`,
`DBREAK_SCREENSHOT=path.png`, `DBREAK_THEME=light|dark`,
`DBREAK_DEMO=stage|submit|table:<t>|ddl:<t>|complete|history|plan|chain|palette` (W2c: `import|find|goto|goto-col`),
V2: `sort|newrow|transpose|record|viewer|viewer-image|filter|export|fk`;
`DBREAK_EXPORT_DIR=dir` for whole-result exports (shoot `export` with it).
V3: `sources|readonly|readonly-allow|editor` (the `v3-*.png` shots); `--workspace <name>`;
V4: `erd|erd-light|erd-focus|graph` (the `v4-*.png` shots, need `demo/seed-erd.sql`) and
`erd-export` (writes `docs/screenshots/v4-erd.svg`, or `$DBREAK_ERD_OUT`, then quits);
V5: `DBREAK_SQLITE=demo/shop.sqlite` and `DBREAK_MYSQL=mysql://breakfast:breakfast@127.0.0.1:33069/breakfast`
add unsaved sources (connected at start, password in memory); demos `sqlite` (with
`DBREAK_EDITOR="select * from orders"`), `mysql`, `engines` (PG* + both) → the `v5-*.png` shots.
V6: demos `terminal` (popup over a prod copy of the env source), `assistant`, `ai-error`, `settings-ai` → the
`v6-*.png` shots; the assistant uses `FakeProvider` in demo/screenshot runs (never the network or a real key),
and the MCP HTTP server never starts in them. `dbreak --mcp [--workspace <name>]` = headless MCP on stdio
(stdout is the protocol; logs go to stderr; `DBREAK_NO_KEYCHAIN=1` skips the keychain — use it with a
throwaway `HOME` when testing). Never call the real Claude API / Ollama from tests (fixtures only).
Live engine tests are `#[ignore]`: `DBREAK_TEST_MYSQL=mysql://… DBREAK_TEST_PG=postgres://… cargo test live -- --ignored`;
`DBREAK_KEEP_STATE=1` lets demo/screenshot runs persist (only with a throwaway `HOME`);
`DBREAK_KNOWN_HOSTS=file` for SSH host keys.
W1a: demos `highlight`, `confirm` (stops at the dialog, runs nothing), `about`, and `export` (now the Export
window) → the `w1-*.png` shots; `v1-shell.png` = `DBREAK_AUTORUN=1` with no demo. Demo/screenshot runs and tests never touch
the OS keychain (passwords stay in memory) — keep it that way, a prompt blocks unattended runs.
W1b: demo `layout` (→ `w1-layout.png`), `transpose` (whole-page transposed grid → `w1-transpose.png`), `record`
(Record view → `w1-record.png`), `erd` (dev + prod pair, draws prod → `w1-erd.png`); `DBREAK_RESULTS=inline|bottom`
overrides the `results_placement` setting (settings.json, default `bottom`). Dock = editor area (consoles, `Tab::Table`,
ERD, Assistant) + tool window (`Results` of the active console, Output, Problems, Terminal); `layout.json`
without Problems/Terminal is pre-W1b and is replaced by the default once (note in Output).
W2a: demos `terminal` (in-app tab, `psql` via env + `\dt` → `w2-terminal.png`; the V6 popup shot `v6-terminal.png`
is kept, the popup no longer opens by itself) and `terminal-colors` (→ `w2-terminal-colors.png`). Demo terminals run
`/bin/sh` with `PS1="dbreak $ "`, a throwaway `HOME` + `.pgpass` under `$TMPDIR/dbreak-demo-term/` (demo creds only) and
Homebrew `libpq` on PATH — never the owner's shell rc, prompt or home path. Crates: `portable-pty` (PTY, MIT) +
`vt100` 0.18 (parser, MIT); not `egui_term` (stuck on egui 0.31). Limits: no ligatures, no image protocols, full-screen
TUIs best-effort (W2b: resize edge cases, scroll regions, mouse reporting). Live PTY tests are `#[ignore]` (`cargo test live_ -- --ignored`).
W2b: custom title bar — macOS keeps the native traffic lights over our top bar (`with_titlebar_shown(false)` +
`with_fullsize_content_view`, 78 px left inset, none in full screen), Linux/Windows `with_decorations(false)` + our
min/max/close; empty bar space = `StartDrag`, double-click = maximise. Setting `native_title_bar` (settings.json,
Settings page + palette, read at start by `main.rs` via `app::titlebar_mode`) restores OS decorations next start;
`DBREAK_TITLEBAR=native|custom` overrides for one run; demo/screenshot runs ignore the setting. Screenshot runs paint
stand-in traffic lights (the OS draws the real ones outside the GL framebuffer) — say so wherever the shot is shown.
Explorer right-click menus on 4 levels live in `src/app/menus.rs` (menus push `ExplorerAct`s; `schema_tree` runs them);
writes go through `run_explorer_write` (prod guard + confirmation always + schema refresh) or the confirmation dialog
(`ConfirmWhat::DeleteSource`). Demos `menus` (table menu → `w2-menu-table.png`), `menus:source` (→ `w2-menu-source.png`),
`menus:schema`, `menus:column`, `menus:rename` (stops at the dialog); `w2-titlebar.png` = `DBREAK_AUTORUN=1`.
W2c: Import from CSV = `src/import.rs` (pure: decode, parser, sniffer, type guesses, CREATE / INSERT / COPY text) +
`src/app/import_dialog.rs` (window, guard + `ConfirmWhat::Import`) + `Request::Import` in the driver worker (one
transaction, progress, cancel = rollback; `Driver::copy_in` = PostgreSQL COPY, else 500-row INSERTs). Find in files =
`src/find.rs` (pure: query → regex, line search, usage query) + `src/app/find_panel.rs` (`Tab::Find`, on-demand tool tab;
search thread; Go to column / routine DDL). `Driver::load_routines` (PG, MySQL; sources ask after each schema load).
Demos `import` (window over `demo/import-sample.csv`; imports nothing, no DB side effects → `w2-import.png`), `find`,
`goto`, `goto-col` (→ `w2-find.png`, `w2-goto.png`, `w2-goto-col.png`; want `demo/seed-w2c.sql`, the `reports` schema
with a view + function, loaded by `up.sh`). The live test `pg_live_import_uses_copy` creates and drops
`public.w2c_live_import` in the demo DB.
W3a: ERD Design mode = `src/erd/design.rs` (pure: `Design` document with stable ids + `origin` names, portable
`PType`, `.design.json` v1, `from_schema`, `diff` → ordered `Change`s; only `tracked` tables are ever dropped) +
`src/erd/ddl_gen.rs` (pure: `ddl_for(changes, dialect)` PG / MySQL / SQLite, rebuild-needed notes, `script`) +
`src/app/design.rs` (`DesignState` in `ErdView.design`: undo/redo, side pane editors, Pending DDL pane, Apply via
`ConfirmWhat::ApplyDesign` + `Request::ApplyDdl` (one transaction when `Dialect::transactional_ddl`), autosave to
`<ws>/erd/<name>.design.json`, demos). Canvas: `Canvas::design` turns on column ports (drag = `Output::link`) and
clickable edges. Demos `design` (blank, 3 tables + 2 FKs → `w3-design.png`) and `design-alter` (seeded from `shop`,
rename + add → `w3-design-alter.png`); both stop before Apply (no DB side effects, nothing saved). Acceptance:
`sqlite_live_design_apply_and_read_back` (temp file, always runs) and `pg_live_design_apply_and_read_back`
(`#[ignore]`, creates and drops the scratch schema `w3_live` in the demo DB).
W3b: schema compare = `src/erd/compare.rs` (pure: normalise serial / identity / auto_increment / rowid = serial,
port the source to the target engine, reconcile spellings, tree of differences, script = W3a `diff` + `ddl_for` +
header, drops opt-in) + `src/app/compare.rs` (`CompareDlg` window, `Tab::Compare` with tree / detail / script, Open in
console = new console bound to the target, never applies by itself). Demos `compare` (**writes**: its own session
creates the scratch schema `w3_compare` in the demo PG as a drifted copy of `shop`, compares, drops it again before the
shot → `w3-compare.png`) and `compare-window` (window only, no side effects). Live test
`pg_live_compare_finds_one_added_column` (`#[ignore]`, creates and drops `w3_cmp_live`; `shop` is only read).
W4a (editor): `src/format.rs` (pure SQL formatter: tokenizer per flavour, clause rules, `format` / `format_range`,
idempotent fixtures) + `src/editing.rs` (pure editing commands on byte offsets: comments, duplicate, move / delete /
join lines, extend selection, rename targets, multi-caret ops) + `src/app/editor.rs` (console wiring: Edit menu,
`EDITOR_KEYS`, multi-caret input + painting, read-only tint, rename popup, demos `format` / `multicursor`;
`readonly` → `w4-readonly.png`) + `src/keymap.rs` (the one shortcut registry: `Cmd`, `DEFS` with ids / areas /
defaults / fixed rows, exact `Chord` matching, `consume` / `pressed` / `label` / `hint`; **never write a literal
shortcut or `consume_key` chord for a command — add a `Cmd`**) + `src/app/keymap_page.rs` (Keymap window, chord
recording at the start of the frame, conflicts, demo `keymap` → `w4-keymap.png`) + `src/app/history.rs` (history
filters / regex / favorites / row actions, ⌘E recent popup, demo `history` → `w4-history.png`, seeds two fake entries
in memory and runs one failing statement). Settings files: `settings.json` gains `keyword_case` (upper / lower /
keep); `~/.config/dbreak/keymap.toml` (`[bindings]`, only changed commands, by id); `<ws>/favorites.toml`
(`[[favorite]]` name / sql / source); `history.jsonl` lines gain `ok`. Demo / screenshot runs write none of them.
W4b (data): `src/datanav.rs` (pure: outgoing / incoming FKs, key chips, related-count SQL, table-stats SQL per engine +
parse, column-stats plans with `TABLESAMPLE` / `LIMIT` sampling + parse) + `src/app/navigate.rs` (Go to referenced row,
Related rows popover, explorer table tooltip, whole-table statistics pane; one-off requests ride the console session
via `Console.aux`, table stats / enum labels the source's introspection session; demos `fk-nav` / `related` /
`colstats`) + `src/celledit.rs` (pure: editor per type, date parts / month grid, bool cycle, MySQL enum labels, JSON
tree path ops, hex literal / head, Thai-safe `clip_chars`) + `src/app/editors.rs` (PG enum catalog query, enum labels
per result column, JSON Tree tab widget, bytea upload / download, `drop_unpinned` for pinned results; demos `editors` /
`json-tree` / `pinned`) + the grid's `special_editor` (calendar / bool / enum popups) + `src/chartspec.rs` (pure: chart
spec, series builder, the Assistant's fenced `{"chart": …}` parser) + `src/app/chart.rs` (chart view with
**`egui_plot` 0.39**, PNG export via `request_screenshot` cropped to the plot, Ask about this result, Apply chart;
demos `chart` / `ask-result`, offline FakeProvider only) + ERD `erd_open_sample`. Demo data: `demo/seed-w4b.sql`
(schema `cafe`: enum `dish_kind`, `cafe.specials` with Thai titles, boolean, timestamptz, date, jsonb, bytea), loaded
by `demo/up.sh`. `serde_json` has `preserve_order` (JSON edits keep key order). All W4b demos are read-only.
Screenshots for README/docs come from these demo modes, never hand-cropped.
`submit` writes to the demo DB: shoot it with
`DBREAK_EDITOR="select * from menu where id > 2490 order by id"` (its last row has no
orders) and run `demo/up.sh` afterwards. Demo/screenshot runs never touch the saved
workspace (`~/.config/dbreak/workspaces/<ws>/`).

Headless (VPS, no display): `sudo apt install xvfb mesa-utils libgl1-mesa-dri` then
`xvfb-run -a -s "-screen 0 2560x1640x24" env LIBGL_ALWAYS_SOFTWARE=1 ./target/release/dbreak`.
eframe needs a GL context; without Xvfb it exits at start.

## Layout
`src/main.rs` (window, icon) · `src/ui/` (design system: `tokens.rs` colours/spacing/themes,
`fonts.rs`, `widgets.rs`, `toast.rs`, `palette.rs` command palette) · `src/app/mod.rs` (app state,
consoles, result view, explorer, history, demo driver) · `src/app/shell.rs` (top/activity/status
bars, egui_dock layout (W1b: editor area + tool window, layout migration) + persistence, palette actions) · `src/app/grid.rs` (data grid incl. the W1b transposed grid, plan view,
stats) · `src/app/table.rs` (filter bar, find, pager, banner, cell viewer, record form) ·
`src/app/sources.rs` (data sources: explorer roots, console binding, prod guard, connection
editor) · `src/app/files.rs` (consoles as .sql files, Queries panel, snippets, workspace switch) ·
`src/app/erd.rs` (ERD dock tab: toolbar, side pane, positions in `<ws>/erd/<source>.json`, export, demos) ·
`src/app/design.rs` (W3a Design mode: editors, Pending DDL, Apply, `.design.json`) ·
`src/app/compare.rs` (W3b Compare window + tab) ·
`src/app/editor.rs` (W4a console editor commands, multi-caret, read-only tint) · `src/app/history.rs` (W4a history
panel + favorites + ⌘E) · `src/app/keymap_page.rs` (W4a Keymap window) · `src/keymap.rs` (W4a shortcut registry) ·
`src/format.rs` (W4a SQL formatter, pure) · `src/editing.rs` (W4a editing commands, pure) ·
`src/datanav.rs` · `src/celledit.rs` · `src/chartspec.rs` (W4b, pure) · `src/app/navigate.rs` · `src/app/editors.rs` ·
`src/app/chart.rs` (W4b data navigation, cell editors / pinned results, charts + Ask about this result) ·
`src/erd/` (V4, pure + tested: `model.rs` schema → tables + relations, `layout.rs` layered auto-layout,
`geom.rs` cards / edges / crow's feet, `graph.rs` force layout, `svg.rs`, `png.rs` via resvg; `canvas.rs` egui painter;
W3a `design.rs` document + diff, `ddl_gen.rs` DDL per dialect; W3b `compare.rs` schema compare + migration script) ·
`src/env.rs` (W1a: `DBREAK_*` / deprecated `DATAFASTZ_*` lookup, config dir move, Output notes) ·
`src/import.rs` + `src/app/import_dialog.rs` (W2c Import from CSV) · `src/find.rs` + `src/app/find_panel.rs`
(W2c Find in files / Go to) · `src/lint.rs` (W1a dangerous-statement linter, pure) · `src/app/confirm.rs` (W1a confirmation dialog: submit /
staging / truncate-drop / commit / linter) · `src/app/export_dialog.rs` (W1a Export window + save picker) ·
`src/app/about.rs` · `src/app/toolwin.rs` (W1b tool window: Results strip, Problems) · `src/app/terminal.rs` (V6 env, pre-connect, external terminal scripts + popup) ·
`src/app/titlebar.rs` (W2b title bar: env / setting rule, viewport builder, drag + window buttons) ·
`src/app/menus.rs` (W2b explorer menus, rename / export-schema / filter-column / properties, demos) ·
`src/app/termview.rs` (W2a Terminal tab: terminal strip, cell grid painter, keys / selection / wheel, ANSI palette, demos) ·
`src/term/` (W2a engine, UI-free: `state.rs` vt100 hooks + `TermState` snapshot + selection text (pure, tested), `input.rs` key → bytes
(pure, tested), `pty.rs` `Terminal` = portable-pty shell + reader thread, write / resize / snapshot, kill on drop) · `src/app/assistant.rs` (V6 Assistant dock
tab, quick asks, settings, demos) · `src/app/mcp.rs` (in-app MCP HTTP toggle, Settings → MCP) · `src/ai/` (V6: `mod.rs`
`AiProvider` trait + job thread, `claude.rs` Messages API SSE, `ollama.rs`, `fake.rs` canned demo replies,
`context.rs` schema summary under a token budget) · `src/mcp/` (V6: `tools.rs` pure tool layer + read-only check,
`backend.rs` read-only driver sessions, `server.rs` rmcp handler + stdio + HTTP) ·
`src/view.rs` (sort comparator, filter chips → WHERE) · `src/driver/` (V5: `mod.rs` = the `Driver` /
`Dialect` traits, request/response protocol, worker thread, `PageBuilder`, generic submit; `postgres.rs`
tokio-postgres; `sqlite.rs` rusqlite on spawn_blocking; `mysql.rs` mysql_async — each: dialect, connect,
introspection, run, export, cancel, read-only; new engine = a new `Kind` + one file here) · `src/workspace.rs` (DataSource, workspace.toml,
URL parser, paths, snippets) · `src/secrets.rs` (keychain + session memory) · `src/tunnel.rs` (russh port forward) · `src/sql.rs` (split, select-to-run, identifiers, `:name`
parameters, read/write classifier) · `src/complete.rs` · `src/ddl.rs` · `src/export.rs` · `src/plan.rs` ·
`assets/fonts/` (Inter subset without PUA, IBM Plex Mono, IBM Plex Sans Thai Looped; OFL) · `docs/` (logo, screenshots, plan, devlog) ·
`demo/` (seed, `seed-erd.sql` shop schema, `seed-w2c.sql` reports schema, `import-sample.csv`, up script; V5: `sqlite.sh` → `demo/shop.sqlite` (git-ignored)
from `seed-sqlite.sql`, `mysql.sh` → `bfz-datagrip-mysql` (mysql:8, 127.0.0.1:33069, breakfast/breakfast) +
`seed-mysql.sql`). MongoDB is out of scope.
