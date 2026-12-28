//! Workspace model (V3): data sources, open consoles and snippets, persisted
//! as TOML under `~/.config/dbreak/workspaces/<name>/`.
//!
//! Layout of one workspace directory:
//! ```text
//! workspace.toml   data sources + which consoles are open (no passwords)
//! layout.json      the egui_dock tree
//! settings.json    theme, side panel, grid prefs
//! snippets.toml    abbreviations expanded with Tab in the editor
//! queries/*.sql    one file per console, auto-saved
//! ```
//! Passwords never go into these files: they live in the OS keychain
//! (`crate::secrets`), keyed by the data source id.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::logging::LogErr;
use serde::{Deserialize, Serialize};

/// The workspace opened when no `--workspace` is given.
pub const DEFAULT_WORKSPACE: &str = "default";

// ------------------------------------------------------------------ model

/// Database engine of a data source (X7: [`crate::model::Engine`]).
pub use crate::model::Engine as Kind;

/// Environment group shown in the explorer; `prod` turns the guard on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    #[default]
    None,
    Dev,
    Staging,
    Prod,
}

impl Group {
    pub const ALL: [Group; 4] = [Group::None, Group::Dev, Group::Staging, Group::Prod];

    pub fn label(self) -> &'static str {
        match self {
            Group::None => "none",
            Group::Dev => "dev",
            Group::Staging => "staging",
            Group::Prod => "prod",
        }
    }
}

/// libpq `sslmode` values we support. `prefer` and `require` encrypt without
/// checking the certificate (as libpq does); `verify-full` checks the chain
/// against the system trust store and the host name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SslMode {
    Disable,
    #[default]
    Prefer,
    Require,
    VerifyFull,
}

impl SslMode {
    pub const ALL: [SslMode; 4] = [
        SslMode::Disable,
        SslMode::Prefer,
        SslMode::Require,
        SslMode::VerifyFull,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SslMode::Disable => "disable",
            SslMode::Prefer => "prefer",
            SslMode::Require => "require",
            SslMode::VerifyFull => "verify-full",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "disable" => SslMode::Disable,
            // libpq's `allow` tries plain first; `prefer` is the closest we have.
            "allow" | "prefer" => SslMode::Prefer,
            "require" => SslMode::Require,
            // We have no separate CA-only check; verify-ca is checked fully.
            "verify-ca" | "verify-full" => SslMode::VerifyFull,
            _ => return None,
        })
    }
}

/// X9 (3): which SSH client opens a source's tunnel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SshMode {
    /// DBreak's own client (russh): key file without passphrase or the
    /// ssh-agent; `~/.ssh/config` is not read. Every source saved before
    /// X9 (3) has no `mode` and stays on this one.
    #[default]
    Builtin,
    /// The `ssh` program on PATH (`ssh -N -L …`): `~/.ssh/config` aliases,
    /// ProxyJump, the agent and hardware keys work as in a terminal.
    System,
}

impl SshMode {
    pub fn is_builtin(&self) -> bool {
        *self == SshMode::Builtin
    }

    pub fn label(self) -> &'static str {
        match self {
            SshMode::Builtin => "built-in",
            SshMode::System => "system",
        }
    }
}

/// SSH jump host for a data source: a local port forward to `host:port` of
/// the database, as seen from the SSH server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshTunnel {
    /// A host name, or (system mode) a `~/.ssh/config` alias.
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    /// Empty in system mode = whatever `~/.ssh/config` says.
    pub user: String,
    /// Private key file (OpenSSH format, no passphrase); empty = ssh-agent
    /// (system mode: `~/.ssh/config` / the agent).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key_path: String,
    /// X9 (3): missing in workspace.toml = `builtin`.
    #[serde(default, skip_serializing_if = "SshMode::is_builtin")]
    pub mode: SshMode,
}

fn default_ssh_port() -> u16 {
    22
}

impl Default for SshTunnel {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 22,
            user: String::new(),
            key_path: String::new(),
            mode: SshMode::Builtin,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataSource {
    pub id: String,
    pub name: String,
    /// `#RRGGBB`; empty = the group's colour.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(default)]
    pub group: Group,
    /// X18: the explorer folder (one level, named by the user) the source
    /// sits in. Missing = the explorer's root (every source before X18).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default)]
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    /// X15 (C1): a server source: the databases the explorer (and MCP
    /// `list_sources`) shows, as the server spells them. Missing = all of
    /// them (every source before X15); never set on a database source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub databases: Option<Vec<String>>,
    /// X18: the schemas the explorer shows (missing = all). A view
    /// preference only: MCP and the Assistant ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schemas: Option<Vec<String>>,
    /// X18: the tables (and views) the explorer shows, as `schema.table`
    /// (missing = all of every shown schema).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tables: Option<Vec<String>>,
    /// X18: "Show: everything": the explorer ignores `databases`,
    /// `schemas` and `tables` for now, keeping them for "selected only".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub show_all: bool,
    #[serde(default)]
    pub ssl: SslMode,
    /// Before X9 the only switch: `true` = refuse writes. Still written (as
    /// `access == read-only`) so an older DBreak reads the file the same way;
    /// [`DataSource::access`] is the setting.
    #[serde(default)]
    pub read_only: bool,
    /// X9: read-only / read-write / full. Missing in workspace.toml (every
    /// source before X9) = migrated on load from `read_only` and the group
    /// ([`DataSource::access`]); always written since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<AccessMode>,
    /// X9: in `full` mode, commit staged grid edits without the statement
    /// preview dialog. Ignored in the other modes and for prod.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_commit_preview: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshTunnel>,
    /// File-based engines (SQLite, DuckDB): the database file, or `:memory:`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// X9 (3) DuckDB: data files (CSV / TSV / Parquet / JSON) that every
    /// session sees as one view each ("Open data file").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data_files: Vec<String>,
    /// Shell command the "Open terminal" button starts first, in the
    /// background (V6), e.g. `cloud-sql-proxy my-project:asia-southeast1:db`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pre_connect: String,
    /// W1a: "Don't ask again for this source" in the confirmation dialog.
    /// Never honoured for prod, and never for UPDATE / DELETE without WHERE.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_confirm: bool,
    /// X6b: where the password lives. Missing in workspace.toml = the
    /// keychain (every source before X6b); new sources start as `ask`.
    #[serde(default, skip_serializing_if = "PasswordMode::is_keychain")]
    pub password_mode: PasswordMode,
    /// X9 (4): what the AI assistant / MCP clients may see of this source
    /// (`[source.ai] privacy = "schema_only"`). Missing = the group default
    /// ([`AiPrivacy::default_for`]).
    #[serde(default, skip_serializing_if = "SourceAi::is_empty")]
    pub ai: SourceAi,
    /// X18: a server source: `schemas` / `tables` per database
    /// (`[source.db_shown.shop]`); a database without an entry shows all.
    /// [`DataSource::child`] turns its entry into the child's own fields.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub db_shown: BTreeMap<String, Shown>,
}

/// X18: the schemas and tables a source (or one database of a server
/// source) shows in the explorer; `None` = all.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schemas: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tables: Option<Vec<String>>,
}

impl Shown {
    pub fn is_all(&self) -> bool {
        self.schemas.is_none() && self.tables.is_none()
    }

    /// Keep the ticked of the `listed` (schema, table) pairs: no list when
    /// every listed one is ticked (a schema or table created later shows
    /// too), else the ticked names in the listing's order.
    pub fn from_ticks<'a>(
        listed: &[(&'a str, &'a str)],
        schema_on: impl Fn(&str) -> bool,
        table_on: impl Fn(&str, &str) -> bool,
    ) -> Self {
        let mut schemas: Vec<&str> = Vec::new();
        for (s, _) in listed {
            if !schemas.contains(s) {
                schemas.push(s);
            }
        }
        let schemas = if schemas.iter().all(|s| schema_on(s)) {
            None
        } else {
            Some(
                schemas
                    .into_iter()
                    .filter(|s| schema_on(s))
                    .map(str::to_owned)
                    .collect(),
            )
        };
        let tables = if listed.iter().all(|(s, t)| table_on(s, t)) {
            None
        } else {
            Some(
                listed
                    .iter()
                    .filter(|(s, t)| table_on(s, t))
                    .map(|(s, t)| qualified_table(s, t))
                    .collect(),
            )
        };
        Self { schemas, tables }
    }
}

/// X18: how `tables` names a table: `schema.table`.
pub fn qualified_table(schema: &str, table: &str) -> String {
    format!("{schema}.{table}")
}

/// X9 (4): per-source AI settings (`[source.ai]` in workspace.toml).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceAi {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privacy: Option<AiPrivacy>,
    /// X17 (P2): whether agents see the source (`see = "on_request"`).
    /// Missing = [`AgentSee::default_for`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub see: Option<AgentSee>,
    /// X17 (P2): the most an agent may do (`act = "propose_dml"`), capped
    /// again by the access mode. Missing = [`AgentAct::default_for`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub act: Option<AgentAct>,
}

impl SourceAi {
    pub fn is_empty(&self) -> bool {
        self.privacy.is_none() && self.see.is_none() && self.act.is_none()
    }
}

/// X17 (P2): whether MCP clients and the Assistant see a data source.
///
/// * `Listed` — in `list_sources` and the `schema://` resources.
/// * `OnRequest` — left out of the lists; a client that names it can use it.
/// * `Hidden` — every tool answers as if it did not exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSee {
    Listed,
    OnRequest,
    Hidden,
}

impl AgentSee {
    pub const ALL: [AgentSee; 3] = [AgentSee::Listed, AgentSee::OnRequest, AgentSee::Hidden];

    pub fn key(self) -> &'static str {
        match self {
            AgentSee::Listed => "listed",
            AgentSee::OnRequest => "on_request",
            AgentSee::Hidden => "hidden",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AgentSee::Listed => "listed",
            AgentSee::OnRequest => "on request",
            AgentSee::Hidden => "hidden",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            AgentSee::Listed => "in list_sources: agents find it by themselves",
            AgentSee::OnRequest => "not listed; usable when you give the agent its name",
            AgentSee::Hidden => {
                "agents get \"no data source\", as if it did not exist; the Assistant, ⌘I and the other AI actions are off for it"
            }
        }
    }

    /// Decision D5: every group is listed (prod too: agents help with its
    /// schema without seeing rows).
    pub fn default_for(_group: Group) -> Self {
        AgentSee::Listed
    }

    /// In `list_sources` and the resource list.
    pub fn listed(self) -> bool {
        self == AgentSee::Listed
    }
}

/// X17 (P2): the most an agent may do on a data source. There is no
/// "write": agents only ever propose, and a click in the app applies
/// (`propose_change`). Ordered: `Read` < `ProposeDml` < `ProposeDdl`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentAct {
    Read,
    ProposeDml,
    ProposeDdl,
}

impl AgentAct {
    pub const ALL: [AgentAct; 3] = [AgentAct::Read, AgentAct::ProposeDml, AgentAct::ProposeDdl];

    pub fn key(self) -> &'static str {
        match self {
            AgentAct::Read => "read",
            AgentAct::ProposeDml => "propose_dml",
            AgentAct::ProposeDdl => "propose_ddl",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AgentAct::Read => "read",
            AgentAct::ProposeDml => "read + propose DML",
            AgentAct::ProposeDdl => "read + propose DML / DDL",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            AgentAct::Read => "schema, queries and EXPLAIN; propose_change is refused",
            AgentAct::ProposeDml => "may propose INSERT / UPDATE / DELETE for you to apply",
            AgentAct::ProposeDdl => "may also propose CREATE / ALTER / DROP for you to apply",
        }
    }

    /// Decision D5: dev (and no group) = propose DML + DDL, staging =
    /// propose DML, prod = read.
    pub fn default_for(group: Group) -> Self {
        match group {
            Group::Prod => AgentAct::Read,
            Group::Staging => AgentAct::ProposeDml,
            Group::Dev | Group::None => AgentAct::ProposeDdl,
        }
    }

    /// The most the access mode lets anyone do, as an agent ceiling.
    pub fn of_access(mode: AccessMode) -> Self {
        match mode {
            AccessMode::ReadOnly => AgentAct::Read,
            AccessMode::ReadWrite => AgentAct::ProposeDml,
            AccessMode::Full => AgentAct::ProposeDdl,
        }
    }

    /// The access mode a proposal is classified under at this ceiling.
    pub fn as_access(self) -> AccessMode {
        match self {
            AgentAct::Read => AccessMode::ReadOnly,
            AgentAct::ProposeDml => AccessMode::ReadWrite,
            AgentAct::ProposeDdl => AccessMode::Full,
        }
    }
}

/// X9 (4): what of a data source reaches an AI model.
///
/// * `SchemaAndSamples` — schema, plus rows from tool calls (`run_query`)
///   and, when "share sample rows" is on, result samples.
/// * `SchemaOnly` — schema only: `run_query` returns columns + row count to
///   the model (the rows show in the app only); no sample rows.
/// * `Nothing` — no schema, no rows: every AI tool on the source refuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiPrivacy {
    SchemaOnly,
    SchemaAndSamples,
    Nothing,
}

impl AiPrivacy {
    pub const ALL: [AiPrivacy; 3] = [
        AiPrivacy::SchemaAndSamples,
        AiPrivacy::SchemaOnly,
        AiPrivacy::Nothing,
    ];

    /// The TOML spelling.
    pub fn key(self) -> &'static str {
        match self {
            AiPrivacy::SchemaOnly => "schema_only",
            AiPrivacy::SchemaAndSamples => "schema_and_samples",
            AiPrivacy::Nothing => "nothing",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AiPrivacy::SchemaOnly => "schema only",
            AiPrivacy::SchemaAndSamples => "schema and samples",
            AiPrivacy::Nothing => "nothing",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            AiPrivacy::SchemaAndSamples => {
                "tables and columns, plus rows the AI reads with run_query (and sample rows when shared)"
            }
            AiPrivacy::SchemaOnly => {
                "tables and columns only: query results reach the model as columns + row count; rows stay in DBreak"
            }
            AiPrivacy::Nothing => "no schema, no rows: AI tools refuse this source",
        }
    }

    /// What a source of `group` gets when it has no setting: prod and
    /// (X17, decision D5) staging keep their rows away from the model.
    pub fn default_for(group: Group) -> Self {
        match group {
            Group::Prod | Group::Staging => AiPrivacy::SchemaOnly,
            Group::Dev | Group::None => AiPrivacy::SchemaAndSamples,
        }
    }

    /// Schema (tables, columns) may be sent.
    pub fn schema(self) -> bool {
        self != AiPrivacy::Nothing
    }

    /// Row values may be sent.
    pub fn rows(self) -> bool {
        self == AiPrivacy::SchemaAndSamples
    }
}

/// X9: what a data source lets DBreak send (`docs/SAFETY.md`).
///
/// * `ReadOnly` — reads only: the session is read-only on the server where
///   the engine has it (PostgreSQL `default_transaction_read_only`, MySQL
///   `SET SESSION TRANSACTION READ ONLY`, SQLite opened read-only) and the
///   app refuses DML, DDL and locking reads before they are sent.
/// * `ReadWrite` — DML runs after a confirmation; DDL (CREATE / ALTER /
///   DROP / TRUNCATE / GRANT …) is refused.
/// * `Full` — everything; destructive statements are confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccessMode {
    ReadOnly,
    ReadWrite,
    Full,
}

impl AccessMode {
    pub const ALL: [AccessMode; 3] = [
        AccessMode::ReadOnly,
        AccessMode::ReadWrite,
        AccessMode::Full,
    ];

    /// "read-only", "read-write", "full" (the TOML spelling too).
    pub fn label(self) -> &'static str {
        match self {
            AccessMode::ReadOnly => "read-only",
            AccessMode::ReadWrite => "read-write",
            AccessMode::Full => "full",
        }
    }

    /// Short badge text: "RO", "RW", "FULL".
    pub fn badge(self) -> &'static str {
        match self {
            AccessMode::ReadOnly => "RO",
            AccessMode::ReadWrite => "RW",
            AccessMode::Full => "FULL",
        }
    }

    /// One line for tooltips and the source editor.
    pub fn help(self) -> &'static str {
        match self {
            AccessMode::ReadOnly => {
                "reads only: the session is read-only on the server and DML / DDL are refused"
            }
            AccessMode::ReadWrite => {
                "DML after a confirmation; DDL (CREATE / ALTER / DROP / TRUNCATE) is refused"
            }
            AccessMode::Full => "everything; destructive statements are confirmed",
        }
    }

    /// Whether a statement of class `c` may run in this mode.
    pub fn allows(self, c: dbreak_core::sql::Class) -> bool {
        use dbreak_core::sql::Effect;
        match self {
            AccessMode::ReadOnly => c.effect == Effect::Read,
            AccessMode::ReadWrite => c.effect <= Effect::Dml,
            AccessMode::Full => true,
        }
    }

    /// Whether a statement of class `c` needs the confirmation dialog in
    /// this mode (it must be allowed first): DML in read-write, destructive
    /// statements in full.
    pub fn confirms(self, c: dbreak_core::sql::Class) -> bool {
        use dbreak_core::sql::Effect;
        match self {
            AccessMode::ReadOnly => false,
            AccessMode::ReadWrite => c.effect == Effect::Dml,
            AccessMode::Full => c.destructive,
        }
    }

    /// The mode a source had before X9: `read_only = true` or the prod
    /// group = read-only, anything else = full (it ran everything).
    pub fn migrated(read_only: bool, group: Group) -> Self {
        if read_only || group == Group::Prod {
            AccessMode::ReadOnly
        } else {
            AccessMode::Full
        }
    }

    /// The mode a new source of `group` starts with: prod is read-only.
    pub fn default_for(group: Group) -> Self {
        if group == Group::Prod {
            AccessMode::ReadOnly
        } else {
            AccessMode::Full
        }
    }
}

/// X6b: how a data source's password is kept. The keychain is only read
/// when connecting (once per source per session) and only written on Save
/// with `Keychain` chosen. X8: `Command` runs a shell command on every
/// connect instead (`crate::secrets::command`); in workspace.toml it is
/// `password_mode = { command = { cmd = "…" } }`.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PasswordMode {
    /// Saved in the OS keychain (X8: or the master-password file).
    #[default]
    Keychain,
    /// Asked for on connect (with "remember for this session").
    Ask,
    /// Kept in memory until DBreak quits; asked for again next start.
    Session,
    /// X8: the first stdout line of this command, run on every connect;
    /// never stored.
    Command { cmd: String },
}

/// X8: the four password choices without the command text (the source
/// editor's segmented control).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PwKind {
    Keychain,
    Ask,
    Session,
    Command,
}

impl PwKind {
    pub const ALL: [PwKind; 4] = [
        PwKind::Keychain,
        PwKind::Ask,
        PwKind::Session,
        PwKind::Command,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PwKind::Keychain => "Save in keychain",
            PwKind::Ask => "Ask each time",
            PwKind::Session => "This session only",
            PwKind::Command => "Command",
        }
    }

    /// The mode for this choice (`cmd` only matters for `Command`).
    pub fn mode(self, cmd: &str) -> PasswordMode {
        match self {
            PwKind::Keychain => PasswordMode::Keychain,
            PwKind::Ask => PasswordMode::Ask,
            PwKind::Session => PasswordMode::Session,
            PwKind::Command => PasswordMode::Command {
                cmd: cmd.trim().to_owned(),
            },
        }
    }
}

impl PasswordMode {
    pub fn is_keychain(&self) -> bool {
        *self == PasswordMode::Keychain
    }

    pub fn kind(&self) -> PwKind {
        match self {
            PasswordMode::Keychain => PwKind::Keychain,
            PasswordMode::Ask => PwKind::Ask,
            PasswordMode::Session => PwKind::Session,
            PasswordMode::Command { .. } => PwKind::Command,
        }
    }

    /// X8: the password command, if this source has one.
    pub fn command(&self) -> Option<&str> {
        match self {
            PasswordMode::Command { cmd } => Some(cmd),
            _ => None,
        }
    }

    pub fn label(&self) -> &'static str {
        self.kind().label()
    }
}

impl Default for DataSource {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            color: String::new(),
            group: Group::None,
            folder: None,
            kind: Kind::Postgres,
            host: "localhost".into(),
            port: 5432,
            user: "postgres".into(),
            database: "postgres".into(),
            databases: None,
            ssl: SslMode::Prefer,
            read_only: false,
            access: None,
            skip_commit_preview: false,
            ssh: None,
            path: String::new(),
            pre_connect: String::new(),
            no_confirm: false,
            password_mode: PasswordMode::Keychain,
            ai: SourceAi::default(),
            data_files: Vec::new(),
            schemas: None,
            tables: None,
            show_all: false,
            db_shown: BTreeMap::new(),
        }
    }
}

impl DataSource {
    /// X9: the access mode (a file from before X9 has none: derived from
    /// `read_only` and the group, see [`AccessMode::migrated`]).
    pub fn access(&self) -> AccessMode {
        self.access
            .unwrap_or_else(|| AccessMode::migrated(self.read_only, self.group))
    }

    /// X9: Submit commits staged grid edits without the statement preview:
    /// only when the owner ticked `skip_commit_preview` on a `full` source
    /// that is not prod (review C2: prod never skips, whatever the file says).
    pub fn skips_commit_preview(&self) -> bool {
        self.skip_commit_preview && self.access() == AccessMode::Full && self.group != Group::Prod
    }

    /// X9 (4): the effective AI privacy (the setting, else the group's).
    pub fn ai_privacy(&self) -> AiPrivacy {
        self.ai
            .privacy
            .unwrap_or_else(|| AiPrivacy::default_for(self.group))
    }

    /// X17 (P2): the privacy the Assistant works with: a source hidden from
    /// agents shares nothing (no schema, no rows, no tools), like `nothing`.
    pub fn agent_privacy(&self) -> AiPrivacy {
        if self.agent_see() == AgentSee::Hidden {
            AiPrivacy::Nothing
        } else {
            self.ai_privacy()
        }
    }

    /// X17 (P5): AI is off for this source: hidden from agents, so the
    /// Assistant, ⌘I, index advice, Ask about this result and the
    /// generator's AI pick send nothing at all while it is the target (not
    /// even the console text), and MCP answers as if it did not exist.
    pub fn ai_off(&self) -> bool {
        self.agent_see() == AgentSee::Hidden
    }

    /// X17 (P2): whether agents see this source (the setting, else the
    /// group's).
    pub fn agent_see(&self) -> AgentSee {
        self.ai
            .see
            .unwrap_or_else(|| AgentSee::default_for(self.group))
    }

    /// X17 (P2): the agent ceiling as set (the setting, else the group's),
    /// before the access mode caps it.
    pub fn agent_act_setting(&self) -> AgentAct {
        self.ai
            .act
            .unwrap_or_else(|| AgentAct::default_for(self.group))
    }

    /// X17 (P2): what an agent may do here: the lower of the agent setting
    /// and the access mode (an agent never gets more than the user).
    pub fn agent_act(&self) -> AgentAct {
        self.agent_act_setting()
            .min(AgentAct::of_access(self.access()))
    }

    /// X9: set the access mode (and the pre-X9 `read_only` flag with it).
    pub fn set_access(&mut self, mode: AccessMode) {
        self.access = Some(mode);
        self.read_only = mode == AccessMode::ReadOnly;
    }

    /// Writes are refused until allowed for a while: the read-only mode
    /// (prod sources start in it).
    pub fn guarded(&self) -> bool {
        self.access() == AccessMode::ReadOnly
    }

    /// `user@host:port/db` (a file name for SQLite), for the status bar and
    /// logs; X12: a server source is `user@host:port`.
    pub fn label(&self) -> String {
        if !self.kind.networked() {
            return file_label(&self.path);
        }
        if self.server_level() {
            return format!("{}@{}:{}", self.user, self.host, self.port);
        }
        format!(
            "{}@{}:{}/{}",
            self.user, self.host, self.port, self.database
        )
    }

    /// Colour as RGB; prod is always red, so it cannot be painted green.
    pub fn rgb(&self) -> [u8; 3] {
        if self.group == Group::Prod {
            return [0xF2, 0x6D, 0x6D];
        }
        if let Some(c) = parse_hex(&self.color) {
            return c;
        }
        match self.group {
            Group::Dev => [0x5F, 0xD4, 0x9A],
            Group::Staging => [0xFF, 0xC8, 0x00],
            _ => [0xA6, 0xE6, 0xD9],
        }
    }

    /// A connection URL without the password (W2b "Copy URL"); SQLite gives
    /// `sqlite://` + the file path. `parse_url` reads the networked ones back.
    pub fn url(&self) -> String {
        match self.kind {
            Kind::Sqlite => format!("sqlite://{}", self.path),
            Kind::Duckdb => format!("duckdb://{}", self.path),
            Kind::Postgres | Kind::Mysql => {
                let scheme = if self.kind == Kind::Mysql {
                    "mysql"
                } else {
                    "postgresql"
                };
                let host = if self.host.contains(':') {
                    format!("[{}]", self.host)
                } else {
                    self.host.clone()
                };
                let user = if self.user.is_empty() {
                    String::new()
                } else {
                    format!("{}@", url_escape(&self.user))
                };
                let mut u = format!(
                    "{scheme}://{user}{host}:{}/{}",
                    self.port,
                    url_escape(&self.database)
                );
                if self.kind == Kind::Postgres {
                    u.push_str(&format!("?sslmode={}", self.ssl.label()));
                }
                u
            }
        }
    }

    /// X12: a PostgreSQL / MySQL source saved without a database is a
    /// **server source**: the explorer lists the server's databases under it.
    pub fn server_level(&self) -> bool {
        self.kind.networked() && self.database.trim().is_empty()
    }

    /// X12: the run-time source of database `db` of this server source:
    /// every setting of the parent (group, access mode, AI privacy,
    /// password mode, SSH …) under the id [`child_id`] and the name
    /// `<name> / <db>`. Never written to workspace.toml.
    pub fn child(&self, db: &str) -> DataSource {
        let mut d = self.clone();
        d.id = child_id(&self.id, db);
        d.name = format!("{} / {db}", self.name);
        d.database = db.to_owned();
        d.databases = None;
        // X18: the database's own schema / table choice.
        let shown = self.db_shown.get(db).cloned().unwrap_or_default();
        d.schemas = shown.schemas;
        d.tables = shown.tables;
        d.db_shown = BTreeMap::new();
        d
    }

    /// X15 (C1): database `db` of this server source is shown (no filter =
    /// every database is).
    pub fn shows_database(&self, db: &str) -> bool {
        self.databases
            .as_ref()
            .is_none_or(|v| v.iter().any(|d| d == db))
    }

    /// X18: the explorer shows schema `schema` of this source.
    pub fn shows_schema(&self, schema: &str) -> bool {
        self.show_all
            || self
                .schemas
                .as_ref()
                .is_none_or(|v| v.iter().any(|s| s == schema))
    }

    /// X18: the explorer shows table (or view) `schema.table`.
    pub fn shows_table(&self, schema: &str, table: &str) -> bool {
        self.show_all
            || (self.shows_schema(schema)
                && self.tables.as_ref().is_none_or(|v| {
                    let q = qualified_table(schema, table);
                    v.contains(&q)
                }))
    }

    /// X18: a schema / table choice is saved (on this source, or a server
    /// source's databases), whether or not "everything" is on.
    pub fn has_shown_filter(&self) -> bool {
        self.schemas.is_some()
            || self.tables.is_some()
            || self.databases.is_some()
            || !self.db_shown.is_empty()
    }

    /// X18: the schema / table choice of this source (`db` = one database
    /// of a server source).
    pub fn shown(&self, db: Option<&str>) -> Shown {
        match db {
            Some(db) => self.db_shown.get(db).cloned().unwrap_or_default(),
            None => Shown {
                schemas: self.schemas.clone(),
                tables: self.tables.clone(),
            },
        }
    }

    /// X18: save the schema / table choice (`db` = of one database).
    pub fn set_shown(&mut self, db: Option<&str>, shown: Shown) {
        match db {
            Some(db) if shown.is_all() => {
                self.db_shown.remove(db);
            }
            Some(db) => {
                self.db_shown.insert(db.to_owned(), shown);
            }
            None => {
                self.schemas = shown.schemas;
                self.tables = shown.tables;
            }
        }
    }

    /// X15 (C1): keep `shown` of the `listed` databases: no filter when
    /// every listed one is shown (a database created later shows too),
    /// else the shown names in the listing's order.
    pub fn set_shown_databases<'a>(
        &mut self,
        listed: impl IntoIterator<Item = &'a str>,
        shown: impl Fn(&str) -> bool,
    ) {
        let listed: Vec<&str> = listed.into_iter().collect();
        self.databases = if listed.iter().all(|d| shown(d)) {
            None
        } else {
            Some(
                listed
                    .into_iter()
                    .filter(|d| shown(d))
                    .map(str::to_owned)
                    .collect(),
            )
        };
    }

    /// The same source under a new id and name (passwords are not copied).
    pub fn duplicate(&self, id: String) -> Self {
        let mut d = self.clone();
        d.id = id;
        d.name = format!("{} copy", self.name);
        d
    }
}

/// X12: the id of database `db` of server source `parent`:
/// `<parent>/<db>` (source ids never contain a `/`).
pub fn child_id(parent: &str, db: &str) -> String {
    format!("{parent}/{db}")
}

/// X12: `(parent id, database)` of a [`child_id`]; `None` for a source's
/// own id.
pub fn split_child_id(id: &str) -> Option<(&str, &str)> {
    id.split_once('/')
        .filter(|(p, d)| !p.is_empty() && !d.is_empty())
}

/// Percent-escape everything outside the URL "unreserved" set.
fn url_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The colours the connection editor offers for a source (saved as the hex
/// text in `workspace.toml`'s `color`; "" = the group's colour). They are
/// data, like the group colours in [`DataSource::rgb`], not theme roles: a
/// source keeps its colour whatever theme is active.
pub const SWATCHES: [&str; 5] = ["#5FD49A", "#6DA8F2", "#C792EA", "#FFC800", "#F5B97A"];

/// `#RRGGBB` → RGB.
pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// A new, unique-enough data source id (time + counter, no randomness needed).
pub fn new_id() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("ds-{t:x}-{}", N.fetch_add(1, Ordering::Relaxed))
}

/// One open console: its file under `queries/`, bound data source and dock uid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleEntry {
    pub uid: u64,
    pub file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

/// `workspace.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorkspaceFile {
    /// Source new consoles bind to.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub active_source: String,
    /// X18: the explorer's folders in their order, empty ones too
    /// (`folders = ["Client A", "side project"]`). The sources' own order
    /// is the order of the `[[source]]` entries; a `folder` named by a
    /// source but missing here is added at the end on load.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    #[serde(default, rename = "source")]
    pub sources: Vec<DataSource>,
    #[serde(default, rename = "console")]
    pub consoles: Vec<ConsoleEntry>,
}

/// Review M4: what to write when `workspace.toml` was changed by another
/// window since this one last read or wrote it. `base` = the file as this
/// window last knew it, `disk` = as it is now, `ours` = what this window
/// would write. Each source (by id) and console (by file) the other window
/// added, changed or removed keeps its change; where both changed the same
/// one, ours wins. The active source and the order are ours.
pub fn merge(base: &WorkspaceFile, disk: &WorkspaceFile, ours: &WorkspaceFile) -> WorkspaceFile {
    if disk == base {
        return ours.clone();
    }
    let mut out = WorkspaceFile {
        active_source: ours.active_source.clone(),
        folders: merge_list(&base.folders, &disk.folders, &ours.folders, |f| f.as_str()),
        sources: merge_list(&base.sources, &disk.sources, &ours.sources, |s| {
            s.id.as_str()
        }),
        consoles: merge_list(&base.consoles, &disk.consoles, &ours.consoles, |c| {
            c.file.as_str()
        }),
    };
    // Both windows number their consoles' dock tabs from the same start.
    let mut used = std::collections::BTreeSet::new();
    let mut next = out.consoles.iter().map(|c| c.uid).max().unwrap_or(0) + 1;
    for c in &mut out.consoles {
        if !used.insert(c.uid) {
            c.uid = next;
            used.insert(next);
            next += 1;
        }
    }
    out
}

fn merge_list<T: Clone + PartialEq>(
    base: &[T],
    disk: &[T],
    ours: &[T],
    key: impl Fn(&T) -> &str,
) -> Vec<T> {
    let find = |list: &[T], k: &str| list.iter().find(|x| key(x) == k).cloned();
    let mut out: Vec<T> = Vec::new();
    for x in ours {
        let k = key(x);
        let untouched = find(base, k).is_some_and(|b| b == *x);
        match find(disk, k) {
            // Changed there only.
            Some(d) if untouched => out.push(d),
            // Removed there, unchanged here.
            None if untouched => {}
            _ => out.push(x.clone()),
        }
    }
    for d in disk {
        let k = key(d);
        // Added there, or changed there after we dropped it.
        if find(ours, k).is_none() && find(base, k).is_none_or(|b| b != *d) {
            out.push(d.clone());
        }
    }
    out
}

/// Reading a configuration file failed.
/// The config crate's error for workspace / semantics / snippet files and
/// connection URLs (review S2). `Msg` is already worded for the user.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}")]
    Toml(#[from] toml::de::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Msg(String),
}

impl From<String> for ConfigError {
    fn from(m: String) -> Self {
        Self::Msg(m)
    }
}

impl From<&str> for ConfigError {
    fn from(m: &str) -> Self {
        Self::Msg(m.to_owned())
    }
}

/// `Result` with [`ConfigError`].
pub type ConfigResult<T> = Result<T, ConfigError>;

impl WorkspaceFile {
    /// The file's text. An error must not become an empty file.
    pub fn to_toml(&self) -> ConfigResult<String> {
        toml::to_string_pretty(self).map_err(|e| e.to_string().into())
    }

    /// Parse `workspace.toml`; X9: sources without `access` get the mode
    /// they had before (migrated once, written back on the next save).
    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        let mut f: Self = toml::from_str(text)?;
        for s in &mut f.sources {
            let mode = s.access();
            s.set_access(mode);
            // X18: a blank folder name is the root.
            if s.folder.as_deref().is_some_and(|n| n.trim().is_empty()) {
                s.folder = None;
            }
        }
        for s in &f.sources {
            if let Some(name) = &s.folder
                && !f.folders.contains(name)
            {
                f.folders.push(name.clone());
            }
        }
        Ok(f)
    }
}

// ------------------------------------------------------------------ paths

/// `~/.config/dbreak`.
pub fn config_root() -> Option<PathBuf> {
    Some(dbreak_core::home::dir()?.join(".config").join("dbreak"))
}

/// S3 (reviews #10, #54): a folder only this user can use, under the config
/// root (`~/.config/dbreak/<sub>`), for files DBreak writes and then runs
/// or hands to another program. Created 0700; an existing one must be a
/// real folder (not a link) owned by the same user as the config root, and
/// is tightened to 0700. Never the shared system temp folder.
pub fn private_dir(sub: &str) -> std::io::Result<PathBuf> {
    let base = config_root().ok_or_else(|| std::io::Error::other("no home folder"))?;
    let dir = base.join(sub);
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(&dir)?;
    let meta = std::fs::symlink_metadata(&dir)?;
    if !meta.is_dir() {
        return Err(std::io::Error::other(format!(
            "{} is not a folder",
            dir.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let owner = std::fs::metadata(&base)?.uid();
        if meta.uid() != owner {
            return Err(std::io::Error::other(format!(
                "{} belongs to another user",
                dir.display()
            )));
        }
        if meta.mode() & 0o777 != 0o700 {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(dir)
}

/// Write `body` to a new file `name` in `dir` (never an existing file or a
/// link someone placed there), owner-only (0700 on Unix: scripts run).
pub fn write_new_private(dir: &Path, name: &str, body: &str) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let path = dir.join(name);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o700);
    }
    o.open(&path)?.write_all(body.as_bytes())?;
    Ok(path)
}

/// Workspace names become directory names: keep them boring.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn workspace_dir(root: &Path, name: &str) -> PathBuf {
    root.join("workspaces").join(name)
}

/// Names of the workspaces on disk, sorted.
pub fn list_workspaces(root: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(root.join("workspaces"))
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| valid_name(n))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// X15 (C2): the recently opened workspaces, most recent first
/// (`~/.config/dbreak/recent-workspaces.json`, shared by every workspace:
/// each workspace's `settings.json` is its own).
pub const RECENT_FILE: &str = "recent-workspaces.json";

/// How many names [`RECENT_FILE`] keeps.
const RECENT_MAX: usize = 20;

#[derive(Serialize, Deserialize, Default)]
struct Recent {
    #[serde(default)]
    recent: Vec<String>,
}

/// X15 (C2): the recent workspace names under config root `root`; missing
/// or unreadable = none.
pub fn load_recent(root: &Path) -> Vec<String> {
    std::fs::read_to_string(root.join(RECENT_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Recent>(&t).ok())
        .map(|r| r.recent.into_iter().filter(|n| valid_name(n)).collect())
        .unwrap_or_default()
}

fn save_recent(root: &Path, recent: Vec<String>) {
    let body = match serde_json::to_string_pretty(&Recent { recent }) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("{RECENT_FILE} not saved: {e}");
            return;
        }
    };
    std::fs::create_dir_all(root).log_warn("create the config dir");
    if let Err(e) = crate::files::write_atomic(&root.join(RECENT_FILE), &body) {
        tracing::warn!("{RECENT_FILE} not saved: {e}");
    }
}

/// X15 review R12: the lock file in a workspace folder: the pids of the
/// DBreak processes that have it open, one per line. A pid whose process
/// is gone is stale and ignored.
pub const LOCK_FILE: &str = ".lock";

/// Held while this process has a workspace open: its pid is in the
/// folder's [`LOCK_FILE`]; dropping it takes the pid out (and the file
/// when no one else is left).
#[derive(Debug)]
pub struct WorkspaceLock {
    dir: PathBuf,
}

impl WorkspaceLock {
    /// Put this process in `dir`'s lock file (dead pids are dropped).
    pub fn take(dir: &Path) -> WorkspaceLock {
        let _turn = lock_turn(dir);
        let me = std::process::id();
        let mut pids: Vec<u32> = lock_pids(dir)
            .into_iter()
            .filter(|p| *p != me && pid_alive(*p))
            .collect();
        pids.push(me);
        write_lock(dir, &pids);
        WorkspaceLock {
            dir: dir.to_owned(),
        }
    }

    /// The workspace folder moved (renamed by this process).
    pub fn moved_to(&mut self, dir: &Path) {
        self.dir = dir.to_owned();
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for WorkspaceLock {
    fn drop(&mut self) {
        let _turn = lock_turn(&self.dir);
        let me = std::process::id();
        let pids: Vec<u32> = lock_pids(&self.dir)
            .into_iter()
            .filter(|p| *p != me && pid_alive(*p))
            .collect();
        if pids.is_empty() {
            std::fs::remove_file(self.dir.join(LOCK_FILE)).ok();
        } else {
            write_lock(&self.dir, &pids);
        }
    }
}

/// Held while the lock file is read and written again, so two windows
/// opening or closing at once do not lose each other's pid: an advisory
/// lock on the folder itself (Unix; elsewhere a folder cannot be opened and
/// the write is best effort). The OS drops it with the file.
fn lock_turn(dir: &Path) -> Option<std::fs::File> {
    let f = std::fs::File::open(dir).ok()?;
    f.lock().log_debug("lock the workspace folder");
    Some(f)
}

fn lock_pids(dir: &Path) -> Vec<u32> {
    std::fs::read_to_string(dir.join(LOCK_FILE))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

fn write_lock(dir: &Path, pids: &[u32]) {
    let body: String = pids.iter().map(|p| format!("{p}\n")).collect();
    if let Err(e) = crate::files::write_atomic(&dir.join(LOCK_FILE), &body) {
        tracing::warn!("workspace lock not written: {e}");
    }
}

/// The other live processes holding workspace folder `dir` open.
pub fn lock_holders(dir: &Path) -> Vec<u32> {
    let me = std::process::id();
    lock_pids(dir)
        .into_iter()
        .filter(|p| *p != me && pid_alive(*p))
        .collect()
}

/// Whether process `pid` runs (asked of the OS tools, no unsafe code):
/// `kill -0` on Unix (a process of another user counts as alive),
/// `tasklist` on Windows. When the tool cannot be run, alive (refusing a
/// rename is the safe side).
pub fn pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(windows)]
    {
        let mut c = std::process::Command::new("tasklist");
        match dbreak_core::process::no_window(&mut c)
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
        {
            Ok(o) => String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\"")),
            Err(_) => true,
        }
    }
    #[cfg(not(windows))]
    {
        let kill = if Path::new("/bin/kill").exists() {
            "/bin/kill"
        } else {
            "kill"
        };
        match std::process::Command::new(kill)
            .args(["-0", &pid.to_string()])
            // The message below is read in English.
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null())
            .output()
        {
            Ok(o) => {
                o.status.success()
                    || String::from_utf8_lossy(&o.stderr)
                        .to_ascii_lowercase()
                        .contains("not permitted")
            }
            Err(_) => true,
        }
    }
}

/// X15 (C2): `name` was opened: first in the recent list.
pub fn touch_recent(root: &Path, name: &str) {
    let mut v = load_recent(root);
    v.retain(|n| n != name);
    v.insert(0, name.to_owned());
    v.truncate(RECENT_MAX);
    save_recent(root, v);
}

/// The workspace a plain start (no `--workspace`) opens: the most recently
/// opened one that is still on disk, else [`DEFAULT_WORKSPACE`].
pub fn last_workspace(root: &Path) -> String {
    load_recent(root)
        .into_iter()
        .find(|n| workspace_dir(root, n).is_dir())
        .unwrap_or_else(|| DEFAULT_WORKSPACE.to_owned())
}

/// X15 (C2): `names` with the recent ones first (most recent first), the
/// rest in their own (sorted) order.
pub fn by_recent(names: &[String], recent: &[String]) -> Vec<String> {
    let mut out: Vec<String> = recent
        .iter()
        .filter(|r| names.contains(r))
        .cloned()
        .collect();
    out.extend(names.iter().filter(|n| !recent.contains(n)).cloned());
    out
}

/// X15 (C2): why `name` cannot be a new workspace under `root` (`None` =
/// it can): the naming rule, or a workspace of that name exists.
pub fn new_name_problem(root: &Path, name: &str) -> Option<String> {
    if !valid_name(name) {
        return Some("letters, digits, - and _ only (at most 64)".into());
    }
    if workspace_dir(root, name).exists() {
        return Some(format!("a workspace named {name} exists"));
    }
    None
}

/// X15 (C2): make workspace `name` (its `queries/` directory) under `root`.
pub fn create_workspace(root: &Path, name: &str) -> ConfigResult<PathBuf> {
    if let Some(e) = new_name_problem(root, name) {
        return Err(e.into());
    }
    let dir = workspace_dir(root, name);
    std::fs::create_dir_all(dir.join("queries"))?;
    Ok(dir)
}

/// X15 (C2): rename workspace `from` to `to` under `root` (its directory,
/// and its place in the recent list). `default` keeps its name (a plain
/// start opens it).
pub fn rename_workspace(root: &Path, from: &str, to: &str) -> ConfigResult<PathBuf> {
    if from == DEFAULT_WORKSPACE {
        return Err("the default workspace keeps its name".into());
    }
    if from == to {
        return Err("that is its name already".into());
    }
    if let Some(e) = new_name_problem(root, to) {
        return Err(e.into());
    }
    let old = workspace_dir(root, from);
    if !old.is_dir() {
        return Err(format!("no workspace named {from}").into());
    }
    // X15 review R12: another window has it open (its files would be
    // written to the old folder again).
    if let Some(pid) = lock_holders(&old).first() {
        return Err(format!(
            "workspace {from} is open in another DBreak window (process {pid}); close it first"
        )
        .into());
    }
    // Claim the new name first: `create_dir` fails when anything has it
    // (a rename over an empty folder would succeed silently).
    let new = workspace_dir(root, to);
    if let Err(e) = std::fs::create_dir(&new) {
        return Err(match e.kind() {
            std::io::ErrorKind::AlreadyExists => format!("a workspace named {to} exists").into(),
            _ => e.into(),
        });
    }
    // Windows does not rename a folder over an existing (empty) one.
    #[cfg(windows)]
    std::fs::remove_dir(&new)?;
    if let Err(e) = std::fs::rename(&old, &new) {
        std::fs::remove_dir(&new).ok();
        return Err(e.into());
    }
    let recent: Vec<String> = load_recent(root)
        .into_iter()
        .map(|n| if n == from { to.to_owned() } else { n })
        .collect();
    save_recent(root, recent);
    Ok(new)
}

/// Move the pre-V3 `layout.json` / `settings.json` from the config root into
/// `workspaces/default/` (once; an existing file in the workspace wins).
pub fn migrate_legacy(root: &Path) {
    let dir = workspace_dir(root, DEFAULT_WORKSPACE);
    for f in ["layout.json", "settings.json"] {
        let old = root.join(f);
        let new = dir.join(f);
        if old.is_file() && !new.exists() {
            std::fs::create_dir_all(&dir).log_warn("create the default workspace dir");
            if let Err(e) = std::fs::rename(&old, &new) {
                tracing::warn!("could not move {f} into the default workspace: {e}");
            }
        }
    }
}

/// `shop.sqlite` / `:memory:` — the last part of a database file path.
pub fn file_label(path: &str) -> String {
    let p = path.trim();
    if p.is_empty() || p == ":memory:" {
        return ":memory:".into();
    }
    Path::new(p)
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_owned())
}

/// A console name that is safe as a file stem: letters, digits, `-`, `_`, `.`.
pub fn file_stem(name: &str) -> String {
    let s: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let s = s.trim_matches('.').to_owned();
    if s.is_empty() { "console".into() } else { s }
}

// ------------------------------------------------------------ URL paste

/// What a `postgres://` URL fills in. The password is returned apart, so the
/// caller can hand it straight to the keychain.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ParsedUrl {
    /// `mysql://` / `mariadb://` name the engine; `None` = PostgreSQL.
    pub kind: Option<Kind>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub password: Option<String>,
    pub database: Option<String>,
    pub ssl: Option<SslMode>,
}

// Never print the passwords (logs, panics, debug output).
impl std::fmt::Debug for ParsedUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedUrl")
            .field("kind", &self.kind)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &self.password.is_some())
            .field("database", &self.database)
            .field("ssl", &self.ssl)
            .finish()
    }
}

impl std::fmt::Debug for PgEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgEnv")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &!self.password.is_empty())
            .field("database", &self.database)
            .field("ssl", &self.ssl)
            .finish()
    }
}

impl std::fmt::Debug for EnvSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvSource")
            .field("ds", &self.ds)
            .field("password", &!self.password.is_empty())
            .finish()
    }
}

/// Parse `postgres[ql]://[user[:password]@][host][:port][/db][?sslmode=…]`,
/// or the same shape with `mysql://` / `mariadb://` (`?ssl-mode=…`).
/// Percent-escapes are decoded; IPv6 hosts go in brackets.
pub fn parse_url(url: &str) -> ConfigResult<ParsedUrl> {
    let url = url.trim();
    let (kind, rest) = if let Some(r) = url
        .strip_prefix("postgresql://")
        .or_else(|| url.strip_prefix("postgres://"))
    {
        (None, r)
    } else if let Some(r) = url
        .strip_prefix("mysql://")
        .or_else(|| url.strip_prefix("mariadb://"))
    {
        (Some(Kind::Mysql), r)
    } else {
        return Err("expected postgres://, mysql:// or mariadb://".into());
    };
    let (main, query) = match rest.split_once('?') {
        Some((m, q)) => (m, Some(q)),
        None => (rest, None),
    };
    let (authority, path) = match main.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (main, None),
    };
    let mut out = ParsedUrl {
        kind,
        ..Default::default()
    };
    // The password may contain '@' only when escaped; split at the last one.
    let hostport = match authority.rsplit_once('@') {
        Some((userinfo, hp)) => {
            let (u, p) = match userinfo.split_once(':') {
                Some((u, p)) => (u, Some(p)),
                None => (userinfo, None),
            };
            if !u.is_empty() {
                out.user = Some(decode(u)?);
            }
            if let Some(p) = p {
                out.password = Some(decode(p)?);
            }
            hp
        }
        None => authority,
    };
    let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
        let (h, after) = v6.split_once(']').ok_or("unclosed [ in host")?;
        (h, after.strip_prefix(':'))
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (hostport, None),
        }
    };
    if !host.is_empty() {
        out.host = Some(decode(host)?);
    }
    if let Some(p) = port.filter(|p| !p.is_empty()) {
        // Not the text itself: with an unescaped `/` in the password this is
        // the password.
        out.port = Some(p.parse().map_err(
            |_| "bad port (a `/`, `?` or `@` in the password must be written %2F, %3F, %40)",
        )?);
    }
    if let Some(db) = path.filter(|p| !p.is_empty()) {
        out.database = Some(decode(db)?);
    }
    for pair in query.unwrap_or("").split('&').filter(|s| !s.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let v = decode(v)?;
        // MySQL's spelling: DISABLED / PREFERRED / REQUIRED / VERIFY_CA / VERIFY_IDENTITY.
        let mysql_ssl = |v: &str| match v.to_ascii_uppercase().as_str() {
            "DISABLED" => SslMode::parse("disable"),
            "PREFERRED" => SslMode::parse("prefer"),
            "REQUIRED" => SslMode::parse("require"),
            "VERIFY_CA" | "VERIFY_IDENTITY" => SslMode::parse("verify-full"),
            _ => None,
        };
        // Review #20: JDBC keys are camelCase (`sslMode=VERIFY_IDENTITY`,
        // `useSSL` / `requireSSL` / `verifyServerCertificate`).
        let truthy = v.eq_ignore_ascii_case("true");
        match k.to_ascii_lowercase().as_str() {
            "sslmode" => {
                out.ssl = Some(
                    SslMode::parse(&v)
                        .or_else(|| mysql_ssl(&v))
                        .ok_or(format!("unknown sslmode {v:?}"))?,
                );
            }
            "ssl-mode" | "ssl_mode" => {
                out.ssl = Some(mysql_ssl(&v).ok_or(format!("unknown ssl-mode {v:?}"))?);
            }
            "verifyservercertificate" if truthy => out.ssl = SslMode::parse("verify-full"),
            "requiressl" if truthy && out.ssl != SslMode::parse("verify-full") => {
                out.ssl = SslMode::parse("require");
            }
            "usessl" if out.ssl.is_none() || !truthy => {
                out.ssl = SslMode::parse(if truthy { "prefer" } else { "disable" });
            }
            "host" if out.host.is_none() => out.host = Some(v),
            "port" if out.port.is_none() => {
                out.port = Some(v.parse().map_err(|_| format!("bad port {v:?}"))?)
            }
            "user" if out.user.is_none() => out.user = Some(v),
            "password" if out.password.is_none() => out.password = Some(v),
            "dbname" if out.database.is_none() => out.database = Some(v),
            _ => {}
        }
    }
    Ok(out)
}

fn decode(s: &str) -> ConfigResult<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3).ok_or("truncated %-escape")?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| "bad %-escape (write a `%` as %25)")?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "escape is not UTF-8".into())
}

// ------------------------------------------------------- environment sources

/// libpq-style `PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD`, `PGDATABASE`,
/// `PGSSLMODE` (missing or empty = libpq's defaults; an unknown mode =
/// verify-full, never weaker). The driver's
/// `ConnectionInfo::from_env` and [`env_sources`] both read this.
#[derive(Clone, PartialEq, Eq)]
pub struct PgEnv {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: String,
    pub ssl: SslMode,
}

impl PgEnv {
    /// From the process environment.
    pub fn read() -> Self {
        Self::from_vars(&|k| std::env::var(k).ok())
    }

    /// From `get` (a variable name → its value).
    pub fn from_vars(get: &dyn Fn(&str) -> Option<String>) -> Self {
        let var = |k: &str| get(k).filter(|v| !v.is_empty());
        let d = DataSource::default();
        Self {
            host: var("PGHOST").unwrap_or(d.host),
            port: var("PGPORT").and_then(|p| p.parse().ok()).unwrap_or(d.port),
            user: var("PGUSER").unwrap_or(d.user),
            password: var("PGPASSWORD").unwrap_or_default(),
            database: var("PGDATABASE").unwrap_or(d.database),
            ssl: match var("PGSSLMODE") {
                None => d.ssl,
                Some(m) => SslMode::parse(&m).unwrap_or_else(|| {
                    // Review #19: libpq refuses an unknown mode; never fall
                    // back to a weaker one.
                    tracing::warn!("PGSSLMODE {m:?} is not a known mode; using verify-full");
                    SslMode::VerifyFull
                }),
            },
        }
    }
}

/// An unsaved source from the environment with its password (kept in
/// memory only, never written to a store).
#[derive(Clone)]
pub struct EnvSource {
    pub ds: DataSource,
    pub password: String,
}

/// The sources the environment adds, in this order (review S11: the app and
/// `dbreak --mcp` both use this):
/// - id `env`: PostgreSQL from `PG*` when `PGHOST` is set (named after the
///   database);
/// - id `env-sqlite`: `DBREAK_SQLITE=<file|:memory:>`;
/// - id `env-mysql`: `DBREAK_MYSQL=mysql://user:pass@host:port/db` (a URL
///   that does not parse is skipped with a warning).
pub fn env_sources() -> Vec<EnvSource> {
    env_sources_from(&|k| std::env::var(k).ok(), &crate::env::var)
}

/// [`env_sources`] over `os` (plain names such as `PGHOST`) and `dbreak`
/// (`DBREAK_*` names without the prefix, as [`crate::env::var`] takes them).
pub fn env_sources_from(
    os: &dyn Fn(&str) -> Option<String>,
    dbreak: &dyn Fn(&str) -> Option<String>,
) -> Vec<EnvSource> {
    let mut out = Vec::new();
    if os("PGHOST").is_some() {
        let pg = PgEnv::from_vars(os);
        out.push(EnvSource {
            ds: DataSource {
                id: "env".into(),
                name: pg.database.clone(),
                host: pg.host,
                port: pg.port,
                user: pg.user,
                database: pg.database,
                ssl: pg.ssl,
                ..Default::default()
            },
            password: pg.password,
        });
    }
    if let Some(path) = dbreak("SQLITE").filter(|p| !p.is_empty()) {
        out.push(EnvSource {
            ds: DataSource {
                id: "env-sqlite".into(),
                name: file_label(&path),
                kind: Kind::Sqlite,
                path,
                port: 0,
                ..Default::default()
            },
            password: String::new(),
        });
    }
    if let Some(url) = dbreak("MYSQL").filter(|u| !u.is_empty()) {
        match parse_url(&url) {
            Ok(u) => {
                let database = u.database.unwrap_or_default();
                out.push(EnvSource {
                    ds: DataSource {
                        id: "env-mysql".into(),
                        name: if database.is_empty() {
                            "mysql".into()
                        } else {
                            database.clone()
                        },
                        kind: Kind::Mysql,
                        host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
                        port: u.port.unwrap_or(3306),
                        user: u.user.unwrap_or_else(|| "root".into()),
                        database,
                        ssl: u.ssl.unwrap_or_default(),
                        ..Default::default()
                    },
                    password: u.password.unwrap_or_default(),
                });
            }
            // Review #20: the parse error can quote part of the URL (the
            // password, when the `@` is missing): never logged.
            Err(_) => tracing::warn!(
                "DBREAK_MYSQL ignored: not a valid mysql://user:password@host:port/db URL"
            ),
        }
    }
    out
}

// --------------------------------------------------------------- snippets

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub abbr: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SnippetsFile {
    #[serde(default, rename = "snippet")]
    pub snippets: Vec<Snippet>,
}

pub fn default_snippets() -> Vec<Snippet> {
    let s = |abbr: &str, text: &str, description: &str| Snippet {
        abbr: abbr.into(),
        text: text.into(),
        description: description.into(),
    };
    vec![
        s("sel", "select * from ${1:table}$0", "select all columns"),
        s("cnt", "select count(*) from ${1:table}$0", "count rows"),
        s(
            "selw",
            "select * from ${1:table} where ${2:condition}$0",
            "select with a condition",
        ),
        s(
            "ins",
            "insert into ${1:table} (${2:columns}) values (${3:values})$0",
            "insert a row",
        ),
        s(
            "upd",
            "update ${1:table} set ${2:column} = ${3:value} where ${4:condition}$0",
            "update rows",
        ),
        s(
            "jo",
            "join ${1:table} ${2:t} on ${2:t}.${3:id} = $0",
            "join (alias typed once, used twice)",
        ),
        s("lim", "limit 100", "limit"),
        s(
            "exa",
            "explain (analyze, buffers) ",
            "explain analyze (runs it!)",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    /// X18: a workspace.toml from before folders loads with every source at
    /// the root in file order and is written back without the new keys;
    /// folders and a source's folder survive a round trip, and a folder
    /// named only by a source is added to the list.
    #[test]
    fn folders_are_optional_and_round_trip() {
        let old = r#"
active_source = "b"

[[source]]
id = "b"
name = "second"
host = "h"
port = 5432
user = "u"
database = "d"

[[source]]
id = "a"
name = "first"
host = "h"
port = 5432
user = "u"
database = "d"
"#;
        let f = WorkspaceFile::from_toml(old).unwrap();
        let ids: Vec<&str> = f.sources.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["b", "a"]);
        assert!(f.folders.is_empty());
        assert!(f.sources.iter().all(|s| s.folder.is_none()));
        let text = f.to_toml().unwrap();
        assert!(!text.contains("folder"), "{text}");
        let mut g = f.clone();
        g.folders = vec!["Client A".into(), "empty".into()];
        g.sources[1].folder = Some("Client A".into());
        let text = g.to_toml().unwrap();
        assert!(text.contains("folders = ["), "{text}");
        assert!(text.contains("folder = \"Client A\""), "{text}");
        assert_eq!(WorkspaceFile::from_toml(&text).unwrap(), g);
        // Hand-written: a folder only a source names; a blank one = root.
        let mut h = g.clone();
        h.folders.clear();
        let hand = h.to_toml().unwrap().replacen(
            "name = \"second\"",
            "name = \"second\"\nfolder = \" \"",
            1,
        );
        let back = WorkspaceFile::from_toml(&hand).unwrap();
        assert_eq!(back.folders, ["Client A"]);
        assert_eq!(back.sources[0].folder, None);
    }

    /// X18: what a source shows of its schemas and tables; missing keys =
    /// everything (old files unchanged), "everything" keeps the choice, a
    /// server source's per-database choice becomes its child's own.
    #[test]
    fn shown_schemas_and_tables() {
        let mut ds = DataSource {
            id: "pg".into(),
            ..Default::default()
        };
        assert!(ds.shows_schema("public") && ds.shows_table("public", "menu"));
        assert!(!ds.to_toml_probe().contains("schemas"));
        let listed = [("public", "menu"), ("public", "orders"), ("audit", "log")];
        let shown = Shown::from_ticks(&listed, |s| s == "public", |_, t| t != "orders");
        assert_eq!(shown.schemas, Some(vec!["public".to_owned()]));
        assert_eq!(
            shown.tables,
            Some(vec!["public.menu".to_owned(), "audit.log".to_owned()])
        );
        assert!(Shown::from_ticks(&listed, |_| true, |_, _| true).is_all());
        ds.set_shown(None, shown);
        assert!(ds.shows_table("public", "menu"));
        assert!(!ds.shows_table("public", "orders"));
        assert!(!ds.shows_table("audit", "log"), "its schema is hidden");
        assert!(!ds.shows_schema("audit"));
        // "Everything": all shows, the choice stays.
        ds.show_all = true;
        assert!(ds.shows_table("audit", "log"));
        assert!(ds.tables.is_some());
        let text = ds.to_toml_probe();
        assert!(text.contains("show_all = true"), "{text}");
        assert!(text.contains("\"audit.log\""), "{text}");
        // A server source: one database's choice.
        let mut srv = DataSource {
            id: "srv".into(),
            database: String::new(),
            ..Default::default()
        };
        srv.set_shown(
            Some("shop"),
            Shown {
                schemas: Some(vec!["public".into()]),
                tables: None,
            },
        );
        let text = srv.to_toml_probe();
        assert!(text.contains("[source.db_shown.shop]"), "{text}");
        let back = WorkspaceFile::from_toml(&text).unwrap();
        assert_eq!(back.sources[0].db_shown, srv.db_shown);
        let shop = srv.child("shop");
        assert_eq!(shop.schemas, Some(vec!["public".to_owned()]));
        assert!(shop.db_shown.is_empty());
        assert!(srv.child("other").schemas.is_none());
        // Setting "all" for a database drops its entry.
        srv.set_shown(Some("shop"), Shown::default());
        assert!(srv.db_shown.is_empty());
    }

    impl DataSource {
        /// The source as one `[[source]]` entry of a workspace.toml.
        fn to_toml_probe(&self) -> String {
            WorkspaceFile {
                sources: vec![self.clone()],
                ..Default::default()
            }
            .to_toml()
            .unwrap()
        }
    }

    #[test]
    fn url_errors_and_debug_output_never_show_the_password() {
        for url in [
            "postgres://me:hun/ter2@db:5432/app",
            "postgres://me:hun%zzter2@db/app",
            "postgres://me:hun?ter2@db/app",
        ] {
            let e = parse_url(url).unwrap_err().to_string();
            assert!(!e.contains("hun") && !e.contains("zz"), "{e}");
        }
        let ok = parse_url("postgres://me:hunter2@db:5432/app").unwrap();
        assert!(!format!("{ok:?}").contains("hunter2"));
        let env = PgEnv::from_vars(&|k| (k == "PGPASSWORD").then(|| "hunter2".to_owned()));
        assert_eq!(env.password, "hunter2");
        assert!(!format!("{env:?}").contains("hunter2"));
        let src = EnvSource {
            ds: DataSource::default(),
            password: "hunter2".into(),
        };
        assert!(!format!("{src:?}").contains("hunter2"));
    }

    /// Review #19: an unknown PGSSLMODE never weakens TLS.
    #[test]
    fn an_unknown_pgsslmode_is_verify_full() {
        let pg =
            |mode: String| PgEnv::from_vars(&move |k| (k == "PGSSLMODE").then(|| mode.clone())).ssl;
        assert_eq!(pg("verify_full".into()), SslMode::VerifyFull);
        assert_eq!(pg("requre".into()), SslMode::VerifyFull);
        assert_eq!(pg("disable".into()), SslMode::Disable);
        assert_eq!(pg(String::new()), DataSource::default().ssl);
    }

    #[test]
    fn env_sources_pg_sqlite_mysql_in_order() {
        let os = vars(&[
            ("PGHOST", "127.0.0.1"),
            ("PGPORT", "55439"),
            ("PGUSER", "breakfast"),
            ("PGPASSWORD", "pw"),
            ("PGDATABASE", "breakfast"),
            ("PGSSLMODE", "disable"),
        ]);
        let db = vars(&[
            ("SQLITE", "demo/shop.sqlite"),
            ("MYSQL", "mysql://me:secret@db.local:33069/cafe"),
        ]);
        let got = env_sources_from(&os, &db);
        let ids: Vec<&str> = got.iter().map(|s| s.ds.id.as_str()).collect();
        assert_eq!(ids, ["env", "env-sqlite", "env-mysql"]);
        let pg = &got[0];
        assert_eq!(pg.ds.name, "breakfast");
        assert_eq!((pg.ds.host.as_str(), pg.ds.port), ("127.0.0.1", 55439));
        assert_eq!(pg.ds.user, "breakfast");
        assert_eq!(pg.ds.ssl, SslMode::Disable);
        assert_eq!(pg.password, "pw");
        assert_eq!(pg.ds.kind, Kind::Postgres);
        let lite = &got[1];
        assert_eq!(lite.ds.kind, Kind::Sqlite);
        assert_eq!(lite.ds.path, "demo/shop.sqlite");
        assert_eq!(lite.ds.port, 0);
        assert_eq!(lite.ds.name, file_label("demo/shop.sqlite"));
        let my = &got[2];
        assert_eq!(my.ds.kind, Kind::Mysql);
        assert_eq!(my.ds.name, "cafe");
        assert_eq!((my.ds.host.as_str(), my.ds.port), ("db.local", 33069));
        assert_eq!(
            (my.ds.user.as_str(), my.password.as_str()),
            ("me", "secret")
        );
        // Environment sources are never prod, read-only or guarded.
        for s in &got {
            assert_eq!(s.ds.group, Group::None);
            assert!(!s.ds.read_only);
        }
    }

    #[test]
    fn env_sources_defaults_and_skips() {
        // PGHOST present but empty still adds the source, with libpq defaults.
        let got = env_sources_from(&vars(&[("PGHOST", "")]), &vars(&[("SQLITE", "")]));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].ds.host, "localhost");
        assert_eq!(
            (got[0].ds.port, got[0].ds.name.as_str()),
            (5432, "postgres")
        );
        assert_eq!(got[0].ds.user, "postgres");
        assert!(got[0].password.is_empty());
        // MySQL URL without user / host / port / database.
        let my = env_sources_from(&vars(&[]), &vars(&[("MYSQL", "mysql://")]));
        assert_eq!(my.len(), 1);
        assert_eq!(my[0].ds.name, "mysql");
        assert_eq!((my[0].ds.host.as_str(), my[0].ds.port), ("127.0.0.1", 3306));
        assert_eq!(my[0].ds.user, "root");
        // A URL that does not parse adds nothing.
        assert!(env_sources_from(&vars(&[]), &vars(&[("MYSQL", "ftp://x")])).is_empty());
        assert!(env_sources_from(&vars(&[]), &vars(&[])).is_empty());
    }

    #[test]
    fn swatches_are_hex_colours_and_win_over_the_group() {
        for hex in SWATCHES {
            let rgb = parse_hex(hex).unwrap();
            let ds = DataSource {
                color: hex.to_owned(),
                ..Default::default()
            };
            assert_eq!(ds.rgb(), rgb, "{hex}");
        }
    }

    #[test]
    fn url_full() {
        let u = parse_url("postgres://alice:s%40cret@db.example.com:6543/shop?sslmode=require")
            .unwrap();
        assert_eq!(u.user.as_deref(), Some("alice"));
        assert_eq!(u.password.as_deref(), Some("s@cret"));
        assert_eq!(u.host.as_deref(), Some("db.example.com"));
        assert_eq!(u.port, Some(6543));
        assert_eq!(u.database.as_deref(), Some("shop"));
        assert_eq!(u.ssl, Some(SslMode::Require));
    }

    #[test]
    fn url_minimal_and_postgresql_scheme() {
        let u = parse_url("postgresql://localhost").unwrap();
        assert_eq!(u.host.as_deref(), Some("localhost"));
        assert_eq!(u.port, None);
        assert_eq!(u.user, None);
        assert_eq!(u.database, None);
        let u = parse_url("postgres://bob@h/db").unwrap();
        assert_eq!(u.user.as_deref(), Some("bob"));
        assert_eq!(u.password, None);
        assert_eq!(u.database.as_deref(), Some("db"));
    }

    #[test]
    fn url_ipv6_and_query_params() {
        let u = parse_url("postgres://[::1]:5433/x?sslmode=verify-ca&application_name=a").unwrap();
        assert_eq!(u.host.as_deref(), Some("::1"));
        assert_eq!(u.port, Some(5433));
        assert_eq!(u.ssl, Some(SslMode::VerifyFull));
        let u = parse_url("postgres:///db?host=sock&user=u&password=p&sslmode=disable").unwrap();
        assert_eq!(u.host.as_deref(), Some("sock"));
        assert_eq!(u.user.as_deref(), Some("u"));
        assert_eq!(u.password.as_deref(), Some("p"));
        assert_eq!(u.ssl, Some(SslMode::Disable));
    }

    #[test]
    fn jdbc_mysql_ssl_keys() {
        let ssl = |q: &str| parse_url(&format!("mysql://h:3306/db?{q}")).unwrap().ssl;
        assert_eq!(ssl("sslMode=VERIFY_IDENTITY"), Some(SslMode::VerifyFull));
        assert_eq!(ssl("sslMode=REQUIRED"), Some(SslMode::Require));
        assert_eq!(ssl("useSSL=true&requireSSL=true"), Some(SslMode::Require));
        assert_eq!(
            ssl("useSSL=true&requireSSL=true&verifyServerCertificate=true"),
            Some(SslMode::VerifyFull)
        );
        assert_eq!(ssl("useSSL=false"), Some(SslMode::Disable));
        assert_eq!(ssl("sslmode=require"), Some(SslMode::Require));
    }

    #[test]
    fn url_errors() {
        assert!(parse_url("oracle://x").is_err());
        let m = parse_url("mysql://breakfast:pw@127.0.0.1:33069/shop?ssl-mode=REQUIRED").unwrap();
        assert_eq!(m.kind, Some(Kind::Mysql));
        assert_eq!(m.port, Some(33069));
        assert_eq!(m.database.as_deref(), Some("shop"));
        assert_eq!(m.ssl, Some(SslMode::Require));
        assert_eq!(parse_url("mariadb://h").unwrap().kind, Some(Kind::Mysql));
        assert_eq!(parse_url("postgres://h").unwrap().kind, None);
        assert!(parse_url("postgres://h:notaport/db").is_err());
        assert!(parse_url("postgres://h/db?sslmode=maybe").is_err());
        assert!(parse_url("postgres://u:%zz@h").is_err());
    }

    #[test]
    fn workspace_toml_round_trip() {
        let ws = WorkspaceFile {
            active_source: "ds-1".into(),
            folders: Vec::new(),
            sources: vec![
                DataSource {
                    id: "ds-1".into(),
                    name: "local".into(),
                    group: Group::Dev,
                    host: "127.0.0.1".into(),
                    port: 55439,
                    user: "breakfast".into(),
                    database: "breakfast".into(),
                    access: Some(AccessMode::Full),
                    ..Default::default()
                },
                DataSource {
                    id: "ds-2".into(),
                    name: "shop prod".into(),
                    color: "#123456".into(),
                    group: Group::Prod,
                    read_only: true,
                    access: Some(AccessMode::ReadOnly),
                    ssl: SslMode::VerifyFull,
                    ssh: Some(SshTunnel {
                        host: "bastion".into(),
                        port: 2222,
                        user: "ops".into(),
                        key_path: "~/.ssh/id_ed25519".into(),
                        mode: SshMode::System,
                    }),
                    pre_connect: "cloud-sql-proxy shop:asia-southeast1:db --port 5433".into(),
                    ..Default::default()
                },
            ],
            consoles: vec![
                ConsoleEntry {
                    uid: 1,
                    file: "console.sql".into(),
                    source: "ds-1".into(),
                },
                ConsoleEntry {
                    uid: 104,
                    file: "report.sql".into(),
                    source: String::new(),
                },
            ],
        };
        let text = ws.to_toml().unwrap();
        assert!(!text.contains("password"));
        assert!(text.contains("group = \"prod\""));
        assert!(text.contains("ssl = \"verify-full\""));
        let back = WorkspaceFile::from_toml(&text).unwrap();
        assert_eq!(back, ws);
    }

    #[test]
    fn workspace_toml_defaults() {
        let ws = WorkspaceFile::from_toml(
            "[[source]]\nid = \"a\"\nname = \"a\"\nhost = \"h\"\nport = 1\nuser = \"u\"\ndatabase = \"d\"\n",
        )
        .unwrap();
        let s = &ws.sources[0];
        assert_eq!(s.group, Group::None);
        assert_eq!(s.ssl, SslMode::Prefer);
        assert!(!s.read_only && s.ssh.is_none() && !s.guarded());
        assert!(WorkspaceFile::from_toml("").unwrap().sources.is_empty());
        // X6b: sources from before the password choice keep the keychain.
        assert_eq!(s.password_mode, PasswordMode::Keychain);
    }

    #[test]
    fn prod_never_skips_the_commit_preview() {
        let mut ds = DataSource {
            skip_commit_preview: true,
            ..Default::default()
        };
        ds.set_access(AccessMode::Full);
        assert!(ds.skips_commit_preview());
        ds.group = Group::Prod;
        assert!(!ds.skips_commit_preview());
        ds.group = Group::Dev;
        ds.set_access(AccessMode::ReadWrite);
        assert!(!ds.skips_commit_preview());
        ds.set_access(AccessMode::Full);
        ds.skip_commit_preview = false;
        assert!(!ds.skips_commit_preview());
    }

    #[test]
    fn password_mode_round_trips_and_the_keychain_default_is_not_written() {
        let mut ws = WorkspaceFile::default();
        let mut a = DataSource {
            id: "a".into(),
            name: "a".into(),
            ..Default::default()
        };
        ws.sources.push(a.clone());
        a.id = "b".into();
        a.password_mode = PasswordMode::Ask;
        ws.sources.push(a.clone());
        a.id = "c".into();
        a.password_mode = PasswordMode::Session;
        ws.sources.push(a);
        let text = ws.to_toml().unwrap();
        assert_eq!(text.matches("password_mode").count(), 2, "{text}");
        assert!(text.contains("password_mode = \"ask\""));
        assert!(text.contains("password_mode = \"session\""));
        let back = WorkspaceFile::from_toml(&text).unwrap();
        let modes: Vec<_> = back
            .sources
            .iter()
            .map(|s| s.password_mode.clone())
            .collect();
        assert_eq!(
            modes,
            [
                PasswordMode::Keychain,
                PasswordMode::Ask,
                PasswordMode::Session
            ]
        );
    }

    /// X12: a server source (empty database) is written and read back as
    /// it is; an older DBreak reads `database = ""` like any text.
    #[test]
    fn a_server_source_round_trips_with_an_empty_database() {
        let mut ws = WorkspaceFile::default();
        ws.sources.push(DataSource {
            id: "srv".into(),
            name: "pg16".into(),
            database: String::new(),
            ..Default::default()
        });
        let text = ws.to_toml().unwrap();
        assert!(text.contains("database = \"\""), "{text}");
        let back = WorkspaceFile::from_toml(&text).unwrap();
        assert_eq!(back.sources[0].database, "");
        assert!(back.sources[0].server_level());
        assert_eq!(back.sources[0].label(), "postgres@localhost:5432");
        let again = WorkspaceFile::from_toml(&back.to_toml().unwrap()).unwrap();
        assert_eq!(again.sources, back.sources);
    }

    /// X15 (C1): the databases a server source shows round-trip as
    /// `databases = [...]`; a file without the key (before X15) shows all;
    /// a database source never inherits the filter.
    #[test]
    fn the_shown_databases_of_a_server_source_round_trip() {
        let old = "[[source]]\nid = \"srv\"\nname = \"pg16\"\nhost = \"db\"\nport = 5432\nuser = \"app\"\ndatabase = \"\"\n";
        let back = WorkspaceFile::from_toml(old).unwrap();
        assert_eq!(back.sources[0].databases, None);
        assert!(back.sources[0].shows_database("anything"));
        assert!(
            !back.to_toml().unwrap().contains("databases"),
            "nothing written when unset"
        );

        let mut ws = back;
        let listed = ["sales", "shop", "staging"];
        ws.sources[0].set_shown_databases(listed, |d| d != "staging");
        assert_eq!(
            ws.sources[0].databases.as_deref(),
            Some(&["sales".to_owned(), "shop".to_owned()][..])
        );
        let text = ws.to_toml().unwrap();
        assert!(text.contains("databases = ["), "{text}");
        let again = WorkspaceFile::from_toml(&text).unwrap();
        assert_eq!(again.sources, ws.sources);
        let s = &again.sources[0];
        assert!(s.shows_database("shop"));
        assert!(!s.shows_database("staging"));
        assert_eq!(s.child("shop").databases, None, "children never filter");

        // Every listed database ticked = no filter (new ones show too).
        let mut all = s.clone();
        all.set_shown_databases(listed, |_| true);
        assert_eq!(all.databases, None);
        // None ticked is a filter of its own: an empty list.
        all.set_shown_databases(listed, |_| false);
        assert_eq!(all.databases, Some(Vec::new()));
        assert!(!all.shows_database("shop"));
    }

    #[test]
    fn server_level_only_for_networked_engines_without_a_database() {
        let pg = DataSource {
            database: "  ".into(),
            ..Default::default()
        };
        assert!(pg.server_level());
        let shop = DataSource {
            database: "shop".into(),
            ..Default::default()
        };
        assert!(!shop.server_level());
        for kind in [Kind::Sqlite, Kind::Duckdb] {
            let f = DataSource {
                kind,
                database: String::new(),
                path: ":memory:".into(),
                ..Default::default()
            };
            assert!(!f.server_level(), "{kind:?}");
        }
    }

    #[test]
    fn a_child_inherits_everything_but_id_name_and_database() {
        let mut parent = DataSource {
            id: "ds-1".into(),
            name: "pg16".into(),
            group: Group::Prod,
            database: String::new(),
            password_mode: PasswordMode::Session,
            ..Default::default()
        };
        parent.set_access(AccessMode::ReadOnly);
        parent.ai.privacy = Some(AiPrivacy::Nothing);
        let c = parent.child("shop");
        assert_eq!(c.id, "ds-1/shop");
        assert_eq!(c.name, "pg16 / shop");
        assert_eq!(c.database, "shop");
        assert!(!c.server_level());
        assert_eq!(c.group, Group::Prod);
        assert_eq!(c.access(), AccessMode::ReadOnly);
        assert!(c.guarded());
        assert_eq!(c.ai_privacy(), AiPrivacy::Nothing);
        assert_eq!(c.password_mode, PasswordMode::Session);
        assert_eq!(
            DataSource {
                id: parent.id.clone(),
                name: parent.name.clone(),
                database: String::new(),
                ..c.clone()
            },
            parent
        );
    }

    #[test]
    fn child_ids_split_at_the_first_slash() {
        assert_eq!(child_id("ds-1", "shop"), "ds-1/shop");
        assert_eq!(split_child_id("ds-1/shop"), Some(("ds-1", "shop")));
        // A database name may hold a slash; source ids never do.
        assert_eq!(split_child_id("ds-1/a/b"), Some(("ds-1", "a/b")));
        assert_eq!(split_child_id("ds-1"), None);
        assert_eq!(split_child_id("/shop"), None);
        assert_eq!(split_child_id("ds-1/"), None);
    }

    #[test]
    fn password_command_round_trips() {
        let mut ws = WorkspaceFile::default();
        ws.sources.push(DataSource {
            id: "rds".into(),
            name: "rds".into(),
            password_mode: PwKind::Command.mode(
                " aws rds generate-db-auth-token --hostname %HOSTNAME% --port %PORT% --username %USERNAME% --region ap-southeast-1 ",
            ),
            ..Default::default()
        });
        let text = ws.to_toml().unwrap();
        assert!(text.contains("command"), "{text}");
        let back = WorkspaceFile::from_toml(&text).unwrap();
        let m = &back.sources[0].password_mode;
        assert_eq!(m.kind(), PwKind::Command);
        assert!(
            m.command()
                .is_some_and(|c| c.starts_with("aws rds") && c.ends_with("ap-southeast-1"))
        );
        // The inline form a person would write by hand reads too.
        let hand = "[[source]]\nid = \"x\"\nname = \"x\"\nhost = \"h\"\nport = 5432\nuser = \"u\"\ndatabase = \"d\"\npassword_mode = { command = { cmd = \"op read op://vault/db/password\" } }\n";
        let back = WorkspaceFile::from_toml(hand).unwrap();
        assert_eq!(
            back.sources[0].password_mode.command(),
            Some("op read op://vault/db/password")
        );
    }

    /// X9 (3): a tunnel saved before the SSH mode existed stays built-in,
    /// and built-in is not written (older DBreaks read the file unchanged).
    #[test]
    fn ssh_mode_defaults_to_builtin_and_round_trips() {
        let old = "[[source]]\nid = \"x\"\nname = \"x\"\nhost = \"h\"\nport = 5432\nuser = \"u\"\ndatabase = \"d\"\n[source.ssh]\nhost = \"bastion\"\nuser = \"ops\"\n";
        let back = WorkspaceFile::from_toml(old).unwrap();
        let ssh = back.sources[0].ssh.clone().unwrap();
        assert_eq!(ssh.mode, SshMode::Builtin);
        assert_eq!(ssh.port, 22);
        let text = back.to_toml().unwrap();
        assert!(!text.contains("mode"), "{text}");
        let mut ws = back;
        if let Some(s) = ws.sources[0].ssh.as_mut() {
            s.mode = SshMode::System;
            s.user.clear();
        }
        let text = ws.to_toml().unwrap();
        assert!(text.contains("mode = \"system\""), "{text}");
        let again = WorkspaceFile::from_toml(&text).unwrap();
        assert_eq!(again.sources[0].ssh.as_ref().unwrap().mode, SshMode::System);
    }

    #[test]
    fn prod_is_guarded_and_red() {
        let mut d = DataSource {
            color: "#00ff00".into(),
            ..Default::default()
        };
        assert_eq!(d.rgb(), [0, 0xff, 0]);
        d.group = Group::Prod;
        assert!(d.guarded());
        assert_eq!(d.rgb(), [0xF2, 0x6D, 0x6D]);
    }

    /// X9: a pre-X9 file has `read_only` and groups only; loading it gives
    /// every source an access mode and saving writes it (plus `read_only`
    /// for an older DBreak).
    #[test]
    fn ai_privacy_defaults_by_group_and_round_trips() {
        let text = r#"
[[source]]
id = "a"
name = "dev db"
group = "dev"
host = "h"
port = 5432
user = "u"
database = "d"

[[source]]
id = "c"
name = "prod"
group = "prod"
host = "h"
port = 5432
user = "u"
database = "d"

[[source]]
id = "s"
name = "secret"
host = "h"
port = 5432
user = "u"
database = "d"

[source.ai]
privacy = "nothing"
"#;
        let f = WorkspaceFile::from_toml(text).unwrap();
        let pv: Vec<AiPrivacy> = f.sources.iter().map(DataSource::ai_privacy).collect();
        assert_eq!(
            pv,
            [
                AiPrivacy::SchemaAndSamples,
                AiPrivacy::SchemaOnly,
                AiPrivacy::Nothing
            ]
        );
        // Missing stays missing (the group default can change later).
        assert!(f.sources[1].ai.privacy.is_none());
        let out = f.to_toml().unwrap();
        assert_eq!(out.matches("[source.ai]").count(), 1, "{out}");
        assert!(out.contains("privacy = \"nothing\""), "{out}");
        assert_eq!(WorkspaceFile::from_toml(&out).unwrap(), f);
        assert!(AiPrivacy::SchemaOnly.schema() && !AiPrivacy::SchemaOnly.rows());
        assert!(!AiPrivacy::Nothing.schema());
    }

    /// X17 (P2), decision D5: the agent defaults per group, the access mode
    /// capping the agent, and `[source.ai]` see / act round-tripping.
    #[test]
    fn agent_see_and_act_default_by_group_and_round_trip() {
        let text = r#"
[[source]]
id = "d"
name = "dev"
group = "dev"
host = "h"
port = 5432
user = "u"
database = "d"

[[source]]
id = "s"
name = "staging"
group = "staging"
host = "h"
port = 5432
user = "u"
database = "d"

[[source]]
id = "p"
name = "prod"
group = "prod"
host = "h"
port = 5432
user = "u"
database = "d"

[[source]]
id = "x"
name = "dev but read-only"
group = "dev"
access = "read-only"
host = "h"
port = 5432
user = "u"
database = "d"
[source.ai]
see = "on_request"
act = "propose_ddl"
"#;
        let f = WorkspaceFile::from_toml(text).unwrap();
        let got: Vec<(AgentSee, AgentAct, AiPrivacy)> = f
            .sources
            .iter()
            .map(|s| (s.agent_see(), s.agent_act(), s.ai_privacy()))
            .collect();
        assert_eq!(
            got,
            [
                (
                    AgentSee::Listed,
                    AgentAct::ProposeDdl,
                    AiPrivacy::SchemaAndSamples
                ),
                (
                    AgentSee::Listed,
                    AgentAct::ProposeDml,
                    AiPrivacy::SchemaOnly
                ),
                (AgentSee::Listed, AgentAct::Read, AiPrivacy::SchemaOnly),
                // The agent setting says DDL; the read-only source caps it.
                (
                    AgentSee::OnRequest,
                    AgentAct::Read,
                    AiPrivacy::SchemaAndSamples
                ),
            ]
        );
        assert_eq!(f.sources[3].agent_act_setting(), AgentAct::ProposeDdl);
        // Hidden = nothing for the Assistant, whatever the privacy says.
        let mut hidden = f.sources[0].clone();
        hidden.ai.see = Some(AgentSee::Hidden);
        assert_eq!(hidden.agent_privacy(), AiPrivacy::Nothing);
        assert_eq!(f.sources[0].agent_privacy(), AiPrivacy::SchemaAndSamples);
        // Missing stays missing; set values are written back.
        assert!(f.sources[0].ai.see.is_none() && f.sources[0].ai.act.is_none());
        let out = f.to_toml().unwrap();
        assert!(out.contains("see = \"on_request\""), "{out}");
        assert!(out.contains("act = \"propose_ddl\""), "{out}");
        assert_eq!(WorkspaceFile::from_toml(&out).unwrap(), f);
        assert!(
            AgentAct::Read < AgentAct::ProposeDml && AgentAct::ProposeDml < AgentAct::ProposeDdl
        );
    }

    #[test]
    fn access_mode_is_migrated_on_load_and_written() {
        let old = r#"
[[source]]
id = "a"
name = "dev db"
group = "dev"
host = "h"
port = 5432
user = "u"
database = "d"

[[source]]
id = "b"
name = "locked"
host = "h"
port = 5432
user = "u"
database = "d"
read_only = true

[[source]]
id = "c"
name = "prod"
group = "prod"
host = "h"
port = 5432
user = "u"
database = "d"
"#;
        let f = WorkspaceFile::from_toml(old).unwrap();
        let modes: Vec<AccessMode> = f.sources.iter().map(DataSource::access).collect();
        assert_eq!(
            modes,
            [AccessMode::Full, AccessMode::ReadOnly, AccessMode::ReadOnly]
        );
        assert!(f.sources.iter().all(|s| s.access.is_some()));
        let text = f.to_toml().unwrap();
        assert!(text.contains("access = \"full\""), "{text}");
        assert!(text.contains("access = \"read-only\""), "{text}");
        // Read back: same modes, and `read_only` mirrors read-only.
        let back = WorkspaceFile::from_toml(&text).unwrap();
        assert_eq!(back, f);
        assert!(back.sources[1].read_only && back.sources[2].read_only);
        assert!(!back.sources[0].read_only);
        // A prod source set to read-write by hand stays read-write.
        let mut p = back.sources[2].clone();
        p.set_access(AccessMode::ReadWrite);
        assert!(!p.guarded() && !p.read_only);
        let one = WorkspaceFile {
            sources: vec![p],
            ..Default::default()
        };
        let again = WorkspaceFile::from_toml(&one.to_toml().unwrap()).unwrap();
        assert_eq!(again.sources[0].access(), AccessMode::ReadWrite);
        assert_eq!(AccessMode::default_for(Group::Prod), AccessMode::ReadOnly);
        // What each mode lets through and confirms.
        let class_of = |s| dbreak_core::sql::class_of(dbreak_core::lex::Flavor::Postgres, s);
        let (sel, lock, upd, del_all, ddl, drop) = (
            class_of("select 1"),
            class_of("select * from t for update"),
            class_of("update t set a = 1 where id = 1"),
            class_of("delete from t"),
            class_of("create table x (a int)"),
            class_of("drop table x"),
        );
        let ro = AccessMode::ReadOnly;
        assert!(ro.allows(sel) && !ro.allows(lock) && !ro.allows(upd) && !ro.allows(ddl));
        let rw = AccessMode::ReadWrite;
        assert!(rw.allows(lock) && rw.allows(upd) && rw.allows(del_all));
        assert!(!rw.allows(ddl) && !rw.allows(drop));
        assert!(rw.confirms(upd) && rw.confirms(del_all) && !rw.confirms(lock));
        let full = AccessMode::Full;
        assert!(full.allows(drop) && full.confirms(drop) && full.confirms(del_all));
        assert!(!full.confirms(upd) && !full.confirms(ddl));
        assert_eq!(AccessMode::default_for(Group::Dev), AccessMode::Full);
    }

    fn scratch_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("dbreak-ws-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        root
    }

    /// A plain start opens the most recent workspace still on disk.
    #[test]
    fn a_plain_start_opens_the_last_workspace_still_on_disk() {
        let root = scratch_root("last");
        assert_eq!(last_workspace(&root), DEFAULT_WORKSPACE, "nothing yet");
        create_workspace(&root, "shop").unwrap();
        touch_recent(&root, "shop");
        assert_eq!(last_workspace(&root), "shop");
        touch_recent(&root, "gone");
        assert_eq!(last_workspace(&root), "shop", "a deleted one is skipped");
        std::fs::remove_dir_all(&root).ok();
    }

    /// X15 (C2): create, rename (refusing invalid, taken and `default`
    /// names), and the recent list that follows a rename.
    #[test]
    fn workspaces_are_created_renamed_and_kept_in_recent_order() {
        let root = scratch_root("rename");
        for n in ["default", "client-a", "shop"] {
            create_workspace(&root, n).unwrap();
        }
        assert!(workspace_dir(&root, "shop").join("queries").is_dir());
        assert!(create_workspace(&root, "shop").is_err(), "exists");
        assert!(create_workspace(&root, "a b").is_err(), "invalid");
        assert_eq!(list_workspaces(&root), ["client-a", "default", "shop"]);

        assert!(load_recent(&root).is_empty(), "no file yet");
        touch_recent(&root, "shop");
        touch_recent(&root, "client-a");
        touch_recent(&root, "shop");
        assert_eq!(load_recent(&root), ["shop", "client-a"]);
        assert_eq!(
            by_recent(&list_workspaces(&root), &load_recent(&root)),
            ["shop", "client-a", "default"]
        );

        let e = |r: ConfigResult<PathBuf>| r.unwrap_err().to_string();
        assert!(e(rename_workspace(&root, "shop", "client-a")).contains("exists"));
        assert!(e(rename_workspace(&root, "shop", "../x")).contains("letters"));
        assert!(e(rename_workspace(&root, "default", "main")).contains("keeps its name"));
        assert!(e(rename_workspace(&root, "nope", "other")).contains("no workspace"));
        let dir = rename_workspace(&root, "shop", "shop-2026").unwrap();
        assert!(dir.join("queries").is_dir());
        assert!(!workspace_dir(&root, "shop").exists());
        assert_eq!(load_recent(&root), ["shop-2026", "client-a"]);

        // A broken file reads as no recent list.
        std::fs::write(root.join(RECENT_FILE), "{ nope").unwrap();
        assert!(load_recent(&root).is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    /// A process that stays alive until killed (a stand-in for another
    /// DBreak window).
    fn other_process() -> std::process::Child {
        #[cfg(windows)]
        let mut c = std::process::Command::new("ping");
        #[cfg(windows)]
        c.args(["-n", "60", "127.0.0.1"]);
        #[cfg(not(windows))]
        let mut c = std::process::Command::new("sleep");
        #[cfg(not(windows))]
        c.arg("60");
        c.stdout(std::process::Stdio::null())
            .spawn()
            .expect("a child process")
    }

    /// X15 review R12: a workspace another live process holds is not
    /// renamed; a stale lock (its process gone) does not block; a target
    /// folder that exists, even empty, is refused; this process's own lock
    /// moves with the folder and goes at drop.
    #[test]
    fn a_workspace_open_in_another_process_is_not_renamed() {
        let root = scratch_root("lock");
        for n in ["shop", "client-a"] {
            create_workspace(&root, n).unwrap();
        }
        let shop = workspace_dir(&root, "shop");
        let e = |r: ConfigResult<PathBuf>| r.unwrap_err().to_string();

        // This process's own lock never blocks its rename.
        let mut mine = WorkspaceLock::take(&shop);
        let me = std::process::id().to_string();
        assert_eq!(
            std::fs::read_to_string(shop.join(LOCK_FILE))
                .unwrap()
                .trim(),
            me
        );
        assert!(lock_holders(&shop).is_empty());

        // Another live process holds it too: refused, nothing moves.
        let mut other = other_process();
        let pid = other.id();
        std::fs::write(shop.join(LOCK_FILE), format!("{me}\n{pid}\n")).unwrap();
        assert!(pid_alive(pid));
        assert_eq!(lock_holders(&shop), [pid]);
        let msg = e(rename_workspace(&root, "shop", "shop-2"));
        assert!(msg.contains("open in another DBreak window"), "{msg}");
        assert!(shop.is_dir() && !workspace_dir(&root, "shop-2").exists());

        // It exits: its pid is stale and the rename goes through.
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(!pid_alive(pid));
        assert!(lock_holders(&shop).is_empty());

        // An empty folder of the new name is a taken name.
        std::fs::create_dir_all(workspace_dir(&root, "empty")).unwrap();
        assert!(e(rename_workspace(&root, "shop", "empty")).contains("exists"));
        assert!(shop.is_dir());

        let moved = rename_workspace(&root, "shop", "shop-2").unwrap();
        mine.moved_to(&moved);
        assert!(moved.join(LOCK_FILE).is_file(), "the lock moves along");
        drop(mine);
        assert!(
            !moved.join(LOCK_FILE).exists(),
            "dropped with the stale pid"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    /// X15 review R13: the recent list is replaced whole: a reader running
    /// while another thread rewrites it never finds half a file.
    #[test]
    fn the_recent_list_is_never_read_half_written() {
        let root = scratch_root("recent-atomic");
        std::fs::create_dir_all(&root).unwrap();
        let names: Vec<String> = (0..40)
            .map(|i| format!("workspace-with-a-long-name-{i:02}"))
            .collect();
        touch_recent(&root, &names[0]);
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                for _ in 0..10 {
                    for n in &names {
                        touch_recent(&root, n);
                    }
                }
                done.store(true, std::sync::atomic::Ordering::Relaxed);
            });
            let mut reads = 0;
            while !done.load(std::sync::atomic::Ordering::Relaxed) || reads == 0 {
                let text = std::fs::read_to_string(root.join(RECENT_FILE)).expect("always there");
                let r: Recent = serde_json::from_str(&text)
                    .unwrap_or_else(|e| panic!("half-written ({e}): {text:?}"));
                assert!(!r.recent.is_empty());
                reads += 1;
            }
        });
        assert_eq!(load_recent(&root).len(), RECENT_MAX);
        let left: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "temp files left: {left:?}");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn names_and_stems() {
        assert!(valid_name("default") && valid_name("client-a_2"));
        assert!(!valid_name("") && !valid_name("../x") && !valid_name("a b"));
        assert_eq!(file_stem("my report"), "my_report");
        assert_eq!(file_stem("../etc"), "_etc");
        assert_eq!(file_stem("  "), "console");
    }

    #[test]
    fn url_has_no_password_and_parses_back() {
        let ds = DataSource {
            name: "shop".into(),
            host: "db.internal".into(),
            port: 5433,
            user: "app user".into(),
            database: "shop/main".into(),
            ssl: SslMode::Require,
            ..Default::default()
        };
        let u = ds.url();
        assert_eq!(
            u,
            "postgresql://app%20user@db.internal:5433/shop%2Fmain?sslmode=require"
        );
        let p = parse_url(&u).unwrap();
        assert_eq!(p.user.as_deref(), Some("app user"));
        assert_eq!(p.database.as_deref(), Some("shop/main"));
        assert_eq!(p.port, Some(5433));
        assert_eq!(p.password, None);

        let my = DataSource {
            kind: Kind::Mysql,
            port: 3306,
            ..ds.clone()
        };
        assert!(my.url().starts_with("mysql://app%20user@db.internal:3306/"));
        assert_eq!(parse_url(&my.url()).unwrap().kind, Some(Kind::Mysql));

        let lite = DataSource {
            kind: Kind::Sqlite,
            path: "demo/shop.sqlite".into(),
            ..Default::default()
        };
        assert_eq!(lite.url(), "sqlite://demo/shop.sqlite");
    }

    /// Review M4: two windows on one workspace keep each other's changes.
    #[test]
    fn a_save_keeps_what_another_window_wrote() {
        let src = |id: &str, name: &str| DataSource {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        };
        let con = |uid, file: &str| ConsoleEntry {
            uid,
            file: file.into(),
            source: String::new(),
        };
        let base = WorkspaceFile {
            sources: vec![src("a", "a"), src("b", "b"), src("c", "c")],
            consoles: vec![con(1, "console.sql")],
            ..Default::default()
        };
        // The other window renamed a, removed b, added d and a console.
        let mut disk = base.clone();
        disk.sources = vec![src("a", "a-renamed"), src("c", "c"), src("d", "d")];
        disk.consoles.push(con(2, "theirs.sql"));
        // This one changed c and added e and a console of the same uid.
        let mut ours = base.clone();
        ours.sources[2].name = "c-ours".into();
        ours.sources.push(src("e", "e"));
        ours.consoles.push(con(2, "ours.sql"));
        let m = merge(&base, &disk, &ours);
        let names: Vec<&str> = m.sources.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["a-renamed", "c-ours", "e", "d"]);
        let files: Vec<(u64, &str)> = m
            .consoles
            .iter()
            .map(|c| (c.uid, c.file.as_str()))
            .collect();
        assert_eq!(
            files,
            [(1, "console.sql"), (2, "ours.sql"), (3, "theirs.sql")]
        );
        // Ours deleted a source nobody else touched: it stays deleted.
        let mut ours = base.clone();
        ours.sources.remove(2);
        assert_eq!(merge(&base, &disk, &ours).sources.len(), 2);
        assert_eq!(merge(&base, &base, &ours), ours);
    }
}
