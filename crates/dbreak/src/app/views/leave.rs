//! Review H16: one question before work is thrown away. Quitting, closing a
//! console or a result, disconnecting and rebinding all roll back an open
//! transaction or drop staged grid edits; each goes through [`Leave`]: done
//! at once when nothing is at risk, else the confirmation dialog lists what
//! would go.

use super::*;
use egui_dock::tab_viewer::OnCloseResponse;

/// Something the user asked for that may drop work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Leave {
    /// Close the window.
    Quit,
    /// Close a dock tab.
    CloseTab(Tab),
    /// Close the result with this uid (Results strip, ⌘W).
    CloseResult(u64),
    /// Disconnect a source (its databases and consoles with it).
    Disconnect(String),
    /// Point a console at another source.
    Bind { console: u64, source: String },
}

impl Leave {
    /// Title and primary button of the question.
    pub(super) fn labels(&self) -> (&'static str, &'static str) {
        match self {
            Leave::Quit => ("Quit and lose this work?", "Quit anyway"),
            Leave::CloseTab(_) => ("Close the tab and lose this work?", "Close anyway"),
            Leave::CloseResult(_) => ("Close the result and lose its edits?", "Close anyway"),
            Leave::Disconnect(_) => ("Disconnect and roll back?", "Disconnect anyway"),
            Leave::Bind { .. } => ("Switch data source and roll back?", "Switch anyway"),
        }
    }
}

impl DBreakApp {
    /// What `l` would lose, one line each; empty = nothing.
    pub(super) fn leave_risks(&self, l: &Leave) -> Vec<String> {
        match l {
            Leave::Quit => self.quit_risks(),
            Leave::CloseTab(tab) => self
                .tab_unsaved(tab)
                .into_iter()
                .map(str::to_owned)
                .collect(),
            Leave::CloseResult(uid) => self
                .find_result(*uid)
                .map(|(ci, ti)| &self.consoles[ci].tabs[ti])
                .filter(|t| !t.pending.is_empty())
                .map(|t| {
                    vec![format!(
                        "{}: {} staged grid edits",
                        t.title,
                        t.pending.count()
                    )]
                })
                .unwrap_or_default(),
            Leave::Disconnect(id) => self.source_tx_risks(id),
            Leave::Bind { console, .. } => self
                .find_console(*console)
                .filter(|&ci| self.consoles[ci].in_tx)
                .map(|ci| vec![format!("{}: open transaction", self.consoles[ci].name)])
                .unwrap_or_default(),
        }
    }

    /// Consoles of source `id` and of its databases with an open transaction.
    pub(super) fn source_tx_risks(&self, id: &str) -> Vec<String> {
        self.consoles
            .iter()
            .filter(|c| c.in_tx)
            .filter(|c| {
                c.source == id
                    || self
                        .src_index(&c.source)
                        .is_some_and(|i| self.sources[i].parent.as_deref() == Some(id))
            })
            .map(|c| format!("{}: open transaction", c.name))
            .collect()
    }

    fn quit_risks(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (ci, c) in self.consoles.iter().enumerate() {
            if let Some(why) = self.console_unsaved(ci) {
                out.push(format!("{}: {why}", c.name));
            }
            if c.file.is_some()
                && c.editor != c.saved_text
                && (c.no_write.is_some() || c.save_failed)
            {
                out.push(format!("{}: its text could not be saved", c.name));
            }
            let write = c.chain_current.as_ref().is_some_and(|st| {
                self.console_source(ci)
                    .is_some_and(|si| !db::dialect(self.sources[si].ds.kind).is_read(&st.text))
            });
            if write {
                out.push(format!("{}: a write is still running", c.name));
            }
        }
        for why in self.tab_unsaved(&Tab::Settings) {
            out.push(format!("Settings: {why}"));
        }
        if self
            .dialogs
            .import_dlg
            .as_ref()
            .is_some_and(|d| d.run.is_some())
        {
            out.push("an import is still running (it is rolled back)".into());
        }
        out
    }

    /// Do `l`, or ask first when it would lose something.
    pub(super) fn leave(&mut self, ctx: &egui::Context, l: Leave) {
        let risks = self.leave_risks(&l);
        if risks.is_empty() {
            self.do_leave(ctx, l);
        } else {
            self.ask_leave(l, &risks);
        }
    }

    pub(super) fn ask_leave(&mut self, l: Leave, risks: &[String]) {
        let source_id = match &l {
            Leave::Disconnect(id) => id.clone(),
            Leave::Bind { console, .. } => self
                .find_console(*console)
                .map(|ci| self.consoles[ci].source.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        self.dialogs.confirm = Some(Confirm {
            title: l.labels().0.into(),
            what: confirm::ConfirmWhat::Leave(l),
            reason: "An open transaction is rolled back and staged edits are dropped. Cancel to \
                     commit, submit or save first."
                .into(),
            sql: risks.join("\n"),
            rows: None,
            source_id,
            findings: Vec::new(),
            offer_skip: false,
            skip: false,
        });
        self.ctx.request_repaint();
    }

    /// `l` without asking (nothing at risk, or confirmed).
    pub(super) fn do_leave(&mut self, ctx: &egui::Context, l: Leave) {
        match l {
            Leave::Quit => {
                self.leave_ok = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            // The dock tree may be in use: closed by the next `sync_dock`.
            Leave::CloseTab(tab) => self.tab_op(tabs::TabOp::Close(tab)),
            Leave::CloseResult(uid) => {
                if let Some((ci, ti)) = self.find_result(uid) {
                    self.close_result(ci, ti);
                }
            }
            Leave::Disconnect(id) => {
                if let Some(si) = self.src_index(&id) {
                    // X13: an open explorer node stays disconnected (it used
                    // to connect again at once).
                    self.tree.hold(&id);
                    self.disconnect_source(si);
                }
            }
            Leave::Bind { console, source } => {
                if let Some(ci) = self.find_console(console) {
                    self.bind_console(ci, &source);
                }
            }
        }
    }

    /// The dock's own × on a tab: closes, or asks and stays.
    pub(super) fn on_tab_close(&mut self, tab: Tab) -> OnCloseResponse {
        let l = Leave::CloseTab(tab);
        let risks = self.leave_risks(&l);
        if risks.is_empty() {
            return self.close_tab(tab);
        }
        self.ask_leave(l, &risks);
        OnCloseResponse::Ignore
    }

    /// Close result `ti` of console `ci` for the user.
    pub(super) fn ask_close_result(&mut self, ci: usize, ti: usize) {
        if let Some(uid) = self.consoles[ci].tabs.get(ti).map(|t| t.uid) {
            let ctx = self.ctx.clone();
            self.leave(&ctx, Leave::CloseResult(uid));
        }
    }

    /// Point console `ci` at source `id` for the user.
    pub(super) fn ask_bind(&mut self, ci: usize, id: &str) {
        if self.consoles[ci].source == id {
            return;
        }
        let ctx = self.ctx.clone();
        let l = Leave::Bind {
            console: self.consoles[ci].uid,
            source: id.to_owned(),
        };
        self.leave(&ctx, l);
    }

    /// Every frame: the window was asked to close. Kept open with the
    /// question when work would go (never in demo / screenshot runs).
    pub(super) fn gate_quit(&mut self, ctx: &egui::Context) {
        if !self.persist || self.leave_ok {
            mac_menu::set_at_risk(false);
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            self.autosave_consoles(ctx, true);
            let risks = self.quit_risks();
            if !risks.is_empty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.ask_leave(Leave::Quit, &risks);
            }
        }
        mac_menu::set_at_risk(!self.quit_risks().is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(std::path::PathBuf);
    impl Temp {
        fn new() -> Self {
            let d = std::env::temp_dir().join(format!("dbreak-leave-{}", wsp::new_id()));
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn app(dir: &std::path::Path) -> (egui::Context, DBreakApp) {
        let ctx = egui::Context::default();
        let app = DBreakApp::new_in(&ctx, "leave".into(), true, false, Some(dir.to_owned()));
        (ctx, app)
    }

    fn closes(ctx: &egui::Context, app: &mut DBreakApp) -> (bool, bool) {
        let mut input = egui::RawInput::default();
        if let Some(v) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            v.events.push(egui::ViewportEvent::Close);
        }
        let mut out = ctx.run_ui(input, |ui| app.gate_quit(ui.ctx()));
        out.textures_delta.clear();
        let cmds = &out.viewport_output[&egui::ViewportId::ROOT].commands;
        (
            cmds.contains(&egui::ViewportCommand::CancelClose),
            app.dialogs.confirm.is_some(),
        )
    }

    /// Review H16: quitting with a transaction open asks; confirmed, it goes.
    #[test]
    fn quitting_with_an_open_transaction_asks_first() {
        let dir = Temp::new();
        let (ctx, mut app) = app(dir.0.as_path());
        app.persist = true;
        assert_eq!(closes(&ctx, &mut app), (false, false), "nothing at risk");
        app.consoles[0].in_tx = true;
        assert_eq!(closes(&ctx, &mut app), (true, true));
        app.dialogs.confirm = None;
        app.do_leave(&ctx, Leave::Quit);
        assert_eq!(closes(&ctx, &mut app), (false, false), "confirmed");
        app.persist = false;
    }

    /// Closing, disconnecting and rebinding ask for an open transaction and
    /// change nothing until confirmed.
    #[test]
    fn closing_and_rebinding_ask_before_a_rollback() {
        let dir = Temp::new();
        let (ctx, mut app) = app(dir.0.as_path());
        app.push_console("second".into(), String::new(), "a".into());
        let ci = app.consoles.len() - 1;
        let uid = app.consoles[ci].uid;
        app.consoles[ci].in_tx = true;
        let n = app.consoles.len();
        assert!(matches!(
            app.on_tab_close(Tab::Console(uid)),
            OnCloseResponse::Ignore
        ));
        assert_eq!(app.consoles.len(), n);
        assert!(app.dialogs.confirm.take().is_some());

        app.ask_bind(ci, "b");
        assert_eq!(app.consoles[ci].source, "a", "not moved before the answer");
        assert!(app.dialogs.confirm.take().is_some());
        app.do_leave(
            &ctx,
            Leave::Bind {
                console: uid,
                source: "b".into(),
            },
        );
        assert_eq!(app.consoles[ci].source, "b");
        assert!(!app.consoles[ci].in_tx);
        app.ask_bind(ci, "a");
        assert_eq!(app.consoles[ci].source, "a", "nothing at risk: at once");
    }

    /// Review H15 / M4: a console file someone else changed is not written
    /// over, and an unreadable one is not replaced by an empty console.
    #[test]
    fn a_console_never_writes_over_a_file_it_does_not_know() {
        let dir = Temp::new();
        let q = dir.0.as_path().join("queries");
        std::fs::create_dir_all(&q).unwrap();
        std::fs::write(q.join("a.sql"), "select 1").unwrap();
        std::fs::write(q.join("bad.sql"), b"select '\xe9'").unwrap();
        let (_ctx, mut app) = app(dir.0.as_path());
        app.open_query("a.sql");
        let ci = app.consoles.len() - 1;
        app.consoles[ci].editor = "select 2".into();
        std::fs::write(q.join("a.sql"), "select theirs").unwrap();
        assert_eq!(app.write_console(ci), Ok(Some("a_2.sql".into())));
        assert_eq!(
            std::fs::read_to_string(q.join("a.sql")).unwrap(),
            "select theirs"
        );
        assert_eq!(
            std::fs::read_to_string(q.join("a_2.sql")).unwrap(),
            "select 2"
        );
        app.open_query("bad.sql");
        let ci = app.consoles.len() - 1;
        assert!(app.consoles[ci].editor.starts_with("select '"));
        assert_eq!(
            std::fs::read(q.join("bad.sql.bad")).unwrap(),
            b"select '\xe9'"
        );
        // Text that cannot be written keeps its console open.
        app.consoles[ci].editor = "more".into();
        app.consoles[ci].no_write = Some("test".into());
        assert!(!app.close_console(ci));
    }
}
