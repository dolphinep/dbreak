//! X8: Settings → Security (where saved passwords live: OS keychain,
//! master-password file or nowhere; force the file; unlock / lock) and
//! Settings → Data sources (the source list + "Import from…" DataGrip /
//! DBeaver / TablePlus with a preview). Imported sources never carry a
//! password and always start as "Ask each time".

use egui::{Margin, RichText};

use crate::ui::tokens::S4;

use super::*;
use crate::connimport::{self as ci, App as ImportApp, Imported};
use crate::secrets::Backend;

/// One row of the import preview.
pub(super) struct ImportRow {
    pub src: Imported,
    pub pick: bool,
    /// Already in this workspace (host + port + database + user).
    pub dup: bool,
}

/// The "Import connections" window.
pub(super) struct ConnImport {
    pub app: ImportApp,
    pub path: String,
    pub rows: Vec<ImportRow>,
    pub error: Option<String>,
    /// Paths found for this app on this machine.
    pub found: Vec<std::path::PathBuf>,
}

fn home() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
}

/// `$HOME/…` → `~/…` for display.
fn tilde(p: &std::path::Path) -> String {
    let s = p.display().to_string();
    match home().map(|h| h.display().to_string()) {
        Some(h) if !h.is_empty() && s.starts_with(&h) => format!("~{}", &s[h.len()..]),
        _ => s,
    }
}

impl DBreakApp {
    // ------------------------------------------------------------ security

    pub(super) fn security_page(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let dim = |t: &str| RichText::new(t).color(p.text_dim);
        egui::Grid::new("security_grid")
            .num_columns(2)
            .spacing([S4, S2 + 2.0])
            .show(ui, |ui| {
                ui.label(dim("Saved passwords"));
                ui.horizontal(|ui| {
                    let (glyph, col) = match self.secrets.backend() {
                        Backend::Keychain => (icon::KEY, p.success),
                        Backend::File if self.secrets.locked() => (icon::LOCK_KEY, p.yolk_text),
                        Backend::File => (icon::LOCK_KEY_OPEN, p.success),
                        Backend::Memory => (icon::WARNING, p.yolk_text),
                    };
                    ui.label(RichText::new(glyph).color(col));
                    ui.label(RichText::new(self.secrets.backend_label()).strong());
                });
                ui.end_row();
                if let Some(n) = &self.secrets.note {
                    ui.label("");
                    ui.label(RichText::new(n).size(FS_SMALL).color(p.yolk_text));
                    ui.end_row();
                }
                if let Some(f) = self.secrets.file_path().map(tilde) {
                    ui.label(dim("Master password file"));
                    ui.add(egui::Label::new(RichText::new(f).monospace().color(p.text)).wrap());
                    ui.end_row();
                    ui.label("");
                    let mut force = self.secrets.backend() == Backend::File;
                    let keychain_ok = crate::env::var_os("NO_KEYCHAIN").is_none();
                    let r = ui
                        .add_enabled(
                            keychain_ok,
                            egui::Checkbox::new(
                                &mut force,
                                "Use a master password file even when a keychain exists",
                            ),
                        )
                        .on_hover_text(
                            "\"Save in keychain\" then writes to the encrypted file; \
                             passwords already in the keychain stay there until a source is saved again",
                        );
                    if r.changed() {
                        self.secrets.set_force_file(force);
                        let prefs = crate::secrets::SecurityPrefs {
                            force_master_file: force,
                        };
                        if self.ws_dir.is_some()
                            && let Some(root) = crate::workspace::config_root()
                        {
                            prefs.save(&root).log_warn("save security.toml");
                        }
                        self.log(
                            format!("saved passwords: {}", self.secrets.backend_label()),
                            false,
                        );
                    }
                    ui.end_row();
                }
                if self.secrets.backend() == Backend::File {
                    ui.label("");
                    ui.horizontal(|ui| {
                        if self.secrets.locked() {
                            let label = if self.secrets.file_exists() {
                                "Unlock…"
                            } else {
                                "Set master password…"
                            };
                            if ui.button(format!("{}  {label}", icon::LOCK_KEY_OPEN)).clicked() {
                                self.open_master_prompt(String::new());
                            }
                        } else if ui
                            .button(format!("{}  Lock now", icon::LOCK_KEY))
                            .on_hover_text(
                                "forget the key; passwords already used this session stay in memory",
                            )
                            .clicked()
                        {
                            self.secrets.lock();
                        }
                        if let Some(n) = self.secrets.file_entries() {
                            ui.label(dim(&format!("{n} saved")));
                        }
                        if self.secrets.pending() > 0 {
                            ui.label(
                                RichText::new(format!(
                                    "{} waiting for the master password",
                                    self.secrets.pending()
                                ))
                                .color(p.yolk_text),
                            );
                        }
                    });
                    ui.end_row();
                }
            });
        ui.add_space(S4);
        ui.label(
            RichText::new("Per data source")
                .family(crate::ui::tokens::semibold())
                .color(p.text),
        );
        ui.add_space(S1);
        for (mode, what) in [
            (
                "Save in keychain",
                "the OS keychain (macOS Keychain, Windows Credential Manager, Secret Service); \
                 without one, the encrypted master password file above",
            ),
            ("Ask each time", "nothing saved; asked on connect"),
            ("This session only", "memory until DBreak quits"),
            (
                "Command",
                "a command prints it on every connect (RDS IAM token, op read, vault); never saved",
            ),
        ] {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(mode).strong().color(p.text));
                ui.label(dim(what));
            });
        }
        ui.add_space(S2);
        ui.label(
            RichText::new(
                "workspace.toml never holds a password. The file is argon2id + XChaCha20-Poly1305; \
                 there is no recovery if the master password is lost. Details: docs/SECRETS.md",
            )
            .size(FS_SMALL)
            .color(p.text_faint),
        );
    }

    // ------------------------------------------------------- data sources

    /// X15 (A2): Settings → Data sources → close idle connections.
    fn idle_close_row(&mut self, ui: &mut egui::Ui) {
        let text = |m: u32| match m {
            0 => "never".to_owned(),
            m if m % 60 == 0 => format!("after {} h unused", m / 60),
            m => format!("after {m} min unused"),
        };
        ui.horizontal(|ui| {
            ui.label("Close idle connections");
            egui::ComboBox::from_id_salt("idle_close_min")
                .selected_text(text(self.connections.idle_close_min))
                .show_ui(ui, |ui| {
                    for m in [5u32, 15, 30, 60, 240, 0] {
                        ui.selectable_value(&mut self.connections.idle_close_min, m, text(m));
                    }
                })
                .response
                .on_hover_text(
                    "Console and explorer connections nobody used for this long are closed \
                     (never one with an open transaction or result, nor an in-memory \
                     database). The console stays bound to its source; the next statement \
                     opens the connection again.",
                );
        });
    }

    pub(super) fn data_sources_page(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        ui.horizontal(|ui| {
            if ui
                .button(format!("{}  New data source…", icon::PLUS))
                .clicked()
            {
                self.open_editor_new();
            }
            ui.menu_button(format!("{}  Import from…", icon::DOWNLOAD_SIMPLE), |ui| {
                for a in ImportApp::ALL {
                    if ui.button(a.label()).clicked() {
                        self.open_conn_import(a);
                        ui.close();
                    }
                }
            });
        });
        ui.add_space(S2);
        ui.label(
            RichText::new(
                "Import reads host, port, user, database, SSH and SSL settings only — never passwords. \
                 Imported sources ask for their password on first connect.",
            )
            .size(FS_SMALL)
            .color(p.text_faint),
        );
        ui.add_space(S3);
        self.idle_close_row(ui);
        ui.add_space(S3);
        let mut edit: Option<usize> = None;
        let mut set_mode: Option<(usize, wsp::AccessMode)> = None;
        egui::Grid::new("ds_list")
            .num_columns(4)
            .striped(true)
            .spacing([S4, S2])
            .show(ui, |ui| {
                // X12: databases of a server source follow their server.
                for (si, s) in self.sources.iter().enumerate() {
                    if s.parent.is_some() {
                        continue;
                    }
                    ui.label(egui::WidgetText::from(sources::source_job(
                        &s.ds,
                        p.text,
                        crate::ui::tokens::FS_BODY,
                    )));
                    ui.label(RichText::new(s.ds.label()).monospace().color(p.text_dim));
                    // X9: the access mode, changed in place.
                    let mut mode = s.ds.access();
                    let opts: Vec<(wsp::AccessMode, &str, bool, &str)> = wsp::AccessMode::ALL
                        .iter()
                        .map(|m| (*m, m.label(), true, m.help()))
                        .collect();
                    if w::segmented(ui, &mut mode, &opts) {
                        set_mode = Some((si, mode));
                    }
                    ui.horizontal(|ui| {
                        let how = if s.saved {
                            s.ds.password_mode.label()
                        } else {
                            "not saved (environment / demo)"
                        };
                        ui.label(RichText::new(how).color(p.text_faint));
                        if s.saved && ui.small_button("Edit…").clicked() {
                            edit = Some(si);
                        }
                    });
                    ui.end_row();
                }
            });
        if let Some((si, mode)) = set_mode {
            self.set_source_access(si, mode);
        }
        if let Some(si) = edit {
            self.open_editor(si);
        }
        ui.add_space(S2);
        ui.label(
            RichText::new(
                "Access: read-only refuses every write (and the server session is read-only), \
                 read-write runs DML after a confirmation and refuses DDL, full runs everything \
                 and confirms destructive statements. See docs/SAFETY.md.",
            )
            .size(FS_SMALL)
            .color(p.text_faint),
        );
    }

    // -------------------------------------------------------------- import

    pub(super) fn open_conn_import(&mut self, app: ImportApp) {
        let found = home().map(|h| ci::candidates(app, &h)).unwrap_or_default();
        let path = found
            .first()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.dialogs.conn_import = Some(ConnImport {
            app,
            path,
            rows: Vec::new(),
            error: None,
            found,
        });
        if self
            .dialogs
            .conn_import
            .as_ref()
            .is_some_and(|c| !c.path.is_empty())
        {
            self.load_conn_import();
        }
    }

    /// Parse the chosen file into the preview (reads that file only).
    pub(super) fn load_conn_import(&mut self) {
        let existing: Vec<DataSource> = self.sources.iter().map(|s| s.ds.clone()).collect();
        let Some(c) = self.dialogs.conn_import.as_mut() else {
            return;
        };
        c.rows.clear();
        c.error = None;
        let path = std::path::PathBuf::from(c.path.trim());
        match ci::read_file(c.app, &path) {
            Ok(rows) => {
                let dups = ci::duplicates(&existing, &rows);
                c.rows = rows
                    .into_iter()
                    .zip(dups)
                    .map(|(src, dup)| ImportRow {
                        pick: !dup && !src.note.starts_with("skipped"),
                        dup,
                        src,
                    })
                    .collect();
            }
            Err(e) => c.error = Some(e.to_string()),
        }
    }

    fn do_conn_import(&mut self) {
        let Some(c) = self.dialogs.conn_import.take() else {
            return;
        };
        let mut names = Vec::new();
        for r in c.rows.into_iter().filter(|r| r.pick && !r.dup) {
            let ds = r.src.to_source(crate::workspace::new_id());
            names.push(ds.name.clone());
            let s = SourceState::new(ds, true, &self.ctx);
            self.sources.push(s);
        }
        if self.active_source.is_empty()
            && let Some(s) = self.sources.first()
        {
            self.active_source = s.ds.id.clone();
        }
        self.log(
            format!(
                "imported {} data source(s) from {}: {} (passwords are asked on connect)",
                names.len(),
                c.app.label(),
                names.join(", ")
            ),
            false,
        );
    }

    pub(super) fn conn_import_window(&mut self, ctx: &egui::Context) {
        if self.dialogs.conn_import.is_none() {
            return;
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        let mut close = false;
        let mut load = false;
        let mut import = false;
        let mut switch: Option<ImportApp> = None;
        let Some(c) = self.dialogs.conn_import.as_mut() else {
            return;
        };
        let shown = crate::ui::dialog::modal(
            ctx,
            "conn_import",
            icon::DOWNLOAD_SIMPLE,
            "Import connections",
            crate::ui::dialog::W_L,
            false,
            |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(20, 0))
                    .show(ui, |ui| {
                        let mut app = c.app;
                        if w::segmented(
                            ui,
                            &mut app,
                            &ImportApp::ALL.map(|a| (a, a.label(), true, a.file_name())),
                        ) {
                            switch = Some(app);
                        }
                        ui.add_space(S2);
                        ui.horizontal(|ui| {
                            let r = ui.add(
                                egui::TextEdit::singleline(&mut c.path)
                                    .font(TextStyle::Monospace)
                                    .hint_text(w::hint(c.app.file_name()))
                                    .desired_width(ui.available_width() - 170.0),
                            );
                            crate::ui::dialog::autofocus(ui, &r);
                            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                load = true;
                            }
                            if ui.button(format!("{}  Browse…", icon::FOLDER_OPEN)).clicked()
                                && let Some(f) = rfd::FileDialog::new().pick_file()
                            {
                                c.path = f.display().to_string();
                                load = true;
                            }
                            if ui.button("Load").clicked() {
                                load = true;
                            }
                        });
                        if c.found.is_empty() {
                            ui.label(
                                RichText::new(format!(
                                    "no {} file found in the usual places; pick one",
                                    c.app.label()
                                ))
                                .size(FS_SMALL)
                                .color(p.text_faint),
                            );
                        }
                        if c.app == ImportApp::DBeaver {
                            ui.label(
                                RichText::new(
                                    "credentials-config.json is not read: DBeaver's passwords stay in DBeaver",
                                )
                                .size(FS_SMALL)
                                .color(p.text_faint),
                            );
                        }
                        ui.add_space(S2);
                        if let Some(e) = &c.error {
                            w::callout(ui, p.danger, p.danger_bg, |ui| {
                                ui.label(clip_error(e));
                            });
                        }
                        egui::ScrollArea::vertical()
                            .max_height(320.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                egui::Grid::new("conn_import_rows")
                                    .num_columns(5)
                                    .striped(true)
                                    .spacing([S3, S1 + 2.0])
                                    .show(ui, |ui| {
                                        for r in &mut c.rows {
                                            let skipped = r.src.note.starts_with("skipped");
                                            ui.add_enabled(
                                                !r.dup && !skipped,
                                                egui::Checkbox::without_text(&mut r.pick),
                                            );
                                            ui.label(RichText::new(&r.src.name).color(p.text));
                                            ui.label(
                                                RichText::new(r.src.kind.label()).color(p.text_dim),
                                            );
                                            let ds = r.src.to_source(String::new());
                                            let mut where_ = ds.label();
                                            if let Some(t) = &ds.ssh {
                                                where_.push_str(&format!("  via ssh {}@{}", t.user, t.host));
                                            }
                                            ui.label(RichText::new(where_).monospace().size(FS_SMALL).color(p.text_dim));
                                            if r.dup {
                                                ui.label(RichText::new("already exists").color(p.yolk_text));
                                            } else if !r.src.note.is_empty() {
                                                ui.label(RichText::new(&r.src.note).size(FS_SMALL).color(p.text_faint));
                                            } else {
                                                ui.label(
                                                    RichText::new(r.src.group.label())
                                                        .size(FS_SMALL)
                                                        .color(p.text_faint),
                                                );
                                            }
                                            ui.end_row();
                                        }
                                    });
                            });
                        ui.add_space(S2);
                        ui.label(
                            RichText::new(
                                "No passwords are imported. Every imported source is set to \"Ask each time\".",
                            )
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
                    });
                crate::ui::dialog::footer(ui, |ui| {
                    let n = c.rows.iter().filter(|r| r.pick && !r.dup).count();
                    if crate::ui::dialog::primary(ui, &format!("Import {n}"), n > 0, false)
                        .clicked()
                    {
                        import = true;
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        close = true;
                    }
                });
            },
        );
        if shown.cancel || close {
            self.dialogs.conn_import = None;
            return;
        }
        if let Some(a) = switch {
            self.open_conn_import(a);
            return;
        }
        if load {
            self.load_conn_import();
        }
        if import {
            self.do_conn_import();
        }
    }

    // ------------------------------------------------------------ problems

    /// X8: password-command failures of the data sources, for Problems.
    pub(super) fn source_problems(&self) -> Vec<(String, String)> {
        self.sources
            .iter()
            .filter_map(|s| {
                let e = s.failed.as_ref()?;
                // X9 (3): ssh failures (system client stderr, built-in
                // login / host key) are listed too.
                (e.starts_with("password command")
                    || e.starts_with("system ssh")
                    || e.starts_with("SSH "))
                .then(|| (s.ds.name.clone(), e.clone()))
            })
            .collect()
    }
}
