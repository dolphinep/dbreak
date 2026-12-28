//! X2: Settings as an editor-area tab (`Tab::Settings`, ⌘,): a section list
//! on the left (Appearance · Editor · Keymap · Data sources · Security · AI ·
//! MCP; the X8 pages are in `security.rs`) and the page on the
//! right. Appearance has the theme gallery (cards painted from each theme's
//! own colours), Follow OS, import, density, font sizes, focus rings, top
//! bar and title bar; the theme editor edits a copy of the current theme
//! with live preview and contrast badges.

use egui::{Color32, CornerRadius, Frame, Margin, Rect, RichText, Sense, Stroke, pos2, vec2};

use super::appearance::TopBar;
use super::*;
use crate::keymap as km;
use crate::theme::{self as th, Section as TSec, Theme};
use crate::ui::fonts::{MonoFace, UiFace};
use crate::ui::tokens::{self, Density, FS_HEADING, S4};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Page {
    #[default]
    Appearance,
    Editor,
    Keymap,
    Ai,
    Mcp,
    /// X8: the source list + Import from….
    DataSources,
    /// X8: where saved passwords live.
    Security,
    /// Review #23: system ssh and ControlMaster.
    Ssh,
}

impl Page {
    const ALL: [Page; 8] = [
        Page::Appearance,
        Page::Editor,
        Page::Keymap,
        Page::DataSources,
        Page::Ssh,
        Page::Security,
        Page::Ai,
        Page::Mcp,
    ];

    fn label(self) -> (&'static str, &'static str) {
        match self {
            Page::Appearance => (icon::PALETTE, "Appearance"),
            Page::Editor => (icon::FILE_SQL, "Editor"),
            Page::Keymap => (icon::KEYBOARD, "Keymap"),
            Page::Ai => (icon::SPARKLE, "AI"),
            Page::Mcp => (icon::PLUGS, "MCP"),
            Page::DataSources => (icon::DATABASE, "Data sources"),
            Page::Security => (icon::LOCK_KEY, "Security"),
            Page::Ssh => (icon::TERMINAL_WINDOW, "SSH"),
        }
    }
}

/// The theme editor: a working copy previewed live over the whole app.
pub(super) struct ThemeEditor {
    /// The theme before editing (Reset / Close go back to it).
    pub original: Theme,
    /// Id selected before editing.
    pub original_id: String,
    pub work: Theme,
    pub section: TSec,
    pub name: String,
    /// v0.2 memory: an edit waiting to go live (`live_at` = when the last
    /// one did). Every distinct palette made live stays in memory for the
    /// run (`tokens::apply` interns it), so dragging a colour applies at most
    /// every [`LIVE_EVERY`] seconds instead of every frame.
    pub live_due: bool,
    pub live_at: f64,
}

/// Seconds between live previews while a colour is being dragged.
const LIVE_EVERY: f64 = 0.15;

#[derive(Default)]
pub(super) struct SettingsPage {
    pub page: Page,
    pub editor: Option<ThemeEditor>,
    /// X15 (C3): scroll Appearance to the font pickers once (demo).
    pub scroll_to_fonts: bool,
}

/// X15 (C3): ctx temp key of the editor font picker's rect (demo clicks).
pub(in crate::app) fn mono_combo_id() -> egui::Id {
    egui::Id::unique("settings-mono-combo")
}

/// X15 (C3): which font file a row edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FontSlot {
    Ui = 0,
    Mono = 1,
}

impl DBreakApp {
    /// Open (or focus) the Settings tab, optionally at a page.
    pub(super) fn open_settings(&mut self, page: Option<Page>) {
        self.show_settings = true;
        self.focus_tab = Some(Tab::Settings);
        if let Some(p) = page {
            self.settings_page.page = p;
        }
    }

    pub(super) fn settings_tab(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let avail = ui.available_rect_before_wrap();
        let nav_w = 180.0;
        let nav = Rect::from_min_size(avail.min, vec2(nav_w, avail.height()));
        ui.painter().rect_filled(nav, 0.0, p.surface);
        ui.painter()
            .vline(nav.right(), nav.y_range(), Stroke::new(1.0, p.border));
        let mut nav_ui = ui.new_child(egui::UiBuilder::new().max_rect(nav.shrink2(vec2(S2, S3))));
        nav_ui.label(
            RichText::new("SETTINGS")
                .size(FS_SMALL)
                .color(p.text_dim)
                .family(tokens::semibold()),
        );
        nav_ui.add_space(S2);
        for pg in Page::ALL {
            let (glyph, label) = pg.label();
            let on = self.settings_page.page == pg;
            let r = nav_ui.add_sized(
                [nav_w - 2.0 * S2, 28.0],
                egui::Button::selectable(
                    on,
                    RichText::new(format!("{glyph}  {label}")).color(if on {
                        p.text
                    } else {
                        p.text_dim
                    }),
                ),
            );
            if on {
                nav_ui.painter().rect_filled(
                    Rect::from_min_size(r.rect.left_top() + vec2(-S2 + 1.0, 6.0), vec2(2.0, 16.0)),
                    1.0,
                    p.accent,
                );
            }
            if r.clicked() {
                self.settings_page.page = pg;
            }
        }
        let body = Rect::from_min_max(pos2(nav.right() + 1.0, avail.top()), avail.max);
        let mut body_ui = ui.new_child(egui::UiBuilder::new().max_rect(body));
        egui::ScrollArea::vertical()
            .id_salt(("settings_body", self.settings_page.page as u8))
            .auto_shrink([false, false])
            .show(&mut body_ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(24, 16))
                    .show(ui, |ui| {
                        ui.set_max_width(760.0);
                        match self.settings_page.page {
                            Page::Appearance => self.appearance_page(ui),
                            Page::Editor => self.editor_page(ui),
                            Page::Keymap => {
                                heading(ui, "Keymap");
                                let h = (ui.ctx().content_rect().height() - 220.0).max(240.0);
                                self.keymap_body(ui, h);
                            }
                            Page::Ai => {
                                heading(ui, "AI assistant");
                                self.assistant_settings(ui);
                            }
                            Page::Mcp => {
                                heading(ui, "MCP server");
                                self.mcp_settings(ui);
                            }
                            Page::DataSources => {
                                heading(ui, "Data sources");
                                self.data_sources_page(ui);
                            }
                            Page::Security => {
                                heading(ui, "Security");
                                self.security_page(ui);
                            }
                            Page::Ssh => {
                                heading(ui, "SSH");
                                self.ssh_page(ui);
                            }
                        }
                    });
            });
        ui.allocate_rect(avail, Sense::hover());
    }

    fn appearance_page(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        if self.settings_page.editor.is_some() {
            self.theme_editor(ui);
            return;
        }
        heading(ui, "Appearance");
        label(ui, "Theme");
        let themes = self.themes.all();
        let mut pick: Option<String> = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(S3, S3);
            for t in &themes {
                let on = t.meta.id == self.themes.selected;
                if theme_card(ui, t, on).clicked() {
                    pick = Some(t.meta.id.clone());
                }
            }
            // The import card.
            let (rect, r) = ui.allocate_exact_size(vec2(160.0, 122.0), Sense::click());
            let card = Rect::from_min_size(rect.min, vec2(160.0, 100.0));
            let stroke = Stroke::new(
                1.0,
                if r.hovered() {
                    p.accent_text
                } else {
                    p.border_strong
                },
            );
            ui.painter()
                .rect_stroke(card, 6.0, stroke, egui::StrokeKind::Inside);
            ui.painter().text(
                card.center() - vec2(0.0, 10.0),
                egui::Align2::CENTER_CENTER,
                icon::DOWNLOAD_SIMPLE,
                egui::FontId::proportional(22.0),
                p.text_dim,
            );
            ui.painter().text(
                card.center() + vec2(0.0, 18.0),
                egui::Align2::CENTER_CENTER,
                "Import VS Code theme",
                egui::FontId::proportional(12.0),
                p.text_dim,
            );
            ui.painter().text(
                pos2(card.left(), card.bottom() + 6.0),
                egui::Align2::LEFT_TOP,
                ".json / .tmTheme",
                egui::FontId::proportional(12.0),
                p.text_faint,
            );
            if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                let ctx = ui.ctx().clone();
                self.import_theme_dialog(&ctx);
            }
        });
        if let Some(id) = pick {
            self.select_theme(ui.ctx(), &id);
        }
        ui.add_space(S2);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.themes.follow_os, "Follow the OS")
                .on_hover_text("switch between the dark and the light theme with the system");
            ui.label(
                RichText::new(format!(
                    "dark: {} · light: {}",
                    self.theme_name(&self.themes.dark_id),
                    self.theme_name(&self.themes.light_id)
                ))
                .size(FS_SMALL)
                .color(p.text_dim),
            );
            ui.add_space(S3);
            if ui
                .button(format!("{}  Edit a copy…", icon::PENCIL_SIMPLE))
                .on_hover_text(
                    "change any colour of the current theme, preview live, save as a user theme",
                )
                .clicked()
            {
                self.start_theme_editor();
            }
        });
        let warn = th::contrast_warnings(&self.themes.current);
        if warn.is_empty() {
            ui.label(
                RichText::new(format!(
                    "{}  every text / border pair passes WCAG AA",
                    icon::CHECK
                ))
                .size(FS_SMALL)
                .color(p.success),
            );
        }
        for chk in warn {
            ui.label(
                RichText::new(format!(
                    "{}  {}: {} is {:.1}:1 (AA wants {})",
                    icon::WARNING,
                    self.themes.current.meta.name,
                    chk.label(),
                    chk.ratio,
                    chk.min
                ))
                .size(FS_SMALL)
                .color(p.yolk_text),
            );
        }
        for u in &self.themes.user {
            if let Err(e) = &u.theme {
                let f = u
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                ui.label(
                    RichText::new(format!("{}  {f}: {e}", icon::WARNING))
                        .size(FS_SMALL)
                        .color(p.danger),
                );
            }
        }
        ui.label(
            RichText::new(if self.themes.dir.is_some() {
                "user themes: ~/.config/dbreak/themes/*.toml — saved files reload within a second"
            } else {
                "demo run: user themes are not read or written"
            })
            .size(FS_SMALL)
            .color(p.text_faint),
        );

        ui.add_space(S4);
        let mut a = self.themes.appearance;
        egui::Grid::new("appearance_grid")
            .num_columns(2)
            .spacing([S4, S2 + 2.0])
            .show(ui, |ui| {
                label(ui, "Density");
                ui.horizontal(|ui| {
                    for d in Density::ALL {
                        ui.selectable_value(&mut a.density, d, d.label());
                    }
                });
                ui.end_row();
                // X15 (C3): family pickers + a file of your own each.
                let fonts_row = label(ui, "UI font");
                if self.settings_page.scroll_to_fonts {
                    self.settings_page.scroll_to_fonts = false;
                    ui.scroll_to_rect(fonts_row.rect, Some(egui::Align::Center));
                }
                ui.vertical(|ui| {
                    egui::ComboBox::from_id_salt("ui_face")
                        .selected_text(a.ui_face.label())
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            for f in UiFace::ALL.into_iter().chain([UiFace::Custom]) {
                                ui.selectable_value(&mut a.ui_face, f, f.label());
                            }
                        })
                        .response
                        .on_hover_text("menus, labels and grid text; Thai falls back to IBM Plex Sans Thai Looped (Anuphan draws Thai itself)");
                    if a.ui_face == UiFace::Custom {
                        self.font_file_row(ui, FontSlot::Ui);
                    }
                });
                ui.end_row();
                label(ui, "Editor font");
                ui.vertical(|ui| {
                    let combo = egui::ComboBox::from_id_salt("mono_face")
                        .selected_text(a.mono_face.label())
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            for f in MonoFace::ALL.into_iter().chain([MonoFace::Custom]) {
                                ui.selectable_value(&mut a.mono_face, f, f.label());
                            }
                        })
                        .response
                        .on_hover_text("the SQL editor, grid values, the terminal and all code text");
                    // Where the demo clicks to open the list.
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(mono_combo_id(), combo.rect));
                    if a.mono_face == MonoFace::Custom {
                        self.font_file_row(ui, FontSlot::Mono);
                    }
                });
                ui.end_row();
                label(ui, "UI font size");
                ui.horizontal(|ui| {
                    for s in [12.0, 13.0, 14.0] {
                        ui.selectable_value(&mut a.ui_font, s, format!("{s:.0}"));
                    }
                });
                ui.end_row();
                label(ui, "Editor font size");
                ui.add(egui::DragValue::new(&mut a.editor_font).range(10.0..=22.0).speed(0.25).suffix(" pt"));
                ui.end_row();
                label(ui, "Terminal font size");
                ui.add(egui::DragValue::new(&mut a.term_font).range(10.0..=22.0).speed(0.25).suffix(" pt"));
                ui.end_row();
                label(ui, "Focus ring");
                ui.checkbox(&mut a.focus_ring, "2 px ring around the keyboard-focused control");
                ui.end_row();
                label(ui, "Top bar");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.top_bar, TopBar::Slim, "Slim")
                        .on_hover_text("Run / Explain / Auto-Manual in the console toolbar");
                    ui.selectable_value(&mut self.top_bar, TopBar::Classic, "Classic")
                        .on_hover_text("Run / Explain / Auto-Manual / data source in the top bar (before X2)");
                });
                ui.end_row();
                label(ui, "Title bar");
                ui.vertical(|ui| {
                    ui.checkbox(&mut self.native_title_bar, "use the system title bar").on_hover_text(
                        "fallback if the built-in title bar misbehaves; applies on the next start",
                    );
                    if self.native_title_bar != (self.titlebar == TitleBar::Native) {
                        ui.label(RichText::new("restart DBreak to apply").size(FS_SMALL).color(p.yolk_text));
                    }
                });
                ui.end_row();
            });
        self.set_appearance(ui.ctx(), a);
    }

    /// X15 (C3): the file of a `custom` face: its path, Choose…, and why
    /// it is not in use.
    fn font_file_row(&mut self, ui: &mut egui::Ui, slot: FontSlot) {
        let p = pal(ui);
        let path = match slot {
            FontSlot::Ui => self.themes.font_files.ui.clone(),
            FontSlot::Mono => self.themes.font_files.mono.clone(),
        };
        let mut pick = false;
        ui.horizontal(|ui| {
            let shown = if path.is_empty() {
                "no file chosen".to_owned()
            } else {
                dbreak_core::text::clip(&path, 48)
            };
            ui.label(
                RichText::new(shown)
                    .monospace()
                    .size(FS_SMALL)
                    .color(if path.is_empty() {
                        p.text_faint
                    } else {
                        p.text_dim
                    }),
            )
            .on_hover_text(&path);
            if ui
                .button(format!("{}  Choose…", icon::FOLDER_OPEN))
                .on_hover_text("a .ttf or .otf file; one file serves regular and semibold")
                .clicked()
            {
                pick = true;
            }
        });
        if let Some(e) = &self.themes.font_errors[slot as usize] {
            ui.label(
                RichText::new(format!("{}  {e}", icon::WARNING))
                    .size(FS_SMALL)
                    .color(p.danger),
            );
        }
        if pick
            && let Some(f) = rfd::FileDialog::new()
                .add_filter("Fonts", &["ttf", "otf", "TTF", "OTF"])
                .pick_file()
        {
            self.set_font_file(ui.ctx(), slot, f.to_string_lossy().into_owned());
        }
    }

    /// X15 (C3): use `path` as the file of `slot` (read and applied now).
    pub(super) fn set_font_file(&mut self, ctx: &egui::Context, slot: FontSlot, path: String) {
        match slot {
            FontSlot::Ui => self.themes.font_files.ui = path,
            FontSlot::Mono => self.themes.font_files.mono = path,
        }
        self.load_font_files(ctx);
    }

    fn editor_page(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        heading(ui, "Editor");
        egui::Grid::new("editor_grid")
            .num_columns(2)
            .spacing([S4, S2 + 2.0])
            .show(ui, |ui| {
                label(ui, "SQL keywords").on_hover_text(km::hint(
                    ui.ctx(),
                    "how Format writes keywords",
                    km::Cmd::FormatStatement,
                ));
                ui.horizontal(|ui| {
                    for case in [
                        crate::format::KeywordCase::Upper,
                        crate::format::KeywordCase::Lower,
                        crate::format::KeywordCase::Keep,
                    ] {
                        ui.selectable_value(&mut self.keyword_case, case, case.label());
                    }
                });
                ui.end_row();
                label(ui, "Results");
                let mut place = self.results_placement;
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut place, ResultsPlacement::Bottom, "Bottom pane")
                        .on_hover_text("console results in the Results tab of the tool window");
                    ui.selectable_value(&mut place, ResultsPlacement::Inline, "Under editor")
                        .on_hover_text("console results inside the console tab, under the text");
                });
                self.results_placement = place;
                ui.end_row();
                ui.label("");
                ui.checkbox(
                    &mut self.results_in_editor,
                    "also a preview per statement (notebook)",
                );
                ui.end_row();
                label(ui, "Page size");
                egui::ComboBox::from_id_salt("page_size")
                    .selected_text(self.page_size.to_string())
                    .show_ui(ui, |ui| {
                        for n in [10usize, 100, 500, 1000] {
                            ui.selectable_value(&mut self.page_size, n, n.to_string());
                        }
                    });
                ui.end_row();
                label(ui, "Close open result");
                let idle_text = |m: u32| match m {
                    0 => "never (until the next statement)".to_owned(),
                    m => format!("after {m} min unread"),
                };
                egui::ComboBox::from_id_salt("cursor_idle")
                    .selected_text(idle_text(self.cursor_idle_min))
                    .show_ui(ui, |ui| {
                        for m in [1u32, 5, 15, 60, 0] {
                            ui.selectable_value(&mut self.cursor_idle_min, m, idle_text(m));
                        }
                    })
                    .response
                    .on_hover_text(
                        "A console result cut after the first page stays open on the server \
                         (it holds a snapshot and locks) so Fetch more can continue it. \
                         After this long without Fetch more it is closed.",
                    );
                ui.end_row();
                label(ui, "External terminal");
                let choices = terminal::terminal_choices();
                let shown = choices
                    .iter()
                    .find(|(k, _)| *k == self.terminal_app)
                    .map(|(_, l)| (*l).to_owned())
                    .unwrap_or_else(|| self.terminal_app.clone());
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("terminal_app")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            for (k, l) in choices {
                                ui.selectable_value(&mut self.terminal_app, (*k).to_owned(), *l);
                            }
                        });
                    ui.add(
                        egui::TextEdit::singleline(&mut self.terminal_app)
                            .hint_text(w::hint(if cfg!(target_os = "macos") {
                                "or another app name (Warp, Ghostty…)"
                            } else {
                                "or a terminal command"
                            }))
                            .desired_width(220.0),
                    );
                });
                ui.end_row();
            });
        ui.add_space(S3);
        ui.label(
            RichText::new(match &self.ws_dir {
                Some(d) => format!(
                    "workspace {} · {}",
                    self.ws_name,
                    d.file_name().and_then(|n| n.to_str()).unwrap_or("")
                ),
                None => "demo run: nothing is saved".to_owned(),
            })
            .size(FS_SMALL)
            .color(p.text_faint),
        );
    }

    /// Review #23: how system ssh tunnels treat a ControlMaster.
    fn ssh_page(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        ui.checkbox(
            &mut self.ssh_settings.use_control_master,
            "Use an SSH ControlMaster that is already running",
        )
        .on_hover_text(
            "On: a tunnel rides on a master from your ~/.ssh/config (ControlPath) when one \
             runs, so it opens fast without a new login; DBreak removes its forward from \
             the master (ssh -O cancel) on disconnect. Off: every tunnel logs in on its own \
             (-o ControlPath=none).",
        );
        ui.add_space(S2);
        ui.label(
            RichText::new(
                "Applies to the system ssh client, for tunnels opened from now on. DBreak never \
                 starts a ControlMaster itself (-o ControlMaster=no), so no master with \
                 ControlPersist is left behind after a session.",
            )
            .size(FS_SMALL)
            .color(p.text_faint),
        );
    }

    pub(super) fn theme_name(&self, id: &str) -> String {
        self.themes
            .find(id)
            .map(|t| t.meta.name)
            .unwrap_or_else(|| id.to_owned())
    }

    pub(super) fn start_theme_editor(&mut self) {
        let t = self.themes.current.clone();
        self.settings_page.page = Page::Appearance;
        self.settings_page.editor = Some(ThemeEditor {
            name: format!("{} custom", t.meta.name),
            original_id: self.themes.selected.clone(),
            original: t.clone(),
            work: t,
            section: TSec::Ui,
            live_due: false,
            live_at: 0.0,
        });
    }

    fn theme_editor(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let Some(ed) = self.settings_page.editor.as_mut() else {
            return;
        };
        let mut changed = false;
        let mut close = false;
        let mut save = false;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("Theme editor · copy of {}", ed.original.meta.name))
                    .size(FS_HEADING + 3.0)
                    .family(tokens::semibold())
                    .color(p.text),
            );
        });
        ui.label(
            RichText::new(
                "every change previews live over the whole app; Save writes a user theme",
            )
            .size(FS_SMALL)
            .color(p.text_dim),
        );
        ui.add_space(S2);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Name").color(p.text_dim));
            ui.add(egui::TextEdit::singleline(&mut ed.name).desired_width(220.0));
            if crate::ui::dialog::primary(
                ui,
                "Save as user theme",
                !ed.name.trim().is_empty(),
                false,
            )
            .clicked()
            {
                save = true;
            }
            if ui
                .button(format!("{}  Reset", icon::ARROW_COUNTER_CLOCKWISE))
                .on_hover_text("back to the colours you started from")
                .clicked()
            {
                ed.work = ed.original.clone();
                changed = true;
            }
            if ui
                .button("Close")
                .on_hover_text("discard unsaved changes")
                .clicked()
            {
                close = true;
            }
        });
        ui.add_space(S2);
        ui.horizontal(|ui| {
            for s in TSec::ALL {
                let label = match s {
                    TSec::Ui => "UI",
                    TSec::Syntax => "Syntax",
                    TSec::Grid => "Grid",
                    TSec::Terminal => "Terminal",
                };
                ui.selectable_value(&mut ed.section, s, label);
            }
        });
        ui.add_space(S1);
        let checks = th::checks(&ed.work);
        ui.columns(2, |cols| {
            let ui = &mut cols[0];
            egui::Grid::new(("theme_keys", ed.section.name()))
                .num_columns(3)
                .striped(true)
                .spacing([S2, 4.0])
                .show(ui, |ui| {
                    for key in ed.section.keys() {
                        let Some(c) = ed.work.get_mut(ed.section, key) else {
                            continue;
                        };
                        ui.label(RichText::new(key).monospace().size(12.0).color(p.text));
                        ui.horizontal(|ui| {
                            let before = *c;
                            egui::widgets::color_picker::color_edit_button_srgba(
                                ui,
                                c,
                                egui::widgets::color_picker::Alpha::OnlyBlend,
                            );
                            let mut hex = th::color_hex(*c);
                            let r = ui.add_sized(
                                [84.0, 20.0],
                                egui::TextEdit::singleline(&mut hex).font(TextStyle::Monospace),
                            );
                            if r.changed()
                                && let Some(n) = th::parse_color(&hex)
                            {
                                *c = n;
                            }
                            changed |= *c != before;
                        });
                        // The worst contrast pair this key takes part in.
                        let mine: Vec<&th::Check> = checks
                            .iter()
                            .filter(|k| {
                                (k.fg.0 == ed.section && k.fg.1 == key)
                                    || (k.bg.0 == ed.section && k.bg.1 == key)
                            })
                            .collect();
                        match mine
                            .iter()
                            .min_by(|a, b| (a.ratio / a.min).total_cmp(&(b.ratio / b.min)))
                        {
                            Some(k) => {
                                let ok = k.ok();
                                w::badge(
                                    ui,
                                    &format!("{} {:.1}", if ok { "AA" } else { "low" }, k.ratio),
                                    if ok { p.success } else { p.danger },
                                    if ok { p.surface2 } else { p.danger_bg },
                                )
                                .on_hover_text(format!(
                                    "{} — {:.2}:1, needs {}",
                                    k.label(),
                                    k.ratio,
                                    k.min
                                ));
                            }
                            None => {
                                ui.label("");
                            }
                        }
                        ui.end_row();
                    }
                });
            preview(&mut cols[1], &ed.work);
        });
        ed.live_due |= changed;
        let now = ui.input(|i| i.time);
        if ed.live_due {
            if now - ed.live_at >= LIVE_EVERY {
                ed.live_due = false;
                ed.live_at = now;
                self.themes.current = ed.work.clone();
                self.themes.dirty = true;
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f64(LIVE_EVERY));
            }
        }
        if save {
            let mut t = ed.work.clone();
            t.meta.name = ed.name.trim().to_owned();
            t.meta.id = th::slug(&t.meta.name);
            t.meta.author = "you".into();
            t.meta.license = "yours".into();
            t.meta.origin = th::Origin::Builtin;
            self.settings_page.editor = None;
            let ctx = ui.ctx().clone();
            self.save_user_theme(&ctx, t);
        } else if close {
            let id = self
                .settings_page
                .editor
                .take()
                .map(|e| e.original_id)
                .unwrap_or_default();
            let ctx = ui.ctx().clone();
            self.select_theme(&ctx, &id);
        }
    }
}

fn heading(ui: &mut egui::Ui, text: &str) {
    let p = pal(ui);
    ui.label(
        RichText::new(text)
            .size(FS_HEADING + 3.0)
            .family(tokens::semibold())
            .color(p.text),
    );
    ui.add_space(S3);
}

fn label(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let p = pal(ui);
    ui.label(RichText::new(text).color(p.text_dim))
}

/// A 160×100 card drawn from the theme's own colours: activity bar, side
/// panel, editor with highlighted code, a grid strip and an accent button.
fn theme_card(ui: &mut egui::Ui, t: &Theme, selected: bool) -> egui::Response {
    let p = pal(ui);
    let (rect, r) = ui.allocate_exact_size(vec2(160.0, 122.0), Sense::click());
    let card = Rect::from_min_size(rect.min, vec2(160.0, 100.0));
    let paint = ui.painter_at(rect.expand(3.0));
    let ui_c = &t.ui;
    let rr = CornerRadius::same(6);
    paint.rect_filled(card, rr, ui_c.bg);
    // Top bar, side panel.
    let top = Rect::from_min_size(card.min, vec2(160.0, 12.0));
    paint.rect_filled(
        top,
        CornerRadius {
            nw: 6,
            ne: 6,
            sw: 0,
            se: 0,
        },
        ui_c.surface,
    );
    let side = Rect::from_min_max(
        pos2(card.left(), top.bottom()),
        pos2(card.left() + 40.0, card.bottom()),
    );
    paint.rect_filled(
        side,
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: 6,
            se: 0,
        },
        ui_c.surface,
    );
    for i in 0..4 {
        let y = side.top() + 8.0 + i as f32 * 9.0;
        paint.rect_filled(
            Rect::from_min_size(
                pos2(side.left() + 6.0, y),
                vec2(if i == 1 { 22.0 } else { 28.0 }, 4.0),
            ),
            2.0,
            if i == 1 {
                ui_c.accent_text
            } else {
                ui_c.text_dim
            },
        );
    }
    // Run button.
    paint.rect_filled(
        Rect::from_min_size(pos2(card.left() + 46.0, top.top() + 3.0), vec2(20.0, 6.0)),
        2.0,
        ui_c.accent,
    );
    // Code lines.
    let syn = &t.syntax;
    let code: [&[(f32, Color32)]; 3] = [
        &[
            (16.0, syn.keyword),
            (6.0, ui_c.text),
            (14.0, syn.keyword),
            (18.0, syn.identifier),
        ],
        &[
            (14.0, syn.keyword),
            (16.0, syn.identifier),
            (6.0, syn.operator),
            (12.0, syn.number),
        ],
        &[(30.0, syn.comment), (18.0, syn.string)],
    ];
    for (i, line) in code.iter().enumerate() {
        let mut x = side.right() + 8.0;
        let y = top.bottom() + 8.0 + i as f32 * 9.0;
        for (wdt, c) in *line {
            paint.rect_filled(Rect::from_min_size(pos2(x, y), vec2(*wdt, 4.0)), 2.0, *c);
            x += wdt + 4.0;
        }
    }
    // Grid strip + terminal colours.
    let gy = top.bottom() + 40.0;
    paint.hline(
        side.right()..=card.right(),
        gy,
        Stroke::new(1.0, ui_c.border),
    );
    for i in 0..3 {
        let y = gy + 6.0 + i as f32 * 8.0;
        if i == 1 {
            paint.rect_filled(
                Rect::from_min_max(pos2(side.right(), y - 2.0), pos2(card.right(), y + 6.0)),
                0.0,
                ui_c.row_selected,
            );
        }
        paint.rect_filled(
            Rect::from_min_size(pos2(side.right() + 8.0, y), vec2(30.0, 4.0)),
            2.0,
            ui_c.text,
        );
        paint.rect_filled(
            Rect::from_min_size(pos2(side.right() + 46.0, y), vec2(20.0, 4.0)),
            2.0,
            if i == 2 { t.grid.null } else { t.grid.number },
        );
    }
    for (i, c) in t.terminal.ansi[1..7].iter().enumerate() {
        paint.rect_filled(
            Rect::from_min_size(
                pos2(side.right() + 8.0 + i as f32 * 12.0, card.bottom() - 9.0),
                vec2(9.0, 5.0),
            ),
            1.0,
            *c,
        );
    }
    let stroke = if selected {
        Stroke::new(2.0, p.focus_ring)
    } else if r.hovered() {
        Stroke::new(1.0, p.border_strong)
    } else {
        Stroke::new(1.0, p.border)
    };
    paint.rect_stroke(card, rr, stroke, egui::StrokeKind::Outside);
    let name = if selected {
        format!("{}  {}", icon::CHECK, t.meta.name)
    } else {
        t.meta.name.clone()
    };
    paint.text(
        pos2(card.left(), card.bottom() + 6.0),
        egui::Align2::LEFT_TOP,
        name,
        egui::FontId::proportional(12.0),
        if selected { p.text } else { p.text_dim },
    );
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!(
            "{} · {}{}",
            t.meta.name,
            if t.is_dark() { "dark" } else { "light" },
            if t.meta.author.is_empty() {
                String::new()
            } else {
                format!(" · {}", t.meta.author)
            }
        ))
}

/// The editor's side preview: SQL, a few grid cells and the terminal colours,
/// all from the working copy.
fn preview(ui: &mut egui::Ui, t: &Theme) {
    let pal = Palette::of_theme(t);
    Frame::new()
        .fill(t.ui.bg)
        .stroke(Stroke::new(1.0, t.ui.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let sql = "-- best sellers\nselect name, sum(qty) as sold\nfrom orders\nwhere price > 80 and day = :day\ngroup by name;";
            let job = highlight(crate::format::Flavor::default(), sql, egui::FontId::monospace(12.5), &pal);
            ui.label(job);
            ui.add_space(6.0);
            Frame::new().fill(t.ui.surface).inner_margin(Margin::same(6)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                for (i, (a, b, c)) in [("1", "Omelette", t.grid.number), ("2", "Toast", t.grid.number), ("3", "NULL", t.grid.null)]
                    .iter()
                    .enumerate()
                {
                    let row = Frame::new().fill(if i == 1 { t.ui.row_selected } else { Color32::TRANSPARENT });
                    row.show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(*a).monospace().color(t.ui.text_faint));
                            ui.label(RichText::new(*b).color(if *b == "NULL" { t.grid.null } else { t.ui.text }));
                            ui.label(RichText::new("54.00").monospace().color(*c));
                            ui.label(RichText::new(if i == 0 { "true" } else { "false" }).color(if i == 0 {
                                t.grid.bool_true
                            } else {
                                t.grid.bool_false
                            }));
                        });
                    });
                }
            });
            ui.add_space(6.0);
            Frame::new().fill(t.terminal.bg).inner_margin(Margin::same(6)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("dbreak $ psql -c '\\dt'").monospace().color(t.terminal.fg));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for c in t.terminal.ansi {
                        let (r, _) = ui.allocate_exact_size(vec2(14.0, 10.0), Sense::hover());
                        ui.painter().rect_filled(r, 2.0, c);
                    }
                });
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                for (txt, fg, bg) in [
                    ("accent", t.ui.on_accent, t.ui.accent),
                    ("warning", t.ui.yolk_text, t.ui.warning_bg),
                    ("danger", t.ui.danger, t.ui.danger_bg),
                    ("info", t.ui.info, t.ui.info_bg),
                ] {
                    Frame::new()
                        .fill(th::over(bg, t.ui.bg))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(6, 2))
                        .show(ui, |ui| ui.label(RichText::new(txt).size(12.0).color(fg)));
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::{By, Queryable};

    use super::*;

    fn appearance_harness() -> Harness<'static, Option<DBreakApp>> {
        Harness::builder()
            .with_size(vec2(1000.0, 1400.0))
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        DBreakApp::new_with(ui.ctx(), "test".into(), true, false)
                    });
                    egui::ScrollArea::vertical().show(ui, |ui| a.settings_tab(ui));
                },
                None,
            )
    }

    /// X15 (C3) through frames: the Editor font picker switches the mono
    /// face; Custom file… with a missing file falls back with a warning in
    /// Output and under the picker; a real file is then used.
    #[test]
    fn the_font_pickers_switch_faces_and_a_missing_file_falls_back() {
        let mut h = appearance_harness();
        h.run_steps(3);
        let combo =
            |value: &'static str| By::new().role(egui::accesskit::Role::ComboBox).value(value);
        h.get(combo("IBM Plex Mono")).click();
        h.run_steps(2);
        h.get_by_label("JetBrains Mono").click();
        h.run_steps(3);
        assert_eq!(
            h.state().as_ref().unwrap().themes.appearance.mono_face,
            MonoFace::JetbrainsMono
        );
        let missing = std::env::temp_dir()
            .join(format!("dbreak-no-font-{}.ttf", std::process::id()))
            .to_string_lossy()
            .into_owned();
        let ctx = h.ctx.clone();
        {
            let a = h.state_mut().as_mut().unwrap();
            a.themes.font_files.mono = missing.clone();
        }
        h.get(combo("JetBrains Mono")).click();
        h.run_steps(2);
        h.get_by_label("Custom file…").click();
        h.run_steps(3);
        {
            let a = h.state().as_ref().unwrap();
            assert_eq!(a.themes.appearance.mono_face, MonoFace::Custom);
            assert!(
                a.log.iter().any(|l| l.is_error
                    && l.text.contains("editor font file")
                    && l.text.contains("file not found; using IBM Plex Mono")),
                "{:?}",
                a.log.iter().map(|l| &l.text).collect::<Vec<_>>()
            );
        }
        h.get_by_label_contains("file not found; using IBM Plex Mono");
        // A real file: no warning left.
        let real = format!(
            "{}/../../assets/fonts/GeistMono-Regular.ttf",
            env!("CARGO_MANIFEST_DIR")
        );
        h.state_mut()
            .as_mut()
            .unwrap()
            .set_font_file(&ctx, FontSlot::Mono, real);
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        assert!(a.themes.font_errors[1].is_none());
        assert!(h.query_by_label_contains("file not found").is_none());
    }

    /// PLAN follow-up: the whole Settings tab on an app built in memory
    /// (unattended: no keychain, no config folder read or written).
    #[test]
    fn settings_tab_switches_pages_on_an_in_memory_app() {
        let mut h = Harness::builder()
            .with_size(vec2(1000.0, 700.0))
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        DBreakApp::new_with(ui.ctx(), "test".into(), true, false)
                    });
                    a.settings_tab(ui);
                },
                None,
            );
        h.run_steps(3);
        {
            let app = h.state().as_ref().expect("built in the first frame");
            assert!(!app.persist);
            assert!(app.ws_dir.is_none());
            assert_eq!(app.settings_page.page, Page::Appearance);
        }
        for (pg, probe) in [
            (
                Page::Ssh,
                "Use an SSH ControlMaster that is already running",
            ),
            (Page::Editor, ""),
            (Page::Security, ""),
            (Page::Ai, ""),
            (Page::Mcp, ""),
            (Page::DataSources, ""),
            (Page::Keymap, ""),
        ] {
            let (glyph, label) = pg.label();
            h.get_by_label(&format!("{glyph}  {label}")).click();
            h.run_steps(3);
            let app = h.state().as_ref().expect("app");
            assert_eq!(app.settings_page.page, pg, "{label}");
            if !probe.is_empty() {
                h.get_by_label(probe);
            }
        }
    }
}
