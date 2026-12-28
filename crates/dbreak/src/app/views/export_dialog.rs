//! W1a: the Export window — format, scope, per-format options, destination
//! (file via the native save dialog / clipboard / new console), a 5-row
//! preview, and a one-click "Downloads" shortcut. ERD exports use the same
//! destination picker (`pick_save_path`).

use std::path::PathBuf;

use egui::RichText;

use super::*;
use crate::export::{Format, Options};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Scope {
    /// The rows on screen.
    Page,
    /// Every row, streamed through a server-side cursor (file only).
    Whole,
    /// The selected rows of the page (all columns).
    Selected,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Dest {
    File,
    Clipboard,
    /// SQL formats: the statements in a new console.
    Console,
}

pub(super) struct ExportDialog {
    /// Result tab uid.
    pub result: u64,
    pub format: usize,
    pub scope: Scope,
    pub dest: Dest,
    pub opts: Options,
    /// The delimiter as typed (one character; `\t` accepted).
    pub delimiter: String,
    /// X9: "export N rows ≈ size?" asked before a whole-result export when
    /// more rows exist than are loaded.
    pub ask: Option<ExportAsk>,
}

pub(super) struct ExportAsk {
    /// `None` while the engine is asked; `Some(None)`: it gives no estimate.
    pub estimate: Option<Option<u64>>,
    pub loaded: usize,
    /// Size of one loaded row in the chosen format.
    pub bytes_per_row: f64,
    /// Asked from "Save to Downloads" (else the save dialog follows).
    pub downloads: bool,
}

/// X14: delimiters offered by the CSV delimiter combo (`\t` = tab).
const DELIMITERS: &[&str] = &[",", ";", "|", "\\t"];

/// X14: NULL spellings offered by the "null as" combo (empty = the hint).
const NULL_AS: &[&str] = &["NULL", "null", "\\N"];

/// The question in front of a big export: `Export about 1,204,000 rows
/// (≈ 310 MB)?`.
pub(super) fn ask_text(a: &ExportAsk) -> String {
    match a.estimate {
        None => "Asking the database how many rows there are…".to_owned(),
        Some(Some(n)) => format!(
            "Export about {} rows (≈ {})? Only {} are loaded now.",
            with_commas(n as usize),
            dbreak_core::datanav::human_bytes((n as f64 * a.bytes_per_row) as i64),
            with_commas(a.loaded)
        ),
        Some(None) => format!(
            "Export every row? The database gives no estimate; {} are loaded now \
             (≈ {} per 1,000 rows).",
            with_commas(a.loaded),
            dbreak_core::datanav::human_bytes((a.bytes_per_row * 1000.0) as i64)
        ),
    }
}

impl ExportDialog {
    pub fn new(result: u64) -> Self {
        Self {
            result,
            format: 0,
            scope: Scope::Page,
            dest: Dest::File,
            opts: Options::default(),
            delimiter: ",".into(),
            ask: None,
        }
    }
}

/// What the dialog decided this frame.
enum Go {
    /// Write with the chosen destination.
    Export,
    /// Straight to the Downloads folder (today's one-click behaviour).
    Downloads,
    /// X9: answered yes to the "export N rows?" question.
    Confirmed,
    /// X9: back from the question to the options.
    Back,
    Close,
}

/// Formats offered for a result: SQL UPDATE only with a primary key.
fn formats(t: &ResultTab) -> Vec<Format> {
    let table = t
        .table()
        .map(|(s, n, _)| format!("{s}.{n}"))
        .unwrap_or_else(|| "my_table".to_owned());
    let mut v = vec![
        Format::Csv,
        Format::Tsv,
        Format::Json,
        Format::Insert(table.clone()),
    ];
    if let Some(keys) = t.pk.clone().filter(|k| !k.is_empty()) {
        v.push(Format::Update { table, keys });
    }
    v.push(Format::Markdown);
    v.push(Format::Xlsx);
    v
}

/// Destinations a format / scope combination allows.
pub(super) fn dest_allowed(format: &Format, scope: Scope, dest: Dest) -> bool {
    match dest {
        Dest::File => true,
        Dest::Clipboard => format.is_text() && scope != Scope::Whole,
        Dest::Console => format.is_sql() && scope != Scope::Whole,
    }
}

/// Page rows of a scope (whole result: the page, for the preview), without
/// the hidden row-id column.
fn scope_rows(t: &ResultTab, scope: Scope) -> (Vec<db::Column>, Vec<Vec<Option<String>>>) {
    let Some(page) = t.page.as_ref() else {
        return (Vec::new(), Vec::new());
    };
    let hidden = t.hidden_col();
    let keep = |row: dbreak_core::model::RowRef<'_>| -> Vec<Option<String>> {
        row.cells()
            .enumerate()
            .filter(|(i, _)| Some(*i) != hidden)
            .map(|(_, v)| v.map(std::borrow::Cow::into_owned))
            .collect()
    };
    let columns = page
        .columns
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != hidden)
        .map(|(_, c)| c.clone())
        .collect();
    let rows: Vec<Vec<Option<String>>> = match (scope, t.selected) {
        (Scope::Selected, Some((a, _))) => {
            let b = t.sel_end.map(|(r, _)| r).unwrap_or(a);
            page.rows
                .iter()
                .skip(a.min(b))
                .take(a.max(b) - a.min(b) + 1)
                .map(keep)
                .collect()
        }
        (Scope::Selected, None) => Vec::new(),
        _ => page.rows.iter().map(keep).collect(),
    };
    (columns, rows)
}

impl DBreakApp {
    /// X9: ask before a whole-result export: the engine's estimate (EXPLAIN
    /// on the session, answered through `Aux::ExportEstimate`) and the size
    /// of one loaded row in `format`.
    pub(super) fn begin_export_ask(
        &mut self,
        ci: usize,
        ti: usize,
        dlg: &mut ExportDialog,
        format: &Format,
        downloads: bool,
    ) {
        let t = &self.consoles[ci].tabs[ti];
        let uid = t.uid;
        let (columns, rows) = scope_rows(t, Scope::Page);
        let size = export::render(self.dialect_of(ci), format, &dlg.opts, &columns, &rows)
            .map(|b| b.len())
            .unwrap_or(0);
        let loaded = rows.len();
        let d = self.dialect_of(ci);
        let explain = d.explain(&t.base_select(d), false);
        // PostgreSQL aborts a transaction on any error: no EXPLAIN there.
        let in_tx = self.consoles[ci].in_tx && d.error_aborts_tx();
        let asked = match explain {
            Some(sql) if !in_tx && self.tab_refusal(ci, ti, &sql).is_none() => {
                self.send_aux(ci, sql, navigate::Aux::ExportEstimate { uid });
                None
            }
            _ => Some(None),
        };
        dlg.ask = Some(ExportAsk {
            estimate: asked,
            loaded,
            bytes_per_row: size as f64 / loaded.max(1) as f64,
            downloads,
        });
    }

    pub(super) fn open_export_dialog(&mut self, result: u64) {
        let mut dlg = ExportDialog::new(result);
        dlg.opts.formula_guard = self.grid_prefs.formula_guard;
        self.dialogs.export_dlg = Some(dlg);
    }

    /// Native "save as" starting in the remembered export folder; the folder
    /// of the chosen file is remembered (settings.json). None = cancelled.
    /// Demo / screenshot runs never open it: they get the default file.
    pub(super) fn pick_save_path(&mut self, name: &str, ext: &str) -> Option<PathBuf> {
        let default = export::file_path(&crate::env::export_dir(), name, ext);
        if self.demo.is_some() || self.screenshot_path.is_some() {
            return Some(default);
        }
        let file_name = default.file_name()?.to_string_lossy().into_owned();
        let dir = if self.export_dir.is_empty() {
            crate::env::export_dir()
        } else {
            PathBuf::from(&self.export_dir)
        };
        let path = rfd::FileDialog::new()
            .set_directory(&dir)
            .set_file_name(&file_name)
            .add_filter(ext, &[ext])
            .save_file()?;
        if let Some(parent) = path.parent() {
            self.export_dir = parent.to_string_lossy().into_owned();
        }
        Some(path)
    }

    pub(super) fn export_window(&mut self, ctx: &egui::Context) {
        let Some(uid) = self.dialogs.export_dlg.as_ref().map(|d| d.result) else {
            return;
        };
        let Some((ci, ti)) = self.find_result(uid) else {
            self.dialogs.export_dlg = None;
            return;
        };
        let dialect = self.dialect_of(ci);
        let Some(dlg) = self.dialogs.export_dlg.as_mut() else {
            return;
        };
        let t = &self.consoles[ci].tabs[ti];
        let p = crate::ui::tokens::pal_ctx(ctx);
        let fmts = formats(t);
        dlg.format = dlg.format.min(fmts.len() - 1);
        let has_selection = t.selected.is_some();
        let title = t.title.clone();
        let mut go: Option<Go> = None;
        let shown = crate::ui::dialog::modal(
            ctx,
            "export",
            icon::EXPORT,
            "Export",
            crate::ui::dialog::W_M,
            false,
            |ui| {
                ui.label(RichText::new(&title).size(FS_SMALL).color(p.text_dim));
                ui.add_space(S2);
                egui::Grid::new("export_grid")
                    .num_columns(2)
                    .spacing([S3, S2])
                    .show(ui, |ui| {
                        ui.label("Format");
                        egui::ComboBox::from_id_salt("export_format")
                            .selected_text(fmts[dlg.format].label())
                            .width(200.0)
                            .show_ui(ui, |ui| {
                                for (i, f) in fmts.iter().enumerate() {
                                    ui.selectable_value(&mut dlg.format, i, f.label());
                                }
                            });
                        ui.end_row();

                        ui.label("Rows");
                        w::segmented(
                            ui,
                            &mut dlg.scope,
                            &[
                                (Scope::Page, "Current page", true, ""),
                                (
                                    Scope::Whole,
                                    "Whole result",
                                    true,
                                    "every row, streamed through a server-side cursor to a file",
                                ),
                                (
                                    Scope::Selected,
                                    "Selected rows",
                                    has_selection,
                                    if has_selection {
                                        ""
                                    } else {
                                        "select cells in the grid first"
                                    },
                                ),
                            ],
                        );
                        ui.end_row();

                        let f = &fmts[dlg.format];
                        ui.label("Options");
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if *f == Format::Csv {
                                    ui.label(RichText::new("delimiter").color(p.text_dim));
                                    // X14: the usual ones to pick, any one character
                                    // (or `\t`) to type.
                                    let at = DELIMITERS.iter().position(|d| *d == dlg.delimiter);
                                    w::combo_text(
                                        ui,
                                        "export_delimiter",
                                        &mut dlg.delimiter,
                                        DELIMITERS,
                                        at,
                                        58.0,
                                        ",",
                                    );
                                    if dlg.delimiter.chars().count() > 2 {
                                        dlg.delimiter = dlg.delimiter.chars().take(2).collect();
                                    }
                                }
                                if matches!(f, Format::Csv | Format::Tsv | Format::Xlsx) {
                                    ui.checkbox(&mut dlg.opts.header, "header row");
                                }
                                if matches!(f, Format::Csv | Format::Tsv) {
                                    ui.checkbox(&mut dlg.opts.quote_all, "quote all");
                                    // #21: `'` before text a spreadsheet would
                                    // run as a formula; default from settings.
                                    ui.checkbox(&mut dlg.opts.formula_guard, "guard formulas")
                                        .on_hover_text(
                                            "Put ' before text starting with = + - @ \
                                             so a spreadsheet does not run it",
                                        );
                                }
                            });
                            ui.horizontal(|ui| {
                                if matches!(
                                    f,
                                    Format::Csv | Format::Tsv | Format::Markdown | Format::Xlsx
                                ) {
                                    ui.label(RichText::new("null as").color(p.text_dim));
                                    let at = NULL_AS.iter().position(|n| *n == dlg.opts.null_as);
                                    w::combo_text(
                                        ui,
                                        "export_null_as",
                                        &mut dlg.opts.null_as,
                                        NULL_AS,
                                        at,
                                        96.0,
                                        if *f == Format::Markdown {
                                            "NULL"
                                        } else {
                                            "(empty)"
                                        },
                                    );
                                }
                                if !f.is_sql() {
                                    ui.checkbox(&mut dlg.opts.transpose, "transpose");
                                } else {
                                    dlg.opts.transpose = false;
                                }
                            });
                        });
                        ui.end_row();

                        ui.label("To");
                        let opts: Vec<(Dest, &str, bool, &str)> = [
                            (Dest::File, "File…"),
                            (Dest::Clipboard, "Clipboard"),
                            (Dest::Console, "New console"),
                        ]
                        .into_iter()
                        .map(|(d, label)| (d, label, dest_allowed(f, dlg.scope, d), ""))
                        .collect();
                        w::segmented(ui, &mut dlg.dest, &opts);
                        ui.end_row();
                    });
                // Keep the destination valid for the format / scope.
                if !dest_allowed(&fmts[dlg.format], dlg.scope, dlg.dest) {
                    dlg.dest = Dest::File;
                }
                dlg.opts.delimiter = match dlg.delimiter.as_str() {
                    "\\t" => '\t',
                    s => s.chars().next().unwrap_or(','),
                };

                ui.add_space(S2);
                ui.label(
                    RichText::new("Preview (5 rows)")
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
                let (columns, mut rows) = scope_rows(t, dlg.scope);
                rows.truncate(5);
                let f = &fmts[dlg.format];
                let preview = if *f == Format::Xlsx {
                    // A workbook is binary: show it as the sheet's table.
                    let o = Options {
                        null_as: dlg.opts.null_as.clone(),
                        transpose: dlg.opts.transpose,
                        ..Options::default()
                    };
                    export::render(dialect, &Format::Markdown, &o, &columns, &rows)
                } else {
                    export::render(dialect, f, &dlg.opts, &columns, &rows)
                };
                let preview = match preview {
                    Ok(b) => String::from_utf8_lossy(&b).into_owned(),
                    Err(e) => e.to_string(),
                };
                egui::Frame::new()
                    .fill(p.surface2)
                    .stroke(egui::Stroke::new(1.0, p.border))
                    .corner_radius(4)
                    .inner_margin(Margin::same(S2 as i8))
                    .show(ui, |ui| {
                        ui.set_min_width(540.0);
                        egui::ScrollArea::both().max_height(150.0).show(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(preview).monospace().size(11.5))
                                    .extend(),
                            );
                        });
                    });
                let n_rows = match dlg.scope {
                    Scope::Whole => None,
                    _ => Some(scope_rows(t, dlg.scope).1.len()),
                };
                let rows_txt = match n_rows {
                    Some(1) => "1 row".to_owned(),
                    Some(n) => format!("{n} rows"),
                    None => "all rows".to_owned(),
                };
                if let Some(a) = &dlg.ask {
                    ui.add_space(S2);
                    w::callout(ui, p.yolk_text, p.surface2, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            if a.estimate.is_none() {
                                ui.spinner();
                            } else {
                                ui.label(RichText::new(icon::WARNING).color(p.yolk_text));
                            }
                            ui.label(RichText::new(ask_text(a)).color(p.text));
                        });
                        ui.label(
                            RichText::new(
                                "Written to a .partial file and renamed when complete; \
                                 Cancel removes it.",
                            )
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
                    });
                    let ready = a.estimate.is_some();
                    let label = if a.downloads {
                        "Export all rows to Downloads"
                    } else {
                        "Export all rows…"
                    };
                    crate::ui::dialog::footer(ui, |ui| {
                        if crate::ui::dialog::primary(ui, label, ready, false).clicked()
                            || (ready && crate::ui::dialog::confirm_key(ui, false))
                        {
                            go = Some(Go::Confirmed);
                        }
                        if crate::ui::dialog::secondary(ui, "Back").clicked() {
                            go = Some(Go::Back);
                        }
                    });
                    return;
                }
                crate::ui::dialog::footer(ui, |ui| {
                    let label = match dlg.dest {
                        Dest::File => format!("Export {rows_txt}…"),
                        Dest::Clipboard => format!("Copy {rows_txt}"),
                        Dest::Console => "Open in console".to_owned(),
                    };
                    if crate::ui::dialog::primary(ui, &label, true, false).clicked()
                        || crate::ui::dialog::confirm_key(ui, false)
                    {
                        go = Some(Go::Export);
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        go = Some(Go::Close);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if ui
                            .button(format!("{}  Save to Downloads", icon::DOWNLOAD_SIMPLE))
                            .on_hover_text(format!(
                                "save straight to {}",
                                crate::env::export_dir_label()
                            ))
                            .clicked()
                        {
                            go = Some(Go::Downloads);
                        }
                    });
                });
            },
        );
        if shown.cancel {
            go = Some(Go::Close);
        }
        let Some(go) = go else {
            return;
        };
        let Some(mut dlg) = self.dialogs.export_dlg.take() else {
            return;
        };
        let downloads = match go {
            Go::Close => return,
            Go::Back => {
                dlg.ask = None;
                self.dialogs.export_dlg = Some(dlg);
                return;
            }
            Go::Confirmed => dlg.ask.as_ref().is_some_and(|a| a.downloads),
            Go::Downloads => true,
            Go::Export => false,
        };
        let format = fmts[dlg.format].clone();
        // X9: more rows exist than are loaded: ask first, with the engine's
        // estimate and the size it means in this format.
        let to_file = downloads || dlg.dest == Dest::File;
        let more = self.consoles[ci].tabs[ti]
            .page
            .as_ref()
            .is_some_and(|pg| !pg.precise);
        if dlg.scope == Scope::Whole && to_file && more && !matches!(go, Go::Confirmed) {
            self.begin_export_ask(ci, ti, &mut dlg, &format, downloads);
            self.dialogs.export_dlg = Some(dlg);
            return;
        }
        let estimate = dlg.ask.as_ref().and_then(|a| a.estimate.flatten());
        let dest = if downloads { Dest::File } else { dlg.dest };
        let path = if dest == Dest::File {
            if downloads {
                Some(export::file_path(
                    &crate::env::export_dir(),
                    &title,
                    format.ext(),
                ))
            } else {
                match self.pick_save_path(&title, format.ext()) {
                    Some(p) => Some(p),
                    None => {
                        // Cancelled the native dialog: keep the window open.
                        self.dialogs.export_dlg = Some(dlg);
                        return;
                    }
                }
            }
        } else {
            None
        };
        // Whole result to a file: stream it through the console's session.
        if dlg.scope == Scope::Whole {
            if let Some(path) = path {
                let prev = self.active;
                self.active = ci;
                self.start_export_to(ti, format, dlg.opts.clone(), path, estimate);
                self.active = prev;
            }
            return;
        }
        let t = &self.consoles[ci].tabs[ti];
        let (columns, rows) = scope_rows(t, dlg.scope);
        let n = rows.len();
        let bytes = match export::render(self.dialect_of(ci), &format, &dlg.opts, &columns, &rows) {
            Ok(b) => b,
            Err(e) => {
                self.log(format!("export failed: {e}"), true);
                return;
            }
        };
        let what = format!("{n} row{}", if n == 1 { "" } else { "s" });
        match (dest, path) {
            (Dest::File, Some(path)) => {
                let r = export::write_file(&path, &bytes);
                match r {
                    Ok(()) => {
                        self.log(format!("saved {} ({what})", path.display()), false);
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        self.notify(ToastKind::Success, format!("Saved {name} · {what}"));
                    }
                    Err(e) => self.log(format!("export failed: {e}"), true),
                }
            }
            (Dest::Clipboard, _) => {
                ctx.copy_text(String::from_utf8_lossy(&bytes).into_owned());
                self.notify(
                    ToastKind::Info,
                    format!("Copied {what} as {}", format.label()),
                );
            }
            (Dest::Console, _) => {
                let id = self.consoles[ci].source.clone();
                self.new_console_bound(&id);
                let c = self.active;
                self.consoles[c].editor = String::from_utf8_lossy(&bytes).into_owned();
                self.notify(
                    ToastKind::Info,
                    format!("{what} as {} in a new console", format.label()),
                );
            }
            (Dest::File, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations_follow_format_and_scope() {
        let ins = Format::Insert("t".into());
        assert!(dest_allowed(&ins, Scope::Page, Dest::Console));
        assert!(!dest_allowed(&Format::Csv, Scope::Page, Dest::Console));
        assert!(!dest_allowed(&Format::Xlsx, Scope::Page, Dest::Clipboard));
        assert!(!dest_allowed(&Format::Csv, Scope::Whole, Dest::Clipboard));
        assert!(dest_allowed(&Format::Xlsx, Scope::Whole, Dest::File));
    }

    #[test]
    fn selected_scope_takes_the_row_range_without_hidden_columns() {
        let col = |n: &str| db::Column {
            name: n.into(),
            type_name: "text".into(),
            kind: TypeKind::Text,
        };
        let row = |v: &str| vec![Some(v.to_owned()), Some(format!("{v}!"))];
        let t = ResultTab {
            page: Some(Page {
                columns: vec![col("a"), col("b")],
                rows: vec![row("1"), row("2"), row("3"), row("4")].into(),
                offset: 0,
                page_size: 500,
                total: 4,
                precise: true,
            }),
            selected: Some((2, 0)),
            sel_end: Some((1, 1)),
            ..Default::default()
        };
        let (cols, rows) = scope_rows(&t, Scope::Selected);
        assert_eq!(cols.len(), 2);
        assert_eq!(rows, vec![row("2"), row("3")]);
        assert_eq!(scope_rows(&t, Scope::Page).1.len(), 4);
    }

    #[test]
    fn big_export_question_names_rows_and_size() {
        let mut a = ExportAsk {
            estimate: None,
            loaded: 500,
            bytes_per_row: 270.0,
            downloads: false,
        };
        assert!(ask_text(&a).starts_with("Asking the database"));
        a.estimate = Some(Some(1_204_000));
        assert_eq!(
            ask_text(&a),
            "Export about 1,204,000 rows (≈ 310 MB)? Only 500 are loaded now."
        );
        a.estimate = Some(None);
        assert!(ask_text(&a).contains("no estimate"), "{}", ask_text(&a));
    }
}
