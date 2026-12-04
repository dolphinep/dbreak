# DataFastz devlog

## V3 — workspace + many connections (Dec 2026)

**Goal.** PLAN §3-B items 11, 14, 15, §3-D item 22 and §3-G: open two databases
at once, move consoles between them, close and reopen the app and get the
layout and the console files back. Guard prod.

### What we built

- `src/workspace.rs` (pure, tested): `DataSource` (group, colour, SSL mode,
  read-only, SSH), `WorkspaceFile` ↔ TOML, `postgres://` URL parser
  (percent-decoding, IPv6 hosts, `sslmode` / `host` / `port` / … query params),
  workspace paths and the one-time migration, snippets and Tab expansion.
- `src/sql.rs`: `classify` → `Access::{Read, Write}` by the first keyword, with
  strings, comments and dollar quotes skipped; `select … into`, a `with` that
  contains a write, and `explain analyze` of DML are writes; transaction and
  session commands are reads.
- `src/secrets.rs`: keychain through `keyring`, session memory first and as the
  fallback; nothing ever logs a password.
- `src/tunnel.rs`: SSH local port forward through `russh`.
- `src/db.rs`: `ConnectionInfo::from_source`, TLS, tunnel per session,
  read-only sessions, `Request::SetReadOnly`, `test_connection` (version,
  connect ms, round trip ms). Its `Debug` hides the password.
- `src/app/sources.rs`: source state (one introspection worker per source),
  explorer roots and their context menu, console ↔ source binding, the guard
  (refusal panel, confirm window, 10-minute write window), the connection
  editor window.
- `src/app/files.rs`: consoles as `.sql` files with a 1 s debounced autosave,
  the Queries panel, snippets, workspace switching / creation.
- Shell: the top-bar chip is a source switcher, the status bar shows the source
  and READ-ONLY, palette actions for sources, writes and workspaces,
  `--workspace <name>` on the command line.
- Demo modes `sources`, `readonly`, `readonly-allow`, `editor` and the
  `v3-*.png` shots.

### Decisions

- **Keychain: `keyring` 4 with its default backends** (macOS Keychain, Windows
  Credential Manager, Secret Service over zbus). A password read once is kept
  in memory for the session, so the keychain asks at most once. If the keychain
  errors, passwords stay in memory and the editor shows why. Demo, screenshot
  and test runs never touch the keychain (`DATAFASTZ_DEMO` / `SCREENSHOT` set →
  memory only), so nothing prompts during unattended runs.
- **TLS: `postgres-native-tls` + `native-tls`.** It uses the platform's TLS
  and trust store (Security.framework, SChannel, OpenSSL on Linux), so company
  CAs installed in the system just work, and it needs no extra C toolchain on
  macOS / Windows. `prefer` and `require` encrypt without verifying (what libpq
  does); `verify-full` checks the chain and the host name. `verify-ca` is not a
  separate mode: use `verify-full`. Through an SSH tunnel the TLS peer is
  `127.0.0.1`, so `verify-full` checks the chain but not the host name there.
- **SSH: `russh` with the `ring` backend** (`default-features = false`), which
  avoids building aws-lc. Host keys must already be in known_hosts — an unknown
  or changed key is refused with the `ssh` command to run, never trusted on
  first use. Auth: key file without passphrase, or every key the agent offers.
  One tunnel per session (each console and the introspection worker has its
  own); simple, and a dropped tunnel only affects one session.
- **Defence in depth for prod.** The client-side classifier refuses writes
  before sending, and guarded sessions also start with
  `-c default_transaction_read_only=on`. "Allow writes for 10 minutes" flips it
  with `Request::SetReadOnly(false)` on that source's sessions and back when the
  window ends, so a statement the classifier misses still fails on the server.
- **Everything per workspace**: `~/.config/datafastz/workspaces/<ws>/` holds
  `workspace.toml`, `layout.json`, `settings.json`, `snippets.toml` and
  `queries/*.sql`. The old root `layout.json` / `settings.json` move into
  `default/` once. Query history stays global (`history.jsonl`) and records the
  source name.
- **Switching workspace starts a new process** (`current_exe --workspace x`)
  and closes this window, instead of tearing down and rebuilding every worker
  in place. Simpler, and nothing leaks between workspaces.
- **Console tabs keep their uid in `workspace.toml`**, so the saved dock layout
  still matches after a restart; unknown uids fall back to the first console.
- **Saved sources connect lazily** (on expand, on run, on picking them in a
  console); only the unsaved `env` source connects at start.

### What broke

- `workspace.toml` was not written on the first start: the "last saved" copy
  was initialised to the current state, so nothing looked changed. It now
  starts empty.
- Screenshot runs never fired when the app was idle: egui stops repainting.
  The screenshot driver now asks for a repaint every 250 ms until it is ready.
- A restored workspace made a different console active than the one in front
  of the dock. The active console now comes from the dock's front tab.
- Borrow-checker fights when grid editing (insert row, build DML) needed the
  source's columns while a result tab was borrowed: the source index is
  computed first and the columns are read through a free function.
- Testing the agent login added a throwaway key to the developer's own agent
  (a too-long `ssh-agent -a` socket path made `ssh-add` fall back to the
  default agent); it was removed with `ssh-add -d`. Use a short socket path.

### Left out

- No password prompt dialog: a source without a stored password connects
  without one (fine for trust / peer auth); set it in the editor.
- SSH keys with a passphrase: load them into the ssh-agent instead.
- `verify-ca` (same as `verify-full`), client certificates, host-name
  checking through an SSH tunnel.
- No shared tunnel across sessions.
- Query files closed in the Queries panel do not remember their source when
  reopened; they bind to the active source.

## V2 — data table (Dec 2026)

**Goal.** PLAN §3-A items 1–10: do the four things from the owner's clip (sort,
edit, delete, add) without scrolling to find the row and without reading the
Output tab, plus the grid tools a daily driver needs.

### What we built

- `src/view.rs` (pure, tested): column kinds, a typed comparator (money-aware
  numbers, timestamps with offsets / time-of-day / ±infinity as epoch seconds,
  case-folded text, NULLs last both ways), multi-key stable sort, header-click
  rules, filter chips (`=`, `is distinct from`, `>`…, contains / starts with as
  `::text ilike` with escaped wildcards, `in`, null tests) → SQL and → client
  matcher, `where_clause` joining the free text and the chips.
- `src/export.rs`: TSV / CSV / JSON / INSERT / UPDATE (by key) / Markdown
  formatters and a streaming `Writer` used by the worker.
- `src/db.rs`: `Request::Export` with progress, cancel flag and elapsed time;
  `Response::Error` carries the failing statement for the banner.
- `src/app/grid.rs`: the grid rewritten around a display order (sort, page
  filter, inserted rows), range selection, find highlights, cell and header
  context menus, frozen first column, width capture.
- `src/app/table.rs`: filter bar, find bar, error banner, export strip, pager,
  cell viewer window, record form; `shell.rs`: Record dock tab, palette actions
  (transpose, record, find, density, freeze), grid prefs in `settings.json`.
- Demo modes `sort`, `newrow`, `transpose`, `record`, `viewer`, `viewer-image`,
  `filter`, `export`, `fk` and the `v2-*.png` screenshots.

### Decisions

- **Display permutation, not moving rows.** Staged edits are keyed by the row's
  index in the loaded page (inserts at `n_db + k`). Sorting or page-filtering
  only builds a `Vec<usize>` of display positions each frame, so an edit, a
  pending delete or the selection can never jump to another row. New rows carry
  an "after row r" anchor so they show under the row they were added from.
- **Explorer tables sort and filter on the server, console results on the
  client.** A console result is whatever the user's SQL returned; rewriting it
  with `ORDER BY` would change its meaning. The pager says "sorted on this page"
  / "filtered on this page" so nobody mistakes it for the whole result.
- **Console totals are already exact** (the console streams every row), so the
  `500+` / `count` button only appears for explorer tables, which page with a
  look-ahead row.
- **Export through a cursor instead of an OFFSET/LIMIT loop.** `BEGIN READ
  ONLY` → `DECLARE … NO SCROLL CURSOR` → `FETCH 1000` until empty → `CLOSE`
  → `ROLLBACK`. One scan, one snapshot (no rows skipped or doubled by
  concurrent writes), no O(n²) offsets. Inside a user transaction it reuses it.
  Cancel is an `AtomicBool` checked between fetches.
- **Pager under the grid**, not in the toolbar: the toolbar keeps actions, the
  bar keeps position, and the toolbar stopped wrapping on narrow docks.
- **Frozen first column = two tables** side by side sharing one vertical
  offset; egui_extras has no sticky columns.
- **Prefs keys:** `schema.table` for explorer tables (saved), `result:<uid>`
  for console results (kept for the session only, never written).
- **Grid shortcuts go to the focused result** (`focus_result`), so Cmd+C in the
  console editor still copies editor text.
- Transpose is a toolbar toggle and a palette command: Cmd+T is already "new
  console".

### What broke, and the fix

- **Sort arrows were unreadable.** The Phosphor "sort ascending" glyphs look
  alike at 12 px and the key index was clipped in narrow int columns. Fix:
  plain arrow up / down, int columns 104 px wide.
- **Timestamp order.** `…50.7103` vs `…50.71` compared as text puts the longer
  one first; parsing fractions as numbers fixed it (a test pins it).
- **TSV quoting** first quoted any cell containing `"`, which turned every JSON
  value into `"{""n"": 1}"` on paste. Now only tabs, newlines or a leading quote
  trigger quoting (the test caught it).
- **`scroll_to_row` with `Align::Center`** cut the first row of a new insert
  under the header; `None` (just make it visible) is right.
- **Find did not jump** to a match on another screen; the find state now has a
  one-shot `jump` the grid consumes.
- **Filter bar overflow.** `available_width()` inside `horizontal_wrapped`
  does not know the frame sizes of the next widgets, so the draft group ran
  off the edge. We measure the room left on the row and break it ourselves.
- **The image viewer hid its buttons**: `centered_and_justified` took all the
  remaining height. `vertical_centered` plus a capped image size keeps the
  footer on screen.
- egui 0.38 API drift: `Id::new` → `Id::unique` for windows, `size_vec2` →
  `resolution_vec2`, `ScrollArea` offset via `clamped_offset()`.

### Left out (and why)

- **xlsx export** — needs another crate and nobody asked; CSV opens in every
  sheet app.
- **Full date-time picker** — the helper shows UTC / local / epoch and "now";
  a calendar widget is a lot of UI for little gain.
- **Column reordering by drag** — egui_extras tables have no column drag;
  hide / show covers the common case.
- **Free SQL `where` for console results** — it would mean evaluating SQL on
  the client; chips cover page filtering, and the console can just edit its SQL.
- **Narrow result docks**: with the Record tab open the pager's right side and
  the filter "+" can clip; the bar does not wrap yet.

## V1 — new shell (Dec 2026)

**Goal.** The owner's verdict on R5: "too old — monospace grey everywhere, no
icons, nine buttons in one row". V1 keeps every R1–R5 feature and rebuilds the
look as a modern IDE (VS Code / Zed style) on egui, with our own small design
system. No GPUI, no HTML mock.

### What we built

- `src/ui/`: tokens (dark + light palettes, spacing 4/8/12/16, radius 6, font
  sizes), fonts, widgets (icon button, toolbar group, chip, badge, panel header,
  key hint, empty state, callout, primary button), toasts, command palette with
  a small fuzzy scorer (tested).
- `src/app/shell.rs`: top bar, activity bar, side panel (Explorer / Queries /
  Settings), status bar, egui_dock centre, palette actions, layout + settings
  persistence.
- `src/app/grid.rs`: the grid, plan view and stats moved out of the 2,500-line
  `app.rs` and restyled (type under name, PK/FK icons, NULL italic, numbers
  right-aligned mono, yolk border on staged cells, selected-row tint).
- Result toolbar regrouped into nav · data · edit (Submit + "N changes") · view.
- Every screenshot in `docs/screenshots/` retaken from the demo modes, plus
  `v1-shell.png`, `v1-light.png`, `v1-palette.png`.

### What broke, and the fix

- **Icons drew as the wrong glyphs.** Inter ships 745 private-use glyphs and
  307 of them sit on the same codepoints as Phosphor. Inter comes first in the
  font list, so it won. Fix: subset Inter with fontTools to drop U+E000–F8FF
  (allowed by the OFL; Inter declares no Reserved Font Name). Phosphor cannot go
  first either: it maps a–z to blank ligature glyphs.
- **⌘ ↵ ⇧ ⌃ showed as boxes** in key hints: IBM Plex Mono has no such glyphs,
  Inter does. Key hints use the proportional font.
- **Line-number gutter was invisible.** `TextEdit::margin` is ignored when the
  frame is `Frame::NONE`, so the numbers were painted under the text. Fix: a
  fixed spacer left of the editor; same fix later for the DDL tab, whose text
  sat flush against the panel edge.
- **Completion demo screenshot had no popup.** A focus request lands a frame
  late and the popup closes when the editor is not focused. The demo now keeps
  its "forced" flag on for the whole run.
- **Parameters window and toasts were caught half transparent** by the
  screenshot: windows, the palette and toasts use `fade_in(false)`.
- **Notebook mode squeezed the inline results.** The editor now fits its text
  in notebook mode and the dock split moves to 0.7.
- **Status bar said "1 rows" for a plan** — it now says plan / DDL / error.
- **Column stats never ran for numbers (R5 bug).** `stats_panel` called the
  value parser on the *type name*; it now checks the type (`int4`, `numeric`, …).
- **Layout never saved.** The save was throttled to once a second, but egui
  does not repaint when idle, so the frame after the throttle never came. It now
  compares first and, when something changed inside the window, asks for one
  repaint after the throttle.
- **`submit` demo failed with an FK error.** The seed's heap order puts a
  referenced row last on page 1, and the demo deletes the last row. The shot now
  uses `select * from menu where id > 2490 order by id` (the last row has no
  orders); `demo/up.sh` resets the DB afterwards.
- The `table:<t>` demo hard-codes a calories/price filter and sort, so it only
  fits `menu`; the no-PK shot uses `select * from notes` + `stage` instead.

### Decisions

- **IBM Plex Mono, not JetBrains Mono.** The README promises no JetBrains
  assets; Plex Mono matches the Thai fallback we already ship.
- **Dock tabs refer to stable uids**, not vector indices: consoles get a uid
  (the first is always 1) and results get one from a counter starting at 100.
  `sync_dock()` adds missing tabs and drops dead ones every frame, so the
  existing code that pushes/removes results did not change.
- **A "Results" placeholder tab** holds the results area (with an empty state)
  until the first result arrives, so the split does not collapse.
- **egui_dock workaround — "active console".** The old code reads
  `self.active` everywhere. While a dock tab draws, the app sets `active` to
  that tab's console and restores it afterwards unless the user interacted
  there (focus or a click inside), so clicking a console tab or its result makes
  it active, as before.
- **Layout normalised on load:** the saved first console is renamed to uid 1,
  saved result tabs fold into the placeholder, duplicates are dropped. Floating
  windows are off (`allowed_in_windows = false`) to keep restore simple.
- **Demo and screenshot runs never read or write saved state**, so README
  shots look the same on every machine.
- **No "Connected" toast:** the connection chip already shows it; toasts are for
  things you might miss (errors, submits, copies, exports).
