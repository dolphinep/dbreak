# DataFastz — notes for AI agents working in this repo

A database IDE in Rust (eframe/egui 0.38), built for the breakfastz channel as a
clean-room study of how DataGrip behaves. Read `README.md` (status per release)
and `docs/PLAN.md` (v2 roadmap) before changing anything.

## Rules
- **Clean-room.** Never open, copy, quote or commit decompiled JetBrains code; use
  behaviour, names and numbers only. No JetBrains icons, names or marks in the UI.
  Never touch licensing or activation of any product.
- **Identity.** Commit as `dolphinep <42509012+dolphinep@users.noreply.github.com>`
  (`git -c user.name=dolphinep -c user.email=…`). Never a real name or e-mail.
  The remote is private (`dolphinep/datafastz`); push only when the owner asks.
- **Secrets.** Never commit passwords, tokens, keys, `.env`, home paths
  (`/Users/...`). The demo DB creds (`breakfast`/`breakfast` on 127.0.0.1:55439)
  are local Docker only.
- **One build at a time.** Never run `cargo build`/`cargo test`/the app in
  parallel (it froze the owner's machine).
- **Quality gate** before every commit: `cargo fmt`, `cargo clippy -- -D warnings`,
  `cargo test`. Public code: English comments and test names.
- **Reply to the owner in Thai**; code, comments and commit messages in English.

## Running
```sh
demo/up.sh                                  # demo Postgres in Docker + seed
PGHOST=127.0.0.1 PGPORT=55439 PGUSER=breakfast PGPASSWORD=breakfast PGDATABASE=breakfast cargo run --release
```
Dev switches (`README.md` → Run): `DATAFASTZ_AUTORUN=1`, `DATAFASTZ_EDITOR="…"`,
`DATAFASTZ_SCREENSHOT=path.png`, `DATAFASTZ_DEMO=stage|submit|table:<t>|ddl:<t>|complete|history|plan|chain`.
Screenshots for README/docs come from these demo modes, never hand-cropped.

Headless (VPS, no display): `sudo apt install xvfb mesa-utils libgl1-mesa-dri` then
`xvfb-run -a -s "-screen 0 2560x1640x24" env LIBGL_ALWAYS_SOFTWARE=1 ./target/release/datafastz`.
eframe needs a GL context; without Xvfb it exits at start.

## Layout
`src/main.rs` (window, icon) · `src/app.rs` (all UI: consoles, result tabs, grid, explorer,
history, plan view, demo driver) · `src/db.rs` (tokio-postgres worker, requests/responses,
introspection, paging, submit) · `src/sql.rs` (split, select-to-run, identifiers, `:name`
parameters) · `src/complete.rs` · `src/ddl.rs` · `src/export.rs` · `src/plan.rs` ·
`assets/fonts/` (IBM Plex Sans Thai Looped, OFL) · `docs/` (logo, screenshots, plan) ·
`demo/` (seed + up script).
