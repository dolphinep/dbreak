//! W4a: one registry for every keyboard shortcut.
//!
//! Each command has an id (used in `keymap.toml`), a label, an area (how the
//! Keymap page groups it) and default chords. The keymap in use lives in
//! the egui context ([`of`] / [`install`]): handlers ask
//! `keymap::take(ctx, Cmd::…)` (or `keymap::of(ctx).consume(input, …)`
//! inside an input closure); menus, tooltips and the palette ask
//! `keymap::label(ctx, Cmd::…)`, so the table and the handlers share the data.
//! Rows marked `fixed` are documented here but handled by the widget itself
//! (arrows in the grid, keys typed into the terminal) and cannot be rebound.
//!
//! User changes live in `~/.config/dbreak/keymap.toml` (only the commands
//! that differ from the defaults):
//!
//! ```toml
//! [bindings]
//! "console.format" = ["cmd+alt+L"]
//! "console.duplicate" = []          # unbound
//! ```
//!
//! Matching is exact on modifiers (⌘⇧K never triggers ⌘K), unlike egui's
//! `consume_key`, which ignores extra Shift / Alt.

use crate::UiResult;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use egui::{Event, Key, Modifiers};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Area {
    Console,
    Grid,
    Erd,
    Terminal,
    /// The Assistant tab's message box.
    Assistant,
    /// X13: the explorer tree while it has the keyboard focus.
    Explorer,
    Navigation,
    Window,
}

impl Area {
    pub const ALL: [Area; 8] = [
        Area::Console,
        Area::Grid,
        Area::Erd,
        Area::Terminal,
        Area::Assistant,
        Area::Explorer,
        Area::Navigation,
        Area::Window,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Area::Console => "Console",
            Area::Grid => "Grid",
            Area::Erd => "ERD",
            Area::Terminal => "Terminal",
            Area::Assistant => "Assistant",
            Area::Explorer => "Explorer",
            Area::Navigation => "Navigation",
            Area::Window => "Window",
        }
    }

    /// Global areas are live everywhere, so they clash with every area.
    fn global(self) -> bool {
        matches!(self, Area::Navigation | Area::Window)
    }
}

/// Every command with a shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Cmd {
    // Console
    Run,
    Complete,
    Explain,
    FormatStatement,
    FormatFile,
    LineComment,
    BlockComment,
    Duplicate,
    MoveLineUp,
    MoveLineDown,
    DeleteLine,
    JoinLines,
    ExpandSelection,
    ShrinkSelection,
    Rename,
    AddCaretBelow,
    AddCaretAbove,
    NextOccurrence,
    SingleCaret,
    RecentStatements,
    /// X9 (4): rewrite the selection / statement with the assistant.
    InlineAi,
    // Grid
    FindInResult,
    ReloadPage,
    NewRow,
    DeleteRows,
    SubmitGrid,
    GridSelectAll,
    GridMove,
    GridOpenCell,
    GoToReferenced,
    RelatedRows,
    ToggleFilterRow,
    PasteCells,
    PasteNewRows,
    // ERD
    ErdFit,
    ErdZoomIn,
    ErdZoomOut,
    ErdUndo,
    ErdRedo,
    ErdDelete,
    ErdNewRelation,
    ErdOpenRelation,
    ErdOneToOne,
    ErdOneToMany,
    ErdManyToMany,
    ErdToggleRequired,
    ErdFlip,
    ErdNextRelation,
    ErdPrevRelation,
    ErdPresent,
    ErdPresentNext,
    ErdPresentPrev,
    ErdCodePane,
    ErdTimelinePrev,
    ErdTimelineNext,
    ErdTimelinePlay,
    // Terminal
    FocusTerminal,
    TermCopy,
    TermPaste,
    TermKeys,
    // Assistant
    /// Send the message typed in the Assistant tab.
    AssistantSend,
    // Explorer
    /// X13: reload the selected node (schema; a table's open tabs too).
    ExplorerRefresh,
    /// X13: arrows / Home / End in the focused tree.
    ExplorerMove,
    /// X13: Enter on the selected node.
    ExplorerOpen,
    /// X13: Esc in the focused tree.
    ExplorerEscape,
    /// X13: typing in the focused tree filters it.
    ExplorerType,
    /// X13: close every node of the tree.
    ExplorerCollapseAll,
    /// X18: the selected saved source one place up / down in its folder.
    ExplorerMoveUp,
    ExplorerMoveDown,
    // Navigation
    Palette,
    /// X13: select the active tab's table in the explorer (from anywhere).
    ExplorerLocate,
    FindInFiles,
    // Window
    ToggleSide,
    /// X15 (B2): fold the explorer to its rail / unfold it.
    ExplorerToggle,
    /// X15 (B3): write the active console to its file (or Save as).
    ConsoleSave,
    /// X15 (B3): the active console's text to a new file.
    ConsoleSaveAs,
    /// X15 (B3): show and focus the terminal; hide it when focused.
    TerminalToggle,
    /// X15 (B3): rename the active console's tab.
    TabRename,
    /// X15 (B3): pin / unpin the tab in front of the focused pane.
    TabPin,
    /// X15 (B3): close the other unpinned tabs of the focused pane.
    TabCloseOthers,
    /// X15 (B3): next / previous tab of the focused pane.
    TabNext,
    TabPrev,
    /// X15 (B3): the workspace switcher.
    WorkspaceSwitch,
    NewConsole,
    CloseResult,
    ToggleHistory,
    ToggleOutput,
    ToggleToolWindow,
    Assistant,
    Keymap,
    /// X2: the Settings tab.
    Settings,
    /// X2: the keyboard cheat sheet.
    CheatSheet,
}

pub struct Def {
    pub cmd: Cmd,
    /// Stable id in `keymap.toml`.
    pub id: &'static str,
    pub label: &'static str,
    pub area: Area,
    /// Default chords, `cmd+shift+K` style (see `Chord::parse`).
    pub keys: &'static [&'static str],
    /// Handled by its widget; shown, not rebindable.
    pub fixed: bool,
    /// Review S14: the command palette's text when it differs from
    /// `label` (see [`palette_label`]).
    pub palette: Option<&'static str>,
}

impl Def {
    /// The same row with its own command-palette text.
    const fn in_palette(self, text: &'static str) -> Self {
        Self {
            palette: Some(text),
            ..self
        }
    }
}

const fn d(
    cmd: Cmd,
    id: &'static str,
    label: &'static str,
    area: Area,
    keys: &'static [&'static str],
) -> Def {
    Def {
        cmd,
        id,
        label,
        area,
        keys,
        fixed: false,
        palette: None,
    }
}

const fn fixed(
    cmd: Cmd,
    id: &'static str,
    label: &'static str,
    area: Area,
    keys: &'static [&'static str],
) -> Def {
    Def {
        cmd,
        id,
        label,
        area,
        keys,
        fixed: true,
        palette: None,
    }
}

use Area as A;

pub static DEFS: &[Def] = &[
    d(
        Cmd::Run,
        "console.run",
        "Run statement at caret",
        A::Console,
        &["cmd+Enter", "ctrl+Enter"],
    ),
    d(
        Cmd::Complete,
        "console.complete",
        "Complete",
        A::Console,
        &["ctrl+Space"],
    ),
    d(
        Cmd::Explain,
        "console.explain",
        "Explain plan",
        A::Console,
        &["cmd+shift+E"],
    ),
    d(
        Cmd::FormatStatement,
        "console.format",
        "Format statement / selection",
        A::Console,
        &["cmd+alt+L"],
    ),
    d(
        Cmd::FormatFile,
        "console.format_file",
        "Format whole console",
        A::Console,
        &["cmd+alt+shift+L"],
    ),
    d(
        Cmd::LineComment,
        "console.line_comment",
        "Comment with line comment",
        A::Console,
        &["cmd+Slash"],
    ),
    d(
        Cmd::BlockComment,
        "console.block_comment",
        "Comment with block comment",
        A::Console,
        &["cmd+alt+Slash"],
    ),
    d(
        Cmd::Duplicate,
        "console.duplicate",
        "Duplicate line or selection",
        A::Console,
        &["cmd+D"],
    ),
    d(
        Cmd::MoveLineUp,
        "console.move_up",
        "Move line up",
        A::Console,
        &["alt+shift+ArrowUp"],
    ),
    d(
        Cmd::MoveLineDown,
        "console.move_down",
        "Move line down",
        A::Console,
        &["alt+shift+ArrowDown"],
    ),
    d(
        Cmd::DeleteLine,
        "console.delete_line",
        "Delete line",
        A::Console,
        &["cmd+shift+K"],
    ),
    d(
        Cmd::JoinLines,
        "console.join_lines",
        "Join lines",
        A::Console,
        &["ctrl+shift+J"],
    ),
    d(
        Cmd::ExpandSelection,
        "console.expand_selection",
        "Extend selection (word → statement → all)",
        A::Console,
        &["alt+ArrowUp"],
    ),
    d(
        Cmd::ShrinkSelection,
        "console.shrink_selection",
        "Shrink selection",
        A::Console,
        &["alt+ArrowDown"],
    ),
    d(
        Cmd::Rename,
        "console.rename",
        "Rename alias / identifier in statement",
        A::Console,
        &["shift+F6"],
    ),
    d(
        Cmd::AddCaretBelow,
        "console.caret_below",
        "Add caret below",
        A::Console,
        &["cmd+alt+ArrowDown"],
    ),
    d(
        Cmd::AddCaretAbove,
        "console.caret_above",
        "Add caret above",
        A::Console,
        &["cmd+alt+ArrowUp"],
    ),
    d(
        Cmd::NextOccurrence,
        "console.next_occurrence",
        "Add selection for next occurrence",
        A::Console,
        &["cmd+G"],
    ),
    d(
        Cmd::InlineAi,
        "console.inline_ai",
        "Edit with AI (selection or statement)",
        A::Console,
        &["cmd+I"],
    ),
    fixed(
        Cmd::SingleCaret,
        "console.single_caret",
        "Back to one caret (also a plain click)",
        A::Console,
        &["Escape"],
    ),
    d(
        Cmd::RecentStatements,
        "console.recent",
        "Recent statements of this console",
        A::Console,
        &["cmd+E"],
    ),
    d(
        Cmd::FindInResult,
        "grid.find",
        "Find in result page",
        A::Grid,
        &["cmd+F"],
    ),
    d(
        Cmd::ReloadPage,
        "grid.reload",
        "Reload page",
        A::Grid,
        &["F5"],
    ),
    d(Cmd::NewRow, "grid.new_row", "Add row", A::Grid, &["cmd+N"]),
    d(
        Cmd::DeleteRows,
        "grid.delete_rows",
        "Delete selected rows",
        A::Grid,
        &["cmd+Backspace", "cmd+Delete"],
    ),
    d(
        Cmd::SubmitGrid,
        "grid.submit",
        "Submit pending changes (grid focused)",
        A::Grid,
        &["cmd+Enter", "ctrl+Enter"],
    ),
    d(
        Cmd::GridSelectAll,
        "grid.select_all",
        "Select all cells",
        A::Grid,
        &["cmd+A"],
    ),
    fixed(
        Cmd::GridMove,
        "grid.move",
        "Move / extend the cell selection",
        A::Grid,
        &["ArrowUp", "shift+ArrowDown"],
    ),
    fixed(
        Cmd::GridOpenCell,
        "grid.open_cell",
        "Open the cell viewer / close the selection",
        A::Grid,
        &["Enter", "Escape"],
    ),
    d(
        Cmd::GoToReferenced,
        "grid.go_to_referenced",
        "Go to the row a foreign key points at",
        A::Grid,
        &["cmd+ArrowDown"],
    ),
    d(
        Cmd::RelatedRows,
        "grid.related_rows",
        "Related rows (tables that point at this row)",
        A::Grid,
        &["cmd+shift+ArrowDown"],
    ),
    d(
        Cmd::ToggleFilterRow,
        "grid.filter_row",
        "Show / hide the filter row under the column headers",
        A::Grid,
        &["cmd+alt+F"],
    ),
    fixed(
        Cmd::PasteCells,
        "grid.paste",
        "Paste spreadsheet cells into the selection (staged)",
        A::Grid,
        &["cmd+V"],
    ),
    fixed(
        Cmd::PasteNewRows,
        "grid.paste_new_rows",
        "Paste spreadsheet rows as new rows (staged)",
        A::Grid,
        &["cmd+shift+V"],
    ),
    d(
        Cmd::ErdFit,
        "erd.fit",
        "Fit diagram (or the selected tables)",
        A::Erd,
        &["F"],
    ),
    d(
        Cmd::ErdZoomIn,
        "erd.zoom_in",
        "Zoom in",
        A::Erd,
        &["Plus", "Equals"],
    ),
    d(
        Cmd::ErdZoomOut,
        "erd.zoom_out",
        "Zoom out",
        A::Erd,
        &["Minus"],
    ),
    d(
        Cmd::ErdUndo,
        "erd.undo",
        "Undo (Design mode)",
        A::Erd,
        &["cmd+Z"],
    ),
    d(
        Cmd::ErdRedo,
        "erd.redo",
        "Redo (Design mode)",
        A::Erd,
        &["cmd+shift+Z"],
    ),
    d(
        Cmd::ErdDelete,
        "erd.delete",
        "Delete selected table / column (Design mode)",
        A::Erd,
        &["Delete", "Backspace"],
    ),
    d(
        Cmd::ErdNewRelation,
        "erd.new_relation",
        "New relation from the selected table(s) (Design mode)",
        A::Erd,
        &["R"],
    ),
    d(
        Cmd::ErdOpenRelation,
        "erd.open_relation",
        "Edit the selected relation (Design mode)",
        A::Erd,
        &["Enter"],
    ),
    d(
        Cmd::ErdOneToOne,
        "erd.one_to_one",
        "Relation: one to one (popover open)",
        A::Erd,
        &["1"],
    ),
    d(
        Cmd::ErdOneToMany,
        "erd.one_to_many",
        "Relation: one to many (popover open)",
        A::Erd,
        &["2"],
    ),
    d(
        Cmd::ErdManyToMany,
        "erd.many_to_many",
        "Relation: many to many (popover open)",
        A::Erd,
        &["3"],
    ),
    d(
        Cmd::ErdToggleRequired,
        "erd.toggle_required",
        "Relation: FK required on / off (popover open)",
        A::Erd,
        &["N"],
    ),
    d(
        Cmd::ErdFlip,
        "erd.flip",
        "Relation: flip direction (popover open)",
        A::Erd,
        &["shift+F"],
    ),
    d(
        Cmd::ErdNextRelation,
        "erd.next_relation",
        "Next relation of the selected table",
        A::Erd,
        &["Tab"],
    ),
    d(
        Cmd::ErdPrevRelation,
        "erd.prev_relation",
        "Previous relation of the selected table",
        A::Erd,
        &["shift+Tab"],
    ),
    d(
        Cmd::ErdPresent,
        "erd.present",
        "Present mode: walk through the tables",
        A::Erd,
        &["cmd+alt+P"],
    ),
    d(
        Cmd::ErdPresentNext,
        "erd.present_next",
        "Present mode: next table",
        A::Erd,
        &["ArrowRight"],
    ),
    d(
        Cmd::ErdPresentPrev,
        "erd.present_prev",
        "Present mode: previous table",
        A::Erd,
        &["ArrowLeft"],
    ),
    d(
        Cmd::ErdCodePane,
        "erd.code_pane",
        "Design mode: show / hide the DBML code pane",
        A::Erd,
        &["cmd+alt+E"],
    ),
    d(
        Cmd::ErdTimelinePrev,
        "erd.timeline_prev",
        "Migration timeline: one step back",
        A::Erd,
        &["alt+ArrowLeft"],
    ),
    d(
        Cmd::ErdTimelineNext,
        "erd.timeline_next",
        "Migration timeline: one step forward",
        A::Erd,
        &["alt+ArrowRight"],
    ),
    d(
        Cmd::ErdTimelinePlay,
        "erd.timeline_play",
        "Migration timeline: play / pause",
        A::Erd,
        &["alt+P"],
    ),
    d(
        Cmd::FocusTerminal,
        "terminal.focus",
        "Show terminal",
        A::Terminal,
        &["alt+F12"],
    ),
    fixed(
        Cmd::TermCopy,
        "terminal.copy",
        "Copy selection",
        A::Terminal,
        &["cmd+C"],
    ),
    fixed(
        Cmd::TermPaste,
        "terminal.paste",
        "Paste",
        A::Terminal,
        &["cmd+V"],
    ),
    fixed(
        Cmd::TermKeys,
        "terminal.keys",
        "Every other key goes to the shell (⌃C, ⌃D, arrows…)",
        A::Terminal,
        &[],
    ),
    d(
        Cmd::AssistantSend,
        "assistant.send",
        "Send message",
        A::Assistant,
        &["cmd+Enter", "ctrl+Enter"],
    ),
    d(
        Cmd::ExplorerRefresh,
        "explorer.refresh",
        "Refresh selected (schema; a table's open tabs too)",
        A::Explorer,
        &["cmd+R", "F5"],
    )
    .in_palette("Refresh selected in explorer"),
    d(
        Cmd::ExplorerCollapseAll,
        "explorer.collapse_all",
        "Collapse all",
        A::Explorer,
        &["cmd+shift+ArrowUp"],
    )
    .in_palette("Collapse all in explorer"),
    d(
        Cmd::ExplorerMoveUp,
        "explorer.move_up",
        "Move source up",
        A::Explorer,
        &["alt+shift+ArrowUp"],
    ),
    d(
        Cmd::ExplorerMoveDown,
        "explorer.move_down",
        "Move source down",
        A::Explorer,
        &["alt+shift+ArrowDown"],
    ),
    fixed(
        Cmd::ExplorerMove,
        "explorer.move",
        "Move the selection; → open / first child, ← close / parent",
        A::Explorer,
        &[
            "ArrowUp",
            "ArrowDown",
            "ArrowRight",
            "ArrowLeft",
            "Home",
            "End",
        ],
    ),
    fixed(
        Cmd::ExplorerOpen,
        "explorer.open",
        "Open: table → tab, source → connect, others open / close",
        A::Explorer,
        &["Enter"],
    ),
    fixed(
        Cmd::ExplorerEscape,
        "explorer.escape",
        "Clear the filter (else the selection)",
        A::Explorer,
        &["Escape"],
    ),
    fixed(
        Cmd::ExplorerType,
        "explorer.type",
        "Typing goes to the filter box",
        A::Explorer,
        &[],
    ),
    d(
        Cmd::Palette,
        "nav.palette",
        "Command palette / go to anything",
        A::Navigation,
        &["cmd+K", "cmd+shift+P"],
    ),
    d(
        Cmd::ExplorerLocate,
        "explorer.locate",
        "Select opened table in explorer",
        A::Navigation,
        &["cmd+shift+L"],
    ),
    d(
        Cmd::FindInFiles,
        "nav.find_in_files",
        "Find in files",
        A::Navigation,
        &["cmd+shift+F"],
    )
    .in_palette("Find in files…"),
    d(
        Cmd::ToggleSide,
        "window.side",
        "Toggle side panel",
        A::Window,
        &["cmd+B"],
    ),
    d(
        Cmd::ExplorerToggle,
        "explorer.toggle",
        "Collapse / expand the explorer",
        A::Window,
        &["cmd+1"],
    ),
    d(
        Cmd::ConsoleSave,
        "console.save",
        "Save console to its file",
        A::Window,
        &["cmd+S"],
    ),
    d(
        Cmd::ConsoleSaveAs,
        "console.save_as",
        "Save console as…",
        A::Window,
        &["cmd+shift+S"],
    ),
    d(
        Cmd::TerminalToggle,
        "terminal.toggle",
        "Show / hide the terminal",
        A::Window,
        &["ctrl+Backtick"],
    ),
    d(
        Cmd::TabRename,
        "tab.rename",
        "Rename console tab…",
        A::Window,
        &["F2"],
    ),
    d(Cmd::TabPin, "tab.pin", "Pin / unpin tab", A::Window, &[]),
    d(
        Cmd::TabCloseOthers,
        "tab.close_others",
        "Close other tabs (keeps pinned)",
        A::Window,
        &[],
    ),
    d(
        Cmd::TabNext,
        "tab.next",
        "Next tab",
        A::Window,
        &["ctrl+Tab"],
    ),
    d(
        Cmd::TabPrev,
        "tab.prev",
        "Previous tab",
        A::Window,
        &["ctrl+shift+Tab"],
    ),
    d(
        Cmd::WorkspaceSwitch,
        "workspace.switch",
        "Switch workspace…",
        A::Window,
        &[],
    ),
    d(
        Cmd::NewConsole,
        "window.new_console",
        "New console",
        A::Window,
        &["cmd+T"],
    ),
    d(
        Cmd::CloseResult,
        "window.close_result",
        "Close result tab",
        A::Window,
        &["cmd+W"],
    ),
    d(
        Cmd::ToggleHistory,
        "window.history",
        "Toggle query history",
        A::Window,
        &["cmd+shift+H"],
    )
    .in_palette("Toggle history"),
    d(
        Cmd::ToggleOutput,
        "window.output",
        "Toggle output",
        A::Window,
        &["cmd+shift+O"],
    ),
    d(
        Cmd::ToggleToolWindow,
        "window.tool_window",
        "Collapse / expand the tool window",
        A::Window,
        &["cmd+J"],
    ),
    d(
        Cmd::Assistant,
        "window.assistant",
        "Write query… (assistant)",
        A::Window,
        &["cmd+shift+I"],
    ),
    d(Cmd::Keymap, "window.keymap", "Keymap", A::Window, &[]),
    d(
        Cmd::Settings,
        "window.settings",
        "Settings",
        A::Window,
        &["cmd+Comma"],
    ),
    d(
        Cmd::CheatSheet,
        "window.cheat_sheet",
        "Keyboard cheat sheet",
        A::Window,
        &["cmd+shift+Slash"],
    ),
];

pub fn def(cmd: Cmd) -> &'static Def {
    DEFS.iter()
        .find(|d| d.cmd == cmd)
        .expect("every Cmd has a Def")
}

/// The command palette's text for `cmd` (its `label` unless the row sets
/// its own with `in_palette`): the palette's labels are defined here only.
pub fn palette_label(cmd: Cmd) -> &'static str {
    let d = def(cmd);
    d.palette.unwrap_or(d.label)
}

/// A key with modifiers. `cmd` = ⌘ on macOS, Ctrl elsewhere; `ctrl` = the
/// macOS Control key (same as `cmd` elsewhere).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

impl Chord {
    /// `cmd+shift+K`, `alt+ArrowUp`, `F5` (key names as egui spells them).
    pub fn parse(s: &str) -> Option<Chord> {
        let mut c = Chord {
            cmd: false,
            ctrl: false,
            alt: false,
            shift: false,
            key: Key::A,
        };
        let mut key = None;
        for part in s.split('+').map(str::trim) {
            match part.to_ascii_lowercase().as_str() {
                "cmd" | "command" => c.cmd = true,
                "ctrl" | "control" => c.ctrl = true,
                "alt" | "option" | "opt" => c.alt = true,
                "shift" => c.shift = true,
                "" => key = Some(Key::Plus),
                _ => key = Some(Key::from_name(part)?),
            }
        }
        c.key = key?;
        Some(c)
    }

    /// Inverse of `parse`.
    pub fn to_config(self) -> String {
        let mut s = String::new();
        for (on, name) in [
            (self.cmd, "cmd+"),
            (self.ctrl, "ctrl+"),
            (self.alt, "alt+"),
            (self.shift, "shift+"),
        ] {
            if on {
                s.push_str(name);
            }
        }
        s.push_str(self.key.name());
        s
    }

    /// From a key event's modifiers.
    pub fn from_event(key: Key, m: Modifiers) -> Chord {
        let mac = cfg!(target_os = "macos");
        Chord {
            cmd: if mac {
                m.mac_cmd || (m.command && !m.ctrl)
            } else {
                m.ctrl || m.command
            },
            ctrl: mac && m.ctrl,
            alt: m.alt,
            shift: m.shift,
            key,
        }
    }

    pub fn matches(self, key: Key, m: Modifiers) -> bool {
        if key != self.key {
            return false;
        }
        let mut got = Chord::from_event(key, m);
        // Keys typed with Shift on most layouts (+ ? : …) match without it.
        if !self.shift
            && matches!(
                key,
                Key::Plus | Key::Questionmark | Key::Colon | Key::Exclamationmark | Key::Pipe
            )
        {
            got.shift = false;
        }
        got == self.normalized()
    }

    /// Off macOS, ctrl and cmd are the same key.
    fn normalized(self) -> Chord {
        if cfg!(target_os = "macos") {
            self
        } else {
            Chord {
                cmd: self.cmd || self.ctrl,
                ctrl: false,
                ..self
            }
        }
    }

    /// `⌥⌘L` on macOS, `Ctrl+Alt+L` elsewhere.
    pub fn label(self) -> String {
        let k = key_symbol(self.key);
        if cfg!(target_os = "macos") {
            let mut s = String::new();
            if self.ctrl {
                s.push('⌃');
            }
            if self.alt {
                s.push('⌥');
            }
            if self.shift {
                s.push('⇧');
            }
            if self.cmd {
                s.push('⌘');
            }
            s + k
        } else {
            let n = self.normalized();
            let mut parts = Vec::new();
            if n.cmd {
                parts.push("Ctrl");
            }
            if n.alt {
                parts.push("Alt");
            }
            if n.shift {
                parts.push("Shift");
            }
            parts.push(k);
            parts.join("+")
        }
    }

    /// Bare keys (no ⌘ / ⌃ / ⌥) — fine in grids and canvases, not while
    /// typing.
    pub fn is_bare(self) -> bool {
        !self.cmd && !self.ctrl && !self.alt
    }
}

fn key_symbol(k: Key) -> &'static str {
    match k {
        Key::ArrowUp => "↑",
        Key::ArrowDown => "↓",
        Key::ArrowLeft => "←",
        Key::ArrowRight => "→",
        Key::Enter => "↵",
        Key::Backspace => "⌫",
        Key::Delete => "⌦",
        Key::Escape => "Esc",
        Key::Tab => "⇥",
        Key::Space => "Space",
        Key::Plus => "+",
        Key::Equals => "=",
        Key::Minus => "-",
        _ => k.symbol_or_name(),
    }
}

/// Defaults plus the user's overrides.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Keymap {
    overrides: BTreeMap<Cmd, Vec<Chord>>,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct File {
    #[serde(default)]
    bindings: BTreeMap<String, Vec<String>>,
}

impl Keymap {
    pub fn chords(&self, cmd: Cmd) -> Vec<Chord> {
        self.bound(cmd).to_vec()
    }

    /// The chords in effect, borrowed (asked for many commands per frame).
    fn bound(&self, cmd: Cmd) -> &[Chord] {
        match self.overrides.get(&cmd) {
            Some(v) => v,
            None => default_chords(cmd),
        }
    }

    pub fn is_default(&self, cmd: Cmd) -> bool {
        !self.overrides.contains_key(&cmd)
    }

    /// Replace the chords of `cmd` (back to default when equal to it).
    pub fn set(&mut self, cmd: Cmd, chords: Vec<Chord>) {
        if def(cmd).fixed {
            return;
        }
        if chords == default_chords(cmd) {
            self.overrides.remove(&cmd);
        } else {
            self.overrides.insert(cmd, chords);
        }
    }

    pub fn reset(&mut self, cmd: Cmd) {
        self.overrides.remove(&cmd);
    }

    pub fn reset_all(&mut self) {
        self.overrides.clear();
    }

    /// Commands sharing a chord where both can fire: same area, or one of
    /// them global (Navigation / Window). Console vs Grid share ⌘↵ on
    /// purpose (focus decides), so different non-global areas never clash.
    pub fn conflicts(&self) -> Vec<(Cmd, Cmd, Chord)> {
        let mut out = Vec::new();
        for (i, a) in DEFS.iter().enumerate() {
            for b in &DEFS[i + 1..] {
                if a.area != b.area && !a.area.global() && !b.area.global() {
                    continue;
                }
                for ca in self.chords(a.cmd) {
                    if self
                        .chords(b.cmd)
                        .iter()
                        .any(|cb| cb.normalized() == ca.normalized())
                    {
                        out.push((a.cmd, b.cmd, ca));
                    }
                }
            }
        }
        out
    }

    /// Other commands `chord` would clash with if given to `cmd`.
    pub fn clashes(&self, cmd: Cmd, chord: Chord) -> Vec<Cmd> {
        let area = def(cmd).area;
        DEFS.iter()
            .filter(|d| d.cmd != cmd)
            .filter(|d| d.area == area || d.area.global() || area.global())
            .filter(|d| {
                self.chords(d.cmd)
                    .iter()
                    .any(|c| c.normalized() == chord.normalized())
            })
            .map(|d| d.cmd)
            .collect()
    }

    pub fn from_toml(text: &str) -> UiResult<Keymap> {
        let f: File = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut k = Keymap::default();
        for (id, keys) in f.bindings {
            let Some(d) = DEFS.iter().find(|d| d.id == id) else {
                continue;
            };
            let chords: Vec<Chord> = keys.iter().filter_map(|s| Chord::parse(s)).collect();
            k.set(d.cmd, chords);
        }
        Ok(k)
    }

    pub fn to_toml(&self) -> String {
        let f = File {
            bindings: self
                .overrides
                .iter()
                .map(|(cmd, v)| {
                    (
                        def(*cmd).id.to_owned(),
                        v.iter().map(|c| c.to_config()).collect(),
                    )
                })
                .collect(),
        };
        toml::to_string(&f).unwrap_or_default()
    }
}

fn default_chords(cmd: Cmd) -> &'static [Chord] {
    static PARSED: LazyLock<BTreeMap<Cmd, Vec<Chord>>> = LazyLock::new(|| {
        DEFS.iter()
            .map(|d| {
                let keys = d.keys.iter().filter_map(|s| Chord::parse(s));
                (d.cmd, keys.collect())
            })
            .collect()
    });
    PARSED.get(&cmd).map_or(&[], Vec::as_slice)
}

/// Where the keymap in use lives: the egui context's temp data, so every
/// window (and every test harness) has its own and nothing is global.
fn data_id() -> egui::Id {
    egui::Id::unique("dbreak.keymap")
}

/// The keymap in use (shared; the defaults until one is installed).
///
/// Never call this inside an `input` / `input_mut` / `memory` closure: it
/// locks the context. Fetch it first and use [`Keymap::consume`] /
/// [`Keymap::pressed`] inside the closure.
pub fn of(ctx: &egui::Context) -> Arc<Keymap> {
    static DEFAULT: LazyLock<Arc<Keymap>> = LazyLock::new(Arc::default);
    ctx.data(|d| d.get_temp(data_id()))
        .unwrap_or_else(|| Arc::clone(&DEFAULT))
}

/// Make `k` the keymap in use for `ctx`.
pub fn install(ctx: &egui::Context, k: Keymap) {
    ctx.data_mut(|d| d.insert_temp(data_id(), Arc::new(k)));
}

/// First chord of `cmd` for menus / tooltips ("" when unbound).
pub fn label(ctx: &egui::Context, cmd: Cmd) -> String {
    of(ctx).label(cmd)
}

/// "Label (⌘K)" for tooltips.
pub fn hint(ctx: &egui::Context, text: &str, cmd: Cmd) -> String {
    of(ctx).hint(text, cmd)
}

/// Consume a key press bound to `cmd` from `ctx`'s input. True if found.
pub fn take(ctx: &egui::Context, cmd: Cmd) -> bool {
    let k = of(ctx);
    ctx.input_mut(|i| k.consume(i, cmd))
}

impl Keymap {
    /// First chord of `cmd` ("" when unbound).
    pub fn label(&self, cmd: Cmd) -> String {
        self.bound(cmd)
            .first()
            .map(|c| c.label())
            .unwrap_or_default()
    }

    /// "Label (⌘K)" for tooltips.
    pub fn hint(&self, text: &str, cmd: Cmd) -> String {
        match self.label(cmd) {
            k if k.is_empty() => text.to_owned(),
            k => format!("{text} ({k})"),
        }
    }

    /// Consume a key press bound to `cmd` (exact modifiers). True if found.
    pub fn consume(&self, i: &mut egui::InputState, cmd: Cmd) -> bool {
        let chords = self.bound(cmd);
        if chords.is_empty() {
            return false;
        }
        let mut hit = false;
        i.events.retain(|e| {
            if let Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = e
                && chords.iter().any(|c| c.matches(*key, *modifiers))
            {
                hit = true;
                return false;
            }
            true
        });
        hit
    }

    /// Like `consume` but leaves the event for others.
    pub fn pressed(&self, i: &egui::InputState, cmd: Cmd) -> bool {
        let chords = self.bound(cmd);
        i.events.iter().any(|e| {
            matches!(e, Event::Key { key, pressed: true, modifiers, .. }
                if chords.iter().any(|c| c.matches(*key, *modifiers)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_one_definition_and_parsable_defaults() {
        let mut ids = std::collections::HashSet::new();
        for d in DEFS {
            assert!(ids.insert(d.id), "duplicate id {}", d.id);
            for k in d.keys {
                assert!(Chord::parse(k).is_some(), "bad default {k} for {}", d.id);
            }
        }
        // Every Cmd variant is in the table (def() would panic otherwise).
        for d in DEFS {
            assert_eq!(def(d.cmd).id, d.id);
        }
    }

    #[test]
    fn defaults_have_no_conflicts() {
        assert_eq!(Keymap::default().conflicts(), vec![]);
    }

    #[test]
    fn assistant_send_is_a_command_of_its_own_area() {
        let km = Keymap::default();
        let enter = Chord::parse("cmd+Enter").unwrap();
        assert!(km.chords(Cmd::AssistantSend).contains(&enter));
        assert_eq!(def(Cmd::AssistantSend).area, Area::Assistant);
        // Same chord as Run, but in another area: no clash with the console.
        assert!(!km.clashes(Cmd::AssistantSend, enter).contains(&Cmd::Run));
        assert!(Area::ALL.contains(&Area::Assistant));
    }

    #[test]
    fn explorer_commands_have_their_own_area_and_defaults() {
        let km = Keymap::default();
        let f5 = Chord::parse("F5").unwrap();
        let cmd_r = Chord::parse("cmd+R").unwrap();
        assert_eq!(def(Cmd::ExplorerRefresh).area, Area::Explorer);
        assert_eq!(km.chords(Cmd::ExplorerRefresh), vec![cmd_r, f5]);
        assert_eq!(def(Cmd::ExplorerCollapseAll).area, Area::Explorer);
        // Locate works from anywhere (you are looking at a table tab).
        assert!(def(Cmd::ExplorerLocate).area.global());
        assert_eq!(
            km.chords(Cmd::ExplorerLocate),
            vec![Chord::parse("cmd+shift+L").unwrap()]
        );
        assert!(Area::ALL.contains(&Area::Explorer));
        assert!(!Area::Explorer.global());
        for c in [
            Cmd::ExplorerMove,
            Cmd::ExplorerOpen,
            Cmd::ExplorerEscape,
            Cmd::ExplorerType,
        ] {
            assert!(def(c).fixed, "{c:?} is handled by the tree itself");
            assert_eq!(def(c).area, Area::Explorer);
        }
        // No chord twice inside the Explorer area.
        let mut seen = Vec::new();
        for d in DEFS.iter().filter(|d| d.area == Area::Explorer) {
            for c in km.chords(d.cmd) {
                assert!(!seen.contains(&c), "{} repeats {c:?}", d.id);
                seen.push(c);
            }
        }
    }

    /// F5 is both Reload page (grid) and Refresh selected (explorer) on
    /// purpose: the focus decides (the explorer takes it only while the
    /// tree has the keyboard focus; docs/KEYMAP.md says so).
    #[test]
    fn grid_and_explorer_share_f5_on_purpose() {
        let km = Keymap::default();
        let f5 = Chord::parse("F5").unwrap();
        assert!(km.chords(Cmd::ReloadPage).contains(&f5));
        assert!(km.chords(Cmd::ExplorerRefresh).contains(&f5));
        assert!(km.conflicts().is_empty());
        assert!(
            !km.clashes(Cmd::ExplorerRefresh, f5)
                .contains(&Cmd::ReloadPage)
        );
    }

    /// docs/KEYMAP.md lists every Explorer command and the F5 pair.
    #[test]
    fn keymap_doc_lists_the_explorer_commands() {
        let doc = include_str!("../../../docs/KEYMAP.md");
        for d in DEFS.iter().filter(|d| d.area == Area::Explorer) {
            assert!(doc.contains(&format!("`{}`", d.id)), "{} missing", d.id);
        }
        assert!(doc.contains(&format!("`{}`", def(Cmd::ExplorerLocate).id)));
        assert!(doc.contains(&format!("`{}`", def(Cmd::ReloadPage).id)));
    }

    /// X15 (B3): the tab / console / terminal commands, global, with their
    /// defaults, clashing with nothing (Ctrl+Tab is not the ERD's bare
    /// Tab, ⌘1 not its bare 1).
    #[test]
    fn x15_commands_are_global_with_their_defaults() {
        let km = Keymap::default();
        let want: [(Cmd, &[&str]); 10] = [
            (Cmd::ExplorerToggle, &["cmd+1"]),
            (Cmd::ConsoleSave, &["cmd+S"]),
            (Cmd::ConsoleSaveAs, &["cmd+shift+S"]),
            (Cmd::TerminalToggle, &["ctrl+Backtick"]),
            (Cmd::TabRename, &["F2"]),
            (Cmd::TabPin, &[]),
            (Cmd::TabCloseOthers, &[]),
            (Cmd::TabNext, &["ctrl+Tab"]),
            (Cmd::TabPrev, &["ctrl+shift+Tab"]),
            (Cmd::WorkspaceSwitch, &[]),
        ];
        for (c, keys) in want {
            let d = def(c);
            assert_eq!(d.area, Area::Window, "{}", d.id);
            assert!(!d.fixed, "{} is rebindable", d.id);
            let chords: Vec<Chord> = keys.iter().map(|k| Chord::parse(k).unwrap()).collect();
            assert_eq!(km.chords(c), chords, "{}", d.id);
            for ch in chords {
                assert!(km.clashes(c, ch).is_empty(), "{} clashes", d.id);
            }
        }
        assert!(km.conflicts().is_empty());
        // The terminal toggle is the real Control key on macOS too.
        assert!(Chord::parse("ctrl+Backtick").unwrap().ctrl);
    }

    /// docs/KEYMAP.md lists every X15 command id.
    #[test]
    fn keymap_doc_lists_the_x15_commands() {
        let doc = include_str!("../../../docs/KEYMAP.md");
        for id in [
            "explorer.toggle",
            "console.save",
            "console.save_as",
            "terminal.toggle",
            "tab.rename",
            "tab.pin",
            "tab.close_others",
            "tab.next",
            "tab.prev",
            "workspace.switch",
        ] {
            assert!(DEFS.iter().any(|d| d.id == id), "{id} not a command");
            assert!(
                doc.contains(&format!("`{id}`")),
                "{id} missing in KEYMAP.md"
            );
        }
    }

    #[test]
    fn chord_round_trips_through_config_text() {
        for s in [
            "cmd+alt+shift+L",
            "ctrl+Space",
            "alt+ArrowUp",
            "F5",
            "cmd+Slash",
        ] {
            let c = Chord::parse(s).unwrap();
            assert_eq!(Chord::parse(&c.to_config()), Some(c));
        }
        assert!(Chord::parse("cmd+NoSuchKey").is_none());
    }

    #[test]
    fn matching_is_exact_on_modifiers() {
        let k = Chord::parse("cmd+K").unwrap();
        let cmd = if cfg!(target_os = "macos") {
            Modifiers::MAC_CMD | Modifiers::COMMAND
        } else {
            Modifiers::CTRL | Modifiers::COMMAND
        };
        assert!(k.matches(Key::K, cmd));
        assert!(!k.matches(Key::K, cmd | Modifiers::SHIFT));
        assert!(!k.matches(Key::J, cmd));
        let up = Chord::parse("alt+ArrowUp").unwrap();
        assert!(up.matches(Key::ArrowUp, Modifiers::ALT));
        assert!(!up.matches(Key::ArrowUp, Modifiers::ALT | Modifiers::SHIFT));
    }

    #[test]
    fn overrides_save_only_what_differs_and_load_back() {
        let mut k = Keymap::default();
        k.set(
            Cmd::FormatStatement,
            vec![Chord::parse("cmd+shift+L").unwrap()],
        );
        k.set(Cmd::Duplicate, vec![]);
        k.set(Cmd::Run, default_chords(Cmd::Run).to_vec());
        let text = k.to_toml();
        assert!(
            text.contains("\"console.format\" = [\"cmd+shift+L\"]"),
            "{text}"
        );
        assert!(text.contains("\"console.duplicate\" = []"), "{text}");
        assert!(!text.contains("console.run"));
        let back = Keymap::from_toml(&text).unwrap();
        assert_eq!(back, k);
        assert!(back.chords(Cmd::Duplicate).is_empty());
        // Unknown ids and fixed rows are ignored.
        let k2 = Keymap::from_toml("[bindings]\n\"nope\" = [\"F1\"]\n\"grid.move\" = [\"F2\"]\n")
            .unwrap();
        assert_eq!(k2, Keymap::default());
    }

    #[test]
    fn conflicts_and_clashes_are_reported() {
        let mut k = Keymap::default();
        let cmd_k = Chord::parse("cmd+K").unwrap();
        // Console chord taken by a global one.
        k.set(Cmd::Duplicate, vec![cmd_k]);
        let c = k.conflicts();
        assert_eq!(c.len(), 1);
        assert!(k.clashes(Cmd::Duplicate, cmd_k).contains(&Cmd::Palette));
        // Grid and ERD may share a chord (never live together).
        let f9 = Chord::parse("F9").unwrap();
        k.set(Cmd::ReloadPage, vec![f9]);
        k.set(Cmd::ErdFit, vec![f9]);
        assert_eq!(k.conflicts().len(), 1);
        k.reset_all();
        assert_eq!(k, Keymap::default());
    }

    #[test]
    fn labels_use_mac_glyph_order() {
        let c = Chord::parse("cmd+alt+shift+L").unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(c.label(), "⌥⇧⌘L");
            assert_eq!(Chord::parse("ctrl+Space").unwrap().label(), "⌃Space");
        } else {
            assert_eq!(c.label(), "Ctrl+Alt+Shift+L");
        }
    }
}
