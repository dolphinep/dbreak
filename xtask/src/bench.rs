//! `cargo xtask bench`: the `BENCHMARKS.md` numbers in one run (X9 (2)), so
//! later phases can check for regressions. One app at a time, never in
//! parallel. Needs the demo PostgreSQL (`demo/up.sh`) for the data rows;
//! the 1M row table `public.bench_1m` is created and dropped again (through
//! `psql` on PATH or Homebrew's libpq, else `docker exec bfz-datagrip-pg`).
//!
//! Options: `--bin <path>` (default: build and use `target/release/dbreak`;
//! `--debug` builds and uses the debug binary), `--quick` (skip the 1M row
//! run), `--runs <n>` launches (default 10).

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::{PG_ENV, cargo, root, run};

/// One measurement row of the report.
struct Row {
    what: &'static str,
    value: String,
}

/// The throwaway `HOME` all launches of one run share.
fn home() -> PathBuf {
    std::env::temp_dir().join(format!("dbreak-bench-{}", std::process::id()))
}

/// A running app whose `dbreak bench:` stderr lines arrive on a channel.
struct App {
    child: Child,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
}

impl App {
    fn start(bin: &Path, env: &[(&str, &str)], pg: bool) -> Result<App, String> {
        let home = home();
        std::fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
        let mut c = Command::new(bin);
        c.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &home)
            .env("DBREAK_NO_KEYCHAIN", "1")
            .env("DBREAK_WINDOW", "1400x900")
            .current_dir(root())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let pg_env: &[(&str, &str)] = if pg { PG_ENV } else { &[] };
        for (k, v) in pg_env.iter().chain(env) {
            c.env(k, v);
        }
        // `env_clear` also took the display server away (Linux).
        for k in [
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XAUTHORITY",
            "XDG_RUNTIME_DIR",
            "LIBGL_ALWAYS_SOFTWARE",
        ] {
            if let Some(v) = std::env::var_os(k) {
                c.env(k, v);
            }
        }
        let mut child = c.spawn().map_err(|e| format!("{}: {e}", bin.display()))?;
        let err = child.stderr.take().ok_or("no stderr")?;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("bench-stderr".into())
            .spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    if line.starts_with("dbreak bench:") && tx.send(line).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(App {
            child,
            lines: rx,
            seen: Vec::new(),
        })
    }

    /// Wait for a bench line containing `needle`.
    fn wait_for(&mut self, needle: &str, timeout: Duration) -> Result<String, String> {
        let end = Instant::now() + timeout;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(l) => {
                    self.seen.push(l.clone());
                    if l.contains(needle) {
                        return Ok(l);
                    }
                }
                Err(_) => {
                    return Err(format!(
                        "no `{needle}` after {} s (saw: {:?})",
                        timeout.as_secs(),
                        self.seen
                    ));
                }
            }
        }
    }

    fn rss_mb(&self) -> Option<f64> {
        let out = Command::new("ps")
            .args(["-o", "rss=", "-p", &self.child.id().to_string()])
            .output()
            .ok()?;
        let kb: f64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
        Some(kb / 1024.0)
    }

    /// Quit it (see `Drop`).
    fn stop(self) {}

    fn exit_within(mut self, timeout: Duration) -> Result<(), String> {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            if let Ok(Some(_)) = self.child.try_wait() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err("the app did not quit".into())
    }
}

/// However a measurement ends, the app is gone after it.
impl Drop for App {
    fn drop(&mut self) {
        // Only the PID this task started; both fail when it quit by itself.
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// First integer after `key` in `line` ("first frame 154 ms" → 154).
fn num_after(line: &str, key: &str) -> Option<f64> {
    let rest = &line[line.find(key)? + key.len()..];
    let s: String = rest
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    s.parse().ok()
}

fn psql(sql: &str) -> Result<(), String> {
    let candidates = [
        "psql",
        "/opt/homebrew/opt/libpq/bin/psql",
        "/usr/local/opt/libpq/bin/psql",
    ];
    for p in candidates {
        let mut c = Command::new(p);
        c.args(["-q", "-v", "ON_ERROR_STOP=1", "-c", sql]);
        for (k, v) in PG_ENV {
            c.env(k, v);
        }
        if let Ok(out) = c.output() {
            return if out.status.success() {
                Ok(())
            } else {
                Err(String::from_utf8_lossy(&out.stderr).into_owned())
            };
        }
    }
    let out = Command::new("docker")
        .args([
            "exec",
            "bfz-datagrip-pg",
            "psql",
            "-q",
            "-U",
            "breakfast",
            "-d",
            "breakfast",
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
            sql,
        ])
        .output()
        .map_err(|e| format!("no psql and no docker: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

pub fn bench(args: &[String]) -> Result<(), String> {
    let out = measure(args);
    std::fs::remove_dir_all(home()).ok();
    out
}

fn measure(args: &[String]) -> Result<(), String> {
    let mut bin: Option<PathBuf> = None;
    let mut debug = false;
    let mut quick = false;
    let mut runs = 10usize;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bin" => bin = Some(PathBuf::from(it.next().ok_or("--bin needs a path")?)),
            "--debug" => debug = true,
            "--quick" => quick = true,
            "--runs" => {
                runs = it
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or("--runs needs a number")?;
            }
            x => return Err(format!("unexpected argument {x:?}")),
        }
    }
    let bin = match bin {
        Some(b) => b,
        None => {
            let mut build = cargo();
            if debug {
                build.args(["build", "-p", "dbreak"]);
                run(build, "cargo build -p dbreak")?;
                root().join("target/debug/dbreak")
            } else {
                build.args(["build", "--release", "-p", "dbreak"]);
                run(build, "cargo build --release -p dbreak")?;
                root().join("target/release/dbreak")
            }
        }
    };
    let mut rows: Vec<Row> = Vec::new();
    let mut push = |what: &'static str, value: String| {
        println!("    {what}: {value}");
        rows.push(Row { what, value });
    };

    // Launch: process start to exit after the first frame, and the app's
    // own "first frame presented" timer.
    println!("==> launch ({runs} runs after 2 warm-up)");
    let mut wall = Vec::new();
    let mut first = Vec::new();
    for i in 0..runs + 2 {
        let t0 = Instant::now();
        let mut app = App::start(&bin, &[("DBREAK_EXIT_AFTER_FIRST_FRAME", "1")], false)?;
        let line = app.wait_for("first frame", Duration::from_secs(60))?;
        app.exit_within(Duration::from_secs(10))?;
        if i >= 2 {
            wall.push(t0.elapsed().as_secs_f64() * 1000.0);
            first.extend(num_after(&line, "first frame"));
        }
    }
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    push(
        "launch to exit after first frame",
        format!("{:.0} ms", mean(&wall)),
    );
    push(
        "first frame presented (in-app)",
        format!("{:.0} ms", mean(&first)),
    );

    println!("==> idle RSS (10 s, no data source)");
    let app = App::start(&bin, &[], false)?;
    std::thread::sleep(Duration::from_secs(10));
    let idle = app.rss_mb();
    app.stop();
    push(
        "idle RSS, no data source",
        format!("{:.0} MB", idle.unwrap_or(0.0)),
    );

    println!("==> 100k rows in a console (Fetch more)");
    let sql = "select g, md5(g::text) from generate_series(1,100000) g";
    let mut app = App::start(
        &bin,
        &[
            ("DBREAK_AUTORUN", "1"),
            ("DBREAK_BENCH_FETCH", "100000"),
            ("DBREAK_EDITOR", sql),
        ],
        true,
    )?;
    let l = app.wait_for("first result shown", Duration::from_secs(60))?;
    push(
        "100k: first page shown",
        format!(
            "{:.0} ms after start",
            num_after(&l, "shown").unwrap_or(0.0)
        ),
    );
    let l = app.wait_for("done,", Duration::from_secs(600))?;
    push(
        "100k: all rows loaded",
        format!(
            "{:.0} ms after start",
            num_after(&l, "loaded").unwrap_or(0.0)
        ),
    );
    if let Ok(l) = app.wait_for("row store", Duration::from_secs(5)) {
        push(
            "100k: row store bytes per row",
            format!("{:.0} B", num_after(&l, "= ").unwrap_or(0.0)),
        );
    }
    std::thread::sleep(Duration::from_secs(2));
    push(
        "100k: RSS",
        format!("{:.0} MB", app.rss_mb().unwrap_or(0.0)),
    );
    app.stop();

    if !quick {
        println!("==> 1M rows: explorer table, 1,000-row pages, Fetch more");
        psql("drop table if exists public.bench_1m")?;
        psql(
            "create table public.bench_1m as select g as id, md5(g::text) as hash, \
             now() - g * interval '1 second' as at from generate_series(1,1000000) g; \
             alter table public.bench_1m add primary key (id)",
        )?;
        let table = [
            ("DBREAK_BENCH_TABLE", "public.bench_1m"),
            ("DBREAK_BENCH_PAGE", "1000"),
        ];
        let result = (|| -> Result<(), String> {
            // Unsorted: OFFSET paging (what the X8 numbers measured).
            let mut env = table.to_vec();
            env.push(("DBREAK_BENCH_FETCH", "1000000"));
            let mut app = App::start(&bin, &env, true)?;
            let l = app.wait_for("done,", Duration::from_secs(900))?;
            push(
                "1M: all rows loaded, OFFSET paging",
                format!(
                    "{:.1} s after start",
                    num_after(&l, "loaded").unwrap_or(0.0) / 1000.0
                ),
            );
            app.stop();
            // Sorted by the primary key: keyset paging.
            env.push(("DBREAK_BENCH_ORDER", "id"));
            let mut app = App::start(&bin, &env, true)?;
            let l = app.wait_for("done,", Duration::from_secs(900))?;
            push(
                "1M: all rows loaded, keyset paging (sorted by PK)",
                format!(
                    "{:.1} s after start{}",
                    num_after(&l, "loaded").unwrap_or(0.0) / 1000.0,
                    if l.contains("Keyset") {
                        ""
                    } else {
                        " (keyset NOT used)"
                    }
                ),
            );
            if let Ok(l) = app.wait_for("row store", Duration::from_secs(5)) {
                push(
                    "1M: row store bytes per row",
                    format!("{:.0} B", num_after(&l, "= ").unwrap_or(0.0)),
                );
            }
            std::thread::sleep(Duration::from_secs(2));
            push("1M: RSS", format!("{:.0} MB", app.rss_mb().unwrap_or(0.0)));
            app.stop();
            for (label, fetch) in [
                ("frame CPU, 1k rows loaded", None),
                ("frame CPU, 100k rows loaded", Some("100000")),
            ] {
                let mut env = table.to_vec();
                env.push(("DBREAK_BENCH_FRAMES", "300"));
                if let Some(f) = fetch {
                    env.push(("DBREAK_BENCH_FETCH", f));
                }
                let mut app = App::start(&bin, &env, true)?;
                let l = app.wait_for("tree off", Duration::from_secs(300))?;
                let v = format!(
                    "mean {:.2} ms, p95 {:.2} ms",
                    num_after(&l, "mean").unwrap_or(0.0),
                    num_after(&l, "p95").unwrap_or(0.0)
                );
                app.wait_for("tree on", Duration::from_secs(60))?;
                app.exit_within(Duration::from_secs(10))?;
                push(label, v);
            }
            Ok(())
        })();
        psql("drop table if exists public.bench_1m")?;
        result?;
    }

    let size = |p: &Path| {
        std::fs::metadata(p)
            .map(|m| mb(m.len()))
            .unwrap_or_else(|_| "-".into())
    };
    push("binary size", size(&bin));
    push(
        "dist binary size (target/dist)",
        size(&root().join("target/dist/dbreak")),
    );

    println!("\n| Measurement | value |\n|---|---|");
    for r in &rows {
        println!("| {} | {} |", r.what, r.value);
    }
    Ok(())
}
