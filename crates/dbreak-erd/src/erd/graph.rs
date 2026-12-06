//! Relationship graph: tables as circles sized by row count, FK edges, laid
//! out by a small force simulation (Fruchterman–Reingold with cooling). The
//! canvas runs a few steps per frame for about a second, then freezes it.

use emath::{Pos2, Vec2, pos2, vec2};

use super::model::Model;

/// Circle radius for a table with `rows` rows (log scale).
pub fn radius(rows: Option<i64>) -> f32 {
    let n = rows.unwrap_or(0).max(0) as f32;
    (12.0 + 7.0 * (n + 1.0).log10()).clamp(12.0, 46.0)
}

pub struct Sim {
    pub pos: Vec<Pos2>,
    edges: Vec<(usize, usize)>,
    radii: Vec<f32>,
    pub step: usize,
    pub steps: usize,
    /// Ideal edge length.
    k: f32,
}

/// Steps per frame for a ~1 s animation at 60 fps.
pub const STEPS_PER_FRAME: usize = 5;

impl Sim {
    pub fn new(m: &Model) -> Self {
        let n = m.tables.len();
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|&i| m.tables[i].qualified());
        // Deterministic start: a spiral in name order.
        let mut pos = vec![Pos2::ZERO; n];
        for (k, &i) in order.iter().enumerate() {
            let a = k as f32 * 2.399_963; // golden angle
            let r = 40.0 * (k as f32 + 1.0).sqrt();
            pos[i] = pos2(r * a.cos(), r * a.sin());
        }
        Self {
            pos,
            edges: m
                .relations
                .iter()
                .filter(|r| r.from != r.to)
                .map(|r| (r.from, r.to))
                .collect(),
            radii: m.tables.iter().map(|t| radius(t.rows)).collect(),
            step: 0,
            steps: STEPS_PER_FRAME * 60,
            k: 130.0,
        }
    }

    pub fn done(&self) -> bool {
        self.step >= self.steps
    }

    pub fn tick(&mut self) {
        for _ in 0..STEPS_PER_FRAME {
            self.advance();
        }
    }

    #[cfg(test)]
    pub fn run_to_end(&mut self) {
        while !self.done() {
            self.advance();
        }
    }

    fn advance(&mut self) {
        if self.done() {
            return;
        }
        let n = self.pos.len();
        let k = self.k;
        let mut disp = vec![Vec2::ZERO; n];
        for i in 0..n {
            for j in i + 1..n {
                let mut d = self.pos[i] - self.pos[j];
                if d.length_sq() < 1e-4 {
                    d = vec2(0.5 + i as f32 * 0.01, 0.3);
                }
                let dist = d.length().max(1.0);
                // Repulsion, plus extra push when the circles would touch.
                let gap = self.radii[i] + self.radii[j] + 24.0;
                let f = k * k / dist + if dist < gap { (gap - dist) * 4.0 } else { 0.0 };
                let v = d / dist * f;
                disp[i] += v;
                disp[j] -= v;
            }
        }
        for &(a, b) in &self.edges {
            let d = self.pos[a] - self.pos[b];
            let dist = d.length().max(1.0);
            let v = d / dist * (dist * dist / k);
            disp[a] -= v;
            disp[b] += v;
        }
        // Gravity keeps separate components on screen.
        let t = 80.0 * (1.0 - self.step as f32 / self.steps as f32) + 1.0;
        for (p, d) in self.pos.iter_mut().zip(disp) {
            let d = d - p.to_vec2() * 0.12;
            let len = d.length();
            if len > 0.0 {
                *p += d / len * len.min(t);
            }
        }
        self.step += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::fixture::breakfast;
    use super::*;

    #[test]
    fn simulation_is_deterministic_and_freezes() {
        let m = Model::build(&breakfast(), None);
        let mut a = Sim::new(&m);
        let mut b = Sim::new(&m);
        a.run_to_end();
        b.run_to_end();
        assert_eq!(a.pos, b.pos);
        assert!(a.done());
        let before = a.pos.clone();
        a.tick();
        assert_eq!(a.pos, before, "frozen after the animation");
    }

    #[test]
    fn linked_tables_end_closer_than_the_lonely_one() {
        let m = Model::build(&breakfast(), Some("public"));
        let mut s = Sim::new(&m);
        s.run_to_end();
        let at = |n: &str| s.pos[m.find(n).unwrap()];
        let linked = at("public.menu").distance(at("public.orders"));
        let lonely = at("public.notes").distance(at("public.orders"));
        assert!(linked < lonely, "{linked} vs {lonely}");
        assert!(s.pos.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
    }

    #[test]
    fn radius_grows_with_rows() {
        assert!(radius(Some(10_000)) > radius(Some(10)));
        assert_eq!(radius(None), 12.0);
    }
}
