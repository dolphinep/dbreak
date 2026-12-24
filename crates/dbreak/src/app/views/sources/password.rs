//! X8: the Password rows of the connection editor (keychain / ask /
//! session / command) and the password command test.

use super::editor::{EditorCx, EditorOut, cell, errors_under, field, label};
use super::*;

/// Where the password comes from (4 ways), then the command or the
/// password field with its storage note.
pub(super) fn password_rows(
    ui: &mut egui::Ui,
    e: &mut SourceEditor,
    cx: &EditorCx,
    errs: &[FieldError],
    out: &mut EditorOut,
) {
    let p = cx.p;
    let persistent = cx.persistent;
    let file_backend = cx.file_backend;
    let secrets_note = cx.secrets_note;
    // X8: where the password comes from (4 ways).
    label(ui, p, "Password");
    ui.horizontal(|ui| {
                                let opts: Vec<(wsp::PwKind, &str, bool, &str)> = wsp::PwKind::ALL
                                    .iter()
                                    .map(|&k| {
                                        let (on, tip) = match k {
                                            wsp::PwKind::Keychain => (
                                                persistent,
                                                if file_backend {
                                                    "saved in the encrypted master password file on Save (no usable OS keychain)"
                                                } else {
                                                    "saved in the OS keychain on Save; the OS may ask once per session when connecting"
                                                },
                                            ),
                                            wsp::PwKind::Ask => (
                                                true,
                                                "asked for when connecting (remember for this session optional); nothing is saved",
                                            ),
                                            wsp::PwKind::Session => (
                                                true,
                                                "kept in memory until DBreak quits; asked for again next start",
                                            ),
                                            wsp::PwKind::Command => (
                                                true,
                                                "a command prints the password (AWS RDS IAM token, op read, vault …); run on every connect, never saved",
                                            ),
                                        };
                                        (k, k.label(), on, tip)
                                    })
                                    .collect();
                                if w::segmented(ui, &mut e.pw_kind, &opts) {
                                    e.cmd_test = CmdTest::Idle;
                                }
                            });
    ui.end_row();
    if e.pw_kind == wsp::PwKind::Command {
        label(ui, p, "Command");
        cell(ui, |ui| {
            let r = field(
                ui,
                p,
                &mut e.inline,
                errs,
                Field::PasswordCommand,
                egui::TextEdit::multiline(&mut e.pw_cmd)
                    .font(TextStyle::Monospace)
                    .desired_rows(2)
                    .hint_text(w::hint("aws rds generate-db-auth-token --hostname %HOSTNAME% --port %PORT% --username %USERNAME% --region ap-southeast-1"))
                    .desired_width(300.0),
            )
            .on_hover_text(
                "runs through sh -c (cmd /C on Windows) on every connect; the first line it prints is the password",
            );
            // Enter in this multi-line field is a new line, not Save & connect.
            let id = r.id;
            ui.ctx()
                .data_mut(|d| d.insert_temp(editor::multiline_id(), id));
            errors_under(ui, p, &e.inline, errs, &[Field::PasswordCommand]);
        });
        ui.end_row();
        ui.label("");
        ui.horizontal(|ui| {
            let running = matches!(e.cmd_test, CmdTest::Running(_));
            if ui
                .add_enabled(
                    !running && !e.pw_cmd.trim().is_empty(),
                    egui::Button::new(format!("{}  Test", icon::PLAY)),
                )
                .on_hover_text("run it now and show only whether it printed a password")
                .clicked()
            {
                out.do_cmd_test = true;
            }
            match &e.cmd_test {
                CmdTest::Idle => {}
                CmdTest::Running(_) => {
                    ui.spinner();
                }
                CmdTest::Done(Ok(n)) => {
                    ui.label(RichText::new(format!("ok ({n} chars)")).color(p.success));
                }
                CmdTest::Done(Err(err)) => {
                    ui.label(RichText::new(clip_error(err)).color(p.danger));
                }
            }
        });
        ui.end_row();
        ui.label("");
        ui.vertical(|ui| {
                                    ui.set_max_width(300.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(
                                                "%HOSTNAME% %PORT% %USERNAME% %DATABASE% are filled in · the first line \
                                                 printed is the password · 30 s timeout · errors go to Problems · \
                                                 minimal environment (PATH, HOME): put AWS_PROFILE=… in the command",
                                            )
                                            .size(FS_SMALL)
                                            .color(p.text_faint),
                                        )
                                        .wrap(),
                                    );
                                });
        ui.end_row();
    } else {
        ui.label("");
        let hint = if e.editing.is_some() && !e.password_changed {
            "unchanged (stored)"
        } else {
            "password"
        };
        if ui
            .add(
                egui::TextEdit::singleline(&mut e.password)
                    .password(true)
                    .hint_text(w::hint(hint))
                    .desired_width(300.0),
            )
            .changed()
        {
            e.password_changed = true;
        }
        ui.end_row();
        ui.label("");
        ui.label(
                                    RichText::new(match (&secrets_note, e.pw_kind) {
                                        (Some(n), _) => n.clone(),
                                        (None, wsp::PwKind::Keychain) if file_backend => {
                                            "kept in the encrypted master password file (written on Save), never in workspace.toml".into()
                                        }
                                        (None, wsp::PwKind::Keychain) if persistent => {
                                            "kept in the OS keychain (written on Save), never in workspace.toml".into()
                                        }
                                        (None, wsp::PwKind::Ask) => {
                                            "asked for on connect; a password typed here is kept for this session".into()
                                        }
                                        (None, _) => "kept for this session only".into(),
                                    })
                                    .size(FS_SMALL)
                                    .color(if secrets_note.is_some() && persistent {
                                        p.yolk_text
                                    } else {
                                        p.text_faint
                                    }),
                                );
        ui.end_row();
    }
}

impl DBreakApp {
    /// X8: run the editor's password command on a background thread; only
    /// "ok (n chars)" or the error comes back, never the value.
    pub(super) fn start_cmd_test(&mut self) {
        let Some(e) = self.dialogs.source_editor.as_mut() else {
            return;
        };
        let cmd = e.pw_cmd.trim().to_owned();
        let vars = crate::secrets::command::Vars {
            host: e.draft.host.clone(),
            port: e.port.trim().parse().unwrap_or(e.draft.kind.default_port()),
            user: e.draft.user.clone(),
            database: e.draft.database.clone(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        crate::logging::spawn("password-command-test", move || {
            let r = crate::secrets::command::run(&cmd, &vars, crate::secrets::command::TIMEOUT)
                .map(|pw| pw.chars().count())
                .map_err(|err| err.to_string());
            tx.send(r).log_warn("report the password command test");
            ctx.request_repaint();
        });
        e.cmd_test = CmdTest::Running(rx);
    }
}
