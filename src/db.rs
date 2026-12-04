//! Database worker: one background thread, one tokio runtime, one connection.
//!
//! Mirrors the "one session = one connection" model: every request is queued
//! on the same connection and answered in order. The UI never blocks.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Instant;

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

fn worker(rx: Receiver<Request>, tx: Sender<Response>, repaint: impl Fn()) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let mut client: Option<Client> = None;

    while let Ok(req) = rx.recv() {
        let started = Instant::now();
        let response = match req {
            Request::Connect(info) => match rt.block_on(connect(&info)) {
                Ok(c) => {
                    client = Some(c);
                    Response::Connected(info.label())
                }
                Err(e) => Response::ConnectError(e.to_string()),
            },
            Request::Disconnect => {
                client = None;
                Response::Disconnected
            }
            Request::LoadSchema => match &client {
                Some(c) => match rt.block_on(load_schema(c)) {
                    Ok(t) => Response::Schema(t),
                    Err(e) => Response::Error {
                        id: None,
                        message: e.to_string(),
                        elapsed_ms: 0,
                    },
                },
                None => Response::Error {
                    id: None,
                    message: "not connected".into(),
                    elapsed_ms: 0,
                },
            },
            Request::LoadColumns { schema, table } => match &client {
                Some(c) => match rt.block_on(load_columns(c, &schema, &table)) {
                    Ok(columns) => Response::Columns {
                        schema,
                        table,
                        columns,
                    },
                    Err(e) => Response::Error {
                        id: None,
                        message: e.to_string(),
                        elapsed_ms: 0,
                    },
                },
                None => Response::Error {
                    id: None,
                    message: "not connected".into(),
                    elapsed_ms: 0,
                },
            },
            Request::Run {
                id,
                sql,
                offset,
                page_size,
            } => match &client {
                Some(c) => match rt.block_on(run(c, &sql, offset, page_size)) {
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
                    Err(e) => Response::Error {
                        id: Some(id),
                        message: e.to_string(),
                        elapsed_ms: started.elapsed().as_millis(),
                    },
                },
                None => Response::Error {
                    id: Some(id),
                    message: "not connected".into(),
                    elapsed_ms: 0,
                },
            },
        };
        if tx.send(response).is_err() {
            break;
        }
        repaint();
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
            is_pk: r.get(3),
        })
        .collect())
}

enum RunOutcome {
    Rows(Page),
    Affected(u64),
}

/// Run `sql` on the shared connection.
///
/// R1 strategy: the statement is executed as written (never rewritten with
/// LIMIT/OFFSET), rows are read in text format, `offset` rows are skipped
/// client-side and `page_size + 1` rows are kept: the extra row is a
/// look-ahead that tells the UI the result has more pages ("500+").
async fn run(
    client: &Client,
    sql: &str,
    offset: usize,
    page_size: usize,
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
    let mut seen = 0usize;
    let mut affected: Option<u64> = None;
    let want = page_size.saturating_add(1);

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
                if seen <= offset || rows.len() >= want {
                    continue;
                }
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
                rows.push(
                    (0..row.len())
                        .map(|i| row.get(i).map(str::to_owned))
                        .collect(),
                );
            }
            SimpleQueryMessage::CommandComplete(n) => affected = Some(n),
            _ => {}
        }
    }

    if columns.is_empty() {
        return Ok(RunOutcome::Affected(affected.unwrap_or(0)));
    }

    // Look-ahead row: more pages exist, drop it and report an imprecise total.
    let has_more = rows.len() > page_size;
    if has_more {
        rows.truncate(page_size);
    }
    let shown_end = offset + rows.len();
    // R1 streams the whole result, so the exact total is known; R2 will stop
    // after the look-ahead row and report "N+" like DataGrip does.
    let total = seen.max(shown_end);
    let precise = true;
    let _ = has_more;
    Ok(RunOutcome::Rows(Page {
        columns,
        rows,
        offset,
        page_size,
        total,
        precise,
    }))
}
