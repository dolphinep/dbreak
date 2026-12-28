//! X9: the commit preview in front of every grid Submit. It lists each
//! UPDATE / INSERT / DELETE the staged edits turn into, with the rows each
//! one must touch, a checkbox per statement and "Copy all". Unchecked
//! statements stay staged. Skippable only for `full`-access, non-prod
//! sources with "commit grid edits without the preview" on.

use egui::{RichText, Ui};

use super::*;

/// One statement in the preview.
pub(super) struct PreviewItem {
    pub origin: Origin,
    /// `DELETE`, `UPDATE` or `INSERT`.
    pub verb: &'static str,
    /// The statement with its values inlined, as the log shows it.
    pub sql: String,
    /// Rows it must affect; anything else rolls the whole submit back.
    pub rows: u64,
    pub on: bool,
}

/// The open commit preview of result tab `result`.
pub(super) struct CommitPreview {
    pub result: u64,
    pub source_id: String,
    pub items: Vec<PreviewItem>,
    /// Auto-commit (true) or a manual transaction left open (false).
    pub commit: bool,
    /// "Copy all" was pressed (shows "copied").
    pub copied: bool,
}

pub(super) enum PreviewAnswer {
    Submit,
    Cancel,
}

impl CommitPreview {
    pub(super) fn new(result: u64, source_id: String, commit: bool, dml: &[(Origin, Dml)]) -> Self {
        let items = dml
            .iter()
            .map(|(o, d)| PreviewItem {
                origin: *o,
                verb: match o {
                    Origin::Delete(_) => "DELETE",
                    Origin::Update(_) => "UPDATE",
                    Origin::Insert(_) => "INSERT",
                },
                sql: format!("{};", d.preview.trim_end_matches(';')),
                rows: d.expected,
                on: true,
            })
            .collect();
        Self {
            result,
            source_id,
            items,
            commit,
            copied: false,
        }
    }

    pub(super) fn chosen(&self) -> BTreeSet<Origin> {
        self.items
            .iter()
            .filter(|i| i.on)
            .map(|i| i.origin)
            .collect()
    }

    /// The same statements, committed the same way (ticks aside).
    fn same_as(&self, other: &Self) -> bool {
        self.commit == other.commit
            && self.items.len() == other.items.len()
            && self
                .items
                .iter()
                .zip(&other.items)
                .all(|(a, b)| a.origin == b.origin && a.sql == b.sql)
    }

    /// Every statement, checked or not, one per line.
    pub(super) fn all_sql(&self) -> String {
        self.items
            .iter()
            .map(|i| i.sql.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// The dialog body and footer (separate from the window so kittest can
/// drive it).
pub(super) fn preview_body(ui: &mut Ui, cp: &mut CommitPreview) -> Option<PreviewAnswer> {
    let p = crate::ui::tokens::pal_ctx(ui.ctx());
    let mut answer = None;
    let count = |verb: &str| cp.items.iter().filter(|i| i.verb == verb).count();
    let mut what = Vec::new();
    for (verb, word) in [
        ("UPDATE", "update"),
        ("INSERT", "insert"),
        ("DELETE", "delete"),
    ] {
        let n = count(verb);
        if n > 0 {
            what.push(format!("{n} {word}"));
        }
    }
    ui.label(format!(
        "{} {}. Each must affect exactly the rows shown, otherwise everything is rolled back.",
        what.join(", "),
        if cp.items.len() == 1 {
            "statement"
        } else {
            "statements"
        }
    ));
    ui.add_space(S2);
    egui::Frame::new()
        .fill(p.surface2)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(4)
        .inner_margin(Margin::same(S2 as i8))
        .show(ui, |ui| {
            ui.set_min_width(560.0);
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for (n, it) in cp.items.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut it.on, format!("{}. {}", n + 1, it.verb));
                            ui.label(
                                RichText::new(format!(
                                    "{} row{}",
                                    it.rows,
                                    if it.rows == 1 { "" } else { "s" }
                                ))
                                .size(FS_SMALL)
                                .color(p.text_faint),
                            );
                        });
                        let col = if it.on { p.text } else { p.text_faint };
                        ui.add(
                            egui::Label::new(
                                RichText::new(&it.sql).monospace().size(12.0).color(col),
                            )
                            .wrap(),
                        );
                        ui.add_space(S1);
                    }
                });
        });
    ui.add_space(S1);
    let on = cp.items.iter().filter(|i| i.on).count();
    let rows: u64 = cp.items.iter().filter(|i| i.on).map(|i| i.rows).sum();
    let left = cp.items.len() - on;
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!(
                "Rows affected: {rows} · {}",
                if cp.commit {
                    "auto-commit: committed at once"
                } else {
                    "manual transaction: Commit or Roll back afterwards"
                }
            ))
            .size(FS_SMALL)
            .color(p.text_dim),
        );
        if left > 0 {
            ui.label(
                RichText::new(format!("· {left} unchecked stay staged"))
                    .size(FS_SMALL)
                    .color(p.text_dim),
            );
        }
    });
    crate::ui::dialog::footer(ui, |ui| {
        let label = if on == cp.items.len() {
            format!("Submit {on}  ⌘↵")
        } else {
            format!("Submit {on} of {}  ⌘↵", cp.items.len())
        };
        if crate::ui::dialog::primary(ui, &label, on > 0, true).clicked()
            || (on > 0 && crate::ui::dialog::confirm_key(ui, true))
        {
            answer = Some(PreviewAnswer::Submit);
        }
        if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
            answer = Some(PreviewAnswer::Cancel);
        }
        let copy = if cp.copied {
            format!("{} Copied", icon::CHECK)
        } else {
            format!("{} Copy all", icon::COPY)
        };
        if crate::ui::dialog::secondary(ui, &copy).clicked() {
            ui.ctx().copy_text(cp.all_sql());
            cp.copied = true;
        }
    });
    answer
}

impl DBreakApp {
    pub(super) fn commit_preview_window(&mut self, ctx: &egui::Context) {
        let Some(header) = self
            .dialogs
            .commit_preview
            .as_ref()
            .map(|cp| self.source_header(&cp.source_id))
        else {
            return;
        };
        let Some(cp) = &mut self.dialogs.commit_preview else {
            return;
        };
        let mut answer = None;
        let shown = crate::ui::dialog::modal(
            ctx,
            "commit_preview",
            icon::WARNING,
            "Review changes before submit",
            crate::ui::dialog::W_L,
            false,
            |ui| {
                if let Some(h) = &header {
                    h.show(ui);
                    ui.add_space(S2);
                }
                answer = preview_body(ui, cp);
            },
        );
        if shown.cancel {
            answer = Some(PreviewAnswer::Cancel);
        }
        let Some(a) = answer else {
            return;
        };
        let Some(cp) = self.dialogs.commit_preview.take() else {
            return;
        };
        match a {
            PreviewAnswer::Cancel => self.log("submit cancelled; edits stay staged", false),
            PreviewAnswer::Submit => {
                if let Some((ci, ti)) = self.find_result(cp.result) {
                    let prev = self.active;
                    self.active = ci;
                    // Only what was shown runs: statements that came out
                    // differently since then are reviewed again.
                    let now = build_dml_tagged(&self.consoles[ci].tabs[ti], self.dialect())
                        .ok()
                        .map(|dml| {
                            let commit = self.tx_mode == TxMode::Auto;
                            CommitPreview::new(cp.result, cp.source_id.clone(), commit, &dml)
                        });
                    match now {
                        Some(now) if !now.same_as(&cp) => {
                            self.dialogs.commit_preview = Some(now);
                            self.notify(
                                ToastKind::Info,
                                "the staged edits changed; review them again",
                            );
                        }
                        // An error is said by `submit_checked`.
                        _ => self.submit_checked(ti, true, Some(cp.chosen())),
                    }
                    self.active = if prev < self.consoles.len() { prev } else { ci };
                }
            }
        }
    }
}

#[cfg(test)]
mod kittest_tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    fn dml(sql: &str) -> Dml {
        Dml {
            sql: sql.into(),
            preview: sql.into(),
            params: Vec::new(),
            expected: 1,
        }
    }

    fn preview() -> CommitPreview {
        CommitPreview::new(
            1,
            "src".into(),
            true,
            &[
                (Origin::Delete(4), dml("delete from t where id = 4;")),
                (Origin::Update(1), dml("update t set a = 'x' where id = 1;")),
                (Origin::Insert(0), dml("insert into t (a) values ('y');")),
            ],
        )
    }

    struct State {
        cp: CommitPreview,
        answer: Option<bool>,
    }

    fn harness<'a>() -> Harness<'a, State> {
        Harness::builder()
            .with_size(egui::vec2(800.0, 600.0))
            .with_context_setup(|ctx| crate::ui::fonts::install(ctx, Default::default()))
            .build_ui_state(
                |ui, s: &mut State| {
                    if let Some(a) = preview_body(ui, &mut s.cp) {
                        s.answer = Some(matches!(a, PreviewAnswer::Submit));
                    }
                },
                State {
                    cp: preview(),
                    answer: None,
                },
            )
    }

    #[test]
    fn lists_every_statement_and_submits_the_checked_ones() {
        let mut h = harness();
        h.run();
        // Every statement, its verb and its SQL are on screen.
        h.get_by_label("1. DELETE");
        h.get_by_label("2. UPDATE");
        h.get_by_label("3. INSERT");
        h.get_by_label("update t set a = 'x' where id = 1;");
        h.get_by_label_contains("Rows affected: 3");
        // Uncheck the DELETE: the button says so, the rest goes.
        h.get_by_label("1. DELETE").click();
        h.run();
        h.get_by_label_contains("Rows affected: 2");
        h.get_by_label_contains("1 unchecked stay staged");
        h.get_by_label_contains("Submit 2 of 3").click();
        h.run();
        assert_eq!(h.state().answer, Some(true));
        let chosen = h.state().cp.chosen();
        assert!(!chosen.contains(&Origin::Delete(4)));
        assert!(chosen.contains(&Origin::Update(1)) && chosen.contains(&Origin::Insert(0)));
    }

    #[test]
    fn copy_all_copies_every_statement_and_cancel_answers_no() {
        let mut h = harness();
        h.run();
        h.get_by_label_contains("Copy all").click();
        h.run();
        assert!(h.state().cp.copied);
        assert_eq!(h.state().cp.all_sql().lines().count(), 3);
        h.get_by_label("Cancel").click();
        h.run();
        assert_eq!(h.state().answer, Some(false));
    }
}
