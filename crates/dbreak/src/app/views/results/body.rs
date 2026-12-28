//! One result tab's body: the DDL text, or the notices, the toolbar
//! (`bar`), the strips, the filter and find bars, then the grid /
//! transposed grid / record form / chart with the statistics pane; the
//! pager is `paging`, grid actions are `actions`.

use super::*;
use super::{actions, bar, paging};

/// What one frame of a result tab reads besides the tab itself, taken
/// from `DBreakApp` before the tab is borrowed mutably.
pub(super) struct Cx<'a> {
    pub p: &'static Palette,
    pub keys: &'a [KeyMark],
    pub fk_cols: &'a [bool],
    pub has_incoming: bool,
    pub enums: &'a [Option<Vec<String>>],
    pub dialect: &'static dyn db::Dialect,
    /// The result has keyboard focus (no text field has).
    pub has_keys: bool,
    pub freeze: bool,
    /// #21: grid copies guard spreadsheet formulas (`GridPrefs::formula_guard`).
    pub formula_guard: bool,
    pub page_size: usize,
    /// X6: the catalog row estimate of an explorer table (pager).
    pub estimate: Option<i64>,
    pub share_rows: bool,
    /// Completion catalog of the console's source (filter bar).
    pub catalog: Option<&'a crate::suggest::Catalog<'a>>,
    pub value_gen: u64,
    pub distinct_cache: &'a HashMap<String, DistinctEntry>,
}

/// What one frame changes besides the tab; written back to `DBreakApp`
/// afterwards.
pub(super) struct State {
    pub o: ResultOut,
    pub prefs: shell::ColPrefs,
    pub compact: bool,
    pub show_record: bool,
    pub stats_act: navigate::StatsAct,
    /// X6: `Data | Structure` of a real table, `None` for other results.
    pub tview: Option<structure::View>,
}

/// Facts about the tab taken once per frame, after the page check.
#[derive(Clone, Copy)]
pub(super) struct Facts {
    pub editable: bool,
    pub has_pending: bool,
    /// Sorting and filtering run on the server (an explorer table).
    pub server: bool,
    pub elapsed: u128,
    pub cur_offset: usize,
}

impl DBreakApp {
    /// A DDL tab: Copy / Paste into console, then the highlighted text.
    pub(super) fn ddl_view(&mut self, ui: &mut egui::Ui, active: usize, text: String) {
        let p = pal(ui);
        let mut paste = false;
        let mut copied: Option<&str> = None;
        egui::Frame::new()
            .inner_margin(Margin::same(S2 as i8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    w::toolbar_group(ui, |ui| {
                        if w::icon_label_button(ui, true, icon::COPY, "Copy", "copy the DDL")
                            .clicked()
                        {
                            ui.ctx().copy_text(text.clone());
                            copied = Some("DDL copied");
                        }
                        if w::icon_label_button(
                            ui,
                            true,
                            icon::CLIPBOARD_TEXT,
                            "Paste into console",
                            "append to the active console",
                        )
                        .clicked()
                        {
                            paste = true;
                        }
                    });
                    let note = self.consoles[self.active].tabs[active]
                        .ddl_note
                        .clone()
                        .unwrap_or_default();
                    ui.label(RichText::new(note).size(FS_SMALL).color(p.text_faint));
                });
            });
        if paste {
            self.consoles[self.active].editor.push('\n');
            self.consoles[self.active].editor.push_str(&text);
        }
        let font = TextStyle::Monospace.resolve(ui.style());
        let flavor = self.flavor(self.active);
        let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
            let mut job = highlight(flavor, text.as_str(), font.clone(), pal(ui));
            job.wrap.max_width = wrap_width;
            ui.fonts_mut(|f| f.layout_job(job))
        };
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut shown = text.clone();
                // TextEdit ignores its margin without a frame: pad outside it.
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(S3 as i8 + 2, S1 as i8))
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut shown)
                                .code_editor()
                                .frame(egui::Frame::NONE)
                                .desired_width(f32::INFINITY)
                                .interactive(false)
                                .layouter(&mut layouter),
                        );
                    });
            });
        if let Some(m) = copied {
            self.notify(ToastKind::Info, m);
        }
    }
}

/// A result tab that is neither a DDL text nor a plan.
pub(super) fn show(ui: &mut egui::Ui, t: &mut ResultTab, cx: &Cx, st: &mut State) {
    let p = cx.p;
    notices(ui, t, p, &mut st.o);
    if t.page.is_none() {
        if let Some(v) = st.tview.as_mut() {
            structure::toggle_row(ui, v, None);
        }
        if t.running {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("running…").color(p.text_dim));
            });
        }
        return;
    }
    let facts = Facts {
        editable: t.editable(),
        has_pending: !t.pending.is_empty(),
        server: t.server_order().is_some(),
        elapsed: t.elapsed_ms,
        cur_offset: t.page.as_ref().map(|pg| pg.offset).unwrap_or(0),
    };
    let server = facts.server;
    let mut stats_open = t.show_stats;
    let mut mode = view_mode(t);
    bar::toolbar(ui, t, cx, st, &facts, &mut mode, &mut stats_open);
    ui.add_space(S1);
    strips(ui, t, p);
    t.show_stats = stats_open;
    set_view_mode(t, mode);
    let refresh = t.where_gen != cx.value_gen;
    t.where_gen = cx.value_gen;
    let fo = table::filter_bar(ui, t, server, cx.dialect, cx.catalog, refresh);
    if fo.apply {
        st.o.nav = Some(Nav::Offset(0));
    }
    st.o.value_target = fo.value_target;
    ui.add_space(S1);
    // Taken after the toolbar (Revert all) and the filter bar,
    // which change the staged rows and the chips: an order taken
    // before them listed reverted inserts and the grid indexed
    // past the staged rows (owner's crash). Cached, O(1).
    let view_rows = grid::display_rows(t, !server);
    find(ui, t, cx, st, &view_rows);
    data_area(ui, t, cx, st, &facts, &view_rows);
    paging::pager(ui, t, cx, &mut st.o, view_rows.len());
    actions::filter_row(ui, t, cx, &mut st.o, server);
    actions::grid_actions(ui.ctx(), t, st, &view_rows, server);
    actions::row_keys(ui, t, cx, st, &facts, &view_rows);
    paging::hold_while_pending(t, &mut st.o, facts.has_pending);
    if t.viewer.is_some() {
        table::viewer_window(ui.ctx(), t, facts.editable);
    }
}

/// The error callout (with the Assistant's Explain / Fix) and the rows
/// affected callout.
fn notices(ui: &mut egui::Ui, t: &ResultTab, p: &Palette, o: &mut ResultOut) {
    if let Some(err) = &t.error {
        w::callout(ui, p.danger, p.danger_bg, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(icon::WARNING_CIRCLE)
                        .size(16.0)
                        .color(p.danger),
                );
                ui.label(RichText::new(clip_error(err)).monospace().color(p.text));
            });
            ui.horizontal(|ui| {
                if ui
                    .small_button(format!("{}  Explain this error", icon::SPARKLE))
                    .on_hover_text("ask the assistant (sends the error, schema and console)")
                    .clicked()
                {
                    o.ai = Some(Ask::ExplainError);
                }
                if ui
                    .small_button(format!("{}  Fix it", icon::WRENCH))
                    .on_hover_text("the assistant proposes a corrected statement; nothing runs")
                    .clicked()
                {
                    o.ai = Some(Ask::FixError);
                }
            });
        });
        ui.add_space(S1);
    }
    if let Some(n) = t.affected {
        w::callout(ui, p.success, p.row_inserted, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!(
                    "{}  {n} rows affected in {} ms",
                    icon::CHECK_CIRCLE,
                    t.elapsed_ms
                ))
                .color(p.text),
            );
        });
    }
}

/// The view mode the tab is in (chart wins, then record, then transposed).
fn view_mode(t: &ResultTab) -> table::ViewMode {
    if t.chart.is_some() {
        table::ViewMode::Chart
    } else if t.record_view {
        table::ViewMode::Record
    } else if t.transpose {
        table::ViewMode::Transposed
    } else {
        table::ViewMode::Grid
    }
}

/// Switch the tab to `mode` (a chart is guessed from the page on first use).
fn set_view_mode(t: &mut ResultTab, mode: table::ViewMode) {
    match mode {
        table::ViewMode::Chart => {
            if t.chart.is_none()
                && let Some(pg) = t.page.as_ref()
            {
                t.chart = Some(chart::ChartView::guess(pg));
            }
            t.record_view = false;
            t.transpose = false;
        }
        table::ViewMode::Record => {
            t.chart = None;
            t.record_view = true;
            t.transpose = false;
        }
        table::ViewMode::Transposed => {
            t.chart = None;
            t.record_view = false;
            t.transpose = true;
        }
        table::ViewMode::Grid => {
            t.chart = None;
            t.record_view = false;
            t.transpose = false;
        }
    }
}

/// Under the toolbar: the banner, the export strip and the DML preview.
fn strips(ui: &mut egui::Ui, t: &mut ResultTab, p: &Palette) {
    table::banner(ui, t);
    if t.banner.is_some() {
        ui.add_space(S1);
    }
    table::export_strip(ui, t);
    if let Some(pv) = &t.preview {
        w::callout(ui, p.accent_text, p.surface2, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{}  DML preview", icon::EYE))
                        .family(crate::ui::tokens::semibold()),
                );
                ui.label(
                    RichText::new("literals shown; the real statements use bind parameters")
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
            });
            ui.add(egui::Label::new(RichText::new(pv).monospace().color(p.text)).selectable(true));
        });
        ui.add_space(S1);
    }
}

/// Find in page (Cmd+F): the find bar and the jump to the current hit.
fn find(ui: &mut egui::Ui, t: &mut ResultTab, cx: &Cx, st: &mut State, view_rows: &[usize]) {
    let State { o, prefs, .. } = st;
    let has_keys = cx.has_keys;
    if o.find || (has_keys && crate::keymap::take(ui.ctx(), crate::keymap::Cmd::FindInResult)) {
        let f = t.find.get_or_insert_with(Default::default);
        f.focus = true;
    }
    if t.find.is_some() {
        let page = t.page.as_ref().expect("checked");
        let vis = grid::visible_cols(page, t.hidden_col(), prefs);
        let needle = t.find.as_ref().map(|f| f.text.clone()).unwrap_or_default();
        let hits = grid::find_hits(t, page, view_rows, &vis, &needle);
        let matches = &hits.order;
        if table::find_bar(ui, t, matches.len())
            && let Some(f) = &t.find
            && let Some(&(r, c)) = matches.get(f.current.min(matches.len().saturating_sub(1)))
        {
            t.selected = Some((r, c));
            t.sel_end = None;
            t.scroll_to = Some(r);
        }
        ui.add_space(S1);
    }
}

/// The grid (transposed or not), the record form or the chart, with the
/// statistics pane beside it.
fn data_area(
    ui: &mut egui::Ui,
    t: &mut ResultTab,
    cx: &Cx,
    st: &mut State,
    facts: &Facts,
    view_rows: &[usize],
) {
    let p = cx.p;
    let editable = facts.editable;
    let State {
        o,
        prefs,
        compact,
        stats_act,
        ..
    } = st;
    let table_name = t
        .table()
        .map(|(s, n, _)| format!("{s}.{n}"))
        .unwrap_or_else(|| "my_table".to_owned());
    let grid_h = (ui.available_height() - table::PAGER_H).max(60.0);
    let pane = t.show_stats;
    let grid_w = if pane {
        (ui.available_width() - navigate::STATS_W - S2).max(160.0)
    } else {
        ui.available_width()
    };
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = S2;
        ui.allocate_ui_with_layout(
            egui::vec2(grid_w, grid_h),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_min_height(grid_h);
                if t.chart.is_some() {
                    chart::chart_view(ui, t);
                    return;
                }
                if t.record_view {
                    if let Some(row) = table::record_nav(ui, t, view_rows) {
                        t.scroll_area(ui, ("record_view", t.uid), |ui, t| {
                            table::record_form(ui, t, row, editable, "record_view");
                        });
                    } else {
                        ui.label(RichText::new("no rows").color(p.text_faint));
                    }
                    return;
                }
                let sort = match t.server_order() {
                    Some(order) => order
                        .iter()
                        .filter_map(|(name, asc)| {
                            t.page.as_ref().and_then(|pg| {
                                pg.columns
                                    .iter()
                                    .position(|c| &c.name == name)
                                    .map(|col| view::SortKey { col, asc: *asc })
                            })
                        })
                        .collect(),
                    None => t.sort.clone(),
                };
                let opts = grid::GridOpts {
                    editable,
                    hidden: t.hidden_col(),
                    keys: cx.keys,
                    prefs: &mut *prefs,
                    freeze: cx.freeze,
                    formula_guard: cx.formula_guard,
                    dialect: cx.dialect,
                    compact: *compact,
                    has_keys: cx.has_keys,
                    sort,
                    table_name,
                    transposed: t.transpose,
                    fk_cols: cx.fk_cols,
                    has_incoming: cx.has_incoming,
                    enums: cx.enums,
                    filter_row: t.filter_row,
                };
                let action = grid(ui, t, opts, view_rows);
                o.grid = Some(action);
            },
        );
        if pane {
            ui.allocate_ui_with_layout(
                egui::vec2(navigate::STATS_W, grid_h),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_min_height(grid_h);
                    *stats_act = navigate::stats_pane(ui, t);
                },
            );
        }
    });
}
