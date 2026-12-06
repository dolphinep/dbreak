//! MySQL / MariaDB driver on mysql_async: connect (TLS via native-tls, the
//! same SSH tunnel as PostgreSQL, read-only sessions), information_schema
//! introspection, paging, submit, streamed export and `KILL QUERY` cancel.
//!
//! Statements without parameters go over the text protocol (`COM_QUERY`), so
//! the server's own formatting reaches the grid; `:name` parameters bind as
//! `?` over the binary protocol.

use std::collections::HashMap;
use std::time::Instant;

use mysql_async::consts::{ColumnFlags, ColumnType};
use mysql_async::prelude::Queryable;
use mysql_async::{Conn, Opts, OptsBuilder, Params, Row, SslOpts, Value};

use super::*;
use crate::logging::LogErr;
use crate::tunnel::Tunnel;

// ------------------------------------------------------------------ dialect

pub struct Mysql;
pub static MYSQL: Mysql = Mysql;

/// MySQL keywords for completion (the common list plus its own words).
const KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "and",
    "or",
    "not",
    "in",
    "is",
    "null",
    "as",
    "join",
    "left",
    "right",
    "inner",
    "cross",
    "straight_join",
    "on",
    "using",
    "group by",
    "order by",
    "limit",
    "offset",
    "insert into",
    "insert ignore into",
    "replace into",
    "on duplicate key update",
    "values",
    "update",
    "set",
    "delete from",
    "create table",
    "create index",
    "drop table",
    "alter table",
    "truncate table",
    "with",
    "recursive",
    "distinct",
    "having",
    "union",
    "case",
    "when",
    "then",
    "else",
    "end",
    "like",
    "regexp",
    "between",
    "exists",
    "true",
    "false",
    "begin",
    "start transaction",
    "commit",
    "rollback",
    "explain",
    "explain format=json",
    "explain analyze",
    "show tables",
    "show create table",
    "show processlist",
    "show variables like",
    "describe",
    "use",
    "auto_increment",
    "primary key",
    "foreign key",
    "references",
    "default",
    "engine=InnoDB",
    "unsigned",
    "count(*)",
    "ifnull",
    "coalesce",
    "now()",
    "date_format",
    "json_extract",
    "json_object",
    "group_concat",
];

/// Reserved words that are likely column / table names and must be quoted.
const RESERVED: &[&str] = &[
    "add",
    "all",
    "alter",
    "and",
    "as",
    "asc",
    "between",
    "by",
    "case",
    "change",
    "check",
    "column",
    "condition",
    "constraint",
    "create",
    "cross",
    "database",
    "default",
    "delete",
    "desc",
    "describe",
    "distinct",
    "drop",
    "else",
    "exists",
    "explain",
    "fetch",
    "for",
    "foreign",
    "from",
    "function",
    "generated",
    "grant",
    "group",
    "groups",
    "having",
    "in",
    "index",
    "inner",
    "insert",
    "interval",
    "into",
    "is",
    "join",
    "key",
    "keys",
    "kill",
    "lead",
    "left",
    "like",
    "limit",
    "lines",
    "load",
    "lock",
    "match",
    "not",
    "null",
    "of",
    "on",
    "option",
    "or",
    "order",
    "outer",
    "partition",
    "primary",
    "range",
    "rank",
    "read",
    "references",
    "rename",
    "repeat",
    "replace",
    "require",
    "right",
    "row",
    "rows",
    "schema",
    "select",
    "set",
    "show",
    "signal",
    "table",
    "then",
    "to",
    "trigger",
    "union",
    "unique",
    "update",
    "usage",
    "use",
    "using",
    "values",
    "when",
    "where",
    "window",
    "with",
    "write",
];

impl Dialect for Mysql {
    fn engine(&self) -> Engine {
        Engine::Mysql
    }
    fn name(&self) -> &'static str {
        "MySQL"
    }
    /// Backticks, only when needed: other characters than `[a-z0-9_$]`, a
    /// leading digit, or a reserved word.
    fn quote_ident(&self, s: &str) -> String {
        let plain = !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '$')
            && !s.starts_with(|c: char| c.is_ascii_digit())
            && !RESERVED.contains(&s);
        if plain {
            s.to_owned()
        } else {
            format!("`{}`", s.replace('`', "``"))
        }
    }
    fn quote_name(&self, s: &str) -> String {
        let q = self.quote_ident(s);
        if q == s && crate::sql::is_reserved(s) {
            format!("`{s}`")
        } else {
            q
        }
    }
    fn transactional_ddl(&self) -> bool {
        false
    }
    /// MySQL treats `\` as an escape in string literals (unless
    /// NO_BACKSLASH_ESCAPES), so both the quote and the backslash are doubled.
    fn literal(&self, v: Option<&str>) -> String {
        match v {
            None => "null".into(),
            Some(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "''")),
        }
    }
    fn placeholder(&self, _n: usize) -> String {
        "?".into()
    }
    fn kind_of(&self, type_name: &str) -> TypeKind {
        let t = type_name.to_ascii_lowercase();
        let base = t.split(['(', ' ']).next().unwrap_or("");
        match base {
            "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "bigint" | "decimal"
            | "numeric" | "float" | "double" | "real" | "year" | "bit" => TypeKind::Number,
            "date" | "datetime" | "timestamp" | "time" => TypeKind::Date,
            "json" => TypeKind::Json,
            "bool" | "boolean" => TypeKind::Bool,
            "binary" | "varbinary" | "blob" | "tinyblob" | "mediumblob" | "longblob"
            | "geometry" | "point" | "linestring" | "polygon" | "vector" => TypeKind::Bytes,
            _ => TypeKind::Text,
        }
    }
    fn keywords(&self) -> &'static [&'static str] {
        KEYWORDS
    }
    fn is_read(&self, sql: &str) -> bool {
        let lower = sql.trim_start().to_ascii_lowercase();
        let first = lower.split_whitespace().next().unwrap_or("");
        if matches!(first, "describe" | "desc" | "use" | "help") {
            return true;
        }
        // SET GLOBAL / PERSIST change the server for everyone.
        if first == "set" {
            let second = lower.split_whitespace().nth(1).unwrap_or("");
            return !matches!(second, "global" | "persist" | "persist_only" | "password")
                && !lower.contains("@@global");
        }
        crate::sql::classify(sql) == crate::sql::Access::Read
    }
    /// FORMAT=JSON for the estimate; ANALYZE (8.0.18+) runs the statement and
    /// returns the indented tree with actual rows and times.
    fn explain(&self, sql: &str, analyze: bool) -> Option<String> {
        Some(if analyze {
            format!("explain analyze {sql}")
        } else {
            format!("explain format=json {sql}")
        })
    }
    fn distinct_from(&self, col: &str, lit: &str) -> String {
        format!("not ({col} <=> {lit})")
    }
    fn text_like(&self, col: &str, pattern: &str, negate: bool) -> String {
        let not = if negate { "not " } else { "" };
        format!("cast({col} as char) {not}like {pattern}")
    }
    fn regex_match(&self, col: &str, pattern: &str) -> Option<String> {
        Some(format!("cast({col} as char) regexp {pattern}"))
    }
    fn comparable(&self, type_name: &str) -> bool {
        !matches!(self.kind_of(type_name), TypeKind::Json | TypeKind::Bytes)
            || type_name.starts_with("varbinary")
            || type_name.starts_with("binary")
    }
    fn binds_parameters(&self) -> bool {
        true
    }
    fn ddl_note(&self) -> &'static str {
        "as returned by MySQL (SHOW CREATE TABLE / SHOW CREATE VIEW)"
    }
}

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

// ------------------------------------------------------------------ driver

pub struct MysqlDriver {
    conn: Conn,
    _tunnel: Option<Tunnel>,
    /// How to open a second connection (for `KILL QUERY`).
    opts: Opts,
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
    if info.read_only {
        b = b.init(vec!["SET SESSION TRANSACTION READ ONLY"]);
    }
    b.into()
}

async fn open(info: &ConnectionInfo, opts: Opts) -> anyhow::Result<Conn> {
    let _ = info;
    match tokio::time::timeout(std::time::Duration::from_secs(10), Conn::new(opts)).await {
        Ok(r) => Ok(r?),
        Err(_) => anyhow::bail!("connection timed out after 10 s"),
    }
}

async fn connect(info: &ConnectionInfo) -> anyhow::Result<(Conn, Option<Tunnel>, Opts)> {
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
            (open(info, o.clone()).await?, o)
        }
        SslMode::Require => {
            let o = options(info, &host, port, Some(lax));
            (open(info, o.clone()).await?, o)
        }
        SslMode::VerifyFull => {
            // Through a tunnel the TLS peer is 127.0.0.1; check the chain only.
            let tls = SslOpts::default().with_danger_skip_domain_validation(tunnel.is_some());
            let o = options(info, &host, port, Some(tls));
            (open(info, o.clone()).await?, o)
        }
        SslMode::Prefer => {
            // TLS when the server offers it (MySQL 8 does, self-signed),
            // plain otherwise.
            let o = options(info, &host, port, Some(lax));
            match open(info, o.clone()).await {
                Ok(c) => (c, o),
                Err(e) => {
                    tracing::info!("TLS not available ({e}); connecting without");
                    let o = options(info, &host, port, None);
                    (open(info, o.clone()).await?, o)
                }
            }
        }
    };
    Ok((conn, tunnel, opts))
}

impl MysqlDriver {
    pub async fn connect(info: &ConnectionInfo) -> anyhow::Result<Self> {
        let (conn, tunnel, opts) = connect(info).await?;
        Ok(Self {
            conn,
            _tunnel: tunnel,
            opts,
        })
    }
}

/// `KILL QUERY <id>` from a second connection (MySQL has no cancel packet).
fn kill_query(opts: Opts, id: u32) {
    crate::logging::spawn("mysql-kill-query", move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        let r: anyhow::Result<()> = rt.block_on(async {
            let mut c = Conn::new(opts).await?;
            c.query_drop(format!("KILL QUERY {id}")).await?;
            c.disconnect().await?;
            Ok(())
        });
        if let Err(e) = r {
            tracing::warn!("cancel failed: {e}");
        }
    });
}

async fn run(
    conn: &mut Conn,
    sql: &str,
    params: &[Option<String>],
    offset: usize,
    page_size: usize,
    mode: RunMode,
) -> anyhow::Result<RunOutcome> {
    if params.is_empty() {
        let result = conn.query_iter(sql).await?;
        collect(result, offset, page_size, mode).await
    } else {
        let result = conn.exec_iter(sql, params_of(params)).await?;
        collect(result, offset, page_size, mode).await
    }
}

/// One page out of a result, whichever protocol carried it.
async fn collect<P: mysql_async::prelude::Protocol>(
    mut result: mysql_async::QueryResult<'_, 'static, P>,
    offset: usize,
    page_size: usize,
    mode: RunMode,
) -> anyhow::Result<RunOutcome> {
    let columns: Vec<Column> = result
        .columns_ref()
        .iter()
        .map(|c| Column::new(c.name_str(), type_name(c), &MYSQL))
        .collect();
    if columns.is_empty() {
        let n = result.affected_rows();
        result.drop_result().await?;
        return Ok(RunOutcome::Affected(n));
    }
    let kinds: Vec<TypeKind> = columns.iter().map(|c| c.kind).collect();
    let mut page = PageBuilder::new(offset, page_size, mode);
    while let Some(row) = result.next().await? {
        page.push(
            kinds
                .iter()
                .enumerate()
                .map(|(i, k)| text_of(row.as_ref(i), *k))
                .collect(),
        );
    }
    // A CALL can return several result sets; the first one is shown.
    result.drop_result().await?;
    Ok(RunOutcome::Rows(page.finish(columns)))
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
async fn load_routines(conn: &mut Conn) -> anyhow::Result<Vec<RoutineInfo>> {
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
                kind,
                args,
                definition,
                table: String::new(),
            }
        })
        .chain(load_triggers(conn).await?)
        .collect())
}

/// X6: triggers of the current database (definition built from
/// `information_schema.triggers`).
async fn load_triggers(conn: &mut Conn) -> anyhow::Result<Vec<RoutineInfo>> {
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
                kind: "TRIGGER".into(),
                args: String::new(),
                definition,
                table,
            }
        })
        .collect())
}

async fn load_schema(conn: &mut Conn) -> anyhow::Result<Vec<TableInfo>> {
    // The chosen database, or every user schema when none is set.
    let db: Option<String> = conn.query_first("select database()").await?;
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
            "select table_schema, table_name, column_name, column_type, is_nullable, \
             column_key, column_default, extra, column_comment \
             from information_schema.columns where {} \
             order by table_schema, table_name, ordinal_position",
            filter("table_schema")
        ))
        .await?;
    for r in &rows {
        let Some(&ti) = at.get(&(cell_s(r, 0), cell_s(r, 1))) else {
            continue;
        };
        let extra = cell_s(r, 7).to_ascii_lowercase();
        let default = cell(r, 6);
        tables[ti].columns.push(ColumnInfo {
            name: cell_s(r, 2),
            data_type: cell_s(r, 3),
            nullable: cell_s(r, 4) == "YES",
            is_pk: cell_s(r, 5) == "PRI",
            has_default: default.is_some()
                || extra.contains("auto_increment")
                || extra.contains("generated"),
            default,
            identity: if extra.contains("auto_increment") {
                "d".into()
            } else {
                String::new()
            },
            generated: if extra.contains("generated") && !extra.contains("default_generated") {
                "s".into()
            } else {
                String::new()
            },
            comment: cell(r, 8).filter(|c| !c.is_empty()),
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
                k.kind = "p".into();
                k.definition = format!("PRIMARY KEY ({})", list(&k.columns));
            }
            "UNIQUE" => {
                k.kind = "u".into();
                k.definition = format!("UNIQUE ({})", list(&k.columns));
            }
            "FOREIGN KEY" => {
                let (upd, del) = rule_of.get(&key).cloned().unwrap_or_default();
                k.kind = "f".into();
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
                k.kind = "c".into();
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
            "select table_schema, table_name, index_name, non_unique, column_name, index_type \
             from information_schema.statistics where {} \
             order by table_schema, table_name, index_name, seq_in_index",
            filter("table_schema")
        ))
        .await?;
    for r in &rows {
        let Some(&ti) = at.get(&(cell_s(r, 0), cell_s(r, 1))) else {
            continue;
        };
        let name = cell_s(r, 2);
        let column = cell(r, 4);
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
    for t in &mut tables {
        let table = q(&t.name);
        for i in &mut t.indexes {
            let using = std::mem::take(&mut i.definition);
            i.definition = format!(
                "create {}index {} on {table} ({}) using {}",
                if i.unique { "unique " } else { "" },
                q(&i.name),
                list(&i.columns),
                using.to_ascii_lowercase()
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
) -> anyhow::Result<(usize, bool)> {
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
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::io::BufWriter::new(std::fs::File::create(&job.path)?);
    let (mut writer, head) =
        crate::export::Writer::start_with(job.format.clone(), job.opts.clone(), columns)
            .map_err(anyhow::Error::msg)?;
    file.write_all(head.as_bytes())?;
    let mut batch: Vec<Vec<Option<String>>> = Vec::new();
    let mut cancelled = false;
    // Rows stream as they arrive (no client-side buffering of the result).
    while let Some(row) = result.next().await? {
        batch.push(
            kinds
                .iter()
                .enumerate()
                .map(|(i, k)| text_of(row.as_ref(i), *k))
                .collect(),
        );
        if batch.len() >= job.fetch.max(1) {
            file.write_all(writer.chunk(&batch).as_bytes())?;
            batch.clear();
            progress(writer.rows());
            if job.cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
        }
    }
    if cancelled {
        // Stop the server, then drain what is left (it ends with an error).
        kill_query(opts.clone(), id);
        result
            .drop_result()
            .await
            .log_debug("drain a cancelled export");
    } else {
        result.drop_result().await?;
        if !batch.is_empty() {
            file.write_all(writer.chunk(&batch).as_bytes())?;
            progress(writer.rows());
        }
    }
    file.write_all(&writer.finish_bytes().map_err(anyhow::Error::msg)?)?;
    file.flush()?;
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
        Box::pin(run(&mut self.conn, sql, params, offset, page_size, mode))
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
            Ok(self
                .conn
                .query_drop(format!("SET SESSION TRANSACTION {mode}"))
                .await?)
        })
    }
    fn export<'a>(
        &'a mut self,
        job: ExportJob,
        _in_tx: bool,
        progress: &'a dyn Fn(usize),
    ) -> DbFuture<'a, (usize, bool)> {
        Box::pin(export(&mut self.conn, &self.opts, job, progress))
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
pub fn test_connection(info: &ConnectionInfo) -> Result<(String, u128, u128), String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let started = Instant::now();
        let (mut conn, _tunnel, _) = connect(info).await.map_err(|e| super::describe(&e))?;
        let connect_ms = started.elapsed().as_millis();
        let t = Instant::now();
        let v: Option<String> = conn
            .query_first("select version()")
            .await
            .map_err(|e| super::describe(&e.into()))?;
        let ping_ms = t.elapsed().as_millis();
        conn.disconnect()
            .await
            .log_debug("disconnect after the connection test");
        Ok((version_label(&v.unwrap_or_default()), connect_ms, ping_ms))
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
pub fn describe(e: &anyhow::Error) -> Option<String> {
    match e.downcast_ref::<mysql_async::Error>()? {
        mysql_async::Error::Server(s) => Some(format!("[{} {}] {}", s.code, s.state, s.message)),
        other => Some(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn mysql_dialect() {
        let d = dialect(Engine::Mysql);
        assert_eq!(d.engine(), Engine::Mysql);
        assert_eq!(d.quote_ident("orders"), "orders");
        assert_eq!(d.quote_ident("order"), "`order`");
        assert_eq!(d.quote_ident("Order Items"), "`Order Items`");
        assert_eq!(d.quote_ident("a`b"), "`a``b`");
        assert_eq!(d.quote_ident("1st"), "`1st`");
        assert_eq!(d.literal(Some("it's a \\ path")), "'it''s a \\\\ path'");
        assert_eq!(d.literal(None), "null");
        assert_eq!(d.placeholder(3), "?");
        assert_eq!(d.paging(500, 501), " limit 501 offset 500");
        assert_eq!(d.kind_of("int unsigned"), TypeKind::Number);
        assert_eq!(d.kind_of("decimal(10,2)"), TypeKind::Number);
        assert_eq!(d.kind_of("varchar(120)"), TypeKind::Text);
        assert_eq!(d.kind_of("enum('new','paid')"), TypeKind::Text);
        assert_eq!(d.kind_of("datetime"), TypeKind::Date);
        assert_eq!(d.kind_of("json"), TypeKind::Json);
        assert_eq!(d.kind_of("longblob"), TypeKind::Bytes);
        assert!(d.is_read("show create table orders"));
        assert!(d.is_read("describe orders"));
        assert!(d.is_read("select * from orders"));
        assert!(!d.is_read("replace into t values (1)"));
        assert!(!d.is_read("set global max_connections = 10"));
        assert_eq!(
            d.explain("select 1", false).as_deref(),
            Some("explain format=json select 1")
        );
        assert_eq!(
            d.explain("select 1", true).as_deref(),
            Some("explain analyze select 1")
        );
        assert_eq!(d.row_id(), None);
        assert!(d.default_keyword());
        assert!(d.binds_parameters());
        assert!(!d.error_aborts_tx());
        assert_eq!(d.distinct_from("a", "'x'"), "not (a <=> 'x')");
        // Positional `?`: a repeated name is bound again.
        let (sql, names) = d.placeholders("select * from t where a = :a and b = `:b` or a = :a");
        assert_eq!(sql, "select * from t where a = ? and b = `:b` or a = ?");
        assert_eq!(names, vec!["a", "a"]);
        assert!(!d.comparable("json"));
        assert!(d.comparable("varchar(10)"));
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

    // ---------------------------------------------------------------- live
    // Against a real server: `demo/mysql.sh`, then
    // DBREAK_TEST_MYSQL=mysql://breakfast:breakfast@127.0.0.1:33069/breakfast \
    //   cargo test mysql_live -- --ignored
    // Each test uses its own `dfz_test_*` table and drops it.

    fn live_info() -> Option<ConnectionInfo> {
        let url = crate::env::var("TEST_MYSQL")?;
        let u = crate::workspace::parse_url(&url).expect("DBREAK_TEST_MYSQL");
        Some(ConnectionInfo {
            engine: Engine::Mysql,
            host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
            port: u.port.unwrap_or(3306),
            user: u.user.unwrap_or_default(),
            password: u.password.unwrap_or_default(),
            database: u.database.unwrap_or_default(),
            ssl: u.ssl.unwrap_or_default(),
            ..Default::default()
        })
    }

    fn wait(h: &DbHandle) -> Response {
        for _ in 0..1000 {
            if let Some(r) = h.try_recv() {
                return r;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("no response");
    }

    fn session(info: ConnectionInfo) -> DbHandle {
        let h = DbHandle::spawn(|| {});
        h.send(Request::Connect(info));
        match wait(&h) {
            Response::Connected(_) => h,
            other => panic!("connect: {other:?}"),
        }
    }

    fn run(
        h: &DbHandle,
        sql: &str,
        params: Vec<Option<String>>,
        offset: usize,
        mode: RunMode,
    ) -> Response {
        h.send(Request::Run {
            id: 1,
            sql: sql.into(),
            params,
            offset,
            page_size: 500,
            mode,
        });
        wait(h)
    }

    fn exec(h: &DbHandle, sql: &str) {
        match run(h, sql, Vec::new(), 0, RunMode::Console) {
            Response::Affected { .. } => {}
            other => panic!("{sql}: {other:?}"),
        }
    }

    #[test]
    #[ignore = "needs DBREAK_TEST_MYSQL (demo/mysql.sh)"]
    fn mysql_live_introspection_paging_and_submit() {
        let Some(info) = live_info() else {
            eprintln!("DBREAK_TEST_MYSQL not set; skipped");
            return;
        };
        let h = session(info);
        exec(&h, "drop table if exists dfz_test_child, dfz_test_parent");
        exec(
            &h,
            "create table dfz_test_parent (id int primary key auto_increment, code varchar(10) not null unique)",
        );
        exec(
            &h,
            "create table dfz_test_child (id int primary key, parent_id int, n int not null, \
             key dfz_test_child_n (n), \
             constraint dfz_test_fk foreign key (parent_id) references dfz_test_parent (id) on delete set null)",
        );
        exec(&h, "insert into dfz_test_parent (code) values ('a'), ('b')");
        exec(
            &h,
            "insert into dfz_test_child (id, parent_id, n) \
             with recursive g(i) as (select 1 union all select i + 1 from g where i < 1000) \
             select i, 1 + i % 2, i from g",
        );

        h.send(Request::LoadSchema);
        let tables = match wait(&h) {
            Response::Schema(t) => t,
            other => panic!("{other:?}"),
        };
        let child = tables
            .iter()
            .find(|t| t.name == "dfz_test_child")
            .expect("child");
        let fk = child
            .constraints
            .iter()
            .find(|k| k.kind == "f")
            .expect("fk");
        assert_eq!(fk.columns, vec!["parent_id"]);
        assert_eq!(fk.ref_columns, vec!["id"]);
        assert_eq!(fk.on_delete, "n");
        assert!(child.indexes.iter().any(|i| i.name == "dfz_test_child_n"));
        assert!(
            child
                .ddl
                .as_deref()
                .unwrap()
                .contains("CREATE TABLE `dfz_test_child`")
        );
        let parent = tables.iter().find(|t| t.name == "dfz_test_parent").unwrap();
        assert!(parent.columns[0].is_pk && parent.columns[0].identity == "d");
        assert!(parent.constraints.iter().any(|k| k.kind == "u"));

        // Table paging: limit 501 → "500+", then the exact end.
        let d = dialect(Engine::Mysql);
        let page = |offset| {
            let sql = format!(
                "select t.* from dfz_test_child t order by id{}",
                d.paging(offset, 501)
            );
            match run(&h, &sql, Vec::new(), offset, RunMode::Table) {
                Response::Rows { page, .. } => page,
                other => panic!("{other:?}"),
            }
        };
        let p = page(0);
        assert_eq!((p.rows.len(), p.total, p.precise), (500, 501, false));
        assert_eq!(p.columns[0].kind, TypeKind::Number);
        let p = page(500);
        assert_eq!((p.rows.len(), p.total, p.precise), (500, 1000, true));

        // Bound parameters over the binary protocol.
        let (sql, _) =
            d.placeholders("select count(*) from dfz_test_child where n between :lo and :hi");
        match run(
            &h,
            &sql,
            vec![Some("10".into()), Some("19".into())],
            0,
            RunMode::Console,
        ) {
            Response::Rows { page, .. } => assert_eq!(page.rows[0][0].as_deref(), Some("10")),
            other => panic!("{other:?}"),
        }

        // Submit by primary key; an unchanged value still counts its row.
        h.send(Request::Submit {
            id: 2,
            statements: vec![Dml {
                sql: "update dfz_test_child set n = ? where id = ?;".into(),
                preview: String::new(),
                params: vec![Some("5".into()), Some("5".into())],
                expected: 1,
            }],
            commit: true,
        });
        assert!(matches!(wait(&h), Response::Submitted { rows: 1, .. }));
        // A wrong row count rolls the whole submit back.
        h.send(Request::Submit {
            id: 3,
            statements: vec![
                Dml {
                    sql: "update dfz_test_child set n = 0 where id = 1;".into(),
                    preview: String::new(),
                    params: Vec::new(),
                    expected: 1,
                },
                Dml {
                    sql: "delete from dfz_test_child where id > 990;".into(),
                    preview: "delete …".into(),
                    params: Vec::new(),
                    expected: 1,
                },
            ],
            commit: true,
        });
        assert!(matches!(wait(&h), Response::Error { .. }));
        match run(
            &h,
            "select n from dfz_test_child where id = 1",
            Vec::new(),
            0,
            RunMode::Console,
        ) {
            Response::Rows { page, .. } => assert_eq!(page.rows[0][0].as_deref(), Some("1")),
            other => panic!("{other:?}"),
        }

        // The plan of a join comes back as a tree.
        let explain = d
            .explain(
                "select * from dfz_test_child c join dfz_test_parent p on p.id = c.parent_id",
                false,
            )
            .unwrap();
        match run(&h, &explain, Vec::new(), 0, RunMode::Console) {
            Response::Rows { page, .. } => {
                let plan = crate::plan::from_page(&page).expect("plan");
                assert!(plan.root.label().starts_with("Query block"));
            }
            other => panic!("{other:?}"),
        }
        exec(&h, "drop table dfz_test_child, dfz_test_parent");
    }

    #[test]
    #[ignore = "needs DBREAK_TEST_MYSQL (demo/mysql.sh)"]
    fn mysql_live_read_only_session_refuses_writes() {
        let Some(mut info) = live_info() else {
            eprintln!("DBREAK_TEST_MYSQL not set; skipped");
            return;
        };
        let rw = session(info.clone());
        exec(&rw, "drop table if exists dfz_test_ro");
        exec(&rw, "create table dfz_test_ro (n int)");
        info.read_only = true;
        let h = session(info);
        match run(
            &h,
            "insert into dfz_test_ro values (1)",
            Vec::new(),
            0,
            RunMode::Console,
        ) {
            Response::Error { message, .. } => assert!(message.contains("1792"), "{message}"),
            other => panic!("{other:?}"),
        }
        h.send(Request::SetReadOnly(false));
        assert!(matches!(wait(&h), Response::Tx { .. }));
        assert!(matches!(
            run(
                &h,
                "insert into dfz_test_ro values (1)",
                Vec::new(),
                0,
                RunMode::Console
            ),
            Response::Affected { count: 1, .. }
        ));
        exec(&rw, "drop table dfz_test_ro");
    }
}
