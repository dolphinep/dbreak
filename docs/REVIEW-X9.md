# Review of X8 – X9 (7 Dec 2026)

A cold review of `git diff 36e7aa7..c2c3ff6` (X8 secrets and benchmarks, X9
data safety, speed, engines, AI: 148 files, ~23.6k lines), done by someone
who did not write it, followed by fixes. Line numbers point at `c2c3ff6`
unless a finding says otherwise. Follow-ups already listed in `docs/PLAN.md`
are not repeated here.

Every finding was confirmed by reading the code; the ones marked
**(tested)** were also reproduced, by a regression test that fails without
the fix or by a run against the demo databases.

## Summary

| Severity | Found | Fixed | Open |
|---|---|---|---|
| High | 6 | 6 | 0 |
| Medium | 12 | 12 | 0 |
| Low | 18 | 5 | 13 |
| Nit | 3 | 0 | 3 |
| **Total** | **39** | **23** | **16** |

Fix commits: `0334686` (#1 – #6, #12 – #14), `9edc155` (#8), `285f606`
(#9), `3a03f7f` (#10, #15, #21), `81308ec` (#11, #16), `4683d7e` (#17 –
#20). Tests: 587 → 600 passing, 22 → 23 ignored (one new live test).
Follow-up (same day, owner decisions): `f6bcc5c` (#22), `97b4c0c` and the
live-test commit (#23); tests 594 → 602 passing, 23 → 24 ignored (one new
live test, `ssh_control_master_live`, run green against a throwaway sshd).

## Findings

| # | Sev. | Area | Finding | Status |
|---|---|---|---|---|
| 1 | high | AI privacy | `call_full` looks a source's privacy up by exact name, the backend resolves names ignoring case: `run_query(source: "PROD")` on a `nothing` / `schema_only` source got full rows | fixed `0334686` (tested) |
| 2 | high | AI privacy | In-app agent sessions (`ro_dbs`) and the HTTP MCP server keep the source settings they were built with; lowering privacy (or access) had no effect until restart | fixed `0334686` |
| 3 | high | read-only / MCP | `select set_config('default_transaction_read_only','off',false)` (also `"set_config"(…)` / `U&"…"`) passes the MCP check and turns the PostgreSQL read-only session off for every later call; MySQL `/*! … */` hides `into outfile` | fixed `0334686` (tested on PG 16) |
| 4 | high | AI privacy | `schema://<source>` MCP resources skip the privacy gate: a `nothing` source's schema is listed and readable | fixed `0334686` (tested) |
| 5 | medium | AI privacy | `schema_only` filters only successful results: `select cast(ssn as int) …` returns `invalid input syntax …: "123-45-6789"`; the chat context also sent the last error under `nothing` / `schema_only` | fixed `0334686` (tested) |
| 6 | medium | AI / MCP | `read_text('~/.ssh/id_rsa')`, `from '~/.aws/credentials'` (DuckDB), `load_file()` (MySQL), `pg_read_file()` pass as reads; with rows allowed the file goes to the model provider | fixed `0334686` (tested) |
| 7 | low | AI | The token budget is checked before a step, so one more request always carries the last (large) tool results | open — now bounded by #8 |
| 8 | medium | AI | Streamed `index` from the server sizes a `Vec` (`1e15` → abort; Claude parser loops); tool results go to the model unbounded (1000 rows × wide text) | fixed `9edc155` (tested): index ≤ 256, tool result ≤ 32,000 chars |
| 9 | low | MCP | A proposal file whose `id` is `../../x` makes Apply / Discard write outside `proposals/` | fixed `285f606` (tested) |
| 10 | high | data | Explorer Fetch more by keyset joins the free-text filter and the keyset predicate bare: `a or b and (id > 500)` re-reads every `a` row on each Fetch more | fixed `3a03f7f` (tested) |
| 11 | high | data / tx | `rollback to savepoint sp1` / `release sp1` / `commit` typed in a PG transaction classify as reads and get `SAVEPOINT dbreak_cut`; the RELEASE after them fails and aborts the user's transaction | fixed `81308ec` (live test fails without the fix) |
| 12 | medium | access modes | `set default_transaction_read_only = off`, `begin read write`, MySQL `set session transaction read write` classify as reads on a read-only source, removing the server-side guard | fixed `0334686` (tested) |
| 13 | medium | access modes | MySQL: `/*!50000 drop table t */` has no words (read); `'\''` ends early, so `with a as (select '\'' x) delete …` is a read | fixed `0334686` (tested); PG `E'\''` is #37 |
| 14 | medium | access modes | SQLite / DuckDB `pragma query_only(0)` (call form) is a read: it turns the in-memory read-only guard off | fixed `0334686` (tested) |
| 15 | medium | data | After a partial submit the page holds local inserts (and lost deleted rows): keyset Fetch more continues after the inserted key (`id > 1000000` skips rows), OFFSET is off by the count | fixed `3a03f7f`: Fetch more reloads from the top until the next full load |
| 16 | medium | SQLite | `set_read_only` on a file reopens the connection: closing a write window inside a transaction drops its uncommitted work while the UI still shows "transaction open" | fixed `81308ec` (tested): `query_only` inside a transaction |
| 17 | medium | secrets | Password-command stderr (up to ~1000 chars) is shown, logged, sent to MCP clients; `security find-generic-password -g` prints the password there | fixed `4683d7e` (tested): lines naming a secret are hidden |
| 18 | low | secrets | KDF cost from the `secrets.enc` header is used before the AEAD check: a damaged header with `m = 4 TiB` / `t = 2^32` aborts or hangs the unlock (on the UI thread) | fixed `4683d7e` (tested): m ≤ 1 GiB, t ≤ 64, p ≤ 16 |
| 19 | low | secrets | Fixed temp name `secrets.enc.tmp`, opened with truncate: two writers interleave into one file; a stale temp with other permissions is reused | fixed `4683d7e` (tested): unique name, `create_new` |
| 20 | low | import | JDBC MySQL URLs (`sslMode=VERIFY_IDENTITY`, `useSSL` / `requireSSL` / `verifyServerCertificate`) import as `prefer` | fixed `4683d7e` (tested) |
| 21 | medium | grid | NaN in a numeric column compares `Equal` to everything: not a total order, which Rust's sort may panic on (typed float lanes keep `NaN`) | fixed `3a03f7f` (tested): `total_cmp` |
| 22 | medium | ssh | System ssh: `free_port` releases the port, ssh binds `-L` only after login; another local process can take the port meanwhile and the probe accepts it (`ssh_system.rs:233`, `:330`) | fixed `f6bcc5c` (tested, fake ssh), owner's option b: a bind failure (ssh exits, stderr `bind` / `Address already in use` / `cannot listen` / master refused) retries on a new free port, 3 attempts; other failures are not retried. Left: a foreign listener that wins the race *and* answers before ssh exits is still accepted (PLAN follow-up) |
| 23 | medium | ssh | With `ControlMaster auto` + `ControlPersist` in `~/.ssh/config` the forward lives in the master and outlives the session (suspected from OpenSSH behaviour; `docs/SSH.md` says the user's ControlMaster applies) | fixed `97b4c0c` + live-test commit (tested live, throwaway sshd), owner's option C: `-o ControlMaster=no` always, an existing master is used and `ssh -O cancel -L …` removes the forward on disconnect; setting `ssh.use_control_master` (off = `ControlPath=none`). Confirmed: a killed client's forward stays in the master. Also found: with stdin closed the client exits 0 once the master holds the forward, which DBreak reported as "ssh exited without a message" — now a working tunnel |
| 24 | low | secrets | Password-command timeout kills `sh` only; a grandchild (`aws sso`, `op`) keeps the pipes, the two reader threads never end (`command.rs:221`) | open: `process_group(0)` + kill the group |
| 25 | low | secrets | Windows `cmd /C`: std quoting turns `"` into `\"`, which cmd does not unescape (`command.rs:197`) | open: `CommandExt::raw_arg` (untested on Windows, see PLAN) |
| 26 | nit | secrets | `'%HOSTNAME%'` inside single quotes becomes the literal `"$DBREAK_HOSTNAME"` | open: document "use double quotes" |
| 27 | low | grid | Partial submit patches cells but keeps the old `ctid` of updated rows on PG tables without a PK; a later edit keys on a dead tuple (usually 0 rows → rolled back) | open: reload rows keyed by `ctid` after a submit |
| 28 | low | SQLite | Keyset on a typeless PK column compares with a text literal (`id > '500'`), which a no-affinity column does not convert | open |
| 29 | low | DuckDB | `copy (…) to 'file'` with any word `stdout` in it classifies as a read (the exception is PostgreSQL's `TO STDOUT`) | open: make the exception PostgreSQL-only |
| 30 | low | DuckDB | Registry entry leaks when `try_clone` fails after `open_base` (`duckdb.rs:106`) | open |
| 31 | low | AI privacy | `schema_only` keeps `row_count` (a yes/no oracle per query) and DuckDB `PIVOT` turns values into column names | open: inherent to "columns + count"; document |
| 32 | low | proposals | Confirmed Apply re-reads the proposal from disk (SQL may differ from the dialog; it is re-classified); the stored `kind` still decides `transactional` and the DML/DDL section | open: carry the confirmed SQL in `ConfirmWhat::ApplyProposal`, derive kind again |
| 33 | nit | secrets | Queued writes dropped when one fails during unlock; master-password prompt buffers not zeroized; no `SSH_AUTH_SOCK` / `GNUPGHOME` for password commands (breaks `pass` on Linux) | open |
| 34 | low | secrets | Two app instances: last `secrets.enc` write wins (no lock, no re-read + merge) | open (corruption part fixed in #19) |
| 35 | nit | AI | OpenAI parser appends the tool name on every chunk that repeats it | open |
| 36 | low | grid | A row-count mismatch in Submit issues a full ROLLBACK, discarding earlier uncommitted console work in the same transaction (predates X9) | open: savepoint around the submit inside a user transaction |
| 37 | low | access modes | PostgreSQL `E'\''` strings are still split / classified wrongly (#13 fixed the MySQL readings only) | open |
| 38 | low | tests | Live tests return early (a pass) when `DBREAK_TEST_*` is unset; `cargo xtask live` always sets them, plain `--ignored` runs show "ok" | open: print `SKIP` in the test name or fail when `DBREAK_LIVE=1` |
| 39 | low | shots | Shot `v5-mysql` always timed out (the X7 follow-up "timeout in debug"): the demo explains the console text, the default `select * from menu` has no table in the MySQL demo, the plan never comes (`xtask/src/main.rs:138`) | fixed in the docs commit: the shot sets `DBREAK_EDITOR` to the join of the published shot; it now renders in ~10 s |

Checked and fine (no finding): no unclicked write path (agent, MCP,
index advice, ⌘I, generator, grid commit all go through a click + confirm);
Apply re-classifies against the current access mode; `get_proposal` never
uses the id as a path; MCP `explain` refuses `analyze` and multiple
statements; DuckDB extension autoload is off; `rows.rs` typed lanes only
keep values that print back exactly (`-0`, `+5`, `007`, `1e10`, `1.50`,
NaN, BC dates, 7-digit fractions all checked); NULL vs empty string;
chunk boundaries, `extend`, wider rows; export reads packed rows; keyset
literal quoting; MySQL `client_found_rows` for "exactly 1 row"; system
ssh uses `--`, validates user / host, passes `-i` as its own argument and
`BatchMode=yes`; `secrets.enc` uses a new nonce per write, header as AAD,
0600 + fsync before rename, `Zeroizing` key and plaintext; password
command `env_clear()`; importers never read password / credential fields
and have no panic paths; idle-timeout timer runs on the session's own
worker (no race with Fetch more).

## The three that mattered most

**#3 — an AI client could turn the read-only session off.** The MCP /
agent session is read-only only through PostgreSQL's
`default_transaction_read_only`. The text check refuses the word `set`, but
`set_config` is one word and a quoted `"set_config"(…)` is skipped
entirely. Reproduced on the demo database:
`select setval(…)` fails, `select "set_config"('default_transaction_read_only','off',false)`
succeeds, the next `select setval(…)` commits. Any function with side
effects then writes. Fix: the backend sets the read-only default again
before every query (the transaction a query starts is read-only whatever
ran before; a mid-statement `set_config` cannot change a transaction that
has already taken its snapshot), plus a refusal of `set_config` and
`/*! */` for a clear error.

**#1 / #2 / #4 — privacy could be bypassed or went stale.** The privacy
lookup used an exact name while the backend matched case-insensitively, so
another spelling of the name skipped both the `nothing` gate and the
`schema_only` row filter; MCP resources skipped the gate altogether; and a
privacy change never reached an already-built agent session or the running
HTTP server. All three now resolve the source the same way, every MCP
entry point goes through the gate, and a settings change rebuilds the
agent session / restarts the server.

**#11 — DBreak's own savepoint could abort the user's transaction.** The
X9 (2) cut savepoint was taken for every "read", and the classifier counts
transaction control as reads. `rollback to savepoint sp1` destroyed
`dbreak_cut`, the RELEASE after it failed, and PostgreSQL aborted the
transaction (every later statement failed until ROLLBACK). Only statements
that return rows get the savepoint now; a live test runs the sequence.

## Verification after the fixes

Run on the tree after the fixes, on the owner's Mac (Apple M4), demo
databases from `demo/up.sh`, `demo/sqlite.sh`, `demo/mysql.sh`:

* `cargo xtask check` (fmt, clippy `-D warnings`, tests, `cargo deny`):
  green, **600 passed / 0 failed / 23 ignored** (before: 587 / 22).
  `cargo xtask crate-graph`: ok. `cargo deny check`: advisories, bans,
  licenses, sources ok.
* `cargo xtask live`: sqlite 1, duckdb 1, pg 7 (one new), mysql 4 passed,
  0 failed; every capability row `ok` (type rows an engine lacks are
  `SKIP`). SSH live test not run (no throwaway sshd; `DBREAK_TEST_SSH`
  unset).
* `cargo xtask shots --run --all --debug`: every shot rendered except
  `v5-mysql` (#39, fixed; rerun alone: ok). X8 / X9 shots
  (`x8-import-preview`, `x8-limit-label`, `x8-settings-security`,
  `x8-source-command`, `x9-assistant-inline`, `x9-assistant-tools`,
  `x9-index-advice`, `x9-proposal-preview`, `x9-settings-privacy`) checked
  by eye: no clipping, overlap or missing text.
* `cargo xtask bench --debug` (debug build, so time and frame numbers are
  not comparable with the release table in `BENCHMARKS.md`): launch 337 ms,
  first frame 275 ms, idle RSS 176 MB; 100k console rows: first page
  327 ms, all 1.17 s, 45 B / row, RSS 194 MB; 1M explorer rows: OFFSET
  24.4 s, keyset 17.0 s, 53 B / row, RSS 721 MB; frame CPU 4.75 / 4.59 ms
  (1k / 100k rows; X8 debug note: 4.7 ms). Bytes per row are identical to
  the release table; nothing in the fixes touches the hot path.
* `cargo build --release`: `target/release/dbreak` **120.1 MB**
  (BENCHMARKS.md, X9 (2): 61.3 MB). The growth comes after X9 (2), most
  likely the bundled DuckDB of X9 (3), whose size was never measured (an
  X9 (3) follow-up); not from this round.

Not run: the SSH live test (needs a throwaway sshd), CI on GitHub,
Windows (#25), `cargo xtask dist`.
