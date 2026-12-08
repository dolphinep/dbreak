//! V3: data sources. Several at once, each with its own introspection
//! session and schema model; consoles bind to one; the prod guard; the
//! explorer roots; the connection editor.

use dbreak_core::model::ConstraintKind;
use dbreak_core::model::RoutineKind;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, RichText, Sense};

use super::*;
use crate::secrets::Stored;
use crate::workspace::{self as wsp, DataSource, Group, SshTunnel, SslMode};

/// How long "allow writes" lasts on a guarded source.
pub(super) const WRITE_WINDOW: Duration = Duration::from_secs(600);

/// One data source at run time.
pub(super) struct SourceState {
    pub ds: DataSource,
    /// Written to workspace.toml (false for the `PG*` env source and demos).
    pub saved: bool,
    /// Introspection session (always read-only).
    pub db: DbHandle,
    /// `user@host:port/db` once connected.
    pub connected: Option<String>,
    pub connecting: bool,
    /// Last connect error; stops lazy reconnects until the user retries.
    pub failed: Option<String>,
    pub tables: Vec<TableInfo>,
    pub columns: HashMap<(String, String), Vec<ColumnInfo>>,
    /// W2c: functions / procedures (Go to anything, Find in files).
    pub routines: Vec<db::RoutineInfo>,
    /// Guarded sources: writes allowed until then.
    pub writes_until: Option<Instant>,
    /// Bumped on every schema load / disconnect (ERD views rebuild on change).
    pub schema_gen: u64,
    /// W4b: explorer tooltip facts per table (`None` = asked, not answered);
    /// cleared on every schema load.
    pub table_stats: HashMap<(String, String), Option<crate::datanav::TableStats>>,
    /// W4b: request id → table of a pending table-info query.
    pub stat_reqs: HashMap<u64, (String, String)>,
    /// W4b: PostgreSQL enum labels by type name (`dish_kind` and
    /// `cafe.dish_kind`), for the enum cell editor; loaded after the schema.
    pub enums: HashMap<String, Vec<String>>,
    pub enum_req: Option<u64>,
}

impl SourceState {
    pub fn new(ds: DataSource, saved: bool, ctx: &egui::Context) -> Self {
        let ctx = ctx.clone();
        Self {
            ds,
            saved,
            db: DbHandle::spawn(move || ctx.request_repaint()),
            connected: None,
            connecting: false,
            failed: None,
            tables: Vec::new(),
            columns: HashMap::new(),
            routines: Vec::new(),
            writes_until: None,
            schema_gen: 0,
            table_stats: HashMap::new(),
            stat_reqs: HashMap::new(),
            enums: HashMap::new(),
            enum_req: None,
        }
    }

    /// X9: the access mode in force: the source's own, or `full` while
    /// "allow writes for 10 minutes" runs.
    pub fn effective_access(&self) -> wsp::AccessMode {
        if self.writes_until.is_some_and(|t| t > Instant::now()) {
            wsp::AccessMode::Full
        } else {
            self.ds.access()
        }
    }

    /// Row edits (DML) may be staged and submitted.
    pub fn writes_open(&self) -> bool {
        self.effective_access() != wsp::AccessMode::ReadOnly
    }
}

static NO_COLUMNS: LazyLock<HashMap<(String, String), Vec<ColumnInfo>>> =
    LazyLock::new(HashMap::new);

/// Columns model of source `si` (empty when there is none).
pub(super) fn cols_in(
    sources: &[SourceState],
    si: Option<usize>,
) -> &HashMap<(String, String), Vec<ColumnInfo>> {
    si.and_then(|i| sources.get(i))
        .map(|s| &s.columns)
        .unwrap_or(&NO_COLUMNS)
}

/// Icon of an engine (explorer roots, the connection editor, the switcher):
/// generic Phosphor glyphs, no vendor marks.
pub(super) fn engine_icon(k: wsp::Kind) -> &'static str {
    match k {
        wsp::Kind::Postgres => icon::DATABASE,
        wsp::Kind::Sqlite => icon::FEATHER,
        wsp::Kind::Mysql => icon::FISH_SIMPLE,
        wsp::Kind::Duckdb => icon::BIRD,
    }
}

pub(super) fn src_color(ds: &DataSource) -> Color32 {
    let [r, g, b] = ds.rgb();
    Color32::from_rgb(r, g, b)
}

/// The header row of a dialog about one data source (confirmation, commit
/// preview): the engine icon and the name in the source colour, then its
/// label. Built from the source's index ([`DBreakApp::source_header`]).
pub(super) struct SourceHeader {
    icon: &'static str,
    name: String,
    label: String,
    color: Color32,
}

impl SourceHeader {
    pub(super) fn new(ds: &DataSource) -> Self {
        Self {
            icon: engine_icon(ds.kind),
            name: ds.name.clone(),
            label: ds.label(),
            color: src_color(ds),
        }
    }

    pub(super) fn show(&self, ui: &mut egui::Ui) {
        let p = pal(ui);
        ui.horizontal(|ui| {
            ui.label(RichText::new(self.icon).color(self.color));
            ui.label(RichText::new(&self.name).strong().color(self.color));
            ui.label(
                RichText::new(&self.label)
                    .size(FS_SMALL)
                    .color(p.text_faint),
            );
        });
    }
}

/// "● name" with the dot in the source colour.
pub(super) fn source_job(ds: &DataSource, text: Color32, size: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    let fmt = |c: Color32| TextFormat {
        font_id: FontId::proportional(size),
        color: c,
        ..Default::default()
    };
    job.append("● ", 0.0, fmt(src_color(ds)));
    job.append(&ds.name, 0.0, fmt(text));
    job
}

/// Result of "Test connection", filled in by a background thread.
pub(super) enum TestState {
    Idle,
    Running(Receiver<db::TestReport>),
    /// X9 (3): stage by stage (tunnel → tcp → auth → read-only session).
    Done(db::TestReport),
}

/// X6b: the password prompt of a source in "Ask each time" / "This
/// session only" mode (or with nothing in memory). X8: also the master
/// password prompt of the secrets file (`master`), set once (`create`) or
/// asked once per session.
pub(super) struct PwPrompt {
    /// The source to connect after OK; empty = unlock only.
    pub source_id: String,
    pub password: String,
    /// X8: the master password typed again when it is first set.
    pub confirm: String,
    /// Keep it in memory until DBreak quits (else until it disconnects).
    pub remember: bool,
    focus: bool,
    /// X8: asks for the master password of `secrets.enc`.
    pub master: bool,
    /// X8: `secrets.enc` does not exist yet: set a new master password.
    pub create: bool,
    /// X8: why the last try failed (wrong master password, too short, …).
    pub error: Option<String>,
}

/// Review #33: the typed (master) password is wiped when the prompt goes.
/// egui may have left copies while the text grew; this clears the buffer
/// the prompt owns at the end.
impl Drop for PwPrompt {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.password.zeroize();
        self.confirm.zeroize();
    }
}

/// X8: "Test" of a password command in the source editor: only the length
/// of the result is ever kept.
pub(super) enum CmdTest {
    Idle,
    Running(Receiver<Result<usize, String>>),
    Done(Result<usize, String>),
}

/// The connection editor window (replaces the V1 Connect window).
pub(super) struct SourceEditor {
    pub draft: DataSource,
    /// `None`: a new source.
    pub editing: Option<String>,
    pub password: String,
    pub password_changed: bool,
    pub url: String,
    pub note: Option<(bool, String)>,
    pub port: String,
    pub use_ssh: bool,
    pub ssh: SshTunnel,
    pub ssh_port: String,
    pub test: TestState,
    /// X8: the password choice (segmented control) and the command text.
    pub pw_kind: wsp::PwKind,
    pub pw_cmd: String,
    pub cmd_test: CmdTest,
}

impl SourceEditor {
    pub fn new(draft: DataSource, editing: Option<String>) -> Self {
        let mut ssh = draft.ssh.clone().unwrap_or_default();
        // X9 (3): a tunnel that does not exist yet starts on the system
        // client when there is one (saved tunnels keep their mode).
        if draft.ssh.is_none() && dbreak_driver::ssh_system::ssh_program().is_some() {
            ssh.mode = wsp::SshMode::System;
        }
        let pw_kind = draft.password_mode.kind();
        let pw_cmd = draft.password_mode.command().unwrap_or("").to_owned();
        Self {
            pw_kind,
            pw_cmd,
            cmd_test: CmdTest::Idle,
            port: draft.port.to_string(),
            ssh_port: ssh.port.to_string(),
            use_ssh: draft.ssh.is_some(),
            ssh,
            draft,
            editing,
            password: String::new(),
            password_changed: false,
            url: String::new(),
            note: None,
            test: TestState::Idle,
        }
    }

    /// The draft with the port / SSH fields folded in.
    fn built(&self) -> Result<DataSource, String> {
        let mut d = self.draft.clone();
        // X9: the mode is always written once the source is saved.
        let mode = d.access();
        d.set_access(mode);
        d.name = d.name.trim().to_owned();
        if d.name.is_empty() {
            return Err("give the data source a name".into());
        }
        d.password_mode = self.pw_kind.mode(&self.pw_cmd);
        if d.kind.networked() && d.password_mode.command() == Some("") {
            return Err("type the password command, or choose another password option".into());
        }
        if !d.kind.networked() {
            d.path = d.path.trim().to_owned();
            if d.path.is_empty() {
                return Err("choose a database file, or In-memory".into());
            }
            d.port = 0;
            d.ssh = None;
            return Ok(d);
        }
        d.port = self
            .port
            .trim()
            .parse()
            .map_err(|_| format!("port {:?} is not a number", self.port))?;
        d.ssh = if self.use_ssh {
            let mut s = self.ssh.clone();
            s.host = s.host.trim().to_owned();
            s.user = s.user.trim().to_owned();
            if s.host.is_empty() {
                return Err(
                    "type the SSH host (or, with the system client, a ~/.ssh/config alias)".into(),
                );
            }
            if s.mode == wsp::SshMode::Builtin && s.user.is_empty() {
                return Err("the built-in SSH client needs a user (the system client can take it from ~/.ssh/config)".into());
            }
            s.port = self
                .ssh_port
                .trim()
                .parse()
                .map_err(|_| format!("SSH port {:?} is not a number", self.ssh_port))?;
            Some(s)
        } else {
            None
        };
        Ok(d)
    }

    fn apply_url(&mut self) {
        match wsp::parse_url(&self.url) {
            Ok(u) => {
                let kind = u.kind.unwrap_or(wsp::Kind::Postgres);
                if kind != self.draft.kind {
                    if self.port.trim() == self.draft.kind.default_port().to_string() {
                        self.port = kind.default_port().to_string();
                    }
                    self.draft.kind = kind;
                    self.test = TestState::Idle;
                }
                if let Some(h) = u.host {
                    self.draft.host = h;
                }
                if let Some(p) = u.port {
                    self.port = p.to_string();
                }
                if let Some(x) = u.user {
                    self.draft.user = x;
                }
                if let Some(d) = u.database {
                    if self.draft.name.is_empty() {
                        self.draft.name = d.clone();
                    }
                    self.draft.database = d;
                }
                if let Some(s) = u.ssl {
                    self.draft.ssl = s;
                }
                let pw = u.password.is_some();
                if let Some(p) = u.password {
                    self.password = p;
                    self.password_changed = true;
                }
                // Never keep a URL with a password on screen.
                self.url.clear();
                self.note = Some((
                    true,
                    if pw {
                        "filled from the URL; the password goes to the keychain on save".into()
                    } else {
                        "filled from the URL".into()
                    },
                ));
            }
            Err(e) => self.note = Some((false, e.to_string())),
        }
    }
}

/// Things the explorer asks for while it is drawn (applied afterwards).
pub(super) enum ExplorerAct {
    /// X6: Show DDL of a routine / trigger / sequence (source, schema,
    /// name, kind).
    ObjectDdl(usize, String, String, RoutineKind),
    /// Source, schema, table, always a new tab (else reuse an open one).
    OpenTable(usize, String, String, bool),
    /// W1a: Truncate… (false) / Drop… (true) through the confirmation dialog.
    Danger(usize, String, String, bool),
    Ddl(usize, String, String),
    Paste(String),
    Connect(usize),
    Disconnect(usize),
    Reload(usize),
    Edit(usize),
    Duplicate(usize),
    Delete(usize),
    NewConsole(usize),
    /// W2a: a terminal tab with this source's environment.
    Terminal(usize),
    Toggle(egui::Id),
    /// V4: diagram of a schema, or of a table with its neighbours.
    Erd(usize, erd::Scope, Option<String>),
    // ---- W2b menus
    /// Text for the clipboard, and what it is (for the toast).
    Copy(String, &'static str),
    ConsoleSelect(usize, String, String),
    SchemaConsole(usize, String),
    ErdTable(usize, String, String),
    ExportTable(usize, String, String),
    ExportSchema(usize, String),
    Rename(usize, String, String),
    FilterColumn(usize, String, String, String),
    ExternalTerminal(usize),
    Properties(usize),
    /// W2c: Import from CSV… into a new table of a schema / an existing table.
    Import(usize, import_dialog::ImportInto),
    /// W2c: Find usages = Find in files with `qualifier.name`.
    FindUsages(Option<String>, String),
    /// W3b: Compare with… (source, schema).
    Compare(usize, Option<String>),
    /// W4b: fetch the tooltip facts of a table (row estimate, size, …).
    TableStats(usize, String, String),
    /// X6: Generate data… for a table (source, schema, table).
    Generate(usize, String, String),
    /// X9 (4): Describe for AI… (semantics.toml).
    Describe(usize, String, String),
}

impl DBreakApp {
    // ------------------------------------------------------------ lookups

    pub(super) fn src_index(&self, id: &str) -> Option<usize> {
        self.sources.iter().position(|s| s.ds.id == id)
    }

    /// The dialog header of source `id` (None when it was deleted).
    pub(super) fn source_header(&self, id: &str) -> Option<SourceHeader> {
        self.src_index(id)
            .map(|i| SourceHeader::new(&self.sources[i].ds))
    }

    /// Index in `sources` of the data source console `ci` is bound to
    /// (`None`: no console `ci`, or its source is gone). Was `csrc`.
    pub(super) fn console_source(&self, ci: usize) -> Option<usize> {
        self.consoles
            .get(ci)
            .and_then(|c| self.src_index(&c.source))
    }

    /// Schema model of the active console's source.
    pub(super) fn tables(&self) -> &[TableInfo] {
        self.console_source(self.active)
            .map(|i| self.sources[i].tables.as_slice())
            .unwrap_or(&[])
    }

    pub(super) fn columns(&self) -> &HashMap<(String, String), Vec<ColumnInfo>> {
        cols_in(&self.sources, self.console_source(self.active))
    }

    /// `schema.name` is not a view in the active source's model (views have
    /// no row id to append).
    pub(super) fn is_plain_table(&self, schema: &str, name: &str) -> bool {
        !self
            .tables()
            .iter()
            .any(|t| t.schema == schema && t.name == name && t.kind == "VIEW")
    }

    /// SQL dialect of console `ci`'s source (PostgreSQL when unbound).
    pub(super) fn dialect_of(&self, ci: usize) -> &'static dyn db::Dialect {
        db::dialect(
            self.console_source(ci)
                .map(|i| self.sources[i].ds.kind)
                .unwrap_or_default(),
        )
    }

    /// SQL dialect of the active console.
    pub(super) fn dialect(&self) -> &'static dyn db::Dialect {
        self.dialect_of(self.active)
    }

    /// Name of console `ci`'s source, for tabs and history.
    pub(super) fn source_name(&self, ci: usize) -> String {
        self.console_source(ci)
            .map(|i| self.sources[i].ds.name.clone())
            .unwrap_or_default()
    }

    /// (id, name) stamped on a new result tab of console `ci`.
    pub(super) fn tab_source(&self, ci: usize) -> (String, String) {
        (self.consoles[ci].source.clone(), self.source_name(ci))
    }

    pub(super) fn conn_info(&mut self, si: usize) -> ConnectionInfo {
        let pw = self.known_password(si).unwrap_or_default();
        ConnectionInfo::from_source(&self.sources[si].ds, pw)
    }

    /// X6b: the password of source `si` without asking the user: memory,
    /// or (keychain sources only) the keychain, read at most once per
    /// session. `None` = it has to be asked for ([`Self::password_prompt`]).
    pub(super) fn known_password(&mut self, si: usize) -> Option<String> {
        let ds = &self.sources[si].ds;
        let id = ds.id.clone();
        match crate::secrets::lookup(
            &ds.password_mode,
            ds.kind.networked(),
            self.secrets.peek(&id).as_deref(),
        ) {
            crate::secrets::Lookup::Use(p) => Some(p),
            crate::secrets::Lookup::Keychain => {
                // X8: the master-password file is locked: ask for it first.
                if self.secrets.locked() {
                    return None;
                }
                let p = self.secrets.get(&id);
                // The keychain may just have failed over to the file.
                if self.secrets.locked() {
                    return None;
                }
                // No entry (or no keychain): an empty password, as before X6b.
                Some(p.unwrap_or_default())
            }
            crate::secrets::Lookup::Prompt => None,
            // X8: the session runs the command when it connects.
            crate::secrets::Lookup::Command => Some(String::new()),
        }
    }

    // --------------------------------------------------------- connecting

    /// X6b: ask for the password of source `si` (one prompt at a time).
    pub(super) fn open_password_prompt(&mut self, si: usize) {
        if self.pw_prompt.is_some() {
            return;
        }
        let ds = &self.sources[si].ds;
        let master = ds.password_mode.is_keychain() && self.secrets.locked();
        self.pw_prompt = Some(PwPrompt {
            source_id: ds.id.clone(),
            password: String::new(),
            confirm: String::new(),
            remember: true,
            focus: true,
            master,
            create: master && !self.secrets.file_exists(),
            error: None,
        });
    }

    /// X8: ask for the master password of `secrets.enc` (set it when the
    /// file does not exist yet); `source_id` connects afterwards.
    pub(super) fn open_master_prompt(&mut self, source_id: String) {
        if self.pw_prompt.is_some() || !self.secrets.locked() {
            return;
        }
        self.pw_prompt = Some(PwPrompt {
            source_id,
            password: String::new(),
            confirm: String::new(),
            remember: true,
            focus: true,
            master: true,
            create: !self.secrets.file_exists(),
            error: None,
        });
    }

    /// X6b: the password prompt; OK keeps the password in memory (for the
    /// session, or until the source disconnects) and connects.
    pub(super) fn password_prompt(&mut self, ctx: &egui::Context) {
        let Some(pr) = self.pw_prompt.as_ref() else {
            return;
        };
        if pr.master {
            self.master_prompt(ctx);
            return;
        }
        let Some(si) = self.src_index(&pr.source_id) else {
            self.pw_prompt = None;
            return;
        };
        let p = crate::ui::tokens::pal_ctx(ctx);
        let ds = self.sources[si].ds.clone();
        let mut go: Option<bool> = None;
        let Some(pr) = self.pw_prompt.as_mut() else {
            return;
        };
        let shown = crate::ui::dialog::modal(
            ctx,
            "password_prompt",
            icon::KEY,
            &format!("Password for {}", ds.name),
            crate::ui::dialog::W_S,
            false,
            |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(20, 0))
                    .show(ui, |ui| {
                        ui.label(RichText::new(ds.label()).monospace().color(p.text_dim));
                        ui.add_space(S2);
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut pr.password)
                                .password(true)
                                .hint_text("password")
                                .desired_width(f32::INFINITY),
                        );
                        if pr.focus {
                            r.request_focus();
                            pr.focus = false;
                        }
                        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            go = Some(true);
                        }
                        ui.add_space(S1);
                        ui.checkbox(&mut pr.remember, "Remember for this session")
                            .on_hover_text(
                                "kept in memory until DBreak quits; off: only until this source disconnects",
                            );
                        ui.label(
                            RichText::new(
                                "nothing is saved; Edit data source → Save in keychain to keep it",
                            )
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
                    });
                crate::ui::dialog::footer(ui, |ui| {
                    if crate::ui::dialog::primary(ui, "Connect", true, false).clicked() {
                        go = Some(true);
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        go = Some(false);
                    }
                });
            },
        );
        if shown.cancel {
            go = Some(false);
        }
        let Some(yes) = go else {
            return;
        };
        let Some(mut pr) = self.pw_prompt.take() else {
            return;
        };
        if !yes {
            self.log(format!("connect to {} cancelled", ds.name), false);
            return;
        }
        if pr.remember {
            self.secrets
                .remember(&pr.source_id, std::mem::take(&mut pr.password));
        } else {
            self.secrets
                .remember_transient(&pr.source_id, std::mem::take(&mut pr.password));
        }
        self.connect_source(si);
    }

    /// X8: the master password prompt of `secrets.enc`: unlock (once per
    /// session) or, the first time, set it (typed twice, with the
    /// no-recovery warning). OK connects the source it was opened for.
    fn master_prompt(&mut self, ctx: &egui::Context) {
        let p = crate::ui::tokens::pal_ctx(ctx);
        let file = self
            .secrets
            .file_path()
            .and_then(|f| f.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| crate::secrets::SECRETS_FILE.into());
        let mut go: Option<bool> = None;
        let Some(pr) = self.pw_prompt.as_mut() else {
            return;
        };
        let title = if pr.create {
            "Set a master password"
        } else {
            "Unlock saved passwords"
        };
        let shown = crate::ui::dialog::modal(
            ctx,
            "master_prompt",
            icon::LOCK_KEY,
            title,
            crate::ui::dialog::W_S,
            false,
            |ui| {
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(20, 0))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "Saved passwords are kept in an encrypted file ({file}) instead of the OS keychain."
                            ))
                            .color(p.text_dim),
                        );
                        ui.add_space(S2);
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut pr.password)
                                .password(true)
                                .hint_text("master password")
                                .desired_width(f32::INFINITY),
                        );
                        if pr.focus {
                            r.request_focus();
                            pr.focus = false;
                        }
                        let mut enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if pr.create {
                            ui.add_space(S1);
                            let r2 = ui.add(
                                egui::TextEdit::singleline(&mut pr.confirm)
                                    .password(true)
                                    .hint_text("type it again")
                                    .desired_width(f32::INFINITY),
                            );
                            enter = r2.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                            ui.add_space(S2);
                            w::callout(ui, p.danger, p.danger_bg, |ui| {
                                ui.label(
                                    RichText::new(
                                        "There is no recovery. If you forget the master password, \
                                         every saved password has to be entered again.",
                                    )
                                    .color(p.text),
                                );
                            });
                        } else {
                            ui.label(
                                RichText::new("asked once per session; nothing is sent anywhere")
                                    .size(FS_SMALL)
                                    .color(p.text_faint),
                            );
                        }
                        if enter {
                            go = Some(true);
                        }
                        if let Some(err) = &pr.error {
                            ui.add_space(S1);
                            ui.label(RichText::new(err).color(p.danger));
                        }
                    });
                crate::ui::dialog::footer(ui, |ui| {
                    let label = if pr.create { "Set password" } else { "Unlock" };
                    if crate::ui::dialog::primary(ui, label, true, false).clicked() {
                        go = Some(true);
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        go = Some(false);
                    }
                });
            },
        );
        if shown.cancel {
            go = Some(false);
        }
        let Some(yes) = go else {
            return;
        };
        let Some(mut pr) = self.pw_prompt.take() else {
            return;
        };
        if !yes {
            self.log("saved passwords stay locked", false);
            return;
        }
        if pr.create {
            let short = pr.password.chars().count() < crate::secrets::file::MIN_MASTER_LEN;
            let err = if short {
                Some(format!(
                    "use at least {} characters",
                    crate::secrets::file::MIN_MASTER_LEN
                ))
            } else if pr.password != pr.confirm {
                Some("the two entries differ".to_owned())
            } else {
                None
            };
            if let Some(e) = err {
                pr.error = Some(e);
                pr.focus = true;
                self.pw_prompt = Some(pr);
                return;
            }
        }
        match self.secrets.unlock(&pr.password) {
            Ok(()) => {
                self.log(
                    if pr.create {
                        "master password set; saved passwords go to the encrypted file"
                    } else {
                        "saved passwords unlocked for this session"
                    },
                    false,
                );
                if let Some(si) = self.src_index(&pr.source_id) {
                    self.connect_source(si);
                }
            }
            Err(e) => {
                pr.error = Some(e.to_string());
                zeroize::Zeroize::zeroize(&mut pr.password);
                zeroize::Zeroize::zeroize(&mut pr.confirm);
                pr.focus = true;
                self.pw_prompt = Some(pr);
            }
        }
    }

    /// Connect a source: its introspection session and every console bound
    /// to it that has no session yet.
    pub(super) fn connect_source(&mut self, si: usize) {
        let s = &self.sources[si];
        if s.connecting || s.connected.is_some() {
            self.connect_bound_consoles(si);
            return;
        }
        // X6b: "Ask each time" / "This session only" without a password in
        // memory: ask first; OK connects.
        if self.known_password(si).is_none() {
            self.open_password_prompt(si);
            return;
        }
        let info = self.conn_info(si);
        let s = &mut self.sources[si];
        s.connecting = true;
        s.failed = None;
        let via = if info.ssh.is_some() { " via SSH" } else { "" };
        let msg = format!("connecting to {} ({}){via}…", s.ds.name, info.label());
        let mut schema_info = info.clone();
        // Introspection never writes.
        schema_info.read_only = true;
        s.db.send(Request::Connect(schema_info));
        self.log(msg, false);
        self.connect_bound_consoles(si);
    }

    fn connect_bound_consoles(&mut self, si: usize) {
        let id = self.sources[si].ds.id.clone();
        let todo: Vec<usize> = (0..self.consoles.len())
            .filter(|&ci| {
                let c = &self.consoles[ci];
                c.source == id && !c.connected && !c.connecting
            })
            .collect();
        if todo.is_empty() {
            return;
        }
        let info = self.conn_info(si);
        for ci in todo {
            self.consoles[ci].connecting = true;
            self.consoles[ci].db.send(Request::Connect(info.clone()));
        }
    }

    pub(super) fn disconnect_source(&mut self, si: usize) {
        let id = self.sources[si].ds.id.clone();
        self.sources[si].db.send(Request::Disconnect);
        self.sources[si].connecting = false;
        // X6b: a password typed without "remember for this session".
        self.secrets.forget_transient(&id);
        for c in self.consoles.iter_mut().filter(|c| c.source == id) {
            c.db.send(Request::Disconnect);
            c.connecting = false;
        }
    }

    pub(super) fn reload_schema(&mut self, si: usize) {
        if self.sources[si].connected.is_some() {
            self.sources[si].db.send(Request::LoadSchema);
        } else {
            self.connect_source(si);
        }
    }

    /// Make sure console `ci` has (or is getting) a session.
    pub(super) fn ensure_console(&mut self, ci: usize) {
        let c = &self.consoles[ci];
        if c.connected || c.connecting {
            return;
        }
        if let Some(si) = self.console_source(ci) {
            self.connect_source(si);
        }
    }

    /// Bind console `ci` to source `id`, reconnecting its session.
    pub(super) fn bind_console(&mut self, ci: usize, id: &str) {
        if self.consoles[ci].source == id {
            return;
        }
        let c = &mut self.consoles[ci];
        c.source = id.to_owned();
        c.db.send(Request::Disconnect);
        c.connected = false;
        c.connecting = false;
        c.in_tx = false;
        c.queue.clear();
        c.chain_error = None;
        c.chain_current = None;
        c.guard_block = None;
        c.completion = None;
        self.active_source = id.to_owned();
        if let Some(si) = self.src_index(id) {
            let name = self.sources[si].ds.name.clone();
            let cname = self.consoles[ci].name.clone();
            self.log(format!("{cname}: now bound to {name}"), false);
            self.connect_source(si);
        }
    }

    /// A console bound to source `si`: the active one, another one, or new.
    pub(super) fn console_for_source(&mut self, si: usize) -> usize {
        let id = self.sources[si].ds.id.clone();
        if self.consoles[self.active].source == id {
            return self.active;
        }
        if let Some(ci) = self.consoles.iter().position(|c| c.source == id) {
            self.active = ci;
            self.focus_console = Some(self.consoles[ci].uid);
            return ci;
        }
        self.new_console_bound(&id);
        self.active
    }

    /// Handle what the introspection sessions said.
    pub(super) fn drain_sources(&mut self) {
        for si in 0..self.sources.len() {
            while let Some(r) = self.sources[si].db.try_recv() {
                let name = self.sources[si].ds.name.clone();
                // W4b: table-info answers for the explorer tooltip.
                let stat_id = match &r {
                    Response::Rows { id, .. } => Some(*id),
                    Response::Error { id: Some(id), .. } => Some(*id),
                    _ => None,
                };
                if stat_id.is_some() && stat_id == self.sources[si].enum_req {
                    self.sources[si].enum_req = None;
                    if let Response::Rows { page, .. } = r {
                        self.sources[si].enums = cell_editors::enum_map(&page);
                    }
                    continue;
                }
                if let Some(key) = stat_id.and_then(|id| self.sources[si].stat_reqs.remove(&id)) {
                    let st = match r {
                        Response::Rows { page, .. } => crate::datanav::parse_table_stats(&page),
                        _ => crate::datanav::TableStats::default(),
                    };
                    self.sources[si].table_stats.insert(key, Some(st));
                    continue;
                }
                match r {
                    Response::Connected(label) => {
                        let s = &mut self.sources[si];
                        s.connecting = false;
                        s.failed = None;
                        s.connected = Some(label.clone());
                        s.db.send(Request::LoadSchema);
                        let id = s.ds.id.clone();
                        self.log(format!("{name}: connected to {label}"), false);
                        self.mcp_source_connected(&id);
                    }
                    Response::ConnectError(e) => {
                        let s = &mut self.sources[si];
                        s.connecting = false;
                        s.failed = Some(e.clone());
                        // X6b: a wrong typed password is not kept (the
                        // next connect asks again).
                        let lower = e.to_lowercase();
                        if !s.ds.password_mode.is_keychain()
                            && (lower.contains("password") || lower.contains("authentication"))
                        {
                            let id = s.ds.id.clone();
                            self.secrets.forget(&id);
                        }
                        self.log(format!("{name}: connect failed: {e}"), true);
                    }
                    Response::Disconnected => {
                        let s = &mut self.sources[si];
                        s.connected = None;
                        s.tables.clear();
                        s.columns.clear();
                        s.routines.clear();
                        s.schema_gen += 1;
                        self.log(format!("{name}: disconnected"), false);
                    }
                    Response::Schema(t) => {
                        let cols: usize = t.iter().map(|t| t.columns.len()).sum();
                        self.log(
                            format!(
                                "{name}: {} tables/views, {cols} columns introspected",
                                t.len()
                            ),
                            false,
                        );
                        let s = &mut self.sources[si];
                        s.columns = t
                            .iter()
                            .map(|t| ((t.schema.clone(), t.name.clone()), t.columns.clone()))
                            .collect();
                        s.tables = t;
                        s.schema_gen += 1;
                        s.table_stats.clear();
                        s.stat_reqs.clear();
                        // W4b: enum labels for the enum cell editor.
                        if s.ds.kind == crate::workspace::Kind::Postgres {
                            let id = self.next_id;
                            self.next_id += 1;
                            let s = &mut self.sources[si];
                            s.enum_req = Some(id);
                            s.db.send(Request::Run {
                                id,
                                sql: cell_editors::PG_ENUMS_SQL.into(),
                                params: Vec::new(),
                                offset: 0,
                                page_size: 20_000,
                                mode: RunMode::Console,
                            });
                        }
                        let s = &mut self.sources[si];
                        s.db.send(Request::LoadRoutines);
                    }
                    Response::Routines(r) => self.sources[si].routines = r,
                    Response::Error { message, .. } => self.log(format!("{name}: {message}"), true),
                    _ => {}
                }
            }
        }
    }

    /// Every frame: close expired write windows, lock result tabs whose
    /// session is gone or read-only.
    pub(super) fn tick_sources(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        for si in 0..self.sources.len() {
            let Some(until) = self.sources[si].writes_until else {
                continue;
            };
            if until <= now {
                self.sources[si].writes_until = None;
                let id = self.sources[si].ds.id.clone();
                for c in self
                    .consoles
                    .iter()
                    .filter(|c| c.source == id && c.connected)
                {
                    c.db.send(Request::SetReadOnly(true));
                }
                let name = self.sources[si].ds.name.clone();
                self.notify(
                    ToastKind::Info,
                    format!("{name}: write window closed, read-only again"),
                );
            } else {
                // Keep the countdown moving.
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
        for ci in 0..self.consoles.len() {
            let open = self
                .console_source(ci)
                .is_none_or(|si| self.sources[si].writes_open());
            let c = &mut self.consoles[ci];
            for t in &mut c.tabs {
                t.locked = t.source_id != c.source || !open;
            }
        }
    }

    // ---------------------------------------------------------- the guard

    /// Statements of `statements` that write, when console `ci`'s source is
    /// guarded and closed; `None` when they may run.
    pub(super) fn guard_check(&self, ci: usize, statements: &[sql::Statement]) -> Option<String> {
        let si = self.console_source(ci)?;
        let s = &self.sources[si];
        let mode = s.effective_access();
        if mode == wsp::AccessMode::Full {
            return None;
        }
        let d = db::dialect(s.ds.kind);
        // X9: refused = not allowed by the source's access mode.
        let refused: Vec<(&sql::Statement, sql::Class)> = statements
            .iter()
            .map(|st| (st, d.class_of(&st.text)))
            .filter(|(_, c)| !mode.allows(*c))
            .collect();
        let (first, class) = refused.first()?;
        let head: String = first.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let head: String = head.chars().take(60).collect();
        let why = match mode {
            wsp::AccessMode::ReadOnly if s.ds.group == Group::Prod => {
                "is a prod data source (read-only)".to_owned()
            }
            wsp::AccessMode::ReadOnly => "is read-only".to_owned(),
            _ => format!("is read-write: {} needs full access", class.label()),
        };
        Some(format!(
            "Refused: {} {why}. {} statement{} would change {}: {head}{}",
            s.ds.name,
            refused.len(),
            if refused.len() == 1 { "" } else { "s" },
            if mode == wsp::AccessMode::ReadOnly {
                "data or schema"
            } else {
                "the schema"
            },
            if first.text.chars().count() > 60 {
                "…"
            } else {
                ""
            },
        ))
    }

    /// Open the write window on source `si` for every console bound to it.
    pub(super) fn allow_writes(&mut self, si: usize) {
        self.sources[si].writes_until = Some(Instant::now() + WRITE_WINDOW);
        let id = self.sources[si].ds.id.clone();
        for c in self
            .consoles
            .iter()
            .filter(|c| c.source == id && c.connected)
        {
            c.db.send(Request::SetReadOnly(false));
        }
        let name = self.sources[si].ds.name.clone();
        self.log(format!("{name}: writes allowed for 10 minutes"), false);
        self.notify(
            ToastKind::Info,
            format!("{name}: writes allowed for 10 minutes"),
        );
    }

    /// X9: change source `si`'s access mode (Settings → Data sources) and
    /// tell its open sessions whether they are read-only on the server now.
    pub(super) fn set_source_access(&mut self, si: usize, mode: wsp::AccessMode) {
        let was = self.sources[si].ds.guarded();
        self.sources[si].ds.set_access(mode);
        self.sources[si].writes_until = None;
        let now = self.sources[si].ds.guarded();
        if was != now {
            let id = self.sources[si].ds.id.clone();
            for c in self
                .consoles
                .iter()
                .filter(|c| c.source == id && c.connected)
            {
                c.db.send(Request::SetReadOnly(now));
            }
            if self.sources[si].connected.is_some() {
                self.sources[si].db.send(Request::SetReadOnly(now));
            }
        }
        let name = self.sources[si].ds.name.clone();
        self.log(format!("{name}: access mode {}", mode.label()), false);
    }

    pub(super) fn close_writes(&mut self, si: usize) {
        if self.sources[si].writes_until.is_some() {
            self.sources[si].writes_until = Some(Instant::now());
        }
    }

    /// "READ-ONLY" / "WRITES 9:41" chip for a guarded source. X11: `text`
    /// false = the lock icon only (the words move into the tooltip).
    pub(super) fn guard_chip(
        &self,
        ui: &mut egui::Ui,
        si: usize,
        text: bool,
    ) -> Option<egui::Response> {
        let s = self.sources.get(si)?;
        if !s.ds.guarded() {
            return None;
        }
        let p = pal(ui);
        Some(match s.writes_until.filter(|t| *t > Instant::now()) {
            Some(t) => {
                let left = t.saturating_duration_since(Instant::now()).as_secs();
                let label = format!("WRITES {}:{:02}", left / 60, left % 60);
                w::chip(
                    ui,
                    Some(icon::LOCK_SIMPLE_OPEN),
                    if text { &label } else { "" },
                    p.yolk_text,
                    p.cell_modified,
                )
                .on_hover_text(format!(
                    "{label}: writes allowed on this data source until the timer runs out"
                ))
            }
            None => w::chip(
                ui,
                Some(icon::LOCK_SIMPLE),
                if text { "READ-ONLY" } else { "" },
                p.danger,
                p.danger_bg,
            )
            .on_hover_text(
                "READ-ONLY (prod / read-only): DML and DDL are refused unless you allow writes for 10 minutes",
            ),
        })
    }

    /// The red strip under the editor after a refused statement.
    pub(super) fn guard_block_panel(&mut self, ui: &mut egui::Ui) {
        let ci = self.active;
        let Some(msg) = self.consoles[ci]
            .guard_block
            .as_ref()
            .map(|b| b.message.clone())
        else {
            return;
        };
        let p = pal(ui);
        let mut allow = false;
        let mut dismiss = false;
        ui.add_space(S1);
        // X1 feedback rule: the refusal is one line, at most 28 px; the full
        // message is the tooltip.
        let first = msg.lines().next().unwrap_or("").to_owned();
        egui::Frame::new()
            .fill(p.danger_bg)
            .corner_radius(CornerRadius::same(crate::ui::tokens::RADIUS))
            .inner_margin(Margin::symmetric(S2 as i8, 0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.set_height(26.0);
                    ui.label(
                        RichText::new(icon::SHIELD_WARNING)
                            .color(p.danger)
                            .size(14.0),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if w::icon_button(ui, icon::X, "Dismiss").clicked() {
                            dismiss = true;
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(format!(
                                        "{}  Allow writes for 10 min…",
                                        icon::LOCK_SIMPLE_OPEN
                                    ))
                                    .size(FS_SMALL + 1.0),
                                )
                                .min_size(egui::vec2(0.0, 20.0)),
                            )
                            .on_hover_text("asks first; nothing was sent to the server")
                            .clicked()
                        {
                            allow = true;
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&first).color(p.text)).truncate(),
                            )
                            .on_hover_text(format!("{msg}\nnothing was sent to the server"));
                        });
                    });
                });
            });
        if allow && let Some(si) = self.console_source(ci) {
            self.guard_confirm = Some((si, Some(self.consoles[ci].uid)));
        }
        if dismiss {
            self.consoles[ci].guard_block = None;
        }
    }

    /// "Allow writes to <prod> for 10 minutes?" confirmation.
    pub(super) fn guard_confirm_window(&mut self, ctx: &egui::Context) {
        let Some((si, console_uid)) = self.guard_confirm else {
            return;
        };
        let Some(s) = self.sources.get(si) else {
            self.guard_confirm = None;
            return;
        };
        let p = crate::ui::tokens::pal_ctx(ctx);
        let name = s.ds.name.clone();
        let label = s.ds.label();
        let mut answer: Option<bool> = None;
        let shown = crate::ui::dialog::modal(
            ctx,
            "guard_confirm",
            icon::SHIELD_WARNING,
            &format!("Allow writes to {name}?"),
            crate::ui::dialog::W_S,
            true,
            |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::DATABASE).color(p.danger));
                    ui.label(RichText::new(&name).strong().color(p.danger));
                    ui.label(RichText::new(&label).size(FS_SMALL).color(p.text_faint));
                });
                ui.add_space(S2);
                ui.label(
                    "For the next 10 minutes, INSERT / UPDATE / DELETE and DDL from every \
                     console bound to this data source will run, and its tables can be \
                     edited in the grid. Then it is read-only again.",
                );
                crate::ui::dialog::footer(ui, |ui| {
                    if crate::ui::dialog::primary(ui, "Allow writes for 10 min  ⌘↵", true, true)
                        .clicked()
                        || crate::ui::dialog::confirm_key(ui, true)
                    {
                        answer = Some(true);
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        answer = Some(false);
                    }
                });
            },
        );
        if shown.cancel {
            answer = Some(false);
        }
        let Some(yes) = answer else {
            return;
        };
        self.guard_confirm = None;
        if !yes {
            return;
        }
        self.allow_writes(si);
        // Run what was refused, in the console it came from.
        if let Some(ci) = console_uid.and_then(|u| self.find_console(u))
            && let Some(block) = self.consoles[ci].guard_block.take()
        {
            let prev = self.active;
            self.active = ci;
            self.run_bound(block.statements);
            self.active = if prev < self.consoles.len() { prev } else { ci };
        }
    }

    // ----------------------------------------------------------- editing

    pub(super) fn open_editor_new(&mut self) {
        let mut d = DataSource {
            id: wsp::new_id(),
            // X6b: new sources ask on connect until "Save in keychain".
            password_mode: wsp::PasswordMode::Ask,
            ..Default::default()
        };
        d.name = String::new();
        self.source_editor = Some(SourceEditor::new(d, None));
    }

    pub(super) fn open_editor(&mut self, si: usize) {
        let ds = self.sources[si].ds.clone();
        let id = ds.id.clone();
        self.source_editor = Some(SourceEditor::new(ds, Some(id)));
    }

    pub(super) fn duplicate_source(&mut self, si: usize) {
        let d = self.sources[si].ds.duplicate(wsp::new_id());
        let pw = self.known_password(si);
        let mut e = SourceEditor::new(d, None);
        if let Some(pw) = pw {
            e.password = pw;
            e.password_changed = true;
        }
        self.source_editor = Some(e);
    }

    pub(super) fn delete_source(&mut self, si: usize) {
        let s = self.sources.remove(si);
        s.db.send(Request::Disconnect);
        // X6b: only keychain sources have an entry to delete.
        if s.ds.password_mode.is_keychain() {
            self.secrets.delete(&s.ds.id);
        } else {
            self.secrets.forget(&s.ds.id);
        }
        let fallback = self
            .sources
            .first()
            .map(|s| s.ds.id.clone())
            .unwrap_or_default();
        if self.active_source == s.ds.id {
            self.active_source = fallback.clone();
        }
        for ci in 0..self.consoles.len() {
            if self.consoles[ci].source == s.ds.id {
                if fallback.is_empty() {
                    self.consoles[ci].source.clear();
                    self.consoles[ci].db.send(Request::Disconnect);
                } else {
                    self.bind_console(ci, &fallback.clone());
                }
            }
        }
        self.log(format!("data source {} deleted", s.ds.name), false);
    }

    /// Store the editor's draft: new source or update; returns its index.
    fn save_editor(&mut self) -> Result<usize, String> {
        let Some(e) = self.source_editor.as_ref() else {
            return Err("no editor".into());
        };
        let mut ds = e.built()?;
        let password = e.password.clone();
        let password_changed = e.password_changed;
        let editing = e.editing.clone();
        let si = match editing.and_then(|id| self.src_index(&id)) {
            Some(si) => {
                let was_saved = self.sources[si].saved;
                let old_id = self.sources[si].ds.id.clone();
                if !was_saved {
                    // The env / demo source becomes a saved one under a new id.
                    ds.id = wsp::new_id();
                    let pw = if password_changed {
                        password.clone()
                    } else {
                        self.known_password(si).unwrap_or_default()
                    };
                    self.store_password(&ds.id, &pw, &ds.password_mode, None);
                    for c in self.consoles.iter_mut().filter(|c| c.source == old_id) {
                        c.source = ds.id.clone();
                    }
                    if self.active_source == old_id {
                        self.active_source = ds.id.clone();
                    }
                    for c in &mut self.consoles {
                        for t in c.tabs.iter_mut().filter(|t| t.source_id == old_id) {
                            t.source_id = ds.id.clone();
                        }
                    }
                } else {
                    let old_mode = self.sources[si].ds.password_mode.clone();
                    if password_changed || old_mode != ds.password_mode {
                        // Unchanged field: the password already known (in
                        // memory, or from the keychain when moving off it).
                        let pw = if password_changed {
                            Some(password.clone())
                        } else if old_mode.is_keychain() {
                            self.known_password(si)
                        } else {
                            self.secrets.peek(&ds.id)
                        };
                        if let Some(pw) = pw {
                            self.store_password(&ds.id, &pw, &ds.password_mode, Some(&old_mode));
                        } else if old_mode.is_keychain() {
                            self.secrets.delete(&ds.id);
                        }
                    }
                }
                let changed = {
                    let o = &self.sources[si].ds;
                    o.host != ds.host
                        || o.port != ds.port
                        || o.user != ds.user
                        || o.database != ds.database
                        || o.ssl != ds.ssl
                        || o.ssh != ds.ssh
                        || o.password_mode != ds.password_mode
                        || o.guarded() != ds.guarded()
                } || password_changed;
                self.sources[si].ds = ds;
                self.sources[si].saved = true;
                let live = self.sources[si].connected.is_some() || self.sources[si].connecting;
                if changed && live {
                    // Reconnect everything bound to it with the new settings.
                    self.disconnect_source(si);
                    for c in self.consoles.iter_mut() {
                        c.connected = c.connected && c.source != self.sources[si].ds.id;
                    }
                    self.sources[si].connected = None;
                    self.connect_source(si);
                }
                si
            }
            None => {
                if password_changed || !password.is_empty() {
                    self.store_password(&ds.id, &password, &ds.password_mode, None);
                }
                let name = ds.name.clone();
                let s = SourceState::new(ds, true, &self.ctx);
                self.sources.push(s);
                self.log(format!("data source {name} added"), false);
                if self.active_source.is_empty() {
                    self.active_source = self.sources[self.sources.len() - 1].ds.id.clone();
                }
                self.sources.len() - 1
            }
        };
        Ok(si)
    }

    /// Keep a saved source's password by its mode (X6b): the keychain is
    /// written only for "Save in keychain"; leaving the keychain deletes the
    /// entry; the other modes keep it in memory for this session.
    fn store_password(
        &mut self,
        id: &str,
        pw: &str,
        mode: &wsp::PasswordMode,
        old: Option<&wsp::PasswordMode>,
    ) {
        // X8: a command source keeps nothing; drop what the old mode kept.
        if mode.command().is_some() {
            if old.is_some_and(|m| m.is_keychain()) {
                self.secrets.delete(id);
            }
            self.secrets.forget(id);
            return;
        }
        if !mode.is_keychain() {
            if old.is_some_and(|m| m.is_keychain()) {
                self.secrets.delete(id);
            }
            if pw.is_empty() {
                self.secrets.forget(id);
            } else {
                self.secrets.remember(id, pw.to_owned());
            }
            return;
        }
        match self.secrets.set(id, pw) {
            Stored::Keychain => self.log("password saved in the keychain", false),
            Stored::File => self.log("password saved in the master password file", false),
            Stored::Pending => {
                self.log(
                    "password kept in memory until the master password file is unlocked",
                    false,
                );
                self.open_master_prompt(String::new());
            }
            Stored::Session => self.log(
                "password kept for this session only (keychain unavailable)",
                false,
            ),
            Stored::Nothing => {}
        }
    }

    /// The connection editor window.
    pub(super) fn source_editor_window(&mut self, ctx: &egui::Context) {
        if self.source_editor.is_none() {
            return;
        }
        // Collect a finished test.
        if let Some(e) = self.source_editor.as_mut()
            && let TestState::Running(rx) = &e.test
            && let Ok(r) = rx.try_recv()
        {
            e.test = TestState::Done(r);
        }
        if let Some(e) = self.source_editor.as_mut()
            && let CmdTest::Running(rx) = &e.cmd_test
            && let Ok(r) = rx.try_recv()
        {
            e.cmd_test = CmdTest::Done(r);
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        let persistent = self.secrets.persistent();
        let file_backend = self.secrets.backend() == crate::secrets::Backend::File;
        let secrets_note = self.secrets.note.clone();
        let mut open = true;
        let mut do_test = false;
        let mut do_cmd_test = false;
        let mut do_save = false;
        let mut do_connect = false;
        let Some(e) = self.source_editor.as_mut() else {
            return;
        };
        let title = if e.editing.is_some() {
            "Edit data source"
        } else {
            "New data source"
        };
        let shown = crate::ui::dialog::modal(
            ctx,
            "source_editor",
            icon::DATABASE,
            title,
            crate::ui::dialog::W_M,
            false,
            |ui| {
                let label = |ui: &mut egui::Ui, t: &str| {
                    ui.label(RichText::new(t).color(p.text_dim));
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::LINK_SIMPLE).color(p.text_faint));
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut e.url)
                            .hint_text("paste postgres://user:pw@host:5432/db?sslmode=require")
                            .desired_width(f32::INFINITY),
                    );
                    if r.changed() && e.url.trim_end().len() > "postgres://".len() {
                        // Fill as soon as it parses; a half-typed URL just waits.
                        if wsp::parse_url(&e.url).is_ok() {
                            e.apply_url();
                        }
                    }
                    if r.lost_focus() && !e.url.trim().is_empty() {
                        e.apply_url();
                    }
                });
                if let Some((ok, n)) = &e.note {
                    ui.label(RichText::new(n).size(FS_SMALL).color(if *ok {
                        p.text_faint
                    } else {
                        p.danger
                    }));
                }
                ui.add_space(S2);
                egui::Grid::new("source_grid")
                    .num_columns(2)
                    .spacing([S3, S2])
                    .show(ui, |ui| {
                        label(ui, "Name");
                        ui.add(
                            egui::TextEdit::singleline(&mut e.draft.name)
                                .hint_text("shop-dev")
                                .desired_width(300.0),
                        );
                        ui.end_row();
                        label(ui, "Group");
                        let group_before = e.draft.group;
                        ui.horizontal(|ui| {
                            for g in Group::ALL {
                                ui.selectable_value(&mut e.draft.group, g, g.label());
                            }
                        });
                        // X9: a source moved to prod starts read-only.
                        if e.draft.group != group_before && e.draft.group == Group::Prod {
                            e.draft.set_access(wsp::AccessMode::ReadOnly);
                        }
                        ui.end_row();
                        label(ui, "Colour");
                        ui.horizontal(|ui| {
                            for hex in std::iter::once("").chain(wsp::SWATCHES) {
                                let c = wsp::parse_hex(hex)
                                    .map(|[r, g, b]| Color32::from_rgb(r, g, b));
                                let on = e.draft.color.eq_ignore_ascii_case(hex);
                                let (rect, r) =
                                    ui.allocate_exact_size(egui::vec2(18.0, 18.0), Sense::click());
                                let fill = c.unwrap_or(src_color(&DataSource {
                                    color: String::new(),
                                    ..e.draft.clone()
                                }));
                                ui.painter().circle_filled(rect.center(), 7.0, fill);
                                if on {
                                    ui.painter().circle_stroke(
                                        rect.center(),
                                        8.5,
                                        egui::Stroke::new(1.5, p.text),
                                    );
                                }
                                let r = r.on_hover_text(if hex.is_empty() {
                                    "group colour"
                                } else {
                                    hex
                                });
                                if r.clicked() {
                                    e.draft.color = hex.to_owned();
                                }
                            }
                            if e.draft.group == Group::Prod {
                                ui.label(
                                    RichText::new("prod is always red")
                                        .size(FS_SMALL)
                                        .color(p.text_faint),
                                );
                            }
                        });
                        ui.end_row();
                        label(ui, "Type");
                        ui.horizontal(|ui| {
                            for k in wsp::Kind::ALL {
                                let text = format!("{}  {}", engine_icon(k), k.label());
                                if ui.selectable_label(e.draft.kind == k, text).clicked()
                                    && e.draft.kind != k
                                {
                                    // Keep a typed port; swap the engine default.
                                    if e.port.trim() == e.draft.kind.default_port().to_string() {
                                        e.port = k.default_port().to_string();
                                    }
                                    e.draft.kind = k;
                                    e.test = TestState::Idle;
                                }
                            }
                        });
                        ui.end_row();
                        if e.draft.kind.networked() {
                            label(ui, "Host");
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut e.draft.host).desired_width(220.0),
                                );
                                ui.label(RichText::new("port").color(p.text_dim));
                                ui.add(egui::TextEdit::singleline(&mut e.port).desired_width(56.0));
                            });
                            ui.end_row();
                            label(ui, "User");
                            ui.add(egui::TextEdit::singleline(&mut e.draft.user).desired_width(300.0));
                            ui.end_row();
                            // X8: where the password comes from (4 ways).
                            label(ui, "Password");
                            ui.horizontal(|ui| {
                                let opts: Vec<(wsp::PwKind, &str, bool, &str)> = wsp::PwKind::ALL
                                    .iter()
                                    .map(|&k| {
                                        let (on, tip) = match k {
                                            wsp::PwKind::Keychain => (
                                                persistent,
                                                if file_backend {
                                                    "saved in the encrypted master password file on Save (no usable OS keychain)"
                                                } else {
                                                    "saved in the OS keychain on Save; the OS may ask once per session when connecting"
                                                },
                                            ),
                                            wsp::PwKind::Ask => (
                                                true,
                                                "asked for when connecting (remember for this session optional); nothing is saved",
                                            ),
                                            wsp::PwKind::Session => (
                                                true,
                                                "kept in memory until DBreak quits; asked for again next start",
                                            ),
                                            wsp::PwKind::Command => (
                                                true,
                                                "a command prints the password (AWS RDS IAM token, op read, vault …); run on every connect, never saved",
                                            ),
                                        };
                                        (k, k.label(), on, tip)
                                    })
                                    .collect();
                                if w::segmented(ui, &mut e.pw_kind, &opts) {
                                    e.cmd_test = CmdTest::Idle;
                                }
                            });
                            ui.end_row();
                            if e.pw_kind == wsp::PwKind::Command {
                                label(ui, "Command");
                                ui.add(
                                    egui::TextEdit::multiline(&mut e.pw_cmd)
                                        .font(TextStyle::Monospace)
                                        .desired_rows(2)
                                        .hint_text("aws rds generate-db-auth-token --hostname %HOSTNAME% --port %PORT% --username %USERNAME% --region ap-southeast-1")
                                        .desired_width(300.0),
                                )
                                .on_hover_text(
                                    "runs through sh -c (cmd /C on Windows) on every connect; the first line it prints is the password",
                                );
                                ui.end_row();
                                ui.label("");
                                ui.horizontal(|ui| {
                                    let running = matches!(e.cmd_test, CmdTest::Running(_));
                                    if ui
                                        .add_enabled(
                                            !running && !e.pw_cmd.trim().is_empty(),
                                            egui::Button::new(format!("{}  Test", icon::PLAY)),
                                        )
                                        .on_hover_text("run it now and show only whether it printed a password")
                                        .clicked()
                                    {
                                        do_cmd_test = true;
                                    }
                                    match &e.cmd_test {
                                        CmdTest::Idle => {}
                                        CmdTest::Running(_) => {
                                            ui.spinner();
                                        }
                                        CmdTest::Done(Ok(n)) => {
                                            ui.label(
                                                RichText::new(format!("ok ({n} chars)"))
                                                    .color(p.success),
                                            );
                                        }
                                        CmdTest::Done(Err(err)) => {
                                            ui.label(RichText::new(clip_error(err)).color(p.danger));
                                        }
                                    }
                                });
                                ui.end_row();
                                ui.label("");
                                ui.vertical(|ui| {
                                    ui.set_max_width(300.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(
                                                "%HOSTNAME% %PORT% %USERNAME% %DATABASE% are filled in · the first line \
                                                 printed is the password · 30 s timeout · errors go to Problems · \
                                                 minimal environment (PATH, HOME): put AWS_PROFILE=… in the command",
                                            )
                                            .size(FS_SMALL)
                                            .color(p.text_faint),
                                        )
                                        .wrap(),
                                    );
                                });
                                ui.end_row();
                            } else {
                                ui.label("");
                                let hint = if e.editing.is_some() && !e.password_changed {
                                    "unchanged (stored)"
                                } else {
                                    "password"
                                };
                                if ui
                                    .add(
                                        egui::TextEdit::singleline(&mut e.password)
                                            .password(true)
                                            .hint_text(hint)
                                            .desired_width(300.0),
                                    )
                                    .changed()
                                {
                                    e.password_changed = true;
                                }
                                ui.end_row();
                                ui.label("");
                                ui.label(
                                    RichText::new(match (&secrets_note, e.pw_kind) {
                                        (Some(n), _) => n.clone(),
                                        (None, wsp::PwKind::Keychain) if file_backend => {
                                            "kept in the encrypted master password file (written on Save), never in workspace.toml".into()
                                        }
                                        (None, wsp::PwKind::Keychain) if persistent => {
                                            "kept in the OS keychain (written on Save), never in workspace.toml".into()
                                        }
                                        (None, wsp::PwKind::Ask) => {
                                            "asked for on connect; a password typed here is kept for this session".into()
                                        }
                                        (None, _) => "kept for this session only".into(),
                                    })
                                    .size(FS_SMALL)
                                    .color(if secrets_note.is_some() && persistent {
                                        p.yolk_text
                                    } else {
                                        p.text_faint
                                    }),
                                );
                                ui.end_row();
                            }
                            label(ui, "Database");
                            ui.add(
                                egui::TextEdit::singleline(&mut e.draft.database).desired_width(300.0),
                            );
                            ui.end_row();
                            label(ui, "SSL");
                            ui.horizontal(|ui| {
                                for m in SslMode::ALL {
                                    ui.selectable_value(&mut e.draft.ssl, m, m.label())
                                        .on_hover_text(match m {
                                            SslMode::Disable => "plain TCP",
                                            SslMode::Prefer => "TLS when the server offers it, certificate not checked",
                                            SslMode::Require => "TLS or fail, certificate not checked (libpq semantics)",
                                            SslMode::VerifyFull => "TLS, certificate chain and host name checked against the system trust store",
                                        });
                                }
                            });
                            ui.end_row();
                        } else {
                            label(ui, "File");
                            ui.add(
                                egui::TextEdit::singleline(&mut e.draft.path)
                                    .hint_text(if e.draft.kind == wsp::Kind::Duckdb {
                                        "~/data/shop.duckdb  or  :memory:"
                                    } else {
                                        "~/data/shop.sqlite  or  :memory:"
                                    })
                                    .desired_width(300.0),
                            );
                            ui.end_row();
                            ui.label("");
                            ui.horizontal(|ui| {
                                if ui
                                    .button(format!("{}  Choose…", icon::FOLDER_OPEN))
                                    .on_hover_text("pick an existing database file")
                                    .clicked()
                                    && let Some(f) = match e.draft.kind {
                                        wsp::Kind::Duckdb => rfd::FileDialog::new()
                                            .add_filter("DuckDB", &["duckdb", "ddb", "db"]),
                                        _ => rfd::FileDialog::new().add_filter(
                                            "SQLite",
                                            &["sqlite", "sqlite3", "db", "db3"],
                                        ),
                                    }
                                    .add_filter("All files", &["*"])
                                    .pick_file()
                                {
                                    e.draft.path = f.to_string_lossy().into_owned();
                                    if e.draft.name.trim().is_empty() {
                                        e.draft.name = wsp::file_label(&e.draft.path);
                                    }
                                }
                                if ui
                                    .button(format!("{}  Create new…", icon::FILE_PLUS))
                                    .on_hover_text("create an empty database file")
                                    .clicked()
                                    && let Some(f) = rfd::FileDialog::new()
                                        .set_file_name(if e.draft.kind == wsp::Kind::Duckdb {
                                            "new.duckdb"
                                        } else {
                                            "new.sqlite"
                                        })
                                        .save_file()
                                {
                                    let path = f.to_string_lossy().into_owned();
                                    e.note = Some(if e.draft.kind == wsp::Kind::Duckdb {
                                        // DuckDB creates the file when it first opens it.
                                        (true, format!("{path} is created on Connect"))
                                    } else {
                                        match db::sqlite::create_file(&path) {
                                            Ok(()) => (true, format!("created {path}")),
                                            Err(err) => (false, err.to_string()),
                                        }
                                    });
                                    e.draft.path = path;
                                    if e.draft.name.trim().is_empty() {
                                        e.draft.name = wsp::file_label(&e.draft.path);
                                    }
                                }
                                if ui
                                    .selectable_label(e.draft.path == ":memory:", "In-memory")
                                    .on_hover_text(
                                        "a database that lives while the app runs (shared by its consoles)",
                                    )
                                    .clicked()
                                {
                                    e.draft.path = ":memory:".into();
                                }
                            });
                            ui.end_row();
                        }
                        label(ui, "Pre-connect");
                        ui.add(
                            egui::TextEdit::singleline(&mut e.draft.pre_connect)
                                .hint_text("cloud-sql-proxy my-project:region:db --port 5433")
                                .desired_width(300.0),
                        )
                        .on_hover_text(
                            "a command \"Open terminal here\" starts first, in the background (a proxy or ssh -L)",
                        );
                        ui.end_row();
                        label(ui, "Access");
                        ui.vertical(|ui| {
                            // X9: read-only / read-write / full (docs/SAFETY.md).
                            let mut mode = e.draft.access();
                            let opts: Vec<(wsp::AccessMode, &str, bool, &str)> =
                                wsp::AccessMode::ALL
                                    .iter()
                                    .map(|m| (*m, m.label(), true, m.help()))
                                    .collect();
                            if w::segmented(ui, &mut mode, &opts) {
                                e.draft.set_access(mode);
                            }
                            ui.label(
                                RichText::new(mode.help())
                                    .size(FS_SMALL)
                                    .color(if mode == wsp::AccessMode::ReadOnly {
                                        p.danger
                                    } else {
                                        p.text_dim
                                    }),
                            );
                            ui.horizontal(|ui| {
                                if e.draft.group != Group::Prod {
                                    let mut ask = !e.draft.no_confirm;
                                    if ui
                                        .checkbox(&mut ask, "confirm risky writes")
                                        .on_hover_text(
                                            "the dialog before deletes, multi-row updates, Truncate / Drop, \
                                             Commit and linter warnings (UPDATE / DELETE without WHERE always asks)",
                                        )
                                        .changed()
                                    {
                                        e.draft.no_confirm = !ask;
                                    }
                                }
                                if mode == wsp::AccessMode::Full && e.draft.group != Group::Prod {
                                    ui.checkbox(
                                        &mut e.draft.skip_commit_preview,
                                        "commit grid edits without the preview",
                                    )
                                    .on_hover_text(
                                        "full access only: Submit sends staged edits without listing \
                                         the statements first (never for prod)",
                                    );
                                }
                            });
                        });
                        ui.end_row();
                        // X9 (4): what the AI assistant / MCP clients see.
                        label(ui, "AI privacy");
                        ui.vertical(|ui| {
                            let mut pv = e.draft.ai_privacy();
                            let opts: Vec<(wsp::AiPrivacy, &str, bool, &str)> = wsp::AiPrivacy::ALL
                                .iter()
                                .map(|m| (*m, m.label(), true, m.help()))
                                .collect();
                            if w::segmented(ui, &mut pv, &opts) {
                                e.draft.ai.privacy = Some(pv);
                            }
                            let default = wsp::AiPrivacy::default_for(e.draft.group);
                            ui.label(
                                RichText::new(format!(
                                    "{}{}",
                                    pv.help(),
                                    if e.draft.ai.privacy.is_none() {
                                        format!(" (default for {})", e.draft.group.label().to_lowercase())
                                    } else if pv == default {
                                        String::new()
                                    } else {
                                        format!(" (default: {})", default.label())
                                    }
                                ))
                                .size(FS_SMALL)
                                .color(if pv == wsp::AiPrivacy::Nothing {
                                    p.danger
                                } else {
                                    p.text_dim
                                }),
                            );
                        });
                        ui.end_row();
                        if e.draft.kind.networked() {
                            label(ui, "SSH");
                            ui.checkbox(&mut e.use_ssh, "connect through an SSH tunnel");
                            ui.end_row();
                        }
                        if e.use_ssh && e.draft.kind.networked() {
                            // X9 (3): which client opens the tunnel.
                            let have_ssh = dbreak_driver::ssh_system::ssh_program().is_some();
                            label(ui, "  SSH client");
                            ui.vertical(|ui| {
                                let opts = [
                                    (
                                        wsp::SshMode::System,
                                        "system ssh",
                                        have_ssh || e.ssh.mode == wsp::SshMode::System,
                                        if have_ssh {
                                            "the ssh program on PATH: ~/.ssh/config aliases, ProxyJump, \
                                             the agent and hardware keys work as in a terminal"
                                        } else {
                                            "no ssh program on PATH"
                                        },
                                    ),
                                    (
                                        wsp::SshMode::Builtin,
                                        "built-in",
                                        true,
                                        "DBreak's own client: a key file without passphrase, or the \
                                         ssh-agent; ~/.ssh/config is not read",
                                    ),
                                ];
                                w::segmented(ui, &mut e.ssh.mode, &opts);
                                let note = match (e.ssh.mode, have_ssh) {
                                    (wsp::SshMode::System, true) => {
                                        "runs ssh -N -L without prompts (BatchMode): a key with a \
                                         passphrase must be in the agent"
                                    }
                                    (wsp::SshMode::System, false) => {
                                        "no ssh program found on PATH: install OpenSSH or use built-in"
                                    }
                                    (wsp::SshMode::Builtin, _) => {
                                        "host key must be in ~/.ssh/known_hosts"
                                    }
                                };
                                ui.label(
                                    RichText::new(note).size(FS_SMALL).color(
                                        if e.ssh.mode == wsp::SshMode::System && !have_ssh {
                                            p.danger
                                        } else {
                                            p.text_faint
                                        },
                                    ),
                                );
                            });
                            ui.end_row();
                            let system = e.ssh.mode == wsp::SshMode::System;
                            label(ui, "  SSH host");
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut e.ssh.host)
                                        .hint_text(if system {
                                            "bastion.example.com or a ~/.ssh/config alias"
                                        } else {
                                            "bastion.example.com"
                                        })
                                        .desired_width(220.0),
                                );
                                ui.label(RichText::new("port").color(p.text_dim));
                                ui.add(
                                    egui::TextEdit::singleline(&mut e.ssh_port).desired_width(56.0),
                                );
                            });
                            ui.end_row();
                            label(ui, "  SSH user");
                            ui.add(
                                egui::TextEdit::singleline(&mut e.ssh.user)
                                    .hint_text(if system { "empty: from ~/.ssh/config" } else { "" })
                                    .desired_width(300.0),
                            );
                            ui.end_row();
                            label(ui, "  Key file");
                            ui.add(
                                egui::TextEdit::singleline(&mut e.ssh.key_path)
                                    .hint_text(if system {
                                        "empty: ~/.ssh/config and the agent"
                                    } else {
                                        "~/.ssh/id_ed25519 — empty: ssh-agent"
                                    })
                                    .desired_width(300.0),
                            );
                            ui.end_row();
                            ui.label("");
                            ui.label(
                                RichText::new(
                                    "DB host / port are as seen from the SSH server",
                                )
                                .size(FS_SMALL)
                                .color(p.text_faint),
                            );
                            ui.end_row();
                        }
                    });
                ui.add_space(S2);
                match &e.test {
                    TestState::Idle => {}
                    TestState::Running(_) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("testing…").color(p.text_dim));
                        });
                    }
                    TestState::Done(report) => {
                        let ok = report.ok();
                        let (fg, bg) = if ok {
                            (p.success, p.row_inserted)
                        } else {
                            (p.danger, p.danger_bg)
                        };
                        w::callout(ui, fg, bg, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                let (ic, head) = match (ok, &report.version, report.failed()) {
                                    (true, Some(v), _) => {
                                        (icon::CHECK_CIRCLE, format!("Connected · {v}"))
                                    }
                                    (_, _, Some(f)) => {
                                        (icon::WARNING_CIRCLE, format!("Failed at {}", f.name))
                                    }
                                    _ => (icon::CHECK_CIRCLE, "Connected".to_owned()),
                                };
                                ui.label(RichText::new(ic).color(fg));
                                ui.label(RichText::new(head).strong());
                            });
                            egui::Grid::new("test-stages")
                                .num_columns(3)
                                .spacing([S2, 2.0])
                                .show(ui, |ui| {
                                    for st in &report.stages {
                                        let (ic, c) = match st.result {
                                            Ok(_) => (icon::CHECK, p.success),
                                            Err(_) => (icon::X, p.danger),
                                        };
                                        ui.label(
                                            RichText::new(format!("{ic}  {}", st.name)).color(c),
                                        );
                                        ui.label(
                                            RichText::new(format!("{} ms", st.ms))
                                                .color(p.text_dim)
                                                .size(FS_SMALL),
                                        );
                                        let text = match &st.result {
                                            Ok(t) => t.clone(),
                                            Err(e) => clip_error(e),
                                        };
                                        ui.label(RichText::new(text).size(FS_SMALL).color(
                                            if st.result.is_ok() {
                                                p.text_dim
                                            } else {
                                                p.text
                                            },
                                        ));
                                        ui.end_row();
                                    }
                                });
                        });
                    }
                }
                crate::ui::dialog::footer(ui, |ui| {
                    let testing = matches!(e.test, TestState::Running(_));
                    if crate::ui::dialog::primary(ui, "Save & connect", true, false).clicked()
                        || crate::ui::dialog::confirm_key(ui, false)
                    {
                        do_save = true;
                        do_connect = true;
                    }
                    if crate::ui::dialog::secondary(ui, "Save").clicked() {
                        do_save = true;
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        open = false;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                !testing,
                                egui::Button::new(format!(
                                    "{}  Test connection",
                                    icon::PLUGS_CONNECTED
                                )),
                            )
                            .clicked()
                        {
                            do_test = true;
                        }
                    });
                });
            },
        );
        if shown.cancel {
            open = false;
        }
        if do_test {
            self.start_test();
        }
        if do_cmd_test {
            self.start_cmd_test();
        }
        if do_save {
            match self.save_editor() {
                Ok(si) => {
                    self.source_editor = None;
                    if do_connect {
                        self.connect_source(si);
                        let id = self.sources[si].ds.id.clone();
                        let ci = self.active;
                        if self.consoles[ci].source.is_empty()
                            || self.src_index(&self.consoles[ci].source).is_none()
                        {
                            self.bind_console(ci, &id);
                        }
                    }
                    return;
                }
                Err(err) => {
                    if let Some(e) = self.source_editor.as_mut() {
                        e.note = Some((false, err));
                    }
                }
            }
        }
        if !open {
            self.source_editor = None;
        }
    }

    /// X8: run the editor's password command on a background thread; only
    /// "ok (n chars)" or the error comes back, never the value.
    pub(super) fn start_cmd_test(&mut self) {
        let Some(e) = self.source_editor.as_mut() else {
            return;
        };
        let cmd = e.pw_cmd.trim().to_owned();
        let vars = crate::secrets::command::Vars {
            host: e.draft.host.clone(),
            port: e.port.trim().parse().unwrap_or(e.draft.kind.default_port()),
            user: e.draft.user.clone(),
            database: e.draft.database.clone(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        crate::logging::spawn("password-command-test", move || {
            let r = crate::secrets::command::run(&cmd, &vars, crate::secrets::command::TIMEOUT)
                .map(|pw| pw.chars().count())
                .map_err(|err| err.to_string());
            tx.send(r).log_warn("report the password command test");
            ctx.request_repaint();
        });
        e.cmd_test = CmdTest::Running(rx);
    }

    /// Run "Test connection" for the editor's draft on a background thread.
    pub(super) fn start_test(&mut self) {
        let Some(e) = self.source_editor.as_ref() else {
            return;
        };
        let ds = match e.built() {
            Ok(d) => d,
            Err(err) => {
                if let Some(e) = self.source_editor.as_mut() {
                    e.test = TestState::Done(db::TestReport {
                        version: None,
                        stages: vec![db::TestStage {
                            name: "settings",
                            ms: 0,
                            result: Err(err),
                        }],
                    });
                }
                return;
            }
        };
        let pw = if e.password_changed {
            e.password.clone()
        } else {
            let id = e.editing.clone().unwrap_or_default();
            self.src_index(&id)
                .and_then(|si| self.known_password(si))
                .unwrap_or_default()
        };
        let mut info = ConnectionInfo::from_source(&ds, pw);
        info.read_only = true;
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        crate::logging::spawn("test-connection", move || {
            tx.send(db::test_connection_stages(&info))
                .log_debug("connection test: editor closed");
            ctx.request_repaint();
        });
        if let Some(e) = self.source_editor.as_mut() {
            e.test = TestState::Running(rx);
        }
    }

    // ----------------------------------------------------------- explorer

    pub(super) fn schema_tree(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let mut acts: Vec<ExplorerAct> = Vec::new();
        let mut new_source = false;
        let mut open_files = false;
        let total: usize = self.sources.iter().map(|s| s.tables.len()).sum();
        w::panel_header(ui, "Explorer", |ui| {
            if w::icon_button(ui, icon::PLUS, "New data source").clicked() {
                new_source = true;
            }
            if w::icon_button(
                ui,
                icon::FILE_CSV,
                "Open data file: CSV, TSV, Parquet or JSON as tables (DuckDB, in memory)",
            )
            .clicked()
            {
                open_files = true;
            }
            if total > 0 {
                w::badge(ui, &total.to_string(), p.text_dim, p.surface2);
            }
        });
        search_box(ui, &mut self.explorer_filter, "Filter tables…");
        // W2c: a .csv dropped on the window while the explorer is open
        // imports into the connected source; X9 (3): other data files (and
        // a .csv with nothing connected) open as tables of a DuckDB source.
        let can_import = self.sources.iter().any(|s| s.connected.is_some());
        let import_csv = |p: &std::path::Path| {
            can_import
                && import_dialog::is_csv_path(p)
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("csv"))
        };
        let hovering: Vec<std::path::PathBuf> = ui.ctx().input(|i| {
            i.raw
                .hovered_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if hovering.iter().any(|p| import_csv(p)) {
            ui.label(
                RichText::new(format!(
                    "{}  Drop to import into a new table",
                    icon::UPLOAD_SIMPLE
                ))
                .color(p.accent_text),
            );
        } else if hovering.iter().any(|p| datafiles::is_data_path(p)) {
            ui.label(
                RichText::new(format!(
                    "{}  Drop to open as tables (DuckDB)",
                    icon::FILE_CSV
                ))
                .color(p.accent_text),
            );
        }
        let dropped: Vec<std::path::PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if let Some(path) = dropped.iter().find(|p| import_csv(p)) {
            self.import_dropped(path.clone());
        } else if dropped.iter().any(|p| datafiles::is_data_path(p)) {
            self.open_data_files(dropped);
        }
        ui.add_space(S1);
        if self.sources.is_empty() {
            w::empty_state(
                ui,
                icon::PLUGS,
                "No data sources",
                "Add one to browse schemas and tables.",
                &[],
            );
            ui.vertical_centered(|ui| {
                if w::primary_button(ui, true, icon::PLUS, "New data source…").clicked() {
                    new_source = true;
                }
            });
        } else {
            let filter = self.explorer_filter.trim().to_ascii_lowercase();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for si in 0..self.sources.len() {
                        self.source_node(ui, si, &filter, &mut acts);
                    }
                });
        }
        if new_source {
            self.open_editor_new();
        }
        if open_files {
            self.pick_data_files();
        }
        for a in acts {
            match a {
                ExplorerAct::OpenTable(si, s, n, new_tab) => {
                    self.open_table_of(si, &s, &n, new_tab);
                }
                ExplorerAct::TableStats(si, s, n) => self.request_table_stats(si, s, n),
                ExplorerAct::ObjectDdl(si, s, n, k) => self.open_object_ddl(si, &s, &n, Some(&k)),
                ExplorerAct::Copy(text, what) => {
                    ui.ctx().copy_text(text);
                    self.notify(ToastKind::Info, format!("Copied {what}"));
                }
                ExplorerAct::ConsoleSelect(si, s, n) => self.console_select(si, &s, &n),
                ExplorerAct::SchemaConsole(si, s) => self.schema_console(si, &s),
                ExplorerAct::ErdTable(si, s, n) => self.erd_table(si, &s, &n),
                ExplorerAct::ExportTable(si, s, n) => self.export_table(si, &s, &n),
                ExplorerAct::Generate(si, s, n) => self.open_generator(si, &s, &n),
                ExplorerAct::Describe(si, s, n) => self.open_describe(si, &s, &n),
                ExplorerAct::ExportSchema(si, s) => self.export_schema(si, &s),
                ExplorerAct::Rename(si, s, n) => self.start_rename(si, &s, &n),
                ExplorerAct::FilterColumn(si, s, n, c) => self.filter_by_column(si, &s, &n, &c),
                ExplorerAct::ExternalTerminal(si) => self.open_external_terminal_for(si),
                ExplorerAct::Import(si, into) => self.open_import(si, into, None),
                ExplorerAct::Compare(si, schema) => self.open_compare(Some((si, schema))),
                ExplorerAct::FindUsages(q, name) => self.find_usages(q, name),
                ExplorerAct::Properties(si) => {
                    self.props_source = Some(self.sources[si].ds.id.clone());
                }
                ExplorerAct::Danger(si, s, n, drop) => self.table_danger(si, &s, &n, drop),
                ExplorerAct::Ddl(si, s, n) => {
                    self.console_for_source(si);
                    self.open_ddl(&s, &n);
                }
                ExplorerAct::Paste(name) => {
                    let c = &mut self.consoles[self.active];
                    let at = c.cursor.as_ref().map(|r| r.end).unwrap_or(c.editor.len());
                    let at = at.min(c.editor.len());
                    c.editor.insert_str(at, &name);
                }
                ExplorerAct::Connect(si) => {
                    self.sources[si].failed = None;
                    self.connect_source(si);
                }
                ExplorerAct::Disconnect(si) => self.disconnect_source(si),
                ExplorerAct::Reload(si) => self.reload_schema(si),
                ExplorerAct::Edit(si) => self.open_editor(si),
                ExplorerAct::Duplicate(si) => self.duplicate_source(si),
                ExplorerAct::Delete(si) => self.request_delete_source(si),
                ExplorerAct::NewConsole(si) => {
                    let id = self.sources[si].ds.id.clone();
                    self.new_console_bound(&id);
                }
                ExplorerAct::Terminal(si) => self.open_terminal_for(si),
                ExplorerAct::Erd(si, scope, select) => {
                    let id = self.sources[si].ds.id.clone();
                    self.open_erd(&id, scope, crate::ui::canvas::Mode::Diagram, select);
                }
                ExplorerAct::Toggle(id) => {
                    let mut st = egui::collapsing_header::CollapsingState::load_with_default_open(
                        ui.ctx(),
                        id,
                        false,
                    );
                    st.toggle(ui);
                    st.store(ui.ctx());
                }
            }
        }
    }

    /// One data source root: header row, then schemas → tables.
    fn source_node(&self, ui: &mut egui::Ui, si: usize, filter: &str, acts: &mut Vec<ExplorerAct>) {
        let p = pal(ui);
        let s = &self.sources[si];
        let id = ui.make_persistent_id(("source", &s.ds.id));
        // Unsaved (env / demo) sources start open; saved ones connect when
        // you open them.
        let state = egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            id,
            !s.saved,
        );
        if state.is_open() && s.connected.is_none() && !s.connecting && s.failed.is_none() {
            acts.push(ExplorerAct::Connect(si));
        }
        let active = self.consoles[self.active].source == s.ds.id;
        let (_, header, _) = state
            .show_header(ui, |ui| {
                ui.spacing_mut().item_spacing.x = S1 + 2.0;
                let glyph = if s.ds.ssh.is_some() {
                    icon::TREE_VIEW
                } else {
                    engine_icon(s.ds.kind)
                };
                let col = src_color(&s.ds);
                ui.label(RichText::new(glyph).color(col))
                    .on_hover_text(s.ds.kind.label());
                let name = RichText::new(&s.ds.name)
                    .family(crate::ui::tokens::semibold())
                    .color(if active { p.text } else { p.text_dim });
                let r = ui
                    .add(egui::Label::new(name).sense(Sense::click()))
                    .on_hover_text(format!(
                        "{}{}\ndouble-click: open · right-click: more",
                        s.ds.label(),
                        match &s.failed {
                            Some(e) => format!("\n{}", clip_error(e)),
                            None => String::new(),
                        }
                    ));
                w::badge(ui, s.ds.kind.short(), p.text_faint, p.surface2)
                    .on_hover_text(s.ds.kind.label());
                if s.ds.group != Group::None {
                    w::badge(ui, s.ds.group.label(), col, p.surface2);
                }
                if !s.saved && !s.ds.data_files.is_empty() {
                    w::badge(ui, "files", p.text_faint, p.surface2).on_hover_text(format!(
                        "data files opened as views (this session only):\n{}",
                        s.ds.data_files.join("\n")
                    ));
                } else if !s.saved {
                    w::badge(ui, "env", p.text_faint, p.surface2)
                        .on_hover_text("from environment variables; Edit → Save to keep it");
                }
                // X9: the access mode (full, the old default, shows nothing).
                match s.effective_access() {
                    wsp::AccessMode::ReadOnly => {
                        w::badge(ui, "RO", p.danger, p.danger_bg).on_hover_text(format!(
                            "read-only: {}",
                            wsp::AccessMode::ReadOnly.help()
                        ));
                    }
                    wsp::AccessMode::ReadWrite => {
                        w::badge(ui, "RW", p.yolk_text, p.cell_modified).on_hover_text(format!(
                            "read-write: {}",
                            wsp::AccessMode::ReadWrite.help()
                        ));
                    }
                    wsp::AccessMode::Full if s.ds.access() != wsp::AccessMode::Full => {
                        ui.label(
                            RichText::new(icon::LOCK_SIMPLE_OPEN)
                                .color(p.yolk_text)
                                .size(12.0),
                        )
                        .on_hover_text("writes allowed for a while");
                    }
                    wsp::AccessMode::Full => {}
                }
                if s.connecting {
                    ui.add(egui::Spinner::new().size(11.0));
                } else if s.connected.is_some() {
                    w::dot(ui, p.success);
                } else if s.failed.is_some() {
                    ui.label(
                        RichText::new(icon::WARNING_CIRCLE)
                            .color(p.danger)
                            .size(12.0),
                    );
                }
                r
            })
            .body(|ui| self.source_body(ui, si, filter, acts));
        let r = header.inner;
        if r.double_clicked() {
            acts.push(ExplorerAct::Toggle(id));
        }
        let force = self.demo_menu() == Some(menus::DemoMenu::Source) && si == 0;
        menus::menu_on(&r, force, |ui| self.source_menu(ui, si, acts));
    }

    fn source_body(&self, ui: &mut egui::Ui, si: usize, filter: &str, acts: &mut Vec<ExplorerAct>) {
        let p = pal(ui);
        let s = &self.sources[si];
        if s.connecting {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("connecting…").color(p.text_faint));
            });
            return;
        }
        if let Some(e) = &s.failed {
            ui.label(RichText::new(clip_error(e)).size(FS_SMALL).color(p.danger));
            ui.horizontal(|ui| {
                if ui.small_button("Retry").clicked() {
                    acts.push(ExplorerAct::Connect(si));
                }
                if ui.small_button("Edit…").clicked() {
                    acts.push(ExplorerAct::Edit(si));
                }
            });
            return;
        }
        if s.connected.is_none() {
            ui.label(RichText::new("not connected").color(p.text_faint));
            return;
        }
        if s.tables.is_empty() {
            ui.label(RichText::new("no tables yet").color(p.text_faint));
            return;
        }
        let mut by_schema: BTreeMap<&str, Vec<&TableInfo>> = BTreeMap::new();
        for t in &s.tables {
            if filter.is_empty() || t.name.to_ascii_lowercase().contains(filter) {
                by_schema.entry(t.schema.as_str()).or_default().push(t);
            }
        }
        let sid = s.ds.id.as_str();
        let dim = |t: String| RichText::new(t).size(FS_SMALL).color(p.text_faint);
        for (schema, tables) in by_schema {
            let schema_header = egui::CollapsingHeader::new(
                RichText::new(format!("{}  {schema}", icon::FOLDER_SIMPLE))
                    .family(crate::ui::tokens::semibold()),
            )
            .id_salt(("schema", sid, schema))
            .default_open(schema == "public" || !filter.is_empty())
            .show(ui, |ui| {
                for t in tables {
                    let key = (t.schema.clone(), t.name.clone());
                    let fks = grid::fk_columns(t);
                    let glyph = shell::table_icon(&t.kind);
                    let demo_here =
                        si == 0 && (t.schema.as_str(), t.name.as_str()) == menus::DEMO_TABLE;
                    let demo = self.demo_menu().filter(|_| demo_here);
                    let mut header = egui::CollapsingHeader::new(
                        RichText::new(format!("{glyph}  {}", t.name)).color(p.text),
                    )
                    .id_salt((sid, &key));
                    if demo == Some(menus::DemoMenu::Column) {
                        header = header.open(Some(true));
                    }
                    let header = header.show(ui, |ui| {
                        egui::CollapsingHeader::new(
                            RichText::new(format!("columns  {}", t.columns.len()))
                                .color(p.text_dim),
                        )
                        .id_salt((sid, &key, "cols"))
                        .default_open(true)
                        .show(ui, |ui| {
                            for c in &t.columns {
                                let fk = fks.contains(&c.name);
                                let r = ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = S1 + 2.0;
                                    let (g, col) = if c.is_pk {
                                        (icon::KEY, p.yolk_text)
                                    } else if fk {
                                        (icon::LINK, p.accent_text)
                                    } else {
                                        (icon::COLUMNS, p.text_faint)
                                    };
                                    ui.label(RichText::new(g).color(col));
                                    ui.label(RichText::new(&c.name).color(p.text));
                                    let null = if c.nullable { "" } else { " not null" };
                                    ui.label(dim(format!("{}{null}", c.data_type)));
                                });
                                let mut tip = String::new();
                                if let Some(d) = &c.default {
                                    tip.push_str(&format!("default {d}\n"));
                                }
                                if let Some(cm) = &c.comment {
                                    tip.push_str(cm);
                                }
                                let r = r.response.interact(Sense::click());
                                let r = if tip.is_empty() {
                                    r
                                } else {
                                    r.on_hover_text(tip)
                                };
                                let force = demo == Some(menus::DemoMenu::Column)
                                    && c.name == menus::DEMO_COLUMN;
                                menus::menu_on(&r, force, |ui| {
                                    self.column_menu(ui, si, t, &c.name, acts)
                                });
                            }
                        });
                        if !t.constraints.is_empty() {
                            egui::CollapsingHeader::new(
                                RichText::new(format!("keys  {}", t.constraints.len()))
                                    .color(p.text_dim),
                            )
                            .id_salt((sid, &key, "keys"))
                            .show(ui, |ui| {
                                for k in &t.constraints {
                                    let g = match k.kind {
                                        ConstraintKind::Primary => icon::KEY,
                                        ConstraintKind::Foreign => icon::LINK,
                                        ConstraintKind::Unique => icon::FINGERPRINT,
                                        ConstraintKind::Check => icon::CHECK_SQUARE,
                                        ConstraintKind::Exclusion => icon::PROHIBIT,
                                        ConstraintKind::Other(_) => icon::CIRCLE_DASHED,
                                    };
                                    let kind = k.kind.badge();
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(g).color(p.text_dim));
                                        ui.label(&k.name);
                                        ui.label(dim(kind.to_owned()));
                                    })
                                    .response
                                    .on_hover_text(&k.definition);
                                }
                            });
                        }
                        if !t.indexes.is_empty() {
                            egui::CollapsingHeader::new(
                                RichText::new(format!("indexes  {}", t.indexes.len()))
                                    .color(p.text_dim),
                            )
                            .id_salt((sid, &key, "idx"))
                            .show(ui, |ui| {
                                for i in &t.indexes {
                                    let kind = if i.primary {
                                        "primary"
                                    } else if i.unique {
                                        "unique"
                                    } else {
                                        ""
                                    };
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(icon::LIST_MAGNIFYING_GLASS)
                                                .color(p.text_dim),
                                        );
                                        ui.label(&i.name);
                                        ui.label(dim(kind.to_owned()));
                                    })
                                    .response
                                    .on_hover_text(&i.definition);
                                }
                            });
                        }
                    });
                    let hr = header.header_response;
                    if hr.double_clicked() {
                        let new_tab = ui.input(|i| i.modifiers.command);
                        acts.push(ExplorerAct::OpenTable(
                            si,
                            key.0.clone(),
                            key.1.clone(),
                            new_tab,
                        ));
                    }
                    // W4b: size and maintenance times, fetched on first hover.
                    if hr.hovered() && !s.table_stats.contains_key(&key) {
                        acts.push(ExplorerAct::TableStats(si, key.0.clone(), key.1.clone()));
                    }
                    let hr =
                        hr.on_hover_text(RichText::new(navigate::table_tooltip(s, t)).monospace());
                    let force = demo == Some(menus::DemoMenu::Table);
                    menus::menu_on(&hr, force, |ui| self.table_menu(ui, si, t, acts));
                }
                // X6: routines, sequences and triggers of the schema.
                self.object_groups(ui, si, schema, filter, acts);
            });
            let force = si == 0
                && schema == menus::DEMO_TABLE.0
                && self.demo_menu() == Some(menus::DemoMenu::Schema);
            menus::menu_on(&schema_header.header_response, force, |ui| {
                self.schema_menu(ui, si, schema, acts)
            });
        }
    }

    /// Source dropdown (console header, top bar) `width` wide (150 in
    /// full). Returns the picked id.
    pub(super) fn source_combo(
        &self,
        ui: &mut egui::Ui,
        salt: impl std::hash::Hash + std::fmt::Debug,
        current: &str,
        width: f32,
    ) -> Option<String> {
        let p = pal(ui);
        let cur = self.src_index(current);
        let text: egui::WidgetText = match cur {
            Some(si) => source_job(&self.sources[si].ds, p.text, 12.5).into(),
            None => RichText::new("no data source").color(p.text_faint).into(),
        };
        let mut picked = None;
        egui::ComboBox::from_id_salt(salt)
            .selected_text(text)
            .width(width)
            .show_ui(ui, |ui| {
                for s in &self.sources {
                    let mut job = source_job(&s.ds, p.text, 13.0);
                    if s.ds.group != Group::None {
                        job.append(
                            &format!("  {}", s.ds.group.label()),
                            0.0,
                            TextFormat {
                                font_id: FontId::proportional(11.0),
                                color: p.text_faint,
                                ..Default::default()
                            },
                        );
                    }
                    if ui
                        .selectable_label(s.ds.id == current, job)
                        .on_hover_text(s.ds.label())
                        .clicked()
                    {
                        picked = Some(s.ds.id.clone());
                    }
                }
            });
        picked.filter(|id| id != current)
    }

    /// X6: `functions N` / `sequences N` / `triggers N` under a schema; a
    /// click opens the object's DDL.
    fn object_groups(
        &self,
        ui: &mut egui::Ui,
        si: usize,
        schema: &str,
        filter: &str,
        acts: &mut Vec<ExplorerAct>,
    ) {
        let p = pal(ui);
        let s = &self.sources[si];
        type InGroup = fn(&RoutineKind) -> bool;
        let groups: [(&str, InGroup, &str); 3] = [
            (
                "routines",
                |k| {
                    matches!(
                        k,
                        RoutineKind::Function
                            | RoutineKind::Procedure
                            | RoutineKind::Aggregate
                            | RoutineKind::Window
                    )
                },
                icon::FUNCTION,
            ),
            (
                "sequences",
                |k| *k == RoutineKind::Sequence,
                icon::LIST_NUMBERS,
            ),
            ("triggers", |k| *k == RoutineKind::Trigger, icon::LIGHTNING),
        ];
        for (label, in_group, glyph) in groups {
            let objs: Vec<&crate::driver::RoutineInfo> = s
                .routines
                .iter()
                .filter(|r| r.schema == schema && in_group(&r.kind))
                .filter(|r| filter.is_empty() || r.name.to_ascii_lowercase().contains(filter))
                .collect();
            if objs.is_empty() {
                continue;
            }
            egui::CollapsingHeader::new(
                RichText::new(format!("{label}  {}", objs.len())).color(p.text_dim),
            )
            .id_salt(("objs", s.ds.id.as_str(), schema, label))
            .show(ui, |ui| {
                for r in objs {
                    let r2 = ui
                        .horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = S1 + 2.0;
                            ui.label(RichText::new(glyph).color(p.text_faint));
                            ui.label(RichText::new(&r.name).color(p.text));
                            let detail = if r.kind == RoutineKind::Trigger {
                                format!("on {}", r.table)
                            } else if r.kind == RoutineKind::Sequence {
                                String::new()
                            } else {
                                format!("({})", r.args)
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(detail).size(FS_SMALL).color(p.text_faint),
                                )
                                .truncate(),
                            );
                        })
                        .response
                        .interact(Sense::click())
                        .on_hover_text("click: Show DDL");
                    if r2.clicked() {
                        acts.push(ExplorerAct::ObjectDdl(
                            si,
                            r.schema.clone(),
                            r.name.clone(),
                            r.kind.clone(),
                        ));
                    }
                }
            });
        }
    }
}
