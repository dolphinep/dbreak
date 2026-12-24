# DBreak features

Everything DBreak does today, area by area. The short version is in the
[README](../README.md); what changed when is in the [CHANGELOG](../CHANGELOG.md).

- **Engines:** PostgreSQL, MySQL / MariaDB, SQLite (bundled), DuckDB (optional build, `--features duckdb`),
  behind one `Driver` / `Dialect` layer, with one conformance spec for every engine
  ([ENGINES.md](ENGINES.md)).
- **Connections:** TLS, and SSH tunnels through your system `ssh` (`~/.ssh/config`,
  ProxyJump, agent, hardware keys) or the built-in client ([SSH.md](SSH.md)).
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
  buttons ([CONNECTIONS.md](CONNECTIONS.md)).
- **Open data file:** CSV, TSV, Parquet and JSON files become tables you can query
  (and join) in a console, through an in-memory DuckDB (needs a build with
  `--features duckdb`).
- **Workspace:** many data sources; per source, the password is saved in
  the OS keychain (or an encrypted master-password file), asked for on each
  connect, kept for the session only, or printed by a command (RDS IAM
  tokens, `op`, Vault); nothing is read at start; import connections from
  DataGrip, DBeaver and TablePlus (never their passwords,
  [SECRETS.md](SECRETS.md)); prod guard
  and read-only sources, consoles saved as `.sql` files, snippets, several
  workspaces: a chip in the top bar shows this window's one and lists the
  others most recently used first (each opens here, replacing this window,
  or in a new window; new, rename, show the folder); the window title names
  it, and a plain start reopens the workspace used last. In the explorer, drag sources
  to reorder them, group them in folders, and pick the databases, schemas
  and tables each source shows.
- **Console:** context-aware suggestions (scope with aliases / CTEs /
  subqueries, join conditions from foreign keys, real column values),
  snippets with `${1:x}` placeholders and postfix completions
  (`orders.count`, `status.in`; your own in `snippets.toml`,
  [SNIPPETS.md](SNIPPETS.md)), parse errors underlined as you type (advice only,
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
  export, Mermaid `erDiagram` export ([DBML.md](DBML.md)); the diagram itself
  exports as SVG, PNG or PlantUML (`Export → PlantUML…`, entities per
  schema with crow's-foot relations). **Migrations:**
  drop a Flyway / golang-migrate / sqlx / dbmate / diesel / Liquibase /
  Prisma folder on the ERD and scrub its schema history on a timeline
  (applied in memory, never on a database; down migrations checked), write
  the next migration from the design, save and compare snapshots
  ([MIGRATIONS.md](MIGRATIONS.md)).
- **Themes:** 11 presets (DBreak Dark / Light, High Contrast, Catppuccin
  ×4, Dracula, Solarized ×2), your own TOML themes hot-reloaded without a
  restart, VS Code / TextMate theme import, a theme editor with live preview
  and WCAG contrast badges, Follow the OS, a top bar toggle between your
  dark and light picks, density, font sizes, a UI font (IBM Plex Sans,
  Inter, Source Sans 3, Geist or Anuphan) and an editor font (IBM Plex Mono,
  JetBrains Mono, JetBrains Mono Medium or Geist Mono), or a .ttf / .otf
  of your own for either ([THEMES.md](THEMES.md)).
- **Shell:** Settings as a tab (⌘,), a slim top bar (Run / Explain in the
  console toolbar; `classic` keeps the old layout), keyboard focus rings, a
  Welcome tab on first run and a ⌘? shortcut cheat sheet. Right-click a tab
  to rename a console (its file too), pin it, give it a colour, close the
  others or the ones to its right, or move it to a split. ⌘S saves the
  console to its file now, ⌘⇧S saves it under a new name, F2 renames it,
  Ctrl+Tab / Ctrl+⇧Tab walk the tabs, Ctrl+` shows or hides the terminal
  and ⌘1 folds the explorer to a rail (all rebindable).
- **Assistant ([ASSISTANT.md](ASSISTANT.md)):** Claude, local Ollama or any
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
- **MCP server ([MCP.md](MCP.md)):** stdio (`dbreak --mcp`) or loopback HTTP,
  read-only tools plus `propose_change` / `get_proposal` into the same
  review window. Settings → MCP shows what the agent can see per source,
  with **Preview as agent**, and every tool call lands in an audit log
  (`mcp-audit.jsonl`: statements and row counts, never row values).
  Per source you set what agents see (listed / hidden), what data they get
  (schema and samples / schema only / nothing) and what they may do (read,
  propose DML, propose DDL); prod starts at schema only + read. Named HTTP
  clients get their own token, a list of sources and their own limit, and
  can be revoked one by one. A session grant lets agents propose on one
  source (prod too) for 15–60 minutes and ends by itself; hiding a source
  from agents turns the in-app AI off for it as well.
- **Around it:** a built-in terminal.

![What the agent can see: per-source rules and Preview as agent on prod](screenshots/x17-mcp-panel.png)

![DBreak Light](screenshots/v1-shell-light.png)

![The theme editor: a copy of DBreak Dark previewing live, with contrast badges](screenshots/x2-theme-editor.png)

![Results with a chart view](screenshots/w4-chart.png)

![A CSV and a Parquet file opened as tables of an in-memory DuckDB source, joined in a console](screenshots/x9-duckdb-file.png)

![An Explain analyze plan as a graph: the hot path in red, a full scan in yellow](screenshots/x6-explain.png)

![Compare plans: the pinned plan beside the latest run, changes per node in %](screenshots/x6-explain-compare.png)

![Generate data for shop.orders and its parents: generators per column and the script preview](screenshots/x6-generator.png)

![The Structure tab of shop.orders with four pending changes](screenshots/x6-structure.png)

![The filter row: contains, a range and a comparison, applied on the server](screenshots/x1-filter-row.png)

![Join condition suggested from the foreign key right after ON](screenshots/x1-suggest-join.png)

![ERD as code: the DBML pane beside the diagram, caret in orders, one error in Problems](screenshots/x4-code.png)

![Table groups, a sticky note and an enum node linked to orders.status](screenshots/x4-groups.png)

![Import migrations: a golang-migrate folder, one step whose down does not revert](screenshots/x5-migrations.png)

![The schema timeline at step 4: orders and products changed, new columns tinted](screenshots/x5-timeline.png)

![Click a relation's 1:N label: cardinality, required, rules and columns right on the line](screenshots/x3-relation.png)

![ER diagram of the demo shop schema](screenshots/v4-erd.png)

![The built-in terminal running psql](screenshots/w2-terminal.png)
