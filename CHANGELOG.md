# Changelog

All notable changes to DBreak. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Before 0.1.0
entries are grouped by the phases of the build series
(R = first releases, V = v2 roadmap, W = v3 roadmap, X = v4 roadmap). The
long write-up of each phase with screenshots is in the git history of
`README.md` (up to commit `fc01fcf`) and in `docs/devlog.md`.

## [Unreleased]

## [0.2.1] - 2026-12-31

DBreak on Windows is an app like any other: an installer, an icon, and no
black console window.

### Added
- Windows installer (`DBreak-windows-x64-setup.exe`): installs for your user
  without an administrator, adds DBreak to the Start menu (and the desktop if
  you like), updates in place and uninstalls from Settings → Apps. Your
  workspaces and settings are kept. The `.zip` stays.
- `dbreak.exe` has the DBreak icon and its version details.

### Fixed
- Windows: a black console window no longer opens with DBreak.
- Windows: when the window cannot open (an old graphics driver) or an
  argument is wrong, a message box says why.
- Windows: DBreak starts on a PC without the Visual C++ Redistributable.

## [0.2.0] - 2026-12-31

Two whole-codebase reviews, fixed item by item. Most of it is about not
losing work, not writing twice or to the wrong place, and schema changes
that touch only what you changed.

### Added
- Quitting (⌘Q, the Dock, logging out), closing a tab, disconnecting or moving a console to
  another source asks first when a transaction is open or grid edits are
  staged.
- Two windows on one workspace merge what each changed in `workspace.toml`;
  a console file another window or program changed is left alone and yours is
  saved beside it (`<name>_2.sql`).
- A settings, workspace or design file that cannot be read is kept as
  `<name>.bad`, never replaced by an empty one.
- Settings → AI says so when a provider URL is plain `http://` to another
  machine.
- Icon buttons have names for screen readers.

### Changed
- One SQL lexer for splitting, classifying, parameters, formatting, linting,
  completion and highlighting, with the rules of each engine. `CREATE TRIGGER`
  / `PROCEDURE … BEGIN … END` runs as one statement, `:name` inside `$$ … $$`
  is not a parameter, and Format keeps `0x1F`, `1_000_000`, `@@` and `<->`
  whole.
- After a reconnect that lost session state (`SET`, temp tables …) the
  waiting request is **not** sent: DBreak says so and you run it again.
- A result tab reloads, pages, counts and exports only what reads, only on the
  source it came from, and only as the access mode allows.
- Transaction state comes from the engine where it can (MySQL's status flag,
  `COMMIT AND CHAIN`, a failed `COMMIT`).
- MySQL "prefer" TLS goes plain only when the server has no TLS.
- Exports: SQL is written in the source's own dialect, JSON keeps every
  digit, long numbers go to Excel as text.
- CSV import: `Y` / `N` stay words in text columns, a time zone offset makes a
  `timestamptz` column, a value longer than its column is refused, not cut;
  MySQL empties a table with `DELETE FROM`, inside the transaction.
- Paste: `""` is empty text, `<null>` as text stays text, a transposed grid
  pastes what it shows.
- Less work per frame (layout, settings, workspace and Problems are compared
  only when something changed).
- HTTP uses the TLS of the OS, 1.2 or newer, like the database connections;
  libraries updated (russh 0.67, rusqlite 0.44, resvg 0.51, reqwest 0.13 …)
  and 21 unused dependencies dropped.

### Fixed
- Crashes with Thai text in completion, rename, "Explain this plan" and the
  parse check.
- Statements left over from a script that stopped at an error no longer run
  with the next Run.
- Results of `UNION` / `GROUP BY` / `HAVING` are not editable (edits went to
  the first table).
- A Submit that worked but could not reload no longer says "rolled back".
- PostgreSQL shows the real error inside a transaction, not `25P02`.
- Design / Compare / Structure: only objects the design read or applied are
  dropped; MySQL column changes keep collation, `on update` and generation
  expressions; partial, expression, covering and prefix indexes are made
  again word for word; drops go before renames; undo after Apply renames
  back; free text that would run as several statements is a note, never run.
- DBML: tables on one line are rewritten whole; a rename keeps inline refs.
- SQL import: a failed `ALTER` leaves the design as it was, positions are
  right in files with Thai text.
- Generated data fits column lengths, precision and `CHECK` bounds.
- The terminal no longer freezes the window on a long paste, and closed
  shells are ended; closing an SSH tunnel does not stall other sessions; a
  cancelled MySQL export cannot cancel the next statement.
- MCP: a slow query on one source no longer blocks the others.
- The last page of a table is numbered as the last one.
- Windows: the home folder is found without `HOME`, helper programs flash no
  console window.

### Security
- A write hidden behind `#` (MySQL), nested comments (PostgreSQL, DuckDB) or
  `EXPLAIN` options is no longer taken for a read; read-only MySQL / DuckDB
  sessions check an export's text like a run.
- AI privacy follows the source a result came from; without rows, database
  errors reach the model as a code and a fixed sentence.
- Agents on DuckDB cannot read files by naming one in place of a table, quoted
  (`'x.csv'`) or not (`from secrets.csv`); lists of values with dots in them
  (`in ('a.com', 'b.com')`) are no longer refused.
- DuckDB settings that write files or open the instance up count as writes
  when their name is quoted too, and so does a PostgreSQL `COPY … TO 'file'`
  whose query mentions `to, stdout`.
- MCP over HTTP: only sessions this server opened, limits on body size,
  connections and header time.
- Log files are readable by you only; passwords no longer show in URL errors
  or MCP log lines, and history and audit hide more kinds of them.
- Updater: HTTPS only, size limits, the release page only from this repo.
- Linux: zbus 5.19.2 and zvariant 5.15.2, where one D-Bus message could use up
  memory or cut the connection (RUSTSEC-2026-0740, RUSTSEC-2026-0741).

## [0.1.2] - 2026-12-25

A security fix for read-only sessions (MCP, the Assistant, read-only
sources): update soon. On 0.1.1, About DBreak → Check for updates…
installs it.

### Fixed
- Enter in the multi-line password Command field typed a new line *and*
  pressed Save & connect.
- The theme editor no longer keeps a palette in memory for every frame a
  colour is dragged (live preview at most every 150 ms).

### Security
- Read-only sessions (MCP, the Assistant, read-only sources) now let the
  server count the statements before running: PostgreSQL and MySQL prepare
  the text, DuckDB parses it, and anything they see as more than one
  statement is refused. Before, a statement crafted so that DBreak's splitter
  and the server disagreed (nested `/* */` comments in PostgreSQL, `#`
  comments, `--1` or backslash escapes in MySQL, `E''` strings) could hide a
  write after a SELECT. Found in the v0.2 self-review; live tests
  `live_read_only.rs`.
- MCP refuses `U&"…"` names and PostgreSQL functions a read-only
  transaction does not stop (`dblink*`, `pg_terminate_backend`,
  `pg_cancel_backend`, `pg_reload_conf`, `query_to_xml` …). `docs/MCP.md`
  now says the database role is the real boundary.
- Agent CLI status checks run in the per-user scratch folder, not the shared
  temp folder.

### Changed
- DBreak opens the workspace you used last instead of `default` (with several
  windows open, the last one you worked in). `--workspace <name>` still picks
  one; `dbreak --mcp` without it still serves `default`.
- Deleting a saved console, clearing the query history and clearing the
  Assistant conversation ask first (none of them can be undone).
- New workspace / Rename workspace are standard dialogs: scrim, Cancel,
  Enter / Esc; New workspace says when the name exists (it opens that one).
- Dialogs whose primary button shows ↵ now answer Enter (Update, cheat
  sheet, Keymap, migrations, connection import, AI proposals with ⌘↵);
  Compare and Generate data close with Esc.
- Consistency: Rename uses the same pencil icon everywhere, icon-only
  buttons got tooltips, the command palette's scrim uses the theme's
  overlay colour, font sizes use the type scale, a failed Apply shows one
  toast with the reason instead of two.
- Workspace menu: another workspace's row opens a submenu, **Open here**
  (replaces this window) or **Open in new window**, instead of a row click plus
  a small icon.

## [0.1.1] - 2026-12-24

DBreak can now update itself: About → Check for updates… (on macOS also
DBreak → Check for Updates…), or `dbreak --update`. From 0.1.0, download this
release once by hand; later releases install from inside the app.

### Added
- Software update: About → Check for updates… (and the palette) asks
  GitHub for the latest release, only when you click. On macOS from
  `DBreak.app`: Download and install (checked against the release's
  `SHA256SUMS`, copied next to the app, swapped in; any failure keeps the
  old app), then Restart now. `dbreak --update` does it from a terminal.
  Other systems get the release page. Demo `update` → `x16-update.png`.
  When GitHub's API refuses (its 60 calls per hour per IP, shared by an
  office), the check reads the latest tag from the release page's redirect
  and downloads from the fixed release URLs (no notes or size then).
- macOS app menu: **DBreak → Check for Updates…**, and **About DBreak**
  now opens DBreak's own About window (version, commit, diagnostics)
  instead of the system panel; menu titles say "DBreak", not "dbreak".
- New app icon: the pancake mark on a white tile, sized on Apple's icon
  grid (`docs/app-icon.svg` → `.png`). The Dock, Finder and window icons
  are now the same picture (Finder used the bare mark before).
- `cargo xtask install [--to <folder>]` builds and installs `DBreak.app`
  (default `/Applications`); `cargo xtask update-feed --version <v>`
  writes a local GitHub-shaped feed (`DBREAK_UPDATE_FEED=file://…`) to try
  an update without publishing. `DBREAK_VERSION` at build time sets the
  version About shows.
- Assistant header: the model chip opens a provider / model menu (Claude
  API models, each agent CLI and its models, Ollama, OpenAI-compatible),
  so switching no longer needs Settings. Demo `assistant-models` →
  `x10-assistant-models.png`.
- Agent CLIs: a Model per CLI (`--model`, Claude Code offers sonnet /
  opus / haiku / fable) and a Config folder per CLI (`CLAUDE_CONFIG_DIR`,
  `CODEX_HOME`, …) for a login made in a terminal that sets it; status
  check, runs and Log in in Terminal all use it. An expired login
  ("OAuth session expired") is now recognised: the error says which
  folder DBreak used and shows Log in in Terminal / Settings buttons.
- Dialogs take the keyboard when they open: the first field is focused
  (Parameters, source editor, Describe for AI, connection import, export
  migration, the databases filter), and in any other dialog the editor
  behind lets go, so Tab and typing stay in the dialog. The dialog's × is
  out of the Tab order. The Parameters window is now a standard dialog
  (Enter runs, Esc cancels).
- X17 (P4) session grants: Settings → MCP → the timer button beside a
  source lets agents do more there for 15, 30 or 60 minutes (propose DML,
  or DML / DDL), past the access mode on purpose: agents still only
  propose and Apply checks the access mode again. The row shows
  `propose DML · until 11:18` with an × to end it; it ends by itself.
  Never unhides a source, never lifts a client's limit. Shared by every
  MCP server of the workspace through `<ws>/mcp-grants.toml` (0600, wall
  clock, 8 h cap, re-read on change); `list_sources` adds
  `agent_may_until`, proposals `session_grant_until`; audit lines `grant`
  / `grant_end` and "session grant until …" on proposals.
  Demo `mcp-grant` → `x17-mcp-grant.png`.
- X17 (P5) AI off per source: `Agents see = hidden` now also turns the
  in-app AI off for that source: the Assistant does not send (the note
  under the input says why), ⌘I does not open, Suggest indexes, Ask about
  this result and the generator's AI pick send nothing (not even the
  console text), Describe for AI is disabled.

- README front door: a short "What it does" list led by the MCP
  permissions story, an animated `docs/screenshots/x17-mcp.gif` (the three
  X17 demo shots, built by `demo/mcp-gif.sh` with ffmpeg), and the full
  feature list with every screenshot moved to `docs/FEATURES.md`. Install
  points at the 0.1.0 release and the landing page.
- X18 explorer folders and order: drag a saved data source up or down in
  the explorer (a line shows where it lands), into a folder or out of it;
  folders are one level deep, named by you, open / closed like any node
  (kept in `layout.json`). Source right-click → Move to folder ▸ (a
  folder, Out of the folder, New folder…), Move up / Move down
  (alt+shift+↑ / ↓ in the explorer, `explorer.move_up` / `move_down`);
  folder right-click → Rename…, New folder…, Delete folder (its sources
  go back to the root, none is deleted). workspace.toml: optional
  `folders = [...]` and a source's `folder = "..."`; the order is the
  order of the `[[source]]` entries. Older files load unchanged. Env /
  demo sources and databases of a server source do not move.
  Demo `explorer-folders` (→ `x18-explorer-folders.png`, `-light`).
- X18 Choose what to show: a source's right-click → Choose what to
  show… (or its "(N hidden)" hint) opens a checklist of databases (server
  sources, the X15 filter), schemas and tables with a search box, All /
  None per level and a "Show: Selected only | Everything" toggle that
  applies at once and keeps the ticks. The explorer hides what is not
  ticked and says "(N hidden)"; the text filter still works on top.
  workspace.toml: optional `schemas = [...]`, `tables = ["schema.table"]`,
  `show_all = true` and, on a server source, `[source.db_shown.<db>]`;
  missing = everything, so older files are unchanged. A view preference
  only: MCP and the Assistant ignore it (`docs/MCP.md`). Demo
  `explorer-pick` (→ `x18-explorer-pick.png`, `-light`).

- X17 (P2) agent permissions: each data source gets **Agents see**
  (`listed` / `on_request` / `hidden`) and **Agents may** (`read` /
  `propose_dml` / `propose_ddl`) next to AI privacy (`[source.ai] see`,
  `act`). Hidden sources answer every tool like a missing one; on-request
  sources are left out of `list_sources` and the resources but work by
  name; for the Assistant a hidden source counts as privacy `nothing`.
  The access mode caps Act (an agent never gets more than you);
  `list_sources` adds `agent_may`. Settings → MCP shows all three.

- X17 (P3) MCP clients: Settings → MCP → Clients makes a named client
  with its own bearer token (shown once; `<workspace>/mcp-clients.toml`
  keeps only its SHA-256), the sources it may use and an optional Act
  ceiling. HTTP requests with the token are scoped to it, an unknown or
  revoked token, or a malformed `Authorization` header, gets 401, and a
  session stays with the token that opened it. "Refuse HTTP requests
  without a client token" (`mcp.require_token`) turns on with the first
  client. Sources are kept by id. stdio: `dbreak --mcp --client <name>`
  (a setting, not a lock). The audit names the client, or marks an HTTP
  call `(no token)`.

### Changed
- Double-clicking a table in the explorer opens just the table tab. The
  console that holds it stays hidden (no tab, no `queries/` file) and
  closes with its last table; it appears when a command needs the
  source's console (Show DDL, …).
- Workspace menu: the whole row of another workspace opens it in a new
  window (not just its name); the button at the right still opens it here.
- Settings → AI, agent CLI not logged in: says which folder DBreak checks
  and how to point Config folder at a terminal that logs in elsewhere
  (`echo $CLAUDE_CONFIG_DIR`); the status is checked again when DBreak
  gets focus back, so a login in another window shows up without a click.
- Log in in Terminal (Settings → AI and under a login error) types
  `env -u CLAUDE_CONFIG_DIR claude auth login` (the CLI's own variable)
  when no Config folder is set, so the login lands in the default folder
  DBreak checks even if the shell inherited another one.
- Grid headers show a faint sort mark (↕, brighter on hover) on columns
  that are not sorted, so the header reads as clickable.
- Toasts: the icon sits on the first line of a message that wraps.
- Claude API model list adds claude-sonnet-5-6, claude-opus-5-6 and
  claude-haiku-5-5.
- Settings → MCP: the source column shows the engine's short name (`pg`,
  full name on hover) so the X17 (P4) grant controls fit.
- X17 (P2) defaults (decision D5): staging sources without a privacy
  setting are now `schema_only` (rows stay in DBreak), and agents may
  propose DML only on staging and nothing on prod unless you raise it per
  source. Dev is unchanged.

### Fixed
- Buttons inside a tab that open another tab (the Assistant's
  Settings → AI, …) did nothing: the frame end read the dock before the
  new tab was placed and turned the toggle off again.

## [0.1.0] - 2026-12-19

The first release: downloads for macOS (universal), Linux and Windows
(experimental), all with DuckDB. Everything below, down to the first phase,
is in it; the entries since X15 follow.

### Added
- X16 release: pushing a `v*` tag builds macOS (one universal arm64 + x86_64
  `.dmg`, ad-hoc signed), Linux (AppImage + `.tar.gz`) and Windows
  (experimental `.zip`), all with DuckDB, plus `SHA256SUMS`, and opens a
  draft GitHub Release to publish by hand. Asset names are fixed
  (`DBreak-macos-universal.dmg` …) so `releases/latest/download/<name>`
  links keep working. Release notes with the macOS first-launch steps:
  `packaging/release-notes.md`. `cargo xtask dist --universal` (macOS).
- X16 first run: the Welcome tab offers **Try the sample shop** (the
  `shop` database (14 tables) as a SQLite file, built once in `<workspace>/samples/`
  and added as a saved dev source, with a console on its latest orders; no
  Docker needed), **Import connections** (DataGrip / DBeaver / TablePlus)
  and, in builds with DuckDB, **Open a data file**. The Docker demo stays as
  a link in builds with the `demo` feature. Demo mode `welcome-sample`
  (`x16-sample.png`).
- X16 diagnostics: a log file per run in `~/.config/dbreak/logs/` (0700;
  the last 5 runs, 2 MB each; `info` from DBreak, warnings from
  dependencies; stderr unchanged). About DBreak and the palette get
  **Copy diagnostics** (version + commit, OS, display, theme, a few
  settings, sources per engine; never a host, user, database, path or SQL;
  optionally the last 50 log lines with those words replaced) and **Open
  logs folder**. `CONTRIBUTING.md` → Reporting a bug.
- X17 (P1) MCP permissions you can see: Settings → MCP shows **What the
  agent can see** (per source: group, listed, data = AI privacy, what the
  agent may do from the access mode) and **Preview as agent**, which calls
  the real `list_sources` / `list_tables` / `run_query` (`select 1 as one`)
  on the source with memory-only passwords and shows the answers an agent
  would get. Every MCP tool call (stdio, in-app HTTP, the Assistant, agent
  CLIs) is written to `<workspace>/mcp-audit.jsonl`: time, way in + client
  name, tool, source, statement (passwords redacted), ok / refused / error,
  row count, never a row value; 0600, rotated at 10 MB (5 files), off
  with settings.json `mcp.audit = false` or the box in Settings → MCP. The
  audit viewer filters by source and way in. Demo modes `mcp-panel`,
  `mcp-audit` (`x17-mcp-panel.png`, `x17-mcp-audit.png`).
- About shows the version with the commit it was built from
  (`0.1.0 (1a2b3c4d5)`, from `build.rs`) and lists DuckDB when built in.

### Security
- S1: the SQL statement classifier (prod guard, read-only sources, MCP
  read-only checks, proposals) was hardened and now uses each source's own
  dialect everywhere; a corpus test checks that writes never classify as
  reads in any dialect. Details follow once the whole audit round is fixed.
- S2: the MCP / AI boundary was tightened: more checks before a read-only
  query runs, AI privacy applied on every path that sends database text to a
  model (plans, errors, proposals, Ask about this result), the HTTP MCP
  server checks `Host` / `Origin` itself, and limits on tool calls per reply
  and on proposal size / pending count.
- S3: files and processes DBreak starts: terminal scripts and agent run
  folders live in owner-only folders (no longer the shared temp folder) with
  new files each time, values in Windows `cmd` scripts and password commands
  are escaped or refused, the system-ssh tunnel waits for ssh's own listener,
  and export `.partial` files are always created new.
- S4: connections: verify-full through an SSH tunnel now checks the real
  server's host name on PostgreSQL and MySQL, an unknown `PGSSLMODE` means
  verify-full (never a weaker mode), a `DBREAK_MYSQL` URL that does not parse
  is no longer quoted in the log, and PostgreSQL type casts and text values
  in generated SQL are quoted for every server setting.
- S5a: every Apply path (ERD Design, Structure tab, Generate data, Import
  from CSV) goes through the same access-mode gate as console runs and sends
  exactly the statements its confirmation showed; Allow writes keeps the
  original confirmation level; a dialog ignores the Enter that opened it;
  side queries (related rows, column statistics, value picker) wait while a
  PostgreSQL / DuckDB transaction is open.
- S5b: robustness: one set of limits (`dbreak-core` `limits.rs`) for file
  sizes (CSV / SQL / DBML / theme / connection import), nesting depth, diff,
  suggestions, plans, images and migration timelines; files over a limit are
  refused with a message, never cut. Several panics on unusual text (multibyte
  characters, colours, theme escapes, stale editor spans) and an overflow in
  the data generator are fixed; folder import no longer follows links.
- S5c: names and text that come from a database or a file stay data in what
  DBreak writes: `--` comments in generated DDL and migration scripts, DBML
  strings and backtick expressions (a doubled backtick is a literal backtick;
  see `docs/DBML.md`), PlantUML export, the ERD's own queries (the splitter
  now skips backtick-quoted names), and data file names with glob characters
  (DuckDB reads exactly the picked file).
- S5d: CSV / TSV exports and grid copies put `'` before text that a
  spreadsheet would read as a formula (`grid.formula_guard`, on by default;
  numbers untouched); AI provider streams stop on Stop within ~100 ms, end
  after 120 s of silence and are capped in size; release builds no longer
  carry demo code; CI actions are pinned by commit and run with read-only
  permissions. The Copilot CLI still takes its prompt on the command line
  (documented in `docs/ASSISTANT.md`).

### Changed
- Explorer: the side panel opens as wide as its widest tree row (180–270 px
  in steps of 10; it grows at once and shrinks only when the rows change)
  instead of a fixed 270 px. A width dragged by hand is kept (`explorer.width`
  in `layout.json`); a double-click on the edge goes back to fitting the
  tree. The header moves its buttons into a ⋯ menu when narrow (X11 fit
  levels) instead of cutting the "EXPLORER" title.

### Fixed
- Explorer: Cancel (or Esc / close) on the password prompt of a source
  opened in the tree did nothing: the open node asked to connect again on
  the next frame and the prompt came straight back. Cancel now holds the
  source (a Connect row; double-click or Connect tries again).
- Secrets: the query history file kept statements such as
  `ALTER USER … PASSWORD '…'` with the password in plain text. Passwords in
  statements (and in connection strings / URLs inside literals) are now
  written as `'***'` (`sql::redact_secrets`), and `history.jsonl` is
  owner-only (0600). See `docs/SECRETS.md`.
- Settings: a `settings.json` written by a newer build (a font face, a
  placement or any value this build does not know) reset every setting,
  Appearance included, and the next save wrote the defaults over the file.
  Now only the values that cannot be read fall back to their defaults
  (key by key, two levels into objects such as `appearance`); the rest is
  kept and the dropped keys are logged.
- Tabs: Rename / Save as with a name that is taken (another open console
  or an existing `queries/<name>.sql`) closed the popup and lost what was
  typed. The popup now stays open with the typed name and the reason under
  the field.
- Live tests: the PostgreSQL / MySQL reconnect tests follow the stricter X15
  retry rule (a statement calling a function outside the retry-safe list is
  not run again; the worker reconnects at once and the next statement uses
  the new session).
- Memory: a day-long session with canvas zooming grew to 2.5 GB. egui's
  font atlas was allowed to reach the GPU's 16384² texture limit (1 GB on
  the heap and again on the GPU) before resetting. DBreak now caps the
  texture side at 4096 (`raw_input_hook`; a smaller GPU limit is kept,
  and frames that carry no value are left alone so egui keeps the capped
  one), snaps zoomed canvas text to whole points, and downscales image
  cells larger than egui's texture limit.
- Memory: the Output tool window kept every line for the whole session and
  laid out all of them each frame. It now keeps the last 5,000 rows (one
  row per line of an entry), clips an entry to 2,000 characters, and lays
  out only the visible rows.
- Memory: egui keeps up to 100 full copies of an editor's text as undo
  history per widget id, and nothing removed it. Closing a console, an ERD
  tab (its DBML pane) or the cell viewer now drops that editor's state, and
  an editor's undo history follows a 4 MB budget: a text keeps
  4 MB / its size undo points, between 10 and egui's 100 (a 100 KB text
  keeps 40, 400 KB or more keeps 10). Shrinking the history keeps the most
  recent points, so ⌘Z still goes back to the text before it grew.
- Memory: the Assistant chat kept every message and tool card for the
  session and sent the whole history with each question. It now keeps the
  last 40 messages, tool cards older than the last 5 replies keep only
  their one-line summary (rows and long tool output dropped), a question
  sends the last 20 messages, and an agent CLI's tool card keeps 50 rows
  like the MCP path (the summary still counts them all).
- Memory: every grid cell hovered got its own tooltip area, and egui never
  forgets an area id (it re-sorts the whole list each frame); a day of
  hovering left tens of thousands. Cell tooltips, column header hints and
  the plan tree's row tooltips now share one fixed area (same delay and
  hover rules), and the cell viewer, the value picker and
  the Related rows popover use one fixed id each instead of one per result
  or per opening. The cell viewer's text editors stay per result (two
  result tabs can each have a viewer open; a shared id mixed up their undo
  history) and are dropped when the result closes.
- Memory: a closed console result left its `result:<uid>` column prefs in
  memory (walked by every autosave check) and the egui state of its filter
  row, WHERE input (cursor and undo history) and Record view behind.
  Closing a result, or the console that holds it, now drops them; table
  column prefs stay. Settings files are unchanged (`result:` keys were
  never written; one found in an older file is dropped on load).
- Memory: the Assistant's read-only session per data source (used by its
  tools) stayed open for the whole run. It now closes when the source
  disconnects or is deleted, and with the databases of a server source
  when they go away.
- Memory: the EXPLAIN graph's node text, the ERD relation chips and the
  ERD table titles still scaled their font size with the zoom in
  fractional steps (a glyph set per size in egui's font atlas); they now
  snap to whole points like the rest of the canvas, and a test fails on
  any zoomed `FontId` in the canvas that skips `zoom_pt`.
- Memory: the proposals inbox kept every applied and discarded proposal
  forever (memory and `<workspace>/proposals/`) and re-read and parsed the
  whole folder once a second. Decided proposals are now deleted 7 days
  after their last change (at most 200 kept; pending ones always stay),
  the folder is re-read only when it changed (or every 10 s), and the
  review window forgets checkboxes and estimates of proposals that are
  gone.
- Memory: the MCP server opened one database session per source (and per
  database of a server source) it was asked about and kept each for the
  life of the process. At most 8 now stay open (the least recently used
  closes first), and a session unused for 10 minutes closes at the next
  request.
- Memory: closing a console, result, ERD tab or schema compare tab left
  the egui state of its scroll areas, side panels and combo-box lists
  behind (one set per tab ever opened), and so did Assistant tool cards
  dropped or stripped by the chat cap. Owners now note the ids their
  widgets use (`app::egui_gc::Ids`, taken from the widget's output, never
  recomputed from its salt) and drop that state when they close.
  Left behind by egui's public API: the area of a popup that was opened
  (no remove) and `Grid` layout state (private type, temporary).
- Memory: the value-suggestion caches only grew. Common values per column
  now keep at most 500 columns (the first fetched go first, fetched again
  when needed) and a source's cached values and distinct-value lists go
  when it disconnects or is deleted; expired distinct-value lists (5 min)
  are dropped when a new one arrives instead of only being skipped on
  read. A console closed before its common-values query answered no
  longer leaves that column marked "being fetched" (it was then never
  fetched again), and a reply that arrives after its source disconnected
  is dropped instead of re-caching the column (which kept it from being
  fetched after the reconnect).

## X15 (10 Dec 2026)

Connection hygiene: sessions come back by themselves, close when idle, and
the status bar shows every open connection. Then tabs, the explorer and
shortcuts: a tab menu with pins and colours, a collapsible explorer, Save /
Save as and more rebindable commands. Last, the databases a server source
shows, a workspace chip in the top bar, and new bundled UI and editor fonts
with a file of your own as an option.

- **Transparent reconnect (A1).** When a request fails because the
  connection is gone (socket closed or reset, broken pipe, the server ended
  the session: PostgreSQL `is_closed`, class 08 and 57P01–57P03; MySQL I/O
  errors, `ConnectionClosed`, 2006 / 2013 / 1053 / 1927; a dropped SSH
  tunnel), the session worker opens it again with the saved connection info
  (the password command runs again, a write window is set again) and runs the
  request once more when that is harmless: reads, schema / routine /
  database listings, exports, the read-only switch. A write is never run
  twice: the console says it may or may not have taken effect. When the
  engine already knows the connection is gone (the server ended an idle
  session), the worker reconnects before sending anything, so even a write
  goes through. Inside a transaction nothing is retried: the error says
  "connection lost; the transaction was rolled back by the server" and the
  console shows Connect. Output logs "connection lost; reconnected to …";
  the status bar says "reconnected" for 10 s. The classification is one
  function (`driver::connection_lost`) with a unit test per engine; worker
  tests run against a scripted fake PostgreSQL server (no database needed);
  live tests `crates/dbreak-driver/tests/live_reconnect.rs` end their own
  backend (`pg_terminate_backend`, MySQL `KILL CONNECTION`).
- **Idle close (A2).** New setting `connections.idle_close_min`
  (settings.json, Settings → Data sources → "Close idle connections";
  default 30, 0 = never; files without it get 30). A console or explorer
  session unused that long is closed by its worker, keeping the connection
  info: the console stays bound to its source and the next statement opens
  it again (Output: "reopened the idle connection to …"). Never a session
  with an open transaction or result, nor an in-memory database (SQLite
  `:memory:`, DuckDB views), which would lose its data. The explorer and the
  status bar draw such a session as a hollow dot ("idle"). A worker with a
  session open now wakes every 2 s to pick up timer changes.
- **Idle timers on a tick (A3).** The Assistant's read-only sessions and
  the MCP backend's session pool closed an idle session (10 min) only when
  the next request came. Now `Db::close_idle` runs every 30 s: in the app
  from the frame (asking for a repaint only while such a session is open,
  never blocking on a backend that is busy with a call), in headless
  `dbreak --mcp` from a tokio interval beside the stdio server
  (`server::spawn_idle_sweeper`). Tests: the pool at a later clock, the
  sweeper against a real SQLite session, the app's frame timer.
- **Connections in the status bar (A4).** The status bar shows
  "N connections" (sessions connected right now: consoles, explorer
  sessions, databases of server sources, the Assistant's read-only sessions,
  the in-app MCP server's). A click opens a popup listing each session,
  idle-closed ones included: source, kind, state (connected, idle (closed),
  transaction open), idle for, the last statement it ran, and a Disconnect
  button (off for a console with an open transaction: commit or roll back
  first; on an explorer row it disconnects the whole source as the explorer
  menu does). Esc or a click outside closes it. Sessions report what the
  popup shows through `DbHandle::info()` / `HandleInfo` and the MCP `Db`
  trait's `open_sessions` / `close_session`. Tests go through egui frames
  (status bar click, Disconnect in the popup). Demo `connections`
  (→ `docs/screenshots/x15-connections.png`: a console with a result, the
  explorer, a second console closed while idle; read-only).
- **Docs (A5).** New `docs/CONNECTIONS.md`: which parts of DBreak open a
  connection, when each one closes (Disconnect, idle close, open result,
  Assistant / MCP timers), what counts as a lost connection per engine, the
  reconnect rules, and the two settings. README feature list and
  `docs/MCP.md` point to it.
- **Tab menu, pins and colours (B1).** Right-click any dock tab: Rename…
  and Save as… (consoles: a file-backed console's `queries/<name>.sql` is
  renamed with it; a name another file has is refused with an error
  toast), Pin / Unpin (pinned tabs sit first in their pane with a pin
  glyph and no close button, and the close commands below skip them),
  Colour (none or red, orange, yellow, green, blue, purple in the active
  theme's terminal colours: a 3 px bar under the title), Close others,
  Close to the right, Close all unpinned, Move to new split (right). A
  console whose data source has a colour of its own (picked in its editor,
  or a dev / staging / prod group) gets a thin line in that colour over
  its title. Pins and colours are kept in the workspace's `layout.json`
  under a new optional `tabs` key (older files load; an unreadable row is
  skipped). Menu clicks queue a `TabOp` that `sync_dock` applies before
  the dock is drawn. Tests drive the menu through egui frames (pin, close
  others around the pin, colour, split, rename renaming the file).
- **Explorer fold (B2).** A chevron at the right of the explorer header
  and the new command `explorer.toggle` (⌘1, Ctrl+1 on Linux / Windows;
  palette, rebindable) fold the explorer panel to a 36 px rail with
  Expand, New data source and Refresh selected; ⌘1 again (or the rail's
  chevron) unfolds it, and with the side panel hidden or on Queries it
  shows the explorer unfolded. Locate (⌘⇧L) unfolds it. The fold is kept
  in `layout.json` as `explorer.rail` (the existing `explorer.collapsed`
  key is the tree's Collapse all, so the new key has its own name; files
  without it open unfolded). Tests through frames: chevron, rail button,
  ⌘1, Locate.
- **Tab and console commands (B3).** New keymap commands, all in the
  global Window area, in the palette and rebindable: `console.save` (⌘S:
  write the console to its `queries/*.sql` now; one without a file asks
  for a name), `console.save_as` (⌘⇧S: a new file that becomes the
  console's; a name another file has is refused), `tab.rename` (F2),
  `tab.pin` and `tab.close_others` (unbound, act on the front tab of the
  focused pane), `tab.next` / `tab.prev` (Ctrl+Tab / Ctrl+⇧Tab, wrapping),
  `terminal.toggle` (Ctrl+`, Control on macOS too: shows and focuses the
  Terminal tab, or folds the tool window when the terminal has the keys)
  and `workspace.switch` (the switcher). Ctrl+Tab and Ctrl+` are read at
  the start of the frame so a focused editor does not type the Tab and a
  focused terminal does not send the keys to its shell. docs/KEYMAP.md
  has a new table; tests check the defaults clash with nothing, the doc
  lists every id, and drive each key through egui frames.
- **Screenshots (B4).** Demos `tabs` → `docs/screenshots/x15-tabs.png`
  (three consoles: `orders` pinned first with a green bar and no ×, a blue
  `prices`, a result in the pinned one), `tab-menu` →
  `docs/screenshots/x15-tab-menu.png` (the pinned tab's right-click menu,
  opened by a real secondary click the demo injects) and `explorer-rail` →
  `docs/screenshots/x15-explorer-rail.png` (the explorer folded to its
  rail). All read-only.
- **Databases shown per server source (C1).** The count badge beside a
  server source (PostgreSQL / MySQL saved without a database) is now a
  button: it opens a checklist of the databases from the last listing with
  Select all / None, Refresh, a search box past 8 databases and Save /
  Cancel. Save writes the choice to the source in workspace.toml as
  `databases = ["a", "b"]` (every database ticked writes no key, so a
  database created later shows too; files without the key show all, as
  before) and closes any opened database it hides, its consoles moving to
  the server, one Output line each. The explorer leaves hidden databases
  out and says "(N hidden)" after the badge (a click opens the same
  popup). MCP `list_sources` lists only the shown databases of a server
  source; `databases` counts them and a new `hidden` key says how many
  more the server has (`docs/MCP.md`). Tests: the filter round-trips
  through workspace.toml and an old file loads; the popup through egui
  frames (untick, Save, the open database closed, its console moved,
  "(2 hidden)", Select all drops the filter; Esc saves nothing); MCP
  listing with a filter. Demo `databases` →
  `docs/screenshots/x15-databases.png` (the PG* source as a server source
  showing `breakfast` only, popup open; the filter stays in memory).
- **Workspace chip (C2).** The top bar shows this window's workspace as a
  chip next to the logo. Its menu lists every workspace, the most recently
  opened first (this one ticked, "this window"): a click opens another one
  in a new window, the trailing button opens it here (a new window on it,
  this one closes); New workspace… (the existing window; an existing name
  opens that workspace), Rename <name>… (this window's workspace: consoles
  and workspace.toml are written first, the folder is renamed, the window
  title and the recent list follow; a taken or invalid name is said in the
  window; `default` keeps its name) and Open folder (the workspace's files
  in Finder / the file manager). The recent order lives in
  `~/.config/dbreak/recent-workspaces.json`, shared by all workspaces
  (each workspace has its own settings.json); a missing or broken file
  means no order. The command palette lists workspaces in the same order;
  `workspace.switch` (B3) opens that list. The window title is
  "DBreak — <workspace>", plain "DBreak" for `default`. Tests: create /
  rename / recent order on a temp config dir (taken, invalid, `default`,
  missing), and through egui frames the chip menu and Rename. Demo
  `workspaces` → `docs/screenshots/x15-workspaces.png` (four workspaces
  made under `$TMPDIR/dbreak-demo-ws`, never the real config dir; the menu
  opened by a real click the demo injects).
- **Fonts (C3).** Settings → Appearance has two family pickers. UI font:
  IBM Plex Sans (default), Inter, Source Sans 3, Geist, Anuphan, or Custom
  file…; Editor font (SQL editor, grid values, terminal, all code text):
  IBM Plex Mono (default), JetBrains Mono, JetBrains Mono Medium, Geist
  Mono, or Custom file…. New bundled files, all OFL 1.1 with their licence
  texts in `assets/fonts/` (about 1.2 MB): Geist Regular / SemiBold, Geist
  Mono Regular, JetBrains Mono Regular / Medium (subset to drop its
  Powerline private-use glyphs, which sat on two Phosphor icons the app
  uses), Anuphan Regular / SemiBold (upstream static files).
  Thai still comes from IBM Plex Sans Thai Looped, unless Anuphan is the UI
  font: then Anuphan draws Thai everywhere. Custom file… takes a .ttf /
  .otf path per slot (`~` allowed; settings.json `font_files.ui` /
  `font_files.mono`, the faces `appearance.ui_face` / `appearance.mono_face`
  = `custom`). The file is checked before egui sees it (it panics on a bad
  font): a file that is missing, not a font, or without Latin letters and
  digits leaves the default face in place, with a warning in Output and
  under the picker ("file not found; using IBM Plex Mono"). Fonts are now
  tracked per egui context instead of a process-wide static.
  `DBREAK_MONO_FONT=<id>` picks the editor face for one run, like
  `DBREAK_UI_FONT`. Older settings files load unchanged (no `mono_face` =
  IBM Plex Mono, no `font_files` = none). Tests: loading a font from a
  path and refusing bad ones, a custom file used and a missing one falling
  back, Thai from Anuphan only when it is the UI face, the private-use
  codepoints read from every bundled file, and through egui frames the
  pickers switching faces and a missing file's warning. Demo
  `settings-fonts` → `docs/screenshots/x15-settings-fonts.png` (UI Geist,
  editor JetBrains Mono, the editor font list open).

### X15 review fixes (R1–R17)

- **Session state survives (R1).** A console that has run `SET` (search
  path, role, variables, MySQL `autocommit`), `USE`, a temporary table,
  a named `PREPARE`, `DECLARE … WITH HOLD`, `LISTEN`, SQLite `ATTACH` or
  a setting `PRAGMA` is never idle-closed (closing it would drop that
  state). If such a session reconnects after a lost connection, Output
  says in red, with a toast, "Reconnected — session state (SET / temp
  tables) was lost, run them again" (`Response::Reconnected` gains
  `state_lost`). MySQL `set autocommit = 0` now counts as an open
  transaction. Tests: worker against the fake PostgreSQL server (`SET` →
  lost → warning; `SET ROLE` → never idle-closed) and SQLite
  (`create temp table scratch` → never idle-closed, the table still there).
- **Commit outcome unknown (R2).** A connection lost under the Commit
  button, a typed `COMMIT` / `END`, a committing submit or MySQL DDL now
  says "connection lost while committing — the commit may or may not have
  been applied; check before redoing the work" instead of "rolled back".
  Worker tests for the typed and the button commit.
- **Stricter retry (R3).** After a reconnect only plain reads run again
  (`sql::retry_safe`): no transaction control, `SET`, `NOTIFY`, `FETCH`,
  locking reads, `nextval` / `setval`, `pg_*` or any function outside a
  small list of aggregates and pure helpers. Tests: a table of SQL →
  retryable, `retry_copy` per request, a worker test that `nextval` is not
  sent again.
- **No work dropped by a close (R4–R6).** The connections popup's
  Disconnect on a data source row is off while a console of that source
  (or of one of its databases) is in a transaction, with the console named
  on hover. Saving a databases filter that hides an open database whose
  console has a transaction or staged grid edits asks first
  (`ConfirmWhat::HideDatabases`, "Hide and close" / Cancel back to the
  picker). Close others / Close to the right / Close all unpinned skip a
  console in a transaction, a tab with staged grid edits and the Settings
  tab with an unsaved theme edit, and say "N tabs kept: …". Tests through
  egui frames for each.
- **Explorer header and server rows fit (R7, R8, R11).** The explorer
  header lays its buttons out first (packed closer) and puts the table
  count in the title ("EXPLORER 17"), which ends in "…" on a narrow panel
  instead of being drawn over (`w::panel_header_count`). A source row
  draws its state dot, access and env / files badges first from the right;
  the "(N hidden)" hint of a server source shrinks to "N hidden" and then
  goes when the row is narrow (the count's tooltip still says how many are
  hidden), and the name is cut with "…" last. Test through frames in the
  default 270 px explorer. Re-shot `x15-tabs.png`, `x15-tab-menu.png`,
  `x15-explorer-rail.png`, `x15-connections.png` and `x15-databases.png`
  (now with the workspace chip in the top bar).
- **Idle timers through frames (R9, R10).** A frame test now runs the
  real eframe frame loop until an idle console connection closes on the
  limit `apply_session_timers()` hands it and an idle Assistant session
  closes on a `sweep_idle_sessions()` round. It found a real bug: a
  worker already waiting on the old limit (Settings 30 min) slept that
  long before it saw a shorter one; it now looks again at least every
  2 s (worker test `a_shorter_limit_applies_without_a_request`). A start
  test opens a temp workspace whose `layout.json` pins and colours tabs
  and whose `settings.json` picks a custom UI font file: both are in
  effect after the first frame (`DBreakApp::new_in`; the snippets file
  under the config root is read only when the app persists). The demo
  only items use `#[expect(dead_code, reason)]` instead of `allow`.
- **Safe workspace rename (R12, R13).** Each window writes its pid to
  the workspace folder's `.lock` (taken out at exit; a pid whose process
  is gone is stale). Rename… refuses, with a toast and the reason under
  the field, while another live DBreak window has that workspace open,
  and a folder of the new name, even an empty one, is a taken name.
  `recent-workspaces.json` is written to a temp file and renamed into
  place, so another window never reads half a list. Tests: a second
  process holding the lock (refused, then renamed once it exits, the lock
  moving along) through frames and in `dbreak-config`; a reader looping
  while another thread rewrites the list.
- **The connections popup never waits (R14, R15).** Disconnect on an
  Assistant or MCP session that is running a query answers at once
  (`Db::close_session` → `SessionClose::Busy`, `try_lock`) with "… is
  busy with a query, try again" under the popup's title and in Output (a
  toast would cover the popup's Disconnect buttons, both sit at the
  bottom right). While a query holds the sessions, `open_sessions` gives
  the list as last seen instead of none, so the popup rows and the status
  bar count no longer flicker. Tests: the backend with its pool held
  (answers within 100 ms, last list), and through frames a real slow
  SQLite query in the Assistant's session (row kept, note shown, closed
  once the query is done).

## X14 (9 Dec 2026)

Placeholders that look like placeholders, and pickers instead of free text.

- New theme role **`placeholder`**: the hint of an empty input is drawn in
  italics in this colour (it was `text_dim`, too close to a typed value;
  the value itself stays `text`). Every preset names it; a theme file
  without it gets one derived from `text_faint` (dimmed toward `bg` while it
  keeps 3.1:1 on `bg` / `surface` / `surface2`, 4.5:1 in high-contrast
  themes), and a VS Code import uses `input.placeholderForeground` when it
  reads. The theme editor checks it like the other pairs (`docs/THEMES.md`).
  Theme files written now carry the key; an older DBreak notes it as an
  unknown key and loads the theme. All 58 hints go through
  `widgets::hint` (a test greps the sources for a plain one).
- Structure tab: the column **type** is an editable combo of the engine's
  common types (PostgreSQL, MySQL, SQLite, DuckDB lists) — pick one or type
  any type (`varchar(40)`, `numeric(12,4)`, an extension type); the current
  type is highlighted when it is in the list, else the list says "custom".
- Structure tab, **new foreign key**: local columns (in order) → target
  table (this schema first, then the other schemas) → target columns (its
  primary key filled in) → ON DELETE / ON UPDATE combos with only the
  actions the engine accepts (MySQL: no SET DEFAULT; DuckDB: NO ACTION /
  RESTRICT). The `customer_id > customers.id` text form is kept under
  "type it instead" and gives the same DDL.
- Structure tab, **new index**: the table's columns picked in key order
  (numbered chips, remove to reorder), a method combo (PostgreSQL btree /
  hash / gin / gist / brin, MySQL BTREE / HASH; none for SQLite / DuckDB;
  the default adds no `using`), unique. Design indexes gain an optional
  `method` in `.design.json` (older files load unchanged).
- Same editable combo for the ERD Design pane's column type, the Export
  window's CSV delimiter (`,` `;` `|` `\t`) and "null as" (`NULL`, `null`,
  `\N`), and the Claude model in Settings → AI.
- Demo `structure-pickers` → `docs/screenshots/x14-structure-pickers.png`;
  `x12-source-errors.png` and `x12-source-browse.png` re-shot with the new
  placeholders.

## X13 (9 Dec 2026)

Explorer selection, keyboard and refresh (`docs/KEYMAP.md` → "Explorer").

- A click selects a row and gives the tree the keyboard focus; the row is
  drawn in the theme's selection colour (dimmer while the focus is
  elsewhere). Only the chevron opens or closes a node — a single click no
  longer expands it. Double-click: a table opens, a source that is not
  connected connects and opens, a routine shows its DDL (was: single click),
  other nodes open / close. Right-click selects the row, then shows its menu.
- Keyboard while the tree has the focus: ↑ / ↓, → (open / first child),
  ← (close / parent), Home / End, Enter (open), Esc (clear the filter, else
  the selection); typing a letter jumps to the filter box, ↓ there comes back.
  The selected row stays scrolled into view.
- New keymap area **Explorer**: `explorer.refresh` **Refresh selected**
  (cmd+R, F5): a source, database or schema reloads its schema; a table also
  reloads the page of every open tab of it (tabs with staged edits or a
  running query are kept and named in a toast). Every node menu has Refresh
  with its chord (replacing the source / schema "Reload"). F5 is shared with
  the grid's Reload page on purpose: the tree's focus decides.
- `explorer.collapse_all` **Collapse all** (cmd+shift+↑ and a header button)
  closes every node, also the ones open by default.
- `explorer.locate` **Locate** (cmd+shift+L, global) selects the active tab's
  table: opens its path, clears a filter that hides it, scrolls it into view.
  A crosshair toggle in the header, **Follow the active tab**, does it on every
  tab switch; without it switching tabs leaves the selection alone. Opening a
  table from anywhere (explorer, palette, ERD, a foreign-key jump…) selects it.
- The open nodes, the selection, the Follow toggle and Collapse all are kept
  per workspace in `layout.json` under a new `explorer` key (only written when
  there is something to keep; older versions ignore it, older files load
  unchanged). Sources restored open do not connect at start: they show
  "not connected" with a **Connect** button. The same applies after
  Disconnect, so an open node no longer reconnects right away.
- Demo `explorer-selection` → `docs/screenshots/x13-explorer-selection.png`.

## X12 (8 Dec 2026)

Server-level connect, part A: inline validation in the connection editor.

- The connection editor shows a field's error in place (red border + a short
  message under it) once you leave the field after editing it, or after the
  first Save / Save & connect / Test connection click; nothing is red when
  the window opens.
- Save and Test connection with errors do nothing but show every error and
  put the keyboard focus on the first failing field; the buttons stay enabled.
  Test connection runs the same checks as Save (before X12 it reported a
  "settings" stage with the first error only).
- New checks: empty host, empty user, a port outside 1–65535 (was: any
  number), an SSH port outside 1–65535, a missing key file for the built-in
  SSH client, a SQLite / DuckDB file that does not exist (`:memory:` and a
  DuckDB "Create new…" path are fine; that one needs its folder), missing data
  files of an "Open data file" source (now listed in the editor).
- The database name is no longer treated as required for PostgreSQL / MySQL
  (it never was enforced; part B lets an empty database browse the server).
- Host and user are saved trimmed.
- Demo `source-errors` → `docs/screenshots/x12-source-errors.png`.

Part B: connect without choosing a database (PostgreSQL, MySQL).

- Leave the database empty and the source is a **server source**: the
  explorer lists the server's databases under it (with their count), and
  opening one shows its schemas and tables as a source of its own
  (`name / db`), with its own session. Consoles, ERD, Compare, Structure,
  Export and the MCP tools work on it like on any source; New console on a
  database row opens it with a console bound to it.
- A database of a server source takes every setting from its server
  (group, access mode / prod guard, AI privacy, password and how it is
  kept); Edit server… opens the server's settings, Close database closes
  it. Changing the server's connection or deleting it closes its
  databases (their consoles move to the server).
- PostgreSQL logs a server source in to `postgres`, then `template1`, then
  the database named like the user (as `psql` does) when one does not exist
  or may not be connected to; the log says which ("(via postgres)").
  Templates and databases that refuse connections are not listed. MySQL
  lists every schema but `information_schema`, `performance_schema`,
  `mysql` and `sys`.
- Test connection of a server source reports the database count and the
  maintenance database it used (`auth` stage).
- A console bound to a database of a server source keeps that binding in
  workspace.toml (`<source id>/<database>`; an older DBreak binds it to the
  active source instead).
- The connection editor says "leave empty to browse every database on the
  server" under Database.
- Row labels in the connection editor stay level with their field when an
  error or hint makes the row taller (they sat in the vertical middle).
- Fixed: a MySQL source without a database crashed its session at the
  schema load (`select database()` returned NULL).
- Demo `server-source` → `docs/screenshots/x12-server-source.png`.

Part C: follow-ups after the owner's test (9 Dec 2026).

- Headless `dbreak --mcp` sees the databases of a server source:
  `list_sources` marks the server (`"server": true`, `databases` count or
  `databases_error`) and lists one entry per database (`<server> / <db>`,
  `id` `<server id>/<db>`, `parent`); every tool takes such a name or id
  and connects to that database with the server's settings and password,
  lazily, one session per database for the life of the process. Every
  entry gains `id` and `server` (no field renamed or removed);
  `docs/MCP.md` → "Server sources".
- A database dropped on the server while it is open in the explorer is
  closed when the server lists its databases again (Reload, reconnect):
  its consoles move to the server and Output says "database <db> is gone
  on the server".
- **Browse…** beside the Database field (PostgreSQL, MySQL): connects with
  the values in the form (password command, SSH tunnel, the typed or the
  stored password; the database typed is ignored), lists the server's
  databases in a small list under the field (a filter box above 8) and
  fills the field on click. It checks host, port, user, password command
  and the SSH fields first (inline, the first one focused); a failure is
  said under the field. Runs in the background with a spinner.
- A connection URL that does not parse is said under the URL line (red
  border + message) instead of in the note.
- A name another source already has (trimmed, any case) is a yellow
  warning under Name; Save still works.
- The connection editor's form scrolls when the window is too short for it
  (URL line and buttons stay); Save / Test scroll to the first failing
  field.
- Demo `source-browse` (Edit of the PG* source, database cleared, Browse…
  against the demo server, read-only) → `docs/screenshots/x12-source-browse.png`;
  `x12-source-errors.png` re-shot with the URL error and the name warning.

## Review fixes (8 Dec 2026)

Fixes for rows of `docs/REVIEW-FULL.md` (status column there).

- **S1** `dbreak --mcp` reads no password at start: a Save-mode source asks
  the keychain on its first connect (`DbBackend::with_password_lookup`).
- **S9** headless MCP logs through `tracing` on stderr; `--mcp` shows
  `dbreak_mcp` info (start line, one line per call) by default.
- **S23** `McpEndpoint`'s Debug output hides the per-run bearer.
- **W1** Codex runs with `--ignore-user-config` (the user's own
  `mcp_servers` never load; login still found in `CODEX_HOME`, Codex uses
  its default model). Copilot hides every built-in tool, denies every
  built-in permission kind and allows only the `dbreak` server; the user's
  own Copilot servers may start but none of their tools is allowed
  (`docs/ASSISTANT.md` says exactly what each CLI gets).
- **W2** *Share sample rows* now also gates the agent: off (the default),
  the Assistant's `run_query` sends column names + row count only, for
  every provider including the agent CLIs; rows stay in the tool card.
- **W3** `docs/SECRETS.md`: new sources start as Ask; `keychain` is the
  value for a missing field in older files.
- **W4** Connection import refuses a file named `credentials-config.json`
  (any case) before opening it, even when picked by hand.
- **C2** Commit preview: kept the per-source skip setting, but the rule is
  one tested function and prod never skips.
- **C3** `docs/ASSISTANT.md` lists the agent CLI environment exactly.
- **P4** README status (X0–X11), agent-CLI providers and the
  `--features duckdb` note; CLAUDE.md / PLAN.md: DuckDB is opt-in.
- **W5** README: clean-room rebuild from using DataGrip and its public docs;
  no JetBrains code or bytecode read.
- **S21** Split by reason to change, behaviour and egui ids unchanged:
  `views/results/` (`mod.rs` entry + glue, `bar.rs` toolbar, `body.rs`
  per view mode, `paging.rs`, `actions.rs`), the connection editor as
  sections under `views/sources/` (`editor.rs`, `password.rs`, `ssh.rs`,
  `test.rs`), `console_view` as toolbar / editor keys / editor area /
  panels / completion methods, and `DBreakApp` fields grouped into
  `history`, `values`, `erd`, `term`, `dialogs` (`state/groups.rs`).
- **P2** ERD `Export → PlantUML…` (also in ⋯ on narrow leaves): pure
  `dbreak-erd::erd::plantuml` writes `@startuml` … `@enduml` with one
  `entity "schema.table"` per table in a `package` per schema (PK columns
  above `--`, `*` = NOT NULL, `<<PK>>` / `<<FK>>` / `<<unique>>`) and one
  crow's-foot line per FK (`}o--||`, `}|--||`, `|o--||`, `}o--o|`, N:M
  for a collapsed junction); tested on the shop fixture.
- **P3** VS Code theme import follows a theme's `include` one level
  (`theme::vscode::import_file`): relative to the theme file, only inside
  its folder, never the network; the including file's colours win; a
  missing / unreadable / out-of-folder include is noted in Output and the
  import goes on without it. Fixtures `include-top-color-theme.json` +
  `include-base.json`; `docs/THEMES.md` says exactly what is followed.
- **S5** Assistant Send is `Cmd::AssistantSend` (new keymap area
  Assistant, ⌘↵ / Ctrl+↵), rebindable in the Keymap window.
- **S6** New theme role `on_danger` (text on the danger fill) in all 11
  presets, the VS Code import and user theme files (derived from `danger`
  when missing; checked at AA). Source colour swatches come from
  `workspace::SWATCHES`; the "no colour" grey is `text_faint`. On
  dbreak-dark the destructive button text is now dark instead of white.
- **S7** Dropped errors are logged (`LogErr` / `tracing::debug!`); each
  ignorable channel send says why.
- **S8 / S16 / P1** One tokio runtime for the process
  (`dbreak_driver::runtime()`, 4 workers): AI jobs get its `Handle`, the
  MCP stdio and HTTP servers run on it (HTTP stop cancels the sessions and
  aborts the connections). AI job threads share one helper and go
  through `logging::spawn`, as do proposal writes.
- **S2** Library crates return `thiserror` types (`CoreError`,
  `ConfigError`, `DriverError`, `ErdError`, `AiError`, `McpError`,
  `UiError`); messages are unchanged. Test connection keeps the
  `DriverError`.
- **S3** Toolbar row signatures are values only: the console row names its
  source by index, the Assistant header by the model label's length, and
  its levels are a named constant. `fit::digits` is shared by every row.
- **S4** The last hand-collapsed toolbar rows go through `fit::row`: the
  ERD toolbar in both modes (`ErdBar`: count and file-button labels, then
  Columns / N:M / Re-layout, labels, zoom and undo, the view switch, and
  at last the source picker and Export move into ⋯; the fixed 1180 px
  threshold is gone), the migration timeline bar (`TimelineBar`: summary,
  short `k/n` label, First / HEAD into ⋯), Find in result, and the
  `Data | Structure` rows. At a ~350 px ERD leaf the row stays on one line
  (new demo `narrow-erd` → `x11-narrow-erd.png`).
- **S17** The confirmation dialog and the commit preview share one source
  header (`SourceHeader`: engine icon, name in the source colour, label);
  a source deleted meanwhile shows no header.
- **S19** No `too_many_arguments` exceptions left: the ERD canvas painters,
  grid parts and header cells, JSON tree, terminal grid, ERD layout,
  schema compare and `dialog::popover` take small context structs.
- **S22** `Design::table_named` / `table_named_mut` replace the repeated
  name lookups; `new_design` returns the new design, so the Design demos
  no longer reach back through the view.
- **S10** One Thai-safe clipping module, `dbreak_core::text` (`clip`,
  `clip_with`, `clip_chars`, `one_line`, `with_commas`); the eight private
  `clip` copies that could cut a Thai tone mark off its consonant are gone.
- **S11** `dbreak_config::workspace::env_sources()` parses PG* /
  `DBREAK_SQLITE` / `DBREAK_MYSQL` once for the app and `dbreak --mcp`
  (same ids, names, unsaved sources, passwords in memory). `--mcp` now also
  logs a warning for a `DBREAK_MYSQL` URL it cannot parse.
- **S12** `dbreak_config::settings` owns the `settings.json` schema,
  defaults and load / save; the app's `Settings` flattens it in (the file is
  still one JSON object, unknown keys ignored). `--mcp` reads
  `ssh.use_control_master` through the same schema: a file the app cannot
  read (for example one without `theme`) now gives the default there too.
- **S13** `ConstraintKind` and `RoutineKind` enums in the core model replace
  the catalog letters / words compared as strings; exclusion constraints
  now get their `EX` badge in the explorer too (the ERD pane already had
  it), and MCP `describe_table` calls them `exclusion`.
- **S14** The command palette takes keymap commands' labels and keys from
  `km::DEFS` (`palette_label`, `Def::in_palette` for the two rows whose
  palette text differs); visible labels unchanged and pinned by a test.
- **S15** One `CliSpec` row per agent CLI (`SPECS`) instead of nine
  `match CliKind` blocks; `mcp_servers` writes the MCP server entry for
  Claude Code, Copilot and Gemini (same JSON).
- **S18** One `dbreak_config::env::expand_home` (leading `~/` only) for
  system ssh, the russh tunnel, SQLite and DuckDB.
- **S20** Unused parameters removed instead of `let _ = x;`;
  `agent_cli::parse_all` is test-only and `agent_cli::fixture` sits behind
  the new `dbreak-ai/demo` feature (on with `dbreak`'s `demo`).
- **S23** `test_connection` returns `ConnTest { version, connect_ms,
  ping_ms }`; `csrc` is now `console_source`; `views/editors.rs` is
  `views/cell_editors.rs` (module `cell_editors`), apart from the console's
  `editor.rs`.

### Whole-project review (7 Dec 2026)

- `docs/REVIEW-FULL.md`: two-axis review (Standards / Spec) of the whole
  tree at `51bf55b`: 9 hard standard violations, 14 smells, 12 spec
  findings, all open, plus the release-readiness notes.

### X11 — responsive dock leaf toolbars + top-bar Assistant toggle (7 Dec 2026)

#### Changed
- Toolbar rows inside a dock leaf now fit the leaf down to about 360 px
  and are clipped to it (`dbreak-ui` `ui::fit::row`): each row measures
  its left and right groups per *collapse level* (kept in the egui
  context, shared by rows of the same content), picks the first level
  that fits, and only wraps its right group onto a second row when even
  the last level does not fit. A level that does not fit is re-laid out
  unseen in the same frame (`request_discard`). Wide leaves look exactly
  as before.
- Results toolbar, collapse order: view-switch labels → chips shortened
  (`ⓘ LIMIT n`, paging note hidden) → toggle labels off, chips icon-only,
  timer + status into ⋯ → Columns / Export into ⋯ → view switch into ⋯ →
  Reload / Find / Filter row / Revert / Preview into ⋯ → wrap. "LIMIT n
  added by DBreak" stays one click away on the chip (with the statement
  sent and Copy).
- Console toolbar, collapse order: key hints → `?` → chip words →
  button labels (Auto/Manual becomes one flip button) → New console,
  notebook, Edit and Explain analyze into ⋯ → Explain into ⋯ (narrower
  source picker) → wrap the source picker + chips onto row 2.
- Pager: estimate → page n of m → count → chip labels → captions → Fetch
  more label → go-to row and rows-per-page into a ⋯ popup → first / last
  → "of N" (into the range tooltip). Filter bar, Find in page and the
  Structure tab toolbar shrink their inputs / labels to the leaf.
- Assistant panel header, footer note, tool cards and usage line stay
  inside the panel at any width; the status bar drops its right-hand
  notes (and moves the connection string into a tooltip) when narrow.
- The Assistant toggle moved from the activity bar to the top bar, next
  to the theme switch (sparkle icon; turning it on focuses the input).
  ⌘⇧I, the palette entry and the right-hand docking are unchanged.

#### Added
- Demos `narrow` (1100×700, results inline, Assistant open) and
  `narrow-table` (900×650, table + filter bar + Assistant) →
  `x11-narrow-console.png`, `x11-narrow-900.png`.
- Unit tests for the level picker and the per-toolbar level tables.

### X10 — Assistant on your subscription through an agent CLI (7 Dec 2026)

#### Added
- Provider **Agent CLI** (`"agent-cli"`): the Assistant drives the official
  CLI you installed and logged in to — Claude Code, Codex CLI, GitHub
  Copilot CLI (best effort, untested) or Gemini CLI (**off by default**,
  opt-in with a warning). DBreak never reads, stores or forwards the CLI's
  login and never sets `ANTHROPIC_API_KEY` / `CLAUDE_CODE_OAUTH_TOKEN` /
  `OPENAI_API_KEY` / `GH_TOKEN` / `GEMINI_API_KEY`.
- Per-run MCP server (`HttpServer::start_agent`): 127.0.0.1, random port,
  random bearer, only the agent tools bound to the console's source, so
  AI privacy, access modes, read-only sessions and `propose_change` apply
  as with the built-in providers; full tool outputs reach the chat cards;
  it stops when the answer ends.
- Process runner: minimal environment, own process group, Stop / timeout
  kill the group, private run folder removed afterwards, stderr tail with
  secret-looking lines removed. Detection on `PATH` + common folders +
  override; login status without starting a login.
- Settings → AI: CLI picker, status line, **Log in in Terminal** (types
  the login command, does not run it), program path, timeout, Gemini
  switch + warning, policy note per CLI.
- Demos `assistant-cli`, `settings-ai-cli` (fake CLI scripts replaying
  `dbreak-ai/tests/fixtures/`) → `x10-assistant-cli.png`,
  `x10-settings-ai-cli.png`. Docs: `docs/ASSISTANT.md` → "Using your
  subscription via an agent CLI".

#### Verified
- Real Claude Code run (demo PG, `schema_only`, "list the tables"): one
  `list_tables` call through the per-run server, 7.3 s. Real Codex run: the
  pipeline worked; the account refused the model in Codex's own config.
  Copilot / Gemini: fixtures and fake-CLI tests only.
- Tests 625 → 653 (+ 25 ignored).

### Cleanup round after the X8 – X9 review (7 Dec 2026)

Three bugs the owner hit, the 16 review findings left open
(`docs/REVIEW-X9.md`: all 39 now fixed) and four PLAN follow-ups.

#### Fixed (owner's hand test)
- Grid: **Revert all** crashed the app (`index out of bounds: the len is 0
  but the index is 0` in the cell painter): the view order was taken before
  the toolbar reverted the staged inserts, so the same frame drew a row that
  no longer existed. The order is taken after the toolbar now, and Revert
  all clears every row-bound state (selection, editor, viewer, record
  edit, preview) that pointed past the page.
- Grid: two-finger (trackpad) scrolling overshot the first / last row and
  column and bounced back; egui's rubber band is off for the grid and the
  offset is clamped to the content.
- Find in page / WHERE box: the placeholder and text sat high in the line;
  single-line inputs centre their text (`bare_input`, `INPUT_H`). New demo
  `find-in-result` → `c1-find-in-result.png`.

#### Fixed (review findings)
- Secrets: a password command runs in its own process group and a timeout
  kills the whole group (#24); Windows uses `cmd /C` with `raw_arg` (#25,
  not run on Windows); `'%HOST%'` in single quotes is refused with a hint
  (#26); `SSH_AUTH_SOCK`, `GNUPGHOME`, `XDG_RUNTIME_DIR`,
  `PASSWORD_STORE_DIR` reach the command, a failed write during unlock
  keeps the queue, the master-password prompt is zeroized (#33); two app
  instances merge their `secrets.enc` writes under a lock file (#34).
- Grid: after a partial submit a PostgreSQL row without a primary key asks
  for a reload before it can be edited again (its `ctid` changed) (#27); a
  failed submit inside a transaction rolls back to `SAVEPOINT
  dbreak_submit` and keeps the transaction (#36).
- SQLite keyset on a typeless key uses number literals (#28); DuckDB `copy
  … to 'file'` is a write whatever words follow (#29); a DuckDB instance is
  dropped from the registry when its first clone fails (#30); PostgreSQL
  `E'\''` strings split and classify correctly (#37).
- AI privacy `schema_only`: no row count and no `truncated` flag in
  `run_query` results, and no column names for a `PIVOT` (#31). The token
  budget is checked against the next request before it is sent (#7).
- Proposals: Apply runs exactly the statements the confirmation showed
  (#32). OpenAI-compatible streams that repeat the tool name keep it once
  (#35).
- Tests: a live test without its `DBREAK_TEST_*` prints `SKIPPED: …`;
  `cargo xtask live` sets `DBREAK_LIVE=1`, under which it fails (#38).
- System ssh: a forward handed to a ControlMaster gets a second to start
  listening (a flaky test).

#### Changed
- `dbreak --mcp` reads `ssh.use_control_master` from the workspace's
  `settings.json`.
- `dbreak-driver` has its own `DriverError` (thiserror) instead of anyhow;
  demo runs walk a `DemoStep` enum instead of a bare `u8`; the app can be
  built in memory on any egui context (`new_with`), used by a kittest of the
  whole Settings tab.

### Review round: X8 – X9 (7 Dec 2026)

#### Fixed (follow-up, owner decisions on #22 / #23)
- System ssh: when ssh cannot bind the local forward port (another program
  took it between the probe and ssh), DBreak retries on a new free port, 3
  attempts in all; other ssh failures are not retried (#22).
- System ssh and `ControlMaster`: tunnels pass `-o ControlMaster=no` (DBreak
  never starts a master that `ControlPersist` keeps alive); a master the user
  already runs is used, and on disconnect `ssh -O cancel -L …` removes
  DBreak's forward from it before the child is killed (#23). A tunnel whose
  forward was handed to a running master (ssh exits 0) now counts as up
  instead of failing with "ssh exited without a message".

#### Added
- Settings → SSH: "Use an SSH ControlMaster that is already running"
  (`ssh.use_control_master` in `settings.json`, default on; off adds
  `-o ControlPath=none`). `docs/SSH.md` → ControlMaster.
- Live test `ssh_control_master_live` (throwaway sshd + temp `-F` config).

#### Changed
- DuckDB is no longer a default feature of the app (owner decision after the
  review: release binary 61 → 126 MB). Build with `--features duckdb` or
  `cargo xtask dist --duckdb` to include it; the engine itself is unchanged.

A cold review of X8 – X9; 39 findings, 21 fixed, the rest listed with a
suggested fix in `docs/REVIEW-X9.md`.

Security / privacy fixed:
* MCP / agent: a source's AI privacy is found ignoring case, as the backend
  finds the source (`PROD` no longer skips `nothing` / `schema_only`);
  `schema://` resources go through the privacy gate; a privacy or access
  change rebuilds the agent's read-only session and restarts the in-app
  MCP server.
* MCP read-only: PostgreSQL `default_transaction_read_only` is set again
  before every query; `set_config`, MySQL `/*! */`, file-reading functions
  (`read_text`, `read_csv`, `load_file`, `pg_read_file`, `lo_import`, …) and
  DuckDB `FROM 'path'` are refused.
* `schema_only` hides values quoted in database errors; the chat context
  drops the last error under `nothing`.
* AI streams: tool-call index ≤ 256; one tool result sent to the model ≤
  32,000 characters. Proposal files whose id is not a plain name are
  ignored.
* Access modes: statements that turn the read-only guard off are DML;
  `pragma x(v)` is a setter; MySQL `/*!NNNNN */` bodies and `\'` escapes are
  classified as MySQL runs them.
* Password command: stderr lines naming a secret are hidden. `secrets.enc`:
  KDF parameters bounded before use; unique temp file with `create_new`.

Data fixed:
* Explorer keyset Fetch more parenthesises the filter (`a or b` re-read
  rows).
* The stream-cut savepoint is taken only for statements that return rows
  (`rollback to savepoint` in a user transaction aborted it).
* After a partial submit, Fetch more reloads from the top.
* SQLite file sources: closing a write window inside a transaction uses
  `pragma query_only` instead of reopening (lost uncommitted work).
* NaN sorts with `total_cmp`; JDBC MySQL SSL keys import correctly.
* Shot `v5-mysql` renders again (its console text named a PostgreSQL
  table).

Verification: `cargo xtask check` 600 passed / 23 ignored (was 587 / 22),
`crate-graph` and `cargo deny` ok; `cargo xtask live` sqlite 1, duckdb 1,
pg 7, mysql 4 passed; all shots render; `cargo xtask bench --debug` bytes
per row 45 / 53 B as before; release binary 120.1 MB (61.3 MB at X9 (2),
growth likely DuckDB from X9 (3)). Details in `docs/REVIEW-X9.md`.

### X9 (4): AI (7 Dec 2026)

Invariant: AI never executes writes; only a click in the app applies. `docs/ASSISTANT.md`,
`docs/MCP.md`.

Added:
- **Agent loop** in the Assistant: the model reads through the MCP tools (`list_tables`,
  `describe_table`, `run_query`, `explain`, `get_erd`, `propose_change`) bound to the console's
  source, on a separate read-only session. Max rounds (8) and a token budget (80,000) per
  question, a Stop button, and a tool card in the chat for every call. Providers without tool
  calling answer as a plain chat.
- **MCP `propose_change` / `get_proposal`**: DDL / DML are queued, never run. The
  **Proposed changes** window (toast, status-bar badge, palette, tool-card button) shows Pending
  DDL and DML with "≈ N rows (EXPLAIN)", and Apply goes through the access mode, the prod guard
  and the confirmation. Proposals are JSON files in `<workspace>/proposals/`, shared by
  `dbreak --mcp` and the app.
- **AI privacy per data source** (`[source.ai] privacy`): `schema_and_samples`, `schema_only`
  (default for prod: `run_query` results reach the model without rows) or `nothing` (every tool
  refused, no schema in context). Enforced at the tool boundary for the agent and both MCP
  transports. Source editor and Settings → AI.
- **Inline edit (⌘I)** in the console: a prompt above the caret for the selection or the
  current statement, a line diff, Accept / Reject / Edit. Nothing runs. The chat moved to ⌘⇧I.
- **Suggest indexes** in the explain plan view: strict JSON suggestions, pre-checked against the
  schema (single `CREATE INDEX`, table and columns exist, not covered by an existing index or
  key, no duplicates); kept ones go to Pending DDL as a proposal.
- **Semantic layer**: database comments plus `semantics.toml` (table / column descriptions and a
  glossary, the file wins) sent after the schema within the context budget. Explorer → Describe
  for AI….
- **OpenAI-compatible provider**: any `/v1/chat/completions` server (streaming, usage, tool
  calls by index, `tool_call_id` results); tools switch off by themselves on a 400 about tools.
  Key in the secret store as `ai-openai-compatible-api-key`.
- Demo modes `assistant-tools`, `proposal-preview`, `assistant-inline`, `index-advice`,
  `settings-privacy` and their screenshots.

### X9 (3): engines and connections (7 Dec 2026)

Added:
- **System ssh** tunnel mode (`ssh.mode = "system"`, the default for new sources when `ssh` is
  on PATH). It runs `ssh -N -L … -o BatchMode=yes -o ExitOnForwardFailure=yes`, so
  `~/.ssh/config` aliases, ProxyJump, the agent and hardware keys work. The child is killed on
  disconnect, on app exit and on panic. Failures explain the fix (`ssh-add`, accept the host key …).
  Saved sources keep the built-in client. `docs/SSH.md`.
- **DuckDB** engine (feature `duckdb`, bundled, on by default in the app): `.duckdb` files and
  `:memory:`, explorer, console, stream cut, cancel, export, JSON plans in the plan tab.
- **Open data file**: CSV / TSV / Parquet / JSON (Excel when DuckDB's excel extension is
  already installed) become views of an unsaved in-memory DuckDB source. Open them from the
  palette, the explorer header button, or by dropping files on the explorer.
- **Conformance spec** `crates/dbreak-driver/tests/conformance.rs`: 15 capabilities per engine,
  unsupported ones printed as `SKIP <reason>`. `cargo xtask live` starts the demo databases and
  runs one engine at a time. The CI `live` job runs PostgreSQL 16 and MySQL 8 service containers.
- **Test connection** shows each stage with its time: password → tunnel → tcp → auth →
  read-only session.
- Status bar: "via ssh (system)" / "(built-in)".
- `docs/ENGINES.md`: engine matrix, conformance table, DuckDB notes, SQL Server (tiberius)
  evaluation.
- Demos `source-ssh`, `duckdb-file` → `x9-source-ssh.png`, `x9-duckdb-file.png`.

Fixed:
- `dbreak-driver` built with a single engine feature (CI `driver-features`) failed to compile.


### X9 (2) — speed (7 Dec 2026)

Added:
- Packed row store (`dbreak-core/src/rows.rs`): result rows in 4,096-row chunks with one lane per
  column; integers, floats and timestamps that print back exactly are stored typed, other values
  as text in one byte buffer with offsets, NULL as a bitmap. 45–53 B per row (100k / 1M rows)
  instead of one `String` per cell; cells are read as borrowed text.
- Keyset Fetch more: an explorer table sorted by its primary key fetches the next page after the
  last loaded key (`Dialect::keyset_after`) instead of `OFFSET`; other pages show "OFFSET n" with
  its cost.
- An open console result is closed after 5 minutes unread (Settings → Editor → Close open result:
  1 / 5 / 15 / 60 min or never); the log says so and Fetch more re-runs the statement.
- `cargo xtask bench` prints the `BENCHMARKS.md` table; bench switches `DBREAK_BENCH_ORDER`,
  `DBREAK_BENCH_FIND`, `DBREAK_BENCH_STARTUP`.

Changed:
- PostgreSQL inside a transaction: a cut read gets `SAVEPOINT dbreak_cut` first, so closing it
  cancels and rolls back to the savepoint (~40 ms for a 10M-row read) instead of reading every
  remaining row.
- The results view no longer clones the whole page every frame; display order and Find matches
  are cached. 1M rows via Fetch more: 99 s → 11 s (OFFSET) / 3.3 s (keyset); 100k console rows:
  15.2 s → 0.34 s; RSS at 1M rows 1.52 GB → 0.70 GB; Find open at 100k rows 51 → 0.5 ms per frame.
- Theme presets are parsed one at a time on demand; only the newest 500 history lines are decoded.
- dist builds dependencies at `opt-level = "s"` (ours and egui at 3): 35.2 → 31.0 MB, same frame
  time. Release no longer links std's debug info (63.8 → 61.3 MB).

### X9 — data safety, part 1 (7 Dec 2026)

Added:
- Invariant: DBreak never rewrites the user's SQL silently (`ARCHITECTURE.md`); audit of every
  place a statement is built or changed in `docs/SAFETY.md`.
- Row limit by stream cut: console statements are sent byte for byte and DBreak stops reading
  after the page; "showing first N rows · more available"; Fetch more continues the same cursor.
  Closing the cursor is transaction-aware (PostgreSQL cancel outside a transaction / drain inside,
  MySQL `KILL QUERY` from a second connection, SQLite stops stepping).
- Cancel button in the console toolbar; the log says what cancel means for the session state.
- Access mode per data source: read-only / read-write / full (`access` in workspace.toml, migrated
  from `read_only` + group on load; prod defaults to read-only), statement classifier
  read / lock / DML / DDL + destructive across PostgreSQL, MySQL and SQLite; status bar + explorer
  badges; 3-way control in Settings → Data sources and the source editor.
- Commit preview before every grid Submit: each statement with the rows it must affect, a
  checkbox per statement (unchecked edits stay staged), Copy all. Skippable only for full-access,
  non-prod sources.
- Whole-result export asks first ("Export about N rows (≈ size)?", engine EXPLAIN estimate),
  writes `<name>.partial` and renames when complete, removes it on cancel or error; progress and
  Cancel in the status bar.
- MCP `run_query` streams too and returns `applied_limit` + `limit_method`; `list_sources` reports
  `access`.
- Demo modes `commit-preview`, `access-modes`, `export-ask`, `more-available` → `x9-*.png`.

Changed:
- Tables without a primary key or row id refuse grid edits (matching on every column is gone).
- MySQL sessions set `net_write_timeout = 3600` so an open cursor survives a slow reader.

### X8 — secrets, connection import, benchmarks (7 Dec 2026)

Added:
- Password command: a fourth password mode (`password_mode = { command = { cmd = "…" } }`) that
  runs `sh -c` (Windows `cmd /C`) on every connect, 30 s limit, first stdout line = password,
  never stored; `%HOSTNAME%` `%PORT%` `%USERNAME%` `%DATABASE%` passed as env vars (no shell
  injection), minimal child environment; errors with the stderr tail in Problems; a Test button
  that only says `ok (n chars)`. RDS IAM example in `docs/SECRETS.md`.
- Import connections from DataGrip (`dataSources.xml` + local + `sshConfigs.xml`), DBeaver
  (`data-sources.json` only) and TablePlus (XML plist / JSON): Settings → Data sources → Import
  from…, preview with checkboxes and "already exists". Never passwords: every imported source
  is **Ask**; DBeaver's `credentials-config.json` is never opened.
- Master-password file `~/.config/dbreak/secrets.enc` (Argon2id + XChaCha20-Poly1305, versioned
  62-byte header as AAD, 0600, atomic rename) when the keychain is unavailable or forced in
  Settings → Security (`security.toml`); asked once per session, no-recovery note on create,
  Lock now.
- Settings pages Data sources and Security.
- "LIMIT n added by DBreak" label on explorer-table results; click shows the statement sent.
- AccessKit on (eframe `accesskit` feature); `cargo xtask shots` unchanged.
- `cargo xtask dist [--bin <path>]` makes `DBreak.app`, `.zip` and `.dmg` on macOS (`.tar.gz`
  elsewhere) with SHA-256; Homebrew cask template `packaging/homebrew/dbreak.rb` (not published).
- Bench switches `DBREAK_EXIT_AFTER_FIRST_FRAME`, `DBREAK_BENCH_TABLE|PAGE|FETCH|FRAMES` and
  `BENCHMARKS.md` (debug + release).
- `docs/SECRETS.md`; developer switches moved from `README.md` to `CONTRIBUTING.md`.

Changed:
- `PasswordMode` is no longer `Copy` (the command variant holds a string); saved files are
  unchanged for the existing three modes.

### X7 — code structure: workspace crates (7 Dec 2026)

Changed (no behaviour or look changes; all 83 demo shots retaken and compared):
- The code is a Cargo workspace of 9 crates + `xtask`: `dbreak-core` (pure logic),
  `dbreak-config` (env, keychain, workspace / history files), `dbreak-driver` (sessions; cargo
  features `postgres` `mysql` `sqlite` `ssh`), `dbreak-erd` (ERD without UI, emath / ecolor only),
  `dbreak-ai`, `dbreak-mcp`, `dbreak-term`, `dbreak-ui` (design system, theme engine, keymap, SQL
  highlighting, ERD canvas) and the `dbreak` binary. `cargo xtask crate-graph` checks the layering
  rules (core without egui / tokio / network; only `dbreak-ui` and the binary on egui).
- Import cycles broken first: `model/` + `dialect/` in core, `From<TypeKind> for view::Kind`,
  keywords in the dialects, the export directory passed in.
- `app/mod.rs` (6,495 lines) split into `state/` (console, result tabs, grid edits + DML),
  `action.rs` + `commands.rs` (console / chain-error actions, `apply_result`), `responses.rs`,
  `views/` (one file per window or panel) and `demo/`; `mod.rs` is 1,328 lines.
- Demo / screenshot code is behind the `demo` cargo feature (default on); unknown `DBREAK_DEMO`
  modes are reported in Output, and a test keeps the mode list in step with `cargo xtask shots`.
- The keymap is no longer a global: it lives in the egui context (`keymap::of` / `install` /
  `take` / `label` / `hint`).
- History is append-only (`history.jsonl` gets one line per run, compacted on exit) instead of
  rewriting the file after every statement.
- Database sessions share one tokio runtime (`dbreak_driver::runtime()`) instead of one per session,
  per cancel and per Test connection.
- `thiserror` errors in `dbreak-term` (`SpawnError`) and `dbreak-config` (`ConfigError`).

Added:
- `cargo xtask dist` (profile `dist`: fat LTO, one codegen unit, stripped → `target/dist/`) and
  `cargo xtask crate-graph`; `cargo xtask shots --debug | --bin <path> | --timeout <s>`.
- CI: driver feature matrix, `dbreak --no-default-features` (no demo), crate-graph step; the draft
  release workflow uploads the dist binary.
- UI tests with `egui_kittest` 0.38 (AccessKit queries, no image snapshots): keymap per context,
  modal dialog, segmented control (Settings), data grid select + header sort.

### X6b — owner's hands-on fixes (6 Dec 2026)
- Table tabs: the `Data | Structure` switch no longer takes a row of its
  own. It is a compact icon + label toggle at the left of the toolbar row
  (before Reload); the Structure side draws the same toggle at the same
  spot in its own toolbar row. The labels of the Grid / Record /
  Transposed / Chart switch now drop to icons only when the labelled group
  does not fit beside the left group (was: by toolbar width, which pushed
  the More menu out at 1280 px).
- Pager: a fixed 34 px strip of its own (surface fill, border above and
  below) that ends 4 px above the editor-area / tool-window split, which is
  now a visible 5 px handle (was a 1 px line the pager sat on). When space
  runs short its parts give up room in a fixed order (row estimate, `page n
  of m`, the count label, chip labels, the `rows per page` / `go to`
  captions, Fetch more's label) and both sides are clipped to their own
  rects, so nothing overlaps at 1180 px and above (`table::pager_fit`,
  tested). `DBREAK_WINDOW=WxH` sets the first window size (layout checks).
- UI font: Settings → Appearance → UI font = IBM Plex Sans (new default:
  same family as the Thai fallback and the mono face), Inter (before) or
  Source Sans 3 (`appearance.ui_face`, `DBREAK_UI_FONT`). Plex Sans and
  Source Sans 3 are bundled unmodified (OFL, Reserved Font Names); Inter
  stays in every family as the fallback for ⌘ ⌥ ⇧ ↵. Grid rows are sized
  from the taller of the mono and UI line boxes, so text and number cells
  share a baseline under any face; a test checks stacked Thai marks and
  below vowels stay inside the row for every face, size (12–14) and density.
  History / source status dots use `CIRCLE_DASHED` (Plex Sans maps the
  codepoint of `DOT_OUTLINE`; a test scans the sources for such icons).
  Shots `x6b-font-inter.png`, `x6b-font-plex.png`, `x6b-font-source.png`.
- Activity bar: Queries uses Phosphor `FILE_CODE` (the `FILE_SQL` glyph
  draws its letters small and read shorter than the rest). Every activity
  bar icon (Explorer, Queries, ERD, Terminal, Assistant, Settings) is drawn
  by one helper (`w::activity_icon`): 20 px from a Phosphor-only family,
  centred by its ink, so all sit at one optical size and centre in both
  themes. Tooltips unchanged.
- Theme toggle (top bar sun / moon, palette): flips between the dark theme
  and the light theme you chose. Every pick in Settings now sets
  `theme_dark` or `theme_light` by the theme's kind (before, only with
  Follow OS on, so the toggle fell back to the default pair); the tooltip
  names the target. With Follow OS on, the toggle overrides the OS until
  the OS switches again (toast both ways; a restart follows the OS).
  State transitions unit-tested (`appearance::toggle_tests`).
- Passwords: nothing touches the OS keychain at start any more. Each data
  source has `Password: Save in keychain | Ask each time | This session
  only` in the New / Edit window (workspace.toml `password_mode`; new
  sources default to Ask each time; sources saved before keep the keychain,
  read lazily). The keychain is read only when a keychain source connects,
  at most once per source per session (a miss is not asked again), and
  written only on Save with "Save in keychain"; switching away deletes the
  entry. Ask / session sources get a password prompt on connect with
  "Remember for this session" (off = until the source disconnects); a
  rejected password is dropped so the next connect asks again. The in-app
  MCP server starts with in-memory passwords only and restarts when a
  source it lacked connects; headless `--mcp` reads the keychain only for
  keychain sources. `DBREAK_NO_KEYCHAIN=1` now also applies to the app.
  Demos `source-new` / `password-prompt` (→ `x6b-source-password.png`,
  `x6b-password-prompt.png`; nothing saved).

### Fixed
- Paste from other apps into the console (and anywhere else) now works: eframe was built without its `clipboard` feature, so egui only saw text copied inside DBreak. `links` is enabled too, so links in the UI open in the browser.


### X6 — docs
- `docs/SNIPPETS.md` (snippet files, placeholders, built-ins, postfix
  completions); README features + X6 screenshots; `docs/PLAN.md` X6 row;
  devlog (parser gaps on the demo SQL, generator design, timings).
- Generator: numbers for text columns (postcodes) are quoted; the preview
  is built from 3 rows per table (a 120k-row plan took ~0.36 s per edit).

### X6 — data: fetch more, distinct values, data generator
- Pager: `Fetch N more` appends the next page under the loaded rows (the
  grid is row-virtualised, so a few thousand rows stay smooth); off while
  edits are staged. Uses the same paged `Run` as next page (not a held
  server cursor). Explorer tables show the catalog's row estimate
  (`≈ 12,000 est.`) beside `600+` until `count` is pressed.
- Column header menu: `Load distinct values` opens the X1 value picker
  (distinct values + counts over the whole table, under the other
  filters). Results are cached per source + query for 5 minutes (the
  picker says "cached").
- Generate data… (explorer table menu, ERD Design menu): `datagen.rs`
  (pure, seeded SplitMix64) + `app/datagen_win.rs`. Per column: skip,
  sequence, uuid, full / first / last name, email, phone, address, city,
  lorem, date range, enum pick, FK pick, int / decimal range, bool ratio,
  constant, plus a NULL share for nullable columns. Picked automatically
  from names, types, enum types, MySQL `enum(…)` and CHECK constraints
  (`in (…)` / `= any (array[…])` lists, `between` / `>=` / `<=` bounds).
  FK picks are scalar subqueries over the parent table (`order by
  random() limit 1`), so parents generated earlier in the script count;
  tables whose rows may collide on picked keys use `on conflict do
  nothing` / `insert ignore` / `insert or ignore`. Output: INSERT batches
  in FK order → preview → Open in console / Save .sql… / Apply (prod
  guard, linter + confirmation `ConfirmWhat::ApplyGenerated`, one
  transaction). `Ask AI to choose` sends the column list to the
  Assistant; a reply with `{"generators": {…}}` gets `Apply generators`,
  which only changes the choices.
- Demos `generator` (shop.orders + parents → `x6-generator.png`, window
  only) and `fetch-more` (public.orders, two appends →
  `x6-fetch-more.png`); both read-only.

### X6 — Explain graph + compare plans
- Plan tabs get `Tree | Graph | Compare`. Graph (`app/plan_graph.rs` +
  pure `plangraph.rs`): the plan as a left-to-right tree drawn with the
  egui painter, each box taller the more of the query it adds by itself
  (own time with ANALYZE, own cost otherwise) with a share bar, the hot
  path (most expensive child from the root) in red, full scans in yellow,
  hover = every number and extra of the node; wheel / pinch zoom, drag
  pan, double-click fit, using the ERD canvas camera (`Canvas::set_view`
  added so the camera works without the ERD painter). PostgreSQL JSON and
  MySQL JSON / ANALYZE plans draw; SQLite's query-plan rows have no costs,
  so its Graph button is disabled (tree only).
- `Pin plan` keeps a plan per console; after running again, `Compare`
  lines the two up node by node (same child position): node labels side
  by side, cost / rows / time with the change in %, green = cheaper or
  faster, red = worse, yellow = changed node or row count; removed nodes
  red, new ones green; execution time change in the header.
- Demos `explain-graph` (→ `x6-explain.png`) and `explain-compare` (pins
  a join, explains a filtered variant → `x6-explain-compare.png`); both
  run EXPLAIN ANALYZE of SELECTs only.

### X6 — Structure tab + explorer extras + Copy as
- Tables opened from the explorer get a `Data | Structure` switch
  (`app/structure.rs` + pure `erd/structure.rs`): columns (name, type,
  nullable, default, primary key, comment), indexes, foreign keys (add with
  `customer_id > customers.id`), CHECK constraints and triggers. Edits work
  on a copy of the live table; the Pending DDL pane (right) is the W3a
  diff + DDL generator, plus `add check` / `drop constraint` (MySQL `drop
  check`; SQLite = a rebuild note, never run). Nothing runs until Apply,
  which goes through the prod guard, the linter (findings in the dialog)
  and the confirmation (`ConfirmWhat::ApplyStructure`), then
  `Request::ApplyDdl` (one transaction where the engine has transactional
  DDL); the schema reloads afterwards. Open in console / Copy / Revert.
- Explorer: per schema `routines`, `sequences` and `triggers` groups
  (PostgreSQL: `pg_get_triggerdef`, sequences from `pg_sequences`; MySQL:
  `information_schema.triggers`; SQLite: triggers from `sqlite_master`);
  click = Show DDL tab. `RoutineInfo` gains `table`.
- Grid cell menu: `Copy as IN (…) list` (distinct, typed, NULLs left out)
  and `Copy as WHERE clause` (one condition per row, rows OR-ed) beside
  TSV / CSV / JSON / INSERT / Markdown.
- `demo/seed-x6.sql` (loaded by `up.sh`): a CHECK and a trigger on
  `shop.orders`. Demo `structure` (four edits pending, nothing applied →
  `x6-structure.png`).

### X6 — editor: parse errors + snippets
- `parsecheck.rs` (pure): every finished statement of the active console
  (ended with `;`, or one the caret is not in) is parsed with `sqlparser`
  for the console's dialect in a background pass 400 ms after the last
  edit. Failures become a red squiggle at the parser's line / column, a
  gutter dot, the message after the line, and a `Problems` row (click = the
  token). Advisory only: Run never consults it. Statements outside the core
  DML / DDL set (psql meta-commands, `VACUUM`, routines …) that the parser
  does not cover are faint "unsupported by parser" notes, not errors.
  `:name` parameters are masked before parsing.
- `snippets.rs` (pure): built-ins (`sel`, `selw`, `cnt`, `ins`, `upd`,
  `del`, `cte`, `join`, `lj`, `grp`, `case`, `ex`, `lim`; DBML `tbl`, `ref`,
  `enum`, `note`, `grp`) + the user's `~/.config/dbreak/snippets.toml`
  (`prefix`, `body` with `${1:x}` / `$1` / `$0`, `description`,
  `scope = "sql" | "dbml"`; a commented template is written on first use)
  + the workspace's older `snippets.toml`. Snippets show in the X1
  suggestion popup with a `snippet` tag (console and DBML code pane); Tab
  walks the placeholders, repeated numbers are edited together.
- Postfix templates: `orders.count`, `orders.ins` (columns the database
  fills itself are left out, one placeholder per value), `orders.desc`
  (`describe` / `pragma table_info` / information schema); on a column in
  scope `status.in`, `status.null`, `status.notnull`, `status.like`
  (`o.status.in` keeps the alias).

### X5 — docs
- `docs/MIGRATIONS.md`: supported tools and layouts, dialect notes, what is
  applied and what is ignored, known `sqlparser` gaps, export naming,
  snapshots, timeline keys. README features + shots, devlog.

### X5 — export migration + snapshots
- `erd/sqlimport/export.rs` (pure): `Export migration…` (ERD ⋯ menu)
  writes the design as a new migration in the folder's layout — up = the
  diff against the folder's HEAD (or, without a timeline, the Pending DDL
  against the data source), down = the reverse diff (HEAD as the target,
  names mapped through the stable ids; renames, drops and re-adds revert),
  notes that cannot be derived become `-- TODO:` lines. Next version: the
  next number zero-padded like the last one (golang-migrate / dbmate /
  plain), `V1.3` after `V1.2` (Flyway), a timestamp (sqlx, Prisma, diesel's
  `YYYY-MM-DD-HHMMSS_name/`), a changeset with `--rollback` lines
  (Liquibase); existing files are never overwritten. The written file
  becomes the timeline's new last step.
- Snapshots: `⋯ → Snapshot` saves a timestamped copy to
  `<ws>/erd/<design>.snapshots/<YYYYmmdd-HHMMSS>_<label>.design.json`;
  `Compare with snapshot` opens the W3b compare tab (design vs snapshot,
  both as designs).
- Acceptance test `export_then_reimport_gives_the_edited_design`: the demo
  folder copied to a temp dir, HEAD edited (column added, column dropped,
  column renamed, table added), exported as golang-migrate `000007`,
  re-imported — the diff against the edited design is empty and the
  generated down passes the down check. Every tool's layout reads back as
  that tool.
- Demo `export-migration` (HEAD + one added column, window open, nothing
  written → `x5-export.png`).

### X5 — migration folders + schema timeline
- `erd/sqlimport/layouts.rs` (pure): detects the tool from the folder
  layout — Prisma (`<ts>_name/migration.sql` + `migration_lock.toml`),
  diesel (`<date>_name/up.sql` + `down.sql`), Flyway (`V1__x.sql`, `U`
  undo, `R__` repeatables last), Liquibase formatted SQL (changesets +
  `--rollback`), dbmate (`-- migrate:up` / `-- migrate:down` sections, line
  numbers kept), golang-migrate (`N_name.up.sql` / `.down.sql`), sqlx
  (timestamps, `.up.sql` or simple), else plain numbered files — orders
  the migrations (natural order, duplicate versions are an error), reads a
  date from timestamp versions and guesses the dialect.
- `erd/sqlimport/timeline.rs` (pure): applies the migrations in memory, a
  snapshot per step with stable ids, per-step status (applied / warnings /
  failed / skipped), what changed (tables and columns added / changed,
  tables dropped), one layout over every table that ever existed (cards
  stay put while scrubbing). golang-migrate, diesel and dbmate downs are
  checked: down after up must give the design before, leftovers are
  warnings ("column orders.note remains").
- `Import migrations…` window (ERD Design mode → New… or the start page,
  or drop a folder on the ERD tab): folder picker / drop, detected tool and
  dialect (both overridable), list with per-file status, the warnings of the
  selected file with line numbers, Skip / Unskip on failed files (the next
  ones apply to the step before). "Open timeline" opens HEAD as an editable
  design (Pending DDL, DBML pane, Save as usual).
- Timeline bar under the ERD toolbar: first / previous / play / next /
  HEAD, a slider with red / yellow ticks on failed / warned steps, label
  `k/n · migration · date`. Keys `Cmd::ErdTimelinePrev` / `Next` / `Play`
  (⌥← / ⌥→ / ⌥P); play steps every 0.8 s. Steps before HEAD are
  read-only snapshots (edits are dropped, never autosaved, Apply refused).
  The canvas outlines tables the step added (success) or changed (yolk),
  tints their added / changed columns, and draws dashed ghosts where
  dropped tables were.
- `From SQL file…` (New… popup, start page, or drop a `.sql` on the ERD):
  a schema dump or script becomes a new design (never run).
- Demo folder `demo/migrations/golang-migrate/` (6 steps on the shop
  schema; step 4's down is incomplete on purpose). Demos `migrations`
  (the window, step 4 selected → `x5-migrations.png`) and `timeline`
  (step 4 with highlights → `x5-timeline.png`); read-only, nothing saved.

### X5 — SQL → design (import, pure)
- `erd/sqlimport/` (pure, never touches a database): a SQL script is
  cleaned (psql `\` meta-commands and `COPY … FROM stdin` data blanked out,
  offsets kept), split with `sql::split` and parsed **one statement at a
  time** with `sqlparser` 0.64 (Apache-2.0, pinned `=0.64.0`) for the
  PostgreSQL / MySQL / SQLite dialect, then applied to a design document:
  `CREATE TABLE` (types, PK / UNIQUE / NOT NULL / DEFAULT / CHECK / COMMENT,
  inline and table-level FKs with their actions, forward references
  resolved later), `CREATE [UNIQUE] INDEX`, `ALTER TABLE` (add / drop /
  rename / alter / MySQL modify + change column, add / drop / rename
  constraint, drop primary key / foreign key / index, rename table),
  `RENAME TABLE`, `ALTER INDEX … RENAME`, `DROP TABLE / INDEX / TYPE /
  SCHEMA`, `CREATE TYPE … AS ENUM` + `ALTER TYPE` (add / rename value,
  rename), `COMMENT ON TABLE / COLUMN`, schema-qualified names.
- Auto-increment in every spelling ends up as `is_auto()`: `serial` /
  `bigserial` / `smallserial`, `GENERATED … AS IDENTITY` (also pg_dump's
  `ADD GENERATED … (SEQUENCE NAME …)`), a `nextval(…)` default, MySQL
  `AUTO_INCREMENT`, SQLite `INTEGER PRIMARY KEY [AUTOINCREMENT]`.
  Constraint names default to the engine's pattern (`t_pkey`,
  `t_col_fkey`, `t_col_key`, MySQL `t_ibfk_N`) so a later `DROP CONSTRAINT`
  finds them.
- Never a hard failure: data / session statements (INSERT, SET, COPY,
  PRAGMA, LOCK …) are counted; views, functions, triggers, `DO` blocks,
  expression indexes are warnings; unparseable DDL and ALTERs of unknown
  tables are errors — each with statement index, byte span and line.
  `pg_dump`, `mysqldump` and SQLite `.schema` output import.
- Tests: the SQLite demo DDL imported = a database built from it (Compare
  shows nothing; always runs); `demo/seed-erd.sql` = the demo PG `shop` and
  `demo/seed-mysql.sql` = the demo MySQL (`#[ignore]`, read-only, pass).

### X4 — groups, notes, enums on the canvas + Mermaid
- `erd/extras.rs` (pure): DBML `TableGroup` = a labelled rounded region
  behind its cards (drag the label to move every table in it), sticky
  `Note` = a coloured note node, `Enum` = a node listing its values with a
  dotted line to every column of that type; `headercolor` tints the card
  header and its bar. Drawn on the canvas and in the SVG / PNG export
  (`svg::diagram_with`); Design mode gets Export SVG / PNG in its `⋯` menu.
- Side pane: click a group label / note / enum to edit it (name, colour
  swatches from the theme's chart colours or `#hex`, members, text, values,
  delete); the design summary lists them with `+ Group` `+ Note` `+ Enum`;
  a card's context menu groups the selected tables; the table editor has a
  header colour. Everything round-trips through the DBML code.
- Mermaid `erDiagram` export: Copy / Save `.mmd` (`⋯` menu).
- Demo `design-groups` → `docs/screenshots/x4-groups.png`.
- Not done: orthogonal line routing (open in `docs/PLAN.md`).

### X4 — DBML code pane (live, two-way)
- Design mode gets a `</> Code` toggle (⌥⌘E, `erd.code_pane`) that opens a
  DBML editor left of the canvas; its width is remembered (`code_pane_w` in
  settings.json). Highlighting from the DBML lexer (statements, types,
  settings, strings, expressions, comments).
- Typing re-parses 150 ms after the last key; a clean parse replaces the
  design (one undo step) and the diagram, Pending DDL and lint follow.
  Canvas edits, side-pane edits, undo / redo patch only the statements they
  touched, so comments and the layout of the rest stay.
- Errors: red squiggle under the span, a dot in the gutter, the message
  faint at the line end, and a `DBML Ln N` row in the Problems tab (click =
  caret on the line). While the code has errors the diagram keeps the last
  good document; canvas edits made meanwhile show a "Replace code with the
  diagram" banner.
- Cursor sync: the caret in a `Table` block selects and centres its card,
  in a `Ref` selects the line; clicking a card or line moves the code to its
  block (tinted). ⌃Space / typing suggests statements, settings, types,
  enum names and `table.column` targets (the X1 popup).
- Files: `<ws>/erd/<name>.dbml` is saved next to `.design.json` and wins
  when a design is opened (the JSON keeps positions). `⋯` menu: Import
  .dbml…, Export .dbml…, Copy as DBML, Copy as Mermaid erDiagram, Save
  Mermaid .mmd…; dropping a `.dbml` on the ERD tab imports it.
- PostgreSQL enum types already in the database are not created again.
- Demo `design-code` → `docs/screenshots/x4-code.png`.
- `docs/DBML.md`: supported grammar, what is kept but not mapped, mapping to
  SQL per dialect, Mermaid export.

### X4 — DBML parser + printer (ERD as code, pure)
- `erd/dbml/`: a `logos` lexer with spans (`//` and `/* */` comments,
  `'…'` / `'''…'''` strings, backtick expressions, colours), a
  recursive-descent parser with error recovery (one error per bad statement,
  one per bad column / index line, the rest of the file still loads) and a
  syntax tree that covers Project, Table (alias, settings, columns, inline
  `ref:`, `indexes`, `checks`, `Note`, `records`, `~partial`), TablePartial,
  Ref (short / long form, composite, `<` `>` `-` `<>`, `?`, `delete:` /
  `update:`), Enum, TableGroup, sticky Note and records. Grammar from the
  public DBML docs; no third-party DBML code.
- Mapping DBML ⇄ design both ways: ids, positions and live origins come
  from the previous document; a table that vanished while one with ≥ 80 %
  of its columns appeared is a rename (so the diff says RENAME, not drop +
  create), the same for a column of the same type at the same place. `-`
  makes the FK columns unique (X3 1:1), `<>` makes a junction table written
  back as one `<>` line, `not null` = parent required. Unknown tables /
  columns are errors with "did you mean".
- Printer: `print` (canonical file) and `patch` (span-patching: an
  unchanged design keeps every byte; a change rewrites only that statement
  or column line / block and appends what is new, so comments survive).
- `.design.json` v2: enums, table groups, sticky notes, header colours,
  CHECK constraints, junction flag; v1 files load as v2.
- DDL: enums per dialect (PostgreSQL `create type … as enum` / `add value`,
  MySQL inline `enum(…)`, SQLite `text` + CHECK), CHECK constraints in new
  tables. Mermaid `erDiagram` text for the export (next steps).
- Tests: every DBML-docs fixture parses and round-trips, patch keeps bytes,
  `shop` → DBML → design diffs empty (SQLite seed, always; PG `#[ignore]`),
  rename in code = RENAME. New crate: `logos` 0.16 (MIT OR Apache-2.0).

### X2 — docs
- `docs/THEMES.md`: file format, every token, contrast rules, VS Code
  mapping table, preset list with licences and AA adjustments.
- README features / switches, `docs/PLAN.md` X2 row, `CLAUDE.md`,
  `docs/devlog.md`.

### X2 — slim top bar, focus rings, Welcome, cheat sheet
- Setting `top_bar = slim | classic` (settings.json, Settings → Appearance;
  default slim). Slim: Run / Explain / Explain analyze / Auto-Manual /
  Commit-Rollback move into the console toolbar beside its data source
  picker; the top bar keeps the logo, a centred ⌘K search box, History,
  Output and the theme toggle. Classic = the pre-X2 layout.
- Focus rings (uxui §4.2): 2 px `focus_ring`, 1 px outside the focused
  control, only after Tab / arrow keys (a click hides it); off with
  Settings → Appearance → Focus ring. Large widgets (SQL editor, grid)
  are skipped.
- Welcome tab on a first run (no data sources): Connect a database, Open
  the demo database (`demo/up.sh`, unsaved source, password in memory),
  Import a VS Code theme, Keyboard cheat sheet, four key hints. It replaces
  the New data source dialog that used to open by itself.
- Keyboard cheat sheet (`Cmd::CheatSheet`, ⇧⌘/ = ⌘?): every command with
  its current chord, by area, built from the keymap registry.
- Shots: `x2-welcome` (demo `welcome`, ignores PG*), `x2-cheat-sheet`,
  `v1-shell-light` (DBreak Light), `x2-catppuccin` (Mocha), `x2-dracula`;
  `v1-shell` re-shot with the slim bar.

### X2 — Settings tab + theme editor
- Settings is an editor-area tab (⌘, = `Cmd::Settings`, gear in the
  activity bar, palette `Settings`) with sections Appearance / Editor /
  Keymap / AI / MCP; the old Settings side panel is gone and the Keymap
  window body now lives in the Keymap section too.
- Appearance: gallery of every preset + user theme painted live from the
  theme's own colours, an `Import VS Code theme` card, Follow the OS (dark
  / light pair), contrast verdict, errors from user theme files, density
  (Compact / Normal / Comfortable), UI 12/13/14, editor and terminal font
  sizes, focus ring on/off, top bar Slim / Classic, title bar.
- Theme editor (`Edit a copy…`, palette `Theme editor…`): edits a copy of
  the current theme per section (UI / Syntax / Grid / Terminal) with a
  colour picker + hex field per key, a WCAG badge for each key's worst
  pair, a preview of SQL / grid / terminal / tags, and the whole app
  previewing live; Save as user theme, Reset, Close (restores the theme).
- Demos `settings` → `x2-settings.png`, `theme-editor` →
  `x2-theme-editor.png` (both in memory only).

### X2 — VS Code theme import
- `Import theme…` (palette, Settings) reads a VS Code colour theme `.json`
  (comments and trailing commas allowed, `include` ignored) or a TextMate
  `.tmTheme` (small built-in plist reader, no new dependency), maps it
  onto DBreak roles per uxui §3.6 (first VS Code key present wins; syntax
  from `tokenColors` by longest scope prefix with SQL probes such as
  `keyword.other.DML.sql`), saves it as a user TOML and selects it.
- Unmapped roles keep the base theme's value (DBreak Dark / Light / High
  Contrast by the file's `type`); `text_dim` / `text_faint` that miss
  4.5:1 are lifted; every mapping note and remaining contrast warning goes
  to Output.
- Test fixture `crates/dbreak/tests/fixtures/onedarkish-color-theme.json`
  (hand-written, shaped like One Dark Pro, not the real file): editor
  keyword / string / comment / operator, grid NULL / selection, terminal
  ANSI / fg / bg / cursor match the fixture values.

### X2 — theme engine
- Themes are data: `Theme { meta, ui, syntax, grid, terminal }` read from
  TOML (`crate::theme`, pure + tested). 11 built-in presets embedded from
  `assets/themes/*.toml`: DBreak Dark / Light, High Contrast Dark / Light,
  Catppuccin Latte / Frappé / Macchiato / Mocha, Dracula, Solarized Dark /
  Light (third-party palettes are MIT, copied as data; colours that missed
  WCAG AA are nudged and listed in each file's header).
- User themes in `~/.config/dbreak/themes/*.toml` (only the keys you
  change; `base = "…"` or the DBreak theme of the same `kind` supplies the
  rest), hot-reloaded within a second of saving — no restart. Bad files
  are reported in Output; the active theme falls back if its file goes.
- New roles: `surface3` (hover), `focus_ring`, `info`, `text_selection`,
  `selection_inactive`, `info_bg`, `warning_bg`, `prod_tint`, `overlay`
  (dialog scrim), `chart_1..6`; syntax gains operator / identifier /
  function / type / parameter / error; grid null / number / bool / fk /
  default; terminal 16 ANSI + fg / bg / cursor / selection.
- `ui::tokens` is a thin view: `pal()` returns the active palette (still
  `&'static`; each distinct palette is kept once), `p.bg` etc. unchanged,
  `p.syntax.*`, `p.grid.*`, `p.term.*` for the other tables.
- The SQL highlighter colours types, functions, `:name` parameters and
  operators; the grid's NULL / booleans / numbers / FK values and the
  built-in terminal's palette all follow the theme.
- Follow OS (dark ↔ light pair), density (compact / normal / comfortable)
  and UI / editor / terminal font sizes in Settings; the top-bar toggle
  switches within the pair. Palette: `Theme: <name>` for every theme and
  `Theme: save a copy as a user theme`.
- `DBREAK_THEME=<id>` picks any theme for one run (`light` / `dark` still
  work). `settings.json` keeps `theme` as an id (`"dark"` / `"light"` from
  older files are read as DBreak Dark / Light) plus `follow_os`,
  `theme_dark`, `theme_light`, `appearance`, `top_bar`.
- Tests: every preset parses, passes contrast (text ≥ 4.5:1 on its
  surfaces, borders / focus ring ≥ 3:1) and round-trips through TOML.

### X3 — live acceptance
- `sqlite_live_design_apply_and_read_back` (always) and
  `pg_live_design_apply_and_read_back` (`#[ignore]`, scratch schema
  `w3_live`) also add a 1:1 relation (unique + NOT NULL) and a junction
  table made with the relation editor, apply them, read the schema back and
  check the inferred 1:1 / required / junction, with nothing left to diff.

### X3 — ERD polish
- Semantic zoom: below 50 % cards show only the table name (never under
  11 px) and its column count; table names are at least 11 px at any zoom.
- Tables and lines unrelated to the selection fade to 35 %.
- Toolbar: under 1180 px the column / N:M / Re-layout controls fold into
  a `⋯` menu and Export becomes an icon on the right, so it is never cut
  at a 1280 px window (Design mode: New / Open / Save / Compare go
  icon-only).
- Design side pane is tabbed: Table / Relation / Pending DDL (n); it
  follows what was picked on the canvas, so Delete table is never covered
  by the DDL pane.
- `F` fits the selected tables (everything when none); the minimap shows
  a grab cursor (click / drag already moved the view).
- Find path: with two tables selected, the shortest FK path between them
  is highlighted and the side pane shows `select … join …` with Copy JOIN
  and New console (not run).
- Design lint in the Problems tab (click shows it on the diagram): FK
  without an index, table without a primary key, FK / key type mismatch,
  on delete set null on a NOT NULL column.
- Present mode (`⌘⌥P` or `⋯` → Present): no toolbar, side pane, minimap or
  badge; big labels; `←` / `→` glide the camera from table to table in
  reading order; Esc leaves.
- Demos `erd-path` → `x3-path.png`, `erd-present` → `x3-present.png`.

### X3 — relation editing on the line
- Every ERD line has a `1:N` / `1:1` / `N:M` chip at its middle (≥ 22×15 px
  at any zoom, drawn above cards, pointer cursor; red dot = on delete
  cascade). Line hit area widened to 8 px. Toolbar toggles `N:M` (collapse
  junction tables into one line) and `1:N` (chips on / off).
- Design mode: clicking a chip or line opens a popover pinned to it:
  cardinality 1:1 / 1:N / N:M (N:M asks for the junction name), "Every
  order must have a customer" (NOT NULL) and "Every customer has at least
  one order" (documentation only), on delete / on update, constraint name,
  child and parent column, warnings (SET NULL on NOT NULL with a fix,
  non-unique target, type mismatch), Flip (asks first when it adds a
  column), Delete, Details. The side pane uses the same form.
- Drag either end handle of the selected line onto another column to
  retarget the FK; dropping on a header or empty canvas opens a picker.
- Side pane: every relation of the selected table as a framed row (click
  to edit), plus an "Add relation" box: `customer_id > customers.id`
  (`>` many-to-one, `-` one-to-one, `<` one-to-many, `<>` many-to-many).
- Keys (`keymap.rs`, area ERD): `R` new relation (two tables selected: the
  first clicked references the other; one: pick the parent), `Enter` edit
  the selected line, `1` / `2` / `3` and `N` / `⇧F` while the popover is
  open, `Tab` / `⇧Tab` walk the lines of the selected table.
- Schema (read-only) ERD: clicking a line shows the relation in words with
  "Edit in Design mode" (seeds a design and opens that FK).
- Each relation edit is one undo step. Demos `design-relation` →
  `x3-relation.png`, `design-nm` → `x3-nm.png`.

### X3 — relation model and crow's feet
- Diagram lines map to design FKs by a stable `fk_id`, no longer by name:
  two FKs with the same (or an empty) name each select their own line.
- Design FKs carry `cardinality` (1:1 = unique FK columns, 1:N),
  `parent_required` (NOT NULL FK columns) and `child_required` (doc only:
  every parent has a child). The first two follow the columns (re-derived
  on load, after table edits and undo); `.design.json` files without them
  still open.
- 1:N → 1:1 adds a UNIQUE constraint (a unique index for composite keys),
  1:1 → 1:N drops it, the required toggle sets / drops NOT NULL (SQLite:
  table-rebuild note).
- N:M builds a junction table `a_b` (two FKs on delete cascade, composite
  primary key) in one edit; existing junction tables are detected and can
  be drawn as one N:M line.
- Crow's feet fixed: the child end is zero-or-many (circle + foot) unless
  "every parent has a child" is set (bar + foot); 1:1 child = circle +
  bar; the parent end is bar + bar for a NOT NULL FK, circle + bar when
  nullable. SVG export uses the same marks.
- Pure helpers for what comes next: add relation / flip / re-attach an end
  / inline refs (`customer_id > customers.id`, `<`, `-`, `<>`), shortest
  FK path between two tables + JOIN text.

### X1 — grid extras
- Selection aggregates in the status bar: COUNT, plus SUM / AVG / MIN /
  MAX / MEDIAN over number columns; click one to copy it. Off for a
  single cell.
- ⌘V pastes spreadsheet cells (tabs / lines, Excel quotes) into the grid
  from the selected cell; one value fills a selected range. ⌘⇧V pastes
  rows as new rows, mapped by a header line or by position. Both only
  stage edits (Submit / Revert as usual).
- Pin column / Unpin column in the header menu, saved per table; pinned
  columns stay on the left while the grid scrolls sideways.
- Fixed: with a frozen first column the scrolling part drew its rows
  beside its header instead of under it.
- Demos `aggregate` → `x1-aggregate.png`, `paste-rows` → `x1-paste.png`.

### X1 — filter row
- Filter row under the header (⌥⌘F or the funnel toggle), also in the
  transposed grid: `abc` contains, `=5`, `>10`, `<=2026-01-01`, `1..9`,
  `a,b,c`, `null`, `!null`, `!x`, `~regex` (PostgreSQL / MySQL).
- Explorer tables filter on the server 350 ms after the last key; console
  results filter the loaded page only and say so.
- Cells suggest values (enum labels, booleans, common values of the page).
- The funnel in a cell opens a value picker: distinct values with counts
  (whole table for explorer tables), search, multi-select → IN.
- Demos `filter-row` → `x1-filter-row.png`, `filter-values` →
  `x1-filter-values.png`.

### X1 — one suggestion popup
- `ui/suggest_popup.rs`: one popup (max 10 rows visible, kind icons, hint
  line, ↑↓ / Tab / Enter / Esc, ⌃Space forces) used by the console editor
  and the WHERE bar (the fragment is read as
  `select * from <schema.table> where …` and offsets mapped back).
- Snippet and completion placeholders: `${1:table}`, `$1`, `$0`; Tab walks
  the groups, a repeated number edits all its places at once with the W4a
  multi-caret. New default snippets `selw`, `ins`, `upd`, `jo`.
- Common values for value suggestions come from a quiet side query
  (top 5 of a 10 000-row sample), skipped while the console is busy or in
  a transaction, cached per column.
- Demos `suggest-join` → `x1-suggest-join.png`, `suggest-where` →
  `x1-suggest-where.png`.

### X1 — suggestion engine
- New pure `suggest.rs`: clause detection by walking tokens back from the
  caret at the same paren depth; scope from tables, aliases, CTEs and
  subqueries in FROM (inner query block ranked above outer ones).
- Join conditions after ON from foreign keys, ranked first
  (`o.customer_id = c.id`), with a name-based guess when there is no FK;
  whole `table alias on …` items after JOIN.
- Operators after a column (per type), real values after an operator:
  enum labels, true / false, the column's common values, quoted per type.
- `col = ` after SET, the missing columns in `INSERT INTO t (…)`, and the
  column for the current `VALUES (…)` position as a hint.
- Fuzzy ranking (prefix > word start > substring > subsequence), then
  column in scope > table > keyword, plus a bonus for recent picks;
  postfix `orders.sel` / `.cnt` / `.where` / `.join`.
- `complete.rs` is now editor glue (`apply` with a `$0` caret marker).
- Bench (`--ignored`): 500 tables × 30 columns, worst case 0.5 ms.

### X1 — UX quick wins
- Contrast tokens raised to WCAG AA (4.5:1 for text in both themes) plus a
  `border_strong` token for input outlines; a unit test checks every pair.
- One dialog standard (`ui/dialog.rs`): modal with scrim, primary button on
  the right, Esc / × cancels, Enter (⌘Enter when dangerous) confirms,
  "Cancel" everywhere. Used by Confirm, Export, Import, About, Edit source,
  cell / JSON viewer, Keymap and the guard confirmation.
- Results toolbar on one row: segmented Grid / Record / Transposed / Chart,
  Submit only when edits are staged, a `⋯` menu for the rarer toggles,
  tooltips with shortcuts.
- Filter bar hidden until a filter exists; new filters come from a
  `+ Filter` popover; the WHERE placeholder uses the table's real columns.
- The tool window collapses when a table opens as an editor tab and
  Results has nothing to show.
- Feedback: query errors are shown inline only (no duplicate toast), the
  read-only refusal is a one-line 26 px banner, and prod terminals carry a
  red strip ("psql bypasses DBreak's read-only guard") and a left bar.

### X0 — tooling and workspace shell
- Pinned toolchain (`rust-toolchain.toml`), `rustfmt.toml`, `clippy.toml`,
  `[workspace.lints]` (no `unsafe`, no `dbg!` / `todo!`, no stray stdout),
  and `deny.toml` checked by `cargo deny check`.
- `tracing` logging to stderr (`DBREAK_LOG` / `RUST_LOG`), replacing `log` +
  `env_logger`; swallowed file / IO / rollback errors now log a warning.
- Named background threads; `#[expect]` with reasons instead of `#[allow]`.
- Dual licence MIT OR Apache-2.0; `ARCHITECTURE.md`, `CONTRIBUTING.md`,
  `SECURITY.md`, this changelog, a short README.
- CI on macOS / Linux / Windows (fmt, clippy, nextest) and a draft release
  workflow.
- Virtual Cargo workspace: the app is `crates/dbreak`, the terminal engine
  is its own crate `crates/dbreak-term`, and `cargo xtask check|shots`
  runs the quality gate and the screenshot demos.

## [v3 / W1–W4] - 2026-12-06

### W4b — data: FK navigation, cell editors, charts
- Go to referenced row from a foreign-key cell (⌘-click / ⌘↓).
- Related rows popover: every table whose foreign key points at the row.
- Explorer table tooltip: row estimate, size, last analyze / vacuum.
- Whole-table column statistics (sampled past a million rows).
- Editors by column type: calendar, true / false / NULL, enum dropdown.
- JSON tree view for json / jsonb cells.
- bytea upload / download and hex preview.
- Pinned results survive the next run.
- Charts from a result (`egui_plot`), PNG export.
- Ask about this result (assistant, sample rows opt-in).
- ERD → Open with sample.
- Thai-safe clipping in the grid.

### W4a — editor
- SQL formatter (per dialect, idempotent; keyword case setting).
- Editing commands: comment, duplicate, move / delete / join lines,
  extend selection, rename.
- Multi-caret editing.
- Read-only consoles are tinted.
- History filters, regex, favorites, ⌘E recent popup.
- Keymap window with one shortcut registry, chord recording, conflicts.

### W3b — schema compare
- Compare two schemas across engines and get a migration script.
- Differences tree that ignores spelling-only changes (serial / identity).
- Drops are opt-in; the script opens in a console, never runs by itself.

### W3a — ERD Design mode
- Design toggle on the ERD: add / edit tables, columns and foreign keys.
- Column ports: drag to link, clickable edges.
- Side pane editors, undo / redo.
- Pending DDL pane per dialect, applied in one transaction where possible.
- `.design.json` files with autosave.

### W2c — import, go to, find
- Import from CSV: sniffing, type guesses, CREATE + COPY / INSERT, cancel
  rolls back.
- Go to anything (⌘K) for tables, columns, routines.
- Find in files (⌘⇧F) across consoles and routine sources.

### W2b — title bar and menus
- Custom title bar (native traffic lights on macOS), `native_title_bar`
  setting and `DBREAK_TITLEBAR` override.
- Explorer right-click menus on four levels (source, schema, table, column).
- Rename / truncate / drop / delete source go through the prod guard and a
  confirmation.

### W2a — built-in terminal
- Terminal tab in the tool window (`portable-pty` + `vt100`), opened with the
  data source's environment.
- Keys, selection, wheel and ANSI colours.
- "Open terminal here" for the in-app terminal.

### W1b — dock zones
- Editor area + tool window with layout migration.
- Results placement inline or bottom (`DBREAK_RESULTS`).
- Transpose shows the whole page.
- The ERD tab shows which source it points at.

### W1a — DBreak
- Renamed from DataFastz (binary, switches, config dir, keychain service;
  old names are a deprecated fallback).
- No duplicate table tabs.
- The statement Cmd+Enter will run is highlighted.
- Confirmation dialog + dangerous-statement linter.
- Export window (formats, options, save picker).

## [v2 / V1–V6] - 2026-12-05

### V6 — assistant, terminal, MCP
- Assistant tab: Claude Messages API or local Ollama; insert / replace / run
  proposed SQL through the prod guard; explain or fix errors and plans.
- Open the OS terminal with the source's environment and a pre-connect
  command; copy the connection command.
- MCP server (stdio `--mcp`, or HTTP on 127.0.0.1), read-only tools.

### V5 — dialects
- `Driver` / `Dialect` traits; PostgreSQL moved behind them.
- SQLite (bundled) and MySQL / MariaDB.

### V4 — ERD
- ER diagram per source with layered auto-layout and crow's feet.
- Highlight related tables, focus with neighbours, minimap.
- Relationship graph (force layout).
- SVG / PNG export.

### V3 — workspace
- Many data sources, explorer with many roots, consoles bound to a source.
- Passwords in the OS keychain.
- Prod guard and read-only sources.
- Connection editor with TLS and SSH tunnel.
- Consoles saved as `.sql` files; snippets; several workspaces.
- Status bar.

### V2 — data table
- Sort, pagination bar, new rows.
- Transpose and Record view.
- Cell viewer (text, JSON, image).
- Filter chips and find in results.
- Copy as / streamed export of the whole result.
- Errors next to the grid; column preferences.

### V1 — new shell
- Design system (tokens, fonts, widgets) and light theme.
- Dock layout, command palette, toasts.
- New grid and result toolbar.

## [R1–R5] - 2026-12-04

### R5 — "as close as we get"
- Execution plan view.
- Error prompt in a statement chain.
- Results in the editor.
- Column statistics.

### R4 — sessions, history, export
- Several consoles.
- Query history.
- Export.
- `:name` parameters.
- Keymap.

### R3 — schema explorer
- Whole schema introspected from `pg_catalog` at connect time.
- Show DDL.
- Completion in the console.

### R2 — data editing
- Staged cell edits, Submit as DELETE → UPDATE → INSERT in one transaction,
  Revert, Preview DML.
- Auto / Manual transaction mode.
- Paged explorer tables, sort, `where` filter.

### R1 — console
- PostgreSQL console: run the statement under the caret or the selection.
- Schema explorer, one result tab per statement, paged grid.
- Inline errors, output log with timings; the UI never blocks.
