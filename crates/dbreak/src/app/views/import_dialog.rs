//! W2c: the Import from CSV window (same look as the Export window): file
//! (native picker or a file dropped on the explorer), format options with
//! the sniffer's guesses, target (new table in a schema, or an existing
//! table), a column mapping grid, a 10-row preview, then Import with
//! progress and Cancel. The rows go through the source's console session
//! (`Request::Import`); the prod guard refuses closed sources, and staging /
//! open prod sources ask through the W1a confirmation dialog first.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::RichText;

use super::*;
use crate::import::{self as imp, ColumnGuess, CsvOptions};
use crate::workspace::Kind;

/// Bytes of the file read for sniffing, mapping and preview.
const SAMPLE_BYTES: usize = 1 << 20;
/// Records of the sample used for type guesses.
const SAMPLE_ROWS: usize = 1000;
/// Rows in the preview.
const PREVIEW_ROWS: usize = 10;

/// One file column → one table column.
pub(super) struct ColMap {
    pub include: bool,
    /// Name in the file's header (or `col<N>`).
    pub file_name: String,
    /// Column in the table: new table = its name; existing = one of its columns.
    pub target: String,
    pub type_name: String,
    pub guess: ColumnGuess,
}

/// An import in flight.
pub(super) struct ImportRun {
    pub id: u64,
    pub rows: usize,
    pub total: usize,
    pub cancel: Arc<AtomicBool>,
}

pub(super) struct ImportDialog {
    /// Data source id.
    pub source: String,
    pub path: Option<PathBuf>,
    pub raw: String,
    pub lossy: bool,
    /// The sample is the first `SAMPLE_BYTES` of a bigger file.
    pub cut: bool,
    pub size: u64,
    pub csv: CsvOptions,
    /// Records of the sample (header included).
    pub records: Vec<Vec<String>>,
    /// Data rows in the whole file (known when it fit in the sample).
    pub total: Option<usize>,
    pub new_table: bool,
    pub schema: String,
    pub name: String,
    /// Existing table (schema, name).
    pub existing: Option<(String, String)>,
    pub truncate: bool,
    pub cols: Vec<ColMap>,
    pub run: Option<ImportRun>,
    pub error: Option<String>,
    /// Open the native picker on the next frame (opened from a menu).
    pub pick: bool,
}

/// Where the window opens.
pub(super) enum ImportInto {
    /// A new table in this schema.
    NewIn(String),
    /// This existing table.
    Table(String, String),
}

/// A path for display: relative to the working directory when under it,
/// else with the home folder as `~`.
pub(super) fn path_label(path: &Path) -> String {
    if let Ok(cwd) = std::env::current_dir()
        && let Ok(rel) = path.strip_prefix(&cwd)
    {
        return rel.display().to_string();
    }
    if path.is_relative() {
        return path.display().to_string();
    }
    export::home_label(path)
}

/// Does a dropped file look like CSV?
pub(super) fn is_csv_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "csv" | "tsv" | "txt"))
}

/// Delimiter choices of the combo box.
const DELIMS: [(char, &str); 4] = [(',', ","), (';', ";"), ('\t', "Tab"), ('|', "|")];

impl ImportDialog {
    fn new(source: String, into: ImportInto) -> Self {
        let (new_table, schema, existing) = match into {
            ImportInto::NewIn(s) => (true, s, None),
            ImportInto::Table(s, n) => (false, s.clone(), Some((s, n))),
        };
        Self {
            source,
            path: None,
            raw: String::new(),
            lossy: false,
            cut: false,
            size: 0,
            csv: CsvOptions::default(),
            records: Vec::new(),
            total: None,
            new_table,
            schema,
            name: String::new(),
            existing,
            truncate: false,
            cols: Vec::new(),
            run: None,
            error: None,
            pick: false,
        }
    }

    /// Read the sample of `path`, sniff the format, build the mapping.
    fn load(&mut self, path: PathBuf, engine: Kind, tables: &[TableInfo]) {
        self.error = None;
        match imp::read_text(&path, Some(SAMPLE_BYTES)) {
            Ok((text, lossy, cut)) => {
                let s = imp::sniff(&text);
                self.csv.delimiter = s.delimiter;
                self.csv.quote = s.quote;
                self.csv.header = s.header;
                self.raw = text;
                self.lossy = lossy;
                self.cut = cut;
                self.size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                if self.name.is_empty() || self.new_table {
                    self.name = imp::table_name_for(&path);
                }
                self.path = Some(path);
                self.cols.clear();
                self.reparse(engine, tables);
            }
            Err(e) => self.error = Some(format!("cannot read {}: {e}", path_label(&path))),
        }
    }

    /// Records, guesses and the mapping after a format option changed. User
    /// edits survive when the column count stays the same.
    fn reparse(&mut self, engine: Kind, tables: &[TableInfo]) {
        let all = imp::parse(&self.raw, self.csv.delimiter, self.csv.quote, None);
        let data_rows = all.len() - usize::from(self.csv.header && !all.is_empty());
        self.total = (!self.cut).then_some(data_rows);
        self.records = all.into_iter().take(SAMPLE_ROWS + 1).collect();
        let width = self.records.iter().map(Vec::len).max().unwrap_or(0);
        let header = self.csv.header.then(|| self.records.first()).flatten();
        let data = &self.records[usize::from(header.is_some()).min(self.records.len())..];
        let keep = self.cols.len() == width;
        for i in 0..width {
            let file_name = imp::column_name(header.and_then(|h| h.get(i)).map(String::as_str), i);
            let guess = imp::guess_column(
                data.iter()
                    .map(|r| r.get(i).map(String::as_str).unwrap_or("")),
                &self.csv.null_text,
            );
            if keep {
                let c = &mut self.cols[i];
                c.file_name = file_name;
                c.guess = guess;
                continue;
            }
            self.cols.push(ColMap {
                include: true,
                target: file_name.clone(),
                type_name: imp::sql_type(engine, &guess),
                file_name,
                guess,
            });
        }
        self.cols.truncate(width);
        self.match_existing(tables);
    }

    /// Existing table: each file column to the table column of the same name
    /// (any case), else the one at the same position when there is no header.
    fn match_existing(&mut self, tables: &[TableInfo]) {
        if self.new_table {
            return;
        }
        let Some(t) = self.existing_table(tables) else {
            return;
        };
        let names: Vec<(String, String)> = t
            .columns
            .iter()
            .map(|c| (c.name.clone(), c.data_type.clone()))
            .collect();
        let header = self.csv.header;
        for (i, c) in self.cols.iter_mut().enumerate() {
            if let Some((_, ty)) = names.iter().find(|(n, _)| *n == c.target) {
                c.type_name = ty.clone();
                continue;
            }
            let found = names
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(&c.file_name))
                .or_else(|| (!header).then(|| names.get(i)).flatten());
            match found {
                Some((n, ty)) => {
                    c.target = n.clone();
                    c.type_name = ty.clone();
                }
                None => {
                    c.target.clear();
                    c.type_name.clear();
                    c.include = false;
                }
            }
        }
    }

    fn existing_table<'a>(&self, tables: &'a [TableInfo]) -> Option<&'a TableInfo> {
        let (s, n) = self.existing.as_ref()?;
        tables.iter().find(|t| &t.schema == s && &t.name == n)
    }

    /// The import as the worker will run it.
    fn job(&self, engine: Kind) -> Result<imp::Job, String> {
        let path = self.path.clone().ok_or("choose a CSV file first")?;
        let d = db::dialect(engine);
        let (schema, name) = if self.new_table {
            (self.schema.trim().to_owned(), self.name.trim().to_owned())
        } else {
            self.existing.clone().ok_or("choose a table")?
        };
        if name.is_empty() {
            return Err("the table needs a name".into());
        }
        let table = if schema.is_empty() {
            d.quote_ident(&name)
        } else {
            menus::qualified(d, &schema, &name)
        };
        let columns: Vec<imp::Target> = self
            .cols
            .iter()
            .enumerate()
            .filter(|(_, c)| c.include)
            .map(|(i, c)| imp::Target {
                file_col: i,
                name: c.target.trim().to_owned(),
                type_name: c.type_name.trim().to_owned(),
                guess: c.guess.guess,
                nullable: c.guess.nullable || !self.new_table,
            })
            .collect();
        if columns.is_empty() {
            return Err("include at least one column".into());
        }
        if let Some(c) = columns.iter().find(|c| c.name.is_empty()) {
            return Err(format!(
                "column {} has no target",
                self.cols[c.file_col].file_name
            ));
        }
        let mut seen = HashSet::new();
        if let Some(c) = columns.iter().find(|c| !seen.insert(c.name.to_lowercase())) {
            return Err(format!("{} is mapped twice", c.name));
        }
        let mut prelude = Vec::new();
        if self.new_table {
            if columns.iter().any(|c| c.type_name.is_empty()) {
                return Err("every new column needs a type".into());
            }
            prelude.push(imp::create_table_sql(d, &table, &columns));
        } else if self.truncate {
            prelude.push(imp::truncate_sql(engine, &table));
        }
        Ok(imp::Job {
            path,
            csv: self.csv.clone(),
            engine,
            table,
            columns,
            prelude,
            copy: engine == Kind::Postgres,
            batch_rows: 500,
        })
    }
}

/// S5a (#50): the statements an import job stands for, for the access-mode
/// gate: its prelude (CREATE TABLE / TRUNCATE) and one INSERT standing in
/// for the row writes (INSERT batches or COPY, both DML).
fn import_statements(job: &imp::Job) -> Vec<String> {
    let mut out = job.prelude.clone();
    out.push(format!("insert into {} default values", job.table));
    out
}

/// S5a (#50): whether an import asks first, and whether the dialog offers
/// "don't ask again". Prod always asks; staging asks unless silenced; the
/// access mode's own rule (`by_mode` statements it `confirms`) asks too,
/// and in read-write "don't ask again" does not silence it (as in
/// `confirm_for_run`).
fn import_asks(
    group: Group,
    no_confirm: bool,
    mode: wsp::AccessMode,
    by_mode: usize,
) -> (bool, bool) {
    let skip = no_confirm && group != Group::Prod;
    let mode_hard = by_mode > 0 && mode == wsp::AccessMode::ReadWrite;
    let ask =
        group == Group::Prod || mode_hard || (!skip && (group == Group::Staging || by_mode > 0));
    (ask, group != Group::Prod && !mode_hard)
}

/// What the window decided this frame.
enum Go {
    Pick,
    Import,
    Cancel,
    Close,
}

impl DBreakApp {
    /// Open the Import window for source `si`; `path` skips the picker.
    pub(super) fn open_import(&mut self, si: usize, into: ImportInto, path: Option<PathBuf>) {
        let mut dlg = ImportDialog::new(self.sources[si].ds.id.clone(), into);
        match path {
            Some(p) => dlg.load(p, self.sources[si].ds.kind, &self.sources[si].tables),
            None => dlg.pick = self.demo.is_none() && self.screenshot_path.is_none(),
        }
        self.dialogs.import_dlg = Some(dlg);
    }

    /// The schema a new table goes to by default on source `si`.
    pub(super) fn default_schema(&self, si: usize) -> String {
        let s = &self.sources[si];
        let schemas: BTreeSet<&str> = s.tables.iter().map(|t| t.schema.as_str()).collect();
        for want in ["public", "main"] {
            if schemas.contains(want) {
                return want.to_owned();
            }
        }
        match schemas.iter().next() {
            Some(x) => (*x).to_owned(),
            None => match s.ds.kind {
                Kind::Postgres => "public".into(),
                Kind::Sqlite | Kind::Duckdb => "main".into(),
                Kind::Mysql => s.ds.database.clone(),
            },
        }
    }

    /// A `.csv` dropped on the explorer: a new table in the active source.
    pub(super) fn import_dropped(&mut self, path: PathBuf) {
        let si = self
            .console_source(self.active)
            .filter(|&i| self.sources[i].connected.is_some())
            .or_else(|| self.sources.iter().position(|s| s.connected.is_some()));
        let Some(si) = si else {
            self.notify(ToastKind::Error, "Connect a data source to import into");
            return;
        };
        let schema = self.default_schema(si);
        self.open_import(si, ImportInto::NewIn(schema), Some(path));
    }

    /// Import pressed (`confirmed` = `None`) or confirmed (`Some`: the job
    /// the dialog previewed): guard, access mode, confirmation, then the
    /// request.
    pub(super) fn start_import(&mut self, confirmed: Option<imp::Job>) {
        let Some(dlg) = self.dialogs.import_dlg.as_mut() else {
            return;
        };
        let Some(si) = self.sources.iter().position(|s| s.ds.id == dlg.source) else {
            return;
        };
        let engine = self.sources[si].ds.kind;
        let is_confirmed = confirmed.is_some();
        // S5a: a confirmed import runs the job the dialog showed, never one
        // rebuilt from the window.
        let job = match confirmed {
            Some(j) => j,
            None => match dlg.job(engine) {
                Ok(j) => j,
                Err(e) => {
                    dlg.error = Some(e);
                    return;
                }
            },
        };
        let rows = dlg.total.unwrap_or(0);
        let ds = &self.sources[si].ds;
        if !self.sources[si].writes_open() {
            let why = if ds.group == Group::Prod {
                "is a prod data source"
            } else {
                "is read-only"
            };
            let msg = format!(
                "Refused: {} {why}. Allow writes first (palette: Allow writes for 10 minutes…).",
                ds.name
            );
            dlg.error = Some(msg.clone());
            self.log(msg, false);
            self.notify(ToastKind::Error, "refused: read-only data source");
            return;
        }
        // S5a (#50): the access mode classifies the prelude (CREATE TABLE /
        // TRUNCATE) and the row writes like console statements.
        let texts = import_statements(&job);
        if let Some(msg) = self.apply_refusal(si, &texts) {
            if let Some(dlg) = self.dialogs.import_dlg.as_mut() {
                dlg.error = Some(msg);
            }
            return;
        }
        let src = &self.sources[si];
        let ds = &src.ds;
        let mode = src.effective_access();
        let d = db::dialect(engine);
        let by_mode = texts
            .iter()
            .filter(|t| mode.confirms(d.class_of(t)))
            .count();
        let (ask, offer_skip) = import_asks(ds.group, ds.no_confirm, mode, by_mode);
        if ask && !is_confirmed {
            let Some(dlg) = self.dialogs.import_dlg.as_ref() else {
                return;
            };
            let rows_text = match dlg.total {
                Some(n) => format!("{n} rows"),
                None => "every row of the file".into(),
            };
            let what = if mode == wsp::AccessMode::ReadWrite {
                "read-write".to_owned()
            } else {
                format!("a {}", ds.group.label().to_lowercase())
            };
            let first = if job.prelude.iter().any(|p| d.class_of(p).destructive) {
                format!(" empties {} first, then", job.table)
            } else {
                String::new()
            };
            self.dialogs.confirm = Some(Confirm {
                reason: format!(
                    "{} is {what} data source: the import{first} writes {rows_text} into {}.",
                    ds.name, job.table
                ),
                sql: imp::preview_sql(d, &job, rows),
                rows: dlg.total.map(|n| n as u64),
                what: confirm::ConfirmWhat::Import { job: Box::new(job) },
                title: "Import into this source?".into(),
                source_id: ds.id.clone(),
                findings: Vec::new(),
                offer_skip,
                skip: false,
            });
            return;
        }
        let ci = self.console_for_source(si);
        self.ensure_console(ci);
        let id = self.next_id;
        self.next_id += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        let label = job
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.log(
            format!(
                "> import {label} → {} ({} columns{})",
                job.table,
                job.columns.len(),
                if job.prelude.is_empty() {
                    String::new()
                } else {
                    format!(
                        ", {}",
                        job.prelude[0]
                            .split_whitespace()
                            .take(2)
                            .collect::<Vec<_>>()
                            .join(" ")
                    )
                }
            ),
            false,
        );
        if let Some(dlg) = self.dialogs.import_dlg.as_mut() {
            dlg.error = None;
            dlg.run = Some(ImportRun {
                id,
                rows: 0,
                total: rows,
                cancel: cancel.clone(),
            });
        }
        self.consoles[ci]
            .db
            .send(Request::Import { id, job, cancel });
    }

    /// `ImportProgress` / `Imported` from a console session.
    pub(super) fn import_response(&mut self, r: Response) {
        match r {
            Response::ImportProgress { id, rows, total } => {
                if let Some(run) = self
                    .dialogs
                    .import_dlg
                    .as_mut()
                    .and_then(|d| d.run.as_mut())
                    .filter(|r| r.id == id)
                {
                    run.rows = rows;
                    run.total = total;
                }
            }
            Response::Imported {
                id,
                rows,
                cancelled,
                error,
                method,
                elapsed_ms,
            } => {
                let Some(dlg) = self.dialogs.import_dlg.as_mut() else {
                    return;
                };
                if dlg.run.as_ref().is_none_or(|r| r.id != id) {
                    return;
                }
                dlg.run = None;
                let (new_table, source) = (dlg.new_table, dlg.source.clone());
                // Review H6: MySQL commits a CREATE TABLE at once.
                let table_stays = new_table
                    && self.src_index(&source).is_some_and(|si| {
                        !db::dialect(self.sources[si].ds.kind).transactional_ddl()
                    });
                let outcome = undone_import(error.as_deref(), cancelled, table_stays);
                let Some(dlg) = self.dialogs.import_dlg.as_mut() else {
                    return;
                };
                if let Some(msg) = outcome {
                    dlg.error = Some(msg.clone());
                    self.log(msg, error.is_some());
                    return;
                }
                let (schema, name) = if dlg.new_table {
                    (dlg.schema.trim().to_owned(), dlg.name.trim().to_owned())
                } else {
                    dlg.existing.clone().unwrap_or_default()
                };
                self.dialogs.import_dlg = None;
                let msg = format!("Imported {} rows into {schema}.{name}", with_commas(rows));
                self.log(format!("{msg} ({method}, {elapsed_ms} ms)"), false);
                self.notify(ToastKind::Success, msg);
                if let Some(si) = self.src_index(&source) {
                    self.reload_schema(si);
                    self.open_table_of(si, &schema, &name, false);
                }
            }
            _ => {}
        }
    }

    pub(super) fn import_window(&mut self, ctx: &egui::Context) {
        let Some(si) = self
            .dialogs
            .import_dlg
            .as_ref()
            .and_then(|d| self.src_index(&d.source))
        else {
            self.dialogs.import_dlg = None;
            return;
        };
        let engine = self.sources[si].ds.kind;
        let src_name = self.sources[si].ds.name.clone();
        let tables: Vec<TableInfo> = self.sources[si]
            .tables
            .iter()
            .filter(|t| t.kind == "TABLE")
            .cloned()
            .collect();
        let schemas: Vec<String> = {
            let mut s: Vec<String> = tables.iter().map(|t| t.schema.clone()).collect();
            s.sort();
            s.dedup();
            s
        };
        let Some(dlg) = self.dialogs.import_dlg.as_mut() else {
            return;
        };
        if std::mem::take(&mut dlg.pick) {
            let picked = rfd::FileDialog::new()
                .set_title("Import from CSV")
                .add_filter("CSV", &["csv", "tsv", "txt"])
                .pick_file();
            match picked {
                Some(p) => dlg.load(p, engine, &tables),
                None if dlg.path.is_none() => {
                    self.dialogs.import_dlg = None;
                    return;
                }
                None => {}
            }
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        let mut go: Option<Go> = None;
        let mut changed = false;
        let running = dlg.run.is_some();
        let shown = crate::ui::dialog::modal(
            ctx,
            "import",
            icon::UPLOAD_SIMPLE,
            "Import from CSV",
            crate::ui::dialog::W_L,
            false,
            |ui| {
                ui.add_enabled_ui(!running, |ui| {
                    egui::Grid::new("import_grid")
                        .num_columns(2)
                        .spacing([S3, S2])
                        .show(ui, |ui| {
                            ui.label("File");
                            ui.horizontal(|ui| {
                                let label = match &dlg.path {
                                    Some(p) => path_label(p),
                                    None => "no file".into(),
                                };
                                ui.label(RichText::new(label).monospace().size(12.0));
                                if dlg.size > 0 {
                                    ui.label(
                                        RichText::new(human_size(dlg.size))
                                            .size(FS_SMALL)
                                            .color(p.text_faint),
                                    );
                                }
                                if ui.button("Choose…").clicked() {
                                    go = Some(Go::Pick);
                                }
                            });
                            ui.end_row();

                            ui.label("Format");
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("delimiter").color(p.text_dim));
                                let cur = DELIMS
                                    .iter()
                                    .find(|d| d.0 == dlg.csv.delimiter)
                                    .map(|d| d.1)
                                    .unwrap_or("?");
                                egui::ComboBox::from_id_salt("import_delim")
                                    .selected_text(cur)
                                    .width(54.0)
                                    .show_ui(ui, |ui| {
                                        for (c, l) in DELIMS {
                                            changed |= ui
                                                .selectable_value(&mut dlg.csv.delimiter, c, l)
                                                .changed();
                                        }
                                    });
                                ui.label(RichText::new("quote").color(p.text_dim));
                                egui::ComboBox::from_id_salt("import_quote")
                                    .selected_text(dlg.csv.quote.to_string())
                                    .width(40.0)
                                    .show_ui(ui, |ui| {
                                        for c in ['"', '\''] {
                                            changed |= ui
                                                .selectable_value(
                                                    &mut dlg.csv.quote,
                                                    c,
                                                    c.to_string(),
                                                )
                                                .changed();
                                        }
                                    });
                                changed |= ui.checkbox(&mut dlg.csv.header, "header row").changed();
                                ui.label(RichText::new("null text").color(p.text_dim));
                                changed |= ui
                                    .add(
                                        egui::TextEdit::singleline(&mut dlg.csv.null_text)
                                            .desired_width(64.0)
                                            .hint_text(w::hint("empty")),
                                    )
                                    .changed();
                            });
                            ui.end_row();

                            ui.label("Into");
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    changed |= ui
                                        .selectable_value(&mut dlg.new_table, true, "New table")
                                        .changed();
                                    ui.add_enabled_ui(!tables.is_empty(), |ui| {
                                        if ui
                                            .selectable_value(
                                                &mut dlg.new_table,
                                                false,
                                                "Existing table",
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                            if dlg.existing.is_none() {
                                                dlg.existing = tables
                                                    .first()
                                                    .map(|t| (t.schema.clone(), t.name.clone()));
                                            }
                                        }
                                    });
                                });
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(icon::DATABASE).color(p.text_dim));
                                    ui.label(RichText::new(&src_name).color(p.text_dim));
                                    if dlg.new_table {
                                        egui::ComboBox::from_id_salt("import_schema")
                                            .selected_text(dlg.schema.clone())
                                            .width(110.0)
                                            .show_ui(ui, |ui| {
                                                for s in &schemas {
                                                    ui.selectable_value(
                                                        &mut dlg.schema,
                                                        s.clone(),
                                                        s,
                                                    );
                                                }
                                            });
                                        ui.label(RichText::new(".").color(p.text_faint));
                                        ui.add(
                                            egui::TextEdit::singleline(&mut dlg.name)
                                                .hint_text(w::hint("table name"))
                                                .desired_width(220.0)
                                                .font(TextStyle::Monospace),
                                        );
                                    } else {
                                        let cur = dlg
                                            .existing
                                            .as_ref()
                                            .map(|(s, n)| format!("{s}.{n}"))
                                            .unwrap_or_default();
                                        egui::ComboBox::from_id_salt("import_table")
                                            .selected_text(cur)
                                            .width(240.0)
                                            .show_ui(ui, |ui| {
                                                for t in &tables {
                                                    let v =
                                                        Some((t.schema.clone(), t.name.clone()));
                                                    let l = format!("{}.{}", t.schema, t.name);
                                                    if ui
                                                        .selectable_value(&mut dlg.existing, v, l)
                                                        .changed()
                                                    {
                                                        changed = true;
                                                        for c in &mut dlg.cols {
                                                            c.target.clear();
                                                            c.include = true;
                                                        }
                                                    }
                                                }
                                            });
                                        ui.checkbox(&mut dlg.truncate, "truncate first");
                                    }
                                });
                            });
                            ui.end_row();
                        });
                    if changed {
                        dlg.reparse(engine, &tables);
                    }
                    ui.add_space(S2);
                    mapping_grid(ui, dlg, engine, &tables, p);
                    ui.add_space(S2);
                    preview_grid(ui, dlg, p);
                });
                if dlg.lossy {
                    ui.label(
                        RichText::new("The file is not valid UTF-8: odd bytes were replaced.")
                            .size(FS_SMALL)
                            .color(p.danger),
                    );
                }
                if let Some(e) = &dlg.error {
                    ui.add_space(S1);
                    ui.label(RichText::new(e).size(FS_SMALL).color(p.danger));
                }
                ui.add_space(S2);
                if let Some(run) = &dlg.run {
                    let frac = if run.total > 0 {
                        run.rows as f32 / run.total as f32
                    } else {
                        0.0
                    };
                    ui.add(egui::ProgressBar::new(frac).text(format!(
                        "{} / {} rows",
                        with_commas(run.rows),
                        with_commas(run.total)
                    )));
                    ui.add_space(S1);
                }
                crate::ui::dialog::footer(ui, |ui| {
                    if running {
                        if crate::ui::dialog::secondary(
                            ui,
                            &format!("{}  Cancel import", icon::STOP_CIRCLE),
                        )
                        .clicked()
                        {
                            go = Some(Go::Cancel);
                        }
                        return;
                    }
                    let n = match dlg.total {
                        Some(n) => format!("Import {} rows", with_commas(n)),
                        None => "Import".into(),
                    };
                    let ok = dlg.path.is_some() && dlg.cols.iter().any(|c| c.include);
                    if crate::ui::dialog::primary(ui, &n, ok, false).clicked()
                        || (ok && crate::ui::dialog::confirm_key(ui, false))
                    {
                        go = Some(Go::Import);
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        go = Some(Go::Close);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(match engine {
                                Kind::Postgres => "one transaction · COPY FROM STDIN",
                                Kind::Mysql => {
                                    "one transaction (CREATE commits on MySQL) · INSERT × 500"
                                }
                                Kind::Sqlite | Kind::Duckdb => "one transaction · INSERT × 500",
                            })
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
                    });
                });
            },
        );
        if !running && shown.cancel && self.dialogs.confirm.is_none() {
            go = Some(Go::Close);
        }
        match go {
            Some(Go::Pick) => {
                if let Some(d) = self.dialogs.import_dlg.as_mut() {
                    d.pick = true;
                }
            }
            Some(Go::Import) => self.start_import(None),
            Some(Go::Cancel) => {
                if let Some(run) = self
                    .dialogs
                    .import_dlg
                    .as_ref()
                    .and_then(|d| d.run.as_ref())
                {
                    run.cancel.store(true, Ordering::Relaxed);
                }
            }
            Some(Go::Close) => self.dialogs.import_dlg = None,
            None => {}
        }
    }
}

/// "12.4 KB".
fn human_size(n: u64) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1_048_576 => format!("{:.1} KB", n as f64 / 1024.0),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

/// File column → target column (+ type) with an include box per row.
fn mapping_grid(
    ui: &mut egui::Ui,
    dlg: &mut ImportDialog,
    engine: Kind,
    tables: &[TableInfo],
    p: &Palette,
) {
    ui.label(RichText::new("Columns").size(FS_SMALL).color(p.text_faint));
    let target_cols: Vec<(String, String)> = dlg
        .existing_table(tables)
        .map(|t| {
            t.columns
                .iter()
                .map(|c| (c.name.clone(), c.data_type.clone()))
                .collect()
        })
        .unwrap_or_default();
    let new_table = dlg.new_table;
    egui::Frame::new()
        .fill(p.surface2)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(4)
        .inner_margin(Margin::same(S2 as i8))
        .show(ui, |ui| {
            ui.set_min_width(620.0);
            egui::ScrollArea::vertical()
                .id_salt("import_map")
                .max_height(128.0)
                .show(ui, |ui| {
                    egui::Grid::new("import_map_grid")
                        .num_columns(5)
                        .spacing([S2, 3.0])
                        .striped(false)
                        .show(ui, |ui| {
                            for h in ["", "file column", "guess", "→ column", "type"] {
                                ui.label(RichText::new(h).size(FS_SMALL).color(p.text_faint));
                            }
                            ui.end_row();
                            for (i, c) in dlg.cols.iter_mut().enumerate() {
                                ui.checkbox(&mut c.include, "");
                                ui.label(RichText::new(&c.file_name).color(if c.include {
                                    p.text
                                } else {
                                    p.text_faint
                                }));
                                let null = if c.guess.nullable { " · null" } else { "" };
                                ui.label(
                                    RichText::new(format!("{}{null}", c.guess.guess.label()))
                                        .size(FS_SMALL)
                                        .color(p.text_dim),
                                );
                                if new_table {
                                    ui.add_enabled_ui(c.include, |ui| {
                                        ui.add_sized(
                                            [170.0, 20.0],
                                            egui::TextEdit::singleline(&mut c.target)
                                                .font(TextStyle::Monospace),
                                        )
                                    });
                                    ui.add_enabled_ui(c.include, |ui| {
                                        egui::ComboBox::from_id_salt(("import_type", i))
                                            .selected_text(c.type_name.clone())
                                            .width(140.0)
                                            .show_ui(ui, |ui| {
                                                for t in imp::type_choices(engine) {
                                                    ui.selectable_value(
                                                        &mut c.type_name,
                                                        (*t).to_owned(),
                                                        *t,
                                                    );
                                                }
                                            });
                                    });
                                } else {
                                    ui.add_enabled_ui(c.include, |ui| {
                                        egui::ComboBox::from_id_salt(("import_target", i))
                                            .selected_text(if c.target.is_empty() {
                                                "(skip)".to_owned()
                                            } else {
                                                c.target.clone()
                                            })
                                            .width(170.0)
                                            .show_ui(ui, |ui| {
                                                for (n, ty) in &target_cols {
                                                    if ui
                                                        .selectable_label(c.target == *n, n)
                                                        .clicked()
                                                    {
                                                        c.target = n.clone();
                                                        c.type_name = ty.clone();
                                                    }
                                                }
                                            });
                                    });
                                    ui.label(
                                        RichText::new(&c.type_name)
                                            .monospace()
                                            .size(FS_SMALL)
                                            .color(p.text_faint),
                                    );
                                }
                                ui.end_row();
                            }
                        });
                });
        });
}

/// The first data rows of the included columns.
fn preview_grid(ui: &mut egui::Ui, dlg: &ImportDialog, p: &Palette) {
    let total = match dlg.total {
        Some(n) => format!(" of {}", with_commas(n)),
        None => " (file larger than the sample)".into(),
    };
    ui.label(
        RichText::new(format!("Preview ({PREVIEW_ROWS} rows{total})"))
            .size(FS_SMALL)
            .color(p.text_faint),
    );
    let skip = usize::from(dlg.csv.header);
    let cols: Vec<usize> = (0..dlg.cols.len())
        .filter(|&i| dlg.cols[i].include)
        .collect();
    egui::Frame::new()
        .fill(p.surface2)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(4)
        .inner_margin(Margin::same(S2 as i8))
        .show(ui, |ui| {
            ui.set_min_width(620.0);
            egui::ScrollArea::both()
                .id_salt("import_preview")
                .max_height(186.0)
                .show(ui, |ui| {
                    egui::Grid::new("import_preview_grid")
                        .num_columns(cols.len())
                        .spacing([S3, 0.0])
                        .show(ui, |ui| {
                            for &i in &cols {
                                let c = &dlg.cols[i];
                                let name = if c.target.is_empty() {
                                    &c.file_name
                                } else {
                                    &c.target
                                };
                                ui.label(RichText::new(name).strong().size(12.0));
                            }
                            ui.end_row();
                            for rec in dlg.records.iter().skip(skip).take(PREVIEW_ROWS) {
                                for &i in &cols {
                                    let v = rec.get(i).map(String::as_str).unwrap_or("");
                                    if v.is_empty() || v == dlg.csv.null_text {
                                        ui.label(
                                            RichText::new("NULL")
                                                .monospace()
                                                .size(11.5)
                                                .color(p.text_faint),
                                        );
                                    } else {
                                        let short: String =
                                            dbreak_core::text::clip_chars(v, 40).to_owned();
                                        ui.label(RichText::new(short).monospace().size(11.5));
                                    }
                                }
                                ui.end_row();
                            }
                        });
                });
        });
}

/// What an import that did not finish left behind, in words; `None` when it
/// finished. A connection lost under it leaves the outcome open (the
/// driver's note in `error` says so), so nothing is promised then.
fn undone_import(error: Option<&str>, cancelled: bool, table_stays: bool) -> Option<String> {
    let table = if table_stays {
        " The new, empty table stays: this engine cannot undo CREATE TABLE."
    } else {
        ""
    };
    match error {
        Some(e)
            if e.contains(dbreak_driver::LOST_NOT_RETRIED)
                || e.contains(dbreak_driver::LOST_COMMIT_UNKNOWN) =>
        {
            Some(format!("Import failed: {e}"))
        }
        Some(e) => Some(format!("Import failed, no rows were written: {e}{table}")),
        None if cancelled => Some(format!("Import cancelled: rolled back.{table}")),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unfinished_import_says_what_is_left() {
        assert_eq!(undone_import(None, false, true), None);
        let m = undone_import(Some("bad row"), false, true).unwrap();
        assert!(
            m.contains("no rows were written") && m.contains("table stays"),
            "{m}"
        );
        let lost = format!("x\n{}", dbreak_driver::LOST_NOT_RETRIED);
        let m = undone_import(Some(&lost), false, false).unwrap();
        assert!(!m.contains("no rows were written"), "{m}");
        assert!(!undone_import(None, true, false).unwrap().contains("table"));
    }

    fn job(prelude: Vec<String>) -> imp::Job {
        imp::Job {
            path: PathBuf::from("x.csv"),
            csv: CsvOptions::default(),
            engine: Kind::Postgres,
            table: "public.menu".into(),
            columns: Vec::new(),
            prelude,
            copy: true,
            batch_rows: 500,
        }
    }

    /// S5a (#50): an import is gated like the console: a new table or
    /// TRUNCATE is DDL (refused in read-write), the rows are DML (asked in
    /// read-write, even with "don't ask again").
    #[test]
    fn an_import_goes_through_the_access_mode() {
        let d = db::dialect(Kind::Postgres);
        let rw = wsp::AccessMode::ReadWrite;
        let new_table = import_statements(&job(vec!["create table public.menu (id int)".into()]));
        assert!(
            sources::access_refusal(
                d,
                rw,
                "dev",
                Group::Dev,
                &new_table.iter().map(String::as_str).collect::<Vec<_>>()
            )
            .is_some()
        );
        let truncate = import_statements(&job(vec!["truncate table public.menu".into()]));
        let texts: Vec<&str> = truncate.iter().map(String::as_str).collect();
        assert!(sources::access_refusal(d, rw, "dev", Group::Dev, &texts).is_some());
        assert!(
            sources::access_refusal(d, wsp::AccessMode::Full, "dev", Group::Dev, &texts).is_none()
        );
        let rows = import_statements(&job(Vec::new()));
        let texts: Vec<&str> = rows.iter().map(String::as_str).collect();
        assert!(sources::access_refusal(d, rw, "dev", Group::Dev, &texts).is_none());
        let count = |mode: wsp::AccessMode, texts: &[&str]| {
            texts
                .iter()
                .filter(|t| mode.confirms(d.class_of(t)))
                .count()
        };
        // Read-write: the rows ask, "don't ask again" cannot silence it.
        assert_eq!(
            import_asks(Group::Dev, true, rw, count(rw, &texts)),
            (true, false)
        );
        // Full on dev: plain rows run; a TRUNCATE asks unless silenced.
        let full = wsp::AccessMode::Full;
        assert_eq!(
            import_asks(Group::Dev, false, full, count(full, &texts)),
            (false, true)
        );
        let trunc: Vec<&str> = truncate.iter().map(String::as_str).collect();
        assert_eq!(
            import_asks(Group::Dev, false, full, count(full, &trunc)),
            (true, true)
        );
        assert_eq!(
            import_asks(Group::Dev, true, full, count(full, &trunc)),
            (false, true)
        );
        // Prod always asks, never offers "don't ask again".
        assert_eq!(import_asks(Group::Prod, true, full, 0), (true, false));
    }

    fn table() -> TableInfo {
        let col = |n: &str, t: &str| ColumnInfo {
            name: n.into(),
            data_type: t.into(),
            nullable: true,
            ..Default::default()
        };
        TableInfo {
            schema: "public".into(),
            name: "menu".into(),
            kind: "TABLE".into(),
            columns: vec![
                col("id", "integer"),
                col("name", "text"),
                col("price", "numeric(8,2)"),
            ],
            ..Default::default()
        }
    }

    fn dialog(raw: &str, into: ImportInto) -> ImportDialog {
        let mut d = ImportDialog::new("src".into(), into);
        d.raw = raw.into();
        d.path = Some(PathBuf::from("demo/x.csv"));
        d.name = "x".into();
        let s = imp::sniff(raw);
        d.csv.delimiter = s.delimiter;
        d.csv.header = s.header;
        d.reparse(Kind::Postgres, &[table()]);
        d
    }

    #[test]
    fn new_table_job_creates_then_copies() {
        let d = dialog(
            "id,ชื่อ,price\n1,ข้าว,45.5\n2,,39\n",
            ImportInto::NewIn("public".into()),
        );
        assert_eq!(d.total, Some(2));
        let j = d.job(Kind::Postgres).unwrap();
        assert!(j.copy);
        assert_eq!(
            j.prelude,
            vec!["create table public.x (\n    id integer not null,\n    \"ชื่อ\" text,\n    price numeric not null\n)".to_owned()]
        );
    }

    #[test]
    fn existing_table_maps_by_name_and_skips_unknown_columns() {
        let mut d = dialog(
            "NAME,price,colour\nToast,39,red\n",
            ImportInto::Table("public".into(), "menu".into()),
        );
        let m: Vec<(&str, bool)> = d
            .cols
            .iter()
            .map(|c| (c.target.as_str(), c.include))
            .collect();
        assert_eq!(m, vec![("name", true), ("price", true), ("", false)]);
        d.truncate = true;
        let j = d.job(Kind::Postgres).unwrap();
        assert_eq!(j.prelude, vec!["truncate table public.menu".to_owned()]);
        assert_eq!(j.columns[1].type_name, "numeric(8,2)");
    }

    #[test]
    fn mapping_errors_are_reported() {
        let mut d = dialog("a,b\n1,2\n", ImportInto::NewIn("public".into()));
        d.cols[1].target = "A".into();
        assert_eq!(d.job(Kind::Postgres).unwrap_err(), "A is mapped twice");
        for c in &mut d.cols {
            c.include = false;
        }
        assert_eq!(
            d.job(Kind::Postgres).unwrap_err(),
            "include at least one column"
        );
    }

    #[test]
    fn csv_paths_and_labels() {
        assert!(is_csv_path(Path::new("a/B.CSV")));
        assert!(!is_csv_path(Path::new("a/b.sql")));
        assert_eq!(
            path_label(Path::new("demo/import-sample.csv")),
            "demo/import-sample.csv"
        );
        assert_eq!(human_size(2048), "2.0 KB");
    }
}
