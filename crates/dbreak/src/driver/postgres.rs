//! PostgreSQL driver on tokio-postgres: connect (TLS, SSH tunnel, read-only
//! sessions), catalog introspection, text-mode paging, typed-as-text DML,
//! cursor export, out-of-band cancel. Moved here from `db.rs` in V5 with no
//! change in behaviour.

use tokio_postgres::types::Type;
use tokio_postgres::{Client, NoTls, SimpleQueryMessage};

use super::*;
use crate::logging::LogErr;
use crate::tunnel::Tunnel;

// ------------------------------------------------------------------ dialect

pub struct Postgres;
pub static PG: Postgres = Postgres;

impl Dialect for Postgres {
    fn engine(&self) -> Engine {
        Engine::Postgres
    }
    fn name(&self) -> &'static str {
        "PostgreSQL"
    }
    fn quote_ident(&self, s: &str) -> String {
        crate::sql::quote_ident(s)
    }
    fn literal(&self, v: Option<&str>) -> String {
        crate::sql::literal(v)
    }
    fn placeholder(&self, n: usize) -> String {
        format!("${n}")
    }
    fn param_cast(&self, type_name: &str) -> String {
        if type_name.is_empty() {
            return String::new();
        }
        let ty = match type_name.strip_prefix('_') {
            Some(inner) => format!("{inner}[]"),
            None => type_name.to_owned(),
        };
        format!("::{ty}")
    }
    fn paging(&self, offset: usize, limit: usize) -> String {
        format!(" offset {offset} limit {limit}")
    }
    /// Kind of a `pg_type.typname`.
    fn kind_of(&self, type_name: &str) -> TypeKind {
        match type_name {
            "int2" | "int4" | "int8" | "float4" | "float8" | "numeric" | "money" | "oid" => {
                TypeKind::Number
            }
            "date" | "time" | "timetz" | "timestamp" | "timestamptz" => TypeKind::Date,
            "bool" => TypeKind::Bool,
            "json" | "jsonb" => TypeKind::Json,
            "bytea" => TypeKind::Bytes,
            _ => TypeKind::Text,
        }
    }
    fn keywords(&self) -> &'static [&'static str] {
        crate::complete::KEYWORDS
    }
    fn explain(&self, sql: &str, analyze: bool) -> Option<String> {
        let opts = if analyze {
            "analyze, buffers, format json"
        } else {
            "format json"
        };
        Some(format!("explain ({opts}) {sql}"))
    }
    fn row_id(&self) -> Option<&'static str> {
        Some("ctid")
    }
    fn error_aborts_tx(&self) -> bool {
        true
    }
    fn ddl_note(&self) -> &'static str {
        "generated from the catalog (pg_class / pg_attribute / pg_constraint / pg_index)"
    }
    fn comparable(&self, type_name: &str) -> bool {
        !matches!(
            type_name,
            "json" | "xml" | "point" | "line" | "lseg" | "box" | "polygon" | "path"
        )
    }
}

// ------------------------------------------------------------------ driver

pub struct PgDriver {
    client: Client,
    /// Keeps the SSH port forward alive while the session lives.
    _tunnel: Option<Tunnel>,
    /// TLS used to reach the server (the cancel request needs the same).
    tls: Option<postgres_native_tls::MakeTlsConnector>,
}

impl PgDriver {
    pub async fn connect(info: &ConnectionInfo) -> anyhow::Result<Self> {
        let (client, tunnel, tls) = connect(info).await?;
        Ok(Self {
            client,
            _tunnel: tunnel,
            tls,
        })
    }
}

impl Driver for PgDriver {
    fn dialect(&self) -> &'static dyn Dialect {
        &PG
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
        Box::pin(run(&self.client, sql, offset, page_size, mode))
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
                    kind: r.get(2),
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
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                let r = rt.block_on(async {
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
pub fn describe(e: &anyhow::Error) -> Option<String> {
    let pg = e.downcast_ref::<tokio_postgres::Error>()?;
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

async fn connect(info: &ConnectionInfo) -> anyhow::Result<Connected> {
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
        .application_name("dbreak")
        .connect_timeout(std::time::Duration::from_secs(10));
    if info.read_only {
        config.options("-c default_transaction_read_only=on");
    }
    let (client, tls) = match info.ssl {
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
            } else if tunnel.is_some() {
                // Through a tunnel the TLS peer is 127.0.0.1; check the chain
                // but not the name.
                b.danger_accept_invalid_hostnames(true);
            }
            let tls = postgres_native_tls::MakeTlsConnector::new(b.build()?);
            let (client, connection) = config.connect(tls.clone()).await?;
            spawn_connection(connection);
            (client, Some(tls))
        }
    };
    Ok((client, tunnel, tls))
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
pub fn test_connection(info: &ConnectionInfo) -> Result<(String, u128, u128), String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let started = Instant::now();
        let (client, _tunnel, _) = connect(info).await.map_err(|e| super::describe(&e))?;
        let connect_ms = started.elapsed().as_millis();
        let t = Instant::now();
        let row = client
            .query_one("select version()", &[])
            .await
            .map_err(|e| super::describe(&e.into()))?;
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
            ddl: None,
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
    let mut page = PageBuilder::new(offset, page_size, mode);
    let mut affected: Option<u64> = None;
    let column =
        |i: usize, name: &str| Column::new(name, types.get(i).cloned().unwrap_or_default(), &PG);

    for m in messages {
        match m {
            SimpleQueryMessage::RowDescription(desc) => {
                if columns.is_empty() {
                    columns = desc
                        .iter()
                        .enumerate()
                        .map(|(i, c)| column(i, c.name()))
                        .collect();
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
                }
                page.push(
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
    Ok(RunOutcome::Rows(page.finish(columns)))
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
) -> anyhow::Result<(usize, bool)> {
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
    let result: anyhow::Result<(usize, bool)> = async {
        client
            .simple_query(&format!("DECLARE _dfz_export NO SCROLL CURSOR FOR {sql}"))
            .await?;
        if let Some(dir) = job.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = std::io::BufWriter::new(std::fs::File::create(&job.path)?);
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
                    job.format.clone(),
                    job.opts.clone(),
                    columns,
                )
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
            file.write_all(&w.finish_bytes().map_err(anyhow::Error::msg)?)?;
        }
        file.flush()?;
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
    match result {
        Err(e) if !own_tx => Err(e),
        other => other,
    }
}

/// X6: user triggers (`pg_get_triggerdef`) and sequences (definition
/// built from `pg_sequences`).
async fn load_triggers_sequences(client: &Client) -> anyhow::Result<Vec<RoutineInfo>> {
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
            kind: "TRIGGER".into(),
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
            kind: "SEQUENCE".into(),
            args: String::new(),
            table: String::new(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// The worker against the demo PostgreSQL: `demo/up.sh`, then
    /// `DBREAK_TEST_PG=postgres://breakfast:breakfast@127.0.0.1:55439/breakfast
    /// cargo test pg_live -- --ignored`. Read-only: touches no rows.
    /// W2c: COPY FROM STDIN through the worker against the demo database.
    /// Writes: creates and drops `public.w2c_live_import` (nothing else).
    #[test]
    #[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
    fn pg_live_import_uses_copy() {
        use crate::import::{CsvOptions, Guess, Job, Target, create_table_sql};
        let Some(url) = crate::env::var("TEST_PG") else {
            eprintln!("DBREAK_TEST_PG not set; skipped");
            return;
        };
        let u = crate::workspace::parse_url(&url).expect("DBREAK_TEST_PG");
        let info = ConnectionInfo {
            host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
            port: u.port.unwrap_or(5432),
            user: u.user.unwrap_or_default(),
            password: u.password.unwrap_or_default(),
            database: u.database.unwrap_or_default(),
            ssl: SslMode::Disable,
            ..Default::default()
        };
        let h = DbHandle::spawn(|| {});
        let wait = |h: &DbHandle| {
            for _ in 0..3000 {
                if let Some(r) = h.try_recv() {
                    return r;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("no response")
        };
        h.send(Request::Connect(info));
        assert!(matches!(wait(&h), Response::Connected(_)));
        let dir = std::env::temp_dir().join(format!("dbreak-pg-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let csv = dir.join("x.csv");
        let mut text = String::from("id,name,spicy,price\n");
        for i in 1..=12_000 {
            text.push_str(&format!("{i},\"เมนู, {i}\",{},{}.5\n", i % 2 == 0, i));
        }
        text.push_str("12001,\\N,,\n");
        std::fs::write(&csv, text).unwrap();
        let t = |i, n: &str, ty: &str, guess| Target {
            file_col: i,
            name: n.into(),
            type_name: ty.into(),
            guess,
            nullable: true,
        };
        let columns = vec![
            t(0, "id", "integer", Guess::Int),
            t(1, "name", "text", Guess::Text),
            t(2, "spicy", "boolean", Guess::Bool),
            t(3, "price", "numeric", Guess::Float),
        ];
        let table = "public.w2c_live_import";
        let job = Job {
            path: csv,
            csv: CsvOptions::default(),
            engine: Engine::Postgres,
            table: table.into(),
            prelude: vec![
                format!("drop table if exists {table}"),
                create_table_sql(&PG, table, &columns),
            ],
            columns,
            copy: true,
            batch_rows: 500,
        };
        let started = Instant::now();
        h.send(Request::Import {
            id: 1,
            job,
            cancel: Default::default(),
        });
        loop {
            match wait(&h) {
                Response::ImportProgress { .. } => {}
                Response::Imported {
                    rows,
                    error,
                    method,
                    ..
                } => {
                    assert_eq!((rows, error, method), (12_001, None, "COPY"));
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        eprintln!("COPY 12001 rows in {} ms", started.elapsed().as_millis());
        h.send(Request::Run {
            id: 2,
            sql: format!(
                "select count(*), count(*) filter (where spicy), sum(price), \
                 (select name from {table} where id = 12001) from {table}"
            ),
            params: Vec::new(),
            offset: 0,
            page_size: 10,
            mode: RunMode::Console,
        });
        match wait(&h) {
            Response::Rows { page, .. } => assert_eq!(
                page.rows[0],
                vec![
                    Some("12001".into()),
                    Some("6000".into()),
                    Some("72012000.0".into()),
                    Some("\\N".into())
                ]
            ),
            other => panic!("{other:?}"),
        }
        h.send(Request::Run {
            id: 3,
            sql: format!("drop table {table}"),
            params: Vec::new(),
            offset: 0,
            page_size: 10,
            mode: RunMode::Console,
        });
        let _ = wait(&h);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
    fn pg_live_paging_plan_and_read_only() {
        let Some(url) = crate::env::var("TEST_PG") else {
            eprintln!("DBREAK_TEST_PG not set; skipped");
            return;
        };
        let u = crate::workspace::parse_url(&url).expect("DBREAK_TEST_PG");
        let info = ConnectionInfo {
            host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
            port: u.port.unwrap_or(5432),
            user: u.user.unwrap_or_default(),
            password: u.password.unwrap_or_default(),
            database: u.database.unwrap_or_default(),
            ssl: SslMode::Disable,
            read_only: true,
            ..Default::default()
        };
        let h = DbHandle::spawn(|| {});
        let wait = |h: &DbHandle| {
            for _ in 0..1000 {
                if let Some(r) = h.try_recv() {
                    return r;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("no response")
        };
        h.send(Request::Connect(info));
        assert!(matches!(wait(&h), Response::Connected(_)));
        let d = PG.paging(0, 501);
        h.send(Request::Run {
            id: 1,
            sql: format!("select m.* from menu m order by id{d}"),
            params: Vec::new(),
            offset: 0,
            page_size: 500,
            mode: RunMode::Table,
        });
        match wait(&h) {
            Response::Rows { page, .. } => {
                assert_eq!(
                    (page.rows.len(), page.total, page.precise),
                    (500, 501, false)
                )
            }
            other => panic!("{other:?}"),
        }
        h.send(Request::Run {
            id: 2,
            sql: PG
                .explain("select * from menu where id = 1", false)
                .unwrap(),
            params: Vec::new(),
            offset: 0,
            page_size: 500,
            mode: RunMode::Console,
        });
        match wait(&h) {
            Response::Rows { page, .. } => assert!(crate::plan::from_page(&page).is_some()),
            other => panic!("{other:?}"),
        }
        h.send(Request::Run {
            id: 3,
            sql: "update menu set price = price where id = -1".into(),
            params: Vec::new(),
            offset: 0,
            page_size: 500,
            mode: RunMode::Console,
        });
        match wait(&h) {
            Response::Error { message, .. } => assert!(message.contains("25006"), "{message}"),
            other => panic!("{other:?}"),
        }
    }

    /// Manual check of the SSH tunnel against a real server (needs a network,
    /// so it is ignored by default). `DBREAK_TEST_SSH=user@host:port`,
    /// `DBREAK_TEST_SSH_KEY=<key file>` (empty: ssh-agent), the `PG*`
    /// variables describe the database as seen from the SSH server, and
    /// `DBREAK_KNOWN_HOSTS` may point at a known_hosts file. Run with
    /// `cargo test ssh_tunnel_live -- --ignored`.
    #[test]
    #[ignore]
    fn ssh_tunnel_live() {
        let target = crate::env::var("TEST_SSH").expect("DBREAK_TEST_SSH");
        let (user, hostport) = target.split_once('@').expect("user@host:port");
        let (host, port) = hostport.rsplit_once(':').unwrap_or((hostport, "22"));
        let mut info = ConnectionInfo::from_env();
        info.ssl = SslMode::Disable;
        info.ssh = Some(SshTunnel {
            host: host.into(),
            port: port.parse().expect("ssh port"),
            user: user.into(),
            key_path: crate::env::var("TEST_SSH_KEY").unwrap_or_default(),
        });
        let (version, connect_ms, _) = test_connection(&info).expect("tunnel");
        assert!(version.starts_with("PostgreSQL"), "{version}");
        eprintln!("through the tunnel: {version} in {connect_ms} ms");
    }
}
