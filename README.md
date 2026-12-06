<img src="docs/logo.svg" alt="DBreak" width="96" align="right">

# DBreak

A database IDE written in Rust (eframe / egui), built as a learning project
for the breakfastz channel: we studied how DataGrip behaves (clean-room, by
observing the running product and reading its shipped bytecode for
*behaviour*, never copying code) and rebuilt the parts we like one release
at a time.

> DBreak is not affiliated with or endorsed by JetBrains. DataGrip is a
> trademark of JetBrains s.r.o. No JetBrains code, assets or text are included.

![DBreak: the shell with three tables beside the console, a result in the bottom pane and a linter finding](docs/screenshots/w1-layout.png)

## Features

- **Engines:** PostgreSQL, MySQL / MariaDB, SQLite (bundled), behind one
  `Driver` / `Dialect` layer; TLS and SSH tunnels.
- **Workspace:** many data sources; per source, the password is saved in
  the OS keychain, asked for on each connect, or kept for the session only
  (the keychain is never touched at start, only when a keychain source
  connects); prod guard
  and read-only sources, consoles saved as `.sql` files, snippets, several
  workspaces.
- **Console:** context-aware suggestions (scope with aliases / CTEs /
  subqueries, join conditions from foreign keys, real column values),
  snippets with `${1:x}` placeholders and postfix completions
  (`orders.count`, `status.in`; your own in `snippets.toml`,
  `docs/SNIPPETS.md`), parse errors underlined as you type (advice only,
  Run is never blocked), SQL formatter, multi-caret, editing commands,
  `:name` parameters, history with favorites, a keymap you can change.
- **Plans:** Explain / Explain analyze as a tree or a graph (boxes sized by
  cost or time, hot path in red, zoom and pan), pin a plan and compare the
  next run node by node (PostgreSQL, MySQL; SQLite as a tree).
- **Data grid:** staged edits submitted in one transaction, sort, a filter
  row with a small mini-language and a value picker, filter chips and a
  WHERE bar with the same suggestions, transpose and Record view, editors by
  column type, JSON tree, foreign-key navigation, pinned columns, selection
  aggregates, paste from a spreadsheet, column statistics, charts, export
  (CSV, JSON, Excel, SQL …) and import from CSV, Copy as `IN (…)` / WHERE,
  Fetch more (append the next page) with the catalog's row estimate,
  cached distinct values per column. **Data generator:** test rows for a
  table or a whole ERD design, generators picked from names, types, enums
  and CHECKs (or by the assistant), INSERT batches in foreign-key order,
  previewed before anything runs.
- **Schema:** explorer with right-click menus (routines, sequences and
  triggers per schema), a Data | Structure switch on tables (columns,
  indexes, foreign keys, checks, triggers; edits become pending DDL applied
  through the confirmation), DDL view, ER diagram and
  relationship graph, ERD Design mode with DDL per dialect (click a line's
  `1:N` label to change cardinality, required, on delete, columns, or make
  it many-to-many), find the join path between two tables, design lint,
  present mode, schema compare with a migration script. **ERD as code:**
  a DBML pane beside the Design canvas, live both ways (edits on the canvas
  patch only the lines they touch, comments stay), table groups, sticky
  notes, enum nodes and header colours on the canvas, `.dbml` import /
  export, Mermaid `erDiagram` export (`docs/DBML.md`). **Migrations:**
  drop a Flyway / golang-migrate / sqlx / dbmate / diesel / Liquibase /
  Prisma folder on the ERD and scrub its schema history on a timeline
  (applied in memory, never on a database; down migrations checked), write
  the next migration from the design, save and compare snapshots
  (`docs/MIGRATIONS.md`).
- **Themes:** 11 presets (DBreak Dark / Light, High Contrast, Catppuccin
  ×4, Dracula, Solarized ×2), your own TOML themes hot-reloaded without a
  restart, VS Code / TextMate theme import, a theme editor with live preview
  and WCAG contrast badges, Follow the OS, a top bar toggle between your
  dark and light picks, density, font sizes and the UI font (IBM Plex Sans,
  Inter or Source Sans 3) (`docs/THEMES.md`).
- **Shell:** Settings as a tab (⌘,), a slim top bar (Run / Explain in the
  console toolbar; `classic` keeps the old layout), keyboard focus rings, a
  Welcome tab on first run and a ⌘? shortcut cheat sheet.
- **Around it:** a built-in terminal, an assistant (Claude API or local
  Ollama) that never runs anything by itself, and a read-only MCP server.

![DBreak Light](docs/screenshots/v1-shell-light.png)

![The theme editor: a copy of DBreak Dark previewing live, with contrast badges](docs/screenshots/x2-theme-editor.png)

![Results with a chart view](docs/screenshots/w4-chart.png)

![An Explain analyze plan as a graph: the hot path in red, a full scan in yellow](docs/screenshots/x6-explain.png)

![Compare plans: the pinned plan beside the latest run, changes per node in %](docs/screenshots/x6-explain-compare.png)

![Generate data for shop.orders and its parents: generators per column and the script preview](docs/screenshots/x6-generator.png)

![The Structure tab of shop.orders with four pending changes](docs/screenshots/x6-structure.png)

![The filter row: contains, a range and a comparison, applied on the server](docs/screenshots/x1-filter-row.png)

![Join condition suggested from the foreign key right after ON](docs/screenshots/x1-suggest-join.png)

![ERD as code: the DBML pane beside the diagram, caret in orders, one error in Problems](docs/screenshots/x4-code.png)

![Table groups, a sticky note and an enum node linked to orders.status](docs/screenshots/x4-groups.png)

![Import migrations: a golang-migrate folder, one step whose down does not revert](docs/screenshots/x5-migrations.png)

![The schema timeline at step 4: orders and products changed, new columns tinted](docs/screenshots/x5-timeline.png)

![Click a relation's 1:N label: cardinality, required, rules and columns right on the line](docs/screenshots/x3-relation.png)

![ER diagram of the demo shop schema](docs/screenshots/v4-erd.png)

![The built-in terminal running psql](docs/screenshots/w2-terminal.png)

## Install

There are no binary releases yet. Build from source with a recent stable
Rust (see `rust-toolchain.toml`):

```sh
git clone https://github.com/dolphinep/dbreak
cd dbreak
cargo build --release      # binary: target/release/dbreak
```

`cargo xtask dist` builds a smaller, stripped binary into `target/dist/`.
Engines and the SSH tunnel are cargo features of `dbreak-driver` (all on by
default), and `cargo build -p dbreak --no-default-features` leaves out the
demo / screenshot mode.

Linux needs `libxkbcommon-dev libgl1-mesa-dev libssl-dev libdbus-1-dev`.
macOS is the daily driver; Linux builds in CI; Windows builds in CI but the
terminal and some paths are untested there.

## Run

```sh
cargo run --release
```

The first start opens the connection editor; add a data source there. The
usual libpq variables still work: setting `PGHOST` adds an unsaved `env` source
and connects it at start:

```sh
PGHOST=localhost PGPORT=5432 PGUSER=me PGPASSWORD=secret PGDATABASE=mydb cargo run --release
```

Developer switches: `DBREAK_AUTORUN=1` runs the console once after connecting,
`DBREAK_EDITOR="select …"` presets the console text,
`DBREAK_SCREENSHOT=path.png` saves a frame once results arrive and quits,
`DBREAK_THEME=<id>` (any preset or user theme id; `light` / `dark` still work) overrides the saved theme,
`DBREAK_DEMO=stage|submit|table:<name>|ddl:<name>|complete|history|plan|chain|palette` scripts grid
edits / an explorer-opened table / a DDL tab / the completion popup / a second console with the history panel and a parameter prompt / an explain-analyze plan / a failing chain with results in editor / the command palette (used for the screenshots in `docs/` and smoke tests).
V2 adds `sort|newrow|transpose|record|viewer|viewer-image|filter|export|fk` (the `v2-*.png` shots; `fk` tries a delete that a foreign key refuses, and is rolled back),
and `DBREAK_EXPORT_DIR=dir` changes the Downloads folder of the Export window's one-click button.
V3 adds `sources` (a dev and a prod copy of the env source), `readonly` (an UPDATE refused on prod), `readonly-allow` (the same, then writes allowed and the statement rerun) and `editor` (the connection editor after Test connection) — the `v3-*.png` shots.
V4 adds `erd` (the `shop` schema with `shop.orders` selected), `erd-light`, `erd-focus` (orders + 1 hop), `graph` and `erd-export` (writes `$DBREAK_ERD_OUT`, default `docs/screenshots/v4-erd.svg`, plus a PNG when `DBREAK_ERD_PNG=path` is set, then quits) — the `v4-*` shots; they need `demo/seed-erd.sql`, which `demo/up.sh` loads.
X6b adds `source-new` (the New data source window with the password choice) and `password-prompt` (the prompt over the env source); nothing is saved. `DBREAK_UI_FONT=inter|plex-sans|source-sans` overrides the UI font and `DBREAK_WINDOW=1180x820` the first window size for one run; `DBREAK_NO_KEYCHAIN=1` keeps passwords in memory in the app as well as in `--mcp`.
Demo and screenshot runs never read or write the saved workspace and never touch the keychain (passwords stay in memory);
`DBREAK_KEEP_STATE=1` makes them persist anyway (use it with a throwaway `HOME`).
`DBREAK_KNOWN_HOSTS=file` checks SSH host keys against another known_hosts file.
V5 adds `sqlite`, `mysql` and `engines`; V6 adds `assistant`, `ai-error`, `settings-ai` and `terminal` (the `v6-*.png` shots; the assistant answers from canned replies, no network, no key).
W1a adds `highlight`, `confirm` (nothing is run), `about`, and `export` now opens the Export window (the `w1-*.png` shots).
W1b adds `layout` (three tables beside the console, a result in the bottom pane, a linter finding), `transpose` is the whole-page grid and `record` the Record view, and `erd` draws the prod copy of a dev + prod pair; `DBREAK_RESULTS=inline|bottom` overrides the results placement.
W2a adds `terminal` (an in-app tab for a prod copy of the env source: `psql` connects from the environment, then `\dt`; it needs `psql` on PATH or Homebrew's `libpq`) and `terminal-colors` (the colour test) — the `w2-*.png` shots; both run `/bin/sh` with a plain prompt in a folder under the temp dir, never your shell's rc files. The V6 popup shot `v6-terminal.png` is kept as it was.
W2b adds `menus` (a table's right-click menu held open → `w2-menu-table.png`), `menus:source` (→ `w2-menu-source.png`), `menus:schema`, `menus:column` and `menus:rename` (Rename public.menu → menus stops at the confirmation dialog; nothing runs); `DBREAK_TITLEBAR=native|custom` picks the title bar for one run (`w2-titlebar.png` = `DBREAK_AUTORUN=1`, no demo).
W2c adds `import` (the Import window on `demo/import-sample.csv`, new table `public.import_sample`; nothing is imported → `w2-import.png`), `find` (usages of `menu.price` in the Find tab → `w2-find.png`), `goto` (palette with `price` → `w2-goto.png`) and `goto-col` (`shop.reviews.body` opened from Go to → `w2-goto-col.png`); `find` / `goto` want `demo/seed-w2c.sql` (loaded by `demo/up.sh`).
X2 adds `settings`, `theme-editor` (nothing saved), `welcome` (ignores `PG*`: a first run with no source) and `cheat-sheet`; `DBREAK_THEME=<id>` picks any theme id for one run (`v1-shell-light`, `x2-catppuccin`, `x2-dracula` are `DBREAK_AUTORUN=1` with `dbreak-light`, `catppuccin-mocha`, `dracula`).
X1 adds `suggest-join`, `suggest-where`, `filter-row`, `filter-values`, `aggregate` and `paste-rows` (the `x1-*.png` shots; `paste-rows` only stages rows, nothing is submitted).
The pre-rename `DATAFASTZ_*` names are still read when the `DBREAK_*` one is unset (deprecated; a line in Output says so).
`--workspace <name>` (or `-w`) opens a workspace other than `default`; `--mcp` runs the MCP server on stdio instead of the window.

The SSH tunnel has a live test that is ignored by default:
`DBREAK_TEST_SSH=user@host:port DBREAK_TEST_SSH_KEY=path PG…=… cargo test ssh_tunnel_live -- --ignored`.

Keys: Cmd+? (Cmd+Shift+/) every shortcut · Cmd+, settings · Cmd+Enter run (in a result: Submit) · Cmd+I assistant: write a query · Cmd+K palette · Cmd+B side panel · Cmd+T new console · Cmd+W close result · Cmd+Shift+H history · Cmd+Shift+E explain · Cmd+Shift+O output · Cmd+J collapse / expand the tool window · Ctrl+Space complete.
In an ERD: F fit (the selection, if any) · + / - zoom · Esc clear selection · ctrl+scroll / pinch zoom · shift-click add to selection · two tables selected = join path + Copy JOIN · Cmd+Alt+P present (← / → tables, Esc exits). Design mode: click a line or its `1:N` label to edit it · R new relation · Enter edit the selected line · 1 / 2 / 3 = 1:1 / 1:N / N:M and N = required while it is open · Shift+F flip · Tab / Shift+Tab walk the lines of a table.
In a result: Cmd+F find · Cmd+C copy as TSV · Cmd+V paste cells · Cmd+Shift+V paste as new rows · Cmd+Alt+F filter row · Cmd+A select all · Enter cell viewer · Cmd+N new row · Cmd+Delete delete rows · arrows / Shift+arrows move / extend.

## Status

A personal project, in active development, built in phases (R1–R5, V1–V6,
W1–W4 done; v4 = X0–X7 done). Expect rough edges; saved file formats
are migrated when they change. See `CHANGELOG.md` for what each phase added
and `docs/PLAN.md` for what is next.

## Documentation

- `CHANGELOG.md` — what changed, phase by phase.
- `ARCHITECTURE.md` — code map, data flow, invariants.
- `CONTRIBUTING.md` — toolchain, quality gate, demo databases, screenshots.
- `SECURITY.md` — reporting a vulnerability, threat notes.
- `docs/THEMES.md` — theme file format, tokens, VS Code import, preset licences.
- `docs/DBML.md` — ERD as code: supported DBML, mapping to SQL per dialect.
- `docs/MIGRATIONS.md` — migration folders, timeline, export, what is ignored.
- `docs/SNIPPETS.md` — snippet files, placeholders, built-ins, postfix completions.
- `docs/devlog.md` — the build diary behind the videos.

## Fonts

All under the SIL Open Font License 1.1, licence files next to the fonts:

- IBM Plex Sans Regular and SemiBold (`assets/fonts/OFL-IBM-Plex.txt`),
  the default UI font (Settings → Appearance → UI font), unmodified.
- Inter 4.1 Regular and SemiBold (`assets/fonts/OFL-Inter.txt`), UI font
  choice and the fallback for key symbols. Subset with fontTools to drop
  its private-use glyphs (U+E000–F8FF), which would otherwise shadow the
  icon font; no other change.
- Source Sans 3 Regular and Semibold (`assets/fonts/OFL-Source-Sans-3.txt`),
  UI font choice, unmodified.
- IBM Plex Mono Regular and IBM Plex Sans Thai Looped
  (`assets/fonts/OFL-IBM-Plex.txt`), code / data and the Thai fallback.

Sources and details: `assets/fonts/README.md`.

Icons: Phosphor (regular) via the `egui-phosphor` crate, MIT.

## License

Licensed under either of

- Apache License, Version 2.0 (`LICENSE-APACHE`)
- MIT license (`LICENSE-MIT`)

at your option. Unless you explicitly state otherwise, any contribution
intentionally submitted for inclusion in DBreak shall be dual licensed as
above, without any additional terms or conditions.
