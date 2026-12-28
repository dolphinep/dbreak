//! SQLite driver on rusqlite (bundled): a file or a shared in-memory
//! database. rusqlite is blocking, so every call runs on
//! `tokio::task::spawn_blocking` with the connection behind a mutex; the
//! worker shape (one session, one request at a time) stays the same.
//! Introspection reads `sqlite_master` and the `pragma_*` table functions.

use dbreak_core::model::{ConstraintKind, RoutineKind};
use std::collections::HashMap;
use std::path::PathBuf;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, InterruptHandle, OpenFlags, params_from_iter};

use super::*;
pub use crate::dialect::sqlite::SQLITE;

// ------------------------------------------------------------------ driver

pub struct SqliteDriver {
    conn: Arc<Mutex<Connection>>,
    interrupt: Arc<InterruptHandle>,
    /// How to reopen the file (read-only on / off).
    target: Target,
    /// X9: the rest of a stream-cut result, stepped on demand.
    cursor: Option<LiteCursor>,
}

/// X9: rows of one batch and whether more follow.
type Batch = DbResult<(Vec<Vec<Option<String>>>, bool)>;

/// X9: an open result: a thread holds the connection lock and the stepped
/// statement, hands out `n` rows per request and finalizes the statement
/// (stepping no further) when the request channel closes.
struct LiteCursor {
    ask: Sender<usize>,
    rows: Receiver<Batch>,
    thread: thread::JoinHandle<()>,
    columns: Vec<Column>,
}

/// What the cursor thread answers first.
enum Head {
    Rows(Vec<Column>, Vec<Vec<Option<String>>>, bool),
    Affected(u64),
}

/// X9: run a read on its own thread with a stream cut: skip `offset`
/// rows, keep `page_size`, look one further; keep stepping only when asked.
fn open_cursor(
    conn: Arc<Mutex<Connection>>,
    sql: String,
    params: Vec<Option<String>>,
    offset: usize,
    page_size: usize,
) -> DbResult<(RunOutcome, Option<LiteCursor>)> {
    use std::sync::mpsc;
    let (ask_tx, ask_rx) = mpsc::channel::<usize>();
    let (head_tx, head_rx) = mpsc::sync_channel::<DbResult<Head>>(1);
    let (rows_tx, rows_rx) = mpsc::sync_channel::<Batch>(1);
    let thread = thread::Builder::new()
        .name("dbreak-sqlite-cursor".into())
        .spawn(move || {
            let run = || -> DbResult<()> {
                let c = conn.lock().map_err(|_| err!("connection lock poisoned"))?;
                let mut stmt = c.prepare(&sql)?;
                let n = stmt.column_count();
                let args = params_from_iter(params.iter().map(|p| p.as_deref()));
                if n == 0 {
                    let affected = stmt.execute(args)? as u64;
                    // The caller stops waiting when its session ends; nothing to tell then.
                    let _ = head_tx.send(Ok(Head::Affected(affected)));
                    return Ok(());
                }
                let names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
                let mut types: Vec<Option<String>> = stmt
                    .columns()
                    .map(|c| c.decl_type().map(|t| t.to_ascii_lowercase()))
                    .collect();
                let mut rows = stmt.query(args)?;
                let mut next_row =
                    |types: &mut Vec<Option<String>>| -> DbResult<Option<Vec<Option<String>>>> {
                        let Some(row) = rows.next()? else {
                            return Ok(None);
                        };
                        let mut cells = Vec::with_capacity(n);
                        for (i, ty) in types.iter_mut().enumerate() {
                            let v = row.get_ref(i)?;
                            if ty.is_none() {
                                *ty = class_of(v).map(str::to_owned);
                            }
                            cells.push(text_of(v));
                        }
                        Ok(Some(cells))
                    };
                for _ in 0..offset {
                    if next_row(&mut types)?.is_none() {
                        break;
                    }
                }
                // Rows plus a look-ahead; `pending` is the look-ahead.
                let mut pending: Option<Vec<Option<String>>> = None;
                let mut batch = |want: usize,
                                 types: &mut Vec<Option<String>>,
                                 pending: &mut Option<Vec<Option<String>>>|
                 -> DbResult<(Vec<Vec<Option<String>>>, bool)> {
                    let mut out: Vec<Vec<Option<String>>> = pending.take().into_iter().collect();
                    while out.len() < want {
                        match next_row(types)? {
                            Some(r) => out.push(r),
                            None => return Ok((out, false)),
                        }
                    }
                    *pending = next_row(types)?;
                    Ok((out, pending.is_some()))
                };
                let (first, more) = batch(page_size.max(1), &mut types, &mut pending)?;
                let columns: Vec<Column> = names
                    .iter()
                    .zip(&types)
                    .map(|(name, ty)| Column::new(name, ty.clone().unwrap_or_default(), &SQLITE))
                    .collect();
                if head_tx.send(Ok(Head::Rows(columns, first, more))).is_err() || !more {
                    return Ok(());
                }
                // Step on only when asked; a closed channel finalizes.
                while let Ok(want) = ask_rx.recv() {
                    let b = batch(want.max(1), &mut types, &mut pending);
                    let more = b.as_ref().is_ok_and(|(_, m)| *m);
                    if rows_tx.send(b).is_err() || !more {
                        break;
                    }
                }
                Ok(())
            };
            if let Err(e) = run() {
                // The caller stops waiting when its session ends; nothing to tell then.
                let _ = head_tx.send(Err(e));
            }
        })?;
    let head = head_rx
        .recv()
        .map_err(|_| err!("the SQLite cursor stopped"))??;
    match head {
        Head::Affected(n) => {
            join_cursor(thread, "SQLite");
            Ok((RunOutcome::Affected(n), None))
        }
        Head::Rows(columns, rows, more) => {
            let page = cut_page(columns.clone(), rows, offset, page_size, more);
            if !more {
                join_cursor(thread, "SQLite");
                return Ok((RunOutcome::Rows(page), None));
            }
            let cursor = LiteCursor {
                ask: ask_tx,
                rows: rows_rx,
                thread,
                columns,
            };
            Ok((RunOutcome::Rows(page), Some(cursor)))
        }
    }
}

#[derive(Clone)]
enum Target {
    File(PathBuf),
    /// A shared-cache in-memory database named after the data source, so the
    /// introspection session and every console see the same tables.
    Memory(String),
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
        Target::File(crate::env::expand_home(p))
    }
}

fn open(target: &Target, read_only: bool) -> DbResult<Connection> {
    let base = OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = match target {
        Target::File(path) => {
            if !path.exists() {
                bail!(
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
    conn.busy_timeout(Duration::from_secs(5))?;
    // Foreign keys are off by default in SQLite; DataGrip users expect the
    // same refusals they get from a server.
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(conn)
}

/// Create an empty database file (the editor's "Create new").
pub fn create_file(path: &str) -> DbResult<()> {
    let p = crate::env::expand_home(path);
    if p.exists() {
        bail!("{} already exists", p.display());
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
    pub async fn connect(info: &ConnectionInfo) -> DbResult<Self> {
        let target = target_of(info);
        let t = target.clone();
        let read_only = info.read_only;
        let conn = tokio::task::spawn_blocking(move || open(&t, read_only)).await??;
        Ok(Self {
            interrupt: Arc::new(conn.get_interrupt_handle()),
            conn: Arc::new(Mutex::new(conn)),
            target,
            cursor: None,
        })
    }

    /// Run `f` with the connection on the blocking pool.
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

/// A new database at `path` with what `script` makes, through a temp file:
/// a failed run never leaves half a database behind.
pub fn build_file(path: &std::path::Path, script: &str) -> DbResult<()> {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".part");
    let tmp = path.with_file_name(name);
    if tmp.exists() {
        std::fs::remove_file(&tmp)?;
    }
    let built = Connection::open(&tmp)
        .and_then(|c| c.execute_batch(script).map(|()| c))
        .and_then(|c| c.close().map_err(|(_, e)| e));
    if let Err(e) = built {
        std::fs::remove_file(&tmp).log_debug("remove the partial database");
        return Err(e.into());
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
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
) -> DbResult<RunOutcome> {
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

fn load_schema_blocking(conn: &mut Connection) -> DbResult<Vec<TableInfo>> {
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
                        kind: ConstraintKind::Unique,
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
                        kind: ConstraintKind::Primary,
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
                    kind: ConstraintKind::Foreign,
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
) -> DbResult<(usize, bool)> {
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
        std::fs::create_dir_all(dir).map_err(DriverError::LocalFile)?;
    }
    let mut file =
        std::io::BufWriter::new(create_export_file(&job.path).map_err(DriverError::LocalFile)?);
    let mut writer: Option<crate::export::Writer> = None;
    let mut batch: Vec<Vec<Option<String>>> = Vec::new();
    let mut cancelled = false;
    let mut rows = stmt.query([])?;
    let mut flush = |batch: &mut Vec<Vec<Option<String>>>,
                     writer: &mut Option<crate::export::Writer>,
                     types: &[Option<String>]|
     -> DbResult<()> {
        if writer.is_none() {
            let columns = names
                .iter()
                .zip(types)
                .map(|(n, t)| Column::new(n.clone(), t.clone().unwrap_or_default(), &SQLITE))
                .collect();
            let (w, head) = crate::export::Writer::start_with(
                &SQLITE,
                job.format.clone(),
                job.opts.clone(),
                columns,
            )
            .map_err(DriverError::msg)?;
            file.write_all(head.as_bytes())
                .map_err(DriverError::LocalFile)?;
            *writer = Some(w);
        }
        let w = writer.as_mut().expect("writer");
        if !batch.is_empty() {
            file.write_all(w.chunk(batch).as_bytes())
                .map_err(DriverError::LocalFile)?;
            batch.clear();
            // Progress is advisory: a gone receiver only means nobody watches.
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
        file.write_all(&w.finish_bytes().map_err(DriverError::msg)?)
            .map_err(DriverError::LocalFile)?;
    }
    file.flush().map_err(DriverError::LocalFile)?;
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
                    kind: RoutineKind::Trigger,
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
        if mode == RunMode::Stream && SQLITE.is_read(&sql) {
            // X9: a read is stepped only as far as the page needs.
            let conn = self.conn.clone();
            return Box::pin(async move {
                let (outcome, cursor) = tokio::task::spawn_blocking(move || {
                    open_cursor(conn, sql, params, offset, page_size)
                })
                .await??;
                self.cursor = cursor;
                Ok(outcome)
            });
        }
        self.blocking(move |c| run_blocking(c, &sql, &params, offset, page_size, mode))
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
                    .map_err(|_| err!("the SQLite cursor stopped"))
                    .and_then(|()| c.rows.recv().map_err(|_| err!("the SQLite cursor stopped")));
                (c, got)
            })
            .await?;
            let (rows, more) = got??;
            let page = cut_page(c.columns.clone(), rows, offset, page_size, more);
            if more {
                self.cursor = Some(c);
            } else {
                join_cursor(c.thread, "SQLite");
            }
            Ok(page)
        })
    }
    /// Closing the request channel makes the thread drop the statement
    /// (finalized, nothing more is stepped) and the connection lock.
    fn close_cursor(&mut self, _in_tx: bool) -> DbFuture<'_, CursorEnd> {
        Box::pin(async move {
            let Some(c) = self.cursor.take() else {
                return Ok(CursorEnd::None);
            };
            drop(c.ask);
            let thread = c.thread;
            tokio::task::spawn_blocking(move || join_cursor(thread, "SQLite")).await?;
            Ok(CursorEnd::Closed)
        })
    }
    fn has_cursor(&self) -> bool {
        self.cursor.is_some()
    }
    /// `sqlite3_get_autocommit`: false while a transaction is open.
    fn in_transaction(&mut self) -> DbFuture<'_, Option<bool>> {
        self.blocking(|c| Ok(Some(!c.is_autocommit())))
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
            tokio::task::spawn_blocking(move || -> DbResult<()> {
                let mut c = conn
                    .lock()
                    .map_err(|_| err!("connection lock poisoned"))?;
                match &target {
                    // Review #16: reopening would drop an open transaction
                    // (its writes rolled back, temp tables / ATTACHes gone);
                    // inside one, `query_only` stops writes instead, and
                    // writes cannot be turned on until it ends.
                    Target::File(_) if !c.is_autocommit() => {
                        if on {
                            c.pragma_update(None, "query_only", true)?;
                        } else {
                            bail!(
                                "a transaction is open: commit or roll back first, then allow writes"
                            );
                        }
                    }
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
                .map_err(|_| err!("connection lock poisoned"))?;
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
    /// `sqlite3_interrupt`: the running statement stops with SQLITE_INTERRUPT.
    fn canceller(&self) -> Option<Canceller> {
        let h = self.interrupt.clone();
        Some(Arc::new(move || h.interrupt()))
    }
}

/// "Test connection": open, read the library version, close.
pub fn test_connection(info: &ConnectionInfo) -> DbResult<ConnTest> {
    let started = Instant::now();
    let c = open(&target_of(info), info.read_only)?;
    let connect_ms = started.elapsed().as_millis();
    let t = Instant::now();
    let v: String = c.query_row("select sqlite_version()", [], |r| r.get(0))?;
    Ok(ConnTest {
        version: format!("SQLite {v}"),
        connect_ms,
        ping_ms: t.elapsed().as_millis(),
        server: None,
    })
}

/// SQLite's message plus its extended result code name.
pub fn describe(e: &DriverError) -> Option<String> {
    let DriverError::Sqlite(e) = e else {
        return None;
    };
    match e {
        rusqlite::Error::SqliteFailure(err, msg) => Some(format!(
            "[{:?}] {}",
            err.code,
            msg.clone().unwrap_or_else(|| err.to_string())
        )),
        other => Some(other.to_string()),
    }
}
