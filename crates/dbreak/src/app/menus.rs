//! W2b: the explorer's right-click menus, four levels (data source, schema,
//! table / view, column), and what their entries do that the palette did not
//! do already: rename, export one table or a whole schema, filter by a
//! column, copy names and URLs, the read-only Properties window.
//!
//! The menus only push `ExplorerAct`s; `schema_tree` runs them after the
//! tree is drawn. Every write (Truncate / Drop / Rename / Delete source) goes
//! through the W1a confirmation dialog, and SQL ones through the prod guard
//! (`run_checked`).

use egui::{Response, RichText};

use super::sources::{ExplorerAct, NodeKey};
use super::*;
use crate::workspace::Kind;

/// The Rename… window.
pub(super) struct RenameDlg {
    pub source: String,
    pub schema: String,
    pub name: String,
    pub new_name: String,
    pub focus: bool,
}

/// Which menu a `menus` demo holds open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum DemoMenu {
    Source,
    Schema,
    Table,
    Column,
}

/// `DBREAK_DEMO=menus[:source|schema|column]` → the menu it shows.
pub(super) fn demo_menu_of(mode: &str) -> Option<DemoMenu> {
    Some(match mode {
        "menus" | "menus:table" => DemoMenu::Table,
        "menus:source" => DemoMenu::Source,
        "menus:schema" => DemoMenu::Schema,
        "menus:column" => DemoMenu::Column,
        _ => return None,
    })
}

/// The table / column the `menus` demos open their menu on.
pub(super) const DEMO_TABLE: (&str, &str) = ("public", "menu");
pub(super) const DEMO_COLUMN: &str = "price";

/// `schema.table`, quoted for the dialect.
pub(super) fn qualified(d: &dyn db::Dialect, schema: &str, name: &str) -> String {
    format!("{}.{}", d.quote_ident(schema), d.quote_ident(name))
}

/// `ALTER TABLE … RENAME TO …` for an engine. MySQL moves an unqualified
/// target into the default database, so it gets the schema too; Postgres
/// and SQLite reject a qualified target.
pub(super) fn rename_sql(kind: Kind, schema: &str, old: &str, new: &str) -> String {
    let d = db::dialect(kind);
    let target = match kind {
        Kind::Mysql => qualified(d, schema, new),
        Kind::Postgres | Kind::Sqlite | Kind::Duckdb => d.quote_ident(new),
    };
    format!(
        "alter table {} rename to {target}",
        qualified(d, schema, old)
    )
}

/// What a new console for a schema starts with (not run): the engine's way
/// to make it the default schema.
pub(super) fn schema_console_text(kind: Kind, schema: &str) -> String {
    let d = db::dialect(kind);
    match kind {
        Kind::Postgres => format!("set search_path to {}, public;\n\n", d.quote_ident(schema)),
        Kind::Mysql => format!("use {};\n\n", d.quote_ident(schema)),
        Kind::Duckdb => format!("set schema = {};\n\n", d.literal(Some(schema))),
        Kind::Sqlite => String::new(),
    }
}

/// File for one table of an "Export all tables" run.
pub(super) fn schema_export_file(
    dir: &std::path::Path,
    schema: &str,
    table: &str,
) -> std::path::PathBuf {
    let safe = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    dir.join(format!("{}.{}.csv", safe(schema), safe(table)))
}

/// One menu entry; closes the menu when clicked.
fn item(ui: &mut egui::Ui, glyph: &str, label: &str) -> bool {
    let hit = ui.button(format!("{glyph}  {label}")).clicked();
    if hit {
        ui.close();
    }
    hit
}

/// X13: Refresh, with the explorer's chord beside it (⌘R / F5 while the
/// tree has the focus).
fn refresh_item(ui: &mut egui::Ui, key: &NodeKey, acts: &mut Vec<ExplorerAct>) {
    let keys = crate::keymap::label(ui.ctx(), crate::keymap::Cmd::ExplorerRefresh);
    let hit = ui
        .add(egui::Button::new(format!("{}  Refresh", icon::ARROWS_CLOCKWISE)).shortcut_text(keys))
        .clicked();
    if hit {
        ui.close();
        acts.push(ExplorerAct::Refresh(key.clone()));
    }
}

/// A red entry (writes).
fn danger_item(ui: &mut egui::Ui, glyph: &str, label: &str) -> bool {
    let p = pal(ui);
    let hit = ui
        .button(RichText::new(format!("{glyph}  {label}")).color(p.danger))
        .clicked();
    if hit {
        ui.close();
    }
    hit
}

/// Right-click menu on `r`; `force` holds it open below the row (demos).
pub(super) fn menu_on(r: &Response, force: bool, add: impl FnOnce(&mut egui::Ui)) {
    if force {
        // Where a right-click on the row would open it.
        let at = r.rect.left_center() + egui::vec2(60.0, 0.0);
        egui::Popup::menu(r).open(true).at_position(at).show(|ui| {
            ui.set_min_width(230.0);
            add(ui);
        });
    } else {
        r.context_menu(|ui| {
            ui.set_min_width(230.0);
            add(ui);
        });
    }
}

impl DBreakApp {
    /// The menu a `menus` demo holds open, once its tree is on screen.
    pub(super) fn demo_menu(&self) -> Option<DemoMenu> {
        if self.demo_state == DemoStep::Start {
            return None;
        }
        demo_menu_of(self.demo.as_deref()?)
    }

    // ------------------------------------------------------------ menus

    /// X12: the menu of a database of a server source that is not open yet.
    pub(super) fn database_menu(
        &self,
        ui: &mut egui::Ui,
        si: usize,
        db: &str,
        key: &NodeKey,
        acts: &mut Vec<ExplorerAct>,
    ) {
        if item(ui, icon::TREE_VIEW, "Open") {
            acts.push(ExplorerAct::SetOpen(key.clone(), true));
        }
        if item(ui, icon::FILE_SQL, "New console") {
            acts.push(ExplorerAct::DatabaseConsole(si, db.to_owned()));
        }
        if item(ui, icon::COPY_SIMPLE, "Copy name") {
            acts.push(ExplorerAct::Copy(db.to_owned(), "database name"));
        }
        ui.separator();
        refresh_item(ui, key, acts);
    }

    pub(super) fn source_menu(&self, ui: &mut egui::Ui, si: usize, acts: &mut Vec<ExplorerAct>) {
        let s = &self.sources[si];
        // X12: a database of a server source is edited, kept and deleted
        // with its server; here it can only be closed.
        let child = s.parent.is_some();
        if s.connected.is_some() || s.connecting {
            if item(ui, icon::PLUGS, "Disconnect") {
                acts.push(ExplorerAct::Disconnect(si));
            }
        } else if item(ui, icon::PLUGS_CONNECTED, "Connect") {
            acts.push(ExplorerAct::Connect(si));
        }
        if item(ui, icon::FILE_SQL, "New console") {
            acts.push(ExplorerAct::NewConsole(si));
        }
        refresh_item(ui, &s.node_key(), acts);
        // X18: which schemas / tables (databases) the explorer shows.
        if item(ui, icon::FUNNEL_SIMPLE, "Choose what to show…") {
            let at = ui
                .ctx()
                .input(|i| i.pointer.latest_pos())
                .unwrap_or(egui::pos2(80.0, 120.0));
            acts.push(ExplorerAct::PickShown(si, at));
        }
        // X18: folders and order (saved sources at the root only).
        if s.saved && !child {
            ui.separator();
            self.move_to_folder_menu(ui, si, acts);
        }
        ui.separator();
        if item(
            ui,
            icon::PENCIL_SIMPLE,
            if child { "Edit server…" } else { "Edit…" },
        ) {
            acts.push(ExplorerAct::Edit(si));
        }
        if !child && item(ui, icon::COPY_SIMPLE, "Duplicate…") {
            acts.push(ExplorerAct::Duplicate(si));
        }
        if item(ui, icon::LINK_SIMPLE, "Copy URL") {
            acts.push(ExplorerAct::Copy(s.ds.url(), "URL (no password)"));
        }
        ui.separator();
        if item(ui, icon::TERMINAL, "Open terminal here") {
            acts.push(ExplorerAct::Terminal(si));
        }
        if item(ui, icon::ARROW_SQUARE_OUT, "Open in external terminal") {
            acts.push(ExplorerAct::ExternalTerminal(si));
        }
        if item(ui, icon::INFO, "Properties") {
            acts.push(ExplorerAct::Properties(si));
        }
        if item(ui, icon::GIT_DIFF, "Compare with…") {
            acts.push(ExplorerAct::Compare(si, None));
        }
        ui.separator();
        if child {
            if item(ui, icon::X, "Close database") {
                acts.push(ExplorerAct::CloseDatabase(si));
            }
        } else if danger_item(ui, icon::TRASH, "Delete…") {
            acts.push(ExplorerAct::Delete(si));
        }
    }

    pub(super) fn schema_menu(
        &self,
        ui: &mut egui::Ui,
        si: usize,
        schema: &str,
        acts: &mut Vec<ExplorerAct>,
    ) {
        if item(ui, icon::FILE_SQL, "New console") {
            acts.push(ExplorerAct::SchemaConsole(si, schema.to_owned()));
        }
        if item(ui, icon::GRAPH, "ERD of schema") {
            acts.push(ExplorerAct::Erd(
                si,
                erd::Scope::Schema(schema.to_owned()),
                None,
            ));
        }
        if item(ui, icon::GIT_DIFF, "Compare with…") {
            acts.push(ExplorerAct::Compare(si, Some(schema.to_owned())));
        }
        if item(ui, icon::EXPORT, "Export all tables…") {
            acts.push(ExplorerAct::ExportSchema(si, schema.to_owned()));
        }
        if item(ui, icon::UPLOAD_SIMPLE, "Import from CSV…") {
            acts.push(ExplorerAct::Import(
                si,
                import_dialog::ImportInto::NewIn(schema.to_owned()),
            ));
        }
        ui.separator();
        if item(ui, icon::COPY_SIMPLE, "Copy name") {
            acts.push(ExplorerAct::Copy(schema.to_owned(), "schema name"));
        }
        let key = NodeKey::Schema(self.sources[si].ds.id.clone(), schema.to_owned());
        refresh_item(ui, &key, acts);
    }

    pub(super) fn table_menu(
        &self,
        ui: &mut egui::Ui,
        si: usize,
        t: &TableInfo,
        acts: &mut Vec<ExplorerAct>,
    ) {
        let d = db::dialect(self.sources[si].ds.kind);
        let (s, n) = (t.schema.clone(), t.name.clone());
        let q = qualified(d, &s, &n);
        if item(ui, icon::TABLE, "Open") {
            acts.push(ExplorerAct::OpenTable(si, s.clone(), n.clone(), false));
        }
        if item(ui, icon::PLUS, "Open in new tab") {
            acts.push(ExplorerAct::OpenTable(si, s.clone(), n.clone(), true));
        }
        if item(
            ui,
            icon::FILE_SQL,
            &format!("New console: select * from {n}"),
        ) {
            acts.push(ExplorerAct::ConsoleSelect(si, s.clone(), n.clone()));
        }
        ui.separator();
        if item(ui, icon::COPY_SIMPLE, "Copy name") {
            acts.push(ExplorerAct::Copy(n.clone(), "table name"));
        }
        if item(ui, icon::COPY, "Copy qualified name") {
            acts.push(ExplorerAct::Copy(q.clone(), "qualified name"));
        }
        if item(ui, icon::CLIPBOARD_TEXT, "Paste name into console") {
            acts.push(ExplorerAct::Paste(q));
        }
        ui.separator();
        if item(ui, icon::CODE, "Show DDL") {
            acts.push(ExplorerAct::Ddl(si, s.clone(), n.clone()));
        }
        if item(ui, icon::GRAPH, "Show in ERD") {
            acts.push(ExplorerAct::ErdTable(si, s.clone(), n.clone()));
        }
        if item(ui, icon::MAGNIFYING_GLASS, "Find usages") {
            acts.push(ExplorerAct::FindUsages(Some(s.clone()), n.clone()));
        }
        if item(ui, icon::GRAPH, "ERD of table + neighbours") {
            let key = format!("{s}.{n}");
            acts.push(ExplorerAct::Erd(
                si,
                erd::Scope::Focus {
                    table: key.clone(),
                    hops: 1,
                },
                Some(key),
            ));
        }
        // X17 (P5): off (with the reason) for a source hidden from agents.
        let ai_off = self.sources[si].ds.ai_off();
        let hit = ui
            .add_enabled(
                !ai_off,
                egui::Button::new(format!("{}  Describe for AI…", icon::SPARKLE)),
            )
            .on_disabled_hover_text("AI is off for this source: it is hidden from agents")
            .clicked();
        if hit {
            ui.close();
            acts.push(ExplorerAct::Describe(si, s.clone(), n.clone()));
        }
        ui.separator();
        if item(ui, icon::EXPORT, "Export data…") {
            acts.push(ExplorerAct::ExportTable(si, s.clone(), n.clone()));
        }
        if t.kind == "TABLE" && item(ui, icon::MAGIC_WAND, "Generate data…") {
            acts.push(ExplorerAct::Generate(si, s.clone(), n.clone()));
        }
        if t.kind == "TABLE" && item(ui, icon::UPLOAD_SIMPLE, "Import from CSV…") {
            acts.push(ExplorerAct::Import(
                si,
                import_dialog::ImportInto::Table(s.clone(), n.clone()),
            ));
        }
        if t.kind == "TABLE" {
            ui.separator();
            if danger_item(ui, icon::PENCIL_SIMPLE, "Rename…") {
                acts.push(ExplorerAct::Rename(si, s.clone(), n.clone()));
            }
            if danger_item(ui, icon::ERASER, "Truncate…") {
                acts.push(ExplorerAct::Danger(si, s.clone(), n.clone(), false));
            }
            if danger_item(ui, icon::TRASH, "Drop…") {
                acts.push(ExplorerAct::Danger(si, s.clone(), n.clone(), true));
            }
        }
        ui.separator();
        let key = NodeKey::Table(self.sources[si].ds.id.clone(), s, n);
        refresh_item(ui, &key, acts);
    }

    /// `key` is the column's node (its name is the last part).
    pub(super) fn column_menu(
        &self,
        ui: &mut egui::Ui,
        si: usize,
        t: &TableInfo,
        key: &NodeKey,
        acts: &mut Vec<ExplorerAct>,
    ) {
        let NodeKey::Column { column, .. } = key else {
            return;
        };
        if item(ui, icon::COPY_SIMPLE, "Copy name") {
            acts.push(ExplorerAct::Copy(column.to_owned(), "column name"));
        }
        if item(ui, icon::FUNNEL, "Filter by this column") {
            acts.push(ExplorerAct::FilterColumn(
                si,
                t.schema.clone(),
                t.name.clone(),
                column.to_owned(),
            ));
        }
        if item(ui, icon::GRAPH, "Show in ERD") {
            acts.push(ExplorerAct::ErdTable(si, t.schema.clone(), t.name.clone()));
        }
        if item(ui, icon::MAGNIFYING_GLASS, "Find usages") {
            acts.push(ExplorerAct::FindUsages(
                Some(t.name.clone()),
                column.to_owned(),
            ));
        }
        ui.separator();
        refresh_item(ui, key, acts);
    }

    // ---------------------------------------------------------- actions

    /// Open (or switch to) a table tab of source `si`; its uid.
    pub(super) fn open_table_of(
        &mut self,
        si: usize,
        schema: &str,
        name: &str,
        new_tab: bool,
    ) -> Option<u64> {
        let id = self.sources[si].ds.id.clone();
        if new_tab || !self.activate_table_tab(&id, schema, name) {
            self.table_host_for_source(si);
            self.open_table_new_tab(schema.to_owned(), name.to_owned());
        }
        self.focus_result
    }

    /// "New console: select * from t".
    pub(super) fn console_select(&mut self, si: usize, schema: &str, name: &str) {
        let d = db::dialect(self.sources[si].ds.kind);
        let id = self.sources[si].ds.id.clone();
        self.new_console_bound(&id);
        let text = format!("select * from {};\n", qualified(d, schema, name));
        let c = &mut self.consoles[self.active];
        let at = text.len() - 2;
        c.editor = text;
        c.cursor = Some(at..at);
    }

    /// Schema "New console": bound to the source, schema set as default (text).
    pub(super) fn schema_console(&mut self, si: usize, schema: &str) {
        let id = self.sources[si].ds.id.clone();
        let text = schema_console_text(self.sources[si].ds.kind, schema);
        self.new_console_bound(&id);
        let c = &mut self.consoles[self.active];
        let at = text.len();
        c.editor = text;
        c.cursor = Some(at..at);
    }

    /// "Show in ERD": the schema's diagram of that source, table selected.
    pub(super) fn erd_table(&mut self, si: usize, schema: &str, name: &str) {
        let id = self.sources[si].ds.id.clone();
        self.open_erd(
            &id,
            erd::Scope::Schema(schema.to_owned()),
            crate::ui::canvas::Mode::Diagram,
            Some(format!("{schema}.{name}")),
        );
    }

    /// "Export data…": the table's tab, then the Export window on the whole table.
    pub(super) fn export_table(&mut self, si: usize, schema: &str, name: &str) {
        if let Some(uid) = self.open_table_of(si, schema, name, false) {
            let mut dlg = export_dialog::ExportDialog::new(uid);
            dlg.scope = export_dialog::Scope::Whole;
            self.dialogs.export_dlg = Some(dlg);
        }
    }

    /// "Filter by this column": the table's tab with a draft chip on it.
    pub(super) fn filter_by_column(&mut self, si: usize, schema: &str, name: &str, column: &str) {
        if let Some(uid) = self.open_table_of(si, schema, name, false)
            && let Some((ci, ti)) = self.find_result(uid)
        {
            self.consoles[ci].tabs[ti].chip_draft.focus_col = Some(column.to_owned());
        }
    }

    /// "Export all tables…": one CSV per table (the Export window's
    /// defaults) into a picked folder, streamed through the source's console.
    pub(super) fn export_schema(&mut self, si: usize, schema: &str) {
        let tables: Vec<String> = self.sources[si]
            .tables
            .iter()
            .filter(|t| t.schema == schema)
            .map(|t| t.name.clone())
            .collect();
        if tables.is_empty() {
            self.notify(ToastKind::Info, format!("{schema}: no tables to export"));
            return;
        }
        let dir = if self.demo.is_some() || self.screenshot_path.is_some() {
            crate::env::export_dir()
        } else {
            let start = if self.export_dir.is_empty() {
                crate::env::export_dir()
            } else {
                std::path::PathBuf::from(&self.export_dir)
            };
            let Some(dir) = rfd::FileDialog::new()
                .set_title(format!("Export all tables of {schema} to…"))
                .set_directory(&start)
                .pick_folder()
            else {
                return;
            };
            self.export_dir = dir.to_string_lossy().into_owned();
            dir
        };
        let kind = self.sources[si].ds.kind;
        let d = db::dialect(kind);
        let ci = self.console_for_source(si);
        self.ensure_console(ci);
        let n = tables.len();
        for t in tables {
            let id = self.next_id;
            self.next_id += 1;
            let sql = format!("select * from {}", qualified(d, schema, &t));
            self.consoles[ci].db.send(Request::Export {
                id,
                sql,
                format: export::Format::Csv,
                opts: export::Options {
                    formula_guard: self.grid_prefs.formula_guard,
                    ..export::Options::default()
                },
                path: schema_export_file(&dir, schema, &t),
                fetch: 1000,
                cancel: Default::default(),
            });
        }
        let label = export::home_label(&dir);
        self.log(
            format!("> export {n} tables of {schema} as CSV → {label}"),
            false,
        );
        self.notify(
            ToastKind::Info,
            format!("Exporting {n} tables of {schema} → {label}"),
        );
    }

    /// "Rename…": ask for the new name.
    pub(super) fn start_rename(&mut self, si: usize, schema: &str, name: &str) {
        self.dialogs.rename_dlg = Some(RenameDlg {
            source: self.sources[si].ds.id.clone(),
            schema: schema.to_owned(),
            name: name.to_owned(),
            new_name: name.to_owned(),
            focus: true,
        });
    }

    pub(super) fn rename_window(&mut self, ctx: &egui::Context) {
        let Some(dlg) = self.dialogs.rename_dlg.as_mut() else {
            return;
        };
        let p = crate::ui::tokens::pal_ctx(ctx);
        let mut go: Option<bool> = None;
        egui::Window::new(format!("{}  Rename table", icon::PENCIL_SIMPLE))
            .id(egui::Id::unique("rename_table"))
            .fade_in(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, -80.0])
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(format!("{}.{}", dlg.schema, dlg.name))
                        .monospace()
                        .color(p.text_dim),
                );
                ui.add_space(S2);
                let r = ui.add(
                    egui::TextEdit::singleline(&mut dlg.new_name)
                        .hint_text(w::hint("new name"))
                        .desired_width(300.0)
                        .font(TextStyle::Monospace),
                );
                if dlg.focus {
                    r.request_focus();
                    dlg.focus = false;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    go = Some(true);
                }
                ui.add_space(S2);
                ui.horizontal(|ui| {
                    let ok = !dlg.new_name.trim().is_empty() && dlg.new_name.trim() != dlg.name;
                    if w::primary_button(ui, ok, icon::CHECK, "Rename…").clicked() {
                        go = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        go = Some(false);
                    }
                });
            });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            go = Some(false);
        }
        let Some(yes) = go else {
            return;
        };
        let Some(dlg) = self.dialogs.rename_dlg.take() else {
            return;
        };
        let new = dlg.new_name.trim().to_owned();
        if !yes || new.is_empty() || new == dlg.name {
            return;
        }
        let Some(si) = self.src_index(&dlg.source) else {
            return;
        };
        let text = rename_sql(self.sources[si].ds.kind, &dlg.schema, &dlg.name, &new);
        self.run_explorer_write(si, text, "Rename table?");
    }

    /// Explorer writes (Truncate / Drop / Rename): the source's console, the
    /// prod guard, the confirmation dialog (always), then a schema refresh.
    pub(super) fn run_explorer_write(&mut self, si: usize, text: String, title: &str) {
        let ci = self.console_for_source(si);
        let st = sql::Statement {
            range: 0..text.len(),
            text,
        };
        self.run_checked(vec![st], Check::Always);
        if let Some(c) = &mut self.dialogs.confirm {
            c.title = title.to_owned();
        }
        self.reload_after = Some((self.consoles[ci].uid, self.sources[si].ds.id.clone()));
    }

    /// Refresh the explorer once an explorer write has run (or was
    /// cancelled / refused).
    pub(super) fn tick_reload_after(&mut self) {
        let Some((uid, source)) = self.reload_after.clone() else {
            return;
        };
        if self.dialogs.confirm.is_some() {
            return;
        }
        let Some(ci) = self.find_console(uid) else {
            self.reload_after = None;
            return;
        };
        let c = &self.consoles[ci];
        if c.chain_id.is_some() || !c.queue.is_empty() {
            return;
        }
        self.reload_after = None;
        if let Some(si) = self.src_index(&source) {
            self.reload_schema(si);
        }
    }

    /// "Delete…" on a data source: the confirmation dialog.
    pub(super) fn request_delete_source(&mut self, si: usize) {
        let ds = &self.sources[si].ds;
        let risks = self.source_tx_risks(&ds.id);
        self.dialogs.confirm = Some(Confirm {
            what: confirm::ConfirmWhat::DeleteSource { id: ds.id.clone() },
            title: "Delete data source?".into(),
            reason: format!(
                "Remove {} from this workspace and forget its saved password. \
                 The database itself is not touched.{}",
                ds.name,
                if risks.is_empty() {
                    String::new()
                } else {
                    format!(" Rolled back with it: {}.", risks.join("; "))
                }
            ),
            sql: format!(
                "-- removed from workspace.toml\n{} ({}, {})",
                ds.name,
                ds.kind.label(),
                ds.label()
            ),
            rows: None,
            source_id: ds.id.clone(),
            findings: Vec::new(),
            offer_skip: false,
            skip: false,
        });
    }

    /// Read-only summary of a data source.
    pub(super) fn properties_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.dialogs.props_source.clone() else {
            return;
        };
        let Some(si) = self.src_index(&id) else {
            self.dialogs.props_source = None;
            return;
        };
        let p = crate::ui::tokens::pal_ctx(ctx);
        let s = &self.sources[si];
        let ds = &s.ds;
        let mut rows: Vec<(&str, String)> = vec![
            ("Name", ds.name.clone()),
            ("Engine", ds.kind.label().to_owned()),
            ("Group", ds.group.label().to_owned()),
        ];
        if ds.kind.networked() {
            rows.push(("Host", ds.host.clone()));
            rows.push(("Port", ds.port.to_string()));
            rows.push(("User", ds.user.clone()));
            rows.push((
                "Database",
                if ds.server_level() {
                    "(none: the whole server; databases listed under it)".into()
                } else {
                    ds.database.clone()
                },
            ));
            rows.push(("TLS", ds.ssl.label().to_owned()));
            rows.push((
                "SSH tunnel",
                match &ds.ssh {
                    Some(t) => format!("{}@{}:{}", t.user, t.host, t.port),
                    None => "none".into(),
                },
            ));
        } else {
            rows.push(("File", crate::workspace::file_label(&ds.path)));
        }
        rows.push(("URL", ds.url()));
        rows.push(("Access", ds.access().label().to_owned()));
        rows.push((
            "Confirmations",
            if ds.no_confirm && ds.group != Group::Prod {
                "off"
            } else {
                "on"
            }
            .into(),
        ));
        if !ds.pre_connect.is_empty() {
            rows.push(("Pre-connect", ds.pre_connect.clone()));
        }
        rows.push((
            "Saved",
            if s.saved {
                "workspace.toml".into()
            } else if let Some(p) = self.parent_index(si) {
                format!(
                    "no (a database of {}; its settings are the server's)",
                    self.sources[p].ds.name
                )
            } else {
                "no (environment / demo)".into()
            },
        ));
        rows.push((
            "Status",
            match (&s.connected, &s.failed) {
                (Some(c), _) => format!("connected · {c}"),
                (None, Some(_)) => "connect failed".into(),
                _ if s.connecting => "connecting…".into(),
                _ => "not connected".into(),
            },
        ));
        rows.push(("Tables", s.tables.len().to_string()));
        let mut open = true;
        let mut close = false;
        egui::Window::new(format!("{}  Properties · {}", icon::INFO, ds.name))
            .id(egui::Id::unique("source_props"))
            .open(&mut open)
            .fade_in(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                egui::Grid::new("props_grid")
                    .num_columns(2)
                    .spacing([S3, S1 + 2.0])
                    .show(ui, |ui| {
                        for (k, v) in &rows {
                            ui.label(RichText::new(*k).color(p.text_dim));
                            ui.add(egui::Label::new(RichText::new(v).monospace()).selectable(true));
                            ui.end_row();
                        }
                    });
                ui.add_space(S2);
                ui.label(
                    RichText::new(
                        "Read-only. Edit… changes the data source; no password is shown.",
                    )
                    .size(FS_SMALL)
                    .color(p.text_faint),
                );
                ui.add_space(S1);
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        if !open || close || ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.dialogs.props_source = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_follows_the_dialect() {
        assert_eq!(
            rename_sql(Kind::Postgres, "public", "menu", "menus"),
            "alter table public.menu rename to menus"
        );
        assert_eq!(
            rename_sql(Kind::Postgres, "public", "menu", "Menu Items"),
            r#"alter table public.menu rename to "Menu Items""#
        );
        assert_eq!(
            rename_sql(Kind::Sqlite, "main", "orders", "order items"),
            r#"alter table main.orders rename to "order items""#
        );
        assert_eq!(
            rename_sql(Kind::Mysql, "shop", "menu", "menus"),
            "alter table shop.menu rename to shop.menus"
        );
        assert_eq!(
            rename_sql(Kind::Mysql, "shop", "menu", "order items"),
            "alter table shop.menu rename to shop.`order items`"
        );
    }

    #[test]
    fn schema_console_sets_the_default_schema_as_text() {
        assert_eq!(
            schema_console_text(Kind::Postgres, "shop"),
            "set search_path to shop, public;\n\n"
        );
        assert_eq!(schema_console_text(Kind::Mysql, "shop"), "use shop;\n\n");
        assert_eq!(schema_console_text(Kind::Sqlite, "main"), "");
    }

    #[test]
    fn schema_export_files_are_one_per_table() {
        let dir = std::path::Path::new("out");
        assert_eq!(
            schema_export_file(dir, "shop", "order items"),
            dir.join("shop.order_items.csv")
        );
        assert_eq!(
            schema_export_file(dir, "public", "../menu"),
            dir.join("public.___menu.csv")
        );
    }

    #[test]
    fn demo_modes_pick_a_menu() {
        assert_eq!(demo_menu_of("menus"), Some(DemoMenu::Table));
        assert_eq!(demo_menu_of("menus:source"), Some(DemoMenu::Source));
        assert_eq!(demo_menu_of("menus:column"), Some(DemoMenu::Column));
        assert_eq!(demo_menu_of("menu"), None);
    }
}
