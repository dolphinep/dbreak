//! W3b: the Compare schemas window and the `Compare · A ↔ B` editor tab.
//!
//! The window picks two data sources / schemas (connecting them on demand)
//! or an ERD design against a schema, the direction and what to ignore. The
//! tab shows the difference tree (● added / ● removed / ● changed, expand to
//! columns, click for both definitions side by side) next to the migration
//! script (read-only, highlighted) with Open in console (a new console bound
//! to the target: running it goes through the usual confirmation, linter
//! and prod guard), Copy, Save as .sql and Re-compare. The comparing itself
//! is `crate::erd::compare` (pure).

use egui::{Frame, Margin, RichText};

use super::*;
use crate::erd::compare::{self as cmp, Comparison, ItemKind, Options, Presence, SideInfo};
use crate::erd::design::Design;
use crate::ui::tokens::semibold;

/// One side of a comparison.
#[derive(Clone, Debug)]
pub(super) enum Side {
    Source {
        id: String,
        schema: String,
    },
    /// An ERD design (W3a): its name and the document when compared.
    Design {
        name: String,
        doc: Box<Design>,
    },
}

/// The Compare schemas window.
pub(super) struct CompareDlg {
    left: Pick,
    right: Pick,
    /// Left = this design (from the ERD's Design mode) instead of a schema.
    left_design: Option<(String, Box<Design>)>,
    opts: Options,
}

#[derive(Clone, Default)]
struct Pick {
    source: String,
    schema: String,
}

/// An open `Compare` tab.
pub(super) struct CompareView {
    pub uid: u64,
    left: Side,
    right: Side,
    pub opts: Options,
    pub result: Option<Comparison>,
    /// Re-compare asked: wait for schema loads newer than these gens.
    waiting: Option<[u64; 2]>,
    /// Selected tree row: table index, item index (None = the table).
    selected: Option<(usize, Option<usize>)>,
    /// Open these table rows once (demo).
    open_tables: Vec<String>,
    error: Option<String>,
    /// egui state of its panels and scroll areas (dropped when the tab
    /// closes).
    pub egui: egui_gc::Ids,
}

impl CompareView {
    pub fn title(&self, app: &DBreakApp) -> String {
        format!(
            "{}  Compare · {} ↔ {}",
            icon::GIT_DIFF,
            app.side_short(&self.left),
            app.side_short(&self.right)
        )
    }
}

/// What the tab's buttons asked for.
enum CmpAct {
    Recompute,
    Recompare,
    OpenConsole,
    Copy,
    Save,
}

impl DBreakApp {
    fn side_short(&self, s: &Side) -> String {
        match s {
            Side::Source { id, schema } => {
                let name = self
                    .src_index(id)
                    .map(|i| self.sources[i].ds.name.clone())
                    .unwrap_or_else(|| id.clone());
                format!("{name}/{schema}")
            }
            Side::Design { name, .. } => format!("design {name}"),
        }
    }

    /// Schemas with tables in source `si` (sorted).
    fn table_schemas(&self, si: usize) -> Vec<String> {
        let mut s: Vec<String> = self.sources[si]
            .tables
            .iter()
            .filter(|t| t.kind.contains("TABLE"))
            .map(|t| t.schema.clone())
            .collect();
        s.sort();
        s.dedup();
        s
    }

    /// Open the window; `left` = (source, schema) from an explorer menu.
    pub(super) fn open_compare(&mut self, left: Option<(usize, Option<String>)>) {
        let left_si = left
            .as_ref()
            .map(|(si, _)| *si)
            .or_else(|| self.console_source(self.active))
            .or(if self.sources.is_empty() {
                None
            } else {
                Some(0)
            });
        let Some(lsi) = left_si else {
            self.notify(ToastKind::Error, "add a data source first");
            return;
        };
        let lschema = left
            .and_then(|(_, s)| s)
            .unwrap_or_else(|| self.default_schema(lsi));
        // The right side: another source when there is one, else the same.
        let rsi = (0..self.sources.len()).find(|&i| i != lsi).unwrap_or(lsi);
        let rschema = if rsi == lsi {
            self.table_schemas(lsi)
                .into_iter()
                .find(|s| *s != lschema)
                .unwrap_or_else(|| lschema.clone())
        } else {
            self.default_schema(rsi)
        };
        self.dialogs.compare_dlg = Some(CompareDlg {
            left: Pick {
                source: self.sources[lsi].ds.id.clone(),
                schema: lschema,
            },
            right: Pick {
                source: self.sources[rsi].ds.id.clone(),
                schema: rschema,
            },
            left_design: None,
            opts: Options::default(),
        });
    }

    /// "Compare design with…" of the ERD's Design mode: the design is A.
    pub(super) fn open_compare_design(&mut self, vi: usize) {
        let Some(ds) = self.erd.views[vi].design.as_ref() else {
            return;
        };
        let doc = Box::new(ds.doc.clone());
        let name = doc.name.clone();
        let source = self.erd.views[vi].source.clone();
        let schema = doc.schema.clone();
        self.dialogs.compare_dlg = Some(CompareDlg {
            left: Pick::default(),
            right: Pick { source, schema },
            left_design: Some((name, doc)),
            opts: Options::default(),
        });
    }

    /// Where a source side is: `Ok(tables)` once its schema is loaded.
    fn side_status(&self, id: &str, schema: &str) -> Result<usize, String> {
        let Some(si) = self.src_index(id) else {
            return Err("pick a data source".into());
        };
        let s = &self.sources[si];
        if let Some(e) = &s.failed {
            return Err(format!("connect failed: {e}"));
        }
        if s.connecting {
            return Err("connecting…".into());
        }
        if s.connected.is_none() {
            return Err("not connected".into());
        }
        if s.schema_gen == 0 {
            return Err("loading schema…".into());
        }
        Ok(s.tables
            .iter()
            .filter(|t| t.schema == schema && t.kind.contains("TABLE"))
            .count())
    }

    /// The window (every frame).
    pub(super) fn compare_window(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.dialogs.compare_dlg.take() else {
            return;
        };
        // Connect picked sources on demand.
        for id in [dlg.left.source.clone(), dlg.right.source.clone()] {
            if let Some(si) = self.src_index(&id) {
                let s = &self.sources[si];
                if s.connected.is_none() && !s.connecting && s.failed.is_none() {
                    self.connect_source(si);
                }
                // A schema the source does not have: its default one.
                let schemas = self.table_schemas(si);
                for pick in [&mut dlg.left, &mut dlg.right] {
                    if pick.source == id && !schemas.is_empty() && !schemas.contains(&pick.schema) {
                        pick.schema = self.default_schema(si);
                    }
                }
            }
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        let mut open = true;
        let mut go = false;
        let mut cancel = false;
        let left_status = if dlg.left_design.is_some() {
            Ok(0)
        } else {
            self.side_status(&dlg.left.source, &dlg.left.schema)
        };
        let right_status = self.side_status(&dlg.right.source, &dlg.right.schema);
        egui::Window::new(format!("{}  Compare schemas", icon::GIT_DIFF))
            .id(egui::Id::unique("compare_dialog"))
            .open(&mut open)
            .fade_in(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
            .show(ctx, |ui| {
                ui.set_width(560.0);
                egui::Grid::new("compare_grid")
                    .num_columns(2)
                    .spacing([S3, S2 + 2.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("A (left)").color(p.text_dim));
                        ui.horizontal(|ui| match &dlg.left_design {
                            Some((name, doc)) => {
                                ui.label(
                                    RichText::new(format!(
                                        "{}  design {name} · {} tables",
                                        icon::PENCIL_RULER,
                                        doc.tables.len()
                                    ))
                                    .color(p.text),
                                );
                            }
                            None => self.side_picker(ui, "cmp_left", &mut dlg.left, &left_status),
                        });
                        ui.end_row();
                        ui.label(RichText::new("B (right)").color(p.text_dim));
                        ui.horizontal(|ui| {
                            self.side_picker(ui, "cmp_right", &mut dlg.right, &right_status)
                        });
                        ui.end_row();
                        ui.label(RichText::new("Direction").color(p.text_dim));
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut dlg.opts.left_to_right, true, "A → B")
                                .on_hover_text("make B like A: the script runs on B");
                            ui.selectable_value(&mut dlg.opts.left_to_right, false, "B → A")
                                .on_hover_text("make A like B: the script runs on A");
                        });
                        ui.end_row();
                        ui.label(RichText::new("Script").color(p.text_dim));
                        ui.checkbox(&mut dlg.opts.include_drops, "include drops")
                            .on_hover_text("DROP TABLE / COLUMN / index / FK; off = left out");
                        ui.end_row();
                        ui.label(RichText::new("Ignore").color(p.text_dim));
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut dlg.opts.ignore_comments, "comments");
                            ui.checkbox(&mut dlg.opts.ignore_index_names, "index names");
                            ui.checkbox(&mut dlg.opts.ignore_column_order, "column order");
                        });
                        ui.end_row();
                    });
                ui.add_space(S2);
                let same = dlg.left_design.is_none()
                    && dlg.left.source == dlg.right.source
                    && dlg.left.schema == dlg.right.schema;
                if same {
                    ui.label(
                        RichText::new("A and B are the same schema")
                            .size(FS_SMALL)
                            .color(p.yolk_text),
                    );
                }
                let target_design = dlg.left_design.is_some() && !dlg.opts.left_to_right;
                if target_design {
                    ui.label(
                        RichText::new("B → A makes the design the target: Copy / Save only")
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                }
                ui.horizontal(|ui| {
                    let ready = left_status.is_ok() && right_status.is_ok() && !same;
                    if w::primary_button(ui, ready, icon::GIT_DIFF, "Compare").clicked() && ready {
                        go = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if open && self.dialogs.confirm.is_none() && crate::ui::dialog::esc_closes(ctx) {
            open = false;
        }
        if go {
            let left = match dlg.left_design.take() {
                Some((name, doc)) => Side::Design { name, doc },
                None => Side::Source {
                    id: dlg.left.source.clone(),
                    schema: dlg.left.schema.clone(),
                },
            };
            let right = Side::Source {
                id: dlg.right.source.clone(),
                schema: dlg.right.schema.clone(),
            };
            self.open_compare_tab(left, right, dlg.opts.clone());
        } else if open && !cancel {
            self.dialogs.compare_dlg = Some(dlg);
        }
    }

    /// Source + schema dropdowns and the side's status.
    fn side_picker(
        &mut self,
        ui: &mut egui::Ui,
        salt: &str,
        pick: &mut Pick,
        status: &Result<usize, String>,
    ) {
        let p = pal(ui);
        if let Some(id) = self.source_combo(ui, (salt, "src"), &pick.source, 150.0) {
            pick.source = id;
            pick.schema.clear();
        }
        let schemas = self
            .src_index(&pick.source)
            .map(|si| self.table_schemas(si))
            .unwrap_or_default();
        egui::ComboBox::from_id_salt((salt, "schema"))
            .selected_text(if pick.schema.is_empty() {
                "schema".to_owned()
            } else {
                pick.schema.clone()
            })
            .width(140.0)
            .show_ui(ui, |ui| {
                for s in &schemas {
                    ui.selectable_value(&mut pick.schema, s.clone(), s);
                }
            });
        match status {
            Ok(n) => {
                ui.label(
                    RichText::new(format!("{} {n} tables", icon::CHECK))
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
            }
            Err(e) => {
                if e.ends_with('…') {
                    ui.spinner();
                }
                ui.label(RichText::new(e).size(FS_SMALL).color(p.text_faint));
            }
        }
    }

    /// A new Compare tab, computed at once.
    pub(super) fn open_compare_tab(&mut self, left: Side, right: Side, opts: Options) -> u64 {
        let uid = shell::new_uid();
        self.compares.push(CompareView {
            uid,
            left,
            right,
            opts,
            result: None,
            waiting: None,
            selected: None,
            open_tables: Vec::new(),
            error: None,
            egui: egui_gc::Ids::default(),
        });
        let k = self.compares.len() - 1;
        self.compute_compare(k);
        self.focus_compare = Some(uid);
        uid
    }

    pub(super) fn find_compare(&self, uid: u64) -> Option<usize> {
        self.compares.iter().position(|c| c.uid == uid)
    }

    /// A side as a design + where it comes from.
    fn side_design(&self, s: &Side) -> Result<(SideInfo, Design), String> {
        match s {
            Side::Source { id, schema } => {
                let si = self
                    .src_index(id)
                    .ok_or_else(|| format!("data source {id} is gone"))?;
                let src = &self.sources[si];
                let engine = src.ds.kind;
                Ok((
                    SideInfo {
                        source: src.ds.name.clone(),
                        schema: schema.clone(),
                        engine,
                    },
                    cmp::side_design(engine, schema, &src.tables),
                ))
            }
            Side::Design { name, doc } => Ok((
                SideInfo {
                    source: format!("design {name}"),
                    schema: doc.schema.clone(),
                    engine: doc.engine,
                },
                (**doc).clone(),
            )),
        }
    }

    fn side_gen(&self, s: &Side) -> u64 {
        match s {
            Side::Source { id, .. } => self
                .src_index(id)
                .map(|si| self.sources[si].schema_gen)
                .unwrap_or(0),
            Side::Design { .. } => 0,
        }
    }

    /// (Re)build view `k`'s comparison from the loaded schemas.
    pub(super) fn compute_compare(&mut self, k: usize) {
        let v = &self.compares[k];
        let sides = self
            .side_design(&v.left)
            .and_then(|l| self.side_design(&v.right).map(|r| (l, r)));
        let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        let started = std::time::Instant::now();
        let v = &mut self.compares[k];
        match sides {
            Ok(((li, ld), (ri, rd))) => {
                let c = cmp::compare(&li, &ld, &ri, &rd, &v.opts, &stamp);
                let msg = format!(
                    "compare {} ↔ {}: {} differences, {} statements in {} ms",
                    li.label(),
                    ri.label(),
                    c.count(),
                    c.runnable(),
                    started.elapsed().as_millis()
                );
                if v.selected.is_some_and(|(t, _)| t >= c.tables.len()) {
                    v.selected = None;
                }
                v.result = Some(c);
                v.error = None;
                self.log(msg, false);
            }
            Err(e) => v.error = Some(e),
        }
    }

    fn compare_act(&mut self, k: usize, a: CmpAct) {
        match a {
            CmpAct::Recompute => self.compute_compare(k),
            CmpAct::Recompare => {
                let gens = [
                    self.side_gen(&self.compares[k].left),
                    self.side_gen(&self.compares[k].right),
                ];
                let ids: Vec<String> = [&self.compares[k].left, &self.compares[k].right]
                    .into_iter()
                    .filter_map(|s| match s {
                        Side::Source { id, .. } => Some(id.clone()),
                        Side::Design { .. } => None,
                    })
                    .collect();
                for id in ids {
                    if let Some(si) = self.src_index(&id) {
                        self.reload_schema(si);
                    }
                }
                self.compares[k].waiting = Some(gens);
            }
            CmpAct::Copy => {
                if let Some(c) = &self.compares[k].result {
                    self.ctx.copy_text(c.script.clone());
                    self.notify(ToastKind::Success, "Copied the migration script");
                }
            }
            CmpAct::Save => {
                let Some(c) = &self.compares[k].result else {
                    return;
                };
                let text = c.script.clone();
                let name = format!("migrate-{}", c.target().schema);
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
            CmpAct::OpenConsole => {
                let v = &self.compares[k];
                let target = if v.opts.left_to_right {
                    &v.right
                } else {
                    &v.left
                };
                let (Side::Source { id, .. }, Some(c)) = (target, &v.result) else {
                    return;
                };
                let (id, text) = (id.clone(), c.script.clone());
                let name = self.unique_console_name();
                self.push_console(name.clone(), text, id);
                self.notify(
                    ToastKind::Info,
                    format!("{name}: review, then run it (it asks before writing)"),
                );
            }
        }
    }

    /// The `Compare` dock tab.
    pub(super) fn compare_tab(&mut self, ui: &mut egui::Ui, uid: u64) {
        let Some(k) = self.find_compare(uid) else {
            return;
        };
        // Re-compare: wait for both schema reloads.
        if let Some(gens) = self.compares[k].waiting {
            let now = [
                self.side_gen(&self.compares[k].left),
                self.side_gen(&self.compares[k].right),
            ];
            let fresh =
                |s: &Side, old: u64, new: u64| matches!(s, Side::Design { .. }) || new > old;
            if fresh(&self.compares[k].left, gens[0], now[0])
                && fresh(&self.compares[k].right, gens[1], now[1])
            {
                self.compares[k].waiting = None;
                self.compute_compare(k);
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
        let p = pal(ui);
        let mut acts: Vec<CmpAct> = Vec::new();
        let left_label = self.side_short(&self.compares[k].left);
        let right_label = self.side_short(&self.compares[k].right);
        let target_is_source = {
            let v = &self.compares[k];
            let t = if v.opts.left_to_right {
                &v.right
            } else {
                &v.left
            };
            matches!(t, Side::Source { .. })
        };
        let v = &mut self.compares[k];

        // ---- toolbar
        Frame::new()
            .fill(p.surface)
            .inner_margin(Margin::symmetric(S3 as i8, S1 as i8 + 2))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = S2;
                    w::badge(ui, "A", p.accent_text, p.bg);
                    ui.label(RichText::new(&left_label).color(p.text));
                    let dir = if v.opts.left_to_right {
                        "A → B"
                    } else {
                        "B → A"
                    };
                    if ui
                        .button(format!("{}  {dir}", icon::ARROWS_LEFT_RIGHT))
                        .on_hover_text("flip the direction (which side the script changes)")
                        .clicked()
                    {
                        v.opts.left_to_right = !v.opts.left_to_right;
                        acts.push(CmpAct::Recompute);
                    }
                    w::badge(ui, "B", p.accent_text, p.bg);
                    ui.label(RichText::new(&right_label).color(p.text));
                    w::vsep(ui);
                    let mut changed = false;
                    changed |= ui
                        .checkbox(&mut v.opts.include_drops, "include drops")
                        .changed();
                    ui.label(RichText::new("ignore").color(p.text_faint).size(FS_SMALL));
                    changed |= ui
                        .checkbox(&mut v.opts.ignore_comments, "comments")
                        .changed();
                    changed |= ui
                        .checkbox(&mut v.opts.ignore_index_names, "index names")
                        .changed();
                    changed |= ui
                        .checkbox(&mut v.opts.ignore_column_order, "column order")
                        .changed();
                    if changed {
                        acts.push(CmpAct::Recompute);
                    }
                    w::vsep(ui);
                    let busy = v.waiting.is_some();
                    if w::icon_label_button(
                        ui,
                        !busy,
                        icon::ARROWS_CLOCKWISE,
                        if busy { "Loading…" } else { "Re-compare" },
                        "reload both schemas and compare again",
                    )
                    .clicked()
                        && !busy
                    {
                        acts.push(CmpAct::Recompare);
                    }
                });
            });

        if let Some(e) = &v.error {
            w::callout(ui, p.danger, p.danger_bg, |ui| {
                ui.label(RichText::new(e).color(p.text));
            });
        }
        let Some(c) = v.result.as_ref() else {
            ui.spinner();
            for a in acts {
                self.compare_act(k, a);
            }
            return;
        };

        // ---- left: tree + detail
        let mut selected = v.selected;
        let open_tables = std::mem::take(&mut v.open_tables);
        let gc = &mut v.egui;
        let tree = ui.scope_id().with(("cmp_tree", uid));
        gc.panel(ui, tree);
        egui::Panel::left(tree)
            .resizable(true)
            .default_size(ui.available_width() * 0.46)
            .min_size(260.0)
            .frame(
                Frame::new()
                    .fill(p.surface)
                    .inner_margin(Margin::symmetric(S3 as i8, S2 as i8)),
            )
            .show(ui, |ui| {
                let detail = ui.scope_id().with(("cmp_detail", uid));
                gc.panel(ui, detail);
                egui::Panel::bottom(detail)
                    .resizable(true)
                    .default_size(210.0)
                    .min_size(90.0)
                    .frame(Frame::new().fill(p.surface).inner_margin(Margin {
                        left: 0,
                        right: 0,
                        top: S2 as i8,
                        bottom: 0,
                    }))
                    .show(ui, |ui| detail_pane(ui, c, selected));
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Differences")
                            .family(semibold())
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(format!("{} in {} tables", c.count(), c.tables.len()))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                });
                ui.horizontal(|ui| {
                    let (src_mark, tgt_mark) = if c.options.left_to_right {
                        ("only in A (added on B)", "only in B (removed)")
                    } else {
                        ("only in A (removed)", "only in B (added on A)")
                    };
                    let (lc, rc) = side_colors(p, c.options.left_to_right);
                    legend(ui, lc, src_mark);
                    legend(ui, rc, tgt_mark);
                    legend(ui, p.yolk, "changed");
                });
                ui.add_space(S1);
                let shown = egui::ScrollArea::vertical()
                    .id_salt(("cmp_tree_scroll", uid))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if c.tables.is_empty() {
                            ui.label(
                                RichText::new("No differences: the schemas match.")
                                    .color(p.text_faint),
                            );
                        }
                        for (ti, t) in c.tables.iter().enumerate() {
                            tree_row(ui, c, ti, t, &mut selected, &open_tables, uid);
                        }
                    });
                gc.scroll(shown.id);
            });
        v.selected = selected;

        // ---- right: the script
        Frame::new()
            .inner_margin(Margin::symmetric(S3 as i8, S2 as i8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Migration script")
                            .family(semibold())
                            .color(p.text),
                    );
                    w::badge(ui, c.target().engine.label(), p.accent_text, p.bg);
                    ui.label(
                        RichText::new(format!(
                            "runs on {} · {} statement{}",
                            c.target().label(),
                            c.runnable(),
                            if c.runnable() == 1 { "" } else { "s" }
                        ))
                        .size(FS_SMALL)
                        .color(p.text_faint),
                    );
                });
                ui.horizontal(|ui| {
                    let any = c.runnable() > 0;
                    if w::primary_button(
                        ui,
                        any && target_is_source,
                        icon::FILE_SQL,
                        "Open in console",
                    )
                    .on_hover_text(
                        "a new console on the target, script pasted; running it asks first",
                    )
                    .clicked()
                        && any
                        && target_is_source
                    {
                        acts.push(CmpAct::OpenConsole);
                    }
                    if w::icon_label_button(ui, true, icon::COPY, "Copy", "copy the script")
                        .clicked()
                    {
                        acts.push(CmpAct::Copy);
                    }
                    if w::icon_label_button(
                        ui,
                        true,
                        icon::FLOPPY_DISK,
                        "Save as .sql",
                        "save the script",
                    )
                    .clicked()
                    {
                        acts.push(CmpAct::Save);
                    }
                });
                if c.drops_left_out > 0 {
                    ui.label(
                        RichText::new(format!(
                            "{} {} drop{} left out: tick \"include drops\" to add them",
                            icon::WARNING,
                            c.drops_left_out,
                            if c.drops_left_out == 1 { "" } else { "s" }
                        ))
                        .size(FS_SMALL)
                        .color(p.yolk_text),
                    );
                }
                ui.add_space(S1);
                let font = TextStyle::Monospace.resolve(ui.style());
                // No wrapping: the script scrolls sideways.
                let flavor = c.target().engine.into();
                let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _wrap: f32| {
                    let mut job = highlight(flavor, text.as_str(), font.clone(), pal(ui));
                    job.wrap.max_width = f32::INFINITY;
                    ui.fonts_mut(|f| f.layout_job(job))
                };
                Frame::new()
                    .fill(p.bg)
                    .stroke(egui::Stroke::new(1.0, p.border))
                    .corner_radius(4.0)
                    .show(ui, |ui| {
                        let script = egui::ScrollArea::both()
                            .id_salt(("cmp_script", uid))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let mut shown = c.script.clone();
                                Frame::new()
                                    .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::TextEdit::multiline(&mut shown)
                                                .code_editor()
                                                .frame(Frame::NONE)
                                                .desired_width(f32::INFINITY)
                                                .interactive(false)
                                                .layouter(&mut layouter),
                                        );
                                    });
                            });
                        gc.scroll(script.id);
                    });
            });

        for a in acts {
            self.compare_act(k, a);
        }
    }

    // ------------------------------------------------------------- demo

    #[cfg(feature = "demo")]
    /// Demo `compare`: a scratch copy of `shop` as `w3_compare` on the demo
    /// PostgreSQL with a few changes, compared with `shop`, then dropped
    /// again (before the shot; the comparison stays on screen).
    pub(super) fn compare_demo(&mut self, ctx: &egui::Context) {
        let repaint = || ctx.request_repaint_after(std::time::Duration::from_millis(100));
        match self.demo_state {
            DemoStep::Start => {
                let Some(si) = self.sources.iter().position(|s| {
                    s.ds.kind == wsp::Kind::Postgres && s.tables.iter().any(|t| t.schema == "shop")
                }) else {
                    return repaint();
                };
                self.show_log = false;
                self.tool_collapse = Some(Some(true));
                let engine = self.sources[si].ds.kind;
                let shop = cmp::side_design(engine, "shop", &self.sources[si].tables);
                let empty = Design::new("w3_compare", engine, "w3_compare");
                let side = |s: &str| SideInfo {
                    source: "demo".into(),
                    schema: s.into(),
                    engine,
                };
                let copy = cmp::compare(
                    &side("shop"),
                    &shop,
                    &side("w3_compare"),
                    &empty,
                    &Options::default(),
                    "",
                );
                let mut stmts = vec![
                    "drop schema if exists w3_compare cascade".to_owned(),
                    "create schema w3_compare".to_owned(),
                ];
                stmts.extend(
                    copy.stmts
                        .iter()
                        .filter(|s| s.runnable)
                        .map(|s| s.sql.clone()),
                );
                // The "prod" copy drifted: 5 differences.
                stmts.extend(
                    [
                        "alter table w3_compare.customers drop column created_at",
                        "alter table w3_compare.orders alter column status type varchar(20)",
                        "drop index w3_compare.orders_customer_idx",
                        "alter table w3_compare.payments drop constraint payments_order_id_fkey, \
                         add constraint payments_order_id_fkey foreign key (order_id) \
                         references w3_compare.orders (id) on delete restrict",
                        "drop table w3_compare.reviews",
                        "create table w3_compare.legacy_notes (id serial primary key, body text)",
                    ]
                    .map(str::to_owned),
                );
                let info = self.conn_info(si);
                let h = DbHandle::spawn(|| {});
                h.send(Request::Connect(info));
                h.send(Request::ApplyDdl {
                    id: 1,
                    statements: stmts,
                    transactional: true,
                });
                self.demo_db = Some((si, h));
                self.demo_state = DemoStep::Step(4);
                repaint();
            }
            DemoStep::Step(4) => {
                let Some((si, h)) = &self.demo_db else { return };
                let si = *si;
                match h.try_recv() {
                    Some(Response::DdlApplied { failed: None, .. }) => {
                        self.reload_schema(si);
                        self.demo_state = DemoStep::Step(5);
                    }
                    Some(Response::DdlApplied {
                        failed: Some(e), ..
                    }) => {
                        tracing::error!("compare demo: {e:?}");
                    }
                    Some(Response::ConnectError(e)) => tracing::error!("compare demo: {e}"),
                    _ => {}
                }
                repaint();
            }
            DemoStep::Step(5) => {
                let Some((si, _)) = &self.demo_db else { return };
                let si = *si;
                if !self.sources[si]
                    .tables
                    .iter()
                    .any(|t| t.schema == "w3_compare")
                {
                    return repaint();
                }
                let id = self.sources[si].ds.id.clone();
                let uid = self.open_compare_tab(
                    Side::Source {
                        id: id.clone(),
                        schema: "shop".into(),
                    },
                    Side::Source {
                        id,
                        schema: "w3_compare".into(),
                    },
                    Options::default(),
                );
                if let Some(k) = self.find_compare(uid) {
                    let v = &mut self.compares[k];
                    v.open_tables = vec!["orders".into(), "payments".into()];
                    v.selected = v
                        .result
                        .as_ref()
                        .and_then(|c| c.tables.iter().position(|t| t.name == "orders"))
                        .map(|t| (t, Some(0)));
                }
                // The scratch schema goes again; the comparison stays.
                if let Some((_, h)) = &self.demo_db {
                    h.send(Request::ApplyDdl {
                        id: 2,
                        statements: vec!["drop schema if exists w3_compare cascade".into()],
                        transactional: true,
                    });
                }
                self.demo_state = DemoStep::Step(6);
                repaint();
            }
            DemoStep::Step(6) => {
                let done = self
                    .demo_db
                    .as_ref()
                    .and_then(|(_, h)| h.try_recv())
                    .is_some_and(|r| matches!(r, Response::DdlApplied { id: 2, .. }));
                if done {
                    self.demo_db = None;
                    self.demo_state = DemoStep::Step(7);
                }
                repaint();
            }
            DemoStep::Step(7..=12) => {
                // A few frames for the panels to settle.
                self.demo_state = self.demo_state.next();
                if self.demo_state == DemoStep::Step(13) {
                    self.demo_state = DemoStep::Ready;
                }
                repaint();
            }
            _ => {}
        }
    }
}

/// Colours of "only in A" / "only in B": the source side's tables are
/// added (green) on the target, the target's own ones removed (red).
fn side_colors(p: &Palette, left_to_right: bool) -> (Color32, Color32) {
    if left_to_right {
        (p.success, p.danger)
    } else {
        (p.danger, p.success)
    }
}

fn presence_color(p: &Palette, c: &Comparison, pr: Presence) -> Color32 {
    let (l, r) = side_colors(p, c.options.left_to_right);
    match pr {
        Presence::OnlyLeft => l,
        Presence::OnlyRight => r,
        Presence::Changed => p.yolk,
    }
}

fn legend(ui: &mut egui::Ui, color: Color32, text: &str) {
    let p = pal(ui);
    ui.label(RichText::new("●").color(color).size(FS_SMALL));
    ui.label(RichText::new(text).size(FS_SMALL).color(p.text_faint));
    ui.add_space(S1);
}

fn presence_word(pr: Presence) -> &'static str {
    match pr {
        Presence::OnlyLeft => "only in A",
        Presence::OnlyRight => "only in B",
        Presence::Changed => "changed",
    }
}

fn tree_row(
    ui: &mut egui::Ui,
    c: &Comparison,
    ti: usize,
    t: &cmp::TableDiff,
    selected: &mut Option<(usize, Option<usize>)>,
    open_tables: &[String],
    uid: u64,
) {
    let p = pal(ui);
    let color = presence_color(p, c, t.presence);
    let mut title = |ui: &mut egui::Ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("●").color(color));
            let sel = *selected == Some((ti, None));
            let r =
                ui.selectable_label(sel, RichText::new(&t.name).family(semibold()).color(p.text));
            if r.clicked() {
                *selected = Some((ti, None));
            }
            let note = match t.presence {
                Presence::Changed => format!(
                    "{} difference{}",
                    t.items.len(),
                    if t.items.len() == 1 { "" } else { "s" }
                ),
                pr => presence_word(pr).to_owned(),
            };
            ui.label(RichText::new(note).size(FS_SMALL).color(p.text_faint));
        });
    };
    if t.items.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(18.0);
            title(ui);
        });
        return;
    }
    let id = ui.make_persistent_id(("cmp_row", uid, &t.name));
    let mut state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
    if open_tables.contains(&t.name) {
        state.set_open(true);
    }
    state.show_header(ui, |ui| title(ui)).body(|ui| {
        for (ii, it) in t.items.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("●")
                        .color(presence_color(p, c, it.presence))
                        .size(FS_SMALL),
                );
                let sel = *selected == Some((ti, Some(ii)));
                let kind = match it.kind {
                    ItemKind::Column => String::new(),
                    k => format!("{} ", k.label()),
                };
                let r = ui.selectable_label(
                    sel,
                    RichText::new(format!("{kind}{}", it.name))
                        .monospace()
                        .color(p.text),
                );
                if r.clicked() {
                    *selected = Some((ti, Some(ii)));
                }
                let what = if it.what.is_empty() {
                    presence_word(it.presence).to_owned()
                } else {
                    it.what.join(" · ")
                };
                ui.label(RichText::new(what).size(FS_SMALL).color(p.text_dim));
            });
        }
    });
}

/// Both definitions of the selected table / item, side by side.
fn detail_pane(ui: &mut egui::Ui, c: &Comparison, selected: Option<(usize, Option<usize>)>) {
    let p = pal(ui);
    ui.separator();
    let Some((ti, item)) = selected else {
        ui.label(
            RichText::new("Click a table or a difference to see both definitions.")
                .size(FS_SMALL)
                .color(p.text_faint),
        );
        return;
    };
    let Some(t) = c.tables.get(ti) else {
        return;
    };
    let (title, left, right, what) = match item.and_then(|i| t.items.get(i)) {
        Some(it) => (
            format!("{} · {} {}", t.name, it.kind.label(), it.name),
            it.left.clone(),
            it.right.clone(),
            it.what.join(" · "),
        ),
        None => (
            format!("table {}", t.name),
            t.left.clone(),
            t.right.clone(),
            presence_word(t.presence).to_owned(),
        ),
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).family(semibold()).color(p.text));
        ui.label(RichText::new(what).size(FS_SMALL).color(p.text_dim));
    });
    egui::ScrollArea::vertical()
        .id_salt("cmp_detail_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.columns(2, |cols| {
                for (ui, (label, side, text)) in cols
                    .iter_mut()
                    .zip([("A", &c.left, &left), ("B", &c.right, &right)])
                {
                    ui.label(
                        RichText::new(format!("{label} · {}", side.label()))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                    Frame::new()
                        .fill(p.bg)
                        .corner_radius(4.0)
                        .inner_margin(Margin::same(S1 as i8 + 2))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            let body = text.clone().unwrap_or_else(|| "(not here)".into());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(body)
                                        .monospace()
                                        .size(12.0)
                                        .color(if text.is_some() { p.text } else { p.text_faint }),
                                )
                                .wrap(),
                            );
                        });
                }
            });
        });
}
