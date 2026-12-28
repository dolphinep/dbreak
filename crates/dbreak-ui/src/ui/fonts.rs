//! Bundled fonts (all SIL OFL 1.1, licences next to them in `assets/fonts/`,
//! sources in `assets/fonts/README.md`): a UI face picked in Settings →
//! Appearance (X6b: Inter, IBM Plex Sans or Source Sans 3; X15: Geist,
//! Anuphan, or a .ttf / .otf file of your own), an editor / mono face (IBM
//! Plex Mono by default; X15: JetBrains Mono (Regular or Medium), Geist
//! Mono, or a file), IBM Plex Sans Thai Looped as the Thai fallback of
//! every family (Anuphan itself when it is the UI face), Phosphor for icons.
//! Inter stays in every proportional family as the fallback for key symbols
//! (⌘ ⌥ ⇧ ↵) the other faces lack.

use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily, FontTweak};

const INTER: &[u8] = include_bytes!("../../../../assets/fonts/Inter-Regular.ttf");
const INTER_SEMIBOLD: &[u8] = include_bytes!("../../../../assets/fonts/Inter-SemiBold.ttf");
const PLEX_SANS: &[u8] = include_bytes!("../../../../assets/fonts/IBMPlexSans-Regular.ttf");
const PLEX_SANS_SEMIBOLD: &[u8] =
    include_bytes!("../../../../assets/fonts/IBMPlexSans-SemiBold.ttf");
const SOURCE_SANS: &[u8] = include_bytes!("../../../../assets/fonts/SourceSans3-Regular.ttf");
const SOURCE_SANS_SEMIBOLD: &[u8] =
    include_bytes!("../../../../assets/fonts/SourceSans3-Semibold.ttf");
const GEIST: &[u8] = include_bytes!("../../../../assets/fonts/Geist-Regular.ttf");
const GEIST_SEMIBOLD: &[u8] = include_bytes!("../../../../assets/fonts/Geist-SemiBold.ttf");
const ANUPHAN: &[u8] = include_bytes!("../../../../assets/fonts/Anuphan-Regular.ttf");
const ANUPHAN_SEMIBOLD: &[u8] = include_bytes!("../../../../assets/fonts/Anuphan-SemiBold.ttf");
const PLEX_MONO: &[u8] = include_bytes!("../../../../assets/fonts/IBMPlexMono-Regular.ttf");
const JETBRAINS_MONO: &[u8] = include_bytes!("../../../../assets/fonts/JetBrainsMono-Regular.ttf");
const JETBRAINS_MONO_MEDIUM: &[u8] =
    include_bytes!("../../../../assets/fonts/JetBrainsMono-Medium.ttf");
const GEIST_MONO: &[u8] = include_bytes!("../../../../assets/fonts/GeistMono-Regular.ttf");
const PLEX_THAI: &[u8] =
    include_bytes!("../../../../assets/fonts/IBMPlexSansThaiLooped-Regular.ttf");

/// The bundled text fonts, for rasterising exports (ERD PNG).
pub const FONT_FILES: [&[u8]; 4] = [INTER, INTER_SEMIBOLD, PLEX_MONO, PLEX_THAI];

/// The UI face (Settings → Appearance → UI font).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum UiFace {
    Inter,
    /// Same family as the Thai fallback and the mono face (X6b default).
    #[default]
    PlexSans,
    SourceSans,
    /// X15: Geist (Vercel).
    Geist,
    /// X15: Anuphan (Cadson Demak), Thai and Latin in one face: Thai text
    /// everywhere (the mono family too) uses it instead of Plex Thai Looped.
    Anuphan,
    /// X15: the file in [`FontFiles::ui`]; IBM Plex Sans when there is none.
    Custom,
}

impl UiFace {
    /// The bundled faces ([`UiFace::Custom`] is picked with a file).
    pub const ALL: [UiFace; 5] = [
        UiFace::Inter,
        UiFace::PlexSans,
        UiFace::SourceSans,
        UiFace::Geist,
        UiFace::Anuphan,
    ];

    /// `inter` / `plex-sans` / `source-sans` / `geist` / `anuphan` /
    /// `custom` (settings.json, `DBREAK_UI_FONT`).
    pub fn parse(s: &str) -> Option<UiFace> {
        UiFace::ALL
            .into_iter()
            .chain([UiFace::Custom])
            .find(|f| f.id() == s.trim())
    }

    pub fn id(self) -> &'static str {
        match self {
            UiFace::Inter => "inter",
            UiFace::PlexSans => "plex-sans",
            UiFace::SourceSans => "source-sans",
            UiFace::Geist => "geist",
            UiFace::Anuphan => "anuphan",
            UiFace::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            UiFace::Inter => "Inter",
            UiFace::PlexSans => "IBM Plex Sans",
            UiFace::SourceSans => "Source Sans 3",
            UiFace::Geist => "Geist",
            UiFace::Anuphan => "Anuphan (Thai + Latin)",
            UiFace::Custom => "Custom file…",
        }
    }

    /// Regular and semibold files; `Custom` = the default face's (the file
    /// replaces them in [`install_with`]).
    fn files(self) -> (&'static [u8], &'static [u8]) {
        match self {
            UiFace::Inter => (INTER, INTER_SEMIBOLD),
            UiFace::PlexSans | UiFace::Custom => (PLEX_SANS, PLEX_SANS_SEMIBOLD),
            UiFace::SourceSans => (SOURCE_SANS, SOURCE_SANS_SEMIBOLD),
            UiFace::Geist => (GEIST, GEIST_SEMIBOLD),
            UiFace::Anuphan => (ANUPHAN, ANUPHAN_SEMIBOLD),
        }
    }

    /// Size adjustment so the faces read at about the same size (x-heights:
    /// Inter 0.55 em, Plex Sans 0.52, Source Sans 3 0.49, Geist 0.53,
    /// Anuphan 0.57).
    fn scale(self) -> f32 {
        match self {
            UiFace::Inter | UiFace::PlexSans | UiFace::Geist | UiFace::Custom => 1.0,
            UiFace::SourceSans => 1.06,
            UiFace::Anuphan => 0.97,
        }
    }
}

/// X15: the editor / mono face (Settings → Appearance → Editor font): the
/// SQL editor, grid values, the terminal and every monospace text.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum MonoFace {
    #[default]
    PlexMono,
    JetbrainsMono,
    /// JetBrains Mono's Medium weight (darker strokes).
    JetbrainsMonoMedium,
    GeistMono,
    /// The file in [`FontFiles::mono`]; IBM Plex Mono when there is none.
    Custom,
}

impl MonoFace {
    /// The bundled faces ([`MonoFace::Custom`] is picked with a file).
    pub const ALL: [MonoFace; 4] = [
        MonoFace::PlexMono,
        MonoFace::JetbrainsMono,
        MonoFace::JetbrainsMonoMedium,
        MonoFace::GeistMono,
    ];

    pub fn id(self) -> &'static str {
        match self {
            MonoFace::PlexMono => "plex-mono",
            MonoFace::JetbrainsMono => "jetbrains-mono",
            MonoFace::JetbrainsMonoMedium => "jetbrains-mono-medium",
            MonoFace::GeistMono => "geist-mono",
            MonoFace::Custom => "custom",
        }
    }

    /// The ids of [`MonoFace::id`] (`DBREAK_MONO_FONT`).
    pub fn parse(s: &str) -> Option<MonoFace> {
        MonoFace::ALL
            .into_iter()
            .chain([MonoFace::Custom])
            .find(|f| f.id() == s.trim())
    }

    pub fn label(self) -> &'static str {
        match self {
            MonoFace::PlexMono => "IBM Plex Mono",
            MonoFace::JetbrainsMono => "JetBrains Mono",
            MonoFace::JetbrainsMonoMedium => "JetBrains Mono Medium",
            MonoFace::GeistMono => "Geist Mono",
            MonoFace::Custom => "Custom file…",
        }
    }

    fn file(self) -> &'static [u8] {
        match self {
            MonoFace::PlexMono | MonoFace::Custom => PLEX_MONO,
            MonoFace::JetbrainsMono => JETBRAINS_MONO,
            MonoFace::JetbrainsMonoMedium => JETBRAINS_MONO_MEDIUM,
            MonoFace::GeistMono => GEIST_MONO,
        }
    }

    /// Same idea as [`UiFace::scale`] (x-heights: Plex Mono 0.52,
    /// JetBrains Mono 0.55, Geist Mono 0.53): a size in points looks alike.
    fn scale(self) -> f32 {
        match self {
            MonoFace::PlexMono | MonoFace::Custom => 1.0,
            MonoFace::JetbrainsMono | MonoFace::JetbrainsMonoMedium => 0.95,
            MonoFace::GeistMono => 0.98,
        }
    }
}

/// X15: the font files of your own (settings.json `font_files`; empty =
/// none). Used when the face is `Custom`.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FontFiles {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ui: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mono: String,
}

impl FontFiles {
    pub fn is_empty(&self) -> bool {
        self.ui.is_empty() && self.mono.is_empty()
    }
}

/// X15: a font file of your own, read and checked ([`read_font_file`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontFile {
    pub path: String,
    pub bytes: Arc<Vec<u8>>,
}

/// X15: read the .ttf / .otf at `path` and check that egui can use it as a
/// text face (egui panics on a file it cannot parse): it parses, and maps
/// the letter `a` and the digit `0`. The error is worded for the Output.
pub fn read_font_file(path: &str) -> Result<FontFile, String> {
    use skrifa::MetadataProvider as _;

    use dbreak_core::limits;

    let file = std::path::Path::new(path);
    if !file.exists() {
        return Err("file not found".into());
    }
    let bytes = limits::read_capped(file, "The font file", limits::MAX_FONT_FILE_BYTES)?;
    let font = skrifa::FontRef::from_index(&bytes, 0)
        .map_err(|e| format!("not a font file this app can read ({e})"))?;
    let cmap = font.charmap();
    if cmap.map('a').is_none() || cmap.map('0').is_none() {
        return Err("the font has no Latin letters or digits".into());
    }
    Ok(FontFile {
        path: path.to_owned(),
        bytes: Arc::new(bytes),
    })
}

/// Whether `f` draws code points of the app's icons (a Nerd Font does): as
/// the UI face it would replace them, since a UI face comes first.
pub fn replaces_icons(f: &FontFile) -> bool {
    use skrifa::MetadataProvider as _;

    let Ok(font) = skrifa::FontRef::from_index(&f.bytes, 0) else {
        return false;
    };
    let cmap = font.charmap();
    egui_phosphor::regular::ICONS
        .iter()
        .flat_map(|(_, glyph)| glyph.chars())
        .any(|c| cmap.map(c).is_some())
}

/// The custom files in effect, per egui context (set with [`set_files`]).
#[derive(Clone, Default)]
struct Files {
    ui: Option<FontFile>,
    mono: Option<FontFile>,
}

fn files_id() -> egui::Id {
    egui::Id::unique("dbreak.fonts.files")
}

fn installed_id() -> egui::Id {
    egui::Id::unique("dbreak.fonts.installed")
}

/// X15: the custom files the next [`ensure`] uses (`None` = that slot's
/// face falls back to the default face).
pub fn set_files(ctx: &egui::Context, ui: Option<FontFile>, mono: Option<FontFile>) {
    ctx.data_mut(|d| d.insert_temp(files_id(), Files { ui, mono }));
}

/// What is installed in a context (so a theme change does not rebuild the
/// atlas): faces plus the custom files in use.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Installed {
    ui: UiFace,
    mono: MonoFace,
    ui_file: Option<FontFile>,
    mono_file: Option<FontFile>,
}

/// Install the fonts with `ui` / `mono` when they are not the ones in
/// place (a `Custom` face uses the file of [`set_files`]).
pub fn ensure(ctx: &egui::Context, ui: UiFace, mono: MonoFace) {
    let files: Files = ctx.data(|d| d.get_temp(files_id())).unwrap_or_default();
    let want = Installed {
        ui,
        mono,
        ui_file: files.ui.as_ref().filter(|_| ui == UiFace::Custom).cloned(),
        mono_file: files
            .mono
            .as_ref()
            .filter(|_| mono == MonoFace::Custom)
            .cloned(),
    };
    let have: Option<Installed> = ctx.data(|d| d.get_temp(installed_id()));
    if have.as_ref() != Some(&want) {
        install_with(ctx, ui, mono, files.ui.as_ref(), files.mono.as_ref());
    }
}

/// The paths of the custom UI / mono files installed in `ctx` (`None`
/// for a slot on a bundled face).
pub fn installed_files(ctx: &egui::Context) -> (Option<String>, Option<String>) {
    ctx.data(|d| d.get_temp::<Installed>(installed_id()))
        .map(|i| (i.ui_file.map(|f| f.path), i.mono_file.map(|f| f.path)))
        .unwrap_or_default()
}

/// Install the fonts with UI face `face` and the default mono face.
pub fn install(ctx: &egui::Context, face: UiFace) {
    install_with(ctx, face, MonoFace::default(), None, None);
}

/// Install the fonts: `ui` / `mono` faces; a `Custom` face takes its file
/// (`ui_file` / `mono_file`), or the default face without one.
pub fn install_with(
    ctx: &egui::Context,
    ui: UiFace,
    mono: MonoFace,
    ui_file: Option<&FontFile>,
    mono_file: Option<&FontFile>,
) {
    let ui_file = ui_file.filter(|_| ui == UiFace::Custom);
    let mono_file = mono_file.filter(|_| mono == MonoFace::Custom);
    ctx.data_mut(|d| {
        d.insert_temp(
            installed_id(),
            Installed {
                ui,
                mono,
                ui_file: ui_file.cloned(),
                mono_file: mono_file.cloned(),
            },
        );
    });
    let mut fonts = FontDefinitions::default();
    let mut add = |name: &str, data: FontData, scale: f32| {
        let data = if scale == 1.0 {
            data
        } else {
            data.tweak(FontTweak {
                scale,
                ..Default::default()
            })
        };
        fonts.font_data.insert(name.to_owned(), Arc::new(data));
    };
    let (regular, semibold) = ui.files();
    match ui_file {
        // One file of your own: regular and semibold alike.
        Some(f) => {
            add("ui", FontData::from_owned(f.bytes.to_vec()), 1.0);
            add("ui-semibold", FontData::from_owned(f.bytes.to_vec()), 1.0);
        }
        None => {
            add("ui", FontData::from_static(regular), ui.scale());
            add("ui-semibold", FontData::from_static(semibold), ui.scale());
        }
    }
    match mono_file {
        Some(f) => add("mono", FontData::from_owned(f.bytes.to_vec()), 1.0),
        None => add("mono", FontData::from_static(mono.file()), mono.scale()),
    }
    add("inter", FontData::from_static(INTER), 1.0);
    add("inter-semibold", FontData::from_static(INTER_SEMIBOLD), 1.0);
    // Thai: Plex Thai Looped, or Anuphan when it is the UI face.
    let anuphan = ui == UiFace::Anuphan && ui_file.is_none();
    if !anuphan {
        add("plex-thai", FontData::from_static(PLEX_THAI), 1.0);
    }
    let thai = if anuphan { "ui" } else { "plex-thai" };

    // egui's own fonts stay at the end as a last resort (emoji, symbols).
    let builtin_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let builtin_mono = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    let family = |first: &str, also: Option<&str>, rest: &[String]| -> Vec<String> {
        let mut v = vec![first.to_owned()];
        if thai != first {
            v.push(thai.to_owned());
        }
        if let Some(a) = also.filter(|a| *a != first) {
            v.push(a.to_owned());
        }
        v.extend(rest.iter().cloned());
        v
    };
    let bundled_inter = ui == UiFace::Inter && ui_file.is_none();
    let inter = (!bundled_inter).then_some("inter");
    let inter_sb = (!bundled_inter).then_some("inter-semibold");
    fonts
        .families
        .insert(FontFamily::Proportional, family("ui", inter, &builtin_prop));
    fonts.families.insert(
        FontFamily::Monospace,
        family("mono", Some("inter"), &builtin_mono),
    );
    fonts.families.insert(
        super::tokens::semibold(),
        family("ui-semibold", inter_sb, &builtin_prop),
    );

    // Phosphor goes second in Proportional (after the UI face); add it to
    // the other families too so icons render inside monospace and semibold.
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    for fam in [FontFamily::Monospace, super::tokens::semibold()] {
        if let Some(keys) = fonts.families.get_mut(&fam) {
            keys.insert(1, "phosphor".to_owned());
        }
    }
    // X6b: Phosphor alone, for icons drawn on their own (the activity bar):
    // its own line box, so every glyph centres the same way.
    fonts.families.insert(icons(), vec!["phosphor".to_owned()]);
    ctx.set_fonts(fonts);
}

/// The Phosphor-only family (icons painted on their own).
pub fn icons() -> FontFamily {
    FontFamily::Name("icons".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> String {
        format!("{}/../../assets/fonts/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    /// Width of `text` laid out in `family` after one frame.
    fn width(ctx: &egui::Context, text: &str, family: FontFamily) -> f32 {
        let mut w = 0.0;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            let g = ui.painter().layout_no_wrap(
                text.to_owned(),
                egui::FontId::new(14.0, family.clone()),
                egui::Color32::WHITE,
            );
            w = g.size().x;
        });
        full.textures_delta.clear();
        w
    }

    /// X15: a font file loads from a path; a missing file, a text file and
    /// a font without Latin letters are refused with a reason.
    #[test]
    fn font_files_load_from_a_path_and_bad_ones_are_refused() {
        let ok = read_font_file(&asset("JetBrainsMono-Regular.ttf")).unwrap();
        assert!(ok.bytes.len() > 100_000);
        let e = read_font_file(&asset("NoSuchFont.ttf")).unwrap_err();
        assert_eq!(e, "file not found");
        let e = read_font_file(&asset("OFL-Geist.txt")).unwrap_err();
        assert!(e.starts_with("not a font file"), "{e}");
        // Phosphor maps only icons: no `a`, no `0`.
        let dir = std::env::temp_dir().join(format!("dbreak-font-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let icons_only = dir.join("icons.ttf");
        let mut defs = FontDefinitions::default();
        egui_phosphor::add_to_fonts(&mut defs, egui_phosphor::Variant::Regular);
        let bytes = defs.font_data["phosphor"].bytes().to_vec();
        std::fs::write(&icons_only, bytes).unwrap();
        let e = read_font_file(&icons_only.to_string_lossy()).unwrap_err();
        assert!(e.contains("no Latin"), "{e}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// X15: a custom mono file replaces the mono face; without a file the
    /// Custom face falls back to IBM Plex Mono; `ensure` rebuilds only when
    /// something changed.
    #[test]
    fn a_custom_file_is_used_and_missing_ones_fall_back() {
        let ctx = egui::Context::default();
        install(&ctx, UiFace::default());
        let plex = width(&ctx, "select 1", FontFamily::Monospace);
        // Geist Sans as a "mono" file: proportional, so the width differs.
        let geist = read_font_file(&asset("Geist-Regular.ttf")).unwrap();
        set_files(&ctx, None, Some(geist.clone()));
        ensure(&ctx, UiFace::default(), MonoFace::Custom);
        let custom = width(&ctx, "select 1", FontFamily::Monospace);
        assert!((custom - plex).abs() > 1.0, "{custom} vs {plex}");
        let have: Option<Installed> = ctx.data(|d| d.get_temp(installed_id()));
        assert_eq!(have.and_then(|i| i.mono_file), Some(geist.clone()));
        // No file any more: Custom draws IBM Plex Mono again.
        set_files(&ctx, None, None);
        ensure(&ctx, UiFace::default(), MonoFace::Custom);
        let back = width(&ctx, "select 1", FontFamily::Monospace);
        assert!((back - plex).abs() < 0.01, "{back} vs {plex}");
        // A bundled mono face: JetBrains Mono at 0.95 is narrower.
        ensure(&ctx, UiFace::default(), MonoFace::JetbrainsMono);
        let jb = width(&ctx, "select 1", FontFamily::Monospace);
        assert!(jb < plex - 1.0, "{jb} vs {plex}");
    }

    /// X15: Thai falls back to Plex Thai Looped, except under Anuphan, which
    /// draws Thai itself (in the mono family too).
    #[test]
    fn thai_comes_from_anuphan_only_when_it_is_the_ui_face() {
        let thai_width = |face: UiFace, family: FontFamily| {
            let ctx = egui::Context::default();
            install(&ctx, face);
            width(&ctx, "ภาษาไทย", family)
        };
        let plex = thai_width(UiFace::PlexSans, FontFamily::Proportional);
        assert!(plex > 0.0);
        assert_eq!(plex, thai_width(UiFace::Geist, FontFamily::Proportional));
        let anuphan = thai_width(UiFace::Anuphan, FontFamily::Proportional);
        assert!((anuphan - plex).abs() > 0.5, "{anuphan} vs {plex}");
        assert_eq!(thai_width(UiFace::Anuphan, FontFamily::Monospace), anuphan);
        assert!(UiFace::parse("anuphan") == Some(UiFace::Anuphan));
        assert!(UiFace::parse("custom") == Some(UiFace::Custom));
        assert!(MonoFace::parse("jetbrains-mono-medium") == Some(MonoFace::JetbrainsMonoMedium));
    }
    /// Private-use codepoints the bundled faces map themselves, read from
    /// the files: the face comes first in its family, so a Phosphor icon on
    /// one of these would render as the face's glyph (the Thai fallback
    /// comes second). IBM Plex Sans and Anuphan map U+ECE0 (Phosphor
    /// `DOT_OUTLINE`), Geist U+F8FF.
    /// JetBrains Mono is subset to drop its Powerline glyphs (U+E0A0–E0B3).
    fn face_pua() -> Vec<char> {
        use skrifa::MetadataProvider as _;
        let mut out = Vec::new();
        for bytes in [
            INTER,
            INTER_SEMIBOLD,
            PLEX_SANS,
            PLEX_SANS_SEMIBOLD,
            SOURCE_SANS,
            SOURCE_SANS_SEMIBOLD,
            GEIST,
            GEIST_SEMIBOLD,
            ANUPHAN,
            ANUPHAN_SEMIBOLD,
            PLEX_MONO,
            JETBRAINS_MONO,
            JETBRAINS_MONO_MEDIUM,
            GEIST_MONO,
            PLEX_THAI,
        ] {
            let font = skrifa::FontRef::from_index(bytes, 0).expect("bundled font parses");
            for (cp, _) in font.charmap().mappings() {
                if (0xE000..=0xF8FF).contains(&cp) {
                    out.extend(char::from_u32(cp));
                }
            }
        }
        out
    }

    #[test]
    fn the_bundled_faces_map_only_the_known_private_use_codepoints() {
        let mut pua = face_pua();
        pua.sort_unstable();
        pua.dedup();
        // IBM Plex Sans Thai Looped (the Thai fallback) maps U+EC00–EC12.
        let mut want: Vec<char> = (0xEC00..=0xEC12)
            .filter(|c| !(0xEC0C..=0xEC0F).contains(c))
            .filter_map(char::from_u32)
            .collect();
        want.extend(['\u{ECE0}', '\u{EFCC}', '\u{F6D7}', '\u{F6D8}', '\u{F8FF}']);
        assert_eq!(pua, want);
    }

    /// Every `icon::NAME` used in the sources renders from Phosphor: none
    /// sits on a private-use codepoint a UI face maps itself.
    #[test]
    fn no_icon_in_use_collides_with_a_ui_face() {
        let face_pua = face_pua();
        // Every crate of the workspace: the app and the UI crate both use icons.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut stack = vec![root];
        let mut bad = Vec::new();
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                if p.extension().is_none_or(|x| x != "rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                for (name, glyph) in egui_phosphor::regular::ICONS {
                    let hit = text.match_indices(&format!("icon::{name}")).any(|(i, m)| {
                        !text[i + m.len()..]
                            .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                    });
                    if hit && glyph.chars().any(|c| face_pua.contains(&c)) {
                        bad.push(format!("{} uses icon::{name}", p.display()));
                    }
                }
            }
        }
        assert!(bad.is_empty(), "{bad:?}");
    }
}
