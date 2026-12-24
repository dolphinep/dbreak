//! X8: benchmark switches used by `BENCHMARKS.md`. All off unless set; they
//! report on stderr (`dbreak bench: …`) and never write files.
//!
//! - `DBREAK_EXIT_AFTER_FIRST_FRAME=1`: quit once the first frame has been
//!   presented (launch time with `hyperfine`).
//! - `DBREAK_BENCH_TABLE=schema.table`: open that table once the schema is
//!   loaded (explorer paging, `LIMIT page + 1`).
//! - `DBREAK_BENCH_PAGE=n`: page size for the run.
//! - `DBREAK_BENCH_ORDER=column`: sort that table by `column` ascending
//!   (with the primary key, Fetch more pages by key instead of OFFSET).
//! - `DBREAK_BENCH_FETCH=n`: press Fetch more on the first result until `n`
//!   rows are loaded (or there are no more), then stay open idle so the
//!   caller can read the process RSS and kill it.
//!
//! - `DBREAK_BENCH_FIND=text`: with `BENCH_FRAMES`, open Find in the result
//!   with this text before sampling (the find highlight runs every frame).
//! - `DBREAK_BENCH_FRAMES=n`: once the first result is shown (or after 30
//!   frames when no table is asked for), repaint continuously and report the
//!   CPU time of `n` frames with the AccessKit tree off, then `n` more with it
//!   on (`Context::enable_accesskit`, what a connected screen reader turns
//!   on), then quit.
//!
//! - `DBREAK_BENCH_CYCLE=n`: with `BENCH_TABLE`, close the table tab and open
//!   it again `n` times (each time once its page is in), printing the
//!   process RSS before the first cycle and every 25, then stay open idle.
//!   A leak shows as RSS that keeps climbing after the first few cycles.
//!
//! The first result (console or table) is always reported when any of the
//! switches is set.

use std::sync::OnceLock;
use std::time::Instant;

use super::*;

static START: OnceLock<Instant> = OnceLock::new();

/// Called first thing in `main`: the reference for "ms after start".
pub fn mark_start() {
    START.get_or_init(Instant::now);
}

fn since_start_ms() -> u128 {
    START.get_or_init(Instant::now).elapsed().as_millis()
}

/// X9 (2) `DBREAK_BENCH_STARTUP=1`: one stderr line per startup step with
/// the time since the previous step (`main` = process start to this call).
pub fn phase(name: &str) {
    static ON: OnceLock<bool> = OnceLock::new();
    static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    if !*ON.get_or_init(|| crate::env::var_os("BENCH_STARTUP").is_some()) {
        return;
    }
    let now = Instant::now();
    let Ok(mut last) = LAST.lock() else {
        return;
    };
    let from = last.unwrap_or_else(|| *START.get_or_init(Instant::now));
    eprintln!(
        "dbreak bench: startup {name} {:.1} ms",
        now.duration_since(from).as_secs_f64() * 1000.0
    );
    *last = Some(now);
}

#[derive(Default)]
pub(super) struct Bench {
    on: bool,
    exit_after_first_frame: bool,
    table: Option<(String, String)>,
    order: Option<String>,
    fetch: Option<usize>,
    frame_target: Option<usize>,
    samples: Vec<f32>,
    tree_off: Option<Vec<f32>>,
    frames: u32,
    opened: bool,
    first_result: bool,
    /// X9 (2): `BENCH_FETCH` reached; `BENCH_FRAMES` then samples frames
    /// with that many rows loaded.
    fetched: bool,
    next_report: usize,
    done: bool,
    /// `BENCH_CYCLE`: how many close + reopen rounds, and how many ran.
    cycle: Option<usize>,
    cycled: usize,
}

impl Bench {
    pub(super) fn from_env() -> Self {
        let exit_after_first_frame = crate::env::var_os("EXIT_AFTER_FIRST_FRAME").is_some();
        let table = crate::env::var("BENCH_TABLE").map(|t| match t.split_once('.') {
            Some((s, n)) => (s.to_owned(), n.to_owned()),
            None => ("public".to_owned(), t),
        });
        let fetch = crate::env::var("BENCH_FETCH").and_then(|n| n.parse().ok());
        let frame_target = crate::env::var("BENCH_FRAMES").and_then(|n| n.parse().ok());
        let cycle = crate::env::var("BENCH_CYCLE").and_then(|n| n.parse().ok());
        Self {
            cycle,
            on: exit_after_first_frame
                || table.is_some()
                || fetch.is_some()
                || frame_target.is_some(),
            exit_after_first_frame,
            table,
            order: crate::env::var("BENCH_ORDER"),
            fetch,
            frame_target,
            next_report: 100_000,
            ..Default::default()
        }
    }

    pub(super) fn page_size() -> Option<usize> {
        crate::env::var("BENCH_PAGE").and_then(|n| n.parse().ok())
    }
}

impl DBreakApp {
    pub(super) fn bench_tick(&mut self, ctx: &egui::Context, cpu: Option<f32>) {
        if !self.bench.on || self.bench.done {
            return;
        }
        self.bench.frames += 1;
        ctx.request_repaint_after(std::time::Duration::from_millis(30));
        let waiting_for_rows = self.bench.fetch.is_some() && !self.bench.fetched;
        if let Some(n) = self.bench.frame_target
            && !waiting_for_rows
            && (self.bench.first_result || (self.bench.table.is_none() && self.bench.frames > 30))
        {
            self.frame_sample(ctx, n, cpu);
            return;
        }
        // Frame 1 is drawn and presented before the second `ui` call.
        if self.bench.exit_after_first_frame && self.bench.frames == 2 {
            eprintln!(
                "dbreak bench: first frame {} ms after start",
                since_start_ms()
            );
            self.bench.done = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if let Some((schema, name)) = self.bench.table.clone()
            && !self.bench.opened
            && !self.tables().is_empty()
        {
            self.bench.opened = true;
            self.open_table(schema, name);
            if let Some(col) = self.bench.order.clone()
                && let Some(i) = self.consoles[self.active].tabs.len().checked_sub(1)
            {
                if let Source::Table { order, .. } = &mut self.consoles[self.active].tabs[i].source
                {
                    *order = vec![(col, true)];
                }
                self.reload_page(i, 0);
            }
        }
        let ci = self.active;
        let Some(i) = self.consoles[ci].tabs.len().checked_sub(1) else {
            return;
        };
        let t = &self.consoles[ci].tabs[i];
        let Some(page) = t.page.as_ref() else {
            return;
        };
        if t.running {
            return;
        }
        let loaded = page.offset + page.rows.len();
        if !self.bench.first_result {
            self.bench.first_result = true;
            eprintln!(
                "dbreak bench: first result shown {} ms after start ({} rows on the page, total {}{}, worker {} ms)",
                since_start_ms(),
                page.rows.len(),
                page.total,
                if page.precise { "" } else { "+" },
                t.elapsed_ms
            );
        }
        if let Some(n) = self.bench.cycle {
            let k = self.bench.cycled;
            if k.is_multiple_of(25) || k == n {
                eprintln!(
                    "dbreak bench: cycle {k}/{n}, RSS {} KB",
                    rss_kb().unwrap_or(0)
                );
            }
            if k >= n {
                eprintln!("dbreak bench: cycles done (idle now, read the RSS and kill me)");
                self.bench.done = true;
                return;
            }
            self.bench.cycled += 1;
            if let Some((schema, name)) = self.bench.table.clone() {
                self.close_result(ci, i);
                self.prune_table_hosts();
                self.open_table(schema, name);
            }
            return;
        }
        let Some(target) = self.bench.fetch else {
            return;
        };
        let more = !page.precise || page.total > loaded;
        if loaded >= self.bench.next_report {
            eprintln!(
                "dbreak bench: {loaded} rows loaded {} ms after start",
                since_start_ms()
            );
            self.bench.next_report += 100_000;
        }
        if loaded >= target || !more {
            let bytes = page.rows.heap_bytes();
            eprintln!(
                "dbreak bench: done, {loaded} rows loaded {} ms after start (last page {:?}; idle now, read the RSS and kill me)",
                since_start_ms(),
                t.paging
            );
            eprintln!(
                "dbreak bench: row store {bytes} bytes on the heap = {} bytes per row (lanes {:?})",
                bytes / page.rows.len().max(1),
                page.rows.lane_kinds()
            );
            self.bench.fetched = true;
            self.bench.done = self.bench.frame_target.is_none();
            return;
        }
        self.consoles[ci].tabs[i].append_next = true;
        self.reload_page(i, loaded);
    }

    /// One `DBREAK_BENCH_FRAMES` sample (the previous frame's CPU time).
    fn frame_sample(&mut self, ctx: &egui::Context, n: usize, cpu: Option<f32>) {
        ctx.request_repaint();
        if self.bench.samples.is_empty()
            && self.bench.tree_off.is_none()
            && let Some(text) = crate::env::var("BENCH_FIND")
            && let Some(t) = self.consoles[self.active].tabs.last_mut()
            && t.find.is_none()
        {
            t.find = Some(table::Find {
                text,
                current: 0,
                focus: false,
                jump: false,
            });
        }
        if let Some(c) = cpu {
            self.bench.samples.push(c * 1000.0);
        }
        if self.bench.samples.len() < n {
            return;
        }
        let samples = std::mem::take(&mut self.bench.samples);
        match self.bench.tree_off.take() {
            None => {
                self.bench.tree_off = Some(samples);
                ctx.enable_accesskit();
            }
            Some(off) => {
                eprintln!(
                    "dbreak bench: frame CPU ms, AccessKit tree off: {}",
                    stats(off)
                );
                eprintln!(
                    "dbreak bench: frame CPU ms, AccessKit tree on:  {}",
                    stats(samples)
                );
                self.bench.done = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}

/// This process's resident set in KB (`ps`; bench runs only).
fn rss_kb() -> Option<u64> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

/// `mean … p50 … p95 … max …` of frame times in ms.
fn stats(mut v: Vec<f32>) -> String {
    v.sort_by(f32::total_cmp);
    let at = |q: f32| v[((v.len() - 1) as f32 * q).round() as usize];
    let mean = v.iter().sum::<f32>() / v.len() as f32;
    format!(
        "mean {mean:.2}, p50 {:.2}, p95 {:.2}, max {:.2} ({} frames)",
        at(0.5),
        at(0.95),
        at(1.0),
        v.len()
    )
}
