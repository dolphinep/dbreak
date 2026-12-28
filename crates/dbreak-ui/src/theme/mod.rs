//! X2 theme engine (pure, no UI): a [`Theme`] is four colour tables —
//! `ui` (the roles every screen paints with), `syntax` (SQL highlighting),
//! `grid` (cell values) and `terminal` (16 ANSI colours + fg / bg / cursor /
//! selection) — read from TOML.
//!
//! Built-in presets are embedded from `assets/themes/*.toml`; user themes
//! live in `~/.config/dbreak/themes/*.toml` and may name only the keys they
//! change (`base = "dbreak-dark"` supplies the rest; without `base` the
//! DBreak theme of the same `kind` does). Colours are `#RGB`, `#RRGGBB` or
//! `#RRGGBBAA` (alpha for tints).
//!
//! `ui::tokens` is the egui-facing view over the active theme; this module
//! only parses, serialises, checks contrast and lists files.

pub mod plist;
pub mod vscode;

use crate::UiResult;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};

use egui::Color32;

/// One colour table: a plain struct of `Color32` fields plus by-name access
/// (TOML keys, the theme editor, the VS Code mapping).
macro_rules! colors {
    ($(#[$m:meta])* $name:ident { $($(#[$fm:meta])* $f:ident = $k:literal),* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub struct $name {
            $($(#[$fm])* pub $f: Color32,)*
        }

        impl $name {
            /// TOML keys, in display order.
            pub const KEYS: &'static [&'static str] = &[$($k),*];

            pub fn get(&self, key: &str) -> Option<Color32> {
                match key {
                    $($k => Some(self.$f),)*
                    _ => None,
                }
            }

            pub fn get_mut(&mut self, key: &str) -> Option<&mut Color32> {
                match key {
                    $($k => Some(&mut self.$f),)*
                    _ => None,
                }
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self { $($f: Color32::PLACEHOLDER,)* }
            }
        }
    };
}

colors! {
    /// Colour roles of the UI. Names describe the job, not the hue.
    UiColors {
        /// Window background, editor and grid body.
        bg = "bg",
        /// Side panels, bars, tab strips.
        surface = "surface",
        /// Raised: toolbar groups, inputs, popups, table header.
        surface2 = "surface2",
        /// Hover of rows and buttons.
        surface3 = "surface3",
        /// Dividers.
        border = "border",
        /// Outline of inputs and unselected toggles (≥ 3:1 on `bg`).
        border_strong = "border_strong",
        text = "text",
        text_dim = "text_dim",
        text_faint = "text_faint",
        /// X14: placeholder (hint) text of empty inputs, drawn in italics.
        /// Dimmer than `text_faint` so it never reads as a value: ≥ 3.1:1 on
        /// `bg` / `surface` / `surface2` (4.5:1 in high-contrast themes) and
        /// at least [`PLACEHOLDER_DL`] lightness away from `text`. Optional
        /// in theme files: missing, it is derived ([`derive_placeholder`]).
        placeholder = "placeholder",
        /// Brand accent (mint from the logo): fills.
        accent = "accent",
        /// Text drawn on an accent fill.
        on_accent = "on_accent",
        /// Accent used as text / thin lines.
        accent_text = "accent_text",
        /// Keyboard focus ring (≥ 3:1 on `bg`).
        focus_ring = "focus_ring",
        /// Secondary accent (yolk): staged edits, primary keys, warnings.
        yolk = "yolk",
        yolk_text = "yolk_text",
        /// Danger / errors / production.
        danger = "danger",
        /// Text drawn on a danger fill (destructive buttons). Optional in
        /// theme files: missing, it follows `danger` ([`on_fill`]).
        on_danger = "on_danger",
        success = "success",
        info = "info",
        /// Row / cell tints (alpha).
        stripe = "stripe",
        row_selected = "row_selected",
        selection_inactive = "selection_inactive",
        /// Text selection in editors and inputs.
        text_selection = "text_selection",
        cell_modified = "cell_modified",
        row_inserted = "row_inserted",
        row_deleted = "row_deleted",
        danger_bg = "danger_bg",
        info_bg = "info_bg",
        warning_bg = "warning_bg",
        /// Tint over editors / terminals bound to a production source.
        prod_tint = "prod_tint",
        /// Scrim behind dialogs.
        overlay = "overlay",
        chart_1 = "chart_1",
        chart_2 = "chart_2",
        chart_3 = "chart_3",
        chart_4 = "chart_4",
        chart_5 = "chart_5",
        chart_6 = "chart_6",
    }
}

colors! {
    /// SQL highlighting.
    SyntaxColors {
        keyword = "keyword",
        string = "string",
        number = "number",
        comment = "comment",
        operator = "operator",
        identifier = "identifier",
        function = "function",
        ty = "type",
        /// `:name` parameters.
        parameter = "parameter",
        error = "error",
    }
}

colors! {
    /// Cell values in the data grid.
    GridColors {
        null = "null",
        number = "number",
        bool_true = "bool_true",
        bool_false = "bool_false",
        /// Foreign-key values (links).
        fk = "fk",
        /// `default` placeholders of new rows.
        default = "default",
    }
}

/// The built-in terminal's colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TermColors {
    /// black, red, green, yellow, blue, magenta, cyan, white, then the bright eight.
    pub ansi: [Color32; 16],
    pub fg: Color32,
    pub bg: Color32,
    pub cursor: Color32,
    pub selection: Color32,
}

impl Default for TermColors {
    fn default() -> Self {
        Self {
            ansi: [Color32::PLACEHOLDER; 16],
            fg: Color32::PLACEHOLDER,
            bg: Color32::PLACEHOLDER,
            cursor: Color32::PLACEHOLDER,
            selection: Color32::PLACEHOLDER,
        }
    }
}

/// Names of the 16 ANSI slots (theme editor labels, VS Code keys).
pub const ANSI_NAMES: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "bright_black",
    "bright_red",
    "bright_green",
    "bright_yellow",
    "bright_blue",
    "bright_magenta",
    "bright_cyan",
    "bright_white",
];

impl TermColors {
    pub const KEYS: &'static [&'static str] = &["fg", "bg", "cursor", "selection"];

    pub fn get(&self, key: &str) -> Option<Color32> {
        match key {
            "fg" => Some(self.fg),
            "bg" => Some(self.bg),
            "cursor" => Some(self.cursor),
            "selection" => Some(self.selection),
            k => ANSI_NAMES
                .iter()
                .position(|n| *n == k)
                .map(|i| self.ansi[i]),
        }
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Color32> {
        match key {
            "fg" => Some(&mut self.fg),
            "bg" => Some(&mut self.bg),
            "cursor" => Some(&mut self.cursor),
            "selection" => Some(&mut self.selection),
            k => ANSI_NAMES
                .iter()
                .position(|n| *n == k)
                .map(|i| &mut self.ansi[i]),
        }
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Dark,
    Light,
}

impl Kind {
    pub fn is_dark(self) -> bool {
        self == Kind::Dark
    }
}

/// Where a theme came from.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Origin {
    #[default]
    Builtin,
    /// A file in the user theme folder.
    User(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Meta {
    /// File stem: `dbreak-dark`, `night-toast`.
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub high_contrast: bool,
    pub author: String,
    pub license: String,
    /// The theme this one was layered on (`base = …`), if any.
    pub base: Option<String>,
    pub origin: Origin,
}

/// A whole theme.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Theme {
    pub meta: Meta,
    pub ui: UiColors,
    pub syntax: SyntaxColors,
    pub grid: GridColors,
    pub terminal: TermColors,
}

/// Which colour table a key belongs to (theme editor, contrast pairs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Ui,
    Syntax,
    Grid,
    Terminal,
}

impl Section {
    pub const ALL: [Section; 4] = [
        Section::Ui,
        Section::Syntax,
        Section::Grid,
        Section::Terminal,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Section::Ui => "ui",
            Section::Syntax => "syntax",
            Section::Grid => "grid",
            Section::Terminal => "terminal",
        }
    }

    /// Every key of the section (terminal: fg/bg/cursor/selection + 16 ANSI).
    pub fn keys(self) -> Vec<&'static str> {
        match self {
            Section::Ui => UiColors::KEYS.to_vec(),
            Section::Syntax => SyntaxColors::KEYS.to_vec(),
            Section::Grid => GridColors::KEYS.to_vec(),
            Section::Terminal => TermColors::KEYS
                .iter()
                .chain(ANSI_NAMES.iter())
                .copied()
                .collect(),
        }
    }
}

impl Theme {
    pub fn get(&self, s: Section, key: &str) -> Option<Color32> {
        match s {
            Section::Ui => self.ui.get(key),
            Section::Syntax => self.syntax.get(key),
            Section::Grid => self.grid.get(key),
            Section::Terminal => self.terminal.get(key),
        }
    }

    pub fn get_mut(&mut self, s: Section, key: &str) -> Option<&mut Color32> {
        match s {
            Section::Ui => self.ui.get_mut(key),
            Section::Syntax => self.syntax.get_mut(key),
            Section::Grid => self.grid.get_mut(key),
            Section::Terminal => self.terminal.get_mut(key),
        }
    }

    pub fn is_dark(&self) -> bool {
        self.meta.kind.is_dark()
    }
}

// ------------------------------------------------------------------ colours

/// `#RGB`, `#RGBA`, `#RRGGBB` or `#RRGGBBAA` (alpha unmultiplied).
pub fn parse_color(s: &str) -> Option<Color32> {
    let h = s.trim().strip_prefix('#')?;
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let nib = |i: usize| u8::from_str_radix(&h[i..=i], 16).ok().map(|v| v * 17);
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    let (r, g, b, a) = match h.len() {
        3 => (nib(0)?, nib(1)?, nib(2)?, 255),
        4 => (nib(0)?, nib(1)?, nib(2)?, nib(3)?),
        6 => (byte(0)?, byte(2)?, byte(4)?, 255),
        8 => (byte(0)?, byte(2)?, byte(4)?, byte(6)?),
        _ => return None,
    };
    Some(Color32::from_rgba_unmultiplied(r, g, b, a))
}

/// The unmultiplied channel that premultiplies back to exactly `stored`.
fn unpremultiply(stored: u8, a: u8) -> u8 {
    let guess = (u16::from(stored) * 255 + u16::from(a) / 2) / u16::from(a.max(1));
    let guess = guess.min(255) as u8;
    let back = |v: u8| Color32::from_rgba_unmultiplied(v, 0, 0, a).r();
    if back(guess) == stored {
        return guess;
    }
    (0..=255u8)
        .filter(|&v| back(v) == stored)
        .min_by_key(|&v| (i16::from(v) - i16::from(guess)).abs())
        .unwrap_or(guess)
}

/// Inverse of [`parse_color`]: `#RRGGBB`, or `#RRGGBBAA` with alpha, chosen
/// so that parsing it again gives the same `Color32`.
pub fn color_hex(c: Color32) -> String {
    let a = c.a();
    if a == 255 {
        return format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b());
    }
    if a == 0 {
        return "#00000000".into();
    }
    let (r, g, b) = (
        unpremultiply(c.r(), a),
        unpremultiply(c.g(), a),
        unpremultiply(c.b(), a),
    );
    format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
}

/// WCAG 2.x relative luminance (alpha ignored).
pub fn luminance(c: Color32) -> f64 {
    let ch = |v: u8| {
        let v = f64::from(v) / 255.0;
        if v <= 0.039_28 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b)
}

/// WCAG contrast ratio (1.0 ..= 21.0). A translucent `fg` is first laid
/// over `bg`.
pub fn contrast(fg: Color32, bg: Color32) -> f64 {
    let fg = over(fg, bg);
    let (la, lb) = (luminance(fg), luminance(bg));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Text colour for a `fill` (`on_danger` when a theme file has none): white
/// or the darker of `bg` / `text`, whichever reads better on the fill.
pub fn on_fill(fill: Color32, bg: Color32, text: Color32) -> Color32 {
    let dark = if luminance(bg) < luminance(text) {
        bg
    } else {
        text
    };
    if contrast(Color32::WHITE, fill) >= contrast(dark, fill) {
        Color32::WHITE
    } else {
        dark
    }
}

/// CIE L* lightness (0 ..= 100) of a colour (alpha ignored).
pub fn lightness(c: Color32) -> f64 {
    let y = luminance(c);
    if y > 216.0 / 24_389.0 {
        116.0 * y.cbrt() - 16.0
    } else {
        y * 24_389.0 / 27.0
    }
}

/// X14: minimum contrast of `placeholder` on the surfaces inputs sit on.
pub const PLACEHOLDER_MIN: f64 = 3.1;
/// The same in high-contrast themes (AA for text).
pub const PLACEHOLDER_MIN_HC: f64 = 4.5;
/// Minimum L* distance between `placeholder` and `text`.
pub const PLACEHOLDER_DL: f64 = 10.0;

/// The surfaces a text input is drawn on (input fill = `bg`, bare inputs
/// inside toolbar groups = `surface2`, forms on panels = `surface`).
fn input_grounds(ui: &UiColors) -> [Color32; 3] {
    [ui.bg, ui.surface, ui.surface2]
}

/// Whether `c` works as the placeholder colour of `ui`.
pub fn placeholder_ok(ui: &UiColors, c: Color32, high_contrast: bool) -> bool {
    let min = if high_contrast {
        PLACEHOLDER_MIN_HC
    } else {
        PLACEHOLDER_MIN
    };
    input_grounds(ui).iter().all(|&g| contrast(c, g) >= min)
        && (lightness(c) - lightness(ui.text)).abs() >= PLACEHOLDER_DL
}

/// The `placeholder` of a theme file without one: `text_faint` moved toward
/// `bg` in 2 % steps while it keeps the minimum contrast on every input
/// surface — the dimmest readable grey, so a hint never looks like a value.
/// `assets/themes/gen_presets.py` writes the same rule (integer mixing,
/// identical rounding) into every preset.
pub fn derive_placeholder(ui: &UiColors, high_contrast: bool) -> Color32 {
    let min = if high_contrast {
        PLACEHOLDER_MIN_HC
    } else {
        PLACEHOLDER_MIN
    };
    let (from, to) = (ui.text_faint, ui.bg);
    let mix = |k: i32| {
        let ch = |a: u8, b: u8| {
            let (a, b) = (i32::from(a), i32::from(b));
            let v = a * 50 + (b - a) * k;
            ((2 * v + 50) / 100).clamp(0, 255) as u8
        };
        Color32::from_rgb(
            ch(from.r(), to.r()),
            ch(from.g(), to.g()),
            ch(from.b(), to.b()),
        )
    };
    let mut best = Color32::from_rgb(from.r(), from.g(), from.b());
    for k in 1..=50 {
        let c = mix(k);
        if input_grounds(ui).iter().all(|&g| contrast(c, g) >= min) {
            best = c;
        } else {
            break;
        }
    }
    best
}

/// `top` composited over an opaque `below`.
pub fn over(top: Color32, below: Color32) -> Color32 {
    if top.a() == 255 {
        return top;
    }
    let [r, g, b, a] = top.to_srgba_unmultiplied();
    let t = f32::from(a) / 255.0;
    let mix = |x: u8, y: u8| (f32::from(y) + (f32::from(x) - f32::from(y)) * t).round() as u8;
    Color32::from_rgb(mix(r, below.r()), mix(g, below.g()), mix(b, below.b()))
}

// ------------------------------------------------------------------ contrast

/// One contrast requirement between two theme colours.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub fg: (Section, &'static str),
    pub bg: (Section, &'static str),
    /// 4.5 for text, 3.0 for borders / focus rings.
    pub min: f64,
    pub ratio: f64,
}

impl Check {
    pub fn ok(&self) -> bool {
        self.ratio >= self.min
    }

    pub fn label(&self) -> String {
        format!("{} on {}", self.fg.1, self.bg.1)
    }
}

/// The pairs every theme must pass (WCAG AA): information-carrying text on
/// the surfaces it is drawn on (4.5:1) and input borders / focus rings
/// against the background (3:1, non-text contrast).
pub fn checks(t: &Theme) -> Vec<Check> {
    use Section::*;
    type Key = (Section, &'static str);
    let mut pairs: Vec<(Key, Key, f64)> = Vec::new();
    for fg in ["text", "text_dim", "text_faint"] {
        for bg in ["bg", "surface"] {
            pairs.push(((Ui, fg), (Ui, bg), 4.5));
        }
    }
    pairs.push(((Ui, "text"), (Ui, "surface2"), 4.5));
    let ph = if t.meta.high_contrast {
        PLACEHOLDER_MIN_HC
    } else {
        PLACEHOLDER_MIN
    };
    for bg in ["bg", "surface", "surface2"] {
        pairs.push(((Ui, "placeholder"), (Ui, bg), ph));
    }
    for fg in ["accent_text", "yolk_text", "danger", "success", "info"] {
        pairs.push(((Ui, fg), (Ui, "bg"), 4.5));
    }
    pairs.push(((Ui, "on_accent"), (Ui, "accent"), 4.5));
    pairs.push(((Ui, "on_danger"), (Ui, "danger"), 4.5));
    for k in SyntaxColors::KEYS {
        pairs.push(((Syntax, k), (Ui, "bg"), 4.5));
    }
    for k in GridColors::KEYS {
        pairs.push(((Grid, k), (Ui, "bg"), 4.5));
    }
    pairs.push(((Terminal, "fg"), (Terminal, "bg"), 4.5));
    pairs.push(((Ui, "border_strong"), (Ui, "bg"), 3.0));
    pairs.push(((Ui, "focus_ring"), (Ui, "bg"), 3.0));
    pairs.push(((Ui, "focus_ring"), (Ui, "surface"), 3.0));
    pairs
        .into_iter()
        .map(|(fg, bg, min)| {
            let (Some(f), Some(b)) = (t.get(fg.0, fg.1), t.get(bg.0, bg.1)) else {
                return Check {
                    fg,
                    bg,
                    min,
                    ratio: 0.0,
                };
            };
            Check {
                fg,
                bg,
                min,
                ratio: contrast(f, b),
            }
        })
        .collect()
}

/// The failing checks only.
pub fn contrast_warnings(t: &Theme) -> Vec<Check> {
    checks(t).into_iter().filter(|c| !c.ok()).collect()
}

// ------------------------------------------------------------------ TOML

#[derive(serde::Deserialize, serde::Serialize, Default)]
struct RawTheme {
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: Option<Kind>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    high_contrast: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    license: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    #[serde(default)]
    ui: BTreeMap<String, String>,
    #[serde(default)]
    syntax: BTreeMap<String, String>,
    #[serde(default)]
    grid: BTreeMap<String, String>,
    #[serde(default)]
    terminal: RawTerm,
}

#[derive(serde::Deserialize, serde::Serialize, Default)]
struct RawTerm {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ansi: Option<Vec<String>>,
    #[serde(flatten)]
    rest: BTreeMap<String, String>,
}

/// Parse a theme file. `id` is its file stem. `resolve` finds a base theme
/// by id (built-ins and other user themes); without one, every key must be
/// present. Returns the theme and notes about ignored keys / bad values.
pub fn parse(
    id: &str,
    text: &str,
    resolve: &dyn Fn(&str) -> Option<Theme>,
) -> UiResult<(Theme, Vec<String>)> {
    let raw: RawTheme = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut notes = Vec::new();
    let kind = raw.kind.unwrap_or_default();
    let base_id = raw.base.clone().or_else(|| {
        let own = match kind {
            Kind::Dark => "dbreak-dark",
            Kind::Light => "dbreak-light",
        };
        (own != id).then(|| own.to_owned())
    });
    let mut t = match &base_id {
        Some(b) => resolve(b).ok_or_else(|| format!("unknown base theme {b:?}"))?,
        None => Theme::default(),
    };
    let complete = base_id.is_none();
    t.meta = Meta {
        id: id.to_owned(),
        name: if raw.name.is_empty() {
            id.to_owned()
        } else {
            raw.name.clone()
        },
        kind: raw.kind.unwrap_or(t.meta.kind),
        high_contrast: raw.high_contrast,
        author: raw.author.clone(),
        license: raw.license.clone(),
        base: raw.base.clone(),
        origin: Origin::Builtin,
    };
    let mut put = |section: Section, map: &BTreeMap<String, String>, t: &mut Theme| {
        for (k, v) in map {
            match (t.get_mut(section, k), parse_color(v)) {
                (Some(slot), Some(c)) => *slot = c,
                (None, _) => notes.push(format!("[{}] unknown key {k:?}", section.name())),
                (Some(_), None) => {
                    notes.push(format!("[{}] {k}: bad colour {v:?}", section.name()))
                }
            }
        }
    };
    put(Section::Ui, &raw.ui, &mut t);
    // `on_danger` came after the first theme files: without it, derive it
    // from this theme's `danger` (a base's value would follow the base's red).
    if !raw.ui.contains_key("on_danger") {
        t.ui.on_danger = on_fill(t.ui.danger, t.ui.bg, t.ui.text);
    }
    // X14: `placeholder` likewise follows this theme's own greys.
    if !raw.ui.contains_key("placeholder") {
        t.ui.placeholder = derive_placeholder(&t.ui, t.meta.high_contrast);
    }
    put(Section::Syntax, &raw.syntax, &mut t);
    put(Section::Grid, &raw.grid, &mut t);
    put(Section::Terminal, &raw.terminal.rest, &mut t);
    if let Some(ansi) = &raw.terminal.ansi {
        if ansi.len() != 16 {
            notes.push(format!(
                "[terminal] ansi has {} colours, wants 16",
                ansi.len()
            ));
        }
        for (i, v) in ansi.iter().take(16).enumerate() {
            match parse_color(v) {
                Some(c) => t.terminal.ansi[i] = c,
                None => notes.push(format!("[terminal] ansi[{i}]: bad colour {v:?}")),
            }
        }
    }
    if complete {
        let t = &t;
        let missing: Vec<String> = Section::ALL
            .iter()
            .flat_map(|&s| {
                s.keys()
                    .into_iter()
                    .filter(move |k| t.get(s, k) == Some(Color32::PLACEHOLDER))
                    .map(move |k| format!("{}.{k}", s.name()))
            })
            .collect();
        if !missing.is_empty() {
            return Err(format!("no base theme and missing keys: {}", missing.join(", ")).into());
        }
    }
    Ok((t, notes))
}

/// The whole theme as TOML (every key; `base` dropped, since all values
/// are written out).
pub fn to_toml(t: &Theme) -> String {
    let map = |s: Section| -> BTreeMap<String, String> {
        s.keys()
            .into_iter()
            .filter(|k| !(s == Section::Terminal && ANSI_NAMES.contains(k)))
            .filter_map(|k| t.get(s, k).map(|c| (k.to_owned(), color_hex(c))))
            .collect()
    };
    let raw = RawTheme {
        name: t.meta.name.clone(),
        kind: Some(t.meta.kind),
        high_contrast: t.meta.high_contrast,
        author: t.meta.author.clone(),
        license: t.meta.license.clone(),
        base: None,
        ui: map(Section::Ui),
        syntax: map(Section::Syntax),
        grid: map(Section::Grid),
        terminal: RawTerm {
            ansi: Some(t.terminal.ansi.iter().map(|&c| color_hex(c)).collect()),
            rest: map(Section::Terminal),
        },
    };
    let body = toml::to_string(&raw).unwrap_or_default();
    format!("# DBreak theme (docs/THEMES.md)\n{body}")
}

// ------------------------------------------------------------------ presets

/// Built-in presets, in gallery order.
const PRESETS: &[(&str, &str)] = &[
    (
        "dbreak-dark",
        include_str!("../../../../assets/themes/dbreak-dark.toml"),
    ),
    (
        "dbreak-light",
        include_str!("../../../../assets/themes/dbreak-light.toml"),
    ),
    (
        "high-contrast-dark",
        include_str!("../../../../assets/themes/high-contrast-dark.toml"),
    ),
    (
        "high-contrast-light",
        include_str!("../../../../assets/themes/high-contrast-light.toml"),
    ),
    (
        "catppuccin-latte",
        include_str!("../../../../assets/themes/catppuccin-latte.toml"),
    ),
    (
        "catppuccin-frappe",
        include_str!("../../../../assets/themes/catppuccin-frappe.toml"),
    ),
    (
        "catppuccin-macchiato",
        include_str!("../../../../assets/themes/catppuccin-macchiato.toml"),
    ),
    (
        "catppuccin-mocha",
        include_str!("../../../../assets/themes/catppuccin-mocha.toml"),
    ),
    (
        "dracula",
        include_str!("../../../../assets/themes/dracula.toml"),
    ),
    (
        "solarized-dark",
        include_str!("../../../../assets/themes/solarized-dark.toml"),
    ),
    (
        "solarized-light",
        include_str!("../../../../assets/themes/solarized-light.toml"),
    ),
];

/// X9 (2): presets are parsed one at a time, when first asked for (start-up
/// needs one or two; the gallery asks for all of them).
static PARSED: [OnceLock<Option<Theme>>; PRESETS.len()] =
    [const { OnceLock::new() }; PRESETS.len()];

fn preset(i: usize) -> Option<&'static Theme> {
    PARSED[i]
        .get_or_init(|| {
            let (id, text) = PRESETS[i];
            // `extends` names an earlier preset (parsed on demand too).
            let found = |b: &str| {
                PRESETS[..i]
                    .iter()
                    .position(|(p, _)| *p == b)
                    .and_then(preset)
                    .cloned()
            };
            match parse(id, text, &found) {
                Ok((t, _)) => Some(t),
                Err(e) => {
                    tracing::error!("built-in theme {id}: {e}");
                    None
                }
            }
        })
        .as_ref()
}

static BUILTIN: LazyLock<Vec<Theme>> =
    LazyLock::new(|| (0..PRESETS.len()).filter_map(preset).cloned().collect());

/// Every built-in preset.
pub fn builtin() -> &'static [Theme] {
    &BUILTIN
}

/// A built-in preset by id.
pub fn builtin_by_id(id: &str) -> Option<&'static Theme> {
    (0..PRESETS.len())
        .filter(|&i| PRESETS[i].0 == id)
        .find_map(preset)
        .filter(|t| t.meta.id == id)
}

/// DBreak Dark / Light (always present).
pub fn fallback(kind: Kind) -> &'static Theme {
    let id = match kind {
        Kind::Dark => "dbreak-dark",
        Kind::Light => "dbreak-light",
    };
    builtin_by_id(id)
        .or_else(|| BUILTIN.first())
        .expect("the DBreak presets are embedded and tested")
}

/// Settings written before X2 say `"dark"` / `"light"`.
pub fn normalize_id(id: &str) -> String {
    match id {
        "dark" | "" => "dbreak-dark".into(),
        "light" => "dbreak-light".into(),
        other => other.to_owned(),
    }
}

// ------------------------------------------------------------------ user themes

/// One user theme file as last read.
#[derive(Clone, Debug)]
pub struct UserTheme {
    pub path: PathBuf,
    /// `Err` = the file did not parse (shown in Appearance).
    pub theme: UiResult<Theme>,
    pub notes: Vec<String>,
}

/// `(path, modified)` of every `*.toml` in `dir`, sorted — the hot-reload
/// fingerprint.
pub fn scan(dir: &Path) -> Vec<(PathBuf, std::time::SystemTime)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v: Vec<_> = rd
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .filter_map(|p| {
            let m = std::fs::metadata(&p).and_then(|m| m.modified()).ok()?;
            Some((p, m))
        })
        .collect();
    v.sort();
    v
}

/// Read every user theme in `dir`. Bases may be built-ins or other user
/// themes (one level of lookup per file, in name order).
pub fn load_user(dir: &Path) -> Vec<UserTheme> {
    let mut out: Vec<UserTheme> = Vec::new();
    for (path, _) in scan(dir) {
        let id = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let text = match dbreak_core::limits::read_text_capped(
            &path,
            "Theme file",
            dbreak_core::limits::MAX_THEME_FILE_BYTES,
        ) {
            Ok(t) => t,
            Err(e) => {
                out.push(UserTheme {
                    path,
                    theme: Err(e.into()),
                    notes: Vec::new(),
                });
                continue;
            }
        };
        let resolve = |b: &str| {
            builtin_by_id(b).cloned().or_else(|| {
                out.iter()
                    .filter_map(|u| u.theme.as_ref().ok())
                    .find(|t| t.meta.id == b)
                    .cloned()
            })
        };
        let (theme, notes) = match parse(&id, &text, &resolve) {
            Ok((mut t, n)) => {
                t.meta.origin = Origin::User(path.clone());
                (Ok(t), n)
            }
            Err(e) => (Err(e), Vec::new()),
        };
        out.push(UserTheme { path, theme, notes });
    }
    out
}

/// A file-system-safe id from a display name: `One Dark Pro` → `one-dark-pro`.
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let s = s.trim_end_matches('-').to_owned();
    if s.is_empty() { "theme".into() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_base(_: &str) -> Option<Theme> {
        None
    }

    #[test]
    fn every_preset_parses_without_notes() {
        assert_eq!(builtin().len(), PRESETS.len(), "a preset failed to parse");
        for (id, text) in PRESETS {
            let found = |b: &str| builtin_by_id(b).cloned();
            let (t, notes) = parse(id, text, &found).unwrap();
            assert!(notes.is_empty(), "{id}: {notes:?}");
            assert!(!t.meta.name.is_empty());
            assert!(!t.meta.license.is_empty(), "{id}: licence missing");
            // X9 (2): parsed on demand, the same theme as in the full list.
            let one = builtin_by_id(id).expect("by id");
            assert_eq!(one.meta.id, *id);
            assert!(
                builtin()
                    .iter()
                    .any(|b| b.meta.id == *id && b.meta.name == one.meta.name)
            );
        }
    }

    #[test]
    fn dbreak_presets_are_complete_on_their_own() {
        for id in ["dbreak-dark", "dbreak-light"] {
            let text = PRESETS.iter().find(|(i, _)| *i == id).unwrap().1;
            parse(id, text, &no_base).unwrap();
        }
    }

    /// Every preset reads at WCAG AA: information text ≥ 4.5:1 on the
    /// surfaces it is drawn on, borders / focus rings ≥ 3:1.
    #[test]
    fn every_preset_passes_contrast() {
        for t in builtin() {
            let bad: Vec<String> = contrast_warnings(t)
                .iter()
                .map(|c| format!("{} {:.2}:1 < {}", c.label(), c.ratio, c.min))
                .collect();
            assert!(bad.is_empty(), "{}: {bad:?}", t.meta.id);
        }
    }

    #[test]
    fn toml_round_trip_is_exact() {
        for t in builtin() {
            let text = to_toml(t);
            let found = |b: &str| builtin_by_id(b).cloned();
            let (back, notes) = parse(&t.meta.id, &text, &found).unwrap();
            assert!(notes.is_empty(), "{notes:?}");
            assert_eq!(back.ui, t.ui, "{}", t.meta.id);
            assert_eq!(back.syntax, t.syntax);
            assert_eq!(back.grid, t.grid);
            assert_eq!(back.terminal, t.terminal);
            assert_eq!(back.meta.name, t.meta.name);
            assert_eq!(back.meta.kind, t.meta.kind);
        }
    }

    #[test]
    fn on_danger_follows_danger_when_a_file_has_none() {
        // The generator writes the same rule into every preset.
        for t in builtin() {
            assert_eq!(
                t.ui.on_danger,
                on_fill(t.ui.danger, t.ui.bg, t.ui.text),
                "{}",
                t.meta.id
            );
        }
        // A user theme that changes `danger` only gets a matching on_danger.
        let found = |b: &str| builtin_by_id(b).cloned();
        let text = "name = \"Deep Red\"\nbase = \"dbreak-dark\"\n[ui]\ndanger = \"#8B0000\"\n";
        let (t, _) = parse("deep-red", text, &found).unwrap();
        assert_eq!(t.ui.on_danger, Color32::WHITE);
        // An explicit value wins.
        let text = "base = \"dbreak-dark\"\n[ui]\non_danger = \"#101010\"\n";
        let (t, _) = parse("own", text, &found).unwrap();
        assert_eq!(t.ui.on_danger, Color32::from_rgb(0x10, 0x10, 0x10));
    }

    /// X14: every preset names its placeholder, it reads (≥ 3.1:1 on the
    /// input surfaces, 4.5:1 in high contrast), is visibly away from `text`
    /// (ΔL*), and equals what the derivation rule gives (the generator and
    /// the parser agree).
    #[test]
    fn every_preset_has_a_readable_distinct_placeholder() {
        for (id, text) in PRESETS {
            assert!(
                text.contains("\nplaceholder = \""),
                "{id}: no placeholder key"
            );
        }
        for t in builtin() {
            let ui = &t.ui;
            assert!(
                placeholder_ok(ui, ui.placeholder, t.meta.high_contrast),
                "{}: placeholder {} too faint or too close to text",
                t.meta.id,
                color_hex(ui.placeholder)
            );
            assert!(contrast(ui.placeholder, ui.bg) >= 3.0, "{}", t.meta.id);
            assert!(
                (lightness(ui.placeholder) - lightness(ui.text)).abs() >= PLACEHOLDER_DL,
                "{}",
                t.meta.id
            );
            assert_ne!(ui.placeholder, ui.text, "{}", t.meta.id);
            assert_eq!(
                ui.placeholder,
                derive_placeholder(ui, t.meta.high_contrast),
                "{}: generator and parser disagree",
                t.meta.id
            );
        }
    }

    #[test]
    fn placeholder_is_derived_when_a_file_has_none() {
        let found = |b: &str| builtin_by_id(b).cloned();
        // A pre-X14 user theme (no placeholder key) gets one from its greys.
        let text = "base = \"dbreak-dark\"\n[ui]\ntext_faint = \"#8A8A8A\"\n";
        let (t, notes) = parse("old", text, &found).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(t.ui.placeholder, derive_placeholder(&t.ui, false));
        assert!(placeholder_ok(&t.ui, t.ui.placeholder, false));
        assert_ne!(
            t.ui.placeholder,
            builtin_by_id("dbreak-dark").unwrap().ui.placeholder
        );
        // An explicit value wins.
        let text = "base = \"dbreak-dark\"\n[ui]\nplaceholder = \"#707070\"\n";
        let (t, _) = parse("own", text, &found).unwrap();
        assert_eq!(t.ui.placeholder, Color32::from_rgb(0x70, 0x70, 0x70));
        // A file written by this version still parses in one that has no
        // `placeholder` role: the key is only an "unknown key" note there,
        // which is what an older parser does with any key it lacks.
        let written = to_toml(builtin_by_id("dbreak-dark").unwrap());
        assert!(written.contains("placeholder = "));
    }

    #[test]
    fn partial_user_theme_layers_on_its_base() {
        let text = "name = \"Night Toast\"\nbase = \"dbreak-dark\"\n[ui]\naccent = \"#F5B97A\"\n\
                    nope = \"#000\"\n[syntax]\nkeyword = \"#FF9E64\"\n[terminal]\nred = \"#F7768E\"\n";
        let found = |b: &str| builtin_by_id(b).cloned();
        let (t, notes) = parse("night-toast", text, &found).unwrap();
        let base = builtin_by_id("dbreak-dark").unwrap();
        assert_eq!(t.ui.accent, Color32::from_rgb(0xF5, 0xB9, 0x7A));
        assert_eq!(t.ui.bg, base.ui.bg);
        assert_eq!(t.syntax.keyword, Color32::from_rgb(0xFF, 0x9E, 0x64));
        assert_eq!(t.terminal.ansi[1], Color32::from_rgb(0xF7, 0x76, 0x8E));
        assert_eq!(t.meta.kind, Kind::Dark);
        assert_eq!(notes.len(), 1, "{notes:?}");
        // Without a base the light kind picks DBreak Light.
        let (l, _) = parse("x", "kind = \"light\"\n", &found).unwrap();
        assert_eq!(l.ui.bg, builtin_by_id("dbreak-light").unwrap().ui.bg);
        assert!(parse("x", "base = \"nope\"\n", &found).is_err());
    }

    #[test]
    fn colour_parsing() {
        assert_eq!(parse_color("#fff"), Some(Color32::WHITE));
        assert_eq!(parse_color("#000000"), Some(Color32::BLACK));
        assert_eq!(parse_color("#00000000"), Some(Color32::TRANSPARENT));
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("123456"), None);
        assert_eq!(parse_color("#GG0000"), None);
        for s in ["#A6E6D916", "#FFFFFF06", "#0F111707", "#F26D6D26"] {
            let c = parse_color(s).unwrap();
            assert_eq!(parse_color(&color_hex(c)), Some(c), "{s}");
        }
    }

    #[test]
    fn contrast_matches_known_pairs() {
        assert!((contrast(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 0.01);
        assert!((contrast(Color32::WHITE, Color32::WHITE) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn user_folder_loads_and_reports_errors() {
        let dir = std::env::temp_dir().join(format!("dbreak-themes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.toml"), "name = \"A\"\n[ui]\nbg = \"#101010\"\n").unwrap();
        std::fs::write(
            dir.join("b.toml"),
            "base = \"a\"\n[ui]\ntext = \"#EEEEEE\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("c.toml"), "this is = = not toml").unwrap();
        std::fs::write(dir.join("readme.txt"), "ignored").unwrap();
        let v = load_user(&dir);
        assert_eq!(v.len(), 3);
        let b = v[1].theme.as_ref().unwrap();
        assert_eq!(b.ui.bg, Color32::from_rgb(0x10, 0x10, 0x10));
        assert_eq!(b.meta.origin, Origin::User(dir.join("b.toml")));
        assert!(v[2].theme.is_err());
        assert_eq!(scan(&dir).len(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn slugs_and_old_ids() {
        assert_eq!(slug("One Dark Pro"), "one-dark-pro");
        assert_eq!(slug("  Frappé!! "), "frapp");
        assert_eq!(slug("///"), "theme");
        assert_eq!(normalize_id("dark"), "dbreak-dark");
        assert_eq!(normalize_id("light"), "dbreak-light");
        assert_eq!(normalize_id("dracula"), "dracula");
    }
}
