//! W1a: About DBreak (logo, version, what the name means). Opened from the
//! top-bar logo or the palette.

use egui::{RichText, vec2};

use super::*;
use crate::ui::tokens::{FS_HEADING, S4};

impl DBreakApp {
    pub(super) fn about_window(&mut self, ctx: &egui::Context) {
        if !self.dialogs.about_open {
            return;
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        let mut done = false;
        let mut copy = false;
        let mut logs = false;
        let mut updates = false;
        let shown = crate::ui::dialog::modal(
            ctx,
            "about",
            "",
            "About DBreak",
            crate::ui::dialog::W_S,
            true,
            |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(S2);
                    if let Some(tex) = &self.logo {
                        ui.add(
                            egui::Image::from_texture(tex).fit_to_exact_size(vec2(112.0, 112.0)),
                        );
                    }
                    ui.add_space(S2);
                    ui.label(
                        RichText::new("DBreak")
                            .family(crate::ui::tokens::semibold())
                            .size(FS_HEADING + 7.0),
                    );
                    ui.label(
                        RichText::new(format!("version {}", build_info::version_line()))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                    ui.add_space(S3);
                    ui.label(
                        "DB + breakfast: a database IDE in Rust, made for the breakfastz channel.",
                    );
                    ui.add_space(S1);
                    ui.label(
                        RichText::new(format!(
                            "PostgreSQL · MySQL · SQLite{} — consoles, an editable grid, ERD, \
                             an assistant and an MCP server.",
                            if cfg!(feature = "duckdb") { " · DuckDB" } else { "" }
                        ))
                        .size(FS_SMALL)
                        .color(p.text_dim),
                    );
                    ui.add_space(S3);
                    ui.label(
                        RichText::new(
                            "An independent study of how database IDEs behave. MIT or Apache-2.0; fonts under the OFL.",
                        )
                        .size(FS_SMALL)
                        .color(p.text_faint),
                    );
                    ui.add_space(S4);
                    // X16: what a bug report needs, from one place.
                    ui.horizontal(|ui| {
                        if ui
                            .button(format!("{}  Copy diagnostics", icon::STETHOSCOPE))
                            .on_hover_text(
                                "Version, OS, display, settings and how many sources of each \
                                 engine. No hosts, users, databases, paths or SQL.",
                            )
                            .clicked()
                        {
                            copy = true;
                        }
                        if ui
                            .button(format!("{}  Open logs folder", icon::FOLDER_OPEN))
                            .clicked()
                        {
                            logs = true;
                        }
                    });
                    if ui
                        .button(format!("{}  Check for updates…", icon::ARROW_CIRCLE_UP))
                        .on_hover_text("asks GitHub for the latest release (only now, when you click)")
                        .clicked()
                    {
                        updates = true;
                    }
                    ui.checkbox(
                        &mut self.dialogs.about_with_log,
                        RichText::new(format!(
                            "add the last {} log lines (names and hosts hidden)",
                            diagnostics::LOG_LINES
                        ))
                        .size(FS_SMALL),
                    );
                    ui.add_space(S3);
                });
                crate::ui::dialog::footer(ui, |ui| {
                    if crate::ui::dialog::primary(ui, "Done", true, false).clicked()
                        || crate::ui::dialog::confirm_key(ui, false)
                    {
                        done = true;
                    }
                });
            },
        );
        if copy {
            let with_log = self.dialogs.about_with_log;
            self.copy_diagnostics(ctx, with_log);
        }
        if logs {
            self.open_logs_folder();
        }
        if updates {
            self.dialogs.about_open = false;
            self.open_updates();
        }
        if done || shown.cancel {
            self.dialogs.about_open = false;
        }
    }
}
