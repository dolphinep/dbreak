//! X8: benchmark switches used by `BENCHMARKS.md`. All off unless set; they
//! report on stderr (`dbreak bench: …`) and never write files.
//!
//! - `DBREAK_EXIT_AFTER_FIRST_FRAME=1`: quit once the first frame has been
//!   presented (launch time with `hyperfine`).
//! - `DBREAK_BENCH_TABLE=schema.table`: open that table once the schema is
//!   loaded (explorer paging, `LIMIT page + 1`).
//! - `DBREAK_BENCH_PAGE=n`: page size for the run.
//! - `DBREAK_BENCH_FETCH=n`: press Fetch more on the first result until `n`
//!   rows are loaded (or there are no more), then stay open idle so the
//!   caller can read the process RSS and kill it.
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

#[derive(Default)]
pub(super) struct Bench {
    on: bool,
    exit_after_first_frame: bool,
    table: Option<(String, String)>,
    fetch: Option<usize>,
    frames: u32,
    opened: bool,
    first_result: bool,
    next_report: usize,
    done: bool,
}

impl Bench {
    pub(super) fn from_env() -> Self {
        let exit_after_first_frame = crate::env::var_os("EXIT_AFTER_FIRST_FRAME").is_some();
        let table = crate::env::var("BENCH_TABLE").map(|t| match t.split_once('.') {
            Some((s, n)) => (s.to_owned(), n.to_owned()),
            None => ("public".to_owned(), t),
        });
        let fetch = crate::env::var("BENCH_FETCH").and_then(|n| n.parse().ok());
        Self {
            on: exit_after_first_frame || table.is_some() || fetch.is_some(),
            exit_after_first_frame,
            table,
            fetch,
            next_report: 100_000,
            ..Default::default()
        }
    }

    pub(super) fn page_size() -> Option<usize> {
        crate::env::var("BENCH_PAGE").and_then(|n| n.parse().ok())
    }
}

impl DBreakApp {
    pub(super) fn bench_tick(&mut self, ctx: &egui::Context) {
        if !self.bench.on || self.bench.done {
            return;
        }
        self.bench.frames += 1;
        ctx.request_repaint_after(std::time::Duration::from_millis(30));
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
            eprintln!(
                "dbreak bench: done, {loaded} rows loaded {} ms after start (idle now; read the RSS and kill me)",
                since_start_ms()
            );
            self.bench.done = true;
            return;
        }
        self.consoles[ci].tabs[i].append_next = true;
        self.reload_page(i, loaded);
    }
}
