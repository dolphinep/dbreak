//! What the worker says about the transaction and what an export may run
//! (review H2, H5, H6, M1, M3, G-C5). The SQLite test always runs; the live
//! ones are `#[ignore]`d and need `DBREAK_TEST_PG` / `DBREAK_TEST_MYSQL`.
//! They create and drop only tables named `txs_*`.

// DuckDB alone has no test here.
#![cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use dbreak_core::export::{Format, Options};
use dbreak_driver::*;

struct S {
    h: DbHandle,
    in_tx: bool,
    id: u64,
}

impl S {
    fn open(info: ConnectionInfo) -> Self {
        let h = DbHandle::spawn(|| {});
        h.send(Request::Connect(info));
        match h.recv_timeout(Duration::from_secs(20)) {
            Some(Response::Connected(_)) => {}
            other => panic!("connect: {other:?}"),
        }
        Self {
            h,
            in_tx: false,
            id: 0,
        }
    }

    /// The answer of request `self.id`; `Tx` notes (which follow it) are
    /// collected on the way.
    fn answer(&mut self) -> Response {
        let mut answer = None;
        loop {
            let wait = if answer.is_some() { 150 } else { 20_000 };
            match self.h.recv_timeout(Duration::from_millis(wait)) {
                Some(Response::Tx { in_tx, .. }) => self.in_tx = in_tx,
                Some(r) => answer = Some(r),
                None => return answer.expect("an answer within 20 s"),
            }
        }
    }

    fn run(&mut self, sql: &str) -> Result<String, String> {
        self.id += 1;
        self.h.send(Request::Run {
            id: self.id,
            sql: sql.into(),
            params: Vec::new(),
            offset: 0,
            page_size: 50,
            mode: RunMode::Console,
        });
        match self.answer() {
            Response::Rows { page, .. } => Ok(page
                .rows
                .text(0, 0)
                .map(std::borrow::Cow::into_owned)
                .unwrap_or_default()),
            Response::Affected { .. } => Ok(String::new()),
            Response::Error { message, .. } => Err(message),
            other => panic!("{sql}: {other:?}"),
        }
    }

    fn ok(&mut self, sql: &str) -> String {
        self.run(sql).unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    fn export(&mut self, sql: &str) -> Result<usize, String> {
        self.id += 1;
        let path = temp(&format!("export-{}.csv", self.id));
        self.h.send(Request::Export {
            id: self.id,
            sql: sql.into(),
            format: Format::Csv,
            opts: Options::default(),
            path: path.clone(),
            fetch: 100,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        let r = match self.answer() {
            Response::Exported { rows, .. } => Ok(rows),
            Response::Error { message, .. } => Err(message),
            other => panic!("{sql}: {other:?}"),
        };
        assert_eq!(path.exists(), r.is_ok(), "{sql}");
        r
    }
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dbreak-tx-state-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir.join(name)
}

#[cfg(feature = "sqlite")]
#[test]
fn an_export_never_runs_a_write_again() {
    let path = temp("export.sqlite").to_string_lossy().into_owned();
    let _ = std::fs::remove_file(&path);
    sqlite::create_file(&path).expect("file");
    let mut s = S::open(ConnectionInfo {
        engine: Engine::Sqlite,
        path,
        ..Default::default()
    });
    s.ok("create table t (a int)");
    assert_eq!(s.ok("insert into t values (7) returning a"), "7");
    let e = s
        .export("insert into t values (7) returning a")
        .expect_err("a write");
    assert!(e.contains("writes"), "{e}");
    assert_eq!(s.ok("select count(*) from t"), "1");
    assert_eq!(s.export("select a from t"), Ok(1));
}

/// The Commit button over SQLite's busy lock: the transaction is still
/// open, so the UI must keep offering Commit.
#[cfg(feature = "sqlite")]
#[test]
fn a_commit_that_finds_the_file_busy_keeps_the_transaction() {
    let path = temp("busy.sqlite").to_string_lossy().into_owned();
    let _ = std::fs::remove_file(&path);
    sqlite::create_file(&path).expect("file");
    let info = ConnectionInfo {
        engine: Engine::Sqlite,
        path,
        ..Default::default()
    };
    let mut a = S::open(info.clone());
    let mut b = S::open(info);
    a.ok("create table t (a int)");
    a.ok("pragma busy_timeout = 50");
    a.ok("begin");
    a.ok("insert into t values (1)");
    // A reader's shared lock blocks the commit (rollback journal).
    b.ok("begin");
    b.ok("select count(*) from sqlite_master");
    a.h.send(Request::Commit);
    match a.answer() {
        Response::Error { .. } => assert!(a.in_tx, "still open"),
        // WAL files let the writer through: nothing to check.
        other => panic!("{other:?}"),
    }
    b.ok("commit");
    a.h.send(Request::Commit);
    // Only a `Tx` note answers a good commit.
    match a.h.recv_timeout(Duration::from_secs(20)) {
        Some(Response::Tx { in_tx: false, .. }) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(b.ok("select count(*) from t"), "1");
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
fn live(var: &str, engine: Engine) -> Option<ConnectionInfo> {
    let url = dbreak_config::env::live_var(var)?;
    let u = dbreak_config::workspace::parse_url(&url).expect("test URL");
    Some(ConnectionInfo {
        engine,
        host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
        port: u.port.unwrap_or(5432),
        user: u.user.unwrap_or_default(),
        password: u.password.unwrap_or_default(),
        database: u.database.unwrap_or_default(),
        ssl: dbreak_config::workspace::SslMode::Disable,
        ..Default::default()
    })
}

#[cfg(feature = "mysql")]
#[test]
#[ignore = "needs DBREAK_TEST_MYSQL (demo/mysql.sh)"]
fn mysql_live_only_real_implicit_commits_end_the_transaction() {
    let Some(info) = live("TEST_MYSQL", Engine::Mysql) else {
        return;
    };
    let mut s = S::open(info.clone());
    s.ok("drop table if exists txs_a");
    s.ok("create table txs_a (a int)");
    s.ok("begin");
    s.ok("insert into txs_a values (1)");
    for q in [
        "describe txs_a",
        "select 1 into @v",
        "create temporary table txs_tmp (a int)",
        "drop temporary table txs_tmp",
        "use breakfast",
    ] {
        s.ok(q);
        assert!(s.in_tx, "{q} does not commit");
    }
    s.run("selec 1").expect_err("syntax");
    assert!(s.in_tx, "an error keeps the transaction");
    s.ok("rollback and chain");
    assert!(s.in_tx, "the next transaction is open");
    s.ok("rollback");
    assert!(!s.in_tx);
    assert_eq!(s.ok("select count(*) from txs_a"), "0");
    s.ok("begin");
    s.ok("insert into txs_a values (1)");
    s.ok("alter table txs_a add b int");
    assert!(!s.in_tx, "ALTER TABLE commits");
    s.ok("drop table txs_a");
}

#[cfg(feature = "mysql")]
#[test]
#[ignore = "needs DBREAK_TEST_MYSQL (demo/mysql.sh)"]
fn mysql_live_a_failed_truncate_import_keeps_the_old_rows() {
    use dbreak_core::import::{CsvOptions, Guess, Job, Target, truncate_sql};
    let Some(info) = live("TEST_MYSQL", Engine::Mysql) else {
        return;
    };
    let mut s = S::open(info);
    s.ok("drop table if exists txs_import");
    s.ok("create table txs_import (id int primary key)");
    s.ok("insert into txs_import values (999)");
    let csv = temp("bad.csv");
    let mut text = String::from("id\n");
    for i in 0..30 {
        text.push_str(&format!("{i}\n"));
    }
    text.push_str("0\n"); // a duplicate key in the last batch
    std::fs::write(&csv, text).expect("csv");
    let job = Job {
        path: csv,
        csv: CsvOptions::default(),
        engine: Engine::Mysql,
        table: "txs_import".into(),
        columns: vec![Target {
            file_col: 0,
            name: "id".into(),
            type_name: "int".into(),
            guess: Guess::Int,
            nullable: false,
        }],
        prelude: vec![truncate_sql(Engine::Mysql, "txs_import")],
        copy: false,
        batch_rows: 10,
    };
    s.h.send(Request::Import {
        id: 1,
        job,
        cancel: Arc::new(AtomicBool::new(false)),
    });
    match s.answer() {
        Response::Imported { error: Some(_), .. } => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(s.ok("select group_concat(id) from txs_import"), "999");
    s.ok("drop table txs_import");
}

#[cfg(feature = "mysql")]
#[test]
#[ignore = "needs DBREAK_TEST_MYSQL (demo/mysql.sh)"]
fn mysql_live_a_read_only_export_is_one_statement() {
    let Some(info) = live("TEST_MYSQL", Engine::Mysql) else {
        return;
    };
    let mut rw = S::open(info.clone());
    rw.ok("drop table if exists txs_ro");
    rw.ok("create table txs_ro (a int)");
    let mut ro = S::open(ConnectionInfo {
        read_only: true,
        ..info
    });
    // MySQL ends the string at the backslash-escaped quote elsewhere than
    // DBreak's splitter does.
    let sql =
        "select 1 # '\n; set session transaction read write; insert into txs_ro values (1); -- '";
    ro.export(sql).expect_err("several statements");
    assert_eq!(rw.ok("select count(*) from txs_ro"), "0");
    assert_eq!(ro.export("select 1 as a"), Ok(1));
    rw.ok("drop table txs_ro");
}

/// A file that cannot be written is not the server's failure: the user's
/// transaction (and the session) goes on.
#[cfg(any(feature = "postgres", feature = "mysql"))]
#[test]
#[ignore = "needs DBREAK_TEST_PG / DBREAK_TEST_MYSQL"]
fn live_an_export_that_cannot_write_its_file_keeps_the_transaction() {
    for (var, engine) in [("TEST_PG", Engine::Postgres), ("TEST_MYSQL", Engine::Mysql)] {
        let Some(info) = live(var, engine) else {
            continue;
        };
        let mut s = S::open(info);
        s.ok("begin");
        s.ok("create temporary table txs_exp (a int)");
        s.ok("insert into txs_exp values (1)");
        // A folder cannot be made below a file.
        let file = temp("not-a-folder");
        std::fs::write(&file, "x").unwrap();
        s.id += 1;
        s.h.send(Request::Export {
            id: s.id,
            sql: "select * from txs_exp".into(),
            format: Format::Csv,
            opts: Options::default(),
            path: file.join("out.csv"),
            fetch: 100,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        let Response::Error { message, .. } = s.answer() else {
            panic!("{engine:?}: the export must fail");
        };
        assert!(message.contains("export file"), "{message}");
        assert_eq!(s.ok("select count(*) from txs_exp"), "1", "{engine:?}");
        assert!(s.in_tx, "{engine:?}");
        assert_eq!(s.export("select a from txs_exp"), Ok(1), "{engine:?}");
        s.ok("rollback");
    }
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_a_deferred_constraint_failing_at_commit_ends_the_transaction() {
    let Some(info) = live("TEST_PG", Engine::Postgres) else {
        return;
    };
    let mut s = S::open(info);
    s.ok("drop table if exists txs_child, txs_parent");
    s.ok("create table txs_parent (id int primary key)");
    s.ok("create table txs_child (id int primary key, \
          p int references txs_parent deferrable initially deferred)");
    s.ok("begin");
    s.h.send(Request::Submit {
        id: 77,
        statements: vec![Dml {
            sql: "insert into txs_child values (1, 42)".into(),
            preview: String::new(),
            params: Vec::new(),
            expected: 1,
        }],
        commit: true,
    });
    match s.answer() {
        Response::Error { message, .. } => assert!(message.contains("foreign key"), "{message}"),
        other => panic!("{other:?}"),
    }
    assert!(!s.in_tx, "PostgreSQL ended the transaction");
    // `now()` moves between two statements only outside a transaction.
    let (a, b) = (s.ok("select now()"), s.ok("select now()"));
    assert_ne!(a, b);
    s.ok("drop table txs_child, txs_parent");
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_an_error_inside_a_transaction_says_why() {
    let Some(info) = live("TEST_PG", Engine::Postgres) else {
        return;
    };
    let mut s = S::open(info);
    s.ok("begin");
    let e = s.run("select * from txs_no_such_table").expect_err("error");
    assert!(e.contains("txs_no_such_table"), "{e}");
    assert!(!e.contains("aborted"), "{e}");
}
