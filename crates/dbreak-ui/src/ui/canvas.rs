//! The diagram / graph canvas on the egui painter: pan (drag the background,
//! scroll), zoom to the cursor (ctrl+scroll, pinch, 10 %–400 %), drag cards,
//! click / shift-click selection, Liam-style "highlight related" (the
//! selection and its neighbours stay bright, the rest dims), edge tooltips,
//! a minimap. Geometry comes from [`crate::erd::geom`] so exports match.

use std::collections::{BTreeMap, BTreeSet};

use egui::epaint::CubicBezierShape;
use egui::{
    Align2, Color32, CornerRadius, FontFamily, FontId, Key, Painter, Pos2, Rect, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};

use crate::erd::design::End;
use crate::erd::extras::{Extra, Extras, NodeKind};
use crate::erd::geom::{self, Edge, Shown};
use crate::erd::graph;
use crate::erd::model::Model;
use crate::ui::tokens::{Palette, pal, semibold};
use crate::ui::widgets::icon;

pub const MIN_ZOOM: f32 = 0.1;
pub const MAX_ZOOM: f32 = 4.0;

/// Font size for text drawn at canvas zoom `z`, snapped to whole points.
/// egui rasterises a glyph set per distinct pixel size and a pinch zoom
/// passes through hundreds of sizes; snapping keeps the font atlas small
/// (see `MAX_TEXTURE_SIDE` in the app) and the step is not visible.
pub fn zoom_pt(pt: f32, z: f32) -> f32 {
    (pt * z).round().max(1.0)
}

/// Text size of a relation chip `chip_h` tall (the chip follows the zoom),
/// in whole points like [`zoom_pt`].
fn chip_font_pt(chip_h: f32) -> f32 {
    (chip_h * 0.62).clamp(9.0, 15.0).round()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    #[default]
    Diagram,
    Graph,
}

/// What the canvas did this frame.
#[derive(Default)]
pub struct Output {
    /// A card / node was dragged (positions changed).
    pub moved: bool,
    /// Drag finished: a good moment to save positions.
    pub drag_stopped: bool,
    pub double_clicked: Option<usize>,
    /// A table whose context menu is opening or open (call `context_menu`).
    pub context: Option<(usize, egui::Response)>,
    pub selection_changed: bool,
    /// The background was clicked here (world point).
    pub bg_clicked: Option<Pos2>,
    /// W3a: a relation (index into `m.relations`) was clicked: its line
    /// or (X3) its chip, in Design mode and in the read-only diagram.
    pub edge_clicked: Option<usize>,
    /// W3a: a column port was dragged onto another column:
    /// (table, column) → (table, column), indices into the model.
    pub link: Option<((usize, usize), (usize, usize))>,
    /// X3: an end of the selected line was dragged onto a column:
    /// (relation, end, (table, column)).
    pub retarget: Option<(usize, End, (usize, usize))>,
    /// X3: a port or line-end drag was dropped on a card header (`table`)
    /// or on empty canvas (`None`): pick the target from a list at `at`.
    pub drop_pick: Option<(Drag, Option<usize>, Pos2)>,
    /// X4: a group (by its label strip) or a note / enum node was dragged
    /// by this world delta.
    pub extra_drag: Option<(Extra, Vec2)>,
    /// X4: a group label / node was clicked.
    pub extra_clicked: Option<Extra>,
}

/// X5: how the migration timeline marks a table or column for one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Added,
    Changed,
}

/// X5: what the current migration step did, drawn on the cards: added =
/// success colour, changed = yolk, dropped tables = dashed ghosts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marks {
    /// By table index of the model.
    pub tables: BTreeMap<usize, Mark>,
    /// (table index, column name).
    pub cols: BTreeMap<(usize, String), Mark>,
    /// Dropped tables: world rect + name.
    pub ghosts: Vec<(Rect, String)>,
}

/// X3: what a drag that needs a target was dragging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drag {
    /// A column port: (table, column).
    Link(usize, usize),
    /// An end of a relation line.
    End(usize, End),
}

pub struct Canvas {
    /// screen = view.min + pan + world × zoom
    pub pan: Vec2,
    pub zoom: f32,
    pub selected: BTreeSet<usize>,
    /// Fit the content on the next frame (needs the canvas rect).
    pub fit_pending: bool,
    last_rect: Rect,
    hovered: Option<usize>,
    /// The view is a fit the user has not moved: refit when the canvas resizes.
    auto_fit: bool,
    /// W3a Design mode: column ports (drag one onto a column = new FK) and
    /// clickable relations.
    pub design: bool,
    /// W3a: the relation drawn as selected.
    pub edge_selected: Option<usize>,
    /// Port drag in progress: (table, column).
    link: Option<(usize, usize)>,
    /// X3: line-end drag in progress (relation, end).
    end_drag: Option<(usize, End)>,
    /// X3: relation chips on the lines (always on in Design mode).
    pub chips: bool,
    /// X3: a popover is open over the canvas: Esc is its, not ours.
    pub popover: bool,
    /// X3: the table clicked first (shift-clicks add after it): `R` makes
    /// it the child of the new relation.
    pub anchor: Option<usize>,
    /// X3: highlighted path between two tables (relation indices).
    pub path: Vec<usize>,
    /// X3 present mode: no minimap, bigger labels.
    pub present: bool,
    /// X4: groups, notes, enum nodes (Design mode).
    pub extras: Extras,
    pub extra_selected: Option<Extra>,
    /// X5: migration timeline highlights.
    pub marks: Marks,
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            pan: Vec2::ZERO,
            zoom: 1.0,
            selected: BTreeSet::new(),
            fit_pending: true,
            last_rect: Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)),
            hovered: None,
            auto_fit: false,
            design: false,
            edge_selected: None,
            link: None,
            end_drag: None,
            chips: true,
            popover: false,
            anchor: None,
            path: Vec::new(),
            present: false,
            extras: Extras::default(),
            extra_selected: None,
            marks: Marks::default(),
        }
    }
}

/// What the canvas's painter helpers draw from in one frame (the diagram,
/// graph, ports, chips and minimap share it instead of long argument lists).
#[derive(Clone, Copy)]
struct Scene<'a> {
    painter: &'a Painter,
    p: &'a Palette,
    m: &'a Model,
    shown: Shown,
    /// Card rects (diagram), indexed like `m.tables`.
    rects: &'a [Rect],
    /// Circle centres (graph), indexed like `m.tables`.
    centers: &'a [Pos2],
    edges: &'a [Option<Edge>],
    /// Selected (or hovered) tables.
    focus: &'a BTreeSet<usize>,
    /// Is table `i` lit (in focus or next to it)?
    lit: &'a dyn Fn(usize) -> bool,
    hovered: Option<usize>,
    pointer: Option<Pos2>,
}

/// How a relation chip is drawn.
#[derive(Clone, Copy)]
struct ChipLook {
    /// The relation is the selected one.
    picked: bool,
    /// Highlighted (hovered or on a lit path).
    hl: bool,
    /// Dimmed (outside the focus).
    dim: bool,
}

/// Screen distance of the background dots: 24 world units, doubled while
/// they would be closer than 20 px (a zoomed-out canvas drew tens of
/// thousands of them per frame).
fn dot_step(zoom: f32) -> Option<f32> {
    let mut step = 24.0 * zoom;
    if !step.is_finite() || step <= 0.0 {
        return None;
    }
    while step < 20.0 {
        step *= 2.0;
    }
    Some(step)
}

impl Canvas {
    /// World point → screen point (for popovers pinned to the diagram).
    pub fn world_to_screen(&self, p: Pos2) -> Pos2 {
        self.to_screen(p)
    }

    /// X6: use the camera without [`Canvas::show`] (the plan graph): the
    /// rect the world is drawn into this frame.
    pub fn set_view(&mut self, rect: Rect) {
        self.last_rect = rect;
    }

    /// The canvas rect of the last frame.
    pub fn view_rect(&self) -> Rect {
        self.last_rect
    }

    fn to_screen(&self, p: Pos2) -> Pos2 {
        self.last_rect.min + self.pan + p.to_vec2() * self.zoom
    }

    fn rect_to_screen(&self, r: Rect) -> Rect {
        Rect::from_min_max(self.to_screen(r.min), self.to_screen(r.max))
    }

    fn to_world(&self, p: Pos2) -> Pos2 {
        ((p - self.last_rect.min - self.pan) / self.zoom).to_pos2()
    }

    /// Zoom by `factor`, keeping the world point under `around` (screen) still.
    pub fn zoom_by(&mut self, factor: f32, around: Option<Pos2>) {
        self.auto_fit = false;
        let at = around.unwrap_or(self.last_rect.center());
        let world = self.to_world(at);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.pan = at - self.last_rect.min - world.to_vec2() * self.zoom;
    }

    /// 100 %, keeping the view centre.
    pub fn reset_zoom(&mut self) {
        let f = 1.0 / self.zoom;
        self.zoom_by(f, None);
    }

    pub fn fit(&mut self, bounds: Rect) {
        let r = self.last_rect.shrink(16.0);
        if bounds.width() <= 0.0 || r.width() <= 0.0 {
            return;
        }
        self.zoom = (r.width() / bounds.width())
            .min(r.height() / bounds.height())
            .clamp(MIN_ZOOM, 1.25);
        self.pan = r.center() - self.last_rect.min - bounds.center().to_vec2() * self.zoom;
        self.auto_fit = true;
    }

    /// Bring a world point to the middle of the view.
    pub fn center_on(&mut self, world: Pos2) {
        self.auto_fit = false;
        self.pan = self.last_rect.center() - self.last_rect.min - world.to_vec2() * self.zoom;
    }

    /// X3: move the camera a step towards `center` / `zoom` (world); true
    /// while still moving (call every frame, repaint until false).
    pub fn glide_to(&mut self, center: Pos2, zoom: f32) -> bool {
        let now = self.to_world(self.last_rect.center());
        let k = 0.2;
        let c = now + (center - now) * k;
        let z = self.zoom + (zoom - self.zoom) * k;
        let done = (center - now).length() * self.zoom < 0.5 && (zoom - self.zoom).abs() < 0.002;
        let (c, z) = if done { (center, zoom) } else { (c, z) };
        self.zoom = z.clamp(MIN_ZOOM, MAX_ZOOM);
        self.center_on(c);
        !done
    }

    /// The model may have changed since the last frame (undo, a refresh, a
    /// timeline step): drop indices it no longer has.
    fn forget_missing(&mut self, m: &Model) {
        let (tables, relations) = (m.tables.len(), m.relations.len());
        self.selected.retain(|&i| i < tables);
        self.hovered = self.hovered.filter(|&i| i < tables);
        self.anchor = self.anchor.filter(|&i| i < tables);
        self.link = self
            .link
            .filter(|&(t, c)| m.tables.get(t).is_some_and(|t| c < t.columns.len()));
        self.edge_selected = self.edge_selected.filter(|&i| i < relations);
        self.end_drag = self.end_drag.filter(|&(i, _)| i < relations);
        self.path.retain(|&i| i < relations);
    }

    /// The selection, or the hovered table when nothing is selected.
    fn focus(&self) -> BTreeSet<usize> {
        if self.selected.is_empty() {
            self.hovered.into_iter().collect()
        } else {
            self.selected.clone()
        }
    }

    /// Draw and handle input. `rects` (diagram) and `centers` (graph) are
    /// indexed like `m.tables` and are moved by dragging.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        m: &Model,
        mode: Mode,
        shown: Shown,
        rects: &mut [Rect],
        centers: &mut [Pos2],
    ) -> Output {
        let p = pal(ui);
        let mut out = Output::default();
        self.forget_missing(m);
        let (rect, bg) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        if self.auto_fit && (rect.size() - self.last_rect.size()).length() > 1.0 {
            self.fit_pending = true;
        }
        self.last_rect = rect;
        let world_bounds = match mode {
            Mode::Diagram => geom::bounds(
                rects
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !m.tables[*i].hidden)
                    .map(|(_, r)| *r)
                    .chain(self.extras.bounds()),
                24.0,
            ),
            Mode::Graph => geom::bounds(
                m.tables.iter().zip(centers.iter()).map(|(t, c)| {
                    Rect::from_center_size(*c, Vec2::splat(graph::radius(t.rows) * 2.0 + 40.0))
                }),
                24.0,
            ),
        };
        if self.fit_pending && !m.tables.is_empty() {
            self.fit(world_bounds);
            self.fit_pending = false;
        }

        // ---- input: zoom, pan, keys
        let pointer = ui.input(|i| i.pointer.hover_pos());
        if bg.hovered() || ui.rect_contains_pointer(rect) {
            let (zoom, scroll) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta()));
            if zoom != 1.0 {
                self.zoom_by(zoom, pointer);
            } else if scroll != Vec2::ZERO {
                self.pan += scroll;
                self.auto_fit = false;
            }
            let typing = ui.ctx().memory(|mem| mem.focused().is_some());
            if !typing {
                let km = crate::keymap::of(ui.ctx());
                let (f, plus, minus, esc) = ui.input(|i| {
                    (
                        km.pressed(i, crate::keymap::Cmd::ErdFit),
                        km.pressed(i, crate::keymap::Cmd::ErdZoomIn),
                        km.pressed(i, crate::keymap::Cmd::ErdZoomOut),
                        i.key_pressed(Key::Escape),
                    )
                });
                if f {
                    // X3: F fits the selection when there is one.
                    let sel = geom::bounds(
                        self.selected
                            .iter()
                            .filter(|&&i| i < rects.len() && mode == Mode::Diagram)
                            .map(|&i| rects[i]),
                        40.0,
                    );
                    if self.selected.is_empty() || mode != Mode::Diagram {
                        self.fit(world_bounds);
                    } else {
                        self.fit(sel);
                    }
                }
                if plus {
                    self.zoom_by(1.25, None);
                }
                if minus {
                    self.zoom_by(0.8, None);
                }
                if esc && !self.popover && !self.selected.is_empty() {
                    self.selected.clear();
                    out.selection_changed = true;
                }
            }
        }
        if bg.dragged() {
            self.pan += bg.drag_delta();
            self.auto_fit = false;
        }

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, p.bg);
        self.dots(&painter, rect, p);
        if mode == Mode::Diagram {
            self.paint_groups(&painter, p);
        }

        // ---- X4: group label strips (under the cards in the hit test)
        if mode == Mode::Diagram {
            for (gi, g) in self.extras.groups.iter().enumerate() {
                let h = self.rect_to_screen(g.handle());
                if !h.intersects(rect) {
                    continue;
                }
                let r = ui.interact(
                    h,
                    ui.scope_id().with(("erd_group", gi)),
                    Sense::click_and_drag(),
                );
                if r.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
                if r.dragged() {
                    out.extra_drag = Some((Extra::Group(gi), r.drag_delta() / self.zoom));
                }
                if r.drag_stopped() {
                    out.drag_stopped = true;
                }
                if r.clicked() {
                    out.extra_clicked = Some(Extra::Group(gi));
                }
            }
        }

        // ---- items (interaction first, so highlight reacts this frame)
        let mut hovered = None;
        let n = m.tables.len();
        let shift = ui.input(|i| i.modifiers.shift);
        let mut clicked_item = false;
        for i in 0..n {
            if m.tables[i].hidden {
                continue;
            }
            let item = match mode {
                Mode::Diagram => self.rect_to_screen(rects[i]),
                Mode::Graph => Rect::from_center_size(
                    self.to_screen(centers[i]),
                    Vec2::splat(graph::radius(m.tables[i].rows) * 2.0 * self.zoom),
                ),
            };
            if !item.intersects(rect) {
                continue;
            }
            let r = ui.interact(
                item,
                ui.scope_id().with(("erd_item", i)),
                Sense::click_and_drag(),
            );
            if r.hovered() {
                hovered = Some(i);
            }
            if r.dragged() {
                let d = r.drag_delta() / self.zoom;
                let group: Vec<usize> = if self.selected.contains(&i) {
                    self.selected.iter().copied().collect()
                } else {
                    vec![i]
                };
                for j in group {
                    match mode {
                        Mode::Diagram => rects[j] = rects[j].translate(d),
                        Mode::Graph => centers[j] += d,
                    }
                }
                out.moved = true;
            }
            if r.drag_stopped() {
                out.drag_stopped = true;
            }
            if r.clicked() {
                clicked_item = true;
                if shift {
                    if !self.selected.remove(&i) {
                        self.selected.insert(i);
                    }
                    if self.anchor.is_none_or(|a| !self.selected.contains(&a)) {
                        self.anchor = self.selected.iter().next().copied();
                    }
                } else {
                    self.selected = BTreeSet::from([i]);
                    self.anchor = Some(i);
                }
                out.selection_changed = true;
            }
            if r.double_clicked() {
                out.double_clicked = Some(i);
            }
            if r.secondary_clicked() && !self.selected.contains(&i) {
                self.selected = BTreeSet::from([i]);
                out.selection_changed = true;
            }
            // Handed out every frame while its menu is open, so it stays open.
            if r.secondary_clicked() || r.context_menu_opened() {
                out.context = Some((i, r));
            }
        }
        self.hovered = hovered;
        // X4: notes and enum nodes (over the cards in the hit test).
        if mode == Mode::Diagram {
            for (ni, n) in self.extras.nodes.iter().enumerate() {
                let sr = self.rect_to_screen(n.rect);
                if !sr.intersects(rect) {
                    continue;
                }
                let r = ui.interact(
                    sr,
                    ui.scope_id().with(("erd_node", ni)),
                    Sense::click_and_drag(),
                );
                if r.dragged() {
                    out.extra_drag = Some((Extra::Node(ni), r.drag_delta() / self.zoom));
                }
                if r.drag_stopped() {
                    out.drag_stopped = true;
                }
                if r.clicked() {
                    out.extra_clicked = Some(Extra::Node(ni));
                    clicked_item = true;
                }
            }
        }
        // W3a: column ports, registered after the cards so they win the hit test.
        let mut port_hover: Option<Pos2> = None;
        if self.design && mode == Mode::Diagram && self.zoom >= 0.28 {
            for i in 0..n {
                let card = self.rect_to_screen(rects[i]);
                if m.tables[i].hidden || !card.intersects(rect) {
                    continue;
                }
                for (k, &ci) in geom::visible(&m.tables[i], shown).iter().enumerate() {
                    let row = self.rect_to_screen(geom::row_rect(rects[i], k));
                    for (side, at) in [(0, row.left_center()), (1, row.right_center())] {
                        let pr = Rect::from_center_size(at, Vec2::splat(12.0));
                        let r = ui.interact(
                            pr,
                            ui.scope_id().with(("erd_port", i, ci, side)),
                            Sense::drag(),
                        );
                        if r.hovered() {
                            port_hover = Some(at);
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                        }
                        if r.drag_started() {
                            self.link = Some((i, ci));
                        }
                        if r.drag_stopped()
                            && let Some((fi, fc)) = self.link.take()
                            && let Some(q) = pointer
                        {
                            let w = self.to_world(q);
                            match row_at(m, rects, shown, w) {
                                Some(to) if to != (fi, fc) => out.link = Some(((fi, fc), to)),
                                Some(_) => {}
                                None => {
                                    let card = card_at(m, rects, w);
                                    if card != Some(fi) {
                                        out.drop_pick = Some((Drag::Link(fi, fc), card, q));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if self.link.is_some() && !ui.input(|i| i.pointer.any_down()) {
                self.link = None;
            }
        }
        // X3: line geometry, relation chips and the selected line's end
        // handles, registered after cards and ports so they win.
        let edges: Vec<Option<Edge>> = if mode == Mode::Diagram {
            m.relations
                .iter()
                .map(|r| (!r.hidden).then(|| geom::edge(m, r, rects, shown)))
                .collect()
        } else {
            Vec::new()
        };
        let mut chip_hover: Option<usize> = None;
        if mode == Mode::Diagram && (self.chips || self.design) {
            for (k, e) in edges.iter().enumerate() {
                let Some(e) = e else { continue };
                let cr = Rect::from_center_size(
                    self.to_screen(geom::chip_center(e)),
                    geom::chip_size(self.zoom),
                );
                if !cr.intersects(rect) {
                    continue;
                }
                let r = ui.interact(cr, ui.scope_id().with(("erd_chip", k)), Sense::click());
                if r.hovered() {
                    chip_hover = Some(k);
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if r.clicked() {
                    out.edge_clicked = Some(k);
                }
                if r.hovered() && !self.popover {
                    r.on_hover_text(if self.design {
                        "click to edit · drag the ends of a selected line to re-attach"
                    } else {
                        "click for details"
                    });
                }
            }
        }
        let mut handle_hover: Option<Pos2> = None;
        if self.design
            && mode == Mode::Diagram
            && let Some(k) = self.edge_selected
            && let Some(Some(e)) = edges.get(k)
            && m.relations[k].fk_id.is_some()
        {
            for (end, at) in [
                (End::Child, handle_at(e, true)),
                (End::Parent, handle_at(e, false)),
            ] {
                let hs = self.to_screen(at);
                let r = ui.interact(
                    Rect::from_center_size(hs, Vec2::splat(16.0)),
                    ui.scope_id().with(("erd_end", k, end == End::Child)),
                    Sense::drag(),
                );
                if r.hovered() {
                    handle_hover = Some(hs);
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
                if r.drag_started() {
                    self.end_drag = Some((k, end));
                }
                if r.drag_stopped()
                    && let Some((ek, eend)) = self.end_drag.take()
                    && let Some(q) = pointer
                {
                    let w = self.to_world(q);
                    match row_at(m, rects, shown, w) {
                        Some(to) => out.retarget = Some((ek, eend, to)),
                        None => {
                            out.drop_pick = Some((Drag::End(ek, eend), card_at(m, rects, w), q))
                        }
                    }
                }
            }
        }
        if self.end_drag.is_some() && !ui.input(|i| i.pointer.any_down()) {
            self.end_drag = None;
        }
        if bg.clicked() {
            out.bg_clicked = pointer.map(|q| self.to_world(q));
        }
        if bg.clicked() && !clicked_item && !shift && !self.selected.is_empty() {
            self.selected.clear();
            out.selection_changed = true;
        }

        let focus = self.focus();
        let active: BTreeSet<usize> = focus
            .iter()
            .flat_map(|&i| m.neighbours(i).into_iter().chain([i]))
            .chain(
                self.path
                    .iter()
                    .filter_map(|&k| m.relations.get(k))
                    .flat_map(|r| [r.from, r.to]),
            )
            .collect();
        let lit = |i: usize| focus.is_empty() || active.contains(&i);
        let scene = Scene {
            painter: &painter,
            p,
            m,
            shown,
            rects,
            centers,
            edges: &edges,
            focus: &focus,
            lit: &lit,
            hovered,
            pointer,
        };

        match mode {
            Mode::Diagram => {
                let blocked = hovered.is_some() || chip_hover.is_some() || port_hover.is_some();
                let (tip, edge) = self.diagram(&scene, blocked, chip_hover);
                if edge.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if bg.clicked() && edge.is_some() {
                    out.edge_clicked = edge;
                }
                if self.design {
                    self.draw_ports(&scene, port_hover);
                    if let Some(h) = handle_hover {
                        painter.circle(h, 7.0, p.surface, Stroke::new(2.0, p.yolk));
                    }
                }
                if let Some(t) = tip
                    && !self.popover
                {
                    bg.on_hover_text_at_pointer(t);
                }
            }
            Mode::Graph => self.graph(ui, &scene),
        }
        if mode == Mode::Diagram {
            self.paint_nodes(&painter, rects, p);
        }
        self.minimap(ui, &scene, rect, mode, world_bounds);
        out
    }

    /// X4: group regions behind the cards.
    fn paint_groups(&self, painter: &Painter, p: &Palette) {
        let z = self.zoom;
        for (gi, g) in self.extras.groups.iter().enumerate() {
            let sr = self.rect_to_screen(g.rect);
            let c = g.color.unwrap_or(p.accent);
            let sel = self.extra_selected == Some(Extra::Group(gi));
            let rad = CornerRadius::same((10.0 * z).round().clamp(1.0, 30.0) as u8);
            painter.rect_filled(sr, rad, c.gamma_multiply(0.07));
            painter.rect_stroke(
                sr,
                rad,
                Stroke::new(
                    if sel { 2.0 } else { 1.0 },
                    c.gamma_multiply(if sel { 0.9 } else { 0.45 }),
                ),
                StrokeKind::Inside,
            );
            if z >= 0.2 {
                let h = self.rect_to_screen(g.handle());
                painter
                    .with_clip_rect(h.intersect(painter.clip_rect()))
                    .text(
                        h.left_center() + vec2(10.0 * z, 0.0),
                        Align2::LEFT_CENTER,
                        &g.label,
                        FontId::new(zoom_pt(13.0, z).max(10.0), semibold()),
                        mix_text(c, p),
                    );
            }
        }
    }

    /// X4: enum links (dotted), sticky notes and enum nodes over the cards.
    fn paint_nodes(&self, painter: &Painter, rects: &[Rect], p: &Palette) {
        let z = self.zoom;
        let x = &self.extras;
        for l in &x.links {
            if let Some((a, b)) = crate::erd::extras::link_ends(x, l, rects) {
                painter.extend(Shape::dashed_line(
                    &[self.to_screen(a), self.to_screen(b)],
                    Stroke::new(1.2, p.text_faint),
                    4.0 * z.max(0.5),
                    3.0 * z.max(0.5),
                ));
            }
        }
        for (ni, n) in x.nodes.iter().enumerate() {
            let sr = self.rect_to_screen(n.rect);
            if !sr.intersects(painter.clip_rect()) {
                continue;
            }
            let sel = self.extra_selected == Some(Extra::Node(ni));
            let rad = CornerRadius::same((6.0 * z).round().clamp(1.0, 24.0) as u8);
            painter.rect_filled(
                sr.translate(vec2(0.0, 2.0 * z)),
                rad,
                Color32::from_black_alpha(40),
            );
            let (fill, head, title_col) = match n.kind {
                NodeKind::Note => {
                    let c = n.color.unwrap_or(p.yolk);
                    let f = crate::erd::extras::mix(p.surface, c, 0.22);
                    (f, f, mix_text(c, p))
                }
                NodeKind::Enum => (p.surface, p.surface2, p.text),
            };
            painter.rect_filled(sr, rad, fill);
            let hr =
                Rect::from_min_size(sr.min, vec2(sr.width(), crate::erd::extras::NODE_HEAD * z));
            painter.rect_filled(
                hr,
                CornerRadius {
                    nw: rad.nw,
                    ne: rad.ne,
                    sw: 0,
                    se: 0,
                },
                head,
            );
            painter.rect_stroke(
                sr,
                rad,
                if sel {
                    Stroke::new(2.0, p.accent)
                } else {
                    Stroke::new(1.0, p.border)
                },
                StrokeKind::Inside,
            );
            if z < 0.25 {
                continue;
            }
            let clip = painter.with_clip_rect(sr.intersect(painter.clip_rect()));
            let title = match n.kind {
                NodeKind::Note => format!("{}  {}", icon::NOTE, n.title),
                NodeKind::Enum => format!("enum  {}", n.title),
            };
            clip.text(
                hr.left_center() + vec2(geom::PAD_X * z, 0.0),
                Align2::LEFT_CENTER,
                title,
                FontId::new(zoom_pt(13.0, z), semibold()),
                title_col,
            );
            let font = match n.kind {
                NodeKind::Note => FontId::proportional(zoom_pt(12.5, z)),
                NodeKind::Enum => FontId::monospace(zoom_pt(12.0, z)),
            };
            for (k, line) in n.lines.iter().enumerate() {
                clip.text(
                    pos2(
                        sr.left() + geom::PAD_X * z,
                        hr.bottom() + (5.0 + (k as f32 + 0.5) * crate::erd::extras::LINE_H) * z,
                    ),
                    Align2::LEFT_CENTER,
                    line,
                    font.clone(),
                    if n.kind == NodeKind::Enum {
                        p.text_dim
                    } else {
                        p.text
                    },
                );
            }
        }
    }

    fn dots(&self, painter: &Painter, rect: Rect, p: &Palette) {
        let Some(step) = dot_step(self.zoom) else {
            return;
        };
        let c = p.border;
        // First dot at or after the left / top edge.
        let first = |edge: f32, pan: f32| edge + pan.rem_euclid(step);
        let (x0, y0) = (
            first(rect.left(), self.pan.x),
            first(rect.top(), self.pan.y),
        );
        if !(x0.is_finite() && y0.is_finite()) {
            return;
        }
        let count = |from: f32, to: f32| ((to - from) / step).ceil().max(0.0) as usize;
        for iy in 0..count(y0, rect.bottom()) {
            for ix in 0..count(x0, rect.right()) {
                let at = pos2(x0 + ix as f32 * step, y0 + iy as f32 * step);
                painter.circle_filled(at, 1.0, c);
            }
        }
    }

    /// W3a: the port under the pointer, and the rubber band of a port drag
    /// with the target row lit.
    fn draw_ports(&self, s: &Scene, hover: Option<Pos2>) {
        let Scene {
            painter,
            p,
            m,
            shown,
            rects,
            edges,
            pointer,
            ..
        } = *s;
        if let Some(at) = hover {
            painter.circle(at, 5.0, p.surface, Stroke::new(1.5, p.accent));
        }
        let Some(q) = pointer else {
            return;
        };
        // The rubber band starts at the port, or at the fixed end of a line
        // whose other end is being dragged.
        let from = if let Some((i, ci)) = self.link {
            let vis = geom::visible(&m.tables[i], shown);
            let Some(k) = vis.iter().position(|&c| c == ci) else {
                return;
            };
            let row = self.rect_to_screen(geom::row_rect(rects[i], k));
            if q.x < row.center().x {
                row.left_center()
            } else {
                row.right_center()
            }
        } else if let Some((k, end)) = self.end_drag
            && let Some(Some(e)) = edges.get(k)
        {
            self.to_screen(if end == End::Child { e.to } else { e.from })
        } else {
            return;
        };
        if let Some((j, cj)) = row_at(m, rects, shown, self.to_world(q))
            && let Some(kj) = geom::visible(&m.tables[j], shown)
                .iter()
                .position(|&c| c == cj)
        {
            let target = self.rect_to_screen(geom::row_rect(rects[j], kj));
            painter.rect_filled(target.shrink2(vec2(2.0, 1.0)), 3.0, p.row_selected);
        }
        let stroke = Stroke::new(2.0, p.accent);
        painter.line_segment([from, q], stroke);
        painter.circle_filled(from, 4.0, p.accent);
        painter.circle_filled(q, 4.0, p.accent);
    }

    /// Edges, then cards. Returns the tooltip and index of the hovered edge.
    fn diagram(
        &self,
        s: &Scene,
        blocked: bool,
        chip_hover: Option<usize>,
    ) -> (Option<String>, Option<usize>) {
        let Scene {
            painter,
            p,
            m,
            shown,
            rects,
            edges,
            focus,
            lit,
            hovered,
            pointer,
            ..
        } = *s;
        let z = self.zoom;
        let view = painter.clip_rect();
        // Columns on a lit edge get a tint.
        let mut hot: BTreeSet<(usize, &str)> = BTreeSet::new();
        let mut hover_edge: Option<(f32, usize)> = None;
        let pw = pointer.map(|q| self.to_world(q));
        // X3: hit test first (8 px), so the hovered line draws lit.
        if !blocked && let Some(q) = pw {
            for (k, e) in edges.iter().enumerate() {
                let Some(e) = e else { continue };
                let d = e.distance(q);
                if d * z < HIT_PX && hover_edge.is_none_or(|(b, _)| d < b) {
                    hover_edge = Some((d, k));
                }
            }
        }
        let hover_edge = hover_edge.or(chip_hover.map(|k| (0.0, k)));
        for (k, r) in m.relations.iter().enumerate() {
            let Some(e) = edges.get(k).copied().flatten() else {
                continue;
            };
            if !self
                .rect_to_screen(e.bounds().expand(20.0))
                .intersects(view)
            {
                continue;
            }
            let on = focus.contains(&r.from) || focus.contains(&r.to);
            if on {
                for c in &r.from_cols {
                    hot.insert((r.from, c));
                }
                for c in &r.to_cols {
                    hot.insert((r.to, c));
                }
            }
            let picked = self.edge_selected == Some(k);
            let on_path = self.path.contains(&k);
            let dim = !focus.is_empty() && !on && !picked && !on_path;
            let hl = hover_edge.is_some_and(|(_, h)| h == k);
            let (col, w) = if picked || on_path {
                (p.yolk, 3.0)
            } else if hl {
                (p.accent_text, 2.6)
            } else if on {
                (p.accent_text, 2.0)
            } else if dim {
                (p.text_faint.gamma_multiply(DIM), 1.2)
            } else {
                (p.text_faint, 1.3)
            };
            let stroke = Stroke::new(w * z.max(0.5), col);
            painter.add(CubicBezierShape::from_points_stroke(
                [
                    self.to_screen(e.from),
                    self.to_screen(e.c1),
                    self.to_screen(e.c2),
                    self.to_screen(e.to),
                ],
                false,
                Color32::TRANSPARENT,
                stroke,
            ));
            let mk = geom::marks(r, &e);
            let mark = Stroke::new(1.4 * z.max(0.5), col);
            for [a, b] in mk.lines {
                painter.line_segment([self.to_screen(a), self.to_screen(b)], mark);
            }
            for (c, rad) in mk.circles {
                painter.circle(self.to_screen(c), rad * z, p.bg, mark);
            }
        }

        // X5: tables the current migration step dropped, as dashed ghosts.
        for (r, name) in &self.marks.ghosts {
            let sr = self.rect_to_screen(*r);
            if !sr.intersects(view) {
                continue;
            }
            let c = p.danger.gamma_multiply(0.7);
            let st = Stroke::new(1.5, c);
            let pts = [
                sr.left_top(),
                sr.right_top(),
                sr.right_bottom(),
                sr.left_bottom(),
                sr.left_top(),
            ];
            painter.extend(Shape::dashed_line(&pts, st, 6.0, 4.0));
            painter.text(
                sr.left_top() + vec2(geom::PAD_X * z, 14.0 * z),
                Align2::LEFT_CENTER,
                format!("{name}  (dropped)"),
                FontId::proportional(zoom_pt(12.5, z).max(10.0)),
                c,
            );
        }
        for (i, t) in m.tables.iter().enumerate() {
            let sr = self.rect_to_screen(rects[i]);
            if t.hidden || !sr.intersects(view) {
                continue;
            }
            let bright = lit(i);
            let fade = |c: Color32| if bright { c } else { c.gamma_multiply(DIM) };
            let selected = self.selected.contains(&i);
            let tc = t.color.as_deref().and_then(crate::erd::extras::hex);
            let rad = CornerRadius::same((6.0 * z).round().clamp(1.0, 24.0) as u8);
            // Shadow, body, header.
            painter.rect_filled(
                sr.translate(vec2(0.0, 2.0 * z)),
                rad,
                Color32::from_black_alpha(if bright { 40 } else { 12 }),
            );
            painter.rect_filled(sr, rad, if bright { p.surface } else { p.bg });
            let head = Rect::from_min_size(sr.min, vec2(sr.width(), geom::HEADER_H * z));
            let hr = rad.nw;
            painter.rect_filled(
                head,
                CornerRadius {
                    nw: hr,
                    ne: hr,
                    sw: 0,
                    se: 0,
                },
                // X4: DBML `headercolor` tints the header and its bar.
                fade(match &tc {
                    Some(c) => crate::erd::extras::mix(p.surface2, *c, 0.35),
                    None => p.surface2,
                }),
            );
            painter.rect_filled(
                Rect::from_min_size(
                    head.min + vec2(0.0, 8.0 * z),
                    vec2(3.0 * z, (geom::HEADER_H - 16.0) * z),
                ),
                1.5 * z,
                fade(if selected {
                    p.yolk
                } else {
                    tc.unwrap_or(p.accent)
                }),
            );
            let border = if selected {
                Stroke::new(2.0, p.accent)
            } else if hovered == Some(i) {
                Stroke::new(1.5, p.accent_text)
            } else {
                Stroke::new(1.0, fade(p.border))
            };
            painter.rect_stroke(sr, rad, border, StrokeKind::Inside);
            match self.marks.tables.get(&i) {
                Some(Mark::Added) => {
                    painter.rect_stroke(sr, rad, Stroke::new(2.5, p.success), StrokeKind::Outside);
                }
                Some(Mark::Changed) => {
                    painter.rect_stroke(sr, rad, Stroke::new(2.5, p.yolk), StrokeKind::Outside);
                }
                None => {}
            }
            let clip = painter.with_clip_rect(sr.intersect(view));
            if z < OVERVIEW_Z && !self.present {
                // X3 semantic zoom: too small for rows; name + column count,
                // never under 11 px.
                let g = painter.layout_no_wrap(
                    t.name.clone(),
                    FontId::new(zoom_pt(15.0, z).max(12.0), semibold()),
                    fade(p.text),
                );
                let sub = painter.layout_no_wrap(
                    format!("{} columns", t.columns.len()),
                    FontId::proportional(zoom_pt(11.0, z).max(10.0)),
                    fade(p.text_dim),
                );
                let h = g.size().y + sub.size().y + 2.0;
                let top = sr.center().y - h / 2.0;
                clip.galley(
                    pos2(sr.center().x - g.size().x / 2.0, top),
                    g.clone(),
                    fade(p.text),
                );
                clip.galley(
                    pos2(sr.center().x - sub.size().x / 2.0, top + g.size().y + 2.0),
                    sub,
                    fade(p.text_dim),
                );
                continue;
            }
            let name_font = FontId::new(
                zoom_pt(13.0, z).max(if self.present { 16.0 } else { 11.0 }),
                semibold(),
            );
            clip.text(
                head.left_center() + vec2(geom::PAD_X * z, 0.0),
                Align2::LEFT_CENTER,
                &t.name,
                name_font,
                fade(p.text),
            );
            if let Some(n) = t.rows
                && z > 0.3
            {
                let label = geom::rows_label(n);
                let g = painter.layout_no_wrap(
                    label,
                    FontId::proportional(zoom_pt(10.5, z)),
                    fade(p.text_dim),
                );
                let w = g.size().x + 10.0 * z;
                let b = Rect::from_min_size(
                    pos2(
                        head.right() - geom::PAD_X * z - w,
                        head.center().y - 8.0 * z,
                    ),
                    vec2(w, 16.0 * z),
                );
                clip.rect_filled(b, 8.0 * z, fade(p.bg));
                clip.galley(b.center() - g.size() / 2.0, g, fade(p.text_dim));
            }
            if z < 0.28 {
                // Too small to read: rows as faint lines.
                continue;
            }
            for (k, &ci) in geom::visible(t, shown).iter().enumerate() {
                let c = &t.columns[ci];
                let row = self.rect_to_screen(geom::row_rect(rects[i], k));
                if hot.contains(&(i, c.name.as_str())) {
                    clip.rect_filled(row.shrink2(vec2(3.0 * z, 1.0 * z)), 3.0 * z, p.row_selected);
                }
                match self.marks.cols.get(&(i, c.name.clone())) {
                    Some(Mark::Added) => {
                        clip.rect_filled(
                            row.shrink2(vec2(3.0 * z, 1.0 * z)),
                            3.0 * z,
                            p.row_inserted,
                        );
                    }
                    Some(Mark::Changed) => {
                        clip.rect_filled(
                            row.shrink2(vec2(3.0 * z, 1.0 * z)),
                            3.0 * z,
                            p.cell_modified,
                        );
                    }
                    None => {}
                }
                let (g, gc) = if c.pk {
                    (icon::KEY, p.yolk_text)
                } else if c.fk.is_some() {
                    (icon::LINK, p.accent_text)
                } else {
                    ("", p.text_faint)
                };
                if !g.is_empty() {
                    clip.text(
                        row.left_center() + vec2(geom::PAD_X * z, 0.0),
                        Align2::LEFT_CENTER,
                        g,
                        FontId::proportional(zoom_pt(12.0, z)),
                        fade(gc),
                    );
                }
                clip.text(
                    row.left_center() + vec2((geom::PAD_X + 20.0) * z, 0.0),
                    Align2::LEFT_CENTER,
                    &c.name,
                    FontId::proportional(zoom_pt(12.5, z)),
                    fade(if c.pk || c.fk.is_some() {
                        p.text
                    } else {
                        p.text_dim
                    }),
                );
                clip.text(
                    row.right_center() - vec2(geom::PAD_X * z, 0.0),
                    Align2::RIGHT_CENTER,
                    geom::short_type(&c.data_type),
                    FontId::new(zoom_pt(11.0, z), FontFamily::Monospace),
                    fade(p.text_faint),
                );
            }
        }
        if self.chips || self.design {
            for (k, r) in m.relations.iter().enumerate() {
                let Some(e) = edges.get(k).copied().flatten() else {
                    continue;
                };
                let picked = self.edge_selected == Some(k) || self.path.contains(&k);
                let hl = hover_edge.is_some_and(|(_, h)| h == k);
                let on = focus.contains(&r.from) || focus.contains(&r.to);
                let dim = !focus.is_empty() && !on && !picked;
                self.chip(s, e, r, ChipLook { picked, hl, dim });
            }
        }
        (
            hover_edge
                .filter(|_| chip_hover.is_none())
                .map(|(_, k)| m.relations[k].label(m)),
            hover_edge.filter(|_| chip_hover.is_none()).map(|(_, k)| k),
        )
    }

    /// X3: the `1:N` pill at a line's midpoint (with a cascade dot).
    fn chip(&self, s: &Scene, e: Edge, r: &crate::erd::model::Relation, look: ChipLook) {
        let Scene { painter, p, .. } = *s;
        let ChipLook { picked, hl, dim } = look;
        let size = geom::chip_size(self.zoom);
        let cr = Rect::from_center_size(self.to_screen(geom::chip_center(&e)), size);
        if !cr.intersects(painter.clip_rect()) {
            return;
        }
        let (fill, stroke, fg) = if picked {
            (p.yolk, p.yolk, p.on_accent)
        } else if hl {
            (p.surface2, p.accent, p.text)
        } else {
            (p.surface, p.border_strong, p.text_dim)
        };
        let k = if dim { 0.35 } else { 1.0 };
        painter.rect(
            cr,
            size.y / 2.0,
            fill.gamma_multiply(k),
            Stroke::new(
                if hl || picked { 1.6 } else { 1.0 },
                stroke.gamma_multiply(k),
            ),
            StrokeKind::Inside,
        );
        let font = FontId::new(chip_font_pt(size.y), semibold());
        painter.text(
            cr.center(),
            Align2::CENTER_CENTER,
            r.cardinality.label(),
            font,
            fg.gamma_multiply(k),
        );
        if r.on_delete == "cascade" {
            painter.circle_filled(
                cr.right_top() + vec2(-2.0, 2.0),
                (size.y * 0.16).max(2.5),
                p.danger.gamma_multiply(k),
            );
        }
    }

    fn graph(&self, ui: &Ui, s: &Scene) {
        let Scene {
            painter,
            p,
            m,
            centers,
            focus,
            lit,
            hovered,
            ..
        } = *s;
        let z = self.zoom;
        for r in m.relations.iter().filter(|r| !r.hidden) {
            let on = focus.contains(&r.from) || focus.contains(&r.to);
            let col = if on {
                p.accent_text
            } else if focus.is_empty() {
                p.text_faint
            } else {
                p.text_faint.gamma_multiply(0.22)
            };
            let (a, b) = (
                self.to_screen(centers[r.from]),
                self.to_screen(centers[r.to]),
            );
            if r.from == r.to {
                let rad = graph::radius(m.tables[r.from].rows) * z;
                painter.circle_stroke(a + vec2(rad, -rad), rad * 0.6, Stroke::new(1.3, col));
                continue;
            }
            painter.line_segment([a, b], Stroke::new(if on { 2.0 } else { 1.3 }, col));
            // Arrow head at the referenced table's rim.
            let rad = graph::radius(m.tables[r.to].rows) * z;
            let dir = (b - a).normalized();
            let tip = b - dir * rad;
            let side = vec2(-dir.y, dir.x) * 4.5;
            painter.add(Shape::convex_polygon(
                vec![tip, tip - dir * 9.0 + side, tip - dir * 9.0 - side],
                col,
                Stroke::NONE,
            ));
        }
        for (i, t) in m.tables.iter().enumerate() {
            let c = self.to_screen(centers[i]);
            let rad = graph::radius(t.rows) * z;
            let bright = lit(i);
            let selected = self.selected.contains(&i);
            let fill = if selected { p.row_selected } else { p.surface2 };
            let stroke = if selected {
                Stroke::new(2.5, p.accent)
            } else if hovered == Some(i) {
                Stroke::new(2.0, p.accent_text)
            } else {
                Stroke::new(1.5, p.accent_text)
            };
            let fade = |c: Color32| if bright { c } else { c.gamma_multiply(0.25) };
            // Opaque base first: the selected tint is translucent.
            painter.circle_filled(c, rad, p.bg);
            painter.circle(
                c,
                rad,
                fade(fill),
                Stroke::new(stroke.width, fade(stroke.color)),
            );
            if z > 0.35 || hovered == Some(i) || focus.contains(&i) {
                painter.text(
                    c + vec2(0.0, rad + 4.0),
                    Align2::CENTER_TOP,
                    &t.name,
                    FontId::proportional(zoom_pt(12.0, z).max(10.0)),
                    fade(p.text),
                );
            }
        }
        if let Some(i) = hovered {
            let t = &m.tables[i];
            let rows = t
                .rows
                .map(|n| format!(" · {} rows", geom::rows_label(n)))
                .unwrap_or_default();
            let links = m.neighbours(i).len();
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                ui.scope_id().with("graph_tip"),
                egui::PopupAnchor::Pointer,
            )
            .show(|ui| {
                ui.label(format!("{}{rows} · {links} linked tables", t.qualified()));
            });
        }
    }

    fn minimap(&mut self, ui: &mut Ui, s: &Scene, rect: Rect, mode: Mode, world: Rect) {
        let Scene {
            painter,
            p,
            m,
            rects,
            centers,
            ..
        } = *s;
        if m.tables.is_empty() || self.present || rect.width() < 360.0 || rect.height() < 260.0 {
            return;
        }
        let size = vec2(156.0, 100.0);
        let mm = Rect::from_min_size(rect.right_bottom() - size - vec2(12.0, 12.0), size);
        let visible = Rect::from_min_max(self.to_world(rect.min), self.to_world(rect.max));
        let b = world.union(visible);
        let s = ((size.x - 8.0) / b.width()).min((size.y - 8.0) / b.height());
        // A camera or a card far outside f32's range: no map rather than a
        // click that moves the view to NaN.
        if !s.is_finite() || s <= 0.0 {
            return;
        }
        let off = mm.center() - b.center().to_vec2() * s;
        let map = |q: Pos2| off + q.to_vec2() * s;
        painter.rect(
            mm,
            6.0,
            p.surface.gamma_multiply(0.94),
            Stroke::new(1.0, p.border),
            StrokeKind::Inside,
        );
        let mp = painter.with_clip_rect(mm.shrink(2.0));
        for (i, t) in m.tables.iter().enumerate().filter(|(_, t)| !t.hidden) {
            let r = match mode {
                Mode::Diagram => rects[i],
                Mode::Graph => {
                    Rect::from_center_size(centers[i], Vec2::splat(graph::radius(t.rows) * 2.0))
                }
            };
            let col = if self.selected.contains(&i) {
                p.accent
            } else {
                p.text_faint
            };
            mp.rect_filled(Rect::from_min_max(map(r.min), map(r.max)), 1.0, col);
        }
        mp.rect_stroke(
            Rect::from_min_max(map(visible.min), map(visible.max)),
            2.0,
            Stroke::new(1.2, p.accent_text),
            StrokeKind::Inside,
        );
        let r = ui.interact(
            mm,
            ui.scope_id().with("erd_minimap"),
            Sense::click_and_drag(),
        );
        let r = r.on_hover_cursor(egui::CursorIcon::Grab);
        if (r.clicked() || r.dragged())
            && let Some(q) = r.interact_pointer_pos()
        {
            let world_at = ((q - off) / s).to_pos2();
            self.center_on(world_at);
        }
    }
}

/// X3: unrelated tables and lines fade to this (35 %).
const DIM: f32 = 0.35;
/// X3 semantic zoom: below this zoom cards show name + column count only.
pub const OVERVIEW_Z: f32 = 0.5;

/// X3: a world point within this many screen pixels of a line hovers it.
pub const HIT_PX: f32 = 8.0;

/// X3: where an end handle of a selected line sits (world units): just past
/// the crow's-foot marks, so it does not sit on the column port.
fn handle_at(e: &Edge, child: bool) -> Pos2 {
    let (at, dir) = if child {
        (e.from, e.from_dir)
    } else {
        (e.to, e.to_dir)
    };
    pos2(at.x + dir * 26.0, at.y)
}

/// The card under world point `q`.
fn card_at(m: &Model, rects: &[Rect], q: Pos2) -> Option<usize> {
    (0..m.tables.len())
        .rev()
        .find(|&i| !m.tables[i].hidden && rects[i].contains(q))
}

/// (table, column) whose row is under world point `q`.
fn row_at(m: &Model, rects: &[Rect], shown: Shown, q: Pos2) -> Option<(usize, usize)> {
    let i = (0..m.tables.len())
        .rev()
        .find(|&i| !m.tables[i].hidden && rects[i].contains(q))?;
    let vis = geom::visible(&m.tables[i], shown);
    let y = q.y - rects[i].top() - geom::HEADER_H - 4.0;
    if y < 0.0 {
        return None;
    }
    let k = (y / geom::ROW_H) as usize;
    vis.get(k).map(|&c| (i, c))
}

/// A label colour from a user colour that still reads on the canvas.
fn mix_text(c: Color32, p: &Palette) -> Color32 {
    crate::erd::extras::mix(c, p.text, 0.35)
}

#[cfg(test)]
mod zoom_tests {
    use super::zoom_pt;

    /// Whole points only, never below 1: a pinch zoom yields a few dozen
    /// glyph sizes instead of hundreds.
    #[test]
    fn zoomed_font_sizes_snap_to_whole_points() {
        assert_eq!(zoom_pt(13.0, 1.0), 13.0);
        assert_eq!(zoom_pt(13.0, 1.03), 13.0);
        assert_eq!(zoom_pt(13.0, 1.04), 14.0);
        assert_eq!(zoom_pt(13.0, 0.1), 1.0);
        assert_eq!(zoom_pt(12.5, 4.0), 50.0);
    }

    /// Every `FontId` built in this file from a zoomed size goes through
    /// `zoom_pt` (or the chip helper): a bare `13.0 * z` slipped through
    /// once and made a glyph set per fractional size.
    #[test]
    fn every_zoomed_font_id_is_snapped() {
        let src = include_str!("canvas.rs");
        let code = src.split("#[cfg(test)]").next().unwrap_or(src);
        let mut bad = Vec::new();
        for (at, _) in code.match_indices("FontId::") {
            let rest = &code[at..];
            let Some(open) = rest.find('(') else { continue };
            let mut depth = 0usize;
            let mut end = rest.len();
            for (i, ch) in rest[open..].char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = open + i + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let call: String = rest[..end].split_whitespace().collect::<Vec<_>>().join(" ");
            let zoomed = ["* z)", "* z,", "* z ", "*z", "* zoom", "zoom *", "z *"]
                .iter()
                .any(|n| call.contains(n));
            if zoomed && !call.contains("zoom_pt") && !call.contains("chip_font_pt") {
                let line = code[..at].lines().count();
                bad.push(format!("line {line}: {call}"));
            }
        }
        assert!(
            bad.is_empty(),
            "unsnapped zoomed fonts:\n{}",
            bad.join("\n")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_dots_stay_far_enough_apart_at_any_zoom() {
        for i in 1..=300 {
            let step = dot_step(i as f32 * 0.01).unwrap();
            assert!((20.0..100.0).contains(&step), "{step}");
        }
        assert_eq!(dot_step(0.0), None);
        assert_eq!(dot_step(f32::NAN), None);
    }

    /// An undo or a schema refresh leaves fewer tables than the canvas has
    /// selected: dragging the rest indexed past the end.
    #[test]
    fn indices_the_model_no_longer_has_are_forgotten() {
        let mut c = Canvas {
            selected: BTreeSet::from([0, 7]),
            anchor: Some(7),
            hovered: Some(7),
            link: Some((7, 0)),
            edge_selected: Some(3),
            path: vec![3],
            ..Default::default()
        };
        c.forget_missing(&Model::default());
        assert!(c.selected.is_empty() && c.path.is_empty());
        assert_eq!((c.anchor, c.hovered, c.link), (None, None, None));
        assert_eq!(c.edge_selected, None);
    }

    /// Any zoom gives whole-point text sizes: egui builds a glyph set per
    /// size, and a pinch through fractional sizes filled the font atlas.
    #[test]
    fn zoomed_text_sizes_are_whole_points() {
        for i in 0..=300 {
            let z = 0.2 + i as f32 * 0.0123;
            let chip = chip_font_pt(geom::chip_size(z).y);
            assert_eq!(chip.fract(), 0.0, "chip at {z}");
            assert_eq!(zoom_pt(13.0, z).fract(), 0.0, "card at {z}");
        }
    }
}
