//! V6: the Assistant dock tab — a chat that sees the active data source's
//! schema, the console and the last error, and proposes SQL the user inserts
//! or runs with a click. It never runs anything on its own; Run goes through
//! the normal console path, so the prod guard still applies.

use std::sync::Arc;
use std::sync::mpsc::Receiver;

use egui::{Frame, Margin, RichText, Stroke};

use super::*;
use crate::ai::agent_cli::CliKind;
use crate::ai::{self, AiEvent, AiProvider, ProviderKind, Role, Turn, Usage};
use crate::ui::tokens::{self, semibold};

fn clip(s: &str, n: usize) -> String {
    dbreak_core::text::clip_with(s, n, " …")
}

/// One message in the chat.
pub(super) struct Msg {
    pub role: Role,
    pub text: String,
    /// What the bubble shows when it differs from the prompt sent (quick asks).
    pub shown: Option<String>,
    /// SQL found in an assistant reply (```sql blocks), once complete.
    pub sql: Option<String>,
    pub usage: Option<Usage>,
    pub ms: Option<u128>,
    /// What was sent along (assistant replies): the context chip.
    pub chip: Option<String>,
    pub notes: Vec<String>,
    pub error: Option<String>,
    pub model: String,
    pub streaming: bool,
    /// W4b: a chart proposed in a fenced JSON block, once complete.
    pub chart: Option<crate::chartspec::ChartSpec>,
    /// X6: generator choices in a fenced `{"generators": …}` block.
    pub generators: Option<BTreeMap<String, String>>,
    /// W4b: the result tab the question was about ("Ask about this result").
    pub about: Option<u64>,
    /// X9 (4): the tool calls of this reply, in order.
    pub tools: Vec<ToolCard>,
}

/// X9 (4): one tool call the agent made, shown as a collapsible card.
#[derive(Clone, Debug)]
pub(super) struct ToolCard {
    pub id: String,
    pub name: String,
    pub input: serde_json::Value,
    /// Byte offset in the reply text where the card sits.
    pub at: usize,
    pub ms: Option<u128>,
    pub out: Option<ai::agent::ToolOutput>,
    /// Start expanded (demo shots).
    pub open: bool,
    /// egui state of the card (collapsing header) and of its rows (scroll
    /// area): dropped when the card goes or loses its rows.
    pub ui_card: egui_gc::Ids,
    pub ui_rows: egui_gc::Ids,
}

impl Msg {
    fn user(text: String) -> Self {
        Self {
            role: Role::User,
            text,
            shown: None,
            sql: None,
            usage: None,
            ms: None,
            chip: None,
            notes: Vec::new(),
            error: None,
            model: String::new(),
            streaming: false,
            chart: None,
            generators: None,
            about: None,
            tools: Vec::new(),
        }
    }
}

/// Chat state (kept for the session, never written to disk).
#[derive(Default)]
pub(super) struct Assistant {
    pub messages: Vec<Msg>,
    pub input: String,
    pub job: Option<ai::AiJob>,
    pub focus_input: bool,
    /// Settings: a new API key being typed (masked), and the last outcome.
    pub key_draft: String,
    pub key_note: Option<String>,
    pub models: Vec<String>,
    pub models_rx: Option<Receiver<Result<Vec<String>, String>>>,
    pub models_note: Option<String>,
    /// X9 (4): read-only sessions the agent's tools use, for one source id,
    /// with the source settings they were built from (review #2: a change
    /// of AI privacy / access / connection builds a new one).
    pub ro_dbs: HashMap<String, (DataSource, Arc<dyn crate::mcp::tools::Db>)>,
    /// X10: agent-CLI status in Settings → AI.
    pub cli: cli_provider::CliUi,
    /// egui state of dropped / stripped tool cards, removed next frame.
    pub gc: egui_gc::Ids,
}

/// Messages the chat keeps (the oldest go first).
const MAX_MESSAGES: usize = 40;
/// Messages sent to the model with a question (the most recent ones).
const SENT_MESSAGES: usize = 20;
/// Replies whose tool cards keep their rows and full output; older cards
/// keep their one-line summary.
const FULL_CARD_REPLIES: usize = 5;
/// An older card's `for_model` text is kept when this short (errors,
/// a proposal id).
const KEPT_TOOL_TEXT: usize = 512;

impl Assistant {
    /// Push a message and trim the chat: at most [`MAX_MESSAGES`], and tool
    /// cards older than the last [`FULL_CARD_REPLIES`] replies lose their
    /// rows and long output.
    pub(super) fn push(&mut self, m: Msg) {
        self.messages.push(m);
        if self.messages.len() > MAX_MESSAGES {
            let drop = self.messages.len() - MAX_MESSAGES;
            for mut m in self.messages.drain(..drop) {
                for c in &mut m.tools {
                    self.gc.take_from(&mut c.ui_card);
                    self.gc.take_from(&mut c.ui_rows);
                }
            }
        }
        let mut replies = 0;
        for m in self.messages.iter_mut().rev() {
            if m.role != Role::Assistant {
                continue;
            }
            replies += 1;
            if replies <= FULL_CARD_REPLIES {
                continue;
            }
            for c in &mut m.tools {
                if let Some(o) = &mut c.out {
                    if o.shown.take().is_some() {
                        self.gc.take_from(&mut c.ui_rows);
                    }
                    if o.for_model.len() > KEPT_TOOL_TEXT {
                        o.for_model = String::new();
                    }
                }
            }
        }
    }

    /// Close the read-only session of source `id` (disconnected, deleted,
    /// or a database of a server source that went away).
    pub(super) fn forget_ro_db(&mut self, id: &str) {
        self.ro_dbs.remove(id);
    }

    /// Drop every message (the Clear button); their cards' egui state
    /// goes next frame.
    pub(super) fn clear(&mut self) {
        for mut m in self.messages.drain(..) {
            for c in &mut m.tools {
                self.gc.take_from(&mut c.ui_card);
                self.gc.take_from(&mut c.ui_rows);
            }
        }
    }

    /// The turns sent with a question: the last [`SENT_MESSAGES`] usable
    /// messages, starting with a user turn.
    fn turns(&self) -> Vec<Turn> {
        let usable: Vec<&Msg> = self
            .messages
            .iter()
            .filter(|m| m.error.is_none() && !m.text.is_empty())
            .collect();
        let recent = &usable[usable.len().saturating_sub(SENT_MESSAGES)..];
        recent
            .iter()
            .skip_while(|m| m.role != Role::User)
            .map(|m| Turn {
                role: m.role,
                text: m.text.clone(),
            })
            .collect()
    }
}

/// Quick questions from elsewhere in the app.
#[derive(Clone, Debug)]
pub(super) enum Ask {
    ExplainError,
    FixError,
    ExplainPlan,
    WriteQuery,
}

/// X11: levels of the Assistant header row: 0 = everything, 1 = the model
/// chip goes (its text is in the title's tooltip), 2 = the title goes too.
const HEADER_LEVELS: usize = 3;
/// Height of the Assistant header row.
const HEADER_ROW_H: f32 = 24.0;

impl DBreakApp {
    /// Demo and screenshot runs never reach the network.
    fn ai_offline_demo(&self) -> bool {
        self.demo.is_some() || self.screenshot_path.is_some()
    }

    pub(super) fn ai_provider(&mut self) -> Result<Box<dyn AiProvider>, String> {
        if self.ai_offline_demo() {
            return Ok(Box::new(ai::fake::FakeProvider::default()));
        }
        match self.ai.provider {
            ProviderKind::Claude => {
                let key = self
                    .secrets
                    .get(ai::ANTHROPIC_KEY_ID)
                    .or_else(|| {
                        std::env::var("ANTHROPIC_API_KEY")
                            .ok()
                            .filter(|k| !k.trim().is_empty())
                    })
                    .ok_or("no Anthropic API key: add one in Settings → Assistant, or set ANTHROPIC_API_KEY")?;
                let model = if self.ai.claude_model.trim().is_empty() {
                    ai::DEFAULT_CLAUDE_MODEL.to_owned()
                } else {
                    self.ai.claude_model.trim().to_owned()
                };
                Ok(Box::new(ai::claude::Claude {
                    key,
                    model,
                    base_url: ai::claude::API_URL.into(),
                }))
            }
            ProviderKind::Ollama => Ok(Box::new(ai::ollama::Ollama {
                url: self.ai.ollama_url.trim().to_owned(),
                model: self.ai.ollama_model.trim().to_owned(),
            })),
            ProviderKind::OpenAi => {
                if self.ai.openai_url.trim().is_empty() || self.ai.openai_model.trim().is_empty() {
                    return Err(
                        "OpenAI-compatible: set the base URL and the model in Settings → AI".into(),
                    );
                }
                Ok(Box::new(ai::openai::OpenAi {
                    base_url: self.ai.openai_url.trim().to_owned(),
                    model: self.ai.openai_model.trim().to_owned(),
                    key: self.secrets.get(ai::OPENAI_KEY_ID).unwrap_or_default(),
                    tools: self.ai.openai_tools,
                }))
            }
            // X10: without tools here (inline edit, index advice); a chat
            // question gets the per-run MCP server in `ai_send_as`.
            ProviderKind::AgentCli => Ok(Box::new(self.ai_agent_cli()?)),
        }
    }

    /// The header's provider / model menu: every model one click away
    /// (the same values as Settings → AI, which it links to).
    pub(super) fn ai_model_menu(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let head = |ui: &mut egui::Ui, t: &str| {
            ui.label(RichText::new(t).size(FS_SMALL).color(p.text_faint));
        };
        let mut pick: Option<ModelPick> = None;
        head(ui, "Claude API");
        let api_on = self.ai.provider == ProviderKind::Claude;
        let cur = match self.ai.claude_model.trim() {
            "" => ai::DEFAULT_CLAUDE_MODEL,
            m => m,
        }
        .to_owned();
        let mut api: Vec<String> = ai::CLAUDE_MODELS.iter().map(|m| (*m).to_owned()).collect();
        if !api.contains(&cur) {
            api.push(cur.clone());
        }
        for m in api {
            if ui.selectable_label(api_on && m == cur, &m).clicked() {
                pick = Some(Box::new(move |a| {
                    a.provider = ProviderKind::Claude;
                    a.claude_model = m;
                }));
            }
        }
        for kind in CliKind::ALL {
            if kind.off_by_default() && !self.ai.cli_gemini {
                continue;
            }
            ui.separator();
            head(ui, &format!("{} · subscription", kind.label()));
            let on = self.ai.provider == ProviderKind::AgentCli && self.ai.cli == kind;
            let cur = self.cli_model(kind);
            let mut opts: Vec<Option<String>> = vec![None];
            opts.extend(kind.model_hints().iter().map(|m| Some((*m).to_owned())));
            if cur
                .as_ref()
                .is_some_and(|c| !opts.contains(&Some(c.clone())))
            {
                opts.push(cur.clone());
            }
            for o in opts {
                let label = o.clone().unwrap_or_else(|| "the CLI's default".into());
                if ui.selectable_label(on && o == cur, label).clicked() {
                    pick = Some(Box::new(move |a| {
                        a.provider = ProviderKind::AgentCli;
                        a.cli = kind;
                        match o {
                            Some(m) => a.cli_models.insert(kind.id().to_owned(), m),
                            None => a.cli_models.remove(kind.id()),
                        };
                    }));
                }
            }
        }
        let mut ollama: Vec<String> = self.assistant.models.clone();
        let cur = self.ai.ollama_model.trim().to_owned();
        if !cur.is_empty() && !ollama.contains(&cur) {
            ollama.insert(0, cur.clone());
        }
        if !ollama.is_empty() {
            ui.separator();
            head(ui, "Ollama (local)");
            let on = self.ai.provider == ProviderKind::Ollama;
            for m in ollama {
                if ui.selectable_label(on && m == cur, &m).clicked() {
                    pick = Some(Box::new(move |a| {
                        a.provider = ProviderKind::Ollama;
                        a.ollama_model = m;
                    }));
                }
            }
        }
        let oa = self.ai.openai_model.trim().to_owned();
        if !oa.is_empty() && !self.ai.openai_url.trim().is_empty() {
            ui.separator();
            head(ui, "OpenAI-compatible");
            if ui
                .selectable_label(self.ai.provider == ProviderKind::OpenAi, &oa)
                .clicked()
            {
                pick = Some(Box::new(|a| a.provider = ProviderKind::OpenAi));
            }
        }
        ui.separator();
        if ui
            .button(format!("{}  Settings → AI…", icon::GEAR))
            .on_hover_text("keys, URLs, program paths, other models")
            .clicked()
        {
            self.open_settings(Some(settings_page::Page::Ai));
            ui.close();
        }
        if let Some(f) = pick {
            f(&mut self.ai);
            self.log(format!("assistant: now {}", self.ai_model_label()), false);
            ui.close();
        }
    }

    /// Model shown in the header before anything is sent.
    fn ai_model_label(&self) -> String {
        if self.ai_cli_run() || self.demo.as_deref() == Some("assistant-models") {
            return self.cli_label();
        }
        if self.ai_offline_demo() {
            return "demo (offline)".into();
        }
        match self.ai.provider {
            ProviderKind::Claude => match self.ai.claude_model.trim() {
                "" => ai::DEFAULT_CLAUDE_MODEL.to_owned(),
                m => m.to_owned(),
            },
            ProviderKind::Ollama => format!("ollama · {}", self.ai.ollama_model),
            ProviderKind::OpenAi => format!("openai-compatible · {}", self.ai.openai_model),
            ProviderKind::AgentCli => self.cli_label(),
        }
    }

    /// The last error of the active console (result tab or statement chain).
    fn last_error(&self) -> Option<LastError> {
        let c = &self.consoles[self.active];
        c.tabs
            .get(c.active_tab)
            .and_then(|t| self.tab_error(t))
            .or_else(|| c.tabs.iter().rev().find_map(|t| self.tab_error(t)))
            .or_else(|| {
                c.chain_error.clone().map(|error| LastError {
                    error,
                    sql: c
                        .chain_current
                        .as_ref()
                        .map(|s| s.text.clone())
                        .unwrap_or_default(),
                    privacy: self.ai_privacy(),
                })
            })
    }

    fn tab_error(&self, t: &ResultTab) -> Option<LastError> {
        t.error.clone().map(|error| LastError {
            error,
            sql: t.sql.clone(),
            privacy: self.tab_privacy(t),
        })
    }

    /// Review M7: what of result `t` AI may see: the rule of the source it
    /// came from (its console may have moved to another one since), and
    /// never more than the active console's source allows.
    pub(super) fn tab_privacy(&self, t: &ResultTab) -> wsp::AiPrivacy {
        let here = self.ai_privacy();
        if t.source_id.is_empty() {
            return here;
        }
        let its = self
            .src_index(&t.source_id)
            .map_or(wsp::AiPrivacy::Nothing, |si| {
                self.sources[si].ds.agent_privacy()
            });
        if !here.schema() || !its.schema() {
            wsp::AiPrivacy::Nothing
        } else if here.rows() && its.rows() {
            its
        } else {
            wsp::AiPrivacy::SchemaOnly
        }
    }

    /// X17 (P5): why AI is off for source `si`, if it is.
    pub(super) fn ai_off_for(&self, si: usize) -> Option<String> {
        let s = self.sources.get(si)?;
        s.ds.ai_off().then(|| {
            format!(
                "AI is off for {}: it is hidden from agents (source settings → Agents see)",
                s.ds.name
            )
        })
    }

    /// X17 (P5): why AI is off for the active console, if it is.
    pub(super) fn ai_off_here(&self) -> Option<String> {
        self.console_source(self.active)
            .and_then(|si| self.ai_off_for(si))
    }

    /// X9 (4): the AI privacy of the active console's source.
    pub(super) fn ai_privacy(&self) -> wsp::AiPrivacy {
        self.console_source(self.active)
            .map_or(wsp::AiPrivacy::SchemaAndSamples, |si| {
                // X17 (P2): hidden from agents = nothing for the Assistant.
                self.sources[si].ds.agent_privacy()
            })
    }

    /// System prompt + context for the next turn.
    pub(super) fn ai_context(&self) -> (String, ai::context::Built) {
        let dialect = self.dialect().name();
        let c = &self.consoles[self.active];
        let selection = c
            .cursor
            .clone()
            .filter(|r| r.start < r.end && r.end <= c.editor.len())
            .map(|r| c.editor[r].to_owned());
        let privacy = self.ai_privacy();
        // Review #5: a database error can quote row values (and names):
        // none under `nothing`, values hidden under `schema_only`.
        let err = self
            .last_error()
            .and_then(|e| private_error(e.privacy, self.ai.share_sample_rows, &e.error));
        let descriptions = self.ai_descriptions();
        let (cols, rows): (Vec<String>, Vec<Vec<Option<String>>>) = if self.ai.share_sample_rows {
            c.tabs
                .get(c.active_tab)
                .filter(|t| self.tab_privacy(t).rows())
                .and_then(|t| t.page.as_ref())
                .map(|p| {
                    (
                        p.columns.iter().map(|c| c.name.clone()).collect(),
                        p.rows.iter().take(5).map(|r| r.to_vec()).collect(),
                    )
                })
                .unwrap_or_default()
        } else {
            Default::default()
        };
        let built = ai::context::build(&ai::context::Input {
            dialect,
            source: &self.source_name(self.active),
            // `nothing`: no schema either.
            tables: if privacy.schema() { self.tables() } else { &[] },
            console: &c.editor,
            selection: selection.as_deref(),
            last_error: err.as_deref(),
            sample: (!cols.is_empty()).then_some(ai::context::Sample {
                columns: &cols,
                rows: &rows,
            }),
            descriptions: privacy.schema().then_some(&descriptions),
            budget_tokens: ai::context::DEFAULT_BUDGET,
        });
        let base = if self.ai.system_prompt.trim().is_empty() {
            ai::DEFAULT_SYSTEM.to_owned()
        } else {
            self.ai.system_prompt.clone()
        };
        let system = format!(
            "{}\n\n--- context from DBreak ---\n{}",
            base.replace("{dialect}", dialect),
            built.text
        );
        (system, built)
    }

    /// X9 (4): the agent's tools on the active console's source, or why
    /// they are off.
    fn ai_tools(&mut self) -> Result<Arc<dyn ai::agent::ToolExec>, String> {
        if !self.ai.agent_tools {
            return Err("tools off in Settings → Assistant".into());
        }
        let (db, source) = self.ai_tool_target()?;
        Ok(Arc::new(crate::mcp::agent::AgentTools {
            db,
            source,
            share_rows: self.ai.share_sample_rows,
            via: "assistant",
        }))
    }

    /// X9 (4) / X10: the read-only backend and source name the agent tools
    /// are bound to, or why there are none.
    pub(super) fn ai_tool_target(
        &mut self,
    ) -> Result<(Arc<dyn crate::mcp::tools::Db>, String), String> {
        if !self.ai.agent_tools {
            return Err("tools off in Settings → Assistant".into());
        }
        let si = self
            .console_source(self.active)
            .ok_or("no data source for this console")?;
        let s = &self.sources[si];
        if s.connected.is_none() {
            return Err(format!("{} is not connected", s.ds.name));
        }
        if s.ds.agent_see() == wsp::AgentSee::Hidden {
            return Err(format!("{} is hidden from agents", s.ds.name));
        }
        if s.ds.ai_privacy() == wsp::AiPrivacy::Nothing {
            return Err(format!("privacy of {} is nothing", s.ds.name));
        }
        let name = s.ds.name.clone();
        Ok((self.ro_db(si), name))
    }

    /// X9 (4): read-only sessions on source `si` (the MCP backend, with the
    /// proposal inbox), opened on first use and kept per source id.
    pub(super) fn ro_db(&mut self, si: usize) -> Arc<dyn crate::mcp::tools::Db> {
        let s = &self.sources[si];
        let id = s.ds.id.clone();
        if let Some((ds, db)) = self.assistant.ro_dbs.get(&id)
            && *ds == s.ds
        {
            return db.clone();
        }
        // X12: a database of a server source uses the server's password.
        let owner = s.secret_id().to_owned();
        // Memory only: the source is connected, so its password (if any) is
        // known; the keychain is never read here.
        let password = match crate::secrets::lookup(
            &s.ds.password_mode,
            s.ds.kind.networked(),
            self.secrets.peek(&owner).as_deref(),
        ) {
            crate::secrets::Lookup::Use(p) => p,
            crate::secrets::Lookup::Command => String::new(),
            crate::secrets::Lookup::Keychain | crate::secrets::Lookup::Prompt => {
                self.secrets.peek(&owner).unwrap_or_default()
            }
        };
        let mut backend = crate::mcp::backend::DbBackend::new(vec![crate::mcp::backend::Source {
            ds: s.ds.clone(),
            password,
        }])
        .with_proposals(self.proposals.clone());
        if let Some(a) = &self.mcp.audit {
            backend = backend.with_audit(a.clone());
        }
        // X17 (P4): session grants apply to the Assistant as well.
        if let Some(dir) = self.grants_dir() {
            backend = backend
                .with_grants(dir)
                .with_grant_server(self.sources[si].parent.clone());
        }
        let db: Arc<dyn crate::mcp::tools::Db> = Arc::new(backend);
        self.assistant
            .ro_dbs
            .insert(id, (self.sources[si].ds.clone(), db.clone()));
        db
    }

    /// Send `prompt` as the next user turn.
    pub(super) fn ai_send(&mut self, prompt: String) {
        self.ai_send_as(prompt, None);
    }

    /// Send a question about result `uid` (its reply's chart applies there).
    pub(super) fn ai_send_about(&mut self, prompt: String, shown: String, uid: u64) {
        if self.ai_send_as(prompt, Some(shown))
            && let Some(m) = self.assistant.messages.last_mut()
        {
            m.about = Some(uid);
        }
    }

    /// Send `prompt`, showing `shown` in the chat instead (quick asks).
    /// False when nothing was sent (empty, or a reply still running).
    pub(super) fn ai_send_as(&mut self, prompt: String, shown: Option<String>) -> bool {
        let prompt = prompt.trim().to_owned();
        if prompt.is_empty() || self.assistant.job.is_some() {
            return false;
        }
        // X17 (P5): nothing leaves for a source with AI off.
        if let Some(why) = self.ai_off_here() {
            self.notify(ToastKind::Info, why);
            return false;
        }
        self.show_assistant = true;
        self.focus_assistant = true;
        let mut m = Msg::user(prompt);
        m.shown = shown;
        self.assistant.push(m);
        let (system, built) = self.ai_context();
        let turns = self.assistant.turns();
        // X10: an agent CLI runs its own loop with DBreak's tools over a
        // per-run MCP server; DBreak's loop is not used for it.
        let cli_run = self.ai_cli_run();
        let mut cli_tools: Result<(), String> = Err(String::new());
        let provider: Result<Box<dyn AiProvider>, String> = if cli_run {
            match self.ai_agent_cli() {
                Ok(c) => {
                    let (c, t) = self.ai_cli_tools(c);
                    cli_tools = t;
                    Ok(Box::new(c))
                }
                Err(e) => Err(e),
            }
        } else {
            self.ai_provider()
        };
        let tools = match &provider {
            _ if cli_run => Err(String::new()),
            Ok(p) if p.tools() == Some(false) => Err(format!("{} has no tool calling", p.label())),
            Ok(_) => self.ai_tools(),
            Err(_) => Err(String::new()),
        };
        let privacy = match self.ai_privacy() {
            wsp::AiPrivacy::SchemaAndSamples => String::new(),
            pv => format!(" · privacy: {}", pv.label()),
        };
        let chip = match (&tools, &cli_tools) {
            (_, Ok(())) => format!("{}{privacy} · tools via MCP", built.chip()),
            (_, Err(why)) if cli_run && why == "demo replay" => {
                format!("{}{privacy} · tools via MCP (demo replay)", built.chip())
            }
            (_, Err(why)) if cli_run && !why.is_empty() && self.ai.agent_tools => {
                format!("{}{privacy} · tools off: {why}", built.chip())
            }
            (Ok(_), _) => format!("{}{privacy} · tools", built.chip()),
            (Err(why), _) if !why.is_empty() && self.ai.agent_tools => {
                format!("{}{privacy} · tools off: {why}", built.chip())
            }
            (Err(_), _) => format!("{}{privacy}", built.chip()),
        };
        let mut reply = Msg {
            role: Role::Assistant,
            text: String::new(),
            shown: None,
            sql: None,
            usage: None,
            ms: None,
            chip: Some(chip.clone()),
            notes: Vec::new(),
            error: None,
            model: String::new(),
            streaming: true,
            chart: None,
            generators: None,
            about: None,
            tools: Vec::new(),
        };
        match provider {
            Ok(p) => {
                reply.model = p.label();
                let ctx = self.ctx.clone();
                let repaint = move || ctx.request_repaint();
                self.assistant.job = Some(match tools {
                    Ok(exec) => {
                        let req = ai::StepRequest {
                            system: format!("{system}\n\n{}", ai::AGENT_SYSTEM),
                            messages: turns
                                .into_iter()
                                .map(|t| ai::Message::text(t.role, t.text))
                                .collect(),
                            tools: exec.specs(),
                        };
                        let limits = ai::agent::Limits {
                            max_rounds: self.ai.max_rounds.clamp(1, 20),
                            token_budget: self.ai.token_budget.max(1000),
                        };
                        ai::agent::spawn(
                            p,
                            req,
                            exec,
                            limits,
                            crate::driver::runtime().handle().clone(),
                            repaint,
                        )
                    }
                    Err(_) => ai::spawn(
                        p,
                        ai::ChatRequest { system, turns },
                        crate::driver::runtime().handle().clone(),
                        repaint,
                    ),
                });
                self.log(format!("assistant: asked {} ({chip})", reply.model), false);
            }
            Err(e) => {
                reply.streaming = false;
                reply.error = Some(e);
            }
        }
        self.assistant.push(reply);
        true
    }

    /// Collect streamed events (every frame).
    pub(super) fn ai_poll(&mut self) {
        let Some(job) = &self.assistant.job else {
            return;
        };
        // X17 (P5, review): a reply still running stops when its console's
        // source turns AI off (hidden from agents) meanwhile: no further
        // tool round reaches it.
        if let Some(why) = self.ai_off_here() {
            job.stop();
            self.assistant.job = None;
            if let Some(m) = self.assistant.messages.last_mut() {
                m.streaming = false;
                m.error = Some(format!("stopped: {why}"));
            }
            return;
        }
        let mut finished = false;
        let mut tools_off = false;
        let mut tool_log: Vec<String> = Vec::new();
        let demo_open = self.demo.as_deref() == Some("assistant-tools");
        let mut events = Vec::new();
        while let Ok(e) = job.rx.try_recv() {
            events.push(e);
        }
        let Some(m) = self.assistant.messages.last_mut() else {
            return;
        };
        for e in events {
            match e {
                AiEvent::Delta(t) => m.text.push_str(&t),
                AiEvent::ToolStart { id, name, input } => {
                    // Cards sit after the text so far, on its own line.
                    if !m.text.is_empty() && !m.text.ends_with('\n') {
                        m.text.push('\n');
                    }
                    m.tools.push(ToolCard {
                        open: demo_open && name == "run_query",
                        id,
                        name,
                        input,
                        at: m.text.len(),
                        ms: None,
                        out: None,
                        ui_card: egui_gc::Ids::default(),
                        ui_rows: egui_gc::Ids::default(),
                    });
                }
                AiEvent::ToolEnd { id, ms, out } => {
                    if let Some(c) = m.tools.iter_mut().find(|c| c.id == id) {
                        tool_log.push(format!(
                            "assistant tool: {}({}) · {} · {ms} ms",
                            c.name,
                            clip(&c.input.to_string(), 120),
                            out.summary
                        ));
                        c.ms = Some(ms);
                        c.out = Some(out);
                    }
                }
                AiEvent::Note(n) => {
                    // X9 (4): a 400 about tools from an OpenAI-compatible
                    // server turns its tool calling off (Settings shows it).
                    if n.starts_with("tools off") && self.ai.provider == ProviderKind::OpenAi {
                        tools_off = true;
                    }
                    m.notes.push(n);
                }
                AiEvent::Done { usage, ms } => {
                    m.usage = Some(usage);
                    m.ms = Some(ms);
                    finished = true;
                }
                AiEvent::Error(err) => {
                    m.error = Some(err);
                    finished = true;
                }
            }
        }
        let mut last = None;
        if finished {
            m.streaming = false;
            m.sql = ai::extract_sql(&m.text);
            m.chart = crate::chartspec::spec_from_reply(&m.text);
            m.generators = crate::datagen::from_reply(&m.text);
            let line = match (&m.error, m.usage, m.ms) {
                (Some(e), _, _) => format!("assistant: {e}"),
                (None, Some(u), Some(ms)) => format!(
                    "assistant: reply · {} in / {} out tokens · {ms} ms",
                    u.input_tokens, u.output_tokens
                ),
                _ => "assistant: reply".into(),
            };
            let is_err = m.error.is_some();
            if m.error.as_deref().is_some_and(is_login_error) {
                // Settings → AI checks the login again when it is shown.
                self.assistant.cli.status.remove(&self.ai.cli);
            }
            self.assistant.job = None;
            last = Some((line, is_err));
        }
        // Every tool call shows in Output too.
        for l in tool_log {
            self.log(l, false);
        }
        if tools_off && self.ai.openai_tools {
            self.ai.openai_tools = false;
            self.log(
                "assistant: this OpenAI-compatible server has no tool calling: turned off (Settings → AI)",
                false,
            );
        }
        if let Some((line, is_err)) = last {
            self.log(line, is_err);
        }
    }

    /// Quick questions from the error banner, the plan tab and the palette.
    pub(super) fn ask(&mut self, a: Ask) {
        self.show_assistant = true;
        self.focus_assistant = true;
        match a {
            Ask::WriteQuery => {
                if self.assistant.input.trim().is_empty() {
                    self.assistant.input = "Write a query that ".into();
                }
                self.assistant.focus_input = true;
            }
            Ask::ExplainError | Ask::FixError => {
                let Some(last) = self.last_error() else {
                    self.notify(ToastKind::Info, "no error in this console");
                    return;
                };
                // Review #45: the same privacy as the context (no error under
                // `nothing`, values hidden under `schema_only`).
                let stmt = last.sql;
                let Some(err) = private_error(last.privacy, self.ai.share_sample_rows, &last.error)
                else {
                    self.notify(
                        ToastKind::Info,
                        "this data source shares nothing with AI (privacy `nothing`)",
                    );
                    return;
                };
                let first = err.lines().next().unwrap_or("").to_owned();
                let shown = if matches!(a, Ask::ExplainError) {
                    format!("Explain this error: {}", clip(&first, 120))
                } else {
                    format!("Fix it: {}", clip(&first, 120))
                };
                let prompt = if matches!(a, Ask::ExplainError) {
                    format!(
                        "Explain this error in plain words and what caused it:\n{}",
                        clip(&err, 1500)
                    )
                } else {
                    format!(
                        "Fix this statement so the error goes away. Reply with the corrected SQL.\n\
                         ```sql\n{}\n```\nError:\n{}",
                        clip(&stmt, 3000),
                        clip(&err, 1500)
                    )
                };
                self.ai_send_as(prompt, Some(shown));
            }
            Ask::ExplainPlan => {
                let c = &self.consoles[self.active];
                let Some((raw, sql, privacy)) = c.tabs.get(c.active_tab).and_then(|t| {
                    t.plan
                        .as_ref()
                        .map(|p| (p.raw.clone(), t.sql.clone(), self.tab_privacy(t)))
                }) else {
                    self.notify(ToastKind::Info, "open a plan first (Explain)");
                    return;
                };
                // Review #45: no plan under `nothing`; under `schema_only`
                // without the row estimates (an oracle on row values).
                let Some(raw) = private_plan(privacy, &raw) else {
                    self.notify(
                        ToastKind::Info,
                        "this data source shares nothing with AI (privacy `nothing`)",
                    );
                    return;
                };
                self.ai_send_as(format!(
                    "Explain this execution plan: where the time goes and whether an index or a rewrite would help.\n\
                     Statement:\n```sql\n{}\n```\nPlan:\n```\n{}\n```",
                    clip(&sql, 3000),
                    clip(&raw, 6000)
                ), Some("Explain this plan".into()));
            }
        }
    }

    /// Why Run is not allowed for `sql` here (writes on a guarded source).
    fn ai_run_blocked(&self, sql: &str) -> Option<String> {
        let si = self.console_source(self.active)?;
        let s = &self.sources[si];
        run_blocked(&s.ds, s.writes_open(), sql)
    }

    /// Put `sql` into the active console: at the caret, replacing the
    /// selection, or (for Run) appended at the end. Returns its byte offset.
    pub(super) fn ai_insert(&mut self, sql: &str, mode: InsertMode) -> usize {
        let ci = self.active;
        let c = &mut self.consoles[ci];
        let len = c.editor.len();
        let range = match mode {
            InsertMode::Caret => {
                let at = c.cursor.as_ref().map(|r| r.end).unwrap_or(len).min(len);
                at..at
            }
            InsertMode::Replace => c
                .cursor
                .clone()
                .filter(|r| r.start < r.end && r.end <= len)
                .unwrap_or(len..len),
            InsertMode::End => len..len,
        };
        let mut text = sql.trim().to_owned();
        let before = &c.editor[..range.start];
        if mode != InsertMode::Replace && !before.is_empty() && !before.ends_with("\n\n") {
            text = if before.ends_with('\n') {
                format!("\n{text}")
            } else {
                format!("\n\n{text}")
            };
        }
        if mode != InsertMode::Replace && !text.ends_with('\n') {
            text.push('\n');
        }
        let start = range.start;
        c.editor.replace_range(range, &text);
        let lead = text.len() - text.trim_start().len();
        let at = start + lead;
        let end = start + text.trim_end().len();
        c.cursor = Some(at..end);
        let uid = c.uid;
        let editor_id = egui::Id::unique(("console_editor", uid));
        if let Some(mut state) = egui::text_edit::TextEditState::load(&self.ctx, editor_id) {
            let e = &self.consoles[ci].editor;
            let (a, b) = (e[..at].chars().count(), e[..end].chars().count());
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(a),
                    egui::text::CCursor::new(b),
                )));
            state.store(&self.ctx, editor_id);
        }
        self.focus_console = Some(uid);
        at
    }

    /// Run a proposed statement through the normal console path.
    fn ai_run(&mut self, sql: &str) {
        if let Some(why) = self.ai_run_blocked(sql) {
            self.notify(ToastKind::Error, why);
            return;
        }
        let at = self.ai_insert(sql, InsertMode::End);
        let mut statements = sql::split(self.flavor(self.active), sql.trim());
        for st in &mut statements {
            st.range = st.range.start + at..st.range.end + at;
        }
        self.run_statements(statements);
    }

    // ------------------------------------------------------------ demos

    #[cfg(feature = "demo")]
    /// `assistant`: ask for a query, run the proposal, show its result.
    /// `ai-error`: a typo fails, then "Fix it". `settings-ai`: the settings.
    pub(super) fn assistant_demo(&mut self, mode: &str) {
        if self.tables().is_empty() {
            return;
        }
        let reply_done =
            |a: &Assistant| a.job.is_none() && a.messages.last().is_some_and(|m| m.sql.is_some());
        match (mode, self.demo_state) {
            ("assistant", DemoStep::Start) => {
                self.consoles[self.active].editor = "-- this week's best sellers\n".into();
                self.ai_send(
                    "Top 5 menu items by quantity sold in the last 7 days, with revenue".into(),
                );
                self.demo_state = DemoStep::Step(1);
            }
            ("assistant", DemoStep::Step(1)) if reply_done(&self.assistant) => {
                if let Some(sql) = self.assistant.messages.last().and_then(|m| m.sql.clone()) {
                    self.ai_run(&sql);
                }
                self.demo_state = DemoStep::Step(2);
            }
            ("assistant", DemoStep::Step(2)) => {
                let c = &self.consoles[self.active];
                if c.tabs
                    .iter()
                    .any(|t| !t.running && (t.page.is_some() || t.error.is_some()))
                {
                    self.demo_state = DemoStep::Ready;
                }
            }
            ("ai-error", DemoStep::Start) => {
                let c = &mut self.consoles[self.active];
                c.editor = "select nme, price from menu where calories > 300".into();
                c.cursor = Some(3..3);
                self.execute_at_caret();
                self.demo_state = DemoStep::Step(1);
            }
            ("ai-error", DemoStep::Step(1)) => {
                let c = &self.consoles[self.active];
                if c.tabs.iter().any(|t| t.error.is_some()) {
                    self.ask(Ask::FixError);
                    // The error is on screen already; keep the shot clean.
                    self.toasts.clear();
                    self.demo_state = DemoStep::Step(2);
                }
            }
            ("ai-error", DemoStep::Step(2)) if reply_done(&self.assistant) => {
                self.demo_state = DemoStep::Ready
            }
            ("assistant-tools", DemoStep::Start) => {
                self.consoles[self.active].editor = "-- orders by status\n".into();
                // Room for the chat: fold the tool window away.
                self.tool_collapse = Some(Some(true));
                self.ai_send(ai::fake::TOOLS_DEMO_PROMPT.into());
                self.demo_state = DemoStep::Step(1);
            }
            ("assistant-tools", DemoStep::Step(1)) if reply_done(&self.assistant) => {
                self.demo_state = DemoStep::Ready
            }
            ("assistant-inline", DemoStep::Start) => {
                let text = "-- orders dashboard\n\
                            -- (⌘I on the statement below: edit with AI, nothing runs)\n\
                            \n\
                            select count(*) from shop.orders;\n\
                            \n\
                            \n\
                            \n\
                            \n\
                            \n\
                            \n\
                            \n\
                            \n\
                            select * from shop.orders\n\
                            where status = 'new';\n";
                let at = text.find("select * from").unwrap_or(0);
                let ctx = self.ctx.clone();
                let ci = self.active;
                self.tool_collapse = Some(Some(true));
                self.set_editor(&ctx, ci, text.into(), crate::editing::Sel::caret(at + 7));
                ctx.memory_mut(|m| m.request_focus(editor::editor_id(self.consoles[ci].uid)));
                self.inline_open(&ctx, crate::editing::Sel::caret(at + 7));
                if let Some(st) = self.inline.as_mut() {
                    st.prompt = "only the last 7 days, newest first, and name the columns".into();
                    st.focus = false;
                }
                self.demo_state = DemoStep::Step(1);
            }
            ("assistant-inline", DemoStep::Step(1)) => {
                self.inline_demo_ask();
                self.demo_state = DemoStep::Step(2);
            }
            ("assistant-inline", DemoStep::Step(2))
                if self.inline.as_ref().is_some_and(|s| s.proposed.is_some()) =>
            {
                self.demo_state = DemoStep::Ready;
            }
            ("settings-privacy", DemoStep::Start) => {
                // In memory only: demo runs never save the workspace.
                if let Some(si) = self.console_source(self.active) {
                    self.sources[si].ds.ai.privacy = Some(wsp::AiPrivacy::SchemaOnly);
                }
                self.open_settings(Some(settings_page::Page::Ai));
                self.tool_collapse = Some(Some(true));
                self.demo_state = DemoStep::Ready;
            }
            ("settings-ai", DemoStep::Start) => {
                self.open_settings(Some(settings_page::Page::Ai));
                self.show_assistant = true;
                self.assistant.key_note = Some("demo run: nothing is stored, no network".into());
                self.demo_state = DemoStep::Ready;
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ the tab

    pub(super) fn assistant_tab(&mut self, ui: &mut egui::Ui) {
        use crate::keymap::Cmd;
        self.assistant.gc.forget(ui.ctx());
        let p = pal(ui);
        let keys = crate::keymap::of(ui.ctx());
        let mut send: Option<String> = None;
        let mut insert: Option<(String, InsertMode)> = None;
        let mut run: Option<String> = None;
        let mut apply: Option<usize> = None;
        let mut apply_gen: Option<usize> = None;
        let mut clear = false;
        let mut review: Option<String> = None;
        let mut cli_login = false;
        let mut ai_settings = false;
        let cli_now = self.ai.provider == ProviderKind::AgentCli;
        let mut stop = false;

        // Header: provider, sample toggle, clear.
        Frame::new()
            .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
            .show(ui, |ui| {
                // X11: fits a narrow leaf: the model chip goes first (its
                // text moves into the title's tooltip), then the title.
                // The signature is the model chip's length (its width
                // class), never the text itself.
                let model = self.ai_model_label();
                let sig = egui::Id::unique(model.chars().count()).value();
                crate::ui::fit::row(
                    ui,
                    egui::Id::unique("assistant_header"),
                    sig,
                    HEADER_LEVELS,
                    HEADER_ROW_H,
                    crate::ui::fit::Place::Edge,
                    |ui, side, fit| match side {
                        crate::ui::fit::Side::Left => {
                            let tip = format!("{model}\nclick: switch provider or model");
                            let spark = ui
                                .label(RichText::new(icon::SPARKLE).color(p.accent_text))
                                .interact(Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(&tip);
                            if fit.level < HEADER_LEVELS - 1 {
                                ui.label(RichText::new("Assistant").family(semibold()))
                                    .on_hover_text(&tip);
                            }
                            // The chip, or the sparkle once the chip is gone,
                            // opens the provider / model menu.
                            let anchor = if fit.level < 1 {
                                w::chip(
                                    ui,
                                    None,
                                    &format!("{model} {}", icon::CARET_DOWN),
                                    p.text_dim,
                                    p.surface2,
                                )
                                .interact(Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("switch provider or model")
                            } else {
                                spark
                            };
                            anchor.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Button, true, "assistant model")
                            });
                            egui::Popup::menu(&anchor).id(model_menu_id()).show(|ui| {
                                ui.set_min_width(240.0);
                                self.ai_model_menu(ui);
                            });
                        }
                        crate::ui::fit::Side::Right => {
                            w::icon_toggle(
                                ui,
                                &mut self.ai.share_sample_rows,
                                icon::ROWS,
                                "share sample rows: send the current result's columns and first 5 rows, and let the agent see the rows run_query returns (off by default: it gets column names + row count)",
                            );
                            if w::icon_button(ui, icon::TRASH, "clear the conversation").clicked() {
                                clear = true;
                            }
                        }
                        crate::ui::fit::Side::Rest => {}
                    },
                );
            });
        let line_y = ui.min_rect().bottom();
        ui.painter()
            .hline(ui.max_rect().x_range(), line_y, Stroke::new(1.0, p.border));

        let input_h = 104.0;
        let blocked: Vec<Option<String>> = self
            .assistant
            .messages
            .iter()
            .map(|m| m.sql.as_deref().and_then(|s| self.ai_run_blocked(s)))
            .collect();
        let has_selection = self.consoles[self.active]
            .cursor
            .as_ref()
            .is_some_and(|r| r.start < r.end);
        egui::ScrollArea::vertical()
            .id_salt("assistant_scroll")
            .max_height((ui.available_height() - input_h).max(80.0))
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(S3 as i8, S2 as i8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if self.assistant.messages.is_empty() {
                            w::empty_state(
                                ui,
                                icon::SPARKLE,
                                "Ask about this database",
                                "It sees the schema, the console and the last error — never your passwords. Nothing runs until you click.",
                                &[
                                    (keys.label(Cmd::Assistant).as_str(), "write a query"),
                                    (keys.label(Cmd::InlineAi).as_str(), "edit in console"),
                                    (keys.label(Cmd::AssistantSend).as_str(), "send"),
                                ],
                            );
                        }
                        for (i, m) in self.assistant.messages.iter_mut().enumerate() {
                            message(
                                ui,
                                m,
                                blocked.get(i).cloned().flatten(),
                                has_selection,
                                &mut insert,
                                &mut run,
                                &mut review,
                            );
                            // An expired CLI login: the way back in, under the error.
                            if cli_now
                                && !m.streaming
                                && m.error.as_deref().is_some_and(is_login_error)
                            {
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .button(format!("{}  Log in in Terminal", icon::TERMINAL_WINDOW))
                                        .on_hover_text("a Terminal tab with the login command typed in (same config folder as the Assistant); you press Enter")
                                        .clicked()
                                    {
                                        cli_login = true;
                                    }
                                    if ui
                                        .button(format!("{}  Settings → AI", icon::GEAR))
                                        .clicked()
                                    {
                                        ai_settings = true;
                                    }
                                });
                            }
                            if m.chart.is_some()
                                && !m.streaming
                                && chart_button(ui, m.about.is_some())
                            {
                                apply = Some(i);
                            }
                            if m.generators.is_some()
                                && !m.streaming
                                && ui
                                    .button(format!("{}  Apply generators", icon::MAGIC_WAND))
                                    .on_hover_text("use these choices in the Generate data window (nothing runs)")
                                    .clicked()
                            {
                                apply_gen = Some(i);
                            }
                            ui.add_space(S3);
                        }
                    });
            });

        // Input.
        let running = self.assistant.job.is_some();
        Frame::new()
            .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
            .show(ui, |ui| {
                let id = egui::Id::unique("assistant_input");
                let r = Frame::new()
                    .fill(p.surface2)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(tokens::RADIUS))
                    .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.assistant.input)
                                .id(id)
                                .frame(Frame::NONE)
                                .hint_text(w::hint(match keys.label(Cmd::AssistantSend) {
                                    k if k.is_empty() => "Ask, or describe a query".to_owned(),
                                    k => format!("Ask, or describe a query ({k} sends)"),
                                }))
                                .desired_rows(3)
                                .desired_width(f32::INFINITY),
                        )
                    })
                    .inner;
                if self.assistant.focus_input {
                    r.request_focus();
                    if let Some(mut st) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
                        let n = self.assistant.input.chars().count();
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                            egui::text::CCursor::new(n),
                        )));
                        st.store(ui.ctx(), id);
                    }
                    self.assistant.focus_input = false;
                }
                let enter = r.has_focus() && crate::keymap::take(ui.ctx(), Cmd::AssistantSend);
                // X17 (P5): Send is off while the console's source has AI off.
                let off = self.ai_off_here();
                ui.horizontal(|ui| {
                    // X11: the note is elided (full text on hover) so it
                    // never runs under the Send / Stop button.
                    let button_w = if running { 96.0 } else { 80.0 };
                    let room = ui.available_width() - button_w;
                    if room > 40.0 {
                        ui.scope(|ui| {
                            ui.set_max_width(room);
                            let note = match &off {
                                Some(why) => RichText::new(format!("{}  {why}", icon::PROHIBIT))
                                    .size(FS_SMALL)
                                    .color(p.yolk_text),
                                None => RichText::new(format!(
                                    "{}  sends schema + console of {}",
                                    icon::LOCK_SIMPLE,
                                    self.source_name(self.active)
                                ))
                                .size(FS_SMALL)
                                .color(p.text_faint),
                            };
                            ui.add(egui::Label::new(note).truncate());
                        });
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if running {
                            if ui.button(format!("{}  Stop", icon::STOP)).clicked() {
                                stop = true;
                            }
                            ui.spinner();
                        } else if w::primary_button(
                            ui,
                            !self.assistant.input.trim().is_empty() && off.is_none(),
                            icon::PAPER_PLANE_RIGHT,
                            "Send",
                        )
                        .clicked()
                            || (enter && off.is_none())
                        {
                            send = Some(std::mem::take(&mut self.assistant.input));
                        }
                    });
                });
            });

        if clear && !running && !self.assistant.messages.is_empty() {
            self.confirm_forget(confirm::Forget::Conversation);
        }
        if stop && let Some(j) = &self.assistant.job {
            j.stop();
        }
        if let Some(s) = send {
            self.ai_send(s);
        }
        if let Some((s, mode)) = insert {
            self.ai_insert(&s, mode);
        }
        if let Some(id) = review {
            self.open_proposals(Some(id));
        }
        if cli_login {
            self.cli_login_terminal(self.ai.cli);
        }
        if ai_settings {
            self.open_settings(Some(settings_page::Page::Ai));
        }
        if let Some(s) = run {
            self.ai_run(&s);
        }
        if let Some(map) = apply_gen.and_then(|i| {
            self.assistant
                .messages
                .get(i)
                .and_then(|m| m.generators.clone())
        }) {
            self.apply_generators(&map);
        }
        if let Some(i) = apply
            && let Some((spec, about)) = self
                .assistant
                .messages
                .get(i)
                .and_then(|m| m.chart.clone().map(|c| (c, m.about)))
        {
            self.apply_chart(&spec, about);
        }
    }

    // ------------------------------------------------------------ settings

    pub(super) fn assistant_settings(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        if let Some(rx) = &self.assistant.models_rx
            && let Ok(r) = rx.try_recv()
        {
            match r {
                Ok(m) => {
                    self.assistant.models_note = Some(format!("{} models", m.len()));
                    if self.ai.ollama_model.is_empty()
                        && let Some(first) = m.first()
                    {
                        self.ai.ollama_model = first.clone();
                    }
                    self.assistant.models = m;
                }
                Err(e) => self.assistant.models_note = Some(e),
            }
            self.assistant.models_rx = None;
        }
        let dim = |t: &str| RichText::new(t).color(p.text_dim);
        let small = |t: &str| RichText::new(t).size(FS_SMALL).color(p.text_faint);
        ui.label(dim("Provider"));
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut self.ai.provider,
                ProviderKind::Claude,
                format!("{}  Claude API", icon::SPARKLE),
            );
            ui.selectable_value(
                &mut self.ai.provider,
                ProviderKind::Ollama,
                format!("{}  Ollama (local)", icon::ROBOT),
            );
            ui.selectable_value(
                &mut self.ai.provider,
                ProviderKind::OpenAi,
                format!("{}  OpenAI-compatible", icon::PLUGS_CONNECTED),
            );
        });
        // X10: the agent CLIs (the user's own subscription).
        self.cli_picker(ui);
        ui.add_space(S1);
        match self.ai.provider {
            ProviderKind::Claude => {
                ui.label(dim("Model"));
                // X14: pick a known model, or type any model id.
                let at = ai::CLAUDE_MODELS
                    .iter()
                    .position(|m| *m == self.ai.claude_model.trim());
                let width = ui.available_width();
                w::combo_text(
                    ui,
                    "claude_model",
                    &mut self.ai.claude_model,
                    ai::CLAUDE_MODELS,
                    at,
                    width,
                    ai::DEFAULT_CLAUDE_MODEL,
                );
                ui.label(small(
                    "empty = claude-sonnet-5-5 (default); any model id can be typed",
                ));
                ui.add_space(S1);
                ui.label(dim("API key"));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.assistant.key_draft)
                            .password(true)
                            .hint_text(w::hint("sk-ant-…  (stored in the keychain)"))
                            .desired_width(ui.available_width() - 60.0),
                    );
                    if ui
                        .add_enabled(
                            !self.assistant.key_draft.trim().is_empty(),
                            egui::Button::new("Save"),
                        )
                        .clicked()
                    {
                        let key = std::mem::take(&mut self.assistant.key_draft);
                        let where_ = self.secrets.set(ai::ANTHROPIC_KEY_ID, key.trim());
                        self.assistant.key_note = Some(stored_note(where_));
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(small(self.assistant.key_note.as_deref().unwrap_or(
                        "never written to settings; falls back to ANTHROPIC_API_KEY",
                    )));
                    if ui
                        .add(egui::Button::new(small("remove")).frame(false))
                        .on_hover_text("delete the stored key")
                        .clicked()
                    {
                        self.secrets.delete(ai::ANTHROPIC_KEY_ID);
                        self.assistant.key_note = Some("removed".into());
                    }
                });
            }
            ProviderKind::Ollama => {
                ui.label(dim("Ollama URL"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.ai.ollama_url)
                        .hint_text(w::hint(ai::DEFAULT_OLLAMA_URL))
                        .desired_width(f32::INFINITY),
                );
                clear_text_note(ui, &self.ai.ollama_url);
                ui.label(dim("Model"));
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("ollama_model")
                        .selected_text(if self.ai.ollama_model.is_empty() {
                            "pick a model".to_owned()
                        } else {
                            self.ai.ollama_model.clone()
                        })
                        .width(ui.available_width() - 40.0)
                        .show_ui(ui, |ui| {
                            for m in &self.assistant.models {
                                ui.selectable_value(&mut self.ai.ollama_model, m.clone(), m);
                            }
                        });
                    let busy = self.assistant.models_rx.is_some();
                    if w::icon_button_enabled(
                        ui,
                        !busy && !self.ai_offline_demo(),
                        icon::ARROWS_CLOCKWISE,
                        "list installed models (/api/tags)",
                    )
                    .clicked()
                    {
                        let (tx, rx) = std::sync::mpsc::channel();
                        let url = self.ai.ollama_url.clone();
                        let ctx = ui.ctx().clone();
                        crate::logging::spawn("ollama-models", move || {
                            // Settings may be closed meanwhile (receiver gone): nothing to tell.
                            let _ = tx.send(
                                ai::ollama::list_models_blocking(
                                    crate::driver::runtime().handle(),
                                    &url,
                                )
                                .map_err(|e| e.to_string()),
                            );
                            ctx.request_repaint();
                        });
                        self.assistant.models_rx = Some(rx);
                    }
                });
                ui.label(small(
                    self.assistant
                        .models_note
                        .as_deref()
                        .unwrap_or("runs on this machine; works offline"),
                ));
            }
            ProviderKind::OpenAi => {
                ui.label(dim("Base URL"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.ai.openai_url)
                        .hint_text(w::hint(
                            "http://127.0.0.1:1234/v1  (…/v1/chat/completions is called)",
                        ))
                        .desired_width(f32::INFINITY),
                );
                clear_text_note(ui, &self.ai.openai_url);
                ui.label(dim("Model"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.ai.openai_model)
                        .hint_text(w::hint("the model name the server expects"))
                        .desired_width(f32::INFINITY),
                );
                ui.label(dim("API key (optional)"));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.assistant.key_draft)
                            .password(true)
                            .hint_text(w::hint(
                                "bearer key, if the server wants one (stored in the keychain)",
                            ))
                            .desired_width(ui.available_width() - 60.0),
                    );
                    if ui
                        .add_enabled(
                            !self.assistant.key_draft.trim().is_empty(),
                            egui::Button::new("Save"),
                        )
                        .clicked()
                    {
                        let key = std::mem::take(&mut self.assistant.key_draft);
                        let where_ = self.secrets.set(ai::OPENAI_KEY_ID, key.trim());
                        self.assistant.key_note = Some(stored_note(where_));
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(small(
                        self.assistant
                            .key_note
                            .as_deref()
                            .unwrap_or("never written to settings; local servers need none"),
                    ));
                    if ui
                        .add(egui::Button::new(small("remove")).frame(false))
                        .on_hover_text("delete the stored key")
                        .clicked()
                    {
                        self.secrets.delete(ai::OPENAI_KEY_ID);
                        self.assistant.key_note = Some("removed".into());
                    }
                });
                ui.checkbox(
                    &mut self.ai.openai_tools,
                    "tool calling (turned off automatically when the server answers 400 about tools)",
                );
            }
            ProviderKind::AgentCli => self.cli_settings(ui),
        }
        ui.add_space(S1);
        ui.label(dim("System prompt (empty = built-in)"));
        ui.add(
            egui::TextEdit::multiline(&mut self.ai.system_prompt)
                .hint_text(w::hint(clip(ai::DEFAULT_SYSTEM, 110)))
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
        ui.checkbox(
            &mut self.ai.share_sample_rows,
            "share sample rows (columns + first 5 rows; off = the agent's run_query sends column names + row count only)",
        );
        ui.label(small(
            "Sent each turn: dialect, schema summary, console text or selection, last error. Never host, user or password.",
        ));
        // X9 (4): the agent loop.
        ui.add_space(S2);
        ui.checkbox(
            &mut self.ai.agent_tools,
            "let the assistant read the database (list_tables, describe_table, run_query, explain, get_erd, propose_change)",
        );
        ui.add_enabled_ui(self.ai.agent_tools, |ui| {
            ui.horizontal(|ui| {
                ui.label(dim("Max rounds"));
                ui.add(egui::DragValue::new(&mut self.ai.max_rounds).range(1..=20));
                ui.label(dim("Token budget per question"));
                ui.add(
                    egui::DragValue::new(&mut self.ai.token_budget)
                        .range(1_000..=1_000_000)
                        .speed(1000),
                );
            });
        });
        ui.label(small(
            "Tools are read-only (the sessions are read-only too). Changes come back as proposals or SQL blocks; only a click in DBreak applies them.",
        ));
        // X9 (4): the effective privacy per data source.
        ui.add_space(S2);
        ui.label(dim(
            "Privacy per data source (change it in the source's settings)",
        ));
        egui::Grid::new("ai_privacy_grid")
            .num_columns(3)
            .spacing([S3, 2.0])
            .show(ui, |ui| {
                for s in &self.sources {
                    let pv = s.ds.ai_privacy();
                    ui.label(RichText::new(&s.ds.name).color(sources::src_color(&s.ds)));
                    ui.label(
                        RichText::new(format!(
                            "{}{}",
                            pv.label(),
                            if s.ds.ai.privacy.is_none() {
                                " (group default)"
                            } else {
                                ""
                            }
                        ))
                        .color(if pv == wsp::AiPrivacy::Nothing {
                            p.danger
                        } else {
                            p.text
                        }),
                    );
                    ui.label(small(pv.help()));
                    ui.end_row();
                }
            });
    }
}

/// Where a saved key went (same rules for every provider key).
fn stored_note(where_: crate::secrets::Stored) -> String {
    match where_ {
        crate::secrets::Stored::Keychain => "saved in the OS keychain".into(),
        crate::secrets::Stored::File => "saved in the master password file".into(),
        crate::secrets::Stored::Pending => {
            "kept in memory; saved once the master password file is unlocked".into()
        }
        crate::secrets::Stored::Session => "kept for this session only (no keychain)".into(),
        crate::secrets::Stored::Nothing => "removed".into(),
    }
}

/// Why the assistant's Run is disabled for `sql` on `ds`: any write
/// statement while the source is guarded (prod / read-only) and writes are
/// not allowed for now.
fn run_blocked(ds: &DataSource, writes_open: bool, sql: &str) -> Option<String> {
    if writes_open {
        return None;
    }
    let d = db::dialect(ds.kind);
    let writes = sql::split(d.flavor(), sql)
        .iter()
        .any(|st| !d.is_read(&st.text));
    writes.then(|| {
        format!(
            "{} is {}: write statements cannot be run from the assistant. Insert it into the console and allow writes there if you mean it.",
            ds.name,
            if ds.group == Group::Prod {
                "prod"
            } else {
                "read-only"
            }
        )
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum InsertMode {
    Caret,
    Replace,
    End,
}

/// "Apply chart" under a reply that proposes one.
fn chart_button(ui: &mut egui::Ui, about: bool) -> bool {
    ui.add_space(S1);
    ui.button(format!("{}  Apply chart", icon::CHART_BAR))
        .on_hover_text(if about {
            "open this chart on the result you asked about"
        } else {
            "open this chart on the result in front"
        })
        .clicked()
}

/// A choice in the header's model menu, applied after the menu is drawn.
/// Under a provider's URL: what is sent there can be read on the way.
fn clear_text_note(ui: &mut egui::Ui, url: &str) {
    if ai::sent_in_the_clear(url) {
        ui.label(
            RichText::new(
                "http:// to another machine: questions, schema and the key travel unencrypted. \
                 Use https:// unless you trust the network.",
            )
            .size(FS_SMALL)
            .color(pal(ui).yolk_text),
        );
    }
}

type ModelPick = Box<dyn FnOnce(&mut ai::AiSettings)>;

/// The header model menu's popup id (demos open it).
pub(super) fn model_menu_id() -> egui::Id {
    egui::Id::unique("assistant_model_menu")
}

/// The agent CLI's "not logged in / login expired" error (its wording in
/// `AgentCli::run_blocking`).
fn is_login_error(e: &str) -> bool {
    e.contains("is not logged in (or its login expired)")
}

/// One chat message, with the actions of a reply that proposes SQL.
fn message(
    ui: &mut egui::Ui,
    m: &mut Msg,
    run_blocked: Option<String>,
    has_selection: bool,
    insert: &mut Option<(String, InsertMode)>,
    run: &mut Option<String>,
    review: &mut Option<String>,
) {
    let p = pal(ui);
    match m.role {
        Role::User => {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                Frame::new()
                    .fill(p.surface2)
                    .corner_radius(CornerRadius::same(tokens::RADIUS))
                    .inner_margin(Margin::symmetric(S3 as i8, S2 as i8))
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width() * 0.85);
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            let t = m.shown.as_deref().unwrap_or(&m.text);
                            ui.add(egui::Label::new(RichText::new(t).color(p.text)).wrap());
                        });
                    });
            });
        }
        Role::Assistant => {
            if let Some(chip) = &m.chip {
                // X11: wraps in a narrow leaf (a line that does not would
                // widen the whole chat past the leaf's edge).
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{}  {chip}", icon::DATABASE))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    )
                    .wrap(),
                )
                .on_hover_text("what was sent with this question");
            }
            let mut prev = 0;
            for card in &mut m.tools {
                let at = card.at.min(m.text.len());
                if at >= prev && m.text.is_char_boundary(at) {
                    reply_text(ui, &m.text[prev..at]);
                    prev = at;
                }
                if let Some(id) = tool_card(ui, card) {
                    *review = Some(id);
                }
            }
            reply_text(ui, m.text.get(prev..).unwrap_or(""));
            if m.streaming {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new("thinking…")
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                });
            }
            if let Some(e) = &m.error {
                w::callout(ui, p.danger, p.danger_bg, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(e).color(p.text));
                });
            }
            if let Some(sql) = &m.sql {
                ui.add_space(S1);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button(format!("{}  Insert into console", icon::ARROW_SQUARE_IN))
                        .on_hover_text("at the caret; nothing runs")
                        .clicked()
                    {
                        *insert = Some((sql.clone(), InsertMode::Caret));
                    }
                    if ui
                        .add_enabled(
                            has_selection,
                            egui::Button::new(format!("{}  Replace selection", icon::SWAP)),
                        )
                        .on_disabled_hover_text("select text in the console first")
                        .clicked()
                    {
                        *insert = Some((sql.clone(), InsertMode::Replace));
                    }
                    let can_run = run_blocked.is_none();
                    let r = w::primary_button(ui, can_run, icon::PLAY, "Run");
                    let r = match &run_blocked {
                        Some(why) => r.on_disabled_hover_text(why),
                        None => r.on_hover_text(
                            "adds it to the console and runs it there (prod guard applies)",
                        ),
                    };
                    if r.clicked() && can_run {
                        *run = Some(sql.clone());
                    }
                });
                if let Some(why) = &run_blocked {
                    ui.label(
                        RichText::new(format!("{}  {why}", icon::LOCK_SIMPLE))
                            .size(FS_SMALL)
                            .color(p.danger),
                    );
                }
            }
            let mut foot = Vec::new();
            if let Some(u) = m.usage {
                foot.push(format!(
                    "{} in · {} out tokens",
                    with_commas(u.input_tokens as usize),
                    with_commas(u.output_tokens as usize)
                ));
            }
            if let Some(ms) = m.ms {
                foot.push(if ms >= 1000 {
                    format!("{:.1} s", ms as f64 / 1000.0)
                } else {
                    format!("{ms} ms")
                });
            }
            if !m.model.is_empty() {
                foot.push(m.model.clone());
            }
            foot.extend(m.notes.iter().cloned());
            if !foot.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(foot.join(" · "))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    )
                    .wrap(),
                );
            }
        }
    }
}

/// Prose and code blocks of (part of) a reply.
fn reply_text(ui: &mut egui::Ui, text: &str) {
    let p = pal(ui);
    for seg in ai::segments(text) {
        match seg {
            ai::Segment::Text(t) => {
                ui.label(RichText::new(t).color(p.text));
            }
            ai::Segment::Code { body, .. } => code_block(ui, &body),
        }
    }
}

fn code_block(ui: &mut egui::Ui, body: &str) {
    let p = pal(ui);
    Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(tokens::RADIUS))
        .inner_margin(Margin::symmetric(S3 as i8, S2 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let font = TextStyle::Monospace.resolve(ui.style());
            let mut job = highlight(crate::format::Flavor::default(), body, font, p);
            // Wrap long lines instead of widening the chat.
            job.wrap.max_width = ui.available_width();
            job.wrap.break_anywhere = true;
            ui.add(egui::Label::new(job).selectable(true).wrap());
        });
}

/// Cells of a tool card's row preview.
const CARD_SHOW_ROWS: usize = 8;

/// X9 (4): one tool call: what ran, with which arguments, how long it took
/// and what came back (rows, or the error). Collapsed by default. A queued
/// `propose_change` gets a Review button: Some(proposal id) when clicked.
fn tool_card(ui: &mut egui::Ui, c: &mut ToolCard) -> Option<String> {
    let p = pal(ui);
    let mut review = None;
    let proposal = c
        .out
        .as_ref()
        .filter(|o| c.name == "propose_change" && !o.is_error)
        .and_then(|o| serde_json::from_str::<serde_json::Value>(&o.for_model).ok())
        .and_then(|v| v["proposal_id"].as_str().map(str::to_owned));
    let (status, col) = match &c.out {
        None => ("running…".to_owned(), p.text_faint),
        Some(o) if o.is_error => (clip(&o.summary, 90), p.danger),
        Some(o) => (o.summary.clone(), p.text_dim),
    };
    let ms = c.ms.map(|ms| format!(" · {ms} ms")).unwrap_or_default();
    // X11: the one-line title is clipped to the leaf (about 6.5 px a
    // character at the small size), never wider than the chat.
    let room = ((ui.available_width() - 90.0) / 6.5).max(12.0) as usize;
    let title = RichText::new(clip(
        &format!("{}  {} · {status}{ms}", icon::WRENCH, c.name),
        room,
    ))
    .size(FS_SMALL)
    .color(col);
    Frame::new()
        .fill(p.surface2)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(tokens::RADIUS))
        .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut rows_scroll = None;
            let header = egui::CollapsingHeader::new(title)
                .id_salt(("tool_card", &c.id))
                .default_open(c.open)
                .show(ui, |ui| {
                    let args = c.input.as_object();
                    if let Some(sql) = args.and_then(|a| a.get("sql")).and_then(|v| v.as_str()) {
                        code_block(ui, sql);
                    }
                    let rest: Vec<String> = args
                        .map(|a| {
                            a.iter()
                                .filter(|(k, _)| k.as_str() != "sql")
                                .map(|(k, v)| {
                                    format!("{k} = {}", v.as_str().map_or_else(|| v.to_string(), str::to_owned))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if !rest.is_empty() {
                        ui.label(
                            RichText::new(rest.join(" · "))
                                .monospace()
                                .size(FS_SMALL)
                                .color(p.text_dim),
                        );
                    }
                    let Some(o) = &c.out else { return };
                    if o.is_error {
                        ui.label(RichText::new(&o.for_model).size(FS_SMALL).color(p.danger));
                    }
                    if let Some(rows) = &o.shown
                        && !rows.columns.is_empty()
                    {
                        let shown = egui::ScrollArea::horizontal()
                            .id_salt(("tool_rows", &c.id))
                            .show(ui, |ui| {
                                egui::Grid::new(("tool_grid", &c.id))
                                    .striped(true)
                                    .spacing([S3, 2.0])
                                    .show(ui, |ui| {
                                        for h in &rows.columns {
                                            ui.label(
                                                RichText::new(h)
                                                    .monospace()
                                                    .size(FS_SMALL)
                                                    .family(semibold()),
                                            );
                                        }
                                        ui.end_row();
                                        for r in rows.rows.iter().take(CARD_SHOW_ROWS) {
                                            for v in r {
                                                let (t, c) = match v {
                                                    Some(v) => (clip(v, 40), p.text),
                                                    None => ("NULL".into(), p.text_faint),
                                                };
                                                ui.label(
                                                    RichText::new(t).monospace().size(FS_SMALL).color(c),
                                                );
                                            }
                                            ui.end_row();
                                        }
                                    });
                            });
                        rows_scroll = Some(shown.id);
                        if rows.rows.len() > CARD_SHOW_ROWS {
                            ui.label(
                                RichText::new(format!("+{} more rows", rows.rows.len() - CARD_SHOW_ROWS))
                                    .size(FS_SMALL)
                                    .color(p.text_faint),
                            );
                        }
                    }
                    if o.withheld {
                        ui.label(
                            RichText::new(format!(
                                "{}  rows shown here only: not sent to the model (privacy: schema only)",
                                icon::LOCK_SIMPLE
                            ))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
                    }
                });
            c.ui_card.collapsing(header.header_response.id);
            if let Some(id) = rows_scroll {
                c.ui_rows.scroll(id);
            }
            if let Some(id) = &proposal
                && ui
                    .button(format!("{}  Review proposed changes…", icon::LIGHTBULB))
                    .on_hover_text("Nothing has run: review, then apply or discard")
                    .clicked()
            {
                review = Some(id.clone());
            }
        });
    ui.add_space(S1);
    review
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply_with_card(n: usize) -> Msg {
        let mut m = Msg::user(format!("reply {n}"));
        m.role = Role::Assistant;
        m.tools.push(ToolCard {
            id: format!("t{n}"),
            name: "run_query".into(),
            input: serde_json::Value::Null,
            at: 0,
            ms: Some(1),
            out: Some(ai::agent::ToolOutput {
                for_model: "x".repeat(10_000),
                summary: "50 rows".into(),
                shown: Some(ai::agent::ShownRows {
                    columns: vec!["id".into()],
                    rows: vec![vec![Some("1".into())]; 50],
                }),
                ..Default::default()
            }),
            open: false,
            ui_card: egui_gc::Ids::default(),
            ui_rows: egui_gc::Ids::default(),
        });
        // As drawn: the card's header and its rows' scroll area.
        m.tools[0].ui_card.collapsing(egui::Id::unique(("card", n)));
        m.tools[0].ui_rows.scroll(egui::Id::unique(("rows", n)));
        m
    }

    #[test]
    fn the_chat_keeps_forty_messages_and_strips_old_cards() {
        let mut a = Assistant::default();
        for i in 0..25 {
            a.push(Msg::user(format!("question {i}")));
            a.push(reply_with_card(i));
        }
        assert_eq!(a.messages.len(), MAX_MESSAGES);
        assert_eq!(a.messages[0].text, "question 5");
        let full: Vec<bool> = a
            .messages
            .iter()
            .filter(|m| m.role == Role::Assistant)
            .map(|m| m.tools[0].out.as_ref().unwrap().shown.is_some())
            .collect();
        assert_eq!(full.iter().filter(|f| **f).count(), FULL_CARD_REPLIES);
        assert!(full[full.len() - FULL_CARD_REPLIES..].iter().all(|f| *f));
        let old = a.messages[1].tools[0].out.as_ref().unwrap();
        assert!(old.for_model.is_empty());
        assert_eq!(old.summary, "50 rows");
        // Stripped cards hand their rows' egui state over for removal,
        // dropped cards all of it; full cards keep theirs.
        assert!(a.messages[1].tools[0].ui_rows.is_empty());
        assert!(!a.messages[1].tools[0].ui_card.is_empty());
        assert!(!a.messages.last().unwrap().tools[0].ui_rows.is_empty());
        assert!(!a.gc.is_empty());
        let ctx = egui::Context::default();
        let dropped = egui::Id::unique(("card", 0));
        egui::collapsing_header::CollapsingState::load_with_default_open(&ctx, dropped, true)
            .store(&ctx);
        a.gc.forget(&ctx);
        assert!(a.gc.is_empty());
        assert!(egui::collapsing_header::CollapsingState::load(&ctx, dropped).is_none());

        // Only the recent turns go to the model, starting with a question.
        let turns = a.turns();
        assert_eq!(turns.len(), SENT_MESSAGES);
        assert_eq!(turns[0].role, Role::User);
        assert_eq!(turns.last().unwrap().text, "reply 24");
        a.push(Msg::user("one more".into()));
        let turns = a.turns();
        assert_eq!(turns.len(), SENT_MESSAGES - 1);
        assert_eq!(turns[0].role, Role::User);

        a.clear();
        assert!(a.messages.is_empty());
        assert!(!a.gc.is_empty(), "the cleared cards' state goes next frame");
    }

    #[test]
    fn run_is_blocked_only_for_writes_on_guarded_sources() {
        let ds = DataSource {
            name: "shop-prod".into(),
            group: Group::Prod,
            ..Default::default()
        };
        assert!(run_blocked(&ds, false, "select * from menu limit 5;").is_none());
        let why = run_blocked(&ds, false, "create index i on orders (menu_id);").unwrap();
        assert!(why.contains("shop-prod is prod"));
        assert!(run_blocked(&ds, false, "select 1; delete from orders;").is_some());
        // Writes allowed for a while (the guard's "allow writes"): not blocked.
        assert!(run_blocked(&ds, true, "delete from orders;").is_none());
    }
}

/// The error the quick asks are about.
struct LastError {
    error: String,
    sql: String,
    privacy: wsp::AiPrivacy,
}

/// A database error as AI privacy allows: none under `nothing`, quoted
/// code only (review H18) under `schema_only` or while sample rows are not
/// shared (reviews #5, #45, G-15).
fn private_error(privacy: wsp::AiPrivacy, share_rows: bool, err: &str) -> Option<String> {
    if !privacy.schema() {
        return None;
    }
    Some(if privacy.rows() && share_rows {
        err.to_owned()
    } else {
        sql::withheld_error(err)
    })
}

/// A query plan as AI privacy allows: none under `nothing`, the planner's
/// row / cost estimates hidden under `schema_only` (review #45).
pub(super) fn private_plan(privacy: wsp::AiPrivacy, raw: &str) -> Option<String> {
    if !privacy.schema() {
        return None;
    }
    Some(if privacy.rows() {
        raw.to_owned()
    } else {
        sql::strip_estimates(raw)
    })
}

#[cfg(test)]
mod privacy_tests {
    use super::*;

    /// Review M7: a result keeps its own source's rule when its console is
    /// bound to a more open one.
    #[test]
    fn a_result_keeps_the_privacy_of_its_source() {
        let ctx = egui::Context::default();
        let mut a = DBreakApp::new_with(&ctx, "test".into(), true, false);
        for (id, p) in [
            ("prod", wsp::AiPrivacy::Nothing),
            ("dev", wsp::AiPrivacy::SchemaAndSamples),
        ] {
            let mut ds = DataSource {
                id: id.into(),
                name: id.into(),
                ..Default::default()
            };
            ds.ai.privacy = Some(p);
            a.sources.push(SourceState::new(ds, true, &ctx));
        }
        a.consoles[a.active].source = "dev".into();
        let mut t = ResultTab {
            title: "t".into(),
            ..Default::default()
        };
        t.error = Some("6789".into());
        for (source, want) in [
            ("prod", wsp::AiPrivacy::Nothing),
            ("gone", wsp::AiPrivacy::Nothing),
            ("dev", wsp::AiPrivacy::SchemaAndSamples),
        ] {
            t.source_id = source.into();
            assert_eq!(a.tab_privacy(&t), want, "{source}");
        }
    }

    #[test]
    fn quick_asks_follow_ai_privacy() {
        let err = r#"invalid input syntax for type integer: "123-45-6789""#;
        assert_eq!(private_error(wsp::AiPrivacy::Nothing, true, err), None);
        let e = private_error(wsp::AiPrivacy::SchemaOnly, true, err).unwrap();
        assert!(!e.contains("6789"), "{e}");
        let e = private_error(wsp::AiPrivacy::SchemaAndSamples, false, err).unwrap();
        assert!(!e.contains("6789"), "{e}");
        assert_eq!(
            private_error(wsp::AiPrivacy::SchemaAndSamples, true, err).unwrap(),
            err
        );
        let plan = "Index Scan using users_email on users  (cost=0.29..8.30 rows=1 width=40)";
        assert_eq!(private_plan(wsp::AiPrivacy::Nothing, plan), None);
        let p = private_plan(wsp::AiPrivacy::SchemaOnly, plan).unwrap();
        assert!(p.contains("rows=?") && !p.contains("rows=1"), "{p}");
        assert_eq!(
            private_plan(wsp::AiPrivacy::SchemaAndSamples, plan).unwrap(),
            plan
        );
    }
}
