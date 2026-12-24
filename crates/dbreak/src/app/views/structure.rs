//! X6 Structure tab: `Data | Structure` over a table opened from the
//! explorer (like TablePlus). Columns, indexes, foreign keys and checks are
//! edited in place on a copy of the live table ([`crate::erd::structure`]);
//! every edit only grows the Pending DDL. Apply = the W3a path: prod guard,
//! linter findings, confirmation, `Request::ApplyDdl`. Triggers are listed
//! with Show DDL.

use dbreak_core::model::RoutineKind;
use egui::{Margin, RichText};

use super::*;
use crate::erd::design::{DColumn, FkAction, PType};
use crate::erd::pickers;
use crate::erd::structure::{FkSpec, Structure, live_checks};
use dbreak_core::model::TableInfo;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(super) enum View {
    #[default]
    Data,
    Structure,
}

/// The Structure side of a table tab.
pub(super) struct StructView {
    pub s: Structure,
    /// `schema_gen` of the source when `s` was built.
    gen_: u64,
    new_index: NewIndex,
    new_fk: NewFk,
    new_check: String,
    pub applying: Option<u64>,
    pub error: Option<String>,
    /// X14: open this column's type list once (the `structure-pickers` demo).
    open_type: Option<u32>,
}

/// X14: the new-index row: name, picked columns in key order, unique,
/// method (index into [`pickers::index_methods`]; 0 = the engine default).
#[derive(Default, Clone)]
pub(super) struct NewIndex {
    name: String,
    cols: Vec<String>,
    unique: bool,
    method: usize,
}

/// X14: the new-foreign-key row: local columns → target table → target
/// columns, ON DELETE / ON UPDATE; `text` = the old `a > t.b` form (still
/// accepted, under "type it instead").
#[derive(Default, Clone)]
pub(super) struct NewFk {
    cols: Vec<String>,
    /// (schema, table).
    target: Option<(String, String)>,
    ref_cols: Vec<String>,
    on_delete: FkAction,
    on_update: FkAction,
    text: String,
}

impl NewFk {
    fn spec(&self) -> Option<FkSpec> {
        let (schema, table) = self.target.clone()?;
        Some(FkSpec {
            columns: self.cols.clone(),
            ref_schema: schema,
            ref_table: table,
            ref_columns: self.ref_cols.clone(),
            on_delete: self.on_delete,
            on_update: self.on_update,
        })
    }
}

/// Actions collected while drawing (applied after the borrow ends).
#[derive(Default)]
struct Out {
    /// X14: a picked foreign key (needs the source's tables).
    add_fk: Option<FkSpec>,
    apply: bool,
    console: Option<String>,
    copy: Option<String>,
    trigger: Option<String>,
}

/// X6b: height of a table tab's toolbar row (the grid toolbar and the
/// Structure side share it, so the toggle does not jump).
pub(super) const TOOLBAR_ROW_H: f32 = 28.0;

/// X6b: the compact `Data | Structure` toggle at the left of a table tab's
/// toolbar row. True when it changed. X11: `labels` false = icons only
/// (narrow leaves; the names stay in the tooltips).
pub(super) fn view_toggle(ui: &mut egui::Ui, view: &mut View, labels: bool) -> bool {
    let (data, structure) = if labels {
        (
            format!("{} Data", icon::ROWS),
            format!("{} Structure", icon::BLUEPRINT),
        )
    } else {
        (icon::ROWS.to_owned(), icon::BLUEPRINT.to_owned())
    };
    w::segmented(
        ui,
        view,
        &[
            (View::Data, data.as_str(), true, "Data: rows of the table"),
            (
                View::Structure,
                structure.as_str(),
                true,
                "Structure: columns, indexes, keys, checks, triggers",
            ),
        ],
    )
}

/// X11: levels of a toggle-only toolbar row ([`toggle_row`]): 0 = toggle
/// labels + the hint, 1 = the hint becomes an info icon (its text on hover),
/// 2 = the toggle shows icons only.
const TOGGLE_ROW_LEVELS: usize = 3;

/// X11: a table tab's toolbar row that holds only the `Data | Structure`
/// toggle and an optional hint (the Structure side, and a table tab with
/// no page yet). Goes through [`crate::ui::fit::row`] like every toolbar row.
pub(super) fn toggle_row(ui: &mut egui::Ui, view: &mut View, hint: Option<&str>) {
    let p = pal(ui);
    crate::ui::fit::row(
        ui,
        egui::Id::unique(("table_toggle_row", hint.is_some())),
        0,
        TOGGLE_ROW_LEVELS,
        TOOLBAR_ROW_H,
        crate::ui::fit::Place::Follow,
        |ui, side, fit| match side {
            crate::ui::fit::Side::Left => {
                view_toggle(ui, view, fit.level < 2);
            }
            crate::ui::fit::Side::Right => {
                let Some(hint) = hint else {
                    return;
                };
                if fit.level < 1 {
                    ui.label(RichText::new(hint).size(FS_SMALL).color(p.text_faint));
                } else {
                    ui.label(RichText::new(icon::INFO).color(p.text_faint))
                        .on_hover_text(hint);
                }
            }
            crate::ui::fit::Side::Rest => {}
        },
    );
}

fn header_row(ui: &mut egui::Ui, p: &Palette, cols: &[(&str, f32)]) {
    ui.horizontal(|ui| {
        for (h, w) in cols {
            ui.add_sized(
                [*w, 18.0],
                egui::Label::new(RichText::new(*h).size(FS_SMALL).color(p.text_faint)),
            );
        }
    });
}

fn section(ui: &mut egui::Ui, p: &Palette, title: &str, n: usize) {
    ui.add_space(S2);
    ui.label(
        RichText::new(format!("{title}  {n}"))
            .family(crate::ui::tokens::semibold())
            .color(p.text),
    );
    ui.separator();
}

impl DBreakApp {
    /// X6b: the source index, schema and name when the active tab is a
    /// real table opened from the explorer (the tabs that get the
    /// `Data | Structure` toggle); None for views and console results.
    pub(super) fn structure_target(&self, active: usize) -> Option<(usize, String, String)> {
        let ci = self.active;
        let (schema, name, from_console) = self.consoles[ci].tabs[active]
            .table()
            .map(|(s, n, c)| (s.to_owned(), n.to_owned(), c))?;
        if from_console {
            return None;
        }
        let si = self.console_source(ci)?;
        self.sources[si]
            .tables
            .iter()
            .any(|t| t.schema == schema && t.name == name && t.view_def.is_none())
            .then_some((si, schema, name))
    }

    /// X6b: the Structure side with its toolbar row (the toggle sits where
    /// it sits on the Data side, at the left of the row). Returns true when
    /// the Structure side was drawn (the caller stops there).
    pub(super) fn structure_switch(&mut self, ui: &mut egui::Ui, active: usize) -> bool {
        let ci = self.active;
        if self.consoles[ci].tabs[active].view != View::Structure {
            return false;
        }
        let Some((si, schema, name)) = self.structure_target(active) else {
            self.consoles[ci].tabs[active].view = View::Data;
            return false;
        };
        let mut view = View::Structure;
        egui::Frame::new()
            .inner_margin(Margin {
                left: S2 as i8,
                right: S2 as i8,
                top: S2 as i8,
                bottom: S1 as i8,
            })
            .show(ui, |ui| {
                // X11: fits the leaf: the hint becomes an info icon first,
                // then the toggle drops its labels.
                toggle_row(
                    ui,
                    &mut view,
                    Some("edits only grow the Pending DDL; nothing runs until Apply"),
                );
            });
        self.consoles[ci].tabs[active].view = view;
        if view != View::Structure {
            return false;
        }
        self.structure_view(ui, si, active, &schema, &name);
        true
    }

    fn structure_view(
        &mut self,
        ui: &mut egui::Ui,
        si: usize,
        active: usize,
        schema: &str,
        name: &str,
    ) {
        let ci = self.active;
        let p = pal(ui);
        let src = &self.sources[si];
        let gen_ = src.schema_gen;
        let engine = src.ds.kind;
        // (Re)build from the live schema when it changed and nothing is pending.
        let stale = match &self.consoles[ci].tabs[active].structure {
            None => true,
            Some(v) => v.gen_ != gen_ && !v.s.dirty() && v.applying.is_none(),
        };
        if stale {
            self.consoles[ci].tabs[active].structure =
                Structure::new(engine, schema, name, &src.tables).map(|s| {
                    Box::new(StructView {
                        s,
                        gen_,
                        new_index: Default::default(),
                        new_fk: Default::default(),
                        new_check: String::new(),
                        applying: None,
                        error: None,
                        open_type: None,
                    })
                });
        }
        let Some(mut v) = self.consoles[ci].tabs[active].structure.take() else {
            ui.label(RichText::new("table not in the loaded schema").color(p.text_faint));
            return;
        };
        let live = src
            .tables
            .iter()
            .find(|t| t.schema == schema && t.name == name)
            .cloned()
            .unwrap_or_default();
        let triggers: Vec<crate::driver::RoutineInfo> = src
            .routines
            .iter()
            .filter(|r| r.kind == RoutineKind::Trigger && r.schema == schema && r.table == name)
            .cloned()
            .collect();
        let d = db::dialect(engine);
        let pending = v.s.pending(d);
        let mut out = Out::default();
        let locked = !src.writes_open();
        // Pending DDL on the right, always in view.
        egui::Panel::right(ui.scope_id().with(("structure_pending", name)))
            .resizable(true)
            .default_size(340.0)
            .min_size(260.0)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .inner_margin(Margin::symmetric(S3 as i8, S2 as i8)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("structure_ddl", name))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Pending DDL.
                        section(ui, p, "Pending DDL", pending.len());
                        if let Some(e) = &v.error {
                            ui.label(RichText::new(e).color(p.danger));
                        }
                        if pending.is_empty() {
                            ui.label(
                                RichText::new(
                                    "nothing pending · edit a cell; nothing runs until Apply",
                                )
                                .size(FS_SMALL)
                                .color(p.text_faint),
                            );
                        } else {
                            let script = crate::erd::ddl_gen::script(&pending);
                            egui::Frame::new()
                                .fill(p.surface)
                                .corner_radius(4)
                                .inner_margin(Margin::same(S2 as i8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(RichText::new(&script).monospace().color(p.text));
                                });
                            ui.add_space(S1);
                            ui.horizontal(|ui| {
                                let runnable = pending.iter().any(|s| s.runnable);
                                let label = if v.applying.is_some() {
                                    "Applying…"
                                } else {
                                    "Apply…"
                                };
                                if w::primary_button(
                                    ui,
                                    runnable && v.applying.is_none(),
                                    icon::PLAY,
                                    label,
                                )
                                .on_hover_text(if locked {
                                    "read-only source: Allow writes first"
                                } else {
                                    "confirm, then run in one transaction where the engine can"
                                })
                                .clicked()
                                {
                                    out.apply = true;
                                }
                                if ui.button("Open in console").clicked() {
                                    out.console = Some(script.clone());
                                }
                                if ui.button("Copy").clicked() {
                                    out.copy = Some(script.clone());
                                }
                                if ui.button("Revert").clicked() {
                                    v.s.revert();
                                    v.error = None;
                                }
                            });
                        }
                    });
            });
        egui::ScrollArea::both()
            .id_salt(("structure", name))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(S3 as i8, S1 as i8))
                    .show(ui, |ui| {
                        columns_section(ui, p, &mut v);
                        indexes_section(ui, p, &mut v);
                        fks_section(ui, p, &mut v, &src.tables, &mut out);
                        checks_section(ui, p, &mut v, &live_checks(&live));
                        // Triggers: read-only, Show DDL.
                        section(ui, p, "Triggers", triggers.len());
                        if triggers.is_empty() {
                            ui.label(RichText::new("none").size(FS_SMALL).color(p.text_faint));
                        }
                        for t in &triggers {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(icon::LIGHTNING).color(p.text_faint));
                                ui.label(RichText::new(&t.name).monospace().color(p.text));
                                let first = t.definition.lines().next().unwrap_or("").to_owned();
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(first).size(FS_SMALL).color(p.text_faint),
                                    )
                                    .truncate(),
                                );
                                if ui.small_button("Show DDL").clicked() {
                                    out.trigger = Some(t.name.clone());
                                }
                            });
                        }
                    });
            });
        if let Some(spec) = out.add_fk.take() {
            match v.s.add_fk_spec(&spec, &self.sources[si].tables) {
                Ok(_) => {
                    v.new_fk = NewFk::default();
                    v.error = None;
                }
                Err(e) => v.error = Some(e.to_string()),
            }
        }
        let uid = self.consoles[ci].tabs[active].uid;
        self.consoles[ci].tabs[active].structure = Some(v);
        if let Some(t) = out.trigger {
            self.open_object_ddl(si, schema, &t, Some(&RoutineKind::Trigger));
        }
        if let Some(text) = out.copy {
            ui.ctx().copy_text(text);
            self.notify(ToastKind::Info, "Pending DDL copied");
        }
        if let Some(text) = out.console {
            let id = self.sources[si].ds.id.clone();
            self.new_console_bound(&id);
            let c = &mut self.consoles[self.active];
            c.editor = text;
        }
        if out.apply {
            self.apply_structure(uid, None);
        }
    }

    /// Apply pressed (`confirmed` = `None`) or confirmed (`Some`: the
    /// statements the dialog showed): prod guard, access mode, linter,
    /// confirmation, then the request on the source's console session.
    pub(super) fn apply_structure(&mut self, uid: u64, confirmed: Option<Vec<String>>) {
        let Some((ci, ti)) = self.find_result(uid) else {
            return;
        };
        let Some(si) = self.console_source(ci) else {
            return;
        };
        let src = &self.sources[si];
        let d = db::dialect(src.ds.kind);
        let Some(v) = self.consoles[ci].tabs[ti].structure.as_ref() else {
            return;
        };
        if v.applying.is_some() {
            return;
        }
        let current: Vec<String> =
            v.s.pending(d)
                .into_iter()
                .filter(|s| s.runnable)
                .map(|s| s.sql)
                .collect();
        if current.is_empty() {
            return;
        }
        // S5a (#69): send exactly what the dialog showed.
        let shown = confirmed;
        let confirmed = shown.is_some();
        let statements = match confirm::confirmed_statements(shown, current) {
            Ok(s) => s,
            Err(msg) => {
                if let Some(v) = self.consoles[ci].tabs[ti].structure.as_mut() {
                    v.error = Some(msg.clone());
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
            let msg = format!(
                "Refused: {} is read-only / prod. Allow writes first (palette: Allow writes for 10 minutes…).",
                src.ds.name
            );
            if let Some(v) = self.consoles[ci].tabs[ti].structure.as_mut() {
                v.error = Some(msg.clone());
            }
            self.log(msg, false);
            self.notify(ToastKind::Error, "refused: read-only data source");
            return;
        }
        // S5a (#53): the access mode's own rule, as in the console
        // (read-write refuses DDL).
        if let Some(msg) = self.apply_refusal(si, &statements) {
            if let Some(v) = self.consoles[ci].tabs[ti].structure.as_mut() {
                v.error = Some(msg);
            }
            return;
        }
        let src = &self.sources[si];
        if !confirmed {
            let stmts: Vec<sql::Statement> = statements
                .iter()
                .map(|s| sql::Statement {
                    range: 0..s.len(),
                    text: s.clone(),
                })
                .collect();
            let findings = self.lint_statements(ci, &stmts);
            let how = if d.transactional_ddl() {
                "in one transaction (rolled back on the first error)".to_owned()
            } else {
                format!(
                    "one by one ({} commits each DDL statement)",
                    src.ds.kind.label()
                )
            };
            let reason = format!(
                "Change table {} of {} ({}): {} statement{} {how}.",
                self.consoles[ci].tabs[ti].title,
                src.ds.name,
                src.ds.group.label().to_lowercase(),
                statements.len(),
                if statements.len() == 1 { "" } else { "s" }
            );
            self.dialogs.confirm = Some(Confirm {
                what: confirm::ConfirmWhat::ApplyStructure {
                    tab: uid,
                    statements: statements.clone(),
                },
                title: "Apply the structure changes?".into(),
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
        let sci = self.console_for_source(si);
        self.ensure_console(sci);
        let id = self.next_id;
        self.next_id += 1;
        self.log(
            format!("> apply structure ({} statements)", statements.len()),
            false,
        );
        if let Some((ci, ti)) = self.find_result(uid)
            && let Some(v) = self.consoles[ci].tabs[ti].structure.as_mut()
        {
            v.applying = Some(id);
            v.error = None;
        }
        self.consoles[sci].db.send(Request::ApplyDdl {
            id,
            statements,
            transactional,
        });
    }

    /// A `DdlApplied` for a Structure tab: true when it was one.
    pub(super) fn structure_applied(&mut self, r: &Response) -> bool {
        let Response::DdlApplied {
            id,
            done,
            total,
            failed,
            transactional,
            elapsed_ms,
        } = r
        else {
            return false;
        };
        let Some((ci, ti)) = self.consoles.iter().enumerate().find_map(|(ci, c)| {
            c.tabs
                .iter()
                .position(|t| {
                    t.structure
                        .as_ref()
                        .is_some_and(|v| v.applying == Some(*id))
                })
                .map(|ti| (ci, ti))
        }) else {
            return false;
        };
        let source = self.consoles[ci].tabs[ti].source_id.clone();
        let Some(v) = self.consoles[ci].tabs[ti].structure.as_mut() else {
            return true;
        };
        v.applying = None;
        match failed {
            None => {
                // Rebuilt from the reloaded schema on the next frame.
                v.s.revert();
                v.gen_ = 0;
                let msg = format!("Applied {total} statements");
                self.log(format!("{msg} in {elapsed_ms} ms"), false);
                self.notify(ToastKind::Success, msg);
            }
            Some((i, e)) => {
                let what = if *transactional {
                    "rolled back, nothing changed".to_owned()
                } else {
                    format!("{done} of {total} statements ran before it")
                };
                let msg = format!("Statement {} failed ({what}): {e}", i + 1);
                v.error = Some(msg.clone());
                // `log` with an error also toasts it (one toast, with the reason).
                self.log(msg, true);
            }
        }
        if let Some(si) = self.src_index(&source) {
            self.reload_schema(si);
        }
        true
    }
}

#[cfg(feature = "demo")]
/// Demo `structure`: edits that only grow the Pending DDL.
pub(super) fn demo_edits(v: &mut StructView) {
    let id = v.s.add_column();
    let tid = v.s.table;
    if let Some(t) = v.s.doc.table_mut(tid) {
        if let Some(c) = t.columns.iter_mut().find(|c| c.id == id) {
            c.name = "gift_note".into();
        }
        if let Some(c) = t.columns.iter_mut().find(|c| c.name == "status") {
            c.comment = Some("new / paid / shipped / cancelled".into());
        }
    }
    v.s.add_index("orders_status_placed_idx", "status, placed_at", false)
        .log_warn("demo index");
    v.s.add_checks
        .push("placed_at <= now() + interval '1 day'".into());
}

#[cfg(feature = "demo")]
/// X14 demo `structure-pickers`: two new columns (one with a custom type),
/// the new-index and new-FK pickers filled in (not added), and the type
/// list of `status` open.
pub(super) fn demo_pickers(v: &mut StructView) {
    let tid = v.s.table;
    for (name, ty) in [("referred_by", "integer"), ("coupon_code", "varchar(40)")] {
        let id = v.s.add_column();
        if let Some(c) =
            v.s.doc
                .table_mut(tid)
                .and_then(|t| t.columns.iter_mut().find(|c| c.id == id))
        {
            c.name = name.into();
            c.ty = PType::parse(ty);
            c.raw = ty.into();
        }
    }
    v.new_index = NewIndex {
        name: String::new(),
        cols: vec!["customer_id".into(), "placed_at".into()],
        unique: false,
        method: 0,
    };
    v.new_fk = NewFk {
        cols: vec!["referred_by".into()],
        target: Some(("shop".into(), "customers".into())),
        ref_cols: vec!["id".into()],
        on_delete: FkAction::SetNull,
        ..Default::default()
    };
    v.open_type =
        v.s.doc
            .table(tid)
            .and_then(|t| t.columns.iter().find(|c| c.name == "status"))
            .map(|c| c.id);
}

fn columns_section(ui: &mut egui::Ui, p: &Palette, v: &mut StructView) {
    let tid = v.s.table;
    let n = v.s.doc.table(tid).map_or(0, |t| t.columns.len());
    section(ui, p, "Columns", n);
    header_row(
        ui,
        p,
        &[
            ("name", 110.0),
            ("type", 140.0),
            ("null", 28.0),
            ("default", 100.0),
            ("pk", 24.0),
            ("comment", 90.0),
        ],
    );
    let base: Vec<DColumn> =
        v.s.base
            .table(tid)
            .map(|t| t.columns.clone())
            .unwrap_or_default();
    let mut drop: Option<u32> = None;
    let mut touched = false;
    let engine = v.s.doc.engine;
    let open_type = v.open_type.take();
    if let Some(t) = v.s.doc.table_mut(tid) {
        for c in &mut t.columns {
            let was = base.iter().find(|b| b.id == c.id);
            let changed = was != Some(c);
            ui.horizontal(|ui| {
                let mark = |ui: &mut egui::Ui, on: bool| {
                    if on {
                        ui.painter().rect_filled(
                            ui.max_rect().shrink2(egui::vec2(0.0, 2.0)),
                            2.0,
                            p.accent.gamma_multiply(0.06),
                        );
                    }
                };
                mark(ui, changed);
                touched |= ui
                    .add_sized([110.0, 20.0], egui::TextEdit::singleline(&mut c.name))
                    .changed();
                // X14: the engine's common types, or any typed type.
                let mut ty = c.type_sql(engine);
                let at = pickers::type_index(engine, &ty);
                let combo = w::combo_text(
                    ui,
                    ("col_type", c.id),
                    &mut ty,
                    pickers::type_menu(engine),
                    at,
                    140.0,
                    "type",
                );
                if open_type == Some(c.id) {
                    egui::Popup::open_id(ui.ctx(), combo.popup);
                }
                if combo.changed {
                    c.ty = PType::parse(&ty);
                    c.raw = ty;
                    touched = true;
                }
                ui.add_sized([28.0, 20.0], egui::Checkbox::without_text(&mut c.nullable))
                    .changed()
                    .then(|| touched = true);
                let mut def = c.default.clone().unwrap_or_default();
                if ui
                    .add_sized(
                        [100.0, 20.0],
                        egui::TextEdit::singleline(&mut def).hint_text(w::hint("no default")),
                    )
                    .changed()
                {
                    c.default = (!def.trim().is_empty()).then_some(def);
                    touched = true;
                }
                ui.add_sized([24.0, 20.0], egui::Checkbox::without_text(&mut c.pk))
                    .changed()
                    .then(|| touched = true);
                let mut cm = c.comment.clone().unwrap_or_default();
                if ui
                    .add_sized([90.0, 20.0], egui::TextEdit::singleline(&mut cm))
                    .changed()
                {
                    c.comment = (!cm.trim().is_empty()).then_some(cm);
                    touched = true;
                }
                if ui
                    .small_button(icon::TRASH)
                    .on_hover_text("drop this column (pending)")
                    .clicked()
                {
                    drop = Some(c.id);
                }
                if was.is_none() {
                    ui.label(RichText::new("new").size(FS_SMALL).color(p.success));
                }
            });
        }
    }
    if let Some(id) = drop {
        v.s.drop_column(id);
    }
    if touched {
        v.s.doc.sync_fks();
    }
    if ui.small_button(format!("{}  Column", icon::PLUS)).clicked() {
        v.s.add_column();
    }
}

fn indexes_section(ui: &mut egui::Ui, p: &Palette, v: &mut StructView) {
    let tid = v.s.table;
    let Some(t) = v.s.doc.table(tid) else {
        return;
    };
    let names = |ids: &[u32]| {
        ids.iter()
            .filter_map(|i| t.col(*i).map(|c| c.name.clone()))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let pk: Vec<String> = t
        .columns
        .iter()
        .filter(|c| c.pk)
        .map(|c| c.name.clone())
        .collect();
    let rows: Vec<(u32, String, String, bool)> = t
        .indexes
        .iter()
        .map(|i| (i.id, i.name.clone(), names(&i.columns), i.unique))
        .collect();
    let cols: Vec<String> = t.columns.iter().map(|c| c.name.clone()).collect();
    section(ui, p, "Indexes", rows.len() + usize::from(!pk.is_empty()));
    if !pk.is_empty() {
        ui.horizontal(|ui| {
            ui.label(RichText::new(icon::KEY).color(p.yolk_text));
            ui.label(RichText::new("primary key").color(p.text));
            ui.label(RichText::new(pk.join(", ")).monospace().color(p.text_dim));
        });
    }
    let mut drop = None;
    for (id, name, cols, unique) in rows {
        ui.horizontal(|ui| {
            ui.label(RichText::new(icon::LIST_MAGNIFYING_GLASS).color(p.text_faint));
            ui.label(RichText::new(&name).monospace().color(p.text));
            ui.label(RichText::new(format!("({cols})")).color(p.text_dim));
            if unique {
                ui.label(RichText::new("unique").size(FS_SMALL).color(p.text_faint));
            }
            if ui
                .small_button(icon::TRASH)
                .on_hover_text("drop index (pending)")
                .clicked()
            {
                drop = Some(id);
            }
        });
    }
    if let Some(id) = drop {
        v.s.drop_index(id);
    }
    // X14: name, the table's columns picked in key order, method, unique.
    let methods = pickers::index_methods(v.s.doc.engine);
    ui.horizontal_wrapped(|ui| {
        let ni = &mut v.new_index;
        ui.add(
            egui::TextEdit::singleline(&mut ni.name)
                .hint_text(w::hint("name (optional)"))
                .desired_width(150.0),
        );
        w::ordered_pick(ui, "new_index_cols", &mut ni.cols, &cols, "add column");
        if !methods.is_empty() {
            ni.method = ni.method.min(methods.len() - 1);
            egui::ComboBox::from_id_salt("new_index_method")
                .selected_text(format!("using {}", methods[ni.method]))
                .show_ui(ui, |ui| {
                    for (i, m) in methods.iter().enumerate() {
                        let label = if i == 0 {
                            format!("{m} (default)")
                        } else {
                            (*m).to_owned()
                        };
                        ui.selectable_value(&mut ni.method, i, label);
                    }
                })
                .response
                .on_hover_text("index method");
        }
        ui.checkbox(&mut ni.unique, "unique");
        if ui
            .add_enabled(
                !ni.cols.is_empty(),
                egui::Button::new(format!("{}  Index", icon::PLUS)).small(),
            )
            .on_disabled_hover_text("pick the columns first")
            .clicked()
        {
            let ni = v.new_index.clone();
            // The engine default (first entry) adds no `using` clause.
            let method = (ni.method > 0)
                .then(|| methods.get(ni.method).copied())
                .flatten();
            match v.s.add_index_cols(&ni.name, &ni.cols, ni.unique, method) {
                Ok(()) => {
                    v.new_index = Default::default();
                    v.error = None;
                }
                Err(e) => v.error = Some(e.to_string()),
            }
        }
    });
}

fn fks_section(
    ui: &mut egui::Ui,
    p: &Palette,
    v: &mut StructView,
    tables: &[TableInfo],
    out: &mut Out,
) {
    let tid = v.s.table;
    let Some(t) = v.s.doc.table(tid) else {
        return;
    };
    let rows: Vec<(u32, String, String)> = t
        .fks
        .iter()
        .map(|f| {
            let cols: Vec<String> = f
                .columns
                .iter()
                .filter_map(|i| t.col(*i).map(|c| c.name.clone()))
                .collect();
            let target = v.s.doc.table(f.ref_table);
            let rcols: Vec<String> = f
                .ref_columns
                .iter()
                .filter_map(|i| target.and_then(|t| t.col(*i)).map(|c| c.name.clone()))
                .collect();
            (
                f.id,
                f.name.clone(),
                format!(
                    "({}) → {}({}) on delete {}",
                    cols.join(", "),
                    target.map_or("?", |t| t.name.as_str()),
                    rcols.join(", "),
                    f.on_delete.sql()
                ),
            )
        })
        .collect();
    section(ui, p, "Foreign keys", rows.len());
    let mut drop = None;
    for (id, name, what) in rows {
        ui.horizontal(|ui| {
            ui.label(RichText::new(icon::LINK).color(p.accent_text));
            ui.label(RichText::new(&name).monospace().color(p.text));
            ui.label(RichText::new(what).color(p.text_dim));
            if ui
                .small_button(icon::TRASH)
                .on_hover_text("drop FK (pending)")
                .clicked()
            {
                drop = Some(id);
            }
        });
    }
    if let Some(id) = drop {
        v.s.drop_fk(id);
    }
    new_fk_row(ui, p, v, tables, out);
}

/// X14: the new-foreign-key pickers: local columns → target table (this
/// schema first, then the others, qualified) → target columns (its primary
/// key filled in when picked) → ON DELETE / ON UPDATE → + Foreign key. The
/// old `a > t.b` text form stays under "type it instead".
fn new_fk_row(
    ui: &mut egui::Ui,
    p: &Palette,
    v: &mut StructView,
    tables: &[TableInfo],
    out: &mut Out,
) {
    let tid = v.s.table;
    let Some(t) = v.s.doc.table(tid) else {
        return;
    };
    let schema = t.schema.clone();
    let own: Vec<String> = t.columns.iter().map(|c| c.name.clone()).collect();
    let engine = v.s.doc.engine;
    let nf = &mut v.new_fk;
    let is_table = |t: &&TableInfo| t.view_def.is_none() && t.kind.contains("TABLE");
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("columns").size(FS_SMALL).color(p.text_faint));
        w::ordered_pick(ui, "new_fk_cols", &mut nf.cols, &own, "add column");
        ui.label(RichText::new(icon::ARROW_RIGHT).color(p.text_faint));
        let shown = nf.target.as_ref().map_or_else(
            || w::hint("target table"),
            |(s, n)| {
                RichText::new(if *s == schema {
                    n.clone()
                } else {
                    format!("{s}.{n}")
                })
                .monospace()
            },
        );
        let mut picked: Option<(String, String)> = None;
        egui::ComboBox::from_id_salt("new_fk_target")
            .selected_text(shown)
            .height(360.0)
            .show_ui(ui, |ui| {
                let same = tables
                    .iter()
                    .filter(is_table)
                    .filter(|t| t.schema == schema);
                let rest = tables
                    .iter()
                    .filter(is_table)
                    .filter(|t| t.schema != schema);
                for t in same {
                    let on = nf.target.as_ref() == Some(&(t.schema.clone(), t.name.clone()));
                    if ui
                        .selectable_label(on, RichText::new(&t.name).monospace())
                        .clicked()
                    {
                        picked = Some((t.schema.clone(), t.name.clone()));
                    }
                }
                let mut first = true;
                for t in rest {
                    if first {
                        ui.separator();
                        ui.label(w::hint("other schemas"));
                        first = false;
                    }
                    let on = nf.target.as_ref() == Some(&(t.schema.clone(), t.name.clone()));
                    if ui
                        .selectable_label(
                            on,
                            RichText::new(format!("{}.{}", t.schema, t.name)).monospace(),
                        )
                        .clicked()
                    {
                        picked = Some((t.schema.clone(), t.name.clone()));
                    }
                }
            });
        if let Some(target) = picked
            && nf.target.as_ref() != Some(&target)
        {
            // The target's primary key is what an FK points at nearly always.
            nf.ref_cols = tables
                .iter()
                .find(|t| t.schema == target.0 && t.name == target.1)
                .map(|t| {
                    t.columns
                        .iter()
                        .filter(|c| c.is_pk)
                        .map(|c| c.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            nf.target = Some(target);
        }
        if let Some((ts, tn)) = &nf.target {
            let theirs: Vec<String> = tables
                .iter()
                .find(|t| &t.schema == ts && &t.name == tn)
                .map(|t| t.columns.iter().map(|c| c.name.clone()).collect())
                .unwrap_or_default();
            ui.label(RichText::new("(").color(p.text_faint));
            w::ordered_pick(
                ui,
                "new_fk_ref_cols",
                &mut nf.ref_cols,
                &theirs,
                "add column",
            );
            ui.label(RichText::new(")").color(p.text_faint));
        }
    });
    ui.horizontal_wrapped(|ui| {
        let actions = pickers::fk_actions(engine);
        for (label, slot, salt) in [
            ("on delete", &mut nf.on_delete, "new_fk_on_delete"),
            ("on update", &mut nf.on_update, "new_fk_on_update"),
        ] {
            ui.label(RichText::new(label).size(FS_SMALL).color(p.text_faint));
            if !actions.contains(slot) {
                *slot = FkAction::NoAction;
            }
            egui::ComboBox::from_id_salt(salt)
                .selected_text(slot.sql().to_uppercase())
                .show_ui(ui, |ui| {
                    for a in actions {
                        ui.selectable_value(slot, *a, a.sql().to_uppercase());
                    }
                });
        }
        let spec = nf.spec();
        let ready = spec
            .as_ref()
            .is_some_and(|s| !s.columns.is_empty() && s.columns.len() == s.ref_columns.len());
        if ui
            .add_enabled(
                ready,
                egui::Button::new(format!("{}  Foreign key", icon::PLUS)).small(),
            )
            .on_disabled_hover_text("pick the columns, the target table and as many target columns")
            .clicked()
        {
            out.add_fk = spec;
        }
    });
    // The pre-X14 text form, for typing it in one go.
    egui::CollapsingHeader::new(
        RichText::new("type it instead")
            .size(FS_SMALL)
            .color(p.text_dim),
    )
    .id_salt("new_fk_text")
    .default_open(false)
    .show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut v.new_fk.text)
                    .hint_text(w::hint("customer_id > customers.id"))
                    .desired_width(240.0),
            );
            if ui
                .small_button(format!("{}  Foreign key", icon::PLUS))
                .clicked()
            {
                let text = v.new_fk.text.clone();
                match v.s.add_fk(&text) {
                    Ok(()) => {
                        v.new_fk = NewFk::default();
                        v.error = None;
                    }
                    Err(e) => v.error = Some(e.to_string()),
                }
            }
        });
    });
}

fn checks_section(ui: &mut egui::Ui, p: &Palette, v: &mut StructView, live: &[(String, String)]) {
    section(ui, p, "Checks", live.len() + v.s.add_checks.len());
    for (name, def) in live {
        let dropped = v.s.drop_checks.contains(name);
        ui.horizontal(|ui| {
            ui.label(RichText::new(icon::CHECK_SQUARE).color(p.text_faint));
            let n = RichText::new(name).monospace();
            ui.label(if dropped {
                n.strikethrough().color(p.danger)
            } else {
                n.color(p.text)
            });
            ui.label(RichText::new(def).color(p.text_dim));
            if dropped {
                if ui.small_button("Keep").clicked() {
                    v.s.drop_checks.retain(|x| x != name);
                }
            } else if ui
                .small_button(icon::TRASH)
                .on_hover_text("drop check (pending)")
                .clicked()
            {
                v.s.drop_checks.push(name.clone());
            }
        });
    }
    let mut remove = None;
    for (i, e) in v.s.add_checks.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(RichText::new(icon::CHECK_SQUARE).color(p.success));
            ui.label(
                RichText::new(format!("check ({e})"))
                    .monospace()
                    .color(p.text),
            );
            ui.label(RichText::new("new").size(FS_SMALL).color(p.success));
            if ui
                .small_button(icon::X)
                .on_hover_text("remove this pending check")
                .clicked()
            {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        v.s.add_checks.remove(i);
    }
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut v.new_check)
                .hint_text(w::hint("total >= 0"))
                .desired_width(240.0),
        );
        if ui.small_button(format!("{}  Check", icon::PLUS)).clicked()
            && !v.new_check.trim().is_empty()
        {
            v.s.add_checks.push(v.new_check.trim().to_owned());
            v.new_check.clear();
        }
    });
}
