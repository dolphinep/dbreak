//! X8: DBeaver's `data-sources.json` (workspace `.dbeaver/` folder):
//! connections with host / port / database / provider, the SSH and SSL
//! network handlers, folders and connection types (colour, prod flag).
//!
//! **`credentials-config.json` is never read.** DBeaver encrypts it with a
//! key that is public in its source code (unless a master password is
//! set), so decrypting it would be easy — and that is exactly why DBreak
//! does not: passwords are re-entered, and the user name too when DBeaver
//! kept it only in that file.

use serde_json::Value;

use super::{ImportError, Imported, group_from, hex_color, kind_from};
use crate::workspace::{SshTunnel, SslMode};

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn port(v: &Value, k: &str) -> Option<u16> {
    match v.get(k)? {
        Value::Number(n) => n.as_u64().and_then(|n| u16::try_from(n).ok()),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn enabled(h: &Value) -> bool {
    h.get("enabled").and_then(Value::as_bool).unwrap_or(false)
}

/// Parse `data-sources.json`. Pure.
pub fn parse(text: &str) -> Result<Vec<Imported>, ImportError> {
    let root: Value =
        serde_json::from_str(text).map_err(|e| ImportError::Parse(format!("JSON: {e}")))?;
    let Some(conns) = root.get("connections").and_then(Value::as_object) else {
        return Err(ImportError::Parse("no \"connections\" in this file".into()));
    };
    let types = root.get("connection-types");
    let mut out = Vec::new();
    for c in conns.values() {
        let name = s(c, "name").unwrap_or("").to_owned();
        let provider = s(c, "provider").unwrap_or("");
        let driver = s(c, "driver").unwrap_or("");
        let cfg = c.get("configuration").unwrap_or(&Value::Null);
        let kind = kind_from(provider)
            .or_else(|| kind_from(driver))
            .or_else(|| s(cfg, "url").and_then(super::from_jdbc).map(|i| i.kind));
        let Some(kind) = kind else {
            out.push(Imported {
                name,
                note: format!("skipped: {provider} is not supported"),
                ..Default::default()
            });
            continue;
        };
        let mut row = Imported {
            name,
            kind,
            host: s(cfg, "host").unwrap_or("").to_owned(),
            port: port(cfg, "port").unwrap_or(0),
            database: s(cfg, "database").unwrap_or("").to_owned(),
            user: s(cfg, "user").unwrap_or("").to_owned(),
            ..Default::default()
        };
        if kind == crate::workspace::Kind::Sqlite {
            row.path = s(cfg, "database")
                .or_else(|| s(cfg, "url").and_then(|u| u.strip_prefix("jdbc:sqlite:")))
                .unwrap_or("")
                .to_owned();
            row.database.clear();
        } else if row.host.is_empty()
            && let Some(u) = s(cfg, "url").and_then(super::from_jdbc)
        {
            row.host = u.host;
            row.port = u.port;
            row.database = u.database;
        }
        if row.user.is_empty() && c.get("save-password").and_then(Value::as_bool) == Some(true) {
            row.note =
                "user name is kept with the password in DBeaver's credentials; type it in".into();
        }
        // Group: the connection type (dev / test / prod), else the folder.
        let ctype = s(cfg, "type").unwrap_or("");
        let tdef = types.and_then(|t| t.get(ctype));
        let tname = tdef.and_then(|t| s(t, "name")).unwrap_or(ctype);
        row.group = group_from(tname);
        if row.group == crate::workspace::Group::None {
            row.group = group_from(s(c, "folder").unwrap_or(""));
        }
        if let Some(col) = tdef.and_then(|t| s(t, "color")) {
            // White is DBeaver's "no colour".
            row.color = Some(hex_color(col))
                .filter(|c| c != "#FFFFFF")
                .unwrap_or_default();
        }
        if let Some(handlers) = cfg.get("handlers").and_then(Value::as_object) {
            for (id, h) in handlers {
                if !enabled(h) {
                    continue;
                }
                let props = h.get("properties").unwrap_or(&Value::Null);
                if id.contains("ssh") {
                    let key = s(props, "keyPath").unwrap_or("");
                    let auth = s(props, "authType").unwrap_or("");
                    row.ssh = Some(SshTunnel {
                        host: s(props, "host").unwrap_or("").to_owned(),
                        port: port(props, "port").unwrap_or(22),
                        user: s(props, "user")
                            .or_else(|| s(h, "user"))
                            .unwrap_or("")
                            .to_owned(),
                        key_path: if auth == "PUBLIC_KEY" {
                            key.to_owned()
                        } else {
                            String::new()
                        },
                        ..Default::default()
                    });
                } else if id.contains("ssl") {
                    row.ssl = s(props, "sslMode")
                        .or_else(|| s(props, "ssl.mode"))
                        .and_then(|m| SslMode::parse(&m.to_lowercase().replace('_', "-")))
                        .unwrap_or(SslMode::Require);
                }
            }
        }
        out.push(row);
    }
    if out.is_empty() {
        return Err(ImportError::Parse("no connections in this file".into()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connimport::{App, read_file};
    use crate::workspace::{Group, Kind};
    use std::path::Path;

    fn fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dbeaver/data-sources.json")
    }

    #[test]
    fn reads_connections_handlers_and_types() {
        let rows = read_file(App::DBeaver, &fixture()).expect("read");
        assert_eq!(rows.len(), 4, "{rows:#?}");
        let by = |n: &str| rows.iter().find(|r| r.name == n).expect(n);
        let local = by("breakfast local");
        assert_eq!(local.kind, Kind::Postgres);
        assert_eq!(
            (local.host.as_str(), local.port, local.database.as_str()),
            ("127.0.0.1", 55439, "breakfast")
        );
        assert_eq!(local.user, "breakfast");
        assert_eq!(local.group, Group::Dev);
        let prod = by("orders prod");
        assert_eq!(prod.group, Group::Prod);
        assert_eq!(prod.color, "#F79F81");
        assert_eq!(prod.ssl, SslMode::VerifyFull);
        let t = prod.ssh.as_ref().expect("ssh");
        assert_eq!(
            (t.host.as_str(), t.port, t.user.as_str()),
            ("jump.example.com", 22, "ops")
        );
        assert_eq!(t.key_path, "~/.ssh/id_rsa");
        assert!(prod.user.is_empty() && !prod.note.is_empty());
        let my = by("cms mysql");
        assert_eq!(my.kind, Kind::Mysql);
        assert_eq!(my.group, Group::Staging);
        let lite = by("notes file");
        assert_eq!(
            (lite.kind, lite.path.as_str()),
            (Kind::Sqlite, "/data/notes.sqlite")
        );
    }

    #[test]
    fn credentials_config_next_to_it_is_never_used() {
        // The fixture folder holds a credentials-config.json whose content
        // is a marker string; nothing imported may carry it.
        let creds = fixture().with_file_name("credentials-config.json");
        assert!(creds.exists(), "the decoy file is part of the fixture");
        let marker = std::fs::read_to_string(&creds).expect("decoy");
        assert!(marker.contains("DECOY"));
        let rows = read_file(App::DBeaver, &fixture()).expect("read");
        let dump = format!("{rows:?}");
        assert!(!dump.contains("DECOY"), "{dump}");
        assert!(!dump.contains("decoy-password"), "{dump}");
        for r in &rows {
            assert_eq!(
                r.to_source("x".into()).password_mode,
                crate::workspace::PasswordMode::Ask
            );
        }
    }

    #[test]
    fn credentials_config_picked_by_hand_is_refused() {
        // Review W4: the file picker can hand in any path; DBeaver's password
        // file is refused by name (any case) without being opened.
        let creds = fixture().with_file_name("credentials-config.json");
        let e = read_file(App::DBeaver, &creds).expect_err("refused");
        let msg = e.to_string();
        assert!(msg.contains("never opens"), "{msg}");
        assert!(!msg.contains("DECOY"), "{msg}");
        let upper = creds.with_file_name("Credentials-Config.JSON");
        for (app, path) in [(App::DBeaver, &upper), (App::TablePlus, &creds)] {
            let e = read_file(app, path).expect_err("refused").to_string();
            assert!(e.contains("never opens"), "{e}");
        }
    }

    #[test]
    fn not_a_dbeaver_file() {
        assert!(parse("{}").is_err());
        assert!(parse("[").is_err());
    }
}
