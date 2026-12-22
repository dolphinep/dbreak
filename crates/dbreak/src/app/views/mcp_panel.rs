//! X17 (P1): Settings → MCP, "What the agent can see" and the audit viewer.
//!
//! The table says, per data source, what an MCP client (or the Assistant)
//! gets: is it listed, what of its data (the AI privacy setting) and what it
//! may do (the access mode: read, or propose changes the owner applies).
//! "Preview as agent" calls the real tools on a throwaway backend (no audit
//! line, passwords from memory only) so the answer is the one an agent gets.
//! The audit viewer reads `<ws>/mcp-audit.jsonl` (`mcp::audit`).

use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::SystemTime;

use egui::RichText;
use serde_json::{Map, Value, json};

use super::*;
use crate::mcp;
use crate::mcp::audit::{Caller, Entry, Outcome};

/// Entries the viewer reads from the end of the file.
const SHOWN: usize = 200;
/// The statement the preview runs: no table, no data, just whether rows
/// would reach the agent.
pub(super) const PREVIEW_SQL: &str = "select 1 as one";

#[derive(Default)]
pub(super) struct Panel {
    preview: Option<Preview>,
    /// The audit entries read last, keyed by the file's mtime.
    cache: Option<(Option<SystemTime>, Vec<Entry>)>,
    /// Filters; empty = all.
    f_source: String,
    f_via: String,
    /// Demo `mcp-audit`: keep the audit log in view.
    #[cfg(feature = "demo")]
    scroll_audit: bool,
    /// Demo: the scripted calls are done.
    #[cfg(feature = "demo")]
    demo_done: Option<Receiver<()>>,
}

struct Preview {
    source: String,
    rx: Option<Receiver<Vec<PreviewLine>>>,
    lines: Vec<PreviewLine>,
}

/// One tool call of the preview, as the agent would get it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PreviewLine {
    pub tool: &'static str,
    pub outcome: Outcome,
    /// The tool's summary, or the refusal / error.
    pub text: String,
    pub withheld: bool,
}

/// The preview's calls on `source` through `db`, with the real tool layer.
pub(super) fn preview_calls(db: &dyn mcp::tools::Db, source: &str) -> Vec<PreviewLine> {
    let caller = Caller::via("preview");
    let obj = |v: Value| -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => Map::new(),
        }
    };
    let calls: [(&'static str, Map<String, Value>); 3] = [
        ("list_sources", Map::new()),
        ("list_tables", obj(json!({ "source": source }))),
        (
            "run_query",
            obj(json!({ "source": source, "sql": PREVIEW_SQL })),
        ),
    ];
    calls
        .into_iter()
        .map(
            |(tool, args)| match mcp::tools::call_by(db, tool, &args, &caller) {
                Ok(out) => {
                    let text = if tool == "list_sources" {
                        listed_line(&out.text, source)
                    } else {
                        out.summary
                    };
                    PreviewLine {
                        tool,
                        outcome: Outcome::Ok,
                        text,
                        withheld: out.withheld,
                    }
                }
                Err(e) => PreviewLine {
                    tool,
                    outcome: Outcome::of_error(&e.to_string()),
                    text: e.to_string(),
                    withheld: false,
                },
            },
        )
        .collect()
}

/// `list_sources`: this source's own entry, one line.
fn listed_line(text: &str, source: &str) -> String {
    let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let list = v
        .as_array()
        .or_else(|| v.get("sources").and_then(Value::as_array));
    let entry = list.and_then(|l| {
        l.iter()
            .find(|s| s.get("name").and_then(Value::as_str) == Some(source))
    });
    let Some(e) = entry else {
        return "not listed".into();
    };
    let field = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("?").to_owned();
    let mut parts = vec![
        "listed".to_owned(),
        format!("access {}", field("access")),
        format!("privacy {}", field("ai_privacy")),
    ];
    if let Some(n) = e.get("databases").and_then(Value::as_array) {
        parts.push(format!("{} databases", n.len()));
    }
    parts.join(" · ")
}

impl DBreakApp {
    /// The panel under the MCP server settings.
    pub(super) fn mcp_panel(&mut self, ui: &mut egui::Ui) {
        self.mcp_poll_preview();
        ui.add_space(S3);
        sub_heading(ui, "What the agent can see");
        let p = pal(ui);
        ui.label(
            RichText::new(
                "The same rules for every MCP client and the Assistant. Change them in each source's settings (Agents see, AI privacy, Agents may; the access mode caps what agents may do).",
            )
            .size(FS_SMALL)
            .color(p.text_faint),
        );
        ui.add_space(S1);
        let mut preview = None;
        // X17 (P4): live session grants, read before the rows borrow self.
        let grants = self.mcp_grants();
        let now = dbreak_config::mcp_grants::now();
        let mut grant_act = None;
        egui::Grid::new("mcp-see")
            .striped(true)
            .num_columns(6)
            .spacing(egui::vec2(S3, S1))
            .show(ui, |ui| {
                for h in ["Source", "Group", "Agents see", "Data", "Agents may", ""] {
                    ui.label(RichText::new(h).size(FS_SMALL).color(p.text_dim));
                }
                ui.end_row();
                for s in self.sources.iter().filter(|s| s.parent.is_none()) {
                    let ds = &s.ds;
                    // X17 (P4): the engine as its short badge, so the grant
                    // controls fit beside Preview.
                    ui.label(format!("{}  ·  {}", ds.name, ds.kind.short()))
                        .on_hover_text(ds.kind.label());
                    ui.label(ds.group.label());
                    let see = ds.agent_see();
                    let listed = match (see, &ds.databases, ds.server_level()) {
                        (wsp::AgentSee::Listed, Some(l), true) => {
                            format!("listed · {} databases", l.len())
                        }
                        (wsp::AgentSee::Listed, None, true) => "listed · all databases".into(),
                        (see, _, _) => see.label().to_owned(),
                    };
                    let see_color = match see {
                        wsp::AgentSee::Listed => p.text,
                        wsp::AgentSee::OnRequest => p.text_dim,
                        wsp::AgentSee::Hidden => p.text_faint,
                    };
                    ui.label(RichText::new(listed).color(see_color));
                    let privacy = ds.ai_privacy();
                    let data_color = match privacy {
                        wsp::AiPrivacy::SchemaAndSamples => p.yolk,
                        wsp::AiPrivacy::SchemaOnly => p.text,
                        wsp::AiPrivacy::Nothing => p.text_faint,
                    };
                    ui.label(RichText::new(privacy.label()).color(data_color));
                    let act = ds.agent_act();
                    let granted = grants
                        .active(&ds.id, now)
                        .filter(|g| g.act > act && see != wsp::AgentSee::Hidden);
                    if let Some(g) = granted {
                        ui.label(
                            RichText::new(format!(
                                "{} · until {}",
                                g.act.label().trim_start_matches("read + "),
                                g.until_label()
                            ))
                            .color(p.yolk),
                        )
                        .on_hover_text(format!(
                            "session grant: agents may {} until {}, then {} again (ends by itself). Apply still checks the {} access mode.",
                            g.act.label(),
                            g.until_label(),
                            act.label(),
                            ds.access().label()
                        ));
                    } else {
                        let r = ui.label(act.label());
                        if act < ds.agent_act_setting() {
                            r.on_hover_text(format!(
                                "agent setting {}, capped by the {} access mode",
                                ds.agent_act_setting().label(),
                                ds.access().label()
                            ));
                        }
                    }
                    let busy = self
                        .mcp
                        .panel
                        .preview
                        .as_ref()
                        .is_some_and(|pv| pv.source == ds.name && pv.rx.is_some());
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!busy, egui::Button::new("Preview as agent").small())
                            .clicked()
                        {
                            preview = Some(ds.id.clone());
                        }
                        if granted.is_some() {
                            if ui
                                .small_button(icon::X)
                                .on_hover_text("End the grant: back to what the source settings allow, now")
                                .clicked()
                            {
                                grant_act = Some(mcp_grants_ui::GrantAct::End {
                                    id: ds.id.clone(),
                                });
                            }
                        } else {
                            Self::grant_menu(ui, &ds.id, see, act, &mut grant_act);
                        }
                    });
                    ui.end_row();
                }
            });
        if let Some(id) = preview {
            self.mcp_start_preview(&id);
        }
        if let Some(a) = grant_act {
            self.grant_apply(a);
        }
        self.preview_body(ui);
        ui.add_space(S3);
        self.mcp_clients_body(ui);
        ui.add_space(S3);
        self.audit_body(ui);
    }

    fn mcp_start_preview(&mut self, id: &str) {
        let Some(i) = self.src_index(id) else { return };
        let s = &self.sources[i];
        // Memory only, like the server: the keychain is never read here.
        let password = self.secrets.peek(s.secret_id()).unwrap_or_default();
        let name = s.ds.name.clone();
        let mut backend = mcp::backend::DbBackend::new(vec![mcp::backend::Source {
            ds: s.ds.clone(),
            password,
        }]);
        // X17 (P4): the preview shows a live session grant too.
        if let Some(dir) = self.grants_dir() {
            backend = backend.with_grants(dir);
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        let source = name.clone();
        let started = crate::logging::spawn("mcp-preview", move || {
            let db: Arc<dyn mcp::tools::Db> = Arc::new(backend);
            let lines = preview_calls(db.as_ref(), &source);
            // The panel may be gone; nobody to tell then.
            let _ = tx.send(lines);
            ctx.request_repaint();
        });
        self.mcp.panel.preview = Some(Preview {
            source: name,
            rx: started.then_some(rx),
            lines: Vec::new(),
        });
    }

    fn mcp_poll_preview(&mut self) {
        let Some(pv) = &mut self.mcp.panel.preview else {
            return;
        };
        if let Some(rx) = &pv.rx
            && let Ok(lines) = rx.try_recv()
        {
            pv.lines = lines;
            pv.rx = None;
        }
    }

    fn preview_body(&mut self, ui: &mut egui::Ui) {
        let Some(pv) = &self.mcp.panel.preview else {
            return;
        };
        let p = pal(ui);
        ui.add_space(S2);
        egui::Frame::new()
            .fill(p.bg)
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(S2 as i8, S2 as i8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(format!("Preview as agent · {}", pv.source))
                        .size(FS_SMALL)
                        .color(p.text_dim),
                );
                if pv.rx.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("calling the tools…").size(FS_SMALL));
                    });
                    return;
                }
                for l in &pv.lines {
                    ui.horizontal_wrapped(|ui| {
                        let (fg, mark) = outcome_style(p, l.outcome);
                        ui.label(RichText::new(mark).color(fg).size(FS_SMALL));
                        ui.label(RichText::new(l.tool).monospace().size(FS_SMALL));
                        let mut text = l.text.clone();
                        if l.withheld {
                            text.push_str(" · rows withheld from the agent");
                        }
                        ui.add(
                            egui::Label::new(RichText::new(text).size(FS_SMALL).color(p.text))
                                .wrap(),
                        );
                    });
                }
            });
    }

    fn audit_body(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        sub_heading(ui, "Audit log");
        let Some(log) = self.mcp.audit.clone() else {
            ui.label(
                RichText::new("No workspace folder in this run: nothing is written.")
                    .size(FS_SMALL)
                    .color(p.text_faint),
            );
            return;
        };
        ui.horizontal(|ui| {
            ui.checkbox(
                &mut self.mcp.settings.audit,
                "Write every tool call to mcp-audit.jsonl",
            );
            if w::icon_button(ui, icon::FOLDER_OPEN, "open the folder").clicked()
                && let Some(dir) = log.path().parent()
            {
                workspaces::open_folder(dir).log_warn("open the audit folder");
            }
        });
        ui.label(
            RichText::new(
                "Statements with passwords redacted, row counts and refusals; never a row value. 0600, rotated at 10 MB (5 files).",
            )
            .size(FS_SMALL)
            .color(p.text_faint),
        );
        #[cfg(feature = "demo")]
        if self.mcp.panel.scroll_audit {
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        let mtime = std::fs::metadata(log.path())
            .and_then(|m| m.modified())
            .ok();
        let stale = self
            .mcp
            .panel
            .cache
            .as_ref()
            .is_none_or(|(t, _)| *t != mtime);
        if stale {
            self.mcp.panel.cache = Some((mtime, log.recent(SHOWN)));
        }
        let entries = self
            .mcp
            .panel
            .cache
            .as_ref()
            .map(|(_, e)| e.clone())
            .unwrap_or_default();
        if entries.is_empty() {
            ui.label(
                RichText::new("No calls yet.")
                    .size(FS_SMALL)
                    .color(p.text_dim),
            );
            return;
        }
        let mut sources: Vec<&str> = entries.iter().filter_map(|e| e.source.as_deref()).collect();
        sources.sort_unstable();
        sources.dedup();
        let mut vias: Vec<&str> = entries.iter().map(|e| e.via.as_str()).collect();
        vias.sort_unstable();
        vias.dedup();
        let panel = &mut self.mcp.panel;
        ui.horizontal(|ui| {
            filter_combo(ui, "audit-src", "source", &mut panel.f_source, &sources);
            filter_combo(ui, "audit-via", "via", &mut panel.f_via, &vias);
        });
        ui.add_space(S1);
        let shown: Vec<&Entry> = entries
            .iter()
            .rev()
            .filter(|e| panel.f_source.is_empty() || e.source.as_deref() == Some(&panel.f_source))
            .filter(|e| panel.f_via.is_empty() || e.via == panel.f_via)
            .collect();
        egui::ScrollArea::vertical()
            .id_salt("audit-rows")
            .max_height(320.0)
            .show(ui, |ui| {
                egui::Grid::new("audit-grid")
                    .striped(true)
                    .num_columns(6)
                    .spacing(egui::vec2(S2, S1))
                    .show(ui, |ui| {
                        for h in ["Time", "Via", "Tool", "Source", "Result", "Statement"] {
                            ui.label(RichText::new(h).size(FS_SMALL).color(p.text_dim));
                        }
                        ui.end_row();
                        for e in shown {
                            audit_row(ui, p, e);
                        }
                    });
            });
    }
}

fn audit_row(ui: &mut egui::Ui, p: &Palette, e: &Entry) {
    let small = |t: String| RichText::new(t).size(FS_SMALL);
    let time = e.ts.get(11..19).unwrap_or(&e.ts).to_owned();
    ui.label(small(time).color(p.text_dim)).on_hover_text(&e.ts);
    let via = match &e.client {
        Some(c) => format!("{} · {}", e.via, dbreak_core::text::clip(c, 18)),
        None => e.via.clone(),
    };
    ui.label(small(via));
    ui.label(small(e.tool.clone()).monospace());
    ui.label(small(e.source.clone().unwrap_or_default()));
    let (fg, _) = outcome_style(p, e.outcome);
    let result = match (e.outcome, e.rows, &e.proposal) {
        (Outcome::Ok, _, Some(id)) => format!("proposal {id}"),
        (Outcome::Ok, Some(n), _) if e.withheld => format!("{} rows · withheld", with_commas(n)),
        (Outcome::Ok, Some(n), _) => format!("{} rows", with_commas(n)),
        (o, _, _) => o.label().to_owned(),
    };
    let r = ui.label(small(format!("{result} · {} ms", e.ms)).color(fg));
    if let Some(reason) = &e.reason {
        r.on_hover_text(reason);
    }
    // X17 (P4): a grant line has no statement; its note goes there.
    let sql = e
        .sql
        .as_deref()
        .or(e.reason.as_deref().filter(|_| e.outcome == Outcome::Ok))
        .unwrap_or("");
    let r = ui.label(
        small(dbreak_core::text::clip(
            &dbreak_core::text::one_line(sql),
            60,
        ))
        .monospace(),
    );
    if !sql.is_empty() {
        r.on_hover_text(sql);
    }
    ui.end_row();
}

fn outcome_style(p: &Palette, o: Outcome) -> (Color32, &'static str) {
    match o {
        Outcome::Ok => (p.success, icon::CHECK_CIRCLE),
        Outcome::Refused => (p.danger, icon::PROHIBIT),
        Outcome::Error => (p.yolk, icon::WARNING_CIRCLE),
    }
}

fn filter_combo(ui: &mut egui::Ui, id: &str, what: &str, value: &mut String, options: &[&str]) {
    let text = if value.is_empty() {
        format!("all {what}s")
    } else {
        value.clone()
    };
    egui::ComboBox::from_id_salt(id)
        .selected_text(text)
        .show_ui(ui, |ui| {
            ui.selectable_value(value, String::new(), format!("all {what}s"));
            for o in options {
                ui.selectable_value(value, (*o).to_owned(), *o);
            }
        });
}

pub(super) fn sub_heading(ui: &mut egui::Ui, text: &str) {
    let p = pal(ui);
    ui.label(
        RichText::new(text)
            .family(crate::ui::tokens::semibold())
            .color(p.text),
    );
}

/// The demo's scripted calls (`Caller`, tool, arguments): a client over
/// stdio, the Assistant, one write refused, one error, one withheld.
#[cfg(feature = "demo")]
fn demo_calls() -> Vec<(Caller, &'static str, Value)> {
    let cli = Caller {
        via: "stdio",
        client: Some("claude-code".into()),
    };
    let ai = Caller::via("assistant");
    vec![
        (cli.clone(), "list_sources", json!({})),
        (
            cli.clone(),
            "list_tables",
            json!({ "source": "breakfast-dev" }),
        ),
        (
            cli.clone(),
            "run_query",
            json!({ "source": "breakfast-dev", "sql": "select id, name, price from menu order by id limit 20" }),
        ),
        (
            ai.clone(),
            "describe_table",
            json!({ "source": "breakfast-dev", "table": "menu" }),
        ),
        (
            cli.clone(),
            "run_query",
            json!({ "source": "breakfast-staging", "sql": "select status, count(*) from shop.orders group by status" }),
        ),
        (
            cli.clone(),
            "run_query",
            json!({ "source": "breakfast-prod", "sql": "delete from shop.orders where status = 'cancelled'" }),
        ),
        (
            ai,
            "run_query",
            json!({ "source": "breakfast-dev", "sql": "select * from menu_items" }),
        ),
        (
            cli,
            "run_query",
            json!({ "source": "breakfast-prod", "sql": "select email from shop.customers limit 5" }),
        ),
    ]
}

#[cfg(feature = "demo")]
impl DBreakApp {
    /// X17 demos `mcp-panel` (the table + Preview as agent on prod) and
    /// `mcp-audit` (the audit viewer after scripted calls). The demo PG
    /// source shows as dev, staging and prod copies (in memory, nothing
    /// saved); the audit file goes to a temp folder; every call reads.
    pub(super) fn mcp_panel_demo(&mut self, mode: &str) {
        match self.demo_state {
            DemoStep::Start if !self.tables().is_empty() => {
                let Some(base) = self.sources.first().map(|s| s.ds.clone()) else {
                    return;
                };
                let pw = self.secrets.peek(&base.id).unwrap_or_default();
                let mut sources = Vec::new();
                for (i, (suffix, group, access)) in [
                    ("dev", Group::Dev, wsp::AccessMode::Full),
                    ("staging", Group::Staging, wsp::AccessMode::ReadWrite),
                    ("prod", Group::Prod, wsp::AccessMode::ReadOnly),
                ]
                .into_iter()
                .enumerate()
                {
                    let mut ds = base.clone();
                    ds.name = format!("breakfast-{suffix}");
                    if i > 0 {
                        ds.id = format!("{}-{suffix}", base.id);
                    }
                    ds.group = group;
                    ds.set_access(access);
                    self.secrets.remember(&ds.id, pw.clone());
                    if i == 0 {
                        self.sources[0].ds = ds.clone();
                    } else {
                        self.sources
                            .push(SourceState::new(ds.clone(), false, &self.ctx));
                    }
                    sources.push(mcp::backend::Source {
                        ds,
                        password: pw.clone(),
                    });
                }
                let dir =
                    std::env::temp_dir().join(format!("dbreak-demo-audit-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&dir);
                let log = Arc::new(mcp::audit::AuditLog::new(&dir));
                self.mcp.audit = Some(log.clone());
                let mut backend = mcp::backend::DbBackend::new(sources).with_audit(log);
                let mut calls = demo_calls();
                // X17 (P4) demo `mcp-grant`: prod may propose DML for 30
                // minutes (grants file in the temp folder), and an agent
                // proposes one UPDATE under it (queued in memory, never run).
                if mode == "mcp-grant" {
                    self.mcp.grants.demo_dir = Some(dir.clone());
                    let prod = self.sources.iter().find(|s| s.ds.group == Group::Prod);
                    if let Some(id) = prod.map(|s| s.ds.id.clone()) {
                        self.grant_apply(mcp_grants_ui::GrantAct::Grant {
                            id,
                            act: wsp::AgentAct::ProposeDml,
                            minutes: 30,
                        });
                    }
                    backend = backend
                        .with_grants(dir.clone())
                        .with_proposals(Arc::new(mcp::proposals::ProposalStore::memory()));
                    calls.push((
                        Caller {
                            via: "stdio",
                            client: Some("claude-code".into()),
                        },
                        "propose_change",
                        json!({
                            "source": "breakfast-prod",
                            "reason": "mark order 42 shipped",
                            "statements": ["update shop.orders set status = 'shipped' where id = 42"],
                        }),
                    ));
                }
                let (tx, rx) = std::sync::mpsc::channel();
                let ctx = self.ctx.clone();
                crate::logging::spawn("mcp-demo", move || {
                    for (caller, tool, args) in calls {
                        let args = args.as_object().cloned().unwrap_or_default();
                        let _ = mcp::tools::call_by(&backend, tool, &args, &caller);
                    }
                    let _ = tx.send(());
                    ctx.request_repaint();
                });
                self.mcp.panel.demo_done = Some(rx);
                self.demo_state = DemoStep::Step(1);
            }
            DemoStep::Step(1)
                if self
                    .mcp
                    .panel
                    .demo_done
                    .as_ref()
                    .is_some_and(|rx| rx.try_recv().is_ok()) =>
            {
                self.open_settings(Some(settings_page::Page::Mcp));
                self.show_log = false;
                self.tool_collapse = Some(Some(true));
                if mode == "mcp-audit" {
                    self.mcp.panel.scroll_audit = true;
                    self.demo_state = DemoStep::Ready;
                } else if mode == "mcp-clients" {
                    self.mcp_clients_demo();
                    self.demo_state = DemoStep::Ready;
                } else if mode == "mcp-grant" {
                    // The grant shows in the table and the audit log.
                    self.toasts.clear();
                    self.demo_state = DemoStep::Ready;
                } else {
                    let prod = self.sources.iter().find(|s| s.ds.group == Group::Prod);
                    if let Some(id) = prod.map(|s| s.ds.id.clone()) {
                        self.mcp_start_preview(&id);
                    }
                    self.demo_state = DemoStep::Step(2);
                }
            }
            DemoStep::Step(2)
                if self
                    .mcp
                    .panel
                    .preview
                    .as_ref()
                    .is_some_and(|p| p.rx.is_none()) =>
            {
                self.demo_state = DemoStep::Ready;
            }
            _ => {}
        }
        self.ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend(dir: &std::path::Path, privacy: wsp::AiPrivacy) -> mcp::backend::DbBackend {
        // One file per privacy: Windows cannot replace a file a backend
        // still has open.
        let path = dir.join(format!("p-{}.sqlite", privacy.key()));
        let _ = std::fs::remove_file(&path);
        let path = path.to_string_lossy().into_owned();
        dbreak_driver::sqlite::create_file(&path).unwrap();
        let mut ds = DataSource {
            id: "p".into(),
            name: "p".into(),
            kind: wsp::Kind::Sqlite,
            path,
            ..Default::default()
        };
        ds.ai.privacy = Some(privacy);
        mcp::backend::DbBackend::new(vec![mcp::backend::Source {
            ds,
            password: String::new(),
        }])
    }

    fn temp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("dbreak-panel-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The preview is the tool layer's own answer, not a re-statement of
    /// the rules.
    #[test]
    fn preview_matches_the_real_tool_result() {
        let dir = temp("same");
        let db = backend(&dir, wsp::AiPrivacy::SchemaOnly);
        let lines = preview_calls(&db, "p");
        assert_eq!(lines.len(), 3);
        let args = json!({ "source": "p", "sql": PREVIEW_SQL });
        let real = mcp::tools::call_full(&db, "run_query", args.as_object().unwrap()).unwrap();
        assert_eq!(lines[2].text, real.summary);
        assert!(lines[2].withheld, "schema_only withholds rows");
        assert_eq!(lines[2].withheld, real.withheld);
        assert!(
            lines[0].text.contains("privacy schema_only"),
            "{:?}",
            lines[0]
        );

        let db = backend(&dir, wsp::AiPrivacy::Nothing);
        let lines = preview_calls(&db, "p");
        assert_eq!(lines[1].outcome, Outcome::Refused, "{:?}", lines[1]);
        assert_eq!(lines[2].outcome, Outcome::Refused, "{:?}", lines[2]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every call is written, refusals too, and a `schema_only` source's
    /// row values never reach the file.
    #[test]
    fn every_call_is_audited_without_row_values() {
        let dir = temp("audit");
        let log = Arc::new(mcp::audit::AuditLog::new(&dir));
        let db = backend(&dir, wsp::AiPrivacy::SchemaOnly).with_audit(log.clone());
        let caller = Caller::via("http");
        let call =
            |tool: &str, v: Value| mcp::tools::call_by(&db, tool, v.as_object().unwrap(), &caller);
        call(
            "run_query",
            json!({ "source": "p", "sql": "select 'secret-value-42' as v, 7 as n" }),
        )
        .unwrap();
        assert!(call("run_query", json!({ "source": "p", "sql": "drop table x" })).is_err());
        call("list_tables", json!({ "source": "p" })).unwrap();
        let entries = log.recent(10);
        assert_eq!(entries.len(), 3, "{entries:#?}");
        assert_eq!(entries[0].rows, Some(1));
        assert!(entries[0].withheld);
        assert_eq!(entries[1].outcome, Outcome::Refused);
        assert!(entries.iter().all(|e| e.via == "http"));
        let text = std::fs::read_to_string(log.path()).unwrap();
        // The statement is kept (it is what the agent sent); the value it
        // read is not: the row's other column never shows.
        let without_sql: String = entries
            .iter()
            .map(|e| {
                let mut e = e.clone();
                e.sql = None;
                serde_json::to_string(&e).unwrap()
            })
            .collect();
        assert!(!without_sql.contains("secret-value-42"), "{text}");
        assert!(!without_sql.contains("\"7\""), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
