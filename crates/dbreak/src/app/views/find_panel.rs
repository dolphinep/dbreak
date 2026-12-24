//! W2c: Find in files (⌘⇧F) — the `Find` tab of the bottom tool window —
//! and the targets of "Go to anything" (palette) and "Find usages" (explorer
//! menus). Searches console files (open consoles with their unsaved text,
//! the workspace's `queries/` folder), snippets and schema objects (tables
//! with their columns, view definitions, functions / procedures) on a
//! worker thread with Stop; results are grouped per document, each hit a
//! line with the match highlighted. Enter / click opens the console at that
//! line, or the table / column / DDL.

use dbreak_core::model::RoutineKind;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

use egui::text::{LayoutJob, TextFormat};
use egui::{FontId, RichText, Sense};

use super::*;
use crate::find::{self, Group, Query};

/// What a document is, and where a hit in it leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    /// An open console (its current text).
    Console(u64),
    /// `queries/<file>` not open in a console.
    File(String),
    Snippet(String),
    Object(Obj),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ObjKind {
    Table,
    View,
    Routine,
}

/// A schema object of a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Obj {
    pub source: String,
    pub schema: String,
    pub name: String,
    pub kind: ObjKind,
    /// Lines 1..=columns.len() of the object's text are its columns.
    pub columns: Vec<String>,
}

/// One searched document; `text` is read from `path` on the worker when None.
pub(super) struct Doc {
    pub target: Target,
    pub title: String,
    pub badge: &'static str,
    pub text: Option<String>,
    pub path: Option<PathBuf>,
}

type FindResult = Result<(Vec<Group>, bool), String>;

#[derive(Default)]
pub(super) struct FindPanel {
    pub query: Query,
    /// Focus the query box on the next frame.
    pub focus: bool,
    /// What the last search looked at (targets / titles of the groups).
    pub docs: Vec<(Target, String, &'static str)>,
    pub groups: Vec<Group>,
    pub cut: bool,
    pub error: Option<String>,
    pub running: Option<(Arc<AtomicBool>, Receiver<FindResult>, Instant)>,
    /// The query text of the results on screen, and how long it took.
    pub searched: Option<(String, u128)>,
    /// "usages of public.menu" when opened from Find usages.
    pub scope: Option<String>,
    /// Selected hit (flat index over all groups).
    pub sel: usize,
    pub scroll_sel: bool,
}

/// An object's searchable text: `schema.name`, one `name.column type` line
/// per column, then the view or routine definition.
pub(super) fn object_text(t: &TableInfo) -> String {
    let mut s = format!("{}.{}", t.schema, t.name);
    for c in &t.columns {
        s.push_str(&format!("\n{}.{}  {}", t.name, c.name, c.data_type));
    }
    if let Some(v) = &t.view_def {
        s.push('\n');
        s.push_str(v.trim());
    }
    s
}

/// What clicking line `line` of an object opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ObjOpen {
    Table,
    Column(String),
    Ddl,
}

pub(super) fn object_open(o: &Obj, line: usize) -> ObjOpen {
    match (o.kind, line) {
        (ObjKind::Routine, _) => ObjOpen::Ddl,
        (_, 0) if o.kind == ObjKind::Table => ObjOpen::Table,
        (_, l) if l >= 1 && l <= o.columns.len() => ObjOpen::Column(o.columns[l - 1].clone()),
        _ => ObjOpen::Ddl,
    }
}

/// Byte offset of `line` (0-based) in `text`.
pub(super) fn line_offset(text: &str, line: usize) -> usize {
    if line == 0 {
        return 0;
    }
    text.match_indices('\n')
        .nth(line - 1)
        .map(|(i, _)| i + 1)
        .unwrap_or(text.len())
}

impl DBreakApp {
    /// ⌘⇧F: the Find tab, query box focused; `q` runs at once.
    pub(super) fn open_find(&mut self, q: Option<Query>, scope: Option<String>) {
        self.show_find = true;
        self.focus_tool = Some(Tab::Find);
        self.find.focus = true;
        if let Some(q) = q {
            self.find.query = q;
            self.find.scope = scope;
            self.start_find();
        }
    }

    /// Explorer "Find usages": `qualifier.name` (qualifier optional).
    pub(super) fn find_usages(&mut self, qualifier: Option<String>, name: String) {
        let label = match &qualifier {
            Some(q) => format!("usages of {q}.{name}"),
            None => format!("usages of {name}"),
        };
        let q = find::usage_query(qualifier.as_deref(), &name);
        self.open_find(Some(q), Some(label));
    }

    /// Everything Find in files looks at.
    pub(super) fn find_docs(&self) -> Vec<Doc> {
        let mut docs = Vec::new();
        let mut open_files = HashSet::new();
        for c in &self.consoles {
            if let Some(f) = &c.file {
                open_files.insert(f.clone());
            }
            docs.push(Doc {
                target: Target::Console(c.uid),
                title: c.file.clone().unwrap_or_else(|| c.name.clone()),
                badge: "console",
                text: Some(c.editor.clone()),
                path: None,
            });
        }
        if let Some(dir) = self.queries_dir()
            && let Ok(rd) = std::fs::read_dir(&dir)
        {
            let mut files: Vec<String> = rd
                .filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| n.ends_with(".sql") && !open_files.contains(n))
                .collect();
            files.sort();
            for f in files {
                docs.push(Doc {
                    path: Some(dir.join(&f)),
                    target: Target::File(f.clone()),
                    title: f,
                    badge: "file",
                    text: None,
                });
            }
        }
        for s in &self.snippets {
            docs.push(Doc {
                target: Target::Snippet(s.prefix.clone()),
                title: s.prefix.clone(),
                badge: "snippet",
                text: Some(s.body.clone()),
                path: None,
            });
        }
        for src in &self.sources {
            for t in &src.tables {
                let view = t.kind.contains("VIEW");
                docs.push(Doc {
                    target: Target::Object(Obj {
                        source: src.ds.id.clone(),
                        schema: t.schema.clone(),
                        name: t.name.clone(),
                        kind: if view { ObjKind::View } else { ObjKind::Table },
                        columns: t.columns.iter().map(|c| c.name.clone()).collect(),
                    }),
                    title: format!("{} · {}.{}", src.ds.name, t.schema, t.name),
                    badge: if view { "view" } else { "table" },
                    text: Some(object_text(t)),
                    path: None,
                });
            }
            for r in src.routines.iter().filter(|r| r.kind.is_routine()) {
                docs.push(Doc {
                    target: Target::Object(Obj {
                        source: src.ds.id.clone(),
                        schema: r.schema.clone(),
                        name: r.name.clone(),
                        kind: ObjKind::Routine,
                        columns: Vec::new(),
                    }),
                    title: format!("{} · {}.{}({})", src.ds.name, r.schema, r.name, r.args),
                    badge: if r.kind == RoutineKind::Procedure {
                        "procedure"
                    } else {
                        "function"
                    },
                    text: Some(format!(
                        "{}.{}({})\n{}",
                        r.schema,
                        r.name,
                        r.args,
                        r.definition.trim()
                    )),
                    path: None,
                });
            }
        }
        docs
    }

    /// Start (or restart) a search on a worker thread.
    pub(super) fn start_find(&mut self) {
        if let Some((cancel, _, _)) = self.find.running.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        let re = match find::matcher(&self.find.query) {
            Ok(r) => r,
            Err(e) => {
                self.find.error = Some(e.to_string());
                self.find.groups.clear();
                self.find.searched = None;
                return;
            }
        };
        self.find.error = None;
        let docs = self.find_docs();
        self.find.docs = docs
            .iter()
            .map(|d| (d.target.clone(), d.title.clone(), d.badge))
            .collect();
        let inputs: Vec<(Option<String>, Option<PathBuf>)> =
            docs.into_iter().map(|d| (d.text, d.path)).collect();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let stop = cancel.clone();
        let ctx = self.ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("dbreak-find".into())
            .spawn(move || {
                let texts: Vec<String> = inputs
                    .into_iter()
                    .map(|(text, path)| match (text, path) {
                        (Some(t), _) => t,
                        (None, Some(p)) => std::fs::read_to_string(p).unwrap_or_default(),
                        (None, None) => String::new(),
                    })
                    .collect();
                // A newer search replaces the receiver: this result is then stale.
                let _ = tx.send(Ok(find::search(&texts, &re, &stop)));
                ctx.request_repaint();
            });
        if let Err(e) = spawned {
            self.find.error = Some(format!("search not started: {e}"));
            return;
        }
        self.find.running = Some((cancel, rx, Instant::now()));
    }

    /// Pick up a finished search (every frame).
    pub(super) fn poll_find(&mut self) {
        let Some((cancel, rx, started)) = &self.find.running else {
            return;
        };
        let Ok(r) = rx.try_recv() else {
            return;
        };
        let stopped = cancel.load(Ordering::Relaxed);
        let ms = started.elapsed().as_millis();
        self.find.running = None;
        match r {
            Ok((groups, cut)) => {
                self.find.groups = groups;
                self.find.cut = cut && !stopped;
                self.find.sel = 0;
                self.find.searched = Some((self.find.query.text.clone(), ms));
                if stopped {
                    self.find.error = Some("stopped".into());
                }
            }
            Err(e) => self.find.error = Some(e),
        }
    }

    fn hit_count(&self) -> usize {
        self.find.groups.iter().map(|g| g.hits.len()).sum()
    }

    /// (group, hit) of a flat index.
    fn hit_at(&self, flat: usize) -> Option<(usize, usize)> {
        let mut n = flat;
        for (gi, g) in self.find.groups.iter().enumerate() {
            if n < g.hits.len() {
                return Some((gi, n));
            }
            n -= g.hits.len();
        }
        None
    }

    /// Open what a hit points at.
    pub(super) fn open_hit(&mut self, gi: usize, hi: usize) {
        let Some(g) = self.find.groups.get(gi) else {
            return;
        };
        let Some(hit) = g.hits.get(hi).cloned() else {
            return;
        };
        let Some((target, _, _)) = self.find.docs.get(g.doc).cloned() else {
            return;
        };
        let len = hit.ranges.first().map(|r| r.end - r.start).unwrap_or(0);
        let col = hit.ranges.first().map(|r| r.start).unwrap_or(0);
        match target {
            Target::Console(uid) => {
                if let Some(ci) = self.find_console(uid) {
                    self.goto_in_console(ci, hit.line, col, len);
                }
            }
            Target::File(f) => {
                self.open_query(&f);
                let ci = self.active;
                self.goto_in_console(ci, hit.line, col, len);
            }
            Target::Snippet(abbr) => {
                self.side = Some(SideView::Queries);
                self.notify(
                    ToastKind::Info,
                    format!("Snippet `{abbr}` (Queries panel): type it + Tab in a console"),
                );
            }
            Target::Object(o) => self.open_object(&o, hit.line),
        }
    }

    /// Bring console `ci` to the front with `len` bytes selected at
    /// `line` / byte column `col` (the match), scrolled into view.
    pub(super) fn goto_in_console(&mut self, ci: usize, line: usize, col: usize, len: usize) {
        self.active = ci;
        self.focus_console = Some(self.consoles[ci].uid);
        let c = &mut self.consoles[ci];
        let start = (line_offset(&c.editor, line) + col).min(c.editor.len());
        let end = (start + len).min(c.editor.len());
        if c.editor.is_char_boundary(start) && c.editor.is_char_boundary(end) {
            c.cursor = Some(start..end);
            c.goto = Some(start..end);
        }
    }

    /// Open a schema object (from Find or the palette) at `line` of its text.
    pub(super) fn open_object(&mut self, o: &Obj, line: usize) {
        let Some(si) = self.src_index(&o.source) else {
            return;
        };
        match object_open(o, line) {
            ObjOpen::Table => {
                self.open_table_of(si, &o.schema, &o.name, false);
            }
            ObjOpen::Column(c) => self.goto_column(si, &o.schema, &o.name, &c),
            ObjOpen::Ddl => match o.kind {
                ObjKind::Routine => self.open_routine_ddl(si, &o.schema, &o.name),
                _ => {
                    self.console_for_source(si);
                    self.open_ddl(&o.schema, &o.name);
                }
            },
        }
    }

    /// Open a table with `column` scrolled into view and its header flashing.
    pub(super) fn goto_column(&mut self, si: usize, schema: &str, name: &str, column: &str) {
        if let Some(uid) = self.open_table_of(si, schema, name, false)
            && let Some((ci, ti)) = self.find_result(uid)
        {
            self.consoles[ci].tabs[ti].goto_col = Some(column.to_owned());
            self.focus_table = Some(uid);
        }
    }

    /// A DDL tab with a function / procedure's definition.
    pub(super) fn open_routine_ddl(&mut self, si: usize, schema: &str, name: &str) {
        self.open_object_ddl(si, schema, name, None);
    }

    /// X6: a DDL tab for a routine, or (with `kind`) a trigger / sequence.
    pub(super) fn open_object_ddl(
        &mut self,
        si: usize,
        schema: &str,
        name: &str,
        kind: Option<&RoutineKind>,
    ) {
        let Some(r) = self.sources[si]
            .routines
            .iter()
            .filter(|r| match kind {
                Some(k) => r.kind == *k,
                None => r.kind.is_routine(),
            })
            .find(|r| r.schema == schema && r.name == name)
            .cloned()
        else {
            return;
        };
        let ci = self.console_for_source(si);
        self.active = ci;
        let (source_id, source_name) = self.tab_source(ci);
        let text = if r.definition.trim().is_empty() {
            // Catalog names: a line break in one must stay commented.
            dbreak_core::text::sql_comment(&format!(
                "{} {}.{}({}): no definition available",
                r.kind.name().to_lowercase(),
                r.schema,
                r.name,
                r.args
            ))
        } else {
            r.definition.trim().to_owned()
        };
        let c = &mut self.consoles[ci];
        c.tabs.push(ResultTab {
            uid: shell::new_uid(),
            source_id,
            source_name,
            title: if !r.kind.is_routine() {
                format!("DDL {name}")
            } else {
                format!("DDL {name}()")
            },
            ddl: Some(text),
            ddl_note: Some("from the server's catalog".into()),
            editor_tab: true,
            ..Default::default()
        });
        c.active_tab = c.tabs.len() - 1;
    }

    // ------------------------------------------------------------ the tab

    pub(super) fn find_view(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let mut go = false;
        let mut open: Option<usize> = None;
        egui::Frame::new()
            .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::MAGNIFYING_GLASS).color(p.text_dim));
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.find.query.text)
                            .id(egui::Id::unique("find_in_files_box"))
                            .hint_text(w::hint("Find in files, snippets and schema objects…"))
                            .desired_width(340.0)
                            .font(TextStyle::Monospace),
                    );
                    if std::mem::take(&mut self.find.focus) {
                        r.request_focus();
                    }
                    if r.changed() {
                        self.find.scope = None;
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        go = true;
                    }
                    let toggle = |ui: &mut egui::Ui, on: &mut bool, label: &str, tip: &str| {
                        if ui
                            .selectable_label(*on, RichText::new(label).monospace())
                            .on_hover_text(tip)
                            .clicked()
                        {
                            *on = !*on;
                            true
                        } else {
                            false
                        }
                    };
                    let q = &mut self.find.query;
                    go |= toggle(ui, &mut q.case, "Aa", "match case");
                    go |= toggle(ui, &mut q.whole_word, "W", "whole words");
                    go |= toggle(ui, &mut q.regex, ".*", "regular expression");
                    if self.find.running.is_some() {
                        if ui.button(format!("{}  Stop", icon::STOP_CIRCLE)).clicked()
                            && let Some((c, _, _)) = &self.find.running
                        {
                            c.store(true, Ordering::Relaxed);
                        }
                        ui.spinner();
                    } else if ui.button("Find").clicked() {
                        go = true;
                    }
                    let n = self.hit_count();
                    let status = match (&self.find.error, &self.find.searched) {
                        (Some(e), _) => RichText::new(e).color(p.danger),
                        (None, Some((_, ms))) => RichText::new(format!(
                            "{n} match{} in {} place{}{} · {ms} ms",
                            if n == 1 { "" } else { "es" },
                            self.find.groups.len(),
                            if self.find.groups.len() == 1 { "" } else { "s" },
                            if self.find.cut { " (first 2000)" } else { "" },
                        ))
                        .color(p.text_dim),
                        _ => RichText::new("⌘⇧F · consoles, query files, snippets, tables, columns, views, functions")
                            .color(p.text_faint),
                    };
                    ui.label(status.size(FS_SMALL));
                    if let Some(s) = &self.find.scope {
                        w::chip(ui, Some(icon::CROSSHAIR), s, p.accent_text, p.surface2);
                    }
                });
            });
        ui.separator();
        // Keys over the result list (not while typing a new query).
        let n = self.hit_count();
        let typing = ui.memory(|m| m.has_focus(egui::Id::unique("find_in_files_box")));
        if n > 0 && !typing && ui.ui_contains_pointer() {
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    self.find.sel = (self.find.sel + 1).min(n - 1);
                    self.find.scroll_sel = true;
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    self.find.sel = self.find.sel.saturating_sub(1);
                    self.find.scroll_sel = true;
                }
                if i.consume_key(Modifiers::NONE, Key::Enter) {
                    open = Some(self.find.sel);
                }
            });
        }
        let mono = FontId::monospace(12.0);
        egui::ScrollArea::vertical()
            .id_salt("find_results")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut flat = 0usize;
                for g in &self.find.groups {
                    let Some((_, title, badge)) = self.find.docs.get(g.doc) else {
                        flat += g.hits.len();
                        continue;
                    };
                    ui.horizontal(|ui| {
                        ui.add_space(S2);
                        let glyph = match *badge {
                            "console" | "file" => icon::FILE_SQL,
                            "snippet" => icon::BRACKETS_CURLY,
                            "view" => icon::EYE,
                            "function" | "procedure" => icon::FUNCTION,
                            _ => icon::TABLE,
                        };
                        ui.label(RichText::new(glyph).color(p.text_dim));
                        ui.label(RichText::new(title).strong());
                        w::badge(ui, badge, p.text_faint, p.surface2);
                        ui.label(
                            RichText::new(format!("{}", g.hits.len()))
                                .size(FS_SMALL)
                                .color(p.text_faint),
                        );
                    });
                    for h in &g.hits {
                        let selected = flat == self.find.sel;
                        let (text, ranges) = find::clip_line(h, 160, 30);
                        let mut job = LayoutJob::default();
                        let plain = TextFormat {
                            font_id: mono.clone(),
                            color: p.text,
                            ..Default::default()
                        };
                        let hl = TextFormat {
                            font_id: mono.clone(),
                            color: p.on_accent,
                            background: p.accent.gamma_multiply(0.85),
                            ..Default::default()
                        };
                        let mut at = 0;
                        for r in &ranges {
                            if r.start > at {
                                job.append(&text[at..r.start], 0.0, plain.clone());
                            }
                            job.append(&text[r.clone()], 0.0, hl.clone());
                            at = r.end;
                        }
                        job.append(&text[at..], 0.0, plain.clone());
                        let r = egui::Frame::new()
                            .fill(if selected {
                                p.surface2
                            } else {
                                Color32::TRANSPARENT
                            })
                            .inner_margin(Margin::symmetric(S2 as i8, 1))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.add_space(S3);
                                    ui.add_sized(
                                        [36.0, 16.0],
                                        egui::Label::new(
                                            RichText::new(format!("{}", h.line + 1))
                                                .monospace()
                                                .size(FS_SMALL)
                                                .color(p.text_faint),
                                        ),
                                    );
                                    ui.add(egui::Label::new(job).truncate());
                                });
                            })
                            .response
                            .interact(Sense::click());
                        if selected && std::mem::take(&mut self.find.scroll_sel) {
                            r.scroll_to_me(Some(egui::Align::Center));
                        }
                        if r.clicked() {
                            self.find.sel = flat;
                            open = Some(flat);
                        }
                        flat += 1;
                    }
                    ui.add_space(S1);
                }
                if self.find.groups.is_empty() && self.find.searched.is_some() {
                    ui.add_space(S3);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No matches").color(p.text_faint));
                    });
                }
            });
        if go {
            self.start_find();
        }
        if let Some(flat) = open
            && let Some((gi, hi)) = self.hit_at(flat)
        {
            self.open_hit(gi, hi);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(kind: ObjKind) -> Obj {
        Obj {
            source: "s".into(),
            schema: "public".into(),
            name: "menu".into(),
            kind,
            columns: vec!["id".into(), "price".into()],
        }
    }

    #[test]
    fn object_lines_open_table_column_or_ddl() {
        let t = obj(ObjKind::Table);
        assert_eq!(object_open(&t, 0), ObjOpen::Table);
        assert_eq!(object_open(&t, 2), ObjOpen::Column("price".into()));
        assert_eq!(object_open(&t, 3), ObjOpen::Ddl);
        assert_eq!(object_open(&obj(ObjKind::View), 0), ObjOpen::Ddl);
        assert_eq!(
            object_open(&obj(ObjKind::View), 1),
            ObjOpen::Column("id".into())
        );
        assert_eq!(object_open(&obj(ObjKind::Routine), 1), ObjOpen::Ddl);
    }

    #[test]
    fn object_text_lists_columns_then_definition() {
        let t = TableInfo {
            schema: "public".into(),
            name: "cheap".into(),
            kind: "VIEW".into(),
            columns: vec![ColumnInfo {
                name: "price".into(),
                data_type: "numeric".into(),
                ..Default::default()
            }],
            view_def: Some(" select price from menu where price < 50;\n".into()),
            ..Default::default()
        };
        assert_eq!(
            object_text(&t),
            "public.cheap\ncheap.price  numeric\nselect price from menu where price < 50;"
        );
    }

    #[test]
    fn line_offsets() {
        let s = "a\nbb\nccc";
        assert_eq!(line_offset(s, 0), 0);
        assert_eq!(line_offset(s, 2), 5);
        assert_eq!(line_offset(s, 9), s.len());
    }
}
