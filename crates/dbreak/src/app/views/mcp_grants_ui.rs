//! X17 (P4): session grants in Settings → MCP: "let agents propose DML on
//! prod for 30 minutes", then it lapses by itself. The file is
//! `<ws>/mcp-grants.toml` (`dbreak_config::mcp_grants`), read by every MCP
//! server of the workspace; the app makes, ends and prunes grants and writes
//! each step to the audit log.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use egui::RichText;

use super::*;
use crate::mcp::audit::{Caller, Entry};
use dbreak_config::mcp_grants::{self, McpGrant, McpGrants};

/// How often the app looks for grants that ran out (audit line, file tidy).
const PRUNE_EVERY: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct GrantsUi {
    /// The file as last read, by its modification time and size.
    loaded: Option<(Option<(SystemTime, u64)>, McpGrants)>,
    pruned_at: Option<Instant>,
    /// The grants this window made or has already
    /// written an audit line for; any other live grant in the file was
    /// written by something else and gets a line of its own (review).
    known: HashSet<McpGrant>,
    /// Demo `mcp-grant`: a temp folder instead of the workspace's.
    #[cfg(feature = "demo")]
    pub demo_dir: Option<PathBuf>,
}

/// What the "Allow more" menu or "End" asked for.
pub(super) enum GrantAct {
    Grant {
        id: String,
        act: wsp::AgentAct,
        minutes: u32,
    },
    End {
        id: String,
    },
}

impl DBreakApp {
    /// Where the grants file lives: the workspace folder (a demo run uses
    /// its own temp folder; other runs without a folder have no grants).
    pub(super) fn grants_dir(&self) -> Option<PathBuf> {
        let dir = self.ws_dir.clone();
        #[cfg(feature = "demo")]
        let dir = dir.or_else(|| self.mcp.grants.demo_dir.clone());
        dir
    }

    /// The grants as they are on disk (read again when the file changes).
    pub(super) fn mcp_grants(&mut self) -> McpGrants {
        let Some(dir) = self.grants_dir() else {
            return McpGrants::default();
        };
        let stamp = std::fs::metadata(McpGrants::path(&dir))
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        match &self.mcp.grants.loaded {
            Some((s, g)) if *s == stamp => g.clone(),
            _ => {
                let g = if stamp.is_some() {
                    McpGrants::load(&dir)
                } else {
                    McpGrants::default()
                };
                self.mcp.grants.loaded = Some((stamp, g.clone()));
                g
            }
        }
    }

    /// The menu of what a source's grant may be: only acts above what
    /// agents may do there now, never on a source hidden from them.
    pub(super) fn grant_menu(
        ui: &mut egui::Ui,
        id: &str,
        see: wsp::AgentSee,
        base: wsp::AgentAct,
        out: &mut Option<GrantAct>,
    ) {
        let more: Vec<wsp::AgentAct> = wsp::AgentAct::ALL
            .into_iter()
            .filter(|a| *a > base)
            .collect();
        if see == wsp::AgentSee::Hidden || more.is_empty() {
            return;
        }
        ui.menu_button(icon::TIMER, |ui| {
            ui.label(
                RichText::new("Allow more for a while")
                    .size(FS_SMALL)
                    .color(pal(ui).text_dim),
            );
            for act in more {
                for minutes in mcp_grants::MINUTES {
                    if ui
                        .button(format!("{} for {minutes} min", act.label()))
                        .clicked()
                    {
                        *out = Some(GrantAct::Grant {
                            id: id.to_owned(),
                            act,
                            minutes,
                        });
                        ui.close();
                    }
                }
            }
        })
        .response
        .on_hover_text(
            "Allow more for a while: agents may do more on this source until the time runs out. They still only propose, and Apply still checks the access mode.",
        );
    }

    pub(super) fn grant_apply(&mut self, a: GrantAct) {
        let Some(dir) = self.grants_dir() else {
            self.notify(
                ToastKind::Error,
                "no workspace folder in this run: grants cannot be saved",
            );
            return;
        };
        let now = mcp_grants::now();
        let mut grants = McpGrants::load(&dir);
        grants.prune(now);
        let (id, tool, note) = match a {
            GrantAct::Grant { id, act, minutes } => {
                let g = grants.grant(&id, act, minutes, now);
                self.mcp.grants.known.insert(g.clone());
                let note = format!(
                    "agents may {} until {} ({minutes} min)",
                    act.label(),
                    g.until_label()
                );
                (id, "grant", note)
            }
            GrantAct::End { id } => match grants.revoke(&id, now) {
                Some(g) => (
                    id,
                    "grant_end",
                    format!(
                        "ended by hand (was {} until {})",
                        g.act.label(),
                        g.until_label()
                    ),
                ),
                None => return,
            },
        };
        if let Err(e) = grants.save(&dir) {
            self.notify(ToastKind::Error, format!("could not save the grant: {e}"));
            return;
        }
        self.mcp.grants.loaded = None;
        let name = self
            .src_index(&id)
            .map_or_else(|| id.clone(), |i| self.sources[i].ds.name.clone());
        self.grant_audit(tool, &name, &note);
        self.log(format!("MCP: {name}: {note}"), false);
        self.notify(ToastKind::Info, format!("{name}: {note}"));
    }

    /// One audit line for a grant step (outcome ok, the note as reason).
    fn grant_audit(&self, tool: &str, source: &str, note: &str) {
        if let Some(log) = &self.mcp.audit {
            let mut e = Entry::now(&Caller::via("app"), tool);
            e.source = Some(source.to_owned());
            e.reason = Some(note.to_owned());
            log.record(&e);
        }
    }

    /// Every few seconds: drop grants that ran out (one audit line each)
    /// and ask for a frame when the next one ends, so the panel updates.
    pub(super) fn mcp_prune_grants(&mut self) {
        if self
            .mcp
            .grants
            .pruned_at
            .is_some_and(|t| t.elapsed() < PRUNE_EVERY)
        {
            return;
        }
        self.mcp.grants.pruned_at = Some(Instant::now());
        let Some(dir) = self.grants_dir() else {
            return;
        };
        let mut grants = self.mcp_grants();
        if grants.grants.is_empty() {
            return;
        }
        let now = mcp_grants::now();
        // A live grant this window did not make (another process, a hand
        // edit, a grant left from an earlier run): say so in the audit log.
        let found: Vec<McpGrant> = grants
            .grants
            .iter()
            .filter(|g| g.live(now))
            .filter(|g| !self.mcp.grants.known.contains(*g))
            .cloned()
            .collect();
        for g in found {
            self.mcp.grants.known.insert(g.clone());
            let name = self
                .src_index(&g.source)
                .map_or_else(|| g.source.clone(), |i| self.sources[i].ds.name.clone());
            let note = format!(
                "found in mcp-grants.toml, not made in this window: agents may {} until {}",
                g.act.label(),
                g.until_label()
            );
            self.grant_audit("grant", &name, &note);
            self.log(format!("MCP: {name}: session grant {note}"), true);
        }
        let gone = grants.prune(now);
        if !gone.is_empty() {
            if let Err(e) = grants.save(&dir) {
                self.log(format!("MCP: could not tidy the grants file: {e}"), true);
            }
            self.mcp.grants.loaded = None;
            for g in &gone {
                let name = self
                    .src_index(&g.source)
                    .map_or_else(|| g.source.clone(), |i| self.sources[i].ds.name.clone());
                let note = format!("ran out at {} (was {})", g.until_label(), g.act.label());
                self.grant_audit("grant_end", &name, &note);
                self.log(format!("MCP: {name}: session grant {note}"), false);
            }
        }
        if let Some(next) = grants.grants.iter().map(|g: &McpGrant| g.until).min() {
            let secs = u64::try_from((next - now).max(1)).unwrap_or(1);
            self.ctx
                .request_repaint_after(Duration::from_secs(secs).min(PRUNE_EVERY));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn app_in(tag: &str) -> (DBreakApp, PathBuf) {
        let ctx = egui::Context::default();
        let mut app = DBreakApp::new_with(&ctx, "test".into(), true, false);
        let dir =
            std::env::temp_dir().join(format!("dbreak-grants-ui-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        app.ws_dir = Some(dir.clone());
        let log = Arc::new(crate::mcp::audit::AuditLog::new(&dir));
        log.set_enabled(true);
        app.mcp.audit = Some(log);
        let mut ds = DataSource {
            id: "p1".into(),
            name: "prod-db".into(),
            kind: wsp::Kind::Sqlite,
            path: ":memory:".into(),
            group: Group::Prod,
            ..Default::default()
        };
        ds.set_access(wsp::AccessMode::ReadOnly);
        app.sources.push(SourceState::new(ds, false, &ctx));
        (app, dir)
    }

    /// X17 (P4): a grant from the panel lands in the file and the audit
    /// log; End removes it with its own line; a lapsed one is pruned with
    /// a line too.
    #[test]
    fn grants_are_saved_ended_pruned_and_audited() {
        let (mut app, dir) = app_in("rt");
        app.grant_apply(GrantAct::Grant {
            id: "p1".into(),
            act: wsp::AgentAct::ProposeDml,
            minutes: 30,
        });
        let g = app.mcp_grants();
        let live = g.active("p1", mcp_grants::now()).expect("granted");
        assert_eq!(live.act, wsp::AgentAct::ProposeDml);
        app.grant_apply(GrantAct::End { id: "p1".into() });
        assert!(app.mcp_grants().active("p1", mcp_grants::now()).is_none());
        // A grant that already ran out is pruned on the next tick.
        let mut g = McpGrants::default();
        let mut old = g.grant(
            "p1",
            wsp::AgentAct::ProposeDdl,
            15,
            mcp_grants::now() - 3600,
        );
        old.until = mcp_grants::now() - 5;
        g.grants = vec![old];
        g.save(&dir).unwrap();
        app.mcp.grants.pruned_at = None;
        app.mcp_prune_grants();
        assert!(McpGrants::load(&dir).grants.is_empty());
        // A grant written by something else gets its own audit line, once.
        let mut g = McpGrants::default();
        g.grant("p1", wsp::AgentAct::ProposeDdl, 15, mcp_grants::now());
        g.save(&dir).unwrap();
        for _ in 0..2 {
            app.mcp.grants.pruned_at = None;
            app.mcp.grants.loaded = None;
            app.mcp_prune_grants();
        }
        let audit = std::fs::read_to_string(dir.join("mcp-audit.jsonl")).unwrap();
        let tools: Vec<String> = audit
            .lines()
            .map(|l| serde_json::from_str::<Entry>(l).unwrap())
            .map(|e| format!("{} {}", e.tool, e.source.unwrap_or_default()))
            .collect();
        assert_eq!(
            tools,
            [
                "grant prod-db",
                "grant_end prod-db",
                "grant_end prod-db",
                "grant prod-db"
            ]
        );
        assert!(audit.contains("ran out at"), "{audit}");
        assert!(audit.contains("not made in this window"), "{audit}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// X17 (P5): with the console's source hidden from agents, nothing is
    /// sent: no chat turn, no ⌘I prompt; listed again, the gate opens.
    #[test]
    fn ai_off_sources_send_nothing() {
        let (mut app, dir) = app_in("off");
        app.consoles[0].source = "p1".into();
        app.sources[0].ds.ai.see = Some(wsp::AgentSee::Hidden);
        assert!(app.ai_off_here().is_some());
        assert!(!app.ai_send_as("explain this".into(), None));
        assert!(app.assistant.messages.is_empty() && app.assistant.job.is_none());
        let ctx = app.ctx.clone();
        app.consoles[0].editor = "select 1".into();
        app.inline_open(&ctx, crate::editing::Sel::caret(3));
        assert!(app.inline.is_none(), "no ⌘I prompt");
        app.sources[0].ds.ai.see = Some(wsp::AgentSee::Listed);
        assert!(app.ai_off_here().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
