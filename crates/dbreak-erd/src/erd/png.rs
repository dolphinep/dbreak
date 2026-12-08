//! PNG export: rasterise our own SVG with resvg (tiny-skia underneath), at
//! 2× by default. Same geometry and colours as the SVG, the app's bundled
//! fonts (passed in: `dbreak_ui::fonts::FONT_FILES`), no GPU and no
//! offscreen egui pass.

use crate::erd::ErdResult;
pub fn from_svg(svg: &str, scale: f32, fonts: &[&[u8]]) -> ErdResult<Vec<u8>> {
    let mut opt = resvg::usvg::Options::default();
    {
        let db = opt.fontdb_mut();
        for data in fonts {
            db.load_font_data(data.to_vec());
        }
        db.set_sans_serif_family("Inter");
        db.set_monospace_family("IBM Plex Mono");
    }
    let tree = resvg::usvg::Tree::from_str(svg, &opt)?;
    let size = tree.size();
    let (w, h) = (
        (size.width() * scale).ceil() as u32,
        (size.height() * scale).ceil() as u32,
    );
    // Keep huge schemas under ~16k px a side (tiny-skia's limit is far higher,
    // image viewers' is not).
    let fit = (16_000.0f32 / w.max(h) as f32).min(1.0);
    let (w, h, scale) = if fit < 1.0 {
        (
            (w as f32 * fit) as u32,
            (h as f32 * fit) as u32,
            scale * fit,
        )
    } else {
        (w, h, scale)
    };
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
        let inter: &[u8] = include_bytes!(concat!(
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
