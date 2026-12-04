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
}

#[derive(Debug, Clone, Default)]
pub struct IndexInfo {
    pub name: String,
    pub definition: String,
    pub primary: bool,
    pub unique: bool,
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
    const RELS: &str = "c.relkind in ('r', 'v', 'm', 'p', 'f') \
        and n.nspname not in ('pg_catalog', 'information_schema') \
        and n.nspname not like 'pg_toast%'";
    let rows = client
        .query(
            &format!(
                "select c.oid, n.nspname, c.relname, c.relkind::text, \
                        obj_description(c.oid, 'pg_class') \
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
        })
        .collect();
    let index_of = |oid: u32, tables: &[TableInfo]| tables.iter().position(|t| t.oid == oid);

    // Primary-key members first, so columns can be flagged while loading.
    let cons = client
        .query(
            &format!(
                "select k.conrelid, k.conname, k.contype::text, \
                        pg_get_constraintdef(k.oid, true), k.conkey \
                 from pg_constraint k \
                 join pg_class c on c.oid = k.conrelid \
                 join pg_namespace n on n.oid = c.relnamespace \
                 where {RELS} order by k.contype, k.conname"
            ),
            &[],
        )
        .await?;
    let mut pk_cols: std::collections::HashMap<u32, Vec<i16>> = std::collections::HashMap::new();
    for r in &cons {
        let oid: u32 = r.get(0);
        let kind: String = r.get(2);
        if kind == "p" {
            pk_cols.insert(oid, r.get::<_, Option<Vec<i16>>>(4).unwrap_or_default());
        }
        if let Some(i) = index_of(oid, &tables) {
            tables[i].constraints.push(ConstraintInfo {
                name: r.get(1),
                kind,
                definition: r.get(3),
            });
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
    for r in &cols {
        let oid: u32 = r.get(0);
        let attnum: i16 = r.get(1);
        let Some(i) = index_of(oid, &tables) else {
            continue;
        };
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

    let idx = client
        .query(
            &format!(
                "select i.indrelid, ic.relname, pg_get_indexdef(i.indexrelid), \
                        i.indisprimary, i.indisunique \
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
        if let Some(i) = index_of(r.get(0), &tables) {
            tables[i].indexes.push(IndexInfo {
                name: r.get(1),
                definition: r.get(2),
                primary: r.get(3),
                unique: r.get(4),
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
