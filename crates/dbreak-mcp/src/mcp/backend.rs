//! [`Db`] over the real drivers: one read-only session per data source,
//! opened on first use and kept while it is used: at most
//! [`MAX_SESSIONS`] stay open (the least recently used closes first), and
//! one unused for [`SESSION_IDLE`] closes at the next request. Calls are
//! serialised per source (one statement at a time, like a console); calls
//! on different sources run side by side.
//!
//! X12: a server source (PostgreSQL / MySQL saved without a database) also
//! answers for each of its databases, `<server> / <db>` or
//! `<server id>/<db>`: a source of its own made on the fly
//! ([`DataSource::child`]: every setting and the password of the server)
//! with its own session, opened lazily and kept like any other.

use super::McpResult;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::tools::{Db, SessionClose, SourceInfo};
use crate::driver::{
    self as db, ConnectionInfo, DbHandle, Dialect, Page, Request, Response, RunMode, TableInfo,
};
use crate::workspace::{self as wsp, DataSource, Group};
use dbreak_config::mcp_grants::{McpGrant, McpGrants};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const QUERY_TIMEOUT: Duration = Duration::from_secs(60);

/// Sessions kept open at most; the least recently used closes first.
pub const MAX_SESSIONS: usize = 8;
/// A session unused this long closes (checked on each request and, X15
/// (A3), by [`Db::close_idle`] on a timer).
pub const SESSION_IDLE: Duration = Duration::from_secs(10 * 60);

struct Session {
    db: DbHandle,
    tables: Option<Vec<TableInfo>>,
    /// A request got no answer in time: the session is not used again.
    timed_out: bool,
}

impl Session {
    /// The next response, or `None` (and no further use) after
    /// [`QUERY_TIMEOUT`].
    fn next(&mut self) -> Option<Response> {
        let r = self.db.recv_timeout(QUERY_TIMEOUT);
        self.timed_out |= r.is_none();
        r
    }
}

/// One source's place in the pool; its session is locked for a whole call.
struct Slot {
    /// X15 (A4): the source's name, for the connections popup.
    name: String,
    /// `None` until connected.
    session: Mutex<Option<Session>>,
    /// The handle's state as last seen, for the popup while a call runs.
    last: Mutex<Option<db::HandleInfo>>,
}

impl Slot {
    fn busy(&self) -> bool {
        matches!(
            self.session.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        )
    }

    /// The handle's state (never waits); `None` = not connected yet.
    fn info(&self) -> Option<db::HandleInfo> {
        let mut last = lock(&self.last);
        if let Ok(s) = self.session.try_lock() {
            *last = s.as_ref().map(|s| s.db.info());
        }
        last.clone()
    }
}

/// A poisoned lock (a call panicked) is still usable: a session that call
/// left half-way answers with an error at worst.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Drop for Session {
    fn drop(&mut self) {
        // Close the connection (and its tunnel); the worker ends when the
        // handle goes.
        self.db.send(Request::Disconnect);
    }
}

/// Open sessions by source id with their last use: at most `cap`, none
/// idle longer than `idle`. Pure bookkeeping; dropping a value closes it.
struct Pool<T> {
    items: HashMap<String, (T, Instant)>,
    cap: usize,
    idle: Duration,
}

impl<T> Pool<T> {
    fn new(cap: usize, idle: Duration) -> Self {
        Self {
            items: HashMap::new(),
            cap: cap.max(1),
            idle,
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg(test)]
    fn contains(&self, key: &str) -> bool {
        self.items.contains_key(key)
    }

    fn remove(&mut self, key: &str) -> Option<T> {
        self.items.remove(key).map(|(v, _)| v)
    }

    fn iter(&self) -> impl Iterator<Item = (&String, &T)> {
        self.items.iter().map(|(k, (v, _))| (k, v))
    }

    /// Take out the values unused for longer than `idle` at `now`.
    fn expire(&mut self, now: Instant) -> Vec<(String, T)> {
        let old: Vec<String> = self
            .items
            .iter()
            .filter(|(_, (_, used))| now.saturating_duration_since(*used) > self.idle)
            .map(|(k, _)| k.clone())
            .collect();
        old.into_iter()
            .filter_map(|k| self.items.remove(&k).map(|(v, _)| (k, v)))
            .collect()
    }

    /// The value for `key`, marked used at `now`.
    fn get_mut(&mut self, key: &str, now: Instant) -> Option<&mut T> {
        let (v, used) = self.items.get_mut(key)?;
        *used = now;
        Some(v)
    }

    /// Add `v` used at `now`; takes out the least recently used values
    /// beyond `cap` (never `v` itself).
    fn insert(&mut self, key: String, v: T, now: Instant) -> Vec<(String, T)> {
        self.items.insert(key.clone(), (v, now));
        let mut out = Vec::new();
        while self.items.len() > self.cap {
            let Some(lru) = self
                .items
                .iter()
                .filter(|(k, _)| **k != key)
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((v, _)) = self.items.remove(&lru) {
                out.push((lru, v));
            }
        }
        out
    }
}

/// A data source with the password it connects with (kept in memory only,
/// never sent to an MCP client or logged). Empty for a Save-mode source
/// whose password is looked up on first connect ([`PasswordLookup`]).
pub struct Source {
    pub ds: DataSource,
    pub password: String,
}

/// Review S1: reads a Save-mode source's password from the store (keychain)
/// by source id, called only when that source connects, never at start.
pub type PasswordLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// X17 (P4): the grants file of one workspace. Read on every lookup (a
/// few hundred bytes): no cache can then keep a revoked or lowered grant
/// alive on a file system with coarse modification times.
struct Grants {
    dir: std::path::PathBuf,
    /// Review W9: the server source whose grants the backend's one source
    /// (a database of it) shares, when the server itself is not in it.
    server: Option<String>,
}

impl Grants {
    fn active(&self, id: &str, server: Option<&str>, now: i64) -> Option<McpGrant> {
        if !McpGrants::path(&self.dir).exists() {
            return None;
        }
        McpGrants::load(&self.dir)
            .active_in(id, server, now)
            .cloned()
    }
}

pub struct DbBackend {
    sources: Vec<Source>,
    proposals: Option<Arc<super::proposals::ProposalStore>>,
    /// X17 (P1): where every tool call is written.
    audit: Option<Arc<super::audit::AuditLog>>,
    password_lookup: Option<PasswordLookup>,
    /// X17 (P4): the workspace folder whose `mcp-grants.toml` raises what
    /// agents may do for a while; none = no grants (tests, previews).
    grants: Option<Grants>,
    sessions: Mutex<Pool<Arc<Slot>>>,
    next_id: Mutex<u64>,
}

impl DbBackend {
    pub fn new(sources: Vec<Source>) -> Self {
        Self {
            sources,
            proposals: None,
            audit: None,
            password_lookup: None,
            grants: None,
            sessions: Mutex::new(Pool::new(MAX_SESSIONS, SESSION_IDLE)),
            next_id: Mutex::new(1),
        }
    }

    /// X15 (A3): close sessions unused this long instead of
    /// [`SESSION_IDLE`] (tests).
    pub fn with_idle(self, idle: Duration) -> Self {
        if let Ok(mut p) = self.sessions.lock() {
            p.idle = idle;
        }
        self
    }

    /// X15 (A3): [`Db::close_idle`] as of `now` (tests pass a later clock).
    /// A session a call is using stays open until that call is done.
    pub fn close_idle_at(&self, now: Instant) -> usize {
        let mut pool = lock(&self.sessions);
        let gone = pool.expire(now);
        for (id, _closed) in &gone {
            tracing::debug!(
                "MCP session {id}: closed after {} s idle",
                pool.idle.as_secs()
            );
        }
        gone.len()
    }

    /// X15 review R14: whether a call is using a session right now.
    pub fn is_busy(&self) -> bool {
        lock(&self.sessions).iter().any(|(_, s)| s.busy())
    }

    /// X9 (4): where `propose_change` puts its proposals.
    pub fn with_proposals(mut self, store: Arc<super::proposals::ProposalStore>) -> Self {
        self.proposals = Some(store);
        self
    }

    /// X17 (P1): write every tool call to `log`.
    pub fn with_audit(mut self, log: Arc<super::audit::AuditLog>) -> Self {
        self.audit = Some(log);
        self
    }

    /// X17 (P4): honour the session grants in `dir`'s `mcp-grants.toml`
    /// (read on every call, so a grant or its revoke in the app applies to
    /// the next one).
    pub fn with_grants(mut self, dir: std::path::PathBuf) -> Self {
        self.grants = Some(Grants { dir, server: None });
        self
    }

    /// Review W9: this backend holds one database of server source `id`
    /// only (the Assistant's); a grant on the server covers it.
    pub fn with_grant_server(mut self, id: Option<String>) -> Self {
        if let Some(g) = &mut self.grants {
            g.server = id;
        }
        self
    }

    /// Review S1: where a Save-mode source without a password in memory
    /// gets one, on its first connect (`dbreak --mcp`).
    pub fn with_password_lookup(mut self, lookup: PasswordLookup) -> Self {
        self.password_lookup = Some(lookup);
        self
    }

    /// The password `src` connects with: the one in memory, else (Save mode,
    /// networked) the store through the lookup, else none. Called only on
    /// connect.
    fn password(&self, src: &Source) -> String {
        if !src.password.is_empty() {
            return src.password.clone();
        }
        let mode = crate::secrets::lookup(&src.ds.password_mode, src.ds.kind.networked(), None);
        match (&self.password_lookup, mode) {
            (Some(f), crate::secrets::Lookup::Keychain) => f(&src.ds.id).unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// The source `name` names and the saved source it belongs to (itself,
    /// or for a database of a server source the server, whose password it
    /// uses): exact name, then ignoring ASCII case, then X12
    /// `<server> / <db>` / `<server id>/<db>`.
    fn resolve(&self, name: &str) -> McpResult<(DataSource, &Source)> {
        if let Some(s) = self.sources.iter().find(|s| s.ds.name == name).or_else(|| {
            self.sources
                .iter()
                .find(|s| s.ds.name.eq_ignore_ascii_case(name))
        }) {
            return Ok((s.ds.clone(), s));
        }
        if let Some((s, db)) = self
            .sources
            .iter()
            .find_map(|s| child_database(&s.ds, name).map(|db| (s, db)))
        {
            return Ok((s.ds.child(db), s));
        }
        // X17 (P2): only listed sources are offered.
        let names: Vec<&str> = self
            .sources
            .iter()
            .filter(|s| s.ds.agent_see().listed() && wsp::split_child_id(&s.ds.id).is_none())
            .map(|s| s.ds.name.as_str())
            .collect();
        Err(format!("no data source `{name}` (have: {})", names.join(", ")).into())
    }

    /// What MCP clients see of `ds`.
    fn info(&self, ds: &DataSource) -> SourceInfo {
        // A database of a server source: made here (`<id>/<db>`), or by the
        // app, which serves the databases it opened as sources of their own.
        let parent = wsp::split_child_id(&ds.id).and_then(|(pid, _)| {
            self.sources
                .iter()
                .find(|s| s.ds.id == pid)
                .map(|s| s.ds.name.clone())
        });
        // X17 (P4): only a database of a server source in this backend
        // inherits the server's grant.
        let granted = self.grants.as_ref().and_then(|g| {
            let server = parent
                .as_ref()
                .and_then(|_| wsp::split_child_id(&ds.id).map(|(p, _)| p))
                .or(g.server.as_deref());
            g.active(&ds.id, server, dbreak_config::mcp_grants::now())
        });
        // X15 (C1): only a server source filters its databases.
        let shown = ds
            .databases
            .clone()
            .filter(|_| parent.is_none() && ds.server_level());
        SourceInfo {
            name: ds.name.clone(),
            id: ds.id.clone(),
            server: parent.is_none() && ds.server_level(),
            parent,
            engine: ds.kind.label(),
            database: if ds.kind.networked() {
                ds.database.clone()
            } else {
                crate::workspace::file_label(&ds.path)
            },
            group: match ds.group {
                Group::None => String::new(),
                g => g.label().to_owned(),
            },
            read_only: ds.guarded(),
            access: ds.access().label().to_owned(),
            mode: ds.access(),
            privacy: ds.ai_privacy(),
            shown,
            see: ds.agent_see(),
            act: ds.agent_act_setting(),
            granted,
        }
    }

    /// Run `f` with the (connected) session of `name`. Only that source's
    /// session is held meanwhile: a slow query or connect on one source
    /// never keeps calls on the others waiting.
    fn with_session<T>(
        &self,
        name: &str,
        f: impl FnOnce(&mut Session) -> McpResult<T>,
    ) -> McpResult<T> {
        let (ds, owner) = self.resolve(name)?;
        let slot = self.slot(&ds);
        let mut held = lock(&slot.session);
        if held.is_none() {
            match self.connect(&ds, owner) {
                Ok(s) => *held = Some(s),
                Err(e) => {
                    drop(held);
                    self.forget(&ds.id, &slot);
                    return Err(e);
                }
            }
        }
        let s = held.as_mut().ok_or("session closed while opening")?;
        *lock(&slot.last) = Some(s.db.info());
        let r = f(s);
        if s.timed_out {
            // Its late answer would be read as the next call's.
            *held = None;
            drop(held);
            self.forget(&ds.id, &slot);
        }
        r
    }

    /// The slot of `ds`, made when there is none, marked used now.
    fn slot(&self, ds: &DataSource) -> Arc<Slot> {
        let mut pool = lock(&self.sessions);
        let now = Instant::now();
        for (id, _closed) in pool.expire(now) {
            tracing::debug!(
                "MCP session {id}: closed after {} s idle",
                pool.idle.as_secs()
            );
        }
        if let Some(s) = pool.get_mut(&ds.id, now) {
            return Arc::clone(s);
        }
        let slot = Arc::new(Slot {
            name: ds.name.clone(),
            session: Mutex::new(None),
            last: Mutex::new(None),
        });
        for (id, _closed) in pool.insert(ds.id.clone(), Arc::clone(&slot), now) {
            tracing::debug!("MCP session {id}: closed ({MAX_SESSIONS} open at most)");
        }
        slot
    }

    /// Take `slot` out of the pool, unless another took its place.
    fn forget(&self, id: &str, slot: &Arc<Slot>) {
        let mut pool = lock(&self.sessions);
        if pool.iter().any(|(k, s)| k == id && Arc::ptr_eq(s, slot)) {
            pool.remove(id);
        }
    }

    fn connect(&self, ds: &DataSource, owner: &Source) -> McpResult<Session> {
        let handle = DbHandle::spawn(|| {});
        let mut info = ConnectionInfo::from_source(ds, self.password(owner));
        // MCP never writes: the session itself is read-only.
        info.read_only = true;
        handle.send(Request::Connect(info));
        loop {
            match handle.recv_timeout(CONNECT_TIMEOUT) {
                Some(Response::Connected(_)) => {
                    return Ok(Session {
                        db: handle,
                        tables: None,
                        timed_out: false,
                    });
                }
                Some(Response::ConnectError(e)) => {
                    return Err(format!("{}: cannot connect: {e}", ds.name).into());
                }
                Some(_) => continue,
                None => return Err(format!("{}: connect timed out", ds.name).into()),
            }
        }
    }

    fn id(&self) -> u64 {
        let mut n = self.next_id.lock().unwrap_or_else(|e| e.into_inner());
        *n += 1;
        *n
    }
}

impl Db for DbBackend {
    fn proposals(&self) -> Option<&super::proposals::ProposalStore> {
        self.proposals.as_deref()
    }

    fn audit(&self) -> Option<&super::audit::AuditLog> {
        self.audit.as_deref()
    }

    fn close_idle(&self) -> usize {
        self.close_idle_at(Instant::now())
    }

    fn open_sessions(&self) -> Vec<super::tools::OpenSession> {
        let mut out: Vec<_> = lock(&self.sessions)
            .iter()
            .filter_map(|(id, s)| {
                Some(super::tools::OpenSession {
                    id: id.clone(),
                    name: s.name.clone(),
                    info: s.info()?,
                })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    fn close_session(&self, id: &str) -> SessionClose {
        let mut pool = lock(&self.sessions);
        // X15 review R14: never wait for a call in progress (the UI thread).
        if pool.iter().any(|(k, s)| k == id && s.busy()) {
            return SessionClose::Busy;
        }
        match pool.remove(id) {
            Some(_closed) => SessionClose::Closed,
            None => SessionClose::NotOpen,
        }
    }

    fn sources(&self) -> Vec<SourceInfo> {
        self.sources.iter().map(|s| self.info(&s.ds)).collect()
    }

    fn source_info(&self, name: &str) -> Option<SourceInfo> {
        self.resolve(name).ok().map(|(ds, _)| self.info(&ds))
    }

    fn databases(&self, server: &str) -> McpResult<Vec<SourceInfo>> {
        let (ds, _) = self.resolve(server)?;
        if !ds.server_level() || wsp::split_child_id(&ds.id).is_some() {
            return Err(format!("{}: not a server source (it has a database)", ds.name).into());
        }
        let list = self.with_session(server, |s| {
            s.db.send(Request::ListDatabases);
            loop {
                match s.next() {
                    Some(Response::Databases(r)) => return r.map_err(Into::into),
                    Some(Response::Error { message, .. }) => return Err(message.into()),
                    Some(_) => continue,
                    None => return Err("listing databases timed out".into()),
                }
            }
        })?;
        Ok(list.iter().map(|d| self.info(&ds.child(&d.name))).collect())
    }

    fn dialect(&self, source: &str) -> McpResult<&'static dyn Dialect> {
        Ok(db::dialect(self.resolve(source)?.0.kind))
    }

    fn tables(&self, source: &str) -> McpResult<Vec<TableInfo>> {
        self.with_session(source, |s| {
            if let Some(t) = &s.tables {
                return Ok(t.clone());
            }
            s.db.send(Request::LoadSchema);
            loop {
                match s.next() {
                    Some(Response::Schema(t)) => {
                        s.tables = Some(t.clone());
                        return Ok(t);
                    }
                    Some(Response::Error { message, .. }) => return Err(message.into()),
                    Some(_) => continue,
                    None => return Err("schema load timed out".into()),
                }
            }
        })
    }

    fn query(&self, source: &str, sql: &str, limit: usize) -> McpResult<Page> {
        let id = self.id();
        let reassert = self.resolve(source)?.0.kind == crate::workspace::Kind::Postgres;
        self.with_session(source, |s| {
            if reassert {
                // Review #3: a statement can switch the session default off
                // (`select set_config('default_transaction_read_only', …)`,
                // also spelled as a quoted or U& identifier the text check
                // cannot see); set it again before every query, so the
                // transaction this query starts is read-only whatever ran
                // before it.
                s.db.send(Request::SetReadOnly(true));
                loop {
                    match s.next() {
                        Some(Response::Tx { .. }) => break,
                        Some(Response::Error { message, .. }) => {
                            return Err(
                                format!("cannot keep the session read-only: {message}").into()
                            );
                        }
                        Some(_) => continue,
                        None => return Err("read-only reset timed out".into()),
                    }
                }
            }
            s.db.send(Request::Run {
                id,
                sql: sql.to_owned(),
                params: Vec::new(),
                offset: 0,
                page_size: limit,
                // Stream: DBreak stops reading after `limit` rows; the SQL is
                // sent exactly as checked, no LIMIT is added to it.
                mode: RunMode::Stream,
            });
            loop {
                match s.next() {
                    Some(Response::Rows { id: i, page, .. }) if i == id => {
                        if !page.precise {
                            // More rows exist: cancel / drain the open cursor
                            // so the session is free for the next call.
                            s.db.send(Request::CloseCursor);
                        }
                        return Ok(page);
                    }
                    Some(Response::Affected { id: i, .. }) if i == id => {
                        return Err("the statement returned no rows".into());
                    }
                    Some(Response::Error {
                        id: Some(i),
                        message,
                        ..
                    }) if i == id => return Err(message.into()),
                    Some(Response::Error {
                        id: None, message, ..
                    }) => return Err(message.into()),
                    Some(_) => continue,
                    None => {
                        s.db.cancel();
                        return Err(format!("timed out after {} s", QUERY_TIMEOUT.as_secs()).into());
                    }
                }
            }
        })
    }
}

/// X12: the database `name` asks for when it names one of server source
/// `server`: `<server name> / <db>` (the name `list_sources` gives; spaces
/// around the slash optional, name matched ignoring ASCII case) or
/// `<server id>/<db>`. `None` when `server` is not a server source or the
/// name is not one of its databases.
fn child_database<'a>(server: &DataSource, name: &'a str) -> Option<&'a str> {
    if !server.server_level() || wsp::split_child_id(&server.id).is_some() {
        return None;
    }
    let rest = strip_prefix_ascii_ci(name, &server.name)
        .and_then(|r| r.trim_start().strip_prefix('/'))
        .or_else(|| name.strip_prefix(server.id.as_str())?.strip_prefix('/'))?;
    Some(rest.trim()).filter(|d| !d.is_empty())
}

/// `s` without the leading `prefix`, compared ignoring ASCII case.
fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{Kind, PasswordMode};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn src(id: &str, kind: Kind, mode: PasswordMode, password: &str) -> Source {
        Source {
            ds: DataSource {
                id: id.into(),
                name: id.into(),
                kind,
                password_mode: mode,
                ..Default::default()
            },
            password: password.into(),
        }
    }

    /// A stand-in session that counts how many were closed (dropped).
    struct Fake(Arc<AtomicUsize>);

    impl Drop for Fake {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn sqlite_memory(id: &str) -> Source {
        Source {
            ds: DataSource {
                id: id.into(),
                name: id.into(),
                kind: Kind::Sqlite,
                path: ":memory:".into(),
                ..Default::default()
            },
            password: String::new(),
        }
    }

    /// X17 (P4): a session grant lifts what agents may do on one source,
    /// past the access mode, for its time only; it never unhides a source,
    /// never lifts a client's limit, and the file is read again on change.
    #[test]
    fn session_grants_lift_act_for_a_while_only() {
        use crate::workspace::{AgentAct, AgentSee, Group};
        use dbreak_config::mcp_clients::McpClients;
        use dbreak_config::mcp_grants::{McpGrants, now};
        use serde_json::{Value, json};
        let dir = std::env::temp_dir().join(format!("dbreak-grant-be-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut prod = sqlite_memory("prod");
        prod.ds.group = Group::Prod;
        prod.ds.set_access(crate::workspace::AccessMode::ReadOnly);
        let mut ghost = sqlite_memory("ghost");
        ghost.ds.ai.see = Some(AgentSee::Hidden);
        let backend: Arc<dyn Db> = Arc::new(
            DbBackend::new(vec![prod, ghost, sqlite_memory("dev")])
                .with_proposals(Arc::new(super::super::proposals::ProposalStore::memory()))
                .with_grants(dir.clone()),
        );
        let call = |db: &dyn Db, tool: &str, v: Value| {
            super::super::tools::call_full(db, tool, v.as_object().unwrap())
                .map(|o| o.text)
                .map_err(|e| e.to_string())
        };
        let propose =
            json!({ "source": "prod", "reason": "fix", "statements": ["update t set a = 1"] });
        let prod_may = |db: &dyn Db| -> Value {
            let list: Value =
                serde_json::from_str(&call(db, "list_sources", json!({})).unwrap()).unwrap();
            list.as_array()
                .unwrap()
                .iter()
                .find(|e| e["name"] == "prod")
                .cloned()
                .unwrap()
        };
        // No file: prod is read (read-only access mode, D5 default).
        assert_eq!(prod_may(backend.as_ref())["agent_may"], "read");
        assert!(call(backend.as_ref(), "propose_change", propose.clone()).is_err());

        // Grant propose DML for 30 min: past the read-only mode.
        let mut g = McpGrants::default();
        g.grant("prod", AgentAct::ProposeDml, 30, now());
        g.grant("ghost", AgentAct::ProposeDdl, 30, now());
        g.save(&dir).unwrap();
        let e = prod_may(backend.as_ref());
        assert_eq!(e["agent_may"], "propose_dml");
        assert!(e["agent_may_until"].is_string(), "{e}");
        let out = call(backend.as_ref(), "propose_change", propose.clone()).unwrap();
        assert!(out.contains("session_grant_until"), "{out}");
        // DDL stays out: the grant is DML only.
        let ddl = json!({ "source": "prod", "reason": "r", "statements": ["drop table t"] });
        assert!(call(backend.as_ref(), "propose_change", ddl).is_err());
        // A grant does not unhide a source.
        let hidden = json!({ "source": "ghost", "sql": "select 1" });
        assert!(call(backend.as_ref(), "run_query", hidden).is_err());

        // A client limited to read stays at read, grant or not.
        let mut clients = McpClients::default();
        clients.add("ro", None, Some(AgentAct::Read)).unwrap();
        let scoped = super::super::scope::ScopedDb {
            inner: backend.clone(),
            client: Arc::new(clients.clients[0].clone()),
        };
        assert_eq!(prod_may(&scoped)["agent_may"], "read");
        assert!(call(&scoped, "propose_change", propose.clone()).is_err());

        // Revoked (the file changes): back to read at once.
        let mut g = McpGrants::load(&dir);
        g.revoke("prod", now());
        g.save(&dir).unwrap();
        assert_eq!(prod_may(backend.as_ref())["agent_may"], "read");
        // Run out: an expired entry grants nothing.
        let mut g = McpGrants::default();
        let mut old = g.grant("prod", AgentAct::ProposeDml, 30, now() - 3600);
        old.until = now() - 1;
        g.grants = vec![old];
        g.save(&dir).unwrap();
        assert_eq!(prod_may(backend.as_ref())["agent_may"], "read");
        assert!(call(backend.as_ref(), "propose_change", propose).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// X17 (P2): See × Data × Act × access through the real tool layer:
    /// what is listed, what answers as missing, what may be proposed, and
    /// the D5 defaults per group.
    #[test]
    fn agent_see_and_act_gate_every_tool() {
        use crate::workspace::{AccessMode, AgentAct, AgentSee, Group};
        use serde_json::{Value, json};
        let mk = |name: &str, group: Group, f: &dyn Fn(&mut DataSource)| {
            let mut s = sqlite_memory(name);
            s.ds.group = group;
            f(&mut s.ds);
            s
        };
        let backend = DbBackend::new(vec![
            mk("dev", Group::Dev, &|_| {}),
            mk("stg", Group::Staging, &|_| {}),
            mk("prod", Group::Prod, &|_| {}),
            mk("quiet", Group::Dev, &|d| {
                d.ai.see = Some(AgentSee::OnRequest)
            }),
            mk("ghost", Group::Dev, &|d| d.ai.see = Some(AgentSee::Hidden)),
            mk("reader", Group::Dev, &|d| d.ai.act = Some(AgentAct::Read)),
            mk("capped", Group::Dev, &|d| {
                d.ai.act = Some(AgentAct::ProposeDdl);
                d.set_access(AccessMode::ReadOnly);
            }),
        ])
        .with_proposals(Arc::new(super::super::proposals::ProposalStore::memory()));
        let call = |tool: &str, v: Value| {
            super::super::tools::call_full(&backend, tool, v.as_object().unwrap())
                .map(|o| o.text)
                .map_err(|e| e.to_string())
        };

        // See: on_request and hidden are not listed.
        let list: Value = serde_json::from_str(&call("list_sources", json!({})).unwrap()).unwrap();
        let names: Vec<&str> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["dev", "stg", "prod", "reader", "capped"]);
        let may: Vec<&str> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["agent_may"].as_str().unwrap())
            .collect();
        assert_eq!(may, ["propose_ddl", "propose_dml", "read", "read", "read"]);

        // on_request works by name; hidden answers like a missing source.
        let q = json!({ "source": "quiet", "sql": "select 1 as one" });
        assert!(call("run_query", q).is_ok());
        let hidden =
            call("run_query", json!({ "source": "ghost", "sql": "select 1" })).unwrap_err();
        let missing =
            call("run_query", json!({ "source": "nope", "sql": "select 1" })).unwrap_err();
        assert_eq!(hidden.replace("ghost", "nope"), missing);
        assert!(
            !missing.contains("quiet") && !missing.contains("ghost"),
            "{missing}"
        );
        assert!(super::super::tools::schema_resource(&backend, "ghost").is_err());
        // Every tool, and any spelling, answers the same as for a missing
        // source (review: propose_change told them apart).
        for (tool, extra) in [
            ("describe_table", json!({ "table": "t" })),
            ("explain", json!({ "sql": "select 1" })),
            ("get_erd", json!({})),
            (
                "propose_change",
                json!({ "reason": "r", "statements": ["insert into t values (1)"] }),
            ),
        ] {
            let with = |source: &str| {
                let mut a = extra.clone();
                a["source"] = json!(source);
                call(tool, a).unwrap_err()
            };
            assert_eq!(
                with("GHOST").replace("GHOST", "nope"),
                with("nope"),
                "{tool}"
            );
        }
        assert!(call("list_tables", json!({ "source": "ghost" })).is_err());

        // Data: staging defaults to schema_only (D5).
        let stg: Value = serde_json::from_str(
            &call(
                "run_query",
                json!({ "source": "stg", "sql": "select 1 as one" }),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(stg["rows_withheld"], true, "{stg}");

        // Act.
        let propose = |source: &str, sql: &str| {
            call(
                "propose_change",
                json!({ "source": source, "reason": "test", "statements": [sql] }),
            )
        };
        assert!(propose("dev", "create table t (a int)").is_ok());
        let e = propose("stg", "create table t (a int)").unwrap_err();
        assert!(e.contains("agents may propose DML only"), "{e}");
        // Other refusals keep their own reason.
        let e = propose("stg", "select 1").unwrap_err();
        assert!(e.contains("use run_query"), "{e}");
        assert!(propose("stg", "insert into t values (1)").is_ok());
        let e = propose("prod", "insert into t values (1)").unwrap_err();
        assert!(e.starts_with("refused") && e.contains("read-only"), "{e}");
        let e = propose("reader", "insert into t values (1)").unwrap_err();
        assert!(e.contains("agents may only read"), "{e}");
        // The access mode caps a higher agent setting.
        let e = propose("capped", "insert into t values (1)").unwrap_err();
        assert!(e.starts_with("refused"), "{e}");
    }

    /// X15 (A3): idle sessions close on the timer's clock, not only at the
    /// next request; a session used since stays.
    #[test]
    fn close_idle_closes_sessions_unused_past_the_limit_at_a_later_clock() {
        let b = DbBackend::new(vec![sqlite_memory("a"), sqlite_memory("b")]);
        b.query("a", "select 1", 10).expect("a opens");
        b.query("b", "select 2", 10).expect("b opens");
        let names: Vec<String> = b.open_sessions().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["a", "b"]);
        assert!(
            b.open_sessions()
                .iter()
                .all(|s| s.info.link == db::Link::Open)
        );
        assert_eq!(b.close_idle_at(Instant::now() + SESSION_IDLE / 2), 0);
        assert_eq!(
            b.close_idle_at(Instant::now() + SESSION_IDLE + Duration::from_secs(1)),
            2
        );
        assert!(b.open_sessions().is_empty());
        // A closed one opens again on the next call.
        b.query("a", "select 3", 10).expect("a again");
        assert_eq!(b.open_sessions().len(), 1);
        assert_eq!(b.close_session("a"), SessionClose::Closed);
        assert_eq!(b.close_session("a"), SessionClose::NotOpen);
        assert!(b.open_sessions().is_empty());
    }

    /// X15 review R14 / R15: while a call holds a session, closing it says
    /// busy at once (never waits on the UI thread) and it stays listed; the
    /// other sources go on as if nothing ran.
    #[test]
    fn a_call_on_one_source_leaves_the_others_free() {
        let b = DbBackend::new(vec![sqlite_memory("a"), sqlite_memory("b")]);
        b.query("a", "select 1", 10).expect("a opens");
        b.query("b", "select 2", 10).expect("b opens");
        assert_eq!(b.open_sessions().len(), 2);
        assert!(!b.is_busy());
        let names = || -> Vec<String> { b.open_sessions().into_iter().map(|s| s.name).collect() };
        {
            // What a running call does: it holds its source's session.
            let slot = b.slot(&b.sources[0].ds);
            let _call = slot.session.lock().unwrap();
            assert!(b.is_busy());
            let t = Instant::now();
            assert_eq!(b.close_session("a"), SessionClose::Busy);
            assert_eq!(names(), ["a", "b"], "still listed");
            b.query("b", "select 3", 10).expect("b answers meanwhile");
            assert_eq!(b.close_session("b"), SessionClose::Closed);
            assert!(t.elapsed() < Duration::from_secs(5), "never waits");
            assert_eq!(names(), ["a"]);
        }
        assert_eq!(b.close_session("a"), SessionClose::Closed);
        assert!(names().is_empty());
    }

    /// A session whose answer came too late is not used again: the answer
    /// would be taken for the next call's.
    #[test]
    fn a_session_that_timed_out_is_replaced() {
        let b = DbBackend::new(vec![sqlite_memory("a")]);
        b.query("a", "select 1", 10).expect("opens");
        let r: McpResult<()> = b.with_session("a", |s| {
            s.timed_out = true;
            Err("timed out".into())
        });
        assert!(r.is_err());
        assert!(b.open_sessions().is_empty());
        b.query("a", "select 2", 10).expect("a new session");
    }

    /// X15 (A3): the headless server's sweeper closes them by itself.
    #[test]
    fn the_idle_sweeper_closes_sessions_without_a_request() {
        let b = Arc::new(
            DbBackend::new(vec![sqlite_memory("swept")]).with_idle(Duration::from_millis(50)),
        );
        b.query("swept", "select 1", 10).expect("opens");
        assert_eq!(b.open_sessions().len(), 1);
        let task = super::super::server::spawn_idle_sweeper(b.clone(), Duration::from_millis(20));
        let mut left = 1;
        for _ in 0..200 {
            left = b.open_sessions().len();
            if left == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        task.abort();
        assert_eq!(left, 0, "closed by the sweeper");
    }

    #[test]
    fn sessions_close_when_least_recently_used_or_idle() {
        let closed = Arc::new(AtomicUsize::new(0));
        let fake = || Fake(closed.clone());
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut pool = Pool::new(3, Duration::from_secs(600));
        for (i, k) in ["a", "b", "c"].iter().enumerate() {
            assert!(pool.insert((*k).into(), fake(), at(i as u64)).is_empty());
        }
        // Using `a` makes `b` the least recently used.
        assert!(pool.get_mut("a", at(10)).is_some());
        let out: Vec<String> = pool
            .insert("d".into(), fake(), at(11))
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(out, ["b"]);
        assert_eq!(closed.load(Ordering::Relaxed), 1);
        assert_eq!(pool.len(), 3);
        assert!(!pool.contains("b") && pool.contains("a"));

        // Idle: `c` (used at 2 s) and `a` (10 s) are past 600 s at 611 s;
        // `d` (11 s) is exactly 600 s old and stays.
        let mut idle: Vec<String> = pool.expire(at(611)).into_iter().map(|(k, _)| k).collect();
        idle.sort();
        assert_eq!(idle, ["a", "c"]);
        assert_eq!(closed.load(Ordering::Relaxed), 3);
        assert!(pool.contains("d"));
        assert!(pool.expire(at(611)).is_empty());
        drop(pool);
        assert_eq!(closed.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn password_lookup_runs_only_for_save_mode_sources_on_connect() {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let lookup: PasswordLookup = Arc::new(move |id: &str| {
            seen.fetch_add(1, Ordering::SeqCst);
            Some(format!("pw-{id}"))
        });
        let b = DbBackend::new(vec![
            src("saved", Kind::Postgres, PasswordMode::Keychain, ""),
            src("ask", Kind::Postgres, PasswordMode::Ask, ""),
            src("known", Kind::Postgres, PasswordMode::Keychain, "typed"),
            src("file", Kind::Sqlite, PasswordMode::Keychain, ""),
        ])
        .with_password_lookup(lookup);
        // Building the backend and listing sources never asks the store.
        assert_eq!(b.sources().len(), 4);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(b.password(&b.sources[0]), "pw-saved");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // Ask mode, a password already in memory and a file engine: no lookup.
        assert_eq!(b.password(&b.sources[1]), "");
        assert_eq!(b.password(&b.sources[2]), "typed");
        assert_eq!(b.password(&b.sources[3]), "");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    fn server(id: &str, name: &str) -> Source {
        let mut ds = DataSource {
            id: id.into(),
            name: name.into(),
            kind: Kind::Postgres,
            host: "db.internal".into(),
            user: "app".into(),
            database: String::new(),
            group: Group::Prod,
            ..Default::default()
        };
        ds.ai.privacy = Some(crate::workspace::AiPrivacy::Nothing);
        Source {
            ds,
            password: "server-pw".into(),
        }
    }

    #[test]
    fn a_database_of_a_server_source_resolves_by_name_or_id() {
        let mut shop = src("ds-2", Kind::Postgres, PasswordMode::Ask, "");
        shop.ds.name = "shop".into();
        shop.ds.database = "shop".into();
        let b = DbBackend::new(vec![server("ds-1", "Main PG"), shop]);
        for spelling in [
            "Main PG / sales",
            "main pg/sales",
            "Main PG /  sales ",
            "ds-1/sales",
        ] {
            let (ds, owner) = b.resolve(spelling).expect(spelling);
            assert_eq!(ds.id, "ds-1/sales", "{spelling}");
            assert_eq!(ds.name, "Main PG / sales", "{spelling}");
            assert_eq!(ds.database, "sales", "{spelling}");
            assert_eq!(ds.host, "db.internal");
            // The server's password, never one of its own.
            assert_eq!(b.password(owner), "server-pw");
        }
        // The server itself and an ordinary source resolve as before.
        assert_eq!(b.resolve("Main PG").unwrap().0.id, "ds-1");
        assert_eq!(b.resolve("SHOP").unwrap().0.id, "ds-2");
        // Not a server (it has a database), no database, other prefixes.
        for bad in [
            "shop / other",
            "ds-2/other",
            "Main PG /",
            "Main PG / ",
            "Main PGX / sales",
            "ds-11/sales",
        ] {
            assert!(b.resolve(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_database_takes_the_policy_of_its_server() {
        let b = DbBackend::new(vec![server("ds-1", "Main PG")]);
        let server = b.source_info("Main PG").unwrap();
        assert!(server.server);
        assert_eq!(server.parent, None);
        let child = b.source_info("ds-1/sales").unwrap();
        assert!(!child.server);
        assert_eq!(child.name, "Main PG / sales");
        assert_eq!(child.id, "ds-1/sales");
        assert_eq!(child.parent.as_deref(), Some("Main PG"));
        assert_eq!(child.database, "sales");
        assert_eq!(child.group, "prod");
        assert!(child.read_only);
        assert_eq!(child.privacy, crate::workspace::AiPrivacy::Nothing);
        // The privacy gate sees it too: every tool refuses the database.
        let err = super::super::tools::call(&b, "list_tables", &{
            let mut m = serde_json::Map::new();
            m.insert("source".into(), "Main PG / sales".into());
            m
        })
        .unwrap_err();
        assert!(err.to_string().contains("privacy"), "{err}");
        // Building the list never connects: only the server is listed.
        assert_eq!(b.sources().len(), 1);
    }

    /// A database the app opened (its own source, id `<server>/<db>`) is
    /// marked with its parent too.
    #[test]
    fn an_app_opened_database_names_its_parent() {
        let srv = server("ds-1", "Main PG");
        let child = Source {
            ds: srv.ds.child("sales"),
            password: "server-pw".into(),
        };
        let b = DbBackend::new(vec![srv, child]);
        let list = b.sources();
        assert!(list[0].server);
        assert_eq!(list[1].parent.as_deref(), Some("Main PG"));
        assert!(!list[1].server);
        assert!(b.databases("Main PG / sales").is_err(), "not a server");
    }

    /// Live: `dbreak --mcp` over a PostgreSQL server source lists its
    /// databases and runs a query in one of them. Read-only.
    #[test]
    #[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
    fn pg_live_mcp_server_source_lists_and_queries_databases() {
        let Some(url) = dbreak_config::env::live_var("TEST_PG") else {
            return;
        };
        live_server_source(&url, Kind::Postgres, "select current_database()");
    }

    /// Live: the same over MySQL. Read-only.
    #[test]
    #[ignore = "needs DBREAK_TEST_MYSQL (demo/mysql.sh)"]
    fn mysql_live_mcp_server_source_lists_and_queries_databases() {
        let Some(url) = dbreak_config::env::live_var("TEST_MYSQL") else {
            return;
        };
        live_server_source(&url, Kind::Mysql, "select database()");
    }

    fn live_server_source(url: &str, kind: Kind, current: &str) {
        let u = crate::workspace::parse_url(url).expect("test URL");
        let own = u.database.clone().expect("the test URL names a database");
        let b = DbBackend::new(vec![Source {
            ds: DataSource {
                id: "live-srv".into(),
                name: "live".into(),
                kind,
                host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
                port: u.port.unwrap_or(kind.default_port()),
                user: u.user.unwrap_or_default(),
                database: String::new(),
                ssl: crate::workspace::SslMode::Disable,
                ..Default::default()
            },
            password: u.password.unwrap_or_default(),
        }]);
        let out = super::super::tools::call(&b, "list_sources", &serde_json::Map::new())
            .expect("list_sources");
        let v: serde_json::Value = serde_json::from_str(&out).expect("json");
        let list = v.as_array().expect("array");
        eprintln!("{out}");
        assert_eq!(list[0]["server"], true);
        assert!(list[0]["databases"].as_u64().unwrap_or(0) >= 1);
        let want = format!("live / {own}");
        let entry = list
            .iter()
            .find(|e| e["name"] == want.as_str())
            .unwrap_or_else(|| panic!("{want} listed"));
        assert_eq!(entry["id"], format!("live-srv/{own}"));
        assert_eq!(entry["parent"], "live");
        assert_eq!(entry["database"], own.as_str());
        for source in [want.clone(), format!("live-srv/{own}")] {
            let page = b.query(&source, current, 1).expect("query");
            assert_eq!(
                page.rows.text(0, 0).as_deref(),
                Some(own.as_str()),
                "{source}"
            );
        }
        // The database got its own session; the server kept its own.
        assert_eq!(b.sessions.lock().unwrap().len(), 2);
    }
}
