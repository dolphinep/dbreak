//! The window: an IDE shell (see `shell.rs`) around the screens drawn here —
//! schema explorer, SQL consoles, result grids, history and output.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;

use egui::{Color32, CornerRadius, Key, Margin, Modifiers, RichText, Sense, TextStyle};
use egui_dock::DockState;
use egui_extras::{Column as TCol, TableBuilder};

use crate::driver::{
    self as db, ColumnInfo, ConnectionInfo, DbHandle, Dml, Page, Request, Response, RunMode,
    TableInfo, TypeKind,
};
use crate::secrets::Secrets;
use crate::sql;
use crate::workspace::{self as wsp, DataSource, Group};
use crate::{complete, ddl, export, plan, view};

use crate::logging::LogErr;
use crate::ui::tokens::{FS_SMALL, S1, S2, S3};
use crate::ui::widgets as w;
use crate::ui::{CommandPalette, Palette, PaletteItem, ToastKind, Toasts, icon, pal};

mod about;
mod appearance;
mod assistant;
mod chart;
mod compare;
mod confirm;
mod datagen_win;
mod design;
mod design_code;
mod editor;
mod editors;
mod erd;
mod export_dialog;
mod files;
mod find_panel;
mod grid;
mod history;
mod import_dialog;
mod keymap_page;
mod mcp;
mod menus;
mod migrations;
mod navigate;
mod parse_check;
mod plan_graph;
mod settings_page;
mod shell;
mod sources;
mod structure;
mod table;
mod terminal;
mod termview;
mod titlebar;
mod toolwin;
mod welcome;
use assistant::{Ask, Assistant};
use confirm::{Check, Confirm};
use grid::{KeyMark, grid, plan_view};
use shell::{ResultsPlacement, Settings, SideView, Tab};
use sources::{SourceEditor, SourceState};
use table::Nav;
pub use titlebar::{TitleBar, resolve as titlebar_mode, viewport as titlebar_viewport};

const NULL_TEXT: &str = "<null>";
const DEFAULT_TEXT: &str = "<default>";

/// Where the rows of a result tab come from.
#[derive(Clone, Default)]
enum Source {
    #[default]
    Console,
    /// Rows map 1:1 onto one table, so cells can be edited and submitted.
    Table {
        schema: String,
        name: String,
        /// Typed in the console (paging re-runs the statement) rather than
        /// opened from the explorer (paging adds OFFSET/LIMIT).
        from_console: bool,
        /// Server-side ORDER BY (column, ascending), first key first.
        order: Vec<(String, bool)>,
        filter: String,
    },
}

/// Staged edits of one result page, kept by position in the page (not by
/// key) until they are submitted or reverted.
#[derive(Default)]
struct Pending {
    cells: BTreeMap<(usize, usize), Option<String>>,
    deleted: BTreeSet<usize>,
    inserted: Vec<Vec<Option<String>>>,
    /// Where each staged insert shows: `None` = top of the grid, `Some(r)` =
    /// right below data row `r` (parallel to `inserted`).
    inserted_after: Vec<Option<usize>>,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.cells.is_empty() && self.deleted.is_empty() && self.inserted.is_empty()
    }
    fn count(&self) -> usize {
        let rows_modified: BTreeSet<usize> = self.cells.keys().map(|(r, _)| *r).collect();
        rows_modified.len() + self.deleted.len() + self.inserted.len()
    }
    fn clear(&mut self) {
        self.cells.clear();
        self.deleted.clear();
        self.inserted.clear();
        self.inserted_after.clear();
    }
    fn push_insert(&mut self, row: Vec<Option<String>>, after: Option<usize>) {
        self.inserted.push(row);
        self.inserted_after.push(after);
    }
    fn remove_insert(&mut self, k: usize) {
        if k < self.inserted.len() {
            self.inserted.remove(k);
        }
        if k < self.inserted_after.len() {
            self.inserted_after.remove(k);
        }
    }
}

/// X6: when a Load distinct values result came, and its (value, count) rows.
type DistinctEntry = (std::time::Instant, Vec<(Option<String>, i64)>);

/// X6: seconds a Load distinct values result is reused.
const DISTINCT_TTL: f64 = 300.0;

/// What one frame of a result view asks the app to do afterwards.
#[derive(Default)]
struct ResultOut {
    nav: Option<Nav>,
    /// X1: count distinct values for the value picker of result `uid`.
    value_pick_sql: Option<(u64, String)>,
    /// X1: the WHERE popup wants this column's common values.
    value_target: Option<(String, String, String)>,
    submit: bool,
    want_preview: bool,
    blocked: Option<String>,
    copied: Option<String>,
    /// W1a: open the Export window for this result.
    open_export: bool,
    count: bool,
    page_size: Option<usize>,
    goto: Option<usize>,
    toggle_freeze: bool,
    add_row: bool,
    /// X1: clipboard text to stage as new rows (⌘⇧V).
    paste_rows: Option<String>,
    delete_rows: bool,
    find: bool,
    grid: Option<grid::GridAction>,
    /// Explain / Fix from the error banner (V6).
    ai: Option<Ask>,
    /// W4b: "Ask about this result".
    ask_result: bool,
}

struct Editing {
    row: usize,
    col: usize,
    buf: String,
    fresh: bool,
    /// The cell was NULL: leaving the buffer empty keeps it NULL.
    orig_null: bool,
    /// W4b: the editor this column gets (text, calendar, boolean, enum).
    kind: crate::celledit::EditorKind,
    /// W4b: month shown in the calendar (year, month).
    cal: Option<(i32, u32)>,
    /// W4b: the editor popup's rect last frame (clicks inside keep editing).
    popup: Option<egui::Rect>,
}

#[derive(Default)]
struct ResultTab {
    /// X6: Data / Structure side of a table opened from the explorer.
    view: structure::View,
    structure: Option<Box<structure::StructView>>,
    /// Data source the rows came from (V3); a console may switch later.
    source_id: String,
    source_name: String,
    /// Not editable now: another session, or a guarded source with writes closed.
    locked: bool,
    /// Stable id for the dock tab (indices shift when tabs close).
    uid: u64,
    title: String,
    sql: String,
    page: Option<Page>,
    error: Option<String>,
    affected: Option<u64>,
    elapsed_ms: u128,
    running: bool,
    source: Source,
    /// Primary-key column names once the table's columns are known.
    pk: Option<Vec<String>>,
    pending: Pending,
    editing: Option<Editing>,
    selected: Option<(usize, usize)>,
    preview: Option<String>,
    /// Clear staged edits when the next page arrives (after a good submit).
    clear_on_load: bool,
    /// A DDL tab instead of a result (generated from the catalog model).
    ddl: Option<String>,
    /// Hint under the DDL tab's toolbar (where the text came from).
    ddl_note: Option<String>,
    /// Bind parameters sent with `sql` (engines that take them, V5).
    params: Vec<Option<String>>,
    /// `sql` with the parameters inlined as literals (export, count).
    inline_sql: Option<String>,
    /// Where the statement sits in the console text (for results-in-editor).
    range: Option<Range<usize>>,
    /// Parsed `EXPLAIN (FORMAT JSON)` output, drawn as a tree instead of a grid.
    plan: Option<plan::Plan>,
    /// X6: Tree / Graph / Compare and the graph camera.
    plan_ui: plan_graph::PlanUi,
    /// X6: the next page arriving is appended (Fetch more).
    append_next: bool,
    /// Hidden from the in-editor results list (the tab stays).
    inline_hidden: bool,
    /// Column statistics panel open.
    show_stats: bool,

    // ---- V2 data table
    /// Client-side sort of the loaded page (console results).
    sort: Vec<view::SortKey>,
    /// Filter chips (server-side for explorer tables, else on the page).
    chips: Vec<view::Chip>,
    chip_draft: table::ChipDraft,
    /// X1: the filter bar is shown although no filter is active.
    filter_open: bool,
    /// X1: the filter row under the column headers is shown.
    filter_row: bool,
    /// X1: text typed in the filter row, per column name.
    row_text: BTreeMap<String, String>,
    /// X1: the chips each filter-row cell produced (they live in `chips`
    /// too; this says which ones the cell owns).
    row_chips: BTreeMap<String, Vec<view::Chip>>,
    /// X1: parse errors of filter-row cells, per column name.
    row_errs: BTreeMap<String, String>,
    /// X1: the suggestion popup of a filter-row cell (page column index).
    row_suggest: Option<(usize, crate::ui::suggest_popup::State)>,
    /// X1: when a filter-row cell last changed (applied 350 ms later).
    row_dirty_at: Option<f64>,
    /// X1: the value picker opened from a filter-row funnel.
    value_pick: Option<table::ValuePick>,
    /// X1: aggregates of the selected cells (more than one) for the status
    /// bar, and the hash of what they were computed from.
    sel_stats: Option<(u64, view::SelStats)>,
    /// X1: the next clipboard paste becomes new rows (⌘⇧V asked for it).
    paste_new_rows: bool,
    /// X1: the suggestion popup of the WHERE input, and the value-cache
    /// generation it was built with.
    where_suggest: Option<crate::ui::suggest_popup::State>,
    where_gen: u64,

    find: Option<table::Find>,
    /// W1b: the whole page transposed (columns as rows, rows as columns).
    transpose: bool,
    /// W1b Record view: the selected row as `column | value` instead of the
    /// grid (what `transpose` did before W1b).
    record_view: bool,
    viewer: Option<table::CellViewer>,
    banner: Option<table::Banner>,
    /// Other corner of a range selection (`selected` is the anchor).
    sel_end: Option<(usize, usize)>,
    dragging: bool,
    /// Data row to bring into view on the next frame.
    scroll_to: Option<usize>,
    /// Vertical offset shared by the frozen and the scrolling halves.
    scroll_y: f32,
    goto_row: String,
    /// Absolute row (0-based) to select once the page that holds it lands.
    select_after_load: Option<usize>,
    counting: bool,
    export: Option<table::ExportJob>,
    export_done: Option<String>,
    record_edit: Option<Editing>,
    /// Frame the viewer popup was last drawn in (+1; 0 = never).
    viewer_frame: u64,
    /// W1b: opened from the explorer (a DDL tab): lives in the editor area.
    editor_tab: bool,
    /// W2c: scroll this column into view once the page has it (Go to column).
    goto_col: Option<String>,
    /// W2c: header highlighted since this time (egui seconds).
    flash_col: Option<(String, f64)>,
    /// W4b: data row glowing since this time (Go to referenced row).
    flash_row: Option<(usize, f64)>,
    /// W4b: select and flash the first row when the next page lands.
    flash_on_load: bool,
    /// W4b: whole-table statistics of a column (side pane).
    col_stats: Option<navigate::StatsState>,
    /// W4b: kept when the console runs again (unpinned results are replaced).
    pinned: bool,
    /// W4b: shown as a chart instead of the grid.
    chart: Option<chart::ChartView>,
}

impl ResultTab {
    /// X1: chip `i` was typed in the filter row (shown in its cell, not in
    /// the filter bar).
    fn row_chip(&self, i: usize) -> bool {
        self.chips.get(i).is_some_and(|c| {
            self.row_chips
                .get(&c.col)
                .is_some_and(|owned| owned.contains(c))
        })
    }

    /// X1: remove chip `i`; a chip owned by a filter-row cell clears the cell.
    fn remove_chip(&mut self, i: usize) {
        if i >= self.chips.len() {
            return;
        }
        let owned = self.row_chip(i);
        let c = self.chips.remove(i);
        if owned {
            self.set_row_filter(&c.col, String::new(), Vec::new());
        }
    }

    /// X1: replace what the filter-row cell of `col` contributes: its text
    /// and the chips parsed from it.
    fn set_row_filter(&mut self, col: &str, text: String, chips: Vec<view::Chip>) {
        if let Some(old) = self.row_chips.remove(col) {
            for c in old {
                if let Some(pos) = self.chips.iter().position(|x| *x == c) {
                    self.chips.remove(pos);
                }
            }
        }
        if text.trim().is_empty() {
            self.row_text.remove(col);
        } else {
            self.row_text.insert(col.to_owned(), text);
        }
        if !chips.is_empty() {
            self.chips.extend(chips.iter().cloned());
            self.row_chips.insert(col.to_owned(), chips);
        }
    }

    /// The free SQL WHERE of an explorer table ("" otherwise).
    fn where_text(&self) -> &str {
        match &self.source {
            Source::Table { filter, .. } => filter,
            Source::Console => "",
        }
    }

    /// W1b: shown as a tab of the editor area (tables opened from the
    /// explorer, DDL) rather than in the console's Results.
    fn in_editor_area(&self) -> bool {
        self.editor_tab
            || matches!(
                self.source,
                Source::Table {
                    from_console: false,
                    ..
                }
            )
    }

    fn table(&self) -> Option<(&str, &str, bool)> {
        match &self.source {
            Source::Table {
                schema,
                name,
                from_console,
                ..
            } => Some((schema, name, *from_console)),
            Source::Console => None,
        }
    }

    /// Index of the row-id column (`ctid`) appended for tables without a PK.
    fn hidden_col(&self) -> Option<usize> {
        let (_, _, from_console) = self.table()?;
        if from_console || !self.pk.as_ref().is_some_and(|pk| pk.is_empty()) {
            return None;
        }
        let page = self.page.as_ref()?;
        let last = page.columns.len().checked_sub(1)?;
        matches!(page.columns[last].name.as_str(), "ctid" | "rowid").then_some(last)
    }

    fn editable(&self) -> bool {
        !self.locked
            && self.table().is_some()
            && self.pk.is_some()
            && self.page.is_some()
            && !self.running
    }

    /// Server-side ORDER BY of a table opened from the explorer; `None` for
    /// results sorted on the client.
    fn server_order(&self) -> Option<&Vec<(String, bool)>> {
        match &self.source {
            Source::Table {
                from_console: false,
                order,
                ..
            } => Some(order),
            _ => None,
        }
    }

    /// Key of the column preferences (widths, hidden): the table, or this
    /// result alone for console queries (not saved).
    fn prefs_key(&self) -> String {
        match self.table() {
            Some((s, n, _)) => format!("{s}.{n}"),
            None => format!("result:{}", self.uid),
        }
    }

    /// The SELECT behind the rows, without paging (export, count).
    fn base_select(&self, d: &dyn db::Dialect) -> String {
        match &self.source {
            Source::Table {
                schema,
                name,
                from_console: false,
                order,
                filter,
            } => {
                let mut s = format!(
                    "select t.* from {}.{} t",
                    d.quote_ident(schema),
                    d.quote_ident(name)
                );
                let w = view::where_clause_in(d, filter, &self.chips);
                if !w.is_empty() {
                    s.push_str(" where ");
                    s.push_str(&w);
                }
                s.push_str(&order_by(order, d));
                s
            }
            _ => self
                .inline_sql
                .as_deref()
                .unwrap_or(&self.sql)
                .trim()
                .trim_end_matches(';')
                .to_owned(),
        }
    }
}

/// ` order by a asc, b desc` (empty without keys).
fn order_by(order: &[(String, bool)], d: &dyn db::Dialect) -> String {
    if order.is_empty() {
        return String::new();
    }
    let keys: Vec<String> = order
        .iter()
        .map(|(c, asc)| {
            let dir = if *asc { "asc" } else { "desc" };
            format!("{} {dir}", d.quote_ident(c))
        })
        .collect();
    format!(" order by {}", keys.join(", "))
}

struct LogLine {
    when: String,
    text: String,
    is_error: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TxMode {
    Auto,
    Manual,
}

/// One console = one editor + one connection + its result tabs
/// (DataGrip: "one session = one connection").
struct Console {
    /// Stable id for the dock tab.
    uid: u64,
    /// The result uid last brought to the front in the dock.
    shown_uid: Option<u64>,
    /// W1b: the console result in front in the Results tab.
    results_uid: Option<u64>,
    name: String,
    db: DbHandle,
    connected: bool,
    /// A Connect was sent and has not been answered yet.
    connecting: bool,
    /// Data source id this console's session talks to (V3).
    source: String,
    /// File under `queries/` (None in demo runs).
    file: Option<String>,
    /// Text as last written to the file; `changed_at` starts the debounce.
    saved_text: String,
    changed_at: Option<f64>,
    /// Statements the prod guard refused, waiting for "allow writes".
    guard_block: Option<GuardBlock>,
    editor: String,
    cursor: Option<Range<usize>>,
    completion: Option<crate::ui::suggest_popup::State>,
    /// Snippet / completion placeholders still ahead (Tab jumps), the group
    /// being edited, and the text length when it was entered.
    stops: Vec<Vec<Range<usize>>>,
    stop_active: Vec<Range<usize>>,
    stop_len: usize,
    /// Editor text / caret of the previous frame, to notice typing.
    editor_prev: (usize, usize),
    /// W1a: the statement Cmd+Enter would run (byte range), cached by
    /// (text hash, caret / selection) so `split` runs only when they change.
    run_hint: RunHint,
    /// W1a: DML sent in the open manual transaction (Commit asks first).
    tx_writes: Vec<String>,
    /// W2c: select this byte range and scroll it into view (Find in files).
    goto: Option<Range<usize>>,
    /// W4a: extra carets (the widget's own caret is the primary one).
    carets: Vec<crate::editing::Sel>,
    /// W4a: selections before each ⌥↑, for ⌥↓.
    expand_stack: Vec<crate::editing::Sel>,
    /// X6: parse-check findings (advisory).
    parse: parse_check::ParseState,
    /// X6: the plan pinned for "Compare plans" (tab title, plan).
    pinned_plan: Option<(String, plan::Plan)>,
    /// W4a: the editor's rect last frame (⌘-click adds a caret there).
    editor_rect: Option<egui::Rect>,
    /// W4a: where the caret was last drawn (popups anchor there).
    caret_rect: Option<egui::Rect>,
    in_tx: bool,
    tabs: Vec<ResultTab>,
    active_tab: usize,
    /// request id -> tab index
    pending: HashMap<u64, usize>,
    /// `select count(*)` requests -> tab index (fills an "N+" total).
    counts: HashMap<u64, usize>,
    /// W4b: one-off requests that feed no result tab (counts, statistics).
    aux: HashMap<u64, navigate::Aux>,
    /// Statements waiting their turn: one runs at a time so an error can
    /// stop the chain (DataGrip asks Stop / Retry / Ignore inline).
    queue: VecDeque<sql::Statement>,
    chain_id: Option<u64>,
    chain_current: Option<sql::Statement>,
    chain_error: Option<String>,
    ignore_errors: bool,
}

impl Console {
    fn new(uid: u64, name: String, ctx: egui::Context, text: String) -> Self {
        Self {
            uid,
            shown_uid: None,
            results_uid: None,
            name,
            db: DbHandle::spawn(move || ctx.request_repaint()),
            connected: false,
            connecting: false,
            source: String::new(),
            file: None,
            saved_text: text.clone(),
            changed_at: None,
            guard_block: None,
            editor: text,
            cursor: None,
            completion: None,
            stops: Vec::new(),
            stop_active: Vec::new(),
            stop_len: 0,
            editor_prev: (0, 0),
            run_hint: RunHint::default(),
            tx_writes: Vec::new(),
            goto: None,
            carets: Vec::new(),
            expand_stack: Vec::new(),
            parse: parse_check::ParseState::default(),
            pinned_plan: None,
            editor_rect: None,
            caret_rect: None,
            in_tx: false,
            tabs: Vec::new(),
            active_tab: 0,
            pending: HashMap::new(),
            counts: HashMap::new(),
            aux: HashMap::new(),
            queue: VecDeque::new(),
            chain_id: None,
            chain_current: None,
            chain_error: None,
            ignore_errors: false,
        }
    }
}

/// What the prod guard refused in a console.
struct GuardBlock {
    statements: Vec<sql::Statement>,
    message: String,
}

/// One statement run from a console, kept in the history panel and on disk.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct HistoryEntry {
    when: String,
    console: String,
    /// Data source name (V3; empty in older files).
    #[serde(default)]
    source: String,
    sql: String,
    /// W4a: order number in this run (not saved; set on load).
    #[serde(skip)]
    seq: u64,
    /// W4a: did it run without an error? None = older entry / still running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ok: Option<bool>,
}

/// Most recent statements kept (older ones fall off the file).
const HISTORY_LIMIT: usize = 500;

pub struct DBreakApp {
    explorer_filter: String,

    consoles: Vec<Console>,
    active: usize,
    next_console: usize,
    page_size: usize,
    tx_mode: TxMode,
    next_id: u64,

    history: Vec<HistoryEntry>,
    show_history: bool,
    /// W4a: history panel search + filters.
    hist: history::HistoryState,
    /// W4a: pinned statements (`<ws>/favorites.toml`).
    favorites: Vec<history::Favorite>,
    /// W4a: request id → history seq, waiting for ok / error.
    hist_pending: HashMap<u64, u64>,
    /// W4a: ⌘E recent statements popup.
    recent: Option<history::RecentPopup>,
    /// W4a: keymap page.
    keymap_page: keymap_page::KeymapPage,
    /// W4a: keyword case used by Format (settings.json).
    keyword_case: crate::format::KeywordCase,
    /// X4: DBML code pane width (remembered in settings).
    code_pane_w: f32,
    /// W4a: ⇧F6 rename popup.
    rename: Option<editor::RenameState>,
    /// Statements waiting for `:name` values, and the remembered values.
    param_prompt: Option<Vec<sql::Statement>>,
    param_values: BTreeMap<String, String>,
    /// Show each statement's result under the editor (notebook-like) as well.
    results_in_editor: bool,
    /// W1b: console results in the bottom tool window or inside the console tab.
    results_placement: ResultsPlacement,
    /// W2b: the `native_title_bar` setting (applies on the next start).
    native_title_bar: bool,
    /// W2b: the title bar this run was started with.
    titlebar: TitleBar,
    /// W1b: one-shot dock requests: bring a table tab / a tool tab to the
    /// front, collapse (`Some(true)`), expand or toggle (`None`) the tool window.
    focus_table: Option<u64>,
    focus_tool: Option<Tab>,
    /// Placement the editor / tool window split was last sized for.
    placement_applied: ResultsPlacement,
    tool_collapse: Option<Option<bool>>,
    log: Vec<LogLine>,
    show_log: bool,
    autorun: bool,
    /// DBREAK_SCREENSHOT=<path.png>: save a frame once results are in, then quit.
    screenshot_path: Option<String>,
    screenshot_requested: bool,
    /// DBREAK_DEMO=stage|submit: stage a few edits on the first editable
    /// result (and submit them) — used for screenshots and smoke tests.
    demo: Option<String>,
    demo_state: u8,
    demo_force_complete: bool,
    /// Completion labels chosen recently, most recent first (ranking bonus).
    recent_completions: Vec<String>,
    /// X1: common values per (source, schema, table, column) for value
    /// suggestions, the ones being fetched, and a counter bumped on arrival.
    value_cache: HashMap<(String, String, String, String), Vec<String>>,
    /// X6: Load distinct values results by source id + query: (time, rows).
    distinct_cache: HashMap<String, DistinctEntry>,
    value_pending: HashSet<(String, String, String, String)>,
    value_gen: u64,
    /// `value_gen` the open popups were built with.
    value_gen_seen: u64,
    /// X6: parse-check results from the background passes.
    parse_chan: parse_check::ParseChan,
    /// W2b: when the current demo step started (seconds, egui time).
    demo_t0: f64,

    // ---- V1 shell
    /// X2: active theme, user themes, appearance, theme editor.
    themes: appearance::Themes,
    /// Taken out while the dock is drawn (the tab viewer borrows the app).
    dock: Option<DockState<Tab>>,
    side: Option<SideView>,
    toasts: Toasts,
    palette: CommandPalette,
    logo: Option<egui::TextureHandle>,
    /// W1a: the About window is open.
    about_open: bool,
    /// X6b: the password prompt of a source that asks on connect.
    pw_prompt: Option<sources::PwPrompt>,
    /// W1a: the confirmation dialog in front of a risky write.
    confirm: Option<Confirm>,
    /// W1a: the Export window.
    export_dlg: Option<export_dialog::ExportDialog>,
    /// Last folder chosen in a save dialog (settings.json; "" = Downloads).
    export_dir: String,
    /// Save layout / settings to ~/.config/dbreak (off in demo runs).
    persist: bool,
    layout_saved: String,
    layout_checked_at: f64,
    settings_saved: Settings,
    /// Whether the console pane was last sized for results-in-editor.
    notebook_applied: bool,

    // ---- V2 data table
    /// Density, freeze and per-table column widths / hidden columns.
    grid_prefs: shell::GridPrefs,
    /// The result tab that last got a click: grid shortcuts go there.
    focus_result: Option<u64>,
    /// The Record dock tab (selected row, vertical).
    show_record: bool,

    // ---- V3 workspace
    ctx: egui::Context,
    ws_name: String,
    /// `~/.config/dbreak/workspaces/<name>` (None in demo runs).
    ws_dir: Option<std::path::PathBuf>,
    ws_saved: String,
    sources: Vec<SourceState>,
    /// Source new consoles bind to (the last one picked).
    active_source: String,
    secrets: Secrets,
    source_editor: Option<SourceEditor>,
    /// (source index, console uid to re-run in) waiting for "allow writes".
    guard_confirm: Option<(usize, Option<u64>)>,
    /// W2b: the Rename… window of the explorer.
    rename_dlg: Option<menus::RenameDlg>,
    /// W2c: the Import from CSV window.
    import_dlg: Option<import_dialog::ImportDialog>,
    /// W2c: Find in files (the tool window's `Find` tab).
    find: find_panel::FindPanel,
    show_find: bool,
    /// X2: the Settings tab in the editor area.
    show_settings: bool,
    /// X2: the first-run Welcome tab.
    show_welcome: bool,
    /// X2: the ⌘? cheat sheet.
    cheat_sheet: bool,
    settings_page: settings_page::SettingsPage,
    /// X2: a dock tab to bring to the front on the next `sync_dock`.
    focus_tab: Option<Tab>,
    /// X2: slim (run controls in the console toolbar) or classic top bar.
    top_bar: appearance::TopBar,
    /// W2b: the Properties window (data source id).
    props_source: Option<String>,
    /// W2b: refresh this source's explorer once that console is idle.
    reload_after: Option<(u64, String)>,
    snippets: Vec<crate::snippets::Snippet>,
    query_files: Vec<String>,
    query_scan_at: f64,
    /// Queries panel: (file, new name) being renamed.
    renaming: Option<(String, String)>,
    new_workspace: Option<String>,
    /// Bring this console's dock tab to the front once.
    focus_console: Option<u64>,

    // ---- V4 ERD
    erds: Vec<erd::ErdView>,
    /// Bring this ERD tab to the front once.
    focus_erd: Option<u64>,
    erd_png: Option<erd::PngJob>,

    // ---- W3b schema compare
    compare_dlg: Option<compare::CompareDlg>,
    /// X6: the Generate data window.
    gen_win: Option<Box<datagen_win::GenWin>>,
    /// X5: `Import migrations…` (ERD Design mode).
    migrations_dlg: Option<migrations::MigrationsDlg>,
    /// X5: `Export migration…`.
    export_mig_dlg: Option<migrations::ExportMigDlg>,
    compares: Vec<compare::CompareView>,
    /// Bring this Compare tab to the front once.
    focus_compare: Option<u64>,
    /// Demo `compare`: the session that makes / drops the scratch schema.
    demo_db: Option<(usize, DbHandle)>,

    // ---- V6 terminal
    /// The terminal popup is open, at this y (the activity-bar button's top).
    terminal_menu: Option<f32>,
    terminal_button_hovered: bool,
    /// Preferred terminal app ("" = the platform default).
    terminal_app: String,

    // ---- W2a built-in terminal (tool window `Terminal` tab)
    terms: Vec<termview::TermTab>,
    term_active: usize,
    term_uid: u64,
    /// Give the active terminal keyboard focus on the next frame.
    term_focus_req: bool,
    /// Last grid size (rows, cols), for new terminals.
    term_last_size: Option<(u16, u16)>,
    /// One-shot: the editor area's share of the height (terminal demos).
    tool_top_fraction: Option<f32>,

    // ---- V6 assistant
    assistant: Assistant,
    show_assistant: bool,
    /// Bring the Assistant tab to the front once.
    focus_assistant: bool,
    ai: crate::ai::AiSettings,

    // ---- V6 MCP server
    mcp: mcp::McpState,

    // ---- W4b data navigation
    /// The Related rows popover.
    related: Option<navigate::RelatedPopup>,
}

impl DBreakApp {
    pub fn new(cc: &eframe::CreationContext<'_>, ws_name: String) -> Self {
        crate::ui::fonts::install(&cc.egui_ctx, Default::default());
        // Demo / screenshot runs never read or write the owner's saved state.
        let unattended =
            crate::env::var_os("SCREENSHOT").is_some() || crate::env::var_os("DEMO").is_some();
        // DBREAK_KEEP_STATE=1: shoot a real workspace (with HOME pointed
        // somewhere harmless); the keychain stays off in unattended runs.
        let persist = !unattended || crate::env::var_os("KEEP_STATE").is_some();
        if persist {
            crate::env::migrate_config_dir();
        }
        let ws_dir = if persist {
            wsp::config_root().map(|root| {
                if ws_name == wsp::DEFAULT_WORKSPACE {
                    wsp::migrate_legacy(&root);
                }
                let dir = wsp::workspace_dir(&root, &ws_name);
                std::fs::create_dir_all(dir.join("queries")).log_warn("create the queries dir");
                dir
            })
        } else {
            None
        };
        let settings = match &ws_dir {
            Some(d) => shell::load_settings(d),
            None => Settings::default(),
        };
        let themes = appearance::Themes::from_settings(&settings, ws_dir.is_some());
        themes.apply(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let demo = crate::env::var("DEMO");
        let settings_terminal = settings.terminal.clone();
        let settings_top_bar = settings.top_bar;
        let settings_export_dir = settings.export_dir.clone();
        let settings_ai = settings.ai.clone();
        let settings_mcp = settings.mcp.clone();

        // ---- data sources: saved ones, plus an unsaved one from PG* vars.
        let ws_file = ws_dir
            .as_deref()
            .map(files::read_workspace)
            .unwrap_or_default();
        // DBREAK_NO_KEYCHAIN=1 keeps passwords in memory in the app too.
        let mut secrets = Secrets::new(!unattended && crate::env::var_os("NO_KEYCHAIN").is_none());
        let mut sources: Vec<SourceState> = ws_file
            .sources
            .iter()
            .map(|d| SourceState::new(d.clone(), true, &ctx))
            .collect();
        // X2 demo `welcome` starts without any source (PG* ignored).
        let env = std::env::var_os("PGHOST").is_some() && demo.as_deref() != Some("welcome");
        if env {
            let info = ConnectionInfo::from_env();
            let ds = DataSource {
                id: "env".into(),
                name: info.database.clone(),
                host: info.host.clone(),
                port: info.port,
                user: info.user.clone(),
                database: info.database.clone(),
                ssl: info.ssl,
                ..Default::default()
            };
            secrets.remember("env", info.password.clone());
            // Demo modes with two sources: the same DB as dev + prod (W1b
            // `erd` draws the prod one, red badge).
            if matches!(
                demo.as_deref(),
                Some("sources" | "readonly" | "readonly-allow" | "erd")
            ) {
                let mut dev = ds.clone();
                dev.name = format!("{}-dev", info.database);
                dev.group = Group::Dev;
                let mut prod = ds.clone();
                prod.id = "env-prod".into();
                prod.name = format!("{}-prod", info.database);
                prod.group = Group::Prod;
                prod.read_only = true;
                secrets.remember("env-prod", info.password.clone());
                sources.insert(0, SourceState::new(prod, false, &ctx));
                sources.insert(0, SourceState::new(dev, false, &ctx));
            } else {
                let mut ds = ds;
                if demo.as_deref() == Some("terminal") {
                    ds.name = format!("{}-prod", info.database);
                    ds.group = Group::Prod;
                }
                sources.insert(0, SourceState::new(ds, false, &ctx));
            }
        }
        // V5: DBREAK_SQLITE=<file|:memory:> adds an unsaved SQLite source.
        if let Some(path) = crate::env::var("SQLITE").filter(|p| !p.is_empty()) {
            let ds = DataSource {
                id: "env-sqlite".into(),
                name: wsp::file_label(&path),
                kind: wsp::Kind::Sqlite,
                path,
                port: 0,
                ..Default::default()
            };
            let at = sources.iter().take_while(|s| !s.saved).count();
            sources.insert(at, SourceState::new(ds, false, &ctx));
        }
        // V5: DBREAK_MYSQL=mysql://user:pass@host:port/db adds an unsaved
        // MySQL source (password kept in memory only, like PGPASSWORD).
        if let Some(url) = crate::env::var("MYSQL").filter(|u| !u.is_empty()) {
            match wsp::parse_url(&url) {
                Ok(u) => {
                    let database = u.database.unwrap_or_default();
                    let ds = DataSource {
                        id: "env-mysql".into(),
                        name: if database.is_empty() {
                            "mysql".into()
                        } else {
                            database.clone()
                        },
                        kind: wsp::Kind::Mysql,
                        host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
                        port: u.port.unwrap_or(3306),
                        user: u.user.unwrap_or_else(|| "root".into()),
                        database,
                        ssl: u.ssl.unwrap_or_default(),
                        ..Default::default()
                    };
                    secrets.remember("env-mysql", u.password.unwrap_or_default());
                    let at = sources.iter().take_while(|s| !s.saved).count();
                    sources.insert(at, SourceState::new(ds, false, &ctx));
                }
                Err(e) => tracing::warn!("DBREAK_MYSQL ignored: {e}"),
            }
        }
        let show_welcome = sources.is_empty() && matches!(demo.as_deref(), None | Some("welcome"));
        let has = |id: &str| sources.iter().any(|s| s.ds.id == id);
        let active_source = if matches!(demo.as_deref(), Some("readonly" | "readonly-allow")) {
            "env-prod".to_owned()
        } else if demo.as_deref() == Some("sqlite") && has("env-sqlite") {
            "env-sqlite".to_owned()
        } else if demo.as_deref() == Some("mysql") && has("env-mysql") {
            "env-mysql".to_owned()
        } else if has(&ws_file.active_source) && !env {
            ws_file.active_source.clone()
        } else {
            sources.first().map(|s| s.ds.id.clone()).unwrap_or_default()
        };

        // ---- consoles: the workspace's files, or one fresh console.
        let default_text = crate::env::var("EDITOR")
            .map(|s| s + "\n")
            .unwrap_or_else(|| "select * from menu\n".to_owned());
        let queries = ws_dir.as_ref().map(|d| d.join("queries"));
        let mut consoles: Vec<Console> = Vec::new();
        if let Some(q) = &queries {
            for e in &ws_file.consoles {
                let text = std::fs::read_to_string(q.join(&e.file)).unwrap_or_default();
                let mut c = Console::new(
                    e.uid,
                    e.file.trim_end_matches(".sql").to_owned(),
                    ctx.clone(),
                    text,
                );
                c.file = Some(e.file.clone());
                c.source = if has(&e.source) {
                    e.source.clone()
                } else {
                    active_source.clone()
                };
                consoles.push(c);
            }
        }
        if consoles.is_empty() {
            let file = "console.sql".to_owned();
            let text = queries
                .as_ref()
                .and_then(|q| std::fs::read_to_string(q.join(&file)).ok())
                .unwrap_or(default_text.clone());
            let mut c = Console::new(1, "console".into(), ctx.clone(), text);
            if let Some(q) = &queries {
                if !q.join(&file).exists() {
                    std::fs::write(q.join(&file), &c.editor)
                        .log_warn("write the first console file");
                }
                c.file = Some(file);
            }
            c.source = active_source.clone();
            consoles.push(c);
        }
        if crate::env::var_os("EDITOR").is_some() {
            consoles[0].editor = default_text;
        }
        shell::reserve_uids(consoles.iter().map(|c| c.uid).max().unwrap_or(1));
        let uids: Vec<u64> = consoles.iter().map(|c| c.uid).collect();
        let (dock, layout_migrated) = ws_dir
            .as_deref()
            .and_then(|d| shell::load_layout(d, &uids))
            .unwrap_or_else(|| (shell::default_dock(uids[0]), false));
        let snippets = files::all_snippets(ws_dir.as_deref());
        // The console in front of the restored layout is the active one.
        let front = dock.main_surface().iter().find_map(|n| {
            let leaf = n.get_leaf()?;
            match leaf.tabs().get(leaf.active.0) {
                Some(Tab::Console(u)) => Some(*u),
                _ => None,
            }
        });
        let first_active = front
            .and_then(|u| consoles.iter().position(|c| c.uid == u))
            .unwrap_or(0);

        let mut app = Self {
            explorer_filter: String::new(),
            consoles,
            active: first_active,
            next_console: 2,
            page_size: db::DEFAULT_PAGE_SIZE,
            tx_mode: TxMode::Auto,
            next_id: 1,
            history: if persist { load_history() } else { Vec::new() },
            show_history: false,
            hist: Default::default(),
            favorites: Vec::new(),
            hist_pending: HashMap::new(),
            recent: None,
            keymap_page: Default::default(),
            keyword_case: settings.keyword_case,
            code_pane_w: settings.code_pane_w,
            rename: None,
            param_prompt: None,
            param_values: BTreeMap::new(),
            results_in_editor: false,
            // DBREAK_RESULTS=inline|bottom overrides the setting (demos, shots).
            results_placement: match crate::env::var("RESULTS").as_deref() {
                Some("inline") => ResultsPlacement::Inline,
                Some("bottom") => ResultsPlacement::Bottom,
                _ => settings.results_placement,
            },
            focus_table: None,
            focus_tool: None,
            placement_applied: settings.results_placement,
            native_title_bar: settings.native_title_bar,
            titlebar: titlebar::resolve(&ws_name),
            tool_collapse: None,
            log: Vec::new(),
            show_log: true,
            autorun: crate::env::var_os("AUTORUN").is_some(),
            screenshot_path: crate::env::var("SCREENSHOT"),
            screenshot_requested: false,
            demo,
            demo_state: 0,
            demo_t0: 0.0,
            demo_force_complete: false,
            recent_completions: Vec::new(),
            value_cache: HashMap::new(),
            distinct_cache: HashMap::new(),
            value_pending: HashSet::new(),
            value_gen: 0,
            value_gen_seen: 0,
            parse_chan: parse_check::ParseChan::default(),
            themes,
            dock: Some(dock),
            // X2: Settings left the side panel for a tab.
            side: settings.side.map(|v| {
                if v == SideView::Settings {
                    SideView::Explorer
                } else {
                    v
                }
            }),
            toasts: Toasts::default(),
            palette: CommandPalette::default(),
            logo: load_logo(&cc.egui_ctx),
            about_open: false,
            pw_prompt: None,
            confirm: None,
            export_dlg: None,
            export_dir: settings_export_dir,
            persist,
            layout_saved: String::new(),
            layout_checked_at: 0.0,
            grid_prefs: settings.grid.clone(),
            settings_saved: settings,
            notebook_applied: false,
            focus_result: None,
            show_record: false,
            ctx,
            ws_name,
            ws_saved: String::new(),
            ws_dir,
            sources,
            active_source,
            secrets,
            source_editor: None,
            guard_confirm: None,
            rename_dlg: None,
            import_dlg: None,
            find: Default::default(),
            show_find: false,
            show_settings: false,
            show_welcome,
            cheat_sheet: false,
            settings_page: Default::default(),
            focus_tab: None,
            top_bar: settings_top_bar,
            props_source: None,
            reload_after: None,
            snippets,
            query_files: Vec::new(),
            query_scan_at: f64::NEG_INFINITY,
            renaming: None,
            new_workspace: None,
            focus_console: None,
            erds: Vec::new(),
            focus_erd: None,
            erd_png: None,
            compare_dlg: None,
            gen_win: None,
            migrations_dlg: None,
            export_mig_dlg: None,
            compares: Vec::new(),
            focus_compare: None,
            demo_db: None,
            terminal_menu: None,
            terminal_button_hovered: false,
            terminal_app: settings_terminal,
            terms: Vec::new(),
            term_active: 0,
            term_uid: 0,
            term_focus_req: false,
            term_last_size: None,
            tool_top_fraction: None,
            assistant: Assistant::default(),
            show_assistant: false,
            focus_assistant: false,
            ai: settings_ai,
            mcp: mcp::McpState::new(settings_mcp),
            related: None,
        };
        app.load_favorites();
        if let Some(note) = keymap_page::load_keymap(app.persist) {
            app.log(note, true);
        }
        if layout_migrated {
            app.log(
                "layout: the saved layout is from before the editor area / tool window split \
                 (W1b); started from the default layout",
                false,
            );
        }
        // Sources from the environment (PG*, DBREAK_SQLITE / _MYSQL)
        // connect at once (demos); saved sources connect when opened in the
        // explorer or used by a console.
        if app.sources.iter().any(|s| !s.saved) {
            for si in 0..app.sources.len() {
                if !app.sources[si].saved {
                    app.connect_source(si);
                }
            }
        } else if app.sources.is_empty() && !app.show_welcome {
            // X2: a first run gets the Welcome tab instead of the editor.
            app.open_editor_new();
        }
        if app.demo.as_deref() == Some("editor")
            && let Some(si) = app.sources.iter().position(|s| !s.saved)
        {
            app.open_editor(si);
            if let Some(e) = app.source_editor.as_mut() {
                e.draft.name = format!("{}-dev", e.draft.database);
                e.draft.group = Group::Dev;
            }
        }
        app
    }

    /// New console bound to the active console's data source.
    fn new_console(&mut self, _ctx: &egui::Context) {
        let id = self.consoles[self.active].source.clone();
        let id = if id.is_empty() {
            self.active_source.clone()
        } else {
            id
        };
        self.new_console_bound(&id);
    }

    fn close_console(&mut self, i: usize) {
        if self.consoles.len() <= 1 {
            return;
        }
        // Flush the file before the console goes.
        if let (Some(dir), Some(file)) = (self.queries_dir(), self.consoles[i].file.clone())
            && self.consoles[i].editor != self.consoles[i].saved_text
            && let Err(e) = std::fs::write(dir.join(&file), &self.consoles[i].editor)
        {
            tracing::warn!("console {file} not saved on close: {e}");
            self.log(format!("console {file} not saved on close: {e}"), true);
        }
        self.consoles.remove(i);
        if self.active >= self.consoles.len() {
            self.active = self.consoles.len() - 1;
        }
    }

    fn push_history(&mut self, ci: usize, sql_text: &str) -> u64 {
        let seq = self.history.last().map_or(0, |e| e.seq) + 1;
        let e = HistoryEntry {
            seq,
            ok: None,
            when: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            console: self.consoles[ci].name.clone(),
            source: self.source_name(ci),
            sql: sql_text.to_owned(),
        };
        self.history.push(e);
        if self.history.len() > HISTORY_LIMIT {
            let drop = self.history.len() - HISTORY_LIMIT;
            self.history.drain(0..drop);
        }
        // Demo / screenshot runs never write the owner's config folder.
        if self.persist {
            save_history(&self.history);
        }
        seq
    }

    /// Scripted edits for DBREAK_DEMO (see field docs).
    fn run_demo(&mut self, ctx: &egui::Context, tab: usize) {
        let Some(mode) = self.demo.clone() else {
            return;
        };
        if matches!(
            mode.as_str(),
            "erd" | "erd-light" | "erd-focus" | "graph" | "erd-export" | "erd-path" | "erd-present"
        ) {
            self.erd_demo(ctx, &mode);
            return;
        }
        if mode == "compare" {
            self.compare_demo(ctx);
            return;
        }
        // W3b "compare-window": the Compare schemas window from `shop`.
        if mode == "compare-window" {
            if self.demo_state == 0
                && let Some(si) = self
                    .sources
                    .iter()
                    .position(|s| s.tables.iter().any(|t| t.schema == "shop"))
            {
                self.open_compare(Some((si, Some("shop".into()))));
                self.demo_state = 7;
            }
            if (7..13).contains(&self.demo_state) {
                self.demo_state += 1;
                if self.demo_state == 13 {
                    self.demo_state = 3;
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            return;
        }
        if mode == "keymap" {
            self.keymap_demo();
            return;
        }
        if mode == "format" || mode == "multicursor" {
            self.editor_demo(ctx, &mode);
            return;
        }
        if matches!(
            mode.as_str(),
            "design"
                | "design-alter"
                | "design-relation"
                | "design-nm"
                | "design-code"
                | "design-groups"
                | "migrations"
                | "timeline"
                | "export-migration"
        ) {
            self.design_demo(ctx, &mode);
            return;
        }
        // W2a "terminal" / "terminal-colors": the built-in terminal.
        if mode == "terminal" || mode == "terminal-colors" {
            self.term_demo(&mode);
            return;
        }
        // W1a "highlight": three statements, the caret in the second; its
        // tint + gutter bar show what Cmd+Enter runs (and it is run).
        if mode == "highlight" {
            if self.demo_state == 0 && !self.tables().is_empty() {
                let text = "-- Cmd+Enter runs the tinted statement\n\
                            select id, name, price from menu where price > 80 order by price;\n\n\
                            select m.name, count(o.id) as orders\n  \
                            from menu m\n  \
                            left join orders o on o.menu_id = m.id\n  \
                            group by m.name\n  \
                            order by orders desc\n  \
                            limit 10;\n\n\
                            select count(*) from orders;\n";
                let caret = text.find("left join").unwrap_or(0) + 5;
                let c = &mut self.consoles[self.active];
                c.editor = text.into();
                c.cursor = Some(caret..caret);
                self.execute_at_caret();
                self.demo_state = 3;
            }
            return;
        }
        // W1a "confirm": a DELETE without WHERE from the console stops at the
        // confirmation dialog (red linter warning, SQL, source). Nothing runs.
        if mode == "confirm" {
            if self.demo_state == 0 && !self.tables().is_empty() {
                let text = "-- tidy up the test orders\ndelete from orders;\n";
                let caret = text.find("orders;").unwrap_or(0);
                let c = &mut self.consoles[self.active];
                c.editor = text.into();
                c.cursor = Some(caret..caret);
                self.execute_at_caret();
                self.demo_state = 3;
            }
            return;
        }
        // W1b "layout": three tables from the explorer beside the console,
        // a query's result in the bottom Results pane, a linter finding in
        // Problems.
        if mode == "layout" {
            if self.demo_state == 0
                && !self.tables().is_empty()
                && self.consoles[self.active].connected
            {
                self.show_log = true;
                for t in ["menu", "orders", "notes"] {
                    self.open_table("public".into(), t.into());
                }
                let text = "select m.name, count(o.id) as orders\n\
                            from menu m\n\
                            left join orders o on o.menu_id = m.id\n\
                            group by m.name\n\
                            order by orders desc;\n\n\
                            -- the linter flags this one (see Problems)\n\
                            delete from orders;\n";
                let c = &mut self.consoles[self.active];
                c.editor = text.into();
                c.cursor = Some(3..3);
                self.execute_at_caret();
                self.demo_state = 1;
            } else if self.demo_state == 1
                && self.consoles[self.active]
                    .tabs
                    .iter()
                    .all(|t| t.page.is_some() && !t.running)
                && self.consoles[self.active].pending.is_empty()
            {
                self.focus_console = Some(self.consoles[self.active].uid);
                self.demo_state = 3;
            }
            return;
        }
        // W2b "menus:rename": Rename… on public.menu → menus stops at the
        // confirmation dialog (nothing runs).
        if mode == "menus:rename" {
            if self.demo_state == 0 && !self.tables().is_empty() {
                let text = menus::rename_sql(self.sources[0].ds.kind, "public", "menu", "menus");
                self.run_explorer_write(0, text, "Rename table?");
                self.demo_state = 3;
            }
            return;
        }
        // W2b "menus[:source|schema|column]": a right-click menu of the
        // explorer held open (see `menus::demo_menu_of`). A few frames pass
        // between steps so the popup has its size before the shot.
        if menus::demo_menu_of(&mode).is_some() {
            let now = ctx.input(|i| i.time);
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.demo_state = 1;
                self.demo_t0 = now;
            } else if self.demo_state == 1 && now - self.demo_t0 > 0.6 {
                // The popup has faded in.
                self.demo_state = 3;
            }
            ctx.request_repaint();
            return;
        }
        // W2c "import": the Import window on demo/import-sample.csv → a new
        // table in public, mapping + preview on screen. Nothing is imported.
        if mode == "import" {
            if self.demo_state == 0 && !self.tables().is_empty() {
                let path = std::path::PathBuf::from("demo/import-sample.csv");
                self.open_import(
                    0,
                    import_dialog::ImportInto::NewIn("public".into()),
                    Some(path),
                );
                self.demo_state = 1;
                self.demo_t0 = ctx.input(|i| i.time);
            } else if self.demo_state == 1 && ctx.input(|i| i.time) - self.demo_t0 > 0.6 {
                // The window has settled on its size.
                self.demo_state = 3;
            }
            ctx.request_repaint();
            return;
        }
        // W2c "find": usages of menu.price across the console, snippets and
        // schema objects (a view and a function in `reports`) in the Find tab.
        // "goto": the palette with a column query.
        // "goto-col": what picking `shop.reviews.body` does — the table opens
        // with the column scrolled into view and its header flashing.
        if mode == "goto-col" {
            let now = ctx.input(|i| i.time);
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.goto_column(0, "shop", "reviews", "body");
                self.demo_state = 1;
                self.demo_t0 = now;
            } else if self.demo_state == 1 && now - self.demo_t0 > 0.5 {
                self.demo_state = 3;
            }
            ctx.request_repaint();
            return;
        }
        if mode == "find" || mode == "goto" {
            let now = ctx.input(|i| i.time);
            let routines = self.sources.first().is_some_and(|s| !s.routines.is_empty());
            if self.demo_state == 0 && !self.tables().is_empty() && (routines || now > 6.0) {
                if mode == "find" {
                    let text = "-- weekly report\n\
                                select m.name, m.price, sum(o.qty) as sold\n\
                                from menu m\n\
                                join orders o on o.menu_id = m.id\n\
                                group by m.name, m.price\n\
                                order by sold desc;\n\n\
                                update menu set price = price * 1.05 where id = :id;\n";
                    let c = &mut self.consoles[self.active];
                    c.editor = text.into();
                    c.cursor = Some(3..3);
                    self.find_usages(Some("menu".into()), "price".into());
                    self.tool_top_fraction = Some(0.42);
                } else {
                    self.palette.open_with("price");
                }
                self.demo_state = 1;
                self.demo_t0 = now;
            } else if self.demo_state == 1
                && self.find.running.is_none()
                && now - self.demo_t0 > 0.8
            {
                if mode == "find" {
                    self.find.sel = 1;
                }
                self.demo_state = 3;
            }
            ctx.request_repaint();
            return;
        }
        // X2 "settings": the Settings tab at Appearance (theme gallery).
        // "theme-editor": the editor on a copy of DBreak Dark with two
        // edits (one that fails contrast) previewing live. Nothing is saved.
        if mode == "settings" || mode == "theme-editor" {
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.open_settings(Some(settings_page::Page::Appearance));
                if mode == "theme-editor" {
                    self.start_theme_editor();
                    if let Some(ed) = self.settings_page.editor.as_mut() {
                        ed.name = "Night Toast".into();
                        ed.work.ui.accent = Color32::from_rgb(0xF5, 0xB9, 0x7A);
                        ed.work.ui.text_faint = Color32::from_rgb(0x4A, 0x50, 0x60);
                        self.themes.current = ed.work.clone();
                        self.themes.dirty = true;
                    }
                }
                self.show_log = false;
                // The page gets the height; the empty tool window folds.
                self.tool_collapse = Some(Some(true));
                self.demo_state = 3;
            }
            ctx.request_repaint();
            return;
        }
        // X2 "welcome": first run, no data source (PG* ignored), the
        // Welcome tab after a few frames (fonts and logo loaded).
        if mode == "welcome" {
            if self.demo_state == 0 && ctx.input(|i| i.time) > 1.0 {
                self.show_log = false;
                self.tool_collapse = Some(Some(true));
                self.demo_state = 3;
            }
            ctx.request_repaint();
            return;
        }
        // X2 "cheat-sheet": the ⌘? overlay over the connected shell.
        if mode == "cheat-sheet" {
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.cheat_sheet = true;
                self.demo_state = 3;
            }
            return;
        }
        // W1a "about": the About window over the connected shell.
        if mode == "about" {
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.about_open = true;
                self.demo_state = 3;
            }
            return;
        }
        // "ddl:<name>": open the DDL tab of a public table.
        if let Some(name) = mode.strip_prefix("ddl:") {
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.open_ddl("public", name);
                self.demo_state = 3;
            }
            return;
        }
        // "history": a second console in its own transaction, history panel open,
        // a `:name` parameter prompt on screen.
        if mode == "history" {
            self.history_demo(ctx);
            return;
        }
        // V6 "assistant" / "ai-error" / "settings-ai": the chat with canned
        // replies (FakeProvider: no network, no key).
        if matches!(mode.as_str(), "assistant" | "ai-error" | "settings-ai") {
            self.assistant_demo(&mode);
            return;
        }
        // X6 "fetch-more": public.orders, then Fetch more twice (rows
        // appended under the first page; read-only).
        if mode == "fetch-more" {
            let ready = |app: &Self| {
                app.consoles[app.active]
                    .tabs
                    .last()
                    .is_some_and(|t| t.page.is_some() && !t.running)
            };
            match self.demo_state {
                0 if !self.tables().is_empty() => {
                    self.page_size = 200;
                    self.open_table("public".into(), "orders".into());
                    self.demo_state = 1;
                }
                1 | 2 if ready(self) => {
                    let i = self.consoles[self.active].tabs.len() - 1;
                    let next = self.consoles[self.active].tabs[i]
                        .page
                        .as_ref()
                        .map_or(0, |p| p.offset + p.rows.len());
                    self.consoles[self.active].tabs[i].append_next = true;
                    self.reload_page(i, next);
                    self.demo_state = if self.demo_state == 1 { 2 } else { 4 };
                }
                4 if ready(self) => {
                    let i = self.consoles[self.active].tabs.len() - 1;
                    let t = &mut self.consoles[self.active].tabs[i];
                    t.scroll_to = Some(590);
                    t.selected = Some((590, 1));
                    self.demo_state = 3;
                }
                _ => {}
            }
            return;
        }
        // X6 "generator": Generate data… on shop.orders with its parents
        // switched on (window only: nothing is applied).
        if mode == "generator" {
            if self.demo_state == 0
                && let Some(si) = self.csrc(self.active)
                && self.sources[si]
                    .tables
                    .iter()
                    .any(|t| t.schema == "shop" && t.name == "orders")
            {
                self.open_generator(si, "shop", "orders");
                if let Some(g) = self.gen_win.as_mut() {
                    for t in &mut g.plan.tables {
                        t.include = true;
                        t.rows = if t.name == "orders" { 200 } else { 50 };
                    }
                    g.plan.batch = 50;
                    g.dirty = true;
                }
                self.demo_state = 3;
            }
            return;
        }
        // X6 "explain-graph": explain analyze a join → Graph view.
        // "explain-compare": pin that plan, explain a filtered variant →
        // Compare. Read-only (EXPLAIN ANALYZE of SELECTs only).
        if mode == "explain-graph" || mode == "explain-compare" {
            const A: &str = "select m.name, count(*) from orders o join menu m on m.id = o.menu_id where o.qty > 1 group by m.name order by 2 desc";
            const B: &str = "select m.name, count(*) from orders o join menu m on m.id = o.menu_id where o.qty > 1 and m.id < 40 group by m.name order by 2 desc";
            // A finished plan tab whose statement contains `needle`.
            let has_plan = |app: &Self, needle: &str| {
                app.consoles[app.active]
                    .tabs
                    .iter()
                    .any(|t| t.plan.is_some() && !t.running && t.sql.contains(needle))
            };
            match self.demo_state {
                0 if !self.tables().is_empty() => {
                    self.consoles[self.active].editor = A.into();
                    self.consoles[self.active].cursor = Some(5..5);
                    self.explain_at_caret(true);
                    self.demo_state = 1;
                }
                1 if has_plan(self, "o.qty > 1 group") => {
                    let c = &mut self.consoles[self.active];
                    if mode == "explain-graph" {
                        if let Some(t) = c.tabs.iter_mut().rev().find(|t| t.plan.is_some()) {
                            t.plan_ui.mode = plan_graph::PlanMode::Graph;
                        }
                        self.demo_state = 3;
                    } else {
                        if let Some(t) = c.tabs.iter().rev().find(|t| t.plan.is_some())
                            && let Some(p) = &t.plan
                        {
                            c.pinned_plan = Some((t.title.clone(), p.clone()));
                        }
                        c.editor = B.into();
                        c.cursor = Some(5..5);
                        self.explain_at_caret(true);
                        self.demo_state = 2;
                    }
                }
                2 if has_plan(self, "m.id < 40") => {
                    let c = &mut self.consoles[self.active];
                    if let Some(t) = c.tabs.iter_mut().rev().find(|t| t.plan.is_some()) {
                        t.plan_ui.mode = plan_graph::PlanMode::Compare;
                    }
                    self.demo_state = 3;
                }
                _ => {}
            }
            return;
        }
        // "plan": explain analyze a join, screenshot the plan tab.
        if mode == "plan" {
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.consoles[self.active].editor =
                    "select m.name, count(*) from orders o join menu m on m.id = o.menu_id where o.qty > 1 group by m.name order by 2 desc".into();
                self.consoles[self.active].cursor = Some(5..5);
                self.explain_at_caret(true);
                self.demo_state = 1;
            } else if self.demo_state == 1
                && self.consoles[self.active]
                    .tabs
                    .last()
                    .is_some_and(|t| t.plan.is_some())
            {
                self.demo_state = 3;
            }
            return;
        }
        // "chain": three statements, the second fails → Stop/Retry/Ignore prompt,
        // results shown under the editor.
        if mode == "chain" {
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.results_in_editor = true;
                self.consoles[self.active].editor =
                    "select id, name, price from menu order by price desc limit 5;\nselect * from no_such_table;\nselect count(*) from orders;".into();
                let st = sql::split(&self.consoles[self.active].editor);
                self.run_statements(st);
                self.demo_state = 1;
            } else if self.demo_state == 1 && self.consoles[self.active].chain_error.is_some() {
                self.demo_state = 3;
            }
            return;
        }
        // "palette": the command palette over a loaded schema, filtered to "men".
        if mode == "palette" {
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.palette.open_with("men");
                self.demo_state = 1;
            } else if self.demo_state == 1 {
                self.demo_state = 3;
            }
            return;
        }
        // X6 "structure": shop.orders on its Structure side with a new
        // column, a comment, an index and a check pending (nothing applied).
        if mode == "structure" {
            let now = ctx.input(|i| i.time);
            let ci = self.active;
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.open_table("shop".into(), "orders".into());
                self.demo_state = 1;
                self.demo_t0 = now;
            } else if self.demo_state == 1
                && let Some(t) = self.consoles[ci]
                    .tabs
                    .iter_mut()
                    .find(|t| t.page.is_some() && !t.running)
            {
                t.view = structure::View::Structure;
                self.demo_state = 2;
                self.demo_t0 = now;
            } else if self.demo_state == 2 && now - self.demo_t0 > 0.6 {
                if let Some(v) = self.consoles[ci]
                    .tabs
                    .iter_mut()
                    .find_map(|t| t.structure.as_mut())
                {
                    structure::demo_edits(v);
                }
                self.demo_state = 4;
                self.demo_t0 = now;
            } else if self.demo_state == 4 && now - self.demo_t0 > 1.0 {
                self.demo_state = 3;
            }
            ctx.request_repaint();
            return;
        }
        // X1 "filter-row": shop.products with three filter-row cells applied
        // on the server (contains, range, comparison).
        // X1 "filter-values": shop.orders, the value picker of `status` open
        // with two values ticked.
        if mode == "filter-row" || mode == "filter-values" {
            let now = ctx.input(|i| i.time);
            let table = if mode == "filter-row" {
                "products"
            } else {
                "orders"
            };
            let ci = self.active;
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.open_table("shop".into(), table.into());
                self.demo_state = 1;
                self.demo_t0 = now;
            } else if self.demo_state == 1
                && let Some(t) = self.consoles[ci]
                    .tabs
                    .iter_mut()
                    .find(|t| t.page.is_some() && !t.running)
            {
                t.filter_row = true;
                if mode == "filter-row" {
                    for (c, v) in [("name", "1"), ("price", "50..100"), ("stock", ">10")] {
                        t.row_text.insert(c.into(), v.into());
                    }
                    t.row_dirty_at = Some(f64::MIN);
                }
                self.demo_state = 2;
                self.demo_t0 = now;
            } else if self.demo_state == 2 && now - self.demo_t0 > 1.2 {
                if mode == "filter-values" {
                    let d = self.dialect();
                    if let Some(t) = self.consoles[ci].tabs.iter_mut().find(|t| t.page.is_some()) {
                        let c = t
                            .page
                            .as_ref()
                            .and_then(|pg| pg.columns.iter().position(|x| x.name == "status"))
                            .unwrap_or(0);
                        let at = ctx
                            .data(|dm| {
                                dm.get_temp::<egui::Rect>(
                                    grid::filter_cell_id(t.uid, c).with("funnel"),
                                )
                            })
                            .map_or(egui::pos2(700.0, 200.0), |r| r.left_bottom());
                        let mut vp = table::ValuePick::new("status".into(), at, "", false);
                        vp.chosen.insert(Some("paid".into()));
                        vp.chosen.insert(Some("shipped".into()));
                        vp.age = 3;
                        let sql = table::value_pick_sql(t, d, "status");
                        let uid = t.uid;
                        t.value_pick = Some(vp);
                        if let Some(sql) = sql {
                            self.send_aux(ci, sql, navigate::Aux::ValuePick { uid });
                        }
                    }
                }
                self.demo_state = 4;
                self.demo_t0 = now;
            } else if self.demo_state == 4 && now - self.demo_t0 > 1.0 {
                self.demo_state = 3;
            }
            ctx.request_repaint();
            return;
        }
        // X1 "aggregate": shop.products with `name` pinned and a price × stock
        // range selected: the status bar shows COUNT / SUM / AVG / MIN / MAX /
        // MEDIAN. X1 "paste-rows": four spreadsheet rows with a header pasted
        // as staged new rows (never submitted).
        if mode == "aggregate" || mode == "paste-rows" {
            let now = ctx.input(|i| i.time);
            let ci = self.active;
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.open_table("shop".into(), "products".into());
                self.demo_state = 1;
                self.demo_t0 = now;
            } else if self.demo_state == 1
                && let Some(ti) = self.consoles[ci]
                    .tabs
                    .iter()
                    .position(|t| t.page.is_some() && !t.running)
            {
                let si = self.csrc(ci);
                let t = &mut self.consoles[ci].tabs[ti];
                let col = |t: &ResultTab, name: &str| {
                    t.page
                        .as_ref()
                        .and_then(|pg| pg.columns.iter().position(|x| x.name == name))
                        .unwrap_or(0)
                };
                if mode == "aggregate" {
                    let key = t.prefs_key();
                    self.grid_prefs
                        .tables
                        .entry(key)
                        .or_default()
                        .pinned
                        .push("name".into());
                    t.selected = Some((0, col(t, "price")));
                    t.sel_end = Some((11, col(t, "stock")));
                } else {
                    t.selected = Some((2, col(t, "name")));
                    let text = "sku\tname\tprice\tstock\n\
                                SKU-901\tOat latte\t95.00\t12\n\
                                SKU-902\tMatcha cloud\t110.00\t8\n\
                                SKU-903\tButter croissant\t65.00\t30\n\
                                SKU-904\tThai tea toast\t55.00\t\n";
                    paste_rows(
                        t,
                        sources::cols_in(&self.sources, si),
                        &shell::ColPrefs::default(),
                        text,
                    );
                    t.selected =
                        Some((t.page.as_ref().map_or(0, |p| p.rows.len()), col(t, "name")));
                    t.sel_end = None;
                }
                self.focus_result = Some(t.uid);
                self.demo_state = 2;
                self.demo_t0 = now;
            } else if self.demo_state == 2 && now - self.demo_t0 > 1.2 {
                self.demo_state = 3;
            }
            ctx.request_repaint();
            return;
        }
        // X1 "suggest-join": the FK join condition offered right after ON.
        if mode == "suggest-join" {
            if self.demo_state == 0 && !self.tables().is_empty() {
                let text =
                    "select o.id, c.name, o.status\nfrom shop.orders o\njoin shop.customers c on ";
                self.consoles[self.active].editor = text.into();
                self.consoles[self.active].cursor = Some(text.len()..text.len());
                self.demo_force_complete = true;
                self.demo_state = 1;
            } else if self.demo_state == 1 && self.consoles[self.active].completion.is_some() {
                self.demo_state = 3;
            }
            ctx.request_repaint();
            return;
        }
        // X1 "suggest-where": shop.orders open, `status = ` typed in the WHERE
        // bar, the popup listing the column's real values.
        if mode == "suggest-where" {
            let now = ctx.input(|i| i.time);
            let key = |s: &Self| {
                (
                    s.consoles[s.active].source.clone(),
                    "shop".to_owned(),
                    "orders".to_owned(),
                    "status".to_owned(),
                )
            };
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.open_table("shop".into(), "orders".into());
                self.demo_state = 1;
                self.demo_t0 = now;
            } else if self.demo_state == 1 {
                let ci = self.active;
                if let Some(t) = self.consoles[ci].tabs.iter_mut().find(|t| t.page.is_some()) {
                    t.filter_open = true;
                    if let Source::Table { filter, .. } = &mut t.source {
                        *filter = "status = ".into();
                    }
                    let id = table::where_input_id(t.uid);
                    let mut st = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
                    st.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                        egui::text::CCursor::new(9),
                    )));
                    st.store(ctx, id);
                    ctx.memory_mut(|m| m.request_focus(id));
                    self.want_values(Some(("shop".into(), "orders".into(), "status".into())));
                    self.demo_state = 2;
                    self.demo_t0 = now;
                }
            } else if self.demo_state == 2
                && (self.value_cache.contains_key(&key(self)) || now - self.demo_t0 > 3.0)
            {
                let ci = self.active;
                let si = self.csrc(ci);
                let flavor = self.flavor(ci);
                let cache = &self.value_cache;
                let source = self.consoles[ci].source.clone();
                let values = |s: &str, t: &str, c: &str| {
                    cache
                        .get(&(source.clone(), s.to_owned(), t.to_owned(), c.to_owned()))
                        .cloned()
                        .unwrap_or_default()
                };
                if let Some(si) = si {
                    let src = &self.sources[si];
                    let cat = crate::suggest::Catalog {
                        tables: &src.tables,
                        enums: &src.enums,
                        keywords: self.dialect().keywords(),
                        flavor,
                        values: &values,
                        recent: &[],
                    };
                    let sug = crate::suggest::suggest_where(
                        "shop",
                        "orders",
                        "status = ",
                        9,
                        &cat,
                        false,
                    )
                    .map(crate::ui::suggest_popup::State::new);
                    if let Some(t) = self.consoles[ci].tabs.iter_mut().find(|t| t.page.is_some()) {
                        t.where_suggest = sug;
                        ctx.memory_mut(|m| m.request_focus(table::where_input_id(t.uid)));
                    }
                }
                self.demo_state = 4;
                self.demo_t0 = now;
            } else if self.demo_state == 4 {
                if let Some(t) = self.consoles[self.active]
                    .tabs
                    .iter()
                    .find(|t| t.page.is_some())
                {
                    ctx.memory_mut(|m| m.request_focus(table::where_input_id(t.uid)));
                }
                if now - self.demo_t0 > 0.5 {
                    self.demo_state = 3;
                }
            }
            ctx.request_repaint();
            return;
        }
        // "complete": type `select m. from menu m` and open the popup after `m.`.
        if mode == "complete" {
            if self.demo_state == 0 && !self.tables().is_empty() {
                self.consoles[self.active].editor =
                    "select m. from menu m join orders o on o.menu_id = m.id".into();
                self.consoles[self.active].cursor = Some(9..9);
                self.demo_force_complete = true;
                self.demo_state = 1;
            } else if self.demo_state == 1 && self.consoles[self.active].completion.is_some() {
                self.demo_state = 3;
            }
            return;
        }
        // V5: a SQLite source, `select * from orders` run, its ERD beside it.
        if mode == "sqlite" {
            let Some(si) = self.csrc(self.active) else {
                return;
            };
            if self.demo_state == 0
                && !self.sources[si].tables.is_empty()
                && self.consoles[self.active].connected
            {
                self.show_log = false;
                self.execute_at_caret();
                let id = self.sources[si].ds.id.clone();
                self.open_erd(
                    &id,
                    erd::Scope::Schema("main".into()),
                    crate::erd::canvas::Mode::Diagram,
                    Some("main.orders".into()),
                );
                self.demo_state = 1;
            } else if self.demo_state == 1
                && self.demo_ready_tab().is_some()
                && self.erds.last().is_some_and(erd::ErdView::settled)
            {
                self.demo_state = 3;
            }
            return;
        }
        // V5: a MySQL source, a table open, then the EXPLAIN plan of a join.
        if mode == "mysql" {
            let Some(si) = self.csrc(self.active) else {
                return;
            };
            if self.demo_state == 0
                && !self.sources[si].tables.is_empty()
                && self.consoles[self.active].connected
            {
                self.show_log = false;
                let schema = self.sources[si].ds.database.clone();
                self.open_table(schema, "orders".into());
                self.demo_state = 1;
            } else if self.demo_state == 1 && self.demo_ready_tab().is_some() {
                self.consoles[self.active].cursor = Some(5..5);
                self.explain_at_caret(false);
                self.demo_state = 2;
            } else if self.demo_state == 2
                && self.consoles[self.active]
                    .tabs
                    .last()
                    .is_some_and(|t| t.plan.is_some())
            {
                self.demo_state = 3;
            }
            return;
        }
        // V5: one source per engine in the explorer, each with its icon.
        if mode == "engines" {
            let all = self.sources.len() >= 3
                && self.sources.iter().all(|s| !s.tables.is_empty() || s.saved);
            if self.demo_state == 0 && all && self.consoles[self.active].connected {
                self.show_log = false;
                self.execute_at_caret();
                self.demo_state = 1;
            } else if self.demo_state == 1 && self.demo_ready_tab().is_some() {
                self.demo_state = 3;
            }
            return;
        }
        // V3: two data sources (dev + prod, same demo DB), a console bound to dev.
        if mode == "sources" {
            let both = self.sources.len() >= 2 && self.sources.iter().all(|s| !s.tables.is_empty());
            if self.demo_state == 0 && both && self.consoles[self.active].connected {
                self.execute_at_caret();
                self.demo_state = 1;
            } else if self.demo_state == 1 && self.demo_ready_tab().is_some() {
                self.demo_state = 3;
            }
            return;
        }
        // V3: a console bound to the prod source refuses an UPDATE.
        if mode == "readonly" {
            if self.demo_state == 0 && self.consoles[self.active].connected {
                self.consoles[self.active].editor =
                    "update menu set price = price * 1.1\nwhere category = 'drinks';\n".into();
                self.consoles[self.active].cursor = Some(3..3);
                self.execute_at_caret();
                self.demo_state = 1;
            } else if self.demo_state == 1 && self.consoles[self.active].guard_block.is_some() {
                self.demo_state = 3;
            }
            return;
        }
        // V3 smoke test: refuse, allow writes, re-run (the server session
        // must have left read-only mode). Touches no rows.
        if mode == "readonly-allow" {
            if self.demo_state == 0 && self.consoles[self.active].connected {
                self.consoles[self.active].editor =
                    "update menu set price = price where id = -1".into();
                self.execute_at_caret();
                self.demo_state = 1;
            } else if self.demo_state == 1 && self.consoles[self.active].guard_block.is_some() {
                if let Some(si) = self.csrc(self.active) {
                    self.guard_confirm = Some((si, Some(self.consoles[self.active].uid)));
                }
                self.demo_state = 2;
            } else if self.demo_state == 2 && self.guard_confirm.is_some() {
                // Press the dialog's button: same path as a click.
                let (si, uid) = self.guard_confirm.take().unwrap_or((0, None));
                self.allow_writes(si);
                if let Some(ci) = uid.and_then(|u| self.find_console(u))
                    && let Some(b) = self.consoles[ci].guard_block.take()
                {
                    self.run_bound(b.statements);
                }
            } else if self.demo_state == 2
                && self.consoles[self.active]
                    .tabs
                    .last()
                    .is_some_and(|t| t.affected.is_some() || t.error.is_some())
            {
                self.demo_state = 3;
            }
            return;
        }
        // V3: the connection editor with a finished "Test connection".
        if mode == "editor" {
            if self.demo_state == 0 && self.source_editor.is_some() {
                self.start_test();
                self.demo_state = 1;
            } else if self.demo_state == 1
                && self
                    .source_editor
                    .as_ref()
                    .is_some_and(|e| matches!(e.test, sources::TestState::Done(_)))
            {
                self.demo_state = 3;
            }
            return;
        }
        // X6b: the New data source window (password choice, default Ask)
        // and the password prompt over the env source. Nothing is saved.
        if mode == "source-new" {
            if self.demo_state == 0 {
                self.open_editor_new();
                if let Some(e) = self.source_editor.as_mut() {
                    e.draft.name = "staging".into();
                    e.draft.host = "db.internal".into();
                    e.draft.user = "app".into();
                    e.draft.database = "shop".into();
                }
                self.demo_state = 3;
            }
            return;
        }
        if mode == "password-prompt" {
            if self.demo_state == 0 && !self.sources.is_empty() {
                let si = 0;
                self.sources[si].ds.password_mode = crate::workspace::PasswordMode::Ask;
                let id = self.sources[si].ds.id.clone();
                self.secrets.forget(&id);
                self.open_password_prompt(si);
                self.demo_state = 3;
            }
            return;
        }
        // W4b data navigation demos (see `navigate::nav_demo`).
        if matches!(mode.as_str(), "fk-nav" | "related" | "colstats") {
            self.nav_demo(&mode);
            return;
        }
        // W4b chart demos (see `chart::chart_demo`).
        if matches!(mode.as_str(), "chart" | "ask-result") {
            self.chart_demo(&mode);
            return;
        }
        // W4b cell editor demos (see `editors::editors_demo`).
        if matches!(mode.as_str(), "editors" | "json-tree" | "pinned") {
            self.editors_demo(&mode);
            return;
        }
        // V2 data-table demos (see `v2_demo`).
        if matches!(
            mode.as_str(),
            "sort"
                | "newrow"
                | "transpose"
                | "record"
                | "viewer"
                | "viewer-image"
                | "filter"
                | "export"
                | "fk"
        ) {
            self.v2_demo(&mode);
            return;
        }
        // "table:<name>": open the table from the explorer (OFFSET/LIMIT paging),
        // filter, sort, then jump to the last page.
        if let Some(name) = mode.strip_prefix("table:") {
            match self.demo_state {
                0 if !self.tables().is_empty() => {
                    self.open_table("public".into(), name.to_owned());
                    self.demo_state = 1;
                }
                1 if self.consoles[self.active]
                    .tabs
                    .last()
                    .is_some_and(|t| t.page.is_some() && !t.running) =>
                {
                    let i = self.consoles[self.active].tabs.len() - 1;
                    if let Source::Table { order, filter, .. } =
                        &mut self.consoles[self.active].tabs[i].source
                    {
                        *order = vec![("price".into(), false)];
                        *filter = "calories is not null".into();
                    }
                    self.load(i, None);
                    self.demo_state = 2;
                }
                2 if self.consoles[self.active]
                    .tabs
                    .last()
                    .is_some_and(|t| t.page.is_some() && !t.running) =>
                {
                    self.demo_state = 3;
                }
                _ => {}
            }
            return;
        }
        if self.demo_state != 0 {
            return;
        }
        if !self.consoles[self.active]
            .tabs
            .get(tab)
            .is_some_and(|t| t.editable())
        {
            return;
        }
        let si = self.csrc(self.active);
        let t = &mut self.consoles[self.active].tabs[tab];
        let page = t.page.as_ref().expect("page");
        if page.rows.len() < 3 {
            return;
        }
        let price = page.columns.iter().position(|c| c.name == "price");
        let name = page.columns.iter().position(|c| c.name == "name");
        let last = page.rows.len() - 1;
        if let Some(c) = price {
            set_cell(t, 0, c, Some("99.50".into()));
            if last > 0 {
                set_cell(t, last - 1, c, Some("1.25".into()));
            }
        }
        if let Some(c) = name {
            set_cell(t, 1, c, Some("เมนูที่แก้แล้ว".into()));
        }
        // Delete the last loaded row (the demo DB keeps unreferenced rows there).
        delete_row(t, last);
        insert_row(t, sources::cols_in(&self.sources, si));
        t.editing = None;
        let new_row = t.page.as_ref().map(|p| p.rows.len()).unwrap_or(0);
        if let Some(c) = name {
            set_cell(t, new_row, c, Some("ทดสอบ R2".into()));
        }
        if let Some(c) = price {
            set_cell(t, new_row, c, Some("12.5".into()));
        }
        t.selected = Some((0, price.unwrap_or(0)));
        let d = db::dialect(si.map(|i| self.sources[i].ds.kind).unwrap_or_default());
        let preview = match build_dml(t, d) {
            Ok(d) => d
                .into_iter()
                .map(|d| d.preview)
                .collect::<Vec<_>>()
                .join("\n"),
            Err(e) => e,
        };
        self.consoles[self.active].tabs[tab].preview = Some(preview);
        self.demo_state = 1;
        if mode == "submit" {
            self.submit_checked(tab, true);
            self.demo_state = 2;
        }
    }

    /// The last result of the active console, once its page is in.
    fn demo_ready_tab(&self) -> Option<usize> {
        let c = &self.consoles[self.active];
        let i = c.tabs.len().checked_sub(1)?;
        let t = &c.tabs[i];
        (t.page.is_some() && !t.running && c.pending.is_empty()).then_some(i)
    }

    fn demo_col(&self, tab: usize, name: &str) -> usize {
        self.consoles[self.active].tabs[tab]
            .page
            .as_ref()
            .and_then(|p| p.columns.iter().position(|c| c.name == name))
            .unwrap_or(0)
    }

    /// Scripted V2 screens: state 0 → open/run, 1 → act on the loaded
    /// page, 2 → wait for a second response, 3 → ready for the shot.
    fn v2_demo(&mut self, mode: &str) {
        if self.demo_state == 0 {
            if self.tables().is_empty() || !self.consoles[self.active].connected {
                return;
            }
            match mode {
                "sort" => {
                    self.consoles[self.active].editor = "select * from orders".into();
                    self.execute_at_caret();
                }
                "fk" => {
                    self.consoles[self.active].editor =
                        "select * from menu where id < 40 order by id".into();
                    self.execute_at_caret();
                }
                "viewer-image" => {
                    let hex: String = include_bytes!("../../../../docs/logo-mark.png")
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    self.consoles[self.active].editor = format!(
                        "select 1 as id, 'DBreak logo' as name, '\\x{hex}'::bytea as photo"
                    );
                    self.execute_at_caret();
                    // Keep the huge literal out of the editor shot.
                    self.consoles[self.active].editor =
                        "select 1 as id, 'DBreak logo' as name, '\\x89504e47…'::bytea as photo"
                            .into();
                }
                _ => {
                    self.open_table("public".into(), "menu".into());
                    // W1b: a table-only shot; fold the empty tool window.
                    if matches!(mode, "transpose" | "record") {
                        self.tool_collapse = Some(Some(true));
                    }
                }
            }
            self.demo_state = 1;
            return;
        }
        let Some(tab) = self.demo_ready_tab() else {
            return;
        };
        let ci = self.active;
        let si = self.csrc(ci);
        if self.demo_state == 1 {
            let tags = self.demo_col(tab, "tags");
            let name = self.demo_col(tab, "name");
            let note = self.demo_col(tab, "note");
            let qty = self.demo_col(tab, "qty");
            let menu_id = self.demo_col(tab, "menu_id");
            let photo = self.demo_col(tab, "photo");
            let uid = self.consoles[ci].tabs[tab].uid;
            self.focus_result = Some(uid);
            let mut state = 3;
            {
                let t = &mut self.consoles[ci].tabs[tab];
                match mode {
                    "sort" => {
                        // A staged edit first: it must follow its row.
                        set_cell(t, 0, note, Some("extra napkins".into()));
                        t.sort = vec![
                            view::SortKey {
                                col: qty,
                                asc: false,
                            },
                            view::SortKey {
                                col: menu_id,
                                asc: true,
                            },
                        ];
                        t.selected = Some((0, note));
                        t.scroll_to = Some(0);
                    }
                    "newrow" => {
                        t.selected = Some((3, name));
                        insert_row(t, sources::cols_in(&self.sources, si));
                    }
                    "transpose" => {
                        // W1b: the whole page transposed, sorted and filtered
                        // on the server; a staged edit follows after the reload.
                        if let Source::Table { order, .. } = &mut t.source {
                            *order = vec![("price".into(), false)];
                        }
                        t.chips = vec![view::Chip {
                            col: "calories".into(),
                            op: view::Op::Ge,
                            value: "300".into(),
                        }];
                        t.transpose = true;
                        state = 2;
                    }
                    "record" => {
                        // W1b Record view: one row as column | value.
                        t.selected = Some((4, name));
                        set_cell(t, 4, name, Some("ข้าวผัดอเมริกัน".into()));
                        t.record_view = true;
                    }
                    "viewer" => {
                        t.selected = Some((1, tags));
                        grid::open_viewer(t, 1, tags);
                    }
                    "viewer-image" => {
                        grid::open_viewer(t, 0, photo);
                    }
                    "filter" => {
                        if let Source::Table { filter, .. } = &mut t.source {
                            *filter = "price > 50".into();
                        }
                        t.chips = vec![
                            view::Chip {
                                col: "calories".into(),
                                op: view::Op::Ge,
                                value: "300".into(),
                            },
                            view::Chip {
                                col: "name".into(),
                                op: view::Op::Contains,
                                value: "เมนู 4".into(),
                            },
                        ];
                        state = 2;
                    }
                    "export" => state = 2,
                    "fk" => {
                        // id = 8 is referenced by orders: the submit fails.
                        if let Some(r) = t.page.as_ref().and_then(|p| {
                            p.rows.iter().position(|row| row[0].as_deref() == Some("8"))
                        }) {
                            delete_row(t, r);
                            t.selected = Some((r, name));
                            t.scroll_to = Some(r);
                        }
                        state = 2;
                    }
                    _ => {}
                }
            }
            match mode {
                "filter" | "transpose" => self.load(tab, Some(0)),
                "export" => {
                    // W1a: the Export window over the table, CSV with options.
                    let uid = self.consoles[self.active].tabs[tab].uid;
                    self.open_export_dialog(uid);
                    if let Some(d) = &mut self.export_dlg {
                        d.delimiter = ";".into();
                        d.opts.null_as = "NULL".into();
                    }
                }
                "fk" => self.submit_checked(tab, true),
                _ => {}
            }
            self.demo_state = state;
            return;
        }
        if self.demo_state == 4 {
            // One frame for the find jump to scroll.
            self.demo_state = 3;
            return;
        }
        if self.demo_state == 2 {
            let t = &mut self.consoles[ci].tabs[tab];
            match mode {
                "filter" => {
                    t.find = Some(table::Find {
                        text: "เมนู 45".into(),
                        current: 2,
                        focus: false,
                        jump: true,
                    });
                    self.demo_state = 4;
                }
                "export" => self.demo_state = 3,
                "transpose" => {
                    let name = self.demo_col(tab, "name");
                    let t = &mut self.consoles[ci].tabs[tab];
                    set_cell(t, 2, name, Some("ข้าวไข่เจียว".into()));
                    t.selected = Some((2, name));
                    self.demo_state = 3;
                }
                "fk" if t.banner.is_some() => {
                    if let Some(b) = &mut t.banner {
                        b.open = true;
                    }
                    self.demo_state = 3;
                }
                _ => {}
            }
        }
    }

    fn log(&mut self, text: impl Into<String>, is_error: bool) {
        self.log_entry(text, is_error, is_error);
    }

    /// An Output line; `toast`: also say it bottom-right (errors only).
    fn log_entry(&mut self, text: impl Into<String>, is_error: bool, toast: bool) {
        let when = chrono::Local::now().format("%H:%M:%S").to_string();
        let text = text.into();
        if is_error && toast {
            self.toasts.push(ToastKind::Error, clip_error(&text));
        }
        self.log.push(LogLine {
            when,
            text,
            is_error,
        });
    }

    fn notify(&mut self, kind: ToastKind, text: impl Into<String>) {
        self.toasts.push(kind, text);
    }

    fn drain_responses(&mut self) {
        self.drain_sources();
        for ci in 0..self.consoles.len() {
            while let Some(r) = self.consoles[ci].db.try_recv() {
                self.handle_console_response(ci, r);
            }
        }
    }

    fn handle_console_response(&mut self, ci: usize, r: Response) {
        // W4b: counts and statistics answer outside the result tabs.
        let aux_id = match &r {
            Response::Rows { id, .. } => Some(*id),
            Response::Error { id: Some(id), .. } => Some(*id),
            _ => None,
        };
        if let Some(id) = aux_id
            && let Some(a) = self.consoles[ci].aux.remove(&id)
        {
            self.aux_response(ci, a, r);
            return;
        }
        let name = self.consoles[ci].name.clone();
        match r {
            Response::Connected(_) => {
                self.consoles[ci].connected = true;
                self.consoles[ci].connecting = false;
                // A guarded source with its write window open: this new
                // session starts read-only, open it too.
                if let Some(si) = self.csrc(ci)
                    && self.sources[si].ds.guarded()
                    && self.sources[si].writes_open()
                {
                    self.consoles[ci].db.send(Request::SetReadOnly(false));
                }
                // DBREAK_AUTORUN=1 runs the first console once after it connects
                // (handy for demos and screenshots).
                if ci == 0 && std::mem::take(&mut self.autorun) {
                    self.active = 0;
                    self.execute_at_caret();
                }
            }
            Response::ConnectError(e) => {
                self.consoles[ci].connecting = false;
                // The source's own session reports the same error once.
                let source_failed = self
                    .csrc(ci)
                    .is_some_and(|si| self.sources[si].failed.is_some());
                self.log(format!("{name}: connect failed: {e}"), !source_failed);
            }
            Response::Disconnected => {
                self.consoles[ci].connected = false;
                self.consoles[ci].in_tx = false;
            }
            Response::Schema(_) => {}
            Response::Rows {
                id,
                page,
                elapsed_ms,
            } if self.consoles[ci].counts.contains_key(&id) => {
                let tab = self.consoles[ci].counts.remove(&id).unwrap_or(usize::MAX);
                let n = page
                    .rows
                    .first()
                    .and_then(|r| r.first())
                    .cloned()
                    .flatten()
                    .and_then(|v| v.parse::<usize>().ok());
                if let Some(t) = self.consoles[ci].tabs.get_mut(tab) {
                    t.counting = false;
                    if let (Some(n), Some(pg)) = (n, t.page.as_mut()) {
                        pg.total = n.max(pg.offset + pg.rows.len());
                        pg.precise = true;
                    }
                }
                if let Some(n) = n {
                    self.log(
                        format!("counted {} rows in {elapsed_ms} ms", with_commas(n)),
                        false,
                    );
                }
            }
            Response::Rows {
                id,
                page,
                elapsed_ms,
            } => {
                if let Some(tab) = self.consoles[ci].pending.remove(&id) {
                    let shown = page.rows.len();
                    let from = page.offset + 1;
                    self.log(
                        format!("{shown} rows retrieved starting from {from} in {elapsed_ms} ms"),
                        false,
                    );
                    if let Some(t) = self.consoles[ci].tabs.get_mut(tab) {
                        // An EXPLAIN in a format we can draw becomes a plan tree.
                        if let Some(p) = plan::from_page(&page) {
                            t.plan = Some(p);
                            // "explain (…) select …" → "plan: select …"
                            t.title = format!("plan: {}", tab_title(plan::strip_explain(&t.sql)));
                        }
                        // X6 Fetch more: the next rows go under the loaded ones.
                        let append = std::mem::take(&mut t.append_next);
                        match t.page.as_mut() {
                            Some(old) if append && page.offset == old.offset + old.rows.len() => {
                                old.rows.extend(page.rows);
                                old.total = page.total.max(old.offset + old.rows.len());
                                old.precise = page.precise;
                            }
                            _ => t.page = Some(page),
                        }
                        t.error = None;
                        t.affected = None;
                        t.elapsed_ms = elapsed_ms;
                        t.running = false;
                        t.editing = None;
                        t.record_edit = None;
                        t.viewer = None;
                        t.sel_end = None;
                        if std::mem::take(&mut t.clear_on_load) {
                            t.pending.clear();
                        }
                        // W4b: the row a foreign key pointed at glows.
                        if std::mem::take(&mut t.flash_on_load)
                            && t.page.as_ref().is_some_and(|pg| !pg.rows.is_empty())
                        {
                            t.selected = Some((0, 0));
                            t.scroll_to = Some(0);
                            t.flash_row = Some((0, self.ctx.input(|i| i.time)));
                            t.select_after_load = None;
                        }
                        // Go to row: select the row once its page is here.
                        if let Some(abs) = t.select_after_load.take()
                            && let Some(pg) = &t.page
                            && abs >= pg.offset
                            && abs < pg.offset + pg.rows.len()
                        {
                            let r = abs - pg.offset;
                            let c = t.selected.map(|(_, c)| c).unwrap_or(0);
                            t.selected = Some((r, c));
                            t.scroll_to = Some(r);
                        } else if t.selected.is_some_and(|(r, _)| {
                            t.page.as_ref().is_none_or(|pg| r >= pg.rows.len())
                        }) {
                            t.selected = None;
                        }
                    }
                }
                self.chain_done(ci, id, None);
            }
            Response::Affected {
                id,
                count,
                elapsed_ms,
            } => {
                if let Some(tab) = self.consoles[ci].pending.remove(&id) {
                    self.log(format!("{count} rows affected in {elapsed_ms} ms"), false);
                    if let Some(t) = self.consoles[ci].tabs.get_mut(tab) {
                        t.page = None;
                        t.error = None;
                        t.affected = Some(count);
                        t.elapsed_ms = elapsed_ms;
                        t.running = false;
                    }
                }
                self.chain_done(ci, id, None);
            }
            Response::Submitted {
                id,
                statements,
                rows,
                elapsed_ms,
            } => {
                if let Some(tab) = self.consoles[ci].pending.remove(&id) {
                    let committed = if self.tx_mode == TxMode::Auto {
                        "committed"
                    } else {
                        "pending commit"
                    };
                    self.log(
                        format!(
                            "{statements} statements, {rows} rows {committed} in {elapsed_ms} ms"
                        ),
                        false,
                    );
                    self.notify(
                        ToastKind::Success,
                        format!("{statements} statements, {rows} rows {committed}"),
                    );
                    // Reload the page; staged edits are cleared when it lands.
                    if let Some(t) = self.consoles[ci].tabs.get_mut(tab) {
                        t.clear_on_load = true;
                        t.preview = None;
                        t.error = None;
                        t.banner = None;
                        let offset = t.page.as_ref().map(|p| p.offset).unwrap_or(0);
                        let keep = self.active;
                        self.active = ci;
                        self.reload_page(tab, offset);
                        self.active = keep;
                    }
                }
            }
            Response::Tx { in_tx, note } => {
                self.consoles[ci].in_tx = in_tx;
                if !in_tx {
                    self.consoles[ci].tx_writes.clear();
                }
                if !note.is_empty() {
                    self.log(format!("{name}: {note}"), false);
                }
            }
            Response::Error {
                id,
                message,
                elapsed_ms,
                statement,
            } => {
                // X1 feedback rule: an error shown in the results area (or
                // the chain prompt) gets no toast; only orphans do.
                let inline = id.is_some_and(|id| {
                    self.consoles[ci].pending.contains_key(&id)
                        || self.consoles[ci].chain_id == Some(id)
                });
                self.log_entry(message.clone(), true, !inline);
                if let Some(tab) = id.and_then(|id| self.consoles[ci].counts.remove(&id)) {
                    if let Some(t) = self.consoles[ci].tabs.get_mut(tab) {
                        t.counting = false;
                    }
                    return;
                }
                if let Some(t) = id
                    .and_then(|id| self.consoles[ci].pending.remove(&id))
                    .and_then(|tab| self.consoles[ci].tabs.get_mut(tab))
                {
                    t.elapsed_ms = elapsed_ms;
                    t.running = false;
                    if t.export.as_ref().is_some_and(|e| Some(e.id) == id) {
                        t.export = None;
                    } else if t.page.is_some() {
                        // The rows are still there (a failed submit or
                        // reload): say it right above them.
                        t.banner = Some(table::Banner {
                            message: message.clone(),
                            statement,
                            open: false,
                        });
                    } else {
                        t.error = Some(message.clone());
                    }
                }
                if let Some(id) = id {
                    self.chain_done(ci, id, Some(message));
                }
            }
            Response::Routines(_) => {}
            r @ (Response::ImportProgress { .. } | Response::Imported { .. }) => {
                self.import_response(r);
            }
            r @ Response::DdlApplied { .. } => {
                if !self.structure_applied(&r) && !self.generator_applied(&r) {
                    self.design_applied(r);
                }
            }
            Response::ExportProgress { id, rows } => {
                if let Some(&tab) = self.consoles[ci].pending.get(&id)
                    && let Some(job) = self.consoles[ci]
                        .tabs
                        .get_mut(tab)
                        .and_then(|t| t.export.as_mut())
                {
                    job.rows = rows;
                }
            }
            Response::Exported {
                id,
                rows,
                path,
                cancelled,
                elapsed_ms,
            } => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let msg = if cancelled {
                    format!("Export cancelled after {} rows — {name}", with_commas(rows))
                } else {
                    format!("Saved {name} · {} rows", with_commas(rows))
                };
                self.log(
                    format!("{msg} ({}) in {elapsed_ms} ms", path.display()),
                    false,
                );
                self.notify(
                    if cancelled {
                        ToastKind::Info
                    } else {
                        ToastKind::Success
                    },
                    msg.clone(),
                );
                if let Some(t) = self.consoles[ci]
                    .pending
                    .remove(&id)
                    .and_then(|tab| self.consoles[ci].tabs.get_mut(tab))
                {
                    t.export = None;
                    let dir = path.parent().map(export::home_label).unwrap_or_default();
                    t.export_done = Some(format!("{msg} → {dir}"));
                }
            }
        }
    }

    fn new_request(&mut self, tab: usize) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.consoles[self.active].pending.insert(id, tab);
        id
    }

    fn resolve_schema(&self, ci: usize, schema: Option<String>, name: &str) -> String {
        if let Some(s) = schema {
            return s;
        }
        let tables = self
            .csrc(ci)
            .map(|i| self.sources[i].tables.as_slice())
            .unwrap_or(&[]);
        let candidates: Vec<&TableInfo> = tables.iter().filter(|t| t.name == name).collect();
        candidates
            .iter()
            .find(|t| t.schema == "public")
            .or(candidates.first())
            .map(|t| t.schema.clone())
            .unwrap_or_else(|| "public".to_owned())
    }

    fn run_statements(&mut self, statements: Vec<sql::Statement>) {
        if self.csrc(self.active).is_none() {
            self.log("no data source — add one in the explorer first", true);
            if self.sources.is_empty() {
                self.open_editor_new();
            }
            return;
        }
        // `:name` parameters: ask for values first (DataGrip pops the same dialog).
        if statements
            .iter()
            .any(|st| !sql::parameters(&st.text).is_empty())
        {
            for st in &statements {
                for name in sql::parameters(&st.text) {
                    self.param_values.entry(name).or_default();
                }
            }
            self.param_prompt = Some(statements);
            return;
        }
        self.run_bound(statements);
    }

    fn run_bound(&mut self, statements: Vec<sql::Statement>) {
        self.run_checked(statements, Check::Normal);
    }

    /// `run_bound` with the W1a confirmation step: prod guard first, then the
    /// dialog (linter findings, staging writes, explorer Truncate / Drop).
    fn run_checked(&mut self, statements: Vec<sql::Statement>, check: Check) {
        // Prod guard: refuse DML / DDL before anything reaches the server.
        if let Some(message) = self.guard_check(self.active, &statements) {
            // The one-line banner over the console says it; no toast.
            self.log(message.clone(), false);
            self.consoles[self.active].guard_block = Some(GuardBlock {
                statements,
                message,
            });
            return;
        }
        self.consoles[self.active].guard_block = None;
        if let Some(c) = self.confirm_for_run(self.active, &statements, check) {
            self.confirm = Some(c);
            return;
        }
        self.ensure_console(self.active);
        // W4b: a new run replaces the console's idle, unpinned results.
        if self.consoles[self.active].chain_id.is_none() {
            self.drop_unpinned(self.active);
        }
        let c = &mut self.consoles[self.active];
        c.queue.extend(statements);
        c.chain_error = None;
        self.advance_chain(self.active);
    }

    /// Send the next queued statement of console `ci`, if none is in flight.
    fn advance_chain(&mut self, ci: usize) {
        if self.consoles[ci].chain_id.is_some() || self.consoles[ci].chain_error.is_some() {
            return;
        }
        let Some(st) = self.consoles[ci].queue.pop_front() else {
            self.consoles[ci].ignore_errors = false;
            self.consoles[ci].chain_current = None;
            return;
        };
        let title = tab_title(&st.text);
        let source = match sql::simple_table(&st.text) {
            Some((schema, name)) => Source::Table {
                schema: self.resolve_schema(ci, schema, &name),
                name,
                from_console: true,
                order: Vec::new(),
                filter: String::new(),
            },
            None => Source::Console,
        };
        let (source_id, source_name) = self.tab_source(ci);
        self.consoles[ci].tabs.push(ResultTab {
            uid: shell::new_uid(),
            source_id,
            source_name,
            title,
            sql: st.text.clone(),
            running: true,
            source,
            range: Some(st.range.clone()),
            ..Default::default()
        });
        let tab = self.consoles[ci].tabs.len() - 1;
        self.consoles[ci].active_tab = tab;
        self.focus_result = self.consoles[ci].tabs.last().map(|t| t.uid);
        let id = self.next_id;
        self.next_id += 1;
        self.consoles[ci].pending.insert(id, tab);
        self.consoles[ci].chain_id = Some(id);
        let short = st
            .text
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(60)
            .collect::<String>();
        self.log(format!("> {short}"), false);
        let seq = self.push_history(ci, &st.text);
        self.hist_pending.insert(id, seq);
        self.consoles[ci].chain_current = Some(st.clone());
        // Engines with real bind parameters get `:name` as placeholders.
        let d = self.dialect_of(ci);
        if (self.tx_mode == TxMode::Manual || self.consoles[ci].in_tx) && !d.is_read(&st.text) {
            self.consoles[ci].tx_writes.push(st.text.clone());
        }
        let (text, params) = if d.binds_parameters() && !sql::parameters(&st.text).is_empty() {
            let (text, names) = d.placeholders(&st.text);
            let params: Vec<Option<String>> = names
                .iter()
                .map(|n| Some(self.param_values.get(n).cloned().unwrap_or_default()))
                .collect();
            let inline = sql::bind_parameters_with(&st.text, &self.param_values, |v| d.literal(v));
            let t = &mut self.consoles[ci].tabs[tab];
            t.sql = text.clone();
            t.params = params.clone();
            t.inline_sql = Some(inline);
            (text, params)
        } else {
            (st.text, Vec::new())
        };
        self.consoles[ci].db.send(Request::Run {
            id,
            sql: text,
            params,
            offset: 0,
            page_size: self.page_size,
            mode: RunMode::Console,
        });
    }

    /// A chained request finished (ok or not): move on, or hold for the prompt.
    fn chain_done(&mut self, ci: usize, id: u64, error: Option<String>) {
        self.history_done(id, error.is_none());
        if self.consoles[ci].chain_id != Some(id) {
            return;
        }
        self.consoles[ci].chain_id = None;
        match error {
            Some(e) if !self.consoles[ci].ignore_errors && !self.consoles[ci].queue.is_empty() => {
                self.consoles[ci].chain_error = Some(e);
            }
            _ => self.advance_chain(ci),
        }
    }

    /// Ask the active console's server to stop the statement it is running
    /// (the worker is busy with it, so this goes out of band).
    fn cancel_running(&mut self) {
        if self.consoles[self.active].db.cancel() {
            self.log("cancel requested", false);
        } else {
            self.log("this session cannot cancel a running statement", true);
        }
    }

    /// The engine's EXPLAIN for the statement at the caret (PostgreSQL:
    /// `EXPLAIN (FORMAT JSON[, ANALYZE])`).
    fn explain_at_caret(&mut self, analyze: bool) {
        let c = &self.consoles[self.active];
        let caret = c.cursor.as_ref().map(|r| r.end).unwrap_or(c.editor.len());
        let selection = c.cursor.clone().filter(|r| r.start != r.end);
        let statements = sql::select_to_run(&c.editor, caret, selection);
        let Some(st) = statements.into_iter().next() else {
            self.log("nothing to explain", true);
            return;
        };
        let d = self.dialect();
        let Some(text) = d.explain(&st.text, analyze) else {
            // The engine has no plan we can draw: say so in a tab, no error.
            let (source_id, source_name) = self.tab_source(self.active);
            self.consoles[self.active].tabs.push(ResultTab {
                uid: shell::new_uid(),
                source_id,
                source_name,
                title: format!("plan: {}", tab_title(&st.text)),
                ddl: Some(format!("-- Plan not available for {}\n", d.name())),
                ddl_note: Some(format!("{} has no EXPLAIN we can draw", d.name())),
                ..Default::default()
            });
            self.consoles[self.active].active_tab = self.consoles[self.active].tabs.len() - 1;
            return;
        };
        let wrapped = sql::Statement {
            range: st.range,
            text,
        };
        self.run_statements(vec![wrapped]);
    }

    /// Open a table from the explorer: `select t.* from s.t t … offset limit`.
    /// Open a table, or switch to the tab that already shows it (same data
    /// source + schema + table) — like double-clicking it in the explorer.
    fn open_table(&mut self, schema: String, name: String) {
        let source_id = self.consoles[self.active].source.clone();
        if self.activate_table_tab(&source_id, &schema, &name) {
            return;
        }
        self.open_table_new_tab(schema, name);
    }

    /// Switch to the open tab of `schema.name` from `source_id`, in whichever
    /// console holds it. False when there is none.
    fn activate_table_tab(&mut self, source_id: &str, schema: &str, name: &str) -> bool {
        let found = find_table_tab(
            self.consoles.iter().map(|c| c.tabs.as_slice()),
            source_id,
            schema,
            name,
        );
        let Some((ci, ti)) = found else {
            return false;
        };
        self.active = ci;
        self.consoles[ci].active_tab = ti;
        let uid = self.consoles[ci].tabs[ti].uid;
        self.focus_result = Some(uid);
        self.focus_table = Some(uid);
        true
    }

    /// Always a new tab (Cmd+double-click, "Open in new tab").
    fn open_table_new_tab(&mut self, schema: String, name: String) {
        self.open_table_with(schema, name, Vec::new());
    }

    /// A new table tab with filter chips (W4b: a followed foreign key glows
    /// its row once the page is in).
    fn open_table_with(&mut self, schema: String, name: String, chips: Vec<view::Chip>) {
        if self.csrc(self.active).is_none() {
            return;
        }
        self.ensure_console(self.active);
        let (source_id, source_name) = self.tab_source(self.active);
        self.consoles[self.active].tabs.push(ResultTab {
            uid: shell::new_uid(),
            source_id,
            source_name,
            title: name.clone(),
            running: true,
            source: Source::Table {
                schema,
                name,
                from_console: false,
                order: Vec::new(),
                filter: String::new(),
            },
            flash_on_load: !chips.is_empty(),
            chips,
            ..Default::default()
        });
        let tab = self.consoles[self.active].tabs.len() - 1;
        self.consoles[self.active].active_tab = tab;
        self.focus_result = self.consoles[self.active].tabs.last().map(|t| t.uid);
        self.focus_table = self.focus_result;
        self.reload_page(tab, 0);
    }

    /// Load `offset` of a tab; `None` means the last page.
    fn load(&mut self, tab: usize, offset: Option<usize>) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        let page_size = self.page_size;
        let d = self.dialect();
        let (sql_text, mode) = match &t.source {
            Source::Table {
                schema,
                name,
                from_console: false,
                order,
                filter,
            } => {
                let no_pk = t.pk.as_ref().is_some_and(|pk| pk.is_empty());
                // Views have no row id; only tables get one appended.
                let row_id = d
                    .row_id()
                    .filter(|_| no_pk && self.is_plain_table(schema, name));
                let mut s = format!(
                    "select t.*{} from {}.{} t",
                    row_id.map(|r| format!(", t.{r}")).unwrap_or_default(),
                    d.quote_ident(schema),
                    d.quote_ident(name)
                );
                let w = view::where_clause_in(d, filter, &t.chips);
                if !w.is_empty() {
                    s.push_str(" where ");
                    s.push_str(&w);
                }
                s.push_str(&order_by(order, d));
                match offset {
                    Some(o) => (format!("{s}{}", d.paging(o, page_size + 1)), RunMode::Table),
                    None => (s, RunMode::LastPage),
                }
            }
            _ => (
                t.sql.clone(),
                if offset.is_some() {
                    RunMode::Console
                } else {
                    RunMode::LastPage
                },
            ),
        };
        let params = t.params.clone();
        let id = self.new_request(tab);
        let t = &mut self.consoles[self.active].tabs[tab];
        t.running = true;
        t.sql = sql_text.clone();
        t.editing = None;
        self.consoles[self.active].db.send(Request::Run {
            id,
            sql: sql_text,
            params,
            offset: offset.unwrap_or(0),
            page_size,
            mode,
        });
    }

    fn reload_page(&mut self, tab: usize, offset: usize) {
        self.load(tab, Some(offset));
    }

    fn execute_at_caret(&mut self) {
        let caret = self.consoles[self.active]
            .cursor
            .as_ref()
            .map(|r| r.end)
            .unwrap_or(self.consoles[self.active].editor.len());
        let selection = self.consoles[self.active]
            .cursor
            .clone()
            .filter(|r| r.start != r.end);
        let statements = sql::select_to_run(&self.consoles[self.active].editor, caret, selection);
        if statements.is_empty() {
            self.log("nothing to run", true);
            return;
        }
        self.run_statements(statements);
    }

    /// Make sure a table tab knows its primary key; ask for the columns once.
    fn resolve_pk(&mut self, tab: usize) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        if t.pk.is_some() {
            return;
        }
        let Some((schema, name, from_console)) = t.table() else {
            return;
        };
        let key = (schema.to_owned(), name.to_owned());
        match self.columns().get(&key) {
            Some(cols) => {
                let pk: Vec<String> = cols
                    .iter()
                    .filter(|c| c.is_pk)
                    .map(|c| c.name.clone())
                    .collect();
                let needs_ctid = pk.is_empty() && !from_console;
                self.consoles[self.active].tabs[tab].pk = Some(pk);
                // Explorer-opened tables without a PK re-run with t.ctid appended.
                if needs_ctid && !self.consoles[self.active].tabs[tab].running {
                    let offset = self.consoles[self.active].tabs[tab]
                        .page
                        .as_ref()
                        .map(|p| p.offset)
                        .unwrap_or(0);
                    self.reload_page(tab, offset);
                }
            }
            None => {
                // Not in the explorer model (dropped, or created after connect):
                // the result stays read-only until the schema is reloaded.
            }
        }
    }

    fn open_ddl(&mut self, schema: &str, name: &str) {
        let (source_id, source_name) = self.tab_source(self.active);
        let Some(t) = self
            .tables()
            .iter()
            .find(|t| t.schema == schema && t.name == name)
        else {
            return;
        };
        let d = self.dialect();
        let text = ddl::generate(t);
        self.consoles[self.active].tabs.push(ResultTab {
            uid: shell::new_uid(),
            source_id,
            source_name,
            title: format!("DDL {name}"),
            ddl: Some(text),
            ddl_note: Some(d.ddl_note().to_owned()),
            editor_tab: true,
            ..Default::default()
        });
        self.consoles[self.active].active_tab = self.consoles[self.active].tabs.len() - 1;
    }

    fn submit(&mut self, tab: usize) {
        self.submit_checked(tab, false);
    }

    /// Submit staged edits; unless `confirmed`, deletes or multi-row updates
    /// go through the W1a confirmation dialog first.
    fn submit_checked(&mut self, tab: usize, confirmed: bool) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        if t.pending.is_empty() {
            self.log("nothing to submit", true);
            return;
        }
        if t.locked {
            if let Some(si) = self.csrc(self.active)
                && !self.sources[si].writes_open()
            {
                self.guard_confirm = Some((si, None));
            } else {
                self.log(
                    "this result belongs to another session; re-run it first",
                    true,
                );
            }
            return;
        }
        match build_dml(t, self.dialect()) {
            Ok(statements) => {
                if !confirmed
                    && let Some(c) = self.confirm_for_submit(self.active, tab, &statements)
                {
                    self.confirm = Some(c);
                    return;
                }
                let commit = self.tx_mode == TxMode::Auto;
                if !commit {
                    let previews = statements.iter().map(|d| d.preview.clone());
                    self.consoles[self.active].tx_writes.extend(previews);
                }
                let id = self.new_request(tab);
                self.log(
                    format!(
                        "> submit {} statements ({})",
                        statements.len(),
                        if commit { "auto-commit" } else { "manual tx" }
                    ),
                    false,
                );
                self.consoles[self.active].db.send(Request::Submit {
                    id,
                    statements,
                    commit,
                });
            }
            Err(e) => {
                self.log(e.clone(), true);
                self.consoles[self.active].tabs[tab].error = Some(e);
            }
        }
    }

    // ---------------------------------------------------------------- UI

    fn param_window(&mut self, ctx: &egui::Context) {
        let Some(statements) = self.param_prompt.clone() else {
            return;
        };
        let mut names: Vec<String> = Vec::new();
        for st in &statements {
            for n in sql::parameters(&st.text) {
                if !names.contains(&n) {
                    names.push(n);
                }
            }
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        let mut run = false;
        let mut cancel = false;
        egui::Window::new(format!("{}  Parameters", icon::BRACKETS_CURLY))
            .fade_in(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("Values are inserted as quoted literals.").color(p.text_dim),
                );
                ui.add_space(S2);
                egui::Grid::new("params")
                    .num_columns(2)
                    .spacing([S3, S2])
                    .show(ui, |ui| {
                        for (i, n) in names.iter().enumerate() {
                            ui.label(
                                RichText::new(format!(":{n}"))
                                    .monospace()
                                    .color(p.accent_text),
                            );
                            let v = self.param_values.entry(n.clone()).or_default();
                            let r = ui.add(egui::TextEdit::singleline(v).desired_width(260.0));
                            if i == 0 && !r.has_focus() && ui.memory(|m| m.focused().is_none()) {
                                r.request_focus();
                            }
                            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                run = true;
                            }
                            ui.end_row();
                        }
                    });
                ui.add_space(S2);
                ui.horizontal(|ui| {
                    if w::primary_button(ui, true, icon::PLAY, "Run").clicked() {
                        run = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if cancel {
            self.param_prompt = None;
        }
        if run {
            self.param_prompt = None;
            let bound: Vec<sql::Statement> = statements
                .into_iter()
                .map(|st| sql::Statement {
                    // Engines with bind parameters keep `:name` until sent.
                    text: if self.dialect().binds_parameters() {
                        st.text
                    } else {
                        sql::bind_parameters(&st.text, &self.param_values)
                    },
                    range: st.range,
                })
                .collect();
            self.run_bound(bound);
        }
    }

    /// One console tab: small toolbar, the editor (with line numbers and the
    /// completion popup), the chain error prompt and results-in-editor.
    /// Returns true while its editor has keyboard focus.
    fn console_view(&mut self, ui: &mut egui::Ui) -> bool {
        let p = pal(ui);
        let uid = self.consoles[self.active].uid;
        // W4a: a console on a guarded source is tinted (and gets a border).
        let tint = self.readonly_tint(self.active);
        if let Some(t) = tint {
            ui.painter().rect_filled(
                ui.max_rect(),
                0.0,
                t.gamma_multiply(if ui.visuals().dark_mode { 0.07 } else { 0.06 }),
            );
        }
        let mut add = false;
        let mut switch_to: Option<String> = None;
        egui::Frame::new()
            .fill(p.bg)
            .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_width(ui.available_width());
                    // X2 slim top bar: Run / Explain / Auto-Manual live here.
                    let slim = self.top_bar == appearance::TopBar::Slim;
                    if slim {
                        self.run_controls(ui);
                        w::vsep(ui);
                    }
                    if w::icon_button(
                        ui,
                        icon::PLUS,
                        &crate::keymap::hint("New console: its own connection and transaction", crate::keymap::Cmd::NewConsole),
                    )
                    .clicked()
                    {
                        add = true;
                    }
                    w::icon_toggle(
                        ui,
                        &mut self.results_in_editor,
                        icon::NOTEBOOK,
                        "Results in editor: each statement's result under the text, 8 rows each",
                    );
                    self.edit_menu(ui);
                    w::vsep(ui);
                    let current = self.consoles[self.active].source.clone();
                    if let Some(id) = self.source_combo(ui, ("console_src", uid), &current) {
                        switch_to = Some(id);
                    }
                    let c = &self.consoles[self.active];
                    let (fg, bg, text) = if c.connected {
                        (p.success, p.row_inserted, "session")
                    } else if c.connecting {
                        (p.yolk_text, p.cell_modified, "connecting")
                    } else {
                        (p.text_faint, p.surface2, "no session")
                    };
                    w::chip(ui, Some(icon::PLUG), text, fg, bg)
                        .on_hover_text("each console has its own connection; switching the data source reconnects it");
                    if let Some(si) = self.csrc(self.active) {
                        self.guard_chip(ui, si);
                    }
                    if c.in_tx && !slim {
                        w::chip(
                            ui,
                            Some(icon::CIRCLE_HALF),
                            "in transaction",
                            p.yolk_text,
                            p.cell_modified,
                        );
                    }
                    // Key hints on the right, only when they fit next to the
                    // source picker and chips; otherwise one `?` with a tooltip.
                    // Their width is measured when drawn and kept for the next frame.
                    let width_id = egui::Id::unique("console_hint_width");
                    let need: f32 = ui
                        .ctx()
                        .data(|d| d.get_temp(width_id))
                        .unwrap_or(260.0);
                    let room = ui.available_width();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if room >= need + S2 {
                            let start = ui.cursor().right();
                            let hint = |ui: &mut egui::Ui, k: &str, what: &str| {
                                ui.label(RichText::new(what).size(FS_SMALL).color(p.text_faint));
                                w::key_hint(ui, k);
                                ui.add_space(S1);
                            };
                            hint(ui, ":name", "parameter");
                            hint(ui, &crate::keymap::label(crate::keymap::Cmd::Complete), "complete");
                            hint(ui, &crate::keymap::label(crate::keymap::Cmd::Run), "run");
                            let used = start - ui.cursor().right();
                            ui.ctx().data_mut(|d| d.insert_temp(width_id, used));
                        } else if room >= 24.0 {
                            w::icon_button(
                                ui,
                                icon::QUESTION,
                                &format!(
                                    "{} run · {} complete · :name parameter",
                                    crate::keymap::label(crate::keymap::Cmd::Run),
                                    crate::keymap::label(crate::keymap::Cmd::Complete)
                                ),
                            );
                        }
                    });
                });
            });
        let line_y = ui.min_rect().bottom();
        ui.painter().hline(
            ui.max_rect().x_range(),
            line_y,
            egui::Stroke::new(1.0, p.border),
        );
        if add {
            let ctx = ui.ctx().clone();
            self.new_console(&ctx);
        }
        if let Some(id) = switch_to {
            self.bind_console(self.active, &id);
        }
        let editor_id = editor::editor_id(uid);
        // Snippets win over the completion popup when the word is an abbreviation.
        if ui.memory(|m| m.has_focus(editor_id)) && self.try_expand_snippet(ui.ctx()) {
            ui.ctx().request_repaint();
        }

        // Keys for the completion popup are consumed before the editor sees them.
        let mut forced = false;
        let accept = if ui.memory(|m| m.has_focus(editor_id)) {
            crate::ui::suggest_popup::keys(ui.ctx(), &mut self.consoles[self.active].completion)
        } else {
            None
        };
        // Tab walks snippet placeholders while no popup is open; Esc leaves them.
        if accept.is_none()
            && self.consoles[self.active].completion.is_none()
            && !self.consoles[self.active].stops.is_empty()
            && ui.memory(|m| m.has_focus(editor_id))
        {
            let (tab, esc) = ui.input_mut(|i| {
                (
                    i.consume_key(Modifiers::NONE, Key::Tab),
                    i.consume_key(Modifiers::NONE, Key::Escape),
                )
            });
            if tab {
                let ctx = ui.ctx().clone();
                self.next_stop(&ctx);
            } else if esc {
                let c = &mut self.consoles[self.active];
                c.stops.clear();
                c.carets.clear();
            }
        }
        let focused_now = ui.memory(|m| m.has_focus(editor_id));
        if focused_now && ui.input_mut(|i| crate::keymap::consume(i, crate::keymap::Cmd::Complete))
        {
            forced = true;
        }
        // Stays on for the whole "complete" demo, so the popup is still open on
        // the frame the screenshot is taken.
        let demo_forced = self.demo_force_complete;
        if demo_forced {
            let ctx = ui.ctx().clone();
            let mut state =
                egui::text_edit::TextEditState::load(&ctx, editor_id).unwrap_or_default();
            let chars = self.consoles[self.active]
                .cursor
                .as_ref()
                .map(|r| self.consoles[self.active].editor[..r.end].chars().count())
                .unwrap_or(0);
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(chars),
                )));
            state.store(&ctx, editor_id);
            ctx.memory_mut(|m| m.request_focus(editor_id));
            forced = true;
        }
        let accepted = accept.is_some();
        if let Some(item) = accept {
            let ctx = ui.ctx().clone();
            self.accept_completion(&ctx, &item);
        }
        // W4a: editor commands and extra carets take their keys before the
        // TextEdit sees them; ⌘-click adds a caret, a plain click drops them.
        if focused_now {
            let ctx = ui.ctx().clone();
            self.editor_keys(&ctx);
            self.multi_caret_input(&ctx);
        }
        let (cmd_click, plain_click) = {
            let rect = self.consoles[self.active].editor_rect;
            ui.input(|i| {
                let inside = rect
                    .zip(i.pointer.interact_pos())
                    .is_some_and(|(r, at)| r.contains(at));
                let pressed = i.pointer.primary_pressed() && inside;
                (
                    pressed && i.modifiers.command,
                    pressed && !i.modifiers.command,
                )
            })
        };
        let click_old = cmd_click.then(|| self.editor_sel(ui.ctx(), self.active));
        if plain_click {
            self.consoles[self.active].carets.clear();
            self.consoles[self.active].stops.clear();
        }

        // Editor height: all of the tab, minus the chain prompt; a third of it
        // when results are shown underneath.
        let reserve = if self.consoles[self.active].chain_error.is_some() {
            110.0
        } else {
            0.0
        } + if self.consoles[self.active].guard_block.is_some() {
            36.0
        } else {
            0.0
        };
        let avail = ui.available_height();
        // W1b "inline" placement: the Results panel under the editor.
        let inline_panel = !self.results_in_editor
            && self.results_placement == ResultsPlacement::Inline
            && self.consoles[self.active]
                .tabs
                .iter()
                .any(|t| !t.in_editor_area());
        let editor_h = if inline_panel {
            ((avail - reserve) * 0.4).max(80.0)
        } else if self.results_in_editor {
            // Fit the text (plus a spare line), at most a third of the pane.
            let lines = self.consoles[self.active].editor.lines().count().max(1) + 1;
            let line_h = ui.fonts_mut(|f| f.row_height(&crate::ui::tokens::editor_font())) + 1.0;
            (lines as f32 * line_h + 2.0 * S2).clamp(70.0, (avail * 0.34).max(70.0))
        } else {
            (avail - reserve).max(80.0)
        };
        // W2c: Find in files put the caret on a match: select it, focus.
        let goto = self.consoles[self.active].goto.take();
        if let Some(g) = &goto {
            let ctx = ui.ctx().clone();
            let mut state =
                egui::text_edit::TextEditState::load(&ctx, editor_id).unwrap_or_default();
            let text = &self.consoles[self.active].editor;
            let a = text[..g.start.min(text.len())].chars().count();
            let b = text[..g.end.min(text.len())].chars().count();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(a),
                    egui::text::CCursor::new(b),
                )));
            state.store(&ctx, editor_id);
            ctx.memory_mut(|m| m.request_focus(editor_id));
        }
        let font = crate::ui::tokens::editor_font();
        let gutter = 44.0;
        let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
            let mut job = highlight(text.as_str(), font.clone(), pal(ui));
            job.wrap.max_width = wrap_width;
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let output = egui::ScrollArea::vertical()
            .id_salt(("editor_scroll", uid))
            .max_height(editor_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                // W1a: a slot under the text for the run-statement tint.
                let hint_slot = ui.painter().add(egui::Shape::Noop);
                // The gutter is space beside the editor (a TextEdit without a
                // frame ignores its left margin), numbers painted into it.
                let out = ui
                    .horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space(gutter);
                        egui::TextEdit::multiline(&mut self.consoles[self.active].editor)
                            .id(editor_id)
                            .code_editor()
                            .frame(egui::Frame::NONE)
                            .margin(Margin::symmetric(S1 as i8, S2 as i8))
                            .desired_width(f32::INFINITY)
                            .min_size(egui::vec2(0.0, editor_h))
                            .lock_focus(true)
                            .layouter(&mut layouter)
                            .show(ui)
                    })
                    .inner;
                if let Some(g) = &goto {
                    let text = &self.consoles[self.active].editor;
                    let a = text[..g.start.min(text.len())].chars().count();
                    let r = out.galley.pos_from_cursor(egui::text::CCursor::new(a));
                    let r = r
                        .translate(out.galley_pos.to_vec2())
                        .expand2(egui::vec2(0.0, 40.0));
                    ui.scroll_to_rect(r, Some(egui::Align::Center));
                }
                // W1a: tint the statement Cmd+Enter would run + a mint bar in
                // the gutter (caret from this frame, else the last known one).
                let c = &mut self.consoles[self.active];
                let cursor = match out.cursor_range {
                    Some(r) => {
                        let chars = r.as_sorted_char_range();
                        char_to_byte(&c.editor, chars.start.0)..char_to_byte(&c.editor, chars.end.0)
                    }
                    None => c.cursor.clone().unwrap_or(c.editor.len()..c.editor.len()),
                };
                if let Some(range) = c.run_hint.get(&c.editor, cursor) {
                    let a = c.editor[..range.start.min(c.editor.len())].chars().count();
                    let b = c.editor[..range.end.min(c.editor.len())].chars().count();
                    let ra = out.galley.pos_from_cursor(egui::text::CCursor::new(a));
                    let rb = out.galley.pos_from_cursor(egui::text::CCursor::new(b));
                    let top = out.galley_pos.y + ra.top() - 1.0;
                    let bottom = out.galley_pos.y + rb.bottom() + 1.0;
                    let full = ui.clip_rect();
                    let tint = egui::Rect::from_x_y_ranges(
                        (out.galley_pos.x - S1)..=full.right(),
                        top..=bottom,
                    );
                    ui.painter().set(
                        hint_slot,
                        egui::Shape::rect_filled(tint, 2.0, p.accent.gamma_multiply(0.08)),
                    );
                    let bar = egui::Rect::from_x_y_ranges(
                        (out.galley_pos.x - S1 - 2.0)..=(out.galley_pos.x - S1),
                        top..=bottom,
                    );
                    ui.painter().rect_filled(bar, 0.0, p.accent);
                }
                // Line numbers in the gutter (one per logical line).
                let painter = ui.painter();
                let mut line = 1usize;
                let mut start_of_line = true;
                let num_font = egui::FontId::monospace(FS_SMALL);
                for row in &out.galley.rows {
                    if start_of_line {
                        let y = out.galley_pos.y + row.pos.y + row.rect().height() * 0.5;
                        painter.text(
                            egui::pos2(out.galley_pos.x - S2 - S1, y),
                            egui::Align2::RIGHT_CENTER,
                            line.to_string(),
                            num_font.clone(),
                            p.text_faint,
                        );
                    }
                    start_of_line = row.ends_with_newline;
                    if row.ends_with_newline {
                        line += 1;
                    }
                }
                // X6: parse-check squiggles + gutter dots.
                let c = &self.consoles[self.active];
                parse_check::paint(ui, &out, &c.editor, &c.parse.issues, p);
                // W4a: extra carets and the rename marks.
                let marks: Vec<Range<usize>> = self
                    .rename
                    .as_ref()
                    .filter(|r| r.uid == c.uid)
                    .map(|r| r.ranges.clone())
                    .unwrap_or_default();
                // With extra carets the primary one is painted too (the
                // widget's own blinks and hides while a popup has focus).
                let mut carets = c.carets.clone();
                if !carets.is_empty()
                    && let Some(r) = &c.cursor
                {
                    carets.push(crate::editing::Sel::caret(r.end));
                }
                editor::paint_extras(ui, &out, &c.editor, &carets, &marks, p);
                out
            })
            .inner;
        let mut caret_rect: Option<egui::Rect> = None;
        if let Some(range) = output.cursor_range {
            let chars = range.as_sorted_char_range();
            let a = char_to_byte(&self.consoles[self.active].editor, chars.start.0);
            let b = char_to_byte(&self.consoles[self.active].editor, chars.end.0);
            self.consoles[self.active].cursor = Some(a..b);
            let r = output
                .galley
                .pos_from_cursor(egui::text::CCursor::new(chars.end.0));
            caret_rect = Some(r.translate(output.galley_pos.to_vec2()));
        }
        self.consoles[self.active].editor_rect = Some(output.response.rect);
        if caret_rect.is_some() {
            self.consoles[self.active].caret_rect = caret_rect;
        }
        if let Some(old) = click_old {
            let new = self.editor_sel(ui.ctx(), self.active);
            if new != old {
                let c = &mut self.consoles[self.active];
                c.carets.push(old);
                crate::editing::normalize(&mut c.carets);
                c.carets.retain(|s| *s != new);
            }
        }
        let has_focus = output.response.has_focus();
        let wants_run =
            has_focus && ui.input_mut(|i| crate::keymap::consume(i, crate::keymap::Cmd::Run));
        if wants_run {
            self.consoles[self.active].completion = None;
            self.execute_at_caret();
        }

        egui::Frame::new()
            .inner_margin(Margin::symmetric(S2 as i8, 0))
            .show(ui, |ui| {
                self.guard_block_panel(ui);
                self.chain_error_panel(ui);
                if self.results_in_editor {
                    self.inline_results(ui);
                }
            });
        if inline_panel {
            ui.separator();
            self.results_panel(ui);
        }

        // Recompute candidates when the user typed (text or caret changed).
        let caret = self.consoles[self.active]
            .cursor
            .as_ref()
            .map(|r| r.end)
            .unwrap_or(self.consoles[self.active].editor.len());
        let now = (self.consoles[self.active].editor.len(), caret);
        let typed = output.response.changed();
        // Common values arrived for an open popup: rebuild it.
        let refresh = self.value_gen != self.value_gen_seen
            && self.consoles[self.active].completion.is_some();
        self.value_gen_seen = self.value_gen;
        let mut value_target = None;
        // A focus request lands next frame; the demo's forced popup counts as focused.
        if (has_focus || demo_forced)
            && (typed || forced || refresh)
            && self.consoles[self.active].carets.is_empty()
        {
            let bytes = self.consoles[self.active].editor.as_bytes();
            let in_word = caret > 0
                && (bytes[caret - 1].is_ascii_alphanumeric()
                    || matches!(bytes[caret - 1], b'_' | b'.'));
            let after_space = caret > 0 && matches!(bytes[caret - 1], b' ' | b'(' | b',');
            let completion = if in_word || forced || after_space {
                let empty = HashMap::new();
                let enums = self
                    .csrc(self.active)
                    .map(|si| &self.sources[si].enums)
                    .unwrap_or(&empty);
                let source = &self.consoles[self.active].source;
                let cache = &self.value_cache;
                let values = |s: &str, t: &str, c: &str| {
                    cache
                        .get(&(source.clone(), s.to_owned(), t.to_owned(), c.to_owned()))
                        .cloned()
                        .unwrap_or_default()
                };
                let cat = crate::suggest::Catalog {
                    tables: self.tables(),
                    enums,
                    keywords: self.dialect().keywords(),
                    flavor: self.flavor(self.active),
                    values: &values,
                    recent: &self.recent_completions,
                };
                let text = &self.consoles[self.active].editor;
                let snips = crate::snippets::items(
                    text,
                    caret,
                    crate::snippets::Scope::Sql,
                    &self.snippets,
                );
                crate::snippets::merge_into(
                    crate::suggest::suggest(text, caret, &cat, forced),
                    snips,
                )
                .map(|s| {
                    value_target = s.value_target.clone();
                    crate::ui::suggest_popup::State::new(s)
                })
            } else {
                None
            };
            self.consoles[self.active].completion = completion;
            self.want_values(value_target.take());
        } else if now != self.consoles[self.active].editor_prev && !typed {
            // Caret moved without typing (click / arrows): close the popup.
            if self.consoles[self.active].editor_prev.0 == now.0 {
                self.consoles[self.active].completion = None;
            }
        }
        if !has_focus && !demo_forced && !accepted {
            self.consoles[self.active].completion = None;
        }
        self.consoles[self.active].editor_prev = now;

        // The popup itself.
        if let Some(rect) = caret_rect
            && let Some(st) = self.consoles[self.active].completion.as_mut()
        {
            let pos = egui::pos2(rect.left(), rect.bottom() + 2.0);
            let ctx = ui.ctx().clone();
            if let Some(item) =
                crate::ui::suggest_popup::show(&ctx, editor_id.with("completion"), pos, st)
            {
                self.consoles[self.active].completion = None;
                self.accept_completion(&ctx, &item);
                ctx.memory_mut(|m| m.request_focus(editor_id));
            }
        }
        if let Some(at) = self.consoles[self.active].caret_rect {
            let ctx = ui.ctx().clone();
            self.rename_popup(&ctx, at);
            self.recent_popup(&ctx, at);
        }
        if let Some(t) = tint {
            let r = ui.max_rect();
            ui.painter().rect_filled(
                egui::Rect::from_min_max(r.left_top(), egui::pos2(r.left() + 3.0, r.bottom())),
                0.0,
                t,
            );
        }
        has_focus
    }

    /// Write the accepted item over the word being typed; its placeholders
    /// (if any) become Tab stops.
    fn accept_completion(&mut self, ctx: &egui::Context, item: &complete::Candidate) {
        self.recent_completions.retain(|l| *l != item.label);
        self.recent_completions.insert(0, item.label.clone());
        self.recent_completions.truncate(20);
        let ci = self.active;
        let c = &mut self.consoles[ci];
        let caret = c
            .cursor
            .as_ref()
            .map(|r| r.end)
            .unwrap_or(c.editor.len())
            .min(c.editor.len());
        let mut text = c.editor.clone();
        let (start, e) = complete::apply(&mut text, caret, item);
        self.enter_stops(ctx, ci, text, start, e.stops);
    }

    /// Inline prompt when a statement in a chain failed and more are queued.
    fn chain_error_panel(&mut self, ui: &mut egui::Ui) {
        let ci = self.active;
        let Some(err) = self.consoles[ci].chain_error.clone() else {
            return;
        };
        let p = pal(ui);
        let left = self.consoles[ci].queue.len();
        let mut action: Option<&str> = None;
        ui.add_space(S2);
        w::callout(ui, p.danger, p.danger_bg, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(icon::WARNING_CIRCLE)
                        .size(16.0)
                        .color(p.danger),
                );
                ui.label(
                    RichText::new("Statement failed")
                        .family(crate::ui::tokens::semibold())
                        .color(p.text),
                );
                ui.label(
                    RichText::new(format!("{left} statement(s) still waiting")).color(p.text_dim),
                );
            });
            ui.label(RichText::new(clip_error(&err)).monospace().color(p.text));
            ui.add_space(S1);
            ui.horizontal(|ui| {
                for (b, tip) in [
                    ("Stop", "skip the rest (Esc)"),
                    ("Retry", "run the failed statement again"),
                    ("Ignore", "go on with the next statement"),
                    ("Ignore all", "go on and ignore further errors"),
                ] {
                    if ui.button(b).on_hover_text(tip).clicked() {
                        action = Some(b);
                    }
                }
                if ui.input(|i| i.key_pressed(Key::Escape)) {
                    action = Some("Stop");
                }
            });
        });
        let Some(a) = action else {
            return;
        };
        let c = &mut self.consoles[ci];
        c.chain_error = None;
        match a {
            "Stop" => {
                let n = c.queue.len();
                c.queue.clear();
                c.chain_current = None;
                self.log(format!("stopped; {n} statement(s) skipped"), false);
            }
            "Retry" => {
                if let Some(st) = c.chain_current.take() {
                    c.queue.push_front(st);
                }
                self.advance_chain(ci);
            }
            "Ignore" => self.advance_chain(ci),
            _ => {
                c.ignore_errors = true;
                self.advance_chain(ci);
            }
        }
    }

    /// Results-in-editor: every console statement's result under the text,
    /// in statement order, 8 rows each (DataGrip's notebook mode draws them as
    /// inlays inside the editor; egui cannot embed widgets in a TextEdit, so
    /// they stack below it).
    fn inline_results(&mut self, ui: &mut egui::Ui) {
        let ci = self.active;
        let p = pal(ui);
        let mut order: Vec<(usize, usize)> = self.consoles[ci]
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.range.is_some() && !t.inline_hidden && t.ddl.is_none())
            .map(|(i, t)| (t.range.as_ref().map(|r| r.start).unwrap_or(0), i))
            .collect();
        order.sort_unstable();
        if order.is_empty() {
            return;
        }
        let row_h = ui.text_style_height(&TextStyle::Monospace) + 8.0;
        let mut hide: Option<usize> = None;
        let mut focus: Option<usize> = None;
        ui.add_space(S2);
        egui::ScrollArea::vertical()
            .id_salt("inline_results")
            .max_height(ui.available_height())
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (_, i) in order {
                    let t = &mut self.consoles[ci].tabs[i];
                    let first = t
                        .sql
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(70)
                        .collect::<String>();
                    let (status, color) = if t.running {
                        ("running…".to_owned(), p.text_dim)
                    } else if let Some(e) = &t.error {
                        (
                            format!("error: {}", e.lines().next().unwrap_or("")),
                            p.danger,
                        )
                    } else if let Some(n) = t.affected {
                        (
                            format!("{n} rows affected · {} ms", t.elapsed_ms),
                            p.text_dim,
                        )
                    } else if let Some(pg) = &t.page {
                        (
                            format!("{} rows · {} ms", pg.rows.len(), t.elapsed_ms),
                            p.text_dim,
                        )
                    } else {
                        (String::new(), p.text_dim)
                    };
                    ui.horizontal(|ui| {
                        if w::icon_button(ui, icon::EYE_SLASH, "hide this result").clicked() {
                            hide = Some(i);
                        }
                        if ui
                            .add(
                                egui::Label::new(RichText::new(first).monospace().color(p.text))
                                    .sense(Sense::click()),
                            )
                            .on_hover_text("show in its result tab")
                            .clicked()
                        {
                            focus = Some(i);
                        }
                        ui.label(RichText::new(status).size(FS_SMALL).color(color));
                    });
                    if t.plan.is_some() {
                        plan_view(ui, t, true);
                    } else if t.page.is_some() {
                        let hidden = t.hidden_col();
                        let n = t.page.as_ref().map(|pg| pg.rows.len()).unwrap_or(0);
                        let h = row_h * (n.min(8) as f32 + 2.2);
                        let w = ui.available_width();
                        let view_rows = grid::display_rows(t, true);
                        let mut prefs = shell::ColPrefs::default();
                        ui.allocate_ui_with_layout(
                            egui::vec2(w, h),
                            egui::Layout::top_down(egui::Align::LEFT),
                            |ui| {
                                ui.set_min_height(h);
                                let opts = grid::GridOpts {
                                    editable: false,
                                    hidden,
                                    keys: &[],
                                    prefs: &mut prefs,
                                    freeze: false,
                                    compact: true,
                                    has_keys: false,
                                    sort: t.sort.clone(),
                                    table_name: String::new(),
                                    transposed: false,
                                    fk_cols: &[],
                                    has_incoming: false,
                                    enums: &[],
                                    filter_row: false,
                                };
                                let _ = grid(ui, t, opts, &view_rows);
                            },
                        );
                    }
                    ui.add_space(S1);
                    ui.separator();
                }
            });
        if let Some(i) = hide {
            self.consoles[ci].tabs[i].inline_hidden = true;
        }
        if let Some(i) = focus {
            self.consoles[ci].active_tab = i;
        }
    }

    /// PK / FK marks for the columns of a result that maps onto one table.
    fn key_marks(&self, tab: usize) -> Vec<KeyMark> {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return Vec::new();
        };
        let (Some((schema, name, _)), Some(page)) = (t.table(), &t.page) else {
            return Vec::new();
        };
        let Some(info) = self
            .tables()
            .iter()
            .find(|i| i.schema == schema && i.name == name)
        else {
            return Vec::new();
        };
        let fks = grid::fk_columns(info);
        page.columns
            .iter()
            .map(|c| {
                let pk = info.columns.iter().any(|ic| ic.name == c.name && ic.is_pk);
                let fk = fks.contains(&c.name);
                match (pk, fk) {
                    (true, true) => KeyMark::PkFk,
                    (true, false) => KeyMark::Pk,
                    (false, true) => KeyMark::Fk,
                    _ => KeyMark::None,
                }
            })
            .collect()
    }

    /// One result tab: toolbar groups, error / affected / preview / stats
    /// strips, then the grid (or the DDL text, or the plan tree).
    fn result_view(&mut self, ui: &mut egui::Ui, active: usize) {
        let p = pal(ui);
        if active >= self.consoles[self.active].tabs.len() {
            return;
        }
        self.resolve_pk(active);
        let keys = self.key_marks(active);
        let (fk_cols, has_incoming) = self.fk_marks(active);
        let enum_labels = self.enum_labels(active);
        let mut stats_act = navigate::StatsAct::default();
        let dialect = self.dialect();

        if let Some(text) = self.consoles[self.active].tabs[active].ddl.clone() {
            let mut paste = false;
            let mut copied: Option<&str> = None;
            egui::Frame::new()
                .inner_margin(Margin::same(S2 as i8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        w::toolbar_group(ui, |ui| {
                            if w::icon_label_button(ui, true, icon::COPY, "Copy", "copy the DDL")
                                .clicked()
                            {
                                ui.ctx().copy_text(text.clone());
                                copied = Some("DDL copied");
                            }
                            if w::icon_label_button(
                                ui,
                                true,
                                icon::CLIPBOARD_TEXT,
                                "Paste into console",
                                "append to the active console",
                            )
                            .clicked()
                            {
                                paste = true;
                            }
                        });
                        let note = self.consoles[self.active].tabs[active]
                            .ddl_note
                            .clone()
                            .unwrap_or_default();
                        ui.label(RichText::new(note).size(FS_SMALL).color(p.text_faint));
                    });
                });
            if paste {
                self.consoles[self.active].editor.push('\n');
                self.consoles[self.active].editor.push_str(&text);
            }
            let font = TextStyle::Monospace.resolve(ui.style());
            let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
                let mut job = highlight(text.as_str(), font.clone(), pal(ui));
                job.wrap.max_width = wrap_width;
                ui.fonts_mut(|f| f.layout_job(job))
            };
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let mut shown = text.clone();
                    // TextEdit ignores its margin without a frame: pad outside it.
                    egui::Frame::new()
                        .inner_margin(Margin::symmetric(S3 as i8 + 2, S1 as i8))
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut shown)
                                    .code_editor()
                                    .frame(egui::Frame::NONE)
                                    .desired_width(f32::INFINITY)
                                    .interactive(false)
                                    .layouter(&mut layouter),
                            );
                        });
                });
            if let Some(m) = copied {
                self.notify(ToastKind::Info, m);
            }
            return;
        }
        // X6: Data | Structure over a real table (X6b: the toggle lives in
        // the toolbar row of either side, no row of its own).
        if self.structure_switch(ui, active) {
            return;
        }
        let mut tview = self
            .structure_target(active)
            .map(|_| self.consoles[self.active].tabs[active].view);
        if self.consoles[self.active].tabs[active].plan.is_some() {
            self.plan_tab(ui, active);
            return;
        }
        let uid = self.consoles[self.active].tabs[active].uid;
        if ui.ui_contains_pointer() && ui.input(|i| i.pointer.any_pressed()) {
            self.focus_result = Some(uid);
        }
        let has_keys = self.focus_result == Some(uid) && ui.memory(|m| m.focused().is_none());
        let prefs_key = self.consoles[self.active].tabs[active].prefs_key();
        let mut prefs = self
            .grid_prefs
            .tables
            .remove(&prefs_key)
            .unwrap_or_default();
        let freeze = self.grid_prefs.freeze_first;
        let mut compact = self.grid_prefs.compact;
        let mut show_record = self.show_record;
        let page_size = self.page_size;
        let mut o = ResultOut::default();
        let csrc = self.csrc(self.active);
        let flavor = self.flavor(self.active);
        // X6: the catalog row estimate of an explorer table (pager).
        let estimate = self.consoles[self.active].tabs[active]
            .table()
            .filter(|(_, _, from_console)| !from_console)
            .and_then(|(s, n, _)| {
                self.tables()
                    .iter()
                    .find(|x| x.schema == s && x.name == n)
                    .and_then(|x| x.row_estimate)
            });
        {
            let t = &mut self.consoles[self.active].tabs[active];
            let table_name = t
                .table()
                .map(|(s, n, _)| format!("{s}.{n}"))
                .unwrap_or_else(|| "my_table".to_owned());
            let mut body = |ui: &mut egui::Ui| {
                if let Some(err) = &t.error {
                    w::callout(ui, p.danger, p.danger_bg, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(icon::WARNING_CIRCLE)
                                    .size(16.0)
                                    .color(p.danger),
                            );
                            ui.label(RichText::new(clip_error(err)).monospace().color(p.text));
                        });
                        ui.horizontal(|ui| {
                            if ui
                                .small_button(format!("{}  Explain this error", icon::SPARKLE))
                                .on_hover_text(
                                    "ask the assistant (sends the error, schema and console)",
                                )
                                .clicked()
                            {
                                o.ai = Some(Ask::ExplainError);
                            }
                            if ui
                                .small_button(format!("{}  Fix it", icon::WRENCH))
                                .on_hover_text(
                                    "the assistant proposes a corrected statement; nothing runs",
                                )
                                .clicked()
                            {
                                o.ai = Some(Ask::FixError);
                            }
                        });
                    });
                    ui.add_space(S1);
                }
                if let Some(n) = t.affected {
                    w::callout(ui, p.success, p.row_inserted, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(format!(
                                "{}  {n} rows affected in {} ms",
                                icon::CHECK_CIRCLE,
                                t.elapsed_ms
                            ))
                            .color(p.text),
                        );
                    });
                }
                if t.page.is_none() {
                    if let Some(v) = tview.as_mut() {
                        ui.horizontal(|ui| {
                            ui.set_height(structure::TOOLBAR_ROW_H);
                            structure::view_toggle(ui, v);
                        });
                    }
                    if t.running {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("running…").color(p.text_dim));
                        });
                    }
                    return;
                }
                let editable = t.editable();
                let has_pending = !t.pending.is_empty();
                let server = t.server_order().is_some();
                let elapsed = t.elapsed_ms;
                let cur_offset = t.page.as_ref().map(|pg| pg.offset).unwrap_or(0);
                let mut stats_open = t.show_stats;
                let mut mode = if t.chart.is_some() {
                    table::ViewMode::Chart
                } else if t.record_view {
                    table::ViewMode::Record
                } else if t.transpose {
                    table::ViewMode::Transposed
                } else {
                    table::ViewMode::Grid
                };
                let page_for_export = t.page.clone().expect("checked");
                let view_rows = grid::display_rows(t, !server);
                let filters_active = !t.chips.is_empty()
                    || matches!(&t.source, Source::Table { filter, .. } if !filter.trim().is_empty());
                let share_rows = self.ai.share_sample_rows;
                // X1: one 32 px toolbar row (uxui §2.4, §7.1): data · edit ·
                // Submit only with staged edits · view switch, columns,
                // export and the rest under ⋯.
                ui.horizontal(|ui| {
                    ui.set_height(structure::TOOLBAR_ROW_H);
                    ui.spacing_mut().item_spacing.x = 2.0;
                    use crate::keymap::{Cmd, hint};
                    // X6b: Data | Structure at the left of this row.
                    if let Some(v) = tview.as_mut() {
                        structure::view_toggle(ui, v);
                        w::vsep(ui);
                    }
                    if w::icon_button(ui, icon::ARROWS_CLOCKWISE, &hint("Reload page", Cmd::ReloadPage))
                        .clicked()
                    {
                        o.nav = Some(Nav::Offset(cur_offset));
                    }
                    if w::icon_button(
                        ui,
                        icon::MAGNIFYING_GLASS,
                        &hint("Find in page", Cmd::FindInResult),
                    )
                    .clicked()
                    {
                        o.find = true;
                    }
                    let mut bar = t.filter_open || filters_active;
                    if w::icon_toggle(
                        ui,
                        &mut bar,
                        icon::FUNNEL,
                        if server {
                            "Filter bar: SQL WHERE and filter chips (run on the server)"
                        } else {
                            "Filter bar: filter chips on this page"
                        },
                    )
                    .clicked()
                    {
                        t.filter_open = bar;
                    }
                    // X1: the filter row under the column names (⌥⌘F).
                    let mut row = t.filter_row;
                    let row_key = has_keys
                        && ui.input_mut(|i| {
                            crate::keymap::consume(i, Cmd::ToggleFilterRow)
                        });
                    if w::icon_toggle(
                        ui,
                        &mut row,
                        icon::FUNNEL_SIMPLE,
                        &hint(
                            "Filter row: abc · =5 · >10 · 1..9 · a,b,c · null · ~re",
                            Cmd::ToggleFilterRow,
                        ),
                    )
                    .clicked()
                        || row_key
                    {
                        t.filter_row = !t.filter_row;
                    }
                    if editable {
                        w::vsep(ui);
                        if w::icon_button(
                            ui,
                            icon::PLUS,
                            &hint("Add a row (at the top, or below the selected row)", Cmd::NewRow),
                        )
                        .clicked()
                        {
                            o.add_row = true;
                        }
                        if w::icon_button_enabled(
                            ui,
                            t.selected.is_some(),
                            icon::MINUS,
                            &hint("Delete the selected rows", Cmd::DeleteRows),
                        )
                        .clicked()
                        {
                            o.delete_rows = true;
                        }
                        if w::icon_button_enabled(
                            ui,
                            has_pending,
                            icon::ARROW_COUNTER_CLOCKWISE,
                            "Revert all staged changes",
                        )
                        .clicked()
                        {
                            t.pending.clear();
                            t.editing = None;
                            t.record_edit = None;
                            t.preview = None;
                            t.error = None;
                            t.banner = None;
                        }
                        if has_pending {
                            w::vsep(ui);
                            if w::icon_button(ui, icon::EYE, "Preview the DML that Submit will send")
                                .clicked()
                            {
                                o.want_preview = true;
                            }
                            let n = t.pending.count();
                            if w::primary_button(ui, true, icon::CHECK, &format!("Submit {n}"))
                                .on_hover_text(hint(
                                    "Send the staged changes in one transaction",
                                    Cmd::SubmitGrid,
                                ))
                                .clicked()
                            {
                                o.submit = true;
                            }
                        }
                    }
                    // Right group: measured last frame, pushed to the right edge.
                    // X6b: the labels of the view switch show only when the
                    // labelled group (measured when last drawn labelled) fits
                    // what the left group leaves, so nothing is pushed out.
                    let right_id = egui::Id::unique(("results_toolbar_right", t.uid));
                    let wide_id = right_id.with("wide");
                    let wide_w: f32 = ui.ctx().data(|d| d.get_temp(wide_id)).unwrap_or(560.0);
                    let wide = ui.available_width() >= wide_w + S2;
                    let right_w: f32 = if wide {
                        wide_w
                    } else {
                        ui.ctx().data(|d| d.get_temp(right_id)).unwrap_or(360.0)
                    };
                    ui.add_space((ui.available_width() - right_w).max(S2));
                    let right_start = ui.cursor().left();
                        ui.label(
                            RichText::new(format!("{} {elapsed} ms", icon::TIMER))
                                .size(FS_SMALL)
                                .color(p.text_faint),
                        );
                        ui.add_space(S2);
                        if !editable {
                            let why = if t.table().is_some() && t.pk.is_none() {
                                "table not in the explorer model (reload schema)"
                            } else {
                                "not a plain table select"
                            };
                            ui.label(
                                RichText::new(format!("{} read-only", icon::LOCK_SIMPLE))
                                    .size(FS_SMALL)
                                    .color(p.text_faint),
                            )
                            .on_hover_text(why);
                        } else if !has_pending {
                            ui.label(
                                RichText::new("no changes")
                                    .size(FS_SMALL)
                                    .color(p.text_faint),
                            )
                            .on_hover_text("double-click a cell to edit; Submit appears with staged changes");
                        }
                        ui.add_space(S2);
                        let lab = |glyph: &'static str, name: &'static str| -> String {
                            if wide {
                                format!("{glyph} {name}")
                            } else {
                                glyph.to_owned()
                            }
                        };
                        let (g, r, tr, c) = (
                            lab(icon::TABLE, "Grid"),
                            lab(icon::IDENTIFICATION_CARD, "Record"),
                            lab(icon::ARROWS_LEFT_RIGHT, "Transposed"),
                            lab(icon::CHART_LINE, "Chart"),
                        );
                            w::segmented(
                                ui,
                                &mut mode,
                                &[
                                    (table::ViewMode::Grid, g.as_str(), true, "Grid"),
                                    (
                                        table::ViewMode::Record,
                                        r.as_str(),
                                        true,
                                        "Record view: the selected row as column | value",
                                    ),
                                    (
                                        table::ViewMode::Transposed,
                                        tr.as_str(),
                                        true,
                                        "Transposed: columns as rows, rows as columns (edit, sort and filter as usual)",
                                    ),
                                    (
                                        table::ViewMode::Chart,
                                        c.as_str(),
                                        true,
                                        "Chart: bar / line / scatter of this page",
                                    ),
                                ],
                            );
                        w::vsep(ui);
                        ui.menu_button(w::icon_text(icon::COLUMNS), |ui| {
                            ui.label(RichText::new("columns").size(FS_SMALL).color(p.text_faint));
                            let hidden = t.hidden_col();
                            for (i, c) in page_for_export.columns.iter().enumerate() {
                                if Some(i) == hidden {
                                    continue;
                                }
                                let mut on = !prefs.hidden.contains(&c.name);
                                if ui.checkbox(&mut on, &c.name).changed() {
                                    if on {
                                        prefs.hidden.remove(&c.name);
                                    } else {
                                        prefs.hidden.insert(c.name.clone());
                                    }
                                }
                            }
                        })
                        .response
                        .on_hover_text("Columns: show / hide");
                        if ui
                            .add_enabled(
                                t.export.is_none(),
                                egui::Button::new(w::icon_text(icon::EXPORT))
                                    .frame_when_inactive(false)
                                    .min_size(egui::vec2(26.0, 24.0)),
                            )
                            .on_hover_text("Export… (CSV, TSV, JSON, SQL, Markdown, Excel)")
                            .clicked()
                        {
                            o.open_export = true;
                        }
                        ui.menu_button(w::icon_text(icon::DOTS_THREE), |ui| {
                            ui.checkbox(&mut show_record, "Record panel beside the results")
                                .on_hover_text("the selected row in a dock tab");
                            ui.checkbox(&mut stats_open, "Column statistics")
                                .on_hover_text("of the selected column: this page, and the whole table on demand");
                            ui.checkbox(&mut compact, "Compact rows");
                            let mut f = freeze;
                            if ui.checkbox(&mut f, "Freeze first column").changed() {
                                o.toggle_freeze = true;
                            }
                            ui.separator();
                            if ui
                                .button(format!("{}  Ask about this result", icon::SPARKLE))
                                .on_hover_text(if share_rows {
                                    "columns, types, the statement and up to 20 sample rows go to the Assistant"
                                } else {
                                    "columns, types and the statement go to the Assistant (sample rows off in Settings)"
                                })
                                .clicked()
                            {
                                o.ask_result = true;
                                ui.close();
                            }
                            if ui.button("Reset column widths").clicked() {
                                prefs.widths.clear();
                                ui.close();
                            }
                        })
                        .response
                        .on_hover_text("More: record panel, statistics, density, assistant");
                    let used = ui.cursor().left() - right_start;
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(if wide { wide_id } else { right_id }, used)
                    });
                });
                ui.add_space(S1);
                table::banner(ui, t);
                if t.banner.is_some() {
                    ui.add_space(S1);
                }
                table::export_strip(ui, t);
                if let Some(pv) = &t.preview {
                    w::callout(ui, p.accent_text, p.surface2, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{}  DML preview", icon::EYE))
                                    .family(crate::ui::tokens::semibold()),
                            );
                            ui.label(
                                RichText::new(
                                    "literals shown; the real statements use bind parameters",
                                )
                                .size(FS_SMALL)
                                .color(p.text_faint),
                            );
                        });
                        ui.add(
                            egui::Label::new(RichText::new(pv).monospace().color(p.text))
                                .selectable(true),
                        );
                    });
                    ui.add_space(S1);
                }
                t.show_stats = stats_open;
                match mode {
                    table::ViewMode::Chart => {
                        if t.chart.is_none() {
                            t.chart = Some(chart::ChartView::guess(&page_for_export));
                        }
                        t.record_view = false;
                        t.transpose = false;
                    }
                    table::ViewMode::Record => {
                        t.chart = None;
                        t.record_view = true;
                        t.transpose = false;
                    }
                    table::ViewMode::Transposed => {
                        t.chart = None;
                        t.record_view = false;
                        t.transpose = true;
                    }
                    table::ViewMode::Grid => {
                        t.chart = None;
                        t.record_view = false;
                        t.transpose = false;
                    }
                }
                let cache = &self.value_cache;
                let source = csrc
                    .map(|i| self.sources[i].ds.id.clone())
                    .unwrap_or_default();
                let cat_values = |s: &str, tb: &str, c: &str| {
                    cache
                        .get(&(source.clone(), s.to_owned(), tb.to_owned(), c.to_owned()))
                        .cloned()
                        .unwrap_or_default()
                };
                let src = csrc.map(|i| &self.sources[i]);
                let cat = src.map(|src| crate::suggest::Catalog {
                    tables: &src.tables,
                    enums: &src.enums,
                    keywords: dialect.keywords(),
                    flavor,
                    values: &cat_values,
                    recent: &self.recent_completions,
                });
                let refresh = t.where_gen != self.value_gen;
                t.where_gen = self.value_gen;
                let fo = table::filter_bar(ui, t, server, dialect, cat.as_ref(), refresh);
                if fo.apply {
                    o.nav = Some(Nav::Offset(0));
                }
                o.value_target = fo.value_target;
                ui.add_space(S1);
                // Find (Cmd+F).
                if o.find
                    || (has_keys
                        && ui.input_mut(|i| {
                            crate::keymap::consume(i, crate::keymap::Cmd::FindInResult)
                        }))
                {
                    let f = t.find.get_or_insert_with(Default::default);
                    f.focus = true;
                }
                if t.find.is_some() {
                    let page = t.page.as_ref().expect("checked");
                    let vis = grid::visible_cols(page, t.hidden_col(), &prefs);
                    let needle = t.find.as_ref().map(|f| f.text.clone()).unwrap_or_default();
                    let matches = grid::find_matches(t, &view_rows, &vis, &needle);
                    if table::find_bar(ui, t, matches.len())
                        && let Some(f) = &t.find
                        && let Some(&(r, c)) =
                            matches.get(f.current.min(matches.len().saturating_sub(1)))
                    {
                        t.selected = Some((r, c));
                        t.sel_end = None;
                        t.scroll_to = Some(r);
                    }
                    ui.add_space(S1);
                }
                // Grid (transposed or not, or the Record view), then the pager.
                let grid_h = (ui.available_height() - table::PAGER_H).max(60.0);
                let pane = t.show_stats;
                let grid_w = if pane {
                    (ui.available_width() - navigate::STATS_W - S2).max(160.0)
                } else {
                    ui.available_width()
                };
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = S2;
                    ui.allocate_ui_with_layout(
                        egui::vec2(grid_w, grid_h),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            ui.set_min_height(grid_h);
                            if t.chart.is_some() {
                                chart::chart_view(ui, t);
                                return;
                            }
                            if t.record_view {
                                if let Some(row) = table::record_nav(ui, t, &view_rows) {
                                    egui::ScrollArea::vertical()
                                        .id_salt(("record_view", t.uid))
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            table::record_form(ui, t, row, editable, "record_view");
                                        });
                                } else {
                                    ui.label(RichText::new("no rows").color(p.text_faint));
                                }
                                return;
                            }
                            let sort = match t.server_order() {
                                Some(order) => order
                                    .iter()
                                    .filter_map(|(name, asc)| {
                                        t.page.as_ref().and_then(|pg| {
                                            pg.columns
                                                .iter()
                                                .position(|c| &c.name == name)
                                                .map(|col| view::SortKey { col, asc: *asc })
                                        })
                                    })
                                    .collect(),
                                None => t.sort.clone(),
                            };
                            let opts = grid::GridOpts {
                                editable,
                                hidden: t.hidden_col(),
                                keys: &keys,
                                prefs: &mut prefs,
                                freeze,
                                compact,
                                has_keys,
                                sort,
                                table_name: table_name.clone(),
                                transposed: t.transpose,
                                fk_cols: &fk_cols,
                                has_incoming,
                                enums: &enum_labels,
                                filter_row: t.filter_row,
                            };
                            let action = grid(ui, t, opts, &view_rows);
                            o.grid = Some(action);
                        },
                    );
                    if pane {
                        ui.allocate_ui_with_layout(
                            egui::vec2(navigate::STATS_W, grid_h),
                            egui::Layout::top_down(egui::Align::LEFT),
                            |ui| {
                                ui.set_min_height(grid_h);
                                stats_act = navigate::stats_pane(ui, t);
                            },
                        );
                    }
                });
                let shown = view_rows.len();
                let pg = table::pager(ui, t, shown, page_size, estimate);
                if pg.nav.is_some() {
                    o.nav = pg.nav;
                }
                o.count |= pg.count;
                o.page_size = pg.page_size;
                o.goto = pg.goto;
                // X1 filter row: a cell changed (Enter / a picked value applies
                // at once, typing after 350 ms), the value picker.
                let now = ui.input(|i| i.time);
                if let Some(g) = &mut o.grid {
                    if let Some(at_once) = g.filter_dirty.take() {
                        t.row_dirty_at = Some(if at_once { f64::MIN } else { now });
                    }
                    if let Some((c, at)) = g.value_pick.take()
                        && let Some(col) = t.page.as_ref().and_then(|pg| pg.columns.get(c))
                    {
                        let name = col.name.clone();
                        let text = t.row_text.get(&name).cloned().unwrap_or_default();
                        let mut vp = table::ValuePick::new(name.clone(), at, &text, !server);
                        if server {
                            // X6: distinct values are cached per source +
                            // query for DISTINCT_TTL seconds.
                            if let Some(sql) = table::value_pick_sql(t, dialect, &name) {
                                let key = format!("{}\u{1f}{sql}", t.source_id);
                                match self.distinct_cache.get(&key) {
                                    Some((at, items))
                                        if at.elapsed().as_secs_f64() < DISTINCT_TTL =>
                                    {
                                        vp.items = Some(items.clone());
                                        vp.cached = true;
                                    }
                                    _ => {
                                        vp.cache_key = Some(key);
                                        o.value_pick_sql = Some((t.uid, sql));
                                    }
                                }
                            }
                        } else if let Some(pg) = &t.page {
                            vp.items = Some(table::page_value_counts(pg, &name));
                        }
                        t.value_pick = Some(vp);
                    }
                }
                if let Some((col, text)) = table::value_pick_popup(ui.ctx(), t) {
                    t.filter_row = true;
                    if text.is_empty() {
                        t.row_text.remove(&col);
                    } else {
                        t.row_text.insert(col, text);
                    }
                    t.row_dirty_at = Some(f64::MIN);
                }
                if let Some(at) = t.row_dirty_at {
                    if now - at >= 0.35 {
                        t.row_dirty_at = None;
                        let regex_ok = dialect.regex_match("c", "'x'").is_some();
                        if table::apply_row_filters(t, regex_ok) && server {
                            o.nav = Some(Nav::Offset(0));
                        }
                    } else {
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(120));
                    }
                }
                // Grid actions that only touch this tab.
                if let Some(g) = &mut o.grid {
                    if let Some(chip) = g.chip.take() {
                        t.chips.push(chip);
                        if server {
                            o.nav = Some(Nav::Offset(0));
                        }
                    }
                    let click = g.sort_click.take();
                    let set = g.sort_set.take();
                    if click.is_some() || set.is_some() {
                        let cols: Vec<String> = t
                            .page
                            .as_ref()
                            .map(|pg| pg.columns.iter().map(|c| c.name.clone()).collect())
                            .unwrap_or_default();
                        match &mut t.source {
                            Source::Table {
                                from_console: false,
                                order,
                                ..
                            } => {
                                let mut keys: Vec<view::SortKey> = order
                                    .iter()
                                    .filter_map(|(n, asc)| {
                                        cols.iter()
                                            .position(|c| c == n)
                                            .map(|col| view::SortKey { col, asc: *asc })
                                    })
                                    .collect();
                                if let Some((c, add)) = click {
                                    view::click_sort(&mut keys, c, add);
                                }
                                if let Some(k) = set {
                                    keys = k;
                                }
                                *order =
                                    keys.iter().map(|k| (cols[k.col].clone(), k.asc)).collect();
                                o.nav = Some(Nav::Offset(0));
                            }
                            _ => {
                                if let Some((c, add)) = click {
                                    view::click_sort(&mut t.sort, c, add);
                                }
                                if let Some(k) = set {
                                    t.sort = k;
                                }
                            }
                        }
                    }
                    if g.toggle_freeze {
                        o.toggle_freeze = true;
                    }
                    if g.add_row {
                        o.add_row = true;
                    }
                    if let Some(c) = g.copied.take() {
                        o.copied = Some(c);
                    }
                    match g.paste.take() {
                        Some((text, true)) => o.paste_rows = Some(text),
                        Some((text, false)) => {
                            let page = t.page.as_ref().expect("checked");
                            let vis = grid::visible_cols(page, t.hidden_col(), &prefs);
                            let n = paste_cells(t, &view_rows, &vis, &text);
                            o.copied = Some(if n == 0 {
                                "Nothing to paste: select a cell first".to_owned()
                            } else {
                                format!("Pasted {n} cell{} (staged)", if n == 1 { "" } else { "s" })
                            });
                        }
                        None => {}
                    }
                }
                // Grid shortcuts (the result has focus, no text field does).
                if has_keys && editable {
                    if ui.input_mut(|i| crate::keymap::consume(i, crate::keymap::Cmd::NewRow)) {
                        o.add_row = true;
                    }
                    if ui.input_mut(|i| crate::keymap::consume(i, crate::keymap::Cmd::DeleteRows)) {
                        o.delete_rows = true;
                    }
                }
                if o.delete_rows {
                    let page = t.page.as_ref().expect("checked");
                    let vis = grid::visible_cols(page, t.hidden_col(), &prefs);
                    let mut rows: Vec<usize> = match grid::selection_rect(t, &view_rows, &vis) {
                        Some((rr, _)) => rr.map(|d| view_rows[d]).collect(),
                        None => t.selected.map(|(r, _)| r).into_iter().collect(),
                    };
                    rows.sort_unstable_by(|a, b| b.cmp(a));
                    for r in rows {
                        delete_row(t, r);
                    }
                    t.sel_end = None;
                }
                // Cmd+Enter with the grid (not the editor) focused submits.
                if editable
                    && has_pending
                    && !ui.memory(|m| m.focused().is_some())
                    && ui.ui_contains_pointer()
                    && ui.input_mut(|i| crate::keymap::consume(i, crate::keymap::Cmd::SubmitGrid))
                {
                    o.submit = true;
                }
                if (o.nav.is_some() || o.page_size.is_some() || o.goto.is_some()) && has_pending {
                    let n = t.pending.count();
                    o.blocked = Some(format!(
                        "submit or revert {n} pending change{} first",
                        if n == 1 { "" } else { "s" }
                    ));
                    o.nav = None;
                    o.page_size = None;
                    o.goto = None;
                }
                if t.viewer.is_some() {
                    table::viewer_window(ui.ctx(), t, editable);
                }
            };
            egui::Frame::new()
                .inner_margin(Margin {
                    left: S2 as i8,
                    right: S2 as i8,
                    top: S2 as i8,
                    // X6b: the pager ends S1 above the split handle.
                    bottom: S1 as i8,
                })
                .show(ui, |ui| body(ui));
        }
        if let Some(v) = tview {
            self.consoles[self.active].tabs[active].view = v;
        }
        self.grid_prefs.tables.insert(prefs_key, prefs);
        self.grid_prefs.compact = compact;
        self.show_record = show_record;
        if o.toggle_freeze {
            self.grid_prefs.freeze_first = !self.grid_prefs.freeze_first;
        }
        if let Some(a) = o.ai.take() {
            self.ask(a);
        }
        // W4b: foreign keys, Related rows, whole-table statistics.
        if let Some(g) = &o.grid {
            if let Some((r, c)) = g.go_fk {
                self.follow_fk(active, r, c);
            } else if let Some((r, at)) = g.related {
                self.open_related(active, r, at);
            }
        }
        if let Some(col) = stats_act.compute {
            self.compute_stats(active, col);
        }
        if stats_act.cancel {
            self.cancel_stats(active);
        }
        if let Some(m) = o.blocked {
            self.log(m, true);
        }
        if let Some(m) = o.copied {
            self.notify(ToastKind::Info, m);
        }
        if o.open_export {
            let uid = self.consoles[self.active].tabs[active].uid;
            self.open_export_dialog(uid);
        }
        if o.ask_result {
            self.ask_about_result(active);
        }
        self.chart_export(active);
        if o.add_row {
            let si = self.csrc(self.active);
            let t = &mut self.consoles[self.active].tabs[active];
            if t.editable() {
                t.record_view = false;
                insert_row(t, sources::cols_in(&self.sources, si));
            }
        }
        if let Some(text) = o.paste_rows.take() {
            let si = self.csrc(self.active);
            let t = &mut self.consoles[self.active].tabs[active];
            if t.editable() {
                t.record_view = false;
                let prefs_key = t.prefs_key();
                let prefs = self
                    .grid_prefs
                    .tables
                    .get(&prefs_key)
                    .cloned()
                    .unwrap_or_default();
                let (n, header) = paste_rows(t, sources::cols_in(&self.sources, si), &prefs, &text);
                let how = if header { "by header" } else { "by position" };
                self.notify(
                    ToastKind::Info,
                    format!(
                        "Added {n} row{} {how} (staged)",
                        if n == 1 { "" } else { "s" }
                    ),
                );
            }
        }
        if o.want_preview {
            let t = &self.consoles[self.active].tabs[active];
            let preview = match build_dml(t, self.dialect()) {
                Ok(d) => d
                    .into_iter()
                    .map(|d| d.preview)
                    .collect::<Vec<_>>()
                    .join("\n"),
                Err(e) => e,
            };
            self.consoles[self.active].tabs[active].preview = Some(preview);
        }
        if o.count {
            self.count_rows(active);
        }
        if let Some(n) = o.page_size {
            self.page_size = n;
            o.nav = Some(Nav::Offset(0));
        }
        if let Some(row) = o.goto {
            let abs = row - 1;
            let t = &mut self.consoles[self.active].tabs[active];
            if let Some(pg) = &t.page {
                if abs >= pg.offset && abs < pg.offset + pg.rows.len() {
                    let r = abs - pg.offset;
                    let c = t.selected.map(|(_, c)| c).unwrap_or(0);
                    t.selected = Some((r, c));
                    t.sel_end = None;
                    t.scroll_to = Some(r);
                } else {
                    t.select_after_load = Some(abs);
                    t.goto_row.clear();
                    let size = self.page_size.max(1);
                    o.nav = Some(Nav::Offset(abs / size * size));
                }
            }
        }
        self.want_values(o.value_target.take());
        if let Some((uid, sql)) = o.value_pick_sql.take() {
            self.send_aux(self.active, sql, navigate::Aux::ValuePick { uid });
        }
        match o.nav {
            Some(Nav::Offset(off)) => self.reload_page(active, off),
            Some(Nav::Last) => self.load(active, None),
            Some(Nav::More(off)) => {
                self.consoles[self.active].tabs[active].append_next = true;
                self.reload_page(active, off);
            }
            None => {}
        }
        if o.submit {
            self.submit(active);
        }
    }

    /// Stream the whole result of a tab to `path` through its console's
    /// connection (`Request::Export`), with progress and Cancel.
    fn start_export_to(
        &mut self,
        tab: usize,
        format: export::Format,
        opts: export::Options,
        path: std::path::PathBuf,
    ) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        let sql = t.base_select(self.dialect());
        let label = format.label();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let id = self.new_request(tab);
        self.log(format!("> export {label}: {}", tab_title(&sql)), false);
        let t = &mut self.consoles[self.active].tabs[tab];
        t.export_done = None;
        t.export = Some(table::ExportJob {
            id,
            label,
            rows: 0,
            cancel: cancel.clone(),
        });
        self.consoles[self.active].db.send(Request::Export {
            id,
            sql,
            format,
            opts,
            path,
            fetch: 1000,
            cancel,
        });
    }

    /// `select count(*)` for a result whose total is only "N+".
    fn count_rows(&mut self, tab: usize) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        let sql = match &t.source {
            Source::Table {
                schema,
                name,
                from_console: false,
                filter,
                ..
            } => {
                let d = self.dialect();
                let mut s = format!(
                    "select count(*) from {}.{} t",
                    d.quote_ident(schema),
                    d.quote_ident(name)
                );
                let w = view::where_clause_in(d, filter, &t.chips);
                if !w.is_empty() {
                    s.push_str(" where ");
                    s.push_str(&w);
                }
                s
            }
            _ => format!("select count(*) from ({}) t", t.base_select(self.dialect())),
        };
        let id = self.next_id;
        self.next_id += 1;
        self.consoles[self.active].counts.insert(id, tab);
        self.consoles[self.active].tabs[tab].counting = true;
        self.log(format!("> {sql}"), false);
        self.consoles[self.active].db.send(Request::Run {
            id,
            sql,
            params: Vec::new(),
            offset: 0,
            page_size: 1,
            mode: RunMode::Console,
        });
    }

    fn output_log(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let mut clear = false;
        egui::Frame::new()
            .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} lines", self.log.len()))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if w::icon_button(ui, icon::BROOM, "clear the output").clicked() {
                            clear = true;
                        }
                    });
                });
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for line in &self.log {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&line.when)
                                        .monospace()
                                        .size(FS_SMALL)
                                        .color(p.text_faint),
                                );
                                if line.is_error {
                                    ui.label(RichText::new(icon::WARNING_CIRCLE).color(p.danger));
                                    ui.label(RichText::new(&line.text).monospace().color(p.danger));
                                } else {
                                    ui.label(
                                        RichText::new(&line.text).monospace().color(p.text_dim),
                                    );
                                }
                            });
                        }
                    });
            });
        if clear {
            self.log.clear();
        }
    }
}

impl eframe::App for DBreakApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        for line in crate::env::take_notes() {
            self.log(line, false);
        }
        self.drain_responses();
        self.poll_find();
        // A chord being recorded on the Keymap page takes every key.
        self.keymap_capture(ui.ctx());
        // ⌘⇧F before anything that takes ⌘F (find in a result).
        if ui.input_mut(|i| crate::keymap::consume(i, crate::keymap::Cmd::FindInFiles)) {
            self.open_find(None, None);
        }
        self.ai_poll();
        self.tick_mcp();
        let ctx = ui.ctx().clone();
        self.tick_sources(&ctx);
        self.tick_erds();
        let now = ctx.input(|i| i.time);
        self.tick_designs(now);
        self.tick_reload_after();
        self.autosave_consoles(&ctx, false);
        if self.demo.is_some() {
            let active = self.consoles[self.active].active_tab;
            self.run_demo(&ctx, active);
        }
        self.shell(ui);
        self.terminal_popup(&ctx);
        self.source_editor_window(&ctx);
        self.password_prompt(&ctx);
        self.guard_confirm_window(&ctx);
        self.rename_window(&ctx);
        self.properties_window(&ctx);
        self.new_workspace_window(&ctx);
        self.param_window(&ctx);
        self.themes_tick(&ctx);
        self.parse_tick(&ctx);
        self.keymap(&ctx);
        self.about_window(&ctx);
        self.keymap_window(&ctx);
        self.export_window(&ctx);
        self.import_window(&ctx);
        self.compare_window(&ctx);
        self.generator_window(&ctx);
        self.migrations_window(&ctx);
        self.export_migration_window(&ctx);
        self.confirm_window(&ctx);
        self.related_window(&ctx);
        self.viewer_io();
        self.cheat_sheet_window(&ctx);
        focus_ring(&ctx);
        self.maybe_screenshot(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let ctx = self.ctx.clone();
        self.autosave_consoles(&ctx, true);
        self.save_workspace_if_changed();
    }
}

/// X2 (uxui §4.2): a 2 px `focus_ring` 1 px outside the focused control,
/// only while the last input was Tab / an arrow key (a click hides it), and
/// only when Settings → Appearance → Focus ring is on. Large widgets (the
/// SQL editor, grids) are skipped: arrows inside them are not navigation.
fn focus_ring(ctx: &egui::Context) {
    let kid = egui::Id::unique("last_input_keyboard");
    let (key, click) = ctx.input(|i| {
        let key = i.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key {
                    key: Key::Tab
                        | Key::ArrowUp
                        | Key::ArrowDown
                        | Key::ArrowLeft
                        | Key::ArrowRight,
                    pressed: true,
                    ..
                }
            )
        });
        (key, i.pointer.any_pressed())
    });
    let mut kb: bool = ctx.data(|d| d.get_temp(kid)).unwrap_or(false);
    if key {
        kb = true;
    }
    if click {
        kb = false;
    }
    ctx.data_mut(|d| d.insert_temp(kid, kb));
    if !kb || !crate::ui::tokens::appearance().focus_ring {
        return;
    }
    let Some(id) = ctx.memory(|m| m.focused()) else {
        return;
    };
    let Some(r) = ctx.read_response(id) else {
        return;
    };
    if r.rect.height() > 64.0 || r.rect.width() > 640.0 {
        return;
    }
    let p = crate::ui::tokens::active();
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("focus_ring_layer"),
    ))
    .rect_stroke(
        r.rect.expand(3.0),
        CornerRadius::same(crate::ui::tokens::RADIUS + 2),
        egui::Stroke::new(2.0, p.focus_ring),
        egui::StrokeKind::Inside,
    );
}

impl DBreakApp {
    /// Global shortcuts, from the keymap registry (`crate::keymap`, the
    /// Keymap page shows and rebinds them).
    fn keymap(&mut self, ctx: &egui::Context) {
        use crate::keymap::{Cmd, consume};
        let hit = |c: Cmd| ctx.input_mut(|i| consume(i, c));
        if hit(Cmd::Palette) {
            self.palette.toggle();
        }
        if hit(Cmd::ToggleSide) {
            self.run_action(ctx, shell::Action::ToggleSide);
        }
        if hit(Cmd::NewConsole) {
            self.new_console(ctx);
        }
        if hit(Cmd::CloseResult) {
            self.run_action(ctx, shell::Action::CloseResult);
        }
        if hit(Cmd::Assistant) {
            self.ask(Ask::WriteQuery);
        }
        if hit(Cmd::ToggleHistory) {
            self.show_history = !self.show_history;
        }
        if hit(Cmd::Explain) {
            self.explain_at_caret(false);
        }
        if hit(Cmd::ToggleOutput) {
            self.show_log = !self.show_log;
        }
        if hit(Cmd::ToggleToolWindow) {
            self.tool_collapse = Some(None);
        }
        if hit(Cmd::FocusTerminal) {
            self.run_action(ctx, shell::Action::FocusTerminal);
        }
        if hit(Cmd::Keymap) {
            self.keymap_page.open = !self.keymap_page.open;
        }
        if hit(Cmd::Settings) {
            self.open_settings(None);
        }
        if hit(Cmd::CheatSheet) {
            self.cheat_sheet = !self.cheat_sheet;
        }
        if hit(Cmd::ReloadPage) {
            let c = &self.consoles[self.active];
            if let Some(t) = c.tabs.get(c.active_tab)
                && let Some(p) = &t.page
                && t.pending.is_empty()
            {
                let (tab, offset) = (c.active_tab, p.offset);
                self.reload_page(tab, offset);
            }
        }
    }

    fn maybe_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot_path.clone() else {
            return;
        };
        let ready = match self.demo.as_deref() {
            // stage: shot once the edits are staged; submit: once the page reloaded.
            Some("stage") => self.demo_state == 1,
            Some(m)
                if m.starts_with("table:")
                    || m.starts_with("ddl:")
                    || m == "complete"
                    || m == "history"
                    || m == "plan"
                    || m == "explain-graph"
                    || m == "explain-compare"
                    || m == "generator"
                    || m == "fetch-more"
                    || m == "chain"
                    || m == "palette"
                    || [
                        "sort",
                        "newrow",
                        "transpose",
                        "record",
                        "viewer",
                        "viewer-image",
                        "filter",
                        "export",
                        "fk",
                        "sources",
                        "readonly",
                        "readonly-allow",
                        "editor",
                        "source-new",
                        "password-prompt",
                        "erd",
                        "erd-light",
                        "erd-focus",
                        "erd-path",
                        "erd-present",
                        "graph",
                        "sqlite",
                        "mysql",
                        "engines",
                        "assistant",
                        "ai-error",
                        "settings-ai",
                        "settings",
                        "theme-editor",
                        "welcome",
                        "cheat-sheet",
                        "about",
                        "confirm",
                        "layout",
                        "terminal",
                        "terminal-colors",
                        "menus",
                        "menus:table",
                        "menus:source",
                        "menus:schema",
                        "menus:column",
                        "menus:rename",
                        "import",
                        "find",
                        "goto",
                        "goto-col",
                        "suggest-where",
                        "suggest-join",
                        "filter-row",
                        "filter-values",
                        "structure",
                        "aggregate",
                        "paste-rows",
                        "design",
                        "design-alter",
                        "design-relation",
                        "design-nm",
                        "design-code",
                        "design-groups",
                        "migrations",
                        "timeline",
                        "export-migration",
                        "compare",
                        "compare-window",
                        "format",
                        "multicursor",
                        "keymap",
                        "fk-nav",
                        "related",
                        "colstats",
                        "editors",
                        "json-tree",
                        "pinned",
                        "chart",
                        "ask-result",
                    ]
                    .contains(&m) =>
            {
                self.demo_state == 3
            }
            Some("submit") => {
                self.demo_state == 2
                    && self.consoles[self.active].tabs.iter().any(|t| {
                        !t.running
                            && t.pending.is_empty()
                            && t.page.is_some()
                            && !self.consoles[self.active].pending.contains_key(&0)
                    })
                    && self.consoles[self.active].pending.is_empty()
            }
            _ => {
                self.consoles[self.active]
                    .tabs
                    .iter()
                    .any(|t| t.page.is_some() || t.error.is_some())
                    || (self.demo.is_none() && ctx.input(|i| i.time) > 4.0)
            }
        };
        if !ready {
            // Idle apps do not repaint; keep checking.
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        if ready && !self.screenshot_requested {
            self.screenshot_requested = true;
            let ctx2 = ctx.clone();
            ctx.request_screenshot(move |image| {
                let [w, h] = image.resolution();
                let rgba: Vec<u8> = image.as_raw().to_vec();
                match image::save_buffer(&path, &rgba, w as u32, h as u32, image::ColorType::Rgba8)
                {
                    Ok(()) => tracing::info!("screenshot saved to {path}"),
                    Err(e) => tracing::error!("screenshot failed: {e}"),
                }
                ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx2.request_repaint();
            });
        }
    }
}

// ------------------------------------------------------------------ editing

/// Current value of a cell: staged edit first, then the loaded row.
fn cell_value<'a>(t: &'a ResultTab, page: &'a Page, row: usize, col: usize) -> Option<&'a str> {
    let n = page.rows.len();
    if row >= n {
        return t.pending.inserted.get(row - n)?.get(col)?.as_deref();
    }
    match t.pending.cells.get(&(row, col)) {
        Some(v) => v.as_deref(),
        None => page.rows[row][col].as_deref(),
    }
}

fn set_cell(t: &mut ResultTab, row: usize, col: usize, value: Option<String>) {
    let Some(page) = &t.page else {
        return;
    };
    let n = page.rows.len();
    if row >= n {
        if let Some(cell) = t
            .pending
            .inserted
            .get_mut(row - n)
            .and_then(|r| r.get_mut(col))
        {
            *cell = value;
        }
        return;
    }
    // Editing a row marked for deletion cancels the deletion.
    t.pending.deleted.remove(&row);
    if page.rows[row][col] == value {
        t.pending.cells.remove(&(row, col));
    } else {
        t.pending.cells.insert((row, col), value);
    }
}

fn delete_row(t: &mut ResultTab, row: usize) {
    let n = t.page.as_ref().map(|p| p.rows.len()).unwrap_or(0);
    if row >= n {
        // A row that only exists in the grid simply disappears.
        t.pending.remove_insert(row - n);
        t.selected = None;
        t.editing = None;
    } else {
        t.pending.deleted.insert(row);
        t.pending.cells.retain(|(r, _), _| *r != row);
    }
}

fn revert_row(t: &mut ResultTab, row: usize) {
    let n = t.page.as_ref().map(|p| p.rows.len()).unwrap_or(0);
    if row >= n {
        t.pending.remove_insert(row - n);
        t.selected = None;
        t.editing = None;
    } else {
        t.pending.deleted.remove(&row);
        t.pending.cells.retain(|(r, _), _| *r != row);
    }
}

/// Where a new row shows: below the selected row (a staged insert keeps
/// its own place), else at the top.
fn insert_anchor(t: &ResultTab) -> Option<usize> {
    let n = t.page.as_ref().map(|p| p.rows.len()).unwrap_or(0);
    let (r, _) = t.selected?;
    if r < n {
        Some(r)
    } else {
        t.pending.inserted_after.get(r - n).copied().flatten()
    }
}

/// Default cells of a new row: `<default>` when the column has one, NULL when
/// nullable, otherwise an empty string the user has to fill in. The row
/// shows at the top (or below the selected row), scrolled into view, with
/// the first cell to fill already in edit mode.
fn insert_row(t: &mut ResultTab, columns: &HashMap<(String, String), Vec<ColumnInfo>>) {
    let Some(page) = &t.page else {
        return;
    };
    let hidden = t.hidden_col();
    let row = new_row_cells(t, columns);
    // First visible cell that has no default: that is what the user types.
    let first = row
        .iter()
        .enumerate()
        .position(|(i, v)| Some(i) != hidden && v.as_deref() != Some(DEFAULT_TEXT))
        .or_else(|| (0..row.len()).find(|&i| Some(i) != hidden))
        .unwrap_or(0);
    let after = insert_anchor(t);
    let new_row = page.rows.len() + t.pending.inserted.len();
    t.pending.push_insert(row, after);
    t.scroll_to = Some(new_row);
    grid::start_edit(t, new_row, first, None);
}

/// The cells a new row starts with (see `insert_row`).
fn new_row_cells(
    t: &ResultTab,
    columns: &HashMap<(String, String), Vec<ColumnInfo>>,
) -> Vec<Option<String>> {
    let Some(page) = &t.page else {
        return Vec::new();
    };
    let info = t
        .table()
        .and_then(|(s, n, _)| columns.get(&(s.to_owned(), n.to_owned())));
    let hidden = t.hidden_col();
    page.columns
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if Some(i) == hidden {
                return None;
            }
            let ci = info.and_then(|cols| cols.iter().find(|x| x.name == c.name));
            match ci {
                Some(ci) if ci.has_default => Some(DEFAULT_TEXT.to_owned()),
                Some(ci) if ci.nullable => None,
                _ => Some(String::new()),
            }
        })
        .collect()
}

/// X1 (⌘V): paste spreadsheet text into the grid from the top-left
/// selected cell, as staged edits; one copied value fills a whole selected
/// range. Cells past the last row / column are dropped. Returns how many
/// cells changed and selects the pasted range.
fn paste_cells(t: &mut ResultTab, view: &[usize], vis: &[usize], text: &str) -> usize {
    let clip = view::parse_clip(text);
    if clip.is_empty() || view.is_empty() || vis.is_empty() {
        return 0;
    }
    let (rows, cols) = match grid::selection_rect(t, view, vis) {
        Some(r) => r,
        None => return 0,
    };
    let (r0, c0) = (*rows.start(), *cols.start());
    let fill = clip.len() == 1 && clip[0].len() == 1;
    let (h, w) = if fill {
        (rows.count(), cols.count())
    } else {
        (clip.len(), clip.iter().map(Vec::len).max().unwrap_or(0))
    };
    let mut n = 0;
    let mut last = (r0, c0);
    for i in 0..h {
        let Some(&r) = view.get(r0 + i) else { break };
        for j in 0..w {
            let Some(&c) = vis.get(c0 + j) else { break };
            let v = if fill {
                clip[0][0].clone()
            } else {
                match clip[i].get(j) {
                    Some(v) => v.clone(),
                    None => continue,
                }
            };
            set_cell(t, r, c, v);
            n += 1;
            last = (r0 + i, c0 + j);
        }
    }
    if n > 0 {
        t.selected = Some((view[r0], vis[c0]));
        t.sel_end = Some((view[last.0], vis[last.1]));
    }
    n
}

/// X1 (⌘⇧V): spreadsheet rows as staged new rows below the selection. A
/// first line naming columns maps by name, otherwise cells go to the
/// visible columns in order; the rest keep the new-row defaults. Returns
/// the row count and whether a header was used.
fn paste_rows(
    t: &mut ResultTab,
    columns: &HashMap<(String, String), Vec<ColumnInfo>>,
    prefs: &shell::ColPrefs,
    text: &str,
) -> (usize, bool) {
    let Some(page) = &t.page else {
        return (0, false);
    };
    let mut clip = view::parse_clip(text);
    let hidden = t.hidden_col();
    let names: Vec<&str> = page
        .columns
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != hidden)
        .map(|(_, c)| c.name.as_str())
        .collect();
    let header = clip.len() > 1 && view::clip_has_header(&clip[0], &names);
    let targets: Vec<Option<usize>> = if header {
        clip.remove(0)
            .iter()
            .map(|v| {
                let v = v.as_deref()?.trim();
                page.columns
                    .iter()
                    .enumerate()
                    .position(|(i, c)| Some(i) != hidden && c.name.eq_ignore_ascii_case(v))
            })
            .collect()
    } else {
        grid::visible_cols(page, hidden, prefs)
            .into_iter()
            .map(Some)
            .collect()
    };
    let base = new_row_cells(t, columns);
    let after = insert_anchor(t);
    let n_db = page.rows.len();
    let first_new = n_db + t.pending.inserted.len();
    for cells in &clip {
        let mut row = base.clone();
        for (v, target) in cells.iter().zip(&targets) {
            if let Some(c) = *target
                && let Some(slot) = row.get_mut(c)
            {
                *slot = v.clone();
            }
        }
        // Rows sharing an anchor show in the order they were added.
        t.pending.push_insert(row, after);
    }
    if !clip.is_empty() {
        t.selected = Some((first_new, t.selected.map(|(_, c)| c).unwrap_or(0)));
        t.sel_end = None;
        t.scroll_to = Some(first_new);
    }
    (clip.len(), header)
}

fn clone_row(t: &mut ResultTab, row: usize) {
    let Some(page) = &t.page else {
        return;
    };
    let hidden = t.hidden_col();
    let pk = t.pk.clone().unwrap_or_default();
    let cells: Vec<Option<String>> = (0..page.columns.len())
        .map(|c| {
            // Keys are never copied: the server (or the user) must provide them.
            if Some(c) == hidden || pk.contains(&page.columns[c].name) {
                Some(DEFAULT_TEXT.to_owned())
            } else {
                cell_value(t, page, row, c).map(str::to_owned)
            }
        })
        .collect();
    let n = page.rows.len();
    let after = if row < n {
        Some(row)
    } else {
        t.pending.inserted_after.get(row - n).copied().flatten()
    };
    let new_row = n + t.pending.inserted.len();
    t.pending.push_insert(cells, after);
    t.selected = Some((new_row, t.selected.map(|(_, c)| c).unwrap_or(0)));
    t.scroll_to = Some(new_row);
}

/// One statement under construction: placeholder form + literal preview.
struct StmtBuilder {
    d: &'static dyn db::Dialect,
    sql: String,
    preview: String,
    params: Vec<Option<String>>,
}

impl StmtBuilder {
    fn new(d: &'static dyn db::Dialect, head: &str) -> Self {
        Self {
            d,
            sql: head.to_owned(),
            preview: head.to_owned(),
            params: Vec::new(),
        }
    }
    fn push(&mut self, s: &str) {
        self.sql.push_str(s);
        self.preview.push_str(s);
    }
    fn param(&mut self, v: Option<&str>, type_name: &str) {
        self.params.push(v.map(str::to_owned));
        let cast = self.d.param_cast(type_name);
        let ph = self.d.placeholder(self.params.len());
        self.sql.push_str(&format!("{ph}{cast}"));
        self.preview.push_str(&self.d.literal(v));
        self.preview.push_str(&cast);
    }
    fn finish(mut self, expected: u64) -> Dml {
        self.sql.push(';');
        self.preview.push(';');
        Dml {
            sql: self.sql,
            preview: self.preview,
            params: self.params,
            expected,
        }
    }
}

/// Staged edits → DELETE, UPDATE, INSERT statements (in that order).
fn build_dml(t: &ResultTab, d: &'static dyn db::Dialect) -> Result<Vec<Dml>, String> {
    let page = t.page.as_ref().ok_or("no page")?;
    let (schema, name, _) = t.table().ok_or("not a table result")?;
    let table = format!("{}.{}", d.quote_ident(schema), d.quote_ident(name));
    let pk = t.pk.as_ref().ok_or("primary key not known yet")?;
    let hidden = t.hidden_col();

    // Columns that identify a row: PK, else ctid, else every comparable column.
    let key_cols: Vec<usize> = if !pk.is_empty() {
        let idx: Vec<usize> = page
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| pk.contains(&c.name))
            .map(|(i, _)| i)
            .collect();
        if idx.len() != pk.len() {
            return Err("the result does not include every primary-key column".into());
        }
        idx
    } else if let Some(h) = hidden {
        vec![h]
    } else {
        (0..page.columns.len())
            .filter(|&i| d.comparable(&page.columns[i].type_name))
            .collect()
    };
    if key_cols.is_empty() {
        return Err("cannot identify rows: no primary key and no comparable columns".into());
    }

    let where_clause = |b: &mut StmtBuilder, row: usize| {
        b.push(" where ");
        for (k, &c) in key_cols.iter().enumerate() {
            if k > 0 {
                b.push(" and ");
            }
            let col = &page.columns[c];
            b.push(&d.quote_ident(&col.name));
            match page.rows[row][c].as_deref() {
                None => b.push(" is null"),
                Some(v) => {
                    b.push(" = ");
                    b.param(Some(v), &col.type_name);
                }
            }
        }
    };

    let mut out = Vec::new();
    for &row in &t.pending.deleted {
        let mut b = StmtBuilder::new(d, &format!("delete from {table}"));
        where_clause(&mut b, row);
        out.push(b.finish(1));
    }
    let mut by_row: BTreeMap<usize, Vec<(usize, Option<&str>)>> = BTreeMap::new();
    for ((r, c), v) in &t.pending.cells {
        if !t.pending.deleted.contains(r) {
            by_row.entry(*r).or_default().push((*c, v.as_deref()));
        }
    }
    for (row, cells) in by_row {
        let mut b = StmtBuilder::new(d, &format!("update {table} set "));
        for (i, (c, v)) in cells.iter().enumerate() {
            if i > 0 {
                b.push(", ");
            }
            let col = &page.columns[*c];
            b.push(&d.quote_ident(&col.name));
            b.push(" = ");
            match v {
                Some(DEFAULT_TEXT) if !d.default_keyword() => {
                    return Err(format!("{} has no DEFAULT in UPDATE", d.name()));
                }
                Some(DEFAULT_TEXT) => b.push("default"),
                other => b.param(*other, &col.type_name),
            }
        }
        where_clause(&mut b, row);
        out.push(b.finish(1));
    }
    for cells in &t.pending.inserted {
        let mut b = StmtBuilder::new(d, &format!("insert into {table} ("));
        // Without a DEFAULT keyword (SQLite) a defaulted column is left out.
        let cols: Vec<usize> = (0..page.columns.len())
            .filter(|&i| Some(i) != hidden)
            .filter(|&i| d.default_keyword() || cells[i].as_deref() != Some(DEFAULT_TEXT))
            .collect();
        if cols.is_empty() {
            out.push(StmtBuilder::new(d, &format!("insert into {table} default values")).finish(1));
            continue;
        }
        for (i, &c) in cols.iter().enumerate() {
            if i > 0 {
                b.push(", ");
            }
            b.push(&d.quote_ident(&page.columns[c].name));
        }
        b.push(") values (");
        for (i, &c) in cols.iter().enumerate() {
            if i > 0 {
                b.push(", ");
            }
            match cells[c].as_deref() {
                Some(DEFAULT_TEXT) => b.push("default"),
                None => b.push("null"),
                Some(v) => b.param(Some(v), &page.columns[c].type_name),
            }
        }
        b.push(")");
        out.push(b.finish(1));
    }
    Ok(out)
}

// ------------------------------------------------------------------ grid

// ------------------------------------------------------------------ helpers

/// Search field with a magnifying-glass icon (explorer, history).
fn search_box(ui: &mut egui::Ui, text: &mut String, hint: &str) {
    let p = pal(ui);
    egui::Frame::new()
        .fill(p.bg)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(crate::ui::tokens::RADIUS))
        .inner_margin(Margin::symmetric(S2 as i8, 1))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon::MAGNIFYING_GLASS).color(p.text_faint));
                ui.add(w::bare_input(text, hint, f32::INFINITY));
            });
        });
}

/// (console, tab) of the first explorer-opened tab showing `schema.name` from
/// `source_id`. Tables typed in a console (`from_console`) do not count.
fn find_table_tab<'a>(
    consoles: impl IntoIterator<Item = &'a [ResultTab]>,
    source_id: &str,
    schema: &str,
    name: &str,
) -> Option<(usize, usize)> {
    consoles.into_iter().enumerate().find_map(|(ci, tabs)| {
        tabs.iter()
            .position(|t| {
                t.source_id == source_id
                    && matches!(&t.source, Source::Table { schema: s, name: n, from_console: false, .. }
                        if s == schema && n == name)
            })
            .map(|ti| (ci, ti))
    })
}

/// The DBreak mark without its tile (docs/logo-mark.png, 256 px), for the
/// top bar and the About window; the tiled logo is the window icon.
fn load_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(include_bytes!("../../../../docs/logo-mark.png")).ok()?;
    let img = img.into_rgba8();
    let (w, h) = img.dimensions();
    let color = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
    Some(ctx.load_texture("logo", color, egui::TextureOptions::LINEAR))
}

/// Columns that hold numbers (right-aligned, numeric stats), by the
/// dialect's type mapping.
fn is_numeric_type(c: &db::Column) -> bool {
    c.kind == TypeKind::Number
}

fn is_numeric(v: &str) -> bool {
    !v.is_empty()
        && v.bytes().all(|b| {
            b.is_ascii_digit() || b == b'.' || b == b'-' || b == b'+' || b == b'e' || b == b'E'
        })
        && v.bytes().any(|b| b.is_ascii_digit())
}

fn with_commas(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn tab_title(sql_text: &str) -> String {
    let first = sql_text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("--"))
        .unwrap_or("");
    let mut t: String = first.chars().take(28).collect();
    if first.chars().count() > 28 {
        t.push('…');
    }
    t
}

/// Keep inline errors short: first 5 lines or 1,024 chars, whichever is smaller.
fn clip_error(e: &str) -> String {
    let lines: Vec<&str> = e.lines().take(5).collect();
    let joined = lines.join("\n");
    let clipped: String = joined.chars().take(1024).collect();
    if clipped.len() < e.len() {
        format!("{clipped}…")
    } else {
        clipped
    }
}

/// Cache of the "what would Cmd+Enter run" highlight.
#[derive(Default)]
struct RunHint {
    key: Option<(u64, Range<usize>)>,
    range: Option<Range<usize>>,
}

impl RunHint {
    /// Byte range of the statement(s) `select_to_run` picks for this caret /
    /// selection, from the first start to the last end; None for an empty
    /// editor. Recomputed only when the text or the cursor changed.
    fn get(&mut self, text: &str, cursor: Range<usize>) -> Option<Range<usize>> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        let key = (h.finish(), cursor.clone());
        if self.key.as_ref() != Some(&key) {
            self.range = run_hint_range(text, cursor);
            self.key = Some(key);
        }
        self.range.clone()
    }
}

/// See `RunHint::get` (pure, tested).
fn run_hint_range(text: &str, cursor: Range<usize>) -> Option<Range<usize>> {
    if text.trim().is_empty() {
        return None;
    }
    let sel = (cursor.start != cursor.end).then(|| cursor.clone());
    let picked = sql::select_to_run(text, cursor.end.min(text.len()), sel);
    let first = picked.first()?;
    let last = picked.last()?;
    Some(first.range.start..last.range.end)
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

const KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "and",
    "or",
    "not",
    "in",
    "is",
    "null",
    "as",
    "join",
    "left",
    "right",
    "inner",
    "outer",
    "on",
    "group",
    "by",
    "order",
    "limit",
    "offset",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "create",
    "table",
    "drop",
    "alter",
    "with",
    "returning",
    "distinct",
    "having",
    "union",
    "all",
    "case",
    "when",
    "then",
    "else",
    "end",
    "like",
    "between",
    "exists",
    "true",
    "false",
    "begin",
    "commit",
    "rollback",
    "explain",
    "analyze",
    "primary",
    "key",
    "references",
    "default",
    "index",
    "view",
];

/// SQL type names highlighted as `syntax.type` (X2).
const TYPE_WORDS: &[&str] = &[
    "int",
    "integer",
    "bigint",
    "smallint",
    "serial",
    "bigserial",
    "text",
    "varchar",
    "char",
    "boolean",
    "bool",
    "numeric",
    "decimal",
    "real",
    "double",
    "float",
    "date",
    "time",
    "timestamp",
    "timestamptz",
    "interval",
    "json",
    "jsonb",
    "uuid",
    "bytea",
    "blob",
];

/// SQL highlighting (X2: every role of the theme's syntax table): keywords,
/// types, functions (a word before `(`), `:name` parameters, strings,
/// numbers, comments, operators.
fn highlight(text: &str, font: egui::FontId, p: &Palette) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let syn = &p.syntax;
    let fmt = |c: Color32| TextFormat {
        font_id: font.clone(),
        color: c,
        ..Default::default()
    };
    let comment_fmt = TextFormat {
        italics: true,
        ..fmt(syn.comment)
    };
    let mut job = LayoutJob::default();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let start = i;
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            job.append(&text[start..i], 0.0, comment_fmt.clone());
        } else if b == b'\'' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'\'' {
                i += 1;
            }
            i = (i + 1).min(bytes.len());
            job.append(&text[start..i], 0.0, fmt(syn.string));
        } else if b == b':'
            && bytes
                .get(i + 1)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
            && (i == 0 || bytes[i - 1] != b':')
        {
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            job.append(&text[start..i], 0.0, fmt(syn.parameter));
        } else if b.is_ascii_alphabetic() || b == b'_' {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &text[start..i];
            let lower = word.to_ascii_lowercase();
            let color = if KEYWORDS.contains(&lower.as_str()) {
                syn.keyword
            } else if TYPE_WORDS.contains(&lower.as_str()) {
                syn.ty
            } else if bytes.get(i) == Some(&b'(') {
                syn.function
            } else {
                syn.identifier
            };
            job.append(word, 0.0, fmt(color));
        } else if b.is_ascii_digit() {
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            job.append(&text[start..i], 0.0, fmt(syn.number));
        } else if b"=<>!+-*/%|".contains(&b) {
            i += 1;
            job.append(&text[start..i], 0.0, fmt(syn.operator));
        } else {
            // Advance one UTF-8 char.
            let ch_len = text[i..].chars().next().map(char::len_utf8).unwrap_or(1);
            i += ch_len;
            job.append(&text[start..i], 0.0, fmt(p.text));
        }
    }
    job
}

fn history_path() -> Option<std::path::PathBuf> {
    shell::config_path("history.jsonl")
}

fn load_history() -> Vec<HistoryEntry> {
    let Some(p) = history_path() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(p) else {
        return Vec::new();
    };
    let mut h: Vec<HistoryEntry> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    for (i, e) in h.iter_mut().enumerate() {
        e.seq = i as u64 + 1;
    }
    h
}

fn save_history(h: &[HistoryEntry]) {
    let Some(p) = history_path() else {
        return;
    };
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).log_warn("create the history dir");
    }
    let body: String = h
        .iter()
        .filter_map(|e| serde_json::to_string(e).ok())
        .map(|l| l + "\n")
        .collect();
    if let Err(e) = std::fs::write(&p, body) {
        tracing::warn!("history not saved: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paste_tab() -> ResultTab {
        let col = |n: &str| db::Column {
            name: n.into(),
            type_name: "text".into(),
            kind: TypeKind::Text,
        };
        let row = |v: &str| {
            vec![
                Some(format!("{v}a")),
                Some(format!("{v}b")),
                Some(format!("{v}c")),
            ]
        };
        ResultTab {
            page: Some(Page {
                columns: vec![col("a"), col("b"), col("c")],
                rows: vec![row("1"), row("2"), row("3")],
                offset: 0,
                page_size: 500,
                total: 3,
                precise: true,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn paste_cells_fills_from_the_top_left_and_clips() {
        let s = |v: &str| Some(v.to_owned());
        let (view, vis) = (vec![0, 1, 2], vec![0, 1, 2]);
        let mut t = paste_tab();
        t.selected = Some((1, 1));
        assert_eq!(paste_cells(&mut t, &view, &vis, "x\ty\nz\t\n"), 4);
        assert_eq!(t.pending.cells.get(&(1, 1)), Some(&s("x")));
        assert_eq!(t.pending.cells.get(&(2, 2)), Some(&None));
        assert_eq!((t.selected, t.sel_end), (Some((1, 1)), Some((2, 2))));
        // Past the last row / column is dropped.
        let mut t = paste_tab();
        t.selected = Some((2, 2));
        assert_eq!(paste_cells(&mut t, &view, &vis, "p\tq\nr\ts"), 1);
        // One value fills a whole range.
        let mut t = paste_tab();
        t.selected = Some((0, 0));
        t.sel_end = Some((2, 1));
        assert_eq!(paste_cells(&mut t, &view, &vis, "k\n"), 6);
        assert!(t.pending.cells.values().all(|v| v == &s("k")));
        // Nothing selected: nothing pasted.
        assert_eq!(paste_cells(&mut paste_tab(), &view, &vis, "k"), 0);
    }

    #[test]
    fn paste_rows_maps_by_header_or_position() {
        let s = |v: &str| Some(v.to_owned());
        let cols = HashMap::new();
        let prefs = shell::ColPrefs::default();
        let mut t = paste_tab();
        t.selected = Some((1, 0));
        assert_eq!(
            paste_rows(&mut t, &cols, &prefs, "C\ta\nX\tY\nX2\t\n"),
            (2, true)
        );
        assert_eq!(t.pending.inserted[0], vec![s("Y"), s(""), s("X")]);
        assert_eq!(t.pending.inserted[1], vec![None, s(""), s("X2")]);
        assert_eq!(t.pending.inserted_after, vec![Some(1), Some(1)]);
        assert_eq!(t.selected, Some((3, 0)));
        let mut t = paste_tab();
        assert_eq!(paste_rows(&mut t, &cols, &prefs, "1\t2"), (1, false));
        assert_eq!(t.pending.inserted[0], vec![s("1"), s("2"), s("")]);
        // A pinned column comes first in position mapping too.
        let pinned = shell::ColPrefs {
            pinned: vec!["c".into()],
            ..Default::default()
        };
        let mut t = paste_tab();
        paste_rows(&mut t, &cols, &pinned, "1\t2");
        assert_eq!(t.pending.inserted[0], vec![s("2"), s(""), s("1")]);
    }

    fn table_tab(source: &str, schema: &str, name: &str, from_console: bool) -> ResultTab {
        ResultTab {
            source_id: source.into(),
            source: Source::Table {
                schema: schema.into(),
                name: name.into(),
                from_console,
                order: Vec::new(),
                filter: String::new(),
            },
            ..Default::default()
        }
    }

    #[test]
    fn run_hint_follows_caret_and_selection() {
        let text = "select 1;\nselect 2;\n\nselect 3";
        // Caret inside the second statement.
        let r = run_hint_range(text, 13..13).unwrap();
        assert_eq!(&text[r], "select 2");
        // A selection over the first two picks both.
        let r = run_hint_range(text, 2..14).unwrap();
        assert_eq!(&text[r], "select 1;\nselect 2");
        // Empty editor: nothing.
        assert_eq!(run_hint_range("  \n", 0..0), None);
    }

    #[test]
    fn run_hint_cache_recomputes_on_change() {
        let mut h = RunHint::default();
        assert_eq!(h.get("select 1", 0..0), Some(0..8));
        assert_eq!(h.get("select 1", 0..0), Some(0..8));
        assert_eq!(h.get("select 1; select 22", 15..15), Some(10..19));
    }

    #[test]
    fn finds_open_table_tab_across_consoles() {
        let c0 = vec![
            ResultTab::default(),
            table_tab("dev", "public", "menu", false),
        ];
        let c1 = vec![table_tab("prod", "public", "menu", false)];
        let all = [c0.as_slice(), c1.as_slice()];
        assert_eq!(find_table_tab(all, "dev", "public", "menu"), Some((0, 1)));
        assert_eq!(find_table_tab(all, "prod", "public", "menu"), Some((1, 0)));
    }

    #[test]
    fn other_schema_source_or_console_query_is_not_a_match() {
        let c0 = vec![
            table_tab("dev", "shop", "menu", false),
            table_tab("dev", "public", "menu", true),
        ];
        let all = [c0.as_slice()];
        assert_eq!(find_table_tab(all, "dev", "public", "menu"), None);
        assert_eq!(find_table_tab(all, "qa", "shop", "menu"), None);
        assert_eq!(find_table_tab(all, "dev", "shop", "orders"), None);
    }
}
