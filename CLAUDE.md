# DBreak — notes for AI agents working in this repo

A database IDE in Rust (eframe/egui 0.38), built for the breakfastz channel as an
independent reimplementation of how DataGrip behaves. **DBreak** ("ดีเบรก", DB + breakfast)
was called DataFastz until 5 Dec 2026: the binary is `dbreak`, switches are
`DBREAK_*` (old `DATAFASTZ_*` names are a deprecated fallback in `crates/dbreak-config/src/env.rs`;
the owner says when they go), config is `~/.config/dbreak` (moved once from
`~/.config/datafastz`), keychain service `dbreak` (old `datafastz` entries move
lazily). Read `README.md`, `CHANGELOG.md` (what each phase added), `ARCHITECTURE.md` and `docs/PLAN.md`
(v2 roadmap + the v3 / v4 rows; the v4 plan is in the channel repo) before changing anything.

## Rules
- **Independent code.** Never open, copy, quote or commit decompiled JetBrains code; use
  behaviour, names and numbers only. No JetBrains icons, names or marks in the UI.
  Never touch licensing or activation of any product.
- **Identity.** Commit as `dolphinep <42509012+dolphinep@users.noreply.github.com>`
  (`git -c user.name=dolphinep -c user.email=…`). Never a real name or e-mail.
  The remote `dolphinep/dbreak` is **public**: everything pushed can be read by anyone. Commit **and push** every commit (owner's rule since 5 Dec 2026): `git pull --rebase --autostash` first, never force-push.
- **Secrets.** Never commit passwords, tokens, keys, `.env`, home paths
  (`/Users/...`). The demo DB creds (`breakfast`/`breakfast` on 127.0.0.1:55439)
  are local Docker only.
- **One build at a time.** Never run `cargo build`/`cargo test`/the app in
  parallel (it froze the owner's machine).
- **Quality gate** before every commit: `cargo xtask check` = `cargo fmt --all --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, one after the
  other, then `cargo xtask crate-graph` and `cargo deny check` (skipped with a note if cargo-deny is not installed). Public code: English
  comments and test names.
- **Disk.** `target/debug` only grows (stale object files + incremental caches; it reached 56 GB on 10 Dec).
  Debug info is line tables for our crates and off for dependencies (`[profile.dev]`); `cargo xtask check` prints a
  hint past 20 GB and `cargo xtask sweep [--max-gb n]` clears the debug build (never while another cargo runs).
- **Moves** use `git mv` in a commit of their own (no content edits), so `git log --follow` works.
- **Workspace layers (X7).** `crates/dbreak-core` (pure, no egui / tokio / network) · `dbreak-config` (env, keychain,
  workspace / history files) · `dbreak-driver` (sessions, features `postgres` `mysql` `sqlite` `ssh`; the process's one tokio
  runtime `dbreak_driver::runtime()`, also driving `dbreak-ai` (a `Handle` passed in) and `dbreak-mcp` — never block inside
  a task: own thread + `block_on`, or `spawn_blocking`) · `dbreak-erd` (ERD without UI, emath / ecolor only) · `dbreak-ai` · `dbreak-mcp` ·
  `dbreak-term` · `dbreak-ui` (the only library on egui: design system, theme engine, keymap, highlight, ERD canvas) ·
  `dbreak` (binary: `app/` = `mod.rs` + `state/` + `action.rs` / `commands.rs` / `responses.rs` + `views/` + `demo/`).
  `cargo xtask crate-graph` checks the rules (part of `cargo xtask check`); see `ARCHITECTURE.md`. Library crates
  return `thiserror` errors (the driver: `DriverError` / `DbResult`, engine errors kept as variants for `describe`, `err!` / `bail!` for messages); no `anyhow`.
- **Demo code** is behind the `demo` cargo feature of `dbreak` (default on): new `*_demo` helpers get
  `#[cfg(feature = "demo")]`, new modes go into `xtask/src/main.rs` and `app/demo/mod.rs` `MODES` (a test checks both).
  CI builds `-p dbreak --no-default-features` too. Shipped builds never carry it (audit #44): `cargo xtask dist`
  and `release.yml` build with `--no-default-features` (tests in `xtask` check both); `cargo run` / `cargo xtask shots` keep it.
- **Reply to the owner in Thai**; code, comments and commit messages in English.

## Running
```sh
demo/up.sh                                  # demo Postgres in Docker + seed
PGHOST=127.0.0.1 PGPORT=55439 PGUSER=breakfast PGPASSWORD=breakfast PGDATABASE=breakfast cargo run --release
```
Dev switches (`README.md` → Run): `DBREAK_AUTORUN=1`, `DBREAK_EDITOR="…"`,
`DBREAK_SCREENSHOT=path.png`, `DBREAK_THEME=<theme id>` (old `light|dark` still work),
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
Live engine tests are `#[ignore]`: `DBREAK_TEST_MYSQL=mysql://… DBREAK_TEST_PG=postgres://… cargo test live -- --ignored` (a missing variable prints `SKIPPED: …`; with `DBREAK_LIVE=1`, as `cargo xtask live` sets it, the test fails);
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
Explorer right-click menus on 4 levels live in `crates/dbreak/src/app/menus.rs` (menus push `ExplorerAct`s; `schema_tree` runs them);
writes go through `run_explorer_write` (prod guard + confirmation always + schema refresh) or the confirmation dialog
(`ConfirmWhat::DeleteSource`). Demos `menus` (table menu → `w2-menu-table.png`), `menus:source` (→ `w2-menu-source.png`),
`menus:schema`, `menus:column`, `menus:rename` (stops at the dialog); `w2-titlebar.png` = `DBREAK_AUTORUN=1`.
W2c: Import from CSV = `crates/dbreak-core/src/import.rs` (pure: decode, parser, sniffer, type guesses, CREATE / INSERT / COPY text) +
`crates/dbreak/src/app/views/import_dialog.rs` (window, guard + `ConfirmWhat::Import`) + `Request::Import` in the driver worker (one
transaction, progress, cancel = rollback; `Driver::copy_in` = PostgreSQL COPY, else 500-row INSERTs). Find in files =
`crates/dbreak-core/src/find.rs` (pure: query → regex, line search, usage query) + `crates/dbreak/src/app/views/find_panel.rs` (`Tab::Find`, on-demand tool tab;
search thread; Go to column / routine DDL). `Driver::load_routines` (PG, MySQL; sources ask after each schema load).
Demos `import` (window over `demo/import-sample.csv`; imports nothing, no DB side effects → `w2-import.png`), `find`,
`goto`, `goto-col` (→ `w2-find.png`, `w2-goto.png`, `w2-goto-col.png`; want `demo/seed-w2c.sql`, the `reports` schema
with a view + function, loaded by `up.sh`). The live test `pg_live_import_uses_copy` creates and drops
`public.w2c_live_import` in the demo DB.
W3a: ERD Design mode = `crates/dbreak-erd/src/erd/design.rs` (pure: `Design` document with stable ids + `origin` names, portable
`PType`, `.design.json` v1, `from_schema`, `diff` → ordered `Change`s; only `tracked` tables are ever dropped) +
`crates/dbreak-erd/src/erd/ddl_gen.rs` (pure: `ddl_for(changes, dialect)` PG / MySQL / SQLite, rebuild-needed notes, `script`) +
`crates/dbreak/src/app/views/design.rs` (`DesignState` in `ErdView.design`: undo/redo, side pane editors, Pending DDL pane, Apply via
`ConfirmWhat::ApplyDesign` + `Request::ApplyDdl` (one transaction when `Dialect::transactional_ddl`), autosave to
`<ws>/erd/<name>.design.json`, demos). Canvas: `Canvas::design` turns on column ports (drag = `Output::link`) and
clickable edges. Demos `design` (blank, 3 tables + 2 FKs → `w3-design.png`) and `design-alter` (seeded from `shop`,
rename + add → `w3-design-alter.png`); both stop before Apply (no DB side effects, nothing saved). Acceptance:
`sqlite_live_design_apply_and_read_back` (temp file, always runs) and `pg_live_design_apply_and_read_back`
(`#[ignore]`, creates and drops the scratch schema `w3_live` in the demo DB).
W3b: schema compare = `crates/dbreak-erd/src/erd/compare.rs` (pure: normalise serial / identity / auto_increment / rowid = serial,
port the source to the target engine, reconcile spellings, tree of differences, script = W3a `diff` + `ddl_for` +
header, drops opt-in) + `crates/dbreak/src/app/views/compare.rs` (`CompareDlg` window, `Tab::Compare` with tree / detail / script, Open in
console = new console bound to the target, never applies by itself). Demos `compare` (**writes**: its own session
creates the scratch schema `w3_compare` in the demo PG as a drifted copy of `shop`, compares, drops it again before the
shot → `w3-compare.png`) and `compare-window` (window only, no side effects). Live test
`pg_live_compare_finds_one_added_column` (`#[ignore]`, creates and drops `w3_cmp_live`; `shop` is only read).
W4a (editor): `crates/dbreak-core/src/format.rs` (pure SQL formatter: tokenizer per flavour, clause rules, `format` / `format_range`,
idempotent fixtures) + `crates/dbreak-core/src/editing.rs` (pure editing commands on byte offsets: comments, duplicate, move / delete /
join lines, extend selection, rename targets, multi-caret ops) + `crates/dbreak/src/app/views/editor.rs` (console wiring: Edit menu,
`EDITOR_KEYS`, multi-caret input + painting, read-only tint, rename popup, demos `format` / `multicursor`;
`readonly` → `w4-readonly.png`) + `crates/dbreak-ui/src/keymap.rs` (the one shortcut registry: `Cmd`, `DEFS` with ids / areas /
defaults / fixed rows, exact `Chord` matching; the keymap in use lives in the egui context (X7): `keymap::take(ctx, cmd)`,
`keymap::label(ctx, cmd)` / `hint`, or `let km = keymap::of(ctx)` *before* an `input` closure and `km.consume(i, cmd)` /
`km.pressed(i, cmd)` inside it (calling `of` inside an input / memory closure deadlocks); **never write a literal
shortcut or `consume_key` chord for a command — add a `Cmd`**; the command palette takes a command's label from `DEFS` via `palette_label`, `Def::in_palette` when its text differs, and `shell::palette_action` maps `Cmd` → `Action`) + `crates/dbreak/src/app/views/keymap_page.rs` (Keymap window, chord
recording at the start of the frame, conflicts, demo `keymap` → `w4-keymap.png`) + `crates/dbreak/src/app/views/history.rs` (history
filters / regex / favorites / row actions, ⌘E recent popup, demo `history` → `w4-history.png`, seeds two fake entries
in memory and runs one failing statement). Settings files: `settings.json` gains `keyword_case` (upper / lower /
keep); `~/.config/dbreak/keymap.toml` (`[bindings]`, only changed commands, by id); `<ws>/favorites.toml`
(`[[favorite]]` name / sql / source); `history.jsonl` lines gain `ok`. Demo / screenshot runs write none of them.
W4b (data): `crates/dbreak-core/src/datanav.rs` (pure: outgoing / incoming FKs, key chips, related-count SQL, table-stats SQL per engine +
parse, column-stats plans with `TABLESAMPLE` / `LIMIT` sampling + parse) + `crates/dbreak/src/app/views/navigate.rs` (Go to referenced row,
Related rows popover, explorer table tooltip, whole-table statistics pane; one-off requests ride the console session
via `Console.aux`, table stats / enum labels the source's introspection session; demos `fk-nav` / `related` /
`colstats`) + `crates/dbreak-core/src/celledit.rs` (pure: editor per type, date parts / month grid, bool cycle, MySQL enum labels, JSON
tree path ops, hex literal / head; Thai-safe `clip_chars` / `clip` / `with_commas` now live in `crates/dbreak-core/src/text.rs`) + `crates/dbreak/src/app/views/cell_editors.rs` (PG enum catalog query, enum labels
per result column, JSON Tree tab widget, bytea upload / download, `drop_unpinned` for pinned results; demos `editors` /
`json-tree` / `pinned`) + the grid's `special_editor` (calendar / bool / enum popups) + `crates/dbreak-core/src/chartspec.rs` (pure: chart
spec, series builder, the Assistant's fenced `{"chart": …}` parser) + `crates/dbreak/src/app/views/chart.rs` (chart view with
**`egui_plot` 0.39**, PNG export via `request_screenshot` cropped to the plot, Ask about this result, Apply chart;
demos `chart` / `ask-result`, offline FakeProvider only) + ERD `erd_open_sample`. Demo data: `demo/seed-w4b.sql`
(schema `cafe`: enum `dish_kind`, `cafe.specials` with Thai titles, boolean, timestamptz, date, jsonb, bytea), loaded
by `demo/up.sh`. `serde_json` has `preserve_order` (JSON edits keep key order). All W4b demos are read-only.
X1 (daily use 2): `crates/dbreak-ui/src/ui/dialog.rs` (one modal standard: scrim, primary right, Esc cancels, Enter / ⌘Enter
confirms, no fade-in) · `crates/dbreak-core/src/suggest.rs` (pure suggestion engine: clause at the caret, scope with CTEs / derived
tables, FK join conditions, operators, typed values, SET / INSERT / VALUES hints, fuzzy ranking; `suggest_where` wraps a
WHERE fragment) · `crates/dbreak-core/src/complete.rs` (editor glue: `apply`, `${1:x}` / `$0` placeholders, `shift_stops`) ·
`crates/dbreak-ui/src/ui/suggest_popup.rs` (the one popup for console, WHERE bar and filter-row cells; `keys` before the text widget,
`show` after). Common values come from a quiet side query (`App::want_values`, `Aux::TopValues`, skipped while busy or in a
transaction) into `value_cache`. Demos `suggest-join` (FK condition after ON → `x1-suggest-join.png`) and `suggest-where`
(shop.orders, `status = ` in the WHERE bar → `x1-suggest-where.png`), both read-only.
Filter row (⌥⌘F, `Cmd::ToggleFilterRow`): one cell per column under the header (beside the names when transposed);
`view::parse_cell` turns the mini-language (`abc` `=5` `>10` `1..9` `a,b,c` `null` `!null` `!x` `~re`) into chips owned per
column (`ResultTab.row_chips`); `table::apply_row_filters` runs 350 ms after the last key (server-side for explorer tables,
page-only for console results). The funnel opens `table::ValuePick` (distinct values + counts via `Aux::ValuePick`, or
`page_value_counts`). `Dialect::regex_match` (PG `~`, MySQL `regexp`, SQLite none). Demos `filter-row` (shop.products,
three cells → `x1-filter-row.png`) and `filter-values` (shop.orders status picker → `x1-filter-values.png`), both read-only.
Grid extras: `view::SelStats` (COUNT + SUM / AVG / MIN / MAX / MEDIAN of number columns, cached in `ResultTab.sel_stats`,
drawn in the status bar, click copies) · ⌘V = `paste_cells` (Paste event), ⌘⇧V = `paste_rows` (`ViewportCommand::RequestPaste`
then the next Paste; header line maps by name) — both parse with `view::parse_clip` and only stage edits · `ColPrefs.pinned`
(pinned columns lead `visible_cols` and form the fixed left part). Demos `aggregate` (→ `x1-aggregate.png`, read-only) and
`paste-rows` (→ `x1-paste.png`, staged rows, never submitted).
X3 (ERD relations): design FKs carry `cardinality` / `parent_required` (mirrors of the columns, re-derived by
`Design::sync_fks` after every edit, undo and load) and `child_required` (doc only); diagram relations map to them by
`Relation.fk_id`, never by name. Relation edits live in `crates/dbreak-erd/src/erd/design.rs` (`set_cardinality`,
`set_parent_required`, `add_relation`, `add_junction`, `make_many_to_many`, `flip_fk`, `retarget_fk`,
`apply_inline_ref` for `customer_id > customers.id`, `lint` → Problems tab); `Model::junctions` /
`collapse_junctions` (hidden flags, indices stay valid) / `path` / `join_sql` in `model.rs`; chips + end handles in
`canvas.rs`; the popover is `ui::dialog::popover` (non-modal, `fade_in(false)`) filled by `relation_form` in
`app/design.rs`. Demos `design-relation` (shop seeded, orders → customers popover → `x3-relation.png`), `design-nm`
(wishlists junction collapsed to N:M → `x3-nm.png`), `erd-path` (customers + products, path + JOIN → `x3-path.png`),
`erd-present` (present mode at orders → `x3-present.png`); all read-only, nothing saved. The live design tests now
also apply a 1:1 relation and a junction table.
X4 (ERD as code): `crates/dbreak-erd/src/erd/dbml/` (pure + tested: `lexer.rs` logos tokens with spans, `parser.rs` recursive
descent + recovery, `ast.rs`, `map.rs` DBML ⇄ design with stable ids + `SourceMap`, `print.rs` canonical `print` +
span-patching `patch`, `complete.rs` suggestions, `mermaid.rs`; grammar from the public DBML docs only — never copy
code from the dbml JS packages, DrawDB / ChartDB (AGPL) or pgModeler (GPL); fixtures in `dbml/fixtures/`) ·
`crates/dbreak-erd/src/erd/extras.rs` (pure: groups / notes / enum nodes / links as world rects; drawn by `canvas.rs` and
`svg::diagram_with`) · `.design.json` v2 (enums, groups, notes, `color`, `checks`, `nm`; v1 migrates on load) ·
`crates/dbreak/src/app/views/design_code.rs` (`CodePane` in `DesignState.code`: debounce 150 ms → `reparse`, `follow` patches
the text after any other change, errors keep the last good design + "stale" banner, cursor sync, Problems rows via
`toolwin::dbml_problems`) · `Cmd::ErdCodePane` (⌥⌘E) · `<ws>/erd/<name>.dbml` saved next to the JSON and wins on open ·
settings.json `code_pane_w`. Demos `design-code` (shop seeded, code pane, caret in `orders`, one broken line →
`x4-code.png`) and `design-groups` (two groups, a note, an enum, header colours → `x4-groups.png`); read-only, nothing
saved. Format + mapping table: `docs/DBML.md`.
X5 (SQL / migration import): `crates/dbreak-erd/src/erd/sqlimport/` (pure + tested, never touches a database: `mod.rs`
`apply_sql` / `design_from_sql` with `sqlparser` 0.64 per statement + line-numbered `Report`, `apply.rs` AST → design,
`layouts.rs` tool detection + ordering, `timeline.rs` snapshots / changes / down checks) · `crates/dbreak/src/app/views/migrations.rs`
(`Import migrations…` window, `TimelineView` in `ErdView.timeline`, timeline bar, read-only snapshots via
`DesignState.read_only`, canvas `Marks`) · `Cmd::ErdTimelinePrev` / `Next` / `Play`. Fixture folder
`demo/migrations/golang-migrate/`. `erd/sqlimport/export.rs` (pure: up / down of a design against HEAD, next version +
file layout per tool) + `Export migration…` / snapshots (`<ws>/erd/<design>.snapshots/`, Compare with snapshot = W3b tab).
Demos `migrations` (→ `x5-migrations.png`), `timeline` (step 4 → `x5-timeline.png`) and `export-migration` (window,
nothing written → `x5-export.png`); read-only, nothing saved. `DBREAK_MIGRATIONS=dir` points the three demos at another folder.
X2 (themes + shell): themes are data — `crates/dbreak-ui/src/theme/` (pure: `mod.rs` TOML parse / write with `base`
layering, `checks()` WCAG pairs, user folder scan + load; `vscode.rs` VS Code `.json` / `.tmTheme` import; `plist.rs`),
11 presets in `assets/themes/*.toml` (embedded; regenerate with `python3 assets/themes/gen_presets.py`, which nudges
third-party colours to AA and writes the changes into each header — keep those MIT credits; format + licences in
`docs/THEMES.md`). `crates/dbreak-ui/src/ui/tokens.rs` is now a thin view: `Palette { ui, syntax, grid, term }` derefs to the
UI colours (`p.bg`, `p.syntax.keyword`, `p.grid.null`, `p.term.ansi`), the active palette sits in a global (`active()`),
palettes are interned (leaked once per distinct palette) so `&'static Palette` still works; `Appearance` (density, font
sizes, focus ring) likewise. `crates/dbreak/src/app/views/appearance.rs`: active theme, Follow OS pair, hot reload (mtime poll ≤ 1/s
in `themes_tick`), `save_user_theme`, import; `crates/dbreak/src/app/views/settings_page.rs`: Settings tab (`Tab::Settings`, ⌘, =
`Cmd::Settings`) + theme editor; `crates/dbreak/src/app/views/welcome.rs`: Welcome tab (`Tab::Welcome`, first run without sources) +
cheat sheet (`Cmd::CheatSheet`, ⌘?). settings.json gains `theme` (an id), `follow_os`, `theme_dark`, `theme_light`,
`appearance`, `top_bar` (`slim` default: `shell::run_controls` drawn in the console toolbar; `classic` = top bar). Never
hard-code a colour: add a role to the theme tables (and every preset via the generator). Demos `settings`,
`theme-editor` (nothing saved), `welcome` (ignores PG*), `cheat-sheet` → `x2-*.png`; `v1-shell-light`, `x2-catppuccin`,
`x2-dracula` = `DBREAK_AUTORUN=1` + `DBREAK_THEME=dbreak-light|catppuccin-mocha|dracula`. Demo / screenshot runs never read
or write `~/.config/dbreak/themes`.
X6 (editor + data 2): `crates/dbreak-core/src/parsecheck.rs` (pure: `sqlparser` per console dialect on every finished statement,
`:name` params masked, the statement under the caret skipped until it ends with `;`; non-core statements = "unsupported
by parser" notes) + `crates/dbreak/src/app/parse_check.rs` (debounced 400 ms background pass via `logging::spawn`,
squiggles / gutter dots / message after the line, Problems rows; advisory only — never consulted before Run) ·
`crates/dbreak-config/src/snippets.rs` (pure: built-ins, `~/.config/dbreak/snippets.toml` (written from `TEMPLATE` when missing,
only in persist mode) + the workspace `snippets.toml`, merged by prefix + scope `sql` / `dbml`; items in the X1 popup as
`Kind::Snippet`; format in `docs/SNIPPETS.md`) · postfix completions in `suggest.rs` (`.count` / `.ins` / `.desc` on
tables, `.in` / `.null` / `.notnull` / `.like` on columns) · `crates/dbreak-erd/src/erd/structure.rs` (pure: live table as a
W3a design, edits, pending DDL + CHECK add / drop) + `crates/dbreak/src/app/views/structure.rs` (Data | Structure switch on
explorer tables, Apply = guard + lint + `ConfirmWhat::ApplyStructure` + `Request::ApplyDdl`) · explorer groups routines /
sequences / triggers (`RoutineInfo.table`, Show DDL) · grid Copy as IN list / WHERE (`export::in_list`, `where_clause`) ·
`crates/dbreak-core/src/plangraph.rs` (pure: left-to-right plan layout sized by own cost / time, hot path, `diff` of two plans)
+ `crates/dbreak/src/app/views/plan_graph.rs` (Tree | Graph | Compare, camera = `erd::canvas::Canvas` via `set_view`, pinned
plan per console in `Console.pinned_plan`) · pager `Nav::More` (Fetch more appends the next page, `ResultTab.append_next`)
+ catalog row estimate · header menu Load distinct values (`distinct_cache`, 5 min) · `crates/dbreak-erd/src/datagen.rs`
(pure: `GenPlan` / `Gen`, `auto` from names / types / enums / CHECKs, seeded SplitMix64, FK picks as `(select … order by
random() limit 1)`, conflict-skipping insert forms, `script` in FK order, `ai_prompt` / `from_reply` / `apply_choices`)
+ `crates/dbreak/src/app/views/datagen_win.rs` (Generate data window: explorer table menu + ERD Design menu, preview from 3 rows
per table, Open in console / Save .sql / Apply = guard + lint + `ConfirmWhat::ApplyGenerated` + one `ApplyDdl`
transaction; the Assistant's `{"generators": …}` reply only gets an "Apply generators" button). Demos `structure`
(→ `x6-structure.png`, nothing applied), `explain-graph` / `explain-compare` (EXPLAIN ANALYZE of SELECTs →
`x6-explain.png`, `x6-explain-compare.png`), `generator` (window only → `x6-generator.png`), `fetch-more` (→
`x6-fetch-more.png`); all read-only. `demo/seed-x6.sql` (a CHECK + trigger on `shop.orders`) is loaded by `up.sh`.
X6b (owner's hand test, 6 Dec): `Data | Structure` is `structure::view_toggle` at the left of the table toolbar row
(`structure_target` decides which tabs get it; the Structure side draws the same toggle in its own toolbar row,
`TOOLBAR_ROW_H`) · pager = fixed `PAGER_H` strip with borders, parts drop in `table::pager_fit` order, both sides
clipped; dock split handle 5 px (`dock_style`) · UI font: `ui::fonts::UiFace` (`plex-sans` default / `inter` /
`source-sans`) in settings.json `appearance.ui_face`, `DBREAK_UI_FONT` for one run; fonts reinstall only when the face
changes (`fonts::ensure`); Inter stays as the fallback for key symbols; never use a Phosphor icon on a codepoint a UI
face maps (`DOT_OUTLINE`; test `no_icon_in_use_collides_with_a_ui_face`); grid row = max(mono, body line box) + density
pad · activity bar icons only via `w::activity_icon` · theme picks always set `theme_dark` / `theme_light` by kind;
the toggle flips between them (`appearance::toggle_target` / `os_step`, Follow OS override not saved) · passwords:
`workspace::PasswordMode` (`password_mode` in workspace.toml: missing = `keychain`, new sources `ask`, `session`);
`secrets::lookup` decides per connect, `Secrets::get` asks the keychain at most once per id per session, `set` (keychain
write) only on Save with keychain; `App::known_password` never prompts, `connect_source` opens `PwPrompt` when it
returns None; the in-app MCP server uses memory only (`mcp.missing_pw` → restart on connect). **Nothing may read the
keychain at start.** `DBREAK_NO_KEYCHAIN=1` also applies to the app; `DBREAK_WINDOW=WxH` first window size. Demos
`source-new` (→ `x6b-source-password.png`), `password-prompt` (→ `x6b-password-prompt.png`), `table:menu` with
`DBREAK_UI_FONT=inter|plex-sans|source-sans` (→ `x6b-font-inter|plex|source.png`); nothing saved.
**Windows (0.2.1):** a release `dbreak.exe` is a window app (`windows_subsystem`), without stdout / stderr unless piped: text for
the user outside a window goes through `cli_out::CliOut` (message box then), every helper program through `process::no_window`.
Installer = `packaging/windows/dbreak.iss` (Inno Setup, per user; never change `AppId`), checked on the runner by
`packaging/windows/smoke.ps1`; icon `packaging/windows/dbreak.ico` via `winresource` in `build.rs`; static CRT in `.cargo/config.toml`.
A dry run of all of it: `gh workflow run release.yml --ref <branch>`.
**X8 secrets (`docs/SECRETS.md`):** 4th mode `password_mode = { command = { cmd } }` (`PwKind` for the UI;
`PasswordMode` is Clone, not Copy) → `dbreak_config::secrets::command::run` inside the driver worker's Connect
(`ConnectionInfo::resolve_password`), placeholders as `DBREAK_*` env vars, minimal env, 30 s. `Secrets` backends
Memory / Keychain / File (`secrets/file.rs`, `secrets.enc` v1: Argon2id + XChaCha20-Poly1305, header = AAD);
`choose_backend` + `SecurityPrefs` (`security.toml`); File writes before unlock are `Stored::Pending` → master prompt.
The MCP server stays keychain/memory only. `connimport/` = pure DataGrip / DBeaver / TablePlus parsers with fixtures in
`crates/dbreak-config/tests/fixtures/` (decoy `credentials-config.json` must never be opened); imported sources are
`ask`. **Never write a password or key to a file in plain text; tests grep the written files.** Demos `source-command`,
`import-preview` (DBeaver fixture only), `settings-security` (file under `target/`, never written) → `x8-*.png`;
`x8-limit-label` = `fetch-more`. Bench switches `DBREAK_EXIT_AFTER_FIRST_FRAME`, `DBREAK_BENCH_TABLE|PAGE|FETCH|FRAMES`
(`BENCHMARKS.md`). `cargo xtask dist [--bin path]` → `.app` / `.zip` / `.dmg` + sha256; `packaging/homebrew/dbreak.rb`
is a template — never publish, tag or push a tap.
**X9 data safety (`docs/SAFETY.md`):** never add a `LIMIT` or otherwise change a console statement — the row
limit is `RunMode::Stream` (driver `fetch_more` / `close_cursor`, `Request::CloseCursor`, `Response::CursorClosed`);
any new place that builds SQL goes into the SAFETY.md audit table and shows what it sent. `sql::Class` (effect read /
lock / DML / DDL + destructive) via `Dialect::class_of`; `AccessMode` (`access` in workspace.toml) `allows` /
`confirms`. Grid Submit → `CommitPreview` (`views/commit_preview.rs`, `build_dml_tagged` + `Origin`,
`apply_submitted` for partial submits). Exports write `driver::partial_path` then rename. Live tests
`crates/dbreak-driver/tests/live_stream.rs` (PG / MySQL `#[ignore]`). Demos `commit-preview`, `access-modes`,
`export-ask`, `more-available` → `x9-*.png`; nothing is written.
**X9 (3) engines (`docs/ENGINES.md`, `docs/SSH.md`):** SSH tunnel `ssh.mode` = `builtin` (missing = builtin, saved
sources) | `system` (`crates/dbreak-driver/src/ssh_system.rs`: `ssh -N -L … BatchMode=yes`, child in a registry, killed
on drop / `shutdown()` from `main.rs`; `DBREAK_SSH_PROGRAM` = another binary — tests use a wrapper with its own `-F`,
never the owner's keys or agent). DuckDB = feature `duckdb` (bundled, **opt-in** since 7 Dec: `cargo build -p dbreak --features duckdb` /
`cargo xtask dist --duckdb`, not in the default build; `libduckdb-sys` dev profile
`opt-level = 1`, no debug info): `driver/duckdb.rs` (registry of instances per source, cloned sessions, extensions
never auto-installed, read-only refused driver-side), `dialect/duckdb.rs`, `datafile.rs` (pure: data file → view SQL),
`app/views/datafiles.rs` (Open data file: palette / explorer button / drop; unsaved `datafile-N` source with
`data_files`). Conformance spec `crates/dbreak-driver/tests/conformance.rs` (`EngineSpec` per engine, `Support::No(reason)`
never silent); `cargo xtask live [--engine …] [--no-start]`. Test connection = `driver::test_connection_stages`.
Demos `source-ssh` (→ `x9-source-ssh.png`, nothing connects) and `duckdb-file` (`demo/data/cafe-sales.csv` +
`cafe-menu.parquet` → `x9-duckdb-file.png`, files only read).
**X12 (A) inline validation:** `crates/dbreak/src/app/views/sources/validate.rs` (pure apart from an injected `exists`:
`validate` → `Vec<FieldError { field: Field, msg }>` in form order, `Touch` = shown after leaving an edited field or
after Save / Test (`SourceEditor::check_all` also focuses the first failing field), `shown`); every editor text field goes
through `editor::field` + `errors_under`; `built()` returns the first error; `database` is never required.
Demo `source-errors` (→ `x12-source-errors.png`, nothing saved; X12 C adds a URL error + the duplicate-name warning and
waits a few frames for the rows to settle). Editor rows: `editor::label` (top of the row, height from
the last frame) + `editor::cell` for content that can grow (errors, hints) — never a bare `ui.vertical` after a label.
**X12 (B) server sources:** `DataSource::server_level` (networked + empty `database`), `DataSource::child` / `child_id` /
`split_child_id` (`<parent>/<db>`); driver `Driver::list_databases` / `current_database`, `Request::ListDatabases` →
`Response::Databases(Result<…>)`, `DatabaseInfo`; PG `postgres::login_databases` + `try_next_database` (3D000 / 42501 only);
`ConnTest.server` + `server_note`. App: `SourceState.parent` / `databases`, `is_server`, `secret_id` (children use the parent's
password: keychain, prompt, MCP, Assistant), `tree_name`; `open_database`, `remove_children`, `sync_children`, `keeps_binding`
(console bindings to a child are saved; `App::new` makes the child again); explorer `server_body` / `database_stub`
(`NodeKey::Database`, one key before and after opening), `menus::database_menu`. A child is never saved, has no access mode of
its own (`set_source_access` goes to the parent) and is removed when the parent's connection changes or it is deleted.
Live tests `pg_live_server_source_lists_databases`, `mysql_live_server_source_lists_databases`. Demo `server-source`
(the PG* source with the database cleared, `breakfast` opened, console bound to it → `x12-server-source.png`, read-only).
**X12 (C):** MCP `DbBackend::resolve` (`<server> / <db>` or `<server id>/<db>` → `DataSource::child`, server's password),
`Db::source_info` (privacy gate + `propose_change`) / `Db::databases`; `list_sources` adds `id` / `server` / `parent` /
`databases` | `databases_error` (`docs/MCP.md` → "Server sources"; live `*_live_mcp_server_source_*`). `gone_databases` +
`close_gone_databases` (a database the server stops listing is closed, consoles to the server). Editor: `browse.rs`
(Browse… = `driver::list_server_databases` on a thread, `validate::connect_errors` first, popup `Area` under the field),
`FieldError.severity` (`Severity::Warning` = duplicate name, `yolk`, never blocks; `errors()` = blocking only,
`problems()` = all), `SourceEditor.url_error`, `taken_names`; the form is in a `ScrollArea`. Demo `source-browse`
(→ `x12-source-browse.png`, needs the demo PG, read-only).
**X13 explorer selection:** `crates/dbreak/src/app/views/sources/tree.rs` (pure: `NodeKey` = stable node key, also the
`layout.json` form; `ExplorerTree` = open map + `collapse_all` (`defaults_off`) + `sel` + `rows` (the visible rows drawn
last frame, built while drawing) + scroll requests + `locate` / `followed` + `held` sources (restored open or disconnected
by hand: a Connect row, no auto-connect); `step` for arrow keys, `refresh_of`, `SavedTree` with lenient keys). Explorer
`mod.rs`: every row goes through `tree_row` (`Sense::click`, chevron = the only toggle, selection fill `row_selected` /
`selection_inactive`), the tree is one focusable widget `tree_id()` (focus lock filter for arrows / Esc), keys in
`tree_keys` (Explorer area of the keymap, `docs/KEYMAP.md`), `refresh_node`, `active_table`, `locate_table` / `locate_active`.
`shell.rs` `layout_json` / `parse_explorer` / `load_explorer` (`explorer` key beside the dock state).
Side panel width: follows the widest tree row (`tree_row_w` reports a row's full width, `tree::fit_width` /
`next_fit`: 180–270 px in 10 px steps, grows at once, shrinks only when the rows change) until the user drags the
edge (`ExplorerTree.user_w`, saved as `explorer.width`; a double-click on the edge clears it); `shell.rs` writes
egui's `PanelState` each frame and reads the panel's `__resize` response. Demo `explorer-selection`
(public.menu opened + located, Follow on, tree focused → `x13-explorer-selection.png`, read-only).
**X18 explorer folders / order:** `app/views/sources/order.rs` (pure: `Order` = saved root sources' `Slot`s + folders;
`move_source` / `move_folder` / `step` / `new_folder` / `rename_folder` / `delete_folder` (sources back to the root, never
deleted), `target_at` = drop target + `Mark` under the pointer, `reorder` keeps unmovable sources' indices) +
`sources/folders.rs` (`movable` = saved && no parent; `root_nodes` draws folders first, then root sources; `folder_node`,
`drop_zone` (egui DnD payload `order::Dragged`, line / box in `accent_text`, ghost label), `FolderDlg` in
`dialogs.folder_dlg`, `move_to_folder_menu` in the source menu). `tree_row_w` takes a `drag` payload; reordering acts
(`ExplorerAct::reorders`) run after the others (indices move). `NodeKey::SourceFolder(name)` in layout.json.
workspace.toml: `WorkspaceFile.folders` + `DataSource.folder` (both optional; order = `[[source]]` order; a folder only a
source names is added on load). Cmds `explorer.move_up` / `move_down` (alt+shift+↑/↓, Explorer area). DataGrip folders
are not imported (GFI-11). Demo `explorer-folders` (→ `x18-explorer-folders[-light].png`, sources in memory, a drag
injected and held, read-only).
**X18 Choose what to show:** `DataSource.schemas` / `tables` (`schema.table`) / `show_all` + server sources'
`db_shown: BTreeMap<db, Shown>` (`child()` turns its entry into the child's fields); `shows_schema` / `shows_table`
(show_all wins), `Shown::from_ticks` (every tick = `None`), `shown` / `set_shown`. `sources/pick_show.rs`: pure `Ticks`,
`pairs`, `matches`, `hidden_tables` / `tree_hint` + `ShowPicker` (`dialogs.show_picker`, scopes = the source, or each
opened database of a server source; databases saved through `save_db_filter`); `ExplorerAct::PickShown` from the source
menu and the row's "(N hidden)" hint (`show_hint_id`); `set_show_all` applies the toggle at once. `source_body` filters by
`shows_table` before the text filter; `server_body` shows hidden databases while `show_all`. MCP ignores all of it (view
preference, `docs/MCP.md`). Demo `explorer-pick` (→ `x18-explorer-pick[-light].png`, choice in memory, read-only).
**X17 (P4) session grants:** `dbreak-config` `mcp_grants.rs` (`<ws>/mcp-grants.toml`, 0600 via `mcp_clients::write_private`;
`until` = Unix seconds, `live` caps at `MAX_SECS` (8 h) and refuses `granted` in the future; a child id inherits its
server's grant) · `DbBackend::with_grants(dir)` (reads the file on each call; a broken file = no grant) fills
`SourceInfo.granted`; `agent_act()` = max(`base_act()`, grant) — past the access mode on purpose, Apply re-checks it;
`ScopedDb` caps the grant by the client's act too. Every backend that serves agents passes it (in-app HTTP, Assistant
`ro_db`, preview, `dbreak --mcp`). App `views/mcp_grants_ui.rs` (`grant_apply`, `mcp_prune_grants` every 5 s from
`tick_mcp`, audit tools `grant` / `grant_end`). Demo `mcp-grant` (→ `x17-mcp-grant.png`, grants + audit in a temp folder,
one proposal into a memory store). **X17 (P5):** `DataSource::ai_off()` (= `see = hidden`); `ai_off_for(si)` /
`ai_off_here()` gate every AI send (`ai_send_as`, ⌘I `inline_open` / `inline_ask`, `suggest_indexes`,
`ask_about_result`, the generator's ask); a new AI entry point must check it before building any prompt.
**Software update (`app/update.rs` + `views/update_ui.rs`):** only when asked (About → Check for updates…, macOS menu
DBreak → Check for Updates… (`app/mac_menu.rs`: objc2 target on winit's app menu; About DBreak opens our About window; `poll` per frame),
palette `Action::CheckUpdates`, `dbreak --update` = `update::run_cli`); never at start, never in demo / screenshot runs
(demo `update` fills an offer → `x16-update.png`). Feed = GitHub `releases/latest` (on 403 / 429 = the API's hourly limit: `latest_tag` from the `RELEASES_PAGE` redirect → `offer_from_tag`, size 0 = unknown) or `DBREAK_UPDATE_FEED` (`file://`
allowed for tests); macOS asset must match `SHA256SUMS`, `hdiutil attach` + `ditto` next to the bundle + `swap`
(two renames, old kept on failure), `relaunch_after_exit`. Local end-to-end: `cargo xtask install --to /tmp/x`, then
`cargo xtask update-feed --version 0.1.1-local` (`DBREAK_VERSION` → `build.rs` + dist names), then run that app with
`DBREAK_UPDATE_FEED=file://…/target/update-feed/release.json … --update`. **Explorer tables** open through `table_host_for_source` (a source's console, else a hidden `Console.table_host`: no dock tab, no file, `prune_table_hosts` closes it with its last table); `console_for_source` = the same + `reveal_console` (callers that want the console shown). **Dialog focus:** `dialog::modal` drops the focus of the widget behind it on the first frame unless the body
calls `dialog::autofocus(ui, &first_field)` (do that in every dialog with a text field); the × is not focusable.
Popups with a filter field focus it once (`DbPicker.focus_search`). **X14 pickers:** theme role `placeholder` (optional key, `theme::derive_placeholder` when missing, same rule in
`gen_presets.py`); **every `hint_text` takes `w::hint("…")`** (italic + placeholder colour; test
`every_hint_uses_the_placeholder_role`). Finite choices are pure data in `crates/dbreak-erd/src/erd/pickers.rs`
(`type_menu` / `type_index` per engine, `fk_actions`, `index_methods`); widgets `w::combo_text` (editable combo: pick or
type; `ComboText.popup` opens it from code) and `w::ordered_pick` (numbered chips, pick order). Structure tab: type combo,
`NewFk` → `Structure::add_fk_spec` (`FkSpec`; a target of another schema joins `base` + `doc` unchanged), `NewIndex` →
`add_index_cols` (`DIndex.method`, optional in `.design.json`, `using` in `ddl_gen::index_sql_using`). Demo
`structure-pickers` (→ `x14-structure-pickers.png`, nothing added or applied).
**X15 connections (`docs/CONNECTIONS.md`):** `driver::connection_lost` (one classifier, tests per engine) +
the worker's `Watched` driver wrapper: reconnect with the saved info, retry once only via `retry_copy` (plain reads
by `sql::retry_safe` — no tx control / `SET` / `NOTIFY` / functions outside `RETRY_SAFE_FUNCTIONS` —, listings,
exports; never a write that broke mid-flight), in a transaction `LOST_IN_TX` (under a commit
`LOST_COMMIT_UNKNOWN`) + Disconnected; `Session.session_state` (`sql::session_state`: SET / USE / temp tables …)
= never idle-closed and `Response::Reconnected { state_lost }` → red Output + toast `STATE_LOST`; MySQL
`set autocommit = 0` = in a transaction (`Session.autocommit_off`); `Response::Reconnected` / `IdleClosed`; `DbHandle::info()` → `HandleInfo` (link Open / Idle / Closed, last use,
last SQL). settings.json `connections.idle_close_min` (default 30, 0 = never); in-memory databases are never
idle-closed; the worker never waits longer than `TIMER_POLL` (2 s), so a changed limit applies without a request.
Frame tests: `DBreakApp::new_in(ctx, name, true, false, Some(temp_dir))` opens a temp workspace folder (nothing
else on disk is touched; `persist` off) and `app::IDLE_CLOSE_TEST` (thread-local, tests only) replaces the
minutes setting in `apply_session_timers`. Assistant / MCP pools: `Db::close_idle` every 30 s (`mcp::sweep_idle_sessions` from the frame,
`server::spawn_idle_sweeper` headless), `open_sessions` (never blocks: the last list while a call holds the pool) /
`close_session` (`try_lock` → `SessionClose::Busy`, said in `ConnPopup.note` + Output) for the popup. Status bar
"N connections" + popup `app/views/connections.rs`. The fake PostgreSQL server for worker tests is
`driver/fakepg.rs` (feature `fake-pg`, enabled only by the app's dev-dependency for its reconnect tests). Demo `connections` (→ `x15-connections.png`, read-only; consoles after the first get a 2 s
idle limit in that demo only).
**X15 tabs (`app/views/tabs.rs`):** `TabsUi` (pins / colours per `Tab`, queued `TabOp`s, last tab rects, the
Rename / Save as `NameDlg`). Menu clicks and commands only queue a `TabOp`; `sync_dock` → `apply_tab_ops` applies it,
then `sort_pinned` keeps pinned tabs first (stable, front tab kept). Pinned tabs are not closeable (egui_dock hides the
×). Bulk closes skip `tab_unsaved` tabs (open transaction, staged grid edits, unsaved theme edit) with a "N tabs kept"
toast; the connections popup's source Disconnect is off while `console_in_tx_of` names a console; the databases
filter asks (`hide_risks` → `ConfirmWhat::HideDatabases`) before closing a database with work in its consoles. `focused_pane` = the leaf holding the keyboard-focused widget, else egui_dock's focus, else `shell::editor_leaf`.
layout.json gains optional `tabs` (`SavedTab` rows) and `explorer.rail` (the explorer folded to the 36 px rail;
`explorer.collapsed` already means Collapse all). Keys read before any widget (Ctrl+Tab, Ctrl+`) go in
`DBreakApp::early_keys` at frame start, not in `keymap()`. Demos `tabs`, `tab-menu` (a real right-click injected
through `raw_input_hook` from `demo_input`), `explorer-rail` (→ `x15-tabs.png`, `x15-tab-menu.png`,
`x15-explorer-rail.png`, read-only).
**X15 databases / workspace / fonts:** C1 `DataSource.databases` (`Option<Vec<String>>`, server sources only,
`None` = all, never on a child: `child()` clears it; `shows_database` / `set_shown_databases`, every listed one
ticked = `None`) + `app/views/sources/pick_dbs.rs` (`DbPicker` in `dialogs.db_picker`, the count badge / "(N
hidden)" hint push `ExplorerAct::PickDatabases`; Save = `apply_db_filter`: filter, `close_databases` of the hidden
open ones, their tree nodes closed; R8: the source row is right-to-left, `source_row_badges` first, the hint
`(N hidden)` → `N hidden` → nothing by measured room, the name `truncate`d; R7: `w::panel_header_count` lays the actions
out first and truncates the title + count). MCP `SourceInfo.shown`; `list_sources` drops hidden databases and adds
`hidden`. Demo `databases` (→ `x15-databases.png`, the env source as a server source, filter in memory).
C2 `app/views/workspaces.rs` (top bar chip → `workspace_menu` → `WsAct`; `RenameWs` window renames this window's
workspace only; `window_title`, also used by `main.rs`) + `dbreak-config` `create_workspace` / `rename_workspace` /
`new_name_problem` / `touch_recent` / `load_recent` / `by_recent` (`<config root>/recent-workspaces.json`, global:
settings.json is per workspace; written via `write_replace`, temp file + rename). `WorkspaceLock` (`DBreakApp.ws_lock`):
this pid in `<ws>/.lock` (one pid per line, dead pids are stale via `pid_alive` = `kill -0` / `tasklist`), dropped at
exit; `rename_workspace` refuses while `lock_holders` names another live process (toast + under the field) and claims
the target with `create_dir` first (an existing empty folder is a taken name). `DBreakApp.ws_root` = the config root only when persisting (demo / test runs list
just their own workspace; tests set it to a temp dir). Demo `workspaces` (→ `x15-workspaces.png`, workspaces under
`$TMPDIR/dbreak-demo-ws`, the menu opened by an injected click).
C3 `dbreak-ui` `ui/fonts.rs`: `UiFace` + Geist / Anuphan / Custom, new `MonoFace` (`Appearance.mono_face`), `FontFiles`
(app `Settings.font_files`, skipped when empty) / `read_font_file` (skrifa checks the file first: egui panics on a bad
font) / `set_files` / `ensure`; what is installed lives in ctx temp data (`Installed`), not a static. Thai fallback =
Plex Thai Looped unless the UI face is Anuphan. App side `load_font_files` (appearance.rs; logs "… font file …; using
<default>", `themes.font_errors` shown under the picker) + `settings_page.rs` pickers / `font_file_row` /
`set_font_file`. `face_pua()` reads the private-use codepoints of every bundled file (JetBrains Mono is subset without
its Powerline glyphs; see `assets/fonts/README.md`). Demo `settings-fonts` (→ `x15-settings-fonts.png`, list opened by
an injected click on `mono_combo_id()`).
Cleanup round (7 Dec): demo `find-in-result` (public.menu, filter `id < 40`, Find in page open → `c1-find-in-result.png`,
read-only; the shot for the centred single-line inputs).
**X10 agent CLI providers (`docs/ASSISTANT.md` → "Using your subscription via an agent CLI"):** `ProviderKind::AgentCli`
(`"agent-cli"`) + `AiSettings.cli` / `cli_programs` / `cli_gemini` (default off) / `cli_timeout_s`. Code: `dbreak-ai/src/ai/agent_cli/`
(`mod.rs` `CliKind` + `SPECS` (one `CliSpec` row per CLI: names, login check, MCP config shape, plan, parser; a new CLI = a row, never a new `match CliKind`; `mcp_servers` writes DBreak's MCP entry) + `AgentCli` provider (`tools()` = `Some(false)`: the CLI loops itself), `process.rs` minimal env / process
group / kill, `detect.rs` PATH + common dirs + override and login status, one file per CLI with `plan()` + stream `Parser`) ·
`dbreak-mcp` `HttpServer::start_agent` (per-run loopback server, random port + bearer, agent tools bound to one source, every call
tapped as a `ToolRecord`; dropped with the provider) · app `views/cli_provider.rs` (Settings → AI rows, status, Log in in Terminal
types the command without Enter, `ai_cli_tools`). **Never read `~/.claude*` / `~/.codex` / `~/.copilot` / `~/.gemini` or their
keychain entries, never set `ANTHROPIC_API_KEY` / `CLAUDE_CODE_OAUTH_TOKEN` / `OPENAI_API_KEY` / `GH_TOKEN` / `GEMINI_API_KEY`;
`claude auth status` output has an e-mail: read only `loggedIn` / `authMethod`.** Tests and demos never start a real CLI: fixtures in
`crates/dbreak-ai/tests/fixtures/` + a fake script. `AiSettings.cli_models` (`--model` per CLI, `CliSpec.model_hints`) / `cli_config_dirs` (`CliSpec.config_env`,
passed by `config_env_pair` to runs, `detect::check_program` and Log in in Terminal; DBreak never reads inside it). The
Assistant header's model chip opens `ai_model_menu` (`model_menu_id()`, demo `assistant-models` →
`x10-assistant-models.png`). Demos `assistant-cli` (fake `claude` in `$TMPDIR/dbreak-demo-cli/` replays the
fixture, no server → `x10-assistant-cli.png`) and `settings-ai-cli` (→ `x10-settings-ai-cli.png`).
**X11 responsive leaf toolbars:** every toolbar row inside a dock leaf goes through `dbreak_ui::ui::fit::row(ui, id, sig,
levels, row_h, Place::Edge|Follow, |ui, side, fit| …)` — the caller maps a level to what it drops (`ResultsBar::at`,
`ConsoleBar::at`, `ErdBar::at` (ERD + Design mode), `TimelineBar::at`, `FIND_LEVELS`, `structure::toggle_row`, the Assistant
header's `HEADER_LEVELS`, the explorer header's `ExplorerHeader::at`, pager `parts`), moved items go into the row's ⋯ menu, wrap is the last resort; never a horizontal
scroll and never a plain `ui.horizontal` that can widen the leaf. `sig` = a few values (counts as `fit::digits`, a text as its
length or an index), never the text itself; levels are a named constant, never a bare number. `fit::install`
raises `max_passes`. The Assistant toggle lives in the top bar beside the theme switch (activity bar has no Assistant).
Demos `narrow` (1100×700, `DBREAK_RESULTS=inline` → `x11-narrow-console.png`), `narrow-table` (900×650 →
`x11-narrow-900.png`) and `narrow-erd` (900×650, the shop ERD beside the Assistant at its last level → `x11-narrow-erd.png`); a screenshot window must be frontmost (eframe skips UI passes for occluded windows).
Screenshots for README/docs come from these demo modes, never hand-cropped.
`submit` writes to the demo DB: shoot it with
`DBREAK_EDITOR="select * from menu where id > 2490 order by id"` (its last row has no
orders) and run `demo/up.sh` afterwards. Demo/screenshot runs never touch the saved
workspace (`~/.config/dbreak/workspaces/<ws>/`).

Headless (VPS, no display): `sudo apt install xvfb mesa-utils libgl1-mesa-dri` then
`xvfb-run -a -s "-screen 0 2560x1640x24" env LIBGL_ALWAYS_SOFTWARE=1 ./target/release/dbreak`.
eframe needs a GL context; without Xvfb it exits at start.

**Review round (28 Dec 2026), rules that came out of it:** files are written only through `dbreak_config::files`
(`write_atomic` / `write_private`; `read` tells missing from unreadable, `keep_bad` keeps a broken file as `<name>.bad`);
`to_toml` / `to_json` return a `Result`, never write a default · workspace.toml is a three-way `wsp::merge`
(`ws_base`) · anything that would drop an open transaction or staged edits goes through `views/leave.rs` · what a result
tab sends again passes one gate (source, read only, access mode) · AI privacy is the *result's* source
(`tab_privacy`), never the console's of the moment · designs drop only what they read or applied (`known` / `own_all`),
an index keeps its own text (`index_def`), DDL from free text goes through `ddl_gen::only_single` · MCP sessions lock per
source · home folder = `dbreak_core::home::{dir, label}` (never `HOME` by hand), helper programs =
`dbreak_core::process::no_window` · HTTP clients start from `dbreak_ai::http_builder()` · CI runs
`cargo xtask live --no-start --strict` (a closed port or an engine without a test fails), the shipped build and the MSRV.

## Workspace (X0, 6 Dec 2026)
Virtual Cargo workspace (resolver 3; tag `pre-workspace` = the single-crate state): the nine crates listed under
Rules → Workspace layers (`crates/dbreak` = the app, binary `dbreak`; `cargo run` from the root) and `xtask`
(`cargo xtask check`, `cargo xtask shots` = demo-mode → screenshot table, `--run <mode>…` / `--run --all` shoots
one at a time; alias in `.cargo/config.toml`). Every dependency is declared once in the root
`[workspace.dependencies]`; members say `x.workspace = true`. Lints live in `[workspace.lints]` (no `unsafe`, no
`dbg!` / `todo!`, `print_stdout` — stdout is the MCP protocol, `unwrap_used`, `unused_qualifications`) +
`clippy.toml` (msrv 1.95, `std::thread::spawn` disallowed: use `logging::spawn(name, f)`). Silence a lint with
`#[expect(…, reason = "…")]`, never `#[allow]`. Logging is `tracing` to stderr (`DBREAK_LOG` / `RUST_LOG`); a
best-effort side effect whose error you would drop goes through `logging::LogErr` (`.log_warn("what")`), not
`let _ =`. Toolchain pinned in `rust-toolchain.toml`; licence MIT OR Apache-2.0; `deny.toml` for cargo-deny.
CI: `.github/workflows/ci.yml` (3 OS, the shipped build with DuckDB, the MSRV; `release.yml` runs it before a draft), `site.yml` (landing page); `release.yml` (X16): a `v*` tag builds every platform with `cargo xtask dist --duckdb` (+ `--universal` on macOS) and opens a **draft** release the owner publishes; `workflow_dispatch` = dry run (artifacts only). Never push a tag or publish a release yourself. Asset names are fixed (D15, a test compares them with `site/src/data.ts`). A new demo mode goes into
`xtask/src/main.rs` `SHOTS` as well as below. Paths below are relative to the repo root.

## Layout
`crates/dbreak/src/main.rs` (window, icon) · `crates/dbreak-ui/src/theme/` (X2 theme engine, pure) · `crates/dbreak-ui/src/ui/` (design system: `tokens.rs` palette view / spacing / appearance,
`fonts.rs`, `widgets.rs`, `toast.rs`, `palette.rs` command palette) · `crates/dbreak/src/app/mod.rs` (app state:
`DBreakApp` with S21 field groups `state/groups.rs` — `history` / `values` / `erd` / `term` / `dialogs`, the rest flat) · `crates/dbreak/src/app/shell.rs` (top/activity/status
bars, egui_dock layout (W1b: editor area + tool window, layout migration) + persistence, palette actions) · `crates/dbreak/src/app/views/grid.rs` (data grid incl. the W1b transposed grid, plan view,
stats) · `crates/dbreak/src/app/views/table.rs` (filter bar, find, pager, banner, cell viewer, record form) ·
`crates/dbreak/src/app/views/sources/` (data sources: `mod.rs` explorer roots, console binding, prod guard; the connection
editor window `editor.rs` with its sections `password.rs` / `ssh.rs` / `test.rs`, X12 inline errors `validate.rs`; X12 B server
sources: databases as run-time child sources; X13 `tree.rs` = pure explorer tree model: `NodeKey`, selection, keyboard steps, refresh targets, `SavedTree`) · `crates/dbreak/src/app/views/results/` (result tabs: `mod.rs` entry
`result_view` + glue, `bar.rs` toolbar / status chips / `ResultsBar::at`, `body.rs` per view mode + find + strips, `paging.rs`, `actions.rs` grid actions / export / row count) ·
`crates/dbreak/src/app/views/console.rs` (console tab: `console_view` = toolbar / editor keys / editor area / panels / completion pass) · `crates/dbreak/src/app/views/files.rs` (consoles as .sql files, Queries panel, snippets, workspace switch) ·
`crates/dbreak/src/app/views/erd.rs` (ERD dock tab: toolbar, side pane, positions in `<ws>/erd/<source>.json`, export, demos) ·
`crates/dbreak/src/app/views/design.rs` (W3a Design mode: editors, Pending DDL, Apply, `.design.json`) ·
`crates/dbreak/src/app/views/design_code.rs` (X4 DBML code pane) ·
`crates/dbreak/src/app/views/compare.rs` (W3b Compare window + tab) ·
`crates/dbreak/src/app/views/editor.rs` (W4a console editor commands, multi-caret, read-only tint) · `crates/dbreak/src/app/views/history.rs` (W4a history
panel + favorites + ⌘E) · `crates/dbreak/src/app/views/keymap_page.rs` (W4a Keymap window) · `crates/dbreak-ui/src/keymap.rs` (W4a shortcut registry) ·
`crates/dbreak-core/src/format.rs` (W4a SQL formatter, pure) · `crates/dbreak-core/src/editing.rs` (W4a editing commands, pure) ·
`crates/dbreak-core/src/datanav.rs` · `crates/dbreak-core/src/celledit.rs` · `crates/dbreak-core/src/chartspec.rs` (W4b, pure) · `crates/dbreak/src/app/views/navigate.rs` · `crates/dbreak/src/app/views/cell_editors.rs` (was `editors.rs`; not the console `editor.rs`) ·
`crates/dbreak/src/app/views/chart.rs` (W4b data navigation, cell editors / pinned results, charts + Ask about this result) ·
`crates/dbreak-erd/src/erd/` (V4, pure + tested: X14 `pickers.rs` type / FK action / index method lists, `model.rs` schema → tables + relations, `layout.rs` layered auto-layout,
`geom.rs` cards / edges / crow's feet, `graph.rs` force layout, `svg.rs`, `png.rs` via resvg; the egui painter is `crates/dbreak-ui/src/ui/canvas.rs`;
W3a `design.rs` document + diff, `ddl_gen.rs` DDL per dialect; W3b `compare.rs` schema compare + migration script) ·
`crates/dbreak-config/src/env.rs` (W1a: `DBREAK_*` / deprecated `DATAFASTZ_*` lookup, config dir move, Output notes, `expand_home`) ·
`crates/dbreak-config/src/settings.rs` (settings.json schema, defaults, load / save; `app/shell.rs` `Settings` flattens it + the UI-typed fields; `dbreak --mcp` reads the same) ·
`crates/dbreak-core/src/text.rs` (Thai-safe `clip` / `clip_with` / `clip_chars`, `one_line`, `with_commas`; never a private clip copy) ·
`crates/dbreak-core/src/import.rs` + `crates/dbreak/src/app/views/import_dialog.rs` (W2c Import from CSV) · `crates/dbreak-core/src/find.rs` + `crates/dbreak/src/app/views/find_panel.rs`
(W2c Find in files / Go to) · `crates/dbreak-core/src/lint.rs` (W1a dangerous-statement linter, pure) · `crates/dbreak/src/app/views/confirm.rs` (W1a confirmation dialog: submit /
staging / truncate-drop / commit / linter) · `crates/dbreak/src/app/views/export_dialog.rs` (W1a Export window + save picker) ·
`crates/dbreak/src/app/views/about.rs` · `crates/dbreak/src/app/views/toolwin.rs` (W1b tool window: Results strip, Problems) · `crates/dbreak/src/app/views/terminal.rs` (V6 env, pre-connect, external terminal scripts + popup) ·
`crates/dbreak/src/app/views/titlebar.rs` (W2b title bar: env / setting rule, viewport builder, drag + window buttons) ·
`crates/dbreak/src/app/menus.rs` (W2b explorer menus, rename / export-schema / filter-column / properties, demos) ·
`crates/dbreak/src/app/views/termview.rs` (W2a Terminal tab: terminal strip, cell grid painter, keys / selection / wheel, ANSI palette, demos) ·
`crates/dbreak-term/src/` (W2a engine, UI-free: `state.rs` vt100 hooks + `TermState` snapshot + selection text (pure, tested), `input.rs` key → bytes
(pure, tested), `pty.rs` `Terminal` = portable-pty shell + reader thread, write / resize / snapshot, kill on drop) · `crates/dbreak/src/app/views/assistant.rs` (V6 Assistant dock
tab, quick asks, settings, demos) · `crates/dbreak/src/app/mcp.rs` (in-app MCP HTTP toggle, Settings → MCP) · `crates/dbreak-ai/src/ai/` (V6: `mod.rs`
`AiProvider` trait + job thread, `claude.rs` Messages API SSE, `ollama.rs`, `fake.rs` canned demo replies,
`context.rs` schema summary under a token budget) · `crates/dbreak-mcp/src/mcp/` (V6: `tools.rs` pure tool layer + read-only check,
`backend.rs` read-only driver sessions, `server.rs` rmcp handler + stdio + HTTP) ·
`crates/dbreak-core/src/lex.rs` (S1: the one SQL lexer, `Flavor` per engine; **never write another SQL scanner** — `sql.rs`, `format.rs`, `lint.rs`, completion and highlighting all read tokens from it, and every `sql::*` function takes the source's `Dialect::flavor()`) ·
`crates/dbreak-core/src/view.rs` (sort comparator, filter chips → WHERE) · X6: `parsecheck.rs`, `snippets.rs`, `plangraph.rs`, `datagen.rs` (pure) + `app/parse_check.rs`, `app/views/structure.rs`, `app/views/plan_graph.rs`, `app/views/datagen_win.rs` · `crates/dbreak-driver/src/driver/` (V5: `mod.rs` = the `Driver` trait (`Dialect` is in
`crates/dbreak-core/src/dialect/`), request/response protocol, worker thread, `PageBuilder`, generic submit; `postgres.rs`
tokio-postgres; `sqlite.rs` rusqlite on spawn_blocking; `mysql.rs` mysql_async — each: dialect, connect,
introspection, run, export, cancel, read-only; new engine = a new `Kind` + one file here) · `crates/dbreak-config/src/workspace.rs` (DataSource, workspace.toml,
URL parser, paths, snippets, `env_sources()` / `PgEnv` for PG* / `DBREAK_SQLITE` / `DBREAK_MYSQL`) · `crates/dbreak-config/src/secrets.rs` (keychain + session memory) · `crates/dbreak-driver/src/tunnel.rs` (russh port forward) · `crates/dbreak-core/src/sql.rs` (split, select-to-run, identifiers, `:name`
parameters, read/write classifier) · `crates/dbreak-core/src/complete.rs` · `crates/dbreak-core/src/ddl.rs` · `crates/dbreak-core/src/export.rs` · `crates/dbreak-core/src/plan.rs` ·
`assets/fonts/` (IBM Plex Sans, Inter subset without PUA, Source Sans 3, IBM Plex Mono, IBM Plex Sans Thai Looped; OFL; `README.md` = sources) · `docs/` (logo, screenshots, plan, devlog) ·
`demo/` (seed, `seed-erd.sql` shop schema, `seed-w2c.sql` reports schema, `import-sample.csv`, up script; V5: `sqlite.sh` → `demo/shop.sqlite` (git-ignored)
from `seed-sqlite.sql`, `mysql.sh` → `bfz-datagrip-mysql` (mysql:8, 127.0.0.1:33069, breakfast/breakfast) +
`seed-mysql.sql`). MongoDB is out of scope.
