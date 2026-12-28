//! The data-table furniture around the grid: filter bar with chips, find
//! bar, error banner, export progress, pagination bar, the cell viewer popup
//! and the record form (Record view and the Record panel).

use super::*;
use crate::ui::tokens::semibold;
use crate::view::{self, Chip, Op};

/// Page navigation asked for by the toolbar, the pager or a shortcut.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Nav {
    Offset(usize),
    Last,
    /// X6: the next page appended to the loaded rows (from this offset).
    More(usize),
}

/// X1: what the result area shows (the toolbar's segmented control).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ViewMode {
    Grid,
    Record,
    Transposed,
    Chart,
}

/// A filter chip being composed in the filter bar.
pub(super) struct ChipDraft {
    pub col: usize,
    pub op: Op,
    pub value: String,
    /// W2b "Filter by this column": put the draft on this column and focus
    /// its value once the page (and its columns) are in.
    pub focus_col: Option<String>,
    /// X1: column search of the `+ Filter` popover.
    pub search: String,
}

impl Default for ChipDraft {
    fn default() -> Self {
        Self {
            col: 0,
            op: Op::Eq,
            value: String::new(),
            focus_col: None,
            search: String::new(),
        }
    }
}

/// Find in page (Cmd+F).
#[derive(Default)]
pub(super) struct Find {
    pub text: String,
    pub current: usize,
    pub focus: bool,
    /// Select and scroll to the current match on the next frame.
    pub jump: bool,
}

/// A failed submit (or reload) shown above the grid.
pub(super) struct Banner {
    pub message: String,
    pub statement: Option<String>,
    pub open: bool,
    /// A Submit failed (and was rolled back), not a reload.
    pub submit: bool,
}

/// A whole-result export in flight.
pub(super) struct ExportJob {
    pub id: u64,
    pub label: &'static str,
    pub rows: usize,
    /// X9: the engine's row estimate asked before the export (progress).
    pub estimate: Option<u64>,
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl ExportJob {
    /// `12,000 rows` or `12,000 of ~1,204,000 rows (1%)`.
    pub fn progress(&self) -> String {
        match self.estimate.filter(|&e| e > 0) {
            Some(e) => format!(
                "{} of ~{} rows ({}%)",
                with_commas(self.rows),
                with_commas(e as usize),
                (self.rows as u64 * 100 / e).min(99)
            ),
            None => format!("{} rows", with_commas(self.rows)),
        }
    }
}

// ------------------------------------------------------------ filter bar

/// What the filter bar changed.
#[derive(Default)]
pub(super) struct FilterOut {
    /// Re-run the query (server-side filter changed).
    pub apply: bool,
    /// X1: the WHERE input this frame (the suggestion popup follows it).
    pub where_resp: Option<egui::Response>,
    /// X1: Enter went to the suggestion popup, not to "apply".
    pub where_enter_eaten: bool,
    /// X1: a column whose common values the WHERE popup would like.
    pub value_target: Option<(String, String, String)>,
}

/// Free SQL WHERE (explorer tables) + chips `column · operator · value`.
/// Server-side for explorer tables, client-side on the page otherwise.
/// X1: hidden while no filter is active (the toolbar funnel opens it); the
/// draft chip lives in a `+ Filter` popover; the WHERE placeholder names a
/// real column of the table.
pub(super) fn filter_bar(
    ui: &mut egui::Ui,
    t: &mut ResultTab,
    server: bool,
    d: &dyn db::Dialect,
    cat: Option<&crate::suggest::Catalog>,
    refresh: bool,
) -> FilterOut {
    let mut out = FilterOut::default();
    let p = pal(ui);
    let Some(page) = &t.page else {
        return out;
    };
    let names: Vec<String> = page.columns.iter().map(|c| c.name.clone()).collect();
    let hidden = t.hidden_col();
    let where_set = matches!(&t.source, Source::Table { filter, .. } if !filter.trim().is_empty());
    // Chips typed in the filter row show there, not twice.
    let bar_chips: Vec<usize> = (0..t.chips.len())
        .filter(|&i| !t.filter_row || !t.row_chip(i))
        .collect();
    let focus_draft = t.chip_draft.focus_col.is_some();
    // Console results filtered from the filter row still show the
    // "filtering this page" tag here.
    let active = !bar_chips.is_empty()
        || where_set
        || t.where_draft.is_some()
        || (!server && !t.chips.is_empty());
    if !(active || t.filter_open || focus_draft) {
        return out;
    }
    let placeholder = where_placeholder(&names, t.pk.as_deref(), hidden);
    let target = t.table().map(|(s, n, _)| (s.to_owned(), n.to_owned()));
    let mut sug = t.where_suggest.take();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(S1 + 2.0, S1);
        let n_active = t.chips.len() + usize::from(where_set);
        ui.label(
            RichText::new(if n_active > 0 {
                format!("{} {n_active}", icon::FUNNEL)
            } else {
                icon::FUNNEL.to_owned()
            })
            .color(if n_active > 0 {
                p.accent_text
            } else {
                p.text_faint
            }),
        )
        .on_hover_text(match view::where_clause_in(d, t.where_text(), &t.chips) {
            w if w.is_empty() => "no filter".to_owned(),
            w => format!("where {w}"),
        });
        if server
            && let Source::Table {
                filter: applied, ..
            } = &mut t.source
        {
            // Typed text applies on Enter only: a reload, the next page or
            // the refresh after a Submit must not run half a condition.
            let mut typed = t.where_draft.take().unwrap_or_else(|| applied.clone());
            let filter = &mut typed;
            let has = !filter.trim().is_empty();
            // X11: the WHERE box narrows with the leaf (never past its edge).
            let where_w = (room(ui) - 72.0).clamp(80.0, 260.0);
            egui::Frame::new()
                .fill(p.bg)
                .stroke(egui::Stroke::new(
                    1.0,
                    if has { p.accent_text } else { p.border_strong },
                ))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(S2 as i8, 0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = S1;
                        ui.label(RichText::new("where").monospace().color(p.text_faint));
                        let id = where_input_id(t.uid);
                        let ctx = ui.ctx().clone();
                        let focused = ctx.memory(|m| m.has_focus(id));
                        // X1: the shared suggestion popup takes its keys first.
                        let accept = if focused {
                            crate::ui::suggest_popup::keys(&ctx, &mut sug)
                        } else {
                            None
                        };
                        let forced =
                            focused && crate::keymap::take(&ctx, crate::keymap::Cmd::Complete);
                        if let Some(item) = &accept {
                            out.where_enter_eaten = true;
                            accept_into(&ctx, id, filter, item);
                        }
                        let output = w::bare_input(filter, &placeholder, where_w)
                            .id(id)
                            .font(TextStyle::Monospace)
                            .show(ui);
                        let r = output.response.response.clone();
                        let caret = output
                            .cursor_range
                            .map(|c| byte_at(filter, c.primary.index.0))
                            .unwrap_or(filter.len());
                        // Memory focus, not `Response::has_focus` (that one is
                        // also false while the OS window is in the background).
                        let has_focus = ctx.memory(|m| m.has_focus(id));
                        let rebuild = r.changed() || forced || (refresh && sug.is_some());
                        if rebuild && has_focus {
                            sug = match (cat, &target) {
                                (Some(cat), Some((s, n))) => {
                                    crate::suggest::suggest_where(s, n, filter, caret, cat, forced)
                                        .map(|s| {
                                            out.value_target = s.value_target.clone();
                                            crate::ui::suggest_popup::State::new(s)
                                        })
                                }
                                _ => None,
                            };
                        }
                        if !has_focus && accept.is_none() {
                            sug = None;
                        }
                        if let Some(st) = sug.as_mut() {
                            let cc = egui::text::CCursor::new(filter[..caret].chars().count());
                            let at = output.galley_pos
                                + output.galley.pos_from_cursor(cc).left_bottom().to_vec2()
                                + egui::vec2(0.0, 4.0);
                            if let Some(item) =
                                crate::ui::suggest_popup::show(&ctx, id.with("suggest"), at, st)
                            {
                                sug = None;
                                accept_into(&ctx, id, filter, &item);
                                ctx.memory_mut(|m| m.request_focus(id));
                            }
                        }
                        out.where_resp = Some(r.clone());
                        if r.lost_focus()
                            && ui.input(|i| i.key_pressed(Key::Enter))
                            && !out.where_enter_eaten
                        {
                            out.apply = true;
                            applied.clone_from(filter);
                        }
                    });
                })
                .response
                .on_hover_text(
                    "free SQL WHERE, runs on the server — Enter applies · ⌃Space suggests",
                );
            t.where_draft = (typed != *applied).then_some(typed);
        }
        // Chips (horizontal_wrapped cannot measure a frame first: break the
        // line ourselves when one would not fit).
        let mut remove: Option<usize> = None;
        for &i in &bar_chips {
            let chip = &t.chips[i];
            let est = chip.label().chars().count() as f32 * 8.0 + 44.0;
            if room(ui) < est {
                ui.end_row();
            }
            egui::Frame::new()
                .fill(p.surface2)
                .stroke(egui::Stroke::new(1.0, p.accent_text))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(S2 as i8, 1))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = S1;
                        ui.label(RichText::new(chip.label()).monospace().color(p.text));
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(icon::X).size(FS_SMALL).color(p.text_dim),
                                )
                                .frame(false),
                            )
                            .on_hover_text("remove this filter")
                            .clicked()
                        {
                            remove = Some(i);
                        }
                    });
                })
                .response
                .on_hover_text(chip.sql_in(d));
        }
        if let Some(i) = remove {
            t.remove_chip(i);
            out.apply = server;
        }
        // `+ Filter`: column (searchable) · operator · value, in a popover.
        let choices: Vec<usize> = (0..names.len()).filter(|&i| Some(i) != hidden).collect();
        let add_btn = ui
            .add(
                egui::Button::new(
                    RichText::new(format!("{}  Filter", icon::PLUS))
                        .size(FS_SMALL + 1.0)
                        .color(p.text_dim),
                )
                .frame_when_inactive(false),
            )
            .on_hover_text("add a filter: column · operator · value");
        let popup_id = egui::Popup::default_response_id(&add_btn);
        let draft = &mut t.chip_draft;
        let mut focus_value = false;
        if let Some(col) = draft.focus_col.take()
            && let Some(i) = names.iter().position(|n| *n == col)
        {
            draft.col = i;
            if draft.op.unary() {
                draft.op = Op::Eq;
            }
            draft.value.clear();
            focus_value = true;
            egui::Popup::open_id(ui.ctx(), popup_id);
        }
        if !choices.contains(&draft.col) {
            draft.col = choices.first().copied().unwrap_or(0);
        }
        let mut add = false;
        egui::Popup::from_toggle_button_response(&add_btn)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .width(300.0)
            .show(|ui| {
                ui.label(RichText::new("column").size(FS_SMALL).color(p.text_faint));
                ui.add(
                    egui::TextEdit::singleline(&mut draft.search)
                        .hint_text(w::hint("search columns"))
                        .desired_width(f32::INFINITY),
                );
                let needle = draft.search.to_lowercase();
                egui::ScrollArea::vertical()
                    .max_height(150.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for &i in &choices {
                            if !needle.is_empty() && !names[i].to_lowercase().contains(&needle) {
                                continue;
                            }
                            ui.selectable_value(
                                &mut draft.col,
                                i,
                                RichText::new(&names[i]).monospace(),
                            );
                        }
                    });
                ui.add_space(S1);
                ui.label(RichText::new("operator").size(FS_SMALL).color(p.text_faint));
                ui.horizontal_wrapped(|ui| {
                    for op in Op::ALL {
                        ui.selectable_value(&mut draft.op, op, op.label());
                    }
                });
                if !draft.op.unary() {
                    ui.add_space(S1);
                    let hint = if draft.op == Op::In {
                        "a, b, c"
                    } else {
                        "value"
                    };
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut draft.value)
                            .hint_text(w::hint(hint))
                            .desired_width(f32::INFINITY)
                            .font(TextStyle::Monospace),
                    );
                    if focus_value {
                        r.request_focus();
                    }
                    add |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                }
                ui.add_space(S1);
                ui.horizontal(|ui| {
                    let col = names.get(draft.col).cloned().unwrap_or_default();
                    add |= w::primary_button(ui, true, icon::PLUS, &format!("Add filter on {col}"))
                        .clicked();
                });
            });
        if add && let Some(col) = names.get(draft.col) {
            t.chips.push(Chip {
                col: col.clone(),
                op: draft.op,
                value: std::mem::take(&mut draft.value),
            });
            egui::Popup::close_id(ui.ctx(), popup_id);
            out.apply = server;
        }
        if (!t.chips.is_empty() || where_set || t.where_draft.is_some())
            && ui
                .add(
                    egui::Button::new(RichText::new("Clear all").size(FS_SMALL).color(p.text_dim))
                        .frame(false),
                )
                .clicked()
        {
            t.chips.clear();
            t.row_text.clear();
            if let Source::Table { filter, .. } = &mut t.source {
                filter.clear();
            }
            t.where_draft = None;
            out.apply = server;
        }
        if !server && !t.chips.is_empty() {
            w::chip(
                ui,
                Some(icon::INFO),
                "filtering this page",
                p.yolk_text,
                p.cell_modified,
            )
            .on_hover_text("console results are filtered on the loaded page, not on the server");
        }
    });
    t.where_suggest = sug;
    out
}

/// Id of a table tab's WHERE input (the suggestion popup anchors to it).
/// Byte offset of char index `chars` in `s`.
fn byte_at(s: &str, chars: usize) -> usize {
    s.char_indices().nth(chars).map_or(s.len(), |(i, _)| i)
}

/// Write an accepted suggestion into a single-line input (`id`) at its
/// caret and select the first placeholder (or put the caret after it).
pub(super) fn accept_into(
    ctx: &egui::Context,
    id: egui::Id,
    text: &mut String,
    item: &crate::suggest::Item,
) {
    let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    let caret = state
        .cursor
        .char_range()
        .map_or(text.len(), |r| byte_at(text, r.primary.index.0));
    let (start, e) = complete::apply(text, caret, item);
    let first = e
        .stops
        .first()
        .and_then(|g| g.first())
        .cloned()
        .unwrap_or(0..0);
    let (a, b) = (start + first.start, start + first.end);
    let ch = |x: usize| text[..x.min(text.len())].chars().count();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(ch(a)),
            egui::text::CCursor::new(ch(b)),
        )));
    state.store(ctx, id);
}

pub(super) fn where_input_id(uid: u64) -> egui::Id {
    egui::Id::unique(("where_input", uid))
}

/// Placeholder of the WHERE input from the table's real columns: the
/// primary key (or the first column) `= …`.
pub(super) fn where_placeholder(
    names: &[String],
    pk: Option<&[String]>,
    hidden: Option<usize>,
) -> String {
    let first = pk
        .and_then(|k| k.first())
        .filter(|k| names.contains(k))
        .cloned()
        .or_else(|| {
            names
                .iter()
                .enumerate()
                .find(|(i, _)| Some(*i) != hidden)
                .map(|(_, n)| n.clone())
        });
    match first {
        Some(c) => format!("{c} = …"),
        None => "…".to_owned(),
    }
}

/// Width left on the current line of a wrapping layout.
fn room(ui: &egui::Ui) -> f32 {
    ui.max_rect().right() - ui.cursor().left()
}

/// Cmd+F bar; returns the cell to select when the current match moved.
/// X11: levels of the find bar row: 0 = everything, 1 = the "this page
/// only" note goes (it is in the box's tooltip), 2 and 3 = the box narrows.
const FIND_LEVELS: usize = 4;

/// X11: width of the find box at a level of the find bar row.
fn find_input_w(level: usize) -> f32 {
    match level {
        0 | 1 => 220.0,
        2 => 150.0,
        _ => 80.0,
    }
}

pub(super) fn find_bar(ui: &mut egui::Ui, t: &mut ResultTab, matches: usize) -> bool {
    let p = pal(ui);
    let mut moved = false;
    let mut close = false;
    let Some(f) = &mut t.find else {
        return false;
    };
    moved |= std::mem::take(&mut f.jump);
    let sig = egui::Id::unique((
        f.text.is_empty(),
        crate::ui::fit::digits(matches),
        crate::ui::fit::digits(f.current + 1),
    ))
    .value();
    crate::ui::fit::row(
        ui,
        egui::Id::unique("find_in_result_bar"),
        sig,
        FIND_LEVELS,
        structure::TOOLBAR_ROW_H,
        crate::ui::fit::Place::Follow,
        |ui, side, fit| match side {
            crate::ui::fit::Side::Left => {
                egui::Frame::new()
                    .fill(p.bg)
                    .stroke(egui::Stroke::new(1.0, p.yolk))
                    .corner_radius(CornerRadius::same(crate::ui::tokens::RADIUS))
                    .inner_margin(Margin::symmetric(S2 as i8, 0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(icon::MAGNIFYING_GLASS).color(p.yolk_text));
                            let before = f.text.clone();
                            let r = ui
                                .add(w::bare_input(
                                    &mut f.text,
                                    "find in page",
                                    find_input_w(fit.level),
                                ))
                                .on_hover_text("find in this page only");
                            if f.focus {
                                r.request_focus();
                                f.focus = false;
                            }
                            if f.text != before {
                                f.current = 0;
                                moved = true;
                            }
                            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                let back = ui.input(|i| i.modifiers.shift);
                                if matches > 0 {
                                    f.current = if back {
                                        (f.current + matches - 1) % matches
                                    } else {
                                        (f.current + 1) % matches
                                    };
                                }
                                moved = true;
                                r.request_focus();
                            }
                            if ui.input(|i| i.key_pressed(Key::Escape)) {
                                close = true;
                            }
                        });
                    });
                let count = if f.text.is_empty() {
                    String::new()
                } else if matches == 0 {
                    "no matches".into()
                } else {
                    format!("{} / {matches}", f.current.min(matches - 1) + 1)
                };
                ui.label(
                    RichText::new(count)
                        .monospace()
                        .size(FS_SMALL)
                        .color(p.text_dim),
                );
                if w::icon_button_enabled(ui, matches > 0, icon::CARET_UP, "previous match (⇧↵)")
                    .clicked()
                {
                    f.current = (f.current + matches - 1) % matches;
                    moved = true;
                }
                if w::icon_button_enabled(ui, matches > 0, icon::CARET_DOWN, "next match (↵)")
                    .clicked()
                {
                    f.current = (f.current + 1) % matches;
                    moved = true;
                }
                if w::icon_button(ui, icon::X, "close (Esc)").clicked() {
                    close = true;
                }
            }
            crate::ui::fit::Side::Right => {
                if fit.level < 1 {
                    ui.label(
                        RichText::new("this page only")
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                }
            }
            crate::ui::fit::Side::Rest => {}
        },
    );
    if close {
        t.find = None;
        return false;
    }
    moved
}

// ------------------------------------------------------------ banner

/// Red strip above the grid for a failed submit: the message, the failing
/// statement on demand, dismiss.
pub(super) fn banner(ui: &mut egui::Ui, t: &mut ResultTab) {
    let p = pal(ui);
    let Some(b) = &mut t.banner else {
        return;
    };
    let mut dismiss = false;
    w::callout(ui, p.danger, p.danger_bg, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(icon::WARNING_CIRCLE)
                    .size(16.0)
                    .color(p.danger),
            );
            let mut lines = b.message.lines();
            let first = lines.next().unwrap_or("");
            ui.label(RichText::new(first).family(semibold()).color(p.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if w::icon_button(ui, icon::X, "dismiss").clicked() {
                    dismiss = true;
                }
                if b.statement.is_some() {
                    let label = if b.open {
                        "hide statement"
                    } else {
                        "show statement"
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(label).size(FS_SMALL).color(p.text))
                                .frame(false),
                        )
                        .clicked()
                    {
                        b.open = !b.open;
                    }
                }
            });
        });
        let rest: Vec<&str> = b.message.lines().skip(1).take(4).collect();
        if !rest.is_empty() {
            ui.label(
                RichText::new(rest.join("\n"))
                    .monospace()
                    .size(FS_SMALL)
                    .color(p.text_dim),
            );
        }
        if b.open
            && let Some(st) = &b.statement
        {
            ui.add_space(S1);
            ui.add(egui::Label::new(RichText::new(st).monospace().color(p.text)).selectable(true));
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(format!("{}  copy", icon::COPY)).size(FS_SMALL),
                    )
                    .frame(false),
                )
                .clicked()
            {
                ui.ctx().copy_text(st.clone());
            }
        }
        ui.label(
            RichText::new(if b.submit {
                "nothing was changed — the transaction was rolled back; your edits are still staged"
            } else {
                "the rows below are from the last successful load"
            })
            .size(FS_SMALL)
            .color(p.text_faint),
        );
    });
    if dismiss {
        t.banner = None;
    }
}

/// Progress of a whole-result export; returns true when Cancel is clicked.
pub(super) fn export_strip(ui: &mut egui::Ui, t: &mut ResultTab) {
    let p = pal(ui);
    if let Some(job) = &t.export {
        w::callout(ui, p.accent_text, p.surface2, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    RichText::new(format!(
                        "Exporting the whole result as {} — {} written (to a .partial file until done)",
                        job.label,
                        job.progress()
                    ))
                    .color(p.text),
                );
                if ui.button(format!("{}  Cancel", icon::STOP)).clicked() {
                    job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            });
        });
        ui.add_space(S1);
    }
    let mut dismiss = false;
    if let Some(done) = &t.export_done {
        w::callout(ui, p.success, p.row_inserted, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon::CHECK_CIRCLE).color(p.success));
                ui.label(RichText::new(done).color(p.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if w::icon_button(ui, icon::X, "dismiss").clicked() {
                        dismiss = true;
                    }
                });
            });
        });
        ui.add_space(S1);
    }
    if dismiss {
        t.export_done = None;
    }
}

// ------------------------------------------------------------ pager

#[derive(Default)]
pub(super) struct PagerOut {
    pub nav: Option<Nav>,
    pub page_size: Option<usize>,
    pub count: bool,
    /// 1-based absolute row to jump to.
    pub goto: Option<usize>,
}

pub const PAGER_H: f32 = 34.0;
const PAGE_SIZES: [usize; 6] = [50, 100, 200, 500, 1000, 5000];

/// X6b: one optional part of the pager: its width drawn in full and drawn
/// reduced (0 = hidden).
#[derive(Clone, Copy, Debug)]
pub(super) struct Part {
    pub full: f32,
    pub reduced: f32,
}

/// X6b: which optional parts the pager draws in full. `parts` are listed in
/// the order they give up space (the row estimate first, then the count
/// label, …); each is reduced in turn until everything fits `avail` next to
/// the `fixed` width. Pure, so the order is tested.
pub(super) fn pager_fit(avail: f32, fixed: f32, parts: &[Part]) -> Vec<bool> {
    let mut full = vec![true; parts.len()];
    let mut used = fixed + parts.iter().map(|x| x.full).sum::<f32>();
    for (i, x) in parts.iter().enumerate() {
        if used <= avail {
            break;
        }
        full[i] = false;
        used -= x.full - x.reduced;
    }
    full
}

/// Bottom bar: "1–500 of 2,503", first/prev/next/last, Fetch more, rows per
/// page, go to row, and `count` when the total is only a lower bound.
/// X6b: a fixed-height strip with a border above and below; parts give up
/// space in a fixed order ([`pager_fit`]) and the two sides are clipped to
/// their own rects, so nothing overlaps at any width.
pub(super) fn pager(
    ui: &mut egui::Ui,
    t: &mut ResultTab,
    shown_rows: usize,
    page_size: usize,
    estimate: Option<i64>,
) -> PagerOut {
    let mut out = PagerOut::default();
    let p = pal(ui);
    let Some(page) = &t.page else {
        return out;
    };
    let n = page.rows.len();
    let first = if n == 0 { 0 } else { page.offset + 1 };
    let last = page.offset + n;
    let is_first = page.offset == 0;
    let is_last = page.precise && last >= page.total;
    let prev = page.offset.saturating_sub(page.page_size);
    let (offset, precise, total, size_now) =
        (page.offset, page.precise, page.total, page.page_size);

    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), PAGER_H), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, p.surface);
    let line = egui::Stroke::new(1.0, p.border);
    painter.hline(rect.x_range(), rect.top() + 0.5, line);
    painter.hline(rect.x_range(), rect.bottom() - 0.5, line);

    // Texts and their widths.
    let width = |text: &str, font: egui::FontId| -> f32 {
        ui.painter()
            .layout_no_wrap(text.to_owned(), font, p.text)
            .size()
            .x
    };
    let small = egui::FontId::proportional(FS_SMALL);
    let body = TextStyle::Body.resolve(ui.style());
    let mono = TextStyle::Monospace.resolve(ui.style());
    let gap = ui.spacing().item_spacing.x.max(S1);
    let pad = 2.0 * ui.spacing().button_padding.x;
    let range = if n == 0 {
        "no rows".to_owned()
    } else {
        format!("{}–{}", with_commas(first), with_commas(last))
    };
    let of = if precise {
        format!("of {}", with_commas(total))
    } else {
        format!("of {}+", with_commas(last))
    };
    let est = estimate
        .filter(|e| *e > 0 && !precise)
        .map(|e| format!("≈ {} est.", with_commas(e as usize)));
    let pages = (size_now > 0 && precise && total > 0).then(|| {
        let pages = total.div_ceil(size_now.max(1));
        // "Last page" shows the last full page of rows, so it need not start
        // on a multiple of the size.
        let cur = if last >= total {
            pages
        } else {
            offset / size_now.max(1) + 1
        };
        format!("page {cur} of {}", with_commas(pages))
    });
    let more = format!("Fetch {} more", with_commas(size_now.max(1)));
    let filtered = shown_rows != n + t.pending.inserted.len();
    let shown = format!("{} shown on this page", with_commas(shown_rows));
    let sorted = !t.sort.is_empty() && t.server_order().is_none();
    let chip_w = |text: &str| width(&format!("{} {text}", icon::FUNNEL), small.clone()) + 18.0;
    let icon_btn = 26.0 + gap;
    // The parts that give up space, in that order.
    let opt = |full: f32, reduced: f32| Part { full, reduced };
    let parts = [
        // 0: the catalog estimate.
        opt(
            est.as_ref().map_or(0.0, |e| width(e, small.clone()) + gap),
            0.0,
        ),
        // 1: "page 4 of 6".
        opt(
            pages
                .as_ref()
                .map_or(0.0, |x| width(x, small.clone()) + 2.0 * gap + 9.0),
            0.0,
        ),
        // 2: the count button's label (icon only).
        opt(
            if precise || t.counting {
                0.0
            } else {
                width(&format!("{}  count", icon::HASH), small.clone()) + pad + gap
            },
            if precise || t.counting { 0.0 } else { icon_btn },
        ),
        // 3, 4: the chips' labels (icon only, text in the tooltip).
        opt(
            if sorted {
                chip_w("sorted on this page") + gap
            } else {
                0.0
            },
            if sorted { 30.0 } else { 0.0 },
        ),
        opt(
            if filtered { chip_w(&shown) + gap } else { 0.0 },
            if filtered { 30.0 } else { 0.0 },
        ),
        // 5, 6: the "rows per page" / "go to" captions.
        opt(width("rows per page", small.clone()) + gap, 0.0),
        opt(width("go to", small.clone()) + gap, 0.0),
        // 7: Fetch more's label (icon only).
        opt(
            width(&format!("{}  {more}", icon::ARROW_LINE_DOWN), body) + pad + gap,
            icon_btn,
        ),
        // X11 (narrow leaves): 8, 9: the go-to-row field and the rows per
        // page picker move behind one button (its popup has both);
        // 10: first / last page go (previous / next stay).
        opt(64.0 + gap, icon_btn),
        opt(88.0 + gap, 0.0),
        opt(2.0 * 28.0, 0.0),
        // 11: "of 2,503" (the range keeps it in its tooltip).
        opt(width(&of, mono.clone()) + gap, 0.0),
    ];
    let fixed = 2.0 * 28.0 + 8.0 // prev / next
        + gap
        + width(&range, mono.clone())
        + gap
        + 9.0 // separator
        + 2.0 * S2; // margins
    let full = pager_fit(rect.width(), fixed, &parts);
    let right_w = 9.0
        + gap
        + [1, 5, 6, 8, 9]
            .iter()
            .map(|&i| {
                if full[i] {
                    parts[i].full
                } else {
                    parts[i].reduced
                }
            })
            .sum::<f32>();
    let inner = rect.shrink2(egui::vec2(S2, 1.0));
    let right_rect = egui::Rect::from_min_max(
        egui::pos2((inner.right() - right_w).max(inner.left()), inner.top()),
        inner.max,
    );
    let left_rect = egui::Rect::from_min_max(
        inner.min,
        egui::pos2(right_rect.left() - S1, inner.bottom()),
    );

    // Left: navigation, Fetch more, range, estimate, count, chips.
    let mut left = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(left_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let outer_clip = ui.clip_rect();
    left.set_clip_rect(left_rect.intersect(outer_clip));
    let ui = &mut left;
    ui.spacing_mut().item_spacing.x = gap;
    w::toolbar_group(ui, |ui| {
        if full[10]
            && w::icon_button_enabled(ui, !is_first, icon::CARET_DOUBLE_LEFT, "first page")
                .clicked()
        {
            out.nav = Some(Nav::Offset(0));
        }
        if w::icon_button_enabled(ui, !is_first, icon::CARET_LEFT, "previous page").clicked() {
            out.nav = Some(Nav::Offset(prev));
        }
        if w::icon_button_enabled(ui, !is_last, icon::CARET_RIGHT, "next page").clicked() {
            out.nav = Some(Nav::Offset(last));
        }
        if full[10]
            && w::icon_button_enabled(ui, !is_last, icon::CARET_DOUBLE_RIGHT, "last page").clicked()
        {
            out.nav = Some(Nav::Last);
        }
    });
    // X6: append the next page instead of replacing this one (staged
    // edits must be submitted or reverted first: their rows stay put).
    let can_more = !is_last && t.pending.is_empty() && !t.running;
    let more_tip = if t.pending.is_empty() {
        "load the next rows below these (the grid keeps what is loaded)"
    } else {
        "submit or revert the staged edits first"
    };
    let more_r = if full[7] {
        w::icon_label_button(ui, can_more, icon::ARROW_LINE_DOWN, &more, more_tip)
    } else {
        w::icon_button_enabled(
            ui,
            can_more,
            icon::ARROW_LINE_DOWN,
            &format!("{more}: {more_tip}"),
        )
    };
    if more_r.clicked() {
        // Review #15: after a partial submit the loaded rows are not the
        // server's sequence any more; read again from the top.
        out.nav = Some(if t.paging_stale {
            Nav::Offset(0)
        } else {
            Nav::More(last)
        });
    }
    let range_r = ui.label(RichText::new(&range).monospace().color(p.text));
    let of_r = if full[11] {
        ui.label(RichText::new(&of).monospace().color(p.text_dim))
    } else {
        range_r.on_hover_text(format!("{range} {of}"))
    };
    if !precise {
        of_r.on_hover_text("more rows exist; the exact total is not counted yet");
        // X6: the planner's row estimate of the table, until counted.
        if let Some(e) = est.filter(|_| full[0]) {
            ui.label(RichText::new(e).size(FS_SMALL).color(p.text_faint))
                .on_hover_text("the catalog's row estimate (statistics), not a count");
        }
        if t.counting {
            ui.spinner();
        } else {
            let label = if full[2] {
                format!("{}  count", icon::HASH)
            } else {
                icon::HASH.to_owned()
            };
            if ui
                .add(egui::Button::new(RichText::new(label).size(FS_SMALL)))
                .on_hover_text("run select count(*) once and show the total")
                .clicked()
            {
                out.count = true;
            }
        }
    }
    if filtered {
        w::chip(
            ui,
            Some(icon::FUNNEL),
            if full[4] { &shown } else { "" },
            p.yolk_text,
            p.cell_modified,
        )
        .on_hover_text(&shown);
    }
    if sorted {
        w::chip(
            ui,
            Some(icon::SORT_ASCENDING),
            if full[3] { "sorted on this page" } else { "" },
            p.text_dim,
            p.surface2,
        )
        .on_hover_text("console results sort the loaded page in the app; Shift+click adds a key");
    }

    // Right: page n of m, rows per page, go to row.
    let mut right = left.new_child(
        egui::UiBuilder::new()
            .max_rect(right_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    right.set_clip_rect(right_rect.intersect(outer_clip));
    let ui = &mut right;
    ui.spacing_mut().item_spacing.x = gap;
    let mut size = page_size;
    let goto = |ui: &mut egui::Ui, text: &mut String, goto: &mut Option<usize>| {
        let r = ui.add(
            egui::TextEdit::singleline(text)
                .hint_text(w::hint("row #"))
                .desired_width(56.0)
                .font(TextStyle::Monospace),
        );
        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            *goto = text
                .trim()
                .replace(',', "")
                .parse::<usize>()
                .ok()
                .filter(|&n| n > 0);
        }
    };
    // The lists' scroll state, dropped with the result.
    let mut lists = egui_gc::Ids::default();
    let mut size_combo = |ui: &mut egui::Ui, size: &mut usize, salt: &str| {
        egui::ComboBox::from_id_salt(("page_size", salt, t.uid))
            .selected_text(RichText::new(size.to_string()).monospace())
            .width(64.0)
            .show_ui(ui, |ui| {
                lists.combo_popup(ui);
                for s in PAGE_SIZES {
                    ui.selectable_value(size, s, s.to_string());
                }
            })
            .response
            .on_hover_text("rows per page");
    };
    if full[8] {
        goto(ui, &mut t.goto_row, &mut out.goto);
        if full[6] {
            ui.label(RichText::new("go to").size(FS_SMALL).color(p.text_faint));
        }
    } else {
        // X11: narrow leaf: go to row (and rows per page) in a popup.
        let b = w::icon_button(ui, icon::DOTS_THREE_VERTICAL, "go to row · rows per page");
        egui::Popup::from_toggle_button_response(&b)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                egui::Grid::new(("pager_more", t.uid)).show(ui, |ui| {
                    ui.label(
                        RichText::new("go to row")
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                    goto(ui, &mut t.goto_row, &mut out.goto);
                    ui.end_row();
                    ui.label(
                        RichText::new("rows per page")
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                    size_combo(ui, &mut size, "popup");
                    ui.end_row();
                });
            });
    }
    w::vsep(ui);
    if full[9] {
        size_combo(ui, &mut size, "bar");
    }
    t.egui.take_from(&mut lists);
    if size != page_size {
        out.page_size = Some(size);
    }
    if full[5] && full[9] {
        ui.label(
            RichText::new("rows per page")
                .size(FS_SMALL)
                .color(p.text_faint),
        );
    }
    if let Some(x) = pages.filter(|_| full[1]) {
        w::vsep(ui);
        ui.label(RichText::new(x).size(FS_SMALL).color(p.text_dim));
    }
    out
}

// ------------------------------------------------------------ cell viewer

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum VTab {
    Text,
    /// W4b: JSON as an editable tree.
    Tree,
    Json,
    Hex,
    Image,
}

pub(super) struct CellViewer {
    pub row: usize,
    pub col: usize,
    pub tab: VTab,
    pub text: String,
    pub json: String,
    pub was_null: bool,
    pub type_name: String,
    pub kind: TypeKind,
    pub bytes: Vec<u8>,
    is_image: bool,
    texture: Option<Result<egui::TextureHandle, String>>,
    /// W4b: the JSON value behind the Tree tab (None = raw text invalid).
    pub tree: Option<serde_json::Value>,
    /// W4b: key being renamed in the tree, with its text.
    pub key_edit: Option<cell_editors::TreeEdit>,
    /// W4b: bytes asked for: upload a file / save to a file (app handles).
    pub want_upload: bool,
    pub want_download: bool,
    /// W4b: the bytes were replaced by an upload (Stage sends `text`).
    pub uploaded: bool,
    /// Not drawn yet: the editors' state of the last viewer is dropped first.
    pub fresh: bool,
}

/// The cell viewer's editors of result `uid`. Per result, not fixed: each
/// result tab keeps its own viewer open while another tab opens one, and a
/// shared id would hand one tab's undo history to the other. Dropped when
/// the viewer opens on another cell (`fresh`) and when the result closes.
/// The modal itself keeps one fixed id (its area state cannot be removed,
/// and only one is shown at a time).
pub(super) fn viewer_text_ids(uid: u64) -> [egui::Id; 2] {
    [
        egui::Id::unique(("cell_viewer_text", uid)),
        egui::Id::unique(("cell_viewer_json", uid)),
    ]
}

/// `\x89504e…` (bytea text output) → bytes; anything else → its UTF-8.
pub(super) fn value_bytes(v: &str, kind: TypeKind) -> Vec<u8> {
    if kind == TypeKind::Bytes
        && let Some(hex) = v.strip_prefix("\\x")
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        // Only pure ASCII hex is decoded, by byte pairs (S5b #72: text such
        // as `\\xaé` used to be sliced inside a char); anything else is
        // shown as its own UTF-8 below.
        let digit = |b: u8| char::from(b).to_digit(16);
        return hex
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .filter_map(|&[h, l]| Some((digit(h)? * 16 + digit(l)?) as u8))
            .collect();
    }
    v.as_bytes().to_vec()
}

/// Decode a cell's PNG / JPEG for the viewer, refusing it before the decode
/// when the bytes or the pixel count from the header are over the caps in
/// `dbreak_core::limits` (S5b #73: a small file can declare a huge image).
pub(super) fn decode_image(bytes: &[u8]) -> Result<image::DynamicImage, String> {
    use dbreak_core::limits::{MAX_IMAGE_BYTES, MAX_IMAGE_PIXELS};
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "Image is {} bytes, over the {} MB preview limit",
            bytes.len(),
            MAX_IMAGE_BYTES >> 20
        ));
    }
    let reader = || {
        image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|e| e.to_string())
    };
    let (w, h) = reader()?.into_dimensions().map_err(|e| e.to_string())?;
    let pixels = u64::from(w) * u64::from(h);
    if pixels > MAX_IMAGE_PIXELS {
        return Err(format!(
            "Image is {w} × {h} px, over the {} megapixel preview limit",
            MAX_IMAGE_PIXELS / 1_000_000
        ));
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(w);
    limits.max_image_height = Some(h);
    limits.max_alloc = Some(MAX_IMAGE_PIXELS * 8);
    let mut r = reader()?;
    r.limits(limits);
    r.decode().map_err(|e| e.to_string())
}

/// Classic hex dump: offset, 16 bytes, ASCII.
pub(super) fn hex_dump(bytes: &[u8], limit: usize) -> String {
    let mut out = String::new();
    for (i, chunk) in bytes.chunks(16).take(limit.div_ceil(16)).enumerate() {
        out.push_str(&format!("{:08x}  ", i * 16));
        for j in 0..16 {
            match chunk.get(j) {
                Some(b) => out.push_str(&format!("{b:02x} ")),
                None => out.push_str("   "),
            }
            if j == 7 {
                out.push(' ');
            }
        }
        out.push_str(" |");
        out.extend(chunk.iter().map(|&b| {
            if (0x20..0x7f).contains(&b) {
                b as char
            } else {
                '.'
            }
        }));
        out.push_str("|\n");
    }
    if bytes.len() > limit {
        out.push_str(&format!("… {} more bytes\n", bytes.len() - limit));
    }
    out
}

fn pretty_json(v: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(v).ok()?;
    serde_json::to_string_pretty(&parsed).ok()
}

impl CellViewer {
    pub fn new(row: usize, col: usize, value: Option<String>, column: &db::Column) -> Self {
        let was_null = value.is_none();
        let text = value.unwrap_or_default();
        let kind = column.kind;
        let bytes = value_bytes(&text, kind);
        let is_image = matches!(
            image::guess_format(&bytes),
            Ok(image::ImageFormat::Png | image::ImageFormat::Jpeg)
        );
        let json = pretty_json(&text);
        let tree: Option<serde_json::Value> = serde_json::from_str(&text).ok();
        let tab = if is_image {
            VTab::Image
        } else if kind == TypeKind::Bytes {
            VTab::Hex
        } else if kind == TypeKind::Json && tree.is_some() {
            VTab::Tree
        } else if json.is_some() && (kind == TypeKind::Json || text.starts_with(['{', '['])) {
            VTab::Json
        } else {
            VTab::Text
        };
        Self {
            row,
            col,
            tab,
            json: json.unwrap_or_else(|| text.clone()),
            text,
            was_null,
            type_name: column.type_name.clone(),
            kind,
            bytes,
            is_image,
            texture: None,
            tree: if kind == TypeKind::Json { tree } else { None },
            key_edit: None,
            want_upload: false,
            want_download: false,
            uploaded: false,
            fresh: true,
        }
    }
}

/// The popup; edits go through `set_cell` like grid edits (staged).
pub(super) fn viewer_window(ctx: &egui::Context, t: &mut ResultTab, editable: bool) {
    // The result tab and the Record panel may both ask in one frame.
    let frame = ctx.cumulative_frame_nr();
    if t.viewer_frame == frame + 1 {
        return;
    }
    t.viewer_frame = frame + 1;
    let p = crate::ui::tokens::pal_ctx(ctx);
    let Some(page) = &t.page else {
        t.viewer = None;
        return;
    };
    let Some(v) = &mut t.viewer else {
        return;
    };
    let [text_id, json_id] = viewer_text_ids(t.uid);
    if std::mem::take(&mut v.fresh) {
        // Undo history of this result's last viewer (a copy per undo point).
        editor::forget_text_edit(ctx, text_id);
        editor::forget_text_edit(ctx, json_id);
    }
    let Some(col) = page.columns.get(v.col) else {
        t.viewer = None;
        return;
    };
    let editable = editable && !t.pending.deleted.contains(&v.row);
    let title = format!(
        "{} · row {}",
        col.name,
        if v.row < page.rows.len() {
            with_commas(page.offset + v.row + 1)
        } else {
            "new".into()
        }
    );
    let open = true;
    let mut save: Option<Option<String>> = None;
    let mut close = false;
    let body_max = (ctx.content_rect().height() - 220.0).clamp(220.0, 460.0);
    let shown = crate::ui::dialog::modal(
        ctx,
        // One fixed id: one viewer is shown at a time, and egui keeps every
        // area id it has seen (the editors inside are per result).
        "cell_viewer",
        icon::ARROWS_OUT,
        &title,
        crate::ui::dialog::W_L,
        false,
        |ui| {
            ui.set_max_height(body_max + 60.0);
            ui.horizontal(|ui| {
                let is_json =
                    v.kind == TypeKind::Json || v.json.trim_start().starts_with(['{', '[']);
                let tabs = [
                    (VTab::Text, "Text", true),
                    (VTab::Tree, "Tree", is_json),
                    (VTab::Json, "JSON", true),
                    (VTab::Hex, "Hex", true),
                    (VTab::Image, "Image", v.is_image),
                ];
                for (tab, label, on) in tabs {
                    let r = ui.add_enabled(on, egui::Button::selectable(v.tab == tab, label));
                    let r = if on {
                        r
                    } else {
                        r.on_disabled_hover_text("the bytes are not a PNG or JPEG image")
                    };
                    if r.clicked() && v.tab != tab {
                        // W4b: keep the tree and the raw JSON in step.
                        if tab == VTab::Tree {
                            v.tree = serde_json::from_str(&v.json).ok();
                        }
                        if v.tab == VTab::Tree
                            && let Some(t) = &v.tree
                        {
                            v.json = serde_json::to_string_pretty(t).unwrap_or_default();
                        }
                        v.tab = tab;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} · {} bytes",
                            if v.type_name.is_empty() {
                                "?"
                            } else {
                                &v.type_name
                            },
                            with_commas(v.bytes.len())
                        ))
                        .monospace()
                        .size(FS_SMALL)
                        .color(p.text_faint),
                    );
                });
            });
            ui.separator();
            let body_h = body_max;
            match v.tab {
                VTab::Text => {
                    if v.was_null && v.text.is_empty() {
                        ui.label(RichText::new("NULL").italics().color(p.text_faint));
                    }
                    if v.kind == TypeKind::Date {
                        time_helper(ui, &mut v.text, editable);
                    }
                    editor::limit_undo(ui.ctx(), text_id, &v.text);
                    egui::ScrollArea::vertical()
                        .max_height(body_h)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut v.text)
                                    .id(text_id)
                                    .font(TextStyle::Monospace)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(10)
                                    .interactive(editable),
                            );
                        });
                }
                VTab::Json => {
                    let parsed = serde_json::from_str::<serde_json::Value>(&v.json);
                    ui.horizontal(|ui| match &parsed {
                        Ok(_) => {
                            ui.label(
                                RichText::new(format!("{}  valid JSON", icon::CHECK_CIRCLE))
                                    .color(p.success),
                            );
                        }
                        Err(e) => {
                            ui.label(
                                RichText::new(format!("{}  {e}", icon::WARNING_CIRCLE))
                                    .color(p.danger),
                            );
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(parsed.is_ok(), egui::Button::new("Format"))
                            .clicked()
                            && let Some(s) = pretty_json(&v.json)
                        {
                            v.json = s;
                        }
                        if ui
                            .add_enabled(parsed.is_ok(), egui::Button::new("Compact"))
                            .clicked()
                            && let Ok(val) = &parsed
                        {
                            v.json = val.to_string();
                        }
                    });
                    let font = TextStyle::Monospace.resolve(ui.style());
                    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| {
                        let mut job = json_highlight(text.as_str(), font.clone(), pal(ui));
                        job.wrap.max_width = wrap;
                        ui.fonts_mut(|f| f.layout_job(job))
                    };
                    editor::limit_undo(ui.ctx(), json_id, &v.json);
                    egui::ScrollArea::vertical()
                        .max_height(body_h - 30.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut v.json)
                                    .id(json_id)
                                    .code_editor()
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(10)
                                    .interactive(editable)
                                    .layouter(&mut layouter),
                            );
                        });
                }
                VTab::Tree => {
                    let mut changed = false;
                    match v.tree.as_mut() {
                        Some(root) => {
                            ui.label(
                                RichText::new(
                                    "click a value to edit it (JSON literals keep their type: 12, true, null, \"text\")",
                                )
                                .size(FS_SMALL)
                                .color(p.text_faint),
                            );
                            egui::ScrollArea::vertical()
                                .max_height(body_h - 20.0)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    changed = cell_editors::json_tree(
                                        ui,
                                        root,
                                        editable,
                                        &mut v.key_edit,
                                    );
                                });
                        }
                        None => {
                            ui.label(
                                RichText::new(format!(
                                    "{}  not valid JSON — fix it in the JSON tab first",
                                    icon::WARNING_CIRCLE
                                ))
                                .color(p.danger),
                            );
                        }
                    }
                    if changed && let Some(t) = &v.tree {
                        v.json = serde_json::to_string_pretty(t).unwrap_or_default();
                    }
                }
                VTab::Hex => {
                    if v.kind == TypeKind::Bytes {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} bytes · {}",
                                    with_commas(v.bytes.len()),
                                    crate::celledit::hex_head(&v.bytes, 8)
                                ))
                                .monospace()
                                .size(FS_SMALL)
                                .color(p.text_dim),
                            );
                            if v.uploaded {
                                w::chip(
                                    ui,
                                    None,
                                    "uploaded, not staged",
                                    p.yolk_text,
                                    p.cell_modified,
                                );
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .button(format!("{}  Download…", icon::DOWNLOAD_SIMPLE))
                                        .on_hover_text("save the bytes to a file")
                                        .clicked()
                                    {
                                        v.want_download = true;
                                    }
                                    if editable
                                        && ui
                                            .button(format!(
                                                "{}  Upload file…",
                                                icon::UPLOAD_SIMPLE
                                            ))
                                            .on_hover_text(
                                                "replace the value with a file's bytes (staged)",
                                            )
                                            .clicked()
                                    {
                                        v.want_upload = true;
                                    }
                                },
                            );
                        });
                    }
                    let dump = hex_dump(&v.bytes, 64 * 1024);
                    egui::ScrollArea::both().max_height(body_h).show(ui, |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(dump).monospace().size(FS_SMALL + 0.5))
                                .selectable(true),
                        );
                    });
                }
                VTab::Image => {
                    if v.texture.is_none() {
                        v.texture = Some(decode_image(&v.bytes).map(|img| {
                            // Over egui's texture limit (the GPU's,
                            // capped at MAX_TEXTURE_SIDE): show a
                            // downscaled copy.
                            let max = ui.ctx().input(|i| i.max_texture_side) as u32;
                            let img = if img.width() > max || img.height() > max {
                                img.thumbnail(max, max)
                            } else {
                                img
                            };
                            let img = img.into_rgba8();
                            let (w, h) = img.dimensions();
                            let ci = egui::ColorImage::from_rgba_unmultiplied(
                                [w as usize, h as usize],
                                img.as_raw(),
                            );
                            ui.ctx().load_texture(
                                format!("cell_img_{}_{}", v.row, v.col),
                                ci,
                                egui::TextureOptions::LINEAR,
                            )
                        }));
                    }
                    match v.texture.as_ref().expect("set") {
                        Ok(tex) => {
                            let size = tex.resolution_vec2();
                            ui.label(
                                RichText::new(format!("{} × {} px", size.x, size.y))
                                    .size(FS_SMALL)
                                    .color(p.text_faint),
                            );
                            let max = egui::vec2(ui.available_width(), (body_h - 30.0).min(420.0));
                            let scale = (max.x / size.x).min(max.y / size.y).min(4.0);
                            // vertical_centered keeps the footer visible;
                            // centered_and_justified would take all the room.
                            ui.vertical_centered(|ui| {
                                ui.add(
                                    egui::Image::from_texture(tex).fit_to_exact_size(size * scale),
                                );
                            });
                        }
                        Err(e) => {
                            ui.label(RichText::new(e).color(p.danger));
                        }
                    }
                }
            }
            ui.separator();
            crate::ui::dialog::footer(ui, |ui| {
                if editable {
                    let from_json = v.tab == VTab::Json;
                    let from_tree = v.tab == VTab::Tree;
                    // W4b: a JSON column only takes valid JSON.
                    let bad_json = v.kind == TypeKind::Json
                        && ((from_json
                            && serde_json::from_str::<serde_json::Value>(&v.json).is_err())
                            || (from_tree && v.tree.is_none()));
                    let r = crate::ui::dialog::primary(ui, "Stage change  ⌘↵", !bad_json, false);
                    let r = if bad_json {
                        r.on_disabled_hover_text("not valid JSON")
                    } else {
                        r.on_hover_text("stage the edit; Submit sends it (⌘↵)")
                    };
                    if (r.clicked() || crate::ui::dialog::command_enter(ui)) && !bad_json {
                        save = Some(Some(if from_tree {
                            v.tree.as_ref().map(|t| t.to_string()).unwrap_or_default()
                        } else if from_json {
                            v.json.clone()
                        } else {
                            v.text.clone()
                        }));
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        close = true;
                    }
                } else if crate::ui::dialog::primary(ui, "Done", true, false).clicked() {
                    close = true;
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if ui.button(format!("{}  Copy", icon::COPY)).clicked() {
                        let text = if v.tab == VTab::Tree {
                            v.tree.as_ref().map(|t| t.to_string()).unwrap_or_default()
                        } else if v.tab == VTab::Json {
                            v.json.clone()
                        } else {
                            v.text.clone()
                        };
                        ui.ctx().copy_text(text);
                    }
                    if editable {
                        if ui.button(format!("{}  Set NULL", icon::PROHIBIT)).clicked() {
                            save = Some(None);
                        }
                    } else {
                        ui.label(
                            RichText::new(format!("{}  read-only", icon::LOCK_SIMPLE))
                                .size(FS_SMALL)
                                .color(p.text_faint),
                        );
                    }
                });
            });
        },
    );
    if shown.cancel {
        close = true;
    }
    if let Some(value) = save {
        let (r, c) = (v.row, v.col);
        set_cell(t, r, c, value);
        close = true;
    }
    if !open || close {
        t.viewer = None;
        editor::forget_text_edit(ctx, text_id);
        editor::forget_text_edit(ctx, json_id);
    }
}

/// Small date-time helper under a time value: UTC / local / epoch, "now".
fn time_helper(ui: &mut egui::Ui, text: &mut String, editable: bool) {
    let p = pal(ui);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(icon::CALENDAR).color(p.accent_text));
        match view::parse_time(text).filter(|s| s.is_finite()) {
            Some(secs) if text.len() >= 10 => {
                let whole = secs.floor() as i64;
                let nanos = ((secs - secs.floor()) * 1e9) as u32;
                if let Some(utc) = chrono::DateTime::<chrono::Utc>::from_timestamp(whole, nanos) {
                    let local = utc.with_timezone(&chrono::Local);
                    let item = |ui: &mut egui::Ui, k: &str, v: String| {
                        ui.label(RichText::new(k).size(FS_SMALL).color(p.text_faint));
                        ui.label(RichText::new(v).monospace().size(FS_SMALL).color(p.text));
                    };
                    item(ui, "UTC", utc.format("%Y-%m-%d %H:%M:%S%.3f").to_string());
                    item(
                        ui,
                        "local",
                        local.format("%a %d %b %Y %H:%M:%S %:z").to_string(),
                    );
                    item(ui, "epoch", whole.to_string());
                }
            }
            _ => {
                ui.label(
                    RichText::new("not a full date-time")
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
            }
        }
        if editable && ui.small_button("now").clicked() {
            *text = chrono::Local::now()
                .format("%Y-%m-%d %H:%M:%S%.6f%:z")
                .to_string();
        }
    });
}

/// Minimal JSON colouring: keys, strings, numbers, literals.
fn json_highlight(text: &str, font: egui::FontId, p: &Palette) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let mut job = LayoutJob::default();
    let fmt = |c: Color32| TextFormat::simple(font.clone(), c);
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let color = match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i = (i + 1).min(b.len());
                // A key is a string followed by ':'.
                let rest = text[i..].trim_start();
                if rest.starts_with(':') {
                    p.syntax.keyword
                } else {
                    p.syntax.string
                }
            }
            b'-' | b'0'..=b'9' => {
                while i < b.len()
                    && (b[i].is_ascii_digit() || matches!(b[i], b'.' | b'e' | b'E' | b'-' | b'+'))
                {
                    i += 1;
                }
                p.syntax.number
            }
            b't' | b'f' | b'n'
                if text[i..].starts_with("true")
                    || text[i..].starts_with("false")
                    || text[i..].starts_with("null") =>
            {
                while i < b.len() && b[i].is_ascii_alphabetic() {
                    i += 1;
                }
                p.syntax.number
            }
            _ => {
                // Advance one whole char.
                i += text[i..].chars().next().map(char::len_utf8).unwrap_or(1);
                p.text
            }
        };
        job.append(&text[start..i], 0.0, fmt(color));
    }
    job
}

// ------------------------------------------------------------ record form

/// One row as `column | value`, editable: the Record view and the
/// Record panel. Long text wraps, JSON is pretty-printed.
pub(super) fn record_form(
    ui: &mut egui::Ui,
    t: &mut ResultTab,
    row: usize,
    editable: bool,
    salt: &str,
) {
    let p = pal(ui);
    let Some(page) = &t.page else {
        return;
    };
    let hidden = t.hidden_col();
    let n_db = page.rows.len();
    let is_deleted = t.pending.deleted.contains(&row);
    let editable = editable && !is_deleted;
    let mut commit: Option<(usize, Option<String>)> = None;
    let mut start: Option<usize> = None;
    let mut viewer: Option<usize> = None;
    let mut cancel = false;
    let cols: Vec<usize> = (0..page.columns.len())
        .filter(|&c| Some(c) != hidden)
        .collect();
    let values: Vec<Option<String>> = cols
        .iter()
        .map(|&c| cell_value(t, page, row, c).map(std::borrow::Cow::into_owned))
        .collect();
    egui::Grid::new(("record", salt, t.uid))
        .num_columns(2)
        .striped(true)
        .spacing([S3, S2])
        .min_col_width(120.0)
        .show(ui, |ui| {
            for (i, &c) in cols.iter().enumerate() {
                let col = &page.columns[c];
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(RichText::new(&col.name).family(semibold()).color(p.text));
                    ui.label(
                        RichText::new(&col.type_name)
                            .monospace()
                            .size(FS_SMALL - 0.5)
                            .color(p.text_faint),
                    );
                });
                let modified = t.pending.cells.contains_key(&(row, c)) || row >= n_db;
                if let Some(e) = t.record_edit.as_mut()
                    && e.row == row
                    && e.col == c
                {
                    let lines = e.buf.lines().count().clamp(1, 12);
                    let r = ui.add(
                        egui::TextEdit::multiline(&mut e.buf)
                            .font(TextStyle::Monospace)
                            .desired_width(ui.available_width().max(200.0))
                            .desired_rows(lines),
                    );
                    if e.fresh {
                        r.request_focus();
                        e.fresh = false;
                    }
                    if ui.input(|i| i.key_pressed(Key::Escape)) {
                        cancel = true;
                    } else if r.lost_focus() {
                        commit = Some((c, e.value()));
                    }
                } else {
                    let v = values[i].as_deref();
                    let text = match v {
                        None => RichText::new("NULL").italics().color(p.text_faint),
                        Some(DEFAULT_TEXT) => {
                            RichText::new("default").italics().color(p.accent_text)
                        }
                        Some(s) => {
                            let shown = if col.kind == TypeKind::Json {
                                pretty_json(s).unwrap_or_else(|| s.to_owned())
                            } else {
                                s.chars().take(4000).collect()
                            };
                            let mut rt = RichText::new(shown).color(p.text);
                            if col.type_name != "text" || s.starts_with(['{', '[']) {
                                rt = rt.monospace();
                            }
                            if is_deleted {
                                rt = rt.strikethrough();
                            }
                            rt
                        }
                    };
                    let frame = egui::Frame::new()
                        .fill(if modified {
                            p.cell_modified
                        } else {
                            Color32::TRANSPARENT
                        })
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(S1 as i8, 2));
                    let r = frame
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width().max(200.0));
                            ui.add(egui::Label::new(text).wrap())
                        })
                        .response
                        .interact(Sense::click());
                    if r.double_clicked() {
                        if editable {
                            start = Some(c);
                        } else {
                            viewer = Some(c);
                        }
                    }
                    r.context_menu(|ui| {
                        if ui
                            .button(format!("{}  Open in viewer", icon::ARROWS_OUT))
                            .clicked()
                        {
                            viewer = Some(c);
                            ui.close();
                        }
                        if editable {
                            if ui
                                .button(format!("{}  Edit", icon::PENCIL_SIMPLE))
                                .clicked()
                            {
                                start = Some(c);
                                ui.close();
                            }
                            if ui.button(format!("{}  Set NULL", icon::PROHIBIT)).clicked() {
                                commit = Some((c, None));
                                ui.close();
                            }
                        }
                        if ui.button(format!("{}  Copy value", icon::COPY)).clicked() {
                            ui.ctx().copy_text(v.unwrap_or("").to_owned());
                            ui.close();
                        }
                    });
                }
                ui.end_row();
            }
        });
    if cancel {
        t.record_edit = None;
    }
    if let Some((c, v)) = commit {
        t.record_edit = None;
        set_cell(t, row, c, v);
    }
    if let Some(c) = start {
        let cur = t
            .page
            .as_ref()
            .and_then(|pg| cell_value(t, pg, row, c).map(std::borrow::Cow::into_owned));
        let orig_null = cur.is_none();
        let orig_word = cur.as_deref() == Some(NULL_TEXT);
        let buf = match cur {
            Some(s)
                if t.page
                    .as_ref()
                    .is_some_and(|pg| pg.columns[c].kind == TypeKind::Json) =>
            {
                pretty_json(&s).unwrap_or(s)
            }
            Some(s) => s,
            None => String::new(),
        };
        t.record_edit = Some(Editing {
            row,
            col: c,
            buf,
            fresh: true,
            orig_null,
            orig_word,
            kind: crate::celledit::EditorKind::Text,
            cal: None,
            popup: None,
        });
    }
    if let Some(c) = viewer {
        grid::open_viewer(t, row, c);
    }
}

/// Header above a record: "row N of M" with prev / next.
pub(super) fn record_nav(ui: &mut egui::Ui, t: &mut ResultTab, view: &[usize]) -> Option<usize> {
    let p = pal(ui);
    let row = t
        .selected
        .map(|(r, _)| r)
        .or_else(|| view.first().copied())?;
    let pos = view.iter().position(|&r| r == row).unwrap_or(0);
    let page = t.page.as_ref()?;
    let mut go: Option<usize> = None;
    ui.horizontal(|ui| {
        if w::icon_button_enabled(ui, pos > 0, icon::CARET_UP, "previous row").clicked() {
            go = Some(view[pos - 1]);
        }
        if w::icon_button_enabled(ui, pos + 1 < view.len(), icon::CARET_DOWN, "next row").clicked()
        {
            go = Some(view[pos + 1]);
        }
        let label = if row < page.rows.len() {
            format!("row {}", with_commas(page.offset + row + 1))
        } else {
            "new row".to_owned()
        };
        ui.label(RichText::new(label).family(semibold()).color(p.text));
        ui.label(
            RichText::new(format!("{} of {} on this page", pos + 1, view.len()))
                .size(FS_SMALL)
                .color(p.text_faint),
        );
    });
    if let Some(r) = go {
        let c = t.selected.map(|(_, c)| c).unwrap_or(0);
        t.selected = Some((r, c));
        t.sel_end = None;
        t.scroll_to = Some(r);
        return Some(r);
    }
    Some(row)
}

impl DBreakApp {
    /// The Record dock tab: the focused result's selected row, vertically,
    /// editable like the grid (edits are staged in that result).
    pub(super) fn record_panel(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let found = self
            .focus_result
            .and_then(|u| self.find_result(u))
            .filter(|&(ci, ti)| self.consoles[ci].tabs[ti].page.is_some());
        let Some((ci, ti)) = found else {
            w::empty_state(
                ui,
                icon::SIDEBAR_SIMPLE,
                "No row selected",
                "Click a row in a result to see it here, one column per line.",
                &[],
            );
            return;
        };
        let t = &mut self.consoles[ci].tabs[ti];
        let editable = t.editable();
        let view_rows = grid::display_rows(t, t.server_order().is_none());
        egui::Frame::new()
            .inner_margin(Margin::same(S2 as i8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::TABLE).color(p.accent_text));
                    ui.label(RichText::new(&t.title).family(semibold()).color(p.text));
                    if !editable {
                        w::chip(
                            ui,
                            Some(icon::LOCK_SIMPLE),
                            "read-only",
                            p.text_dim,
                            p.surface2,
                        );
                    }
                });
                let Some(row) = record_nav(ui, t, &view_rows) else {
                    return;
                };
                ui.add_space(S1);
                t.scroll_area(ui, ("record_panel", t.uid), |ui, t| {
                    record_form(ui, t, row, editable, "panel");
                });
            });
        if t.viewer.is_some() {
            viewer_window(ui.ctx(), t, editable);
        }
    }
}

// -------------------------------------------------------------- filter row

/// X1: re-parse every filter-row cell into chips. Cells that do not parse
/// keep their text, contribute no chip and get an error. Returns whether
/// the chips changed.
pub(super) fn apply_row_filters(t: &mut ResultTab, regex_ok: bool) -> bool {
    let before = t.chips.clone();
    let cols: BTreeSet<String> = t
        .row_text
        .keys()
        .chain(t.row_chips.keys())
        .cloned()
        .collect();
    t.row_errs.clear();
    for col in cols {
        let text = t.row_text.get(&col).cloned().unwrap_or_default();
        match view::parse_cell(&col, &text, regex_ok) {
            Ok(chips) => t.set_row_filter(&col, text, chips),
            Err(e) => {
                t.row_errs.insert(col.clone(), e.to_string());
                t.set_row_filter(&col, text, Vec::new());
            }
        }
    }
    t.chips != before
}

/// X1: the value picker of one column (funnel in the filter row).
pub(super) struct ValuePick {
    pub col: String,
    pub at: egui::Pos2,
    pub search: String,
    /// Distinct values with counts, most common first (`None` = loading).
    pub items: Option<Vec<(Option<String>, i64)>>,
    pub error: Option<String>,
    pub chosen: BTreeSet<Option<String>>,
    /// Counted on the loaded page (console results), not the whole table.
    pub from_page: bool,
    /// Frames since it opened (the opening click must not close it).
    pub age: u32,
    /// X6: key of the distinct-values cache (source + query) this picker
    /// fills when its rows arrive; `cached` = served from the cache.
    pub cache_key: Option<String>,
    pub cached: bool,
}

impl ValuePick {
    /// A picker for `col`, pre-selecting what the cell's `text` selects.
    pub(super) fn new(col: String, at: egui::Pos2, text: &str, from_page: bool) -> Self {
        let mut chosen = BTreeSet::new();
        for c in view::parse_cell(&col, text, true).unwrap_or_default() {
            match c.op {
                Op::IsNull => {
                    chosen.insert(None);
                }
                Op::Eq => {
                    chosen.insert(Some(c.value));
                }
                Op::In => chosen.extend(c.value.split(',').map(|v| Some(v.trim().to_owned()))),
                _ => {}
            }
        }
        Self {
            col,
            at,
            search: String::new(),
            items: None,
            error: None,
            chosen,
            from_page,
            age: 0,
            cache_key: None,
            cached: false,
        }
    }

    /// The filter-row text for the chosen values: one value is matched
    /// exactly, several become a list, NULL alone is `null`.
    pub(super) fn cell_text(&self) -> String {
        let values: Vec<&str> = self.chosen.iter().flatten().map(String::as_str).collect();
        match values.as_slice() {
            [] if self.chosen.contains(&None) => "null".into(),
            [] => String::new(),
            [one] => format!("\"{one}\""),
            many => many.join(","),
        }
    }
}

/// Distinct values of `col` with counts, from the page rows.
pub(super) fn page_value_counts(page: &Page, col: &str) -> Vec<(Option<String>, i64)> {
    let Some(c) = page.columns.iter().position(|x| x.name == col) else {
        return Vec::new();
    };
    let mut counts: HashMap<Option<String>, i64> = HashMap::new();
    for row in &page.rows {
        *counts
            .entry(row.get(c).map(std::borrow::Cow::into_owned))
            .or_default() += 1;
    }
    let mut v: Vec<(Option<String>, i64)> = counts.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.truncate(200);
    v
}

/// Distinct values of `col` with counts over the whole table, under the
/// other active filters (the column's own filter-row chips are left out).
pub(super) fn value_pick_sql(t: &ResultTab, d: &dyn db::Dialect, col: &str) -> Option<String> {
    let Source::Table {
        schema,
        name,
        filter,
        from_console: false,
        ..
    } = &t.source
    else {
        return None;
    };
    let own: Vec<&Chip> = t
        .row_chips
        .get(col)
        .map(|v| v.iter().collect())
        .unwrap_or_default();
    let chips: Vec<Chip> = t
        .chips
        .iter()
        .filter(|c| !own.contains(c))
        .cloned()
        .collect();
    let w = view::where_clause_in(d, filter, &chips);
    let c = d.quote_ident(col);
    Some(format!(
        "select {c} as v, count(*) as n from {}.{} t{} group by {c} order by n desc limit 200",
        d.quote_ident(schema),
        d.quote_ident(name),
        if w.is_empty() {
            String::new()
        } else {
            format!(" where {w}")
        }
    ))
}

/// Draw the value picker. Returns `(column, cell text)` when applied.
pub(super) fn value_pick_popup(ctx: &egui::Context, t: &mut ResultTab) -> Option<(String, String)> {
    let vp = t.value_pick.as_mut()?;
    vp.age = vp.age.saturating_add(1);
    let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
    let mut apply = None;
    // One fixed id: one picker is open at a time (an area id per result
    // stayed in egui's memory for good).
    let area = egui::Area::new(egui::Id::unique("value_pick"))
        .order(egui::Order::Foreground)
        .fixed_pos(vp.at + egui::vec2(-200.0, 4.0))
        .constrain(true)
        .fade_in(false)
        .show(ctx, |ui| {
            let p = pal(ui);
            egui::Frame::popup(ui.style())
                .inner_margin(Margin::same(S2 as i8))
                .show(ui, |ui| {
                    ui.set_width(280.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(icon::FUNNEL_SIMPLE).color(p.accent_text));
                        ui.label(RichText::new(&vp.col).family(semibold()).color(p.text));
                        ui.label(
                            RichText::new(if vp.from_page {
                                "on this page"
                            } else if vp.cached {
                                "whole table · cached"
                            } else {
                                "whole table"
                            })
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
                    });
                    ui.add_space(S1);
                    let s = ui.add(
                        egui::TextEdit::singleline(&mut vp.search)
                            .hint_text(w::hint("search values"))
                            .desired_width(264.0),
                    );
                    if vp.age == 2 {
                        s.request_focus();
                    }
                    ui.add_space(S1);
                    match (&vp.items, &vp.error) {
                        (_, Some(e)) => {
                            ui.label(RichText::new(e).color(p.danger));
                        }
                        (None, _) => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new("counting…").color(p.text_dim));
                            });
                        }
                        (Some(items), _) => {
                            let needle = vp.search.to_lowercase();
                            egui::ScrollArea::vertical()
                                .max_height(260.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    for (v, n) in items.iter().filter(|(v, _)| {
                                        needle.is_empty()
                                            || v.as_deref()
                                                .unwrap_or("null")
                                                .to_lowercase()
                                                .contains(&needle)
                                    }) {
                                        ui.horizontal(|ui| {
                                            let mut on = vp.chosen.contains(v);
                                            let label = match v {
                                                Some(s) => {
                                                    RichText::new(s).monospace().color(p.text)
                                                }
                                                None => RichText::new("NULL")
                                                    .italics()
                                                    .color(p.text_faint),
                                            };
                                            if ui.checkbox(&mut on, label).changed() {
                                                if on {
                                                    vp.chosen.insert(v.clone());
                                                } else {
                                                    vp.chosen.remove(v);
                                                }
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(n.to_string())
                                                            .monospace()
                                                            .size(FS_SMALL)
                                                            .color(p.text_faint),
                                                    );
                                                },
                                            );
                                        });
                                    }
                                });
                        }
                    }
                    ui.add_space(S1);
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Clear").clicked() {
                            vp.chosen.clear();
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let n = vp.chosen.len();
                            if crate::ui::dialog::primary(ui, &format!("Apply ({n})"), true, false)
                                .clicked()
                                || ui.input(|i| i.key_pressed(Key::Enter))
                            {
                                apply = Some((vp.col.clone(), vp.cell_text()));
                            }
                            if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                                close = true;
                            }
                        });
                    });
                });
        });
    let outside = ctx.input(|i| {
        i.pointer.any_pressed()
            && i.pointer
                .interact_pos()
                .is_some_and(|at| !area.response.rect.contains(at))
    });
    if outside && vp.age > 2 {
        close = true;
    }
    if apply.is_some() || close {
        t.value_pick = None;
    }
    apply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_pick_round_trips_the_cell_text() {
        let at = egui::Pos2::ZERO;
        let p = ValuePick::new("status".into(), at, "paid,shipped", false);
        assert_eq!(p.chosen.len(), 2);
        assert_eq!(p.cell_text(), "paid,shipped");
        let one = ValuePick::new("status".into(), at, "=paid", false);
        assert_eq!(one.cell_text(), "\"paid\"");
        let null = ValuePick::new("status".into(), at, "null", false);
        assert_eq!(null.cell_text(), "null");
        assert_eq!(
            ValuePick::new("status".into(), at, ">3", false).cell_text(),
            ""
        );
    }

    #[test]
    fn bytea_text_output_decodes_to_bytes() {
        assert_eq!(
            value_bytes("\\x89504e47", TypeKind::Bytes),
            vec![0x89, 0x50, 0x4e, 0x47]
        );
        assert_eq!(value_bytes("\\x89", TypeKind::Text), b"\\x89".to_vec());
    }

    #[test]
    fn bytea_text_with_multibyte_chars_does_not_panic() {
        let v = "\\xaé";
        assert_eq!(value_bytes(v, TypeKind::Bytes), v.as_bytes().to_vec());
        assert_eq!(value_bytes("\\x0", TypeKind::Bytes), Vec::<u8>::new());
    }

    #[test]
    fn image_declaring_huge_dimensions_is_refused_before_decoding() {
        // A minimal PNG header (signature + IHDR) declaring 60000 x 60000 px.
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = b"IHDR".to_vec();
        ihdr.extend_from_slice(&60_000u32.to_be_bytes());
        ihdr.extend_from_slice(&60_000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        // IHDR, then an empty IDAT and IEND: the header is read up to the
        // first image data chunk.
        for (len, chunk) in [(13u32, ihdr), (0, b"IDAT".to_vec()), (0, b"IEND".to_vec())] {
            png.extend_from_slice(&len.to_be_bytes());
            png.extend_from_slice(&chunk);
            png.extend_from_slice(&crc32(&chunk).to_be_bytes());
        }
        let t = std::time::Instant::now();
        let e = decode_image(&png).unwrap_err();
        assert!(e.contains("megapixel"), "{e}");
        assert!(t.elapsed().as_secs() < 1);
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    (c >> 1) ^ 0xedb8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    #[test]
    fn hex_dump_shows_offset_bytes_and_ascii() {
        let d = hex_dump(b"PNG\x00", 64);
        assert_eq!(
            d,
            "00000000  50 4e 47 00                                       |PNG.|\n"
        );
        assert!(hex_dump(&[0u8; 40], 16).ends_with("… 24 more bytes\n"));
    }

    #[test]
    fn where_placeholder_uses_a_real_column() {
        let names: Vec<String> = ["review_id", "stars", "body"].map(String::from).to_vec();
        assert_eq!(where_placeholder(&names, None, None), "review_id = …");
        let pk = vec!["stars".to_owned()];
        assert_eq!(where_placeholder(&names, Some(&pk), None), "stars = …");
        // A primary key the page does not have falls back to the first column.
        let gone = vec!["id".to_owned()];
        assert_eq!(
            where_placeholder(&names, Some(&gone), None),
            "review_id = …"
        );
        // The hidden row-id column is never suggested.
        let ctid: Vec<String> = ["ctid", "a"].map(String::from).to_vec();
        assert_eq!(where_placeholder(&ctid, None, Some(0)), "a = …");
        assert_eq!(where_placeholder(&[], None, None), "…");
    }
}

#[cfg(test)]
mod pager_fit_tests {
    use super::{Part, pager_fit};

    fn parts() -> Vec<Part> {
        vec![
            Part {
                full: 90.0,
                reduced: 0.0,
            }, // estimate
            Part {
                full: 70.0,
                reduced: 0.0,
            }, // page n of m
            Part {
                full: 60.0,
                reduced: 30.0,
            }, // count label
            Part {
                full: 120.0,
                reduced: 30.0,
            }, // Fetch more label
        ]
    }

    #[test]
    fn everything_in_full_when_it_fits() {
        assert_eq!(pager_fit(1000.0, 400.0, &parts()), vec![true; 4]);
    }

    #[test]
    fn the_estimate_goes_first_then_the_page_then_the_count_label() {
        // 400 + 340 = 740 wanted.
        assert_eq!(
            pager_fit(700.0, 400.0, &parts()),
            vec![false, true, true, true]
        );
        assert_eq!(
            pager_fit(600.0, 400.0, &parts()),
            vec![false, false, true, true]
        );
        assert_eq!(
            pager_fit(560.0, 400.0, &parts()),
            vec![false, false, false, true]
        );
        assert_eq!(
            pager_fit(500.0, 400.0, &parts()),
            vec![false, false, false, false]
        );
    }

    #[test]
    fn reduced_widths_never_exceed_the_space_when_it_can_fit() {
        let ps = parts();
        // Everything reduced = 400 + 60: from there on it always fits.
        for avail in (460..800).step_by(7) {
            let avail = avail as f32;
            let full = pager_fit(avail, 400.0, &ps);
            let used: f32 = 400.0
                + ps.iter()
                    .zip(&full)
                    .map(|(x, f)| if *f { x.full } else { x.reduced })
                    .sum::<f32>();
            assert!(used <= avail, "{avail}: {used}");
        }
    }
}
