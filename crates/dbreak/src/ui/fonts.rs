//! Bundled fonts (all SIL OFL 1.1, licences next to them in `assets/fonts/`):
//! Inter for the UI, IBM Plex Mono for code and values, IBM Plex Sans Thai
//! Looped as the Thai fallback of every family, Phosphor for icons.

use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily};

const INTER: &[u8] = include_bytes!("../../../../assets/fonts/Inter-Regular.ttf");
const INTER_SEMIBOLD: &[u8] = include_bytes!("../../../../assets/fonts/Inter-SemiBold.ttf");
const PLEX_MONO: &[u8] = include_bytes!("../../../../assets/fonts/IBMPlexMono-Regular.ttf");
const PLEX_THAI: &[u8] =
    include_bytes!("../../../../assets/fonts/IBMPlexSansThaiLooped-Regular.ttf");

/// The bundled text fonts, for rasterising exports (ERD PNG).
pub const FONT_FILES: [&[u8]; 4] = [INTER, INTER_SEMIBOLD, PLEX_MONO, PLEX_THAI];

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut add = |name: &str, bytes: &'static [u8]| {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    };
    add("inter", INTER);
    add("inter-semibold", INTER_SEMIBOLD);
    add("plex-mono", PLEX_MONO);
    add("plex-thai", PLEX_THAI);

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
    let family = |first: &str, rest: &[String]| -> Vec<String> {
        let mut v = vec![first.to_owned(), "plex-thai".to_owned()];
        v.extend(rest.iter().cloned());
        v
    };
    fonts
        .families
        .insert(FontFamily::Proportional, family("inter", &builtin_prop));
    fonts
        .families
        .insert(FontFamily::Monospace, family("plex-mono", &builtin_mono));
    fonts.families.insert(
        super::tokens::semibold(),
        family("inter-semibold", &builtin_prop),
    );

    // Phosphor goes second in Proportional (after Inter); add it to the other
    // families too so icons render inside monospace and semibold text.
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    for fam in [FontFamily::Monospace, super::tokens::semibold()] {
        if let Some(keys) = fonts.families.get_mut(&fam) {
            keys.insert(1, "phosphor".to_owned());
        }
    }
    ctx.set_fonts(fonts);
}
