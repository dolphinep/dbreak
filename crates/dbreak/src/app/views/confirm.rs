//! W1a: the confirmation dialog in front of risky writes, plus the
//! dangerous-statement linter's findings (`crate::lint`).
//!
//! Asked before: a grid Submit that deletes rows or updates more than one; DML /
//! DDL from a console on a `staging` source; Truncate / Drop from the explorer;
//! Commit of a manual transaction that ran DML; and any statement the linter
//! flags. "Don't ask again for this source" is saved in workspace.toml
//! (`no_confirm`), never offered for prod, and never silences an UPDATE /
//! DELETE without WHERE.

use egui::RichText;

use super::*;
use crate::lint::{self, Finding};

/// How `run_checked` treats the confirmation step.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Check {
    /// Ask when the rules say so.
    Normal,
    /// Always ask (explorer Truncate / Drop), even with "don't ask again".
    Always,
    /// Already confirmed: send.
    Confirmed,
}

/// What runs when the dialog is answered with Run.
pub(super) enum ConfirmWhat {
    Run {
        console: u64,
        statements: Vec<sql::Statement>,
    },
    Submit {
        result: u64,
    },
    Commit {
        console: u64,
    },
    /// W2b: remove a data source from the workspace (no SQL).
    DeleteSource {
        id: String,
    },
    /// W2c: start the import of the open Import window. S5a: the job the
    /// dialog previewed, not one rebuilt from the window on confirm.
    Import {
        job: Box<crate::import::Job>,
    },
    /// W3a: apply the pending DDL of the design in ERD view `erd`. S5a:
    /// `statements` = exactly what the dialog showed.
    ApplyDesign {
        erd: u64,
        statements: Vec<String>,
    },
    /// X6: apply the pending DDL of the Structure tab of result tab `tab`
    /// (`statements` as shown).
    ApplyStructure {
        tab: u64,
        statements: Vec<String>,
    },
    /// X6: insert the open Generate data window's script (as shown).
    ApplyGenerated {
        statements: Vec<String>,
    },
    /// X15 review R5: save the databases filter of server source `source`
    /// although it closes databases whose consoles hold a transaction or
    /// staged edits (Cancel keeps the picker open).
    HideDatabases {
        source: String,
        checked: BTreeSet<String>,
    },
    /// v0.2 UX: something kept only on this machine that cannot be brought
    /// back (no SQL).
    Forget(Forget),
    /// Review H16: closing, quitting, disconnecting … with work open.
    Leave(leave::Leave),
    /// X9 (4): apply the checked statements of an AI proposal.
    ApplyProposal {
        id: String,
        /// Review #32: exactly what the dialog showed (statement indices and
        /// their SQL); Apply runs these, not a re-read of the file.
        idx: Vec<usize>,
        statements: Vec<String>,
    },
}

/// What [`ConfirmWhat::Forget`] removes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Forget {
    /// The saved console `queries/<file>`.
    Query(String),
    /// The query history (favorites stay).
    History,
    /// The Assistant conversation.
    Conversation,
}

pub(super) struct Confirm {
    pub what: ConfirmWhat,
    pub title: String,
    pub reason: String,
    /// The SQL that will be sent (the dialog shows the first 20 lines).
    pub sql: String,
    pub rows: Option<u64>,
    pub source_id: String,
    pub findings: Vec<Finding>,
    /// Show the "don't ask again" checkbox.
    pub offer_skip: bool,
    pub skip: bool,
}

/// S5a (#69): the statements a confirmed Apply sends: `shown` (what the
/// dialog displayed) when it still equals `current` (what the editor would
/// send now), else an error; on the first press (`shown` = `None`) `current`.
pub(super) fn confirmed_statements(
    shown: Option<Vec<String>>,
    current: Vec<String>,
) -> Result<Vec<String>, String> {
    match shown {
        None => Ok(current),
        Some(shown) if shown == current => Ok(shown),
        Some(_) => Err(
            "Not applied: the pending DDL changed after the confirmation opened. Check it and press Apply again."
                .to_owned(),
        ),
    }
}

/// Lines of SQL shown in the dialog.
const PREVIEW_LINES: usize = 20;

/// First `n` lines of `sql`, plus how many were left out.
pub(super) fn preview_lines(sql: &str, n: usize) -> (String, usize) {
    let lines: Vec<&str> = sql.lines().collect();
    let shown = lines.iter().take(n).copied().collect::<Vec<_>>().join("\n");
    (shown, lines.len().saturating_sub(n))
}

impl DBreakApp {
    /// Linter findings for statements about to run in console `ci`, with row
    /// estimates from that console's source.
    pub(super) fn lint_statements(&self, ci: usize, statements: &[sql::Statement]) -> Vec<Finding> {
        self.lint_for(self.console_source(ci), self.flavor(ci), statements)
    }

    /// [`Self::lint_statements`] for a source without a console.
    pub(super) fn lint_for(
        &self,
        si: Option<usize>,
        flavor: crate::format::Flavor,
        statements: &[sql::Statement],
    ) -> Vec<Finding> {
        let tables: &[TableInfo] = si.map(|i| self.sources[i].tables.as_slice()).unwrap_or(&[]);
        let estimate = |schema: Option<&str>, name: &str| {
            tables
                .iter()
                .filter(|t| t.name.eq_ignore_ascii_case(name))
                .find(|t| schema.is_none_or(|s| t.schema.eq_ignore_ascii_case(s)))
                .and_then(|t| t.row_estimate)
        };
        statements
            .iter()
            .flat_map(|st| lint::check(flavor, &st.text, &estimate))
            .collect()
    }

    /// The dialog to show before running `statements` in console `ci`, if any.
    pub(super) fn confirm_for_run(
        &self,
        ci: usize,
        statements: &[sql::Statement],
        check: Check,
    ) -> Option<Confirm> {
        if check == Check::Confirmed {
            return None;
        }
        let si = self.console_source(ci)?;
        let ds = &self.sources[si].ds;
        let findings = self.lint_statements(ci, statements);
        let d = db::dialect(ds.kind);
        let writes = statements.iter().filter(|st| !d.is_read(&st.text)).count();
        let staging = ds.group == Group::Staging && writes > 0;
        let skip = ds.no_confirm && ds.group != Group::Prod;
        let hard = findings.iter().any(Finding::always_ask);
        // X9: the access mode's own rule (DML in read-write, destructive in
        // full); "don't ask again" does not silence it in read-write.
        let mode = self.sources[si].effective_access();
        let by_mode = statements
            .iter()
            .filter(|st| mode.confirms(d.class_of(&st.text)))
            .count();
        let mode_hard = by_mode > 0 && mode == wsp::AccessMode::ReadWrite;
        let ask = hard
            || mode_hard
            || check == Check::Always
            || (!skip && (staging || by_mode > 0 || !findings.is_empty()));
        if !ask {
            return None;
        }
        let reason = if mode_hard && findings.is_empty() {
            format!(
                "{} is read-write: {by_mode} statement{} will change rows.",
                ds.name,
                if by_mode == 1 { "" } else { "s" }
            )
        } else if staging {
            format!(
                "{} is a staging data source: {writes} statement{} will change data or schema.",
                ds.name,
                if writes == 1 { "" } else { "s" }
            )
        } else if findings.is_empty() {
            format!("This changes {} for good.", ds.name)
        } else {
            "The statement looks dangerous. Check it before it runs.".to_owned()
        };
        Some(Confirm {
            what: ConfirmWhat::Run {
                console: self.consoles[ci].uid,
                statements: statements.to_vec(),
            },
            title: if findings.is_empty() && staging && !mode_hard {
                "Run on staging?".into()
            } else {
                "Run this statement?".into()
            },
            reason,
            sql: statements
                .iter()
                .map(|s| format!("{};", s.text.trim()))
                .collect::<Vec<_>>()
                .join("\n"),
            rows: None,
            source_id: ds.id.clone(),
            findings,
            offer_skip: ds.group != Group::Prod && !hard && !mode_hard,
            skip: false,
        })
    }

    /// Grid submit: ask when it deletes rows or updates more than one.
    pub(super) fn confirm_for_submit(&self, ci: usize, ti: usize, dml: &[Dml]) -> Option<Confirm> {
        let si = self.console_source(ci)?;
        let ds = &self.sources[si].ds;
        let t = &self.consoles[ci].tabs[ti];
        let deletes = t.pending.deleted.len();
        let updates: BTreeSet<usize> = t
            .pending
            .cells
            .keys()
            .map(|(r, _)| *r)
            .filter(|r| !t.pending.deleted.contains(r))
            .collect();
        if deletes == 0 && updates.len() <= 1 {
            return None;
        }
        if ds.no_confirm && ds.group != Group::Prod {
            return None;
        }
        let mut what = Vec::new();
        if deletes > 0 {
            what.push(format!(
                "delete {deletes} row{}",
                if deletes == 1 { "" } else { "s" }
            ));
        }
        if !updates.is_empty() {
            what.push(format!(
                "update {} row{}",
                updates.len(),
                if updates.len() == 1 { "" } else { "s" }
            ));
        }
        if !t.pending.inserted.is_empty() {
            what.push(format!("insert {}", t.pending.inserted.len()));
        }
        Some(Confirm {
            what: ConfirmWhat::Submit { result: t.uid },
            title: "Submit changes?".into(),
            reason: format!("This will {} in {}.", what.join(", "), ds.name),
            sql: dml
                .iter()
                .map(|d| format!("{};", d.preview))
                .collect::<Vec<_>>()
                .join("\n"),
            rows: Some(dml.iter().map(|d| d.expected).sum()),
            source_id: ds.id.clone(),
            findings: Vec::new(),
            offer_skip: ds.group != Group::Prod,
            skip: false,
        })
    }

    /// Commit button / palette: ask when the manual transaction ran DML.
    pub(super) fn request_commit(&mut self) {
        let ci = self.active;
        let c = &self.consoles[ci];
        let ask = !c.tx_writes.is_empty()
            && self.console_source(ci).is_some_and(|si| {
                let ds = &self.sources[si].ds;
                !(ds.no_confirm && ds.group != Group::Prod)
            });
        if !ask {
            self.consoles[ci].tx_writes.clear();
            self.consoles[ci].db.send(Request::Commit);
            return;
        }
        let Some(si) = self.console_source(ci) else {
            return;
        };
        let ds = &self.sources[si].ds;
        let n = c.tx_writes.len();
        self.dialogs.confirm = Some(Confirm {
            what: ConfirmWhat::Commit { console: c.uid },
            title: "Commit the transaction?".into(),
            reason: format!(
                "{n} statement{} in this transaction changed data in {}. Commit makes them permanent.",
                if n == 1 { "" } else { "s" },
                ds.name
            ),
            sql: c
                .tx_writes
                .iter()
                .map(|s| format!("{};", s.trim()))
                .collect::<Vec<_>>()
                .join("\n"),
            rows: None,
            source_id: ds.id.clone(),
            findings: Vec::new(),
            offer_skip: ds.group != Group::Prod,
            skip: false,
        });
    }

    /// Explorer Truncate… / Drop…: build the statement and ask, always.
    pub(super) fn table_danger(&mut self, si: usize, schema: &str, name: &str, drop: bool) {
        let d = db::dialect(self.sources[si].ds.kind);
        let table = format!("{}.{}", d.quote_ident(schema), d.quote_ident(name));
        let text = if drop {
            format!("drop table {table}")
        } else if d.name() == "SQLite" {
            // SQLite has no TRUNCATE; an unqualified DELETE is its fast path.
            format!("delete from {table}")
        } else {
            format!("truncate table {table}")
        };
        let title = if drop {
            "Drop table?"
        } else {
            "Truncate table?"
        };
        self.run_explorer_write(si, text, title);
        if let Some(c) = &mut self.dialogs.confirm {
            c.rows = self.sources[si]
                .tables
                .iter()
                .find(|t| t.schema == schema && t.name == name)
                .and_then(|t| t.row_estimate)
                .map(|n| n.max(0) as u64);
        }
    }

    pub(super) fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.dialogs.confirm.as_ref().map(|c| c.source_id.clone()) else {
            return;
        };
        let si = self.src_index(&id);
        let header = self.source_header(&id);
        let prod = si.is_some_and(|i| self.sources[i].ds.group == Group::Prod);
        let Some(c) = &mut self.dialogs.confirm else {
            return;
        };
        let p = crate::ui::tokens::pal_ctx(ctx);
        let danger = !c.findings.is_empty() || prod || matches!(c.what, ConfirmWhat::Leave(_));
        let mut answer: Option<bool> = None;
        let title = c.title.clone();
        let shown = crate::ui::dialog::modal(
            ctx,
            "confirm",
            icon::WARNING,
            &title,
            crate::ui::dialog::W_M,
            true,
            |ui| {
                if let Some(h) = &header {
                    h.show(ui);
                    ui.add_space(S2);
                }
                ui.label(&c.reason);
                for f in &c.findings {
                    ui.add_space(S1);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(icon::WARNING_OCTAGON).color(p.danger));
                        ui.label(RichText::new(&f.message).strong().color(p.danger));
                    });
                }
                ui.add_space(S2);
                let (shown, more) = preview_lines(&c.sql, PREVIEW_LINES);
                egui::Frame::new()
                    .fill(p.surface2)
                    .stroke(egui::Stroke::new(1.0, p.border))
                    .corner_radius(4)
                    .inner_margin(Margin::same(S2 as i8))
                    .show(ui, |ui| {
                        ui.set_min_width(480.0);
                        egui::ScrollArea::vertical()
                            .max_height(260.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(&shown).monospace().size(12.0))
                                        .wrap(),
                                );
                                if more > 0 {
                                    ui.label(
                                        RichText::new(format!("… {more} more lines"))
                                            .size(FS_SMALL)
                                            .color(p.text_faint),
                                    );
                                }
                            });
                    });
                if let Some(n) = c.rows {
                    ui.add_space(S1);
                    ui.label(
                        RichText::new(format!("Rows affected: {n}"))
                            .size(FS_SMALL)
                            .color(p.text_dim),
                    );
                }
                ui.add_space(S2);
                if c.offer_skip {
                    ui.checkbox(&mut c.skip, "Don't ask again for this source");
                } else if c.findings.iter().any(Finding::always_ask) {
                    ui.label(
                        RichText::new("UPDATE / DELETE without WHERE is always confirmed.")
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                } else if prod {
                    ui.label(
                        RichText::new("Prod data sources always ask.")
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                }
                let label = match &c.what {
                    ConfirmWhat::Leave(l) => l.labels().1.to_owned(),
                    ConfirmWhat::DeleteSource { .. } => "Delete data source".to_owned(),
                    ConfirmWhat::Forget(Forget::Query(_)) => "Delete console".to_owned(),
                    ConfirmWhat::Forget(Forget::History) => "Clear history".to_owned(),
                    ConfirmWhat::Forget(Forget::Conversation) => "Clear conversation".to_owned(),
                    ConfirmWhat::HideDatabases { .. } => "Hide and close".to_owned(),
                    ConfirmWhat::Submit { .. } => "Submit changes".to_owned(),
                    ConfirmWhat::Commit { .. } => "Commit".to_owned(),
                    ConfirmWhat::Import { .. } => "Import".to_owned(),
                    ConfirmWhat::ApplyDesign { .. } | ConfirmWhat::ApplyStructure { .. } => {
                        "Apply DDL".to_owned()
                    }
                    ConfirmWhat::ApplyGenerated { .. } => "Insert rows".to_owned(),
                    ConfirmWhat::ApplyProposal { .. } => "Apply changes".to_owned(),
                    ConfirmWhat::Run { .. } => "Run".to_owned(),
                };
                crate::ui::dialog::footer(ui, |ui| {
                    let hint = if danger { "  ⌘↵" } else { "  ↵" };
                    if crate::ui::dialog::primary(ui, &format!("{label}{hint}"), true, danger)
                        .clicked()
                        || crate::ui::dialog::confirm_key(ui, danger)
                    {
                        answer = Some(true);
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        answer = Some(false);
                    }
                });
            },
        );
        if shown.cancel {
            answer = Some(false);
        }
        let Some(yes) = answer else {
            return;
        };
        let Some(c) = self.dialogs.confirm.take() else {
            return;
        };
        if !yes {
            self.log("cancelled", false);
            return;
        }
        if c.skip
            && c.offer_skip
            && let Some(s) = self.sources.iter_mut().find(|s| s.ds.id == c.source_id)
        {
            s.ds.no_confirm = true;
            let name = s.ds.name.clone();
            self.log(
                format!("{name}: confirmations off (turn back on in the data source editor)"),
                false,
            );
            self.save_workspace_if_changed();
        }
        match c.what {
            ConfirmWhat::Run {
                console,
                statements,
            } => {
                if let Some(ci) = self.find_console(console) {
                    // The dialog named this source.
                    if self.consoles[ci].source != c.source_id {
                        self.notify(
                            ToastKind::Error,
                            "not run: the console moved to another data source",
                        );
                        return;
                    }
                    let prev = self.active;
                    self.active = ci;
                    self.run_checked(statements, Check::Confirmed);
                    self.active = if prev < self.consoles.len() { prev } else { ci };
                }
            }
            ConfirmWhat::Submit { result } => {
                if let Some((ci, ti)) = self.find_result(result) {
                    let prev = self.active;
                    self.active = ci;
                    self.submit_checked(ti, true, None);
                    self.active = if prev < self.consoles.len() { prev } else { ci };
                }
            }
            ConfirmWhat::Commit { console } => {
                if let Some(ci) = self.find_console(console) {
                    self.consoles[ci].tx_writes.clear();
                    self.consoles[ci].db.send(Request::Commit);
                }
            }
            ConfirmWhat::Import { job } => self.start_import(Some(*job)),
            ConfirmWhat::ApplyDesign { erd, statements } => {
                if let Some(vi) = self.find_erd(erd) {
                    self.apply_design(vi, Some(statements));
                }
            }
            ConfirmWhat::ApplyStructure { tab, statements } => {
                self.apply_structure(tab, Some(statements));
            }
            ConfirmWhat::ApplyGenerated { statements } => self.apply_generated(statements, true),
            ConfirmWhat::ApplyProposal {
                id,
                idx,
                statements,
            } => self.apply_proposal(&id, Some((idx, statements))),
            ConfirmWhat::DeleteSource { id } => {
                if let Some(si) = self.src_index(&id) {
                    self.delete_source(si);
                }
            }
            ConfirmWhat::Leave(l) => self.do_leave(ctx, l),
            ConfirmWhat::Forget(Forget::Query(file)) => self.delete_query(&file),
            ConfirmWhat::Forget(Forget::History) => self.clear_history(),
            ConfirmWhat::Forget(Forget::Conversation) => self.assistant.clear(),
            ConfirmWhat::HideDatabases { source, checked } => {
                self.apply_db_filter(&source, &checked);
                self.dialogs.db_picker = None;
            }
        }
    }
}

impl DBreakApp {
    /// v0.2 UX: ask before `f` is removed for good.
    pub(super) fn confirm_forget(&mut self, f: Forget) {
        let (title, reason, detail) = match &f {
            Forget::Query(file) => (
                "Delete console?",
                format!(
                    "The file is deleted from the workspace's queries folder. This cannot be \
                     undone.{}",
                    self.consoles
                        .iter()
                        .position(|c| c.file.as_deref() == Some(file))
                        .and_then(|ci| self.console_unsaved(ci))
                        .map(|why| format!(" Its console also loses: {why}."))
                        .unwrap_or_default()
                ),
                format!("queries/{file}"),
            ),
            Forget::History => (
                "Clear query history?",
                "Every history entry of this workspace is forgotten. Favorites stay.".to_owned(),
                format!("{} entries", with_commas(self.history.entries.len())),
            ),
            Forget::Conversation => (
                "Clear the conversation?",
                "The Assistant's messages and tool results in this window are removed.".to_owned(),
                format!("{} messages", self.assistant.messages.len()),
            ),
        };
        self.dialogs.confirm = Some(Confirm {
            what: ConfirmWhat::Forget(f),
            title: title.into(),
            reason,
            sql: detail,
            rows: None,
            source_id: String::new(),
            findings: Vec::new(),
            offer_skip: false,
            skip: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S5a (#69): a confirmed Apply sends what the dialog showed, and
    /// nothing when the pending DDL changed after the dialog opened.
    #[test]
    fn confirmed_apply_sends_exactly_what_was_shown() {
        let shown = vec!["create table a (id int)".to_owned()];
        assert_eq!(
            confirmed_statements(None, shown.clone()),
            Ok(shown.clone()),
            "first press: what the editor has now"
        );
        assert_eq!(
            confirmed_statements(Some(shown.clone()), shown.clone()),
            Ok(shown.clone())
        );
        let mut grown = shown.clone();
        grown.push("drop table b".into());
        assert!(confirmed_statements(Some(shown), grown).is_err());
    }

    #[test]
    fn preview_keeps_twenty_lines() {
        let sql: String = (1..=25)
            .map(|i| format!("delete from t where id = {i};\n"))
            .collect();
        let (shown, more) = preview_lines(&sql, 20);
        assert_eq!(shown.lines().count(), 20);
        assert_eq!(more, 5);
        assert_eq!(preview_lines("select 1", 20), ("select 1".into(), 0));
    }
}
