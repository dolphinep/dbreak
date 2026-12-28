//! X15 (B1): what a dock tab carries besides its content: the right-click
//! menu (Rename…, Pin, Colour, Close others / to the right / all unpinned,
//! Move to new split), pins (first in their pane, no close button), a
//! colour bar, the source colour mark, and the Rename / Save as popup of a
//! console. Pins and colours are kept in the workspace's `layout.json`
//! under `tabs` (optional; older files have no such key).
//!
//! Menu clicks and shortcuts queue a [`TabOp`]; `sync_dock` applies them to
//! the dock tree before it is drawn (the tab viewer cannot change the tree
//! it is drawn from).

use super::*;
use egui_dock::tab_viewer::OnCloseResponse;
use egui_dock::{NodeIndex, Tree};
use std::collections::HashMap;

/// A tab colour picked from the tab's menu. Drawn in the active theme's
/// terminal colours (orange: between its red and yellow), so it reads on
/// light and dark themes alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum TabColor {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
}

impl TabColor {
    pub(super) const ALL: [TabColor; 6] = [
        TabColor::Red,
        TabColor::Orange,
        TabColor::Yellow,
        TabColor::Green,
        TabColor::Blue,
        TabColor::Purple,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            TabColor::Red => "Red",
            TabColor::Orange => "Orange",
            TabColor::Yellow => "Yellow",
            TabColor::Green => "Green",
            TabColor::Blue => "Blue",
            TabColor::Purple => "Purple",
        }
    }

    pub(super) fn color(self, p: &Palette) -> Color32 {
        let a = &p.term.ansi;
        match self {
            TabColor::Red => a[1],
            TabColor::Orange => a[1].lerp_to_gamma(a[3], 0.5),
            TabColor::Yellow => a[3],
            TabColor::Green => a[2],
            TabColor::Blue => a[4],
            TabColor::Purple => a[5],
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Pin and colour of one tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct TabMeta {
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<TabColor>,
}

impl TabMeta {
    fn is_plain(&self) -> bool {
        *self == Self::default()
    }
}

/// One row of `layout.json`'s `tabs` list.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct SavedTab {
    pub tab: Tab,
    #[serde(flatten)]
    pub meta: TabMeta,
}

/// The `tabs` list of a layout file; unreadable rows are skipped (a file
/// without the key, as written before X15, gives none).
pub(super) fn parse_saved_tabs(text: &str) -> Vec<SavedTab> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let Some(rows) = v.get("tabs").and_then(|t| t.as_array()) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|r| serde_json::from_value(r.clone()).ok())
        .collect()
}

/// A change to the dock that waits for `sync_dock`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TabOp {
    /// Close every other closeable, unpinned tab of this tab's pane.
    CloseOthers(Tab),
    /// Close the closeable, unpinned tabs right of this one.
    CloseRight(Tab),
    /// Close every closeable, unpinned tab of this tab's pane.
    CloseUnpinned(Tab),
    /// Close this tab without asking (nothing at risk, or confirmed).
    Close(Tab),
    /// Put the tab in a new pane right of its own.
    SplitRight(Tab),
    /// Next (`true`) or previous tab of the focused pane.
    Cycle(bool),
}

/// The Rename / Save as popup of a console.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct NameDlg {
    pub uid: u64,
    pub buf: String,
    /// Save as: write the text to a new file (the old one stays).
    pub save_as: bool,
    /// Under this point (the tab), else centred.
    pub at: Option<egui::Pos2>,
    pub focus: bool,
    /// Why the last Rename / Save was refused (a taken name …): shown
    /// under the field; the popup stays open with what was typed.
    pub error: Option<String>,
}

/// Tab state of the app.
#[derive(Default)]
pub(super) struct TabsUi {
    pub meta: HashMap<Tab, TabMeta>,
    pub ops: Vec<TabOp>,
    pub name_dlg: Option<NameDlg>,
    /// Where each tab button was drawn last frame (popups sit under it).
    pub rects: HashMap<Tab, egui::Rect>,
}

impl TabsUi {
    pub(super) fn pinned(&self, t: &Tab) -> bool {
        self.meta.get(t).is_some_and(|m| m.pinned)
    }

    pub(super) fn color(&self, t: &Tab) -> Option<TabColor> {
        self.meta.get(t).and_then(|m| m.color)
    }

    fn edit(&mut self, t: Tab, f: impl FnOnce(&mut TabMeta)) {
        let m = self.meta.entry(t).or_default();
        f(m);
        if m.is_plain() {
            self.meta.remove(&t);
        }
    }

    pub(super) fn set_pinned(&mut self, t: Tab, on: bool) {
        self.edit(t, |m| m.pinned = on);
    }

    pub(super) fn set_color(&mut self, t: Tab, c: Option<TabColor>) {
        self.edit(t, |m| m.color = c);
    }

    /// What `layout.json` keeps: tabs that are still in the dock, in a
    /// stable order.
    pub(super) fn saved(&self, tree: &Tree<Tab>) -> Vec<SavedTab> {
        let mut v: Vec<SavedTab> = self
            .meta
            .iter()
            .filter(|(t, m)| !m.is_plain() && tree.find_tab(t).is_some())
            .map(|(t, m)| SavedTab { tab: *t, meta: *m })
            .collect();
        v.sort_by_key(|s| format!("{:?}", s.tab));
        v
    }

    /// Back from `layout.json`: only tabs the restored dock has.
    pub(super) fn restore(&mut self, rows: Vec<SavedTab>, tree: &Tree<Tab>) {
        for r in rows {
            if tree.find_tab(&r.tab).is_some() && !r.meta.is_plain() {
                self.meta.insert(r.tab, r.meta);
            }
        }
    }
}

/// The pane the tab commands act on: the one holding the widget with the
/// keyboard focus (a console editor, a grid), else the pane last clicked,
/// else the editor area.
pub(super) fn focused_pane(ctx: &egui::Context, tree: &Tree<Tab>) -> NodeIndex {
    let at = ctx
        .memory(|m| m.focused())
        .and_then(|id| ctx.read_response(id))
        .map(|r| r.rect.center());
    if let Some(pos) = at {
        for (i, node) in tree.iter().enumerate() {
            if let Some(leaf) = node.get_leaf()
                && !leaf.collapsed
                && leaf.rect.contains(pos)
            {
                return NodeIndex(i);
            }
        }
    }
    tree.focused_leaf()
        .filter(|n| tree[*n].is_leaf())
        .unwrap_or_else(|| shell::editor_leaf(tree))
}

/// A menu button with its chord on the right (none when unbound). True
/// when clicked.
fn menu_item(ui: &mut egui::Ui, text: &str, keys: String) -> bool {
    let mut b = egui::Button::new(text);
    if !keys.is_empty() {
        b = b.shortcut_text(keys);
    }
    ui.add(b).clicked()
}

/// Tabs that have a pin / colour menu (the fixed tool tabs cannot close,
/// so a pin means nothing there; they still take a colour).
pub(super) fn pinnable(t: &Tab) -> bool {
    !matches!(t, Tab::Results | Tab::Problems | Tab::Terminal)
}

/// Pinned tabs first in each pane, keeping the order within both groups
/// and the tab in front. True when anything moved.
pub(super) fn sort_pinned(tree: &mut Tree<Tab>, pinned: impl Fn(&Tab) -> bool) -> bool {
    let mut moved = false;
    for node in tree.iter_mut() {
        let Some(leaf) = node.get_leaf_mut() else {
            continue;
        };
        let first_unpinned = leaf.tabs.iter().position(|t| !pinned(t));
        let sorted = match first_unpinned {
            None => true,
            Some(i) => leaf.tabs[i..].iter().all(|t| !pinned(t)),
        };
        if sorted {
            continue;
        }
        let front = leaf.tabs.get(leaf.active.0).copied();
        let (mut a, b): (Vec<Tab>, Vec<Tab>) = leaf.tabs.iter().partition(|t| pinned(t));
        a.extend(b);
        leaf.tabs = a;
        if let Some(f) = front
            && let Some(i) = leaf.tabs.iter().position(|t| *t == f)
        {
            leaf.active = egui_dock::TabIndex(i);
        }
        moved = true;
    }
    moved
}

/// The tabs `op` would close in `tree` (closeable and unpinned ones of the
/// pane), in pane order.
pub(super) fn tabs_to_close(
    tree: &Tree<Tab>,
    op: TabOp,
    closeable: impl Fn(&Tab) -> bool,
) -> Vec<Tab> {
    let (tab, keep_self, from_right) = match op {
        TabOp::CloseOthers(t) => (t, true, false),
        TabOp::CloseRight(t) => (t, true, true),
        TabOp::CloseUnpinned(t) => (t, false, false),
        TabOp::Close(_) | TabOp::SplitRight(_) | TabOp::Cycle(_) => return Vec::new(),
    };
    let Some((n, ti)) = tree.find_tab(&tab) else {
        return Vec::new();
    };
    let Some(leaf) = tree[n].get_leaf() else {
        return Vec::new();
    };
    leaf.tabs
        .iter()
        .enumerate()
        .filter(|(i, t)| !(keep_self && **t == tab) && (!from_right || *i > ti.0))
        .map(|(_, t)| *t)
        .filter(|t| closeable(t))
        .collect()
}

impl DBreakApp {
    /// Closeable by its kind (the last console and the fixed tool tabs
    /// are not); a pin is checked by the viewer.
    pub(super) fn tab_closeable(&self, tab: &Tab) -> bool {
        match tab {
            Tab::Results | Tab::Problems | Tab::Terminal => false,
            Tab::Console(_) => self.consoles.len() > 1,
            _ => true,
        }
    }

    /// X15 review R6: what closing `tab` would throw away ("open
    /// transaction", "staged grid edits", "unsaved theme edit"); empty =
    /// nothing. The bulk closes (Close others / to the right / all
    /// unpinned) skip such tabs.
    pub(super) fn tab_unsaved(&self, tab: &Tab) -> Vec<&'static str> {
        let mut out = Vec::new();
        match tab {
            Tab::Console(uid) => {
                if let Some(c) = self.find_console(*uid).map(|ci| &self.consoles[ci]) {
                    if c.in_tx {
                        out.push("open transaction");
                    }
                    if c.tabs.iter().any(|t| !t.pending.is_empty()) {
                        out.push("staged grid edits");
                    }
                }
            }
            // A table tab rides its console's session: only its own edits,
            // unless it is the last table of a hidden host, which goes with it.
            Tab::Table(uid) => {
                if let Some((ci, ti)) = self.find_result(*uid) {
                    let c = &self.consoles[ci];
                    if c.table_host
                        && c.in_tx
                        && c.tabs.iter().filter(|t| t.in_editor_area()).count() == 1
                    {
                        out.push("open transaction");
                    }
                    if !c.tabs[ti].pending.is_empty() {
                        out.push("staged grid edits");
                    }
                }
            }
            Tab::Settings
                if self
                    .settings_page
                    .editor
                    .as_ref()
                    .is_some_and(|e| e.work != e.original) =>
            {
                out.push("unsaved theme edit");
            }
            _ => {}
        }
        out
    }

    /// Queue a dock change for the next `sync_dock`.
    pub(super) fn tab_op(&mut self, op: TabOp) {
        self.tabs.ops.push(op);
        self.ctx.request_repaint();
    }

    /// Apply the queued tab ops and keep pinned tabs first (from `sync_dock`).
    pub(super) fn apply_tab_ops(&mut self, tree: &mut Tree<Tab>) {
        for op in std::mem::take(&mut self.tabs.ops) {
            match op {
                TabOp::CloseOthers(_) | TabOp::CloseRight(_) | TabOp::CloseUnpinned(_) => {
                    let tabs = &self.tabs;
                    let list =
                        tabs_to_close(tree, op, |t| self.tab_closeable(t) && !tabs.pinned(t));
                    // R6: a bulk close never drops work; those tabs stay.
                    let mut kept = 0usize;
                    let mut why: BTreeSet<&'static str> = BTreeSet::new();
                    for t in list {
                        // The last console stays, whatever the menu says.
                        if !self.tab_closeable(&t) {
                            continue;
                        }
                        let unsaved = self.tab_unsaved(&t);
                        if !unsaved.is_empty() {
                            kept += 1;
                            why.extend(unsaved);
                            continue;
                        }
                        if self.on_tab_close(t) == OnCloseResponse::Close
                            && let Some(at) = tree.find_tab(&t)
                        {
                            tree.remove_tab(at);
                        }
                    }
                    if kept > 0 {
                        let list: Vec<&str> = why.into_iter().collect();
                        self.notify(
                            ToastKind::Info,
                            format!(
                                "{kept} tab{} kept: {}",
                                if kept == 1 { "" } else { "s" },
                                list.join(" / ")
                            ),
                        );
                    }
                }
                TabOp::Close(t) => {
                    if self.close_tab(t) == OnCloseResponse::Close
                        && let Some(at) = tree.find_tab(&t)
                    {
                        tree.remove_tab(at);
                    }
                }
                TabOp::SplitRight(t) => {
                    let Some((n, ti)) = tree.find_tab(&t) else {
                        continue;
                    };
                    if tree[n].tabs_count() < 2 {
                        self.notify(ToastKind::Info, "the only tab of its pane");
                        continue;
                    }
                    tree.remove_tab((n, ti));
                    let at = tree.split_right(n, 0.5, vec![t]);
                    tree.set_focused_node(at[1]);
                }
                TabOp::Cycle(forward) => self.cycle_tab(tree, forward),
            }
        }
        let tabs = &self.tabs;
        sort_pinned(tree, |t| tabs.pinned(t));
        // Pins and colours of tabs that left the dock go with them.
        self.tabs.meta.retain(|t, _| tree.find_tab(t).is_some());
        self.tabs.rects.retain(|t, _| tree.find_tab(t).is_some());
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab: the next / previous tab of the focused
    /// pane (the editor area when none has the focus), wrapping around.
    fn cycle_tab(&mut self, tree: &mut Tree<Tab>, forward: bool) {
        let n = focused_pane(&self.ctx, tree);
        let Some(leaf) = tree[n].get_leaf_mut() else {
            return;
        };
        let len = leaf.tabs.len();
        if len < 2 {
            return;
        }
        let i = leaf.active.0;
        let next = if forward {
            (i + 1) % len
        } else {
            (i + len - 1) % len
        };
        leaf.active = egui_dock::TabIndex(next);
        let tab = leaf.tabs[next];
        tree.set_focused_node(n);
        self.tab_shown(tab);
    }

    /// The tab in front of the focused pane (the editor area's when no
    /// pane has the focus).
    pub(super) fn front_tab(&self) -> Option<Tab> {
        let tree = self.dock.as_ref()?.main_surface();
        let leaf = tree[focused_pane(&self.ctx, tree)].get_leaf()?;
        leaf.tabs.get(leaf.active.0).copied()
    }

    /// `tab.pin`: pin / unpin the tab in front.
    pub(super) fn pin_front_tab(&mut self) {
        if let Some(t) = self.front_tab().filter(pinnable) {
            let on = !self.tabs.pinned(&t);
            self.tabs.set_pinned(t, on);
            self.ctx.request_repaint();
        }
    }

    /// `terminal.toggle`: the terminal shown and focused; when it already
    /// has the keyboard focus, the tool window folds away instead.
    pub(super) fn toggle_terminal(&mut self, ctx: &egui::Context) {
        let focused = self
            .term
            .grid_id
            .filter(|id| ctx.memory(|m| m.has_focus(*id)));
        match focused {
            Some(id) => {
                ctx.memory_mut(|m| m.surrender_focus(id));
                self.tool_collapse = Some(Some(true));
            }
            None => {
                self.focus_tool = Some(Tab::Terminal);
                self.term.focus_req = true;
            }
        }
    }

    /// The app side of a tab coming to the front by key or menu (a click
    /// does the same in `on_tab_button`).
    pub(super) fn tab_shown(&mut self, tab: Tab) {
        match tab {
            Tab::Console(uid) => {
                if let Some(ci) = self.find_console(uid) {
                    self.active = ci;
                }
            }
            Tab::Table(uid) => {
                if let Some((ci, ti)) = self.find_result(uid) {
                    self.active = ci;
                    self.consoles[ci].active_tab = ti;
                    self.consoles[ci].shown_uid = Some(uid);
                    self.focus_result = Some(uid);
                }
            }
            _ => {}
        }
    }

    /// What closing `tab` does to the app (the dock removes the tab when
    /// this says `Close`). The user's close goes through `on_tab_close`,
    /// which asks when work would be lost.
    pub(super) fn close_tab(&mut self, tab: Tab) -> OnCloseResponse {
        match tab {
            Tab::Console(uid) => match self.find_console(uid) {
                Some(ci) if self.close_console(ci) => OnCloseResponse::Close,
                _ => OnCloseResponse::Ignore,
            },
            Tab::Table(uid) => {
                if let Some((ci, ti)) = self.find_result(uid) {
                    self.close_result(ci, ti);
                }
                OnCloseResponse::Close
            }
            Tab::Result(_) => OnCloseResponse::Close,
            Tab::Results | Tab::Problems | Tab::Terminal => OnCloseResponse::Ignore,
            Tab::History
            | Tab::Output
            | Tab::Record
            | Tab::Assistant
            | Tab::Find
            | Tab::Welcome => OnCloseResponse::Close,
            Tab::Erd(uid) => {
                for v in self.erd.views.iter().filter(|v| v.uid == uid) {
                    v.egui.drop_state(&self.ctx);
                }
                self.erd.views.retain(|v| v.uid != uid);
                // The DBML pane's undo history (copies of the text).
                editor::forget_text_edit(&self.ctx, design_code::editor_id(uid));
                OnCloseResponse::Close
            }
            Tab::Compare(uid) => {
                for v in self.compares.iter().filter(|v| v.uid == uid) {
                    v.egui.drop_state(&self.ctx);
                }
                self.compares.retain(|v| v.uid != uid);
                OnCloseResponse::Close
            }
            Tab::Settings => {
                // Closing the tab drops an unsaved theme edit.
                if let Some(e) = self.settings_page.editor.take() {
                    self.themes.selected = e.original_id;
                    self.themes.current = e.original;
                    self.themes.dirty = true;
                }
                OnCloseResponse::Close
            }
        }
    }

    /// The right-click menu of a dock tab (egui_dock adds its own Close
    /// under it when the tab can close).
    pub(super) fn tab_menu(&mut self, ui: &mut egui::Ui, tab: Tab) {
        let km = crate::keymap::of(ui.ctx());
        let keys = |c: crate::keymap::Cmd| km.label(c);
        if let Tab::Console(uid) = tab {
            if menu_item(
                ui,
                &format!("{}  Rename…", icon::PENCIL_SIMPLE),
                keys(crate::keymap::Cmd::TabRename),
            ) {
                self.open_name_dlg(uid, false);
                ui.close();
            }
            if menu_item(
                ui,
                &format!("{}  Save as…", icon::FLOPPY_DISK),
                keys(crate::keymap::Cmd::ConsoleSaveAs),
            ) {
                self.open_name_dlg(uid, true);
                ui.close();
            }
            ui.separator();
        }
        if pinnable(&tab) {
            let pinned = self.tabs.pinned(&tab);
            let (glyph, text) = if pinned {
                (icon::PUSH_PIN_SLASH, "Unpin")
            } else {
                (icon::PUSH_PIN, "Pin")
            };
            if menu_item(
                ui,
                &format!("{glyph}  {text}"),
                keys(crate::keymap::Cmd::TabPin),
            ) {
                self.tabs.set_pinned(tab, !pinned);
                self.ctx.request_repaint();
                ui.close();
            }
        }
        let current = self.tabs.color(&tab);
        ui.menu_button(format!("{}  Colour", icon::PALETTE), |ui| {
            let p = pal(ui);
            if ui
                .add(egui::Button::selectable(current.is_none(), "None"))
                .clicked()
            {
                self.tabs.set_color(tab, None);
                ui.close();
            }
            for c in TabColor::ALL {
                // The dot in the colour itself, the name in the text colour.
                let mut job = egui::text::LayoutJob::default();
                let font = TextStyle::Button.resolve(ui.style());
                let fmt = |color| egui::text::TextFormat {
                    font_id: font.clone(),
                    color,
                    ..Default::default()
                };
                job.append("●  ", 0.0, fmt(c.color(p)));
                job.append(c.label(), 0.0, fmt(p.text));
                if ui
                    .add(egui::Button::selectable(current == Some(c), job))
                    .clicked()
                {
                    self.tabs.set_color(tab, Some(c));
                    ui.close();
                }
            }
        });
        ui.separator();
        let mut item = |ui: &mut egui::Ui, text: &str, keys: String, op: TabOp| {
            if menu_item(ui, text, keys) {
                self.tab_op(op);
                ui.close();
            }
        };
        item(
            ui,
            "Close others",
            keys(crate::keymap::Cmd::TabCloseOthers),
            TabOp::CloseOthers(tab),
        );
        item(
            ui,
            "Close to the right",
            String::new(),
            TabOp::CloseRight(tab),
        );
        item(
            ui,
            "Close all unpinned",
            String::new(),
            TabOp::CloseUnpinned(tab),
        );
        ui.separator();
        item(
            ui,
            &format!(
                "{}  Move to new split (right)",
                icon::SQUARE_SPLIT_HORIZONTAL
            ),
            String::new(),
            TabOp::SplitRight(tab),
        );
    }

    /// After a tab button is drawn: the colour bar under the title, the
    /// source colour line over it (consoles of a coloured source), and the
    /// rect for popups.
    pub(super) fn paint_tab_marks(&mut self, tab: Tab, r: &egui::Response) {
        self.tabs.rects.insert(tab, r.rect);
        let p = crate::ui::tokens::active();
        let painter = r
            .ctx
            .layer_painter(r.layer_id)
            .with_clip_rect(r.interact_rect);
        let rect = r.rect;
        if let Some(c) = self.tabs.color(&tab) {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(rect.left() + 4.0, rect.bottom() - 3.0),
                    egui::pos2(rect.right() - 4.0, rect.bottom()),
                ),
                1.0,
                c.color(p),
            );
        }
        if let Some(c) = self.tab_source_color(tab) {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(rect.left() + 6.0, rect.top()),
                    egui::pos2(rect.right() - 6.0, rect.top() + 2.0),
                ),
                1.0,
                c,
            );
        }
    }

    /// The colour of a console's source when the source has one of its
    /// own (a colour picked in its editor, or a group: dev / staging /
    /// prod); none for an ungrouped source left on the default colour.
    pub(super) fn tab_source_color(&self, tab: Tab) -> Option<Color32> {
        let Tab::Console(uid) = tab else {
            return None;
        };
        let ci = self.find_console(uid)?;
        let si = self.console_source(ci)?;
        let ds = &self.sources[si].ds;
        (!ds.color.is_empty() || ds.group != Group::None).then(|| sources::src_color(ds))
    }

    // ---------------------------------------------------- rename / save as

    /// Open the Rename (or Save as) popup of console `uid`.
    pub(super) fn open_name_dlg(&mut self, uid: u64, save_as: bool) {
        let Some(ci) = self.find_console(uid) else {
            return;
        };
        let at = self
            .tabs
            .rects
            .get(&Tab::Console(uid))
            .map(|r| r.left_bottom() + egui::vec2(0.0, 4.0));
        self.tabs.name_dlg = Some(NameDlg {
            uid,
            buf: self.consoles[ci].name.clone(),
            save_as,
            at,
            focus: true,
            error: None,
        });
    }

    /// Rename console `ci`: a file-backed console's `.sql` file is renamed
    /// with it (an existing file of that name is an error).
    pub(super) fn rename_console(&mut self, ci: usize, new: &str) -> Result<(), String> {
        let new = new.trim();
        if new.is_empty() {
            return Err("the name is empty".into());
        }
        if let Some(old) = self.consoles[ci].file.clone() {
            return self.rename_query(&old, new);
        }
        if self
            .consoles
            .iter()
            .enumerate()
            .any(|(i, c)| i != ci && c.name == new)
        {
            return Err(format!("a console named {new} is open"));
        }
        self.consoles[ci].name = new.to_owned();
        Ok(())
    }

    /// ⌘S: write console `ci` to its file now; a console without one asks
    /// for a name (Save as).
    pub(super) fn save_console(&mut self, ci: usize) {
        let Some(file) = self.consoles[ci]
            .file
            .clone()
            .filter(|_| self.queries_dir().is_some())
        else {
            let uid = self.consoles[ci].uid;
            self.open_name_dlg(uid, true);
            return;
        };
        match self.write_console(ci) {
            Ok(None) => self.notify(ToastKind::Success, format!("saved queries/{file}")),
            // Said by `write_console`.
            Ok(Some(_)) => {}
            Err(e) => self.notify(ToastKind::Error, format!("{file} not saved: {e}")),
        }
    }

    /// Save as: console `ci`'s text to `queries/<name>.sql`, which becomes
    /// its file (the old file stays). An existing other file is an error.
    pub(super) fn save_console_as(&mut self, ci: usize, name: &str) -> Result<String, String> {
        let dir = self
            .queries_dir()
            .ok_or("this run has no workspace folder (nothing is saved)")?;
        if name.trim().is_empty() {
            return Err("the name is empty".into());
        }
        let stem = wsp::file_stem(name);
        let file = format!("{stem}.sql");
        if dir.join(&file).exists() && self.consoles[ci].file.as_deref() != Some(&file) {
            return Err(format!("{file} already exists"));
        }
        let c = &mut self.consoles[ci];
        if c.file.as_deref() != Some(&file) {
            c.file = Some(file.clone());
            c.on_disk = None;
            c.no_write = None;
        }
        let file = self.write_console(ci)?.unwrap_or(file);
        self.consoles[ci].name = file.trim_end_matches(".sql").to_owned();
        self.query_scan_at = f64::NEG_INFINITY;
        Ok(file)
    }

    /// The Rename / Save as popup (drawn after the dock).
    pub(super) fn name_dlg_window(&mut self, ctx: &egui::Context) {
        let Some(dlg) = self.tabs.name_dlg.as_mut() else {
            return;
        };
        let mut go: Option<bool> = None;
        let title = if dlg.save_as {
            format!("{}  Save console as", icon::FLOPPY_DISK)
        } else {
            format!("{}  Rename console", icon::PENCIL_SIMPLE)
        };
        let mut win = egui::Window::new(title)
            .id(egui::Id::unique("tab_name_dlg"))
            .fade_in(false)
            .collapsible(false)
            .resizable(false);
        win = match dlg.at {
            Some(at) => win.fixed_pos(at),
            None => win.anchor(egui::Align2::CENTER_TOP, [0.0, 120.0]),
        };
        let save_as = dlg.save_as;
        win.show(ctx, |ui| {
            let p = pal(ui);
            let r = ui.add(
                egui::TextEdit::singleline(&mut dlg.buf)
                    .hint_text(w::hint("console name"))
                    .desired_width(260.0),
            );
            if r.changed() {
                dlg.error = None;
            }
            if let Some(e) = &dlg.error {
                ui.label(RichText::new(e).size(FS_SMALL).color(p.danger));
            }
            if dlg.focus {
                r.request_focus();
                dlg.focus = false;
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                go = Some(true);
            }
            ui.label(
                RichText::new(if save_as {
                    "saved as queries/<name>.sql; the old file stays"
                } else {
                    "renames its queries/<name>.sql file too"
                })
                .size(FS_SMALL)
                .color(p.text_faint),
            );
            ui.add_space(S2);
            ui.horizontal(|ui| {
                let ok = !dlg.buf.trim().is_empty();
                let (glyph, text) = if save_as {
                    (icon::FLOPPY_DISK, "Save")
                } else {
                    (icon::CHECK, "Rename")
                };
                if w::primary_button(ui, ok, glyph, text).clicked() {
                    go = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    go = Some(false);
                }
            });
        });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            go = Some(false);
        }
        match go {
            Some(true) => self.submit_name_dlg(),
            Some(false) => self.tabs.name_dlg = None,
            None => {}
        }
    }

    /// Rename / Save as with what the popup holds. A refusal (a taken or
    /// empty name, a write error) keeps the popup open with the typed name
    /// and the reason under the field.
    pub(super) fn submit_name_dlg(&mut self) {
        let Some(dlg) = self.tabs.name_dlg.take() else {
            return;
        };
        let Some(ci) = self.find_console(dlg.uid) else {
            return;
        };
        let res = if dlg.save_as {
            self.save_console_as(ci, &dlg.buf)
                .map(|f| format!("saved queries/{f}"))
        } else {
            self.rename_console(ci, &dlg.buf)
                .map(|()| format!("renamed to {}", self.consoles[ci].name))
        };
        match res {
            Ok(note) => self.notify(ToastKind::Success, note),
            Err(e) => {
                self.tabs.name_dlg = Some(NameDlg {
                    error: Some(e),
                    focus: true,
                    ..dlg
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{By, Queryable};

    /// Right-click the dock tab whose title has `name`.
    fn tab_menu(h: &Harness<'_, Option<DBreakApp>>, name: &str) {
        h.get(
            By::new()
                .label_contains(name)
                .role(egui::accesskit::Role::Tab),
        )
        .click_secondary();
    }

    fn leaf_tabs(tree: &Tree<Tab>, of: Tab) -> Vec<Tab> {
        let (n, _) = tree.find_tab(&of).expect("tab in the dock");
        tree[n].get_leaf().expect("a leaf").tabs.clone()
    }

    #[test]
    fn pinned_tabs_go_first_and_the_front_tab_stays() {
        let mut d = DockState::new(vec![
            Tab::Console(1),
            Tab::Console(2),
            Tab::Console(3),
            Tab::Console(4),
        ]);
        let tree = d.main_surface_mut();
        tree.set_active_tab(NodeIndex::root(), egui_dock::TabIndex(1))
            .unwrap();
        let pinned = [Tab::Console(3), Tab::Console(4)];
        assert!(sort_pinned(tree, |t| pinned.contains(t)));
        assert_eq!(
            leaf_tabs(tree, Tab::Console(1)),
            [
                Tab::Console(3),
                Tab::Console(4),
                Tab::Console(1),
                Tab::Console(2)
            ]
        );
        let leaf = tree[NodeIndex::root()].get_leaf().unwrap();
        assert_eq!(leaf.tabs[leaf.active.0], Tab::Console(2), "front tab kept");
        // Already in order: nothing moves.
        assert!(!sort_pinned(tree, |t| pinned.contains(t)));
    }

    #[test]
    fn close_ops_skip_pinned_and_fixed_tabs() {
        let d = DockState::new(vec![
            Tab::Console(1),
            Tab::Output,
            Tab::Console(2),
            Tab::Terminal,
            Tab::Console(3),
        ]);
        let tree = d.main_surface();
        let pinned = Tab::Console(1);
        let ok = |t: &Tab| *t != pinned && *t != Tab::Terminal;
        assert_eq!(
            tabs_to_close(tree, TabOp::CloseOthers(Tab::Console(2)), ok),
            [Tab::Output, Tab::Console(3)]
        );
        assert_eq!(
            tabs_to_close(tree, TabOp::CloseRight(Tab::Output), ok),
            [Tab::Console(2), Tab::Console(3)]
        );
        assert_eq!(
            tabs_to_close(tree, TabOp::CloseUnpinned(Tab::Console(2)), ok),
            [Tab::Output, Tab::Console(2), Tab::Console(3)]
        );
        assert!(tabs_to_close(tree, TabOp::SplitRight(Tab::Output), ok).is_empty());
    }

    /// `layout.json` keeps pins and colours under `tabs`; a file without
    /// the key (before X15) or with a broken row still loads.
    #[test]
    fn pins_and_colours_round_trip_through_the_layout_file() {
        let d = shell::default_dock(7);
        let rows = vec![
            SavedTab {
                tab: Tab::Console(7),
                meta: TabMeta {
                    pinned: true,
                    color: Some(TabColor::Orange),
                },
            },
            SavedTab {
                tab: Tab::Output,
                meta: TabMeta {
                    pinned: false,
                    color: Some(TabColor::Blue),
                },
            },
        ];
        let text = shell::layout_json(&d, &sources::SavedTree::default(), &rows)
            .unwrap()
            .replace("\"x\":null", "\"x\":0.0")
            .replace("\"y\":null", "\"y\":0.0");
        assert!(text.contains(r#""color":"orange""#), "{text}");
        assert_eq!(parse_saved_tabs(&text), rows);
        // The dock part reads as before.
        assert!(shell::parse_layout(&text, &[7]).is_some());
        let old = shell::layout_json(&d, &sources::SavedTree::default(), &[]).unwrap();
        let v: serde_json::Value = serde_json::from_str(&old).unwrap();
        assert!(v.get("tabs").is_none(), "no key when nothing to keep");
        assert!(parse_saved_tabs(&old).is_empty());
        let broken = text.replace(r#""color":"orange""#, r#""color":"teal""#);
        assert_eq!(parse_saved_tabs(&broken), rows[1..].to_vec());
        // Restored only for tabs the dock has.
        let mut ui = TabsUi::default();
        let mut more = rows.clone();
        more.push(SavedTab {
            tab: Tab::Console(99),
            meta: TabMeta {
                pinned: true,
                color: None,
            },
        });
        ui.restore(more, d.main_surface());
        assert!(ui.pinned(&Tab::Console(7)));
        assert!(!ui.pinned(&Tab::Console(99)));
        assert_eq!(ui.color(&Tab::Output), Some(TabColor::Blue));
        assert_eq!(ui.saved(d.main_surface()), rows);
    }

    fn app_with_consoles(ctx: &egui::Context, names: &[&str]) -> DBreakApp {
        let mut a = DBreakApp::new_with(ctx, "test".into(), true, false);
        // No Results tab: its title repeats the active console's name.
        a.results_placement = ResultsPlacement::Inline;
        a.consoles[0].name = "first".into();
        for n in names {
            a.push_console((*n).into(), String::new(), String::new());
        }
        a
    }

    fn harness(names: &'static [&'static str]) -> Harness<'static, Option<DBreakApp>> {
        Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            // egui_dock's split handle has no accessible name (not ours).
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| app_with_consoles(ui.ctx(), names));
                    a.shell(ui);
                    a.name_dlg_window(ui.ctx());
                },
                None,
            )
    }

    fn uid_of(h: &Harness<'_, Option<DBreakApp>>, name: &str) -> u64 {
        let a = h.state().as_ref().unwrap();
        a.consoles.iter().find(|c| c.name == name).unwrap().uid
    }

    /// Through real frames: right-click → Pin moves the tab first and hides
    /// its close button; Close others keeps the pinned tab.
    #[test]
    fn the_tab_menu_pins_and_closes_others_around_the_pin() {
        let mut h = harness(&["beta", "gamma"]);
        h.run_steps(3);
        tab_menu(&h, "beta");
        h.run_steps(2);
        h.get_by_label(&format!("{}  Pin", icon::PUSH_PIN)).click();
        h.run_steps(3);
        let beta = uid_of(&h, "beta");
        {
            let a = h.state().as_ref().unwrap();
            assert!(a.tabs.pinned(&Tab::Console(beta)));
            let tabs = leaf_tabs(a.dock.as_ref().unwrap().main_surface(), Tab::Console(beta));
            assert_eq!(tabs[0], Tab::Console(beta), "{tabs:?}");
        }
        tab_menu(&h, "gamma");
        h.run_steps(2);
        h.get_by_label("Close others").click();
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        let names: Vec<&str> = a.consoles.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["beta", "gamma"], "first closed, the pin stays");
        let tabs = leaf_tabs(a.dock.as_ref().unwrap().main_surface(), Tab::Console(beta));
        assert_eq!(tabs.len(), 2, "{tabs:?}");
    }

    /// X15 review R6, through real frames: Close others leaves a console in
    /// a transaction and one with staged grid edits open and says so.
    #[test]
    fn close_others_keeps_tabs_with_unsaved_work() {
        let mut h = harness(&["beta", "gamma", "delta"]);
        h.run_steps(3);
        {
            let a = h.state_mut().as_mut().unwrap();
            let ci = |a: &DBreakApp, n: &str| a.consoles.iter().position(|c| c.name == n).unwrap();
            let b = ci(a, "beta");
            a.consoles[b].in_tx = true;
            let g = ci(a, "gamma");
            let mut t = ResultTab::default();
            t.pending.cells.insert((0, 0), Some("x".into()));
            a.consoles[g].tabs.push(t);
        }
        h.run_steps(2);
        tab_menu(&h, "first");
        h.run_steps(2);
        h.get_by_label("Close others").click();
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        let names: Vec<&str> = a.consoles.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["first", "beta", "gamma"], "delta closed, work kept");
        h.get_by_label_contains("2 tabs kept: open transaction / staged grid edits");
        // The tab strip still has them.
        let tree = a.dock.as_ref().unwrap().main_surface();
        let beta = a.consoles[1].uid;
        assert!(tree.find_tab(&Tab::Console(beta)).is_some());
    }

    /// Colour from the menu; Move to new split puts the tab in its own pane.
    #[test]
    fn the_tab_menu_colours_and_splits_a_tab() {
        let mut h = harness(&["beta"]);
        h.run_steps(3);
        tab_menu(&h, "beta");
        h.run_steps(2);
        h.get_by_label(&format!("{}  Colour", icon::PALETTE))
            .click();
        h.run_steps(2);
        h.get_by_label_contains("Purple").click();
        h.run_steps(2);
        let beta = uid_of(&h, "beta");
        assert_eq!(
            h.state().as_ref().unwrap().tabs.color(&Tab::Console(beta)),
            Some(TabColor::Purple)
        );
        tab_menu(&h, "beta");
        h.run_steps(2);
        h.get_by_label_contains("Move to new split").click();
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        let tree = a.dock.as_ref().unwrap().main_surface();
        assert_eq!(leaf_tabs(tree, Tab::Console(beta)), [Tab::Console(beta)]);
        assert_ne!(
            tree.find_tab(&Tab::Console(beta)).unwrap().0,
            tree.find_tab(&Tab::Console(1)).unwrap().0
        );
        // The colour stays with the tab in its new pane.
        assert_eq!(a.tabs.color(&Tab::Console(beta)), Some(TabColor::Purple));
    }

    fn temp_ws(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dbreak-tabs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("queries")).unwrap();
        dir
    }

    /// Rename… through the popup renames the console's `.sql` file; a name
    /// taken by another file is refused and nothing moves.
    #[test]
    fn renaming_a_console_renames_its_file() {
        let dir = temp_ws("rename");
        let mut h = Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let mut a = DBreakApp::new_with(ui.ctx(), "test".into(), true, false);
                        a.results_placement = ResultsPlacement::Inline;
                        a
                    });
                    a.shell(ui);
                    a.name_dlg_window(ui.ctx());
                },
                None,
            );
        h.run_steps(1);
        {
            let a = h.state_mut().as_mut().unwrap();
            a.ws_dir = Some(dir.clone());
            a.push_console("beta".into(), "select 2;\n".into(), String::new());
        }
        let q = dir.join("queries");
        assert!(q.join("beta.sql").exists());
        h.run_steps(3);
        tab_menu(&h, "beta");
        h.run_steps(2);
        h.get_by_label_contains("Rename…").click();
        h.run_steps(3);
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.event(egui::Event::Text("renamed".into()));
        h.run_steps(1);
        h.key_press(Key::Enter);
        h.run_steps(3);
        let a = h.state_mut().as_mut().unwrap();
        assert!(a.tabs.name_dlg.is_none());
        let ci = a
            .consoles
            .iter()
            .position(|c| c.name == "renamed")
            .expect("renamed");
        assert_eq!(a.consoles[ci].file.as_deref(), Some("renamed.sql"));
        assert!(!q.join("beta.sql").exists());
        assert_eq!(
            std::fs::read_to_string(q.join("renamed.sql")).unwrap(),
            "select 2;\n"
        );
        // A file of that name already there: refused, nothing moved.
        std::fs::write(q.join("taken.sql"), "x").unwrap();
        let err = a.rename_console(ci, "taken").unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert!(q.join("renamed.sql").exists());
        assert_eq!(a.consoles[ci].name, "renamed");
        assert!(a.rename_console(ci, "  ").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A refused rename (the name of another open console) keeps the popup
    /// open with the typed name and says why; a new name then goes through.
    #[test]
    fn a_refused_rename_keeps_the_popup_and_the_typed_name() {
        let ctx = egui::Context::default();
        let mut a = DBreakApp::new_with(&ctx, "test".into(), true, false);
        a.push_console("alpha".into(), String::new(), String::new());
        a.push_console("beta".into(), String::new(), String::new());
        let ci = a.active;
        let uid = a.consoles[ci].uid;
        a.open_name_dlg(uid, false);
        a.tabs.name_dlg.as_mut().unwrap().buf = "alpha".into();
        a.submit_name_dlg();
        let dlg = a.tabs.name_dlg.as_ref().expect("the popup stays open");
        assert_eq!(dlg.buf, "alpha");
        let err = dlg.error.as_deref().expect("the reason");
        assert!(err.contains("alpha"), "{err}");
        assert_eq!(a.consoles[ci].name, "beta");
        a.tabs.name_dlg.as_mut().unwrap().buf = "gamma".into();
        a.submit_name_dlg();
        assert!(a.tabs.name_dlg.is_none());
        assert_eq!(a.consoles[ci].name, "gamma");
    }

    /// Save as writes a new file the console then owns; the old one stays.
    #[test]
    fn save_as_gives_the_console_a_new_file() {
        let dir = temp_ws("saveas");
        let ctx = egui::Context::default();
        let mut a = DBreakApp::new_with(&ctx, "test".into(), true, false);
        a.ws_dir = Some(dir.clone());
        a.push_console("beta".into(), "select 3;\n".into(), String::new());
        let ci = a.active;
        a.consoles[ci].editor = "select 4;\n".into();
        assert_eq!(a.save_console_as(ci, "my report").unwrap(), "my_report.sql");
        let q = dir.join("queries");
        assert_eq!(
            std::fs::read_to_string(q.join("my_report.sql")).unwrap(),
            "select 4;\n"
        );
        assert!(q.join("beta.sql").exists(), "the old file stays");
        assert_eq!(a.consoles[ci].name, "my_report");
        assert!(a.save_console_as(ci, "beta").is_err(), "taken");
        // Without a workspace folder nothing is written.
        a.ws_dir = None;
        assert!(a.save_console_as(ci, "other").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The frame order of the app (start-of-frame keys, the shell, the
    /// global shortcuts, the popup), plus a stand-in terminal grid that
    /// takes the focus when asked (no shell is started).
    fn key_harness(names: &'static [&'static str]) -> Harness<'static, Option<DBreakApp>> {
        Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| app_with_consoles(ui.ctx(), names));
                    let ctx = ui.ctx().clone();
                    a.early_keys(&ctx);
                    a.shell(ui);
                    a.keymap(&ctx);
                    a.name_dlg_window(&ctx);
                    egui::Area::new(egui::Id::unique("fake_term_area")).show(&ctx, |ui| {
                        let (_, r) = ui.allocate_exact_size(egui::vec2(4.0, 4.0), Sense::click());
                        a.term.grid_id = Some(r.id);
                    });
                },
                None,
            )
    }

    fn front(h: &Harness<'_, Option<DBreakApp>>) -> Option<Tab> {
        h.state().as_ref().unwrap().front_tab()
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab walk the tabs of the focused pane, even
    /// with the keyboard in a console editor (which would type a tab).
    #[test]
    fn ctrl_tab_walks_the_tabs_without_typing_a_tab() {
        let mut h = key_harness(&["beta"]);
        h.run_steps(3);
        let beta = uid_of(&h, "beta");
        let text = h.state().as_ref().unwrap().consoles[1].editor.clone();
        h.state()
            .as_ref()
            .unwrap()
            .ctx
            .memory_mut(|m| m.request_focus(editor::editor_id(beta)));
        h.run_steps(2);
        // The pane of the focused editor is the one the keys act on.
        assert_eq!(front(&h), Some(Tab::Console(beta)));
        h.key_press_modifiers(Modifiers::CTRL, Key::Tab);
        h.run_steps(2);
        let next = front(&h).unwrap();
        assert_ne!(next, Tab::Console(beta));
        h.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab);
        h.run_steps(2);
        assert_eq!(front(&h), Some(Tab::Console(beta)));
        let a = h.state().as_ref().unwrap();
        assert_eq!(a.consoles[1].editor, text, "no tab typed");
        assert_eq!(a.consoles[a.active].uid, beta);
    }

    /// ⌘S writes the console's file now; ⌘⇧S and F2 open the name popup
    /// (Save as / Rename); a console without a file asks for a name.
    #[test]
    fn save_and_rename_shortcuts() {
        let dir = temp_ws("keys");
        let mut h = key_harness(&[]);
        h.run_steps(1);
        {
            let a = h.state_mut().as_mut().unwrap();
            a.ws_dir = Some(dir.clone());
            a.push_console("beta".into(), "select 1;\n".into(), String::new());
            let ci = a.active;
            a.consoles[ci].editor = "select 42;\n".into();
        }
        h.run_steps(2);
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        h.run_steps(2);
        assert_eq!(
            std::fs::read_to_string(dir.join("queries/beta.sql")).unwrap(),
            "select 42;\n"
        );
        let saved = {
            let a = h.state().as_ref().unwrap();
            a.consoles[a.active].saved_text.clone()
        };
        assert_eq!(saved, "select 42;\n");
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::S);
        h.run_steps(2);
        assert!(
            h.state()
                .as_ref()
                .unwrap()
                .tabs
                .name_dlg
                .as_ref()
                .is_some_and(|d| d.save_as)
        );
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert!(h.state().as_ref().unwrap().tabs.name_dlg.is_none());
        h.key_press(Key::F2);
        h.run_steps(2);
        let beta = uid_of(&h, "beta");
        assert!(
            h.state()
                .as_ref()
                .unwrap()
                .tabs
                .name_dlg
                .as_ref()
                .is_some_and(|d| !d.save_as && d.uid == beta && d.buf == "beta")
        );
        h.key_press(Key::Escape);
        h.run_steps(2);
        // No workspace folder: ⌘S asks for a name instead.
        h.state_mut().as_mut().unwrap().ws_dir = None;
        h.state_mut().as_mut().unwrap().consoles[0].file = None;
        h.state_mut().as_mut().unwrap().active = 0;
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        h.run_steps(2);
        assert!(
            h.state()
                .as_ref()
                .unwrap()
                .tabs
                .name_dlg
                .as_ref()
                .is_some_and(|d| d.save_as)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Ctrl+`: shows and focuses the Terminal tab; with the terminal
    /// focused it folds the tool window away.
    #[test]
    fn ctrl_backtick_shows_then_hides_the_terminal() {
        let mut h = key_harness(&[]);
        h.run_steps(3);
        let tool_front = |h: &Harness<'_, Option<DBreakApp>>| {
            let a = h.state().as_ref().unwrap();
            let tree = a.dock.as_ref().unwrap().main_surface();
            let n = tree.find_tab(&Tab::Terminal).unwrap().0;
            let leaf = tree[n].get_leaf().unwrap();
            (leaf.tabs[leaf.active.0], leaf.collapsed)
        };
        assert_ne!(tool_front(&h).0, Tab::Terminal);
        h.key_press_modifiers(Modifiers::CTRL, Key::Backtick);
        h.run_steps(2);
        assert_eq!(tool_front(&h), (Tab::Terminal, false));
        assert!(h.state().as_ref().unwrap().term.focus_req);
        // The (stand-in) grid has the keyboard focus: the key hides it.
        let id = h.state().as_ref().unwrap().term.grid_id.unwrap();
        h.state()
            .as_ref()
            .unwrap()
            .ctx
            .memory_mut(|m| m.request_focus(id));
        h.run_steps(2);
        h.key_press_modifiers(Modifiers::CTRL, Key::Backtick);
        h.run_steps(2);
        assert_eq!(tool_front(&h), (Tab::Terminal, true));
        assert!(!h.state().as_ref().unwrap().ctx.memory(|m| m.has_focus(id)));
    }

    /// Pin and Close others from the keyboard act on the tab in front.
    #[test]
    fn pin_and_close_others_commands_act_on_the_front_tab() {
        let mut h = Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a =
                        app.get_or_insert_with(|| app_with_consoles(ui.ctx(), &["beta", "gamma"]));
                    a.shell(ui);
                },
                None,
            );
        h.run_steps(3);
        h.get(
            By::new()
                .label_contains("gamma")
                .role(egui::accesskit::Role::Tab),
        )
        .click();
        h.run_steps(2);
        let gamma = uid_of(&h, "gamma");
        let ctx = h.ctx.clone();
        {
            let a = h.state_mut().as_mut().unwrap();
            a.run_action(&ctx, shell::Action::PinTab);
            assert!(a.tabs.pinned(&Tab::Console(gamma)));
            a.run_action(&ctx, shell::Action::CloseOtherTabs);
        }
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        let names: Vec<&str> = a.consoles.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["gamma"]);
    }

    /// Every X15 command is in the command palette with its chord.
    #[test]
    fn the_palette_lists_the_new_commands() {
        use crate::keymap::Cmd;
        let ctx = egui::Context::default();
        let a = DBreakApp::new_with(&ctx, "test".into(), true, false);
        let entries = a.palette_entries();
        for c in [
            Cmd::ExplorerToggle,
            Cmd::ConsoleSave,
            Cmd::ConsoleSaveAs,
            Cmd::TerminalToggle,
            Cmd::TabRename,
            Cmd::TabPin,
            Cmd::TabCloseOthers,
            Cmd::TabNext,
            Cmd::TabPrev,
            Cmd::WorkspaceSwitch,
        ] {
            let label = crate::keymap::palette_label(c);
            let hits: Vec<_> = entries.iter().filter(|(i, _)| i.label == label).collect();
            assert_eq!(hits.len(), 1, "{label}");
            assert_eq!(hits[0].0.keys, crate::keymap::label(&ctx, c), "{label}");
        }
    }

    /// Review R9: a workspace opened at start (`new_in` on its folder, as
    /// `App::new` does) brings back the tabs' pins and colours from
    /// `layout.json` and the custom UI font file from `settings.json`, both
    /// in effect after the first frame.
    #[test]
    fn a_workspace_brings_back_tab_pins_and_a_custom_font_at_start() {
        let dir = temp_ws("start");
        let font = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/Inter-Regular.ttf"
        );
        let rows = vec![
            SavedTab {
                tab: Tab::Console(1),
                meta: TabMeta {
                    pinned: true,
                    color: Some(TabColor::Orange),
                },
            },
            SavedTab {
                tab: Tab::Output,
                meta: TabMeta {
                    pinned: false,
                    color: Some(TabColor::Blue),
                },
            },
        ];
        // A dock never drawn has no rects yet (`null`); a saved one has.
        let layout = shell::layout_json(&shell::default_dock(1), &Default::default(), &rows)
            .unwrap()
            .replace("\"x\":null", "\"x\":0.0")
            .replace("\"y\":null", "\"y\":0.0");
        std::fs::write(dir.join("layout.json"), layout).unwrap();
        let mut s = Settings::default();
        s.appearance.ui_face = crate::ui::fonts::UiFace::Custom;
        s.font_files.ui = font.to_owned();
        dbreak_config::settings::save(&dir, &s);

        let ws = dir.clone();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            .with_accessibility_check(false)
            .build_eframe(move |cc| {
                DBreakApp::new_in(&cc.egui_ctx, "test".into(), true, false, Some(ws.clone()))
            });
        h.step();
        let a = h.state();
        assert_eq!(a.ws_dir.as_deref(), Some(dir.as_path()));
        assert!(a.tabs.pinned(&Tab::Console(1)));
        assert_eq!(a.tabs.color(&Tab::Console(1)), Some(TabColor::Orange));
        assert!(!a.tabs.pinned(&Tab::Output));
        assert_eq!(a.tabs.color(&Tab::Output), Some(TabColor::Blue));
        assert_eq!(
            a.themes.appearance.ui_face,
            crate::ui::fonts::UiFace::Custom
        );
        assert!(a.themes.font_errors.iter().all(Option::is_none));
        let lines: Vec<&str> = a.log.iter().map(|l| l.text.as_str()).collect();
        assert!(!lines.iter().any(|l| l.contains("UI font")), "{lines:#?}");
        let (ui_file, mono_file) = crate::ui::fonts::installed_files(&h.ctx);
        assert_eq!(ui_file.as_deref(), Some(font));
        assert_eq!(mono_file, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Opening a table from the explorer adds a table tab only: its hidden
    /// host console gets no tab and no file and goes with its last table;
    /// asking for the source's console later shows it.
    #[test]
    fn an_explorer_table_opens_without_a_console_tab() {
        let mut h = harness(&[]);
        h.run_steps(2);
        let si = {
            let a = h.state_mut().as_mut().unwrap();
            let ds = DataSource {
                id: "lite".into(),
                name: "lite".into(),
                kind: crate::workspace::Kind::Sqlite,
                path: ":memory:".into(),
                ..Default::default()
            };
            a.sources.push(SourceState::new(ds, false, &a.ctx.clone()));
            a.sources.len() - 1
        };
        let host_of = |h: &Harness<'_, Option<DBreakApp>>| {
            let a = h.state().as_ref().unwrap();
            a.consoles
                .iter()
                .find(|c| c.source == "lite")
                .map(|c| (c.uid, c.table_host, c.file.clone()))
        };
        let table = h
            .state_mut()
            .as_mut()
            .unwrap()
            .open_table_of(si, "main", "t", false);
        h.run_steps(3);
        let (host, hidden, file) = host_of(&h).expect("a console holds the table");
        assert!(hidden && file.is_none(), "a hidden host without a file");
        {
            let a = h.state().as_ref().unwrap();
            let tree = a.dock.as_ref().unwrap().main_surface();
            assert!(tree.find_tab(&Tab::Table(table.unwrap())).is_some());
            assert!(
                tree.find_tab(&Tab::Console(host)).is_none(),
                "no console tab"
            );
        }
        // Closing the table closes its host.
        let a = h.state_mut().as_mut().unwrap();
        a.on_tab_close(Tab::Table(table.unwrap()));
        h.run_steps(2);
        assert!(host_of(&h).is_none(), "the host went with its last table");
        // A command that needs the source's console shows the host.
        let a = h.state_mut().as_mut().unwrap();
        a.open_table_of(si, "main", "t", false);
        let ci = a.console_for_source(si);
        let uid = a.consoles[ci].uid;
        assert!(!a.consoles[ci].table_host);
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        assert!(
            a.dock
                .as_ref()
                .unwrap()
                .main_surface()
                .find_tab(&Tab::Console(uid))
                .is_some()
        );
    }
}
