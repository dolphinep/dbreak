//! X15 (A2): a session unused for a while is closed by its worker and opened
//! again by the next request; never one inside a transaction or an
//! in-memory database. SQLite files, so it always runs.
#![cfg(feature = "sqlite")]

use std::time::Duration;

use dbreak_driver::*;

const SHORT: Duration = Duration::from_millis(150);

fn next(h: &DbHandle, within: Duration) -> Option<Response> {
    h.recv_timeout(within)
}

fn must(h: &DbHandle) -> Response {
    next(h, Duration::from_secs(10)).expect("a response within 10 s")
}

fn open(path: &str) -> DbHandle {
    let h = DbHandle::spawn(|| {});
    h.send(Request::Connect(ConnectionInfo {
        engine: Engine::Sqlite,
        path: path.into(),
        key: path.into(),
        ..Default::default()
    }));
    assert!(matches!(must(&h), Response::Connected(_)));
    h
}

fn run(h: &DbHandle, id: u64, sql: &str) {
    h.send(Request::Run {
        id,
        sql: sql.into(),
        params: Vec::new(),
        offset: 0,
        page_size: 100,
        mode: RunMode::Console,
    });
}

/// Every response up to the answer to `id`.
fn until(h: &DbHandle, id: u64) -> Vec<Response> {
    let mut out = Vec::new();
    loop {
        let r = must(h);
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

fn temp_db(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("dbreak-idle-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("idle.sqlite");
    let _ = std::fs::remove_file(&path);
    let path = path.to_string_lossy().into_owned();
    sqlite::create_file(&path).expect("new database file");
    path
}

#[test]
fn an_unused_session_closes_and_the_next_statement_opens_it_again() {
    let path = temp_db("reopen");
    let h = open(&path);
    run(&h, 1, "create table t (x integer)");
    until(&h, 1);
    run(&h, 4, "insert into t values (42)");
    until(&h, 4);
    h.set_idle_close(Some(SHORT));
    // Switched on while the worker waits: it looks again within 2 s.
    match must(&h) {
        Response::IdleClosed { idle } => assert_eq!(idle, SHORT),
        other => panic!("{other:?}"),
    }
    assert_eq!(h.info().link, Link::Idle);
    // Not again while closed.
    assert!(next(&h, SHORT * 3).is_none());
    run(&h, 2, "select x from t");
    let rs = until(&h, 2);
    assert!(
        matches!(
            rs.first(),
            Some(Response::Reconnected {
                after_idle: true,
                ..
            })
        ),
        "{rs:?}"
    );
    match rs.last() {
        Some(Response::Rows { page, .. }) => {
            assert_eq!(page.rows.text(0, 0).as_deref(), Some("42"));
        }
        other => panic!("{other:?}"),
    }
    let info = h.info();
    assert_eq!(info.link, Link::Open);
    assert_eq!(info.reconnects, 1);
    assert_eq!(info.last_sql.as_deref(), Some("select x from t"));
    // Disconnect forgets it: nothing reopens.
    h.set_idle_close(None);
    h.send(Request::Disconnect);
    assert!(matches!(must(&h), Response::Disconnected));
    assert_eq!(h.info().link, Link::Closed);
    run(&h, 3, "select 1");
    match until(&h, 3).last() {
        Some(Response::Error { message, .. }) => assert_eq!(message, "not connected"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_session_with_an_open_transaction_is_never_idle_closed() {
    let path = temp_db("tx");
    let h = open(&path);
    h.set_idle_close(Some(SHORT));
    // Opening and the first statement count as use; the timer runs from there.
    run(&h, 1, "begin");
    let rs = until(&h, 1);
    assert!(
        matches!(rs.last(), Some(Response::Affected { .. })),
        "{rs:?}"
    );
    assert!(matches!(must(&h), Response::Tx { in_tx: true, .. }));
    run(&h, 2, "create table t (x integer)");
    until(&h, 2);
    assert!(
        next(&h, SHORT * 4).is_none(),
        "closed with a transaction open"
    );
    assert_eq!(h.info().link, Link::Open);
    run(&h, 3, "commit");
    until(&h, 3);
    let mut closed = false;
    while let Some(r) = next(&h, Duration::from_secs(5)) {
        if matches!(r, Response::IdleClosed { .. }) {
            closed = true;
            break;
        }
    }
    assert!(closed, "closed once the transaction ended");
}

#[test]
fn an_in_memory_database_is_never_idle_closed() {
    let h = DbHandle::spawn(|| {});
    h.send(Request::Connect(ConnectionInfo {
        engine: Engine::Sqlite,
        path: ":memory:".into(),
        key: "idle-mem".into(),
        ..Default::default()
    }));
    assert!(matches!(must(&h), Response::Connected(_)));
    h.set_idle_close(Some(SHORT));
    run(&h, 1, "create table t (x integer)");
    until(&h, 1);
    assert!(next(&h, SHORT * 4).is_none(), "the data would be gone");
    assert_eq!(h.info().link, Link::Open);
}

/// X15 review R1 (the reviewer's probe): a temp table lives only in its
/// session, so a session that made one is never idle-closed.
#[test]
fn a_session_with_a_temp_table_is_never_idle_closed() {
    let path = temp_db("temp");
    let h = open(&path);
    h.set_idle_close(Some(SHORT));
    run(&h, 1, "create temp table scratch (x integer)");
    until(&h, 1);
    run(&h, 2, "insert into scratch values (7)");
    until(&h, 2);
    // Longer than the worker's 2 s timer poll.
    assert!(
        next(&h, Duration::from_millis(2600)).is_none(),
        "closed although the temp table would be gone"
    );
    assert_eq!(h.info().link, Link::Open);
    run(&h, 3, "select x from scratch");
    match until(&h, 3).last() {
        Some(Response::Rows { page, .. }) => {
            assert_eq!(page.rows.text(0, 0).as_deref(), Some("7"));
        }
        other => panic!("{other:?}"),
    }
}

/// X15 review R9: a limit made shorter while the worker already waits on
/// the old one (Settings 30 → 1 min) applies within the 2 s timer poll,
/// with no request in between.
#[test]
fn a_shorter_limit_applies_without_a_request() {
    let path = temp_db("shorter");
    let h = open(&path);
    h.set_idle_close(Some(Duration::from_secs(3600)));
    run(&h, 1, "select 1");
    until(&h, 1);
    // The worker now waits on the hour.
    h.set_idle_close(Some(SHORT));
    match next(&h, Duration::from_millis(3000)) {
        Some(Response::IdleClosed { idle }) => assert_eq!(idle, SHORT),
        other => panic!("{other:?}"),
    }
    assert_eq!(h.info().link, Link::Idle);
}
