# Engines

DBreak talks to every database through one `Driver` trait (sessions, in
`crates/dbreak-driver/src/driver/`) and one `Dialect` trait (SQL text rules,
in `crates/dbreak-core/src/dialect/`). Each engine is one file in each place,
behind a cargo feature of `dbreak-driver`. New engines go into
`dbreak-driver` behind a feature, never into a crate of their own: the
workspace stays at ≤ 10 crates.

| Engine | Feature | Crate (licence) | Default in the app | Since |
|---|---|---|---|---|
| PostgreSQL | `postgres` | `tokio-postgres` (MIT / Apache-2.0) | yes | R1 |
| MySQL / MariaDB | `mysql` | `mysql_async` (MIT / Apache-2.0) | yes | V5 |
| SQLite | `sqlite` | `rusqlite` bundled (MIT) | yes | V5 |
| DuckDB | `duckdb` | `duckdb` 1.20001 bundled + `json` + `parquet` (MIT) | **no** (opt-in: `--features duckdb`; release binary 61 → 126 MB) | X9 (3) |
| SSH tunnel (built-in) | `ssh` | `russh` (Apache-2.0) | yes | V3 |
| SSH tunnel (system `ssh`) | none (always built) | the OS `ssh` binary | yes | X9 (3) |
| SQL Server | none | `tiberius` (evaluated below, not built) | no | not started |

DuckDB is off by default since the review round: `cargo build -p dbreak
--features duckdb` (or `cargo xtask dist --duckdb`) turns it on. Without it the app says "this build of DBreak has no DuckDB support (cargo feature
`duckdb`)" when such a source connects, and Open data file says the same. The
downloads on GitHub Releases are built with it. The
driver alone defaults to PostgreSQL, MySQL, SQLite and ssh. CI builds the
driver with each engine on its own (`driver-features` job).

## Conformance

`crates/dbreak-driver/tests/conformance.rs` runs one table-driven spec per
engine through the same worker the app uses (`DbHandle`, `Request` /
`Response`). Every capability is declared per engine as supported or
`No(reason)`; a capability without support is printed as `SKIP <reason>`, never
left out. `cargo xtask live [--engine sqlite|duckdb|pg|mysql] [--no-start]`
starts the demo databases when their ports are closed and runs one engine at a
time. CI runs the same in the `live` job (PostgreSQL 16 + MySQL 8 service
containers loaded with `demo/` fixtures).

Live run on 7 Dec 2026 (macOS, demo containers):

| Capability | PostgreSQL 16 | MySQL 8 | SQLite | DuckDB |
|---|---|---|---|---|
| connect | ok | ok | ok | ok |
| schema (columns, PK, NOT NULL) | ok | ok | ok | ok |
| foreign-keys | ok | ok | ok | ok |
| indexes | ok | ok | ok | ok |
| typed-decode | ok | ok | ok | ok |
| params (`:name`) | ok (inlined as literals) | ok | ok | ok (bound `$n`) |
| stream-cut (500 of 10,000, cursor left open, closed) | ok | ok | ok | ok |
| cancel (< 10 s, session usable after) | ok | ok | ok | ok |
| transactions (rollback / commit) | ok | ok | ok | ok |
| read-only (write refused, then allowed again) | ok | ok | ok | ok (driver-side) |
| pending-ddl (ApplyDdl, new table listed) | ok | ok | ok | ok |
| explain | ok | ok | ok | ok |
| row-estimate | ok | ok | ok | ok |
| keyset-page | ok | ok | ok | ok |
| error-position | ok | ok | ok | ok |

Typed-decode SKIPs (the type does not exist on that engine):

| Type | Skipped on | Reason |
|---|---|---|
| timestamptz | MySQL, SQLite | no time-zone-carrying type |
| uuid | MySQL, SQLite | no UUID type |
| array | MySQL, SQLite | no array type |
| decimal | SQLite | NUMERIC is stored as integer or REAL |
| date/time | SQLite | dates are text; checked as the text the date functions return |

Booleans print as each engine sends them: PostgreSQL `t`, MySQL / SQLite `1`,
DuckDB `true`.

## DuckDB

![Two data files joined in a console](screenshots/x9-duckdb-file.png)

* **Sources:** a `.duckdb` file (created on first connect), `:memory:`, or the
  in-memory source made by **Open data file** (palette, the CSV button in the
  explorer header, or files dropped on the explorer). Open data file makes one
  view per file: `read_csv_auto` (CSV; TSV with `delim = '\t'`),
  `read_parquet`, `read_json_auto` (`.json`, `.jsonl`, `.ndjson`), `read_xlsx`.
  Nothing is copied, so each query reads the file again. The view SQL goes
  to Output before the source connects (`docs/SAFETY.md`). A `.csv` dropped
  while another source is connected still opens the Import from CSV window
  (W2c). Use the palette to open it as a table instead.
* **Excel:** DBreak never downloads DuckDB extensions (`autoinstall` and
  `autoload` are off). `.xlsx` works only when the `excel` extension is
  already installed in DuckDB's extension folder, for example with `INSTALL
  excel` once in the duckdb CLI. Otherwise the source fails with a message
  that says so: save the sheet as CSV.
* **Sessions:** DuckDB runs in process and locks a file per process. Each
  source has one database instance, and every session (introspection and each
  console) is a cloned connection to it, so they all see the same tables.
  The instance closes with its last session. A `duckdb` CLI opened on the
  same file while DBreak holds it must be `-readonly`. The terminal's
  connection command adds that.
* **Read-only:** DuckDB has no per-connection read-only switch. A read-only
  session refuses any statement that is not a read (`Dialect::class_of`:
  `describe`, `summarize`, FROM-first `from t`, `pivot`, `pragma x` read;
  `install`, `load`, `attach`, `copy`, `export` and DDL / DML write) before it
  runs.
* **Transactions:** `begin` / `commit` / `rollback` from the console are
  tracked from the statements. duckdb-rs has no "in transaction" query. An
  error inside a transaction aborts it, as on PostgreSQL, and DBreak rolls it
  back.
* **Dialect:** keywords include the DuckDB table functions (`read_csv_auto`,
  `read_parquet`, `summarize`, `qualify`, `group by all` …). Paging is
  `limit … offset`, placeholders are `$n`, and `ilike` / `regexp_matches` are
  used for filters. Explain is `explain (format json)`, drawn by the plan tab
  (operators, estimated cardinality; with ANALYZE also rows and time per
  operator). Types follow `typeof` (`decimal(p,s)`, `integer[]`, `json`).
* **Works:** explorer (tables, views, columns, PK / FK / UNIQUE / CHECK,
  indexes, comments, catalog row estimates), console, stream cut and Fetch
  more, cancel (`duckdb_interrupt`), grid edits on tables with a primary key
  (`rowid` otherwise), export, Import from CSV (INSERT × 500), ERD view.
* **Not checked against a live DuckDB:** ERD Design Apply and the Structure
  tab use the PostgreSQL DDL rules (`alter column … type`, `comment on`).
  DuckDB cannot add or drop a constraint of a table that exists: a new UNIQUE
  becomes a unique index, everything else (foreign keys, CHECKs, a primary
  key) a "table rebuild needed" note, like on SQLite. The
  data generator uses `on conflict do nothing`. Migration export does not offer
  DuckDB as a target engine. The terminal runs the `duckdb` CLI, which is not
  bundled.
* **Cost:** a cold debug build of `libduckdb-sys` (C++) takes about 2 min on
  an M-series Mac. `[profile.dev.package.libduckdb-sys]` uses `opt-level = 1`
  and no debug info. With full debug info the archive did not fit on a 9 GB
  free disk. The debug binary grows from 187 MB to 248 MB (+62 MB), the
  release binary from 61 MB to 126 MB.
  `cargo deny check` passes with the feature on.

## SQL Server: decision

**Not built in this phase.** A proposal for a later phase, using `tiberius`
0.13 (MIT / Apache-2.0, maintained under the `prisma` organisation, tested on
CI against SQL Server 2017–2022):

| Topic | What tiberius gives | What DBreak would need |
|---|---|---|
| Transport | Any `AsyncRead + AsyncWrite` socket (tokio via `tokio-util` compat) | Fits the shared tokio runtime and both SSH tunnel modes (plain TCP to `127.0.0.1:<local port>`) |
| TLS | `native-tls` (default) or `rustls`. Its README says macOS Security Framework does not work with SQL Server's TLS settings | `rustls` on every OS (a second TLS stack beside native-tls) or a macOS-only switch. `Encrypt=Required` maps to SslMode require; certificate checks map to verify-full |
| Named instances (`host\SQLEXPRESS`) | `sql-browser-tokio` feature (asks SQL Browser on UDP 1434) | A field in the source editor; UDP 1434 does not go through an SSH `-L` tunnel, so named instances behind SSH need the port typed |
| Azure SQL redirects | Returns `Error::Routing { host, port }`; the caller reconnects | A retry in `connect` |
| SQL logins | `AuthMethod::sql_server(user, pw)` | All 4 password modes work unchanged |
| Windows / AD auth | `winauth` (SSPI, Windows only), `integrated-auth-gssapi` (Kerberos via libgssapi, needs a TGT from `kinit`), `sspi-rs` (NTLM in pure Rust on Unix) | Windows only at first. Kerberos on macOS / Linux needs a domain-joined setup we cannot test |
| Cancel | `Client::cancel_query()` sends the TDS Attention signal and drains the stream. It needs `&mut Client`, so the stream must be dropped first | A cursor-thread shape like SQLite / DuckDB (the reader owns the client, a cancel message makes it drop the stream and send Attention) |
| Stream cut | `QueryStream` yields rows lazily | Same shape as MySQL: keep the stream open; close = Attention |
| Read-only | No session switch (`ApplicationIntent=ReadOnly` only routes to readable secondaries) | Driver-side refusal like DuckDB, plus `SET TRANSACTION ISOLATION LEVEL SNAPSHOT` for reads |
| Introspection | Nothing built in | `sys.tables` / `sys.columns` / `sys.foreign_keys` / `sys.indexes` / `sys.extended_properties` queries, `dm_db_partition_stats` for row estimates |
| Dialect | — | `[ident]` quoting, `@P1` placeholders, `offset … rows fetch next … rows only` (needs `ORDER BY`), `top`, `SET SHOWPLAN_XML` / `STATISTICS XML` plans (an XML plan parser), `GO` batch separator in the splitter |

Estimate: about **8–10 working days** for parity with the conformance spec.
That is driver + dialect 3 d, introspection 1.5 d, splitter `GO` + `[ident]`
lexing 1 d, XML plan parser 1.5 d, source editor (instance, encrypt, trust
server certificate) 0.5 d, a CI service container (`mcr.microsoft.com/mssql/server`,
x86-64 only, about 1.5 GB) plus the conformance spec 1 d, and Windows-auth on
Windows 1 d. Kerberos on Unix and Azure AD tokens (via the X8 password command) are
extra. `cargo deny`: tiberius' tree adds `encoding_rs` (Apache-2.0 / MIT plus
BSD-3-Clause, already allowed) and `connection-string` (MIT / Apache-2.0); to
be confirmed with `cargo deny check` when the dependency is added.
