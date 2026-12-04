# DataFastz devlog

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
