//! The SSH tunnel rows of the connection editor (X9 (3): system ssh or
//! the built-in client).

use super::editor::{cell, errors_under, field, label};
use super::*;

/// The SSH toggle, then client / host / user / key file when it is on.
pub(super) fn ssh_rows(ui: &mut egui::Ui, e: &mut SourceEditor, p: &Palette, errs: &[FieldError]) {
    if e.draft.kind.networked() {
        label(ui, p, "SSH");
        ui.checkbox(&mut e.use_ssh, "connect through an SSH tunnel");
        ui.end_row();
    }
    if e.use_ssh && e.draft.kind.networked() {
        // X9 (3): which client opens the tunnel.
        let have_ssh = dbreak_driver::ssh_system::ssh_program().is_some();
        label(ui, p, "  SSH client");
        cell(ui, |ui| {
            let opts = [
                (
                    wsp::SshMode::System,
                    "system ssh",
                    have_ssh || e.ssh.mode == wsp::SshMode::System,
                    if have_ssh {
                        "the ssh program on PATH: ~/.ssh/config aliases, ProxyJump, \
                                             the agent and hardware keys work as in a terminal"
                    } else {
                        "no ssh program on PATH"
                    },
                ),
                (
                    wsp::SshMode::Builtin,
                    "built-in",
                    true,
                    "DBreak's own client: a key file without passphrase, or the \
                                         ssh-agent; ~/.ssh/config is not read",
                ),
            ];
            w::segmented(ui, &mut e.ssh.mode, &opts);
            let note = match (e.ssh.mode, have_ssh) {
                (wsp::SshMode::System, true) => {
                    "runs ssh -N -L without prompts (BatchMode): a key with a \
                                         passphrase must be in the agent"
                }
                (wsp::SshMode::System, false) => {
                    "no ssh program found on PATH: install OpenSSH or use built-in"
                }
                (wsp::SshMode::Builtin, _) => "host key must be in ~/.ssh/known_hosts",
            };
            ui.label(RichText::new(note).size(FS_SMALL).color(
                if e.ssh.mode == wsp::SshMode::System && !have_ssh {
                    p.danger
                } else {
                    p.text_faint
                },
            ));
        });
        ui.end_row();
        let system = e.ssh.mode == wsp::SshMode::System;
        label(ui, p, "  SSH host");
        cell(ui, |ui| {
            ui.horizontal(|ui| {
                field(
                    ui,
                    p,
                    &mut e.inline,
                    errs,
                    Field::SshHost,
                    egui::TextEdit::singleline(&mut e.ssh.host)
                        .hint_text(w::hint(if system {
                            "bastion.example.com or a ~/.ssh/config alias"
                        } else {
                            "bastion.example.com"
                        }))
                        .desired_width(220.0),
                );
                ui.label(RichText::new("port").color(p.text_dim));
                field(
                    ui,
                    p,
                    &mut e.inline,
                    errs,
                    Field::SshPort,
                    egui::TextEdit::singleline(&mut e.ssh_port).desired_width(56.0),
                );
            });
            errors_under(ui, p, &e.inline, errs, &[Field::SshHost, Field::SshPort]);
        });
        ui.end_row();
        label(ui, p, "  SSH user");
        cell(ui, |ui| {
            field(
                ui,
                p,
                &mut e.inline,
                errs,
                Field::SshUser,
                egui::TextEdit::singleline(&mut e.ssh.user)
                    .hint_text(w::hint(if system {
                        "empty: from ~/.ssh/config"
                    } else {
                        ""
                    }))
                    .desired_width(300.0),
            );
            errors_under(ui, p, &e.inline, errs, &[Field::SshUser]);
        });
        ui.end_row();
        label(ui, p, "  Key file");
        cell(ui, |ui| {
            field(
                ui,
                p,
                &mut e.inline,
                errs,
                Field::SshKey,
                egui::TextEdit::singleline(&mut e.ssh.key_path)
                    .hint_text(w::hint(if system {
                        "empty: ~/.ssh/config and the agent"
                    } else {
                        "~/.ssh/id_ed25519 — empty: ssh-agent"
                    }))
                    .desired_width(300.0),
            );
            errors_under(ui, p, &e.inline, errs, &[Field::SshKey]);
        });
        ui.end_row();
        ui.label("");
        ui.label(
            RichText::new("DB host / port are as seen from the SSH server")
                .size(FS_SMALL)
                .color(p.text_faint),
        );
        ui.end_row();
    }
}
