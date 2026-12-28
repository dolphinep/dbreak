//! Live MySQL tests through the worker (X7: moved out of
//! `src/driver/mysql.rs`). All `#[ignore]`d: they need `demo/mysql.sh` and
//! `DBREAK_TEST_MYSQL`.
#![cfg(feature = "mysql")]

use dbreak_core::model::ConstraintKind;
use std::thread;
use std::time::Duration;

use dbreak_driver::*;

// ---------------------------------------------------------------- live
// Against a real server: `demo/mysql.sh`, then
// DBREAK_TEST_MYSQL=mysql://breakfast:breakfast@127.0.0.1:33069/breakfast \
//   cargo test mysql_live -- --ignored
// Each test uses its own `dfz_test_*` table and drops it.

fn live_info() -> Option<ConnectionInfo> {
    let url = dbreak_config::env::live_var("TEST_MYSQL")?;
    let u = dbreak_config::workspace::parse_url(&url).expect("DBREAK_TEST_MYSQL");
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
        .find(|k| k.kind == ConstraintKind::Foreign)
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
    assert!(
        parent
            .constraints
            .iter()
            .any(|k| k.kind == ConstraintKind::Unique)
    );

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
        Response::Rows { page, .. } => assert_eq!(page.rows.text(0, 0).as_deref(), Some("10")),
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
        Response::Rows { page, .. } => assert_eq!(page.rows.text(0, 0).as_deref(), Some("1")),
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
            let plan = dbreak_core::plan::from_page(&page).expect("plan");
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

/// X12: a server source (no database) lists the user schemas, never
/// MySQL's own; Test connection counts them. Read-only.
#[test]
#[ignore = "needs DBREAK_TEST_MYSQL (demo/mysql.sh)"]
fn mysql_live_server_source_lists_databases() {
    let Some(mut info) = live_info() else {
        return;
    };
    let own = std::mem::take(&mut info.database);
    assert!(info.server_level());
    info.read_only = true;
    let h = session(info.clone());
    h.send(Request::ListDatabases);
    let dbs = match wait(&h) {
        Response::Databases(Ok(d)) => d,
        other => panic!("list: {other:?}"),
    };
    let names: Vec<&str> = dbs.iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&own.as_str()), "{names:?}");
    const SYS: [&str; 4] = ["information_schema", "performance_schema", "mysql", "sys"];
    for sys in SYS {
        assert!(!names.contains(&sys), "{sys} listed: {names:?}");
    }
    // No database chosen: none is the current one.
    assert!(dbs.iter().all(|d| !d.is_current), "{dbs:?}");
    // Before X12 the schema load of a session without a database panicked
    // the worker (NULL `database()`); it lists every user schema.
    h.send(Request::LoadSchema);
    match wait(&h) {
        Response::Schema(t) => assert!(t.iter().all(|t| !SYS.contains(&t.schema.as_str()))),
        other => panic!("schema: {other:?}"),
    }
    let t = test_connection(&info).expect("test connection");
    let server = t.server.expect("server test");
    assert_eq!(server.databases, dbs.len());
    assert_eq!(server.via, None);
    // X12 C: the editor's Browse… lists the same, whatever database the
    // form holds (it is ignored).
    let mut form = info.clone();
    form.database = "no_such_db_x12".into();
    let browsed = list_server_databases(&form).expect("browse");
    let browsed: Vec<&str> = browsed.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(browsed, names);
    eprintln!("mysql server source: {names:?}");
}

#[test]
#[ignore = "needs DBREAK_TEST_MYSQL (demo/mysql.sh)"]
fn mysql_live_bit_columns_read_and_write_as_numbers() {
    let Some(info) = live_info() else {
        return;
    };
    let h = session(info);
    exec(&h, "drop table if exists dfz_test_bit");
    exec(
        &h,
        "create table dfz_test_bit (id int primary key, one bit(1), many bit(16), big bit(64))",
    );
    exec(
        &h,
        "insert into dfz_test_bit values (1, b'1', b'100000001', null), (2, b'0', null, null)",
    );
    // `49` is the character code of `1`: a text parameter would store that.
    let cast = dialect(Engine::Mysql).param_cast("bit");
    let update = format!("update dfz_test_bit set many = ?{cast}, big = ?{cast} where id = 2");
    match run(
        &h,
        &update,
        vec![Some("5".into()), Some("9007199254740993".into())],
        0,
        RunMode::Console,
    ) {
        Response::Affected { .. } => {}
        other => panic!("{other:?}"),
    }
    let sql = "select id, one, many, big from dfz_test_bit order by id";
    let got = run(&h, sql, Vec::new(), 0, RunMode::Console);
    exec(&h, "drop table dfz_test_bit");
    let Response::Rows { page, .. } = got else {
        panic!("{got:?}");
    };
    let s = |v: &str| Some(v.to_owned());
    assert_eq!(page.rows.row_vec(0), vec![s("1"), s("1"), s("257"), None]);
    assert_eq!(
        page.rows.row_vec(1),
        vec![s("2"), s("0"), s("5"), s("9007199254740993")]
    );
}

/// Reviews M22 / H9: a procedure body is one statement, and a `#` comment
/// hides what MySQL does not run.
#[test]
#[ignore = "needs DBREAK_TEST_MYSQL (demo/mysql.sh)"]
fn mysql_live_procedure_from_a_console_script() {
    let Some(info) = live_info() else {
        return;
    };
    let h = session(info);
    exec(&h, "drop procedure if exists dfz_test_proc");
    let script = "create procedure dfz_test_proc(in n int)\nbegin # it's one; body\n  \
        declare x int default 0;\n  if n > 1 then set x = n; end if;\n  \
        while x < 10 do set x = x + 4; end while;\n  select x as x;\nend;\n\
        select 1 # ; drop table nothing\n;";
    let parts = dbreak_core::sql::split(dialect(Engine::Mysql).flavor(), script);
    assert_eq!(parts.len(), 2, "{parts:?}");
    exec(&h, &parts[0].text);
    let got = run(&h, "call dfz_test_proc(3)", Vec::new(), 0, RunMode::Console);
    exec(&h, "drop procedure dfz_test_proc");
    match got {
        Response::Rows { page, .. } => assert_eq!(page.rows.text(0, 0).as_deref(), Some("11")),
        other => panic!("{other:?}"),
    }
}
