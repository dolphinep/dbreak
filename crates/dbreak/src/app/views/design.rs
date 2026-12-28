//! W3a: Design mode of the ERD tab. The diagram becomes an editor of a
//! [`Design`] document: `+ Table` places a card, the side pane edits the
//! selected table (name, columns, types, keys, indexes) or FK, dragging a
//! column's edge dot onto another column makes a foreign key. Every edit is
//! diffed against the live schema of the data source; the Pending DDL pane
//! shows the statements for its dialect with Apply (confirmation + prod
//! guard, one transaction where the engine allows), Copy DDL and Save as
//! .sql. Undo / redo (⌘Z / ⇧⌘Z) over the document; autosave to
//! `<workspace>/erd/<name>.design.json`.

use egui::{CornerRadius, Frame, Key, Margin, Pos2, Rect, RichText, Sense, TextStyle, vec2};

use super::*;
use crate::erd::ddl_gen::{self, Statement};
use crate::erd::design::{Change, DTable, Design, End, FkAction, PType, diff, singular};
use crate::erd::geom::{self as eg, Shown};
use crate::erd::model::Cardinality;
use crate::ui::canvas::{Canvas, Drag, Mode};
use crate::ui::tokens::semibold;
use dbreak_config::files::write_atomic;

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
    /// The document those statements were made from.
    pub applied_doc: Option<Design>,
    pub error: Option<String>,
    /// X3: the relation popover pinned to a line.
    pub pop: Option<Pop>,
    /// X3: a drag dropped on a card header / empty canvas: pick the target.
    pick: Option<Pick>,
    /// X3: why the last relation edit did not happen (shown in the form).
    pub note: Option<String>,
    /// X3: the side pane's "Add relation" line and its error.
    inline: String,
    inline_err: Option<String>,
    /// X3: side pane tab, and what it last followed (FK, table).
    side_tab: SideTab,
    side_seen: (Option<(u32, u32)>, Option<usize>),
    /// Model + card rects of this frame (indexed like `doc.tables`).
    model: crate::erd::model::Model,
    rects: Vec<Rect>,
    pub frames: u32,
    /// X4: the DBML text of this design (made when the pane first opens
    /// or a `.dbml` file is read; it follows the diagram from then on).
    pub code: Option<design_code::CodePane>,
    /// X4: the selected group / note / enum (side pane edits it).
    pub sel_obj: Option<Obj>,
    /// X5: a timeline snapshot: edits are dropped, nothing is saved.
    pub read_only: bool,
}

/// X4: a design object that is not a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Obj {
    Group(u32),
    Note(u32),
    Enum(u32),
}

impl DesignState {
    /// The live schema (as a design) the Pending DDL is made against.
    pub fn live(&self) -> &Design {
        &self.current
    }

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
            applied_doc: None,
            error: None,
            pop: None,
            pick: None,
            note: None,
            inline: String::new(),
            inline_err: None,
            side_tab: SideTab::Table,
            side_seen: (None, None),
            model: Default::default(),
            rects: Vec::new(),
            frames: 0,
            code: None,
            sel_obj: None,
            read_only: false,
        }
    }

    fn push_undo(&mut self, before: Design) {
        self.undo.push(before);
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// `sent` is in the database now: the document and every undo / redo
    /// step are compared with it from here on.
    fn applied(&mut self, sent: &Design) {
        self.doc.mark_applied_as(sent);
        for d in self.undo.iter_mut().chain(&mut self.redo) {
            d.mark_applied_as(sent);
        }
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

    /// X4: the design as SVG, groups / notes / enums included.
    pub fn svg(&self, p: &Palette) -> String {
        let x = crate::erd::extras::build(&self.doc, &self.rects);
        crate::erd::svg::diagram_with(&self.model, &self.rects, Shown::All, &p.erd_colors(), &x)
    }

    /// P2: the design as PlantUML (`erd::plantuml`).
    pub fn plantuml(&self) -> String {
        crate::erd::plantuml::plantuml(&self.model)
    }

    fn table_at(&self, i: usize) -> Option<&DTable> {
        self.doc.tables.get(i)
    }
}

/// X3: what the relation popover is open on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PopTarget {
    /// (table id, FK id).
    Fk(u32, u32),
    /// A junction table drawn as one N:M line (table id).
    Junction(u32),
}

#[derive(Clone, Debug)]
pub(super) struct Pop {
    pub target: PopTarget,
    /// Opened this frame (the opening click is not "outside").
    pub fresh: bool,
    /// Flip asked once: it adds a column, the second click does it.
    pub flip_ask: bool,
    /// N:M chosen: the junction table name being typed.
    pub nm: Option<String>,
}

impl Pop {
    pub fn fk(tid: u32, fid: u32) -> Self {
        Self {
            target: PopTarget::Fk(tid, fid),
            fresh: true,
            flip_ask: false,
            nm: None,
        }
    }
}

/// X3: a drag that still needs its target, chosen from a list.
#[derive(Clone, Copy, Debug)]
enum PickFor {
    /// New FK from (table id, column id).
    Link(u32, u32),
    /// Re-attach an end of FK (table id, FK id).
    End(u32, u32, End),
    /// `R` with one table selected: the child (table id); pick the parent.
    NewRelation(u32),
}

#[derive(Clone, Copy, Debug)]
struct Pick {
    what: PickFor,
    /// List this table's columns; `None` lists tables.
    table: Option<u32>,
    at: Pos2,
    fresh: bool,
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

/// X4: `<name>.dbml` next to `<name>.design.json`.
pub(super) fn dbml_path(json: &std::path::Path) -> std::path::PathBuf {
    let name = json
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = name.strip_suffix(".design.json").unwrap_or(&name);
    json.with_file_name(format!("{stem}.dbml"))
}

/// X4: the design as DBML: the code pane's text when it is in sync,
/// else freshly printed.
fn design_dbml(ds: &DesignState) -> String {
    match &ds.code {
        Some(cp) if !cp.has_errors() && !cp.dirty() && !cp.stale => cp.text.clone(),
        _ => crate::erd::dbml::print::print(&ds.doc),
    }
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
    /// X6: Generate data… for every table of the design.
    Generate,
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
    /// X4: show / hide the DBML code pane.
    ToggleCode,
    /// X4: read a `.dbml` file into this design (None = pick one).
    ImportDbml(Option<std::path::PathBuf>),
    ExportDbml,
    CopyDbml,
    CopyMermaid,
    SaveMermaid,
    /// X5: a `.sql` file as a new design (None = pick one).
    FromSql(Option<std::path::PathBuf>),
    /// X5: the `Import migrations…` window.
    Migrations,
    /// X5: `Export migration…` (a new file in a migration folder).
    ExportMigration,
    /// X5: save a timestamped copy of the design with this label.
    Snapshot(String),
    /// X5: compare the design with a saved snapshot.
    CompareSnapshot(std::path::PathBuf),
}

impl DBreakApp {
    /// Start a design in view `vi`: blank (`seed == false`) or from the live
    /// schema of the view's source. Returns the new design (None when the
    /// view's source is gone).
    pub(super) fn new_design(
        &mut self,
        vi: usize,
        name: &str,
        seed: bool,
    ) -> Option<&mut DesignState> {
        let source = self.erd.views[vi].source.clone();
        let si = self.src_index(&source)?;
        let engine = self.sources[si].ds.kind;
        let schema = self.erd.views[vi]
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
            let saved = self.erd.views[vi].positions_of(&schema);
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
        let v = &mut self.erd.views[vi];
        v.design = Some(Box::new(DesignState::new(doc)));
        v.timeline = None;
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
        self.erd.views[vi].design.as_deref_mut()
    }

    /// X3: "Edit in Design mode" on a read-only relation: seed a design
    /// (unless one is open) and open that FK's popover.
    pub(super) fn edit_relation_in_design(&mut self, vi: usize, table: &str, fk: &str) {
        if self.erd.views[vi].design.is_none() {
            self.new_design(vi, "", true);
        }
        let v = &mut self.erd.views[vi];
        v.design_on = true;
        v.rel_pop = None;
        let Some(ds) = v.design.as_mut() else {
            return;
        };
        let found = ds
            .doc
            .tables
            .iter()
            .filter(|t| t.qualified() == table)
            .find_map(|t| t.fks.iter().find(|f| f.name == fk).map(|f| (t.id, f.id)));
        if let Some((t, f)) = found {
            ds.sel_fk = Some((t, f));
            ds.pop = Some(Pop::fk(t, f));
        }
    }

    fn open_design(&mut self, vi: usize, name: &str) {
        let Some(ws) = self.ws_dir.clone() else {
            return;
        };
        let path = design_path(&ws, name);
        match std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|t| Design::from_json(&t).map_err(|e| e.to_string()))
        {
            Ok(doc) => {
                let v = &mut self.erd.views[vi];
                let mut ds = DesignState::new(doc);
                // X4: the .dbml beside it is the source when present.
                if let Some(text) = dbreak_config::files::read_text(&dbml_path(&path)) {
                    let (cp, d) = design_code::CodePane::from_text(text, &ds.doc);
                    if let Some(d) = d {
                        ds.doc = d;
                    }
                    ds.code = Some(cp);
                }
                v.design = Some(Box::new(ds));
                v.timeline = None;
                v.design_on = true;
                v.canvas.selected.clear();
                v.canvas.fit_pending = true;
            }
            Err(e) => self.notify(ToastKind::Error, format!("design not opened: {e}")),
        }
    }

    /// Write the design to the workspace (or, without one, where the user picks).
    fn save_design(&mut self, vi: usize, quiet: bool) {
        let Some(ds) = self.erd.views[vi].design.as_mut() else {
            return;
        };
        let body = match ds.doc.to_json() {
            Ok(b) => b,
            Err(e) => {
                self.notify(ToastKind::Error, format!("design not saved: {e}"));
                return;
            }
        };
        // The user's text as it stands (errors and all); the JSON keeps
        // the last good document.
        let dbml = ds
            .code
            .as_ref()
            .map(|c| c.text.clone())
            .unwrap_or_else(|| crate::erd::dbml::print::print(&ds.doc));
        let name = ds.doc.name.clone();
        let path = match self.ws_dir.clone() {
            Some(ws) => design_path(&ws, &name),
            None if quiet => return,
            None => match self.pick_save_path(&format!("{name}.design"), "json") {
                Some(p) => p,
                None => return,
            },
        };
        let dbml_path = dbml_path(&path);
        match write_atomic(&path, body).and_then(|()| write_atomic(&dbml_path, dbml)) {
            Ok(()) => {
                if let Some(ds) = self.erd.views[vi].design.as_mut() {
                    ds.saved_rev = ds.rev;
                }
                if !quiet {
                    self.notify(ToastKind::Success, format!("Saved design {name}"));
                }
            }
            Err(e) => self.notify(ToastKind::Error, format!("design not saved: {e}")),
        }
    }

    /// Quitting within the autosave delay must not lose the last edit.
    pub(super) fn flush_designs(&mut self) {
        if self.ws_dir.is_none() {
            return;
        }
        for vi in 0..self.erd.views.len() {
            if self.erd.views[vi]
                .design
                .as_ref()
                .is_some_and(|d| d.rev != d.saved_rev)
            {
                self.save_design(vi, true);
            }
        }
    }

    /// Every frame: autosave designs a moment after their last change.
    pub(super) fn tick_designs(&mut self, now: f64) {
        if self.ws_dir.is_none() {
            return;
        }
        for vi in 0..self.erd.views.len() {
            let due = self.erd.views[vi]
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
        let source = self.erd.views[vi].source.clone();
        let si = self.src_index(&source);
        let Some(ds) = self.erd.views[vi].design.as_mut() else {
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
        // X4: live enum types (loaded after the schema), so a DBML `Enum`
        // that exists is not created again.
        if let Some(i) = si {
            let live: Vec<(&String, &Vec<String>)> = self.sources[i]
                .enums
                .iter()
                .filter(|(k, _)| k.contains('.'))
                .collect();
            if live.len() != ds.current.enums.len() {
                ds.current.enums = live
                    .into_iter()
                    .enumerate()
                    .map(|(n, (k, vals))| {
                        let (schema, name) = k.split_once('.').unwrap_or(("", k));
                        crate::erd::design::DEnum {
                            id: n as u32 + 1,
                            schema: schema.to_owned(),
                            name: name.to_owned(),
                            values: vals
                                .iter()
                                .map(|v| crate::erd::design::DEnumValue {
                                    name: v.clone(),
                                    note: None,
                                })
                                .collect(),
                            pos: [0.0, 0.0],
                        }
                    })
                    .collect();
                ds.stmts_for = None;
            }
        }
        if ds.stmts_for.as_ref() != Some(&(ds.rev, key.clone())) {
            ds.changes = diff(&ds.current, &ds.doc);
            ds.stmts = ddl_gen::ddl_for(&ds.changes, db::dialect(engine));
            ds.stmts_for = Some((ds.rev, key));
        }
    }

    /// The canvas + side pane of a view in Design mode.
    pub(super) fn design_body(&mut self, ui: &mut egui::Ui, vi: usize) {
        if self.erd.views[vi].design.is_none() {
            self.design_start_page(ui, vi);
            return;
        }
        self.refresh_pending(vi);
        let p = pal(ui);
        let uid = self.erd.views[vi].uid;
        let source = self.erd.views[vi].source.clone();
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
        let code_default_w = if self.code_pane_w > 0.0 {
            self.code_pane_w
        } else {
            420.0
        };
        let mut code_w: Option<f32> = None;
        // X4: ⌥⌘E over the tab (or from inside the code pane).
        let code_focused = ui
            .ctx()
            .memory(|m| m.has_focus(design_code::editor_id(uid)));
        if (code_focused || ui.rect_contains_pointer(ui.max_rect()))
            && crate::keymap::take(ui.ctx(), crate::keymap::Cmd::ErdCodePane)
        {
            acts.push(DesignAct::ToggleCode);
        }

        let v = &mut self.erd.views[vi];
        let ds = v.design.as_mut().expect("design");
        let before = ds.doc.clone();
        let mut edit_key: Option<egui::Id> = None;

        // ---- keys: undo / redo / delete, X3 relation keys
        if !typing && !ds.read_only {
            use crate::keymap::Cmd;
            let km = crate::keymap::of(ui.ctx());
            let (redo, undo, del) = ui.input_mut(|i| {
                (
                    km.consume(i, Cmd::ErdRedo),
                    km.consume(i, Cmd::ErdUndo),
                    km.pressed(i, Cmd::ErdDelete),
                )
            });
            if redo {
                ds.redo();
            } else if undo {
                ds.undo();
            }
            if (undo || redo) && ds.doc != before {
                v.canvas.selected.retain(|&i| i < ds.doc.tables.len());
                ds.doc.sync_fks();
            }
            relation_keys(ui, ds, &mut v.canvas);
            if del {
                ds.pop = None;
                if let Some((t, f)) = ds.sel_fk.take() {
                    ds.doc.remove_fk(t, f);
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
            let side = ui.scope_id().with(("erd_design_side", uid));
            v.egui.panel(ui, side);
            egui::Panel::right(side)
                .resizable(true)
                .default_size(460.0)
                .min_size(300.0)
                .frame(
                    Frame::new()
                        .fill(p.surface)
                        .inner_margin(Margin::symmetric(S3 as i8, S2 as i8)),
                )
                .show(ui, |ui| {
                    let sel = v.canvas.selected.iter().next().copied();
                    // Follow what was just picked on the canvas.
                    if ds.side_seen != (ds.sel_fk, sel) {
                        if ds.sel_fk.is_some() && ds.sel_fk != ds.side_seen.0 {
                            ds.side_tab = SideTab::Relation;
                        } else if sel.is_some() && sel != ds.side_seen.1 {
                            ds.side_tab = SideTab::Table;
                        }
                        ds.side_seen = (ds.sel_fk, sel);
                    }
                    let n = ds.stmts.iter().filter(|s| s.runnable).count();
                    let ddl = if n == 0 {
                        "Pending DDL".to_owned()
                    } else {
                        format!("Pending DDL ({n})")
                    };
                    ui.horizontal(|ui| {
                        w::segmented(
                            ui,
                            &mut ds.side_tab,
                            &[
                                (
                                    SideTab::Table,
                                    "Table",
                                    true,
                                    "the selected table (or the design)",
                                ),
                                (SideTab::Relation, "Relation", true, "the selected line"),
                                (SideTab::Ddl, &ddl, true, "SQL for the target, live"),
                            ],
                        );
                    });
                    ui.add_space(S1);
                    if ds.side_tab == SideTab::Ddl {
                        pending_pane(ui, ds, &src_name, connected, &mut acts);
                        return;
                    }
                    let r =
                        if ds.sel_obj.is_some() && sel.is_none() && ds.side_tab == SideTab::Table {
                            obj_editor(ui, ds)
                        } else {
                            design_side(ui, ds, sel)
                        };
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

        // ---- X4: DBML code pane (left of the canvas)
        if v.code_on {
            if ds.code.is_none() {
                ds.code = Some(design_code::CodePane::from_design(&ds.doc));
            }
            let cp = ds.code.as_mut().expect("code pane");
            let single = v
                .canvas
                .selected
                .iter()
                .next()
                .copied()
                .filter(|_| v.canvas.selected.len() == 1);
            let hl = match ds.sel_fk {
                Some((_, f)) => cp.fk_span(f),
                None => single
                    .and_then(|i| ds.doc.tables.get(i))
                    .and_then(|t| cp.table_span(t.id)),
            };
            let pane = ui.scope_id().with(("erd_design_code", uid));
            v.egui.panel(ui, pane);
            let r = egui::Panel::left(pane)
                .resizable(true)
                .default_size(code_default_w)
                .min_size(260.0)
                .frame(
                    Frame::new()
                        .fill(p.surface)
                        .inner_margin(Margin::symmetric(S2 as i8, S2 as i8)),
                )
                .show(ui, |ui| {
                    design_code::code_pane(ui, cp, &ds.doc, uid, hl, now)
                });
            code_w = Some(r.response.rect.width().round());
            let po = r.inner;
            if let Some(id) = po.scroll {
                v.egui.scroll(id);
            }
            if po.replace {
                cp.replace_with(&ds.doc);
            }
            if let Some(fk) = po.fk {
                ds.sel_fk = Some(fk);
                v.canvas.selected.clear();
            } else if let Some(t) = po.table
                && let Some(i) = ds.doc.index_of(t)
            {
                v.canvas.selected = BTreeSet::from([i]);
                ds.sel_fk = None;
                if let Some(r) = ds.rects.get(i) {
                    v.canvas.center_on(r.center());
                }
            }
        }
        if let Some(cp) = ds.code.as_mut()
            && cp.due(now)
            && let Some(d) = cp.reparse(&ds.doc)
            && d != ds.doc
        {
            ds.doc = d;
            edit_key = Some(egui::Id::unique(("dbml_code_edit", uid)));
            v.canvas.selected.retain(|&i| i < ds.doc.tables.len());
        }

        // ---- canvas
        ds.model = ds.doc.to_model();
        if v.collapse_nm {
            ds.model.collapse_junctions();
        }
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
        v.canvas.popover = ds.pop.is_some() || ds.pick.is_some();
        // X3: lines map to FKs by id (two FKs may share a name).
        v.canvas.edge_selected = ds
            .sel_fk
            .and_then(|(_, f)| ds.model.relations.iter().position(|r| r.fk_id == Some(f)));
        // X4: groups, notes, enum nodes.
        v.canvas.extras = crate::erd::extras::build(&ds.doc, &ds.rects);
        v.canvas.extra_selected = ds.sel_obj.and_then(|o| obj_extra(&v.canvas.extras, o));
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
        if let Some((x, d)) = out.extra_drag {
            move_extra(&mut ds.doc, &v.canvas.extras, x, d);
            edit_key = Some(egui::Id::NULL.with(("erd_design_drag", ds.drag_seq)));
        }
        if let Some(x) = out.extra_clicked {
            ds.sel_obj = extra_obj(&v.canvas.extras, x);
            ds.sel_fk = None;
            v.canvas.selected.clear();
            ds.side_tab = SideTab::Table;
            v.side = true;
        } else if out.selection_changed || out.edge_clicked.is_some() || out.bg_clicked.is_some() {
            ds.sel_obj = None;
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
            if let Some(f) = r.fk_id
                && let Some(t) = ds.doc.fk_owner(f)
            {
                ds.sel_fk = Some((t, f));
                ds.pop = Some(Pop::fk(t, f));
                ds.note = None;
                v.canvas.selected.clear();
            } else if let Some(j) = r.junction
                && let Some(t) = ds.doc.tables.get(j)
            {
                ds.sel_fk = None;
                ds.pop = Some(Pop {
                    target: PopTarget::Junction(t.id),
                    ..Pop::fk(0, 0)
                });
            }
        } else if out.selection_changed && !v.canvas.selected.is_empty() {
            ds.sel_fk = None;
            v.side = true;
        }
        // X4: a click on the canvas moves the code pane to that block.
        if v.code_on
            && let Some(cp) = ds.code.as_mut()
        {
            let span = if out.edge_clicked.is_some() {
                ds.sel_fk.and_then(|(_, f)| cp.fk_span(f))
            } else if out.selection_changed && v.canvas.selected.len() == 1 {
                v.canvas
                    .selected
                    .iter()
                    .next()
                    .and_then(|&i| ds.doc.tables.get(i))
                    .and_then(|t| cp.table_span(t.id))
            } else {
                None
            };
            if let Some(s) = span {
                cp.goto = Some((s.start..s.start, false));
            }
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
                ds.pop = Some(Pop::fk(from.0, fk));
                v.canvas.selected.clear();
            }
        }
        if let Some((k, end, (tj, cj))) = out.retarget
            && let Some(f) = ds.model.relations.get(k).and_then(|r| r.fk_id)
            && let Some(t) = ds.doc.fk_owner(f)
            && let Some(to) = ds
                .doc
                .tables
                .get(tj)
                .and_then(|x| Some((x.id, x.columns.get(cj)?.id)))
        {
            ds.note = ds
                .doc
                .retarget_fk(t, f, end, to)
                .err()
                .map(|e| e.to_string());
            ds.sel_fk = Some((t, f));
            ds.pop = Some(Pop::fk(t, f));
        }
        if let Some((drag, card, at)) = out.drop_pick {
            let table = card.and_then(|i| ds.doc.tables.get(i)).map(|t| t.id);
            let what = match drag {
                Drag::Link(ti, ci) => ds
                    .doc
                    .tables
                    .get(ti)
                    .and_then(|t| Some(PickFor::Link(t.id, t.columns.get(ci)?.id))),
                Drag::End(k, end) => ds
                    .model
                    .relations
                    .get(k)
                    .and_then(|r| r.fk_id)
                    .and_then(|f| Some(PickFor::End(ds.doc.fk_owner(f)?, f, end))),
            };
            if let Some(what) = what {
                // The child end stays in its table: list that table's columns.
                let table = match what {
                    PickFor::End(t, _, End::Child) => Some(t),
                    _ => table,
                };
                ds.pick = Some(Pick {
                    what,
                    table,
                    at,
                    fresh: true,
                });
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
                    .button(format!("{}  Group the selected tables", icon::SELECTION))
                    .clicked()
                {
                    let ids: Vec<u32> = v
                        .canvas
                        .selected
                        .iter()
                        .filter_map(|&i| ds.doc.tables.get(i).map(|t| t.id))
                        .collect();
                    add_obj(ds, Obj::Group(0), ids);
                    v.canvas.selected.clear();
                    v.side = true;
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
        let side_key = relation_popover(ui, ds, &v.canvas);
        if side_key.0.is_some() {
            edit_key = side_key.0;
        }
        if side_key.1 {
            v.side = true;
        }
        pick_popup(ui, ds, &v.canvas);

        // ---- record the change (one undo step per field / drag)
        // FK flags follow the columns (null / unique edited in the table).
        ds.doc.sync_fks();
        if ds.read_only {
            // X5: a snapshot stays what the migrations made.
            ds.doc = before.clone();
            ds.placing = false;
        }
        if !history_moved && ds.doc != before {
            ds.changed(before, edit_key, now);
        }
        v.canvas.selected.retain(|&i| i < ds.doc.tables.len());
        // X4: the code follows every change made outside it.
        if let Some(cp) = ds.code.as_mut() {
            cp.follow(&ds.doc);
        }
        if let Some(w) = code_w {
            self.code_pane_w = w;
        }

        for a in acts {
            self.design_act(vi, a);
        }
    }

    pub(super) fn design_act(&mut self, vi: usize, a: DesignAct) {
        match a {
            DesignAct::New(name) => {
                self.new_design(vi, &name, false);
            }
            DesignAct::Seed => {
                self.new_design(vi, "", true);
            }
            DesignAct::Open(name) => self.open_design(vi, &name),
            DesignAct::Save => self.save_design(vi, false),
            DesignAct::Apply
                if self.erd.views[vi]
                    .design
                    .as_ref()
                    .is_some_and(|d| d.read_only) =>
            {
                self.notify(ToastKind::Info, "go back to HEAD on the timeline to apply");
            }
            DesignAct::Apply => self.apply_design(vi, None),
            DesignAct::FromSql(path) => self.design_from_sql_file(vi, path),
            DesignAct::Migrations => self.open_migrations(vi, None),
            DesignAct::ExportMigration => self.open_export_migration(vi),
            DesignAct::Generate => {
                if let Some(ds) = &self.erd.views[vi].design {
                    let doc = ds.doc.clone();
                    let source = self.erd.views[vi].source.clone();
                    self.open_generator_for_design(&doc, source);
                }
            }
            DesignAct::Snapshot(label) => self.save_snapshot(vi, &label),
            DesignAct::CompareSnapshot(path) => self.compare_snapshot(vi, &path),
            DesignAct::CopyDdl => {
                if let Some(ds) = &self.erd.views[vi].design {
                    let text = ddl_gen::script(&ds.stmts);
                    self.ctx.copy_text(text);
                    self.notify(ToastKind::Success, "Copied the pending DDL");
                }
            }
            DesignAct::SaveSql => {
                let Some(ds) = &self.erd.views[vi].design else {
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
                let v = &mut self.erd.views[vi];
                v.design = None;
                v.canvas.selected.clear();
                v.canvas.fit_pending = true;
            }
            DesignAct::ToggleCode => {
                let v = &mut self.erd.views[vi];
                v.code_on = !v.code_on;
                if v.code_on
                    && let Some(ds) = v.design.as_mut()
                    && ds.code.is_none()
                {
                    ds.code = Some(design_code::CodePane::from_design(&ds.doc));
                }
            }
            DesignAct::ImportDbml(path) => self.import_dbml(vi, path),
            DesignAct::ExportDbml => {
                let Some(ds) = &self.erd.views[vi].design else {
                    return;
                };
                let text = design_dbml(ds);
                let name = ds.doc.name.clone();
                if let Some(path) = self.pick_save_path(&name, "dbml") {
                    self.write_export(&path, text.as_bytes());
                }
            }
            DesignAct::CopyDbml => {
                if let Some(ds) = &self.erd.views[vi].design {
                    self.ctx.copy_text(design_dbml(ds));
                    self.notify(ToastKind::Success, "Copied the design as DBML");
                }
            }
            DesignAct::CopyMermaid => {
                if let Some(ds) = &self.erd.views[vi].design {
                    self.ctx
                        .copy_text(crate::erd::dbml::mermaid::mermaid(&ds.doc));
                    self.notify(ToastKind::Success, "Copied a Mermaid erDiagram");
                }
            }
            DesignAct::SaveMermaid => {
                let Some(ds) = &self.erd.views[vi].design else {
                    return;
                };
                let text = crate::erd::dbml::mermaid::mermaid(&ds.doc);
                let name = ds.doc.name.clone();
                if let Some(path) = self.pick_save_path(&name, "mmd") {
                    self.write_export(&path, text.as_bytes());
                }
            }
        }
    }

    /// Write an export file and say so.
    fn write_export(&mut self, path: &std::path::Path, body: &[u8]) {
        match export::write_file(path, body) {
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

    /// X4: read a `.dbml` file into view `vi`'s design (a new one when
    /// none is open). A clean file replaces the document (one undo step);
    /// with errors the text opens in the code pane and the diagram waits.
    pub(super) fn import_dbml(&mut self, vi: usize, path: Option<std::path::PathBuf>) {
        let path = match path {
            Some(p) => p,
            None if self.demo.is_some() || self.screenshot_path.is_some() => return,
            None => match rfd::FileDialog::new()
                .add_filter("DBML", &["dbml"])
                .pick_file()
            {
                Some(p) => p,
                None => return,
            },
        };
        // Capped (S5b #48): the parse below runs on the UI thread.
        let text = match dbreak_core::limits::read_text_capped(
            &path,
            "DBML file",
            dbreak_core::limits::MAX_DBML_FILE_BYTES,
        ) {
            Ok(t) => t,
            Err(e) => {
                self.notify(ToastKind::Error, format!("not read: {e}"));
                return;
            }
        };
        if self.erd.views[vi].design.is_none() {
            let name = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.new_design(vi, &name, false);
        }
        let now = self.ctx.input(|i| i.time);
        let v = &mut self.erd.views[vi];
        let Some(ds) = v.design.as_mut() else {
            return;
        };
        let (cp, doc) = design_code::CodePane::from_text(text, &ds.doc);
        let errors = cp.problems.iter().filter(|p| p.error).count();
        ds.code = Some(cp);
        v.code_on = true;
        if let Some(doc) = doc {
            let before = std::mem::replace(&mut ds.doc, doc);
            ds.changed(before, None, now);
            v.canvas.selected.clear();
            v.canvas.fit_pending = true;
        }
        let file = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if errors > 0 {
            self.notify(
                ToastKind::Error,
                format!("{file}: {errors} error(s), see the code pane"),
            );
        } else {
            self.notify(ToastKind::Success, format!("Imported {file}"));
        }
    }

    /// Apply pressed (`confirmed` = `None`) or confirmed (`Some`: the
    /// statements the dialog showed): prod guard, access mode, confirmation,
    /// then the request.
    pub(super) fn apply_design(&mut self, vi: usize, confirmed: Option<Vec<String>>) {
        let source = self.erd.views[vi].source.clone();
        let Some(si) = self.src_index(&source) else {
            return;
        };
        let Some(ds) = self.erd.views[vi].design.as_ref() else {
            return;
        };
        let current = ds.runnable();
        let notes = ds.stmts.len() - current.len();
        if current.is_empty() || ds.applying.is_some() {
            return;
        }
        // S5a (#69): send exactly what the dialog showed; a design that
        // changed meanwhile (debounced code-pane edit, schema reload) is
        // not applied.
        let shown = confirmed;
        let confirmed = shown.is_some();
        let statements = match confirm::confirmed_statements(shown, current) {
            Ok(s) => s,
            Err(msg) => {
                if let Some(ds) = self.erd.views[vi].design.as_mut() {
                    ds.error = Some(msg.clone());
                }
                self.log(msg.clone(), false);
                self.notify(ToastKind::Error, msg);
                return;
            }
        };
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
            if let Some(ds) = self.erd.views[vi].design.as_mut() {
                ds.error = Some(msg.clone());
            }
            self.log(msg, false);
            self.notify(ToastKind::Error, "refused: read-only data source");
            return;
        }
        // S5a (#47): the access mode's own rule, as in the console
        // (read-write refuses DDL).
        if let Some(msg) = self.apply_refusal(si, &statements) {
            if let Some(ds) = self.erd.views[vi].design.as_mut() {
                ds.error = Some(msg);
            }
            return;
        }
        let src = &self.sources[si];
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
            // A dropped table or column says so, and asks for ⌘↵, as it does
            // from a console.
            let texts: Vec<sql::Statement> = statements
                .iter()
                .map(|s| sql::Statement {
                    range: 0..s.len(),
                    text: s.clone(),
                })
                .collect();
            let findings = self.lint_for(Some(si), d.flavor(), &texts);
            self.dialogs.confirm = Some(Confirm {
                what: confirm::ConfirmWhat::ApplyDesign {
                    erd: self.erd.views[vi].uid,
                    statements: statements.clone(),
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
                findings,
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
                self.erd.views[vi]
                    .design
                    .as_ref()
                    .map(|d| d.doc.name.clone())
                    .unwrap_or_default(),
                statements.len()
            ),
            false,
        );
        if let Some(ds) = self.erd.views[vi].design.as_mut() {
            ds.applying = Some(id);
            ds.applied_doc = Some(ds.doc.sent_to(&ds.current));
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
            .erd
            .views
            .iter()
            .position(|v| v.design.as_ref().is_some_and(|d| d.applying == Some(id)))
        else {
            return;
        };
        let source = self.erd.views[vi].source.clone();
        let Some(ds) = self.erd.views[vi].design.as_mut() else {
            return;
        };
        ds.applying = None;
        let sent = ds.applied_doc.take();
        match failed {
            None => {
                ds.applied(&sent.unwrap_or_else(|| ds.doc.clone()));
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
                // `log` with an error also toasts it (one toast, with the reason).
                self.log(msg, true);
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
        let source = self.erd.views[vi].source.clone();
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
                        .hint_text(w::hint("design name"))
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
            ui.horizontal(|ui| {
                let w = 330.0;
                ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
                if ui
                    .button(format!("{}  From SQL file…", icon::FILE_SQL))
                    .on_hover_text("CREATE TABLE / ALTER … read into a design (never run)")
                    .clicked()
                {
                    act = Some(DesignAct::FromSql(None));
                }
                if ui
                    .button(format!(
                        "{}  Import migrations…",
                        icon::CLOCK_COUNTER_CLOCKWISE
                    ))
                    .on_hover_text("a migration folder: a design per step + a timeline")
                    .clicked()
                {
                    act = Some(DesignAct::Migrations);
                }
            });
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

    #[cfg(feature = "demo")]
    /// Demo modes `design` (blank, 3 tables + 2 FKs) and `design-alter`
    /// (seeded from `shop`, one column renamed and one added).
    pub(super) fn design_demo(&mut self, ctx: &egui::Context, mode: &str) {
        match self.demo_state {
            DemoStep::Start => {
                let need_shop = mode != "design";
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
                self.demo_state = DemoStep::Step(1);
            }
            DemoStep::Step(1) => {
                let Some(vi) = self.erd.views.len().checked_sub(1) else {
                    return;
                };
                if !self.erd.views[vi].settled() {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    return;
                }
                if mode == "design-relation" || mode == "design-nm" {
                    // X3: the orders → customers line with its popover, or
                    // a wishlists junction drawn as one N:M line.
                    let Some(ds) = self.new_design(vi, "shop", true) else {
                        return;
                    };
                    let id_of = |d: &Design, n: &str| d.table_named(n).map(|t| t.id);
                    let mut nm = false;
                    if mode == "design-relation" {
                        let found = id_of(&ds.doc, "orders")
                            .zip(id_of(&ds.doc, "customers"))
                            .and_then(|(o, c)| {
                                ds.doc
                                    .table(o)
                                    .and_then(|t| t.fks.iter().find(|f| f.ref_table == c))
                                    .map(|f| (o, f.id))
                            });
                        if let Some((t, f)) = found {
                            ds.sel_fk = Some((t, f));
                            ds.pop = Some(Pop::fk(t, f));
                        }
                    } else if let (Some(c), Some(p)) =
                        (id_of(&ds.doc, "customers"), id_of(&ds.doc, "products"))
                        && let Some(j) = ds.doc.add_junction(c, p, Some("wishlists"))
                    {
                        nm = true;
                        ds.pop = Some(Pop {
                            target: PopTarget::Junction(j),
                            fresh: true,
                            flip_ask: false,
                            nm: None,
                        });
                    }
                    if nm {
                        self.erd.views[vi].collapse_nm = true;
                    }
                } else if mode == "design-groups" {
                    // X4: two table groups, a sticky note, an enum node
                    // linked to orders.status, two header colours.
                    if let Some(ds) = self.new_design(vi, "shop", true) {
                        demo_groups(ds);
                    }
                    self.erd.views[vi].side = false;
                } else if mode == "design-code" {
                    // X4: the code pane beside the diagram, caret in
                    // `orders`, one broken line further down.
                    let Some(ds) = self.new_design(vi, "shop", true) else {
                        return;
                    };
                    let mut cp = design_code::CodePane::from_design(&ds.doc);
                    let last = ds.doc.tables.iter().rev().find(|t| t.name != "orders");
                    if let Some(span) = last.and_then(|t| cp.table_span(t.id))
                        && let Some(nl) = cp.text[span.clone()].find('\n')
                    {
                        cp.text
                            .insert_str(span.start + nl + 1, "  discount_pct [not null]\n");
                    }
                    cp.reparse(&ds.doc);
                    let mut selected = None;
                    if let Some(o) = ds.doc.table_named("orders") {
                        if let Some(s) = cp.table_span(o.id) {
                            let at = s.start + cp.text[s.clone()].find('\n').map_or(0, |n| n + 3);
                            cp.goto = Some((at..at, true));
                        }
                        selected = ds.doc.index_of(o.id);
                    }
                    ds.code = Some(cp);
                    self.tool_collapse = Some(Some(false));
                    self.focus_tool = Some(Tab::Problems);
                    let v = &mut self.erd.views[vi];
                    v.side = false;
                    v.code_on = true;
                    if let Some(i) = selected {
                        v.canvas.selected = BTreeSet::from([i]);
                    }
                } else if mode == "migrations" || mode == "timeline" || mode == "export-migration" {
                    // X5: the bundled golang-migrate folder (6 steps on the
                    // shop schema): the window after import, or the
                    // timeline at step 4 with its highlights.
                    let folder = crate::env::var("MIGRATIONS")
                        .unwrap_or_else(|| "demo/migrations/golang-migrate".into());
                    self.open_migrations(vi, Some(std::path::PathBuf::from(folder)));
                    if mode == "migrations" {
                        if let Some(d) = self.dialogs.migrations_dlg.as_mut() {
                            d.select(3);
                        }
                        self.erd.views[vi].frames = 0;
                        self.demo_state = DemoStep::Step(5);
                        return;
                    }
                    if let Some(d) = self.dialogs.migrations_dlg.take() {
                        self.open_timeline(d);
                    }
                    let v = &mut self.erd.views[vi];
                    if mode == "export-migration" {
                        // X5: HEAD edited (a column added), Export open.
                        if let Some(ds) = v.design.as_mut()
                            && let Some(t) = ds.doc.table_named("orders").map(|t| t.id)
                            && let Some(c) = ds.doc.add_column(t)
                            && let Some(col) = ds.doc.table_mut(t).and_then(|x| x.col_mut(c))
                        {
                            col.name = "coupon_code".into();
                            col.ty = PType::Varchar(40);
                        }
                        self.open_export_migration(vi);
                        if let Some(d) = self.dialogs.export_mig_dlg.as_mut() {
                            d.set_name("add_coupon_code");
                        }
                        self.erd.views[vi].side = false;
                    } else {
                        migrations::goto(v, 4);
                        v.side = false;
                    }
                } else if mode == "design-alter" {
                    let Some(ds) = self.new_design(vi, "shop", true) else {
                        return;
                    };
                    let doc = &mut ds.doc;
                    let mut selected = None;
                    if let Some(t) = doc.table_named_mut("customers") {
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
                        selected = doc.index_of(tid);
                    }
                    if let Some(i) = selected {
                        self.erd.views[vi].canvas.selected = BTreeSet::from([i]);
                    }
                } else {
                    let Some(ds) = self.new_design(vi, "bakery", false) else {
                        return;
                    };
                    demo_bakery(&mut ds.doc);
                    let breads = ds.doc.table_named("breads").map(|t| t.id);
                    if let Some(i) = breads.and_then(|id| ds.doc.index_of(id)) {
                        self.erd.views[vi].canvas.selected = BTreeSet::from([i]);
                    }
                }
                self.erd.views[vi].canvas.fit_pending = true;
                self.demo_state = DemoStep::Step(2);
            }
            DemoStep::Step(2) => {
                let ready = self.erd.views.last().is_some_and(|v| {
                    !v.canvas.fit_pending && v.design.as_ref().is_some_and(|d| d.frames > 6)
                });
                if ready && (mode == "design-relation" || mode == "design-nm") {
                    // Zoom onto the popover's line so the shot reads.
                    let v = self.erd.views.last_mut().expect("erd");
                    let ds = v.design.as_mut().expect("design");
                    let target = ds.pop.as_ref().map(|p| p.target);
                    let rel = ds.model.relations.iter().find(|r| match target {
                        Some(PopTarget::Fk(_, f)) => r.fk_id == Some(f),
                        Some(PopTarget::Junction(j)) => {
                            ds.doc.index_of(j).is_some_and(|j| r.junction == Some(j))
                        }
                        None => false,
                    });
                    if let Some(r) = rel
                        && r.from < ds.rects.len()
                        && r.to < ds.rects.len()
                    {
                        let c = eg::chip_center(&eg::edge(&ds.model, r, &ds.rects, Shown::All));
                        v.canvas.zoom = 0.8;
                        v.canvas.center_on(c + vec2(-80.0, 60.0));
                    }
                    ds.frames = 0;
                    v.side = false;
                    self.demo_state = DemoStep::Step(4);
                } else if ready && mode == "design-groups" {
                    // Close enough to read the cards, nodes and labels.
                    let v = self.erd.views.last_mut().expect("erd");
                    v.canvas.zoom = 0.6;
                    v.canvas.center_on(Pos2::new(700.0, 380.0));
                    if let Some(ds) = v.design.as_mut() {
                        ds.frames = 0;
                    }
                    self.demo_state = DemoStep::Step(4);
                } else if ready {
                    self.demo_state = DemoStep::Ready;
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                }
            }
            DemoStep::Step(5) => {
                // The migrations window: a few frames to lay out.
                if self.erd.views.last().is_some_and(|v| v.frames > 8) {
                    self.demo_state = DemoStep::Ready;
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                }
            }
            DemoStep::Step(4) => {
                if self
                    .erd
                    .views
                    .last()
                    .and_then(|v| v.design.as_ref())
                    .is_some_and(|d| d.frames > 6)
                {
                    self.demo_state = DemoStep::Ready;
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                }
            }
            _ => {}
        }
    }
}

#[cfg(any(test, feature = "demo"))]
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

/// X3: the design side pane's tabs (Delete table is never covered).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SideTab {
    Table,
    Relation,
    Ddl,
}

/// X3: relation keys (all through `keymap.rs`): with the popover open
/// `1` `2` `3` = 1:1 / 1:N / N:M, `N` = parent required on / off, `⇧F` =
/// flip; `Enter` opens the popover of the selected line; `Tab` / `⇧Tab`
/// walk the lines of the selected table; `R` = new relation from the
/// selected table(s).
fn relation_keys(ui: &egui::Ui, ds: &mut DesignState, canvas: &mut Canvas) {
    use crate::keymap::Cmd;
    let km = crate::keymap::of(ui.ctx());
    let (enter, one, two, three, null, flip, new_rel) = ui.input(|i| {
        (
            km.pressed(i, Cmd::ErdOpenRelation),
            km.pressed(i, Cmd::ErdOneToOne),
            km.pressed(i, Cmd::ErdOneToMany),
            km.pressed(i, Cmd::ErdManyToMany),
            km.pressed(i, Cmd::ErdToggleRequired),
            km.pressed(i, Cmd::ErdFlip),
            km.pressed(i, Cmd::ErdNewRelation),
        )
    });
    if let Some(Pop {
        target: PopTarget::Fk(t, f),
        ..
    }) = ds.pop.clone()
    {
        if one || two {
            let c = if one {
                Cardinality::OneToOne
            } else {
                Cardinality::OneToMany
            };
            ds.note = ds.doc.set_cardinality(t, f, c).err().map(|e| e.to_string());
            if let Some(p) = ds.pop.as_mut() {
                p.nm = None;
            }
        }
        if three {
            let name = nm_default(&ds.doc, t, f);
            if let Some(p) = ds.pop.as_mut() {
                p.nm = Some(name);
            }
        }
        if null {
            let req = ds.doc.fk(t, f).is_some_and(|x| x.parent_required);
            ds.note = ds
                .doc
                .set_parent_required(t, f, !req)
                .err()
                .map(|e| e.to_string());
        }
        if flip {
            do_flip(ds, t, f);
        }
    } else if enter && let Some((t, f)) = ds.sel_fk {
        ds.pop = Some(Pop::fk(t, f));
    }
    // Tab / ⇧Tab: the lines touching the selected table, in turn.
    let table = canvas
        .selected
        .iter()
        .next()
        .and_then(|&i| ds.doc.tables.get(i))
        .map(|t| t.id)
        .filter(|_| canvas.selected.len() == 1);
    if let Some(tid) = table {
        let (next, prev) = ui.input_mut(|i| {
            (
                km.consume(i, Cmd::ErdNextRelation),
                km.consume(i, Cmd::ErdPrevRelation),
            )
        });
        if next || prev {
            let lines: Vec<(u32, u32)> = ds
                .doc
                .tables
                .iter()
                .flat_map(|t| t.fks.iter().map(move |f| (t.id, f.id, f.ref_table)))
                .filter(|(t, _, r)| *t == tid || *r == tid)
                .map(|(t, f, _)| (t, f))
                .collect();
            if !lines.is_empty() {
                let at = ds.sel_fk.and_then(|s| lines.iter().position(|x| *x == s));
                let n = lines.len();
                let k = match (at, next) {
                    (None, true) => 0,
                    (None, false) => n - 1,
                    (Some(a), true) => (a + 1) % n,
                    (Some(a), false) => (a + n - 1) % n,
                };
                ds.sel_fk = Some(lines[k]);
                ds.pop = None;
                if let Some(r) = ds
                    .model
                    .relations
                    .iter()
                    .find(|r| r.fk_id == Some(lines[k].1))
                    && r.to < ds.rects.len()
                    && r.from < ds.rects.len()
                {
                    let e = eg::edge(&ds.model, r, &ds.rects, Shown::All);
                    canvas.center_on(eg::chip_center(&e));
                }
            }
        }
    }
    if new_rel {
        let sel: Vec<u32> = canvas
            .selected
            .iter()
            .filter_map(|&i| ds.doc.tables.get(i).map(|t| t.id))
            .collect();
        let anchor = canvas
            .anchor
            .and_then(|i| ds.doc.tables.get(i))
            .map(|t| t.id);
        match sel.as_slice() {
            [a, b] => {
                let (child, parent) = if anchor == Some(*b) {
                    (*b, *a)
                } else {
                    (*a, *b)
                };
                match ds.doc.add_relation(child, parent) {
                    Some(f) => {
                        ds.sel_fk = Some((child, f));
                        ds.pop = Some(Pop::fk(child, f));
                        canvas.selected.clear();
                    }
                    None => {
                        ds.note = Some("the parent needs a one-column primary key".into());
                    }
                }
            }
            [child] => {
                ds.pick = Some(Pick {
                    what: PickFor::NewRelation(*child),
                    table: None,
                    at: canvas.view_rect().center(),
                    fresh: true,
                });
            }
            _ => {}
        }
    }
}

/// `orders_customers` for an N:M made from FK `orders → customers`.
fn nm_default(d: &Design, tid: u32, fid: u32) -> String {
    let child = d.table(tid).map(|t| t.name.clone()).unwrap_or_default();
    let parent = d
        .fk(tid, fid)
        .and_then(|f| d.table(f.ref_table))
        .map(|t| t.name.clone())
        .unwrap_or_default();
    d.unique_table_name(&format!("{child}_{parent}"))
}

/// Flip (asks once when it would add a column).
fn do_flip(ds: &mut DesignState, tid: u32, fid: u32) {
    let asks = ds.doc.flip_adds_column(tid, fid);
    let asked = ds.pop.as_ref().is_some_and(|p| p.flip_ask);
    if asks.is_some() && !asked {
        if let Some(p) = ds.pop.as_mut() {
            p.flip_ask = true;
        } else {
            ds.pop = Some(Pop {
                flip_ask: true,
                ..Pop::fk(tid, fid)
            });
        }
        return;
    }
    let parent = ds.doc.fk(tid, fid).map(|f| f.ref_table);
    match (ds.doc.flip_fk(tid, fid), parent) {
        (Some(g), Some(parent)) => {
            ds.sel_fk = Some((parent, g));
            ds.pop = Some(Pop {
                fresh: false,
                ..Pop::fk(parent, g)
            });
            ds.note = None;
        }
        _ => ds.note = Some("flip needs a one-column primary key on the child".into()),
    }
}

/// What the relation form asks for.
#[derive(Default)]
struct FormOut {
    /// Text field being edited (one undo step per field).
    key: Option<egui::Id>,
    /// "Details": show the side pane.
    side: bool,
    close: bool,
}

/// X3: the relation editor, in the popover (`compact`) and the side pane:
/// cardinality, required both ways, on delete / update, name, columns,
/// flip, delete. Every change is a document edit (one undo step).
fn relation_form(
    ui: &mut egui::Ui,
    ds: &mut DesignState,
    tid: u32,
    fid: u32,
    compact: bool,
) -> FormOut {
    let p = pal(ui);
    let mut out = FormOut::default();
    let engine = ds.doc.engine;
    let (Some(t), Some(f)) = (ds.doc.table(tid).cloned(), ds.doc.fk(tid, fid).cloned()) else {
        ds.sel_fk = None;
        out.close = true;
        return out;
    };
    let Some(rt) = ds.doc.table(f.ref_table).cloned() else {
        out.close = true;
        return out;
    };
    let names = |tab: &DTable, ids: &[u32]| -> Vec<String> {
        ids.iter()
            .filter_map(|i| tab.col(*i).map(|c| c.name.clone()))
            .collect()
    };
    let (from, to) = (names(&t, &f.columns), names(&rt, &f.ref_columns));
    let dim = |s: String| RichText::new(s).size(FS_SMALL).color(p.text_faint);
    let (one, par) = (singular(&t.name), singular(&rt.name));
    ui.label(
        RichText::new(format!(
            "{}.{}  →  {}.{}",
            t.name,
            from.join(", "),
            rt.name,
            to.join(", ")
        ))
        .monospace()
        .color(p.text),
    );
    let a = if f.parent_required {
        format!("Each {one} has one {par}")
    } else {
        format!("Each {one} has zero or one {par}")
    };
    let b = match (f.cardinality, f.child_required) {
        (Cardinality::OneToOne, _) => format!("a {par} has at most one {one}"),
        (_, true) => format!("a {par} has one or more {}", t.name),
        _ => format!("a {par} has many {}", t.name),
    };
    ui.label(RichText::new(format!("{a} · {b}")).color(p.text_dim));

    // Cardinality.
    let nm_open = compact && ds.pop.as_ref().is_some_and(|x| x.nm.is_some());
    let mut card = if nm_open {
        Cardinality::ManyToMany
    } else {
        f.cardinality
    };
    let km = crate::keymap::of(ui.ctx());
    let k = |c: crate::keymap::Cmd| km.label(c);
    let tips = [
        format!(
            "unique FK: a {par} has at most one {one} ({})",
            k(crate::keymap::Cmd::ErdOneToOne)
        ),
        format!(
            "a {par} has many {} ({})",
            t.name,
            k(crate::keymap::Cmd::ErdOneToMany)
        ),
        format!(
            "many to many through a junction table ({})",
            k(crate::keymap::Cmd::ErdManyToMany)
        ),
    ];
    ui.horizontal(|ui| {
        ui.label(dim("cardinality".into()));
        if w::segmented(
            ui,
            &mut card,
            &[
                (Cardinality::OneToOne, "1:1", true, &tips[0]),
                (Cardinality::OneToMany, "1:N", true, &tips[1]),
                (Cardinality::ManyToMany, "N:M", true, &tips[2]),
            ],
        ) {
            match card {
                Cardinality::ManyToMany if compact => {
                    let name = nm_default(&ds.doc, tid, fid);
                    if let Some(x) = ds.pop.as_mut() {
                        x.nm = Some(name);
                    }
                }
                Cardinality::ManyToMany => {
                    let name = nm_default(&ds.doc, tid, fid);
                    match ds.doc.make_many_to_many(tid, fid, Some(&name)) {
                        Some(_) => {
                            ds.sel_fk = None;
                            out.close = true;
                        }
                        None => {
                            ds.note =
                                Some("N:M needs a one-column primary key on both tables".into())
                        }
                    }
                }
                c => {
                    if let Some(x) = ds.pop.as_mut() {
                        x.nm = None;
                    }
                    ds.note = ds
                        .doc
                        .set_cardinality(tid, fid, c)
                        .err()
                        .map(|e| e.to_string());
                }
            }
        }
    });
    if nm_open {
        let mut name = ds
            .pop
            .as_ref()
            .and_then(|x| x.nm.clone())
            .unwrap_or_default();
        let mut create = false;
        ui.horizontal(|ui| {
            ui.label(dim("junction".into()));
            let r = ui.add(
                egui::TextEdit::singleline(&mut name)
                    .desired_width(150.0)
                    .id_salt("erd_nm_name"),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                create = true;
            }
            if w::primary_button(ui, !name.trim().is_empty(), icon::PLUS, "Create").clicked() {
                create = true;
            }
        });
        ui.label(dim(format!(
            "new table {} with {}_id + {}_id; this FK goes, its column stays",
            name.trim(),
            one,
            par
        )));
        if let Some(x) = ds.pop.as_mut() {
            x.nm = Some(name.clone());
        }
        if create {
            match ds.doc.make_many_to_many(tid, fid, Some(&name)) {
                Some(j) => {
                    ds.sel_fk = None;
                    ds.pop = Some(Pop {
                        target: PopTarget::Junction(j),
                        fresh: false,
                        flip_ask: false,
                        nm: None,
                    });
                }
                None => ds.note = Some("N:M needs a one-column primary key on both tables".into()),
            }
            return out;
        }
    }

    // Required, both ways.
    let mut req = f.parent_required;
    if ui
        .checkbox(&mut req, format!("Every {one} must have a {par}"))
        .on_hover_text(format!(
            "NOT NULL on {} ({})",
            from.join(", "),
            k(crate::keymap::Cmd::ErdToggleRequired)
        ))
        .changed()
    {
        ds.note = ds
            .doc
            .set_parent_required(tid, fid, req)
            .err()
            .map(|e| e.to_string());
    }
    ui.label(dim(if req {
        format!("    {} is NOT NULL", from.join(", "))
    } else {
        format!("    {} may be NULL", from.join(", "))
    }));
    let mut child_req = f.child_required;
    if ui
        .checkbox(
            &mut child_req,
            format!("Every {par} has at least one {one}"),
        )
        .on_hover_text("SQL cannot enforce this; it only changes the line's mark")
        .changed()
        && let Some(x) = ds.doc.fk_mut(tid, fid)
    {
        x.child_required = child_req;
    }
    ui.label(dim("    documentation only, no SQL".into()));

    // Rules, name, columns.
    egui::Grid::new(("erd_rel_grid", compact))
        .num_columns(2)
        .spacing([S2, 5.0])
        .show(ui, |ui| {
            if let Some(x) = ds.doc.fk_mut(tid, fid) {
                ui.label(dim("on delete".into()));
                action_combo(ui, &format!("rel_del_{compact}"), &mut x.on_delete);
                ui.end_row();
                ui.label(dim("on update".into()));
                action_combo(ui, &format!("rel_upd_{compact}"), &mut x.on_update);
                ui.end_row();
                ui.label(dim("name".into()));
                let r = ui.add(
                    egui::TextEdit::singleline(&mut x.name)
                        .desired_width(200.0)
                        .id_salt(("rel_name", compact)),
                );
                field(r, &mut out.key);
                ui.end_row();
            }
            if f.columns.len() == 1 {
                let pick = |ui: &mut egui::Ui, salt: &str, tab: &DTable, cur: u32| -> Option<u32> {
                    let mut chosen = None;
                    egui::ComboBox::from_id_salt((salt, compact))
                        .selected_text(tab.col(cur).map(|c| c.name.clone()).unwrap_or_default())
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for c in &tab.columns {
                                if ui.selectable_label(c.id == cur, &c.name).clicked()
                                    && c.id != cur
                                {
                                    chosen = Some(c.id);
                                }
                            }
                        });
                    chosen
                };
                ui.label(dim(format!("{} column", t.name)));
                if let Some(c) = pick(ui, "rel_child_col", &t, f.columns[0]) {
                    ds.note = ds
                        .doc
                        .retarget_fk(tid, fid, End::Child, (tid, c))
                        .err()
                        .map(|e| e.to_string());
                }
                ui.end_row();
                ui.label(dim(format!("{} column", rt.name)));
                if let Some(c) = pick(ui, "rel_parent_col", &rt, f.ref_columns[0]) {
                    ds.note = ds
                        .doc
                        .retarget_fk(tid, fid, End::Parent, (rt.id, c))
                        .err()
                        .map(|e| e.to_string());
                }
                ui.end_row();
            }
        });

    // Warnings.
    let warn = |ui: &mut egui::Ui, text: String| {
        ui.label(
            RichText::new(format!("{}  {text}", icon::WARNING))
                .size(FS_SMALL)
                .color(p.yolk_text),
        );
    };
    if f.on_delete == FkAction::SetNull && f.parent_required {
        warn(ui, "on delete set null needs a nullable FK column".into());
        if ui.small_button("Make it nullable").clicked() {
            ds.note = ds
                .doc
                .set_parent_required(tid, fid, false)
                .err()
                .map(|e| e.to_string());
        }
    }
    let ref_unique = {
        let fake = crate::erd::design::DFk {
            columns: f.ref_columns.clone(),
            ..Default::default()
        };
        Design::fk_unique(&rt, &fake)
    };
    if !ref_unique {
        warn(
            ui,
            format!(
                "{}.{} must be unique: add a unique constraint",
                rt.name,
                to.join(", ")
            ),
        );
    }
    for (c, r) in f.columns.iter().zip(&f.ref_columns) {
        if let (Some(c), Some(r)) = (t.col(*c), rt.col(*r)) {
            let (a, b) = (
                crate::erd::design::effective(engine, c).0,
                crate::erd::design::effective(engine, r).0,
            );
            if a != b {
                warn(
                    ui,
                    format!("types differ: {} {a} vs {} {b}", c.name, r.name),
                );
            }
        }
    }
    if let Some(n) = &ds.note {
        warn(ui, n.clone());
    }

    // Buttons.
    ui.add_space(2.0);
    let asks = ds.doc.flip_adds_column(tid, fid);
    let asked = ds.pop.as_ref().is_some_and(|x| x.flip_ask);
    if asked && let Some(col) = &asks {
        ui.label(dim(format!(
            "Flip adds the column {col}. Click Flip again to go on."
        )));
    }
    ui.horizontal(|ui| {
        if ui
            .button(format!("{}  Flip", icon::ARROWS_LEFT_RIGHT))
            .on_hover_text(format!(
                "the FK moves to {} and points at {} ({})",
                rt.name,
                t.name,
                k(crate::keymap::Cmd::ErdFlip)
            ))
            .clicked()
        {
            do_flip(ds, tid, fid);
        }
        let del =
            egui::Button::new(RichText::new(format!("{}  Delete", icon::TRASH)).color(p.danger));
        if ui
            .add(del)
            .on_hover_text(format!(
                "remove this foreign key ({})",
                k(crate::keymap::Cmd::ErdDelete)
            ))
            .clicked()
        {
            ds.doc.remove_fk(tid, fid);
            ds.sel_fk = None;
            out.close = true;
        }
        if compact
            && ui
                .button(format!("Details {}", icon::CARET_RIGHT))
                .clicked()
        {
            out.side = true;
        }
    });
    out
}

/// X3: the popover pinned to the selected line's chip. Returns the text
/// field being edited and whether to show the side pane.
fn relation_popover(
    ui: &mut egui::Ui,
    ds: &mut DesignState,
    canvas: &Canvas,
) -> (Option<egui::Id>, bool) {
    let Some(pop) = ds.pop.clone() else {
        return (None, false);
    };
    let k = match pop.target {
        PopTarget::Fk(_, f) => ds.model.relations.iter().position(|r| r.fk_id == Some(f)),
        PopTarget::Junction(t) => ds.doc.index_of(t).and_then(|j| {
            ds.model
                .relations
                .iter()
                .position(|r| r.junction == Some(j))
        }),
    };
    let anchor = k.and_then(|k| {
        let r = &ds.model.relations[k];
        (r.from < ds.rects.len() && r.to < ds.rects.len())
            .then(|| eg::chip_center(&eg::edge(&ds.model, r, &ds.rects, Shown::All)))
    });
    let at = match (anchor, pop.target) {
        (Some(a), _) => canvas.world_to_screen(a),
        // A junction drawn expanded: pin to its card.
        (None, PopTarget::Junction(t)) => match ds.doc.index_of(t).and_then(|i| ds.rects.get(i)) {
            Some(r) => canvas.world_to_screen(r.right_center()),
            None => {
                ds.pop = None;
                return (None, false);
            }
        },
        (None, _) => {
            ds.pop = None;
            return (None, false);
        }
    };
    let title = match pop.target {
        PopTarget::Fk(..) => format!("{}  Relation", icon::LINK),
        PopTarget::Junction(_) => format!("{}  Many to many", icon::LINK),
    };
    let mut form = FormOut::default();
    let shown = crate::ui::dialog::popover(
        ui.ctx(),
        ui.scope_id().with("erd_rel_pop"),
        crate::ui::dialog::Pin {
            at,
            bounds: canvas.view_rect(),
            fresh: pop.fresh,
        },
        &title,
        330.0,
        |ui| match pop.target {
            PopTarget::Fk(t, f) => form = relation_form(ui, ds, t, f, true),
            PopTarget::Junction(t) => form.close = junction_form(ui, ds, t),
        },
    );
    if let Some(x) = ds.pop.as_mut() {
        x.fresh = false;
    }
    if shown.close || form.close {
        ds.pop = None;
        ds.note = None;
    }
    (form.key, form.side)
}

/// X3: a collapsed junction table: what it links, delete it.
fn junction_form(ui: &mut egui::Ui, ds: &mut DesignState, tid: u32) -> bool {
    let p = pal(ui);
    let Some(t) = ds.doc.table(tid).cloned() else {
        return true;
    };
    let ends: Vec<String> = t
        .fks
        .iter()
        .filter_map(|f| ds.doc.table(f.ref_table).map(|r| r.name.clone()))
        .collect();
    ui.label(RichText::new(ends.join("  ⇄  ")).monospace().color(p.text));
    ui.label(
        RichText::new(format!(
            "through the junction table {} ({} columns, primary key of both FKs). \
             Turn off Collapse N:M to edit it like any table.",
            t.name,
            t.columns.len()
        ))
        .color(p.text_dim),
    );
    let mut close = false;
    ui.horizontal(|ui| {
        if ui
            .button(format!("{}  Select table", icon::TABLE))
            .clicked()
        {
            ask_select(ui, tid);
            close = true;
        }
        if ui
            .add(egui::Button::new(
                RichText::new(format!("{}  Delete N:M", icon::TRASH)).color(p.danger),
            ))
            .on_hover_text("drop the junction table")
            .clicked()
        {
            ds.doc.remove_table(tid);
            close = true;
        }
    });
    close
}

/// X3: a drag dropped on a card header or empty canvas: choose the column
/// (or table, then its primary key) from a list.
fn pick_popup(ui: &mut egui::Ui, ds: &mut DesignState, canvas: &Canvas) {
    let Some(pick) = ds.pick else {
        return;
    };
    let pk_of = |d: &Design, t: u32| {
        d.table(t)
            .and_then(|t| t.columns.iter().find(|c| c.pk))
            .map(|c| c.id)
    };
    let mut chosen: Option<(u32, Option<u32>)> = None;
    let title = match (pick.what, pick.table) {
        (PickFor::NewRelation(_), _) => "Reference which table?".to_owned(),
        (_, None) => "Pick a table".to_owned(),
        (_, Some(t)) => format!(
            "Pick a column of {}",
            ds.doc.table(t).map(|t| t.name.clone()).unwrap_or_default()
        ),
    };
    let shown = crate::ui::dialog::popover(
        ui.ctx(),
        ui.scope_id().with("erd_pick"),
        crate::ui::dialog::Pin {
            at: pick.at,
            bounds: canvas.view_rect(),
            fresh: pick.fresh,
        },
        &title,
        240.0,
        |ui| {
            egui::ScrollArea::vertical()
                .max_height(260.0)
                .show(ui, |ui| match pick.table {
                    None => {
                        for t in &ds.doc.tables {
                            let skip = matches!(pick.what, PickFor::NewRelation(c) if c == t.id);
                            if !skip
                                && ui
                                    .add(
                                        egui::Button::new(format!("{}  {}", icon::TABLE, t.name))
                                            .frame_when_inactive(false),
                                    )
                                    .clicked()
                            {
                                chosen = Some((t.id, None));
                            }
                        }
                    }
                    Some(tid) => {
                        if let Some(t) = ds.doc.table(tid) {
                            let mut cols: Vec<&crate::erd::design::DColumn> =
                                t.columns.iter().collect();
                            cols.sort_by_key(|c| !c.pk);
                            for c in cols {
                                let g = if c.pk { icon::KEY } else { icon::COLUMNS };
                                if ui
                                    .add(
                                        egui::Button::new(format!("{g}  {}", c.name))
                                            .frame_when_inactive(false),
                                    )
                                    .clicked()
                                {
                                    chosen = Some((tid, Some(c.id)));
                                }
                            }
                        }
                    }
                });
        },
    );
    if let Some(x) = ds.pick.as_mut() {
        x.fresh = false;
    }
    if shown.close {
        ds.pick = None;
    }
    let Some((table, col)) = chosen else {
        return;
    };
    ds.pick = None;
    let col = col.or_else(|| pk_of(&ds.doc, table));
    match (pick.what, col) {
        (PickFor::Link(ct, cc), Some(c)) => {
            if let Some(f) = ds.doc.add_fk((ct, cc), (table, c)) {
                ds.sel_fk = Some((ct, f));
                ds.pop = Some(Pop::fk(ct, f));
            }
        }
        (PickFor::End(t, f, end), Some(c)) => {
            ds.note = ds
                .doc
                .retarget_fk(t, f, end, (table, c))
                .err()
                .map(|e| e.to_string());
            ds.sel_fk = Some((t, f));
            ds.pop = Some(Pop::fk(t, f));
        }
        (PickFor::NewRelation(child), _) => match ds.doc.add_relation(child, table) {
            Some(f) => {
                ds.sel_fk = Some((child, f));
                ds.pop = Some(Pop::fk(child, f));
            }
            None => ds.note = Some("the parent needs a one-column primary key".into()),
        },
        _ => ds.note = Some("that table has no primary key: pick a column".into()),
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
fn design_side(ui: &mut egui::Ui, ds: &mut DesignState, sel: Option<usize>) -> Option<egui::Id> {
    let mut key = None;
    egui::ScrollArea::vertical()
        .id_salt("erd_design_side_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| match (ds.side_tab, ds.sel_fk) {
            (SideTab::Relation, Some((tid, fid))) => key = fk_editor(ui, ds, tid, fid),
            (SideTab::Relation, None) => {
                w::empty_state(
                    ui,
                    icon::LINK,
                    "No relation selected",
                    "Click a line or its 1:N label; R adds one between selected tables.",
                    &[],
                );
            }
            _ => {
                if let Some(i) = sel.filter(|&i| i < ds.doc.tables.len()) {
                    key = table_editor(ui, ds, i);
                } else {
                    design_summary(ui, ds);
                }
            }
        });
    key
}

fn design_summary(ui: &mut egui::Ui, ds: &mut DesignState) {
    let p = pal(ui);
    ui.label(
        RichText::new(format!("{}  {}", icon::PENCIL_RULER, ds.doc.name))
            .family(semibold())
            .size(crate::ui::tokens::FS_HEADING)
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
    // X4: groups, notes, enums.
    ui.add_space(S2);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Groups · notes · enums")
                .family(semibold())
                .color(p.text_dim),
        );
    });
    let mut pick: Option<Obj> = None;
    let rows: Vec<(Obj, &str, String)> = ds
        .doc
        .groups
        .iter()
        .map(|g| (Obj::Group(g.id), icon::SELECTION, g.name.clone()))
        .chain(
            ds.doc
                .notes
                .iter()
                .map(|n| (Obj::Note(n.id), icon::NOTE, n.name.clone())),
        )
        .chain(
            ds.doc
                .enums
                .iter()
                .map(|e| (Obj::Enum(e.id), icon::LIST_BULLETS, e.name.clone())),
        )
        .collect();
    for (o, glyph, name) in rows {
        if ui
            .add(egui::Button::new(format!("{glyph}  {name}")).frame_when_inactive(false))
            .clicked()
        {
            pick = Some(o);
        }
    }
    ui.horizontal(|ui| {
        if ui.small_button(format!("{} Group", icon::PLUS)).clicked() {
            add_obj(ds, Obj::Group(0), Vec::new());
        }
        if ui.small_button(format!("{} Note", icon::PLUS)).clicked() {
            add_obj(ds, Obj::Note(0), Vec::new());
        }
        if ui.small_button(format!("{} Enum", icon::PLUS)).clicked() {
            add_obj(ds, Obj::Enum(0), Vec::new());
        }
    });
    if pick.is_some() {
        ds.sel_obj = pick;
    }
}

/// Track the focused text field so its keystrokes coalesce.
fn field(r: egui::Response, key: &mut Option<egui::Id>) -> bool {
    if r.changed() {
        *key = Some(r.id);
    }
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
            .size(crate::ui::tokens::FS_HEADING)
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
    let out = relation_form(ui, ds, tid, fid, false);
    if out.key.is_some() {
        key = out.key;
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
            field(r, &mut key);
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
                .hint_text(w::hint("comment"))
                .desired_width(f32::INFINITY),
        );
        if field(r, &mut key) {
            t.comment = Some(comment).filter(|c| !c.is_empty());
        }
        // X4: DBML `headercolor`.
        ui.horizontal(|ui| {
            ui.label(dim("header"));
            color_field(ui, ("table_color", tid), &mut t.color, &mut key);
        });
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
                field(r, &mut key);
                // X14: the engine's common types (erd::pickers), or any
                // typed type; the current one is highlighted in the list.
                let mut text = c.type_sql(engine);
                let at = crate::erd::pickers::type_index(engine, &text);
                let combo = w::combo_text(
                    ui,
                    (cid, "ty"),
                    &mut text,
                    crate::erd::pickers::type_menu(engine),
                    at,
                    118.0,
                    "type",
                );
                if combo.changed {
                    c.ty = PType::parse(&text);
                    c.raw = text;
                    // One undo step per field: the combo's stable id.
                    key = Some(combo.popup);
                }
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
                        .hint_text(w::hint("default"))
                        .font(TextStyle::Monospace),
                );
                if field(r, &mut key) {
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
                    ..Default::default()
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
                    field(r, &mut key);
                    ui.add_enabled(
                        ix.tail.is_none(),
                        egui::Checkbox::new(&mut ix.unique, "unique"),
                    );
                    if ui
                        .add(egui::Button::new(icon::TRASH).small())
                        .on_hover_text("drop this index")
                        .clicked()
                    {
                        drop_idx = Some(ix.id);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(20.0);
                    // A partial / expression index is kept as the database
                    // wrote it: its columns alone would make another index.
                    if let Some(tail) = &ix.tail {
                        ui.label(
                            RichText::new(tail)
                                .monospace()
                                .size(FS_SMALL)
                                .color(p.text_dim),
                        )
                        .on_hover_text("kept as it is; drop it and add another to change it");
                        return;
                    }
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

    // ---- relations of this table (X3: both directions, framed rows)
    let rels: Vec<(u32, u32, String)> = ds
        .doc
        .tables
        .iter()
        .flat_map(|t| t.fks.iter().map(move |f| (t, f)))
        .filter(|(t, f)| t.id == tid || f.ref_table == tid)
        .map(|(t, f)| {
            let rt = ds.doc.table(f.ref_table);
            let cols = |tab: Option<&DTable>, ids: &[u32]| {
                ids.iter()
                    .filter_map(|i| tab.and_then(|x| x.col(*i)).map(|c| c.name.clone()))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let mut text = format!(
                "{}.{} → {}.{} · {}",
                t.name,
                cols(Some(t), &f.columns),
                rt.map(|r| r.name.clone()).unwrap_or_default(),
                cols(rt, &f.ref_columns),
                f.cardinality.label()
            );
            if f.on_delete != FkAction::NoAction {
                text.push_str(&format!(" · {}", f.on_delete.sql()));
            }
            (t.id, f.id, text)
        })
        .collect();
    ui.label(
        RichText::new(format!("Relations  {}", rels.len()))
            .family(semibold())
            .color(p.text_dim),
    );
    if rels.is_empty() {
        ui.label(dim(
            "drag a column's edge dot onto another table's column, or type one below",
        ));
    }
    for (t, f, text) in rels {
        let r = Frame::new()
            .stroke(egui::Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(crate::ui::tokens::RADIUS))
            .inner_margin(Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(format!("{}  {text}", icon::LINK))
                        .size(FS_SMALL)
                        .color(p.text),
                );
            })
            .response
            .interact(Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("edit this relation");
        if r.clicked() {
            ds.sel_fk = Some((t, f));
            ds.pop = Some(Pop::fk(t, f));
        }
    }
    ui.add_space(S1);
    ui.label(dim("Add relation"));
    let r = ui
        .add(
            egui::TextEdit::singleline(&mut ds.inline)
                .hint_text(w::hint("customer_id > customers.id"))
                .desired_width(f32::INFINITY)
                .font(TextStyle::Monospace)
                .id_salt(("erd_inline_ref", tid)),
        )
        .on_hover_text(
            "column > table.column: many to one · - one to one · < one to many · <> many to many",
        );
    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !ds.inline.trim().is_empty() {
        match ds.doc.apply_inline_ref(tid, &ds.inline.clone()) {
            Ok((t, f)) => {
                ds.inline.clear();
                ds.inline_err = None;
                if f != 0 {
                    ds.sel_fk = Some((t, f));
                }
            }
            Err(e) => ds.inline_err = Some(e.to_string()),
        }
    }
    if let Some(e) = &ds.inline_err {
        ui.label(
            RichText::new(format!("{}  {e}", icon::WARNING))
                .size(FS_SMALL)
                .color(p.yolk_text),
        );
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

#[cfg(feature = "demo")]
/// X4 demo `design-groups`: the shop laid out in two groups + the rest.
fn demo_groups(ds: &mut DesignState) {
    let p = crate::ui::tokens::active();
    let hex = |c: Color32| format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
    let d = &mut ds.doc;
    let id_of = |d: &Design, n: &str| d.table_named(n).map(|t| t.id);
    let blocks: [(&str, &[&str], f32); 3] = [
        (
            "Ordering",
            &["orders", "order_items", "payments", "shipments"],
            0.0,
        ),
        (
            "Catalog",
            &["products", "categories", "product_categories", "reviews"],
            780.0,
        ),
        (
            "",
            &["customers", "addresses", "carts", "cart_items"],
            1560.0,
        ),
    ];
    for (name, tables, x0) in blocks {
        let ids: Vec<u32> = tables.iter().filter_map(|n| id_of(d, n)).collect();
        for (k, id) in ids.iter().enumerate() {
            if let Some(t) = d.table_mut(*id) {
                t.pos = [x0 + (k % 2) as f32 * 330.0, (k / 2) as f32 * 230.0];
            }
        }
        if !name.is_empty() {
            let gid = d.fresh_id();
            d.groups.push(crate::erd::design::DGroup {
                id: gid,
                name: name.into(),
                tables: ids,
                color: Some(hex(if name == "Ordering" {
                    p.chart_1
                } else {
                    p.chart_3
                })),
                note: None,
            });
        }
    }
    let eid = d.fresh_id();
    let schema = d.schema.clone();
    d.enums.push(crate::erd::design::DEnum {
        id: eid,
        schema,
        name: "order_status".into(),
        values: ["new", "paid", "shipped", "cancelled"]
            .iter()
            .map(|v| crate::erd::design::DEnumValue {
                name: (*v).into(),
                note: None,
            })
            .collect(),
        pos: [40.0, 520.0],
    });
    if let Some(o) = id_of(d, "orders").and_then(|id| d.table_mut(id)) {
        if let Some(c) = o.columns.iter_mut().find(|c| c.name == "status") {
            c.raw = "order_status".into();
        }
        o.color = Some(hex(p.chart_1));
    }
    if let Some(t) = id_of(d, "products").and_then(|id| d.table_mut(id)) {
        t.color = Some(hex(p.chart_3));
    }
    let nid = d.fresh_id();
    d.notes.push(crate::erd::design::DNote {
        id: nid,
        name: "checkout".into(),
        text: "An order is paid once; refunds are new payments with a negative amount.".into(),
        color: Some(hex(p.chart_2)),
        pos: [380.0, 520.0],
    });
    ds.sel_obj = Some(Obj::Group(d.groups[0].id));
}

/// X4: the canvas extra drawing design object `o`.
fn obj_extra(x: &crate::erd::extras::Extras, o: Obj) -> Option<crate::erd::extras::Extra> {
    use crate::erd::extras::{Extra, NodeKind};
    match o {
        Obj::Group(id) => x.groups.iter().position(|g| g.id == id).map(Extra::Group),
        Obj::Note(id) => x
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Note && n.id == id)
            .map(Extra::Node),
        Obj::Enum(id) => x
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Enum && n.id == id)
            .map(Extra::Node),
    }
}

fn extra_obj(x: &crate::erd::extras::Extras, e: crate::erd::extras::Extra) -> Option<Obj> {
    use crate::erd::extras::{Extra, NodeKind};
    match e {
        Extra::Group(i) => x.groups.get(i).map(|g| Obj::Group(g.id)),
        Extra::Node(i) => x.nodes.get(i).map(|n| match n.kind {
            NodeKind::Note => Obj::Note(n.id),
            NodeKind::Enum => Obj::Enum(n.id),
        }),
    }
}

/// X4: a group drag moves its tables; a node drag moves the node.
fn move_extra(
    d: &mut Design,
    x: &crate::erd::extras::Extras,
    e: crate::erd::extras::Extra,
    by: egui::Vec2,
) {
    let mv = |p: &mut [f32; 2]| {
        p[0] += by.x;
        p[1] += by.y;
    };
    match extra_obj(x, e) {
        Some(Obj::Group(id)) => {
            let members: Vec<u32> = d
                .groups
                .iter()
                .find(|g| g.id == id)
                .map(|g| g.tables.clone())
                .unwrap_or_default();
            for t in d.tables.iter_mut().filter(|t| members.contains(&t.id)) {
                mv(&mut t.pos);
            }
        }
        Some(Obj::Note(id)) => {
            if let Some(n) = d.notes.iter_mut().find(|n| n.id == id) {
                mv(&mut n.pos);
            }
        }
        Some(Obj::Enum(id)) => {
            if let Some(n) = d.enums.iter_mut().find(|n| n.id == id) {
                mv(&mut n.pos);
            }
        }
        None => {}
    }
}

/// X4: colour swatches (the theme's chart colours) + none + `#hex`.
fn color_field(
    ui: &mut egui::Ui,
    salt: (&str, u32),
    color: &mut Option<String>,
    key: &mut Option<egui::Id>,
) -> bool {
    let p = pal(ui);
    let hex = |c: Color32| format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if ui
            .selectable_label(color.is_none(), "none")
            .on_hover_text("no colour")
            .clicked()
        {
            *color = None;
            changed = true;
        }
        for c in [
            p.chart_1, p.chart_2, p.chart_3, p.chart_4, p.chart_5, p.chart_6,
        ] {
            let h = hex(c);
            let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
            let on = color.as_deref() == Some(h.as_str());
            ui.painter().rect_filled(r, 4.0, c);
            if on {
                ui.painter().rect_stroke(
                    r.expand(1.5),
                    5.0,
                    egui::Stroke::new(1.5, p.text),
                    egui::StrokeKind::Outside,
                );
            }
            if resp.on_hover_text(&h).clicked() {
                *color = Some(h);
                changed = true;
            }
        }
        let mut text = color.clone().unwrap_or_default();
        let r = ui.add(
            egui::TextEdit::singleline(&mut text)
                .id_salt(salt)
                .hint_text(w::hint("#rrggbb"))
                .desired_width(72.0),
        );
        if r.changed() {
            *key = Some(r.id);
            let t = text.trim();
            if t.is_empty() {
                *color = None;
                changed = true;
            } else if crate::erd::extras::hex(t).is_some() {
                *color = Some(t.to_owned());
                changed = true;
            }
        }
    });
    changed
}

/// X4: the side pane for a selected group / note / enum.
fn obj_editor(ui: &mut egui::Ui, ds: &mut DesignState) -> Option<egui::Id> {
    let p = pal(ui);
    let mut key = None;
    let dim = |s: &str| RichText::new(s).size(FS_SMALL).color(p.text_faint);
    let mut delete = false;
    egui::ScrollArea::vertical()
        .id_salt("erd_design_obj_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| match ds.sel_obj {
            Some(Obj::Group(id)) => {
                let names: Vec<(u32, String)> = ds
                    .doc
                    .tables
                    .iter()
                    .map(|t| (t.id, t.name.clone()))
                    .collect();
                let Some(g) = ds.doc.groups.iter_mut().find(|g| g.id == id) else {
                    return;
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::SELECTION).color(p.accent_text));
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut g.name)
                            .font(egui::FontId::new(15.0, semibold()))
                            .desired_width(220.0),
                    );
                    field(r, &mut key);
                });
                ui.label(dim("table group · drag its label to move all its tables"));
                ui.add_space(S2);
                ui.label(dim("colour"));
                color_field(ui, ("group_color", id), &mut g.color, &mut key);
                ui.add_space(S2);
                ui.label(dim("tables"));
                for (tid, n) in &names {
                    let mut on = g.tables.contains(tid);
                    if ui.checkbox(&mut on, n).changed() {
                        if on {
                            g.tables.push(*tid);
                        } else {
                            g.tables.retain(|t| t != tid);
                        }
                    }
                }
                ui.add_space(S2);
                let mut note = g.note.clone().unwrap_or_default();
                let r = ui.add(
                    egui::TextEdit::multiline(&mut note)
                        .hint_text(w::hint("note"))
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );
                if field(r, &mut key) {
                    g.note = Some(note).filter(|n| !n.is_empty());
                }
                ui.add_space(S2);
                delete = ui
                    .button(format!("{}  Delete group", icon::TRASH))
                    .clicked();
            }
            Some(Obj::Note(id)) => {
                let Some(n) = ds.doc.notes.iter_mut().find(|n| n.id == id) else {
                    return;
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::NOTE).color(p.accent_text));
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut n.name)
                            .font(egui::FontId::new(15.0, semibold()))
                            .desired_width(220.0),
                    );
                    field(r, &mut key);
                });
                ui.label(dim("sticky note · DBML `Note name { '…' }`"));
                ui.add_space(S2);
                let r = ui.add(
                    egui::TextEdit::multiline(&mut n.text)
                        .desired_rows(5)
                        .desired_width(f32::INFINITY),
                );
                field(r, &mut key);
                ui.add_space(S2);
                ui.label(dim("colour"));
                color_field(ui, ("note_color", id), &mut n.color, &mut key);
                ui.add_space(S2);
                delete = ui.button(format!("{}  Delete note", icon::TRASH)).clicked();
            }
            Some(Obj::Enum(id)) => {
                let Some(e) = ds.doc.enums.iter_mut().find(|e| e.id == id) else {
                    return;
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::LIST_BULLETS).color(p.accent_text));
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut e.name)
                            .font(egui::FontId::new(15.0, semibold()))
                            .desired_width(220.0),
                    );
                    field(r, &mut key);
                });
                ui.label(dim(&format!(
                    "enum type in {} · columns use it by name",
                    if e.schema.is_empty() {
                        "the default schema"
                    } else {
                        e.schema.as_str()
                    }
                )));
                ui.add_space(S2);
                let mut remove: Option<usize> = None;
                for (k, v) in e.values.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut v.name)
                                .id_salt(("enum_val", id, k))
                                .desired_width(200.0),
                        );
                        field(r, &mut key);
                        if w::icon_button(ui, icon::X, "remove this value").clicked() {
                            remove = Some(k);
                        }
                    });
                }
                if let Some(k) = remove {
                    e.values.remove(k);
                }
                if ui.small_button(format!("{} Value", icon::PLUS)).clicked() {
                    e.values.push(crate::erd::design::DEnumValue {
                        name: format!("value_{}", e.values.len() + 1),
                        note: None,
                    });
                }
                ui.add_space(S2);
                delete = ui.button(format!("{}  Delete enum", icon::TRASH)).clicked();
            }
            None => {}
        });
    if delete {
        match ds.sel_obj.take() {
            Some(Obj::Group(id)) => ds.doc.groups.retain(|g| g.id != id),
            Some(Obj::Note(id)) => ds.doc.notes.retain(|n| n.id != id),
            Some(Obj::Enum(id)) => ds.doc.enums.retain(|e| e.id != id),
            None => {}
        }
    }
    key
}

/// X4: add a group (of the selected tables), a note or an enum near the
/// diagram's right edge.
fn add_obj(ds: &mut DesignState, what: Obj, tables: Vec<u32>) {
    let right = ds
        .doc
        .tables
        .iter()
        .map(|t| t.pos[0] + 260.0)
        .fold(0.0_f32, f32::max);
    let top = ds
        .doc
        .tables
        .iter()
        .map(|t| t.pos[1])
        .fold(f32::MAX, f32::min);
    let top = if top == f32::MAX { 0.0 } else { top };
    let id = ds.doc.fresh_id();
    let n = |prefix: &str, k: usize| format!("{prefix}_{}", k + 1);
    match what {
        Obj::Group(_) => {
            let name = n("group", ds.doc.groups.len());
            ds.doc.groups.push(crate::erd::design::DGroup {
                id,
                name,
                tables,
                color: None,
                note: None,
            });
            ds.sel_obj = Some(Obj::Group(id));
        }
        Obj::Note(_) => {
            let name = n("note", ds.doc.notes.len());
            ds.doc.notes.push(crate::erd::design::DNote {
                id,
                name,
                text: "".into(),
                color: None,
                pos: [right + 40.0, top],
            });
            ds.sel_obj = Some(Obj::Note(id));
        }
        Obj::Enum(_) => {
            let name = n("kind", ds.doc.enums.len());
            let schema = ds.doc.schema.clone();
            ds.doc.enums.push(crate::erd::design::DEnum {
                id,
                schema,
                name,
                values: vec![crate::erd::design::DEnumValue {
                    name: "a".into(),
                    note: None,
                }],
                pos: [right + 40.0, top + 200.0],
            });
            ds.sel_obj = Some(Obj::Enum(id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::Engine;

    /// Review H12: ⌘Z after an applied rename must rename back, never drop
    /// the column and add an empty one.
    #[test]
    fn undo_after_apply_renames_back() {
        let mut d = Design::new("d", Engine::Postgres, "public");
        let t = d.add_table([0.0, 0.0]);
        d.table_mut(t).unwrap().columns[0].name = "email".into();
        d.mark_applied();
        let mut ds = DesignState::new(d);
        let before = ds.doc.clone();
        ds.doc.table_mut(t).unwrap().columns[0].name = "mail".into();
        ds.changed(before, None, 0.0);
        let sent = ds.doc.clone();
        ds.applied(&sent);
        assert!(ds.undo());
        let changes = diff(&sent, &ds.doc);
        let sql = ddl_gen::script(&ddl_gen::ddl_for(
            &changes,
            crate::driver::dialect(Engine::Postgres),
        ));
        assert!(sql.to_lowercase().contains("rename column"), "{sql}");
        assert!(!sql.to_lowercase().contains("drop"), "{sql}");
    }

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
    fn relation_edits_are_one_undo_step_each() {
        let mut d = Design::new("d", Engine::Postgres, "public");
        demo_bakery(&mut d);
        let mut ds = DesignState::new(d);
        let (tid, fid) = ds
            .doc
            .tables
            .iter()
            .find_map(|t| t.fks.first().map(|f| (t.id, f.id)))
            .unwrap();
        let tables = ds.doc.tables.len();
        // 1:N -> 1:1 is one step.
        let before = ds.doc.clone();
        ds.doc
            .set_cardinality(tid, fid, Cardinality::OneToOne)
            .unwrap();
        ds.changed(before, None, 0.0);
        // Making it N:M (new junction + FK dropped) is one step too.
        let before = ds.doc.clone();
        assert!(ds.doc.make_many_to_many(tid, fid, Some("j")).is_some());
        ds.changed(before, None, 0.0);
        assert_eq!(ds.doc.tables.len(), tables + 1);
        assert!(ds.undo());
        assert_eq!(ds.doc.tables.len(), tables);
        assert_eq!(
            ds.doc.fk(tid, fid).unwrap().cardinality,
            Cardinality::OneToOne
        );
        assert!(ds.undo());
        assert_eq!(
            ds.doc.fk(tid, fid).unwrap().cardinality,
            Cardinality::OneToMany
        );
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
