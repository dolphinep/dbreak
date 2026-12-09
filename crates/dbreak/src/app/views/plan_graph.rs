//! X6: the plan tab's Tree | Graph | Compare views. The graph is drawn with
//! the egui painter from [`crate::plangraph::layout`] and uses the ERD
//! canvas camera ([`Canvas`]: `zoom_by`, `fit`, `world_to_screen`) for zoom
//! and pan; Compare lines the latest plan up with the one pinned in the
//! console ([`crate::plangraph::diff`]).

use egui::{Align2, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};

use super::*;
use crate::plan::{Plan, PlanNode};
use crate::plangraph::{self, DiffRow, Status};
use crate::ui::canvas::Canvas;
use crate::ui::tokens::{FS_BODY, semibold};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum PlanMode {
    #[default]
    Tree,
    Graph,
    Compare,
}

#[derive(Default)]
pub(super) struct PlanUi {
    pub mode: PlanMode,
    cam: Option<Box<Canvas>>,
    /// The camera has been fitted to the graph once.
    fitted: bool,
}

fn num(v: f64) -> String {
    if v.abs() >= 1_000_000.0 {
        format!("{:.1}M", v / 1_000_000.0)
    } else if v.abs() >= 10_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.2}")
    }
}

/// `cost 300 · rows 1,000 · 3.2 ms` for a node box.
fn summary(n: &PlanNode, costs: bool) -> String {
    let mut parts = Vec::new();
    if costs {
        parts.push(format!("cost {}", num(n.total_cost)));
    }
    match n.actual_rows {
        Some(r) => parts.push(format!("rows {}", num(r))),
        None if costs => parts.push(format!("est {}", num(n.plan_rows))),
        None => {}
    }
    if let Some(ms) = n.actual_ms {
        parts.push(format!("{ms:.2} ms"));
    }
    parts.join(" · ")
}

/// The hover card: every number and extra of the node.
fn details(ui: &mut egui::Ui, n: &PlanNode, share: f64, costs: bool) {
    let c = pal(ui);
    ui.label(RichText::new(n.label()).monospace().color(c.text));
    let mut lines = Vec::new();
    if costs {
        lines.push(format!(
            "cost {:.2} .. {:.2} (own {:.2}, {:.0} % of the query)",
            n.startup_cost,
            n.total_cost,
            n.own_cost(),
            share * 100.0
        ));
        lines.push(format!(
            "estimated rows {} · width {}",
            num(n.plan_rows),
            num(n.plan_width)
        ));
    }
    if let Some(r) = n.actual_rows {
        lines.push(format!("actual rows {}", num(r)));
    }
    if let Some(ms) = n.actual_ms {
        let loops = n.loops.unwrap_or(1.0);
        lines.push(format!("actual time {ms:.3} ms × {} loops", num(loops)));
    }
    if n.full_scan {
        lines.push("reads the whole table".into());
    }
    for (k, v) in &n.extras {
        lines.push(format!("{k}: {v}"));
    }
    for l in lines {
        ui.label(RichText::new(l).size(FS_SMALL).color(c.text_dim));
    }
}

/// The graph view: boxes sized by their share, the hot path drawn thick,
/// hover = details, wheel / pinch = zoom, drag = pan, double-click = fit.
fn graph(ui: &mut egui::Ui, p: &Plan, st: &mut PlanUi) {
    let c = pal(ui);
    let nodes = plangraph::layout(p);
    let hot = plangraph::hot_path(p);
    let flat = p.root.flatten();
    let (w, h) = plangraph::extent(&nodes);
    let bounds = Rect::from_min_size(Pos2::ZERO, vec2(w, h)).expand(24.0);
    let (rect, bg) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let cam = st.cam.get_or_insert_with(Box::default);
    cam.set_view(rect);
    if !st.fitted || bg.double_clicked() {
        cam.fit(bounds);
        st.fitted = true;
    }
    if ui.rect_contains_pointer(rect) {
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let (zoom, scroll) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta()));
        if zoom != 1.0 {
            cam.zoom_by(zoom, pointer);
        } else if scroll != Vec2::ZERO {
            cam.pan += scroll;
        }
    }
    if bg.dragged() {
        cam.pan += bg.drag_delta();
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, c.bg);
    let z = cam.zoom;
    let to = |x: f32, y: f32| cam.world_to_screen(pos2(x, y));
    let on_hot = |i: usize| hot.contains(&i);
    // Edges first: parent right middle → child left middle (elbow).
    for n in &nodes {
        let Some(pi) = n.parent else { continue };
        let pa = &nodes[pi];
        let a = to(pa.x + pa.w, pa.y + pa.h / 2.0);
        let b = to(n.x, n.y + n.h / 2.0);
        let mid = (a.x + b.x) / 2.0;
        let hotline = on_hot(pi) && on_hot(n.index);
        let stroke = if hotline {
            Stroke::new(3.0 * z.max(0.5), c.danger)
        } else {
            Stroke::new(1.2, c.border_strong)
        };
        painter.line(vec![a, pos2(mid, a.y), pos2(mid, b.y), b], stroke);
    }
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let mut hovered = None;
    for n in &nodes {
        let r = Rect::from_min_max(to(n.x, n.y), to(n.x + n.w, n.y + n.h));
        if !r.intersects(rect) {
            continue;
        }
        let node = flat[n.index].1;
        let hot_node = on_hot(n.index);
        let is_hover = pointer.is_some_and(|q| r.contains(q)) && bg.hovered();
        if is_hover {
            hovered = Some(n.index);
        }
        let radius = (6.0 * z).clamp(2.0, 8.0);
        painter.rect_filled(r, radius, if is_hover { c.surface2 } else { c.surface });
        let border = if hot_node {
            Stroke::new(2.0, c.danger)
        } else if node.full_scan {
            Stroke::new(1.5, c.yolk)
        } else {
            Stroke::new(1.0, c.border)
        };
        painter.rect_stroke(r, radius, border, StrokeKind::Inside);
        // Share bar along the bottom edge.
        let bar_h = (4.0 * z).max(2.0);
        let bar = Rect::from_min_size(
            pos2(r.left(), r.bottom() - bar_h),
            vec2(r.width() * n.share as f32, bar_h),
        );
        let bar_col = if n.share > 0.5 {
            c.danger
        } else if n.share > 0.2 {
            c.yolk
        } else {
            c.accent
        };
        painter.rect_filled(bar, 0.0, bar_col);
        if z >= 0.35 {
            let (fs, fs_small) = node_font_pts(z);
            let room = r.width() - 16.0 * z;
            let clip = |s: String, per_char: f32| -> String {
                let max_chars = (room / (fs * per_char)).max(4.0) as usize;
                if s.chars().count() > max_chars {
                    let mut t: String = s.chars().take(max_chars.saturating_sub(1)).collect();
                    t.push('…');
                    t
                } else {
                    s
                }
            };
            painter.text(
                pos2(r.left() + 8.0 * z, r.top() + 8.0 * z),
                Align2::LEFT_TOP,
                clip(node.label(), 0.62),
                FontId::monospace(fs),
                if node.full_scan { c.yolk_text } else { c.text },
            );
            let mut line = summary(node, p.costs);
            if n.share > 0.0 {
                line.push_str(&format!(" · {:.0} %", n.share * 100.0));
            }
            painter.text(
                pos2(r.left() + 8.0 * z, r.top() + 8.0 * z + fs * 1.45),
                Align2::LEFT_TOP,
                clip(line, 0.46),
                FontId::proportional(fs_small),
                c.text_dim,
            );
        }
    }
    // Legend + zoom in the corner.
    painter.text(
        rect.left_bottom() + vec2(S2, -S2),
        Align2::LEFT_BOTTOM,
        format!(
            "{:.0} %  ·  red = hot path ({})  ·  bar = share of {}  ·  double-click = fit",
            z * 100.0,
            if plangraph::timed(p) { "time" } else { "cost" },
            if plangraph::timed(p) { "time" } else { "cost" },
        ),
        FontId::proportional(FS_SMALL),
        c.text_faint,
    );
    if let Some(i) = hovered {
        let share = nodes[i].share;
        bg.on_hover_ui_at_pointer(|ui| details(ui, flat[i].1, share, p.costs));
    }
}

/// Colour + text of a change: lower is better for cost / time; rows only
/// say "different".
fn delta(ui: &egui::Ui, a: Option<f64>, b: Option<f64>, lower_better: bool) -> RichText {
    let c = pal(ui);
    let Some(d) = plangraph::change(a, b) else {
        return RichText::new("");
    };
    let text = if d.is_infinite() {
        "new".to_owned()
    } else {
        format!("{:+.0} %", d * 100.0)
    };
    let col = if d.abs() < 0.05 {
        c.text_faint
    } else if !lower_better {
        c.yolk_text
    } else if d < 0.0 {
        c.success
    } else {
        c.danger
    };
    RichText::new(text).size(FS_SMALL).color(col)
}

fn compare(ui: &mut egui::Ui, pinned: &(String, Plan), latest: &Plan) {
    let c = pal(ui);
    let rows = plangraph::diff(&pinned.1, latest);
    let cost = |r: &DiffRow, b: bool| if b { r.b } else { r.a }.and_then(|n| n.cost);
    let rws = |r: &DiffRow, b: bool| if b { r.b } else { r.a }.map(|n| n.rows);
    let ms = |r: &DiffRow, b: bool| if b { r.b } else { r.a }.and_then(|n| n.ms);
    let changed = rows.iter().filter(|r| r.status != Status::Same).count();
    ui.label(
        RichText::new(format!(
            "{} node(s), {changed} changed / added / removed · pinned → latest {}",
            rows.len(),
            match plangraph::change(pinned.1.execution_ms, latest.execution_ms) {
                Some(d) if d.is_finite() => format!(
                    "{:.2} ms → {:.2} ms ({:+.0} %)",
                    pinned.1.execution_ms.unwrap_or(0.0),
                    latest.execution_ms.unwrap_or(0.0),
                    d * 100.0
                ),
                _ => format!(
                    "cost {:.2} → {:.2}",
                    pinned.1.root.total_cost, latest.root.total_cost
                ),
            }
        ))
        .size(FS_SMALL)
        .color(c.text_dim),
    );
    ui.add_space(S2);
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("plan-compare")
                .striped(true)
                .spacing(vec2(S2 * 1.5, 4.0))
                .min_col_width(40.0)
                .show(ui, |ui| {
                    for h in [
                        "pinned plan",
                        "cost",
                        "rows",
                        "time",
                        "latest plan",
                        "cost",
                        "rows",
                        "time",
                    ] {
                        ui.label(
                            RichText::new(h)
                                .family(semibold())
                                .size(FS_SMALL)
                                .color(c.text_dim),
                        );
                    }
                    ui.end_row();
                    let opt = |v: Option<f64>, ms: bool| match v {
                        Some(x) if ms => format!("{x:.2} ms"),
                        Some(x) => num(x),
                        None => String::new(),
                    };
                    for r in &rows {
                        let indent = "  ".repeat(r.depth);
                        let (ca, cb) = match r.status {
                            Status::Same => (c.text, c.text),
                            Status::Changed => (c.yolk_text, c.yolk_text),
                            Status::OnlyA => (c.danger, c.text_faint),
                            Status::OnlyB => (c.text_faint, c.success),
                        };
                        let label = |l: &Option<String>, col| {
                            RichText::new(match l {
                                Some(l) => format!("{indent}{l}"),
                                None => format!("{indent}—"),
                            })
                            .monospace()
                            .size(FS_SMALL)
                            .color(col)
                        };
                        ui.label(label(&r.label_a, ca));
                        let small = |t: String| RichText::new(t).size(FS_SMALL);
                        ui.label(small(opt(cost(r, false), false)));
                        ui.label(small(opt(rws(r, false), false)));
                        ui.label(small(opt(ms(r, false), true)));
                        ui.label(label(&r.label_b, cb));
                        // Value and its change in one cell.
                        let cell = |ui: &mut egui::Ui, v: String, d: RichText| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(v).size(FS_SMALL));
                                ui.label(d);
                            });
                        };
                        let d = delta(ui, cost(r, false), cost(r, true), true);
                        cell(ui, opt(cost(r, true), false), d);
                        let d = delta(ui, rws(r, false), rws(r, true), false);
                        cell(ui, opt(rws(r, true), false), d);
                        let d = delta(ui, ms(r, false), ms(r, true), true);
                        cell(ui, opt(ms(r, true), true), d);
                        ui.end_row();
                    }
                });
        });
}

impl DBreakApp {
    /// The plan tab of result `active` of the active console.
    pub(super) fn plan_tab(&mut self, ui: &mut egui::Ui, active: usize) {
        let ci = self.active;
        let mut explain = false;
        let mut pin = false;
        let mut suggest = false;
        let mut advice_act = None;
        let advice = self.index_advice.take();
        // Out of the console while the tab is borrowed; put back below.
        let pinned = self.consoles[ci].pinned_plan.take();
        let pinned_title = pinned.as_ref().map(|p| p.0.clone());
        {
            let t = &mut self.consoles[ci].tabs[active];
            let can_graph = t.plan.as_ref().is_some_and(plangraph::drawable);
            if !can_graph && t.plan_ui.mode == PlanMode::Graph {
                t.plan_ui.mode = PlanMode::Tree;
            }
            egui::Frame::new()
                .inner_margin(Margin::same(S2 as i8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        w::segmented(
                            ui,
                            &mut t.plan_ui.mode,
                            &[
                                (
                                    PlanMode::Tree,
                                    "Tree",
                                    true,
                                    "the plan as an indented table",
                                ),
                                (
                                    PlanMode::Graph,
                                    "Graph",
                                    can_graph,
                                    if can_graph {
                                        "boxes sized by cost or time, hot path in red"
                                    } else {
                                        "this engine's plan has no costs: tree only"
                                    },
                                ),
                                (
                                    PlanMode::Compare,
                                    "Compare",
                                    pinned_title.is_some(),
                                    if pinned_title.is_some() {
                                        "this plan next to the pinned one"
                                    } else {
                                        "pin a plan first, then run again"
                                    },
                                ),
                            ],
                        );
                        if ui
                            .small_button(format!("{}  Pin plan", icon::PUSH_PIN))
                            .on_hover_text("keep this plan to compare the next run with")
                            .clicked()
                        {
                            pin = true;
                        }
                        if ui
                            .small_button(format!("{}  Explain plan", icon::SPARKLE))
                            .on_hover_text("ask the assistant where the time goes")
                            .clicked()
                        {
                            explain = true;
                        }
                        if ui
                            .small_button(format!("{}  Suggest indexes", icon::LIGHTNING))
                            .on_hover_text(
                                "ask the assistant for indexes this plan needs (strict JSON, checked against the existing indexes; nothing runs)",
                            )
                            .clicked()
                        {
                            suggest = true;
                        }
                        if let Some(title) = &pinned_title {
                            ui.label(
                                RichText::new(format!("pinned: {title}"))
                                    .size(FS_SMALL)
                                    .color(pal(ui).text_faint),
                            );
                        }
                    });
                    ui.add_space(S1);
                    if let Some(a) = advice.as_ref().filter(|a| a.tab_uid == t.uid) {
                        advice_act = index_advice::cards(ui, a);
                        ui.add_space(S1);
                    }
                    match t.plan_ui.mode {
                        PlanMode::Tree => plan_view(ui, t, false),
                        PlanMode::Graph => {
                            let Some(p) = &t.plan else { return };
                            graph(ui, p, &mut t.plan_ui);
                        }
                        PlanMode::Compare => {
                            if let (Some(pp), Some(p)) = (&pinned, &t.plan) {
                                compare(ui, pp, p);
                            }
                        }
                    }
                });
        }
        self.consoles[ci].pinned_plan = pinned;
        self.index_advice = advice;
        if let Some(a) = advice_act {
            self.index_advice_act(a);
        }
        if suggest {
            self.suggest_indexes(active);
        }
        if pin {
            let t = &self.consoles[ci].tabs[active];
            if let Some(p) = &t.plan {
                self.consoles[ci].pinned_plan = Some((t.title.clone(), p.clone()));
                self.notify(
                    ToastKind::Info,
                    "Plan pinned: run the query again, then Compare",
                );
            }
        }
        if explain {
            self.ask(Ask::ExplainPlan);
        }
    }
}

/// Text sizes of a plan node at zoom `z` (label, summary line), in whole
/// points: a zoom gesture must not build a glyph set per fractional size
/// (egui's font atlas grows with each).
fn node_font_pts(z: f32) -> (f32, f32) {
    let fs = crate::ui::canvas::zoom_pt(FS_BODY, z).clamp(8.0, 22.0);
    (fs, (fs * 0.85).round())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_node_text_sizes_are_whole_points() {
        for i in 0..=300 {
            let z = 0.35 + i as f32 * 0.0123;
            let (a, b) = node_font_pts(z);
            assert_eq!((a.fract(), b.fract()), (0.0, 0.0), "at {z}");
        }
    }
}
