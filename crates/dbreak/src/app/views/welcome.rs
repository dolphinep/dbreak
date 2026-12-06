//! X2: the first-run Welcome tab (shown when the workspace has no data
//! sources) and the keyboard cheat sheet (`Cmd::CheatSheet`, ⌘?).

use egui::{CornerRadius, Frame, Margin, RichText, Sense, Stroke, vec2};

use super::*;
use crate::keymap::{self as km, Area};
use crate::ui::tokens::{self, FS_HEADING, RADIUS, S4, semibold};

/// The Docker demo database of `demo/up.sh` (local only, documented creds).
const DEMO_ID: &str = "demo-pg";

impl DBreakApp {
    pub(super) fn welcome_tab(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let mut act: Option<shell::Action> = None;
        let mut demo = false;
        let mut cheat = false;
        egui::ScrollArea::vertical()
            .id_salt("welcome_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let w = ui.available_width().min(720.0);
                let pad = ((ui.available_width() - w) / 2.0).max(S4);
                Frame::new()
                    .inner_margin(Margin {
                        left: pad as i8,
                        right: 0,
                        top: 40,
                        bottom: 24,
                    })
                    .show(ui, |ui| {
                        ui.set_max_width(w);
                        ui.horizontal(|ui| {
                            if let Some(tex) = &self.logo {
                                ui.add(
                                    egui::Image::from_texture(tex)
                                        .fit_to_exact_size(vec2(40.0, 40.0)),
                                );
                            }
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("Welcome to DBreak")
                                        .family(semibold())
                                        .size(FS_HEADING + 8.0),
                                );
                                ui.label(
                                    RichText::new(
                                        "A database IDE, freshly served. Connect a database to start.",
                                    )
                                    .color(p.text_dim),
                                );
                            });
                        });
                        ui.add_space(28.0);
                        let card_w = (w - S3) / 2.0;
                        let cards: [(&str, &str, &str, u8); 4] = [
                            (
                                icon::PLUGS_CONNECTED,
                                "Connect a database",
                                "PostgreSQL, MySQL or SQLite, over SSH if needed",
                                0,
                            ),
                            (
                                icon::COFFEE,
                                "Open the demo database",
                                "the breakfast shop from demo/up.sh (Docker, 127.0.0.1:55439)",
                                1,
                            ),
                            (
                                icon::PALETTE,
                                "Import a VS Code theme",
                                ".json or .tmTheme; or pick one of 11 presets in Settings",
                                2,
                            ),
                            (
                                icon::KEYBOARD,
                                "Keyboard cheat sheet",
                                &cheat_hint(ui.ctx()),
                                3,
                            ),
                        ];
                        for row in cards.chunks(2) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = S3;
                                for &(glyph, title, sub, k) in row {
                                    if welcome_card(ui, card_w, glyph, title, sub, k == 0)
                                        .clicked()
                                    {
                                        match k {
                                            0 => act = Some(shell::Action::NewSource),
                                            1 => demo = true,
                                            2 => act = Some(shell::Action::ImportTheme),
                                            _ => cheat = true,
                                        }
                                    }
                                }
                            });
                            ui.add_space(S3);
                        }
                        ui.add_space(S3);
                        ui.label(RichText::new("Good to know").family(semibold()));
                        ui.add_space(S1);
                        for (what, cmd) in [
                            ("Search commands, tables and settings", km::Cmd::Palette),
                            ("Run the statement at the caret", km::Cmd::Run),
                            ("Settings: themes, fonts, density", km::Cmd::Settings),
                            ("New console", km::Cmd::NewConsole),
                        ] {
                            ui.horizontal(|ui| {
                                w::key_hint(ui, &km::label(ui.ctx(), cmd));
                                ui.label(RichText::new(what).color(p.text_dim));
                            });
                        }
                    });
            });
        if demo {
            self.open_demo_source();
        }
        if cheat {
            self.cheat_sheet = true;
        }
        if let Some(a) = act {
            let ctx = ui.ctx().clone();
            self.run_action(&ctx, a);
        }
    }

    /// Add the Docker demo database (unsaved, password in memory) and bind
    /// the active console to it.
    pub(super) fn open_demo_source(&mut self) {
        if self.src_index(DEMO_ID).is_none() {
            let ds = DataSource {
                id: DEMO_ID.into(),
                name: "breakfast (demo)".into(),
                host: "127.0.0.1".into(),
                port: 55439,
                user: "breakfast".into(),
                database: "breakfast".into(),
                group: Group::Dev,
                ..Default::default()
            };
            self.secrets.remember(DEMO_ID, "breakfast".into());
            let ctx = self.ctx.clone();
            self.sources.insert(0, SourceState::new(ds, false, &ctx));
            self.log(
                "demo database added for this session (start it with demo/up.sh)".to_owned(),
                false,
            );
        }
        self.bind_console(self.active, DEMO_ID);
        self.show_welcome = false;
    }

    /// ⌘? — every command with its current chords, by area.
    pub(super) fn cheat_sheet_window(&mut self, ctx: &egui::Context) {
        if !self.cheat_sheet {
            return;
        }
        let keymap = km::of(ctx);
        let p = tokens::active();
        let list_h = (ctx.content_rect().height() - 200.0).clamp(240.0, 620.0);
        let mut close = false;
        let shown = crate::ui::dialog::modal(
            ctx,
            "cheat_sheet",
            icon::KEYBOARD,
            "Keyboard shortcuts",
            crate::ui::dialog::W_L,
            true,
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("cheat_scroll")
                    .max_height(list_h)
                    .show(ui, |ui| {
                        ui.columns(2, |cols| {
                            for (n, area) in Area::ALL.iter().enumerate() {
                                let ui = &mut cols[usize::from(n >= 3)];
                                ui.add_space(S2);
                                ui.label(
                                    RichText::new(area.label())
                                        .family(semibold())
                                        .color(p.text_dim),
                                );
                                for d in km::DEFS.iter().filter(|d| d.area == *area) {
                                    let chords = keymap.chords(d.cmd);
                                    let Some(c) = chords.first() else {
                                        continue;
                                    };
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(d.label).size(FS_SMALL));
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                w::key_hint(ui, &c.label());
                                            },
                                        );
                                    });
                                }
                            }
                        });
                    });
                crate::ui::dialog::footer(ui, |ui| {
                    if crate::ui::dialog::primary(ui, "Done", true, false).clicked() {
                        close = true;
                    }
                    if crate::ui::dialog::secondary(ui, "Edit keymap…").clicked() {
                        close = true;
                        self.open_settings(Some(settings_page::Page::Keymap));
                    }
                });
            },
        );
        if shown.cancel || close {
            self.cheat_sheet = false;
        }
    }
}

fn cheat_hint(ctx: &egui::Context) -> String {
    match km::label(ctx, km::Cmd::CheatSheet) {
        k if k.is_empty() => "every shortcut on one page".to_owned(),
        k => format!("every shortcut on one page ({k})"),
    }
}

/// A clickable card: icon, title, one line below.
fn welcome_card(
    ui: &mut egui::Ui,
    width: f32,
    glyph: &str,
    title: &str,
    sub: &str,
    primary: bool,
) -> egui::Response {
    let p = pal(ui);
    let (rect, r) = ui.allocate_exact_size(vec2(width, 76.0), Sense::click());
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if r.hovered() { p.surface2 } else { p.surface };
    let stroke = if primary {
        p.accent
    } else if r.hovered() {
        p.border_strong
    } else {
        p.border
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(RADIUS + 2),
        fill,
        Stroke::new(1.0, stroke),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.left_center() + vec2(22.0, 0.0),
        egui::Align2::LEFT_CENTER,
        glyph,
        egui::FontId::proportional(24.0),
        if primary { p.accent_text } else { p.text_dim },
    );
    painter.text(
        rect.left_top() + vec2(58.0, 18.0),
        egui::Align2::LEFT_TOP,
        title,
        egui::FontId::new(14.0, semibold()),
        p.text,
    );
    let sub = painter.layout(
        sub.to_owned(),
        egui::FontId::proportional(FS_SMALL),
        p.text_dim,
        width - 72.0,
    );
    painter.galley(rect.left_top() + vec2(58.0, 40.0), sub, p.text_dim);
    r
}
