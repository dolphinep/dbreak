# Benchmarks

Numbers from one machine on one day, so you know roughly what to expect.
They are not compared with any other tool. Rerun them yourself with the
switches below (see also `CONTRIBUTING.md` → Developer switches).

## Machine and build

* Apple M4 (10 cores), 16 GB RAM, macOS 26.7, internal display, nothing
  else heavy running.
* rustc 1.99.1. **release** = `cargo build --release` (thin LTO, not
  stripped, 60.5 MB). **debug** = `cargo build` (opt-level 0 for our
  crates; the release-like `cargo xtask dist` binary was not measured).
* Commit: X8 (7 Dec 2026), AccessKit compiled in.
* PostgreSQL 16 in Docker on the same machine (`demo/up.sh`,
  `127.0.0.1:55439`).
* Every run: a fresh empty `HOME`, `DBREAK_NO_KEYCHAIN=1`,
  `DBREAK_WINDOW=1400x900`, an otherwise empty environment.

## Results

| Measurement | debug | release |
|---|---|---|
| Launch to process exit, first frame shown (`hyperfine`, 15 runs, 2 warm-up) | 334 ms ± 4 | 193 ms ± 8 |
| Launch to first frame presented (in-app timer) | 290 ms | 154 ms |
| Idle RSS after 10 s, no data source | 171 MB | 156 MB |
| Idle RSS after 10 s, connected to the demo PG | 176 MB | 156 MB |
| Console `select g, md5(g::text) from generate_series(1,100000) g`: first page (500 rows) shown | 363 ms after start | 237 ms after start |
| … then Fetch more until all 100,000 rows are loaded | 25.5 s | 15.2 s |
| RSS with 100,000 rows loaded | 604 MB | 583 MB |
| Explorer table, 1,000,000 rows (id, md5, timestamptz), 1,000-row pages, Fetch more: first page | 363 ms after start | 166 ms after start |
| … 100,000 rows loaded | 5.3 s | 1.3 s |
| … 1,000,000 rows loaded | 393 s | 99 s |
| RSS with 1,000,000 rows loaded | 1.24 GB | 1.52 GB |

RSS is `ps -o rss=` (resident set; on macOS it includes GPU-shared
memory of the window). The 1M row RSS of the debug build is lower than
release; we did not chase why (allocator timing, a different moment
after the last page).

### Frame time and AccessKit (X8)

AccessKit is now compiled in (`eframe` feature `accesskit`). egui only
builds the accessibility tree while an assistive client (VoiceOver …)
asks for it, so normally nothing changes. `DBREAK_BENCH_FRAMES=300`
repaints continuously and reports egui's CPU time per frame for 300
frames with the tree off, then turns it on (`Context::enable_accesskit`,
what a connected screen reader does) for 300 more:

| debug build, 1400×900 | tree off: mean / p95 | tree on: mean / p95 |
|---|---|---|
| Console, no data source | 4.2 / 6.2 ms | 4.0 / 4.7 ms |
| Explorer table, 1,000 rows on the page | 4.7 / 5.1 ms | 5.7 / 5.8 ms |

About +1 ms per frame with a large grid while a screen reader is
connected, nothing otherwise. Release was not measured (the release
binary was built once, before this switch existed). `cargo xtask shots`
works unchanged with AccessKit on (all four X8 shots were taken with it).

## How to run them

```sh
B=target/release/dbreak
E="env -i PATH=/usr/bin:/bin HOME=$(mktemp -d) DBREAK_NO_KEYCHAIN=1 DBREAK_WINDOW=1400x900"
PG="PGHOST=127.0.0.1 PGPORT=55439 PGUSER=breakfast PGPASSWORD=breakfast PGDATABASE=breakfast"

# launch
hyperfine -N --warmup 2 --runs 15 "$E DBREAK_EXIT_AFTER_FIRST_FRAME=1 $B"

# idle RSS: start, wait 10 s, read, kill that PID only
$E $B & P=$!; sleep 10; ps -o rss= -p $P; kill $P

# 100k rows in the console
$E $PG DBREAK_AUTORUN=1 DBREAK_BENCH_FETCH=100000 \
  DBREAK_EDITOR="select g, md5(g::text) from generate_series(1,100000) g" $B

# 1M rows via Fetch more (scratch table, dropped afterwards)
psql … -c "create table public.bench_1m as select g as id, md5(g::text) as hash,
  now() - g * interval '1 second' as at from generate_series(1,1000000) g"
$E $PG DBREAK_BENCH_TABLE=public.bench_1m DBREAK_BENCH_PAGE=1000 DBREAK_BENCH_FETCH=1000000 $B
psql … -c "drop table public.bench_1m"

# frame time with the AccessKit tree off / on
$E $PG DBREAK_BENCH_TABLE=public.bench_1m DBREAK_BENCH_PAGE=1000 DBREAK_BENCH_FRAMES=300 $B
```

The bench runs print `dbreak bench: …` lines on stderr; the Fetch more
runs stay open when done so the RSS can be read.

## Caveats

* One machine, one run each (launch: 15 runs). Expect ±10 %.
* Fetch more is **quadratic**: every page is a new `… offset n limit
  page+1` query (console results re-run the whole statement per page).
  For the 1M table PostgreSQL alone needs ~74 ms for the last page's
  `OFFSET 999000`; the rest of the ~190 ms per page at the end is
  client-side work that grows with the loaded rows. Loading a million rows
  into the grid is not a goal; it is measured to know the ceiling. See
  the follow-ups in `docs/PLAN.md` (server-side cursor / keyset paging).
* Memory per loaded row is high (~4 KB for two short columns at 100k):
  every cell is a `String` plus grid caches.
* Docker Desktop's PostgreSQL shares the CPU with the app.
