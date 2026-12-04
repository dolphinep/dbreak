# DataFastz devlog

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
