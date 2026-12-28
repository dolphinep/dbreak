//! Staged grid edits (set, insert, delete, paste, clone) and the DML that
//! submits them.

use std::borrow::Cow;

use super::*;

/// Current value of a cell: staged edit first, then the loaded row.
pub(super) fn cell_value<'a>(
    t: &'a ResultTab,
    page: &'a Page,
    row: usize,
    col: usize,
) -> Option<Cow<'a, str>> {
    let n = page.rows.len();
    if row >= n {
        return t
            .pending
            .inserted
            .get(row - n)?
            .get(col)?
            .as_deref()
            .map(Cow::Borrowed);
    }
    match t.pending.cells.get(&(row, col)) {
        Some(v) => v.as_deref().map(Cow::Borrowed),
        None => page.rows.text(row, col),
    }
}

pub(super) fn set_cell(t: &mut ResultTab, row: usize, col: usize, value: Option<String>) {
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
    if page.rows.text(row, col).as_deref() == value.as_deref() {
        t.pending.cells.remove(&(row, col));
    } else {
        t.pending.cells.insert((row, col), value);
    }
}

pub(super) fn delete_row(t: &mut ResultTab, row: usize) {
    let n = t.page.as_ref().map(|p| p.rows.len()).unwrap_or(0);
    if row >= n {
        // A row that only exists in the grid simply disappears.
        t.pending.remove_insert(row - n);
        t.selected = None;
        t.editing = None;
    } else {
        t.pending.deleted.insert(row);
        t.pending.cells.retain(|(r, _), _| *r != row);
    }
}

pub(super) fn revert_row(t: &mut ResultTab, row: usize) {
    let n = t.page.as_ref().map(|p| p.rows.len()).unwrap_or(0);
    if row >= n {
        t.pending.remove_insert(row - n);
        t.selected = None;
        t.editing = None;
    } else {
        t.pending.deleted.remove(&row);
        t.pending.cells.retain(|(r, _), _| *r != row);
    }
}

/// Drop every staged change of the tab (the toolbar's Revert all), and
/// whatever pointed at a staged row: the selection, a range end, an open
/// editor, a cell viewer or a pending scroll on an insert that is gone.
pub(super) fn revert_all(t: &mut ResultTab) {
    t.pending.clear();
    t.editing = None;
    t.record_edit = None;
    t.preview = None;
    t.error = None;
    t.banner = None;
    let n = t.page.as_ref().map(|p| p.rows.len()).unwrap_or(0);
    let gone = |cell: Option<(usize, usize)>| cell.is_some_and(|(r, _)| r >= n);
    if gone(t.selected) || gone(t.sel_end) {
        t.selected = None;
        t.sel_end = None;
    }
    if t.scroll_to.is_some_and(|r| r >= n) {
        t.scroll_to = None;
    }
    if t.viewer.as_ref().is_some_and(|v| v.row >= n) {
        t.viewer = None;
    }
    if t.flash_row.is_some_and(|(r, _)| r >= n) {
        t.flash_row = None;
    }
}

/// Where a new row shows: below the selected row (a staged insert keeps
/// its own place), else at the top.
pub(super) fn insert_anchor(t: &ResultTab) -> Option<usize> {
    let n = t.page.as_ref().map(|p| p.rows.len()).unwrap_or(0);
    let (r, _) = t.selected?;
    if r < n {
        Some(r)
    } else {
        t.pending.inserted_after.get(r - n).copied().flatten()
    }
}

/// Default cells of a new row: `<default>` when the column has one, NULL when
/// nullable, otherwise an empty string the user has to fill in. The row
/// shows at the top (or below the selected row), scrolled into view, with
/// the first cell to fill already in edit mode.
pub(super) fn insert_row(t: &mut ResultTab, columns: &HashMap<(String, String), Vec<ColumnInfo>>) {
    let Some(page) = &t.page else {
        return;
    };
    let hidden = t.hidden_col();
    let row = new_row_cells(t, columns);
    // First visible cell that has no default: that is what the user types.
    let first = row
        .iter()
        .enumerate()
        .position(|(i, v)| Some(i) != hidden && v.as_deref() != Some(DEFAULT_TEXT))
        .or_else(|| (0..row.len()).find(|&i| Some(i) != hidden))
        .unwrap_or(0);
    let after = insert_anchor(t);
    let new_row = page.rows.len() + t.pending.inserted.len();
    t.pending.push_insert(row, after);
    t.scroll_to = Some(new_row);
    grid::start_edit(t, new_row, first, None);
}

/// The cells a new row starts with (see `insert_row`).
pub(super) fn new_row_cells(
    t: &ResultTab,
    columns: &HashMap<(String, String), Vec<ColumnInfo>>,
) -> Vec<Option<String>> {
    let Some(page) = &t.page else {
        return Vec::new();
    };
    let info = t
        .table()
        .and_then(|(s, n, _)| columns.get(&(s.to_owned(), n.to_owned())));
    let hidden = t.hidden_col();
    page.columns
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
        .collect()
}

/// X1 (⌘V): paste spreadsheet text into the grid from the top-left
/// selected cell, as staged edits; one copied value fills a whole selected
/// range. Cells past the last row / column are dropped. `across`: the text
/// has the shape of a transposed grid (its lines are columns). Returns how
/// many cells changed and selects the pasted range.
pub(super) fn paste_cells(
    t: &mut ResultTab,
    view: &[usize],
    vis: &[usize],
    text: &str,
    across: bool,
) -> usize {
    let clip = view::parse_clip(text);
    if clip.is_empty() || view.is_empty() || vis.is_empty() {
        return 0;
    }
    let (rows, cols) = match grid::selection_rect(t, view, vis) {
        Some(r) => r,
        None => return 0,
    };
    let (r0, c0) = (*rows.start(), *cols.start());
    let fill = clip.len() == 1 && clip[0].len() == 1;
    let (h, w) = if fill {
        (rows.count(), cols.count())
    } else {
        let (h, w) = (clip.len(), clip.iter().map(Vec::len).max().unwrap_or(0));
        if across { (w, h) } else { (h, w) }
    };
    let mut n = 0;
    let mut last = (r0, c0);
    for i in 0..h {
        let Some(&r) = view.get(r0 + i) else { break };
        for j in 0..w {
            let Some(&c) = vis.get(c0 + j) else { break };
            let v = if fill {
                clip[0][0].clone()
            } else {
                let (line, at) = if across { (j, i) } else { (i, j) };
                match clip[line].get(at) {
                    Some(v) => v.clone(),
                    None => continue,
                }
            };
            set_cell(t, r, c, v);
            n += 1;
            last = (r0 + i, c0 + j);
        }
    }
    if n > 0 {
        t.selected = Some((view[r0], vis[c0]));
        t.sel_end = Some((view[last.0], vis[last.1]));
    }
    n
}

/// X1 (⌘⇧V): spreadsheet rows as staged new rows below the selection. A
/// first line naming columns maps by name, otherwise cells go to the
/// visible columns in order; the rest keep the new-row defaults. Returns
/// the row count and whether a header was used.
pub(super) fn paste_rows(
    t: &mut ResultTab,
    columns: &HashMap<(String, String), Vec<ColumnInfo>>,
    prefs: &shell::ColPrefs,
    text: &str,
) -> (usize, bool) {
    let Some(page) = &t.page else {
        return (0, false);
    };
    let mut clip = view::parse_clip(text);
    let hidden = t.hidden_col();
    let names: Vec<&str> = page
        .columns
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != hidden)
        .map(|(_, c)| c.name.as_str())
        .collect();
    let header = clip.len() > 1 && view::clip_has_header(&clip[0], &names);
    let targets: Vec<Option<usize>> = if header {
        clip.remove(0)
            .iter()
            .map(|v| {
                let v = v.as_deref()?.trim();
                page.columns
                    .iter()
                    .enumerate()
                    .position(|(i, c)| Some(i) != hidden && c.name.eq_ignore_ascii_case(v))
            })
            .collect()
    } else {
        grid::visible_cols(page, hidden, prefs)
            .into_iter()
            .map(Some)
            .collect()
    };
    let base = new_row_cells(t, columns);
    let after = insert_anchor(t);
    let n_db = page.rows.len();
    let first_new = n_db + t.pending.inserted.len();
    for cells in &clip {
        let mut row = base.clone();
        for (v, target) in cells.iter().zip(&targets) {
            if let Some(c) = *target
                && let Some(slot) = row.get_mut(c)
            {
                *slot = v.clone();
            }
        }
        // Rows sharing an anchor show in the order they were added.
        t.pending.push_insert(row, after);
    }
    if !clip.is_empty() {
        t.selected = Some((first_new, t.selected.map(|(_, c)| c).unwrap_or(0)));
        t.sel_end = None;
        t.scroll_to = Some(first_new);
    }
    (clip.len(), header)
}

pub(super) fn clone_row(t: &mut ResultTab, row: usize) {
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
                cell_value(t, page, row, c).map(Cow::into_owned)
            }
        })
        .collect();
    let n = page.rows.len();
    let after = if row < n {
        Some(row)
    } else {
        t.pending.inserted_after.get(row - n).copied().flatten()
    };
    let new_row = n + t.pending.inserted.len();
    t.pending.push_insert(cells, after);
    t.selected = Some((new_row, t.selected.map(|(_, c)| c).unwrap_or(0)));
    t.scroll_to = Some(new_row);
}

/// One statement under construction: placeholder form + literal preview.
pub(super) struct StmtBuilder {
    pub(super) d: &'static dyn db::Dialect,
    pub(super) sql: String,
    pub(super) preview: String,
    pub(super) params: Vec<Option<String>>,
}

impl StmtBuilder {
    pub(super) fn new(d: &'static dyn db::Dialect, head: &str) -> Self {
        Self {
            d,
            sql: head.to_owned(),
            preview: head.to_owned(),
            params: Vec::new(),
        }
    }
    pub(super) fn push(&mut self, s: &str) {
        self.sql.push_str(s);
        self.preview.push_str(s);
    }
    pub(super) fn param(&mut self, v: Option<&str>, type_name: &str) {
        self.params.push(v.map(str::to_owned));
        let cast = self.d.param_cast(type_name);
        let ph = self.d.placeholder(self.params.len());
        self.sql.push_str(&format!("{ph}{cast}"));
        self.preview.push_str(&self.d.literal(v));
        self.preview.push_str(&cast);
    }
    pub(super) fn finish(mut self, expected: u64) -> Dml {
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

/// X9: which staged change a statement comes from (commit preview).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Origin {
    /// Data row deleted.
    Delete(usize),
    /// Data row with changed cells.
    Update(usize),
    /// Index into `Pending::inserted`.
    Insert(usize),
}

/// Staged edits → DELETE, UPDATE, INSERT statements (in that order).
pub(super) fn build_dml(t: &ResultTab, d: &'static dyn db::Dialect) -> Result<Vec<Dml>, String> {
    Ok(build_dml_tagged(t, d)?
        .into_iter()
        .map(|(_, s)| s)
        .collect())
}

/// [`build_dml`] with the staged change behind each statement.
pub(super) fn build_dml_tagged(
    t: &ResultTab,
    d: &'static dyn db::Dialect,
) -> Result<Vec<(Origin, Dml)>, String> {
    if let Some(m) = t.no_row_identity() {
        return Err(m);
    }
    let page = t.page.as_ref().ok_or("no page")?;
    let (schema, name, _) = t.table().ok_or("not a table result")?;
    let table = format!("{}.{}", d.quote_ident(schema), d.quote_ident(name));
    let pk = t.pk.as_ref().ok_or("primary key not known yet")?;
    let hidden = t.hidden_col();

    // Columns that identify a row: PK, else ctid / rowid. Matching on every
    // column is not offered (X9): duplicates would make it touch other rows.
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
        return Err("cannot identify rows: no primary key".into());
    };

    // Review #27: a PostgreSQL row id that is gone (NULL) after a partial
    // submit: an UPDATE moves the row to a new ctid and an inserted row
    // never had one, so `where ctid …` would match nothing.
    if let Some(h) = hidden.filter(|&h| key_cols == [h] && page.columns[h].name == "ctid") {
        let lost = t
            .pending
            .cells
            .keys()
            .map(|(r, _)| *r)
            .chain(t.pending.deleted.iter().copied())
            .find(|&r| page.rows.text(r, h).is_none());
        if let Some(r) = lost {
            return Err(format!(
                "row {} was written by the last submit and its row id (ctid) changed: \
                 reload the page to edit it again",
                r + 1
            ));
        }
    }

    let where_clause = |b: &mut StmtBuilder, row: usize| {
        b.push(" where ");
        for (k, &c) in key_cols.iter().enumerate() {
            if k > 0 {
                b.push(" and ");
            }
            let col = &page.columns[c];
            b.push(&d.quote_ident(&col.name));
            match page.rows.text(row, c).as_deref() {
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
        let mut b = StmtBuilder::new(d, &format!("delete from {table}"));
        where_clause(&mut b, row);
        out.push((Origin::Delete(row), b.finish(1)));
    }
    let mut by_row: BTreeMap<usize, Vec<(usize, Option<&str>)>> = BTreeMap::new();
    for ((r, c), v) in &t.pending.cells {
        if !t.pending.deleted.contains(r) {
            by_row.entry(*r).or_default().push((*c, v.as_deref()));
        }
    }
    for (row, cells) in by_row {
        let mut b = StmtBuilder::new(d, &format!("update {table} set "));
        for (i, (c, v)) in cells.iter().enumerate() {
            if i > 0 {
                b.push(", ");
            }
            let col = &page.columns[*c];
            b.push(&d.quote_ident(&col.name));
            b.push(" = ");
            match v {
                Some(DEFAULT_TEXT) if !d.default_keyword() => {
                    return Err(format!("{} has no DEFAULT in UPDATE", d.name()));
                }
                Some(DEFAULT_TEXT) => b.push("default"),
                other => b.param(*other, &col.type_name),
            }
        }
        where_clause(&mut b, row);
        out.push((Origin::Update(row), b.finish(1)));
    }
    for (ii, cells) in t.pending.inserted.iter().enumerate() {
        let mut b = StmtBuilder::new(d, &format!("insert into {table} ("));
        // Without a DEFAULT keyword (SQLite) a defaulted column is left out.
        let cols: Vec<usize> = (0..page.columns.len())
            .filter(|&i| Some(i) != hidden)
            .filter(|&i| d.default_keyword() || cells[i].as_deref() != Some(DEFAULT_TEXT))
            .collect();
        if cols.is_empty() {
            out.push((
                Origin::Insert(ii),
                StmtBuilder::new(d, &format!("insert into {table} default values")).finish(1),
            ));
            continue;
        }
        for (i, &c) in cols.iter().enumerate() {
            if i > 0 {
                b.push(", ");
            }
            b.push(&d.quote_ident(&page.columns[c].name));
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
        out.push((Origin::Insert(ii), b.finish(1)));
    }
    Ok(out)
}

/// X9: a partial submit landed. Write what was sent into the loaded page
/// and drop it from the staged edits; everything unchecked stays staged
/// (row indices shift past deleted rows). Inserted rows show the values
/// typed; values the database filled in appear on the next reload.
pub(super) fn apply_submitted(t: &mut ResultTab, sent: &BTreeSet<Origin>) {
    let Some(page) = t.page.as_mut() else {
        return;
    };
    let pending = &mut t.pending;
    // Updates: the new values into the page.
    let cells: Vec<(usize, usize)> = pending
        .cells
        .keys()
        .copied()
        .filter(|(r, _)| sent.contains(&Origin::Update(*r)))
        .collect();
    // Review #27: PostgreSQL gives an updated row a new ctid, which the page
    // does not learn; forget the old one so a later edit of the row is
    // refused (reload) instead of matching nothing.
    let ctid = page
        .columns
        .last()
        .filter(|c| c.name == "ctid")
        .map(|_| page.columns.len() - 1)
        .filter(|_| t.pk.as_ref().is_some_and(Vec::is_empty));
    for (r, c) in cells {
        if let Some(v) = pending.cells.remove(&(r, c))
            && v.as_deref() != Some(DEFAULT_TEXT)
            && r < page.rows.len()
        {
            page.rows.set(r, c, v);
            if let Some(h) = ctid {
                page.rows.set(r, h, None);
            }
        }
    }
    // Inserts: appended to the page, removed from the staged list.
    let mut added = 0;
    for i in (0..pending.inserted.len()).rev() {
        if sent.contains(&Origin::Insert(i)) {
            let row = pending.inserted.remove(i);
            if i < pending.inserted_after.len() {
                pending.inserted_after.remove(i);
            }
            let row = row
                .into_iter()
                .map(|v| v.filter(|v| v != DEFAULT_TEXT))
                .collect();
            page.rows.push(row);
            added += 1;
        }
    }
    // Deletes: rows leave the page; later indices shift down.
    let gone: BTreeSet<usize> = pending
        .deleted
        .iter()
        .copied()
        .filter(|r| sent.contains(&Origin::Delete(*r)))
        .collect();
    for &r in gone.iter().rev() {
        if r < page.rows.len() {
            page.rows.remove(r);
        }
    }
    let shift = |r: usize| r - gone.range(..r).count();
    pending.deleted = pending
        .deleted
        .iter()
        .filter(|r| !gone.contains(r))
        .map(|&r| shift(r))
        .collect();
    pending.cells = std::mem::take(&mut pending.cells)
        .into_iter()
        .filter(|((r, _), _)| !gone.contains(r))
        .map(|((r, c), v)| ((shift(r), c), v))
        .collect();
    for after in &mut pending.inserted_after {
        if let Some(r) = *after {
            // Below a deleted row: below the row above it now.
            *after = if gone.contains(&r) {
                shift(r).checked_sub(1)
            } else {
                Some(shift(r))
            };
        }
    }
    page.total = (page.total + added).saturating_sub(gone.len());
    if added > 0 || !gone.is_empty() {
        t.paging_stale = true;
    }
}

// ------------------------------------------------------------------ grid

// ------------------------------------------------------------------ helpers
