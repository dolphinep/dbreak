//! The one suggestion popup, shared by the console editor, the WHERE bar
//! and the filter-row cells. The caller owns a `Option<State>`, feeds it
//! new [`crate::suggest::Suggestions`] when the text changes, calls
//! [`keys`] before its text widget runs (so ↑ ↓ Tab Enter Esc never reach
//! the widget while the popup is open) and [`show`] after it.

use egui::{Color32, CornerRadius, Margin, RichText, Sense};

use crate::suggest::{Item, Kind, Suggestions};
use crate::ui::tokens::{FS_SMALL, Palette, S1, pal};
use crate::ui::widgets::icon;

/// Rows visible at once; the rest scroll.
pub const MAX_ROWS: usize = 10;
const ROW_H: f32 = 22.0;
const WIDTH: f32 = 380.0;

#[derive(Clone, Debug)]
pub struct State {
    pub items: Vec<Item>,
    pub hint: Option<String>,
    pub sel: usize,
    /// Scroll the selected row into view on the next draw.
    scroll: bool,
}

impl State {
    pub fn new(s: Suggestions) -> Self {
        Self {
            items: s.items,
            hint: s.hint,
            sel: 0,
            scroll: true,
        }
    }

    pub fn selected(&self) -> Option<&Item> {
        self.items.get(self.sel)
    }
}

/// Consume the popup's keys. Returns the item to accept (Tab / Enter);
/// Esc closes the popup.
pub fn keys(ctx: &egui::Context, st: &mut Option<State>) -> Option<Item> {
    let s = st.as_mut()?;
    let n = s.items.len().max(1);
    let mut accept = false;
    let mut close = false;
    ctx.input_mut(|i| {
        use egui::{Key, Modifiers};
        if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
            s.sel = (s.sel + 1) % n;
            s.scroll = true;
        }
        if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
            s.sel = (s.sel + n - 1) % n;
            s.scroll = true;
        }
        if i.consume_key(Modifiers::NONE, Key::PageDown) {
            s.sel = (s.sel + MAX_ROWS).min(n - 1);
            s.scroll = true;
        }
        if i.consume_key(Modifiers::NONE, Key::PageUp) {
            s.sel = s.sel.saturating_sub(MAX_ROWS);
            s.scroll = true;
        }
        if i.consume_key(Modifiers::NONE, Key::Tab) || i.consume_key(Modifiers::NONE, Key::Enter) {
            accept = true;
        }
        if i.consume_key(Modifiers::NONE, Key::Escape) {
            close = true;
        }
    });
    if close {
        *st = None;
        return None;
    }
    if accept {
        let item = st.as_ref().and_then(|s| s.selected().cloned());
        *st = None;
        return item;
    }
    None
}

fn glyph(kind: Kind, p: &Palette) -> (&'static str, Color32) {
    match kind {
        Kind::Column => (icon::COLUMNS, p.accent_text),
        Kind::Table => (icon::TABLE, p.yolk_text),
        Kind::Schema => (icon::FOLDER_SIMPLE, p.text_dim),
        Kind::Keyword => (icon::TEXT_AA, p.syntax.keyword),
        Kind::Function => (icon::FUNCTION, p.syntax.keyword),
        Kind::Join | Kind::JoinCond => (icon::LINK, p.accent_text),
        Kind::Operator => (icon::EQUALS, p.text_dim),
        Kind::Value => (icon::QUOTES, p.syntax.string),
        Kind::Postfix => (icon::LIGHTNING, p.yolk_text),
        Kind::Snippet => (icon::BRACKETS_CURLY, p.yolk_text),
    }
}

/// Draw the popup with its top-left at `at`. Returns a clicked item.
pub fn show(ctx: &egui::Context, id: egui::Id, at: egui::Pos2, st: &mut State) -> Option<Item> {
    let mut clicked = None;
    let scroll = std::mem::take(&mut st.scroll);
    egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(at)
        .fade_in(false)
        .show(ctx, |ui| {
            let p = pal(ui);
            egui::Frame::popup(ui.style())
                .inner_margin(Margin::same(S1 as i8))
                .show(ui, |ui| {
                    ui.set_width(WIDTH);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if let Some(h) = &st.hint {
                        ui.add_space(2.0);
                        ui.label(RichText::new(h).size(FS_SMALL).color(p.text_dim));
                        ui.add_space(4.0);
                    }
                    egui::ScrollArea::vertical()
                        .max_height(ROW_H * MAX_ROWS as f32)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for (i, item) in st.items.iter().enumerate() {
                                let (g, col) = glyph(item.kind, p);
                                let sel = i == st.sel;
                                let r = egui::Frame::new()
                                    .fill(if sel {
                                        p.row_selected
                                    } else {
                                        Color32::TRANSPARENT
                                    })
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::symmetric(S1 as i8 + 2, 3))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.set_width(ui.available_width());
                                            ui.label(RichText::new(g).color(col));
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&item.label)
                                                        .monospace()
                                                        .color(p.text),
                                                )
                                                .truncate()
                                                .halign(egui::Align::Min),
                                            )
                                            .on_hover_text(&item.insert);
                                            if !item.detail.is_empty() {
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        if item.kind == Kind::Snippet {
                                                            ui.label(
                                                                RichText::new("snippet")
                                                                    .size(FS_SMALL)
                                                                    .color(p.yolk_text),
                                                            );
                                                        }
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(&item.detail)
                                                                    .size(FS_SMALL)
                                                                    .color(p.text_faint),
                                                            )
                                                            .truncate(),
                                                        );
                                                    },
                                                );
                                            }
                                        });
                                    })
                                    .response
                                    .interact(Sense::click());
                                if sel && scroll {
                                    r.scroll_to_me(None);
                                }
                                if r.clicked() {
                                    clicked = Some(i);
                                }
                            }
                        });
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("↑↓ choose · Tab / ↵ insert · Esc close")
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                });
        });
    clicked.and_then(|i| {
        st.sel = i;
        st.items.get(i).cloned()
    })
}
