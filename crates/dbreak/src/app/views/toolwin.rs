//! W1b tool window (the bottom dock zone): `Results` of the active console
//! with its own tab strip, `Problems` (linter findings of the active
//! console). The `Terminal` tab is `termview.rs` (W2a).

use std::hash::{Hash, Hasher};
use std::rc::Rc;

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
            let run = crate::keymap::label(ui.ctx(), crate::keymap::Cmd::Run);
            let hide = crate::keymap::label(ui.ctx(), crate::keymap::Cmd::ToggleToolWindow);
            w::empty_state(
                ui,
                icon::ROWS,
                "No results yet",
                "Run a statement in this console. Tables from the explorer open above.",
                &[(&run, "run at caret"), (&hide, "hide this pane")],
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
        let mut pin: Option<usize> = None;
        let mut strip = None;
        egui::Frame::new()
            .fill(p.surface)
            .inner_margin(Margin::symmetric(S1 as i8, 2))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                strip = Some(
                    egui::ScrollArea::horizontal()
                        .id_salt(("results_strip", c.uid))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                for &i in &idx {
                                    let t = &c.tabs[i];
                                    let on = i == cur;
                                    let title = if t.pinned {
                                        format!("{} {}", icon::PUSH_PIN, shell::result_title(t))
                                    } else {
                                        shell::result_title(t)
                                    };
                                    let text = RichText::new(title).size(12.5).color(if on {
                                        p.text
                                    } else {
                                        p.text_dim
                                    });
                                    let r = ui
                                        .add(egui::Button::selectable(on, text))
                                        .on_hover_text(t.sql.lines().next().unwrap_or(""));
                                    if r.clicked() {
                                        pick = Some(i);
                                    }
                                    r.context_menu(|ui| {
                                        let label = if t.pinned {
                                            "Unpin result"
                                        } else {
                                            "Pin result"
                                        };
                                        if ui
                                            .button(format!("{}  {label}", icon::PUSH_PIN))
                                            .clicked()
                                        {
                                            pin = Some(i);
                                            ui.close();
                                        }
                                        if ui.button(format!("{}  Close", icon::X)).clicked() {
                                            close = Some(i);
                                            ui.close();
                                        }
                                    });
                                    if on && ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(icon::PUSH_PIN).size(FS_SMALL).color(
                                                if t.pinned {
                                                    p.accent_text
                                                } else {
                                                    p.text_faint
                                                },
                                            ),
                                        )
                                        .frame(false),
                                    )
                                    .on_hover_text(if t.pinned {
                                        "pinned: kept when the console runs again (click to unpin)"
                                    } else {
                                        "pin: keep this result when the console runs again"
                                    })
                                    .clicked()
                                {
                                    pin = Some(i);
                                }
                                    if r.middle_clicked() {
                                        close = Some(i);
                                    }
                                    if on
                                        && ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(icon::X)
                                                        .size(FS_SMALL)
                                                        .color(p.text_faint),
                                                )
                                                .frame(false),
                                            )
                                            .on_hover_text(crate::keymap::hint(
                                                ui.ctx(),
                                                "close this result",
                                                crate::keymap::Cmd::CloseResult,
                                            ))
                                            .clicked()
                                    {
                                        close = Some(i);
                                    }
                                    ui.add_space(S1);
                                }
                            });
                        })
                        .id,
                );
            });
        if let Some(id) = strip {
            self.consoles[ci].egui.scroll(id);
        }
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
        if let Some(i) = pin
            && let Some(t) = self.consoles[ci].tabs.get_mut(i)
        {
            t.pinned = !t.pinned;
        }
        if let Some(i) = close {
            self.ask_close_result(ci, i);
        }
    }

    /// Linter findings of console `ci`, statement by statement. Review M26:
    /// linted again only when the text, the engine or the tables' row
    /// estimates changed (the tab title asks on every frame).
    pub(super) fn problems(&self, ci: usize) -> Rc<Vec<Problem>> {
        let c = &self.consoles[ci];
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (c.uid, &c.editor, self.flavor(ci) as u8).hash(&mut h);
        if let Some(si) = self.console_source(ci) {
            for t in &self.sources[si].tables {
                (&t.schema, &t.name, t.row_estimate).hash(&mut h);
            }
        }
        let key = h.finish();
        if let Some((k, v)) = &*self.lint_cache.borrow()
            && *k == key
        {
            return Rc::clone(v);
        }
        let v = Rc::new(self.lint_console(ci));
        *self.lint_cache.borrow_mut() = Some((key, Rc::clone(&v)));
        v
    }

    fn lint_console(&self, ci: usize) -> Vec<Problem> {
        let text = &self.consoles[ci].editor;
        let mut out = Vec::new();
        for st in sql::split(self.flavor(ci), text) {
            let findings = self.lint_statements(ci, std::slice::from_ref(&st));
            if findings.is_empty() {
                continue;
            }
            let lead = st.text.len() - st.text.trim_start().len();
            let at = (st.range.start + lead).min(text.len());
            let line = text[..at].matches('\n').count() + 1;
            let first = st.text.trim_start().lines().next().unwrap_or("");
            let head = dbreak_core::text::clip_chars(first, 80).to_owned();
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

    /// Findings in the active console (the `Problems` tab title, status bar)
    /// plus X3 design lint of the open ERD designs.
    pub(super) fn problem_count(&self) -> usize {
        self.problems(self.active).len()
            + self.source_problems().len()
            + self.design_issues().len()
            + self.dbml_problems().len()
            + self.consoles[self.active].parse.issues.len()
    }

    /// X4: problems of the DBML code panes: (tab uid, design name, line,
    /// problem).
    pub(super) fn dbml_problems(&self) -> Vec<(u64, String, usize, crate::erd::dbml::Problem)> {
        self.erd
            .views
            .iter()
            .filter(|v| v.design_on)
            .filter_map(|v| v.design.as_ref().map(|d| (v.uid, d)))
            .flat_map(|(uid, d)| {
                d.code.iter().flat_map(move |cp| {
                    cp.problems.iter().map(move |x| {
                        (
                            uid,
                            d.doc.name.clone(),
                            crate::erd::dbml::line_col(&cp.text, x.span.start).0,
                            x.clone(),
                        )
                    })
                })
            })
            .collect()
    }

    /// X3: design lint of every ERD tab in Design mode: (tab uid, design
    /// name, finding).
    pub(super) fn design_issues(&self) -> Vec<(u64, String, crate::erd::design::Issue)> {
        self.erd
            .views
            .iter()
            .filter(|v| v.design_on)
            .filter_map(|v| v.design.as_ref().map(|d| (v.uid, d)))
            .flat_map(|(uid, d)| {
                crate::erd::design::lint(&d.doc)
                    .into_iter()
                    .map(move |x| (uid, d.doc.name.clone(), x))
            })
            .collect()
    }

    /// The `Problems` tab: click a finding to put the caret on its statement.
    pub(super) fn problems_view(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let ci = self.active;
        let list = self.problems(ci);
        let issues = self.design_issues();
        let code = self.dbml_problems();
        let parsed = self.consoles[ci].parse.issues.clone();
        let conn = self.source_problems();
        let mut goto: Option<(u64, crate::erd::design::Issue)> = None;
        let mut goto_code: Option<(u64, Range<usize>)> = None;
        if list.is_empty()
            && issues.is_empty()
            && code.is_empty()
            && parsed.is_empty()
            && conn.is_empty()
        {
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
                        // X8: a password command that failed (stderr shown).
                        for (name, err) in &conn {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(icon::WARNING_CIRCLE).color(p.danger));
                                ui.label(RichText::new(name).strong().color(p.text));
                                ui.label(
                                    RichText::new(err).monospace().size(FS_SMALL).color(p.text),
                                );
                            });
                        }
                        if !conn.is_empty() {
                            ui.add_space(S2);
                        }
                        if !code.is_empty() {
                            dbml_rows(ui, &code, &mut goto_code);
                            ui.add_space(S2);
                        }
                        if !issues.is_empty() {
                            design_issue_rows(ui, &issues, &mut goto);
                            ui.add_space(S2);
                        }
                        if !parsed.is_empty() {
                            let text = &self.consoles[ci].editor;
                            parse_rows(ui, text, &self.consoles[ci].name, &parsed, &mut jump);
                            ui.add_space(S2);
                        }
                        if list.is_empty() {
                            return;
                        }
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
                        for pr in list.iter() {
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
        if let Some((uid, x)) = goto {
            self.goto_design_issue(uid, &x);
        }
        if let Some((uid, span)) = goto_code {
            self.erd.focus = Some(uid);
            if let Some(v) = self.erd.views.iter_mut().find(|v| v.uid == uid) {
                v.code_on = true;
                if let Some(cp) = v.design.as_mut().and_then(|d| d.code.as_mut()) {
                    cp.goto = Some((span, true));
                }
            }
        }
    }

    /// X3: show the table / relation a design finding is about.
    fn goto_design_issue(&mut self, uid: u64, x: &crate::erd::design::Issue) {
        let Some(v) = self.erd.views.iter_mut().find(|v| v.uid == uid) else {
            return;
        };
        self.erd.focus = Some(uid);
        let Some(ds) = v.design.as_mut() else {
            return;
        };
        if let Some(i) = ds.doc.index_of(x.table) {
            v.canvas.selected = BTreeSet::from([i]);
            v.canvas.fit_pending = true;
        }
        ds.sel_fk = x.fk.map(|f| (x.table, f));
        v.side = true;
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
}

/// X3: design lint rows of the Problems tab (click = show it on the ERD).
fn design_issue_rows(
    ui: &mut egui::Ui,
    issues: &[(u64, String, crate::erd::design::Issue)],
    goto: &mut Option<(u64, crate::erd::design::Issue)>,
) {
    let p = pal(ui);
    ui.label(
        RichText::new(format!(
            "{} in ERD design{}",
            if issues.len() == 1 {
                "1 finding".to_owned()
            } else {
                format!("{} findings", issues.len())
            },
            issues
                .first()
                .map(|(_, n, _)| format!(" {n}"))
                .unwrap_or_default()
        ))
        .size(FS_SMALL)
        .color(p.text_faint),
    );
    ui.add_space(S1);
    for (uid, _, x) in issues {
        let (glyph, col) = if x.error {
            (icon::WARNING_CIRCLE, p.danger)
        } else {
            (icon::WARNING, p.yolk_text)
        };
        let r = ui
            .horizontal(|ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(glyph).color(col));
                ui.label(RichText::new("ERD").monospace().color(p.text_faint));
                ui.label(RichText::new(&x.message).color(p.text));
            })
            .response
            .interact(Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("show it on the diagram");
        if r.clicked() {
            *goto = Some((*uid, x.clone()));
        }
    }
}

/// X4: DBML code-pane problems in the Problems tab (click = the line).
fn dbml_rows(
    ui: &mut egui::Ui,
    rows: &[(u64, String, usize, crate::erd::dbml::Problem)],
    goto: &mut Option<(u64, Range<usize>)>,
) {
    let p = pal(ui);
    ui.label(
        RichText::new(format!(
            "{} in DBML{}",
            if rows.len() == 1 {
                "1 problem".to_owned()
            } else {
                format!("{} problems", rows.len())
            },
            rows.first()
                .map(|(_, n, _, _)| format!(" of {n}"))
                .unwrap_or_default()
        ))
        .size(FS_SMALL)
        .color(p.text_faint),
    );
    ui.add_space(S1);
    for (uid, _, line, x) in rows {
        let (glyph, col) = if x.error {
            (icon::WARNING_CIRCLE, p.danger)
        } else {
            (icon::WARNING, p.yolk_text)
        };
        let r = ui
            .horizontal(|ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(glyph).color(col));
                ui.label(
                    RichText::new(format!("DBML Ln {line}"))
                        .monospace()
                        .color(p.text_faint),
                );
                ui.label(RichText::new(&x.message).color(p.text));
            })
            .response
            .interact(Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("go to the line in the code pane");
        if r.clicked() {
            *goto = Some((*uid, x.span.clone()));
        }
    }
}

/// X6: parse-check rows of the active console (click = the bad token).
fn parse_rows(
    ui: &mut egui::Ui,
    text: &str,
    console: &str,
    rows: &[crate::parsecheck::Issue],
    jump: &mut Option<usize>,
) {
    let p = pal(ui);
    let errors = rows.iter().filter(|x| !x.unsupported).count();
    ui.label(
        RichText::new(format!(
            "Parser · {console} · {errors} error{} · {} note{} (advisory, Run is never blocked)",
            if errors == 1 { "" } else { "s" },
            rows.len() - errors,
            if rows.len() - errors == 1 { "" } else { "s" },
        ))
        .size(FS_SMALL)
        .color(p.text_faint),
    );
    ui.add_space(S1);
    for x in rows {
        let (glyph, col) = if x.unsupported {
            (icon::INFO, p.text_dim)
        } else {
            (icon::X_CIRCLE, p.danger)
        };
        let r = ui
            .horizontal(|ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(glyph).color(col));
                ui.label(
                    RichText::new(format!(
                        "Ln {}",
                        crate::parsecheck::line_of(text, x.at.start)
                    ))
                    .monospace()
                    .color(p.text_faint),
                );
                ui.add(egui::Label::new(RichText::new(&x.message).color(p.text)).truncate());
            })
            .response
            .interact(Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("go to the token");
        if r.clicked() {
            *jump = Some(x.at.start);
        }
    }
}
