//! Diagram geometry shared by the canvas, the SVG writer and the PNG export:
//! card sizes, column row positions, edge curves and the crow's-foot marks.
//! Everything is in world units (1 unit = 1 px at 100 %).

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "X3: the relation UI uses these from the next commit"
    )
)]

use egui::{Pos2, Rect, Vec2, pos2, vec2};

use super::model::{Cardinality, Model, Relation, Table};

pub const HEADER_H: f32 = 34.0;
pub const ROW_H: f32 = 22.0;
pub const PAD_X: f32 = 12.0;
pub const MIN_W: f32 = 190.0;
pub const MAX_W: f32 = 340.0;
/// Average advance of the 13 px UI font and of the 11.5 px type text. The
/// canvas measures real text, but layout and SVG must not need a font.
const NAME_CHAR_W: f32 = 7.0;
const TYPE_CHAR_W: f32 = 6.2;
const HEAD_CHAR_W: f32 = 7.6;

/// "Show columns: all / keys only".
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum Shown {
    #[default]
    All,
    Keys,
}

/// Indices of the columns a card lists.
pub fn visible(t: &Table, shown: Shown) -> Vec<usize> {
    (0..t.columns.len())
        .filter(|&i| shown == Shown::All || t.columns[i].pk || t.columns[i].fk.is_some())
        .collect()
}

/// `int4` style short type names keep cards narrow.
pub fn short_type(t: &str) -> String {
    match t {
        "integer" => "int".into(),
        "bigint" => "bigint".into(),
        "smallint" => "smallint".into(),
        "timestamp with time zone" => "timestamptz".into(),
        "timestamp without time zone" => "timestamp".into(),
        "character varying" => "varchar".into(),
        "boolean" => "bool".into(),
        "double precision" => "float8".into(),
        _ => t
            .replace("character varying", "varchar")
            .replace("character", "char"),
    }
}

/// Row-count badge text: `1.2k`, `34`, `5.1M`.
pub fn rows_label(n: i64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n if n >= 10_000 => format!("{}k", n / 1000),
        n if n >= 1_000 => format!("{:.1}k", n as f64 / 1e3),
        n => n.to_string(),
    }
}

pub fn card_size(t: &Table, shown: Shown) -> Vec2 {
    let cols = visible(t, shown);
    let badge = t
        .rows
        .map(|n| rows_label(n).len() as f32 * 6.5 + 18.0)
        .unwrap_or(0.0);
    let head = PAD_X * 2.0 + 22.0 + t.name.chars().count() as f32 * HEAD_CHAR_W + badge;
    let widest = cols
        .iter()
        .map(|&i| {
            let c = &t.columns[i];
            PAD_X * 2.0
                + 20.0
                + c.name.chars().count() as f32 * NAME_CHAR_W
                + 18.0
                + short_type(&c.data_type).chars().count() as f32 * TYPE_CHAR_W
        })
        .fold(0.0, f32::max);
    let w = head.max(widest).clamp(MIN_W, MAX_W).round();
    let body = if cols.is_empty() {
        0.0
    } else {
        cols.len() as f32 * ROW_H + 8.0
    };
    vec2(w, HEADER_H + body)
}

/// Rect of row `k` (k-th visible column) inside a card at `card`.
pub fn row_rect(card: Rect, k: usize) -> Rect {
    Rect::from_min_size(
        pos2(card.left(), card.top() + HEADER_H + 4.0 + k as f32 * ROW_H),
        vec2(card.width(), ROW_H),
    )
}

/// Y of the row of column `name`, or of the header when it is not listed.
fn anchor_y(t: &Table, card: Rect, shown: Shown, name: Option<&String>) -> f32 {
    let vis = visible(t, shown);
    name.and_then(|n| vis.iter().position(|&i| &t.columns[i].name == n))
        .map(|k| row_rect(card, k).center().y)
        .unwrap_or(card.top() + HEADER_H / 2.0)
}

/// A relation's curve: a cubic bezier from the referencing column row to the
/// referenced one. `*_dir` is the side each end leaves its card on (+1 right,
/// -1 left), which the markers need.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    pub from: Pos2,
    pub c1: Pos2,
    pub c2: Pos2,
    pub to: Pos2,
    pub from_dir: f32,
    pub to_dir: f32,
}

pub fn edge(m: &Model, r: &Relation, rects: &[Rect], shown: Shown) -> Edge {
    let (a, b) = (rects[r.from], rects[r.to]);
    let ya = anchor_y(&m.tables[r.from], a, shown, r.from_cols.first());
    let yb = anchor_y(&m.tables[r.to], b, shown, r.to_cols.first());
    const GAP: f32 = 24.0;
    if r.from != r.to && b.left() >= a.right() + GAP {
        bezier(pos2(a.right(), ya), 1.0, pos2(b.left(), yb), -1.0)
    } else if r.from != r.to && b.right() <= a.left() - GAP {
        bezier(pos2(a.left(), ya), -1.0, pos2(b.right(), yb), 1.0)
    } else {
        // Same column of cards (or a self-reference): leave and enter on
        // the right, bulging out past both cards.
        let (p, q) = (pos2(a.right(), ya), pos2(b.right(), yb));
        let x = p.x.max(q.x) + 36.0 + (p.y - q.y).abs() * 0.08;
        Edge {
            from: p,
            c1: pos2(x, p.y),
            c2: pos2(x, q.y),
            to: q,
            from_dir: 1.0,
            to_dir: 1.0,
        }
    }
}

fn bezier(from: Pos2, from_dir: f32, to: Pos2, to_dir: f32) -> Edge {
    let k = ((to.x - from.x).abs() * 0.5).max(40.0);
    Edge {
        from,
        c1: pos2(from.x + from_dir * k, from.y),
        c2: pos2(to.x + to_dir * k, to.y),
        to,
        from_dir,
        to_dir,
    }
}

impl Edge {
    pub fn at(&self, t: f32) -> Pos2 {
        let u = 1.0 - t;
        let v = self.from.to_vec2() * (u * u * u)
            + self.c1.to_vec2() * (3.0 * u * u * t)
            + self.c2.to_vec2() * (3.0 * u * t * t)
            + self.to.to_vec2() * (t * t * t);
        v.to_pos2()
    }

    /// Distance from `p` to the curve (sampled; good enough for hovering).
    pub fn distance(&self, p: Pos2) -> f32 {
        const N: usize = 24;
        let mut best = f32::INFINITY;
        let mut prev = self.from;
        for i in 1..=N {
            let next = self.at(i as f32 / N as f32);
            best = best.min(seg_distance(p, prev, next));
            prev = next;
        }
        best
    }

    pub fn bounds(&self) -> Rect {
        Rect::from_points(&[self.from, self.c1, self.c2, self.to])
    }
}

fn seg_distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 == 0.0 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// Line and circle marks at both ends of a relation (information-engineering
/// notation). Each end has two marks: the maximum next to the card (bar =
/// one, crow's foot = many) and the minimum further out (circle = zero,
/// bar = one).
///
/// | end | min | max |
/// |---|---|---|
/// | parent (referenced) | circle when the FK is nullable, else bar | bar |
/// | child 1:N | circle, bar when `child_required` | crow's foot |
/// | child 1:1 | circle, bar when `child_required` | bar |
/// | collapsed N:M, both ends | circle | crow's foot |
#[derive(Default, Debug)]
pub struct Marks {
    pub lines: Vec<[Pos2; 2]>,
    pub circles: Vec<(Pos2, f32)>,
}

/// Distance from the card edge of the max mark and of the min mark.
const MAX_AT: f32 = 8.0;
const MIN_AT: f32 = 17.0;

pub fn marks(r: &Relation, e: &Edge) -> Marks {
    let mut m = Marks::default();
    let bar = |m: &mut Marks, at: Pos2, dir: f32, d: f32| {
        let x = at.x + dir * d;
        m.lines.push([pos2(x, at.y - 6.0), pos2(x, at.y + 6.0)]);
    };
    let circle = |m: &mut Marks, at: Pos2, dir: f32| {
        m.circles.push((pos2(at.x + dir * MIN_AT, at.y), 4.0));
    };
    let foot = |m: &mut Marks, at: Pos2, dir: f32| {
        let apex = pos2(at.x + dir * 12.0, at.y);
        for dy in [-7.0, 0.0, 7.0] {
            m.lines.push([apex, pos2(at.x, at.y + dy)]);
        }
    };
    if r.cardinality == Cardinality::ManyToMany {
        for (at, dir) in [(e.from, e.from_dir), (e.to, e.to_dir)] {
            foot(&mut m, at, dir);
            circle(&mut m, at, dir);
        }
        return m;
    }
    // Referenced ("one") end.
    bar(&mut m, e.to, e.to_dir, MAX_AT);
    if r.optional {
        circle(&mut m, e.to, e.to_dir);
    } else {
        bar(&mut m, e.to, e.to_dir, MIN_AT - 3.0);
    }
    // Referencing end.
    match r.cardinality {
        Cardinality::OneToOne => bar(&mut m, e.from, e.from_dir, MAX_AT),
        _ => foot(&mut m, e.from, e.from_dir),
    }
    if r.child_required {
        bar(&mut m, e.from, e.from_dir, MIN_AT);
    } else {
        circle(&mut m, e.from, e.from_dir);
    }
    m
}

/// X3: the relation chip's centre (world units): the curve's midpoint.
pub fn chip_center(e: &Edge) -> Pos2 {
    e.at(0.5)
}

/// X3: the chip's size in screen pixels at zoom `z`; never below 18 × 14 so
/// it stays a target when the diagram is fitted small.
pub fn chip_size(z: f32) -> Vec2 {
    vec2((30.0 * z).max(22.0), (17.0 * z).max(15.0))
}

/// Smallest rect holding every card (and a margin).
pub fn bounds(rects: impl IntoIterator<Item = Rect>, margin: f32) -> Rect {
    let mut b = Rect::NOTHING;
    for r in rects {
        b = b.union(r);
    }
    if b.is_negative() {
        Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))
    } else {
        b.expand(margin)
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::fixture::breakfast;
    use super::*;

    #[test]
    fn cards_grow_with_columns_and_keys_only_hides_plain_ones() {
        let m = Model::build(&breakfast(), Some("public"));
        let orders = &m.tables[m.find("public.orders").unwrap()];
        let all = card_size(orders, Shown::All);
        let keys = card_size(orders, Shown::Keys);
        assert_eq!(all.y, HEADER_H + 3.0 * ROW_H + 8.0);
        assert_eq!(keys.y, HEADER_H + 2.0 * ROW_H + 8.0);
        assert!(all.x >= MIN_W && all.x <= MAX_W);
    }

    #[test]
    fn edges_leave_toward_the_other_card_and_start_on_the_fk_row() {
        let m = Model::build(&breakfast(), Some("public"));
        let r = m
            .relations
            .iter()
            .find(|r| r.name == "orders_menu_id_fkey")
            .unwrap();
        let mut rects = vec![Rect::NOTHING; m.tables.len()];
        rects[r.to] = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 100.0));
        rects[r.from] = Rect::from_min_size(pos2(400.0, 0.0), vec2(200.0, 100.0));
        let e = edge(&m, r, &rects, Shown::All);
        assert_eq!(e.from, pos2(400.0, row_rect(rects[r.from], 1).center().y));
        assert_eq!((e.from_dir, e.to_dir), (-1.0, 1.0));
        assert_eq!(e.to.x, 200.0);
        assert!(e.distance(e.at(0.5)) < 0.5);
        let mk = marks(r, &e);
        assert_eq!(mk.circles.len(), 2, "nullable FK + zero-or-many child");
        assert_eq!(mk.lines.len(), 1 + 3);
    }

    /// (bars, crow's-foot lines, circles) at the parent and child ends.
    fn ends(r: &Relation) -> ((usize, usize), (usize, usize, usize)) {
        let e = bezier(pos2(0.0, 0.0), 1.0, pos2(300.0, 0.0), -1.0);
        let mk = marks(r, &e);
        let near_child = |p: Pos2| p.x < 150.0;
        let bars = |child: bool| {
            mk.lines
                .iter()
                .filter(|[a, b]| a.x == b.x && near_child(*a) == child)
                .count()
        };
        let feet = mk
            .lines
            .iter()
            .filter(|[a, b]| a.x != b.x && near_child(*a))
            .count();
        let circles = |child: bool| {
            mk.circles
                .iter()
                .filter(|(c, _)| near_child(*c) == child)
                .count()
        };
        (
            (bars(false), circles(false)),
            (bars(true), feet, circles(true)),
        )
    }

    fn rel(cardinality: Cardinality, optional: bool, child_required: bool) -> Relation {
        Relation {
            name: "r".into(),
            from: 0,
            from_cols: vec!["a".into()],
            to: 1,
            to_cols: vec!["id".into()],
            cardinality,
            optional,
            on_delete: "no action".into(),
            on_update: "no action".into(),
            fk_id: None,
            child_required,
            hidden: false,
            junction: None,
        }
    }

    #[test]
    fn marks_one_to_many_required_fk_parent_bar_bar_child_circle_foot() {
        let (parent, child) = ends(&rel(Cardinality::OneToMany, false, false));
        assert_eq!(parent, (2, 0), "parent: bar + bar");
        assert_eq!(child, (0, 3, 1), "child: circle + crow's foot");
    }

    #[test]
    fn marks_nullable_fk_parent_circle_bar() {
        let (parent, _) = ends(&rel(Cardinality::OneToMany, true, false));
        assert_eq!(parent, (1, 1), "parent: circle + bar");
    }

    #[test]
    fn marks_child_required_is_bar_and_crows_foot() {
        let (_, child) = ends(&rel(Cardinality::OneToMany, false, true));
        assert_eq!(child, (1, 3, 0), "child: bar + crow's foot");
    }

    #[test]
    fn marks_one_to_one_child_bar_with_circle_or_bar() {
        let (parent, child) = ends(&rel(Cardinality::OneToOne, false, false));
        assert_eq!(parent, (2, 0));
        assert_eq!(child, (1, 0, 1), "1:1 child: circle + bar");
        let (_, child) = ends(&rel(Cardinality::OneToOne, true, true));
        assert_eq!(child, (2, 0, 0), "1:1 required child: bar + bar");
    }

    #[test]
    fn marks_collapsed_many_to_many_feet_both_ends() {
        let mk = marks(
            &rel(Cardinality::ManyToMany, true, false),
            &bezier(pos2(0.0, 0.0), 1.0, pos2(300.0, 0.0), -1.0),
        );
        assert_eq!(mk.lines.len(), 6, "two crow's feet");
        assert_eq!(mk.circles.len(), 2);
    }

    #[test]
    fn chip_stays_a_target_at_any_zoom() {
        let e = bezier(pos2(0.0, 0.0), 1.0, pos2(200.0, 40.0), -1.0);
        assert_eq!(chip_center(&e), pos2(100.0, 20.0));
        for z in [0.25, 0.3, 0.5, 1.0, 4.0] {
            let s = chip_size(z);
            assert!(s.x >= 18.0 && s.y >= 14.0, "zoom {z}: {s:?}");
        }
    }

    #[test]
    fn labels_are_short() {
        assert_eq!(rows_label(999), "999");
        assert_eq!(rows_label(1234), "1.2k");
        assert_eq!(rows_label(56_000), "56k");
        assert_eq!(short_type("timestamp with time zone"), "timestamptz");
    }
}
