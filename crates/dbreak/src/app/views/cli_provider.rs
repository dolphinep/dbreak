//! X10: the Assistant through an agent CLI on the user's subscription
//! (Claude Code, Codex CLI, GitHub Copilot CLI, Gemini CLI). DBreak starts
//! the CLI the user installed and logged in to; it never reads, stores or
//! forwards that login. For each question with tools allowed, a per-run
//! MCP server (127.0.0.1, random port, random bearer) serves the agent
//! tools bound to the console's source; it stops when the answer ends.
//!
//! Demo and screenshot runs never start a real CLI: `assistant-cli` and
//! `settings-ai-cli` use fake scripts in `$TMPDIR/dbreak-demo-cli/` that
//! replay the recorded streams in `dbreak-ai/tests/fixtures/`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use egui::RichText;

use super::*;
use crate::ai::ProviderKind;
use crate::ai::agent_cli::{self as cli, AgentCli, CliKind, detect};

/// Settings → AI state for the CLIs (not saved).
#[derive(Default)]
pub(super) struct CliUi {
    pub status: HashMap<CliKind, detect::Status>,
    pub checking: Option<(CliKind, Receiver<detect::Status>)>,
}

impl DBreakApp {
    /// The demo runs' fake CLIs (written once per run; never a real one).
    #[cfg(feature = "demo")]
    fn cli_demo_dir(&self) -> PathBuf {
        let dir = std::env::temp_dir().join("dbreak-demo-cli");
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(&dir)?;
            let stream = dir.join("claude-stream.jsonl");
            std::fs::write(&stream, cli::fixture(CliKind::ClaudeCode))?;
            let scripts = [
                (
                    "claude",
                    format!(
                        "case \"$1\" in\n  --version) echo '2.1.0 (Claude Code)';;\n  auth) echo '{{\"loggedIn\": true, \"authMethod\": \"claude.ai\"}}';;\n  *) cat > /dev/null; while IFS= read -r l; do printf '%s\\n' \"$l\"; sleep 0.05; done < '{}';;\nesac",
                        stream.display()
                    ),
                ),
                (
                    "codex",
                    "case \"$1\" in\n  --version) echo 'codex-cli 0.174.0';;\n  login) echo 'Not logged in'; exit 1;;\n  *) exit 1;;\nesac".to_owned(),
                ),
                (
                    "gemini",
                    "case \"$1\" in\n  --version) echo '0.46.0';;\n  *) exit 1;;\nesac".to_owned(),
                ),
            ];
            for (name, body) in scripts {
                let p = dir.join(name);
                std::fs::write(&p, format!("#!/bin/sh\n{body}\n"))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700))?;
                }
            }
            Ok(())
        };
        write().log_warn("write the demo CLI scripts");
        dir
    }

    /// The program for `kind`: demo scripts in demo runs, else the
    /// override from Settings, else PATH and the usual folders.
    fn cli_program(&self, kind: CliKind) -> Option<PathBuf> {
        #[cfg(feature = "demo")]
        if self.demo.is_some() || self.screenshot_path.is_some() {
            let p = self.cli_demo_dir().join(kind.programs()[0]);
            return p.is_file().then_some(p);
        }
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let path = std::env::var("PATH").ok();
        detect::find(
            kind,
            self.ai.cli_programs.get(kind.id()).map(String::as_str),
            path.as_deref(),
            home.as_deref(),
        )
    }

    /// Settings → AI's config folder for `kind` (`CLAUDE_CONFIG_DIR`, …);
    /// never in demo runs (their fake CLIs need none).
    pub(super) fn cli_config_dir(&self, kind: CliKind) -> Option<PathBuf> {
        if self.demo.is_some() || self.screenshot_path.is_some() {
            return None;
        }
        self.ai
            .cli_config_dirs
            .get(kind.id())
            .map(|d| d.trim())
            .filter(|d| !d.is_empty())
            .map(dbreak_config::env::expand_home)
    }

    /// The `--model` picked for `kind`; `None` = the CLI's default.
    pub(super) fn cli_model(&self, kind: CliKind) -> Option<String> {
        self.ai
            .cli_models
            .get(kind.id())
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty())
    }

    /// "Claude Code · opus" / "Claude Code · subscription" for the header.
    pub(super) fn cli_label(&self) -> String {
        match self.cli_model(self.ai.cli) {
            Some(m) => format!("{} · {m}", self.ai.cli.label()),
            None => format!("{} · subscription", self.ai.cli.label()),
        }
    }

    /// Whether a question goes to an agent CLI. Demo and screenshot runs
    /// only ever use the `assistant-cli` replay.
    pub(super) fn ai_cli_run(&self) -> bool {
        self.ai.provider == ProviderKind::AgentCli
            && (self.demo.is_none() && self.screenshot_path.is_none()
                || self.demo.as_deref() == Some("assistant-cli"))
    }

    /// The provider for the picked CLI, without tools (inline edit, index
    /// advice and plain questions use it like this).
    pub(super) fn ai_agent_cli(&self) -> Result<AgentCli, String> {
        let kind = self.ai.cli;
        if kind.off_by_default() && !self.ai.cli_gemini {
            return Err(format!(
                "{} is off: switch it on in Settings → AI after reading the warning",
                kind.label()
            ));
        }
        let program = self.cli_program(kind).ok_or_else(|| {
            format!(
                "{} not found: install it ({}) or set its program path in Settings → AI",
                kind.label(),
                kind.install_hint()
            )
        })?;
        let mut c = AgentCli::new(kind, program);
        c.max_turns = self.ai.max_rounds.clamp(1, 20);
        c.timeout = std::time::Duration::from_secs(self.ai.cli_timeout_s.clamp(30, 3600));
        c.model = self.cli_model(kind);
        c.config_dir = self.cli_config_dir(kind);
        if self.persist {
            // Review #54: run folders under the owner-only config root.
            c.scratch = Some(
                crate::workspace::private_dir("agent")
                    .map_err(|e| format!("agent CLI: scratch folder: {e}"))?,
            );
        }
        Ok(c)
    }

    /// Give `c` DBreak's tools for one run: a per-run MCP server bound to
    /// the console's source. `Err` says why there are none this time.
    pub(super) fn ai_cli_tools(&mut self, c: AgentCli) -> (AgentCli, Result<(), String>) {
        if self.demo.is_some() || self.screenshot_path.is_some() {
            // Never a listener in demo runs: the replay has its tool calls.
            return (c, Err("demo replay".into()));
        }
        let tools = match self.ai_tool_target() {
            Ok((db, source)) => Arc::new(crate::mcp::agent::AgentTools {
                db,
                source,
                share_rows: self.ai.share_sample_rows,
                via: "agent-cli",
            }),
            Err(e) => return (c, Err(e)),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let log_tx = self.mcp.log_tx.clone();
        let ctx = self.ctx.clone();
        let log: crate::mcp::server::LogFn = Arc::new(move |line: String| {
            log_tx.send(format!("agent CLI {line}")).ok();
            ctx.request_repaint();
        });
        match crate::mcp::server::HttpServer::start_agent(tools, tx, log) {
            Ok((srv, bearer)) => {
                let url = srv.url();
                self.log(
                    format!("assistant: per-run MCP server on {url} (stops with the answer)"),
                    false,
                );
                let ep = cli::McpEndpoint { url, bearer };
                (c.with_tools(ep, rx, Box::new(srv)), Ok(()))
            }
            Err(e) => (c, Err(format!("MCP server: {e}"))),
        }
    }

    /// Ask in the background how `kind` is installed / logged in.
    fn cli_refresh(&mut self, kind: CliKind) {
        if self.assistant.cli.checking.is_some() {
            return;
        }
        let program = self.cli_program(kind);
        let config = self.cli_config_dir(kind);
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        crate::logging::spawn("agent-cli-status", move || {
            let st = match program {
                Some(p) => detect::check_program(kind, p, config.as_deref()),
                None => detect::Status {
                    program: None,
                    version: None,
                    login: detect::Login::Unknown("not installed".into()),
                },
            };
            tx.send(st).ok();
            ctx.request_repaint();
        });
        self.assistant.cli.checking = Some((kind, rx));
    }

    fn cli_poll(&mut self) {
        if let Some((kind, rx)) = &self.assistant.cli.checking
            && let Ok(st) = rx.try_recv()
        {
            let kind = *kind;
            self.assistant.cli.status.insert(kind, st);
            self.assistant.cli.checking = None;
        }
    }

    /// Open a Terminal tab with the login command typed in, not run.
    pub(super) fn cli_login_terminal(&mut self, kind: CliKind) {
        let cmd = match self
            .ai
            .cli_programs
            .get(kind.id())
            .filter(|p| !p.trim().is_empty())
        {
            Some(p) => {
                let rest = kind
                    .login_command()
                    .split_once(' ')
                    .map(|(_, r)| format!(" {r}"))
                    .unwrap_or_default();
                format!("'{}'{rest}", p.replace('\'', "'\\''"))
            }
            None => kind.login_command().to_owned(),
        };
        // The same config folder the Assistant's runs use, so the login
        // lands where DBreak looks for it.
        let cmd = match self.cli_config_dir(kind) {
            Some(d) => format!(
                "{}='{}' {cmd}",
                kind.config_env(),
                d.to_string_lossy().replace('\'', "'\\''")
            ),
            // No folder set: the default one, even if the shell inherited
            // the variable (a terminal app that sets it for its own tabs).
            None => format!("env -u {} {cmd}", kind.config_env()),
        };
        let before = self.term.tabs.len();
        self.spawn_term(termview::TermSpec {
            label: format!("{} login", kind.label()),
            cwd: self.terminal_dir(),
            env: Vec::new(),
            type_in: Vec::new(),
            shell: None,
            args: None,
            prod: false,
        });
        if self.term.tabs.len() > before
            && let Some(t) = self.term.tabs.last()
        {
            // Typed, not run: the user presses Enter and logs in with the
            // CLI itself. DBreak never sees what happens there.
            t.term.write(cmd.as_bytes());
            self.log(
                format!("assistant: typed `{cmd}` in a new terminal (press Enter to log in)"),
                false,
            );
        }
        // Ask again once the user is back.
        self.assistant.cli.status.remove(&kind);
    }

    /// Settings → AI, provider "Agent CLI": picker, status, path, warning.
    pub(super) fn cli_settings(&mut self, ui: &mut egui::Ui) {
        self.cli_poll();
        let p = pal(ui);
        let dim = |t: &str| RichText::new(t).color(p.text_dim);
        let small = |t: &str| RichText::new(t).size(FS_SMALL).color(p.text_faint);
        let kind = self.ai.cli;
        if !self.assistant.cli.status.contains_key(&kind) && self.assistant.cli.checking.is_none() {
            self.cli_refresh(kind);
        }
        ui.label(dim("Status"));
        let mut login = false;
        let mut refresh = false;
        ui.horizontal(|ui| {
            let checking = self
                .assistant
                .cli
                .checking
                .as_ref()
                .is_some_and(|(k, _)| *k == kind);
            let (text, color, want_login) = match self.assistant.cli.status.get(&kind) {
                _ if checking => ("checking…".to_owned(), p.text_dim, false),
                None => ("not checked yet".to_owned(), p.text_dim, false),
                Some(st) => {
                    let color = match (&st.program, &st.login) {
                        (None, _) => p.danger,
                        (Some(_), detect::Login::LoggedIn(_)) => p.success,
                        (Some(_), detect::Login::NotLoggedIn) => p.danger,
                        (Some(_), detect::Login::Unknown(_)) => p.text_dim,
                    };
                    let want = st.program.is_some()
                        && !matches!(st.login, detect::Login::LoggedIn(_));
                    (st.line(kind), color, want)
                }
            };
            ui.label(RichText::new(format!("{}  {text}", icon::CIRCLE)).color(color));
            refresh = w::icon_button_enabled(
                ui,
                !checking,
                icon::ARROWS_CLOCKWISE,
                "check again (runs `--version` and the CLI's own status command; never logs in)",
            )
            .clicked();
            if want_login {
                login = ui
                    .button(format!("{}  Log in in Terminal", icon::TERMINAL_WINDOW))
                    .on_hover_text(format!(
                        "opens a Terminal tab with `{}` typed in; you press Enter and log in with the CLI itself",
                        kind.login_command()
                    ))
                    .clicked();
            }
        });
        // Back from a terminal (the window got the focus again) while not
        // logged in: ask again, so a login done meanwhile shows up.
        let focused = ui.input(|i| i.focused);
        let was = ui.ctx().data_mut(|d| {
            let slot = d.get_temp_mut_or(egui::Id::unique("cli_settings_focused"), focused);
            std::mem::replace(slot, focused)
        });
        let logged_in = |st: Option<&detect::Status>| {
            st.is_some_and(|s| matches!(s.login, detect::Login::LoggedIn(_)))
        };
        if focused && !was && !logged_in(self.assistant.cli.status.get(&kind)) {
            refresh = true;
        }
        if self
            .assistant
            .cli
            .status
            .get(&kind)
            .is_some_and(|s| s.program.is_some() && !logged_in(Some(s)))
        {
            ui.label(small(&login_folder_hint(
                kind,
                self.cli_config_dir(kind).as_deref(),
                std::env::var_os(kind.config_env()).is_some() && self.demo.is_none(),
            )));
        }
        if refresh {
            self.assistant.cli.status.remove(&kind);
            self.cli_refresh(kind);
        }
        if login {
            self.cli_login_terminal(kind);
        }
        ui.add_space(S1);
        ui.label(dim("Program path (empty = found on PATH)"));
        let found = self
            .assistant
            .cli
            .status
            .get(&kind)
            .and_then(|s| s.program.as_ref())
            .map(|p| {
                // Demo shots show no machine-specific folder.
                if self.demo.is_some() || self.screenshot_path.is_some() {
                    format!("$TMPDIR/dbreak-demo-cli/{}", kind.programs()[0])
                } else {
                    p.display().to_string()
                }
            })
            .unwrap_or_else(|| kind.programs()[0].to_owned());
        let path = self
            .ai
            .cli_programs
            .entry(kind.id().to_owned())
            .or_default();
        let changed = ui
            .add(
                egui::TextEdit::singleline(path)
                    .hint_text(w::hint(found))
                    .desired_width(f32::INFINITY),
            )
            .lost_focus();
        if self
            .ai
            .cli_programs
            .get(kind.id())
            .is_some_and(|p| p.trim().is_empty())
        {
            self.ai.cli_programs.remove(kind.id());
        }
        if changed {
            self.assistant.cli.status.remove(&kind);
        }
        ui.add_space(S1);
        ui.label(dim("Model (empty = the CLI's default)"));
        {
            let hints = kind.model_hints();
            let model = self.ai.cli_models.entry(kind.id().to_owned()).or_default();
            let at = hints.iter().position(|m| *m == model.trim());
            let width = ui.available_width();
            w::combo_text(
                ui,
                ("cli_model", kind.id()),
                model,
                hints,
                at,
                width,
                "the CLI's default",
            );
        }
        if self
            .ai
            .cli_models
            .get(kind.id())
            .is_some_and(|m| m.trim().is_empty())
        {
            self.ai.cli_models.remove(kind.id());
        }
        ui.add_space(S1);
        ui.label(dim(&format!(
            "Config folder ({}; empty = DBreak's environment)",
            kind.config_env()
        )));
        let dir = self
            .ai
            .cli_config_dirs
            .entry(kind.id().to_owned())
            .or_default();
        let dir_changed = ui
            .add(
                egui::TextEdit::singleline(dir)
                    .hint_text(w::hint(match std::env::var_os(kind.config_env()) {
                        Some(_) if self.demo.is_none() && self.screenshot_path.is_none() => {
                            "the one DBreak was started with"
                        }
                        _ => "the CLI's default folder",
                    }))
                    .desired_width(f32::INFINITY),
            )
            .lost_focus();
        if self
            .ai
            .cli_config_dirs
            .get(kind.id())
            .is_some_and(|d| d.trim().is_empty())
        {
            self.ai.cli_config_dirs.remove(kind.id());
        }
        if dir_changed {
            self.assistant.cli.status.remove(&kind);
        }
        ui.label(small(&format!(
            "Where {} keeps its login. Set it when you log in from a terminal that sets {} \
             (another app's profile), so DBreak uses that same login. DBreak only passes the \
             folder name; it never reads what is inside.",
            kind.label(),
            kind.config_env()
        )));
        ui.add_space(S1);
        ui.horizontal(|ui| {
            ui.label(dim("Timeout per question"));
            ui.add(
                egui::DragValue::new(&mut self.ai.cli_timeout_s)
                    .range(30..=3600)
                    .suffix(" s"),
            );
            ui.label(small(
                "Max rounds below = the CLI's turn limit where it has one",
            ));
        });
        ui.add_space(S1);
        ui.checkbox(
            &mut self.ai.cli_gemini,
            "enable Gemini CLI (read the warning below first)",
        );
        ui.label(
            RichText::new(format!(
                "{}  Gemini CLI is off by default. Google's terms for it do not allow other software \
                 to use its login, and running it headless from another app has no clear exception. \
                 Switch it on only if the terms of your account allow it.",
                icon::WARNING_CIRCLE
            ))
            .size(FS_SMALL)
            .color(if self.ai.cli_gemini { p.danger } else { p.text_dim }),
        );
        ui.add_space(S1);
        ui.label(small(&format!(
            "DBreak runs the {} you installed, with a minimal environment, and never reads, stores or \
             forwards its login (no token, key or cookie). Its only tools are DBreak's, served for \
             one question on 127.0.0.1 with a random port and secret; AI privacy, access modes and \
             read-only sessions apply as usual. Policy: {}",
            kind.label(),
            kind.policy_url()
        )));
    }

    /// The provider picker's agent-CLI row.
    pub(super) fn cli_picker(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        ui.label(
            RichText::new("Your subscription, through its official CLI")
                .size(FS_SMALL)
                .color(p.text_faint),
        );
        ui.horizontal_wrapped(|ui| {
            for kind in CliKind::ALL {
                let on = self.ai.provider == ProviderKind::AgentCli && self.ai.cli == kind;
                let off = kind.off_by_default() && !self.ai.cli_gemini;
                let label = if off {
                    format!("{}  {} (off)", icon::TERMINAL_WINDOW, kind.label())
                } else {
                    format!("{}  {}", icon::TERMINAL_WINDOW, kind.label())
                };
                let r = ui
                    .selectable_label(on, label)
                    .on_hover_text(kind.policy_url());
                if r.clicked() {
                    self.ai.provider = ProviderKind::AgentCli;
                    self.ai.cli = kind;
                }
            }
        });
    }

    /// `assistant-cli` / `settings-ai-cli` demos (fake CLIs, nothing saved).
    #[cfg(feature = "demo")]
    pub(super) fn cli_demo(&mut self, mode: &str) {
        // The fake CLI and the status check run on threads: keep frames coming.
        if self.demo_state != DemoStep::Ready {
            self.ctx
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        match (mode, self.demo_state) {
            ("assistant-cli", DemoStep::Start) if !self.tables().is_empty() => {
                self.ai.provider = ProviderKind::AgentCli;
                self.ai.cli = CliKind::ClaudeCode;
                self.consoles[self.active].editor = "-- orders by status\n".into();
                self.tool_collapse = Some(Some(true));
                self.ai_send(crate::ai::fake::TOOLS_DEMO_PROMPT.into());
                self.demo_state = DemoStep::Step(1);
            }
            ("assistant-cli", DemoStep::Step(1))
                if self.assistant.job.is_none()
                    && self
                        .assistant
                        .messages
                        .last()
                        .is_some_and(|m| m.sql.is_some()) =>
            {
                if let Some(m) = self.assistant.messages.last_mut() {
                    for c in &mut m.tools {
                        c.open = c.name == "run_query";
                    }
                }
                self.demo_state = DemoStep::Ready;
            }
            // The header's provider / model menu, a CLI model picked.
            ("assistant-models", DemoStep::Start) if !self.tables().is_empty() => {
                self.ai.provider = ProviderKind::AgentCli;
                self.ai.cli = CliKind::ClaudeCode;
                self.ai
                    .cli_models
                    .insert(CliKind::ClaudeCode.id().to_owned(), "opus".into());
                self.show_assistant = true;
                self.tool_collapse = Some(Some(true));
                self.demo_state = DemoStep::Step(1);
            }
            ("assistant-models", DemoStep::Step(n)) if n < 20 => {
                egui::Popup::open_id(&self.ctx, assistant::model_menu_id());
                self.demo_state = DemoStep::Step(n + 1);
            }
            ("assistant-models", DemoStep::Step(_)) => {
                egui::Popup::open_id(&self.ctx, assistant::model_menu_id());
                self.demo_state = DemoStep::Ready;
            }
            ("settings-ai-cli", DemoStep::Start) => {
                self.ai.provider = ProviderKind::AgentCli;
                self.ai.cli = CliKind::ClaudeCode;
                self.open_settings(Some(settings_page::Page::Ai));
                self.tool_collapse = Some(Some(true));
                self.demo_state = DemoStep::Step(1);
            }
            ("settings-ai-cli", DemoStep::Step(1))
                if self.assistant.cli.status.contains_key(&CliKind::ClaudeCode)
                    && self.assistant.cli.checking.is_none() =>
            {
                self.demo_state = DemoStep::Ready;
            }
            _ => {}
        }
    }
}

/// Under a "not logged in" status: which folder DBreak checks, and how to
/// point it at the one a login in another terminal went to (a terminal that
/// sets `CLAUDE_CONFIG_DIR` & co. logs in somewhere else). Pure.
pub(super) fn login_folder_hint(
    kind: CliKind,
    dir: Option<&std::path::Path>,
    inherited: bool,
) -> String {
    let env = kind.config_env();
    let checks = match dir {
        Some(d) => format!("DBreak checks the folder {}", d.display()),
        None if inherited => format!("DBreak checks the {env} it was started with"),
        None => "DBreak checks the CLI's default folder".to_owned(),
    };
    format!(
        "{checks}. Logged in from another terminal and still see this? That terminal may \
         log in to another folder: run `echo ${env}` there and put the path it prints in \
         Config folder below (no output = the default folder: use Log in in Terminal here)."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hint names the folder DBreak checks and the variable to compare.
    #[test]
    fn the_login_hint_names_the_folder_and_the_variable() {
        let k = CliKind::ClaudeCode;
        let set = login_folder_hint(k, Some(std::path::Path::new("/tmp/cc")), false);
        assert!(
            set.contains("/tmp/cc") && set.contains("echo $CLAUDE_CONFIG_DIR"),
            "{set}"
        );
        assert!(login_folder_hint(k, None, false).contains("default folder"));
        assert!(login_folder_hint(k, None, true).contains("started with"));
    }
}
