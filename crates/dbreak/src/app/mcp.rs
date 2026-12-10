//! V6: the in-app MCP server (Streamable HTTP on 127.0.0.1, off by default)
//! and the Settings → MCP section with setup snippets for Claude Code /
//! Claude Desktop. The headless stdio server is `dbreak --mcp`.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};

use egui::RichText;

use super::*;
use crate::mcp;

/// Saved in `settings.json`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct McpSettings {
    /// Serve over HTTP while the app runs.
    pub http: bool,
    pub port: u16,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            http: false,
            port: mcp::DEFAULT_PORT,
        }
    }
}

pub(super) struct McpState {
    pub settings: McpSettings,
    pub http: Option<mcp::server::HttpServer>,
    pub error: Option<String>,
    pub log_tx: Sender<String>,
    pub log_rx: Receiver<String>,
    pub calls: usize,
    /// X6b: sources whose password was not in memory when the server
    /// started (it never reads the keychain); a connect restarts it.
    pub missing_pw: HashSet<String>,
    /// Review #2: the source settings the running server was started with;
    /// a change (AI privacy, access mode, a new source) restarts it so the
    /// server never answers with an old policy.
    pub served: Vec<DataSource>,
    /// X15 (A3, A4): the running server's sessions (swept on a timer,
    /// listed in the connections popup).
    pub db: Option<Arc<dyn mcp::tools::Db>>,
    /// X15 (A3): when idle sessions were last looked for.
    pub swept_at: std::time::Instant,
}

/// X15 (A3): how often the app closes idle Assistant / MCP sessions.
pub(super) const SWEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

impl McpState {
    pub fn new(settings: McpSettings) -> Self {
        let (log_tx, log_rx) = std::sync::mpsc::channel();
        Self {
            settings,
            http: None,
            error: None,
            log_tx,
            log_rx,
            calls: 0,
            missing_pw: Default::default(),
            served: Vec::new(),
            db: None,
            swept_at: std::time::Instant::now(),
        }
    }
}

impl DBreakApp {
    /// X15 (A3): the Assistant's read-only sessions and the in-app MCP
    /// server's close when idle (10 min) on a 30 s timer instead of at
    /// their next request. Asks for a frame only while one is open.
    pub(super) fn sweep_idle_sessions(&mut self) {
        let dbs: Vec<Arc<dyn mcp::tools::Db>> = self
            .assistant
            .ro_dbs
            .values()
            .map(|(_, db)| db.clone())
            .chain(self.mcp.db.clone())
            .collect();
        if !dbs.iter().any(|db| !db.open_sessions().is_empty()) {
            return;
        }
        let since = self.mcp.swept_at.elapsed();
        if since >= SWEEP_EVERY {
            self.mcp.swept_at = std::time::Instant::now();
            let closed: usize = dbs.iter().map(|db| db.close_idle()).sum();
            if closed > 0 {
                self.log(
                    format!("closed {closed} idle Assistant / MCP session(s)"),
                    false,
                );
            }
        }
        self.ctx
            .request_repaint_after(SWEEP_EVERY.saturating_sub(self.mcp.swept_at.elapsed()));
    }

    /// Start / stop the HTTP server to match the setting; move MCP log
    /// lines into the Output panel. Every frame.
    pub(super) fn tick_mcp(&mut self) {
        while let Ok(line) = self.mcp.log_rx.try_recv() {
            self.mcp.calls += 1;
            let err = line.contains("refused") || line.contains(" · error");
            self.log(line, err);
        }
        if self.mcp.http.is_some()
            && !self
                .sources
                .iter()
                .map(|s| &s.ds)
                .eq(self.mcp.served.iter())
        {
            self.log(
                "mcp: data sources changed, restarting the HTTP server",
                false,
            );
            self.restart_mcp();
        }
        // Demo and screenshot runs never listen on a port.
        let want = self.mcp.settings.http && self.demo.is_none() && self.screenshot_path.is_none();
        match (want, self.mcp.http.is_some()) {
            (true, false) if self.mcp.error.is_none() => self.start_mcp(),
            (false, true) => {
                if let Some(mut h) = self.mcp.http.take() {
                    h.stop();
                }
                self.mcp.db = None;
                self.log("mcp: HTTP server stopped", false);
            }
            _ => {}
        }
    }

    fn start_mcp(&mut self) {
        let mut sources = Vec::new();
        self.mcp.missing_pw.clear();
        self.mcp.served = self.sources.iter().map(|s| s.ds.clone()).collect();
        for s in &self.sources {
            // X6b: memory only — the server may start with the app, and the
            // keychain is never read at start. Sources connected later make
            // it restart with their password (`mcp_source_connected`).
            // X12: a database of a server source uses the server's password.
            let password = self.secrets.peek(s.secret_id());
            if password.is_none() && s.ds.kind.networked() {
                self.mcp.missing_pw.insert(s.ds.id.clone());
            }
            sources.push(mcp::backend::Source {
                ds: s.ds.clone(),
                password: password.unwrap_or_default(),
            });
        }
        let db: Arc<dyn mcp::tools::Db> =
            Arc::new(mcp::backend::DbBackend::new(sources).with_proposals(self.proposals.clone()));
        self.mcp.db = Some(db.clone());
        let tx = self.mcp.log_tx.clone();
        let ctx = self.ctx.clone();
        let log: mcp::server::LogFn = Arc::new(move |l| {
            // The app polls this log; after it quits there is no one to tell.
            let _ = tx.send(l);
            ctx.request_repaint();
        });
        match mcp::server::HttpServer::start(db, self.mcp.settings.port, log) {
            Ok(h) => {
                self.log(
                    format!(
                        "mcp: serving {} sources read-only at {}",
                        self.sources.len(),
                        h.url()
                    ),
                    false,
                );
                self.mcp.http = Some(h);
            }
            Err(e) => {
                self.log(format!("mcp: cannot listen: {e}"), true);
                self.mcp.error = Some(e.to_string());
                self.mcp.db = None;
            }
        }
    }

    /// X6b: a source connected; if the running server lacked its password,
    /// restart it so it can use it.
    pub(super) fn mcp_source_connected(&mut self, id: &str) {
        let owner = self
            .src_index(id)
            .map(|i| self.sources[i].secret_id().to_owned())
            .unwrap_or_else(|| id.to_owned());
        if self.mcp.http.is_some()
            && self.mcp.missing_pw.contains(id)
            && self.secrets.peek(&owner).is_some()
        {
            self.restart_mcp();
        }
    }

    /// Restart after the sources changed (new passwords / sources).
    fn restart_mcp(&mut self) {
        if let Some(mut h) = self.mcp.http.take() {
            h.stop();
        }
        self.mcp.db = None;
        self.mcp.error = None;
    }

    pub(super) fn mcp_settings(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let small = |t: &str| RichText::new(t).size(FS_SMALL).color(p.text_faint);
        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut self.mcp.settings.http, "HTTP server on 127.0.0.1:")
                .changed()
            {
                self.mcp.error = None;
            }
            let mut port = self.mcp.settings.port.to_string();
            let r = ui.add(egui::TextEdit::singleline(&mut port).desired_width(52.0));
            if r.changed()
                && let Ok(n) = port.parse::<u16>()
            {
                self.mcp.settings.port = n;
            }
            if r.lost_focus()
                && self
                    .mcp
                    .http
                    .as_ref()
                    .is_some_and(|h| h.port != self.mcp.settings.port)
            {
                self.restart_mcp();
            }
        });
        let status = match (&self.mcp.http, &self.mcp.error) {
            (Some(h), _) => format!(
                "{}  running at {} · {} calls",
                icon::PLUGS_CONNECTED,
                h.url(),
                self.mcp.calls
            ),
            (None, Some(e)) => format!("{}  {e}", icon::WARNING_CIRCLE),
            (None, None) => "off: only loopback, browser origins refused".into(),
        };
        ui.label(small(&status));
        if self.mcp.http.is_some()
            && ui
                .add(egui::Button::new(small("restart (pick up new sources)")).frame(false))
                .clicked()
        {
            self.restart_mcp();
        }
        ui.add_space(S1);
        ui.label(small(
            "Read-only tools: list_sources, list_tables, describe_table, run_query, explain, get_erd; resource schema://<source>. Every call shows in Output.",
        ));
        let exe = if self.demo.is_some() || self.screenshot_path.is_some() {
            "dbreak".to_owned()
        } else {
            std::env::current_exe()
                .ok()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "dbreak".into())
        };
        let url = self.mcp.http.as_ref().map(|h| h.url());
        let mut copied = None;
        for (label, text) in mcp::setup_snippets(&exe, &self.ws_name, url.as_deref()) {
            ui.add_space(S1);
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).size(FS_SMALL).color(p.text_dim));
                if w::icon_button(ui, icon::COPY, "copy").clicked() {
                    copied = Some(text.clone());
                }
            });
            egui::Frame::new()
                .fill(p.bg)
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(RichText::new(&text).monospace().size(FS_SMALL)).wrap(),
                    );
                });
        }
        if let Some(t) = copied {
            ui.ctx().copy_text(t);
            self.notify(ToastKind::Success, "copied");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// X15 (A3): an idle Assistant session closes on the app's timer, with
    /// no request to the source.
    #[test]
    fn the_frame_timer_closes_idle_assistant_sessions() {
        let ctx = egui::Context::default();
        let mut app = DBreakApp::new_with(&ctx, "test".into(), true, false);
        let ds = DataSource {
            id: "mem".into(),
            name: "mem".into(),
            kind: wsp::Kind::Sqlite,
            path: ":memory:".into(),
            ..Default::default()
        };
        let backend = mcp::backend::DbBackend::new(vec![mcp::backend::Source {
            ds: ds.clone(),
            password: String::new(),
        }])
        .with_idle(Duration::from_millis(1));
        let db: Arc<dyn mcp::tools::Db> = Arc::new(backend);
        db.query("mem", "select 1", 10).expect("opens");
        app.assistant.ro_dbs.insert("mem".into(), (ds, db.clone()));
        std::thread::sleep(Duration::from_millis(5));
        // Not yet time for a round: nothing closes.
        app.mcp.swept_at = std::time::Instant::now();
        app.sweep_idle_sessions();
        assert_eq!(db.open_sessions().len(), 1);
        // A round is due.
        app.mcp.swept_at = std::time::Instant::now()
            .checked_sub(SWEEP_EVERY)
            .expect("clock");
        app.sweep_idle_sessions();
        assert!(db.open_sessions().is_empty());
        assert!(app.log.iter().any(|l| l.text.contains("closed 1 idle")));
    }
}
