//! X8: DataGrip's `dataSources.xml` (shared part: name, driver, JDBC URL)
//! with `dataSources.local.xml` (per machine: user name, SSH / SSL settings)
//! and `sshConfigs.xml` (SSH hosts by id). Passwords are never in these
//! files; DataGrip keeps them in the OS keychain or KeePass, which DBreak
//! does not read.

use std::collections::HashMap;

use super::{ImportError, Imported, from_jdbc, group_from, kind_from};
use crate::workspace::{SshTunnel, SslMode};

fn doc(text: &str) -> Result<roxmltree::Document<'_>, ImportError> {
    roxmltree::Document::parse(text).map_err(|e| ImportError::Parse(format!("XML: {e}")))
}

fn child_text<'a>(n: roxmltree::Node<'a, 'a>, tag: &str) -> Option<&'a str> {
    n.children()
        .find(|c| c.has_tag_name(tag))
        .and_then(|c| c.text())
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// Per-uuid facts from `dataSources.local.xml`.
#[derive(Default)]
struct Local {
    user: Option<String>,
    ssh_id: Option<String>,
    ssl: Option<SslMode>,
}

fn locals(text: &str) -> Result<HashMap<String, Local>, ImportError> {
    let d = doc(text)?;
    let mut out = HashMap::new();
    for ds in d.descendants().filter(|n| n.has_tag_name("data-source")) {
        let Some(uuid) = ds.attribute("uuid") else {
            continue;
        };
        let mut l = Local {
            user: child_text(ds, "user-name").map(str::to_owned),
            ..Default::default()
        };
        if let Some(ssh) = ds.children().find(|c| c.has_tag_name("ssh-properties"))
            && child_text(ssh, "enabled") == Some("true")
        {
            l.ssh_id = child_text(ssh, "ssh-config-id").map(str::to_owned);
        }
        if let Some(ssl) = ds.children().find(|c| c.has_tag_name("ssl-config"))
            && child_text(ssl, "enabled") != Some("false")
        {
            l.ssl = child_text(ssl, "mode")
                .and_then(|m| SslMode::parse(&m.to_lowercase().replace('_', "-")));
        }
        out.insert(uuid.to_owned(), l);
    }
    Ok(out)
}

fn ssh_configs(text: &str) -> Result<HashMap<String, SshTunnel>, ImportError> {
    let d = doc(text)?;
    let mut out = HashMap::new();
    for c in d.descendants().filter(|n| n.has_tag_name("sshConfig")) {
        let (Some(id), Some(host)) = (c.attribute("id"), c.attribute("host")) else {
            continue;
        };
        let key = c
            .attribute("keyPath")
            .unwrap_or("")
            .replace("$USER_HOME$", "~");
        out.insert(
            id.to_owned(),
            SshTunnel {
                host: host.to_owned(),
                port: c
                    .attribute("port")
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(22),
                user: c.attribute("username").unwrap_or("").to_owned(),
                // Password / agent auth types: leave the key empty (agent).
                key_path: if c.attribute("authType") == Some("KEY_PAIR") {
                    key
                } else {
                    String::new()
                },
                ..Default::default()
            },
        );
    }
    Ok(out)
}

/// Parse `dataSources.xml` (+ the optional local and SSH files). Pure.
pub fn parse(
    shared: &str,
    local: Option<&str>,
    ssh: Option<&str>,
) -> Result<Vec<Imported>, ImportError> {
    let d = doc(shared)?;
    let locals = match local {
        Some(t) => locals(t)?,
        None => HashMap::new(),
    };
    let sshs = match ssh {
        Some(t) => ssh_configs(t)?,
        None => HashMap::new(),
    };
    let mut out = Vec::new();
    for ds in d.descendants().filter(|n| n.has_tag_name("data-source")) {
        let Some(url) = child_text(ds, "jdbc-url") else {
            continue;
        };
        let name = ds.attribute("name").unwrap_or("").to_owned();
        let driver = child_text(ds, "driver-ref").unwrap_or("");
        let Some(mut row) = from_jdbc(url) else {
            out.push(Imported {
                name,
                note: format!("skipped: {driver} is not supported"),
                ..Default::default()
            });
            continue;
        };
        if let Some(k) = kind_from(driver)
            && k != row.kind
        {
            row.kind = k;
        }
        row.name = name;
        if let Some(g) = ds.attribute("group") {
            row.group = group_from(g);
        }
        if let Some(l) = ds.attribute("uuid").and_then(|u| locals.get(u)) {
            if let Some(u) = &l.user {
                row.user = u.clone();
            }
            if let Some(s) = l.ssl {
                row.ssl = s;
            }
            if let Some(id) = &l.ssh_id {
                match sshs.get(id) {
                    Some(t) => row.ssh = Some(t.clone()),
                    None => {
                        row.note = "SSH tunnel on, but its host is not in sshConfigs.xml".into()
                    }
                }
            }
        }
        out.push(row);
    }
    if out.is_empty() {
        return Err(ImportError::Parse("no data sources in this file".into()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{Group, Kind};

    const SHARED: &str = include_str!("../../tests/fixtures/datagrip/dataSources.xml");
    const LOCAL: &str = include_str!("../../tests/fixtures/datagrip/dataSources.local.xml");
    const SSH: &str = include_str!("../../tests/fixtures/datagrip/sshConfigs.xml");

    #[test]
    fn reads_sources_users_ssh_and_ssl() {
        let rows = parse(SHARED, Some(LOCAL), Some(SSH)).expect("parse");
        assert_eq!(rows.len(), 4, "{rows:#?}");
        let shop = &rows[0];
        assert_eq!(shop.name, "shop@localhost");
        assert_eq!(shop.kind, Kind::Postgres);
        assert_eq!((shop.host.as_str(), shop.port), ("localhost", 55439));
        assert_eq!(
            (shop.user.as_str(), shop.database.as_str()),
            ("breakfast", "shop")
        );
        assert!(shop.ssh.is_none());
        let prod = &rows[1];
        assert_eq!(prod.group, Group::Prod);
        assert_eq!(prod.ssl, SslMode::VerifyFull);
        let t = prod.ssh.as_ref().expect("ssh");
        assert_eq!(
            (t.host.as_str(), t.port, t.user.as_str()),
            ("bastion.example.com", 2222, "deploy")
        );
        assert_eq!(t.key_path, "~/.ssh/id_ed25519");
        assert_eq!(rows[2].kind, Kind::Mysql);
        assert_eq!(rows[2].user, "app");
        assert!(rows[3].note.starts_with("skipped"), "{:?}", rows[3]);
    }

    #[test]
    fn works_without_the_local_file() {
        let rows = parse(SHARED, None, None).expect("parse");
        assert_eq!(rows[0].user, "");
        assert!(rows[1].ssh.is_none());
    }

    #[test]
    fn bad_xml_is_an_error() {
        assert!(parse("<project><data-source", None, None).is_err());
        assert!(parse("<project/>", None, None).is_err());
    }
}
