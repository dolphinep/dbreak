# Contributing

DBreak is built in public for the breakfastz channel. Issues and pull
requests are welcome; please read `ARCHITECTURE.md` first.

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

or `cargo xtask check`, which runs the same three in order. `cargo deny
check` runs in CI.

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
Live tests: `DBREAK_TEST_PG=postgres://… DBREAK_TEST_MYSQL=mysql://… cargo test live -- --ignored`.

## Adding a demo or screenshot

1. Add a mode to `DBreakApp::run_demo` (`crates/dbreak/src/app/mod.rs` or
   the area's own file) that scripts the scene without side effects on the
   saved workspace, keychain or network.
2. Teach `maybe_screenshot` when the scene has settled.
3. Add the mode and its shot name to the table in `xtask/src/main.rs` and
   `CLAUDE.md`.
4. Shoot it: `DBREAK_DEMO=<mode> DBREAK_SCREENSHOT=docs/screenshots/<shot>.png cargo run --release`
   (or `cargo xtask shots --run <mode>`). Never hand-crop a screenshot.

## Code style

* Pure logic in its own module with unit tests; `app/` only wires it up.
* Comments, identifiers and test names in English.
* No `unwrap()` outside tests and checked spots; log best-effort failures
  with `logging::LogErr` instead of `let _ =`.
* New shortcuts are a `Cmd` in `keymap.rs`.
* Clean-room: never look at, copy or describe decompiled JetBrains code;
  no JetBrains icons, names or marks.

## Commits

Short imperative subject with the phase tag when there is one
(`W4b: chart view`, `X0: …`), a body that says why. Commit and push small
steps; never force-push `main`. Do not commit secrets, `.env` files or home
paths.
