# Keymap

Every keyboard shortcut in DBreak comes from one registry,
`crates/dbreak-ui/src/keymap.rs` (`Cmd`, `Area`, `DEFS`). The Keymap window
(its own shortcut, or "Keymap" in the command palette) lists them grouped by area,
searchable, and lets you rebind any row that is not marked *fixed*. Your
changes go to `~/.config/dbreak/keymap.toml`, which holds only what differs
from the defaults:

```toml
[bindings]
"console.format" = ["cmd+alt+L"]
"console.duplicate" = []          # unbound
```

`cmd` is ⌘ on macOS and Ctrl on Windows / Linux. Matching is exact on
modifiers: ⌘⇧K never triggers ⌘K. Cmd+? (Cmd+Shift+/) shows the cheat sheet.

## Areas and focus

A command belongs to one area (Console, Grid, ERD, Terminal, Assistant,
Explorer, Navigation, Window). Two commands may share a chord only when they
are in different areas; the Keymap window flags every clash inside one area.
**Navigation** and **Window** are global, so their chords may not repeat in
any other area. Where two areas share a chord, the widget that has the
keyboard focus handles it first and consumes the key; a global handler
only sees keys nobody took.

## Explorer (X13)

The explorer tree takes the keyboard focus when you click a row or the empty
space under the rows (its selection turns the strong selection colour), and
loses it when you click anywhere else or a text field takes the focus (the
selection stays, drawn in the dimmer colour).

| Command | Id | Default | Does |
|---|---|---|---|
| Refresh selected | `explorer.refresh` | cmd+R, F5 | source / database / schema → reload the schema; table → reload the schema and the page of every open tab of that table (tabs with staged edits or a running query are kept and named in a toast) |
| Collapse all | `explorer.collapse_all` | cmd+shift+↑ | closes every node, also the ones open by default (`public`) |
| Locate | `explorer.locate` | cmd+shift+L (global, Navigation) | selects the table of the active tab: opens its path, clears a filter that hides it, scrolls it into view; a folded explorer unfolds |
| Collapse / expand the explorer (X15) | `explorer.toggle` | cmd+1 (global, Window) | folds the explorer panel to a 36 px rail (unfold, new data source, refresh) and back; with the side panel hidden or on Queries it shows the explorer unfolded |
| Move (fixed) | `explorer.move` | ↑ ↓ ← → Home End | ↑ / ↓ move the selection over the visible rows; → opens a closed node or goes to its first child; ← closes an open node or goes to the parent; Home / End = first / last row |
| Open (fixed) | `explorer.open` | Enter | table → opens it; source not connected → connects and opens; routine → its DDL; other nodes open / close |
| Escape (fixed) | `explorer.escape` | Esc | clears the filter if it has text, else the selection |
| Type to filter (fixed) | `explorer.type` | any letter | moves the focus to the filter box with that character; ↓ in the filter box goes back to the tree |

Every node's context menu has **Refresh** with the chord beside it. The header
has two buttons for the same commands: **Collapse all** and the **Follow the
active tab** toggle (crosshair); the chevron at its right end folds the panel
to its rail (`explorer.toggle`). With Follow on, switching tabs selects the
table of the new tab; with it off the selection stays where it is. The toggle,
the open nodes, the selection and the fold (`explorer.rail`) are kept in the
workspace's `layout.json`.

### F5: Grid and Explorer on purpose

`grid.reload` (Reload page, Grid) and `explorer.refresh` (Explorer) both
default to **F5**. This is intentional and resolved by focus, never by
chance: while the explorer tree has the keyboard focus, F5 refreshes the
selected node (the explorer is drawn before the dock and before the global
shortcuts, so it consumes the key first); in every other case F5 reloads the
page of the result in front. The two commands live in different areas, so the
Keymap window does not report the pair as a conflict. The test
`grid_and_explorer_share_f5_on_purpose` in `keymap.rs` pins this.

## Adding a command

Add a `Cmd` variant and a row in `DEFS` (`d(…)` for a rebindable command,
`fixed(…)` for keys a widget handles itself, `.in_palette("…")` to list it in
the command palette), handle it with `keymap::take(ctx, Cmd::…)` or
`keymap::of(ctx).consume(…)`, and show its chord with `keymap::label`. Never
write a literal chord for a command. Document the new id in this file (a test
checks every Explorer id is listed here).
