//! V6: DataFastz as an MCP server, so Claude Code / Claude Desktop (or any
//! MCP client) can look at the user's data sources read-only.
//!
//! - `tools.rs`: tool schemas, the strict read-only check, dispatch (pure).
//! - `backend.rs`: the real drivers, one read-only session per source.
//! - `server.rs`: rmcp handler, stdio (`datafastz --mcp`) and HTTP transports.
//!
//! Every call is logged (Output panel in the app, stderr headless).
//! Passwords come from the keychain like in the app and never leave it.

pub mod backend;
pub mod server;
pub mod tools;

use std::sync::Arc;

use crate::secrets::Secrets;
use crate::workspace::{self as wsp, DataSource};

/// Default port of the in-app HTTP server.
pub const DEFAULT_PORT: u16 = 7341;

/// Sources from the environment, as the app adds them (PG*, DATAFASTZ_SQLITE,
/// DATAFASTZ_MYSQL), with their passwords.
fn env_sources() -> Vec<backend::Source> {
    let mut out = Vec::new();
    if std::env::var_os("PGHOST").is_some() {
        let info = crate::driver::ConnectionInfo::from_env();
        out.push(backend::Source {
            ds: DataSource {
                id: "env".into(),
                name: info.database.clone(),
                host: info.host.clone(),
                port: info.port,
                user: info.user.clone(),
                database: info.database.clone(),
                ssl: info.ssl,
                ..Default::default()
            },
            password: info.password,
        });
    }
    if let Some(path) = std::env::var("DATAFASTZ_SQLITE")
        .ok()
        .filter(|p| !p.is_empty())
    {
        out.push(backend::Source {
            ds: DataSource {
                id: "env-sqlite".into(),
                name: wsp::file_label(&path),
                kind: wsp::Kind::Sqlite,
                path,
                port: 0,
                ..Default::default()
            },
            password: String::new(),
        });
    }
    if let Some(Ok(u)) = std::env::var("DATAFASTZ_MYSQL")
        .ok()
        .filter(|u| !u.is_empty())
        .map(|u| wsp::parse_url(&u))
    {
        let database = u.database.unwrap_or_default();
        out.push(backend::Source {
            ds: DataSource {
                id: "env-mysql".into(),
                name: if database.is_empty() {
                    "mysql".into()
                } else {
                    database.clone()
                },
                kind: wsp::Kind::Mysql,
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
    out
}

/// `datafastz --mcp [--workspace <name>]`: no window; the workspace's saved
/// sources (passwords from the keychain) plus any from the environment.
/// stdout carries the protocol, so everything else goes to stderr.
pub fn run_headless(ws_name: &str) -> Result<(), String> {
    let mut sources = env_sources();
    if let Some(root) = wsp::config_root() {
        let dir = wsp::workspace_dir(&root, ws_name);
        let file = std::fs::read_to_string(dir.join("workspace.toml"))
            .ok()
            .and_then(|t| wsp::WorkspaceFile::from_toml(&t).ok())
            .unwrap_or_default();
        let keychain = std::env::var_os("DATAFASTZ_NO_KEYCHAIN").is_none();
        let mut secrets = Secrets::new(keychain);
        for ds in file.sources {
            let password = if ds.kind.networked() {
                secrets.get(&ds.id).unwrap_or_default()
            } else {
                String::new()
            };
            sources.push(backend::Source { ds, password });
        }
    }
    // Two sources with the same name: the later one gets its id appended.
    let mut seen = std::collections::HashSet::new();
    for s in &mut sources {
        if !seen.insert(s.ds.name.clone()) {
            s.ds.name = format!("{} ({})", s.ds.name, s.ds.id);
        }
    }
    let names: Vec<String> = sources.iter().map(|s| s.ds.name.clone()).collect();
    eprintln!(
        "datafastz mcp: workspace {ws_name}, {} sources: {}",
        names.len(),
        names.join(", ")
    );
    let db: Arc<dyn tools::Db> = Arc::new(backend::DbBackend::new(sources));
    server::run_stdio(db, Arc::new(|l| eprintln!("{l}")))
}

/// Text for Settings → MCP: how to add DataFastz to Claude Code / Desktop.
pub fn setup_snippets(exe: &str, ws: &str, http: Option<&str>) -> Vec<(&'static str, String)> {
    let ws_args = if ws == wsp::DEFAULT_WORKSPACE {
        String::new()
    } else {
        format!(" --workspace {ws}")
    };
    let ws_json = if ws == wsp::DEFAULT_WORKSPACE {
        String::new()
    } else {
        format!(", \"--workspace\", \"{ws}\"")
    };
    let mut v = vec![
        (
            "Claude Code (stdio)",
            format!("claude mcp add datafastz -- {exe} --mcp{ws_args}"),
        ),
        (
            "Claude Desktop (claude_desktop_config.json)",
            format!("\"datafastz\": {{ \"command\": \"{exe}\", \"args\": [\"--mcp\"{ws_json}] }}"),
        ),
    ];
    if let Some(url) = http {
        v.push((
            "Claude Code (HTTP, while the app runs)",
            format!("claude mcp add --transport http datafastz {url}"),
        ));
    }
    v
}
