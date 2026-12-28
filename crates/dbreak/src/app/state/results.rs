//! Result tabs: where their rows come from, staged edits, filters and the
//! query each page runs.

use super::*;

/// Where the rows of a result tab come from.
#[derive(Clone, Default)]
pub(super) enum Source {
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
pub(super) struct Pending {
    pub(super) cells: BTreeMap<(usize, usize), Option<String>>,
    pub(super) deleted: BTreeSet<usize>,
    pub(super) inserted: Vec<Vec<Option<String>>>,
    /// Where each staged insert shows: `None` = top of the grid, `Some(r)` =
    /// right below data row `r` (parallel to `inserted`).
    pub(super) inserted_after: Vec<Option<usize>>,
}

impl Pending {
    pub(super) fn is_empty(&self) -> bool {
        self.cells.is_empty() && self.deleted.is_empty() && self.inserted.is_empty()
    }
    pub(super) fn count(&self) -> usize {
        let rows_modified: BTreeSet<usize> = self.cells.keys().map(|(r, _)| *r).collect();
        rows_modified.len() + self.deleted.len() + self.inserted.len()
    }
    pub(super) fn clear(&mut self) {
        self.cells.clear();
        self.deleted.clear();
        self.inserted.clear();
        self.inserted_after.clear();
    }
    pub(super) fn push_insert(&mut self, row: Vec<Option<String>>, after: Option<usize>) {
        self.inserted.push(row);
        self.inserted_after.push(after);
    }
    pub(super) fn remove_insert(&mut self, k: usize) {
        if k < self.inserted.len() {
            self.inserted.remove(k);
        }
        if k < self.inserted_after.len() {
            self.inserted_after.remove(k);
        }
    }
}

/// X6: when a Load distinct values result came, and its (value, count) rows.
pub(super) type DistinctEntry = (std::time::Instant, Vec<(Option<String>, i64)>);

/// X6: seconds a Load distinct values result is reused.
pub(super) const DISTINCT_TTL: f64 = 300.0;

/// What one frame of a result view asks the app to do afterwards.
#[derive(Default)]
pub(super) struct ResultOut {
    pub(super) nav: Option<Nav>,
    /// X1: count distinct values for the value picker of result `uid`.
    pub(super) value_pick_sql: Option<(u64, String)>,
    /// X1: the WHERE popup wants this column's common values.
    pub(super) value_target: Option<(String, String, String)>,
    pub(super) submit: bool,
    pub(super) want_preview: bool,
    pub(super) blocked: Option<String>,
    pub(super) copied: Option<String>,
    /// W1a: open the Export window for this result.
    pub(super) open_export: bool,
    pub(super) count: bool,
    pub(super) page_size: Option<usize>,
    pub(super) goto: Option<usize>,
    pub(super) toggle_freeze: bool,
    pub(super) add_row: bool,
    /// X1: clipboard text to stage as new rows (⌘⇧V).
    pub(super) paste_rows: Option<String>,
    pub(super) delete_rows: bool,
    pub(super) find: bool,
    pub(super) grid: Option<grid::GridAction>,
    /// Explain / Fix from the error banner (V6).
    pub(super) ai: Option<Ask>,
    /// W4b: "Ask about this result".
    pub(super) ask_result: bool,
    /// X9: let go of the result the session holds open.
    pub(super) close_cursor: bool,
}

pub(super) struct Editing {
    pub(super) row: usize,
    pub(super) col: usize,
    pub(super) buf: String,
    pub(super) fresh: bool,
    /// The cell was NULL: leaving the buffer empty keeps it NULL.
    pub(super) orig_null: bool,
    /// W11: the cell held the text `<null>`, which stands for NULL when typed.
    pub(super) orig_word: bool,
    /// W4b: the editor this column gets (text, calendar, boolean, enum).
    pub(super) kind: crate::celledit::EditorKind,
    /// W4b: month shown in the calendar (year, month).
    pub(super) cal: Option<(i32, u32)>,
    /// W4b: the editor popup's rect last frame (clicks inside keep editing).
    pub(super) popup: Option<egui::Rect>,
}

impl Editing {
    /// What the text editor's buffer stands for.
    pub(super) fn value(&self) -> Option<String> {
        let null =
            (self.buf == NULL_TEXT && !self.orig_word) || (self.buf.is_empty() && self.orig_null);
        (!null).then(|| self.buf.clone())
    }
}

/// X9 (2): what `grid::display_rows` depends on.
#[derive(PartialEq)]
pub(super) struct ViewKey {
    pub(super) generation: u64,
    pub(super) rows: usize,
    pub(super) client: bool,
    pub(super) sort: Vec<view::SortKey>,
    pub(super) chips: Vec<view::Chip>,
    pub(super) inserted_after: Vec<Option<usize>>,
    pub(super) inserted: usize,
}

#[derive(Default)]
pub(super) struct ResultTab {
    /// X6: Data / Structure side of a table opened from the explorer.
    pub(super) view: structure::View,
    pub(super) structure: Option<Box<structure::StructView>>,
    /// Data source the rows came from (V3); a console may switch later.
    pub(super) source_id: String,
    pub(super) source_name: String,
    /// Not editable now: another session, or a guarded source with writes closed.
    pub(super) locked: bool,
    /// Stable id for the dock tab (indices shift when tabs close).
    pub(super) uid: u64,
    pub(super) title: String,
    pub(super) sql: String,
    /// X8: DBreak appended `LIMIT n` (+ OFFSET) to `sql` itself (explorer
    /// tables); the results toolbar says so and shows the statement sent.
    pub(super) limit_added: Option<usize>,
    /// X9: `sql` is the user's own statement, paged by a stream cut
    /// (`RunMode::Stream`): sent byte for byte, never with a LIMIT.
    pub(super) streamed: bool,
    /// X9: the session holds the rest of this result open; Fetch more /
    /// Next page continue it instead of running the statement again.
    pub(super) cursor_open: bool,
    pub(super) page: Option<Page>,
    pub(super) error: Option<String>,
    pub(super) affected: Option<u64>,
    pub(super) elapsed_ms: u128,
    pub(super) running: bool,
    pub(super) source: Source,
    /// Primary-key column names once the table's columns are known.
    pub(super) pk: Option<Vec<String>>,
    pub(super) pending: Pending,
    pub(super) editing: Option<Editing>,
    pub(super) selected: Option<(usize, usize)>,
    pub(super) preview: Option<String>,
    /// Clear staged edits when the next page arrives (after a good submit).
    pub(super) clear_on_load: bool,
    /// X9: a partial submit is in flight with these staged changes; the rest
    /// stay staged when it lands.
    pub(super) submitting: Option<BTreeSet<Origin>>,
    /// The request in flight is a Submit (a failure means "rolled back"),
    /// not a reload.
    pub(super) write_in_flight: bool,
    /// Text in the WHERE box that was not applied with Enter yet; the
    /// source's `filter` stays what the rows were read with.
    pub(super) where_draft: Option<String>,
    /// A DDL tab instead of a result (generated from the catalog model).
    pub(super) ddl: Option<String>,
    /// Hint under the DDL tab's toolbar (where the text came from).
    pub(super) ddl_note: Option<String>,
    /// Bind parameters sent with `sql` (engines that take them, V5).
    pub(super) params: Vec<Option<String>>,
    /// `sql` with the parameters inlined as literals (export, count).
    pub(super) inline_sql: Option<String>,
    /// Where the statement sits in the console text (for results-in-editor).
    pub(super) range: Option<Range<usize>>,
    /// Parsed `EXPLAIN (FORMAT JSON)` output, drawn as a tree instead of a grid.
    pub(super) plan: Option<plan::Plan>,
    /// X6: Tree / Graph / Compare and the graph camera.
    pub(super) plan_ui: plan_graph::PlanUi,
    /// X6: the next page arriving is appended (Fetch more).
    pub(super) append_next: bool,
    /// Review #15: a partial submit added or removed rows in the loaded
    /// page, so its length no longer matches the rows read from the server
    /// (and its last row may be a local insert): Fetch more reloads from
    /// the top instead of continuing after it.
    pub(super) paging_stale: bool,
    /// X9 (2): how the last explorer-table page was asked for (keyset after
    /// the last row, or OFFSET and what it costs the server).
    pub(super) paging: Paging,
    /// Hidden from the in-editor results list (the tab stays).
    pub(super) inline_hidden: bool,
    /// Column statistics panel open.
    pub(super) show_stats: bool,

    // ---- V2 data table
    /// Client-side sort of the loaded page (console results).
    pub(super) sort: Vec<view::SortKey>,
    /// Filter chips (server-side for explorer tables, else on the page).
    pub(super) chips: Vec<view::Chip>,
    pub(super) chip_draft: table::ChipDraft,
    /// X1: the filter bar is shown although no filter is active.
    pub(super) filter_open: bool,
    /// X1: the filter row under the column headers is shown.
    pub(super) filter_row: bool,
    /// X1: text typed in the filter row, per column name.
    pub(super) row_text: BTreeMap<String, String>,
    /// X1: the chips each filter-row cell produced (they live in `chips`
    /// too; this says which ones the cell owns).
    pub(super) row_chips: BTreeMap<String, Vec<view::Chip>>,
    /// X1: parse errors of filter-row cells, per column name.
    pub(super) row_errs: BTreeMap<String, String>,
    /// X1: the suggestion popup of a filter-row cell (page column index).
    pub(super) row_suggest: Option<(usize, crate::ui::suggest_popup::State)>,
    /// X1: when a filter-row cell last changed (applied 350 ms later).
    pub(super) row_dirty_at: Option<f64>,
    /// X1: the value picker opened from a filter-row funnel.
    pub(super) value_pick: Option<table::ValuePick>,
    /// X1: aggregates of the selected cells (more than one) for the status
    /// bar, and the hash of what they were computed from.
    pub(super) sel_stats: Option<(u64, view::SelStats)>,
    /// X9 (2): display order of the rows (client sort / filter / staged
    /// inserts), rebuilt only when one of its inputs changes; see
    /// `grid::display_rows`.
    /// (key, build number, display order); the build number names this
    /// order in other caches' keys (sel stats, find).
    pub(super) view_cache: std::cell::RefCell<Option<CachedView>>,
    /// X9 (2): Find-in-result matches of the last frame, keyed by a hash of
    /// the needle, display order, visible columns and the rows; scanning
    /// every cell each frame was O(rows × columns).
    pub(super) find_cache: std::cell::RefCell<Option<(u64, std::rc::Rc<FindHits>)>>,
    /// X1: the next clipboard paste becomes new rows (⌘⇧V asked for it).
    pub(super) paste_new_rows: bool,
    /// X1: the suggestion popup of the WHERE input, and the value-cache
    /// generation it was built with.
    pub(super) where_suggest: Option<crate::ui::suggest_popup::State>,
    pub(super) where_gen: u64,

    pub(super) find: Option<table::Find>,
    /// W1b: the whole page transposed (columns as rows, rows as columns).
    pub(super) transpose: bool,
    /// W1b Record view: the selected row as `column | value` instead of the
    /// grid (what `transpose` did before W1b).
    pub(super) record_view: bool,
    pub(super) viewer: Option<table::CellViewer>,
    pub(super) banner: Option<table::Banner>,
    /// Other corner of a range selection (`selected` is the anchor).
    pub(super) sel_end: Option<(usize, usize)>,
    pub(super) dragging: bool,
    /// Data row to bring into view on the next frame.
    pub(super) scroll_to: Option<usize>,
    /// Vertical offset shared by the frozen and the scrolling halves.
    pub(super) scroll_y: f32,
    pub(super) goto_row: String,
    /// Absolute row (0-based) to select once the page that holds it lands.
    pub(super) select_after_load: Option<usize>,
    pub(super) counting: bool,
    pub(super) export: Option<table::ExportJob>,
    pub(super) export_done: Option<String>,
    pub(super) record_edit: Option<Editing>,
    /// Frame the viewer popup was last drawn in (+1; 0 = never).
    pub(super) viewer_frame: u64,
    /// W1b: opened from the explorer (a DDL tab): lives in the editor area.
    pub(super) editor_tab: bool,
    /// W2c: scroll this column into view once the page has it (Go to column).
    pub(super) goto_col: Option<String>,
    /// W2c: header highlighted since this time (egui seconds).
    pub(super) flash_col: Option<(String, f64)>,
    /// W4b: data row glowing since this time (Go to referenced row).
    pub(super) flash_row: Option<(usize, f64)>,
    /// W4b: select and flash the first row when the next page lands.
    pub(super) flash_on_load: bool,
    /// W4b: whole-table statistics of a column (side pane).
    pub(super) col_stats: Option<navigate::StatsState>,
    /// W4b: kept when the console runs again (unpinned results are replaced).
    pub(super) pinned: bool,
    /// W4b: shown as a chart instead of the grid.
    pub(super) chart: Option<chart::ChartView>,
    /// egui state of the Record view / panel and the combo lists (dropped
    /// when the result closes).
    pub(super) egui: egui_gc::Ids,
}

impl ResultTab {
    /// A vertical scroll area (no auto-shrink) salted with `salt`, whose
    /// id is noted so closing the result drops its state. The id is taken
    /// from the scroll area's output: egui salts it once more
    /// (`scope.with(IdSalt::new(salt))`), so `make_persistent_id(salt)`
    /// would name another id.
    pub(super) fn scroll_area<R>(
        &mut self,
        ui: &mut egui::Ui,
        salt: impl egui::AsIdSalt,
        add: impl FnOnce(&mut egui::Ui, &mut Self) -> R,
    ) -> egui::scroll_area::ScrollAreaOutput<R> {
        let out = egui::ScrollArea::vertical()
            .id_salt(salt)
            .auto_shrink([false, false])
            .show(ui, |ui| add(ui, self));
        self.egui.scroll(out.id);
        out
    }

    /// X1: chip `i` was typed in the filter row (shown in its cell, not in
    /// the filter bar).
    pub(super) fn row_chip(&self, i: usize) -> bool {
        self.chips.get(i).is_some_and(|c| {
            self.row_chips
                .get(&c.col)
                .is_some_and(|owned| owned.contains(c))
        })
    }

    /// X1: remove chip `i`; a chip owned by a filter-row cell clears the cell.
    pub(super) fn remove_chip(&mut self, i: usize) {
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
    pub(super) fn set_row_filter(&mut self, col: &str, text: String, chips: Vec<view::Chip>) {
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
    pub(super) fn where_text(&self) -> &str {
        match &self.source {
            Source::Table { filter, .. } => filter,
            Source::Console => "",
        }
    }

    /// W1b: shown as a tab of the editor area (tables opened from the
    /// explorer, DDL) rather than in the console's Results.
    pub(super) fn in_editor_area(&self) -> bool {
        self.editor_tab
            || matches!(
                self.source,
                Source::Table {
                    from_console: false,
                    ..
                }
            )
    }

    pub(super) fn table(&self) -> Option<(&str, &str, bool)> {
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
    pub(super) fn hidden_col(&self) -> Option<usize> {
        let (_, _, from_console) = self.table()?;
        if from_console || !self.pk.as_ref().is_some_and(|pk| pk.is_empty()) {
            return None;
        }
        let page = self.page.as_ref()?;
        let last = page.columns.len().checked_sub(1)?;
        matches!(page.columns[last].name.as_str(), "ctid" | "rowid").then_some(last)
    }

    pub(super) fn editable(&self) -> bool {
        !self.locked
            && self.table().is_some()
            && self.pk.is_some()
            && self.page.is_some()
            && !self.running
            && self.no_row_identity().is_none()
    }

    /// X9: why rows of this table cannot be told apart, so grid edits are
    /// refused: no primary key and no hidden row id (`ctid` / `rowid`).
    /// Matching rows on every column could hit duplicates.
    pub(super) fn no_row_identity(&self) -> Option<String> {
        let (_, name, _) = self.table()?;
        let pk = self.pk.as_ref()?;
        if !pk.is_empty() || self.hidden_col().is_some() {
            return None;
        }
        Some(format!(
            "{name} has no primary key, so DBreak cannot tell its rows apart and \
             refuses grid edits. Add a primary key, or write the UPDATE yourself \
             in the console."
        ))
    }

    /// Server-side ORDER BY of a table opened from the explorer; `None` for
    /// results sorted on the client.
    pub(super) fn server_order(&self) -> Option<&Vec<(String, bool)>> {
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
    pub(super) fn prefs_key(&self) -> String {
        match self.table() {
            Some((s, n, _)) => format!("{s}.{n}"),
            None => format!("result:{}", self.uid),
        }
    }

    /// The SELECT behind the rows, without paging (export, count).
    pub(super) fn base_select(&self, d: &dyn db::Dialect) -> String {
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
/// X9 (2): a cached display order: its key, build number and the rows.
pub(super) type CachedView = (ViewKey, u64, std::rc::Rc<Vec<usize>>);

/// X9 (2): Find-in-result matches in display order, and as a set for painting.
#[derive(Default)]
pub(super) struct FindHits {
    pub(super) order: Vec<(usize, usize)>,
    pub(super) set: HashSet<(usize, usize)>,
}

/// X9 (2): how an explorer-table page was asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Paging {
    #[default]
    First,
    /// `where (key) > (last row's key)`: the server seeks, cost independent
    /// of how many rows are already loaded.
    Keyset,
    /// `offset n`: the server reads and throws away `n` rows first.
    Offset(usize),
}

/// X9 (2): the keyset boundary after the last loaded row of a table tab, when
/// the ORDER BY makes one: its leading columns are exactly the primary key
/// (unique and NOT NULL; columns after it never decide). `None` = OFFSET.
pub(super) fn keyset_keys(
    order: &[(String, bool)],
    pk: &[String],
    page: &Page,
) -> Option<Vec<(String, bool, String, bool)>> {
    if pk.is_empty() || order.len() < pk.len() {
        return None;
    }
    let lead = &order[..pk.len()];
    if !pk.iter().all(|k| lead.iter().any(|(c, _)| c == k)) {
        return None;
    }
    let last = page.rows.len().checked_sub(1)?;
    lead.iter()
        .map(|(c, asc)| {
            let i = page.columns.iter().position(|col| &col.name == c)?;
            let v = page.rows.text(last, i)?;
            let col = &page.columns[i];
            // Review #28: a SQLite column without type affinity (no or an
            // unknown declared type: `id primary key`, `blob`, STRICT `any`)
            // does not convert `'500'` to a number, so `id > '500'` never
            // matched an integer key: send plain numbers bare there too.
            let typeless = matches!(col.type_name.trim(), "" | "blob" | "any");
            let number = col.kind == TypeKind::Number
                || (typeless && dbreak_core::dialect::is_plain_number(&v));
            Some((c.clone(), *asc, v.into_owned(), number))
        })
        .collect()
}

pub(super) fn order_by(order: &[(String, bool)], d: &dyn db::Dialect) -> String {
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
