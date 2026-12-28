//! PNG export: rasterise our own SVG with resvg (tiny-skia underneath), at
//! 2× by default. Same geometry and colours as the SVG, the app's bundled
//! fonts (passed in: `dbreak_ui::fonts::FONT_FILES`), no GPU and no
//! offscreen egui pass.

use std::sync::{Arc, Mutex, PoisonError};

use resvg::usvg::{FontdbResolver, Options, Resolvers, Tree, fontdb::Database};

use crate::erd::ErdResult;

/// Longest side: image viewers give up long before tiny-skia does.
const MAX_SIDE: f32 = 16_000.0;
/// Most pixels (4 bytes each while drawing: 256 MB).
const MAX_PIXELS: f32 = 64_000_000.0;

/// The parsed fonts of the last call (the app always passes the same ones),
/// with where each file starts and how long it is.
type Parsed = (Vec<(usize, usize)>, Arc<FontdbResolver>);
static FONTS: Mutex<Option<Parsed>> = Mutex::new(None);

fn font_db(fonts: &[&'static [u8]]) -> Arc<FontdbResolver> {
    let key: Vec<(usize, usize)> = fonts
        .iter()
        .map(|f| (f.as_ptr() as usize, f.len()))
        .collect();
    let mut slot = FONTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((k, db)) = slot.as_ref()
        && *k == key
    {
        return db.clone();
    }
    let mut db = Database::new();
    for data in fonts {
        db.load_font_data(data.to_vec());
    }
    db.set_sans_serif_family("Inter");
    db.set_monospace_family("IBM Plex Mono");
    let db = Arc::new(FontdbResolver::new(|| db));
    *slot = Some((key, db.clone()));
    db
}

/// How much smaller a `w` × `h` image must be to stay within the limits.
fn fit(w: f32, h: f32) -> f32 {
    (MAX_SIDE / w.max(h))
        .min((MAX_PIXELS / (w * h)).sqrt())
        .min(1.0)
}

pub fn from_svg(svg: &str, scale: f32, fonts: &[&'static [u8]]) -> ErdResult<Vec<u8>> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err("the image scale is not a positive number".into());
    }
    let font = font_db(fonts);
    let resolvers = Resolvers {
        font: &*font,
        ..Default::default()
    };
    let tree = Tree::from_str(svg, &Options::default(), &resolvers)?;
    let size = tree.size();
    let scale = scale * fit(size.width() * scale, size.height() * scale);
    let (w, h) = (
        (size.width() * scale).ceil() as u32,
        (size.height() * scale).ceil() as u32,
    );
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w.max(1), h.max(1)).ok_or("image too big")?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().map_err(|e| e.to_string().into())
}

#[cfg(test)]
mod tests {
    use super::super::geom::Shown;
    use super::super::layout::{LayoutOpts, layout};
    use super::super::model::{Model, fixture::breakfast};
    use super::*;

    #[test]
    fn huge_images_are_scaled_to_the_limits() {
        assert_eq!(fit(800.0, 600.0), 1.0);
        let f = fit(32_000.0, 100.0);
        assert!((32_000.0 * f - MAX_SIDE).abs() < 1.0);
        let f = fit(16_000.0, 16_000.0);
        assert!((16_000.0 * f).powi(2) <= MAX_PIXELS * 1.001);
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(from_svg("<svg/>", bad, &[]).is_err());
        }
    }

    #[test]
    fn png_is_rendered_at_twice_the_svg_size() {
        let m = Model::build(&breakfast(), Some("public"));
        let r = layout(&m, &LayoutOpts::default());
        let rects: Vec<emath::Rect> = m.tables.iter().map(|t| r[&t.qualified()]).collect();
        let svg = super::super::svg::diagram(
            &m,
            &rects,
            Shown::All,
            &super::super::svg::Colors::test_dark(),
        );
        let inter: &'static [u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/Inter-Regular.ttf"
        ));
        let png = from_svg(&svg, 2.0, &[inter]).expect("png");
        let img = image::load_from_memory(&png).expect("decodes");
        let view = super::super::geom::bounds(rects.iter().copied(), 48.0);
        assert_eq!(img.width(), (view.width() * 2.0).ceil() as u32);
        // Text was drawn: some pixels are close to the text colour.
        let rgba = img.to_rgba8();
        assert!(
            rgba.pixels()
                .any(|p| p.0[0] > 200 && p.0[1] > 200 && p.0[2] > 200)
        );
    }
}
