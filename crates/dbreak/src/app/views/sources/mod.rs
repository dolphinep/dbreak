//! V3: data sources. Several at once, each with its own introspection
//! session and schema model; consoles bind to one; the prod guard; the
//! explorer roots. The connection editor window is `editor` (sections:
//! `password`, `ssh`, `test`; X12 inline errors from `validate`). X13: the
//! explorer draws its own rows (`tree_row`) over the model in `tree`.

use dbreak_core::model::ConstraintKind;
use dbreak_core::model::RoutineKind;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, RichText, Sense};

mod browse;
mod editor;
mod folders;
mod order;
mod password;
mod pick_dbs;
mod pick_show;
mod ssh;
mod test;
mod tree;
mod validate;

pub(in crate::app) use folders::FolderDlg;
#[cfg(feature = "demo")]
pub(in crate::app) use folders::drops_id;
pub(in crate::app) use order::{DropRow, Order, Slot};
pub(in crate::app) use pick_dbs::DbPicker;
pub(in crate::app) use pick_show::ShowPicker;
pub(in crate::app) use tree::{EXPLORER_MIN_W, ExplorerTree, NodeKey, SavedTree};
use tree::{Move, Step, VisRow};
pub(in crate::app) use validate::{Field, FieldError};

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
    /// X12: a database of a server source: the parent's id. Such a source
    /// lives only while the app runs (`saved` false), takes every setting
    /// from its parent ([`DataSource::child`]) and goes with it.
    pub parent: Option<String>,
    /// X12: a server source: its databases once listed (the error text
    /// when listing failed); `None` = not asked yet.
    pub databases: Option<Result<Vec<db::DatabaseInfo>, String>>,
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
            parent: None,
            databases: None,
        }
    }

    /// X12: the run-time source of database `db` of server source `parent`.
    pub fn child_of(parent: &SourceState, db: &str, ctx: &egui::Context) -> Self {
        let mut s = Self::new(parent.ds.child(db), false, ctx);
        s.parent = Some(parent.ds.id.clone());
        s
    }

    /// X12: a server source (PostgreSQL / MySQL without a database): the
    /// explorer lists its databases; its session only lists them.
    pub fn is_server(&self) -> bool {
        self.parent.is_none() && self.ds.server_level()
    }

    /// X12: whose password this source uses: a database of a server source
    /// uses its parent's (one password per server).
    pub fn secret_id(&self) -> &str {
        self.parent.as_deref().unwrap_or(&self.ds.id)
    }

    /// The name in the explorer: a database of a server source shows only
    /// the database (it sits under its parent).
    pub fn tree_name(&self) -> &str {
        if self.parent.is_some() {
            &self.ds.database
        } else {
            &self.ds.name
        }
    }

    /// X13: the explorer node of this source: its root, or (X12) the
    /// database row under its server (the key the row had before it was
    /// opened).
    pub fn node_key(&self) -> NodeKey {
        match &self.parent {
            Some(parent) => NodeKey::Database(parent.clone(), self.ds.database.clone()),
            None => NodeKey::Source(self.ds.id.clone()),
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

/// X9 / S5a: why `texts` may not run on source `name` (`group`) in `mode`,
/// or `None` when every statement is allowed (`AccessMode::allows` of
/// `Dialect::class_of`). Pure; the one gate for console runs and Apply.
pub(super) fn access_refusal(
    d: &dyn db::Dialect,
    mode: wsp::AccessMode,
    name: &str,
    group: Group,
    texts: &[&str],
) -> Option<String> {
    if mode == wsp::AccessMode::Full {
        return None;
    }
    // Review #2: a string that never closes hides the rest of the text from
    // the classifier; a guarded source refuses it.
    let open = |t: &&str| sql::unterminated(d.flavor(), t).map(|what| (what, (*t).to_owned()));
    if let Some((what, t)) = texts.iter().find_map(open) {
        let head: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
        return Some(format!(
            "Refused: {name} is {}: an unterminated {what} in: {}",
            mode.label(),
            dbreak_core::text::clip(&head, 60)
        ));
    }
    let refused: Vec<(&str, sql::Class)> = texts
        .iter()
        .map(|t| (*t, d.class_of(t)))
        .filter(|(_, c)| !mode.allows(*c))
        .collect();
    let (first, class) = refused.first()?;
    let head: String = first.split_whitespace().collect::<Vec<_>>().join(" ");
    let head: String = dbreak_core::text::clip_chars(&head, 60).to_owned();
    let why = match mode {
        wsp::AccessMode::ReadOnly if group == Group::Prod => {
            "is a prod data source (read-only)".to_owned()
        }
        wsp::AccessMode::ReadOnly => "is read-only".to_owned(),
        _ => format!("is read-write: {} needs full access", class.label()),
    };
    Some(format!(
        "Refused: {name} {why}. {} statement{} would change {}: {head}{}",
        refused.len(),
        if refused.len() == 1 { "" } else { "s" },
        if mode == wsp::AccessMode::ReadOnly {
            "data or schema"
        } else {
            "the schema"
        },
        if first.chars().count() > 60 {
            "…"
        } else {
            ""
        },
    ))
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
    /// X12: the file path came from "Create new…" (DuckDB makes the file on
    /// Connect, so only its folder must exist). Typing in the path clears it.
    pub path_new: bool,
    /// X12: which fields show their error, and the field to focus.
    pub inline: validate::Inline,
    /// X12 C: the names of the other sources (a duplicate is a warning).
    pub taken_names: Vec<String>,
    /// X12 C: why the URL line did not parse (shown under it).
    pub url_error: Option<String>,
    /// X12 C: the Browse… button beside Database.
    pub browse: browse::Browse,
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
            path_new: false,
            inline: validate::Inline::default(),
            taken_names: Vec::new(),
            url_error: None,
            browse: browse::Browse::Idle,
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

    /// X12: every problem of the draft (errors and warnings), in form
    /// order: what the window draws.
    pub(in crate::app) fn problems(&self) -> Vec<FieldError> {
        validate::validate(self)
    }

    /// X12: the problems that stop Save / Test connection (no warnings).
    pub(in crate::app) fn errors(&self) -> Vec<FieldError> {
        let mut v = self.problems();
        v.retain(FieldError::is_error);
        v
    }

    /// X12: Save / Test clicked: show every field's error and focus the
    /// first failing one. `true` when the draft has no errors.
    pub(in crate::app) fn check_all(&mut self) -> bool {
        let errs = self.errors();
        self.inline.touch.all();
        self.inline.focus = errs.first().map(|e| e.field);
        errs.is_empty()
    }

    /// The draft with the port / SSH fields folded in; the first
    /// validation error otherwise.
    fn built(&self) -> Result<DataSource, String> {
        if let Some(err) = self.errors().into_iter().next() {
            return Err(err.msg);
        }
        Ok(self.folded())
    }

    /// The draft with the port / SSH fields folded in, unchecked (Browse…
    /// checks only what a connection needs first).
    fn folded(&self) -> DataSource {
        let mut d = self.draft.clone();
        // X9: the mode is always written once the source is saved.
        let mode = d.access();
        d.set_access(mode);
        d.name = d.name.trim().to_owned();
        d.password_mode = self.pw_kind.mode(&self.pw_cmd);
        if !d.kind.networked() {
            d.path = d.path.trim().to_owned();
            d.port = 0;
            d.ssh = None;
            return d;
        }
        d.host = d.host.trim().to_owned();
        d.user = d.user.trim().to_owned();
        d.port = validate::port(&self.port).unwrap_or(d.kind.default_port());
        d.ssh = self.use_ssh.then(|| {
            let mut s = self.ssh.clone();
            s.host = s.host.trim().to_owned();
            s.user = s.user.trim().to_owned();
            s.port = validate::port(&self.ssh_port).unwrap_or(22);
            s
        });
        d
    }

    pub(in crate::app) fn apply_url(&mut self) {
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
                self.url_error = None;
                self.note = Some((
                    true,
                    if pw {
                        "filled from the URL; the password goes to the keychain on save".into()
                    } else {
                        "filled from the URL".into()
                    },
                ));
            }
            // X12 C: said under the URL line, not in the note.
            Err(e) => self.url_error = Some(e.to_string()),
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
    /// X12: open database `.1` of server source `.0` (its run-time source).
    OpenDatabase(usize, String),
    /// X12: a new console on database `.1` of server source `.0`.
    DatabaseConsole(usize, String),
    /// X12: close an opened database of a server source.
    CloseDatabase(usize),
    /// X15 (C1): the databases popup of server source `.0`, under `.1`.
    PickDatabases(usize, egui::Pos2),
    /// X18: "Choose what to show…" of source `.0` (a database: its
    /// server's), under `.1`.
    PickShown(usize, egui::Pos2),
    /// X13: select a node (a click or right-click on its row); the tree
    /// takes the keyboard focus.
    Select(NodeKey),
    /// X13: open / close a node (its chevron, a double-click, a menu).
    SetOpen(NodeKey, bool),
    /// X13: the row waiting to be scrolled into view was drawn.
    Scrolled,
    /// X13: Refresh a node (⌘R / F5 in the tree, the menus): its schema,
    /// and a table's open tabs ([`tree::refresh_of`]).
    Refresh(NodeKey),
    // ---- X18 folders and order (run after the other acts: indices move)
    /// Saved source `.0` dropped on / moved to a target.
    MoveSource(String, order::Target),
    /// Folder `.0` dropped before / after another folder.
    MoveFolder(String, order::Target),
    /// Source `.0` one place up (true) / down among its folder's sources.
    MoveStep(String, bool),
    /// The New folder… window (the source to move into it, if any).
    NewFolder(Option<String>),
    RenameFolder(String),
    /// Delete a folder; its sources go back to the root.
    DeleteFolder(String),
}

impl ExplorerAct {
    /// X18: an act that reorders `sources` (run after every other act).
    fn reorders(&self) -> bool {
        matches!(
            self,
            Self::MoveSource(..)
                | Self::MoveFolder(..)
                | Self::MoveStep(..)
                | Self::NewFolder(_)
                | Self::RenameFolder(_)
                | Self::DeleteFolder(_)
        )
    }
}

/// X18: where the "N hidden" tables hint of source `id` was drawn last.
pub(in crate::app) fn show_hint_id(id: &str) -> egui::Id {
    egui::Id::unique(("explorer.show_hint", id))
}

/// X15 (C1): where the databases badge of server source `id` was drawn
/// last (egui temp data; the `databases` demo opens the popup under it).
pub(in crate::app) fn badge_id(id: &str) -> egui::Id {
    egui::Id::unique(("explorer.db_badge", id))
}

/// X12: the open databases of a server source (`open`, by name) that the
/// server no longer lists (`listed`): dropped on the server while open.
/// Names compare exactly, as the server spells them.
pub(super) fn gone_databases<'a>(open: &'a [String], listed: &[db::DatabaseInfo]) -> Vec<&'a str> {
    open.iter()
        .map(String::as_str)
        .filter(|o| !listed.iter().any(|d| d.name == *o))
        .collect()
}

impl DBreakApp {
    // ------------------------------------------------------------ lookups

    pub(super) fn src_index(&self, id: &str) -> Option<usize> {
        self.sources.iter().position(|s| s.ds.id == id)
    }

    /// X12: index of the server source a database source `si` belongs to.
    pub(super) fn parent_index(&self, si: usize) -> Option<usize> {
        let p = self.sources[si].parent.as_deref()?;
        self.src_index(p)
    }

    /// X12: the source of database `db` of server source `psi`, made (not
    /// connected) when it does not exist yet; returns its index.
    pub(super) fn open_database(&mut self, psi: usize, db: &str) -> usize {
        let id = wsp::child_id(&self.sources[psi].ds.id, db);
        if let Some(i) = self.src_index(&id) {
            return i;
        }
        let child = SourceState::child_of(&self.sources[psi], db, &self.ctx);
        self.sources.push(child);
        self.sources.len() - 1
    }

    /// X12: the database sources of server source `parent` (indices).
    fn children_of(&self, parent: &str) -> Vec<usize> {
        (0..self.sources.len())
            .filter(|&i| self.sources[i].parent.as_deref() == Some(parent))
            .collect()
    }

    /// X12: drop the database sources of server source `parent` (it was
    /// deleted, or edited so that they no longer fit). Their consoles bind
    /// to the parent when it is still there.
    pub(super) fn remove_children(&mut self, parent: &str) {
        let keep_parent = self.src_index(parent).is_some();
        for ci in self.children_of(parent).into_iter().rev() {
            let s = self.sources.remove(ci);
            s.db.send(Request::Disconnect);
            self.assistant.forget_ro_db(&s.ds.id);
            self.values.forget_source(&s.ds.id);
            if self.active_source == s.ds.id {
                self.active_source = parent.to_owned();
            }
            for k in 0..self.consoles.len() {
                if self.consoles[k].source != s.ds.id {
                    continue;
                }
                if keep_parent {
                    self.bind_console(k, parent);
                } else {
                    self.consoles[k].source.clear();
                    self.consoles[k].db.send(Request::Disconnect);
                    self.consoles[k].connected = false;
                    self.consoles[k].connecting = false;
                }
            }
        }
    }

    /// X12: give the database sources of server source `psi` its current
    /// settings again (name, group, access, privacy, password mode …).
    fn sync_children(&mut self, psi: usize) {
        let parent = self.sources[psi].ds.clone();
        for ci in self.children_of(&parent.id) {
            let db = self.sources[ci].ds.database.clone();
            self.sources[ci].ds = parent.child(&db);
        }
    }

    /// X12: a console bound to `id` is written to workspace.toml with that
    /// binding: a saved source, or a database of a saved server source
    /// (made again at start from the id).
    pub(super) fn keeps_binding(&self, id: &str) -> bool {
        self.src_index(id).is_some_and(|i| {
            let s = &self.sources[i];
            s.saved || self.parent_index(i).is_some_and(|p| self.sources[p].saved)
        })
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
        // X12: a database of a server source uses the server's password.
        let id = self.sources[si].secret_id().to_owned();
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
        if self.dialogs.pw_prompt.is_some() {
            return;
        }
        let ds = &self.sources[si].ds;
        let master = ds.password_mode.is_keychain() && self.secrets.locked();
        self.dialogs.pw_prompt = Some(PwPrompt {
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
        if self.dialogs.pw_prompt.is_some() || !self.secrets.locked() {
            return;
        }
        self.dialogs.pw_prompt = Some(PwPrompt {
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
        let Some(pr) = self.dialogs.pw_prompt.as_ref() else {
            return;
        };
        if pr.master {
            self.master_prompt(ctx);
            return;
        }
        let Some(si) = self.src_index(&pr.source_id) else {
            self.dialogs.pw_prompt = None;
            return;
        };
        let p = crate::ui::tokens::pal_ctx(ctx);
        let ds = self.sources[si].ds.clone();
        let mut go: Option<bool> = None;
        let Some(pr) = self.dialogs.pw_prompt.as_mut() else {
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
                                .hint_text(w::hint("password"))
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
        let Some(mut pr) = self.dialogs.pw_prompt.take() else {
            return;
        };
        if !yes {
            // An open explorer node asks to connect every frame: hold the
            // source (a Connect row) so Cancel does not reopen the prompt.
            self.tree.hold(&ds.id);
            self.log(format!("connect to {} cancelled", ds.name), false);
            return;
        }
        let owner = self.sources[si].secret_id().to_owned();
        if pr.remember {
            self.secrets
                .remember(&owner, std::mem::take(&mut pr.password));
        } else {
            self.secrets
                .remember_transient(&owner, std::mem::take(&mut pr.password));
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
        let Some(pr) = self.dialogs.pw_prompt.as_mut() else {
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
                                .hint_text(w::hint("master password"))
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
                                    .hint_text(w::hint("type it again"))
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
        let Some(mut pr) = self.dialogs.pw_prompt.take() else {
            return;
        };
        if !yes {
            // Same as the source prompt: the open node would ask again.
            self.tree.hold(&pr.source_id);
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
                self.dialogs.pw_prompt = Some(pr);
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
                self.dialogs.pw_prompt = Some(pr);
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

    /// X15 review R4: the name of a console bound to source `id` (or to a
    /// database of it, when it is a server source) with an open
    /// transaction: disconnecting the source would roll that work back.
    pub(super) fn console_in_tx_of(&self, id: &str) -> Option<String> {
        let ids: Vec<&str> = std::iter::once(id)
            .chain(
                self.sources
                    .iter()
                    .filter(|s| s.parent.as_deref() == Some(id))
                    .map(|s| s.ds.id.as_str()),
            )
            .collect();
        self.consoles
            .iter()
            .find(|c| c.in_tx && ids.contains(&c.source.as_str()))
            .map(|c| c.name.clone())
    }

    /// X15 review R5 / R6: what closing console `ci` would lose: "open
    /// transaction", "staged grid edits" (in any of its result or table
    /// tabs), or both; `None` when nothing.
    pub(in crate::app) fn console_unsaved(&self, ci: usize) -> Option<String> {
        let c = self.consoles.get(ci)?;
        let mut why = Vec::new();
        if c.in_tx {
            why.push("open transaction");
        }
        if c.tabs.iter().any(|t| !t.pending.is_empty()) {
            why.push("staged grid edits");
        }
        (!why.is_empty()).then(|| why.join(", "))
    }

    pub(super) fn disconnect_source(&mut self, si: usize) {
        let id = self.sources[si].ds.id.clone();
        self.sources[si].db.send(Request::Disconnect);
        self.sources[si].connecting = false;
        // The Assistant's read-only session goes with the connection.
        self.assistant.forget_ro_db(&id);
        self.values.forget_source(&id);
        // X12: a server source takes its databases with it.
        for ci in self.children_of(&id) {
            self.disconnect_source(ci);
        }
        // X6b: a password typed without "remember for this session" (a
        // database of a server source shares it, so only the server forgets).
        if self.sources[si].parent.is_none() {
            self.secrets.forget_transient(&id);
        }
        for c in self.consoles.iter_mut().filter(|c| c.source == id) {
            c.db.send(Request::Disconnect);
            c.connecting = false;
        }
    }

    pub(super) fn reload_schema(&mut self, si: usize) {
        if self.sources[si].connected.is_some() {
            // X12: a server source reloads its list of databases.
            let req = if self.sources[si].is_server() {
                Request::ListDatabases
            } else {
                Request::LoadSchema
            };
            self.sources[si].db.send(req);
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
        let ci = self.table_host_for_source(si);
        self.reveal_console(ci);
        ci
    }

    /// The console that holds `si`'s explorer tables: the active one when it
    /// is bound to `si`, else any console of `si`, else a hidden table host
    /// (opening a table never adds a console tab).
    pub(super) fn table_host_for_source(&mut self, si: usize) -> usize {
        let id = self.sources[si].ds.id.clone();
        if self.consoles[self.active].source == id {
            return self.active;
        }
        if let Some(ci) = self.consoles.iter().position(|c| c.source == id) {
            self.active = ci;
            self.focus_console = Some(self.consoles[ci].uid);
            return ci;
        }
        self.push_table_host(id);
        self.active
    }

    /// Handle what the introspection sessions said.
    pub(super) fn drain_sources(&mut self) {
        // X12: (server id, databases it no longer lists), closed after the
        // loop (closing removes sources).
        let mut gone: Vec<(String, Vec<String>)> = Vec::new();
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
                        // X12: a server source lists databases, no schema.
                        s.db.send(if s.is_server() {
                            Request::ListDatabases
                        } else {
                            Request::LoadSchema
                        });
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
                            let id = s.secret_id().to_owned();
                            self.secrets.forget(&id);
                        }
                        self.log(format!("{name}: connect failed: {e}"), true);
                    }
                    // X15 (A1, A2): the explorer session opened again by itself.
                    Response::Reconnected {
                        took,
                        after_idle,
                        state_lost,
                    } => {
                        let how = if after_idle {
                            "reopened the idle explorer connection"
                        } else {
                            "connection lost; reconnected"
                        };
                        self.log(format!("{name}: {how} in {} ms", took.as_millis()), false);
                        if state_lost {
                            self.log(format!("{name}: {}", dbreak_driver::STATE_LOST), true);
                        }
                    }
                    Response::IdleClosed { idle } => {
                        self.log(
                            format!(
                                "{name}: explorer connection closed after {} unused",
                                responses::span_text(idle)
                            ),
                            false,
                        );
                    }
                    Response::Disconnected => {
                        let s = &mut self.sources[si];
                        s.connected = None;
                        s.tables.clear();
                        s.columns.clear();
                        s.routines.clear();
                        s.databases = None;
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
                    Response::Databases(r) => {
                        match &r {
                            Ok(d) => self.log(
                                format!(
                                    "{name}: {} database{} on the server",
                                    d.len(),
                                    if d.len() == 1 { "" } else { "s" }
                                ),
                                false,
                            ),
                            Err(e) => self.log(format!("{name}: databases not listed: {e}"), true),
                        }
                        if let Ok(listed) = &r {
                            let id = self.sources[si].ds.id.clone();
                            let open: Vec<String> = self
                                .children_of(&id)
                                .into_iter()
                                .map(|i| self.sources[i].ds.database.clone())
                                .collect();
                            let lost: Vec<String> = gone_databases(&open, listed)
                                .into_iter()
                                .map(str::to_owned)
                                .collect();
                            if !lost.is_empty() {
                                gone.push((id, lost));
                            }
                        }
                        self.sources[si].databases = Some(r);
                    }
                    Response::Error { message, .. } => self.log(format!("{name}: {message}"), true),
                    _ => {}
                }
            }
        }
        for (server, dbs) in gone {
            self.close_gone_databases(&server, &dbs);
        }
    }

    /// X12: databases of server source `server` were dropped on the server
    /// while open: close them; their consoles move to the server
    /// ([`Self::delete_source`] on a database), one Output line each.
    fn close_gone_databases(&mut self, server: &str, dbs: &[String]) {
        self.close_databases(server, dbs, "is gone on the server", true);
    }

    /// Close the opened databases `dbs` of server source `server` (their
    /// consoles move to the server), one Output line each: "database <d>
    /// <why>".
    fn close_databases(&mut self, server: &str, dbs: &[String], why: &str, error: bool) {
        let sname = self
            .src_index(server)
            .map(|i| self.sources[i].ds.name.clone())
            .unwrap_or_default();
        for d in dbs {
            let Some(ci) = self.src_index(&wsp::child_id(server, d)) else {
                continue;
            };
            let consoles = self
                .consoles
                .iter()
                .filter(|c| c.source == self.sources[ci].ds.id)
                .count();
            self.delete_source(ci);
            let moved = if consoles == 0 {
                String::new()
            } else {
                format!(
                    "; {consoles} console{} now on {sname}",
                    if consoles == 1 { "" } else { "s" }
                )
            };
            self.log(format!("{sname}: database {d} {why}{moved}"), error);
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
        let texts: Vec<&str> = statements.iter().map(|st| st.text.as_str()).collect();
        self.access_refusal(si, &texts)
    }

    /// S5a: the X9 access-mode gate of source `si` for `texts`, shared by
    /// console runs and every Apply path (ERD Design, Structure tab,
    /// Generate data, CSV import): the refusal message, or `None`.
    pub(super) fn access_refusal(&self, si: usize, texts: &[&str]) -> Option<String> {
        let s = &self.sources[si];
        access_refusal(
            db::dialect(s.ds.kind),
            s.effective_access(),
            &s.ds.name,
            s.ds.group,
            texts,
        )
    }

    /// S5a: an Apply path's gate on source `si`: the refusal of
    /// [`Self::access_refusal`] with the way out appended, logged and
    /// toasted; `None` when `statements` may be sent.
    pub(super) fn apply_refusal(&mut self, si: usize, statements: &[String]) -> Option<String> {
        let texts: Vec<&str> = statements.iter().map(String::as_str).collect();
        let msg = self.access_refusal(si, &texts)?;
        let msg = format!("{msg} · Allow writes first (palette: Allow writes for 10 minutes…).");
        self.log(msg.clone(), false);
        self.notify(ToastKind::Error, "refused by the access mode");
        Some(msg)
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
        // X12: a database of a server source has no mode of its own.
        if let Some(p) = self.parent_index(si) {
            self.set_source_access(p, mode);
            return;
        }
        for ci in self.children_of(&self.sources[si].ds.id.clone()) {
            self.set_child_access(ci, mode);
        }
        self.set_child_access(si, mode);
        let name = self.sources[si].ds.name.clone();
        self.log(format!("{name}: access mode {}", mode.label()), false);
    }

    /// The access mode of one source and its sessions (no log line).
    fn set_child_access(&mut self, si: usize, mode: wsp::AccessMode) {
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
            self.guard_confirm =
                Some((self.sources[si].ds.id.clone(), Some(self.consoles[ci].uid)));
        }
        if dismiss {
            self.consoles[ci].guard_block = None;
        }
    }

    /// "Allow writes to <prod> for 10 minutes?" confirmation.
    pub(super) fn guard_confirm_window(&mut self, ctx: &egui::Context) {
        let Some((id, console_uid)) = self.guard_confirm.clone() else {
            return;
        };
        // By id: sources can come and go while the window is open.
        let found = self.src_index(&id);
        let Some((si, s)) = found.map(|si| (si, &self.sources[si])) else {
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
        self.allow_writes_and_rerun(si, console_uid);
    }

    /// "Allow writes" answered yes: open the write window on source `si`,
    /// then run what was refused in the console it came from, with the
    /// confirmation level it was refused with (S5a #71: an explorer
    /// Truncate / Drop still always asks).
    pub(super) fn allow_writes_and_rerun(&mut self, si: usize, console_uid: Option<u64>) {
        self.allow_writes(si);
        if let Some(ci) = console_uid.and_then(|u| self.find_console(u))
            && let Some(block) = self.consoles[ci].guard_block.take()
        {
            let prev = self.active;
            self.active = ci;
            self.run_checked(block.statements, block.check);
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
        let mut e = SourceEditor::new(d, None);
        e.taken_names = self.source_names_except("");
        self.dialogs.source_editor = Some(e);
    }

    /// X12 C: the names of the saved / env sources but `id` (databases of
    /// server sources are not sources of their own).
    fn source_names_except(&self, id: &str) -> Vec<String> {
        self.sources
            .iter()
            .filter(|s| s.parent.is_none() && s.ds.id != id)
            .map(|s| s.ds.name.clone())
            .collect()
    }

    pub(super) fn open_editor(&mut self, si: usize) {
        // X12: a database of a server source is edited on the server.
        let si = self.parent_index(si).unwrap_or(si);
        let ds = self.sources[si].ds.clone();
        let id = ds.id.clone();
        let mut e = SourceEditor::new(ds, Some(id.clone()));
        e.taken_names = self.source_names_except(&id);
        self.dialogs.source_editor = Some(e);
    }

    pub(super) fn duplicate_source(&mut self, si: usize) {
        let si = self.parent_index(si).unwrap_or(si);
        let d = self.sources[si].ds.duplicate(wsp::new_id());
        let pw = self.known_password(si);
        let mut e = SourceEditor::new(d, None);
        e.taken_names = self.source_names_except("");
        if let Some(pw) = pw {
            e.password = pw;
            e.password_changed = true;
        }
        self.dialogs.source_editor = Some(e);
    }

    pub(super) fn delete_source(&mut self, si: usize) {
        // X12: a database of a server source is not in workspace.toml:
        // "delete" closes it (its consoles move to the server).
        if let Some(parent) = self.sources[si].parent.clone() {
            let id = self.sources[si].ds.id.clone();
            let s = self.sources.remove(si);
            s.db.send(Request::Disconnect);
            self.assistant.forget_ro_db(&id);
            self.values.forget_source(&id);
            for ci in 0..self.consoles.len() {
                if self.consoles[ci].source == id {
                    self.bind_console(ci, &parent);
                }
            }
            if self.active_source == id {
                self.active_source = parent;
            }
            return;
        }
        let id = self.sources[si].ds.id.clone();
        self.remove_children(&id);
        let Some(si) = self.src_index(&id) else {
            return;
        };
        let s = self.sources.remove(si);
        s.db.send(Request::Disconnect);
        self.assistant.forget_ro_db(&s.ds.id);
        self.values.forget_source(&s.ds.id);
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
        let Some(e) = self.dialogs.source_editor.as_ref() else {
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
                        || o.kind != ds.kind
                        || o.path != ds.path
                        || o.data_files != ds.data_files
                        || o.pre_connect != ds.pre_connect
                } || password_changed;
                // Review H16: saving would reconnect and roll back.
                if changed || (!was_saved && self.sources[si].is_server()) {
                    let risks = self.source_tx_risks(&old_id);
                    if !risks.is_empty() {
                        return Err(format!(
                            "not saved: it would reconnect and roll back {}. Commit or roll back \
                             first",
                            risks.join("; ")
                        ));
                    }
                }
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
                // A new access mode closes "allow writes for 10 minutes":
                // it was given for the old one.
                if self.sources[si].ds.access() != ds.access() {
                    self.sources[si].writes_until = None;
                }
                let new_id = ds.id.clone();
                self.sources[si].ds = ds;
                self.sources[si].saved = true;
                // X12: its databases follow the server: gone when the
                // connection changed (or the source got a new id), else
                // they take the new settings.
                if changed || new_id != old_id {
                    self.remove_children(&old_id);
                } else {
                    self.sync_children(si);
                }
                let Some(si) = self.src_index(&new_id) else {
                    return Err("the data source went away".into());
                };
                if !self.sources[si].is_server() {
                    self.sources[si].databases = None;
                }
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

    // ----------------------------------------------------------- explorer

    pub(super) fn schema_tree(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        // X18: a folder a source names (added by import, a hand edit) is
        // listed too.
        for s in &self.sources {
            if let Some(f) = s.ds.folder.as_ref().filter(|_| folders::movable(s))
                && !self.folders.contains(f)
            {
                self.folders.push(f.clone());
            }
        }
        let mut acts: Vec<ExplorerAct> = Vec::new();
        let mut new_source = false;
        let mut open_files = false;
        let total: usize = self.sources.iter().map(|s| s.tables.len()).sum();
        let mut collapse = false;
        let mut follow = self.tree.locate;
        let collapse_tip = crate::keymap::hint(
            ui.ctx(),
            "Collapse all",
            crate::keymap::Cmd::ExplorerCollapseAll,
        );
        let locate_tip = format!(
            "Follow the active tab: select its table here\nonce: {}",
            crate::keymap::hint(
                ui.ctx(),
                "Select opened table in explorer",
                crate::keymap::Cmd::ExplorerLocate,
            )
        );
        let fold_tip = crate::keymap::hint(
            ui.ctx(),
            "Collapse the explorer",
            crate::keymap::Cmd::ExplorerToggle,
        );
        let mut fold = false;
        let locate_key = crate::keymap::label(ui.ctx(), crate::keymap::Cmd::ExplorerLocate);
        let collapse_key = crate::keymap::label(ui.ctx(), crate::keymap::Cmd::ExplorerCollapseAll);
        let fold_key = crate::keymap::label(ui.ctx(), crate::keymap::Cmd::ExplorerToggle);
        // The header row fits the panel (X11): the actions move into a ⋯
        // menu one by one (Locate first, the fold button last) before the
        // title would be cut.
        let count = (total > 0).then_some(total);
        let sig = count.map_or(0, |n| u64::from(crate::ui::fit::digits(n)));
        let title_font = FontId::new(FS_SMALL, crate::ui::tokens::semibold());
        crate::ui::fit::row(
            ui,
            egui::Id::unique("explorer_header"),
            sig,
            ExplorerHeader::LEVELS,
            EXPLORER_HEADER_H,
            crate::ui::fit::Place::Edge,
            |ui, side, fit| {
                let bar = ExplorerHeader::at(fit.level);
                match side {
                    crate::ui::fit::Side::Left => {
                        ui.add_space(S1);
                        let mut job = LayoutJob::default();
                        job.append(
                            "EXPLORER",
                            0.0,
                            TextFormat::simple(title_font.clone(), p.text_dim),
                        );
                        if let Some(n) = count.filter(|_| bar.count) {
                            job.append(
                                &n.to_string(),
                                S1 + 2.0,
                                TextFormat::simple(title_font.clone(), p.text_faint),
                            );
                        }
                        let r = ui.add(egui::Label::new(job));
                        if let Some(n) = count.filter(|_| !bar.count) {
                            r.on_hover_text(format!("{n} tables"));
                        }
                    }
                    crate::ui::fit::Side::Right => {
                        // Icon buttons carry their own padding: packed closer.
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let in_row = bar.in_row;
                        if in_row < ExplorerHeader::ACTIONS {
                            let r = w::icon_button(ui, icon::DOTS_THREE, "more explorer actions");
                            egui::Popup::menu(&r)
                                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                .show(|ui| {
                                    // The actions the row gave up, in row order.
                                    let menu =
                                        |ui: &mut egui::Ui,
                                         glyph: &str,
                                         label: &str,
                                         keys: &str| {
                                            ui.add(
                                                egui::Button::new(format!("{glyph}  {label}"))
                                                    .shortcut_text(keys),
                                            )
                                            .clicked()
                                        };
                                    if in_row < 5
                                        && ui
                                            .add(
                                                egui::Button::selectable(
                                                    follow,
                                                    format!(
                                                        "{}  Follow the active tab",
                                                        icon::CROSSHAIR_SIMPLE
                                                    ),
                                                )
                                                .shortcut_text(locate_key.as_str()),
                                            )
                                            .on_hover_text(&locate_tip)
                                            .clicked()
                                    {
                                        follow = !follow;
                                        ui.close();
                                    }
                                    if in_row < 4
                                        && menu(
                                            ui,
                                            icon::ARROWS_IN_LINE_VERTICAL,
                                            "Collapse all",
                                            &collapse_key,
                                        )
                                    {
                                        collapse = true;
                                        ui.close();
                                    }
                                    if in_row < 3 && menu(ui, icon::FILE_CSV, "Open data file…", "")
                                    {
                                        open_files = true;
                                        ui.close();
                                    }
                                    if in_row < 2 && menu(ui, icon::PLUS, "New data source…", "")
                                    {
                                        new_source = true;
                                        ui.close();
                                    }
                                    if in_row < 1
                                        && menu(
                                            ui,
                                            icon::CARET_DOUBLE_LEFT,
                                            "Collapse the explorer",
                                            &fold_key,
                                        )
                                    {
                                        fold = true;
                                        ui.close();
                                    }
                                });
                        }
                        // X13: Locate (follow the active tab), Collapse all.
                        if in_row >= 5 {
                            w::icon_toggle(ui, &mut follow, icon::CROSSHAIR_SIMPLE, &locate_tip);
                        }
                        if in_row >= 4
                            && w::icon_button(ui, icon::ARROWS_IN_LINE_VERTICAL, &collapse_tip)
                                .clicked()
                        {
                            collapse = true;
                        }
                        if in_row >= 3
                            && w::icon_button(
                                ui,
                                icon::FILE_CSV,
                                "Open data file: CSV, TSV, Parquet or JSON as tables (DuckDB, in memory)",
                            )
                            .clicked()
                        {
                            open_files = true;
                        }
                        if in_row >= 2
                            && w::icon_button(ui, icon::PLUS, "New data source").clicked()
                        {
                            new_source = true;
                        }
                        // X15 (B2): fold to the rail (rightmost).
                        if in_row >= 1
                            && w::icon_button(ui, icon::CARET_DOUBLE_LEFT, &fold_tip).clicked()
                        {
                            fold = true;
                        }
                    }
                    crate::ui::fit::Side::Rest => {}
                }
            },
        );
        if collapse {
            self.tree.collapse_all();
        }
        if fold {
            self.tree.rail = true;
        }
        if follow != self.tree.locate {
            self.tree.locate = follow;
            // Turned on: select the active tab's table now.
            self.tree.followed = None;
        }
        if self.tree.locate
            && let Some((src, schema, name)) = self.active_table()
        {
            let key = NodeKey::Table(src.clone(), schema.clone(), name.clone());
            if self.tree.followed.as_ref() != Some(&key) {
                self.tree.followed = Some(key);
                self.locate_table(&src, &schema, &name);
            }
        }
        let filter_box = search_box(ui, &mut self.explorer_filter, "Filter tables…");
        // X13: ↓ in the filter box goes down into the tree.
        if filter_box.has_focus()
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown))
        {
            ui.memory_mut(|m| m.request_focus(tree_id()));
            if self.tree.selected_row().is_none()
                && let Some(r) = self.tree.rows.first()
            {
                let key = r.key.clone();
                self.tree.select_and_show(key, false);
            }
        }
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
            let focused = ui.memory(|m| m.has_focus(tree_id()));
            if focused {
                // Arrows and Esc belong to the tree while it has the focus.
                ui.memory_mut(|m| {
                    m.set_focus_lock_filter(
                        tree_id(),
                        egui::EventFilter {
                            tab: false,
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            escape: true,
                        },
                    )
                });
                self.tree_keys(ui, filter_box.id, &mut acts);
            }
            let filter = self.explorer_filter.trim().to_ascii_lowercase();
            let mut out = TreeOut {
                acts: Vec::new(),
                rows: Vec::new(),
                drops: Vec::new(),
                want: 0.0,
                focused,
            };
            let area = egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    // X18: folders first, then the sources at the root.
                    self.root_nodes(ui, &mut out, &filter);
                });
            // X18: a dragged source / folder: the indicator, the drop.
            self.drop_zone(ui, area.inner_rect, &out.drops, &mut out.acts);
            // The `explorer-folders` demo drags a row by its place.
            #[cfg(feature = "demo")]
            ui.ctx()
                .data_mut(|d| d.insert_temp(drops_id(), (area.inner_rect, out.drops.clone())));
            // X13: the tree is one focusable widget over its rows (it
            // senses nothing, so the rows still get every click): a press
            // anywhere in it gives it the keyboard focus.
            let bg = ui.interact(
                area.inner_rect,
                tree_id(),
                Sense::focusable_noninteractive(),
            );
            if bg.contains_pointer() && ui.input(|i| i.pointer.any_pressed()) {
                bg.request_focus();
            }
            acts.append(&mut out.acts);
            // The panel follows the widest row: it grows at once and
            // shrinks only when the rows changed (not while filtering).
            let may_shrink = self.tree.rows != out.rows && filter.is_empty();
            self.tree.content_w = out.want;
            self.tree.rows = out.rows;
            let fit = tree::fit_width(out.want, EXPLORER_PAD);
            let next = tree::next_fit(self.tree.fit_w, fit, may_shrink);
            if next != self.tree.fit_w {
                self.tree.fit_w = next;
                ui.ctx().request_repaint();
            }
            self.tree.age_scroll();
        }
        if new_source {
            self.open_editor_new();
        }
        if open_files {
            self.pick_data_files();
        }
        if !acts.is_empty() {
            ui.ctx().request_repaint();
        }
        // X18: moves reorder `sources`: after the acts that hold an index.
        let (later, acts): (Vec<_>, Vec<_>) = acts.into_iter().partition(ExplorerAct::reorders);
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
                    self.dialogs.props_source = Some(self.sources[si].ds.id.clone());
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
                    self.tree.release(&self.sources[si].ds.id);
                    self.connect_source(si);
                }
                ExplorerAct::Disconnect(si) => {
                    let id = self.sources[si].ds.id.clone();
                    let ctx = self.ctx.clone();
                    self.leave(&ctx, leave::Leave::Disconnect(id));
                }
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
                ExplorerAct::OpenDatabase(si, db) => {
                    self.open_database(si, &db);
                }
                ExplorerAct::DatabaseConsole(si, db) => {
                    let ci = self.open_database(si, &db);
                    let id = self.sources[ci].ds.id.clone();
                    self.new_console_bound(&id);
                }
                ExplorerAct::CloseDatabase(si) => self.delete_source(si),
                ExplorerAct::PickDatabases(si, at) => self.open_db_picker(si, at),
                ExplorerAct::PickShown(si, at) => self.open_show_picker(si, at),
                ExplorerAct::Select(key) => {
                    self.tree.sel = Some(key);
                    ui.memory_mut(|m| m.request_focus(tree_id()));
                }
                ExplorerAct::SetOpen(key, open) => self.tree.set_open(key, open),
                ExplorerAct::Scrolled => self.tree.scroll_done(),
                ExplorerAct::Refresh(key) => self.refresh_node(&key),
                ExplorerAct::MoveSource(..)
                | ExplorerAct::MoveFolder(..)
                | ExplorerAct::MoveStep(..)
                | ExplorerAct::NewFolder(_)
                | ExplorerAct::RenameFolder(_)
                | ExplorerAct::DeleteFolder(_) => {}
            }
        }
        for a in later {
            self.folder_act(a);
        }
    }

    /// X13: the table shown by the active dock tab (a table tab, or the
    /// Results tool tab on a table): (source id, schema, table).
    pub(super) fn active_table(&self) -> Option<(String, String, String)> {
        let dock = self.dock.as_ref()?;
        let leaf = dock.leaf(dock.focused_leaf()?).ok()?;
        let t = match leaf.tabs().get(leaf.active.0)? {
            Tab::Table(uid) => {
                let (ci, ti) = self.find_result(*uid)?;
                &self.consoles[ci].tabs[ti]
            }
            Tab::Results => {
                let c = &self.consoles[self.active];
                c.tabs.get(c.active_tab)?
            }
            _ => return None,
        };
        let (schema, name, _) = t.table()?;
        Some((t.source_id.clone(), schema.to_owned(), name.to_owned()))
    }

    /// X15 (B2): ⌘1: show the explorer unfolded when it is hidden or
    /// another side view is up; else fold it to its rail or unfold it.
    pub(super) fn toggle_explorer(&mut self) {
        if self.side == Some(SideView::Explorer) {
            self.tree.rail = !self.tree.rail;
        } else {
            self.side = Some(SideView::Explorer);
            self.tree.rail = false;
        }
    }

    /// X15 (B2): the explorer folded to a 36 px rail: unfold, new data
    /// source, refresh the selected node.
    pub(super) fn explorer_rail(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut act = None;
        ui.vertical_centered(|ui| {
            let unfold = crate::keymap::hint(
                &ctx,
                "Expand the explorer",
                crate::keymap::Cmd::ExplorerToggle,
            );
            if w::icon_button(ui, icon::CARET_DOUBLE_RIGHT, &unfold).clicked() {
                act = Some(shell::Action::ToggleExplorer);
            }
            if w::icon_button(ui, icon::PLUS, "New data source").clicked() {
                act = Some(shell::Action::NewSource);
            }
            let refresh = crate::keymap::hint(
                &ctx,
                "Refresh selected",
                crate::keymap::Cmd::ExplorerRefresh,
            );
            if w::icon_button(ui, icon::ARROWS_CLOCKWISE, &refresh).clicked() {
                act = Some(shell::Action::RefreshExplorerSelection);
            }
        });
        if let Some(a) = act {
            self.run_action(&ctx, a);
        }
    }

    /// X13: Locate: open the path to table `schema.name` of source
    /// `source` (server, database, schema), select it and scroll it into
    /// view; a filter that hides it is cleared.
    pub(super) fn locate_table(&mut self, source: &str, schema: &str, name: &str) {
        let Some(si) = self.src_index(source) else {
            return;
        };
        let s = &self.sources[si];
        let mut path = Vec::new();
        if let Some(parent) = &s.parent {
            path.push(NodeKey::Source(parent.clone()));
        }
        path.push(s.node_key());
        path.push(NodeKey::Schema(source.to_owned(), schema.to_owned()));
        for key in path {
            self.tree.set_open(key, true);
        }
        let filter = self.explorer_filter.trim().to_ascii_lowercase();
        if !name.to_ascii_lowercase().contains(&filter) {
            self.explorer_filter.clear();
        }
        let key = NodeKey::Table(source.to_owned(), schema.to_owned(), name.to_owned());
        self.tree.select_and_show(key, true);
    }

    /// X13: Select opened table in explorer (⌘⇧L, the palette): the
    /// active tab's table, with the explorer shown.
    pub(super) fn locate_active(&mut self) {
        let Some((src, schema, name)) = self.active_table() else {
            self.notify(ToastKind::Info, "No table tab is active".to_owned());
            return;
        };
        self.side = Some(SideView::Explorer);
        // X15 (B2): a folded explorer opens to show it.
        self.tree.rail = false;
        self.locate_table(&src, &schema, &name);
    }

    /// X13: Refresh of `key`: reload its source's schema (a database not
    /// opened yet: its server's list), and for a table the page of every
    /// tab showing it (tabs with staged edits or a run in flight are left
    /// alone, and said so).
    pub(super) fn refresh_node(&mut self, key: &NodeKey) {
        let r = tree::refresh_of(key);
        let si = self
            .src_index(&r.source)
            .or_else(|| r.server.as_deref().and_then(|s| self.src_index(s)));
        let Some(si) = si else {
            return;
        };
        self.reload_schema(si);
        if let Some((schema, name)) = r.table {
            let kept = self.reload_table_tabs(&r.source, &schema, &name);
            if kept > 0 {
                self.notify(
                    ToastKind::Info,
                    format!(
                        "{name}: {kept} tab(s) with staged edits or a running query were not reloaded"
                    ),
                );
            }
        }
    }

    /// Reload the page of every tab showing `schema.name` of source
    /// `source_id` (any console); the number of tabs left as they are.
    fn reload_table_tabs(&mut self, source_id: &str, schema: &str, name: &str) -> usize {
        let prev = self.active;
        let mut kept = 0;
        for ci in 0..self.consoles.len() {
            let mut todo = Vec::new();
            for (ti, t) in self.consoles[ci].tabs.iter().enumerate() {
                let same = t.source_id == source_id
                    && t.table().is_some_and(|(s, n, _)| s == schema && n == name);
                if !same {
                    continue;
                }
                match &t.page {
                    Some(p) if t.pending.is_empty() && !t.running => todo.push((ti, p.offset)),
                    _ => kept += 1,
                }
            }
            if todo.is_empty() {
                continue;
            }
            // `reload_page` loads a tab of the active console.
            self.active = ci;
            for (ti, offset) in todo {
                self.reload_page(ti, offset);
            }
        }
        self.active = prev;
        kept
    }

    /// X13: the keys of the focused tree: ↑ ↓ Home End move the selection
    /// over the drawn rows, → / ← open / close or go to the first child /
    /// the parent, Enter opens, Esc clears the filter (else the selection),
    /// typed text goes to the filter box (`filter_id`).
    fn tree_keys(&mut self, ui: &mut egui::Ui, filter_id: egui::Id, acts: &mut Vec<ExplorerAct>) {
        use egui::{Key, Modifiers};
        let km = crate::keymap::of(ui.ctx());
        let mut collapse = false;
        let mut step_source = None;
        let (mv, enter, esc, typed, refresh) = ui.input_mut(|i| {
            // Before F5 reaches the grid's Reload page (handled after the
            // dock): the focused tree wins.
            let refresh = km.consume(i, crate::keymap::Cmd::ExplorerRefresh);
            if km.consume(i, crate::keymap::Cmd::ExplorerCollapseAll) {
                collapse = true;
            }
            // X18: before the plain arrows below.
            if km.consume(i, crate::keymap::Cmd::ExplorerMoveUp) {
                step_source = Some(true);
            } else if km.consume(i, crate::keymap::Cmd::ExplorerMoveDown) {
                step_source = Some(false);
            }
            let mut mv = None;
            for (k, m) in [
                (Key::ArrowUp, Move::Up),
                (Key::ArrowDown, Move::Down),
                (Key::ArrowLeft, Move::Left),
                (Key::ArrowRight, Move::Right),
                (Key::Home, Move::Home),
                (Key::End, Move::End),
            ] {
                if i.consume_key(Modifiers::NONE, k) {
                    mv = Some(m);
                }
            }
            let enter = i.consume_key(Modifiers::NONE, Key::Enter);
            let esc = i.consume_key(Modifiers::NONE, Key::Escape);
            let mut typed = String::new();
            if !i.modifiers.command && !i.modifiers.ctrl {
                i.events.retain(|e| match e {
                    egui::Event::Text(t) if !t.chars().any(char::is_control) => {
                        typed.push_str(t);
                        false
                    }
                    _ => true,
                });
            }
            (mv, enter, esc, typed, refresh)
        });
        if refresh && let Some(key) = self.tree.sel.clone() {
            acts.push(ExplorerAct::Refresh(key));
        }
        if collapse {
            self.tree.collapse_all();
        }
        if let (Some(up), Some(NodeKey::Source(id))) = (step_source, &self.tree.sel) {
            acts.push(ExplorerAct::MoveStep(id.clone(), up));
        }
        let cur = self.tree.selected_row();
        if let Some(mv) = mv {
            match tree::step(&self.tree.rows, cur, mv) {
                Step::Select(i) => {
                    let key = self.tree.rows[i].key.clone();
                    self.tree.select_and_show(key, false);
                }
                Step::SetOpen(i, open) => {
                    acts.push(ExplorerAct::SetOpen(self.tree.rows[i].key.clone(), open));
                }
                Step::Stay => {}
            }
        }
        if enter && let Some(i) = cur {
            let row = self.tree.rows[i].clone();
            self.activate_node(&row, acts);
        }
        if esc {
            if self.explorer_filter.is_empty() {
                self.tree.sel = None;
            } else {
                self.explorer_filter.clear();
            }
        }
        if !typed.is_empty() {
            self.explorer_filter.push_str(&typed);
            let ctx = ui.ctx();
            let mut st = egui::TextEdit::load_state(ctx, filter_id).unwrap_or_default();
            let end = egui::text::CCursor::new(self.explorer_filter.chars().count());
            st.cursor
                .set_char_range(Some(egui::text::CCursorRange::one(end)));
            st.store(ctx, filter_id);
            ui.memory_mut(|m| m.request_focus(filter_id));
        }
    }

    /// X13: Enter (and the double-click of a few kinds) on a row: a table
    /// opens, a source that is not connected connects and opens, a routine
    /// shows its DDL, any other node opens / closes.
    fn activate_node(&self, row: &VisRow, acts: &mut Vec<ExplorerAct>) {
        let toggle = |acts: &mut Vec<ExplorerAct>| {
            if let Some(open) = row.open {
                acts.push(ExplorerAct::SetOpen(row.key.clone(), !open));
            }
        };
        match &row.key {
            NodeKey::Table(src, schema, name) => {
                if let Some(si) = self.src_index(src) {
                    acts.push(ExplorerAct::OpenTable(
                        si,
                        schema.clone(),
                        name.clone(),
                        false,
                    ));
                }
            }
            NodeKey::Source(_) | NodeKey::Database(..) => {
                let si = match &row.key {
                    NodeKey::Database(server, db) => self.src_index(&wsp::child_id(server, db)),
                    _ => self.src_index(match &row.key {
                        NodeKey::Source(id) => id,
                        _ => "",
                    }),
                };
                match si.map(|si| (si, &self.sources[si])) {
                    Some((si, s)) if s.connected.is_none() && !s.connecting => {
                        acts.push(ExplorerAct::Connect(si));
                        acts.push(ExplorerAct::SetOpen(row.key.clone(), true));
                    }
                    _ => toggle(acts),
                }
            }
            NodeKey::Item {
                source,
                schema,
                table,
                folder,
                name,
            } if table.is_empty() => {
                let Some(si) = self.src_index(source) else {
                    return;
                };
                if let Some(r) = self.sources[si].routines.iter().find(|r| {
                    &r.schema == schema
                        && object_item_name(r) == *name
                        && folder_of(&r.kind) == Some(folder.as_str())
                }) {
                    acts.push(ExplorerAct::ObjectDdl(
                        si,
                        r.schema.clone(),
                        r.name.clone(),
                        r.kind.clone(),
                    ));
                }
            }
            _ => toggle(acts),
        }
    }

    /// X13: one explorer row, the whole width of the panel: a click (or a
    /// right-click) selects it, the chevron (and only it) opens / closes
    /// it. The row's response is returned for its double-click, tooltip
    /// and menu; `content` draws the icon, name and badges after the
    /// chevron (labels there are never selectable, so the row gets the
    /// clicks).
    fn tree_row(
        &self,
        ui: &mut egui::Ui,
        out: &mut TreeOut,
        key: &NodeKey,
        depth: usize,
        expand: Expand,
        content: impl FnOnce(&mut egui::Ui),
    ) -> egui::Response {
        self.tree_row_w(ui, out, key, depth, expand, None, |ui| {
            content(ui);
            None
        })
    }

    /// [`Self::tree_row`] whose `content` may cut its text to the row
    /// (`truncate`, a right-to-left source row): it returns the width it
    /// would take in full, for the panel's fitted width (`None` = the width
    /// it drew). X18: `drag` = the row can be dragged (a saved source at
    /// the root, a folder) and carries this payload.
    #[expect(
        clippy::too_many_arguments,
        reason = "one row: its key, place and content"
    )]
    fn tree_row_w(
        &self,
        ui: &mut egui::Ui,
        out: &mut TreeOut,
        key: &NodeKey,
        depth: usize,
        expand: Expand,
        drag: Option<order::Dragged>,
        content: impl FnOnce(&mut egui::Ui) -> Option<f32>,
    ) -> egui::Response {
        let p = pal(ui);
        let h = ui.spacing().interact_size.y;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::hover());
        let id = egui::Id::unique(("explorer.row", key));
        let row = ui.interact(
            rect,
            id,
            if drag.is_some() {
                Sense::click_and_drag()
            } else {
                Sense::click()
            },
        );
        if let Some(d) = drag {
            row.dnd_set_drag_payload(d);
        }
        if ui.is_rect_visible(rect) {
            let fill = if self.tree.sel.as_ref() == Some(key) {
                if out.focused {
                    p.row_selected
                } else {
                    p.selection_inactive
                }
            } else if row.hovered() {
                p.surface3
            } else {
                Color32::TRANSPARENT
            };
            ui.painter()
                .rect_filled(rect, CornerRadius::same(crate::ui::tokens::RADIUS), fill);
        }
        let x = rect.left() + depth as f32 * ui.spacing().indent;
        let chevron =
            egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(CHEVRON_W, h));
        if let Expand::Node(open) = expand {
            let c = ui.interact(chevron, id.with("chevron"), Sense::click());
            let glyph = if open {
                icon::CARET_DOWN
            } else {
                icon::CARET_RIGHT
            };
            ui.painter().text(
                chevron.center(),
                egui::Align2::CENTER_CENTER,
                glyph,
                FontId::new(11.0, crate::ui::fonts::icons()),
                if c.hovered() { p.text } else { p.text_faint },
            );
            if c.clicked() {
                out.acts.push(ExplorerAct::SetOpen(key.clone(), !open));
            }
        }
        if row.clicked() || row.secondary_clicked() {
            out.acts.push(ExplorerAct::Select(key.clone()));
        }
        if let Some(centre) = self.tree.scroll_request(key) {
            ui.scroll_to_rect(rect, centre.then_some(egui::Align::Center));
            out.acts.push(ExplorerAct::Scrolled);
        }
        out.rows.push(VisRow {
            key: key.clone(),
            depth,
            open: match expand {
                Expand::Leaf => None,
                Expand::Node(open) => Some(open),
            },
        });
        let inner =
            egui::Rect::from_min_max(egui::pos2(chevron.right() + 2.0, rect.top()), rect.max);
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        child.set_clip_rect(inner.intersect(ui.clip_rect()));
        child.style_mut().interaction.selectable_labels = false;
        child.spacing_mut().item_spacing.x = S1 + 2.0;
        let full = content(&mut child).unwrap_or_else(|| child.min_rect().width());
        out.want = out.want.max(inner.left() - rect.left() + full);
        row
    }

    /// X13: a line inside the tree that is not a node (connecting…, an
    /// error with Retry): indented like a row at `depth`, never selected.
    fn tree_note(&self, ui: &mut egui::Ui, depth: usize, add: impl FnOnce(&mut egui::Ui)) {
        ui.horizontal(|ui| {
            ui.add_space(depth as f32 * ui.spacing().indent + CHEVRON_W + 2.0);
            ui.vertical(add);
        });
    }

    /// X15 review R8: the right end of a source row, drawn first in a
    /// right-to-left layout so it always fits: the connection state, then
    /// the access mode, then where the source came from (env / files).
    fn source_row_badges(&self, ui: &mut egui::Ui, si: usize) {
        let p = pal(ui);
        let s = &self.sources[si];
        let child = s.parent.is_some();
        if s.connecting {
            ui.add(egui::Spinner::new().size(11.0));
        } else if s.connected.is_some() && s.db.info().link == db::Link::Idle {
            // X15 (A2): closed while idle, opens on the next request.
            w::hollow_dot(ui, p.success)
                .on_hover_text("idle: the connection is closed until it is used");
        } else if s.connected.is_some() {
            w::dot(ui, p.success);
        } else if s.failed.is_some() {
            ui.label(
                RichText::new(icon::WARNING_CIRCLE)
                    .color(p.danger)
                    .size(12.0),
            );
        }
        // X9: the access mode (full, the old default, shows nothing;
        // X12: a database of a server source shows its server's).
        match if child {
            wsp::AccessMode::Full
        } else {
            s.effective_access()
        } {
            wsp::AccessMode::ReadOnly => {
                w::badge(ui, "RO", p.danger, p.danger_bg)
                    .on_hover_text(format!("read-only: {}", wsp::AccessMode::ReadOnly.help()));
            }
            wsp::AccessMode::ReadWrite => {
                w::badge(ui, "RW", p.yolk_text, p.cell_modified)
                    .on_hover_text(format!("read-write: {}", wsp::AccessMode::ReadWrite.help()));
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
        if child {
        } else if !s.saved && !s.ds.data_files.is_empty() {
            w::badge(ui, "files", p.text_faint, p.surface2).on_hover_text(format!(
                "data files opened as views (this session only):\n{}",
                s.ds.data_files.join("\n")
            ));
        } else if !s.saved {
            w::badge(ui, "env", p.text_faint, p.surface2)
                .on_hover_text("from environment variables; Edit → Save to keep it");
        }
    }

    /// One data source root (X12: or an opened database of a server
    /// source): its row, then schemas → tables when open.
    fn source_node(
        &self,
        ui: &mut egui::Ui,
        out: &mut TreeOut,
        si: usize,
        filter: &str,
        depth: usize,
    ) {
        let p = pal(ui);
        let s = &self.sources[si];
        let key = s.node_key();
        // Unsaved (env / demo) sources start open; saved ones (and X12 the
        // databases of a server source) connect when you open them.
        let open = self.tree.is_open(&key, !s.saved && s.parent.is_none());
        // X13: a source opened by the restored layout (or disconnected by
        // hand) waits for a click on Connect.
        if open
            && s.connected.is_none()
            && !s.connecting
            && s.failed.is_none()
            && !self.tree.is_held(&s.ds.id)
        {
            out.acts.push(ExplorerAct::Connect(si));
        }
        let active = self.consoles[self.active].source == s.ds.id;
        let mut pick_at = None;
        let mut show_at = None;
        // X18: a saved source at the root of the tree can be dragged.
        let drag = folders::movable(s).then(|| order::Dragged::Source(s.ds.id.clone()));
        let r = self.tree_row_w(ui, out, &key, depth, Expand::Node(open), drag, |ui| {
            let glyph = if s.ds.ssh.is_some() {
                icon::TREE_VIEW
            } else {
                engine_icon(s.ds.kind)
            };
            let col = src_color(&s.ds);
            let glyph_w = ui
                .label(RichText::new(glyph).color(col))
                .on_hover_text(s.ds.kind.label())
                .rect
                .width();
            // X15 review R8: right to left: the state, access and origin
            // badges always fit; the "(N hidden)" hint gets what is left
            // after the name's minimum, the kind / group badges and the
            // count, and shrinks or goes; the name is cut last with "…".
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let badges_w = ui
                    .scope(|ui| self.source_row_badges(ui, si))
                    .response
                    .rect
                    .width();
                // X12: a database of a server source shows its state only
                // (engine, group and access are its server's).
                let child = s.parent.is_some();
                let small = FontId::new(FS_SMALL, crate::ui::tokens::semibold());
                let gap = ui.spacing().item_spacing.x;
                let text_w = |ui: &egui::Ui, t: &str, f: &FontId| {
                    ui.painter()
                        .layout_no_wrap(t.to_owned(), f.clone(), p.text)
                        .size()
                        .x
                };
                // Badges and the count button: text + 2 × 6 px padding.
                let pill = |ui: &egui::Ui, t: &str| text_w(ui, t, &small) + 12.0 + gap;
                let name_font = FontId::new(
                    ui.style().text_styles[&TextStyle::Body].size,
                    crate::ui::tokens::semibold(),
                );
                let name_w = text_w(ui, s.tree_name(), &name_font);
                let mut need = name_w.min(SOURCE_NAME_MIN) + gap;
                if !child {
                    need += pill(ui, s.ds.kind.short());
                }
                if !child && s.ds.group != Group::None {
                    need += pill(ui, s.ds.group.label());
                }
                // The row in full (the panel's fitted width): the whole
                // name and the long hint.
                let mut full =
                    glyph_w + gap + badges_w + gap + (need - name_w.min(SOURCE_NAME_MIN)) + name_w;
                let listed = match &s.databases {
                    Some(Ok(dbs)) => Some((dbs.len(), pick_dbs::hidden_count(&s.ds, dbs))),
                    _ => None,
                };
                if let Some((n, hidden)) = listed {
                    let count = pill(ui, &format!("{} {}", n - hidden, icon::CARET_DOWN));
                    need += count;
                    full += count;
                    if hidden > 0 {
                        full += text_w(ui, &format!("({hidden} hidden)"), &small) + gap;
                    }
                    let room = ui.available_width() - need;
                    let hint = [format!("({hidden} hidden)"), format!("{hidden} hidden")]
                        .into_iter()
                        .find(|t| hidden > 0 && text_w(ui, t, &small) + gap <= room);
                    if let Some(t) = hint {
                        let h = ui
                            .add(
                                egui::Label::new(
                                    RichText::new(t).size(FS_SMALL).color(p.text_faint),
                                )
                                .sense(Sense::click()),
                            )
                            .on_hover_text("databases this source does not show · click: choose")
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if h.clicked() {
                            pick_at = Some(h.rect.left_bottom());
                        }
                    }
                    // X15 (C1): the count is a button: choose the databases shown.
                    let b = pick_dbs::count_button(ui, n - hidden).on_hover_text(format!(
                        "{} of {n} databases on this server shown{} (the source has no database \
                         of its own) · click: choose which · right-click → Refresh to list them \
                         again",
                        n - hidden,
                        if hidden > 0 {
                            format!(", {hidden} hidden")
                        } else {
                            String::new()
                        },
                    ));
                    if b.clicked() {
                        pick_at = Some(b.rect.left_bottom());
                    }
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(badge_id(&s.ds.id), b.rect));
                } else if let Some((long, short)) = pick_show::tree_hint(&s.ds, &s.tables) {
                    // X18: tables (schemas) this source does not show.
                    full += text_w(ui, &long, &small) + gap;
                    let room = ui.available_width() - need;
                    if let Some(t) = [long, short]
                        .into_iter()
                        .find(|t| text_w(ui, t, &small) + gap <= room)
                    {
                        let h = ui
                            .add(
                                egui::Label::new(
                                    RichText::new(t).size(FS_SMALL).color(p.text_faint),
                                )
                                .sense(Sense::click()),
                            )
                            .on_hover_text(if s.ds.show_all {
                                "Show: everything (your selection is kept) · click: choose"
                            } else {
                                "tables this source does not show · click: choose what to show"
                            })
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if h.clicked() {
                            show_at = Some(h.rect.left_bottom());
                        }
                        ui.ctx()
                            .data_mut(|d| d.insert_temp(show_hint_id(&s.ds.id), h.rect));
                    }
                }
                if !child && s.ds.group != Group::None {
                    w::badge(ui, s.ds.group.label(), col, p.surface2);
                }
                if !child {
                    w::badge(ui, s.ds.kind.short(), p.text_faint, p.surface2)
                        .on_hover_text(s.ds.kind.label());
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(s.tree_name())
                                .family(crate::ui::tokens::semibold())
                                .color(if active { p.text } else { p.text_dim }),
                        )
                        .truncate(),
                    );
                });
                full
            })
            .inner
            .into()
        });
        if let Some(at) = pick_at {
            out.acts.push(ExplorerAct::PickDatabases(si, at));
        }
        if let Some(at) = show_at {
            out.acts.push(ExplorerAct::PickShown(si, at));
        }
        if folders::movable(s) {
            out.drops.push((
                r.rect.top(),
                r.rect.bottom(),
                DropRow::Source(s.ds.id.clone()),
            ));
        }
        let r = r.on_hover_text(format!(
            "{}{}\ndouble-click: open · right-click: more",
            s.ds.label(),
            match &s.failed {
                Some(e) => format!("\n{}", clip_error(e)),
                None => String::new(),
            }
        ));
        if r.double_clicked() {
            // X13: a source that is not connected connects and opens;
            // any other toggles.
            if s.connected.is_none() && !s.connecting {
                out.acts.push(ExplorerAct::Connect(si));
                out.acts.push(ExplorerAct::SetOpen(key.clone(), true));
            } else {
                out.acts.push(ExplorerAct::SetOpen(key.clone(), !open));
            }
        }
        let force = self.demo_menu() == Some(menus::DemoMenu::Source) && si == 0;
        menus::menu_on(&r, force, |ui| self.source_menu(ui, si, &mut out.acts));
        if open {
            if s.is_server() {
                self.server_body(ui, out, si, filter, depth + 1);
            } else {
                self.source_body(ui, out, si, filter, depth + 1);
            }
        }
    }

    /// Connecting / failed / not connected: the line that says so (true =
    /// drawn, nothing else to show).
    fn connection_rows(
        &self,
        ui: &mut egui::Ui,
        out: &mut TreeOut,
        si: usize,
        depth: usize,
    ) -> bool {
        let p = pal(ui);
        let s = &self.sources[si];
        if s.connecting {
            self.tree_note(ui, depth, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("connecting…").color(p.text_faint));
                });
            });
            return true;
        }
        if let Some(e) = &s.failed {
            self.tree_note(ui, depth, |ui| {
                ui.label(RichText::new(clip_error(e)).size(FS_SMALL).color(p.danger));
                ui.horizontal(|ui| {
                    if ui.small_button("Retry").clicked() {
                        out.acts.push(ExplorerAct::Connect(si));
                    }
                    if ui.small_button("Edit…").clicked() {
                        out.acts.push(ExplorerAct::Edit(si));
                    }
                });
            });
            return true;
        }
        if s.connected.is_none() {
            self.tree_note(ui, depth, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("not connected").color(p.text_faint));
                    if ui.small_button("Connect").clicked() {
                        out.acts.push(ExplorerAct::Connect(si));
                    }
                });
            });
            return true;
        }
        false
    }

    /// X12: a server source's body: one node per database. An opened one is
    /// its run-time source ([`Self::source_node`]: schemas → tables); the
    /// others are a closed row that opens it.
    fn server_body(
        &self,
        ui: &mut egui::Ui,
        out: &mut TreeOut,
        si: usize,
        filter: &str,
        depth: usize,
    ) {
        if self.connection_rows(ui, out, si, depth) {
            return;
        }
        let p = pal(ui);
        let s = &self.sources[si];
        let list = match &s.databases {
            None => {
                self.tree_note(ui, depth, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("listing databases…").color(p.text_faint));
                    });
                });
                return;
            }
            Some(Err(e)) => {
                self.tree_note(ui, depth, |ui| {
                    ui.label(RichText::new(clip_error(e)).size(FS_SMALL).color(p.danger));
                    if ui.small_button("Retry").clicked() {
                        out.acts.push(ExplorerAct::Reload(si));
                    }
                });
                return;
            }
            Some(Ok(list)) => list,
        };
        if list.is_empty() {
            self.tree_note(ui, depth, |ui| {
                ui.label(RichText::new("no database you may connect to").color(p.text_faint));
            });
        }
        // X15 (C1): hidden databases are left out (one opened some other
        // way still shows while it is open).
        for d in list {
            match self.src_index(&wsp::child_id(&s.ds.id, &d.name)) {
                Some(ci) => self.source_node(ui, out, ci, filter, depth),
                // X18: "Show: everything" shows the hidden ones too.
                None if s.ds.show_all || s.ds.shows_database(&d.name) => {
                    self.database_stub(ui, out, si, d, depth)
                }
                None => {}
            }
        }
        // Opened databases the last list no longer has (dropped meanwhile).
        for ci in self.children_of(&s.ds.id) {
            let name = &self.sources[ci].ds.database;
            if !list.iter().any(|d| &d.name == name) {
                self.source_node(ui, out, ci, filter, depth);
            }
        }
    }

    /// X12: a database of a server source that is not open yet: opening the
    /// row makes its source (X13: the same [`NodeKey::Database`] key
    /// [`Self::source_node`] uses, so it stays open and connects).
    fn database_stub(
        &self,
        ui: &mut egui::Ui,
        out: &mut TreeOut,
        si: usize,
        d: &db::DatabaseInfo,
        depth: usize,
    ) {
        let p = pal(ui);
        let key = NodeKey::Database(self.sources[si].ds.id.clone(), d.name.clone());
        let open = self.tree.is_open(&key, false);
        if open {
            out.acts.push(ExplorerAct::OpenDatabase(si, d.name.clone()));
        }
        let r = self.tree_row(ui, out, &key, depth, Expand::Node(open), |ui| {
            ui.label(RichText::new(icon::DATABASE).color(p.text_faint));
            ui.label(RichText::new(&d.name).color(p.text_dim));
        });
        let mut tip = d.name.clone();
        if let Some(o) = &d.owner {
            tip.push_str(&format!("\nowner {o}"));
        }
        if let Some(c) = d.comment.as_deref().filter(|c| !c.is_empty()) {
            tip.push_str(&format!("\n{c}"));
        }
        tip.push_str("\ndouble-click: open · right-click: more");
        let r = r.on_hover_text(tip);
        if r.double_clicked() {
            out.acts.push(ExplorerAct::SetOpen(key.clone(), !open));
        }
        menus::menu_on(&r, false, |ui| {
            self.database_menu(ui, si, &d.name, &key, &mut out.acts)
        });
        if open {
            self.tree_note(ui, depth + 1, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("opening…").color(p.text_faint));
                });
            });
        }
    }

    fn source_body(
        &self,
        ui: &mut egui::Ui,
        out: &mut TreeOut,
        si: usize,
        filter: &str,
        depth: usize,
    ) {
        if self.connection_rows(ui, out, si, depth) {
            return;
        }
        let p = pal(ui);
        let s = &self.sources[si];
        if s.tables.is_empty() {
            self.tree_note(ui, depth, |ui| {
                ui.label(RichText::new("no tables yet").color(p.text_faint));
            });
            return;
        }
        let mut by_schema: BTreeMap<&str, Vec<&TableInfo>> = BTreeMap::new();
        // X18: what the source shows (Choose what to show…), then the
        // text filter on top.
        for t in s
            .tables
            .iter()
            .filter(|t| s.ds.shows_table(&t.schema, &t.name))
        {
            if filter.is_empty() || t.name.to_ascii_lowercase().contains(filter) {
                by_schema.entry(t.schema.as_str()).or_default().push(t);
            }
        }
        let sid = s.ds.id.as_str();
        let dim = |t: String| RichText::new(t).size(FS_SMALL).color(p.text_faint);
        for (schema, tables) in by_schema {
            let skey = NodeKey::Schema(sid.to_owned(), schema.to_owned());
            let sopen = self
                .tree
                .is_open(&skey, schema == "public" || !filter.is_empty());
            let r = self.tree_row(ui, out, &skey, depth, Expand::Node(sopen), |ui| {
                ui.label(RichText::new(icon::FOLDER_SIMPLE).color(p.text_dim));
                ui.label(RichText::new(schema).family(crate::ui::tokens::semibold()));
            });
            if r.double_clicked() {
                out.acts.push(ExplorerAct::SetOpen(skey.clone(), !sopen));
            }
            let force = si == 0
                && schema == menus::DEMO_TABLE.0
                && self.demo_menu() == Some(menus::DemoMenu::Schema);
            menus::menu_on(&r, force, |ui| {
                self.schema_menu(ui, si, schema, &mut out.acts)
            });
            if !sopen {
                continue;
            }
            for t in tables {
                self.table_node(ui, out, si, t, depth + 1, &dim);
            }
            // X6: routines, sequences and triggers of the schema.
            self.object_groups(ui, out, si, schema, filter, depth + 1);
        }
    }

    /// A table or view: its row, then columns / keys / indexes when open.
    fn table_node(
        &self,
        ui: &mut egui::Ui,
        out: &mut TreeOut,
        si: usize,
        t: &TableInfo,
        depth: usize,
        dim: &dyn Fn(String) -> RichText,
    ) {
        let p = pal(ui);
        let s = &self.sources[si];
        let sid = s.ds.id.as_str();
        let (schema, name) = (t.schema.as_str(), t.name.as_str());
        let key = NodeKey::Table(sid.to_owned(), schema.to_owned(), name.to_owned());
        let demo_here = si == 0 && (schema, name) == menus::DEMO_TABLE;
        let demo = self.demo_menu().filter(|_| demo_here);
        let open = demo == Some(menus::DemoMenu::Column) || self.tree.is_open(&key, false);
        let glyph = shell::table_icon(&t.kind);
        let r = self.tree_row(ui, out, &key, depth, Expand::Node(open), |ui| {
            ui.label(RichText::new(glyph).color(p.text_dim));
            ui.label(RichText::new(name).color(p.text));
        });
        if r.double_clicked() {
            let new_tab = ui.input(|i| i.modifiers.command);
            out.acts.push(ExplorerAct::OpenTable(
                si,
                schema.to_owned(),
                name.to_owned(),
                new_tab,
            ));
        }
        // W4b: size and maintenance times, fetched on first hover.
        let tkey = (schema.to_owned(), name.to_owned());
        if r.hovered() && !s.table_stats.contains_key(&tkey) {
            out.acts.push(ExplorerAct::TableStats(si, tkey.0, tkey.1));
        }
        let r = r.on_hover_text(RichText::new(navigate::table_tooltip(s, t)).monospace());
        let force = demo == Some(menus::DemoMenu::Table);
        menus::menu_on(&r, force, |ui| self.table_menu(ui, si, t, &mut out.acts));
        if !open {
            return;
        }
        let fks = grid::fk_columns(t);
        let cols = NodeKey::folder(sid, schema, name, "columns");
        if self.folder_row(
            ui,
            out,
            &cols,
            depth + 1,
            true,
            &format!("columns  {}", t.columns.len()),
        ) {
            for c in &t.columns {
                let ckey = NodeKey::Column {
                    source: sid.to_owned(),
                    schema: schema.to_owned(),
                    table: name.to_owned(),
                    column: c.name.clone(),
                };
                let fk = fks.contains(&c.name);
                let r = self.tree_row(ui, out, &ckey, depth + 2, Expand::Leaf, |ui| {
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
                let r = if tip.is_empty() {
                    r
                } else {
                    r.on_hover_text(tip)
                };
                let force = demo == Some(menus::DemoMenu::Column) && c.name == menus::DEMO_COLUMN;
                menus::menu_on(&r, force, |ui| {
                    self.column_menu(ui, si, t, &ckey, &mut out.acts)
                });
            }
        }
        if !t.constraints.is_empty() {
            let keys = NodeKey::folder(sid, schema, name, "keys");
            if self.folder_row(
                ui,
                out,
                &keys,
                depth + 1,
                false,
                &format!("keys  {}", t.constraints.len()),
            ) {
                for k in &t.constraints {
                    let g = match k.kind {
                        ConstraintKind::Primary => icon::KEY,
                        ConstraintKind::Foreign => icon::LINK,
                        ConstraintKind::Unique => icon::FINGERPRINT,
                        ConstraintKind::Check => icon::CHECK_SQUARE,
                        ConstraintKind::Exclusion => icon::PROHIBIT,
                        ConstraintKind::Other(_) => icon::CIRCLE_DASHED,
                    };
                    let item = item_key(sid, schema, name, "keys", &k.name);
                    self.tree_row(ui, out, &item, depth + 2, Expand::Leaf, |ui| {
                        ui.label(RichText::new(g).color(p.text_dim));
                        ui.label(&k.name);
                        ui.label(dim(k.kind.badge().to_owned()));
                    })
                    .on_hover_text(&k.definition);
                }
            }
        }
        if !t.indexes.is_empty() {
            let idx = NodeKey::folder(sid, schema, name, "indexes");
            if self.folder_row(
                ui,
                out,
                &idx,
                depth + 1,
                false,
                &format!("indexes  {}", t.indexes.len()),
            ) {
                for i in &t.indexes {
                    let kind = if i.primary {
                        "primary"
                    } else if i.unique {
                        "unique"
                    } else {
                        ""
                    };
                    let item = item_key(sid, schema, name, "indexes", &i.name);
                    self.tree_row(ui, out, &item, depth + 2, Expand::Leaf, |ui| {
                        ui.label(RichText::new(icon::LIST_MAGNIFYING_GLASS).color(p.text_dim));
                        ui.label(&i.name);
                        ui.label(dim(kind.to_owned()));
                    })
                    .on_hover_text(&i.definition);
                }
            }
        }
    }

    /// A group row (`columns N`, `routines N`, …): toggles on a
    /// double-click; true = open (draw its items).
    fn folder_row(
        &self,
        ui: &mut egui::Ui,
        out: &mut TreeOut,
        key: &NodeKey,
        depth: usize,
        default_open: bool,
        label: &str,
    ) -> bool {
        let p = pal(ui);
        let open = self.tree.is_open(key, default_open);
        let r = self.tree_row(ui, out, key, depth, Expand::Node(open), |ui| {
            ui.label(RichText::new(label).color(p.text_dim));
        });
        if r.double_clicked() {
            out.acts.push(ExplorerAct::SetOpen(key.clone(), !open));
        }
        open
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

    /// X6: `routines N` / `sequences N` / `triggers N` under a schema;
    /// X13: a double-click (was: a click) on an object opens its DDL.
    fn object_groups(
        &self,
        ui: &mut egui::Ui,
        out: &mut TreeOut,
        si: usize,
        schema: &str,
        filter: &str,
        depth: usize,
    ) {
        let p = pal(ui);
        let s = &self.sources[si];
        let sid = s.ds.id.as_str();
        let groups: [(&str, &str); 3] = [
            ("routines", icon::FUNCTION),
            ("sequences", icon::LIST_NUMBERS),
            ("triggers", icon::LIGHTNING),
        ];
        for (label, glyph) in groups {
            let objs: Vec<&crate::driver::RoutineInfo> = s
                .routines
                .iter()
                .filter(|r| r.schema == schema && folder_of(&r.kind) == Some(label))
                .filter(|r| filter.is_empty() || r.name.to_ascii_lowercase().contains(filter))
                .collect();
            if objs.is_empty() {
                continue;
            }
            let fkey = NodeKey::folder(sid, schema, "", label);
            if !self.folder_row(
                ui,
                out,
                &fkey,
                depth,
                false,
                &format!("{label}  {}", objs.len()),
            ) {
                continue;
            }
            for r in objs {
                let detail = object_detail(r);
                let item = item_key(sid, schema, "", label, &object_item_name(r));
                let r2 = self
                    .tree_row_w(ui, out, &item, depth + 1, Expand::Leaf, None, |ui| {
                        ui.label(RichText::new(glyph).color(p.text_faint));
                        ui.label(RichText::new(&r.name).color(p.text));
                        let d = ui.add(
                            egui::Label::new(
                                RichText::new(&detail).size(FS_SMALL).color(p.text_faint),
                            )
                            .truncate(),
                        );
                        // The detail in full, for the panel's fitted width.
                        let detail_w = ui
                            .painter()
                            .layout_no_wrap(detail.clone(), FontId::proportional(FS_SMALL), p.text)
                            .size()
                            .x;
                        Some(ui.min_rect().width() - d.rect.width() + detail_w)
                    })
                    .on_hover_text("double-click: Show DDL");
                if r2.double_clicked() {
                    out.acts.push(ExplorerAct::ObjectDdl(
                        si,
                        r.schema.clone(),
                        r.name.clone(),
                        r.kind.clone(),
                    ));
                }
            }
        }
    }
}

/// X13: what the tree collects while it is drawn: the acts to run once it
/// is drawn and the visible rows.
pub(super) struct TreeOut {
    pub acts: Vec<ExplorerAct>,
    /// The rows in drawing order (the keyboard walks them next frame).
    rows: Vec<VisRow>,
    /// The widest row in full ([`ExplorerTree::content_w`]).
    want: f32,
    /// X18: rows that take a dropped source / folder (top, bottom, row).
    drops: Vec<(f32, f32, DropRow)>,
    /// The tree has the keyboard focus: the selection is drawn in the
    /// active colour (else the inactive one).
    focused: bool,
}

/// X13: how a tree row opens: a leaf has no chevron.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Expand {
    Leaf,
    /// A node, open or not.
    Node(bool),
}

/// The explorer header row at one of its fit levels (X11): how many of its
/// five actions stay in the row (the rest go into its ⋯ menu, Locate
/// first, the fold button last) and whether the table count follows the
/// title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExplorerHeader {
    in_row: usize,
    count: bool,
}

impl ExplorerHeader {
    /// Locate, Collapse all, Open data file, New data source, fold.
    const ACTIONS: usize = 5;
    /// 0 = all five; 1 = ⋯ + three (one button alone would save nothing);
    /// 2, 3 = ⋯ + two, one; 4 = ⋯ only; 5 = the count goes too.
    const LEVELS: usize = 6;

    fn at(level: usize) -> Self {
        let in_row = [5, 3, 2, 1, 0, 0];
        Self {
            in_row: in_row[level.min(Self::LEVELS - 1)],
            count: level < Self::LEVELS - 1,
        }
    }
}

/// Height of the explorer header row (as `w::panel_header`).
const EXPLORER_HEADER_H: f32 = 28.0;

/// X13: width of the chevron column of a tree row.
const CHEVRON_W: f32 = 14.0;

/// What the explorer panel adds around its widest row when it fits its
/// tree: the frame's margins (S2 each side) and some air on the right.
const EXPLORER_PAD: f32 = 2.0 * S2 + S2;

/// X15 review R8: the width a source row keeps for its name before the
/// "(N hidden)" hint may take space (the name is cut with "…" below it).
const SOURCE_NAME_MIN: f32 = 60.0;

/// X13: the explorer tree as one focusable widget (keyboard focus).
pub(super) fn tree_id() -> egui::Id {
    egui::Id::unique("dbreak.explorer.tree")
}

/// X6: the explorer folder a routine kind is listed in (other kinds are
/// not listed).
fn folder_of(k: &RoutineKind) -> Option<&'static str> {
    Some(match k {
        RoutineKind::Function
        | RoutineKind::Procedure
        | RoutineKind::Aggregate
        | RoutineKind::Window => "routines",
        RoutineKind::Sequence => "sequences",
        RoutineKind::Trigger => "triggers",
        RoutineKind::Other(_) => return None,
    })
}

/// What follows a routine's name in its row: `(args)`, `on table`.
fn object_detail(r: &crate::driver::RoutineInfo) -> String {
    match r.kind {
        RoutineKind::Trigger => format!("on {}", r.table),
        RoutineKind::Sequence => String::new(),
        _ => format!("({})", r.args),
    }
}

/// X13: the name in a routine's [`NodeKey::Item`]: overloads share a name,
/// triggers too (one per table), so the detail is part of it.
fn object_item_name(r: &crate::driver::RoutineInfo) -> String {
    format!("{} {}", r.name, object_detail(r))
}

/// X13: the key of a key / index / routine / sequence / trigger row.
fn item_key(source: &str, schema: &str, table: &str, folder: &str, name: &str) -> NodeKey {
    NodeKey::Item {
        source: source.to_owned(),
        schema: schema.to_owned(),
        table: table.to_owned(),
        folder: folder.to_owned(),
        name: name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S5a (#47, #53, #50): the gate every Apply path shares is the
    /// console's: read-write refuses DDL (CREATE, ALTER, DROP, TRUNCATE)
    /// and lets DML through; full lets everything through; read-only
    /// refuses any write.
    #[test]
    fn the_apply_gate_refuses_ddl_on_a_read_write_source() {
        let d = db::dialect(wsp::Kind::Postgres);
        let rw = wsp::AccessMode::ReadWrite;
        for ddl in [
            "create table public.t (id int)",
            "alter table public.t drop column a",
            "create index i on public.t (a)",
            "truncate table public.t",
        ] {
            let msg = access_refusal(d, rw, "dev", Group::Dev, &["select 1", ddl])
                .unwrap_or_else(|| panic!("{ddl} must be refused"));
            assert!(msg.contains("is read-write"), "{msg}");
            assert!(msg.contains("1 statement would"), "{msg}");
        }
        assert_eq!(
            access_refusal(d, rw, "dev", Group::Dev, &["insert into t values (1)"]),
            None
        );
        assert_eq!(
            access_refusal(
                d,
                wsp::AccessMode::Full,
                "dev",
                Group::Dev,
                &["drop table t"]
            ),
            None
        );
        let ro = access_refusal(
            d,
            wsp::AccessMode::ReadOnly,
            "prod",
            Group::Prod,
            &["insert into t values (1)"],
        )
        .unwrap_or_default();
        assert!(ro.contains("prod data source (read-only)"), "{ro}");
    }

    /// S5a (#71): an explorer Drop refused by the guard on a read-only
    /// source with "don't ask again" set still opens the confirmation after
    /// "Allow writes" (it keeps `Check::Always`) instead of running at once.
    #[test]
    fn rerun_after_allow_writes_keeps_the_always_confirm() {
        let ctx = egui::Context::default();
        let mut app = DBreakApp::new_with(&ctx, "test".into(), true, false);
        let ds = DataSource {
            id: "dev".into(),
            name: "dev".into(),
            kind: wsp::Kind::Postgres,
            group: Group::Dev,
            access: Some(wsp::AccessMode::ReadOnly),
            no_confirm: true,
            ..Default::default()
        };
        app.sources.insert(0, SourceState::new(ds, false, &ctx));
        app.consoles[0].source = "dev".into();
        app.active = 0;
        let text = "drop table public.t".to_owned();
        let st = sql::Statement {
            range: 0..text.len(),
            text,
        };
        app.run_checked(vec![st], Check::Always);
        let block = app.consoles[0].guard_block.as_ref().expect("refused");
        assert!(block.check == Check::Always);
        assert!(app.dialogs.confirm.is_none());
        let uid = app.consoles[0].uid;
        app.allow_writes_and_rerun(0, Some(uid));
        assert!(app.consoles[0].guard_block.is_none());
        let c = app.dialogs.confirm.as_ref().expect("asks before the drop");
        assert!(c.sql.contains("drop table public.t"), "{}", c.sql);
        assert!(app.consoles[0].queue.is_empty(), "nothing sent yet");
    }

    /// The Assistant's read-only sessions close with their source:
    /// disconnect (a server takes its databases along), delete of a
    /// database, delete of the server.
    #[test]
    fn assistant_sessions_close_with_their_source() {
        let ctx = egui::Context::default();
        let mut app = DBreakApp::new_with(&ctx, "test".into(), true, false);
        let server = DataSource {
            id: "srv".into(),
            name: "srv".into(),
            password_mode: wsp::PasswordMode::Session,
            ..Default::default()
        };
        let parent = SourceState::new(server, false, &ctx);
        let child = SourceState::child_of(&parent, "shop", &ctx);
        let child_id = child.ds.id.clone();
        app.sources.push(parent);
        app.sources.push(child);
        let session = |app: &mut DBreakApp, id: &str| {
            let si = app.src_index(id).expect("source");
            let db: std::sync::Arc<dyn crate::mcp::tools::Db> =
                std::sync::Arc::new(crate::mcp::backend::DbBackend::new(Vec::new()));
            let ds = app.sources[si].ds.clone();
            app.assistant.ro_dbs.insert(id.to_owned(), (ds, db));
        };
        session(&mut app, "srv");
        session(&mut app, &child_id);

        let si = app.src_index("srv").unwrap();
        app.disconnect_source(si);
        assert!(app.assistant.ro_dbs.is_empty(), "disconnect");

        session(&mut app, "srv");
        session(&mut app, &child_id);
        let ci = app.src_index(&child_id).unwrap();
        app.delete_source(ci);
        assert!(!app.assistant.ro_dbs.contains_key(&child_id), "delete db");
        assert!(app.assistant.ro_dbs.contains_key("srv"));

        let child =
            SourceState::child_of(&app.sources[app.src_index("srv").unwrap()], "shop", &ctx);
        app.sources.push(child);
        session(&mut app, &child_id);
        let si = app.src_index("srv").unwrap();
        app.delete_source(si);
        assert!(app.assistant.ro_dbs.is_empty(), "delete server");
    }

    #[test]
    fn a_url_that_does_not_parse_is_said_under_the_url_line() {
        let mut e = SourceEditor::new(DataSource::default(), None);
        e.url = "postgres://app@db.internal:notaport/shop".into();
        e.apply_url();
        assert!(e.url_error.is_some(), "error under the URL");
        assert!(e.note.is_none(), "not in the note");
        assert_eq!(
            e.url, "postgres://app@db.internal:notaport/shop",
            "kept to fix"
        );
        e.url = "postgres://app:pw@db.internal:5433/shop".into();
        e.apply_url();
        assert_eq!(e.url_error, None);
        assert!(e.url.is_empty(), "a URL with a password never stays");
        assert_eq!(e.draft.host, "db.internal");
        assert_eq!(e.port, "5433");
        assert_eq!(e.draft.database, "shop");
        assert!(e.note.as_ref().is_some_and(|(ok, _)| *ok));
    }

    #[test]
    fn databases_dropped_on_the_server_are_found() {
        let listed = |names: &[&str]| -> Vec<db::DatabaseInfo> {
            names
                .iter()
                .map(|n| db::DatabaseInfo {
                    name: (*n).into(),
                    owner: None,
                    comment: None,
                    is_current: false,
                })
                .collect()
        };
        let open: Vec<String> = vec!["shop".into(), "Sales".into(), "old".into()];
        assert_eq!(
            gone_databases(&open, &listed(&["postgres", "shop", "Sales", "old"])),
            Vec::<&str>::new()
        );
        assert_eq!(
            gone_databases(&open, &listed(&["postgres", "shop", "sales"])),
            ["Sales", "old"],
            "exact names: `sales` is another database"
        );
        assert_eq!(
            gone_databases(&open, &listed(&[])),
            ["shop", "Sales", "old"]
        );
        assert_eq!(gone_databases(&[], &listed(&["shop"])), Vec::<&str>::new());
    }

    fn server() -> DataSource {
        DataSource {
            id: "ds-1".into(),
            name: "pg16".into(),
            database: String::new(),
            group: Group::Prod,
            ..Default::default()
        }
    }

    #[test]
    fn a_server_source_and_its_databases() {
        let ctx = egui::Context::default();
        let parent = SourceState::new(server(), true, &ctx);
        assert!(parent.is_server());
        assert_eq!(parent.secret_id(), "ds-1");
        assert_eq!(parent.tree_name(), "pg16");
        let child = SourceState::child_of(&parent, "shop", &ctx);
        assert_eq!(child.ds.id, "ds-1/shop");
        assert_eq!(child.parent.as_deref(), Some("ds-1"));
        // Not saved, not a server, the server's password, the db as its name.
        assert!(!child.saved);
        assert!(!child.is_server());
        assert_eq!(child.secret_id(), "ds-1");
        assert_eq!(child.tree_name(), "shop");
        assert_eq!(child.ds.name, "pg16 / shop");
        // The guard is the server's.
        assert!(child.ds.guarded());
        assert!(!child.writes_open());
    }

    #[test]
    fn a_source_with_a_database_is_no_server() {
        let ctx = egui::Context::default();
        let s = SourceState::new(
            DataSource {
                database: "shop".into(),
                ..server()
            },
            true,
            &ctx,
        );
        assert!(!s.is_server());
        assert_eq!(s.secret_id(), "ds-1");
    }

    #[test]
    fn database_nodes_keep_one_key_before_and_after_opening() {
        let ctx = egui::Context::default();
        let parent = SourceState::new(server(), true, &ctx);
        assert_eq!(parent.node_key(), NodeKey::Source("ds-1".into()));
        // The row of a database not open yet uses this key; its run-time
        // source, once opened, the same.
        let stub = NodeKey::Database("ds-1".into(), "shop".into());
        let child = SourceState::child_of(&parent, "shop", &ctx);
        assert_eq!(child.node_key(), stub);
        assert_ne!(
            SourceState::child_of(&parent, "other", &ctx).node_key(),
            stub
        );
    }

    fn rail_harness() -> egui_kittest::Harness<'static, Option<DBreakApp>> {
        egui_kittest::Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            // egui_dock's split handle has no accessible name (not ours).
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let mut a = DBreakApp::new_with(ui.ctx(), "test".into(), true, false);
                        a.side = Some(SideView::Explorer);
                        a
                    });
                    a.shell(ui);
                    a.keymap(ui.ctx());
                },
                None,
            )
    }

    fn rail(h: &egui_kittest::Harness<'_, Option<DBreakApp>>) -> bool {
        h.state().as_ref().is_some_and(|a| a.tree.rail)
    }

    /// X15 (B2) through frames: the header chevron folds the explorer to
    /// its rail, the rail's button unfolds it, ⌘1 does both.
    #[test]
    fn the_explorer_folds_to_a_rail_and_back() {
        use egui_kittest::kittest::Queryable;
        let mut h = rail_harness();
        h.run_steps(3);
        h.get_by_label_contains("Collapse the explorer").click();
        h.run_steps(3);
        assert!(rail(&h));
        assert!(h.query_by_label("Filter tables…").is_none(), "tree hidden");
        h.get_by_label_contains("Expand the explorer").click();
        h.run_steps(3);
        assert!(!rail(&h));
        h.key_press_modifiers(Modifiers::COMMAND, Key::Num1);
        h.run_steps(3);
        assert!(rail(&h));
        assert!(h.query_by_label_contains("Expand the explorer").is_some());
        h.key_press_modifiers(Modifiers::COMMAND, Key::Num1);
        h.run_steps(3);
        assert!(!rail(&h));
        // Hidden side panel: ⌘1 brings the explorer back unfolded.
        h.state_mut().as_mut().unwrap().side = None;
        h.key_press_modifiers(Modifiers::COMMAND, Key::Num1);
        h.run_steps(2);
        let a = h.state().as_ref().unwrap();
        assert_eq!(a.side, Some(SideView::Explorer));
        assert!(!a.tree.rail);
    }

    /// The fold is kept in `layout.json` (`explorer.rail`); a file from
    /// before X15 has no such key and opens unfolded.
    #[test]
    fn the_fold_is_kept_in_the_layout_file() {
        let mut t = ExplorerTree::default();
        t.rail = true;
        let saved = t.saved(|_| true);
        assert!(saved.rail);
        let d = shell::default_dock(1);
        let text = shell::layout_json(&d, &saved, &[]).unwrap();
        assert!(text.contains(r#""rail":true"#), "{text}");
        let back = shell::parse_explorer(&text).unwrap();
        let mut t2 = ExplorerTree::default();
        t2.restore(back);
        assert!(t2.rail);
        let old = shell::parse_explorer(r#"{"explorer":{"locate":true}}"#).unwrap();
        assert!(!old.rail);
        // Unfolded with nothing else to keep: no explorer key at all.
        let plain = shell::layout_json(&d, &ExplorerTree::default().saved(|_| true), &[]).unwrap();
        assert!(!plain.contains("explorer"));
    }

    /// Locate (⌘⇧L) on a table tab unfolds a folded explorer.
    #[test]
    fn locate_unfolds_the_explorer() {
        let mut h = rail_harness();
        h.run_steps(2);
        let uid = {
            let a = h.state_mut().as_mut().unwrap();
            a.tree.rail = true;
            let uid = shell::new_uid();
            a.consoles[0].tabs.push(ResultTab {
                uid,
                source_id: "src".into(),
                title: "menu".into(),
                source: Source::Table {
                    schema: "public".into(),
                    name: "menu".into(),
                    from_console: false,
                    order: Vec::new(),
                    filter: String::new(),
                },
                ..Default::default()
            });
            a.consoles[0].active_tab = a.consoles[0].tabs.len() - 1;
            a.focus_table = Some(uid);
            uid
        };
        h.run_steps(3);
        {
            let a = h.state_mut().as_mut().unwrap();
            let dock = a.dock.as_mut().unwrap();
            let (n, _) = dock.main_surface().find_tab(&Tab::Table(uid)).unwrap();
            dock.set_focused_node_and_surface(egui_dock::NodePath {
                surface: egui_dock::SurfaceIndex::main(),
                node: n,
            });
            assert!(a.active_table().is_some());
        }
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::L);
        h.run_steps(2);
        let a = h.state().as_ref().unwrap();
        assert!(!a.tree.rail);
        assert_eq!(a.side, Some(SideView::Explorer));
    }

    /// Owner's hand test (20 Dec): a source that asks for its password,
    /// opened in the explorer, kept reopening the prompt after Cancel (the
    /// open node asks to connect every frame). Cancel now holds it.
    #[test]
    fn cancel_on_the_password_prompt_of_an_open_source_stays_closed() {
        use egui_kittest::kittest::Queryable;
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let ctx = ui.ctx().clone();
                        let mut a = DBreakApp::new_with(&ctx, "test".into(), true, false);
                        a.side = Some(SideView::Explorer);
                        let ds = DataSource {
                            id: "shop".into(),
                            name: "shop".into(),
                            password_mode: wsp::PasswordMode::Ask,
                            ..Default::default()
                        };
                        a.sources.insert(0, SourceState::new(ds, true, &ctx));
                        a.tree.set_open(NodeKey::Source("shop".into()), true);
                        a
                    });
                    a.shell(ui);
                    a.password_prompt(ui.ctx());
                },
                None,
            );
        h.run_steps(3);
        assert!(h.state().as_ref().unwrap().dialogs.pw_prompt.is_some());
        h.get_by_label("Cancel").click();
        h.run_steps(5);
        let a = h.state().as_ref().unwrap();
        assert!(a.dialogs.pw_prompt.is_none(), "the prompt came back");
        assert!(a.tree.is_held("shop"));
        assert!(a.sources[0].connected.is_none() && !a.sources[0].connecting);
    }

    /// A connected source `pg` with two short tables in `public`, open in
    /// the explorer; `orders` has a column with a long type.
    fn small_tree_harness() -> egui_kittest::Harness<'static, Option<DBreakApp>> {
        egui_kittest::Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            // Frames close enough together for a double-click.
            .with_step_dt(1.0 / 60.0)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let ctx = ui.ctx().clone();
                        let mut a = DBreakApp::new_with(&ctx, "test".into(), true, false);
                        a.side = Some(SideView::Explorer);
                        let ds = DataSource {
                            id: "pg".into(),
                            name: "pg".into(),
                            database: "shop".into(),
                            ..Default::default()
                        };
                        let mut s = SourceState::new(ds, true, &ctx);
                        s.connected = Some("app@db:5432".into());
                        let table = |name: &str, col: &str, ty: &str| TableInfo {
                            schema: "public".into(),
                            name: name.into(),
                            kind: "TABLE".into(),
                            columns: vec![ColumnInfo {
                                name: col.into(),
                                data_type: ty.into(),
                                ..Default::default()
                            }],
                            ..Default::default()
                        };
                        s.tables = vec![
                            table("menu", "id", "integer"),
                            table(
                                "orders",
                                "delivered_at_local_time",
                                "timestamp with time zone",
                            ),
                        ];
                        a.sources.insert(0, s);
                        a.tree.set_open(NodeKey::Source("pg".into()), true);
                        a
                    });
                    a.shell(ui);
                },
                None,
            )
    }

    /// The explorer opens as wide as its tree (narrower than the old fixed
    /// 270 px for a small one), and its header keeps the whole title:
    /// buttons go into the ⋯ menu instead.
    #[test]
    fn the_explorer_fits_a_small_tree_and_keeps_its_title() {
        use egui_kittest::kittest::{By, Queryable};
        let mut h = small_tree_harness();
        h.run_steps(5);
        let w = h.state().as_ref().unwrap().tree.panel_w;
        assert!(
            (EXPLORER_MIN_W..270.0).contains(&w),
            "the explorer is {w} px wide"
        );
        // A cut title would read "EXPLO…" (an elided label's text).
        let title = h.get_by_label_contains("EXPLORER").rect();
        let leftmost = h
            .get_all(By::new().role(egui::accesskit::Role::Button))
            .map(|b| b.rect())
            .filter(|r| {
                (title.top()..title.bottom()).contains(&r.center().y) && r.left() > title.left()
            })
            .map(|r| r.left())
            .fold(f32::INFINITY, f32::min);
        assert!(title.right() <= leftmost + 1.0, "{title:?} vs {leftmost}");
        // The ⋯ menu holds what the row gave up.
        h.get_by_label("more explorer actions").click();
        h.run_steps(2);
        h.get_by_label_contains("Follow the active tab");
        // A longer row (the column with the long type) widens the panel.
        h.state_mut().as_mut().unwrap().tree.set_open(
            NodeKey::Table("pg".into(), "public".into(), "orders".into()),
            true,
        );
        h.run_steps(4);
        let wider = h.state().as_ref().unwrap().tree.panel_w;
        assert!(wider > w, "{wider} after opening orders, was {w}");
    }

    /// A width the user drags the edge to is kept while the tree changes;
    /// a double-click on the edge goes back to fitting the tree.
    #[test]
    fn a_dragged_explorer_width_is_kept() {
        let mut h = small_tree_harness();
        h.run_steps(5);
        let (w, right) = {
            let t = &h.state().as_ref().unwrap().tree;
            (t.panel_w, t.panel_right)
        };
        let y = 400.0;
        h.hover_at(egui::pos2(right, y));
        h.run_steps(1);
        h.drag_at(egui::pos2(right, y));
        h.run_steps(1);
        h.hover_at(egui::pos2(right + 60.0, y));
        h.run_steps(1);
        h.hover_at(egui::pos2(right + 120.0, y));
        h.run_steps(1);
        h.drop_at(egui::pos2(right + 120.0, y));
        h.run_steps(3);
        let user = h.state().as_ref().unwrap().tree.user_w;
        let dragged = user.unwrap_or_else(|| panic!("no user width after the drag"));
        assert!(
            (dragged - (w + 120.0)).abs() <= 2.0,
            "{dragged} vs {w} + 120"
        );
        // The tree changes (a table opens): the width stays the user's.
        h.state_mut().as_mut().unwrap().tree.set_open(
            NodeKey::Table("pg".into(), "public".into(), "orders".into()),
            true,
        );
        h.run_steps(4);
        let t = &h.state().as_ref().unwrap().tree;
        assert!(
            (t.panel_w - dragged).abs() <= 1.0,
            "{} vs {dragged}",
            t.panel_w
        );
        assert!(t.saved(|_| true).width.is_some(), "kept in layout.json");
        // Double-click on the edge: back to the fitted width.
        let edge = egui::pos2(t.panel_right, y);
        h.hover_at(edge);
        h.run_steps(1);
        for _ in 0..2 {
            h.drag_at(edge);
            h.event(egui::Event::PointerButton {
                pos: edge,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
            h.run_steps(1);
        }
        h.run_steps(3);
        let t = &h.state().as_ref().unwrap().tree;
        assert_eq!(t.user_w, None);
        assert!(t.panel_w <= tree::EXPLORER_FIT_MAX_W, "{}", t.panel_w);
    }
}
