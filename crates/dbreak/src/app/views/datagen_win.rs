//! X6: the "Generate data…" window over [`crate::datagen`]. Opened from an
//! explorer table (that table, its parents listed but off) or from an ERD
//! design (every table of the design). Per column: generator, parameters
//! and NULL share; "Ask AI to choose" sends the columns to the Assistant,
//! whose reply is only parsed (Apply generators), never run. Output: a
//! preview, Open in console, Save .sql…, or Apply = the prod guard, the
//! linter and the confirmation, then one transaction (`Request::ApplyDdl`).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};

use super::*;
use crate::datagen::{self, Gen, GenPlan};
use crate::erd::design::{DCheck, Design};
use crate::ui::tokens::semibold;

/// Lines of the script shown in the preview.
const PREVIEW_LINES: usize = 60;
/// Rows per table in the preview.
const PREVIEW_ROWS: usize = 3;

pub(super) struct GenWin {
    pub plan: GenPlan,
    /// Data source the script is for.
    pub source_id: String,
    /// What the plan came from (window subtitle).
    pub from: String,
    pub preview: String,
    pub stats: (usize, usize),
    pub dirty: bool,
    /// The ApplyDdl request in flight.
    pub applying: Option<u64>,
    pub status: Option<(bool, String)>,
}

fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

impl GenWin {
    fn new(plan: GenPlan, source_id: String, from: String) -> Self {
        Self {
            plan,
            source_id,
            from,
            preview: String::new(),
            stats: (0, 0),
            dirty: true,
            applying: None,
            status: None,
        }
    }
}

/// The live schema of `tables` (one schema) as a design, CHECKs included
/// (the generator reads value lists from them).
fn live_design(engine: crate::driver::Engine, schema: &str, tables: &[TableInfo]) -> Design {
    let mut d = Design::from_schema("generate", engine, schema, tables);
    for t in &mut d.tables {
        if let Some(info) = tables
            .iter()
            .find(|x| x.schema == t.schema && x.name == t.name)
        {
            for (name, expr) in crate::erd::structure::live_checks(info) {
                if !t.checks.iter().any(|k| k.expr == expr) {
                    t.checks.push(DCheck {
                        name: Some(name),
                        expr,
                    });
                }
            }
        }
    }
    d
}

/// Parameters of one generator, edited in place; true when changed.
fn params(ui: &mut egui::Ui, g: &mut Gen, today: NaiveDate) -> bool {
    let mut ch = false;
    let p = pal(ui);
    match g {
        Gen::Sequence { start } => {
            ui.label(RichText::new("from").color(p.text_faint));
            ch |= ui.add(egui::DragValue::new(start)).changed();
        }
        Gen::IntRange { min, max } => {
            ch |= ui.add(egui::DragValue::new(min)).changed();
            ui.label(RichText::new("to").color(p.text_faint));
            ch |= ui.add(egui::DragValue::new(max)).changed();
        }
        Gen::DecRange { min, max, scale } => {
            ch |= ui.add(egui::DragValue::new(min).speed(1.0)).changed();
            ui.label(RichText::new("to").color(p.text_faint));
            ch |= ui.add(egui::DragValue::new(max).speed(1.0)).changed();
            ui.label(RichText::new("decimals").color(p.text_faint));
            ch |= ui.add(egui::DragValue::new(scale).range(0..=6)).changed();
        }
        Gen::Lorem { words } => {
            ch |= ui.add(egui::DragValue::new(words).range(1..=60)).changed();
            ui.label(RichText::new("words").color(p.text_faint));
        }
        Gen::DateRange { from, to, time } => {
            let mut days = (*to - *from).num_days().max(0);
            ui.label(RichText::new("last").color(p.text_faint));
            if ui
                .add(egui::DragValue::new(&mut days).range(0..=36500))
                .changed()
            {
                *to = today;
                *from = today - Duration::days(days);
                ch = true;
            }
            ui.label(RichText::new("days").color(p.text_faint));
            ch |= ui.checkbox(time, "time").changed();
        }
        Gen::Pick(list) => {
            let mut s = list.join(", ");
            if ui
                .add(egui::TextEdit::singleline(&mut s).desired_width(220.0))
                .on_hover_text("values, comma-separated")
                .changed()
            {
                *list = s
                    .split(',')
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
                    .collect();
                ch = true;
            }
        }
        Gen::FkPick { table, column } => {
            ui.label(
                RichText::new(format!("→ {table}.{column} (a random parent row)"))
                    .color(p.text_dim),
            );
        }
        Gen::Bool { true_ratio } => {
            let mut pct = *true_ratio * 100.0;
            if ui
                .add(
                    egui::DragValue::new(&mut pct)
                        .range(0.0..=100.0)
                        .suffix(" % true"),
                )
                .changed()
            {
                *true_ratio = pct / 100.0;
                ch = true;
            }
        }
        Gen::Const(v) => {
            ch |= ui
                .add(egui::TextEdit::singleline(v).desired_width(160.0))
                .changed();
        }
        Gen::Skip => {
            ui.label(RichText::new("default / identity").color(p.text_faint));
        }
        _ => {}
    }
    ch
}

impl DBreakApp {
    /// Explorer "Generate data…": `table` of `schema` on source `si`, its
    /// FK parents listed (off).
    pub(super) fn open_generator(&mut self, si: usize, schema: &str, table: &str) {
        let Some(src) = self.sources.get(si) else {
            return;
        };
        let engine = db::dialect(src.ds.kind).engine();
        let infos: Vec<TableInfo> = src
            .tables
            .iter()
            .filter(|t| t.schema == schema && t.kind == "TABLE")
            .cloned()
            .collect();
        let d = live_design(engine, schema, &infos);
        let Some(main) = d.table_named(table) else {
            return;
        };
        let mut ids = vec![main.id];
        ids.extend(main.fks.iter().map(|f| f.ref_table));
        ids.dedup();
        let mut plan = datagen::plan_for(&d, &ids, 100, today());
        for t in &mut plan.tables {
            if t.name != table {
                t.include = false;
                t.rows = 10;
            }
        }
        let from = format!("{schema}.{table} on {}", src.ds.name);
        self.dialogs.gen_win = Some(Box::new(GenWin::new(plan, src.ds.id.clone(), from)));
    }

    /// ERD design "Generate data…": every table of `doc`, for `source_id`.
    pub(super) fn open_generator_for_design(&mut self, doc: &Design, source_id: String) {
        let plan = datagen::plan_for(doc, &[], 20, today());
        let from = format!("design {}", doc.name);
        self.dialogs.gen_win = Some(Box::new(GenWin::new(plan, source_id, from)));
    }

    /// The Assistant's `{"generators": …}` applied to the open window.
    pub(super) fn apply_generators(&mut self, map: &BTreeMap<String, String>) {
        let Some(g) = self.dialogs.gen_win.as_mut() else {
            self.notify(ToastKind::Info, "open Generate data… first");
            return;
        };
        let n = datagen::apply_choices(&mut g.plan, map, today());
        g.dirty = true;
        self.notify(
            ToastKind::Info,
            format!("Assistant choices applied to {n} column(s)"),
        );
    }

    fn generator_dialect(&self, source_id: &str) -> &'static dyn db::Dialect {
        self.src_index(source_id)
            .map(|si| db::dialect(self.sources[si].ds.kind))
            .unwrap_or_else(|| self.dialect())
    }

    pub(super) fn generator_window(&mut self, ctx: &egui::Context) {
        let Some(mut g) = self.dialogs.gen_win.take() else {
            return;
        };
        let d = self.generator_dialect(&g.source_id);
        if g.dirty {
            // The preview is built from a few rows per table only (a 100k-row
            // plan takes ~0.3 s to write in a debug build); the counts are
            // arithmetic.
            let batch = g.plan.batch.max(1);
            g.stats = g
                .plan
                .tables
                .iter()
                .filter(|t| t.include)
                .fold((0, 0), |(r, s), t| (r + t.rows, s + t.rows.div_ceil(batch)));
            let mut head = g.plan.clone();
            for t in &mut head.tables {
                t.rows = t.rows.min(PREVIEW_ROWS);
            }
            head.batch = PREVIEW_ROWS;
            let body: String = datagen::script(&head, d)
                .iter()
                .map(|s| format!("{};\n", s.sql))
                .collect();
            g.preview = body
                .lines()
                .take(PREVIEW_LINES)
                .collect::<Vec<_>>()
                .join("\n");
            g.preview.push_str("\n-- … (the first rows of each table)");
            g.dirty = false;
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        let today = today();
        let mut open = true;
        let (mut ask, mut to_console, mut save, mut apply, mut auto) =
            (false, false, false, false, false);
        let source_name = self
            .src_index(&g.source_id)
            .map(|si| self.sources[si].ds.name.clone())
            .unwrap_or_default();
        egui::Window::new(format!("{}  Generate data", icon::MAGIC_WAND))
            .id(egui::Id::unique("datagen_window"))
            .open(&mut open)
            .fade_in(false)
            .collapsible(false)
            .resizable(true)
            .default_size([980.0, 640.0])
            .anchor(egui::Align2::CENTER_TOP, [0.0, 50.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&g.from).color(p.text_dim));
                    ui.label(RichText::new("·").color(p.text_faint));
                    ui.label(RichText::new("seed").color(p.text_faint));
                    g.dirty |= ui.add(egui::DragValue::new(&mut g.plan.seed)).changed();
                    ui.label(RichText::new("rows per INSERT").color(p.text_faint));
                    g.dirty |= ui
                        .add(egui::DragValue::new(&mut g.plan.batch).range(1..=5000))
                        .changed();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ask = ui
                            .button(format!("{}  Ask AI to choose", icon::SPARKLE))
                            .on_hover_text(
                                "send the column list to the Assistant; its reply only proposes generators",
                            )
                            .clicked();
                        auto = ui
                            .button(format!("{}  Auto-choose", icon::ARROW_CLOCKWISE))
                            .on_hover_text("pick generators again from names and types")
                            .clicked();
                    });
                });
                ui.add_space(S1);
                let list_h = (ui.available_height() - 250.0).max(160.0);
                egui::ScrollArea::vertical()
                    .id_salt("datagen_tables")
                    .max_height(list_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (ti, t) in g.plan.tables.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                g.dirty |= ui.checkbox(&mut t.include, "").changed();
                                ui.label(
                                    RichText::new(format!("{}. {}", ti + 1, t.qualified()))
                                        .family(semibold())
                                        .color(if t.include { p.text } else { p.text_faint }),
                                );
                                g.dirty |= ui
                                    .add(
                                        egui::DragValue::new(&mut t.rows)
                                            .range(0..=1_000_000)
                                            .suffix(" rows"),
                                    )
                                    .changed();
                            });
                            if !t.include {
                                continue;
                            }
                            egui::Grid::new(("datagen_cols", ti))
                                .striped(true)
                                .num_columns(5)
                                .min_col_width(110.0)
                                .spacing([S3, 3.0])
                                .show(ui, |ui| {
                                    for (k, c) in t.cols.iter_mut().enumerate() {
                                        ui.label(RichText::new(&c.name).monospace().color(p.text));
                                        ui.label(
                                            RichText::new(dbreak_core::text::clip_chars(&c.ty, 24))
                                                .size(FS_SMALL)
                                                .color(p.text_faint),
                                        );
                                        let mut pick = None;
                                        egui::ComboBox::from_id_salt(("datagen_how", ti, k))
                                            .selected_text(c.how.name())
                                            .width(120.0)
                                            .show_ui(ui, |ui| {
                                                for n in datagen::NAMES {
                                                    if n == "fk pick" && c.fk.is_none() {
                                                        continue;
                                                    }
                                                    if ui
                                                        .selectable_label(c.how.name() == n, n)
                                                        .clicked()
                                                    {
                                                        pick = Some(n);
                                                    }
                                                }
                                            });
                                        if let Some(n) = pick
                                            && let Some(new) = Gen::from_name(n, c.fk.as_ref(), today)
                                        {
                                            c.how = new;
                                            g.dirty = true;
                                        }
                                        ui.horizontal(|ui| g.dirty |= params(ui, &mut c.how, today));
                                        if c.nullable && c.how != Gen::Skip {
                                            let mut pct = c.null_ratio * 100.0;
                                            if ui
                                                .add(
                                                    egui::DragValue::new(&mut pct)
                                                        .range(0.0..=100.0)
                                                        .suffix(" % null"),
                                                )
                                                .changed()
                                            {
                                                c.null_ratio = pct / 100.0;
                                                g.dirty = true;
                                            }
                                        } else {
                                            ui.label("");
                                        }
                                        ui.end_row();
                                    }
                                });
                            ui.add_space(S2);
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Preview").family(semibold()).color(p.text));
                    ui.label(
                        RichText::new(format!(
                            "{} rows in {} statements, parents first · foreign keys pick random existing parent rows",
                            with_commas(g.stats.0),
                            g.stats.1
                        ))
                        .size(FS_SMALL)
                        .color(p.text_faint),
                    );
                });
                egui::ScrollArea::both()
                    .id_salt("datagen_preview")
                    .max_height(150.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.label(RichText::new(&g.preview).monospace().size(FS_SMALL).color(p.text_dim));
                    });
                if let Some((ok, msg)) = &g.status {
                    ui.label(RichText::new(msg).color(if *ok { p.success } else { p.danger }));
                }
                crate::ui::dialog::footer(ui, |ui| {
                    let busy = g.applying.is_some();
                    apply = crate::ui::dialog::primary(
                        ui,
                        &format!("Apply to {source_name}…"),
                        !busy && g.stats.0 > 0,
                        true,
                    )
                    .clicked();
                    save = ui.button(format!("{}  Save .sql…", icon::FLOPPY_DISK)).clicked();
                    to_console = ui
                        .button(format!("{}  Open in console", icon::TERMINAL_WINDOW))
                        .clicked();
                    if busy {
                        ui.spinner();
                    }
                });
            });
        if open && self.dialogs.confirm.is_none() && crate::ui::dialog::esc_closes(ctx) {
            open = false;
        }
        if auto {
            let tables: Vec<(String, String)> = g
                .plan
                .tables
                .iter()
                .map(|t| (t.schema.clone(), t.name.clone()))
                .collect();
            if let Some(si) = self.src_index(&g.source_id) {
                let engine = d.engine();
                let schemas: BTreeSet<&str> = tables.iter().map(|(s, _)| s.as_str()).collect();
                for s in schemas {
                    let infos: Vec<TableInfo> = self.sources[si]
                        .tables
                        .iter()
                        .filter(|t| t.schema == s && t.kind == "TABLE")
                        .cloned()
                        .collect();
                    let doc = live_design(engine, s, &infos);
                    let fresh = datagen::plan_for(&doc, &[], 1, today);
                    for t in g.plan.tables.iter_mut().filter(|t| t.schema == s) {
                        if let Some(f) = fresh.tables.iter().find(|f| f.name == t.name) {
                            t.cols = f.cols.clone();
                        }
                    }
                }
                g.dirty = true;
            }
        }
        let script = (to_console || save || apply).then(|| datagen::script_text(&g.plan, d));
        let stmts = apply.then(|| datagen::script(&g.plan, d));
        let prompt = ask.then(|| datagen::ai_prompt(&g.plan));
        let source_id = g.source_id.clone();
        if open {
            self.dialogs.gen_win = Some(g);
        }
        // X17 (P5): the generator's source may have AI off (the active
        // console's is checked again by ai_send_as).
        let off = prompt.as_ref().and_then(|_| {
            self.src_index(&source_id).and_then(|si| {
                self.ai_off_for(si).or_else(|| {
                    // Review G-13: the prompt is the schema.
                    (!self.sources[si].ds.agent_privacy().schema()).then(|| {
                        "AI privacy of this data source is \"nothing\": nothing is sent".to_owned()
                    })
                })
            })
        });
        let prompt = match off {
            Some(why) => {
                self.notify(ToastKind::Info, why);
                None
            }
            None => prompt,
        };
        if let Some(p) = prompt {
            self.show_assistant = true;
            self.focus_assistant = true;
            self.ai_send_as(p, Some("Choose test-data generators".into()));
        }
        if to_console && let Some(s) = &script {
            let name = self.unique_console_name();
            self.push_console(name, s.clone(), source_id.clone());
        }
        if save
            && let Some(s) = &script
            && self.demo.is_none()
            && self.screenshot_path.is_none()
            && let Some(path) = rfd::FileDialog::new()
                .set_title("Save generated data as…")
                .set_file_name("generated-data.sql")
                .save_file()
        {
            match std::fs::write(&path, s) {
                Ok(()) => self.notify(ToastKind::Info, format!("Saved {}", path.display())),
                Err(e) => self.notify(ToastKind::Error, format!("generated data not saved: {e}")),
            }
        }
        if let Some(stmts) = stmts {
            let sqls: Vec<String> = stmts.into_iter().map(|s| s.sql).collect();
            self.apply_generated(sqls, false);
        }
    }

    /// Apply: prod guard → access mode → linter + confirmation → one
    /// transaction. `confirmed`: `statements` are the ones the dialog showed
    /// (S5a: never rebuilt from the plan on confirm).
    pub(super) fn apply_generated(&mut self, statements: Vec<String>, confirmed: bool) {
        let Some(g) = self.dialogs.gen_win.as_ref() else {
            return;
        };
        let Some(si) = self.src_index(&g.source_id) else {
            return;
        };
        if statements.is_empty() {
            return;
        }
        let src = &self.sources[si];
        let set_status = |app: &mut Self, ok: bool, msg: String| {
            if let Some(g) = app.dialogs.gen_win.as_mut() {
                g.status = Some((ok, msg));
            }
        };
        if src.connected.is_none() {
            set_status(self, false, "connect the data source first".into());
            return;
        }
        if !src.writes_open() {
            let msg = format!(
                "Refused: {} is read-only / prod. Allow writes first (palette: Allow writes for 10 minutes…).",
                src.ds.name
            );
            self.log(msg.clone(), false);
            set_status(self, false, msg);
            self.notify(ToastKind::Error, "refused: read-only data source");
            return;
        }
        // S5a: the access mode's own rule, as in the console.
        if let Some(msg) = self.apply_refusal(si, &statements) {
            set_status(self, false, msg);
            return;
        }
        let Some(g) = self.dialogs.gen_win.as_ref() else {
            return;
        };
        let rows: usize = g.stats.0;
        if !confirmed {
            let ci = self.console_for_source(si);
            let stmts: Vec<sql::Statement> = statements
                .iter()
                .map(|s| sql::Statement {
                    range: 0..s.len(),
                    text: s.clone(),
                })
                .collect();
            let findings = self.lint_statements(ci, &stmts);
            let src = &self.sources[si];
            let reason = format!(
                "Insert {} generated rows into {} ({}): {} statement{} in one transaction (rolled back on the first error).",
                with_commas(rows),
                src.ds.name,
                src.ds.group.label().to_lowercase(),
                statements.len(),
                if statements.len() == 1 { "" } else { "s" }
            );
            let shown: String = statements
                .iter()
                .map(|s| format!("{s};"))
                .collect::<Vec<_>>()
                .join("\n");
            self.dialogs.confirm = Some(Confirm {
                what: confirm::ConfirmWhat::ApplyGenerated {
                    statements: statements.clone(),
                },
                title: "Insert the generated data?".into(),
                reason,
                sql: shown,
                rows: Some(rows as u64),
                source_id: src.ds.id.clone(),
                findings,
                offer_skip: false,
                skip: false,
            });
            return;
        }
        let sci = self.console_for_source(si);
        self.ensure_console(sci);
        let id = self.next_id;
        self.next_id += 1;
        self.log(
            format!("> generate data ({} statements)", statements.len()),
            false,
        );
        if let Some(g) = self.dialogs.gen_win.as_mut() {
            g.applying = Some(id);
            g.status = None;
        }
        self.consoles[sci].db.send(Request::ApplyDdl {
            id,
            statements,
            transactional: true,
        });
    }

    /// A `DdlApplied` for the generator: true when it was one.
    pub(super) fn generator_applied(&mut self, r: &Response) -> bool {
        let Response::DdlApplied {
            id,
            total,
            failed,
            elapsed_ms,
            ..
        } = r
        else {
            return false;
        };
        let Some(g) = self
            .dialogs
            .gen_win
            .as_mut()
            .filter(|g| g.applying == Some(*id))
        else {
            return false;
        };
        g.applying = None;
        let rows = g.stats.0;
        let (ok, msg) = match failed {
            None => (
                true,
                format!(
                    "Inserted {} rows ({total} statements) in {elapsed_ms} ms",
                    with_commas(rows)
                ),
            ),
            Some((i, e)) => (
                false,
                format!("Statement {} failed, everything rolled back: {e}", i + 1),
            ),
        };
        g.status = Some((ok, msg.clone()));
        self.log(msg.clone(), !ok);
        self.notify(
            if ok {
                ToastKind::Info
            } else {
                ToastKind::Error
            },
            msg,
        );
        true
    }
}
