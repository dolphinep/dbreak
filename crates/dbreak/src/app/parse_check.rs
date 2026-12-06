//! X6: background parse check of the active console (`crate::parsecheck`)
//! → squiggles, gutter marks and Problems rows. Advisory only: nothing here
//! is consulted before a statement runs.

use std::hash::{Hash, Hasher};
use std::sync::mpsc;

use super::*;
use crate::parsecheck::Issue;

/// Quiet time after the last edit before a pass starts.
const DEBOUNCE: f64 = 0.4;

/// Results coming back from the parse threads: (console uid, key, issues).
pub(super) struct ParseChan {
    tx: mpsc::Sender<(u64, u64, Vec<Issue>)>,
    rx: mpsc::Receiver<(u64, u64, Vec<Issue>)>,
}

impl Default for ParseChan {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx }
    }
}

/// Per-console state.
#[derive(Default)]
pub(super) struct ParseState {
    /// Findings for the text whose key is `key`.
    pub issues: Vec<Issue>,
    /// Key of the text + flavour + caret line last seen / last checked.
    seen: u64,
    done: u64,
    due: Option<f64>,
}

fn key(text: &str, flavor: crate::format::Flavor, caret_line: usize) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    (flavor as u8).hash(&mut h);
    caret_line.hash(&mut h);
    h.finish()
}

impl DBreakApp {
    /// Every frame: collect finished passes, start a new one when the
    /// active console has been quiet for [`DEBOUNCE`].
    pub(super) fn parse_tick(&mut self, ctx: &egui::Context) {
        while let Ok((uid, k, issues)) = self.parse_chan.rx.try_recv() {
            if let Some(c) = self.consoles.iter_mut().find(|c| c.uid == uid)
                && c.parse.seen == k
            {
                c.parse.issues = issues;
                c.parse.done = k;
                ctx.request_repaint();
            }
        }
        let ci = self.active;
        let Some(c) = self.consoles.get(ci) else {
            return;
        };
        let flavor = self.flavor(ci);
        let caret = c.cursor.as_ref().map(|r| r.end);
        let caret_line = caret.map_or(0, |at| crate::parsecheck::line_of(&c.editor, at));
        let k = key(&c.editor, flavor, caret_line);
        let now = ctx.input(|i| i.time);
        let c = &mut self.consoles[ci];
        if k != c.parse.seen {
            c.parse.seen = k;
            c.parse.due = Some(now + DEBOUNCE);
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(DEBOUNCE + 0.02));
            return;
        }
        if c.parse.done == k || c.parse.due.is_some_and(|d| now < d) {
            return;
        }
        c.parse.due = None;
        c.parse.done = k;
        let text = c.editor.clone();
        let uid = c.uid;
        let tx = self.parse_chan.tx.clone();
        crate::logging::spawn("parse-check", move || {
            let issues = crate::parsecheck::check(&text, flavor, caret);
            tx.send((uid, k, issues))
                .log_warn("send parse-check result");
        });
    }
}

/// Squiggles under each finding and a gutter dot on its line (red =
/// error, faint = "unsupported by parser" note), the message after the
/// line end for errors.
pub(super) fn paint(
    ui: &egui::Ui,
    out: &egui::text_edit::TextEditOutput,
    text: &str,
    issues: &[Issue],
    p: &Palette,
) {
    if issues.is_empty() {
        return;
    }
    let painter = ui.painter();
    let rect_at = |byte: usize| {
        let b = byte.min(text.len());
        let chars = text[..b].chars().count();
        out.galley
            .pos_from_cursor(egui::text::CCursor::new(chars))
            .translate(out.galley_pos.to_vec2())
    };
    let mut said: Vec<usize> = Vec::new();
    for x in issues {
        let col = if x.unsupported {
            p.text_faint
        } else {
            p.danger
        };
        let end = if x.at.end > x.at.start {
            x.at.end
        } else {
            text[x.at.start.min(text.len())..]
                .chars()
                .next()
                .filter(|c| *c != '\n')
                .map_or(x.at.start, |c| x.at.start + c.len_utf8())
        };
        let a = rect_at(x.at.start);
        let b = rect_at(end);
        let x1 = if (b.center().y - a.center().y).abs() < 1.0 {
            b.left().max(a.left() + 6.0)
        } else {
            a.left() + 60.0
        };
        design_code::squiggle(painter, a.left(), x1, a.bottom() - 1.0, col);
        // Gutter dot at the left edge of the gutter.
        painter.circle_filled(egui::pos2(out.galley_pos.x - 38.0, a.center().y), 3.0, col);
        let ln = crate::parsecheck::line_of(text, x.at.start);
        if x.unsupported || said.contains(&ln) {
            continue;
        }
        said.push(ln);
        let line_end = text[x.at.start.min(text.len())..]
            .find('\n')
            .map_or(text.len(), |i| x.at.start + i);
        let e = rect_at(line_end);
        let msg: String = x.message.chars().take(70).collect();
        painter.text(
            egui::pos2(e.right() + S3, e.center().y),
            egui::Align2::LEFT_CENTER,
            msg,
            egui::FontId::proportional(FS_SMALL),
            col.gamma_multiply(0.8),
        );
    }
}
