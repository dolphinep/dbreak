//! The results toolbar: one row that fits its leaf at any width
//! (`ResultsBar::at` says what each collapse level gives up), the status
//! chips, and what moved into the ⋯ menu.

use super::body::{Cx, Facts, State};
use super::*;
use crate::ui::fit::digits;

/// X1: one 32 px toolbar row (uxui §2.4, §7.1): data · edit · Submit only
/// with staged edits · view switch, columns, export and the rest under ⋯.
/// X11: the row fits its leaf at any width: as it narrows it gives up
/// labels, then chip texts, then moves items into ⋯ ([`ResultsBar::at`]),
/// and only then wraps the right group onto a second row.
pub(super) fn toolbar(
    ui: &mut egui::Ui,
    t: &mut ResultTab,
    cx: &Cx,
    st: &mut State,
    facts: &Facts,
    mode: &mut table::ViewMode,
    stats_open: &mut bool,
) {
    let p = cx.p;
    let has_keys = cx.has_keys;
    let freeze = cx.freeze;
    let share_rows = cx.share_rows;
    let Facts {
        editable,
        has_pending,
        server,
        elapsed,
        cur_offset,
    } = *facts;
    let State {
        o,
        prefs,
        compact,
        show_record,
        tview,
        ..
    } = st;
    // X9 (2): only the columns (this cloned the whole page, every frame).
    let page_columns = t
        .page
        .as_ref()
        .map(|pg| pg.columns.clone())
        .unwrap_or_default();
    let filters_active = !t.chips.is_empty()
        || matches!(&t.source, Source::Table { filter, .. } if !filter.trim().is_empty());
    let row_key = has_keys && crate::keymap::take(ui.ctx(), crate::keymap::Cmd::ToggleFilterRow);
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
                        if w::primary_button(ui, true, icon::CHECK, &format!("Submit {n}"))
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
                            ui.label(RichText::new("keyset").size(FS_SMALL).color(p.text_faint))
                                .on_hover_text(paging_note(Paging::Keyset).unwrap_or_default());
                            ui.add_space(S2);
                        }
                        Paging::Offset(o) => {
                            ui.label(
                                RichText::new(format!("OFFSET {}", with_commas(o)))
                                    .size(FS_SMALL)
                                    .color(p.text_faint),
                            )
                            .on_hover_text(paging_note(Paging::Offset(o)).unwrap_or_default());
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
                    .on_hover_text(format!("showing the first {n} rows · {more}\n\n{tip}"));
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
                        ui.label(RichText::new(text).size(FS_SMALL).color(p.text_faint))
                            .on_hover_text(format!("read-only: {why}"));
                    }
                    Status::NoChanges if bar.chips == ChipForm::Full => {
                        ui.label(
                            RichText::new("no changes")
                                .size(FS_SMALL)
                                .color(p.text_faint),
                        )
                        .on_hover_text(
                            "double-click a cell to edit; Submit appears with staged changes",
                        );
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
                    &mut *mode,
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
                    columns_menu(ui, &mut *prefs)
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
                                    ui.selectable_value(&mut *mode, m, label).on_hover_text(tip);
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
                                columns_menu(ui, &mut *prefs)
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
                        ui.checkbox(&mut *show_record, "Record panel beside the results")
                            .on_hover_text("the selected row in a dock tab");
                        ui.checkbox(&mut *stats_open, "Column statistics")
                            .on_hover_text("of the selected column: this page, and the whole table on demand");
                        ui.checkbox(&mut *compact, "Compact rows");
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

#[cfg(test)]
mod results_bar_tests {
    use super::{ChipForm, ResultsBar};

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
