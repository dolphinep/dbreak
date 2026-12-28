//! X5: migration folders in the ERD. `Import migrations…` reads a folder
//! (Flyway, golang-migrate, sqlx, dbmate, diesel, Liquibase formatted SQL,
//! Prisma or plain numbered files), applies every migration in memory to an
//! empty design and lists what each one did. "Open timeline" opens the last
//! snapshot as a design (HEAD, editable) with a slider over the snapshots
//! (read-only). Nothing here touches a database.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use egui::{Frame, Margin, Rect, RichText, Sense, vec2};

use super::design::DesignState;
use super::*;
use crate::driver::Engine;
use crate::erd::design::Design;
use crate::erd::sqlimport::export::{self, NewMigration};
use crate::erd::sqlimport::layouts::{self, Migration, SourceFile, Tool};
use crate::erd::sqlimport::timeline::{self, Status, Timeline};
use crate::erd::sqlimport::{self as sqlimport, Severity};
use crate::ui::canvas::{Mark, Marks};

/// Seconds per step while the timeline plays.
const PLAY_STEP: f64 = 0.8;

/// The `Import migrations…` window.
pub(super) struct MigrationsDlg {
    /// The ERD view it opens into.
    pub view: u64,
    pub folder: Option<PathBuf>,
    files: Vec<SourceFile>,
    pub tool: Tool,
    detected: Tool,
    pub engine: Engine,
    /// The view's data source: its engine and default schema.
    home: Option<(Engine, String)>,
    guessed: Option<Engine>,
    migrations: Vec<Migration>,
    pub timeline: Option<Timeline>,
    pub skip: BTreeSet<usize>,
    sel: Option<usize>,
    error: Option<String>,
    /// Milliseconds the last build took.
    took: f64,
}

impl MigrationsDlg {
    pub fn new(view: u64, home: Option<(Engine, String)>) -> Self {
        let engine = home.as_ref().map_or(Engine::Postgres, |h| h.0);
        Self {
            home,
            view,
            folder: None,
            files: Vec::new(),
            tool: Tool::Plain,
            detected: Tool::Plain,
            engine,
            guessed: None,
            migrations: Vec::new(),
            timeline: None,
            skip: BTreeSet::new(),
            sel: None,
            error: None,
            took: 0.0,
        }
    }

    #[cfg(feature = "demo")]
    /// Select row `i` (its warnings show below the list).
    pub fn select(&mut self, i: usize) {
        self.sel = Some(i);
    }

    /// Read `path` (a folder), detect its tool and build the timeline.
    pub fn load(&mut self, path: &Path) {
        self.folder = Some(path.to_path_buf());
        self.skip.clear();
        self.sel = None;
        match layouts::read_folder(path) {
            Ok(files) => {
                self.detected = layouts::detect(&files);
                self.tool = self.detected;
                self.guessed = layouts::guess_engine(&files);
                if let Some(e) = self.guessed {
                    self.engine = e;
                }
                self.files = files;
                self.collect();
            }
            Err(e) => {
                self.files.clear();
                self.migrations.clear();
                self.timeline = None;
                self.error = Some(format!("not read: {e}"));
            }
        }
    }

    /// Order the files as migrations of `self.tool`, then build.
    fn collect(&mut self) {
        match layouts::collect(self.tool, &self.files) {
            Ok(m) if m.is_empty() => {
                self.migrations = m;
                self.timeline = None;
                self.error = Some(format!(
                    "no {} migrations in this folder",
                    self.tool.label()
                ));
            }
            Ok(m) => {
                self.migrations = m;
                self.error = None;
                self.build();
            }
            Err(e) => {
                self.migrations.clear();
                self.timeline = None;
                self.error = Some(e.to_string());
            }
        }
    }

    fn build(&mut self) {
        let t0 = std::time::Instant::now();
        let name = self.name();
        let t = timeline::build(
            &name,
            self.engine,
            &schema_for(self.engine, self.home.as_ref()),
            self.tool,
            &self.migrations,
            &self.skip,
        );
        self.took = t0.elapsed().as_secs_f64() * 1000.0;
        // Show the first step with something to say.
        if self.sel.is_none() {
            self.sel = t.steps.iter().position(|s| s.status != Status::Applied);
        }
        self.timeline = Some(t);
    }

    /// Design name: the folder's name (its parent's when it is `migrations`).
    pub fn name(&self) -> String {
        let Some(f) = &self.folder else {
            return "migrations".into();
        };
        let leaf = |p: &Path| {
            p.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let own = leaf(f);
        let generic = matches!(
            own.as_str(),
            "migrations" | "migration" | "db" | "sql" | "changelog" | "schema"
        );
        match f.parent().map(leaf).filter(|p| generic && !p.is_empty()) {
            Some(parent) => format!("{parent}-{own}"),
            None => own,
        }
    }
}

/// The timeline over an imported folder, kept by the ERD view.
pub(super) struct TimelineView {
    pub t: Timeline,
    /// Steps applied in the shown design (0 = empty, `len` = HEAD).
    pub at: usize,
    pub playing: bool,
    next_at: f64,
    /// HEAD (the editable design) while a snapshot is shown.
    head: Option<Box<DesignState>>,
    /// The folder it was read from (Export migration writes there).
    pub folder: Option<PathBuf>,
    pub migrations: Vec<Migration>,
}

impl TimelineView {
    fn len(&self) -> usize {
        self.t.steps.len()
    }

    /// `3/6 · 000003 create orders · 2026-12-01`.
    fn label(&self) -> String {
        let n = self.len();
        match self.at.checked_sub(1).and_then(|i| self.t.steps.get(i)) {
            Some(s) => {
                let mut out = format!("{}/{n} · {}", self.at, s.migration.title());
                if let Some(d) = &s.migration.date {
                    out.push_str(" · ");
                    out.push_str(d);
                }
                out
            }
            None => format!("0/{n} · before the first migration"),
        }
    }
}

/// Show step `k` in view `v`: HEAD is the editable design, every other
/// step a read-only copy of its snapshot (cards keep their place).
pub(super) fn goto(v: &mut erd::ErdView, k: usize) {
    let Some(tl) = v.timeline.as_mut() else {
        return;
    };
    let k = k.min(tl.len());
    tl.at = k;
    if k == tl.len() {
        if let Some(head) = tl.head.take() {
            v.design = Some(head);
        }
        return;
    }
    let mut snap = DesignState::new(tl.t.at(k).clone());
    snap.read_only = true;
    // Keep what the pane showed (code pane follows the snapshot).
    if let Some(cur) = v.design.as_ref()
        && cur.code.is_some()
    {
        snap.code = Some(design_code::CodePane::from_design(&snap.doc));
    }
    if tl.head.is_none() {
        tl.head = v.design.take();
    }
    v.design = Some(Box::new(snap));
    v.canvas.selected.clear();
}

/// Highlights of the shown step: added / changed tables and columns, and
/// ghosts where dropped tables were.
pub(super) fn marks(v: &erd::ErdView) -> Marks {
    let mut m = Marks::default();
    let (Some(tl), Some(ds)) = (v.timeline.as_ref(), v.design.as_ref()) else {
        return m;
    };
    let Some(step) = tl.at.checked_sub(1).and_then(|i| tl.t.steps.get(i)) else {
        return m;
    };
    let ch = &step.changed;
    if ch.is_empty() {
        return m;
    }
    for (i, t) in ds.doc.tables.iter().enumerate() {
        if ch.added_tables.contains(&t.id) {
            m.tables.insert(i, Mark::Added);
        } else if ch.changed_tables.contains(&t.id) {
            m.tables.insert(i, Mark::Changed);
        }
        for c in &t.columns {
            if ch.added_cols.contains(&c.id) {
                m.cols.insert((i, c.name.clone()), Mark::Added);
            } else if ch.changed_cols.contains(&c.id) {
                m.cols.insert((i, c.name.clone()), Mark::Changed);
            }
        }
    }
    for (name, pos) in &ch.dropped {
        let r = Rect::from_min_size(egui::pos2(pos[0], pos[1]), vec2(220.0, 96.0));
        m.ghosts.push((r, name.clone()));
    }
    m
}

/// Height of the timeline bar row.
const TIMELINE_ROW_H: f32 = 26.0;

/// X11: what the timeline bar shows at one collapse level. Level 0 is the
/// wide row; each level gives up one more thing, in this order:
/// 1. the change summary (`+1 ~2`) moves into the label's tooltip,
/// 2. the label shortens to `k/n` (the full one on hover), the slider narrows,
/// 3. First and HEAD move into ⋯, the slider narrows again;
///
/// after that the close button wraps onto a second row.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TimelineBar {
    summary_in_row: bool,
    full_label: bool,
    ends_in_row: bool,
    slider_w: f32,
}

impl TimelineBar {
    const LEVELS: usize = 4;

    fn at(level: usize) -> Self {
        Self {
            summary_in_row: level < 1,
            full_label: level < 2,
            ends_in_row: level < 3,
            slider_w: match level {
                0 | 1 => 220.0,
                2 => 140.0,
                _ => 80.0,
            },
        }
    }
}

/// What the timeline bar asks for.
pub(super) enum BarAct {
    Goto(usize),
    Close,
}

/// The slider row under the ERD toolbar (Design mode with a timeline):
/// ⏮ ◀ ▶ ▶| slider, `k/n · migration · date`, keys ⌥← / ⌥→ / ⌥P, play
/// at one step per 0.8 s.
pub(super) fn timeline_bar(ui: &mut egui::Ui, v: &mut erd::ErdView, keys: bool) -> Option<BarAct> {
    let p = pal(ui);
    let tl = v.timeline.as_mut()?;
    let n = tl.len();
    let now = ui.input(|i| i.time);
    let mut act: Option<BarAct> = None;
    if keys {
        use crate::keymap::Cmd;
        let km = crate::keymap::of(ui.ctx());
        let (prev, next, play) = ui.input_mut(|i| {
            (
                km.consume(i, Cmd::ErdTimelinePrev),
                km.consume(i, Cmd::ErdTimelineNext),
                km.consume(i, Cmd::ErdTimelinePlay),
            )
        });
        if prev {
            tl.playing = false;
            act = Some(BarAct::Goto(tl.at.saturating_sub(1)));
        } else if next {
            tl.playing = false;
            act = Some(BarAct::Goto((tl.at + 1).min(n)));
        } else if play {
            toggle_play(tl, now);
        }
    }
    if tl.playing && act.is_none() {
        if now >= tl.next_at {
            if tl.at >= n {
                tl.playing = false;
            } else {
                act = Some(BarAct::Goto(tl.at + 1));
                tl.next_at = now + PLAY_STEP;
                if tl.at + 1 >= n {
                    tl.playing = false;
                }
            }
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(
                (tl.next_at - now).max(0.02),
            ));
    }
    // X11: the row fits its leaf: the change summary goes first (into the
    // label's tooltip), then the label shortens to `k/n` and the slider
    // narrows, then First / HEAD move into ⋯ ([`TimelineBar::at`]).
    let label = tl.label();
    let sum = tl
        .at
        .checked_sub(1)
        .and_then(|i| tl.t.steps.get(i))
        .map(|s| s.changed.summary())
        .unwrap_or_default();
    let sig = egui::Id::unique((
        crate::ui::fit::digits(n),
        tl.at < n,
        // Width classes of the label and the summary, never their text.
        label.chars().count() / 4,
        sum.chars().count(),
    ))
    .value();
    Frame::new()
        .fill(p.surface)
        .inner_margin(Margin::symmetric(S2 as i8, 3))
        .show(ui, |ui| {
            crate::ui::fit::row(
                ui,
                egui::Id::unique("erd_timeline_bar"),
                sig,
                TimelineBar::LEVELS,
                TIMELINE_ROW_H,
                crate::ui::fit::Place::Edge,
                |ui, side, fit| {
                    let bar = TimelineBar::at(fit.level);
                    ui.spacing_mut().item_spacing.x = S1;
                    match side {
                        crate::ui::fit::Side::Left => {
                            ui.label(RichText::new(icon::CLOCK_COUNTER_CLOCKWISE).color(p.text_dim))
                                .on_hover_text(format!(
                                    "{} migrations · {}",
                                    tl.t.tool.label(),
                                    tl.t.engine.label()
                                ));
                            if bar.ends_in_row
                                && w::icon_button_enabled(
                                    ui,
                                    tl.at > 0,
                                    icon::SKIP_BACK,
                                    "first (empty design)",
                                )
                                .clicked()
                            {
                                tl.playing = false;
                                act = Some(BarAct::Goto(0));
                            }
                            let prev_tip = crate::keymap::hint(
                                ui.ctx(),
                                "previous migration",
                                crate::keymap::Cmd::ErdTimelinePrev,
                            );
                            if w::icon_button_enabled(ui, tl.at > 0, icon::CARET_LEFT, &prev_tip)
                                .clicked()
                            {
                                tl.playing = false;
                                act = Some(BarAct::Goto(tl.at.saturating_sub(1)));
                            }
                            let play_tip = crate::keymap::hint(
                                ui.ctx(),
                                "play / pause",
                                crate::keymap::Cmd::ErdTimelinePlay,
                            );
                            let glyph = if tl.playing { icon::PAUSE } else { icon::PLAY };
                            if w::icon_button(ui, glyph, &play_tip).clicked() {
                                toggle_play(tl, now);
                            }
                            let next_tip = crate::keymap::hint(
                                ui.ctx(),
                                "next migration",
                                crate::keymap::Cmd::ErdTimelineNext,
                            );
                            if w::icon_button_enabled(ui, tl.at < n, icon::CARET_RIGHT, &next_tip)
                                .clicked()
                            {
                                tl.playing = false;
                                act = Some(BarAct::Goto((tl.at + 1).min(n)));
                            }
                            if bar.ends_in_row
                                && w::icon_button_enabled(
                                    ui,
                                    tl.at < n,
                                    icon::SKIP_FORWARD,
                                    "HEAD (editable)",
                                )
                                .clicked()
                            {
                                tl.playing = false;
                                act = Some(BarAct::Goto(n));
                            }
                            let mut k = tl.at;
                            ui.spacing_mut().slider_width = bar.slider_w;
                            let slider = ui.add(
                                egui::Slider::new(&mut k, 0..=n)
                                    .show_value(false)
                                    .step_by(1.0),
                            );
                            if slider.changed() && k != tl.at {
                                tl.playing = false;
                                act = Some(BarAct::Goto(k));
                            }
                            // Ticks: failed steps in red, warned in yellow.
                            let r = slider.rect;
                            let span = (r.width() - 12.0).max(1.0);
                            for (i, s) in tl.t.steps.iter().enumerate() {
                                let c = match s.status {
                                    Status::Failed => p.danger,
                                    Status::Warnings => p.yolk,
                                    Status::Skipped => p.text_faint,
                                    Status::Applied => continue,
                                };
                                let x = r.left() + 6.0 + span * (i + 1) as f32 / n.max(1) as f32;
                                ui.painter()
                                    .circle_filled(egui::pos2(x, r.bottom() - 1.0), 2.5, c);
                            }
                            let shown = if bar.full_label {
                                label.clone()
                            } else {
                                format!("{}/{n}", tl.at)
                            };
                            let (text, color) = if tl.at < n {
                                (format!("{shown}  ·  read-only"), p.text_dim)
                            } else {
                                (format!("{shown}  ·  HEAD"), p.text)
                            };
                            let mut tip = label.clone();
                            if !bar.summary_in_row && !sum.is_empty() {
                                tip.push_str(&format!(
                                    "\n{sum}: tables added (+), changed (~), dropped (−)"
                                ));
                            }
                            ui.label(RichText::new(text).size(FS_SMALL).color(color))
                                .on_hover_text(tip);
                            if bar.summary_in_row && !sum.is_empty() {
                                ui.label(RichText::new(&sum).size(FS_SMALL).color(p.text_faint))
                                    .on_hover_text(
                                        "tables added (+), changed (~), dropped (−) by this migration",
                                    );
                            }
                        }
                        crate::ui::fit::Side::Right => {
                            if !bar.ends_in_row {
                                ui.menu_button(w::icon_text(icon::DOTS_THREE), |ui| {
                                    if ui
                                        .add_enabled(
                                            tl.at > 0,
                                            egui::Button::new(format!(
                                                "{}  First (empty design)",
                                                icon::SKIP_BACK
                                            )),
                                        )
                                        .clicked()
                                    {
                                        tl.playing = false;
                                        act = Some(BarAct::Goto(0));
                                        ui.close();
                                    }
                                    if ui
                                        .add_enabled(
                                            tl.at < n,
                                            egui::Button::new(format!(
                                                "{}  HEAD (editable)",
                                                icon::SKIP_FORWARD
                                            )),
                                        )
                                        .clicked()
                                    {
                                        tl.playing = false;
                                        act = Some(BarAct::Goto(n));
                                        ui.close();
                                    }
                                });
                            }
                            if w::icon_button(ui, icon::X, "close the timeline (the design stays)")
                                .clicked()
                            {
                                act = Some(BarAct::Close);
                            }
                        }
                        crate::ui::fit::Side::Rest => {}
                    }
                },
            );
        });
    act
}

fn toggle_play(tl: &mut TimelineView, now: f64) {
    tl.playing = !tl.playing;
    if tl.playing {
        if tl.at >= tl.len() {
            // From the start again.
            tl.at = 0;
        }
        tl.next_at = now;
    }
}

fn status_style(p: &Palette, s: Status) -> (&'static str, Color32) {
    match s {
        Status::Applied => (icon::CHECK_CIRCLE, p.success),
        Status::Warnings => (icon::WARNING, p.yolk),
        Status::Failed => (icon::X_CIRCLE, p.danger),
        Status::Skipped => (icon::MINUS_CIRCLE, p.text_faint),
    }
}

/// Where unqualified names go: MySQL's schema is the database of the
/// source, the other engines have a fixed one.
fn schema_for(engine: Engine, home: Option<&(Engine, String)>) -> String {
    match home {
        Some((Engine::Mysql, db)) if engine == Engine::Mysql => db.clone(),
        _ => sqlimport::default_schema(engine).to_owned(),
    }
}

impl DBreakApp {
    fn erd_home(&self, vi: usize) -> Option<(Engine, String)> {
        self.src_index(&self.erd.views[vi].source)
            .map(|si| (self.sources[si].ds.kind, self.default_schema(si)))
    }

    /// Open `Import migrations…` for view `vi` (and read `folder` when given).
    pub(super) fn open_migrations(&mut self, vi: usize, folder: Option<PathBuf>) {
        let mut dlg = MigrationsDlg::new(self.erd.views[vi].uid, self.erd_home(vi));
        if let Some(f) = folder {
            dlg.load(&f);
        }
        self.dialogs.migrations_dlg = Some(dlg);
    }

    /// X5: a `.sql` file becomes a new design (in memory, never run).
    pub(super) fn design_from_sql_file(&mut self, vi: usize, path: Option<PathBuf>) {
        let path = match path {
            Some(p) => p,
            None if self.demo.is_some() || self.screenshot_path.is_some() => return,
            None => match rfd::FileDialog::new()
                .add_filter("SQL", &["sql"])
                .pick_file()
            {
                Some(p) => p,
                None => return,
            },
        };
        // Capped (S5b #51): the parse below runs on the UI thread.
        let text = match dbreak_core::limits::read_text_capped(
            &path,
            "SQL file",
            dbreak_core::limits::MAX_SQL_FILE_BYTES,
        ) {
            Ok(t) => t,
            Err(e) => {
                self.notify(ToastKind::Error, format!("not read: {e}"));
                return;
            }
        };
        let home = self.erd_home(vi);
        let engine = layouts::guess_engine(&[SourceFile::new("x.sql", &text)])
            .or(home.as_ref().map(|h| h.0))
            .unwrap_or(Engine::Postgres);
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "imported".into());
        let (doc, report) =
            sqlimport::design_from_sql(&name, engine, &schema_for(engine, home.as_ref()), &text);
        let summary = report.summary();
        let first_err = report
            .warnings
            .iter()
            .find(|w| w.severity == Severity::Error)
            .map(|w| w.label());
        let v = &mut self.erd.views[vi];
        v.timeline = None;
        v.design = Some(Box::new(DesignState::new(doc)));
        v.design_on = true;
        v.canvas.selected.clear();
        v.canvas.fit_pending = true;
        self.log(
            format!("design {name} from {}: {summary}", path.display()),
            false,
        );
        match first_err {
            Some(e) => self.notify(ToastKind::Info, format!("{name}: {summary} — {e}")),
            None => self.notify(ToastKind::Success, format!("{name}: {summary}")),
        }
    }

    /// Open the built timeline in its view: HEAD as the design.
    pub(super) fn open_timeline(&mut self, dlg: MigrationsDlg) {
        let Some(vi) = self.find_erd(dlg.view) else {
            return;
        };
        let folder = dlg.folder.clone();
        let migrations: Vec<Migration> = dlg
            .migrations
            .iter()
            .enumerate()
            .filter(|(i, _)| !dlg.skip.contains(i))
            .map(|(_, m)| m.clone())
            .collect();
        let Some(t) = dlg.timeline else {
            return;
        };
        let n = t.steps.len();
        let failed = t.failed();
        let head = t.head().clone();
        let name = head.name.clone();
        let v = &mut self.erd.views[vi];
        v.design = Some(Box::new(DesignState::new(head)));
        v.design_on = true;
        v.canvas.selected.clear();
        v.canvas.fit_pending = true;
        v.timeline = Some(Box::new(TimelineView {
            t,
            at: n,
            playing: false,
            next_at: 0.0,
            head: None,
            folder,
            migrations,
        }));
        self.log(
            format!("design {name}: {n} migrations imported ({failed} failed)"),
            false,
        );
    }

    /// The `Import migrations…` window.
    pub(super) fn migrations_window(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.dialogs.migrations_dlg.take() else {
            return;
        };
        // A folder dropped anywhere while the window is open.
        let dropped = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .find(|p| p.is_dir())
        });
        if let Some(d) = dropped {
            dlg.load(&d);
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        let mut pick = false;
        let mut open = false;
        let mut close = false;
        let mut rebuild = false;
        let mut recollect = false;
        let shown = crate::ui::dialog::modal(
            ctx,
            "migrations",
            icon::CLOCK_COUNTER_CLOCKWISE,
            "Import migrations",
            crate::ui::dialog::W_L,
            false,
            |ui| {
                ui.label(
                    RichText::new(
                        "Every migration is applied in memory to an empty design; \
                         nothing runs on a database.",
                    )
                    .size(FS_SMALL)
                    .color(p.text_dim),
                );
                ui.add_space(S2);
                egui::Grid::new("migr_grid")
                    .num_columns(2)
                    .spacing([S3, S2])
                    .show(ui, |ui| {
                        ui.label("Folder");
                        ui.horizontal(|ui| {
                            let shown = match &dlg.folder {
                                Some(f) => folder_label(f),
                                None => "drop a folder here, or choose one".into(),
                            };
                            ui.label(
                                RichText::new(format!("{}  {shown}", icon::FOLDER_OPEN)).color(
                                    if dlg.folder.is_some() {
                                        p.text
                                    } else {
                                        p.text_faint
                                    },
                                ),
                            );
                            if ui.button("Choose…").clicked() {
                                pick = true;
                            }
                        });
                        ui.end_row();
                        ui.label("Tool");
                        ui.horizontal(|ui| {
                            let before = dlg.tool;
                            egui::ComboBox::from_id_salt("migr_tool")
                                .selected_text(dlg.tool.label())
                                .width(170.0)
                                .show_ui(ui, |ui| {
                                    for t in Tool::ALL {
                                        let l = if t == dlg.detected && dlg.folder.is_some() {
                                            format!("{}  (detected)", t.label())
                                        } else {
                                            t.label().to_owned()
                                        };
                                        ui.selectable_value(&mut dlg.tool, t, l);
                                    }
                                });
                            if dlg.tool != before {
                                recollect = true;
                            }
                            if dlg.folder.is_some() && dlg.tool == dlg.detected {
                                ui.label(
                                    RichText::new("detected from the layout")
                                        .size(FS_SMALL)
                                        .color(p.text_faint),
                                );
                            }
                        });
                        ui.end_row();
                        ui.label("Dialect");
                        ui.horizontal(|ui| {
                            let before = dlg.engine;
                            egui::ComboBox::from_id_salt("migr_engine")
                                .selected_text(dlg.engine.label())
                                .width(170.0)
                                .show_ui(ui, |ui| {
                                    for e in [Engine::Postgres, Engine::Mysql, Engine::Sqlite] {
                                        ui.selectable_value(&mut dlg.engine, e, e.label());
                                    }
                                });
                            if dlg.engine != before {
                                rebuild = true;
                            }
                            if dlg.guessed.is_some_and(|g| g == dlg.engine) {
                                ui.label(
                                    RichText::new("guessed from the SQL")
                                        .size(FS_SMALL)
                                        .color(p.text_faint),
                                );
                            }
                        });
                        ui.end_row();
                    });
                if let Some(e) = &dlg.error {
                    ui.add_space(S2);
                    w::callout(ui, p.danger, p.danger_bg, |ui| {
                        ui.label(RichText::new(e).color(p.text));
                    });
                }
                if let Some(t) = &dlg.timeline {
                    ui.add_space(S2);
                    let n = t.steps.len();
                    let ok = t
                        .steps
                        .iter()
                        .filter(|s| s.status == Status::Applied)
                        .count();
                    let skipped = t
                        .steps
                        .iter()
                        .filter(|s| s.status == Status::Skipped)
                        .count();
                    let mut parts = vec![format!("{n} migrations"), format!("{ok} applied")];
                    if t.warned() > 0 {
                        parts.push(format!("{} with warnings", t.warned()));
                    }
                    if t.failed() > 0 {
                        parts.push(format!("{} failed", t.failed()));
                    }
                    if skipped > 0 {
                        parts.push(format!("{skipped} skipped"));
                    }
                    parts.push(format!("{} tables at HEAD", t.head().tables.len()));
                    if t.tool.has_down() {
                        parts.push("downs checked".into());
                    }
                    parts.push(format!("{:.0} ms", dlg.took));
                    ui.label(
                        RichText::new(parts.join(" · "))
                            .size(FS_SMALL)
                            .color(p.text_dim),
                    );
                    ui.add_space(S1);
                    let row_h = 24.0;
                    egui::ScrollArea::vertical()
                        .id_salt("migr_list")
                        .max_height(250.0)
                        .auto_shrink([false, true])
                        .show_rows(ui, row_h, n, |ui, range| {
                            for i in range {
                                let s = &t.steps[i];
                                let (glyph, color) = status_style(p, s.status);
                                let sel = dlg.sel == Some(i);
                                let (rect, resp) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), row_h),
                                    Sense::click(),
                                );
                                if sel || resp.hovered() {
                                    ui.painter().rect_filled(
                                        rect,
                                        4.0,
                                        if sel { p.row_selected } else { p.surface3 },
                                    );
                                }
                                if resp.clicked() {
                                    dlg.sel = Some(i);
                                }
                                let mut row = ui.new_child(
                                    egui::UiBuilder::new()
                                        .max_rect(rect.shrink2(vec2(6.0, 0.0)))
                                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                );
                                row.spacing_mut().item_spacing.x = S2;
                                row.label(RichText::new(glyph).color(color))
                                    .on_hover_text(s.status.label());
                                cell(
                                    &mut row,
                                    120.0,
                                    RichText::new(&s.migration.version)
                                        .monospace()
                                        .size(FS_SMALL)
                                        .color(p.text_dim),
                                );
                                cell(&mut row, 260.0, RichText::new(&s.migration.name).color(p.text));
                                row.label(
                                    RichText::new(s.migration.date.clone().unwrap_or_default())
                                        .size(FS_SMALL)
                                        .color(p.text_faint),
                                );
                                row.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if matches!(s.status, Status::Failed | Status::Skipped) {
                                        let skipped = dlg.skip.contains(&i);
                                        let (label, tip) = if skipped {
                                            ("Unskip", "apply this migration again")
                                        } else {
                                            ("Skip", "leave this migration out; the next ones apply to the step before")
                                        };
                                        if ui.small_button(label).on_hover_text(tip).clicked() {
                                            if skipped {
                                                dlg.skip.remove(&i);
                                            } else {
                                                dlg.skip.insert(i);
                                            }
                                            rebuild = true;
                                        }
                                    }
                                    let sum = s.changed.summary();
                                    if !sum.is_empty() {
                                        ui.label(RichText::new(sum).size(FS_SMALL).color(p.text_dim));
                                    }
                                });
                            }
                        });
                    // Detail of the selected step.
                    if let Some(s) = dlg.sel.and_then(|i| t.steps.get(i)) {
                        ui.add_space(S2);
                        ui.label(
                            RichText::new(format!(
                                "{}  {} — {}",
                                s.migration.file,
                                s.status.label(),
                                s.report.summary()
                            ))
                            .size(FS_SMALL)
                            .color(p.text_dim),
                        );
                        let warns = timeline::step_warnings(s);
                        egui::ScrollArea::vertical()
                            .id_salt("migr_detail")
                            .max_height(110.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                if warns.is_empty() {
                                    ui.label(
                                        RichText::new("no warnings")
                                            .size(FS_SMALL)
                                            .color(p.text_faint),
                                    );
                                }
                                for wn in &warns {
                                    let c = match wn.severity {
                                        Severity::Error => p.danger,
                                        Severity::Warn => p.yolk,
                                    };
                                    let text = if wn.line > 0 {
                                        wn.label()
                                    } else {
                                        wn.reason.clone()
                                    };
                                    ui.label(
                                        RichText::new(text).monospace().size(FS_SMALL).color(c),
                                    );
                                }
                            });
                    }
                }
                crate::ui::dialog::footer(ui, |ui| {
                    let n = dlg.timeline.as_ref().map_or(0, |t| t.steps.len());
                    let ready = n > 0;
                    let label = if ready {
                        format!("Open timeline ({n} steps)")
                    } else {
                        "Open timeline".to_owned()
                    };
                    if crate::ui::dialog::primary_keyed(ui, &label, ready, false) {
                        open = true;
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        close = true;
                    }
                });
            },
        );
        if pick
            && self.demo.is_none()
            && self.screenshot_path.is_none()
            && let Some(f) = rfd::FileDialog::new().pick_folder()
        {
            dlg.load(&f);
        }
        if recollect {
            dlg.skip.clear();
            dlg.sel = None;
            dlg.collect();
        } else if rebuild {
            dlg.build();
        }
        if open {
            self.open_timeline(dlg);
            return;
        }
        if shown.cancel || close {
            return;
        }
        self.dialogs.migrations_dlg = Some(dlg);
    }
}

/// A left-aligned, truncated label `w` wide.
fn cell(ui: &mut egui::Ui, w: f32, text: RichText) {
    let h = ui.available_height();
    ui.allocate_ui_with_layout(
        vec2(w, h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(w);
            ui.add(egui::Label::new(text).truncate());
        },
    );
}

/// `~/x/migrations` (or the path) for the window.
fn folder_label(f: &Path) -> String {
    let s = f.display().to_string();
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && s.starts_with(&h) => format!("~{}", &s[h.len()..]),
        _ => s,
    }
}

/// The `Export migration…` window.
pub(super) struct ExportMigDlg {
    view: u64,
    folder: Option<PathBuf>,
    tool: Tool,
    existing: Vec<Migration>,
    name: String,
    /// From the timeline: HEAD of the folder. `None`: the live schema.
    from_timeline: bool,
    error: Option<String>,
}

/// Snapshots of design `name` in `<ws>/erd/<name>.snapshots/`, newest first.
pub(super) fn list_snapshots(ws: &Path, name: &str) -> Vec<(String, PathBuf)> {
    let dir = snapshot_dir(ws, name);
    let mut out: Vec<(String, PathBuf)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let stem = n.strip_suffix(".design.json")?.to_owned();
            // `20261206-093005_label` → `2026-12-06 09:30 · label`.
            let (ts, label) = stem.split_once('_').unwrap_or((stem.as_str(), ""));
            let shown = match (
                ts.get(0..4),
                ts.get(4..6),
                ts.get(6..8),
                ts.get(9..11),
                ts.get(11..13),
            ) {
                (Some(y), Some(mo), Some(d), Some(h), Some(mi)) => {
                    format!("{y}-{mo}-{d} {h}:{mi}  {label}")
                }
                _ => stem.clone(),
            };
            Some((shown.trim().to_owned(), e.path()))
        })
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1));
    out
}

fn snapshot_dir(ws: &Path, name: &str) -> PathBuf {
    let json = design::design_path(ws, name);
    let file = json
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = file.strip_suffix(".design.json").unwrap_or(&file);
    json.with_file_name(format!("{stem}.snapshots"))
}

impl ExportMigDlg {
    #[cfg(feature = "demo")]
    pub fn set_name(&mut self, name: &str) {
        name.clone_into(&mut self.name);
    }
}

impl DBreakApp {
    /// X5: save a timestamped copy of the open design.
    pub(super) fn save_snapshot(&mut self, vi: usize, label: &str) {
        let Some(ws) = self.ws_dir.clone() else {
            return;
        };
        let Some(ds) = self.erd.views[vi].design.as_ref() else {
            return;
        };
        if self.demo.is_some() || self.screenshot_path.is_some() {
            return;
        }
        let dir = snapshot_dir(&ws, &ds.doc.name);
        let now = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let label = export::slug(label);
        let path = dir.join(format!("{now}_{label}.design.json"));
        let body = ds.doc.to_json();
        match dbreak_config::files::write_atomic(&path, body) {
            Ok(()) => self.notify(ToastKind::Success, format!("Snapshot {label} saved")),
            Err(e) => self.notify(ToastKind::Error, format!("snapshot not saved: {e}")),
        }
    }

    /// X5: the W3b compare tab, design (A) against a snapshot (B).
    pub(super) fn compare_snapshot(&mut self, vi: usize, path: &Path) {
        let Some(ds) = self.erd.views[vi].design.as_ref() else {
            return;
        };
        let left = compare::Side::Design {
            name: ds.doc.name.clone(),
            doc: Box::new(ds.doc.clone()),
        };
        let snap = match std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|t| Design::from_json(&t).map_err(|e| e.to_string()))
        {
            Ok(d) => d,
            Err(e) => {
                self.notify(ToastKind::Error, format!("snapshot not read: {e}"));
                return;
            }
        };
        let label = path
            .file_name()
            .map(|n| {
                n.to_string_lossy()
                    .trim_end_matches(".design.json")
                    .to_owned()
            })
            .unwrap_or_default();
        let right = compare::Side::Design {
            name: format!("snapshot {label}"),
            doc: Box::new(snap),
        };
        self.open_compare_tab(left, right, crate::erd::compare::Options::default());
    }

    /// X5: open `Export migration…` for view `vi`.
    pub(super) fn open_export_migration(&mut self, vi: usize) {
        let v = &self.erd.views[vi];
        if v.design.as_ref().is_some_and(|d| d.read_only) {
            self.notify(ToastKind::Info, "go to HEAD on the timeline to export");
            return;
        }
        let mut dlg = ExportMigDlg {
            view: v.uid,
            folder: None,
            tool: Tool::GolangMigrate,
            existing: Vec::new(),
            name: String::new(),
            from_timeline: false,
            error: None,
        };
        if let Some(tl) = &v.timeline {
            dlg.folder = tl.folder.clone();
            dlg.tool = tl.t.tool;
            dlg.existing = tl.migrations.clone();
            dlg.from_timeline = true;
        }
        self.dialogs.export_mig_dlg = Some(dlg);
    }

    pub(super) fn export_migration_window(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.dialogs.export_mig_dlg.take() else {
            return;
        };
        let Some(vi) = self.find_erd(dlg.view) else {
            return;
        };
        let p = crate::ui::tokens::pal_ctx(ctx);
        let v = &self.erd.views[vi];
        let Some(ds) = v.design.as_ref().filter(|d| !d.read_only) else {
            return;
        };
        let head: Design = match (&v.timeline, dlg.from_timeline) {
            (Some(tl), true) => tl.t.head().clone(),
            _ => ds.live().clone(),
        };
        let engine = ds.doc.engine;
        let now = chrono::Local::now().naive_local();
        let plan = export::plan(
            dlg.tool,
            &dlg.existing,
            &head,
            &ds.doc,
            engine,
            if dlg.name.trim().is_empty() {
                &ds.doc.name
            } else {
                &dlg.name
            },
            now,
        );
        let mut pick = false;
        let mut write = false;
        let mut close = false;
        let mut reread = false;
        let shown = crate::ui::dialog::modal(
            ctx,
            "export_migration",
            icon::FILE_SQL,
            "Export migration",
            crate::ui::dialog::W_L,
            false,
            |ui| {
                let from = if dlg.from_timeline {
                    "Up = this design against the folder's HEAD; down = the reverse."
                } else {
                    "Up = the Pending DDL against the data source; down = the reverse."
                };
                ui.label(RichText::new(from).size(FS_SMALL).color(p.text_dim));
                ui.add_space(S2);
                egui::Grid::new("expmig_grid")
                    .num_columns(2)
                    .spacing([S3, S2])
                    .show(ui, |ui| {
                        ui.label("Folder");
                        ui.horizontal(|ui| {
                            let shown = dlg
                                .folder
                                .as_deref()
                                .map(folder_label)
                                .unwrap_or_else(|| "choose a migration folder".into());
                            ui.label(
                                RichText::new(format!("{}  {shown}", icon::FOLDER_OPEN)).color(
                                    if dlg.folder.is_some() {
                                        p.text
                                    } else {
                                        p.text_faint
                                    },
                                ),
                            );
                            if ui.button("Choose…").clicked() {
                                pick = true;
                            }
                        });
                        ui.end_row();
                        ui.label("Tool");
                        let before = dlg.tool;
                        egui::ComboBox::from_id_salt("expmig_tool")
                            .selected_text(dlg.tool.label())
                            .width(170.0)
                            .show_ui(ui, |ui| {
                                for t in Tool::ALL {
                                    ui.selectable_value(&mut dlg.tool, t, t.label());
                                }
                            });
                        if dlg.tool != before {
                            reread = true;
                        }
                        ui.end_row();
                        ui.label("Name");
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut dlg.name)
                                .hint_text(w::hint("add_coupons"))
                                .desired_width(260.0),
                        );
                        crate::ui::dialog::autofocus(ui, &r);
                        ui.end_row();
                    });
                ui.add_space(S2);
                preview(ui, p, &plan);
                if let Some(e) = &dlg.error {
                    ui.add_space(S1);
                    ui.label(RichText::new(e).color(p.danger));
                }
                crate::ui::dialog::footer(ui, |ui| {
                    let ready = dlg.folder.is_some() && plan.statements > 0;
                    let label = format!(
                        "Write {} file{}",
                        plan.files.len(),
                        if plan.files.len() == 1 { "" } else { "s" }
                    );
                    if crate::ui::dialog::primary_keyed(ui, &label, ready, false) {
                        write = true;
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        close = true;
                    }
                });
            },
        );
        if pick
            && self.demo.is_none()
            && self.screenshot_path.is_none()
            && let Some(f) = rfd::FileDialog::new().pick_folder()
        {
            match layouts::read_folder(&f) {
                Ok(files) => {
                    if !files.is_empty() {
                        dlg.tool = layouts::detect(&files);
                    }
                    dlg.existing = layouts::collect(dlg.tool, &files).unwrap_or_default();
                    dlg.folder = Some(f);
                    dlg.error = None;
                }
                Err(e) => dlg.error = Some(format!("not read: {e}")),
            }
        } else if reread && let Some(f) = dlg.folder.clone() {
            let files = layouts::read_folder(&f).unwrap_or_default();
            dlg.existing = layouts::collect(dlg.tool, &files).unwrap_or_default();
        }
        if write && let Some(folder) = dlg.folder.clone() {
            match write_files(&folder, &plan) {
                Ok(()) => {
                    let first = plan.files.first().map(|f| f.0.clone()).unwrap_or_default();
                    self.notify(ToastKind::Success, format!("Wrote {first}"));
                    self.log(
                        format!("migration {} written to {}", plan.version, folder.display()),
                        false,
                    );
                    self.migration_written(vi, &plan, &dlg);
                    return;
                }
                Err(e) => dlg.error = Some(e),
            }
        }
        if shown.cancel || close {
            return;
        }
        self.dialogs.export_mig_dlg = Some(dlg);
    }

    /// After an export from a timeline: the new file is its last step, and
    /// the current design is its HEAD.
    fn migration_written(&mut self, vi: usize, plan: &NewMigration, dlg: &ExportMigDlg) {
        let v = &mut self.erd.views[vi];
        let (Some(ds), Some(tl)) = (v.design.as_ref(), v.timeline.as_mut()) else {
            return;
        };
        if !dlg.from_timeline {
            return;
        }
        let mut snap = ds.doc.clone();
        snap.mark_applied();
        let prev = tl.t.head().clone();
        let up = plan.files.first().map(|f| f.1.clone()).unwrap_or_default();
        let m = Migration {
            version: plan.version.clone(),
            key: Vec::new(),
            name: dlg.name.clone(),
            file: plan.files.first().map(|f| f.0.clone()).unwrap_or_default(),
            up,
            down: plan.files.get(1).map(|f| f.1.clone()),
            down_file: plan.files.get(1).map(|f| f.0.clone()),
            date: layouts::version_date(&plan.version),
        };
        tl.migrations.push(m.clone());
        tl.t.steps.push(timeline::Step {
            migration: m,
            status: Status::Applied,
            report: sqlimport::Report::default(),
            changed: timeline::changed(&prev, &snap),
            snapshot: snap,
            down_check: None,
        });
        tl.at = tl.t.steps.len();
    }
}

fn write_files(folder: &Path, plan: &NewMigration) -> Result<(), String> {
    for (rel, _) in &plan.files {
        if folder.join(rel).exists() {
            return Err(format!("{rel} exists already"));
        }
    }
    for (rel, text) in &plan.files {
        let path = folder.join(rel);
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, text).map_err(|e| format!("{rel}: {e}"))?;
    }
    Ok(())
}

/// File names + the up / down text, read-only.
fn preview(ui: &mut egui::Ui, p: &Palette, plan: &NewMigration) {
    if plan.statements == 0 {
        ui.label(RichText::new("Nothing to export: the design matches.").color(p.text_faint));
        return;
    }
    let mut todo = String::new();
    if !plan.todos.is_empty() {
        todo = format!(" · {} TODO in the down", plan.todos.len());
    }
    ui.label(
        RichText::new(format!(
            "version {} · {} statement{}{todo}",
            plan.version,
            plan.statements,
            if plan.statements == 1 { "" } else { "s" }
        ))
        .size(FS_SMALL)
        .color(p.text_dim),
    );
    egui::ScrollArea::vertical()
        .id_salt("expmig_preview")
        .max_height(300.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (rel, text) in &plan.files {
                ui.label(
                    RichText::new(rel)
                        .monospace()
                        .size(FS_SMALL)
                        .color(p.accent_text),
                );
                ui.label(
                    RichText::new(text.trim_end())
                        .monospace()
                        .size(FS_SMALL)
                        .color(p.text),
                );
                ui.add_space(S1);
            }
        });
}

#[cfg(test)]
mod timeline_bar_tests {
    use super::TimelineBar;

    #[test]
    fn each_level_gives_up_one_more_thing() {
        let rows: Vec<TimelineBar> = (0..TimelineBar::LEVELS).map(TimelineBar::at).collect();
        assert!(rows[0].summary_in_row && rows[0].full_label && rows[0].ends_in_row);
        for pair in rows.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!(a != b, "level {a:?} and {b:?} draw the same row");
            assert!(a.summary_in_row >= b.summary_in_row);
            assert!(a.full_label >= b.full_label);
            assert!(a.ends_in_row >= b.ends_in_row);
            assert!(a.slider_w >= b.slider_w);
        }
    }
}
