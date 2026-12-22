//! X17 (P3): named MCP clients of the in-app HTTP server, `<ws>/mcp-clients.toml`.
//!
//! Each client has a bearer token, the data sources it may use (all when
//! missing) and a ceiling on what its agent may do (below the sources' own
//! setting, never above). The file keeps only the token's SHA-256: the
//! token itself is shown once when the client is made, and is not stored
//! anywhere (not in settings.json, not in the keychain). A lost token is
//! replaced by making a new one. The file is 0600 and written whole
//! (temp file + rename).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::workspace::AgentAct;

/// The file in the workspace folder.
pub const FILE: &str = "mcp-clients.toml";
/// Tokens start with this (easy to spot in a config file or a scanner).
pub const TOKEN_PREFIX: &str = "dbk_";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpClient {
    pub id: String,
    pub name: String,
    /// Hex SHA-256 of the token.
    pub token_sha256: String,
    /// The data sources (by id, so a rename keeps them and a new source
    /// with an old name does not join) this client may use; missing = all.
    /// A server source's databases (`<server id>/<db>`) come with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<Vec<String>>,
    /// The most this client's agent may do; missing = the sources' own
    /// setting. Never raises a source's own Act.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub act: Option<AgentAct>,
    /// RFC 3339.
    pub created: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub revoked: bool,
}

impl McpClient {
    /// The client may use the source with id `id` (a database
    /// `<server id>/<db>` goes with its server). Exact ids only.
    pub fn allows(&self, id: &str) -> bool {
        let Some(list) = &self.sources else {
            return true;
        };
        let server = crate::workspace::split_child_id(id).map(|(p, _)| p);
        list.iter().any(|s| s == id || Some(s.as_str()) == server)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpClients {
    #[serde(default, rename = "client")]
    pub clients: Vec<McpClient>,
}

impl McpClients {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join(FILE)
    }

    /// The clients in `dir`; none when the file is missing or unreadable
    /// (logged).
    pub fn load(dir: &Path) -> Self {
        let path = Self::path(dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("{}: {e}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let body = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        write_private(dir, FILE, &body)
    }

    /// A live client already has this name (ignoring case).
    pub fn name_taken(&self, name: &str) -> bool {
        self.clients
            .iter()
            .any(|c| !c.revoked && c.name.eq_ignore_ascii_case(name.trim()))
    }

    /// Add a client named `name`; returns the token (the only time it
    /// exists outside the client's own config).
    pub fn add(
        &mut self,
        name: &str,
        sources: Option<Vec<String>>,
        act: Option<AgentAct>,
    ) -> std::io::Result<String> {
        let token = new_token()?;
        let id = format!("c{}", &hash(&token)[..10]);
        self.clients.push(McpClient {
            id,
            name: name.trim().to_owned(),
            token_sha256: hash(&token),
            sources,
            act,
            created: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            revoked: false,
        });
        Ok(token)
    }

    /// The live (not revoked) client `token` belongs to.
    pub fn find(&self, token: &str) -> Option<&McpClient> {
        let h = hash(token.trim());
        self.clients
            .iter()
            .find(|c| !c.revoked && same(c.token_sha256.as_bytes(), h.as_bytes()))
    }

    /// Any client at all (revoked ones count: the user set clients up).
    pub fn any(&self) -> bool {
        !self.clients.is_empty()
    }
}

/// Write `body` to `dir/file` whole: a 0600 temp file, synced, then renamed
/// over the old one (X17: the clients and grants files).
pub(crate) fn write_private(dir: &Path, file: &str, body: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(file);
    let tmp = dir.join(format!(".{file}.{}.tmp", std::process::id()));
    {
        use std::io::Write as _;
        // A leftover (or planted) temp file is removed first, and the new one
        // must be created here: never written through a symlink, always 0600.
        std::fs::remove_file(&tmp).ok();
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp)?;
        f.write_all(body.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &path).inspect_err(|_| {
        std::fs::remove_file(&tmp).ok();
    })
}

/// `dbk_` + 32 random bytes as hex.
pub fn new_token() -> std::io::Result<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| std::io::Error::other(e.to_string()))?;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("{TOKEN_PREFIX}{hex}"))
}

/// Hex SHA-256.
pub fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// Constant-time equality.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dbreak-clients-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn tokens_are_found_by_hash_and_never_written() {
        let dir = temp("rt");
        let mut c = McpClients::default();
        let a = c
            .add("Cursor", Some(vec!["dev".into()]), Some(AgentAct::Read))
            .unwrap();
        let b = c.add("Claude Desktop", None, None).unwrap();
        assert!(a.starts_with(TOKEN_PREFIX) && a.len() == 4 + 64);
        assert_ne!(a, b);
        c.save(&dir).unwrap();
        let text = std::fs::read_to_string(McpClients::path(&dir)).unwrap();
        assert!(!text.contains(&a) && !text.contains(&b), "{text}");
        assert!(!text.contains(&a[4..]), "no token body either");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(McpClients::path(&dir))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let back = McpClients::load(&dir);
        assert_eq!(back, c);
        assert_eq!(back.find(&a).map(|c| c.name.as_str()), Some("Cursor"));
        assert_eq!(
            back.find(&format!("{a}\n")).map(|c| c.name.as_str()),
            Some("Cursor")
        );
        assert!(back.find("dbk_nope").is_none());
        let mut revoked = back.clone();
        revoked.clients[0].revoked = true;
        assert!(revoked.find(&a).is_none());
        assert!(revoked.find(&b).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scope_covers_a_servers_databases() {
        let mut c = McpClients::default();
        c.add("x", Some(vec!["srv".into(), "dev".into()]), None)
            .unwrap();
        let x = &c.clients[0];
        assert!(x.allows("dev") && x.allows("srv/shop"));
        // Ids are exact: another case or a lookalike name is another source.
        assert!(!x.allows("DEV") && !x.allows("srv / shop") && !x.allows("prod"));
        assert!(!x.allows("prod/srv") && !x.allows("devx"));
        assert!(c.name_taken("X") && !c.name_taken("y"));
        c.add("all", None, None).unwrap();
        assert!(c.clients[1].allows("anything"));
    }
}
