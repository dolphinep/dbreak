<p align="center">
  <a href="https://dbreak.breakfastz.dev">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/brand/banner-dark.png">
      <img src="docs/brand/banner-light.png" alt="dbreak: the database IDE you can trust your AI agent with. PostgreSQL, MySQL, SQLite, DuckDB. Open source, native Rust, no telemetry." width="100%">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://github.com/dolphinep/dbreak/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/dolphinep/dbreak?style=flat-square&color=d9651f&label=release"></a>
  <a href="https://github.com/dolphinep/dbreak/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/dolphinep/dbreak/ci.yml?branch=main&style=flat-square&label=CI"></a>
  <img alt="macOS, Linux, Windows" src="https://img.shields.io/badge/platform-macOS%20%C2%B7%20Linux%20%C2%B7%20Windows-555?style=flat-square">
  <img alt="Written in Rust" src="https://img.shields.io/badge/rust-egui-555?style=flat-square&logo=rust">
  <a href="#license"><img alt="MIT or Apache-2.0" src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-555?style=flat-square"></a>
</p>

<p align="center">
  <a href="https://github.com/dolphinep/dbreak/releases/latest"><b>Download</b></a> ·
  <a href="https://dbreak.breakfastz.dev">Website</a> ·
  <a href="docs/FEATURES.md">Features</a> ·
  <a href="docs/MCP.md">MCP</a> ·
  <a href="#documentation">Docs</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

---

**DBreak** is an open-source database IDE with an **MCP server you can trust
with real databases**. Claude Code, Cursor or Codex read only what you allow,
and every change they want is a *proposal* you Apply by hand
([MCP](docs/MCP.md), [safety](docs/SAFETY.md)). It is a native Rust app, starts
in about 0.2 s and sends no telemetry ([SECURITY.md](SECURITY.md)).

<p align="center">
  <img src="docs/screenshots/x17-mcp.gif" alt="Agent permissions: what the agent can see per source, a refused DELETE on prod in the audit log, and per-client tokens" width="100%">
</p>

## Why DBreak

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>MCP you can trust with prod</h3>
      Per source you decide what agents see, what data they get and what they
      may propose. Prod starts at schema only + read. Every call lands in an
      audit log (no row values), and each client gets its own token and scope.
      <br><br><img src="docs/screenshots/x9-proposal-preview.png" alt="An agent's proposed change waiting for Apply">
    </td>
    <td width="50%" valign="top">
      <h3>Your SQL is sent as written</h3>
      No hidden <code>LIMIT</code>. Prod guard, read-only sources, a linter for
      <code>DELETE</code> without <code>WHERE</code>, and a preview of every
      commit before it runs.
      <br><br><img src="docs/screenshots/x9-commit-preview.png" alt="Commit preview listing the exact statements">
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>A console that knows your schema</h3>
      Joins from foreign keys, real column values, snippets, a formatter,
      multi-caret editing, and Explain as a graph with plan compare.
      <br><br><img src="docs/screenshots/x1-suggest-join.png" alt="Completion suggesting a join condition from a foreign key">
    </td>
    <td width="50%" valign="top">
      <h3>A data grid for real edits</h3>
      Staged changes in one transaction, a filter row, foreign-key jumps, a
      JSON tree, charts, import / export and a test-data generator.
      <br><br><img src="docs/screenshots/x1-filter-row.png" alt="Data grid with the filter row">
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>ERD as code</h3>
      A DBML pane live beside the diagram, Design mode with DDL per dialect,
      schema compare and a timeline of your migration folder.
      <br><br><img src="docs/screenshots/x4-code.png" alt="ERD with the DBML code pane">
    </td>
    <td width="50%" valign="top">
      <h3>An assistant on your terms</h3>
      Claude, Ollama, any OpenAI-compatible server, or your own Claude Code /
      Codex / Copilot CLI login. It reads, it never writes.
      <br><br><img src="docs/screenshots/x10-assistant-cli.png" alt="Assistant answering through the Claude Code CLI">
    </td>
  </tr>
</table>

**Engines:** PostgreSQL, MySQL / MariaDB, SQLite and DuckDB (CSV, Parquet and
JSON files as tables). SSH tunnels through your own `ssh`, passwords in the OS
keychain or a password command, connections imported from DataGrip, DBeaver or
TablePlus. 11 themes, plus your own, hot-reloaded.

Everything, area by area, with screenshots: **[docs/FEATURES.md](docs/FEATURES.md)**.

## Install

Download from [Releases](https://github.com/dolphinep/dbreak/releases/latest)
or [dbreak.breakfastz.dev](https://dbreak.breakfastz.dev):

| Platform | File |
|---|---|
| macOS 11+ (Apple Silicon and Intel) | `DBreak-macos-universal.dmg` |
| Linux x86_64 | `DBreak-linux-x86_64.AppImage` or `.tar.gz` |
| Windows 10+ x64 (experimental) | `DBreak-windows-x64-setup.exe`, or `DBreak-windows-x64.zip` without installing |

Every release includes DuckDB. Check a download with `shasum -a 256 -c
SHA256SUMS --ignore-missing` (Linux: `sha256sum`).

**Updating:** About → **Check for updates…** (on macOS also **DBreak → Check
for Updates…** in the menu bar). On macOS it downloads the new release,
checks it against `SHA256SUMS`, replaces `DBreak.app` and restarts;
`dbreak --update` does the same from a terminal. DBreak never checks on its own.

<details>
<summary><b>First launch on macOS</b> (the app is not signed by Apple yet)</summary>

1. Open the `.dmg` and drag DBreak to Applications.
2. Open DBreak once. macOS says it cannot verify it. Click **Done**.
3. System Settings → Privacy & Security → "DBreak was blocked" → **Open Anyway** → confirm.
   (macOS 14 and older: right-click DBreak in Applications → **Open** → **Open**.)

Or in Terminal: `xattr -dr com.apple.quarantine /Applications/DBreak.app`.

Linux: `chmod +x` the AppImage. Windows: run the installer; SmartScreen →
**More info → Run anyway**. It installs for your user only (no administrator
needed), and a newer installer updates it in place.
</details>

## Quick start

1. **Open DBreak.** The Welcome tab lets you connect a database (or paste a
   `postgres://` / `mysql://` URL), **Try the sample shop** (a SQLite file, no
   server, no Docker), import connections from DataGrip, DBeaver or TablePlus
   (never their passwords), or open a CSV / Parquet / JSON file.
2. **Connect your agent.** Settings → MCP shows ready-to-paste snippets. For
   Claude Code over stdio:

   ```sh
   claude mcp add dbreak -- /Applications/DBreak.app/Contents/MacOS/dbreak --mcp
   ```

3. **Decide what it may do.** In each data source: **Agents see** (listed, on
   request, hidden), **AI privacy** (schema + samples, schema only, nothing)
   and **Agents may** (read, propose DML, propose DDL). Prod starts at schema
   only + read. Proposals wait in DBreak until you Apply them
   ([docs/MCP.md](docs/MCP.md)).

The usual libpq variables work too: `PGHOST=… PGUSER=… PGDATABASE=… dbreak`
adds an unsaved `env` source and connects it at start. `--workspace <name>`
(`-w`) opens another workspace.

<details>
<summary><b>Keyboard shortcuts</b></summary>

Cmd+? (Cmd+Shift+/) shows every shortcut, and Settings → Keymap rebinds them
([docs/KEYMAP.md](docs/KEYMAP.md)).

| | |
|---|---|
| Cmd+K | command palette |
| Cmd+Enter | run (in a result: Submit) |
| Cmd+I | edit the selection or statement with AI (inline diff) |
| Cmd+Shift+I | Assistant: write a query |
| Cmd+T / Cmd+W | new console / close result |
| Cmd+B / Cmd+J | side panel / tool window |
| Cmd+Shift+E / H / O | explain / history / output |
| Ctrl+Space | complete |
| Cmd+, | settings |

**Explorer:** arrows / Enter / Esc, Cmd+R or F5 refreshes the selected node,
Cmd+Shift+L locates the active tab's table.
**ERD:** F fit · + / - zoom · Esc clear selection · ctrl+scroll / pinch zoom ·
shift-click add to selection · two tables selected = join path + Copy JOIN ·
Cmd+Alt+P present (← / → tables, Esc exits). Design mode: click a line or its
`1:N` label to edit it · R new relation · Enter edit the selected line ·
1 / 2 / 3 = 1:1 / 1:N / N:M and N = required while it is open · Shift+F flip ·
Tab / Shift+Tab walk the lines of a table.
**Result:** Cmd+F find · Cmd+C copy as TSV · Cmd+V paste cells · Cmd+Shift+V
paste as new rows · Cmd+Alt+F filter row · Cmd+A select all · Enter cell viewer ·
Cmd+N new row · Cmd+Delete delete rows · arrows / Shift+arrows move / extend.
</details>

<details>
<summary><b>Build from source</b></summary>

With a recent stable Rust (see `rust-toolchain.toml`):

```sh
git clone https://github.com/dolphinep/dbreak
cd dbreak
cargo run --release           # or: cargo xtask install  (puts DBreak.app in /Applications)
```

- `cargo xtask dist` builds a smaller, stripped binary into `target/dist/`
  (on macOS also an ad-hoc signed `DBreak.app`, a `.zip` and a `.dmg`;
  `--universal` joins arm64 and x86_64, `--duckdb` adds DuckDB).
- Engines and the SSH tunnel are cargo features of `dbreak-driver`
  (PostgreSQL, MySQL, SQLite and ssh on by default). DuckDB is opt-in with
  `--features duckdb`: its bundled C++ doubles the binary and adds ~2 min to a
  cold build.
- `cargo build -p dbreak --no-default-features` leaves out the demo /
  screenshot mode. `cargo xtask dist` and the release workflow always build
  that way, so `DBREAK_DEMO` does nothing in a shipped binary.
- Pushing a `v*` tag runs `.github/workflows/release.yml`, which builds all
  three platforms and opens a draft release. A Homebrew cask template waits in
  `packaging/homebrew/`, not published yet.
- Linux needs `libxkbcommon-dev libgl1-mesa-dev libssl-dev libdbus-1-dev`.
  macOS is the daily driver; Linux builds in CI; Windows builds in CI but the
  terminal and some paths are untested there.

Developer switches (`DBREAK_DEMO`, `DBREAK_SCREENSHOT`, bench switches …) are
listed in [CONTRIBUTING.md](CONTRIBUTING.md).
</details>

## Documentation

| Using DBreak | Connecting | Extending and project |
|---|---|---|
| [Features](docs/FEATURES.md), with screenshots | [MCP server](docs/MCP.md) | [Extending](docs/EXTENDING.md): theme, exporter, engine … |
| [Safety](docs/SAFETY.md): SQL sent as written | [Engines](docs/ENGINES.md) and conformance | [Architecture](ARCHITECTURE.md) |
| [Assistant](docs/ASSISTANT.md) and agent CLIs | [Connections](docs/CONNECTIONS.md): idle close, reconnect | [Contributing](CONTRIBUTING.md) |
| [Keymap](docs/KEYMAP.md) | [SSH](docs/SSH.md) tunnels | [Security](SECURITY.md) |
| [Themes](docs/THEMES.md) and VS Code import | [Secrets](docs/SECRETS.md): passwords, import | [Benchmarks](BENCHMARKS.md) |
| [DBML](docs/DBML.md): ERD as code | | [Changelog](CHANGELOG.md) |
| [Migrations](docs/MIGRATIONS.md) timeline | | [Devlog](docs/devlog.md): the build diary |
| [Snippets](docs/SNIPPETS.md) | | |

## Status

A personal project in active development, built in phases (R1–R5, V1–V6,
W1–W4, X0–X18 done); 0.1.0 was the first release. Expect rough edges; saved
file formats are migrated when they change. See [CHANGELOG.md](CHANGELOG.md)
for what changed and [docs/PLAN.md](docs/PLAN.md) for what is next. Bugs and
ideas: [open an issue](https://github.com/dolphinep/dbreak/issues).

### Background

DBreak was built as a learning project for the breakfastz channel: an
independent reimplementation of how DataGrip behaves. In the first episode
(R0) we decompiled DataGrip's database plugin on our own machine to study *how
it behaves*, and that study is part of the video. None of that decompiled
code, its names or its text went into this repository: every line here is new
Rust, written from what we observed, from using the product and from its
public documentation. We rebuilt the parts we like one release at a time.

> DBreak is not affiliated with or endorsed by JetBrains. DataGrip is a
> trademark of JetBrains s.r.o. No JetBrains code, assets or text are included.

## License

Licensed under either of

- Apache License, Version 2.0 (`LICENSE-APACHE`)
- MIT license (`LICENSE-MIT`)

at your option. Unless you explicitly state otherwise, any contribution
intentionally submitted for inclusion in DBreak shall be dual licensed as
above, without any additional terms or conditions.

<details>
<summary><b>Fonts and icons</b></summary>

All fonts are under the SIL Open Font License 1.1, with licence files next to
the fonts:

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

Sources and details: `assets/fonts/README.md`. Icons: Phosphor (regular) via
the `egui-phosphor` crate, MIT. The banner is `docs/brand/banner.html`,
rendered by `docs/brand/render.sh`.
</details>
