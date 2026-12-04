//! The window: an IDE shell (see `shell.rs`) around the screens drawn here —
//! schema explorer, SQL consoles, result grids, history and output.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Range;

use egui::{Color32, CornerRadius, Key, Margin, Modifiers, RichText, Sense, TextStyle};
use egui_dock::DockState;
use egui_extras::{Column as TCol, TableBuilder};

use crate::db::{
    self, ColumnInfo, ConnectionInfo, DbHandle, Dml, Page, Request, Response, RunMode, TableInfo,
};
use crate::sql::{self, quote_ident};
use crate::{complete, ddl, export, plan};

use crate::ui::tokens::{FS_SMALL, S1, S2, S3};
use crate::ui::widgets as w;
use crate::ui::{CommandPalette, Palette, PaletteItem, Theme, ToastKind, Toasts, icon, pal};

mod grid;
mod shell;
use grid::{KeyMark, grid, plan_view, stats_panel};
use shell::{Settings, SideView, Tab};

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
        order: Option<(String, bool)>,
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
    }
}

struct Editing {
    row: usize,
    col: usize,
    buf: String,
    fresh: bool,
}

#[derive(Default)]
struct ResultTab {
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
    /// Where the statement sits in the console text (for results-in-editor).
    range: Option<Range<usize>>,
    /// Parsed `EXPLAIN (FORMAT JSON)` output, drawn as a tree instead of a grid.
    plan: Option<plan::Plan>,
    /// Hidden from the in-editor results list (the tab stays).
    inline_hidden: bool,
    /// Column statistics panel open.
    show_stats: bool,
}

impl ResultTab {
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
        (page.columns[last].name == "ctid").then_some(last)
    }

    fn editable(&self) -> bool {
        self.table().is_some() && self.pk.is_some() && self.page.is_some() && !self.running
    }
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
    name: String,
    db: DbHandle,
    connected: bool,
    editor: String,
    cursor: Option<Range<usize>>,
    completion: Option<complete::Completion>,
    completion_sel: usize,
    /// Editor text / caret of the previous frame, to notice typing.
    editor_prev: (usize, usize),
    in_tx: bool,
    tabs: Vec<ResultTab>,
    active_tab: usize,
    /// request id -> tab index
    pending: HashMap<u64, usize>,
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
            name,
            db: DbHandle::spawn(move || ctx.request_repaint()),
            connected: false,
            editor: text,
            cursor: None,
            completion: None,
            completion_sel: 0,
            editor_prev: (0, 0),
            in_tx: false,
            tabs: Vec::new(),
            active_tab: 0,
            pending: HashMap::new(),
            queue: VecDeque::new(),
            chain_id: None,
            chain_current: None,
            chain_error: None,
            ignore_errors: false,
        }
    }
}

/// One statement run from a console, kept in the history panel and on disk.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct HistoryEntry {
    when: String,
    console: String,
    sql: String,
}

/// Most recent statements kept (older ones fall off the file).
const HISTORY_LIMIT: usize = 500;

pub struct DataFastzApp {
    /// Connection used for introspection only; consoles have their own.
    schema_db: DbHandle,
    conn: ConnectionInfo,
    connected: Option<String>,
    connecting: bool,
    show_connect: bool,

    tables: Vec<TableInfo>,
    columns: HashMap<(String, String), Vec<ColumnInfo>>,
    explorer_filter: String,

    consoles: Vec<Console>,
    active: usize,
    next_console: usize,
    page_size: usize,
    tx_mode: TxMode,
    next_id: u64,

    history: Vec<HistoryEntry>,
    show_history: bool,
    history_filter: String,
    /// Statements waiting for `:name` values, and the remembered values.
    param_prompt: Option<Vec<sql::Statement>>,
    param_values: std::collections::BTreeMap<String, String>,
    /// Show each statement's result under the editor (notebook-like) as well.
    results_in_editor: bool,
    log: Vec<LogLine>,
    show_log: bool,
    autorun: bool,
    /// DATAFASTZ_SCREENSHOT=<path.png>: save a frame once results are in, then quit.
    screenshot_path: Option<String>,
    screenshot_requested: bool,
    /// DATAFASTZ_DEMO=stage|submit: stage a few edits on the first editable
    /// result (and submit them) — used for screenshots and smoke tests.
    demo: Option<String>,
    demo_state: u8,
    demo_force_complete: bool,

    // ---- V1 shell
    theme: Theme,
    /// Taken out while the dock is drawn (the tab viewer borrows the app).
    dock: Option<DockState<Tab>>,
    side: Option<SideView>,
    toasts: Toasts,
    palette: CommandPalette,
    logo: Option<egui::TextureHandle>,
    /// Save layout / settings to ~/.config/datafastz (off in demo runs).
    persist: bool,
    layout_saved: String,
    layout_checked_at: f64,
    settings_saved: Settings,
    /// Whether the console pane was last sized for results-in-editor.
    notebook_applied: bool,
}

impl DataFastzApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        crate::ui::fonts::install(&cc.egui_ctx);
        // Demo / screenshot runs never read or write the owner's saved state.
        let persist = std::env::var_os("DATAFASTZ_SCREENSHOT").is_none()
            && std::env::var_os("DATAFASTZ_DEMO").is_none();
        let settings = if persist {
            shell::load_settings()
        } else {
            Settings::default()
        };
        let theme = match std::env::var("DATAFASTZ_THEME").as_deref() {
            Ok("light") => Theme::Light,
            Ok("dark") => Theme::Dark,
            _ => settings.theme,
        };
        crate::ui::tokens::apply(&cc.egui_ctx, theme);
        let dock = persist
            .then(|| shell::load_layout(1))
            .flatten()
            .unwrap_or_else(|| shell::default_dock(1));
        let ctx = cc.egui_ctx.clone();
        let schema_db = DbHandle::spawn(move || ctx.request_repaint());
        let first = Console::new(
            1,
            "console".into(),
            cc.egui_ctx.clone(),
            std::env::var("DATAFASTZ_EDITOR")
                .map(|s| s + "\n")
                .unwrap_or_else(|_| "select * from menu\n".to_owned()),
        );
        // libpq-style PG* variables prefill the dialog; PGHOST also connects at once.
        let auto_connect = std::env::var_os("PGHOST").is_some();
        if auto_connect {
            schema_db.send(Request::Connect(ConnectionInfo::from_env()));
            first.db.send(Request::Connect(ConnectionInfo::from_env()));
        }
        Self {
            schema_db,
            conn: ConnectionInfo::from_env(),
            connected: None,
            connecting: false,
            show_connect: !auto_connect,
            tables: Vec::new(),
            columns: HashMap::new(),
            explorer_filter: String::new(),
            consoles: vec![first],
            active: 0,
            next_console: 2,
            page_size: db::DEFAULT_PAGE_SIZE,
            tx_mode: TxMode::Auto,
            next_id: 1,
            history: load_history(),
            show_history: false,
            history_filter: String::new(),
            param_prompt: None,
            param_values: std::collections::BTreeMap::new(),
            results_in_editor: false,
            log: Vec::new(),
            show_log: true,
            autorun: std::env::var_os("DATAFASTZ_AUTORUN").is_some(),
            screenshot_path: std::env::var("DATAFASTZ_SCREENSHOT").ok(),
            screenshot_requested: false,
            demo: std::env::var("DATAFASTZ_DEMO").ok(),
            demo_state: 0,
            demo_force_complete: false,
            theme,
            dock: Some(dock),
            side: settings.side,
            toasts: Toasts::default(),
            palette: CommandPalette::default(),
            logo: load_logo(&cc.egui_ctx),
            persist,
            layout_saved: String::new(),
            layout_checked_at: 0.0,
            settings_saved: settings,
            notebook_applied: false,
        }
    }

    fn new_console(&mut self, ctx: &egui::Context) {
        let name = format!("console_{}", self.next_console);
        self.next_console += 1;
        let c = Console::new(shell::new_uid(), name, ctx.clone(), String::new());
        if self.connected.is_some() {
            c.db.send(Request::Connect(self.conn.clone()));
        }
        self.consoles.push(c);
        self.active = self.consoles.len() - 1;
    }

    fn close_console(&mut self, i: usize) {
        if self.consoles.len() <= 1 {
            return;
        }
        self.consoles.remove(i);
        if self.active >= self.consoles.len() {
            self.active = self.consoles.len() - 1;
        }
    }

    fn connect_all(&mut self) {
        self.connecting = true;
        self.log(format!("connecting to {}…", self.conn.label()), false);
        self.schema_db.send(Request::Connect(self.conn.clone()));
        for c in &self.consoles {
            c.db.send(Request::Connect(self.conn.clone()));
        }
    }

    fn disconnect_all(&mut self) {
        self.schema_db.send(Request::Disconnect);
        for c in &self.consoles {
            c.db.send(Request::Disconnect);
        }
    }

    fn push_history(&mut self, sql_text: &str) {
        let e = HistoryEntry {
            when: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            console: self.consoles[self.active].name.clone(),
            sql: sql_text.to_owned(),
        };
        self.history.push(e);
        if self.history.len() > HISTORY_LIMIT {
            let drop = self.history.len() - HISTORY_LIMIT;
            self.history.drain(0..drop);
        }
        save_history(&self.history);
    }

    /// Scripted edits for DATAFASTZ_DEMO (see field docs).
    fn run_demo(&mut self, ctx: &egui::Context, tab: usize) {
        let Some(mode) = self.demo.clone() else {
            return;
        };
        // "ddl:<name>": open the DDL tab of a public table.
        if let Some(name) = mode.strip_prefix("ddl:") {
            if self.demo_state == 0 && !self.tables.is_empty() {
                self.open_ddl("public", name);
                self.demo_state = 3;
            }
            return;
        }
        // "history": a second console in its own transaction, history panel open,
        // a `:name` parameter prompt on screen.
        if mode == "history" {
            if self.demo_state == 0 && !self.tables.is_empty() {
                self.show_history = true;
                self.new_console(ctx);
                self.consoles[self.active].editor =
                    "select * from menu where price > :min_price order by price".into();
                self.run_statements(sql::split(&self.consoles[self.active].editor));
                self.param_values.insert("min_price".into(), "80".into());
                self.demo_state = 3;
            }
            return;
        }
        // "plan": explain analyze a join, screenshot the plan tab.
        if mode == "plan" {
            if self.demo_state == 0 && !self.tables.is_empty() {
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
            if self.demo_state == 0 && !self.tables.is_empty() {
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
            if self.demo_state == 0 && !self.tables.is_empty() {
                self.palette.open_with("men");
                self.demo_state = 1;
            } else if self.demo_state == 1 {
                self.demo_state = 3;
            }
            return;
        }
        // "complete": type `select m. from menu m` and open the popup after `m.`.
        if mode == "complete" {
            if self.demo_state == 0 && !self.tables.is_empty() {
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
        // "table:<name>": open the table from the explorer (OFFSET/LIMIT paging),
        // filter, sort, then jump to the last page.
        if let Some(name) = mode.strip_prefix("table:") {
            match self.demo_state {
                0 if !self.tables.is_empty() => {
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
                        *order = Some(("price".into(), false));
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
        insert_row(t, &self.columns);
        let new_row = t.page.as_ref().map(|p| p.rows.len()).unwrap_or(0);
        if let Some(c) = name {
            set_cell(t, new_row, c, Some("ทดสอบ R2".into()));
        }
        if let Some(c) = price {
            set_cell(t, new_row, c, Some("12.5".into()));
        }
        t.selected = Some((0, price.unwrap_or(0)));
        let preview = match build_dml(t, &self.columns) {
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
            self.submit(tab);
            self.demo_state = 2;
        }
    }

    fn log(&mut self, text: impl Into<String>, is_error: bool) {
        let when = chrono::Local::now().format("%H:%M:%S").to_string();
        let text = text.into();
        if is_error {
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
        while let Some(r) = self.schema_db.try_recv() {
            match r {
                Response::Connected(label) => {
                    self.connecting = false;
                    self.show_connect = false;
                    self.log(format!("connected to {label}"), false);
                    self.connected = Some(label);
                    self.schema_db.send(Request::LoadSchema);
                }
                Response::ConnectError(e) => {
                    self.connecting = false;
                    self.log(format!("connect failed: {e}"), true);
                }
                Response::Disconnected => {
                    self.connected = None;
                    self.tables.clear();
                    self.columns.clear();
                    self.log("disconnected", false);
                }
                Response::Schema(t) => {
                    let cols: usize = t.iter().map(|t| t.columns.len()).sum();
                    self.log(
                        format!("{} tables/views, {cols} columns introspected", t.len()),
                        false,
                    );
                    self.columns = t
                        .iter()
                        .map(|t| ((t.schema.clone(), t.name.clone()), t.columns.clone()))
                        .collect();
                    self.tables = t;
                }
                Response::Error { message, .. } => self.log(message, true),
                _ => {}
            }
        }
        for ci in 0..self.consoles.len() {
            while let Some(r) = self.consoles[ci].db.try_recv() {
                self.handle_console_response(ci, r);
            }
        }
    }

    fn handle_console_response(&mut self, ci: usize, r: Response) {
        let name = self.consoles[ci].name.clone();
        match r {
            Response::Connected(_) => {
                self.consoles[ci].connected = true;
                // DATAFASTZ_AUTORUN=1 runs the first console once after it connects
                // (handy for demos and screenshots).
                if ci == 0 && std::mem::take(&mut self.autorun) {
                    self.active = 0;
                    self.execute_at_caret();
                }
            }
            Response::ConnectError(e) => {
                self.log(format!("{name}: connect failed: {e}"), true);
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
            } => {
                if let Some(tab) = self.consoles[ci].pending.remove(&id) {
                    let shown = page.rows.len();
                    let from = page.offset + 1;
                    self.log(
                        format!("{shown} rows retrieved starting from {from} in {elapsed_ms} ms"),
                        false,
                    );
                    if let Some(t) = self.consoles[ci].tabs.get_mut(tab) {
                        // EXPLAIN (FORMAT JSON) comes back as one QUERY PLAN cell.
                        if page.columns.len() == 1
                            && page.columns[0].name == "QUERY PLAN"
                            && page.rows.len() == 1
                            && let Some(Some(json)) = page.rows[0].first()
                            && let Some(p) = plan::parse(json)
                        {
                            t.plan = Some(p);
                            // "explain (…) select …" → "plan: select …"
                            let inner = t
                                .sql
                                .split_once(')')
                                .map(|(_, rest)| rest.trim())
                                .unwrap_or(&t.sql);
                            t.title = format!("plan: {}", tab_title(inner));
                        }
                        t.page = Some(page);
                        t.error = None;
                        t.affected = None;
                        t.elapsed_ms = elapsed_ms;
                        t.running = false;
                        t.editing = None;
                        if std::mem::take(&mut t.clear_on_load) {
                            t.pending.clear();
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
                self.log(format!("{name}: {note}"), false);
            }
            Response::Error {
                id,
                message,
                elapsed_ms,
            } => {
                self.log(message.clone(), true);
                if let Some(t) = id
                    .and_then(|id| self.consoles[ci].pending.remove(&id))
                    .and_then(|tab| self.consoles[ci].tabs.get_mut(tab))
                {
                    t.error = Some(message.clone());
                    t.elapsed_ms = elapsed_ms;
                    t.running = false;
                }
                if let Some(id) = id {
                    self.chain_done(ci, id, Some(message));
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

    fn resolve_schema(&self, schema: Option<String>, name: &str) -> String {
        if let Some(s) = schema {
            return s;
        }
        let candidates: Vec<&TableInfo> = self.tables.iter().filter(|t| t.name == name).collect();
        candidates
            .iter()
            .find(|t| t.schema == "public")
            .or(candidates.first())
            .map(|t| t.schema.clone())
            .unwrap_or_else(|| "public".to_owned())
    }

    fn run_statements(&mut self, statements: Vec<sql::Statement>) {
        if self.connected.is_none() {
            self.log("not connected — open Connect first", true);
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
                schema: self.resolve_schema(schema, &name),
                name,
                from_console: true,
                order: None,
                filter: String::new(),
            },
            None => Source::Console,
        };
        self.consoles[ci].tabs.push(ResultTab {
            uid: shell::new_uid(),
            title,
            sql: st.text.clone(),
            running: true,
            source,
            range: Some(st.range.clone()),
            ..Default::default()
        });
        let tab = self.consoles[ci].tabs.len() - 1;
        self.consoles[ci].active_tab = tab;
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
        self.push_history(&st.text);
        self.consoles[ci].chain_current = Some(st.clone());
        self.consoles[ci].db.send(Request::Run {
            id,
            sql: st.text,
            offset: 0,
            page_size: self.page_size,
            mode: RunMode::Console,
        });
    }

    /// A chained request finished (ok or not): move on, or hold for the prompt.
    fn chain_done(&mut self, ci: usize, id: u64, error: Option<String>) {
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

    /// `EXPLAIN (FORMAT JSON[, ANALYZE])` for the statement at the caret.
    fn explain_at_caret(&mut self, analyze: bool) {
        let c = &self.consoles[self.active];
        let caret = c.cursor.as_ref().map(|r| r.end).unwrap_or(c.editor.len());
        let selection = c.cursor.clone().filter(|r| r.start != r.end);
        let statements = sql::select_to_run(&c.editor, caret, selection);
        let Some(st) = statements.into_iter().next() else {
            self.log("nothing to explain", true);
            return;
        };
        let opts = if analyze {
            "analyze, buffers, format json"
        } else {
            "format json"
        };
        let wrapped = sql::Statement {
            range: st.range,
            text: format!("explain ({opts}) {}", st.text),
        };
        self.run_statements(vec![wrapped]);
    }

    /// Open a table from the explorer: `select t.* from s.t t … offset limit`.
    fn open_table(&mut self, schema: String, name: String) {
        if self.connected.is_none() {
            return;
        }
        self.consoles[self.active].tabs.push(ResultTab {
            uid: shell::new_uid(),
            title: name.clone(),
            running: true,
            source: Source::Table {
                schema,
                name,
                from_console: false,
                order: None,
                filter: String::new(),
            },
            ..Default::default()
        });
        let tab = self.consoles[self.active].tabs.len() - 1;
        self.consoles[self.active].active_tab = tab;
        self.reload_page(tab, 0);
    }

    /// Load `offset` of a tab; `None` means the last page.
    fn load(&mut self, tab: usize, offset: Option<usize>) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        let page_size = self.page_size;
        let (sql_text, mode) = match &t.source {
            Source::Table {
                schema,
                name,
                from_console: false,
                order,
                filter,
            } => {
                let no_pk = t.pk.as_ref().is_some_and(|pk| pk.is_empty());
                let mut s = format!(
                    "select t.*{} from {}.{} t",
                    if no_pk { ", t.ctid" } else { "" },
                    quote_ident(schema),
                    quote_ident(name)
                );
                if !filter.trim().is_empty() {
                    s.push_str(" where ");
                    s.push_str(filter.trim());
                }
                if let Some((col, asc)) = order {
                    s.push_str(&format!(
                        " order by {} {}",
                        quote_ident(col),
                        if *asc { "asc" } else { "desc" }
                    ));
                }
                match offset {
                    Some(o) => (
                        format!("{s} offset {o} limit {}", page_size + 1),
                        RunMode::Table,
                    ),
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
        let id = self.new_request(tab);
        let t = &mut self.consoles[self.active].tabs[tab];
        t.running = true;
        t.sql = sql_text.clone();
        t.editing = None;
        self.consoles[self.active].db.send(Request::Run {
            id,
            sql: sql_text,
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
        match self.columns.get(&key) {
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
        let Some(t) = self
            .tables
            .iter()
            .find(|t| t.schema == schema && t.name == name)
        else {
            return;
        };
        let text = ddl::generate(t);
        self.consoles[self.active].tabs.push(ResultTab {
            uid: shell::new_uid(),
            title: format!("DDL {name}"),
            ddl: Some(text),
            ..Default::default()
        });
        self.consoles[self.active].active_tab = self.consoles[self.active].tabs.len() - 1;
    }

    fn submit(&mut self, tab: usize) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        if t.pending.is_empty() {
            self.log("nothing to submit", true);
            return;
        }
        match build_dml(t, &self.columns) {
            Ok(statements) => {
                let commit = self.tx_mode == TxMode::Auto;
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
                    text: sql::bind_parameters(&st.text, &self.param_values),
                    range: st.range,
                })
                .collect();
            self.run_bound(bound);
        }
    }

    fn history_panel(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let mut clear = false;
        let count = self.history.len();
        w::panel_header(ui, "Query history", |ui| {
            if w::icon_button(ui, icon::BROOM, "forget everything").clicked() {
                clear = true;
            }
            w::badge(ui, &with_commas(count), p.text_dim, p.surface2);
        });
        if clear {
            self.history.clear();
            save_history(&self.history);
        }
        search_box(ui, &mut self.history_filter, "Filter history…");
        ui.add_space(S1);
        let filter = self.history_filter.to_ascii_lowercase();
        let mut paste: Option<String> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for e in self.history.iter().rev() {
                    if !filter.is_empty() && !e.sql.to_ascii_lowercase().contains(&filter) {
                        continue;
                    }
                    let first = e
                        .sql
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(60)
                        .collect::<String>();
                    let r = egui::Frame::new()
                        .inner_margin(Margin::symmetric(S2 as i8, 3))
                        .corner_radius(CornerRadius::same(crate::ui::tokens::RADIUS))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.add(
                                egui::Label::new(RichText::new(first).monospace().color(p.text))
                                    .truncate(),
                            );
                            ui.label(
                                RichText::new(format!("{}  ·  {}", e.when, e.console))
                                    .size(FS_SMALL)
                                    .color(p.text_faint),
                            );
                        })
                        .response
                        .interact(Sense::click());
                    if r.hovered() {
                        ui.painter().rect_filled(
                            r.rect,
                            crate::ui::tokens::RADIUS,
                            p.row_selected.gamma_multiply(0.6),
                        );
                    }
                    let r = r
                        .on_hover_text(format!(
                            "{}  {}\n\n{}\n\nclick: paste into the console",
                            e.when, e.console, e.sql
                        ))
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if r.clicked() {
                        paste = Some(e.sql.clone());
                    }
                }
                if self.history.is_empty() {
                    ui.add_space(S3);
                    ui.label(RichText::new("Statements you run show up here.").color(p.text_faint));
                }
            });
        if let Some(sql_text) = paste {
            let c = &mut self.consoles[self.active];
            if !c.editor.ends_with('\n') && !c.editor.is_empty() {
                c.editor.push('\n');
            }
            let at = c.editor.len();
            c.editor.push_str(&sql_text);
            c.editor.push('\n');
            c.cursor = Some(at..at);
        }
    }

    fn connect_window(&mut self, ctx: &egui::Context) {
        if !self.show_connect {
            return;
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        let mut open = self.show_connect;
        let mut connect_now = false;
        egui::Window::new(format!("{}  Connect to PostgreSQL", icon::DATABASE))
            .fade_in(false)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                egui::Grid::new("conn")
                    .num_columns(2)
                    .spacing([S3, S2])
                    .show(ui, |ui| {
                        let label = |ui: &mut egui::Ui, t: &str| {
                            ui.label(RichText::new(t).color(p.text_dim));
                        };
                        label(ui, "Host");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.conn.host).desired_width(240.0),
                        );
                        ui.end_row();
                        label(ui, "Port");
                        let mut port = self.conn.port.to_string();
                        if ui
                            .add(egui::TextEdit::singleline(&mut port).desired_width(240.0))
                            .changed()
                            && let Ok(p) = port.parse()
                        {
                            self.conn.port = p;
                        }
                        ui.end_row();
                        label(ui, "User");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.conn.user).desired_width(240.0),
                        );
                        ui.end_row();
                        label(ui, "Password");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.conn.password)
                                .password(true)
                                .desired_width(240.0),
                        );
                        ui.end_row();
                        label(ui, "Database");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.conn.database)
                                .desired_width(240.0),
                        );
                        ui.end_row();
                    });
                ui.add_space(S3);
                ui.horizontal(|ui| {
                    if w::primary_button(ui, !self.connecting, icon::PLUGS_CONNECTED, "Connect")
                        .clicked()
                        && !self.connecting
                    {
                        connect_now = true;
                    }
                    if self.connecting {
                        ui.spinner();
                        ui.label(RichText::new("connecting…").color(p.text_dim));
                    }
                });
            });
        self.show_connect = open;
        if connect_now {
            self.connect_all();
        }
    }

    fn schema_tree(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let mut reload = false;
        let connected = self.connected.is_some();
        w::panel_header(ui, "Explorer", |ui| {
            if w::icon_button_enabled(ui, connected, icon::ARROWS_CLOCKWISE, "re-read the schema")
                .clicked()
            {
                reload = true;
            }
            if !self.tables.is_empty() {
                w::badge(ui, &self.tables.len().to_string(), p.text_dim, p.surface2);
            }
        });
        if reload {
            self.schema_db.send(Request::LoadSchema);
        }
        search_box(ui, &mut self.explorer_filter, "Filter tables…");
        ui.add_space(S1);
        if self.tables.is_empty() {
            if connected {
                w::empty_state(
                    ui,
                    icon::TABLE,
                    "No tables",
                    "This database has no tables yet.",
                    &[],
                );
            } else {
                w::empty_state(
                    ui,
                    icon::PLUGS,
                    "Not connected",
                    "Connect to browse schemas and tables.",
                    &[],
                );
                ui.vertical_centered(|ui| {
                    if w::primary_button(ui, true, icon::PLUGS_CONNECTED, "Connect…").clicked() {
                        self.show_connect = true;
                    }
                });
            }
            return;
        }
        let filter = self.explorer_filter.trim().to_ascii_lowercase();
        let mut by_schema: BTreeMap<&str, Vec<&TableInfo>> = BTreeMap::new();
        for t in &self.tables {
            if filter.is_empty() || t.name.to_ascii_lowercase().contains(&filter) {
                by_schema.entry(t.schema.as_str()).or_default().push(t);
            }
        }
        let mut open_table: Option<(String, String)> = None;
        let mut show_ddl: Option<(String, String)> = None;
        let mut paste: Option<String> = None;
        let dim = |t: String| RichText::new(t).size(FS_SMALL).color(p.text_faint);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (schema, tables) in by_schema {
                    egui::CollapsingHeader::new(
                        RichText::new(format!("{}  {schema}", icon::FOLDER_SIMPLE))
                            .family(crate::ui::tokens::semibold()),
                    )
                    .id_salt(("schema", schema))
                    .default_open(schema == "public" || !filter.is_empty())
                    .show(ui, |ui| {
                        for t in tables {
                            let key = (t.schema.clone(), t.name.clone());
                            let fks = grid::fk_columns(t);
                            let glyph = shell::table_icon(&t.kind);
                            let header = egui::CollapsingHeader::new(
                                RichText::new(format!("{glyph}  {}", t.name)).color(p.text),
                            )
                            .id_salt(&key)
                            .show(ui, |ui| {
                                egui::CollapsingHeader::new(
                                    RichText::new(format!("columns  {}", t.columns.len()))
                                        .color(p.text_dim),
                                )
                                .id_salt((&key, "cols"))
                                .default_open(true)
                                .show(ui, |ui| {
                                    for c in &t.columns {
                                        let fk = fks.contains(&c.name);
                                        let r = ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = S1 + 2.0;
                                            let (g, col) = if c.is_pk {
                                                (icon::KEY, p.yolk_text)
                                            } else if fk {
                                                (icon::LINK, p.accent_text)
                                            } else {
                                                (icon::COLUMNS, p.text_faint)
                                            };
                                            ui.label(RichText::new(g).color(col));
                                            ui.label(RichText::new(&c.name).color(p.text));
                                            let null = if c.nullable { "" } else { " not null" };
                                            ui.label(dim(format!("{}{null}", c.data_type)));
                                        });
                                        let mut tip = String::new();
                                        if let Some(d) = &c.default {
                                            tip.push_str(&format!("default {d}\n"));
                                        }
                                        if let Some(cm) = &c.comment {
                                            tip.push_str(cm);
                                        }
                                        if !tip.is_empty() {
                                            r.response.on_hover_text(tip);
                                        }
                                    }
                                });
                                if !t.constraints.is_empty() {
                                    egui::CollapsingHeader::new(
                                        RichText::new(format!("keys  {}", t.constraints.len()))
                                            .color(p.text_dim),
                                    )
                                    .id_salt((&key, "keys"))
                                    .show(ui, |ui| {
                                        for k in &t.constraints {
                                            let (g, kind) = match k.kind.as_str() {
                                                "p" => (icon::KEY, "PK"),
                                                "f" => (icon::LINK, "FK"),
                                                "u" => (icon::FINGERPRINT, "UQ"),
                                                "c" => (icon::CHECK_SQUARE, "CK"),
                                                _ => (icon::DOT_OUTLINE, ""),
                                            };
                                            ui.horizontal(|ui| {
                                                ui.label(RichText::new(g).color(p.text_dim));
                                                ui.label(&k.name);
                                                ui.label(dim(kind.to_owned()));
                                            })
                                            .response
                                            .on_hover_text(&k.definition);
                                        }
                                    });
                                }
                                if !t.indexes.is_empty() {
                                    egui::CollapsingHeader::new(
                                        RichText::new(format!("indexes  {}", t.indexes.len()))
                                            .color(p.text_dim),
                                    )
                                    .id_salt((&key, "idx"))
                                    .show(ui, |ui| {
                                        for i in &t.indexes {
                                            let kind = if i.primary {
                                                "primary"
                                            } else if i.unique {
                                                "unique"
                                            } else {
                                                ""
                                            };
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(icon::LIST_MAGNIFYING_GLASS)
                                                        .color(p.text_dim),
                                                );
                                                ui.label(&i.name);
                                                ui.label(dim(kind.to_owned()));
                                            })
                                            .response
                                            .on_hover_text(&i.definition);
                                        }
                                    });
                                }
                            });
                            let hr = header.header_response;
                            if hr.double_clicked() {
                                open_table = Some(key.clone());
                            }
                            let hr = hr.on_hover_text(match &t.comment {
                                Some(c) => format!("{c}\ndouble-click: open · right-click: more"),
                                None => "double-click: open · right-click: more".to_owned(),
                            });
                            hr.context_menu(|ui| {
                                if ui.button(format!("{}  Open table", icon::TABLE)).clicked() {
                                    open_table = Some(key.clone());
                                    ui.close();
                                }
                                if ui.button(format!("{}  Show DDL", icon::CODE)).clicked() {
                                    show_ddl = Some(key.clone());
                                    ui.close();
                                }
                                if ui
                                    .button(format!(
                                        "{}  Paste name into console",
                                        icon::CLIPBOARD_TEXT
                                    ))
                                    .clicked()
                                {
                                    paste = Some(format!(
                                        "{}.{}",
                                        quote_ident(&key.0),
                                        quote_ident(&key.1)
                                    ));
                                    ui.close();
                                }
                            });
                        }
                    });
                }
            });
        if let Some((schema, table)) = open_table {
            self.open_table(schema, table);
        }
        if let Some((schema, table)) = show_ddl {
            self.open_ddl(&schema, &table);
        }
        if let Some(name) = paste {
            let at = self.consoles[self.active]
                .cursor
                .as_ref()
                .map(|r| r.end)
                .unwrap_or(self.consoles[self.active].editor.len());
            let at = at.min(self.consoles[self.active].editor.len());
            self.consoles[self.active].editor.insert_str(at, &name);
        }
    }

    /// One console tab: small toolbar, the editor (with line numbers and the
    /// completion popup), the chain error prompt and results-in-editor.
    /// Returns true while its editor has keyboard focus.
    fn console_view(&mut self, ui: &mut egui::Ui) -> bool {
        let p = pal(ui);
        let uid = self.consoles[self.active].uid;
        let mut add = false;
        egui::Frame::new()
            .fill(p.bg)
            .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_width(ui.available_width());
                    if w::icon_button(
                        ui,
                        icon::PLUS,
                        "New console (⌘T): its own connection and transaction",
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
                    w::vsep(ui);
                    let c = &self.consoles[self.active];
                    let (fg, bg, text) = if c.connected {
                        (p.success, p.row_inserted, "session")
                    } else {
                        (p.text_faint, p.surface2, "no session")
                    };
                    w::chip(ui, Some(icon::PLUG), text, fg, bg)
                        .on_hover_text("each console has its own connection");
                    if c.in_tx {
                        w::chip(
                            ui,
                            Some(icon::CIRCLE_HALF),
                            "in transaction",
                            p.yolk_text,
                            p.cell_modified,
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let hint = |ui: &mut egui::Ui, k: &str, what: &str| {
                            ui.label(RichText::new(what).size(FS_SMALL).color(p.text_faint));
                            w::key_hint(ui, k);
                            ui.add_space(S1);
                        };
                        hint(ui, ":name", "parameter");
                        hint(ui, "⌃Space", "complete");
                        hint(ui, "⌘↵", "run");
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
        let editor_id = egui::Id::unique(("console_editor", uid));

        // Keys for the completion popup are consumed before the editor sees them.
        let mut accept: Option<usize> = None;
        let mut forced = false;
        if self.consoles[self.active].completion.is_some() {
            let n = self.consoles[self.active]
                .completion
                .as_ref()
                .map(|c| c.items.len())
                .unwrap_or(0);
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    self.consoles[self.active].completion_sel =
                        (self.consoles[self.active].completion_sel + 1) % n.max(1);
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    self.consoles[self.active].completion_sel =
                        (self.consoles[self.active].completion_sel + n.max(1) - 1) % n.max(1);
                }
                if i.consume_key(Modifiers::NONE, Key::Tab)
                    || i.consume_key(Modifiers::NONE, Key::Enter)
                {
                    accept = Some(self.consoles[self.active].completion_sel);
                }
                if i.consume_key(Modifiers::NONE, Key::Escape) {
                    self.consoles[self.active].completion = None;
                }
            });
        }
        let focused_now = ui.memory(|m| m.has_focus(editor_id));
        if focused_now && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Space)) {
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
        if let Some(sel) = accept
            && let Some(c) = self.consoles[self.active].completion.take()
            && let Some(item) = c.items.get(sel)
        {
            self.accept_completion(ui.ctx(), editor_id, c.word_start, &item.label.clone());
        }

        // Editor height: all of the tab, minus the chain prompt; a third of it
        // when results are shown underneath.
        let reserve = if self.consoles[self.active].chain_error.is_some() {
            110.0
        } else {
            0.0
        };
        let avail = ui.available_height();
        let editor_h = if self.results_in_editor {
            // Fit the text (plus a spare line), at most a third of the pane.
            let lines = self.consoles[self.active].editor.lines().count().max(1) + 1;
            let line_h = ui.text_style_height(&TextStyle::Monospace) + 1.0;
            (lines as f32 * line_h + 2.0 * S2).clamp(70.0, (avail * 0.34).max(70.0))
        } else {
            (avail - reserve).max(80.0)
        };
        let font = TextStyle::Monospace.resolve(ui.style());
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
                // Line numbers in the gutter (one per logical line).
                let painter = ui.painter();
                let mut line = 1usize;
                let mut start_of_line = true;
                let num_font = egui::FontId::monospace(crate::ui::tokens::FS_SMALL);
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
        let has_focus = output.response.has_focus();
        let wants_run = has_focus
            && ui.input_mut(|i| {
                i.consume_key(Modifiers::COMMAND, Key::Enter)
                    || i.consume_key(Modifiers::CTRL, Key::Enter)
            });
        if wants_run {
            self.consoles[self.active].completion = None;
            self.execute_at_caret();
        }

        egui::Frame::new()
            .inner_margin(Margin::symmetric(S2 as i8, 0))
            .show(ui, |ui| {
                self.chain_error_panel(ui);
                if self.results_in_editor {
                    self.inline_results(ui);
                }
            });

        // Recompute candidates when the user typed (text or caret changed).
        let caret = self.consoles[self.active]
            .cursor
            .as_ref()
            .map(|r| r.end)
            .unwrap_or(self.consoles[self.active].editor.len());
        let now = (self.consoles[self.active].editor.len(), caret);
        let typed = output.response.changed();
        // A focus request lands next frame; the demo's forced popup counts as focused.
        if (has_focus || demo_forced) && (typed || forced) {
            let bytes = self.consoles[self.active].editor.as_bytes();
            let in_word = caret > 0
                && (bytes[caret - 1].is_ascii_alphanumeric()
                    || matches!(bytes[caret - 1], b'_' | b'.'));
            self.consoles[self.active].completion = if in_word || forced {
                complete::complete(
                    &self.consoles[self.active].editor,
                    caret,
                    &self.tables,
                    forced,
                )
            } else {
                None
            };
            self.consoles[self.active].completion_sel = 0;
        } else if now != self.consoles[self.active].editor_prev && !typed {
            // Caret moved without typing (click / arrows): close the popup.
            if self.consoles[self.active].editor_prev.0 == now.0 {
                self.consoles[self.active].completion = None;
            }
        }
        if !has_focus && !demo_forced && accept.is_none() {
            self.consoles[self.active].completion = None;
        }
        self.consoles[self.active].editor_prev = now;

        // The popup itself.
        let mut click_accept: Option<usize> = None;
        if let (Some(c), Some(rect)) = (&self.consoles[self.active].completion, caret_rect) {
            let pos = egui::pos2(rect.left(), rect.bottom() + 2.0);
            egui::Area::new(editor_id.with("completion"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style())
                        .inner_margin(Margin::same(S1 as i8))
                        .show(ui, |ui| {
                            ui.set_width(340.0);
                            ui.spacing_mut().item_spacing.y = 1.0;
                            for (i, item) in c.items.iter().enumerate() {
                                let (g, col) = match item.kind {
                                    complete::Kind::Column => (icon::COLUMNS, p.accent_text),
                                    complete::Kind::Table => (icon::TABLE, p.yolk_text),
                                    complete::Kind::Schema => (icon::FOLDER_SIMPLE, p.text_dim),
                                    complete::Kind::Keyword => (icon::TEXT_AA, p.syn_keyword),
                                };
                                let sel = i == self.consoles[self.active].completion_sel;
                                let r = egui::Frame::new()
                                    .fill(if sel {
                                        p.row_selected
                                    } else {
                                        Color32::TRANSPARENT
                                    })
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::symmetric(S1 as i8 + 2, 2))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.set_width(ui.available_width());
                                            ui.label(RichText::new(g).color(col));
                                            ui.label(RichText::new(&item.label).monospace());
                                            if !item.detail.is_empty() {
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.label(
                                                            RichText::new(&item.detail)
                                                                .size(FS_SMALL)
                                                                .color(p.text_faint),
                                                        );
                                                    },
                                                );
                                            }
                                        });
                                    })
                                    .response
                                    .interact(Sense::click());
                                if r.clicked() {
                                    click_accept = Some(i);
                                }
                            }
                        });
                });
        }
        if let Some(i) = click_accept {
            self.consoles[self.active].completion_sel = i;
            if let Some(c) = self.consoles[self.active].completion.take()
                && let Some(item) = c.items.get(i)
            {
                self.accept_completion(ui.ctx(), editor_id, c.word_start, &item.label.clone());
                ui.ctx().memory_mut(|m| m.request_focus(editor_id));
            }
        }
        has_focus
    }

    /// Replace the word being typed with `label` and move both carets after it.
    fn accept_completion(
        &mut self,
        ctx: &egui::Context,
        editor_id: egui::Id,
        word_start: usize,
        label: &str,
    ) {
        let c = &mut self.consoles[self.active];
        let caret = c
            .cursor
            .as_ref()
            .map(|r| r.end)
            .unwrap_or(c.editor.len())
            .min(c.editor.len());
        let start = word_start.min(caret);
        c.editor.replace_range(start..caret, label);
        let new_caret = start + label.len();
        c.cursor = Some(new_caret..new_caret);
        if let Some(mut state) = egui::text_edit::TextEditState::load(ctx, editor_id) {
            let chars = c.editor[..new_caret].chars().count();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(chars),
                )));
            state.store(ctx, editor_id);
        }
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
                        egui::ScrollArea::both()
                            .id_salt(("inline_grid", i))
                            .max_height(row_h * 9.0)
                            .show(ui, |ui| {
                                let _ = grid(ui, t, false, hidden, &[]);
                            });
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
            .tables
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

        enum Nav {
            Offset(usize),
            Last,
        }
        let mut nav: Option<Nav> = None;
        let mut submit = false;
        let mut want_preview = false;
        let mut blocked_msg: Option<String> = None;
        let mut export_file: Option<(&str, String)> = None;
        let mut copied: Option<&str> = None;

        if let Some(text) = self.consoles[self.active].tabs[active].ddl.clone() {
            let mut paste = false;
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
                        ui.label(
                            RichText::new(
                                "generated from the catalog (pg_class / pg_attribute / pg_constraint / pg_index)",
                            )
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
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
        if self.consoles[self.active].tabs[active].plan.is_some() {
            let t = &mut self.consoles[self.active].tabs[active];
            egui::Frame::new()
                .inner_margin(Margin::same(S2 as i8))
                .show(ui, |ui| plan_view(ui, t, false));
            return;
        }
        {
            let t = &mut self.consoles[self.active].tabs[active];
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
                let page = t.page.as_ref().expect("checked");
                let shown = page.rows.len();
                let first = if shown == 0 { 0 } else { page.offset + 1 };
                let last = page.offset + shown;
                let is_first = page.offset == 0;
                let is_last = page.precise && last >= page.total;
                let (prev_offset, total_text) = (
                    page.offset.saturating_sub(page.page_size),
                    if page.precise {
                        format!("of {}", with_commas(page.total))
                    } else {
                        format!(
                            "of {}+",
                            with_commas(page.total.saturating_sub(1).max(last))
                        )
                    },
                );
                let elapsed = t.elapsed_ms;
                let cur_offset = page.offset;
                let is_explorer_table = matches!(
                    t.source,
                    Source::Table {
                        from_console: false,
                        ..
                    }
                );
                let mut stats_open = t.show_stats;
                // Cloned so the toolbar closure does not hold the tab borrow.
                let page_for_export = page.clone();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = S2 - 2.0;
                    // Navigation.
                    w::toolbar_group(ui, |ui| {
                        if w::icon_button_enabled(
                            ui,
                            !is_first,
                            icon::CARET_DOUBLE_LEFT,
                            "first page",
                        )
                        .clicked()
                        {
                            nav = Some(Nav::Offset(0));
                        }
                        if w::icon_button_enabled(ui, !is_first, icon::CARET_LEFT, "previous page")
                            .clicked()
                        {
                            nav = Some(Nav::Offset(prev_offset));
                        }
                        let range_text = if is_first && is_last {
                            format!("{shown} rows")
                        } else {
                            format!("{}–{} {total_text}", with_commas(first), with_commas(last))
                        };
                        ui.add_space(S1);
                        ui.label(RichText::new(range_text).monospace().color(p.text));
                        ui.add_space(S1);
                        if w::icon_button_enabled(ui, !is_last, icon::CARET_RIGHT, "next page")
                            .clicked()
                        {
                            nav = Some(Nav::Offset(last));
                        }
                        if w::icon_button_enabled(
                            ui,
                            !is_last,
                            icon::CARET_DOUBLE_RIGHT,
                            "last page",
                        )
                        .clicked()
                        {
                            nav = Some(Nav::Last);
                        }
                    });
                    // Data.
                    w::toolbar_group(ui, |ui| {
                        if w::icon_button(ui, icon::ARROWS_CLOCKWISE, "reload page (F5)").clicked()
                        {
                            nav = Some(Nav::Offset(cur_offset));
                        }
                    });
                    if is_explorer_table && let Source::Table { filter, .. } = &mut t.source {
                        let active_filter = !filter.trim().is_empty();
                        egui::Frame::new()
                            .fill(p.bg)
                            .stroke(egui::Stroke::new(
                                1.0,
                                if active_filter {
                                    p.accent_text
                                } else {
                                    p.border
                                },
                            ))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::symmetric(S2 as i8, 0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = S1;
                                    ui.label(RichText::new(icon::FUNNEL).color(if active_filter {
                                        p.accent_text
                                    } else {
                                        p.text_faint
                                    }));
                                    ui.label(
                                        RichText::new("where").monospace().color(p.text_faint),
                                    );
                                    // Leave room for the edit / view groups on narrow tabs.
                                    let width = (ui.available_width() - 430.0).clamp(110.0, 260.0);
                                    let r = ui.add(
                                        w::bare_input(
                                            filter,
                                            "price > 50 and calories is null",
                                            width,
                                        )
                                        .font(TextStyle::Monospace)
                                        .align(egui::Align2::LEFT_CENTER)
                                        .min_size(egui::vec2(0.0, 22.0)),
                                    );
                                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                        nav = Some(Nav::Offset(0));
                                    }
                                });
                            })
                            .response
                            .on_hover_text("filter: a WHERE clause, Enter applies");
                    }
                    // Edit.
                    if editable {
                        w::vsep(ui);
                        w::toolbar_group(ui, |ui| {
                            if w::icon_button(ui, icon::PLUS, "add a row (prefilled with defaults)")
                                .clicked()
                            {
                                insert_row(t, &self.columns);
                            }
                            let sel_row = t.selected.map(|(r, _)| r);
                            if w::icon_button_enabled(
                                ui,
                                sel_row.is_some(),
                                icon::MINUS,
                                "delete the selected row",
                            )
                            .clicked()
                                && let Some(r) = sel_row
                            {
                                delete_row(t, r);
                            }
                            if w::icon_button_enabled(
                                ui,
                                has_pending,
                                icon::ARROW_COUNTER_CLOCKWISE,
                                "revert all staged changes",
                            )
                            .clicked()
                            {
                                t.pending.clear();
                                t.editing = None;
                                t.preview = None;
                                t.error = None;
                            }
                            if w::icon_button_enabled(
                                ui,
                                has_pending,
                                icon::EYE,
                                "preview the DML that Submit will send",
                            )
                            .clicked()
                            {
                                want_preview = true;
                            }
                        });
                        if w::primary_button(ui, has_pending, icon::CHECK, "Submit")
                            .on_hover_text(if has_pending {
                                "send the staged changes in one transaction (⌘↵ in the grid)"
                            } else {
                                "nothing staged yet — double-click a cell to edit"
                            })
                            .clicked()
                            && has_pending
                        {
                            submit = true;
                        }
                        if has_pending {
                            let n = t.pending.count();
                            w::badge(
                                ui,
                                &format!("{n} change{}", if n == 1 { "" } else { "s" }),
                                p.yolk_text,
                                p.cell_modified,
                            );
                        }
                    }
                    // View.
                    w::vsep(ui);
                    w::toolbar_group(ui, |ui| {
                        w::icon_toggle(
                            ui,
                            &mut stats_open,
                            icon::CHART_BAR,
                            "column statistics of the selected column over this page",
                        );
                        ui.menu_button(w::icon_text(icon::EXPORT), |ui| {
                            ui.label(
                                RichText::new("current page")
                                    .size(FS_SMALL)
                                    .color(p.text_faint),
                            );
                            if ui.button(format!("{}  Copy as CSV", icon::COPY)).clicked() {
                                ui.ctx().copy_text(export::csv(&page_for_export));
                                copied = Some("CSV copied");
                                ui.close();
                            }
                            if ui.button(format!("{}  Copy as JSON", icon::COPY)).clicked() {
                                ui.ctx().copy_text(export::json(&page_for_export));
                                copied = Some("JSON copied");
                                ui.close();
                            }
                            ui.separator();
                            if ui
                                .button(format!("{}  Save CSV to Downloads", icon::DOWNLOAD_SIMPLE))
                                .clicked()
                            {
                                export_file = Some(("csv", export::csv(&page_for_export)));
                                ui.close();
                            }
                            if ui
                                .button(format!(
                                    "{}  Save JSON to Downloads",
                                    icon::DOWNLOAD_SIMPLE
                                ))
                                .clicked()
                            {
                                export_file = Some(("json", export::json(&page_for_export)));
                                ui.close();
                            }
                        })
                        .response
                        .on_hover_text("export");
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} {elapsed} ms", icon::TIMER))
                                .size(FS_SMALL)
                                .color(p.text_faint),
                        );
                        if !editable {
                            let why = if t.table().is_some() && t.pk.is_none() {
                                "table not in the explorer model (reload schema)"
                            } else {
                                "not a plain table select"
                            };
                            w::chip(
                                ui,
                                Some(icon::LOCK_SIMPLE),
                                "read-only",
                                p.text_dim,
                                p.surface2,
                            )
                            .on_hover_text(why);
                        }
                    });
                });
                ui.add_space(S1);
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
                if t.show_stats {
                    stats_panel(ui, t);
                    ui.add_space(S1);
                }
                let hidden = t.hidden_col();
                let action = grid(ui, t, editable, hidden, &keys);
                if let Some(col) = action.sort
                    && let Source::Table { order, .. } = &mut t.source
                {
                    let name = t.page.as_ref().map(|p| p.columns[col].name.clone());
                    if let Some(name) = name {
                        *order = match order.take() {
                            Some((c, true)) if c == name => Some((name, false)),
                            Some((c, false)) if c == name => None,
                            _ => Some((name, true)),
                        };
                        nav = Some(Nav::Offset(0));
                    }
                }
                // Cmd+Enter with the grid (not the editor) focused submits.
                if editable
                    && has_pending
                    && !ui.memory(|m| m.focused().is_some())
                    && ui.ui_contains_pointer()
                    && ui.input_mut(|i| {
                        i.consume_key(Modifiers::COMMAND, Key::Enter)
                            || i.consume_key(Modifiers::CTRL, Key::Enter)
                    })
                {
                    submit = true;
                }
                if nav.is_some() && has_pending {
                    let n = t.pending.count();
                    blocked_msg = Some(format!(
                        "submit or revert {n} pending change{} first",
                        if n == 1 { "" } else { "s" }
                    ));
                    nav = None;
                }
            };
            egui::Frame::new()
                .inner_margin(Margin {
                    left: S2 as i8,
                    right: S2 as i8,
                    top: S2 as i8,
                    bottom: 0,
                })
                .show(ui, |ui| body(ui));
        }
        if let Some(m) = blocked_msg {
            self.log(m, true);
        }
        if let Some(m) = copied {
            self.notify(ToastKind::Info, m);
        }
        if let Some((ext, body)) = export_file {
            let title = self.consoles[self.active].tabs[active].title.clone();
            match export::save(&title, ext, &body) {
                Ok(path) => {
                    self.log(format!("saved {}", path.display()), false);
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.notify(ToastKind::Success, format!("Saved {name} to Downloads"));
                }
                Err(e) => self.log(format!("export failed: {e}"), true),
            }
        }
        if want_preview {
            let t = &self.consoles[self.active].tabs[active];
            let preview = match build_dml(t, &self.columns) {
                Ok(d) => d
                    .into_iter()
                    .map(|d| d.preview)
                    .collect::<Vec<_>>()
                    .join("\n"),
                Err(e) => e,
            };
            self.consoles[self.active].tabs[active].preview = Some(preview);
        }
        match nav {
            Some(Nav::Offset(o)) => self.reload_page(active, o),
            Some(Nav::Last) => self.load(active, None),
            None => {}
        }
        if submit {
            self.submit(active);
        }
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

impl eframe::App for DataFastzApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain_responses();
        if self.demo.is_some() {
            let active = self.consoles[self.active].active_tab;
            let ctx = ui.ctx().clone();
            self.run_demo(&ctx, active);
        }
        self.shell(ui);
        let ctx = ui.ctx().clone();
        self.connect_window(&ctx);
        self.param_window(&ctx);
        self.keymap(&ctx);
        self.maybe_screenshot(&ctx);
    }
}

impl DataFastzApp {
    /// Global shortcuts (DataGrip-like where it makes sense):
    /// Cmd+K palette · Cmd+B side panel · Cmd+T new console · Cmd+W close
    /// result tab · Cmd+Shift+H history · Cmd+Shift+O output · F5 reload page.
    fn keymap(&mut self, ctx: &egui::Context) {
        let cmd = Modifiers::COMMAND;
        let cmd_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        if ctx.input_mut(|i| i.consume_key(cmd, Key::K) || i.consume_key(cmd_shift, Key::P)) {
            self.palette.toggle();
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::B)) {
            self.run_action(ctx, shell::Action::ToggleSide);
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::T)) {
            self.new_console(ctx);
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::W)) {
            self.run_action(ctx, shell::Action::CloseResult);
        }
        if ctx.input_mut(|i| i.consume_key(cmd_shift, Key::H)) {
            self.show_history = !self.show_history;
        }
        if ctx.input_mut(|i| i.consume_key(cmd_shift, Key::E)) {
            self.explain_at_caret(false);
        }
        if ctx.input_mut(|i| i.consume_key(cmd_shift, Key::O)) {
            self.show_log = !self.show_log;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) {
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
                    || m == "chain"
                    || m == "palette" =>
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
            _ => self.consoles[self.active]
                .tabs
                .iter()
                .any(|t| t.page.is_some() || t.error.is_some()),
        };
        if ready && !self.screenshot_requested {
            self.screenshot_requested = true;
            let ctx2 = ctx.clone();
            ctx.request_screenshot(move |image| {
                let [w, h] = image.resolution();
                let rgba: Vec<u8> = image.as_raw().to_vec();
                match image::save_buffer(&path, &rgba, w as u32, h as u32, image::ColorType::Rgba8)
                {
                    Ok(()) => log::info!("screenshot saved to {path}"),
                    Err(e) => log::error!("screenshot failed: {e}"),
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
        t.pending.inserted.remove(row - n);
        t.selected = None;
    } else {
        t.pending.deleted.insert(row);
        t.pending.cells.retain(|(r, _), _| *r != row);
    }
}

fn revert_row(t: &mut ResultTab, row: usize) {
    let n = t.page.as_ref().map(|p| p.rows.len()).unwrap_or(0);
    if row >= n {
        t.pending.inserted.remove(row - n);
        t.selected = None;
    } else {
        t.pending.deleted.remove(&row);
        t.pending.cells.retain(|(r, _), _| *r != row);
    }
}

/// Default cells of a new row: `<default>` when the column has one, NULL when
/// nullable, otherwise an empty string the user has to fill in.
fn insert_row(t: &mut ResultTab, columns: &HashMap<(String, String), Vec<ColumnInfo>>) {
    let Some(page) = &t.page else {
        return;
    };
    let info = t
        .table()
        .and_then(|(s, n, _)| columns.get(&(s.to_owned(), n.to_owned())));
    let hidden = t.hidden_col();
    let row: Vec<Option<String>> = page
        .columns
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
        .collect();
    t.pending.inserted.push(row);
    let new_row = page.rows.len() + t.pending.inserted.len() - 1;
    t.selected = Some((new_row, 0));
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
    t.pending.inserted.push(cells);
}

/// SQL cast for a text parameter so the server converts it to the column type.
fn cast_for(type_name: &str) -> String {
    if type_name.is_empty() {
        return String::new();
    }
    let ty = match type_name.strip_prefix('_') {
        Some(inner) => format!("{inner}[]"),
        None => type_name.to_owned(),
    };
    format!("::{ty}")
}

/// One statement under construction: placeholder form + literal preview.
struct StmtBuilder {
    sql: String,
    preview: String,
    params: Vec<Option<String>>,
}

impl StmtBuilder {
    fn new(head: &str) -> Self {
        Self {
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
        let cast = cast_for(type_name);
        self.sql.push_str(&format!("${}{cast}", self.params.len()));
        self.preview.push_str(&sql::literal(v));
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

/// Types PostgreSQL cannot compare with `=` (left out of an all-column WHERE).
fn comparable(type_name: &str) -> bool {
    !matches!(
        type_name,
        "json" | "xml" | "point" | "line" | "lseg" | "box" | "polygon" | "path"
    )
}

/// Staged edits → DELETE, UPDATE, INSERT statements (in that order).
fn build_dml(
    t: &ResultTab,
    columns: &HashMap<(String, String), Vec<ColumnInfo>>,
) -> Result<Vec<Dml>, String> {
    let page = t.page.as_ref().ok_or("no page")?;
    let (schema, name, _) = t.table().ok_or("not a table result")?;
    let table = format!("{}.{}", quote_ident(schema), quote_ident(name));
    let pk = t.pk.as_ref().ok_or("primary key not known yet")?;
    let hidden = t.hidden_col();
    let _ = columns;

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
            .filter(|&i| comparable(&page.columns[i].type_name))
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
            b.push(&quote_ident(&col.name));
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
        let mut b = StmtBuilder::new(&format!("delete from {table}"));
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
        let mut b = StmtBuilder::new(&format!("update {table} set "));
        for (i, (c, v)) in cells.iter().enumerate() {
            if i > 0 {
                b.push(", ");
            }
            let col = &page.columns[*c];
            b.push(&quote_ident(&col.name));
            b.push(" = ");
            match v {
                Some(DEFAULT_TEXT) => b.push("default"),
                other => b.param(*other, &col.type_name),
            }
        }
        where_clause(&mut b, row);
        out.push(b.finish(1));
    }
    for cells in &t.pending.inserted {
        let mut b = StmtBuilder::new(&format!("insert into {table} ("));
        let cols: Vec<usize> = (0..page.columns.len())
            .filter(|&i| Some(i) != hidden)
            .collect();
        for (i, &c) in cols.iter().enumerate() {
            if i > 0 {
                b.push(", ");
            }
            b.push(&quote_ident(&page.columns[c].name));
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

/// The DataFastz mark for the top bar (docs/logo.png).
fn load_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(include_bytes!("../../docs/logo.png")).ok()?;
    let img = img.into_rgba8();
    let (w, h) = img.dimensions();
    let color = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
    Some(ctx.load_texture("logo", color, egui::TextureOptions::LINEAR))
}

/// Postgres type names that hold numbers (right-aligned, numeric stats).
fn is_numeric_type(type_name: &str) -> bool {
    matches!(
        type_name,
        "int2" | "int4" | "int8" | "float4" | "float8" | "numeric" | "money" | "oid"
    )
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

/// Minimal SQL highlighting: keywords, strings, numbers, comments.
fn highlight(text: &str, font: egui::FontId, p: &Palette) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let (kw, string, num, comment, plain) = (
        p.syn_keyword,
        p.syn_string,
        p.syn_number,
        p.syn_comment,
        p.text,
    );
    let fmt = |c: Color32| TextFormat {
        font_id: font.clone(),
        color: c,
        ..Default::default()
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
            job.append(&text[start..i], 0.0, fmt(comment));
        } else if b == b'\'' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'\'' {
                i += 1;
            }
            i = (i + 1).min(bytes.len());
            job.append(&text[start..i], 0.0, fmt(string));
        } else if b.is_ascii_alphabetic() || b == b'_' {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &text[start..i];
            let color = if KEYWORDS.contains(&word.to_ascii_lowercase().as_str()) {
                kw
            } else {
                plain
            };
            job.append(word, 0.0, fmt(color));
        } else if b.is_ascii_digit() {
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            job.append(&text[start..i], 0.0, fmt(num));
        } else {
            // Advance one UTF-8 char.
            let ch_len = text[i..].chars().next().map(char::len_utf8).unwrap_or(1);
            i += ch_len;
            job.append(&text[start..i], 0.0, fmt(plain));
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
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn save_history(h: &[HistoryEntry]) {
    let Some(p) = history_path() else {
        return;
    };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let body: String = h
        .iter()
        .filter_map(|e| serde_json::to_string(e).ok())
        .map(|l| l + "\n")
        .collect();
    if let Err(e) = std::fs::write(&p, body) {
        log::warn!("history not saved: {e}");
    }
}
