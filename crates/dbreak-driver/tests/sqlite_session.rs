//! SQLite sessions through the worker (X7: moved out of
//! `src/driver/sqlite.rs`): in-memory databases, so they always run.
#![cfg(feature = "sqlite")]

use dbreak_core::model::ConstraintKind;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use dbreak_driver::sqlite::{SQLITE, create_file};
use dbreak_driver::*;
use rusqlite::Connection;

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
        .find(|k| k.kind == ConstraintKind::Primary)
        .expect("pk");
    assert_eq!(pk.columns, vec!["a", "b"]);
    let fk = child
        .constraints
        .iter()
        .find(|k| k.kind == ConstraintKind::Foreign)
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
    assert!(
        parent
            .constraints
            .iter()
            .any(|k| k.kind == ConstraintKind::Unique)
    );
    assert_eq!(tables[2].kind, "VIEW");
    // The ERD side of this check lives with the ERD acceptance tests
    // (`sqlite_introspection_builds_the_erd_model`).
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
    assert_eq!(p.rows.text(499, 0).as_deref(), Some("1000"));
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
    assert_eq!(rows.rows.text(1, 1).as_deref(), Some("2.0"));
    let rowid = rows.rows.text(1, 2).map(std::borrow::Cow::into_owned);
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
        Response::Rows { page, .. } => assert_eq!(page.rows.text(0, 0).as_deref(), Some("changed")),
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
        Response::Rows { page, .. } => assert_eq!(page.rows.text(0, 0).as_deref(), Some("2")),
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
    // Review #16: closing the write window inside a transaction keeps it
    // (no reopen): its rows stay, new writes are refused.
    let until = |h: &DbHandle, f: &dyn Fn(&Response) -> bool| loop {
        let r = wait(h);
        if f(&r) {
            return r;
        }
    };
    h.send(Request::Run {
        id: 9,
        sql: "begin".into(),
        params: Vec::new(),
        offset: 0,
        page_size: 500,
        mode: RunMode::Console,
    });
    until(&h, &|r| matches!(r, Response::Affected { id: 9, .. }));
    h.send(Request::Run {
        id: 10,
        sql: "insert into t values (3)".into(),
        params: Vec::new(),
        offset: 0,
        page_size: 500,
        mode: RunMode::Console,
    });
    until(&h, &|r| matches!(r, Response::Affected { id: 10, .. }));
    h.send(Request::SetReadOnly(true));
    until(&h, &|r| matches!(r, Response::Tx { .. }));
    h.send(Request::Run {
        id: 11,
        sql: "select count(*) from t".into(),
        params: Vec::new(),
        offset: 0,
        page_size: 500,
        mode: RunMode::Console,
    });
    match until(&h, &|r| {
        matches!(r, Response::Rows { id: 11, .. } | Response::Error { .. })
    }) {
        Response::Rows { page, .. } => {
            assert_eq!(
                page.rows.text(0, 0).as_deref(),
                Some("3"),
                "uncommitted row kept"
            );
        }
        other => panic!("{other:?}"),
    }
    h.send(Request::Run {
        id: 12,
        sql: "insert into t values (4)".into(),
        params: Vec::new(),
        offset: 0,
        page_size: 500,
        mode: RunMode::Console,
    });
    assert!(matches!(
        until(&h, &|r| matches!(
            r,
            Response::Error { .. } | Response::Affected { id: 12, .. }
        )),
        Response::Error { .. }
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
    use dbreak_core::import::{CsvOptions, Guess, Job, Target, create_table_sql};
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
            page.rows.row_vec(0),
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
        Response::Rows { page, .. } => assert_eq!(page.rows.text(0, 0).as_deref(), Some("1203")),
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
            let p = dbreak_core::plan::from_page(&page).expect("plan tree");
            assert!(p.root.label().starts_with("SCAN t"), "{}", p.root.label());
            assert!(p.root.full_scan);
        }
        other => panic!("{other:?}"),
    }
}

/// Review #36: a grid submit that fails inside the user's transaction
/// goes back to a savepoint set before it; the console work done earlier
/// in the transaction stays, and the transaction is still open.
#[test]
fn sqlite_failed_submit_inside_a_transaction_keeps_earlier_work() {
    let h = session("submit-sp", false);
    // Statements answer `Affected`, `begin` also a `Tx` note.
    let exec = |sql: &str| {
        h.send(Request::Run {
            id: 1,
            sql: sql.into(),
            params: Vec::new(),
            offset: 0,
            page_size: 500,
            mode: RunMode::Console,
        });
        loop {
            match wait(&h) {
                Response::Affected { .. } => {}
                Response::Tx { .. } => continue,
                other => panic!("{sql}: {other:?}"),
            }
            if let Some(r) = h.try_recv() {
                assert!(matches!(r, Response::Tx { .. }), "{sql}: {r:?}");
            }
            break;
        }
    };
    exec("create table t (id integer primary key, v text)");
    exec("insert into t values (1, 'one')");
    exec("begin");
    thread::sleep(Duration::from_millis(50));
    while h.try_recv().is_some() {}
    exec("insert into t values (2, 'typed in the console')");
    h.send(Request::Submit {
        id: 5,
        statements: vec![
            Dml {
                sql: "update t set v = 'changed' where id = 1;".into(),
                preview: "update 1".into(),
                params: Vec::new(),
                expected: 1,
            },
            Dml {
                sql: "delete from t where id = 99;".into(),
                preview: "delete 99".into(),
                params: Vec::new(),
                expected: 1,
            },
        ],
        commit: false,
    });
    let mut tx = None;
    let message = loop {
        match wait(&h) {
            Response::Tx { in_tx, note } => tx = Some((in_tx, note)),
            Response::Error {
                message, statement, ..
            } => {
                assert_eq!(statement.as_deref(), Some("delete 99"));
                break message;
            }
            other => panic!("{other:?}"),
        }
    };
    assert!(message.contains("the transaction goes on"), "{message}");
    // The Tx note may come after the error.
    if tx.is_none() {
        match wait(&h) {
            Response::Tx { in_tx, note } => tx = Some((in_tx, note)),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(tx.map(|t| t.0), Some(true), "still in the transaction");
    let rows = |sql: &str| match run(&h, sql, 0, RunMode::Console) {
        Response::Rows { page, .. } => page.rows.text(0, 0).map(|c| c.into_owned()),
        other => panic!("{sql}: {other:?}"),
    };
    assert_eq!(rows("select count(*) from t").as_deref(), Some("2"));
    assert_eq!(rows("select v from t where id = 1").as_deref(), Some("one"));
    exec("rollback");
    thread::sleep(Duration::from_millis(50));
    while h.try_recv().is_some() {}
    assert_eq!(rows("select count(*) from t").as_deref(), Some("1"));
}

/// Review M22: the `;` inside a trigger's body does not end the statement.
#[test]
fn sqlite_a_trigger_typed_in_a_console_is_created_whole() {
    let h = session("trigger", false);
    let script = "create table t (n integer); create table log (n integer);\n\
        create trigger tr after insert on t begin\n\
          insert into log values (new.n);\n\
          update log set n = case when n > 1 then n * 2 else n end;\n\
        end;\n\
        insert into t values (5);";
    let parts = dbreak_core::sql::split(SQLITE.flavor(), script);
    assert_eq!(parts.len(), 4, "{parts:?}");
    for st in parts {
        exec(&h, &st.text);
    }
    match run(&h, "select n from log", 0, RunMode::Console) {
        Response::Rows { page, .. } => assert_eq!(page.rows.text(0, 0).as_deref(), Some("10")),
        other => panic!("{other:?}"),
    }
}
