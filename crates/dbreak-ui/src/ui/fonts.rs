//! Bundled fonts (all SIL OFL 1.1, licences next to them in `assets/fonts/`,
//! sources in `assets/fonts/README.md`): a UI face picked in Settings →
//! Appearance (X6b: Inter, IBM Plex Sans or Source Sans 3), IBM Plex Mono for
//! code and values, IBM Plex Sans Thai Looped as the Thai fallback of every
//! family, Phosphor for icons. Inter stays in every proportional family as
//! the fallback for key symbols (⌘ ⌥ ⇧ ↵) the other faces lack.

use std::sync::{Arc, Mutex};

use egui::{FontData, FontDefinitions, FontFamily, FontTweak};

const INTER: &[u8] = include_bytes!("../../../../assets/fonts/Inter-Regular.ttf");
const INTER_SEMIBOLD: &[u8] = include_bytes!("../../../../assets/fonts/Inter-SemiBold.ttf");
const PLEX_SANS: &[u8] = include_bytes!("../../../../assets/fonts/IBMPlexSans-Regular.ttf");
const PLEX_SANS_SEMIBOLD: &[u8] =
    include_bytes!("../../../../assets/fonts/IBMPlexSans-SemiBold.ttf");
const SOURCE_SANS: &[u8] = include_bytes!("../../../../assets/fonts/SourceSans3-Regular.ttf");
const SOURCE_SANS_SEMIBOLD: &[u8] =
    include_bytes!("../../../../assets/fonts/SourceSans3-Semibold.ttf");
const PLEX_MONO: &[u8] = include_bytes!("../../../../assets/fonts/IBMPlexMono-Regular.ttf");
const PLEX_THAI: &[u8] =
    include_bytes!("../../../../assets/fonts/IBMPlexSansThaiLooped-Regular.ttf");

/// The bundled text fonts, for rasterising exports (ERD PNG).
pub const FONT_FILES: [&[u8]; 4] = [INTER, INTER_SEMIBOLD, PLEX_MONO, PLEX_THAI];

/// The UI face (Settings → Appearance → UI font). Editor, grid values and
/// the terminal stay IBM Plex Mono.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UiFace {
    Inter,
    /// Same family as the Thai fallback and the mono face (X6b default).
    #[default]
    PlexSans,
    SourceSans,
}

impl UiFace {
    pub const ALL: [UiFace; 3] = [UiFace::Inter, UiFace::PlexSans, UiFace::SourceSans];

    /// `inter` / `plex-sans` / `source-sans` (settings.json, `DBREAK_UI_FONT`).
    pub fn parse(s: &str) -> Option<UiFace> {
        UiFace::ALL.into_iter().find(|f| f.id() == s.trim())
    }

    pub fn id(self) -> &'static str {
        match self {
            UiFace::Inter => "inter",
            UiFace::PlexSans => "plex-sans",
            UiFace::SourceSans => "source-sans",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            UiFace::Inter => "Inter",
            UiFace::PlexSans => "IBM Plex Sans",
            UiFace::SourceSans => "Source Sans 3",
        }
    }

    fn files(self) -> (&'static [u8], &'static [u8]) {
        match self {
            UiFace::Inter => (INTER, INTER_SEMIBOLD),
            UiFace::PlexSans => (PLEX_SANS, PLEX_SANS_SEMIBOLD),
            UiFace::SourceSans => (SOURCE_SANS, SOURCE_SANS_SEMIBOLD),
        }
    }

    /// Size adjustment so the faces read at about the same size (x-heights:
    /// Inter 0.55 em, Plex Sans 0.52, Source Sans 3 0.49).
    fn scale(self) -> f32 {
        match self {
            UiFace::Inter => 1.0,
            UiFace::PlexSans => 1.0,
            UiFace::SourceSans => 1.06,
        }
    }
}

/// The face installed last (so a theme change does not rebuild the atlas).
static INSTALLED: Mutex<Option<UiFace>> = Mutex::new(None);

/// Install the fonts with `face` for the UI when it is not the one in place.
pub fn ensure(ctx: &egui::Context, face: UiFace) {
    let same = *INSTALLED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        == Some(face);
    if !same {
        install(ctx, face);
    }
}

pub fn install(ctx: &egui::Context, face: UiFace) {
    *INSTALLED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(face);
    let mut fonts = FontDefinitions::default();
    let mut add = |name: &str, bytes: &'static [u8], scale: f32| {
        let mut data = FontData::from_static(bytes);
        if scale != 1.0 {
            data = data.tweak(FontTweak {
                scale,
                ..Default::default()
            });
        }
        fonts.font_data.insert(name.to_owned(), Arc::new(data));
    };
    let (regular, semibold) = face.files();
    add("ui", regular, face.scale());
    add("ui-semibold", semibold, face.scale());
    add("inter", INTER, 1.0);
    add("inter-semibold", INTER_SEMIBOLD, 1.0);
    add("plex-mono", PLEX_MONO, 1.0);
    add("plex-thai", PLEX_THAI, 1.0);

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
        let mut v = vec![first.to_owned(), "plex-thai".to_owned()];
        if let Some(a) = also.filter(|a| *a != first) {
            v.push(a.to_owned());
        }
        v.extend(rest.iter().cloned());
        v
    };
    let inter = (face != UiFace::Inter).then_some("inter");
    let inter_sb = (face != UiFace::Inter).then_some("inter-semibold");
    fonts
        .families
        .insert(FontFamily::Proportional, family("ui", inter, &builtin_prop));
    fonts.families.insert(
        FontFamily::Monospace,
        family("plex-mono", Some("inter"), &builtin_mono),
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
    /// Private-use codepoints the UI faces map that Phosphor uses too: the
    /// face comes first in its family, so these icons must not be used. IBM
    /// Plex Sans maps U+ECE0 (Phosphor `DOT_OUTLINE`).
    const FACE_PUA: [char; 4] = ['\u{ECE0}', '\u{EFCC}', '\u{F6D7}', '\u{F6D8}'];

    /// Every `icon::NAME` used in the sources renders from Phosphor: none
    /// sits on a private-use codepoint a UI face maps itself.
    #[test]
    fn no_icon_in_use_collides_with_a_ui_face() {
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
                    if hit && glyph.chars().any(|c| FACE_PUA.contains(&c)) {
                        bad.push(format!("{} uses icon::{name}", p.display()));
                    }
                }
            }
        }
        assert!(bad.is_empty(), "{bad:?}");
    }
}
