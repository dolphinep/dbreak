//! [`Db`] over the real drivers: one read-only session per data source,
//! opened on first use and kept for the life of the server. Calls are
//! serialised per server (one statement at a time, like a console).

use super::McpResult;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use super::tools::{Db, SourceInfo};
use crate::driver::{
    self as db, ConnectionInfo, DbHandle, Dialect, Page, Request, Response, RunMode, TableInfo,
};
use crate::workspace::{DataSource, Group};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const QUERY_TIMEOUT: Duration = Duration::from_secs(60);

struct Session {
    db: DbHandle,
    tables: Option<Vec<TableInfo>>,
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
pub type PasswordLookup = std::sync::Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub struct DbBackend {
    sources: Vec<Source>,
    proposals: Option<std::sync::Arc<super::proposals::ProposalStore>>,
    password_lookup: Option<PasswordLookup>,
    sessions: Mutex<HashMap<String, Session>>,
    next_id: Mutex<u64>,
}

impl DbBackend {
    pub fn new(sources: Vec<Source>) -> Self {
        Self {
            sources,
            proposals: None,
            password_lookup: None,
            sessions: Mutex::new(HashMap::new()),
            next_id: Mutex::new(1),
        }
    }

    /// X9 (4): where `propose_change` puts its proposals.
    pub fn with_proposals(
        mut self,
        store: std::sync::Arc<super::proposals::ProposalStore>,
    ) -> Self {
        self.proposals = Some(store);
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

    fn source(&self, name: &str) -> McpResult<&Source> {
        self.sources
            .iter()
            .find(|s| s.ds.name == name)
            .or_else(|| {
                self.sources
                    .iter()
                    .find(|s| s.ds.name.eq_ignore_ascii_case(name))
            })
            .ok_or_else(|| {
                let names: Vec<&str> = self.sources.iter().map(|s| s.ds.name.as_str()).collect();
                format!("no data source `{name}` (have: {})", names.join(", ")).into()
            })
    }

    /// Run `f` with the (connected) session of `name`.
    fn with_session<T>(
        &self,
        name: &str,
        f: impl FnOnce(&mut Session) -> McpResult<T>,
    ) -> McpResult<T> {
        let src = self.source(name)?;
        let mut sessions = self.sessions.lock().map_err(|_| "session lock poisoned")?;
        if !sessions.contains_key(&src.ds.id) {
            let handle = DbHandle::spawn(|| {});
            let mut info = ConnectionInfo::from_source(&src.ds, self.password(src));
            // MCP never writes: the session itself is read-only.
            info.read_only = true;
            handle.send(Request::Connect(info));
            loop {
                match handle.recv_timeout(CONNECT_TIMEOUT) {
                    Some(Response::Connected(_)) => break,
                    Some(Response::ConnectError(e)) => {
                        return Err(format!("{}: cannot connect: {e}", src.ds.name).into());
                    }
                    Some(_) => continue,
                    None => return Err(format!("{}: connect timed out", src.ds.name).into()),
                }
            }
            sessions.insert(
                src.ds.id.clone(),
                Session {
                    db: handle,
                    tables: None,
                },
            );
        }
        let s = sessions.get_mut(&src.ds.id).expect("session just inserted");
        f(s)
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

    fn sources(&self) -> Vec<SourceInfo> {
        self.sources
            .iter()
            .map(|s| SourceInfo {
                name: s.ds.name.clone(),
                engine: s.ds.kind.label(),
                database: if s.ds.kind.networked() {
                    s.ds.database.clone()
                } else {
                    crate::workspace::file_label(&s.ds.path)
                },
                group: match s.ds.group {
                    Group::None => String::new(),
                    g => g.label().to_owned(),
                },
                read_only: s.ds.guarded(),
                access: s.ds.access().label().to_owned(),
                mode: s.ds.access(),
                privacy: s.ds.ai_privacy(),
            })
            .collect()
    }

    fn dialect(&self, source: &str) -> McpResult<&'static dyn Dialect> {
        Ok(db::dialect(self.source(source)?.ds.kind))
    }

    fn tables(&self, source: &str) -> McpResult<Vec<TableInfo>> {
        self.with_session(source, |s| {
            if let Some(t) = &s.tables {
                return Ok(t.clone());
            }
            s.db.send(Request::LoadSchema);
            loop {
                match s.db.recv_timeout(QUERY_TIMEOUT) {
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
        let reassert = self.source(source)?.ds.kind == crate::workspace::Kind::Postgres;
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
                    match s.db.recv_timeout(QUERY_TIMEOUT) {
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
                match s.db.recv_timeout(QUERY_TIMEOUT) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{Kind, PasswordMode};
    use std::sync::Arc;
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
}
