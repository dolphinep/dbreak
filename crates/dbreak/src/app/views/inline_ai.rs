//! X9 (4): inline ⌘I in the console. A one-line prompt above the selection
//! (or the statement under the caret); the reply shows as a line diff with
//! Accept / Reject / Edit. Accept replaces only that range; nothing runs.

use std::ops::Range;

use egui::{Key, Margin, RichText, TextStyle};

use super::*;
use crate::ai::inline::{self, DiffLine};
use crate::ai::{self as ai_mod, AiEvent, Role, Turn};
use crate::editing::Sel;

pub(super) struct InlineAi {
    /// Console uid.
    pub uid: u64,
    pub range: Range<usize>,
    pub original: String,
    pub prompt: String,
    pub job: Option<ai_mod::AiJob>,
    pub reply: String,
    pub proposed: Option<String>,
    pub error: Option<String>,
    /// Edit: the proposal is editable before Accept.
    pub editing: bool,
    pub focus: bool,
}

enum Act {
    Ask,
    Accept,
    Reject,
    Edit,
}

impl DBreakApp {
    /// ⌘I: open the prompt on the selection, else the statement at the caret.
    pub(super) fn inline_open(&mut self, _ctx: &egui::Context, sel: Sel) {
        // X17 (P5): no prompt at all for a source with AI off.
        if let Some(why) = self.ai_off_here() {
            self.notify(ToastKind::Info, why);
            return;
        }
        let ci = self.active;
        let text = &self.consoles[ci].editor;
        let range = if sel.is_empty() {
            sql::select_to_run(self.flavor(ci), text, sel.head, None)
                .first()
                .map(|s| s.range.clone())
        } else {
            Some(sel.range())
        };
        let Some(range) = range.filter(|r| r.start < r.end && r.end <= text.len()) else {
            self.notify(
                ToastKind::Info,
                "Edit with AI: select SQL or put the caret in a statement",
            );
            return;
        };
        if let Some(old) = self.inline.take()
            && let Some(j) = old.job
        {
            j.stop();
        }
        self.inline = Some(InlineAi {
            uid: self.consoles[ci].uid,
            original: text[range.clone()].to_owned(),
            range,
            prompt: String::new(),
            job: None,
            reply: String::new(),
            proposed: None,
            error: None,
            editing: false,
            focus: true,
        });
    }

    /// Demo: send the prefilled prompt.
    #[cfg(feature = "demo")]
    pub(super) fn inline_demo_ask(&mut self) {
        self.inline_ask();
    }

    /// Send the inline prompt (same context builder as the Assistant).
    fn inline_ask(&mut self) {
        let Some(st) = self.inline.as_ref() else {
            return;
        };
        let instruction = st.prompt.trim().to_owned();
        if instruction.is_empty() || st.job.is_some() {
            return;
        }
        // X17 (P5): the console may have been bound to such a source since.
        if let Some(why) = self.ai_off_here() {
            if let Some(st) = self.inline.as_mut() {
                st.error = Some(why);
            }
            return;
        }
        let user = inline::prompt(&instruction, &st.original);
        let (system, built) = self.ai_context();
        let provider = self.ai_provider();
        let ctx = self.ctx.clone();
        let Some(st) = self.inline.as_mut() else {
            return;
        };
        st.reply.clear();
        st.proposed = None;
        st.error = None;
        st.editing = false;
        match provider {
            Ok(p) => {
                let label = p.label();
                st.job = Some(ai_mod::spawn(
                    p,
                    ai_mod::ChatRequest {
                        system: format!("{system}\n\n{}", inline::INLINE_SYSTEM),
                        turns: vec![Turn {
                            role: Role::User,
                            text: user,
                        }],
                    },
                    crate::driver::runtime().handle().clone(),
                    move || ctx.request_repaint(),
                ));
                self.log(
                    format!("assistant: inline edit asked {label} ({})", built.chip()),
                    false,
                );
            }
            Err(e) => st.error = Some(e),
        }
    }

    /// Collect the inline reply (every frame while one runs).
    fn inline_poll(&mut self) {
        let Some(st) = self.inline.as_mut() else {
            return;
        };
        let Some(job) = &st.job else {
            return;
        };
        let mut done = false;
        while let Ok(e) = job.rx.try_recv() {
            match e {
                AiEvent::Delta(t) => st.reply.push_str(&t),
                AiEvent::Done { .. } => done = true,
                AiEvent::Error(e) => {
                    st.error = Some(e);
                    done = true;
                }
                _ => {}
            }
        }
        if done {
            st.job = None;
            if st.error.is_none() {
                match inline::reply_sql(&st.reply, &st.original) {
                    Some(sql) => st.proposed = Some(sql),
                    None => st.error = Some("the reply had no SQL block".into()),
                }
            }
        }
    }

    /// The prompt / diff popup, above the caret line of console `ci`.
    pub(super) fn inline_popup(&mut self, ctx: &egui::Context, at: egui::Rect) {
        let ci = self.active;
        if self
            .inline
            .as_ref()
            .is_none_or(|s| s.uid != self.consoles[ci].uid)
        {
            return;
        }
        self.inline_poll();
        let left = self.consoles[ci]
            .editor_rect
            .map_or(at.left(), |r| r.left() + 36.0);
        let Some(st) = self.inline.as_mut() else {
            return;
        };
        let mut act: Option<Act> = None;
        let running = st.job.is_some();
        egui::Area::new(egui::Id::unique("inline_ai"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(egui::pos2(left, at.top() - 4.0))
            .constrain(true)
            .show(ctx, |ui| {
                let p = pal(ui);
                egui::Frame::popup(ui.style())
                    .inner_margin(Margin::same(S2 as i8))
                    .show(ui, |ui| {
                        ui.set_width(560.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(icon::SPARKLE).color(p.accent_text));
                            let te = ui.add_enabled(
                                !running,
                                egui::TextEdit::singleline(&mut st.prompt)
                                    .hint_text(w::hint(
                                        "Edit the selected SQL: e.g. only last week, newest first",
                                    ))
                                    .desired_width(470.0),
                            );
                            if st.focus {
                                te.request_focus();
                                st.focus = false;
                            }
                            if te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                act = Some(Act::Ask);
                            }
                            if running {
                                ui.spinner();
                            }
                        });
                        let lines = st.original.trim_end().lines().count();
                        ui.label(
                            RichText::new(format!(
                                "{} line{} · {}",
                                lines,
                                if lines == 1 { "" } else { "s" },
                                if st.proposed.is_some() {
                                    "Accept replaces only this range; nothing runs"
                                } else {
                                    "↵ ask · Esc close"
                                }
                            ))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
                        if let Some(e) = &st.error {
                            ui.add(
                                egui::Label::new(RichText::new(e).size(FS_SMALL).color(p.danger))
                                    .wrap(),
                            );
                        }
                        if let Some(new) = st.proposed.as_mut() {
                            ui.add_space(S1);
                            if st.editing {
                                ui.add(
                                    egui::TextEdit::multiline(new)
                                        .font(TextStyle::Monospace)
                                        .desired_rows(4)
                                        .desired_width(f32::INFINITY),
                                );
                            } else {
                                egui::Frame::new()
                                    .fill(p.surface2)
                                    .corner_radius(4)
                                    .inner_margin(Margin::same(S1 as i8))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        for l in inline::line_diff(&st.original, new) {
                                            let (sign, t, col, bg) = match &l {
                                                DiffLine::Same(t) => (" ", t, p.text_dim, None),
                                                DiffLine::Removed(t) => {
                                                    ("-", t, p.danger, Some(p.danger))
                                                }
                                                DiffLine::Added(t) => {
                                                    ("+", t, p.accent_text, Some(p.accent_text))
                                                }
                                            };
                                            let r = ui.label(
                                                RichText::new(format!("{sign} {t}"))
                                                    .monospace()
                                                    .size(12.0)
                                                    .color(col),
                                            );
                                            if let Some(c) = bg {
                                                ui.painter().rect_filled(
                                                    r.rect.expand2(egui::vec2(2.0, 0.0)),
                                                    2.0,
                                                    c.gamma_multiply(0.12),
                                                );
                                            }
                                        }
                                    });
                            }
                            ui.add_space(S1);
                            ui.horizontal(|ui| {
                                if ui
                                    .button(format!("{}  Accept", icon::CHECK))
                                    .on_hover_text("replace the range in the console; nothing runs")
                                    .clicked()
                                {
                                    act = Some(Act::Accept);
                                }
                                if ui.button("Reject").clicked() {
                                    act = Some(Act::Reject);
                                }
                                if !st.editing && ui.button("Edit").clicked() {
                                    act = Some(Act::Edit);
                                }
                            });
                        }
                    });
                if ui.input(|i| i.key_pressed(Key::Escape)) {
                    act = Some(Act::Reject);
                }
            });
        match act {
            Some(Act::Ask) => self.inline_ask(),
            Some(Act::Edit) => {
                if let Some(st) = self.inline.as_mut() {
                    st.editing = true;
                }
            }
            Some(Act::Reject) => {
                if let Some(st) = self.inline.take()
                    && let Some(j) = st.job
                {
                    j.stop();
                }
                ctx.memory_mut(|m| m.request_focus(editor::editor_id(self.consoles[ci].uid)));
            }
            Some(Act::Accept) => {
                let Some(st) = self.inline.take() else {
                    return;
                };
                let Some(new) = st.proposed else {
                    return;
                };
                match inline::apply(&self.consoles[ci].editor, &st.range, &st.original, &new) {
                    Ok(text) => {
                        let end = st.range.start + new.len();
                        self.set_editor(ctx, ci, text, Sel::caret(end));
                        self.log("assistant: inline edit accepted (not run)", false);
                    }
                    Err(e) => self.notify(ToastKind::Error, e.to_string()),
                }
                ctx.memory_mut(|m| m.request_focus(editor::editor_id(self.consoles[ci].uid)));
            }
            None => {}
        }
    }
}
