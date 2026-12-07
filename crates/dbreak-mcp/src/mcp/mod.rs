//! V6: DBreak as an MCP server, so Claude Code / Claude Desktop (or any
//! MCP client) can look at the user's data sources read-only.
//!
//! - `tools.rs`: tool schemas, the strict read-only check, dispatch (pure).
//! - `backend.rs`: the real drivers, one read-only session per source.
//! - `server.rs`: rmcp handler, stdio (`dbreak --mcp`) and HTTP transports.
//!
//! Every call is logged (Output panel in the app, stderr headless).
//! Passwords come from the keychain like in the app and never leave it.

pub mod agent;
pub mod backend;
pub mod proposals;
pub mod server;
pub mod tools;

use std::sync::Arc;

use crate::secrets::Secrets;
use crate::workspace::{self as wsp, DataSource};

/// Default port of the in-app HTTP server.
pub const DEFAULT_PORT: u16 = 7341;

/// Sources from the environment, as the app adds them (PG*, DBREAK_SQLITE,
/// DBREAK_MYSQL), with their passwords.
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
    if let Some(path) = crate::env::var("SQLITE").filter(|p| !p.is_empty()) {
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
    if let Some(Ok(u)) = crate::env::var("MYSQL")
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

/// `ssh.use_control_master` of a settings.json text; missing or unreadable
/// = the app's default (on).
fn use_control_master(settings_json: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(settings_json)
        .ok()
        .and_then(|v| v.get("ssh")?.get("use_control_master")?.as_bool())
        .unwrap_or(true)
}

/// `dbreak --mcp [--workspace <name>]`: no window; the workspace's saved
/// sources (passwords from the keychain) plus any from the environment.
/// stdout carries the protocol, so everything else goes to stderr.
pub fn run_headless(ws_name: &str) -> Result<(), String> {
    crate::env::migrate_config_dir();
    let mut sources = env_sources();
    if let Some(root) = wsp::config_root() {
        let dir = wsp::workspace_dir(&root, ws_name);
        // The workspace's settings.json, as the app reads it: today only
        // `ssh.use_control_master` matters here (AI privacy and access live
        // per source in workspace.toml and are already applied).
        if let Ok(text) = std::fs::read_to_string(dir.join("settings.json")) {
            crate::driver::ssh_system::set_use_control_master(use_control_master(&text));
        }
        let file = std::fs::read_to_string(dir.join("workspace.toml"))
            .ok()
            .and_then(|t| wsp::WorkspaceFile::from_toml(&t).ok())
            .unwrap_or_default();
        let keychain = crate::env::var_os("NO_KEYCHAIN").is_none();
        let mut secrets = Secrets::new(keychain);
        for ds in file.sources {
            // X6b: only keychain sources have a stored password; the
            // others ask on connect, which a headless server cannot.
            let password = if ds.kind.networked() && ds.password_mode.is_keychain() {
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
    for line in crate::env::take_notes() {
        eprintln!("dbreak: {line}");
    }
    let names: Vec<String> = sources.iter().map(|s| s.ds.name.clone()).collect();
    eprintln!(
        "dbreak mcp: workspace {ws_name}, {} sources: {}",
        names.len(),
        names.join(", ")
    );
    // X9 (4): proposals land in the workspace's inbox, where a running
    // DBreak picks them up (nothing is applied here).
    let store = wsp::config_root()
        .map(|root| wsp::workspace_dir(&root, ws_name).join("proposals"))
        .map(proposals::ProposalStore::with_dir)
        .unwrap_or_default();
    let db: Arc<dyn tools::Db> =
        Arc::new(backend::DbBackend::new(sources).with_proposals(Arc::new(store)));
    server::run_stdio(db, Arc::new(|l| eprintln!("{l}")))
}

/// Text for Settings → MCP: how to add DBreak to Claude Code / Desktop.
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
            format!("claude mcp add dbreak -- {exe} --mcp{ws_args}"),
        ),
        (
            "Claude Desktop (claude_desktop_config.json)",
            format!("\"dbreak\": {{ \"command\": \"{exe}\", \"args\": [\"--mcp\"{ws_json}] }}"),
        ),
    ];
    if let Some(url) = http {
        v.push((
            "Claude Code (HTTP, while the app runs)",
            format!("claude mcp add --transport http dbreak {url}"),
        ));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_reads_use_control_master_from_settings() {
        assert!(!use_control_master(
            r#"{"theme":"x","ssh":{"use_control_master":false}}"#
        ));
        assert!(use_control_master(r#"{"ssh":{"use_control_master":true}}"#));
        // Older files without the key, and broken files, keep the default.
        assert!(use_control_master(r#"{"theme":"x"}"#));
        assert!(use_control_master("not json"));
    }
}
