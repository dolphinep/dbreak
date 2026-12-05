//! V4: the ERD dock tab. One `ErdView` per open diagram (data source +
//! scope); the model and the auto-layout are built once per schema load and
//! cached here, dragged positions are saved per data source in
//! `<workspace>/erd/<source>.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, channel};

use egui::{Color32, Frame, Margin, Pos2, Rect, RichText, Sense, vec2};

use super::*;
use crate::erd::canvas::{Canvas, Mode};
use crate::erd::geom::{self as eg, Shown};
use crate::erd::graph::Sim;
use crate::erd::layout::{LayoutOpts, layout};
use crate::erd::model::Model;
use crate::ui::tokens::semibold;

/// What a diagram shows.
#[derive(Clone, PartialEq, Debug)]
pub(super) enum Scope {
    /// The schema with the most tables (resolved when the model is built).
    Default,
    Schema(String),
    /// A table (`schema.table`) and everything up to `hops` relations away.
    Focus {
        table: String,
        hops: usize,
    },
}

impl Scope {
    fn key(&self) -> String {
        match self {
            Scope::Default => "default".into(),
            Scope::Schema(s) => format!("schema:{s}"),
            Scope::Focus { table, hops } => format!("focus:{table}:{hops}"),
        }
    }

    fn title(&self) -> String {
        match self {
            Scope::Default => "ERD".into(),
            Scope::Schema(s) => s.clone(),
            Scope::Focus { table, hops } => {
                let short = table.rsplit('.').next().unwrap_or(table);
                format!("{short} ±{hops}")
            }
        }
    }
}

pub(super) struct ErdView {
    pub uid: u64,
    pub source: String,
    pub scope: Scope,
    pub mode: Mode,
    pub shown: Shown,
    pub canvas: Canvas,
    pub side: bool,
    model: Model,
    /// `SourceState::schema_gen` the model was built from (0 = not yet).
    built: u64,
    rects: Vec<Rect>,
    sim: Option<Sim>,
    /// Saved card positions of this scope (`schema.table` → top-left).
    saved: BTreeMap<String, [f32; 2]>,
    /// Select this table once the model is built.
    pending_select: Option<String>,
    /// Frames drawn since the last build (demo shots wait for a settled view).
    pub frames: u32,
}

impl ErdView {
    pub fn title(&self) -> String {
        let glyph = match self.mode {
            Mode::Diagram => icon::GRAPH,
            Mode::Graph => icon::SHARE_NETWORK,
        };
        format!("{glyph}  {}", self.scope.title())
    }

    /// Built, fitted and (graph) no longer moving.
    pub fn settled(&self) -> bool {
        self.built > 0
            && !self.canvas.fit_pending
            && self.frames > 3
            && (self.mode == Mode::Diagram || self.sim.as_ref().is_some_and(Sim::done))
    }

    fn rebuild(&mut self, tables: &[TableInfo], gen_: u64) {
        let names: BTreeSet<String> = self
            .canvas
            .selected
            .iter()
            .filter_map(|&i| self.model.tables.get(i).map(|t| t.qualified()))
            .collect();
        if self.scope == Scope::Default {
            let mut count: BTreeMap<&str, usize> = BTreeMap::new();
            for t in tables {
                *count.entry(t.schema.as_str()).or_default() += 1;
            }
            let best = count
                .iter()
                .max_by_key(|(s, n)| (**n, std::cmp::Reverse(**s)))
                .map(|(s, _)| (*s).to_owned())
                .unwrap_or_else(|| "public".into());
            self.scope = Scope::Schema(best);
        }
        self.model = match &self.scope {
            Scope::Default | Scope::Schema(_) => {
                let s = match &self.scope {
                    Scope::Schema(s) => Some(s.as_str()),
                    _ => None,
                };
                Model::build(tables, s)
            }
            Scope::Focus { table, hops } => Model::build(tables, None)
                .focus(table, *hops)
                .unwrap_or_default(),
        };
        self.built = gen_;
        self.frames = 0;
        self.relayout(false);
        self.canvas.selected = self
            .model
            .tables
            .iter()
            .enumerate()
            .filter(|(_, t)| names.contains(&t.qualified()))
            .map(|(i, _)| i)
            .collect();
        if let Some(name) = self.pending_select.take()
            && let Some(i) = self.model.find(&name)
        {
            self.canvas.selected = BTreeSet::from([i]);
        }
        if self.mode == Mode::Graph {
            self.sim = Some(Sim::new(&self.model));
        } else {
            self.sim = None;
        }
        self.canvas.fit_pending = true;
    }

    /// Auto-layout, then saved positions on top (unless `fresh`).
    fn relayout(&mut self, fresh: bool) {
        if fresh {
            self.saved.clear();
        }
        let opts = LayoutOpts {
            shown: self.shown,
            ..Default::default()
        };
        let auto = layout(&self.model, &opts);
        self.rects = self
            .model
            .tables
            .iter()
            .map(|t| {
                let q = t.qualified();
                let r = auto[&q];
                match self.saved.get(&q) {
                    Some([x, y]) => Rect::from_min_size(Pos2::new(*x, *y), r.size()),
                    None => r,
                }
            })
            .collect();
    }

    fn positions(&self) -> BTreeMap<String, [f32; 2]> {
        self.model
            .tables
            .iter()
            .zip(&self.rects)
            .map(|(t, r)| (t.qualified(), [r.min.x.round(), r.min.y.round()]))
            .collect()
    }

    fn file_name(&self) -> String {
        format!(
            "erd-{}-{}",
            self.source,
            self.scope.title().replace(' ', "")
        )
    }

    pub fn svg(&self, p: &Palette) -> String {
        match (self.mode, &self.sim) {
            (Mode::Graph, Some(sim)) => crate::erd::svg::graph(&self.model, &sim.pos, p),
            _ => crate::erd::svg::diagram(&self.model, &self.rects, self.shown, p),
        }
    }
}

/// `<workspace>/erd/<source>.json`: scope key → table → top-left.
type PosFile = BTreeMap<String, BTreeMap<String, [f32; 2]>>;

fn pos_path(ws: &std::path::Path, source: &str) -> std::path::PathBuf {
    let safe: String = source
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    ws.join("erd").join(format!("{safe}.json"))
}

fn read_positions(ws: &std::path::Path, source: &str) -> PosFile {
    std::fs::read_to_string(pos_path(ws, source))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// What the ERD tab asks the app to do after drawing.
enum ErdAct {
    Connect(usize),
    OpenTable(usize, String, String),
    Select(usize, String, String),
    Ddl(usize, String, String),
    Focus(usize, String),
    Export(bool),
    Save,
}

/// PNG renders off the UI thread; the result comes back here.
pub(super) type PngJob = Receiver<Result<std::path::PathBuf, String>>;

impl DBreakApp {
    /// Open (or bring to the front) the diagram of `source` / `scope`.
    pub(super) fn open_erd(
        &mut self,
        source: &str,
        scope: Scope,
        mode: Mode,
        select: Option<String>,
    ) {
        if let Some(v) = self
            .erds
            .iter_mut()
            .find(|v| v.source == source && v.scope == scope)
        {
            v.mode = mode;
            if let Some(s) = select {
                v.pending_select = Some(s);
                v.built = 0;
            }
            self.focus_erd = Some(v.uid);
            return;
        }
        let saved = self
            .ws_dir
            .as_deref()
            .map(|d| {
                read_positions(d, source)
                    .remove(&scope.key())
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        let uid = shell::new_uid();
        self.erds.push(ErdView {
            uid,
            source: source.to_owned(),
            scope,
            mode,
            shown: Shown::All,
            canvas: Canvas::default(),
            side: true,
            model: Model::default(),
            built: 0,
            rects: Vec::new(),
            sim: None,
            saved,
            pending_select: select,
            frames: 0,
        });
        self.focus_erd = Some(uid);
        if let Some(si) = self.src_index(source)
            && self.sources[si].connected.is_none()
            && !self.sources[si].connecting
        {
            self.connect_source(si);
        }
    }

    /// ERD of the active console's data source.
    pub(super) fn open_erd_here(&mut self, scope: Scope, mode: Mode) {
        let id = match self.csrc(self.active) {
            Some(si) => self.sources[si].ds.id.clone(),
            None => match self.sources.first() {
                Some(s) => s.ds.id.clone(),
                None => {
                    self.notify(ToastKind::Error, "add a data source first");
                    return;
                }
            },
        };
        self.open_erd(&id, scope, mode, None);
    }

    pub(super) fn find_erd(&self, uid: u64) -> Option<usize> {
        self.erds.iter().position(|v| v.uid == uid)
    }

    fn save_erd_positions(&mut self, vi: usize) {
        let Some(ws) = self.ws_dir.clone() else {
            return;
        };
        let v = &mut self.erds[vi];
        let pos = v.positions();
        v.saved = pos.clone();
        let mut file = read_positions(&ws, &v.source);
        if pos.is_empty() {
            file.remove(&v.scope.key());
        } else {
            file.insert(v.scope.key(), pos);
        }
        let path = pos_path(&ws, &v.source);
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(&ws));
        match serde_json::to_string_pretty(&file) {
            Ok(body) => {
                if let Err(e) = std::fs::write(&path, body) {
                    log::warn!("ERD positions not saved: {e}");
                }
            }
            Err(e) => log::warn!("ERD positions not saved: {e}"),
        }
    }

    /// Write the diagram as SVG (now) or PNG (2×, on a thread) next to the
    /// other exports, with a toast. Returns the SVG path.
    pub(super) fn export_erd(&mut self, vi: usize, png: bool) -> Option<std::path::PathBuf> {
        let p = Palette::of(self.theme);
        let v = &self.erds[vi];
        let svg = v.svg(p);
        let name = v.file_name();
        // W1a: the same destination picker as the Export window.
        let path = self.pick_save_path(&name, if png { "png" } else { "svg" })?;
        if png {
            let (tx, rx) = channel();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                let r = crate::erd::png::from_svg(&svg, 2.0).and_then(|bytes| {
                    if let Some(d) = path.parent() {
                        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
                    }
                    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
                    Ok(path)
                });
                let _ = tx.send(r);
                ctx.request_repaint();
            });
            self.erd_png = Some(rx);
            self.notify(ToastKind::Info, "rendering PNG…");
            None
        } else {
            let saved = export::write_file(&path, svg.as_bytes()).map(|_| path);
            match saved {
                Ok(path) => {
                    self.notify(ToastKind::Success, format!("Saved {}", home_label(&path)));
                    Some(path)
                }
                Err(e) => {
                    self.notify(ToastKind::Error, format!("SVG not saved: {e}"));
                    None
                }
            }
        }
    }

    /// Every frame: rebuild views whose schema changed, finish PNG jobs.
    pub(super) fn tick_erds(&mut self) {
        for v in &mut self.erds {
            let Some(si) = self.sources.iter().position(|s| s.ds.id == v.source) else {
                continue;
            };
            let s = &self.sources[si];
            if s.schema_gen != v.built && !s.tables.is_empty() {
                v.rebuild(&s.tables, s.schema_gen);
            }
        }
        if let Some(rx) = &self.erd_png
            && let Ok(r) = rx.try_recv()
        {
            self.erd_png = None;
            match r {
                Ok(path) => self.notify(ToastKind::Success, format!("Saved {}", home_label(&path))),
                Err(e) => self.notify(ToastKind::Error, format!("PNG not saved: {e}")),
            }
        }
    }

    /// The ERD dock tab.
    pub(super) fn erd_tab(&mut self, ui: &mut egui::Ui, uid: u64) {
        let Some(vi) = self.find_erd(uid) else {
            return;
        };
        let p = pal(ui);
        let mut acts: Vec<ErdAct> = Vec::new();
        let si = self.src_index(&self.erds[vi].source);
        {
            let v = &mut self.erds[vi];
            Frame::new()
                .fill(p.surface)
                .inner_margin(Margin::symmetric(S2 as i8, 4))
                .show(ui, |ui| erd_toolbar(ui, v, &mut acts));
        }
        let Some(si) = si else {
            w::empty_state(ui, icon::PLUGS, "Data source gone", "It was deleted.", &[]);
            return;
        };
        let s = &self.sources[si];
        if s.tables.is_empty() || self.erds[vi].built == 0 {
            let (title, hint) = if let Some(e) = &s.failed {
                ("Not connected", clip_error(e))
            } else if s.connected.is_some() {
                (
                    "No tables",
                    "This data source has no tables yet.".to_owned(),
                )
            } else {
                if !s.connecting {
                    acts.push(ErdAct::Connect(si));
                }
                ("Connecting…", s.ds.label())
            };
            w::empty_state(ui, icon::GRAPH, title, &hint, &[]);
        } else if self.erds[vi].model.tables.is_empty() {
            w::empty_state(
                ui,
                icon::GRAPH,
                "Nothing to draw",
                "The table is gone, or the schema is empty.",
                &[],
            );
        } else {
            let v = &mut self.erds[vi];
            if v.side {
                egui::Panel::right(ui.scope_id().with(("erd_side", uid)))
                    .resizable(true)
                    .default_size(290.0)
                    .min_size(220.0)
                    .frame(
                        Frame::new()
                            .fill(p.surface)
                            .inner_margin(Margin::symmetric(S3 as i8, S2 as i8)),
                    )
                    .show(ui, |ui| side_pane(ui, v, si, &mut acts));
            }
            if let Some(sim) = v.sim.as_mut()
                && v.mode == Mode::Graph
                && !sim.done()
            {
                sim.tick();
                // Keep the whole graph in view while it settles.
                v.canvas.fit_pending = true;
                ui.ctx().request_repaint();
            }
            let mode = v.mode;
            let shown = v.shown;
            let mut no_centers: Vec<Pos2> = Vec::new();
            let centers = match v.sim.as_mut() {
                Some(sim) => &mut sim.pos,
                None => &mut no_centers,
            };
            let out = v
                .canvas
                .show(ui, &v.model, mode, shown, &mut v.rects, centers);
            v.frames = v.frames.saturating_add(1);
            if out.drag_stopped && mode == Mode::Diagram {
                acts.push(ErdAct::Save);
            }
            if let Some(i) = out.double_clicked {
                let t = &v.model.tables[i];
                acts.push(ErdAct::OpenTable(si, t.schema.clone(), t.name.clone()));
            }
            if let Some((i, r)) = out.context {
                let t = v.model.tables[i].clone();
                r.context_menu(|ui| {
                    table_menu(ui, si, &t.schema, &t.name, &mut acts);
                });
            }
            if out.selection_changed && !v.canvas.selected.is_empty() {
                v.side = true;
            }
        }
        for a in acts {
            match a {
                ErdAct::Connect(si) => self.connect_source(si),
                ErdAct::OpenTable(si, s, n) => {
                    self.console_for_source(si);
                    self.open_table(s, n);
                }
                ErdAct::Select(si, s, n) => {
                    let id = self.sources[si].ds.id.clone();
                    let name = self.unique_console_name();
                    let d = db::dialect(self.sources[si].ds.kind);
                    let text = format!(
                        "select * from {}.{};\n",
                        d.quote_ident(&s),
                        d.quote_ident(&n)
                    );
                    self.push_console(name, text.clone(), id);
                    self.run_statements(sql::split(&text));
                }
                ErdAct::Ddl(si, s, n) => {
                    self.console_for_source(si);
                    self.open_ddl(&s, &n);
                }
                ErdAct::Focus(si, table) => {
                    let id = self.sources[si].ds.id.clone();
                    self.open_erd(
                        &id,
                        Scope::Focus {
                            table: table.clone(),
                            hops: 1,
                        },
                        Mode::Diagram,
                        Some(table),
                    );
                }
                ErdAct::Export(png) => {
                    self.export_erd(vi, png);
                }
                ErdAct::Save => self.save_erd_positions(vi),
            }
        }
    }
}

/// `~/Downloads/x.svg` for toasts.
fn home_label(path: &std::path::Path) -> String {
    let s = path.display().to_string();
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && s.starts_with(&h) => format!("~{}", &s[h.len()..]),
        _ => s,
    }
}

fn table_menu(ui: &mut egui::Ui, si: usize, schema: &str, name: &str, acts: &mut Vec<ErdAct>) {
    let (s, n) = (schema.to_owned(), name.to_owned());
    if ui.button(format!("{}  Open table", icon::TABLE)).clicked() {
        acts.push(ErdAct::OpenTable(si, s.clone(), n.clone()));
        ui.close();
    }
    if ui
        .button(format!("{}  New console: select *", icon::FILE_SQL))
        .clicked()
    {
        acts.push(ErdAct::Select(si, s.clone(), n.clone()));
        ui.close();
    }
    if ui.button(format!("{}  Show DDL", icon::CODE)).clicked() {
        acts.push(ErdAct::Ddl(si, s.clone(), n.clone()));
        ui.close();
    }
    if ui
        .button(format!("{}  Focus with neighbours", icon::CROSSHAIR))
        .clicked()
    {
        acts.push(ErdAct::Focus(si, format!("{s}.{n}")));
        ui.close();
    }
}

fn erd_toolbar(ui: &mut egui::Ui, v: &mut ErdView, acts: &mut Vec<ErdAct>) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = S1 + 2.0;
        let seg = |ui: &mut egui::Ui, on: bool, text: &str, tip: &str| {
            let t = RichText::new(text)
                .size(12.0)
                .color(if on { p.text } else { p.text_dim });
            ui.add(
                egui::Button::new(t)
                    .fill(if on { p.bg } else { Color32::TRANSPARENT })
                    .frame_when_inactive(on)
                    .min_size(vec2(0.0, 22.0)),
            )
            .on_hover_text(tip)
            .clicked()
        };
        w::toolbar_group(ui, |ui| {
            if seg(
                ui,
                v.mode == Mode::Diagram,
                &format!("{} Diagram", icon::GRAPH),
                "tables with columns",
            ) && v.mode != Mode::Diagram
            {
                v.mode = Mode::Diagram;
                v.canvas.fit_pending = true;
            }
            if seg(
                ui,
                v.mode == Mode::Graph,
                &format!("{} Graph", icon::SHARE_NETWORK),
                "tables as circles sized by rows, FK edges",
            ) && v.mode != Mode::Graph
            {
                v.mode = Mode::Graph;
                if v.sim.is_none() {
                    v.sim = Some(Sim::new(&v.model));
                }
                v.canvas.fit_pending = true;
            }
        });
        if v.mode == Mode::Diagram {
            w::toolbar_group(ui, |ui| {
                ui.label(RichText::new("Columns").size(12.0).color(p.text_faint));
                for (s, label) in [(Shown::All, "All"), (Shown::Keys, "Keys only")] {
                    if seg(ui, v.shown == s, label, "show columns") && v.shown != s {
                        v.shown = s;
                        v.relayout(false);
                    }
                }
            });
        }
        if let Scope::Focus { hops, .. } = &mut v.scope {
            w::toolbar_group(ui, |ui| {
                ui.label(RichText::new("Hops").size(12.0).color(p.text_faint));
                let mut h = *hops;
                for n in 1..=3 {
                    if seg(
                        ui,
                        h == n,
                        &n.to_string(),
                        "neighbours this many relations away",
                    ) {
                        h = n;
                    }
                }
                if h != *hops {
                    *hops = h;
                    v.built = 0;
                    v.saved.clear();
                }
            });
        }
        w::vsep(ui);
        w::toolbar_group(ui, |ui| {
            if w::icon_button(ui, icon::MAGNIFYING_GLASS_MINUS, "zoom out (-)").clicked() {
                v.canvas.zoom_by(0.8, None);
            }
            let pct = format!("{:.0} %", v.canvas.zoom * 100.0);
            if ui
                .add(egui::Button::new(RichText::new(pct).size(12.0)).frame_when_inactive(false))
                .on_hover_text("100 %")
                .clicked()
            {
                v.canvas.reset_zoom();
            }
            if w::icon_button(ui, icon::MAGNIFYING_GLASS_PLUS, "zoom in (+)").clicked() {
                v.canvas.zoom_by(1.25, None);
            }
            if w::icon_label_button(ui, true, icon::CORNERS_OUT, "Fit", "fit everything (F)")
                .clicked()
            {
                v.canvas.fit_pending = true;
            }
            if ui
                .add(
                    egui::Button::new(RichText::new("100 %").size(12.0)).frame_when_inactive(false),
                )
                .on_hover_text("actual size")
                .clicked()
            {
                v.canvas.reset_zoom();
            }
        });
        if w::icon_label_button(
            ui,
            true,
            icon::ARROWS_CLOCKWISE,
            "Re-layout",
            "forget dragged positions and lay the diagram out again",
        )
        .clicked()
        {
            if v.mode == Mode::Graph {
                v.sim = Some(Sim::new(&v.model));
            } else {
                v.relayout(true);
                acts.push(ErdAct::Save);
            }
            v.canvas.fit_pending = true;
        }
        let r = w::icon_label_button(ui, true, icon::EXPORT, "Export…", "save as SVG or PNG");
        egui::Popup::menu(&r).show(|ui| {
            if ui.button(format!("{}  SVG", icon::FILE_SVG)).clicked() {
                acts.push(ErdAct::Export(false));
            }
            if ui.button(format!("{}  PNG (2×)", icon::FILE_PNG)).clicked() {
                acts.push(ErdAct::Export(true));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            w::icon_toggle(ui, &mut v.side, icon::SIDEBAR_SIMPLE, "details pane");
            if ui.available_width() > 150.0 {
                ui.label(
                    RichText::new(format!(
                        "{} tables · {} relations",
                        v.model.tables.len(),
                        v.model.relations.len()
                    ))
                    .size(FS_SMALL)
                    .color(p.text_faint),
                );
            }
        });
    });
}

/// Details of the selected table: actions, columns, indexes, constraints,
/// relations both ways.
fn side_pane(ui: &mut egui::Ui, v: &mut ErdView, si: usize, acts: &mut Vec<ErdAct>) {
    let p = pal(ui);
    let Some(&i) = v.canvas.selected.iter().next() else {
        w::empty_state(
            ui,
            icon::CURSOR_CLICK,
            "Select a table",
            "Click a table to see its columns and relations; shift-click adds.",
            &[("F", "fit"), ("Esc", "clear")],
        );
        return;
    };
    let m = &v.model;
    let t = &m.tables[i];
    let dim = |s: String| RichText::new(s).size(FS_SMALL).color(p.text_faint);
    let mut select: Option<usize> = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(shell::table_icon(&t.kind)).color(p.accent_text));
                ui.label(
                    RichText::new(&t.name)
                        .family(semibold())
                        .size(15.0)
                        .color(p.text),
                );
            });
            let mut meta = vec![t.schema.clone(), t.kind.to_lowercase()];
            if let Some(n) = t.rows {
                meta.push(format!("~{} rows", eg::rows_label(n)));
            }
            ui.label(dim(meta.join(" · ")));
            if let Some(c) = &t.comment {
                ui.label(RichText::new(c).color(p.text_dim));
            }
            ui.add_space(S2);
            ui.horizontal_wrapped(|ui| {
                if ui.button(format!("{}  Open table", icon::TABLE)).clicked() {
                    acts.push(ErdAct::OpenTable(si, t.schema.clone(), t.name.clone()));
                }
                if ui
                    .button(format!("{}  New console: select *", icon::FILE_SQL))
                    .clicked()
                {
                    acts.push(ErdAct::Select(si, t.schema.clone(), t.name.clone()));
                }
                if ui.button(format!("{}  Show DDL", icon::CODE)).clicked() {
                    acts.push(ErdAct::Ddl(si, t.schema.clone(), t.name.clone()));
                }
            });
            ui.add_space(S2);
            let section =
                |ui: &mut egui::Ui, id: &str, title: String, add: &mut dyn FnMut(&mut egui::Ui)| {
                    egui::CollapsingHeader::new(
                        RichText::new(title).family(semibold()).color(p.text_dim),
                    )
                    .id_salt(("erd_side", id))
                    .default_open(true)
                    .show(ui, |ui| add(ui));
                };
            section(
                ui,
                "cols",
                format!("Columns  {}", t.columns.len()),
                &mut |ui| {
                    egui::Grid::new("erd_cols")
                        .num_columns(3)
                        .spacing([S2, 3.0])
                        .show(ui, |ui| {
                            for c in &t.columns {
                                let (g, col) = if c.pk {
                                    (icon::KEY, p.yolk_text)
                                } else if c.fk.is_some() {
                                    (icon::LINK, p.accent_text)
                                } else {
                                    (icon::COLUMNS, p.text_faint)
                                };
                                ui.label(RichText::new(g).color(col));
                                let r = ui.label(RichText::new(&c.name).color(p.text));
                                if let Some((tt, cc)) = &c.fk {
                                    r.on_hover_text(format!("→ {tt}.{cc}"));
                                }
                                let mut flags = vec![eg::short_type(&c.data_type)];
                                if !c.nullable {
                                    flags.push("not null".into());
                                }
                                if c.unique && !c.pk {
                                    flags.push("unique".into());
                                }
                                if c.indexed && !c.pk {
                                    flags.push("indexed".into());
                                }
                                ui.label(dim(flags.join(" · ")));
                                ui.end_row();
                            }
                        });
                },
            );
            if !t.indexes.is_empty() {
                section(
                    ui,
                    "idx",
                    format!("Indexes  {}", t.indexes.len()),
                    &mut |ui| {
                        for x in &t.indexes {
                            let kind = if x.primary {
                                "primary"
                            } else if x.unique {
                                "unique"
                            } else {
                                ""
                            };
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(icon::LIST_MAGNIFYING_GLASS).color(p.text_dim),
                                );
                                ui.label(&x.name);
                                ui.label(dim(kind.to_owned()));
                            })
                            .response
                            .on_hover_text(&x.definition);
                        }
                    },
                );
            }
            if !t.constraints.is_empty() {
                section(
                    ui,
                    "cons",
                    format!("Constraints  {}", t.constraints.len()),
                    &mut |ui| {
                        for k in &t.constraints {
                            let kind = match k.kind.as_str() {
                                "p" => "PK",
                                "f" => "FK",
                                "u" => "UQ",
                                "c" => "CK",
                                "x" => "EX",
                                _ => "",
                            };
                            ui.horizontal(|ui| {
                                ui.label(dim(kind.to_owned()));
                                ui.label(&k.name);
                            })
                            .response
                            .on_hover_text(&k.definition);
                        }
                    },
                );
            }
            let (out, inbound) = m.relations_of(i);
            let mut rel_list =
                |ui: &mut egui::Ui, rels: &[&crate::erd::model::Relation], outward: bool| {
                    for r in rels {
                        let other = if outward { r.to } else { r.from };
                        let (arrow, cols) = if outward {
                            (
                                "→",
                                format!("{} → {}", r.from_cols.join(", "), r.to_cols.join(", ")),
                            )
                        } else {
                            (
                                "←",
                                format!("{} ← {}", r.to_cols.join(", "), r.from_cols.join(", ")),
                            )
                        };
                        let card = match r.cardinality {
                            crate::erd::model::Cardinality::OneToOne => "1:1",
                            crate::erd::model::Cardinality::OneToMany => "1:N",
                        };
                        let resp = ui
                            .horizontal(|ui| {
                                ui.label(RichText::new(arrow).color(p.accent_text));
                                let l = ui.add(
                                    egui::Label::new(
                                        RichText::new(&m.tables[other].name).color(p.text),
                                    )
                                    .sense(Sense::click()),
                                );
                                ui.label(dim(format!("{card} · {cols}")));
                                l
                            })
                            .inner
                            .on_hover_text(format!("{}\n{}\nclick: select", r.name, r.label(m)));
                        if resp.clicked() {
                            select = Some(other);
                        }
                        let mut rules = Vec::new();
                        if r.on_delete != "no action" {
                            rules.push(format!("on delete {}", r.on_delete));
                        }
                        if r.on_update != "no action" {
                            rules.push(format!("on update {}", r.on_update));
                        }
                        if !rules.is_empty() {
                            ui.label(dim(format!("    {}", rules.join(" · "))));
                        }
                    }
                };
            section(ui, "out", format!("References  {}", out.len()), &mut |ui| {
                if out.is_empty() {
                    ui.label(dim("none".into()));
                }
                rel_list(ui, &out, true);
            });
            section(
                ui,
                "in",
                format!("Referenced by  {}", inbound.len()),
                &mut |ui| {
                    if inbound.is_empty() {
                        ui.label(dim("none".into()));
                    }
                    rel_list(ui, &inbound, false);
                },
            );
        });
    if let Some(j) = select {
        v.canvas.selected = BTreeSet::from([j]);
        let at = match (&v.sim, v.mode) {
            (Some(s), Mode::Graph) => s.pos[j],
            _ => v.rects[j].center(),
        };
        v.canvas.center_on(at);
    }
}

impl DBreakApp {
    /// Demo modes `erd`, `erd-light`, `erd-focus`, `graph`, `erd-export`: the
    /// `shop` schema with `shop.orders` selected. `erd-export` writes the
    /// SVG to `$DBREAK_ERD_OUT` (default `docs/screenshots/v4-erd.svg`) and
    /// quits.
    pub(super) fn erd_demo(&mut self, ctx: &egui::Context, mode: &str) {
        match self.demo_state {
            0 => {
                let Some(si) = self
                    .sources
                    .iter()
                    .position(|s| s.tables.iter().any(|t| t.schema == "shop"))
                else {
                    return;
                };
                if mode == "erd-light" {
                    self.set_theme(ctx, Theme::Light);
                }
                self.show_log = false;
                let id = self.sources[si].ds.id.clone();
                let (scope, m) = match mode {
                    "erd-focus" => (
                        Scope::Focus {
                            table: "shop.orders".into(),
                            hops: 1,
                        },
                        Mode::Diagram,
                    ),
                    "graph" => (Scope::Schema("shop".into()), Mode::Graph),
                    _ => (Scope::Schema("shop".into()), Mode::Diagram),
                };
                self.open_erd(&id, scope, m, Some("shop.orders".into()));
                self.demo_state = 1;
            }
            1 => {
                if !self.erds.last().is_some_and(ErdView::settled) {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    return;
                }
                if mode == "erd-export" {
                    let svg = self.erds.last().map(|v| v.svg(Palette::of(self.theme)));
                    let out = crate::env::var("ERD_OUT")
                        .unwrap_or_else(|| "docs/screenshots/v4-erd.svg".into());
                    if let Some(svg) = svg {
                        match std::fs::write(&out, &svg) {
                            Ok(()) => log::info!("ERD SVG written to {out}"),
                            Err(e) => log::error!("ERD SVG not written: {e}"),
                        }
                        if let Some(png) = crate::env::var("ERD_PNG") {
                            match crate::erd::png::from_svg(&svg, 2.0) {
                                Ok(bytes) => {
                                    let _ = std::fs::write(&png, bytes);
                                }
                                Err(e) => log::error!("ERD PNG not written: {e}"),
                            }
                        }
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                self.demo_state = 3;
            }
            _ => {}
        }
    }
}
