//! Database drivers (V5): the request / response protocol the app talks, the
//! [`Driver`] trait every engine implements and the worker that runs one
//! session. The data types live in [`crate::model`], the pure SQL-text rules
//! ([`Dialect`]) in [`crate::dialect`]; both are re-exported here.
//!
//! One background thread, one tokio runtime, one connection per handle —
//! "one session = one connection": every request is queued on the same
//! session and answered in order. The UI never blocks.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::logging::LogErr;
use crate::workspace::{DataSource, SshTunnel, SslMode};
use crate::{DbResult, DriverError};
use dbreak_core::lex::Flavor;

#[cfg(feature = "duckdb")]
pub mod duckdb;
/// X15 (A1): connection-loss classification and the driver's loss watch.
mod lost;
#[cfg(feature = "mysql")]
pub mod mysql;
#[cfg(feature = "postgres")]
pub mod postgres;
pub use lost::connection_lost;
/// X15 (tests): a scripted fake PostgreSQL server (also for the app's tests,
/// feature `fake-pg`).
#[cfg(all(any(test, feature = "fake-pg"), feature = "postgres"))]
pub mod fakepg;
#[cfg(feature = "sqlite")]
pub mod sqlite;

pub use crate::dialect::{Dialect, KeysetKey, dialect};
pub use crate::model::{
    Column, ColumnInfo, ConstraintInfo, DEFAULT_PAGE_SIZE, DatabaseInfo, Dml, Engine, IndexInfo,
    Page, PageBuilder, RoutineInfo, Rows, RunMode, TableInfo, TypeKind, Value, cut_page, fk_action,
};

// ------------------------------------------------------------------ dialect

// ------------------------------------------------------------------ driver

/// A boxed future borrowed from the driver; run with `block_on` on the
/// session's own thread, so it need not be `Send`.
pub type DbFuture<'a, T> = Pin<Box<dyn Future<Output = DbResult<T>> + 'a>>;

/// Cancels the statement running on a session, from another thread.
pub type Canceller = Arc<dyn Fn() + Send + Sync>;

/// One open session of an engine. The worker owns it and calls it one
/// request at a time; transaction bookkeeping (`in_tx`) stays in the worker.
pub trait Driver {
    fn dialect(&self) -> &'static dyn Dialect;
    /// Schemas, tables, columns, keys, indexes and row estimates in one go.
    fn load_schema(&mut self) -> DbFuture<'_, Vec<TableInfo>>;
    /// Run one statement and return one page (see [`RunMode`]).
    fn run<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Option<String>],
        offset: usize,
        page_size: usize,
        mode: RunMode,
    ) -> DbFuture<'a, RunOutcome>;
    /// A statement without rows: BEGIN / COMMIT / ROLLBACK.
    fn batch<'a>(&'a mut self, sql: &'a str) -> DbFuture<'a, ()>;
    /// One DML statement with text parameters; returns the rows it touched.
    fn execute_dml<'a>(&'a mut self, dml: &'a Dml) -> DbFuture<'a, u64>;
    /// Read-only session on / off (the prod guard's write window).
    fn set_read_only(&mut self, on: bool) -> DbFuture<'_, ()>;
    /// Stream the whole result of a query to a file. `in_tx`: the user's
    /// transaction is open. Returns the rows written and whether it was cancelled.
    fn export<'a>(
        &'a mut self,
        job: ExportJob,
        in_tx: bool,
        progress: &'a dyn Fn(usize),
    ) -> DbFuture<'a, (usize, bool)>;
    /// How to stop a running statement from the UI thread, if the engine can.
    fn canceller(&self) -> Option<Canceller> {
        None
    }
    /// W2c: stream `chunks` (CSV text) into `sql` (`COPY … FROM STDIN`);
    /// `None` when the engine has no COPY (the import falls back to INSERTs).
    /// `progress` gets the chunk index done; `cancel` aborts between chunks.
    fn copy_in<'a>(
        &'a mut self,
        _sql: &'a str,
        _chunks: Vec<(Vec<u8>, usize)>,
        _progress: &'a dyn Fn(usize),
        _cancel: &'a std::sync::atomic::AtomicBool,
    ) -> Option<DbFuture<'a, (u64, bool)>> {
        None
    }
    /// W2c: functions and procedures (for Go to anything / Find in files);
    /// empty where the engine has none.
    fn load_routines(&mut self) -> DbFuture<'_, Vec<RoutineInfo>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// X12: the databases of the server (a server source: PostgreSQL /
    /// MySQL with an empty database). Engines with one database refuse.
    fn list_databases(&mut self) -> DbFuture<'_, Vec<DatabaseInfo>> {
        Box::pin(async { Err(err!("this engine has one database")) })
    }
    /// X12: the database the session is connected to (PostgreSQL: the
    /// maintenance database a server source picked), when it knows.
    fn current_database(&self) -> Option<String> {
        None
    }
    /// X9: continue the result a [`RunMode::Stream`] run left open:
    /// `page_size` rows from `offset` (the rows delivered so far), with the
    /// same look-ahead. Fails when nothing is open.
    fn fetch_more(&mut self, _offset: usize, _page_size: usize) -> DbFuture<'_, Page> {
        Box::pin(async { Err(err!("no open result on this session")) })
    }
    /// X9: let go of the open result, if any, without hurting the user's
    /// transaction (`in_tx`): see [`CursorEnd`] and `docs/SAFETY.md`.
    fn close_cursor(&mut self, _in_tx: bool) -> DbFuture<'_, CursorEnd> {
        Box::pin(async { Ok(CursorEnd::None) })
    }
    /// X9: a `Stream` run left rows unread on this session.
    fn has_cursor(&self) -> bool {
        false
    }
    /// X9 (2): inside the user's transaction, before a read that may be
    /// cut: mark a savepoint so closing the open result can cancel it and
    /// roll back to here instead of reading the rest (PostgreSQL). `false`
    /// = not supported; closing then drains.
    fn cut_savepoint(&mut self) -> DbFuture<'_, bool> {
        Box::pin(async { Ok(false) })
    }
    /// X9 (2): the run left nothing open: let go of the savepoint of
    /// [`Driver::cut_savepoint`] (`ok == false`: the statement failed and
    /// the transaction is gone or aborted; just forget it).
    fn release_cut_savepoint(&mut self, _ok: bool) -> DbFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    /// X9: the engine's own answer to "is a transaction open?", where it
    /// has one (SQLite: not in autocommit); `None` = only the statements
    /// tell ([`crate::sql::tx_effect`]).
    fn in_transaction(&mut self) -> DbFuture<'_, Option<bool>> {
        Box::pin(async { Ok(None) })
    }
    /// X15 (A1): the engine already knows the connection is gone (the
    /// server ended it while the session sat waiting), so the next request
    /// can reconnect before it is sent. `false` = cannot tell.
    fn is_closed(&self) -> bool {
        false
    }
}

/// X9: how an open result (a stream cut) was let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorEnd {
    /// Nothing was open.
    None,
    /// The server stopped the statement: PostgreSQL's cancel request
    /// (outside a transaction only), MySQL's `KILL QUERY`.
    Cancelled,
    /// Inside the user's PostgreSQL transaction, where a cancel would abort
    /// it: the rest was read and thrown away (this many rows).
    Drained(u64),
    /// X9 (2): inside the user's PostgreSQL transaction: cancelled, then
    /// `ROLLBACK TO SAVEPOINT` (set just before the statement) undid only
    /// the cancelled read; the transaction goes on.
    CancelledToSavepoint,
    /// Let go without more work on the server (SQLite: the statement is
    /// finalized, nothing more is stepped).
    Closed,
    /// The rest of the result had arrived already.
    Finished,
}

impl CursorEnd {
    /// One line for the Output panel.
    pub fn note(self) -> String {
        match self {
            CursorEnd::None => String::new(),
            CursorEnd::Cancelled => {
                "open result closed: the query was stopped on the server".into()
            }
            CursorEnd::Drained(n) => format!(
                "open result closed inside your transaction: {n} more rows read and dropped \
                 (a cancel would have aborted the transaction)"
            ),
            CursorEnd::CancelledToSavepoint => {
                "open result closed inside your transaction: the query was stopped and \
                 rolled back to a savepoint set just before it (the transaction goes on)"
                    .into()
            }
            CursorEnd::Closed => "open result closed".into(),
            CursorEnd::Finished => "open result closed (it had ended)".into(),
        }
    }
}

/// A whole-result export, as handed to [`Driver::export`].
pub struct ExportJob {
    pub sql: String,
    pub format: crate::export::Format,
    pub opts: crate::export::Options,
    pub path: std::path::PathBuf,
    pub fetch: usize,
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
}

/// X9: where an export writes until it is complete: `<file>.partial`.
pub fn partial_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".partial");
    std::path::PathBuf::from(p)
}

/// Open an export's `.partial` file (review #27): always a new file, so a
/// link or file someone placed at that name is never followed or reused.
pub fn create_export_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// Open a session for `info` on its engine.
async fn connect(info: &ConnectionInfo) -> DbResult<Box<dyn Driver>> {
    match info.engine {
        #[cfg(feature = "postgres")]
        Engine::Postgres => Ok(Box::new(postgres::PgDriver::connect(info).await?)),
        #[cfg(feature = "sqlite")]
        Engine::Sqlite => Ok(Box::new(sqlite::SqliteDriver::connect(info).await?)),
        #[cfg(feature = "mysql")]
        Engine::Mysql => Ok(Box::new(mysql::MysqlDriver::connect(info).await?)),
        #[cfg(feature = "duckdb")]
        Engine::Duckdb => Ok(Box::new(duckdb::DuckDriver::connect(info).await?)),
        #[cfg(not(all(
            feature = "postgres",
            feature = "sqlite",
            feature = "mysql",
            feature = "duckdb"
        )))]
        other => Err(not_built(other)),
    }
}

/// What "Test connection" found (review S23: a named struct, not a tuple).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnTest {
    /// Short server version (`PostgreSQL 17.2`, `SQLite 3.46.0`, …).
    pub version: String,
    /// Time to open the session (tunnel, TLS and login included).
    pub connect_ms: u128,
    /// Round trip of the one version query.
    pub ping_ms: u128,
    /// X12: a server source (empty database): what the test found.
    pub server: Option<ServerTest>,
}

/// X12: "Test connection" of a server source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerTest {
    /// The database the test session used (PostgreSQL's maintenance
    /// database; none on MySQL).
    pub via: Option<String>,
    /// How many databases the server lists.
    pub databases: usize,
}

impl ConnectionInfo {
    /// X12: a PostgreSQL / MySQL source without a database = the whole
    /// server (the explorer lists its databases).
    pub fn server_level(&self) -> bool {
        self.engine.networked() && self.database.trim().is_empty()
    }
}

/// "Test connection": a throw-away session that reports the server version
/// and the round trip of one query. Blocking; call it off the UI thread.
pub fn test_connection(info: &ConnectionInfo) -> DbResult<ConnTest> {
    let mut resolved = info.clone();
    resolved.resolve_password()?;
    let info = &resolved;
    match info.engine {
        #[cfg(feature = "postgres")]
        Engine::Postgres => postgres::test_connection(info),
        #[cfg(feature = "sqlite")]
        Engine::Sqlite => sqlite::test_connection(info),
        #[cfg(feature = "mysql")]
        Engine::Mysql => mysql::test_connection(info),
        #[cfg(feature = "duckdb")]
        Engine::Duckdb => duckdb::test_connection(info),
        #[cfg(not(all(
            feature = "postgres",
            feature = "sqlite",
            feature = "mysql",
            feature = "duckdb"
        )))]
        other => Err(not_built(other)),
    }
}

/// X9 (3): one step of "Test connection" and how long it took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestStage {
    /// `password`, `tunnel`, `tcp`, `auth`, `read-only session`.
    pub name: &'static str,
    pub ms: u128,
    /// What it found (`ok` text) or why it failed.
    pub result: Result<String, String>,
}

/// X9 (3): "Test connection" step by step; stops at the first failure.
#[derive(Debug, Clone, Default)]
pub struct TestReport {
    /// Server / engine version once `auth` passed.
    pub version: Option<String>,
    pub stages: Vec<TestStage>,
}

impl TestReport {
    pub fn ok(&self) -> bool {
        !self.stages.is_empty() && self.stages.iter().all(|s| s.result.is_ok())
    }
    /// The failed stage, if any.
    pub fn failed(&self) -> Option<&TestStage> {
        self.stages.iter().find(|s| s.result.is_err())
    }
}

/// X9 (3): "Test connection" as separate stages so a failure says where:
/// `password` (command, when set) → `tunnel` (SSH, when set: opened on its
/// own, then closed) → `tcp` (the database port, through the tunnel when
/// there is one) → `auth` (TLS + login + `select version()`, the engine's
/// own test; with SSH it opens a tunnel of its own again) → `read-only
/// session` (a session opened as the app opens one, read-only, running
/// `select 1`). File engines have no tunnel / tcp. Blocking; call it off
/// the UI thread.
pub fn test_connection_stages(info: &ConnectionInfo) -> TestReport {
    let mut report = TestReport::default();
    let push = |report: &mut TestReport, name, t: Instant, result: Result<String, String>| {
        let failed = result.is_err();
        report.stages.push(TestStage {
            name,
            ms: t.elapsed().as_millis(),
            result,
        });
        !failed
    };
    let mut resolved = info.clone();
    if resolved.password_command.is_some() {
        let t = Instant::now();
        let r = resolved
            .resolve_password()
            .map(|()| "command ran".to_owned())
            .map_err(|e| describe(&e));
        if !push(&mut report, "password", t, r) {
            return report;
        }
    }
    let info = &resolved;
    if info.engine.networked() {
        let mut target = (info.host.clone(), info.port);
        let mut _tunnel = None;
        if let Some(ssh) = info.ssh.as_ref() {
            let t = Instant::now();
            let r = crate::runtime().block_on(crate::tunnel::open(ssh, &info.host, info.port));
            let r = match r {
                Ok(tun) => {
                    target = ("127.0.0.1".into(), tun.local_port);
                    let note = format!("{} ssh → 127.0.0.1:{}", tun.mode.label(), tun.local_port);
                    _tunnel = Some(tun);
                    Ok(note)
                }
                Err(e) => Err(describe(&e)),
            };
            if !push(&mut report, "tunnel", t, r) {
                return report;
            }
        }
        let t = Instant::now();
        let r = tcp_probe(&target.0, target.1);
        drop(_tunnel);
        if !push(&mut report, "tcp", t, r) {
            return report;
        }
    }
    let t = Instant::now();
    let mut auth = info.clone();
    auth.password_command = None;
    let r = match test_connection(&auth) {
        Ok(ConnTest {
            version,
            ping_ms,
            server,
            ..
        }) => {
            report.version = Some(version.clone());
            let mut ok = format!("{version} · round trip {ping_ms} ms");
            if let Some(s) = server {
                ok.push_str(&server_note(&s));
            }
            Ok(ok)
        }
        Err(e) => Err(describe(&e)),
    };
    if !push(&mut report, "auth", t, r) {
        return report;
    }
    let t = Instant::now();
    let mut ro = auth;
    ro.read_only = true;
    let r = crate::runtime().block_on(async {
        let mut d = connect(&ro).await.map_err(|e| describe(&e))?;
        d.set_read_only(true).await.map_err(|e| describe(&e))?;
        d.run("select 1", &[], 0, 1, RunMode::Console)
            .await
            .map_err(|e| describe(&e))?;
        Ok::<_, String>("read-only, select 1 ok".to_owned())
    });
    push(&mut report, "read-only session", t, r);
    report
}

/// X12 C: the databases of the server `info` points at, for the
/// connection editor's Browse… button: a throw-away session as a server
/// source (the database is ignored: PostgreSQL logs in to its maintenance
/// database), the password command run first, the SSH tunnel opened when
/// there is one. Blocks: call it from its own thread.
pub fn list_server_databases(info: &ConnectionInfo) -> DbResult<Vec<DatabaseInfo>> {
    let mut info = info.clone();
    info.database.clear();
    info.read_only = true;
    info.resolve_password()?;
    crate::runtime().block_on(async {
        let mut d = connect(&info).await?;
        d.list_databases().await
    })
}

/// X12: what "Test connection" adds for a server source:
/// ` · 5 databases (via postgres)`.
pub fn server_note(s: &ServerTest) -> String {
    let n = s.databases;
    let mut t = format!(" · {n} database{}", if n == 1 { "" } else { "s" });
    if let Some(via) = &s.via {
        t.push_str(&format!(" (via {via})"));
    }
    t
}

/// Can a TCP connection reach `host:port` (10 s)?
fn tcp_probe(host: &str, port: u16) -> Result<String, String> {
    use std::net::ToSocketAddrs;
    let addrs: Vec<std::net::SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("could not resolve {host}: {e}"))?
        .collect();
    let mut last = format!("{host} has no address");
    for a in &addrs {
        match std::net::TcpStream::connect_timeout(a, Duration::from_secs(10)) {
            Ok(_) => return Ok(format!("{a} reachable")),
            Err(e) => last = format!("{a}: {e}"),
        }
    }
    Err(last)
}

// ------------------------------------------------------------------ protocol

#[derive(Clone)]
pub struct ConnectionInfo {
    pub engine: Engine,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: String,
    pub ssl: SslMode,
    /// Open every session with `default_transaction_read_only = on`.
    pub read_only: bool,
    pub ssh: Option<SshTunnel>,
    /// SQLite: the database file, or `:memory:`.
    pub path: String,
    /// The data source id (names a shared in-memory SQLite database).
    pub key: String,
    /// X8: run this password command when the session connects and use its
    /// first stdout line as the password (never stored).
    pub password_command: Option<String>,
    /// X9 (3) DuckDB: data files opened as views.
    pub data_files: Vec<String>,
}

// Never print the password (logs, panics, debug output).
impl std::fmt::Debug for ConnectionInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionInfo")
            .field("engine", &self.engine)
            .field("target", &self.label())
            .field("path", &self.path)
            .field("source", &self.key)
            .field("ssl", &self.ssl)
            .field("read_only", &self.read_only)
            .field("ssh", &self.ssh.as_ref().map(|s| &s.host))
            .field("password_command", &self.password_command.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for ConnectionInfo {
    fn default() -> Self {
        Self {
            engine: Engine::Postgres,
            host: "localhost".into(),
            port: 5432,
            user: "postgres".into(),
            password: String::new(),
            database: "postgres".into(),
            ssl: SslMode::Prefer,
            read_only: false,
            ssh: None,
            path: String::new(),
            key: String::new(),
            password_command: None,
            data_files: Vec::new(),
        }
    }
}

impl ConnectionInfo {
    /// Read libpq-style `PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD`,
    /// `PGDATABASE`, `PGSSLMODE`.
    pub fn from_env() -> Self {
        let pg = crate::workspace::PgEnv::read();
        Self {
            host: pg.host,
            port: pg.port,
            user: pg.user,
            password: pg.password,
            database: pg.database,
            ssl: pg.ssl,
            ..Self::default()
        }
    }

    pub fn from_source(ds: &DataSource, password: String) -> Self {
        Self {
            engine: ds.kind,
            host: ds.host.clone(),
            port: ds.port,
            user: ds.user.clone(),
            password,
            database: ds.database.clone(),
            ssl: ds.ssl,
            read_only: ds.guarded(),
            ssh: ds.ssh.clone(),
            path: ds.path.clone(),
            key: ds.id.clone(),
            password_command: ds.password_mode.command().map(str::to_owned),
            data_files: ds.data_files.clone(),
        }
    }

    /// X8: run the password command, if any, and put its output in
    /// `password`. Blocking (up to 30 s); the worker calls it on connect.
    pub fn resolve_password(&mut self) -> DbResult<()> {
        let Some(cmd) = self.password_command.as_deref() else {
            return Ok(());
        };
        if !self.engine.networked() {
            return Ok(());
        }
        let vars = crate::secrets::command::Vars {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            database: self.database.clone(),
        };
        self.password = crate::secrets::command::run(cmd, &vars, crate::secrets::command::TIMEOUT)?;
        Ok(())
    }

    pub fn label(&self) -> String {
        if !self.engine.networked() {
            return crate::workspace::file_label(&self.path);
        }
        // X12: a server source has no database to name.
        if self.server_level() {
            return format!("{}@{}:{}", self.user, self.host, self.port);
        }
        format!(
            "{}@{}:{}/{}",
            self.user, self.host, self.port, self.database
        )
    }
}

#[derive(Debug)]
pub enum Request {
    Connect(ConnectionInfo),
    Disconnect,
    LoadSchema,
    /// Run a statement and return one page of rows (plus a one-row look-ahead).
    Run {
        id: u64,
        sql: String,
        /// Bind parameters for engines that take them (see
        /// [`Dialect::binds_parameters`]); empty otherwise.
        params: Vec<Option<String>>,
        offset: usize,
        page_size: usize,
        mode: RunMode,
    },
    /// Submit staged grid edits: DELETE → UPDATE → INSERT in one transaction.
    /// `commit == false` leaves the transaction open (manual transaction mode).
    Submit {
        id: u64,
        statements: Vec<Dml>,
        commit: bool,
    },
    Commit,
    Rollback,
    /// Turn `default_transaction_read_only` on / off for this session (prod
    /// guard: the "allow writes for 10 minutes" window).
    SetReadOnly(bool),
    /// Write the whole result of `sql` to `path`, `fetch` rows at a time,
    /// reporting progress; `cancel` stops it between batches.
    Export {
        id: u64,
        sql: String,
        format: crate::export::Format,
        opts: crate::export::Options,
        path: std::path::PathBuf,
        fetch: usize,
        cancel: Arc<std::sync::atomic::AtomicBool>,
    },
    /// W2c: functions / procedures of the session's database.
    LoadRoutines,
    /// X12: the server's databases (a server source's own session).
    ListDatabases,
    /// X9: let go of the result a `Stream` run left open (also done before
    /// any other request on the session).
    CloseCursor,
    /// W2c: Import from CSV — read the file, run the prelude (CREATE /
    /// TRUNCATE) and the rows in one transaction; `cancel` rolls it back.
    Import {
        id: u64,
        job: crate::import::Job,
        cancel: Arc<std::sync::atomic::AtomicBool>,
    },
    /// W3a: Apply of an ERD design — DDL statements in order, inside one
    /// transaction when `transactional` (rolled back on the first error).
    ApplyDdl {
        id: u64,
        statements: Vec<String>,
        transactional: bool,
    },
}

#[derive(Debug)]
pub enum Response {
    Connected(String),
    Disconnected,
    ConnectError(String),
    Schema(Vec<TableInfo>),
    Rows {
        id: u64,
        page: Page,
        elapsed_ms: u128,
    },
    Affected {
        id: u64,
        count: u64,
        elapsed_ms: u128,
    },
    Submitted {
        id: u64,
        statements: usize,
        rows: u64,
        elapsed_ms: u128,
    },
    /// Transaction state of the session changed (`true` = open transaction).
    Tx {
        in_tx: bool,
        note: String,
    },
    Error {
        id: Option<u64>,
        message: String,
        elapsed_ms: u128,
        /// The statement that failed, when a submit sent several.
        statement: Option<String>,
    },
    /// A whole-result export wrote another batch of rows.
    ExportProgress {
        id: u64,
        rows: usize,
    },
    /// W2c: functions / procedures (answer to `LoadRoutines`).
    Routines(Vec<RoutineInfo>),
    /// X12: answer to `ListDatabases` (the error text when it failed).
    Databases(Result<Vec<DatabaseInfo>, String>),
    /// X9: the result a `Stream` run left open is closed now (before the
    /// next request, or on `CloseCursor`); `Fetch more` re-runs it.
    CursorClosed(CursorEnd),
    /// X9 (2): the open result sat unread for `idle` and was closed (its
    /// portal / stream and snapshot freed); `Fetch more` re-runs it.
    CursorIdle {
        end: CursorEnd,
        idle: Duration,
    },
    /// X15 (A1, A2): the session was opened again with the saved connection
    /// info, in `took`: after its connection was lost (`after_idle ==
    /// false`) or after it was closed for being idle. X15 review R1:
    /// `state_lost` = the old session had run a statement that leaves
    /// session state (`SET`, `USE`, temp tables, … see
    /// `sql::session_state`), which the new one does not have.
    Reconnected {
        took: Duration,
        after_idle: bool,
        state_lost: bool,
    },
    /// X15 (A2): the session sat unused for `idle` and was closed; the
    /// next request opens it again ([`Response::Reconnected`]).
    IdleClosed {
        idle: Duration,
    },
    /// W2c: an import wrote this many rows so far (of `total`).
    ImportProgress {
        id: u64,
        rows: usize,
        total: usize,
    },
    /// W2c: the import ended: committed, cancelled (rolled back) or failed
    /// (`error`, rolled back). `method` = "COPY" or "INSERT".
    Imported {
        id: u64,
        rows: usize,
        cancelled: bool,
        error: Option<String>,
        method: &'static str,
        elapsed_ms: u128,
    },
    /// W3a: an `ApplyDdl` ended. `done` statements are in effect (0 after a
    /// rollback); `failed` = index and message of the statement that failed.
    DdlApplied {
        id: u64,
        done: usize,
        total: usize,
        failed: Option<(usize, String)>,
        transactional: bool,
        elapsed_ms: u128,
    },
    /// The export finished and `path` is complete, or it was cancelled and
    /// nothing was left behind (X9: the `.partial` file is removed).
    Exported {
        id: u64,
        rows: usize,
        path: std::path::PathBuf,
        cancelled: bool,
        elapsed_ms: u128,
    },
}

pub enum RunOutcome {
    Rows(Page),
    Affected(u64),
}

pub struct DbHandle {
    tx: Sender<Request>,
    rx: Receiver<Response>,
    /// Set by the worker while a session is open.
    cancel: Arc<Mutex<Option<Canceller>>>,
    /// X9 (2): close an open result after this many ms unread (0 = never).
    idle_ms: Arc<AtomicU64>,
    /// X15 (A2): close the session after this many ms unused (0 = never).
    idle_close_ms: Arc<AtomicU64>,
    /// X15 (A4): what the connections popup shows of this session.
    info: Arc<Mutex<HandleInfo>>,
}

/// X15 (A4): the state of a session's connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Link {
    /// No connection (never connected, disconnected, lost).
    #[default]
    Closed,
    /// Connected.
    Open,
    /// Closed for being idle; the next request opens it again.
    Idle,
}

impl Link {
    pub fn label(self) -> &'static str {
        match self {
            Link::Closed => "closed",
            Link::Open => "connected",
            Link::Idle => "idle (closed)",
        }
    }
}

/// X15 (A4): a session as the connections popup lists it.
#[derive(Clone, Debug, Default)]
pub struct HandleInfo {
    pub link: Link,
    /// What it connected to (`user@host:port/db`, a file name).
    pub target: String,
    /// When a request was last sent or answered.
    pub last_used: Option<Instant>,
    /// The last statement sent (`Run` / `Export`), on one line.
    pub last_sql: Option<String>,
    /// X15 (A1): reconnects so far, and when the last one happened.
    pub reconnects: u32,
    pub reconnected_at: Option<Instant>,
}

impl HandleInfo {
    /// How long nothing has been sent or answered.
    pub fn idle_for(&self) -> Option<Duration> {
        self.last_used.map(|t| t.elapsed())
    }
}

/// X9 (2): default for [`DbHandle::set_cursor_idle`] (5 minutes, the
/// settings.json default `cursor_idle_min`).
pub const DEFAULT_CURSOR_IDLE: Duration =
    Duration::from_secs(dbreak_config::settings::DEFAULT_CURSOR_IDLE_MIN as u64 * 60);

impl DbHandle {
    pub fn spawn(repaint: impl Fn() + Send + 'static) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<Request>();
        let (res_tx, res_rx) = mpsc::channel::<Response>();
        let cancel: Arc<Mutex<Option<Canceller>>> = Arc::new(Mutex::new(None));
        let slot = cancel.clone();
        let idle_ms = Arc::new(AtomicU64::new(DEFAULT_CURSOR_IDLE.as_millis() as u64));
        let idle = idle_ms.clone();
        let idle_close_ms = Arc::new(AtomicU64::new(0));
        let idle_close = idle_close_ms.clone();
        let info = Arc::new(Mutex::new(HandleInfo::default()));
        let shared = info.clone();
        thread::Builder::new()
            .name("dbreak-db".into())
            .spawn(move || worker(req_rx, res_tx, slot, idle, idle_close, shared, repaint))
            .expect("spawn db worker");
        Self {
            tx: req_tx,
            rx: res_rx,
            cancel,
            idle_ms,
            idle_close_ms,
            info,
        }
    }

    /// X15 (A2): the idle-close time in effect (`None` = never).
    pub fn idle_close(&self) -> Option<Duration> {
        match self.idle_close_ms.load(Ordering::Relaxed) {
            0 => None,
            ms => Some(Duration::from_millis(ms)),
        }
    }

    /// X15 (A4): a snapshot of the session's state for the UI.
    pub fn info(&self) -> HandleInfo {
        self.info.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// X15 (A2): close the session once it has sat unused this long
    /// (`None` = never, the default). Never while a transaction or a
    /// result is open, nor an in-memory database; the next request opens
    /// it again ([`Response::IdleClosed`], [`Response::Reconnected`]).
    /// Takes effect within a couple of seconds, counted from the last use.
    pub fn set_idle_close(&self, after: Option<Duration>) {
        let ms = after.map_or(0, |d| (d.as_millis() as u64).max(1));
        self.idle_close_ms.store(ms, Ordering::Relaxed);
    }

    /// X9 (2): close a result left open by a stream cut once it has sat
    /// unread this long (`None` = keep it until the next statement). Takes
    /// effect the next time the worker waits for a request.
    pub fn set_cursor_idle(&self, after: Option<Duration>) {
        let ms = after.map_or(0, |d| (d.as_millis() as u64).max(1));
        self.idle_ms.store(ms, Ordering::Relaxed);
    }

    pub fn send(&self, req: Request) {
        if let Ok(mut g) = self.info.lock() {
            match &req {
                Request::Run { sql, .. } | Request::Export { sql, .. } => {
                    g.last_sql = Some(crate::text::clip(&crate::text::one_line(sql), 200));
                    g.last_used = Some(Instant::now());
                }
                Request::Connect(_) | Request::Disconnect | Request::CloseCursor => {}
                _ => g.last_used = Some(Instant::now()),
            }
        }
        // A worker that has stopped answers nothing; the UI sees the session end.
        let _ = self.tx.send(req);
    }

    pub fn try_recv(&self) -> Option<Response> {
        self.rx.try_recv().ok()
    }

    /// Wait up to `t` for the next response (MCP calls, off the UI thread).
    pub fn recv_timeout(&self, t: Duration) -> Option<Response> {
        self.rx.recv_timeout(t).ok()
    }

    /// Ask the server to stop the statement running now (out of band: the
    /// worker is busy with it). Returns false when the engine cannot.
    pub fn cancel(&self) -> bool {
        let c = self.cancel.lock().ok().and_then(|g| g.clone());
        match c {
            Some(f) => {
                f();
                true
            }
            None => false,
        }
    }
}

struct Session {
    /// The engine's driver behind [`lost::Watched`].
    driver: Box<dyn Driver>,
    /// X15 (A1): a call failed because the connection is gone.
    lost: lost::LostFlag,
    /// An explicit transaction is open (manual mode, a submit in progress,
    /// or X9: a `BEGIN` typed in the console).
    in_tx: bool,
    /// X9: the statement whose result the driver holds open (stream cut).
    cursor: Option<OpenCursor>,
    /// X15 review R1: a statement that leaves session state (`SET`, `USE`,
    /// temp tables, …) ran here: never idle-closed, and a reconnect says
    /// the state is lost.
    session_state: bool,
    /// X15 review R1: MySQL `set autocommit = 0` is in effect: every
    /// statement runs in a transaction until COMMIT / ROLLBACK.
    autocommit_off: bool,
}

/// X9: what a `Stream` request must match to continue the open result.
struct OpenCursor {
    sql: String,
    params: Vec<Option<String>>,
    /// Offset of the next row the driver will hand out.
    pos: usize,
}

impl Session {
    /// X9: close the open result (if any) before another request uses the
    /// connection.
    fn close_cursor(&mut self, rt: &tokio::runtime::Runtime) -> Option<CursorEnd> {
        self.cursor.take()?;
        if !self.driver.has_cursor() {
            return None;
        }
        Some(match rt.block_on(self.driver.close_cursor(self.in_tx)) {
            Ok(end) => end,
            Err(e) => {
                tracing::warn!("closing the open result: {}", describe(&e));
                CursorEnd::Closed
            }
        })
    }

    /// X9: after a console statement: follow BEGIN / COMMIT typed by the
    /// user, or ask the engine where it can tell, and report a change.
    fn sync_tx(
        &mut self,
        rt: &tokio::runtime::Runtime,
        sql: Option<&str>,
        extra: &mut Vec<Response>,
    ) {
        let d = self.driver.dialect();
        let f = d.flavor();
        if let Some(on) = sql.and_then(|s| crate::sql::autocommit_set(f, s)) {
            self.autocommit_off = !on;
        }
        if sql.is_some_and(|s| crate::sql::session_state(f, s)) {
            self.session_state = true;
        }
        let effect = sql.and_then(|s| crate::sql::tx_effect(f, s));
        let mut now = effect;
        // A plain read outside a transaction cannot open one: no need to
        // ask (MySQL answers with a round trip).
        let ask = self.in_tx
            || self.autocommit_off
            || effect.is_some()
            || !sql.is_some_and(|s| d.is_read(s));
        if ask
            && !self.driver.has_cursor()
            && let Ok(Some(engine)) = rt.block_on(self.driver.in_transaction())
        {
            now = Some(engine);
        }
        // X15 review R1: with autocommit off the next statement opens a
        // transaction again (after a COMMIT / ROLLBACK).
        if self.autocommit_off && effect != Some(false) {
            now = Some(true);
        }
        if let Some(v) = now
            && v != self.in_tx
        {
            self.in_tx = v;
            extra.push(Response::Tx {
                in_tx: v,
                note: if v {
                    "transaction started".into()
                } else {
                    "transaction ended".into()
                },
            });
        }
    }
}

impl Session {
    /// Review M1: a COMMIT failed. PostgreSQL (a deferred constraint) has
    /// ended the transaction, SQLite (busy) keeps it: ask the engine; with
    /// no answer, roll back so both sides agree. Returns the note to show.
    async fn after_failed_commit(&mut self, keep: bool) -> &'static str {
        let open = self.driver.in_transaction().await.ok().flatten();
        if keep && open == Some(true) {
            self.in_tx = true;
            return "COMMIT failed; the transaction is still open";
        }
        if open != Some(false) {
            self.driver
                .batch("ROLLBACK")
                .await
                .log_warn("ROLLBACK after a failed COMMIT");
        }
        self.in_tx = false;
        "COMMIT failed; the transaction was rolled back"
    }

    /// The engine aborted the open transaction after an error: roll it back
    /// (DataGrip's default for PostgreSQL) and tell the UI.
    fn rollback_after_error(&mut self, rt: &tokio::runtime::Runtime, extra: &mut Vec<Response>) {
        if self.in_tx && self.driver.dialect().error_aborts_tx() {
            rt.block_on(self.driver.batch("ROLLBACK"))
                .log_warn("ROLLBACK after an error");
            self.in_tx = false;
            extra.push(Response::Tx {
                in_tx: false,
                note: "transaction rolled back after an error".into(),
            });
        }
    }
}

/// X15 (A1): the note added to a request's error when the connection was
/// lost inside the user's transaction.
pub const LOST_IN_TX: &str = "connection lost; the transaction was rolled back by the server";

/// X15 review R2: the note when the connection broke under a statement that
/// ends the transaction (COMMIT, `Request::Commit`, a committing submit,
/// MySQL DDL): the server may have committed before it went away.
pub const LOST_COMMIT_UNKNOWN: &str = "connection lost while committing — the commit may or may \
     not have been applied; check before redoing the work";

/// X15 review R1: the Output / toast line after a reconnect of a session
/// that had session state.
pub const STATE_LOST: &str =
    "Reconnected — session state (SET / temp tables) was lost, run them again";

/// Review H4: the answer to a request that found its connection gone while
/// the session had state (`SET search_path`, `USE`, temp tables): on the new
/// connection the same text could write to another schema's table, so it is
/// not sent.
pub const STATE_LOST_NOT_RUN: &str = "not run: the connection was lost and DBreak reconnected, but the \
     session state (SET / USE / temp tables) is gone. Set it again, then run this again";

/// X15 (A1): the note added when the connection broke under a write that
/// was not run again.
pub const LOST_NOT_RETRIED: &str = "the connection broke while this ran; DBreak reconnected but did \
     not run it again (it may or may not have taken effect: check before running it again)";

/// X15 (A2): may this session be closed when idle and opened again later
/// without losing anything? Not an in-memory database (it would be gone).
fn idle_closable(info: &ConnectionInfo) -> bool {
    info.engine.networked() || !(info.path.is_empty() || info.path == ":memory:")
}

/// X15 (A1): a copy of `req` to run again after a reconnect, when running
/// it twice is harmless: plain reads ([`crate::sql::retry_safe`], X15
/// review R3: no transaction control, `SET`, `NOTIFY` or function with side
/// effects), schema / routine / database listings, exports of such reads
/// and the read-only switch. Writes are never repeated.
fn retry_copy(req: &Request, dialect: &dyn Dialect) -> Option<Request> {
    let safe = |sql: &str| dialect.is_read(sql) && crate::sql::retry_safe(dialect.flavor(), sql);
    Some(match req {
        Request::Run {
            id,
            sql,
            params,
            offset,
            page_size,
            mode,
        } if safe(sql) => Request::Run {
            id: *id,
            sql: sql.clone(),
            params: params.clone(),
            offset: *offset,
            page_size: *page_size,
            mode: *mode,
        },
        Request::LoadSchema => Request::LoadSchema,
        Request::LoadRoutines => Request::LoadRoutines,
        Request::ListDatabases => Request::ListDatabases,
        Request::SetReadOnly(on) => Request::SetReadOnly(*on),
        Request::Export {
            id,
            sql,
            format,
            opts,
            path,
            fetch,
            cancel,
        } if safe(sql) => Request::Export {
            id: *id,
            sql: sql.clone(),
            format: format.clone(),
            opts: opts.clone(),
            path: path.clone(),
            fetch: *fetch,
            cancel: cancel.clone(),
        },
        _ => return None,
    })
}

/// X15 review R2: does `req` end the user's transaction in a way that may
/// commit it: `Request::Commit`, a committing submit, or a console
/// statement that commits (`COMMIT`, `END`, `PREPARE TRANSACTION`, MySQL
/// DDL or `set autocommit = 1`), not ROLLBACK / ABORT.
fn ends_tx(req: &Request, dialect: &dyn Dialect) -> bool {
    match req {
        Request::Commit => true,
        Request::Submit { commit, .. } => *commit,
        Request::Run { sql, .. } => {
            let f = dialect.flavor();
            let first = crate::sql::words(f, sql).into_iter().next();
            match (first.as_deref(), crate::sql::tx_effect(f, sql)) {
                (Some("rollback" | "abort"), _) => false,
                // `COMMIT AND CHAIN` commits too.
                (Some("commit" | "end"), Some(_)) => true,
                (_, effect) => effect == Some(false),
            }
        }
        _ => false,
    }
}

/// Review H4: the refusal of a request whose meaning depends on the session
/// state a reconnect lost; `None` for requests that read the catalog or
/// change the session itself.
fn refuse_state_lost(req: &Request) -> Option<Response> {
    let message = STATE_LOST_NOT_RUN.to_owned();
    Some(match req {
        Request::Run { id, .. } | Request::Export { id, .. } | Request::Submit { id, .. } => {
            Response::Error {
                id: Some(*id),
                message,
                elapsed_ms: 0,
                statement: None,
            }
        }
        Request::Import { id, .. } => Response::Imported {
            id: *id,
            rows: 0,
            cancelled: false,
            error: Some(message),
            method: "INSERT",
            elapsed_ms: 0,
        },
        Request::ApplyDdl {
            id,
            statements,
            transactional,
        } => Response::DdlApplied {
            id: *id,
            done: 0,
            total: statements.len(),
            failed: Some((0, message)),
            transactional: *transactional,
            elapsed_ms: 0,
        },
        _ => return None,
    })
}

/// X15 (A1): add `note` to the error a response carries (no-op for a
/// success).
fn annotate(r: &mut Response, note: &str) {
    let add = |m: &mut String| {
        if !m.is_empty() {
            m.push('\n');
        }
        m.push_str(note);
    };
    match r {
        Response::Error { message, .. } => add(message),
        Response::Databases(Err(m)) => add(m),
        Response::Imported { error: Some(m), .. } => add(m),
        Response::DdlApplied {
            failed: Some((_, m)),
            ..
        } => add(m),
        _ => {}
    }
}

/// X15 (A2): how often a worker with a session open and no timer running
/// looks at its timer settings again.
const TIMER_POLL: Duration = Duration::from_secs(2);

/// X15: the session worker's state between requests.
struct Worker<R: Fn()> {
    tx: Sender<Response>,
    cancel: Arc<Mutex<Option<Canceller>>>,
    repaint: R,
    session: Option<Session>,
    /// X15 (A1, A2): how to open the session again (set by `Connect`,
    /// cleared by `Disconnect` and by a connection lost in a transaction).
    saved: Option<ConnectionInfo>,
    /// X15 (A2): the session was closed for being idle; the next request
    /// opens it again.
    idle_closed: bool,
    /// X15 (A1): the read-only state last set with `SetReadOnly`, set again
    /// on a new session when it differs from the connect default.
    read_only: Option<bool>,
    /// X15 (A2): when the last request finished.
    last_used: Instant,
    /// X15 (A4): shared with the handle.
    info: Arc<Mutex<HandleInfo>>,
}

impl<R: Fn()> Worker<R> {
    fn set_cancel(&self, c: Option<Canceller>) {
        if let Ok(mut g) = self.cancel.lock() {
            *g = c;
        }
    }

    fn send(&self, r: Response) {
        // The session handle may be dropped already (tab closed): nothing to tell.
        let _ = self.tx.send(r);
    }

    /// X15 (A4): note the link state (and the target, when given).
    fn set_link(&self, link: Link, target: Option<String>) {
        if let Ok(mut g) = self.info.lock() {
            g.link = link;
            if let Some(t) = target {
                g.target = t;
            }
        }
    }

    /// Open a session for `info` (password command run again): the driver
    /// behind its loss watch, and the label the UI shows.
    fn open(info: &ConnectionInfo) -> DbResult<(Session, String)> {
        let rt = crate::runtime();
        let mut info = info.clone();
        info.resolve_password()?;
        let driver = rt.block_on(connect(&info))?;
        debug_assert_eq!(driver.dialect().engine(), info.engine);
        // X12: a server source names the database it landed in.
        let label = match driver.current_database() {
            Some(db) if info.server_level() => format!("{} (via {db})", info.label()),
            _ => info.label(),
        };
        let flag = lost::LostFlag::default();
        Ok((
            Session {
                driver: Box::new(lost::Watched {
                    inner: driver,
                    lost: flag.clone(),
                }),
                lost: flag,
                in_tx: false,
                cursor: None,
                session_state: false,
                autocommit_off: false,
            },
            label,
        ))
    }

    /// X15 (A1, A2): open the saved session again and tell the UI. On
    /// failure the session stays closed (and forgotten: the UI shows
    /// Connect). `Ok(true)` = the old session's state (`SET`, temp tables)
    /// is lost.
    fn reconnect(&mut self, after_idle: bool) -> Result<bool, String> {
        let Some(info) = self.saved.clone() else {
            return Err("not connected".into());
        };
        let started = Instant::now();
        let state_lost = self.session.as_ref().is_some_and(|s| s.session_state);
        self.session = None;
        self.set_cancel(None);
        match Self::open(&info) {
            Ok((mut s, _)) => {
                if let Some(on) = self.read_only
                    && on != info.read_only
                    && let Err(e) = crate::runtime().block_on(s.driver.set_read_only(on))
                {
                    // Fail closed: a session that should refuse writes and
                    // does not is worse than none.
                    drop(s);
                    self.forget();
                    return Err(format!(
                        "the read-only state could not be restored: {}",
                        describe(&e)
                    ));
                }
                self.set_cancel(s.driver.canceller());
                self.session = Some(s);
                self.idle_closed = false;
                self.set_link(Link::Open, None);
                if let Ok(mut g) = self.info.lock() {
                    g.reconnects += 1;
                    g.reconnected_at = Some(Instant::now());
                }
                self.send(Response::Reconnected {
                    took: started.elapsed(),
                    after_idle,
                    state_lost,
                });
                Ok(state_lost)
            }
            Err(e) => {
                self.forget();
                Err(describe(&e))
            }
        }
    }

    /// Drop the session and what would open it again.
    fn forget(&mut self) {
        self.session = None;
        self.saved = None;
        self.idle_closed = false;
        self.read_only = None;
        self.set_cancel(None);
        self.set_link(Link::Closed, None);
    }

    /// X15 (A1): the connection died inside the user's transaction: the
    /// server rolled it back (`note` = [`LOST_IN_TX`]) or, under a commit,
    /// may have committed it ([`LOST_COMMIT_UNKNOWN`]); nothing is retried
    /// and the UI shows Connect.
    fn lost_in_tx(&mut self, extra: &mut Vec<Response>, note: &str) {
        self.forget();
        extra.retain(|r| !matches!(r, Response::Tx { .. }));
        extra.push(Response::Tx {
            in_tx: false,
            note: note.into(),
        });
        extra.push(Response::Disconnected);
    }

    /// X15 (A1, A2): before a request that needs the session: open it
    /// again when it was idle-closed or the engine already knows the
    /// connection is gone. Returns false when the request must be answered
    /// without a session. `state_lost` is set when the new session lacks
    /// what `SET` / temp tables left in the old one.
    fn ensure_open(&mut self, extra: &mut Vec<Response>, state_lost: &mut bool) -> bool {
        if self.session.is_none() {
            if !self.idle_closed {
                return false;
            }
            return match self.reconnect(true) {
                Ok(lost) => {
                    *state_lost = lost;
                    true
                }
                Err(e) => {
                    self.send(Response::ConnectError(e));
                    extra.push(Response::Disconnected);
                    false
                }
            };
        }
        let gone = self
            .session
            .as_ref()
            .is_some_and(|s| s.lost.get() || s.driver.is_closed());
        if !gone {
            return true;
        }
        if self.session.as_ref().is_some_and(|s| s.in_tx) {
            self.send(Response::Error {
                id: None,
                message: LOST_IN_TX.into(),
                elapsed_ms: 0,
                statement: None,
            });
            self.lost_in_tx(extra, LOST_IN_TX);
            return false;
        }
        match self.reconnect(false) {
            Ok(lost) => {
                *state_lost = lost;
                true
            }
            Err(e) => {
                self.send(Response::ConnectError(e));
                extra.push(Response::Disconnected);
                false
            }
        }
    }

    /// How long the worker may wait for the next request before an idle
    /// rule applies, and which one: `(wait, true)` = close the open
    /// result (X9 (2)), `(wait, false)` = close the session (X15 A2).
    fn next_deadline(
        &self,
        cursor_idle: Option<Duration>,
        idle_close: Option<Duration>,
    ) -> Option<(Duration, bool)> {
        let s = self.session.as_ref()?;
        let since = self.last_used.elapsed();
        if s.cursor.is_some() {
            // The open result goes first; the session can only idle out
            // once nothing is open.
            return cursor_idle.map(|d| (d.saturating_sub(since), true));
        }
        // X15 review R1: closing would lose what `SET` / `USE` / temp
        // tables left in the session.
        if s.in_tx || s.session_state || !self.saved.as_ref().is_some_and(idle_closable) {
            return None;
        }
        idle_close.map(|d| (d.saturating_sub(since), false))
    }

    /// X15 (A2): close the session for being idle; the saved connection
    /// info stays, so the next request opens it again.
    fn close_idle(&mut self, idle: Duration) {
        self.session = None;
        self.set_cancel(None);
        self.idle_closed = true;
        self.set_link(Link::Idle, None);
        self.send(Response::IdleClosed { idle });
        (self.repaint)();
    }

    /// Run one request on the session (or answer that there is none).
    /// `None` = nothing to answer (`CloseCursor`).
    fn handle(&mut self, req: Request, extra: &mut Vec<Response>) -> Option<Response> {
        let rt = crate::runtime();
        let started = Instant::now();
        let req = match req {
            // X9: closed before the request, when one was open.
            Request::CloseCursor => return None,
            Request::Connect(info) => {
                return Some(match Self::open(&info) {
                    Ok((s, label)) => {
                        self.set_cancel(s.driver.canceller());
                        self.session = Some(s);
                        self.saved = Some(info);
                        self.idle_closed = false;
                        self.read_only = None;
                        self.set_link(Link::Open, Some(label.clone()));
                        Response::Connected(label)
                    }
                    Err(e) => Response::ConnectError(describe(&e)),
                });
            }
            Request::Disconnect => {
                self.forget();
                return Some(Response::Disconnected);
            }
            other => other,
        };
        let tx = &self.tx;
        let repaint = &self.repaint;
        let session = &mut self.session;
        Some(match req {
            // Answered above.
            Request::CloseCursor | Request::Connect(_) | Request::Disconnect => not_connected(None),
            Request::LoadSchema => match session {
                Some(s) => match rt.block_on(s.driver.load_schema()) {
                    Ok(t) => Response::Schema(t),
                    Err(e) => error(None, e),
                },
                None => not_connected(None),
            },
            Request::Run {
                id,
                sql,
                params,
                offset,
                page_size,
                mode,
            } => match session {
                Some(s) => {
                    // X9: the open result of this very statement, at this
                    // offset: continue it instead of running it again.
                    let continues = s.cursor.is_some();
                    // X9 (2): a read that may be cut inside the user's
                    // transaction gets a savepoint first, so closing it can
                    // cancel instead of reading every remaining row.
                    let mut savepoint = false;
                    if !continues
                        && mode == RunMode::Stream
                        && s.in_tx
                        && s.driver.dialect().is_read(&sql)
                        && returns_rows(s.driver.dialect().flavor(), &sql)
                    {
                        savepoint = rt
                            .block_on(s.driver.cut_savepoint())
                            .log_warn("SAVEPOINT before a cut read")
                            .unwrap_or(false);
                    }
                    let result = if continues {
                        rt.block_on(s.driver.fetch_more(offset, page_size))
                            .map(RunOutcome::Rows)
                    } else {
                        rt.block_on(s.driver.run(&sql, &params, offset, page_size, mode))
                    };
                    if (savepoint || continues) && !s.driver.has_cursor() {
                        rt.block_on(s.driver.release_cut_savepoint(result.is_ok()))
                            .log_warn("RELEASE SAVEPOINT after a read");
                    }
                    if mode == RunMode::Stream
                        && s.driver.has_cursor()
                        && let Ok(RunOutcome::Rows(page)) = &result
                    {
                        s.cursor = Some(OpenCursor {
                            sql: sql.clone(),
                            params: params.clone(),
                            pos: page.offset + page.rows.len(),
                        });
                    } else {
                        s.cursor = None;
                    }
                    match result {
                        Ok(RunOutcome::Rows(page)) => {
                            if !continues {
                                s.sync_tx(rt, Some(&sql), extra);
                            }
                            Response::Rows {
                                id,
                                page,
                                elapsed_ms: started.elapsed().as_millis(),
                            }
                        }
                        Ok(RunOutcome::Affected(count)) => {
                            s.sync_tx(rt, Some(&sql), extra);
                            Response::Affected {
                                id,
                                count,
                                elapsed_ms: started.elapsed().as_millis(),
                            }
                        }
                        Err(e) => {
                            s.rollback_after_error(rt, extra);
                            s.sync_tx(rt, None, extra);
                            Response::Error {
                                id: Some(id),
                                message: describe(&e),
                                elapsed_ms: started.elapsed().as_millis(),
                                statement: None,
                            }
                        }
                    }
                }
                None => not_connected(Some(id)),
            },
            Request::Export {
                id,
                sql,
                format,
                opts,
                path,
                fetch,
                cancel,
            } => match session {
                // Review H2: an export runs its statement again; a write
                // (`insert … returning`) must not happen twice.
                Some(s) if !s.driver.dialect().is_read(&sql) => Response::Error {
                    id: Some(id),
                    message: EXPORT_WRITES.into(),
                    elapsed_ms: 0,
                    statement: None,
                },
                Some(s) => {
                    let progress = |rows: usize| {
                        // Progress is advisory: a gone receiver only means nobody watches.
                        let _ = tx.send(Response::ExportProgress { id, rows });
                        repaint();
                    };
                    // X9: write `<name>.partial`, rename when complete; a
                    // cancel or an error removes it, never leaving a file
                    // that looks whole but is not.
                    let partial = partial_path(&path);
                    // A leftover from a crashed export (or a link) goes
                    // first; the file itself is then created new.
                    if std::fs::symlink_metadata(&partial).is_ok() {
                        std::fs::remove_file(&partial).log_warn("remove a leftover partial export");
                    }
                    let job = ExportJob {
                        sql,
                        format,
                        opts,
                        path: partial.clone(),
                        fetch,
                        cancel,
                    };
                    let in_tx = s.in_tx;
                    let result = rt
                        .block_on(s.driver.export(job, in_tx, &progress))
                        .and_then(|(rows, cancelled)| {
                            if cancelled {
                                std::fs::remove_file(&partial)
                                    .log_warn("remove the partial export after cancel");
                            } else {
                                std::fs::rename(&partial, &path).map_err(DriverError::LocalFile)?;
                            }
                            Ok((rows, cancelled))
                        });
                    if result.is_err() && std::fs::symlink_metadata(&partial).is_ok() {
                        std::fs::remove_file(&partial)
                            .log_warn("remove the partial export after an error");
                    }
                    match result {
                        Ok((rows, cancelled)) => Response::Exported {
                            id,
                            rows,
                            path,
                            cancelled,
                            elapsed_ms: started.elapsed().as_millis(),
                        },
                        Err(e) => {
                            // The user's own transaction was open and the
                            // engine aborted it; a file that could not be
                            // written leaves it as it was.
                            if !matches!(e, DriverError::LocalFile(_)) {
                                s.rollback_after_error(rt, extra);
                            }
                            Response::Error {
                                id: Some(id),
                                message: describe(&e),
                                elapsed_ms: started.elapsed().as_millis(),
                                statement: None,
                            }
                        }
                    }
                }
                None => not_connected(Some(id)),
            },
            Request::LoadRoutines => match session {
                Some(s) => match rt.block_on(s.driver.load_routines()) {
                    Ok(r) => Response::Routines(r),
                    Err(e) => {
                        tracing::warn!("routines not loaded: {}", describe(&e));
                        Response::Routines(Vec::new())
                    }
                },
                None => Response::Routines(Vec::new()),
            },
            Request::ListDatabases => Response::Databases(match session {
                Some(s) => rt
                    .block_on(s.driver.list_databases())
                    .map_err(|e| describe(&e)),
                None => Err("not connected".to_owned()),
            }),
            Request::Import { id, job, cancel } => match session {
                Some(s) => {
                    let progress = |rows: usize, total: usize| {
                        // Progress is advisory: a gone receiver only means nobody watches.
                        let _ = tx.send(Response::ImportProgress { id, rows, total });
                        repaint();
                    };
                    let (rows, cancelled, error, method) =
                        run_import(rt, s, &job, &cancel, &progress);
                    Response::Imported {
                        id,
                        rows,
                        cancelled,
                        error,
                        method,
                        elapsed_ms: started.elapsed().as_millis(),
                    }
                }
                None => Response::Imported {
                    id,
                    rows: 0,
                    cancelled: false,
                    error: Some("not connected".into()),
                    method: "INSERT",
                    elapsed_ms: 0,
                },
            },
            Request::ApplyDdl {
                id,
                statements,
                transactional,
            } => {
                let total = statements.len();
                let (done, failed) = match session {
                    Some(s) if s.in_tx => (
                        0,
                        Some((
                            0,
                            "a transaction is open in this console: commit or roll back first"
                                .to_owned(),
                        )),
                    ),
                    Some(s) => rt.block_on(apply_ddl(s, &statements, transactional)),
                    None => (0, Some((0, "not connected".to_owned()))),
                };
                Response::DdlApplied {
                    id,
                    done,
                    total,
                    failed,
                    transactional,
                    elapsed_ms: started.elapsed().as_millis(),
                }
            }
            Request::Submit {
                id,
                statements,
                commit,
            } => match session {
                Some(s) => {
                    let n = statements.len();
                    let was_in_tx = s.in_tx;
                    match rt.block_on(submit(s, &statements, commit)) {
                        Ok(rows) => {
                            if s.in_tx {
                                extra.push(Response::Tx {
                                    in_tx: true,
                                    note: format!("{n} statements pending commit"),
                                });
                            }
                            Response::Submitted {
                                id,
                                statements: n,
                                rows,
                                elapsed_ms: started.elapsed().as_millis(),
                            }
                        }
                        Err((e, failed)) => {
                            if s.in_tx {
                                extra.push(Response::Tx {
                                    in_tx: true,
                                    note: "submit undone; the transaction goes on".into(),
                                });
                            } else if was_in_tx {
                                extra.push(Response::Tx {
                                    in_tx: false,
                                    note: "transaction rolled back".into(),
                                });
                            }
                            Response::Error {
                                id: Some(id),
                                message: describe(&e),
                                elapsed_ms: started.elapsed().as_millis(),
                                statement: failed
                                    .and_then(|i| statements.get(i))
                                    .map(|d| d.preview.clone()),
                            }
                        }
                    }
                }
                None => not_connected(Some(id)),
            },
            Request::SetReadOnly(on) => match session {
                Some(s) => match rt.block_on(s.driver.set_read_only(on)) {
                    Ok(()) => {
                        // Review W2: SQLite opens its file again for this,
                        // so the old cancel handle points nowhere.
                        if let Ok(mut g) = self.cancel.lock() {
                            *g = s.driver.canceller();
                        }
                        Response::Tx {
                            in_tx: s.in_tx,
                            note: if on {
                                "session is read-only again".into()
                            } else {
                                "writes allowed on this session".into()
                            },
                        }
                    }
                    Err(e) => error(None, e),
                },
                None => Response::Tx {
                    in_tx: false,
                    note: String::new(),
                },
            },
            Request::Commit | Request::Rollback => match session {
                Some(s) => {
                    let verb = if matches!(req, Request::Commit) {
                        "COMMIT"
                    } else {
                        "ROLLBACK"
                    };
                    if !s.in_tx {
                        Response::Tx {
                            in_tx: false,
                            note: "no open transaction".into(),
                        }
                    } else {
                        match rt.block_on(s.driver.batch(verb)) {
                            Ok(_) => {
                                s.in_tx = false;
                                Response::Tx {
                                    in_tx: false,
                                    note: format!("{} done", verb.to_ascii_lowercase()),
                                }
                            }
                            Err(e) => {
                                let note = if verb == "COMMIT" {
                                    rt.block_on(s.after_failed_commit(true))
                                } else {
                                    s.in_tx = false;
                                    "ROLLBACK failed"
                                };
                                extra.push(Response::Tx {
                                    in_tx: s.in_tx,
                                    note: note.into(),
                                });
                                error(None, e)
                            }
                        }
                    }
                }
                None => not_connected(None),
            },
        })
    }
}

fn worker(
    rx: Receiver<Request>,
    tx: Sender<Response>,
    cancel: Arc<Mutex<Option<Canceller>>>,
    idle_ms: Arc<AtomicU64>,
    idle_close_ms: Arc<AtomicU64>,
    info: Arc<Mutex<HandleInfo>>,
    repaint: impl Fn(),
) {
    let rt = crate::runtime();
    let mut w = Worker {
        tx,
        cancel,
        repaint,
        session: None,
        saved: None,
        idle_closed: false,
        read_only: None,
        last_used: Instant::now(),
        info,
    };
    let millis = |a: &AtomicU64| match a.load(Ordering::Relaxed) {
        0 => None,
        ms => Some(Duration::from_millis(ms)),
    };

    loop {
        // X9 (2): an open result holds a snapshot (and locks) on the
        // server; one nobody reads for `idle_ms` is closed. X15 (A2): a
        // session nobody used for `idle_close_ms` is closed and opened
        // again by the next request.
        let cursor_idle = millis(&idle_ms);
        let idle_close = millis(&idle_close_ms);
        let req = match w.next_deadline(cursor_idle, idle_close) {
            // X15 review R9: never sleep past `TIMER_POLL`, so a limit
            // made shorter while waiting (Settings, 30 → 1 min) is read
            // again without a request.
            Some((wait, cursor)) => match rx.recv_timeout(wait.min(TIMER_POLL)) {
                Ok(r) => r,
                Err(mpsc::RecvTimeoutError::Timeout) if wait > TIMER_POLL => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if !cursor {
                        w.close_idle(idle_close.unwrap_or_default());
                    } else if let Some(s) = w.session.as_mut()
                        && let Some(end) = s.close_cursor(rt)
                    {
                        w.send(Response::CursorIdle {
                            end,
                            idle: cursor_idle.unwrap_or_default(),
                        });
                        (w.repaint)();
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
            // X15 (A2): with a session open, wake now and then so a timer
            // switched on while waiting takes effect without a request.
            None if w.session.is_some() => match rx.recv_timeout(TIMER_POLL) {
                Ok(r) => r,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(r) => r,
                Err(_) => break,
            },
        };
        // X9: a request that does not continue the open result closes it
        // first (transaction-aware, see `Driver::close_cursor`).
        let mut continuing = false;
        if let Some(s) = &mut w.session {
            continuing = match &req {
                Request::Run {
                    mode: RunMode::Stream,
                    sql,
                    params,
                    offset,
                    ..
                } => s
                    .cursor
                    .as_ref()
                    .is_some_and(|c| c.sql == *sql && c.params == *params && c.pos == *offset),
                _ => false,
            };
            if !continuing
                && s.cursor.is_some()
                && let Some(end) = s.close_cursor(rt)
            {
                // The session handle may be dropped already (tab closed): nothing to tell.
                let _ = w.tx.send(Response::CursorClosed(end));
            }
        }
        let mut extra: Vec<Response> = Vec::new();
        let needs_session = !matches!(
            req,
            Request::Connect(_) | Request::Disconnect | Request::CloseCursor
        );
        // X15 (A1, A2): open the session again first when it was closed
        // for being idle or its connection is known to be gone.
        let mut state_lost = false;
        if needs_session && !w.ensure_open(&mut extra, &mut state_lost) {
            continuing = false;
        }
        if state_lost && let Some(refused) = refuse_state_lost(&req) {
            w.last_used = Instant::now();
            w.send(refused);
            for r in extra {
                w.send(r);
            }
            (w.repaint)();
            continue;
        }
        if continuing && w.session.as_ref().is_some_and(|s| s.cursor.is_none()) {
            continuing = false;
        }
        let was_in_tx = w.session.as_ref().is_some_and(|s| s.in_tx);
        // X15 review R2: a request that ends the transaction; if the
        // connection breaks under it the outcome is unknown.
        let commits = w
            .session
            .as_ref()
            .is_some_and(|s| ends_tx(&req, s.driver.dialect()));
        let retry = w
            .session
            .as_ref()
            .and_then(|s| retry_copy(&req, s.driver.dialect()));
        let refusable = refuse_state_lost(&req).is_some();
        let set_read_only = match (&req, &w.session) {
            (Request::SetReadOnly(on), Some(_)) => Some(*on),
            _ => None,
        };
        let Some(mut response) = w.handle(req, &mut extra) else {
            w.last_used = Instant::now();
            (w.repaint)();
            continue;
        };
        // X15 (A1): the connection died under this request.
        if needs_session && w.session.as_ref().is_some_and(|s| s.lost.get()) {
            if was_in_tx {
                let note = if commits {
                    LOST_COMMIT_UNKNOWN
                } else {
                    LOST_IN_TX
                };
                annotate(&mut response, note);
                w.lost_in_tx(&mut extra, note);
            } else {
                match w.reconnect(false) {
                    Ok(true) if refusable => {
                        let note = if retry.is_some() {
                            STATE_LOST_NOT_RUN
                        } else {
                            LOST_NOT_RETRIED
                        };
                        annotate(&mut response, note);
                        if continuing {
                            extra.push(Response::CursorClosed(CursorEnd::Closed));
                        }
                    }
                    Ok(_) => match retry.filter(|_| !continuing) {
                        Some(again) => {
                            extra.clear();
                            if let Some(r) = w.handle(again, &mut extra) {
                                response = r;
                            }
                        }
                        None if continuing => {
                            annotate(
                                &mut response,
                                "the connection broke; DBreak reconnected, the open result is \
                                 gone (Fetch more runs the statement again)",
                            );
                            extra.push(Response::CursorClosed(CursorEnd::Closed));
                        }
                        None => annotate(&mut response, LOST_NOT_RETRIED),
                    },
                    Err(e) => {
                        annotate(&mut response, &format!("reconnect failed: {e}"));
                        extra.push(Response::Disconnected);
                    }
                }
            }
        }
        if let (Some(on), Response::Tx { .. }) = (set_read_only, &response) {
            w.read_only = Some(on);
        }
        w.last_used = Instant::now();
        if let Ok(mut g) = w.info.lock() {
            g.last_used = Some(w.last_used);
        }
        if w.tx.send(response).is_err() {
            break;
        }
        for r in extra {
            w.send(r);
        }
        (w.repaint)();
    }
}

/// W3a: run DDL statements in order; in one transaction when asked (the
/// first error rolls everything back), else one by one (MySQL commits each
/// DDL statement implicitly). Returns how many are in effect and the failure.
/// Review #11: only a statement that returns rows can be cut, so only it
/// gets the `dbreak_cut` savepoint. The classifier counts transaction
/// control (`rollback to savepoint x`, `release x`, `commit`, `set …`) as
/// reads; a savepoint around those is destroyed by them, and the RELEASE
/// after it fails and aborts the user's transaction.
fn returns_rows(f: Flavor, sql: &str) -> bool {
    matches!(
        crate::sql::words(f, sql).first().map(String::as_str),
        Some("select" | "with" | "values" | "table" | "show" | "explain")
    )
}

async fn apply_ddl(
    s: &mut Session,
    statements: &[String],
    transactional: bool,
) -> (usize, Option<(usize, String)>) {
    if transactional && let Err(e) = s.driver.batch("BEGIN").await {
        return (0, Some((0, describe(&e))));
    }
    for (i, st) in statements.iter().enumerate() {
        if let Err(e) = s.driver.batch(st).await {
            if transactional {
                s.driver
                    .batch("ROLLBACK")
                    .await
                    .log_warn("ROLLBACK of a failed batch");
                return (0, Some((i, describe(&e))));
            }
            return (i, Some((i, describe(&e))));
        }
    }
    if transactional && let Err(e) = s.driver.batch("COMMIT").await {
        s.driver
            .batch("ROLLBACK")
            .await
            .log_warn("ROLLBACK after a failed COMMIT");
        return (0, Some((statements.len(), describe(&e))));
    }
    (statements.len(), None)
}

/// Execute staged DML inside one transaction (DELETE → UPDATE → INSERT, as
/// built by the app). Every parameter is sent as text; the driver or the SQL
/// converts it to the column type. On failure, also says which statement
/// failed (index into `statements`).
async fn submit(
    session: &mut Session,
    statements: &[Dml],
    commit: bool,
) -> Result<u64, (DriverError, Option<usize>)> {
    // Review #36: inside the user's own transaction the submit gets a
    // savepoint, so a failure undoes only the submit, not the console work
    // done before it in the same transaction.
    let savepoint = session.in_tx && session.driver.dialect().savepoints();
    if !session.in_tx {
        session.driver.batch("BEGIN").await.map_err(|e| (e, None))?;
        session.in_tx = true;
    } else if savepoint {
        session
            .driver
            .batch(&format!("SAVEPOINT {SUBMIT_SAVEPOINT}"))
            .await
            .map_err(|e| (e, None))?;
    }
    let undone = if savepoint {
        "rolled back to before the submit (the transaction goes on)"
    } else {
        "rolled back"
    };
    let mut touched = 0u64;
    let mut current = 0usize;
    let mut result: DbResult<()> = Ok(());
    for (i, d) in statements.iter().enumerate() {
        current = i;
        match session.driver.execute_dml(d).await {
            Ok(n) if n != d.expected => {
                result = Err(err!(
                    "{} affected {} rows, expected {} — {undone}",
                    d.sql
                        .split_whitespace()
                        .take(3)
                        .collect::<Vec<_>>()
                        .join(" "),
                    n,
                    d.expected
                ));
                break;
            }
            Ok(n) => touched += n,
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    match result {
        Ok(()) => {
            if savepoint {
                session
                    .driver
                    .batch(&format!("RELEASE SAVEPOINT {SUBMIT_SAVEPOINT}"))
                    .await
                    .log_warn("RELEASE SAVEPOINT after a submit");
            }
            if commit {
                if let Err(e) = session.driver.batch("COMMIT").await {
                    session.after_failed_commit(false).await;
                    return Err((e, None));
                }
                session.in_tx = false;
            }
            Ok(touched)
        }
        Err(e) => {
            // One statement per call (MySQL takes one at a time).
            let back = savepoint
                && session
                    .driver
                    .batch(&format!("ROLLBACK TO SAVEPOINT {SUBMIT_SAVEPOINT}"))
                    .await
                    .log_warn("ROLLBACK TO SAVEPOINT of a failed submit")
                    .is_some();
            if back {
                session
                    .driver
                    .batch(&format!("RELEASE SAVEPOINT {SUBMIT_SAVEPOINT}"))
                    .await
                    .log_warn("RELEASE SAVEPOINT of a failed submit");
            }
            if !back {
                session
                    .driver
                    .batch("ROLLBACK")
                    .await
                    .log_warn("ROLLBACK of a failed submit");
                session.in_tx = false;
            }
            Err((e, Some(current)))
        }
    }
}

/// Review H2: the worker's refusal of an export that would write.
pub const EXPORT_WRITES: &str = "not exported: this statement writes, and an export would run it \
     again. Export the rows already loaded instead";

/// Review #36: the savepoint a submit inside the user's transaction sets.
const SUBMIT_SAVEPOINT: &str = "dbreak_submit";

/// Rows per COPY chunk (one progress step).
const COPY_CHUNK: usize = 5_000;

/// W2c: run one import on the session: read + parse the whole file, BEGIN,
/// prelude, rows (COPY where the driver has it, else batched INSERTs),
/// COMMIT; ROLLBACK on error or cancel. Returns (rows, cancelled, error,
/// method). MySQL commits DDL implicitly, so a created table survives a
/// cancel there.
fn run_import(
    rt: &tokio::runtime::Runtime,
    s: &mut Session,
    job: &crate::import::Job,
    cancel: &std::sync::atomic::AtomicBool,
    progress: &dyn Fn(usize, usize),
) -> (usize, bool, Option<String>, &'static str) {
    use std::sync::atomic::Ordering;
    let mut method = "INSERT";
    if s.in_tx {
        return (
            0,
            false,
            Some("a transaction is open in this console: commit or roll back first".into()),
            method,
        );
    }
    let text = match crate::import::read_for_import(
        &job.path,
        dbreak_core::limits::MAX_CSV_IMPORT_BYTES,
    ) {
        Ok(t) => t,
        Err(e) => return (0, false, Some(format!("cannot read the file: {e}")), method),
    };
    let recs = crate::import::data_records(&text, &job.csv);
    drop(text);
    let total = recs.len();
    let d = s.driver.dialect();
    let result: DbResult<(usize, bool)> = rt.block_on(async {
        s.driver.batch("BEGIN").await?;
        for p in &job.prelude {
            s.driver.batch(p).await?;
        }
        // Review H6: MySQL committed before a CREATE TABLE in the prelude;
        // without a new BEGIN every batch of rows would commit by itself.
        let commits = |p: &String| crate::sql::tx_effect(d.flavor(), p) == Some(false);
        if job.prelude.iter().any(commits) {
            s.driver.batch("BEGIN").await?;
        }
        progress(0, total);
        if job.copy {
            let sql = crate::import::copy_sql(d, &job.table, &job.columns);
            let chunks: Vec<(Vec<u8>, usize)> = recs
                .chunks(COPY_CHUNK)
                .map(|c| (crate::import::copy_chunk(c, &job.columns, job), c.len()))
                .collect();
            let sizes: Vec<usize> = chunks.iter().map(|c| c.1).collect();
            let step = |i: usize| progress(sizes[..=i.min(sizes.len() - 1)].iter().sum(), total);
            if let Some(fut) = s.driver.copy_in(&sql, chunks, &step, cancel) {
                method = "COPY";
                let (n, stopped) = fut.await?;
                return Ok((n as usize, stopped));
            }
        }
        let per = crate::import::batch_size(job.engine, job.columns.len(), job.batch_rows);
        let mut done = 0usize;
        for chunk in recs.chunks(per) {
            if cancel.load(Ordering::Relaxed) {
                return Ok((done, true));
            }
            let dml = Dml {
                sql: crate::import::insert_sql(d, &job.table, &job.columns, chunk.len()),
                preview: String::new(),
                params: chunk
                    .iter()
                    .flat_map(|r| crate::import::record_params(r, &job.columns, job))
                    .collect(),
                expected: chunk.len() as u64,
            };
            s.driver.execute_dml(&dml).await?;
            done += chunk.len();
            progress(done, total);
        }
        Ok((done, false))
    });
    match result {
        Ok((rows, false)) => match rt.block_on(s.driver.batch("COMMIT")) {
            Ok(()) => (rows, false, None, method),
            Err(e) => {
                rt.block_on(s.driver.batch("ROLLBACK"))
                    .log_warn("ROLLBACK after a failed import COMMIT");
                (0, false, Some(describe(&e)), method)
            }
        },
        Ok((_, true)) => {
            rt.block_on(s.driver.batch("ROLLBACK"))
                .log_warn("ROLLBACK of a cancelled import");
            (0, true, None, method)
        }
        Err(e) => {
            rt.block_on(s.driver.batch("ROLLBACK"))
                .log_warn("ROLLBACK of a failed import");
            (0, false, Some(describe(&e)), method)
        }
    }
}

fn error(id: Option<u64>, e: DriverError) -> Response {
    Response::Error {
        id,
        message: describe(&e),
        elapsed_ms: 0,
        statement: None,
    }
}

/// "db error" alone helps nobody: each engine adds its own detail.
pub fn describe(e: &DriverError) -> String {
    let found: Option<String> = None;
    #[cfg(feature = "postgres")]
    let found = found.or_else(|| postgres::describe(e));
    #[cfg(feature = "sqlite")]
    let found = found.or_else(|| sqlite::describe(e));
    #[cfg(feature = "mysql")]
    let found = found.or_else(|| mysql::describe(e));
    #[cfg(feature = "duckdb")]
    let found = found.or_else(|| duckdb::describe(e));
    found.unwrap_or_else(|| e.to_string())
}

/// Waits for an in-process engine's cursor thread (SQLite, DuckDB) that has
/// finished or was told to stop; a panic in it is logged, not dropped.
#[cfg(any(feature = "sqlite", feature = "duckdb"))]
pub(crate) fn join_cursor(thread: thread::JoinHandle<()>, engine: &str) {
    if thread.join().is_err() {
        tracing::warn!("the {engine} cursor thread panicked");
    }
}

/// X7: the engine's cargo feature is off in this build.
#[cfg(not(all(
    feature = "postgres",
    feature = "sqlite",
    feature = "mysql",
    feature = "duckdb"
)))]
fn not_built(engine: Engine) -> DriverError {
    err!(
        "this build of DBreak has no {} support (cargo feature `{}`)",
        engine.label(),
        match engine {
            Engine::Postgres => "postgres",
            Engine::Sqlite => "sqlite",
            Engine::Mysql => "mysql",
            Engine::Duckdb => "duckdb",
        }
    )
}

fn not_connected(id: Option<u64>) -> Response {
    Response::Error {
        id,
        message: "not connected".into(),
        elapsed_ms: 0,
        statement: None,
    }
}

#[cfg(test)]
mod export_file_tests {
    use super::*;

    /// Review #27: the `.partial` file is always new; an existing file or a
    /// link at that name is refused, never written through.
    #[test]
    fn the_partial_export_file_is_always_new() {
        let dir = std::env::temp_dir().join(format!("dbreak-partial-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let target = dir.join("victim.txt");
        std::fs::write(&target, "keep").expect("victim");
        let partial = partial_path(&dir.join("out.csv"));
        assert!(create_export_file(&partial).is_ok());
        assert!(create_export_file(&partial).is_err(), "an existing file");
        std::fs::remove_file(&partial).expect("remove");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, &partial).expect("link");
            assert!(create_export_file(&partial).is_err(), "a link");
            assert_eq!(
                std::fs::read_to_string(&target).ok().as_deref(),
                Some("keep")
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
