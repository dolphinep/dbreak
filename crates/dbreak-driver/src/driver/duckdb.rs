//! DuckDB driver (X9 (3)) on the `duckdb` crate (bundled, MIT): a
//! `.duckdb` file, an in-memory database, or data files (CSV / TSV /
//! Parquet / JSON, Excel when its extension is installed) opened as views.
//!
//! DuckDB runs in process. One database instance per source (file or
//! memory) is kept in a registry; every session (introspection, each
//! console) is a cloned connection to it, so they see the same tables and
//! a file is opened once (DuckDB locks it per process). Calls are blocking
//! and run on `spawn_blocking` with the connection behind a mutex, like
//! SQLite. Extensions are never installed or auto-loaded from the network.
//!
//! Read-only: DuckDB has no per-connection read-only switch (only per
//! database at open), so a read-only session is enforced here: statements
//! that are not reads ([`Dialect::class_of`]) are refused before they run.

use std::collections::HashMap;
use std::sync::LazyLock;

use dbreak_core::model::ConstraintKind;

use ::duckdb::core::{LogicalTypeHandle, LogicalTypeId};
use ::duckdb::types::{ListType, TimeUnit, ValueRef};
use ::duckdb::{Config, Connection, InterruptHandle, params_from_iter};

use super::*;
use crate::dialect::duckdb::DUCKDB;

// ------------------------------------------------------------------ registry

/// One database instance per source, shared by its sessions.
struct SharedDb<C = Connection> {
    base: C,
    users: usize,
}

static DBS: LazyLock<Mutex<HashMap<String, SharedDb>>> = LazyLock::new(Default::default);

fn is_memory(info: &ConnectionInfo) -> bool {
    let p = info.path.trim();
    p.is_empty() || p == ":memory:"
}

/// `p` without links and relative parts, also before the file exists: its
/// folder is resolved then, so the first connect (which makes the file)
/// and the next ones agree.
fn absolute(p: &std::path::Path) -> std::path::PathBuf {
    if let Ok(p) = p.canonicalize() {
        return p;
    }
    let dir = match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => std::path::Path::new("."),
    };
    match (dir.canonicalize(), p.file_name()) {
        (Ok(d), Some(name)) => d.join(name),
        _ => p.to_owned(),
    }
}

/// Registry key: the source id for memory, the absolute path for a file.
fn db_key(info: &ConnectionInfo) -> String {
    if is_memory(info) {
        format!("memory:{}", info.key)
    } else {
        let p = crate::env::expand_home(info.path.trim());
        format!("file:{}", absolute(&p).display())
    }
}

/// Extensions only from disk, never downloaded.
fn config() -> DbResult<Config> {
    Ok(Config::default().enable_autoload_extension(false)?)
}

/// Open the instance and create the data-file views (once per instance).
fn open_base(info: &ConnectionInfo) -> DbResult<Connection> {
    let conn = if is_memory(info) {
        Connection::open_in_memory_with_flags(config()?)?
    } else {
        let p = crate::env::expand_home(info.path.trim());
        if let Some(dir) = p.parent()
            && !dir.as_os_str().is_empty()
            && !dir.exists()
        {
            bail!("no such folder: {}", dir.display());
        }
        Connection::open_with_flags(&p, config()?)?
    };
    let (views, skipped) = dbreak_core::datafile::views(&info.data_files);
    if !skipped.is_empty() {
        tracing::warn!("duckdb: not a data file DuckDB reads: {skipped:?}");
    }
    for v in views {
        if v.kind == dbreak_core::datafile::FileKind::Xlsx {
            // Offline only: an already installed extension, never INSTALL.
            conn.execute_batch("load excel").map_err(|e| {
                err!(
                    "{}: Excel files need DuckDB's excel extension, which DBreak never \
                     downloads ({e}). Install it once with the duckdb CLI (`INSTALL excel`), \
                     or save the sheet as CSV",
                    v.path
                )
            })?;
        }
        tracing::info!("duckdb: {}", v.sql);
        conn.execute_batch(&v.sql)
            .map_err(|e| err!("{}: {e}", v.path))?;
    }
    Ok(conn)
}

/// A connection to the source's instance (opened on first use).
fn session_conn(info: &ConnectionInfo) -> DbResult<(String, Connection)> {
    /// One opener per source: a slow open (views over large files) keeps
    /// only its own source waiting, not the whole registry.
    static OPENING: LazyLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> =
        LazyLock::new(Default::default);
    let poisoned = |_| err!("duckdb registry lock poisoned");
    let key = db_key(info);
    let gate = Arc::clone(
        OPENING
            .lock()
            .map_err(|_| err!("duckdb registry lock poisoned"))?
            .entry(key.clone())
            .or_default(),
    );
    let _opening = gate.lock().map_err(poisoned)?;
    let open = DBS
        .lock()
        .map_err(|_| err!("duckdb registry lock poisoned"))?
        .contains_key(&key);
    let fresh = if open { None } else { Some(open_base(info)?) };
    let mut dbs = DBS
        .lock()
        .map_err(|_| err!("duckdb registry lock poisoned"))?;
    let c = checkout(
        &mut dbs,
        &key,
        || fresh.map_or_else(|| open_base(info), Ok),
        |b| b.try_clone().map_err(Into::into),
    )?;
    Ok((key, c))
}

/// One more session on the instance under `key`, opening it first when
/// needed. Review #30: when the clone fails, an instance no session uses
/// is dropped again instead of staying in the registry (and keeping the
/// database file open) until the app quits.
fn checkout<C>(
    dbs: &mut HashMap<String, SharedDb<C>>,
    key: &str,
    open: impl FnOnce() -> DbResult<C>,
    clone: impl FnOnce(&C) -> DbResult<C>,
) -> DbResult<C> {
    if !dbs.contains_key(key) {
        let base = open()?;
        dbs.insert(key.to_owned(), SharedDb { base, users: 0 });
    }
    let shared = dbs.get_mut(key).ok_or_else(|| err!("duckdb registry"))?;
    match clone(&shared.base) {
        Ok(c) => {
            shared.users += 1;
            Ok(c)
        }
        Err(e) => {
            if shared.users == 0 {
                dbs.remove(key);
            }
            Err(e)
        }
    }
}

/// The session is gone: close the instance with its last session.
fn release(key: &str) {
    if let Ok(mut dbs) = DBS.lock()
        && let Some(s) = dbs.get_mut(key)
    {
        s.users = s.users.saturating_sub(1);
        if s.users == 0 {
            dbs.remove(key);
        }
    }
}

// ------------------------------------------------------------------ values

/// Days since 1970-01-01 → (year, month, day) (proleptic Gregorian).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn fmt_date(days: i64) -> String {
    let (y, m, d) = civil(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `HH:MM:SS[.ffffff]` of microseconds into a day.
fn fmt_time(micros: i64) -> String {
    let secs = micros.div_euclid(1_000_000);
    let frac = micros.rem_euclid(1_000_000);
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if frac == 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        let f = format!("{frac:06}");
        format!("{h:02}:{m:02}:{s:02}.{}", f.trim_end_matches('0'))
    }
}

fn fmt_timestamp(micros: i64, tz: bool) -> String {
    let day = micros.div_euclid(86_400_000_000);
    let rest = micros.rem_euclid(86_400_000_000);
    let mut s = format!("{} {}", fmt_date(day), fmt_time(rest));
    if tz {
        s.push_str("+00");
    }
    s
}

fn fmt_interval(months: i32, days: i32, nanos: i64) -> String {
    let mut parts = Vec::new();
    let (y, mo) = (months / 12, months % 12);
    if y != 0 {
        parts.push(format!("{y} year{}", if y.abs() == 1 { "" } else { "s" }));
    }
    if mo != 0 {
        parts.push(format!(
            "{mo} month{}",
            if mo.abs() == 1 { "" } else { "s" }
        ));
    }
    if days != 0 {
        parts.push(format!(
            "{days} day{}",
            if days.abs() == 1 { "" } else { "s" }
        ));
    }
    if nanos != 0 || parts.is_empty() {
        let sign = if nanos < 0 { "-" } else { "" };
        parts.push(format!("{sign}{}", fmt_time((nanos / 1000).abs())));
    }
    parts.join(" ")
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(2 + b.len() * 2);
    s.push_str("\\x");
    for byte in b {
        s.push_str(&format!("{byte:02x}"));
    }
    s
}

fn nested(a: &dyn ::duckdb::arrow::array::Array, i: usize) -> Option<String> {
    ::duckdb::arrow::util::display::array_value_to_string(a, i).ok()
}

/// A value as the grid shows it. `tz`: the column is TIMESTAMPTZ (DuckDB
/// hands it over in UTC; without ICU the session zone is UTC too).
fn text_of(v: ValueRef<'_>, tz: bool) -> Option<String> {
    Some(match v {
        ValueRef::Null => return None,
        ValueRef::Boolean(b) => (if b { "true" } else { "false" }).to_owned(),
        ValueRef::TinyInt(n) => n.to_string(),
        ValueRef::SmallInt(n) => n.to_string(),
        ValueRef::Int(n) => n.to_string(),
        ValueRef::BigInt(n) => n.to_string(),
        ValueRef::HugeInt(n) => n.to_string(),
        ValueRef::UHugeInt(n) => n.to_string(),
        ValueRef::UTinyInt(n) => n.to_string(),
        ValueRef::USmallInt(n) => n.to_string(),
        ValueRef::UInt(n) => n.to_string(),
        ValueRef::UBigInt(n) => n.to_string(),
        ValueRef::Float(f) => format!("{f:?}"),
        ValueRef::Double(f) => format!("{f:?}"),
        ValueRef::Decimal(d) => d.to_string(),
        ValueRef::Timestamp(unit, n) => fmt_timestamp(unit.to_micros(n), tz),
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        ValueRef::Blob(b) | ValueRef::Geometry(b) => hex(b),
        ValueRef::Date32(d) => fmt_date(i64::from(d)),
        ValueRef::Time64(unit, n) => fmt_time(time_micros(unit, n)),
        ValueRef::Interval {
            months,
            days,
            nanos,
        } => fmt_interval(months, days, nanos),
        ValueRef::Enum(..) => v.as_str().ok()?.to_owned(),
        ValueRef::List(ListType::Regular(a), i) => nested(a, i)?,
        ValueRef::List(ListType::Large(a), i) => nested(a, i)?,
        ValueRef::Struct(a, i) => nested(a, i)?,
        ValueRef::Array(a, i) => nested(a, i)?,
        ValueRef::Map(a, i) => nested(a, i)?,
        ValueRef::Union(a, i) => nested(a.as_ref(), i)?,
        other => format!("{other:?}"),
    })
}

fn time_micros(unit: TimeUnit, n: i64) -> i64 {
    unit.to_micros(n)
}

/// The type name DuckDB would print (`typeof`), lower case.
fn type_name(lt: &LogicalTypeHandle) -> String {
    if let Some(alias) = lt.get_alias() {
        return alias.to_ascii_lowercase();
    }
    use LogicalTypeId as L;
    match lt.id() {
        L::Boolean => "boolean".into(),
        L::Tinyint => "tinyint".into(),
        L::Smallint => "smallint".into(),
        L::Integer => "integer".into(),
        L::Bigint => "bigint".into(),
        L::Hugeint => "hugeint".into(),
        L::UTinyint => "utinyint".into(),
        L::USmallint => "usmallint".into(),
        L::UInteger => "uinteger".into(),
        L::UBigint => "ubigint".into(),
        L::UHugeint => "uhugeint".into(),
        L::Float => "float".into(),
        L::Double => "double".into(),
        L::Decimal => format!("decimal({},{})", lt.decimal_width(), lt.decimal_scale()),
        L::Varchar => "varchar".into(),
        L::Blob => "blob".into(),
        L::Date => "date".into(),
        L::Time | L::TimeNs => "time".into(),
        L::TimeTZ => "time with time zone".into(),
        L::Timestamp | L::TimestampS | L::TimestampMs | L::TimestampNs => "timestamp".into(),
        L::TimestampTZ => "timestamp with time zone".into(),
        L::Interval => "interval".into(),
        L::Uuid => "uuid".into(),
        L::Enum => "enum".into(),
        L::List => format!("{}[]", type_name(&lt.child(0))),
        L::Array => format!("{}[]", type_name(&lt.child(0))),
        L::Struct => "struct".into(),
        L::Map => "map".into(),
        L::Union => "union".into(),
        L::Bit => "bit".into(),
        other => format!("{other:?}").to_ascii_lowercase(),
    }
}

/// Column names, type names and the TIMESTAMPTZ flags of an executed statement.
fn columns_of(stmt: &::duckdb::Statement<'_>) -> (Vec<String>, Vec<String>) {
    let n = stmt.column_count();
    let names = stmt.column_names();
    let types = (0..n)
        .map(|i| type_name(&stmt.column_logical_type(i)))
        .collect();
    (names, types)
}

fn row_cells(row: &::duckdb::Row<'_>, tz: &[bool]) -> DbResult<Vec<Option<String>>> {
    let mut cells = Vec::with_capacity(tz.len());
    for (i, z) in tz.iter().enumerate() {
        cells.push(text_of(row.get_ref(i)?, *z));
    }
    Ok(cells)
}

fn make_columns(names: &[String], types: &[String]) -> Vec<Column> {
    names
        .iter()
        .zip(types)
        .map(|(n, t)| Column::new(n.clone(), t.clone(), &DUCKDB))
        .collect()
}

/// Does the statement give rows? Reads do; writes only with RETURNING.
fn returns_rows(sql: &str) -> bool {
    DUCKDB.is_read(sql)
        || crate::sql::words(DUCKDB.flavor(), sql)
            .iter()
            .any(|w| w == "returning")
}

/// X9 (3): DuckDB has no per-connection read-only mode; refuse here.
fn refuse_write(read_only: bool, sql: &str) -> DbResult<()> {
    if read_only && !DUCKDB.is_read(sql) {
        bail!(
            "read-only session: DBreak refused this statement before running it \
             (DuckDB has no per-connection read-only mode)"
        );
    }
    Ok(())
}

/// v0.2 security: duckdb-rs runs every statement but the last of a text
/// as soon as it is prepared, and DuckDB has no read-only mode, so a
/// read-only session must know the text is one statement. DuckDB's own
/// parser counts them (`json_serialize_sql`, SELECTs only); anything it
/// cannot serialize runs only when nothing in it could be lexed differently
/// from DBreak's splitter ([`crate::sql::plain_single`]).
fn one_statement(c: &Connection, sql: &str) -> DbResult<()> {
    let counted: Result<(Option<bool>, Option<i64>), _> = c.query_row(
        "select (j->>'error')::boolean, json_array_length(j->'statements') \
         from (select json_serialize_sql(?)::json as j)",
        [sql],
        |r| Ok((r.get(0)?, r.get(1)?)),
    );
    match counted {
        Ok((Some(false), Some(1))) => Ok(()),
        Ok((Some(false), Some(_))) => bail!(
            "refused: DuckDB reads this as more than one statement; read-only sessions run one statement at a time"
        ),
        _ if crate::sql::plain_single(DUCKDB.flavor(), sql) => Ok(()),
        _ => bail!(
            "refused: DuckDB cannot check this statement on its own; in a read-only session write it without comments, `$` or backslashes"
        ),
    }
}

// ------------------------------------------------------------------ cursor

/// X9: rows of one batch and whether more follow.
type Batch = DbResult<(Vec<Vec<Option<String>>>, bool)>;

/// X9: an open result, stepped on its own thread (same shape as SQLite's).
struct DuckCursor {
    ask: Sender<usize>,
    rows: Receiver<Batch>,
    thread: thread::JoinHandle<()>,
    columns: Vec<Column>,
}

/// The first page: columns, rows, more follow.
type Head = (Vec<Column>, Vec<Vec<Option<String>>>, bool);

fn open_cursor(
    conn: Arc<Mutex<Connection>>,
    sql: String,
    params: Vec<Option<String>>,
    offset: usize,
    page_size: usize,
) -> DbResult<(RunOutcome, Option<DuckCursor>)> {
    use std::sync::mpsc;
    let (ask_tx, ask_rx) = mpsc::channel::<usize>();
    let (head_tx, head_rx) = mpsc::sync_channel::<DbResult<Head>>(1);
    let (rows_tx, rows_rx) = mpsc::sync_channel::<Batch>(1);
    let thread = thread::Builder::new()
        .name("dbreak-duckdb-cursor".into())
        .spawn(move || {
            let run = || -> DbResult<()> {
                let c = conn.lock().map_err(|_| err!("connection lock poisoned"))?;
                let mut stmt = c.prepare(&sql)?;
                let args = params_from_iter(params.iter().map(|p| p.as_deref()));
                let mut rows = stmt.query(args)?;
                let (names, types) = match rows.as_ref() {
                    Some(s) => columns_of(s),
                    None => (Vec::new(), Vec::new()),
                };
                let tz: Vec<bool> = types.iter().map(|t| t.ends_with("time zone")).collect();
                let mut next_row = || -> DbResult<Option<Vec<Option<String>>>> {
                    match rows.next()? {
                        Some(r) => Ok(Some(row_cells(r, &tz)?)),
                        None => Ok(None),
                    }
                };
                for _ in 0..offset {
                    if next_row()?.is_none() {
                        break;
                    }
                }
                let mut pending: Option<Vec<Option<String>>> = None;
                let mut batch = |want: usize,
                                 pending: &mut Option<Vec<Option<String>>>|
                 -> DbResult<(Vec<Vec<Option<String>>>, bool)> {
                    let mut out: Vec<Vec<Option<String>>> = pending.take().into_iter().collect();
                    while out.len() < want {
                        match next_row()? {
                            Some(r) => out.push(r),
                            None => return Ok((out, false)),
                        }
                    }
                    *pending = next_row()?;
                    Ok((out, pending.is_some()))
                };
                let (first, more) = batch(page_size.max(1), &mut pending)?;
                let columns = make_columns(&names, &types);
                if head_tx.send(Ok((columns, first, more))).is_err() || !more {
                    return Ok(());
                }
                while let Ok(want) = ask_rx.recv() {
                    let b = batch(want.max(1), &mut pending);
                    let more = b.as_ref().is_ok_and(|(_, m)| *m);
                    if rows_tx.send(b).is_err() || !more {
                        break;
                    }
                }
                Ok(())
            };
            if let Err(e) = run() {
                head_tx
                    .send(Err(e))
                    .log_debug("duckdb cursor: nobody waits");
            }
        })?;
    let head = head_rx
        .recv()
        .map_err(|_| err!("the DuckDB cursor stopped"))??;
    let (columns, rows, more) = head;
    let page = cut_page(columns.clone(), rows, offset, page_size, more);
    if !more {
        join_cursor(thread, "DuckDB");
        return Ok((RunOutcome::Rows(page), None));
    }
    Ok((
        RunOutcome::Rows(page),
        Some(DuckCursor {
            ask: ask_tx,
            rows: rows_rx,
            thread,
            columns,
        }),
    ))
}

fn run_blocking(
    conn: &mut Connection,
    sql: &str,
    params: &[Option<String>],
    offset: usize,
    page_size: usize,
    mode: RunMode,
) -> DbResult<RunOutcome> {
    let mut stmt = conn.prepare(sql)?;
    let args = params_from_iter(params.iter().map(|p| p.as_deref()));
    if !returns_rows(sql) {
        return Ok(RunOutcome::Affected(stmt.execute(args)? as u64));
    }
    let mut rows = stmt.query(args)?;
    let (names, types) = match rows.as_ref() {
        Some(s) => columns_of(s),
        None => (Vec::new(), Vec::new()),
    };
    let tz: Vec<bool> = types.iter().map(|t| t.ends_with("time zone")).collect();
    let mut page = PageBuilder::new(offset, page_size, mode);
    while let Some(row) = rows.next()? {
        page.push(row_cells(row, &tz)?);
    }
    Ok(RunOutcome::Rows(page.finish(make_columns(&names, &types))))
}

/// Every row of an app query as text (introspection).
fn text_rows(conn: &Connection, sql: &str) -> DbResult<Vec<Vec<Option<String>>>> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([])?;
    let n = rows.as_ref().map(|s| s.column_count()).unwrap_or(0);
    let tz = vec![false; n];
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(row_cells(r, &tz)?);
    }
    Ok(out)
}

/// `a\u{1f}b` (from `array_to_string(list, chr(31))`) → names.
fn names_list(s: Option<&String>) -> Vec<String> {
    s.map(|s| {
        s.split('\u{1f}')
            .filter(|x| !x.is_empty())
            .map(str::to_owned)
            .collect()
    })
    .unwrap_or_default()
}

/// Plain column names inside `create index … on t (a, b)`.
fn index_columns(sql: &str) -> Vec<String> {
    let lower = sql.to_ascii_lowercase();
    let Some(open) = lower
        .find(" on ")
        .and_then(|on| sql[on..].find('(').map(|i| on + i))
    else {
        return Vec::new();
    };
    let body = sql[open + 1..].trim_end().trim_end_matches(';').trim_end();
    let inner = body.strip_suffix(')').unwrap_or(body);
    inner
        .split(',')
        .map(|c| c.trim().trim_matches('"').to_owned())
        .filter(|c| !c.is_empty() && c.chars().all(|ch| ch.is_alphanumeric() || ch == '_'))
        .collect()
}

fn load_schema_blocking(conn: &mut Connection) -> DbResult<Vec<TableInfo>> {
    let cell = |r: &Vec<Option<String>>, i: usize| r.get(i).cloned().flatten();
    let mut tables: Vec<TableInfo> = Vec::new();
    let mut index: HashMap<(String, String), usize> = HashMap::new();
    let objects = text_rows(
        conn,
        "select schema_name, table_name, 'TABLE', estimated_size, sql, comment \
         from duckdb_tables() where database_name = current_database() and not internal \
         union all \
         select schema_name, view_name, 'VIEW', null, sql, comment \
         from duckdb_views() where database_name = current_database() and not internal \
         order by 1, 2",
    )?;
    for (i, r) in objects.iter().enumerate() {
        let schema = cell(r, 0).unwrap_or_default();
        let name = cell(r, 1).unwrap_or_default();
        let kind = cell(r, 2).unwrap_or_default();
        let sql = cell(r, 4);
        index.insert((schema.clone(), name.clone()), tables.len());
        tables.push(TableInfo {
            oid: i as u32 + 1,
            schema,
            name,
            row_estimate: cell(r, 3).and_then(|n| n.parse().ok()),
            comment: cell(r, 5).filter(|c| !c.is_empty()),
            view_def: if kind == "VIEW" { sql.clone() } else { None },
            ddl: sql.map(|s| format!("{s}\n")),
            kind,
            ..Default::default()
        });
    }
    for r in text_rows(
        conn,
        "select schema_name, table_name, column_name, data_type, is_nullable, column_default, \
         comment from duckdb_columns() where database_name = current_database() and not internal \
         order by schema_name, table_name, column_index",
    )? {
        let key = (
            cell(&r, 0).unwrap_or_default(),
            cell(&r, 1).unwrap_or_default(),
        );
        let Some(&ti) = index.get(&key) else { continue };
        let default = cell(&r, 5);
        tables[ti].columns.push(ColumnInfo {
            name: cell(&r, 2).unwrap_or_default(),
            data_type: cell(&r, 3).unwrap_or_default().to_ascii_lowercase(),
            nullable: cell(&r, 4).as_deref() != Some("false"),
            has_default: default.is_some(),
            default,
            comment: cell(&r, 6).filter(|c| !c.is_empty()),
            ..Default::default()
        });
    }
    for r in text_rows(
        conn,
        "select schema_name, table_name, constraint_type, constraint_text, \
         array_to_string(constraint_column_names, chr(31)), referenced_table, \
         array_to_string(referenced_column_names, chr(31)), constraint_name \
         from duckdb_constraints() where database_name = current_database() \
         and constraint_type in ('PRIMARY KEY', 'FOREIGN KEY', 'UNIQUE', 'CHECK')",
    )? {
        let key = (
            cell(&r, 0).unwrap_or_default(),
            cell(&r, 1).unwrap_or_default(),
        );
        let Some(&ti) = index.get(&key) else { continue };
        let ty = cell(&r, 2).unwrap_or_default();
        let columns = names_list(cell(&r, 4).as_ref());
        let kind = match ty.as_str() {
            "PRIMARY KEY" => ConstraintKind::Primary,
            "FOREIGN KEY" => ConstraintKind::Foreign,
            "UNIQUE" => ConstraintKind::Unique,
            _ => ConstraintKind::Check,
        };
        let fk = kind == ConstraintKind::Foreign;
        if kind == ConstraintKind::Primary {
            for c in tables[ti].columns.iter_mut() {
                if columns.contains(&c.name) {
                    c.is_pk = true;
                    c.nullable = false;
                }
            }
        }
        let ref_table = if fk {
            cell(&r, 5).map(|t| (key.0.clone(), t))
        } else {
            None
        };
        tables[ti].constraints.push(ConstraintInfo {
            name: cell(&r, 7).unwrap_or_default(),
            kind,
            definition: cell(&r, 3).unwrap_or_default(),
            columns,
            ref_table,
            ref_columns: names_list(cell(&r, 6).as_ref()),
            on_delete: if fk { "a".into() } else { String::new() },
            on_update: if fk { "a".into() } else { String::new() },
        });
    }
    for r in text_rows(
        conn,
        "select schema_name, table_name, index_name, is_unique, is_primary, sql \
         from duckdb_indexes() where database_name = current_database()",
    )? {
        let key = (
            cell(&r, 0).unwrap_or_default(),
            cell(&r, 1).unwrap_or_default(),
        );
        let Some(&ti) = index.get(&key) else { continue };
        let sql = cell(&r, 5).unwrap_or_default();
        if let Some(ddl) = tables[ti].ddl.as_mut() {
            ddl.push_str(&format!("{};\n", sql.trim_end_matches(';')));
        }
        tables[ti].indexes.push(IndexInfo {
            name: cell(&r, 2).unwrap_or_default(),
            columns: index_columns(&sql),
            definition: sql,
            unique: cell(&r, 3).as_deref() == Some("true"),
            primary: cell(&r, 4).as_deref() == Some("true"),
        });
    }
    Ok(tables)
}

fn export_blocking(
    conn: &mut Connection,
    job: ExportJob,
    progress: tokio::sync::mpsc::UnboundedSender<usize>,
) -> DbResult<(usize, bool)> {
    use std::io::Write;
    use std::sync::atomic::Ordering;
    let sql = job.sql.trim().trim_end_matches(';');
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([])?;
    let (names, types) = match rows.as_ref() {
        Some(s) => columns_of(s),
        None => (Vec::new(), Vec::new()),
    };
    let tz: Vec<bool> = types.iter().map(|t| t.ends_with("time zone")).collect();
    if let Some(dir) = job.path.parent() {
        std::fs::create_dir_all(dir).map_err(DriverError::LocalFile)?;
    }
    let mut file =
        std::io::BufWriter::new(create_export_file(&job.path).map_err(DriverError::LocalFile)?);
    let (mut w, head) = crate::export::Writer::start_with(
        &DUCKDB,
        job.format.clone(),
        job.opts.clone(),
        make_columns(&names, &types),
    )
    .map_err(DriverError::msg)?;
    file.write_all(head.as_bytes())
        .map_err(DriverError::LocalFile)?;
    let mut batch: Vec<Vec<Option<String>>> = Vec::new();
    let mut cancelled = false;
    while let Some(row) = rows.next()? {
        batch.push(row_cells(row, &tz)?);
        if batch.len() >= job.fetch.max(1) {
            file.write_all(w.chunk(&batch).as_bytes())
                .map_err(DriverError::LocalFile)?;
            batch.clear();
            progress.send(w.rows()).log_debug("duckdb export progress");
            if job.cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
        }
    }
    if !batch.is_empty() {
        file.write_all(w.chunk(&batch).as_bytes())
            .map_err(DriverError::LocalFile)?;
        progress.send(w.rows()).log_debug("duckdb export progress");
    }
    file.write_all(&w.finish_bytes().map_err(DriverError::msg)?)
        .map_err(DriverError::LocalFile)?;
    file.flush().map_err(DriverError::LocalFile)?;
    Ok((w.rows(), cancelled))
}

// ------------------------------------------------------------------ driver

pub struct DuckDriver {
    conn: Arc<Mutex<Connection>>,
    interrupt: Arc<InterruptHandle>,
    key: String,
    read_only: bool,
    cursor: Option<DuckCursor>,
}

impl Drop for DuckDriver {
    fn drop(&mut self) {
        if let Some(c) = self.cursor.take() {
            drop(c.ask);
            join_cursor(c.thread, "DuckDB");
        }
        release(&self.key);
    }
}

impl DuckDriver {
    pub async fn connect(info: &ConnectionInfo) -> DbResult<Self> {
        let info2 = info.clone();
        let (key, conn) = tokio::task::spawn_blocking(move || session_conn(&info2)).await??;
        Ok(Self {
            interrupt: conn.interrupt_handle(),
            conn: Arc::new(Mutex::new(conn)),
            key,
            read_only: info.read_only,
            cursor: None,
        })
    }

    fn blocking<T, F>(&self, f: F) -> DbFuture<'static, T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> DbResult<T> + Send + 'static,
    {
        let conn = self.conn.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let mut c = conn.lock().map_err(|_| err!("connection lock poisoned"))?;
                f(&mut c)
            })
            .await?
        })
    }
}

impl Driver for DuckDriver {
    fn dialect(&self) -> &'static dyn Dialect {
        &DUCKDB
    }
    fn load_schema(&mut self) -> DbFuture<'_, Vec<TableInfo>> {
        self.blocking(load_schema_blocking)
    }
    fn run<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Option<String>],
        offset: usize,
        page_size: usize,
        mode: RunMode,
    ) -> DbFuture<'a, RunOutcome> {
        if let Err(e) = refuse_write(self.read_only, sql) {
            return Box::pin(async move { Err(e) });
        }
        let sql = sql.to_owned();
        let params = params.to_vec();
        let check = self.read_only.then(|| {
            let s = sql.clone();
            self.blocking(move |c| one_statement(c, &s))
        });
        Box::pin(async move {
            if let Some(check) = check {
                check.await?;
            }
            if mode == RunMode::Stream && DUCKDB.is_read(&sql) {
                let conn = self.conn.clone();
                let (outcome, cursor) = tokio::task::spawn_blocking(move || {
                    open_cursor(conn, sql, params, offset, page_size)
                })
                .await??;
                self.cursor = cursor;
                return Ok(outcome);
            }
            self.blocking(move |c| run_blocking(c, &sql, &params, offset, page_size, mode))
                .await
        })
    }
    fn fetch_more(&mut self, offset: usize, page_size: usize) -> DbFuture<'_, Page> {
        Box::pin(async move {
            let Some(c) = self.cursor.take() else {
                bail!("no open result on this session");
            };
            let (c, got) = tokio::task::spawn_blocking(move || {
                let got = c
                    .ask
                    .send(page_size)
                    .map_err(|_| err!("the DuckDB cursor stopped"))
                    .and_then(|()| c.rows.recv().map_err(|_| err!("the DuckDB cursor stopped")));
                (c, got)
            })
            .await?;
            let (rows, more) = got??;
            let page = cut_page(c.columns.clone(), rows, offset, page_size, more);
            if more {
                self.cursor = Some(c);
            } else {
                join_cursor(c.thread, "DuckDB");
            }
            Ok(page)
        })
    }
    /// Closing the request channel drops the result; nothing more is read.
    fn close_cursor(&mut self, _in_tx: bool) -> DbFuture<'_, CursorEnd> {
        Box::pin(async move {
            let Some(c) = self.cursor.take() else {
                return Ok(CursorEnd::None);
            };
            drop(c.ask);
            let thread = c.thread;
            tokio::task::spawn_blocking(move || join_cursor(thread, "DuckDB")).await?;
            Ok(CursorEnd::Closed)
        })
    }
    fn has_cursor(&self) -> bool {
        self.cursor.is_some()
    }
    /// duckdb-rs's `is_autocommit` always answers `true` and the C API has
    /// no "in transaction" query, so the worker follows BEGIN / COMMIT /
    /// ROLLBACK in the statements instead (`sql::tx_effect`).
    fn in_transaction(&mut self) -> DbFuture<'_, Option<bool>> {
        Box::pin(async { Ok(None) })
    }
    fn batch<'a>(&'a mut self, sql: &'a str) -> DbFuture<'a, ()> {
        if let Err(e) = refuse_write(self.read_only, sql) {
            return Box::pin(async move { Err(e) });
        }
        let sql = sql.to_owned();
        self.blocking(move |c| Ok(c.execute_batch(&sql)?))
    }
    fn execute_dml<'a>(&'a mut self, d: &'a Dml) -> DbFuture<'a, u64> {
        if let Err(e) = refuse_write(self.read_only, &d.sql) {
            return Box::pin(async move { Err(e) });
        }
        let sql = d.sql.clone();
        let params = d.params.clone();
        self.blocking(move |c| {
            let mut stmt = c.prepare(&sql)?;
            let n = stmt.execute(params_from_iter(params.iter().map(|p| p.as_deref())))?;
            Ok(n as u64)
        })
    }
    fn set_read_only(&mut self, on: bool) -> DbFuture<'_, ()> {
        self.read_only = on;
        Box::pin(async { Ok(()) })
    }
    fn export<'a>(
        &'a mut self,
        job: ExportJob,
        _in_tx: bool,
        progress: &'a dyn Fn(usize),
    ) -> DbFuture<'a, (usize, bool)> {
        // Review G-C4: the same gates as `run`.
        if let Err(e) = refuse_write(self.read_only, &job.sql) {
            return Box::pin(async move { Err(e) });
        }
        let check = self.read_only.then(|| {
            let s = job.sql.trim().trim_end_matches(';').to_owned();
            self.blocking(move |c| one_statement(c, &s))
        });
        let conn = self.conn.clone();
        Box::pin(async move {
            if let Some(check) = check {
                check.await?;
            }
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<usize>();
            let handle = tokio::task::spawn_blocking(move || {
                let mut c = conn.lock().map_err(|_| err!("connection lock poisoned"))?;
                export_blocking(&mut c, job, tx)
            });
            tokio::pin!(handle);
            loop {
                tokio::select! {
                    Some(n) = rx.recv() => progress(n),
                    done = &mut handle => {
                        while let Ok(n) = rx.try_recv() {
                            progress(n);
                        }
                        return done?;
                    }
                }
            }
        })
    }
    /// `duckdb_interrupt`: the running statement stops with "Interrupted".
    fn canceller(&self) -> Option<Canceller> {
        let h = self.interrupt.clone();
        Some(Arc::new(move || h.interrupt()))
    }
}

/// "Test connection": open (or reuse) the instance, read the version.
pub fn test_connection(info: &ConnectionInfo) -> DbResult<ConnTest> {
    let started = Instant::now();
    let (key, c) = session_conn(info)?;
    let connect_ms = started.elapsed().as_millis();
    let t = Instant::now();
    let v: Result<String, _> = c.query_row("select version()", [], |r| r.get(0));
    let ms = t.elapsed().as_millis();
    drop(c);
    release(&key);
    let v = v?;
    Ok(ConnTest {
        version: format!("DuckDB {v}"),
        connect_ms,
        ping_ms: ms,
        server: None,
    })
}

/// DuckDB's message (it already names the error class and position).
pub fn describe(e: &DriverError) -> Option<String> {
    match e {
        DriverError::Duckdb(e) => Some(e.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v0.2 security review #3: a read-only session runs nothing DuckDB's
    /// parser sees as more than one statement, whatever DBreak's splitter
    /// thinks (nested comments hide the tail from it).
    #[test]
    fn read_only_sessions_refuse_hidden_second_statements() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("create table t (a int); insert into t values (1)")
            .unwrap();
        for ok in [
            "select * from t",
            "select a /* a comment */ from t -- tail",
            "select 'x;y' as s",
            "show tables",
        ] {
            assert!(one_statement(&c, ok).is_ok(), "{ok}");
        }
        for bad in [
            "select 1 /* /* */ ' */; delete from t; --'",
            "select 1; select 2",
            "select 1 /* x */; delete from t",
        ] {
            assert!(one_statement(&c, bad).is_err(), "{bad}");
        }
        let n: i64 = c
            .query_row("select count(*) from t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "nothing ran");
    }

    #[test]
    fn a_failed_clone_does_not_leave_an_unused_instance() {
        let mut dbs: HashMap<String, SharedDb<u32>> = HashMap::new();
        // Opened, the clone fails: nothing stays registered.
        let e = checkout(&mut dbs, "a", || Ok(1), |_| bail!("no clone"));
        assert!(e.is_err());
        assert!(dbs.is_empty());
        // A used instance stays when a later clone fails.
        assert_eq!(
            checkout(&mut dbs, "a", || Ok(1), |b| Ok(*b + 1)).unwrap(),
            2
        );
        assert!(checkout(&mut dbs, "a", || Ok(9), |_| bail!("no clone")).is_err());
        assert_eq!(dbs.get("a").map(|s| s.users), Some(1));
        // A failed open registers nothing.
        assert!(checkout(&mut dbs, "b", || bail!("no file"), |b: &u32| Ok(*b)).is_err());
        assert!(!dbs.contains_key("b"));
    }

    #[test]
    fn dates_and_times_print_like_duckdb() {
        assert_eq!(fmt_date(0), "1970-01-01");
        assert_eq!(fmt_date(20_429), "2025-12-07");
        assert_eq!(fmt_date(-1), "1969-12-31");
        assert_eq!(fmt_time(30_605_000_000), "08:30:05");
        assert_eq!(fmt_time(30_605_250_000), "08:30:05.25");
        assert_eq!(
            fmt_timestamp(1_765_096_205_000_000, false),
            "2025-12-07 08:30:05"
        );
        assert_eq!(fmt_timestamp(0, true), "1970-01-01 00:00:00+00");
        assert_eq!(
            fmt_interval(14, 3, 3_600_000_000_000),
            "1 year 2 months 3 days 01:00:00"
        );
        assert_eq!(fmt_interval(0, 0, 0), "00:00:00");
    }

    #[test]
    fn index_columns_from_sql() {
        assert_eq!(index_columns("CREATE INDEX i ON t(note);"), ["note"]);
        assert_eq!(
            index_columns("CREATE UNIQUE INDEX i ON t (a, \"b\")"),
            ["a", "b"]
        );
        assert!(index_columns("CREATE INDEX i ON t(lower(a))").is_empty());
    }

    #[test]
    fn read_only_refuses_writes_only() {
        assert!(refuse_write(true, "select 1").is_ok());
        assert!(refuse_write(true, "insert into t values (1)").is_err());
        assert!(refuse_write(false, "insert into t values (1)").is_ok());
        assert!(returns_rows("insert into t values (1) returning id"));
        assert!(!returns_rows("create table t (a int)"));
        assert!(returns_rows("describe t"));
    }

    /// Two sessions of one in-memory source share the instance; the views
    /// of its data files exist for both; the instance closes with the last.
    #[test]
    fn memory_sessions_share_one_instance_with_file_views() {
        let dir = std::env::temp_dir().join(format!("dbreak-duck-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let csv = dir.join("sales.csv");
        std::fs::write(&csv, "id,amount\n1,10.5\n2,20\n").unwrap();
        let info = ConnectionInfo {
            engine: Engine::Duckdb,
            path: ":memory:".into(),
            key: "duck-share-test".into(),
            data_files: vec![csv.to_string_lossy().into_owned()],
            ..Default::default()
        };
        let (k1, a) = session_conn(&info).unwrap();
        let (k2, b) = session_conn(&info).unwrap();
        assert_eq!(k1, k2);
        a.execute_batch("create table t (x int); insert into t values (7)")
            .unwrap();
        let x: i32 = b.query_row("select x from t", [], |r| r.get(0)).unwrap();
        assert_eq!(x, 7);
        let n: i64 = b
            .query_row("select count(*) from sales", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2);
        drop((a, b));
        release(&k1);
        release(&k2);
        assert!(DBS.lock().unwrap().get(&k1).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// DuckDB's own EXPLAIN output (both forms) reaches the plan parser.
    #[test]
    fn explain_json_parses_as_a_plan() {
        let mut c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "create table t (id int primary key, n int); \
             insert into t select range, range from range(100)",
        )
        .unwrap();
        for analyze in [false, true] {
            let sql = DUCKDB
                .explain("select count(*) from t where n > 5", analyze)
                .unwrap();
            let RunOutcome::Rows(page) =
                run_blocking(&mut c, &sql, &[], 0, 100, RunMode::Console).unwrap()
            else {
                panic!("no rows");
            };
            let plan = dbreak_core::plan::from_page(&page).expect("plan");
            let flat = plan.root.flatten();
            assert!(
                flat.iter()
                    .any(|(_, n)| n.node_type == "SEQ_SCAN" && n.full_scan),
                "{analyze}: {flat:?}"
            );
            if analyze {
                assert!(flat.iter().any(|(_, n)| n.actual_rows.is_some()));
            }
        }
    }
}
