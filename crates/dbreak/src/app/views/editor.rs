//! W4a: editor commands in the console — Format, comments, duplicate / move /
//! delete / join lines, extend selection, rename in statement, multi-caret,
//! the Edit menu and the read-only tint.
//!
//! The text model and every command live in `crate::editing` /
//! `crate::format` (pure, tested); this file maps them onto the egui
//! `TextEdit`: it reads the caret from the `TextEditState`, writes the new
//! text and caret back, and owns the extra carets (painted over the editor,
//! fed by key events consumed before the `TextEdit` sees them).

use std::ops::Range;

use egui::{Color32, Event, Key, Margin, RichText};

use super::*;
use crate::editing::{self, Sel};
use crate::format::{self as fmt, Flavor};
use crate::keymap::{self, Cmd};

/// The console editor's widget id (stable per console).
pub(super) fn editor_id(uid: u64) -> egui::Id {
    egui::Id::unique(("console_editor", uid))
}

/// Bytes of undo history an editor may keep: each undo point is a full copy
/// of the text, so a text keeps `UNDO_BUDGET / len` points, between
/// [`MIN_UNDOS`] and egui's own 100 (a 100 KB text keeps 40, 400 KB or more
/// keeps 10; up to 40 KB nothing changes).
pub(super) const UNDO_BUDGET: usize = 4 * 1024 * 1024;
pub(super) const MIN_UNDOS: usize = 10;
/// egui's default `max_undos`.
const EGUI_UNDOS: usize = 100;

/// Undo points a text of `len` bytes keeps.
pub(super) fn undo_limit(len: usize) -> usize {
    (UNDO_BUDGET / len.max(1)).clamp(MIN_UNDOS, EGUI_UNDOS)
}

/// Forget a `TextEdit`'s state: its cursor and its undo history (egui keeps
/// up to 100 full copies of the text per widget id until the id is removed).
pub(super) fn forget_text_edit(ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|d| {
        d.remove::<egui::text_edit::TextEditState>(id);
        d.remove::<usize>(undo_mark(id));
    });
}

/// Where [`limit_undo`] notes the `max_undos` it gave the editor `id`.
fn undo_mark(id: egui::Id) -> egui::Id {
    id.with("dbreak_undo_limit")
}

/// Call before showing the `TextEdit` `id`: as its text grows, its undo
/// history is limited to [`undo_limit`] points (a byte budget). The undoer
/// is rebuilt only when the limit falls (or doubles again after the text
/// shrank), and keeps its most recent points, so ⌘Z still undoes the
/// paste / load that made the text big.
pub(super) fn limit_undo(ctx: &egui::Context, id: egui::Id, text: &str) {
    let want = undo_limit(text.len());
    let mark = undo_mark(id);
    let has = ctx
        .data_mut(|d| d.get_temp::<usize>(mark))
        .unwrap_or(EGUI_UNDOS);
    if want == has || (want > has && want < has * 2) {
        return;
    }
    let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    let mut old = state.undoer();
    let mut at = (
        state.cursor.char_range().unwrap_or_default(),
        text.to_owned(),
    );
    // Walk back through the history (newest first), keeping `want` points.
    let mut kept = Vec::new();
    while kept.len() < want {
        let Some(prev) = old.undo(&at).cloned() else {
            break;
        };
        kept.push(prev.clone());
        at = prev;
    }
    let mut small = egui::util::undoer::Undoer::with_settings(egui::util::undoer::Settings {
        max_undos: want,
        ..Default::default()
    });
    for point in kept.iter().rev() {
        small.add_undo(point);
    }
    state.set_undoer(small);
    state.store(ctx, id);
    ctx.data_mut(|d| d.insert_temp(mark, want));
}

fn chars(text: &str, byte: usize) -> usize {
    text[..byte.min(text.len())].chars().count()
}

/// Commands in the console's Edit menu, in menu order (`None` = separator).
const EDIT_MENU: &[Option<Cmd>] = &[
    Some(Cmd::FormatStatement),
    Some(Cmd::FormatFile),
    None,
    Some(Cmd::LineComment),
    Some(Cmd::BlockComment),
    None,
    Some(Cmd::Duplicate),
    Some(Cmd::MoveLineUp),
    Some(Cmd::MoveLineDown),
    Some(Cmd::DeleteLine),
    Some(Cmd::JoinLines),
    None,
    Some(Cmd::ExpandSelection),
    Some(Cmd::ShrinkSelection),
    Some(Cmd::Rename),
    None,
    Some(Cmd::AddCaretBelow),
    Some(Cmd::AddCaretAbove),
    Some(Cmd::NextOccurrence),
];

/// Editor commands that take keys while the console editor has focus.
pub(super) const EDITOR_KEYS: &[Cmd] = &[
    Cmd::RecentStatements,
    Cmd::FormatFile,
    Cmd::FormatStatement,
    Cmd::BlockComment,
    Cmd::LineComment,
    Cmd::Duplicate,
    Cmd::MoveLineUp,
    Cmd::MoveLineDown,
    Cmd::DeleteLine,
    Cmd::JoinLines,
    Cmd::AddCaretBelow,
    Cmd::AddCaretAbove,
    Cmd::ExpandSelection,
    Cmd::ShrinkSelection,
    Cmd::Rename,
    Cmd::NextOccurrence,
    Cmd::InlineAi,
];

/// ⇧F6 in progress: the occurrences and the new name being typed.
pub(super) struct RenameState {
    pub uid: u64,
    pub ranges: Vec<Range<usize>>,
    pub name: String,
    pub buf: String,
    /// Text length when opened (the rename is dropped if the text changed).
    pub len: usize,
    pub focus: bool,
}

impl DBreakApp {
    pub(super) fn flavor(&self, ci: usize) -> Flavor {
        match self.console_source(ci).map(|si| self.sources[si].ds.kind) {
            Some(wsp::Kind::Mysql) => Flavor::Mysql,
            Some(wsp::Kind::Sqlite) => Flavor::Sqlite,
            _ => Flavor::Postgres,
        }
    }

    pub(super) fn format_options(&self, ci: usize) -> fmt::Options {
        fmt::Options {
            case: self.keyword_case,
            flavor: self.flavor(ci),
            ..Default::default()
        }
    }

    /// Caret / selection of console `ci` (byte offsets), from the widget.
    pub(super) fn editor_sel(&self, ctx: &egui::Context, ci: usize) -> Sel {
        let c = &self.consoles[ci];
        if let Some(state) = egui::text_edit::TextEditState::load(ctx, editor_id(c.uid))
            && let Some(r) = state.cursor.char_range()
        {
            return Sel::new(
                char_to_byte(&c.editor, r.secondary.index.0),
                char_to_byte(&c.editor, r.primary.index.0),
            );
        }
        match &c.cursor {
            Some(r) => Sel::new(r.start, r.end),
            None => Sel::caret(c.editor.len()),
        }
    }

    /// Put `text` into console `ci` and select the first placeholder group
    /// of `stops` (relative to `base`); repeated placeholders get extra
    /// carets (W4a), later groups wait for Tab.
    pub(super) fn enter_stops(
        &mut self,
        ctx: &egui::Context,
        ci: usize,
        text: String,
        base: usize,
        stops: Vec<Vec<Range<usize>>>,
    ) {
        let mut groups: Vec<Vec<Range<usize>>> = stops
            .into_iter()
            .map(|g| {
                g.into_iter()
                    .map(|r| base + r.start..base + r.end)
                    .collect()
            })
            .collect();
        if groups.is_empty() {
            let end = text.len();
            groups.push(std::iter::once(end..end).collect());
        }
        let first = groups.remove(0);
        let primary = first[0].clone();
        self.set_editor(ctx, ci, text, Sel::new(primary.start, primary.end));
        let c = &mut self.consoles[ci];
        c.carets = first[1..]
            .iter()
            .map(|r| Sel::new(r.start, r.end))
            .collect();
        c.stop_len = c.editor.len();
        c.stop_active = first;
        c.stops = groups;
    }

    /// Tab inside a snippet: move to the next placeholder group.
    pub(super) fn next_stop(&mut self, ctx: &egui::Context) {
        let ci = self.active;
        let c = &mut self.consoles[ci];
        let delta = c.editor.len() as isize - c.stop_len as isize;
        let active = std::mem::take(&mut c.stop_active);
        complete::shift_stops(&mut c.stops, &active, delta);
        let mut rest = std::mem::take(&mut c.stops);
        if rest.is_empty() {
            c.carets.clear();
            return;
        }
        let len = c.editor.len();
        for g in &mut rest {
            for r in g.iter_mut() {
                *r = r.start.min(len)..r.end.min(len);
            }
        }
        let text = c.editor.clone();
        self.enter_stops(ctx, ci, text, 0, rest);
    }

    /// Replace console `ci`'s text and put the caret / selection back.
    pub(super) fn set_editor(&mut self, ctx: &egui::Context, ci: usize, text: String, sel: Sel) {
        let c = &mut self.consoles[ci];
        let len = text.len();
        let fix = |p: usize| {
            let mut p = p.min(len);
            while !text.is_char_boundary(p) {
                p -= 1;
            }
            p
        };
        let sel = Sel::new(fix(sel.anchor), fix(sel.head));
        c.editor = text;
        c.cursor = Some(sel.range());
        c.completion = None;
        let id = editor_id(c.uid);
        let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(chars(&c.editor, sel.anchor)),
                egui::text::CCursor::new(chars(&c.editor, sel.head)),
            )));
        state.store(ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
    }

    /// Run an editor command on the active console (keys, Edit menu, palette).
    pub(super) fn editor_command(&mut self, ctx: &egui::Context, cmd: Cmd) {
        let ci = self.active;
        let sel = self.editor_sel(ctx, ci);
        let flavor = self.flavor(ci);
        let opts = self.format_options(ci);
        let text = self.consoles[ci].editor.clone();
        if !matches!(cmd, Cmd::ExpandSelection | Cmd::ShrinkSelection) {
            self.consoles[ci].expand_stack.clear();
        }
        let edit = match cmd {
            Cmd::LineComment => Some(editing::toggle_line_comment(&text, sel)),
            Cmd::BlockComment => Some(editing::toggle_block_comment(&text, sel, flavor)),
            Cmd::Duplicate => Some(editing::duplicate(&text, sel)),
            Cmd::MoveLineUp => Some(editing::move_lines(&text, sel, true)),
            Cmd::MoveLineDown => Some(editing::move_lines(&text, sel, false)),
            Cmd::DeleteLine => Some(editing::delete_lines(&text, sel)),
            Cmd::JoinLines => Some(editing::join_lines(&text, sel)),
            Cmd::ExpandSelection => {
                let next = editing::expand_selection(&text, sel);
                if next != sel {
                    self.consoles[ci].expand_stack.push(sel);
                }
                Some(editing::Edit { text, sel: next })
            }
            Cmd::ShrinkSelection => self.consoles[ci]
                .expand_stack
                .pop()
                .map(|prev| editing::Edit { text, sel: prev }),
            Cmd::FormatStatement => {
                let range = if sel.is_empty() {
                    sql::select_to_run(&text, sel.head, None)
                        .first()
                        .map(|s| s.range.clone())
                } else {
                    Some(sel.range())
                };
                range.map(|r| {
                    let (out, new) = fmt::format_range(&text, r, &opts);
                    editing::Edit {
                        text: out,
                        sel: Sel::caret(new.end),
                    }
                })
            }
            Cmd::FormatFile => {
                let mut out = fmt::format(&text, &opts);
                if text.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                let caret = out.len();
                Some(editing::Edit {
                    text: out,
                    sel: Sel::caret(caret),
                })
            }
            Cmd::Rename => {
                match editing::rename_targets(&text, sel.head, flavor) {
                    Some(t) if !t.ranges.is_empty() => {
                        self.rename = Some(RenameState {
                            uid: self.consoles[ci].uid,
                            buf: t.name.clone(),
                            name: t.name,
                            ranges: t.ranges,
                            len: text.len(),
                            focus: true,
                        });
                    }
                    _ => self.notify(ToastKind::Info, "rename: put the caret on a name"),
                }
                None
            }
            Cmd::AddCaretBelow | Cmd::AddCaretAbove | Cmd::NextOccurrence => {
                let mut all = vec![sel];
                all.extend(self.consoles[ci].carets.iter().copied());
                let all = match cmd {
                    Cmd::AddCaretBelow => editing::add_caret_vertical(&text, &all, true),
                    Cmd::AddCaretAbove => editing::add_caret_vertical(&text, &all, false),
                    _ => editing::add_next_occurrence(&text, &all),
                };
                self.set_carets(ctx, ci, text, all);
                None
            }
            Cmd::InlineAi => {
                self.inline_open(ctx, sel);
                None
            }
            Cmd::RecentStatements => {
                self.history.recent = Some(history::RecentPopup {
                    uid: self.consoles[ci].uid,
                    filter: String::new(),
                    sel: 0,
                    focus: true,
                });
                None
            }
            _ => None,
        };
        if let Some(e) = edit {
            if e.text != self.consoles[ci].editor {
                self.consoles[ci].carets.clear();
            }
            self.set_editor(ctx, ci, e.text, e.sel);
        }
    }

    /// Several carets: the last one is the widget's own, the rest are ours.
    fn set_carets(&mut self, ctx: &egui::Context, ci: usize, text: String, mut all: Vec<Sel>) {
        editing::normalize(&mut all);
        let primary = all.pop().unwrap_or_default();
        self.consoles[ci].carets = all;
        self.set_editor(ctx, ci, text, primary);
    }

    /// Editor keys of the registry, while the editor has focus.
    pub(super) fn editor_keys(&mut self, ctx: &egui::Context) {
        let km = keymap::of(ctx);
        let hits: Vec<Cmd> = ctx.input_mut(|i| {
            EDITOR_KEYS
                .iter()
                .copied()
                .filter(|c| km.consume(i, *c))
                .collect()
        });
        for cmd in hits {
            self.editor_command(ctx, cmd);
        }
    }

    /// With extra carets: typing, deleting and arrows go to every caret.
    /// Their events are taken before the `TextEdit` runs.
    pub(super) fn multi_caret_input(&mut self, ctx: &egui::Context) {
        let ci = self.active;
        let len = self.consoles[ci].editor.len();
        {
            let c = &mut self.consoles[ci];
            let text = &c.editor;
            c.carets.retain(|s| {
                s.anchor <= len
                    && s.head <= len
                    && text.is_char_boundary(s.anchor)
                    && text.is_char_boundary(s.head)
            });
        }
        if self.consoles[ci].carets.is_empty() {
            return;
        }
        let primary = self.editor_sel(ctx, ci);
        let mut sels: Vec<Sel> = self.consoles[ci].carets.clone();
        sels.push(primary);
        let mut text = self.consoles[ci].editor.clone();
        let mut touched = false;
        let mut single = false;
        ctx.input_mut(|i| {
            i.events.retain(|e| {
                let plain = |m: &Modifiers| !m.command && !m.ctrl && !m.alt && !m.mac_cmd;
                match e {
                    Event::Text(s) | Event::Paste(s) => {
                        (text, sels) = editing::insert_all(&text, &sels, s);
                        touched = true;
                        false
                    }
                    Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        let m = modifiers;
                        match key {
                            Key::Escape if m.is_none() => {
                                single = true;
                                false
                            }
                            Key::Backspace if plain(m) => {
                                (text, sels) = editing::backspace_all(&text, &sels);
                                touched = true;
                                false
                            }
                            Key::Delete if plain(m) => {
                                (text, sels) = editing::delete_all(&text, &sels);
                                touched = true;
                                false
                            }
                            Key::Enter if m.is_none() => {
                                (text, sels) = editing::insert_all(&text, &sels, "\n");
                                touched = true;
                                false
                            }
                            Key::Tab if m.is_none() => {
                                (text, sels) = editing::insert_all(&text, &sels, "\t");
                                touched = true;
                                false
                            }
                            Key::ArrowLeft
                            | Key::ArrowRight
                            | Key::ArrowUp
                            | Key::ArrowDown
                            | Key::Home
                            | Key::End
                                if plain(m) =>
                            {
                                let motion = match key {
                                    Key::ArrowLeft => editing::Motion::Left,
                                    Key::ArrowRight => editing::Motion::Right,
                                    Key::ArrowUp => editing::Motion::Up,
                                    Key::ArrowDown => editing::Motion::Down,
                                    Key::Home => editing::Motion::Home,
                                    _ => editing::Motion::End,
                                };
                                sels = editing::move_all(&text, &sels, motion, m.shift);
                                touched = true;
                                false
                            }
                            _ => true,
                        }
                    }
                    _ => true,
                }
            })
        });
        if single {
            self.consoles[ci].carets.clear();
            return;
        }
        if touched {
            self.consoles[ci].completion = None;
            self.set_carets(ctx, ci, text, sels);
        }
    }

    /// Red (or yolk while writes are open) for a console bound to a
    /// guarded source; None otherwise.
    pub(super) fn readonly_tint(&self, ci: usize) -> Option<Color32> {
        let si = self.console_source(ci)?;
        let s = &self.sources[si];
        if !s.ds.guarded() {
            return None;
        }
        Some(if s.writes_open() {
            crate::ui::tokens::active().yolk
        } else {
            crate::ui::tokens::active().danger
        })
    }

    /// The console header's Edit dropdown. X11: `label` false = the icon
    /// only (narrow console toolbars).
    pub(super) fn edit_menu(&mut self, ui: &mut egui::Ui, label: bool) {
        let mut pick: Option<Cmd> = None;
        let p = pal(ui);
        let text = if label {
            format!("{}  Edit", icon::PENCIL_SIMPLE_LINE)
        } else {
            icon::PENCIL_SIMPLE_LINE.to_owned()
        };
        ui.menu_button(RichText::new(text).color(p.text_dim), |ui| {
            pick = self.edit_menu_items(ui);
        })
        .response
        .on_hover_text("Edit: format, comment, duplicate, move lines, multi-caret…");
        if let Some(cmd) = pick {
            let ctx = ui.ctx().clone();
            self.editor_command(&ctx, cmd);
        }
    }

    /// The Edit menu's entries (the dropdown, or a submenu of the console's
    /// ⋯ menu); returns the command picked.
    pub(super) fn edit_menu_items(&mut self, ui: &mut egui::Ui) -> Option<Cmd> {
        let mut pick: Option<Cmd> = None;
        let p = pal(ui);
        ui.set_min_width(300.0);
        for item in EDIT_MENU {
            match item {
                None => {
                    ui.separator();
                }
                Some(cmd) => {
                    let d = keymap::def(*cmd);
                    if ui
                        .add(
                            egui::Button::new(d.label).shortcut_text(keymap::label(ui.ctx(), *cmd)),
                        )
                        .clicked()
                    {
                        pick = Some(*cmd);
                        ui.close();
                    }
                }
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Keywords").size(FS_SMALL).color(p.text_faint));
            for case in [
                fmt::KeywordCase::Upper,
                fmt::KeywordCase::Lower,
                fmt::KeywordCase::Keep,
            ] {
                ui.selectable_value(&mut self.keyword_case, case, case.label());
            }
        });
        pick
    }

    /// The ⇧F6 popup under the caret: new name + Enter.
    pub(super) fn rename_popup(&mut self, ctx: &egui::Context, at: egui::Rect) {
        let ci = self.active;
        let Some(r) = self.rename.as_mut() else {
            return;
        };
        if r.uid != self.consoles[ci].uid {
            return;
        }
        if r.len != self.consoles[ci].editor.len() {
            self.rename = None;
            return;
        }
        let mut apply = false;
        let mut cancel = false;
        let n = r.ranges.len();
        egui::Area::new(egui::Id::unique("rename_popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(at.left(), at.bottom() + 4.0))
            .show(ctx, |ui| {
                let p = pal(ui);
                egui::Frame::popup(ui.style())
                    .inner_margin(Margin::same(S2 as i8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("Rename {} · {n} in this statement", r.name))
                                .size(FS_SMALL)
                                .color(p.text_dim),
                        );
                        let te = ui.add(
                            egui::TextEdit::singleline(&mut r.buf)
                                .font(TextStyle::Monospace)
                                .desired_width(220.0),
                        );
                        if r.focus {
                            te.request_focus();
                            r.focus = false;
                        }
                        if te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            apply = true;
                        }
                        if ui.input(|i| i.key_pressed(Key::Escape)) {
                            cancel = true;
                        }
                        ui.label(
                            RichText::new("↵ rename · Esc cancel")
                                .size(FS_SMALL)
                                .color(p.text_faint),
                        );
                    });
            });
        if cancel {
            self.rename = None;
            ctx.memory_mut(|m| m.request_focus(editor_id(self.consoles[ci].uid)));
        } else if apply {
            let r = self.rename.take().expect("checked");
            let new = r.buf.trim().to_owned();
            if new.is_empty() || new == r.name {
                return;
            }
            let text = editing::apply_rename(&self.consoles[ci].editor, &r.ranges, &new);
            let first = r.ranges.iter().map(|x| x.start).min().unwrap_or(0);
            self.set_editor(ctx, ci, text, Sel::caret(first + new.len()));
            self.notify(
                ToastKind::Info,
                format!("renamed {} → {new} ({n}×)", r.name),
            );
        }
    }
}

/// Paint the extra carets / selections and the rename marks over the editor.
pub(super) fn paint_extras(
    ui: &egui::Ui,
    out: &egui::text_edit::TextEditOutput,
    text: &str,
    carets: &[Sel],
    marks: &[Range<usize>],
    p: &Palette,
) {
    let pos = |b: usize| {
        out.galley
            .pos_from_cursor(egui::text::CCursor::new(chars(text, b)))
            .translate(out.galley_pos.to_vec2())
    };
    let painter = ui.painter();
    let span = |a: usize, b: usize| -> Vec<egui::Rect> {
        let (ra, rb) = (pos(a), pos(b));
        let mut v = Vec::new();
        for row in &out.galley.rows {
            let rr = row.rect().translate(out.galley_pos.to_vec2());
            let y = rr.center().y;
            if y < ra.top() || y > rb.bottom() {
                continue;
            }
            let left = if ra.y_range().contains(y) {
                ra.left()
            } else {
                rr.left()
            };
            let right = if rb.y_range().contains(y) {
                rb.left()
            } else {
                rr.right() + 4.0
            };
            if right > left {
                v.push(egui::Rect::from_x_y_ranges(left..=right, rr.y_range()));
            }
        }
        v
    };
    for m in marks {
        for r in span(m.start, m.end) {
            painter.rect_filled(r, 2.0, p.yolk.gamma_multiply(0.25));
            painter.rect_stroke(
                r,
                2.0,
                egui::Stroke::new(1.0, p.yolk_text),
                egui::StrokeKind::Outside,
            );
        }
    }
    for s in carets {
        if !s.is_empty() {
            let r = s.range();
            for rect in span(r.start, r.end) {
                painter.rect_filled(rect, 0.0, ui.visuals().selection.bg_fill);
            }
        }
        let c = pos(s.head);
        painter.rect_filled(
            egui::Rect::from_min_size(c.min - egui::vec2(0.5, 0.0), egui::vec2(2.5, c.height())),
            0.0,
            p.accent_text,
        );
    }
}

#[cfg(feature = "demo")]
/// W4a demo text for `format`: one long line, mixed-case keywords.
const UGLY: &str = "-- top dishes per category, last 7 days\n\
SELECT m.category,m.name, count(o.id) AS orders, sum(o.qty*m.price) revenue,rank() over(partition by m.category order by count(o.id) desc) as rnk FROM menu m join orders o on o.menu_id=m.id and o.created_at>now()-interval '7 days' Where m.price between 40 and 200 and m.name not like 'test%' GROUP BY m.category,m.name having count(o.id)>2 ORDER BY m.category, rnk limit 20;\n";

#[cfg(feature = "demo")]
/// W4a demo text for `multicursor`.
const MULTI: &str = "select\n  name,\n  price,\n  category\nfrom menu\nwhere price > 80;\n";

impl DBreakApp {
    #[cfg(feature = "demo")]
    /// W4a demos: `format` (the same query before / after Format, side by
    /// side) and `multicursor` (three carets typing `m.` at once). Nothing
    /// runs against the database.
    pub(super) fn editor_demo(&mut self, ctx: &egui::Context, mode: &str) {
        match (mode, self.demo_state) {
            ("format", DemoStep::Start) if !self.tables().is_empty() => {
                let ci = self.active;
                self.consoles[ci].name = "before".into();
                self.set_editor(ctx, ci, UGLY.into(), Sel::caret(0));
                let src = self.consoles[ci].source.clone();
                self.push_console("after ⌥⇧⌘L".into(), UGLY.into(), src);
                let ci = self.active;
                self.set_editor(ctx, ci, UGLY.into(), Sel::caret(0));
                self.editor_command(ctx, Cmd::FormatFile);
                // Room for both: no side panel, tool window collapsed.
                self.side = None;
                self.tool_collapse = Some(None);
                self.demo_state = DemoStep::Step(7);
            }
            ("format", DemoStep::Step(7)) => {
                let uid = self.consoles[self.active].uid;
                if self.split_console_right(uid) {
                    self.demo_state = DemoStep::Step(8);
                }
                ctx.request_repaint();
            }
            ("format", DemoStep::Step(8..=13)) => {
                self.demo_state = self.demo_state.next();
                if self.demo_state == DemoStep::Step(14) {
                    self.demo_state = DemoStep::Ready;
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(80));
            }
            ("multicursor", DemoStep::Start) if !self.tables().is_empty() => {
                ctx.all_styles_mut(|s| s.visuals.text_cursor.blink = false);
                let ci = self.active;
                // Caret before `name`, then two more below (before price, category).
                let at = MULTI.find("name").unwrap_or(0);
                self.set_editor(ctx, ci, MULTI.into(), Sel::caret(at));
                self.editor_command(ctx, Cmd::AddCaretBelow);
                self.editor_command(ctx, Cmd::AddCaretBelow);
                let mut all = self.consoles[ci].carets.clone();
                all.push(self.editor_sel(ctx, ci));
                let (text, sels) = editing::insert_all(&self.consoles[ci].editor, &all, "m.");
                self.set_carets(ctx, ci, text, sels);
                self.demo_state = DemoStep::Step(7);
            }
            ("multicursor", DemoStep::Step(7..=12)) => {
                self.demo_state = self.demo_state.next();
                if self.demo_state == DemoStep::Step(13) {
                    self.demo_state = DemoStep::Ready;
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(80));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::text::CCursorRange;
    use egui::text_edit::TextEditState;

    fn undo_count(ctx: &egui::Context, id: egui::Id) -> usize {
        let u = TextEditState::load(ctx, id).expect("state").undoer();
        // Undoer exposes its size only through Debug.
        let dbg = format!("{u:?}");
        let n = dbg.split("undo count: ").nth(1).expect("debug format");
        n.split(',').next().unwrap().trim().parse().unwrap()
    }

    #[test]
    fn closing_an_editor_drops_its_undo_history() {
        let ctx = egui::Context::default();
        let id = editor_id(7);
        let mut st = TextEditState::default();
        let mut u = st.undoer();
        u.add_undo(&(CCursorRange::default(), "select 1".to_owned()));
        st.set_undoer(u);
        st.store(&ctx, id);
        assert!(TextEditState::load(&ctx, id).is_some());
        forget_text_edit(&ctx, id);
        assert!(TextEditState::load(&ctx, id).is_none());
    }

    #[test]
    fn undo_points_follow_a_byte_budget() {
        assert_eq!(undo_limit(0), 100);
        assert_eq!(undo_limit(40 * 1024), 100);
        assert_eq!(undo_limit(100 * 1024), 40);
        assert_eq!(undo_limit(400 * 1024), 10);
        assert_eq!(undo_limit(50 * 1024 * 1024), 10);
    }

    #[test]
    fn a_big_text_keeps_ten_undo_points_and_its_last_one() {
        let ctx = egui::Context::default();
        let id = editor_id(8);
        let small = "select 1".to_owned();
        let big = "x".repeat(UNDO_BUDGET / MIN_UNDOS + 1);
        let cur = CCursorRange::default();
        let mut st = TextEditState::default();
        let mut u = st.undoer();
        u.add_undo(&(cur, small.clone()));
        u.add_undo(&(cur, big.clone()));
        st.set_undoer(u);
        st.store(&ctx, id);

        // A small text is left alone.
        limit_undo(&ctx, id, &small);
        assert_eq!(undo_count(&ctx, id), 2);

        limit_undo(&ctx, id, &big);
        let mut u = TextEditState::load(&ctx, id).unwrap().undoer();
        // ⌘Z still goes back to the text before it grew.
        assert_eq!(
            u.clone().undo(&(cur, big.clone())).map(|s| s.1.len()),
            Some(small.len())
        );
        for i in 0..30 {
            u.add_undo(&(cur, format!("{big}{i}")));
        }
        let mut st = TextEditState::load(&ctx, id).unwrap();
        st.set_undoer(u);
        st.store(&ctx, id);
        assert_eq!(undo_count(&ctx, id), MIN_UNDOS);

        // Applied once: the next frame does not reset the history again.
        limit_undo(&ctx, id, &big);
        assert_eq!(undo_count(&ctx, id), MIN_UNDOS);
        forget_text_edit(&ctx, id);
        assert!(TextEditState::load(&ctx, id).is_none());
    }

    /// A 100 KB text keeps 40 points, the most recent ones: growing past
    /// the budget trims the oldest history, not all of it.
    #[test]
    fn a_medium_text_keeps_its_most_recent_points() {
        let ctx = egui::Context::default();
        let id = editor_id(9);
        let cur = CCursorRange::default();
        let base = "y".repeat(100 * 1024);
        let mut st = TextEditState::default();
        let mut u = st.undoer();
        for i in 0..60 {
            u.add_undo(&(cur, format!("{base}{i}")));
        }
        st.set_undoer(u);
        st.store(&ctx, id);
        let now = format!("{base}now");
        limit_undo(&ctx, id, &now);
        assert_eq!(undo_count(&ctx, id), 40);
        let mut u = TextEditState::load(&ctx, id).unwrap().undoer();
        assert_eq!(
            u.undo(&(cur, now.clone())).map(|s| s.1.clone()),
            Some(format!("{base}59")),
            "the newest point is kept"
        );
        // More points never go past the new limit, and the same size does
        // not rebuild the history on the next frames.
        for i in 0..20 {
            u.add_undo(&(cur, format!("{base}more{i}")));
        }
        let mut st = TextEditState::load(&ctx, id).unwrap();
        st.set_undoer(u);
        st.store(&ctx, id);
        limit_undo(&ctx, id, &now);
        assert_eq!(undo_count(&ctx, id), 40);
    }
}
