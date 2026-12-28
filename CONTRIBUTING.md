# Contributing

DBreak is built in public for the breakfastz channel. Issues and pull
requests are welcome; please read `ARCHITECTURE.md` first.

## Your first pull request

* Look for issues labelled
  [`good first issue`](https://github.com/dolphinep/dbreak/labels/good%20first%20issue):
  each names the files to touch, the test to run and the docs to update.
  Say in the issue that you are taking it, so two people do not.
* The easiest places to start need no database and no UI:
  `crates/dbreak-core` (SQL split / format / lint / suggestions / export) and
  `crates/dbreak-erd` (ERD, DBML, migration import). `cargo test -p dbreak-erd`
  runs in seconds without `demo/up.sh`. Themes (`assets/themes/`) are data,
  not Rust. `docs/EXTENDING.md` lists every place DBreak is meant to grow
  (themes, snippets, migration layouts, exports, importers, agent CLIs,
  engines) with the files and tests for each.
* Harder to start with: `crates/dbreak/src/app/` (big state, demo modes,
  keymap rules), the driver worker and reconnects, and secrets.
* Using an AI coding agent? Point it at `CLAUDE.md` first: it holds the rules
  this repo is built with (clean-room code, no secrets, one build at a time,
  demo-mode screenshots).
* Ideas and questions go to
  [Discussions](https://github.com/dolphinep/dbreak/discussions); please be
  kind ([code of conduct](CODE_OF_CONDUCT.md)).

## Reporting a bug

Open an issue with what you did, what you expected and what happened. Then
click the logo (**About DBreak**) → **Copy diagnostics** and paste the text:
version and commit, OS, display, a few settings, and how many data sources
of each engine. It never contains a host, user, database, file path or SQL.
Tick *add the last 50 log lines* when the problem left a warning; names
and hosts in those lines are replaced by `<hidden>`, but read them before
you post. The full logs are in `~/.config/dbreak/logs/` (**Open logs
folder**; `dbreak.log` is this run, `dbreak.1.log` the one before).

## Toolchain

`rust-toolchain.toml` pins the toolchain (rustup picks it up). The minimum
supported Rust is `rust-version` in `Cargo.toml`. On Linux eframe needs
`libxkbcommon-dev libgl1-mesa-dev libssl-dev libdbus-1-dev` (see
`.github/workflows/ci.yml`).

## Quality gate

Before every commit, one command after the other:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

or `cargo xtask check`, which runs these, then `cargo xtask crate-graph`
(the layering rules of `ARCHITECTURE.md`) and `cargo deny check` (skipped
with a note when cargo-deny is not installed; CI always runs it).

**One build at a time.** Never run two cargo commands (or the app and a
build) in parallel; on a laptop it can freeze the machine.

## Demo databases

```sh
demo/up.sh      # PostgreSQL 16 in Docker on 127.0.0.1:55439 + seeds
demo/mysql.sh   # MySQL 8 on 127.0.0.1:33069
demo/sqlite.sh  # demo/shop.sqlite (git-ignored)
PGHOST=127.0.0.1 PGPORT=55439 PGUSER=breakfast PGPASSWORD=breakfast PGDATABASE=breakfast cargo run --release
```

The `breakfast` / `breakfast` credentials are for the local containers only.
Live tests: `cargo xtask live` starts the demo databases when needed and runs
one engine at a time (`--engine pg|mysql|sqlite|duckdb`).

## Developer switches

Environment switches: `DBREAK_AUTORUN=1` runs the console once after connecting,
`DBREAK_EDITOR="select …"` presets the console text,
`DBREAK_SCREENSHOT=path.png` saves a frame once results arrive and quits,
`DBREAK_THEME=<id>` (any preset or user theme id; `light` / `dark` still work) overrides the saved theme,
`DBREAK_DEMO=stage|submit|table:<name>|ddl:<name>|complete|history|plan|chain|palette` scripts grid
edits / an explorer-opened table / a DDL tab / the completion popup / a second console with the history panel and a parameter prompt / an explain-analyze plan / a failing chain with results in editor / the command palette (used for the screenshots in `docs/` and smoke tests).
V2 adds `sort|newrow|transpose|record|viewer|viewer-image|filter|export|fk` (the `v2-*.png` shots; `fk` tries a delete that a foreign key refuses, and is rolled back),
and `DBREAK_EXPORT_DIR=dir` changes the Downloads folder of the Export window's one-click button.
V3 adds `sources` (a dev and a prod copy of the env source), `readonly` (an UPDATE refused on prod), `readonly-allow` (the same, then writes allowed and the statement rerun) and `editor` (the connection editor after Test connection) — the `v3-*.png` shots.
V4 adds `erd` (the `shop` schema with `shop.orders` selected), `erd-light`, `erd-focus` (orders + 1 hop), `graph` and `erd-export` (writes `$DBREAK_ERD_OUT`, default `docs/screenshots/v4-erd.svg`, plus a PNG when `DBREAK_ERD_PNG=path` is set, then quits) — the `v4-*` shots; they need `demo/seed-erd.sql`, which `demo/up.sh` loads.
X6b adds `source-new` (the New data source window with the password choice) and `password-prompt` (the prompt over the env source); nothing is saved. `DBREAK_UI_FONT=inter|plex-sans|source-sans` overrides the UI font and `DBREAK_WINDOW=1180x820` the first window size for one run; `DBREAK_NO_KEYCHAIN=1` keeps passwords in memory in the app as well as in `--mcp`.
Demo and screenshot runs never read or write the saved workspace and never touch the keychain (passwords stay in memory);
`DBREAK_KEEP_STATE=1` makes them persist anyway (use it with a throwaway `HOME`).
`DBREAK_KNOWN_HOSTS=file` checks SSH host keys against another known_hosts file.
V5 adds `sqlite`, `mysql` and `engines`; V6 adds `assistant`, `ai-error`, `settings-ai` and `terminal` (the `v6-*.png` shots; the assistant answers from canned replies, no network, no key).
W1a adds `highlight`, `confirm` (nothing is run), `about`, and `export` now opens the Export window (the `w1-*.png` shots).
W1b adds `layout` (three tables beside the console, a result in the bottom pane, a linter finding), `transpose` is the whole-page grid and `record` the Record view, and `erd` draws the prod copy of a dev + prod pair; `DBREAK_RESULTS=inline|bottom` overrides the results placement.
W2a adds `terminal` (an in-app tab for a prod copy of the env source: `psql` connects from the environment, then `\dt`; it needs `psql` on PATH or Homebrew's `libpq`) and `terminal-colors` (the colour test) — the `w2-*.png` shots; both run `/bin/sh` with a plain prompt in a folder under the temp dir, never your shell's rc files. The V6 popup shot `v6-terminal.png` is kept as it was.
W2b adds `menus` (a table's right-click menu held open → `w2-menu-table.png`), `menus:source` (→ `w2-menu-source.png`), `menus:schema`, `menus:column` and `menus:rename` (Rename public.menu → menus stops at the confirmation dialog; nothing runs); `DBREAK_TITLEBAR=native|custom` picks the title bar for one run (`w2-titlebar.png` = `DBREAK_AUTORUN=1`, no demo).
W2c adds `import` (the Import window on `demo/import-sample.csv`, new table `public.import_sample`; nothing is imported → `w2-import.png`), `find` (usages of `menu.price` in the Find tab → `w2-find.png`), `goto` (palette with `price` → `w2-goto.png`) and `goto-col` (`shop.reviews.body` opened from Go to → `w2-goto-col.png`); `find` / `goto` want `demo/seed-w2c.sql` (loaded by `demo/up.sh`).
X2 adds `settings`, `theme-editor` (nothing saved), `welcome` (ignores `PG*`: a first run with no source) and `cheat-sheet`; `DBREAK_THEME=<id>` picks any theme id for one run (`v1-shell-light`, `x2-catppuccin`, `x2-dracula` are `DBREAK_AUTORUN=1` with `dbreak-light`, `catppuccin-mocha`, `dracula`).
X1 adds `suggest-join`, `suggest-where`, `filter-row`, `filter-values`, `aggregate` and `paste-rows` (the `x1-*.png` shots; `paste-rows` only stages rows, nothing is submitted).
The pre-rename `DATAFASTZ_*` names are still read when the `DBREAK_*` one is unset (deprecated; a line in Output says so).

The SSH tunnel has a live test that is ignored by default:
`DBREAK_TEST_SSH=user@host:port DBREAK_TEST_SSH_KEY=path PG…=… cargo test ssh_tunnel_live -- --ignored`.
X8 adds `source-command` (the connection editor with a password command, the RDS IAM example → `x8-source-command.png`), `import-preview` (Import from… on the DBeaver test fixture, never your own files → `x8-import-preview.png`) and `settings-security` (Settings → Security on a forced master-password file under `target/`, with the create-master-password dialog; nothing is written → `x8-settings-security.png`); `x8-limit-label.png` is the `fetch-more` demo (an explorer table, so the "LIMIT n added by DBreak" label shows).

Later phases (X9 to X18) add more modes: `cargo xtask shots` prints every one
with what it needs, and is checked against the code by a test.

Bench switches (`BENCHMARKS.md`; they print `dbreak bench: …` on stderr and never write files):
`DBREAK_EXIT_AFTER_FIRST_FRAME=1` quits after the first frame (launch time),
`DBREAK_BENCH_TABLE=schema.table` opens a table once the schema is loaded, `DBREAK_BENCH_PAGE=n` sets the page size,
`DBREAK_BENCH_FETCH=n` presses Fetch more until `n` rows are loaded and then idles (read the RSS, kill the PID),
`DBREAK_BENCH_FRAMES=n` reports the CPU time of `n` frames with the AccessKit tree off and then on, and quits
(after `DBREAK_BENCH_FETCH` rows when both are set).
X9 (2): `DBREAK_BENCH_ORDER=column` sorts the bench table (by the primary key → keyset paging),
`DBREAK_BENCH_FIND=text` opens Find in the result before the frames are sampled,
`DBREAK_BENCH_STARTUP=1` prints the time of each startup step.
`cargo xtask bench [--quick] [--debug] [--bin path]` runs them all and prints the `BENCHMARKS.md` table.

## Adding a demo or screenshot

1. Add a mode to `DBreakApp::run_demo` (`crates/dbreak/src/app/demo/mod.rs` or
   the area's own file) that scripts the scene without side effects on the
   saved workspace, keychain or network.
2. Teach `maybe_screenshot` when the scene has settled.
3. Add the mode and its shot name to the table in `xtask/src/main.rs` and
   `CLAUDE.md`.
4. Shoot it: `DBREAK_DEMO=<mode> DBREAK_SCREENSHOT=docs/screenshots/<shot>.png cargo run --release`
   (or `cargo xtask shots --run <mode>`). Never hand-crop a screenshot.

## Website

`site/` is the landing page (dbreak.breakfastz.dev): one static Astro page,
its own `package.json`, never part of the Rust build (its CI is
`.github/workflows/site.yml`).
`cd site && npm install && npm run dev`; `npm run build` also checks that the
page loads nothing from other sites, stays under 300 KB and keeps the
JetBrains disclaimer word for word. Every feature on the page must point at a
shipped line in the README or `docs/`. Screenshots come from
`docs/screenshots/` (demo modes), never new hand-made ones.

## Code style

* Pure logic in its own module with unit tests; `app/` only wires it up.
* Comments, identifiers and test names in English.
* No `unwrap()` outside tests and checked spots; log best-effort failures
  with `logging::LogErr` instead of `let _ =`.
* New shortcuts are a `Cmd` in `keymap.rs`.
* Independent code: never look at, copy or describe decompiled JetBrains
  code; work from behaviour and public docs only; no JetBrains icons, names
  or marks.

## Commits

Short imperative subject with the phase tag when there is one
(`W4b: chart view`, `X0: …`), a body that says why. Commit and push small
steps; never force-push `main`. Do not commit secrets, `.env` files or home
paths.
