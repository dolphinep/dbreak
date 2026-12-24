# Benchmarks

Numbers from one machine on one day, so you know roughly what to expect.
They are not compared with any other tool. Rerun them yourself with
`cargo xtask bench` or the switches below (see also `CONTRIBUTING.md` →
Developer switches).

## Machine and build

* Apple M4 (10 cores), 16 GB RAM, macOS 26.7, internal display, nothing
  else heavy running.
* rustc 1.99.1. **release** = `cargo build --release` (thin LTO; since X9 (2)
  `strip = "debuginfo"`, symbol names kept). **dist** = `cargo xtask dist`
  (fat LTO, one codegen unit, stripped; since X9 (2) dependencies at
  `opt-level = "s"`, our crates and egui / epaint / emath at 3).
* **Before** = X8 (7 Dec 2026, the numbers this file had). **After** = X9 (2)
  (commit `5d70d74`, 7 Dec 2026). Both with AccessKit compiled in.
* PostgreSQL 16 in Docker on the same machine (`demo/up.sh`,
  `127.0.0.1:55439`).
* Every run: a fresh empty `HOME`, `DBREAK_NO_KEYCHAIN=1`,
  `DBREAK_WINDOW=1400x900`, an otherwise empty environment.

## Results (release)

| Measurement | before (X8) | after (X9 (2)) |
|---|---|---|
| Launch to process exit, first frame shown (`hyperfine`, 15 runs, 2 warm-up) | 193 ms ± 8 | 190 ms ± 8 |
| Launch to first frame presented (in-app timer) | 154 ms | 157 ms |
| Idle RSS after 10 s, no data source | 156 MB | 156 MB |
| Console `select g, md5(g::text) from generate_series(1,100000) g`: first page (500 rows) shown | 237 ms after start | 179 ms after start |
| … then Fetch more until all 100,000 rows are loaded | 15.2 s | 0.34 s |
| RSS with 100,000 rows loaded | 583 MB | 169 MB |
| Row store, 100,000 rows (int, text) | ~4 KB per row (all caches) | 45 B per row (`Rows::heap_bytes`) |
| Explorer table, 1,000,000 rows (id PK, md5, timestamptz), 1,000-row pages, Fetch more to the end, unsorted (OFFSET paging) | 99 s | 11.1 s |
| … same, sorted by the primary key (keyset paging) | — | 3.3 s |
| RSS with 1,000,000 rows loaded | 1.52 GB | 697 MB |
| Row store, 1,000,000 rows (int, text, timestamptz) | — | 53 B per row |
| Frame CPU, explorer table, 1,000 rows loaded (mean / p95) | not measured in release (debug 4.7 / 5.1 ms) | 0.56 / 0.76 ms |
| Frame CPU, 100,000 rows loaded (mean / p95) | not measured (see the profile below) | 0.52 / 0.79 ms |
| Frame CPU, 100,000 rows loaded, Find open (mean / p95) | 51.2 / 52.8 ms (X9 (2) before the find cache) | 0.54 / 0.48 ms (p50 0.46) |
| Release binary | 60.5 MB | 61.3 MB |
| dist binary (`target/dist/dbreak`) | 34.2 MB | 31.0 MB |

`cargo xtask bench` prints the after column in one run (about 2 minutes
with the 1M table; `--quick` skips it). RSS is `ps -o rss=` (resident set;
on macOS it includes GPU-shared memory of the window). At 1M rows `heap`
counts 114 MB malloc'd and `footprint` 202 MB; the rest of the RSS is
memory the allocator has not returned yet after a million page
appends, not live data.

### What the profile showed (X9 (2), before the fixes)

`sample` of the release app while Fetch more was loading ~500,000 rows
into an explorer table: the main thread was ~98 % busy, and

* ~44 % dropping and ~40 % making a **clone of the whole `Page`** that the
  results view took every frame (for the export dialog, which only needs
  the column list) — this is why each page got slower than the last;
* ~15 % in `display_rows`, which built a `HashSet` of every row index and a
  new display order every frame.

The X8 1M run spent ~74 ms per page in PostgreSQL at the end (`OFFSET
999000`); the rest of its ~190 ms per page was this client work.

What changed:

* **Packed rows** (`dbreak-core/src/rows.rs`): chunks of 4,096 rows, one
  lane per column. Integers, floats and timestamps that print back exactly
  are stored typed (8 bytes); everything else is text in one byte buffer
  with `u32` offsets; NULL is a bitmap. Cells are read as `Cow<str>`
  (borrowed for text). 45 B per row for (int, text) and 53 B for
  (int, text, timestamptz); a typical 10-column row (ids, names, e-mail,
  timestamp, flag, numeric, NULL, JSON) is 105 B (`packed_rows_are_small`).
  Before, with 100,000 rows loaded, `heap` counted ~52.7 MB of malloc'd
  blocks, mostly 96 B row vectors and 32 B strings, one per cell.
* The results view borrows the page instead of cloning it; the display
  order (sort, filter chips, staged inserts) is cached per result and only
  rebuilt when the rows, sort or filter change; Find-in-result matches are
  cached the same way (they scanned every cell twice per frame).
* Explorer tables sorted by their primary key fetch the next page with
  `where (pk) > (last loaded key)` instead of `OFFSET`, so the millionth
  row costs what the first did. Unsorted tables still use OFFSET, and the
  toolbar says "OFFSET n" with a tooltip on what it costs.

### Frame time, `opt-level` and the dist size

`DBREAK_BENCH_FRAMES=300` repaints continuously and reports egui's CPU time
per frame. dist builds compared (2 runs each, mean / p95):

| dist build | size | 1,000 rows | 100,000 rows |
|---|---|---|---|
| `opt-level = 3` (before) | 35.2 MB | 0.53 / 0.72 ms | 0.44 / 0.45 ms |
| `"s"` everywhere | 25.8 MB | 0.56 / 0.75 ms | 0.47 / 0.50 ms |
| `"z"` everywhere | 19.9 MB | 0.89 / 1.10 ms | 0.83 / 0.84 ms |
| deps `"s"`, ours + egui / epaint / emath `3` (kept) | 31.0 MB | 0.53 / 0.73 ms | 0.43 / 0.44 ms |

`"z"` made frames ~86 % slower and was dropped. Launch is the same
(first frame 153 vs 156 ms).

### Where the binary size goes (`cargo bloat`)

`cargo bloat --release -n 30 --crates`: `.text` 31.3 MiB of a 60.8 MiB file
(the rest is symbol tables, constants and the embedded fonts). Largest:
`std` 6.3 MiB (generic code instantiated for our types lands under std),
`sqlparser` 3.3 MiB, `egui` 1.4, `dbreak` 1.4, `dbreak_driver` 1.3,
`dbreak_mcp` 1.2, `dbreak_erd` 1.0, `rmcp` 0.8, `russh` 0.7,
`mysql_async` 0.6, `rust_xlsxwriter` 0.6. Largest function: `zip`'s writer
(122 KiB, for xlsx export).

**Why X7 grew the release binary by ~7 MB:** the same function exists in
several copies. 25,582 duplicate copies (same symbol name) add up to
8.7 MiB of the 31.3 MiB `.text` — e.g. `postgres::test_connection`'s future
three times, `sqlparser::Statement::clone` twice. Thin LTO with 16
codegen units per crate over nine crates instantiates the same generics
in many units and does not merge them; before X7 most of this code was in
one crate. dist (fat LTO, one codegen unit) merges most of it, hence only
+1.7 MB there.

Not done: `thiserror` 1 and 2 both remain (1 comes in through
`portable-pty` → `filedescriptor`); `image` keeps TIFF (pulled in by
`arboard`'s clipboard images via `egui-winit`).

### Startup

`DBREAK_BENCH_STARTUP=1` prints each step's time. Release, 10 runs, a
config with a 5,000-line `history.jsonl` (mean):

| Step | before | after |
|---|---|---|
| `main`: arguments, logging, window icon (1024 px PNG) | 2.7 ms | 2.7 ms |
| eframe: window + GL context | 86 ms | 85 ms |
| fonts (definitions only; loaded on the first frame) | 0.0 ms | 0.0 ms |
| config dir + `settings.json` | 0.0 ms | 0.0 ms |
| themes (built-in presets) | 0.2 ms | 0.1 ms |
| `workspace.toml` + secrets backend (no keychain call) | 0.0 ms | 0.0 ms |
| sources, consoles, layout, snippets | 0.2 ms | 0.2 ms |
| history | 1.1 ms | 0.2 ms |
| rest of `App::new` | 0.2 ms | 0.2 ms |
| eframe: event loop to the first `ui()` | 53 ms | 53 ms |
| first `ui()` (layout, font atlas) | 3.0 ms | 3.1 ms |
| **first frame presented** | 160 ms | 160 ms |

DBreak's own work is ~5 ms of ~160 ms; the rest is eframe / the OS
(window, GL context, first event loop turn). Theme presets are now parsed
one at a time when asked for, and only the newest 500 history lines are
decoded. The keychain is not touched at start (secrets are read when a
source connects).

## v0.2 memory pass (25 Dec 2026, v0.1.1 + fixes, same machine)

`cargo xtask bench --quick` on the release build: first frame 161 ms
(launch to exit 226 ms), idle RSS 146 MB, 100k console rows: first page
213 ms, all loaded 413 ms, 45 B per row, RSS 159 MB (169 MB at X9 (2)).
Release binary 67.4 MB (61.3 MB at X9 (2): MCP permissions, updates,
agent CLIs since). Startup steps are where X9 (2) left them (DBreak's own
work ~10 ms of ~160 ms).

**Where the idle memory is** (`footprint` / `heap`, no data source, 8 s
after start): footprint 152–193 MB, of which the malloc heap is ~24–30 MB.
The rest is the window: IOSurface 95 MB (the GL swap chain at 2× of a
1400×900 window), CG Image 32 MB, graphics driver memory. The heap is
mostly egui (font atlas source, galleys) and the Objective-C runtime.

**Idle CPU:** 0.24 s of CPU in the first 40 s, none after the first
frames: no repaint loop while nothing happens.

**Leak check** (`DBREAK_BENCH_CYCLE=n` with `DBREAK_BENCH_TABLE=public.menu`:
close the table tab and open it again, n times):

| cycles | RSS | heap (`heap`, all zones) |
|---|---|---|
| 0 | 151.6 MB | — |
| 1 | 160.2 MB | 30.5 MB, 59,398 blocks |
| 25 | 171.6 MB | — |
| 100 | 173.5 MB | — |
| 200 | 175.1 MB | — |
| 600 | 170.3 MB | 35.6 MB, 65,103 blocks |

RSS settles after the first ~25 tables (allocator warm-up). The heap grows
~8.6 KB per open (≈ 10 blocks): one Output line and one history entry
each, both capped (`LOG_MAX_LINES` 5,000, the history limit), so it stops
there. No unbounded leak in table open / close.

**Fixed:** every distinct palette made live is interned for the run (so
`pal()` can hand out `&'static`); the theme editor made one per frame
while a colour was dragged (~0.5 KB each). It now previews at most every
150 ms.

## How to run them

```sh
cargo xtask bench               # release build, the table above
cargo xtask bench --quick       # without the 1M table
cargo xtask bench --debug       # debug build
cargo xtask bench --bin <path>  # an existing binary

B=target/release/dbreak
E="env -i PATH=/usr/bin:/bin HOME=$(mktemp -d) DBREAK_NO_KEYCHAIN=1 DBREAK_WINDOW=1400x900"
PG="PGHOST=127.0.0.1 PGPORT=55439 PGUSER=breakfast PGPASSWORD=breakfast PGDATABASE=breakfast"

# launch, and the startup steps
hyperfine -N --warmup 2 --runs 15 "$E DBREAK_EXIT_AFTER_FIRST_FRAME=1 $B"
$E DBREAK_EXIT_AFTER_FIRST_FRAME=1 DBREAK_BENCH_STARTUP=1 $B

# idle RSS: start, wait 10 s, read, kill that PID only
$E $B & P=$!; sleep 10; ps -o rss= -p $P; kill $P

# 100k rows in the console
$E $PG DBREAK_AUTORUN=1 DBREAK_BENCH_FETCH=100000 \
  DBREAK_EDITOR="select g, md5(g::text) from generate_series(1,100000) g" $B

# 1M rows via Fetch more (scratch table, dropped afterwards)
psql … -c "create table public.bench_1m as select g as id, md5(g::text) as hash,
  now() - g * interval '1 second' as at from generate_series(1,1000000) g;
  alter table public.bench_1m add primary key (id)"
$E $PG DBREAK_BENCH_TABLE=public.bench_1m DBREAK_BENCH_PAGE=1000 DBREAK_BENCH_FETCH=1000000 $B
$E $PG DBREAK_BENCH_TABLE=public.bench_1m DBREAK_BENCH_PAGE=1000 DBREAK_BENCH_FETCH=1000000 \
  DBREAK_BENCH_ORDER=id $B            # keyset paging

# leak check: close + reopen a table n times, RSS printed every 25
$E $PG DBREAK_BENCH_TABLE=public.menu DBREAK_BENCH_CYCLE=600 $B

# frame time (AccessKit tree off, then on), after loading n rows, with Find open
$E $PG DBREAK_BENCH_TABLE=public.bench_1m DBREAK_BENCH_PAGE=1000 DBREAK_BENCH_FRAMES=300 \
  [DBREAK_BENCH_FETCH=100000] [DBREAK_BENCH_FIND=abc] $B
psql … -c "drop table public.bench_1m"
```

The bench runs print `dbreak bench: …` lines on stderr; the Fetch more
runs stay open when done so the RSS can be read (`xtask bench` kills only
the PIDs it started). There is no CI bench job: shared runners are too
noisy for these numbers.

## Caveats

* One machine, one run each (launch: 15 runs; frame time: 300 frames, the
  dist comparison twice). Expect ±10 %.
* OFFSET paging is still quadratic on the server for unsorted tables
  (PostgreSQL reads and drops the offset rows); sort by the primary key for
  keyset paging. Console results continue their open cursor (X9) and only
  re-run with OFFSET-like skipping after it was closed.
* The X8 "before" frame time was measured in debug only; the X9 (2) Find
  row compares two release builds of this phase.
* Docker Desktop's PostgreSQL shares the CPU with the app.
