//! DBreak dev tasks (the cargo-xtask pattern): `cargo xtask <task>`.
//!
//! - `check`: the quality gate, one command after the other (never in
//!   parallel): `cargo fmt --all --check`, `cargo clippy --workspace
//!   --all-targets -- -D warnings`, `cargo test --workspace`.
//! - `dist [--bin <path>] [--duckdb] [--universal]`: stripped release
//!   binary; on macOS also `DBreak.app` (ad-hoc signed), `.zip` and `.dmg`
//!   (`--universal`: one arm64 + x86_64 binary, decision D7). Nothing is
//!   signed with an identity, uploaded or published.
//! - `shots`: prints the demo-mode table (mode → screenshot, extra env,
//!   what it needs). `shots --run <mode>…` builds the release binary once
//!   and shoots the given modes one at a time; `shots --run --all` shoots
//!   every current, side-effect-free row. `--out <dir>` writes the PNGs
//!   somewhere other than `docs/screenshots/`. `--debug` shoots with the
//!   debug build instead (leaves `target/release/dbreak` alone, e.g. while
//!   the owner is running it). `--bin <path>` shoots with an existing
//!   binary (no build), `--timeout <secs>` (default 120) per shot; a failed
//!   shot is reported and the rest still run.
//! - `bench [--bin <path> | --debug] [--quick] [--runs <n>]`: the
//!   `BENCHMARKS.md` numbers (launch, idle RSS, 100k / 1M rows, frame CPU,
//!   sizes) as a table; see `bench.rs`.
//! - `live [--engine <name>…] [--no-start [--strict]]`: the live database tests one
//!   engine at a time (conformance spec + `#[ignore]`d live tests), starting
//!   the demo databases when their ports are closed; see `live.rs`.

#![expect(clippy::print_stdout, reason = "a CLI that reports on stdout")]

mod bench;
mod install;
mod live;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

/// One screenshot demo: `DBREAK_DEMO=<mode> DBREAK_SCREENSHOT=<shot>.png`.
struct Shot {
    /// `DBREAK_DEMO` value; empty = no demo (plain start).
    mode: &'static str,
    /// File name under `docs/screenshots/` (without `.png`).
    shot: &'static str,
    /// Extra environment for this shot.
    env: &'static [(&'static str, &'static str)],
    /// What must be running / loaded first.
    needs: &'static str,
    /// Writes to the demo database (re-run `demo/up.sh` afterwards).
    writes: bool,
    /// Superseded by a later shot of the same mode; kept for the record.
    historical: bool,
}

const PG: &str = "demo/up.sh";
const AUTORUN: &[(&str, &str)] = &[("DBREAK_AUTORUN", "1")];
const AUTORUN_LIGHT: &[(&str, &str)] = &[("DBREAK_AUTORUN", "1"), ("DBREAK_THEME", "dbreak-light")];
const AUTORUN_MOCHA: &[(&str, &str)] = &[
    ("DBREAK_AUTORUN", "1"),
    ("DBREAK_THEME", "catppuccin-mocha"),
];
const AUTORUN_DRACULA: &[(&str, &str)] = &[("DBREAK_AUTORUN", "1"), ("DBREAK_THEME", "dracula")];

const fn s(mode: &'static str, shot: &'static str, needs: &'static str) -> Shot {
    Shot {
        mode,
        shot,
        env: &[],
        needs,
        writes: false,
        historical: false,
    }
}

const fn old(mut x: Shot) -> Shot {
    x.historical = true;
    x
}

const fn env(mut x: Shot, env: &'static [(&'static str, &'static str)]) -> Shot {
    x.env = env;
    x
}

const fn writes(mut x: Shot) -> Shot {
    x.writes = true;
    x
}

/// The demo modes that produce a screenshot (source of truth together with
/// `CLAUDE.md`, which also lists the modes without one, such as `menus:schema`).
const SHOTS: &[Shot] = &[
    // R1–R5
    old(writes(env(
        s("submit", "r2-submitted", PG),
        &[(
            "DBREAK_EDITOR",
            "select * from menu where id > 2490 order by id",
        )],
    ))),
    old(s("stage", "r2-staged", PG)),
    old(s("ddl:menu", "r3-ddl", PG)),
    old(s("complete", "r3-complete", PG)),
    old(s("history", "r4-history", PG)),
    old(s("plan", "r5-plan", PG)),
    old(s("chain", "r5-chain", PG)),
    // V1
    env(s("", "v1-shell", PG), AUTORUN),
    s("palette", "v1-palette", PG),
    env(
        s("", "v1-light", PG),
        &[("DBREAK_AUTORUN", "1"), ("DBREAK_THEME", "light")],
    ),
    // V2
    s("sort", "v2-sort", PG),
    s("newrow", "v2-newrow", PG),
    old(s("transpose", "v2-transpose", PG)),
    old(s("record", "v2-record", PG)),
    s("viewer", "v2-viewer", PG),
    s("viewer-image", "v2-viewer-image", PG),
    s("filter", "v2-filter", PG),
    old(s("export", "v2-export", PG)),
    s("fk", "v2-fk", PG),
    // V3
    s("sources", "v3-sources", PG),
    old(s("readonly", "v3-readonly", PG)),
    // Runs the UPDATE after allowing writes; no published shot.
    old(writes(s("readonly-allow", "v3-readonly-allow", PG))),
    s("editor", "v3-editor", PG),
    // V4 (need demo/seed-erd.sql, loaded by demo/up.sh)
    old(s("erd", "v4-erd", PG)),
    s("erd-light", "v4-erd-light", PG),
    s("erd-focus", "v4-erd-focus", PG),
    s("graph", "v4-graph", PG),
    // V5
    env(
        s("sqlite", "v5-sqlite", "demo/sqlite.sh"),
        &[
            ("DBREAK_SQLITE", "demo/shop.sqlite"),
            ("DBREAK_EDITOR", "select * from orders"),
        ],
    ),
    env(
        s("mysql", "v5-mysql", "demo/mysql.sh"),
        &[
            (
                "DBREAK_MYSQL",
                "mysql://breakfast:breakfast@127.0.0.1:33069/breakfast",
            ),
            // The demo explains the console text; the default
            // `select * from menu` has no table in the MySQL demo, so the
            // plan never came and the shot timed out.
            (
                "DBREAK_EDITOR",
                "select o.id, c.email, o.status from orders o join customers c on c.id = o.customer_id where o.status = 'paid' order by o.placed_at desc",
            ),
        ],
    ),
    env(
        s(
            "engines",
            "v5-engines",
            "demo/up.sh + demo/sqlite.sh + demo/mysql.sh",
        ),
        &[
            ("DBREAK_SQLITE", "demo/shop.sqlite"),
            (
                "DBREAK_MYSQL",
                "mysql://breakfast:breakfast@127.0.0.1:33069/breakfast",
            ),
        ],
    ),
    // V6 (assistant answers from FakeProvider, no network)
    s("assistant", "v6-assistant", PG),
    s("ai-error", "v6-ai-error", PG),
    // X9 (4) AI
    env(
        s("assistant-tools", "x9-assistant-tools", PG),
        &[("DBREAK_WINDOW", "1440x960")],
    ),
    s("settings-ai", "v6-settings", PG),
    // X10 agent CLIs (fake CLI scripts replaying recorded streams)
    env(
        s("assistant-cli", "x10-assistant-cli", PG),
        &[("DBREAK_WINDOW", "1440x960")],
    ),
    s("settings-ai-cli", "x10-settings-ai-cli", PG),
    s("assistant-models", "x10-assistant-models", PG),
    // W1
    s("highlight", "w1-highlight", PG),
    s("confirm", "w1-confirm", PG),
    s("about", "w1-about", PG),
    s("update", "x16-update", PG),
    env(
        s("export", "w1-export", PG),
        &[("DBREAK_EXPORT_DIR", "/tmp")],
    ),
    s("layout", "w1-layout", PG),
    s("transpose", "w1-transpose", PG),
    s("record", "w1-record", PG),
    s("erd", "w1-erd", PG),
    // W2
    s(
        "terminal",
        "w2-terminal",
        "demo/up.sh + psql (or Homebrew libpq)",
    ),
    s("terminal-colors", "w2-terminal-colors", PG),
    env(s("", "w2-titlebar", PG), AUTORUN),
    s("menus", "w2-menu-table", PG),
    s("menus:source", "w2-menu-source", PG),
    s("import", "w2-import", PG),
    s("find", "w2-find", "demo/up.sh (seed-w2c.sql)"),
    s("goto", "w2-goto", "demo/up.sh (seed-w2c.sql)"),
    s("goto-col", "w2-goto-col", PG),
    // W3
    s("design", "w3-design", PG),
    s("design-alter", "w3-design-alter", PG),
    writes(s("compare", "w3-compare", PG)),
    // W4a
    s("format", "w4-format", PG),
    s("multicursor", "w4-multicursor", PG),
    s("readonly", "w4-readonly", PG),
    s("keymap", "w4-keymap", PG),
    s("history", "w4-history", PG),
    // W4b (need demo/seed-w4b.sql, loaded by demo/up.sh)
    s("fk-nav", "w4-fk-nav", PG),
    s("related", "w4-related", PG),
    s("colstats", "w4-colstats", PG),
    s("editors", "w4-editors", PG),
    s("json-tree", "w4-json-tree", PG),
    s("pinned", "w4-pinned", PG),
    s("chart", "w4-chart", PG),
    s("ask-result", "w4-ask-result", PG),
    // X1
    s("suggest-where", "x1-suggest-where", PG),
    s("suggest-join", "x1-suggest-join", PG),
    s("filter-row", "x1-filter-row", PG),
    s("filter-values", "x1-filter-values", PG),
    s("aggregate", "x1-aggregate", PG),
    s("paste-rows", "x1-paste", PG),
    // X3
    s("design-relation", "x3-relation", PG),
    s("design-nm", "x3-nm", PG),
    s("design-code", "x4-code", PG),
    s("design-groups", "x4-groups", PG),
    s("erd-path", "x3-path", PG),
    s("erd-present", "x3-present", PG),
    // X5 (bundled demo/migrations/golang-migrate; nothing runs on a DB)
    s("migrations", "x5-migrations", PG),
    s("timeline", "x5-timeline", PG),
    s("export-migration", "x5-export", PG),
    // X6
    s("structure", "x6-structure", PG),
    s("explain-graph", "x6-explain", PG),
    s("explain-compare", "x6-explain-compare", PG),
    s("generator", "x6-generator", PG),
    s("fetch-more", "x6-fetch-more", PG),
    // X6b: password choice + prompt (nothing saved, no keychain)
    s("source-new", "x6b-source-password", PG),
    s("password-prompt", "x6b-password-prompt", PG),
    // X8: password command, connection import (DBeaver fixture), Security
    // page + master password prompt (temp path, nothing written)
    s("source-command", "x8-source-command", PG),
    s("import-preview", "x8-import-preview", PG),
    s("settings-security", "x8-settings-security", PG),
    // X8: "LIMIT 500 added by DBreak" in the toolbar of an explorer table
    s("fetch-more", "x8-limit-label", PG),
    // X9: data safety (nothing is written: the preview is not submitted,
    // the export is not started)
    s("commit-preview", "x9-commit-preview", PG),
    s("access-modes", "x9-access-modes", PG),
    s("export-ask", "x9-export-ask", PG),
    s("more-available", "x9-more-available", PG),
    // X9 (4): ⌘I inline edit in the console (Fake provider; nothing runs)
    s("assistant-inline", "x9-assistant-inline", PG),
    // X9 (4): Suggest indexes on a plan (Fake provider; nothing is created)
    s("index-advice", "x9-index-advice", PG),
    // X9 (4): per-source AI privacy in Settings → AI (in memory only)
    env(
        s("settings-privacy", "x9-settings-privacy", PG),
        &[("DBREAK_WINDOW", "1440x1100")],
    ),
    // X9 (4): an AI proposal under review (memory store; nothing applied)
    s("proposal-preview", "x9-proposal-preview", PG),
    // X9 (3): SSH client choice in the source editor (nothing connects);
    // CSV + Parquet opened as DuckDB tables (files only read)
    s("source-ssh", "x9-source-ssh", PG),
    s("duckdb-file", "x9-duckdb-file", "demo/data (in the repo)"),
    // X12: inline errors in the source editor after Save (nothing saved)
    // (X12 C: + URL error and duplicate-name warning)
    s("source-errors", "x12-source-errors", PG),
    // X12 C: Browse… beside Database lists the demo server's databases
    // (read-only session, nothing saved)
    s("source-browse", "x12-source-browse", PG),
    // X12: a server source (no database) with its databases, one opened
    // and a console bound to it (read-only)
    s("server-source", "x12-server-source", PG),
    // X13: a table opened from the explorer selected in it (schema open,
    // header buttons, the tree focused); read-only
    s("explorer-selection", "x13-explorer-selection", PG),
    // X15: the status bar's connections popup (console with a result, the
    // explorer, a second console closed while idle); read-only
    s("connections", "x15-connections", PG),
    // X15 C1: a server source showing one of its databases ("(N hidden)")
    // with the databases popup open; the filter stays in memory
    s("databases", "x15-databases", PG),
    // X15 C2: the top bar's workspace chip menu (four workspaces made under
    // $TMPDIR/dbreak-demo-ws, never the real config dir); nothing switched
    s("workspaces", "x15-workspaces", PG),
    // X15 C3: Settings → Appearance at the font pickers, UI = Geist and
    // editor = JetBrains Mono (in memory, nothing saved)
    s("settings-fonts", "x15-settings-fonts", PG),
    // X15 B: three consoles, one pinned (green), one blue, a result in the
    // pinned one; its right-click menu open; the explorer folded to a rail.
    // Read-only.
    s("tabs", "x15-tabs", PG),
    s("tab-menu", "x15-tab-menu", PG),
    s("explorer-rail", "x15-explorer-rail", PG),
    // X18: saved sources in two folders and the root, "scratch" caught
    // mid-drag with the drop line under "shop-prod" (sources in memory,
    // nothing saved); dark and light
    s("explorer-folders", "x18-explorer-folders", PG),
    env(
        s("explorer-folders", "x18-explorer-folders-light", PG),
        &[("DBREAK_THEME", "dbreak-light")],
    ),
    // X18: Choose what to show: the demo source shows `public` (without
    // `notes`) and `shop`; the row's "(N hidden)" hint and the popup under
    // it (choice in memory, nothing saved); dark and light
    s("explorer-pick", "x18-explorer-pick", PG),
    env(
        s("explorer-pick", "x18-explorer-pick-light", PG),
        &[("DBREAK_THEME", "dbreak-light")],
    ),
    // X14: Structure tab pickers (type list open, new index / FK filled in,
    // nothing added or applied)
    env(
        s("structure-pickers", "x14-structure-pickers", PG),
        &[("DBREAK_WINDOW", "1440x980")],
    ),
    // X11: toolbars of a narrow leaf beside the docked Assistant (console
    // with its result under the editor; an explorer table at the minimum
    // window width); read-only, Fake provider
    env(
        s("narrow", "x11-narrow-console", PG),
        &[("DBREAK_WINDOW", "1100x700"), ("DBREAK_RESULTS", "inline")],
    ),
    env(
        s("narrow-table", "x11-narrow-900", PG),
        &[("DBREAK_WINDOW", "900x650")],
    ),
    // Review fixes (S4): the ERD toolbar of a narrow leaf (shop schema,
    // Assistant docked beside it); read-only, needs demo/seed-erd.sql
    env(
        s("narrow-erd", "x11-narrow-erd", PG),
        &[("DBREAK_WINDOW", "900x650")],
    ),
    // Cleanup round: the Find-in-result bar (placeholder) under the WHERE box
    s("find-in-result", "c1-find-in-result", PG),
    // X6b: the three UI fonts on the same table
    env(
        s("table:menu", "x6b-font-inter", PG),
        &[("DBREAK_UI_FONT", "inter")],
    ),
    env(
        s("table:menu", "x6b-font-plex", PG),
        &[("DBREAK_UI_FONT", "plex-sans")],
    ),
    env(
        s("table:menu", "x6b-font-source", PG),
        &[("DBREAK_UI_FONT", "source-sans")],
    ),
    // X2
    s("settings", "x2-settings", PG),
    s("theme-editor", "x2-theme-editor", PG),
    s("welcome", "x2-welcome", "nothing (PG* ignored)"),
    // X16
    s(
        "welcome-sample",
        "x16-sample",
        "nothing (PG* ignored; the sample goes to a temp folder)",
    ),
    s("cheat-sheet", "x2-cheat-sheet", PG),
    // X17: what the agent can see + Preview as agent on prod; the audit
    // viewer after scripted read calls (audit file in a temp folder)
    s("mcp-panel", "x17-mcp-panel", PG),
    s("mcp-audit", "x17-mcp-audit", PG),
    // X17 (P3): named clients (temp folder, one revoked, a fresh token)
    s("mcp-clients", "x17-mcp-clients", PG),
    // X17 (P4): a session grant on prod and a proposal made under it
    s("mcp-grant", "x17-mcp-grant", PG),
    env(s("", "v1-shell-light", PG), AUTORUN_LIGHT),
    env(s("", "x2-catppuccin", PG), AUTORUN_MOCHA),
    env(s("", "x2-dracula", PG), AUTORUN_DRACULA),
];

/// The demo PostgreSQL from `demo/up.sh` (local Docker only), used when the
/// caller has not set `PG*` itself.
const PG_ENV: &[(&str, &str)] = &[
    ("PGHOST", "127.0.0.1"),
    ("PGPORT", "55439"),
    ("PGUSER", "breakfast"),
    ("PGPASSWORD", "breakfast"),
    ("PGDATABASE", "breakfast"),
];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("check") => check(),
        Some("shots") => shots(&args[1..]),
        Some("dist") => dist(&args[1..]),
        Some("install") => install::install(&args[1..]),
        Some("update-feed") => install::update_feed(&args[1..]),
        Some("crate-graph") => crate_graph(),
        Some("bench") => bench::bench(&args[1..]),
        Some("live") => live::live(&args[1..]),
        Some("sweep") => sweep(&args[1..]),
        _ => {
            println!(
                "usage: cargo xtask check\n       cargo xtask shots [--run (<mode>… | --all)] [--out <dir>] [--debug | --bin <path>] [--duckdb] [--timeout <secs>]\n       cargo xtask dist [--bin <path>] [--duckdb]\n       cargo xtask install [--duckdb] [--to <folder>]\n       cargo xtask update-feed --version <v> [--duckdb]\n       cargo xtask crate-graph\n       cargo xtask bench [--bin <path> | --debug] [--quick] [--runs <n>]\n       cargo xtask live [--engine <name>…] [--no-start]\n       cargo xtask sweep [--max-gb <n>]"
            );
            Err("unknown task".into())
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

fn root() -> PathBuf {
    // xtask/ sits directly under the workspace root.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn cargo() -> Command {
    let mut c = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    c.current_dir(root());
    c
}

fn run(mut c: Command, what: &str) -> Result<(), String> {
    println!("==> {what}");
    let status = c.status().map_err(|e| format!("{what}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{what} failed ({status})"))
    }
}

/// The quality gate, strictly sequential.
fn check() -> Result<(), String> {
    let mut fmt = cargo();
    fmt.args(["fmt", "--all", "--check"]);
    run(fmt, "cargo fmt --all --check")?;
    let mut clippy = cargo();
    clippy.args([
        "clippy",
        "--workspace",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ]);
    run(
        clippy,
        "cargo clippy --workspace --all-targets -- -D warnings",
    )?;
    let mut test = cargo();
    test.args(["test", "--workspace"]);
    run(test, "cargo test --workspace")?;
    crate_graph()?;
    // cargo-deny is a separate install; CI always runs it.
    let has_deny = cargo()
        .args(["deny", "--version"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if has_deny {
        let mut deny = cargo();
        deny.args(["deny", "check"]);
        run(deny, "cargo deny check")?;
    } else {
        println!("==> cargo deny check skipped (cargo install cargo-deny --locked)");
    }
    // Only a hint here: clearing the build would make the next check slow.
    let gb = gib(dir_size(&debug_dir()));
    if gb > SWEEP_MAX_GB {
        println!("==> target/debug is {gb:.1} GB; `cargo xtask sweep` clears it");
    }
    Ok(())
}

/// Default limit of `cargo xtask sweep`, in GB.
const SWEEP_MAX_GB: f64 = 20.0;

/// Where cargo builds to (cargo runs in [`root`], so a relative
/// `CARGO_TARGET_DIR` counts from there).
fn target_dir() -> PathBuf {
    root().join(std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()))
}

fn debug_dir() -> PathBuf {
    target_dir().join("debug")
}

/// Bytes under `dir` (files only, symlinks not followed); 0 when missing.
fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                stack.push(e.path());
            } else if meta.is_file() {
                total += meta.len();
            }
        }
    }
    total
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / 1e9
}

/// Clears the debug build (`cargo clean --profile dev`) once it is larger
/// than `--max-gb` (default 20). Stale object files and incremental caches
/// pile up with every test run and cargo never removes them; the release
/// build is left alone.
fn sweep(args: &[String]) -> Result<(), String> {
    let mut max = SWEEP_MAX_GB;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--max-gb" => {
                let v = it.next().ok_or("--max-gb needs a number")?;
                max = v
                    .parse()
                    .map_err(|_| format!("--max-gb {v:?} is not a number"))?;
            }
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    let gb = gib(dir_size(&debug_dir()));
    if gb <= max {
        println!("==> target/debug is {gb:.1} GB (limit {max} GB), nothing to do");
        return Ok(());
    }
    let mut clean = cargo();
    clean.args(["clean", "--profile", "dev"]);
    run(
        clean,
        &format!("target/debug is {gb:.1} GB > {max} GB: cargo clean --profile dev"),
    )
}

/// Arguments of the `dist` build. Security audit #44: `demo` is a default
/// feature for `cargo run` and `cargo xtask shots`, but a shipped binary
/// must not carry the demo / screenshot code (it writes and runs fake agent
/// CLI scripts), so the release build turns the defaults off.
fn dist_build_args(duckdb: bool) -> Vec<&'static str> {
    let mut a = vec![
        "build",
        "--profile",
        "dist",
        "-p",
        "dbreak",
        "--no-default-features",
    ];
    if duckdb {
        a.extend(["--features", "duckdb"]);
    }
    a
}

/// X16 (D7): the two macOS targets `--universal` builds and `lipo` joins.
const MAC_TARGETS: [&str; 2] = ["aarch64-apple-darwin", "x86_64-apple-darwin"];

/// The release binary with the `dist` profile (fat LTO, one codegen unit,
/// stripped), copied to `target/dist/` with its size. X8: on macOS also
/// `DBreak.app`,
/// `dbreak-<version>-macos-<arch>.zip` (ditto) and `.dmg` (hdiutil, with an
/// Applications link) — and their SHA-256 for the cask; elsewhere a
/// `.tar.gz` of the binary. `--bin <path>` packages an existing binary
/// instead of building (e.g. `target/release/dbreak`). X16: `--universal`
/// (macOS) builds both [`MAC_TARGETS`] and joins them with `lipo`; the app
/// gets an ad-hoc signature (`codesign -s -`, no identity: decision D1).
/// Nothing is uploaded, tagged or published.
fn dist(args: &[String]) -> Result<(), String> {
    let mut bin_arg: Option<PathBuf> = None;
    let mut duckdb = false;
    let mut universal = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bin" => bin_arg = Some(PathBuf::from(it.next().ok_or("--bin needs a path")?)),
            // DuckDB is opt-in since the review round (binary size).
            "--duckdb" => duckdb = true,
            "--universal" => universal = true,
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    if universal && !cfg!(target_os = "macos") {
        return Err("--universal is for macOS only".into());
    }
    if universal && bin_arg.is_some() {
        return Err("--universal builds its own binaries; drop --bin".into());
    }
    let exe = if cfg!(windows) {
        "dbreak.exe"
    } else {
        "dbreak"
    };
    let out = target_dir().join("dist");
    let from = match bin_arg {
        Some(b) => b,
        None if universal => {
            let mut parts = Vec::new();
            for t in MAC_TARGETS {
                let mut build = cargo();
                build.args(dist_build_args(duckdb)).args(["--target", t]);
                run(build, &format!("cargo build --profile dist ({t})"))?;
                parts.push(target_dir().join(t).join("dist").join(exe));
            }
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            let joined = out.join(exe);
            let mut lipo = Command::new("lipo");
            lipo.arg("-create").args(&parts).arg("-output").arg(&joined);
            run(lipo, "lipo -create (universal)")?;
            joined
        }
        None => {
            let mut build = cargo();
            build.args(dist_build_args(duckdb));
            run(
                build,
                "cargo build --profile dist -p dbreak --no-default-features",
            )?;
            out.join(exe)
        }
    };
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    // `update-feed` builds a "newer" app with DBREAK_VERSION (build.rs reads it too).
    let version_env = std::env::var("DBREAK_VERSION")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let version = version_env.as_deref().unwrap_or(env!("CARGO_PKG_VERSION"));
    let os = std::env::consts::OS;
    let arch = if universal {
        "universal"
    } else {
        std::env::consts::ARCH
    };
    let stem = format!("dbreak-{version}-{os}-{arch}");
    let name = format!("{stem}{}", if cfg!(windows) { ".exe" } else { "" });
    let to = out.join(&name);
    std::fs::copy(&from, &to).map_err(|e| format!("copy {}: {e}", from.display()))?;
    let size = std::fs::metadata(&to).map_err(|e| e.to_string())?.len();
    println!(
        "target/dist/{name}: {:.1} MB ({size} bytes)",
        size as f64 / 1_000_000.0
    );
    if cfg!(target_os = "macos") {
        mac_bundle(&to, &out, &stem, version)?;
    } else if !cfg!(windows) {
        let mut tar = Command::new("tar");
        tar.current_dir(&out)
            .args(["-czf", &format!("{stem}.tar.gz"), &name]);
        run(tar, &format!("tar {stem}.tar.gz"))?;
    }
    Ok(())
}

const INFO_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleName</key><string>DBreak</string>
	<key>CFBundleDisplayName</key><string>DBreak</string>
	<key>CFBundleIdentifier</key><string>dev.breakfastz.dbreak</string>
	<key>CFBundleExecutable</key><string>dbreak</string>
	<key>CFBundleIconFile</key><string>dbreak</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>@VERSION@</string>
	<key>CFBundleVersion</key><string>@VERSION@</string>
	<key>LSMinimumSystemVersion</key><string>11.0</string>
	<key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#;

/// `DBreak.app` + `.zip` + `.dmg` under `target/dist/` (macOS tools only).
fn mac_bundle(bin: &Path, out: &Path, stem: &str, version: &str) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    let stage = out.join("stage");
    if stage.exists() {
        std::fs::remove_dir_all(&stage).map_err(io)?;
    }
    let app = stage.join("DBreak.app/Contents");
    std::fs::create_dir_all(app.join("MacOS")).map_err(io)?;
    std::fs::create_dir_all(app.join("Resources")).map_err(io)?;
    std::fs::copy(bin, app.join("MacOS/dbreak")).map_err(io)?;
    std::fs::write(
        app.join("Info.plist"),
        INFO_PLIST.replace("@VERSION@", version),
    )
    .map_err(io)?;
    // Icon: from docs/app-icon.png (1024 px, white tile on Apple's
    // icon grid; regenerate it from docs/app-icon.svg) with sips + iconutil.
    let iconset = out.join("dbreak.iconset");
    std::fs::create_dir_all(&iconset).map_err(io)?;
    let logo = root().join("docs/app-icon.png");
    let mut icon_ok = true;
    for (px, file) in [
        (16, "icon_16x16.png"),
        (32, "icon_16x16@2x.png"),
        (32, "icon_32x32.png"),
        (64, "icon_32x32@2x.png"),
        (128, "icon_128x128.png"),
        (256, "icon_128x128@2x.png"),
        (256, "icon_256x256.png"),
        (512, "icon_256x256@2x.png"),
        (512, "icon_512x512.png"),
        (1024, "icon_512x512@2x.png"),
    ] {
        icon_ok &= Command::new("sips")
            .args(["-z", &px.to_string(), &px.to_string()])
            .arg(&logo)
            .arg("--out")
            .arg(iconset.join(file))
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    }
    icon_ok = icon_ok
        && Command::new("iconutil")
            .args(["-c", "icns"])
            .arg(&iconset)
            .arg("-o")
            .arg(app.join("Resources/dbreak.icns"))
            .status()
            .is_ok_and(|s| s.success());
    std::fs::remove_dir_all(&iconset).map_err(io)?;
    if !icon_ok {
        return Err("no app icon: sips or iconutil failed (see above)".into());
    }
    // X16 (D1, unsigned release): an ad-hoc signature over the finished
    // bundle. Apple Silicon refuses to run unsigned code, and the linker's
    // own ad-hoc signature covers only the binary, not the bundle we just
    // put around it (Info.plist, icon).
    let mut sign = Command::new("codesign");
    sign.args(["--force", "--deep", "--sign", "-"])
        .arg(stage.join("DBreak.app"));
    run(sign, "codesign --sign - DBreak.app (ad-hoc)")?;
    let mut verify = Command::new("codesign");
    verify
        .args(["--verify", "--deep", "--strict"])
        .arg(stage.join("DBreak.app"));
    run(verify, "codesign --verify DBreak.app")?;
    let zip = out.join(format!("{stem}.zip"));
    let dmg = out.join(format!("{stem}.dmg"));
    for f in [&zip, &dmg] {
        if f.exists() {
            std::fs::remove_file(f).map_err(io)?;
        }
    }
    let mut ditto = Command::new("ditto");
    ditto
        .args(["-c", "-k", "--norsrc", "--keepParent"])
        .arg(stage.join("DBreak.app"))
        .arg(&zip);
    run(ditto, &format!("ditto {stem}.zip"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink("/Applications", stage.join("Applications")).map_err(io)?;
    let mut hdi = Command::new("hdiutil");
    hdi.args([
        "create",
        "-quiet",
        "-volname",
        "DBreak",
        "-fs",
        "HFS+",
        "-format",
        "UDZO",
        "-srcfolder",
    ])
    .arg(&stage)
    .arg(&dmg);
    run(hdi, &format!("hdiutil {stem}.dmg"))?;
    std::fs::remove_dir_all(&stage).map_err(io)?;
    for f in [&zip, &dmg] {
        let sum = install::sha256(f)?;
        let size = std::fs::metadata(f).map_err(io)?.len();
        println!(
            "target/dist/{}: {:.1} MB, sha256 {sum}",
            f.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
            size as f64 / 1_000_000.0
        );
    }
    Ok(())
}

/// External crates a layer must not pull in, by crate.
const FORBIDDEN: &[(&str, &[&str])] = &[
    (
        "dbreak-core",
        &[
            "egui",
            "eframe",
            "emath",
            "ecolor",
            "tokio",
            "reqwest",
            "hyper",
            "tokio-postgres",
            "mysql_async",
            "rusqlite",
            "duckdb",
            "russh",
            "rmcp",
            "keyring",
            "portable-pty",
            "rfd",
        ],
    ),
    ("dbreak-config", &["egui", "eframe", "tokio", "reqwest"]),
    ("dbreak-erd", &["egui", "eframe", "tokio", "reqwest"]),
    ("dbreak-driver", &["egui", "eframe"]),
    ("dbreak-ai", &["egui", "eframe"]),
    ("dbreak-mcp", &["egui", "eframe"]),
    ("dbreak-term", &["egui", "eframe"]),
    // The app reaches databases, MCP and terminals through the crates above.
    (
        "dbreak",
        &[
            "tokio",
            "tokio-postgres",
            "mysql_async",
            "rusqlite",
            "duckdb",
            "russh",
            "hyper",
            "rmcp",
            "keyring",
            "portable-pty",
        ],
    ),
];

/// The workspace crates, their dependencies (from `cargo metadata`), line
/// counts, and the layering rules (docs/ARCHITECTURE.md): no cycle, core
/// without egui / tokio / network, only `dbreak-ui` and `dbreak` on egui,
/// nothing below the binary on `dbreak-ui`.
fn crate_graph() -> Result<(), String> {
    let out = cargo()
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .stderr(std::process::Stdio::inherit())
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo metadata failed ({})", out.status));
    }
    let meta = serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: {e}"))?;
    let mut crates: Vec<(String, Vec<String>, Vec<String>, usize)> = package_deps(&meta)
        .into_iter()
        .filter(|p| p.name != "xtask")
        .map(|p| {
            let lines = rust_lines(&p.dir.join("src"));
            (p.name, p.internal, p.external, lines)
        })
        .collect();
    crates.sort();
    if crates.is_empty() {
        return Err("cargo metadata lists no workspace crate".into());
    }
    let mut errors = Vec::new();
    for (name, internal, external, _) in &crates {
        for (krate, banned) in FORBIDDEN {
            if name == krate {
                for b in *banned {
                    if external.iter().any(|e| e == b) {
                        errors.push(format!("{name} depends on {b}"));
                    }
                }
            }
        }
        if name != "dbreak" && internal.iter().any(|d| d == "dbreak-ui") && name != "dbreak-ui" {
            errors.push(format!("{name} depends on dbreak-ui (only the binary may)"));
        }
        if name != "dbreak-ui" && name != "dbreak" && external.iter().any(|e| e.starts_with("egui"))
        {
            errors.push(format!(
                "{name} depends on egui (only dbreak-ui and dbreak may)"
            ));
        }
    }
    // Cycle check: repeatedly peel crates whose internal deps are all placed.
    let mut placed: Vec<String> = Vec::new();
    let mut layers: Vec<Vec<String>> = Vec::new();
    while placed.len() < crates.len() {
        let layer: Vec<String> = crates
            .iter()
            .filter(|(n, deps, _, _)| {
                !placed.contains(n) && deps.iter().all(|d| placed.contains(d))
            })
            .map(|(n, ..)| n.clone())
            .collect();
        if layer.is_empty() {
            errors.push("dependency cycle between workspace crates".into());
            break;
        }
        placed.extend(layer.iter().cloned());
        layers.push(layer);
    }
    let total: usize = crates.iter().map(|c| c.3).sum();
    println!(
        "==> crate graph ({} crates, {total} lines of Rust under src/)",
        crates.len()
    );
    for (i, layer) in layers.iter().enumerate() {
        for n in layer {
            let Some((_, internal, _, lines)) = crates.iter().find(|c| &c.0 == n) else {
                continue;
            };
            let deps = if internal.is_empty() {
                "-".to_owned()
            } else {
                internal.join(", ")
            };
            println!("  L{i}  {n:<14} {lines:>6}  -> {deps}");
        }
    }
    if errors.is_empty() {
        println!("  layering rules: ok");
        Ok(())
    } else {
        for e in &errors {
            println!("  rule broken: {e}");
        }
        Err(format!("{} layering rule(s) broken", errors.len()))
    }
}

/// A workspace crate and what it depends on.
struct Package {
    name: String,
    dir: PathBuf,
    internal: Vec<String>,
    external: Vec<String>,
}

/// The crates of `cargo metadata --no-deps`, with internal (`dbreak-*`) and
/// external dependency names as crates.io spells them: every target, build
/// dependencies and optional ones too, renames resolved. Dev dependencies
/// may cross layers.
fn package_deps(meta: &serde_json::Value) -> Vec<Package> {
    let list = |v: &serde_json::Value, k: &str| v[k].as_array().cloned().unwrap_or_default();
    let text = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap_or_default().to_owned();
    list(meta, "packages")
        .iter()
        .map(|p| {
            let mut names: Vec<String> = list(p, "dependencies")
                .iter()
                .filter(|d| d["kind"].as_str() != Some("dev"))
                .map(|d| text(d, "name"))
                .collect();
            names.sort();
            names.dedup();
            let (internal, external) = names.into_iter().partition(|n| n.starts_with("dbreak-"));
            Package {
                name: text(p, "name"),
                dir: Path::new(&text(p, "manifest_path"))
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_default(),
                internal,
                external,
            }
        })
        .collect()
}

fn rust_lines(dir: &Path) -> usize {
    let mut n = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                n += std::fs::read_to_string(&p)
                    .map(|t| t.lines().count())
                    .unwrap_or(0);
            }
        }
    }
    n
}

fn print_table() {
    println!(
        "{:<16} {:<20} {:<8} needs / extra env",
        "DBREAK_DEMO", "shot", "flags"
    );
    for x in SHOTS {
        let mut flags = String::new();
        if x.writes {
            flags.push('W');
        }
        if x.historical {
            flags.push('H');
        }
        let env: Vec<String> = x.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let mode = if x.mode.is_empty() { "(none)" } else { x.mode };
        println!(
            "{:<16} {:<20} {:<8} {}{}",
            mode,
            x.shot,
            flags,
            x.needs,
            if env.is_empty() {
                String::new()
            } else {
                format!(" · {}", env.join(" "))
            }
        );
    }
    println!(
        "\nW = writes to the demo DB (run demo/up.sh afterwards) · H = superseded by a later shot of the same mode"
    );
}

fn shots(args: &[String]) -> Result<(), String> {
    let mut run_modes: Option<Vec<String>> = None;
    let mut all = false;
    let mut out = root().join("docs/screenshots");
    let mut debug = false;
    let mut bin_arg: Option<PathBuf> = None;
    let mut timeout = 120u64;
    // DuckDB is opt-in (binary size); without it the `duckdb-file` shot is skipped.
    let mut duckdb = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--run" => run_modes = Some(Vec::new()),
            "--all" => all = true,
            "--debug" => debug = true,
            "--duckdb" => duckdb = true,
            "--bin" => bin_arg = Some(PathBuf::from(it.next().ok_or("--bin needs a path")?)),
            "--timeout" => {
                timeout = it
                    .next()
                    .and_then(|t| t.parse().ok())
                    .ok_or("--timeout needs seconds")?;
            }
            "--out" => out = PathBuf::from(it.next().ok_or("--out needs a directory")?),
            m => match run_modes.as_mut() {
                Some(v) => v.push(m.to_owned()),
                None => return Err(format!("unexpected argument {m:?}")),
            },
        }
    }
    let Some(modes) = run_modes else {
        print_table();
        return Ok(());
    };
    let picked: Vec<&Shot> = if all {
        SHOTS
            .iter()
            .filter(|x| !x.writes && !x.historical)
            .filter(|x| {
                let keep = duckdb || bin_arg.is_some() || !x.mode.starts_with("duckdb");
                if !keep {
                    println!("==> {} skipped (build with --duckdb)", x.mode);
                }
                keep
            })
            .collect()
    } else {
        let mut v = Vec::new();
        for m in &modes {
            let x = SHOTS
                .iter()
                .find(|x| x.mode == m.as_str() && !x.historical)
                .or_else(|| SHOTS.iter().find(|x| x.shot == m.as_str()))
                .ok_or_else(|| format!("no demo mode or shot named {m:?}"))?;
            v.push(x);
        }
        v
    };
    if picked.is_empty() {
        return Err("nothing to shoot: give modes after --run, or --all".into());
    }
    let mut build = cargo();
    let bin = if let Some(b) = bin_arg {
        b
    } else if debug {
        build.args(["build", "-p", "dbreak"]);
        if duckdb {
            build.args(["--features", "duckdb"]);
        }
        run(build, "cargo build -p dbreak")?;
        target_dir().join("debug/dbreak")
    } else {
        build.args(["build", "--release", "-p", "dbreak"]);
        if duckdb {
            build.args(["--features", "duckdb"]);
        }
        run(build, "cargo build --release -p dbreak")?;
        target_dir().join("release/dbreak")
    };
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    // One app at a time: each run quits by itself after its screenshot.
    let mut failed = Vec::new();
    for x in picked {
        if let Err(e) = shoot(&bin, x, &out, Duration::from_secs(timeout)) {
            eprintln!("xtask: {e}");
            failed.push(x.shot);
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} shot(s) failed: {}",
            failed.len(),
            failed.join(", ")
        ))
    }
}

fn shoot(bin: &Path, x: &Shot, out: &Path, timeout: Duration) -> Result<(), String> {
    let path = out.join(format!("{}.png", x.shot));
    println!(
        "==> {} -> {}",
        if x.mode.is_empty() { "(none)" } else { x.mode },
        path.display()
    );
    let mut c = Command::new(bin);
    c.current_dir(root());
    for (k, v) in PG_ENV {
        if std::env::var_os(k).is_none() {
            c.env(k, v);
        }
    }
    if !x.mode.is_empty() {
        c.env("DBREAK_DEMO", x.mode);
    }
    c.env("DBREAK_SCREENSHOT", &path);
    for (k, v) in x.env {
        c.env(k, v);
    }
    let mut child = c.spawn().map_err(|e| format!("{}: {e}", bin.display()))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("{}: exited with {status}", x.shot)),
            Ok(None) if start.elapsed() > timeout => {
                child.kill().map_err(|e| format!("{}: kill: {e}", x.shot))?;
                // Reap it so no zombie is left behind.
                child.wait().map_err(|e| format!("{}: wait: {e}", x.shot))?;
                return Err(format!(
                    "{}: no screenshot after {} s",
                    x.shot,
                    timeout.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(e) => return Err(format!("{}: {e}", x.shot)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependencies_are_read_from_every_table() {
        let meta = serde_json::json!({"packages": [{
            "name": "dbreak-core",
            "manifest_path": "/w/crates/dbreak-core/Cargo.toml",
            "dependencies": [
                {"name": "mysql_async", "kind": null, "rename": "my", "target": null},
                {"name": "tokio", "kind": null, "target": "cfg(unix)", "optional": true},
                {"name": "cc", "kind": "build"},
                {"name": "dbreak-term", "kind": null},
                {"name": "egui", "kind": "dev"},
            ],
        }]});
        let p = package_deps(&meta).remove(0);
        assert_eq!(p.dir, Path::new("/w/crates/dbreak-core"));
        assert_eq!(p.internal, ["dbreak-term"]);
        assert_eq!(p.external, ["cc", "mysql_async", "tokio"]);
        let banned = FORBIDDEN.iter().find(|f| f.0 == p.name).expect("rule").1;
        assert!(banned.contains(&"mysql_async"));
    }

    #[test]
    fn dist_builds_without_the_demo_feature() {
        let a = dist_build_args(false);
        assert!(a.contains(&"--no-default-features"), "{a:?}");
        assert!(!a.iter().any(|x| x.contains("demo")), "{a:?}");
        let a = dist_build_args(true);
        assert!(a.contains(&"--no-default-features"), "{a:?}");
        assert_eq!(a[a.len() - 2..], ["--features", "duckdb"]);
    }

    #[test]
    fn release_workflow_builds_without_the_demo_feature() {
        let wf = std::fs::read_to_string(root().join(".github/workflows/release.yml"))
            .expect("release.yml");
        for line in wf.lines().filter(|l| l.contains("cargo build")) {
            assert!(line.contains("--no-default-features"), "{line}");
        }
        // X16: the release builds through `cargo xtask dist` (which turns
        // the defaults off, see above), with DuckDB everywhere (D2).
        assert!(wf.contains("run: cargo xtask dist ${{ matrix.dist }}"));
        let dists: Vec<&str> = wf
            .lines()
            .filter_map(|l| l.trim().strip_prefix("dist: "))
            .collect();
        assert_eq!(dists.len(), 3, "{dists:?}");
        assert!(dists.iter().all(|d| d.contains("--duckdb")), "{dists:?}");
    }

    #[test]
    fn release_asset_names_match_the_landing_page() {
        // D15: fixed names; site/src/data.ts links to them.
        let wf = std::fs::read_to_string(root().join(".github/workflows/release.yml"))
            .expect("release.yml");
        let site = std::fs::read_to_string(root().join("site/src/data.ts")).expect("data.ts");
        for name in [
            "DBreak-macos-universal.dmg",
            "DBreak-linux-x86_64.AppImage",
            "DBreak-linux-x86_64.tar.gz",
            "DBreak-windows-x64.zip",
            "SHA256SUMS",
        ] {
            assert!(wf.contains(name), "release.yml lacks {name}");
            assert!(site.contains(name), "site/src/data.ts lacks {name}");
        }
        // The installer script writes the name the workflow looks for.
        let iss = std::fs::read_to_string(root().join("packaging/windows/dbreak.iss"))
            .expect("dbreak.iss");
        assert!(iss.contains("OutputBaseFilename=DBreak-windows-x64-setup"));
        assert!(wf.contains("DBreak-windows-x64-setup.exe"));
    }
}
