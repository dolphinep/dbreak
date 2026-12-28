//! X1 dialog standard (uxui §2.9): every dialog is an `egui::Modal` with a
//! scrim, a 44 px header (icon, title, ×), a padded body and a footer whose
//! buttons sit on the right, primary last. Esc always cancels; Enter
//! confirms unless the action is destructive (then ⌘↵, or a click).

use egui::{Color32, CornerRadius, Frame, Key, Margin, Modifiers, Response, RichText, Stroke, Ui};

use super::tokens::{FS_HEADING, RADIUS, S2, S3, pal_ctx, semibold};
use super::widgets::icon;

/// Dialog widths (px).
pub const W_S: f32 = 420.0;
pub const W_M: f32 = 560.0;
pub const W_L: f32 = 760.0;

/// What one frame of a dialog came to.
pub struct Shown {
    /// Esc, the × or (when allowed) a click on the scrim: cancel.
    pub cancel: bool,
}

fn any_id() -> egui::Id {
    egui::Id::unique("dbreak_dialog_any")
}

/// A dialog was drawn in this frame or the one before: the app behind it
/// takes no shortcuts.
pub fn any_open(ctx: &egui::Context) -> bool {
    let now = ctx.cumulative_frame_nr();
    ctx.data(|d| d.get_temp::<u64>(any_id()))
        .is_some_and(|last| last.saturating_add(1) >= now)
}

/// A modal dialog. `dismissable`: a click on the scrim cancels too (only
/// for dialogs that hold no typed input).
pub fn modal(
    ctx: &egui::Context,
    id: &str,
    glyph: &str,
    title: &str,
    width: f32,
    dismissable: bool,
    body: impl FnOnce(&mut Ui),
) -> Shown {
    let p = pal_ctx(ctx);
    let mut close_x = false;
    let frame = Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(RADIUS + 4))
        .shadow(egui::Shadow {
            offset: [0, 12],
            blur: 32,
            spread: 0,
            color: Color32::from_black_alpha(120),
        });
    let modal_id = egui::Id::unique(("dbreak_dialog", id));
    // S5a (#68): the key that opened a dialog (an Enter a text field left
    // in the frame's input) must not also answer it: `confirm_key` and
    // `command_enter` ignore the first frame a dialog is drawn.
    let now = ctx.cumulative_frame_nr();
    let seen = modal_id.with("last_frame");
    let fresh = ctx
        .data(|d| d.get_temp::<u64>(seen))
        .is_none_or(|last| last.saturating_add(1) < now);
    ctx.data_mut(|d| {
        d.insert_temp(seen, now);
        d.insert_temp(any_id(), now);
        d.insert_temp(fresh_id(), fresh);
    });
    // The widget that had the keyboard before the dialog opened (the
    // console editor, a grid cell): see after the body.
    let focus_before = ctx.memory(|m| m.focused());
    // No fade-in: dialogs appear at full opacity on the first frame.
    let r = egui::Modal::new(modal_id)
        .area(egui::Modal::default_area(modal_id).fade_in(false))
        .backdrop_color(crate::ui::tokens::active().overlay)
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 4.0;
            // Header: icon + title left, × right, 44 px.
            Frame::new()
                .inner_margin(Margin {
                    left: 20,
                    right: 10,
                    top: 0,
                    bottom: 0,
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_height(44.0);
                        if !glyph.is_empty() {
                            ui.label(RichText::new(glyph).size(16.0).color(p.text_dim));
                        }
                        ui.label(
                            RichText::new(title)
                                .family(semibold())
                                .size(FS_HEADING)
                                .color(p.text),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(RichText::new(icon::X).size(14.0))
                                        .frame_when_inactive(false)
                                        .min_size(egui::vec2(26.0, 24.0))
                                        // Not in the Tab order: Esc cancels, and
                                        // Tab from the opening focus lands on
                                        // the first field, not on ×.
                                        .sense(egui::Sense::CLICK),
                                )
                                .on_hover_text("Cancel (Esc)")
                                .clicked()
                            {
                                close_x = true;
                            }
                        });
                    });
                });
            let line = ui.cursor().top();
            ui.painter()
                .hline(ui.max_rect().x_range(), line, Stroke::new(1.0, p.border));
            Frame::new()
                .inner_margin(Margin {
                    left: 20,
                    right: 20,
                    top: 16,
                    bottom: 16,
                })
                .show(ui, |ui| {
                    ui.set_width(width - 40.0);
                    body(ui);
                });
        });
    ctx.data_mut(|d| d.remove_temp::<bool>(fresh_id()));
    // The keyboard belongs to the dialog: when its body did not focus a
    // field on the first frame ([`autofocus`]), the widget behind it lets
    // go, so typing and Tab never reach the editor under the scrim.
    if fresh
        && let Some(id) = focus_before
        && ctx.memory(|m| m.focused()) == Some(id)
    {
        ctx.memory_mut(|m| m.surrender_focus(id));
    }
    let esc = r.is_top_modal
        && !r.any_popup_open
        && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let cancel = close_x || esc || (dismissable && r.backdrop_response.clicked());
    Shown { cancel }
}

/// The footer row: a divider, then whatever `add` puts there laid out right
/// to left (add the primary button first so it ends up rightmost).
pub fn footer<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal_ctx(ui.ctx());
    ui.add_space(S3);
    let y = ui.cursor().top();
    let full = ui.max_rect().x_range();
    ui.painter().hline(
        (full.min - 20.0)..=(full.max + 20.0),
        y,
        Stroke::new(1.0, p.border),
    );
    ui.add_space(S3);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = S2;
        add(ui)
    })
    .inner
}

/// The primary action (verb + object: "Export 500 rows"). `danger` fills it
/// red; the hint names the key that confirms it.
pub fn primary(ui: &mut Ui, label: &str, enabled: bool, danger: bool) -> Response {
    let p = pal_ctx(ui.ctx());
    let (fill, fg) = if danger {
        (p.danger, p.on_danger)
    } else {
        (p.accent, p.on_accent)
    };
    let b = egui::Button::new(RichText::new(label).family(semibold()).color(fg))
        .fill(fill)
        .corner_radius(CornerRadius::same(RADIUS))
        .min_size(egui::vec2(88.0, 28.0));
    let r = ui.add_enabled(enabled, b);
    r.on_hover_text(if danger { "⌘↵" } else { "↵" })
}

/// [`primary`] that also answers its key ([`confirm_key`]: ↵, or ⌘↵ when
/// `danger`), so the hint it shows is true. Only in dialogs without a
/// multi-line text field.
pub fn primary_keyed(ui: &mut Ui, label: &str, enabled: bool, danger: bool) -> bool {
    let clicked = primary(ui, label, enabled, danger).clicked();
    clicked || (enabled && confirm_key(ui, danger))
}

/// Esc closes a window that is not a [`modal`] (Compare, Generate data):
/// true once per press, and only when no popup (a combo list) is open —
/// that Esc closes the popup first.
pub fn esc_closes(ctx: &egui::Context) -> bool {
    !egui::Popup::is_any_open(ctx) && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
}

/// A secondary button ("Cancel", "Done", "Downloads").
pub fn secondary(ui: &mut Ui, label: &str) -> Response {
    ui.add(egui::Button::new(label).min_size(egui::vec2(72.0, 28.0)))
}

/// Enter confirms (plain Enter, or ⌘↵ for a destructive action). Call only
/// when no multi-line text field of the dialog has focus.
pub fn confirm_key(ui: &Ui, danger: bool) -> bool {
    if opened_this_frame(ui) {
        return false;
    }
    ui.input(|i| {
        i.key_pressed(Key::Enter)
            && if danger {
                i.modifiers.command && !i.modifiers.shift
            } else {
                !i.modifiers.command && !i.modifiers.shift && !i.modifiers.alt
            }
    })
}

/// Where `modal` notes, while it draws a body, that the dialog was not on
/// screen the frame before.
fn fresh_id() -> egui::Id {
    egui::Id::unique("dbreak_dialog_fresh")
}

/// Whether the dialog being drawn appeared this frame (its confirm keys are
/// ignored then).
fn opened_this_frame(ui: &Ui) -> bool {
    ui.ctx()
        .data(|d| d.get_temp::<bool>(fresh_id()))
        .unwrap_or(false)
}

/// Give `r` (a dialog's first field) the keyboard on the frame the dialog
/// opens, so typing and Tab start there.
pub fn autofocus(ui: &Ui, r: &Response) {
    if opened_this_frame(ui) {
        r.request_focus();
    }
}

/// Whether the dialog being drawn appeared this frame.
pub fn is_fresh(ui: &Ui) -> bool {
    opened_this_frame(ui)
}

/// ⌘↵ only (dialogs whose body has a multi-line editor).
pub fn command_enter(ui: &Ui) -> bool {
    if opened_this_frame(ui) {
        return false;
    }
    ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.command)
}

/// What one frame of a popover came to.
pub struct Popped {
    /// Esc, the × or a click outside it: close.
    pub close: bool,
}

/// Where a [`popover`] is pinned.
#[derive(Clone, Copy, Debug)]
pub struct Pin {
    /// The screen point it points at (a line on the ERD canvas).
    pub at: egui::Pos2,
    /// It stays inside this rect.
    pub bounds: egui::Rect,
    /// Opened this frame: the opening click does not count as outside.
    pub fresh: bool,
}

/// X3: a non-modal popover pinned next to a screen point (a line on the
/// ERD canvas): the dialog frame without a scrim, a small header with
/// title and ×, kept inside the pin's bounds. Esc or a click outside closes
/// it.
pub fn popover(
    ctx: &egui::Context,
    id: egui::Id,
    pin: Pin,
    title: &str,
    width: f32,
    body: impl FnOnce(&mut Ui),
) -> Popped {
    let Pin { at, bounds, fresh } = pin;
    let p = pal_ctx(ctx);
    let mut close_x = false;
    // Right of and below the point, flipped when it would leave `bounds`.
    let guess = egui::vec2(width + 24.0, 360.0);
    let x = if at.x + 14.0 + guess.x > bounds.right() {
        (at.x - 14.0 - guess.x).max(bounds.left())
    } else {
        at.x + 14.0
    };
    let y = (at.y - 24.0).clamp(bounds.top(), (bounds.bottom() - guess.y).max(bounds.top()));
    let frame = Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border_strong))
        .corner_radius(CornerRadius::same(RADIUS + 2))
        .inner_margin(Margin::symmetric(12, 10))
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(90),
        });
    let r = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(egui::pos2(x, y))
        .fade_in(false)
        .constrain_to(bounds)
        .show(ctx, |ui| {
            frame
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(title).family(semibold()).color(p.text));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(RichText::new(icon::X).size(13.0))
                                        .frame_when_inactive(false)
                                        .min_size(egui::vec2(22.0, 20.0)),
                                )
                                .on_hover_text("Close (Esc)")
                                .clicked()
                            {
                                close_x = true;
                            }
                        });
                    });
                    body(ui)
                })
                .inner
        });
    let rect = r.response.rect;
    let any_popup = egui::Popup::is_any_open(ctx);
    let esc = !any_popup && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let outside = !fresh
        && !any_popup
        && ctx.input(|i| {
            i.pointer.primary_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|q| !rect.expand(4.0).contains(q))
        });
    Popped {
        close: close_x || esc || outside,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enter() -> egui::RawInput {
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        }
    }

    /// One frame: draw the test dialog when `open`, report `confirm_key`.
    fn frame(ctx: &egui::Context, input: egui::RawInput, open: bool) -> bool {
        let mut confirmed = false;
        let mut out = ctx.run_ui(input, |ui| {
            if open {
                modal(ui.ctx(), "t", "", "Run?", W_S, true, |ui| {
                    confirmed = confirm_key(ui, false);
                });
            }
        });
        out.textures_delta.clear();
        confirmed
    }

    #[test]
    fn enter_that_opens_a_dialog_does_not_answer_it() {
        let ctx = egui::Context::default();
        // The Enter of the frame the dialog first appears in is ignored.
        assert!(!frame(&ctx, enter(), true));
        // A later Enter confirms.
        assert!(frame(&ctx, enter(), true));
        // Closed for a frame, then opened again with Enter: ignored again.
        assert!(!frame(&ctx, egui::RawInput::default(), false));
        assert!(!frame(&ctx, enter(), true));
        assert!(frame(&ctx, enter(), true));
    }

    #[test]
    fn confirm_key_outside_a_dialog_is_unchanged() {
        let ctx = egui::Context::default();
        let mut pressed = false;
        let mut out = ctx.run_ui(enter(), |ui| pressed = confirm_key(ui, false));
        out.textures_delta.clear();
        assert!(pressed);
    }

    /// One frame with an "editor" behind and, when `open`, a dialog with
    /// one field (`autofocus` on it when `auto`). Returns (editor, field) ids.
    fn focus_frame(
        ctx: &egui::Context,
        open: bool,
        auto: bool,
        editor: &mut String,
        field: &mut String,
    ) -> (egui::Id, egui::Id) {
        let mut ids = (egui::Id::NULL, egui::Id::NULL);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ids.0 = ui.text_edit_singleline(editor).id;
            if open {
                modal(ui.ctx(), "f", "", "Values", W_S, false, |ui| {
                    let r = ui.text_edit_singleline(field);
                    ids.1 = r.id;
                    if auto {
                        autofocus(ui, &r);
                    }
                });
            }
        });
        out.textures_delta.clear();
        ids
    }

    #[test]
    fn an_opened_dialog_takes_the_keyboard_from_the_editor_behind_it() {
        for auto in [true, false] {
            let ctx = egui::Context::default();
            let (mut e, mut f) = (String::new(), String::new());
            let (editor, _) = focus_frame(&ctx, false, auto, &mut e, &mut f);
            ctx.memory_mut(|m| m.request_focus(editor));
            focus_frame(&ctx, false, auto, &mut e, &mut f);
            assert_eq!(ctx.memory(|m| m.focused()), Some(editor));
            let (_, field) = focus_frame(&ctx, true, auto, &mut e, &mut f);
            let now = ctx.memory(|m| m.focused());
            if auto {
                assert_eq!(now, Some(field), "autofocus puts the first field first");
            } else {
                assert_ne!(now, Some(editor), "the editor behind lets go");
            }
        }
    }
}
