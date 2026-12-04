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

/// Default page size (same default a DataGrip user sees).
pub const DEFAULT_PAGE_SIZE: usize = 500;

#[derive(Debug, Clone)]
pub struct ConnectionInfo {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: String,
}

impl Default for ConnectionInfo {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: 5432,
            user: "postgres".into(),
            password: String::new(),
            database: "postgres".into(),
        }
    }
}

impl ConnectionInfo {
    /// Read libpq-style `PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD`, `PGDATABASE`.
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
        c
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
    LoadColumns {
        schema: String,
        table: String,
    },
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

#[derive(Debug, Clone)]
pub struct TableInfo {
    pub schema: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub is_pk: bool,
    /// The column has a DEFAULT (serial, now(), …), so new rows may omit it.
    pub has_default: bool,
}

#[derive(Debug)]
pub enum Response {
    Connected(String),
    Disconnected,
    ConnectError(String),
    Schema(Vec<TableInfo>),
    Columns {
        schema: String,
        table: String,
        columns: Vec<ColumnInfo>,
    },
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
                Ok(client) => {
                    session = Some(Session {
                        client,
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
            Request::LoadColumns { schema, table } => match &session {
                Some(s) => match rt.block_on(load_columns(&s.client, &schema, &table)) {
                    Ok(columns) => Response::Columns {
                        schema,
                        table,
                        columns,
                    },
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
                        }
                    }
                },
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
                        Err(e) => {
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
                            }
                        }
                    }
                }
                None => not_connected(Some(id)),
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
                s.push_str(&format!("\nPosition: {p:?}"));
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
    }
}

async fn connect(info: &ConnectionInfo) -> anyhow::Result<Client> {
    let mut config = tokio_postgres::Config::new();
    config
        .host(&info.host)
        .port(info.port)
        .user(&info.user)
        .password(&info.password)
        .dbname(&info.database)
        .application_name("datafastz")
        .connect_timeout(std::time::Duration::from_secs(10));
    let (client, connection) = config.connect(NoTls).await?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            log::error!("connection closed: {e}");
        }
    });
    Ok(client)
}

async fn load_schema(client: &Client) -> anyhow::Result<Vec<TableInfo>> {
    let rows = client
        .query(
            "select table_schema, table_name, table_type \
             from information_schema.tables \
             where table_schema not in ('pg_catalog', 'information_schema') \
             order by table_schema, table_name",
            &[],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| TableInfo {
            schema: r.get(0),
            name: r.get(1),
            kind: r.get::<_, String>(2),
        })
        .collect())
}

async fn load_columns(
    client: &Client,
    schema: &str,
    table: &str,
) -> anyhow::Result<Vec<ColumnInfo>> {
    let rows = client
        .query(
            "select c.column_name, c.data_type, c.is_nullable = 'YES', \
                    c.column_default is not null or c.is_identity = 'YES', \
                    exists (select 1 from information_schema.table_constraints tc \
                            join information_schema.key_column_usage k \
                              on k.constraint_name = tc.constraint_name \
                             and k.table_schema = tc.table_schema \
                            where tc.table_schema = c.table_schema \
                              and tc.table_name = c.table_name \
                              and tc.constraint_type = 'PRIMARY KEY' \
                              and k.column_name = c.column_name) \
             from information_schema.columns c \
             where c.table_schema = $1 and c.table_name = $2 \
             order by c.ordinal_position",
            &[&schema, &table],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| ColumnInfo {
            name: r.get(0),
            data_type: r.get(1),
            nullable: r.get(2),
            has_default: r.get(3),
            is_pk: r.get(4),
        })
        .collect())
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
async fn submit(session: &mut Session, statements: &[Dml], commit: bool) -> anyhow::Result<u64> {
    let client = &session.client;
    if !session.in_tx {
        client.simple_query("BEGIN").await?;
        session.in_tx = true;
    }
    let mut touched = 0u64;
    let result: anyhow::Result<()> = async {
        for d in statements {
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
                client.simple_query("COMMIT").await?;
                session.in_tx = false;
            }
            Ok(touched)
        }
        Err(e) => {
            let _ = client.simple_query("ROLLBACK").await;
            session.in_tx = false;
            Err(e)
        }
    }
}
