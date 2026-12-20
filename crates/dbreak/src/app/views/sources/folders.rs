//! X18: folders of data sources in the explorer, and dragging saved
//! sources (and folders) to reorder them. The pure rules live in
//! [`super::order`]; this file draws the folder rows, the drop indicator,
//! the New folder / Rename window and applies the moves to `sources` and
//! `folders` (written to workspace.toml with the next save).

use super::order::{self, Dragged, DropRow, Mark, Order, Slot, Target};
use super::*;

/// The New folder… / Rename folder… window.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::app) struct FolderDlg {
    /// Rename this folder (`None` = a new one).
    pub rename: Option<String>,
    pub buf: String,
    pub error: Option<&'static str>,
    pub focus: bool,
    /// A new folder from a source's "Move to folder ▸ New folder…": the
    /// source moves into it.
    pub then_move: Option<String>,
}

impl FolderDlg {
    pub fn new_folder(then_move: Option<String>) -> Self {
        Self {
            rename: None,
            buf: String::new(),
            error: None,
            focus: true,
            then_move,
        }
    }

    pub fn rename(name: &str) -> Self {
        Self {
            rename: Some(name.to_owned()),
            buf: name.to_owned(),
            error: None,
            focus: true,
            then_move: None,
        }
    }
}

/// Where the rows that take a drop were drawn last frame (egui temp
/// data: the tree's rect and the rows), for the `explorer-folders` demo.
#[cfg(feature = "demo")]
pub(in crate::app) fn drops_id() -> egui::Id {
    egui::Id::unique("explorer.drops")
}

/// A source the user may drag and put in a folder: a saved one at the
/// root of the tree (not an env / demo source, not a database of a
/// server source).
pub(super) fn movable(s: &SourceState) -> bool {
    s.saved && s.parent.is_none()
}

impl DBreakApp {
    /// The order of the saved root sources and the folders, for [`order`].
    pub(in crate::app) fn order_model(&self) -> Order {
        Order {
            slots: self
                .sources
                .iter()
                .filter(|s| movable(s))
                .map(|s| Slot {
                    id: s.ds.id.clone(),
                    folder: s.ds.folder.clone(),
                })
                .collect(),
            folders: self.folders.clone(),
        }
    }

    /// Put `o` into effect: folders, each source's folder, and the order of
    /// the saved root sources (every other source keeps its index).
    pub(in crate::app) fn apply_order(&mut self, o: Order) {
        for slot in &o.slots {
            if let Some(si) = self.src_index(&slot.id) {
                self.sources[si].ds.folder.clone_from(&slot.folder);
            }
        }
        let ids: Vec<String> = o.slots.iter().map(|s| s.id.clone()).collect();
        let all = std::mem::take(&mut self.sources);
        self.sources = order::reorder(all, movable, |s| s.ds.id.as_str(), &ids);
        self.folders = o.folders;
    }

    /// The folder source `s` is drawn in (`None` = the root).
    fn folder_of_source<'a>(&'a self, s: &'a SourceState) -> Option<&'a str> {
        s.ds.folder
            .as_deref()
            .filter(|f| movable(s) && self.folders.iter().any(|x| x == f))
    }

    /// The roots of the tree: the folders (each with its sources), then
    /// the sources outside any folder.
    pub(super) fn root_nodes(&self, ui: &mut egui::Ui, out: &mut TreeOut, filter: &str) {
        for f in &self.folders {
            self.folder_node(ui, out, f, filter);
        }
        for si in 0..self.sources.len() {
            let s = &self.sources[si];
            // X12: databases of a server source sit under it.
            if s.parent.is_none() && self.folder_of_source(s).is_none() {
                self.source_node(ui, out, si, filter, 0);
            }
        }
    }

    /// A folder row and, when open, its sources.
    fn folder_node(&self, ui: &mut egui::Ui, out: &mut TreeOut, name: &str, filter: &str) {
        let p = pal(ui);
        let key = NodeKey::SourceFolder(name.to_owned());
        let open = self.tree.is_open(&key, true);
        let members: Vec<usize> = (0..self.sources.len())
            .filter(|&si| self.folder_of_source(&self.sources[si]) == Some(name))
            .collect();
        let r = self.tree_row_w(
            ui,
            out,
            &key,
            0,
            Expand::Node(open),
            Some(Dragged::Folder(name.to_owned())),
            |ui| {
                ui.label(
                    RichText::new(if open {
                        icon::FOLDER_OPEN
                    } else {
                        icon::FOLDER
                    })
                    .color(p.text_dim),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(name)
                            .family(crate::ui::tokens::semibold())
                            .color(p.text_dim),
                    )
                    .truncate(),
                );
                ui.label(
                    RichText::new(members.len().to_string())
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
                None
            },
        );
        out.drops.push((
            r.rect.top(),
            r.rect.bottom(),
            DropRow::Folder(name.to_owned()),
        ));
        let r = r.on_hover_text(format!(
            "folder · {} source(s)\ndrag sources in or out · right-click: rename, delete",
            members.len()
        ));
        if r.double_clicked() {
            out.acts.push(ExplorerAct::SetOpen(key.clone(), !open));
        }
        menus::menu_on(&r, false, |ui| self.folder_menu(ui, name, &mut out.acts));
        if !open {
            return;
        }
        if members.is_empty() {
            self.tree_note(ui, 1, |ui| {
                ui.label(
                    RichText::new("empty: drag a source here")
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
            });
        }
        for si in members {
            self.source_node(ui, out, si, filter, 1);
        }
    }

    /// Right-click on a folder row.
    fn folder_menu(&self, ui: &mut egui::Ui, name: &str, acts: &mut Vec<ExplorerAct>) {
        if ui
            .button(format!("{}  Rename…", icon::PENCIL_SIMPLE))
            .clicked()
        {
            ui.close();
            acts.push(ExplorerAct::RenameFolder(name.to_owned()));
        }
        if ui
            .button(format!("{}  New folder…", icon::FOLDER_PLUS))
            .clicked()
        {
            ui.close();
            acts.push(ExplorerAct::NewFolder(None));
        }
        ui.separator();
        if ui
            .button(format!("{}  Delete folder", icon::FOLDER_MINUS))
            .on_hover_text("its sources move back to the root; no source is deleted")
            .clicked()
        {
            ui.close();
            acts.push(ExplorerAct::DeleteFolder(name.to_owned()));
        }
    }

    /// "Move to folder ▸" of a saved source's menu (and Move up / down).
    pub(in crate::app) fn move_to_folder_menu(
        &self,
        ui: &mut egui::Ui,
        si: usize,
        acts: &mut Vec<ExplorerAct>,
    ) {
        let s = &self.sources[si];
        if !movable(s) {
            return;
        }
        let id = s.ds.id.clone();
        let here = self.folder_of_source(s).map(str::to_owned);
        ui.menu_button(format!("{}  Move to folder", icon::FOLDER_SIMPLE), |ui| {
            for f in &self.folders {
                let on = here.as_deref() == Some(f.as_str());
                if ui
                    .add_enabled(!on, egui::Button::new(format!("{}  {f}", icon::FOLDER)))
                    .clicked()
                {
                    ui.close();
                    acts.push(ExplorerAct::MoveSource(id.clone(), Target::Into(f.clone())));
                }
            }
            if here.is_some()
                && ui
                    .button(format!("{}  Out of the folder", icon::ARROW_LINE_LEFT))
                    .clicked()
            {
                ui.close();
                acts.push(ExplorerAct::MoveSource(id.clone(), Target::RootEnd));
            }
            if !self.folders.is_empty() {
                ui.separator();
            }
            if ui
                .button(format!("{}  New folder…", icon::FOLDER_PLUS))
                .clicked()
            {
                ui.close();
                acts.push(ExplorerAct::NewFolder(Some(id.clone())));
            }
        });
        let up = crate::keymap::label(ui.ctx(), crate::keymap::Cmd::ExplorerMoveUp);
        let down = crate::keymap::label(ui.ctx(), crate::keymap::Cmd::ExplorerMoveDown);
        if ui
            .add(egui::Button::new(format!("{}  Move up", icon::ARROW_UP)).shortcut_text(up))
            .clicked()
        {
            ui.close();
            acts.push(ExplorerAct::MoveStep(id.clone(), true));
        }
        if ui
            .add(egui::Button::new(format!("{}  Move down", icon::ARROW_DOWN)).shortcut_text(down))
            .clicked()
        {
            ui.close();
            acts.push(ExplorerAct::MoveStep(id, false));
        }
    }

    /// While a source or folder is dragged over the tree (`area`): the drop
    /// indicator, and on release the move.
    pub(super) fn drop_zone(
        &self,
        ui: &egui::Ui,
        area: egui::Rect,
        drops: &[(f32, f32, DropRow)],
        acts: &mut Vec<ExplorerAct>,
    ) {
        let ctx = ui.ctx();
        let Some(what) = egui::DragAndDrop::payload::<Dragged>(ctx) else {
            return;
        };
        let Some(pos) = ctx.input(|i| i.pointer.latest_pos()) else {
            return;
        };
        if !area.contains(pos) {
            return;
        }
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        let p = pal(ui);
        // What is carried, beside the pointer.
        let (glyph, name) = match &*what {
            Dragged::Source(id) => (
                icon::DATABASE,
                self.src_index(id)
                    .map_or(id.as_str(), |si| self.sources[si].ds.name.as_str()),
            ),
            Dragged::Folder(f) => (icon::FOLDER, f.as_str()),
        };
        let ghost = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::unique("explorer.drag_ghost"),
        ));
        let galley = ghost.layout_no_wrap(
            format!("{glyph}  {name}"),
            FontId::new(FS_SMALL, crate::ui::tokens::semibold()),
            p.text,
        );
        let at = pos + egui::vec2(14.0, 6.0);
        let bg = egui::Rect::from_min_size(at, galley.size() + egui::vec2(2.0 * S1, 4.0));
        ghost.rect(
            bg,
            CornerRadius::same(crate::ui::tokens::RADIUS),
            p.surface2,
            egui::Stroke::new(1.0, p.accent_text),
            egui::StrokeKind::Inside,
        );
        ghost.galley(at + egui::vec2(S1, 2.0), galley, p.text);
        let Some((target, mark)) = order::target_at(drops, pos.y, &what) else {
            return;
        };
        let painter = ui.painter_at(area);
        let stroke = egui::Stroke::new(2.0, p.accent_text);
        let line = |y: f32| {
            painter.line_segment(
                [
                    egui::pos2(area.left() + S1, y),
                    egui::pos2(area.right() - S1, y),
                ],
                stroke,
            );
            painter.circle_filled(egui::pos2(area.left() + S1, y), 3.0, p.accent_text);
        };
        match mark {
            Mark::Above(i) => line(drops[i].0),
            Mark::Below(i) => line(drops[i].1),
            Mark::End => line(drops.last().map_or(area.top(), |d| d.1) + 1.0),
            Mark::Box(i) => {
                let r = egui::Rect::from_x_y_ranges(
                    area.left() + 1.0..=area.right() - 1.0,
                    drops[i].0..=drops[i].1,
                );
                painter.rect_stroke(
                    r,
                    CornerRadius::same(crate::ui::tokens::RADIUS),
                    stroke,
                    egui::StrokeKind::Inside,
                );
            }
        }
        if ctx.input(|i| i.pointer.any_released()) {
            egui::DragAndDrop::clear_payload(ctx);
            acts.push(match &*what {
                Dragged::Source(id) => ExplorerAct::MoveSource(id.clone(), target),
                Dragged::Folder(f) => ExplorerAct::MoveFolder(f.clone(), target),
            });
        }
    }

    /// Run a folder / order act (after the tree's other acts: indices
    /// change here).
    pub(super) fn folder_act(&mut self, act: ExplorerAct) {
        let mut o = self.order_model();
        let changed = match &act {
            ExplorerAct::MoveSource(id, to) => o.move_source(id, to),
            ExplorerAct::MoveFolder(f, to) => o.move_folder(f, to),
            ExplorerAct::MoveStep(id, up) => o.step(id, *up),
            ExplorerAct::DeleteFolder(f) => {
                let n = o.delete_folder(f);
                self.log(
                    format!("folder {f} deleted; {n} source(s) back at the root"),
                    false,
                );
                true
            }
            ExplorerAct::NewFolder(then_move) => {
                self.dialogs.folder_dlg = Some(FolderDlg::new_folder(then_move.clone()));
                false
            }
            ExplorerAct::RenameFolder(f) => {
                self.dialogs.folder_dlg = Some(FolderDlg::rename(f));
                false
            }
            _ => false,
        };
        if !changed {
            return;
        }
        // A source dropped into a closed folder: open it, keep it selected.
        if let ExplorerAct::MoveSource(id, Target::Into(f)) = &act {
            self.tree.set_open(NodeKey::SourceFolder(f.clone()), true);
            self.tree.sel = Some(NodeKey::Source(id.clone()));
        }
        if let ExplorerAct::MoveStep(id, _) = &act {
            self.tree
                .select_and_show(NodeKey::Source(id.clone()), false);
        }
        self.apply_order(o);
    }

    /// The New folder… / Rename folder… window.
    pub(in crate::app) fn folder_dlg_window(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.dialogs.folder_dlg.clone() else {
            return;
        };
        let mut go: Option<bool> = None;
        let title = match &dlg.rename {
            Some(_) => format!("{}  Rename folder", icon::PENCIL_SIMPLE),
            None => format!("{}  New folder", icon::FOLDER_PLUS),
        };
        egui::Window::new(title)
            .id(egui::Id::unique("source_folder_dlg"))
            .fade_in(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 120.0])
            .show(ctx, |ui| {
                let p = pal(ui);
                let r = ui.add(
                    egui::TextEdit::singleline(&mut dlg.buf)
                        .hint_text(w::hint("folder name, e.g. Client A"))
                        .desired_width(260.0),
                );
                if r.changed() {
                    dlg.error = None;
                }
                if dlg.focus {
                    r.request_focus();
                    dlg.focus = false;
                }
                if let Some(e) = dlg.error {
                    ui.label(RichText::new(e).size(FS_SMALL).color(p.danger));
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    go = Some(true);
                }
                ui.label(
                    RichText::new("folders group saved data sources in the explorer")
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
                ui.add_space(S2);
                ui.horizontal(|ui| {
                    let ok = !dlg.buf.trim().is_empty();
                    let text = if dlg.rename.is_some() {
                        "Rename"
                    } else {
                        "Create"
                    };
                    if w::primary_button(ui, ok, icon::CHECK, text).clicked() {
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
            Some(false) => self.dialogs.folder_dlg = None,
            Some(true) => {
                let mut o = self.order_model();
                let res = match &dlg.rename {
                    Some(old) => o.rename_folder(old, &dlg.buf).map(|()| {
                        let new = dlg.buf.trim().to_owned();
                        // The folder keeps its open state under the new name.
                        let was = self.tree.is_open(&NodeKey::SourceFolder(old.clone()), true);
                        self.tree.set_open(NodeKey::SourceFolder(new.clone()), was);
                        new
                    }),
                    None => o.new_folder(&dlg.buf),
                };
                match res {
                    Ok(name) => {
                        if let Some(id) = &dlg.then_move {
                            o.move_source(id, &Target::Into(name));
                        }
                        self.apply_order(o);
                        self.dialogs.folder_dlg = None;
                    }
                    Err(e) => {
                        dlg.error = Some(e);
                        self.dialogs.folder_dlg = Some(dlg);
                    }
                }
            }
            None => self.dialogs.folder_dlg = Some(dlg),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    /// Three saved sources (closed, not connected), an env source and an
    /// empty folder "Client A".
    fn harness() -> Harness<'static, Option<DBreakApp>> {
        Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            .with_step_dt(1.0 / 60.0)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let ctx = ui.ctx().clone();
                        let mut a = DBreakApp::new_with(&ctx, "test".into(), true, false);
                        a.side = Some(SideView::Explorer);
                        a.sources.clear();
                        let env = DataSource {
                            id: "env".into(),
                            name: "envsrc".into(),
                            ..Default::default()
                        };
                        let mut e = SourceState::new(env, false, &ctx);
                        e.failed = Some("not here".into());
                        a.sources.push(e);
                        for name in ["alpha", "bravo", "charlie"] {
                            let ds = DataSource {
                                id: name.into(),
                                name: name.into(),
                                ..Default::default()
                            };
                            a.sources.push(SourceState::new(ds, true, &ctx));
                        }
                        a.folders = vec!["Client A".into()];
                        a
                    });
                    a.shell(ui);
                    a.folder_dlg_window(ui.ctx());
                },
                None,
            )
    }

    fn drag(h: &mut Harness<'_, Option<DBreakApp>>, from: egui::Pos2, to: egui::Pos2) {
        h.hover_at(from);
        h.run_steps(1);
        h.drag_at(from);
        h.run_steps(1);
        for k in 1..=4 {
            h.hover_at(from + (to - from) * (k as f32 / 4.0));
            h.run_steps(1);
        }
        h.drop_at(to);
        h.run_steps(3);
    }

    fn order_of(h: &Harness<'_, Option<DBreakApp>>) -> Vec<(String, Option<String>)> {
        h.state()
            .as_ref()
            .unwrap()
            .sources
            .iter()
            .map(|s| (s.ds.id.clone(), s.ds.folder.clone()))
            .collect()
    }

    /// Through real frames: charlie dragged onto the folder goes into it;
    /// alpha dragged onto the lower half of bravo lands after it; both are
    /// in workspace.toml; the env source never moves.
    #[test]
    fn dragging_a_source_into_a_folder_and_below_another() {
        let mut h = harness();
        h.run_steps(4);
        let folder = h.get_by_label("Client A").rect().center();
        let charlie = h.get_by_label("charlie").rect().center();
        drag(&mut h, charlie, folder);
        assert_eq!(
            order_of(&h)[3],
            ("charlie".to_owned(), Some("Client A".to_owned()))
        );
        // charlie is drawn under the folder now (the folder is open).
        assert!(h.get_by_label("charlie").rect().top() > h.get_by_label("Client A").rect().top());
        assert!(h.get_by_label("charlie").rect().top() < h.get_by_label("alpha").rect().top());
        let alpha = h.get_by_label("alpha").rect().center();
        let bravo = h.get_by_label("bravo").rect();
        drag(
            &mut h,
            alpha,
            egui::pos2(bravo.center().x, bravo.bottom() - 3.0),
        );
        let ids: Vec<String> = order_of(&h).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, ["env", "bravo", "alpha", "charlie"]);
        let text = h.state().as_ref().unwrap().workspace_file().to_toml();
        assert!(text.contains("folders = [\"Client A\"]"), "{text}");
        assert!(text.contains("folder = \"Client A\""), "{text}");
        assert!(text.find("\"bravo\"") < text.find("\"alpha\""), "{text}");
        // The env source is no drag source: nothing moves.
        let env = h.get_by_label("envsrc").rect().center();
        let bravo = h.get_by_label("bravo").rect().center();
        drag(&mut h, env, bravo);
        let again: Vec<String> = order_of(&h).into_iter().map(|(id, _)| id).collect();
        assert_eq!(again, ids);
    }

    /// The keyboard: alt+shift+↑ moves the selected source up; Delete
    /// folder puts its sources back at the root and keeps them.
    #[test]
    fn move_up_by_keyboard_and_delete_a_folder() {
        let mut h = harness();
        h.run_steps(3);
        h.get_by_label("charlie").click();
        h.run_steps(2);
        h.key_press_modifiers(Modifiers::ALT | Modifiers::SHIFT, Key::ArrowUp);
        h.run_steps(3);
        let ids: Vec<String> = order_of(&h).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, ["env", "alpha", "charlie", "bravo"]);
        let a = h.state_mut().as_mut().unwrap();
        a.folder_act(ExplorerAct::MoveSource(
            "bravo".into(),
            Target::Into("Client A".into()),
        ));
        a.folder_act(ExplorerAct::DeleteFolder("Client A".into()));
        assert!(a.folders.is_empty());
        assert_eq!(a.sources.len(), 4, "no source deleted");
        assert!(a.sources.iter().all(|s| s.ds.folder.is_none()));
    }

    /// New folder… from a source's menu path: the window creates the
    /// folder and moves the source in; a taken name is refused.
    #[test]
    fn the_new_folder_window_creates_and_moves() {
        let mut h = harness();
        h.run_steps(2);
        h.state_mut()
            .as_mut()
            .unwrap()
            .folder_act(ExplorerAct::NewFolder(Some("bravo".into())));
        h.run_steps(2);
        h.state_mut()
            .as_mut()
            .unwrap()
            .dialogs
            .folder_dlg
            .as_mut()
            .unwrap()
            .buf = "Client A".into();
        h.run_steps(1);
        h.get_by_label_contains("Create").click();
        h.run_steps(2);
        h.get_by_label("a folder with this name exists");
        let a = h.state_mut().as_mut().unwrap();
        a.dialogs.folder_dlg.as_mut().unwrap().buf = "side project".into();
        h.run_steps(1);
        h.get_by_label_contains("Create").click();
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        assert!(a.dialogs.folder_dlg.is_none());
        assert_eq!(a.folders, ["Client A", "side project"]);
        let b = &a.sources[a.src_index("bravo").unwrap()];
        assert_eq!(b.ds.folder.as_deref(), Some("side project"));
    }
}
