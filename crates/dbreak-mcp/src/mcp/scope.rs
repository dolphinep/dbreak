//! X17 (P3): what one named HTTP client may use. [`ScopedDb`] wraps the
//! server's backend for a request that carried a client's token: sources
//! outside the client's list look `hidden` (every tool answers as for a
//! missing source), and the client's Act ceiling lowers each source's own.
//! The tool layer's gates (`see_gate`, `propose_change`) do the rest, so a
//! scoped call takes the same path as any other.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::driver::{Dialect, Page, TableInfo};
use crate::workspace::AgentSee;
use dbreak_config::mcp_clients::{McpClient, McpClients};

use super::McpResult;
use super::tools::{Db, OpenSession, SessionClose, SourceInfo, unknown_source};

pub struct ScopedDb {
    pub inner: Arc<dyn Db>,
    pub client: Arc<McpClient>,
}

impl ScopedDb {
    fn adjust(&self, mut i: SourceInfo) -> SourceInfo {
        let allowed = self.client.allows(&i.id);
        if !allowed {
            i.see = AgentSee::Hidden;
        }
        if let Some(cap) = self.client.act {
            i.act = i.act.min(cap);
            // X17 (P4): a session grant never lifts the client's own limit.
            if let Some(g) = &mut i.granted {
                g.act = g.act.min(cap);
            }
        }
        i
    }

    /// A source the client may not use, or one that does not resolve at
    /// all while the client has a list, answers like a missing source.
    fn check(&self, source: &str) -> McpResult<()> {
        match self.source_info(source) {
            Some(i) if i.see == AgentSee::Hidden => Err(unknown_source(self, source).into()),
            None if self.client.sources.is_some() => Err(unknown_source(self, source).into()),
            _ => Ok(()),
        }
    }
}

impl Db for ScopedDb {
    fn sources(&self) -> Vec<SourceInfo> {
        self.inner
            .sources()
            .into_iter()
            .map(|i| self.adjust(i))
            .collect()
    }

    fn source_info(&self, name: &str) -> Option<SourceInfo> {
        self.inner.source_info(name).map(|i| self.adjust(i))
    }

    fn databases(&self, server: &str) -> McpResult<Vec<SourceInfo>> {
        self.check(server)?;
        Ok(self
            .inner
            .databases(server)?
            .into_iter()
            .map(|i| self.adjust(i))
            .collect())
    }

    fn dialect(&self, source: &str) -> McpResult<&'static dyn Dialect> {
        self.check(source)?;
        self.inner.dialect(source)
    }

    fn tables(&self, source: &str) -> McpResult<Vec<TableInfo>> {
        self.check(source)?;
        self.inner.tables(source)
    }

    fn query(&self, source: &str, sql: &str, limit: usize) -> McpResult<Page> {
        self.check(source)?;
        self.inner.query(source, sql, limit)
    }

    fn proposals(&self) -> Option<&super::proposals::ProposalStore> {
        self.inner.proposals()
    }

    fn audit(&self) -> Option<&super::audit::AuditLog> {
        self.inner.audit()
    }

    fn close_idle(&self) -> usize {
        self.inner.close_idle()
    }

    fn open_sessions(&self) -> Vec<OpenSession> {
        self.inner.open_sessions()
    }

    fn close_session(&self, id: &str) -> SessionClose {
        self.inner.close_session(id)
    }
}

/// X17 (P3): `dbreak --mcp --client <name>`: the live client of that name
/// (ignoring case). stdio needs no token: the client's own config starts
/// the process.
pub fn client_named(dir: &std::path::Path, name: &str) -> McpResult<McpClient> {
    McpClients::load(dir)
        .clients
        .into_iter()
        .find(|c| !c.revoked && c.name.eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| {
            format!("no MCP client `{name}` in this workspace (Settings -> MCP -> clients)").into()
        })
}

/// The HTTP server's view of `<ws>/mcp-clients.toml`, read on every
/// request (a small file; a revoke applies at once), and which client each
/// MCP session started with.
pub struct ClientAuth {
    dir: PathBuf,
    /// Refuse requests without a token.
    require: AtomicBool,
    /// `Mcp-Session-Id` -> the client id it was opened with (`None` = no
    /// token). A session is never used by another token, or without one.
    sessions: Mutex<HashMap<String, (u64, Option<String>)>>,
}

/// Sessions remembered; the oldest is forgotten first (its client gets a
/// 404 and starts a new one).
const MAX_SESSIONS: usize = 256;

/// Whose session a request names.
#[derive(Debug, PartialEq, Eq)]
pub enum SessionIs {
    Yours,
    /// Opened with another token (or without one, or with one).
    Another,
    /// Never opened here, or ended.
    Unknown,
}

/// Why a request was turned away.
#[derive(Debug, PartialEq, Eq)]
pub enum Denied {
    /// A token that is not (or no longer) a client's.
    BadToken,
    /// No token while one is required.
    NoToken,
}

impl ClientAuth {
    pub fn new(dir: PathBuf, require: bool) -> Self {
        Self {
            dir,
            require: AtomicBool::new(require),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_require(&self, on: bool) {
        self.require.store(on, Ordering::Relaxed);
    }

    /// The client of a request's `Authorization` header (`None` = no token,
    /// allowed while tokens are not required). A header that is there but
    /// is not `Bearer <token>` (any case) is refused, never read as none.
    pub fn check(&self, authorization: Option<&[u8]>) -> Result<Option<Arc<McpClient>>, Denied> {
        let Some(raw) = authorization else {
            return if self.require.load(Ordering::Relaxed) {
                Err(Denied::NoToken)
            } else {
                Ok(None)
            };
        };
        let token = std::str::from_utf8(raw)
            .ok()
            .and_then(|v| v.trim().split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, t)| t.trim())
            .ok_or(Denied::BadToken)?;
        McpClients::load(&self.dir)
            .find(token)
            .cloned()
            .map(|c| Some(Arc::new(c)))
            .ok_or(Denied::BadToken)
    }

    /// Session `sid` as seen by `client`.
    pub fn session(&self, sid: &str, client: Option<&McpClient>) -> SessionIs {
        match self.lock().get(sid) {
            None => SessionIs::Unknown,
            Some((_, owner)) if owner.as_deref() == client.map(|c| c.id.as_str()) => {
                SessionIs::Yours
            }
            Some(_) => SessionIs::Another,
        }
    }

    /// Remember who opened session `sid` (from the initialize response).
    pub fn bind_session(&self, sid: &str, client: Option<&McpClient>) {
        let mut map = self.lock();
        if map.contains_key(sid) {
            return;
        }
        if map.len() >= MAX_SESSIONS
            && let Some(old) = map
                .iter()
                .min_by_key(|(_, (n, _))| *n)
                .map(|(k, _)| k.clone())
        {
            map.remove(&old);
        }
        let n = map.values().map(|(n, _)| n + 1).max().unwrap_or(0);
        map.insert(sid.to_owned(), (n, client.map(|c| c.id.clone())));
    }

    /// The client ended session `sid`.
    pub fn end_session(&self, sid: &str) {
        self.lock().remove(sid);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (u64, Option<String>)>> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Authorization header: any-case `Bearer`, and a header that is
    /// there but unreadable is refused, never taken as no token.
    #[test]
    fn auth_header_forms() {
        let dir = std::env::temp_dir().join(format!("dbreak-auth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = McpClients::default();
        let t = c.add("A", None, None).unwrap();
        c.save(&dir).unwrap();
        let auth = ClientAuth::new(dir.clone(), false);
        let ok = |h: String| {
            auth.check(Some(h.as_bytes()))
                .map(|c| c.map(|c| c.name.clone()))
        };
        assert_eq!(ok(format!("Bearer {t}")), Ok(Some("A".into())));
        assert_eq!(ok(format!("bearer {t}")), Ok(Some("A".into())));
        assert_eq!(ok(format!("BEARER  {t} ")), Ok(Some("A".into())));
        assert_eq!(ok(t.clone()), Err(Denied::BadToken));
        assert_eq!(ok(format!("Basic {t}")), Err(Denied::BadToken));
        assert_eq!(ok("Bearer".into()), Err(Denied::BadToken));
        assert_eq!(
            auth.check(Some(&[0xff, 0xfe])).err(),
            Some(Denied::BadToken)
        );
        assert_eq!(auth.check(None).ok(), Some(None));
        auth.set_require(true);
        assert_eq!(auth.check(None).err(), Some(Denied::NoToken));
        // Sessions: bound once, to the first caller.
        let a = c.clients[0].clone();
        auth.bind_session("s1", Some(&a));
        auth.bind_session("s1", None);
        assert_eq!(auth.session("s1", Some(&a)), SessionIs::Yours);
        assert_eq!(auth.session("s1", None), SessionIs::Another);
        // Review G-17: a made-up id is no session, and one that ended is gone.
        assert_eq!(auth.session("unknown", None), SessionIs::Unknown);
        for i in 0..2 * MAX_SESSIONS {
            auth.bind_session(&format!("n{i}"), None);
        }
        assert_eq!(auth.lock().len(), MAX_SESSIONS);
        assert_eq!(auth.session("s1", Some(&a)), SessionIs::Unknown);
        auth.end_session("n511");
        assert_eq!(auth.session("n511", None), SessionIs::Unknown);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
