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

/// SSH jump host for a data source: a local port forward to `host:port` of
/// the database, as seen from the SSH server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshTunnel {
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    pub user: String,
    /// Private key file (OpenSSH format, no passphrase); empty = ssh-agent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key_path: String,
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
    #[serde(default)]
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    #[serde(default)]
    pub ssl: SslMode,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshTunnel>,
    /// File-based engines (SQLite): the database file, or `:memory:`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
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
            kind: Kind::Postgres,
            host: "localhost".into(),
            port: 5432,
            user: "postgres".into(),
            database: "postgres".into(),
            ssl: SslMode::Prefer,
            read_only: false,
            ssh: None,
            path: String::new(),
            pre_connect: String::new(),
            no_confirm: false,
            password_mode: PasswordMode::Keychain,
        }
    }
}

impl DataSource {
    /// Writes need a confirmation: `prod` group or the read-only flag.
    pub fn guarded(&self) -> bool {
        self.read_only || self.group == Group::Prod
    }

    /// `user@host:port/db` (a file name for SQLite), for the status bar and logs.
    pub fn label(&self) -> String {
        if !self.kind.networked() {
            return file_label(&self.path);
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

    /// The same source under a new id and name (passwords are not copied).
    pub fn duplicate(&self, id: String) -> Self {
        let mut d = self.clone();
        d.id = id;
        d.name = format!("{} copy", self.name);
        d
    }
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

fn parse_hex(s: &str) -> Option<[u8; 3]> {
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
    #[serde(default, rename = "source")]
    pub sources: Vec<DataSource>,
    #[serde(default, rename = "console")]
    pub consoles: Vec<ConsoleEntry>,
}

/// Reading a configuration file failed.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}")]
    Toml(#[from] toml::de::Error),
}

impl WorkspaceFile {
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        Ok(toml::from_str(text)?)
    }
}

// ------------------------------------------------------------------ paths

/// `~/.config/dbreak`.
pub fn config_root() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".config").join("dbreak"))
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
#[derive(Debug, Clone, PartialEq, Eq, Default)]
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

/// Parse `postgres[ql]://[user[:password]@][host][:port][/db][?sslmode=…]`,
/// or the same shape with `mysql://` / `mariadb://` (`?ssl-mode=…`).
/// Percent-escapes are decoded; IPv6 hosts go in brackets.
pub fn parse_url(url: &str) -> Result<ParsedUrl, String> {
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
        out.port = Some(p.parse().map_err(|_| format!("bad port {p:?}"))?);
    }
    if let Some(db) = path.filter(|p| !p.is_empty()) {
        out.database = Some(decode(db)?);
    }
    for pair in query.unwrap_or("").split('&').filter(|s| !s.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let v = decode(v)?;
        match k {
            "sslmode" => {
                out.ssl = Some(SslMode::parse(&v).ok_or(format!("unknown sslmode {v:?}"))?);
            }
            // MySQL's spelling: DISABLED / PREFERRED / REQUIRED / VERIFY_CA / VERIFY_IDENTITY.
            "ssl-mode" | "ssl_mode" => {
                let pg = match v.to_ascii_uppercase().as_str() {
                    "DISABLED" => "disable",
                    "PREFERRED" => "prefer",
                    "REQUIRED" => "require",
                    "VERIFY_CA" | "VERIFY_IDENTITY" => "verify-full",
                    _ => "",
                };
                out.ssl = Some(SslMode::parse(pg).ok_or(format!("unknown ssl-mode {v:?}"))?);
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

fn decode(s: &str) -> Result<String, String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3).ok_or("truncated %-escape")?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| format!("bad %-escape %{hex}"))?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "escape is not UTF-8".to_owned())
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
            sources: vec![
                DataSource {
                    id: "ds-1".into(),
                    name: "local".into(),
                    group: Group::Dev,
                    host: "127.0.0.1".into(),
                    port: 55439,
                    user: "breakfast".into(),
                    database: "breakfast".into(),
                    ..Default::default()
                },
                DataSource {
                    id: "ds-2".into(),
                    name: "shop prod".into(),
                    color: "#123456".into(),
                    group: Group::Prod,
                    read_only: true,
                    ssl: SslMode::VerifyFull,
                    ssh: Some(SshTunnel {
                        host: "bastion".into(),
                        port: 2222,
                        user: "ops".into(),
                        key_path: "~/.ssh/id_ed25519".into(),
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
        let text = ws.to_toml();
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
        let text = ws.to_toml();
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
        let text = ws.to_toml();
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
}
