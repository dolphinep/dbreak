//! Auto-layout for the diagram: a small layered (Sugiyama-style) layout along
//! the foreign-key direction. Referenced tables go left, the tables that
//! point at them to the right; rows inside a layer are ordered by the
//! barycentre of their neighbours to cut crossings. Tables without relations
//! go to a grid underneath. Pure and deterministic: tables are visited in
//! name order, so the same schema always gets the same picture.

use std::collections::HashMap;

use emath::{Rect, Vec2, pos2};

use super::geom::{Shown, card_size};
use super::model::Model;

#[derive(Clone, Copy, Debug)]
pub struct LayoutOpts {
    pub shown: Shown,
    /// Space between layers (room for the edges).
    pub h_gap: f32,
    /// Space between cards in a layer.
    pub v_gap: f32,
    /// Barycentre sweeps.
    pub sweeps: usize,
}

impl Default for LayoutOpts {
    fn default() -> Self {
        Self {
            shown: Shown::All,
            h_gap: 120.0,
            v_gap: 36.0,
            sweeps: 8,
        }
    }
}

/// `schema.table` → card rect in world units.
pub fn layout(m: &Model, opts: &LayoutOpts) -> HashMap<String, Rect> {
    let n = m.tables.len();
    let sizes: Vec<Vec2> = m.tables.iter().map(|t| card_size(t, opts.shown)).collect();
    let names: Vec<String> = m.tables.iter().map(|t| t.qualified()).collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| names[a].cmp(&names[b]));

    // Undirected neighbours (self-references do not connect anything).
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    // Directed: referencing → referenced.
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); n];
    for r in &m.relations {
        if r.from != r.to {
            adj[r.from].push(r.to);
            adj[r.to].push(r.from);
            out[r.from].push(r.to);
        }
    }
    let rank: Vec<usize> = {
        let mut rank = vec![0; n];
        for (k, &i) in order.iter().enumerate() {
            rank[i] = k;
        }
        rank
    };
    for v in adj.iter_mut().chain(out.iter_mut()) {
        v.sort_by_key(|&j| rank[j]);
        v.dedup();
    }

    // Connected components, in name order of their first table.
    let mut comp = vec![usize::MAX; n];
    let mut comps: Vec<Vec<usize>> = Vec::new();
    for &s in &order {
        if comp[s] != usize::MAX {
            continue;
        }
        let id = comps.len();
        let mut members = vec![s];
        comp[s] = id;
        let mut k = 0;
        while k < members.len() {
            for &j in &adj[members[k]] {
                if comp[j] == usize::MAX {
                    comp[j] = id;
                    members.push(j);
                }
            }
            k += 1;
        }
        members.sort_by_key(|&i| rank[i]);
        comps.push(members);
    }
    let (mut linked, isolated): (Vec<Vec<usize>>, Vec<Vec<usize>>) =
        comps.into_iter().partition(|c| c.len() > 1);
    // Biggest component first (stable: ties keep name order).
    linked.sort_by_key(|c| std::cmp::Reverse(c.len()));

    let mut rects: Vec<Rect> = vec![Rect::NOTHING; n];
    let mut y = 0.0f32;
    let g = Graph {
        out: &out,
        adj: &adj,
        sizes: &sizes,
        rank: &rank,
    };
    for c in &linked {
        let h = layered(c, &g, opts, y, &mut rects);
        y += h + opts.v_gap * 2.5;
    }
    let lonely: Vec<usize> = isolated.into_iter().flatten().collect();
    grid(&lonely, &sizes, opts, y, &mut rects);

    (0..n).map(|i| (names[i].clone(), rects[i])).collect()
}

/// Lay one connected component out in layers starting at `top`; returns its
/// height.
/// The table graph [`layered`] lays out, indexed like the model's tables.
struct Graph<'a> {
    /// FK edges child → parent.
    out: &'a [Vec<usize>],
    /// Neighbours either way.
    adj: &'a [Vec<usize>],
    /// Card sizes.
    sizes: &'a [Vec2],
    /// Position of each table in name order (the tie-break).
    rank: &'a [usize],
}

fn layered(
    members: &[usize],
    g: &Graph<'_>,
    opts: &LayoutOpts,
    top: f32,
    rects: &mut [Rect],
) -> f32 {
    let Graph {
        out,
        adj,
        sizes,
        rank,
    } = *g;
    // 1. Break cycles: a DFS along FK direction drops edges back onto the
    //    stack. The post-order lists referenced tables before referencing ones.
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Open,
        Done,
    }
    let n = sizes.len();
    let mut mark = vec![Mark::New; n];
    let mut post: Vec<usize> = Vec::with_capacity(members.len());
    let mut dag: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &s in members {
        if mark[s] != Mark::New {
            continue;
        }
        // Iterative DFS: (node, next edge index).
        let mut stack: Vec<(usize, usize)> = vec![(s, 0)];
        mark[s] = Mark::Open;
        while let Some(top) = stack.last_mut() {
            let (v, k) = *top;
            if let Some(&w) = out[v].get(k) {
                top.1 += 1;
                match mark[w] {
                    Mark::New => {
                        dag[v].push(w);
                        mark[w] = Mark::Open;
                        stack.push((w, 0));
                    }
                    Mark::Done => dag[v].push(w),
                    Mark::Open => {} // back edge: ignored for layering
                }
            } else {
                mark[v] = Mark::Done;
                post.push(v);
                stack.pop();
            }
        }
    }

    // 2. Longest-path layering: a table sits right of everything it references.
    let mut layer = vec![0usize; n];
    for &v in &post {
        layer[v] = dag[v].iter().map(|&w| layer[w] + 1).max().unwrap_or(0);
    }
    let depth = members.iter().map(|&v| layer[v]).max().unwrap_or(0) + 1;
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); depth];
    for &v in members {
        layers[layer[v]].push(v);
    }

    // 3. Barycentre ordering, alternating left→right and right→left sweeps.
    let mut pos = vec![0.0f32; n];
    let place = |layers: &Vec<Vec<usize>>, pos: &mut Vec<f32>| {
        for l in layers {
            let len = l.len().max(1) as f32;
            for (k, &v) in l.iter().enumerate() {
                pos[v] = (k as f32 + 0.5) / len;
            }
        }
    };
    place(&layers, &mut pos);
    for sweep in 0..opts.sweeps {
        let forward = sweep % 2 == 0;
        let idx: Vec<usize> = if forward {
            (1..depth).collect()
        } else {
            (0..depth.saturating_sub(1)).rev().collect()
        };
        for l in idx {
            let mut keyed: Vec<(f32, usize, usize)> = layers[l]
                .iter()
                .map(|&v| {
                    let ns: Vec<f32> = adj[v]
                        .iter()
                        .filter(|&&w| if forward { layer[w] < l } else { layer[w] > l })
                        .map(|&w| pos[w])
                        .collect();
                    let key = if ns.is_empty() {
                        pos[v]
                    } else {
                        ns.iter().sum::<f32>() / ns.len() as f32
                    };
                    (key, rank[v], v)
                })
                .collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            layers[l] = keyed.into_iter().map(|(_, _, v)| v).collect();
            let len = layers[l].len() as f32;
            for (k, &v) in layers[l].iter().enumerate() {
                pos[v] = (k as f32 + 0.5) / len;
            }
        }
    }

    // 4. Coordinates: layers left to right, cards stacked and centred.
    let heights: Vec<f32> = layers
        .iter()
        .map(|l| {
            l.iter().map(|&v| sizes[v].y).sum::<f32>()
                + opts.v_gap * l.len().saturating_sub(1) as f32
        })
        .collect();
    let tallest = heights.iter().copied().fold(0.0, f32::max);
    let mut x = 0.0f32;
    for (l, cards) in layers.iter().enumerate() {
        let width = cards.iter().map(|&v| sizes[v].x).fold(0.0, f32::max);
        let mut y = top + ((tallest - heights[l]) / 2.0).round();
        for &v in cards {
            rects[v] = Rect::from_min_size(pos2(x, y), sizes[v]);
            y += sizes[v].y + opts.v_gap;
        }
        x += width + opts.h_gap;
    }
    tallest
}

/// Tables without relations: a grid of roughly square shape below `top`.
fn grid(items: &[usize], sizes: &[Vec2], opts: &LayoutOpts, top: f32, rects: &mut [Rect]) {
    if items.is_empty() {
        return;
    }
    let cols = (items.len() as f32).sqrt().ceil().max(1.0) as usize;
    let cell_w = items.iter().map(|&v| sizes[v].x).fold(0.0, f32::max) + opts.h_gap / 2.0;
    let mut y = top;
    for row in items.chunks(cols) {
        let h = row.iter().map(|&v| sizes[v].y).fold(0.0, f32::max);
        for (k, &v) in row.iter().enumerate() {
            rects[v] = Rect::from_min_size(pos2(k as f32 * cell_w, y), sizes[v]);
        }
        y += h + opts.v_gap;
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::fixture::*;
    use super::*;
    use crate::model::TableInfo;

    fn no_overlaps(r: &HashMap<String, Rect>) {
        let v: Vec<(&String, &Rect)> = r.iter().collect();
        for (i, a) in v.iter().enumerate() {
            for b in &v[i + 1..] {
                assert!(!a.1.intersects(*b.1), "{} overlaps {}", a.0, b.0);
            }
        }
    }

    fn chain(names: &[&str], links: &[(usize, usize)]) -> Vec<TableInfo> {
        let mut t: Vec<TableInfo> = names
            .iter()
            .map(|n| {
                table(
                    "s",
                    n,
                    vec![
                        col("id", "integer", false, true),
                        col("ref", "integer", true, false),
                    ],
                    vec![pk(&format!("{n}_pkey"), &["id"])],
                )
            })
            .collect();
        for &(from, to) in links {
            let k = fk(
                &format!("fk{from}_{to}"),
                &["ref"],
                "s",
                names[to],
                &["id"],
                "a",
            );
            t[from].constraints.push(k);
        }
        t
    }

    #[test]
    fn referenced_tables_sit_left_of_referencing_ones() {
        let m = Model::build(&breakfast(), Some("public"));
        let r = layout(&m, &LayoutOpts::default());
        assert!(r["public.menu"].right() < r["public.orders"].left());
        assert!(r["public.orders"].right() < r["public.receipts"].left());
        no_overlaps(&r);
    }

    #[test]
    fn cycles_and_self_references_still_lay_out() {
        // a → b → c → a, plus c → c.
        let m = Model::build(
            &chain(&["a", "b", "c"], &[(0, 1), (1, 2), (2, 0), (2, 2)]),
            None,
        );
        assert_eq!(m.relations.len(), 4);
        let r = layout(&m, &LayoutOpts::default());
        assert_eq!(r.len(), 3);
        assert!(r.values().all(|r| r.is_finite() && r.width() > 0.0));
        no_overlaps(&r);
        // Two of the three sit in different layers (the cycle was broken).
        let xs: std::collections::BTreeSet<i32> = r.values().map(|r| r.left() as i32).collect();
        assert!(xs.len() >= 2);
    }

    #[test]
    fn isolated_tables_go_to_a_grid_below_the_linked_ones() {
        let names = ["a", "b", "x1", "x2", "x3", "x4", "x5"];
        let m = Model::build(&chain(&names, &[(1, 0)]), None);
        let r = layout(&m, &LayoutOpts::default());
        let linked_bottom = r["s.a"].bottom().max(r["s.b"].bottom());
        for n in &names[2..] {
            assert!(r[&format!("s.{n}")].top() > linked_bottom, "{n} not below");
        }
        // 5 lonely tables → 3 per row.
        let first_row = names[2..]
            .iter()
            .filter(|n| r[&format!("s.{n}")].top() == r["s.x1"].top())
            .count();
        assert_eq!(first_row, 3);
        no_overlaps(&r);
    }

    #[test]
    fn output_is_deterministic_whatever_the_input_order() {
        let t = chain(
            &["a", "b", "c", "d", "e"],
            &[(1, 0), (2, 0), (3, 1), (4, 2), (4, 3)],
        );
        let m1 = Model::build(&t, None);
        let mut rev = t.clone();
        rev.reverse();
        let m2 = Model::build(&rev, None);
        let opts = LayoutOpts::default();
        assert_eq!(layout(&m1, &opts), layout(&m1, &opts));
        assert_eq!(layout(&m1, &opts), layout(&m2, &opts));
    }

    #[test]
    fn two_hundred_tables_lay_out_fast() {
        let names: Vec<String> = (0..200).map(|i| format!("t{i:03}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let links: Vec<(usize, usize)> = (1..200)
            .filter(|i| i % 7 != 0)
            .map(|i| (i, (i * 31 + 7) % i))
            .collect();
        let m = Model::build(&chain(&refs, &links), None);
        let t = std::time::Instant::now();
        let r = layout(&m, &LayoutOpts::default());
        assert_eq!(r.len(), 200);
        no_overlaps(&r);
        assert!(t.elapsed().as_millis() < 500, "took {:?}", t.elapsed());
    }
}
