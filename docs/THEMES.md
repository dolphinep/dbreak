# Themes

DBreak themes are data: a TOML file with four colour tables (`ui`, `syntax`,
`grid`, `terminal`). Eleven presets are built in; your own live in
`~/.config/dbreak/themes/*.toml` and reload within a second of saving, no
restart. Pick one in **Settings → Appearance** (⌘,), the palette
(`Theme: <name>`) or the sun / moon button in the top bar (it toggles
between the dark and light theme of the Follow-the-OS pair).

![Settings → Appearance: the theme gallery](screenshots/x2-settings.png)

## Built-in presets

| id | name | kind | palette | licence |
|---|---|---|---|---|
| `dbreak-dark` | DBreak Dark | dark | DBreak | MIT OR Apache-2.0 |
| `dbreak-light` | DBreak Light | light | DBreak | MIT OR Apache-2.0 |
| `high-contrast-dark` | High Contrast Dark | dark (high contrast) | DBreak | MIT OR Apache-2.0 |
| `high-contrast-light` | High Contrast Light | light (high contrast) | DBreak | MIT OR Apache-2.0 |
| `catppuccin-latte` | Catppuccin Latte | light | Catppuccin | MIT, © 2021 Catppuccin |
| `catppuccin-frappe` | Catppuccin Frappé | dark | Catppuccin | MIT, © 2021 Catppuccin |
| `catppuccin-macchiato` | Catppuccin Macchiato | dark | Catppuccin | MIT, © 2021 Catppuccin |
| `catppuccin-mocha` | Catppuccin Mocha | dark | Catppuccin | MIT, © 2021 Catppuccin |
| `dracula` | Dracula | dark | Dracula | MIT, © 2016 Dracula Theme |
| `solarized-dark` | Solarized Dark | dark | Solarized | MIT, © 2011 Ethan Schoonover |
| `solarized-light` | Solarized Light | light | Solarized | MIT, © 2011 Ethan Schoonover |

The files are `assets/themes/<id>.toml`, embedded in the binary. The
third-party palettes are copied **as colour data only** (no code) and
mapped onto DBreak's roles; their licences are kept in each file's header.
Sources: <https://github.com/catppuccin/catppuccin>,
<https://github.com/dracula/dracula-theme>,
<https://ethanschoonover.com/solarized>.

**WCAG AA adjustments.** Every preset must pass the contrast checks below
(a test enforces it). Where an original colour missed AA on DBreak's
backgrounds, `assets/themes/gen_presets.py` nudged its lightness until it
passed, and wrote each change (`comment #6272a4 -> #8591B8 (AA)`) into the
file's header: Catppuccin Latte 19 colours, Frappé 1, Dracula 2, Solarized
Dark 12, Solarized Light 28; Macchiato and Mocha are unchanged. So these
presets are close to, not identical with, the originals.

## File format

```toml
# ~/.config/dbreak/themes/night-toast.toml  -> id "night-toast"
name = "Night Toast"
kind = "dark"                 # dark | light
base = "dbreak-dark"          # optional; default = DBreak Dark / Light by kind
high_contrast = false         # optional
author = "me"                 # optional
license = "CC0"               # optional

[ui]
accent = "#F5B97A"
accent_text = "#F5B97A"

[syntax]
keyword = "#C678DD"

[terminal]
ansi = ["#21252B", "#E06C75", "#98C379", "#E5C07B", "#61AFEF", "#C678DD", "#56B6C2", "#ABB2BF",
        "#5C6370", "#E06C75", "#98C379", "#E5C07B", "#61AFEF", "#C678DD", "#56B6C2", "#FFFFFF"]
```

- The id is the file name without `.toml`. A user theme with a preset's id
  shadows the preset.
- Only the keys you set are needed: the rest come from `base` (any preset
  or user theme id) or, without it, from DBreak Dark / Light of the same
  `kind`.
- Colours: `#RGB`, `#RGBA`, `#RRGGBB` or `#RRGGBBAA` (alpha is straight,
  not premultiplied; DBreak writes the shortest exact form back).
- Unknown keys and bad values are reported in **Output** and skipped; a
  file that does not parse at all is listed under Appearance with its
  error. If the active theme's file disappears, DBreak falls back to DBreak
  Dark / Light.
- The theme editor (**Settings → Appearance → Edit a copy…**) writes the
  same format, every key included.

## Tokens

### `[ui]`

| key | job |
|---|---|
| `bg` | window background, editor and grid body |
| `surface` | side panels, bars, tab strips |
| `surface2` | raised: toolbar groups, inputs, popups, table header |
| `surface3` | hover of rows and buttons |
| `border` | dividers |
| `border_strong` | outline of inputs and unselected toggles (≥ 3:1 on `bg`) |
| `text` / `text_dim` / `text_faint` | body text, secondary, captions (all ≥ 4.5:1) |
| `placeholder` | X14: the hint of an empty input, drawn in italics so it never reads as a value (the typed text stays `text`); ≥ 3.1:1 on `bg`, `surface` and `surface2` (4.5:1 in a `high_contrast` theme) and at least 10 L* away from `text`. Optional — a file without it gets `text_faint` moved toward `bg` in 2 % steps for as long as it keeps that contrast (the presets are written with the same rule) |
| `accent` | brand accent fills (Run, selected tab) |
| `on_accent` | text on an `accent` fill |
| `accent_text` | accent as text / thin lines |
| `focus_ring` | keyboard focus ring (≥ 3:1) |
| `yolk` / `yolk_text` | secondary accent: staged edits, primary keys, warnings |
| `danger` / `success` / `info` | status colours (text) |
| `on_danger` | text on a `danger` fill (destructive buttons); optional — a file without it gets white or the darker of `bg` / `text`, whichever reads better on its `danger` |
| `stripe` | zebra rows (alpha) |
| `row_selected` / `selection_inactive` | grid selection, focused / not |
| `text_selection` | selected text in editors and inputs |
| `cell_modified` / `row_inserted` / `row_deleted` | staged edit tints |
| `danger_bg` / `info_bg` / `warning_bg` | callout backgrounds |
| `prod_tint` | tint over consoles / terminals on a production source |
| `overlay` | scrim behind dialogs |
| `chart_1` … `chart_6` | chart series |

### `[syntax]`

`keyword`, `string`, `number`, `comment`, `operator`, `identifier`,
`function`, `type`, `parameter` (`:name`), `error`.

### `[grid]`

`null`, `number`, `bool_true`, `bool_false`, `fk` (foreign-key values,
links), `default` (placeholders in new rows).

### `[terminal]`

`ansi` (16 colours: black, red, green, yellow, blue, magenta, cyan, white,
then the bright eight), `fg`, `bg`, `cursor`, `selection`. The built-in
terminal reads them every frame, so a theme switch recolours a running
shell at once.

### Contrast checks

Shown as badges in the theme editor and as a verdict under the gallery:
`text`, `text_dim`, `text_faint` on `bg` and `surface`; `text` on
`surface2`; `placeholder` on `bg`, `surface` and `surface2` at 3.1:1
(4.5:1 in high-contrast themes); `accent_text`, `yolk_text`, `danger`, `success`, `info` on
`bg`; `on_accent` on `accent`; `on_danger` on `danger`; every syntax and grid colour on `bg`;
terminal `fg` on terminal `bg` — all 4.5:1. `border_strong` and
`focus_ring` on `bg` — 3:1. Alpha colours are composited over their
background first.

## Importing a VS Code theme

**Settings → Appearance → Import VS Code theme**, the Welcome tab, or the
palette (`Import theme…`) read:

- a VS Code colour theme `.json` (comments and trailing commas allowed).
  An `include` of another theme file is followed one level: the path is
  relative to the theme file and must stay inside that file's folder (or a
  subfolder); the included file's own `include` is not followed; a missing,
  unreadable or out-of-folder include is noted in Output and the import
  goes on with the file's own colours. The including file's colours and
  token rules win over the included ones. Nothing is fetched from the
  network. There is no separate syntax theme: `tokenColors` of the same
  file (and its include) are mapped by scope prefix, see below.
- or a TextMate `.tmTheme` (property list).

The theme is saved as a user TOML (so you can edit it further) and
selected. Every note — what was mapped, what kept the base value, colours
lifted for contrast — goes to **Output**.

| DBreak | VS Code key (first one present wins) |
|---|---|
| `bg` | `editor.background` |
| `surface` | `sideBar.background`, `panel.background`, `editorGroupHeader.tabsBackground` |
| `surface2` | `editorWidget.background`, `dropdown.background`, `input.background` |
| `surface3` | `list.hoverBackground` |
| `border` | `panel.border`, `editorGroup.border`, `sideBar.border`, `contrastBorder` |
| `border_strong` | `input.border`, `dropdown.border` |
| `text` | `editor.foreground`, `foreground` |
| `text_dim` | `descriptionForeground`, `sideBarTitle.foreground` |
| `text_faint` | `editorLineNumber.foreground`, `disabledForeground` |
| `placeholder` | `input.placeholderForeground` when it passes the placeholder rule above, else derived (with a note) |
| `accent` / `on_accent` | `button.background` (or `focusBorder`) / `button.foreground` |
| `accent_text` | `textLink.foreground`, `focusBorder` |
| `focus_ring` | `focusBorder` |
| `yolk`, `yolk_text` | `editorWarning.foreground`, `list.warningForeground` |
| `danger` / `success` / `info` | `errorForeground` / `testing.iconPassed`, `terminal.ansiGreen` / `editorInfo.foreground` |
| `row_selected` | `list.activeSelectionBackground`, `editor.selectionBackground` |
| `selection_inactive` | `list.inactiveSelectionBackground` |
| `text_selection` | `editor.selectionBackground` |
| `row_inserted` / `row_deleted` | `diffEditor.insertedTextBackground` / `diffEditor.removedTextBackground` |
| `danger_bg` | `inputValidation.errorBackground` |
| `on_danger` | none in VS Code: derived from the mapped `danger` (as for a file without it) |
| `overlay` | `widget.shadow` |
| `[terminal]` | `terminal.ansiBlack` … `terminal.ansiBrightWhite`, `terminal.foreground`, `terminal.background`, `terminalCursor.foreground`, `terminal.selectionBackground` |

Syntax colours come from `tokenColors`, by the longest matching scope
prefix of SQL probes: e.g. `keyword` tries `keyword.other.DML.sql`,
`keyword.other.sql`, `keyword.other`, `keyword.control`, `keyword`,
`storage`; `function` tries `support.function.aggregate.sql`,
`support.function`, `entity.name.function`. Grid `null` / booleans use
`constant.language`. In a `.tmTheme` the global settings map `background`,
`foreground`, `caret`, `selection`, `lineHighlight` and `gutterForeground`
to the matching VS Code keys first.

Anything not mapped keeps the value of the base theme (DBreak Dark / Light,
or High Contrast for `hc*` types). `text_dim` / `text_faint` that miss
4.5:1 are lifted until they pass.

## Fonts (X6b, X15)

![Font pickers](screenshots/x15-settings-fonts.png)

Settings → Appearance has two pickers. The fonts are not part of a theme
file; they live in settings.json.

| Picker | Draws | Choices (`id`) | settings.json | One run |
|---|---|---|---|---|
| UI font | menus, labels, grid text | IBM Plex Sans `plex-sans` (default), Inter `inter`, Source Sans 3 `source-sans`, Geist `geist`, Anuphan `anuphan`, Custom file… `custom` | `appearance.ui_face` | `DBREAK_UI_FONT=<id>` |
| Editor font | SQL editor, grid values, terminal, all code text | IBM Plex Mono `plex-mono` (default), JetBrains Mono `jetbrains-mono`, JetBrains Mono Medium `jetbrains-mono-medium`, Geist Mono `geist-mono`, Custom file… `custom` | `appearance.mono_face` | `DBREAK_MONO_FONT=<id>` |

**Custom file…** shows a path row under the picker with Choose… (a .ttf
or .otf; a collection's first face is used). The path is saved as
`font_files.ui` / `font_files.mono` (`~` allowed) and read at start and
when picked; the file is not copied. Before egui sees the file it is
checked: a file that is missing, not a font this app can read, or without
Latin letters and digits leaves the default face (IBM Plex Sans / IBM Plex
Mono) in its place, with a warning in Output and under the picker, for
example `editor font file ~/fonts/x.ttf: file not found; using IBM Plex
Mono`.

**Thai** comes from IBM Plex Sans Thai Looped behind every face, unless
Anuphan is the UI font: then Anuphan draws Thai in the UI and in code text
too. A custom face keeps the Plex Thai fallback for the letters it lacks,
and Inter stays behind every face for the key symbols (⌘ ⌥ ⇧ ↵).

Settings files from before X15 load unchanged: no `mono_face` means IBM
Plex Mono, no `font_files` means none.

Sources and licences (all OFL 1.1; IBM Plex and Source Sans 3 shipped
unmodified because of their Reserved Font Names; Inter and JetBrains Mono
subset without their private-use glyphs): `assets/fonts/README.md`.

## For developers

- Pure engine: `crates/dbreak-ui/src/theme/` (`mod.rs` parse / write /
  contrast / user folder, `vscode.rs` import, `plist.rs`). UI state:
  `crates/dbreak/src/app/views/appearance.rs` (active theme, Follow OS, hot
  reload poll), `app/settings_page.rs` (gallery, editor). Code reads
  colours through `ui::tokens` (`pal(ui).bg`, `p.syntax.keyword`,
  `p.grid.null`, `p.term.ansi`).
- `DBREAK_THEME=<id>` picks a theme for one run (old `dark` / `light`
  still work). Demo and screenshot runs never read or write the user
  theme folder.
- Regenerate the presets: `python3 assets/themes/gen_presets.py` (writes
  `assets/themes/*.toml`; `cargo test theme` checks them).
