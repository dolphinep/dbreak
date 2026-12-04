//! The window: schema tree (left), SQL editor (top), results + log (bottom).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

use egui::{Color32, Key, Modifiers, RichText, Sense, TextStyle};
use egui_extras::{Column as TCol, TableBuilder};

use crate::db::{
    self, ColumnInfo, ConnectionInfo, DbHandle, Dml, Page, Request, Response, RunMode, TableInfo,
};
use crate::sql::{self, quote_ident};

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

pub struct DataFastzApp {
    db: DbHandle,
    conn: ConnectionInfo,
    connected: Option<String>,
    connecting: bool,
    show_connect: bool,

    tables: Vec<TableInfo>,
    columns: HashMap<(String, String), Vec<ColumnInfo>>,
    columns_requested: HashMap<(String, String), bool>,

    editor: String,
    cursor: Option<Range<usize>>,
    page_size: usize,
    tx_mode: TxMode,
    in_tx: bool,

    tabs: Vec<ResultTab>,
    active_tab: usize,
    next_id: u64,
    /// request id -> tab index
    pending: HashMap<u64, usize>,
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
}

impl DataFastzApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let db = DbHandle::spawn(move || ctx.request_repaint());
        // libpq-style PG* variables prefill the dialog; PGHOST also connects at once.
        let auto_connect = std::env::var_os("PGHOST").is_some();
        if auto_connect {
            db.send(Request::Connect(ConnectionInfo::from_env()));
        }
        cc.egui_ctx
            .all_styles_mut(|style| style.spacing.item_spacing = egui::vec2(6.0, 4.0));
        Self {
            db,
            conn: ConnectionInfo::from_env(),
            connected: None,
            connecting: false,
            show_connect: !auto_connect,
            tables: Vec::new(),
            columns: HashMap::new(),
            columns_requested: HashMap::new(),
            editor: std::env::var("DATAFASTZ_EDITOR")
                .map(|s| s + "\n")
                .unwrap_or_else(|_| "select * from menu\n".to_owned()),
            cursor: None,
            page_size: db::DEFAULT_PAGE_SIZE,
            tx_mode: TxMode::Auto,
            in_tx: false,
            tabs: Vec::new(),
            active_tab: 0,
            next_id: 1,
            pending: HashMap::new(),
            log: Vec::new(),
            show_log: true,
            autorun: std::env::var_os("DATAFASTZ_AUTORUN").is_some(),
            screenshot_path: std::env::var("DATAFASTZ_SCREENSHOT").ok(),
            screenshot_requested: false,
            demo: std::env::var("DATAFASTZ_DEMO").ok(),
            demo_state: 0,
        }
    }

    /// Scripted edits for DATAFASTZ_DEMO (see field docs).
    fn run_demo(&mut self, tab: usize) {
        let Some(mode) = self.demo.clone() else {
            return;
        };
        // "table:<name>": open the table from the explorer (OFFSET/LIMIT paging),
        // filter, sort, then jump to the last page.
        if let Some(name) = mode.strip_prefix("table:") {
            match self.demo_state {
                0 if !self.tables.is_empty() => {
                    self.open_table("public".into(), name.to_owned());
                    self.demo_state = 1;
                }
                1 if self
                    .tabs
                    .last()
                    .is_some_and(|t| t.page.is_some() && !t.running) =>
                {
                    let i = self.tabs.len() - 1;
                    if let Source::Table { order, filter, .. } = &mut self.tabs[i].source {
                        *order = Some(("price".into(), false));
                        *filter = "calories is not null".into();
                    }
                    self.load(i, None);
                    self.demo_state = 2;
                }
                2 if self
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
        if !self.tabs.get(tab).is_some_and(|t| t.editable()) {
            return;
        }
        let t = &mut self.tabs[tab];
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
        self.tabs[tab].preview = Some(preview);
        self.demo_state = 1;
        if mode == "submit" {
            self.submit(tab);
            self.demo_state = 2;
        }
    }

    fn log(&mut self, text: impl Into<String>, is_error: bool) {
        let when = chrono::Local::now().format("%H:%M:%S").to_string();
        self.log.push(LogLine {
            when,
            text: text.into(),
            is_error,
        });
    }

    fn drain_responses(&mut self) {
        while let Some(r) = self.db.try_recv() {
            match r {
                Response::Connected(label) => {
                    self.connecting = false;
                    self.show_connect = false;
                    self.log(format!("connected to {label}"), false);
                    self.connected = Some(label);
                    self.db.send(Request::LoadSchema);
                    // DATAFASTZ_AUTORUN=1 runs the console once after the first connect
                    // (handy for demos and screenshots).
                    if std::mem::take(&mut self.autorun) {
                        self.execute_at_caret();
                    }
                }
                Response::ConnectError(e) => {
                    self.connecting = false;
                    self.log(format!("connect failed: {e}"), true);
                }
                Response::Disconnected => {
                    self.connected = None;
                    self.in_tx = false;
                    self.tables.clear();
                    self.columns.clear();
                    self.columns_requested.clear();
                    self.log("disconnected", false);
                }
                Response::Schema(t) => {
                    self.log(format!("{} tables/views introspected", t.len()), false);
                    self.tables = t;
                }
                Response::Columns {
                    schema,
                    table,
                    columns,
                } => {
                    self.columns.insert((schema, table), columns);
                }
                Response::Rows {
                    id,
                    page,
                    elapsed_ms,
                } => {
                    if let Some(tab) = self.pending.remove(&id) {
                        let shown = page.rows.len();
                        let from = page.offset + 1;
                        self.log(
                            format!(
                                "{shown} rows retrieved starting from {from} in {elapsed_ms} ms"
                            ),
                            false,
                        );
                        if let Some(t) = self.tabs.get_mut(tab) {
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
                }
                Response::Affected {
                    id,
                    count,
                    elapsed_ms,
                } => {
                    if let Some(tab) = self.pending.remove(&id) {
                        self.log(format!("{count} rows affected in {elapsed_ms} ms"), false);
                        if let Some(t) = self.tabs.get_mut(tab) {
                            t.page = None;
                            t.error = None;
                            t.affected = Some(count);
                            t.elapsed_ms = elapsed_ms;
                            t.running = false;
                        }
                    }
                }
                Response::Submitted {
                    id,
                    statements,
                    rows,
                    elapsed_ms,
                } => {
                    if let Some(tab) = self.pending.remove(&id) {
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
                        // Reload the page; staged edits are cleared when it lands.
                        if let Some(t) = self.tabs.get_mut(tab) {
                            t.clear_on_load = true;
                            t.preview = None;
                            t.error = None;
                            let offset = t.page.as_ref().map(|p| p.offset).unwrap_or(0);
                            self.reload_page(tab, offset);
                        }
                    }
                }
                Response::Tx { in_tx, note } => {
                    self.in_tx = in_tx;
                    self.log(note, false);
                }
                Response::Error {
                    id,
                    message,
                    elapsed_ms,
                } => {
                    self.log(message.clone(), true);
                    if let Some(t) = id
                        .and_then(|id| self.pending.remove(&id))
                        .and_then(|tab| self.tabs.get_mut(tab))
                    {
                        t.error = Some(message);
                        t.elapsed_ms = elapsed_ms;
                        t.running = false;
                    }
                }
            }
        }
    }

    fn new_request(&mut self, tab: usize) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, tab);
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
        for st in statements {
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
            self.tabs.push(ResultTab {
                title,
                sql: st.text.clone(),
                running: true,
                source,
                ..Default::default()
            });
            let tab = self.tabs.len() - 1;
            self.active_tab = tab;
            let id = self.new_request(tab);
            let short = st
                .text
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(60)
                .collect::<String>();
            self.log(format!("> {short}"), false);
            self.db.send(Request::Run {
                id,
                sql: st.text,
                offset: 0,
                page_size: self.page_size,
                mode: RunMode::Console,
            });
        }
    }

    /// Open a table from the explorer: `select t.* from s.t t … offset limit`.
    fn open_table(&mut self, schema: String, name: String) {
        if self.connected.is_none() {
            return;
        }
        self.tabs.push(ResultTab {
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
        let tab = self.tabs.len() - 1;
        self.active_tab = tab;
        self.reload_page(tab, 0);
    }

    /// Load `offset` of a tab; `None` means the last page.
    fn load(&mut self, tab: usize, offset: Option<usize>) {
        let Some(t) = self.tabs.get(tab) else {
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
        let t = &mut self.tabs[tab];
        t.running = true;
        t.sql = sql_text.clone();
        t.editing = None;
        self.db.send(Request::Run {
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
        let caret = self
            .cursor
            .as_ref()
            .map(|r| r.end)
            .unwrap_or(self.editor.len());
        let selection = self.cursor.clone().filter(|r| r.start != r.end);
        let statements = sql::select_to_run(&self.editor, caret, selection);
        if statements.is_empty() {
            self.log("nothing to run", true);
            return;
        }
        self.run_statements(statements);
    }

    /// Make sure a table tab knows its primary key; ask for the columns once.
    fn resolve_pk(&mut self, tab: usize) {
        let Some(t) = self.tabs.get(tab) else {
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
                self.tabs[tab].pk = Some(pk);
                // Explorer-opened tables without a PK re-run with t.ctid appended.
                if needs_ctid && !self.tabs[tab].running {
                    let offset = self.tabs[tab].page.as_ref().map(|p| p.offset).unwrap_or(0);
                    self.reload_page(tab, offset);
                }
            }
            None => {
                if self.columns_requested.insert(key.clone(), true).is_none() {
                    self.db.send(Request::LoadColumns {
                        schema: key.0,
                        table: key.1,
                    });
                }
            }
        }
    }

    fn submit(&mut self, tab: usize) {
        let Some(t) = self.tabs.get(tab) else {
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
                self.db.send(Request::Submit {
                    id,
                    statements,
                    commit,
                });
            }
            Err(e) => {
                self.log(e.clone(), true);
                self.tabs[tab].error = Some(e);
            }
        }
    }

    // ---------------------------------------------------------------- UI

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new("DataFastz").strong());
            ui.separator();
            match &self.connected {
                Some(label) => {
                    ui.colored_label(Color32::from_rgb(70, 170, 90), "connected");
                    ui.label(label);
                    if ui.button("Disconnect").clicked() {
                        self.db.send(Request::Disconnect);
                    }
                }
                None => {
                    ui.colored_label(Color32::GRAY, "not connected");
                    if ui.button("Connect…").clicked() {
                        self.show_connect = true;
                    }
                }
            }
            ui.separator();
            let run = ui
                .add_enabled(
                    self.connected.is_some(),
                    egui::Button::new("Run  (Cmd+Enter)"),
                )
                .clicked();
            if run {
                self.execute_at_caret();
            }
            ui.separator();
            ui.label("Page size");
            egui::ComboBox::from_id_salt("page_size")
                .selected_text(self.page_size.to_string())
                .show_ui(ui, |ui| {
                    for n in [10usize, 100, 500, 1000] {
                        ui.selectable_value(&mut self.page_size, n, n.to_string());
                    }
                });
            ui.separator();
            ui.label("Tx");
            egui::ComboBox::from_id_salt("tx_mode")
                .selected_text(match self.tx_mode {
                    TxMode::Auto => "Auto",
                    TxMode::Manual => "Manual",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.tx_mode, TxMode::Auto, "Auto");
                    ui.selectable_value(&mut self.tx_mode, TxMode::Manual, "Manual");
                });
            if self.in_tx {
                ui.colored_label(Color32::from_rgb(230, 180, 60), "transaction open");
                if ui.button("Commit").clicked() {
                    self.db.send(Request::Commit);
                }
                if ui.button("Rollback").clicked() {
                    self.db.send(Request::Rollback);
                    // Rolled-back data must be re-read.
                    let active = self.active_tab;
                    if let Some(t) = self.tabs.get_mut(active) {
                        t.clear_on_load = true;
                        let offset = t.page.as_ref().map(|p| p.offset).unwrap_or(0);
                        self.reload_page(active, offset);
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.toggle_value(&mut self.show_log, "Output");
            });
        });
    }

    fn connect_window(&mut self, ctx: &egui::Context) {
        if !self.show_connect {
            return;
        }
        let mut open = self.show_connect;
        let mut connect_now = false;
        egui::Window::new("Data Source — PostgreSQL")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                egui::Grid::new("conn")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Host");
                        ui.text_edit_singleline(&mut self.conn.host);
                        ui.end_row();
                        ui.label("Port");
                        let mut port = self.conn.port.to_string();
                        if ui.text_edit_singleline(&mut port).changed()
                            && let Ok(p) = port.parse()
                        {
                            self.conn.port = p;
                        }
                        ui.end_row();
                        ui.label("User");
                        ui.text_edit_singleline(&mut self.conn.user);
                        ui.end_row();
                        ui.label("Password");
                        ui.add(egui::TextEdit::singleline(&mut self.conn.password).password(true));
                        ui.end_row();
                        ui.label("Database");
                        ui.text_edit_singleline(&mut self.conn.database);
                        ui.end_row();
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!self.connecting, egui::Button::new("Connect"))
                        .clicked()
                    {
                        connect_now = true;
                    }
                    if self.connecting {
                        ui.spinner();
                        ui.label("connecting…");
                    }
                });
            });
        self.show_connect = open;
        if connect_now {
            self.connecting = true;
            self.log(format!("connecting to {}…", self.conn.label()), false);
            self.db.send(Request::Connect(self.conn.clone()));
        }
    }

    fn schema_tree(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Database Explorer").strong());
        ui.separator();
        if self.tables.is_empty() {
            ui.weak(if self.connected.is_some() {
                "no tables"
            } else {
                "connect to browse"
            });
            return;
        }
        let mut by_schema: BTreeMap<&str, Vec<&TableInfo>> = BTreeMap::new();
        for t in &self.tables {
            by_schema.entry(t.schema.as_str()).or_default().push(t);
        }
        let mut to_load: Vec<(String, String)> = Vec::new();
        let mut open_table: Option<(String, String)> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (schema, tables) in by_schema {
                egui::CollapsingHeader::new(RichText::new(schema).strong())
                    .default_open(schema == "public")
                    .show(ui, |ui| {
                        for t in tables {
                            let key = (t.schema.clone(), t.name.clone());
                            let icon = if t.kind == "VIEW" { "[v]" } else { "[t]" };
                            let header = egui::CollapsingHeader::new(format!("{icon} {}", t.name))
                                .id_salt(&key)
                                .show(ui, |ui| match self.columns.get(&key) {
                                    Some(cols) => {
                                        for c in cols {
                                            let mark = if c.is_pk { "PK" } else { "  " };
                                            let null = if c.nullable { "" } else { " not null" };
                                            ui.monospace(format!(
                                                "{mark} {}  {}{}",
                                                c.name, c.data_type, null
                                            ));
                                        }
                                    }
                                    None => {
                                        ui.weak("loading…");
                                        to_load.push(key.clone());
                                    }
                                });
                            if header.header_response.double_clicked() {
                                open_table = Some(key.clone());
                            }
                            header
                                .header_response
                                .on_hover_text("double-click: open table");
                        }
                    });
            }
        });
        for (schema, table) in to_load {
            if self
                .columns_requested
                .insert((schema.clone(), table.clone()), true)
                .is_none()
            {
                self.db.send(Request::LoadColumns { schema, table });
            }
        }
        if let Some((schema, table)) = open_table {
            self.open_table(schema, table);
        }
    }

    fn editor(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("console").strong());
            ui.weak(
                "Cmd+Enter runs the statement at the caret, or every statement in the selection",
            );
        });
        let font = TextStyle::Monospace.resolve(ui.style());
        let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
            let mut job = highlight(text.as_str(), font.clone(), ui.visuals().dark_mode);
            job.wrap.max_width = wrap_width;
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let output = egui::TextEdit::multiline(&mut self.editor)
            .code_editor()
            .desired_width(f32::INFINITY)
            .desired_rows(10)
            .layouter(&mut layouter)
            .show(ui);
        if let Some(range) = output.cursor_range {
            let chars = range.as_sorted_char_range();
            let a = char_to_byte(&self.editor, chars.start.0);
            let b = char_to_byte(&self.editor, chars.end.0);
            self.cursor = Some(a..b);
        }
        let wants_run = output.response.has_focus()
            && ui.input_mut(|i| {
                i.consume_key(Modifiers::COMMAND, Key::Enter)
                    || i.consume_key(Modifiers::CTRL, Key::Enter)
            });
        if wants_run {
            self.execute_at_caret();
        }
    }

    fn results(&mut self, ui: &mut egui::Ui) {
        if self.tabs.is_empty() {
            ui.centered_and_justified(|ui| ui.weak("run a query to see results here"));
            return;
        }
        let mut close: Option<usize> = None;
        ui.horizontal_wrapped(|ui| {
            for (i, t) in self.tabs.iter().enumerate() {
                let mut label = if t.running {
                    format!("... {}", t.title)
                } else {
                    t.title.clone()
                };
                if !t.pending.is_empty() {
                    label.push('*');
                }
                if ui.selectable_label(self.active_tab == i, label).clicked() {
                    self.active_tab = i;
                }
                if ui.small_button("x").on_hover_text("close tab").clicked() {
                    close = Some(i);
                }
            }
        });
        if let Some(i) = close {
            self.tabs.remove(i);
            self.pending.retain(|_, tab| *tab != i);
            for tab in self.pending.values_mut() {
                if *tab > i {
                    *tab -= 1;
                }
            }
            if self.active_tab >= self.tabs.len() {
                self.active_tab = self.tabs.len().saturating_sub(1);
            }
            if self.tabs.is_empty() {
                return;
            }
        }
        ui.separator();
        let active = self.active_tab.min(self.tabs.len() - 1);
        self.resolve_pk(active);

        enum Nav {
            Offset(usize),
            Last,
        }
        let mut nav: Option<Nav> = None;
        let mut submit = false;
        let mut want_preview = false;
        let mut blocked_msg: Option<String> = None;
        {
            let t = &mut self.tabs[active];
            if let Some(err) = &t.error {
                egui::Frame::new()
                    .fill(Color32::from_rgb(90, 40, 40))
                    .inner_margin(8.0)
                    .corner_radius(4.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.colored_label(Color32::from_rgb(255, 150, 150), "error");
                            ui.label(clip_error(err));
                        });
                    });
            }
            if let Some(n) = t.affected {
                ui.label(format!("{n} rows affected in {} ms", t.elapsed_ms));
            }
            if t.page.is_some() {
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
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!is_first, egui::Button::new("|<"))
                        .on_hover_text("first page")
                        .clicked()
                    {
                        nav = Some(Nav::Offset(0));
                    }
                    if ui
                        .add_enabled(!is_first, egui::Button::new("<"))
                        .on_hover_text("previous page")
                        .clicked()
                    {
                        nav = Some(Nav::Offset(prev_offset));
                    }
                    let range_text = if is_first && is_last {
                        format!("{shown} rows")
                    } else {
                        format!("{}-{}", with_commas(first), with_commas(last))
                    };
                    ui.label(RichText::new(range_text).monospace());
                    if !(is_first && is_last) {
                        ui.weak(total_text);
                    }
                    if ui
                        .add_enabled(!is_last, egui::Button::new(">"))
                        .on_hover_text("next page")
                        .clicked()
                    {
                        nav = Some(Nav::Offset(last));
                    }
                    if ui
                        .add_enabled(!is_last, egui::Button::new(">|"))
                        .on_hover_text("last page")
                        .clicked()
                    {
                        nav = Some(Nav::Last);
                    }
                    ui.separator();
                    ui.weak(format!("{elapsed} ms"));
                    if ui.button("reload").on_hover_text("reload page").clicked() {
                        nav = Some(Nav::Offset(cur_offset));
                    }
                    if is_explorer_table {
                        ui.separator();
                        ui.label("where");
                        if let Source::Table { filter, .. } = &mut t.source {
                            let r = ui.add(
                                egui::TextEdit::singleline(filter)
                                    .desired_width(220.0)
                                    .hint_text("price > 50 and calories is null"),
                            );
                            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                nav = Some(Nav::Offset(0));
                            }
                        }
                    }
                    if editable {
                        ui.separator();
                        if ui.button("+ row").on_hover_text("insert a row").clicked() {
                            insert_row(t, &self.columns);
                        }
                        let sel_row = t.selected.map(|(r, _)| r);
                        if ui
                            .add_enabled(sel_row.is_some(), egui::Button::new("- row"))
                            .on_hover_text("delete the selected row")
                            .clicked()
                            && let Some(r) = sel_row
                        {
                            delete_row(t, r);
                        }
                        ui.separator();
                        let changes = t.pending.count();
                        if ui
                            .add_enabled(
                                has_pending,
                                egui::Button::new(RichText::new("Submit").strong()),
                            )
                            .on_hover_text("Cmd+Enter in the grid")
                            .clicked()
                        {
                            submit = true;
                        }
                        if ui
                            .add_enabled(has_pending, egui::Button::new("Revert"))
                            .clicked()
                        {
                            t.pending.clear();
                            t.editing = None;
                            t.preview = None;
                            t.error = None;
                        }
                        if ui
                            .add_enabled(has_pending, egui::Button::new("Preview DML"))
                            .clicked()
                        {
                            want_preview = true;
                        }
                        if has_pending {
                            ui.colored_label(
                                Color32::from_rgb(230, 180, 60),
                                format!("{changes} change{}", if changes == 1 { "" } else { "s" }),
                            );
                        }
                    } else if t.table().is_some() && t.pk.is_none() {
                        ui.weak("reading key…");
                    } else if t.table().is_none() {
                        ui.weak("read-only (not a plain table select)");
                    }
                });
                if let Some(p) = &t.preview {
                    egui::Frame::new()
                        .fill(ui.visuals().extreme_bg_color)
                        .inner_margin(8.0)
                        .corner_radius(4.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("DML preview").strong());
                                ui.weak(
                                    "(literals shown; the real statements use bind parameters)",
                                );
                            });
                            ui.add(egui::Label::new(RichText::new(p).monospace()).selectable(true));
                        });
                }
                let hidden = t.hidden_col();
                let action = grid(ui, t, editable, hidden);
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
            } else if t.running {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("running…");
                });
            }
        }
        if let Some(m) = blocked_msg {
            self.log(m, true);
        }
        if want_preview {
            let t = &self.tabs[active];
            let preview = match build_dml(t, &self.columns) {
                Ok(d) => d
                    .into_iter()
                    .map(|d| d.preview)
                    .collect::<Vec<_>>()
                    .join("\n"),
                Err(e) => e,
            };
            self.tabs[active].preview = Some(preview);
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
        ui.horizontal(|ui| {
            ui.label(RichText::new("Output").strong());
            if ui.small_button("clear").clicked() {
                self.log.clear();
            }
        });
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &self.log {
                    ui.horizontal(|ui| {
                        ui.weak(RichText::new(&line.when).monospace());
                        if line.is_error {
                            ui.colored_label(
                                Color32::from_rgb(255, 120, 120),
                                RichText::new(&line.text).monospace(),
                            );
                        } else {
                            ui.label(RichText::new(&line.text).monospace());
                        }
                    });
                }
            });
    }
}

impl eframe::App for DataFastzApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain_responses();
        if self.demo.is_some() {
            let active = self.active_tab;
            self.run_demo(active);
        }

        egui::Panel::top("top").show(ui, |ui| self.top_bar(ui));
        egui::Panel::left("explorer")
            .resizable(true)
            .default_size(260.0)
            .min_size(180.0)
            .show(ui, |ui| self.schema_tree(ui));
        if self.show_log {
            egui::Panel::bottom("output")
                .resizable(true)
                .default_size(140.0)
                .show(ui, |ui| self.output_log(ui));
        }
        egui::Panel::top("editor")
            .resizable(true)
            .default_size(220.0)
            .show(ui, |ui| self.editor(ui));
        egui::CentralPanel::default().show(ui, |ui| self.results(ui));

        let ctx = ui.ctx().clone();
        self.connect_window(&ctx);
        self.maybe_screenshot(&ctx);
    }
}

impl DataFastzApp {
    fn maybe_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot_path.clone() else {
            return;
        };
        let ready = match self.demo.as_deref() {
            // stage: shot once the edits are staged; submit: once the page reloaded.
            Some("stage") => self.demo_state == 1,
            Some(m) if m.starts_with("table:") => self.demo_state == 3,
            Some("submit") => {
                self.demo_state == 2
                    && self.tabs.iter().any(|t| {
                        !t.running
                            && t.pending.is_empty()
                            && t.page.is_some()
                            && !self.pending.contains_key(&0)
                    })
                    && self.pending.is_empty()
            }
            _ => self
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

#[derive(Default)]
struct GridAction {
    sort: Option<usize>,
}

enum CellAction {
    Select(usize, usize),
    Edit(usize, usize),
    Commit(usize, usize, Option<String>),
    Cancel,
    SetNull(usize, usize),
    SetDefault(usize, usize),
    RevertCell(usize, usize),
    DeleteRow(usize),
    CloneRow(usize),
    RevertRow(usize),
}

fn grid(ui: &mut egui::Ui, t: &mut ResultTab, editable: bool, hidden: Option<usize>) -> GridAction {
    let mut out = GridAction::default();
    let Some(page) = t.page.as_ref() else {
        return out;
    };
    let text_height = ui.text_style_height(&TextStyle::Monospace) + 6.0;
    let null_color = ui.visuals().weak_text_color();
    let default_color = Color32::from_rgb(120, 170, 220);
    let modified_bg = Color32::from_rgb(110, 85, 20);
    let deleted_bg = Color32::from_rgb(110, 45, 45);
    let inserted_bg = Color32::from_rgb(35, 90, 50);
    let selected_stroke = egui::Stroke::new(1.5, Color32::from_rgb(90, 150, 230));
    let n_db = page.rows.len();
    let n_rows = n_db + t.pending.inserted.len();
    let sortable = matches!(
        t.source,
        Source::Table {
            from_console: false,
            ..
        }
    );
    let order = match &t.source {
        Source::Table { order, .. } => order.clone(),
        Source::Console => None,
    };
    let mut actions: Vec<CellAction> = Vec::new();

    let mut table = TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(TCol::exact(48.0));
    for (i, _) in page.columns.iter().enumerate() {
        if Some(i) == hidden {
            table = table.column(TCol::exact(0.0));
        } else {
            table = table.column(TCol::initial(140.0).at_least(60.0).clip(true));
        }
    }
    let editing = &mut t.editing;
    let selected = t.selected;
    let pending = &t.pending;
    table
        .header(text_height + 4.0, |mut header| {
            header.col(|ui| {
                ui.weak("#");
            });
            for (i, c) in page.columns.iter().enumerate() {
                header.col(|ui| {
                    if Some(i) == hidden {
                        return;
                    }
                    let arrow = match &order {
                        Some((name, true)) if *name == c.name => " ^",
                        Some((name, false)) if *name == c.name => " v",
                        _ => "",
                    };
                    let r = ui.vertical(|ui| {
                        ui.label(RichText::new(format!("{}{arrow}", c.name)).strong());
                        if !c.type_name.is_empty() {
                            ui.weak(RichText::new(&c.type_name).small());
                        }
                    });
                    if sortable {
                        let r = ui.interact(
                            r.response.rect,
                            ui.scope_id().with(("hdr", i)),
                            Sense::click(),
                        );
                        if r.on_hover_text("click: sort").clicked() {
                            out.sort = Some(i);
                        }
                    }
                });
            }
        })
        .body(|body| {
            body.rows(text_height, n_rows, |mut row| {
                let r = row.index();
                let is_inserted = r >= n_db;
                let is_deleted = pending.deleted.contains(&r);
                row.col(|ui| {
                    if is_deleted {
                        ui.painter().rect_filled(ui.max_rect(), 0.0, deleted_bg);
                    } else if is_inserted {
                        ui.painter().rect_filled(ui.max_rect(), 0.0, inserted_bg);
                    }
                    let label = if is_inserted {
                        "+".to_owned()
                    } else {
                        (page.offset + r + 1).to_string()
                    };
                    ui.weak(RichText::new(label).monospace());
                });
                for c in 0..page.columns.len() {
                    row.col(|ui| {
                        if Some(c) == hidden {
                            return;
                        }
                        let rect = ui.max_rect();
                        let modified = pending.cells.contains_key(&(r, c));
                        if is_deleted {
                            ui.painter().rect_filled(rect, 0.0, deleted_bg);
                        } else if is_inserted {
                            ui.painter().rect_filled(rect, 0.0, inserted_bg);
                        } else if modified {
                            ui.painter().rect_filled(rect, 0.0, modified_bg);
                        }
                        if selected == Some((r, c)) {
                            ui.painter().rect_stroke(
                                rect.shrink(0.5),
                                0.0,
                                selected_stroke,
                                egui::StrokeKind::Inside,
                            );
                        }
                        // Inline editor for the cell being edited.
                        if let Some(e) = editing.as_mut()
                            && e.row == r
                            && e.col == c
                        {
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut e.buf)
                                    .desired_width(f32::INFINITY)
                                    .font(TextStyle::Monospace),
                            );
                            if e.fresh {
                                resp.request_focus();
                                e.fresh = false;
                            }
                            if ui.input(|i| i.key_pressed(Key::Escape)) {
                                actions.push(CellAction::Cancel);
                            } else if resp.lost_focus() {
                                let v = if e.buf == NULL_TEXT {
                                    None
                                } else {
                                    Some(e.buf.clone())
                                };
                                actions.push(CellAction::Commit(r, c, v));
                            }
                            return;
                        }
                        let value: Option<&str> = if is_inserted {
                            pending.inserted[r - n_db][c].as_deref()
                        } else if let Some(v) = pending.cells.get(&(r, c)) {
                            v.as_deref()
                        } else {
                            page.rows[r][c].as_deref()
                        };
                        match value {
                            Some(v) if v == DEFAULT_TEXT => {
                                ui.label(
                                    RichText::new(DEFAULT_TEXT).monospace().color(default_color),
                                );
                            }
                            Some(v) => {
                                let one_line = v.lines().next().unwrap_or("");
                                let mut text = RichText::new(one_line).monospace();
                                if is_deleted {
                                    text = text.strikethrough();
                                }
                                if is_numeric(v) {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(text).on_hover_text(v);
                                        },
                                    );
                                } else {
                                    ui.label(text).on_hover_text(v);
                                }
                            }
                            None => {
                                ui.label(RichText::new(NULL_TEXT).monospace().color(null_color));
                            }
                        }
                        let resp =
                            ui.interact(rect, ui.scope_id().with(("cell", r, c)), Sense::click());
                        if resp.double_clicked() && editable && !is_deleted {
                            actions.push(CellAction::Edit(r, c));
                        } else if resp.clicked() || resp.secondary_clicked() {
                            actions.push(CellAction::Select(r, c));
                        }
                        if editable {
                            resp.context_menu(|ui| {
                                if ui.button("Edit").clicked() {
                                    actions.push(CellAction::Edit(r, c));
                                    ui.close();
                                }
                                if ui.button("Set NULL").clicked() {
                                    actions.push(CellAction::SetNull(r, c));
                                    ui.close();
                                }
                                if ui.button("Set DEFAULT").clicked() {
                                    actions.push(CellAction::SetDefault(r, c));
                                    ui.close();
                                }
                                if ui.button("Revert cell").clicked() {
                                    actions.push(CellAction::RevertCell(r, c));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Delete row").clicked() {
                                    actions.push(CellAction::DeleteRow(r));
                                    ui.close();
                                }
                                if ui.button("Clone row").clicked() {
                                    actions.push(CellAction::CloneRow(r));
                                    ui.close();
                                }
                                if ui.button("Revert row").clicked() {
                                    actions.push(CellAction::RevertRow(r));
                                    ui.close();
                                }
                            });
                        }
                    });
                }
            });
        });

    for a in actions {
        match a {
            CellAction::Select(r, c) => t.selected = Some((r, c)),
            CellAction::Edit(r, c) => {
                let page = t.page.as_ref().expect("page");
                let buf = cell_value(t, page, r, c)
                    .map(str::to_owned)
                    .unwrap_or_else(|| NULL_TEXT.to_owned());
                t.selected = Some((r, c));
                t.editing = Some(Editing {
                    row: r,
                    col: c,
                    buf,
                    fresh: true,
                });
            }
            CellAction::Commit(r, c, v) => {
                t.editing = None;
                set_cell(t, r, c, v);
            }
            CellAction::Cancel => t.editing = None,
            CellAction::SetNull(r, c) => set_cell(t, r, c, None),
            CellAction::SetDefault(r, c) => set_cell(t, r, c, Some(DEFAULT_TEXT.to_owned())),
            CellAction::RevertCell(r, c) => {
                t.pending.cells.remove(&(r, c));
            }
            CellAction::DeleteRow(r) => delete_row(t, r),
            CellAction::CloneRow(r) => clone_row(t, r),
            CellAction::RevertRow(r) => revert_row(t, r),
        }
    }
    out
}

// ------------------------------------------------------------------ helpers

/// egui's default fonts have no Thai glyphs; add IBM Plex Sans Thai Looped
/// (SIL OFL 1.1, see assets/fonts) as a fallback for both font families.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "plex-thai".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/IBMPlexSansThaiLooped-Regular.ttf"
        ))),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("plex-thai".to_owned());
    }
    ctx.set_fonts(fonts);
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
fn highlight(text: &str, font: egui::FontId, dark: bool) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let (kw, string, num, comment, plain) = if dark {
        (
            Color32::from_rgb(198, 120, 221),
            Color32::from_rgb(152, 195, 121),
            Color32::from_rgb(209, 154, 102),
            Color32::from_rgb(120, 120, 120),
            Color32::from_rgb(220, 220, 220),
        )
    } else {
        (
            Color32::from_rgb(130, 30, 150),
            Color32::from_rgb(30, 120, 40),
            Color32::from_rgb(170, 90, 20),
            Color32::from_rgb(130, 130, 130),
            Color32::from_rgb(30, 30, 30),
        )
    };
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
