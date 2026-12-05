//! W1b tool window (the bottom dock zone): `Results` of the active console
//! with its own tab strip, `Problems` (linter findings of the active
//! console) and the `Terminal` placeholder (the built-in terminal is W2).

use egui::{Margin, RichText, Sense};

use super::*;
use crate::lint::Finding;

/// One linter finding in a console's text.
pub(super) struct Problem {
    /// 1-based line of the statement's first character.
    pub line: usize,
    /// Byte offset of the statement's first character.
    pub at: usize,
    pub finding: Finding,
    /// First line of the statement, for the list.
    pub head: String,
}

impl DBreakApp {
    /// Indices of console `ci`'s results that show in `Results` (not tables
    /// opened from the explorer, which are editor tabs).
    pub(super) fn console_result_indices(&self, ci: usize) -> Vec<usize> {
        self.consoles[ci]
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.in_editor_area())
            .map(|(i, _)| i)
            .collect()
    }

    /// The `Results` view: a strip of the active console's results, then
    /// the one in front (grid, plan, DDL, error).
    pub(super) fn results_panel(&mut self, ui: &mut egui::Ui) {
        let ci = self.active;
        let p = pal(ui);
        let idx = self.console_result_indices(ci);
        let Some(&last) = idx.last() else {
            w::empty_state(
                ui,
                icon::ROWS,
                "No results yet",
                "Run a statement in this console. Tables from the explorer open above.",
                &[("⌘↵", "run at caret"), ("⌘J", "hide this pane")],
            );
            return;
        };
        let c = &self.consoles[ci];
        let cur = c
            .results_uid
            .and_then(|u| idx.iter().copied().find(|&i| c.tabs[i].uid == u))
            .unwrap_or(last);
        let mut pick: Option<usize> = None;
        let mut close: Option<usize> = None;
        egui::Frame::new()
            .fill(p.surface)
            .inner_margin(Margin::symmetric(S1 as i8, 2))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::horizontal()
                    .id_salt(("results_strip", c.uid))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for &i in &idx {
                                let t = &c.tabs[i];
                                let on = i == cur;
                                let text = RichText::new(shell::result_title(t))
                                    .size(12.5)
                                    .color(if on { p.text } else { p.text_dim });
                                let r = ui
                                    .add(egui::Button::selectable(on, text))
                                    .on_hover_text(t.sql.lines().next().unwrap_or(""));
                                if r.clicked() {
                                    pick = Some(i);
                                }
                                if r.middle_clicked() {
                                    close = Some(i);
                                }
                                if on
                                    && ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(icon::X)
                                                    .size(11.0)
                                                    .color(p.text_faint),
                                            )
                                            .frame(false),
                                        )
                                        .on_hover_text("close this result (⌘W)")
                                        .clicked()
                                {
                                    close = Some(i);
                                }
                                ui.add_space(S1);
                            }
                        });
                    });
            });
        let before = ui.cursor().top();
        self.result_view(ui, cur);
        let hit = ui.ui_contains_pointer()
            && ui.input(|i| i.pointer.any_pressed())
            && ui.input(|i| i.pointer.interact_pos().is_some_and(|p| p.y > before));
        let c = &mut self.consoles[ci];
        if let Some(i) = pick.or(hit.then_some(cur))
            && let Some(t) = c.tabs.get(i)
        {
            let uid = t.uid;
            c.active_tab = i;
            c.results_uid = Some(uid);
            c.shown_uid = Some(uid);
            self.focus_result = Some(uid);
        }
        if let Some(i) = close {
            self.close_result(ci, i);
        }
    }

    /// Linter findings of console `ci`, statement by statement.
    pub(super) fn problems(&self, ci: usize) -> Vec<Problem> {
        let text = &self.consoles[ci].editor;
        let mut out = Vec::new();
        for st in sql::split(text) {
            let findings = self.lint_statements(ci, std::slice::from_ref(&st));
            if findings.is_empty() {
                continue;
            }
            let lead = st.text.len() - st.text.trim_start().len();
            let at = (st.range.start + lead).min(text.len());
            let line = text[..at].matches('\n').count() + 1;
            let head: String = st
                .text
                .trim_start()
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(80)
                .collect();
            for finding in findings {
                out.push(Problem {
                    line,
                    at,
                    finding,
                    head: head.clone(),
                });
            }
        }
        out
    }

    /// Findings in the active console (the `Problems` tab title, status bar).
    pub(super) fn problem_count(&self) -> usize {
        self.problems(self.active).len()
    }

    /// The `Problems` tab: click a finding to put the caret on its statement.
    pub(super) fn problems_view(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let ci = self.active;
        let list = self.problems(ci);
        if list.is_empty() {
            w::empty_state(
                ui,
                icon::CHECK_CIRCLE,
                "No problems",
                "The linter checks every statement of the active console as you type.",
                &[],
            );
            return;
        }
        let mut jump: Option<usize> = None;
        egui::ScrollArea::vertical()
            .id_salt("problems")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::same(S2 as i8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} in {}",
                                if list.len() == 1 {
                                    "1 problem".to_owned()
                                } else {
                                    format!("{} problems", list.len())
                                },
                                self.consoles[ci].name
                            ))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
                        ui.add_space(S1);
                        for pr in &list {
                            let (glyph, col) = if pr.finding.always_ask() {
                                (icon::WARNING_CIRCLE, p.danger)
                            } else {
                                (icon::WARNING, p.yolk_text)
                            };
                            let r = ui
                                .horizontal(|ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(RichText::new(glyph).color(col));
                                    ui.label(
                                        RichText::new(format!("Ln {}", pr.line))
                                            .monospace()
                                            .color(p.text_faint),
                                    );
                                    ui.label(RichText::new(&pr.finding.message).color(p.text));
                                    ui.label(
                                        RichText::new(&pr.head)
                                            .monospace()
                                            .size(FS_SMALL)
                                            .color(p.text_dim),
                                    );
                                })
                                .response
                                .interact(Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("go to the statement");
                            if r.clicked() {
                                jump = Some(pr.at);
                            }
                        }
                    });
            });
        if let Some(at) = jump {
            self.caret_to(ci, at);
        }
    }

    /// Put console `ci`'s caret at byte `at` and focus its editor.
    pub(super) fn caret_to(&mut self, ci: usize, at: usize) {
        let c = &mut self.consoles[ci];
        let at = at.min(c.editor.len());
        c.cursor = Some(at..at);
        let uid = c.uid;
        let chars = c.editor[..at].chars().count();
        let editor_id = egui::Id::unique(("console_editor", uid));
        let mut state =
            egui::text_edit::TextEditState::load(&self.ctx, editor_id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(chars),
            )));
        state.store(&self.ctx, editor_id);
        self.ctx.memory_mut(|m| m.request_focus(editor_id));
        self.active = ci;
        self.focus_console = Some(uid);
    }

    /// The `Terminal` tab until the built-in terminal lands (W2): the
    /// existing "Open terminal here" in an external app.
    pub(super) fn terminal_placeholder(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let mut open = false;
        let mut copy = false;
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.5 - 70.0).max(S3));
            ui.label(RichText::new(icon::TERMINAL).size(34.0).color(p.text_faint));
            ui.add_space(S2);
            ui.label(
                RichText::new("The built-in terminal comes next (W2)")
                    .size(14.0)
                    .color(p.text_dim),
            );
            ui.label(
                RichText::new(
                    "Until then, open your terminal app with this data source's \
                     environment (no password).",
                )
                .size(FS_SMALL)
                .color(p.text_faint),
            );
            ui.add_space(S2);
            let can = self.csrc(self.active).is_some();
            ui.horizontal(|ui| {
                // Centre the two buttons.
                ui.add_space((ui.available_width() - 330.0).max(0.0) / 2.0);
                if w::icon_label_button(
                    ui,
                    can,
                    icon::TERMINAL_WINDOW,
                    "Open terminal here",
                    "a terminal with this console's data source environment",
                )
                .clicked()
                {
                    open = true;
                }
                if w::icon_label_button(
                    ui,
                    can,
                    icon::COPY,
                    "Copy connection command",
                    "psql / mysql / sqlite3 for this data source",
                )
                .clicked()
                {
                    copy = true;
                }
            });
        });
        if open {
            self.open_terminal();
        }
        if copy {
            let ctx = ui.ctx().clone();
            self.copy_connection_command(&ctx);
        }
    }
}
