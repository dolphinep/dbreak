//! What a result tab does besides drawing: the filter row's timing and
//! value picker, the grid's own actions (chips, sort, paste), the grid
//! shortcuts, and the whole-result export / row count requests.

use super::body::{Cx, Facts, State};
use super::*;

impl DBreakApp {
    pub(in crate::app) fn start_export_to(
        &mut self,
        tab: usize,
        format: export::Format,
        opts: export::Options,
        path: std::path::PathBuf,
        estimate: Option<u64>,
    ) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        let sql = t.base_select(self.dialect());
        if let Some(why) = self.tab_refusal(self.active, tab, &sql) {
            self.refuse_tab("Export", &why);
            return;
        }
        let label = format.label();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let id = self.new_request(tab);
        self.log(format!("> export {label}: {}", tab_title(&sql)), false);
        let t = &mut self.consoles[self.active].tabs[tab];
        t.export_done = None;
        t.export = Some(table::ExportJob {
            id,
            label,
            rows: 0,
            estimate,
            cancel: cancel.clone(),
        });
        self.consoles[self.active].db.send(Request::Export {
            id,
            sql,
            format,
            opts,
            path,
            fetch: 1000,
            cancel,
        });
    }

    /// `select count(*)` for a result whose total is only "N+".
    pub(in crate::app) fn count_rows(&mut self, tab: usize) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        let sql = match &t.source {
            Source::Table {
                schema,
                name,
                from_console: false,
                filter,
                ..
            } => {
                let d = self.dialect();
                let mut s = format!(
                    "select count(*) from {}.{} t",
                    d.quote_ident(schema),
                    d.quote_ident(name)
                );
                let w = view::where_clause_in(d, filter, &t.chips);
                if !w.is_empty() {
                    s.push_str(" where ");
                    s.push_str(&w);
                }
                s
            }
            _ => format!("select count(*) from ({}) t", t.base_select(self.dialect())),
        };
        // The statement itself: `count(*)` around a write reads like a read.
        let base = t.base_select(self.dialect());
        if let Some(why) = self.tab_refusal(self.active, tab, &base) {
            self.refuse_tab("Row count", &why);
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.consoles[self.active].counts.insert(id, tab);
        self.consoles[self.active].tabs[tab].counting = true;
        self.log(format!("> {sql}"), false);
        self.consoles[self.active].db.send(Request::Run {
            id,
            sql,
            params: Vec::new(),
            offset: 0,
            page_size: 1,
            mode: RunMode::Console,
        });
    }
}

/// X1 filter row: a cell changed (Enter / a picked value applies at once,
/// typing after 350 ms), the value picker.
pub(super) fn filter_row(
    ui: &mut egui::Ui,
    t: &mut ResultTab,
    cx: &Cx,
    o: &mut ResultOut,
    server: bool,
) {
    let dialect = cx.dialect;
    let now = ui.input(|i| i.time);
    if let Some(g) = &mut o.grid {
        if let Some(at_once) = g.filter_dirty.take() {
            t.row_dirty_at = Some(if at_once { f64::MIN } else { now });
        }
        if let Some((c, at)) = g.value_pick.take()
            && let Some(col) = t.page.as_ref().and_then(|pg| pg.columns.get(c))
        {
            let name = col.name.clone();
            let text = t.row_text.get(&name).cloned().unwrap_or_default();
            let mut vp = table::ValuePick::new(name.clone(), at, &text, !server);
            if server {
                // X6: distinct values are cached per source +
                // query for DISTINCT_TTL seconds.
                if let Some(sql) = table::value_pick_sql(t, dialect, &name) {
                    let key = format!("{}\u{1f}{sql}", t.source_id);
                    match cx.distinct_cache.get(&key) {
                        Some((at, items)) if at.elapsed().as_secs_f64() < DISTINCT_TTL => {
                            vp.items = Some(items.clone());
                            vp.cached = true;
                        }
                        _ => {
                            vp.cache_key = Some(key);
                            o.value_pick_sql = Some((t.uid, sql));
                        }
                    }
                }
            } else if let Some(pg) = &t.page {
                vp.items = Some(table::page_value_counts(pg, &name));
            }
            t.value_pick = Some(vp);
        }
    }
    if let Some((col, text)) = table::value_pick_popup(ui.ctx(), t) {
        t.filter_row = true;
        if text.is_empty() {
            t.row_text.remove(&col);
        } else {
            t.row_text.insert(col, text);
        }
        t.row_dirty_at = Some(f64::MIN);
    }
    if let Some(at) = t.row_dirty_at {
        if now - at >= 0.35 {
            t.row_dirty_at = None;
            let regex_ok = dialect.regex_match("c", "'x'").is_some();
            if table::apply_row_filters(t, regex_ok) && server {
                o.nav = Some(Nav::Offset(0));
            }
        } else {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(120));
        }
    }
}

/// Grid actions that only touch this tab: a new chip, a sort click, freeze,
/// add row, copied text, paste.
pub(super) fn grid_actions(
    ctx: &egui::Context,
    t: &mut ResultTab,
    st: &mut State,
    view_rows: &[usize],
    server: bool,
) {
    let State { o, prefs, .. } = st;
    let Some(g) = &mut o.grid else {
        return;
    };
    if let Some(chip) = g.chip.take() {
        t.chips.push(chip);
        if server {
            o.nav = Some(Nav::Offset(0));
        }
    }
    let click = g.sort_click.take();
    let set = g.sort_set.take();
    if click.is_some() || set.is_some() {
        let cols: Vec<String> = t
            .page
            .as_ref()
            .map(|pg| pg.columns.iter().map(|c| c.name.clone()).collect())
            .unwrap_or_default();
        match &mut t.source {
            Source::Table {
                from_console: false,
                order,
                ..
            } => {
                let mut keys: Vec<view::SortKey> = order
                    .iter()
                    .filter_map(|(n, asc)| {
                        cols.iter()
                            .position(|c| c == n)
                            .map(|col| view::SortKey { col, asc: *asc })
                    })
                    .collect();
                if let Some((c, add)) = click {
                    view::click_sort(&mut keys, c, add);
                }
                if let Some(k) = set {
                    keys = k;
                }
                *order = keys.iter().map(|k| (cols[k.col].clone(), k.asc)).collect();
                o.nav = Some(Nav::Offset(0));
            }
            _ => {
                if let Some((c, add)) = click {
                    view::click_sort(&mut t.sort, c, add);
                }
                if let Some(k) = set {
                    t.sort = k;
                }
            }
        }
    }
    if g.toggle_freeze {
        o.toggle_freeze = true;
    }
    if g.add_row {
        o.add_row = true;
    }
    if let Some(c) = g.copied.take() {
        o.copied = Some(c);
    }
    match g.paste.take() {
        Some((text, true)) => o.paste_rows = Some(grid::pasted(ctx, text).0),
        Some((text, false)) => {
            let page = t.page.as_ref().expect("checked");
            let vis = grid::visible_cols(page, t.hidden_col(), prefs);
            let (text, own) = grid::pasted(ctx, text);
            // Someone else's text has the shape the grid shows.
            let across = t.transpose && !own;
            let n = paste_cells(t, view_rows, &vis, &text, across);
            o.copied = Some(if n == 0 {
                "Nothing to paste: select a cell first".to_owned()
            } else {
                format!("Pasted {n} cell{} (staged)", if n == 1 { "" } else { "s" })
            });
        }
        None => {}
    }
}

/// Grid shortcuts (the result has focus, no text field does), the delete
/// of the selected rows, and Cmd+Enter over the grid = Submit.
pub(super) fn row_keys(
    ui: &mut egui::Ui,
    t: &mut ResultTab,
    cx: &Cx,
    st: &mut State,
    facts: &Facts,
    view_rows: &[usize],
) {
    let State { o, prefs, .. } = st;
    let Facts {
        editable,
        has_pending,
        ..
    } = *facts;
    if cx.has_keys && editable {
        if crate::keymap::take(ui.ctx(), crate::keymap::Cmd::NewRow) {
            o.add_row = true;
        }
        if crate::keymap::take(ui.ctx(), crate::keymap::Cmd::DeleteRows) {
            o.delete_rows = true;
        }
    }
    if o.delete_rows {
        let page = t.page.as_ref().expect("checked");
        let vis = grid::visible_cols(page, t.hidden_col(), prefs);
        let mut rows: Vec<usize> = match grid::selection_rect(t, view_rows, &vis) {
            Some((rr, _)) => rr.map(|d| view_rows[d]).collect(),
            None => t.selected.map(|(r, _)| r).into_iter().collect(),
        };
        rows.sort_unstable_by(|a, b| b.cmp(a));
        for r in rows {
            delete_row(t, r);
        }
        t.sel_end = None;
    }
    // Cmd+Enter with the grid (not the editor) focused submits.
    if editable
        && has_pending
        && !ui.memory(|m| m.focused().is_some())
        && ui.ui_contains_pointer()
        && crate::keymap::take(ui.ctx(), crate::keymap::Cmd::SubmitGrid)
    {
        o.submit = true;
    }
}
