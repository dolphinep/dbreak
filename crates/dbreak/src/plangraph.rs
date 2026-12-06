//! X6 plan graph + plan compare (pure: no egui, no I/O).
//!
//! [`layout`] places the nodes of a [`Plan`] as a left-to-right tree in
//! world coordinates (the root on the left, depth = column, leaves stacked
//! top to bottom, a parent centred on its children), with each box taller
//! the more of the query's cost (or time) it adds. Left to right because a
//! result pane is wide and short.
//! [`hot_path`] follows the most expensive child from the root. [`diff`]
//! lines two plans up node by node (same child-index path) for the "Compare
//! plans" view.

use crate::plan::{Plan, PlanNode};

/// Box height and the gaps between boxes (world units = points at 100 %).
pub const NODE_W: f32 = 250.0;
pub const NODE_H: f32 = 48.0;
pub const GAP_X: f32 = 48.0;
pub const GAP_Y: f32 = 14.0;
const GROW_H: f32 = 40.0;

/// One placed node; `index` = position in [`PlanNode::flatten`] order.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub index: usize,
    pub depth: usize,
    pub parent: Option<usize>,
    /// Top-left corner and size.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Share of the whole query this node adds by itself (0..=1): own time
    /// with ANALYZE, own cost otherwise.
    pub share: f64,
}

/// The node's own share of the total: time when the plan has actual times,
/// else cost.
fn own_measure(n: &PlanNode, timed: bool) -> f64 {
    if timed {
        let total = n.actual_ms.unwrap_or(0.0) * n.loops.unwrap_or(1.0).max(1.0);
        let kids: f64 = n
            .children
            .iter()
            .map(|c| c.actual_ms.unwrap_or(0.0) * c.loops.unwrap_or(1.0).max(1.0))
            .sum();
        (total - kids).max(0.0)
    } else {
        n.own_cost()
    }
}

/// Every node has an actual time (EXPLAIN ANALYZE).
pub fn timed(p: &Plan) -> bool {
    p.root.flatten().iter().all(|(_, n)| n.actual_ms.is_some())
}

/// A graph is worth drawing: the engine reports costs or times per node.
pub fn drawable(p: &Plan) -> bool {
    p.costs || timed(p)
}

pub fn layout(p: &Plan) -> Vec<Placed> {
    let timed = timed(p);
    let flat = p.root.flatten();
    let total: f64 = flat.iter().map(|(_, n)| own_measure(n, timed)).sum();
    let mut out: Vec<Placed> = Vec::with_capacity(flat.len());
    // Pre-order walk; leaves take the next y, parents centre on children.
    fn walk(
        n: &PlanNode,
        depth: usize,
        parent: Option<usize>,
        cursor: &mut f32,
        out: &mut Vec<Placed>,
        total: f64,
        timed: bool,
    ) -> usize {
        let index = out.len();
        let share = if total > 0.0 {
            (own_measure(n, timed) / total).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let h = NODE_H + GROW_H * (share as f32).sqrt();
        out.push(Placed {
            index,
            depth,
            parent,
            x: depth as f32 * (NODE_W + GAP_X),
            y: 0.0,
            w: NODE_W,
            h,
            share,
        });
        if n.children.is_empty() {
            out[index].y = *cursor;
            *cursor += h + GAP_Y;
        } else {
            let kids: Vec<usize> = n
                .children
                .iter()
                .map(|c| walk(c, depth + 1, Some(index), cursor, out, total, timed))
                .collect();
            let (first, last) = (&out[kids[0]], &out[kids[kids.len() - 1]]);
            let centre = (first.y + last.y + last.h) / 2.0;
            let y = centre - h / 2.0;
            out[index].y = y;
            // A tall parent beside short children: push what follows down.
            *cursor = cursor.max(y + h + GAP_Y);
        }
        index
    }
    let mut cursor = 0.0;
    walk(&p.root, 0, None, &mut cursor, &mut out, total, timed);
    // Parents centred on children can start above 0: shift everything.
    let min_y = out.iter().map(|n| n.y).fold(f32::INFINITY, f32::min);
    if min_y.is_finite() && min_y != 0.0 {
        for n in &mut out {
            n.y -= min_y;
        }
    }
    out
}

/// World bounds of a layout: (width, height).
pub fn extent(nodes: &[Placed]) -> (f32, f32) {
    nodes.iter().fold((0.0_f32, 0.0_f32), |(w, h), n| {
        (w.max(n.x + n.w), h.max(n.y + n.h))
    })
}

/// Flat indices from the root down the most expensive child each step
/// (inclusive time with ANALYZE, else total cost).
pub fn hot_path(p: &Plan) -> Vec<usize> {
    let timed = timed(p);
    let weight = |n: &PlanNode| {
        if timed {
            n.actual_ms.unwrap_or(0.0) * n.loops.unwrap_or(1.0).max(1.0)
        } else {
            n.total_cost
        }
    };
    // Flat index of each child = parent index + 1 + sizes of earlier siblings.
    fn size(n: &PlanNode) -> usize {
        1 + n.children.iter().map(size).sum::<usize>()
    }
    let mut out = vec![0];
    let mut at = &p.root;
    let mut idx = 0;
    while !at.children.is_empty() {
        let mut next = idx + 1;
        let mut best: Option<(usize, &PlanNode)> = None;
        for c in &at.children {
            if best.is_none_or(|(_, b)| weight(c) > weight(b)) {
                best = Some((next, c));
            }
            next += size(c);
        }
        let Some((i, c)) = best else { break };
        if weight(c) <= 0.0 {
            break;
        }
        out.push(i);
        idx = i;
        at = c;
    }
    out
}

/// Status of one row in a plan compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Same,
    /// Same position, different node type or relation.
    Changed,
    OnlyA,
    OnlyB,
}

/// The numbers compared per node.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Nums {
    pub cost: Option<f64>,
    /// Actual rows when analysed, else the estimate.
    pub rows: f64,
    pub ms: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiffRow {
    pub depth: usize,
    pub status: Status,
    pub label_a: Option<String>,
    pub label_b: Option<String>,
    pub a: Option<Nums>,
    pub b: Option<Nums>,
}

fn nums(n: &PlanNode, costs: bool) -> Nums {
    Nums {
        cost: costs.then_some(n.total_cost),
        rows: n.actual_rows.unwrap_or(n.plan_rows),
        ms: n.actual_ms,
    }
}

/// Line up plan `a` (pinned) and `b` (latest) by child-index path.
pub fn diff(a: &Plan, b: &Plan) -> Vec<DiffRow> {
    fn walk(
        a: Option<&PlanNode>,
        b: Option<&PlanNode>,
        depth: usize,
        ca: bool,
        cb: bool,
        out: &mut Vec<DiffRow>,
    ) {
        let status = match (a, b) {
            (Some(x), Some(y)) if x.label() == y.label() => Status::Same,
            (Some(_), Some(_)) => Status::Changed,
            (Some(_), None) => Status::OnlyA,
            _ => Status::OnlyB,
        };
        out.push(DiffRow {
            depth,
            status,
            label_a: a.map(PlanNode::label),
            label_b: b.map(PlanNode::label),
            a: a.map(|n| nums(n, ca)),
            b: b.map(|n| nums(n, cb)),
        });
        let na = a.map_or(0, |n| n.children.len());
        let nb = b.map_or(0, |n| n.children.len());
        for i in 0..na.max(nb) {
            walk(
                a.and_then(|n| n.children.get(i)),
                b.and_then(|n| n.children.get(i)),
                depth + 1,
                ca,
                cb,
                out,
            );
        }
    }
    let mut out = Vec::new();
    walk(Some(&a.root), Some(&b.root), 0, a.costs, b.costs, &mut out);
    out
}

/// Relative change from `a` to `b` (`+0.5` = 50 % more); `None` when it
/// cannot be said (no value, or 0 → 0).
pub fn change(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    let (a, b) = (a?, b?);
    if a == 0.0 {
        return (b != 0.0).then_some(f64::INFINITY);
    }
    Some((b - a) / a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(ty: &str, rel: &str, cost: f64, rows: f64, kids: Vec<PlanNode>) -> PlanNode {
        PlanNode {
            node_type: ty.into(),
            detail: rel.into(),
            startup_cost: 0.0,
            total_cost: cost,
            plan_rows: rows,
            plan_width: 8.0,
            actual_rows: None,
            actual_ms: None,
            loops: None,
            extras: Vec::new(),
            children: kids,
            full_scan: false,
        }
    }

    fn plan(root: PlanNode) -> Plan {
        Plan {
            root,
            planning_ms: None,
            execution_ms: None,
            costs: true,
            widths: true,
            note: None,
            raw: String::new(),
            raw_label: "JSON",
        }
    }

    fn join() -> Plan {
        plan(n(
            "Hash Join",
            "",
            400.0,
            100.0,
            vec![
                n("Seq Scan", "orders o", 300.0, 1000.0, vec![]),
                n(
                    "Hash",
                    "",
                    60.0,
                    50.0,
                    vec![n("Index Scan", "menu m", 60.0, 50.0, vec![])],
                ),
            ],
        ))
    }

    #[test]
    fn layout_centres_parents_and_never_overlaps() {
        let p = join();
        let v = layout(&p);
        assert_eq!(v.len(), 4);
        assert_eq!(v[0].parent, None);
        assert_eq!(v[3].parent, Some(2));
        assert!(v.iter().all(|x| x.y >= 0.0));
        // Depth = column.
        assert!(v[0].x < v[1].x && v[1].x == v[2].x && v[2].x < v[3].x);
        // Root centred on its two children.
        let (a, b) = (&v[1], &v[2]);
        let mid = (a.y + b.y + b.h) / 2.0;
        assert!((v[0].y + v[0].h / 2.0 - mid).abs() < 0.01);
        // Same column: no overlap.
        assert!(a.y + a.h <= b.y);
        // The seq scan adds most of the cost: the tallest leaf.
        assert!(v[1].h > v[3].h, "{v:?}");
        let shares: f64 = v.iter().map(|x| x.share).sum();
        assert!((shares - 1.0).abs() < 1e-9);
        let (w, h) = extent(&v);
        assert!(w >= 3.0 * NODE_W && h > 0.0);
    }

    #[test]
    fn hot_path_follows_cost_then_time() {
        let mut p = join();
        assert_eq!(hot_path(&p), vec![0, 1]);
        // With actual times the slow branch wins even if it was cheap.
        p.root.actual_ms = Some(10.0);
        p.root.children[0].actual_ms = Some(1.0);
        p.root.children[1].actual_ms = Some(8.0);
        p.root.children[1].children[0].actual_ms = Some(7.5);
        assert!(timed(&p));
        assert_eq!(hot_path(&p), vec![0, 2, 3]);
    }

    #[test]
    fn diff_marks_same_changed_and_missing_nodes() {
        let a = join();
        let mut b = join();
        b.root.children[0] = n("Index Scan", "orders o", 40.0, 1000.0, vec![]);
        b.root.children[1].children.clear();
        b.root.total_cost = 140.0;
        let d = diff(&a, &b);
        let st: Vec<Status> = d.iter().map(|r| r.status).collect();
        assert_eq!(
            st,
            [Status::Same, Status::Changed, Status::Same, Status::OnlyA]
        );
        assert_eq!(d[3].depth, 2);
        assert!(d[3].b.is_none());
        let c = change(d[0].a.and_then(|x| x.cost), d[0].b.and_then(|x| x.cost));
        assert!((c.expect("change") - (-0.65)).abs() < 1e-9);
        assert_eq!(change(Some(0.0), Some(0.0)), None);
        assert_eq!(change(None, Some(1.0)), None);
    }

    #[test]
    fn sqlite_style_plan_is_not_drawable() {
        let mut p = join();
        p.costs = false;
        assert!(!drawable(&p));
        assert!(drawable(&join()));
    }

    #[test]
    fn mysql_plans_draw_as_graphs() {
        let json = r#"{"query_block": {"select_id": 1, "cost_info": {"query_cost": "41.25"},
          "nested_loop": [
            {"table": {"table_name": "o", "access_type": "ALL", "rows_examined_per_scan": 400,
               "cost_info": {"read_cost": "1.00", "eval_cost": "40.00", "prefix_cost": "41.00"}}},
            {"table": {"table_name": "c", "access_type": "eq_ref", "key": "PRIMARY",
               "rows_examined_per_scan": 1, "cost_info": {"read_cost": "0.25", "prefix_cost": "41.25"}}}]}}"#;
        let p = crate::plan::parse_mysql_json(json).expect("json plan");
        assert!(drawable(&p));
        assert_eq!(layout(&p).len(), p.root.flatten().len());
        assert!(hot_path(&p).len() >= 2);
        let text = "-> Nested loop inner join  (cost=181 rows=400) (actual time=0.1..1.9 rows=400 loops=1)\n    -> Table scan on o  (cost=41 rows=400) (actual time=0.05..0.4 rows=400 loops=1)\n    -> Single-row index lookup on c using PRIMARY (id=o.customer_id)  (cost=0.25 rows=1) (actual time=0.002..0.002 rows=1 loops=400)\n";
        let t = crate::plan::parse_mysql_tree(text).expect("tree plan");
        assert!(timed(&t));
        // 400 loops × 0.002 ms = 0.8 ms beats the 0.4 ms table scan.
        assert_eq!(hot_path(&t), vec![0, 2]);
        assert_eq!(
            diff(&p, &p)
                .iter()
                .filter(|r| r.status != Status::Same)
                .count(),
            0
        );
    }
}
