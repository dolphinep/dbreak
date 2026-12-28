//! The IDE shell around the screens: top bar, activity bar + side panel,
//! the egui_dock tree in the centre, status bar, command palette, toasts,
//! persisted layout and theme.
//!
//! W1b: the dock has two zones. The **editor area** (top) holds consoles,
//! tables opened from the explorer, DDL, ERDs and the Assistant; the **tool
//! window** (bottom) holds `Results` (the active console's results), `Output`,
//! `Problems` (linter findings of the active console) and `Terminal`.

use crate::keymap as km;
use dbreak_core::model::RoutineKind;
use std::collections::HashSet;

use egui::{Color32, CornerRadius, Frame, Margin, RichText, Sense, Stroke, vec2};
use egui_dock::tab_viewer::OnCloseResponse;
use egui_dock::{DockArea, DockState, NodeIndex, TabViewer, Tree};

use super::*;
use crate::logging::LogErr;
use crate::ui::tokens::{self, ACTIVITY_BAR_W, S1, S2, S3, STATUS_BAR_H, TOP_BAR_H, semibold};
use crate::ui::widgets as w;

/// What a dock tab shows. Consoles and results are referred to by a uid that
/// never changes while they live (their index in the vectors does).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
pub(super) enum Tab {
    Console(u64),
    /// A result as its own dock tab (before W1b). Only read from old
    /// layout files; dropped on load.
    Result(u64),
    /// W1b tool window: the results of the active console, with their own
    /// tab strip (switching consoles switches the results).
    Results,
    /// W1b editor area: a table opened from the explorer (or its DDL); the
    /// rows still live in the owning console's `tabs`.
    Table(u64),
    /// W1b tool window: linter findings of the active console.
    Problems,
    /// W1b tool window; W2a: the built-in terminal (`termview.rs`).
    Terminal,
    History,
    Output,
    /// The selected row of the focused result, vertically (V2).
    Record,
    /// An ER diagram / relationship graph (V4); the view lives in `erds`.
    Erd(u64),
    /// The AI chat (V6).
    Assistant,
    /// W2c tool window: Find in files (⌘⇧F), shown on demand.
    Find,
    /// W3b: a schema comparison (`compares`).
    Compare(u64),
    /// X2: Settings (⌘,), in the editor area.
    Settings,
    /// X2: first-run Welcome (no data sources yet), in the editor area.
    Welcome,
}

// Review S12: the settings.json schema lives in `dbreak-config`; the app adds
// the fields typed by its UI crates.
pub(super) use dbreak_config::settings::{
    ColPrefs, GridPrefs, ResultsPlacement, SideView, SshSettings,
};

/// Saved between runs in `<workspace>/settings.json`: the shared schema
/// ([`dbreak_config::settings::Settings`], flattened in, so the file stays
/// one object) plus the fields typed by the UI crates.
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Clone, Default)]
pub(super) struct Settings {
    #[serde(flatten)]
    pub base: dbreak_config::settings::Settings,
    /// X2: density, font sizes, focus ring.
    #[serde(default)]
    pub appearance: tokens::Appearance,
    /// X15 (C3): font files of your own for the `custom` UI / mono faces.
    #[serde(default, skip_serializing_if = "crate::ui::fonts::FontFiles::is_empty")]
    pub font_files: crate::ui::fonts::FontFiles,
    /// X2: where Run / Explain / Auto-Manual sit.
    #[serde(default)]
    pub top_bar: appearance::TopBar,
    /// Assistant provider, model, prompt (V6; never the API key).
    #[serde(default)]
    pub ai: crate::ai::AiSettings,
    /// In-app MCP server (V6; HTTP off by default).
    #[serde(default)]
    pub mcp: mcp::McpSettings,
}

/// A file directly under `~/.config/dbreak` (shared by all workspaces).
pub(super) fn config_path(file: &str) -> Option<std::path::PathBuf> {
    Some(crate::workspace::config_root()?.join(file))
}

/// `settings.json` of a workspace.
pub(super) fn load_settings(dir: &std::path::Path) -> Settings {
    dbreak_config::settings::load(dir)
}

fn write_config(dir: &std::path::Path, file: &str, body: &str) {
    if let Err(e) = dbreak_config::files::write_atomic(&dir.join(file), body) {
        tracing::warn!("{file} not saved: {e}");
    }
}

/// Review S14: what a keymap command does when picked in the command
/// palette (its label and keys come from `km::DEFS`). `None`: not a palette
/// command of its own (editor commands go in as `Action::Editor`).
fn palette_action(c: km::Cmd) -> Option<Action> {
    Some(match c {
        km::Cmd::Run => Action::Run,
        km::Cmd::Explain => Action::Explain(false),
        km::Cmd::NewConsole => Action::NewConsole,
        km::Cmd::FindInResult => Action::FindInResult,
        km::Cmd::CloseResult => Action::CloseResult,
        km::Cmd::ToggleHistory => Action::ToggleHistory,
        km::Cmd::ToggleOutput => Action::ToggleOutput,
        km::Cmd::ToggleSide => Action::ToggleSide,
        km::Cmd::ExplorerToggle => Action::ToggleExplorer,
        km::Cmd::ConsoleSave => Action::SaveConsole,
        km::Cmd::ConsoleSaveAs => Action::SaveConsoleAs,
        km::Cmd::TerminalToggle => Action::ToggleTerminal,
        km::Cmd::TabRename => Action::RenameTab,
        km::Cmd::TabPin => Action::PinTab,
        km::Cmd::TabCloseOthers => Action::CloseOtherTabs,
        km::Cmd::TabNext => Action::CycleTab(true),
        km::Cmd::TabPrev => Action::CycleTab(false),
        km::Cmd::WorkspaceSwitch => Action::PickWorkspace,
        km::Cmd::ToggleToolWindow => Action::ToggleToolWindow,
        km::Cmd::Assistant => Action::Ask(Ask::WriteQuery),
        km::Cmd::FindInFiles => Action::FindInFiles,
        km::Cmd::Keymap => Action::Keymap,
        km::Cmd::Settings => Action::OpenSettings,
        km::Cmd::FocusTerminal => Action::FocusTerminal,
        km::Cmd::ExplorerLocate => Action::LocateInExplorer,
        km::Cmd::ExplorerCollapseAll => Action::CollapseExplorer,
        km::Cmd::ExplorerRefresh => Action::RefreshExplorerSelection,
        _ => return None,
    })
}

/// Tabs of the bottom tool window in a fresh layout, in order.
const TOOL_TABS: [Tab; 4] = [Tab::Results, Tab::Output, Tab::Problems, Tab::Terminal];
/// Every tool-window tab, in order (W2c: `Find` is shown on demand).
const TOOL_ORDER: [Tab; 5] = [
    Tab::Results,
    Tab::Output,
    Tab::Problems,
    Tab::Terminal,
    Tab::Find,
];

/// Share of the height the editor area gets in a fresh layout.
const EDITOR_FRACTION: f32 = 0.52;

/// Tooltip of the Explain analyze button (and its ⋯ menu entry).
pub(super) const ANALYZE_TIP: &str = "Explain analyze — runs the statement! (ANALYZE, BUFFERS)";

/// X11: what [`DBreakApp::run_controls`] draws (the console toolbar gives
/// these up as its leaf narrows; the top bar always draws them all).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RunBar {
    /// "Explain", "Commit", "Rollback", "tx open" as words and Auto | Manual
    /// as a segmented pair; false = icons and one Auto / Manual button.
    pub labels: bool,
    /// Explain in the row (false: in the console's ⋯ menu).
    pub explain_in_row: bool,
    /// Explain analyze in the row (false: in the console's ⋯ menu).
    pub analyze_in_row: bool,
}

/// X15 (B2): width of the explorer folded to its rail.
pub(super) const EXPLORER_RAIL_W: f32 = 36.0;

/// X15: how long the status bar says "reconnected" after a reconnect.
const RECONNECT_NOTE: std::time::Duration = std::time::Duration::from_secs(10);

impl RunBar {
    pub const FULL: Self = Self {
        labels: true,
        explain_in_row: true,
        analyze_in_row: true,
    };
}

/// The editor area above (consoles), the tool window below.
pub(super) fn default_dock(first_console: u64) -> DockState<Tab> {
    let mut d = DockState::new(vec![Tab::Console(first_console)]);
    d.main_surface_mut()
        .split_below(NodeIndex::root(), EDITOR_FRACTION, TOOL_TABS.to_vec());
    d
}

/// The saved layout of a workspace (`layout.json`), see `parse_layout`.
pub(super) fn load_layout(dir: &std::path::Path, uids: &[u64]) -> Option<(DockState<Tab>, bool)> {
    let text = std::fs::read_to_string(dir.join("layout.json")).ok()?;
    parse_layout(&text, uids)
}

/// X13: the explorer part of a workspace's `layout.json` (`None` when the
/// file or the key is missing or unreadable).
pub(super) fn load_explorer(dir: &std::path::Path) -> Option<sources::SavedTree> {
    parse_explorer(&std::fs::read_to_string(dir.join("layout.json")).ok()?)
}

/// X13: the `explorer` object of a layout file, if any.
pub(super) fn parse_explorer(text: &str) -> Option<sources::SavedTree> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    serde_json::from_value(v.get("explorer")?.clone()).ok()
}

/// X15 (B1): the `tabs` list (pins, colours) of a workspace's `layout.json`.
pub(super) fn load_saved_tabs(dir: &std::path::Path) -> Vec<tabs::SavedTab> {
    std::fs::read_to_string(dir.join("layout.json"))
        .map(|t| tabs::parse_saved_tabs(&t))
        .unwrap_or_default()
}

/// The text of `layout.json`: the dock state, plus (X13) the explorer
/// under its own key and (X15) the tabs' pins and colours under `tabs`,
/// each only when there is anything to keep. A version before X13 / X15
/// reads the dock state and ignores the keys.
pub(super) fn layout_json(
    dock: &DockState<Tab>,
    tree: &sources::SavedTree,
    tabs: &[tabs::SavedTab],
) -> Option<String> {
    let mut v = serde_json::to_value(dock).ok()?;
    if !tree.is_empty() {
        v.as_object_mut()?
            .insert("explorer".into(), serde_json::to_value(tree).ok()?);
    }
    if !tabs.is_empty() {
        v.as_object_mut()?
            .insert("tabs".into(), serde_json::to_value(tabs).ok()?);
    }
    serde_json::to_string(&v).ok()
}

/// A saved layout with only the consoles that were restored (`uids`); result,
/// table and diagram tabs are not restored. A layout from before W1b (no
/// tool window: neither `Problems` nor `Terminal`) is replaced by the default
/// one; the flag says so, for a note in Output.
pub(super) fn parse_layout(text: &str, uids: &[u64]) -> Option<(DockState<Tab>, bool)> {
    let mut d: DockState<Tab> = serde_json::from_str(text).ok()?;
    let (mut results, mut history, mut output, mut record, mut assistant) =
        (false, false, false, false, false);
    let (mut problems, mut terminal, mut find) = (false, false, false);
    let mut consoles: HashSet<u64> = HashSet::new();
    let mut fresh = false;
    d.retain_tabs(|t| {
        // Diagrams are not restored (they rebuild from the schema quickly);
        // neither are results or tables (they re-run).
        if matches!(
            t,
            Tab::Erd(_)
                | Tab::Result(_)
                | Tab::Table(_)
                | Tab::Compare(_)
                | Tab::Settings
                | Tab::Welcome
        ) {
            return false;
        }
        let seen = match t {
            Tab::Console(u) => {
                // A layout from before V3 names console 1 only.
                if !uids.contains(u) {
                    *u = uids[0];
                }
                fresh = !consoles.insert(*u);
                &mut fresh
            }
            Tab::Results => &mut results,
            Tab::Problems => &mut problems,
            Tab::Terminal => &mut terminal,
            Tab::Find => &mut find,
            Tab::History => &mut history,
            Tab::Output => &mut output,
            Tab::Record => &mut record,
            Tab::Assistant => &mut assistant,
            Tab::Erd(_)
            | Tab::Result(_)
            | Tab::Table(_)
            | Tab::Compare(_)
            | Tab::Settings
            | Tab::Welcome => {
                unreachable!()
            }
        };
        !std::mem::replace(seen, true)
    });
    if consoles.is_empty() {
        return None;
    }
    if !(problems || terminal) {
        return Some((default_dock(uids[0]), true));
    }
    Some((d, false))
}

/// Restored consoles keep their uids; new uids start above them.
pub(super) fn reserve_uids(max: u64) {
    let next = (max + 1).max(100);
    UID.fetch_max(next, std::sync::atomic::Ordering::Relaxed);
}

static UID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(100);

fn uid_counter() -> u64 {
    UID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// A fresh uid for a console or a result tab.
pub(super) fn new_uid() -> u64 {
    uid_counter()
}

// --------------------------------------------------------------- dock sync

fn find(tree: &Tree<Tab>, pred: impl Fn(&Tab) -> bool) -> Option<(NodeIndex, egui_dock::TabIndex)> {
    tree.find_tab_from(pred)
}

fn remove(tree: &mut Tree<Tab>, tab: Tab) {
    if let Some(at) = tree.find_tab(&tab) {
        tree.remove_tab(at);
    }
}

/// Insert `tab` into the leaf `node` at its place among the tool-window tabs
/// (Results, Output, Problems, Terminal), else at the end.
fn insert_into(tree: &mut Tree<Tab>, node: NodeIndex, tab: Tab, focus: bool) {
    if let Some(leaf) = tree[node].get_leaf_mut() {
        let rank = |t: &Tab| TOOL_ORDER.iter().position(|x| x == t);
        let at = match rank(&tab) {
            Some(r) => leaf
                .tabs()
                .iter()
                .position(|t| rank(t).is_some_and(|x| x > r))
                .unwrap_or(leaf.len()),
            None => leaf.len(),
        };
        leaf.insert_tab(at, tab);
        if focus {
            leaf.set_active_tab(at).log_debug("select the dock tab");
        }
    }
}

/// The leaf of the editor area: the one with a console (or a table / ERD).
pub(super) fn editor_leaf(tree: &Tree<Tab>) -> NodeIndex {
    find(tree, |t| matches!(t, Tab::Console(_)))
        .or_else(|| find(tree, |t| matches!(t, Tab::Table(_) | Tab::Erd(_))))
        .map(|(n, _)| n)
        .unwrap_or(NodeIndex::root())
}

/// The tool-window leaf: the one holding any of its tabs.
fn tool_leaf(tree: &Tree<Tab>) -> Option<NodeIndex> {
    TOOL_ORDER
        .iter()
        .find_map(|t| tree.find_tab(t))
        .map(|(n, _)| n)
}

/// Put a tool-window tab in its leaf, or start the tool window under the
/// editor area with it.
fn place_tool_tab(tree: &mut Tree<Tab>, tab: Tab, focus: bool) {
    match tool_leaf(tree) {
        Some(n) => insert_into(tree, n, tab, focus),
        None => {
            let editor = editor_leaf(tree);
            tree.split_below(editor, EDITOR_FRACTION, vec![tab]);
        }
    }
}

impl DBreakApp {
    #[cfg(feature = "demo")]
    /// W4a demo: put console `uid` in a new pane right of the editor area.
    /// False until the dock has the tab.
    pub(super) fn split_console_right(&mut self, uid: u64) -> bool {
        let Some(dock) = self.dock.as_mut() else {
            return false;
        };
        let tree = dock.main_surface_mut();
        let Some(at) = tree.find_tab(&Tab::Console(uid)) else {
            return false;
        };
        tree.remove_tab(at);
        let editor = editor_leaf(tree);
        tree.split_right(editor, 0.5, vec![Tab::Console(uid)]);
        true
    }
}

/// Collapse or expand a leaf, keeping egui_dock's per-split bookkeeping (the
/// split fraction is left alone, so expanding restores the old height).
fn set_leaf_collapsed(tree: &mut Tree<Tab>, node: NodeIndex, collapsed: bool) {
    if !tree[node].is_leaf() || tree[node].is_collapsed() == collapsed {
        return;
    }
    tree[node].set_collapsed(collapsed);
    let mut parent = node.parent();
    while let Some(at) = parent {
        parent = at.parent();
        let (l, r) = (at.left(), at.right());
        let (lc, rc) = (
            tree[l].collapsed_leaf_count(),
            tree[r].collapsed_leaf_count(),
        );
        let count = if tree[at].is_horizontal() {
            lc.max(rc)
        } else {
            lc + rc
        };
        tree[at].set_collapsed_leaf_count(count);
        let both = tree[l].is_collapsed() && tree[r].is_collapsed();
        tree[at].set_collapsed(both);
    }
}

impl DBreakApp {
    pub(super) fn find_console(&self, uid: u64) -> Option<usize> {
        self.consoles.iter().position(|c| c.uid == uid)
    }

    pub(super) fn find_result(&self, uid: u64) -> Option<(usize, usize)> {
        self.consoles
            .iter()
            .enumerate()
            .find_map(|(ci, c)| c.tabs.iter().position(|t| t.uid == uid).map(|ti| (ci, ti)))
    }

    /// Make the dock match the app state: live consoles / tables, the tool
    /// window tabs, History / Output / Record / Assistant visibility, and
    /// which result is in front.
    fn sync_dock(&mut self) {
        self.prune_table_hosts();
        let Some(mut dock) = self.dock.take() else {
            return;
        };
        // Hidden table hosts have no tab of their own.
        let consoles: HashSet<u64> = self
            .consoles
            .iter()
            .filter(|c| !c.table_host)
            .map(|c| c.uid)
            .collect();
        let tables: HashSet<u64> = self
            .consoles
            .iter()
            .flat_map(|c| c.tabs.iter().filter(|t| t.in_editor_area()).map(|t| t.uid))
            .collect();
        let erds: HashSet<u64> = self.erd.views.iter().map(|v| v.uid).collect();
        let compares: HashSet<u64> = self.compares.iter().map(|v| v.uid).collect();
        dock.retain_tabs(|t| match t {
            Tab::Console(u) => consoles.contains(u),
            Tab::Table(u) => tables.contains(u),
            Tab::Result(_) => false,
            Tab::Erd(u) => erds.contains(u),
            Tab::Compare(u) => compares.contains(u),
            _ => true,
        });
        let tree = dock.main_surface_mut();

        for c in self.consoles.iter().filter(|c| !c.table_host) {
            if tree.find_tab(&Tab::Console(c.uid)).is_none() {
                match find(tree, |t| matches!(t, Tab::Console(_))) {
                    Some((n, _)) => insert_into(tree, n, Tab::Console(c.uid), true),
                    None => {
                        if tree.is_empty() {
                            *tree = Tree::new(vec![Tab::Console(c.uid)]);
                        } else {
                            tree.split_above(
                                NodeIndex::root(),
                                EDITOR_FRACTION,
                                vec![Tab::Console(c.uid)],
                            );
                        }
                    }
                }
            }
        }

        // Tables from the explorer sit next to the consoles.
        for c in &self.consoles {
            for t in c.tabs.iter().filter(|t| t.in_editor_area()) {
                if tree.find_tab(&Tab::Table(t.uid)).is_none() {
                    let n = editor_leaf(tree);
                    insert_into(tree, n, Tab::Table(t.uid), true);
                }
            }
        }

        // The tool window: Results (bottom placement only), Problems, Terminal.
        let bottom = self.results_placement == ResultsPlacement::Bottom;
        match (bottom, tree.find_tab(&Tab::Results).is_some()) {
            (true, false) => place_tool_tab(tree, Tab::Results, false),
            (false, true) => remove(tree, Tab::Results),
            _ => {}
        }
        for t in [Tab::Problems, Tab::Terminal] {
            if tree.find_tab(&t).is_none() {
                place_tool_tab(tree, t, false);
            }
        }
        match (self.show_log, tree.find_tab(&Tab::Output).is_some()) {
            (true, false) => place_tool_tab(tree, Tab::Output, true),
            (false, true) => remove(tree, Tab::Output),
            _ => {}
        }
        match (self.show_settings, tree.find_tab(&Tab::Settings).is_some()) {
            (true, false) => {
                let n = editor_leaf(tree);
                insert_into(tree, n, Tab::Settings, true);
            }
            (false, true) => remove(tree, Tab::Settings),
            _ => {}
        }
        match (self.show_welcome, tree.find_tab(&Tab::Welcome).is_some()) {
            (true, false) => {
                let n = editor_leaf(tree);
                insert_into(tree, n, Tab::Welcome, true);
            }
            (false, true) => remove(tree, Tab::Welcome),
            _ => {}
        }
        if let Some(t) = self.focus_tab.take()
            && let Some((n, ti)) = tree.find_tab(&t)
        {
            if let Some(leaf) = tree[n].get_leaf_mut() {
                leaf.set_active_tab(ti).log_debug("select the dock tab");
            }
            tree.set_focused_node(n);
        }
        match (self.show_find, tree.find_tab(&Tab::Find).is_some()) {
            (true, false) => place_tool_tab(tree, Tab::Find, true),
            (false, true) => remove(tree, Tab::Find),
            _ => {}
        }
        match (self.history.show, tree.find_tab(&Tab::History).is_some()) {
            (true, false) => {
                tree.split_right(NodeIndex::root(), 0.74, vec![Tab::History]);
            }
            (false, true) => remove(tree, Tab::History),
            _ => {}
        }
        match (self.show_record, tree.find_tab(&Tab::Record).is_some()) {
            (true, false) => {
                // Right of the results.
                let n = tool_leaf(tree).unwrap_or_else(|| editor_leaf(tree));
                tree.split_right(n, 0.68, vec![Tab::Record]);
            }
            (false, true) => remove(tree, Tab::Record),
            _ => {}
        }
        match (
            self.show_assistant,
            tree.find_tab(&Tab::Assistant).is_some(),
        ) {
            (true, false) => {
                // In the editor area, right of the consoles.
                let n = editor_leaf(tree);
                tree.split_right(n, 0.62, vec![Tab::Assistant]);
            }
            (false, true) => remove(tree, Tab::Assistant),
            _ => {}
        }

        // Notebook mode needs a taller console pane; give it back when off.
        if self.results_in_editor != self.notebook_applied {
            self.notebook_applied = self.results_in_editor;
            if let Some((n, _)) = find(tree, |t| matches!(t, Tab::Console(_)))
                && n.is_left()
                && let Some(parent) = n.parent()
                && let egui_dock::Node::Vertical(split) = &mut tree[parent]
            {
                split.fraction = if self.results_in_editor {
                    0.7
                } else {
                    EDITOR_FRACTION
                };
            }
        }

        // Inline results live in the console tab: the editor area gets most
        // of the height; back to the default split for the bottom pane.
        if self.results_placement != self.placement_applied {
            self.placement_applied = self.results_placement;
            if let Some((n, _)) = find(tree, |t| matches!(t, Tab::Console(_)))
                && n.is_left()
                && let Some(parent) = n.parent()
                && let egui_dock::Node::Vertical(split) = &mut tree[parent]
            {
                split.fraction = match self.results_placement {
                    ResultsPlacement::Inline => 0.74,
                    ResultsPlacement::Bottom => EDITOR_FRACTION,
                };
            }
        }

        // Diagrams open next to the consoles, which get more room for them.
        for v in &self.erd.views {
            if tree.find_tab(&Tab::Erd(v.uid)).is_none() {
                let n = editor_leaf(tree);
                // The `sqlite` demo shows the result rows and the diagram side by side.
                let beside = self.demo.as_deref() == Some("sqlite");
                if beside {
                    tree.split_right(n, 0.34, vec![Tab::Erd(v.uid)]);
                } else if let Some(leaf) = tree[n].get_leaf_mut() {
                    leaf.append_tab(Tab::Erd(v.uid));
                }
                let want = match self.demo.as_deref() {
                    Some("sqlite") => 0.6,
                    Some(_) => 0.8,
                    None => 0.62,
                };
                if n.is_left()
                    && let Some(parent) = n.parent()
                    && let egui_dock::Node::Vertical(split) = &mut tree[parent]
                    && split.fraction < want
                {
                    split.fraction = want;
                }
            }
        }

        // Comparisons open in the editor area.
        for v in &self.compares {
            if tree.find_tab(&Tab::Compare(v.uid)).is_none() {
                let n = editor_leaf(tree);
                insert_into(tree, n, Tab::Compare(v.uid), true);
                if n.is_left()
                    && let Some(parent) = n.parent()
                    && let egui_dock::Node::Vertical(split) = &mut tree[parent]
                    && split.fraction < 0.8
                {
                    split.fraction = 0.8;
                }
            }
        }

        // One-shot requests from the rest of the app.
        if let Some(c) = self.tool_collapse.take()
            && let Some(n) = tool_leaf(tree)
        {
            let collapsed = c.unwrap_or(!tree[n].is_collapsed());
            set_leaf_collapsed(tree, n, collapsed);
        }
        if let Some(t) = self.focus_tool.take()
            && let Some(at) = tree.find_tab(&t)
        {
            tree.set_active_tab(at.0, at.1)
                .log_debug("select the dock tab");
            set_leaf_collapsed(tree, at.0, false);
        }
        // W2a terminal demos: give the tool window most of the height.
        if let Some(top) = self.tool_top_fraction.take()
            && let Some(n) = tool_leaf(tree)
            && let Some(parent) = n.parent()
            && let egui_dock::Node::Vertical(split) = &mut tree[parent]
        {
            split.fraction = top;
        }
        if std::mem::take(&mut self.focus_assistant)
            && let Some(at) = tree.find_tab(&Tab::Assistant)
        {
            tree.set_active_tab(at.0, at.1)
                .log_debug("select the dock tab");
        }
        if let Some(uid) = self.focus_compare.take()
            && let Some(at) = tree.find_tab(&Tab::Compare(uid))
        {
            tree.set_active_tab(at.0, at.1)
                .log_debug("select the dock tab");
        }
        if let Some(uid) = self.erd.focus.take()
            && let Some(at) = tree.find_tab(&Tab::Erd(uid))
        {
            tree.set_active_tab(at.0, at.1)
                .log_debug("select the dock tab");
        }

        if let Some(uid) = self.focus_console.take()
            && let Some(at) = tree.find_tab(&Tab::Console(uid))
        {
            tree.set_active_tab(at.0, at.1)
                .log_debug("select the dock tab");
        }

        // Bring a console's newly active result to the front once: a table
        // tab in the editor area, or the Results tab for console results.
        let active = self.active;
        let mut collapse_empty_results = false;
        for (ci, c) in self.consoles.iter_mut().enumerate() {
            let cur = c
                .tabs
                .get(c.active_tab)
                .map(|t| (t.uid, t.in_editor_area()));
            // X1: a table opened as an editor tab while this console's
            // Results is empty folds the tool window away (it comes back
            // with the next result).
            if let Some((uid, true)) = cur
                && ci == active
                && Some(uid) != c.shown_uid
                && c.tabs.iter().all(|t| t.in_editor_area())
            {
                collapse_empty_results = true;
            }
            if let Some((uid, editor)) = cur {
                if !editor {
                    c.results_uid = Some(uid);
                }
                if Some(uid) != c.shown_uid {
                    let target = if editor {
                        Some(Tab::Table(uid))
                    } else if ci == active {
                        Some(Tab::Results)
                    } else {
                        None
                    };
                    if let Some(at) = target.and_then(|t| tree.find_tab(&t)) {
                        tree.set_active_tab(at.0, at.1)
                            .log_debug("select the dock tab");
                        if !editor {
                            set_leaf_collapsed(tree, at.0, false);
                        }
                    }
                    c.shown_uid = Some(uid);
                }
            }
        }
        if let Some(uid) = self.focus_table.take()
            && let Some(at) = tree.find_tab(&Tab::Table(uid))
        {
            tree.set_active_tab(at.0, at.1)
                .log_debug("select the dock tab");
        }
        if collapse_empty_results
            && let Some(n) = tool_leaf(tree)
            && let egui_dock::Node::Leaf(leaf) = &tree[n]
            && leaf.tabs.get(leaf.active.0) == Some(&Tab::Results)
        {
            set_leaf_collapsed(tree, n, true);
        }
        // X15 (B1): menu / keyboard tab ops, pinned tabs first.
        self.apply_tab_ops(tree);
        self.dock = Some(dock);
    }

    /// Persist layout and settings: only on change, at most once a second,
    /// never in demo runs.
    fn save_layout_if_changed(&mut self, ctx: &egui::Context) {
        if !self.persist {
            return;
        }
        let Some(dir) = self.ws_dir.clone() else {
            return;
        };
        // X13: the explorer's nodes of sources that still exist.
        // X18: a source folder's open state is kept under its name.
        let tree = self
            .tree
            .saved(|id| self.src_index(id).is_some() || self.folders.iter().any(|f| f == id));
        let Some(json) = self
            .dock
            .as_ref()
            .and_then(|d| layout_json(d, &tree, &self.tabs.saved(d.main_surface())))
        else {
            return;
        };
        let settings = Settings {
            base: dbreak_config::settings::Settings {
                theme: self.themes.selected.clone(),
                follow_os: self.themes.follow_os,
                theme_dark: self.themes.dark_id.clone(),
                theme_light: self.themes.light_id.clone(),
                side: self.side,
                grid: self.grid_prefs.persistent(),
                terminal: self.terminal_app.clone(),
                export_dir: self.export_dir.clone(),
                results_placement: self.results_placement,
                native_title_bar: self.native_title_bar,
                keyword_case: self.keyword_case,
                code_pane_w: self.code_pane_w,
                cursor_idle_min: self.cursor_idle_min,
                ssh: self.ssh_settings,
                connections: self.connections,
            },
            appearance: self.themes.appearance,
            font_files: self.themes.font_files.clone(),
            top_bar: self.top_bar,
            ai: self.ai.clone(),
            mcp: self.mcp.settings.clone(),
        };
        let ws_changed = self.workspace_file().to_toml() != self.ws_saved;
        if json == self.layout_saved && settings == self.settings_saved && !ws_changed {
            return;
        }
        let now = ctx.input(|i| i.time);
        let wait = 1.0 - (now - self.layout_checked_at);
        if wait > 0.0 && !self.layout_saved.is_empty() {
            // egui sleeps when idle: ask for one more frame after the
            // throttle so the change still reaches the disk.
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
            return;
        }
        self.layout_checked_at = now;
        if json != self.layout_saved {
            write_config(&dir, "layout.json", &json);
            self.layout_saved = json;
        }
        if settings != self.settings_saved {
            dbreak_config::settings::save(&dir, &settings);
            self.settings_saved = settings;
        }
        if ws_changed {
            self.save_workspace_if_changed();
        }
    }

    /// Close result tab `ti` of console `ci`, fixing the request → tab map.
    pub(super) fn close_result(&mut self, ci: usize, ti: usize) {
        // X9: closing the tab of an open result frees it on the server.
        if self.consoles[ci]
            .tabs
            .get(ti)
            .is_some_and(|t| t.cursor_open)
        {
            self.close_open_result(ci);
        }
        let c = &mut self.consoles[ci];
        if ti >= c.tabs.len() {
            return;
        }
        let t = c.tabs.remove(ti);
        let c = &mut self.consoles[ci];
        for map in [&mut c.pending, &mut c.counts] {
            map.retain(|_, t| *t != ti);
            for t in map.values_mut() {
                if *t > ti {
                    *t -= 1;
                }
            }
        }
        if c.active_tab > ti || c.active_tab >= c.tabs.len() {
            c.active_tab = c.active_tab.saturating_sub(1);
        }
        // Do not yank focus to another result just because one closed.
        c.shown_uid = c.tabs.get(c.active_tab).map(|t| t.uid);
        self.forget_result_state(&t);
    }

    /// What a closed result leaves behind outside its tab: its in-memory
    /// column prefs (`result:<uid>`; table prefs stay) and the egui state of
    /// its inputs (filter row, WHERE, cell viewer: cursor + undo history),
    /// Record view and combo lists (page size, chart axes).
    pub(super) fn forget_result_state(&mut self, t: &ResultTab) {
        let key = t.prefs_key();
        if key.starts_with("result:") {
            self.grid_prefs.tables.remove(&key);
        }
        let cols = t.page.as_ref().map_or(0, |p| p.columns.len());
        let uid = t.uid;
        editor::forget_text_edit(&self.ctx, table::where_input_id(uid));
        for id in table::viewer_text_ids(uid) {
            editor::forget_text_edit(&self.ctx, id);
        }
        for c in 0..cols {
            editor::forget_text_edit(&self.ctx, grid::filter_cell_id(uid, c));
        }
        t.egui.drop_state(&self.ctx);
    }

    // ------------------------------------------------------------ frame

    pub(super) fn shell(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = pal(ui);

        egui::Panel::top("top")
            .exact_size(TOP_BAR_H)
            .frame(
                Frame::new()
                    .fill(p.surface)
                    .inner_margin(Margin::symmetric(S3 as i8, 0)),
            )
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status")
            .exact_size(STATUS_BAR_H)
            .frame(
                Frame::new()
                    .fill(p.surface)
                    .inner_margin(Margin::symmetric(S2 as i8, 0)),
            )
            .show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("activity")
            .exact_size(ACTIVITY_BAR_W)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(p.bg)
                    .inner_margin(Margin::symmetric(0, S2 as i8)),
            )
            .show(ui, |ui| self.activity_bar(ui));
        if self.side == Some(SideView::Explorer) && self.tree.rail {
            // X15 (B2): the explorer folded to a rail of its buttons.
            egui::Panel::left("side_rail")
                .exact_size(EXPLORER_RAIL_W)
                .resizable(false)
                .frame(
                    Frame::new()
                        .fill(p.surface)
                        .inner_margin(Margin::symmetric(0, S1 as i8)),
                )
                .show(ui, |ui| self.explorer_rail(ui));
        } else if let Some(view) = self.side {
            // The side panel's width follows the explorer's widest row
            // (`ExplorerTree::fit_w`) until the user drags its edge; that
            // width is kept (`explorer.width` in layout.json) until a
            // double-click on the edge goes back to following the tree.
            let panel_id = ui.scope_id().with("side");
            let width = self
                .tree
                .user_w
                .unwrap_or(self.tree.fit_w)
                .max(sources::EXPLORER_MIN_W);
            let at = ui.available_rect_before_wrap();
            ui.ctx().data_mut(|d| {
                d.insert_persisted(
                    panel_id,
                    egui::PanelState {
                        outer_rect: egui::Rect::from_min_size(at.min, vec2(width, at.height())),
                    },
                )
            });
            let shown = egui::Panel::left("side")
                .resizable(true)
                .default_size(width)
                .min_size(sources::EXPLORER_MIN_W)
                .frame(
                    Frame::new()
                        .fill(p.surface)
                        .inner_margin(Margin::symmetric(S2 as i8, S1 as i8)),
                )
                .show(ui, |ui| match view {
                    SideView::Explorer => self.schema_tree(ui),
                    SideView::Queries => self.queries_panel(ui),
                    // X2: a tab now; old layouts are mapped to Explorer at start.
                    SideView::Settings => self.schema_tree(ui),
                })
                .response
                .rect;
            (self.tree.panel_w, self.tree.panel_right) = (shown.width(), shown.right());
            let shown = shown.width();
            // egui's resize handle of this panel (`Panel`'s own id rule).
            if let Some(edge) = ui.ctx().read_response(panel_id.with("__resize")) {
                if edge.double_clicked() {
                    self.tree.user_w = None;
                } else if edge.dragged() || edge.drag_stopped() {
                    self.tree.user_w = Some(shown);
                }
            }
        }

        // The palette goes before the dock so it gets arrows / Enter first.
        self.command_palette(&ctx);

        self.sync_dock();
        let mut dock = self.dock.take().unwrap_or_else(|| default_dock(1));
        let style = dock_style(ui.style(), p);
        let before = self.tab_toggles();
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg))
            .show(ui, |ui| {
                let mut viewer = Viewer { app: self };
                DockArea::new(&mut dock)
                    .id(egui::Id::unique("dbreak_dock"))
                    .style(style)
                    .show_leaf_collapse_buttons(true)
                    .show_leaf_close_all_buttons(false)
                    .show_inside(ui, &mut viewer);
            });
        // Tabs closed with their x update the toggles. A toggle a tab's own
        // button changed during this frame (Assistant → Settings → AI) is
        // kept: its tab is placed by the next `sync_dock`.
        let tree = dock.main_surface();
        let has = TOGGLE_TABS.map(|t| tree.find_tab(&t).is_some());
        let after = settle_toggles(before, self.tab_toggles(), has);
        [
            self.history.show,
            self.show_log,
            self.show_find,
            self.show_settings,
            self.show_welcome,
            self.show_record,
            self.show_assistant,
        ] = after;
        self.dock = Some(dock);

        self.toasts.show(&ctx);
        self.save_layout_if_changed(&ctx);
    }

    /// The tab toggles `sync_dock` places, in `TOGGLE_TABS` order.
    fn tab_toggles(&self) -> [bool; 7] {
        [
            self.history.show,
            self.show_log,
            self.show_find,
            self.show_settings,
            self.show_welcome,
            self.show_record,
            self.show_assistant,
        ]
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            self.titlebar_begin(ui);
            if let Some(tex) = &self.logo {
                let r = ui
                    .add(
                        egui::Image::from_texture(tex)
                            .fit_to_exact_size(vec2(20.0, 20.0))
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text("About DBreak");
                if r.clicked() {
                    self.dialogs.about_open = true;
                }
            }
            ui.label(RichText::new("DBreak").family(semibold()).size(14.5));
            ui.add_space(S2);
            // X15 (C2): this window's workspace; click → switch, new, rename.
            self.workspace_chip(ui);
            ui.add_space(S1);

            let slim = self.top_bar == appearance::TopBar::Slim;
            if slim {
                // X2 slim bar: the search box sits in the middle of the
                // window (its width is measured when drawn, kept a frame).
                let wid = egui::Id::unique("top_palette_box_w");
                let bw: f32 = ui.ctx().data(|d| d.get_temp(wid)).unwrap_or(300.0);
                let mid = ui.max_rect().center().x;
                let gap = (mid - bw / 2.0 - ui.cursor().left()).max(S2);
                ui.add_space(gap);
                let r = self.palette_box(ui);
                ui.ctx().data_mut(|d| d.insert_temp(wid, r.rect.width()));
            } else {
                self.source_chip(ui);
                w::vsep(ui);
                self.run_controls(ui, RunBar::FULL);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.window_buttons(ui);
                // X6b: the tooltip names the theme the toggle goes to.
                let (glyph, other) = if self.themes.is_dark() {
                    (icon::SUN, &self.themes.light_id)
                } else {
                    (icon::MOON, &self.themes.dark_id)
                };
                let tip = format!("switch to {}", self.theme_name(other));
                if w::icon_button(ui, glyph, &tip).clicked() {
                    self.toggle_theme(ui.ctx());
                }
                // X11: the Assistant toggle sits beside the theme switch
                // (it left the activity bar); docked right of the consoles.
                if w::icon_toggle(
                    ui,
                    &mut self.show_assistant,
                    icon::SPARKLE,
                    &km::hint(ui.ctx(), "Assistant", km::Cmd::Assistant),
                )
                .clicked()
                {
                    self.focus_assistant = self.show_assistant;
                }
                w::icon_toggle(
                    ui,
                    &mut self.show_log,
                    icon::TERMINAL_WINDOW,
                    &km::hint(ui.ctx(), "Output", km::Cmd::ToggleOutput),
                );
                w::icon_toggle(
                    ui,
                    &mut self.history.show,
                    icon::CLOCK_COUNTER_CLOCKWISE,
                    &km::hint(ui.ctx(), "History", km::Cmd::ToggleHistory),
                );
                if !slim {
                    ui.add_space(S1);
                    self.palette_box(ui);
                }
            });
        });
    }

    /// A search-box look-alike that opens the command palette.
    fn palette_box(&mut self, ui: &mut egui::Ui) -> egui::Response {
        let p = pal(ui);
        let r = Frame::new()
            .fill(p.bg)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(tokens::RADIUS))
            .inner_margin(Margin::symmetric(S2 as i8, 2))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::MAGNIFYING_GLASS).color(p.text_faint));
                    ui.label(RichText::new("Search commands, tables").color(p.text_faint));
                    ui.add_space(S3);
                    w::key_hint(ui, &km::label(ui.ctx(), km::Cmd::Palette));
                });
            })
            .response
            .interact(Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if r.clicked() {
            self.palette.open_with("");
        }
        r
    }

    /// The top bar's data source chip (classic layout): switch the active
    /// console's source, connect, add / edit sources.
    fn source_chip(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let si = self.console_source(self.active);
        let (dot, label, sub) = match si {
            Some(i) => {
                let st = &self.sources[i];
                let state = if st.connected.is_some() {
                    p.success
                } else if st.connecting {
                    p.yolk
                } else {
                    p.text_faint
                };
                (state, st.ds.name.clone(), st.ds.label())
            }
            None => (p.text_faint, "No data source".to_owned(), String::new()),
        };
        let chip = Frame::new()
            .fill(p.surface2)
            .stroke(Stroke::new(
                1.0,
                si.filter(|&i| self.sources[i].ds.guarded())
                    .map(|_| p.danger)
                    .unwrap_or(p.border),
            ))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(S2 as i8 + 2, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = S1;
                    w::dot(ui, dot);
                    let col = si
                        .map(|i| sources::src_color(&self.sources[i].ds))
                        .unwrap_or(p.text_dim);
                    let glyph = si
                        .map(|i| sources::engine_icon(self.sources[i].ds.kind))
                        .unwrap_or(icon::DATABASE);
                    ui.label(RichText::new(glyph).color(col));
                    ui.label(RichText::new(label).size(12.5));
                    ui.label(
                        RichText::new(icon::CARET_DOWN)
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                });
            })
            .response
            .interact(Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if sub.is_empty() {
                "pick or add a data source".to_owned()
            } else {
                format!("{sub}\nclick: switch this console's data source")
            });
        let mut pick: Option<String> = None;
        let mut act: Option<Action> = None;
        egui::Popup::menu(&chip).show(|ui| {
            ui.set_min_width(220.0);
            let current = self.consoles[self.active].source.clone();
            for st in &self.sources {
                let mut job = sources::source_job(&st.ds, p.text, 13.0);
                if st.ds.group != Group::None {
                    job.append(
                        &format!("  {}", st.ds.group.label()),
                        0.0,
                        egui::text::TextFormat {
                            font_id: egui::FontId::proportional(11.0),
                            color: p.text_faint,
                            ..Default::default()
                        },
                    );
                }
                if ui
                    .selectable_label(st.ds.id == current, job)
                    .on_hover_text(st.ds.label())
                    .clicked()
                {
                    pick = Some(st.ds.id.clone());
                }
            }
            if !self.sources.is_empty() {
                ui.separator();
            }
            if let Some(i) = si {
                let st = &self.sources[i];
                if st.connected.is_some() {
                    if ui
                        .button(format!("{}  Reload schema", icon::ARROWS_CLOCKWISE))
                        .clicked()
                    {
                        act = Some(Action::ReloadSchema);
                    }
                    if ui.button(format!("{}  Disconnect", icon::PLUGS)).clicked() {
                        act = Some(Action::Disconnect);
                    }
                } else if ui
                    .button(format!("{}  Connect", icon::PLUGS_CONNECTED))
                    .clicked()
                {
                    act = Some(Action::Connect);
                }
                if ui
                    .button(format!("{}  Edit {}…", icon::PENCIL_SIMPLE, st.ds.name))
                    .clicked()
                {
                    act = Some(Action::EditSource);
                }
            }
            if ui
                .button(format!("{}  New data source…", icon::PLUS))
                .clicked()
            {
                act = Some(Action::NewSource);
            }
        });
        if let Some(id) = pick {
            self.ask_bind(self.active, &id);
        }
        if let Some(a) = act {
            let ctx = ui.ctx().clone();
            self.run_action(&ctx, a);
        }
    }

    /// Run · Explain · Explain analyze · Auto / Manual · Commit / Rollback:
    /// in the top bar (classic) or the console toolbar (slim, X2). X11:
    /// `bar` says what a narrow console toolbar leaves out (see
    /// [`RunBar`]); the top bar always draws [`RunBar::FULL`].
    pub(super) fn run_controls(&mut self, ui: &mut egui::Ui, bar: RunBar) {
        let p = pal(ui);
        let can = self.console_source(self.active).is_some();
        if w::primary_button(ui, can, icon::PLAY, "Run")
            .on_hover_text(km::hint(
                ui.ctx(),
                "run the statement at the caret, or the selection",
                km::Cmd::Run,
            ))
            .clicked()
        {
            self.execute_at_caret();
        }
        // X9: stop the running statement, transaction-aware (the tooltip
        // says what the engine does to an open transaction).
        let busy = self.console_busy();
        let in_tx = self.consoles[self.active].in_tx;
        let note = commands::cancel_note(self.dialect().engine(), in_tx);
        if w::icon_button_enabled(
            ui,
            busy,
            icon::STOP_CIRCLE,
            &format!("Cancel the running statement: {note}"),
        )
        .clicked()
        {
            self.cancel_running();
        }
        if bar.explain_in_row || bar.analyze_in_row {
            w::toolbar_group(ui, |ui| {
                let tip = km::hint(
                    ui.ctx(),
                    "EXPLAIN (FORMAT JSON) the statement at the caret",
                    km::Cmd::Explain,
                );
                let explain = if !bar.explain_in_row {
                    None
                } else if bar.labels {
                    Some(w::icon_label_button(
                        ui,
                        can,
                        icon::TREE_STRUCTURE,
                        "Explain",
                        &tip,
                    ))
                } else {
                    Some(w::icon_button_enabled(
                        ui,
                        can,
                        icon::TREE_STRUCTURE,
                        &format!("Explain: {tip}"),
                    ))
                };
                if explain.is_some_and(|r| r.clicked()) {
                    self.explain_at_caret(false);
                }
                if bar.analyze_in_row
                    && w::icon_button_enabled(ui, can, icon::LIGHTNING, ANALYZE_TIP).clicked()
                {
                    self.explain_at_caret(true);
                }
            });
        }
        w::vsep(ui);

        // Transaction mode as a segmented control (X11: one button that
        // flips it when the toolbar is narrow).
        if bar.labels {
            w::toolbar_group(ui, |ui| {
                for (mode, label, tip) in [
                    (TxMode::Auto, "Auto", "auto-commit every statement"),
                    (
                        TxMode::Manual,
                        "Manual",
                        "submits stay open until Commit / Rollback",
                    ),
                ] {
                    let on = self.tx_mode == mode;
                    let text =
                        RichText::new(label)
                            .size(12.0)
                            .color(if on { p.text } else { p.text_dim });
                    if ui
                        .add(
                            egui::Button::new(text)
                                .fill(if on { p.bg } else { Color32::TRANSPARENT })
                                .frame_when_inactive(on)
                                .min_size(vec2(0.0, 22.0)),
                        )
                        .on_hover_text(tip)
                        .clicked()
                    {
                        self.tx_mode = mode;
                    }
                }
            });
        } else {
            let (label, next, tip) = match self.tx_mode {
                TxMode::Auto => (
                    "Auto",
                    TxMode::Manual,
                    "Auto: auto-commit every statement (click: Manual)",
                ),
                TxMode::Manual => (
                    "Manual",
                    TxMode::Auto,
                    "Manual: submits stay open until Commit / Rollback (click: Auto)",
                ),
            };
            if ui
                .add(
                    egui::Button::new(RichText::new(label).size(12.0).color(p.text))
                        .min_size(vec2(0.0, 22.0)),
                )
                .on_hover_text(tip)
                .clicked()
            {
                self.tx_mode = next;
            }
        }
        if self.consoles[self.active].in_tx {
            w::chip(
                ui,
                Some(icon::CIRCLE_HALF),
                if bar.labels { "tx open" } else { "" },
                p.yolk_text,
                p.cell_modified,
            )
            .on_hover_text("a transaction is open on this console's session");
            let commit = if bar.labels {
                w::icon_label_button(
                    ui,
                    true,
                    icon::CHECK,
                    "Commit",
                    "commit the open transaction",
                )
            } else {
                w::icon_button(ui, icon::CHECK, "Commit the open transaction")
            };
            if commit.clicked() {
                self.request_commit();
            }
            let rollback = if bar.labels {
                w::icon_label_button(
                    ui,
                    true,
                    icon::ARROW_COUNTER_CLOCKWISE,
                    "Rollback",
                    "roll back the open transaction",
                )
            } else {
                w::icon_button(
                    ui,
                    icon::ARROW_COUNTER_CLOCKWISE,
                    "Rollback the open transaction",
                )
            };
            if rollback.clicked() {
                self.rollback_console();
            }
        }
    }

    /// Roll back the active console's open transaction; the shown page is
    /// read again (rolled-back data must not stay on screen).
    pub(super) fn rollback_console(&mut self) {
        self.consoles[self.active].db.send(Request::Rollback);
        let active = self.consoles[self.active].active_tab;
        if let Some(t) = self.consoles[self.active].tabs.get_mut(active) {
            t.clear_on_load = true;
            let offset = t.page.as_ref().map(|p| p.offset).unwrap_or(0);
            self.reload_page(active, offset);
        }
    }

    fn activity_bar(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let item = |ui: &mut egui::Ui,
                    side: &mut Option<SideView>,
                    v: SideView,
                    glyph: &str,
                    tip: &str| {
            let on = *side == Some(v);
            let (rect, r) = ui.allocate_exact_size(vec2(ACTIVITY_BAR_W, 40.0), Sense::click());
            let r = r.on_hover_text(tip);
            if r.hovered() {
                ui.painter()
                    .rect_filled(rect.shrink2(vec2(6.0, 2.0)), 6.0, p.surface2);
            }
            if on {
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(rect.left_top() + vec2(0.0, 8.0), vec2(2.0, 24.0)),
                    1.0,
                    p.accent,
                );
            }
            w::activity_icon(
                ui,
                rect,
                glyph,
                if on || r.hovered() {
                    p.text
                } else {
                    p.text_faint
                },
            );
            if r.clicked() {
                *side = if on { None } else { Some(v) };
            }
        };
        ui.spacing_mut().item_spacing.y = 2.0;
        item(
            ui,
            &mut self.side,
            SideView::Explorer,
            icon::DATABASE,
            &km::hint(ui.ctx(), "Explorer", km::Cmd::ToggleSide),
        );
        item(
            ui,
            &mut self.side,
            SideView::Queries,
            icon::FILE_CODE,
            "Queries: saved consoles and snippets",
        );
        // Not a side view: opens the diagram of the current data source.
        let (rect, r) = ui.allocate_exact_size(vec2(ACTIVITY_BAR_W, 40.0), Sense::click());
        let r = r.on_hover_text("ERD of the current data source");
        if r.hovered() {
            ui.painter()
                .rect_filled(rect.shrink2(vec2(6.0, 2.0)), 6.0, p.surface2);
        }
        w::activity_icon(
            ui,
            rect,
            icon::GRAPH,
            if r.hovered() { p.text } else { p.text_faint },
        );
        if r.clicked() {
            let ctx = ui.ctx().clone();
            self.run_action(&ctx, Action::ShowErd);
        }
        self.terminal_button(ui);
        // X11: the Assistant toggle moved to the top bar, beside the theme
        // switch (⌘⇧I and the palette still open it).
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
            let (rect, r) = ui.allocate_exact_size(vec2(ACTIVITY_BAR_W, 40.0), Sense::click());
            let r = r.on_hover_text(km::hint(ui.ctx(), "Settings", km::Cmd::Settings));
            if r.hovered() {
                ui.painter()
                    .rect_filled(rect.shrink2(vec2(6.0, 2.0)), 6.0, p.surface2);
            }
            let on = self.show_settings;
            if on {
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(rect.left_top() + vec2(0.0, 8.0), vec2(2.0, 24.0)),
                    1.0,
                    p.accent,
                );
            }
            w::activity_icon(
                ui,
                rect,
                icon::GEAR,
                if on || r.hovered() {
                    p.text
                } else {
                    p.text_faint
                },
            );
            if r.clicked() {
                self.open_settings(None);
            }
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let mut open_term = false;
        let mut review = false;
        let mut copied: Option<String> = None;
        // X15: every session holding a connection (button + popup).
        let conn_rows = self.session_rows();
        let mut conn_btn: Option<egui::Response> = None;
        let small = |t: String, c: Color32| RichText::new(t).size(FS_SMALL + 0.5).color(c);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = S2;
            match self.console_source(self.active) {
                Some(si) => {
                    let st = &self.sources[si];
                    ui.label(small("●".into(), sources::src_color(&st.ds)));
                    let (c, t) = match &st.connected {
                        Some(l) => (p.text_dim, l.clone()),
                        None if st.connecting => (p.yolk_text, "connecting…".into()),
                        None => (p.text_faint, "offline".into()),
                    };
                    // X11: a narrow window keeps the connection in the
                    // name's tooltip.
                    let wide = ui.available_width() >= 1000.0;
                    let name = ui.label(small(st.ds.name.clone(), p.text));
                    if wide {
                        ui.label(small(t, c));
                    } else {
                        name.on_hover_text(t);
                    }
                    // X15 (A1, A2): the console's own session: closed
                    // while idle, or just reconnected by itself.
                    let link = self.consoles[self.active].db.info();
                    if st.connected.is_some() && link.link == db::Link::Idle {
                        w::hollow_dot(ui, p.success);
                        ui.label(small("idle".into(), p.text_faint)).on_hover_text(
                            "the connection was closed after sitting unused; \
                             the next statement opens it again",
                        );
                    } else if link
                        .reconnected_at
                        .is_some_and(|t| t.elapsed() < RECONNECT_NOTE)
                    {
                        w::dot(ui, p.yolk);
                        ui.label(small("reconnected".into(), p.yolk_text))
                            .on_hover_text("the connection was lost and opened again (see Output)");
                        ui.ctx().request_repaint_after(RECONNECT_NOTE);
                    }
                    // X9 (3): which SSH client carries the session.
                    if let Some(ssh) = st.ds.ssh.as_ref().filter(|_| st.ds.kind.networked()) {
                        ui.label(small(
                            format!("via ssh ({})", ssh.mode.label()),
                            p.text_faint,
                        ))
                        .on_hover_text(match ssh.mode {
                            wsp::SshMode::System => {
                                "tunnel through the system ssh program (~/.ssh/config, agent)"
                            }
                            wsp::SshMode::Builtin => "tunnel through DBreak's built-in SSH client",
                        });
                    }
                    if ui
                        .add(
                            egui::Button::new(small(icon::TERMINAL.into(), p.text_dim))
                                .frame_when_inactive(false),
                        )
                        .on_hover_text(
                            "Open terminal here: a shell with this data source's environment",
                        )
                        .clicked()
                    {
                        open_term = true;
                    }
                    // X9: the source's access mode, always shown.
                    let mode = st.ds.access();
                    let open = st.effective_access() != mode;
                    let (text, col) = match mode {
                        _ if open => (
                            format!("{}  writes open", icon::LOCK_SIMPLE_OPEN),
                            p.yolk_text,
                        ),
                        wsp::AccessMode::ReadOnly => {
                            (format!("{}  READ-ONLY", icon::LOCK_SIMPLE), p.danger)
                        }
                        wsp::AccessMode::ReadWrite => (
                            format!("{}  READ-WRITE", icon::LOCK_SIMPLE_OPEN),
                            p.yolk_text,
                        ),
                        wsp::AccessMode::Full => ("FULL ACCESS".to_owned(), p.text_faint),
                    };
                    ui.label(small(text, col)).on_hover_text(format!(
                        "access mode {}: {}",
                        mode.label(),
                        mode.help()
                    ));
                }
                None => {
                    w::dot(ui, p.text_faint);
                    ui.label(small("no data source".into(), p.text_faint));
                }
            }
            w::vsep(ui);
            let c = &self.consoles[self.active];
            let tx = match self.tx_mode {
                TxMode::Auto => "Auto-commit",
                TxMode::Manual => "Manual tx",
            };
            ui.label(small(
                format!("{}  {tx}", icon::ARROWS_LEFT_RIGHT),
                p.text_dim,
            ));
            if c.in_tx {
                ui.label(small("· transaction open".into(), p.yolk_text));
            }
            // X9: exports in flight, from any console, with Cancel.
            for t in self.consoles.iter().flat_map(|c| &c.tabs) {
                if let Some(job) = &t.export {
                    w::vsep(ui);
                    ui.spinner();
                    ui.label(small(
                        format!("{}  export {}: {}", icon::EXPORT, job.label, job.progress()),
                        p.accent_text,
                    ))
                    .on_hover_text(format!(
                        "{}\nwritten to a .partial file, renamed when complete",
                        t.title
                    ));
                    if ui
                        .add(
                            egui::Button::new(small(icon::STOP.into(), p.text_dim))
                                .frame_when_inactive(false),
                        )
                        .on_hover_text("Cancel the export (nothing is saved)")
                        .clicked()
                    {
                        job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            }
            // X9 (4): AI proposals waiting for review.
            let waiting = self.proposals_ui.pending.len();
            if waiting > 0 {
                w::vsep(ui);
                if ui
                    .add(
                        egui::Button::new(small(
                            format!(
                                "{}  {waiting} proposed change{}",
                                icon::LIGHTBULB,
                                if waiting == 1 { "" } else { "s" }
                            ),
                            p.yolk_text,
                        ))
                        .frame_when_inactive(false),
                    )
                    .on_hover_text(
                        "AI proposals (MCP propose_change): nothing runs until you apply",
                    )
                    .clicked()
                {
                    review = true;
                }
            }
            if let Some(t) = c.tabs.get(c.active_tab) {
                w::vsep(ui);
                let what = if t.running {
                    "running…".to_owned()
                } else if t.error.is_some() {
                    "error".to_owned()
                } else if let Some(n) = t.affected {
                    format!("{n} rows affected · {} ms", t.elapsed_ms)
                } else if t.plan.is_some() {
                    format!("plan · {} ms", t.elapsed_ms)
                } else if t.ddl.is_some() {
                    "DDL".to_owned()
                } else if let Some(pg) = &t.page {
                    format!("{} rows · {} ms", with_commas(pg.rows.len()), t.elapsed_ms)
                } else {
                    String::new()
                };
                ui.label(small(format!("{}  {what}", icon::ROWS), p.text_dim));
                // X1: aggregates of a multi-cell selection; a click copies one.
                if let Some((_, st)) = &t.sel_stats {
                    w::vsep(ui);
                    for (label, value) in st.parts() {
                        let text = RichText::new(format!("{label} {value}"))
                            .size(FS_SMALL + 0.5)
                            .color(p.text_dim);
                        if ui
                            .add(egui::Button::new(text).frame_when_inactive(false))
                            .on_hover_text(format!("Copy {value}"))
                            .clicked()
                        {
                            ui.ctx().copy_text(value.clone());
                            copied = Some(format!("Copied {label} {value}"));
                        }
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // X11: the right-hand notes are drawn only while they fit
                // what the left part left over (most useful first), so they
                // never run into it on a narrow window.
                let fits = |ui: &egui::Ui, text: &RichText| {
                    let w = egui::WidgetText::from(text.clone())
                        .into_galley(
                            ui,
                            Some(egui::TextWrapMode::Extend),
                            f32::INFINITY,
                            TextStyle::Body,
                        )
                        .size()
                        .x;
                    ui.available_width() >= w + 2.0 * S2 + 12.0
                };
                ui.label(small(format!("{}  ⌘K", icon::COMMAND), p.text_faint));
                w::vsep(ui);
                conn_btn = Some(Self::connections_button(ui, &conn_rows));
                if let Some(h) = &self.mcp.http {
                    w::vsep(ui);
                    w::chip(
                        ui,
                        Some(icon::PLUGS_CONNECTED),
                        "MCP",
                        p.accent_text,
                        p.surface2,
                    )
                    .on_hover_text(format!(
                        "MCP server at {} (read-only) · {} calls",
                        h.url(),
                        self.mcp.calls
                    ));
                }
                let glyph = if self.themes.is_dark() {
                    icon::MOON
                } else {
                    icon::SUN
                };
                let theme = small(
                    format!("{glyph}  {}", self.themes.current.meta.name),
                    p.text_faint,
                );
                if !fits(ui, &theme) {
                    return;
                }
                w::vsep(ui);
                ui.label(theme);
                // The editor's caret and name make room for selection aggregates.
                let stats_shown = c
                    .tabs
                    .get(c.active_tab)
                    .is_some_and(|t| t.sel_stats.is_some());
                if !stats_shown {
                    let (line, col) = caret_line_col(c);
                    let at = small(format!("Ln {line}, Col {col}"), p.text_dim);
                    if !fits(ui, &at) {
                        return;
                    }
                    w::vsep(ui);
                    ui.label(at);
                    if !c.carets.is_empty() {
                        let carets = small(
                            format!("{} carets · Esc: one", c.carets.len() + 1),
                            p.accent_text,
                        );
                        if fits(ui, &carets) {
                            ui.label(carets);
                        }
                    }
                    let name = small(c.name.clone(), p.text_faint);
                    if !fits(ui, &name) {
                        return;
                    }
                    w::vsep(ui);
                    ui.label(name);
                }
                if self.ws_name != crate::workspace::DEFAULT_WORKSPACE {
                    let ws = small(
                        format!("{}  {}", icon::FOLDER_SIMPLE, self.ws_name),
                        p.text_faint,
                    );
                    if fits(ui, &ws) {
                        w::vsep(ui);
                        ui.label(ws);
                    }
                }
            });
        });
        if open_term {
            self.open_terminal();
        }
        if let Some(r) = conn_btn {
            self.connections_clicked(&r);
        }
        if review {
            self.open_proposals(None);
        }
        if let Some(text) = copied {
            self.notify(ToastKind::Info, text);
        }
    }

    // ---------------------------------------------------- command palette

    pub(super) fn palette_entries(&self) -> Vec<(PaletteItem, Action)> {
        let cmd = |icon: &'static str, label: &str, keys: &str, a: Action| {
            (
                PaletteItem {
                    icon,
                    label: label.to_owned(),
                    detail: "command",
                    keys: keys.to_owned(),
                },
                a,
            )
        };
        // Review S14: a keymap command's label and keys come from the
        // registry (`km::DEFS`), its action from `palette_action`.
        let keyed = |icon: &'static str, c: km::Cmd| {
            let a = palette_action(c).unwrap_or(Action::Editor(c));
            cmd(icon, km::palette_label(c), &km::label(&self.ctx, c), a)
        };
        let mut v = vec![
            keyed(icon::PLAY, km::Cmd::Run),
            keyed(icon::TREE_STRUCTURE, km::Cmd::Explain),
            cmd(
                icon::LIGHTNING,
                "Explain analyze",
                "",
                Action::Explain(true),
            ),
            keyed(icon::PLUS, km::Cmd::NewConsole),
            cmd(
                icon::ARROWS_LEFT_RIGHT,
                "Toggle transpose: columns as rows (focused result)",
                "",
                Action::Transpose,
            ),
            cmd(
                icon::IDENTIFICATION_CARD,
                "Toggle record view (focused result)",
                "",
                Action::RecordView,
            ),
            cmd(
                icon::SIDEBAR_SIMPLE,
                "Toggle Record panel",
                "",
                Action::ToggleRecord,
            ),
            keyed(icon::MAGNIFYING_GLASS, km::Cmd::FindInResult),
            cmd(icon::ROWS, "Toggle compact rows", "", Action::ToggleCompact),
            cmd(
                icon::PUSH_PIN,
                "Toggle freeze first column",
                "",
                Action::ToggleFreeze,
            ),
            keyed(icon::X, km::Cmd::CloseResult),
            keyed(icon::CLOCK_COUNTER_CLOCKWISE, km::Cmd::ToggleHistory),
            keyed(icon::TERMINAL_WINDOW, km::Cmd::ToggleOutput),
            keyed(icon::SIDEBAR_SIMPLE, km::Cmd::ToggleSide),
            cmd(
                icon::CIRCLE_HALF,
                "Toggle dark / light theme",
                "",
                Action::ToggleTheme,
            ),
            cmd(
                icon::NOTEBOOK,
                "Toggle results in editor (notebook previews)",
                "",
                Action::ToggleNotebook,
            ),
            cmd(
                icon::ROWS,
                match self.results_placement {
                    ResultsPlacement::Bottom => "Results placement: under the editor (inline)",
                    ResultsPlacement::Inline => "Results placement: bottom pane",
                },
                "",
                Action::TogglePlacement,
            ),
            cmd(
                icon::APP_WINDOW,
                if self.native_title_bar {
                    "Title bar: built-in (next start)"
                } else {
                    "Title bar: system (next start)"
                },
                "",
                Action::ToggleTitleBar,
            ),
            keyed(icon::CARET_UP_DOWN, km::Cmd::ToggleToolWindow),
            cmd(
                icon::WARNING,
                "Show problems (linter)",
                "",
                Action::ShowProblems,
            ),
            cmd(
                icon::ARROWS_CLOCKWISE,
                "Reload schema",
                "",
                Action::ReloadSchema,
            ),
            cmd(icon::GRAPH, "Show ERD", "", Action::ShowErd),
            keyed(icon::SPARKLE, km::Cmd::Assistant),
            cmd(
                icon::SPARKLE,
                "Explain the last error (assistant)",
                "",
                Action::Ask(Ask::ExplainError),
            ),
            cmd(
                icon::WRENCH,
                "Fix the last error (assistant)",
                "",
                Action::Ask(Ask::FixError),
            ),
            cmd(
                icon::CHAT_CIRCLE_TEXT,
                "Toggle assistant",
                "",
                Action::ToggleAssistant,
            ),
            cmd(
                icon::TERMINAL_WINDOW,
                "Open terminal here (this data source's environment)",
                "",
                Action::OpenTerminal,
            ),
            cmd(icon::TERMINAL, "New terminal", "", Action::NewTerminal),
            cmd(
                icon::ARROW_SQUARE_OUT,
                "Open in external terminal",
                "",
                Action::OpenExternalTerminal,
            ),
            cmd(
                icon::COPY,
                "Copy connection command (psql / mysql / sqlite3)",
                "",
                Action::CopyConnCommand,
            ),
            cmd(icon::INFO, "About DBreak", "", Action::About),
            cmd(
                icon::ARROW_CIRCLE_UP,
                "Check for updates…",
                "",
                Action::CheckUpdates,
            ),
            cmd(
                icon::STETHOSCOPE,
                "Copy diagnostics (for a bug report)",
                "",
                Action::CopyDiagnostics,
            ),
            cmd(icon::FOLDER_OPEN, "Open logs folder", "", Action::OpenLogs),
            cmd(
                icon::SHARE_NETWORK,
                "Show relationship graph",
                "",
                Action::ShowGraph,
            ),
            cmd(
                icon::ARROWS_LEFT_RIGHT,
                "Transaction mode: Auto",
                "",
                Action::Tx(TxMode::Auto),
            ),
            cmd(
                icon::ARROWS_LEFT_RIGHT,
                "Transaction mode: Manual",
                "",
                Action::Tx(TxMode::Manual),
            ),
        ];
        let si = self.console_source(self.active);
        if si.is_some_and(|i| self.sources[i].connected.is_some()) {
            v.push(cmd(icon::PLUGS, "Disconnect", "", Action::Disconnect));
        } else if si.is_some() {
            v.push(cmd(icon::PLUGS_CONNECTED, "Connect", "", Action::Connect));
        }
        v.push(cmd(icon::PLUS, "New data source…", "", Action::NewSource));
        if si.is_some() {
            v.push(cmd(
                icon::PENCIL_SIMPLE,
                "Edit data source…",
                "",
                Action::EditSource,
            ));
        }
        if let Some(i) = si.filter(|&i| self.sources[i].ds.access() != wsp::AccessMode::Full) {
            if self.sources[i].effective_access() == wsp::AccessMode::Full {
                v.push(cmd(
                    icon::LOCK_SIMPLE,
                    "Make read-only again",
                    "",
                    Action::CloseWrites,
                ));
            } else {
                v.push(cmd(
                    icon::LOCK_SIMPLE_OPEN,
                    "Allow writes for 10 minutes…",
                    "",
                    Action::AllowWrites,
                ));
            }
        }
        if !self.proposals_ui.pending.is_empty() {
            v.push(cmd(
                icon::LIGHTBULB,
                "Review proposed changes…",
                "",
                Action::ReviewProposals,
            ));
        }
        if !self.sources.is_empty() {
            v.push(cmd(
                icon::GIT_DIFF,
                "Compare schemas…",
                "",
                Action::CompareSchemas,
            ));
        }
        v.push(cmd(
            icon::FILE_CSV,
            "Open data file… (CSV, Parquet, JSON as tables)",
            "",
            Action::OpenDataFile,
        ));
        if si.is_some() {
            v.push(cmd(
                icon::UPLOAD_SIMPLE,
                "Import from CSV…",
                "",
                Action::ImportCsv,
            ));
        }
        for st in &self.sources {
            v.push((
                PaletteItem {
                    icon: sources::engine_icon(st.ds.kind),
                    label: format!("Use data source {}", st.ds.name),
                    detail: "source",
                    keys: String::new(),
                },
                Action::UseSource(st.ds.id.clone()),
            ));
        }
        v.push(keyed(icon::FOLDER_SIMPLE, km::Cmd::WorkspaceSwitch));
        v.push(cmd(
            icon::FOLDER_SIMPLE,
            "New workspace…",
            "",
            Action::NewWorkspace,
        ));
        for name in self.workspaces() {
            if name != self.ws_name {
                v.push((
                    PaletteItem {
                        icon: icon::FOLDER_SIMPLE,
                        label: format!("workspace: {name}"),
                        detail: "workspace",
                        keys: String::new(),
                    },
                    Action::Workspace(name),
                ));
            }
        }
        if self.consoles[self.active].tabs.iter().any(|t| t.running) {
            v.push(cmd(
                icon::STOP_CIRCLE,
                "Cancel running statement",
                "ask the server to stop it",
                Action::Cancel,
            ));
        }
        if self.consoles[self.active].in_tx {
            v.push(cmd(icon::CHECK, "Commit", "", Action::Commit));
            v.push(cmd(
                icon::ARROW_COUNTER_CLOCKWISE,
                "Rollback",
                "",
                Action::Rollback,
            ));
        }
        let schemas: BTreeSet<&str> = self.tables().iter().map(|t| t.schema.as_str()).collect();
        for s in schemas {
            v.push((
                PaletteItem {
                    icon: icon::GRAPH,
                    label: format!("Show ERD of schema {s}"),
                    detail: "erd",
                    keys: String::new(),
                },
                Action::ShowErdSchema(s.to_owned()),
            ));
        }
        for t in self.tables() {
            let name = format!("{}.{}", t.schema, t.name);
            let view = t.kind.contains("VIEW");
            v.push((
                PaletteItem {
                    icon: table_icon(&t.kind),
                    label: if view {
                        format!("Go to view {name}")
                    } else {
                        format!("Go to table {name}")
                    },
                    detail: if view { "view" } else { "table" },
                    keys: String::new(),
                },
                if view {
                    // W2c: a view opens its DDL.
                    Action::ShowDdl(t.schema.clone(), t.name.clone())
                } else {
                    Action::OpenTable(t.schema.clone(), t.name.clone())
                },
            ));
            v.push((
                PaletteItem {
                    icon: icon::CODE,
                    label: format!("Show DDL {name}"),
                    detail: "ddl",
                    keys: String::new(),
                },
                Action::ShowDdl(t.schema.clone(), t.name.clone()),
            ));
        }
        // W2c Go to anything: columns (`table.column`, schema first unless it
        // is the default one), functions / procedures, saved query files.
        for t in self.tables() {
            let prefix = if matches!(t.schema.as_str(), "public" | "main") {
                t.name.clone()
            } else {
                format!("{}.{}", t.schema, t.name)
            };
            for c in &t.columns {
                v.push((
                    PaletteItem {
                        icon: if c.is_pk { icon::KEY } else { icon::COLUMNS },
                        label: format!("{prefix}.{}", c.name),
                        detail: "column",
                        keys: String::new(),
                    },
                    Action::GotoColumn(t.schema.clone(), t.name.clone(), c.name.clone()),
                ));
            }
        }
        if let Some(i) = si {
            for r in self.sources[i]
                .routines
                .iter()
                .filter(|r| r.kind.is_routine())
            {
                let proc = r.kind == RoutineKind::Procedure;
                v.push((
                    PaletteItem {
                        icon: icon::FUNCTION,
                        label: format!("{}.{}({})", r.schema, r.name, r.args),
                        detail: if proc { "procedure" } else { "function" },
                        keys: String::new(),
                    },
                    Action::OpenRoutine(r.schema.clone(), r.name.clone()),
                ));
            }
        }
        for f in &self.query_files {
            v.push((
                PaletteItem {
                    icon: icon::FILE_SQL,
                    label: f.clone(),
                    detail: "query file",
                    keys: String::new(),
                },
                Action::OpenQuery(f.clone()),
            ));
        }
        v.push(keyed(icon::MAGNIFYING_GLASS, km::Cmd::FindInFiles));
        v.push(keyed(icon::KEYBOARD, km::Cmd::Keymap));
        // X2: every theme, plus a copy of the current one to edit by hand.
        for t in self.themes.all() {
            v.push((
                PaletteItem {
                    icon: if t.is_dark() { icon::MOON } else { icon::SUN },
                    label: format!("Theme: {}", t.meta.name),
                    detail: "theme",
                    keys: String::new(),
                },
                Action::SelectTheme(t.meta.id.clone()),
            ));
        }
        v.push(keyed(icon::GEAR, km::Cmd::Settings));
        v.push(cmd(
            icon::PALETTE,
            "Theme editor: edit a copy of the current theme",
            "",
            Action::EditTheme,
        ));
        v.push(cmd(
            icon::DOWNLOAD_SIMPLE,
            "Import theme… (VS Code .json / .tmTheme)",
            "",
            Action::ImportTheme,
        ));
        v.push(cmd(
            icon::PALETTE,
            "Theme: save a copy as a user theme (edit the TOML, it reloads live)",
            "",
            Action::SaveThemeCopy,
        ));
        v.push(keyed(icon::TERMINAL, km::Cmd::FocusTerminal));
        // X13: explorer commands.
        v.push(keyed(icon::CROSSHAIR_SIMPLE, km::Cmd::ExplorerLocate));
        v.push(keyed(
            icon::ARROWS_IN_LINE_VERTICAL,
            km::Cmd::ExplorerCollapseAll,
        ));
        v.push(keyed(icon::ARROWS_CLOCKWISE, km::Cmd::ExplorerRefresh));
        v.push(keyed(icon::CARET_DOUBLE_LEFT, km::Cmd::ExplorerToggle));
        // X15 (B3): consoles, tabs, terminal.
        v.push(keyed(icon::FLOPPY_DISK, km::Cmd::ConsoleSave));
        v.push(keyed(icon::FLOPPY_DISK, km::Cmd::ConsoleSaveAs));
        v.push(keyed(icon::PENCIL_SIMPLE, km::Cmd::TabRename));
        v.push(keyed(icon::PUSH_PIN, km::Cmd::TabPin));
        v.push(keyed(icon::X, km::Cmd::TabCloseOthers));
        v.push(keyed(icon::ARROW_RIGHT, km::Cmd::TabNext));
        v.push(keyed(icon::ARROW_LEFT, km::Cmd::TabPrev));
        v.push(keyed(icon::TERMINAL, km::Cmd::TerminalToggle));
        // W4a editor commands (keys from the keymap registry).
        for c in editor::EDITOR_KEYS {
            let d = crate::keymap::def(*c);
            v.push((
                PaletteItem {
                    icon: icon::PENCIL_SIMPLE_LINE,
                    label: format!("Edit: {}", d.label),
                    detail: "editor",
                    keys: crate::keymap::label(&self.ctx, *c),
                },
                Action::Editor(*c),
            ));
        }
        v
    }

    fn command_palette(&mut self, ctx: &egui::Context) {
        if !self.palette.open {
            return;
        }
        let (items, actions): (Vec<PaletteItem>, Vec<Action>) =
            self.palette_entries().into_iter().unzip();
        if let Some(i) = self.palette.show(ctx, &items) {
            self.run_action(ctx, actions[i].clone());
        }
    }

    pub(super) fn run_action(&mut self, ctx: &egui::Context, a: Action) {
        match a {
            Action::Run => self.execute_at_caret(),
            Action::LocateInExplorer => self.locate_active(),
            Action::ToggleExplorer => self.toggle_explorer(),
            Action::SaveConsole => self.save_console(self.active),
            Action::SaveConsoleAs => {
                let uid = self.consoles[self.active].uid;
                self.open_name_dlg(uid, true);
            }
            Action::ToggleTerminal => self.toggle_terminal(ctx),
            Action::RenameTab => {
                let uid = self.consoles[self.active].uid;
                self.open_name_dlg(uid, false);
            }
            Action::PinTab => self.pin_front_tab(),
            Action::CloseOtherTabs => {
                if let Some(t) = self.front_tab() {
                    self.tab_op(tabs::TabOp::CloseOthers(t));
                }
            }
            Action::CycleTab(forward) => self.tab_op(tabs::TabOp::Cycle(forward)),
            Action::CollapseExplorer => self.tree.collapse_all(),
            Action::RefreshExplorerSelection => {
                if let Some(key) = self.tree.sel.clone() {
                    self.refresh_node(&key);
                }
            }
            Action::Explain(analyze) => self.explain_at_caret(analyze),
            Action::NewConsole => self.new_console(ctx),
            Action::CloseResult => {
                let ci = self.active;
                let ti = self.consoles[ci].active_tab;
                self.ask_close_result(ci, ti);
            }
            Action::ToggleHistory => self.history.show = !self.history.show,
            Action::ToggleOutput => self.show_log = !self.show_log,
            Action::ToggleSide => {
                self.side = match self.side {
                    Some(_) => None,
                    None => Some(SideView::Explorer),
                }
            }
            Action::ToggleTheme => self.toggle_theme(ctx),
            Action::SelectTheme(id) => self.select_theme(ctx, &id),
            Action::ImportTheme => self.import_theme_dialog(ctx),
            Action::OpenSettings => self.open_settings(None),
            Action::EditTheme => {
                self.open_settings(Some(settings_page::Page::Appearance));
                self.start_theme_editor();
            }
            Action::SaveThemeCopy => {
                let mut t = self.themes.current.clone();
                t.meta.name = format!("{} (copy)", t.meta.name);
                t.meta.id = crate::theme::slug(&t.meta.name);
                self.save_user_theme(ctx, t);
            }
            Action::ToggleNotebook => self.results_in_editor = !self.results_in_editor,
            Action::TogglePlacement => {
                self.results_placement = self.results_placement.toggled();
                self.log(
                    format!("results placement: {}", self.results_placement.label()),
                    false,
                );
            }
            Action::ToggleToolWindow => self.tool_collapse = Some(None),
            Action::ToggleTitleBar => {
                self.native_title_bar = !self.native_title_bar;
                let which = if self.native_title_bar {
                    "system"
                } else {
                    "built-in"
                };
                self.log(format!("title bar: {which} from the next start"), false);
                self.notify(
                    ToastKind::Info,
                    format!("Title bar: {which} after a restart"),
                );
            }
            Action::ShowProblems => self.focus_tool = Some(Tab::Problems),
            Action::Keymap => self.keymap_page.open = true,
            Action::FocusTerminal => {
                self.focus_tool = Some(Tab::Terminal);
                self.term.focus_req = true;
            }
            Action::ReloadSchema => {
                if let Some(si) = self.console_source(self.active) {
                    self.reload_schema(si);
                }
            }
            Action::Tx(m) => self.tx_mode = m,
            Action::Connect => match self.console_source(self.active) {
                Some(si) => {
                    self.sources[si].failed = None;
                    self.connect_source(si);
                }
                None => self.open_editor_new(),
            },
            Action::Disconnect => {
                if let Some(si) = self.console_source(self.active) {
                    let id = self.sources[si].ds.id.clone();
                    self.leave(ctx, leave::Leave::Disconnect(id));
                }
            }
            Action::NewSource => self.open_editor_new(),
            Action::EditSource => {
                if let Some(si) = self.console_source(self.active) {
                    self.open_editor(si);
                }
            }
            Action::UseSource(id) => self.ask_bind(self.active, &id),
            Action::AllowWrites => {
                if let Some(si) = self.console_source(self.active) {
                    self.guard_confirm = Some((self.sources[si].ds.id.clone(), None));
                }
            }
            Action::CloseWrites => {
                if let Some(si) = self.console_source(self.active) {
                    self.close_writes(si);
                }
            }
            Action::PickWorkspace => self.palette.open_with("workspace: "),
            Action::NewWorkspace => self.new_workspace = Some(String::new()),
            Action::Workspace(name) => self.switch_workspace(ctx, &name, false),
            Action::Commit => self.request_commit(),
            Action::Cancel => self.cancel_running(),
            Action::Rollback => self.consoles[self.active].db.send(Request::Rollback),
            Action::OpenTable(s, n) => self.open_table(s, n),
            Action::ShowDdl(s, n) => self.open_ddl(&s, &n),
            Action::ShowErd => {
                self.open_erd_here(erd::Scope::Default, crate::ui::canvas::Mode::Diagram)
            }
            Action::ShowGraph => {
                self.open_erd_here(erd::Scope::Default, crate::ui::canvas::Mode::Graph)
            }
            Action::ShowErdSchema(s) => {
                self.open_erd_here(erd::Scope::Schema(s), crate::ui::canvas::Mode::Diagram)
            }
            Action::Transpose => {
                if let Some(t) = self.focused_result_mut() {
                    t.transpose = !t.transpose;
                    t.record_view &= !t.transpose;
                }
            }
            Action::RecordView => {
                if let Some(t) = self.focused_result_mut() {
                    t.record_view = !t.record_view;
                    t.transpose &= !t.record_view;
                }
            }
            Action::ToggleRecord => self.show_record = !self.show_record,
            Action::FindInResult => {
                if let Some(t) = self.focused_result_mut() {
                    t.find.get_or_insert_with(Default::default).focus = true;
                }
            }
            Action::ToggleCompact => self.grid_prefs.compact = !self.grid_prefs.compact,
            Action::OpenTerminal => self.open_terminal(),
            Action::NewTerminal => self.new_plain_terminal(),
            Action::OpenExternalTerminal => self.open_external_terminal(),
            Action::ToggleAssistant => self.show_assistant = !self.show_assistant,
            Action::Ask(a) => self.ask(a),
            Action::CopyConnCommand => self.copy_connection_command(ctx),
            Action::About => self.dialogs.about_open = true,
            Action::CheckUpdates => self.open_updates(),
            Action::CopyDiagnostics => self.copy_diagnostics(ctx, false),
            Action::OpenLogs => self.open_logs_folder(),
            Action::GotoColumn(s, t, c) => {
                if let Some(si) = self.console_source(self.active) {
                    self.goto_column(si, &s, &t, &c);
                }
            }
            Action::OpenRoutine(s, n) => {
                if let Some(si) = self.console_source(self.active) {
                    self.open_routine_ddl(si, &s, &n);
                }
            }
            Action::OpenQuery(f) => self.open_query(&f),
            Action::FindInFiles => self.open_find(None, None),
            Action::CompareSchemas => self.open_compare(None),
            Action::ReviewProposals => self.open_proposals(None),
            Action::Editor(cmd) => self.editor_command(ctx, cmd),
            Action::OpenDataFile => self.pick_data_files(),
            Action::ImportCsv => {
                if let Some(si) = self.console_source(self.active) {
                    let schema = self.default_schema(si);
                    self.open_import(si, import_dialog::ImportInto::NewIn(schema), None);
                }
            }
            Action::ToggleFreeze => {
                self.grid_prefs.freeze_first = !self.grid_prefs.freeze_first;
            }
        }
    }

    /// The result tab that last had a click (or the active console's).
    pub(super) fn focused_result_mut(&mut self) -> Option<&mut ResultTab> {
        let (ci, ti) = self
            .focus_result
            .and_then(|u| self.find_result(u))
            .unwrap_or((self.active, self.consoles[self.active].active_tab));
        self.consoles.get_mut(ci)?.tabs.get_mut(ti)
    }
}

/// Commands reachable from the palette (and some keys).
#[derive(Clone)]
pub(super) enum Action {
    Run,
    /// X13: select the active tab's table in the explorer.
    LocateInExplorer,
    /// X13: close every explorer node.
    CollapseExplorer,
    /// X13: refresh the explorer's selected node.
    RefreshExplorerSelection,
    /// X15 (B2): fold the explorer to its rail / unfold it (⌘1).
    ToggleExplorer,
    /// X15 (B3): ⌘S / ⌘⇧S on the active console.
    SaveConsole,
    SaveConsoleAs,
    /// X15 (B3): Ctrl+` — terminal shown and focused, or folded away.
    ToggleTerminal,
    /// X15 (B3): F2 — rename the active console.
    RenameTab,
    /// X15 (B3): pin / unpin, close others, next / previous tab.
    PinTab,
    CloseOtherTabs,
    CycleTab(bool),
    /// X2: switch to a theme by id.
    SelectTheme(String),
    /// X2: import a VS Code / TextMate theme file.
    ImportTheme,
    /// X2: the Settings tab.
    OpenSettings,
    /// X2: the theme editor on a copy of the current theme.
    EditTheme,
    /// X2: write the current theme to the user theme folder and select it.
    SaveThemeCopy,
    /// W3b: the Compare schemas window.
    CompareSchemas,
    ReviewProposals,
    /// W4a: an editor command on the active console.
    Editor(crate::keymap::Cmd),
    /// W4a: the Keymap page.
    Keymap,
    /// W4a: show the Terminal tool tab.
    FocusTerminal,
    /// W2c: the Import from CSV window (new table in the default schema).
    ImportCsv,
    /// X9 (3): CSV / Parquet / JSON files as tables of a DuckDB source.
    OpenDataFile,
    /// W2c Go to anything: schema, table, column.
    GotoColumn(String, String, String),
    /// W2c: a function / procedure's DDL (schema, name).
    OpenRoutine(String, String),
    OpenQuery(String),
    FindInFiles,
    ToggleAssistant,
    Ask(Ask),
    Explain(bool),
    NewConsole,
    CloseResult,
    ToggleHistory,
    ToggleOutput,
    ToggleSide,
    ToggleTheme,
    ToggleNotebook,
    TogglePlacement,
    ToggleToolWindow,
    /// W2b: system / built-in title bar (settings.json, next start).
    ToggleTitleBar,
    ShowProblems,
    ReloadSchema,
    Tx(TxMode),
    Connect,
    Disconnect,
    NewSource,
    /// X16: diagnostics text to the clipboard (no log lines).
    CopyDiagnostics,
    /// X16: the log file's folder in the file manager.
    OpenLogs,
    EditSource,
    UseSource(String),
    AllowWrites,
    CloseWrites,
    PickWorkspace,
    NewWorkspace,
    Workspace(String),
    Commit,
    Rollback,
    Cancel,
    OpenTable(String, String),
    ShowDdl(String, String),
    ShowErd,
    ShowGraph,
    ShowErdSchema(String),
    Transpose,
    RecordView,
    ToggleRecord,
    FindInResult,
    ToggleCompact,
    ToggleFreeze,
    OpenTerminal,
    NewTerminal,
    OpenExternalTerminal,
    CopyConnCommand,
    About,
    CheckUpdates,
}

pub(super) fn table_icon(kind: &str) -> &'static str {
    match kind {
        "VIEW" => icon::EYE,
        "MATERIALIZED VIEW" => icon::CUBE,
        "FOREIGN TABLE" => icon::ARROW_SQUARE_OUT,
        "PARTITIONED TABLE" => icon::SQUARES_FOUR,
        _ => icon::TABLE,
    }
}

/// Dock-tab / strip title of a result: state glyph, title, dirty dot.
pub(super) fn result_title(t: &ResultTab) -> String {
    let glyph = if t.running {
        icon::CIRCLE_NOTCH
    } else if t.error.is_some() {
        icon::WARNING_CIRCLE
    } else if t.ddl.is_some() {
        icon::CODE
    } else if t.plan.is_some() {
        icon::TREE_STRUCTURE
    } else if t.table().is_some() {
        icon::TABLE
    } else {
        icon::ROWS
    };
    let dirty = if t.pending.is_empty() { "" } else { "  ●" };
    format!("{glyph}  {}{dirty}", t.title)
}

/// 1-based line and column of a console's caret.
fn caret_line_col(c: &Console) -> (usize, usize) {
    let at = c
        .cursor
        .as_ref()
        .map(|r| r.end)
        .unwrap_or(0)
        .min(c.editor.len());
    let before = &c.editor[..at];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (line, col)
}

fn dock_style(style: &egui::Style, p: &Palette) -> egui_dock::Style {
    let mut s = egui_dock::Style::from_egui(style);
    s.main_surface_border_stroke = Stroke::NONE;
    s.tab_bar.bg_fill = p.surface;
    s.tab_bar.hline_color = p.border;
    s.tab_bar.height = 30.0;
    s.tab_bar.corner_radius = CornerRadius::ZERO;
    // X6b: the split handle between the editor area and the tool window is
    // a visible 5 px band (was a 1 px line the pager sat on).
    s.separator.width = 5.0;
    s.separator.extra_interact_width = 4.0;
    s.separator.extra = 4.0;
    s.separator.color_idle = p.bg;
    s.separator.color_hovered = p.accent_text;
    s.separator.color_dragged = p.accent;
    let tab = |bg: Color32, fg: Color32, outline: Color32| egui_dock::TabInteractionStyle {
        outline_color: outline,
        corner_radius: CornerRadius {
            nw: 6,
            ne: 6,
            sw: 0,
            se: 0,
        },
        bg_fill: bg,
        text_color: fg,
    };
    s.tab.active = tab(p.bg, p.text, p.border);
    s.tab.focused = tab(p.bg, p.text, p.border);
    s.tab.active_with_kb_focus = s.tab.active.clone();
    s.tab.focused_with_kb_focus = s.tab.focused.clone();
    s.tab.inactive = tab(p.surface, p.text_dim, Color32::TRANSPARENT);
    s.tab.inactive_with_kb_focus = s.tab.inactive.clone();
    s.tab.hovered = tab(p.surface2, p.text, Color32::TRANSPARENT);
    s.tab.hline_below_active_tab_name = false;
    s.tab.tab_body.bg_fill = p.bg;
    s.tab.tab_body.stroke = Stroke::NONE;
    s.tab.tab_body.inner_margin = Margin::ZERO;
    s.tab.tab_body.corner_radius = CornerRadius::ZERO;
    s.buttons.close_tab_color = p.text_faint;
    s.buttons.close_tab_active_color = p.text;
    s.buttons.close_tab_bg_fill = p.surface2;
    s.buttons.collapse_tabs_color = p.text_faint;
    s.buttons.collapse_tabs_active_color = p.text;
    s.buttons.collapse_tabs_bg_fill = p.surface2;
    s.buttons.collapse_tabs_border_color = p.border;
    s.overlay.selection_color = p.accent.gamma_multiply(0.35);
    s.overlay.button_color = p.surface2;
    s.overlay.button_border_stroke = Stroke::new(1.0, p.border);
    s
}

// -------------------------------------------------------------- tab viewer

struct Viewer<'a> {
    app: &'a mut DBreakApp,
}

/// True when the pointer was pressed inside this ui this frame.
pub(super) fn pressed_inside(ui: &egui::Ui) -> bool {
    ui.ui_contains_pointer() && ui.input(|i| i.pointer.any_pressed())
}

impl TabViewer for Viewer<'_> {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::unique(("dock_tab", *tab))
    }

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        let app = &*self.app;
        // X15 (B1): a pin glyph in front of a pinned tab's title.
        let pin = if app.tabs.pinned(tab) {
            format!("{}  ", icon::PUSH_PIN_SIMPLE)
        } else {
            String::new()
        };
        let text = match *tab {
            Tab::Console(uid) => match app.find_console(uid) {
                Some(ci) => {
                    let c = &app.consoles[ci];
                    let tx = if c.in_tx { "  ●" } else { "" };
                    // W4a: a lock on consoles of a guarded source.
                    let glyph = if app.readonly_tint(ci).is_some() {
                        icon::LOCK_SIMPLE
                    } else {
                        icon::FILE_SQL
                    };
                    let text = format!("{pin}{glyph}  {}{tx}", c.name);
                    // With several data sources, a dot in the source colour.
                    if app.sources.len() > 1
                        && let Some(si) = app.console_source(ci)
                    {
                        let mut job = egui::text::LayoutJob::default();
                        let font = egui::FontId::proportional(13.0);
                        job.append(
                            &text,
                            0.0,
                            egui::text::TextFormat {
                                font_id: font.clone(),
                                color: Color32::PLACEHOLDER,
                                ..Default::default()
                            },
                        );
                        job.append(
                            "  ●",
                            0.0,
                            egui::text::TextFormat {
                                font_id: font,
                                color: sources::src_color(&app.sources[si].ds),
                                ..Default::default()
                            },
                        );
                        return job.into();
                    }
                    text
                }
                None => "console".to_owned(),
            },
            Tab::Result(uid) | Tab::Table(uid) => match app.find_result(uid) {
                Some((ci, ti)) => result_title(&app.consoles[ci].tabs[ti]),
                None => "result".to_owned(),
            },
            Tab::Results => {
                let c = &app.consoles[app.active];
                let n = c.tabs.iter().filter(|t| !t.in_editor_area()).count();
                let count = if n > 0 {
                    format!(" ({n})")
                } else {
                    String::new()
                };
                if app.consoles.len() > 1 {
                    format!("{}  Results{count} · {}", icon::ROWS, c.name)
                } else {
                    format!("{}  Results{count}", icon::ROWS)
                }
            }
            Tab::Problems => {
                let n = app.problem_count();
                if n > 0 {
                    format!("{}  Problems ({n})", icon::WARNING)
                } else {
                    format!("{}  Problems", icon::WARNING)
                }
            }
            Tab::Terminal => format!("{}  Terminal", icon::TERMINAL),
            Tab::Find => {
                let n: usize = app.find.groups.iter().map(|g| g.hits.len()).sum();
                if n > 0 {
                    format!("{}  Find ({n})", icon::MAGNIFYING_GLASS)
                } else {
                    format!("{}  Find", icon::MAGNIFYING_GLASS)
                }
            }
            Tab::History => format!("{}  History", icon::CLOCK_COUNTER_CLOCKWISE),
            Tab::Output => format!("{}  Output", icon::TERMINAL_WINDOW),
            Tab::Record => format!("{}  Record", icon::SIDEBAR_SIMPLE),
            Tab::Assistant => format!("{}  Assistant", icon::SPARKLE),
            Tab::Erd(uid) => match app.find_erd(uid) {
                Some(vi) => {
                    let v = &app.erd.views[vi];
                    let name = app
                        .src_index(&v.source)
                        .map(|si| app.sources[si].ds.name.clone())
                        .unwrap_or_else(|| v.source.clone());
                    v.title(&name)
                }
                None => "ERD".to_owned(),
            },
            Tab::Compare(uid) => match app.find_compare(uid) {
                Some(k) => app.compares[k].title(app),
                None => "Compare".to_owned(),
            },
            Tab::Settings => format!("{}  Settings", icon::GEAR),
            Tab::Welcome => format!("{}  Welcome", icon::HAND_WAVING),
        };
        if matches!(tab, Tab::Console(_)) {
            text.into()
        } else {
            format!("{pin}{text}").into()
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        let app = &mut *self.app;
        match *tab {
            Tab::Console(uid) => {
                let Some(ci) = app.find_console(uid) else {
                    return;
                };
                let prev = app.active;
                app.active = ci;
                let focused = app.console_view(ui);
                if !(focused || pressed_inside(ui)) {
                    app.active = prev.min(app.consoles.len() - 1);
                }
            }
            Tab::Result(_) => {}
            Tab::Table(uid) => {
                let Some((ci, ti)) = app.find_result(uid) else {
                    return;
                };
                let prev = app.active;
                app.active = ci;
                app.result_view(ui, ti);
                if pressed_inside(ui) {
                    let c = &mut app.consoles[ci];
                    c.active_tab = ti.min(c.tabs.len().saturating_sub(1));
                    c.shown_uid = c.tabs.get(c.active_tab).map(|t| t.uid);
                } else {
                    app.active = prev.min(app.consoles.len() - 1);
                }
            }
            Tab::Results => app.results_panel(ui),
            Tab::Problems => app.problems_view(ui),
            Tab::Terminal => app.terminal_view(ui),
            Tab::Find => app.find_view(ui),
            Tab::History => {
                Frame::new()
                    .inner_margin(Margin::same(S2 as i8))
                    .show(ui, |ui| app.history_panel(ui));
            }
            Tab::Output => app.output_log(ui),
            Tab::Record => app.record_panel(ui),
            Tab::Assistant => app.assistant_tab(ui),
            Tab::Erd(uid) => app.erd_tab(ui, uid),
            Tab::Compare(uid) => app.compare_tab(ui, uid),
            Tab::Settings => app.settings_tab(ui),
            Tab::Welcome => app.welcome_tab(ui),
        }
    }

    fn context_menu(&mut self, ui: &mut egui::Ui, tab: &mut Tab, _path: egui_dock::NodePath) {
        self.app.tab_menu(ui, *tab);
    }

    fn on_tab_button(&mut self, tab: &mut Tab, response: &egui::Response) {
        self.app.paint_tab_marks(*tab, response);
        if let Tab::Table(uid) = *tab
            && response.hovered()
            && let Some((ci, ti)) = self.app.find_result(uid)
        {
            let t = &self.app.consoles[ci].tabs[ti];
            if !t.source_name.is_empty() {
                response
                    .clone()
                    .on_hover_text(format!("from {}", t.source_name));
            }
        }
        if response.clicked() {
            self.app.tab_shown(*tab);
        }
    }

    fn is_closeable(&self, tab: &Tab) -> bool {
        // X15 (B1): a pinned tab has no close button.
        self.app.tab_closeable(tab) && !self.app.tabs.pinned(tab)
    }

    fn on_close(&mut self, tab: &mut Tab) -> OnCloseResponse {
        self.app.on_tab_close(*tab)
    }

    fn allowed_in_windows(&self, _tab: &mut Tab) -> bool {
        false
    }

    fn scroll_bars(&self, _tab: &Tab) -> [bool; 2] {
        [false, false]
    }
}

/// The tabs behind `DBreakApp::tab_toggles`, same order.
const TOGGLE_TABS: [Tab; 7] = [
    Tab::History,
    Tab::Output,
    Tab::Find,
    Tab::Settings,
    Tab::Welcome,
    Tab::Record,
    Tab::Assistant,
];

/// Toggles after the dock drew: a tab closed with its x turns its toggle off,
/// but a toggle changed while the dock drew (a button inside a tab) wins, as
/// its tab is only placed by the next `sync_dock`.
fn settle_toggles(before: [bool; 7], now: [bool; 7], has: [bool; 7]) -> [bool; 7] {
    std::array::from_fn(|i| if now[i] == before[i] { has[i] } else { now[i] })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_tab_opened_from_inside_the_dock_survives_the_frame_end() {
        let off = [false; 7];
        let mut now = off;
        now[3] = true; // Settings, asked for by the Assistant's button
        assert!(settle_toggles(off, now, off)[3]);
        // A tab closed with its x turns its toggle off.
        let on = [true; 7];
        assert_eq!(settle_toggles(on, on, off), off);
    }

    use super::*;

    /// A settings.json from a newer build with a font face this build does
    /// not know: only that face falls back, the rest of Appearance (and the
    /// theme) is kept.
    #[test]
    fn an_unknown_font_face_keeps_the_rest_of_appearance() {
        let dir = std::env::temp_dir().join(format!("dbreak-face-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("settings.json"),
            r#"{"theme":"nord","appearance":{"density":"compact","ui_face":"fancy-new",
                "mono_face":"jetbrains-mono","ui_font":15.0}}"#,
        )
        .unwrap();
        let s = load_settings(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(s.base.theme, "nord");
        let a = s.appearance;
        assert_eq!(a.ui_face, crate::ui::fonts::UiFace::default());
        assert_eq!(a.mono_face, crate::ui::fonts::MonoFace::JetbrainsMono);
        assert_eq!(a.density, tokens::Density::Compact);
        assert_eq!(a.ui_font, 15.0);
    }

    /// A console result with columns a, b and some egui input state.
    fn result_with_state(ctx: &egui::Context, uid: u64) -> (ResultTab, egui::Id) {
        use egui::text_edit::TextEditState;
        let col = |n: &str| db::Column {
            name: n.into(),
            type_name: "text".into(),
            kind: TypeKind::Text,
        };
        let mut t = ResultTab {
            uid,
            page: Some(Page {
                columns: vec![col("a"), col("b")],
                rows: Vec::new().into(),
                offset: 0,
                page_size: 500,
                total: 0,
                precise: true,
            }),
            ..Default::default()
        };
        TextEditState::default().store(ctx, table::where_input_id(uid));
        TextEditState::default().store(ctx, grid::filter_cell_id(uid, 1));
        for id in table::viewer_text_ids(uid) {
            TextEditState::default().store(ctx, id);
        }
        // The Record view's scroll area, drawn the way the view draws it
        // (the id egui gives it is not the salt's persistent id).
        let mut scroll = None;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            let out = t.scroll_area(ui, ("record_view", uid), |ui, _| ui.label("x"));
            scroll = Some(out.id);
        });
        full.textures_delta.clear();
        let scroll = scroll.expect("drawn");
        assert!(egui::containers::scroll_area::State::load(ctx, scroll).is_some());
        (t, scroll)
    }

    fn state_left(ctx: &egui::Context, uid: u64, scroll: egui::Id) -> bool {
        use egui::text_edit::TextEditState;
        TextEditState::load(ctx, table::where_input_id(uid)).is_some()
            || TextEditState::load(ctx, grid::filter_cell_id(uid, 1)).is_some()
            || table::viewer_text_ids(uid)
                .iter()
                .any(|&id| TextEditState::load(ctx, id).is_some())
            || egui::containers::scroll_area::State::load(ctx, scroll).is_some()
    }

    /// Each result's cell viewer has its own editor state: opening a viewer
    /// on result B wipes B's last viewer history, not A's (A's viewer stays
    /// open while the user looks at B).
    #[test]
    fn cell_viewers_of_two_results_keep_their_own_undo_state() {
        use egui::text_edit::TextEditState;
        let ctx = egui::Context::default();
        let (_a, _) = result_with_state(&ctx, 9_101);
        let (mut b, _) = result_with_state(&ctx, 9_102);
        assert_ne!(table::viewer_text_ids(9_101), table::viewer_text_ids(9_102));
        let column = b.page.as_ref().expect("page").columns[0].clone();
        b.viewer = Some(table::CellViewer::new(0, 0, Some("x".into()), &column));
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            table::viewer_window(ui.ctx(), &mut b, true);
        });
        full.textures_delta.clear();
        assert!(b.viewer.as_ref().is_some_and(|v| !v.fresh), "drawn");
        for id in table::viewer_text_ids(9_101) {
            assert!(TextEditState::load(&ctx, id).is_some(), "A kept");
        }
    }

    /// Closing a result (or its console) drops its `result:<uid>` column
    /// prefs and the egui state of its inputs; table prefs stay.
    #[test]
    fn closing_results_and_consoles_drops_their_state() {
        let ctx = egui::Context::default();
        let mut app = DBreakApp::new_with(&ctx, "test".into(), true, false);
        let prefs = ColPrefs {
            widths: [("a".to_owned(), 80.0)].into(),
            ..Default::default()
        };
        app.grid_prefs
            .tables
            .insert("shop.orders".into(), prefs.clone());

        let (t, scroll) = result_with_state(&ctx, 9_001);
        app.grid_prefs.tables.insert(t.prefs_key(), prefs.clone());
        assert_eq!(t.prefs_key(), "result:9001");
        app.consoles[0].tabs.push(t);
        let ti = app.consoles[0].tabs.len() - 1;
        app.close_result(0, ti);
        assert!(!app.grid_prefs.tables.contains_key("result:9001"));
        assert!(app.grid_prefs.tables.contains_key("shop.orders"));
        assert!(!state_left(&ctx, 9_001, scroll));

        // A closed console takes its results' state along.
        app.new_console(&ctx);
        let ci = app.consoles.len() - 1;
        let (t, scroll) = result_with_state(&ctx, 9_002);
        app.grid_prefs.tables.insert(t.prefs_key(), prefs);
        app.consoles[ci].tabs.push(t);
        // The console's own editor / Results strip scroll state.
        let own = egui::Id::unique(("test_editor_scroll", 9_002));
        egui::containers::scroll_area::State::default().store(&ctx, own);
        app.consoles[ci].egui.scroll(own);
        // A common-values query it never got the answer to.
        let vk = (
            "src".to_owned(),
            "s".to_owned(),
            "t".to_owned(),
            "c".to_owned(),
        );
        app.values.pending.insert(vk.clone());
        app.consoles[ci]
            .aux
            .insert(77, navigate::Aux::TopValues { key: vk.clone() });
        app.close_console(ci);
        assert!(!app.values.pending.contains(&vk));
        assert!(!app.grid_prefs.tables.contains_key("result:9002"));
        assert!(!state_left(&ctx, 9_002, scroll));
        assert!(egui::containers::scroll_area::State::load(&ctx, own).is_none());
    }

    /// A layout as the app writes it: rects of a never-drawn tree are
    /// infinite (JSON `null`), drawn ones are finite.
    fn to_json(d: &DockState<Tab>) -> String {
        serde_json::to_string(d)
            .unwrap()
            .replace("\"x\":null", "\"x\":0.0")
            .replace("\"y\":null", "\"y\":0.0")
    }

    fn tabs_of(d: &DockState<Tab>) -> Vec<Tab> {
        d.main_surface()
            .iter()
            .filter_map(|n| n.get_leaf())
            .flat_map(|l| l.tabs().iter().copied())
            .collect()
    }

    #[test]
    fn default_layout_has_editor_area_and_tool_window() {
        let d = default_dock(7);
        let tree = d.main_surface();
        let (console, _) = tree.find_tab(&Tab::Console(7)).unwrap();
        let (results, _) = tree.find_tab(&Tab::Results).unwrap();
        assert_ne!(console, results);
        for t in TOOL_TABS {
            assert_eq!(tree.find_tab(&t).map(|(n, _)| n), Some(results));
        }
    }

    #[test]
    fn pre_w1b_layout_is_replaced_by_the_default_once() {
        // A V1-era layout: console above, result tabs + Output below.
        let mut old = DockState::new(vec![Tab::Console(1)]);
        old.main_surface_mut().split_below(
            NodeIndex::root(),
            0.42,
            vec![Tab::Result(120), Tab::Results, Tab::Output],
        );
        let text = to_json(&old);
        let (d, migrated) = parse_layout(&text, &[1]).unwrap();
        assert!(migrated);
        assert_eq!(tabs_of(&d), tabs_of(&default_dock(1)));
        // Saved again, it now loads as is.
        let again = to_json(&d);
        let (_, migrated) = parse_layout(&again, &[1]).unwrap();
        assert!(!migrated);
    }

    #[test]
    fn saved_layout_drops_tables_results_and_diagrams() {
        let mut d = default_dock(3);
        let tree = d.main_surface_mut();
        let (n, _) = tree.find_tab(&Tab::Console(3)).unwrap();
        insert_into(tree, n, Tab::Table(200), true);
        insert_into(tree, n, Tab::Erd(201), false);
        let text = to_json(&d);
        let (d, migrated) = parse_layout(&text, &[3]).unwrap();
        assert!(!migrated);
        let tabs = tabs_of(&d);
        assert!(
            !tabs
                .iter()
                .any(|t| matches!(t, Tab::Table(_) | Tab::Erd(_)))
        );
        assert!(tabs.contains(&Tab::Console(3)));
    }

    /// X13: the explorer rides along in `layout.json` under its own key:
    /// files without it load as before, files with it load in a version
    /// that does not know it (the dock state ignores the key).
    #[test]
    fn layout_keeps_the_explorer_under_its_own_key() {
        let d = default_dock(3);
        // Without the key: the file the app wrote before X13.
        let old = to_json(&d);
        assert!(parse_layout(&old, &[3]).is_some());
        assert_eq!(parse_explorer(&old), None);
        // Nothing to keep: no key, same text as before.
        let none = layout_json(&d, &sources::SavedTree::default(), &[]).unwrap();
        assert!(!none.contains("explorer"));
        // With the key.
        let tree = sources::SavedTree {
            open: vec![sources::NodeKey::Source("pg".into())],
            selected: Some(sources::NodeKey::Table(
                "pg".into(),
                "public".into(),
                "menu".into(),
            )),
            locate: true,
            ..Default::default()
        };
        let text = layout_json(&d, &tree, &[])
            .unwrap()
            .replace("\"x\":null", "\"x\":0.0")
            .replace("\"y\":null", "\"y\":0.0");
        assert!(text.contains("\"explorer\""));
        assert_eq!(parse_explorer(&text), Some(tree));
        let (back, migrated) = parse_layout(&text, &[3]).unwrap();
        assert!(!migrated);
        assert_eq!(tabs_of(&back), tabs_of(&d));
        // What a version before X13 does with it: the dock state alone.
        let prev: DockState<Tab> = serde_json::from_str(&text).unwrap();
        assert_eq!(tabs_of(&prev), tabs_of(&d));
        // A broken explorer object does not cost the layout.
        let broken = text.replace("\"locate\":true", "\"locate\":\"yes\"");
        assert_eq!(parse_explorer(&broken), None);
        assert!(parse_layout(&broken, &[3]).is_some());
    }

    #[test]
    fn tool_tabs_keep_their_order_when_reinserted() {
        let mut d = DockState::new(vec![Tab::Console(1)]);
        let tree = d.main_surface_mut();
        place_tool_tab(tree, Tab::Terminal, false);
        place_tool_tab(tree, Tab::Output, false);
        place_tool_tab(tree, Tab::Results, false);
        place_tool_tab(tree, Tab::Problems, false);
        let n = tool_leaf(tree).unwrap();
        assert_eq!(tree[n].get_leaf().unwrap().tabs(), TOOL_TABS.as_slice());
    }

    #[test]
    fn collapsing_the_tool_window_keeps_the_split_fraction() {
        let mut d = default_dock(1);
        let tree = d.main_surface_mut();
        let n = tool_leaf(tree).unwrap();
        set_leaf_collapsed(tree, n, true);
        assert!(tree[n].is_collapsed());
        assert_eq!(tree[NodeIndex::root()].collapsed_leaf_count(), 1);
        set_leaf_collapsed(tree, n, false);
        assert!(!tree[n].is_collapsed());
        assert_eq!(tree[NodeIndex::root()].collapsed_leaf_count(), 0);
        if let egui_dock::Node::Vertical(s) = &tree[NodeIndex::root()] {
            assert_eq!(s.fraction, EDITOR_FRACTION);
        } else {
            panic!("root is a vertical split");
        }
    }

    /// Review S12: the flattened schema keeps settings.json one object and
    /// keeps every app-typed field.
    #[test]
    fn settings_file_is_one_object_and_round_trips() {
        let text = r#"{"theme":"nord","side":"Queries","follow_os":true,
            "theme_dark":"nord","theme_light":"dbreak-light","code_pane_w":320.0,
            "cursor_idle_min":0,"ssh":{"use_control_master":false},
            "top_bar":"classic","mcp":{"http":true,"port":7400},"ai":{}}"#;
        let s: Settings = serde_json::from_str(text).unwrap();
        assert_eq!(s.base.theme, "nord");
        assert_eq!(s.base.side, Some(SideView::Queries));
        assert!(s.base.follow_os);
        assert_eq!(s.base.code_pane_w, 320.0);
        assert_eq!(s.base.cursor_idle_min, 0);
        assert!(!s.base.ssh.use_control_master);
        // X15 (A2): a file from before X15 has no `connections`: 30 min.
        assert_eq!(s.base.connections.idle_close_min, 30);
        assert_eq!(
            s.base.connections.idle_close(),
            Some(std::time::Duration::from_secs(1800))
        );
        let never: Settings =
            serde_json::from_str(r#"{"theme":"nord","connections":{"idle_close_min":0}}"#).unwrap();
        assert_eq!(never.base.connections.idle_close(), None);
        assert_eq!(
            serde_json::to_value(&never).unwrap()["connections"]["idle_close_min"],
            0
        );
        assert_eq!(s.top_bar, appearance::TopBar::Classic);
        assert!(s.mcp.http);
        assert_eq!(s.mcp.port, 7400);
        let json: serde_json::Value = serde_json::to_value(&s).unwrap();
        assert!(json.get("base").is_none());
        assert_eq!(json["theme"], "nord");
        assert_eq!(json["mcp"]["port"], 7400);
        let again: Settings = serde_json::from_value(json).unwrap();
        assert!(again == s);
        // What `dbreak --mcp` reads from the same text.
        let base: dbreak_config::settings::Settings = serde_json::from_str(text).unwrap();
        assert_eq!(base, s.base);
    }

    /// Review S14: the palette's keymap-command labels come from `km::DEFS`
    /// only; this is the text they had when they were written in the palette.
    #[test]
    fn palette_labels_of_keymap_commands_stay_the_same() {
        let mut got: Vec<&str> = km::DEFS
            .iter()
            .filter(|d| palette_action(d.cmd).is_some())
            .map(|d| km::palette_label(d.cmd))
            .collect();
        got.sort_unstable();
        let mut want = vec![
            "Run statement at caret",
            "Explain plan",
            "New console",
            "Find in result page",
            "Close result tab",
            "Toggle history",
            "Toggle output",
            "Toggle side panel",
            "Collapse / expand the tool window",
            "Write query… (assistant)",
            "Find in files…",
            "Keymap",
            "Settings",
            "Show terminal",
            "Select opened table in explorer",
            "Collapse all in explorer",
            "Refresh selected in explorer",
            "Collapse / expand the explorer",
            "Save console to its file",
            "Save console as…",
            "Show / hide the terminal",
            "Rename console tab…",
            "Pin / unpin tab",
            "Close other tabs (keeps pinned)",
            "Next tab",
            "Previous tab",
            "Switch workspace…",
        ];
        want.sort_unstable();
        assert_eq!(got, want);
        // The Keymap page keeps its own wording.
        assert_eq!(
            km::def(km::Cmd::ToggleHistory).label,
            "Toggle query history"
        );
    }
}
