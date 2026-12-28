//! Result grid, execution-plan tree and column statistics.

use dbreak_core::model::ConstraintKind;
use std::cell::RefCell;
use std::collections::HashSet;

use super::*;
use crate::celledit::EditorKind;
use crate::ui::tokens::semibold;
use crate::view::{self, Kind, SortKey};

/// What the grid asks the result view to do (things that need the app).
#[derive(Default)]
pub(super) struct GridAction {
    /// Header click: column, Shift held (add a key).
    pub(super) sort_click: Option<(usize, bool)>,
    /// Header menu: replace every key.
    pub(super) sort_set: Option<Vec<SortKey>>,
    pub(super) toggle_freeze: bool,
    /// "Filter by this value" from a cell menu.
    pub(super) chip: Option<view::Chip>,
    /// Toast text after a copy.
    pub(super) copied: Option<String>,
    pub(super) add_row: bool,
    /// W4b: follow the foreign key of this cell (data row, column).
    pub(super) go_fk: Option<(usize, usize)>,
    /// W4b: Related rows of this data row, popover at this point.
    pub(super) related: Option<(usize, egui::Pos2)>,
    /// X1: a filter-row cell changed (`true`: apply now, no debounce).
    pub(super) filter_dirty: Option<bool>,
    /// X1: open the value picker of this column at this point.
    pub(super) value_pick: Option<(usize, egui::Pos2)>,
    /// X1: clipboard text to paste, and whether as new rows (⌘⇧V) rather
    /// than into the selected cells (⌘V).
    pub(super) paste: Option<(String, bool)>,
}

/// X1: height the filter row adds under the column names.
pub(super) const FILTER_H: f32 = 26.0;

/// Id of the filter-row input of column `c` in result `uid`.
pub(super) fn filter_cell_id(uid: u64, c: usize) -> egui::Id {
    egui::Id::unique(("filter_cell", uid, c))
}

/// X1: what the header needs to draw the filter row.
struct FilterCtx<'a> {
    text: RefCell<BTreeMap<String, String>>,
    errs: &'a BTreeMap<String, String>,
    sug: RefCell<Option<(usize, crate::ui::suggest_popup::State)>>,
    uid: u64,
    /// Candidate values of a column for the cell's suggestions.
    values: &'a dyn Fn(usize) -> Vec<(String, String)>,
}

/// Inputs of one grid frame besides the tab itself.
pub(super) struct GridOpts<'a> {
    pub(super) editable: bool,
    /// The `ctid` column appended for tables without a PK.
    pub(super) hidden: Option<usize>,
    pub(super) keys: &'a [KeyMark],
    pub(super) prefs: &'a mut shell::ColPrefs,
    pub(super) freeze: bool,
    /// #21: TSV / CSV copies guard spreadsheet formulas.
    pub(super) formula_guard: bool,
    /// Whose SQL Copy as INSERT / WHERE / IN is written in.
    pub(super) dialect: &'static dyn db::Dialect,
    pub(super) compact: bool,
    /// The grid has the keyboard (its result is focused, no text field is).
    pub(super) has_keys: bool,
    /// Sort keys shown in the header (server-side ORDER BY or client sort).
    pub(super) sort: Vec<SortKey>,
    /// Table name used by "Copy as INSERT".
    pub(super) table_name: String,
    /// W1b: columns as rows, rows as columns.
    pub(super) transposed: bool,
    /// W4b: page columns that are (part of) a foreign key.
    pub(super) fk_cols: &'a [bool],
    /// W4b: other tables point at this one (Related rows).
    pub(super) has_incoming: bool,
    /// W4b: enum labels per page column (PostgreSQL enum types, MySQL enum).
    pub(super) enums: &'a [Option<Vec<String>>],
    /// X1: show the filter row under the column names.
    pub(super) filter_row: bool,
}

/// Key role of a result column, for the header icon.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum KeyMark {
    None,
    Pk,
    Fk,
    PkFk,
}

/// Columns that are part of a foreign key, read from the constraint
/// definitions (`FOREIGN KEY (a, b) REFERENCES …`).
pub(super) fn fk_columns(t: &TableInfo) -> Vec<String> {
    t.constraints
        .iter()
        .filter(|k| k.kind == ConstraintKind::Foreign)
        .filter_map(|k| {
            let rest = k.definition.strip_prefix("FOREIGN KEY")?.trim_start();
            let inner = rest.strip_prefix('(')?.split(')').next()?;
            Some(
                inner
                    .split(',')
                    .map(|c| c.trim().trim_matches('"').to_owned()),
            )
        })
        .flatten()
        .collect()
}

/// Draw a parsed execution plan as an indented tree with cost / rows bars.
pub(super) fn plan_view(ui: &mut egui::Ui, t: &ResultTab, compact: bool) {
    let Some(p) = &t.plan else {
        return;
    };
    let c = pal(ui);
    let total = p.root.total_cost.max(1e-9);
    let analyzed = p.root.actual_rows.is_some();
    let costs = p.costs;
    let widths = p.widths;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{}  Execution plan", icon::TREE_STRUCTURE))
                .family(semibold())
                .color(c.text),
        );
        let meta = match &p.note {
            Some(note) => note.clone(),
            None => {
                let mut meta = format!("total cost {:.2}", p.root.total_cost);
                if let Some(ms) = p.planning_ms {
                    meta.push_str(&format!(" · planning {ms:.2} ms"));
                }
                if let Some(ms) = p.execution_ms {
                    meta.push_str(&format!(" · execution {ms:.2} ms"));
                }
                if !analyzed {
                    meta.push_str(" · estimates only (Explain analyze for actual rows)");
                }
                meta
            }
        };
        ui.label(RichText::new(meta).size(FS_SMALL).color(c.text_dim));
        if !p.raw.is_empty()
            && w::icon_label_button(ui, true, icon::COPY, p.raw_label, "copy the raw plan")
                .clicked()
        {
            ui.ctx().copy_text(p.raw.clone());
        }
    });
    let rows = p.root.flatten();
    let text_h = ui.text_style_height(&TextStyle::Monospace) + 10.0;
    let bar_w = 120.0;
    let body = |ui: &mut egui::Ui| {
        let mut table = TableBuilder::new(ui)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(TCol::remainder().at_least(260.0));
        if costs {
            table = table
                .column(TCol::exact(bar_w + 70.0))
                .column(TCol::exact(90.0));
        }
        if widths {
            table = table.column(TCol::exact(90.0));
        }
        if analyzed {
            table = table.column(TCol::exact(90.0));
        }
        let head = |h: &mut egui_extras::TableRow, s: &str| {
            h.col(|ui| {
                ui.label(RichText::new(s).family(semibold()).color(c.text_dim));
            });
        };
        table
            .header(text_h, |mut h| {
                head(&mut h, "node");
                if costs {
                    head(&mut h, "cost (own)");
                    head(&mut h, "est. rows");
                }
                if widths {
                    head(&mut h, "width");
                }
                if analyzed {
                    head(&mut h, "actual rows");
                }
            })
            .body(|body| {
                body.rows(text_h, rows.len(), |mut row| {
                    let (depth, n) = rows[row.index()];
                    row.col(|ui| {
                        ui.horizontal(|ui| {
                            ui.add_space(depth as f32 * 18.0);
                            if depth > 0 {
                                ui.label(
                                    RichText::new(icon::ARROW_ELBOW_DOWN_RIGHT).color(c.text_faint),
                                );
                            }
                            let label = RichText::new(n.label()).monospace();
                            let label = if n.full_scan {
                                label.color(c.yolk_text)
                            } else {
                                label.color(c.text)
                            };
                            let r = ui.label(label);
                            if !n.extras.is_empty() {
                                let tip = n
                                    .extras
                                    .iter()
                                    .map(|(k, v)| format!("{k}: {v}"))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                tooltip_text(&r, tip);
                            }
                            if !compact && let Some((k, v)) = n.extras.first() {
                                ui.label(
                                    RichText::new(format!("{k}: {v}"))
                                        .size(FS_SMALL)
                                        .color(c.text_faint),
                                );
                            }
                        });
                    });
                    if costs {
                        row.col(|ui| {
                            let own = n.own_cost();
                            let frac = (own / total) as f32;
                            ui.horizontal(|ui| {
                                let (rect, _) =
                                    ui.allocate_exact_size(egui::vec2(bar_w, 8.0), Sense::hover());
                                ui.painter().rect_filled(rect, 4.0, c.surface2);
                                let fill = egui::Rect::from_min_size(
                                    rect.min,
                                    egui::vec2(bar_w * frac.clamp(0.0, 1.0), rect.height()),
                                );
                                let col = if frac > 0.5 {
                                    c.danger
                                } else if frac > 0.2 {
                                    c.yolk
                                } else {
                                    c.accent
                                };
                                ui.painter().rect_filled(fill, 4.0, col);
                                ui.monospace(format!("{own:.1}"));
                            });
                        });
                        row.col(|ui| {
                            ui.monospace(with_commas(n.plan_rows as usize));
                        });
                    }
                    if widths {
                        row.col(|ui| {
                            ui.monospace(format!("{}", n.plan_width as usize));
                        });
                    }
                    if analyzed {
                        row.col(|ui| {
                            let a = n.actual_rows.unwrap_or(0.0) * n.loops.unwrap_or(1.0);
                            let mut txt = RichText::new(with_commas(a as usize)).monospace();
                            let est = n.plan_rows.max(1.0);
                            if a / est > 10.0 || est / a.max(1.0) > 10.0 {
                                txt = txt.color(c.danger);
                            }
                            let r = ui.label(txt);
                            tooltip_text(
                                &r,
                                format!(
                                    "{:.3} ms × {} loops",
                                    n.actual_ms.unwrap_or(0.0),
                                    n.loops.unwrap_or(1.0)
                                ),
                            );
                        });
                    }
                });
            });
    };
    if compact {
        egui::ScrollArea::both()
            .id_salt(("plan", t.title.clone()))
            .max_height(text_h * 9.0)
            .show(ui, body);
    } else {
        egui::ScrollArea::both().show(ui, body);
    }
}

/// Count / nulls / distinct / min / max (/ avg) of the selected column over
/// the loaded page — client-side, no query.
/// Data rows of the page in display order: client sort and client filter
/// applied, staged new rows at the top or right below the row they were
/// added under. Indices are *data* rows (`page.rows` index, then
/// `n_db + k` for the k-th staged insert), so staged edits keyed by data row
/// survive any sort.
/// X9 (2): cached per tab: the order is rebuilt only when the rows, the
/// sort, the chips or the staged inserts change (it used to be rebuilt every
/// frame, O(rows) with a hash set).
pub(super) fn display_rows(t: &ResultTab, client: bool) -> std::rc::Rc<Vec<usize>> {
    let Some(page) = &t.page else {
        return std::rc::Rc::new(Vec::new());
    };
    let key = ViewKey {
        generation: page.rows.generation(),
        rows: page.rows.len(),
        client,
        sort: t.sort.clone(),
        chips: t.chips.clone(),
        inserted_after: t.pending.inserted_after.clone(),
        inserted: t.pending.inserted.len(),
    };
    if let Some((k, _, v)) = t.view_cache.borrow().as_ref()
        && *k == key
    {
        return v.clone();
    }
    static BUILDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let v = std::rc::Rc::new(build_display_rows(t, page, client));
    *t.view_cache.borrow_mut() = Some((key, n, v.clone()));
    v
}

/// X9 (2): a cheap name for a display order in cache keys: the build number
/// when `view` is the cached order (O(1)), else a hash of its contents.
fn view_identity(t: &ResultTab, view: &[usize]) -> u64 {
    if let Some((_, n, v)) = t.view_cache.borrow().as_ref()
        && std::ptr::eq(v.as_slice(), view)
    {
        return *n;
    }
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    view.hash(&mut h);
    h.finish() | (1 << 63)
}

fn build_display_rows(t: &ResultTab, page: &Page, client: bool) -> Vec<usize> {
    let n_db = page.rows.len();
    let kinds: Vec<Kind> = page.columns.iter().map(|c| Kind::from(c.kind)).collect();
    let mut base: Vec<usize> = if client && !t.sort.is_empty() {
        view::sorted_indices(&page.rows, &t.sort, &kinds)
    } else {
        (0..n_db).collect()
    };
    if client && !t.chips.is_empty() {
        let idx = |name: &str| page.columns.iter().position(|c| c.name == name);
        base.retain(|&r| view::row_passes(page.rows.row(r), &t.chips, idx, &kinds));
    }
    let n_ins = t.pending.inserted.len();
    if n_ins == 0 {
        return base;
    }
    let anchors = &t.pending.inserted_after;
    let shown: HashSet<usize> = base.iter().copied().collect();
    let anchor_of = |k: usize| {
        anchors
            .get(k)
            .copied()
            .flatten()
            .filter(|a| shown.contains(a))
    };
    let mut out = Vec::with_capacity(base.len() + n_ins);
    out.extend(
        (0..n_ins)
            .filter(|&k| anchor_of(k).is_none())
            .map(|k| n_db + k),
    );
    for r in base {
        out.push(r);
        out.extend(
            (0..n_ins)
                .filter(|&k| anchor_of(k) == Some(r))
                .map(|k| n_db + k),
        );
    }
    out
}

/// Columns shown, in order: everything but the row-id column and the ones
/// the user hid.
pub(super) fn visible_cols(
    page: &Page,
    hidden: Option<usize>,
    prefs: &shell::ColPrefs,
) -> Vec<usize> {
    let mut v: Vec<usize> = (0..page.columns.len())
        .filter(|&i| Some(i) != hidden && !prefs.hidden.contains(&page.columns[i].name))
        .collect();
    if v.is_empty() {
        // Never hide everything: keep the first real column.
        v.extend((0..page.columns.len()).find(|&i| Some(i) != hidden));
    }
    // X1: pinned columns first, in pin order (a stable sort keeps the rest).
    let pin_rank = |c: &usize| {
        let name = &page.columns[*c].name;
        prefs
            .pinned
            .iter()
            .position(|p| p == name)
            .unwrap_or(usize::MAX)
    };
    v.sort_by_key(pin_rank);
    v
}

/// Default width of a column by type (until the user resizes it).
fn default_width(c: &db::Column) -> f32 {
    let ty = c.type_name.to_ascii_lowercase();
    match c.kind {
        TypeKind::Json => 230.0,
        TypeKind::Date if ty.starts_with("timestamp") || ty.starts_with("datetime") => 205.0,
        TypeKind::Bool => 70.0,
        TypeKind::Number if ty.contains("int") || ty == "oid" => 104.0,
        TypeKind::Number => 110.0,
        _ => 160.0,
    }
}

/// Selection rectangle in display coordinates: (display rows, visible column
/// positions), from the anchor (`selected`) and the other corner (`sel_end`).
pub(super) fn selection_rect(
    t: &ResultTab,
    view: &[usize],
    vis: &[usize],
) -> Option<(
    std::ops::RangeInclusive<usize>,
    std::ops::RangeInclusive<usize>,
)> {
    let (ar, ac) = t.selected?;
    let (br, bc) = t.sel_end.unwrap_or((ar, ac));
    let pr = |r: usize| view.iter().position(|&x| x == r);
    let pc = |c: usize| vis.iter().position(|&x| x == c);
    let (ra, rb, ca, cb) = (pr(ar)?, pr(br)?, pc(ac)?, pc(bc)?);
    Some((ra.min(rb)..=ra.max(rb), ca.min(cb)..=ca.max(cb)))
}

/// Columns plus rows of cell values, ready for a copy-as format.
type Values = (Vec<db::Column>, Vec<Vec<Option<String>>>);

/// Current values (staged edits included) of the selected range, or of the
/// selected cell: the columns and the rows, ready for a copy-as format.
pub(super) fn selection_values(t: &ResultTab, view: &[usize], vis: &[usize]) -> Option<Values> {
    let page = t.page.as_ref()?;
    let (rows, cols) = selection_rect(t, view, vis)?;
    let cols: Vec<usize> = cols.map(|i| vis[i]).collect();
    let columns = cols.iter().map(|&c| page.columns[c].clone()).collect();
    let values = rows
        .map(|d| {
            let r = view[d];
            cols.iter()
                .map(|&c| {
                    cell_value(t, page, r, c)
                        .filter(|v| *v != DEFAULT_TEXT)
                        .map(std::borrow::Cow::into_owned)
                })
                .collect()
        })
        .collect();
    Some((columns, values))
}

/// Copy-as formats of the cell menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum CopyAs {
    Tsv,
    Csv,
    Json,
    Insert,
    Markdown,
    InList,
    Where,
    Names,
}

impl CopyAs {
    pub(super) const MENU: [(CopyAs, &'static str, &'static str); 8] = [
        (CopyAs::Tsv, "Copy (TSV)", "⌘C"),
        (CopyAs::Csv, "Copy as CSV", ""),
        (CopyAs::Json, "Copy as JSON", ""),
        (CopyAs::Insert, "Copy as INSERT", ""),
        (CopyAs::Markdown, "Copy as Markdown", ""),
        (CopyAs::InList, "Copy as IN (…) list", ""),
        (CopyAs::Where, "Copy as WHERE clause", ""),
        (CopyAs::Names, "Copy column name(s)", ""),
    ];
}

/// How a copy is written.
pub(super) struct CopyTo<'a> {
    pub(super) dialect: &'static dyn db::Dialect,
    /// Table an INSERT goes into.
    pub(super) table: &'a str,
    /// Guard spreadsheet formulas (`GridPrefs::formula_guard`).
    pub(super) guard: bool,
}

/// The last grid copy of this app: what went to the clipboard, and the
/// values it stands for (records as rows, no formula guard).
#[derive(Clone)]
struct OwnCopy {
    clipboard: String,
    values: String,
}

fn own_copy_id() -> egui::Id {
    egui::Id::unique("grid_own_copy")
}

/// Copy the selection to the clipboard; returns what the toast says.
pub(super) fn copy_selection(
    ctx: &egui::Context,
    t: &ResultTab,
    view: &[usize],
    vis: &[usize],
    how: CopyAs,
    to: &CopyTo<'_>,
) -> Option<String> {
    let (text, label) = copy_text(t, view, vis, how, to)?;
    if how == CopyAs::Tsv {
        let (_, rows) = selection_values(t, view, vis)?;
        let own = OwnCopy {
            clipboard: text.clone(),
            values: export::tsv(rows.iter().map(Vec::as_slice), false),
        };
        ctx.data_mut(|d| d.insert_temp(own_copy_id(), own));
    }
    ctx.copy_text(text);
    Some(label)
}

/// `text` from the clipboard: when it is this app's own grid copy, the
/// values as they were (`true`), without the `'` the formula guard put in.
pub(super) fn pasted(ctx: &egui::Context, text: String) -> (String, bool) {
    let same = |a: &str, b: &str| {
        let norm = |s: &str| s.replace("\r\n", "\n").trim_end_matches('\n').to_owned();
        norm(a) == norm(b)
    };
    match ctx.data(|d| d.get_temp::<OwnCopy>(own_copy_id())) {
        Some(own) if same(&own.clipboard, &text) => (own.values, true),
        _ => (text, false),
    }
}

/// Rows as columns (a transposed grid copies what it shows).
fn turned(rows: &[Vec<Option<String>>]) -> Vec<Vec<Option<String>>> {
    let w = rows.iter().map(Vec::len).max().unwrap_or(0);
    (0..w)
        .map(|c| {
            rows.iter()
                .map(|r| r.get(c).cloned().flatten())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Text for a copy of the selection; `None` when nothing is selected.
pub(super) fn copy_text(
    t: &ResultTab,
    view: &[usize],
    vis: &[usize],
    how: CopyAs,
    to: &CopyTo<'_>,
) -> Option<(String, String)> {
    let CopyTo {
        dialect,
        table,
        guard,
    } = *to;
    let (columns, rows) = selection_values(t, view, vis)?;
    let it = || rows.iter().map(|r| r.as_slice());
    let n = rows.len();
    let what = if n == 1 && columns.len() == 1 {
        "cell".to_owned()
    } else {
        format!("{n} row{}", if n == 1 { "" } else { "s" })
    };
    let (text, label) = match how {
        CopyAs::Tsv if t.transpose => (
            export::tsv(turned(&rows).iter().map(Vec::as_slice), guard),
            format!("Copied {what}"),
        ),
        CopyAs::Tsv => (export::tsv(it(), guard), format!("Copied {what}")),
        CopyAs::Csv => (
            export::csv_rows(&columns, it(), guard),
            format!("Copied {what} as CSV"),
        ),
        CopyAs::Json => (
            export::json_rows(&columns, it()),
            format!("Copied {what} as JSON"),
        ),
        CopyAs::Insert => (
            export::insert_statements(dialect, table, &columns, it()),
            format!("Copied {what} as INSERT"),
        ),
        CopyAs::Markdown => (
            export::markdown(&columns, it()),
            format!("Copied {what} as Markdown"),
        ),
        CopyAs::InList => (
            export::in_list(dialect, &columns, it()),
            format!("Copied {what} as an IN list"),
        ),
        CopyAs::Where => (
            export::where_clause(dialect, &columns, it()),
            format!("Copied {what} as a WHERE clause"),
        ),
        CopyAs::Names => (
            columns
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            "Copied column names".to_owned(),
        ),
    };
    Some((text, label))
}

/// Find in page: cells (data row, column) whose text contains `needle`
/// (case-insensitive), in display order.
pub(super) fn find_matches(
    t: &ResultTab,
    view: &[usize],
    vis: &[usize],
    needle: &str,
) -> Vec<(usize, usize)> {
    let Some(page) = &t.page else {
        return Vec::new();
    };
    if needle.is_empty() {
        return Vec::new();
    }
    let needle = needle.to_lowercase();
    let mut out = Vec::new();
    for &r in view {
        for &c in vis {
            if cell_value(t, page, r, c).is_some_and(|v| v.to_lowercase().contains(&needle)) {
                out.push((r, c));
            }
        }
    }
    out
}

/// X9 (2): [`find_matches`], cached on the tab until the needle, the display
/// order, the visible columns, the rows or the staged edits change.
pub(super) fn find_hits(
    t: &ResultTab,
    page: &Page,
    view: &[usize],
    vis: &[usize],
    needle: &str,
) -> std::rc::Rc<FindHits> {
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (needle, view_identity(t, view), vis).hash(&mut h);
        (&t.pending.cells, &t.pending.inserted).hash(&mut h);
        (page.rows.generation(), page.rows.len()).hash(&mut h);
        h.finish()
    };
    if let Some((k, hits)) = t.find_cache.borrow().as_ref()
        && *k == key
    {
        return hits.clone();
    }
    let order = find_matches(t, view, vis, needle);
    let hits = std::rc::Rc::new(FindHits {
        set: order.iter().copied().collect(),
        order,
    });
    *t.find_cache.borrow_mut() = Some((key, hits.clone()));
    hits
}

enum CellAction {
    Press(usize, usize, bool),
    DragOver(usize, usize),
    ContextSelect(usize, usize),
    Edit(usize, usize),
    Viewer(usize, usize),
    Commit(usize, usize, Option<String>),
    Cancel,
    SetNull(usize, usize),
    SetDefault(usize, usize),
    RevertCell(usize, usize),
    DeleteRow(usize),
    CloneRow(usize),
    RevertRow(usize),
    Copy(CopyAs),
    FilterBy(usize, Option<String>),
    GoFk(usize, usize),
    Related(usize, egui::Pos2),
}

enum HeaderAction {
    /// X1: the filter-row cell of a column changed (apply now?).
    FilterEdit(bool),
    /// X1: the funnel of a column's filter cell.
    ValuePick(usize, egui::Pos2),
    Click(usize, bool),
    Sort(Vec<SortKey>),
    Hide(usize),
    ShowAll,
    Freeze,
    /// X1: pin / unpin a column.
    Pin(usize),
    CopyName(usize),
}

/// Values a cell longer than this open in the viewer on double-click.
const LONG_VALUE: usize = 60;

fn is_long(v: Option<&str>, c: &db::Column) -> bool {
    matches!(c.kind, TypeKind::Json | TypeKind::Bytes)
        || c.type_name == "xml"
        || v.is_some_and(|v| v.chars().count() > LONG_VALUE || v.contains('\n'))
}

/// Everything a cell needs to draw itself; the two halves of a frozen grid
/// share it.
struct Cells<'a> {
    p: &'static Palette,
    page: &'a Page,
    pending: &'a Pending,
    editing: &'a mut Option<Editing>,
    selected: Option<(usize, usize)>,
    sel: Option<(
        std::ops::RangeInclusive<usize>,
        std::ops::RangeInclusive<usize>,
    )>,
    vis_pos: Vec<usize>,
    find: std::rc::Rc<FindHits>,
    find_cur: Option<(usize, usize)>,
    numeric: Vec<bool>,
    editable: bool,
    dragging: bool,
    n_db: usize,
    actions: Vec<CellAction>,
    /// W4b: foreign-key columns, Related rows available.
    fk_cols: &'a [bool],
    has_incoming: bool,
    /// W4b: glowing data row and its strength (0..1).
    flash: Option<(usize, f32)>,
    /// W4b: where the selected cell was drawn (popover anchor).
    sel_rect: Option<egui::Rect>,
    /// W4b: enum columns (a caret shows on editable ones).
    enums: &'a [Option<Vec<String>>],
}

impl Cells<'_> {
    fn in_sel(&self, disp: usize, c: usize) -> bool {
        let Some((rows, cols)) = &self.sel else {
            return false;
        };
        let multi = rows.start() != rows.end() || cols.start() != cols.end();
        multi && rows.contains(&disp) && cols.contains(&self.vis_pos[c])
    }

    fn row_bg(&self, r: usize) -> Option<Color32> {
        let p = self.p;
        if self.pending.deleted.contains(&r) {
            Some(p.row_deleted)
        } else if r >= self.n_db {
            Some(p.row_inserted)
        } else if let Some((fr, a)) = self.flash
            && fr == r
        {
            Some(p.yolk.gamma_multiply(0.12 + 0.33 * a))
        } else if self.selected.is_some_and(|(sr, _)| sr == r) {
            Some(p.row_selected)
        } else {
            None
        }
    }

    fn rownum(&mut self, ui: &mut egui::Ui, r: usize) {
        let p = self.p;
        if let Some(bg) = self.row_bg(r) {
            ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(S1);
            if r >= self.n_db {
                ui.label(RichText::new(icon::PLUS).color(p.success));
            } else if self.pending.deleted.contains(&r) {
                ui.label(RichText::new(icon::MINUS).color(p.danger));
            } else {
                ui.label(
                    RichText::new((self.page.offset + r + 1).to_string())
                        .monospace()
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
            }
        });
    }

    fn cell(&mut self, ui: &mut egui::Ui, disp: usize, r: usize, c: usize) {
        let p = self.p;
        let page = self.page;
        let is_inserted = r >= self.n_db;
        let is_deleted = self.pending.deleted.contains(&r);
        let rect = ui.max_rect();
        let modified = self.pending.cells.contains_key(&(r, c));
        if let Some(bg) = self.row_bg(r) {
            ui.painter().rect_filled(rect, 0.0, bg);
        }
        if self.in_sel(disp, c) {
            ui.painter()
                .rect_filled(rect, 0.0, p.accent.gamma_multiply(0.22));
        }
        if self.find.set.contains(&(r, c)) {
            ui.painter()
                .rect_filled(rect, 0.0, p.yolk.gamma_multiply(0.30));
        }
        if modified && !is_deleted && !is_inserted {
            ui.painter().rect_filled(rect, 0.0, p.cell_modified);
            ui.painter().rect_stroke(
                rect.shrink(1.0),
                2.0,
                egui::Stroke::new(1.0, p.yolk),
                egui::StrokeKind::Inside,
            );
        }
        if self.find_cur == Some((r, c)) {
            ui.painter().rect_stroke(
                rect.shrink(0.5),
                2.0,
                egui::Stroke::new(1.5, p.yolk),
                egui::StrokeKind::Inside,
            );
        } else if self.selected == Some((r, c)) {
            self.sel_rect = Some(rect);
            ui.painter().rect_stroke(
                rect.shrink(0.5),
                2.0,
                egui::Stroke::new(1.5, p.accent_text),
                egui::StrokeKind::Inside,
            );
        }
        // Inline editor for the cell being edited.
        if let Some(e) = self.editing.as_mut()
            && e.row == r
            && e.col == c
            && e.kind != EditorKind::Text
        {
            // W4b: calendar / boolean / enum editors.
            special_editor(ui, rect, e, p, &mut self.actions);
            return;
        }
        if let Some(e) = self.editing.as_mut()
            && e.row == r
            && e.col == c
        {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut e.buf)
                    .desired_width(f32::INFINITY)
                    .font(TextStyle::Monospace)
                    .background_color(p.bg),
            );
            if e.fresh {
                resp.request_focus();
                e.fresh = false;
            }
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.actions.push(CellAction::Cancel);
            } else if resp.lost_focus() {
                self.actions.push(CellAction::Commit(r, c, e.value()));
            }
            return;
        }
        // X9 (2): a typed cell (number, timestamp) is formatted here, only
        // for the visible rows; text cells are borrowed from the page.
        let stored;
        let value: Option<&str> = if is_inserted {
            // A display order from before a revert may still name a staged
            // row that is gone: draw it empty rather than index past it.
            self.pending
                .inserted
                .get(r - self.n_db)
                .and_then(|row| row.get(c))
                .and_then(|v| v.as_deref())
        } else if let Some(v) = self.pending.cells.get(&(r, c)) {
            v.as_deref()
        } else {
            stored = page.rows.text(r, c);
            stored.as_deref()
        };
        let type_name = page.columns[c].type_name.as_str();
        match value {
            Some(v) if v == DEFAULT_TEXT => {
                ui.label(RichText::new("default").italics().color(p.grid.default))
                    .on_hover_text("the column default is used on insert");
            }
            Some(v) if page.columns[c].kind == TypeKind::Bool => {
                // W4b: booleans as a check box glyph + the word.
                let on = crate::celledit::bool_value(Some(v));
                let (glyph, word) = match on {
                    Some(true) => (icon::CHECK_SQUARE, "true"),
                    Some(false) => (icon::SQUARE, "false"),
                    None => (icon::QUESTION, v),
                };
                let col = if is_deleted { p.text_dim } else { p.text };
                let tone = if on == Some(true) {
                    p.grid.bool_true
                } else {
                    p.grid.bool_false
                };
                ui.label(RichText::new(glyph).color(tone));
                ui.label(RichText::new(word).color(if is_deleted { col } else { tone }));
            }
            Some(v) => {
                let one_line = v.lines().next().unwrap_or("");
                // W4b: never cut a Thai tone mark / vowel off its consonant.
                let short = dbreak_core::text::clip_chars(one_line, 400).to_owned();
                let right = self.numeric[c] || (type_name.is_empty() && is_numeric(v));
                let is_fk = self.fk_cols.get(c).copied().unwrap_or(false);
                let mut text = RichText::new(short).color(if is_deleted {
                    p.text_dim
                } else if is_fk {
                    p.grid.fk
                } else if right {
                    p.grid.number
                } else {
                    p.text
                });
                if is_fk && ui.rect_contains_pointer(rect) && ui.input(|i| i.modifiers.command) {
                    text = text.underline();
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if right {
                    text = text.monospace();
                }
                if is_deleted {
                    text = text.strikethrough();
                }
                let tip = |ui: &mut egui::Ui| {
                    let shown = dbreak_core::text::clip_chars(v, 600);
                    ui.label(RichText::new(shown).monospace());
                };
                let r = if right {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(text)
                    })
                    .inner
                } else {
                    ui.label(text)
                };
                cell_tooltip(&r, tip);
            }
            None => {
                ui.label(RichText::new("NULL").italics().color(p.grid.null));
            }
        }
        // W4b: enum cells of an editable result show their dropdown caret.
        if self.editable && !is_deleted && self.enums.get(c).is_some_and(|l| l.is_some()) {
            ui.painter().text(
                rect.right_center() - egui::vec2(8.0, 0.0),
                egui::Align2::RIGHT_CENTER,
                icon::CARET_DOWN,
                egui::FontId::proportional(11.0),
                p.text_faint,
            );
        }
        let resp = ui.interact(
            rect,
            ui.scope_id().with(("cell", r, c)),
            Sense::click_and_drag(),
        );
        let (pressed, shift, down) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.modifiers.shift,
                i.pointer.primary_down(),
            )
        });
        let command = ui.input(|i| i.modifiers.command);
        let fk_here = self.fk_cols.get(c).copied().unwrap_or(false) && value.is_some();
        if pressed && resp.is_pointer_button_down_on() && command && fk_here && !is_inserted {
            // W4b: ⌘-click follows the foreign key.
            self.actions.push(CellAction::Press(r, c, false));
            self.actions.push(CellAction::GoFk(r, c));
        } else if pressed && resp.is_pointer_button_down_on() {
            self.actions.push(CellAction::Press(r, c, shift));
        } else if self.dragging && down && ui.rect_contains_pointer(rect) {
            self.actions.push(CellAction::DragOver(r, c));
        }
        if resp.double_clicked() && !is_deleted {
            if is_long(value, &page.columns[c]) || !self.editable {
                self.actions.push(CellAction::Viewer(r, c));
            } else {
                self.actions.push(CellAction::Edit(r, c));
            }
        } else if resp.secondary_clicked() && !self.in_sel(disp, c) {
            self.actions.push(CellAction::ContextSelect(r, c));
        }
        let editable = self.editable;
        let has_incoming = self.has_incoming;
        let mut acts: Vec<CellAction> = Vec::new();
        resp.context_menu(|ui| {
            let mut item =
                |ui: &mut egui::Ui, glyph: &str, label: &str, key: &str, a: CellAction| {
                    let text = if key.is_empty() {
                        format!("{glyph}  {label}")
                    } else {
                        format!("{glyph}  {label}     {key}")
                    };
                    if ui.button(text).clicked() {
                        acts.push(a);
                        ui.close();
                    }
                };
            item(
                ui,
                icon::ARROWS_OUT,
                "Open in viewer",
                "↵",
                CellAction::Viewer(r, c),
            );
            if editable && !is_deleted {
                item(
                    ui,
                    icon::PENCIL_SIMPLE,
                    "Edit inline",
                    "",
                    CellAction::Edit(r, c),
                );
                item(
                    ui,
                    icon::PROHIBIT,
                    "Set NULL",
                    "",
                    CellAction::SetNull(r, c),
                );
                item(
                    ui,
                    icon::ASTERISK,
                    "Set DEFAULT",
                    "",
                    CellAction::SetDefault(r, c),
                );
                item(
                    ui,
                    icon::ARROW_COUNTER_CLOCKWISE,
                    "Revert cell",
                    "",
                    CellAction::RevertCell(r, c),
                );
            }
            if fk_here && !is_inserted {
                ui.separator();
                item(
                    ui,
                    icon::ARROW_SQUARE_OUT,
                    "Go to referenced row",
                    &crate::keymap::label(ui.ctx(), crate::keymap::Cmd::GoToReferenced),
                    CellAction::GoFk(r, c),
                );
            }
            if has_incoming && !is_inserted {
                if !fk_here {
                    ui.separator();
                }
                item(
                    ui,
                    icon::TREE_STRUCTURE,
                    "Related rows…",
                    &crate::keymap::label(ui.ctx(), crate::keymap::Cmd::RelatedRows),
                    CellAction::Related(r, rect.left_bottom()),
                );
            }
            ui.separator();
            for (how, label, key) in CopyAs::MENU {
                item(ui, icon::COPY, label, key, CellAction::Copy(how));
            }
            ui.separator();
            item(
                ui,
                icon::FUNNEL,
                "Filter by this value",
                "",
                CellAction::FilterBy(c, value.map(str::to_owned)),
            );
            if editable {
                ui.separator();
                item(
                    ui,
                    icon::MINUS,
                    "Delete row",
                    "⌘⌫",
                    CellAction::DeleteRow(r),
                );
                item(
                    ui,
                    icon::COPY_SIMPLE,
                    "Clone row",
                    "",
                    CellAction::CloneRow(r),
                );
                item(
                    ui,
                    icon::ARROW_COUNTER_CLOCKWISE,
                    "Revert row",
                    "",
                    CellAction::RevertRow(r),
                );
            }
        });
        self.actions.extend(acts);
    }
}

/// W4b: the calendar / boolean / enum editor of the cell being edited.
/// Enter or a pick commits, Escape cancels; a click outside the cell and
/// its popup commits a date and drops a boolean / enum edit.
fn special_editor(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    e: &mut Editing,
    p: &Palette,
    actions: &mut Vec<CellAction>,
) {
    use crate::celledit::{self as ce, DateParts};
    let (r, c) = (e.row, e.col);
    let esc = ui.input(|i| i.key_pressed(Key::Escape));
    if esc {
        actions.push(CellAction::Cancel);
        return;
    }
    let outside = ui.input(|i| {
        i.pointer.any_pressed()
            && i.pointer
                .press_origin()
                .is_some_and(|o| !rect.contains(o) && !e.popup.is_some_and(|pr| pr.contains(o)))
    });
    let popup_at = rect.left_bottom() + egui::vec2(0.0, 2.0);
    let area = |id: (&str, usize, usize)| {
        egui::Area::new(egui::Id::unique(id))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .constrain(true)
            .fixed_pos(popup_at)
    };
    match e.kind.clone() {
        EditorKind::Bool => {
            let cur = ce::bool_value(Some(&e.buf));
            let null_now = e.buf == NULL_TEXT;
            let mut pick: Option<Option<&str>> = None;
            ui.spacing_mut().item_spacing.x = 2.0;
            for (label, v, on) in [
                ("true", Some("true"), cur == Some(true)),
                ("false", Some("false"), cur == Some(false)),
                ("NULL", None, null_now),
            ] {
                if ui
                    .add(egui::Button::selectable(
                        on,
                        RichText::new(label).size(FS_SMALL),
                    ))
                    .clicked()
                {
                    pick = Some(v);
                }
            }
            if ui.input(|i| i.key_pressed(Key::Space)) {
                let next = ce::bool_cycle(cur, true);
                e.buf = match next {
                    Some(true) => "true".into(),
                    Some(false) => "false".into(),
                    None => NULL_TEXT.into(),
                };
            }
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                let v = (e.buf != NULL_TEXT).then(|| e.buf.clone());
                actions.push(CellAction::Commit(r, c, v));
            } else if let Some(v) = pick {
                actions.push(CellAction::Commit(r, c, v.map(str::to_owned)));
            } else if outside {
                actions.push(CellAction::Cancel);
            }
        }
        EditorKind::Enum(labels) => {
            ui.label(RichText::new(&e.buf).color(p.text));
            ui.painter().text(
                rect.right_center() - egui::vec2(8.0, 0.0),
                egui::Align2::RIGHT_CENTER,
                icon::CARET_UP,
                egui::FontId::proportional(11.0),
                p.accent_text,
            );
            let mut pick: Option<Option<String>> = None;
            let res = area(("enum_editor", r, c)).show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(rect.width().max(140.0));
                    for l in &labels {
                        let on = &e.buf == l;
                        if ui
                            .add(egui::Button::selectable(on, RichText::new(l).monospace()))
                            .clicked()
                        {
                            pick = Some(Some(l.clone()));
                        }
                    }
                    ui.separator();
                    if ui
                        .add(egui::Button::selectable(
                            e.buf == NULL_TEXT,
                            RichText::new("NULL").italics().color(p.text_faint),
                        ))
                        .clicked()
                    {
                        pick = Some(None);
                    }
                });
            });
            e.popup = Some(res.response.rect);
            // ↑ / ↓ walk the labels, Enter takes the current one.
            let (up, down, enter) = ui.input(|i| {
                (
                    i.key_pressed(Key::ArrowUp),
                    i.key_pressed(Key::ArrowDown),
                    i.key_pressed(Key::Enter),
                )
            });
            if (up || down) && !labels.is_empty() {
                let at = labels.iter().position(|l| l == &e.buf);
                let n = labels.len();
                let next = match (at, down) {
                    (Some(i), true) => (i + 1) % n,
                    (Some(i), false) => (i + n - 1) % n,
                    (None, _) => 0,
                };
                e.buf = labels[next].clone();
            }
            if let Some(v) = pick {
                actions.push(CellAction::Commit(r, c, v));
            } else if enter {
                let v = (e.buf != NULL_TEXT).then(|| e.buf.clone());
                actions.push(CellAction::Commit(r, c, v));
            } else if outside {
                actions.push(CellAction::Cancel);
            }
        }
        EditorKind::Date { time } => {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut e.buf)
                    .desired_width(f32::INFINITY)
                    .font(TextStyle::Monospace)
                    .hint_text(w::hint(if time {
                        "YYYY-MM-DD HH:MM:SS"
                    } else {
                        "YYYY-MM-DD"
                    }))
                    .background_color(p.bg),
            );
            if e.fresh {
                resp.request_focus();
                e.fresh = false;
            }
            let parsed = DateParts::parse(&e.buf);
            let today = chrono::Local::now().date_naive();
            let (cy, cm) = e.cal.unwrap_or_else(|| {
                let d = parsed.as_ref().map(|p| p.date).unwrap_or(today);
                (chrono::Datelike::year(&d), chrono::Datelike::month(&d))
            });
            let mut commit: Option<Option<String>> = None;
            let mut new_buf: Option<String> = None;
            let mut month = (cy, cm);
            let res = area(("date_editor", r, c)).show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
                    ui.horizontal(|ui| {
                        if ui
                            .small_button(icon::CARET_LEFT)
                            .on_hover_text("previous month")
                            .clicked()
                        {
                            month = ce::shift_month(cy, cm, -1);
                        }
                        let name = chrono::NaiveDate::from_ymd_opt(cy, cm, 1)
                            .map(|d| d.format("%B %Y").to_string())
                            .unwrap_or_default();
                        ui.add_sized(
                            [150.0, 18.0],
                            egui::Label::new(RichText::new(name).family(semibold())),
                        );
                        if ui
                            .small_button(icon::CARET_RIGHT)
                            .on_hover_text("next month")
                            .clicked()
                        {
                            month = ce::shift_month(cy, cm, 1);
                        }
                    });
                    let cell = egui::vec2(28.0, 22.0);
                    egui::Grid::new(("cal", r, c))
                        .spacing(egui::vec2(2.0, 2.0))
                        .show(ui, |ui| {
                            for d in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] {
                                ui.add_sized(
                                    cell,
                                    egui::Label::new(
                                        RichText::new(d).size(FS_SMALL).color(p.text_faint),
                                    ),
                                );
                            }
                            ui.end_row();
                            for (i, day) in ce::month_grid(cy, cm).into_iter().enumerate() {
                                match day {
                                    Some(d) => {
                                        let date = chrono::NaiveDate::from_ymd_opt(cy, cm, d);
                                        let on = parsed.as_ref().map(|p| p.date) == date;
                                        let mut text = RichText::new(d.to_string()).monospace();
                                        if date == Some(today) {
                                            text = text.underline().color(p.accent_text);
                                        }
                                        if ui
                                            .add_sized(cell, egui::Button::selectable(on, text))
                                            .clicked()
                                            && let Some(date) = date
                                        {
                                            let mut parts =
                                                parsed.clone().unwrap_or_else(|| DateParts {
                                                    date,
                                                    time: if time {
                                                        "00:00:00".into()
                                                    } else {
                                                        String::new()
                                                    },
                                                    tz: String::new(),
                                                });
                                            parts.date = date;
                                            new_buf = Some(parts.render());
                                        }
                                    }
                                    None => {
                                        ui.allocate_exact_size(cell, Sense::hover());
                                    }
                                }
                                if i % 7 == 6 {
                                    ui.end_row();
                                }
                            }
                        });
                    if time {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(icon::CLOCK).color(p.text_faint));
                            let base = parsed.clone();
                            let (mut h, mut m, mut s) =
                                base.as_ref().map(|b| b.hms()).unwrap_or((0, 0, 0));
                            let a = ui.add(egui::DragValue::new(&mut h).range(0..=23));
                            ui.label(":");
                            let b = ui.add(egui::DragValue::new(&mut m).range(0..=59));
                            ui.label(":");
                            let cc = ui.add(egui::DragValue::new(&mut s).range(0..=59));
                            if (a.changed() || b.changed() || cc.changed())
                                && let Some(mut parts) = base.clone()
                            {
                                parts.set_hms(h, m, s);
                                new_buf = Some(parts.render());
                            }
                            if let Some(tz) = base.as_ref().map(|b| b.tz.trim().to_owned())
                                && !tz.is_empty()
                            {
                                ui.label(
                                    RichText::new(format!("tz {tz}"))
                                        .monospace()
                                        .size(FS_SMALL)
                                        .color(p.text_faint),
                                )
                                .on_hover_text("the timezone text is kept as typed");
                            }
                        });
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.small_button("Now").clicked() {
                            let now = chrono::Local::now();
                            new_buf = Some(if time {
                                now.format("%Y-%m-%d %H:%M:%S%:z").to_string()
                            } else {
                                now.format("%Y-%m-%d").to_string()
                            });
                        }
                        if ui.small_button("NULL").clicked() {
                            commit = Some(None);
                        }
                        let ok = parsed.is_some() || e.buf.trim().is_empty();
                        if !ok {
                            ui.label(RichText::new("not a date").size(FS_SMALL).color(p.danger));
                        }
                        if ui
                            .add_enabled(ok, egui::Button::new(format!("{}  OK", icon::CHECK)))
                            .on_hover_text("stage the value (↵)")
                            .clicked()
                        {
                            commit = Some((!e.buf.trim().is_empty()).then(|| e.buf.clone()));
                        }
                    });
                });
            });
            e.popup = Some(res.response.rect);
            if month != (cy, cm) {
                e.cal = Some(month);
            }
            if let Some(b) = new_buf {
                e.buf = b;
                e.fresh = true;
            }
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            if let Some(v) = commit {
                actions.push(CellAction::Commit(r, c, v));
            } else if enter || outside {
                let v = e.buf.trim();
                if v.is_empty() {
                    actions.push(CellAction::Commit(r, c, None));
                } else if DateParts::parse(v).is_some() || outside {
                    actions.push(CellAction::Commit(r, c, Some(e.buf.clone())));
                }
            }
        }
        EditorKind::Text => {}
    }
}

/// What every header cell of one grid draws from.
struct HeaderCtx<'a> {
    page: &'a Page,
    keys: &'a [KeyMark],
    sort: &'a [SortKey],
    hidden_count: usize,
    filter: Option<&'a FilterCtx<'a>>,
    transposed: bool,
}

fn header_cell(
    ui: &mut egui::Ui,
    h: &HeaderCtx<'_>,
    c: usize,
    (freeze, pinned): (bool, bool),
    out: &mut Vec<HeaderAction>,
    mark: (f32, bool),
) {
    let HeaderCtx {
        page,
        keys,
        sort,
        hidden_count,
        filter,
        transposed,
    } = *h;
    let p = pal(ui);
    let col = &page.columns[c];
    // An unsorted column still shows a faint sort mark (brighter on hover)
    // so the header reads as clickable.
    let hot = ui.rect_contains_pointer(ui.max_rect());
    let names = |ui: &mut egui::Ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = S1;
            match keys.get(c).copied().unwrap_or(KeyMark::None) {
                KeyMark::Pk => {
                    ui.label(RichText::new(icon::KEY).color(p.yolk_text))
                        .on_hover_text("primary key");
                }
                KeyMark::Fk => {
                    ui.label(RichText::new(icon::LINK).color(p.accent_text))
                        .on_hover_text("foreign key");
                }
                KeyMark::PkFk => {
                    ui.label(RichText::new(icon::KEY).color(p.yolk_text));
                    ui.label(RichText::new(icon::LINK).color(p.accent_text))
                        .on_hover_text("primary and foreign key");
                }
                KeyMark::None => {}
            }
            ui.label(RichText::new(&col.name).family(semibold()).color(p.text));
            if pinned {
                ui.label(
                    RichText::new(icon::PUSH_PIN)
                        .size(FS_SMALL)
                        .color(p.text_dim),
                )
                .on_hover_text("pinned column");
            }
            if let Some(i) = sort.iter().position(|k| k.col == c) {
                let glyph = if sort[i].asc {
                    icon::ARROW_UP
                } else {
                    icon::ARROW_DOWN
                };
                ui.label(RichText::new(glyph).color(p.accent_text));
                if sort.len() > 1 {
                    ui.label(
                        RichText::new((i + 1).to_string())
                            .size(FS_SMALL - 1.0)
                            .color(p.accent_text),
                    );
                }
            } else {
                let tint = if hot { p.text_dim } else { p.text_faint };
                ui.label(
                    RichText::new(icon::CARET_UP_DOWN)
                        .size(FS_SMALL)
                        .color(tint),
                );
            }
        });
        if !col.type_name.is_empty() {
            ui.label(
                RichText::new(&col.type_name)
                    .monospace()
                    .size(FS_SMALL - 0.5)
                    .color(p.text_faint),
            );
        }
    };
    // X1: the filter row sits under the names (beside them when transposed);
    // the header's click area stops where it starts.
    let mut filter_rect = None;
    let r = match filter {
        Some(f) if transposed => ui.horizontal(|ui| {
            ui.vertical(names);
            let w = (ui.available_width() - S1).max(60.0);
            filter_rect = Some(filter_cell(ui, c, &col.name, f, w, out));
        }),
        Some(f) => ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.vertical(names);
            let w = ui.available_width();
            filter_rect = Some(filter_cell(ui, c, &col.name, f, w, out));
        }),
        None => ui.vertical(names),
    };
    let mut rect = r.response.rect.union(ui.max_rect());
    if let Some(fr) = filter_rect {
        if transposed {
            rect.max.x = fr.min.x - 2.0;
        } else {
            rect.max.y = fr.min.y - 1.0;
        }
    }
    // W2c Go to column: scroll the header into view, flash it for a second.
    if mark.1 {
        ui.scroll_to_rect(rect, Some(egui::Align::Center));
    }
    if mark.0 > 0.0 {
        ui.painter()
            .rect_filled(rect, 3.0, p.accent.gamma_multiply(0.35 * mark.0));
        ui.painter().rect_stroke(
            rect.shrink(0.5),
            3.0,
            egui::Stroke::new(1.5, p.accent.gamma_multiply(mark.0)),
            egui::StrokeKind::Inside,
        );
    }
    let resp = ui.interact(rect, ui.scope_id().with(("hdr", c)), Sense::click());
    tooltip_text(
        &resp,
        "click: sort · ⇧click: add a sort key · right-click: column menu",
    );
    if resp.clicked() {
        let shift = ui.input(|i| i.modifiers.shift);
        out.push(HeaderAction::Click(c, shift));
    }
    resp.context_menu(|ui| {
        let mut item = |ui: &mut egui::Ui, label: String, a: HeaderAction| {
            if ui.button(label).clicked() {
                out.push(a);
                ui.close();
            }
        };
        item(
            ui,
            format!("{}  Sort ascending", icon::SORT_ASCENDING),
            HeaderAction::Sort(vec![SortKey { col: c, asc: true }]),
        );
        item(
            ui,
            format!("{}  Sort descending", icon::SORT_DESCENDING),
            HeaderAction::Sort(vec![SortKey { col: c, asc: false }]),
        );
        if !sort.is_empty() {
            item(
                ui,
                format!("{}  Clear sort", icon::X),
                HeaderAction::Sort(Vec::new()),
            );
        }
        ui.separator();
        item(
            ui,
            format!("{}  Hide column", icon::EYE_SLASH),
            HeaderAction::Hide(c),
        );
        if hidden_count > 0 {
            item(
                ui,
                format!("{}  Show all columns ({hidden_count} hidden)", icon::EYE),
                HeaderAction::ShowAll,
            );
        }
        item(
            ui,
            format!(
                "{}  {} first column",
                icon::PUSH_PIN,
                if freeze { "Unfreeze" } else { "Freeze" }
            ),
            HeaderAction::Freeze,
        );
        item(
            ui,
            format!(
                "{}  {} column",
                icon::PUSH_PIN,
                if pinned { "Unpin" } else { "Pin" }
            ),
            HeaderAction::Pin(c),
        );
        ui.separator();
        item(
            ui,
            format!("{}  Load distinct values", icon::FUNNEL_SIMPLE),
            HeaderAction::ValuePick(c, resp.rect.left_bottom()),
        );
        item(
            ui,
            format!("{}  Copy column name", icon::COPY),
            HeaderAction::CopyName(c),
        );
    });
}

/// X1: one filter-row cell — the mini-language input (red outline and
/// tooltip on a parse error), value suggestions in the shared popup, and a
/// funnel that opens the value picker. Returns the cell's rectangle.
fn filter_cell(
    ui: &mut egui::Ui,
    c: usize,
    col: &str,
    f: &FilterCtx<'_>,
    width: f32,
    out: &mut Vec<HeaderAction>,
) -> egui::Rect {
    let p = pal(ui);
    let id = filter_cell_id(f.uid, c);
    let ctx = ui.ctx().clone();
    let focused = ctx.memory(|m| m.has_focus(id));
    let mut text = f.text.borrow().get(col).cloned().unwrap_or_default();
    let take_mine = |f: &FilterCtx<'_>| {
        let mut s = f.sug.borrow_mut();
        match s.take() {
            Some((cc, st)) if cc == c => Some(st),
            other => {
                *s = other;
                None
            }
        }
    };
    let mut st = take_mine(f);
    let mut accepted = false;
    if focused && let Some(item) = crate::ui::suggest_popup::keys(&ctx, &mut st) {
        text.truncate(item.start.min(text.len()));
        text.push_str(&item.insert);
        accepted = true;
    }
    let forced = focused && crate::keymap::take(&ctx, crate::keymap::Cmd::Complete);
    let enter = focused && st.is_none() && !accepted && ctx.input(|i| i.key_pressed(Key::Enter));
    let err = f.errs.get(col);
    let stroke = if err.is_some() {
        p.danger
    } else if !text.trim().is_empty() {
        p.accent_text
    } else {
        p.border_strong
    };
    let frame = egui::Frame::new()
        .fill(p.bg)
        .stroke(egui::Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(3, 0))
        .show(ui, |ui| {
            ui.set_width(width - 8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let w = (ui.available_width() - 16.0).max(24.0);
                let o = egui::TextEdit::singleline(&mut text)
                    .id(id)
                    .hint_text(w::hint("filter"))
                    .font(egui::FontId::monospace(FS_SMALL))
                    .frame(egui::Frame::NONE)
                    .margin(Margin::symmetric(1, 2))
                    .align(egui::Align2::LEFT_CENTER)
                    .min_size(egui::vec2(0.0, 20.0))
                    .desired_width(w)
                    .show(ui);
                if accepted {
                    let mut state = o.state.clone();
                    let end = egui::text::CCursor::new(text.chars().count());
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(end)));
                    state.store(&ctx, id);
                }
                let funnel = ui
                    .add(
                        egui::Button::new(
                            RichText::new(icon::FUNNEL_SIMPLE)
                                .size(FS_SMALL)
                                .color(p.text_dim),
                        )
                        .frame(false),
                    )
                    .on_hover_text("pick values");
                if funnel.clicked() {
                    out.push(HeaderAction::ValuePick(c, funnel.rect.left_bottom()));
                }
                // Where the funnel is, for the `filter-values` demo.
                ctx.data_mut(|d| d.insert_temp(id.with("funnel"), funnel.rect));
                o.response.response
            })
            .inner
        });
    let resp = frame.inner;
    let rect = frame.response.rect;
    if let Some(e) = err {
        frame.response.on_hover_text(e.as_str());
    } else {
        resp.clone()
            .on_hover_text("abc contains · =5 · >10 · 1..9 · a,b,c · null · !null · !x · ^x · ~re");
    }
    if resp.changed() || accepted {
        f.text.borrow_mut().insert(col.to_owned(), text.clone());
        out.push(HeaderAction::FilterEdit(accepted));
    }
    if enter {
        out.push(HeaderAction::FilterEdit(true));
    }
    if (resp.changed() || forced) && focused {
        st = crate::suggest::suggest_cell(&text, &(f.values)(c), forced)
            .map(crate::ui::suggest_popup::State::new);
    }
    if !ctx.memory(|m| m.has_focus(id)) && !accepted {
        st = None;
    }
    if let Some(s) = st.as_mut()
        && let Some(item) = crate::ui::suggest_popup::show(
            &ctx,
            id.with("suggest"),
            rect.left_bottom() + egui::vec2(0.0, 2.0),
            s,
        )
    {
        text.truncate(item.start.min(text.len()));
        text.push_str(&item.insert);
        f.text.borrow_mut().insert(col.to_owned(), text);
        out.push(HeaderAction::FilterEdit(true));
        ctx.memory_mut(|m| m.request_focus(id));
        st = None;
    }
    if let Some(s) = st {
        *f.sug.borrow_mut() = Some((c, s));
    }
    rect
}

/// One TableBuilder over `cols` (a frozen part or the scrolling part).
/// What the grid's parts (frozen, scrolling, transposed) all draw from.
struct Body<'a, 'c> {
    cells: &'a mut Cells<'c>,
    /// Page rows in display order.
    view: &'a [usize],
    row_h: f32,
    header: &'a dyn Fn(&mut egui::Ui, usize, &mut Vec<HeaderAction>),
    header_actions: &'a mut Vec<HeaderAction>,
    height: f32,
    /// Extra header height (the filter row).
    head_extra: f32,
}

/// One table part of the grid: which columns, and how it scrolls.
struct Part<'a> {
    salt: (u64, u64, &'a str),
    cols: &'a [usize],
    rownum: bool,
    widths: &'a [f32],
    resizable: bool,
    /// Offset to start at, row to scroll to, show the scroll bar.
    scroll: (Option<f32>, Option<usize>, bool),
}

fn table_part(ui: &mut egui::Ui, body: &mut Body<'_, '_>, part: Part<'_>) -> (f32, Vec<f32>) {
    let Part {
        salt,
        cols,
        rownum,
        widths,
        resizable,
        scroll,
    } = part;
    let (view, row_h, header, height, head_extra) = (
        body.view,
        body.row_h,
        body.header,
        body.height,
        body.head_extra,
    );
    let cells = &mut *body.cells;
    let header_actions = &mut *body.header_actions;
    let (offset, scroll_to, show_bar) = scroll;
    let header_h = row_h + 14.0 + head_extra;
    let mut table = TableBuilder::new(ui)
        .id_salt(salt)
        .striped(true)
        .resizable(resizable)
        .auto_shrink([false, false])
        .max_scroll_height(height - header_h)
        .min_scrolled_height(0.0)
        .animate_scrolling(false)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
    if !show_bar {
        table = table.scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    }
    if let Some(y) = offset {
        table = table.vertical_scroll_offset(y);
    }
    if let Some(d) = scroll_to {
        table = table.scroll_to_row(d, None);
    }
    if rownum {
        table = table.column(TCol::exact(52.0).resizable(false));
    }
    for (i, _) in cols.iter().enumerate() {
        let col = if resizable {
            TCol::initial(widths[i]).at_least(48.0).clip(true)
        } else {
            TCol::exact(widths[i]).clip(true)
        };
        table = table.column(col);
    }
    let mut seen_widths: Vec<f32> = Vec::new();
    let out = table
        .header(header_h, |mut h| {
            if rownum {
                h.col(|ui| {
                    ui.label(RichText::new("#").size(FS_SMALL).color(pal(ui).text_faint));
                });
            }
            for &c in cols {
                h.col(|ui| header(ui, c, header_actions));
            }
        })
        .body(|body| {
            seen_widths = body.widths().to_vec();
            body.rows(row_h, view.len(), |mut row| {
                let d = row.index();
                let r = view[d];
                if rownum {
                    row.col(|ui| cells.rownum(ui, r));
                }
                for &c in cols {
                    row.col(|ui| cells.cell(ui, d, r, c));
                }
            });
        });
    if rownum && !seen_widths.is_empty() {
        seen_widths.remove(0);
    }
    // The offset shared with the other half of a frozen grid: always inside
    // the rows, so neither half is pushed past them next frame.
    let y = w::clamp_scroll(
        out.state.clamped_offset().y,
        out.content_size.y,
        out.inner_rect.height(),
    );
    (y, seen_widths)
}

/// Width of the `column | type` column of the transposed grid.
const T_NAME_W: f32 = 210.0;
/// Width of one row-as-column in the transposed grid.
const T_COL_W: f32 = 170.0;

/// Index ranges of the cells inside `viewport` (content coordinates) of a
/// transposed grid: (display rows shown as columns, visible columns shown
/// as rows). Only these are laid out, so a 500-row page stays cheap.
pub(super) fn transposed_window(
    viewport: egui::Rect,
    head_h: f32,
    row_h: f32,
    n_rows: usize,
    n_cols: usize,
) -> (Range<usize>, Range<usize>) {
    let span = |lo: f32, hi: f32, size: f32, n: usize| {
        let a = ((lo.max(0.0)) / size).floor() as usize;
        let b = ((hi.max(0.0)) / size).ceil() as usize + 1;
        a.min(n)..b.min(n)
    };
    (
        span(
            viewport.min.x - T_NAME_W,
            viewport.max.x - T_NAME_W,
            T_COL_W,
            n_rows,
        ),
        span(
            viewport.min.y - head_h,
            viewport.max.y - head_h,
            row_h,
            n_cols,
        ),
    )
}

/// W1b transposed grid: every visible column is a row (the first column
/// shows name and type, with the usual sort / hide menu), every row of the
/// page is a column `#n`. Cells are the grid's own, addressed by the real (row,
/// column), so edits, selection, find and filter work unchanged.
fn transposed_part(
    ui: &mut egui::Ui,
    body: &mut Body<'_, '_>,
    salt: u64,
    vis: &[usize],
    scroll_to: Option<usize>,
) {
    let (view, row_h, header, height) = (body.view, body.row_h, body.header, body.height);
    let cells = &mut *body.cells;
    let header_actions = &mut *body.header_actions;
    let p = cells.p;
    let rh = row_h + 14.0;
    let head_h = row_h + 6.0;
    let n = view.len();
    let total = egui::vec2(
        T_NAME_W + n as f32 * T_COL_W,
        head_h + vis.len() as f32 * rh,
    );
    egui::ScrollArea::both()
        .id_salt(("transposed", salt))
        .auto_shrink([false, false])
        .max_height(height)
        .show_viewport(ui, |ui, vp| {
            let (rect, _) = ui.allocate_exact_size(total, Sense::hover());
            let origin = rect.min;
            let clip = ui.clip_rect();
            let (rows, cols) = transposed_window(vp, head_h, rh, n, vis.len());
            let body_clip = egui::Rect::from_min_max(
                egui::pos2(clip.min.x + T_NAME_W, clip.min.y + head_h),
                clip.max,
            );
            let at = |d: usize, i: usize| {
                egui::Rect::from_min_size(
                    origin + egui::vec2(T_NAME_W + d as f32 * T_COL_W, head_h + i as f32 * rh),
                    egui::vec2(T_COL_W, rh),
                )
            };
            // Body: stripes, cells, grid lines.
            for i in cols.clone() {
                let c = vis[i];
                if i % 2 == 1 {
                    let band = egui::Rect::from_min_max(
                        egui::pos2(clip.min.x, at(0, i).min.y),
                        egui::pos2(clip.max.x, at(0, i).max.y),
                    );
                    ui.painter().with_clip_rect(body_clip).rect_filled(
                        band,
                        0.0,
                        p.surface.gamma_multiply(0.5),
                    );
                }
                for d in rows.clone() {
                    let r = view[d];
                    let cr = at(d, i);
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(cr)
                            .layout(egui::Layout::left_to_right(egui::Align::Center))
                            .id_salt(("tcell", r, c)),
                    );
                    child.set_clip_rect(cr.intersect(body_clip));
                    child.add_space(S1 + 2.0);
                    cells.cell(&mut child, d, r, c);
                }
            }
            for d in rows.clone() {
                let x = at(d, 0).min.x;
                ui.painter().with_clip_rect(body_clip).vline(
                    x,
                    clip.y_range(),
                    egui::Stroke::new(1.0, p.border.gamma_multiply(0.6)),
                );
            }
            if let Some(d) = scroll_to.filter(|&d| d < n) {
                let first = cols.start.min(vis.len().saturating_sub(1));
                ui.scroll_to_rect(at(d, first), Some(egui::Align::Center));
            }
            // Sticky header: `#n` per row of the page; click selects the row.
            let top = clip.min.y;
            let head = egui::Rect::from_min_max(
                egui::pos2(clip.min.x, top),
                egui::pos2(clip.max.x, top + head_h),
            );
            ui.painter().rect_filled(head, 0.0, p.surface);
            ui.painter()
                .hline(head.x_range(), head.max.y, egui::Stroke::new(1.0, p.border));
            let head_clip = egui::Rect::from_min_max(
                egui::pos2(clip.min.x + T_NAME_W, top),
                egui::pos2(clip.max.x, top + head_h),
            );
            for d in rows.clone() {
                let r = view[d];
                let x = at(d, 0).min.x;
                let hr = egui::Rect::from_min_size(egui::pos2(x, top), egui::vec2(T_COL_W, head_h));
                let painter = ui.painter().with_clip_rect(head_clip);
                if let Some(bg) = cells.row_bg(r) {
                    painter.rect_filled(hr, 0.0, bg);
                }
                let (text, col) = if r >= cells.n_db {
                    (format!("{}  new", icon::PLUS), p.success)
                } else if cells.pending.deleted.contains(&r) {
                    (
                        format!("{}  #{}", icon::MINUS, cells.page.offset + r + 1),
                        p.danger,
                    )
                } else {
                    (format!("#{}", cells.page.offset + r + 1), p.text_dim)
                };
                painter.text(
                    hr.left_center() + egui::vec2(S2, 0.0),
                    egui::Align2::LEFT_CENTER,
                    text,
                    egui::FontId::monospace(FS_SMALL + 1.0),
                    col,
                );
                let resp = ui.interact(
                    hr.intersect(head_clip),
                    ui.scope_id().with(("thead", r)),
                    Sense::click(),
                );
                if resp.clicked() {
                    let c = vis.first().copied().unwrap_or(0);
                    cells.actions.push(CellAction::ContextSelect(r, c));
                }
            }
            // Sticky first column: name + type (sort on click, column menu).
            let left = clip.min.x;
            let name_clip = egui::Rect::from_min_max(
                egui::pos2(left, clip.min.y + head_h),
                egui::pos2(left + T_NAME_W, clip.max.y),
            );
            ui.painter().rect_filled(name_clip, 0.0, p.surface);
            ui.painter().vline(
                name_clip.max.x,
                clip.y_range(),
                egui::Stroke::new(1.0, p.border),
            );
            for i in cols {
                let y = at(0, i).min.y;
                let nr = egui::Rect::from_min_size(egui::pos2(left, y), egui::vec2(T_NAME_W, rh));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(nr.shrink2(egui::vec2(S2, 0.0)))
                        .layout(egui::Layout::left_to_right(egui::Align::Center))
                        .id_salt(("tname", vis[i])),
                );
                child.set_clip_rect(nr.intersect(name_clip));
                header(&mut child, vis[i], header_actions);
            }
            // Corner.
            let corner =
                egui::Rect::from_min_size(egui::pos2(left, top), egui::vec2(T_NAME_W, head_h));
            ui.painter().rect_filled(corner, 0.0, p.surface);
            ui.painter().text(
                corner.left_center() + egui::vec2(S2, 0.0),
                egui::Align2::LEFT_CENTER,
                format!("column  ·  {n} rows"),
                egui::FontId::proportional(FS_SMALL),
                p.text_faint,
            );
        });
}

pub(super) fn grid(
    ui: &mut egui::Ui,
    t: &mut ResultTab,
    opts: GridOpts<'_>,
    view: &[usize],
) -> GridAction {
    let mut out = GridAction::default();
    let Some(page) = t.page.as_ref() else {
        return out;
    };
    // Cleanup round: two-finger scrolling stops at the first / last row and
    // column (no rubber band, no momentum past the content).
    w::firm_scrolling(ui);
    let p = pal(ui);
    // X6b: the taller of the two line boxes a cell can hold (values in
    // Plex Mono, text in the UI face), so text and number cells share one
    // baseline whatever the UI font.
    let mono = ui
        .text_style_height(&TextStyle::Monospace)
        .max(ui.text_style_height(&TextStyle::Body));
    // W4b: compact keeps 2.5 px above / below the line box so stacked Thai
    // marks (ปั้น) and below vowels (ปู่) are not clipped by the cell.
    // X2: the app-wide density; the grid's own compact toggle wins.
    let density = crate::ui::tokens::appearance().density;
    let row_h = mono
        + if opts.compact {
            crate::ui::tokens::Density::Compact.row_pad()
        } else {
            density.row_pad()
        };
    let vis = visible_cols(page, opts.hidden, opts.prefs);
    let mut vis_pos = vec![usize::MAX; page.columns.len()];
    for (i, &c) in vis.iter().enumerate() {
        vis_pos[c] = i;
    }
    let hidden_count = page
        .columns
        .iter()
        .filter(|c| opts.prefs.hidden.contains(&c.name))
        .count();
    let numeric: Vec<bool> = page.columns.iter().map(is_numeric_type).collect();
    let sel = selection_rect(t, view, &vis);
    let stats = sel_stats(t, page, view, &vis, sel.clone());
    t.sel_stats = stats;
    let (find, find_cur) = match &t.find {
        Some(f) => {
            let hits = find_hits(t, page, view, &vis, &f.text);
            let m = &hits.order;
            let cur = m.get(f.current.min(m.len().saturating_sub(1))).copied();
            (hits, cur)
        }
        None => (Default::default(), None),
    };
    let scroll_to = t
        .scroll_to
        .take()
        .and_then(|r| view.iter().position(|&x| x == r));
    // W2c: Go to column (palette / Find in files) once the page has it.
    let now = ui.input(|i| i.time);
    let mut scroll_col = None;
    if let Some(name) = &t.goto_col
        && let Some(c) = page.columns.iter().position(|c| &c.name == name)
    {
        scroll_col = Some(c);
        t.flash_col = Some((name.clone(), now));
        t.goto_col = None;
    }
    const FLASH_SECS: f64 = 1.2;
    let flash: Option<(usize, f32)> = match &t.flash_col {
        Some((name, t0)) if now - t0 < FLASH_SECS => {
            ui.ctx().request_repaint();
            page.columns
                .iter()
                .position(|c| &c.name == name)
                .map(|c| (c, (1.0 - (now - t0) / FLASH_SECS) as f32))
        }
        _ => None,
    };
    let widths_for = |cols: &[usize]| -> Vec<f32> {
        cols.iter()
            .map(|&c| {
                let col = &page.columns[c];
                opts.prefs
                    .widths
                    .get(&col.name)
                    .copied()
                    .unwrap_or_else(|| default_width(col))
            })
            .collect()
    };
    // W4b: a jumped-to row glows for a moment.
    let flash_row = match t.flash_row {
        Some((r, t0)) if now - t0 < navigate::FLASH_ROW_SECS => {
            ui.ctx().request_repaint();
            Some((r, (1.0 - (now - t0) / navigate::FLASH_ROW_SECS) as f32))
        }
        _ => None,
    };
    let ResultTab {
        pending, editing, ..
    } = t;
    let mut cells = Cells {
        p,
        page,
        pending,
        editing,
        selected: t.selected,
        sel,
        vis_pos,
        find,
        find_cur,
        numeric,
        editable: opts.editable,
        dragging: t.dragging,
        n_db: page.rows.len(),
        actions: Vec::new(),
        fk_cols: opts.fk_cols,
        has_incoming: opts.has_incoming,
        flash: flash_row,
        sel_rect: None,
        enums: opts.enums,
    };
    let mut hacts: Vec<HeaderAction> = Vec::new();
    let keys = opts.keys;
    let sort = opts.sort.clone();
    let freeze_on = opts.freeze;
    // X1: pinned columns lead `vis`; they (or the first column when frozen)
    // form the fixed left part.
    let pinned_names: HashSet<&str> = opts.prefs.pinned.iter().map(String::as_str).collect();
    let n_pinned = vis
        .iter()
        .take_while(|&&c| pinned_names.contains(page.columns[c].name.as_str()))
        .count();
    let n_frozen = n_pinned.max(usize::from(freeze_on));
    // X1 filter row: candidate values per column for the cell suggestions
    // (enum labels, booleans, the page's most frequent values).
    let enums = opts.enums;
    let cell_values = |c: usize| -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = Vec::new();
        if let Some(Some(labels)) = enums.get(c) {
            v.extend(labels.iter().map(|l| (l.clone(), "enum".to_owned())));
        }
        if Kind::from(page.columns[c].kind) == Kind::Bool {
            v.extend(["true", "false"].map(|b| (b.to_owned(), String::new())));
        }
        let mut counts: HashMap<std::borrow::Cow<'_, str>, usize> = HashMap::new();
        for x in page.rows.column(c).filter_map(|v| v.text()) {
            *counts.entry(x).or_default() += 1;
        }
        let mut top: Vec<(std::borrow::Cow<'_, str>, usize)> = counts.into_iter().collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        for (x, n) in top.into_iter().take(12) {
            if x.chars().count() <= 80 && !v.iter().any(|(y, _)| *y == x) {
                v.push((x.into_owned(), format!("{n} on page")));
            }
        }
        v
    };
    // Only the open filter row needs copies of its texts.
    let errs = if opts.filter_row {
        t.row_errs.clone()
    } else {
        Default::default()
    };
    let fctx = FilterCtx {
        text: RefCell::new(if opts.filter_row {
            t.row_text.clone()
        } else {
            Default::default()
        }),
        errs: &errs,
        sug: RefCell::new(t.row_suggest.take()),
        uid: t.uid,
        values: &cell_values,
    };
    let filter = opts.filter_row.then_some(&fctx);
    let transposed = opts.transposed;
    let head_extra = if opts.filter_row && !transposed {
        FILTER_H
    } else {
        0.0
    };
    let hctx = HeaderCtx {
        page,
        keys,
        sort: &sort,
        hidden_count,
        filter,
        transposed,
    };
    let header = |ui: &mut egui::Ui, c: usize, out: &mut Vec<HeaderAction>| {
        let alpha = if flash.is_some_and(|(fc, _)| fc == c) {
            flash.map(|f| f.1).unwrap_or(0.0)
        } else {
            0.0
        };
        let mark = (alpha, scroll_col == Some(c));
        header_cell(
            ui,
            &hctx,
            c,
            (
                freeze_on,
                pinned_names.contains(page.columns[c].name.as_str()),
            ),
            out,
            mark,
        );
    };
    // The table state is keyed by the visible columns, so hiding one starts
    // fresh from the saved widths instead of shifting them.
    let vis_key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        vis.hash(&mut h);
        opts.compact.hash(&mut h);
        h.finish()
    };
    let height = ui.available_height();
    let width = ui.available_width();
    let mut new_widths: Vec<(usize, f32)> = Vec::new();
    let mut body = Body {
        cells: &mut cells,
        view,
        row_h,
        header: &header,
        header_actions: &mut hacts,
        height,
        head_extra,
    };
    if opts.transposed {
        transposed_part(ui, &mut body, vis_key, &vis, scroll_to);
    } else if n_frozen > 0 && vis.len() > n_frozen {
        let left_cols = &vis[..n_frozen];
        let right_cols = &vis[n_frozen..];
        let lw = widths_for(left_cols);
        let spacing = ui.spacing().item_spacing.x;
        let left_w = 52.0 + lw.iter().sum::<f32>() + spacing * (n_frozen as f32 + 1.0) + 2.0;
        let mut offsets = (t.scroll_y, t.scroll_y);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.allocate_ui_with_layout(
                egui::vec2(left_w, height),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_width(left_w);
                    let (y, _) = table_part(
                        ui,
                        &mut body,
                        Part {
                            salt: (vis_key, 1, "frozen"),
                            cols: left_cols,
                            rownum: true,
                            widths: &lw,
                            resizable: false,
                            scroll: (Some(t.scroll_y), scroll_to, false),
                        },
                    );
                    offsets.0 = y;
                },
            );
            let (rect, _) = ui.allocate_exact_size(egui::vec2(1.0, height), Sense::hover());
            ui.painter().vline(
                rect.center().x,
                rect.y_range(),
                egui::Stroke::new(1.0, p.border),
            );
            let rw = widths_for(right_cols);
            egui::ScrollArea::horizontal()
                .id_salt(("grid_h", vis_key))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // The scroll area inherits the row layout around it: the
                    // table's header and body must stack, not sit side by side.
                    ui.vertical(|ui| {
                        let (y, ws) = table_part(
                            ui,
                            &mut body,
                            Part {
                                salt: (vis_key, 2, "scroll"),
                                cols: right_cols,
                                rownum: false,
                                widths: &rw,
                                resizable: true,
                                scroll: (Some(t.scroll_y), scroll_to, true),
                            },
                        );
                        offsets.1 = y;
                        new_widths.extend(right_cols.iter().copied().zip(ws));
                    });
                });
        });
        // Whichever half the wheel moved wins; the other follows next frame.
        t.scroll_y = if (offsets.0 - t.scroll_y).abs() > 0.5 {
            offsets.0
        } else {
            offsets.1
        };
        if (offsets.0 - offsets.1).abs() > 0.5 {
            ui.ctx().request_repaint();
        }
    } else {
        let ws = widths_for(&vis);
        egui::ScrollArea::horizontal()
            .id_salt(("grid_h", vis_key))
            .auto_shrink([false, false])
            .max_width(width)
            .show(ui, |ui| {
                let (y, seen) = table_part(
                    ui,
                    &mut body,
                    Part {
                        salt: (vis_key, 0, "all"),
                        cols: &vis,
                        rownum: true,
                        widths: &ws,
                        resizable: true,
                        scroll: (None, scroll_to, true),
                    },
                );
                t.scroll_y = y;
                new_widths.extend(vis.iter().copied().zip(seen));
            });
    }
    // Remember widths the user dragged (rounded, so tiny jitter is ignored).
    for (c, wdt) in new_widths {
        let name = &page.columns[c].name;
        let wdt = wdt.round();
        let old = opts
            .prefs
            .widths
            .get(name)
            .copied()
            .unwrap_or_else(|| default_width(&page.columns[c]));
        if (old - wdt).abs() >= 1.0 && wdt > 0.0 {
            opts.prefs.widths.insert(name.clone(), wdt);
        }
    }
    let actions = std::mem::take(&mut cells.actions);
    let sel_rect = cells.sel_rect;
    drop(cells);
    let names: Vec<String> = page.columns.iter().map(|c| c.name.clone()).collect();

    let table_name = opts.table_name.clone();
    let row_text = fctx.text.into_inner();
    let row_suggest = fctx.sug.into_inner();
    for a in hacts {
        match a {
            HeaderAction::FilterEdit(now) => {
                out.filter_dirty = Some(out.filter_dirty.unwrap_or(false) || now);
            }
            HeaderAction::ValuePick(c, at) => out.value_pick = Some((c, at)),
            HeaderAction::Click(c, shift) => out.sort_click = Some((c, shift)),
            HeaderAction::Sort(k) => out.sort_set = Some(k),
            HeaderAction::Hide(c) => {
                opts.prefs.hidden.insert(names[c].clone());
            }
            HeaderAction::ShowAll => opts.prefs.hidden.clear(),
            HeaderAction::Freeze => out.toggle_freeze = true,
            HeaderAction::Pin(c) => {
                let name = &names[c];
                if let Some(i) = opts.prefs.pinned.iter().position(|p| p == name) {
                    opts.prefs.pinned.remove(i);
                } else {
                    opts.prefs.pinned.push(name.clone());
                }
            }
            HeaderAction::CopyName(c) => {
                ui.ctx().copy_text(names[c].clone());
                out.copied = Some("Copied column name".into());
            }
        }
    }
    if opts.filter_row {
        t.row_text = row_text;
        t.row_suggest = row_suggest;
    }
    if !ui.input(|i| i.pointer.primary_down()) {
        t.dragging = false;
    }
    for a in actions {
        match a {
            CellAction::Press(r, c, shift) => {
                // W4b: a click on another cell ends a calendar / boolean / enum editor.
                if let Some(e) = &t.editing
                    && (e.row, e.col) != (r, c)
                    && e.kind != EditorKind::Text
                {
                    let (er, ec) = (e.row, e.col);
                    let date = matches!(e.kind, EditorKind::Date { .. });
                    let v = (!e.buf.trim().is_empty()).then(|| e.buf.clone());
                    t.editing = None;
                    if date {
                        set_cell(t, er, ec, v);
                    }
                }
                if shift && t.selected.is_some() {
                    t.sel_end = Some((r, c));
                } else {
                    t.selected = Some((r, c));
                    t.sel_end = None;
                    t.dragging = true;
                }
            }
            CellAction::DragOver(r, c) => {
                if t.selected.is_some_and(|s| s != (r, c)) || t.sel_end.is_some() {
                    t.sel_end = Some((r, c));
                }
            }
            CellAction::ContextSelect(r, c) => {
                t.selected = Some((r, c));
                t.sel_end = None;
            }
            CellAction::Edit(r, c) => {
                let labels = opts.enums.get(c).cloned().flatten();
                start_edit(t, r, c, labels.as_deref());
            }
            CellAction::Viewer(r, c) => open_viewer(t, r, c),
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
            CellAction::Copy(how) => {
                let to = CopyTo {
                    dialect: opts.dialect,
                    table: &table_name,
                    guard: opts.formula_guard,
                };
                if let Some(label) = copy_selection(ui.ctx(), t, view, &vis, how, &to) {
                    out.copied = Some(label);
                }
            }
            CellAction::GoFk(r, c) => out.go_fk = Some((r, c)),
            CellAction::Related(r, at) => out.related = Some((r, at)),
            CellAction::FilterBy(c, v) => {
                let col = names[c].clone();
                out.chip = Some(match v {
                    Some(value) => view::Chip {
                        col,
                        op: view::Op::Eq,
                        value,
                    },
                    None => view::Chip {
                        col,
                        op: view::Op::IsNull,
                        value: String::new(),
                    },
                });
            }
        }
    }
    if opts.has_keys && t.editing.is_none() {
        // W4b: ⌘↓ / ⌘⇧↓ before the arrows move the selection.
        use crate::keymap::Cmd;
        if let Some((r, c)) = t.selected {
            if crate::keymap::take(ui.ctx(), Cmd::GoToReferenced) {
                if opts.fk_cols.get(c).copied().unwrap_or(false) {
                    out.go_fk = Some((r, c));
                }
            } else if crate::keymap::take(ui.ctx(), Cmd::RelatedRows) && opts.has_incoming {
                let at = sel_rect
                    .map(|r| r.left_bottom())
                    .unwrap_or_else(|| ui.max_rect().left_top());
                out.related = Some((r, at));
            }
        }
    }
    if opts.has_keys {
        let to = CopyTo {
            dialect: opts.dialect,
            table: &table_name,
            guard: opts.formula_guard,
        };
        keyboard(ui, t, view, &vis, &to, &mut out);
        if opts.editable && t.editing.is_none() {
            paste_keys(ui, t, &mut out);
        }
    }
    out
}

/// X1: ⌘V pastes into the selected cells (egui turns it into a Paste
/// event); ⌘⇧V asks the window for the clipboard and marks that paste as
/// new rows.
fn paste_keys(ui: &mut egui::Ui, t: &mut ResultTab, out: &mut GridAction) {
    if crate::keymap::take(ui.ctx(), crate::keymap::Cmd::PasteNewRows) {
        t.paste_new_rows = true;
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        return;
    }
    let text = ui.input_mut(|i| {
        let at = i
            .events
            .iter()
            .position(|e| matches!(e, egui::Event::Paste(_)))?;
        match i.events.remove(at) {
            egui::Event::Paste(s) => Some(s),
            _ => None,
        }
    });
    if let Some(text) = text {
        out.paste = Some((text, std::mem::take(&mut t.paste_new_rows)));
    }
}

/// X1: the selection aggregates, recomputed only when the selection (or
/// what is under it) changed; none for a single cell.
fn sel_stats(
    t: &ResultTab,
    page: &Page,
    view: &[usize],
    vis: &[usize],
    sel: Option<(
        std::ops::RangeInclusive<usize>,
        std::ops::RangeInclusive<usize>,
    )>,
) -> Option<(u64, view::SelStats)> {
    let (rows, cols) = sel.filter(|(r, c)| r.end() > r.start() || c.end() > c.start())?;
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        // X9 (2): the display order is cached; its build number stands for
        // it (hashing it was O(rows) per frame).
        (rows.clone(), cols.clone(), view_identity(t, view), vis).hash(&mut h);
        (&t.pending.cells, &t.pending.inserted).hash(&mut h);
        (page.rows.generation(), page.rows.len()).hash(&mut h);
        h.finish()
    };
    if let Some(prev) = t.sel_stats.as_ref().filter(|(k, _)| *k == key) {
        return Some(prev.clone());
    }
    let cols: Vec<usize> = cols.map(|i| vis[i]).collect();
    let number: Vec<bool> = page
        .columns
        .iter()
        .map(|c| Kind::from(c.kind) == Kind::Number)
        .collect();
    let number = &number;
    let stats = view::SelStats::of(rows.flat_map(|d| {
        let r = view[d];
        cols.iter().map(move |&c| {
            let v = cell_value(t, page, r, c).filter(|v| *v != DEFAULT_TEXT);
            (v, number[c])
        })
    }));
    Some((key, stats))
}

/// Arrow keys move the selection (Shift extends it), Enter opens the viewer,
/// Cmd+C copies, Cmd+A selects the page, Escape clears the range.
fn keyboard(
    ui: &mut egui::Ui,
    t: &mut ResultTab,
    view: &[usize],
    vis: &[usize],
    to: &CopyTo<'_>,
    out: &mut GridAction,
) {
    if t.editing.is_some() || view.is_empty() || vis.is_empty() {
        return;
    }
    let copy = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)));
    if copy && let Some(label) = copy_selection(ui.ctx(), t, view, vis, CopyAs::Tsv, to) {
        out.copied = Some(label);
    }
    if crate::keymap::take(ui.ctx(), crate::keymap::Cmd::GridSelectAll) {
        t.selected = Some((view[0], vis[0]));
        t.sel_end = Some((view[view.len() - 1], vis[vis.len() - 1]));
        return;
    }
    let Some((r, c)) = t.selected else {
        return;
    };
    if ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none()) {
        open_viewer(t, r, c);
        return;
    }
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        t.sel_end = None;
    }
    let (dr, dc, shift) = ui.input(|i| {
        let mut d = (0i64, 0i64);
        if i.key_pressed(Key::ArrowDown) {
            d.0 = 1;
        }
        if i.key_pressed(Key::ArrowUp) {
            d.0 = -1;
        }
        if i.key_pressed(Key::ArrowRight) {
            d.1 = 1;
        }
        if i.key_pressed(Key::ArrowLeft) {
            d.1 = -1;
        }
        (d.0, d.1, i.modifiers.shift)
    });
    if dr == 0 && dc == 0 {
        return;
    }
    let from = if shift {
        t.sel_end.unwrap_or((r, c))
    } else {
        (r, c)
    };
    let pr = view.iter().position(|&x| x == from.0).unwrap_or(0) as i64;
    let pc = vis.iter().position(|&x| x == from.1).unwrap_or(0) as i64;
    let nr = view[(pr + dr).clamp(0, view.len() as i64 - 1) as usize];
    let nc = vis[(pc + dc).clamp(0, vis.len() as i64 - 1) as usize];
    if shift {
        t.sel_end = Some((nr, nc));
    } else {
        t.selected = Some((nr, nc));
        t.sel_end = None;
    }
    t.scroll_to = Some(nr);
}

/// Start the inline editor on a cell; W4b: the editor follows the column
/// type (`labels` = the enum labels of the column, when known).
pub(super) fn start_edit(t: &mut ResultTab, r: usize, c: usize, labels: Option<&[String]>) {
    let Some(page) = t.page.as_ref() else {
        return;
    };
    let col = &page.columns[c];
    let kind = crate::celledit::editor_for(&col.type_name, col.kind, labels);
    let cur = cell_value(t, page, r, c).filter(|v| *v != DEFAULT_TEXT);
    let orig_null = cur.is_none();
    let orig_word = cur.as_deref() == Some(NULL_TEXT);
    let buf = match (&kind, cur) {
        (_, Some(v)) => v.into_owned(),
        (EditorKind::Date { .. }, None) => String::new(),
        (_, None) => NULL_TEXT.to_owned(),
    };
    t.selected = Some((r, c));
    t.sel_end = None;
    t.editing = Some(Editing {
        row: r,
        col: c,
        buf,
        fresh: true,
        orig_null,
        orig_word,
        kind,
        cal: None,
        popup: None,
    });
}

/// Open the cell viewer / editor popup on a cell.
pub(super) fn open_viewer(t: &mut ResultTab, r: usize, c: usize) {
    let Some(page) = t.page.as_ref() else {
        return;
    };
    let value = cell_value(t, page, r, c).map(std::borrow::Cow::into_owned);
    let column = page.columns[c].clone();
    t.selected = Some((r, c));
    t.viewer = Some(table::CellViewer::new(r, c, value, &column));
}

/// A plain-text [`cell_tooltip`] (column headers, plan tree rows: one per
/// widget of every result or plan ever drawn, like the cells).
fn tooltip_text(resp: &egui::Response, text: impl Into<egui::WidgetText>) {
    cell_tooltip(resp, |ui| {
        ui.label(text);
    });
}

/// The full value of a grid cell on hover, drawn in one fixed area.
/// `on_hover_ui` gives every cell its own tooltip area, and egui keeps the
/// state of every area id it has seen (and sorts them each frame): a day of
/// hovering left tens of thousands behind.
fn cell_tooltip(resp: &egui::Response, content: impl FnOnce(&mut egui::Ui)) {
    let id = egui::Id::unique("grid_cell_tip");
    let ctx = &resp.ctx;
    let shown_at = id.with("shown_at");
    let (now, since_click, since_move, down) = ctx.input(|i| {
        (
            i.time,
            i.pointer.time_since_last_click(),
            i.pointer.time_since_last_movement(),
            i.pointer.any_down(),
        )
    });
    // egui's own rules (delay, still pointer, not after a click) open it;
    // once shown it stays while the pointer is on the cell, and moving to
    // the next cell within the grace time shows that one right away.
    let grace = f64::from(ctx.global_style().interaction.tooltip_grace_time).max(0.1);
    let recent = ctx
        .data_mut(|d| d.get_temp::<f64>(shown_at))
        .is_some_and(|t| now - t <= grace);
    let open = resp.hovered()
        && (egui::Tooltip::should_show_tooltip(resp, false)
            || (recent && !down && since_click > since_move + 0.1));
    if !open {
        return;
    }
    let width = ctx.global_style().spacing.tooltip_width;
    let shown = egui::Popup::from_response(resp)
        .id(id)
        .kind(egui::PopupKind::Tooltip)
        .gap(4.0)
        .width(width)
        .sense(Sense::hover())
        .interactable(false)
        .show(|ui| {
            ui.style_mut().interaction.selectable_labels = false;
            content(ui);
        });
    if shown.is_some() {
        ctx.data_mut(|d| d.insert_temp(shown_at, now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cell tooltips still open on hover, every cell's in the one fixed
    /// area, and close when the pointer leaves.
    #[test]
    fn cell_tooltips_share_one_area_and_still_show() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        let mut h = Harness::builder()
            .with_size(egui::vec2(400.0, 300.0))
            .build_ui(|ui| {
                for i in 0..3 {
                    let r = ui.label(format!("cell {i}"));
                    cell_tooltip(&r, |ui| {
                        ui.label(format!("full value {i}"));
                    });
                }
                ui.add_space(80.0);
                ui.label("elsewhere");
            });
        let tip = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("grid_cell_tip"));
        for i in 0..3 {
            h.get_by_label(&format!("cell {i}")).hover();
            h.run_steps(6);
            assert!(
                h.query_by_label(&format!("full value {i}")).is_some(),
                "cell {i}"
            );
            assert!(h.ctx.memory(|m| m.areas().visible_last_frame(&tip)));
        }
        h.get_by_label("elsewhere").hover();
        h.run_steps(6);
        assert!(h.query_by_label("full value 2").is_none());
    }

    /// Header and plan-row tooltips (plain text on a bare `interact`
    /// rect) open in the same fixed area.
    #[test]
    fn header_tooltips_use_the_shared_area() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        let mut h = Harness::builder()
            .with_size(egui::vec2(400.0, 300.0))
            .build_ui(|ui| {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(120.0, 24.0), Sense::hover());
                let resp = ui.interact(rect, ui.scope_id().with(("hdr", 0)), Sense::click());
                tooltip_text(&resp, "sort hint");
                let r = ui.label("plan row");
                tooltip_text(&r, "loops: 1");
            });
        let tip = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("grid_cell_tip"));
        h.hover_at(egui::pos2(60.0, 20.0));
        h.run_steps(6);
        assert!(h.query_by_label("sort hint").is_some());
        assert!(h.ctx.memory(|m| m.areas().visible_last_frame(&tip)));
        h.get_by_label("plan row").hover();
        h.run_steps(6);
        assert!(h.query_by_label("loops: 1").is_some());
        assert!(h.ctx.memory(|m| m.areas().visible_last_frame(&tip)));
    }
    use crate::driver::ConstraintInfo;

    fn table_with(defs: &[(&str, &str)]) -> TableInfo {
        TableInfo {
            constraints: defs
                .iter()
                .map(|(kind, def)| ConstraintInfo {
                    name: "k".into(),
                    kind: ConstraintKind::from_code(kind),
                    definition: (*def).into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn fk_columns_reads_single_and_composite_keys() {
        let t = table_with(&[
            ("f", "FOREIGN KEY (menu_id) REFERENCES menu(id)"),
            ("f", "FOREIGN KEY (a, \"B c\") REFERENCES other(x, y)"),
            ("p", "PRIMARY KEY (id)"),
        ]);
        assert_eq!(fk_columns(&t), vec!["menu_id", "a", "B c"]);
    }

    #[test]
    fn numeric_types_are_recognised_by_name() {
        let pg = |t: &str| db::Column::new("c", t, &crate::driver::postgres::PG);
        assert!(is_numeric_type(&pg("int4")));
        assert!(is_numeric_type(&pg("numeric")));
        assert!(!is_numeric_type(&pg("text")));
        assert!(!is_numeric_type(&pg("timestamptz")));
    }

    #[test]
    fn transposed_window_lays_out_only_the_visible_cells() {
        let (head, row) = (30.0, 40.0);
        // Scrolled to the far left / top: the first row-columns and columns.
        let vp = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 300.0));
        let (rows, cols) = transposed_window(vp, head, row, 500, 7);
        assert_eq!(rows.start, 0);
        assert!(rows.end > ((900.0 - T_NAME_W) / T_COL_W) as usize);
        assert!(rows.end < 10);
        assert_eq!(cols, 0..7);
        // Scrolled right: the window moves, never past the page.
        let vp = egui::Rect::from_min_size(
            egui::pos2(T_NAME_W + 100.0 * T_COL_W, 0.0),
            egui::vec2(900.0, 300.0),
        );
        let (rows, _) = transposed_window(vp, head, row, 500, 7);
        assert_eq!(rows.start, 100);
        let vp = egui::Rect::from_min_size(egui::pos2(1e6, 0.0), egui::vec2(900.0, 300.0));
        let (rows, _) = transposed_window(vp, head, row, 500, 7);
        assert!(rows.is_empty() && rows.end == 500);
    }
}

#[cfg(test)]
mod thai_tests {
    use crate::ui::fonts::UiFace;
    use crate::ui::tokens::{Density, FS_BODY, FS_MONO};
    use egui::{Color32, FontFamily, FontId};

    /// Lay out `text` with the app's fonts (UI face `face`); returns
    /// (advance width, line height, ink top, ink bottom) relative to the
    /// line box.
    fn measure_with(
        face: UiFace,
        text: &str,
        size: f32,
        family: FontFamily,
    ) -> (f32, f32, f32, f32) {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx, face);
        let mut out = (0.0, 0.0, 0.0, 0.0);
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            let g = ui.painter().layout_no_wrap(
                text.to_owned(),
                FontId::new(size, family.clone()),
                Color32::WHITE,
            );
            out = (
                g.size().x,
                g.size().y,
                g.mesh_bounds.min.y,
                g.mesh_bounds.max.y,
            );
        });
        full.textures_delta.clear();
        out
    }

    fn measure(text: &str, size: f32, family: FontFamily) -> (f32, f32, f32, f32) {
        measure_with(UiFace::default(), text, size, family)
    }

    #[test]
    fn thai_marks_add_no_width() {
        // Above / below marks sit on their consonant (zero advance).
        let (plain, ..) = measure("ปน", FS_BODY, FontFamily::Proportional);
        let (marked, ..) = measure("ปั้น", FS_BODY, FontFamily::Proportional);
        assert!((plain - marked).abs() < 0.5, "{plain} vs {marked}");
    }

    #[test]
    fn stacked_thai_marks_fit_the_compact_row() {
        // The compact grid row is the monospace line height + 5 px and the
        // text is centred, so ink may spill 2.5 px above / below the line box
        // (mesh bounds carry ~1 px of glyph padding). ฎ / ฏ with a below
        // vowel (ฎุ) still lose about 1 px in compact mode only.
        let mono = measure("x", FS_MONO, FontFamily::Monospace).1;
        for (size, fam) in [
            (FS_BODY, FontFamily::Proportional),
            (FS_MONO, FontFamily::Monospace),
        ] {
            let (_, h, top, bottom) = measure("ปั้นสิบนึ่ง ญู ปู่ กุ้ง", size, fam);
            let spill = ((mono + 5.0) - h) / 2.0;
            assert!(top >= -spill - 0.01, "top {top} spill {spill}");
            assert!(
                bottom <= h + spill + 0.01,
                "bottom {bottom} h {h} spill {spill}"
            );
        }
    }

    #[test]
    fn thai_ink_fits_every_row_for_every_ui_font_and_density() {
        // X6b: the row is the taller line box (mono or the UI face) + the
        // density's pad; stacked marks and below vowels must stay inside.
        let thai = "ปั้นสิบนึ่ง ญู ปู่ กุ้ง";
        for face in UiFace::ALL {
            for ui_size in [12.0, 13.0, 14.0] {
                let mono_h = measure_with(face, "x", FS_MONO, FontFamily::Monospace).1;
                let body_h = measure_with(face, "x", ui_size, FontFamily::Proportional).1;
                let line = mono_h.max(body_h);
                for d in Density::ALL {
                    let row = line + d.row_pad();
                    for (size, fam) in [
                        (ui_size, FontFamily::Proportional),
                        (FS_MONO, FontFamily::Monospace),
                    ] {
                        let (_, h, top, bottom) = measure_with(face, thai, size, fam.clone());
                        let spill = (row - h) / 2.0;
                        assert!(
                            top >= -spill - 0.01 && bottom <= h + spill + 0.01,
                            "{face:?} {ui_size} {d:?} {fam:?}: ink {top}..{bottom} in {h} + {spill}"
                        );
                    }
                }
            }
        }
    }
}

/// The data grid driven through AccessKit (`egui_kittest`): cells are
/// found by their text, clicks select, header clicks ask for a sort.
#[cfg(test)]
mod kittest_tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    struct State {
        tab: ResultTab,
        prefs: shell::ColPrefs,
        last: Option<(usize, bool)>,
    }

    fn tab() -> ResultTab {
        let col = |n: &str| db::Column {
            name: n.into(),
            type_name: "text".into(),
            kind: TypeKind::Text,
        };
        let row = |v: &str| vec![Some(format!("{v}a")), Some(format!("{v}b")), None];
        ResultTab {
            page: Some(Page {
                columns: vec![col("alpha"), col("beta"), col("gamma")],
                rows: vec![row("1"), row("2"), row("3")].into(),
                offset: 0,
                page_size: 500,
                total: 3,
                precise: true,
            }),
            ..Default::default()
        }
    }

    fn harness<'a>() -> Harness<'a, State> {
        Harness::builder()
            .with_size(egui::vec2(800.0, 400.0))
            .with_context_setup(|ctx| crate::ui::fonts::install(ctx, Default::default()))
            .build_ui_state(
                |ui, s: &mut State| {
                    let view: Vec<usize> = (0..3).collect();
                    let opts = GridOpts {
                        editable: false,
                        hidden: None,
                        keys: &[KeyMark::None; 3],
                        prefs: &mut s.prefs,
                        freeze: false,
                        formula_guard: true,
                        dialect: db::dialect(db::Engine::Postgres),
                        compact: false,
                        has_keys: true,
                        sort: Vec::new(),
                        table_name: "t".into(),
                        transposed: false,
                        fk_cols: &[false; 3],
                        has_incoming: false,
                        enums: &[None, None, None],
                        filter_row: false,
                    };
                    let out = grid(ui, &mut s.tab, opts, &view);
                    if out.sort_click.is_some() {
                        s.last = out.sort_click;
                    }
                },
                State {
                    tab: tab(),
                    prefs: shell::ColPrefs::default(),
                    last: None,
                },
            )
    }

    #[test]
    fn grid_shows_values_and_null_and_selects_on_click() {
        let mut h = harness();
        h.run();
        h.get_by_label("alpha");
        h.get_by_label("3a");
        assert_eq!(h.get_all_by_label("NULL").count(), 3);
        h.get_by_label("2b").click();
        h.run();
        assert_eq!(h.state().tab.selected, Some((1, 1)));
    }

    #[test]
    fn a_display_order_naming_a_reverted_insert_draws_without_panicking() {
        // Owner's crash: Revert all cleared the staged inserts after the
        // frame had taken its display order, which still listed row 3
        // (`n_db + 0`); the cell painter indexed `inserted[0]`.
        let mut h = Harness::builder()
            .with_size(egui::vec2(800.0, 400.0))
            .with_context_setup(|ctx| crate::ui::fonts::install(ctx, Default::default()))
            .build_ui_state(
                |ui, s: &mut State| {
                    let view: Vec<usize> = (0..4).collect();
                    let opts = GridOpts {
                        editable: true,
                        hidden: None,
                        keys: &[KeyMark::None; 3],
                        prefs: &mut s.prefs,
                        freeze: false,
                        formula_guard: true,
                        dialect: db::dialect(db::Engine::Postgres),
                        compact: false,
                        has_keys: true,
                        sort: Vec::new(),
                        table_name: "t".into(),
                        transposed: false,
                        fk_cols: &[false; 3],
                        has_incoming: false,
                        enums: &[None, None, None],
                        filter_row: false,
                    };
                    let _ = grid(ui, &mut s.tab, opts, &view);
                },
                State {
                    tab: tab(),
                    prefs: shell::ColPrefs::default(),
                    last: None,
                },
            );
        h.run();
        h.get_by_label("3a");
    }

    #[test]
    fn a_pasted_own_copy_is_the_values_not_the_guarded_text() {
        let ctx = egui::Context::default();
        let mut t = tab();
        t.pending.cells.insert((0, 1), Some("=1+1".into()));
        t.pending.cells.insert((0, 2), Some(String::new()));
        t.selected = Some((0, 1));
        t.sel_end = Some((0, 2));
        let to = CopyTo {
            dialect: db::dialect(db::Engine::Postgres),
            table: "t",
            guard: true,
        };
        let view = [0, 1, 2];
        let (guarded, _) = copy_text(&t, &view, &view, CopyAs::Tsv, &to).unwrap();
        assert!(guarded.contains("'=1+1"), "{guarded}");
        copy_selection(&ctx, &t, &view, &view, CopyAs::Tsv, &to).unwrap();
        // Windows hands the text back with CRLF.
        let (text, own) = pasted(&ctx, guarded.replace('\n', "\r\n"));
        assert!(own);
        assert_eq!(
            view::parse_clip(&text),
            vec![vec![Some("=1+1".to_owned()), Some(String::new())]]
        );
        assert_eq!(pasted(&ctx, "else".into()), ("else".to_owned(), false));
        // The transposed grid copies what it shows: one column.
        t.transpose = true;
        let (text, _) = copy_text(&t, &view, &view, CopyAs::Tsv, &to).unwrap();
        assert_eq!(view::parse_clip(&text).len(), 2, "{text}");
    }

    #[test]
    fn the_text_null_is_not_turned_into_null() {
        let mut t = tab();
        t.pending.cells.insert((0, 1), Some(NULL_TEXT.into()));
        t.pending.cells.insert((0, 2), Some("x".into()));
        start_edit(&mut t, 0, 1, None);
        let e = t.editing.take().unwrap();
        assert_eq!(e.value(), Some(NULL_TEXT.to_owned()));
        start_edit(&mut t, 0, 2, None);
        let mut e = t.editing.take().unwrap();
        e.buf = NULL_TEXT.into();
        assert_eq!(e.value(), None);
    }

    #[test]
    fn header_click_asks_for_a_sort() {
        let mut h = harness();
        h.run();
        h.get_by_label("beta").click();
        h.run();
        assert_eq!(h.state().last, Some((1, false)));
    }
}
