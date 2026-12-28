//! SVG export: the same geometry as the canvas ([`super::geom`]), written as
//! plain shapes and text. One `<path class="rel">` per relation, one
//! `<g class="table">` per card.

use std::fmt::Write;

use ecolor::Color32;
use emath::{Pos2, Rect};

use super::extras::{self, Extras, NodeKind};
use super::geom::{self, Shown};
use super::graph;
use super::model::Model;

const FONT: &str = "Inter, 'IBM Plex Sans Thai Looped', sans-serif";
const MONO: &str = "'IBM Plex Mono', monospace";

/// The colours an ERD export uses (X7: a plain struct, so the ERD crate does
/// not depend on the UI's theme; the app fills it from its palette).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colors {
    pub bg: Color32,
    pub surface: Color32,
    pub surface2: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    pub accent_text: Color32,
    pub yolk: Color32,
    pub yolk_text: Color32,
}

#[cfg(test)]
impl Colors {
    /// A fixed dark set for tests.
    pub fn test_dark() -> Self {
        let c = Color32::from_rgb;
        Self {
            bg: c(0x1b, 0x1d, 0x22),
            surface: c(0x24, 0x27, 0x2e),
            surface2: c(0x2e, 0x32, 0x3a),
            border: c(0x3a, 0x3f, 0x4a),
            text: c(0xe6, 0xe8, 0xec),
            text_dim: c(0xa8, 0xae, 0xb8),
            text_faint: c(0x7a, 0x80, 0x8c),
            accent: c(0x5b, 0x9b, 0xf5),
            accent_text: c(0x8a, 0xb8, 0xff),
            yolk: c(0xf5, 0xc2, 0x42),
            yolk_text: c(0xf7, 0xcf, 0x63),
        }
    }

    /// A fixed light set for tests.
    pub fn test_light() -> Self {
        let c = Color32::from_rgb;
        Self {
            bg: c(0xfa, 0xfa, 0xf7),
            surface: c(0xff, 0xff, 0xff),
            surface2: c(0xf0, 0xf0, 0xec),
            border: c(0xd8, 0xd8, 0xd2),
            text: c(0x1f, 0x22, 0x28),
            text_dim: c(0x55, 0x5b, 0x66),
            text_faint: c(0x80, 0x86, 0x90),
            accent: c(0x2f, 0x6f, 0xd6),
            accent_text: c(0x1f, 0x5a, 0xb8),
            yolk: c(0xd9, 0xa4, 0x1c),
            yolk_text: c(0x8a, 0x64, 0x00),
        }
    }
}

fn hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

/// `fill="#rrggbb" fill-opacity=".."` for colours with alpha.
fn paint(attr: &str, c: Color32) -> String {
    if c.a() == 255 {
        format!("{attr}=\"{}\"", hex(c))
    } else {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        format!(
            "{attr}=\"#{r:02x}{g:02x}{b:02x}\" {attr}-opacity=\"{:.3}\"",
            a as f32 / 255.0
        )
    }
}

pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            // Not allowed in XML 1.0, not even escaped.
            '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}' => {
                o.push('\u{fffd}')
            }
            c => o.push(c),
        }
    }
    o
}

fn open(out: &mut String, view: Rect, bg: Color32) {
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.0}\" height=\"{h:.0}\" \
         viewBox=\"{x:.1} {y:.1} {w:.1} {h:.1}\" font-family=\"{FONT}\">",
        x = view.left(),
        y = view.top(),
        w = view.width(),
        h = view.height()
    );
    let _ = writeln!(
        out,
        "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" {}/>",
        view.left(),
        view.top(),
        view.width(),
        view.height(),
        paint("fill", bg)
    );
}

/// The ER diagram: `rects[i]` is the card of `m.tables[i]`.
pub fn diagram(m: &Model, rects: &[Rect], shown: Shown, p: &Colors) -> String {
    diagram_with(m, rects, shown, p, &Extras::default())
}

/// X4: the diagram with a design's groups, notes and enum nodes.
pub fn diagram_with(m: &Model, rects: &[Rect], shown: Shown, p: &Colors, x: &Extras) -> String {
    let view = geom::bounds(
        rects
            .iter()
            .zip(&m.tables)
            .filter(|(_, t)| !t.hidden)
            .map(|(r, _)| *r)
            .chain(x.bounds()),
        48.0,
    );
    let mut s = String::new();
    open(&mut s, view, p.bg);
    let _ = writeln!(s, "<title>{}</title>", escape(&title(m)));
    for g in &x.groups {
        let c = g.color.unwrap_or(p.accent);
        let r = g.rect;
        let _ = writeln!(
            s,
            "<g class=\"group\"><rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"10\" {} {} stroke-width=\"1\"/>\
             <text x=\"{:.1}\" y=\"{:.1}\" font-size=\"13\" font-weight=\"600\" {}>{}</text></g>",
            r.left(),
            r.top(),
            r.width(),
            r.height(),
            paint("fill", c.gamma_multiply(0.07)),
            paint("stroke", c.gamma_multiply(0.45)),
            r.left() + 10.0,
            r.top() + extras::GROUP_LABEL_H / 2.0 + 4.5,
            paint("fill", extras::mix(c, p.text, 0.35)),
            escape(&g.label)
        );
    }

    // Edges under the cards.
    let line = p.text_faint;
    let _ = writeln!(
        s,
        "<g fill=\"none\" stroke-width=\"1.4\" {}>",
        paint("stroke", line)
    );
    for r in m.relations.iter().filter(|r| !r.hidden) {
        let e = geom::edge(m, r, rects, shown);
        let _ = writeln!(
            s,
            "<g class=\"relation\"><title>{}</title>\
             <path class=\"rel\" d=\"M{:.1} {:.1} C{:.1} {:.1} {:.1} {:.1} {:.1} {:.1}\"/>",
            escape(&r.label(m)),
            e.from.x,
            e.from.y,
            e.c1.x,
            e.c1.y,
            e.c2.x,
            e.c2.y,
            e.to.x,
            e.to.y
        );
        let mk = geom::marks(r, &e);
        let mut d = String::new();
        for [a, b] in &mk.lines {
            let _ = write!(d, "M{:.1} {:.1} L{:.1} {:.1} ", a.x, a.y, b.x, b.y);
        }
        let _ = write!(s, "<path class=\"mark\" d=\"{}\"/>", d.trim_end());
        for (c, rad) in &mk.circles {
            let _ = write!(
                s,
                "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"{rad:.1}\" {}/>",
                c.x,
                c.y,
                paint("fill", p.bg)
            );
        }
        let _ = writeln!(s, "</g>");
    }
    let _ = writeln!(s, "</g>");

    for (i, t) in m.tables.iter().enumerate().filter(|(_, t)| !t.hidden) {
        let r = rects[i];
        let _ = writeln!(
            s,
            "<g class=\"table\" data-name=\"{}\">",
            escape(&t.qualified())
        );
        let _ = writeln!(
            s,
            "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"6\" {} {} stroke-width=\"1\"/>",
            r.left(),
            r.top(),
            r.width(),
            r.height(),
            paint("fill", p.surface),
            paint("stroke", p.border)
        );
        // Header band with rounded top corners (X4: `headercolor` tint).
        let tc = t.color.as_deref().and_then(extras::hex);
        let (x0, y0, x1, yh) = (r.left(), r.top(), r.right(), r.top() + geom::HEADER_H);
        let _ = writeln!(
            s,
            "<path d=\"M{x0:.1} {yh:.1} V{:.1} Q{x0:.1} {y0:.1} {:.1} {y0:.1} H{:.1} Q{x1:.1} {y0:.1} {x1:.1} {:.1} V{yh:.1} Z\" {}/>",
            y0 + 6.0,
            x0 + 6.0,
            x1 - 6.0,
            y0 + 6.0,
            paint(
                "fill",
                tc.map_or(p.surface2, |c| extras::mix(p.surface2, c, 0.35))
            )
        );
        let _ = writeln!(
            s,
            "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"3\" height=\"{:.1}\" rx=\"1.5\" {}/>",
            x0,
            y0 + 8.0,
            geom::HEADER_H - 16.0,
            paint("fill", tc.unwrap_or(p.accent))
        );
        let _ = writeln!(
            s,
            "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"13\" font-weight=\"600\" {}>{}</text>",
            x0 + geom::PAD_X,
            y0 + geom::HEADER_H / 2.0 + 4.5,
            paint("fill", p.text),
            escape(&t.name)
        );
        if let Some(n) = t.rows {
            let label = geom::rows_label(n);
            let w = label.len() as f32 * 6.5 + 10.0;
            let bx = x1 - geom::PAD_X - w;
            let _ = writeln!(
                s,
                "<rect x=\"{bx:.1}\" y=\"{:.1}\" width=\"{w:.1}\" height=\"16\" rx=\"8\" {}/>\
                 <text x=\"{:.1}\" y=\"{:.1}\" font-size=\"10.5\" text-anchor=\"middle\" {}>{label}</text>",
                y0 + geom::HEADER_H / 2.0 - 8.0,
                paint("fill", p.bg),
                bx + w / 2.0,
                y0 + geom::HEADER_H / 2.0 + 3.8,
                paint("fill", p.text_dim)
            );
        }
        for (k, &ci) in geom::visible(t, shown).iter().enumerate() {
            let c = &t.columns[ci];
            let row = geom::row_rect(r, k);
            let base = row.center().y + 4.0;
            let (tag, col) = if c.pk {
                ("PK", p.yolk_text)
            } else if c.fk.is_some() {
                ("FK", p.accent_text)
            } else {
                ("", p.text_faint)
            };
            if !tag.is_empty() {
                let _ = write!(
                    s,
                    "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"8.5\" font-weight=\"600\" {}>{tag}</text>",
                    x0 + geom::PAD_X,
                    base - 0.5,
                    paint("fill", col)
                );
            }
            let _ = write!(
                s,
                "<text x=\"{:.1}\" y=\"{base:.1}\" font-size=\"12.5\" {}>{}</text>",
                x0 + geom::PAD_X + 20.0,
                paint(
                    "fill",
                    if c.pk || c.fk.is_some() {
                        p.text
                    } else {
                        p.text_dim
                    }
                ),
                escape(&c.name)
            );
            let _ = writeln!(
                s,
                "<text x=\"{:.1}\" y=\"{base:.1}\" font-size=\"11\" font-family=\"{MONO}\" text-anchor=\"end\" {}>{}</text>",
                x1 - geom::PAD_X,
                paint("fill", p.text_faint),
                escape(&geom::short_type(&c.data_type))
            );
        }
        let _ = writeln!(s, "</g>");
    }
    nodes(&mut s, x, rects, p);
    s.push_str("</svg>\n");
    s
}

/// X4: enum links, sticky notes and enum nodes.
fn nodes(s: &mut String, x: &Extras, rects: &[Rect], p: &Colors) {
    for l in &x.links {
        if let Some((a, b)) = extras::link_ends(x, l, rects) {
            let _ = writeln!(
                s,
                "<path class=\"enum-link\" d=\"M{:.1} {:.1} L{:.1} {:.1}\" fill=\"none\" stroke-dasharray=\"4 3\" stroke-width=\"1.2\" {}/>",
                a.x,
                a.y,
                b.x,
                b.y,
                paint("stroke", p.text_faint)
            );
        }
    }
    for n in &x.nodes {
        let r = n.rect;
        let (fill, head, title_col, class, title) = match n.kind {
            NodeKind::Note => {
                let c = n.color.unwrap_or(p.yolk);
                let f = extras::mix(p.surface, c, 0.22);
                (f, f, extras::mix(c, p.text, 0.35), "note", n.title.clone())
            }
            NodeKind::Enum => (
                p.surface,
                p.surface2,
                p.text,
                "enum",
                format!("enum  {}", n.title),
            ),
        };
        let _ = writeln!(
            s,
            "<g class=\"{class}\"><rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"6\" {} {} stroke-width=\"1\"/>\
             <rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"6\" {}/>\
             <text x=\"{:.1}\" y=\"{:.1}\" font-size=\"13\" font-weight=\"600\" {}>{}</text>",
            r.left(),
            r.top(),
            r.width(),
            r.height(),
            paint("fill", fill),
            paint("stroke", p.border),
            r.left() + 0.5,
            r.top() + 0.5,
            r.width() - 1.0,
            extras::NODE_HEAD - 0.5,
            paint("fill", head),
            r.left() + geom::PAD_X,
            r.top() + extras::NODE_HEAD / 2.0 + 4.5,
            paint("fill", title_col),
            escape(&title)
        );
        for (k, line) in n.lines.iter().enumerate() {
            let y = r.top() + extras::NODE_HEAD + 5.0 + (k as f32 + 0.5) * extras::LINE_H + 4.0;
            let (font, col) = match n.kind {
                NodeKind::Note => (FONT, p.text),
                NodeKind::Enum => (MONO, p.text_dim),
            };
            let _ = write!(
                s,
                "<text x=\"{:.1}\" y=\"{y:.1}\" font-size=\"12\" font-family=\"{font}\" {}>{}</text>",
                r.left() + geom::PAD_X,
                paint("fill", col),
                escape(line)
            );
        }
        let _ = writeln!(s, "</g>");
    }
}

/// The relationship graph: circles sized by rows, straight FK lines.
pub fn graph(m: &Model, centers: &[Pos2], p: &Colors) -> String {
    let rects: Vec<Rect> = m
        .tables
        .iter()
        .zip(centers)
        .map(|(t, c)| Rect::from_center_size(*c, emath::Vec2::splat(graph::radius(t.rows) * 2.0)))
        .collect();
    let view = geom::bounds(rects.iter().copied(), 64.0);
    let mut s = String::new();
    open(&mut s, view, p.bg);
    let _ = writeln!(s, "<title>{}</title>", escape(&title(m)));
    let _ = writeln!(
        s,
        "<g stroke-width=\"1.4\" {}>",
        paint("stroke", p.text_faint)
    );
    for r in &m.relations {
        let (a, b) = (centers[r.from], centers[r.to]);
        let _ = writeln!(
            s,
            "<path class=\"rel\" d=\"M{:.1} {:.1} L{:.1} {:.1}\"><title>{}</title></path>",
            a.x,
            a.y,
            b.x,
            b.y,
            escape(&r.label(m))
        );
    }
    let _ = writeln!(s, "</g>");
    for (i, t) in m.tables.iter().enumerate() {
        let c = centers[i];
        let rad = graph::radius(t.rows);
        let _ = writeln!(
            s,
            "<g class=\"table\" data-name=\"{}\"><circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"{rad:.1}\" {} {} stroke-width=\"1.5\"/>\
             <text x=\"{:.1}\" y=\"{:.1}\" font-size=\"12\" text-anchor=\"middle\" {}>{}</text></g>",
            escape(&t.qualified()),
            c.x,
            c.y,
            paint("fill", p.surface2),
            paint("stroke", p.accent_text),
            c.x,
            c.y + rad + 15.0,
            paint("fill", p.text),
            escape(&t.name)
        );
    }
    s.push_str("</svg>\n");
    s
}

fn title(m: &Model) -> String {
    let schemas: std::collections::BTreeSet<&str> =
        m.tables.iter().map(|t| t.schema.as_str()).collect();
    format!(
        "{} — {} tables, {} relations",
        schemas.into_iter().collect::<Vec<_>>().join(", "),
        m.tables.len(),
        m.relations.len()
    )
}

#[cfg(test)]
mod tests {
    use super::super::layout::{LayoutOpts, layout};
    use super::super::model::fixture::breakfast;
    use super::*;

    fn dark() -> &'static Colors {
        static C: std::sync::LazyLock<Colors> = std::sync::LazyLock::new(Colors::test_dark);
        &C
    }

    fn light() -> &'static Colors {
        static C: std::sync::LazyLock<Colors> = std::sync::LazyLock::new(Colors::test_light);
        &C
    }

    fn rects(m: &Model) -> Vec<Rect> {
        let r = layout(m, &LayoutOpts::default());
        m.tables.iter().map(|t| r[&t.qualified()]).collect()
    }

    #[test]
    fn diagram_svg_names_every_table_and_draws_one_path_per_relation() {
        let mut tables = breakfast();
        tables[3].name = "notes & <stuff>".into();
        let m = Model::build(&tables, None);
        let svg = diagram(&m, &rects(&m), Shown::All, dark());
        assert!(svg.starts_with("<svg "));
        assert!(svg.trim_end().ends_with("</svg>"));
        for t in &m.tables {
            assert!(
                svg.contains(&format!(">{}</text>", escape(&t.name))),
                "{}",
                t.name
            );
        }
        assert!(svg.contains("notes &amp; &lt;stuff&gt;"));
        assert_eq!(escape("a\0b\u{1b}[0m\tc\n"), "a\u{fffd}b\u{fffd}[0m\tc\n");
        assert_eq!(svg.matches("class=\"rel\"").count(), m.relations.len());
        assert_eq!(svg.matches("<g class=\"table\"").count(), m.tables.len());
        assert!(svg.contains("orders.menu_id → menu.id (on delete cascade)"));
        // Parses as XML.
        assert!(
            resvg::usvg::Tree::from_str(&svg, &Default::default(), &Default::default()).is_ok()
        );
        let light_svg = diagram(&m, &rects(&m), Shown::Keys, light());
        assert!(light_svg.contains(&hex(light().bg)));
    }

    #[test]
    fn graph_svg_has_a_circle_per_table_and_a_line_per_relation() {
        let m = Model::build(&breakfast(), None);
        let mut sim = graph::Sim::new(&m);
        sim.run_to_end();
        let svg = graph(&m, &sim.pos, dark());
        assert_eq!(svg.matches("<circle").count(), m.tables.len());
        assert_eq!(svg.matches("class=\"rel\"").count(), m.relations.len());
    }
}
