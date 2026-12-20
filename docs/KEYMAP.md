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
| Move source up / down (X18) | `explorer.move_up`, `explorer.move_down` | alt+shift+↑, alt+shift+↓ | the selected saved data source one place up / down among the sources of its folder (or the root); the keyboard way of dragging it |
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

## Tabs, consoles and the terminal (X15)

All of these are in the **Window** area (global) and in the command palette;
rebind them on the Keymap page like any other row.

| Command | Id | Default | Does |
|---|---|---|---|
| Save console to its file | `console.save` | cmd+S | writes the active console to its `queries/<name>.sql` now (it autosaves a second after you stop typing anyway); a console without a file asks for a name (Save as) |
| Save console as… | `console.save_as` | cmd+shift+S | writes the console's text to `queries/<name>.sql`, which becomes its file; the old file stays; a name another file has is refused |
| Rename console tab… | `tab.rename` | F2 | renames the active console; a file-backed console's file is renamed with it |
| Pin / unpin tab | `tab.pin` | — | pins the tab in front of the focused pane: it moves first, loses its close button, and the close commands skip it |
| Close other tabs (keeps pinned) | `tab.close_others` | — | closes the other closeable, unpinned tabs of the focused pane (the last console always stays) |
| Next tab | `tab.next` | ctrl+Tab | the next tab of the focused pane, wrapping around |
| Previous tab | `tab.prev` | ctrl+shift+Tab | the previous one |
| Show / hide the terminal | `terminal.toggle` | ctrl+` (Control on macOS too) | shows the Terminal tab in the tool window and gives it the keyboard; when the terminal already has it, folds the tool window away |
| Switch workspace… | `workspace.switch` | — | the workspace switcher |
| Collapse / expand the explorer | `explorer.toggle` | cmd+1 | see Explorer above |

"The focused pane" is the one holding the widget with the keyboard focus
(a console editor, a grid), else the pane you clicked last, else the editor
area. `tab.next` / `tab.prev` and `terminal.toggle` are read at the start of
the frame, before any widget: a focused editor would otherwise type the Tab,
and a focused terminal would send the keys to its shell.

The right-click menu of a tab has Rename… and Save as… (consoles), Pin /
Unpin, Colour, Close others, Close to the right, Close all unpinned and Move
to new split (right), with these chords beside them.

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
