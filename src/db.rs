//! Database worker: one background thread, one tokio runtime, one connection.
//!
//! Mirrors the "one session = one connection" model: every request is queued
//! on the same connection and answered in order. The UI never blocks.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Instant;

use tokio_postgres::types::Type;
use tokio_postgres::{Client, NoTls, SimpleQueryMessage};

use crate::tunnel::Tunnel;
use crate::workspace::{DataSource, SshTunnel, SslMode};

/// Default page size (same default a DataGrip user sees).
pub const DEFAULT_PAGE_SIZE: usize = 500;

#[derive(Clone)]
pub struct ConnectionInfo {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: String,
    pub ssl: SslMode,
    /// Open every session with `default_transaction_read_only = on`.
    pub read_only: bool,
    pub ssh: Option<SshTunnel>,
}

// Never print the password (logs, panics, debug output).
impl std::fmt::Debug for ConnectionInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionInfo")
            .field("target", &self.label())
            .field("ssl", &self.ssl)
            .field("read_only", &self.read_only)
            .field("ssh", &self.ssh.as_ref().map(|s| &s.host))
            .finish_non_exhaustive()
    }
}

impl Default for ConnectionInfo {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: 5432,
            user: "postgres".into(),
            password: String::new(),
            database: "postgres".into(),
            ssl: SslMode::Prefer,
            read_only: false,
            ssh: None,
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
            host: ds.host.clone(),
            port: ds.port,
            user: ds.user.clone(),
            password,
            database: ds.database.clone(),
            ssl: ds.ssl,
            read_only: ds.guarded(),
            ssh: ds.ssh.clone(),
        }
    }

    pub fn label(&self) -> String {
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
        path: std::path::PathBuf,
        fetch: usize,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    },
}

#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    pub type_name: String,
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
    /// The export finished (or was cancelled; the file keeps what was written).
    Exported {
        id: u64,
        rows: usize,
        path: std::path::PathBuf,
        cancelled: bool,
        elapsed_ms: u128,
    },
}

pub struct DbHandle {
    tx: Sender<Request>,
    rx: Receiver<Response>,
}

impl DbHandle {
    pub fn spawn(repaint: impl Fn() + Send + 'static) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<Request>();
        let (res_tx, res_rx) = mpsc::channel::<Response>();
        thread::Builder::new()
            .name("datafastz-db".into())
            .spawn(move || worker(req_rx, res_tx, repaint))
            .expect("spawn db worker");
        Self {
            tx: req_tx,
            rx: res_rx,
        }
    }

    pub fn send(&self, req: Request) {
        let _ = self.tx.send(req);
    }

    pub fn try_recv(&self) -> Option<Response> {
        self.rx.try_recv().ok()
    }
}

struct Session {
    client: Client,
    /// Keeps the SSH port forward alive while the session lives.
    _tunnel: Option<Tunnel>,
    /// An explicit transaction is open (manual mode, or a submit in progress).
    in_tx: bool,
}

fn worker(rx: Receiver<Request>, tx: Sender<Response>, repaint: impl Fn()) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let mut session: Option<Session> = None;

    while let Ok(req) = rx.recv() {
        let started = Instant::now();
        let mut extra: Vec<Response> = Vec::new();
        let response = match req {
            Request::Connect(info) => match rt.block_on(connect(&info)) {
                Ok((client, tunnel)) => {
                    session = Some(Session {
                        client,
                        _tunnel: tunnel,
                        in_tx: false,
                    });
                    Response::Connected(info.label())
                }
                Err(e) => Response::ConnectError(describe(&e)),
            },
            Request::Disconnect => {
                session = None;
                Response::Disconnected
            }
            Request::LoadSchema => match &session {
                Some(s) => match rt.block_on(load_schema(&s.client)) {
                    Ok(t) => Response::Schema(t),
                    Err(e) => error(None, e),
                },
                None => not_connected(None),
            },
            Request::Run {
                id,
                sql,
                offset,
                page_size,
                mode,
            } => match &mut session {
                Some(s) => match rt.block_on(run(&s.client, &sql, offset, page_size, mode)) {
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
                        // PostgreSQL aborts the whole transaction on any error:
                        // roll back automatically (DataGrip's default for PG).
                        if s.in_tx {
                            let _ = rt.block_on(s.client.simple_query("ROLLBACK"));
                            s.in_tx = false;
                            extra.push(Response::Tx {
                                in_tx: false,
                                note: "transaction rolled back after an error".into(),
                            });
                        }
                        Response::Error {
                            id: Some(id),
                            message: describe(&e),
                            elapsed_ms: started.elapsed().as_millis(),
                            statement: None,
                        }
                    }
                },
                None => not_connected(Some(id)),
            },
            Request::Export {
                id,
                sql,
                format,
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
                        sql: &sql,
                        format,
                        path: &path,
                        fetch,
                        cancel: &cancel,
                    };
                    match rt.block_on(export(s, job, progress)) {
                        Ok((rows, cancelled)) => Response::Exported {
                            id,
                            rows,
                            path,
                            cancelled,
                            elapsed_ms: started.elapsed().as_millis(),
                        },
                        Err(e) => {
                            if s.in_tx {
                                // Only reached when the user's own transaction
                                // was open: PostgreSQL aborted it.
                                let _ = rt.block_on(s.client.simple_query("ROLLBACK"));
                                s.in_tx = false;
                                extra.push(Response::Tx {
                                    in_tx: false,
                                    note: "transaction rolled back after an error".into(),
                                });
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
                Some(s) => {
                    let sql = format!(
                        "set default_transaction_read_only = {}",
                        if on { "on" } else { "off" }
                    );
                    match rt.block_on(s.client.simple_query(&sql)) {
                        Ok(_) => Response::Tx {
                            in_tx: s.in_tx,
                            note: if on {
                                "session is read-only again".into()
                            } else {
                                "writes allowed on this session".into()
                            },
                        },
                        Err(e) => error(None, e.into()),
                    }
                }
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
                        match rt.block_on(s.client.simple_query(verb)) {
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
                                    message: describe(&e.into()),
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

fn error(id: Option<u64>, e: anyhow::Error) -> Response {
    Response::Error {
        id,
        message: describe(&e),
        elapsed_ms: 0,
        statement: None,
    }
}

/// "db error" alone helps nobody: show the server's message, detail and hint.
fn describe(e: &anyhow::Error) -> String {
    if let Some(pg) = e.downcast_ref::<tokio_postgres::Error>() {
        if let Some(db) = pg.as_db_error() {
            let mut s = format!("[{}] {}", db.code().code(), db.message());
            if let Some(d) = db.detail() {
                s.push_str(&format!("\nDetail: {d}"));
            }
            if let Some(h) = db.hint() {
                s.push_str(&format!("\nHint: {h}"));
            }
            if let Some(p) = db.position() {
                let at = match p {
                    tokio_postgres::error::ErrorPosition::Original(n) => *n,
                    tokio_postgres::error::ErrorPosition::Internal { position, .. } => *position,
                };
                s.push_str(&format!("\nPosition: {at}"));
            }
            return s;
        }
        if let Some(src) = std::error::Error::source(pg) {
            return format!("{pg}: {src}");
        }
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

async fn connect(info: &ConnectionInfo) -> anyhow::Result<(Client, Option<Tunnel>)> {
    let tunnel = match &info.ssh {
        Some(ssh) => Some(crate::tunnel::open(ssh, &info.host, info.port).await?),
        None => None,
    };
    let (host, port) = match &tunnel {
        Some(t) => ("127.0.0.1".to_owned(), t.local_port),
        None => (info.host.clone(), info.port),
    };
    let mut config = tokio_postgres::Config::new();
    config
        .host(&host)
        .port(port)
        .user(&info.user)
        .password(&info.password)
        .dbname(&info.database)
        .application_name("datafastz")
        .connect_timeout(std::time::Duration::from_secs(10));
    if info.read_only {
        config.options("-c default_transaction_read_only=on");
    }
    let client = match info.ssl {
        SslMode::Disable => {
            config.ssl_mode(tokio_postgres::config::SslMode::Disable);
            let (client, connection) = config.connect(NoTls).await?;
            spawn_connection(connection);
            client
        }
        mode => {
            config.ssl_mode(if mode == SslMode::Prefer {
                tokio_postgres::config::SslMode::Prefer
            } else {
                tokio_postgres::config::SslMode::Require
            });
            let mut b = native_tls::TlsConnector::builder();
            if mode != SslMode::VerifyFull {
                // libpq semantics: prefer / require encrypt but do not verify.
                b.danger_accept_invalid_certs(true)
                    .danger_accept_invalid_hostnames(true);
            } else if tunnel.is_some() {
                // Through a tunnel the TLS peer is 127.0.0.1; check the chain
                // but not the name.
                b.danger_accept_invalid_hostnames(true);
            }
            let tls = postgres_native_tls::MakeTlsConnector::new(b.build()?);
            let (client, connection) = config.connect(tls).await?;
            spawn_connection(connection);
            client
        }
    };
    Ok((client, tunnel))
}

fn spawn_connection<F>(connection: F)
where
    F: std::future::Future<Output = Result<(), tokio_postgres::Error>> + Send + 'static,
{
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            log::error!("connection closed: {e}");
        }
    });
}

/// "Test connection": a throw-away session that reports the server version
/// and the round trip of one query. Blocking; call it off the UI thread.
pub fn test_connection(info: &ConnectionInfo) -> Result<(String, u128, u128), String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let started = Instant::now();
        let (client, _tunnel) = connect(info).await.map_err(|e| describe(&e))?;
        let connect_ms = started.elapsed().as_millis();
        let t = Instant::now();
        let row = client
            .query_one("select version()", &[])
            .await
            .map_err(|e| describe(&e.into()))?;
        let ping_ms = t.elapsed().as_millis();
        let v: String = row.get(0);
        // "PostgreSQL 17.2 (Debian …) on x86_64…" → "PostgreSQL 17.2"
        let short = v.split(" on ").next().unwrap_or(&v);
        let short = short.split(" (").next().unwrap_or(short).to_owned();
        Ok((short, connect_ms, ping_ms))
    })
}

async fn load_schema(client: &Client) -> anyhow::Result<Vec<TableInfo>> {
    const RELS: &str = "c.relkind in ('r', 'v', 'm', 'p', 'f') \
        and n.nspname not in ('pg_catalog', 'information_schema') \
        and n.nspname not like 'pg_toast%'";
    let rows = client
        .query(
            &format!(
                "select c.oid, n.nspname, c.relname, c.relkind::text, \
                        obj_description(c.oid, 'pg_class'), c.reltuples::float8 \
                 from pg_class c join pg_namespace n on n.oid = c.relnamespace \
                 where {RELS} order by n.nspname, c.relname"
            ),
            &[],
        )
        .await?;
    let mut tables: Vec<TableInfo> = rows
        .iter()
        .map(|r| TableInfo {
            oid: r.get(0),
            schema: r.get(1),
            name: r.get(2),
            kind: match r.get::<_, String>(3).as_str() {
                "v" => "VIEW",
                "m" => "MATERIALIZED VIEW",
                "p" => "PARTITIONED TABLE",
                "f" => "FOREIGN TABLE",
                _ => "TABLE",
            }
            .into(),
            comment: r.get(4),
            columns: Vec::new(),
            constraints: Vec::new(),
            indexes: Vec::new(),
            view_def: None,
            // -1 (PG 14+) or 0 before the first ANALYZE: unknown.
            row_estimate: Some(r.get::<_, f64>(5))
                .filter(|n| *n >= 0.0)
                .map(|n| n.round() as i64),
        })
        .collect();
    let index_of = |oid: u32, tables: &[TableInfo]| tables.iter().position(|t| t.oid == oid);

    // Primary-key members first, so columns can be flagged while loading.
    // Key columns come as attribute numbers and are named once the columns
    // are in (`keys` below).
    let cons = client
        .query(
            &format!(
                "select k.conrelid, k.conname, k.contype::text, \
                        pg_get_constraintdef(k.oid, true), k.conkey, \
                        k.confrelid, k.confkey, k.confdeltype::text, k.confupdtype::text \
                 from pg_constraint k \
                 join pg_class c on c.oid = k.conrelid \
                 join pg_namespace n on n.oid = c.relnamespace \
                 where {RELS} order by k.contype, k.conname"
            ),
            &[],
        )
        .await?;
    let mut pk_cols: std::collections::HashMap<u32, Vec<i16>> = std::collections::HashMap::new();
    // (table index, constraint index, own attnums, referenced oid, its attnums)
    type KeyRef = (usize, usize, Vec<i16>, u32, Vec<i16>);
    let mut keys: Vec<KeyRef> = Vec::new();
    for r in &cons {
        let oid: u32 = r.get(0);
        let kind: String = r.get(2);
        let own: Vec<i16> = r.get::<_, Option<Vec<i16>>>(4).unwrap_or_default();
        if kind == "p" {
            pk_cols.insert(oid, own.clone());
        }
        if let Some(i) = index_of(oid, &tables) {
            let fk = kind == "f";
            let action = |k: String| {
                if fk {
                    k.trim().to_owned()
                } else {
                    String::new()
                }
            };
            tables[i].constraints.push(ConstraintInfo {
                name: r.get(1),
                kind,
                definition: r.get(3),
                on_delete: action(r.get(7)),
                on_update: action(r.get(8)),
                ..Default::default()
            });
            keys.push((
                i,
                tables[i].constraints.len() - 1,
                own,
                r.get(5),
                r.get::<_, Option<Vec<i16>>>(6).unwrap_or_default(),
            ));
        }
    }

    let cols = client
        .query(
            &format!(
                "select a.attrelid, a.attnum, a.attname, \
                        format_type(a.atttypid, a.atttypmod), a.attnotnull, \
                        pg_get_expr(d.adbin, d.adrelid), a.attidentity::text, \
                        a.attgenerated::text, col_description(a.attrelid, a.attnum) \
                 from pg_attribute a \
                 join pg_class c on c.oid = a.attrelid \
                 join pg_namespace n on n.oid = c.relnamespace \
                 left join pg_attrdef d on d.adrelid = a.attrelid and d.adnum = a.attnum \
                 where a.attnum > 0 and not a.attisdropped and {RELS} \
                 order by a.attrelid, a.attnum"
            ),
            &[],
        )
        .await?;
    let mut attnames: std::collections::HashMap<(u32, i16), String> =
        std::collections::HashMap::new();
    for r in &cols {
        let oid: u32 = r.get(0);
        let attnum: i16 = r.get(1);
        let Some(i) = index_of(oid, &tables) else {
            continue;
        };
        attnames.insert((oid, attnum), r.get::<_, String>(2));
        let default: Option<String> = r.get(5);
        let identity: String = r.get(6);
        let generated: String = r.get(7);
        tables[i].columns.push(ColumnInfo {
            name: r.get(2),
            data_type: r.get(3),
            nullable: !r.get::<_, bool>(4),
            is_pk: pk_cols.get(&oid).is_some_and(|k| k.contains(&attnum)),
            has_default: default.is_some() || !identity.is_empty() || !generated.is_empty(),
            default,
            identity,
            generated,
            comment: r.get(8),
        });
    }

    let names = |oid: u32, nums: &[i16]| -> Vec<String> {
        nums.iter()
            .filter_map(|n| attnames.get(&(oid, *n)).cloned())
            .collect()
    };
    for (ti, ki, own, ref_oid, ref_nums) in keys {
        let oid = tables[ti].oid;
        let cols = names(oid, &own);
        let target =
            index_of(ref_oid, &tables).map(|j| (tables[j].schema.clone(), tables[j].name.clone()));
        let k = &mut tables[ti].constraints[ki];
        k.columns = cols;
        if k.kind == "f" {
            k.ref_columns = names(ref_oid, &ref_nums);
            k.ref_table = target;
        }
    }

    let idx = client
        .query(
            &format!(
                "select i.indrelid, ic.relname, pg_get_indexdef(i.indexrelid), \
                        i.indisprimary, i.indisunique, i.indkey::int2[] \
                 from pg_index i \
                 join pg_class ic on ic.oid = i.indexrelid \
                 join pg_class c on c.oid = i.indrelid \
                 join pg_namespace n on n.oid = c.relnamespace \
                 where {RELS} order by ic.relname"
            ),
            &[],
        )
        .await?;
    for r in &idx {
        let oid: u32 = r.get(0);
        if let Some(i) = index_of(oid, &tables) {
            let nums: Vec<i16> = r.get::<_, Option<Vec<i16>>>(5).unwrap_or_default();
            tables[i].indexes.push(IndexInfo {
                name: r.get(1),
                definition: r.get(2),
                primary: r.get(3),
                unique: r.get(4),
                columns: names(oid, &nums),
            });
        }
    }

    let views = client
        .query(
            &format!(
                "select c.oid, pg_get_viewdef(c.oid, true) \
                 from pg_class c join pg_namespace n on n.oid = c.relnamespace \
                 where c.relkind in ('v', 'm') and {RELS}"
            ),
            &[],
        )
        .await?;
    for r in &views {
        if let Some(i) = index_of(r.get(0), &tables) {
            tables[i].view_def = r.get(1);
        }
    }
    Ok(tables)
}

enum RunOutcome {
    Rows(Page),
    Affected(u64),
}

/// Run `sql` on the shared connection and return one page (see [`RunMode`]).
/// Rows are read in text format; the statement is never rewritten here.
async fn run(
    client: &Client,
    sql: &str,
    offset: usize,
    page_size: usize,
    mode: RunMode,
) -> anyhow::Result<RunOutcome> {
    // Column types come from a prepare (cheap); it fails for non-queries,
    // which is fine — we fall back to names only.
    let types: Vec<String> = match client.prepare(sql).await {
        Ok(stmt) => stmt
            .columns()
            .iter()
            .map(|c| c.type_().name().to_owned())
            .collect(),
        Err(_) => Vec::new(),
    };

    let messages = client.simple_query(sql).await?;
    let mut columns: Vec<Column> = Vec::new();
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut tail: VecDeque<Vec<Option<String>>> = VecDeque::new();
    let mut seen = 0usize;
    let mut affected: Option<u64> = None;
    let want = page_size.saturating_add(1);
    let skip = if mode == RunMode::Console { offset } else { 0 };

    for m in messages {
        match m {
            SimpleQueryMessage::RowDescription(desc) => {
                if columns.is_empty() {
                    columns = desc
                        .iter()
                        .enumerate()
                        .map(|(i, c)| Column {
                            name: c.name().to_owned(),
                            type_name: types.get(i).cloned().unwrap_or_default(),
                        })
                        .collect();
                }
            }
            SimpleQueryMessage::Row(row) => {
                seen += 1;
                if columns.is_empty() {
                    columns = row
                        .columns()
                        .iter()
                        .enumerate()
                        .map(|(i, c)| Column {
                            name: c.name().to_owned(),
                            type_name: types.get(i).cloned().unwrap_or_default(),
                        })
                        .collect();
                }
                let cells: Vec<Option<String>> = (0..row.len())
                    .map(|i| row.get(i).map(str::to_owned))
                    .collect();
                match mode {
                    RunMode::LastPage => {
                        if tail.len() == page_size.max(1) {
                            tail.pop_front();
                        }
                        tail.push_back(cells);
                    }
                    _ => {
                        if seen <= skip || rows.len() >= want {
                            continue;
                        }
                        rows.push(cells);
                    }
                }
            }
            SimpleQueryMessage::CommandComplete(n) => affected = Some(n),
            _ => {}
        }
    }

    if columns.is_empty() {
        return Ok(RunOutcome::Affected(affected.unwrap_or(0)));
    }

    let page = match mode {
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
    };
    Ok(RunOutcome::Rows(page))
}

/// Execute staged DML inside one transaction. Every parameter is sent as
/// text (the SQL casts it to the column type), so the grid never has to know
/// how to encode each PostgreSQL type.
/// On failure, also says which statement failed (index into `statements`).
async fn submit(
    session: &mut Session,
    statements: &[Dml],
    commit: bool,
) -> Result<u64, (anyhow::Error, Option<usize>)> {
    let client = &session.client;
    if !session.in_tx {
        client
            .simple_query("BEGIN")
            .await
            .map_err(|e| (e.into(), None))?;
        session.in_tx = true;
    }
    let mut touched = 0u64;
    let mut current = 0usize;
    let result: anyhow::Result<()> = async {
        for (i, d) in statements.iter().enumerate() {
            current = i;
            let types = vec![Type::TEXT; d.params.len()];
            let stmt = client.prepare_typed(&d.sql, &types).await?;
            let params: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = d
                .params
                .iter()
                .map(|p| p as &(dyn tokio_postgres::types::ToSql + Sync))
                .collect();
            let n = client.execute(&stmt, &params).await?;
            if n != d.expected {
                anyhow::bail!(
                    "{} affected {} rows, expected {} — rolled back",
                    d.sql
                        .split_whitespace()
                        .take(3)
                        .collect::<Vec<_>>()
                        .join(" "),
                    n,
                    d.expected
                );
            }
            touched += n;
        }
        Ok(())
    }
    .await;
    match result {
        Ok(()) => {
            if commit {
                client
                    .simple_query("COMMIT")
                    .await
                    .map_err(|e| (e.into(), None))?;
                session.in_tx = false;
            }
            Ok(touched)
        }
        Err(e) => {
            let _ = client.simple_query("ROLLBACK").await;
            session.in_tx = false;
            Err((e, Some(current)))
        }
    }
}

struct ExportJob<'a> {
    sql: &'a str,
    format: crate::export::Format,
    path: &'a std::path::Path,
    fetch: usize,
    cancel: &'a std::sync::atomic::AtomicBool,
}

/// Stream the whole result of a query into a file through a server-side
/// cursor (`DECLARE … CURSOR` + `FETCH n`): one scan, one snapshot, rows in
/// text format exactly as the grid shows them. Inside the user's open
/// transaction the cursor lives in it; otherwise in a short read-only one.
/// Returns the rows written and whether it was cancelled.
async fn export(
    session: &mut Session,
    job: ExportJob<'_>,
    progress: impl Fn(usize),
) -> anyhow::Result<(usize, bool)> {
    use std::io::Write;
    use std::sync::atomic::Ordering;
    let client = &session.client;
    let sql = job.sql.trim().trim_end_matches(';');
    let types: Vec<String> = client
        .prepare(sql)
        .await?
        .columns()
        .iter()
        .map(|c| c.type_().name().to_owned())
        .collect();
    let own_tx = !session.in_tx;
    if own_tx {
        client.simple_query("BEGIN TRANSACTION READ ONLY").await?;
    }
    let result: anyhow::Result<(usize, bool)> = async {
        client
            .simple_query(&format!("DECLARE _dfz_export NO SCROLL CURSOR FOR {sql}"))
            .await?;
        if let Some(dir) = job.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = std::io::BufWriter::new(std::fs::File::create(job.path)?);
        let mut writer: Option<crate::export::Writer> = None;
        let mut cancelled = false;
        loop {
            if job.cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            let messages = client
                .simple_query(&format!("FETCH {} FROM _dfz_export", job.fetch.max(1)))
                .await?;
            let mut rows: Vec<Vec<Option<String>>> = Vec::new();
            let mut names: Vec<String> = Vec::new();
            for m in messages {
                match m {
                    SimpleQueryMessage::RowDescription(desc) if names.is_empty() => {
                        names = desc.iter().map(|c| c.name().to_owned()).collect();
                    }
                    SimpleQueryMessage::Row(row) => {
                        if names.is_empty() {
                            names = row.columns().iter().map(|c| c.name().to_owned()).collect();
                        }
                        rows.push(
                            (0..row.len())
                                .map(|i| row.get(i).map(str::to_owned))
                                .collect(),
                        );
                    }
                    _ => {}
                }
            }
            if writer.is_none() {
                let columns: Vec<Column> = names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| Column {
                        name: n.clone(),
                        type_name: types.get(i).cloned().unwrap_or_default(),
                    })
                    .collect();
                let (w, head) = crate::export::Writer::start(job.format.clone(), columns)
                    .map_err(anyhow::Error::msg)?;
                file.write_all(head.as_bytes())?;
                writer = Some(w);
            }
            let w = writer.as_mut().expect("writer");
            if rows.is_empty() {
                break;
            }
            file.write_all(w.chunk(&rows).as_bytes())?;
            progress(w.rows());
        }
        if let Some(w) = &writer {
            file.write_all(w.finish().as_bytes())?;
        }
        file.flush()?;
        client.simple_query("CLOSE _dfz_export").await?;
        Ok((writer.map(|w| w.rows()).unwrap_or(0), cancelled))
    }
    .await;
    if own_tx {
        // Read-only: COMMIT and ROLLBACK are the same; ROLLBACK also clears
        // an aborted transaction after an error.
        let _ = client.simple_query("ROLLBACK").await;
    }
    match result {
        Err(e) if !own_tx => Err(e),
        other => other,
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// Manual check of the SSH tunnel against a real server (needs a network,
    /// so it is ignored by default). `DATAFASTZ_TEST_SSH=user@host:port`,
    /// `DATAFASTZ_TEST_SSH_KEY=<key file>` (empty: ssh-agent), the `PG*`
    /// variables describe the database as seen from the SSH server, and
    /// `DATAFASTZ_KNOWN_HOSTS` may point at a known_hosts file. Run with
    /// `cargo test ssh_tunnel_live -- --ignored`.
    #[test]
    #[ignore]
    fn ssh_tunnel_live() {
        let target = std::env::var("DATAFASTZ_TEST_SSH").expect("DATAFASTZ_TEST_SSH");
        let (user, hostport) = target.split_once('@').expect("user@host:port");
        let (host, port) = hostport.rsplit_once(':').unwrap_or((hostport, "22"));
        let mut info = ConnectionInfo::from_env();
        info.ssl = SslMode::Disable;
        info.ssh = Some(SshTunnel {
            host: host.into(),
            port: port.parse().expect("ssh port"),
            user: user.into(),
            key_path: std::env::var("DATAFASTZ_TEST_SSH_KEY").unwrap_or_default(),
        });
        let (version, connect_ms, _) = test_connection(&info).expect("tunnel");
        assert!(version.starts_with("PostgreSQL"), "{version}");
        eprintln!("through the tunnel: {version} in {connect_ms} ms");
    }
}
