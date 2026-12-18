//! X17 (P3): Settings → MCP → HTTP clients: one token per app, scoped to
//! the sources ticked and an Act ceiling. Tokens live in memory only until
//! the window shows them once; `<ws>/mcp-clients.toml` keeps their hashes
//! (`dbreak_config::mcp_clients`).

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use egui::RichText;

use super::*;
use dbreak_config::mcp_clients::{self, McpClients};

/// How long a new token stays on screen.
const FRESH_FOR: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(super) struct ClientsUi {
    name: String,
    /// Ticked source ids; `all` = every source (also future ones).
    all: bool,
    picked: BTreeSet<String>,
    act: Option<wsp::AgentAct>,
    /// The token just made (client name, token, when): shown once, for
    /// `FRESH_FOR` at most.
    fresh: Option<(String, String, Instant)>,
    /// The file as last read, by its modification time (not every frame).
    loaded: Option<(Option<std::time::SystemTime>, McpClients)>,
    error: Option<String>,
    started: bool,
    /// Demo `mcp-clients`: a temp folder instead of the workspace's, kept
    /// in view.
    #[cfg(feature = "demo")]
    pub demo_dir: Option<std::path::PathBuf>,
}

impl DBreakApp {
    pub(super) fn mcp_clients_body(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        mcp_panel::sub_heading(ui, "Clients");
        #[cfg(feature = "demo")]
        if self.mcp.clients.demo_dir.is_some() {
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        let dir = self.ws_dir.clone();
        #[cfg(feature = "demo")]
        let dir = dir.or_else(|| self.mcp.clients.demo_dir.clone());
        let Some(dir) = dir else {
            ui.label(
                RichText::new("No workspace folder in this run: clients cannot be saved.")
                    .size(FS_SMALL)
                    .color(p.text_faint),
            );
            return;
        };
        let small = |t: &str| RichText::new(t).size(FS_SMALL).color(p.text_faint);
        ui.label(small(
            "Give each app its own token: it sees only the sources you tick, and its agent may do at most what you pick. HTTP clients send the token (shown once; the file keeps a hash). stdio clients add --client <name> to dbreak --mcp (a setting, not a lock); without it they see what the sources allow.",
        ));
        let mtime = std::fs::metadata(McpClients::path(&dir))
            .and_then(|m| m.modified())
            .ok();
        let mut clients = match &self.mcp.clients.loaded {
            Some((t, c)) if *t == mtime && mtime.is_some() => c.clone(),
            _ => {
                let c = McpClients::load(&dir);
                self.mcp.clients.loaded = Some((mtime, c.clone()));
                c
            }
        };
        let names: Vec<(String, String)> = self
            .sources
            .iter()
            .filter(|s| s.parent.is_none())
            .map(|s| (s.ds.id.clone(), s.ds.name.clone()))
            .collect();
        let name_of = |id: &str| {
            names
                .iter()
                .find(|(i, _)| i == id)
                .map_or_else(|| format!("{id} (gone)"), |(_, n)| n.clone())
        };
        ui.checkbox(
            &mut self.mcp.settings.require_token,
            "Refuse HTTP requests without a client token",
        );
        if self.mcp.settings.require_token && !clients.clients.iter().any(|c| !c.revoked) {
            ui.label(
                RichText::new("No live client yet: every HTTP request is refused.")
                    .size(FS_SMALL)
                    .color(p.yolk),
            );
        }
        let mut changed = false;
        if !clients.clients.is_empty() {
            ui.add_space(S1);
            egui::Grid::new("mcp-clients")
                .striped(true)
                .num_columns(5)
                .spacing(egui::vec2(S3, S1))
                .show(ui, |ui| {
                    for h in ["Client", "Sources", "Agents may", "Created", ""] {
                        ui.label(RichText::new(h).size(FS_SMALL).color(p.text_dim));
                    }
                    ui.end_row();
                    let mut remove = None;
                    for (i, c) in clients.clients.iter_mut().enumerate() {
                        let name = if c.revoked {
                            RichText::new(format!("{} (revoked)", c.name)).color(p.text_faint)
                        } else {
                            RichText::new(&c.name)
                        };
                        ui.label(name);
                        ui.label(match &c.sources {
                            None => "all".to_owned(),
                            Some(l) => dbreak_core::text::clip(
                                &l.iter()
                                    .map(|id| name_of(id))
                                    .collect::<Vec<_>>()
                                    .join(", "),
                                40,
                            ),
                        });
                        ui.label(c.act.map_or("the sources' own", |a| a.label()));
                        ui.label(
                            RichText::new(c.created.get(..10).unwrap_or(&c.created))
                                .size(FS_SMALL)
                                .color(p.text_dim),
                        );
                        ui.horizontal(|ui| {
                            if !c.revoked && ui.small_button("Revoke").clicked() {
                                c.revoked = true;
                                changed = true;
                            }
                            if c.revoked && ui.small_button("Delete").clicked() {
                                remove = Some(i);
                            }
                        });
                        ui.end_row();
                    }
                    if let Some(i) = remove {
                        clients.clients.remove(i);
                        changed = true;
                    }
                });
        }
        ui.add_space(S2);
        let had_live = clients.clients.iter().any(|c| !c.revoked);
        let form = &mut self.mcp.clients;
        if !form.started {
            form.all = true;
            form.started = true;
        }
        let mut create = false;
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut form.name)
                    .hint_text(w::hint("client name, e.g. Cursor"))
                    .desired_width(180.0),
            );
            ui.checkbox(&mut form.all, "all sources");
            egui::ComboBox::from_id_salt("mcp-client-act")
                .selected_text(
                    form.act
                        .map_or("agents may: the sources' own", |a| a.label()),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut form.act, None, "the sources' own");
                    for a in wsp::AgentAct::ALL {
                        ui.selectable_value(&mut form.act, Some(a), a.label());
                    }
                });
            let taken = clients.name_taken(&form.name);
            let ok =
                !form.name.trim().is_empty() && !taken && (form.all || !form.picked.is_empty());
            create = ui
                .add_enabled(ok, egui::Button::new("New client token"))
                .on_disabled_hover_text(if taken {
                    "a live client already has this name"
                } else {
                    "name the client and pick its sources"
                })
                .clicked();
        });
        if !form.all {
            ui.horizontal_wrapped(|ui| {
                for (id, n) in &names {
                    let mut on = form.picked.contains(id);
                    if ui.checkbox(&mut on, n).changed() {
                        if on {
                            form.picked.insert(id.clone());
                        } else {
                            form.picked.remove(id);
                        }
                    }
                }
            });
        }
        if create {
            let sources = (!form.all).then(|| form.picked.iter().cloned().collect());
            let name = form.name.trim().to_owned();
            match clients.add(&name, sources, form.act) {
                Ok(token) => {
                    form.fresh = Some((name, token, Instant::now()));
                    form.name.clear();
                    form.picked.clear();
                    form.error = None;
                    changed = true;
                }
                Err(e) => form.error = Some(e.to_string()),
            }
        }
        if changed {
            if let Err(e) = clients.save(&dir) {
                self.mcp.clients.error = Some(format!("save {}: {e}", mcp_clients::FILE));
            }
            self.mcp.clients.loaded = None;
            // The first client turns on "refuse requests without a token":
            // from then on, scoping is not something a client can skip.
            if !had_live && clients.clients.iter().any(|c| !c.revoked) {
                self.mcp.settings.require_token = true;
            }
        }
        if let Some(e) = &self.mcp.clients.error {
            ui.label(RichText::new(e).size(FS_SMALL).color(p.danger));
        }
        self.fresh_token(ui);
    }

    /// The token just made, with the client command to paste.
    fn fresh_token(&mut self, ui: &mut egui::Ui) {
        let Some((name, token, at)) = self.mcp.clients.fresh.clone() else {
            return;
        };
        if at.elapsed() >= FRESH_FOR {
            self.mcp.clients.fresh = None;
            return;
        }
        ui.ctx().request_repaint_after(FRESH_FOR - at.elapsed());
        let p = pal(ui);
        let url = self
            .mcp
            .http
            .as_ref()
            .map(|h| h.url())
            .unwrap_or_else(|| format!("http://127.0.0.1:{}/mcp", self.mcp.settings.port));
        let cmd = format!(
            "claude mcp add --transport http dbreak {url} --header \"Authorization: Bearer {token}\""
        );
        let mut copy = None;
        let mut done = false;
        ui.add_space(S2);
        egui::Frame::new()
            .fill(p.bg)
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(S2 as i8, S2 as i8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(format!(
                        "Token for {name}: shown once (for 5 minutes), DBreak keeps only its hash."
                    ))
                    .size(FS_SMALL)
                    .color(p.yolk),
                );
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&token).monospace().size(FS_SMALL));
                    if w::icon_button(ui, icon::COPY, "copy the token").clicked() {
                        copy = Some(token.clone());
                    }
                });
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(RichText::new(&cmd).monospace().size(FS_SMALL)).wrap());
                    if w::icon_button(ui, icon::COPY, "copy the command").clicked() {
                        copy = Some(cmd.clone());
                    }
                });
                if ui.small_button("Done (forget the token)").clicked() {
                    done = true;
                }
            });
        if let Some(t) = copy {
            ui.ctx().copy_text(t);
            self.notify(ToastKind::Success, "copied");
        }
        if done {
            self.mcp.clients.fresh = None;
        }
    }
}

#[cfg(feature = "demo")]
impl DBreakApp {
    /// Demo `mcp-clients`: three clients in a temp folder (one revoked) and
    /// the token of the newest one on screen. The token is random and lives
    /// only in that folder's run; nothing touches the workspace.
    pub(super) fn mcp_clients_demo(&mut self) {
        let dir = std::env::temp_dir().join(format!("dbreak-demo-clients-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = McpClients::default();
        let mut add = |name: &str, sources: Option<Vec<String>>, act| c.add(name, sources, act);
        // Cursor gets the first real source of this run (by id) and one
        // that no longer exists.
        let first: Vec<String> = self
            .sources
            .iter()
            .filter(|s| s.parent.is_none())
            .take(1)
            .map(|s| s.ds.id.clone())
            .chain(["ds-removed".to_owned()])
            .collect();
        let tokens = [
            add("Claude Desktop", None, Some(wsp::AgentAct::Read)),
            add("old laptop", None, None),
            add("Cursor", Some(first), None),
        ];
        c.clients[1].revoked = true;
        if let Err(e) = c.save(&dir) {
            self.log(format!("demo clients: {e}"), true);
        }
        if let Ok(t) = &tokens[2] {
            self.mcp.clients.fresh = Some(("Cursor".into(), t.clone(), Instant::now()));
        }
        self.mcp.settings.require_token = true;
        self.mcp.clients.demo_dir = Some(dir);
    }
}
