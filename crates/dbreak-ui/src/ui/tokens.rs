//! Design tokens: spacing, radii, font sizes, and the colour view over the
//! active theme. X2: colours come from `crate::theme` (TOML presets + user
//! themes); [`Palette`] is a flat, copyable view of one theme and [`pal`]
//! returns the active one, so every `p.bg` / `p.accent` call keeps working.
//! Fonts sizes and density are runtime too ([`Appearance`]).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, RwLock};

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle};

use crate::theme::{self, GridColors, Kind, SyntaxColors, TermColors, UiColors};

/// Spacing scale (px).
pub const S1: f32 = 4.0;
pub const S2: f32 = 8.0;
pub const S3: f32 = 12.0;
pub const S4: f32 = 16.0;

/// Corner radius of controls, cards and popups.
pub const RADIUS: u8 = 6;

/// Font sizes (pt) at the default UI size (13); see [`Appearance`].
pub const FS_SMALL: f32 = 11.0;
pub const FS_BODY: f32 = 13.0;
pub const FS_MONO: f32 = 12.5;
pub const FS_HEADING: f32 = 15.0;

/// Heights of the fixed bars around the dock.
pub const TOP_BAR_H: f32 = 40.0;
pub const STATUS_BAR_H: f32 = 24.0;
pub const ACTIVITY_BAR_W: f32 = 44.0;

/// The semibold UI family (Inter SemiBold) for titles and column names.
pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

/// Row density of grids, trees and controls (uxui §3.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    Compact,
    #[default]
    Normal,
    Comfortable,
}

impl Density {
    pub const ALL: [Density; 3] = [Density::Compact, Density::Normal, Density::Comfortable];

    pub fn label(self) -> &'static str {
        match self {
            Density::Compact => "Compact",
            Density::Normal => "Normal",
            Density::Comfortable => "Comfortable",
        }
    }

    /// Extra height of a grid row over its text.
    pub fn row_pad(self) -> f32 {
        match self {
            Density::Compact => 5.0,
            Density::Normal => 9.0,
            Density::Comfortable => 13.0,
        }
    }

    /// Height of buttons / inputs.
    pub fn control_h(self) -> f32 {
        match self {
            Density::Compact => 22.0,
            Density::Normal => 24.0,
            Density::Comfortable => 28.0,
        }
    }
}

/// Font sizes, density and focus rings (Settings → Appearance).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub density: Density,
    /// X6b: the UI face (settings.json `appearance.ui_face`).
    pub ui_face: crate::ui::fonts::UiFace,
    /// X15: the editor / mono face (`appearance.mono_face`; older files:
    /// IBM Plex Mono).
    pub mono_face: crate::ui::fonts::MonoFace,
    pub ui_font: f32,
    pub editor_font: f32,
    pub term_font: f32,
    /// Draw a 2 px focus ring around the keyboard-focused widget.
    pub focus_ring: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            density: Density::Normal,
            ui_face: crate::ui::fonts::UiFace::default(),
            mono_face: crate::ui::fonts::MonoFace::default(),
            ui_font: FS_BODY,
            editor_font: 13.0,
            term_font: FS_MONO,
            focus_ring: true,
        }
    }
}

impl Appearance {
    /// Sizes kept to what the layouts were drawn for.
    pub fn clamped(mut self) -> Self {
        self.ui_font = self.ui_font.clamp(11.0, 16.0);
        self.editor_font = self.editor_font.clamp(10.0, 22.0);
        self.term_font = self.term_font.clamp(10.0, 22.0);
        self
    }
}

/// The colour view of one theme. Derefs to its UI roles, so `p.bg`,
/// `p.text`, `p.accent` read as before; `p.syntax.keyword`,
/// `p.grid.null` and `p.term.ansi[1]` reach the other tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Palette {
    pub ui: UiColors,
    pub syntax: SyntaxColors,
    pub grid: GridColors,
    pub term: TermColors,
    pub dark: bool,
}

impl std::ops::Deref for Palette {
    type Target = UiColors;
    fn deref(&self) -> &UiColors {
        &self.ui
    }
}

impl Palette {
    /// X7: the colours an ERD export (SVG / PNG) uses.
    pub fn erd_colors(&self) -> crate::erd::svg::Colors {
        crate::erd::svg::Colors {
            bg: self.bg,
            surface: self.surface,
            surface2: self.surface2,
            border: self.border,
            text: self.text,
            text_dim: self.text_dim,
            text_faint: self.text_faint,
            accent: self.accent,
            accent_text: self.accent_text,
            yolk: self.yolk,
            yolk_text: self.yolk_text,
        }
    }

    pub fn of_theme(t: &theme::Theme) -> Palette {
        Palette {
            ui: t.ui,
            syntax: t.syntax,
            grid: t.grid,
            term: t.terminal,
            dark: t.is_dark(),
        }
    }
}

/// Palettes are small and few (one per theme / edit); keeping each distinct
/// one forever lets [`pal`] hand out `&'static` as before X2.
fn intern(p: Palette) -> &'static Palette {
    static SEEN: LazyLock<Mutex<HashMap<Palette, &'static Palette>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut seen = SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    seen.entry(p).or_insert_with(|| Box::leak(Box::new(p)))
}

static ACTIVE: LazyLock<RwLock<&'static Palette>> = LazyLock::new(|| RwLock::new(dark()));
static APPEARANCE: LazyLock<RwLock<Appearance>> =
    LazyLock::new(|| RwLock::new(Appearance::default()));

/// DBreak Dark (the default, and the SVG export of dark diagrams).
pub fn dark() -> &'static Palette {
    intern(Palette::of_theme(theme::fallback(Kind::Dark)))
}

/// DBreak Light (tests: the light SVG export).
#[cfg(test)]
pub fn light() -> &'static Palette {
    intern(Palette::of_theme(theme::fallback(Kind::Light)))
}

/// The palette of the active theme.
pub fn active() -> &'static Palette {
    *ACTIVE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The active palette (`ui` kept for the pre-X2 signature).
pub fn pal(_ui: &egui::Ui) -> &'static Palette {
    active()
}

/// Same, from a context (for areas / popups drawn outside a `Ui`).
pub fn pal_ctx(_ctx: &egui::Context) -> &'static Palette {
    active()
}

/// Font sizes / density / focus ring in effect.
pub fn appearance() -> Appearance {
    *APPEARANCE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The console editor font.
pub fn editor_font() -> FontId {
    FontId::monospace(appearance().editor_font)
}

/// The terminal font size.
pub fn term_font_size() -> f32 {
    appearance().term_font
}

/// Make `t` the active theme with `a` in effect: palette, egui visuals
/// (both theme slots, so OS dark / light changes cannot swap them back).
pub fn apply(ctx: &egui::Context, t: &theme::Theme, a: Appearance) {
    let p = intern(Palette::of_theme(t));
    let a = a.clamped();
    crate::ui::fonts::ensure(ctx, a.ui_face, a.mono_face);
    *ACTIVE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = p;
    *APPEARANCE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = a;
    let egui_theme = if p.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(egui_theme);
    for slot in [egui::Theme::Dark, egui::Theme::Light] {
        ctx.style_mut_of(slot, |style| style_for(style, p, a));
    }
}

fn style_for(style: &mut egui::Style, p: &Palette, a: Appearance) {
    let dark = p.dark;
    let fs = a.ui_font;
    use egui::style::{Selection, WidgetVisuals};

    let r = CornerRadius::same(RADIUS);
    style.text_styles = [
        (
            TextStyle::Small,
            FontId::new(fs - 2.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(fs, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(fs, FontFamily::Proportional)),
        (TextStyle::Heading, FontId::new(fs + 2.0, semibold())),
        (
            TextStyle::Monospace,
            FontId::new(FS_MONO, FontFamily::Monospace),
        ),
    ]
    .into();

    let sp = &mut style.spacing;
    sp.item_spacing = egui::vec2(S2 - 2.0, S1);
    sp.button_padding = egui::vec2(S2, 3.0);
    sp.interact_size.y = a.density.control_h();
    sp.menu_margin = Margin::same(S1 as i8 + 2);
    sp.window_margin = Margin::same(S4 as i8);
    sp.indent = 14.0;
    sp.scroll.bar_width = 8.0;
    sp.scroll.floating = true;

    let v = &mut style.visuals;
    v.dark_mode = dark;
    v.override_text_color = None;
    v.panel_fill = p.surface;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(RADIUS + 2);
    v.menu_corner_radius = r;
    v.window_shadow = egui::Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 110 } else { 40 }),
    };
    v.popup_shadow = egui::Shadow {
        offset: [0, 4],
        blur: 12,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 90 } else { 30 }),
    };
    v.faint_bg_color = p.stripe;
    v.extreme_bg_color = p.bg;
    v.text_edit_bg_color = Some(p.bg);
    v.code.bg_color = p.surface2;
    v.hyperlink_color = p.accent_text;
    v.warn_fg_color = p.yolk_text;
    v.error_fg_color = p.danger;
    v.weak_text_color = Some(p.text_dim);
    v.selection = Selection {
        bg_fill: p.text_selection,
        stroke: Stroke::new(1.0, p.accent_text),
    };
    v.text_cursor.stroke = Stroke::new(2.0, p.accent_text);
    v.collapsing_header_frame = false;
    v.indent_has_left_vline = true;

    let widget = |bg: Color32, stroke: Color32, fg: Color32| WidgetVisuals {
        bg_fill: bg,
        weak_bg_fill: bg,
        bg_stroke: Stroke::new(1.0, stroke),
        corner_radius: r,
        fg_stroke: Stroke::new(1.0, fg),
        expansion: 0.0,
    };
    v.widgets.noninteractive = widget(p.surface, p.border, p.text);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.inactive = widget(p.surface2, Color32::TRANSPARENT, p.text);
    v.widgets.hovered = widget(p.surface3, Color32::TRANSPARENT, p.text);
    // X1: inputs, checkboxes and framed buttons get a visible outline.
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border_strong);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border_strong);
    v.widgets.active = widget(p.surface3, p.focus_ring, p.text);
    v.widgets.open = widget(p.surface2, p.border, p.text);

    v.table.striped = true;
    v.table.stripe_fill = Some(p.stripe);
    v.table.header_fill = p.surface;
    v.table.selected_row_fill = Some(p.row_selected);
    v.table.header_stroke = Stroke::new(1.0, p.border);
    v.table.row_stroke = Stroke::NONE;
    v.table.column_stroke = Stroke::new(1.0, p.border.gamma_multiply(0.6));
    v.table.resize_stroke = Some(Stroke::new(1.0, p.border));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_palette_follows_apply_and_interns() {
        assert!(std::ptr::eq(dark(), dark()));
        assert_eq!(dark().bg, theme::fallback(Kind::Dark).ui.bg);
        assert!(dark().dark && !light().dark);
        assert_ne!(dark().bg, light().bg);
    }
}
