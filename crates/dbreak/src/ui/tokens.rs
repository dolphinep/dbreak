//! Design tokens: colours for the dark (default) and light themes, spacing,
//! radii and font sizes. Every screen reads colours from [`Palette`] instead of
//! hard-coding them, so the two themes stay in step.

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle};

/// Spacing scale (px).
pub const S1: f32 = 4.0;
pub const S2: f32 = 8.0;
pub const S3: f32 = 12.0;
pub const S4: f32 = 16.0;

/// Corner radius of controls, cards and popups.
pub const RADIUS: u8 = 6;

/// Font sizes (pt).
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Dark,
    Light,
}

impl Theme {
    pub fn toggled(self) -> Self {
        match self {
            Theme::Dark => Theme::Light,
            Theme::Light => Theme::Dark,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Theme::Dark => "Dark",
            Theme::Light => "Light",
        }
    }
}

/// Colour roles. Names describe the job, not the hue.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    /// Window background, editor and grid body.
    pub bg: Color32,
    /// Side panels, bars, tab strips.
    pub surface: Color32,
    /// Raised: toolbar groups, inputs, popups, table header.
    pub surface2: Color32,
    pub border: Color32,
    /// X1: outline of inputs and unselected toggles (≥ 3:1 on `bg`, WCAG
    /// non-text contrast); `border` stays for dividers.
    pub border_strong: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_faint: Color32,
    /// Brand accent (mint from the logo).
    pub accent: Color32,
    /// Text drawn on an accent fill.
    pub on_accent: Color32,
    /// Accent used as text / thin lines (darker on light backgrounds).
    pub accent_text: Color32,
    /// Secondary accent (yolk): staged edits, primary keys, warnings.
    pub yolk: Color32,
    pub yolk_text: Color32,
    /// Danger / errors / production.
    pub danger: Color32,
    pub success: Color32,
    /// Row/cell tints in the grid.
    pub stripe: Color32,
    pub row_selected: Color32,
    pub cell_modified: Color32,
    pub row_inserted: Color32,
    pub row_deleted: Color32,
    pub danger_bg: Color32,
    /// SQL highlighting.
    pub syn_keyword: Color32,
    pub syn_string: Color32,
    pub syn_number: Color32,
    pub syn_comment: Color32,
}

const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

const fn tint(rgb: u32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied_const((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, alpha)
}

pub const DARK: Palette = Palette {
    bg: hex(0x0F1117),
    surface: hex(0x161922),
    surface2: hex(0x1E2230),
    border: hex(0x2A2F3E),
    border_strong: hex(0x5C6478),
    text: hex(0xE6E8EF),
    text_dim: hex(0x9AA1B2),
    text_faint: hex(0x7A8296),
    accent: hex(0xA6E6D9),
    on_accent: hex(0x0F1117),
    accent_text: hex(0xA6E6D9),
    yolk: hex(0xFFC800),
    yolk_text: hex(0xFFD54A),
    danger: hex(0xF26D6D),
    success: hex(0x5FD49A),
    stripe: tint(0xFFFFFF, 6),
    row_selected: tint(0xA6E6D9, 22),
    cell_modified: tint(0xFFC800, 30),
    row_inserted: tint(0x5FD49A, 34),
    row_deleted: tint(0xF26D6D, 38),
    danger_bg: tint(0xF26D6D, 30),
    syn_keyword: hex(0xC792EA),
    syn_string: hex(0xA6E6A0),
    syn_number: hex(0xF5B97A),
    syn_comment: hex(0x7A8296),
};

pub const LIGHT: Palette = Palette {
    bg: hex(0xFBFBFC),
    surface: hex(0xF1F2F5),
    surface2: hex(0xE7E9EE),
    border: hex(0xD6D9E0),
    border_strong: hex(0x878E9C),
    text: hex(0x1B1E27),
    text_dim: hex(0x585F6E),
    text_faint: hex(0x646A77),
    accent: hex(0xA6E6D9),
    on_accent: hex(0x0F1117),
    accent_text: hex(0x0F7A69),
    yolk: hex(0xFFC800),
    yolk_text: hex(0x9A6B00),
    danger: hex(0xC23B3B),
    success: hex(0x1E9E5E),
    stripe: tint(0x0F1117, 7),
    row_selected: tint(0x14806F, 22),
    cell_modified: tint(0xFFC800, 70),
    row_inserted: tint(0x1E9E5E, 40),
    row_deleted: tint(0xD64545, 40),
    danger_bg: tint(0xD64545, 26),
    syn_keyword: hex(0x8A2BB0),
    syn_string: hex(0x23803A),
    syn_number: hex(0xA0560F),
    syn_comment: hex(0x6B7280),
};

impl Palette {
    pub fn of(theme: Theme) -> &'static Palette {
        match theme {
            Theme::Dark => &DARK,
            Theme::Light => &LIGHT,
        }
    }
}

/// The palette of the theme currently applied to `ui`.
pub fn pal(ui: &egui::Ui) -> &'static Palette {
    if ui.visuals().dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

/// Same, from a context (for areas / popups drawn outside a `Ui`).
pub fn pal_ctx(ctx: &egui::Context) -> &'static Palette {
    if ctx.global_style().visuals.dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

/// Apply a theme to every style egui keeps (dark and light slots) and pin it.
pub fn apply(ctx: &egui::Context, theme: Theme) {
    let p = Palette::of(theme);
    let dark = theme == Theme::Dark;
    let egui_theme = if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(egui_theme);
    ctx.style_mut_of(egui_theme, |style| style_for(style, p, dark));
}

fn style_for(style: &mut egui::Style, p: &Palette, dark: bool) {
    use egui::style::{Selection, WidgetVisuals};

    let r = CornerRadius::same(RADIUS);
    style.text_styles = [
        (
            TextStyle::Small,
            FontId::new(FS_SMALL, FontFamily::Proportional),
        ),
        (
            TextStyle::Body,
            FontId::new(FS_BODY, FontFamily::Proportional),
        ),
        (
            TextStyle::Button,
            FontId::new(FS_BODY, FontFamily::Proportional),
        ),
        (TextStyle::Heading, FontId::new(FS_HEADING, semibold())),
        (
            TextStyle::Monospace,
            FontId::new(FS_MONO, FontFamily::Monospace),
        ),
    ]
    .into();

    let sp = &mut style.spacing;
    sp.item_spacing = egui::vec2(S2 - 2.0, S1);
    sp.button_padding = egui::vec2(S2, 3.0);
    sp.interact_size.y = 24.0;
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
        bg_fill: if dark {
            Color32::from_rgba_unmultiplied(166, 230, 217, 60)
        } else {
            Color32::from_rgba_unmultiplied(20, 128, 111, 50)
        },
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
    v.widgets.hovered = widget(
        if dark {
            p.border
        } else {
            Color32::from_rgb(0xDC, 0xDF, 0xE6)
        },
        Color32::TRANSPARENT,
        p.text,
    );
    // X1: inputs, checkboxes and framed buttons get a visible outline.
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border_strong);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border_strong);
    v.widgets.active = widget(p.border, p.accent_text, p.text);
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

/// WCAG 2.x relative luminance of an opaque colour.
#[cfg(test)]
pub fn luminance(c: Color32) -> f64 {
    let ch = |v: u8| {
        let v = f64::from(v) / 255.0;
        if v <= 0.039_28 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
}

/// WCAG contrast ratio of two opaque colours (1.0 ..= 21.0).
#[cfg(test)]
pub fn contrast(a: Color32, b: Color32) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_matches_known_pairs() {
        assert!((contrast(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 0.01);
        assert!((contrast(Color32::WHITE, Color32::WHITE) - 1.0).abs() < 1e-9);
    }

    /// Every text role that carries information (not placeholders) reads at
    /// WCAG AA (4.5:1) on the backgrounds it is drawn on, in both themes.
    #[test]
    fn text_roles_pass_wcag_aa_in_both_themes() {
        for (name, p) in [("dark", &DARK), ("light", &LIGHT)] {
            let text = [
                ("text", p.text),
                ("text_dim", p.text_dim),
                ("text_faint", p.text_faint),
                ("accent_text", p.accent_text),
                ("yolk_text", p.yolk_text),
                ("danger", p.danger),
                ("syn_keyword", p.syn_keyword),
                ("syn_string", p.syn_string),
                ("syn_number", p.syn_number),
                ("syn_comment", p.syn_comment),
            ];
            for (role, fg) in text {
                let r = contrast(fg, p.bg);
                assert!(r >= 4.5, "{name}: {role} on bg is {r:.2}:1");
            }
            for (role, fg) in [
                ("text", p.text),
                ("text_dim", p.text_dim),
                ("text_faint", p.text_faint),
            ] {
                let r = contrast(fg, p.surface);
                assert!(r >= 4.5, "{name}: {role} on surface is {r:.2}:1");
            }
            let r = contrast(p.border_strong, p.bg);
            assert!(r >= 3.0, "{name}: border_strong on bg is {r:.2}:1");
        }
    }
}
