//! W4b: data-side cell editing — enum labels from the catalog, the JSON
//! tree in the cell viewer, bytea upload / download, pinned results.

use std::collections::HashMap;

use serde_json::Value;

use super::*;
use crate::celledit::{self as ce, Step};
use crate::driver::Page;

/// Every PostgreSQL enum type with its labels in declared order.
pub(super) const PG_ENUMS_SQL: &str = "select t.typname, n.nspname, e.enumlabel \
     from pg_type t \
     join pg_enum e on e.enumtypid = t.oid \
     join pg_namespace n on n.oid = t.typnamespace \
     order by n.nspname, t.typname, e.enumsortorder";

/// Enum labels by type name, keyed both `typname` and `schema.typname`
/// (result columns carry the bare name, catalog columns either).
pub(super) fn enum_map(page: &Page) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for row in &page.rows {
        let (Some(ty), Some(ns), Some(label)) = (row.first(), row.get(1), row.get(2)) else {
            continue;
        };
        let (ty, label) = (ty.into_owned(), label.into_owned());
        out.entry(ty.clone()).or_default().push(label.clone());
        out.entry(format!("{ns}.{ty}"))
            .or_default()
            .push(label.clone());
    }
    out
}

/// Labels for one column: the result type name first, then the catalog
/// type (`format_type` may quote or schema-qualify it), then MySQL's
/// `enum('a','b')` column type.
pub(super) fn labels_for(
    enums: &HashMap<String, Vec<String>>,
    type_name: &str,
    catalog_type: Option<&str>,
) -> Option<Vec<String>> {
    let norm = |s: &str| s.replace('"', "");
    if let Some(l) = enums.get(&norm(type_name)) {
        return Some(l.clone());
    }
    if let Some(ct) = catalog_type {
        if let Some(l) = enums.get(&norm(ct)) {
            return Some(l.clone());
        }
        if let Some(l) = ce::mysql_enum_labels(ct) {
            return Some(l);
        }
    }
    ce::mysql_enum_labels(type_name)
}

/// A console result a new run may replace: idle, unpinned, nothing staged
/// or exporting.
pub(super) fn replaceable(t: &ResultTab) -> bool {
    !t.in_editor_area()
        && !t.pinned
        && !t.running
        && !t.counting
        && t.export.is_none()
        && t.pending.count() == 0
}

impl DBreakApp {
    /// Close console `ci`'s replaceable results (DataGrip: a run reuses the
    /// unpinned result tab; pinned ones stay and the new one opens beside).
    pub(super) fn drop_unpinned(&mut self, ci: usize) {
        for ti in (0..self.consoles[ci].tabs.len()).rev() {
            if replaceable(&self.consoles[ci].tabs[ti]) {
                self.close_result(ci, ti);
            }
        }
    }

    /// Per result column: the enum labels, or None (free text).
    pub(super) fn enum_labels(&self, tab: usize) -> Vec<Option<Vec<String>>> {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return Vec::new();
        };
        let Some(page) = &t.page else {
            return Vec::new();
        };
        let empty = HashMap::new();
        let enums = self
            .console_source(self.active)
            .map(|si| &self.sources[si].enums)
            .unwrap_or(&empty);
        let info = t.table().and_then(|(schema, name, _)| {
            self.tables()
                .iter()
                .find(|i| i.schema == schema && i.name == name)
        });
        page.columns
            .iter()
            .map(|c| {
                let cat = info.and_then(|i| i.columns.iter().find(|ci| ci.name == c.name));
                labels_for(enums, &c.type_name, cat.map(|ci| ci.data_type.as_str()))
            })
            .collect()
    }

    /// Upload / download asked for in an open cell viewer (bytea / blob).
    pub(super) fn viewer_io(&mut self) {
        let engine = self.dialect().engine();
        let mut want: Option<(usize, usize, bool)> = None;
        'outer: for (ci, c) in self.consoles.iter().enumerate() {
            for (ti, t) in c.tabs.iter().enumerate() {
                if let Some(v) = &t.viewer
                    && (v.want_upload || v.want_download)
                {
                    want = Some((ci, ti, v.want_upload));
                    break 'outer;
                }
            }
        }
        let Some((ci, ti, upload)) = want else {
            return;
        };
        if let Some(v) = self.consoles[ci].tabs[ti].viewer.as_mut() {
            v.want_upload = false;
            v.want_download = false;
        }
        if upload {
            if engine != crate::driver::Engine::Postgres {
                self.notify(
                    ToastKind::Info,
                    "upload stages PostgreSQL bytea (\\x hex) only; use an UPDATE with a hex literal here",
                );
                return;
            }
            if self.demo.is_some() || self.screenshot_path.is_some() {
                return;
            }
            let Some(path) = rfd::FileDialog::new().pick_file() else {
                return;
            };
            match std::fs::read(&path) {
                Ok(bytes) => {
                    if let Some(v) = self.consoles[ci].tabs[ti].viewer.as_mut() {
                        v.text = ce::hex_literal(&bytes);
                        v.bytes = bytes;
                        v.uploaded = true;
                    }
                }
                Err(e) => self.notify(ToastKind::Error, format!("could not read file: {e}")),
            }
        } else {
            let (name, bytes) = {
                let t = &self.consoles[ci].tabs[ti];
                let v = t.viewer.as_ref().expect("viewer checked above");
                let col = t
                    .page
                    .as_ref()
                    .and_then(|p| p.columns.get(v.col))
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| "value".into());
                (col, v.bytes.clone())
            };
            let Some(path) = self.pick_save_path(&name, "bin") else {
                return;
            };
            match std::fs::write(&path, &bytes) {
                Ok(()) => self.notify(
                    ToastKind::Info,
                    format!("saved {} bytes to {}", bytes.len(), path.display()),
                ),
                Err(e) => self.notify(ToastKind::Error, format!("could not save: {e}")),
            }
        }
    }
}

// ------------------------------------------------------------ JSON tree

/// The tree entry being edited: a value, or an object key.
#[derive(Clone, Debug)]
pub(super) struct TreeEdit {
    pub path: Vec<Step>,
    pub buf: String,
    pub key: bool,
    pub fresh: bool,
}

enum TreeAct {
    StartValue(Vec<Step>, String),
    StartKey(Vec<Step>, String),
    Commit,
    Cancel,
    Remove(Vec<Step>),
    Add(Vec<Step>),
}

/// Draw `root` as an expandable tree; returns true when it changed.
pub(super) fn json_tree(
    ui: &mut egui::Ui,
    root: &mut Value,
    editable: bool,
    st: &mut Option<TreeEdit>,
) -> bool {
    let mut acts = Vec::new();
    let mut path = Vec::new();
    tree_node(
        ui,
        None,
        root,
        TreeWalk {
            path: &mut path,
            st,
            editable,
            acts: &mut acts,
        },
        0,
    );
    let mut changed = false;
    for a in acts {
        match a {
            TreeAct::StartValue(path, buf) => {
                *st = Some(TreeEdit {
                    path,
                    buf,
                    key: false,
                    fresh: true,
                });
            }
            TreeAct::StartKey(path, buf) => {
                *st = Some(TreeEdit {
                    path,
                    buf,
                    key: true,
                    fresh: true,
                });
            }
            TreeAct::Cancel => *st = None,
            TreeAct::Commit => {
                if let Some(e) = st.take() {
                    changed |= if e.key {
                        ce::rename_key(root, &e.path, e.buf.trim())
                    } else {
                        ce::set_at(root, &e.path, ce::parse_leaf(&e.buf))
                    };
                }
            }
            TreeAct::Remove(path) => {
                changed |= ce::remove_at(root, &path);
                *st = None;
            }
            TreeAct::Add(path) => {
                if let Some(new) = ce::add_to(root, &path, Value::String(String::new())) {
                    changed = true;
                    *st = match new.last() {
                        Some(Step::Key(k)) => Some(TreeEdit {
                            buf: k.clone(),
                            path: new,
                            key: true,
                            fresh: true,
                        }),
                        _ => Some(TreeEdit {
                            path: new,
                            buf: String::new(),
                            key: false,
                            fresh: true,
                        }),
                    };
                }
            }
        }
    }
    changed
}

fn path_id(ui: &egui::Ui, path: &[Step]) -> egui::Id {
    ui.make_persistent_id(("json-tree", path))
}

/// A text box for the entry being edited; pushes Commit / Cancel.
fn edit_box(ui: &mut egui::Ui, e: &mut TreeEdit, width: f32, acts: &mut Vec<TreeAct>) {
    let r = ui.add(
        egui::TextEdit::singleline(&mut e.buf)
            .desired_width(width)
            .font(TextStyle::Monospace),
    );
    if e.fresh {
        r.request_focus();
        e.fresh = false;
    }
    if r.lost_focus() {
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            acts.push(TreeAct::Cancel);
        } else {
            acts.push(TreeAct::Commit);
        }
    }
}

/// The walk state of the JSON tree, passed down to every node.
struct TreeWalk<'a> {
    /// Path of the node being drawn.
    path: &'a mut Vec<Step>,
    /// The key or value being edited.
    st: &'a mut Option<TreeEdit>,
    editable: bool,
    acts: &'a mut Vec<TreeAct>,
}

fn tree_node(ui: &mut egui::Ui, key: Option<&Step>, v: &Value, w: TreeWalk<'_>, depth: usize) {
    let TreeWalk {
        path,
        st,
        editable,
        acts,
    } = w;
    let p = pal(ui);
    // Key label (click to rename object keys).
    let key_ui = |ui: &mut egui::Ui, st: &mut Option<TreeEdit>, acts: &mut Vec<TreeAct>| {
        let Some(k) = key else {
            ui.label(RichText::new("root").monospace().color(p.text_faint));
            return;
        };
        match k {
            Step::Key(name) => {
                if let Some(e) = st.as_mut().filter(|e| e.key && e.path == *path) {
                    edit_box(ui, e, 120.0, acts);
                } else {
                    let r = ui.add(
                        egui::Label::new(RichText::new(name).monospace().color(p.syntax.keyword))
                            .sense(Sense::click()),
                    );
                    if editable && r.clicked() {
                        acts.push(TreeAct::StartKey(path.clone(), name.clone()));
                    }
                    if editable {
                        r.on_hover_text("click to rename");
                    }
                }
            }
            Step::Index(i) => {
                ui.label(
                    RichText::new(format!("[{i}]"))
                        .monospace()
                        .color(p.text_faint),
                );
            }
        }
    };
    let remove_btn = |ui: &mut egui::Ui, acts: &mut Vec<TreeAct>| {
        if editable
            && key.is_some()
            && ui
                .small_button(RichText::new(icon::X).color(p.text_faint))
                .on_hover_text("remove")
                .clicked()
        {
            acts.push(TreeAct::Remove(path.clone()));
        }
    };
    match v {
        Value::Object(_) | Value::Array(_) => {
            let (n, open_c, close_c, add_label) = match v {
                Value::Object(m) => (m.len(), "{", "}", "key"),
                Value::Array(a) => (a.len(), "[", "]", "item"),
                _ => unreachable!(),
            };
            let state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                path_id(ui, path),
                depth < 2,
            );
            state
                .show_header(ui, |ui| {
                    key_ui(ui, st, acts);
                    ui.label(
                        RichText::new(format!("{open_c} {n} {close_c}"))
                            .monospace()
                            .color(p.text_faint),
                    );
                    if editable
                        && ui
                            .small_button(format!("{} {add_label}", icon::PLUS))
                            .on_hover_text(format!("add a {add_label}"))
                            .clicked()
                    {
                        acts.push(TreeAct::Add(path.clone()));
                    }
                    remove_btn(ui, acts);
                })
                .body(|ui| match v {
                    Value::Object(m) => {
                        for (k, child) in m {
                            let step = Step::Key(k.clone());
                            path.push(step.clone());
                            tree_node(
                                ui,
                                Some(&step),
                                child,
                                TreeWalk {
                                    path,
                                    st,
                                    editable,
                                    acts,
                                },
                                depth + 1,
                            );
                            path.pop();
                        }
                    }
                    Value::Array(a) => {
                        for (i, child) in a.iter().enumerate() {
                            let step = Step::Index(i);
                            path.push(step.clone());
                            tree_node(
                                ui,
                                Some(&step),
                                child,
                                TreeWalk {
                                    path,
                                    st,
                                    editable,
                                    acts,
                                },
                                depth + 1,
                            );
                            path.pop();
                        }
                    }
                    _ => {}
                });
        }
        leaf => {
            ui.horizontal(|ui| {
                // Line leaves up with the headers' toggle column.
                ui.add_space(ui.spacing().indent);
                key_ui(ui, st, acts);
                ui.label(RichText::new(":").monospace().color(p.text_faint));
                if let Some(e) = st.as_mut().filter(|e| !e.key && e.path == *path) {
                    edit_box(ui, e, 220.0, acts);
                } else {
                    let (text, color) = match leaf {
                        Value::String(s) => (format!("\"{s}\""), p.syntax.string),
                        Value::Number(n) => (n.to_string(), p.syntax.number),
                        Value::Bool(b) => (b.to_string(), p.syntax.keyword),
                        _ => ("null".to_owned(), p.text_faint),
                    };
                    let r = ui.add(
                        egui::Label::new(RichText::new(text).monospace().color(color))
                            .sense(Sense::click()),
                    );
                    if editable && r.clicked() {
                        acts.push(TreeAct::StartValue(path.clone(), ce::leaf_text(leaf)));
                    }
                }
                remove_btn(ui, acts);
            });
        }
    }
}

// ------------------------------------------------------------ demos

impl DBreakApp {
    #[cfg(feature = "demo")]
    /// The console result of `sql` once loaded.
    fn demo_console_tab(&self, sql: &str) -> Option<usize> {
        self.consoles[self.active]
            .tabs
            .iter()
            .position(|t| t.sql == sql && t.page.is_some() && !t.running)
    }

    #[cfg(feature = "demo")]
    /// W4b editor demos: `editors` (date picker on `cafe.specials.starts_at`,
    /// boolean and enum cells in view), `json-tree` (the cell viewer's Tree
    /// tab on `meta`), `pinned` (a pinned result, then two more runs: the
    /// unpinned one is replaced). Nothing is staged or submitted.
    pub(super) fn editors_demo(&mut self, mode: &str) {
        const Q1: &str = "select id, title, kind, active from cafe.specials order by id";
        const Q2: &str = "select kind, count(*) from cafe.specials group by kind order by kind";
        const Q3: &str = "select kind, count(*) filter (where active) as active from cafe.specials group by kind order by kind";
        let ready_conn = !self.tables().is_empty() && self.consoles[self.active].connected;
        if mode == "pinned" {
            match self.demo_state {
                DemoStep::Start if ready_conn => {
                    self.consoles[self.active].editor = Q1.into();
                    self.execute_at_caret();
                    self.demo_state = DemoStep::Step(1);
                }
                DemoStep::Step(1) => {
                    if let Some(i) = self.demo_console_tab(Q1) {
                        self.consoles[self.active].tabs[i].pinned = true;
                        self.consoles[self.active].editor = Q2.into();
                        self.execute_at_caret();
                        self.demo_state = DemoStep::Step(2);
                    }
                }
                DemoStep::Step(2) => {
                    if self.demo_console_tab(Q2).is_some() {
                        self.consoles[self.active].editor = Q3.into();
                        self.execute_at_caret();
                        self.demo_state = DemoStep::Step(4);
                    }
                }
                DemoStep::Step(4) if self.demo_console_tab(Q3).is_some() => {
                    self.demo_state = DemoStep::Ready
                }
                _ => {}
            }
            self.ctx.request_repaint();
            return;
        }
        match self.demo_state {
            DemoStep::Start if ready_conn => {
                self.open_table("cafe".into(), "specials".into());
                self.tool_collapse = Some(Some(true));
                self.demo_state = DemoStep::Step(1);
            }
            DemoStep::Step(1) => {
                let Some(tab) = self.consoles[self.active].tabs.iter().position(|t| {
                    t.table()
                        .is_some_and(|(s, n, _)| s == "cafe" && n == "specials")
                        && t.page.is_some()
                        && !t.running
                }) else {
                    self.ctx.request_repaint();
                    return;
                };
                let labels = self.enum_labels(tab);
                if mode == "editors" && labels.iter().all(Option::is_none) {
                    self.ctx.request_repaint();
                    return;
                }
                let uid = self.consoles[self.active].tabs[tab].uid;
                self.focus_result = Some(uid);
                if mode == "editors" {
                    let c = self.demo_col(tab, "starts_at");
                    grid::start_edit(&mut self.consoles[self.active].tabs[tab], 2, c, None);
                } else {
                    // The richest document (nested object + array), with
                    // `price.promo` being edited.
                    let c = self.demo_col(tab, "meta");
                    let t = &mut self.consoles[self.active].tabs[tab];
                    let r = t
                        .page
                        .as_ref()
                        .and_then(|p| {
                            p.rows
                                .iter()
                                .position(|row| row.first().as_deref() == Some("1"))
                        })
                        .unwrap_or(0);
                    t.selected = Some((r, c));
                    grid::open_viewer(t, r, c);
                    if let Some(v) = t.viewer.as_mut() {
                        v.key_edit = Some(TreeEdit {
                            path: vec![Step::Key("price".into()), Step::Key("promo".into())],
                            buf: "55".into(),
                            key: false,
                            fresh: true,
                        });
                    }
                }
                self.demo_t0 = self.ctx.input(|i| i.time);
                self.demo_state = DemoStep::Step(4);
            }
            // A few frames so the popup / viewer has laid out.
            DemoStep::Step(4) if self.ctx.input(|i| i.time) - self.demo_t0 > 0.4 => {
                self.demo_state = DemoStep::Ready
            }
            _ => {}
        }
        self.ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::Column;

    fn page(rows: &[[&str; 3]]) -> Page {
        Page {
            columns: vec![Column::default(); 3],
            rows: rows
                .iter()
                .map(|r| r.iter().map(|s| Some((*s).to_owned())).collect())
                .collect(),
            offset: 0,
            page_size: 100,
            total: rows.len(),
            precise: true,
        }
    }

    #[test]
    fn enum_map_keeps_label_order_under_both_names() {
        let m = enum_map(&page(&[
            ["dish_kind", "cafe", "main"],
            ["dish_kind", "cafe", "drink"],
            ["mood", "public", "ok"],
        ]));
        assert_eq!(m["dish_kind"], vec!["main", "drink"]);
        assert_eq!(m["cafe.dish_kind"], vec!["main", "drink"]);
        assert_eq!(m["public.mood"], vec!["ok"]);
    }

    #[test]
    fn labels_for_tries_result_then_catalog_then_mysql() {
        let m = enum_map(&page(&[["dish_kind", "cafe", "main"]]));
        assert_eq!(labels_for(&m, "dish_kind", None), Some(vec!["main".into()]));
        assert_eq!(
            labels_for(&m, "text", Some("\"cafe\".\"dish_kind\"")),
            Some(vec!["main".into()])
        );
        assert_eq!(
            labels_for(&m, "ENUM", Some("enum('s','m','l')")),
            Some(vec!["s".into(), "m".into(), "l".into()])
        );
        assert_eq!(labels_for(&m, "text", Some("text")), None);
    }
}
