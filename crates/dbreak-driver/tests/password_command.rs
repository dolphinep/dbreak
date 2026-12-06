//! X8: password commands run by the worker on connect. The failing case
//! needs no database (the command fails before any network I/O); the live
//! case is `#[ignore]`d and needs the demo PostgreSQL (`DBREAK_TEST_PG`).
#![cfg(all(unix, feature = "postgres"))]

use std::thread;
use std::time::Duration;

use dbreak_config::workspace::SslMode;
use dbreak_driver::*;

fn wait(h: &DbHandle) -> Response {
    for _ in 0..6000 {
        if let Some(r) = h.try_recv() {
            return r;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("no response")
}

#[test]
fn a_failing_password_command_is_a_connect_error_with_its_stderr() {
    let info = ConnectionInfo {
        // Never reached: the command fails first.
        host: "127.0.0.1".into(),
        port: 1,
        password_command: Some("echo 'token service down' >&2; exit 7".into()),
        ..Default::default()
    };
    let h = DbHandle::spawn(|| {});
    h.send(Request::Connect(info));
    match wait(&h) {
        Response::ConnectError(e) => {
            assert!(e.starts_with("password command failed"), "{e}");
            assert!(e.contains("token service down"), "{e}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_connection_runs_the_command_too() {
    let info = ConnectionInfo {
        host: "127.0.0.1".into(),
        port: 1,
        password_command: Some("true".into()),
        ..Default::default()
    };
    let e = test_connection(&info).unwrap_err();
    assert!(e.starts_with("password command printed nothing"), "{e}");
}

/// `DBREAK_TEST_PG=postgres://breakfast:breakfast@127.0.0.1:55439/breakfast
/// cargo test -p dbreak-driver pg_live_password_command -- --ignored`
#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_password_command_supplies_the_password() {
    let Some(url) = dbreak_config::env::var("TEST_PG") else {
        eprintln!("DBREAK_TEST_PG not set; skipped");
        return;
    };
    let u = dbreak_config::workspace::parse_url(&url).expect("DBREAK_TEST_PG");
    let pw = u.password.unwrap_or_default();
    let info = ConnectionInfo {
        host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
        port: u.port.unwrap_or(5432),
        user: u.user.unwrap_or_default(),
        // Wrong on purpose: the command's output must win.
        password: "not-this".into(),
        database: u.database.unwrap_or_default(),
        ssl: SslMode::Disable,
        // The user name arrives through the placeholder.
        password_command: Some(format!(
            "test %USERNAME% = breakfast && printf '%s\\nsecond line\\n' '{pw}'"
        )),
        ..Default::default()
    };
    let h = DbHandle::spawn(|| {});
    h.send(Request::Connect(info));
    assert!(matches!(wait(&h), Response::Connected(_)));
}
