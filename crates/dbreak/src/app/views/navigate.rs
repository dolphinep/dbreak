//! W4b data navigation: follow a foreign key to the row it points at, the
//! Related rows popover (tables that point at a row, with counts), the
//! whole-table column statistics of the side pane, and the explorer's
//! table-info tooltip. The SQL text comes from `crate::datanav` (pure).

use std::time::Instant;

use super::*;
use crate::datanav::{self as dn, ColStats, FkIn, StatsFrom};
use crate::ui::tokens::semibold;

/// A request of a console session that does not feed a result tab.
pub(super) enum Aux {
    /// `select count(*)` of entry `k` of Related rows popover `popup`.
    RelatedCount {
        popup: u64,
        k: usize,
    },
    /// Column statistics of result `uid`: the aggregates, then the top values.
    StatsAgg {
        uid: u64,
    },
    StatsTop {
        uid: u64,
    },
    /// X1: distinct values with counts for the value picker of result `uid`.
    ValuePick {
        uid: u64,
    },
    /// X9: the engine's row estimate (EXPLAIN) for the export of result `uid`.
    ExportEstimate {
        uid: u64,
    },
    /// X1: the most common values of a column, for value suggestions.
    TopValues {
        key: (String, String, String, String),
    },
}

/// S5a (#52): side queries share the console's session. Inside a
/// transaction (or in manual transaction mode, where the first statement
/// opens one) on an engine where an error aborts the transaction, a failing
/// side query would roll back the user's work, so it is not sent.
pub(super) fn side_query_blocked(in_tx: bool, manual: bool, aborts: bool) -> Option<&'static str> {
    (aborts && (in_tx || manual))
        .then_some("not run inside the console's open transaction (an error would roll it back)")
}

/// One referencing table in the Related rows popover.
pub(super) struct RelatedEntry {
    pub fk: FkIn,
    /// The row's values of the referenced columns.
    pub values: Vec<Option<String>>,
    pub count: Option<Result<i64, String>>,
}

/// Related rows of one row: who points at it.
pub(super) struct RelatedPopup {
    pub id: u64,
    pub ci: usize,
    pub anchor: egui::Pos2,
    /// `customers #42`.
    pub title: String,
    pub entries: Vec<RelatedEntry>,
    pub opened_at: f64,
}

/// Whole-table statistics of one column of a result (side pane).
pub(super) struct StatsState {
    pub col: String,
    pub running: bool,
    pub plan: dn::StatsPlan,
    pub stats: ColStats,
    pub error: Option<String>,
    pub started: Instant,
    pub ms: Option<u128>,
}

/// What the statistics pane asks for.
#[derive(Default)]
pub(super) struct StatsAct {
    pub compute: Option<usize>,
    pub cancel: bool,
}

/// How long a jumped-to row glows.
pub(super) const FLASH_ROW_SECS: f64 = 1.6;

impl DBreakApp {
    /// Foreign-key cells (by page column) and whether other tables point at
    /// the table of result `tab` of the active console.
    pub(super) fn fk_marks(&self, tab: usize) -> (Vec<bool>, bool) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return (Vec::new(), false);
        };
        let (Some((schema, name, _)), Some(page)) = (t.table(), &t.page) else {
            return (Vec::new(), false);
        };
        let tables = self.tables();
        let Some(info) = tables.iter().find(|i| i.schema == schema && i.name == name) else {
            return (Vec::new(), false);
        };
        let fks = dn::outgoing(info);
        let marks = page
            .columns
            .iter()
            .map(|c| dn::fk_of_column(&fks, &c.name).is_some())
            .collect();
        (marks, !dn::incoming(tables, schema, name).is_empty())
    }

    /// Current values of a data row (staged edits included).
    fn row_now(t: &ResultTab, r: usize) -> Option<Vec<Option<String>>> {
        let page = t.page.as_ref()?;
        Some(
            (0..page.columns.len())
                .map(|c| {
                    cell_value(t, page, r, c)
                        .filter(|v| *v != DEFAULT_TEXT)
                        .map(std::borrow::Cow::into_owned)
                })
                .collect(),
        )
    }

    /// ⌘-click / ⌘↓ / "Go to referenced row" on cell (r, c) of result `tab`.
    pub(super) fn follow_fk(&mut self, tab: usize, r: usize, c: usize) {
        if let Some(why) = self.tab_moved(self.active, tab) {
            self.refuse_tab("Go to referenced row", &why);
            return;
        }
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        let (Some((schema, name, _)), Some(page)) = (t.table(), &t.page) else {
            return;
        };
        let Some(col) = page.columns.get(c).map(|c| c.name.clone()) else {
            return;
        };
        let Some(info) = self
            .tables()
            .iter()
            .find(|i| i.schema == schema && i.name == name)
        else {
            return;
        };
        let fks = dn::outgoing(info);
        let Some(fk) = dn::fk_of_column(&fks, &col).cloned() else {
            self.notify(ToastKind::Info, format!("{col} is not a foreign key"));
            return;
        };
        let Some(row) = Self::row_now(t, r) else {
            return;
        };
        let values = dn::row_values(page, &row, &fk.columns);
        let Some(chips) = dn::key_chips(&fk.ref_columns, &values) else {
            self.notify(ToastKind::Info, "NULL foreign key: it points at no row");
            return;
        };
        self.log(
            format!(
                "go to {}.{} where {}",
                fk.ref_schema,
                fk.ref_table,
                chips
                    .iter()
                    .map(|c| c.label())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            false,
        );
        self.open_filtered(fk.ref_schema, fk.ref_table, chips);
    }

    /// Open `schema.name` (or reuse its tab) filtered by `chips`; the first
    /// row glows once the page is in.
    pub(super) fn open_filtered(&mut self, schema: String, name: String, chips: Vec<view::Chip>) {
        let source_id = self.consoles[self.active].source.clone();
        if self.activate_table_tab(&source_id, &schema, &name) {
            let c = &self.consoles[self.active];
            let tab = c.active_tab;
            if !c.tabs[tab].pending.is_empty() {
                self.notify(
                    ToastKind::Error,
                    format!("{name} has staged changes: submit or revert them first"),
                );
                return;
            }
            let t = &mut self.consoles[self.active].tabs[tab];
            if let Source::Table { filter, .. } = &mut t.source {
                filter.clear();
            }
            t.where_draft = None;
            t.chips = chips;
            t.flash_on_load = true;
            self.reload_page(tab, 0);
            return;
        }
        self.open_table_with(schema, name, chips);
    }

    /// Related rows (⌘⇧↓ / context menu) of data row `r` of result `tab`.
    pub(super) fn open_related(&mut self, tab: usize, r: usize, anchor: egui::Pos2) {
        let ci = self.active;
        if let Some(why) = self.tab_moved(ci, tab) {
            self.refuse_tab("Related rows", &why);
            return;
        }
        let Some(t) = self.consoles[ci].tabs.get(tab) else {
            return;
        };
        let (Some((schema, name, _)), Some(page)) = (t.table(), &t.page) else {
            return;
        };
        let Some(row) = Self::row_now(t, r) else {
            return;
        };
        let inc = dn::incoming(self.tables(), schema, name);
        if inc.is_empty() {
            self.notify(ToastKind::Info, format!("no table points at {name}"));
            return;
        }
        let pk = t.pk.clone().unwrap_or_default();
        let label = if pk.is_empty() {
            format!("{name} · row {}", page.offset + r + 1)
        } else {
            let v = dn::row_values(page, &row, &pk);
            let v: Vec<String> = v
                .into_iter()
                .map(|x| x.unwrap_or_else(|| "NULL".into()))
                .collect();
            format!("{name} #{}", v.join(", "))
        };
        let entries: Vec<RelatedEntry> = inc
            .into_iter()
            .map(|fk| RelatedEntry {
                values: dn::row_values(page, &row, &fk.ref_columns),
                fk,
                count: None,
            })
            .collect();
        let blocked = self.side_query_blocked(ci);
        let id = self.next_id;
        self.next_id += 1;
        let d = self.dialect();
        let sqls: Vec<Option<String>> = entries
            .iter()
            .map(|e| dn::count_sql(d, &e.fk, &e.values))
            .collect();
        let now = self.ctx.input(|i| i.time);
        self.dialogs.related = Some(RelatedPopup {
            id,
            ci,
            anchor,
            title: label,
            entries,
            opened_at: now,
        });
        for (k, sql) in sqls.into_iter().enumerate() {
            match (sql, blocked) {
                (Some(_), Some(why)) => {
                    if let Some(p) = &mut self.dialogs.related {
                        p.entries[k].count = Some(Err(why.to_owned()));
                    }
                }
                (Some(sql), None) => {
                    self.send_aux(ci, sql, Aux::RelatedCount { popup: id, k });
                }
                (None, _) => {
                    if let Some(p) = &mut self.dialogs.related {
                        p.entries[k].count = Some(Ok(0));
                    }
                }
            }
        }
    }

    /// S5a (#52): why a side query (Related rows counts, column statistics,
    /// the value picker) may not run on console `ci`'s session now: an error
    /// would roll back the user's open transaction there.
    pub(super) fn side_query_blocked(&self, ci: usize) -> Option<&'static str> {
        let c = &self.consoles[ci];
        side_query_blocked(
            c.in_tx,
            self.tx_mode == TxMode::Manual,
            self.dialect_of(ci).error_aborts_tx(),
        )
    }

    /// Send a one-off query on console `ci`'s session (not a result tab).
    pub(super) fn send_aux(&mut self, ci: usize, sql: String, aux: Aux) -> u64 {
        self.ensure_console(ci);
        let id = self.next_id;
        self.next_id += 1;
        self.consoles[ci].aux.insert(id, aux);
        self.log(format!("> {}", tab_title(&sql)), false);
        self.consoles[ci].db.send(Request::Run {
            id,
            sql,
            params: Vec::new(),
            offset: 0,
            page_size: 10,
            mode: RunMode::Console,
        });
        id
    }

    /// A response to an `Aux` request of console `ci`.
    pub(super) fn aux_response(&mut self, ci: usize, aux: Aux, r: Response) {
        if let Aux::ExportEstimate { uid } = aux {
            let est = match r {
                Response::Rows { page, .. } => {
                    plan::from_page(&page).and_then(|p| p.estimated_rows())
                }
                _ => None,
            };
            if let Some(a) = self
                .dialogs
                .export_dlg
                .as_mut()
                .filter(|d| d.result == uid)
                .and_then(|d| d.ask.as_mut())
            {
                a.estimate = Some(est);
            }
            return;
        }
        if let Aux::ValuePick { uid } = aux {
            let Some(vp) = self.consoles[ci]
                .tabs
                .iter_mut()
                .find(|t| t.uid == uid)
                .and_then(|t| t.value_pick.as_mut())
            else {
                return;
            };
            match r {
                Response::Rows { page, .. } => {
                    vp.items = Some(
                        page.rows
                            .iter()
                            .map(|row| {
                                let v = row.first().map(std::borrow::Cow::into_owned);
                                let n = row
                                    .get(1)
                                    .map(std::borrow::Cow::into_owned)
                                    .and_then(|n| n.parse().ok())
                                    .unwrap_or(0);
                                (v, n)
                            })
                            .collect(),
                    );
                    if let (Some(key), Some(items)) = (vp.cache_key.take(), &vp.items) {
                        self.values
                            .insert_distinct(key, (Instant::now(), items.clone()));
                    }
                }
                Response::Error { message, .. } => vp.error = Some(message),
                _ => {}
            }
            return;
        }
        if let Aux::TopValues { key } = aux {
            // Best effort and quiet: a failure just leaves no values.
            let values = match r {
                Response::Rows { page, .. } => page
                    .rows
                    .iter()
                    .filter_map(|row| row.first().map(std::borrow::Cow::into_owned))
                    .collect(),
                _ => Vec::new(),
            };
            self.values.insert_top(key, values);
            return;
        }
        let (page, err) = match r {
            Response::Rows { page, .. } => (Some(page), None),
            Response::Error { message, .. } => (None, Some(message)),
            _ => return,
        };
        if let Some(e) = &err {
            self.log(e.clone(), true);
        }
        match aux {
            Aux::RelatedCount { popup, k } => {
                let Some(p) = self.dialogs.related.as_mut().filter(|p| p.id == popup) else {
                    return;
                };
                if let Some(e) = p.entries.get_mut(k) {
                    e.count = Some(match (page, err) {
                        (Some(pg), _) => Ok(pg
                            .rows
                            .first()
                            .and_then(|r| r.first().map(std::borrow::Cow::into_owned))
                            .and_then(|v| v.parse::<i64>().ok())
                            .unwrap_or(0)),
                        (_, Some(e)) => Err(e),
                        _ => Ok(0),
                    });
                }
            }
            Aux::StatsAgg { uid } | Aux::StatsTop { uid } => {
                let top = matches!(aux, Aux::StatsTop { .. });
                let Some(ti) = self.consoles[ci].tabs.iter().position(|t| t.uid == uid) else {
                    return;
                };
                let mut next: Option<String> = None;
                {
                    let Some(st) = self.consoles[ci].tabs[ti].col_stats.as_mut() else {
                        return;
                    };
                    if !st.running {
                        // Cancelled: late answers are dropped.
                        return;
                    }
                    match (page, err) {
                        (Some(pg), _) if !top => {
                            dn::parse_agg(&pg, &mut st.stats);
                            next = Some(st.plan.top.clone());
                        }
                        (Some(pg), _) => {
                            dn::parse_top(&pg, &mut st.stats);
                            st.running = false;
                            st.ms = Some(st.started.elapsed().as_millis());
                            if st.plan.sampled.is_none() {
                                st.plan.sampled = dn::limit_note(&st.stats);
                            }
                        }
                        (_, e) => {
                            st.running = false;
                            st.error = Some(e.unwrap_or_else(|| "no result".into()));
                        }
                    }
                }
                if let Some(sql) = next {
                    self.send_aux(ci, sql, Aux::StatsTop { uid });
                }
            }
            // Answered before the match above.
            Aux::TopValues { .. } | Aux::ValuePick { .. } | Aux::ExportEstimate { .. } => {}
        }
    }

    /// X1: fetch the common values of `(schema, table, column)` for value
    /// suggestions, unless cached, already asked, or the console is busy or
    /// inside a transaction (a failing side query must never abort it).
    pub(super) fn want_values(&mut self, target: Option<(String, String, String)>) {
        let Some((schema, table, col)) = target else {
            return;
        };
        let ci = self.active;
        let source = self.consoles[ci].source.clone();
        let key = (source, schema, table, col);
        if self.values.cache.contains_key(&key) || self.values.pending.contains(&key) {
            return;
        }
        let c = &self.consoles[ci];
        if c.in_tx || self.tx_mode == TxMode::Manual || !c.pending.is_empty() {
            return;
        }
        let d = self.dialect();
        let q = |s: &str| d.quote_ident(s);
        let sql = format!(
            "select v, count(*) as n from (select {c} as v from {s}.{t} limit 10000) x \
             where v is not null group by v order by n desc limit 5",
            c = q(&key.3),
            s = q(&key.1),
            t = q(&key.2),
        );
        self.values.pending.insert(key.clone());
        self.send_aux(ci, sql, Aux::TopValues { key });
    }

    /// "Compute" in the statistics pane: whole-table statistics of page
    /// column `col` of result `tab`.
    pub(super) fn compute_stats(&mut self, tab: usize, col: usize) {
        let ci = self.active;
        let d = self.dialect();
        let Some(t) = self.consoles[ci].tabs.get(tab) else {
            return;
        };
        let Some(c) = t.page.as_ref().and_then(|p| p.columns.get(col)).cloned() else {
            return;
        };
        let base = t.base_select(d);
        let plain_table = match &t.source {
            Source::Table {
                schema,
                name,
                from_console: false,
                filter,
                ..
            } if filter.trim().is_empty() && t.chips.is_empty() => {
                Some((schema.clone(), name.clone()))
            }
            _ => None,
        };
        let estimate = plain_table.as_ref().and_then(|(s, n)| {
            self.tables()
                .iter()
                .find(|i| &i.schema == s && &i.name == n)
                .and_then(|i| i.row_estimate)
        });
        let from = match &plain_table {
            Some((schema, name)) => StatsFrom::Table {
                schema,
                name,
                estimate,
            },
            None => StatsFrom::Select(&base),
        };
        let plan = dn::stats_plan(d, from, &c.name, c.kind);
        let uid = t.uid;
        let agg = plan.agg.clone();
        let blocked = self
            .side_query_blocked(ci)
            .map(str::to_owned)
            .or_else(|| self.tab_refusal(ci, tab, &base));
        let run = blocked.is_none();
        self.consoles[ci].tabs[tab].col_stats = Some(StatsState {
            col: c.name,
            running: run,
            plan,
            stats: ColStats::default(),
            error: blocked,
            started: Instant::now(),
            ms: None,
        });
        if run {
            self.send_aux(ci, agg, Aux::StatsAgg { uid });
        }
    }

    /// Cancel in the statistics pane.
    pub(super) fn cancel_stats(&mut self, tab: usize) {
        let ci = self.active;
        if let Some(st) = self.consoles[ci]
            .tabs
            .get_mut(tab)
            .and_then(|t| t.col_stats.as_mut())
            && st.running
        {
            st.running = false;
            st.error = Some("cancelled".into());
            self.cancel_running();
        }
    }

    /// The Related rows popover, if open.
    pub(super) fn related_window(&mut self, ctx: &egui::Context) {
        let Some(pop) = &self.dialogs.related else {
            return;
        };
        let p = crate::ui::tokens::pal_ctx(ctx);
        let mut open_k: Option<usize> = None;
        let mut close = false;
        let area =
            // One fixed id: one popover at a time (an area id per popover
            // stayed in egui's memory for good).
            egui::Area::new(egui::Id::unique("related_rows"))
                .order(egui::Order::Foreground)
                .fade_in(false)
                .fixed_pos(pop.anchor)
                .constrain(true)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_min_width(300.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(icon::TREE_STRUCTURE).color(p.accent_text));
                            ui.label(RichText::new("Related rows").family(semibold()));
                            ui.label(RichText::new(&pop.title).color(p.text_dim));
                        });
                        ui.label(
                            RichText::new("tables whose foreign keys point at this row")
                                .size(FS_SMALL)
                                .color(p.text_faint),
                        );
                        ui.separator();
                        for (k, e) in pop.entries.iter().enumerate() {
                            let count = match &e.count {
                                None => "…".to_owned(),
                                Some(Ok(n)) => with_commas(*n as usize),
                                Some(Err(_)) => "error".to_owned(),
                            };
                            let text = format!(
                                "{}  {}.{}  ·  {}",
                                icon::TABLE,
                                e.fk.schema,
                                e.fk.table,
                                e.fk.columns.join(", ")
                            );
                            let r = ui
                                .horizontal(|ui| {
                                    let b = ui.add(
                                        egui::Button::new(RichText::new(text).color(p.text))
                                            .frame(false),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let zero = matches!(e.count, Some(Ok(0)));
                                            ui.label(RichText::new(count).monospace().color(
                                                if zero { p.text_faint } else { p.accent_text },
                                            ));
                                            if e.count.is_none() {
                                                ui.spinner();
                                            }
                                        },
                                    );
                                    b
                                })
                                .inner;
                            let r = match &e.count {
                                Some(Err(err)) => r.on_hover_text(err),
                                _ => r.on_hover_text(format!(
                                    "open {} where {}",
                                    e.fk.table,
                                    e.fk.columns.join(", ")
                                )),
                            };
                            if r.clicked() {
                                open_k = Some(k);
                            }
                        }
                    });
                });
        let now = ctx.input(|i| i.time);
        let clicked_outside = ctx.input(|i| i.pointer.any_pressed())
            && !ctx
                .pointer_interact_pos()
                .is_some_and(|pos| area.response.rect.contains(pos))
            && now - pop.opened_at > 0.2;
        // Demo runs hold it open for the shot.
        if ctx.input(|i| i.key_pressed(Key::Escape)) || (clicked_outside && self.demo.is_none()) {
            close = true;
        }
        if let Some(k) = open_k {
            let pop = self.dialogs.related.take().expect("open");
            let e = &pop.entries[k];
            if let Some(chips) = dn::key_chips(&e.fk.columns, &e.values) {
                self.active = pop.ci.min(self.consoles.len() - 1);
                self.open_filtered(e.fk.schema.clone(), e.fk.table.clone(), chips);
            }
            return;
        }
        if close {
            self.dialogs.related = None;
        }
    }

    #[cfg(feature = "demo")]
    /// Index of the loaded tab of `schema.name` in the active console.
    fn demo_table_tab(&self, schema: &str, name: &str) -> Option<usize> {
        self.consoles[self.active].tabs.iter().position(|t| {
            t.table().is_some_and(|(s, n, _)| s == schema && n == name)
                && t.page.is_some()
                && !t.running
        })
    }

    #[cfg(feature = "demo")]
    /// W4b demos: `fk-nav` (orders → Go to referenced row → customers, the
    /// row glowing), `related` (the popover of a customer, counts in),
    /// `colstats` (whole-table statistics of `orders.status`). Read-only.
    pub(super) fn nav_demo(&mut self, mode: &str) {
        let first = if mode == "related" {
            "customers"
        } else {
            "orders"
        };
        match self.demo_state {
            DemoStep::Start
                if !self.tables().is_empty() && self.consoles[self.active].connected =>
            {
                self.open_table("shop".into(), first.into());
                self.tool_collapse = Some(Some(true));
                self.demo_state = DemoStep::Step(1);
            }
            DemoStep::Step(1) => {
                let Some(tab) = self.demo_table_tab("shop", first) else {
                    return;
                };
                let uid = self.consoles[self.active].tabs[tab].uid;
                self.focus_result = Some(uid);
                match mode {
                    "fk-nav" => {
                        let c = self.demo_col(tab, "customer_id");
                        self.consoles[self.active].tabs[tab].selected = Some((4, c));
                        self.follow_fk(tab, 4, c);
                    }
                    "related" => {
                        let c = self.demo_col(tab, "full_name");
                        self.consoles[self.active].tabs[tab].selected = Some((6, c));
                        self.open_related(tab, 6, egui::pos2(670.0, 398.0));
                    }
                    _ => {
                        let c = self.demo_col(tab, "status");
                        let t = &mut self.consoles[self.active].tabs[tab];
                        t.selected = Some((3, c));
                        t.show_stats = true;
                        self.compute_stats(tab, c);
                    }
                }
                self.demo_state = DemoStep::Step(2);
            }
            DemoStep::Step(2) => {
                let ready = match mode {
                    "fk-nav" => self
                        .demo_table_tab("shop", "customers")
                        .is_some_and(|i| self.consoles[self.active].tabs[i].flash_row.is_some()),
                    "related" => self
                        .dialogs
                        .related
                        .as_ref()
                        .is_some_and(|p| p.entries.iter().all(|e| e.count.is_some())),
                    _ => self
                        .demo_table_tab("shop", "orders")
                        .and_then(|i| self.consoles[self.active].tabs[i].col_stats.as_ref())
                        .is_some_and(|s| !s.running),
                };
                if ready {
                    if mode == "fk-nav" {
                        self.demo_t0 = self.ctx.input(|i| i.time);
                        self.demo_state = DemoStep::Step(4);
                    } else {
                        self.demo_state = DemoStep::Ready;
                    }
                }
            }
            // fk-nav: a few frames so the new tab is in front, still glowing.
            DemoStep::Step(4) if self.ctx.input(|i| i.time) - self.demo_t0 > 0.35 => {
                self.demo_state = DemoStep::Ready
            }
            _ => {}
        }
        self.ctx.request_repaint();
    }

    // ------------------------------------------------------------ explorer tooltip

    /// Ask source `si`'s introspection session for a table's size and
    /// maintenance times (once per schema load).
    pub(super) fn request_table_stats(&mut self, si: usize, schema: String, name: String) {
        let key = (schema, name);
        let s = &mut self.sources[si];
        if s.table_stats.contains_key(&key) || s.connected.is_none() {
            return;
        }
        let d = db::dialect(s.ds.kind);
        match dn::table_stats_sql(d, &key.0, &key.1) {
            Some(sql) => {
                let id = self.next_id;
                self.next_id += 1;
                let s = &mut self.sources[si];
                s.table_stats.insert(key.clone(), None);
                s.stat_reqs.insert(id, key);
                s.db.send(Request::Run {
                    id,
                    sql,
                    params: Vec::new(),
                    offset: 0,
                    page_size: 1,
                    mode: RunMode::Console,
                });
            }
            None => {
                s.table_stats.insert(key, Some(dn::TableStats::default()));
            }
        }
    }
}

/// The tooltip text of a table in the explorer.
pub(super) fn table_tooltip(s: &SourceState, t: &TableInfo) -> String {
    let key = (t.schema.clone(), t.name.clone());
    let mut out = String::new();
    if let Some(c) = &t.comment {
        out.push_str(c);
        out.push('\n');
    }
    match s.table_stats.get(&key) {
        Some(Some(st)) => {
            for l in dn::table_stats_lines(st, t.row_estimate) {
                out.push_str(&l);
                out.push('\n');
            }
        }
        _ => {
            for l in dn::table_stats_lines(&dn::TableStats::default(), t.row_estimate)
                .into_iter()
                .take(1)
            {
                out.push_str(&l);
                out.push('\n');
            }
            out.push_str("size, last analyze / vacuum: loading…\n");
        }
    }
    out.push_str(
        "double-click: open (or switch to its tab) · ⌘ double-click: new tab · right-click: more",
    );
    out
}

// ------------------------------------------------------------ side pane

/// Width of the column statistics side pane.
pub(super) const STATS_W: f32 = 300.0;

/// Statistics of a page column: (label, value) pairs.
fn page_stats(t: &ResultTab, col: usize) -> Vec<(&'static str, String)> {
    let Some(page) = &t.page else {
        return Vec::new();
    };
    let Some(c) = page.columns.get(col) else {
        return Vec::new();
    };
    let values: Vec<Option<std::borrow::Cow<'_, str>>> =
        page.rows.iter().map(|r| r.get(col)).collect();
    let n = values.len();
    let nulls = values.iter().filter(|v| v.is_none()).count();
    let present: Vec<&str> = values.iter().flatten().map(AsRef::as_ref).collect();
    let distinct = present.iter().collect::<BTreeSet<_>>().len();
    let mut out = vec![
        ("rows", n.to_string()),
        ("nulls", nulls.to_string()),
        ("distinct", distinct.to_string()),
    ];
    let clip = |v: String| -> String { dbreak_core::text::clip_chars(&v, 40).to_owned() };
    if is_numeric_type(c) {
        let nums: Vec<f64> = present
            .iter()
            .filter_map(|v| v.parse::<f64>().ok())
            .collect();
        if !nums.is_empty() {
            let min = nums.iter().cloned().fold(f64::INFINITY, f64::min);
            let max = nums.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            let avg = nums.iter().sum::<f64>() / nums.len() as f64;
            out.push(("min", trim_float(min)));
            out.push(("max", trim_float(max)));
            out.push(("avg", trim_float(avg)));
        }
    } else {
        if let Some(v) = present.iter().min() {
            out.push(("min", clip((*v).to_owned())));
        }
        if let Some(v) = present.iter().max() {
            out.push(("max", clip((*v).to_owned())));
        }
    }
    out
}

pub(super) fn trim_float(v: f64) -> String {
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// The statistics pane beside the grid: this page, then the whole table
/// on demand.
pub(super) fn stats_pane(ui: &mut egui::Ui, t: &ResultTab) -> StatsAct {
    let mut act = StatsAct::default();
    let p = pal(ui);
    let Some(page) = &t.page else {
        return act;
    };
    egui::Frame::new()
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0, p.border))
        .inner_margin(Margin::same(S2 as i8))
        .corner_radius(CornerRadius::same(crate::ui::tokens::RADIUS))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(ui.available_height());
            let Some((_, col)) = t.selected else {
                ui.label(
                    RichText::new(format!("{}  Column statistics", icon::CHART_BAR))
                        .family(semibold()),
                );
                ui.label(RichText::new("select a cell to see its column").color(p.text_faint));
                return;
            };
            let Some(c) = page.columns.get(col) else {
                return;
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(icon::CHART_BAR).color(p.accent_text));
                ui.label(RichText::new(&c.name).family(semibold()).color(p.text));
                ui.label(
                    RichText::new(&c.type_name)
                        .monospace()
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
            });
            let row = |ui: &mut egui::Ui, k: &str, v: &str| {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(64.0, 16.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(64.0);
                            ui.label(RichText::new(k).size(FS_SMALL).color(p.text_faint));
                        },
                    );
                    ui.add(egui::Label::new(RichText::new(v).monospace().color(p.text)).truncate());
                });
            };
            ui.add_space(S1);
            ui.label(
                RichText::new("THIS PAGE")
                    .size(FS_SMALL - 1.0)
                    .color(p.text_faint),
            );
            for (k, v) in page_stats(t, col) {
                row(ui, k, &v);
            }
            ui.add_space(S2);
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("WHOLE TABLE")
                        .size(FS_SMALL - 1.0)
                        .color(p.text_faint),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let running = t.col_stats.as_ref().is_some_and(|s| s.running);
                    if running {
                        if ui.small_button(format!("{}  Cancel", icon::STOP)).clicked() {
                            act.cancel = true;
                        }
                        ui.spinner();
                    } else if ui
                        .small_button(format!("{}  Compute", icon::PLAY))
                        .on_hover_text(
                            "count, nulls, distinct, min / max and the top 5 values over the whole \
                             table (big tables are sampled); runs on this console's session",
                        )
                        .clicked()
                    {
                        act.compute = Some(col);
                    }
                });
            });
            let Some(st) = t.col_stats.as_ref().filter(|s| s.col == c.name) else {
                ui.label(
                    RichText::new("not computed yet")
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
                return;
            };
            if let Some(e) = &st.error {
                ui.label(RichText::new(clip_error(e)).size(FS_SMALL).color(p.danger));
            }
            if st.stats.rows == 0 && st.running {
                return;
            }
            let s = &st.stats;
            let pct = |n: i64| {
                if s.rows > 0 {
                    format!(" ({:.1}%)", n as f64 * 100.0 / s.rows as f64)
                } else {
                    String::new()
                }
            };
            row(ui, "rows", &with_commas(s.rows as usize));
            row(
                ui,
                "nulls",
                &format!("{}{}", with_commas(s.nulls() as usize), pct(s.nulls())),
            );
            row(ui, "distinct", &with_commas(s.distinct as usize));
            row(ui, "min", s.min.as_deref().unwrap_or("NULL"));
            row(ui, "max", s.max.as_deref().unwrap_or("NULL"));
            if !s.top.is_empty() {
                ui.add_space(S1);
                ui.label(
                    RichText::new("top values")
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
                let most = s.top.iter().map(|(_, n)| *n).max().unwrap_or(1).max(1);
                for (v, n) in &s.top {
                    let label = v.clone().unwrap_or_else(|| "NULL".into());
                    let (rect, resp) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 20.0),
                        Sense::hover(),
                    );
                    let frac = *n as f32 / most as f32;
                    let bar = egui::Rect::from_min_size(
                        rect.min,
                        egui::vec2(rect.width() * frac, rect.height()),
                    );
                    ui.painter()
                        .rect_filled(bar, 3.0, p.accent.gamma_multiply(0.28));
                    let font = egui::FontId::monospace(FS_SMALL);
                    let shown: String = dbreak_core::text::clip_chars(&label, 28).to_owned();
                    ui.painter().text(
                        rect.left_center() + egui::vec2(6.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        shown,
                        font.clone(),
                        if v.is_none() { p.text_faint } else { p.text },
                    );
                    ui.painter().text(
                        rect.right_center() - egui::vec2(6.0, 0.0),
                        egui::Align2::RIGHT_CENTER,
                        format!("{}{}", with_commas(*n as usize), pct(*n)),
                        font,
                        p.text_dim,
                    );
                    resp.on_hover_text(label);
                    ui.add_space(2.0);
                }
            }
            let mut foot = Vec::new();
            if let Some(sm) = &st.plan.sampled {
                foot.push(sm.clone());
            }
            if let Some(ms) = st.ms {
                foot.push(format!("{ms} ms"));
            }
            if !foot.is_empty() {
                ui.add_space(S1);
                ui.label(
                    RichText::new(foot.join(" · "))
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
            }
        });
    act
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S5a (#52): Related rows counts, column statistics and the value
    /// picker are not sent inside a transaction an error would abort.
    #[test]
    fn side_queries_stay_out_of_an_aborting_transaction() {
        assert!(
            side_query_blocked(true, false, true).is_some(),
            "PG in a transaction"
        );
        assert!(
            side_query_blocked(false, true, true).is_some(),
            "PG, manual mode"
        );
        assert!(
            side_query_blocked(false, false, true).is_none(),
            "PG, auto-commit"
        );
        assert!(
            side_query_blocked(true, true, false).is_none(),
            "MySQL: an error keeps the transaction"
        );
    }
}
