//! Worker responses: turn what the database session sends back into
//! console and result-tab state.

use super::*;

impl DBreakApp {
    pub(super) fn drain_responses(&mut self) {
        self.drain_sources();
        for ci in 0..self.consoles.len() {
            while let Some(r) = self.consoles[ci].db.try_recv() {
                self.handle_console_response(ci, r);
            }
        }
    }

    pub(super) fn handle_console_response(&mut self, ci: usize, r: Response) {
        // W4b: counts and statistics answer outside the result tabs.
        let aux_id = match &r {
            Response::Rows { id, .. } => Some(*id),
            Response::Error { id: Some(id), .. } => Some(*id),
            _ => None,
        };
        if let Some(id) = aux_id
            && let Some(a) = self.consoles[ci].aux.remove(&id)
        {
            self.aux_response(ci, a, r);
            return;
        }
        let name = self.consoles[ci].name.clone();
        match r {
            Response::Connected(_) => {
                self.consoles[ci].connected = true;
                self.consoles[ci].connecting = false;
                // A guarded source with its write window open: this new
                // session starts read-only, open it too.
                if let Some(si) = self.console_source(ci)
                    && self.sources[si].ds.guarded()
                    && self.sources[si].writes_open()
                {
                    self.consoles[ci].db.send(Request::SetReadOnly(false));
                }
                // DBREAK_AUTORUN=1 runs the first console once after it connects
                // (handy for demos and screenshots).
                if ci == 0 && std::mem::take(&mut self.autorun) {
                    self.active = 0;
                    self.execute_at_caret();
                }
            }
            Response::ConnectError(e) => {
                self.consoles[ci].connecting = false;
                // The source's own session reports the same error once.
                let source_failed = self
                    .console_source(ci)
                    .is_some_and(|si| self.sources[si].failed.is_some());
                self.log(format!("{name}: connect failed: {e}"), !source_failed);
            }
            Response::Disconnected => {
                self.consoles[ci].connected = false;
                self.consoles[ci].in_tx = false;
            }
            // X15 (A1, A2): the worker opened the session again by itself.
            Response::Reconnected {
                took,
                after_idle,
                state_lost,
            } => {
                let to = self
                    .console_source(ci)
                    .map(|si| self.sources[si].ds.name.clone())
                    .unwrap_or_else(|| self.consoles[ci].db.info().target);
                let how = if after_idle {
                    "reopened the idle connection to"
                } else {
                    "connection lost; reconnected to"
                };
                self.log(
                    format!("{name}: {how} {to} in {} ms", took.as_millis()),
                    false,
                );
                // X15 review R1: SET / USE / temp tables are gone with the
                // old session; say so in red and in a toast.
                if state_lost {
                    self.log_entry(
                        format!("{name}: {}", dbreak_driver::STATE_LOST),
                        true,
                        false,
                    );
                    self.notify(ToastKind::Error, dbreak_driver::STATE_LOST);
                }
            }
            Response::IdleClosed { idle } => {
                self.log(
                    format!(
                        "{name}: connection closed after {} unused; the next statement opens it again",
                        span_text(idle)
                    ),
                    false,
                );
            }
            Response::Schema(_) => {}
            Response::Rows {
                id,
                page,
                elapsed_ms,
            } if self.consoles[ci].counts.contains_key(&id) => {
                let tab = self.consoles[ci].counts.remove(&id).unwrap_or(usize::MAX);
                let n = page.rows.text(0, 0).and_then(|v| v.parse::<usize>().ok());
                if let Some(t) = self.consoles[ci].tabs.get_mut(tab) {
                    t.counting = false;
                    if let (Some(n), Some(pg)) = (n, t.page.as_mut()) {
                        pg.total = n.max(pg.offset + pg.rows.len());
                        pg.precise = true;
                    }
                }
                if let Some(n) = n {
                    self.log(
                        format!("counted {} rows in {elapsed_ms} ms", with_commas(n)),
                        false,
                    );
                }
            }
            Response::Rows {
                id,
                page,
                elapsed_ms,
            } => {
                if let Some(tab) = self.consoles[ci].pending.remove(&id) {
                    let shown = page.rows.len();
                    let from = page.offset + 1;
                    self.log(
                        format!("{shown} rows retrieved starting from {from} in {elapsed_ms} ms"),
                        false,
                    );
                    if let Some(t) = self.consoles[ci].tabs.get_mut(tab) {
                        // An EXPLAIN in a format we can draw becomes a plan tree.
                        if let Some(p) = plan::from_page(&page) {
                            t.plan = Some(p);
                            // "explain (…) select …" → "plan: select …"
                            t.title = format!("plan: {}", tab_title(plan::strip_explain(&t.sql)));
                        }
                        // X9: a cut console result: the session holds the rest.
                        t.cursor_open = t.streamed && !page.precise;
                        // X6 Fetch more: the next rows go under the loaded ones.
                        let append = std::mem::take(&mut t.append_next);
                        match t.page.as_mut() {
                            Some(old) if append && page.offset == old.offset + old.rows.len() => {
                                old.rows.extend(page.rows);
                                old.total = page.total.max(old.offset + old.rows.len());
                                old.precise = page.precise;
                            }
                            _ => {
                                t.page = Some(page);
                                t.paging_stale = false;
                            }
                        }
                        t.error = None;
                        t.affected = None;
                        t.elapsed_ms = elapsed_ms;
                        t.running = false;
                        t.editing = None;
                        t.record_edit = None;
                        t.viewer = None;
                        t.sel_end = None;
                        if std::mem::take(&mut t.clear_on_load) {
                            t.pending.clear();
                        }
                        // W4b: the row a foreign key pointed at glows.
                        if std::mem::take(&mut t.flash_on_load)
                            && t.page.as_ref().is_some_and(|pg| !pg.rows.is_empty())
                        {
                            t.selected = Some((0, 0));
                            t.scroll_to = Some(0);
                            t.flash_row = Some((0, self.ctx.input(|i| i.time)));
                            t.select_after_load = None;
                        }
                        // Go to row: select the row once its page is here.
                        if let Some(abs) = t.select_after_load.take()
                            && let Some(pg) = &t.page
                            && abs >= pg.offset
                            && abs < pg.offset + pg.rows.len()
                        {
                            let r = abs - pg.offset;
                            let c = t.selected.map(|(_, c)| c).unwrap_or(0);
                            t.selected = Some((r, c));
                            t.scroll_to = Some(r);
                        } else if t.selected.is_some_and(|(r, _)| {
                            t.page.as_ref().is_none_or(|pg| r >= pg.rows.len())
                        }) {
                            t.selected = None;
                        }
                    }
                }
                self.chain_done(ci, id, None);
            }
            Response::Affected {
                id,
                count,
                elapsed_ms,
            } => {
                if let Some(tab) = self.consoles[ci].pending.remove(&id) {
                    self.log(format!("{count} rows affected in {elapsed_ms} ms"), false);
                    if let Some(t) = self.consoles[ci].tabs.get_mut(tab) {
                        t.page = None;
                        t.error = None;
                        t.affected = Some(count);
                        t.elapsed_ms = elapsed_ms;
                        t.running = false;
                    }
                }
                self.chain_done(ci, id, None);
            }
            Response::Submitted {
                id,
                statements,
                rows,
                elapsed_ms,
            } => {
                if let Some(tab) = self.consoles[ci].pending.remove(&id) {
                    let committed = if self.tx_mode == TxMode::Auto {
                        "committed"
                    } else {
                        "pending commit"
                    };
                    self.log(
                        format!(
                            "{statements} statements, {rows} rows {committed} in {elapsed_ms} ms"
                        ),
                        false,
                    );
                    self.notify(
                        ToastKind::Success,
                        format!("{statements} statements, {rows} rows {committed}"),
                    );
                    if let Some(t) = self.consoles[ci].tabs.get_mut(tab) {
                        t.write_in_flight = false;
                    }
                    // X9: a partial submit keeps the unchecked edits staged:
                    // the page is patched instead of reloaded.
                    if let Some(t) = self.consoles[ci].tabs.get_mut(tab)
                        && let Some(sent) = t.submitting.take()
                    {
                        apply_submitted(t, &sent);
                        t.preview = None;
                        t.error = None;
                        t.banner = None;
                        let left = t.pending.count();
                        self.log(
                            format!("{left} changes still staged; reload after them to see database defaults"),
                            false,
                        );
                    } else if let Some(t) = self.consoles[ci].tabs.get_mut(tab) {
                        // The edits are in the database (or the open
                        // transaction): nothing stays staged, whatever the
                        // reload below does. A second Submit would write
                        // them again.
                        let all: BTreeSet<Origin> = (t.pending.cells.keys())
                            .map(|(r, _)| Origin::Update(*r))
                            .chain(t.pending.deleted.iter().map(|r| Origin::Delete(*r)))
                            .chain((0..t.pending.inserted.len()).map(Origin::Insert))
                            .collect();
                        apply_submitted(t, &all);
                        t.pending.clear();
                        t.preview = None;
                        t.error = None;
                        t.banner = None;
                        let offset = t.page.as_ref().map(|p| p.offset).unwrap_or(0);
                        let keep = self.active;
                        self.active = ci;
                        self.reload_page(tab, offset);
                        self.active = keep;
                    }
                }
            }
            Response::CursorClosed(end) => {
                // X9: the session let go of the open result; Fetch more on
                // that tab runs the statement again from now on.
                for t in &mut self.consoles[ci].tabs {
                    t.cursor_open = false;
                }
                let note = end.note();
                if !note.is_empty() {
                    self.log(format!("{name}: {note}"), false);
                }
            }
            Response::CursorIdle { end, idle } => {
                for t in &mut self.consoles[ci].tabs {
                    t.cursor_open = false;
                }
                let after = span_text(idle);
                self.log(
                    format!(
                        "{name}: open result closed after {after} unread ({}); Fetch more runs the statement again",
                        match end {
                            db::CursorEnd::Drained(n) => format!("{n} rows read and dropped inside your transaction"),
                            db::CursorEnd::Cancelled => "stopped on the server".into(),
                            db::CursorEnd::CancelledToSavepoint => {
                                "stopped and rolled back to a savepoint; your transaction goes on".into()
                            }
                            _ => "snapshot freed".into(),
                        }
                    ),
                    false,
                );
            }
            Response::Tx { in_tx, note } => {
                self.consoles[ci].in_tx = in_tx;
                if !in_tx {
                    self.consoles[ci].tx_writes.clear();
                }
                if !note.is_empty() {
                    self.log(format!("{name}: {note}"), false);
                }
            }
            Response::Error {
                id,
                message,
                elapsed_ms,
                statement,
            } => {
                // X1 feedback rule: an error shown in the results area (or
                // the chain prompt) gets no toast; only orphans do.
                let inline = id.is_some_and(|id| {
                    self.consoles[ci].pending.contains_key(&id)
                        || self.consoles[ci].chain_id == Some(id)
                });
                self.log_entry(message.clone(), true, !inline);
                if let Some(tab) = id.and_then(|id| self.consoles[ci].counts.remove(&id)) {
                    if let Some(t) = self.consoles[ci].tabs.get_mut(tab) {
                        t.counting = false;
                    }
                    return;
                }
                if let Some(t) = id
                    .and_then(|id| self.consoles[ci].pending.remove(&id))
                    .and_then(|tab| self.consoles[ci].tabs.get_mut(tab))
                {
                    t.elapsed_ms = elapsed_ms;
                    t.running = false;
                    let writing = std::mem::take(&mut t.write_in_flight);
                    t.submitting = None;
                    if t.export.as_ref().is_some_and(|e| Some(e.id) == id) {
                        t.export = None;
                    } else if t.page.is_some() {
                        // The rows are still there (a failed submit or
                        // reload): say it right above them.
                        t.banner = Some(table::Banner {
                            message: message.clone(),
                            statement,
                            open: false,
                            submit: writing,
                        });
                    } else {
                        t.error = Some(message.clone());
                    }
                }
                if let Some(id) = id {
                    self.chain_done(ci, id, Some(message));
                }
            }
            // X12: database lists answer the source sessions, not consoles.
            Response::Routines(_) | Response::Databases(_) => {}
            r @ (Response::ImportProgress { .. } | Response::Imported { .. }) => {
                self.import_response(r);
            }
            r @ Response::DdlApplied { .. } => {
                if !self.structure_applied(&r)
                    && !self.generator_applied(&r)
                    && !self.proposal_applied(&r)
                {
                    self.design_applied(r);
                }
            }
            Response::ExportProgress { id, rows } => {
                if let Some(&tab) = self.consoles[ci].pending.get(&id)
                    && let Some(job) = self.consoles[ci]
                        .tabs
                        .get_mut(tab)
                        .and_then(|t| t.export.as_mut())
                {
                    job.rows = rows;
                }
            }
            Response::Exported {
                id,
                rows,
                path,
                cancelled,
                elapsed_ms,
            } => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let msg = if cancelled {
                    format!(
                        "Export cancelled after {} rows — nothing saved ({name} not written)",
                        with_commas(rows)
                    )
                } else {
                    format!("Saved {name} · {} rows", with_commas(rows))
                };
                self.log(
                    format!("{msg} ({}) in {elapsed_ms} ms", path.display()),
                    false,
                );
                self.notify(
                    if cancelled {
                        ToastKind::Info
                    } else {
                        ToastKind::Success
                    },
                    msg.clone(),
                );
                if let Some(t) = self.consoles[ci]
                    .pending
                    .remove(&id)
                    .and_then(|tab| self.consoles[ci].tabs.get_mut(tab))
                {
                    t.export = None;
                    let dir = path.parent().map(export::home_label).unwrap_or_default();
                    t.export_done = Some(format!("{msg} → {dir}"));
                }
            }
        }
    }
}

/// X15: "30 min", "45 s" for Output lines about idle timers.
pub(super) fn span_text(d: std::time::Duration) -> String {
    let mins = d.as_secs() / 60;
    if mins > 0 {
        format!("{mins} min")
    } else {
        format!("{} s", d.as_secs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Drain responses until an Output line contains `want` (10 s at most).
    fn pump_until(app: &mut DBreakApp, want: &str) {
        for _ in 0..1000 {
            app.drain_responses();
            if app.log.iter().any(|l| l.text.contains(want)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let lines: Vec<&str> = app.log.iter().map(|l| l.text.as_str()).collect();
        panic!("no Output line with {want:?}: {lines:#?}");
    }

    /// X15 (A2): Settings reach every session; an unused console connection
    /// closes (hollow "idle" state, still bound) and the next statement
    /// opens it again, each with an Output line.
    #[test]
    fn an_idle_console_connection_closes_and_the_next_statement_reopens_it() {
        let ctx = egui::Context::default();
        let mut app = DBreakApp::new_with(&ctx, "test".into(), true, false);
        let dir = std::env::temp_dir().join(format!("dbreak-app-idle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("idle.sqlite");
        let _ = std::fs::remove_file(&path);
        let path = path.to_string_lossy().into_owned();
        dbreak_driver::sqlite::create_file(&path).unwrap();
        let ds = DataSource {
            id: "idle".into(),
            name: "idle-db".into(),
            kind: wsp::Kind::Sqlite,
            path,
            ..Default::default()
        };
        app.sources.push(SourceState::new(ds, false, &ctx));

        app.connections.idle_close_min = 15;
        app.apply_session_timers();
        let quarter = Some(Duration::from_secs(15 * 60));
        assert!(app.consoles.iter().all(|c| c.db.idle_close() == quarter));
        assert!(app.sources.iter().all(|s| s.db.idle_close() == quarter));
        app.connections.idle_close_min = 0;
        app.apply_session_timers();
        assert!(app.consoles.iter().all(|c| c.db.idle_close().is_none()));

        app.bind_console(0, "idle");
        for _ in 0..1000 {
            app.drain_responses();
            if app.consoles[0].connected {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(app.consoles[0].connected);
        // The setting is in minutes; the test uses the same switch, shorter.
        app.consoles[0]
            .db
            .set_idle_close(Some(Duration::from_millis(100)));
        pump_until(&mut app, "console: connection closed after 0 s unused");
        assert!(app.consoles[0].connected, "still bound and shown connected");
        assert_eq!(app.consoles[0].db.info().link, db::Link::Idle);

        app.consoles[0].db.set_idle_close(None);
        app.consoles[0].db.send(Request::Run {
            id: 9_999,
            sql: "select 1".into(),
            params: Vec::new(),
            offset: 0,
            page_size: 10,
            mode: RunMode::Console,
        });
        pump_until(
            &mut app,
            "console: reopened the idle connection to idle-db in",
        );
        assert_eq!(app.consoles[0].db.info().link, db::Link::Open);
    }

    fn table_tab(app: &mut DBreakApp, filter: &str) {
        let mut rows = crate::driver::Rows::new();
        rows.push(vec![Some("1".into()), Some("a".into())]);
        let d = db::dialect(db::Engine::Sqlite);
        let columns = vec![
            db::Column::new("id", "integer", d),
            db::Column::new("v", "text", d),
        ];
        app.consoles[0].tabs.push(ResultTab {
            source: Source::Table {
                schema: "main".into(),
                name: "t".into(),
                from_console: false,
                order: Vec::new(),
                filter: filter.into(),
            },
            pk: Some(vec!["id".into()]),
            page: Some(Page {
                columns,
                rows,
                offset: 0,
                page_size: 500,
                total: 1,
                precise: true,
            }),
            ..Default::default()
        });
    }

    /// Review H17: after a good Submit nothing stays staged even when the
    /// reload fails (a second Submit would insert the row twice), the reload
    /// ignores half-typed WHERE text, and the banner does not claim a
    /// rollback.
    #[test]
    fn a_failed_reload_after_a_submit_leaves_nothing_staged() {
        let ctx = egui::Context::default();
        let mut app = DBreakApp::new_with(&ctx, "test".into(), true, false);
        table_tab(&mut app, "id > 0");
        let t = &mut app.consoles[0].tabs[0];
        t.where_draft = Some("id > 0 and v =".into());
        t.pending
            .push_insert(vec![Some("2".into()), Some("b".into())], None);
        t.pending.cells.insert((0, 1), Some("z".into()));
        t.write_in_flight = true;
        app.consoles[0].pending.insert(70, 0);
        app.handle_console_response(
            0,
            Response::Submitted {
                id: 70,
                statements: 2,
                rows: 2,
                elapsed_ms: 1,
            },
        );
        let t = &app.consoles[0].tabs[0];
        assert!(t.pending.is_empty());
        assert!(
            t.sql.contains("id > 0") && !t.sql.contains("v ="),
            "{}",
            t.sql
        );
        let page = t.page.as_ref().unwrap();
        assert_eq!(page.rows.text(0, 1).as_deref(), Some("z"));
        assert_eq!(page.rows.len(), 2);
        let id = *app.consoles[0].pending.keys().next().unwrap();
        let error = |id| Response::Error {
            id: Some(id),
            message: "boom".into(),
            elapsed_ms: 1,
            statement: None,
        };
        app.handle_console_response(0, error(id));
        let t = &mut app.consoles[0].tabs[0];
        assert!(t.pending.is_empty());
        assert!(!t.banner.as_ref().unwrap().submit);
        // A Submit that fails does say so.
        t.write_in_flight = true;
        app.consoles[0].pending.insert(71, 0);
        app.handle_console_response(0, error(71));
        assert!(app.consoles[0].tabs[0].banner.as_ref().unwrap().submit);
    }

    /// Review H1: statements left by a script that stopped on an error never
    /// run ahead of the next Run.
    #[test]
    fn a_new_run_drops_the_queue_of_a_stopped_script() {
        let ctx = egui::Context::default();
        let mut app = DBreakApp::new_with(&ctx, "test".into(), true, false);
        let ds = DataSource {
            id: "lite".into(),
            name: "lite".into(),
            kind: wsp::Kind::Sqlite,
            path: ":memory:".into(),
            access: Some(wsp::AccessMode::Full),
            ..Default::default()
        };
        app.sources.push(SourceState::new(ds, false, &ctx));
        app.bind_console(0, "lite");
        app.consoles[0].queue =
            sql::split(Default::default(), "delete from b; delete from c").into();
        app.consoles[0].chain_error = Some("boom".into());
        app.run_checked(sql::split(Default::default(), "select 1"), Check::Confirmed);
        let c = &app.consoles[0];
        assert!(c.queue.is_empty());
        assert_eq!(c.tabs.last().unwrap().sql, "select 1");
        assert!(
            app.log
                .iter()
                .any(|l| l.text.contains("2 statement(s) skipped"))
        );
    }

    fn lite(id: &str, ctx: &egui::Context) -> SourceState {
        let ds = DataSource {
            id: id.into(),
            name: id.into(),
            kind: wsp::Kind::Sqlite,
            path: ":memory:".into(),
            access: Some(wsp::AccessMode::Full),
            ..Default::default()
        };
        SourceState::new(ds, false, ctx)
    }

    /// Review H2 / H3: nothing a result tab offers may run its write again
    /// or reach the data source the console was switched to.
    #[test]
    fn a_result_tab_never_writes_again_nor_reaches_another_source() {
        let ctx = egui::Context::default();
        let mut app = DBreakApp::new_with(&ctx, "test".into(), true, false);
        app.sources.push(lite("dev", &ctx));
        app.sources.push(lite("prod", &ctx));
        app.bind_console(0, "dev");
        let path = std::env::temp_dir().join("dbreak-never-written.csv");
        let tab = |sql: &str| ResultTab {
            uid: shell::new_uid(),
            source_id: "dev".into(),
            source_name: "dev".into(),
            sql: sql.into(),
            ..Default::default()
        };
        app.consoles[0]
            .tabs
            .push(tab("insert into t values (1) returning a"));
        app.consoles[0].tabs.push(tab("select 1"));
        let send_all = |app: &mut DBreakApp, tab: usize| {
            let before = app.next_id;
            app.reload_page(tab, 0);
            app.load(tab, None);
            app.count_rows(tab);
            app.start_export_to(
                tab,
                export::Format::Csv,
                export::Options::default(),
                path.clone(),
                None,
            );
            app.next_id - before
        };
        app.consoles[0].tabs[0].running = true;
        assert_eq!(send_all(&mut app, 0), 0, "the insert is not sent again");
        assert!(!app.consoles[0].tabs[0].running);
        assert!(send_all(&mut app, 1) >= 4, "a read on its own source runs");
        app.bind_console(0, "prod");
        assert_eq!(send_all(&mut app, 1), 0, "nothing reaches prod");
        assert!(
            app.log
                .iter()
                .any(|l| l.is_error && l.text.contains("this result is from dev")),
        );
    }

    /// X15 review R1, through real eframe frames: a console that ran `SET`
    /// loses its connection; the worker reconnects and the app says in red
    /// and in a toast that the session state is gone.
    #[test]
    fn a_reconnect_that_lost_session_state_says_so_in_red_and_in_a_toast() {
        use dbreak_driver::fakepg::{Reply, serve};
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        let port = dbreak_driver::runtime().block_on(serve(vec![
            vec![Reply::Done("SET"), Reply::Terminate],
            vec![Reply::Rows(vec!["7"])],
        ]));
        let mut h = Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            .with_accessibility_check(false)
            .build_eframe(|cc| DBreakApp::new_with(&cc.egui_ctx, "test".into(), true, false));
        let step_until =
            |h: &mut Harness<'_, DBreakApp>, what: &str, ok: &dyn Fn(&DBreakApp) -> bool| {
                for _ in 0..500 {
                    h.step();
                    if ok(h.state()) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let lines: Vec<&str> = h.state().log.iter().map(|l| l.text.as_str()).collect();
                panic!("{what}: {lines:#?}");
            };
        h.state().consoles[0]
            .db
            .send(Request::Connect(ConnectionInfo {
                engine: db::Engine::Postgres,
                host: "127.0.0.1".into(),
                port,
                user: "t".into(),
                database: "t".into(),
                ssl: wsp::SslMode::Disable,
                ..Default::default()
            }));
        step_until(&mut h, "connected", &|a| a.consoles[0].connected);
        let run = |h: &Harness<'_, DBreakApp>, id: u64, sql: &str| {
            h.state().consoles[0].db.send(Request::Run {
                id,
                sql: sql.into(),
                params: Vec::new(),
                offset: 0,
                page_size: 10,
                mode: RunMode::Console,
            });
        };
        // The worker answers in order: the SET runs, then the select
        // finds the connection gone.
        run(&h, 9_001, "set search_path = shop");
        run(&h, 9_002, "select 7");
        step_until(&mut h, "the warning", &|a| {
            a.log
                .iter()
                .any(|l| l.is_error && l.text.contains(dbreak_driver::STATE_LOST))
        });
        h.run_steps(2);
        h.get_by_label_contains("session state (SET / temp tables) was lost");
        assert!(
            h.state()
                .log
                .iter()
                .any(|l| !l.is_error && l.text.contains("connection lost; reconnected to"))
        );
    }
}
