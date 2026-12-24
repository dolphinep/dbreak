//! v0.2 security review #1 / #2: a read-only session runs nothing the
//! server parses as more than one statement, even when DBreak's own splitter
//! is fooled (PostgreSQL nests block comments, MySQL reads `#` comments and
//! backslash escapes). `#[ignore]`d; need the demo databases:
//!
//! ```sh
//! DBREAK_TEST_PG=postgres://breakfast:breakfast@127.0.0.1:55439/breakfast \
//! DBREAK_TEST_MYSQL=mysql://breakfast:breakfast@127.0.0.1:33069/breakfast \
//! cargo test -p dbreak-driver --test live_read_only -- --ignored
//! ```
//!
//! They only touch a temporary table that dies with the session.

#![cfg(any(feature = "postgres", feature = "mysql"))]

use std::time::Duration;

use dbreak_config::workspace::SslMode;
use dbreak_driver::*;

fn spawn(info: ConnectionInfo) -> DbHandle {
    let h = DbHandle::spawn(|| {});
    h.send(Request::Connect(info));
    match next(&h) {
        Response::Connected(_) => h,
        other => panic!("connect: {other:?}"),
    }
}

fn next(h: &DbHandle) -> Response {
    h.recv_timeout(Duration::from_secs(60))
        .expect("no response within 60 s")
}

fn info_from(url: &str, engine: Engine) -> ConnectionInfo {
    let u = dbreak_config::workspace::parse_url(url).expect("test URL");
    ConnectionInfo {
        engine,
        host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
        port: u.port.unwrap_or(5432),
        user: u.user.unwrap_or_default(),
        password: u.password.unwrap_or_default(),
        database: u.database.unwrap_or_default(),
        ssl: SslMode::Disable,
        ..Default::default()
    }
}

/// Run `sql`; `Ok(first cell)` or `Err(message)`.
fn run(h: &DbHandle, id: u64, sql: &str) -> Result<Option<String>, String> {
    h.send(Request::Run {
        id,
        sql: sql.into(),
        params: Vec::new(),
        offset: 0,
        page_size: 10,
        mode: RunMode::Console,
    });
    loop {
        match next(h) {
            Response::Rows { id: i, page, .. } if i == id => {
                return Ok(page.rows.text(0, 0).map(std::borrow::Cow::into_owned));
            }
            Response::Affected { id: i, .. } if i == id => return Ok(None),
            Response::Error {
                id: Some(i),
                message,
                ..
            } if i == id => return Err(message),
            _ => {}
        }
    }
}

fn read_only(h: &DbHandle, on: bool) {
    h.send(Request::SetReadOnly(on));
    loop {
        match next(h) {
            Response::Tx { .. } => return,
            Response::Error { message, .. } => panic!("set read-only: {message}"),
            _ => {}
        }
    }
}

/// Make the temp table, turn read-only on, send every payload (each must be
/// refused), and check the row is still there.
fn refuses(h: &DbHandle, setup: &[&str], payloads: &[&str], ok: &[&str]) {
    for (i, s) in setup.iter().enumerate() {
        run(h, 100 + i as u64, s).unwrap_or_else(|e| panic!("{s}: {e}"));
    }
    read_only(h, true);
    for (i, p) in payloads.iter().enumerate() {
        let r = run(h, 200 + i as u64, p);
        assert!(r.is_err(), "ran in a read-only session: {p}");
    }
    for (i, s) in ok.iter().enumerate() {
        run(h, 300 + i as u64, s).unwrap_or_else(|e| panic!("refused {s}: {e}"));
    }
    let n = run(h, 400, "select count(*) from ro_t").expect("count");
    assert_eq!(n.as_deref(), Some("1"), "the hidden delete ran");
}

/// A session opened read-only (what MCP and the Assistant use) refuses the
/// same text without a `SetReadOnly` first.
fn opened_read_only_refuses(mut info: ConnectionInfo, payload: &str) {
    info.read_only = true;
    let h = spawn(info);
    assert!(
        run(&h, 1, payload).is_err(),
        "ran on a read-only connection: {payload}"
    );
    assert!(run(&h, 2, "select 1").is_ok());
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_read_only_refuses_text_the_server_splits() {
    let Some(url) = dbreak_config::env::live_var("TEST_PG") else {
        return;
    };
    let info = info_from(&url, Engine::Postgres);
    opened_read_only_refuses(info.clone(), "select 1 /* /* */ ' */; select 2; --'");
    let h = spawn(info);
    refuses(
        &h,
        &["create temp table ro_t as select 1 as a"],
        &[
            "select 1 /* /* */ ' */; commit; begin read write; delete from ro_t; commit; --'",
            "select E'a\\' , ' ; delete from ro_t; -- '",
        ],
        &[
            "select a /* a comment */ from ro_t -- tail",
            "show search_path",
        ],
    );
}

#[cfg(feature = "mysql")]
#[test]
#[ignore = "needs DBREAK_TEST_MYSQL (demo/mysql.sh)"]
fn mysql_live_read_only_refuses_text_the_server_splits() {
    let Some(url) = dbreak_config::env::live_var("TEST_MYSQL") else {
        return;
    };
    let mut info = info_from(&url, Engine::Mysql);
    if info.port == 5432 {
        info.port = 3306;
    }
    opened_read_only_refuses(info.clone(), "select 1 # '\n; select 2; -- '");
    let h = spawn(info);
    refuses(
        &h,
        &[
            "create temporary table ro_t (a int)",
            "insert into ro_t values (1)",
        ],
        &[
            "select 1 # '\n; set session transaction read write; delete from ro_t; -- '",
            "select 1 --1; delete from ro_t",
            "select 'a\\' , ' ; delete from ro_t; -- '",
        ],
        &["select a from ro_t -- tail", "show tables"],
    );
}
