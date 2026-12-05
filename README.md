<img src="docs/logo.svg" alt="DBreak" width="96" align="right">

# DBreak

A database IDE written in Rust, built as a learning project: we studied how
DataGrip behaves (clean-room, by observing the running product and reading its
shipped bytecode for *behaviour*, never copying code) and rebuilt the parts we
like one release at a time. Named after the channel, breakfastz.

> DBreak is not affiliated with or endorsed by JetBrains. DataGrip is a
> trademark of JetBrains s.r.o. No JetBrains code, assets or text are included.

![DBreak V1: the new shell, connected, a console with a result and the explorer open](docs/screenshots/v1-shell.png)

## W4b — data: FK navigation, cell editors, charts

v3 / W4, data part (`docs/PLAN.md` → v3; plan §2/§3 data items). With W4a
this completes W4 and v3 (only the terminal's (b) polish is left).

- **Go to referenced row.** In a table result, foreign-key cells are drawn
  in the accent colour; ⌘-click one (or ⌘↓, or right-click → *Go to
  referenced row*) and the referenced table opens — or the open tab is
  reused — filtered to that key, the row glowing for a moment. Pending
  edits in the target tab block the jump instead of being lost.
- **Related rows.** ⌘⇧↓ / right-click → *Related rows…* lists every table
  whose foreign key points at this row, counts filled in on demand; click
  one to open it filtered.
- **Table info.** Hovering a table in the explorer shows its row estimate,
  size, last analyze and last vacuum (n/a where the engine has none),
  fetched once per schema refresh.
- **Column statistics, whole table.** The statistics pane (chart-bar
  button) gains *Compute*: distinct, NULLs, min / max and the top five
  values with bars, over the whole table (sampled with `TABLESAMPLE` /
  `LIMIT` past a million rows), cancellable.
- **Editors by column type.** Date / timestamp cells open a calendar with
  h:m:s fields (still typable; a time-zone suffix is kept as written),
  booleans get true / false / NULL (Space cycles), enum columns a dropdown
  of their labels (PostgreSQL enum types from the catalog, MySQL
  `enum(…)` columns), everything else stays free text. Edits are staged
  and go through Submit as before.
- **JSON tree.** The cell viewer opens JSON columns in a *Tree* tab:
  expand / collapse, click a value to edit it (JSON literals keep their
  type), rename / add / remove keys and items; invalid JSON cannot be
  staged. The raw *JSON* tab is still there.
- **Bytes.** bytea / blob cells show their size and first bytes; *Download…*
  saves them, *Upload file…* stages a file's bytes (PostgreSQL `\x` hex).
- **Pinned results.** A console run now replaces its idle, unpinned result
  (DataGrip's behaviour); pin a result (pin glyph beside its title, or
  right-click → *Pin result*) to keep it, and the next run opens beside it.
- **Charts.** The chart-line button shows any result as a bar / line /
  scatter chart of the loaded page: pick X, one or more Y columns and an
  aggregation (none / sum / count / avg); legend; *PNG* exports the plot.
- **Ask about this result.** The sparkle button sends the result's columns,
  types and statement to the Assistant — sample rows only when *Share
  sample rows* is on. A reply that proposes a chart (a fenced
  `{"chart": "bar", "x": …, "y": […]}` block) gets *Apply chart*.
- **ERD → Open with sample.** A table card's menu and side panel run
  `select * … limit 50` in the source's console; the rows land in Results.
- **Thai in the grid.** Clipping never cuts a tone mark or vowel off its
  consonant, and compact rows got 2 px so stacked marks (ปั้น) are not
  clipped.

![Go to referenced row: an order's customer_id opened the customers table filtered to that customer, the row glowing](docs/screenshots/w4-fk-nav.png)

![Related rows of a customer: tables pointing at it with row counts](docs/screenshots/w4-related.png)

![Whole-table statistics of orders.status in the side pane](docs/screenshots/w4-colstats.png)

![Calendar editor on a timestamptz cell, with boolean and enum cells beside it (Thai titles)](docs/screenshots/w4-editors.png)

![The JSON tree tab of the cell viewer, editing price.promo](docs/screenshots/w4-json-tree.png)

![A pinned console result kept while a newer run replaced the unpinned one](docs/screenshots/w4-pinned.png)

![A grouped bar chart of a console result](docs/screenshots/w4-chart.png)

![Ask about this result: the offline demo reply with Apply chart, the chart applied below](docs/screenshots/w4-ask-result.png)

## W4a — editor: format, editing commands, multi-caret, history, keymap

v3 / W4, editor part (`docs/PLAN.md` → v3; plan §2 "Format SQL", "Query
history", "Read-only สีพื้น", "Keymap page"). The data part of W4 is
W4b, above.

- **Format SQL.** ⌥⌘L formats the selection, or the statement at the caret;
  ⇧⌥⌘L the whole console. Clauses start lines (`SELECT`, `FROM`, `WHERE`,
  `GROUP BY`, `ORDER BY`, `LIMIT`, `JOIN … ON`, `INSERT … VALUES`, `UPDATE …
  SET`, `WITH`), lists of more than one item go one per line indented four
  spaces, `AND` / `OR` lead their lines, subqueries indent as blocks, `CREATE
  TABLE` columns one per line; comments stay where they were (own line or
  end of line), strings / quoted names / `$$` bodies / `:name` parameters are
  never touched. Formatting twice changes nothing. Keyword case is a setting
  (Settings → *SQL keywords*: UPPER / lower / as typed, also in the console's
  *Edit* menu).
- **Editing commands** (console *Edit* menu, palette "Edit: …", keys):
  line comment ⌘/, block comment ⌥⌘/, duplicate ⌘D, move line ⌥⇧↑ / ⌥⇧↓,
  delete line ⇧⌘K, join lines ⌃⇧J, extend / shrink selection ⌥↑ / ⌥↓ (word →
  string / parentheses → statement → everything), rename ⇧F6 (an alias or
  identifier in the statement; an inline box, every use renamed at once).
- **Multi-caret.** ⌘-click adds a caret, ⌥⌘↓ / ⌥⌘↑ add one on the next /
  previous line, ⌘G selects the next occurrence of the word or selection.
  Typing, paste, Backspace / Delete, Enter, Tab and the arrows / Home / End
  (with ⇧ to extend) go to every caret; Esc or a plain click goes back to
  one. The status bar shows the count.
- **Read-only consoles look read-only.** A console on a read-only data source
  gets a tinted background, a coloured left border and a lock in its tab
  title (danger red; yolk while writes are allowed for a while), in both
  themes.
- **History.** The history panel (⌘⇧H) searches by substring or regex (the
  `*` toggle; a bad pattern says why), filters by data source, result (any /
  OK / errors — each entry now remembers whether it failed) and date
  (Today / 7 days / All time). The star pins an entry to **Favorites** at the
  top (double-click renames; saved per workspace in `favorites.toml` with
  name, SQL and data source). Each row: **Rerun** (in the active console when
  it is on the same data source, else a new console bound to the entry's
  source, not run), **Open in console**, **Copy**; a click still pastes.
  **⌘E** opens the recent statements of the active console at the caret
  (filter, ↑↓, ↵ inserts).
- **Keymap.** Settings → *Keyboard shortcuts…* or the palette ("Keymap"):
  every shortcut from one registry (`src/keymap.rs`) — the handlers, menus,
  tooltips and palette read the same table — grouped Console / Grid / ERD /
  Terminal / Navigation / Window, searchable by name or keys. Click a
  shortcut and press new keys (Esc cancels), `+` adds one, right-click
  removes one, ↺ resets a row, *Reset to defaults* resets all. Conflicts
  (same keys where both can fire) are counted and marked red; bare keys are
  refused where you type (console, global). Saved to
  `~/.config/dbreak/keymap.toml`, only what differs from the defaults. New:
  ⌥F12 shows the terminal.

![W4a: Format — the same messy statement before and after ⇧⌥⌘L, side by side](docs/screenshots/w4-format.png)

![W4a: three carets typing at once, the status bar counting them](docs/screenshots/w4-multicursor.png)

![W4a: a console on a read-only (prod) source: tinted, red left border, lock in the tab](docs/screenshots/w4-readonly.png)

![W4a: history with a favorite, OK / error marks, the 7-days filter; the error toast from the statement that failed](docs/screenshots/w4-history.png)

![W4a: the Keymap page — a changed binding clashing with ⌘B, another being recorded](docs/screenshots/w4-keymap.png)

## W3b — schema compare + migration script

v3 / W3 (`docs/PLAN.md` → v3; plan §2 "schema compare + migration script
(dev → prod)"). W3 is complete with it.

- **Open it** from the palette (*Compare schemas…*), the explorer's source /
  schema right-click menu (*Compare with…*) or the ERD Design toolbar
  (*Compare…*: the design is side A). The window picks A and B — data source
  + schema each, same or different engines — connecting a source on demand
  (status with a spinner, then the table count), the direction (`A → B` makes
  B like A, the script runs on B; `B → A` the other way), *include drops*
  (off by default) and what to ignore (comments, index names, column order).
- **The tab** `Compare · A ↔ B` (editor area): on the left the difference
  tree — ● only in the source (added on the target), ● only in the target
  (removed), ● changed — tables expand to columns (type, null, default,
  unique, auto-increment, comment), primary key, indexes and FKs (columns,
  target, on delete / update); a click shows both definitions side by side.
  On the right the **migration script** (read-only, highlighted): a header
  (sides, direction, date, counts, drops left out), then the statements in
  the target's dialect, ordered by dependency (the W3a diff + DDL generator).
  **Open in console** opens a new console bound to the target with the script
  pasted: running it goes through the confirmation dialog, the linter and the
  prod guard like any other statement. **Copy**, **Save as .sql** and
  **Re-compare** (reloads both schemas). Direction and the checkboxes in the
  tab's toolbar recompute at once.
- **Only real differences.** Both sides are normalised first: `int4` =
  `integer` = `INT`, `character varying(20)` = `varchar(20)`, a PG `serial`
  (or identity) = MySQL `int auto_increment` = SQLite `integer primary key`,
  `'new'::text` = `'new'`. Across engines types compare by family
  (`timestamptz` = `datetime`, `jsonb` = `json`, `tinyint(1)` = `boolean`,
  `now()` = `CURRENT_TIMESTAMP`; with SQLite every integer is `integer`), and
  the script spells the source's types the target's way. Tables and columns
  match by name (a rename shows as drop + add); indexes and FKs by what they
  do, so engine-invented names do not churn.
- **Drops are opt-in.** With *include drops* off the script leaves out
  `DROP TABLE` / `DROP COLUMN` and lone index / FK / key drops (a changed FK's
  drop + add stays) and the header says how many were left out.
  Auto-increment and column-order differences are listed as comments (the
  script does not change them).

![W3b: shop compared with a drifted copy — 6 differences in 5 tables (a missing column, a changed type, a missing index, a changed FK rule, a table on each side), status selected with both definitions below; the PostgreSQL migration script on the right, 1 drop left out](docs/screenshots/w3-compare.png)

## W3a — ERD Design mode

v3 / W3 (`docs/PLAN.md` → v3; plan item 11 (ข)). The owner's call: start from
a blank design, then edit existing tables on top.

- **Design toggle** in the ERD toolbar. With no design yet the canvas offers
  *New blank design* (a name), *Design from current schema* (seeded from the
  live tables, card positions taken from the read-only diagram) and the saved
  designs of the workspace. The read-only ERD is unchanged when the toggle is
  off.
- **Canvas.** `+ Table`, then click: a card with an `id` key appears there.
  Every column row has a dot on each edge: drag it onto a column of another
  table (or the same one) = a new foreign key, with a small popup for
  *on delete* / *on update*. Click an FK line to select it (side pane: name,
  rules, delete). Right-click a card: add column / delete table. Delete or
  Backspace removes the selection, ⌘Z / ⇧⌘Z undo and redo over the whole
  document (one step per text field or drag).
- **Side pane.** The selected table: name, comment, columns (name, type as
  text with a menu of portable types — integer, serial, numeric(p,s),
  varchar(n), timestamptz, uuid, json… rendered per engine —, null, PK,
  default, reorder, delete), unique flags, indexes (name, columns, unique) and
  its FKs. A rename in place keeps the column's identity, so the diff says
  `RENAME COLUMN`, not drop + add.
- **Pending DDL** (bottom of the side pane): the design diffed against the
  live schema of the data source, as statements in its dialect, updated on
  every edit, with the list of changes. PostgreSQL and MySQL get
  `ALTER TABLE … RENAME COLUMN`, `ALTER COLUMN … TYPE` / `MODIFY COLUMN`,
  `ADD CONSTRAINT … FOREIGN KEY`; SQLite gets `ADD`, `RENAME` and `DROP
  COLUMN`, and a commented *table rebuild needed* block for the rest (never
  run). Statements are ordered by dependency: FK and index drops, table drops
  children first, renames, column changes, new tables parents first (an FK
  cycle becomes a later `ADD CONSTRAINT`; SQLite folds it into the CREATE),
  new indexes and FKs. Reserved words are quoted (`"user"`, `` `order` ``).
  **Apply** goes through the prod guard and the confirmation dialog, runs on
  the source's console session in one transaction where the engine has
  transactional DDL (PostgreSQL, SQLite; MySQL commits each statement, the
  dialog says so) and refreshes the explorer and the diagram; after it the
  pane is empty. **Copy DDL** and **Save as .sql** (the usual save picker).
- **Files.** A design is `<workspace>/erd/<name>.design.json` (version 1,
  stable key order), autosaved a moment after each change; *Save* writes it
  at once. A design only ever drops tables it created or was seeded with, so
  drawing a blank design over a schema with other tables never drops them.

![W3a: a blank design — three tables and two FKs, the breads table in the side pane, CREATE TABLE statements in the Pending DDL pane](docs/screenshots/w3-design.png)

![W3a: designed from the shop schema — customers.full_name renamed in place and phone added; the pane shows RENAME COLUMN + ADD COLUMN](docs/screenshots/w3-design-alter.png)

## W2c — Import from CSV, Go to anything, Find in files

v3 / W2 extras (`docs/PLAN.md` → v3; plan §2 "Import CSV", "Find in files /
Find usages", "Go to … columns / views / functions"):

- **Import from CSV.** Right-click a table → *Import from CSV…* (into it), a
  schema → *Import from CSV…* (new table), the palette, or drop a `.csv` on
  the window while the explorer is open. The window looks like the Export
  window: the file, the format the sniffer guessed (delimiter `,` `;` Tab `|`,
  quote, header row, null text), new table (schema + name from the file) or
  existing table (+ *truncate first*), a mapping grid (include, file column,
  guessed type, target column, SQL type) and a 10-row preview. Text is UTF-8
  (a BOM is dropped; other bytes are replaced with a warning). Types come from
  the first 1 000 rows: bool / int / bigint / float / date / timestamp / text,
  nullable, longest value; `007` stays text. The import runs in one
  transaction on the source's console session with a progress bar and Cancel
  (rollback): PostgreSQL streams `COPY … FROM STDIN` (12 001 rows in ~80 ms
  on the demo DB), SQLite and MySQL send 500-row `INSERT`s with bind
  parameters. MySQL commits `CREATE TABLE` by itself, so a cancelled import
  there keeps the empty table. The prod guard refuses closed sources;
  staging (and prod with writes open) asks through the confirmation dialog
  first, which shows the CREATE / COPY statements.
- **Go to anything (⌘K).** Besides commands and tables the palette now lists
  every column as `table.column` (schema first outside `public` / `main`),
  views and functions / procedures (PostgreSQL, MySQL; they open their DDL)
  and saved query files, each with a badge. Picking a column opens its table,
  scrolls the column into view and flashes its header.
- **Find in files (⌘⇧F).** A `Find` tab in the tool window searches the
  open consoles (unsaved text included), the workspace's `queries/*.sql`,
  snippets, and schema objects (table and column names, view definitions,
  function bodies), with match case / whole word / regex. It runs on a
  thread (Stop), groups hits per file / snippet / object and highlights the
  match; Enter or a click opens the console at that line (match selected) or
  the table / column / DDL. *Find usages* on a table or column in the
  explorer is the same search, pre-filled with `(?:menu\.)?price`-style
  patterns so both qualified and bare uses show up.

![W2c: Import from CSV — sniffed format, new table, mapping with guessed types, preview with Thai text, a quoted comma and an empty cell](docs/screenshots/w2-import.png)

![W2c: Find usages of menu.price — the console, the menu table, a view and other tables](docs/screenshots/w2-find.png)

![W2c: Go to anything — columns, a view and its DDL for "price"](docs/screenshots/w2-goto.png)

![W2c: picking a column opens the table with the column in view and its header flashing](docs/screenshots/w2-goto-col.png)

## W2b — custom title bar, right-click menus

v3 / W2 items 3 and 5 (`docs/PLAN.md` → v3):

- **Title bar.** On macOS the native title bar is transparent and the window
  content fills it: the red / yellow / green buttons stay where macOS puts
  them, inside DBreak's top bar (the logo moves right of them). Empty top-bar
  space drags the window; a double-click toggles maximise. In full screen the
  space for the buttons goes away with them. Linux / Windows: no OS
  decorations, and the bar draws minimise / maximise / close at the right.
  Fallback: **Settings → Title bar → use the system title bar** (or the
  palette's *Title bar: system*) brings the OS title bar back on the next
  start; `DBREAK_TITLEBAR=native|custom` overrides it for one run.
- **Right-click menus in the explorer, four levels.**
  - *Table / view:* Open (reuses its tab) · Open in new tab · New console with
    `select * from …` · Copy name · Copy qualified name · Paste name into
    console · Show DDL · Show in ERD (the schema's diagram of that source, the
    table selected) · ERD of table + neighbours · Export data… (the Export
    window on the whole table) · Import from CSV… (W2c) ·
    Rename… / Truncate… / Drop… (tables) · Refresh.
  - *Schema:* New console (with `set search_path` / `use` typed in, not run) ·
    ERD of schema · Export all tables… (one CSV per table into a folder you
    pick) · Copy name · Refresh.
  - *Data source:* Connect / Disconnect · New console · Refresh · Edit… ·
    Duplicate… · Copy URL (never the password) · Open terminal here (in-app) ·
    Open in external terminal · Properties (read-only summary) · Delete….
  - *Column* (expand a table): Copy name · Filter by this column (opens the
    table with the filter draft on that column, value focused) · Show in ERD.
- **Writes stay guarded.** Rename (`ALTER TABLE … RENAME TO …` per dialect;
  MySQL keeps the schema on the new name), Truncate and Drop go through the
  prod guard and always show the confirmation dialog; the explorer refreshes
  once they ran. Deleting a data source uses the same dialog.

![W2b: the macOS window buttons inside DBreak's top bar](docs/screenshots/w2-titlebar.png)

The three buttons in this shot are stand-ins painted by the screenshot mode:
macOS draws the real ones outside the app's framebuffer, so a self-taken
screenshot would show an empty gap there.

![W2b: right-click on a table — open, console, copy, DDL, ERD, export, rename / truncate / drop](docs/screenshots/w2-menu-table.png)

![W2b: right-click on a data source — connect, console, edit, copy URL, terminals, properties, delete](docs/screenshots/w2-menu-source.png)

## W2a — built-in terminal

The first half of v3 / W2 (`docs/PLAN.md` → v3, item 2 (a)):

- **Terminal tab in the tool window.** Your shell (`$SHELL` as a login shell,
  else `/bin/zsh`, else `/bin/sh`) in a PTY, drawn by DBreak itself in IBM
  Plex Mono: 16 ANSI colours tuned per theme, 256 colours, truecolor, bold /
  dim / italic / underline / inverse, wide characters and Thai. A strip of
  terminal tabs (`+` new, `×` close, middle-click closes) with `shell · folder
  cols×rows` on the right; closing the last one brings back the *Open
  terminal* buttons.
- **Keys.** Click the grid to type (a thin mint frame shows focus); Esc Esc
  or a click elsewhere gives the keys back to the app, so ⌘K, ⌘J and the other
  shortcuts work as before. While focused: text, Enter, Backspace, Tab,
  arrows, Home / End, PgUp / PgDn, F-keys, Ctrl+letter (Ctrl+C = interrupt),
  ⌘C copies the selection, ⌘V pastes, ⌘K clears screen and history.
- **Mouse.** Drag selects by cell (copy with ⌘C); the wheel scrolls the
  history (5 000 lines), or sends arrow keys in full-screen programs. The PTY
  follows the pane size.
- **Open terminal here** (activity bar popup, the data source's right-click
  menu, the terminal icon in the status bar, the palette) now opens a tab
  with the source's environment (`PGHOST` … / `MYSQL_*`, never a password) and
  types its pre-connect command first, in the background. *Open in external
  terminal* keeps the V6 behaviour; *Copy connection command* is unchanged.
- **Limits:** no ligatures, no image protocols (sixel / kitty), full-screen
  programs (vim, htop, less) are best-effort; mouse reporting and resize
  polish are W2b.

![W2a: Open terminal here on breakfast-prod — psql connects from the environment alone and lists the tables](docs/screenshots/w2-terminal.png)

![W2a: the colour test — 16 ANSI colours and their bold forms, attributes, Thai, the 256-colour cube and a truecolor gradient](docs/screenshots/w2-terminal-colors.png)

## W1b — editor area + tool window, transpose grid, ERD target

The rest of v3 / W1 (`docs/PLAN.md` → v3, items 6, 10 and 11a):

- **Two dock zones.** The *editor area* on top holds consoles, tables and DDL
  opened from the explorer (each a tab next to the console; double-click still
  reuses an open tab), ERDs and the Assistant. The *tool window* below holds
  **Results** — the results of the console in front, with their own strip, so
  switching consoles switches the results — **Output**, **Problems** (the
  linter's findings for the active console as you type; click one to jump to
  its statement) and **Terminal** (for now the *Open terminal here* button; the
  built-in terminal is W2). Collapse the tool window with its arrow or ⌘J; its
  height comes back on expand and is saved with the layout.
- **Results placement** (Settings → Results, or the palette): *Bottom pane*
  (default) or *Under editor*, the pre-W1b look with the Results panel inside
  the console tab. `DBREAK_RESULTS=inline|bottom` overrides it for a run. A
  layout saved before W1b is replaced by the default once (Output says so).
- **Transpose = the whole page.** Columns become rows (name + type on the
  left, click to sort, the usual column menu), rows become columns `#1 #2 …`
  with horizontal scroll; editing, Set NULL, copy, find, filter chips and
  paging work as before and map back to the real row and column. The old
  one-row form is now the **Record view** button (and palette command); the
  Record panel dock tab is still there.
- **ERD says where it points.** The tab reads `ERD · <source> / <schema>`, a
  pill in the canvas corner shows the source in its colour with DEV / STAGING
  / PROD and the schema, and source + schema dropdowns in the toolbar switch
  the diagram at once (positions stay per source in `<ws>/erd/<source>.json`;
  a schema never seen gets a fresh auto-layout).

![W1b: three tables from the explorer beside the console, the query's result in the bottom Results pane, Problems (1)](docs/screenshots/w1-layout.png)

![W1b: transpose — columns as rows, rows as columns, sorted by price on the server, a filter chip and a staged edit](docs/screenshots/w1-transpose.png)

![W1b: Record view — the selected row as column | value, one edit staged](docs/screenshots/w1-record.png)

![W1b: the ERD of breakfast-prod / shop with its red PROD badge and the source / schema dropdowns](docs/screenshots/w1-erd.png)

## W1a — DBreak

The project has a new name: **DBreak** (say "dee-break": DB + breakfast) and a
new logo — three fluffy pancakes (a data stack) with a fried egg on top. The
first v3 phase (`docs/PLAN.md` → v3) is the everyday stuff:

- **Rename.** Binary `dbreak`, switches `DBREAK_*` (the old `DATAFASTZ_*` names
  still work for one release and print a deprecation line in Output), config in
  `~/.config/dbreak` — moved once from `~/.config/datafastz` on the first start
  (Output says what happened; nothing moves when both exist), keychain service
  `dbreak` (a password missing there is read once from the old `datafastz`
  service and saved again), Postgres `application_name=dbreak`.
- **No duplicate table tabs.** Double-click (or Open) on a table that already
  has a tab for the same source + schema + table switches to that tab and its
  console. ⌘ double-click or *Open in new tab* opens another.
- **What will Cmd+Enter run?** The statement under the caret (or the
  statements the selection touches) gets a faint tint and a mint bar in the
  gutter, every frame.
- **Confirmation dialog + linter.** One dialog — source name and colour, why it
  asks, the SQL that will be sent, rows when known — before a grid Submit that
  deletes rows or updates more than one, DML / DDL from a console on a
  `staging` source, the new **Truncate…** / **Drop…** in the table menu, and
  Commit of a manual transaction that ran DML. The linter adds red warnings for
  UPDATE / DELETE without WHERE, DROP, TRUNCATE, ALTER … DROP COLUMN, and a
  SELECT without LIMIT on a table estimated at over a million rows.
  *Don't ask again for this source* is saved in `workspace.toml` (and a toggle
  in the connection editor); it is never offered for prod and never silences a
  WHERE-less UPDATE / DELETE.
- **Export window.** CSV, TSV, JSON, SQL INSERT, SQL UPDATE, Markdown table and
  Excel `.xlsx`; the current page, the whole result (streamed through the
  server-side cursor) or the selected rows; delimiter, header row, quote all,
  null as, transpose; to a file (native save dialog, last folder remembered),
  the clipboard or a new console (SQL formats); a 5-row preview; and a
  **Downloads** button for the old one-click save. ERD SVG / PNG export uses
  the same save dialog.

![W1a: the statement under the caret is tinted, with a mint bar in the gutter](docs/screenshots/w1-highlight.png)

![W1a: DELETE without WHERE stops at the confirmation dialog with a red warning](docs/screenshots/w1-confirm.png)

![W1a: the Export window — CSV with ";" and NULL, preview of 5 rows](docs/screenshots/w1-export.png)

![W1a: About DBreak with the new logo](docs/screenshots/w1-about.png)

## V6 — assistant, terminal, MCP

The last phase connects DBreak to the tools around it. Three pieces:

**Assistant** — a dock tab (the sparkle in the activity bar, or **Cmd+I**
"write a query"). It talks to the **Claude API** (Messages API, streamed; key in
the OS keychain or `ANTHROPIC_API_KEY`) or a local **Ollama** model (works
offline). Each turn it sends the dialect, a schema summary of the console's data
source (tables, columns, foreign keys — cut to key columns when the schema is
big), the console text or selection and the last error. The current result's
first 5 rows go only when you turn on *share sample rows*. Host, user and
password are never sent. Replies that propose SQL get **Insert into console**,
**Replace selection** and **Run**; Run goes through the normal console path, so
the prod guard applies, and it is disabled for write statements on prod /
read-only sources. The assistant never runs anything by itself. Error banners
get **Explain this error** / **Fix it**, plan tabs get **Explain plan**. Token
usage and latency sit under each reply.

![V6: the assistant proposes a query for "top 5 menu items by quantity in the last 7 days"; Run put it in the console and the result is below](docs/screenshots/v6-assistant.png)

![V6: a typo (nme) fails; "Fix it" on the error banner sends the error, schema and statement, and the assistant answers with the corrected query](docs/screenshots/v6-ai-error.png)

**Terminal** — "Open terminal here" (activity bar, palette) opens the OS
terminal (Terminal.app / iTerm2 / any app name on macOS, `$TERMINAL` or
x-terminal-emulator on Linux, Windows Terminal or cmd) in the workspace folder
with the source's `PGHOST`/`PGPORT`/`PGUSER`/`PGDATABASE` (`MYSQL_HOST`/…,
`DBREAK_SQLITE`) set — never the password; psql / mysql ask for it or use your
`.pgpass` / option file. A per-source **pre-connect command** (e.g.
`cloud-sql-proxy …`) runs first. "Copy connection command" gives the matching
`psql` / `mysql` / `sqlite3` line.

![V6: the terminal popup for a prod source: environment, pre-connect command and the psql line](docs/screenshots/v6-terminal.png)

**MCP server** — Claude Code, Claude Desktop or any MCP client can look at your
data sources, read-only. Tools: `list_sources`, `list_tables`,
`describe_table`, `run_query` (one statement, up to `limit` rows, default 100),
`explain` (no ANALYZE), `get_erd` (the ER model as JSON); resource
`schema://<source>`. A statement must start with a read verb, contain no
write / session words and pass the dialect's classifier; on top of that every
MCP session is opened read-only. Two ways to run it:

```sh
claude mcp add dbreak -- /path/to/dbreak --mcp            # stdio, no window
claude mcp add dbreak -- /path/to/dbreak --mcp --workspace shop
claude mcp add --transport http dbreak http://127.0.0.1:7341/mcp   # while the app runs
```

`--mcp` loads the workspace's saved sources (passwords from the keychain) plus
`PG*` / `DBREAK_SQLITE` / `DBREAK_MYSQL`, logs to stderr and serves on
stdin/stdout. The HTTP server is off by default (Settings → MCP server); it
listens on 127.0.0.1 only, checks the `Host` header and refuses browser
`Origin`s. Every call shows in the Output panel and a status-bar **MCP** chip
appears while it runs. Settings → MCP server shows the exact lines to paste.

![V6: Settings — assistant provider, model, masked API key, Ollama URL, system prompt, sample-rows toggle; MCP server toggle](docs/screenshots/v6-settings.png)

## V5 — dialects

V4 drew one engine; V5 speaks three. A `Driver` trait (one session: run,
page, submit, export, cancel, read-only) and a `Dialect` trait (pure SQL-text
rules: quoting, literals, placeholders, paging, type kinds, EXPLAIN, the
read/write classifier) sit under the same UI. PostgreSQL moved behind them
unchanged; SQLite and MySQL / MariaDB are new. The editor's **Type** selector
switches the fields (SQLite: a file, "Create new…" or "In-memory"; the others:
host, port, TLS, SSH), and `mysql://` / `mariadb://` URLs fill it in.

![V5: a SQLite file (demo/shop.sqlite): select * from orders in the console, its ER diagram beside it](docs/screenshots/v5-sqlite.png)

![V5: MySQL 8: the orders table open and the EXPLAIN FORMAT=JSON plan of a join as a tree, the full table scan highlighted](docs/screenshots/v5-mysql.png)

![V5: three engines in one explorer — PostgreSQL, SQLite and MySQL, each with its glyph and badge](docs/screenshots/v5-engines.png)

| | PostgreSQL | SQLite | MySQL / MariaDB |
|---|---|---|---|
| connect | host · TLS (native-tls) · SSH tunnel | file or `:memory:` (shared per source) | host · TLS (native-tls, `prefer` falls back) · same SSH tunnel |
| introspection | `pg_catalog`, all schemas | `sqlite_master` + `pragma_*`, schema `main` | `information_schema`, the chosen database (or all user schemas) |
| row-count badge | `reltuples` estimate | `count(*)` capped at 1,000,000 | `table_rows` estimate |
| DDL view | generated from the catalog | the stored `CREATE` text + its indexes | `SHOW CREATE TABLE / VIEW` |
| table paging | `offset … limit 501` | `limit 501 offset …` | `limit 501 offset …` |
| `:name` parameters | inlined as literals | bound (`?1`, `?2`) | bound (`?`, binary protocol) |
| edit rows (submit) | by primary key, else `ctid` | by primary key, else `rowid` | by primary key; no key = read-only grid |
| explain | JSON tree (+ ANALYZE) | `EXPLAIN QUERY PLAN` steps (no costs) | `FORMAT=JSON` tree; ANALYZE = the indented tree with actual rows |
| cancel | cancel request | `sqlite3_interrupt` | `KILL QUERY` from a 2nd connection |
| read-only session | `default_transaction_read_only` | `SQLITE_OPEN_READ_ONLY` (file) / `query_only` (memory) | `SET SESSION TRANSACTION READ ONLY` |
| prod guard (app side) | ✓ | ✓ (`pragma x = y` counts as a write) | ✓ (`SET GLOBAL` counts as a write) |
| export (whole result) | server-side cursor | one pass on the blocking pool | streamed result |
| ERD / graph | ✓ | ✓ | ✓ |
| completion | PostgreSQL keywords | SQLite keywords | MySQL keywords |

Missing pieces are hidden, not errors: an engine without a plan we can draw
gets a "Plan not available" tab, a grid without a row identity stays
read-only, SSH / TLS fields disappear for SQLite.

Try it:

```sh
demo/sqlite.sh                       # builds demo/shop.sqlite (git-ignored)
demo/mysql.sh                        # MySQL 8 in Docker on 127.0.0.1:33069
DBREAK_SQLITE=demo/shop.sqlite \
DBREAK_MYSQL=mysql://breakfast:breakfast@127.0.0.1:33069/breakfast \
  cargo run --release                # both appear in the explorer, unsaved
```

Screenshots: `DBREAK_DEMO=sqlite` (with `DBREAK_EDITOR="select * from orders"`),
`mysql`, `engines` (all three sources set). Live tests:
`DBREAK_TEST_MYSQL=mysql://… DBREAK_TEST_PG=postgres://… cargo test live -- --ignored`.

## V4 — ERD

V3 put many databases side by side; V4 draws them. Every data source gets an
ER diagram and a relationship graph, drawn on egui's own painter (no graph
crate), built from the schema the app already introspects.

![V4: the shop schema as an ER diagram, orders selected: its relations and neighbours stay bright, the rest dims, the side pane lists its columns, indexes, constraints and relations](docs/screenshots/v4-erd.png)

- **diagram**: one card per table with its name, a row-count badge (planner
  estimate) and its columns: key icon for primary keys, link icon for foreign
  keys, the type in a muted colour. "Columns: All / Keys only" shrinks the
  cards to their keys.
- **relations** are bezier curves from the FK column's row to the referenced
  column's row, with information-engineering ends: a crow's foot for many,
  two bars for 1:1 (the FK columns are unique), a circle when the FK is
  nullable. Hover a curve for `orders.customer_id → customers.id (on delete restrict)`.
- **highlight related**: click a table and its relations and neighbours stay
  bright while everything else dims; shift-click adds tables; the FK / key
  rows on lit relations are tinted. Hovering a table does the same while
  nothing is selected.
- **auto-layout**: a layered layout along the FK direction (referenced tables
  on the left), cycles and self-references handled, rows ordered to cut
  crossings, tables without relations in a grid underneath. Deterministic,
  computed once per schema load; "Re-layout" starts over.
- **canvas**: drag the background or scroll to pan; ctrl+scroll / pinch to
  zoom to the cursor (10 %–400 %); Fit (`F`), 100 %, `+` / `-`, `Esc` clears the
  selection; a minimap in the corner (click or drag it to move). Drag cards
  (shift-click several, drag them together); positions are saved per data
  source in `<workspace>/erd/<source>.json`.
- **side pane** for the selected table: columns with flags, indexes,
  constraints, "References" and "Referenced by" (click one to jump), and
  Open table / New console: select * / Show DDL. Right-click a card for the
  same actions plus "Focus with neighbours"; double-click opens the table.
- **scope**: the whole schema, or a table and its neighbours 1–3 hops away
  (explorer → right-click a table → "Show in ERD (with neighbours)").

![V4: orders and its direct neighbours](docs/screenshots/v4-erd-focus.png)

- **relationship graph** (toggle Diagram / Graph): tables as circles sized by
  row count, arrows along FKs, a force layout that settles in about a second
  and then stays put. Same selection, highlight, pan and zoom; hover a circle
  for its name, rows and links.

![V4: the relationship graph of the shop schema](docs/screenshots/v4-graph.png)

- **export**: "Export…" saves SVG (shapes and text, one `<path>` per relation,
  readable in any browser or editor) or PNG at 2× to `~/Downloads`, with a
  toast. The PNG is our own SVG rasterised with resvg, so both match the
  canvas. Example: [`docs/screenshots/v4-erd.svg`](docs/screenshots/v4-erd.svg).
- Open it from the activity bar (graph icon), the palette ("Show ERD",
  "Show ERD of schema …", "Show relationship graph") or the explorer
  (right-click a schema → "ERD of schema"). Light theme too:

![V4: the same diagram in the light theme](docs/screenshots/v4-erd-light.png)

## V3 — workspace

V2 made one database pleasant; V3 puts several of them side by side. A
workspace holds data sources, consoles saved as files and the layout, so
closing the app and opening it again brings everything back.

![V3: a dev and a prod source in the explorer, a console bound to dev, the source switcher in the top bar](docs/screenshots/v3-sources.png)

- **data sources** live in `workspace.toml`: name, group (dev / staging / prod),
  colour, host, port, user, database, SSL mode, read-only, SSH tunnel.
  Passwords never go in the file: they go to the OS keychain (service
  `dbreak`, account = the source id) through the `keyring` crate (macOS
  Keychain, Windows Credential Manager, Secret Service on Linux). If the
  keychain refuses, the password is kept for the session only and the editor
  says so. `PG*` variables still work: they add an unsaved `env` source.
  macOS may ask again for keychain access after a rebuild, because the binary
  is unsigned and its signature changes.
- **explorer with many roots**: each source is a root with its colour dot,
  group label and a lock when it is guarded; expanding a root connects it
  lazily. Right-click: Connect, Disconnect, Edit, Duplicate, Delete,
  New console here, Reload schema. Schema, DDL and completion come from the
  console's own source.
- **consoles are bound to a source**: a dropdown in the console header switches
  it (the session reconnects), `+` and "New console here" make new ones, result
  tabs remember where they came from ("from breakfast-prod" on hover) and
  history rows show the source name.
- **prod guard**: a source in the `prod` group, or one marked read-only, is
  red, shows READ-ONLY in the console header and the status bar, and has grid
  editing off. Statements are classified by their first keyword (strings,
  comments and `$$` bodies skipped; `select … into`, a `with` that writes and
  `explain analyze` of DML count as writes). Writes are refused before anything
  reaches the server, with "Allow writes for 10 minutes…" behind a confirm. The
  session itself also runs with `default_transaction_read_only=on`, switched off
  only during that window, so the server enforces the guard too.

![V3: an UPDATE on the prod source is refused before it reaches the server](docs/screenshots/v3-readonly.png)

- **connection editor**: paste a `postgres://user:pw@host:5432/db?sslmode=require`
  URL and the fields fill in (the password goes to the keychain); Test
  connection reports the server version, connect time and a round trip; Save,
  or Save & connect.
- **TLS** through `native-tls` (system trust store): `disable`, `prefer`,
  `require` (encrypt, do not verify, like libpq) and `verify-full` (chain and
  host name; chain only through an SSH tunnel).
- **SSH tunnel** through `russh`: a local port forwarded to the database as seen
  from the SSH host. Auth with a key file without passphrase, or the ssh-agent.
  Host keys are checked against `~/.ssh/known_hosts`; an unknown host is
  refused (ssh to it once from a terminal first).

![V3: the connection editor after Test connection](docs/screenshots/v3-editor.png)

- **consoles are files**: each console is
  `workspaces/<ws>/queries/<name>.sql`, saved one second after you stop typing
  (and on exit). The Queries panel (SQL icon on the left) opens, renames,
  deletes and creates them.
- **snippets**: `snippets.toml` in the workspace (`sel`, `cnt`, `lim`, `exa`
  to start with); type the abbreviation and press Tab.
- **status bar**: source dot and name, READ-ONLY / writes open, transaction
  mode, rows · ms, caret, theme. The top-bar chip is now a source switcher.
- **workspaces**: `~/.config/dbreak/workspaces/<name>/` with
  `workspace.toml`, `layout.json`, `settings.json`, `snippets.toml` and
  `queries/`. Palette → "Switch workspace…" / "New workspace…", or start with
  `--workspace <name>` (default `default`). Switching opens a new window
  process for that workspace. The old `layout.json` / `settings.json` move into
  `workspaces/default/` once.

## V2 — data table

V1 rebuilt the look; V2 makes the result grid something to work in every day:
sort, page, add, look at and copy rows without scrolling or reading the Output
tab.

![V2: orders sorted by qty desc, then menu_id asc; the staged note follows its row](docs/screenshots/v2-sort.png)

- **sort** by clicking a header (asc → desc → off), Shift+click adds a second
  key; an arrow and the key index sit in the header. Explorer tables sort on the
  server (`ORDER BY`, from page 1); console results sort the loaded rows on the
  client with a typed comparator (numbers numeric, dates chronological, text
  case-folded, NULLs last). Staged edits stay with their row: the grid keeps a
  display order over the data, it never moves the data.
- **pagination bar** under the grid: `1–500 of 2,503`, first / prev / next /
  last, rows per page (50 … 5,000), go to row. Unknown totals show `500+` with a
  `count` button that runs `select count(*)`.
- **new rows** go below the selected row (or on top), scroll into view and open
  the first editable cell. Cmd+N adds, Cmd+Delete deletes the selected rows.
- **transpose** (toolbar or palette) turns the current row into a form;
  **Record** is a dock tab on the right that follows the selection, editable.
- **cell viewer** (double-click a long value, or Enter): Text, JSON (validate,
  format, compact, highlighted), Hex for bytea, Image for PNG / JPEG bytes, and
  a small date-time helper (UTC, local, epoch, now). Stage the change from there.
- **filter**: a free `where` box plus chips (`column op value`, ten operators);
  server-side for explorer tables, "page only" for console results. Cmd+F finds
  in the page with highlights and next / prev.
- **copy as** TSV (Cmd+C), CSV, JSON, INSERT, Markdown or column names, from a
  cell, a dragged / Shift+clicked range, or the cell menu (which also filters by
  the value, sets NULL / DEFAULT and clones or deletes the row).
- **export the whole result** to CSV, JSON, SQL INSERT or SQL UPDATE: streamed
  through a server-side cursor in a read-only transaction, with a row counter
  and Cancel. Files go to `~/Downloads` (`DBREAK_EXPORT_DIR` overrides).
  Page-only clipboard copies stay in the same menu.
- **errors next to the grid**: a red banner with the message, the failing
  statement behind "show statement", and dismiss; the toast and the Output log
  stay.
- **column prefs**: widths per table remembered, hide / show columns from the
  header menu, freeze the first column, compact / normal density; saved in
  `settings.json`.

| | |
|---|---|
| ![filter chips and find](docs/screenshots/v2-filter.png) | ![JSON cell viewer](docs/screenshots/v2-viewer.png) |
| `where price > 50` + two chips, Cmd+F `เมนู 45` (3 / 8) | cell viewer, JSON tab |
| ![record panel](docs/screenshots/v2-record.png) | ![transpose](docs/screenshots/v2-transpose.png) |
| Record dock tab beside the grid | transposed row with a staged edit |
| ![new row](docs/screenshots/v2-newrow.png) | ![image viewer](docs/screenshots/v2-viewer-image.png) |
| new row under the selection, name cell open | bytea shown as an image |
| ![export](docs/screenshots/v2-export.png) | ![FK error banner](docs/screenshots/v2-fk.png) |
| whole table exported to CSV (2,502 rows) | submit hits a foreign key: banner + statement |

## V1 — new shell

R1–R5 rebuilt the behaviour; V1 rebuilds the look. Same features, new frame:
a VS Code / Zed style IDE on our own small design system, still pure egui.

- **design system** (`src/ui/`): tokens for a dark base (#0F1117, surfaces
  #161922 / #1E2230, 1 px borders, radius 6), mint accent #A6E6D9, yolk #FFC800
  for staged edits and keys, red for errors; a matching light theme. Inter for
  the UI, IBM Plex Mono for code and data, IBM Plex Sans Thai Looped as the
  fallback of both. Phosphor icons everywhere, each with a tooltip.
- **shell**: top bar (connection chip with its menu, Run, Explain / analyze,
  Auto/Manual, tx state), activity bar (Explorer, Queries, Settings; click
  again to hide the side panel, Cmd+B), status bar (connection, tx mode,
  rows · ms, caret line:col, theme).
- **dock** (egui_dock): consoles as tabs on top, every result its own tab
  below; History and Output dock too. Drag tabs to split or move them. The
  layout is saved to `~/.config/dbreak/layout.json`, theme and side panel to
  `settings.json`.
- **command palette** (Cmd+K or Cmd+Shift+P): fuzzy search over commands and
  "go to table" / "show DDL" for every table.
- **toasts** bottom-right for errors, submits and copies; they hide by
  themselves (errors stay longer).
- **grid**: column type under the name, key icons for PK / FK, soft stripes,
  NULL in dim italics, numbers right-aligned in mono and text proportional,
  staged cells with a yolk border, a tinted selected row.
- **result toolbar** in groups: paging · reload + filter · +row / −row / revert
  / preview / **Submit** with an "N changes" badge (flat and faint when there is
  nothing to submit) · stats / export.
- **light theme**: the sun/moon button in the top bar, the palette, or
  `DBREAK_THEME=light`.

| | |
|---|---|
| ![light theme](docs/screenshots/v1-light.png) | ![command palette](docs/screenshots/v1-palette.png) |
| light theme | command palette, typing `men` |

What we did and what broke on the way: [`docs/devlog.md`](docs/devlog.md).

## Release history

### R5 "as close as we get"

New in R5:

- **execution plan**: Explain / Explain analyze (Cmd+Shift+E) run
  `EXPLAIN (FORMAT JSON)` on the statement at the caret and draw the tree:
  node, own cost with a bar, estimated rows, width, actual rows when
  analyzed (red when off by more than 10×), Filter / Index Cond / Sort Key on
  hover, Copy JSON
- **error prompt in a chain**: statements run one at a time; when one fails
  and more are queued the panel under the editor asks **Stop / Retry /
  Ignore / Ignore all** (DataGrip has no "stop on error" setting either — it
  asks every time)
- **results in editor** (notebook-like): each statement's result under the
  text in statement order, 8 rows each, `hide` per result; egui cannot embed
  widgets inside a text box, so they stack below it instead of inline
- **column statistics** (Stats in the result toolbar): rows, nulls,
  distinct, min, max, avg of the selected column over the page, client side
- error messages now say `Position: 15` instead of a debug dump

Not done, on purpose: other dialects (SQLite / MySQL) — `db.rs` is Postgres
only and a dialect layer is its own project; compare-two-results; our own
redesign of the look (next series).

![DBreak R5: explain analyze plan](docs/screenshots/r5-plan.png)
![DBreak R5: a failing statement in a chain, results under the editor](docs/screenshots/r5-chain.png)

### R4 "sessions, history, export"

- **several consoles**, each with its own connection and its own transaction
  (`+` or Cmd+T; a console in a manual transaction shows `[tx]`), exactly the
  multi-session behaviour we saw in the Postgres log when DataGrip opens a
  second console
- **query history** (History / Cmd+Shift+H): every statement run, with time
  and console, persisted to `~/.config/dbreak/history.jsonl` (last 500);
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

![DBreak R4: two consoles, history panel and a parameter prompt](docs/screenshots/r4-history.png)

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

![DBreak R3: completion after an alias](docs/screenshots/r3-complete.png)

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

The first start opens the connection editor; add a data source there. The
usual libpq variables still work: setting `PGHOST` adds an unsaved `env` source
and connects it at start:

```sh
PGHOST=localhost PGPORT=5432 PGUSER=me PGPASSWORD=secret PGDATABASE=mydb cargo run --release
```

Developer switches: `DBREAK_AUTORUN=1` runs the console once after connecting,
`DBREAK_EDITOR="select …"` presets the console text,
`DBREAK_SCREENSHOT=path.png` saves a frame once results arrive and quits,
`DBREAK_THEME=light|dark` overrides the saved theme,
`DBREAK_DEMO=stage|submit|table:<name>|ddl:<name>|complete|history|plan|chain|palette` scripts grid
edits / an explorer-opened table / a DDL tab / the completion popup / a second console with the history panel and a parameter prompt / an explain-analyze plan / a failing chain with results in editor / the command palette (used for the screenshots in `docs/` and smoke tests).
V2 adds `sort|newrow|transpose|record|viewer|viewer-image|filter|export|fk` (the `v2-*.png` shots; `fk` tries a delete that a foreign key refuses, and is rolled back),
and `DBREAK_EXPORT_DIR=dir` changes the Downloads folder of the Export window's one-click button.
V3 adds `sources` (a dev and a prod copy of the env source), `readonly` (an UPDATE refused on prod), `readonly-allow` (the same, then writes allowed and the statement rerun) and `editor` (the connection editor after Test connection) — the `v3-*.png` shots.
V4 adds `erd` (the `shop` schema with `shop.orders` selected), `erd-light`, `erd-focus` (orders + 1 hop), `graph` and `erd-export` (writes `$DBREAK_ERD_OUT`, default `docs/screenshots/v4-erd.svg`, plus a PNG when `DBREAK_ERD_PNG=path` is set, then quits) — the `v4-*` shots; they need `demo/seed-erd.sql`, which `demo/up.sh` loads.
Demo and screenshot runs never read or write the saved workspace and never touch the keychain (passwords stay in memory);
`DBREAK_KEEP_STATE=1` makes them persist anyway (use it with a throwaway `HOME`).
`DBREAK_KNOWN_HOSTS=file` checks SSH host keys against another known_hosts file.
V5 adds `sqlite`, `mysql` and `engines`; V6 adds `assistant`, `ai-error`, `settings-ai` and `terminal` (the `v6-*.png` shots; the assistant answers from canned replies, no network, no key).
W1a adds `highlight`, `confirm` (nothing is run), `about`, and `export` now opens the Export window (the `w1-*.png` shots).
W1b adds `layout` (three tables beside the console, a result in the bottom pane, a linter finding), `transpose` is the whole-page grid and `record` the Record view, and `erd` draws the prod copy of a dev + prod pair; `DBREAK_RESULTS=inline|bottom` overrides the results placement.
W2a adds `terminal` (an in-app tab for a prod copy of the env source: `psql` connects from the environment, then `\dt`; it needs `psql` on PATH or Homebrew's `libpq`) and `terminal-colors` (the colour test) — the `w2-*.png` shots; both run `/bin/sh` with a plain prompt in a folder under the temp dir, never your shell's rc files. The V6 popup shot `v6-terminal.png` is kept as it was.
W2b adds `menus` (a table's right-click menu held open → `w2-menu-table.png`), `menus:source` (→ `w2-menu-source.png`), `menus:schema`, `menus:column` and `menus:rename` (Rename public.menu → menus stops at the confirmation dialog; nothing runs); `DBREAK_TITLEBAR=native|custom` picks the title bar for one run (`w2-titlebar.png` = `DBREAK_AUTORUN=1`, no demo).
W2c adds `import` (the Import window on `demo/import-sample.csv`, new table `public.import_sample`; nothing is imported → `w2-import.png`), `find` (usages of `menu.price` in the Find tab → `w2-find.png`), `goto` (palette with `price` → `w2-goto.png`) and `goto-col` (`shop.reviews.body` opened from Go to → `w2-goto-col.png`); `find` / `goto` want `demo/seed-w2c.sql` (loaded by `demo/up.sh`).
The pre-rename `DATAFASTZ_*` names are still read when the `DBREAK_*` one is unset (deprecated; a line in Output says so).
`--workspace <name>` (or `-w`) opens a workspace other than `default`; `--mcp` runs the MCP server on stdio instead of the window.

The SSH tunnel has a live test that is ignored by default:
`DBREAK_TEST_SSH=user@host:port DBREAK_TEST_SSH_KEY=path PG…=… cargo test ssh_tunnel_live -- --ignored`.

Keys: Cmd+Enter run (in a result: Submit) · Cmd+I assistant: write a query · Cmd+K palette · Cmd+B side panel · Cmd+T new console · Cmd+W close result · Cmd+Shift+H history · Cmd+Shift+E explain · Cmd+Shift+O output · Cmd+J collapse / expand the tool window · Ctrl+Space complete.
In an ERD: F fit · + / - zoom · Esc clear selection · ctrl+scroll / pinch zoom · shift-click add to selection.
In a result: Cmd+F find · Cmd+C copy as TSV · Cmd+A select all · Enter cell viewer · Cmd+N new row · Cmd+Delete delete rows · arrows / Shift+arrows move / extend.

## Roadmap

| Release | Scope |
|---|---|
| R1 | connect, run, paged grid |
| R2 | data grid editing: staged cell edits, submit / revert, DELETE → UPDATE → INSERT, transactions |
| R3 | schema explorer with DDL and completion |
| R4 | sessions, query history, export, `:name` parameters, keymap |
| R5 | explain plan, error chain prompt, results in editor, column stats |
| V1 | new shell: design system, dock, command palette, toasts, light theme |
| V2 | data table: sort, pagination bar, new rows, transpose / record, cell viewer, filter chips + find, copy as / streamed export, error banner, column prefs |
| V3 | workspace: many data sources, keychain, prod guard, connection editor, TLS, SSH tunnel, consoles as files, snippets, workspaces |
| V4 | ERD + relationship graph: layered auto-layout, highlight related, side pane, focus with neighbours, minimap, SVG / PNG export |
| V5 | dialects: `Driver` / `Dialect` traits, SQLite, MySQL / MariaDB |
| V6 | assistant (Claude API / Ollama), open terminal here, MCP server (this one) |
| next | see `docs/PLAN.md` → what's next |

## Fonts

All under the SIL Open Font License 1.1, licence files next to the fonts:

- Inter 4.1 Regular and SemiBold (`assets/fonts/OFL-Inter.txt`), UI text.
  Subset with fontTools to drop its private-use glyphs (U+E000–F8FF), which
  would otherwise shadow the icon font; no other change.
- IBM Plex Mono Regular and IBM Plex Sans Thai Looped
  (`assets/fonts/OFL-IBM-Plex.txt`), code / data and the Thai fallback.

Icons: Phosphor (regular) via the `egui-phosphor` crate, MIT.

## License

MIT — see `LICENSE`.
