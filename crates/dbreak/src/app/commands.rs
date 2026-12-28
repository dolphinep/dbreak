//! Console and result-tab commands: run, explain, cancel, open a table,
//! load a page, submit staged edits.

use super::*;

fn or_none(name: &str) -> &str {
    if name.is_empty() {
        "no data source"
    } else {
        name
    }
}

impl DBreakApp {
    pub(super) fn new_request(&mut self, tab: usize) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.consoles[self.active].pending.insert(id, tab);
        id
    }

    pub(super) fn resolve_schema(&self, ci: usize, schema: Option<String>, name: &str) -> String {
        if let Some(s) = schema {
            return s;
        }
        let tables = self
            .console_source(ci)
            .map(|i| self.sources[i].tables.as_slice())
            .unwrap_or(&[]);
        let candidates: Vec<&TableInfo> = tables.iter().filter(|t| t.name == name).collect();
        candidates
            .iter()
            .find(|t| t.schema == "public")
            .or(candidates.first())
            .map(|t| t.schema.clone())
            .unwrap_or_else(|| "public".to_owned())
    }

    pub(super) fn run_statements(&mut self, statements: Vec<sql::Statement>) {
        if self.console_source(self.active).is_none() {
            self.log("no data source — add one in the explorer first", true);
            if self.sources.is_empty() {
                self.open_editor_new();
            }
            return;
        }
        let f = self.flavor(self.active);
        // `:name` parameters: ask for values first (DataGrip pops the same dialog).
        if statements
            .iter()
            .any(|st| !sql::parameters(f, &st.text).is_empty())
        {
            for st in &statements {
                for name in sql::parameters(f, &st.text) {
                    self.param_values.entry(name).or_default();
                }
            }
            let c = &self.consoles[self.active];
            self.param_prompt = Some(console_ui::ParamPrompt {
                console: c.uid,
                source: c.source.clone(),
                statements,
            });
            return;
        }
        self.run_bound(statements);
    }

    pub(super) fn run_bound(&mut self, statements: Vec<sql::Statement>) {
        self.run_checked(statements, Check::Normal);
    }

    /// `run_bound` with the W1a confirmation step: prod guard first, then the
    /// dialog (linter findings, staging writes, explorer Truncate / Drop).
    pub(super) fn run_checked(&mut self, statements: Vec<sql::Statement>, check: Check) {
        // Prod guard: refuse DML / DDL before anything reaches the server.
        if let Some(message) = self.guard_check(self.active, &statements) {
            // The one-line banner over the console says it; no toast.
            self.log(message.clone(), false);
            self.consoles[self.active].guard_block = Some(GuardBlock {
                statements,
                message,
                check,
            });
            return;
        }
        self.consoles[self.active].guard_block = None;
        if let Some(c) = self.confirm_for_run(self.active, &statements, check) {
            self.dialogs.confirm = Some(c);
            return;
        }
        self.ensure_console(self.active);
        // W4b: a new run replaces the console's idle, unpinned results.
        if self.consoles[self.active].chain_id.is_none() {
            self.drop_unpinned(self.active);
        }
        let c = &mut self.consoles[self.active];
        // A script that stopped on an error left its later statements in the
        // queue (Stop / Retry / Ignore). A new run is a "Stop": those must
        // not run ahead of what the user just asked for.
        let skipped = if c.chain_error.take().is_some() {
            c.chain_current = None;
            c.ignore_errors = false;
            std::mem::take(&mut c.queue).len()
        } else {
            0
        };
        c.queue.extend(statements);
        if skipped > 0 {
            self.log(
                format!("the stopped script is dropped; {skipped} statement(s) skipped"),
                false,
            );
        }
        self.advance_chain(self.active);
    }

    /// Send the next queued statement of console `ci`, if none is in flight.
    pub(super) fn advance_chain(&mut self, ci: usize) {
        if self.consoles[ci].chain_id.is_some() || self.consoles[ci].chain_error.is_some() {
            return;
        }
        let Some(st) = self.consoles[ci].queue.pop_front() else {
            self.consoles[ci].ignore_errors = false;
            self.consoles[ci].chain_current = None;
            return;
        };
        let title = tab_title(&st.text);
        let source = match sql::simple_table(self.flavor(ci), &st.text) {
            Some((schema, name)) => Source::Table {
                schema: self.resolve_schema(ci, schema, &name),
                name,
                from_console: true,
                order: Vec::new(),
                filter: String::new(),
            },
            None => Source::Console,
        };
        let (source_id, source_name) = self.tab_source(ci);
        self.consoles[ci].tabs.push(ResultTab {
            uid: shell::new_uid(),
            source_id,
            source_name,
            title,
            sql: st.text.clone(),
            running: true,
            source,
            range: Some(st.range.clone()),
            ..Default::default()
        });
        let tab = self.consoles[ci].tabs.len() - 1;
        self.consoles[ci].active_tab = tab;
        self.focus_result = self.consoles[ci].tabs.last().map(|t| t.uid);
        let id = self.next_id;
        self.next_id += 1;
        self.consoles[ci].pending.insert(id, tab);
        self.consoles[ci].chain_id = Some(id);
        let short = st
            .text
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(60)
            .collect::<String>();
        self.log(format!("> {short}"), false);
        let seq = self.push_history(ci, &st.text);
        self.history.pending.insert(id, seq);
        self.consoles[ci].chain_current = Some(st.clone());
        // Engines with real bind parameters get `:name` as placeholders.
        let d = self.dialect_of(ci);
        if (self.tx_mode == TxMode::Manual || self.consoles[ci].in_tx) && !d.is_read(&st.text) {
            self.consoles[ci].tx_writes.push(st.text.clone());
        }
        let (text, params) = if d.binds_parameters()
            && !sql::parameters(d.flavor(), &st.text).is_empty()
        {
            let (text, names) = d.placeholders(&st.text);
            let params: Vec<Option<String>> = names
                .iter()
                .map(|n| Some(self.param_values.get(n).cloned().unwrap_or_default()))
                .collect();
            let inline = sql::bind_parameters_with(d.flavor(), &st.text, &self.param_values, |v| {
                d.literal(v)
            });
            let t = &mut self.consoles[ci].tabs[tab];
            t.sql = text.clone();
            t.params = params.clone();
            t.inline_sql = Some(inline);
            (text, params)
        } else {
            (st.text, Vec::new())
        };
        // X9: the user's statement goes out byte for byte; the row limit
        // is a stream cut on the session, never a LIMIT added to the text.
        self.consoles[ci].tabs[tab].streamed = true;
        self.consoles[ci].db.send(Request::Run {
            id,
            sql: text,
            params,
            offset: 0,
            page_size: self.page_size,
            mode: RunMode::Stream,
        });
    }

    /// A chained request finished (ok or not): move on, or hold for the prompt.
    pub(super) fn chain_done(&mut self, ci: usize, id: u64, error: Option<String>) {
        self.history_done(id, error.is_none());
        if self.consoles[ci].chain_id != Some(id) {
            return;
        }
        self.consoles[ci].chain_id = None;
        match error {
            Some(e) if !self.consoles[ci].ignore_errors && !self.consoles[ci].queue.is_empty() => {
                self.consoles[ci].chain_error = Some(e);
            }
            _ => self.advance_chain(ci),
        }
    }

    /// Ask the active console's server to stop the statement it is running
    /// (the worker is busy with it, so this goes out of band).
    pub(super) fn cancel_running(&mut self) {
        if self.consoles[self.active].db.cancel() {
            let note = cancel_note(self.dialect().engine(), self.consoles[self.active].in_tx);
            self.log(format!("cancel requested: {note}"), false);
        } else {
            self.log("this session cannot cancel a running statement", true);
        }
    }

    /// X9: is a statement of the active console on its way (the Cancel
    /// button is enabled)?
    pub(super) fn console_busy(&self) -> bool {
        let c = &self.consoles[self.active];
        c.chain_id.is_some() || c.tabs.iter().any(|t| t.running)
    }

    /// X9: let go of the result the active console's session holds open
    /// (the "more available" chip's close button, or its tab closing).
    pub(super) fn close_open_result(&mut self, ci: usize) {
        if self.consoles[ci].tabs.iter().any(|t| t.cursor_open) {
            self.consoles[ci].db.send(Request::CloseCursor);
        }
    }

    /// The engine's EXPLAIN for the statement at the caret (PostgreSQL:
    /// `EXPLAIN (FORMAT JSON[, ANALYZE])`).
    pub(super) fn explain_at_caret(&mut self, analyze: bool) {
        let c = &self.consoles[self.active];
        let caret = c.cursor.as_ref().map(|r| r.end).unwrap_or(c.editor.len());
        let selection = c.cursor.clone().filter(|r| r.start != r.end);
        let statements = sql::select_to_run(self.flavor(self.active), &c.editor, caret, selection);
        let Some(st) = statements.into_iter().next() else {
            self.log("nothing to explain", true);
            return;
        };
        let d = self.dialect();
        let Some(text) = d.explain(&st.text, analyze) else {
            // The engine has no plan we can draw: say so in a tab, no error.
            let (source_id, source_name) = self.tab_source(self.active);
            self.consoles[self.active].tabs.push(ResultTab {
                uid: shell::new_uid(),
                source_id,
                source_name,
                title: format!("plan: {}", tab_title(&st.text)),
                ddl: Some(format!("-- Plan not available for {}\n", d.name())),
                ddl_note: Some(format!("{} has no EXPLAIN we can draw", d.name())),
                ..Default::default()
            });
            self.consoles[self.active].active_tab = self.consoles[self.active].tabs.len() - 1;
            return;
        };
        let wrapped = sql::Statement {
            range: st.range,
            text,
        };
        self.run_statements(vec![wrapped]);
    }

    /// Open a table from the explorer: `select t.* from s.t t … offset limit`.
    /// Open a table, or switch to the tab that already shows it (same data
    /// source + schema + table) — like double-clicking it in the explorer.
    pub(super) fn open_table(&mut self, schema: String, name: String) {
        let source_id = self.consoles[self.active].source.clone();
        if self.activate_table_tab(&source_id, &schema, &name) {
            return;
        }
        self.open_table_new_tab(schema, name);
    }

    /// Switch to the open tab of `schema.name` from `source_id`, in whichever
    /// console holds it. False when there is none.
    pub(super) fn activate_table_tab(&mut self, source_id: &str, schema: &str, name: &str) -> bool {
        let found = find_table_tab(
            self.consoles.iter().map(|c| c.tabs.as_slice()),
            source_id,
            schema,
            name,
        );
        let Some((ci, ti)) = found else {
            return false;
        };
        self.active = ci;
        self.consoles[ci].active_tab = ti;
        let uid = self.consoles[ci].tabs[ti].uid;
        self.focus_result = Some(uid);
        self.focus_table = Some(uid);
        self.tree.opened_table(source_id, schema, name);
        true
    }

    /// Always a new tab (Cmd+double-click, "Open in new tab").
    pub(super) fn open_table_new_tab(&mut self, schema: String, name: String) {
        self.open_table_with(schema, name, Vec::new());
    }

    /// A new table tab with filter chips (W4b: a followed foreign key glows
    /// its row once the page is in).
    pub(super) fn open_table_with(&mut self, schema: String, name: String, chips: Vec<view::Chip>) {
        if self.console_source(self.active).is_none() {
            return;
        }
        self.ensure_console(self.active);
        let (source_id, source_name) = self.tab_source(self.active);
        // X13: the explorer selects what was opened (its Refresh acts on it).
        self.tree.opened_table(&source_id, &schema, &name);
        self.consoles[self.active].tabs.push(ResultTab {
            uid: shell::new_uid(),
            source_id,
            source_name,
            title: name.clone(),
            running: true,
            source: Source::Table {
                schema,
                name,
                from_console: false,
                order: Vec::new(),
                filter: String::new(),
            },
            flash_on_load: !chips.is_empty(),
            chips,
            ..Default::default()
        });
        let tab = self.consoles[self.active].tabs.len() - 1;
        self.consoles[self.active].active_tab = tab;
        self.focus_result = self.consoles[self.active].tabs.last().map(|t| t.uid);
        self.focus_table = self.focus_result;
        self.reload_page(tab, 0);
    }

    /// Review S3 / H2 / H3: the one gate for requests a result tab sends
    /// again after its statement ran (reload, paging, count, export, column
    /// statistics, value lists). `Some(why)` when the console is on another
    /// data source by now, when `sql` writes (it would write a second time,
    /// past the confirmation), or when the access mode refuses it.
    pub(super) fn tab_refusal(&self, ci: usize, tab: usize, sql: &str) -> Option<String> {
        if let Some(why) = self.tab_moved(ci, tab) {
            return Some(why);
        }
        // `select … for update` locks rows but changes none: the access mode
        // below decides.
        let class = self.dialect_of(ci).class_of(sql);
        if !matches!(class.effect, sql::Effect::Read | sql::Effect::Lock) {
            return Some(
                "this statement writes, and this would run it again: run it from the editor".into(),
            );
        }
        self.access_refusal(self.console_source(ci)?, &[sql])
    }

    /// Result `tab` came from another data source than the one its console
    /// is on now.
    pub(super) fn tab_moved(&self, ci: usize, tab: usize) -> Option<String> {
        let t = self.consoles[ci].tabs.get(tab)?;
        (t.source_id != self.consoles[ci].source).then(|| {
            format!(
                "this result is from {}, the console is on {} now: switch it back or run the \
                 statement again",
                or_none(&t.source_name),
                or_none(&self.source_name(ci)),
            )
        })
    }

    /// Say why `what` was not done (Output + toast).
    pub(super) fn refuse_tab(&mut self, what: &str, why: &str) {
        self.log(format!("{what}: not run, {why}"), true);
        self.notify(ToastKind::Error, format!("{what}: {why}"));
    }

    /// Load `offset` of a tab; `None` means the last page.
    pub(super) fn load(&mut self, tab: usize, offset: Option<usize>) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        let page_size = self.page_size;
        let d = self.dialect();
        let mut paging = Paging::First;
        let (sql_text, mode) = match &t.source {
            Source::Table {
                schema,
                name,
                from_console: false,
                order,
                filter,
            } => {
                let no_pk = t.pk.as_ref().is_some_and(|pk| pk.is_empty());
                // Views have no row id; only tables get one appended.
                let row_id = d
                    .row_id()
                    .filter(|_| no_pk && self.is_plain_table(schema, name));
                let mut s = format!(
                    "select t.*{} from {}.{} t",
                    row_id.map(|r| format!(", t.{r}")).unwrap_or_default(),
                    d.quote_ident(schema),
                    d.quote_ident(name)
                );
                let mut wheres = vec![view::where_clause_in(d, filter, &t.chips)];
                // X9 (2): Fetch more on a table sorted by its primary key
                // seeks past the last loaded row instead of OFFSET, so the
                // millionth row costs what the first did.
                let keyset = match (offset, &t.pk, &t.page) {
                    (Some(o), Some(pk), Some(pg))
                        if o > 0 && t.append_next && o == pg.offset + pg.rows.len() =>
                    {
                        keyset_keys(order, pk, pg)
                    }
                    _ => None,
                };
                if let Some(keys) = &keyset {
                    let keys: Vec<db::KeysetKey<'_>> = keys
                        .iter()
                        .map(|(column, asc, value, number)| db::KeysetKey {
                            column,
                            asc: *asc,
                            value,
                            number: *number,
                        })
                        .collect();
                    wheres.push(d.keyset_after(&keys));
                }
                wheres.retain(|w| !w.is_empty());
                if !wheres.is_empty() {
                    s.push_str(" where ");
                    s.push_str(&view::and_all(&wheres));
                }
                s.push_str(&order_by(order, d));
                paging = match offset {
                    _ if keyset.is_some() => Paging::Keyset,
                    Some(0) | None => Paging::First,
                    Some(o) => Paging::Offset(o),
                };
                match offset {
                    Some(_) if keyset.is_some() => {
                        (format!("{s}{}", d.paging(0, page_size + 1)), RunMode::Table)
                    }
                    Some(o) => (format!("{s}{}", d.paging(o, page_size + 1)), RunMode::Table),
                    None => (s, RunMode::LastPage),
                }
            }
            // X9: console statements are paged by a stream cut (the open
            // result continues at its offset; elsewhere it runs again and
            // skips rows client-side). Last page reads everything.
            _ => (
                t.sql.clone(),
                if offset.is_some() {
                    RunMode::Stream
                } else {
                    RunMode::LastPage
                },
            ),
        };
        if let Some(why) = self.tab_refusal(self.active, tab, &sql_text) {
            let t = &mut self.consoles[self.active].tabs[tab];
            t.running = false;
            t.append_next = false;
            self.refuse_tab("Load", &why);
            return;
        }
        let t = &self.consoles[self.active].tabs[tab];
        let params = t.params.clone();
        let limit_added = (mode == RunMode::Table).then_some(page_size);
        let id = self.new_request(tab);
        let t = &mut self.consoles[self.active].tabs[tab];
        t.running = true;
        t.sql = sql_text.clone();
        t.limit_added = limit_added;
        t.streamed = mode == RunMode::Stream;
        t.paging = paging;
        t.editing = None;
        self.consoles[self.active].db.send(Request::Run {
            id,
            sql: sql_text,
            params,
            offset: offset.unwrap_or(0),
            page_size,
            mode,
        });
    }

    pub(super) fn reload_page(&mut self, tab: usize, offset: usize) {
        self.load(tab, Some(offset));
    }

    pub(super) fn execute_at_caret(&mut self) {
        let caret = self.consoles[self.active]
            .cursor
            .as_ref()
            .map(|r| r.end)
            .unwrap_or(self.consoles[self.active].editor.len());
        let selection = self.consoles[self.active]
            .cursor
            .clone()
            .filter(|r| r.start != r.end);
        let statements = sql::select_to_run(
            self.flavor(self.active),
            &self.consoles[self.active].editor,
            caret,
            selection,
        );
        if statements.is_empty() {
            self.log("nothing to run", true);
            return;
        }
        self.run_statements(statements);
    }

    /// Make sure a table tab knows its primary key; ask for the columns once.
    pub(super) fn resolve_pk(&mut self, tab: usize) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        if t.pk.is_some() {
            return;
        }
        let Some((schema, name, from_console)) = t.table() else {
            return;
        };
        let key = (schema.to_owned(), name.to_owned());
        match self.columns().get(&key) {
            Some(cols) => {
                let pk: Vec<String> = cols
                    .iter()
                    .filter(|c| c.is_pk)
                    .map(|c| c.name.clone())
                    .collect();
                let needs_ctid = pk.is_empty() && !from_console;
                self.consoles[self.active].tabs[tab].pk = Some(pk);
                // Explorer-opened tables without a PK re-run with t.ctid appended.
                if needs_ctid && !self.consoles[self.active].tabs[tab].running {
                    let offset = self.consoles[self.active].tabs[tab]
                        .page
                        .as_ref()
                        .map(|p| p.offset)
                        .unwrap_or(0);
                    self.reload_page(tab, offset);
                }
            }
            None => {
                // Not in the explorer model (dropped, or created after connect):
                // the result stays read-only until the schema is reloaded.
            }
        }
    }

    pub(super) fn open_ddl(&mut self, schema: &str, name: &str) {
        let (source_id, source_name) = self.tab_source(self.active);
        let Some(t) = self
            .tables()
            .iter()
            .find(|t| t.schema == schema && t.name == name)
        else {
            return;
        };
        let d = self.dialect();
        let text = ddl::generate(t);
        self.consoles[self.active].tabs.push(ResultTab {
            uid: shell::new_uid(),
            source_id,
            source_name,
            title: format!("DDL {name}"),
            ddl: Some(text),
            ddl_note: Some(d.ddl_note().to_owned()),
            editor_tab: true,
            ..Default::default()
        });
        self.consoles[self.active].active_tab = self.consoles[self.active].tabs.len() - 1;
    }

    pub(super) fn submit(&mut self, tab: usize) {
        self.submit_checked(tab, false, None);
    }

    /// Submit staged edits. Unless `confirmed`, the X9 commit preview opens
    /// first (or, when the source skips it, the W1a confirmation for deletes
    /// and multi-row updates). `only`: the statements checked in the preview;
    /// `None` = all.
    pub(super) fn submit_checked(
        &mut self,
        tab: usize,
        confirmed: bool,
        only: Option<BTreeSet<Origin>>,
    ) {
        let Some(t) = self.consoles[self.active].tabs.get(tab) else {
            return;
        };
        if t.pending.is_empty() {
            self.log("nothing to submit", true);
            return;
        }
        if t.locked {
            if let Some(si) = self.console_source(self.active)
                && !self.sources[si].writes_open()
            {
                self.guard_confirm = Some((self.sources[si].ds.id.clone(), None));
            } else {
                self.log(
                    "this result belongs to another session; re-run it first",
                    true,
                );
            }
            return;
        }
        match build_dml_tagged(t, self.dialect()) {
            Ok(tagged) => {
                let commit = self.tx_mode == TxMode::Auto;
                if !confirmed {
                    let skip = self
                        .console_source(self.active)
                        .is_some_and(|si| self.sources[si].ds.skips_commit_preview());
                    if !skip {
                        let source_id = self
                            .console_source(self.active)
                            .map(|si| self.sources[si].ds.id.clone())
                            .unwrap_or_default();
                        self.dialogs.commit_preview =
                            Some(CommitPreview::new(t.uid, source_id, commit, &tagged));
                        return;
                    }
                    let all: Vec<Dml> = tagged.iter().map(|(_, d)| d.clone()).collect();
                    if let Some(c) = self.confirm_for_submit(self.active, tab, &all) {
                        self.dialogs.confirm = Some(c);
                        return;
                    }
                }
                let total = tagged.len();
                let statements: Vec<Dml> = tagged
                    .into_iter()
                    .filter(|(o, _)| only.as_ref().is_none_or(|s| s.contains(o)))
                    .map(|(_, d)| d)
                    .collect();
                if statements.is_empty() {
                    self.log("nothing checked to submit", true);
                    return;
                }
                if !commit {
                    let previews = statements.iter().map(|d| d.preview.clone());
                    self.consoles[self.active].tx_writes.extend(previews);
                }
                // Partial submit: the unchecked edits stay staged (X9).
                self.consoles[self.active].tabs[tab].submitting =
                    only.filter(|_| statements.len() < total);
                self.consoles[self.active].tabs[tab].write_in_flight = true;
                let id = self.new_request(tab);
                self.log(
                    format!(
                        "> submit {} of {total} statements ({})",
                        statements.len(),
                        if commit { "auto-commit" } else { "manual tx" }
                    ),
                    false,
                );
                self.consoles[self.active].db.send(Request::Submit {
                    id,
                    statements,
                    commit,
                });
            }
            Err(e) => {
                self.log(e.clone(), true);
                self.consoles[self.active].tabs[tab].error = Some(e);
            }
        }
    }

    // ---------------------------------------------------------------- UI

    /// Apply what the result view recorded this frame (`ResultOut`): grid
    /// preferences, Ask, foreign keys, statistics, staged rows, preview,
    /// count, paging and submit, in that order.
    pub(super) fn apply_result(
        &mut self,
        active: usize,
        mut o: ResultOut,
        stats_act: navigate::StatsAct,
    ) {
        if o.toggle_freeze {
            self.grid_prefs.freeze_first = !self.grid_prefs.freeze_first;
        }
        if let Some(a) = o.ai.take() {
            self.ask(a);
        }
        // W4b: foreign keys, Related rows, whole-table statistics.
        if let Some(g) = &o.grid {
            if let Some((r, c)) = g.go_fk {
                self.follow_fk(active, r, c);
            } else if let Some((r, at)) = g.related {
                self.open_related(active, r, at);
            }
        }
        if let Some(col) = stats_act.compute {
            self.compute_stats(active, col);
        }
        if stats_act.cancel {
            self.cancel_stats(active);
        }
        if let Some(m) = o.blocked {
            self.log(m, true);
        }
        if let Some(m) = o.copied {
            self.notify(ToastKind::Info, m);
        }
        if o.open_export {
            let uid = self.consoles[self.active].tabs[active].uid;
            self.open_export_dialog(uid);
        }
        if o.ask_result {
            self.ask_about_result(active);
        }
        self.chart_export(active);
        if o.add_row {
            let si = self.console_source(self.active);
            let t = &mut self.consoles[self.active].tabs[active];
            if t.editable() {
                t.record_view = false;
                insert_row(t, sources::cols_in(&self.sources, si));
            }
        }
        if let Some(text) = o.paste_rows.take() {
            let si = self.console_source(self.active);
            let t = &mut self.consoles[self.active].tabs[active];
            if t.editable() {
                t.record_view = false;
                let prefs_key = t.prefs_key();
                let prefs = self
                    .grid_prefs
                    .tables
                    .get(&prefs_key)
                    .cloned()
                    .unwrap_or_default();
                let (n, header) = paste_rows(t, sources::cols_in(&self.sources, si), &prefs, &text);
                let how = if header { "by header" } else { "by position" };
                self.notify(
                    ToastKind::Info,
                    format!(
                        "Added {n} row{} {how} (staged)",
                        if n == 1 { "" } else { "s" }
                    ),
                );
            }
        }
        if o.want_preview {
            let t = &self.consoles[self.active].tabs[active];
            let preview = match build_dml(t, self.dialect()) {
                Ok(d) => d
                    .into_iter()
                    .map(|d| d.preview)
                    .collect::<Vec<_>>()
                    .join("\n"),
                Err(e) => e,
            };
            self.consoles[self.active].tabs[active].preview = Some(preview);
        }
        if o.count {
            self.count_rows(active);
        }
        if o.close_cursor {
            self.close_open_result(self.active);
        }
        if let Some(n) = o.page_size {
            self.page_size = n;
            o.nav = Some(Nav::Offset(0));
        }
        if let Some(row) = o.goto {
            let abs = row - 1;
            let t = &mut self.consoles[self.active].tabs[active];
            if let Some(pg) = &t.page {
                if abs >= pg.offset && abs < pg.offset + pg.rows.len() {
                    let r = abs - pg.offset;
                    let c = t.selected.map(|(_, c)| c).unwrap_or(0);
                    t.selected = Some((r, c));
                    t.sel_end = None;
                    t.scroll_to = Some(r);
                } else {
                    t.select_after_load = Some(abs);
                    t.goto_row.clear();
                    let size = self.page_size.max(1);
                    o.nav = Some(Nav::Offset(abs / size * size));
                }
            }
        }
        self.want_values(o.value_target.take());
        if let Some((uid, sql)) = o.value_pick_sql.take() {
            // S5a (#52): never a side query inside the open transaction.
            let moved = self.consoles[self.active]
                .tabs
                .iter()
                .position(|t| t.uid == uid)
                .and_then(|tab| self.tab_refusal(self.active, tab, &sql));
            match self
                .side_query_blocked(self.active)
                .map(str::to_owned)
                .or(moved)
            {
                Some(why) => {
                    if let Some(vp) = self.consoles[self.active]
                        .tabs
                        .iter_mut()
                        .find(|t| t.uid == uid)
                        .and_then(|t| t.value_pick.as_mut())
                    {
                        vp.error = Some(why);
                    }
                }
                None => {
                    self.send_aux(self.active, sql, navigate::Aux::ValuePick { uid });
                }
            }
        }
        match o.nav {
            Some(Nav::Offset(off)) => self.reload_page(active, off),
            Some(Nav::Last) => self.load(active, None),
            Some(Nav::More(off)) => {
                self.consoles[self.active].tabs[active].append_next = true;
                self.reload_page(active, off);
            }
            None => {}
        }
        if o.submit {
            self.submit(active);
        }
    }

    /// Apply a console header / editor action.
    pub(super) fn apply_console(&mut self, ctx: &egui::Context, a: ConsoleAction) {
        match a {
            ConsoleAction::NewConsole => self.new_console(ctx),
            ConsoleAction::BindSource(id) => self.ask_bind(self.active, &id),
            ConsoleAction::RunAtCaret => {
                self.consoles[self.active].completion = None;
                self.execute_at_caret();
            }
        }
    }

    /// Apply a button of the statement-chain error panel of console `ci`.
    pub(super) fn apply_chain(&mut self, ci: usize, a: ChainAction) {
        let c = &mut self.consoles[ci];
        c.chain_error = None;
        match a {
            ChainAction::Stop => {
                let n = c.queue.len();
                c.queue.clear();
                c.chain_current = None;
                self.log(format!("stopped; {n} statement(s) skipped"), false);
            }
            ChainAction::Retry => {
                if let Some(st) = c.chain_current.take() {
                    c.queue.push_front(st);
                }
                self.advance_chain(ci);
            }
            ChainAction::Ignore => self.advance_chain(ci),
            ChainAction::IgnoreAll => {
                c.ignore_errors = true;
                self.advance_chain(ci);
            }
        }
    }
}

/// X9: what Cancel does to the session, per engine and transaction state
/// (the button's tooltip and the Output line).
pub(super) fn cancel_note(engine: db::Engine, in_tx: bool) -> &'static str {
    match (engine, in_tx) {
        (db::Engine::Postgres, false) => "PostgreSQL stops the statement (cancel request)",
        (db::Engine::Postgres, true) => {
            "PostgreSQL stops the statement and aborts your open transaction (DBreak rolls it back)"
        }
        (db::Engine::Mysql, false) => "MySQL stops the statement (KILL QUERY)",
        (db::Engine::Mysql, true) => {
            "MySQL stops the statement (KILL QUERY); your transaction stays open"
        }
        (db::Engine::Sqlite, false) => "SQLite interrupts the statement",
        (db::Engine::Sqlite, true) => {
            "SQLite interrupts the statement; an interrupted write rolls the transaction back"
        }
        (db::Engine::Duckdb, false) => "DuckDB interrupts the statement",
        (db::Engine::Duckdb, true) => {
            "DuckDB interrupts the statement and aborts your open transaction (DBreak rolls it back)"
        }
    }
}
