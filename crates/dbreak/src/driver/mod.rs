//! Database drivers (V5): the request / response protocol the app talks, the
//! [`Driver`] trait every engine implements, the [`Dialect`] trait of pure
//! SQL-text helpers, and the worker that runs one session.
//!
//! One background thread, one tokio runtime, one connection per handle —
//! "one session = one connection": every request is queued on the same
//! session and answered in order. The UI never blocks.

use std::future::Future;
use std::pin::Pin;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use crate::logging::LogErr;
use crate::workspace::{DataSource, SshTunnel, SslMode};

pub mod mysql;
pub mod postgres;
pub mod sqlite;

pub use crate::workspace::Kind as Engine;

// ------------------------------------------------------------------ dialect

/// What a column's values are, for alignment, sorting, stats and export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TypeKind {
    Number,
    #[default]
    Text,
    /// date / time / timestamp: compared chronologically.
    Date,
    Json,
    Bool,
    Bytes,
}

impl TypeKind {
    /// The coarser kind the grid's sort / filter code compares by.
    pub fn view(self) -> crate::view::Kind {
        use crate::view::Kind;
        match self {
            TypeKind::Number => Kind::Number,
            TypeKind::Date => Kind::Time,
            TypeKind::Bool => Kind::Bool,
            TypeKind::Text | TypeKind::Json | TypeKind::Bytes => Kind::Text,
        }
    }
}

/// Pure, engine-specific SQL text rules. No I/O; every method is unit-tested.
pub trait Dialect: Sync {
    fn engine(&self) -> Engine;
    /// "PostgreSQL", "SQLite", "MySQL".
    fn name(&self) -> &'static str;
    /// Quote an identifier only when it needs it.
    fn quote_ident(&self, s: &str) -> String;
    /// A text value (or NULL) as a SQL literal.
    fn literal(&self, v: Option<&str>) -> String;
    /// Bind placeholder number `n` (1-based): `$1` or `?`.
    fn placeholder(&self, n: usize) -> String;
    /// Cast appended to a text parameter so the server converts it to the
    /// column type (`::int4` on PostgreSQL; nothing where the engine converts).
    fn param_cast(&self, _type_name: &str) -> String {
        String::new()
    }
    /// The paging tail of a SELECT: ` offset 0 limit 501` / ` limit 501 offset 0`.
    fn paging(&self, offset: usize, limit: usize) -> String {
        format!(" limit {limit} offset {offset}")
    }
    /// Kind of a type name as the driver reports it.
    fn kind_of(&self, type_name: &str) -> TypeKind;
    /// Words for the completion popup.
    fn keywords(&self) -> &'static [&'static str];
    /// Does the statement only read (prod guard)?
    fn is_read(&self, sql: &str) -> bool {
        crate::sql::classify(sql) == crate::sql::Access::Read
    }
    /// The statement wrapped in this engine's EXPLAIN whose output the plan
    /// tab can draw; `None` when there is none.
    fn explain(&self, sql: &str, analyze: bool) -> Option<String>;
    /// Hidden row id appended to tables without a primary key so edits can
    /// find their row (`ctid`, `rowid`); `None` = match on every column.
    fn row_id(&self) -> Option<&'static str> {
        None
    }
    /// An error inside a transaction aborts it (PostgreSQL): roll back at once.
    fn error_aborts_tx(&self) -> bool {
        false
    }
    /// `DEFAULT` is allowed as a value in INSERT / UPDATE.
    fn default_keyword(&self) -> bool {
        true
    }
    /// `c is distinct from v` (NULL-safe "not equal").
    fn distinct_from(&self, col: &str, lit: &str) -> String {
        format!("{col} is distinct from {lit}")
    }
    /// Case-insensitive LIKE on the column's text, with `\` as the escape
    /// character of `pattern` (a quoted literal).
    fn text_like(&self, col: &str, pattern: &str, negate: bool) -> String {
        let not = if negate { "not " } else { "" };
        format!("{col}::text {not}ilike {pattern}")
    }
    /// X1: regular-expression match of the column's text against `pattern`
    /// (a quoted literal); `None` when the engine has no built-in regex.
    fn regex_match(&self, col: &str, pattern: &str) -> Option<String> {
        Some(format!("{col}::text ~ {pattern}"))
    }
    /// Where "Show DDL" text comes from (hint under the DDL tab).
    fn ddl_note(&self) -> &'static str;
    /// Types that cannot be compared with `=` (left out of an all-column WHERE).
    fn comparable(&self, _type_name: &str) -> bool {
        true
    }
    /// Turn `:name` parameters into this engine's placeholders, returning
    /// the statement and the parameter names in placeholder order.
    fn placeholders(&self, sql: &str) -> (String, Vec<String>) {
        crate::sql::to_placeholders(sql, |n| self.placeholder(n))
    }
    /// `true`: console `:name` values go to the server as bind parameters
    /// (see [`Dialect::placeholders`]); `false`: they are inlined as literals,
    /// because the engine would type a text parameter as text (PostgreSQL).
    fn binds_parameters(&self) -> bool {
        false
    }
    /// W3a: an identifier for DDL — [`Dialect::quote_ident`], and reserved
    /// SQL words (`user`, `order`) quoted too.
    fn quote_name(&self, s: &str) -> String {
        let q = self.quote_ident(s);
        if q == s && crate::sql::is_reserved(s) {
            format!("\"{s}\"")
        } else {
            q
        }
    }
    /// W3a: DDL statements run inside BEGIN / COMMIT and roll back on error
    /// (PostgreSQL, SQLite); MySQL commits each one implicitly.
    fn transactional_ddl(&self) -> bool {
        true
    }
}

/// The dialect of an engine.
pub fn dialect(engine: Engine) -> &'static dyn Dialect {
    match engine {
        Engine::Postgres => &postgres::PG,
        Engine::Sqlite => &sqlite::SQLITE,
        Engine::Mysql => &mysql::MYSQL,
    }
}

// ------------------------------------------------------------------ driver

/// A boxed future borrowed from the driver; run with `block_on` on the
/// session's own thread, so it need not be `Send`.
pub type DbFuture<'a, T> = Pin<Box<dyn Future<Output = anyhow::Result<T>> + 'a>>;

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
}

/// W2c: one function / procedure with its definition text.
#[derive(Debug, Clone, Default)]
pub struct RoutineInfo {
    pub schema: String,
    pub name: String,
    /// `FUNCTION`, `PROCEDURE`, `AGGREGATE`, `WINDOW`; X6: also `TRIGGER`
    /// and `SEQUENCE` (shown in the explorer, Show DDL).
    pub kind: String,
    /// Argument list as the engine prints it (`p_id integer`).
    pub args: String,
    /// `CREATE … FUNCTION …` text, when the engine gives it.
    pub definition: String,
    /// X6: triggers: the table they fire on.
    pub table: String,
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

/// Open a session for `info` on its engine.
async fn connect(info: &ConnectionInfo) -> anyhow::Result<Box<dyn Driver>> {
    match info.engine {
        Engine::Postgres => Ok(Box::new(postgres::PgDriver::connect(info).await?)),
        Engine::Sqlite => Ok(Box::new(sqlite::SqliteDriver::connect(info).await?)),
        Engine::Mysql => Ok(Box::new(mysql::MysqlDriver::connect(info).await?)),
    }
}

/// "Test connection": a throw-away session that reports the server version
/// and the round trip of one query. Blocking; call it off the UI thread.
pub fn test_connection(info: &ConnectionInfo) -> Result<(String, u128, u128), String> {
    match info.engine {
        Engine::Postgres => postgres::test_connection(info),
        Engine::Sqlite => sqlite::test_connection(info),
        Engine::Mysql => mysql::test_connection(info),
    }
}

/// Collects one page out of a stream of rows, the same way for every engine:
/// console results skip `offset` rows client-side and count them all, table
/// pages keep a one-row look-ahead, the last page keeps a ring buffer.
pub struct PageBuilder {
    mode: RunMode,
    offset: usize,
    page_size: usize,
    skip: usize,
    want: usize,
    seen: usize,
    rows: Vec<Vec<Option<String>>>,
    tail: std::collections::VecDeque<Vec<Option<String>>>,
}

impl PageBuilder {
    pub fn new(offset: usize, page_size: usize, mode: RunMode) -> Self {
        Self {
            mode,
            offset,
            page_size,
            skip: if mode == RunMode::Console { offset } else { 0 },
            want: page_size.saturating_add(1),
            seen: 0,
            rows: Vec::new(),
            tail: std::collections::VecDeque::new(),
        }
    }

    pub fn push(&mut self, cells: Vec<Option<String>>) {
        self.seen += 1;
        match self.mode {
            RunMode::LastPage => {
                if self.tail.len() == self.page_size.max(1) {
                    self.tail.pop_front();
                }
                self.tail.push_back(cells);
            }
            _ => {
                if self.seen <= self.skip || self.rows.len() >= self.want {
                    return;
                }
                self.rows.push(cells);
            }
        }
    }

    pub fn finish(self, columns: Vec<Column>) -> Page {
        let Self {
            mode,
            offset,
            page_size,
            seen,
            mut rows,
            tail,
            ..
        } = self;
        match mode {
            RunMode::Console => {
                rows.truncate(page_size);
                let shown_end = offset + rows.len();
                Page {
                    columns,
                    rows,
                    offset,
                    page_size,
                    total: seen.max(shown_end),
                    precise: true,
                }
            }
            RunMode::Table => {
                // The look-ahead row says "more pages"; drop it, report "N+".
                let has_more = rows.len() > page_size;
                if has_more {
                    rows.truncate(page_size);
                }
                let shown_end = offset + rows.len();
                Page {
                    columns,
                    rows,
                    offset,
                    page_size,
                    total: if has_more { shown_end + 1 } else { shown_end },
                    precise: !has_more,
                }
            }
            RunMode::LastPage => {
                let rows: Vec<_> = tail.into_iter().collect();
                Page {
                    columns,
                    offset: seen - rows.len(),
                    rows,
                    page_size,
                    total: seen,
                    precise: true,
                }
            }
        }
    }
}

// ------------------------------------------------------------------ protocol

/// Default page size (same default a DataGrip user sees).
pub const DEFAULT_PAGE_SIZE: usize = 500;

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
        }
    }
}

impl ConnectionInfo {
    /// Read libpq-style `PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD`,
    /// `PGDATABASE`, `PGSSLMODE`.
    pub fn from_env() -> Self {
        let mut c = Self::default();
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        if let Some(h) = var("PGHOST") {
            c.host = h;
        }
        if let Some(p) = var("PGPORT").and_then(|p| p.parse().ok()) {
            c.port = p;
        }
        if let Some(u) = var("PGUSER") {
            c.user = u;
        }
        if let Some(p) = var("PGPASSWORD") {
            c.password = p;
        }
        if let Some(d) = var("PGDATABASE") {
            c.database = d;
        }
        if let Some(m) = var("PGSSLMODE").and_then(|m| SslMode::parse(&m)) {
            c.ssl = m;
        }
        c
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
        }
    }

    pub fn label(&self) -> String {
        if !self.engine.networked() {
            return crate::workspace::file_label(&self.path);
        }
        format!(
            "{}@{}:{}/{}",
            self.user, self.host, self.port, self.database
        )
    }
}

/// How a `Run` request turns a statement into one page of rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// Console statement: executed exactly as written, the whole result is
    /// streamed, `offset` rows are skipped client-side, the exact total is known.
    Console,
    /// Table opened from the explorer: the SQL already carries
    /// `OFFSET … LIMIT page_size + 1`; the extra row is a look-ahead that
    /// tells the UI "there is more" (total shown as "N+").
    Table,
    /// Last page of a console/table statement: stream everything through a
    /// ring buffer of `page_size` rows and keep the tail.
    LastPage,
}

/// One DML statement of a submit, with text-format bind parameters.
#[derive(Debug, Clone)]
pub struct Dml {
    pub sql: String,
    /// Same statement with literals instead of placeholders, for display only.
    pub preview: String,
    pub params: Vec<Option<String>>,
    /// Rows the statement must touch; a mismatch rolls the submit back.
    pub expected: u64,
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

#[derive(Debug, Clone, Default)]
pub struct Column {
    pub name: String,
    pub type_name: String,
    /// What the values are, from the dialect's type mapping.
    pub kind: TypeKind,
}

impl Column {
    pub fn new(name: impl Into<String>, type_name: impl Into<String>, d: &dyn Dialect) -> Self {
        let type_name = type_name.into();
        Self {
            name: name.into(),
            kind: d.kind_of(&type_name),
            type_name,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Page {
    pub columns: Vec<Column>,
    /// Cell text; `None` is SQL NULL.
    pub rows: Vec<Vec<Option<String>>>,
    pub offset: usize,
    pub page_size: usize,
    /// Rows known to exist in total; `precise == false` means "at least".
    pub total: usize,
    pub precise: bool,
}

/// One table / view / materialized view with everything the explorer, the
/// DDL generator and completion need. Loaded in one go at connect time
/// (five catalog queries), the way DataGrip introspects up front.
#[derive(Debug, Clone, Default)]
pub struct TableInfo {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    /// `TABLE`, `VIEW`, `MATERIALIZED VIEW`, `PARTITIONED TABLE`, `FOREIGN TABLE`
    pub kind: String,
    pub comment: Option<String>,
    pub columns: Vec<ColumnInfo>,
    pub constraints: Vec<ConstraintInfo>,
    pub indexes: Vec<IndexInfo>,
    pub view_def: Option<String>,
    /// The engine's own DDL text when it keeps one (SQLite `sqlite_master.sql`
    /// + its indexes, MySQL `SHOW CREATE TABLE`); `None` = generate it.
    pub ddl: Option<String>,
    /// Planner estimate of the row count (`pg_class.reltuples`); `None` when
    /// the table was never analysed.
    pub row_estimate: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub is_pk: bool,
    /// The column has a DEFAULT (serial, now(), …), so new rows may omit it.
    pub has_default: bool,
    pub default: Option<String>,
    /// `a` always / `d` by default (identity) or `s` stored (generated).
    pub identity: String,
    pub generated: String,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ConstraintInfo {
    pub name: String,
    /// `p` primary key, `f` foreign key, `u` unique, `c` check, `x` exclusion
    pub kind: String,
    pub definition: String,
    /// Constrained columns, in key order (PK, FK, unique).
    pub columns: Vec<String>,
    /// Foreign keys: the referenced table (`schema`, `name`) and columns.
    pub ref_table: Option<(String, String)>,
    pub ref_columns: Vec<String>,
    /// Foreign keys: `a` no action, `r` restrict, `c` cascade, `n` set null,
    /// `d` set default (empty for other kinds).
    pub on_delete: String,
    pub on_update: String,
}

#[derive(Debug, Clone, Default)]
pub struct IndexInfo {
    pub name: String,
    pub definition: String,
    pub primary: bool,
    pub unique: bool,
    /// Plain key columns (expression parts are left out).
    pub columns: Vec<String>,
}

/// SQL words of a referential action code (`pg_constraint.confdeltype`).
pub fn fk_action(code: &str) -> &'static str {
    match code {
        "r" => "restrict",
        "c" => "cascade",
        "n" => "set null",
        "d" => "set default",
        _ => "no action",
    }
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
    /// The export finished (or was cancelled; the file keeps what was written).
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
}

impl DbHandle {
    pub fn spawn(repaint: impl Fn() + Send + 'static) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<Request>();
        let (res_tx, res_rx) = mpsc::channel::<Response>();
        let cancel: Arc<Mutex<Option<Canceller>>> = Arc::new(Mutex::new(None));
        let slot = cancel.clone();
        thread::Builder::new()
            .name("dbreak-db".into())
            .spawn(move || worker(req_rx, res_tx, slot, repaint))
            .expect("spawn db worker");
        Self {
            tx: req_tx,
            rx: res_rx,
            cancel,
        }
    }

    pub fn send(&self, req: Request) {
        let _ = self.tx.send(req);
    }

    pub fn try_recv(&self) -> Option<Response> {
        self.rx.try_recv().ok()
    }

    /// Wait up to `t` for the next response (MCP calls, off the UI thread).
    pub fn recv_timeout(&self, t: std::time::Duration) -> Option<Response> {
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
    driver: Box<dyn Driver>,
    /// An explicit transaction is open (manual mode, or a submit in progress).
    in_tx: bool,
}

impl Session {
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

fn worker(
    rx: Receiver<Request>,
    tx: Sender<Response>,
    cancel: Arc<Mutex<Option<Canceller>>>,
    repaint: impl Fn(),
) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let mut session: Option<Session> = None;
    let set_cancel = |c: Option<Canceller>| {
        if let Ok(mut g) = cancel.lock() {
            *g = c;
        }
    };

    while let Ok(req) = rx.recv() {
        let started = Instant::now();
        let mut extra: Vec<Response> = Vec::new();
        let response = match req {
            Request::Connect(info) => match rt.block_on(connect(&info)) {
                Ok(driver) => {
                    debug_assert_eq!(driver.dialect().engine(), info.engine);
                    set_cancel(driver.canceller());
                    session = Some(Session {
                        driver,
                        in_tx: false,
                    });
                    Response::Connected(info.label())
                }
                Err(e) => Response::ConnectError(describe(&e)),
            },
            Request::Disconnect => {
                set_cancel(None);
                session = None;
                Response::Disconnected
            }
            Request::LoadSchema => match &mut session {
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
            } => match &mut session {
                Some(s) => {
                    let result = rt.block_on(s.driver.run(&sql, &params, offset, page_size, mode));
                    match result {
                        Ok(RunOutcome::Rows(page)) => Response::Rows {
                            id,
                            page,
                            elapsed_ms: started.elapsed().as_millis(),
                        },
                        Ok(RunOutcome::Affected(count)) => Response::Affected {
                            id,
                            count,
                            elapsed_ms: started.elapsed().as_millis(),
                        },
                        Err(e) => {
                            s.rollback_after_error(&rt, &mut extra);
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
            } => match &mut session {
                Some(s) => {
                    let progress = |rows: usize| {
                        let _ = tx.send(Response::ExportProgress { id, rows });
                        repaint();
                    };
                    let job = ExportJob {
                        sql,
                        format,
                        opts,
                        path: path.clone(),
                        fetch,
                        cancel,
                    };
                    let in_tx = s.in_tx;
                    let result = rt.block_on(s.driver.export(job, in_tx, &progress));
                    match result {
                        Ok((rows, cancelled)) => Response::Exported {
                            id,
                            rows,
                            path,
                            cancelled,
                            elapsed_ms: started.elapsed().as_millis(),
                        },
                        Err(e) => {
                            // Only reached when the user's own transaction
                            // was open and the engine aborted it.
                            s.rollback_after_error(&rt, &mut extra);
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
            Request::LoadRoutines => match &mut session {
                Some(s) => match rt.block_on(s.driver.load_routines()) {
                    Ok(r) => Response::Routines(r),
                    Err(e) => {
                        tracing::warn!("routines not loaded: {}", describe(&e));
                        Response::Routines(Vec::new())
                    }
                },
                None => Response::Routines(Vec::new()),
            },
            Request::Import { id, job, cancel } => match &mut session {
                Some(s) => {
                    let progress = |rows: usize, total: usize| {
                        let _ = tx.send(Response::ImportProgress { id, rows, total });
                        repaint();
                    };
                    let (rows, cancelled, error, method) =
                        run_import(&rt, s, &job, &cancel, &progress);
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
                let (done, failed) = match &mut session {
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
            } => match &mut session {
                Some(s) => {
                    let n = statements.len();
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
                                    in_tx: false,
                                    note: "transaction rolled back".into(),
                                });
                            }
                            s.in_tx = false;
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
            Request::SetReadOnly(on) => match &mut session {
                Some(s) => match rt.block_on(s.driver.set_read_only(on)) {
                    Ok(()) => Response::Tx {
                        in_tx: s.in_tx,
                        note: if on {
                            "session is read-only again".into()
                        } else {
                            "writes allowed on this session".into()
                        },
                    },
                    Err(e) => error(None, e),
                },
                None => Response::Tx {
                    in_tx: false,
                    note: String::new(),
                },
            },
            Request::Commit | Request::Rollback => match &mut session {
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
                                s.in_tx = false;
                                Response::Error {
                                    id: None,
                                    message: describe(&e),
                                    elapsed_ms: 0,
                                    statement: None,
                                }
                            }
                        }
                    }
                }
                None => not_connected(None),
            },
        };
        if tx.send(response).is_err() {
            break;
        }
        for r in extra {
            let _ = tx.send(r);
        }
        repaint();
    }
}

/// W3a: run DDL statements in order; in one transaction when asked (the
/// first error rolls everything back), else one by one (MySQL commits each
/// DDL statement implicitly). Returns how many are in effect and the failure.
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
) -> Result<u64, (anyhow::Error, Option<usize>)> {
    if !session.in_tx {
        session.driver.batch("BEGIN").await.map_err(|e| (e, None))?;
        session.in_tx = true;
    }
    let mut touched = 0u64;
    let mut current = 0usize;
    let mut result: anyhow::Result<()> = Ok(());
    for (i, d) in statements.iter().enumerate() {
        current = i;
        match session.driver.execute_dml(d).await {
            Ok(n) if n != d.expected => {
                result = Err(anyhow::anyhow!(
                    "{} affected {} rows, expected {} — rolled back",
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
            if commit {
                session
                    .driver
                    .batch("COMMIT")
                    .await
                    .map_err(|e| (e, None))?;
                session.in_tx = false;
            }
            Ok(touched)
        }
        Err(e) => {
            session
                .driver
                .batch("ROLLBACK")
                .await
                .log_warn("ROLLBACK of a failed submit");
            session.in_tx = false;
            Err((e, Some(current)))
        }
    }
}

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
    let text = match crate::import::read_text(&job.path, None) {
        Ok((t, _, _)) => t,
        Err(e) => return (0, false, Some(format!("cannot read the file: {e}")), method),
    };
    let recs = crate::import::data_records(&text, &job.csv);
    drop(text);
    let total = recs.len();
    let d = s.driver.dialect();
    let result: anyhow::Result<(usize, bool)> = rt.block_on(async {
        s.driver.batch("BEGIN").await?;
        for p in &job.prelude {
            s.driver.batch(p).await?;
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

fn error(id: Option<u64>, e: anyhow::Error) -> Response {
    Response::Error {
        id,
        message: describe(&e),
        elapsed_ms: 0,
        statement: None,
    }
}

/// "db error" alone helps nobody: each engine adds its own detail.
pub fn describe(e: &anyhow::Error) -> String {
    if let Some(s) = postgres::describe(e)
        .or_else(|| sqlite::describe(e))
        .or_else(|| mysql::describe(e))
    {
        return s;
    }
    e.to_string()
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
mod tests {
    use super::*;

    fn rows(n: usize) -> Vec<Vec<Option<String>>> {
        (0..n).map(|i| vec![Some(i.to_string())]).collect()
    }

    fn collect(n: usize, offset: usize, size: usize, mode: RunMode) -> Page {
        let mut b = PageBuilder::new(offset, size, mode);
        for r in rows(n) {
            b.push(r);
        }
        b.finish(vec![Column::new("n", "int4", dialect(Engine::Postgres))])
    }

    #[test]
    fn table_page_uses_the_lookahead_row() {
        // 501 rows back for a page of 500: "500+" and one more page.
        let p = collect(501, 0, 500, RunMode::Table);
        assert_eq!(p.rows.len(), 500);
        assert_eq!((p.total, p.precise), (501, false));
        // Exactly 500: the last page, exact.
        let p = collect(500, 0, 500, RunMode::Table);
        assert_eq!((p.rows.len(), p.total, p.precise), (500, 500, true));
    }

    #[test]
    fn console_page_skips_client_side_and_counts_all() {
        let p = collect(1200, 500, 500, RunMode::Console);
        assert_eq!(p.rows.len(), 500);
        assert_eq!(p.rows[0][0].as_deref(), Some("500"));
        assert_eq!((p.total, p.precise), (1200, true));
    }

    #[test]
    fn last_page_keeps_the_tail() {
        let p = collect(1201, 0, 500, RunMode::LastPage);
        assert_eq!(p.offset, 701);
        assert_eq!(p.rows.len(), 500);
        assert_eq!(p.rows[499][0].as_deref(), Some("1200"));
    }

    #[test]
    fn postgres_dialect() {
        let d = dialect(Engine::Postgres);
        assert_eq!(d.quote_ident("menu"), "menu");
        assert_eq!(d.quote_ident("Order"), "\"Order\"");
        assert_eq!(d.literal(Some("it's")), "'it''s'");
        assert_eq!(d.literal(None), "NULL");
        assert_eq!(d.placeholder(2), "$2");
        assert_eq!(d.param_cast("int4"), "::int4");
        assert_eq!(d.param_cast("_text"), "::text[]");
        assert_eq!(d.paging(500, 501), " offset 500 limit 501");
        assert_eq!(d.kind_of("int8"), TypeKind::Number);
        assert_eq!(d.kind_of("timestamptz"), TypeKind::Date);
        assert_eq!(d.kind_of("jsonb"), TypeKind::Json);
        assert_eq!(d.kind_of("bytea"), TypeKind::Bytes);
        assert_eq!(d.kind_of("bool"), TypeKind::Bool);
        assert_eq!(d.kind_of("text"), TypeKind::Text);
        assert!(d.is_read("select 1"));
        assert!(!d.is_read("update menu set price = 1"));
        assert!(!d.is_read("explain analyze delete from menu"));
        assert_eq!(
            d.explain("select 1", false).as_deref(),
            Some("explain (format json) select 1")
        );
        assert_eq!(d.row_id(), Some("ctid"));
        assert!(d.error_aborts_tx());
        assert!(!d.comparable("json"));
        assert!(d.keywords().contains(&"ilike"));
        assert!(!d.binds_parameters());
    }

    #[test]
    fn placeholders_follow_the_dialect() {
        let d = dialect(Engine::Postgres);
        let (sql, names) = d.placeholders("select * from t where a = :a and b = :b or a = :a::int");
        assert_eq!(
            sql,
            "select * from t where a = $1 and b = $2 or a = $1::int"
        );
        assert_eq!(names, vec!["a", "b"]);
        // Positional `?`: one entry per occurrence; strings and comments untouched.
        let (sql, names) = crate::sql::to_placeholders(
            "select ':x', `:y` from t -- :z\nwhere a = :a and b = :a",
            |_| "?".into(),
        );
        assert_eq!(sql, "select ':x', `:y` from t -- :z\nwhere a = ? and b = ?");
        assert_eq!(names, vec!["a", "a"]);
    }
}
