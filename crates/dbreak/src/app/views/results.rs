//! Result tabs: toolbar, grid host, pager, export and row count.

use super::*;

impl DBreakApp {
    /// Results-in-editor: every console statement's result under the text,
    /// in statement order, 8 rows each (DataGrip's notebook mode draws them as
    /// inlays inside the editor; egui cannot embed widgets in a TextEdit, so
    /// they stack below it).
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
        let mut stats_act = navigate::StatsAct::default();
        let dialect = self.dialect();

        if let Some(text) = self.consoles[self.active].tabs[active].ddl.clone() {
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
            let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
                let mut job = highlight(text.as_str(), font.clone(), pal(ui));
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
            return;
        }
        // X6: Data | Structure over a real table (X6b: the toggle lives in
        // the toolbar row of either side, no row of its own).
        if self.structure_switch(ui, active) {
            return;
        }
        let mut tview = self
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
        let mut prefs = self
            .grid_prefs
            .tables
            .remove(&prefs_key)
            .unwrap_or_default();
        let freeze = self.grid_prefs.freeze_first;
        let mut compact = self.grid_prefs.compact;
        let mut show_record = self.show_record;
        let page_size = self.page_size;
        let mut o = ResultOut::default();
        let csrc = self.csrc(self.active);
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
        {
            let t = &mut self.consoles[self.active].tabs[active];
            let table_name = t
                .table()
                .map(|(s, n, _)| format!("{s}.{n}"))
                .unwrap_or_else(|| "my_table".to_owned());
            let mut body = |ui: &mut egui::Ui| {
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
                                .on_hover_text(
                                    "ask the assistant (sends the error, schema and console)",
                                )
                                .clicked()
                            {
                                o.ai = Some(Ask::ExplainError);
                            }
                            if ui
                                .small_button(format!("{}  Fix it", icon::WRENCH))
                                .on_hover_text(
                                    "the assistant proposes a corrected statement; nothing runs",
                                )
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
                if t.page.is_none() {
                    if let Some(v) = tview.as_mut() {
                        ui.horizontal(|ui| {
                            ui.set_height(structure::TOOLBAR_ROW_H);
                            structure::view_toggle(ui, v, ui.available_width() > 240.0);
                        });
                    }
                    if t.running {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("running…").color(p.text_dim));
                        });
                    }
                    return;
                }
                let editable = t.editable();
                let has_pending = !t.pending.is_empty();
                let server = t.server_order().is_some();
                let elapsed = t.elapsed_ms;
                let cur_offset = t.page.as_ref().map(|pg| pg.offset).unwrap_or(0);
                let mut stats_open = t.show_stats;
                let mut mode = if t.chart.is_some() {
                    table::ViewMode::Chart
                } else if t.record_view {
                    table::ViewMode::Record
                } else if t.transpose {
                    table::ViewMode::Transposed
                } else {
                    table::ViewMode::Grid
                };
                // X9 (2): only the columns (this cloned the whole page, every frame).
                let page_columns = t
                    .page
                    .as_ref()
                    .map(|pg| pg.columns.clone())
                    .unwrap_or_default();
                let filters_active = !t.chips.is_empty()
                    || matches!(&t.source, Source::Table { filter, .. } if !filter.trim().is_empty());
                let share_rows = self.ai.share_sample_rows;
                // X1: one 32 px toolbar row (uxui §2.4, §7.1): data · edit ·
                // Submit only with staged edits · view switch, columns,
                // export and the rest under ⋯. X11: the row fits its leaf
                // at any width: as it narrows it gives up labels, then chip
                // texts, then moves items into ⋯ ([`ResultsBar::at`]), and
                // only then wraps the right group onto a second row.
                let row_key =
                    has_keys && crate::keymap::take(ui.ctx(), crate::keymap::Cmd::ToggleFilterRow);
                if row_key {
                    t.filter_row = !t.filter_row;
                }
                let streamed_more = t.streamed && t.page.as_ref().is_some_and(|pg| !pg.precise);
                let sig = egui::Id::unique((
                    tview.is_some(),
                    editable,
                    has_pending,
                    digits(t.pending.count()),
                    t.limit_added.map(digits),
                    match t.paging {
                        Paging::First => 0,
                        Paging::Keyset => 1,
                        Paging::Offset(n) => 2 + digits(n),
                    },
                    (streamed_more, t.cursor_open),
                    t.page
                        .as_ref()
                        .map_or(0, |pg| digits(pg.offset + pg.rows.len())),
                    digits(usize::try_from(elapsed).unwrap_or(usize::MAX)),
                ))
                .value();
                let row_id = egui::Id::unique("results_toolbar");
                crate::ui::fit::row(
                    ui,
                    row_id,
                    sig,
                    ResultsBar::LEVELS,
                    structure::TOOLBAR_ROW_H,
                    crate::ui::fit::Place::Edge,
                    |ui, side, fit| {
                        use crate::keymap::Cmd;
                        let bar = ResultsBar::at(fit.level);
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let km = crate::keymap::of(ui.ctx());
                        if side == crate::ui::fit::Side::Left {
                            // X6b: Data | Structure at the left of this row.
                            if let Some(v) = tview.as_mut() {
                                structure::view_toggle(ui, v, bar.toggle_labels);
                                w::vsep(ui);
                            }
                            if bar.secondary_in_row {
                                if w::icon_button(
                                    ui,
                                    icon::ARROWS_CLOCKWISE,
                                    &km.hint("Reload page", Cmd::ReloadPage),
                                )
                                .clicked()
                                {
                                    o.nav = Some(Nav::Offset(cur_offset));
                                }
                                if w::icon_button(
                                    ui,
                                    icon::MAGNIFYING_GLASS,
                                    &km.hint("Find in page", Cmd::FindInResult),
                                )
                                .clicked()
                                {
                                    o.find = true;
                                }
                            }
                            let mut bar_on = t.filter_open || filters_active;
                            if w::icon_toggle(
                                ui,
                                &mut bar_on,
                                icon::FUNNEL,
                                if server {
                                    "Filter bar: SQL WHERE and filter chips (run on the server)"
                                } else {
                                    "Filter bar: filter chips on this page"
                                },
                            )
                            .clicked()
                            {
                                t.filter_open = bar_on;
                            }
                            // X1: the filter row under the column names (⌥⌘F).
                            if bar.secondary_in_row {
                                let mut row = t.filter_row;
                                if w::icon_toggle(
                                    ui,
                                    &mut row,
                                    icon::FUNNEL_SIMPLE,
                                    &km.hint(
                                        "Filter row: abc · =5 · >10 · 1..9 · a,b,c · null · ~re",
                                        Cmd::ToggleFilterRow,
                                    ),
                                )
                                .clicked()
                                {
                                    t.filter_row = !t.filter_row;
                                }
                            }
                            if editable {
                                w::vsep(ui);
                                if w::icon_button(
                                    ui,
                                    icon::PLUS,
                                    &km.hint(
                                        "Add a row (at the top, or below the selected row)",
                                        Cmd::NewRow,
                                    ),
                                )
                                .clicked()
                                {
                                    o.add_row = true;
                                }
                                if w::icon_button_enabled(
                                    ui,
                                    t.selected.is_some(),
                                    icon::MINUS,
                                    &km.hint("Delete the selected rows", Cmd::DeleteRows),
                                )
                                .clicked()
                                {
                                    o.delete_rows = true;
                                }
                                if bar.secondary_in_row
                                    && w::icon_button_enabled(
                                        ui,
                                        has_pending,
                                        icon::ARROW_COUNTER_CLOCKWISE,
                                        "Revert all staged changes",
                                    )
                                    .clicked()
                                {
                                    revert_all(t);
                                }
                                if has_pending {
                                    w::vsep(ui);
                                    if bar.secondary_in_row
                                        && w::icon_button(
                                            ui,
                                            icon::EYE,
                                            "Preview the DML that Submit will send",
                                        )
                                        .clicked()
                                    {
                                        o.want_preview = true;
                                    }
                                    let n = t.pending.count();
                                    if w::primary_button(
                                        ui,
                                        true,
                                        icon::CHECK,
                                        &format!("Submit {n}"),
                                    )
                                    .on_hover_text(km.hint(
                                        "Send the staged changes in one transaction",
                                        Cmd::SubmitGrid,
                                    ))
                                    .clicked()
                                    {
                                        o.submit = true;
                                    }
                                }
                            }
                            return;
                        }
                        if side != crate::ui::fit::Side::Right {
                            return;
                        }
                        // Right group: status chips, view switch, columns, export, ⋯.
                        // X8: say when DBreak added the LIMIT itself; the
                        // click shows the statement that was actually sent.
                        if let Some(n) = t.limit_added {
                            let sent = t.sql.clone();
                            let paging = t.paging;
                            let text = match bar.chips {
                                ChipForm::Full => {
                                    format!("{} LIMIT {n} added by DBreak", icon::INFO)
                                }
                                ChipForm::Short => format!("{} LIMIT {n}", icon::INFO),
                                ChipForm::Icon => icon::INFO.to_owned(),
                            };
                            ui.menu_button(
                            RichText::new(text).size(FS_SMALL).color(p.yolk_text),
                            |ui| {
                                ui.set_max_width(520.0);
                                ui.label(
                                    RichText::new(format!("LIMIT {n} added by DBreak"))
                                        .color(p.yolk_text),
                                );
                                if let Some(how) = paging_note(paging) {
                                    ui.label(RichText::new(how).size(FS_SMALL).color(p.text_dim));
                                }
                                ui.label(
                                    RichText::new("Statement sent (one extra row tells whether there is a next page)")
                                        .size(FS_SMALL)
                                        .color(p.text_faint),
                                );
                                ui.add(
                                    egui::Label::new(RichText::new(&sent).monospace().color(p.text))
                                        .wrap(),
                                );
                                if ui.button(format!("{}  Copy", icon::COPY)).clicked() {
                                    ui.ctx().copy_text(sent.clone());
                                    ui.close();
                                }
                            },
                        )
                        .response
                        .on_hover_text(format!(
                            "LIMIT {n} added by DBreak: explorer tables are paged {n} rows at a time (Settings → Editor → Page size); click for the statement sent"
                        ));
                            ui.add_space(S2);
                            // X9 (2): how this page was found on the server.
                            if bar.chips == ChipForm::Full {
                                match t.paging {
                                    Paging::First => {}
                                    Paging::Keyset => {
                                        ui.label(
                                            RichText::new("keyset")
                                                .size(FS_SMALL)
                                                .color(p.text_faint),
                                        )
                                        .on_hover_text(
                                            paging_note(Paging::Keyset).unwrap_or_default(),
                                        );
                                        ui.add_space(S2);
                                    }
                                    Paging::Offset(o) => {
                                        ui.label(
                                            RichText::new(format!("OFFSET {}", with_commas(o)))
                                                .size(FS_SMALL)
                                                .color(p.text_faint),
                                        )
                                        .on_hover_text(
                                            paging_note(Paging::Offset(o)).unwrap_or_default(),
                                        );
                                        ui.add_space(S2);
                                    }
                                }
                            }
                        }
                        // X9: a console result cut by DBreak (the SQL went
                        // out as typed): say so, and whether the rest is
                        // still open on the session.
                        if streamed_more && let Some(pg) = t.page.as_ref() {
                            let n = with_commas(pg.offset + pg.rows.len());
                            let (more, tip) = if t.cursor_open {
                                (
                                    "more available",
                                    "DBreak stopped reading after these rows; your SQL was sent as written \
                                 (no LIMIT added). Fetch more continues the same result on the server. \
                                 Running anything else in this console closes it (see docs/SAFETY.md).",
                                )
                            } else {
                                (
                                    "more exist",
                                    "DBreak stopped reading after these rows; your SQL was sent as written \
                                 (no LIMIT added). The open result was closed, so Fetch more runs the \
                                 statement again and skips the rows already shown.",
                                )
                            };
                            let text = match bar.chips {
                                ChipForm::Full => {
                                    format!("{} showing first {n} rows · {more}", icon::INFO)
                                }
                                ChipForm::Short => format!("{} first {n} · {more}", icon::INFO),
                                ChipForm::Icon => icon::INFO.to_owned(),
                            };
                            ui.label(RichText::new(text).size(FS_SMALL).color(p.yolk_text))
                                .on_hover_text(format!(
                                    "showing the first {n} rows · {more}\n\n{tip}"
                                ));
                            if t.cursor_open
                            && w::icon_button(
                                ui,
                                icon::X,
                                "close the open result on the server (frees its snapshot and locks)",
                            )
                            .clicked()
                        {
                            o.close_cursor = true;
                        }
                            ui.add_space(S2);
                        }
                        let status = result_status(t, editable, has_pending);
                        if bar.status_in_row {
                            ui.label(
                                RichText::new(format!("{} {elapsed} ms", icon::TIMER))
                                    .size(FS_SMALL)
                                    .color(p.text_faint),
                            );
                            ui.add_space(S2);
                            match &status {
                                Status::ReadOnly(why) => {
                                    let text = if bar.chips == ChipForm::Full {
                                        format!("{} read-only", icon::LOCK_SIMPLE)
                                    } else {
                                        icon::LOCK_SIMPLE.to_owned()
                                    };
                                    ui.label(
                                        RichText::new(text).size(FS_SMALL).color(p.text_faint),
                                    )
                                    .on_hover_text(format!("read-only: {why}"));
                                }
                                Status::NoChanges if bar.chips == ChipForm::Full => {
                                    ui.label(
                                    RichText::new("no changes")
                                        .size(FS_SMALL)
                                        .color(p.text_faint),
                                )
                                .on_hover_text("double-click a cell to edit; Submit appears with staged changes");
                                }
                                _ => {}
                            }
                            ui.add_space(S2);
                        }
                        let view_opts = |labels: bool| {
                            let lab = |glyph: &'static str, name: &'static str| -> String {
                                if labels {
                                    format!("{glyph} {name}")
                                } else {
                                    glyph.to_owned()
                                }
                            };
                            [
                                (table::ViewMode::Grid, lab(icon::TABLE, "Grid"), "Grid"),
                                (
                                    table::ViewMode::Record,
                                    lab(icon::IDENTIFICATION_CARD, "Record"),
                                    "Record view: the selected row as column | value",
                                ),
                                (
                                    table::ViewMode::Transposed,
                                    lab(icon::ARROWS_LEFT_RIGHT, "Transposed"),
                                    "Transposed: columns as rows, rows as columns (edit, sort and filter as usual)",
                                ),
                                (
                                    table::ViewMode::Chart,
                                    lab(icon::CHART_LINE, "Chart"),
                                    "Chart: bar / line / scatter of this page",
                                ),
                            ]
                        };
                        if bar.view_in_row {
                            let opts = view_opts(bar.view_labels);
                            w::segmented(
                                ui,
                                &mut mode,
                                &[
                                    (opts[0].0, opts[0].1.as_str(), true, opts[0].2),
                                    (opts[1].0, opts[1].1.as_str(), true, opts[1].2),
                                    (opts[2].0, opts[2].1.as_str(), true, opts[2].2),
                                    (opts[3].0, opts[3].1.as_str(), true, opts[3].2),
                                ],
                            );
                            w::vsep(ui);
                        }
                        let hidden = t.hidden_col();
                        let columns_menu = |ui: &mut egui::Ui, prefs: &mut shell::ColPrefs| {
                            ui.label(RichText::new("columns").size(FS_SMALL).color(p.text_faint));
                            for (i, c) in page_columns.iter().enumerate() {
                                if Some(i) == hidden {
                                    continue;
                                }
                                let mut on = !prefs.hidden.contains(&c.name);
                                if ui.checkbox(&mut on, &c.name).changed() {
                                    if on {
                                        prefs.hidden.remove(&c.name);
                                    } else {
                                        prefs.hidden.insert(c.name.clone());
                                    }
                                }
                            }
                        };
                        let can_export = t.export.is_none();
                        if bar.cols_export_in_row {
                            ui.menu_button(w::icon_text(icon::COLUMNS), |ui| {
                                columns_menu(ui, &mut prefs)
                            })
                            .response
                            .on_hover_text("Columns: show / hide");
                            if ui
                                .add_enabled(
                                    can_export,
                                    egui::Button::new(w::icon_text(icon::EXPORT))
                                        .frame_when_inactive(false)
                                        .min_size(egui::vec2(26.0, 24.0)),
                                )
                                .on_hover_text("Export… (CSV, TSV, JSON, SQL, Markdown, Excel)")
                                .clicked()
                            {
                                o.open_export = true;
                            }
                        }
                        ui.menu_button(w::icon_text(icon::DOTS_THREE), |ui| {
                        // X11: what the row gave up, most-used first.
                        let mut moved = false;
                        if !bar.status_in_row {
                            let mut line = format!("{} {elapsed} ms", icon::TIMER);
                            match &status {
                                Status::ReadOnly(why) => {
                                    line.push_str(&format!("  ·  {} read-only: {why}", icon::LOCK_SIMPLE));
                                }
                                Status::NoChanges => line.push_str("  ·  no changes"),
                                Status::Pending => {}
                            }
                            ui.label(RichText::new(line).size(FS_SMALL).color(p.text_faint));
                            moved = true;
                        }
                        if !bar.view_in_row {
                            ui.horizontal(|ui| {
                                for (m, label, tip) in view_opts(true) {
                                    ui.selectable_value(&mut mode, m, label).on_hover_text(tip);
                                }
                            });
                            moved = true;
                        }
                        if !bar.secondary_in_row {
                            if ui
                                .add(
                                    egui::Button::new(format!("{}  Reload page", icon::ARROWS_CLOCKWISE))
                                        .shortcut_text(km.label(Cmd::ReloadPage)),
                                )
                                .clicked()
                            {
                                o.nav = Some(Nav::Offset(cur_offset));
                                ui.close();
                            }
                            if ui
                                .add(
                                    egui::Button::new(format!("{}  Find in page", icon::MAGNIFYING_GLASS))
                                        .shortcut_text(km.label(Cmd::FindInResult)),
                                )
                                .clicked()
                            {
                                o.find = true;
                                ui.close();
                            }
                            let mut row = t.filter_row;
                            if ui
                                .checkbox(&mut row, "Filter row under the column names")
                                .on_hover_text(km.hint(
                                    "abc · =5 · >10 · 1..9 · a,b,c · null · ~re",
                                    Cmd::ToggleFilterRow,
                                ))
                                .changed()
                            {
                                t.filter_row = row;
                            }
                            if editable {
                                if ui
                                    .add_enabled(
                                        has_pending,
                                        egui::Button::new(format!(
                                            "{}  Revert all staged changes",
                                            icon::ARROW_COUNTER_CLOCKWISE
                                        )),
                                    )
                                    .clicked()
                                {
                                    revert_all(t);
                                    ui.close();
                                }
                                if ui
                                    .add_enabled(
                                        has_pending,
                                        egui::Button::new(format!("{}  Preview the DML", icon::EYE)),
                                    )
                                    .clicked()
                                {
                                    o.want_preview = true;
                                    ui.close();
                                }
                            }
                            moved = true;
                        }
                        if !bar.cols_export_in_row {
                            ui.menu_button(format!("{}  Columns", icon::COLUMNS), |ui| {
                                columns_menu(ui, &mut prefs)
                            });
                            if ui
                                .add_enabled(
                                    can_export,
                                    egui::Button::new(format!("{}  Export…", icon::EXPORT)),
                                )
                                .clicked()
                            {
                                o.open_export = true;
                                ui.close();
                            }
                            moved = true;
                        }
                        if moved {
                            ui.separator();
                        }
                        ui.checkbox(&mut show_record, "Record panel beside the results")
                            .on_hover_text("the selected row in a dock tab");
                        ui.checkbox(&mut stats_open, "Column statistics")
                            .on_hover_text("of the selected column: this page, and the whole table on demand");
                        ui.checkbox(&mut compact, "Compact rows");
                        let mut f = freeze;
                        if ui.checkbox(&mut f, "Freeze first column").changed() {
                            o.toggle_freeze = true;
                        }
                        ui.separator();
                        if ui
                            .button(format!("{}  Ask about this result", icon::SPARKLE))
                            .on_hover_text(if share_rows {
                                "columns, types, the statement and up to 20 sample rows go to the Assistant"
                            } else {
                                "columns, types and the statement go to the Assistant (sample rows off in Settings)"
                            })
                            .clicked()
                        {
                            o.ask_result = true;
                            ui.close();
                        }
                        if ui.button("Reset column widths").clicked() {
                            prefs.widths.clear();
                            ui.close();
                        }
                    })
                    .response
                    .on_hover_text("More: record panel, statistics, density, assistant");
                    },
                );
                ui.add_space(S1);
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
                                RichText::new(
                                    "literals shown; the real statements use bind parameters",
                                )
                                .size(FS_SMALL)
                                .color(p.text_faint),
                            );
                        });
                        ui.add(
                            egui::Label::new(RichText::new(pv).monospace().color(p.text))
                                .selectable(true),
                        );
                    });
                    ui.add_space(S1);
                }
                t.show_stats = stats_open;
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
                let cache = &self.value_cache;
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
                    recent: &self.recent_completions,
                });
                let refresh = t.where_gen != self.value_gen;
                t.where_gen = self.value_gen;
                let fo = table::filter_bar(ui, t, server, dialect, cat.as_ref(), refresh);
                if fo.apply {
                    o.nav = Some(Nav::Offset(0));
                }
                o.value_target = fo.value_target;
                ui.add_space(S1);
                // Taken after the toolbar (Revert all) and the filter bar,
                // which change the staged rows and the chips: an order taken
                // before them listed reverted inserts and the grid indexed
                // past the staged rows (owner's crash). Cached, O(1).
                let view_rows = grid::display_rows(t, !server);
                // Find (Cmd+F).
                if o.find
                    || (has_keys && crate::keymap::take(ui.ctx(), crate::keymap::Cmd::FindInResult))
                {
                    let f = t.find.get_or_insert_with(Default::default);
                    f.focus = true;
                }
                if t.find.is_some() {
                    let page = t.page.as_ref().expect("checked");
                    let vis = grid::visible_cols(page, t.hidden_col(), &prefs);
                    let needle = t.find.as_ref().map(|f| f.text.clone()).unwrap_or_default();
                    let hits = grid::find_hits(t, page, &view_rows, &vis, &needle);
                    let matches = &hits.order;
                    if table::find_bar(ui, t, matches.len())
                        && let Some(f) = &t.find
                        && let Some(&(r, c)) =
                            matches.get(f.current.min(matches.len().saturating_sub(1)))
                    {
                        t.selected = Some((r, c));
                        t.sel_end = None;
                        t.scroll_to = Some(r);
                    }
                    ui.add_space(S1);
                }
                // Grid (transposed or not, or the Record view), then the pager.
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
                                if let Some(row) = table::record_nav(ui, t, &view_rows) {
                                    egui::ScrollArea::vertical()
                                        .id_salt(("record_view", t.uid))
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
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
                                keys: &keys,
                                prefs: &mut prefs,
                                freeze,
                                compact,
                                has_keys,
                                sort,
                                table_name: table_name.clone(),
                                transposed: t.transpose,
                                fk_cols: &fk_cols,
                                has_incoming,
                                enums: &enum_labels,
                                filter_row: t.filter_row,
                            };
                            let action = grid(ui, t, opts, &view_rows);
                            o.grid = Some(action);
                        },
                    );
                    if pane {
                        ui.allocate_ui_with_layout(
                            egui::vec2(navigate::STATS_W, grid_h),
                            egui::Layout::top_down(egui::Align::LEFT),
                            |ui| {
                                ui.set_min_height(grid_h);
                                stats_act = navigate::stats_pane(ui, t);
                            },
                        );
                    }
                });
                let shown = view_rows.len();
                let pg = table::pager(ui, t, shown, page_size, estimate);
                if pg.nav.is_some() {
                    o.nav = pg.nav;
                }
                o.count |= pg.count;
                o.page_size = pg.page_size;
                o.goto = pg.goto;
                // X1 filter row: a cell changed (Enter / a picked value applies
                // at once, typing after 350 ms), the value picker.
                let now = ui.input(|i| i.time);
                if let Some(g) = &mut o.grid {
                    if let Some(at_once) = g.filter_dirty.take() {
                        t.row_dirty_at = Some(if at_once { f64::MIN } else { now });
                    }
                    if let Some((c, at)) = g.value_pick.take()
                        && let Some(col) = t.page.as_ref().and_then(|pg| pg.columns.get(c))
                    {
                        let name = col.name.clone();
                        let text = t.row_text.get(&name).cloned().unwrap_or_default();
                        let mut vp = table::ValuePick::new(name.clone(), at, &text, !server);
                        if server {
                            // X6: distinct values are cached per source +
                            // query for DISTINCT_TTL seconds.
                            if let Some(sql) = table::value_pick_sql(t, dialect, &name) {
                                let key = format!("{}\u{1f}{sql}", t.source_id);
                                match self.distinct_cache.get(&key) {
                                    Some((at, items))
                                        if at.elapsed().as_secs_f64() < DISTINCT_TTL =>
                                    {
                                        vp.items = Some(items.clone());
                                        vp.cached = true;
                                    }
                                    _ => {
                                        vp.cache_key = Some(key);
                                        o.value_pick_sql = Some((t.uid, sql));
                                    }
                                }
                            }
                        } else if let Some(pg) = &t.page {
                            vp.items = Some(table::page_value_counts(pg, &name));
                        }
                        t.value_pick = Some(vp);
                    }
                }
                if let Some((col, text)) = table::value_pick_popup(ui.ctx(), t) {
                    t.filter_row = true;
                    if text.is_empty() {
                        t.row_text.remove(&col);
                    } else {
                        t.row_text.insert(col, text);
                    }
                    t.row_dirty_at = Some(f64::MIN);
                }
                if let Some(at) = t.row_dirty_at {
                    if now - at >= 0.35 {
                        t.row_dirty_at = None;
                        let regex_ok = dialect.regex_match("c", "'x'").is_some();
                        if table::apply_row_filters(t, regex_ok) && server {
                            o.nav = Some(Nav::Offset(0));
                        }
                    } else {
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(120));
                    }
                }
                // Grid actions that only touch this tab.
                if let Some(g) = &mut o.grid {
                    if let Some(chip) = g.chip.take() {
                        t.chips.push(chip);
                        if server {
                            o.nav = Some(Nav::Offset(0));
                        }
                    }
                    let click = g.sort_click.take();
                    let set = g.sort_set.take();
                    if click.is_some() || set.is_some() {
                        let cols: Vec<String> = t
                            .page
                            .as_ref()
                            .map(|pg| pg.columns.iter().map(|c| c.name.clone()).collect())
                            .unwrap_or_default();
                        match &mut t.source {
                            Source::Table {
                                from_console: false,
                                order,
                                ..
                            } => {
                                let mut keys: Vec<view::SortKey> = order
                                    .iter()
                                    .filter_map(|(n, asc)| {
                                        cols.iter()
                                            .position(|c| c == n)
                                            .map(|col| view::SortKey { col, asc: *asc })
                                    })
                                    .collect();
                                if let Some((c, add)) = click {
                                    view::click_sort(&mut keys, c, add);
                                }
                                if let Some(k) = set {
                                    keys = k;
                                }
                                *order =
                                    keys.iter().map(|k| (cols[k.col].clone(), k.asc)).collect();
                                o.nav = Some(Nav::Offset(0));
                            }
                            _ => {
                                if let Some((c, add)) = click {
                                    view::click_sort(&mut t.sort, c, add);
                                }
                                if let Some(k) = set {
                                    t.sort = k;
                                }
                            }
                        }
                    }
                    if g.toggle_freeze {
                        o.toggle_freeze = true;
                    }
                    if g.add_row {
                        o.add_row = true;
                    }
                    if let Some(c) = g.copied.take() {
                        o.copied = Some(c);
                    }
                    match g.paste.take() {
                        Some((text, true)) => o.paste_rows = Some(text),
                        Some((text, false)) => {
                            let page = t.page.as_ref().expect("checked");
                            let vis = grid::visible_cols(page, t.hidden_col(), &prefs);
                            let n = paste_cells(t, &view_rows, &vis, &text);
                            o.copied = Some(if n == 0 {
                                "Nothing to paste: select a cell first".to_owned()
                            } else {
                                format!("Pasted {n} cell{} (staged)", if n == 1 { "" } else { "s" })
                            });
                        }
                        None => {}
                    }
                }
                // Grid shortcuts (the result has focus, no text field does).
                if has_keys && editable {
                    if crate::keymap::take(ui.ctx(), crate::keymap::Cmd::NewRow) {
                        o.add_row = true;
                    }
                    if crate::keymap::take(ui.ctx(), crate::keymap::Cmd::DeleteRows) {
                        o.delete_rows = true;
                    }
                }
                if o.delete_rows {
                    let page = t.page.as_ref().expect("checked");
                    let vis = grid::visible_cols(page, t.hidden_col(), &prefs);
                    let mut rows: Vec<usize> = match grid::selection_rect(t, &view_rows, &vis) {
                        Some((rr, _)) => rr.map(|d| view_rows[d]).collect(),
                        None => t.selected.map(|(r, _)| r).into_iter().collect(),
                    };
                    rows.sort_unstable_by(|a, b| b.cmp(a));
                    for r in rows {
                        delete_row(t, r);
                    }
                    t.sel_end = None;
                }
                // Cmd+Enter with the grid (not the editor) focused submits.
                if editable
                    && has_pending
                    && !ui.memory(|m| m.focused().is_some())
                    && ui.ui_contains_pointer()
                    && crate::keymap::take(ui.ctx(), crate::keymap::Cmd::SubmitGrid)
                {
                    o.submit = true;
                }
                if (o.nav.is_some() || o.page_size.is_some() || o.goto.is_some()) && has_pending {
                    let n = t.pending.count();
                    o.blocked = Some(format!(
                        "submit or revert {n} pending change{} first",
                        if n == 1 { "" } else { "s" }
                    ));
                    o.nav = None;
                    o.page_size = None;
                    o.goto = None;
                }
                if t.viewer.is_some() {
                    table::viewer_window(ui.ctx(), t, editable);
                }
            };
            egui::Frame::new()
                .inner_margin(Margin {
                    left: S2 as i8,
                    right: S2 as i8,
                    top: S2 as i8,
                    // X6b: the pager ends S1 above the split handle.
                    bottom: S1 as i8,
                })
                .show(ui, |ui| body(ui));
        }
        if let Some(v) = tview {
            self.consoles[self.active].tabs[active].view = v;
        }
        self.grid_prefs.tables.insert(prefs_key, prefs);
        self.grid_prefs.compact = compact;
        self.show_record = show_record;
        self.apply_result(active, o, stats_act);
    }

    /// Stream the whole result of a tab to `path` through its console's
    /// connection (`Request::Export`), with progress and Cancel.
    pub(super) fn start_export_to(
        &mut self,
        tab: usize,
        format: export::Format,
        opts: export::Options,
        path: std::path::PathBuf,
        estimate: Option<u64>,
    ) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        let sql = t.base_select(self.dialect());
        let label = format.label();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let id = self.new_request(tab);
        self.log(format!("> export {label}: {}", tab_title(&sql)), false);
        let t = &mut self.consoles[self.active].tabs[tab];
        t.export_done = None;
        t.export = Some(table::ExportJob {
            id,
            label,
            rows: 0,
            estimate,
            cancel: cancel.clone(),
        });
        self.consoles[self.active].db.send(Request::Export {
            id,
            sql,
            format,
            opts,
            path,
            fetch: 1000,
            cancel,
        });
    }

    /// `select count(*)` for a result whose total is only "N+".
    pub(super) fn count_rows(&mut self, tab: usize) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        let sql = match &t.source {
            Source::Table {
                schema,
                name,
                from_console: false,
                filter,
                ..
            } => {
                let d = self.dialect();
                let mut s = format!(
                    "select count(*) from {}.{} t",
                    d.quote_ident(schema),
                    d.quote_ident(name)
                );
                let w = view::where_clause_in(d, filter, &t.chips);
                if !w.is_empty() {
                    s.push_str(" where ");
                    s.push_str(&w);
                }
                s
            }
            _ => format!("select count(*) from ({}) t", t.base_select(self.dialect())),
        };
        let id = self.next_id;
        self.next_id += 1;
        self.consoles[self.active].counts.insert(id, tab);
        self.consoles[self.active].tabs[tab].counting = true;
        self.log(format!("> {sql}"), false);
        self.consoles[self.active].db.send(Request::Run {
            id,
            sql,
            params: Vec::new(),
            offset: 0,
            page_size: 1,
            mode: RunMode::Console,
        });
    }
}

/// X11: how a status chip ("LIMIT 500 added by DBreak", "showing first 500
/// rows · more available", "read-only") is drawn in the results toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChipForm {
    /// The whole sentence.
    Full,
    /// The numbers only ("LIMIT 500", "first 500 · more available").
    Short,
    /// The icon; the sentence is in its tooltip (and its click menu).
    Icon,
}

/// X11: what the results toolbar row shows at one collapse level. Level 0
/// is the wide row; each level gives up one more thing, in this order:
/// 1. the view switch's labels (icons only),
/// 2. chip texts shortened, the paging label (keyset / OFFSET) and "no
///    changes" hidden (the paging note moves into the LIMIT chip's menu),
/// 3. the `Data | Structure` labels; chips icon-only; the timing and the
///    read-only note move into ⋯,
/// 4. Columns and Export move into ⋯,
/// 5. the view switch moves into ⋯,
/// 6. Reload, Find, the filter row toggle, Revert and Preview move into ⋯,
///
/// leaving the toggle, the filter bar, + / −, Submit, the LIMIT icon and ⋯;
/// after that the right group wraps onto a second row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ResultsBar {
    pub view_labels: bool,
    pub chips: ChipForm,
    pub toggle_labels: bool,
    pub status_in_row: bool,
    pub cols_export_in_row: bool,
    pub view_in_row: bool,
    pub secondary_in_row: bool,
}

impl ResultsBar {
    pub const LEVELS: usize = 7;

    pub fn at(level: usize) -> Self {
        Self {
            view_labels: level < 1,
            chips: match level {
                0 | 1 => ChipForm::Full,
                2 => ChipForm::Short,
                _ => ChipForm::Icon,
            },
            toggle_labels: level < 3,
            status_in_row: level < 3,
            cols_export_in_row: level < 4,
            view_in_row: level < 5,
            secondary_in_row: level < 6,
        }
    }
}

/// The edit state the results toolbar reports next to the timing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Status {
    ReadOnly(String),
    NoChanges,
    Pending,
}

fn result_status(t: &ResultTab, editable: bool, has_pending: bool) -> Status {
    if !editable {
        Status::ReadOnly(if let Some(m) = t.no_row_identity() {
            m
        } else if t.table().is_some() && t.pk.is_none() {
            "table not in the explorer model (reload schema)".to_owned()
        } else {
            "not a plain table select".to_owned()
        })
    } else if has_pending {
        Status::Pending
    } else {
        Status::NoChanges
    }
}

/// X9 (2): how an explorer table's page was found on the server.
fn paging_note(paging: Paging) -> Option<String> {
    match paging {
        Paging::First => None,
        Paging::Keyset => Some(
            "keyset: sorted by the primary key, so the next rows are asked for as \
             \"after the last row loaded\": every page costs the same."
                .to_owned(),
        ),
        Paging::Offset(o) => Some(format!(
            "OFFSET {}: the server reads and throws away {} rows before this page, so each \
             page gets slower. Sort by the primary key to page by key instead.",
            with_commas(o),
            with_commas(o)
        )),
    }
}

/// X11: the number of decimal digits of `n` (toolbar row signatures keep
/// numbers as their width class, not their value).
pub(super) fn digits(n: usize) -> u32 {
    n.checked_ilog10().map_or(1, |d| d + 1)
}

#[cfg(test)]
mod results_bar_tests {
    use super::{ChipForm, ResultsBar, digits};

    #[test]
    fn digits_count_decimal_places() {
        assert_eq!(digits(0), 1);
        assert_eq!(digits(9), 1);
        assert_eq!(digits(10), 2);
        assert_eq!(digits(2503), 4);
    }

    #[test]
    fn level_zero_is_the_wide_row() {
        let b = ResultsBar::at(0);
        assert!(b.view_labels && b.toggle_labels && b.status_in_row);
        assert!(b.cols_export_in_row && b.view_in_row && b.secondary_in_row);
        assert_eq!(b.chips, ChipForm::Full);
    }

    #[test]
    fn each_level_gives_up_one_more_thing() {
        let rows: Vec<ResultsBar> = (0..ResultsBar::LEVELS).map(ResultsBar::at).collect();
        // Never brings back what an earlier level gave up.
        for pair in rows.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!(a != b, "level {a:?} and {b:?} draw the same row");
            assert!(a.view_labels >= b.view_labels);
            assert!(a.toggle_labels >= b.toggle_labels);
            assert!(a.status_in_row >= b.status_in_row);
            assert!(a.cols_export_in_row >= b.cols_export_in_row);
            assert!(a.view_in_row >= b.view_in_row);
            assert!(a.secondary_in_row >= b.secondary_in_row);
        }
        assert_eq!(rows[1].chips, ChipForm::Full);
        assert_eq!(rows[2].chips, ChipForm::Short);
        assert_eq!(rows[3].chips, ChipForm::Icon);
    }

    #[test]
    fn labels_go_before_anything_moves_into_the_menu() {
        let b = ResultsBar::at(2);
        assert!(!b.view_labels);
        assert!(b.status_in_row && b.cols_export_in_row && b.view_in_row && b.secondary_in_row);
    }

    #[test]
    fn the_last_level_keeps_only_the_essentials() {
        let b = ResultsBar::at(ResultsBar::LEVELS - 1);
        assert!(!b.secondary_in_row && !b.view_in_row && !b.cols_export_in_row);
        assert!(!b.status_in_row && !b.toggle_labels);
        // LIMIT stays reachable: an icon chip, never hidden.
        assert_eq!(b.chips, ChipForm::Icon);
    }
}
