//! X15 (A4): the status bar's connection count and its popup: every
//! session that holds (or idles) a connection — consoles, explorer
//! sessions, databases of server sources, the Assistant's read-only
//! sessions, the in-app MCP server's — with its state, idle time and last
//! statement, and a Disconnect button each.

use std::time::Duration;

use super::*;
use crate::mcp::tools::SessionClose;

/// Who owns a listed session (what Disconnect acts on).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Owner {
    /// A console, by uid.
    Console(u64),
    /// A data source's explorer session (a database of a server source too).
    Source(String),
    /// The Assistant's read-only session of `source` (`session` = its id in
    /// that backend).
    Assistant { source: String, session: String },
    /// A session of the in-app MCP server.
    Mcp(String),
}

/// One row of the popup.
#[derive(Clone, Debug)]
pub(super) struct ConnRow {
    pub owner: Owner,
    /// The data source's name.
    pub source: String,
    /// "console · name", "explorer", "database", "assistant", "MCP server".
    pub kind: String,
    pub info: db::HandleInfo,
    /// A console with an open transaction (Disconnect would roll it back).
    pub in_tx: bool,
    /// X15 review R4: why Disconnect is off (a console of this row, or of
    /// this source and its databases, is in a transaction).
    pub blocked: Option<String>,
}

/// "12 s", "3 min", "2 h 5 min"; "—" when never used.
pub(super) fn idle_text(d: Option<Duration>) -> String {
    let Some(d) = d else {
        return "—".into();
    };
    let s = d.as_secs();
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min", s / 60),
        _ => format!("{} h {} min", s / 3600, (s % 3600) / 60),
    }
}

impl DBreakApp {
    /// Every session with a connection, open or closed while idle.
    pub(super) fn session_rows(&self) -> Vec<ConnRow> {
        let mut rows = Vec::new();
        let live = |i: &db::HandleInfo| i.link != db::Link::Closed;
        for (ci, c) in self.consoles.iter().enumerate() {
            let info = c.db.info();
            if !live(&info) {
                continue;
            }
            rows.push(ConnRow {
                owner: Owner::Console(c.uid),
                source: self
                    .console_source(ci)
                    .map(|si| self.sources[si].ds.name.clone())
                    .unwrap_or_else(|| info.target.clone()),
                kind: format!("console · {}", c.name),
                in_tx: c.in_tx,
                blocked: c.in_tx.then(|| {
                    "a transaction is open in this console: commit or roll back first".to_owned()
                }),
                info,
            });
        }
        for s in &self.sources {
            let info = s.db.info();
            if !live(&info) {
                continue;
            }
            rows.push(ConnRow {
                owner: Owner::Source(s.ds.id.clone()),
                source: s.ds.name.clone(),
                kind: if s.parent.is_some() {
                    "explorer (database)".into()
                } else {
                    "explorer".into()
                },
                info,
                in_tx: false,
                blocked: self.console_in_tx_of(&s.ds.id).map(|name| {
                    format!("a console is in a transaction ({name}): commit or roll back first")
                }),
            });
        }
        let mut ro: Vec<_> = self.assistant.ro_dbs.iter().collect();
        ro.sort_by(|a, b| a.0.cmp(b.0));
        for (id, (_, db)) in ro {
            for s in db.open_sessions() {
                rows.push(ConnRow {
                    owner: Owner::Assistant {
                        source: id.clone(),
                        session: s.id,
                    },
                    source: s.name,
                    kind: "assistant (read-only)".into(),
                    info: s.info,
                    in_tx: false,
                    blocked: None,
                });
            }
        }
        if let Some(db) = &self.mcp.db {
            for s in db.open_sessions() {
                rows.push(ConnRow {
                    owner: Owner::Mcp(s.id),
                    source: s.name,
                    kind: "MCP server (read-only)".into(),
                    info: s.info,
                    in_tx: false,
                    blocked: None,
                });
            }
        }
        rows
    }

    /// The status bar's count: sessions connected right now (idle-closed
    /// ones hold no connection).
    pub(super) fn open_connections(rows: &[ConnRow]) -> usize {
        rows.iter()
            .filter(|r| r.info.link == db::Link::Open)
            .count()
    }

    /// The popup's Disconnect.
    pub(super) fn disconnect_row(&mut self, owner: &Owner) {
        match owner {
            Owner::Console(uid) => {
                let Some(c) = self.consoles.iter_mut().find(|c| c.uid == *uid) else {
                    return;
                };
                if c.in_tx {
                    // The button is off; never roll back the user's work here.
                    return;
                }
                c.db.send(Request::Disconnect);
                c.connecting = false;
                let name = c.name.clone();
                self.log(format!("{name}: disconnected"), false);
            }
            Owner::Source(id) => {
                // The button is off (R4); never roll back a console's work.
                if self.console_in_tx_of(id).is_some() {
                    return;
                }
                if let Some(si) = self.src_index(id) {
                    self.disconnect_source(si);
                }
            }
            Owner::Assistant { source, session } => {
                let Some((ds, db)) = self.assistant.ro_dbs.get(source) else {
                    return;
                };
                let name = ds.name.clone();
                match db.close_session(session) {
                    SessionClose::Closed => self.log(
                        format!("{name}: closed the Assistant's read-only session"),
                        false,
                    ),
                    // X15 review R14: never wait for the call on the UI thread.
                    SessionClose::Busy => self.session_busy(format!(
                        "{name}: the Assistant's session is busy with a query, try again"
                    )),
                    SessionClose::NotOpen => {}
                }
            }
            Owner::Mcp(id) => {
                let Some(db) = &self.mcp.db else {
                    return;
                };
                match db.close_session(id) {
                    SessionClose::Closed => {
                        self.log(format!("mcp: closed the session of {id}"), false);
                    }
                    SessionClose::Busy => self.session_busy(format!(
                        "mcp: the session of {id} is busy with a query, try again"
                    )),
                    SessionClose::NotOpen => {}
                }
            }
        }
    }

    /// X15 review R14: a Disconnect that found the session busy. Said in
    /// the popup, under its title (a toast would sit on the popup's
    /// Disconnect buttons, both are at the bottom right, and block the
    /// retry), and in Output.
    fn session_busy(&mut self, text: String) {
        match &mut self.dialogs.connections {
            Some(pop) => pop.note = Some(text.clone()),
            None => self.notify(ToastKind::Info, text.clone()),
        }
        self.log(text, false);
    }

    /// The status bar's "N connections" button (the caller toggles the
    /// popup on a click: the status bar holds borrows of the app).
    pub(super) fn connections_button(ui: &mut egui::Ui, rows: &[ConnRow]) -> egui::Response {
        let p = pal(ui);
        let n = Self::open_connections(rows);
        let idle = rows.len() - n;
        let text = format!(
            "{}  {n} connection{}",
            icon::PLUGS_CONNECTED,
            if n == 1 { "" } else { "s" }
        );
        ui.add(
            egui::Button::new(RichText::new(text).size(FS_SMALL + 0.5).color(p.text_dim))
                .frame_when_inactive(false),
        )
        .on_hover_text(if idle > 0 {
            format!("{n} open, {idle} closed while idle · click: list them")
        } else {
            "open database connections · click: list them".to_owned()
        })
    }

    /// After the status bar: a click on the button opens or closes the
    /// popup; the popup follows the button's place.
    pub(super) fn connections_clicked(&mut self, r: &egui::Response) {
        if r.clicked() {
            self.dialogs.connections = if self.dialogs.connections.is_some() {
                None
            } else {
                Some(ConnPopup {
                    anchor: r.rect.right_top(),
                    opened_at: r.ctx.input(|i| i.time),
                    note: None,
                })
            };
        } else if let Some(pop) = &mut self.dialogs.connections {
            pop.anchor = r.rect.right_top();
        }
    }

    /// The popup, above the status bar button, while open.
    pub(super) fn connections_popup(&mut self, ctx: &egui::Context) {
        let Some(pop) = self.dialogs.connections.clone() else {
            return;
        };
        let rows = self.session_rows();
        let p = crate::ui::tokens::active();
        let mut act: Option<Owner> = None;
        let area = egui::Area::new(egui::Id::unique("connections_popup"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .pivot(egui::Align2::RIGHT_BOTTOM)
            .fixed_pos(pop.anchor - egui::vec2(0.0, 4.0))
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(560.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(icon::PLUGS_CONNECTED).color(p.accent_text));
                        ui.label(RichText::new("Connections").strong());
                        ui.label(
                            RichText::new(format!(
                                "{} open · idle ones close after {}",
                                Self::open_connections(&rows),
                                match self.connections.idle_close_min {
                                    0 => "never".to_owned(),
                                    m => format!("{m} min"),
                                }
                            ))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
                    });
                    if let Some(note) = &pop.note {
                        ui.label(RichText::new(note).size(FS_SMALL).color(p.yolk_text));
                    }
                    ui.separator();
                    if rows.is_empty() {
                        ui.label(RichText::new("No open connections").color(p.text_faint));
                        return;
                    }
                    let head = |ui: &mut egui::Ui, t: &str| {
                        ui.label(RichText::new(t).size(FS_SMALL).color(p.text_faint));
                    };
                    egui::Grid::new("connections_grid")
                        .num_columns(6)
                        .spacing([S3, S1 + 2.0])
                        .show(ui, |ui| {
                            for t in ["Source", "Kind", "State", "Idle for", "Last SQL", ""] {
                                head(ui, t);
                            }
                            ui.end_row();
                            for r in &rows {
                                ui.label(&r.source).on_hover_text(&r.info.target);
                                ui.label(RichText::new(&r.kind).color(p.text_dim));
                                let (state, col) = match r.info.link {
                                    _ if r.in_tx => ("transaction open", p.yolk_text),
                                    db::Link::Open => ("connected", p.success),
                                    db::Link::Idle => ("idle (closed)", p.text_faint),
                                    db::Link::Closed => ("closed", p.text_faint),
                                };
                                ui.horizontal(|ui| {
                                    if r.info.link == db::Link::Idle {
                                        w::hollow_dot(ui, col);
                                    } else {
                                        w::dot(ui, col);
                                    }
                                    ui.label(RichText::new(state).color(col));
                                });
                                ui.label(
                                    RichText::new(idle_text(r.info.idle_for())).color(p.text_dim),
                                );
                                let sql = r.info.last_sql.clone().unwrap_or_default();
                                let shown = dbreak_core::text::clip(&sql, 40);
                                let l = ui.label(
                                    RichText::new(if shown.is_empty() { "—".into() } else { shown })
                                        .monospace()
                                        .size(FS_SMALL)
                                        .color(p.text_dim),
                                );
                                if !sql.is_empty() {
                                    l.on_hover_text(sql);
                                }
                                let b = ui.add_enabled(
                                    r.blocked.is_none(),
                                    egui::Button::new("Disconnect"),
                                );
                                let b = if let Some(why) = &r.blocked {
                                    b.on_disabled_hover_text(why)
                                } else if matches!(r.owner, Owner::Source(_)) {
                                    b.on_hover_text(
                                        "disconnect the data source (its consoles and databases too)",
                                    )
                                } else {
                                    b
                                };
                                if b.clicked() {
                                    act = Some(r.owner.clone());
                                }
                                ui.end_row();
                            }
                        });
                });
            });
        if let Some(owner) = act {
            if let Some(pop) = &mut self.dialogs.connections {
                pop.note = None;
            }
            self.disconnect_row(&owner);
        }
        let now = ctx.input(|i| i.time);
        let clicked_outside = ctx.input(|i| i.pointer.any_pressed())
            && !ctx
                .pointer_interact_pos()
                .is_some_and(|pos| area.response.rect.contains(pos))
            && now - pop.opened_at > 0.2;
        // Demo runs hold it open for the shot.
        if ctx.input(|i| i.key_pressed(Key::Escape)) || (clicked_outside && self.demo.is_none()) {
            self.dialogs.connections = None;
        }
        // Idle times tick while it is open.
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

/// X15 (A4): the open connections popup.
#[derive(Clone, Debug, Default)]
pub(super) struct ConnPopup {
    /// The button's top-right corner (the popup sits above it).
    pub anchor: egui::Pos2,
    pub opened_at: f64,
    /// X15 review R14: why the last Disconnect did nothing (busy).
    pub note: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use std::sync::Arc;

    #[test]
    fn idle_times_read_like_a_clock() {
        assert_eq!(idle_text(None), "—");
        assert_eq!(idle_text(Some(Duration::from_secs(12))), "12 s");
        assert_eq!(idle_text(Some(Duration::from_secs(185))), "3 min");
        assert_eq!(idle_text(Some(Duration::from_secs(7500))), "2 h 5 min");
    }

    fn memory_source(id: &str) -> DataSource {
        DataSource {
            id: id.into(),
            name: id.into(),
            kind: wsp::Kind::Sqlite,
            path: ":memory:".into(),
            ..Default::default()
        }
    }

    fn assistant_session(app: &mut DBreakApp, ds: DataSource) -> Arc<dyn crate::mcp::tools::Db> {
        let db: Arc<dyn crate::mcp::tools::Db> =
            Arc::new(crate::mcp::backend::DbBackend::new(vec![
                crate::mcp::backend::Source {
                    ds: ds.clone(),
                    password: String::new(),
                },
            ]));
        db.query(&ds.name, "select 1", 10).expect("opens");
        app.assistant.ro_dbs.insert(ds.id.clone(), (ds, db.clone()));
        db
    }

    /// Consoles, explorer sessions and the Assistant's all list; Disconnect
    /// closes each one.
    #[test]
    fn every_kind_of_session_lists_and_disconnects() {
        let ctx = egui::Context::default();
        let mut app = DBreakApp::new_with(&ctx, "test".into(), true, false);
        let ds = DataSource {
            id: "shared".into(),
            name: "shared".into(),
            kind: wsp::Kind::Sqlite,
            path: ":memory:".into(),
            ..Default::default()
        };
        app.sources.push(SourceState::new(ds, false, &ctx));
        app.bind_console(0, "shared");
        for _ in 0..1000 {
            app.drain_responses();
            if app.consoles[0].connected && app.sources[0].connected.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let assistant = assistant_session(&mut app, memory_source("helper"));
        let rows = app.session_rows();
        let kinds: Vec<&str> = rows.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(
            kinds,
            ["console · console", "explorer", "assistant (read-only)"]
        );
        assert_eq!(DBreakApp::open_connections(&rows), 3);
        assert!(rows[0].info.target.contains("memory"), "{:?}", rows[0].info);

        app.disconnect_row(&rows[2].owner);
        assert!(assistant.open_sessions().is_empty());
        app.disconnect_row(&rows[0].owner);
        for _ in 0..1000 {
            app.drain_responses();
            if !app.consoles[0].connected {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let rows = app.session_rows();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].owner, Owner::Source("shared".into()));
    }

    /// X15 review R4, through real frames: while a console of a source is
    /// in a transaction, the source row's Disconnect is off too (with the
    /// reason on hover) and a click does nothing; once the transaction
    /// ends it disconnects the source.
    #[test]
    fn a_source_with_a_console_in_a_transaction_cannot_be_disconnected_from_the_popup() {
        let mut h = Harness::builder()
            .with_size(egui::vec2(900.0, 500.0))
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let ctx = ui.ctx().clone();
                        let mut a = DBreakApp::new_with(&ctx, "test".into(), true, false);
                        a.sources
                            .push(SourceState::new(memory_source("shared"), false, &ctx));
                        a.bind_console(0, "shared");
                        a.dialogs.connections = Some(ConnPopup {
                            anchor: egui::pos2(880.0, 480.0),
                            opened_at: -10.0,
                            note: None,
                        });
                        a
                    });
                    a.drain_responses();
                    a.connections_popup(ui.ctx());
                },
                None,
            );
        for _ in 0..500 {
            h.run_steps(1);
            let a = h.state().as_ref().expect("built");
            if a.consoles[0].connected && a.sources[0].connected.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        h.state_mut().as_mut().expect("built").consoles[0].in_tx = true;
        h.run_steps(2);
        h.get_by_label("explorer");
        let buttons = h.get_all_by_label("Disconnect").collect::<Vec<_>>();
        assert_eq!(buttons.len(), 2, "console row + explorer row");
        assert!(
            buttons.iter().all(|b| b.accesskit_node().is_disabled()),
            "both off"
        );
        // The explorer row's button (the second): hover says why, a click
        // changes nothing.
        buttons[1].hover();
        // Past egui's tooltip delay.
        h.run_steps(60);
        h.get_by_label_contains("a console is in a transaction (console)");
        h.get_all_by_label("Disconnect")
            .nth(1)
            .expect("row")
            .click();
        h.run_steps(3);
        let a = h.state().as_ref().expect("built");
        assert!(a.sources[0].connected.is_some(), "still connected");
        assert!(!a.log.iter().any(|l| l.text.contains("disconnected")));
        // The transaction ends: the button works again.
        h.state_mut().as_mut().expect("built").consoles[0].in_tx = false;
        h.run_steps(2);
        let buttons = h.get_all_by_label("Disconnect").collect::<Vec<_>>();
        assert!(buttons.iter().all(|b| !b.accesskit_node().is_disabled()));
        buttons[1].click();
        for _ in 0..500 {
            h.run_steps(1);
            if h.state()
                .as_ref()
                .is_some_and(|a| a.sources[0].connected.is_none())
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the source did not disconnect");
    }

    /// A console with an open transaction is never disconnected from here.
    #[test]
    fn a_console_in_a_transaction_keeps_its_connection() {
        let ctx = egui::Context::default();
        let mut app = DBreakApp::new_with(&ctx, "test".into(), true, false);
        app.consoles[0].in_tx = true;
        let uid = app.consoles[0].uid;
        app.consoles[0].connected = true;
        app.disconnect_row(&Owner::Console(uid));
        assert!(
            !app.log.iter().any(|l| l.text.contains("disconnected")),
            "nothing sent"
        );
    }

    /// The status bar through real frames: it counts the open session and
    /// a click on the count opens the popup listing it.
    #[test]
    fn the_status_bar_counts_sessions_and_opens_the_popup() {
        let mut h = Harness::builder()
            .with_size(egui::vec2(1600.0, 900.0))
            // egui_dock's split handle has no accessible name (not ours).
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let mut a = DBreakApp::new_with(ui.ctx(), "test".into(), true, false);
                        assistant_session(&mut a, memory_source("helper"));
                        a
                    });
                    a.shell(ui);
                    a.connections_popup(ui.ctx());
                },
                None,
            );
        h.run_steps(3);
        h.get_by_label_contains("1 connection").click();
        h.run_steps(3);
        assert!(
            h.state()
                .as_ref()
                .is_some_and(|a| a.dialogs.connections.is_some())
        );
        h.get_by_label("assistant (read-only)");
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert!(
            h.state()
                .as_ref()
                .is_some_and(|a| a.dialogs.connections.is_none())
        );
    }

    /// The popup through real egui frames: the row shows, its Disconnect
    /// button closes the session, the list says so.
    #[test]
    fn the_popup_lists_a_session_and_its_disconnect_button_closes_it() {
        let mut h = Harness::builder()
            .with_size(egui::vec2(900.0, 500.0))
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let mut a = DBreakApp::new_with(ui.ctx(), "test".into(), true, false);
                        assistant_session(&mut a, memory_source("helper"));
                        a.dialogs.connections = Some(ConnPopup {
                            anchor: egui::pos2(880.0, 480.0),
                            opened_at: -10.0,
                            note: None,
                        });
                        a
                    });
                    a.connections_popup(ui.ctx());
                },
                None,
            );
        h.run_steps(3);
        h.get_by_label("assistant (read-only)");
        h.get_by_label("connected");
        h.get_by_label("select 1");
        h.get_by_label("Disconnect").click();
        h.run_steps(3);
        h.get_by_label("No open connections");
        let app = h.state().as_ref().expect("built");
        assert!(
            app.log
                .iter()
                .any(|l| l.text.contains("closed the Assistant's read-only session"))
        );
    }

    /// X15 review R14 / R15, through real frames and a real query: while
    /// the Assistant's session runs a slow query, its row stays listed and
    /// Disconnect answers at once with "busy, try again" (no wait on the UI
    /// thread); once the query is done it closes the session.
    #[test]
    fn closing_a_busy_assistant_session_says_try_again_and_keeps_its_row() {
        // A second or two of SQLite work in a test build.
        const SLOW: &str = "with recursive c(x) as (select 1 union all \
                            select x + 1 from c where x < 6000000) select count(*) from c";
        let backend = Arc::new(crate::mcp::backend::DbBackend::new(vec![
            crate::mcp::backend::Source {
                ds: memory_source("helper"),
                password: String::new(),
            },
        ]));
        let db: Arc<dyn crate::mcp::tools::Db> = backend.clone();
        db.query("helper", "select 1", 10).expect("opens");
        let in_app = db.clone();
        let mut h = Harness::builder()
            .with_size(egui::vec2(900.0, 500.0))
            .build_ui_state(
                move |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let mut a = DBreakApp::new_with(ui.ctx(), "test".into(), true, false);
                        a.assistant
                            .ro_dbs
                            .insert("helper".into(), (memory_source("helper"), in_app.clone()));
                        a.dialogs.connections = Some(ConnPopup {
                            anchor: egui::pos2(880.0, 480.0),
                            opened_at: -10.0,
                            note: None,
                        });
                        a
                    });
                    a.connections_popup(ui.ctx());
                    a.toasts.show(ui.ctx());
                },
                None,
            );
        h.run_steps(2);
        h.get_by_label("assistant (read-only)");
        let started = std::time::Instant::now();
        std::thread::scope(|s| {
            let slow = s.spawn(|| db.query("helper", SLOW, 10));
            while !backend.is_busy() {
                assert!(started.elapsed() < Duration::from_secs(10), "never busy");
                std::thread::yield_now();
            }
            h.run_steps(2);
            // R15: still listed while the query holds the sessions.
            h.get_by_label("assistant (read-only)");
            let t = std::time::Instant::now();
            h.get_by_label("Disconnect").click();
            h.run_steps(2);
            assert!(
                t.elapsed() < Duration::from_millis(500),
                "the click never waits"
            );
            assert!(
                backend.is_busy(),
                "the query still runs: {:?}",
                started.elapsed()
            );
            // Said in the popup (and in Output), not in a toast over it.
            h.get_by_label("helper: the Assistant's session is busy with a query, try again");
            let a = h.state().as_ref().unwrap();
            assert!(
                !a.log
                    .iter()
                    .any(|l| l.text.contains("closed the Assistant"))
            );
            slow.join().unwrap().expect("the slow query");
        });
        // The row now shows the long query: the popup settles its new
        // width over a few frames.
        h.run_steps(4);
        h.get_by_label("Disconnect").click();
        h.run_steps(2);
        assert!(db.open_sessions().is_empty());
        let a = h.state().as_ref().unwrap();
        let pop = a.dialogs.connections.as_ref().expect("still open");
        assert_eq!(pop.note, None, "the busy note goes with the next click");
        assert!(a.log.iter().any(|l| {
            l.text
                .contains("helper: closed the Assistant's read-only session")
        }));
    }
}
