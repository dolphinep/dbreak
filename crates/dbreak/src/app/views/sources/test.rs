//! Test connection: the stage report under the form and the background
//! run of the editor's draft.

use super::*;

/// The result of the last Test connection: spinner, or the stages table.
pub(super) fn test_report(ui: &mut egui::Ui, e: &SourceEditor, p: &Palette) {
    match &e.test {
        TestState::Idle => {}
        TestState::Running(_) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("testing…").color(p.text_dim));
            });
        }
        TestState::Done(report) => {
            let ok = report.ok();
            let (fg, bg) = if ok {
                (p.success, p.row_inserted)
            } else {
                (p.danger, p.danger_bg)
            };
            w::callout(ui, fg, bg, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let (ic, head) = match (ok, &report.version, report.failed()) {
                        (true, Some(v), _) => (icon::CHECK_CIRCLE, format!("Connected · {v}")),
                        (_, _, Some(f)) => (icon::WARNING_CIRCLE, format!("Failed at {}", f.name)),
                        _ => (icon::CHECK_CIRCLE, "Connected".to_owned()),
                    };
                    ui.label(RichText::new(ic).color(fg));
                    ui.label(RichText::new(head).strong());
                });
                egui::Grid::new("test-stages")
                    .num_columns(3)
                    .spacing([S2, 2.0])
                    .show(ui, |ui| {
                        for st in &report.stages {
                            let (ic, c) = match st.result {
                                Ok(_) => (icon::CHECK, p.success),
                                Err(_) => (icon::X, p.danger),
                            };
                            ui.label(RichText::new(format!("{ic}  {}", st.name)).color(c));
                            ui.label(
                                RichText::new(format!("{} ms", st.ms))
                                    .color(p.text_dim)
                                    .size(FS_SMALL),
                            );
                            let text = match &st.result {
                                Ok(t) => t.clone(),
                                Err(e) => clip_error(e),
                            };
                            ui.label(RichText::new(text).size(FS_SMALL).color(
                                if st.result.is_ok() {
                                    p.text_dim
                                } else {
                                    p.text
                                },
                            ));
                            ui.end_row();
                        }
                    });
            });
        }
    }
}

impl DBreakApp {
    /// Run "Test connection" for the editor's draft on a background thread.
    /// X12: the same validation as Save first: with errors nothing runs,
    /// every field shows its error and the first one gets the focus.
    pub(in crate::app) fn start_test(&mut self) {
        let Some(e) = self.dialogs.source_editor.as_mut() else {
            return;
        };
        if !e.check_all() {
            e.test = TestState::Idle;
            return;
        }
        let Some(e) = self.dialogs.source_editor.as_ref() else {
            return;
        };
        let ds = match e.built() {
            Ok(d) => d,
            Err(err) => {
                if let Some(e) = self.dialogs.source_editor.as_mut() {
                    e.test = TestState::Done(db::TestReport {
                        version: None,
                        stages: vec![db::TestStage {
                            name: "settings",
                            ms: 0,
                            result: Err(err),
                        }],
                    });
                }
                return;
            }
        };
        let pw = if e.password_changed {
            e.password.clone()
        } else {
            let id = e.editing.clone().unwrap_or_default();
            self.src_index(&id)
                .and_then(|si| self.known_password(si))
                .unwrap_or_default()
        };
        let mut info = ConnectionInfo::from_source(&ds, pw);
        info.read_only = true;
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        crate::logging::spawn("test-connection", move || {
            tx.send(db::test_connection_stages(&info))
                .log_debug("connection test: editor closed");
            ctx.request_repaint();
        });
        if let Some(e) = self.dialogs.source_editor.as_mut() {
            e.test = TestState::Running(rx);
        }
    }
}
