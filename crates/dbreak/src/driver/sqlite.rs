//! SQLite driver on rusqlite (bundled): a file or a shared in-memory
//! database. rusqlite is blocking, so every call runs on
//! `tokio::task::spawn_blocking` with the connection behind a mutex; the
//! worker shape (one session, one request at a time) stays the same.
//! Introspection reads `sqlite_master` and the `pragma_*` table functions.

use std::collections::HashMap;
use std::path::PathBuf;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, InterruptHandle, OpenFlags, params_from_iter};

use super::*;

// ------------------------------------------------------------------ dialect

pub struct Sqlite;
pub static SQLITE: Sqlite = Sqlite;

/// SQLite keywords for completion (the common list plus its own words).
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
    "inner",
    "cross",
    "on",
    "using",
    "group by",
    "order by",
    "limit",
    "offset",
    "insert into",
    "insert or replace into",
    "insert or ignore into",
    "values",
    "update",
    "set",
    "delete from",
    "create table",
    "create index",
    "drop table",
    "alter table",
    "with",
    "recursive",
    "returning",
    "distinct",
    "having",
    "union",
    "case",
    "when",
    "then",
    "else",
    "end",
    "like",
    "glob",
    "between",
    "exists",
    "true",
    "false",
    "begin",
    "commit",
    "rollback",
    "explain query plan",
    "pragma",
    "attach database",
    "vacuum",
    "primary key",
    "autoincrement",
    "references",
    "default",
    "without rowid",
    "strict",
    "index",
    "view",
    "rowid",
    "count(*)",
    "ifnull",
    "coalesce",
    "date('now')",
    "datetime('now')",
    "json_extract",
];

impl Dialect for Sqlite {
    fn engine(&self) -> Engine {
        Engine::Sqlite
    }
    fn name(&self) -> &'static str {
        "SQLite"
    }
    /// Same rule as PostgreSQL: double quotes, only when needed (SQLite
    /// folds nothing, but lower-case names need no quotes either way).
    fn quote_ident(&self, s: &str) -> String {
        crate::sql::quote_ident(s)
    }
    fn literal(&self, v: Option<&str>) -> String {
        crate::sql::literal(v)
    }
    fn placeholder(&self, n: usize) -> String {
        format!("?{n}")
    }
    /// Declared type → affinity (sqlite.org/datatype3.html, rule order),
    /// with date / bool / json names on top since apps declare them.
    fn kind_of(&self, type_name: &str) -> TypeKind {
        let t = type_name.to_ascii_uppercase();
        if t.contains("JSON") {
            TypeKind::Json
        } else if t.starts_with("BOOL") {
            TypeKind::Bool
        } else if t.contains("DATE") || t.contains("TIME") {
            TypeKind::Date
        } else if t.contains("INT") {
            TypeKind::Number
        } else if t.contains("CHAR") || t.contains("CLOB") || t.contains("TEXT") {
            TypeKind::Text
        } else if t.contains("BLOB") {
            TypeKind::Bytes
        } else if t.contains("REAL")
            || t.contains("FLOA")
            || t.contains("DOUB")
            || t.contains("NUMERIC")
            || t.contains("DECIMAL")
        {
            TypeKind::Number
        } else {
            TypeKind::Text
        }
    }
    fn keywords(&self) -> &'static [&'static str] {
        KEYWORDS
    }
    /// `pragma x` reads, `pragma x = y` sets; `vacuum`, `attach`, `reindex` write.
    fn is_read(&self, sql: &str) -> bool {
        let lower = sql.trim_start().to_ascii_lowercase();
        if lower.starts_with("pragma") {
            return !lower.contains('=');
        }
        crate::sql::classify(sql) == crate::sql::Access::Read
    }
    fn explain(&self, sql: &str, _analyze: bool) -> Option<String> {
        Some(format!("explain query plan {sql}"))
    }
    fn row_id(&self) -> Option<&'static str> {
        Some("rowid")
    }
    fn default_keyword(&self) -> bool {
        false
    }
    fn text_like(&self, col: &str, pattern: &str, negate: bool) -> String {
        // LIKE is case-insensitive for ASCII in SQLite; it has no default
        // escape character, so name the one `like_escape` uses.
        let not = if negate { "not " } else { "" };
        format!("cast({col} as text) {not}like {pattern} escape '\\'")
    }
    fn distinct_from(&self, col: &str, lit: &str) -> String {
        format!("{col} is not {lit}")
    }
    fn regex_match(&self, _col: &str, _pattern: &str) -> Option<String> {
        None
    }
    fn binds_parameters(&self) -> bool {
        true
    }
    fn ddl_note(&self) -> &'static str {
        "as stored by SQLite (sqlite_master.sql, with its indexes)"
    }
}

// ------------------------------------------------------------------ driver

pub struct SqliteDriver {
    conn: Arc<Mutex<Connection>>,
    interrupt: Arc<InterruptHandle>,
    /// How to reopen the file (read-only on / off).
    target: Target,
}

#[derive(Clone)]
enum Target {
    File(PathBuf),
    /// A shared-cache in-memory database named after the data source, so the
    /// introspection session and every console see the same tables.
    Memory(String),
}

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(rest))
            .unwrap_or_else(|| PathBuf::from(path)),
        None => PathBuf::from(path),
    }
}

fn target_of(info: &ConnectionInfo) -> Target {
    let p = info.path.trim();
    if p.is_empty() || p == ":memory:" {
        let key: String = info
            .key
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        Target::Memory(format!("file:dbreak-{key}?mode=memory&cache=shared"))
    } else {
        Target::File(expand_home(p))
    }
}

fn open(target: &Target, read_only: bool) -> anyhow::Result<Connection> {
    let base = OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = match target {
        Target::File(path) => {
            if !path.exists() {
                anyhow::bail!(
                    "no such database file: {} (use \"Create new\" in the editor)",
                    path.display()
                );
            }
            let mode = if read_only {
                OpenFlags::SQLITE_OPEN_READ_ONLY
            } else {
                OpenFlags::SQLITE_OPEN_READ_WRITE
            };
            Connection::open_with_flags(path, base | mode)?
        }
        Target::Memory(uri) => {
            let c = Connection::open_with_flags(
                uri,
                base | OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
            )?;
            // A read-only open of a shared memory database would see none of
            // it; query_only refuses writes the same way.
            if read_only {
                c.pragma_update(None, "query_only", true)?;
            }
            c
        }
    };
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    // Foreign keys are off by default in SQLite; DataGrip users expect the
    // same refusals they get from a server.
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(conn)
}

/// Create an empty database file (the editor's "Create new").
pub fn create_file(path: &str) -> anyhow::Result<()> {
    let p = expand_home(path);
    if p.exists() {
        anyhow::bail!("{} already exists", p.display());
    }
    if let Some(dir) = p.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    let c = Connection::open(&p)?;
    // An empty file is a valid database; write the header now.
    c.execute_batch("pragma user_version = 0; vacuum;")?;
    Ok(())
}

impl SqliteDriver {
    pub async fn connect(info: &ConnectionInfo) -> anyhow::Result<Self> {
        let target = target_of(info);
        let t = target.clone();
        let read_only = info.read_only;
        let conn = tokio::task::spawn_blocking(move || open(&t, read_only)).await??;
        Ok(Self {
            interrupt: Arc::new(conn.get_interrupt_handle()),
            conn: Arc::new(Mutex::new(conn)),
            target,
        })
    }

    /// Run `f` with the connection on the blocking pool.
    fn blocking<T, F>(&self, f: F) -> DbFuture<'static, T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> anyhow::Result<T> + Send + 'static,
    {
        let conn = self.conn.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let mut c = conn
                    .lock()
                    .map_err(|_| anyhow::anyhow!("connection lock poisoned"))?;
                f(&mut c)
            })
            .await?
        })
    }
}

/// A value as the grid shows it: integers and reals as SQLite prints them,
/// blobs as `\x…` hex (same as PostgreSQL's bytea, so the viewer decodes them).
fn text_of(v: ValueRef<'_>) -> Option<String> {
    match v {
        ValueRef::Null => None,
        ValueRef::Integer(i) => Some(i.to_string()),
        ValueRef::Real(f) => Some(format!("{f:?}")),
        ValueRef::Text(t) => Some(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => {
            let mut s = String::with_capacity(2 + b.len() * 2);
            s.push_str("\\x");
            for byte in b {
                s.push_str(&format!("{byte:02x}"));
            }
            Some(s)
        }
    }
}

/// Storage class of a value, the type name of an expression column.
fn class_of(v: ValueRef<'_>) -> Option<&'static str> {
    match v {
        ValueRef::Null => None,
        ValueRef::Integer(_) => Some("integer"),
        ValueRef::Real(_) => Some("real"),
        ValueRef::Text(_) => Some("text"),
        ValueRef::Blob(_) => Some("blob"),
    }
}

fn run_blocking(
    conn: &mut Connection,
    sql: &str,
    params: &[Option<String>],
    offset: usize,
    page_size: usize,
    mode: RunMode,
) -> anyhow::Result<RunOutcome> {
    let mut stmt = conn.prepare(sql)?;
    let n = stmt.column_count();
    let args = params_from_iter(params.iter().map(|p| p.as_deref()));
    if n == 0 {
        return Ok(RunOutcome::Affected(stmt.execute(args)? as u64));
    }
    let names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
    let mut types: Vec<Option<String>> = stmt
        .columns()
        .map(|c| c.decl_type().map(|t| t.to_ascii_lowercase()))
        .collect();
    let mut page = PageBuilder::new(offset, page_size, mode);
    let mut rows = stmt.query(args)?;
    while let Some(row) = rows.next()? {
        let mut cells = Vec::with_capacity(n);
        for (i, ty) in types.iter_mut().enumerate() {
            let v = row.get_ref(i)?;
            if ty.is_none() {
                *ty = class_of(v).map(str::to_owned);
            }
            cells.push(text_of(v));
        }
        page.push(cells);
    }
    let columns = names
        .into_iter()
        .zip(types)
        .map(|(name, ty)| Column::new(name, ty.unwrap_or_default(), &SQLITE))
        .collect();
    Ok(RunOutcome::Rows(page.finish(columns)))
}

/// Referential action words (`CASCADE`, `SET NULL`) → `pg_constraint` codes.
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

fn list(cols: &[String]) -> String {
    cols.iter()
        .map(|c| crate::sql::quote_ident(c))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Upper bound for the row-count badge: count at most this many rows.
const COUNT_CAP: i64 = 1_000_000;

fn load_schema_blocking(conn: &mut Connection) -> anyhow::Result<Vec<TableInfo>> {
    let schema = "main".to_owned();
    let mut q = conn.prepare(
        "select type, name, sql from sqlite_master \
         where type in ('table', 'view') and name not like 'sqlite_%' order by name",
    )?;
    let objects: Vec<(String, String, Option<String>)> = q
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    drop(q);

    let mut tables: Vec<TableInfo> = Vec::new();
    // FKs whose `to` is NULL reference the parent's primary key: filled after.
    let mut pending_refs: Vec<(usize, usize)> = Vec::new();
    for (i, (kind, name, sql)) in objects.iter().enumerate() {
        let is_view = kind == "view";
        let mut t = TableInfo {
            oid: i as u32 + 1,
            schema: schema.clone(),
            name: name.clone(),
            kind: if is_view { "VIEW" } else { "TABLE" }.into(),
            ..Default::default()
        };

        let mut cols = conn.prepare(
            "select name, type, \"notnull\", dflt_value, pk from pragma_table_info(?1) order by cid",
        )?;
        let raw: Vec<(String, String, bool, Option<String>, i64)> = cols
            .query_map([name], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<_, _>>()?;
        drop(cols);
        let mut pk: Vec<(i64, String)> = raw
            .iter()
            .filter(|c| c.4 > 0)
            .map(|c| (c.4, c.0.clone()))
            .collect();
        pk.sort();
        let pk: Vec<String> = pk.into_iter().map(|(_, n)| n).collect();
        // INTEGER PRIMARY KEY is the rowid: it fills itself in.
        let rowid_alias = pk.len() == 1
            && raw
                .iter()
                .any(|c| c.0 == pk[0] && c.1.eq_ignore_ascii_case("integer"));
        for (cname, ty, notnull, dflt, k) in &raw {
            let auto = rowid_alias && *k > 0;
            t.columns.push(ColumnInfo {
                name: cname.clone(),
                data_type: ty.to_ascii_lowercase(),
                nullable: !notnull && !auto,
                is_pk: *k > 0,
                has_default: dflt.is_some() || auto,
                default: dflt.clone(),
                identity: if auto { "d".into() } else { String::new() },
                ..Default::default()
            });
        }

        if !is_view {
            // Indexes first: the PK and UNIQUE constraints are named after them.
            let mut il = conn.prepare(
                "select name, \"unique\", origin from pragma_index_list(?1) order by name",
            )?;
            let idx: Vec<(String, bool, String)> = il
                .query_map([name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<_, _>>()?;
            drop(il);
            let mut pk_name: Option<String> = None;
            let mut index_sql: Vec<String> = Vec::new();
            for (iname, unique, origin) in idx {
                let mut ic =
                    conn.prepare("select name from pragma_index_info(?1) order by seqno")?;
                let icols: Vec<String> = ic
                    .query_map([&iname], |r| r.get::<_, Option<String>>(0))?
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .flatten()
                    .collect();
                drop(ic);
                let stored: Option<String> = conn
                    .query_row(
                        "select sql from sqlite_master where type = 'index' and name = ?1",
                        [&iname],
                        |r| r.get(0),
                    )
                    .ok()
                    .flatten();
                if let Some(s) = &stored {
                    index_sql.push(format!("{s};"));
                }
                let definition = stored.unwrap_or_else(|| {
                    format!(
                        "create {}index {} on {} ({})",
                        if unique { "unique " } else { "" },
                        crate::sql::quote_ident(&iname),
                        crate::sql::quote_ident(name),
                        list(&icols)
                    )
                });
                match origin.as_str() {
                    "pk" => pk_name = Some(iname.clone()),
                    "u" => t.constraints.push(ConstraintInfo {
                        name: iname.clone(),
                        kind: "u".into(),
                        definition: format!("UNIQUE ({})", list(&icols)),
                        columns: icols.clone(),
                        ..Default::default()
                    }),
                    _ => {}
                }
                t.indexes.push(IndexInfo {
                    name: iname,
                    definition,
                    primary: origin == "pk",
                    unique,
                    columns: icols,
                });
            }
            if !pk.is_empty() {
                t.constraints.insert(
                    0,
                    ConstraintInfo {
                        name: pk_name.unwrap_or_else(|| format!("{name}_pk")),
                        kind: "p".into(),
                        definition: format!("PRIMARY KEY ({})", list(&pk)),
                        columns: pk.clone(),
                        ..Default::default()
                    },
                );
            }

            let mut fk = conn.prepare(
                "select id, \"table\", \"from\", \"to\", on_update, on_delete \
                 from pragma_foreign_key_list(?1) order by id, seq",
            )?;
            type FkRow = (i64, String, String, Option<String>, String, String);
            let fks: Vec<FkRow> = fk
                .query_map([name], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                })?
                .collect::<Result<_, _>>()?;
            drop(fk);
            let mut by_id: Vec<(i64, Vec<&FkRow>)> = Vec::new();
            for r in &fks {
                match by_id.iter_mut().find(|(id, _)| *id == r.0) {
                    Some((_, v)) => v.push(r),
                    None => by_id.push((r.0, vec![r])),
                }
            }
            for (id, parts) in by_id {
                let first = parts[0];
                let own: Vec<String> = parts.iter().map(|p| p.2.clone()).collect();
                let refs: Vec<String> = parts.iter().filter_map(|p| p.3.clone()).collect();
                t.constraints.push(ConstraintInfo {
                    name: format!("fk_{name}_{id}"),
                    kind: "f".into(),
                    definition: String::new(),
                    columns: own,
                    ref_table: Some((schema.clone(), first.1.clone())),
                    ref_columns: refs,
                    on_delete: action_code(&first.5),
                    on_update: action_code(&first.4),
                });
                pending_refs.push((tables.len(), t.constraints.len() - 1));
            }

            let quoted = crate::sql::quote_ident(name);
            t.row_estimate = conn
                .query_row(
                    &format!("select count(*) from (select 1 from {quoted} limit {COUNT_CAP})"),
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .ok();
            let mut ddl = sql.clone().unwrap_or_default();
            ddl.push_str(";\n");
            for s in index_sql {
                ddl.push('\n');
                ddl.push_str(&s);
                ddl.push('\n');
            }
            t.ddl = Some(ddl);
        } else {
            t.view_def = sql.clone();
            t.ddl = sql.as_ref().map(|s| format!("{s};\n"));
        }
        tables.push(t);
    }

    // Fill FK targets that name no columns (= the parent's primary key) and
    // write each FK's definition now that both ends are known.
    let pks: HashMap<String, Vec<String>> = tables
        .iter()
        .map(|t| {
            let pk = t
                .columns
                .iter()
                .filter(|c| c.is_pk)
                .map(|c| c.name.clone())
                .collect();
            (t.name.clone(), pk)
        })
        .collect();
    for (ti, ki) in pending_refs {
        let k = &mut tables[ti].constraints[ki];
        let parent = k
            .ref_table
            .as_ref()
            .map(|r| r.1.clone())
            .unwrap_or_default();
        if k.ref_columns.is_empty() {
            k.ref_columns = pks.get(&parent).cloned().unwrap_or_default();
        }
        let mut def = format!(
            "FOREIGN KEY ({}) REFERENCES {}({})",
            list(&k.columns),
            crate::sql::quote_ident(&parent),
            list(&k.ref_columns)
        );
        if k.on_delete != "a" {
            def.push_str(&format!(
                " ON DELETE {}",
                fk_action(&k.on_delete).to_uppercase()
            ));
        }
        if k.on_update != "a" {
            def.push_str(&format!(
                " ON UPDATE {}",
                fk_action(&k.on_update).to_uppercase()
            ));
        }
        k.definition = def;
    }
    Ok(tables)
}

fn export_blocking(
    conn: &mut Connection,
    job: ExportJob,
    progress: tokio::sync::mpsc::UnboundedSender<usize>,
) -> anyhow::Result<(usize, bool)> {
    use std::io::Write;
    use std::sync::atomic::Ordering;
    let sql = job.sql.trim().trim_end_matches(';');
    let mut stmt = conn.prepare(sql)?;
    let n = stmt.column_count();
    let names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
    let mut types: Vec<Option<String>> = stmt
        .columns()
        .map(|c| c.decl_type().map(|t| t.to_ascii_lowercase()))
        .collect();
    if let Some(dir) = job.path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::io::BufWriter::new(std::fs::File::create(&job.path)?);
    let mut writer: Option<crate::export::Writer> = None;
    let mut batch: Vec<Vec<Option<String>>> = Vec::new();
    let mut cancelled = false;
    let mut rows = stmt.query([])?;
    let mut flush = |batch: &mut Vec<Vec<Option<String>>>,
                     writer: &mut Option<crate::export::Writer>,
                     types: &[Option<String>]|
     -> anyhow::Result<()> {
        if writer.is_none() {
            let columns = names
                .iter()
                .zip(types)
                .map(|(n, t)| Column::new(n.clone(), t.clone().unwrap_or_default(), &SQLITE))
                .collect();
            let (w, head) =
                crate::export::Writer::start_with(job.format.clone(), job.opts.clone(), columns)
                    .map_err(anyhow::Error::msg)?;
            file.write_all(head.as_bytes())?;
            *writer = Some(w);
        }
        let w = writer.as_mut().expect("writer");
        if !batch.is_empty() {
            file.write_all(w.chunk(batch).as_bytes())?;
            batch.clear();
            let _ = progress.send(w.rows());
        }
        Ok(())
    };
    while let Some(row) = rows.next()? {
        let mut cells = Vec::with_capacity(n);
        for (i, ty) in types.iter_mut().enumerate() {
            let v = row.get_ref(i)?;
            if ty.is_none() {
                *ty = class_of(v).map(str::to_owned);
            }
            cells.push(text_of(v));
        }
        batch.push(cells);
        if batch.len() >= job.fetch.max(1) {
            flush(&mut batch, &mut writer, &types)?;
            if job.cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
        }
    }
    flush(&mut batch, &mut writer, &types)?;
    if let Some(w) = &writer {
        file.write_all(&w.finish_bytes().map_err(anyhow::Error::msg)?)?;
    }
    file.flush()?;
    Ok((writer.map(|w| w.rows()).unwrap_or(0), cancelled))
}

impl Driver for SqliteDriver {
    fn dialect(&self) -> &'static dyn Dialect {
        &SQLITE
    }
    fn load_schema(&mut self) -> DbFuture<'_, Vec<TableInfo>> {
        self.blocking(load_schema_blocking)
    }
    /// X6: SQLite has no routines; its triggers come from `sqlite_master`.
    fn load_routines(&mut self) -> DbFuture<'_, Vec<RoutineInfo>> {
        self.blocking(|c| {
            let mut st = c.prepare(
                "select name, tbl_name, coalesce(sql, '') from sqlite_master \
                 where type = 'trigger' order by tbl_name, name",
            )?;
            let rows = st.query_map([], |r| {
                Ok(RoutineInfo {
                    schema: "main".into(),
                    name: r.get(0)?,
                    kind: "TRIGGER".into(),
                    args: String::new(),
                    table: r.get(1)?,
                    definition: format!("{};", r.get::<_, String>(2)?),
                })
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }
    fn run<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Option<String>],
        offset: usize,
        page_size: usize,
        mode: RunMode,
    ) -> DbFuture<'a, RunOutcome> {
        let sql = sql.to_owned();
        let params = params.to_vec();
        self.blocking(move |c| run_blocking(c, &sql, &params, offset, page_size, mode))
    }
    fn batch<'a>(&'a mut self, sql: &'a str) -> DbFuture<'a, ()> {
        let sql = sql.to_owned();
        self.blocking(move |c| Ok(c.execute_batch(&sql)?))
    }
    fn execute_dml<'a>(&'a mut self, d: &'a Dml) -> DbFuture<'a, u64> {
        let sql = d.sql.clone();
        let params = d.params.clone();
        self.blocking(move |c| {
            let mut stmt = c.prepare(&sql)?;
            let n = stmt.execute(params_from_iter(params.iter().map(|p| p.as_deref())))?;
            Ok(n as u64)
        })
    }
    /// A file reopens read-only / read-write (`SQLITE_OPEN_READ_ONLY`); a
    /// memory database toggles `query_only`.
    fn set_read_only(&mut self, on: bool) -> DbFuture<'_, ()> {
        let target = self.target.clone();
        let conn = self.conn.clone();
        let fut = async move {
            tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
                let mut c = conn
                    .lock()
                    .map_err(|_| anyhow::anyhow!("connection lock poisoned"))?;
                match &target {
                    Target::File(_) => *c = open(&target, on)?,
                    Target::Memory(_) => c.pragma_update(None, "query_only", on)?,
                }
                Ok(())
            })
            .await?
        };
        Box::pin(async move {
            fut.await?;
            // A reopened connection has a new interrupt handle.
            let c = self
                .conn
                .lock()
                .map_err(|_| anyhow::anyhow!("connection lock poisoned"))?;
            self.interrupt = Arc::new(c.get_interrupt_handle());
            Ok(())
        })
    }
    /// One pass over the result on the blocking pool; progress comes back
    /// through a channel while the worker waits.
    fn export<'a>(
        &'a mut self,
        job: ExportJob,
        _in_tx: bool,
        progress: &'a dyn Fn(usize),
    ) -> DbFuture<'a, (usize, bool)> {
        let conn = self.conn.clone();
        Box::pin(async move {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<usize>();
            let handle = tokio::task::spawn_blocking(move || {
                let mut c = conn
                    .lock()
                    .map_err(|_| anyhow::anyhow!("connection lock poisoned"))?;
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
    /// `sqlite3_interrupt`: the running statement stops with SQLITE_INTERRUPT.
    fn canceller(&self) -> Option<Canceller> {
        let h = self.interrupt.clone();
        Some(Arc::new(move || h.interrupt()))
    }
}

/// "Test connection": open, read the library version, close.
pub fn test_connection(info: &ConnectionInfo) -> Result<(String, u128, u128), String> {
    let started = Instant::now();
    let c = open(&target_of(info), info.read_only).map_err(|e| super::describe(&e))?;
    let connect_ms = started.elapsed().as_millis();
    let t = Instant::now();
    let v: String = c
        .query_row("select sqlite_version()", [], |r| r.get(0))
        .map_err(|e| super::describe(&e.into()))?;
    Ok((format!("SQLite {v}"), connect_ms, t.elapsed().as_millis()))
}

/// SQLite's message plus its extended result code name.
pub fn describe(e: &anyhow::Error) -> Option<String> {
    match e.downcast_ref::<rusqlite::Error>()? {
        rusqlite::Error::SqliteFailure(err, msg) => Some(format!(
            "[{:?}] {}",
            err.code,
            msg.clone().unwrap_or_else(|| err.to_string())
        )),
        other => Some(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn sqlite_dialect() {
        let d = dialect(Engine::Sqlite);
        assert_eq!(d.engine(), Engine::Sqlite);
        assert_eq!(d.quote_ident("orders"), "orders");
        assert_eq!(d.quote_ident("Order Items"), "\"Order Items\"");
        assert_eq!(d.literal(Some("it's")), "'it''s'");
        assert_eq!(d.placeholder(3), "?3");
        assert_eq!(d.param_cast("integer"), "");
        assert_eq!(d.paging(500, 501), " limit 501 offset 500");
        assert_eq!(d.kind_of("INTEGER"), TypeKind::Number);
        assert_eq!(d.kind_of("decimal(10, 2)"), TypeKind::Number);
        assert_eq!(d.kind_of("varchar(40)"), TypeKind::Text);
        assert_eq!(d.kind_of("datetime"), TypeKind::Date);
        assert_eq!(d.kind_of("boolean"), TypeKind::Bool);
        assert_eq!(d.kind_of("json"), TypeKind::Json);
        assert_eq!(d.kind_of("blob"), TypeKind::Bytes);
        assert!(d.is_read("pragma table_info(orders)"));
        assert!(!d.is_read("pragma foreign_keys = off"));
        assert!(!d.is_read("insert or replace into t values (1)"));
        assert!(d.is_read("with x as (select 1) select * from x"));
        assert_eq!(
            d.explain("select 1", true).as_deref(),
            Some("explain query plan select 1")
        );
        assert_eq!(d.row_id(), Some("rowid"));
        assert!(!d.default_keyword());
        assert!(d.binds_parameters());
        let (sql, names) = d.placeholders("select * from t where a = :a and b = :b or a = :a");
        assert_eq!(sql, "select * from t where a = ?1 and b = ?2 or a = ?1");
        assert_eq!(names, vec!["a", "b"]);
        assert_eq!(
            d.text_like("name", "'%a%'", false),
            "cast(name as text) like '%a%' escape '\\'"
        );
    }

    /// A worker session on a fresh shared in-memory database.
    fn session(key: &str, read_only: bool) -> DbHandle {
        let h = DbHandle::spawn(|| {});
        h.send(Request::Connect(ConnectionInfo {
            engine: Engine::Sqlite,
            path: ":memory:".into(),
            key: key.into(),
            read_only,
            ..Default::default()
        }));
        match wait(&h) {
            Response::Connected(label) => assert_eq!(label, ":memory:"),
            other => panic!("connect: {other:?}"),
        }
        h
    }

    fn wait(h: &DbHandle) -> Response {
        for _ in 0..500 {
            if let Some(r) = h.try_recv() {
                return r;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("no response");
    }

    fn run(h: &DbHandle, sql: &str, offset: usize, mode: RunMode) -> Response {
        h.send(Request::Run {
            id: 1,
            sql: sql.into(),
            params: Vec::new(),
            offset,
            page_size: 500,
            mode,
        });
        wait(h)
    }

    fn exec(h: &DbHandle, sql: &str) {
        match run(h, sql, 0, RunMode::Console) {
            Response::Affected { .. } => {}
            other => panic!("{sql}: {other:?}"),
        }
    }

    #[test]
    fn sqlite_introspection_reads_keys_indexes_and_counts() {
        let h = session("introspect", false);
        exec(
            &h,
            "create table parent (id integer primary key, code text not null unique)",
        );
        exec(
            &h,
            "create table child (a integer, b integer, parent_id integer references parent on delete cascade, \
             note text default 'x', primary key (a, b))",
        );
        exec(&h, "create index child_note on child (note)");
        exec(&h, "create view v as select * from child");
        exec(&h, "insert into parent (code) values ('p1'), ('p2')");
        h.send(Request::LoadSchema);
        let tables = match wait(&h) {
            Response::Schema(t) => t,
            other => panic!("{other:?}"),
        };
        let names: Vec<&str> = tables.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["child", "parent", "v"]);
        let child = &tables[0];
        assert_eq!(child.schema, "main");
        let pk = child
            .constraints
            .iter()
            .find(|k| k.kind == "p")
            .expect("pk");
        assert_eq!(pk.columns, vec!["a", "b"]);
        let fk = child
            .constraints
            .iter()
            .find(|k| k.kind == "f")
            .expect("fk");
        assert_eq!(fk.columns, vec!["parent_id"]);
        // `references parent` without columns = the parent's primary key.
        assert_eq!(fk.ref_columns, vec!["id"]);
        assert_eq!(fk.ref_table, Some(("main".into(), "parent".into())));
        assert_eq!(fk.on_delete, "c");
        assert!(
            fk.definition.contains("ON DELETE CASCADE"),
            "{}",
            fk.definition
        );
        assert!(
            child
                .indexes
                .iter()
                .any(|i| i.name == "child_note" && !i.unique)
        );
        // SQLite normalises the leading keywords to upper case.
        assert!(
            child
                .ddl
                .as_deref()
                .unwrap()
                .contains("CREATE INDEX child_note")
        );
        let parent = &tables[1];
        assert_eq!(parent.row_estimate, Some(2));
        assert!(parent.columns[0].is_pk && parent.columns[0].has_default);
        assert!(parent.constraints.iter().any(|k| k.kind == "u"));
        assert_eq!(tables[2].kind, "VIEW");
        // The ERD model builds from it like from PostgreSQL's.
        let m = crate::erd::model::Model::build(&tables, Some("main"));
        assert_eq!(m.relations.len(), 1);
    }

    #[test]
    fn sqlite_table_paging_uses_the_501_lookahead() {
        let h = session("paging", false);
        exec(&h, "create table t (n integer)");
        exec(
            &h,
            "with recursive g(n) as (select 1 union all select n + 1 from g where n < 1000) \
             insert into t select n from g",
        );
        let d = dialect(Engine::Sqlite);
        let page = |offset| {
            let sql = format!("select t.* from t t order by n{}", d.paging(offset, 501));
            match run(&h, &sql, offset, RunMode::Table) {
                Response::Rows { page, .. } => page,
                other => panic!("{other:?}"),
            }
        };
        let p = page(0);
        assert_eq!(p.rows.len(), 500);
        assert_eq!((p.total, p.precise), (501, false));
        assert_eq!(p.columns[0].kind, TypeKind::Number);
        let p = page(500);
        assert_eq!(p.rows.len(), 500);
        assert_eq!(p.rows[499][0].as_deref(), Some("1000"));
        assert_eq!((p.total, p.precise), (1000, true));
        match run(&h, "select * from t", 0, RunMode::LastPage) {
            Response::Rows { page, .. } => assert_eq!(page.offset, 500),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn sqlite_submit_by_rowid_without_a_primary_key() {
        let h = session("rowid", false);
        exec(&h, "create table log (msg text, n real)");
        exec(&h, "insert into log values ('a', 1.5), ('b', 2.0)");
        let rows = match run(&h, "select t.*, t.rowid from log t", 0, RunMode::Table) {
            Response::Rows { page, .. } => page,
            other => panic!("{other:?}"),
        };
        assert_eq!(rows.columns[2].name, "rowid");
        assert_eq!(rows.rows[1][1].as_deref(), Some("2.0"));
        let rowid = rows.rows[1][2].clone();
        h.send(Request::Submit {
            id: 2,
            statements: vec![Dml {
                sql: "update main.log set msg = ?1 where rowid = ?2;".into(),
                preview: String::new(),
                params: vec![Some("changed".into()), rowid],
                expected: 1,
            }],
            commit: true,
        });
        match wait(&h) {
            Response::Submitted { rows, .. } => assert_eq!(rows, 1),
            other => panic!("{other:?}"),
        }
        match run(
            &h,
            "select msg from log where rowid = 2",
            0,
            RunMode::Console,
        ) {
            Response::Rows { page, .. } => assert_eq!(page.rows[0][0].as_deref(), Some("changed")),
            other => panic!("{other:?}"),
        }
        // A statement that touches the wrong number of rows rolls back.
        h.send(Request::Submit {
            id: 3,
            statements: vec![Dml {
                sql: "delete from log;".into(),
                preview: "delete from log;".into(),
                params: Vec::new(),
                expected: 1,
            }],
            commit: true,
        });
        match wait(&h) {
            Response::Error { statement, .. } => {
                assert_eq!(statement.as_deref(), Some("delete from log;"))
            }
            other => panic!("{other:?}"),
        }
        match run(&h, "select count(*) from log", 0, RunMode::Console) {
            Response::Rows { page, .. } => assert_eq!(page.rows[0][0].as_deref(), Some("2")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn sqlite_read_only_session_refuses_writes() {
        // A file opened with SQLITE_OPEN_READ_ONLY.
        let dir = std::env::temp_dir().join(format!("dbreak-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ro.sqlite");
        let _ = std::fs::remove_file(&file);
        create_file(file.to_str().unwrap()).unwrap();
        let c = Connection::open(&file).unwrap();
        c.execute_batch("create table t (n integer); insert into t values (1);")
            .unwrap();
        drop(c);
        let h = DbHandle::spawn(|| {});
        h.send(Request::Connect(ConnectionInfo {
            engine: Engine::Sqlite,
            path: file.to_string_lossy().into_owned(),
            read_only: true,
            ..Default::default()
        }));
        assert!(matches!(wait(&h), Response::Connected(_)));
        match run(&h, "insert into t values (2)", 0, RunMode::Console) {
            Response::Error { message, .. } => assert!(message.contains("readonly"), "{message}"),
            other => panic!("{other:?}"),
        }
        // The guard's write window reopens it read-write.
        h.send(Request::SetReadOnly(false));
        assert!(matches!(wait(&h), Response::Tx { .. }));
        assert!(matches!(
            run(&h, "insert into t values (2)", 0, RunMode::Console),
            Response::Affected { count: 1, .. }
        ));
        // A shared memory database uses query_only.
        let m = session("ro-memory", true);
        assert!(matches!(
            run(&m, "create table x (n integer)", 0, RunMode::Console),
            Response::Error { .. }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// W2c: Import from CSV through the worker (batched INSERTs), then a
    /// cancelled one that rolls back.
    #[test]
    fn sqlite_import_inserts_in_batches_and_cancel_rolls_back() {
        use crate::import::{CsvOptions, Guess, Job, Target, create_table_sql};
        let dir = std::env::temp_dir().join(format!("dbreak-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let csv = dir.join("menu.csv");
        let mut text = String::from("id,name,spicy\n");
        for i in 1..=1203 {
            text.push_str(&format!(
                "{i},\"ข้าว, {i}\",{}\n",
                if i % 2 == 0 { "yes" } else { "" }
            ));
        }
        std::fs::write(&csv, text).unwrap();
        let h = session("import", false);
        let t = |i, n: &str, ty: &str, guess| Target {
            file_col: i,
            name: n.into(),
            type_name: ty.into(),
            guess,
            nullable: true,
        };
        let columns = vec![
            t(0, "id", "INTEGER", Guess::Int),
            t(1, "name", "TEXT", Guess::Text),
            t(2, "spicy", "INTEGER", Guess::Bool),
        ];
        let mut job = Job {
            path: csv.clone(),
            csv: CsvOptions::default(),
            engine: Engine::Sqlite,
            table: "main.menu".into(),
            prelude: vec![create_table_sql(&SQLITE, "main.menu", &columns)],
            columns,
            copy: true,
            batch_rows: 500,
        };
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        h.send(Request::Import {
            id: 9,
            job: job.clone(),
            cancel: cancel.clone(),
        });
        let mut progress = Vec::new();
        loop {
            match wait(&h) {
                Response::ImportProgress { rows, total, .. } => {
                    assert_eq!(total, 1203);
                    progress.push(rows);
                }
                Response::Imported {
                    rows,
                    cancelled,
                    error,
                    method,
                    ..
                } => {
                    assert_eq!(
                        (rows, cancelled, error, method),
                        (1203, false, None, "INSERT")
                    );
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(progress, vec![0, 500, 1000, 1203]);
        match run(
            &h,
            "select count(*), sum(spicy), max(name) from menu",
            0,
            RunMode::Console,
        ) {
            Response::Rows { page, .. } => assert_eq!(
                page.rows[0],
                vec![
                    Some("1203".into()),
                    Some("601".into()),
                    Some("ข้าว, 999".into())
                ]
            ),
            other => panic!("{other:?}"),
        }
        // Cancelled before the first batch: nothing new is kept.
        job.prelude = Vec::new();
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        h.send(Request::Import {
            id: 10,
            job,
            cancel,
        });
        loop {
            match wait(&h) {
                Response::ImportProgress { .. } => {}
                Response::Imported { cancelled, .. } => {
                    assert!(cancelled);
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        match run(&h, "select count(*) from menu", 0, RunMode::Console) {
            Response::Rows { page, .. } => assert_eq!(page.rows[0][0].as_deref(), Some("1203")),
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlite_bind_parameters_and_plan() {
        let h = session("params", false);
        exec(&h, "create table t (n integer, s text)");
        exec(&h, "insert into t values (1, 'a'), (2, 'b'), (3, 'c')");
        let d = dialect(Engine::Sqlite);
        let (sql, names) = d.placeholders("select s from t where n >= :lo and n <= :hi");
        assert_eq!(names, vec!["lo", "hi"]);
        h.send(Request::Run {
            id: 1,
            sql,
            params: vec![Some("2".into()), Some("3".into())],
            offset: 0,
            page_size: 500,
            mode: RunMode::Console,
        });
        match wait(&h) {
            Response::Rows { page, .. } => assert_eq!(page.rows.len(), 2),
            other => panic!("{other:?}"),
        }
        let explain = d.explain("select * from t where n = 1", false).unwrap();
        match run(&h, &explain, 0, RunMode::Console) {
            Response::Rows { page, .. } => {
                let p = crate::plan::from_page(&page).expect("plan tree");
                assert!(p.root.label().starts_with("SCAN t"), "{}", p.root.label());
                assert!(p.root.full_scan);
            }
            other => panic!("{other:?}"),
        }
    }
}
