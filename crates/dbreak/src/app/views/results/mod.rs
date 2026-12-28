//! Result tabs: the entry `result_view` and its glue (results in the
//! editor, key marks). The toolbar is `bar`, the body per view mode
//! `body`, the pager `paging`, grid actions / export / row count `actions`.

mod actions;
mod bar;
mod body;
mod paging;

use super::*;

impl DBreakApp {
    pub(super) fn inline_results(&mut self, ui: &mut egui::Ui) {
        let ci = self.active;
        let p = pal(ui);
        let mut order: Vec<(usize, usize)> = self.consoles[ci]
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.range.is_some() && !t.inline_hidden && t.ddl.is_none())
            .map(|(i, t)| (t.range.as_ref().map(|r| r.start).unwrap_or(0), i))
            .collect();
        order.sort_unstable();
        if order.is_empty() {
            return;
        }
        let row_h = ui.text_style_height(&TextStyle::Monospace) + 8.0;
        let mut hide: Option<usize> = None;
        let mut focus: Option<usize> = None;
        ui.add_space(S2);
        egui::ScrollArea::vertical()
            .id_salt("inline_results")
            .max_height(ui.available_height())
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (_, i) in order {
                    let t = &mut self.consoles[ci].tabs[i];
                    let first = t
                        .sql
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(70)
                        .collect::<String>();
                    let (status, color) = if t.running {
                        ("running…".to_owned(), p.text_dim)
                    } else if let Some(e) = &t.error {
                        (
                            format!("error: {}", e.lines().next().unwrap_or("")),
                            p.danger,
                        )
                    } else if let Some(n) = t.affected {
                        (
                            format!("{n} rows affected · {} ms", t.elapsed_ms),
                            p.text_dim,
                        )
                    } else if let Some(pg) = &t.page {
                        (
                            format!("{} rows · {} ms", pg.rows.len(), t.elapsed_ms),
                            p.text_dim,
                        )
                    } else {
                        (String::new(), p.text_dim)
                    };
                    ui.horizontal(|ui| {
                        if w::icon_button(ui, icon::EYE_SLASH, "hide this result").clicked() {
                            hide = Some(i);
                        }
                        // X11: the statement is elided so the status
                        // always fits the leaf.
                        let status = RichText::new(status).size(FS_SMALL).color(color);
                        let status_w = egui::WidgetText::from(status.clone())
                            .into_galley(
                                ui,
                                Some(egui::TextWrapMode::Extend),
                                f32::INFINITY,
                                TextStyle::Body,
                            )
                            .size()
                            .x;
                        let room =
                            ui.available_width() - status_w - 2.0 * ui.spacing().item_spacing.x;
                        let clicked = ui
                            .scope(|ui| {
                                ui.set_max_width(room.max(40.0));
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(first).monospace().color(p.text),
                                    )
                                    .sense(Sense::click())
                                    .truncate(),
                                )
                                .on_hover_text("show in its result tab")
                                .clicked()
                            })
                            .inner;
                        if clicked {
                            focus = Some(i);
                        }
                        ui.label(status);
                    });
                    if t.plan.is_some() {
                        plan_view(ui, t, true);
                    } else if t.page.is_some() {
                        let hidden = t.hidden_col();
                        let n = t.page.as_ref().map(|pg| pg.rows.len()).unwrap_or(0);
                        let h = row_h * (n.min(8) as f32 + 2.2);
                        let w = ui.available_width();
                        let view_rows = grid::display_rows(t, true);
                        let mut prefs = shell::ColPrefs::default();
                        ui.allocate_ui_with_layout(
                            egui::vec2(w, h),
                            egui::Layout::top_down(egui::Align::LEFT),
                            |ui| {
                                ui.set_min_height(h);
                                let opts = grid::GridOpts {
                                    editable: false,
                                    hidden,
                                    keys: &[],
                                    prefs: &mut prefs,
                                    freeze: false,
                                    formula_guard: true,
                                    dialect: db::dialect(db::Engine::Postgres),
                                    compact: true,
                                    has_keys: false,
                                    sort: t.sort.clone(),
                                    table_name: String::new(),
                                    transposed: false,
                                    fk_cols: &[],
                                    has_incoming: false,
                                    enums: &[],
                                    filter_row: false,
                                };
                                let _ = grid(ui, t, opts, &view_rows);
                            },
                        );
                    }
                    ui.add_space(S1);
                    ui.separator();
                }
            });
        if let Some(i) = hide {
            self.consoles[ci].tabs[i].inline_hidden = true;
        }
        if let Some(i) = focus {
            self.consoles[ci].active_tab = i;
        }
    }

    /// PK / FK marks for the columns of a result that maps onto one table.
    pub(super) fn key_marks(&self, tab: usize) -> Vec<KeyMark> {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return Vec::new();
        };
        let (Some((schema, name, _)), Some(page)) = (t.table(), &t.page) else {
            return Vec::new();
        };
        let Some(info) = self
            .tables()
            .iter()
            .find(|i| i.schema == schema && i.name == name)
        else {
            return Vec::new();
        };
        let fks = grid::fk_columns(info);
        page.columns
            .iter()
            .map(|c| {
                let pk = info.columns.iter().any(|ic| ic.name == c.name && ic.is_pk);
                let fk = fks.contains(&c.name);
                match (pk, fk) {
                    (true, true) => KeyMark::PkFk,
                    (true, false) => KeyMark::Pk,
                    (false, true) => KeyMark::Fk,
                    _ => KeyMark::None,
                }
            })
            .collect()
    }

    /// One result tab: toolbar groups, error / affected / preview / stats
    /// strips, then the grid (or the DDL text, or the plan tree).
    pub(super) fn result_view(&mut self, ui: &mut egui::Ui, active: usize) {
        let p = pal(ui);
        if active >= self.consoles[self.active].tabs.len() {
            return;
        }
        self.resolve_pk(active);
        let keys = self.key_marks(active);
        let (fk_cols, has_incoming) = self.fk_marks(active);
        let enum_labels = self.enum_labels(active);
        let dialect = self.dialect();

        if let Some(text) = self.consoles[self.active].tabs[active].ddl.clone() {
            self.ddl_view(ui, active, text);
            return;
        }
        // X6: Data | Structure over a real table (X6b: the toggle lives in
        // the toolbar row of either side, no row of its own).
        if self.structure_switch(ui, active) {
            return;
        }
        let tview = self
            .structure_target(active)
            .map(|_| self.consoles[self.active].tabs[active].view);
        if self.consoles[self.active].tabs[active].plan.is_some() {
            self.plan_tab(ui, active);
            return;
        }
        let uid = self.consoles[self.active].tabs[active].uid;
        if ui.ui_contains_pointer() && ui.input(|i| i.pointer.any_pressed()) {
            self.focus_result = Some(uid);
        }
        let has_keys = self.focus_result == Some(uid) && ui.memory(|m| m.focused().is_none());
        let prefs_key = self.consoles[self.active].tabs[active].prefs_key();
        let prefs = self
            .grid_prefs
            .tables
            .remove(&prefs_key)
            .unwrap_or_default();
        let csrc = self.console_source(self.active);
        let flavor = self.flavor(self.active);
        // X6: the catalog row estimate of an explorer table (pager).
        let estimate = self.consoles[self.active].tabs[active]
            .table()
            .filter(|(_, _, from_console)| !from_console)
            .and_then(|(s, n, _)| {
                self.tables()
                    .iter()
                    .find(|x| x.schema == s && x.name == n)
                    .and_then(|x| x.row_estimate)
            });
        let mut st = body::State {
            o: ResultOut::default(),
            prefs,
            compact: self.grid_prefs.compact,
            show_record: self.show_record,
            stats_act: navigate::StatsAct::default(),
            tview,
        };
        {
            // The completion catalog of the console's source (filter bar).
            let cache = &self.values.cache;
            let source = csrc
                .map(|i| self.sources[i].ds.id.clone())
                .unwrap_or_default();
            let cat_values = |s: &str, tb: &str, c: &str| {
                cache
                    .get(&(source.clone(), s.to_owned(), tb.to_owned(), c.to_owned()))
                    .cloned()
                    .unwrap_or_default()
            };
            let src = csrc.map(|i| &self.sources[i]);
            let cat = src.map(|src| crate::suggest::Catalog {
                tables: &src.tables,
                enums: &src.enums,
                keywords: dialect.keywords(),
                flavor,
                values: &cat_values,
                recent: &self.values.recent,
            });
            let cx = body::Cx {
                p,
                keys: &keys,
                fk_cols: &fk_cols,
                has_incoming,
                enums: &enum_labels,
                dialect,
                has_keys,
                freeze: self.grid_prefs.freeze_first,
                formula_guard: self.grid_prefs.formula_guard,
                page_size: self.page_size,
                estimate,
                share_rows: self.ai.share_sample_rows,
                catalog: cat.as_ref(),
                value_gen: self.values.generation,
                distinct_cache: &self.values.distinct,
            };
            let t = &mut self.consoles[self.active].tabs[active];
            egui::Frame::new()
                .inner_margin(Margin {
                    left: S2 as i8,
                    right: S2 as i8,
                    top: S2 as i8,
                    // X6b: the pager ends S1 above the split handle.
                    bottom: S1 as i8,
                })
                .show(ui, |ui| body::show(ui, t, &cx, &mut st));
        }
        if let Some(v) = st.tview {
            self.consoles[self.active].tabs[active].view = v;
        }
        self.grid_prefs.tables.insert(prefs_key, st.prefs);
        self.grid_prefs.compact = st.compact;
        self.show_record = st.show_record;
        self.apply_result(active, st.o, st.stats_act);
    }
}
