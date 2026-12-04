//! The window: schema tree (left), SQL editor (top), results + log (bottom).

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use egui::{Color32, Key, Modifiers, RichText, TextStyle};
use egui_extras::{Column as TCol, TableBuilder};

use crate::db::{self, ColumnInfo, ConnectionInfo, DbHandle, Page, Request, Response, TableInfo};
use crate::sql;

const NULL_TEXT: &str = "<null>";

#[derive(Default)]
struct ResultTab {
    title: String,
    sql: String,
    page: Option<Page>,
    error: Option<String>,
    affected: Option<u64>,
    elapsed_ms: u128,
    running: bool,
}

struct LogLine {
    when: String,
    text: String,
    is_error: bool,
}

pub struct DataFastzApp {
    db: DbHandle,
    conn: ConnectionInfo,
    connected: Option<String>,
    connecting: bool,
    show_connect: bool,

    tables: Vec<TableInfo>,
    columns: HashMap<(String, String), Vec<ColumnInfo>>,
    expanded: HashMap<(String, String), bool>,

    editor: String,
    cursor: Option<Range<usize>>,
    page_size: usize,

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
            expanded: HashMap::new(),
            editor: "select * from menu\n".to_owned(),
            cursor: None,
            page_size: db::DEFAULT_PAGE_SIZE,
            tabs: Vec::new(),
            active_tab: 0,
            next_id: 1,
            pending: HashMap::new(),
            log: Vec::new(),
            show_log: true,
            autorun: std::env::var_os("DATAFASTZ_AUTORUN").is_some(),
            screenshot_path: std::env::var("DATAFASTZ_SCREENSHOT").ok(),
            screenshot_requested: false,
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
                    self.tables.clear();
                    self.columns.clear();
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
                    if let Some(&tab) = self.pending.get(&id) {
                        let shown = page.rows.len();
                        let from = page.offset + 1;
                        let msg = format!(
                            "{shown} rows retrieved starting from {from} in {} ms",
                            elapsed_ms
                        );
                        self.log(msg, false);
                        if let Some(t) = self.tabs.get_mut(tab) {
                            t.page = Some(page);
                            t.error = None;
                            t.affected = None;
                            t.elapsed_ms = elapsed_ms;
                            t.running = false;
                        }
                        self.pending.remove(&id);
                    }
                }
                Response::Affected {
                    id,
                    count,
                    elapsed_ms,
                } => {
                    if let Some(&tab) = self.pending.get(&id) {
                        self.log(format!("{count} rows affected in {elapsed_ms} ms"), false);
                        if let Some(t) = self.tabs.get_mut(tab) {
                            t.page = None;
                            t.error = None;
                            t.affected = Some(count);
                            t.elapsed_ms = elapsed_ms;
                            t.running = false;
                        }
                        self.pending.remove(&id);
                    }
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

    fn run_statements(&mut self, statements: Vec<sql::Statement>) {
        if self.connected.is_none() {
            self.log("not connected — open Connect first", true);
            return;
        }
        for st in statements {
            let id = self.next_id;
            self.next_id += 1;
            let title = tab_title(&st.text);
            self.tabs.push(ResultTab {
                title,
                sql: st.text.clone(),
                running: true,
                ..Default::default()
            });
            let tab = self.tabs.len() - 1;
            self.active_tab = tab;
            self.pending.insert(id, tab);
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
            });
        }
    }

    fn reload_page(&mut self, tab: usize, offset: usize) {
        let Some(t) = self.tabs.get_mut(tab) else {
            return;
        };
        let id = self.next_id;
        self.next_id += 1;
        t.running = true;
        let sql_text = t.sql.clone();
        self.pending.insert(id, tab);
        self.db.send(Request::Run {
            id,
            sql: sql_text,
            offset,
            page_size: self.page_size,
        });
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
                .expanded
                .insert((schema.clone(), table.clone()), true)
                .is_none()
            {
                self.db.send(Request::LoadColumns { schema, table });
            }
        }
        if let Some((schema, table)) = open_table {
            let text = format!(
                "select * from {}.{}",
                quote_ident(&schema),
                quote_ident(&table)
            );
            self.run_statements(vec![sql::Statement {
                range: 0..text.len(),
                text,
            }]);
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
                let label = if t.running {
                    format!("... {}", t.title)
                } else {
                    t.title.clone()
                };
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
        let mut nav: Option<usize> = None;
        {
            let t = &self.tabs[active];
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
            if let Some(page) = &t.page {
                let shown = page.rows.len();
                let first = if shown == 0 { 0 } else { page.offset + 1 };
                let last = page.offset + shown;
                let is_first = page.offset == 0;
                let is_last = page.precise && last >= page.total;
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!is_first, egui::Button::new("|<"))
                        .on_hover_text("first page")
                        .clicked()
                    {
                        nav = Some(0);
                    }
                    if ui
                        .add_enabled(!is_first, egui::Button::new("<"))
                        .on_hover_text("previous page")
                        .clicked()
                    {
                        nav = Some(page.offset.saturating_sub(page.page_size));
                    }
                    let range_text = if is_first && is_last {
                        format!("{shown} rows")
                    } else {
                        format!("{}-{}", with_commas(first), with_commas(last))
                    };
                    ui.label(RichText::new(range_text).monospace());
                    if !(is_first && is_last) {
                        let total = if page.precise {
                            format!("of {}", with_commas(page.total))
                        } else {
                            format!(
                                "of {}+",
                                with_commas(page.total.saturating_sub(1).max(last))
                            )
                        };
                        ui.weak(total);
                    }
                    if ui
                        .add_enabled(!is_last, egui::Button::new(">"))
                        .on_hover_text("next page")
                        .clicked()
                    {
                        nav = Some(last);
                    }
                    if ui
                        .add_enabled(!is_last && page.precise, egui::Button::new(">|"))
                        .on_hover_text("last page")
                        .clicked()
                    {
                        let pages = page.total.div_ceil(page.page_size.max(1));
                        nav = Some(pages.saturating_sub(1) * page.page_size);
                    }
                    ui.separator();
                    ui.weak(format!("{} ms", t.elapsed_ms));
                    if ui.button("reload").on_hover_text("reload page").clicked() {
                        nav = Some(page.offset);
                    }
                });
                grid(ui, page);
            } else if t.running {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("running…");
                });
            }
        }
        if let Some(offset) = nav {
            self.reload_page(active, offset);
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
        let ready = self
            .tabs
            .iter()
            .any(|t| t.page.is_some() || t.error.is_some());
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

fn grid(ui: &mut egui::Ui, page: &Page) {
    let text_height = ui.text_style_height(&TextStyle::Monospace) + 6.0;
    let null_color = ui.visuals().weak_text_color();
    let mut table = TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(TCol::exact(48.0));
    for _ in &page.columns {
        table = table.column(TCol::initial(140.0).at_least(60.0).clip(true));
    }
    table
        .header(text_height + 4.0, |mut header| {
            header.col(|ui| {
                ui.weak("#");
            });
            for c in &page.columns {
                header.col(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&c.name).strong());
                        if !c.type_name.is_empty() {
                            ui.weak(RichText::new(&c.type_name).small());
                        }
                    });
                });
            }
        })
        .body(|body| {
            body.rows(text_height, page.rows.len(), |mut row| {
                let i = row.index();
                row.col(|ui| {
                    ui.weak(RichText::new((page.offset + i + 1).to_string()).monospace());
                });
                for cell in &page.rows[i] {
                    row.col(|ui| match cell {
                        Some(v) => {
                            let one_line = v.lines().next().unwrap_or("");
                            let numeric = is_numeric(v);
                            let text = RichText::new(one_line).monospace();
                            if numeric {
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
                    });
                }
            });
        });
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

fn quote_ident(s: &str) -> String {
    if s.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && s.chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
    {
        s.to_owned()
    } else {
        format!("\"{}\"", s.replace('"', "\"\""))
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
