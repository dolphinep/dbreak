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
        if done || shown.cancel {
            self.dialogs.about_open = false;
        }
    }
}
