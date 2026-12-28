//! PostgreSQL driver on tokio-postgres: connect (TLS, SSH tunnel, read-only
//! sessions), catalog introspection, text-mode paging, typed-as-text DML,
//! cursor export, out-of-band cancel. Moved here from `db.rs` in V5 with no
//! change in behaviour.

use dbreak_core::model::{ConstraintKind, RoutineKind};
use tokio_postgres::types::Type;
use tokio_postgres::{Client, NoTls, SimpleQueryMessage};

use super::*;
pub use crate::dialect::postgres::PG;
use crate::logging::LogErr;
use crate::tunnel::Tunnel;

// ------------------------------------------------------------------ driver

pub struct PgDriver {
    client: Client,
    /// Keeps the SSH port forward alive while the session lives.
    _tunnel: Option<Tunnel>,
    /// TLS used to reach the server (the cancel request needs the same).
    tls: Option<postgres_native_tls::MakeTlsConnector>,
    /// X9: the rest of a stream-cut result. The server waits on the socket
    /// (tokio-postgres reads no further than we ask), so nothing piles up.
    cursor: Option<PgCursor>,
    /// X9 (2): `SAVEPOINT dbreak_cut` is set (see `Driver::cut_savepoint`).
    savepoint: bool,
    /// X12: the database this session is in (the maintenance database a
    /// server source picked, else the source's own).
    database: String,
    /// v0.2 security: `set_read_only(true)` is in effect; `run` then refuses
    /// text the server parses as more than one command.
    read_only: bool,
}

/// X9 (2): the savepoint name DBreak sets before a cut read in a transaction.
const CUT_SAVEPOINT: &str = "dbreak_cut";

/// X9: an open simple-query stream and the look-ahead row already read.
struct PgCursor {
    stream: Pin<Box<tokio_postgres::SimpleQueryStream>>,
    columns: Vec<Column>,
    lookahead: Vec<Option<String>>,
}

impl PgDriver {
    pub async fn connect(info: &ConnectionInfo) -> DbResult<Self> {
        let ((client, tunnel, tls), database) = connect(info).await?;
        Ok(Self {
            client,
            _tunnel: tunnel,
            tls,
            cursor: None,
            savepoint: false,
            database,
            read_only: info.read_only,
        })
    }

    /// Send PostgreSQL's cancel request for this session and wait until the
    /// server has it.
    async fn cancel_now(&self) -> DbResult<()> {
        let token = self.client.cancel_token();
        match &self.tls {
            Some(t) => token.cancel_query(t.clone()).await?,
            None => token.cancel_query(NoTls).await?,
        }
        Ok(())
    }
}

/// The cells of one simple-query row.
fn cells(row: &tokio_postgres::SimpleQueryRow) -> Vec<Option<String>> {
    (0..row.len())
        .map(|i| row.get(i).map(str::to_owned))
        .collect()
}

/// The cells of one simple-query row, borrowed (X9 (2): packed straight
/// into [`Rows`], no `String` per cell).
fn cell_refs(row: &tokio_postgres::SimpleQueryRow) -> impl ExactSizeIterator<Item = Option<&str>> {
    (0..row.len()).map(|i| row.get(i))
}

/// X9: read up to `n` rows plus one look-ahead from an open stream.
/// Returns the rows and the look-ahead (`None` = the stream ended).
async fn read_rows(
    stream: &mut Pin<Box<tokio_postgres::SimpleQueryStream>>,
    mut rows: Rows,
    n: usize,
) -> DbResult<(Rows, Option<Vec<Option<String>>>)> {
    use futures_util::StreamExt;
    while let Some(m) = stream.next().await {
        if let SimpleQueryMessage::Row(row) = m? {
            if rows.len() < n {
                rows.push_cells(cell_refs(&row));
            } else {
                return Ok((rows, Some(cells(&row))));
            }
        }
    }
    Ok((rows, None))
}

impl Driver for PgDriver {
    fn dialect(&self) -> &'static dyn Dialect {
        &PG
    }
    fn is_closed(&self) -> bool {
        // The connection task has ended (the server closed the socket).
        self.client.is_closed()
    }
    fn load_schema(&mut self) -> DbFuture<'_, Vec<TableInfo>> {
        Box::pin(load_schema(&self.client))
    }
    fn run<'a>(
        &'a mut self,
        sql: &'a str,
        _params: &'a [Option<String>],
        offset: usize,
        page_size: usize,
        mode: RunMode,
    ) -> DbFuture<'a, RunOutcome> {
        Box::pin(async move {
            self.cursor = None;
            let (outcome, cursor) =
                run(&self.client, sql, offset, page_size, mode, self.read_only).await?;
            self.cursor = cursor;
            Ok(outcome)
        })
    }
    fn fetch_more(&mut self, offset: usize, page_size: usize) -> DbFuture<'_, Page> {
        Box::pin(async move {
            let Some(mut c) = self.cursor.take() else {
                bail!("no open result on this session");
            };
            let mut first = Rows::with_kinds(c.columns.iter().map(|k| k.kind));
            first.push(std::mem::take(&mut c.lookahead));
            let (rows, next) = read_rows(&mut c.stream, first, page_size.max(1)).await?;
            let more = next.is_some();
            let page = cut_page(c.columns.clone(), rows, offset, page_size, more);
            if let Some(l) = next {
                c.lookahead = l;
                self.cursor = Some(c);
            }
            Ok(page)
        })
    }
    /// Outside a transaction: the cancel request stops the statement (it
    /// only reads, so nothing is lost), then the stream is read to its end.
    /// Inside the user's transaction a cancel would abort the transaction:
    /// with the savepoint set before the statement (X9 (2)) it is cancelled
    /// and rolled back to that savepoint; without one the rest is read and
    /// dropped instead.
    fn close_cursor(&mut self, in_tx: bool) -> DbFuture<'_, CursorEnd> {
        Box::pin(async move {
            use futures_util::StreamExt;
            let Some(mut c) = self.cursor.take() else {
                return Ok(CursorEnd::None);
            };
            let to_savepoint = in_tx && std::mem::take(&mut self.savepoint);
            if !in_tx || to_savepoint {
                self.cancel_now().await?;
            }
            let mut dropped = 0u64;
            let mut cancelled = false;
            while let Some(m) = c.stream.next().await {
                match m {
                    Ok(SimpleQueryMessage::Row(_)) => dropped += 1,
                    Ok(_) => {}
                    Err(e) => {
                        let code = e.as_db_error().map(|d| d.code().code().to_owned());
                        if code.as_deref() == Some("57014") {
                            cancelled = true;
                        } else {
                            tracing::warn!("closing the open result: {e}");
                        }
                        // An error ends the statement; the stream ends too.
                    }
                }
            }
            if to_savepoint {
                // Cancelled (aborted) or finished first: either way back to
                // the savepoint, which only undoes this read, then drop it.
                self.client
                    .simple_query(&format!(
                        "ROLLBACK TO SAVEPOINT {CUT_SAVEPOINT}; RELEASE SAVEPOINT {CUT_SAVEPOINT}"
                    ))
                    .await?;
                return Ok(if cancelled {
                    CursorEnd::CancelledToSavepoint
                } else {
                    CursorEnd::Finished
                });
            }
            Ok(if cancelled {
                CursorEnd::Cancelled
            } else if in_tx {
                CursorEnd::Drained(dropped)
            } else {
                CursorEnd::Finished
            })
        })
    }
    fn has_cursor(&self) -> bool {
        self.cursor.is_some()
    }
    fn cut_savepoint(&mut self) -> DbFuture<'_, bool> {
        Box::pin(async move {
            self.client
                .simple_query(&format!("SAVEPOINT {CUT_SAVEPOINT}"))
                .await?;
            self.savepoint = true;
            Ok(true)
        })
    }
    fn release_cut_savepoint(&mut self, ok: bool) -> DbFuture<'_, ()> {
        Box::pin(async move {
            if std::mem::take(&mut self.savepoint) && ok {
                self.client
                    .simple_query(&format!("RELEASE SAVEPOINT {CUT_SAVEPOINT}"))
                    .await?;
            }
            Ok(())
        })
    }
    fn batch<'a>(&'a mut self, sql: &'a str) -> DbFuture<'a, ()> {
        Box::pin(async move {
            self.client.simple_query(sql).await?;
            Ok(())
        })
    }
    /// Every parameter is sent as text; the SQL casts it to the column type,
    /// so the grid never has to know how to encode each PostgreSQL type.
    fn execute_dml<'a>(&'a mut self, d: &'a Dml) -> DbFuture<'a, u64> {
        Box::pin(async move {
            let client = &self.client;
            let types = vec![Type::TEXT; d.params.len()];
            let stmt = client.prepare_typed(&d.sql, &types).await?;
            let params: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = d
                .params
                .iter()
                .map(|p| p as &(dyn tokio_postgres::types::ToSql + Sync))
                .collect();
            Ok(client.execute(&stmt, &params).await?)
        })
    }
    fn set_read_only(&mut self, on: bool) -> DbFuture<'_, ()> {
        Box::pin(async move {
            let sql = format!(
                "set default_transaction_read_only = {}",
                if on { "on" } else { "off" }
            );
            self.client.simple_query(&sql).await?;
            self.read_only = on;
            Ok(())
        })
    }
    fn export<'a>(
        &'a mut self,
        job: ExportJob,
        in_tx: bool,
        progress: &'a dyn Fn(usize),
    ) -> DbFuture<'a, (usize, bool)> {
        Box::pin(export(&self.client, job, in_tx, progress))
    }
    fn copy_in<'a>(
        &'a mut self,
        sql: &'a str,
        chunks: Vec<(Vec<u8>, usize)>,
        progress: &'a dyn Fn(usize),
        cancel: &'a std::sync::atomic::AtomicBool,
    ) -> Option<DbFuture<'a, (u64, bool)>> {
        Some(Box::pin(async move {
            use futures_util::SinkExt;
            use std::sync::atomic::Ordering;
            let sink = self.client.copy_in::<_, bytes::Bytes>(sql).await?;
            futures_util::pin_mut!(sink);
            for (i, (data, _)) in chunks.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    // Dropping the sink without finish() aborts the COPY.
                    return Ok((0, true));
                }
                sink.send(bytes::Bytes::from(data)).await?;
                progress(i);
            }
            let n = sink.as_mut().finish().await?;
            Ok((n, false))
        }))
    }
    fn list_databases(&mut self) -> DbFuture<'_, Vec<DatabaseInfo>> {
        Box::pin(list_databases(&self.client))
    }

    fn current_database(&self) -> Option<String> {
        Some(self.database.clone())
    }

    fn load_routines(&mut self) -> DbFuture<'_, Vec<RoutineInfo>> {
        Box::pin(async move {
            let rows = self
                .client
                .query(
                    "select n.nspname::text, p.proname::text, \
                       case p.prokind when 'p' then 'PROCEDURE' when 'a' then 'AGGREGATE' \
                         when 'w' then 'WINDOW' else 'FUNCTION' end, \
                       pg_get_function_identity_arguments(p.oid), \
                       case when p.prokind in ('f', 'p') then pg_get_functiondef(p.oid) else '' end \
                     from pg_proc p join pg_namespace n on n.oid = p.pronamespace \
                     where n.nspname not in ('pg_catalog', 'information_schema') \
                       and n.nspname not like 'pg_toast%' and n.nspname not like 'pg_temp%' \
                       and not exists (select 1 from pg_depend d \
                         where d.objid = p.oid and d.deptype = 'e') \
                     order by 1, 2",
                    &[],
                )
                .await?;
            Ok(rows
                .iter()
                .map(|r| RoutineInfo {
                    schema: r.get(0),
                    name: r.get(1),
                    kind: RoutineKind::from_name(r.get(2)),
                    args: r.get::<_, Option<String>>(3).unwrap_or_default(),
                    definition: r.get::<_, Option<String>>(4).unwrap_or_default(),
                    table: String::new(),
                })
                .chain(load_triggers_sequences(&self.client).await?)
                .collect())
        })
    }
    /// PostgreSQL's cancel request: a separate connection that names the
    /// backend; the running statement fails with "canceling statement".
    fn canceller(&self) -> Option<Canceller> {
        let token = self.client.cancel_token();
        let tls = self.tls.clone();
        Some(Arc::new(move || {
            let token = token.clone();
            let tls = tls.clone();
            crate::logging::spawn("pg-cancel", move || {
                let r = crate::runtime().block_on(async {
                    match tls {
                        Some(t) => token.cancel_query(t).await,
                        None => token.cancel_query(NoTls).await,
                    }
                });
                if let Err(e) = r {
                    tracing::warn!("cancel failed: {e}");
                }
            });
        }))
    }
}

/// "db error" alone helps nobody: show the server's message, detail and hint.
pub fn describe(e: &DriverError) -> Option<String> {
    let DriverError::Postgres(pg) = e else {
        return None;
    };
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
        return Some(s);
    }
    if let Some(src) = std::error::Error::source(pg) {
        return Some(format!("{pg}: {src}"));
    }
    None
}

type Connected = (
    Client,
    Option<Tunnel>,
    Option<postgres_native_tls::MakeTlsConnector>,
);

/// X12: the databases a server source (empty database) tries to log in
/// to, in order, like `psql` without a name: `postgres`, `template1`, then
/// the user's own. A source with a database tries only that one.
pub fn login_databases(info: &ConnectionInfo) -> Vec<String> {
    if !info.server_level() {
        return vec![info.database.clone()];
    }
    let mut v: Vec<String> = vec!["postgres".into(), "template1".into()];
    let user = info.user.trim();
    if !user.is_empty() && !v.iter().any(|d| d == user) {
        v.push(user.to_owned());
    }
    v
}

/// X12: a login that failed with this SQLSTATE may work in the next
/// maintenance database: it does not exist (`3D000`) or the user may not
/// connect to it (`42501`). Anything else (password, network) stops.
pub fn try_next_database(sqlstate: &str) -> bool {
    matches!(sqlstate, "3D000" | "42501")
}

/// Open a session; returns it and the database it is in (X12: a server
/// source walks [`login_databases`]).
async fn connect(info: &ConnectionInfo) -> DbResult<(Connected, String)> {
    let tunnel = match &info.ssh {
        Some(ssh) => Some(crate::tunnel::open(ssh, &info.host, info.port).await?),
        None => None,
    };
    let (host, port) = match &tunnel {
        Some(t) => ("127.0.0.1".to_owned(), t.local_port),
        None => (info.host.clone(), info.port),
    };
    let dbs = login_databases(info);
    let last = dbs.len() - 1;
    for (i, db) in dbs.into_iter().enumerate() {
        match login(info, &host, port, &db, tunnel.is_some()).await {
            Ok((client, tls)) => return Ok(((client, tunnel, tls), db)),
            Err(DriverError::Postgres(e))
                if i < last
                    && e.as_db_error()
                        .is_some_and(|d| try_next_database(d.code().code())) =>
            {
                tracing::info!("server source: {db} refused ({e}); trying the next database");
            }
            Err(e) => return Err(e),
        }
    }
    Err(err!("no database to log in to"))
}

/// TLS + login to `db` at `host:port` (already through the tunnel, if any).
async fn login(
    info: &ConnectionInfo,
    host: &str,
    port: u16,
    db: &str,
    tunnelled: bool,
) -> DbResult<(Client, Option<postgres_native_tls::MakeTlsConnector>)> {
    let mut config = tokio_postgres::Config::new();
    if tunnelled {
        // Review #4: the socket goes to the tunnel's local end (`hostaddr`),
        // TLS checks the name of the real server (`host`).
        config
            .host(&info.host)
            .hostaddr(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    } else {
        config.host(host);
    }
    config
        .port(port)
        .user(&info.user)
        .password(&info.password)
        .dbname(db)
        .application_name("dbreak")
        .connect_timeout(Duration::from_secs(10));
    if info.read_only {
        config.options("-c default_transaction_read_only=on");
    }
    Ok(match info.ssl {
        SslMode::Disable => {
            config.ssl_mode(tokio_postgres::config::SslMode::Disable);
            let (client, connection) = config.connect(NoTls).await?;
            spawn_connection(connection);
            (client, None)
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
            }
            let tls = postgres_native_tls::MakeTlsConnector::new(b.build()?);
            let (client, connection) = config.connect(tls.clone()).await?;
            spawn_connection(connection);
            (client, Some(tls))
        }
    })
}

/// X12: the databases a session may connect to (no templates, none with
/// `datallowconn` off), by name.
async fn list_databases(client: &Client) -> DbResult<Vec<DatabaseInfo>> {
    let rows = client
        .query(
            "select d.datname::text, pg_catalog.pg_get_userbyid(d.datdba)::text, \
             pg_catalog.shobj_description(d.oid, 'pg_database'), \
             d.datname = pg_catalog.current_database() \
             from pg_catalog.pg_database d \
             where d.datallowconn and not d.datistemplate \
             order by d.datname",
            &[],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| DatabaseInfo {
            name: r.get(0),
            owner: r.get(1),
            comment: r.get(2),
            is_current: r.get(3),
        })
        .collect())
}

fn spawn_connection<F>(connection: F)
where
    F: Future<Output = Result<(), tokio_postgres::Error>> + Send + 'static,
{
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            tracing::error!("connection closed: {e}");
        }
    });
}

/// "Test connection" for PostgreSQL (see [`super::test_connection`]).
pub fn test_connection(info: &ConnectionInfo) -> DbResult<ConnTest> {
    crate::runtime().block_on(async {
        let started = Instant::now();
        let ((client, _tunnel, _), db) = connect(info).await?;
        let connect_ms = started.elapsed().as_millis();
        let t = Instant::now();
        let row = client.query_one("select version()", &[]).await?;
        let ping_ms = t.elapsed().as_millis();
        let server = if info.server_level() {
            Some(ServerTest {
                via: Some(db),
                databases: list_databases(&client).await?.len(),
            })
        } else {
            None
        };
        let v: String = row.get(0);
        // "PostgreSQL 17.2 (Debian …) on x86_64…" → "PostgreSQL 17.2"
        let short = v.split(" on ").next().unwrap_or(&v);
        let short = short.split(" (").next().unwrap_or(short).to_owned();
        Ok(ConnTest {
            version: short,
            connect_ms,
            ping_ms,
            server,
        })
    })
}

async fn load_schema(client: &Client) -> DbResult<Vec<TableInfo>> {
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
            ddl: None,
            // -1 (PG 14+) or 0 before the first ANALYZE: unknown.
            row_estimate: Some(r.get::<_, f64>(5))
                .filter(|n| *n >= 0.0)
                .map(|n| n.round() as i64),
        })
        .collect();
    let by_oid: std::collections::HashMap<u32, usize> =
        tables.iter().enumerate().map(|(i, t)| (t.oid, i)).collect();
    let index_of = |oid: u32| by_oid.get(&oid).copied();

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
        let kind = ConstraintKind::from_code(r.get(2));
        let own: Vec<i16> = r.get::<_, Option<Vec<i16>>>(4).unwrap_or_default();
        if kind == ConstraintKind::Primary {
            pk_cols.insert(oid, own.clone());
        }
        if let Some(i) = index_of(oid) {
            let fk = kind == ConstraintKind::Foreign;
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
        let Some(i) = index_of(oid) else {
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
            attrs: Vec::new(),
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
        let target = index_of(ref_oid).map(|j| (tables[j].schema.clone(), tables[j].name.clone()));
        let k = &mut tables[ti].constraints[ki];
        k.columns = cols;
        if k.kind == ConstraintKind::Foreign {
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
        if let Some(i) = index_of(oid) {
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
        if let Some(i) = index_of(r.get(0)) {
            tables[i].view_def = r.get(1);
        }
    }
    Ok(tables)
}

/// The server refused to prepare `sql` because it holds several commands.
fn is_multi_command(e: &tokio_postgres::Error) -> bool {
    e.as_db_error()
        // The message is in the server's language; the C function that raises
        // it is not (a plain syntax error comes from the parser instead).
        .is_some_and(|d| {
            d.routine() == Some("exec_parse_message") || d.message().contains("multiple commands")
        })
}

/// Run `sql` on the shared connection and return one page (see [`RunMode`]).
/// Rows are read in text format; the statement is never rewritten here.
async fn run(
    client: &Client,
    sql: &str,
    offset: usize,
    page_size: usize,
    mode: RunMode,
    read_only: bool,
) -> DbResult<(RunOutcome, Option<PgCursor>)> {
    use futures_util::StreamExt;
    // Column types come from a prepare (cheap); it fails for non-queries,
    // which is fine — we fall back to names only.
    let mut refused: Option<tokio_postgres::Error> = None;
    let types: Vec<String> = match client.prepare(sql).await {
        Ok(stmt) => stmt
            .columns()
            .iter()
            .map(|c| c.type_().name().to_owned())
            .collect(),
        // v0.2 security: the simple query protocol below runs every command
        // in the text. DBreak's checks split statements with their own lexer;
        // where it and the server disagree (nested comments, E'' escapes …)
        // the server's word wins: a read-only session never runs text the
        // server sees as several commands.
        Err(e)
            if read_only
                && e.code() == Some(&tokio_postgres::error::SqlState::SYNTAX_ERROR)
                && is_multi_command(&e) =>
        {
            bail!(
                "refused: the server reads this as more than one statement; read-only sessions run one statement at a time"
            );
        }
        // Text the server cannot parse is never sent again in a form that
        // would run it.
        Err(e) if read_only && e.code() == Some(&tokio_postgres::error::SqlState::SYNTAX_ERROR) => {
            return Err(e.into());
        }
        Err(e) => {
            refused = Some(e);
            Vec::new()
        }
    };
    // Review M3: inside a transaction the refused prepare has aborted it, so
    // the run below only hears "current transaction is aborted" (25P02): the
    // prepare's own error is the one that says why.
    let mut real = |e: tokio_postgres::Error| -> DriverError {
        use tokio_postgres::error::SqlState;
        let aborted =
            |e: &tokio_postgres::Error| e.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION);
        match refused.take() {
            Some(first) if aborted(&e) && first.as_db_error().is_some() => first.into(),
            _ => e.into(),
        }
    };

    // X9: rows are read as they arrive (never the whole result in memory);
    // a Stream run of a read stops after the look-ahead row.
    let cut = mode == RunMode::Stream && PG.is_read(sql);
    let mut stream = Box::pin(client.simple_query_raw(sql).await.map_err(&mut real)?);
    let mut columns: Vec<Column> = Vec::new();
    let mut page = PageBuilder::new(offset, page_size, mode);
    let mut kept = Rows::new();
    let mut seen = 0usize;
    let mut affected: Option<u64> = None;
    let column =
        |i: usize, name: &str| Column::new(name, types.get(i).cloned().unwrap_or_default(), &PG);

    while let Some(m) = stream.next().await {
        match m.map_err(&mut real)? {
            SimpleQueryMessage::RowDescription(desc) => {
                if columns.is_empty() {
                    columns = desc
                        .iter()
                        .enumerate()
                        .map(|(i, c)| column(i, c.name()))
                        .collect();
                    page.set_kinds(columns.iter().map(|c| c.kind));
                    kept.set_kinds(columns.iter().map(|c| c.kind));
                }
            }
            SimpleQueryMessage::Row(row) => {
                if columns.is_empty() {
                    columns = row
                        .columns()
                        .iter()
                        .enumerate()
                        .map(|(i, c)| column(i, c.name()))
                        .collect();
                    page.set_kinds(columns.iter().map(|c| c.kind));
                    kept.set_kinds(columns.iter().map(|c| c.kind));
                }
                if !cut {
                    page.push_cells(cell_refs(&row));
                    continue;
                }
                seen += 1;
                if seen <= offset {
                    continue;
                }
                if kept.len() < page_size.max(1) {
                    kept.push_cells(cell_refs(&row));
                    continue;
                }
                // The look-ahead: more rows exist. Keep the rest open.
                let lookahead = cells(&row);
                let page = cut_page(columns.clone(), kept, offset, page_size, true);
                let cursor = PgCursor {
                    stream,
                    columns,
                    lookahead,
                };
                return Ok((RunOutcome::Rows(page), Some(cursor)));
            }
            SimpleQueryMessage::CommandComplete(n) => affected = Some(n),
            _ => {}
        }
    }

    if columns.is_empty() {
        return Ok((RunOutcome::Affected(affected.unwrap_or(0)), None));
    }
    if cut {
        return Ok((
            RunOutcome::Rows(cut_page(columns, kept, offset, page_size, false)),
            None,
        ));
    }
    Ok((RunOutcome::Rows(page.finish(columns)), None))
}

/// Stream the whole result of a query into a file through a server-side
/// cursor (`DECLARE … CURSOR` + `FETCH n`): one scan, one snapshot, rows in
/// text format exactly as the grid shows them. Inside the user's open
/// transaction the cursor lives in it; otherwise in a short read-only one.
/// Returns the rows written and whether it was cancelled.
async fn export(
    client: &Client,
    job: ExportJob,
    in_tx: bool,
    progress: &dyn Fn(usize),
) -> DbResult<(usize, bool)> {
    use std::io::Write;
    use std::sync::atomic::Ordering;
    let sql = job.sql.trim().trim_end_matches(';');
    let types: Vec<String> = client
        .prepare(sql)
        .await?
        .columns()
        .iter()
        .map(|c| c.type_().name().to_owned())
        .collect();
    let own_tx = !in_tx;
    if own_tx {
        client.simple_query("BEGIN TRANSACTION READ ONLY").await?;
    }
    let result: DbResult<(usize, bool)> = async {
        client
            .simple_query(&format!("DECLARE _dfz_export NO SCROLL CURSOR FOR {sql}"))
            .await?;
        if let Some(dir) = job.path.parent() {
            std::fs::create_dir_all(dir).map_err(DriverError::LocalFile)?;
        }
        let mut file =
            std::io::BufWriter::new(create_export_file(&job.path).map_err(DriverError::LocalFile)?);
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
                    .map(|(i, n)| {
                        Column::new(n.clone(), types.get(i).cloned().unwrap_or_default(), &PG)
                    })
                    .collect();
                let (w, head) = crate::export::Writer::start_with(
                    &PG,
                    job.format.clone(),
                    job.opts.clone(),
                    columns,
                )
                .map_err(DriverError::msg)?;
                file.write_all(head.as_bytes())
                    .map_err(DriverError::LocalFile)?;
                writer = Some(w);
            }
            let w = writer.as_mut().expect("writer");
            if rows.is_empty() {
                break;
            }
            file.write_all(w.chunk(&rows).as_bytes())
                .map_err(DriverError::LocalFile)?;
            progress(w.rows());
        }
        if let Some(w) = &writer {
            file.write_all(&w.finish_bytes().map_err(DriverError::msg)?)
                .map_err(DriverError::LocalFile)?;
        }
        file.flush().map_err(DriverError::LocalFile)?;
        client.simple_query("CLOSE _dfz_export").await?;
        Ok((writer.map(|w| w.rows()).unwrap_or(0), cancelled))
    }
    .await;
    if own_tx {
        // Read-only: COMMIT and ROLLBACK are the same; ROLLBACK also clears
        // an aborted transaction after an error.
        client
            .simple_query("ROLLBACK")
            .await
            .log_warn("ROLLBACK of a read-only transaction");
    }
    // The file failed, not the server: the user's transaction goes on
    // without our cursor.
    if !own_tx && matches!(result, Err(DriverError::LocalFile(_))) {
        client
            .simple_query("CLOSE _dfz_export")
            .await
            .log_warn("close the cursor of a failed export");
    }
    result
}

/// X6: user triggers (`pg_get_triggerdef`) and sequences (definition
/// built from `pg_sequences`).
async fn load_triggers_sequences(client: &Client) -> DbResult<Vec<RoutineInfo>> {
    let skip = "n.nspname not in ('pg_catalog', 'information_schema') \
                and n.nspname not like 'pg_toast%' and n.nspname not like 'pg_temp%'";
    let trig = client
        .query(
            &format!(
                "select n.nspname::text, t.tgname::text, c.relname::text, \
                   pg_get_triggerdef(t.oid, true) \
                 from pg_trigger t join pg_class c on c.oid = t.tgrelid \
                 join pg_namespace n on n.oid = c.relnamespace \
                 where not t.tgisinternal and {skip} order by 1, 3, 2"
            ),
            &[],
        )
        .await?;
    let seq = client
        .query(
            "select schemaname::text, sequencename::text, data_type::text, \
               start_value, min_value, max_value, increment_by, cycle, cache_size, \
               coalesce(last_value::text, '') \
             from pg_sequences \
             where schemaname not in ('pg_catalog', 'information_schema') order by 1, 2",
            &[],
        )
        .await?;
    let mut out: Vec<RoutineInfo> = trig
        .iter()
        .map(|r| RoutineInfo {
            schema: r.get(0),
            name: r.get(1),
            kind: RoutineKind::Trigger,
            args: String::new(),
            table: r.get(2),
            definition: format!("{};", r.get::<_, String>(3)),
        })
        .collect();
    for r in &seq {
        let (schema, name): (String, String) = (r.get(0), r.get(1));
        let last: String = r.get(9);
        out.push(RoutineInfo {
            definition: format!(
                "create sequence {}.{} as {} increment by {} minvalue {} maxvalue {} \
                 start with {} cache {}{};{}",
                PG.quote_ident(&schema),
                PG.quote_ident(&name),
                r.get::<_, String>(2),
                r.get::<_, i64>(6),
                r.get::<_, i64>(4),
                r.get::<_, i64>(5),
                r.get::<_, i64>(3),
                r.get::<_, i64>(8),
                if r.get::<_, bool>(7) { " cycle" } else { "" },
                if last.is_empty() {
                    String::new()
                } else {
                    format!("\n-- last value: {last}")
                }
            ),
            schema,
            name,
            kind: RoutineKind::Sequence,
            args: String::new(),
            table: String::new(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(user: &str) -> ConnectionInfo {
        ConnectionInfo {
            user: user.into(),
            database: String::new(),
            ..Default::default()
        }
    }

    #[test]
    fn a_server_source_tries_postgres_then_template1_then_the_user() {
        assert_eq!(
            login_databases(&server("alice")),
            ["postgres", "template1", "alice"]
        );
        // Not twice, and no empty name.
        assert_eq!(
            login_databases(&server("postgres")),
            ["postgres", "template1"]
        );
        assert_eq!(login_databases(&server(" ")), ["postgres", "template1"]);
        let blank = ConnectionInfo {
            database: "  ".into(),
            ..server("bob")
        };
        assert_eq!(login_databases(&blank), ["postgres", "template1", "bob"]);
    }

    #[test]
    fn a_source_with_a_database_tries_only_that_one() {
        let info = ConnectionInfo {
            database: "shop".into(),
            ..server("alice")
        };
        assert_eq!(login_databases(&info), ["shop"]);
    }

    #[test]
    fn only_missing_or_forbidden_databases_move_on() {
        assert!(try_next_database("3D000"));
        assert!(try_next_database("42501"));
        // Wrong password, unknown role, too many connections: stop.
        for code in ["28P01", "28000", "53300", "08006"] {
            assert!(!try_next_database(code), "{code}");
        }
    }
}
