//! The console view: toolbar, editor, completion, parameters and the
//! statement-chain error panel.

use super::*;

/// X11: height of the console toolbar row.
const CONSOLE_ROW_H: f32 = 28.0;

/// X11: the console toolbar's key hints at one collapse level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hints {
    /// "⌘↵ run · ⌃Space complete · :name parameter" when they fit after
    /// the chips, else the `?` button.
    Keys,
    /// The `?` button (the hints in its tooltip) when it fits.
    Help,
    None,
}

/// X11: what the console toolbar row shows at one collapse level. Level 0
/// is the wide row; each level gives up one more thing, in this order:
/// 1. the key hints become the `?` button,
/// 2. the session / read-only / transaction chips lose their words (icon,
///    words in the tooltip),
/// 3. the `?` goes; Explain, Commit, Rollback and Edit lose their labels and
///    Auto | Manual becomes one button that flips the mode,
/// 4. New console, Results in editor, Edit and Explain analyze move into
///    the ⋯ menu; the source picker narrows,
/// 5. Explain moves into ⋯ too; the source picker narrows again,
///
/// leaving Run, Stop, Auto / Manual, ⋯, the source picker and the chips;
/// after that the source picker and the chips wrap onto a second row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ConsoleBar {
    pub hints: Hints,
    pub chip_text: bool,
    pub run: shell::RunBar,
    pub tools_in_row: bool,
    pub combo_w: f32,
}

impl ConsoleBar {
    pub const LEVELS: usize = 6;

    pub fn at(level: usize) -> Self {
        Self {
            hints: match level {
                0 => Hints::Keys,
                1 | 2 => Hints::Help,
                _ => Hints::None,
            },
            chip_text: level < 2,
            run: shell::RunBar {
                labels: level < 3,
                explain_in_row: level < 5,
                analyze_in_row: level < 4,
            },
            tools_in_row: level < 4,
            combo_w: match level {
                0..=3 => 150.0,
                4 => 120.0,
                _ => 96.0,
            },
        }
    }
}

/// What `editor_pre_keys` took before the TextEdit ran.
struct EditorKeys {
    /// The completion popup was asked for (⌃Space or the demo).
    forced: bool,
    /// A completion item was accepted this frame.
    accepted: bool,
    /// The "complete" demo keeps the popup open.
    demo_forced: bool,
    /// ⌘-click: the selection before the click, to keep as an extra caret.
    click_old: Option<crate::editing::Sel>,
}

/// Statements waiting for their `:name` values, and the console (and its
/// data source) they were run in.
#[derive(Clone)]
pub(super) struct ParamPrompt {
    pub console: u64,
    pub source: String,
    pub statements: Vec<sql::Statement>,
}

impl DBreakApp {
    pub(super) fn param_window(&mut self, ctx: &egui::Context) {
        let Some(ParamPrompt {
            console,
            source,
            statements,
        }) = self.param_prompt.clone()
        else {
            return;
        };
        let f = self.flavor(self.active);
        let mut names: Vec<String> = Vec::new();
        for st in &statements {
            for n in sql::parameters(f, &st.text) {
                if !names.contains(&n) {
                    names.push(n);
                }
            }
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        let mut run = false;
        let mut cancel = false;
        // X1 dialog: the first value has the keyboard when it opens, Tab
        // walks the values, Enter runs, Esc cancels.
        let shown = crate::ui::dialog::modal(
            ctx,
            "params",
            icon::BRACKETS_CURLY,
            "Parameters",
            crate::ui::dialog::W_S,
            false,
            |ui| {
                ui.label(
                    RichText::new("Values are inserted as quoted literals.").color(p.text_dim),
                );
                ui.add_space(S2);
                egui::Grid::new("params")
                    .num_columns(2)
                    .spacing([S3, S2])
                    .show(ui, |ui| {
                        for (i, n) in names.iter().enumerate() {
                            ui.label(
                                RichText::new(format!(":{n}"))
                                    .monospace()
                                    .color(p.accent_text),
                            );
                            let v = self.param_values.entry(n.clone()).or_default();
                            let r = ui.add(egui::TextEdit::singleline(v).desired_width(260.0));
                            if i == 0 {
                                crate::ui::dialog::autofocus(ui, &r);
                            }
                            ui.end_row();
                        }
                    });
                if crate::ui::dialog::confirm_key(ui, false) {
                    run = true;
                }
                crate::ui::dialog::footer(ui, |ui| {
                    if crate::ui::dialog::primary(ui, "Run", true, false).clicked() {
                        run = true;
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        cancel = true;
                    }
                });
            },
        );
        cancel |= shown.cancel;
        if cancel {
            self.param_prompt = None;
        }
        if run {
            self.param_prompt = None;
            // Review M6: they run where they were asked for, or not at all.
            let Some(ci) = self
                .find_console(console)
                .filter(|&ci| self.consoles[ci].source == source)
            else {
                self.notify(
                    ToastKind::Error,
                    "not run: its console was closed or moved to another data source",
                );
                return;
            };
            self.active = ci;
            let d = self.dialect();
            let bound: Vec<sql::Statement> = statements
                .into_iter()
                .map(|st| sql::Statement {
                    // Engines with bind parameters keep `:name` until sent.
                    text: if d.binds_parameters() {
                        st.text
                    } else {
                        sql::bind_parameters_with(d.flavor(), &st.text, &self.param_values, |v| {
                            d.literal(v)
                        })
                    },
                    range: st.range,
                })
                .collect();
            self.run_bound(bound);
        }
    }

    /// One console tab: small toolbar, the editor (with line numbers and the
    /// completion popup), the chain error prompt and results-in-editor.
    /// Returns true while its editor has keyboard focus.
    pub(super) fn console_view(&mut self, ui: &mut egui::Ui) -> bool {
        let uid = self.consoles[self.active].uid;
        // W4a: a console on a guarded source is tinted (and gets a border).
        let tint = self.readonly_tint(self.active);
        if let Some(t) = tint {
            ui.painter().rect_filled(
                ui.max_rect(),
                0.0,
                t.gamma_multiply(if ui.visuals().dark_mode { 0.07 } else { 0.06 }),
            );
        }
        self.console_toolbar(ui, uid);
        let editor_id = editor::editor_id(uid);
        let keys = self.editor_pre_keys(ui, editor_id);
        let (inline_panel, editor_h) = self.editor_height(ui);
        let output = self.editor_area(ui, uid, editor_id, editor_h);
        let (has_focus, caret_rect) = self.after_editor(ui, &output, keys.click_old);
        self.console_panels(ui, inline_panel);
        self.completion_pass(ui, &output, editor_id, has_focus, &keys, caret_rect);
        if let Some(at) = self.consoles[self.active].caret_rect {
            let ctx = ui.ctx().clone();
            self.rename_popup(&ctx, at);
            self.recent_popup(&ctx, at);
            self.inline_popup(&ctx, at);
        }
        if let Some(t) = tint {
            let r = ui.max_rect();
            ui.painter().rect_filled(
                egui::Rect::from_min_max(r.left_top(), egui::pos2(r.left() + 3.0, r.bottom())),
                0.0,
                t,
            );
        }
        has_focus
    }

    /// The console toolbar row (X11: fits its leaf at any width) and the
    /// line under it; its actions are applied at once.
    fn console_toolbar(&mut self, ui: &mut egui::Ui, uid: u64) {
        let p = pal(ui);
        let mut acts: Vec<ConsoleAction> = Vec::new();
        egui::Frame::new()
            .fill(p.bg)
            .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
            .show(ui, |ui| {
                // X11: the row fits its leaf at any width: key hints go
                // first, then chip texts, then labels, then the console
                // tools move into ⋯, and only then the source picker and
                // chips wrap onto a second row ([`ConsoleBar::at`]).
                let slim = self.top_bar == appearance::TopBar::Slim;
                // The source is named by its index (the combo has a fixed
                // width per level, so the name's text never changes the row).
                let c = &self.consoles[self.active];
                let si = self.console_source(self.active);
                let sig = egui::Id::unique((
                    slim,
                    c.in_tx,
                    c.connected,
                    c.connecting,
                    self.tx_mode == TxMode::Auto,
                    si.map(|i| (i, self.sources[i].ds.guarded())),
                ))
                .value();
                let row_id = egui::Id::unique("console_toolbar");
                crate::ui::fit::row(
                    ui,
                    row_id,
                    sig,
                    ConsoleBar::LEVELS,
                    CONSOLE_ROW_H,
                    crate::ui::fit::Place::Follow,
                    |ui, side, fit| {
                        use crate::keymap::Cmd;
                        let bar = ConsoleBar::at(fit.level);
                        match side {
                            crate::ui::fit::Side::Left => {
                                // X2 slim top bar: Run / Explain / Auto-Manual live here.
                                if slim {
                                    self.run_controls(ui, bar.run);
                                    w::vsep(ui);
                                }
                                if bar.tools_in_row {
                                    if w::icon_button(
                                        ui,
                                        icon::PLUS,
                                        &crate::keymap::hint(
                                            ui.ctx(),
                                            "New console: its own connection and transaction",
                                            Cmd::NewConsole,
                                        ),
                                    )
                                    .clicked()
                                    {
                                        acts.push(ConsoleAction::NewConsole);
                                    }
                                    w::icon_toggle(
                                        ui,
                                        &mut self.results_in_editor,
                                        icon::NOTEBOOK,
                                        "Results in editor: each statement's result under the text, 8 rows each",
                                    );
                                    self.edit_menu(ui, bar.run.labels);
                                } else {
                                    self.console_more_menu(ui, bar, slim, &mut acts);
                                }
                            }
                            crate::ui::fit::Side::Right => {
                                if !fit.wrap {
                                    w::vsep(ui);
                                }
                                let current = self.consoles[self.active].source.clone();
                                if let Some(id) =
                                    self.source_combo(ui, ("console_src", uid), &current, bar.combo_w)
                                {
                                    acts.push(ConsoleAction::BindSource(id));
                                }
                                let c = &self.consoles[self.active];
                                let (fg, bg, text) = if c.connected {
                                    (p.success, p.row_inserted, "session")
                                } else if c.connecting {
                                    (p.yolk_text, p.cell_modified, "connecting")
                                } else {
                                    (p.text_faint, p.surface2, "no session")
                                };
                                let in_tx = c.in_tx;
                                w::chip(
                                    ui,
                                    Some(icon::PLUG),
                                    if bar.chip_text { text } else { "" },
                                    fg,
                                    bg,
                                )
                                .on_hover_text(format!(
                                    "{text}: each console has its own connection; switching the data source reconnects it"
                                ));
                                if let Some(si) = self.console_source(self.active) {
                                    self.guard_chip(ui, si, bar.chip_text);
                                }
                                if in_tx && !slim {
                                    w::chip(
                                        ui,
                                        Some(icon::CIRCLE_HALF),
                                        if bar.chip_text { "in transaction" } else { "" },
                                        p.yolk_text,
                                        p.cell_modified,
                                    )
                                    .on_hover_text("a transaction is open on this console's session");
                                }
                            }
                            crate::ui::fit::Side::Rest => {
                                // Key hints on the right, only when they fit
                                // after the chips; otherwise one `?` with a
                                // tooltip. Their width is measured when drawn
                                // and kept for the next frame.
                                if bar.hints == Hints::None {
                                    return;
                                }
                                let width_id = egui::Id::unique("console_hint_width");
                                let need: f32 =
                                    ui.ctx().data(|d| d.get_temp(width_id)).unwrap_or(260.0);
                                let room = ui.available_width();
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if bar.hints == Hints::Keys && room >= need + S2 {
                                            let start = ui.cursor().right();
                                            let hint = |ui: &mut egui::Ui, k: &str, what: &str| {
                                                ui.label(
                                                    RichText::new(what)
                                                        .size(FS_SMALL)
                                                        .color(p.text_faint),
                                                );
                                                w::key_hint(ui, k);
                                                ui.add_space(S1);
                                            };
                                            hint(ui, ":name", "parameter");
                                            hint(
                                                ui,
                                                &crate::keymap::label(ui.ctx(), Cmd::Complete),
                                                "complete",
                                            );
                                            hint(
                                                ui,
                                                &crate::keymap::label(ui.ctx(), Cmd::Run),
                                                "run",
                                            );
                                            let used = start - ui.cursor().right();
                                            ui.ctx().data_mut(|d| d.insert_temp(width_id, used));
                                        } else if room >= 28.0 {
                                            w::icon_button(
                                                ui,
                                                icon::QUESTION,
                                                &format!(
                                                    "{} run · {} complete · :name parameter",
                                                    crate::keymap::label(ui.ctx(), Cmd::Run),
                                                    crate::keymap::label(ui.ctx(), Cmd::Complete)
                                                ),
                                            );
                                        }
                                    },
                                );
                            }
                        }
                    },
                );
            });
        let line_y = ui.min_rect().bottom();
        ui.painter().hline(
            ui.max_rect().x_range(),
            line_y,
            egui::Stroke::new(1.0, p.border),
        );
        for a in acts {
            self.apply_console(ui.ctx(), a);
        }
    }

    /// Keys taken before the TextEdit sees them: snippet expansion, the
    /// completion popup, Tab stops, editor commands, extra carets and the
    /// ⌘-click / plain click bookkeeping.
    fn editor_pre_keys(&mut self, ui: &mut egui::Ui, editor_id: egui::Id) -> EditorKeys {
        // Snippets win over the completion popup when the word is an abbreviation.
        if ui.memory(|m| m.has_focus(editor_id)) && self.try_expand_snippet(ui.ctx()) {
            ui.ctx().request_repaint();
        }

        // Keys for the completion popup are consumed before the editor sees them.
        let mut forced = false;
        let accept = if ui.memory(|m| m.has_focus(editor_id)) {
            crate::ui::suggest_popup::keys(ui.ctx(), &mut self.consoles[self.active].completion)
        } else {
            None
        };
        // Tab walks snippet placeholders while no popup is open; Esc leaves them.
        if accept.is_none()
            && self.consoles[self.active].completion.is_none()
            && !self.consoles[self.active].stops.is_empty()
            && ui.memory(|m| m.has_focus(editor_id))
        {
            let (tab, esc) = ui.input_mut(|i| {
                (
                    i.consume_key(Modifiers::NONE, Key::Tab),
                    i.consume_key(Modifiers::NONE, Key::Escape),
                )
            });
            if tab {
                let ctx = ui.ctx().clone();
                self.next_stop(&ctx);
            } else if esc {
                let c = &mut self.consoles[self.active];
                c.stops.clear();
                c.carets.clear();
            }
        }
        let focused_now = ui.memory(|m| m.has_focus(editor_id));
        if focused_now && crate::keymap::take(ui.ctx(), crate::keymap::Cmd::Complete) {
            forced = true;
        }
        // Stays on for the whole "complete" demo, so the popup is still open on
        // the frame the screenshot is taken.
        let demo_forced = self.demo_force_complete;
        if demo_forced {
            let ctx = ui.ctx().clone();
            let mut state =
                egui::text_edit::TextEditState::load(&ctx, editor_id).unwrap_or_default();
            let chars = self.consoles[self.active]
                .cursor
                .as_ref()
                .map(|r| self.consoles[self.active].editor[..r.end].chars().count())
                .unwrap_or(0);
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(chars),
                )));
            state.store(&ctx, editor_id);
            ctx.memory_mut(|m| m.request_focus(editor_id));
            forced = true;
        }
        let accepted = accept.is_some();
        if let Some(item) = accept {
            let ctx = ui.ctx().clone();
            self.accept_completion(&ctx, &item);
        }
        // W4a: editor commands and extra carets take their keys before the
        // TextEdit sees them; ⌘-click adds a caret, a plain click drops them.
        if focused_now {
            let ctx = ui.ctx().clone();
            self.editor_keys(&ctx);
            self.multi_caret_input(&ctx);
        }
        let (cmd_click, plain_click) = {
            let rect = self.consoles[self.active].editor_rect;
            ui.input(|i| {
                let inside = rect
                    .zip(i.pointer.interact_pos())
                    .is_some_and(|(r, at)| r.contains(at));
                let pressed = i.pointer.primary_pressed() && inside;
                (
                    pressed && i.modifiers.command,
                    pressed && !i.modifiers.command,
                )
            })
        };
        let click_old = cmd_click.then(|| self.editor_sel(ui.ctx(), self.active));
        if plain_click {
            self.consoles[self.active].carets.clear();
            self.consoles[self.active].stops.clear();
        }
        EditorKeys {
            forced,
            accepted,
            demo_forced,
            click_old,
        }
    }

    /// Whether the Results panel sits under the editor (W1b inline
    /// placement), and the editor's height.
    fn editor_height(&self, ui: &mut egui::Ui) -> (bool, f32) {
        // Editor height: all of the tab, minus the chain prompt; a third of it
        // when results are shown underneath.
        let reserve = if self.consoles[self.active].chain_error.is_some() {
            110.0
        } else {
            0.0
        } + if self.consoles[self.active].guard_block.is_some() {
            36.0
        } else {
            0.0
        };
        let avail = ui.available_height();
        // W1b "inline" placement: the Results panel under the editor.
        let inline_panel = !self.results_in_editor
            && self.results_placement == ResultsPlacement::Inline
            && self.consoles[self.active]
                .tabs
                .iter()
                .any(|t| !t.in_editor_area());
        let editor_h = if inline_panel {
            ((avail - reserve) * 0.4).max(80.0)
        } else if self.results_in_editor {
            // Fit the text (plus a spare line), at most a third of the pane.
            let lines = self.consoles[self.active].editor.lines().count().max(1) + 1;
            let line_h = ui.fonts_mut(|f| f.row_height(&crate::ui::tokens::editor_font())) + 1.0;
            (lines as f32 * line_h + 2.0 * S2).clamp(70.0, (avail * 0.34).max(70.0))
        } else {
            (avail - reserve).max(80.0)
        };
        (inline_panel, editor_h)
    }

    /// The editor itself: the Find in files jump, the text widget with its
    /// gutter, the run-statement tint, line numbers, parse-check marks and
    /// the extra carets.
    fn editor_area(
        &mut self,
        ui: &mut egui::Ui,
        uid: u64,
        editor_id: egui::Id,
        editor_h: f32,
    ) -> egui::text_edit::TextEditOutput {
        let p = pal(ui);
        // W2c: Find in files put the caret on a match: select it, focus.
        let goto = self.consoles[self.active].goto.take();
        if let Some(g) = &goto {
            let ctx = ui.ctx().clone();
            let mut state =
                egui::text_edit::TextEditState::load(&ctx, editor_id).unwrap_or_default();
            let text = &self.consoles[self.active].editor;
            let a = text[..g.start.min(text.len())].chars().count();
            let b = text[..g.end.min(text.len())].chars().count();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(a),
                    egui::text::CCursor::new(b),
                )));
            state.store(&ctx, editor_id);
            ctx.memory_mut(|m| m.request_focus(editor_id));
        }
        let font = crate::ui::tokens::editor_font();
        let gutter = 44.0;
        let flavor = self.flavor(self.active);
        let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
            let mut job = highlight(flavor, text.as_str(), font.clone(), pal(ui));
            job.wrap.max_width = wrap_width;
            ui.fonts_mut(|f| f.layout_job(job))
        };
        editor::limit_undo(ui.ctx(), editor_id, &self.consoles[self.active].editor);
        let shown = egui::ScrollArea::vertical()
            .id_salt(("editor_scroll", uid))
            .max_height(editor_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                // W1a: a slot under the text for the run-statement tint.
                let hint_slot = ui.painter().add(egui::Shape::Noop);
                // The gutter is space beside the editor (a TextEdit without a
                // frame ignores its left margin), numbers painted into it.
                let out = ui
                    .horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space(gutter);
                        egui::TextEdit::multiline(&mut self.consoles[self.active].editor)
                            .id(editor_id)
                            .code_editor()
                            .frame(egui::Frame::NONE)
                            .margin(Margin::symmetric(S1 as i8, S2 as i8))
                            .desired_width(f32::INFINITY)
                            .min_size(egui::vec2(0.0, editor_h))
                            .lock_focus(true)
                            .layouter(&mut layouter)
                            .show(ui)
                    })
                    .inner;
                if let Some(g) = &goto {
                    let text = &self.consoles[self.active].editor;
                    let a = text[..g.start.min(text.len())].chars().count();
                    let r = out.galley.pos_from_cursor(egui::text::CCursor::new(a));
                    let r = r
                        .translate(out.galley_pos.to_vec2())
                        .expand2(egui::vec2(0.0, 40.0));
                    ui.scroll_to_rect(r, Some(egui::Align::Center));
                }
                // W1a: tint the statement Cmd+Enter would run + a mint bar in
                // the gutter (caret from this frame, else the last known one).
                let f = self.flavor(self.active);
                let c = &mut self.consoles[self.active];
                let cursor = match out.cursor_range {
                    Some(r) => {
                        let chars = r.as_sorted_char_range();
                        char_to_byte(&c.editor, chars.start.0)..char_to_byte(&c.editor, chars.end.0)
                    }
                    None => c.cursor.clone().unwrap_or(c.editor.len()..c.editor.len()),
                };
                if let Some(range) = c.run_hint.get(f, &c.editor, cursor) {
                    let a = c.editor[..range.start.min(c.editor.len())].chars().count();
                    let b = c.editor[..range.end.min(c.editor.len())].chars().count();
                    let ra = out.galley.pos_from_cursor(egui::text::CCursor::new(a));
                    let rb = out.galley.pos_from_cursor(egui::text::CCursor::new(b));
                    let top = out.galley_pos.y + ra.top() - 1.0;
                    let bottom = out.galley_pos.y + rb.bottom() + 1.0;
                    let full = ui.clip_rect();
                    let tint = egui::Rect::from_x_y_ranges(
                        (out.galley_pos.x - S1)..=full.right(),
                        top..=bottom,
                    );
                    ui.painter().set(
                        hint_slot,
                        egui::Shape::rect_filled(tint, 2.0, p.accent.gamma_multiply(0.08)),
                    );
                    let bar = egui::Rect::from_x_y_ranges(
                        (out.galley_pos.x - S1 - 2.0)..=(out.galley_pos.x - S1),
                        top..=bottom,
                    );
                    ui.painter().rect_filled(bar, 0.0, p.accent);
                }
                // Line numbers in the gutter (one per logical line).
                let painter = ui.painter();
                let mut line = 1usize;
                let mut start_of_line = true;
                let num_font = egui::FontId::monospace(FS_SMALL);
                for row in &out.galley.rows {
                    if start_of_line {
                        let y = out.galley_pos.y + row.pos.y + row.rect().height() * 0.5;
                        painter.text(
                            egui::pos2(out.galley_pos.x - S2 - S1, y),
                            egui::Align2::RIGHT_CENTER,
                            line.to_string(),
                            num_font.clone(),
                            p.text_faint,
                        );
                    }
                    start_of_line = row.ends_with_newline;
                    if row.ends_with_newline {
                        line += 1;
                    }
                }
                // X6: parse-check squiggles + gutter dots.
                let c = &self.consoles[self.active];
                parse_check::paint(ui, &out, &c.editor, &c.parse.issues, p);
                // W4a: extra carets and the rename marks.
                let marks: Vec<Range<usize>> = self
                    .rename
                    .as_ref()
                    .filter(|r| r.uid == c.uid)
                    .map(|r| r.ranges.clone())
                    .unwrap_or_default();
                // With extra carets the primary one is painted too (the
                // widget's own blinks and hides while a popup has focus).
                let mut carets = c.carets.clone();
                if !carets.is_empty()
                    && let Some(r) = &c.cursor
                {
                    carets.push(crate::editing::Sel::caret(r.end));
                }
                editor::paint_extras(ui, &out, &c.editor, &carets, &marks, p);
                out
            });
        self.consoles[self.active].egui.scroll(shown.id);
        shown.inner
    }

    /// After the widget: the caret and editor rects, the ⌘-click caret,
    /// Run at caret. Returns (has focus, the caret rect).
    fn after_editor(
        &mut self,
        ui: &mut egui::Ui,
        output: &egui::text_edit::TextEditOutput,
        click_old: Option<crate::editing::Sel>,
    ) -> (bool, Option<egui::Rect>) {
        let mut caret_rect: Option<egui::Rect> = None;
        if let Some(range) = output.cursor_range {
            let chars = range.as_sorted_char_range();
            let a = char_to_byte(&self.consoles[self.active].editor, chars.start.0);
            let b = char_to_byte(&self.consoles[self.active].editor, chars.end.0);
            self.consoles[self.active].cursor = Some(a..b);
            let r = output
                .galley
                .pos_from_cursor(egui::text::CCursor::new(chars.end.0));
            caret_rect = Some(r.translate(output.galley_pos.to_vec2()));
        }
        self.consoles[self.active].editor_rect = Some(output.response.rect);
        if caret_rect.is_some() {
            self.consoles[self.active].caret_rect = caret_rect;
        }
        if let Some(old) = click_old {
            let new = self.editor_sel(ui.ctx(), self.active);
            if new != old {
                let c = &mut self.consoles[self.active];
                c.carets.push(old);
                crate::editing::normalize(&mut c.carets);
                c.carets.retain(|s| *s != new);
            }
        }
        let has_focus = output.response.has_focus();
        let wants_run = has_focus && crate::keymap::take(ui.ctx(), crate::keymap::Cmd::Run);
        if wants_run {
            self.apply_console(ui.ctx(), ConsoleAction::RunAtCaret);
        }
        (has_focus, caret_rect)
    }

    /// The panels under the editor: prod guard, chain error, results in
    /// editor, and the inline Results panel.
    fn console_panels(&mut self, ui: &mut egui::Ui, inline_panel: bool) {
        egui::Frame::new()
            .inner_margin(Margin::symmetric(S2 as i8, 0))
            .show(ui, |ui| {
                self.guard_block_panel(ui);
                self.chain_error_panel(ui);
                if self.results_in_editor {
                    self.inline_results(ui);
                }
            });
        if inline_panel {
            ui.separator();
            self.results_panel(ui);
        }
    }

    /// Completion: recompute the candidates when the user typed, then the
    /// popup itself.
    fn completion_pass(
        &mut self,
        ui: &mut egui::Ui,
        output: &egui::text_edit::TextEditOutput,
        editor_id: egui::Id,
        has_focus: bool,
        keys: &EditorKeys,
        caret_rect: Option<egui::Rect>,
    ) {
        let EditorKeys {
            forced,
            accepted,
            demo_forced,
            ..
        } = *keys;
        // Recompute candidates when the user typed (text or caret changed).
        let caret = self.consoles[self.active]
            .cursor
            .as_ref()
            .map(|r| r.end)
            .unwrap_or(self.consoles[self.active].editor.len());
        let now = (self.consoles[self.active].editor.len(), caret);
        let typed = output.response.changed();
        // Common values arrived for an open popup: rebuild it.
        let refresh = self.values.generation != self.values.generation_seen
            && self.consoles[self.active].completion.is_some();
        self.values.generation_seen = self.values.generation;
        let mut value_target = None;
        // A focus request lands next frame; the demo's forced popup counts as focused.
        if (has_focus || demo_forced)
            && (typed || forced || refresh)
            && self.consoles[self.active].carets.is_empty()
        {
            let bytes = self.consoles[self.active].editor.as_bytes();
            let in_word = caret > 0
                && (bytes[caret - 1].is_ascii_alphanumeric()
                    || matches!(bytes[caret - 1], b'_' | b'.'));
            let after_space = caret > 0 && matches!(bytes[caret - 1], b' ' | b'(' | b',');
            let completion = if in_word || forced || after_space {
                let empty = HashMap::new();
                let enums = self
                    .console_source(self.active)
                    .map(|si| &self.sources[si].enums)
                    .unwrap_or(&empty);
                let source = &self.consoles[self.active].source;
                let cache = &self.values.cache;
                let values = |s: &str, t: &str, c: &str| {
                    cache
                        .get(&(source.clone(), s.to_owned(), t.to_owned(), c.to_owned()))
                        .cloned()
                        .unwrap_or_default()
                };
                let cat = crate::suggest::Catalog {
                    tables: self.tables(),
                    enums,
                    keywords: self.dialect().keywords(),
                    flavor: self.flavor(self.active),
                    values: &values,
                    recent: &self.values.recent,
                };
                let text = &self.consoles[self.active].editor;
                let snips = crate::snippets::items(
                    text,
                    caret,
                    crate::snippets::Scope::Sql,
                    &self.snippets,
                );
                crate::snippets::merge_into(
                    crate::suggest::suggest(text, caret, &cat, forced),
                    snips,
                )
                .map(|s| {
                    value_target = s.value_target.clone();
                    crate::ui::suggest_popup::State::new(s)
                })
            } else {
                None
            };
            self.consoles[self.active].completion = completion;
            self.want_values(value_target.take());
        } else if now != self.consoles[self.active].editor_prev && !typed {
            // Caret moved without typing (click / arrows): close the popup.
            if self.consoles[self.active].editor_prev.0 == now.0 {
                self.consoles[self.active].completion = None;
            }
        }
        if !has_focus && !demo_forced && !accepted {
            self.consoles[self.active].completion = None;
        }
        self.consoles[self.active].editor_prev = now;

        // The popup itself.
        if let Some(rect) = caret_rect
            && let Some(st) = self.consoles[self.active].completion.as_mut()
        {
            let pos = egui::pos2(rect.left(), rect.bottom() + 2.0);
            let ctx = ui.ctx().clone();
            if let Some(item) =
                crate::ui::suggest_popup::show(&ctx, editor_id.with("completion"), pos, st)
            {
                self.consoles[self.active].completion = None;
                self.accept_completion(&ctx, &item);
                ctx.memory_mut(|m| m.request_focus(editor_id));
            }
        }
    }

    /// Write the accepted item over the word being typed; its placeholders
    /// (if any) become Tab stops.
    /// X11: the console toolbar's ⋯ menu on narrow leaves: what the row
    /// gave up (New console, Results in editor, Edit, Explain [analyze]).
    fn console_more_menu(
        &mut self,
        ui: &mut egui::Ui,
        bar: ConsoleBar,
        slim: bool,
        acts: &mut Vec<ConsoleAction>,
    ) {
        use crate::keymap::Cmd;
        let mut pick: Option<Cmd> = None;
        let km = crate::keymap::of(ui.ctx());
        ui.menu_button(w::icon_text(icon::DOTS_THREE), |ui| {
            if slim && !bar.run.explain_in_row {
                let can = self.console_source(self.active).is_some();
                if ui
                    .add_enabled(
                        can,
                        egui::Button::new(format!("{}  Explain", icon::TREE_STRUCTURE))
                            .shortcut_text(km.label(Cmd::Explain)),
                    )
                    .clicked()
                {
                    self.explain_at_caret(false);
                    ui.close();
                }
            }
            if slim && !bar.run.analyze_in_row {
                let can = self.console_source(self.active).is_some();
                if ui
                    .add_enabled(
                        can,
                        egui::Button::new(format!("{}  Explain analyze", icon::LIGHTNING)),
                    )
                    .on_hover_text(shell::ANALYZE_TIP)
                    .clicked()
                {
                    self.explain_at_caret(true);
                    ui.close();
                }
                ui.separator();
            }
            if ui
                .add(
                    egui::Button::new(format!("{}  New console", icon::PLUS))
                        .shortcut_text(km.label(Cmd::NewConsole)),
                )
                .on_hover_text("its own connection and transaction")
                .clicked()
            {
                acts.push(ConsoleAction::NewConsole);
                ui.close();
            }
            ui.checkbox(&mut self.results_in_editor, "Results in editor")
                .on_hover_text("each statement's result under the text, 8 rows each");
            ui.menu_button(format!("{}  Edit", icon::PENCIL_SIMPLE_LINE), |ui| {
                pick = self.edit_menu_items(ui);
            });
        })
        .response
        .on_hover_text("More: new console, results in editor, Edit, Explain");
        if let Some(cmd) = pick {
            let ctx = ui.ctx().clone();
            self.editor_command(&ctx, cmd);
        }
    }

    pub(super) fn accept_completion(&mut self, ctx: &egui::Context, item: &complete::Candidate) {
        self.values.recent.retain(|l| *l != item.label);
        self.values.recent.insert(0, item.label.clone());
        self.values.recent.truncate(20);
        let ci = self.active;
        let c = &mut self.consoles[ci];
        let caret = c
            .cursor
            .as_ref()
            .map(|r| r.end)
            .unwrap_or(c.editor.len())
            .min(c.editor.len());
        let mut text = c.editor.clone();
        let (start, e) = complete::apply(&mut text, caret, item);
        self.enter_stops(ctx, ci, text, start, e.stops);
    }

    /// Inline prompt when a statement in a chain failed and more are queued.
    pub(super) fn chain_error_panel(&mut self, ui: &mut egui::Ui) {
        let ci = self.active;
        let Some(err) = self.consoles[ci].chain_error.clone() else {
            return;
        };
        let p = pal(ui);
        let left = self.consoles[ci].queue.len();
        let mut action: Option<ChainAction> = None;
        ui.add_space(S2);
        w::callout(ui, p.danger, p.danger_bg, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(icon::WARNING_CIRCLE)
                        .size(16.0)
                        .color(p.danger),
                );
                ui.label(
                    RichText::new("Statement failed")
                        .family(crate::ui::tokens::semibold())
                        .color(p.text),
                );
                ui.label(
                    RichText::new(format!("{left} statement(s) still waiting")).color(p.text_dim),
                );
            });
            ui.label(RichText::new(clip_error(&err)).monospace().color(p.text));
            ui.add_space(S1);
            ui.horizontal(|ui| {
                for (b, tip, a) in [
                    ("Stop", "skip the rest (Esc)", ChainAction::Stop),
                    (
                        "Retry",
                        "run the failed statement again",
                        ChainAction::Retry,
                    ),
                    (
                        "Ignore",
                        "go on with the next statement",
                        ChainAction::Ignore,
                    ),
                    (
                        "Ignore all",
                        "go on and ignore further errors",
                        ChainAction::IgnoreAll,
                    ),
                ] {
                    if ui.button(b).on_hover_text(tip).clicked() {
                        action = Some(a);
                    }
                }
                if ui.input(|i| i.key_pressed(Key::Escape)) {
                    action = Some(ChainAction::Stop);
                }
            });
        });
        if let Some(a) = action {
            self.apply_chain(ci, a);
        }
    }
}

#[cfg(test)]
mod console_bar_tests {
    use super::{ConsoleBar, Hints};

    #[test]
    fn level_zero_is_the_wide_row() {
        let b = ConsoleBar::at(0);
        assert_eq!(b.hints, Hints::Keys);
        assert!(b.chip_text && b.tools_in_row && b.run.labels);
        assert!(b.run.explain_in_row && b.run.analyze_in_row);
        assert_eq!(b.run, crate::app::shell::RunBar::FULL);
        assert_eq!(b.combo_w, 150.0);
    }

    #[test]
    fn hints_go_first_then_chip_words_then_labels() {
        let (b1, b2, b3) = (ConsoleBar::at(1), ConsoleBar::at(2), ConsoleBar::at(3));
        assert_eq!(b1.hints, Hints::Help);
        assert!(b1.chip_text && b1.run.labels);
        assert!(!b2.chip_text && b2.run.labels);
        assert_eq!(b3.hints, Hints::None);
        assert!(!b3.run.labels && b3.tools_in_row);
    }

    #[test]
    fn tools_move_into_the_menu_before_explain() {
        let (b4, b5) = (ConsoleBar::at(4), ConsoleBar::at(5));
        assert!(!b4.tools_in_row && !b4.run.analyze_in_row && b4.run.explain_in_row);
        assert!(!b5.run.explain_in_row);
        assert!(b5.combo_w < b4.combo_w && b4.combo_w < 150.0);
    }

    #[test]
    fn nothing_comes_back_at_a_deeper_level() {
        let rows: Vec<ConsoleBar> = (0..ConsoleBar::LEVELS).map(ConsoleBar::at).collect();
        for pair in rows.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!(a != b);
            assert!(a.chip_text >= b.chip_text && a.tools_in_row >= b.tools_in_row);
            assert!(a.run.labels >= b.run.labels);
            assert!(a.run.explain_in_row >= b.run.explain_in_row);
            assert!(a.run.analyze_in_row >= b.run.analyze_in_row);
            assert!(a.combo_w >= b.combo_w);
        }
    }
}
