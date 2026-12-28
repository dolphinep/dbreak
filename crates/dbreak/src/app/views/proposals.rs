//! X9 (4): "Proposed changes": what an AI client asked for through MCP
//! `propose_change` (or the in-app Assistant's tool). Nothing in a proposal
//! runs until the owner checks statements, clicks Apply and answers the
//! confirmation dialog; AI never executes writes.
//!
//! DDL and DML show in two sections: "Pending DDL" and "Proposed changes",
//! each statement with a checkbox; DML gets an EXPLAIN row estimate
//! (EXPLAIN without ANALYZE: planned, never executed).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};

use egui::RichText;

use super::*;
use crate::mcp::proposals::{Proposal, ProposalStore, StmtKind};

/// One EXPLAIN estimate: (proposal id, statement index, rows or why not).
type Estimate = (String, usize, Result<Option<u64>, String>);

pub(super) struct ProposalsUi {
    pub open: bool,
    pub selected: Option<String>,
    /// Checkboxes per proposal id, one per statement.
    pub checks: HashMap<String, Vec<bool>>,
    pub estimates: HashMap<(String, usize), Result<Option<u64>, String>>,
    est_tx: Sender<Estimate>,
    est_rx: Receiver<Estimate>,
    est_asked: HashSet<String>,
    /// (ApplyDdl request id, proposal id, statement indices sent).
    pub applying: Option<(u64, String, Vec<usize>, bool)>,
    /// Pending proposals (refreshed when the store changes).
    pub pending: Vec<Proposal>,
    seen: HashSet<String>,
    gen_seen: Option<u64>,
    refreshed_at: f64,
    pub copied: bool,
}

impl Default for ProposalsUi {
    fn default() -> Self {
        let (est_tx, est_rx) = std::sync::mpsc::channel();
        Self {
            open: false,
            selected: None,
            checks: HashMap::new(),
            estimates: HashMap::new(),
            est_tx,
            est_rx,
            est_asked: HashSet::new(),
            applying: None,
            pending: Vec::new(),
            seen: HashSet::new(),
            gen_seen: None,
            refreshed_at: f64::NEG_INFINITY,
            copied: false,
        }
    }
}

impl ProposalsUi {
    /// Forget what the window kept for proposals no longer in the store
    /// (pruned there, or deleted by another process).
    fn retain(&mut self, ids: &HashSet<String>) {
        self.checks.retain(|id, _| ids.contains(id));
        self.estimates.retain(|(id, _), _| ids.contains(id));
        self.est_asked.retain(|id| ids.contains(id));
        self.seen.retain(|id| ids.contains(id));
    }
}

/// The store for this run: the workspace's `proposals/` folder (shared
/// with `dbreak --mcp`), or memory only for demo / screenshot runs.
pub(super) fn store_for(ws_dir: Option<&std::path::Path>) -> Arc<ProposalStore> {
    Arc::new(match ws_dir {
        Some(d) => ProposalStore::with_dir(d.join("proposals")),
        None => ProposalStore::memory(),
    })
}

enum Answer {
    Apply,
    Discard,
    Close,
}

impl DBreakApp {
    /// Pick up new proposals (the folder is checked once a second and read
    /// when it changed; decided proposals are pruned there) and
    /// EXPLAIN estimates. Every frame.
    pub(super) fn tick_proposals(&mut self, now: f64) {
        while let Ok((id, i, r)) = self.proposals_ui.est_rx.try_recv() {
            self.proposals_ui.estimates.insert((id, i), r);
        }
        if now - self.proposals_ui.refreshed_at >= 1.0 {
            self.proposals_ui.refreshed_at = now;
            self.proposals.refresh();
        }
        let generation = self.proposals.generation();
        if self.proposals_ui.gen_seen == Some(generation) {
            return;
        }
        self.proposals_ui.gen_seen = Some(generation);
        let all: HashSet<String> = self.proposals.all().into_iter().map(|p| p.id).collect();
        self.proposals_ui.retain(&all);
        let pending = self.proposals.pending();
        let fresh: Vec<&Proposal> = pending
            .iter()
            .filter(|p| !self.proposals_ui.seen.contains(&p.id))
            .collect();
        if let Some(p) = fresh.first() {
            let msg = format!(
                "{} proposed change{} from {}: review in Proposed changes (status bar)",
                fresh.len(),
                if fresh.len() == 1 { "" } else { "s" },
                p.from
            );
            self.log(
                format!(
                    "proposal {} on {}: {} statement(s), waiting for review",
                    p.id,
                    p.source,
                    p.statements.len()
                ),
                false,
            );
            self.notify(ToastKind::Info, msg);
        }
        for p in &pending {
            self.proposals_ui.seen.insert(p.id.clone());
            self.proposals_ui
                .checks
                .entry(p.id.clone())
                .or_insert_with(|| vec![true; p.statements.len()]);
        }
        let ids: HashSet<&str> = pending.iter().map(|p| p.id.as_str()).collect();
        if self
            .proposals_ui
            .selected
            .as_deref()
            .is_none_or(|s| !ids.contains(s))
        {
            self.proposals_ui.selected = pending.first().map(|p| p.id.clone());
        }
        self.proposals_ui.pending = pending;
    }

    /// Open the review window (on `id`, or the first pending proposal).
    pub(super) fn open_proposals(&mut self, id: Option<String>) {
        self.proposals_ui.gen_seen = None;
        self.proposals_ui.refreshed_at = f64::NEG_INFINITY;
        let now = self.ctx.input(|i| i.time);
        self.tick_proposals(now);
        if let Some(id) = id {
            self.proposals_ui.selected = Some(id);
        }
        self.proposals_ui.open = true;
        self.proposals_ui.copied = false;
    }

    /// Source index of a proposal's source (proposals name sources).
    fn proposal_source(&self, p: &Proposal) -> Option<usize> {
        self.sources.iter().position(|s| s.ds.name == p.source)
    }

    /// Ask for EXPLAIN estimates of `p`'s DML once, on a background thread
    /// over the read-only sessions (EXPLAIN without ANALYZE never runs the
    /// statement).
    fn request_estimates(&mut self, p: &Proposal) {
        if self.proposals_ui.est_asked.contains(&p.id) {
            return;
        }
        let Some(si) = self.proposal_source(p) else {
            return;
        };
        if self.sources[si].connected.is_none() {
            return;
        }
        self.proposals_ui.est_asked.insert(p.id.clone());
        let db = self.ro_db(si);
        let tx = self.proposals_ui.est_tx.clone();
        let ctx = self.ctx.clone();
        let id = p.id.clone();
        let source = p.source.clone();
        let jobs: Vec<(usize, String)> = p
            .statements
            .iter()
            .enumerate()
            .filter(|(_, s)| s.kind == StmtKind::Dml)
            .map(|(i, s)| (i, s.sql.clone()))
            .collect();
        crate::logging::spawn("dbreak-proposal-explain", move || {
            for (i, sql) in jobs {
                let r = (|| {
                    let d = db.dialect(&source).map_err(|e| e.to_string())?;
                    let q = d
                        .explain(&sql, false)
                        .ok_or_else(|| format!("{} has no EXPLAIN here", d.name()))?;
                    let page = db.query(&source, &q, 500).map_err(|e| e.to_string())?;
                    Ok(plan::from_page(&page).and_then(|p| p.estimated_rows()))
                })();
                // The window may be closed (receiver gone): nothing to tell.
                let _ = tx.send((id.clone(), i, r));
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn proposals_window(&mut self, ctx: &egui::Context) {
        if !self.proposals_ui.open {
            return;
        }
        let Some(sel) = self.proposals_ui.selected.clone() else {
            self.proposals_ui.open = false;
            return;
        };
        let Some(prop) = self
            .proposals_ui
            .pending
            .iter()
            .find(|p| p.id == sel)
            .cloned()
        else {
            self.proposals_ui.open = false;
            return;
        };
        self.request_estimates(&prop);
        let p = crate::ui::tokens::pal_ctx(ctx);
        let si = self.proposal_source(&prop);
        let src_line = match si {
            Some(si) => {
                let s = &self.sources[si];
                format!(
                    "{} · {} · {}",
                    s.ds.name,
                    s.ds.access().label(),
                    if s.connected.is_some() {
                        "connected"
                    } else {
                        "offline"
                    }
                )
            }
            None => format!("{} · not in this workspace", prop.source),
        };
        let connected = si.is_some_and(|si| self.sources[si].connected.is_some());
        let others: Vec<(String, String)> = self
            .proposals_ui
            .pending
            .iter()
            .map(|q| {
                (
                    q.id.clone(),
                    format!("{} · {} stmt · {}", q.source, q.statements.len(), q.from),
                )
            })
            .collect();
        let applying = self
            .proposals_ui
            .applying
            .as_ref()
            .is_some_and(|a| a.1 == prop.id);
        let mut answer = None;
        let mut pick: Option<String> = None;
        let ui_state = &mut self.proposals_ui;
        let checks = ui_state
            .checks
            .entry(prop.id.clone())
            .or_insert_with(|| vec![true; prop.statements.len()]);
        let estimates = &ui_state.estimates;
        let copied = &mut ui_state.copied;
        let shown = crate::ui::dialog::modal(
            ctx,
            "proposals",
            icon::LIGHTBULB,
            "Proposed changes",
            crate::ui::dialog::W_L,
            false,
            |ui| {
                if others.len() > 1 {
                    ui.horizontal_wrapped(|ui| {
                        for (id, label) in &others {
                            if ui.selectable_label(*id == prop.id, label).clicked() {
                                pick = Some(id.clone());
                            }
                        }
                    });
                    ui.add_space(S1);
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::DATABASE).color(p.accent_text));
                    ui.label(RichText::new(&src_line).strong());
                    ui.label(
                        RichText::new(format!("from {} · {}", prop.from, prop.id))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                });
                if !prop.reason.is_empty() {
                    ui.add_space(S1);
                    ui.add(egui::Label::new(RichText::new(&prop.reason).color(p.text_dim)).wrap());
                }
                ui.add_space(S1);
                ui.label(
                    RichText::new(
                        "Nothing has run. Check the statements to apply; Apply asks once more.",
                    )
                    .size(FS_SMALL)
                    .color(p.text_faint),
                );
                ui.add_space(S2);
                egui::ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| {
                        for (kind, title) in [
                            (StmtKind::Ddl, "Pending DDL"),
                            (StmtKind::Dml, "Proposed changes (DML)"),
                        ] {
                            let n = prop.count(kind);
                            if n == 0 {
                                continue;
                            }
                            ui.label(RichText::new(format!("{title} · {n}")).strong());
                            ui.add_space(S1);
                            for (i, st) in prop.statements.iter().enumerate() {
                                if st.kind != kind {
                                    continue;
                                }
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut checks[i], format!("{}.", i + 1));
                                    if st.destructive {
                                        ui.label(
                                            RichText::new("destructive")
                                                .size(FS_SMALL)
                                                .color(p.danger),
                                        );
                                    }
                                    if kind == StmtKind::Dml {
                                        let est = match estimates.get(&(prop.id.clone(), i)) {
                                            None if connected => "estimating…".to_owned(),
                                            None => "connect to estimate".to_owned(),
                                            Some(Ok(Some(n))) => format!(
                                                "≈ {} row{} (EXPLAIN)",
                                                with_commas(*n as usize),
                                                if *n == 1 { "" } else { "s" }
                                            ),
                                            Some(Ok(None)) => "no row estimate".to_owned(),
                                            Some(Err(e)) => format!(
                                                "no estimate: {}",
                                                e.lines().next().unwrap_or_default()
                                            ),
                                        };
                                        ui.label(
                                            RichText::new(est).size(FS_SMALL).color(p.text_faint),
                                        );
                                    }
                                });
                                let col = if checks[i] { p.text } else { p.text_faint };
                                egui::Frame::new()
                                    .fill(p.surface2)
                                    .corner_radius(4)
                                    .inner_margin(Margin::same(S1 as i8))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&st.sql)
                                                    .monospace()
                                                    .size(12.0)
                                                    .color(col),
                                            )
                                            .wrap(),
                                        );
                                    });
                                ui.add_space(S1);
                            }
                            ui.add_space(S2);
                        }
                    });
                if let Some(e) = &prop.error {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{}  Last apply failed: {e}", icon::WARNING))
                                .color(p.danger),
                        )
                        .wrap(),
                    );
                }
                let on = checks.iter().filter(|c| **c).count();
                let danger = prop
                    .statements
                    .iter()
                    .zip(checks.iter())
                    .any(|(s, c)| *c && s.destructive);
                crate::ui::dialog::footer(ui, |ui| {
                    let label = if applying {
                        "Applying…".to_owned()
                    } else if on == prop.statements.len() {
                        format!("Apply {on}…")
                    } else {
                        format!("Apply {on} of {}…", prop.statements.len())
                    };
                    if crate::ui::dialog::primary_keyed(ui, &label, on > 0 && !applying, danger) {
                        answer = Some(Answer::Apply);
                    }
                    if crate::ui::dialog::secondary(ui, "Discard").clicked() {
                        answer = Some(Answer::Discard);
                    }
                    if crate::ui::dialog::secondary(ui, "Close").clicked() {
                        answer = Some(Answer::Close);
                    }
                    let copy = if *copied {
                        format!("{} Copied", icon::CHECK)
                    } else {
                        format!("{} Copy SQL", icon::COPY)
                    };
                    if crate::ui::dialog::secondary(ui, &copy).clicked() {
                        ui.ctx().copy_text(
                            prop.statements
                                .iter()
                                .map(|s| format!("{};", s.sql.trim_end_matches(';')))
                                .collect::<Vec<_>>()
                                .join("\n"),
                        );
                        *copied = true;
                    }
                });
            },
        );
        if let Some(id) = pick {
            self.proposals_ui.selected = Some(id);
            self.proposals_ui.copied = false;
        }
        if shown.cancel {
            answer = Some(Answer::Close);
        }
        match answer {
            Some(Answer::Close) => self.proposals_ui.open = false,
            Some(Answer::Discard) => match self.proposals.discard(&prop.id) {
                Ok(_) => {
                    self.log(format!("proposal {} discarded", prop.id), false);
                    self.proposals_ui.gen_seen = None;
                }
                Err(e) => self.log(format!("discard proposal {}: {e}", prop.id), true),
            },
            Some(Answer::Apply) => self.apply_proposal(&prop.id, None),
            None => {}
        }
    }

    /// Apply the checked statements of proposal `id`: classify them again
    /// against the source's access mode now, then the confirmation dialog,
    /// then one `ApplyDdl` on a console of that source.
    ///
    /// `confirmed` = what the confirmation dialog showed (review #32): those
    /// statements run, after a check that the proposal still holds them.
    pub(super) fn apply_proposal(
        &mut self,
        id: &str,
        confirmed: Option<(Vec<usize>, Vec<String>)>,
    ) {
        let Some(prop) = self.proposals.get(id) else {
            return;
        };
        let (idx, statements, confirmed) = match confirmed {
            Some((idx, statements)) => {
                if let Err(e) = still_proposed(&prop, &idx, &statements) {
                    self.log(format!("proposal {id}: {e}"), true);
                    self.notify(ToastKind::Error, e);
                    self.proposals_ui.gen_seen = None;
                    return;
                }
                (idx, statements, true)
            }
            None => {
                let checks = self
                    .proposals_ui
                    .checks
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| vec![true; prop.statements.len()]);
                let idx: Vec<usize> = (0..prop.statements.len())
                    .filter(|&i| {
                        checks.get(i).copied().unwrap_or(false) && !prop.statements[i].applied
                    })
                    .collect();
                let statements = idx
                    .iter()
                    .map(|&i| prop.statements[i].sql.clone())
                    .collect();
                (idx, statements, false)
            }
        };
        if idx.is_empty() {
            return;
        }
        // Review M8: one at a time; a second Apply would lose the first
        // one's answer and leave it "pending" although it ran.
        if self.proposals_ui.applying.is_some() {
            self.notify(
                ToastKind::Info,
                "another proposal is still being applied: wait for it to finish",
            );
            return;
        }
        let Some(si) = self.proposal_source(&prop) else {
            self.notify(
                ToastKind::Error,
                format!("{} is not a data source in this workspace", prop.source),
            );
            return;
        };
        let src = &self.sources[si];
        if src.connected.is_none() {
            self.notify(ToastKind::Error, "connect the data source first");
            return;
        }
        // The access mode may have changed since the proposal came in.
        if let Err(e) = crate::mcp::proposals::classify(
            db::dialect(src.ds.kind),
            src.effective_access(),
            &statements,
        ) {
            let msg = format!("Refused: {e}");
            self.log(msg.clone(), true);
            self.proposals
                .fail(id, msg)
                .log_warn("record the refused proposal");
            self.proposals_ui.gen_seen = None;
            return;
        }
        if !src.writes_open() {
            let msg = format!(
                "Refused: {} is read-only / prod. Allow writes first (palette: Allow writes for 10 minutes…).",
                src.ds.name
            );
            self.log(msg.clone(), false);
            self.notify(ToastKind::Error, "refused: read-only data source");
            return;
        }
        let d = db::dialect(src.ds.kind);
        let transactional = in_one_transaction(d, &statements);
        if !confirmed {
            let ci = self.console_for_source(si);
            let stmts: Vec<sql::Statement> = statements
                .iter()
                .map(|s| sql::Statement {
                    range: 0..s.len(),
                    text: s.clone(),
                })
                .collect();
            let findings = self.lint_statements(ci, &stmts);
            let src = &self.sources[si];
            let rows: u64 = idx
                .iter()
                .filter_map(|&i| {
                    self.proposals_ui
                        .estimates
                        .get(&(id.to_owned(), i))
                        .and_then(|r| r.as_ref().ok().copied().flatten())
                })
                .sum();
            let reason = format!(
                "Apply {} statement{} proposed by {} to {} ({}){}.",
                statements.len(),
                if statements.len() == 1 { "" } else { "s" },
                prop.from,
                src.ds.name,
                src.ds.group.label().to_lowercase(),
                if transactional {
                    ", in one transaction (rolled back on the first error)"
                } else {
                    "; this engine commits each DDL statement on its own"
                }
            );
            self.dialogs.confirm = Some(Confirm {
                what: confirm::ConfirmWhat::ApplyProposal {
                    id: id.to_owned(),
                    idx: idx.clone(),
                    statements: statements.clone(),
                },
                title: "Apply the proposed changes?".into(),
                reason,
                sql: statements
                    .iter()
                    .map(|s| format!("{};", s.trim_end_matches(';')))
                    .collect::<Vec<_>>()
                    .join("\n"),
                rows: (rows > 0).then_some(rows),
                source_id: src.ds.id.clone(),
                findings,
                offer_skip: false,
                skip: false,
            });
            return;
        }
        let sci = self.console_for_source(si);
        self.ensure_console(sci);
        let rid = self.next_id;
        self.next_id += 1;
        self.log(
            format!(
                "> apply proposal {id} ({} statements, from {})",
                statements.len(),
                prop.from
            ),
            false,
        );
        self.proposals_ui.applying = Some((rid, id.to_owned(), idx, transactional));
        self.consoles[sci].db.send(Request::ApplyDdl {
            id: rid,
            statements,
            transactional,
        });
    }

    /// A `DdlApplied` for a proposal: true when it was one.
    pub(super) fn proposal_applied(&mut self, r: &Response) -> bool {
        let Response::DdlApplied {
            id,
            done,
            total,
            failed,
            elapsed_ms,
            ..
        } = r
        else {
            return false;
        };
        let Some((_, pid, idx, transactional)) = self.proposals_ui.applying.take_if(|a| a.0 == *id)
        else {
            return false;
        };
        let applied: Vec<usize> = match failed {
            None => idx.clone(),
            Some(_) if transactional => Vec::new(),
            Some(_) => idx.iter().take(*done).copied().collect(),
        };
        let mut result = self.proposals.mark_applied(&pid, &applied);
        let (ok, msg) = match failed {
            None => (
                true,
                format!("Applied proposal {pid}: {total} statements in {elapsed_ms} ms"),
            ),
            Some((i, e)) => {
                let msg = format!(
                    "Proposal {pid}: statement {} failed{}: {e}",
                    i + 1,
                    if transactional {
                        ", everything rolled back"
                    } else {
                        ""
                    }
                );
                result = self.proposals.fail(&pid, msg.clone());
                (false, msg)
            }
        };
        if let Err(e) = result {
            self.log(format!("proposal {pid}: {e}"), true);
        }
        self.proposals_ui.gen_seen = None;
        self.log(msg.clone(), !ok);
        self.notify(
            if ok {
                ToastKind::Info
            } else {
                ToastKind::Error
            },
            msg,
        );
        // New / changed tables show in the explorer.
        if let Some(prop) = self.proposals.get(&pid)
            && applied
                .iter()
                .any(|&i| prop.statements[i].kind == StmtKind::Ddl)
            && let Some(si) = self.proposal_source(&prop)
        {
            self.reload_schema(si);
        }
        true
    }
}

/// Review #32: the statements the dialog confirmed are still the proposal's
/// (same text at the same places, none applied meanwhile). Pure.
fn still_proposed(prop: &Proposal, idx: &[usize], statements: &[String]) -> Result<(), String> {
    if idx.len() != statements.len() {
        return Err("the confirmed statements do not match their places".into());
    }
    for (&i, sql) in idx.iter().zip(statements) {
        match prop.statements.get(i) {
            Some(st) if st.applied => {
                return Err(format!("statement {} was applied meanwhile", i + 1));
            }
            Some(st) if st.sql == *sql => {}
            _ => {
                return Err(format!(
                    "the proposal changed after you reviewed it (statement {}): open it again",
                    i + 1
                ));
            }
        }
    }
    Ok(())
}

/// Review #32: one transaction when every statement is DML (by what the SQL
/// is, not the kind stored in the proposal file) or the engine rolls DDL
/// back too. Pure.
fn in_one_transaction(d: &dyn db::Dialect, statements: &[String]) -> bool {
    d.transactional_ddl()
        || statements
            .iter()
            .all(|s| d.class_of(s).effect != sql::Effect::Ddl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::proposals::{ProposedStatement, Status};

    fn prop(sqls: &[(&str, StmtKind)]) -> Proposal {
        Proposal {
            id: "p1".into(),
            source: "dev".into(),
            statements: sqls
                .iter()
                .map(|(sql, kind)| ProposedStatement {
                    sql: (*sql).into(),
                    kind: *kind,
                    destructive: false,
                    applied: false,
                })
                .collect(),
            reason: String::new(),
            status: Status::Pending,
            from: "mcp".into(),
            created: 0,
            error: None,
        }
    }

    #[test]
    fn the_window_forgets_proposals_gone_from_the_store() {
        let mut ui = ProposalsUi::default();
        for id in ["a", "b"] {
            ui.checks.insert(id.into(), vec![true]);
            ui.estimates.insert((id.into(), 0), Ok(Some(3)));
            ui.est_asked.insert(id.into());
            ui.seen.insert(id.into());
        }
        ui.retain(&HashSet::from(["b".to_owned()]));
        assert_eq!(ui.checks.keys().collect::<Vec<_>>(), ["b"]);
        assert_eq!(ui.estimates.len(), 1);
        assert!(ui.est_asked.contains("b") && !ui.est_asked.contains("a"));
        assert_eq!(ui.seen.len(), 1);
    }

    #[test]
    fn apply_runs_what_the_dialog_showed_or_nothing() {
        // Review #32: the file changed between the dialog and the click.
        let p = prop(&[
            ("update t set a = 1 where id = 1", StmtKind::Dml),
            ("delete from t where id = 2", StmtKind::Dml),
        ]);
        let shown = vec!["delete from t where id = 2".to_owned()];
        assert!(still_proposed(&p, &[1], &shown).is_ok());
        let mut changed = p.clone();
        changed.statements[1].sql = "delete from t".into();
        let e = still_proposed(&changed, &[1], &shown).unwrap_err();
        assert!(e.contains("changed after you reviewed it"), "{e}");
        let mut applied = p.clone();
        applied.statements[1].applied = true;
        assert!(still_proposed(&applied, &[1], &shown).is_err());
        assert!(still_proposed(&p, &[5], &shown).is_err());
        assert!(still_proposed(&p, &[0, 1], &shown).is_err());
    }

    #[test]
    fn the_transaction_follows_the_sql_not_the_stored_kind() {
        let my: &dyn db::Dialect = db::dialect(db::Engine::Mysql);
        let pg: &dyn db::Dialect = db::dialect(db::Engine::Postgres);
        let dml = vec!["update t set a = 1 where id = 1".to_owned()];
        // A file claiming "dml" for a DROP no longer makes MySQL wrap it.
        let ddl = vec!["drop table t".to_owned()];
        assert!(in_one_transaction(my, &dml));
        assert!(!in_one_transaction(my, &ddl));
        assert!(in_one_transaction(pg, &ddl), "PostgreSQL rolls DDL back");
    }
}
