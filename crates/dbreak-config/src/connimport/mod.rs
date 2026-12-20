//! X8: import connections from other database tools. Only the shape of a
//! connection comes over (name, engine, host, port, user, database, SSH
//! host / user / port / key file, SSL mode, colour, group) — **never a
//! password**: [`Imported`] has no field for one, every imported source
//! gets `PasswordMode::Ask`, DBeaver's `credentials-config.json` is never
//! opened, and no other application's keychain item is read.
//!
//! The parsers are pure (`&str` in, rows out) and the readers only open the
//! one file named (plus, for DataGrip, the `dataSources.local.xml` /
//! `sshConfigs.xml` beside it). File-format knowledge comes from the files
//! these tools write, not from their code.

pub mod datagrip;
pub mod dbeaver;
pub mod tableplus;

use std::path::{Path, PathBuf};

use crate::workspace::{DataSource, Group, Kind, PasswordMode, SshTunnel, SslMode};

/// Where a connection list comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum App {
    DataGrip,
    DBeaver,
    TablePlus,
}

impl App {
    pub const ALL: [App; 3] = [App::DataGrip, App::DBeaver, App::TablePlus];

    pub fn label(self) -> &'static str {
        match self {
            App::DataGrip => "DataGrip",
            App::DBeaver => "DBeaver",
            App::TablePlus => "TablePlus",
        }
    }

    /// The file this importer reads.
    pub fn file_name(self) -> &'static str {
        match self {
            App::DataGrip => "dataSources.xml",
            App::DBeaver => "data-sources.json",
            App::TablePlus => "Connections.plist",
        }
    }
}

/// One connection found in another tool's file. No password, by design.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub name: String,
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    /// SQLite: the database file.
    pub path: String,
    pub ssl: SslMode,
    pub ssh: Option<SshTunnel>,
    /// `#RRGGBB` or empty.
    pub color: String,
    pub group: Group,
    /// Why something was left out (unsupported engine bits, …); shown in
    /// the preview.
    pub note: String,
}

impl Default for Imported {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: Kind::Postgres,
            host: String::new(),
            port: 0,
            user: String::new(),
            database: String::new(),
            path: String::new(),
            ssl: SslMode::Prefer,
            ssh: None,
            color: String::new(),
            group: Group::None,
            note: String::new(),
        }
    }
}

impl Imported {
    /// The data source to add: a new id and "Ask each time".
    pub fn to_source(&self, id: String) -> DataSource {
        DataSource {
            id,
            name: self.name.clone(),
            color: self.color.clone(),
            group: self.group,
            // X18: DataGrip's folders are not mapped yet (GFI-11).
            folder: None,
            kind: self.kind,
            host: self.host.clone(),
            port: if self.port == 0 {
                self.kind.default_port()
            } else {
                self.port
            },
            user: self.user.clone(),
            database: self.database.clone(),
            databases: None,
            ssl: self.ssl,
            read_only: self.group == Group::Prod,
            access: Some(crate::workspace::AccessMode::default_for(self.group)),
            skip_commit_preview: false,
            ssh: self.ssh.clone(),
            path: self.path.clone(),
            pre_connect: String::new(),
            no_confirm: false,
            password_mode: PasswordMode::Ask,
            ai: Default::default(),
            data_files: Vec::new(),
            schemas: None,
            tables: None,
            show_all: false,
            db_shown: Default::default(),
        }
    }

    /// The key duplicates are matched on (host + port + database + user;
    /// the file for SQLite).
    pub fn key(&self) -> String {
        let s = self.to_source(String::new());
        source_key(&s)
    }
}

/// host + port + database + user, lower-cased host (the file for SQLite).
pub fn source_key(d: &DataSource) -> String {
    if !d.kind.networked() {
        return format!("{}|{}", d.kind.label(), d.path);
    }
    format!(
        "{}|{}|{}|{}|{}",
        d.kind.label(),
        d.host.to_lowercase(),
        d.port,
        d.database,
        d.user
    )
}

/// For each imported row: does `existing` already have it (or does an
/// earlier row of the same import)? Pure.
pub fn duplicates(existing: &[DataSource], rows: &[Imported]) -> Vec<bool> {
    let mut seen: std::collections::HashSet<String> = existing.iter().map(source_key).collect();
    rows.iter().map(|r| !seen.insert(r.key())).collect()
}

/// An environment group from a folder / connection-type / tag name. Pure.
pub fn group_from(name: &str) -> Group {
    let n = name.to_lowercase();
    if n.contains("prod") || n.contains("live") {
        Group::Prod
    } else if n.contains("stag") || n.contains("uat") || n.contains("test") || n.contains("qa") {
        Group::Staging
    } else if n.contains("dev") || n.contains("local") {
        Group::Dev
    } else {
        Group::None
    }
}

/// Engine from a driver / provider id (`postgresql`, `mysql`, `mariadb`,
/// `sqlite`, …). Pure.
pub fn kind_from(id: &str) -> Option<Kind> {
    let n = id.to_lowercase();
    if n.contains("postgre") || n.contains("redshift") || n.contains("cockroach") {
        Some(Kind::Postgres)
    } else if n.contains("mysql") || n.contains("maria") || n.contains("tidb") {
        Some(Kind::Mysql)
    } else if n.contains("sqlite") {
        Some(Kind::Sqlite)
    } else {
        None
    }
}

/// What a JDBC URL says: `jdbc:postgresql://h:p/db?sslmode=…`,
/// `jdbc:mysql://…`, `jdbc:mariadb://…`, `jdbc:sqlite:/path`. A password in
/// the URL is dropped. Pure.
pub fn from_jdbc(url: &str) -> Option<Imported> {
    let rest = url.trim().strip_prefix("jdbc:")?;
    if let Some(path) = rest.strip_prefix("sqlite:") {
        return Some(Imported {
            kind: Kind::Sqlite,
            path: path.split('?').next().unwrap_or("").to_owned(),
            ..Default::default()
        });
    }
    let rest =
        rest.replacen("mariadb://", "mysql://", 1)
            .replacen("postgresql://", "postgres://", 1);
    let p = crate::workspace::parse_url(&rest).ok()?;
    Some(Imported {
        kind: p.kind.unwrap_or(Kind::Postgres),
        host: p.host.unwrap_or_default(),
        port: p.port.unwrap_or(0),
        user: p.user.unwrap_or_default(),
        database: p.database.unwrap_or_default(),
        ssl: p.ssl.unwrap_or(SslMode::Prefer),
        ..Default::default()
    })
}

/// `#RRGGBB` from `r,g,b` (DBeaver) or `#RRGGBB` / `RRGGBB`; empty when it
/// is neither. Pure.
pub fn hex_color(s: &str) -> String {
    let s = s.trim();
    let parts: Vec<&str> = s.split(',').map(str::trim).collect();
    if parts.len() == 3 {
        let n: Vec<u8> = parts.iter().filter_map(|p| p.parse().ok()).collect();
        if n.len() == 3 {
            return format!("#{:02X}{:02X}{:02X}", n[0], n[1], n[2]);
        }
    }
    let h = s.trim_start_matches('#');
    if h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()) {
        return format!("#{}", h.to_uppercase());
    }
    String::new()
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("{path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("{0}")]
    Parse(String),
}

fn read(path: &Path) -> Result<String, ImportError> {
    use dbreak_core::limits;
    if let Ok(m) = std::fs::metadata(path)
        && m.len() > limits::MAX_CONN_IMPORT_BYTES
    {
        return Err(ImportError::Parse(limits::too_big(
            "Connection file",
            m.len(),
            limits::MAX_CONN_IMPORT_BYTES,
        )));
    }
    std::fs::read_to_string(path).map_err(|source| ImportError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Read one app's file. DataGrip also reads `dataSources.local.xml` (user
/// names) and `sshConfigs.xml` (SSH hosts) when they sit next to it or in
/// the IDE's `options/` folder. Nothing else is opened.
///
/// Review W4: a file named `credentials-config.json` (DBeaver's encrypted
/// passwords, any case) is refused before it is opened, whichever app was
/// picked, so the file picker cannot hand it in either.
pub fn read_file(app: App, path: &Path) -> Result<Vec<Imported>, ImportError> {
    if is_credentials_file(path) {
        return Err(ImportError::Parse(format!(
            "{}: DBreak never opens DBeaver's credentials-config.json (it holds passwords); pick data-sources.json instead",
            path.display()
        )));
    }
    let text = read(path)?;
    match app {
        App::DataGrip => {
            let dir = path.parent().unwrap_or(Path::new("."));
            let local = std::fs::read_to_string(dir.join("dataSources.local.xml")).ok();
            let ssh = [
                dir.join("sshConfigs.xml"),
                dir.join("options/sshConfigs.xml"),
            ]
            .iter()
            .chain(
                // `<config>/projects/x/.idea/dataSources.xml` → `<config>/options/`.
                dir.ancestors()
                    .nth(3)
                    .map(|c| c.join("options/sshConfigs.xml"))
                    .as_ref(),
            )
            .find_map(|p| std::fs::read_to_string(p).ok());
            datagrip::parse(&text, local.as_deref(), ssh.as_deref())
        }
        App::DBeaver => dbeaver::parse(&text),
        App::TablePlus => tableplus::parse(&text),
    }
}

/// DBeaver's password file, by name (any case). Pure.
fn is_credentials_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("credentials-config.json"))
}

/// Files that probably exist for each app under `home` (the first that
/// exists wins in the UI; the user can pick another file).
pub fn candidates(app: App, home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    match app {
        App::DataGrip => {
            let bases = [
                home.join("Library/Application Support/JetBrains"),
                home.join(".config/JetBrains"),
                home.join("AppData/Roaming/JetBrains"),
            ];
            for base in bases {
                let Ok(rd) = std::fs::read_dir(&base) else {
                    continue;
                };
                let mut ides: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with("DataGrip"))
                    })
                    .collect();
                // Newest version first.
                ides.sort();
                ides.reverse();
                for ide in ides {
                    out.push(ide.join("options/dataSources.xml"));
                    if let Ok(projects) = std::fs::read_dir(ide.join("projects")) {
                        for p in projects.flatten() {
                            out.push(p.path().join(".idea/dataSources.xml"));
                        }
                    }
                }
            }
            out.push(home.join("DataGripProjects/.idea/dataSources.xml"));
        }
        App::DBeaver => {
            for base in [
                "Library/DBeaverData/workspace6/General/.dbeaver",
                ".local/share/DBeaverData/workspace6/General/.dbeaver",
                "AppData/Roaming/DBeaverData/workspace6/General/.dbeaver",
            ] {
                out.push(home.join(base).join("data-sources.json"));
            }
        }
        App::TablePlus => {
            out.push(
                home.join(
                    "Library/Application Support/com.tinyapp.TablePlus/Data/Connections.plist",
                ),
            );
        }
    }
    out.retain(|p| p.exists());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jdbc_urls() {
        let p = from_jdbc(
            "jdbc:postgresql://db.example.com:6543/shop?sslmode=require&user=x&password=leak",
        )
        .expect("pg");
        assert_eq!(p.kind, Kind::Postgres);
        assert_eq!(
            (p.host.as_str(), p.port, p.database.as_str()),
            ("db.example.com", 6543, "shop")
        );
        assert_eq!(p.ssl, SslMode::Require);
        assert!(!format!("{p:?}").contains("leak"));
        let m = from_jdbc("jdbc:mariadb://10.0.0.5/app").expect("maria");
        assert_eq!(m.kind, Kind::Mysql);
        assert_eq!(m.port, 0);
        assert_eq!(m.to_source("x".into()).port, 3306);
        let s = from_jdbc("jdbc:sqlite:/data/shop.sqlite").expect("sqlite");
        assert_eq!(
            (s.kind, s.path.as_str()),
            (Kind::Sqlite, "/data/shop.sqlite")
        );
        assert!(from_jdbc("jdbc:oracle:thin:@h:1521:x").is_none());
    }

    #[test]
    fn groups_colours_and_engines() {
        assert_eq!(group_from("Production"), Group::Prod);
        assert_eq!(group_from("staging"), Group::Staging);
        assert_eq!(group_from("Development"), Group::Dev);
        assert_eq!(group_from("Reports"), Group::None);
        assert_eq!(hex_color("247,159,129"), "#F79F81");
        assert_eq!(hex_color("#a1b2c3"), "#A1B2C3");
        assert_eq!(hex_color("blue"), "");
        assert_eq!(kind_from("postgres-jdbc"), Some(Kind::Postgres));
        assert_eq!(kind_from("MariaDB"), Some(Kind::Mysql));
        assert_eq!(kind_from("oracle"), None);
    }

    #[test]
    fn duplicates_by_host_port_db_user() {
        let existing = vec![DataSource {
            host: "DB.example.com".into(),
            port: 5432,
            user: "app".into(),
            database: "shop".into(),
            ..Default::default()
        }];
        let rows = vec![
            Imported {
                host: "db.example.com".into(),
                port: 5432,
                user: "app".into(),
                database: "shop".into(),
                ..Default::default()
            },
            Imported {
                host: "db.example.com".into(),
                port: 5432,
                user: "report".into(),
                database: "shop".into(),
                ..Default::default()
            },
            Imported {
                host: "db.example.com".into(),
                port: 5432,
                user: "report".into(),
                database: "shop".into(),
                ..Default::default()
            },
        ];
        assert_eq!(duplicates(&existing, &rows), [true, false, true]);
    }

    #[test]
    fn imported_sources_always_ask() {
        let d = Imported::default().to_source("id".into());
        assert_eq!(d.password_mode, PasswordMode::Ask);
    }
}
