//! MySQL / MariaDB driver on mysql_async: connect (TLS via native-tls, the
//! same SSH tunnel as PostgreSQL, read-only sessions), information_schema
//! introspection, paging, submit, streamed export and `KILL QUERY` cancel.
//!
//! Statements without parameters go over the text protocol (`COM_QUERY`), so
//! the server's own formatting reaches the grid; `:name` parameters bind as
//! `?` over the binary protocol.

use dbreak_core::model::{ConstraintKind, RoutineKind};
use std::collections::HashMap;
use std::time::Instant;

use mysql_async::consts::{ColumnFlags, ColumnType, StatusFlags};
use mysql_async::prelude::Queryable;
use mysql_async::{Conn, Opts, OptsBuilder, Params, Row, SslOpts, Value};

use super::*;
pub use crate::dialect::mysql::MYSQL;
use crate::logging::LogErr;
use crate::tunnel::Tunnel;

// ------------------------------------------------------------------ values

/// The SQL type name of a result column, from the wire type and flags.
fn type_name(c: &mysql_async::Column) -> String {
    use ColumnType::*;
    let flags = c.flags();
    let binary = c.character_set() == 63;
    let unsigned = flags.contains(ColumnFlags::UNSIGNED_FLAG);
    let base = match c.column_type() {
        MYSQL_TYPE_TINY => "tinyint",
        MYSQL_TYPE_SHORT => "smallint",
        MYSQL_TYPE_INT24 => "mediumint",
        MYSQL_TYPE_LONG => "int",
        MYSQL_TYPE_LONGLONG => "bigint",
        MYSQL_TYPE_DECIMAL | MYSQL_TYPE_NEWDECIMAL => "decimal",
        MYSQL_TYPE_FLOAT => "float",
        MYSQL_TYPE_DOUBLE => "double",
        MYSQL_TYPE_BIT => "bit",
        MYSQL_TYPE_YEAR => "year",
        MYSQL_TYPE_DATE | MYSQL_TYPE_NEWDATE => "date",
        MYSQL_TYPE_TIME | MYSQL_TYPE_TIME2 => "time",
        MYSQL_TYPE_DATETIME | MYSQL_TYPE_DATETIME2 => "datetime",
        MYSQL_TYPE_TIMESTAMP | MYSQL_TYPE_TIMESTAMP2 => "timestamp",
        MYSQL_TYPE_JSON => "json",
        MYSQL_TYPE_GEOMETRY => "geometry",
        MYSQL_TYPE_VECTOR => "vector",
        MYSQL_TYPE_ENUM => "enum",
        MYSQL_TYPE_SET => "set",
        MYSQL_TYPE_NULL => "null",
        MYSQL_TYPE_STRING if flags.contains(ColumnFlags::ENUM_FLAG) => "enum",
        MYSQL_TYPE_STRING if flags.contains(ColumnFlags::SET_FLAG) => "set",
        MYSQL_TYPE_STRING => {
            if binary {
                "binary"
            } else {
                "char"
            }
        }
        MYSQL_TYPE_VARCHAR | MYSQL_TYPE_VAR_STRING => {
            if binary {
                "varbinary"
            } else {
                "varchar"
            }
        }
        MYSQL_TYPE_TINY_BLOB | MYSQL_TYPE_MEDIUM_BLOB | MYSQL_TYPE_LONG_BLOB | MYSQL_TYPE_BLOB => {
            if binary {
                "blob"
            } else {
                "text"
            }
        }
        _ => "unknown",
    };
    if unsigned {
        format!("{base} unsigned")
    } else {
        base.to_owned()
    }
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(2 + b.len() * 2);
    s.push_str("\\x");
    for byte in b {
        s.push_str(&format!("{byte:02x}"));
    }
    s
}

/// A value as the grid shows it. Text-protocol values arrive as bytes in the
/// server's own format; binary columns become `\x…` hex like PostgreSQL's
/// bytea; binary-protocol values (bound parameters) are formatted the way
/// the text protocol would.
fn text_of(v: Option<&Value>, kind: TypeKind) -> Option<String> {
    match v? {
        Value::NULL => None,
        Value::Bytes(b) if kind == TypeKind::Bytes => Some(hex(b)),
        Value::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
        Value::Int(i) => Some(i.to_string()),
        Value::UInt(u) => Some(u.to_string()),
        Value::Float(f) => Some(f.to_string()),
        Value::Double(f) => Some(f.to_string()),
        Value::Date(y, m, d, h, mi, s, us) => {
            let mut out = format!("{y:04}-{m:02}-{d:02}");
            if (*h, *mi, *s, *us) != (0, 0, 0, 0) || kind == TypeKind::Date {
                out.push_str(&format!(" {h:02}:{mi:02}:{s:02}"));
                if *us > 0 {
                    out.push_str(&format!(".{us:06}"));
                }
            }
            Some(out)
        }
        Value::Time(neg, days, h, mi, s, us) => {
            let hours = *days * 24 + u32::from(*h);
            let mut out = format!("{}{hours:02}:{mi:02}:{s:02}", if *neg { "-" } else { "" });
            if *us > 0 {
                out.push_str(&format!(".{us:06}"));
            }
            Some(out)
        }
    }
}

/// Cell `i` as text. `BIT(n)` comes as big-endian bytes: shown as the
/// number, not as the characters of those codes.
fn row_text(row: &Row, i: usize, kind: TypeKind) -> Option<String> {
    let bit = row
        .columns_ref()
        .get(i)
        .is_some_and(|c| c.column_type() == ColumnType::MYSQL_TYPE_BIT);
    match row.as_ref(i) {
        Some(Value::Bytes(b)) if bit => Some(
            b.iter()
                .fold(0u64, |n, x| (n << 8) | u64::from(*x))
                .to_string(),
        ),
        v => text_of(v, kind),
    }
}

fn params_of(params: &[Option<String>]) -> Params {
    Params::Positional(
        params
            .iter()
            .map(|p| match p {
                Some(s) => Value::Bytes(s.clone().into_bytes()),
                None => Value::NULL,
            })
            .collect(),
    )
}

/// One catalog cell as text (catalog queries go over the text protocol).
fn cell(row: &Row, i: usize) -> Option<String> {
    text_of(row.as_ref(i), TypeKind::Text)
}

fn cell_s(row: &Row, i: usize) -> String {
    cell(row, i).unwrap_or_default()
}

/// An expression as `information_schema` prints it, as SQL again: MySQL
/// escapes its quotes (`_utf8mb4\\'x\\'`).
fn plain_expr(e: &str) -> String {
    if !e.contains("\\'") {
        return e.to_owned();
    }
    let mut out = String::with_capacity(e.len());
    let mut chars = e.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    out
}

// ------------------------------------------------------------------ driver

pub struct MysqlDriver {
    conn: Conn,
    _tunnel: Option<Tunnel>,
    /// How to open a second connection (for `KILL QUERY`).
    opts: Opts,
    /// X9: a stream-cut result left unread on `conn` (mysql_async keeps
    /// the pending result on the connection; the server waits on the socket).
    cursor: Option<MyCursor>,
    /// v0.2 security: `set_read_only(true)` is in effect (see `one_statement`).
    read_only: bool,
}

/// X9: what continuing an open result needs.
struct MyCursor {
    columns: Vec<Column>,
    /// Bound parameters went over the binary protocol.
    binary: bool,
    lookahead: Vec<Option<String>>,
}

/// X9: read up to `n` rows plus one look-ahead from the result pending on
/// `conn` (the one a stream-cut run left there).
async fn read_pending<P: mysql_async::prelude::Protocol>(
    conn: &mut Conn,
    kinds: &[TypeKind],
    mut rows: Vec<Vec<Option<String>>>,
    n: usize,
) -> DbResult<(Vec<Vec<Option<String>>>, Option<Vec<Option<String>>>)> {
    let mut result = mysql_async::QueryResult::<'_, 'static, P>::new(&mut *conn);
    while let Some(row) = result.next().await? {
        let c: Vec<Option<String>> = kinds
            .iter()
            .enumerate()
            .map(|(i, k)| row_text(&row, i, *k))
            .collect();
        if rows.len() < n {
            rows.push(c);
        } else {
            return Ok((rows, Some(c)));
        }
    }
    Ok((rows, None))
}

/// Connection options; TLS on or off.
fn options(info: &ConnectionInfo, host: &str, port: u16, tls: Option<SslOpts>) -> Opts {
    let mut b = OptsBuilder::default()
        .ip_or_hostname(host)
        .tcp_port(port)
        .user(Some(info.user.clone()))
        .pass(Some(info.password.clone()))
        .db_name(Some(info.database.clone()).filter(|d| !d.is_empty()))
        // A TCP connection to localhost, not the server's unix socket.
        .prefer_socket(false)
        // UPDATE reports the rows it matched, not only the ones it changed,
        // so a submit that writes an unchanged value still counts its row.
        .client_found_rows(true)
        .ssl_opts(tls)
        .connect_attribute("program_name", "dbreak");
    // X9: a stream-cut result waits on the socket until Fetch more; the
    // default `net_write_timeout` (60 s) would drop the connection under it.
    let mut init = vec!["SET SESSION net_write_timeout = 3600"];
    if info.read_only {
        init.push("SET SESSION TRANSACTION READ ONLY");
    }
    b = b.init(init);
    b.into()
}

async fn open(opts: Opts) -> DbResult<Conn> {
    match tokio::time::timeout(Duration::from_secs(10), Conn::new(opts)).await {
        Ok(r) => Ok(r?),
        Err(_) => bail!("connection timed out after 10 s"),
    }
}

/// TLS options for verify-full: the chain and the host name are checked;
/// through a tunnel the name checked is the source's host, not 127.0.0.1.
fn verify_full_tls(info: &ConnectionInfo, tunnelled: bool) -> SslOpts {
    let tls = SslOpts::default();
    if tunnelled {
        tls.with_danger_tls_hostname_override(Some(info.host.clone()))
    } else {
        tls
    }
}

async fn connect(info: &ConnectionInfo) -> DbResult<(Conn, Option<Tunnel>, Opts)> {
    // The tunnel is engine-agnostic: a local port forward to host:port.
    let tunnel = match &info.ssh {
        Some(ssh) => Some(crate::tunnel::open(ssh, &info.host, info.port).await?),
        None => None,
    };
    let (host, port) = match &tunnel {
        Some(t) => ("127.0.0.1".to_owned(), t.local_port),
        None => (info.host.clone(), info.port),
    };
    let lax = SslOpts::default()
        .with_danger_accept_invalid_certs(true)
        .with_danger_skip_domain_validation(true);
    let (conn, opts) = match info.ssl {
        SslMode::Disable => {
            let o = options(info, &host, port, None);
            (open(o.clone()).await?, o)
        }
        SslMode::Require => {
            let o = options(info, &host, port, Some(lax));
            (open(o.clone()).await?, o)
        }
        SslMode::VerifyFull => {
            // Through a tunnel the socket goes to 127.0.0.1; TLS still checks
            // the chain and the real server's name (review #4).
            let tls = verify_full_tls(info, tunnel.is_some());
            let o = options(info, &host, port, Some(tls));
            (open(o.clone()).await?, o)
        }
        SslMode::Prefer => {
            // TLS when the server offers it (MySQL 8 does, self-signed),
            // plain otherwise.
            let o = options(info, &host, port, Some(lax));
            match open(o.clone()).await {
                Ok(c) => (c, o),
                // Only a server without TLS gets a plain connection: any
                // other failure (a reset handshake, a wrong password) is
                // reported, never answered by sending the login in the clear.
                Err(e) if no_tls(&e) => {
                    tracing::info!("the server has no TLS; connecting without");
                    let o = options(info, &host, port, None);
                    (open(o.clone()).await?, o)
                }
                Err(e) => return Err(e),
            }
        }
    };
    Ok((conn, tunnel, opts))
}

/// The server's greeting does not offer TLS.
fn no_tls(e: &DriverError) -> bool {
    matches!(
        e,
        DriverError::Mysql(mysql_async::Error::Driver(
            mysql_async::DriverError::NoClientSslFlagFromServer
        ))
    )
}

impl MysqlDriver {
    pub async fn connect(info: &ConnectionInfo) -> DbResult<Self> {
        let (conn, tunnel, opts) = connect(info).await?;
        Ok(Self {
            conn,
            _tunnel: tunnel,
            opts,
            cursor: None,
            read_only: info.read_only,
        })
    }
}

/// X9: `KILL QUERY <id>` from a second connection, awaited (so it cannot
/// land on the next statement of the session), 10 s at most.
async fn kill_query_now(opts: Opts, id: u32) -> DbResult<()> {
    let kill = async {
        let mut c = Conn::new(opts).await?;
        c.query_drop(format!("KILL QUERY {id}")).await?;
        c.disconnect().await?;
        Ok(())
    };
    match tokio::time::timeout(Duration::from_secs(10), kill).await {
        Ok(r) => r,
        Err(_) => bail!("KILL QUERY timed out"),
    }
}

/// `KILL QUERY <id>` from a second connection (MySQL has no cancel packet).
fn kill_query(opts: Opts, id: u32) {
    crate::logging::spawn("mysql-kill-query", move || {
        if let Err(e) = crate::runtime().block_on(kill_query_now(opts, id)) {
            tracing::warn!("cancel failed: {e}");
        }
    });
}

/// v0.2 security: mysql_async turns on multi-statements and the text
/// protocol runs every statement in `sql`. DBreak's checks split with their
/// own lexer, which does not read `#` comments, `--` without a space or
/// backslash escapes the way MySQL does; so a read-only session first lets
/// the server prepare `sql`, which refuses more than one statement. A
/// statement MySQL cannot prepare (ER_UNSUPPORTED_PS) runs only when nothing
/// in it could be lexed differently ([`sql::plain_single`]).
async fn one_statement(conn: &mut Conn, sql: &str) -> DbResult<()> {
    const ER_UNSUPPORTED_PS: u16 = 1295;
    match conn.prep(sql).await {
        Ok(stmt) => {
            conn.close(stmt).await.log_warn("close the check statement");
            Ok(())
        }
        Err(mysql_async::Error::Server(e)) if e.code == ER_UNSUPPORTED_PS => {
            if dbreak_core::sql::plain_single(MYSQL.flavor(), sql) {
                Ok(())
            } else {
                bail!(
                    "refused: MySQL cannot check this statement on its own; in a read-only session write it without comments, `$` or backslashes"
                )
            }
        }
        Err(e) => Err(e.into()),
    }
}

async fn run(
    conn: &mut Conn,
    sql: &str,
    params: &[Option<String>],
    offset: usize,
    page_size: usize,
    mode: RunMode,
) -> DbResult<(RunOutcome, Option<MyCursor>)> {
    // X9: a Stream run of a read stops after the look-ahead row.
    let cut = mode == RunMode::Stream && MYSQL.is_read(sql);
    if params.is_empty() {
        let result = conn.query_iter(sql).await?;
        collect(result, offset, page_size, mode, cut, false).await
    } else {
        let result = conn.exec_iter(sql, params_of(params)).await?;
        collect(result, offset, page_size, mode, cut, true).await
    }
}

/// One page out of a result, whichever protocol carried it. With `cut`,
/// stops after `page_size` rows and one look-ahead and leaves the rest
/// pending on the connection.
async fn collect<P: mysql_async::prelude::Protocol>(
    mut result: mysql_async::QueryResult<'_, 'static, P>,
    offset: usize,
    page_size: usize,
    mode: RunMode,
    cut: bool,
    binary: bool,
) -> DbResult<(RunOutcome, Option<MyCursor>)> {
    let columns: Vec<Column> = result
        .columns_ref()
        .iter()
        .map(|c| Column::new(c.name_str(), type_name(c), &MYSQL))
        .collect();
    if columns.is_empty() {
        let n = result.affected_rows();
        result.drop_result().await?;
        return Ok((RunOutcome::Affected(n), None));
    }
    let kinds: Vec<TypeKind> = columns.iter().map(|c| c.kind).collect();
    let text = |row: &Row| -> Vec<Option<String>> {
        kinds
            .iter()
            .enumerate()
            .map(|(i, k)| row_text(row, i, *k))
            .collect()
    };
    if cut {
        let mut seen = 0usize;
        let mut kept: Vec<Vec<Option<String>>> = Vec::new();
        while let Some(row) = result.next().await? {
            seen += 1;
            if seen <= offset {
                continue;
            }
            if kept.len() < page_size.max(1) {
                kept.push(text(&row));
                continue;
            }
            // More rows exist: leave the rest pending on the connection.
            let lookahead = text(&row);
            drop(result);
            let page = cut_page(columns.clone(), kept, offset, page_size, true);
            let cursor = MyCursor {
                columns,
                binary,
                lookahead,
            };
            return Ok((RunOutcome::Rows(page), Some(cursor)));
        }
        result.drop_result().await?;
        return Ok((
            RunOutcome::Rows(cut_page(columns, kept, offset, page_size, false)),
            None,
        ));
    }
    let mut page = PageBuilder::new(offset, page_size, mode);
    while let Some(row) = result.next().await? {
        page.push(text(&row));
    }
    // A CALL can return several result sets; the first one is shown.
    result.drop_result().await?;
    Ok((RunOutcome::Rows(page.finish(columns)), None))
}

/// Referential rule words (`CASCADE`, `SET NULL`) → `pg_constraint` codes.
fn action_code(s: &str) -> String {
    match s.to_ascii_uppercase().as_str() {
        "RESTRICT" => "r",
        "CASCADE" => "c",
        "SET NULL" => "n",
        "SET DEFAULT" => "d",
        _ => "a",
    }
    .into()
}

/// Tables with their DDL from `SHOW CREATE TABLE`; above this many the DDL
/// view falls back to one generated from the catalog.
const SHOW_CREATE_MAX: usize = 300;

/// W2c: stored functions / procedures of the current database, with a
/// definition built from the catalog (no `SHOW CREATE`, which needs more
/// privileges than reading the schema).
async fn load_routines(conn: &mut Conn) -> DbResult<Vec<RoutineInfo>> {
    let rows: Vec<Row> = conn
        .query(
            "select r.routine_schema, r.routine_name, r.routine_type, \
               coalesce((select group_concat(concat(coalesce(p.parameter_mode, ''), ' ', \
                   p.parameter_name, ' ', p.dtd_identifier) order by p.ordinal_position separator ', ') \
                 from information_schema.parameters p \
                 where p.specific_schema = r.routine_schema and p.specific_name = r.specific_name \
                   and p.ordinal_position > 0), ''), \
               coalesce(r.dtd_identifier, ''), coalesce(r.routine_definition, '') \
             from information_schema.routines r \
             where r.routine_schema = coalesce(database(), r.routine_schema) \
               and r.routine_schema not in ('mysql', 'information_schema', 'performance_schema', 'sys') \
             order by 1, 2",
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let (schema, name, kind) = (cell_s(r, 0), cell_s(r, 1), cell_s(r, 2));
            let args = cell_s(r, 3).trim().to_owned();
            let returns = cell_s(r, 4);
            let ret = if kind == "FUNCTION" && !returns.is_empty() {
                format!(" returns {returns}")
            } else {
                String::new()
            };
            let definition = format!(
                "create {} {}.{}({args}){ret}\n{}",
                kind.to_ascii_lowercase(),
                MYSQL.quote_ident(&schema),
                MYSQL.quote_ident(&name),
                cell_s(r, 5)
            );
            RoutineInfo {
                schema,
                name,
                kind: RoutineKind::from_name(&kind),
                args,
                definition,
                table: String::new(),
            }
        })
        .chain(load_triggers(conn).await?)
        .collect())
}

/// `database()`: the schema the session is in, `None` when none is chosen
/// (X12: read as `Option<Option<_>>`; a plain `Option<String>` panics in
/// the row conversion on the NULL a session without a database returns).
async fn current_db(conn: &mut Conn) -> DbResult<Option<String>> {
    let v: Option<Option<String>> = conn.query_first("select database()").await?;
    Ok(v.flatten())
}

/// X12: the schemas a server source lists, without MySQL's own.
pub const SYSTEM_SCHEMAS: [&str; 4] = ["information_schema", "performance_schema", "mysql", "sys"];

/// X12: the databases (schemas) of the server, by name, without the
/// system ones ([`SYSTEM_SCHEMAS`]).
async fn list_databases(conn: &mut Conn) -> DbResult<Vec<DatabaseInfo>> {
    let current = current_db(conn).await?;
    let names: Vec<String> = conn
        .query(
            "select schema_name from information_schema.schemata \
             where schema_name not in \
             ('information_schema', 'performance_schema', 'mysql', 'sys') \
             order by schema_name",
        )
        .await?;
    Ok(names
        .into_iter()
        .filter(|n| !SYSTEM_SCHEMAS.iter().any(|s| s.eq_ignore_ascii_case(n)))
        .map(|name| DatabaseInfo {
            is_current: current.as_deref() == Some(name.as_str()),
            name,
            owner: None,
            comment: None,
        })
        .collect())
}

/// X6: triggers of the current database (definition built from
/// `information_schema.triggers`).
async fn load_triggers(conn: &mut Conn) -> DbResult<Vec<RoutineInfo>> {
    let rows: Vec<Row> = conn
        .query(
            "select trigger_schema, trigger_name, event_object_table, action_timing, \
               event_manipulation, action_statement \
             from information_schema.triggers \
             where trigger_schema = coalesce(database(), trigger_schema) \
               and trigger_schema not in ('mysql', 'information_schema', 'performance_schema', 'sys') \
             order by 1, 3, 2",
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let (schema, name, table) = (cell_s(r, 0), cell_s(r, 1), cell_s(r, 2));
            let definition = format!(
                "create trigger {} {} {} on {}.{} for each row\n{};",
                MYSQL.quote_ident(&name),
                cell_s(r, 3).to_ascii_lowercase(),
                cell_s(r, 4).to_ascii_lowercase(),
                MYSQL.quote_ident(&schema),
                MYSQL.quote_ident(&table),
                cell_s(r, 5)
            );
            RoutineInfo {
                schema,
                name,
                kind: RoutineKind::Trigger,
                args: String::new(),
                definition,
                table,
            }
        })
        .collect())
}

async fn load_schema(conn: &mut Conn) -> DbResult<Vec<TableInfo>> {
    // The chosen database, or every user schema when none is set.
    let db = current_db(conn).await?;
    let filter = |col: &str| match &db {
        Some(d) => format!("{col} = {}", MYSQL.literal(Some(d))),
        None => {
            format!("{col} not in ('mysql', 'information_schema', 'performance_schema', 'sys')")
        }
    };

    let mut tables: Vec<TableInfo> = Vec::new();
    let mut at: HashMap<(String, String), usize> = HashMap::new();
    let rows: Vec<Row> = conn
        .query(format!(
            "select table_schema, table_name, table_type, table_rows, table_comment \
             from information_schema.tables where {} order by table_schema, table_name",
            filter("table_schema")
        ))
        .await?;
    for (i, r) in rows.iter().enumerate() {
        let schema = cell_s(r, 0);
        let name = cell_s(r, 1);
        let kind = match cell_s(r, 2).as_str() {
            "VIEW" => "VIEW",
            "SYSTEM VIEW" => "VIEW",
            _ => "TABLE",
        };
        at.insert((schema.clone(), name.clone()), tables.len());
        tables.push(TableInfo {
            oid: i as u32 + 1,
            schema,
            name,
            kind: kind.into(),
            comment: cell(r, 4).filter(|c| !c.is_empty()),
            // InnoDB's estimate (exact for MyISAM); views have none.
            row_estimate: if kind == "TABLE" {
                cell(r, 3).and_then(|n| n.parse().ok())
            } else {
                None
            },
            ..Default::default()
        });
    }

    let rows: Vec<Row> = conn
        .query(format!(
            "select c.table_schema, c.table_name, c.column_name, c.column_type, c.is_nullable, \
             c.column_key, c.column_default, c.extra, c.column_comment, \
             c.generation_expression, \
             if(c.collation_name = t.table_collation, null, c.collation_name) \
             from information_schema.columns c \
             join information_schema.tables t \
               on t.table_schema = c.table_schema and t.table_name = c.table_name \
             where {} \
             order by c.table_schema, c.table_name, c.ordinal_position",
            filter("c.table_schema")
        ))
        .await?;
    for r in &rows {
        let Some(&ti) = at.get(&(cell_s(r, 0), cell_s(r, 1))) else {
            continue;
        };
        let extra = cell_s(r, 7).to_ascii_lowercase();
        let by_expression = extra.contains("default_generated");
        let generated = !by_expression && extra.contains("generated")
            || extra.contains("virtual")
            || extra.contains("persistent");
        let default = if generated {
            cell(r, 9).filter(|e| !e.is_empty()).map(|e| plain_expr(&e))
        } else {
            cell(r, 6).map(|v| {
                // `uuid()` as a default needs its parentheses; without them
                // it reads as the text 'uuid()'.
                let now = v.to_ascii_lowercase().starts_with("current_timestamp");
                if by_expression && !now && !v.starts_with('(') {
                    format!("({})", plain_expr(&v))
                } else {
                    v
                }
            })
        };
        let mut attrs = Vec::new();
        if let Some(c) = cell(r, 10).filter(|c| !c.is_empty()) {
            attrs.push(format!("collate {c}"));
        }
        if let Some(i) = extra.find("on update ") {
            let word = |s: &str| s.split_whitespace().next().unwrap_or_default().to_owned();
            attrs.push(format!("on update {}", word(&extra[i + 10..])));
        }
        if extra.contains("invisible") {
            attrs.push("invisible".to_owned());
        }
        tables[ti].columns.push(ColumnInfo {
            name: cell_s(r, 2),
            data_type: cell_s(r, 3),
            nullable: cell_s(r, 4) == "YES",
            is_pk: cell_s(r, 5) == "PRI",
            has_default: default.is_some() || extra.contains("auto_increment") || generated,
            default,
            identity: if extra.contains("auto_increment") {
                "d".into()
            } else {
                String::new()
            },
            generated: match generated {
                false => String::new(),
                true if extra.contains("virtual") => "v".into(),
                true => "s".into(),
            },
            comment: cell(r, 8).filter(|c| !c.is_empty()),
            attrs,
        });
    }

    // Keys: constraint kinds, their columns in order, FK rules, check clauses.
    let kinds: Vec<Row> = conn
        .query(format!(
            "select table_schema, table_name, constraint_name, constraint_type \
             from information_schema.table_constraints where {} \
             order by table_schema, table_name, constraint_name",
            filter("table_schema")
        ))
        .await?;
    let parts: Vec<Row> = conn
        .query(format!(
            "select table_schema, table_name, constraint_name, column_name, \
             referenced_table_schema, referenced_table_name, referenced_column_name \
             from information_schema.key_column_usage where {} \
             order by table_schema, table_name, constraint_name, ordinal_position",
            filter("table_schema")
        ))
        .await?;
    let rules: Vec<Row> = conn
        .query(format!(
            "select constraint_schema, table_name, constraint_name, update_rule, delete_rule \
             from information_schema.referential_constraints where {}",
            filter("constraint_schema")
        ))
        .await?;
    // information_schema.check_constraints exists from MySQL 8.0.16 / MariaDB 10.2.
    let checks: Vec<Row> = conn
        .query(format!(
            "select constraint_schema, constraint_name, check_clause \
             from information_schema.check_constraints where {}",
            filter("constraint_schema")
        ))
        .await
        .unwrap_or_default();
    type Key = (String, String, String);
    /// Constrained columns, referenced (schema, table), referenced columns.
    type Parts = (Vec<String>, Option<(String, String)>, Vec<String>);
    let mut cols: HashMap<Key, Parts> = HashMap::new();
    for r in &parts {
        let e = cols
            .entry((cell_s(r, 0), cell_s(r, 1), cell_s(r, 2)))
            .or_default();
        e.0.push(cell_s(r, 3));
        if let (Some(s), Some(t)) = (cell(r, 4), cell(r, 5)) {
            e.1 = Some((s, t));
        }
        if let Some(c) = cell(r, 6) {
            e.2.push(c);
        }
    }
    let rule_of: HashMap<Key, (String, String)> = rules
        .iter()
        .map(|r| {
            (
                (cell_s(r, 0), cell_s(r, 1), cell_s(r, 2)),
                (cell_s(r, 3), cell_s(r, 4)),
            )
        })
        .collect();
    let check_of: HashMap<(String, String), String> = checks
        .iter()
        .map(|r| ((cell_s(r, 0), cell_s(r, 1)), cell_s(r, 2)))
        .collect();
    let q = |s: &str| MYSQL.quote_ident(s);
    let list = |c: &[String]| c.iter().map(|x| q(x)).collect::<Vec<_>>().join(", ");
    for r in &kinds {
        let key = (cell_s(r, 0), cell_s(r, 1), cell_s(r, 2));
        let Some(&ti) = at.get(&(key.0.clone(), key.1.clone())) else {
            continue;
        };
        let (columns, ref_table, ref_columns) = cols.get(&key).cloned().unwrap_or_default();
        let mut k = ConstraintInfo {
            name: key.2.clone(),
            columns,
            ..Default::default()
        };
        match cell_s(r, 3).as_str() {
            "PRIMARY KEY" => {
                k.kind = ConstraintKind::Primary;
                k.definition = format!("PRIMARY KEY ({})", list(&k.columns));
            }
            "UNIQUE" => {
                k.kind = ConstraintKind::Unique;
                k.definition = format!("UNIQUE ({})", list(&k.columns));
            }
            "FOREIGN KEY" => {
                let (upd, del) = rule_of.get(&key).cloned().unwrap_or_default();
                k.kind = ConstraintKind::Foreign;
                k.on_update = action_code(&upd);
                k.on_delete = action_code(&del);
                let target = ref_table
                    .as_ref()
                    .map(|(s, t)| {
                        if *s == key.0 {
                            q(t)
                        } else {
                            format!("{}.{}", q(s), q(t))
                        }
                    })
                    .unwrap_or_default();
                let mut def = format!(
                    "FOREIGN KEY ({}) REFERENCES {target} ({})",
                    list(&k.columns),
                    list(&ref_columns)
                );
                if k.on_delete != "a" {
                    def.push_str(&format!(" ON DELETE {}", del.to_uppercase()));
                }
                if k.on_update != "a" {
                    def.push_str(&format!(" ON UPDATE {}", upd.to_uppercase()));
                }
                k.definition = def;
                k.ref_table = ref_table;
                k.ref_columns = ref_columns;
            }
            "CHECK" => {
                k.kind = ConstraintKind::Check;
                let clause = check_of
                    .get(&(key.0.clone(), key.2.clone()))
                    .cloned()
                    .unwrap_or_default();
                k.definition = format!("CHECK ({clause})");
            }
            _ => continue,
        }
        tables[ti].constraints.push(k);
    }

    let rows: Vec<Row> = conn
        .query(format!(
            // `*`: the `expression` of a functional key part is a column of
            // MySQL 8.0.13+ only (MariaDB and older servers have no such parts).
            "select s.table_schema, s.table_name, s.index_name, s.non_unique, s.column_name, \
             s.index_type, s.sub_part, s.collation, s.* \
             from information_schema.statistics s where {} \
             order by s.table_schema, s.table_name, s.index_name, s.seq_in_index",
            filter("s.table_schema")
        ))
        .await?;
    let expression_at = rows.first().and_then(|r| {
        r.columns_ref()
            .iter()
            .position(|c| c.name_str().eq_ignore_ascii_case("expression"))
    });
    // Key parts as SQL, per (table, index): `a(10)`, `(lower(b)) desc`.
    let mut key_parts: HashMap<(usize, String), Vec<String>> = HashMap::new();
    for r in &rows {
        let Some(&ti) = at.get(&(cell_s(r, 0), cell_s(r, 1))) else {
            continue;
        };
        let name = cell_s(r, 2);
        let column = cell(r, 4);
        let mut part = match &column {
            Some(c) => q(c),
            None => {
                let e = expression_at.and_then(|i| cell(r, i)).unwrap_or_default();
                format!("({})", plain_expr(&e))
            }
        };
        let kind = cell_s(r, 5).to_ascii_lowercase();
        if let Some(n) = cell(r, 6).filter(|_| kind != "spatial") {
            part.push_str(&format!("({n})"));
        }
        if cell_s(r, 7) == "D" {
            part.push_str(" desc");
        }
        key_parts.entry((ti, name.clone())).or_default().push(part);
        let t = &mut tables[ti];
        let pos = match t.indexes.iter().position(|i| i.name == name) {
            Some(p) => p,
            None => {
                t.indexes.push(IndexInfo {
                    primary: name == "PRIMARY",
                    unique: cell_s(r, 3) == "0",
                    name: name.clone(),
                    definition: cell_s(r, 5),
                    columns: Vec::new(),
                });
                t.indexes.len() - 1
            }
        };
        // Functional key parts have no column name.
        if let Some(c) = column {
            t.indexes[pos].columns.push(c);
        }
    }
    for (ti, t) in tables.iter_mut().enumerate() {
        let table = q(&t.name);
        for i in &mut t.indexes {
            let kind = std::mem::take(&mut i.definition).to_ascii_lowercase();
            let parts = key_parts
                .remove(&(ti, i.name.clone()))
                .unwrap_or_default()
                .join(", ");
            // Full-text and spatial are kinds of index, not methods.
            let special = kind == "fulltext" || kind == "spatial";
            i.definition = format!(
                "create {}{}index {} on {table} ({parts}){}",
                if i.unique { "unique " } else { "" },
                if special {
                    format!("{kind} ")
                } else {
                    String::new()
                },
                q(&i.name),
                if special {
                    String::new()
                } else {
                    format!(" using {kind}")
                },
            );
        }
    }

    // The server's own DDL (and the view text) — one round trip per object.
    if tables.len() <= SHOW_CREATE_MAX {
        for t in &mut tables {
            let target = format!("{}.{}", q(&t.schema), q(&t.name));
            let verb = if t.kind == "VIEW" { "view" } else { "table" };
            let row: Option<Row> = conn
                .query_first(format!("show create {verb} {target}"))
                .await
                .unwrap_or(None);
            if let Some(text) = row.as_ref().and_then(|r| cell(r, 1)) {
                if t.kind == "VIEW" {
                    t.view_def = Some(text.clone());
                }
                t.ddl = Some(format!("{text};\n"));
            }
        }
    }
    Ok(tables)
}

async fn export(
    conn: &mut Conn,
    opts: &Opts,
    job: ExportJob,
    progress: &dyn Fn(usize),
) -> DbResult<(usize, bool)> {
    use std::io::Write;
    use std::sync::atomic::Ordering;
    let sql = job.sql.trim().trim_end_matches(';');
    let id = conn.id();
    let mut result = conn.query_iter(sql).await?;
    let columns: Vec<Column> = result
        .columns_ref()
        .iter()
        .map(|c| Column::new(c.name_str(), type_name(c), &MYSQL))
        .collect();
    let kinds: Vec<TypeKind> = columns.iter().map(|c| c.kind).collect();
    if let Some(dir) = job.path.parent() {
        std::fs::create_dir_all(dir).map_err(DriverError::LocalFile)?;
    }
    let mut file =
        std::io::BufWriter::new(create_export_file(&job.path).map_err(DriverError::LocalFile)?);
    let (mut writer, head) =
        crate::export::Writer::start_with(&MYSQL, job.format.clone(), job.opts.clone(), columns)
            .map_err(DriverError::msg)?;
    file.write_all(head.as_bytes())
        .map_err(DriverError::LocalFile)?;
    let mut batch: Vec<Vec<Option<String>>> = Vec::new();
    let mut cancelled = false;
    // Rows stream as they arrive (no client-side buffering of the result).
    let mut failed = None;
    while let Some(row) = result.next().await? {
        batch.push(
            kinds
                .iter()
                .enumerate()
                .map(|(i, k)| row_text(&row, i, *k))
                .collect(),
        );
        if batch.len() >= job.fetch.max(1) {
            if let Err(e) = file.write_all(writer.chunk(&batch).as_bytes()) {
                failed = Some(e);
                break;
            }
            batch.clear();
            progress(writer.rows());
            if job.cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
        }
    }
    if cancelled || failed.is_some() {
        // Stop the server and wait until it said so (a late KILL would hit
        // the session's next statement), then drain what is left, which
        // ends with an error.
        kill_query_now(opts.clone(), id)
            .await
            .log_warn("stop the statement of an ended export");
        result
            .drop_result()
            .await
            .log_debug("drain an ended export");
        if let Some(e) = failed {
            return Err(DriverError::LocalFile(e));
        }
    } else {
        result.drop_result().await?;
        if !batch.is_empty() {
            file.write_all(writer.chunk(&batch).as_bytes())
                .map_err(DriverError::LocalFile)?;
            progress(writer.rows());
        }
    }
    file.write_all(&writer.finish_bytes().map_err(DriverError::msg)?)
        .map_err(DriverError::LocalFile)?;
    file.flush().map_err(DriverError::LocalFile)?;
    Ok((writer.rows(), cancelled))
}

impl Driver for MysqlDriver {
    fn dialect(&self) -> &'static dyn Dialect {
        &MYSQL
    }
    fn load_schema(&mut self) -> DbFuture<'_, Vec<TableInfo>> {
        Box::pin(load_schema(&mut self.conn))
    }
    fn run<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Option<String>],
        offset: usize,
        page_size: usize,
        mode: RunMode,
    ) -> DbFuture<'a, RunOutcome> {
        Box::pin(async move {
            self.cursor = None;
            if self.read_only {
                one_statement(&mut self.conn, sql).await?;
            }
            let (outcome, cursor) =
                run(&mut self.conn, sql, params, offset, page_size, mode).await?;
            self.cursor = cursor;
            Ok(outcome)
        })
    }
    fn fetch_more(&mut self, offset: usize, page_size: usize) -> DbFuture<'_, Page> {
        Box::pin(async move {
            let Some(mut c) = self.cursor.take() else {
                bail!("no open result on this session");
            };
            let kinds: Vec<TypeKind> = c.columns.iter().map(|x| x.kind).collect();
            let first = vec![std::mem::take(&mut c.lookahead)];
            let n = page_size.max(1);
            let (rows, next) = if c.binary {
                read_pending::<mysql_async::BinaryProtocol>(&mut self.conn, &kinds, first, n)
                    .await?
            } else {
                read_pending::<mysql_async::TextProtocol>(&mut self.conn, &kinds, first, n).await?
            };
            let more = next.is_some();
            let page = cut_page(c.columns.clone(), rows, offset, page_size, more);
            if let Some(l) = next {
                c.lookahead = l;
                self.cursor = Some(c);
            }
            Ok(page)
        })
    }
    /// `KILL QUERY` from a second connection, awaited, then the rows
    /// already on the wire are read and dropped. Only the statement stops:
    /// an open transaction stays open (MySQL rolls back the statement only).
    fn close_cursor(&mut self, _in_tx: bool) -> DbFuture<'_, CursorEnd> {
        Box::pin(async move {
            let Some(c) = self.cursor.take() else {
                return Ok(CursorEnd::None);
            };
            let killed = kill_query_now(self.opts.clone(), self.conn.id()).await;
            if let Err(e) = &killed {
                tracing::warn!("KILL QUERY failed ({e}); reading the rest instead");
            }
            let drained = if c.binary {
                mysql_async::QueryResult::<'_, 'static, mysql_async::BinaryProtocol>::new(
                    &mut self.conn,
                )
                .drop_result()
                .await
            } else {
                mysql_async::QueryResult::<'_, 'static, mysql_async::TextProtocol>::new(
                    &mut self.conn,
                )
                .drop_result()
                .await
            };
            Ok(match drained {
                // 1317: "Query execution was interrupted".
                Err(mysql_async::Error::Server(e)) if e.code == 1317 => CursorEnd::Cancelled,
                Err(e) => {
                    tracing::warn!("closing the open result: {e}");
                    CursorEnd::Cancelled
                }
                Ok(()) => CursorEnd::Finished,
            })
        })
    }
    fn has_cursor(&self) -> bool {
        self.cursor.is_some()
    }
    fn batch<'a>(&'a mut self, sql: &'a str) -> DbFuture<'a, ()> {
        Box::pin(async move { Ok(self.conn.query_drop(sql).await?) })
    }
    fn execute_dml<'a>(&'a mut self, d: &'a Dml) -> DbFuture<'a, u64> {
        Box::pin(async move {
            self.conn.exec_drop(&d.sql, params_of(&d.params)).await?;
            Ok(self.conn.affected_rows())
        })
    }
    /// `SET SESSION TRANSACTION READ ONLY`: every later statement and
    /// transaction of the session refuses writes (ERROR 1792).
    fn set_read_only(&mut self, on: bool) -> DbFuture<'_, ()> {
        Box::pin(async move {
            let mode = if on { "READ ONLY" } else { "READ WRITE" };
            self.conn
                .query_drop(format!("SET SESSION TRANSACTION {mode}"))
                .await?;
            self.read_only = on;
            Ok(())
        })
    }
    fn export<'a>(
        &'a mut self,
        job: ExportJob,
        _in_tx: bool,
        progress: &'a dyn Fn(usize),
    ) -> DbFuture<'a, (usize, bool)> {
        Box::pin(async move {
            if self.read_only {
                one_statement(&mut self.conn, job.sql.trim().trim_end_matches(';')).await?;
            }
            export(&mut self.conn, &self.opts, job, progress).await
        })
    }
    /// Review H5: the server says it in the status flags of its OK packets;
    /// a ping (the cheapest one) always brings a fresh answer.
    fn in_transaction(&mut self) -> DbFuture<'_, Option<bool>> {
        Box::pin(async move {
            self.conn.ping().await?;
            Ok(self.conn.last_ok_packet().map(|p| {
                p.status_flags()
                    .contains(StatusFlags::SERVER_STATUS_IN_TRANS)
            }))
        })
    }
    fn list_databases(&mut self) -> DbFuture<'_, Vec<DatabaseInfo>> {
        Box::pin(list_databases(&mut self.conn))
    }

    fn load_routines(&mut self) -> DbFuture<'_, Vec<RoutineInfo>> {
        Box::pin(load_routines(&mut self.conn))
    }
    fn canceller(&self) -> Option<Canceller> {
        let opts = self.opts.clone();
        let id = self.conn.id();
        Some(Arc::new(move || kill_query(opts.clone(), id)))
    }
}

/// "Test connection" for MySQL / MariaDB (see [`super::test_connection`]).
pub fn test_connection(info: &ConnectionInfo) -> DbResult<ConnTest> {
    crate::runtime().block_on(async {
        let started = Instant::now();
        let (mut conn, _tunnel, _) = connect(info).await?;
        let connect_ms = started.elapsed().as_millis();
        let t = Instant::now();
        let v: Option<String> = conn.query_first("select version()").await?;
        let ping_ms = t.elapsed().as_millis();
        let server = if info.server_level() {
            Some(ServerTest {
                via: None,
                databases: list_databases(&mut conn).await?.len(),
            })
        } else {
            None
        };
        conn.disconnect()
            .await
            .log_debug("disconnect after the connection test");
        Ok(ConnTest {
            version: version_label(&v.unwrap_or_default()),
            connect_ms,
            ping_ms,
            server,
        })
    })
}

/// `8.4.3` → `MySQL 8.4.3`; `10.11.6-MariaDB-1:10.11…` → `MariaDB 10.11.6`.
fn version_label(v: &str) -> String {
    let num = v.split('-').next().unwrap_or(v);
    if v.to_ascii_lowercase().contains("mariadb") {
        format!("MariaDB {num}")
    } else {
        format!("MySQL {num}")
    }
}

/// The server's error code, SQLSTATE and message.
pub fn describe(e: &DriverError) -> Option<String> {
    let DriverError::Mysql(e) = e else {
        return None;
    };
    match e {
        mysql_async::Error::Server(s) => Some(format!("[{} {}] {}", s.code, s.state, s.message)),
        other => Some(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review #4: verify-full through a tunnel checks the real host name.
    #[test]
    fn verify_full_checks_the_server_name_through_a_tunnel() {
        let info = ConnectionInfo {
            host: "db.example.com".into(),
            ..Default::default()
        };
        let direct = verify_full_tls(&info, false);
        assert!(!direct.skip_domain_validation());
        assert_eq!(direct.tls_hostname_override(), None);
        let tunnelled = verify_full_tls(&info, true);
        assert!(!tunnelled.skip_domain_validation());
        assert!(!tunnelled.accept_invalid_certs());
        assert_eq!(tunnelled.tls_hostname_override(), Some("db.example.com"));
    }

    /// Review G-2: only a server without TLS falls back to a plain login.
    #[test]
    fn prefer_goes_plain_only_when_the_server_has_no_tls() {
        assert!(no_tls(&DriverError::Mysql(
            mysql_async::DriverError::NoClientSslFlagFromServer.into()
        )));
        assert!(!no_tls(&DriverError::Mysql(
            mysql_async::DriverError::ConnectionClosed.into()
        )));
        assert!(!no_tls(&err!("anything else")));
    }

    #[test]
    fn mysql_values_format_like_the_text_protocol() {
        let date = Value::Date(2026, 12, 5, 0, 0, 0, 0);
        assert_eq!(
            text_of(Some(&date), TypeKind::Text).as_deref(),
            Some("2026-12-05")
        );
        let ts = Value::Date(2026, 12, 5, 8, 30, 1, 250);
        assert_eq!(
            text_of(Some(&ts), TypeKind::Date).as_deref(),
            Some("2026-12-05 08:30:01.000250")
        );
        let t = Value::Time(true, 1, 2, 3, 4, 0);
        assert_eq!(
            text_of(Some(&t), TypeKind::Date).as_deref(),
            Some("-26:03:04")
        );
        let b = Value::Bytes(vec![0xde, 0xad]);
        assert_eq!(
            text_of(Some(&b), TypeKind::Bytes).as_deref(),
            Some("\\xdead")
        );
        assert_eq!(text_of(Some(&Value::NULL), TypeKind::Text), None);
        assert_eq!(version_label("8.4.3"), "MySQL 8.4.3");
        assert_eq!(
            version_label("10.11.6-MariaDB-0+deb12u1"),
            "MariaDB 10.11.6"
        );
    }
}
