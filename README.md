<img src="docs/logo.svg" alt="DBreak" width="96" align="right">

# DBreak

**An open-source database IDE with an MCP server you can trust with real databases.**
Agents read what you allow and only propose changes. You click Apply
([MCP](docs/MCP.md), [safety](docs/SAFETY.md)). No telemetry ([SECURITY.md](SECURITY.md)).

A database IDE written in Rust (eframe / egui), built as a learning project
for the breakfastz channel: an independent reimplementation of how DataGrip
behaves. In the first episode (R0) we decompiled DataGrip's database plugin
on our own machine to study *how it behaves* — that study is part of the
video. None of that decompiled code, its names or its text went into this
repository: every line here is new Rust, written from what we observed, from
using the product and from its public documentation. We rebuilt the parts we
like one release at a time.

> DBreak is not affiliated with or endorsed by JetBrains. DataGrip is a
> trademark of JetBrains s.r.o. No JetBrains code, assets or text are included.

![DBreak: the shell with three tables beside the console, a result in the bottom pane and a linter finding](docs/screenshots/w1-layout.png)

## What it does

- **MCP you can trust with prod.** `dbreak --mcp` (stdio) or loopback HTTP
  gives Claude Code, Cursor or Codex read-only tools. Per source you decide
  what agents see, what data they get and what they may propose; prod starts
  at schema only + read. Writes are only ever proposals you Apply by hand.
  Every call goes to an audit log (no row values), and each HTTP client gets
  its own token and scope ([MCP](docs/MCP.md)).
- **Your SQL is sent as written.** No hidden `LIMIT`; prod guard, read-only
  sources, a linter for `DELETE` without `WHERE`, and a preview of every
  commit ([safety](docs/SAFETY.md)).
- **PostgreSQL, MySQL / MariaDB, SQLite, DuckDB** (CSV / Parquet / JSON as
  tables), SSH tunnels through your own `ssh`, passwords in the OS keychain
  or a password command, import from DataGrip / DBeaver / TablePlus.
- **A console that knows your schema:** joins from foreign keys, real column
  values, snippets, formatter, multi-caret, Explain as a graph with plan compare.
- **A data grid for real edits:** staged changes in one transaction, filter
  row, foreign-key jumps, JSON tree, charts, import / export, test-data generator.
- **ERD as code:** a DBML pane live beside the diagram, Design mode with DDL
  per dialect, schema compare, a timeline of your migration folder.
- **An assistant on your terms:** Claude, Ollama, any OpenAI-compatible
  server, or your own Claude Code / Codex / Copilot CLI login. It reads, it
  never writes.
- **Fast and native:** Rust + egui, the first frame in about 0.2 s ([benchmarks](BENCHMARKS.md)), 11 themes,
  your own themes hot-reloaded, no telemetry.

![Agent permissions: what the agent can see per source, a refused DELETE on prod in the audit log, and per-client tokens](docs/screenshots/x17-mcp.gif)

Everything, area by area, with screenshots: **[docs/FEATURES.md](docs/FEATURES.md)**.

## Install

Download from [Releases](https://github.com/dolphinep/dbreak/releases/latest)
or [dbreak.breakfastz.dev](https://dbreak.breakfastz.dev):

| | File |
|---|---|
| macOS 11+ (Apple Silicon and Intel) | `DBreak-macos-universal.dmg` |
| Linux x86_64 | `DBreak-linux-x86_64.AppImage` or `.tar.gz` |
| Windows x64 (experimental) | `DBreak-windows-x64.zip` |

Every release build includes DuckDB, so CSV, Parquet and JSON files open
straight away. Check a download with `shasum -a 256 -c SHA256SUMS
--ignore-missing` (Linux: `sha256sum`). **About DBreak** (click the logo)
shows the version and commit.

**Update:** About → **Check for updates…** (on macOS also the menu bar:
**DBreak → Check for Updates…**, or the command palette). On
macOS it downloads the new release, checks it against `SHA256SUMS`,
replaces `DBreak.app` and restarts; `dbreak --update` does the same from a
terminal. DBreak never checks on its own. From source:
`cargo xtask install` builds and puts `DBreak.app` in `/Applications`.

### First launch on macOS

Releases are not signed by Apple yet, so macOS blocks the first launch:

1. Open the `.dmg` and drag DBreak to Applications.
2. Open DBreak once. macOS says it cannot verify it. Click **Done**.
3. System Settings → Privacy & Security → "DBreak was blocked" → **Open Anyway** → confirm.
   (macOS 14 and older: right-click DBreak in Applications → **Open** → **Open**.)

Or in Terminal: `xattr -dr com.apple.quarantine /Applications/DBreak.app`.
Linux: `chmod +x` the AppImage. Windows: SmartScreen → **More info → Run anyway**.

### Build from source

With a recent stable Rust (see `rust-toolchain.toml`):

```sh
git clone https://github.com/dolphinep/dbreak
cd dbreak
cargo build --release      # binary: target/release/dbreak
```

`cargo xtask dist` builds a smaller, stripped binary into `target/dist/`
(on macOS also an ad-hoc signed `DBreak.app`, a `.zip` and a `.dmg`;
`--universal` joins arm64 and x86_64, `--duckdb` adds DuckDB; a Homebrew
cask template waits in `packaging/homebrew/`, not published yet). Pushing a
`v*` tag runs `.github/workflows/release.yml`, which builds all three
platforms and opens a draft release.
Engines and the SSH tunnel are cargo features of `dbreak-driver` (PostgreSQL,
MySQL, SQLite and ssh on by default; DuckDB is opt-in with `--features duckdb`
because its bundled C++ doubles the binary and adds ~2 min to a cold build), and `cargo build -p dbreak --no-default-features` leaves out the
demo / screenshot mode (`cargo xtask dist` and the release workflow always build that way, so
`DBREAK_DEMO` does nothing in a shipped binary).

Linux needs `libxkbcommon-dev libgl1-mesa-dev libssl-dev libdbus-1-dev`.
macOS is the daily driver; Linux builds in CI; Windows builds in CI but the
terminal and some paths are untested there.

## Run

```sh
cargo run --release
```

The first start shows the Welcome tab: connect a database (or paste a
`postgres://` / `mysql://` URL), **Try the sample shop** (a SQLite file of
orders, customers and products written to the workspace's `samples/`
folder; no server, no Docker), import connections from DataGrip, DBeaver or
TablePlus (never their passwords), or open a CSV / Parquet / JSON file. The
usual libpq variables still work: setting `PGHOST` adds an unsaved `env` source
and connects it at start:

```sh
PGHOST=localhost PGPORT=5432 PGUSER=me PGPASSWORD=secret PGDATABASE=mydb cargo run --release
```

`--workspace <name>` (or `-w`) opens a workspace other than `default`; `--mcp` runs the MCP server on stdio instead of the window.

Developer switches (`DBREAK_DEMO`, `DBREAK_SCREENSHOT`, bench switches …) are
listed in `CONTRIBUTING.md`.

Keys: Cmd+? (Cmd+Shift+/) every shortcut · Cmd+, settings · Cmd+Enter run (in a result: Submit) · Cmd+I edit the selection or statement with AI (inline diff) · Cmd+Shift+I assistant: write a query (Cmd+Enter sends; its own Assistant row in the Keymap) · Cmd+K palette · Cmd+B side panel · Cmd+T new console · Cmd+W close result · Cmd+Shift+H history · Cmd+Shift+E explain · Cmd+Shift+O output · Cmd+J collapse / expand the tool window · Ctrl+Space complete · in the explorer: arrows / Enter / Esc, Cmd+R or F5 refresh the selected node, Cmd+Shift+L locate the active tab's table (`docs/KEYMAP.md`).
In an ERD: F fit (the selection, if any) · + / - zoom · Esc clear selection · ctrl+scroll / pinch zoom · shift-click add to selection · two tables selected = join path + Copy JOIN · Cmd+Alt+P present (← / → tables, Esc exits). Design mode: click a line or its `1:N` label to edit it · R new relation · Enter edit the selected line · 1 / 2 / 3 = 1:1 / 1:N / N:M and N = required while it is open · Shift+F flip · Tab / Shift+Tab walk the lines of a table.
In a result: Cmd+F find · Cmd+C copy as TSV · Cmd+V paste cells · Cmd+Shift+V paste as new rows · Cmd+Alt+F filter row · Cmd+A select all · Enter cell viewer · Cmd+N new row · Cmd+Delete delete rows · arrows / Shift+arrows move / extend.

## Status

A personal project, in active development, built in phases (R1–R5, V1–V6,
W1–W4, X0–X18 done; 0.1.0 is the first release). Expect rough edges; saved file formats
are migrated when they change. See `CHANGELOG.md` for what each phase added
and `docs/PLAN.md` for what is next.

## Documentation

- `docs/FEATURES.md` — every feature, with screenshots.
- `CHANGELOG.md` — what changed, phase by phase.
- `docs/EXTENDING.md` — recipes for adding a theme, exporter, engine and more.
- `ARCHITECTURE.md` — code map, data flow, invariants.
- `CONTRIBUTING.md` — toolchain, quality gate, demo databases, screenshots.
- `SECURITY.md` — reporting a vulnerability, threat notes.
- `docs/SECRETS.md` — password modes, password command, connection import, the encrypted file.
- `docs/ENGINES.md` — engine matrix, conformance results, DuckDB notes, SQL Server evaluation.
- `docs/SSH.md` — system ssh vs built-in tunnels, Test connection stages, troubleshooting.
- `docs/CONNECTIONS.md` — what opens a connection, idle close, reconnect rules, settings.
- `docs/SAFETY.md` — your SQL is sent as written; row limits, access modes, commit preview.
- `BENCHMARKS.md` — launch time, memory and big results on one machine.
- `docs/THEMES.md` — theme file format, tokens, VS Code import, preset licences.
- `docs/DBML.md` — ERD as code: supported DBML, mapping to SQL per dialect.
- `docs/MIGRATIONS.md` — migration folders, timeline, export, what is ignored.
- `docs/SNIPPETS.md` — snippet files, placeholders, built-ins, postfix completions.
- `docs/devlog.md` — the build diary behind the videos.

## Fonts

All under the SIL Open Font License 1.1, licence files next to the fonts:

- IBM Plex Sans Regular and SemiBold (`assets/fonts/OFL-IBM-Plex.txt`),
  the default UI font (Settings → Appearance → UI font), unmodified.
- Inter 4.1 Regular and SemiBold (`assets/fonts/OFL-Inter.txt`), UI font
  choice and the fallback for key symbols. Subset with fontTools to drop
  its private-use glyphs (U+E000–F8FF), which would otherwise shadow the
  icon font; no other change.
- Source Sans 3 Regular and Semibold (`assets/fonts/OFL-Source-Sans-3.txt`),
  UI font choice, unmodified.
- IBM Plex Mono Regular and IBM Plex Sans Thai Looped
  (`assets/fonts/OFL-IBM-Plex.txt`), the default editor font and the Thai
  fallback.
- Geist Regular and SemiBold, Geist Mono Regular (`assets/fonts/OFL-Geist.txt`),
  UI and editor font choices, unmodified.
- JetBrains Mono Regular and Medium (`assets/fonts/OFL-JetBrains-Mono.txt`),
  editor font choices. Subset with fontTools to drop its Powerline
  private-use glyphs (U+E0A0–E0B3), which shadowed two icons; no other change.
- Anuphan Regular and SemiBold (`assets/fonts/OFL-Anuphan.txt`), UI font
  choice; as the UI font it also draws Thai everywhere. Unmodified.

Sources and details: `assets/fonts/README.md`.

Icons: Phosphor (regular) via the `egui-phosphor` crate, MIT.

## License

Licensed under either of

- Apache License, Version 2.0 (`LICENSE-APACHE`)
- MIT license (`LICENSE-MIT`)

at your option. Unless you explicitly state otherwise, any contribution
intentionally submitted for inclusion in DBreak shall be dual licensed as
above, without any additional terms or conditions.
