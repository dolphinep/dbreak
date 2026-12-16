# Whole-project review (7 Dec 2026, after X11)

A two-axis review of the whole tree at `51bf55b`, following the
`code-review` method from aihero.dev: one reviewer checked **Standards**
(the repo's own rules in `CLAUDE.md`, `CONTRIBUTING.md`, `ARCHITECTURE.md`,
`SECURITY.md`, plus Fowler's smell baseline as judgement calls), a separate
reviewer checked **Spec** (`planning/dbreak-v4.md` and its `features` /
`uxui` / `erd` / `code-structure` files in the channel repo, `docs/PLAN.md`,
and every promise made in `README.md` and `docs/*.md`). Neither saw the
other's reasoning. The two lists are kept apart on purpose: a change can
pass one axis and fail the other, so nothing is reranked across them.
Anything rustfmt, clippy, cargo-deny or `cargo xtask crate-graph` already
enforces is left out. The citations below were checked by hand before this
file was written; line numbers point at `51bf55b`.

Status column: **open** until a fix commit is listed. **8 Dec 2026: all 35 rows closed** in five
fix phases (see `CHANGELOG.md` → "Review fixes (8 Dec 2026)"); the owner asked for everything to be fixed before going public.

## Standards

### Hard violations (a documented rule is broken)

| # | Finding | Where | Rule | Status |
|---|---|---|---|---|
| S1 | `--mcp` reads the keychain for every Save-mode source at startup, before any connect | `crates/dbreak-mcp/src/mcp/mod.rs:112-121` | ARCHITECTURE.md invariants "No store is read at start"; SECURITY.md; docs/SECRETS.md:30 | fixed a02b5f4 |
| S2 | Library crates return `Result<_, String>` instead of `thiserror` types: driver `test_connection` (`driver/mod.rs:219`, `postgres.rs:431`, `mysql.rs:960`, `sqlite.rs:876`, `duckdb.rs:906`), `driver/mod.rs:493` turns `DriverError` into a String; `dbreak-mcp` has no error type (`tools.rs:252,486,492,557,565`, `proposals.rs:308-351`, `server.rs:270,296`, `mod.rs:97`); `dbreak-erd` (`design.rs:612,969,1232`, `structure.rs:97,135`, `png.rs:6`, `sqlimport/layouts.rs:322,629`); also `ai/mod.rs:186`, `core/export.rs:416,552`, `find.rs:26`, `view.rs:529`, `ui/keymap.rs:944`, `theme/vscode.rs:267`, `config/semantics.rs:65,74`, `workspace.rs:787` | CLAUDE.md workspace layers | fixed b6e3940 (left as String on purpose: test-connection stage report lines, `sqlimport/apply.rs` `Outcome::Failed` report text, binary UI state) |
| S3 | X11 `fit::row` signature carries text: `c.source.as_str()` (`views/console.rs:180`); `views/assistant.rs:856` uses `Id::unique(model.as_str())` and bare `3, 24.0` instead of a `LEVELS` constant | CLAUDE.md X11 "`sig` = a few values, not text" | fixed 358059a |
| S4 | Toolbar rows still collapsed by hand outside `fit::row`: `views/erd.rs:1242-1247` (`TOOLBAR_WIDE` 1180 at `:1496`), `structure.rs:138`, `table.rs:493` (`find_bar`), `results.rs:352`, `migrations.rs:296` (`timeline_bar`) | CLAUDE.md X11 | fixed 358059a (+ demo `narrow-erd`) |
| S5 | Literal shortcut chord for Send: `consume_key(COMMAND, Enter) \|\| consume_key(CTRL, Enter)` (`views/assistant.rs:986-990`) | CLAUDE.md W4a "never a `consume_key` chord for a command: add a `Cmd`"; ARCHITECTURE.md | fixed 1d3b57f |
| S6 | Hard-coded colours: `Color32::WHITE` on `p.danger` (`dbreak-ui/src/ui/dialog.rs:136`, no `on_danger` role); five swatch literals (`views/sources.rs:1585-1589`); `[0x88; 3]` fallback grey (`confirm.rs:319`, `commit_preview.rs:204`) | CLAUDE.md X2 "never hard-code a colour" | fixed 1d3b57f |
| S7 | `let _ =` drops errors silently: a failed proposal-file write (`views/proposals.rs:503`), a partial export left behind (`driver/mod.rs:1020,1027`), `secrets/file.rs:389`, `dbreak-term/src/pty.rs:249-250`, `ai/claude.rs:179` | CONTRIBUTING.md code style (`LogErr`) | fixed 1d3b57f |
| S8 | Threads started outside `logging::spawn`, with `.expect("spawn ai thread")` (`ai/mod.rs:372-398`, `ai/agent.rs:303-347`); `views/proposals.rs:179-195` re-implements it inline | CLAUDE.md "use `logging::spawn`" | fixed bde3a4a |
| S9 | `eprintln!` in a library crate (`dbreak-mcp/src/mcp/mod.rs:133,136,149`) | CLAUDE.md "logging is `tracing`" | fixed a02b5f4 |

### Smells (judgement calls, worst first)

| # | Possible smell | Where | Fix | Status |
|---|---|---|---|---|
| S10 | Duplicated Code: 8 private `clip` functions that cut through Thai combining marks although `core::celledit::clip_chars` (`celledit.rs:346`) is Thai-safe; `with_commas` twice (`app/mod.rs:1260`, `datanav.rs:242`) | `agent_cli/mod.rs:252`, `ai/context.rs:158`, `mcp/server.rs:47`, `tools.rs:314`, `mcp/proposals.rs:165`, `sqlimport/apply.rs:1200`, `design_code.rs:482`, `assistant.rs:107` | one `clip_chars` in core | fixed 0afc044 |
| S11 | Duplicated Code: environment sources (PGHOST / SQLITE / MYSQL) parsed twice | `mcp/mod.rs:27-80`, `app/mod.rs:507-580` | `dbreak-config::workspace::env_sources()` | fixed 55f1d3d |
| S12 | Shotgun Surgery: `settings.json` schema in two places | `app/shell.rs:118-136`, `mcp/mod.rs:87-92` (raw JSON, own default) | move `Settings` into `dbreak-config` | fixed 55f1d3d |
| S13 | Primitive Obsession / Repeated Switches: catalog codes as strings (`ConstraintInfo.kind` `"p"`/`"f"`… in 17 places over 9 files, already drifted: `erd.rs:1670` handles `"x"`, `sources.rs:2661` does not; `RoutineInfo.kind` `"TRIGGER" \| "SEQUENCE"` in `shell.rs:2156`, `find_panel.rs:211,426,452`) | `core/model.rs:210` | enums in the core model | fixed 5dbf0b7 |
| S14 | Shotgun Surgery: command palette labels written twice (`keymap.rs:204,218` vs `shell.rs:1784,1790`); one command touches `Cmd`, `DEFS`, `Action`, `palette_entries` (482 lines at `shell.rs:1769`) and `run_action` | | build the palette from `DEFS` | fixed c83bf7d |
| S15 | Repeated Switches: nine `match CliKind` blocks (`agent_cli/mod.rs:67-131,411-427,685-692`); MCP config JSON copied in `claude_code.rs:34`, `copilot.rs:28`, `gemini.rs:41` | | one `CliSpec` table | fixed 55ba339 |
| S16 | Duplicated Code: AI job thread skeleton (`ai/mod.rs:364-399`, `ai/agent.rs:292-348`) | | one helper | fixed bde3a4a |
| S17 | Duplicated Code: source header row ignores `src_index` / `src_color` (`confirm.rs:311-337`, `commit_preview.rs:201-221`) | | reuse `sources.rs:381`, `:113` | fixed e5aa281 |
| S18 | Duplicated Code: `expand_home` four times (`ssh_system.rs:128`, `tunnel.rs:77`, `sqlite.rs:170`, `duckdb.rs:37`) | | one in `dbreak-config` | fixed 9400d6d |
| S19 | Data Clumps: 12 `#[expect(too_many_arguments, reason = "…(X7)")]` although X7 is done (`ui/canvas.rs:797,854,1227`, `grid.rs:1669,1798`) | | context structs | fixed 4e79aec |
| S20 | Speculative Generality: unused params hidden with `let _ = x;` (`design.rs:2661,2783`, `mysql.rs:216`, `compare.rs:970`, `dbml/map.rs:864`, `sql.rs:209`); `agent_cli::parse_all` public but test-only (`mod.rs:695`); `fixture()` built into the release library for one demo (`mod.rs:685`) | | delete / `#[cfg(test)]` / `#[cfg(feature = "demo")]` | fixed 0d65310 |
| S21 | Divergent Change: `result_view` 1,130 lines (`results.rs:179`), `sources.rs:1488` 722 lines, `console.rs:149` 594 lines, `DBreakApp` ~127 fields | | split by reason to change | fixed 986c06e — `views/results/` (`mod.rs` entry + glue, `bar.rs` toolbar, `body.rs` per view mode, `paging.rs`, `actions.rs`), `views/sources/` (`editor.rs` window + general / network / database / file / access / privacy / footer, `password.rs`, `ssh.rs`, `test.rs`), `console_view` → toolbar / editor keys / editor height / editor area / after editor / panels / completion methods, `DBreakApp` 37 fields → `history`, `values`, `erd`, `term`, `dialogs` (`state/groups.rs`); not grouped (diff size): demo / screenshot, assistant + AI + proposals, the settings mirrors and the flat shell fields |
| S22 | Message Chains in Design demos: `new_design(..)` then `v.design.as_mut().expect("design")` 8 times (`design.rs:1481…1626`); repeated `tables.iter().find(\|t\| t.name == n)` (`design.rs:1483,3193`, `datagen_win.rs:180`) | | return `&mut DesignState`; `Design::table_named` | fixed 4e79aec |
| S23 | Smaller: `test_connection` returns `(String, u128, u128)`; `views/editor.rs` vs `editors.rs`; `csrc` (74 calls); `McpEndpoint` derives `Debug` with its `bearer` field (`agent_cli/mod.rs:133-137`) while `ConnectionInfo` redacts (`driver/mod.rs:397`) | | | fixed (bearer a02b5f4; `ConnTest` + `csrc` → `console_source` 920bb3f; `editors.rs` → `cell_editors.rs` ae5c009 + 044d93e) |

Standards totals: 9 hard, 14 smells. Worst: S1.

## Spec

### Missing or partial

| # | Finding | Spec line | Code | Status |
|---|---|---|---|---|
| P1 | One tokio runtime (X7): only the driver shares one; AI (`ai/mod.rs:380`, `agent.rs:311,424`, `ollama.rs:146`) and MCP (`server.rs:271`, and a 2-worker runtime per agent-CLI question at `server.rs:334-341`) build their own; `ARCHITECTURE.md:22,27` still claims one | `dbreak-v4.md:38` "runtime tokio เดียว"; `code-structure.md:378` | | fixed bde3a4a |
| P2 | PlantUML export (X6) listed as done, not implemented (`PLAN.md:126` admits it) | `dbreak-v4.md:36` | only `devlog.md:250` | fixed 1816424 (`erd/plantuml.rs`, Export → PlantUML…) |
| P3 | VS Code theme `include` not resolved; no separate syntax theme (`THEMES.md:141` says so) | `uxui.md` §3.6 | `theme/vscode.rs:2` | fixed 8da6ab5 (`include` followed one level inside the file's folder; no separate syntax theme by design, THEMES.md says so) |
| P4 | Stale docs: `README.md:176` "v4 = X0–X8 done"; repo `CLAUDE.md` and `PLAN.md:132` say DuckDB is default in the app while `crates/dbreak/Cargo.toml:12,19` make it opt-in; `README.md:24` lists Open data file without the `--features duckdb` note; README does not mention the X10 agent-CLI providers | | | fixed c1c8fa0 |

### Not asked for (scope creep)

| # | Finding | Status |
|---|---|---|
| C1 | X11 has no row in `dbreak-v4.md` (owner asked for it in chat on 7 Dec; recorded only in `PLAN.md:137`) | fixed (channel repo `e77e54e`, row added 7 Dec evening) |
| C2 | `skip_commit_preview` lets a `full` non-prod source skip the commit preview (`workspace.rs:187`, `commands.rs:539-545`) while `dbreak-v4.md:40` says the preview shows every time; `SAFETY.md:122` discloses it | fixed c1c8fa0 (decision: keep, prod never skips) |
| C3 | `SHELL`, `LOGNAME`, `XDG_*` passed to agent CLIs (`process.rs:30-39`) but `ASSISTANT.md:57-59` lists neither `SHELL` nor `LOGNAME` | fixed a02b5f4 |

### Implemented, but wrong against the spec or a doc

| # | Finding | Doc line | Code | Status |
|---|---|---|---|---|
| W1 | **Codex and Copilot are not isolated to DBreak's server.** Claude Code (`--strict-mcp-config`) and Gemini keep the promise; Codex only adds `-c mcp_servers.dbreak.*` while `CODEX_HOME` is passed through (`process.rs:42`), so the user's own servers in Codex `config.toml` still load with `approval_policy="never"`; Copilot's `--additional-mcp-config` adds to the user's config and only `shell` / `write` are denied (`copilot.rs:44-65`). Rows from `run_query` can flow to third-party MCP servers | `ASSISTANT.md:89-90` "its own MCP servers and built-in tools are off" | `codex.rs:44-84`, `copilot.rs:44-65` | fixed a02b5f4 |
| W2 | "sample rows go only when *share sample rows* is on" is not true: the switch gates only the chat context (`assistant.rs:246`); with the agent loop on (default) and privacy `schema_and_samples` (default for non-prod), `run_query` rows reach the model, and through X10 the CLI vendor | `SECURITY.md:20-21`; `ASSISTANT.md:141,196` | `ai/mod.rs:97` | fixed a02b5f4 |
| W3 | Default password mode: new sources start as `ask` (`workspace.rs:206`); keychain is only the value for a missing field | `SECRETS.md:16` "Save (keychain, default)" | | fixed a02b5f4 |
| W4 | `read_file(App::DBeaver, path)` reads any file the picker hands it; only the default paths avoid `credentials-config.json` | `SECRETS.md:135-136` "never opens it" | `connimport/mod.rs:246-268` | fixed a02b5f4 |
| W5 | README wording "reading its shipped bytecode for *behaviour*" sits badly next to the clean-room rule in `CLAUDE.md` | `README.md:6-8` | | fixed c1c8fa0; reverted 16 Dec: README now states the R0 study openly |

Spec totals: 4 missing/partial, 3 unasked, 5 wrong. Worst: W1.

## Checked and holding (Spec)

Agent-CLI child env is cleared plus an allowlist, no token variables set
(`process.rs:26-44,216`, test `process.rs:417-452`); `claude auth status`
reads only `loggedIn` / `authMethod` and hides an e-mail (`detect.rs:122-139`);
Codex login uses the exit code only (`detect.rs:216-220`); per-run MCP
server is loopback with a constant-time bearer check (`server.rs:328,415`);
password command 30 s limit, own process group, minimal env
(`secrets/command.rs:34,190-243`); `secrets.enc` 0600, `create_new`, KDF
limits (`file.rs:164,377,443`); SAFETY.md §3 access table matches
`workspace.rs:357-376`; REVIEW-X9 closures #1, #3, #9, #18, #19, #24 are
real.

## Release readiness (same day)

- `gitleaks git` over all 195 commits: one hit, a false positive (the crate
  name `chacha20poly1305` in `Cargo.toml`). No home paths, no real names
  or e-mails; every commit is authored by `dolphinep` (noreply).
- `LICENSE-MIT`, `LICENSE-APACHE`, `CONTRIBUTING.md`, `SECURITY.md`,
  `.github/workflows/ci.yml` and the draft `release.yml` exist.
- The GitHub **CI workflow is `disabled_manually`** since 6 Dec (last run
  X7 step 9); X8–X11 never ran on GitHub. Re-enable before going public.
- `docs/screenshots/` is 51 MB (132 files); `.git` is 106 MB.
