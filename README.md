<img src="docs/logo.svg" alt="DBreak" width="96" align="right">

# DBreak

**An open-source database IDE with an MCP server you can trust with real databases.**
Agents read what you allow and only propose changes. You click Apply
([MCP](docs/MCP.md), [safety](docs/SAFETY.md)). No telemetry ([SECURITY.md](SECURITY.md)).

A database IDE written in Rust (eframe / egui), built as a learning project
for the breakfastz channel: an independent reimplementation of how DataGrip
behaves. In the first episode (R0) we decompiled DataGrip's database plugin
on our own machine to study *how it behaves* — that study is part of the
video. None of that decompiled code, its names or its text went into this
repository: every line here is new Rust, written from what we observed, from
using the product and from its public documentation. We rebuilt the parts we
like one release at a time.

> DBreak is not affiliated with or endorsed by JetBrains. DataGrip is a
> trademark of JetBrains s.r.o. No JetBrains code, assets or text are included.

![DBreak: the shell with three tables beside the console, a result in the bottom pane and a linter finding](docs/screenshots/w1-layout.png)

## Features

- **Engines:** PostgreSQL, MySQL / MariaDB, SQLite (bundled), DuckDB (optional build, `--features duckdb`),
  behind one `Driver` / `Dialect` layer, with one conformance spec for every engine
  (`docs/ENGINES.md`).
- **Connections:** TLS, and SSH tunnels through your system `ssh` (`~/.ssh/config`,
  ProxyJump, agent, hardware keys) or the built-in client (`docs/SSH.md`).
  Test connection reports each stage (tunnel → tcp → auth → read-only session) with timings.
  The connection editor marks a missing or wrong field in place (host, user, port, SSH
  settings, a database file that is not there) once you leave it or click Save / Test.
  Leave the database empty (PostgreSQL, MySQL) to browse every database on the server:
  each one opens as its own node with schemas and tables, settings taken from the server.
  Browse… beside the Database field lists the server's databases with the values in the
  form; `dbreak --mcp` lists and reaches them too. The count badge beside such a source picks
  which databases it shows (a searchable checklist, saved per source; hidden ones close and
  MCP leaves them out). A name another source has is a warning.
  A dropped connection comes back by itself (a read is run again, a write never is, an open
  transaction is reported as rolled back); unused sessions close after 30 minutes and reopen on
  the next statement; the status bar counts open connections and lists them with Disconnect
  buttons (`docs/CONNECTIONS.md`).
- **Open data file:** CSV, TSV, Parquet and JSON files become tables you can query
  (and join) in a console, through an in-memory DuckDB (needs a build with
  `--features duckdb`).
- **Workspace:** many data sources; per source, the password is saved in
  the OS keychain (or an encrypted master-password file), asked for on each
  connect, kept for the session only, or printed by a command (RDS IAM
  tokens, `op`, Vault); nothing is read at start; import connections from
  DataGrip, DBeaver and TablePlus (never their passwords,
  `docs/SECRETS.md`); prod guard
  and read-only sources, consoles saved as `.sql` files, snippets, several
  workspaces: a chip in the top bar shows this window's one and lists the
  others most recently used first (open in a new window or here, new,
  rename, show the folder); the window title names it.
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
  export, Mermaid `erDiagram` export (`docs/DBML.md`); the diagram itself
  exports as SVG, PNG or PlantUML (`Export → PlantUML…`, entities per
  schema with crow's-foot relations). **Migrations:**
  drop a Flyway / golang-migrate / sqlx / dbmate / diesel / Liquibase /
  Prisma folder on the ERD and scrub its schema history on a timeline
  (applied in memory, never on a database; down migrations checked), write
  the next migration from the design, save and compare snapshots
  (`docs/MIGRATIONS.md`).
- **Themes:** 11 presets (DBreak Dark / Light, High Contrast, Catppuccin
  ×4, Dracula, Solarized ×2), your own TOML themes hot-reloaded without a
  restart, VS Code / TextMate theme import, a theme editor with live preview
  and WCAG contrast badges, Follow the OS, a top bar toggle between your
  dark and light picks, density, font sizes, a UI font (IBM Plex Sans,
  Inter, Source Sans 3, Geist or Anuphan) and an editor font (IBM Plex Mono,
  JetBrains Mono, JetBrains Mono Medium or Geist Mono), or a .ttf / .otf
  of your own for either (`docs/THEMES.md`).
- **Shell:** Settings as a tab (⌘,), a slim top bar (Run / Explain in the
  console toolbar; `classic` keeps the old layout), keyboard focus rings, a
  Welcome tab on first run and a ⌘? shortcut cheat sheet. Right-click a tab
  to rename a console (its file too), pin it, give it a colour, close the
  others or the ones to its right, or move it to a split. ⌘S saves the
  console to its file now, ⌘⇧S saves it under a new name, F2 renames it,
  Ctrl+Tab / Ctrl+⇧Tab walk the tabs, Ctrl+` shows or hides the terminal
  and ⌘1 folds the explorer to a rail (all rebindable).
- **Assistant (`docs/ASSISTANT.md`):** Claude, local Ollama or any
  OpenAI-compatible server. It reads the database through read-only tools
  (tool cards, round and token limits, Stop) and never writes: changes it
  proposes wait in **Proposed changes** for your click. AI privacy per
  source (schema + samples / schema only / nothing), ⌘I inline edit with a
  diff, Suggest indexes from a plan (pre-checked against the schema), and
  table / column descriptions from DB comments or `semantics.toml`. It can
  also run on your own subscription through an official agent CLI (Claude
  Code, Codex CLI, GitHub Copilot CLI, Gemini CLI — the last off by
  default): DBreak starts the CLI you logged in to and serves it its tools
  over a per-run MCP server; it never reads, stores or passes on the
  CLI's login or any token.
- **MCP server (`docs/MCP.md`):** stdio (`dbreak --mcp`) or loopback HTTP,
  read-only tools plus `propose_change` / `get_proposal` into the same
  review window. Settings → MCP shows what the agent can see per source,
  with **Preview as agent**, and every tool call lands in an audit log
  (`mcp-audit.jsonl`: statements and row counts, never row values).

![What the agent can see: per-source rules and Preview as agent on prod](docs/screenshots/x17-mcp-panel.png)
- **Around it:** a built-in terminal.

![DBreak Light](docs/screenshots/v1-shell-light.png)

![The theme editor: a copy of DBreak Dark previewing live, with contrast badges](docs/screenshots/x2-theme-editor.png)

![Results with a chart view](docs/screenshots/w4-chart.png)

![A CSV and a Parquet file opened as tables of an in-memory DuckDB source, joined in a console](docs/screenshots/x9-duckdb-file.png)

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

Download from [Releases](https://github.com/dolphinep/dbreak/releases/latest)
(the first release, 0.1.0, is on its way; until then build from source below):

| | File |
|---|---|
| macOS 11+ (Apple Silicon and Intel) | `DBreak-macos-universal.dmg` |
| Linux x86_64 | `DBreak-linux-x86_64.AppImage` or `.tar.gz` |
| Windows x64 (experimental) | `DBreak-windows-x64.zip` |

Every release build includes DuckDB, so CSV, Parquet and JSON files open
straight away. Check a download with `shasum -a 256 -c SHA256SUMS
--ignore-missing` (Linux: `sha256sum`). **About DBreak** (click the logo)
shows the version and commit.

### First launch on macOS

Releases are not signed by Apple yet, so macOS blocks the first launch:

1. Open the `.dmg` and drag DBreak to Applications.
2. Open DBreak once. macOS says it cannot verify it. Click **Done**.
3. System Settings → Privacy & Security → "DBreak was blocked" → **Open Anyway** → confirm.
   (macOS 14 and older: right-click DBreak in Applications → **Open** → **Open**.)

Or in Terminal: `xattr -dr com.apple.quarantine /Applications/DBreak.app`.
Linux: `chmod +x` the AppImage. Windows: SmartScreen → **More info → Run anyway**.

### Build from source

With a recent stable Rust (see `rust-toolchain.toml`):

```sh
git clone https://github.com/dolphinep/dbreak
cd dbreak
cargo build --release      # binary: target/release/dbreak
```

`cargo xtask dist` builds a smaller, stripped binary into `target/dist/`
(on macOS also an ad-hoc signed `DBreak.app`, a `.zip` and a `.dmg`;
`--universal` joins arm64 and x86_64, `--duckdb` adds DuckDB; a Homebrew
cask template waits in `packaging/homebrew/`, not published yet). Pushing a
`v*` tag runs `.github/workflows/release.yml`, which builds all three
platforms and opens a draft release.
Engines and the SSH tunnel are cargo features of `dbreak-driver` (PostgreSQL,
MySQL, SQLite and ssh on by default; DuckDB is opt-in with `--features duckdb`
because its bundled C++ doubles the binary and adds ~2 min to a cold build), and `cargo build -p dbreak --no-default-features` leaves out the
demo / screenshot mode (`cargo xtask dist` and the release workflow always build that way, so
`DBREAK_DEMO` does nothing in a shipped binary).

Linux needs `libxkbcommon-dev libgl1-mesa-dev libssl-dev libdbus-1-dev`.
macOS is the daily driver; Linux builds in CI; Windows builds in CI but the
terminal and some paths are untested there.

## Run

```sh
cargo run --release
```

The first start shows the Welcome tab: connect a database (or paste a
`postgres://` / `mysql://` URL), **Try the sample shop** (a SQLite file of
orders, customers and products written to the workspace's `samples/`
folder; no server, no Docker), import connections from DataGrip, DBeaver or
TablePlus (never their passwords), or open a CSV / Parquet / JSON file. The
usual libpq variables still work: setting `PGHOST` adds an unsaved `env` source
and connects it at start:

```sh
PGHOST=localhost PGPORT=5432 PGUSER=me PGPASSWORD=secret PGDATABASE=mydb cargo run --release
```

`--workspace <name>` (or `-w`) opens a workspace other than `default`; `--mcp` runs the MCP server on stdio instead of the window.

Developer switches (`DBREAK_DEMO`, `DBREAK_SCREENSHOT`, bench switches …) are
listed in `CONTRIBUTING.md`.

Keys: Cmd+? (Cmd+Shift+/) every shortcut · Cmd+, settings · Cmd+Enter run (in a result: Submit) · Cmd+I edit the selection or statement with AI (inline diff) · Cmd+Shift+I assistant: write a query (Cmd+Enter sends; its own Assistant row in the Keymap) · Cmd+K palette · Cmd+B side panel · Cmd+T new console · Cmd+W close result · Cmd+Shift+H history · Cmd+Shift+E explain · Cmd+Shift+O output · Cmd+J collapse / expand the tool window · Ctrl+Space complete · in the explorer: arrows / Enter / Esc, Cmd+R or F5 refresh the selected node, Cmd+Shift+L locate the active tab's table (`docs/KEYMAP.md`).
In an ERD: F fit (the selection, if any) · + / - zoom · Esc clear selection · ctrl+scroll / pinch zoom · shift-click add to selection · two tables selected = join path + Copy JOIN · Cmd+Alt+P present (← / → tables, Esc exits). Design mode: click a line or its `1:N` label to edit it · R new relation · Enter edit the selected line · 1 / 2 / 3 = 1:1 / 1:N / N:M and N = required while it is open · Shift+F flip · Tab / Shift+Tab walk the lines of a table.
In a result: Cmd+F find · Cmd+C copy as TSV · Cmd+V paste cells · Cmd+Shift+V paste as new rows · Cmd+Alt+F filter row · Cmd+A select all · Enter cell viewer · Cmd+N new row · Cmd+Delete delete rows · arrows / Shift+arrows move / extend.

## Status

A personal project, in active development, built in phases (R1–R5, V1–V6,
W1–W4 done; v4 = X0–X11 done). Expect rough edges; saved file formats
are migrated when they change. See `CHANGELOG.md` for what each phase added
and `docs/PLAN.md` for what is next.

## Documentation

- `CHANGELOG.md` — what changed, phase by phase.
- `ARCHITECTURE.md` — code map, data flow, invariants.
- `CONTRIBUTING.md` — toolchain, quality gate, demo databases, screenshots.
- `SECURITY.md` — reporting a vulnerability, threat notes.
- `docs/SECRETS.md` — password modes, password command, connection import, the encrypted file.
- `docs/ENGINES.md` — engine matrix, conformance results, DuckDB notes, SQL Server evaluation.
- `docs/SSH.md` — system ssh vs built-in tunnels, Test connection stages, troubleshooting.
- `docs/CONNECTIONS.md` — what opens a connection, idle close, reconnect rules, settings.
- `docs/SAFETY.md` — your SQL is sent as written; row limits, access modes, commit preview.
- `BENCHMARKS.md` — launch time, memory and big results on one machine.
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
  (`assets/fonts/OFL-IBM-Plex.txt`), the default editor font and the Thai
  fallback.
- Geist Regular and SemiBold, Geist Mono Regular (`assets/fonts/OFL-Geist.txt`),
  UI and editor font choices, unmodified.
- JetBrains Mono Regular and Medium (`assets/fonts/OFL-JetBrains-Mono.txt`),
  editor font choices. Subset with fontTools to drop its Powerline
  private-use glyphs (U+E0A0–E0B3), which shadowed two icons; no other change.
- Anuphan Regular and SemiBold (`assets/fonts/OFL-Anuphan.txt`), UI font
  choice; as the UI font it also draws Thai everywhere. Unmodified.

Sources and details: `assets/fonts/README.md`.

Icons: Phosphor (regular) via the `egui-phosphor` crate, MIT.

## License

Licensed under either of

- Apache License, Version 2.0 (`LICENSE-APACHE`)
- MIT license (`LICENSE-MIT`)

at your option. Unless you explicitly state otherwise, any contribution
intentionally submitted for inclusion in DBreak shall be dual licensed as
above, without any additional terms or conditions.
