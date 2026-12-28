//! X9 (3): one conformance spec every engine must meet, through the
//! worker exactly as the app uses it (`DbHandle` + `Request` / `Response`).
//!
//! Each engine has an [`EngineSpec`]: how to reach it, its scratch objects,
//! its typed-decoding table and, per [`Cap`], either `Yes` or `No(reason)`.
//! A capability an engine does not have is reported as `SKIP <reason>`,
//! never left out silently, and every row of the report is printed:
//!
//! ```text
//! conformance sqlite  typed-decode   ok
//! conformance sqlite  cancel         ok
//! conformance mysql   error-position SKIP …
//! ```
//!
//! SQLite (temp file) always runs; DuckDB (temp file) whenever the
//! `duckdb` feature is on. PostgreSQL and MySQL are `#[ignore]`d
//! and need the demo databases (`demo/up.sh`) plus `DBREAK_TEST_PG` /
//! `DBREAK_TEST_MYSQL`; `cargo xtask live` runs them one engine at a time.
//! Scratch objects: PostgreSQL schema `x9_conf`, MySQL tables `x9_conf_*`
//! in the test database; all are dropped again at the end.

use dbreak_core::model::ConstraintKind;
use std::time::{Duration, Instant};

#[cfg(any(feature = "postgres", feature = "mysql"))]
use dbreak_config::workspace::SslMode;
use dbreak_driver::*;

/// What the spec checks, in report order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cap {
    Connect,
    Schema,
    ForeignKeys,
    Indexes,
    TypedDecode,
    Params,
    StreamCut,
    Cancel,
    Transactions,
    ReadOnly,
    PendingDdl,
    Explain,
    RowEstimate,
    KeysetPage,
    ErrorPosition,
}

const ALL_CAPS: [Cap; 15] = [
    Cap::Connect,
    Cap::Schema,
    Cap::ForeignKeys,
    Cap::Indexes,
    Cap::TypedDecode,
    Cap::Params,
    Cap::StreamCut,
    Cap::Cancel,
    Cap::Transactions,
    Cap::ReadOnly,
    Cap::PendingDdl,
    Cap::Explain,
    Cap::RowEstimate,
    Cap::KeysetPage,
    Cap::ErrorPosition,
];

impl Cap {
    fn id(self) -> &'static str {
        match self {
            Cap::Connect => "connect",
            Cap::Schema => "schema",
            Cap::ForeignKeys => "foreign-keys",
            Cap::Indexes => "indexes",
            Cap::TypedDecode => "typed-decode",
            Cap::Params => "params",
            Cap::StreamCut => "stream-cut",
            Cap::Cancel => "cancel",
            Cap::Transactions => "transactions",
            Cap::ReadOnly => "read-only",
            Cap::PendingDdl => "pending-ddl",
            Cap::Explain => "explain",
            Cap::RowEstimate => "row-estimate",
            Cap::KeysetPage => "keyset-page",
            Cap::ErrorPosition => "error-position",
        }
    }
}

/// Does the engine have the capability?
#[derive(Debug, Clone, Copy)]
enum Support {
    Yes,
    /// Not supported; the reason is printed in the report.
    #[expect(dead_code, reason = "every engine so far supports the whole spec")]
    No(&'static str),
}

/// One column of the typed-decoding query: `expr` must come back as
/// `want` (`None` = NULL). Types the engine lacks are listed in
/// `EngineSpec::type_skips` instead.
struct Typed {
    label: &'static str,
    expr: &'static str,
    want: Option<&'static str>,
}

struct EngineSpec {
    name: &'static str,
    engine: Engine,
    /// Scratch table names: `<prefix>parent` / `<prefix>child`.
    prefix: &'static str,
    /// Where the scratch tables show up in `LoadSchema` (`None`: any).
    schema: Option<&'static str>,
    /// Name of the scratch tables in `TableInfo.name`.
    table_prefix: &'static str,
    /// Run before the spec (errors ignored) and after it (cleanup).
    setup: &'static [&'static str],
    teardown: &'static [&'static str],
    /// After inserting, so the catalog estimate is fresh.
    analyze: &'static [&'static str],
    typed: &'static [Typed],
    type_skips: &'static [(&'static str, &'static str)],
    /// At least 2,000 rows (the stream cut keeps 500).
    big_sql: &'static str,
    /// Runs for many seconds unless cancelled.
    slow_sql: &'static str,
    /// The error text names where the statement failed.
    error_marker: &'static str,
    caps: &'static [(Cap, Support)],
}

impl EngineSpec {
    fn support(&self, c: Cap) -> Support {
        self.caps
            .iter()
            .find(|(k, _)| *k == c)
            .map(|(_, s)| *s)
            .unwrap_or_else(|| panic!("{}: capability {} not declared", self.name, c.id()))
    }
    fn t(&self, name: &str) -> String {
        format!("{}{name}", self.prefix)
    }
}

// ------------------------------------------------------------------ worker helpers

const WAIT: Duration = Duration::from_secs(60);

struct Session {
    h: DbHandle,
    next_id: u64,
}

impl Session {
    fn connect(info: ConnectionInfo) -> Result<Self, String> {
        let h = DbHandle::spawn(|| {});
        h.send(Request::Connect(info));
        match h.recv_timeout(WAIT) {
            Some(Response::Connected(_)) => Ok(Self { h, next_id: 1 }),
            other => Err(format!("connect: {other:?}")),
        }
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Responses until `done` says one is the answer.
    fn until<T>(&self, mut done: impl FnMut(Response) -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            let r = self
                .h
                .recv_timeout(WAIT.saturating_sub(start.elapsed()))
                .expect("no response within 60 s");
            if let Some(t) = done(r) {
                return t;
            }
        }
    }

    fn send_run(
        &mut self,
        sql: &str,
        params: Vec<Option<String>>,
        mode: RunMode,
        size: usize,
    ) -> u64 {
        let id = self.id();
        self.h.send(Request::Run {
            id,
            sql: sql.into(),
            params,
            offset: 0,
            page_size: size,
            mode,
        });
        id
    }

    /// Run one statement; `Ok(Some(page))` for rows, `Ok(None)` for a count.
    fn run_with(
        &mut self,
        sql: &str,
        params: Vec<Option<String>>,
        mode: RunMode,
    ) -> Result<Option<Page>, String> {
        let id = self.send_run(sql, params, mode, 500);
        self.until(|r| match r {
            Response::Rows { id: i, page, .. } if i == id => Some(Ok(Some(page))),
            Response::Affected { id: i, .. } if i == id => Some(Ok(None)),
            Response::Error {
                id: Some(i),
                message,
                ..
            } if i == id => Some(Err(message)),
            Response::Error {
                id: None, message, ..
            } => Some(Err(message)),
            _ => None,
        })
    }

    fn run(&mut self, sql: &str) -> Result<Option<Page>, String> {
        self.run_with(sql, Vec::new(), RunMode::Console)
    }

    fn ok(&mut self, sql: &str) {
        if let Err(e) = self.run(sql) {
            panic!("{sql}: {e}");
        }
    }

    fn rows(&mut self, sql: &str) -> Page {
        match self.run(sql) {
            Ok(Some(p)) => p,
            Ok(None) => panic!("{sql}: no rows"),
            Err(e) => panic!("{sql}: {e}"),
        }
    }

    fn scalar(&mut self, sql: &str) -> Option<String> {
        let p = self.rows(sql);
        p.rows.row_vec(0).into_iter().next().flatten()
    }

    fn schema(&mut self) -> Vec<TableInfo> {
        self.h.send(Request::LoadSchema);
        self.until(|r| match r {
            Response::Schema(t) => Some(t),
            Response::Error { message, .. } => panic!("load schema: {message}"),
            _ => None,
        })
    }

    /// Commit / Rollback / SetReadOnly answer with `Tx` (or an error).
    fn tx(&mut self, req: Request) -> Result<bool, String> {
        self.h.send(req);
        self.until(|r| match r {
            Response::Tx { in_tx, .. } => Some(Ok(in_tx)),
            Response::Error { message, .. } => Some(Err(message)),
            _ => None,
        })
    }
}

// ------------------------------------------------------------------ the spec

/// Run every capability of `spec` on `info`; panics with the list of
/// failures, prints one report line per capability.
fn conform(spec: &EngineSpec, info: ConnectionInfo) {
    // Every capability is declared, supported or with a reason.
    for c in ALL_CAPS {
        spec.support(c);
    }
    let mut report: Vec<(Cap, Result<String, String>)> = Vec::new();
    let mut s = match Session::connect(info.clone()) {
        Ok(s) => s,
        Err(e) => panic!("conformance {}: {e}", spec.name),
    };
    report.push((Cap::Connect, Ok("ok".into())));
    for q in spec.setup {
        if let Err(e) = s.run(q) {
            eprintln!("setup (ignored): {q}: {e}");
        }
    }
    let parent = spec.t("parent");
    let child = spec.t("child");
    s.ok(&format!(
        "create table {parent} (id int primary key, name varchar(40) not null)"
    ));
    // Table-level FK: MySQL parses an inline `references` and ignores it.
    s.ok(&format!(
        "create table {child} (id int primary key, parent_id int not null, note varchar(40), \
         foreign key (parent_id) references {parent} (id))"
    ));
    s.ok(&format!(
        "create index {}child_note on {child} (note)",
        spec.table_prefix
    ));
    s.ok(&format!(
        "insert into {parent} (id, name) values (1, 'a'), (2, 'b'), (3, 'c'), (4, 'd'), (5, 'e')"
    ));
    s.ok(&format!(
        "insert into {child} (id, parent_id, note) values (10, 1, 'x'), (11, 2, 'y')"
    ));
    for q in spec.analyze {
        s.ok(q);
    }

    for cap in ALL_CAPS.into_iter().skip(1) {
        let r = match spec.support(cap) {
            Support::No(why) => Ok(format!("SKIP {why}")),
            Support::Yes => {
                let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    check(cap, spec, &mut s)
                }));
                match out {
                    Ok(r) => r.map(|()| "ok".to_owned()),
                    Err(p) => Err(p
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                        .unwrap_or_else(|| "panicked".into())),
                }
            }
        };
        report.push((cap, r));
    }

    // Cleanup on a fresh session (the spec may have left this one busy).
    drop(s);
    if let Ok(mut c) = Session::connect(info) {
        for q in spec.teardown {
            if let Err(e) = c.run(q) {
                eprintln!("teardown: {q}: {e}");
            }
        }
    }

    let mut failed = Vec::new();
    for (cap, r) in &report {
        match r {
            Ok(note) => eprintln!("conformance {:<7} {:<15} {note}", spec.name, cap.id()),
            Err(e) => {
                eprintln!("conformance {:<7} {:<15} FAIL {e}", spec.name, cap.id());
                failed.push(format!("{}: {e}", cap.id()));
            }
        }
    }
    for (ty, why) in spec.type_skips {
        eprintln!("conformance {:<7} type {ty:<10} SKIP {why}", spec.name);
    }
    assert!(failed.is_empty(), "{}: {}", spec.name, failed.join("\n"));
}

fn check(cap: Cap, spec: &EngineSpec, s: &mut Session) -> Result<(), String> {
    let parent = spec.t("parent");
    let child = spec.t("child");
    let d = dialect(spec.engine);
    let find = |tables: &[TableInfo], name: &str| -> Option<TableInfo> {
        let want = format!("{}{name}", spec.table_prefix);
        tables
            .iter()
            .find(|t| t.name == want && spec.schema.is_none_or(|sc| t.schema == sc))
            .cloned()
    };
    match cap {
        Cap::Connect => Ok(()),
        Cap::Schema => {
            let tables = s.schema();
            let p = find(&tables, "parent").ok_or("scratch table parent not listed")?;
            let cols: Vec<&str> = p.columns.iter().map(|c| c.name.as_str()).collect();
            if cols != ["id", "name"] {
                return Err(format!("parent columns {cols:?}"));
            }
            if !p.columns[0].is_pk || p.columns[1].nullable {
                return Err(format!("pk / not null lost: {:?}", p.columns));
            }
            Ok(())
        }
        Cap::ForeignKeys => {
            let tables = s.schema();
            let c = find(&tables, "child").ok_or("scratch table child not listed")?;
            let fk = c
                .constraints
                .iter()
                .find(|k| k.kind == ConstraintKind::Foreign)
                .ok_or_else(|| format!("no FK on child: {:?}", c.constraints))?;
            let to = fk.ref_table.clone().unwrap_or_default().1;
            if fk.columns != ["parent_id"] || to != format!("{}parent", spec.table_prefix) {
                return Err(format!("FK {:?} -> {:?}", fk.columns, fk.ref_table));
            }
            Ok(())
        }
        Cap::Indexes => {
            let tables = s.schema();
            let c = find(&tables, "child").ok_or("scratch table child not listed")?;
            c.indexes
                .iter()
                .find(|i| i.columns == ["note"] && !i.unique)
                .map(|_| ())
                .ok_or_else(|| format!("index on note missing: {:?}", c.indexes))
        }
        Cap::TypedDecode => {
            let sql = format!(
                "select {}",
                spec.typed
                    .iter()
                    .map(|t| format!("{} as {}", t.expr, t.label))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            let p = s.rows(&sql);
            let row = p.rows.row_vec(0);
            let mut bad = Vec::new();
            for (i, t) in spec.typed.iter().enumerate() {
                let got = row.get(i).cloned().flatten();
                if got.as_deref() != t.want {
                    bad.push(format!(
                        "{} ({}): got {got:?}, want {:?}",
                        t.label, p.columns[i].type_name, t.want
                    ));
                }
            }
            if bad.is_empty() {
                Ok(())
            } else {
                Err(bad.join("; "))
            }
        }
        Cap::Params => {
            // As the console does it: bound where the engine binds text
            // parameters, else inlined as literals (shown in the log).
            let text = format!("select name from {parent} where id = :id");
            let (sql, params) = if d.binds_parameters() {
                let (sql, names) = d.placeholders(&text);
                if names != ["id"] {
                    return Err(format!("names {names:?}"));
                }
                (sql, vec![Some("2".into())])
            } else {
                let vals = std::collections::BTreeMap::from([("id".to_owned(), "2".to_owned())]);
                (
                    dbreak_core::sql::bind_parameters(d.flavor(), &text, &vals),
                    Vec::new(),
                )
            };
            let p = s
                .run_with(&sql, params, RunMode::Console)?
                .ok_or("no rows")?;
            match p.rows.row_vec(0).first().cloned().flatten().as_deref() {
                Some("b") => Ok(()),
                other => Err(format!("{sql} with id=2 gave {other:?}")),
            }
        }
        Cap::StreamCut => {
            let id = s.send_run(spec.big_sql, Vec::new(), RunMode::Stream, 500);
            let page = s.until(|r| match r {
                Response::Rows { id: i, page, .. } if i == id => Some(Ok(page)),
                Response::Error { message, .. } => Some(Err(message)),
                _ => None,
            })?;
            if page.rows.len() != 500 || page.precise {
                return Err(format!(
                    "page of {} rows, precise {}",
                    page.rows.len(),
                    page.precise
                ));
            }
            if !page_more(&page) {
                return Err("no look-ahead row".into());
            }
            s.h.send(Request::CloseCursor);
            let end = s.until(|r| match r {
                Response::CursorClosed(e) => Some(e),
                _ => None,
            });
            if end == CursorEnd::None {
                return Err("nothing was open after the cut".into());
            }
            // The session is usable again.
            s.scalar("select 1").ok_or("select 1 after close")?;
            Ok(())
        }
        Cap::Cancel => {
            let id = s.send_run(spec.slow_sql, Vec::new(), RunMode::Stream, 500);
            std::thread::sleep(Duration::from_millis(400));
            let t = Instant::now();
            if !s.h.cancel() {
                return Err("no canceller on the session".into());
            }
            s.until(|r| match r {
                Response::Rows { id: i, .. }
                | Response::Affected { id: i, .. }
                | Response::Error { id: Some(i), .. }
                    if i == id =>
                {
                    Some(())
                }
                _ => None,
            });
            if t.elapsed() > Duration::from_secs(10) {
                return Err(format!("cancel took {:?}", t.elapsed()));
            }
            s.scalar("select 1").ok_or("select 1 after cancel")?;
            Ok(())
        }
        Cap::Transactions => {
            let count = |s: &mut Session| s.scalar(&format!("select count(*) from {parent}"));
            let before = count(s);
            s.run("begin")?;
            s.run(&format!(
                "insert into {parent} (id, name) values (100, 'tx')"
            ))?;
            s.tx(Request::Rollback)?;
            if count(s) != before {
                return Err("rollback kept the row".into());
            }
            s.run("begin")?;
            s.run(&format!(
                "insert into {parent} (id, name) values (101, 'tx')"
            ))?;
            s.tx(Request::Commit)?;
            let after = count(s);
            s.ok(&format!("delete from {parent} where id = 101"));
            if after.as_deref().and_then(|v| v.parse::<i64>().ok())
                != before
                    .as_deref()
                    .and_then(|v| v.parse::<i64>().ok())
                    .map(|n| n + 1)
            {
                return Err(format!("commit: {before:?} -> {after:?}"));
            }
            Ok(())
        }
        Cap::ReadOnly => {
            s.tx(Request::SetReadOnly(true))?;
            let w = s.run(&format!(
                "insert into {parent} (id, name) values (200, 'ro')"
            ));
            s.tx(Request::SetReadOnly(false))?;
            match w {
                Err(_) => {
                    // Writes work again.
                    s.run(&format!(
                        "insert into {parent} (id, name) values (201, 'rw')"
                    ))?;
                    s.ok(&format!("delete from {parent} where id = 201"));
                    Ok(())
                }
                Ok(_) => {
                    s.ok(&format!("delete from {parent} where id = 200"));
                    Err("insert succeeded on a read-only session".into())
                }
            }
        }
        Cap::PendingDdl => {
            let extra = spec.t("ddl");
            let id = s.id();
            s.h.send(Request::ApplyDdl {
                id,
                statements: vec![
                    format!("create table {extra} (k int primary key, v varchar(10))"),
                    format!("create index {}ddl_v on {extra} (v)", spec.table_prefix),
                ],
                transactional: d.transactional_ddl(),
            });
            let (done, total, failed) = s.until(|r| match r {
                Response::DdlApplied {
                    id: i,
                    done,
                    total,
                    failed,
                    ..
                } if i == id => Some((done, total, failed)),
                _ => None,
            });
            let listed = find(&s.schema(), "ddl").is_some();
            s.ok(&format!("drop table {extra}"));
            match failed {
                Some((i, e)) => Err(format!("statement {i}: {e}")),
                None if done != total => Err(format!("{done} of {total} applied")),
                None if !listed => Err("new table not in the schema".into()),
                None => Ok(()),
            }
        }
        Cap::Explain => {
            let sql = d
                .explain(&format!("select * from {child} where parent_id = 1"), false)
                .ok_or("dialect has no explain")?;
            let p = s.rows(&sql);
            if p.rows.is_empty() {
                Err("empty plan".into())
            } else {
                Ok(())
            }
        }
        Cap::RowEstimate => {
            let p = find(&s.schema(), "parent").ok_or("parent not listed")?;
            match p.row_estimate {
                Some(n) if n >= 1 => Ok(()),
                other => Err(format!("estimate {other:?} for 5 rows")),
            }
        }
        Cap::KeysetPage => {
            let after = d.keyset_after(&[KeysetKey {
                column: "id",
                asc: true,
                value: "2",
                number: true,
            }]);
            let sql = format!(
                "select id from {parent} where {after} order by id{}",
                d.paging(0, 2)
            );
            let p = s.rows(&sql);
            let ids: Vec<String> = (0..p.rows.len())
                .filter_map(|r| p.rows.row_vec(r).into_iter().next().flatten())
                .collect();
            if ids == ["3", "4"] {
                Ok(())
            } else {
                Err(format!("{sql} gave {ids:?}"))
            }
        }
        Cap::ErrorPosition => match s.run("select 1 frm x") {
            Ok(_) => Err("a broken statement ran".into()),
            Err(e) if e.contains(spec.error_marker) => Ok(()),
            Err(e) => Err(format!("no {:?} in {e:?}", spec.error_marker)),
        },
    }
}

/// The page says there is more (the stream cut left the rest open).
fn page_more(p: &Page) -> bool {
    !p.precise && p.total > p.rows.len()
}

// ------------------------------------------------------------------ engines

#[cfg(any(feature = "postgres", feature = "mysql"))]
fn info_from(url: &str, engine: Engine) -> ConnectionInfo {
    let u = dbreak_config::workspace::parse_url(url).expect("test URL");
    ConnectionInfo {
        engine,
        host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
        port: u.port.unwrap_or(engine.default_port()),
        user: u.user.unwrap_or_default(),
        password: u.password.unwrap_or_default(),
        database: u.database.unwrap_or_default(),
        ssl: SslMode::Disable,
        ..Default::default()
    }
}

/// 10,000 rows from digits, on every engine without a series function
/// (only the MySQL spec uses it; the others have a series function).
#[cfg(feature = "mysql")]
const DIGITS_10K: &str = "select a.n + 10 * b.n + 100 * c.n + 1000 * e.n as n from \
     (select 0 as n union all select 1 union all select 2 union all select 3 union all select 4 \
      union all select 5 union all select 6 union all select 7 union all select 8 union all select 9) a, \
     (select 0 as n union all select 1 union all select 2 union all select 3 union all select 4 \
      union all select 5 union all select 6 union all select 7 union all select 8 union all select 9) b, \
     (select 0 as n union all select 1 union all select 2 union all select 3 union all select 4 \
      union all select 5 union all select 6 union all select 7 union all select 8 union all select 9) c, \
     (select 0 as n union all select 1 union all select 2 union all select 3 union all select 4 \
      union all select 5 union all select 6 union all select 7 union all select 8 union all select 9) e";

#[cfg(feature = "postgres")]
const PG_SPEC: EngineSpec = EngineSpec {
    name: "pg",
    engine: Engine::Postgres,
    prefix: "x9_conf.",
    schema: Some("x9_conf"),
    table_prefix: "",
    setup: &[
        "drop schema if exists x9_conf cascade",
        "create schema x9_conf",
        "set time zone 'UTC'",
    ],
    teardown: &["drop schema if exists x9_conf cascade"],
    analyze: &["analyze x9_conf.parent", "analyze x9_conf.child"],
    typed: &[
        Typed {
            label: "c_int",
            expr: "42::int4",
            want: Some("42"),
        },
        Typed {
            label: "c_big",
            expr: "9007199254740993::int8",
            want: Some("9007199254740993"),
        },
        Typed {
            label: "c_float",
            expr: "1.5::float8",
            want: Some("1.5"),
        },
        Typed {
            label: "c_dec",
            expr: "12.340::numeric(6,3)",
            want: Some("12.340"),
        },
        Typed {
            label: "c_bool",
            expr: "true",
            want: Some("t"),
        },
        Typed {
            label: "c_text",
            expr: "'กาแฟ'::text",
            want: Some("กาแฟ"),
        },
        Typed {
            label: "c_bytes",
            expr: "'\\x0102ff'::bytea",
            want: Some("\\x0102ff"),
        },
        Typed {
            label: "c_date",
            expr: "'2026-12-07'::date",
            want: Some("2026-12-07"),
        },
        Typed {
            label: "c_time",
            expr: "'08:30:05'::time",
            want: Some("08:30:05"),
        },
        Typed {
            label: "c_ts",
            expr: "'2026-12-07 08:30:05'::timestamp",
            want: Some("2026-12-07 08:30:05"),
        },
        Typed {
            label: "c_tz",
            expr: "'2026-12-07 08:30:05+07'::timestamptz",
            want: Some("2026-12-07 01:30:05+00"),
        },
        Typed {
            label: "c_uuid",
            expr: "'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid",
            want: Some("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
        },
        Typed {
            label: "c_json",
            expr: "'{\"a\": 1}'::jsonb",
            want: Some("{\"a\": 1}"),
        },
        Typed {
            label: "c_array",
            expr: "array[1, 2, 3]",
            want: Some("{1,2,3}"),
        },
        Typed {
            label: "c_null",
            expr: "null::int",
            want: None,
        },
    ],
    type_skips: &[],
    big_sql: "select n from generate_series(1, 10000) n",
    slow_sql: "select pg_sleep(30)",
    error_marker: "Position: ",
    caps: &[
        (Cap::Connect, Support::Yes),
        (Cap::Schema, Support::Yes),
        (Cap::ForeignKeys, Support::Yes),
        (Cap::Indexes, Support::Yes),
        (Cap::TypedDecode, Support::Yes),
        (Cap::Params, Support::Yes),
        (Cap::StreamCut, Support::Yes),
        (Cap::Cancel, Support::Yes),
        (Cap::Transactions, Support::Yes),
        (Cap::ReadOnly, Support::Yes),
        (Cap::PendingDdl, Support::Yes),
        (Cap::Explain, Support::Yes),
        (Cap::RowEstimate, Support::Yes),
        (Cap::KeysetPage, Support::Yes),
        (Cap::ErrorPosition, Support::Yes),
    ],
};

#[cfg(feature = "mysql")]
const MYSQL_SPEC: EngineSpec = EngineSpec {
    name: "mysql",
    engine: Engine::Mysql,
    prefix: "x9_conf_",
    schema: None,
    table_prefix: "x9_conf_",
    setup: &[
        "drop table if exists x9_conf_ddl",
        "drop table if exists x9_conf_child",
        "drop table if exists x9_conf_parent",
        "set time_zone = '+00:00'",
    ],
    teardown: &[
        "drop table if exists x9_conf_ddl",
        "drop table if exists x9_conf_child",
        "drop table if exists x9_conf_parent",
    ],
    analyze: &["analyze table x9_conf_parent, x9_conf_child"],
    typed: &[
        Typed {
            label: "c_int",
            expr: "cast(42 as signed)",
            want: Some("42"),
        },
        Typed {
            label: "c_big",
            expr: "9007199254740993",
            want: Some("9007199254740993"),
        },
        Typed {
            label: "c_float",
            expr: "cast(1.5 as double)",
            want: Some("1.5"),
        },
        Typed {
            label: "c_dec",
            expr: "cast(12.340 as decimal(6,3))",
            want: Some("12.340"),
        },
        Typed {
            label: "c_bool",
            expr: "true",
            want: Some("1"),
        },
        Typed {
            label: "c_text",
            expr: "_utf8mb4'กาแฟ'",
            want: Some("กาแฟ"),
        },
        Typed {
            label: "c_bytes",
            expr: "x'0102ff'",
            want: Some("\\x0102ff"),
        },
        Typed {
            label: "c_date",
            expr: "date '2026-12-07'",
            want: Some("2026-12-07"),
        },
        Typed {
            label: "c_time",
            expr: "time '08:30:05'",
            want: Some("08:30:05"),
        },
        Typed {
            label: "c_ts",
            expr: "timestamp '2026-12-07 08:30:05'",
            want: Some("2026-12-07 08:30:05"),
        },
        Typed {
            label: "c_json",
            expr: "cast('{\"a\": 1}' as json)",
            want: Some("{\"a\": 1}"),
        },
        Typed {
            label: "c_null",
            expr: "null",
            want: None,
        },
    ],
    type_skips: &[
        (
            "timestamptz",
            "MySQL has no time-zone-carrying type (TIMESTAMP converts to the session zone)",
        ),
        (
            "uuid",
            "MySQL has no UUID type (CHAR(36) / BINARY(16) by convention)",
        ),
        ("array", "MySQL has no array type"),
    ],
    big_sql: DIGITS_10K,
    slow_sql: "select sleep(30)",
    error_marker: "at line 1",
    caps: &[
        (Cap::Connect, Support::Yes),
        (Cap::Schema, Support::Yes),
        (Cap::ForeignKeys, Support::Yes),
        (Cap::Indexes, Support::Yes),
        (Cap::TypedDecode, Support::Yes),
        (Cap::Params, Support::Yes),
        (Cap::StreamCut, Support::Yes),
        (Cap::Cancel, Support::Yes),
        (Cap::Transactions, Support::Yes),
        (Cap::ReadOnly, Support::Yes),
        (Cap::PendingDdl, Support::Yes),
        (Cap::Explain, Support::Yes),
        (Cap::RowEstimate, Support::Yes),
        (Cap::KeysetPage, Support::Yes),
        (Cap::ErrorPosition, Support::Yes),
    ],
};

#[cfg(feature = "sqlite")]
const SQLITE_SPEC: EngineSpec = EngineSpec {
    name: "sqlite",
    engine: Engine::Sqlite,
    prefix: "",
    schema: None,
    table_prefix: "",
    setup: &["pragma foreign_keys = on"],
    teardown: &[],
    analyze: &[],
    typed: &[
        Typed {
            label: "c_int",
            expr: "42",
            want: Some("42"),
        },
        Typed {
            label: "c_big",
            expr: "9007199254740993",
            want: Some("9007199254740993"),
        },
        Typed {
            label: "c_float",
            expr: "1.5",
            want: Some("1.5"),
        },
        Typed {
            label: "c_bool",
            expr: "true",
            want: Some("1"),
        },
        Typed {
            label: "c_text",
            expr: "'กาแฟ'",
            want: Some("กาแฟ"),
        },
        Typed {
            label: "c_bytes",
            expr: "x'0102ff'",
            want: Some("\\x0102ff"),
        },
        Typed {
            label: "c_date",
            expr: "date('2026-12-07')",
            want: Some("2026-12-07"),
        },
        Typed {
            label: "c_time",
            expr: "time('08:30:05')",
            want: Some("08:30:05"),
        },
        Typed {
            label: "c_ts",
            expr: "datetime('2026-12-07 08:30:05')",
            want: Some("2026-12-07 08:30:05"),
        },
        Typed {
            label: "c_json",
            expr: "json('{\"a\": 1}')",
            want: Some("{\"a\":1}"),
        },
        Typed {
            label: "c_null",
            expr: "null",
            want: None,
        },
    ],
    type_skips: &[
        (
            "decimal",
            "SQLite stores NUMERIC as integer or REAL (no exact decimal)",
        ),
        (
            "date/time",
            "SQLite keeps dates as text; checked as the text the date functions return",
        ),
        ("timestamptz", "no time-zone type"),
        ("uuid", "no UUID type"),
        ("array", "no array type"),
    ],
    big_sql: "with recursive s(n) as (select 1 union all select n + 1 from s where n < 10000) select n from s",
    slow_sql: "with recursive s(n) as (select 1 union all select n + 1 from s) select count(*) from s",
    error_marker: "near \"",
    caps: &[
        (Cap::Connect, Support::Yes),
        (Cap::Schema, Support::Yes),
        (Cap::ForeignKeys, Support::Yes),
        (Cap::Indexes, Support::Yes),
        (Cap::TypedDecode, Support::Yes),
        (Cap::Params, Support::Yes),
        (Cap::StreamCut, Support::Yes),
        (Cap::Cancel, Support::Yes),
        (Cap::Transactions, Support::Yes),
        (Cap::ReadOnly, Support::Yes),
        (Cap::PendingDdl, Support::Yes),
        (Cap::Explain, Support::Yes),
        (Cap::RowEstimate, Support::Yes),
        (Cap::KeysetPage, Support::Yes),
        (Cap::ErrorPosition, Support::Yes),
    ],
};

#[cfg(feature = "duckdb")]
const DUCKDB_SPEC: EngineSpec = EngineSpec {
    name: "duckdb",
    engine: Engine::Duckdb,
    prefix: "",
    schema: Some("main"),
    table_prefix: "",
    setup: &[],
    teardown: &[],
    analyze: &["checkpoint"],
    typed: &[
        Typed {
            label: "c_int",
            expr: "42::integer",
            want: Some("42"),
        },
        Typed {
            label: "c_big",
            expr: "9007199254740993::bigint",
            want: Some("9007199254740993"),
        },
        Typed {
            label: "c_float",
            expr: "1.5::double",
            want: Some("1.5"),
        },
        Typed {
            label: "c_dec",
            expr: "12.340::decimal(6,3)",
            want: Some("12.340"),
        },
        Typed {
            label: "c_bool",
            expr: "true",
            want: Some("true"),
        },
        Typed {
            label: "c_text",
            expr: "'กาแฟ'",
            want: Some("กาแฟ"),
        },
        Typed {
            label: "c_bytes",
            expr: "'\\x01\\x02\\xFF'::blob",
            want: Some("\\x0102ff"),
        },
        Typed {
            label: "c_date",
            expr: "date '2026-12-07'",
            want: Some("2026-12-07"),
        },
        Typed {
            label: "c_time",
            expr: "time '08:30:05'",
            want: Some("08:30:05"),
        },
        Typed {
            label: "c_ts",
            expr: "timestamp '2026-12-07 08:30:05'",
            want: Some("2026-12-07 08:30:05"),
        },
        Typed {
            label: "c_tz",
            expr: "'2026-12-07 08:30:05+07'::timestamptz",
            want: Some("2026-12-07 01:30:05+00"),
        },
        Typed {
            label: "c_uuid",
            expr: "'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid",
            want: Some("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
        },
        Typed {
            label: "c_json",
            expr: "'{\"a\": 1}'::json",
            want: Some("{\"a\": 1}"),
        },
        Typed {
            label: "c_array",
            expr: "[1, 2, 3]",
            want: Some("[1, 2, 3]"),
        },
        Typed {
            label: "c_null",
            expr: "null::integer",
            want: None,
        },
    ],
    type_skips: &[],
    big_sql: "select range as n from range(10000)",
    slow_sql: "select sum(a.range * b.range) from range(200000) a, range(200000) b",
    error_marker: "at or near",
    caps: &[
        (Cap::Connect, Support::Yes),
        (Cap::Schema, Support::Yes),
        (Cap::ForeignKeys, Support::Yes),
        (Cap::Indexes, Support::Yes),
        (Cap::TypedDecode, Support::Yes),
        (Cap::Params, Support::Yes),
        (Cap::StreamCut, Support::Yes),
        (Cap::Cancel, Support::Yes),
        (Cap::Transactions, Support::Yes),
        (Cap::ReadOnly, Support::Yes),
        (Cap::PendingDdl, Support::Yes),
        (Cap::Explain, Support::Yes),
        (Cap::RowEstimate, Support::Yes),
        (Cap::KeysetPage, Support::Yes),
        (Cap::ErrorPosition, Support::Yes),
    ],
};

#[cfg(feature = "postgres")]
#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh); cargo xtask live"]
fn conformance_pg() {
    let Some(url) = dbreak_config::env::live_var("TEST_PG") else {
        eprintln!("conformance pg      SKIP DBREAK_TEST_PG not set");
        return;
    };
    conform(&PG_SPEC, info_from(&url, Engine::Postgres));
}

#[cfg(feature = "mysql")]
#[test]
#[ignore = "needs DBREAK_TEST_MYSQL (demo/up.sh); cargo xtask live"]
fn conformance_mysql() {
    let Some(url) = dbreak_config::env::live_var("TEST_MYSQL") else {
        eprintln!("conformance mysql   SKIP DBREAK_TEST_MYSQL not set");
        return;
    };
    conform(&MYSQL_SPEC, info_from(&url, Engine::Mysql));
}

#[cfg(feature = "sqlite")]
#[test]
fn conformance_sqlite() {
    let dir = std::env::temp_dir().join(format!("dbreak-conf-sqlite-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let db = dir.join("conf.sqlite");
    sqlite::create_file(&db.to_string_lossy()).expect("create sqlite file");
    conform(
        &SQLITE_SPEC,
        ConnectionInfo {
            engine: Engine::Sqlite,
            path: db.to_string_lossy().into_owned(),
            key: "conformance".into(),
            ..Default::default()
        },
    );
    if let Err(e) = std::fs::remove_dir_all(&dir) {
        eprintln!("cleanup {}: {e}", dir.display());
    }
}

/// A temp `.duckdb` file (no server): runs whenever the feature is on.
#[cfg(feature = "duckdb")]
#[test]
fn conformance_duckdb() {
    let dir = std::env::temp_dir().join(format!("dbreak-conf-duckdb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let db = dir.join("conf.duckdb");
    conform(
        &DUCKDB_SPEC,
        ConnectionInfo {
            engine: Engine::Duckdb,
            path: db.to_string_lossy().into_owned(),
            key: "conformance-duckdb".into(),
            ..Default::default()
        },
    );
    if let Err(e) = std::fs::remove_dir_all(&dir) {
        eprintln!("cleanup {}: {e}", dir.display());
    }
}
