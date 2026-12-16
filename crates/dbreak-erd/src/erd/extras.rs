//! X4: design objects drawn with the tables (pure geometry): table groups
//! (a labelled region behind their cards), sticky notes and enum nodes
//! (with a dotted link to every column of that type). Built per frame from
//! the [`Design`] and the card rects; painted by `canvas` and `svg`.

use ecolor::Color32;
use emath::{Pos2, Rect, Vec2, pos2, vec2};

use super::design::Design;
use super::geom;

/// Padding of a group region around its cards.
pub const GROUP_PAD: f32 = 20.0;
/// Height of a group's label strip (the drag handle) above its cards.
pub const GROUP_LABEL_H: f32 = 26.0;
pub const NOTE_W: f32 = 230.0;
/// Chars per line a note wraps at (an estimate; the painter clips).
const NOTE_CHARS: usize = 32;
pub const LINE_H: f32 = 17.0;
pub const NODE_HEAD: f32 = 30.0;

/// What a drag / click on the canvas hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extra {
    /// Index into [`Extras::groups`].
    Group(usize),
    /// Index into [`Extras::nodes`].
    Node(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Note,
    Enum,
}

#[derive(Clone, Debug, PartialEq)]
pub struct XGroup {
    pub id: u32,
    pub rect: Rect,
    pub label: String,
    pub color: Option<Color32>,
    /// Card indices (into the model / design tables).
    pub members: Vec<usize>,
}

impl XGroup {
    /// The label strip at the top: the drag handle.
    pub fn handle(&self) -> Rect {
        Rect::from_min_size(self.rect.min, vec2(self.rect.width(), GROUP_LABEL_H))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct XNode {
    pub id: u32,
    pub kind: NodeKind,
    pub rect: Rect,
    pub title: String,
    pub lines: Vec<String>,
    pub color: Option<Color32>,
}

/// A dotted line from an enum node to a column of that type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XLink {
    pub node: usize,
    pub table: usize,
    /// Column index (= visible row with every column shown).
    pub column: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extras {
    pub groups: Vec<XGroup>,
    pub nodes: Vec<XNode>,
    pub links: Vec<XLink>,
}

impl Extras {
    /// Everything's bounds (for fit and export).
    pub fn bounds(&self) -> impl Iterator<Item = Rect> + '_ {
        self.groups
            .iter()
            .map(|g| g.rect)
            .chain(self.nodes.iter().map(|n| n.rect))
    }
}

/// `#rgb` / `#rrggbb` → colour. Anything but ASCII hex digits is `None`
/// (S5b #31: a byte-length check alone let `#aaaéa` slice inside a char).
pub fn hex(s: &str) -> Option<Color32> {
    let h = s.trim().strip_prefix('#')?;
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = |a: &str| u8::from_str_radix(a, 16).ok();
    match h.len() {
        6 => Some(Color32::from_rgb(v(&h[0..2])?, v(&h[2..4])?, v(&h[4..6])?)),
        3 => {
            let d = |i: usize| v(&h[i..i + 1]).map(|x| x * 17);
            Some(Color32::from_rgb(d(0)?, d(1)?, d(2)?))
        }
        _ => None,
    }
}

/// `a` moved `t` (0..1) towards `b`.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// Greedy word wrap at `n` chars (long words are cut). Only the first
/// [`MAX_NOTE_CHARS`](dbreak_core::limits::MAX_NOTE_CHARS) characters are
/// wrapped, in one pass (S5b #32: a long word used to be re-collected on
/// every cut).
pub fn wrap(text: &str, n: usize) -> Vec<String> {
    let n = n.max(1);
    let text = dbreak_core::text::clip_chars(text, dbreak_core::limits::MAX_NOTE_CHARS);
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        let mut len = 0usize;
        for word in para.split_whitespace() {
            if len > 0 && len + 1 + word.chars().count() > n {
                out.push(std::mem::take(&mut line));
                len = 0;
            }
            if len > 0 {
                line.push(' ');
                len += 1;
            }
            for c in word.chars() {
                if len == n {
                    out.push(std::mem::take(&mut line));
                    len = 0;
                }
                line.push(c);
                len += 1;
            }
        }
        out.push(line);
    }
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}

pub fn note_size(lines: usize) -> Vec2 {
    vec2(NOTE_W, NODE_HEAD + lines.max(1) as f32 * LINE_H + 10.0)
}

pub fn enum_size(title: &str, values: &[String]) -> Vec2 {
    let longest = values
        .iter()
        .map(|v| v.chars().count())
        .chain([title.chars().count() + 5])
        .max()
        .unwrap_or(0);
    vec2(
        (longest as f32 * 7.6 + 2.0 * geom::PAD_X).clamp(140.0, 300.0),
        NODE_HEAD + values.len().max(1) as f32 * LINE_H + 10.0,
    )
}

fn placed(p: [f32; 2]) -> bool {
    p[0].is_finite() && p[1].is_finite()
}

/// The extras of `d`; `rects[i]` is the card of `d.tables[i]`.
pub fn build(d: &Design, rects: &[Rect]) -> Extras {
    let mut x = Extras::default();
    for g in &d.groups {
        let members: Vec<usize> = g
            .tables
            .iter()
            .filter_map(|id| d.tables.iter().position(|t| t.id == *id))
            .filter(|&i| i < rects.len())
            .collect();
        if members.is_empty() {
            continue;
        }
        let b = geom::bounds(members.iter().map(|&i| rects[i]), 0.0);
        let rect = Rect::from_min_max(
            b.min - vec2(GROUP_PAD, GROUP_PAD + GROUP_LABEL_H),
            b.max + vec2(GROUP_PAD, GROUP_PAD),
        );
        x.groups.push(XGroup {
            id: g.id,
            rect,
            label: g.name.clone(),
            color: g.color.as_deref().and_then(hex),
            members,
        });
    }
    for n in d.notes.iter().filter(|n| placed(n.pos)) {
        let lines = wrap(&n.text, NOTE_CHARS);
        x.nodes.push(XNode {
            id: n.id,
            kind: NodeKind::Note,
            rect: Rect::from_min_size(pos2(n.pos[0], n.pos[1]), note_size(lines.len())),
            title: n.name.clone(),
            lines,
            color: n.color.as_deref().and_then(hex),
        });
    }
    for e in d.enums.iter().filter(|e| placed(e.pos)) {
        let values: Vec<String> = e.values.iter().map(|v| v.name.clone()).collect();
        let title = if e.schema == d.schema || e.schema.is_empty() {
            e.name.clone()
        } else {
            e.qualified()
        };
        let node = x.nodes.len();
        x.nodes.push(XNode {
            id: e.id,
            kind: NodeKind::Enum,
            rect: Rect::from_min_size(pos2(e.pos[0], e.pos[1]), enum_size(&title, &values)),
            title,
            lines: values,
            color: None,
        });
        for (ti, t) in d
            .tables
            .iter()
            .enumerate()
            .filter(|(i, _)| *i < rects.len())
        {
            for (ci, c) in t.columns.iter().enumerate() {
                if !c.raw.is_empty() && e.named_by(&c.raw, &d.schema) {
                    x.links.push(XLink {
                        node,
                        table: ti,
                        column: ci,
                    });
                }
            }
        }
    }
    x
}

/// A dotted link's two ends (world): the enum node's nearer side → the
/// column row's nearer side.
pub fn link_ends(x: &Extras, l: &XLink, rects: &[Rect]) -> Option<(Pos2, Pos2)> {
    let n = x.nodes.get(l.node)?;
    let card = *rects.get(l.table)?;
    let row = geom::row_rect(card, l.column);
    Some(if n.rect.center().x < card.center().x {
        (n.rect.right_center(), row.left_center())
    } else {
        (n.rect.left_center(), row.right_center())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::erd::dbml;
    use crate::model::Engine;

    fn design() -> Design {
        let src = "Enum status { new\n paid }\nTable a { id int [pk]\n s status }\nTable b { id int [pk] }\nTableGroup g [color: #3498db] { a\n b }\nNote n [color: #f1c40f] { 'hello world, this is a sticky note on the canvas' }\n";
        let (_, m) = dbml::load(src, &Design::new("t", Engine::Postgres, "public"));
        assert!(m.problems.is_empty(), "{:?}", m.problems);
        m.design
    }

    #[test]
    fn groups_wrap_their_cards_and_enums_link_to_columns() {
        let d = design();
        let rects: Vec<Rect> = d
            .tables
            .iter()
            .map(|t| Rect::from_min_size(pos2(t.pos[0], t.pos[1]), vec2(200.0, 100.0)))
            .collect();
        let x = build(&d, &rects);
        assert_eq!(x.groups.len(), 1);
        let g = &x.groups[0];
        assert_eq!(g.members.len(), 2);
        assert!(rects.iter().all(|r| g.rect.contains_rect(*r)));
        assert_eq!(g.color, Some(Color32::from_rgb(0x34, 0x98, 0xdb)));
        assert!(g.handle().max.y <= rects.iter().map(|r| r.top()).fold(f32::MAX, f32::min));
        let kinds: Vec<NodeKind> = x.nodes.iter().map(|n| n.kind).collect();
        assert_eq!(kinds, [NodeKind::Note, NodeKind::Enum]);
        assert_eq!(x.nodes[1].lines, ["new", "paid"]);
        assert!(x.nodes[0].lines.len() >= 2, "{:?}", x.nodes[0].lines);
        assert_eq!(x.links.len(), 1);
        let a = d.tables.iter().position(|t| t.name == "a").expect("a");
        assert_eq!((x.links[0].table, x.links[0].column), (a, 1));
        assert!(link_ends(&x, &x.links[0], &rects).is_some());
    }

    #[test]
    fn svg_export_draws_groups_notes_enums_and_header_colour() {
        let mut d = design();
        d.tables[0].color = Some("#ff0000".into());
        let m = d.to_model();
        let rects: Vec<Rect> = d
            .tables
            .iter()
            .zip(&m.tables)
            .map(|(t, mt)| {
                Rect::from_min_size(
                    pos2(t.pos[0], t.pos[1]),
                    geom::card_size(mt, geom::Shown::All),
                )
            })
            .collect();
        let x = build(&d, &rects);
        let svg = crate::erd::svg::diagram_with(
            &m,
            &rects,
            geom::Shown::All,
            &crate::erd::svg::Colors::test_dark(),
            &x,
        );
        for needle in [
            "class=\"group\"",
            "class=\"note\"",
            "class=\"enum\"",
            "enum-link",
            "#ff0000",
        ] {
            assert!(svg.contains(needle), "{needle} missing");
        }
        assert!(crate::erd::png::from_svg(&svg, 1.0, &[]).is_ok());
    }

    #[test]
    fn hex_colours_and_wrap() {
        assert_eq!(hex("#fff"), Some(Color32::WHITE));
        assert_eq!(hex("#00ff00"), Some(Color32::from_rgb(0, 255, 0)));
        assert_eq!(hex("blue"), None);
        assert_eq!(wrap("aa bb cc", 5), ["aa bb", "cc"]);
        assert_eq!(wrap("abcdefgh", 3), ["abc", "def", "gh"]);
        assert_eq!(
            mix(Color32::BLACK, Color32::WHITE, 0.5),
            Color32::from_gray(128)
        );
    }

    #[test]
    fn hex_refuses_multibyte_colours_without_panicking() {
        assert_eq!(hex("#aaaéa"), None);
        assert_eq!(hex("#éa"), None);
        assert_eq!(hex("#+ff"), None);
    }

    #[test]
    fn wrap_of_a_huge_word_is_linear_and_capped() {
        let word = "x".repeat(2_000_000);
        let t = std::time::Instant::now();
        let lines = wrap(&word, 32);
        assert!(t.elapsed().as_secs() < 1);
        let total: usize = lines.iter().map(|l| l.chars().count()).sum();
        assert_eq!(total, dbreak_core::limits::MAX_NOTE_CHARS);
        assert!(lines.iter().all(|l| l.chars().count() <= 32));
        assert_eq!(wrap("ab cdefgh", 3), ["ab", "cde", "fgh"]);
    }
}
