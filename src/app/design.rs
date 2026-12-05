//! W3a: Design mode of the ERD tab. The diagram becomes an editor of a
//! [`Design`] document: `+ Table` places a card, the side pane edits the
//! selected table (name, columns, types, keys, indexes) or FK, dragging a
//! column's edge dot onto another column makes a foreign key. Every edit is
//! diffed against the live schema of the data source; the Pending DDL pane
//! shows the statements for its dialect with Apply (confirmation + prod
//! guard, one transaction where the engine allows), Copy DDL and Save as
//! .sql. Undo / redo (⌘Z / ⇧⌘Z) over the document; autosave to
//! `<workspace>/erd/<name>.design.json`.

use egui::{Frame, KeyboardShortcut, Margin, Pos2, Rect, RichText, vec2};

use super::*;
use crate::erd::canvas::Mode;
use crate::erd::ddl_gen::{self, Statement};
use crate::erd::design::{Change, DTable, Design, FkAction, PType, diff};
use crate::erd::geom::{self as eg, Shown};
use crate::ui::tokens::semibold;

/// Undo steps kept per design.
const UNDO_DEPTH: usize = 200;

pub(super) struct DesignState {
    pub doc: Design,
    undo: Vec<Design>,
    redo: Vec<Design>,
    /// Selected FK: (table id, fk id). A selected table is the canvas selection.
    pub sel_fk: Option<(u32, u32)>,
    /// `+ Table` is armed: the next click on the canvas places a card.
    pub placing: bool,
    /// The live schema (as a design) the diff compares against, and what it
    /// was built from: (schema_gen, schema, engine).
    current: Design,
    current_key: Option<(u64, String, crate::driver::Engine)>,
    pub changes: Vec<Change>,
    pub stmts: Vec<Statement>,
    /// (rev, current key) the statements were made for.
    stmts_for: Option<(u64, (u64, String, crate::driver::Engine))>,
    /// Bumped on every change of `doc`.
    rev: u64,
    /// The widget whose edits are being coalesced into one undo step.
    last_edit: Option<egui::Id>,
    drag_seq: u64,
    saved_rev: u64,
    /// Last change time (autosave waits a little).
    changed_at: f64,
    /// Request id of a running Apply.
    pub applying: Option<u64>,
    pub error: Option<String>,
    /// A new FK just made by dragging: small popup at this screen point.
    fk_popup: Option<(u32, u32, Pos2)>,
    /// Model + card rects of this frame (indexed like `doc.tables`).
    model: crate::erd::model::Model,
    rects: Vec<Rect>,
    pub frames: u32,
}

impl DesignState {
    pub fn new(doc: Design) -> Self {
        Self {
            doc,
            undo: Vec::new(),
            redo: Vec::new(),
            sel_fk: None,
            placing: false,
            current: Design::new("", crate::driver::Engine::Postgres, ""),
            current_key: None,
            changes: Vec::new(),
            stmts: Vec::new(),
            stmts_for: None,
            rev: 1,
            last_edit: None,
            drag_seq: 0,
            saved_rev: 1,
            changed_at: 0.0,
            applying: None,
            error: None,
            fk_popup: None,
            model: Default::default(),
            rects: Vec::new(),
            frames: 0,
        }
    }

    fn push_undo(&mut self, before: Design) {
        self.undo.push(before);
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        let now = std::mem::replace(&mut self.doc, prev);
        self.redo.push(now);
        self.after_history();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        let now = std::mem::replace(&mut self.doc, next);
        self.undo.push(now);
        self.after_history();
        true
    }

    fn after_history(&mut self) {
        self.rev += 1;
        self.last_edit = None;
        if let Some((t, f)) = self.sel_fk
            && self
                .doc
                .table(t)
                .is_none_or(|t| t.fks.iter().all(|x| x.id != f))
        {
            self.sel_fk = None;
        }
    }

    /// Record a change made this frame (`before` = the document before it).
    /// Edits of the same text field / one drag are one undo step.
    fn changed(&mut self, before: Design, key: Option<egui::Id>, now: f64) {
        if key.is_none() || key != self.last_edit {
            self.push_undo(before);
        }
        self.last_edit = key;
        self.rev += 1;
        self.changed_at = now;
    }

    /// Statements to send on Apply (notes left out).
    pub fn runnable(&self) -> Vec<String> {
        self.stmts
            .iter()
            .filter(|s| s.runnable)
            .map(|s| s.sql.clone())
            .collect()
    }

    fn table_at(&self, i: usize) -> Option<&DTable> {
        self.doc.tables.get(i)
    }
}

/// `<workspace>/erd/<name>.design.json`
pub(super) fn design_path(ws: &std::path::Path, name: &str) -> std::path::PathBuf {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    ws.join("erd").join(format!("{safe}.design.json"))
}

/// Saved designs of the workspace (names, sorted).
pub(super) fn list_designs(ws: Option<&std::path::Path>) -> Vec<String> {
    let Some(dir) = ws.map(|w| w.join("erd")) else {
        return Vec::new();
    };
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".design.json"))
                .map(str::to_owned)
        })
        .collect();
    out.sort();
    out
}

/// What the Design-mode UI asks the app to do after drawing.
pub(super) enum DesignAct {
    New(String),
    Seed,
    Open(String),
    Save,
    Apply,
    CopyDdl,
    SaveSql,
    /// W3b: compare this design with a schema (the design is A).
    Compare,
    Close,
}

impl DBreakApp {
    /// Start a design in view `vi`: blank (`seed == false`) or from the live
    /// schema of the view's source.
    pub(super) fn new_design(&mut self, vi: usize, name: &str, seed: bool) {
        let source = self.erds[vi].source.clone();
        let Some(si) = self.src_index(&source) else {
            return;
        };
        let engine = self.sources[si].ds.kind;
        let schema = self.erds[vi]
            .scope
            .schema()
            .map(str::to_owned)
            .filter(|s| self.sources[si].tables.iter().any(|t| &t.schema == s))
            .unwrap_or_else(|| self.default_schema(si));
        let name = if name.trim().is_empty() {
            format!("{}-{schema}", self.sources[si].ds.name)
        } else {
            name.trim().to_owned()
        };
        let doc = if seed {
            let mut d = Design::from_schema(&name, engine, &schema, &self.sources[si].tables);
            // Cards where the read-only diagram had them, else a grid.
            let saved = self.erds[vi].positions_of(&schema);
            let cols = 4;
            for (k, t) in d.tables.iter_mut().enumerate() {
                t.pos = saved
                    .get(&t.qualified())
                    .copied()
                    .unwrap_or([(k % cols) as f32 * 300.0, (k / cols) as f32 * 260.0]);
            }
            d
        } else {
            Design::new(&name, engine, &schema)
        };
        let v = &mut self.erds[vi];
        v.design = Some(Box::new(DesignState::new(doc)));
        v.design_on = true;
        v.canvas.selected.clear();
        v.canvas.fit_pending = true;
        self.log(
            format!(
                "design {name}: {} on {}",
                if seed {
                    "from the live schema"
                } else {
                    "blank"
                },
                self.sources[si].ds.name
            ),
            false,
        );
    }

    fn open_design(&mut self, vi: usize, name: &str) {
        let Some(ws) = self.ws_dir.clone() else {
            return;
        };
        let path = design_path(&ws, name);
        match std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|t| Design::from_json(&t))
        {
            Ok(doc) => {
                let v = &mut self.erds[vi];
                v.design = Some(Box::new(DesignState::new(doc)));
                v.design_on = true;
                v.canvas.selected.clear();
                v.canvas.fit_pending = true;
            }
            Err(e) => self.notify(ToastKind::Error, format!("design not opened: {e}")),
        }
    }

    /// Write the design to the workspace (or, without one, where the user picks).
    fn save_design(&mut self, vi: usize, quiet: bool) {
        let Some(ds) = self.erds[vi].design.as_mut() else {
            return;
        };
        let body = ds.doc.to_json();
        let name = ds.doc.name.clone();
        let path = match self.ws_dir.clone() {
            Some(ws) => design_path(&ws, &name),
            None if quiet => return,
            None => match self.pick_save_path(&format!("{name}.design"), "json") {
                Some(p) => p,
                None => return,
            },
        };
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        match std::fs::write(&path, body) {
            Ok(()) => {
                if let Some(ds) = self.erds[vi].design.as_mut() {
                    ds.saved_rev = ds.rev;
                }
                if !quiet {
                    self.notify(ToastKind::Success, format!("Saved design {name}"));
                }
            }
            Err(e) => self.notify(ToastKind::Error, format!("design not saved: {e}")),
        }
    }

    /// Every frame: autosave designs a moment after their last change.
    pub(super) fn tick_designs(&mut self, now: f64) {
        if self.ws_dir.is_none() {
            return;
        }
        for vi in 0..self.erds.len() {
            let due = self.erds[vi]
                .design
                .as_ref()
                .is_some_and(|d| d.rev != d.saved_rev && now - d.changed_at > 0.8);
            if due {
                self.save_design(vi, true);
            }
        }
    }

    /// The live schema the design diffs against, and its pending DDL.
    fn refresh_pending(&mut self, vi: usize) {
        let source = self.erds[vi].source.clone();
        let si = self.src_index(&source);
        let Some(ds) = self.erds[vi].design.as_mut() else {
            return;
        };
        let (gen_, engine) = match si {
            Some(si) => (self.sources[si].schema_gen, self.sources[si].ds.kind),
            None => (0, ds.doc.engine),
        };
        ds.doc.engine = engine;
        let key = (gen_, ds.doc.schema.clone(), engine);
        if ds.current_key.as_ref() != Some(&key) {
            let tables: &[TableInfo] = si.map(|i| self.sources[i].tables.as_slice()).unwrap_or(&[]);
            ds.current = Design::from_schema("live", engine, &ds.doc.schema, tables);
            ds.current_key = Some(key.clone());
        }
        if ds.stmts_for.as_ref() != Some(&(ds.rev, key.clone())) {
            ds.changes = diff(&ds.current, &ds.doc);
            ds.stmts = ddl_gen::ddl_for(&ds.changes, db::dialect(engine));
            ds.stmts_for = Some((ds.rev, key));
        }
    }

    /// The canvas + side pane of a view in Design mode.
    pub(super) fn design_body(&mut self, ui: &mut egui::Ui, vi: usize) {
        if self.erds[vi].design.is_none() {
            self.design_start_page(ui, vi);
            return;
        }
        self.refresh_pending(vi);
        let p = pal(ui);
        let uid = self.erds[vi].uid;
        let source = self.erds[vi].source.clone();
        let si = self.src_index(&source);
        let src_name = si
            .map(|i| self.sources[i].ds.name.clone())
            .unwrap_or_default();
        let connected = si.is_some_and(|i| self.sources[i].connected.is_some());
        let now = ui.input(|i| i.time);
        let mut acts: Vec<DesignAct> = Vec::new();
        // Keys only act on the tab under the pointer, never while typing.
        let typing =
            ui.ctx().memory(|m| m.focused().is_some()) || !ui.rect_contains_pointer(ui.max_rect());

        let v = &mut self.erds[vi];
        let ds = v.design.as_mut().expect("design");
        let before = ds.doc.clone();
        let mut edit_key: Option<egui::Id> = None;

        // ---- keys: undo / redo / delete
        if !typing {
            let (redo, undo, del) = ui.input_mut(|i| {
                (
                    i.consume_shortcut(&KeyboardShortcut::new(
                        Modifiers::COMMAND | Modifiers::SHIFT,
                        Key::Z,
                    )),
                    i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Z)),
                    i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace),
                )
            });
            if redo {
                ds.redo();
            } else if undo {
                ds.undo();
            }
            if (undo || redo) && ds.doc != before {
                v.canvas.selected.retain(|&i| i < ds.doc.tables.len());
            }
            if del {
                if let Some((t, f)) = ds.sel_fk.take() {
                    if let Some(t) = ds.doc.table_mut(t) {
                        t.fks.retain(|x| x.id != f);
                    }
                } else {
                    let ids: Vec<u32> = v
                        .canvas
                        .selected
                        .iter()
                        .filter_map(|&i| ds.table_at(i).map(|t| t.id))
                        .collect();
                    for id in ids {
                        ds.doc.remove_table(id);
                    }
                    v.canvas.selected.clear();
                }
            }
        }
        let history_moved = ds.doc != before;

        // ---- side pane (+ Pending DDL at its bottom)
        if v.side {
            egui::Panel::right(ui.scope_id().with(("erd_design_side", uid)))
                .resizable(true)
                .default_size(460.0)
                .min_size(300.0)
                .frame(
                    Frame::new()
                        .fill(p.surface)
                        .inner_margin(Margin::symmetric(S3 as i8, S2 as i8)),
                )
                .show(ui, |ui| {
                    egui::Panel::bottom(ui.scope_id().with(("erd_pending", uid)))
                        .resizable(true)
                        .default_size(250.0)
                        .min_size(120.0)
                        .frame(Frame::new().fill(p.surface).inner_margin(Margin {
                            left: 0,
                            right: 0,
                            top: S2 as i8,
                            bottom: 0,
                        }))
                        .show(ui, |ui| {
                            pending_pane(ui, ds, &src_name, connected, &mut acts)
                        });
                    let sel = v.canvas.selected.iter().next().copied();
                    let r = design_side(ui, ds, sel, &mut acts);
                    if r.is_some() {
                        edit_key = r;
                    }
                    // A table chosen in the pane (FK target) gets selected.
                    if let Some(i) = ds
                        .doc
                        .tables
                        .iter()
                        .position(|t| Some(t.id) == pending_select(ui))
                    {
                        v.canvas.selected = BTreeSet::from([i]);
                    }
                });
        }

        // ---- canvas
        ds.model = ds.doc.to_model();
        ds.rects = ds
            .doc
            .tables
            .iter()
            .zip(&ds.model.tables)
            .map(|(t, mt)| {
                Rect::from_min_size(Pos2::new(t.pos[0], t.pos[1]), eg::card_size(mt, Shown::All))
            })
            .collect();
        v.canvas.design = true;
        v.canvas.edge_selected = ds.sel_fk.and_then(|(t, f)| {
            let ti = ds.doc.index_of(t)?;
            let name = &ds.doc.tables[ti].fks.iter().find(|x| x.id == f)?.name;
            ds.model
                .relations
                .iter()
                .position(|r| r.from == ti && &r.name == name)
        });
        let canvas_rect = ui.available_rect_before_wrap();
        let mut no_centers: Vec<Pos2> = Vec::new();
        let out = v.canvas.show(
            ui,
            &ds.model,
            Mode::Diagram,
            Shown::All,
            &mut ds.rects,
            &mut no_centers,
        );
        ds.frames = ds.frames.saturating_add(1);
        if out.moved {
            for (t, r) in ds.doc.tables.iter_mut().zip(&ds.rects) {
                t.pos = [r.min.x.round(), r.min.y.round()];
            }
            edit_key = Some(egui::Id::NULL.with(("erd_design_drag", ds.drag_seq)));
        }
        if out.drag_stopped {
            ds.drag_seq += 1;
        }
        if ds.placing
            && let Some(at) = out.bg_clicked
        {
            let id = ds.doc.add_table([at.x.round(), at.y.round()]);
            ds.placing = false;
            if let Some(i) = ds.doc.index_of(id) {
                v.canvas.selected = BTreeSet::from([i]);
            }
            ds.sel_fk = None;
            v.side = true;
        } else if let Some(k) = out.edge_clicked {
            let r = &ds.model.relations[k];
            if let Some(t) = ds.doc.tables.get(r.from)
                && let Some(f) = t.fks.iter().find(|f| f.name == r.name)
            {
                ds.sel_fk = Some((t.id, f.id));
                v.canvas.selected.clear();
                v.side = true;
            }
        } else if out.selection_changed && !v.canvas.selected.is_empty() {
            ds.sel_fk = None;
            v.side = true;
        }
        if let Some(((ti, ci), (tj, cj))) = out.link {
            let ids = (|| {
                let a = ds.doc.tables.get(ti)?;
                let b = ds.doc.tables.get(tj)?;
                Some(((a.id, a.columns.get(ci)?.id), (b.id, b.columns.get(cj)?.id)))
            })();
            if let Some((from, to)) = ids
                && let Some(fk) = ds.doc.add_fk(from, to)
            {
                ds.sel_fk = Some((from.0, fk));
                v.canvas.selected.clear();
                let at = ui
                    .input(|i| i.pointer.hover_pos())
                    .unwrap_or(canvas_rect.center());
                ds.fk_popup = Some((from.0, fk, at));
            }
        }
        if let Some((i, r)) = out.context {
            let id = ds.table_at(i).map(|t| t.id);
            r.context_menu(|ui| {
                if ui.button(format!("{}  Add column", icon::PLUS)).clicked() {
                    if let Some(id) = id {
                        ds.doc.add_column(id);
                    }
                    ui.close();
                }
                if ui
                    .button(format!("{}  Delete table", icon::TRASH))
                    .clicked()
                {
                    if let Some(id) = id {
                        ds.doc.remove_table(id);
                    }
                    v.canvas.selected.clear();
                    ui.close();
                }
            });
        }
        design_hint(ui, canvas_rect, ds);
        fk_popup(ui, ds);

        // ---- record the change (one undo step per field / drag)
        if !history_moved && ds.doc != before {
            ds.changed(before, edit_key, now);
        }
        v.canvas.selected.retain(|&i| i < ds.doc.tables.len());

        for a in acts {
            self.design_act(vi, a);
        }
    }

    pub(super) fn design_act(&mut self, vi: usize, a: DesignAct) {
        match a {
            DesignAct::New(name) => self.new_design(vi, &name, false),
            DesignAct::Seed => self.new_design(vi, "", true),
            DesignAct::Open(name) => self.open_design(vi, &name),
            DesignAct::Save => self.save_design(vi, false),
            DesignAct::Apply => self.apply_design(vi, false),
            DesignAct::CopyDdl => {
                if let Some(ds) = &self.erds[vi].design {
                    let text = ddl_gen::script(&ds.stmts);
                    self.ctx.copy_text(text);
                    self.notify(ToastKind::Success, "Copied the pending DDL");
                }
            }
            DesignAct::SaveSql => {
                let Some(ds) = &self.erds[vi].design else {
                    return;
                };
                let text = ddl_gen::script(&ds.stmts);
                let name = ds.doc.name.clone();
                if let Some(path) = self.pick_save_path(&name, "sql") {
                    match export::write_file(&path, text.as_bytes()) {
                        Ok(()) => self.notify(
                            ToastKind::Success,
                            format!(
                                "Saved {}",
                                path.file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default()
                            ),
                        ),
                        Err(e) => self.notify(ToastKind::Error, format!("not saved: {e}")),
                    }
                }
            }
            DesignAct::Compare => self.open_compare_design(vi),
            DesignAct::Close => {
                let v = &mut self.erds[vi];
                v.design = None;
                v.canvas.selected.clear();
                v.canvas.fit_pending = true;
            }
        }
    }

    /// Apply pressed (or confirmed): prod guard, confirmation, then the request.
    pub(super) fn apply_design(&mut self, vi: usize, confirmed: bool) {
        let source = self.erds[vi].source.clone();
        let Some(si) = self.src_index(&source) else {
            return;
        };
        let Some(ds) = self.erds[vi].design.as_ref() else {
            return;
        };
        let statements = ds.runnable();
        let notes = ds.stmts.len() - statements.len();
        if statements.is_empty() || ds.applying.is_some() {
            return;
        }
        let src = &self.sources[si];
        if src.connected.is_none() {
            self.notify(ToastKind::Error, "connect the data source first");
            return;
        }
        if !src.writes_open() {
            let why = if src.ds.group == Group::Prod {
                "is a prod data source"
            } else {
                "is read-only"
            };
            let msg = format!(
                "Refused: {} {why}. Allow writes first (palette: Allow writes for 10 minutes…).",
                src.ds.name
            );
            if let Some(ds) = self.erds[vi].design.as_mut() {
                ds.error = Some(msg.clone());
            }
            self.log(msg, false);
            self.notify(ToastKind::Error, "refused: read-only data source");
            return;
        }
        let d = db::dialect(src.ds.kind);
        if !confirmed {
            let how = if d.transactional_ddl() {
                "in one transaction (rolled back on the first error)".to_owned()
            } else {
                format!(
                    "one by one ({} commits each DDL statement)",
                    src.ds.kind.label()
                )
            };
            let mut reason = format!(
                "Change the schema of {} ({}): {} statement{} {how}.",
                src.ds.name,
                src.ds.group.label().to_lowercase(),
                statements.len(),
                if statements.len() == 1 { "" } else { "s" }
            );
            if notes > 0 {
                reason.push_str(&format!(
                    " {notes} change{} need{} a table rebuild and {} not applied.",
                    if notes == 1 { "" } else { "s" },
                    if notes == 1 { "s" } else { "" },
                    if notes == 1 { "is" } else { "are" }
                ));
            }
            self.confirm = Some(Confirm {
                what: confirm::ConfirmWhat::ApplyDesign {
                    erd: self.erds[vi].uid,
                },
                title: "Apply the design?".into(),
                reason,
                sql: statements
                    .iter()
                    .map(|s| format!("{s};"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                rows: None,
                source_id: src.ds.id.clone(),
                findings: Vec::new(),
                offer_skip: false,
                skip: false,
            });
            return;
        }
        let transactional = d.transactional_ddl();
        let ci = self.console_for_source(si);
        self.ensure_console(ci);
        let id = self.next_id;
        self.next_id += 1;
        self.log(
            format!(
                "> apply design {} ({} statements)",
                self.erds[vi]
                    .design
                    .as_ref()
                    .map(|d| d.doc.name.clone())
                    .unwrap_or_default(),
                statements.len()
            ),
            false,
        );
        if let Some(ds) = self.erds[vi].design.as_mut() {
            ds.applying = Some(id);
            ds.error = None;
        }
        self.consoles[ci].db.send(Request::ApplyDdl {
            id,
            statements,
            transactional,
        });
    }

    /// `DdlApplied` from a console session.
    pub(super) fn design_applied(&mut self, r: Response) {
        let Response::DdlApplied {
            id,
            done,
            total,
            failed,
            transactional,
            elapsed_ms,
        } = r
        else {
            return;
        };
        let Some(vi) = self
            .erds
            .iter()
            .position(|v| v.design.as_ref().is_some_and(|d| d.applying == Some(id)))
        else {
            return;
        };
        let source = self.erds[vi].source.clone();
        let Some(ds) = self.erds[vi].design.as_mut() else {
            return;
        };
        ds.applying = None;
        match failed {
            None => {
                ds.doc.mark_applied();
                ds.rev += 1;
                ds.error = None;
                let msg = format!("Applied {total} statements");
                self.log(format!("{msg} in {elapsed_ms} ms"), false);
                self.notify(ToastKind::Success, msg);
            }
            Some((i, e)) => {
                let what = if transactional {
                    "rolled back, nothing changed".to_owned()
                } else {
                    format!("{done} of {total} statements ran before it")
                };
                let msg = format!("Statement {} failed ({what}): {e}", i + 1);
                ds.error = Some(msg.clone());
                self.log(msg, true);
                self.notify(ToastKind::Error, "Apply failed");
            }
        }
        if let Some(si) = self.src_index(&source) {
            self.reload_schema(si);
        }
    }

    /// Design mode with no document yet: start blank, from the schema, or
    /// open a saved one.
    fn design_start_page(&mut self, ui: &mut egui::Ui, vi: usize) {
        let p = pal(ui);
        let saved = list_designs(self.ws_dir.as_deref());
        let source = self.erds[vi].source.clone();
        let si = self.src_index(&source);
        let has_tables = si.is_some_and(|i| !self.sources[i].tables.is_empty());
        let id = ui.scope_id().with("design_new_name");
        let mut name: String = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
        let mut act = None;
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.22);
            ui.label(
                RichText::new(icon::PENCIL_RULER)
                    .size(30.0)
                    .color(p.accent_text),
            );
            ui.add_space(S2);
            ui.label(
                RichText::new("Design a schema")
                    .family(semibold())
                    .size(16.0)
                    .color(p.text),
            );
            ui.label(
                RichText::new(
                    "Draw tables and foreign keys; the Pending DDL pane shows the SQL \
                     for this data source.",
                )
                .color(p.text_dim),
            );
            ui.add_space(S3);
            ui.horizontal(|ui| {
                let w = 420.0;
                ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
                ui.add(
                    egui::TextEdit::singleline(&mut name)
                        .hint_text("design name")
                        .desired_width(160.0),
                );
                if w::primary_button(ui, true, icon::FILE_PLUS, "New blank design").clicked() {
                    act = Some(DesignAct::New(name.clone()));
                }
            });
            ui.add_space(S2);
            if ui
                .add_enabled(
                    has_tables,
                    egui::Button::new(format!("{}  Design from current schema", icon::GRAPH)),
                )
                .on_disabled_hover_text("connect a data source with tables")
                .clicked()
            {
                act = Some(DesignAct::Seed);
            }
            if !saved.is_empty() {
                ui.add_space(S3);
                ui.label(
                    RichText::new("Saved designs")
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
                for n in &saved {
                    if ui
                        .add(
                            egui::Button::new(format!("{}  {n}", icon::FOLDER_OPEN))
                                .frame_when_inactive(false),
                        )
                        .clicked()
                    {
                        act = Some(DesignAct::Open(n.clone()));
                    }
                }
            }
        });
        ui.data_mut(|d| d.insert_temp(id, name));
        if let Some(a) = act {
            self.design_act(vi, a);
        }
    }

    /// Demo modes `design` (blank, 3 tables + 2 FKs) and `design-alter`
    /// (seeded from `shop`, one column renamed and one added).
    pub(super) fn design_demo(&mut self, ctx: &egui::Context, mode: &str) {
        match self.demo_state {
            0 => {
                let need_shop = mode == "design-alter";
                let Some(si) = self.sources.iter().position(|s| {
                    !s.tables.is_empty()
                        && (!need_shop || s.tables.iter().any(|t| t.schema == "shop"))
                }) else {
                    return;
                };
                self.show_log = false;
                self.tool_collapse = Some(Some(true));
                let id = self.sources[si].ds.id.clone();
                let scope = if need_shop {
                    erd::Scope::Schema("shop".into())
                } else {
                    erd::Scope::Default
                };
                self.open_erd(&id, scope, Mode::Diagram, None);
                self.demo_state = 1;
            }
            1 => {
                let Some(vi) = self.erds.len().checked_sub(1) else {
                    return;
                };
                if !self.erds[vi].settled() {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    return;
                }
                if mode == "design-alter" {
                    self.new_design(vi, "shop", true);
                    let ds = self.erds[vi].design.as_mut().expect("design");
                    let doc = &mut ds.doc;
                    if let Some(t) = doc.tables.iter_mut().find(|t| t.name == "customers") {
                        if let Some(c) = t.columns.iter_mut().find(|c| c.name == "full_name") {
                            c.name = "display_name".into();
                        }
                        let tid = t.id;
                        if let Some(cid) = doc.add_column(tid)
                            && let Some(c) = doc.table_mut(tid).and_then(|t| t.col_mut(cid))
                        {
                            c.name = "phone".into();
                            c.ty = PType::Varchar(20);
                        }
                        if let Some(i) = doc.index_of(tid) {
                            self.erds[vi].canvas.selected = BTreeSet::from([i]);
                        }
                    }
                } else {
                    self.new_design(vi, "bakery", false);
                    let ds = self.erds[vi].design.as_mut().expect("design");
                    demo_bakery(&mut ds.doc);
                    if let Some(i) = ds.doc.tables.iter().position(|t| t.name == "breads") {
                        self.erds[vi].canvas.selected = BTreeSet::from([i]);
                    }
                }
                self.erds[vi].canvas.fit_pending = true;
                self.demo_state = 2;
            }
            2 => {
                let ready = self.erds.last().is_some_and(|v| {
                    !v.canvas.fit_pending && v.design.as_ref().is_some_and(|d| d.frames > 6)
                });
                if ready {
                    self.demo_state = 3;
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                }
            }
            _ => {}
        }
    }
}

/// The blank demo design: bakeries ← breads ← batches.
fn demo_bakery(d: &mut Design) {
    let col = |d: &mut Design, t: u32, name: &str, ty: PType, nullable: bool| {
        let c = d.add_column(t).expect("table");
        let x = d.table_mut(t).and_then(|t| t.col_mut(c)).expect("column");
        x.name = name.into();
        x.ty = ty;
        x.nullable = nullable;
        c
    };
    let bakeries = d.add_table([0.0, 0.0]);
    let breads = d.add_table([340.0, 40.0]);
    let batches = d.add_table([680.0, 0.0]);
    for (id, n) in [
        (bakeries, "bakeries"),
        (breads, "breads"),
        (batches, "batches"),
    ] {
        d.table_mut(id).expect("table").name = n.into();
    }
    col(d, bakeries, "name", PType::Varchar(80), false);
    col(d, bakeries, "city", PType::Text, true);
    let bakery_id = col(d, breads, "bakery_id", PType::Integer, false);
    col(d, breads, "name", PType::Text, false);
    let price = col(d, breads, "price", PType::Numeric(8, 2), false);
    if let Some(c) = d.table_mut(breads).and_then(|t| t.col_mut(price)) {
        c.default = Some("0".into());
    }
    let bread_id = col(d, batches, "bread_id", PType::Integer, false);
    let baked = col(d, batches, "baked_at", PType::TimestampTz, false);
    if let Some(c) = d.table_mut(batches).and_then(|t| t.col_mut(baked)) {
        c.default = Some("now()".into());
    }
    col(d, batches, "qty", PType::Integer, false);
    let pk = |d: &Design, t: u32| d.table(t).map(|t| t.columns[0].id).unwrap_or(0);
    let (bk, br) = (pk(d, bakeries), pk(d, breads));
    d.add_fk((breads, bakery_id), (bakeries, bk));
    if let Some(f) = d.add_fk((batches, bread_id), (breads, br))
        && let Some(fk) = d
            .table_mut(batches)
            .and_then(|t| t.fks.iter_mut().find(|x| x.id == f))
    {
        fk.on_delete = FkAction::Cascade;
    }
}

/// Table the side pane asked to select this frame (FK target link).
fn pending_select(ui: &egui::Ui) -> Option<u32> {
    ui.data_mut(|d| d.remove_temp::<u32>(egui::Id::NULL.with("erd_design_select")))
}

fn ask_select(ui: &egui::Ui, id: u32) {
    ui.data_mut(|d| d.insert_temp(egui::Id::NULL.with("erd_design_select"), id));
}

/// The `+ Table` hint over the canvas, and the empty-design hint.
fn design_hint(ui: &egui::Ui, canvas: Rect, ds: &DesignState) {
    let p = pal(ui);
    let text = if ds.placing {
        "Click on the canvas to place the new table  ·  Esc cancels"
    } else if ds.doc.tables.is_empty() {
        "Empty design: press  + Table  in the toolbar, then click on the canvas"
    } else {
        return;
    };
    let font = egui::FontId::proportional(13.0);
    let g = ui.painter().layout_no_wrap(text.to_owned(), font, p.text);
    let pad = vec2(12.0, 7.0);
    let r = Rect::from_center_size(
        egui::pos2(canvas.center().x, canvas.top() + 30.0),
        g.size() + pad * 2.0,
    );
    ui.painter().rect_filled(r, 14.0, p.surface2);
    ui.painter().rect_stroke(
        r,
        14.0,
        egui::Stroke::new(1.0, p.accent),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(r.min + pad, g, p.text);
}

/// The small window after dragging a new FK: on delete / on update.
fn fk_popup(ui: &mut egui::Ui, ds: &mut DesignState) {
    let Some((tid, fid, at)) = ds.fk_popup else {
        return;
    };
    let mut open = true;
    let mut done = false;
    egui::Window::new("New foreign key")
        .id(ui.scope_id().with("erd_fk_popup"))
        .fixed_pos(at + vec2(12.0, 12.0))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            let Some(fk) = ds
                .doc
                .table_mut(tid)
                .and_then(|t| t.fks.iter_mut().find(|f| f.id == fid))
            else {
                done = true;
                return;
            };
            ui.label(RichText::new(&fk.name).monospace());
            egui::Grid::new("erd_fk_popup_grid")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("on delete");
                    action_combo(ui, "fkp_del", &mut fk.on_delete);
                    ui.end_row();
                    ui.label("on update");
                    action_combo(ui, "fkp_upd", &mut fk.on_update);
                    ui.end_row();
                });
            ui.horizontal(|ui| {
                if ui.button(format!("{}  OK", icon::CHECK)).clicked() {
                    done = true;
                }
                if ui.button(format!("{}  Remove", icon::TRASH)).clicked() {
                    if let Some(t) = ds.doc.table_mut(tid) {
                        t.fks.retain(|f| f.id != fid);
                    }
                    ds.sel_fk = None;
                    done = true;
                }
            });
        });
    if done || !open {
        ds.fk_popup = None;
    }
}

fn action_combo(ui: &mut egui::Ui, salt: &str, a: &mut FkAction) {
    egui::ComboBox::from_id_salt(salt)
        .selected_text(a.sql())
        .width(110.0)
        .show_ui(ui, |ui| {
            for x in FkAction::ALL {
                ui.selectable_value(a, x, x.sql());
            }
        });
}

/// The Pending DDL pane: statements for the target dialect, live.
fn pending_pane(
    ui: &mut egui::Ui,
    ds: &mut DesignState,
    source: &str,
    connected: bool,
    acts: &mut Vec<DesignAct>,
) {
    let p = pal(ui);
    let engine = ds.doc.engine;
    let runnable = ds.stmts.iter().filter(|s| s.runnable).count();
    let notes = ds.stmts.len() - runnable;
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Pending DDL")
                .family(semibold())
                .color(p.text),
        );
        w::badge(ui, engine.label(), p.accent_text, p.bg);
        ui.label(
            RichText::new(format!(
                "{} change{} · {runnable} statement{}",
                ds.changes.len(),
                if ds.changes.len() == 1 { "" } else { "s" },
                if runnable == 1 { "" } else { "s" }
            ))
            .size(FS_SMALL)
            .color(p.text_faint),
        );
    });
    ui.horizontal(|ui| {
        let can_apply = runnable > 0 && connected && ds.applying.is_none();
        let label = if ds.applying.is_some() {
            "Applying…"
        } else {
            "Apply"
        };
        if w::primary_button(ui, can_apply, icon::LIGHTNING, label)
            .on_hover_text(format!("run on {source} (asks first)"))
            .clicked()
            && can_apply
        {
            acts.push(DesignAct::Apply);
        }
        let any = !ds.stmts.is_empty();
        if w::icon_label_button(ui, any, icon::COPY, "Copy DDL", "copy the script").clicked() {
            acts.push(DesignAct::CopyDdl);
        }
        if w::icon_label_button(
            ui,
            any,
            icon::FLOPPY_DISK,
            "Save as .sql",
            "save the script",
        )
        .clicked()
        {
            acts.push(DesignAct::SaveSql);
        }
    });
    if let Some(e) = &ds.error {
        w::callout(ui, p.danger, p.danger_bg, |ui| {
            ui.label(RichText::new(e).color(p.text).size(FS_SMALL));
        });
    }
    if notes > 0 {
        ui.label(
            RichText::new(format!(
                "{} {notes} change{} need{} a table rebuild ({}): shown as comments, not applied",
                icon::WARNING,
                if notes == 1 { "" } else { "s" },
                if notes == 1 { "s" } else { "" },
                engine.label()
            ))
            .size(FS_SMALL)
            .color(p.yolk_text),
        );
    }
    if !ds.changes.is_empty() {
        egui::CollapsingHeader::new(
            RichText::new(format!("Changes  {}", ds.changes.len())).color(p.text_dim),
        )
        .id_salt("erd_pending_changes")
        .default_open(false)
        .show(ui, |ui| {
            for c in &ds.changes {
                ui.label(RichText::new(c.label()).size(FS_SMALL).color(p.text_dim));
            }
        });
    }
    egui::ScrollArea::both()
        .id_salt("erd_pending_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if ds.stmts.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "No changes: the design matches {source} / {}.",
                        ds.doc.schema
                    ))
                    .color(p.text_faint),
                );
                return;
            }
            for s in &ds.stmts {
                let text = if s.runnable {
                    format!("{};", s.sql)
                } else {
                    s.sql.clone()
                };
                let col = if s.runnable { p.text } else { p.text_faint };
                ui.add(egui::Label::new(RichText::new(text).monospace().color(col)).extend());
                ui.add_space(4.0);
            }
        });
}

/// The editor of the selected FK or table. Returns the id of the text field
/// being edited (one undo step per field).
fn design_side(
    ui: &mut egui::Ui,
    ds: &mut DesignState,
    sel: Option<usize>,
    acts: &mut Vec<DesignAct>,
) -> Option<egui::Id> {
    let _ = acts;
    let mut key = None;
    egui::ScrollArea::vertical()
        .id_salt("erd_design_side_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Some((tid, fid)) = ds.sel_fk {
                key = fk_editor(ui, ds, tid, fid);
            } else if let Some(i) = sel.filter(|&i| i < ds.doc.tables.len()) {
                key = table_editor(ui, ds, i);
            } else {
                design_summary(ui, ds);
            }
        });
    key
}

fn design_summary(ui: &mut egui::Ui, ds: &mut DesignState) {
    let p = pal(ui);
    ui.label(
        RichText::new(format!("{}  {}", icon::PENCIL_RULER, ds.doc.name))
            .family(semibold())
            .size(15.0)
            .color(p.text),
    );
    ui.label(
        RichText::new(format!(
            "{} · schema {} · {} tables",
            ds.doc.engine.label(),
            ds.doc.schema,
            ds.doc.tables.len()
        ))
        .size(FS_SMALL)
        .color(p.text_faint),
    );
    ui.add_space(S2);
    ui.label(
        RichText::new(
            "Click a table to edit it. Drag the dot at a column's edge onto another \
             table's column to make a foreign key; click a line to edit it.",
        )
        .color(p.text_dim),
    );
    ui.add_space(S2);
    for t in &ds.doc.tables {
        if ui
            .add(
                egui::Button::new(format!("{}  {}", icon::TABLE, t.name))
                    .frame_when_inactive(false),
            )
            .clicked()
        {
            ask_select(ui, t.id);
        }
    }
}

/// Track the focused text field so its keystrokes coalesce.
fn field(ui: &mut egui::Ui, r: egui::Response, key: &mut Option<egui::Id>) -> bool {
    if r.changed() {
        *key = Some(r.id);
    }
    let _ = ui;
    r.changed()
}

fn fk_editor(ui: &mut egui::Ui, ds: &mut DesignState, tid: u32, fid: u32) -> Option<egui::Id> {
    let p = pal(ui);
    let mut key = None;
    let doc = &ds.doc;
    let Some(t) = doc.table(tid) else {
        ds.sel_fk = None;
        return None;
    };
    let Some(f) = t.fks.iter().find(|f| f.id == fid) else {
        ds.sel_fk = None;
        return None;
    };
    let from: Vec<String> = f
        .columns
        .iter()
        .filter_map(|c| t.col(*c).map(|c| c.name.clone()))
        .collect();
    let rt = doc.table(f.ref_table);
    let to: Vec<String> = f
        .ref_columns
        .iter()
        .filter_map(|c| rt.and_then(|r| r.col(*c)).map(|c| c.name.clone()))
        .collect();
    let (tname, rname, rid) = (
        t.name.clone(),
        rt.map(|r| r.name.clone()).unwrap_or_default(),
        f.ref_table,
    );
    ui.label(
        RichText::new(format!("{}  Foreign key", icon::LINK))
            .family(semibold())
            .size(15.0)
            .color(p.text),
    );
    ui.add_space(S1);
    ui.horizontal(|ui| {
        if ui.link(&tname).clicked() {
            ask_select(ui, tid);
            ds.sel_fk = None;
        }
        ui.label(RichText::new(format!("({})  →", from.join(", "))).color(p.text_dim));
        if ui.link(&rname).clicked() {
            ask_select(ui, rid);
            ds.sel_fk = None;
        }
        ui.label(RichText::new(format!("({})", to.join(", "))).color(p.text_dim));
    });
    ui.add_space(S2);
    let fk = ds
        .doc
        .table_mut(tid)
        .and_then(|t| t.fks.iter_mut().find(|f| f.id == fid))?;
    egui::Grid::new("erd_fk_grid")
        .num_columns(2)
        .spacing([S2, 6.0])
        .show(ui, |ui| {
            ui.label("name");
            let r = ui.add(egui::TextEdit::singleline(&mut fk.name).desired_width(220.0));
            field(ui, r, &mut key);
            ui.end_row();
            ui.label("on delete");
            action_combo(ui, "fk_del", &mut fk.on_delete);
            ui.end_row();
            ui.label("on update");
            action_combo(ui, "fk_upd", &mut fk.on_update);
            ui.end_row();
        });
    ui.add_space(S2);
    if ui
        .button(format!("{}  Delete foreign key", icon::TRASH))
        .clicked()
        && let Some(t) = ds.doc.table_mut(tid)
    {
        t.fks.retain(|x| x.id != fid);
        ds.sel_fk = None;
    }
    key
}

fn table_editor(ui: &mut egui::Ui, ds: &mut DesignState, i: usize) -> Option<egui::Id> {
    let p = pal(ui);
    let mut key = None;
    let engine = ds.doc.engine;
    let tid = ds.doc.tables[i].id;
    let dim = |s: &str| RichText::new(s).size(FS_SMALL).color(p.text_faint);
    let renamed = {
        let t = &ds.doc.tables[i];
        t.origin.as_ref().filter(|o| **o != t.qualified()).cloned()
    };
    {
        let t = &mut ds.doc.tables[i];
        ui.horizontal(|ui| {
            ui.label(RichText::new(icon::TABLE).color(p.accent_text));
            let r = ui.add(
                egui::TextEdit::singleline(&mut t.name)
                    .font(egui::FontId::new(15.0, semibold()))
                    .desired_width(220.0),
            );
            field(ui, r, &mut key);
        });
        let mut meta = format!("{} · {}", t.schema, engine.label());
        meta.push_str(match (&t.origin, &renamed) {
            (None, _) => " · new table",
            (Some(_), Some(_)) => " · renamed",
            _ => " · in the database",
        });
        ui.label(dim(&meta));
        if let Some(o) = &renamed {
            ui.label(dim(&format!("was {o}")));
        }
        let mut comment = t.comment.clone().unwrap_or_default();
        let r = ui.add(
            egui::TextEdit::singleline(&mut comment)
                .hint_text("comment")
                .desired_width(f32::INFINITY),
        );
        if field(ui, r, &mut key) {
            t.comment = Some(comment).filter(|c| !c.is_empty());
        }
    }
    ui.add_space(S2);

    // ---- columns
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Columns  {}", ds.doc.tables[i].columns.len()))
                .family(semibold())
                .color(p.text_dim),
        );
        if ui.small_button(format!("{} Column", icon::PLUS)).clicked() {
            ds.doc.add_column(tid);
        }
    });
    let mut remove: Option<u32> = None;
    let mut swap: Option<(usize, usize)> = None;
    let ncols = ds.doc.tables[i].columns.len();
    egui::Grid::new(("erd_design_cols", tid))
        .num_columns(7)
        .spacing([4.0, 4.0])
        .show(ui, |ui| {
            for h in ["name", "type", "null", "PK", "default", "", ""] {
                ui.label(dim(h));
            }
            ui.end_row();
            for k in 0..ncols {
                let c = &mut ds.doc.tables[i].columns[k];
                let cid = c.id;
                let r = ui.add_sized(
                    [110.0, 22.0],
                    egui::TextEdit::singleline(&mut c.name).id_salt(("col_name", cid)),
                );
                field(ui, r, &mut key);
                ui.push_id((cid, "ty"), |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let mut text = c.type_sql(engine);
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(96.0),
                        );
                        if field(ui, r, &mut key) {
                            c.ty = PType::parse(&text);
                            c.raw = text;
                        }
                        egui::ComboBox::from_id_salt("pick")
                            .selected_text("")
                            .width(14.0)
                            .show_ui(ui, |ui| {
                                for t in PType::MENU {
                                    if ui.selectable_label(false, t.label()).clicked() {
                                        if t == PType::Custom {
                                            c.raw = c.type_sql(engine);
                                        } else {
                                            c.raw.clear();
                                        }
                                        c.ty = t;
                                    }
                                }
                            });
                    });
                });
                ui.checkbox(&mut c.nullable, "")
                    .on_hover_text("NULL allowed");
                if ui
                    .checkbox(&mut c.pk, "")
                    .on_hover_text("primary key")
                    .changed()
                    && c.pk
                {
                    c.nullable = false;
                }
                let mut d = c.default.clone().unwrap_or_default();
                let r = ui.add_sized(
                    [72.0, 22.0],
                    egui::TextEdit::singleline(&mut d)
                        .id_salt(("col_default", cid))
                        .hint_text("default")
                        .font(egui::TextStyle::Monospace),
                );
                if field(ui, r, &mut key) {
                    c.default = Some(d).filter(|x| !x.trim().is_empty());
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if ui
                        .add_enabled(k > 0, egui::Button::new(icon::CARET_UP).small())
                        .on_hover_text("move up")
                        .clicked()
                    {
                        swap = Some((k, k - 1));
                    }
                    if ui
                        .add_enabled(k + 1 < ncols, egui::Button::new(icon::CARET_DOWN).small())
                        .on_hover_text("move down")
                        .clicked()
                    {
                        swap = Some((k, k + 1));
                    }
                });
                if ui
                    .add(egui::Button::new(icon::TRASH).small())
                    .on_hover_text("delete column")
                    .clicked()
                {
                    remove = Some(cid);
                }
                ui.end_row();
            }
        });
    if let Some((a, b)) = swap {
        ds.doc.tables[i].columns.swap(a, b);
    }
    if let Some(cid) = remove {
        ds.doc.remove_column(tid, cid);
    }
    {
        let t = &mut ds.doc.tables[i];
        ui.horizontal_wrapped(|ui| {
            ui.label(dim("unique:"));
            for c in &mut t.columns {
                if !c.pk {
                    ui.toggle_value(&mut c.unique, RichText::new(&c.name).size(FS_SMALL));
                }
            }
        });
    }
    ui.add_space(S2);

    // ---- indexes
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Indexes  {}", ds.doc.tables[i].indexes.len()))
                .family(semibold())
                .color(p.text_dim),
        );
        if ui.small_button(format!("{} Index", icon::PLUS)).clicked() {
            let id = ds.doc.fresh_id();
            let t = &mut ds.doc.tables[i];
            let first = t
                .columns
                .iter()
                .find(|c| !c.pk)
                .or(t.columns.first())
                .map(|c| (c.id, c.name.clone()));
            if let Some((cid, cname)) = first {
                let name = format!("{}_{cname}_idx", t.name);
                t.indexes.push(crate::erd::design::DIndex {
                    id,
                    name,
                    columns: vec![cid],
                    unique: false,
                    constraint: false,
                });
            }
        }
    });
    let mut drop_idx: Option<u32> = None;
    {
        let t = &mut ds.doc.tables[i];
        let cols: Vec<(u32, String)> = t.columns.iter().map(|c| (c.id, c.name.clone())).collect();
        for ix in &mut t.indexes {
            ui.push_id(("idx", ix.id), |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::LIST_MAGNIFYING_GLASS).color(p.text_dim));
                    let r = ui.add(egui::TextEdit::singleline(&mut ix.name).desired_width(170.0));
                    field(ui, r, &mut key);
                    ui.checkbox(&mut ix.unique, "unique");
                    if ui.add(egui::Button::new(icon::TRASH).small()).clicked() {
                        drop_idx = Some(ix.id);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(20.0);
                    for (cid, n) in &cols {
                        let mut on = ix.columns.contains(cid);
                        if ui
                            .toggle_value(&mut on, RichText::new(n).size(FS_SMALL))
                            .changed()
                        {
                            if on {
                                ix.columns.push(*cid);
                            } else if ix.columns.len() > 1 {
                                ix.columns.retain(|x| x != cid);
                            }
                        }
                    }
                });
            });
        }
        if let Some(id) = drop_idx {
            t.indexes.retain(|x| x.id != id);
        }
    }
    ui.add_space(S2);

    // ---- foreign keys of this table
    let fks: Vec<(u32, String, String)> = {
        let t = &ds.doc.tables[i];
        t.fks
            .iter()
            .map(|f| {
                let rn = ds
                    .doc
                    .table(f.ref_table)
                    .map(|r| r.name.clone())
                    .unwrap_or_default();
                (f.id, f.name.clone(), rn)
            })
            .collect()
    };
    ui.label(
        RichText::new(format!("Foreign keys  {}", fks.len()))
            .family(semibold())
            .color(p.text_dim),
    );
    if fks.is_empty() {
        ui.label(dim("drag a column's edge dot onto another table's column"));
    }
    for (fid, name, rn) in fks {
        if ui
            .add(
                egui::Button::new(format!("{}  {name} → {rn}", icon::LINK))
                    .frame_when_inactive(false),
            )
            .clicked()
        {
            ds.sel_fk = Some((tid, fid));
        }
    }
    ui.add_space(S3);
    if ui
        .button(format!("{}  Delete table", icon::TRASH))
        .clicked()
    {
        ds.doc.remove_table(tid);
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::Engine;

    #[test]
    fn undo_redo_and_one_step_per_field() {
        let mut ds = DesignState::new(Design::new("d", Engine::Postgres, "public"));
        let before = ds.doc.clone();
        let t = ds.doc.add_table([0.0, 0.0]);
        ds.changed(before, None, 0.0);
        // Three keystrokes in the same field = one undo step.
        let field = egui::Id::NULL.with("name");
        for n in ["a", "ab", "abc"] {
            let before = ds.doc.clone();
            ds.doc.table_mut(t).unwrap().name = n.into();
            ds.changed(before, Some(field), 0.0);
        }
        assert_eq!(ds.undo.len(), 2);
        assert!(ds.undo());
        assert_eq!(ds.doc.table(t).unwrap().name, "new_table");
        assert!(ds.redo());
        assert_eq!(ds.doc.table(t).unwrap().name, "abc");
        assert!(ds.undo() && ds.undo());
        assert!(ds.doc.tables.is_empty());
        assert!(!ds.undo());
    }

    #[test]
    fn design_files_live_under_erd_with_safe_names() {
        let ws = std::path::Path::new("ws");
        assert_eq!(
            design_path(ws, "my shop/v2"),
            ws.join("erd").join("my_shop_v2.design.json")
        );
        assert!(list_designs(None).is_empty());
    }

    #[test]
    fn demo_bakery_is_three_tables_two_fks() {
        let mut d = Design::new("bakery", Engine::Postgres, "public");
        demo_bakery(&mut d);
        assert_eq!(d.tables.len(), 3);
        assert_eq!(d.tables.iter().map(|t| t.fks.len()).sum::<usize>(), 2);
        let now = Design::new("now", Engine::Postgres, "public");
        let st = ddl_gen::ddl_for(&diff(&now, &d), db::dialect(Engine::Postgres));
        assert_eq!(st.len(), 3);
        assert!(st[2].sql.contains("on delete cascade"));
    }
}
