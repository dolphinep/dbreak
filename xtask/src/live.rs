//! `cargo xtask live [--engine <name>…] [--no-start [--strict]]` (X9 (3)): the live
//! database tests, one engine at a time.
//!
//! Starts the demo databases when their ports are closed (`demo/up.sh` for
//! PostgreSQL on 55439, `demo/mysql.sh` for MySQL on 33069; `--no-start`
//! only reports them as skipped, `--strict` with it makes that a failure, as
//! CI wants), then runs, per engine, the conformance
//! spec (`crates/dbreak-driver/tests/conformance.rs`) and the engine's other
//! `#[ignore]`d live tests (`pg_live*`, `mysql_live*`) with one test thread,
//! and prints one table: engine × capability (ok / SKIP reason / FAIL) plus
//! the test counts. It sets `DBREAK_LIVE=1`, so a live test that would skip
//! itself for a missing `DBREAK_TEST_*` fails instead (review #38). SSH and PTY live tests are not part of it (they need a
//! server or a terminal of their own).

use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::Duration;

use super::{cargo, root};

struct Engine {
    name: &'static str,
    /// Test name filters (any match runs).
    filters: &'static [&'static str],
    /// Port of the demo database and the script that starts it.
    port: Option<(u16, &'static str)>,
    env: &'static [(&'static str, &'static str)],
    /// Extra cargo features for `dbreak-driver` (non-default engines).
    features: &'static str,
}

const ENGINES: &[Engine] = &[
    Engine {
        name: "sqlite",
        filters: &["conformance_sqlite"],
        port: None,
        env: &[],
        features: "",
    },
    Engine {
        name: "duckdb",
        filters: &["conformance_duckdb"],
        port: None,
        env: &[],
        features: "duckdb",
    },
    Engine {
        name: "pg",
        filters: &["conformance_pg", "pg_live"],
        port: Some((55439, "demo/up.sh")),
        env: &[(
            "DBREAK_TEST_PG",
            "postgres://breakfast:breakfast@127.0.0.1:55439/breakfast",
        )],
        features: "",
    },
    Engine {
        name: "mysql",
        filters: &["conformance_mysql", "mysql_live"],
        port: Some((33069, "demo/mysql.sh")),
        env: &[(
            "DBREAK_TEST_MYSQL",
            "mysql://breakfast:breakfast@127.0.0.1:33069/breakfast",
        )],
        features: "",
    },
];

fn port_open(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
}

/// One engine's outcome for the summary.
struct Outcome {
    name: &'static str,
    lines: Vec<String>,
    passed: usize,
    failed: usize,
    error: Option<String>,
}

pub fn live(args: &[String]) -> Result<(), String> {
    let mut only: Vec<String> = Vec::new();
    let mut start = true;
    let mut strict = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--engine" => only.push(it.next().ok_or("--engine needs a name")?.clone()),
            "--no-start" => start = false,
            "--strict" => strict = true,
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    if let Some(bad) = only
        .iter()
        .find(|o| !ENGINES.iter().any(|e| e.name == o.as_str()))
    {
        return Err(format!(
            "unknown engine {bad:?} (one of: {})",
            ENGINES
                .iter()
                .map(|e| e.name)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let mut outcomes = Vec::new();
    for e in ENGINES {
        if !only.is_empty() && !only.iter().any(|o| o == e.name) {
            continue;
        }
        if let Some((port, script)) = e.port
            && !port_open(port)
        {
            if !start {
                outcomes.push(Outcome {
                    name: e.name,
                    lines: Vec::new(),
                    passed: 0,
                    failed: 0,
                    error: Some(format!(
                        "{} port {port} closed (--no-start)",
                        if strict { "FAIL" } else { "SKIP" }
                    )),
                });
                continue;
            }
            println!("==> {script} (port {port} is closed)");
            let ok = Command::new("sh")
                .arg(root().join(script))
                .current_dir(root())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if !ok || !port_open(port) {
                outcomes.push(Outcome {
                    name: e.name,
                    lines: Vec::new(),
                    passed: 0,
                    failed: 0,
                    error: Some(format!("FAIL {script} did not start the database")),
                });
                continue;
            }
        }
        outcomes.push(run_engine(e)?);
    }

    println!();
    println!("==> live summary");
    let mut bad = 0;
    for o in &outcomes {
        match &o.error {
            Some(err) => {
                println!("{:<7} {err}", o.name);
                if err.starts_with("FAIL") {
                    bad += 1;
                }
            }
            None => {
                for l in &o.lines {
                    println!("  {l}");
                }
                println!("{:<7} {} passed, {} failed", o.name, o.passed, o.failed);
                if o.failed > 0 {
                    bad += 1;
                }
            }
        }
    }
    if bad == 0 {
        Ok(())
    } else {
        Err(format!("{bad} engine(s) failed"))
    }
}

fn run_engine(e: &Engine) -> Result<Outcome, String> {
    println!("==> live tests: {}", e.name);
    let mut c = cargo();
    c.args(["test", "-p", "dbreak-driver"]);
    if !e.features.is_empty() {
        c.args(["--features", e.features]);
    }
    c.args([
        "--tests",
        "--",
        "--include-ignored",
        "--test-threads=1",
        "--nocapture",
    ]);
    c.args(e.filters);
    c.env("DBREAK_NO_KEYCHAIN", "1");
    // Review #38: a live test whose `DBREAK_TEST_*` is missing fails here
    // instead of passing without running (`env::live_var`).
    c.env("DBREAK_LIVE", "1");
    for (k, v) in e.env {
        if std::env::var_os(k).is_none() {
            c.env(k, v);
        }
    }
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = c.output().map_err(|e| format!("cargo test: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let mut lines = Vec::new();
    let (mut passed, mut failed) = (0, 0);
    for l in text.lines() {
        if l.starts_with("SKIPPED: ") {
            lines.push(l.to_owned());
        } else if l.starts_with("conformance ") {
            lines.push(l.trim_start_matches("conformance ").to_owned());
        } else if let Some(name) = l.strip_prefix("test ") {
            if name.ends_with(" ... ok") {
                passed += 1;
            } else if name.ends_with(" ... FAILED") {
                failed += 1;
                lines.push(format!("FAILED {}", name.trim_end_matches(" ... FAILED")));
            }
        }
    }
    if !out.status.success() && failed == 0 {
        // A build error or a crash: show the tail.
        let tail: Vec<&str> = text.lines().rev().take(30).collect();
        for l in tail.into_iter().rev() {
            println!("{l}");
        }
        return Ok(Outcome {
            name: e.name,
            lines,
            passed,
            failed,
            error: Some(format!("FAIL cargo test exited with {}", out.status)),
        });
    }
    // A renamed test must not turn the job green with nothing run.
    let error =
        (passed + failed == 0).then(|| format!("FAIL no test matches {}", e.filters.join(" / ")));
    Ok(Outcome {
        name: e.name,
        lines,
        passed,
        failed,
        error,
    })
}
