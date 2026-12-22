//! Toasts: short messages bottom-right that hide by themselves.

use egui::{Align2, CornerRadius, Frame, Margin, Stroke, vec2};

use super::tokens::{RADIUS, S2, S3, STATUS_BAR_H, pal_ctx};
use super::widgets::{icon, icon_button};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

struct Toast {
    kind: ToastKind,
    text: String,
    /// Time it was first drawn (`None` until then, so a toast pushed while the
    /// window is busy still gets its full time on screen).
    born: Option<f64>,
}

#[derive(Default)]
pub struct Toasts {
    items: Vec<Toast>,
}

const MAX_SHOWN: usize = 4;

impl Toasts {
    /// Drop every toast (demo shots that show the same message elsewhere).
    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn push(&mut self, kind: ToastKind, text: impl Into<String>) {
        let text = text.into();
        // Same message again: restart its timer instead of stacking copies.
        self.items.retain(|t| t.text != text);
        self.items.push(Toast {
            kind,
            text,
            born: None,
        });
        if self.items.len() > MAX_SHOWN {
            let drop = self.items.len() - MAX_SHOWN;
            self.items.drain(0..drop);
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        if self.items.is_empty() {
            return;
        }
        let now = ctx.input(|i| i.time);
        for t in &mut self.items {
            t.born.get_or_insert(now);
        }
        self.items.retain(|t| {
            let ttl = if t.kind == ToastKind::Error { 8.0 } else { 4.0 };
            now - t.born.unwrap_or(now) < ttl
        });
        if self.items.is_empty() {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        let p = pal_ctx(ctx);
        let mut close: Option<usize> = None;
        egui::Area::new(egui::Id::unique("toasts"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .anchor(Align2::RIGHT_BOTTOM, vec2(-S3, -(STATUS_BAR_H + S3)))
            .show(ctx, |ui| {
                ui.set_max_width(380.0);
                for (i, t) in self.items.iter().enumerate() {
                    let (glyph, color) = match t.kind {
                        ToastKind::Info => (icon::INFO, p.accent_text),
                        ToastKind::Success => (icon::CHECK_CIRCLE, p.success),
                        ToastKind::Error => (icon::WARNING_CIRCLE, p.danger),
                    };
                    Frame::new()
                        .fill(p.surface2)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(CornerRadius::same(RADIUS))
                        .shadow(ui.visuals().popup_shadow)
                        .inner_margin(Margin::symmetric(S3 as i8, S2 as i8))
                        .show(ui, |ui| {
                            ui.set_width(340.0);
                            // Top-aligned row: the icon sits on the first text line, not on
                            // the middle of a message that wraps to several lines.
                            ui.horizontal_top(|ui| {
                                let line_h = ui.text_style_height(&egui::TextStyle::Body);
                                let (rect, _) = ui
                                    .allocate_exact_size(vec2(20.0, line_h), egui::Sense::hover());
                                ui.painter().text(
                                    rect.center(),
                                    Align2::CENTER_CENTER,
                                    glyph,
                                    egui::FontId::proportional(17.0),
                                    color,
                                );
                                let short: String =
                                    t.text.lines().take(4).collect::<Vec<_>>().join("\n");
                                ui.allocate_ui_with_layout(
                                    vec2(270.0, 0.0),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_width(270.0);
                                        ui.add(egui::Label::new(short).wrap());
                                    },
                                );
                                if icon_button(ui, icon::X, "dismiss").clicked() {
                                    close = Some(i);
                                }
                            });
                        });
                    ui.add_space(S2 - 2.0);
                }
            });
        if let Some(i) = close {
            self.items.remove(i);
        }
    }
}
