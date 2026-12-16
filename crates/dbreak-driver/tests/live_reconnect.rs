//! X15 (A1): transparent reconnect against the demo databases. `#[ignore]`d:
//! `demo/up.sh` (+ `demo/mysql.sh`), then
//! `DBREAK_TEST_PG=postgres://breakfast:breakfast@127.0.0.1:55439/breakfast
//! DBREAK_TEST_MYSQL=mysql://breakfast:breakfast@127.0.0.1:33069/breakfast
//! cargo test -p dbreak-driver --test live_reconnect -- --ignored`.
//! Read-only: the sessions end their own (or each other's) connection.

use std::time::Duration;

use dbreak_config::workspace::{Kind, SslMode, parse_url};
use dbreak_driver::*;

fn info(var: &str, engine: Kind) -> Option<ConnectionInfo> {
    let url = dbreak_config::env::live_var(var)?;
    let u = parse_url(&url).expect("test URL");
    Some(ConnectionInfo {
        engine,
        host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
        port: u.port.unwrap_or(5432),
        user: u.user.unwrap_or_default(),
        password: u.password.unwrap_or_default(),
        database: u.database.unwrap_or_default(),
        ssl: SslMode::Disable,
        ..Default::default()
    })
}

fn open(info: &ConnectionInfo) -> DbHandle {
    let h = DbHandle::spawn(|| {});
    h.send(Request::Connect(info.clone()));
    match next(&h) {
        Response::Connected(_) => h,
        other => panic!("connect: {other:?}"),
    }
}

fn next(h: &DbHandle) -> Response {
    h.recv_timeout(Duration::from_secs(20))
        .expect("a response within 20 s")
}

/// Run `sql` and return every response up to its answer.
fn run(h: &DbHandle, id: u64, sql: &str) -> Vec<Response> {
    h.send(Request::Run {
        id,
        sql: sql.into(),
        params: Vec::new(),
        offset: 0,
        page_size: 100,
        mode: RunMode::Console,
    });
    let mut out = Vec::new();
    loop {
        let r = next(h);
        let done = matches!(
            &r,
            Response::Rows { id: i, .. } | Response::Affected { id: i, .. } if *i == id
        ) || matches!(&r, Response::Error { id: Some(i), .. } if *i == id);
        out.push(r);
        if done {
            return out;
        }
    }
}

fn first_cell(rs: &[Response]) -> String {
    match rs.last() {
        Some(Response::Rows { page, .. }) => page
            .rows
            .text(0, 0)
            .map(|c| c.into_owned())
            .unwrap_or_default(),
        other => panic!("rows expected: {other:?}"),
    }
}

fn reconnected(rs: &[Response]) -> bool {
    rs.iter().any(|r| {
        matches!(
            r,
            Response::Reconnected {
                after_idle: false,
                ..
            }
        )
    })
}

#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_reconnects_after_its_backend_is_terminated() {
    let Some(info) = info("TEST_PG", Kind::Postgres) else {
        return;
    };
    let h = open(&info);
    let pid = first_cell(&run(&h, 1, "select pg_backend_pid()"));
    // The session ends its own backend: that statement fails and is not
    // run again (it calls a function outside `RETRY_SAFE_FUNCTIONS`), but
    // the worker opens a new session right away …
    let rs = run(&h, 2, "select pg_terminate_backend(pg_backend_pid())");
    assert!(reconnected(&rs), "{rs:?}");
    assert!(
        matches!(rs.last(), Some(Response::Error { message, .. }) if message.contains(LOST_NOT_RETRIED)),
        "{rs:?}"
    );
    // … so the next statement runs on the fresh connection.
    let rs = run(&h, 3, "select pg_backend_pid()");
    let pid2 = first_cell(&rs);
    assert_ne!(pid, pid2, "a new backend");
    // Another session ends this one: the next read still just works.
    let other = open(&info);
    let rs = run(&other, 1, &format!("select pg_terminate_backend({pid2})"));
    assert_eq!(first_cell(&rs), "t");
    std::thread::sleep(Duration::from_millis(200));
    let rs = run(&h, 4, "select 41 + 1");
    assert!(reconnected(&rs), "{rs:?}");
    assert_eq!(first_cell(&rs), "42");
}

#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_a_terminated_transaction_is_not_retried() {
    let Some(info) = info("TEST_PG", Kind::Postgres) else {
        return;
    };
    let h = open(&info);
    run(&h, 1, "begin");
    let pid = first_cell(&run(&h, 2, "select pg_backend_pid()"));
    let other = open(&info);
    run(&other, 1, &format!("select pg_terminate_backend({pid})"));
    std::thread::sleep(Duration::from_millis(200));
    let mut rs = run(&h, 3, "select 1");
    // The Tx / Disconnected notes may come before or after the answer.
    while !rs.iter().any(|r| matches!(r, Response::Disconnected)) {
        rs.push(next(&h));
    }
    assert!(!reconnected(&rs), "{rs:?}");
    assert!(
        rs.iter()
            .any(|r| matches!(r, Response::Error { message, .. } if message.contains(LOST_IN_TX))),
        "{rs:?}"
    );
}

#[test]
#[ignore = "needs DBREAK_TEST_MYSQL (demo/mysql.sh)"]
fn mysql_live_reconnects_after_its_connection_is_killed() {
    let Some(mut info) = info("TEST_MYSQL", Kind::Mysql) else {
        return;
    };
    if info.port == 5432 {
        info.port = 3306;
    }
    let h = open(&info);
    let id = first_cell(&run(&h, 1, "select connection_id()"));
    let other = open(&info);
    run(&other, 1, &format!("kill connection {id}"));
    std::thread::sleep(Duration::from_millis(200));
    // A plain read is run again on the new connection …
    let rs = run(&h, 2, "select 41 + 1");
    assert!(reconnected(&rs), "{rs:?}");
    assert_eq!(first_cell(&rs), "42");
    // … which is another server thread.
    assert_ne!(first_cell(&run(&h, 3, "select connection_id()")), id);
}
