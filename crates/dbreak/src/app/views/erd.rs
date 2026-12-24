//! V4: the ERD dock tab. One `ErdView` per open diagram (data source +
//! scope); the model and the auto-layout are built once per schema load and
//! cached here, dragged positions are saved per data source in
//! `<workspace>/erd/<source>.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, channel};

use egui::{Color32, Frame, Margin, Modifiers, Pos2, Rect, RichText, Sense, vec2};

use super::*;
use crate::erd::geom::{self as eg, Shown};
use crate::erd::graph::Sim;
use crate::erd::layout::{LayoutOpts, layout};
use crate::erd::model::Model;
use crate::logging::LogErr;
use crate::ui::canvas::{Canvas, Mode};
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

    /// The schema shown (W1b toolbar dropdown); `None` until resolved.
    pub(super) fn schema(&self) -> Option<&str> {
        match self {
            Scope::Default => None,
            Scope::Schema(s) => Some(s),
            Scope::Focus { table, .. } => table.split_once('.').map(|(s, _)| s),
        }
    }

    /// W1b tab title: where the diagram points, `ERD · <source> / <schema>`
    /// (a focus adds the table and hops).
    pub(super) fn tab_title(&self, source: &str) -> String {
        match self {
            Scope::Default => format!("ERD · {source}"),
            Scope::Schema(s) => format!("ERD · {source} / {s}"),
            Scope::Focus { table, hops } => match table.split_once('.') {
                Some((s, t)) => format!("ERD · {source} / {s} · {t} ±{hops}"),
                None => format!("ERD · {source} / {table} ±{hops}"),
            },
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
    /// W3a: Design mode is on (the canvas edits `design`).
    pub design_on: bool,
    pub design: Option<Box<design::DesignState>>,
    /// X3: draw junction tables as one N:M line.
    pub collapse_nm: bool,
    /// X4: the DBML code pane is shown (Design mode).
    pub code_on: bool,
    /// X3: read-only relation popover (view mode): relation index.
    pub rel_pop: Option<usize>,
    rel_pop_fresh: bool,
    /// X3 present mode: tables in reading order and the one shown.
    present: Option<Present>,
    /// X3 find path: `select … join …` along the highlighted path, and
    /// the table names in walking order.
    path_sql: Option<(String, Vec<String>)>,
    /// X5: the migration timeline this design came from.
    pub timeline: Option<Box<migrations::TimelineView>>,
    /// egui state of its panels, combo lists and the DBML pane's scroll
    /// (dropped when the tab closes).
    pub egui: egui_gc::Ids,
}

/// X3 present mode state.
struct Present {
    order: Vec<usize>,
    at: usize,
    moving: bool,
}

impl ErdView {
    /// Dock-tab title with the data source's name (W1b).
    pub fn title(&self, source: &str) -> String {
        let glyph = match self.mode {
            Mode::Diagram => icon::GRAPH,
            Mode::Graph => icon::SHARE_NETWORK,
        };
        format!("{glyph}  {}", self.scope.tab_title(source))
    }

    /// W1b: point this view at another data source / schema in place.
    /// Positions come from that source's file (a scope never seen before
    /// gets a fresh auto-layout).
    fn retarget(&mut self, source: String, scope: Scope, saved: BTreeMap<String, [f32; 2]>) {
        self.source = source;
        self.scope = scope;
        self.saved = saved;
        self.built = 0;
        self.model = Model::default();
        self.rects.clear();
        self.sim = None;
        self.canvas.selected.clear();
        self.pending_select = None;
        self.canvas.fit_pending = true;
    }

    #[cfg(feature = "demo")]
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
        if self.collapse_nm {
            self.model.collapse_junctions();
        }
        self.rel_pop = None;
        self.present = None;
        self.canvas.path.clear();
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

    /// W3a: card positions of the read-only diagram for tables of `schema`
    /// (seeds a design's layout).
    pub fn positions_of(&self, schema: &str) -> BTreeMap<String, [f32; 2]> {
        self.positions()
            .into_iter()
            .filter(|(q, _)| q.split_once('.').is_some_and(|(s, _)| s == schema))
            .collect()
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
        if self.design_on
            && let Some(ds) = &self.design
        {
            return format!("erd-design-{}", ds.doc.name);
        }
        format!(
            "erd-{}-{}",
            self.source,
            self.scope.title().replace(' ', "")
        )
    }

    pub fn svg(&self, p: &Palette) -> String {
        if self.design_on
            && let Some(ds) = &self.design
        {
            return ds.svg(p);
        }
        match (self.mode, &self.sim) {
            (Mode::Graph, Some(sim)) => {
                crate::erd::svg::graph(&self.model, &sim.pos, &p.erd_colors())
            }
            _ => crate::erd::svg::diagram(&self.model, &self.rects, self.shown, &p.erd_colors()),
        }
    }

    /// P2: the diagram (or the design) as PlantUML.
    pub fn plantuml(&self) -> String {
        if self.design_on
            && let Some(ds) = &self.design
        {
            return ds.plantuml();
        }
        crate::erd::plantuml::plantuml(&self.model)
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
    /// W4b: `select * … limit 50` in the active console, bottom Results.
    Sample(usize, String, String),
    Ddl(usize, String, String),
    Focus(usize, String),
    Export(bool),
    /// P2: `Export PlantUML…` (`.puml`).
    ExportPlantUml,
    Save,
    /// W1b toolbar: switch to another data source (its biggest schema).
    Source(String),
    /// W1b toolbar: switch to another schema of the same source.
    Schema(String),
    /// W3a: Design-mode toolbar actions.
    Design(design::DesignAct),
    /// X3: "Edit in Design mode" from the read-only relation popover:
    /// (child `schema.table`, constraint name).
    EditRelation(String, String),
    /// X3 find path: a new console with this JOIN.
    JoinConsole(usize, String),
}

/// What the W1b toolbar dropdowns offer: (source id, name) and the schemas
/// of the current source.
struct Targets {
    sources: Vec<(String, String)>,
    schemas: Vec<String>,
    /// W3a: saved designs of the workspace.
    designs: Vec<String>,
    /// X5: snapshots of the open design (label, file), newest first.
    snapshots: Vec<(String, std::path::PathBuf)>,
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
            .erd
            .views
            .iter_mut()
            .find(|v| v.source == source && v.scope == scope)
        {
            v.mode = mode;
            if let Some(s) = select {
                v.pending_select = Some(s);
                v.built = 0;
            }
            self.erd.focus = Some(v.uid);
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
        self.erd.views.push(ErdView {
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
            design_on: false,
            design: None,
            collapse_nm: false,
            code_on: false,
            rel_pop: None,
            rel_pop_fresh: false,
            present: None,
            path_sql: None,
            timeline: None,
            egui: egui_gc::Ids::default(),
        });
        self.erd.focus = Some(uid);
        if let Some(si) = self.src_index(source)
            && self.sources[si].connected.is_none()
            && !self.sources[si].connecting
        {
            self.connect_source(si);
        }
    }

    /// ERD of the active console's data source.
    pub(super) fn open_erd_here(&mut self, scope: Scope, mode: Mode) {
        let id = match self.console_source(self.active) {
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
        self.erd.views.iter().position(|v| v.uid == uid)
    }

    fn save_erd_positions(&mut self, vi: usize) {
        let Some(ws) = self.ws_dir.clone() else {
            return;
        };
        let v = &mut self.erd.views[vi];
        let pos = v.positions();
        v.saved = pos.clone();
        let mut file = read_positions(&ws, &v.source);
        if pos.is_empty() {
            file.remove(&v.scope.key());
        } else {
            file.insert(v.scope.key(), pos);
        }
        let path = pos_path(&ws, &v.source);
        std::fs::create_dir_all(path.parent().unwrap_or(&ws))
            .log_warn("create the ERD positions dir");
        match serde_json::to_string_pretty(&file) {
            Ok(body) => {
                if let Err(e) = std::fs::write(&path, body) {
                    tracing::warn!("ERD positions not saved: {e}");
                }
            }
            Err(e) => tracing::warn!("ERD positions not saved: {e}"),
        }
    }

    /// Write the diagram as SVG (now) or PNG (2×, on a thread) next to the
    /// other exports, with a toast. Returns the SVG path.
    pub(super) fn export_erd(&mut self, vi: usize, png: bool) -> Option<std::path::PathBuf> {
        let p = crate::ui::tokens::active();
        let v = &self.erd.views[vi];
        let svg = v.svg(p);
        let name = v.file_name();
        // W1a: the same destination picker as the Export window.
        let path = self.pick_save_path(&name, if png { "png" } else { "svg" })?;
        if png {
            let (tx, rx) = channel();
            let ctx = self.ctx.clone();
            crate::logging::spawn("erd-png", move || {
                let r = crate::erd::png::from_svg(&svg, 2.0, &crate::ui::fonts::FONT_FILES)
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| {
                        if let Some(d) = path.parent() {
                            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
                        }
                        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
                        Ok(path)
                    });
                // The ERD tab may be closed meanwhile (receiver gone): nothing to tell.
                let _ = tx.send(r);
                ctx.request_repaint();
            });
            self.erd.png = Some(rx);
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

    /// P2: write the diagram as PlantUML (`.puml`) through the same save
    /// picker as SVG / PNG, with a toast.
    pub(super) fn export_plantuml(&mut self, vi: usize) {
        let v = &self.erd.views[vi];
        let text = v.plantuml();
        let name = v.file_name();
        let Some(path) = self.pick_save_path(&name, "puml") else {
            return;
        };
        match export::write_file(&path, text.as_bytes()) {
            Ok(()) => self.notify(ToastKind::Success, format!("Saved {}", home_label(&path))),
            Err(e) => self.notify(ToastKind::Error, format!("PlantUML not saved: {e}")),
        }
    }

    /// Every frame: rebuild views whose schema changed, finish PNG jobs.
    pub(super) fn tick_erds(&mut self) {
        for v in &mut self.erd.views {
            let Some(si) = self.sources.iter().position(|s| s.ds.id == v.source) else {
                continue;
            };
            let s = &self.sources[si];
            if s.schema_gen != v.built && !s.tables.is_empty() {
                v.rebuild(&s.tables, s.schema_gen);
            }
        }
        if let Some(rx) = &self.erd.png
            && let Ok(r) = rx.try_recv()
        {
            self.erd.png = None;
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
        let si = self.src_index(&self.erd.views[vi].source);
        let targets = Targets {
            sources: self
                .sources
                .iter()
                .map(|s| (s.ds.id.clone(), s.ds.name.clone()))
                .collect(),
            schemas: si
                .map(|i| {
                    self.sources[i]
                        .tables
                        .iter()
                        .map(|t| t.schema.clone())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect()
                })
                .unwrap_or_default(),
            designs: design::list_designs(self.ws_dir.as_deref()),
            snapshots: match (&self.erd.views[vi].design, &self.ws_dir) {
                (Some(ds), Some(ws)) if self.erd.views[vi].design_on => {
                    migrations::list_snapshots(ws, &ds.doc.name)
                }
                _ => Vec::new(),
            },
        };
        if self.erd.views[vi].present.is_none() {
            let v = &mut self.erd.views[vi];
            Frame::new()
                .fill(p.surface)
                .inner_margin(Margin::symmetric(S2 as i8, 4))
                .show(ui, |ui| erd_toolbar(ui, v, &targets, &mut acts));
        }
        let Some(si) = si else {
            w::empty_state(ui, icon::PLUGS, "Data source gone", "It was deleted.", &[]);
            return;
        };
        self.erd.views[vi].canvas.design = self.erd.views[vi].design_on;
        // X4: a `.dbml` dropped on the tab opens in Design mode.
        let over = ui.rect_contains_pointer(ui.max_rect());
        let dropped = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .find(|p| {
                    p.extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("dbml"))
                })
        });
        if let Some(path) = dropped.filter(|_| over) {
            self.erd.views[vi].design_on = true;
            self.import_dbml(vi, Some(path));
        }
        // X5: a folder opens `Import migrations…`, a `.sql` file a design.
        if over && self.dialogs.migrations_dlg.is_none() {
            let dropped = ui.ctx().input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .map(|f| f.path().to_path_buf())
                    .find(|p| {
                        p.is_dir() || p.extension().is_some_and(|e| e.eq_ignore_ascii_case("sql"))
                    })
            });
            if let Some(path) = dropped {
                if path.is_dir() {
                    self.open_migrations(vi, Some(path));
                } else {
                    self.design_from_sql_file(vi, Some(path));
                }
            }
        }
        if self.erd.views[vi].design_on {
            if self.sources[si].connected.is_none()
                && !self.sources[si].connecting
                && self.sources[si].failed.is_none()
            {
                self.connect_source(si);
            }
            // X5: the migration timeline (slider, keys, highlights).
            let keys = ui.rect_contains_pointer(ui.max_rect())
                && !ui.ctx().memory(|m| m.focused().is_some());
            let v = &mut self.erd.views[vi];
            if v.timeline.is_some() {
                match migrations::timeline_bar(ui, v, keys) {
                    Some(migrations::BarAct::Goto(k)) => migrations::goto(v, k),
                    Some(migrations::BarAct::Close) => {
                        let n = v.timeline.as_ref().map_or(0, |t| t.t.steps.len());
                        migrations::goto(v, n);
                        v.timeline = None;
                    }
                    None => {}
                }
            }
            v.canvas.marks = migrations::marks(v);
            self.design_body(ui, vi);
            for a in acts {
                self.run_erd_act(vi, a);
            }
            return;
        }
        self.erd.views[vi].canvas.edge_selected = self.erd.views[vi].rel_pop;
        self.erd.views[vi].canvas.popover = self.erd.views[vi].rel_pop.is_some();
        let s = &self.sources[si];
        if s.tables.is_empty() || self.erd.views[vi].built == 0 {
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
        } else if self.erd.views[vi].model.tables.is_empty() {
            w::empty_state(
                ui,
                icon::GRAPH,
                "Nothing to draw",
                "The table is gone, or the schema is empty.",
                &[],
            );
        } else {
            let quote = {
                let d = db::dialect(self.sources[si].ds.kind);
                move |s: &str| d.quote_ident(s)
            };
            let v = &mut self.erd.views[vi];
            if ui.ui_contains_pointer() && !ui.ctx().memory(|m| m.focused().is_some()) {
                present_keys(ui, v);
            }
            update_path(v, &quote);
            if v.side && v.present.is_none() {
                let side = ui.scope_id().with(("erd_side", uid));
                v.egui.panel(ui, side);
                egui::Panel::right(side)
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
            let canvas_rect = ui.available_rect_before_wrap();
            let out = v
                .canvas
                .show(ui, &v.model, mode, shown, &mut v.rects, centers);
            v.frames = v.frames.saturating_add(1);
            if v.present.is_some() {
                present_step(ui, v, canvas_rect);
            } else {
                source_badge(ui, canvas_rect, &self.sources[si].ds, v.scope.schema());
            }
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
            if let Some(k) = out.edge_clicked {
                v.rel_pop = Some(k);
                v.rel_pop_fresh = true;
            }
            view_relation_popover(ui, v, &mut acts);
        }
        for a in acts {
            self.run_erd_act(vi, a);
        }
    }

    fn run_erd_act(&mut self, vi: usize, a: ErdAct) {
        {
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
                    self.run_statements(vec![built_statement(&text, 0)]);
                }
                ErdAct::Sample(si, s, n) => self.erd_open_sample(si, &s, &n),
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
                ErdAct::ExportPlantUml => self.export_plantuml(vi),
                ErdAct::Save => self.save_erd_positions(vi),
                ErdAct::Source(id) => self.retarget_erd(vi, id, Scope::Default),
                ErdAct::Schema(s) => {
                    let id = self.erd.views[vi].source.clone();
                    self.retarget_erd(vi, id, Scope::Schema(s));
                }
                ErdAct::Design(d) => self.design_act(vi, d),
                ErdAct::EditRelation(table, fk) => self.edit_relation_in_design(vi, &table, &fk),
                ErdAct::JoinConsole(si, sql) => {
                    let id = self.sources[si].ds.id.clone();
                    let name = self.unique_console_name();
                    self.push_console(name, format!("{sql};\n"), id);
                }
            }
        }
    }

    /// W1b: switch diagram `vi` to `source` / `scope` at once (connecting the
    /// source if needed); saved positions of that pair come back.
    fn retarget_erd(&mut self, vi: usize, source: String, scope: Scope) {
        let v = &self.erd.views[vi];
        if v.source == source && v.scope == scope {
            return;
        }
        let saved = self
            .ws_dir
            .as_deref()
            .map(|d| {
                read_positions(d, &source)
                    .remove(&scope.key())
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        self.erd.views[vi].retarget(source.clone(), scope, saved);
        if let Some(si) = self.src_index(&source)
            && self.sources[si].connected.is_none()
            && !self.sources[si].connecting
        {
            self.connect_source(si);
        }
    }
}

/// X3: the read-only relation popover of the schema diagram: what the line
/// means in words, its rules, and "Edit in Design mode".
fn view_relation_popover(ui: &mut egui::Ui, v: &mut ErdView, acts: &mut Vec<ErdAct>) {
    let p = pal(ui);
    let Some(k) = v.rel_pop else {
        return;
    };
    let Some(r) = v.model.relations.get(k).cloned() else {
        v.rel_pop = None;
        return;
    };
    if r.from >= v.rects.len() || r.to >= v.rects.len() || v.mode != Mode::Diagram {
        v.rel_pop = None;
        return;
    }
    let e = crate::erd::geom::edge(&v.model, &r, &v.rects, v.shown);
    let at = v.canvas.world_to_screen(crate::erd::geom::chip_center(&e));
    let (child, parent) = (&v.model.tables[r.from], &v.model.tables[r.to]);
    let (one, par) = (
        crate::erd::design::singular(&child.name),
        crate::erd::design::singular(&parent.name),
    );
    let fresh = v.rel_pop_fresh;
    v.rel_pop_fresh = false;
    let shown = crate::ui::dialog::popover(
        ui.ctx(),
        ui.scope_id().with("erd_view_rel"),
        crate::ui::dialog::Pin {
            at,
            bounds: v.canvas.view_rect(),
            fresh,
        },
        &format!("{}  Relation  {}", icon::LINK, r.cardinality.label()),
        320.0,
        |ui| {
            if let Some(j) = r.junction {
                ui.label(
                    RichText::new(format!("{}  ⇄  {}", child.name, parent.name))
                        .monospace()
                        .color(p.text),
                );
                let jn = v
                    .model
                    .tables
                    .get(j)
                    .map(|t| t.name.clone())
                    .unwrap_or_default();
                ui.label(
                    RichText::new(format!("many to many through the junction table {jn}"))
                        .color(p.text_dim),
                );
                return;
            }
            ui.label(
                RichText::new(format!(
                    "{}.{}  →  {}.{}",
                    child.name,
                    r.from_cols.join(", "),
                    parent.name,
                    r.to_cols.join(", ")
                ))
                .monospace()
                .color(p.text),
            );
            let a = if r.optional {
                format!("Each {one} has zero or one {par}")
            } else {
                format!("Each {one} has one {par}")
            };
            let b = if r.cardinality == crate::erd::model::Cardinality::OneToOne {
                format!("a {par} has at most one {one}")
            } else {
                format!("a {par} has many {}", child.name)
            };
            ui.label(RichText::new(format!("{a} · {b}")).color(p.text_dim));
            let dim = |s: String| RichText::new(s).size(FS_SMALL).color(p.text_faint);
            ui.label(dim(format!(
                "{} · on delete {} · on update {}",
                r.name,
                r.on_delete.to_lowercase(),
                r.on_update.to_lowercase()
            )));
            ui.add_space(S1);
            if w::primary_button(ui, true, icon::PENCIL_SIMPLE, "Edit in Design mode")
                .on_hover_text("seed a design from this schema and open this relation there")
                .clicked()
            {
                acts.push(ErdAct::EditRelation(child.qualified(), r.name.clone()));
            }
        },
    );
    if shown.close {
        v.rel_pop = None;
    }
}

/// X3 find path: with exactly two tables selected, highlight the shortest
/// chain of relations between them (the first clicked is the start) and
/// keep its JOIN ready.
fn update_path(v: &mut ErdView, quote: &dyn Fn(&str) -> String) {
    let sel: Vec<usize> = v.canvas.selected.iter().copied().collect();
    let (a, b) = match sel.as_slice() {
        [x, y] if v.mode == Mode::Diagram => {
            if v.canvas.anchor == Some(*y) {
                (*y, *x)
            } else {
                (*x, *y)
            }
        }
        _ => {
            v.canvas.path.clear();
            v.path_sql = None;
            return;
        }
    };
    match v.model.path(a, b) {
        Some(steps) => {
            v.canvas.path = steps.iter().map(|(k, _)| *k).collect();
            let mut chain = vec![v.model.tables[a].name.clone()];
            for &(k, forward) in &steps {
                let r = &v.model.relations[k];
                let at = if forward { r.to } else { r.from };
                chain.push(v.model.tables[at].name.clone());
            }
            v.path_sql = Some((v.model.join_sql(a, &steps, quote), chain));
        }
        None => {
            v.canvas.path.clear();
            v.path_sql = None;
        }
    }
}

/// X3: the side pane for two selected tables: the path and Copy JOIN.
fn path_card(ui: &mut egui::Ui, v: &mut ErdView, si: usize, acts: &mut Vec<ErdAct>) {
    let p = pal(ui);
    let sel: Vec<usize> = v.canvas.selected.iter().copied().collect();
    let names: Vec<String> = sel
        .iter()
        .map(|&i| v.model.tables[i].name.clone())
        .collect();
    ui.label(
        RichText::new(format!("{}  Path", icon::PATH))
            .family(semibold())
            .size(crate::ui::tokens::FS_HEADING)
            .color(p.text),
    );
    let Some((sql, chain)) = v.path_sql.clone() else {
        ui.label(
            RichText::new(format!(
                "{} and {} are not connected by foreign keys.",
                names[0], names[1]
            ))
            .color(p.text_dim),
        );
        return;
    };
    ui.label(
        RichText::new(format!(
            "{} join{}: {}",
            v.canvas.path.len(),
            if v.canvas.path.len() == 1 { "" } else { "s" },
            chain.join(" → ")
        ))
        .color(p.text_dim),
    );
    ui.add_space(S1);
    Frame::new()
        .fill(p.bg)
        .corner_radius(crate::ui::tokens::RADIUS)
        .inner_margin(Margin::same(S2 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(&sql).monospace().size(FS_SMALL).color(p.text));
        });
    ui.add_space(S1);
    ui.horizontal(|ui| {
        if w::primary_button(ui, true, icon::COPY, "Copy JOIN").clicked() {
            ui.ctx().copy_text(sql.clone());
        }
        if ui
            .button(format!("{}  New console", icon::FILE_SQL))
            .on_hover_text("open the JOIN in a new console (not run)")
            .clicked()
        {
            acts.push(ErdAct::JoinConsole(si, sql.clone()));
        }
    });
    ui.add_space(S2);
    ui.label(
        RichText::new("Shift-click another table to change the end; Esc clears.")
            .size(FS_SMALL)
            .color(p.text_faint),
    );
}

/// X3 present mode keys: toggle, ← / → step, Esc leaves.
fn present_keys(ui: &egui::Ui, v: &mut ErdView) {
    use crate::keymap::Cmd;
    let km = crate::keymap::of(ui.ctx());
    let (toggle, next, prev) = ui.input_mut(|i| {
        (
            km.consume(i, Cmd::ErdPresent),
            v.present.is_some() && km.consume(i, Cmd::ErdPresentNext),
            v.present.is_some() && km.consume(i, Cmd::ErdPresentPrev),
        )
    });
    if toggle {
        if v.present.is_some() {
            stop_present(v);
        } else {
            start_present(v);
        }
        return;
    }
    if v.present.is_some() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        stop_present(v);
        return;
    }
    if let Some(pr) = v.present.as_mut()
        && (next || prev)
        && !pr.order.is_empty()
    {
        let n = pr.order.len();
        pr.at = if next {
            (pr.at + 1) % n
        } else {
            (pr.at + n - 1) % n
        };
        pr.moving = true;
        v.canvas.selected = BTreeSet::from([pr.order[pr.at]]);
    }
}

/// Enter present mode at the selected table (or the first in reading order).
fn start_present(v: &mut ErdView) {
    if v.mode != Mode::Diagram || v.design_on || v.rects.is_empty() {
        return;
    }
    let mut order: Vec<usize> = (0..v.model.tables.len())
        .filter(|&i| !v.model.tables[i].hidden && i < v.rects.len())
        .collect();
    // Reading order: rows of cards top to bottom, then left to right.
    order.sort_by(|&a, &b| {
        let (ra, rb) = (v.rects[a], v.rects[b]);
        ((ra.min.y / 120.0).round() as i64, ra.min.x as i64)
            .cmp(&((rb.min.y / 120.0).round() as i64, rb.min.x as i64))
    });
    let at = v
        .canvas
        .selected
        .iter()
        .next()
        .and_then(|s| order.iter().position(|i| i == s))
        .unwrap_or(0);
    if let Some(&t) = order.get(at) {
        v.canvas.selected = BTreeSet::from([t]);
    }
    v.rel_pop = None;
    v.canvas.present = true;
    v.present = Some(Present {
        order,
        at,
        moving: true,
    });
}

fn stop_present(v: &mut ErdView) {
    v.present = None;
    v.canvas.present = false;
    v.canvas.fit_pending = true;
}

/// One frame of present mode: glide to the current table, draw the caption.
fn present_step(ui: &egui::Ui, v: &mut ErdView, canvas: Rect) {
    let p = pal(ui);
    let Some(pr) = v.present.as_mut() else {
        return;
    };
    let Some(&t) = pr.order.get(pr.at) else {
        return;
    };
    let r = v.rects[t];
    // The table and its neighbours, the table filling most of the height.
    let zoom = (canvas.height() * 0.42 / r.height())
        .min(canvas.width() * 0.3 / r.width())
        .clamp(0.7, 1.5);
    pr.moving = v.canvas.glide_to(r.center(), zoom);
    if pr.moving {
        ui.ctx().request_repaint();
    }
    let tb = &v.model.tables[t];
    let text = format!(
        "{}   {} / {}   ·   ← →  tables   ·   Esc  exit",
        tb.name,
        pr.at + 1,
        pr.order.len()
    );
    let g = ui
        .painter()
        .layout_no_wrap(text, egui::FontId::proportional(15.0), p.text);
    let size = g.size() + vec2(28.0, 14.0);
    let pill = Rect::from_center_size(
        egui::pos2(canvas.center().x, canvas.bottom() - S3 - size.y / 2.0),
        size,
    );
    ui.painter().rect_filled(pill, 16.0, p.surface);
    ui.painter().rect_stroke(
        pill,
        16.0,
        egui::Stroke::new(1.0, p.border_strong),
        egui::StrokeKind::Inside,
    );
    ui.painter()
        .galley(pill.center() - g.size() / 2.0, g, p.text);
}

/// W1b: a pill in the canvas corner saying which data source (in its
/// colour, with its dev / staging / prod group) and schema are drawn.
fn source_badge(ui: &egui::Ui, canvas: Rect, ds: &DataSource, schema: Option<&str>) {
    let p = pal(ui);
    let col = sources::src_color(ds);
    let mut text = ds.name.clone();
    if ds.group != Group::None {
        text.push_str(&format!("  ·  {}", ds.group.label().to_uppercase()));
    }
    if let Some(s) = schema {
        text.push_str(&format!("  ·  {s}"));
    }
    let font = egui::FontId::proportional(12.5);
    let galley = ui.painter().layout_no_wrap(text, font, p.text);
    let pad = vec2(10.0, 5.0);
    let dot = 8.0;
    let size = vec2(galley.size().x + dot + 6.0, galley.size().y) + pad * 2.0;
    let rect = Rect::from_min_size(canvas.min + vec2(S2, S2), size);
    let painter = ui.painter();
    painter.rect_filled(rect, 12.0, p.surface);
    painter.rect_stroke(
        rect,
        12.0,
        egui::Stroke::new(1.5, col),
        egui::StrokeKind::Inside,
    );
    let c = egui::pos2(rect.min.x + pad.x + dot / 2.0, rect.center().y);
    painter.circle_filled(c, dot / 2.0, col);
    painter.galley(
        egui::pos2(
            rect.min.x + pad.x + dot + 6.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        p.text,
    );
}

/// `~/Downloads/x.svg` for toasts.
fn home_label(path: &std::path::Path) -> String {
    let s = path.display().to_string();
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && s.starts_with(&h) => format!("~{}", &s[h.len()..]),
        _ => s,
    }
}

/// One statement DBreak built itself from quoted catalog names, placed at
/// byte `at` of the console: never re-split, so a `;` inside a quoted name
/// cannot turn it into two statements.
fn built_statement(text: &str, at: usize) -> sql::Statement {
    let body = text.trim_end().trim_end_matches(';').trim_end();
    sql::Statement {
        range: at..at + body.len(),
        text: body.to_owned(),
    }
}

/// Rows "Open with sample" fetches.
pub(super) const SAMPLE_LIMIT: usize = 50;

impl DBreakApp {
    /// ERD "Open with sample": `select * from t limit 50` added to the
    /// active console (of this source) and run there; rows show in Results.
    pub(super) fn erd_open_sample(&mut self, si: usize, schema: &str, name: &str) {
        self.console_for_source(si);
        let d = db::dialect(self.sources[si].ds.kind);
        let sql = format!(
            "select * from {}.{} limit {SAMPLE_LIMIT};",
            d.quote_ident(schema),
            d.quote_ident(name)
        );
        let at = self.ai_insert(&sql, assistant::InsertMode::End);
        self.run_statements(vec![built_statement(&sql, at)]);
        self.focus_tool = Some(Tab::Results);
        self.tool_collapse = Some(Some(false));
    }
}

fn table_menu(ui: &mut egui::Ui, si: usize, schema: &str, name: &str, acts: &mut Vec<ErdAct>) {
    let (s, n) = (schema.to_owned(), name.to_owned());
    if ui.button(format!("{}  Open table", icon::TABLE)).clicked() {
        acts.push(ErdAct::OpenTable(si, s.clone(), n.clone()));
        ui.close();
    }
    if ui
        .button(format!("{}  Open with sample", icon::ROWS))
        .on_hover_text(format!(
            "select * … limit {} in the console; rows in Results",
            SAMPLE_LIMIT
        ))
        .clicked()
    {
        acts.push(ErdAct::Sample(si, s.clone(), n.clone()));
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

/// Height of the ERD toolbar row.
const ERD_ROW_H: f32 = 26.0;

/// X11: what the ERD toolbar row shows at one collapse level (both the
/// diagram and the Design-mode row). Level 0 is the wide row; each level
/// gives up one more thing, in this order:
/// 1. the count (`n tables · m relations`, the design's name) moves into ⋯,
///    the file buttons (Export; Design mode: New, Open, Save, Compare)
///    keep only their icons and the pickers narrow,
/// 2. the Columns switch, the N:M / 1:N toggles and Re-layout move into ⋯,
/// 3. the other labels go (icons only, names in the tooltips),
/// 4. zoom − / % / + (and undo / redo in Design mode) move into ⋯,
/// 5. the Diagram | Graph switch and Hops (Design mode: Code and Close)
///    move into ⋯; the pickers narrow again,
/// 6. the data-source picker and Export (Design mode: Open and Compare)
///    move into ⋯;
///
/// leaving the schema picker, Design, Fit (New, Save, + Table), ⋯ and the
/// pane toggle; after that the right group wraps onto a second row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ErdBar {
    pub count_in_row: bool,
    pub file_labels: bool,
    pub extras_in_row: bool,
    pub labels: bool,
    pub zoom_in_row: bool,
    pub mode_in_row: bool,
    pub rare_in_row: bool,
    pub source_w: f32,
    pub schema_w: f32,
}

impl ErdBar {
    pub const LEVELS: usize = 7;

    pub fn at(level: usize) -> Self {
        let (source_w, schema_w) = match level {
            0 => (150.0, 110.0),
            1..=4 => (120.0, 90.0),
            _ => (96.0, 72.0),
        };
        Self {
            count_in_row: level < 1,
            file_labels: level < 1,
            extras_in_row: level < 2,
            labels: level < 3,
            zoom_in_row: level < 4,
            mode_in_row: level < 5,
            rare_in_row: level < 6,
            source_w,
            schema_w,
        }
    }
}

fn erd_toolbar(ui: &mut egui::Ui, v: &mut ErdView, targets: &Targets, acts: &mut Vec<ErdAct>) {
    let p = pal(ui);
    use crate::ui::fit::digits;
    let sig = egui::Id::unique((
        (v.design_on, v.mode == Mode::Graph, v.design.is_some()),
        matches!(v.scope, Scope::Focus { .. }),
        (
            digits(v.model.tables.len()),
            digits(v.model.relations.len()),
        ),
        // The zoom label's width class (`80 %` / `100 %`).
        digits((v.canvas.zoom * 100.0).round().max(0.0) as usize),
        // The design's name as its length, never its text.
        v.design
            .as_ref()
            .map(|d| (d.doc.name.chars().count(), digits(d.doc.tables.len()))),
    ))
    .value();
    crate::ui::fit::row(
        ui,
        egui::Id::unique("erd_toolbar"),
        sig,
        ErdBar::LEVELS,
        ERD_ROW_H,
        crate::ui::fit::Place::Edge,
        |ui, side, fit| {
            let bar = ErdBar::at(fit.level);
            ui.spacing_mut().item_spacing.x = S1 + 2.0;
            match side {
                crate::ui::fit::Side::Left => erd_left(ui, p, v, targets, acts, bar),
                crate::ui::fit::Side::Right if v.design_on => design_right(ui, p, v, bar),
                crate::ui::fit::Side::Right => erd_right(ui, p, v, acts, bar),
                crate::ui::fit::Side::Rest => {}
            }
        },
    );
}

/// A segment of the toolbar's small switches; true when clicked.
fn seg(ui: &mut egui::Ui, p: &Palette, on: bool, text: &str, tip: &str) -> bool {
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
}

/// `glyph label` with labels, else the glyph alone.
fn seg_text(bar: ErdBar, glyph: &str, label: &str) -> String {
    if bar.labels {
        format!("{glyph} {label}")
    } else {
        glyph.to_owned()
    }
}

fn set_mode(v: &mut ErdView, mode: Mode) {
    if v.mode == mode {
        return;
    }
    v.mode = mode;
    if mode == Mode::Graph && v.sim.is_none() {
        v.sim = Some(Sim::new(&v.model));
    }
    v.canvas.fit_pending = true;
}

fn set_hops(v: &mut ErdView, h: usize) {
    if let Scope::Focus { hops, .. } = &mut v.scope
        && *hops != h
    {
        *hops = h;
        v.built = 0;
        v.saved.clear();
    }
}

fn set_shown(v: &mut ErdView, s: Shown) {
    if v.shown != s {
        v.shown = s;
        v.relayout(false);
    }
}

/// The diagram's count line.
fn count_text(v: &ErdView) -> String {
    format!(
        "{} tables · {} relations",
        v.model.tables.len(),
        v.model.relations.len()
    )
}

/// The left group: pickers, Design, then the diagram (or Design) tools.
fn erd_left(
    ui: &mut egui::Ui,
    p: &Palette,
    v: &mut ErdView,
    targets: &Targets,
    acts: &mut Vec<ErdAct>,
    bar: ErdBar,
) {
    // W1b: where the diagram points; switching redraws at once.
    let current = targets
        .sources
        .iter()
        .find(|(id, _)| *id == v.source)
        .map(|(_, n)| n.clone())
        .unwrap_or_else(|| v.source.clone());
    if bar.rare_in_row {
        egui::ComboBox::from_id_salt(("erd_source", v.uid))
            .selected_text(format!("{}  {current}", icon::DATABASE))
            .width(bar.source_w)
            .show_ui(ui, |ui| {
                v.egui.combo_popup(ui);
                source_items(ui, &v.source, targets, acts);
            })
            .response
            .on_hover_text(format!("data source of this diagram: {current}"));
    }
    let schema = v.scope.schema().unwrap_or("…").to_owned();
    egui::ComboBox::from_id_salt(("erd_schema", v.uid))
        .selected_text(format!("{}  {schema}", icon::FOLDER_SIMPLE))
        .width(bar.schema_w)
        .show_ui(ui, |ui| {
            v.egui.combo_popup(ui);
            for s in &targets.schemas {
                let on = v.scope == Scope::Schema(s.clone());
                if ui.selectable_label(on, s).clicked() {
                    acts.push(ErdAct::Schema(s.clone()));
                }
            }
        })
        .response
        .on_hover_text(format!(
            "schema shown: {schema} (positions are kept per schema)"
        ));
    w::vsep(ui);
    // W3a: Design mode toggle.
    if seg(
        ui,
        p,
        v.design_on,
        &seg_text(bar, icon::PENCIL_RULER, "Design"),
        "design mode: edit tables, columns and FKs, get the DDL",
    ) {
        v.design_on = !v.design_on;
        v.mode = Mode::Diagram;
        v.canvas.selected.clear();
        v.canvas.fit_pending = true;
    }
    if v.design_on {
        design_tools(ui, p, v, targets, acts, bar);
        return;
    }
    if bar.mode_in_row {
        w::toolbar_group(ui, |ui| {
            if seg(
                ui,
                p,
                v.mode == Mode::Diagram,
                &seg_text(bar, icon::GRAPH, "Diagram"),
                "Diagram: tables with columns",
            ) {
                set_mode(v, Mode::Diagram);
            }
            if seg(
                ui,
                p,
                v.mode == Mode::Graph,
                &seg_text(bar, icon::SHARE_NETWORK, "Graph"),
                "Graph: tables as circles sized by rows, FK edges",
            ) {
                set_mode(v, Mode::Graph);
            }
        });
    }
    if v.mode == Mode::Diagram && bar.extras_in_row {
        w::toolbar_group(ui, |ui| {
            ui.label(RichText::new("Columns").size(12.0).color(p.text_faint));
            for (s, label) in [(Shown::All, "All"), (Shown::Keys, "Keys only")] {
                if seg(ui, p, v.shown == s, label, "show columns") {
                    set_shown(v, s);
                }
            }
        });
        nm_toggles(ui, v, false);
    }
    if bar.mode_in_row
        && let Scope::Focus { hops, .. } = &v.scope
    {
        let h = *hops;
        w::toolbar_group(ui, |ui| {
            ui.label(RichText::new("Hops").size(12.0).color(p.text_faint));
            for n in 1..=3 {
                if seg(
                    ui,
                    p,
                    h == n,
                    &n.to_string(),
                    "neighbours this many relations away",
                ) {
                    set_hops(v, n);
                }
            }
        });
    }
    w::vsep(ui);
    w::toolbar_group(ui, |ui| {
        if bar.zoom_in_row {
            zoom_buttons(ui, v, true);
        }
        if tool_btn(
            ui,
            !bar.labels,
            true,
            icon::CORNERS_OUT,
            "Fit",
            "fit everything (F)",
        )
        .clicked()
        {
            v.canvas.fit_pending = true;
        }
    });
    if bar.extras_in_row && relayout_button(ui, v, true) {
        acts.push(ErdAct::Save);
    }
    // X3: everything that does not fit, plus present mode.
    let r = w::icon_button(
        ui,
        icon::DOTS_THREE,
        "more: view, columns, N:M, zoom, re-layout, present",
    );
    egui::Popup::menu(&r)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            if !bar.count_in_row {
                ui.label(
                    RichText::new(count_text(v))
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
                ui.separator();
            }
            if !bar.mode_in_row {
                ui.label(RichText::new("View").size(FS_SMALL).color(p.text_faint));
                for (m, label) in [(Mode::Diagram, "Diagram"), (Mode::Graph, "Graph")] {
                    if ui.radio(v.mode == m, label).clicked() {
                        set_mode(v, m);
                    }
                }
                if let Scope::Focus { hops, .. } = &v.scope {
                    let h = *hops;
                    ui.label(RichText::new("Hops").size(FS_SMALL).color(p.text_faint));
                    ui.horizontal(|ui| {
                        for n in 1..=3 {
                            if ui.radio(h == n, n.to_string()).clicked() {
                                set_hops(v, n);
                            }
                        }
                    });
                }
                ui.separator();
            }
            if v.mode == Mode::Diagram {
                ui.label(RichText::new("Columns").size(FS_SMALL).color(p.text_faint));
                for (s, label) in [(Shown::All, "All columns"), (Shown::Keys, "Keys only")] {
                    if ui.radio(v.shown == s, label).clicked() {
                        set_shown(v, s);
                    }
                }
                ui.separator();
                if ui
                    .checkbox(&mut v.collapse_nm, "Collapse N:M junction tables")
                    .changed()
                {
                    v.built = 0;
                }
                ui.checkbox(&mut v.canvas.chips, "Cardinality labels (1:N)");
                ui.separator();
            }
            if !bar.zoom_in_row {
                ui.horizontal(|ui| zoom_buttons(ui, v, true));
                ui.separator();
            }
            if !bar.rare_in_row {
                ui.menu_button(format!("{}  Data source", icon::DATABASE), |ui| {
                    source_items(ui, &v.source, targets, acts);
                });
                export_items(ui, acts);
                ui.separator();
            }
            if relayout_button(ui, v, false) {
                acts.push(ErdAct::Save);
                ui.close();
            }
            if ui
                .add_enabled(
                    v.mode == Mode::Diagram,
                    egui::Button::new(format!("{}  Present", icon::PRESENTATION)),
                )
                .on_hover_text(crate::keymap::hint(
                    ui.ctx(),
                    "full-canvas walk through the tables",
                    crate::keymap::Cmd::ErdPresent,
                ))
                .clicked()
            {
                start_present(v);
                ui.close();
            }
            ui.label(
                RichText::new("Select two tables to see the path between them.")
                    .size(FS_SMALL)
                    .color(p.text_faint),
            );
        });
}

/// Zoom out, the zoom percentage (click = 100 %) when `pct`, zoom in.
fn zoom_buttons(ui: &mut egui::Ui, v: &mut ErdView, pct: bool) {
    if w::icon_button(ui, icon::MAGNIFYING_GLASS_MINUS, "zoom out (-)").clicked() {
        v.canvas.zoom_by(0.8, None);
    }
    if pct {
        let pct = format!("{:.0} %", v.canvas.zoom * 100.0);
        if ui
            .add(egui::Button::new(RichText::new(pct).size(12.0)).frame_when_inactive(false))
            .on_hover_text("actual size (100 %)")
            .clicked()
        {
            v.canvas.reset_zoom();
        }
    }
    if w::icon_button(ui, icon::MAGNIFYING_GLASS_PLUS, "zoom in (+)").clicked() {
        v.canvas.zoom_by(1.25, None);
    }
}

/// The right group of the diagram row: count, Export, the pane toggle.
fn erd_right(ui: &mut egui::Ui, p: &Palette, v: &mut ErdView, acts: &mut Vec<ErdAct>, bar: ErdBar) {
    if bar.count_in_row {
        ui.label(
            RichText::new(count_text(v))
                .size(FS_SMALL)
                .color(p.text_faint),
        );
    }
    if bar.rare_in_row {
        let r = tool_btn(
            ui,
            !bar.file_labels,
            true,
            icon::EXPORT,
            "Export…",
            "save as SVG, PNG or PlantUML",
        );
        egui::Popup::menu(&r).show(|ui| export_items(ui, acts));
    }
    w::icon_toggle(ui, &mut v.side, icon::SIDEBAR_SIMPLE, "details pane");
}

/// The data sources a diagram can point at (the picker, or ⋯).
fn source_items(ui: &mut egui::Ui, source: &str, targets: &Targets, acts: &mut Vec<ErdAct>) {
    for (id, name) in &targets.sources {
        if ui.selectable_label(id == source, name).clicked() {
            acts.push(ErdAct::Source(id.clone()));
            ui.close();
        }
    }
}

/// Export as SVG / PNG (the Export button's menu, or ⋯ when it moved).
fn export_items(ui: &mut egui::Ui, acts: &mut Vec<ErdAct>) {
    if ui
        .button(format!("{}  Export SVG…", icon::FILE_SVG))
        .clicked()
    {
        acts.push(ErdAct::Export(false));
        ui.close();
    }
    if ui
        .button(format!("{}  Export PNG (2×)…", icon::FILE_PNG))
        .clicked()
    {
        acts.push(ErdAct::Export(true));
        ui.close();
    }
    if ui
        .button(format!("{}  Export PlantUML…", icon::FILE_CODE))
        .on_hover_text("entities per schema + crow's-foot relations (.puml)")
        .clicked()
    {
        acts.push(ErdAct::ExportPlantUml);
        ui.close();
    }
}

/// The saved designs of the workspace (the Open button's menu, or ⋯).
fn open_items(ui: &mut egui::Ui, targets: &Targets, acts: &mut Vec<ErdAct>) {
    for n in &targets.designs {
        if ui.button(n).clicked() {
            acts.push(ErdAct::Design(design::DesignAct::Open(n.clone())));
            ui.close();
        }
    }
}

/// The right group of the Design-mode row: the design's name, the pane
/// toggle.
fn design_right(ui: &mut egui::Ui, p: &Palette, v: &mut ErdView, bar: ErdBar) {
    if bar.count_in_row
        && let Some(ds) = &v.design
    {
        ui.label(
            RichText::new(format!("{} · {} tables", ds.doc.name, ds.doc.tables.len()))
                .size(FS_SMALL)
                .color(p.text_faint),
        );
    }
    w::icon_toggle(
        ui,
        &mut v.side,
        icon::SIDEBAR_SIMPLE,
        "details + pending DDL",
    );
}

/// X3: an icon + label toolbar button that keeps only its icon when narrow.
fn tool_btn(
    ui: &mut egui::Ui,
    narrow: bool,
    enabled: bool,
    glyph: &str,
    label: &str,
    tip: &str,
) -> egui::Response {
    if narrow {
        w::icon_button_enabled(ui, enabled, glyph, &format!("{label} — {tip}"))
    } else {
        w::icon_label_button(ui, enabled, glyph, label, tip)
    }
}

/// Re-layout (toolbar button or menu row); true when positions changed
/// and should be saved.
fn relayout_button(ui: &mut egui::Ui, v: &mut ErdView, toolbar: bool) -> bool {
    let tip = "forget dragged positions and lay the diagram out again";
    let clicked = if toolbar {
        w::icon_label_button(ui, true, icon::ARROWS_CLOCKWISE, "Re-layout", tip).clicked()
    } else {
        ui.button(format!("{}  Re-layout", icon::ARROWS_CLOCKWISE))
            .on_hover_text(tip)
            .clicked()
    };
    if !clicked {
        return false;
    }
    v.canvas.fit_pending = true;
    if v.mode == Mode::Graph {
        v.sim = Some(Sim::new(&v.model));
        false
    } else {
        v.relayout(true);
        true
    }
}

/// Details of the selected table: actions, columns, indexes, constraints,
/// relations both ways.
fn side_pane(ui: &mut egui::Ui, v: &mut ErdView, si: usize, acts: &mut Vec<ErdAct>) {
    let p = pal(ui);
    if v.canvas.selected.len() == 2 {
        path_card(ui, v, si, acts);
        return;
    }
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
                        .size(crate::ui::tokens::FS_HEADING)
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
                    .button(format!("{}  Open with sample", icon::ROWS))
                    .on_hover_text(format!(
                        "select * … limit {SAMPLE_LIMIT} in the console; rows in Results"
                    ))
                    .clicked()
                {
                    acts.push(ErdAct::Sample(si, t.schema.clone(), t.name.clone()));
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
                            let kind = k.kind.badge();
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
                        let card = r.cardinality.label();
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
    #[cfg(feature = "demo")]
    /// Demo modes `erd`, `erd-light`, `erd-focus`, `graph`, `erd-export`: the
    /// `shop` schema with `shop.orders` selected. `erd-export` writes the
    /// SVG to `$DBREAK_ERD_OUT` (default `docs/screenshots/v4-erd.svg`) and
    /// quits.
    pub(super) fn erd_demo(&mut self, ctx: &egui::Context, mode: &str) {
        match self.demo_state {
            DemoStep::Start => {
                let has_shop = |s: &SourceState| s.tables.iter().any(|t| t.schema == "shop");
                // W1b `erd`: wait for both demo sources, draw the prod one.
                let want_prod = mode == "erd" && self.sources.len() > 1;
                let Some(si) = self
                    .sources
                    .iter()
                    .position(|s| has_shop(s) && (!want_prod || s.ds.group == Group::Prod))
                else {
                    return;
                };
                if mode == "erd-light" {
                    self.select_theme(ctx, "dbreak-light");
                }
                // X11 `narrow-erd`: the Assistant docked beside the diagram
                // leaves the ERD toolbar a narrow leaf (Fake provider, idle).
                if mode == "narrow-erd" {
                    self.show_assistant = true;
                }
                self.show_log = false;
                // W1b: the diagram gets the height; the empty tool window folds.
                self.tool_collapse = Some(Some(true));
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
                self.demo_state = DemoStep::Step(1);
            }
            DemoStep::Step(1) => {
                if !self.erd.views.last().is_some_and(ErdView::settled) {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    return;
                }
                if mode == "erd-export" {
                    let svg = self
                        .erd
                        .views
                        .last()
                        .map(|v| v.svg(crate::ui::tokens::active()));
                    let out = crate::env::var("ERD_OUT")
                        .unwrap_or_else(|| "docs/screenshots/v4-erd.svg".into());
                    if let Some(svg) = svg {
                        match std::fs::write(&out, &svg) {
                            Ok(()) => tracing::info!("ERD SVG written to {out}"),
                            Err(e) => tracing::error!("ERD SVG not written: {e}"),
                        }
                        if let Some(png) = crate::env::var("ERD_PNG") {
                            match crate::erd::png::from_svg(
                                &svg,
                                2.0,
                                &crate::ui::fonts::FONT_FILES,
                            ) {
                                Ok(bytes) => {
                                    std::fs::write(&png, bytes).log_warn("write the ERD PNG");
                                }
                                Err(e) => tracing::error!("ERD PNG not written: {e}"),
                            }
                        }
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                if mode == "erd-path" || mode == "erd-present" {
                    // X3: path customers → products, or present at orders.
                    let v = self.erd.views.last_mut().expect("erd");
                    if mode == "erd-path" {
                        let a = v.model.find("shop.customers");
                        let b = v.model.find("shop.products");
                        if let (Some(a), Some(b)) = (a, b) {
                            v.canvas.selected = BTreeSet::from([a, b]);
                            v.canvas.anchor = Some(a);
                            v.side = true;
                        }
                    } else {
                        start_present(v);
                    }
                    v.frames = 0;
                    self.demo_state = DemoStep::Step(2);
                    return;
                }
                self.demo_state = DemoStep::Ready;
            }
            DemoStep::Step(2) => {
                let done =
                    self.erd.views.last().is_some_and(|v| {
                        v.frames > 8 && v.present.as_ref().is_none_or(|p| !p.moving)
                    });
                if done {
                    self.demo_state = DemoStep::Ready;
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
            }
            _ => {}
        }
    }
}

/// X3: "N:M" (junction tables as one line) and "1:N" (cardinality chips
/// on the lines) toggles.
fn nm_toggles(ui: &mut egui::Ui, v: &mut ErdView, design: bool) {
    w::toolbar_group(ui, |ui| {
        if w::icon_label_button(
            ui,
            true,
            if v.collapse_nm {
                icon::CHECK_SQUARE
            } else {
                icon::SQUARE
            },
            "N:M",
            "collapse junction tables into one many-to-many line",
        )
        .clicked()
        {
            v.collapse_nm = !v.collapse_nm;
            if !design {
                v.built = 0;
            }
        }
        if w::icon_label_button(
            ui,
            true,
            if v.canvas.chips {
                icon::CHECK_SQUARE
            } else {
                icon::SQUARE
            },
            "1:N",
            "cardinality labels on the lines (click one to edit)",
        )
        .clicked()
        {
            v.canvas.chips = !v.canvas.chips;
        }
    });
}

/// W3a: the Design-mode part of the toolbar's left group (X11: collapses
/// with the row, see [`ErdBar`]).
fn design_tools(
    ui: &mut egui::Ui,
    p: &Palette,
    v: &mut ErdView,
    targets: &Targets,
    acts: &mut Vec<ErdAct>,
    bar: ErdBar,
) {
    use super::design::DesignAct;
    let narrow = !bar.file_labels;
    w::vsep(ui);
    let r = tool_btn(
        ui,
        narrow,
        true,
        icon::FILE_PLUS,
        "New…",
        "new design: blank or from the schema",
    );
    egui::Popup::menu(&r)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let id = ui.make_persistent_id("design_new_name");
            let mut name: String = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
            ui.add(
                egui::TextEdit::singleline(&mut name)
                    .hint_text(w::hint("design name"))
                    .desired_width(180.0),
            );
            if ui
                .button(format!("{}  Blank design", icon::FILE_PLUS))
                .clicked()
            {
                acts.push(ErdAct::Design(DesignAct::New(name.clone())));
                ui.close();
            }
            if ui
                .button(format!("{}  From current schema", icon::GRAPH))
                .clicked()
            {
                acts.push(ErdAct::Design(DesignAct::Seed));
                ui.close();
            }
            ui.separator();
            if ui
                .button(format!("{}  From SQL file…", icon::FILE_SQL))
                .on_hover_text("CREATE TABLE / ALTER … read into a design (never run)")
                .clicked()
            {
                acts.push(ErdAct::Design(DesignAct::FromSql(None)));
                ui.close();
            }
            if ui
                .button(format!(
                    "{}  Import migrations…",
                    icon::CLOCK_COUNTER_CLOCKWISE
                ))
                .on_hover_text("a migration folder: a design per step + a timeline")
                .clicked()
            {
                acts.push(ErdAct::Design(DesignAct::Migrations));
                ui.close();
            }
            ui.data_mut(|d| d.insert_temp(id, name));
        });
    if bar.rare_in_row {
        let r = tool_btn(
            ui,
            narrow,
            !targets.designs.is_empty(),
            icon::FOLDER_OPEN,
            "Open",
            "open a saved design of this workspace",
        );
        egui::Popup::menu(&r).show(|ui| open_items(ui, targets, acts));
    }
    if v.design.is_some() && bar.extras_in_row {
        nm_toggles(ui, v, true);
    }
    let Some(ds) = v.design.as_mut() else {
        return;
    };
    if tool_btn(
        ui,
        narrow,
        true,
        icon::FLOPPY_DISK,
        "Save",
        "save the design (.design.json)",
    )
    .clicked()
    {
        acts.push(ErdAct::Design(DesignAct::Save));
    }
    let compare_tip = "compare design with a schema: differences + migration script";
    if bar.rare_in_row
        && tool_btn(ui, narrow, true, icon::GIT_DIFF, "Compare…", compare_tip).clicked()
    {
        acts.push(ErdAct::Design(DesignAct::Compare));
    }
    // X4: the DBML code pane + the file / export overflow.
    let code_tip = crate::keymap::hint(
        ui.ctx(),
        "DBML code beside the diagram",
        crate::keymap::Cmd::ErdCodePane,
    );
    if bar.mode_in_row {
        let t = RichText::new(seg_text(bar, icon::CODE, "Code"))
            .size(12.0)
            .color(if v.code_on { p.on_accent } else { p.text });
        if ui
            .add(
                egui::Button::new(t)
                    .fill(if v.code_on { p.accent } else { p.bg })
                    .min_size(vec2(0.0, 22.0)),
            )
            .on_hover_text(&code_tip)
            .clicked()
        {
            acts.push(ErdAct::Design(DesignAct::ToggleCode));
        }
    }
    let r = w::icon_button(
        ui,
        icon::DOTS_THREE,
        "more: DBML / Mermaid import and export, migrations, snapshots, export",
    );
    egui::Popup::menu(&r).show(|ui| {
        if !bar.count_in_row {
            ui.label(
                RichText::new(format!("{} · {} tables", ds.doc.name, ds.doc.tables.len()))
                    .size(FS_SMALL)
                    .color(p.text_faint),
            );
            ui.separator();
        }
        if !bar.rare_in_row {
            ui.menu_button(format!("{}  Data source", icon::DATABASE), |ui| {
                source_items(ui, &v.source, targets, acts);
            });
            if targets.designs.is_empty() {
                ui.add_enabled(
                    false,
                    egui::Button::new(format!("{}  Open design", icon::FOLDER_OPEN)),
                )
                .on_disabled_hover_text("no saved designs in this workspace");
            } else {
                ui.menu_button(format!("{}  Open design", icon::FOLDER_OPEN), |ui| {
                    open_items(ui, targets, acts);
                });
            }
            if ui
                .button(format!("{}  Compare…", icon::GIT_DIFF))
                .on_hover_text(compare_tip)
                .clicked()
            {
                acts.push(ErdAct::Design(DesignAct::Compare));
                ui.close();
            }
            ui.separator();
        }
        if !bar.mode_in_row {
            if ui
                .selectable_label(v.code_on, format!("{}  DBML code pane", icon::CODE))
                .on_hover_text(&code_tip)
                .clicked()
            {
                acts.push(ErdAct::Design(DesignAct::ToggleCode));
                ui.close();
            }
            if ui
                .button(format!("{}  Close design", icon::X))
                .on_hover_text("close this design (it stays saved)")
                .clicked()
            {
                acts.push(ErdAct::Design(DesignAct::Close));
                ui.close();
            }
            ui.separator();
        }
        if !bar.extras_in_row {
            ui.checkbox(&mut v.collapse_nm, "Collapse N:M junction tables");
            ui.checkbox(&mut v.canvas.chips, "Cardinality labels (1:N)");
            ui.separator();
        }
        if !bar.zoom_in_row {
            ui.horizontal(|ui| {
                if ui
                    .button(icon::ARROW_U_UP_LEFT)
                    .on_hover_text(crate::keymap::hint(
                        ui.ctx(),
                        "undo",
                        crate::keymap::Cmd::ErdUndo,
                    ))
                    .clicked()
                {
                    ds.undo();
                }
                if ui
                    .button(icon::ARROW_U_UP_RIGHT)
                    .on_hover_text(crate::keymap::hint(
                        ui.ctx(),
                        "redo",
                        crate::keymap::Cmd::ErdRedo,
                    ))
                    .clicked()
                {
                    ds.redo();
                }
                ui.separator();
                if w::icon_button(ui, icon::MAGNIFYING_GLASS_MINUS, "zoom out (-)").clicked() {
                    v.canvas.zoom_by(0.8, None);
                }
                if w::icon_button(ui, icon::MAGNIFYING_GLASS_PLUS, "zoom in (+)").clicked() {
                    v.canvas.zoom_by(1.25, None);
                }
            });
            ui.separator();
        }
        let items: [(&str, &str, DesignAct); 5] = [
            (
                icon::FILE_ARROW_UP,
                "Import .dbml…",
                DesignAct::ImportDbml(None),
            ),
            (
                icon::FILE_ARROW_DOWN,
                "Export .dbml…",
                DesignAct::ExportDbml,
            ),
            (icon::COPY, "Copy as DBML", DesignAct::CopyDbml),
            (
                icon::COPY,
                "Copy as Mermaid erDiagram",
                DesignAct::CopyMermaid,
            ),
            (
                icon::DOWNLOAD_SIMPLE,
                "Save Mermaid .mmd…",
                DesignAct::SaveMermaid,
            ),
        ];
        for (glyph, label, act) in items {
            if ui.button(format!("{glyph}  {label}")).clicked() {
                acts.push(ErdAct::Design(act));
                ui.close();
            }
        }
        if ui
            .button(format!("{}  Generate data…", icon::MAGIC_WAND))
            .on_hover_text(
                "test rows for the design's tables (preview first, nothing runs by itself)",
            )
            .clicked()
        {
            acts.push(ErdAct::Design(DesignAct::Generate));
            ui.close();
        }
        // X5: migrations + snapshots.
        ui.separator();
        if ui
            .button(format!("{}  Export migration…", icon::FILE_SQL))
            .on_hover_text("the Pending DDL as a new migration file (up + down)")
            .clicked()
        {
            acts.push(ErdAct::Design(DesignAct::ExportMigration));
            ui.close();
        }
        if ui
            .button(format!(
                "{}  Import migrations…",
                icon::CLOCK_COUNTER_CLOCKWISE
            ))
            .clicked()
        {
            acts.push(ErdAct::Design(DesignAct::Migrations));
            ui.close();
        }
        ui.horizontal(|ui| {
            let id = ui.make_persistent_id("design_snapshot_label");
            let mut label: String = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
            ui.add(
                egui::TextEdit::singleline(&mut label)
                    .hint_text(w::hint("snapshot label"))
                    .desired_width(130.0),
            );
            if ui
                .button(format!("{}  Snapshot", icon::CAMERA))
                .on_hover_text("save a timestamped copy of this design")
                .clicked()
            {
                acts.push(ErdAct::Design(DesignAct::Snapshot(label.clone())));
                label.clear();
                ui.close();
            }
            ui.data_mut(|d| d.insert_temp(id, label));
        });
        if targets.snapshots.is_empty() {
            ui.add_enabled(
                false,
                egui::Button::new(format!("{}  Compare with snapshot", icon::GIT_DIFF)),
            )
            .on_disabled_hover_text("no snapshots of this design yet");
        } else {
            ui.menu_button(format!("{}  Compare with snapshot", icon::GIT_DIFF), |ui| {
                for (label, path) in &targets.snapshots {
                    if ui.button(label).clicked() {
                        acts.push(ErdAct::Design(DesignAct::CompareSnapshot(path.clone())));
                        ui.close();
                    }
                }
            });
        }
        ui.separator();
        export_items(ui, acts);
    });
    w::vsep(ui);
    let armed = ds.placing;
    let t = RichText::new(seg_text(bar, icon::PLUS, "Table"))
        .size(12.0)
        .color(if armed { p.on_accent } else { p.text });
    if ui
        .add(
            egui::Button::new(t)
                .fill(if armed { p.accent } else { p.bg })
                .min_size(vec2(0.0, 22.0)),
        )
        .on_hover_text("new table: then click on the canvas to place it")
        .clicked()
    {
        ds.placing = !ds.placing;
    }
    if ds.placing && ui.input(|i| i.key_pressed(Key::Escape)) {
        ds.placing = false;
    }
    if bar.zoom_in_row {
        w::toolbar_group(ui, |ui| {
            if w::icon_button(
                ui,
                icon::ARROW_U_UP_LEFT,
                &crate::keymap::hint(ui.ctx(), "undo", crate::keymap::Cmd::ErdUndo),
            )
            .clicked()
            {
                ds.undo();
            }
            if w::icon_button(
                ui,
                icon::ARROW_U_UP_RIGHT,
                &crate::keymap::hint(ui.ctx(), "redo", crate::keymap::Cmd::ErdRedo),
            )
            .clicked()
            {
                ds.redo();
            }
        });
    }
    w::toolbar_group(ui, |ui| {
        if bar.zoom_in_row {
            zoom_buttons(ui, v, false);
        }
        if w::icon_button(ui, icon::CORNERS_OUT, "fit everything (F)").clicked() {
            v.canvas.fit_pending = true;
        }
    });
    if bar.mode_in_row
        && w::icon_button(ui, icon::X, "close this design (it stays saved)").clicked()
    {
        acts.push(ErdAct::Design(DesignAct::Close));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erd_select_with_hostile_mysql_names_is_one_statement() {
        let d = dbreak_core::dialect::dialect(dbreak_core::model::Engine::Mysql);
        let text = format!(
            "select * from {}.{} limit {SAMPLE_LIMIT};",
            d.quote_ident("shop"),
            d.quote_ident("a;drop table users;-- :x`")
        );
        let st = built_statement(&text, 7);
        assert_eq!(format!("{};", st.text), text);
        assert_eq!(st.range, 7..7 + st.text.len());
        // The splitter and the parameter scan agree with what was built.
        let parts = sql::split(&text);
        assert_eq!(parts.len(), 1, "{parts:?}");
        assert_eq!(parts[0].text, st.text);
        assert!(sql::parameters(&st.text).is_empty());
    }

    #[test]
    fn erd_bar_gives_up_one_thing_per_level() {
        let rows: Vec<ErdBar> = (0..ErdBar::LEVELS).map(ErdBar::at).collect();
        let wide = rows[0];
        assert!(wide.count_in_row && wide.extras_in_row && wide.labels);
        assert!(wide.zoom_in_row && wide.mode_in_row);
        for pair in rows.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!(a != b, "level {a:?} and {b:?} draw the same row");
            assert!(a.count_in_row >= b.count_in_row);
            assert!(a.file_labels >= b.file_labels);
            assert!(a.extras_in_row >= b.extras_in_row);
            assert!(a.labels >= b.labels);
            assert!(a.zoom_in_row >= b.zoom_in_row);
            assert!(a.mode_in_row >= b.mode_in_row);
            assert!(a.rare_in_row >= b.rare_in_row);
            assert!(a.source_w >= b.source_w && a.schema_w >= b.schema_w);
        }
        // Labels go before anything that is not a label moves into ⋯
        // except the count and the extras.
        let b = ErdBar::at(2);
        assert!(b.labels && b.zoom_in_row && b.mode_in_row);
        let last = ErdBar::at(ErdBar::LEVELS - 1);
        assert!(!last.mode_in_row && !last.zoom_in_row && !last.labels);
        assert!(!last.rare_in_row);
    }

    #[test]
    fn erd_tab_title_names_source_and_schema() {
        assert_eq!(Scope::Default.tab_title("dev"), "ERD · dev");
        assert_eq!(
            Scope::Schema("shop".into()).tab_title("breakfast-prod"),
            "ERD · breakfast-prod / shop"
        );
        let focus = Scope::Focus {
            table: "shop.orders".into(),
            hops: 2,
        };
        assert_eq!(focus.tab_title("dev"), "ERD · dev / shop · orders ±2");
        assert_eq!(focus.schema(), Some("shop"));
        assert_eq!(Scope::Default.schema(), None);
    }

    #[test]
    fn positions_file_is_per_source_and_scope_key_per_schema() {
        let ws = std::path::Path::new("ws");
        assert_ne!(pos_path(ws, "dev"), pos_path(ws, "prod"));
        assert_eq!(pos_path(ws, "a/b"), ws.join("erd").join("a_b.json"));
        assert_ne!(
            Scope::Schema("public".into()).key(),
            Scope::Schema("shop".into()).key()
        );
    }
}
