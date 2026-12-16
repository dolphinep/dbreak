//! X4: the DBML code pane of Design mode. The text and the diagram are two
//! views of one [`Design`]: typing re-parses (debounced) and replaces the
//! document when the code is clean; a canvas edit patches only the
//! statements it touched ([`print::patch`]), so comments and layout of the
//! rest survive. Errors stay in the text (squiggle, gutter dot, a faint
//! message at the line end) and in the Problems tab; while the code has
//! errors the diagram keeps the last good document.

use std::ops::Range;

use egui::{Color32, Margin, Pos2, RichText, Stroke, vec2};

use super::*;
use crate::erd::dbml::{self, Problem, lexer::Tok, map::SourceMap, print};
use crate::erd::design::Design;
use crate::ui::suggest_popup;
use dbreak_core::text::clip;

/// Typing pause before the text is parsed again.
pub(super) const DEBOUNCE: f64 = 0.15;

pub(super) struct CodePane {
    pub text: String,
    /// The design `text` describes (last parse or patch).
    base: Design,
    map: SourceMap,
    pub problems: Vec<Problem>,
    /// Edited at (seconds); parsed once [`DEBOUNCE`] has passed.
    dirty_at: Option<f64>,
    /// Caret (byte) the canvas last followed.
    synced: Option<usize>,
    suggest: Option<suggest_popup::State>,
    /// Put the caret here next frame (and scroll to it); `true` = focus.
    pub goto: Option<(Range<usize>, bool)>,
    /// Canvas edits made while the text has errors (they are not in it).
    pub stale: bool,
    /// Keep scrolling to this byte for a few frames (the first frame of a
    /// new pane has no content height yet).
    scroll_to: Option<(usize, u8)>,
}

impl CodePane {
    /// A pane showing `doc` as freshly printed DBML.
    pub fn from_design(doc: &Design) -> Self {
        let text = print::print(doc);
        let (parsed, m) = dbml::load(&text, doc);
        Self {
            problems: dbml::problems(&parsed, &m),
            text,
            base: doc.clone(),
            map: m.map,
            dirty_at: None,
            synced: None,
            suggest: None,
            goto: None,
            stale: false,
            scroll_to: None,
        }
    }

    /// A pane over `text` (a `.dbml` file). Returns the design it
    /// describes when it parses clean (`prev` keeps ids and positions).
    pub fn from_text(text: String, prev: &Design) -> (Self, Option<Design>) {
        let mut cp = Self {
            text,
            base: prev.clone(),
            map: SourceMap::default(),
            problems: Vec::new(),
            dirty_at: None,
            synced: None,
            suggest: None,
            goto: None,
            stale: false,
            scroll_to: None,
        };
        let d = cp.reparse(prev);
        (cp, d)
    }

    pub fn has_errors(&self) -> bool {
        self.problems.iter().any(|p| p.error)
    }

    /// Typing has paused long enough to parse.
    pub fn due(&self, now: f64) -> bool {
        self.dirty_at.is_some_and(|t| now - t >= DEBOUNCE)
    }

    pub fn dirty(&self) -> bool {
        self.dirty_at.is_some()
    }

    /// Parse the text. A clean parse returns the new design (and becomes
    /// the base); with errors the problems update and the design stays.
    pub fn reparse(&mut self, prev: &Design) -> Option<Design> {
        self.dirty_at = None;
        let (doc, m) = dbml::load(&self.text, prev);
        self.problems = dbml::problems(&doc, &m);
        self.map = m.map;
        if self.has_errors() {
            return None;
        }
        let mut d = m.design;
        d.sync_fks();
        self.stale = false;
        self.base = d.clone();
        Some(d)
    }

    /// Bring the text up to date with `doc` (a canvas edit, undo …):
    /// only the statements that changed are rewritten.
    pub fn follow(&mut self, doc: &Design) {
        if self.dirty_at.is_some() || *doc == self.base {
            return;
        }
        if self.has_errors() {
            self.stale = true;
            return;
        }
        let text = print::patch(&self.text, &self.map, &self.base, doc);
        if text != self.text {
            self.text = text;
            let (parsed, m) = dbml::load(&self.text, doc);
            self.problems = dbml::problems(&parsed, &m);
            self.map = m.map;
        }
        self.base = doc.clone();
    }

    /// Throw the text away and print `doc` (the stale banner's button).
    pub fn replace_with(&mut self, doc: &Design) {
        let goto = self.goto.take();
        *self = Self::from_design(doc);
        self.goto = goto;
    }

    /// Where table `id` is written (its header line).
    pub fn table_span(&self, id: u32) -> Option<Range<usize>> {
        self.map.table(id).map(|t| t.span.clone())
    }

    /// Where FK `fk` is written.
    pub fn fk_span(&self, fk: u32) -> Option<Range<usize>> {
        use crate::erd::dbml::map::RefAt;
        self.map.fk(fk).map(|r| match &r.at {
            RefAt::Standalone { span, .. } | RefAt::Inline { span, .. } => span.clone(),
        })
    }
}

/// What the pane asks of the canvas.
#[derive(Default)]
pub(super) struct PaneOut {
    /// The caret moved into a table block: select + centre it.
    pub table: Option<u32>,
    /// … or into a relation: select it.
    pub fk: Option<(u32, u32)>,
    /// "Replace code with the diagram" pressed.
    pub replace: bool,
    /// The text's scroll area (its state goes when the ERD tab closes).
    pub scroll: Option<egui::Id>,
}

pub(super) fn editor_id(uid: u64) -> egui::Id {
    egui::Id::unique(("dbml_code", uid))
}

/// The pane's body: header, stale banner, the editor.
pub(super) fn code_pane(
    ui: &mut egui::Ui,
    cp: &mut CodePane,
    doc: &Design,
    uid: u64,
    hl: Option<Range<usize>>,
    now: f64,
) -> PaneOut {
    let p = pal(ui);
    let mut out = PaneOut::default();
    let errors = cp.problems.iter().filter(|x| x.error).count();
    let warnings = cp.problems.len() - errors;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{}  DBML", icon::CODE))
                .strong()
                .color(p.text),
        );
        if errors > 0 {
            ui.label(
                RichText::new(format!(
                    "{}  {errors} error{}",
                    icon::WARNING_CIRCLE,
                    if errors == 1 { "" } else { "s" }
                ))
                .size(FS_SMALL)
                .color(p.danger),
            );
        }
        if warnings > 0 {
            ui.label(
                RichText::new(format!("{}  {warnings}", icon::WARNING))
                    .size(FS_SMALL)
                    .color(p.yolk_text),
            );
        }
        if errors == 0 && warnings == 0 {
            ui.label(
                RichText::new(format!("{}  in sync", icon::CHECK))
                    .size(FS_SMALL)
                    .color(p.text_faint),
            );
        }
    });
    if cp.stale {
        egui::Frame::new()
            .fill(p.warning_bg)
            .corner_radius(4.0)
            .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("The code has errors, so diagram edits are not in it yet.")
                        .size(FS_SMALL)
                        .color(p.text),
                );
                if ui
                    .small_button("Replace code with the diagram")
                    .on_hover_text("prints the diagram as DBML (comments are lost)")
                    .clicked()
                {
                    out.replace = true;
                }
            });
    }
    ui.add_space(S1);

    let ctx = ui.ctx().clone();
    let id = editor_id(uid);
    let focused = ctx.memory(|m| m.has_focus(id));
    // The suggestion popup takes its keys before the widget sees them.
    let accept = if focused {
        suggest_popup::keys(&ctx, &mut cp.suggest)
    } else {
        None
    };
    let forced = focused && crate::keymap::take(&ctx, crate::keymap::Cmd::Complete);
    let mut edited = false;
    if let Some(item) = &accept {
        table::accept_into(&ctx, id, &mut cp.text, item);
        cp.suggest = None;
        edited = true;
    }
    let goto = cp.goto.take();
    if let Some((g, focus)) = &goto {
        let mut state = egui::text_edit::TextEditState::load(&ctx, id).unwrap_or_default();
        let ch = |x: usize| cp.text[..cp.text.floor_char_boundary(x)].chars().count();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(ch(g.start)),
            )));
        state.store(&ctx, id);
        if *focus {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        cp.synced = Some(g.start);
        cp.scroll_to = Some((g.start, 4));
    }

    let font = crate::ui::tokens::editor_font();
    let gutter = 44.0;
    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
        let mut job = highlight(text.as_str(), font.clone(), pal(ui));
        job.wrap.max_width = wrap_width;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    editor::limit_undo(&ctx, id, &cp.text);
    let shown = egui::ScrollArea::vertical()
        .id_salt(("dbml_scroll", uid))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let tint_slot = ui.painter().add(egui::Shape::Noop);
            let o = ui
                .horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(gutter);
                    egui::TextEdit::multiline(&mut cp.text)
                        .id(id)
                        .code_editor()
                        .frame(egui::Frame::NONE)
                        .margin(Margin::symmetric(S1 as i8, S2 as i8))
                        .desired_width(f32::INFINITY)
                        .desired_rows(30)
                        .lock_focus(true)
                        .layouter(&mut layouter)
                        .show(ui)
                })
                .inner;
            let text = &cp.text;
            // Spans in `cp.problems`, `cp.map` and `hl` come from the last
            // parse and may be stale after this frame's edit: every offset is
            // snapped down to a char boundary of the current text (S5b #49).
            let char_of = |b: usize| text[..text.floor_char_boundary(b)].chars().count();
            let row_rect = |b: usize| {
                o.galley
                    .pos_from_cursor(egui::text::CCursor::new(char_of(b)))
                    .translate(o.galley_pos.to_vec2())
            };
            if let Some((at, n)) = cp.scroll_to {
                ui.scroll_to_rect_animation(
                    row_rect(at),
                    Some(egui::Align::Center),
                    egui::style::ScrollAnimation::none(),
                );
                cp.scroll_to = n.checked_sub(1).filter(|n| *n > 0).map(|n| (at, n));
                ui.ctx().request_repaint();
            }
            // The block of what is selected on the canvas.
            if let Some(h) = &hl {
                let (a, b) = (row_rect(h.start), row_rect(h.end));
                let full = ui.clip_rect();
                let r = egui::Rect::from_x_y_ranges(
                    (o.galley_pos.x - S1)..=full.right(),
                    (a.top() - 1.0)..=(b.bottom() + 1.0),
                );
                ui.painter().set(
                    tint_slot,
                    egui::Shape::rect_filled(r, 2.0, p.accent.gamma_multiply(0.08)),
                );
                let bar = egui::Rect::from_x_y_ranges(
                    (o.galley_pos.x - S1 - 2.0)..=(o.galley_pos.x - S1),
                    (a.top() - 1.0)..=(b.bottom() + 1.0),
                );
                ui.painter().rect_filled(bar, 0.0, p.accent);
            }
            // Line numbers; a dot on lines with a problem.
            let painter = ui.painter();
            let num_font = egui::FontId::monospace(FS_SMALL);
            let bad: Vec<(usize, bool)> = cp
                .problems
                .iter()
                .map(|x| (dbml::line_col(text, x.span.start).0, x.error))
                .collect();
            let mut line = 1usize;
            let mut start_of_line = true;
            for row in &o.galley.rows {
                if start_of_line {
                    let y = o.galley_pos.y + row.pos.y + row.rect().height() * 0.5;
                    painter.text(
                        egui::pos2(o.galley_pos.x - S2 - S1, y),
                        egui::Align2::RIGHT_CENTER,
                        line.to_string(),
                        num_font.clone(),
                        p.text_faint,
                    );
                    if let Some(&(_, err)) = bad.iter().find(|(l, _)| *l == line) {
                        painter.circle_filled(
                            egui::pos2(o.galley_pos.x - gutter + 6.0, y),
                            3.0,
                            if err { p.danger } else { p.yolk_text },
                        );
                    }
                }
                start_of_line = row.ends_with_newline;
                if row.ends_with_newline {
                    line += 1;
                }
            }
            // Squiggles under each problem + its message after the line.
            let mut said: Vec<usize> = Vec::new();
            for x in &cp.problems {
                let col = if x.error { p.danger } else { p.yolk_text };
                let start = text.floor_char_boundary(x.span.start);
                let end = if x.span.end > start {
                    text.floor_char_boundary(x.span.end)
                } else {
                    // An empty span marks the next char (or the line end).
                    text[start..]
                        .chars()
                        .next()
                        .filter(|c| *c != '\n')
                        .map_or(start, |c| start + c.len_utf8())
                };
                let a = row_rect(start);
                let b = row_rect(end);
                let x1 = if (b.center().y - a.center().y).abs() < 1.0 {
                    b.left().max(a.left() + 6.0)
                } else {
                    a.left() + 60.0
                };
                squiggle(painter, a.left(), x1, a.bottom() - 1.0, col);
                let ln = dbml::line_col(text, start).0;
                if said.contains(&ln) {
                    continue;
                }
                said.push(ln);
                let line_end = text[start..].find('\n').map_or(text.len(), |i| start + i);
                let e = row_rect(line_end);
                painter.text(
                    egui::pos2(e.right() + S3, e.center().y),
                    egui::Align2::LEFT_CENTER,
                    clip(&x.message, 70),
                    egui::FontId::proportional(FS_SMALL),
                    col.gamma_multiply(0.8),
                );
            }
            o
        });
    out.scroll = Some(shown.id);
    let output = shown.inner;

    edited |= output.response.changed();
    let caret = output.cursor_range.map(|r| {
        let c = r.as_sorted_char_range();
        char_to_byte(&cp.text, c.end.0)
    });
    if edited {
        cp.dirty_at = Some(now);
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(DEBOUNCE + 0.01));
    }
    // Suggestions: refresh on every edit (and on ⌃Space), close when the
    // caret moves without one.
    if let Some(c) = caret
        && output.response.has_focus()
    {
        if (edited && accept.is_none()) || forced {
            let snips = crate::snippets::items(
                &cp.text,
                c,
                crate::snippets::Scope::Dbml,
                &crate::snippets::active(),
            );
            cp.suggest = crate::snippets::merge_into(
                dbml::complete::suggest(&cp.text, c, doc, forced),
                snips,
            )
            .filter(|s| !s.items.is_empty())
            .map(suggest_popup::State::new);
        } else if cp.synced != Some(c) && !edited {
            cp.suggest = None;
        }
    } else if !focused {
        cp.suggest = None;
    }
    if let (Some(st), Some(r)) = (cp.suggest.as_mut(), output.cursor_range) {
        let at = output.galley_pos
            + output
                .galley
                .pos_from_cursor(r.primary)
                .left_bottom()
                .to_vec2()
            + vec2(0.0, 4.0);
        if let Some(item) = suggest_popup::show(&ctx, id.with("suggest"), at, st) {
            cp.suggest = None;
            table::accept_into(&ctx, id, &mut cp.text, &item);
            cp.dirty_at = Some(now);
            ctx.memory_mut(|m| m.request_focus(id));
        }
    }
    // Cursor sync: the canvas follows the caret into a block.
    if let Some(c) = caret
        && output.response.has_focus()
        && cp.synced != Some(c)
    {
        cp.synced = Some(c);
        if let Some(fk) = cp.map.fk_at(c) {
            out.fk = Some(fk);
        } else if let Some(t) = cp.map.table_at(c) {
            out.table = Some(t);
        }
    }
    out
}

/// A wavy underline from `x0` to `x1` at `y`.
pub(super) fn squiggle(painter: &egui::Painter, x0: f32, x1: f32, y: f32, col: Color32) {
    let step = 2.0;
    let mut pts: Vec<Pos2> = Vec::new();
    let mut x = x0;
    let mut up = false;
    while x <= x1 {
        pts.push(egui::pos2(x, if up { y - 1.5 } else { y + 1.0 }));
        up = !up;
        x += step;
    }
    if pts.len() >= 2 {
        painter.add(egui::Shape::line(pts, Stroke::new(1.0, col)));
    }
}

/// Statement words coloured as keywords at the start of a line.
const STATEMENTS: &[&str] = &[
    "table",
    "tablepartial",
    "ref",
    "enum",
    "tablegroup",
    "project",
    "note",
    "indexes",
    "checks",
    "records",
];

/// DBML highlighting from the lexer's tokens: statement words, column
/// types (the second word of a line), settings inside `[...]`, strings,
/// `` `expressions` ``, numbers / colours, relation operators, comments
/// (the gaps the lexer skips).
pub(super) fn highlight(text: &str, font: egui::FontId, p: &Palette) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let syn = &p.syntax;
    let fmt = |c: Color32| TextFormat {
        font_id: font.clone(),
        color: c,
        ..Default::default()
    };
    let comment = TextFormat {
        italics: true,
        ..fmt(syn.comment)
    };
    let mut job = LayoutJob::default();
    // A gap between tokens: whitespace, maybe a comment.
    let gap = |job: &mut LayoutJob, s: &str| {
        if s.is_empty() {
            return;
        }
        let at = [s.find("//"), s.find("/*")].into_iter().flatten().min();
        match at {
            Some(i) => {
                if i > 0 {
                    job.append(&s[..i], 0.0, fmt(p.text));
                }
                job.append(&s[i..], 0.0, comment.clone());
            }
            None => job.append(s, 0.0, fmt(p.text)),
        }
    };
    let mut pos = 0;
    let mut depth = 0i32;
    // Tokens since the line start, and whether the first was a statement.
    let mut nth = 0usize;
    let mut statement = false;
    for t in dbml::lexer::lex(text) {
        if t.span.start < pos {
            continue;
        }
        gap(&mut job, &text[pos..t.span.start]);
        let s = &text[t.span.clone()];
        let c = match t.kind {
            Tok::Newline => {
                nth = 0;
                statement = false;
                job.append(s, 0.0, fmt(p.text));
                pos = t.span.end;
                continue;
            }
            Tok::LBracket => {
                depth += 1;
                syn.operator
            }
            Tok::RBracket => {
                depth -= 1;
                syn.operator
            }
            Tok::Ident if depth > 0 => syn.parameter,
            Tok::Ident if nth == 0 && STATEMENTS.contains(&s.to_ascii_lowercase().as_str()) => {
                statement = true;
                syn.keyword
            }
            Tok::Ident if s.eq_ignore_ascii_case("as") => syn.keyword,
            Tok::Ident | Tok::QuotedIdent if nth == 1 && !statement => syn.ty,
            Tok::Ident | Tok::QuotedIdent => syn.identifier,
            Tok::Str | Tok::TripleStr => syn.string,
            Tok::Expr => syn.function,
            Tok::Number | Tok::Color => syn.number,
            Tok::Lt | Tok::Gt | Tok::LtGt | Tok::Dash | Tok::Colon => syn.operator,
            Tok::Unknown => syn.error,
            _ => p.text,
        };
        if depth == 0 || t.kind == Tok::LBracket {
            nth += 1;
        }
        job.append(s, 0.0, fmt(c));
        pos = t.span.end;
    }
    gap(&mut job, &text[pos.min(text.len())..]);
    job
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::Engine;

    fn sample() -> Design {
        let src = "Table customers {\n  id int [pk]\n}\n\nTable orders {\n  id int [pk]\n  customer_id int [ref: > customers.id]\n}\n";
        let (_, m) = dbml::load(src, &Design::new("t", Engine::Postgres, "public"));
        m.design
    }

    #[test]
    fn highlight_keeps_every_byte() {
        let src = "// top\nTable \"a b\" as A [headercolor: #fff] {\n  id int [pk, note: 'x'] /* c */\n}\nRef: A.id < b.a_id\n";
        let job = highlight(
            src,
            egui::FontId::monospace(12.0),
            crate::ui::tokens::active(),
        );
        assert_eq!(job.text, src);
    }

    #[test]
    fn typing_then_canvas_edit_round_trips_through_the_pane() {
        let d = sample();
        let mut cp = CodePane::from_design(&d);
        assert!(!cp.has_errors(), "{:?}", cp.problems);
        // Typing: a comment and a new column.
        cp.text = cp.text.replace(
            "Table orders {",
            "// orders placed by customers\nTable orders {\n  note_text text",
        );
        cp.dirty_at = Some(0.0);
        assert!(cp.due(1.0));
        let d2 = cp.reparse(&d).expect("clean");
        let orders = d2.table_named("orders").expect("orders");
        assert!(orders.columns.iter().any(|c| c.name == "note_text"));
        // A canvas edit: rename a column; the comment survives.
        let mut d3 = d2.clone();
        let o = d3.table_named_mut("orders").expect("o");
        o.columns
            .iter_mut()
            .find(|c| c.name == "note_text")
            .expect("c")
            .name = "memo".into();
        cp.follow(&d3);
        assert!(
            cp.text.contains("// orders placed by customers"),
            "{}",
            cp.text
        );
        assert!(cp.text.contains("memo"), "{}", cp.text);
        assert!(!cp.text.contains("note_text"), "{}", cp.text);
    }

    #[test]
    fn errors_keep_the_design_and_mark_canvas_edits_stale() {
        let d = sample();
        let mut cp = CodePane::from_design(&d);
        cp.text.push_str("\nTable broken {\n  id\n}\n");
        assert!(cp.reparse(&d).is_none());
        assert!(cp.has_errors());
        let mut d2 = d.clone();
        d2.tables[0].name = "clients".into();
        cp.follow(&d2);
        assert!(cp.stale);
        cp.replace_with(&d2);
        assert!(!cp.stale && !cp.has_errors());
        assert!(cp.text.contains("Table clients"), "{}", cp.text);
    }

    #[test]
    fn caret_maps_to_table_and_relation() {
        let d = sample();
        let cp = CodePane::from_design(&d);
        let orders = d.table_named("orders").expect("o").id;
        let at = cp.text.find("Table orders").expect("block") + 3;
        assert_eq!(cp.map.table_at(at), Some(orders));
        let fk = d.tables.iter().find(|t| t.id == orders).expect("o").fks[0].id;
        let span = cp.fk_span(fk).expect("ref written");
        assert_eq!(cp.map.fk_at(span.start), Some((orders, fk)));
    }
}
