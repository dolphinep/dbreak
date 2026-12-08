//! W2b: the custom title bar.
//!
//! macOS: the native title bar is made transparent and the content view fills
//! the whole window (`with_titlebar_shown(false)` + `with_fullsize_content_view`),
//! so the OS keeps drawing the traffic lights at the top-left, over our top
//! bar. Linux / Windows: no decorations at all, and the top bar draws its own
//! minimise / maximise / close buttons. On every OS, empty top-bar space drags
//! the window and a double-click toggles maximise.
//!
//! `native_title_bar = true` in settings.json (Settings page, palette) brings
//! the OS title bar back on the next start; `DBREAK_TITLEBAR=native|custom`
//! overrides both for one run.

use egui::{Color32, Rect, Sense, Stroke, vec2};

use super::*;

/// Which title bar this run uses (fixed at start: eframe builds the window
/// before the app exists).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TitleBar {
    Native,
    Custom,
}

/// Width kept free on the left for the macOS traffic lights.
pub(super) const MAC_BUTTONS_W: f32 = 78.0;

/// The rule: a valid `DBREAK_TITLEBAR` wins, then the setting.
pub(super) fn decide(env: Option<&str>, native_setting: bool) -> TitleBar {
    match env.map(str::trim) {
        Some("native") => TitleBar::Native,
        Some("custom") => TitleBar::Custom,
        _ if native_setting => TitleBar::Native,
        _ => TitleBar::Custom,
    }
}

/// The title bar for workspace `ws`: env override, else its settings.json.
/// Demo / screenshot runs never read the saved settings.
pub fn resolve(ws: &str) -> TitleBar {
    let env = crate::env::var("TITLEBAR");
    if let Some(v) = env.as_deref()
        && !matches!(v.trim(), "native" | "custom")
    {
        tracing::warn!("DBREAK_TITLEBAR={v:?}: expected native or custom; ignored");
    }
    let unattended =
        crate::env::var_os("SCREENSHOT").is_some() || crate::env::var_os("DEMO").is_some();
    let native = !unattended
        && crate::workspace::config_root()
            .map(|root| shell::load_settings(&crate::workspace::workspace_dir(&root, ws)))
            .is_some_and(|s| s.base.native_title_bar);
    decide(env.as_deref(), native)
}

/// Apply `t` to the main window's builder.
pub fn viewport(b: egui::ViewportBuilder, t: TitleBar) -> egui::ViewportBuilder {
    match t {
        TitleBar::Native => b,
        TitleBar::Custom if cfg!(target_os = "macos") => b
            .with_titlebar_shown(false)
            .with_title_shown(false)
            .with_fullsize_content_view(true),
        TitleBar::Custom => b.with_decorations(false),
    }
}

impl DBreakApp {
    /// Custom title bar on macOS (native buttons over our bar).
    pub(super) fn mac_titlebar(&self) -> bool {
        self.titlebar == TitleBar::Custom && cfg!(target_os = "macos")
    }

    /// Start of the top bar: the drag / double-click surface under every
    /// widget, and on macOS the space the traffic lights sit in (not in
    /// full screen, where macOS hides them).
    pub(super) fn titlebar_begin(&self, ui: &mut egui::Ui) {
        if self.titlebar != TitleBar::Custom {
            return;
        }
        // The panel's whole rect (the frame adds a horizontal margin).
        let rect = ui.max_rect().expand2(vec2(S3, 0.0));
        // Registered before the bar's widgets, so they stay on top of it.
        let r = ui.interact(
            rect,
            egui::Id::unique("titlebar_drag"),
            Sense::click_and_drag(),
        );
        if r.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if r.double_clicked() {
            let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
        }
        let fullscreen = ui.input(|i| i.viewport().fullscreen.unwrap_or(false));
        if self.mac_titlebar() && !fullscreen {
            let lead = MAC_BUTTONS_W - S3;
            if self.screenshot_path.is_some() {
                // The OS draws the real buttons outside the GL framebuffer,
                // so a screenshot would show an empty gap: paint labelled
                // stand-ins where they sit (see devlog, W2b).
                paint_standin_buttons(ui, rect);
            }
            ui.add_space(lead);
        }
    }

    /// End of the top bar on Linux / Windows: minimise, maximise, close.
    pub(super) fn window_buttons(&self, ui: &mut egui::Ui) {
        if self.titlebar != TitleBar::Custom || cfg!(target_os = "macos") {
            return;
        }
        let p = pal(ui);
        let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        let button = |ui: &mut egui::Ui, glyph: &str, tip: &str, danger: bool| {
            let b = egui::Button::new(RichText::new(glyph).size(14.0).color(p.text_dim))
                .frame(false)
                .min_size(vec2(32.0, 26.0));
            let r = ui.add(b).on_hover_text(tip);
            if r.hovered() && danger {
                ui.painter().rect_filled(
                    r.rect,
                    CornerRadius::same(4),
                    p.danger.gamma_multiply(0.35),
                );
            }
            r.clicked()
        };
        // Right-to-left layout: close first.
        if button(ui, icon::X, "Close", true) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let (g, tip) = if max {
            (icon::COPY, "Restore")
        } else {
            (icon::SQUARE, "Maximise")
        };
        if button(ui, g, tip, false) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
        }
        if button(ui, icon::MINUS, "Minimise", false) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        w::vsep(ui);
    }
}

/// Screenshot-only stand-ins for the macOS window buttons (red, yellow,
/// green), at the standard spot: 12 px wide, 20 px apart, centred on the
/// standard 28 px title bar.
fn paint_standin_buttons(ui: &egui::Ui, bar: Rect) {
    let colors = [
        Color32::from_rgb(0xFF, 0x5F, 0x57),
        Color32::from_rgb(0xFE, 0xBC, 0x2E),
        Color32::from_rgb(0x28, 0xC8, 0x40),
    ];
    for (i, c) in colors.into_iter().enumerate() {
        let center = bar.left_top() + vec2(20.0 + 20.0 * i as f32, 14.0);
        ui.painter().circle(
            center,
            6.0,
            c,
            Stroke::new(0.5, Color32::from_black_alpha(40)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_override_wins_over_the_setting() {
        assert_eq!(decide(Some("native"), false), TitleBar::Native);
        assert_eq!(decide(Some("custom"), true), TitleBar::Custom);
        assert_eq!(decide(Some(" native "), false), TitleBar::Native);
    }

    #[test]
    fn setting_decides_without_a_valid_override() {
        assert_eq!(decide(None, false), TitleBar::Custom);
        assert_eq!(decide(None, true), TitleBar::Native);
        assert_eq!(decide(Some("bogus"), true), TitleBar::Native);
        assert_eq!(decide(Some(""), false), TitleBar::Custom);
    }

    #[test]
    fn old_settings_files_keep_the_custom_title_bar() {
        let s: Settings = serde_json::from_str(r#"{"theme":"dark","side":null}"#).unwrap();
        assert!(!s.base.native_title_bar);
        let s: Settings =
            serde_json::from_str(r#"{"theme":"dark","side":null,"native_title_bar":true}"#)
                .unwrap();
        assert!(s.base.native_title_bar);
    }
}
