//! Command palette (Cmd+K): a filter box over every command and every table,
//! fuzzy matched, keyboard driven.

use egui::{Align2, CornerRadius, Frame, Key, Margin, Modifiers, RichText, Stroke, vec2};

use super::tokens::{FS_SMALL, RADIUS, S1, S2, S3, pal_ctx};
use super::widgets::{icon, key_hint};

/// One row of the palette. The caller keeps its own action per index.
pub struct PaletteItem {
    pub icon: &'static str,
    pub label: String,
    /// Group shown on the right ("command", "table", …).
    pub detail: &'static str,
    pub keys: String,
}

#[derive(Default)]
pub struct CommandPalette {
    pub open: bool,
    pub query: String,
    sel: usize,
    just_opened: bool,
}

/// How many matches are listed.
const MAX_ROWS: usize = 12;

impl CommandPalette {
    pub fn open_with(&mut self, query: &str) {
        self.open = true;
        self.query = query.to_owned();
        self.sel = 0;
        self.just_opened = true;
    }

    pub fn toggle(&mut self) {
        if self.open {
            self.open = false;
        } else {
            self.open_with("");
        }
    }

    /// Draw the palette; returns the index (into `items`) the user picked.
    pub fn show(&mut self, ctx: &egui::Context, items: &[PaletteItem]) -> Option<usize> {
        if !self.open {
            return None;
        }
        let p = pal_ctx(ctx);
        let query = folded(&self.query);
        let mut ranked: Vec<(i32, usize)> = items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| fuzzy_match(&query, &it.label).map(|s| (s, i)))
            .collect();
        // Best score first; ties keep the caller's order (commands before tables).
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        ranked.truncate(MAX_ROWS);
        if self.sel >= ranked.len() {
            self.sel = ranked.len().saturating_sub(1);
        }

        let mut picked: Option<usize> = None;
        let n = ranked.len();
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) && n > 0 {
                self.sel = (self.sel + 1) % n;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) && n > 0 {
                self.sel = (self.sel + n - 1) % n;
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                picked = ranked.get(self.sel).map(|(_, i)| *i);
            }
        });

        let frame = Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(RADIUS + 2))
            .shadow(ctx.global_style().visuals.window_shadow)
            .inner_margin(Margin::same(S2 as i8));
        let modal = egui::Modal::new(egui::Id::unique("command_palette"))
            .area(
                egui::Modal::default_area(egui::Id::unique("command_palette"))
                    .anchor(Align2::CENTER_TOP, vec2(0.0, 72.0))
                    .fade_in(false),
            )
            .backdrop_color(crate::ui::tokens::active().overlay)
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(560.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(icon::MAGNIFYING_GLASS)
                            .size(16.0)
                            .color(p.text_dim),
                    );
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text(super::widgets::hint(
                                "Type a command, table, column, function or file…",
                            ))
                            .frame(Frame::NONE)
                            .desired_width(f32::INFINITY)
                            .font(egui::TextStyle::Body),
                    );
                    if std::mem::take(&mut self.just_opened) || !r.has_focus() {
                        r.request_focus();
                    }
                    if r.changed() {
                        self.sel = 0;
                    }
                });
                ui.add_space(S1);
                ui.separator();
                if ranked.is_empty() {
                    ui.add_space(S2);
                    ui.label(RichText::new("No match").color(p.text_faint));
                    ui.add_space(S2);
                }
                for (row, (_, i)) in ranked.iter().enumerate() {
                    let it = &items[*i];
                    let selected = row == self.sel;
                    let resp = Frame::new()
                        .fill(if selected {
                            p.surface2
                        } else {
                            egui::Color32::TRANSPARENT
                        })
                        .corner_radius(CornerRadius::same(RADIUS))
                        .inner_margin(Margin::symmetric(S2 as i8, 3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.set_width(ui.available_width());
                                let c = if selected { p.accent_text } else { p.text_dim };
                                ui.label(RichText::new(it.icon).size(15.0).color(c));
                                ui.label(RichText::new(&it.label).color(p.text));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        // W2c: the kind as a badge (column,
                                        // view, function, query file, …).
                                        Frame::new()
                                            .fill(p.surface2)
                                            .stroke(Stroke::new(1.0, p.border))
                                            .corner_radius(CornerRadius::same(RADIUS))
                                            .inner_margin(Margin::symmetric(5, 0))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    RichText::new(it.detail)
                                                        .size(FS_SMALL - 1.0)
                                                        .color(p.text_dim),
                                                );
                                            });
                                        if !it.keys.is_empty() {
                                            key_hint(ui, &it.keys);
                                        }
                                    },
                                );
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    if resp.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                        self.sel = row;
                    }
                    if resp.clicked() {
                        picked = Some(*i);
                    }
                }
                ui.add_space(S1);
                ui.horizontal(|ui| {
                    ui.add_space(S1);
                    for (k, what) in [("↑↓", "move"), ("↵", "run"), ("esc", "close")] {
                        key_hint(ui, k);
                        ui.label(RichText::new(what).size(FS_SMALL).color(p.text_faint));
                        ui.add_space(S3 - S1);
                    }
                });
            });
        if modal.should_close() || picked.is_some() {
            self.open = false;
        }
        picked
    }
}

/// Fuzzy subsequence match, case-insensitive. `None` when some query char is
/// missing; otherwise a score that favours contiguous runs, word starts and
/// an early first match. An empty query matches everything with score 0.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    fuzzy_match(&folded(query), text)
}

/// A query as [`fuzzy_match`] takes it: lower case, no spaces.
fn folded(query: &str) -> Vec<char> {
    query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// [`fuzzy_score`] with the query prepared once for many texts.
fn fuzzy_match(q: &[char], text: &str) -> Option<i32> {
    if q.is_empty() {
        return Some(0);
    }
    let mut score = 0i32;
    let mut qi = 0;
    let mut prev: Option<usize> = None;
    let mut first: Option<usize> = None;
    let mut before: Option<char> = None;
    for (ti, c) in text.chars().flat_map(char::to_lowercase).enumerate() {
        if qi < q.len() && c == q[qi] {
            score += 1;
            if prev.is_some_and(|p| p + 1 == ti) {
                score += 10;
            }
            if before.is_none_or(|b| !b.is_alphanumeric()) {
                score += 8;
            }
            first.get_or_insert(ti);
            prev = Some(ti);
            qi += 1;
        }
        before = Some(c);
    }
    if qi < q.len() {
        return None;
    }
    Some(score - (first.unwrap_or(0) / 4).min(8) as i32)
}

#[cfg(test)]
mod tests {
    use super::fuzzy_score;

    #[test]
    fn empty_query_matches_everything() {
        assert_eq!(fuzzy_score("", "Run statement"), Some(0));
    }

    #[test]
    fn missing_char_does_not_match() {
        assert_eq!(fuzzy_score("xyz", "Run statement"), None);
    }

    #[test]
    fn subsequence_matches_case_insensitive() {
        assert!(fuzzy_score("RS", "run statement").is_some());
        assert!(fuzzy_score("menu", "Open table public.menu").is_some());
    }

    #[test]
    fn contiguous_and_word_start_rank_higher() {
        let exact = fuzzy_score("menu", "Open table public.menu").unwrap();
        let scattered = fuzzy_score("menu", "Make every new user").unwrap();
        assert!(exact > scattered, "{exact} <= {scattered}");
        let start = fuzzy_score("hist", "Toggle history").unwrap();
        let middle = fuzzy_score("hist", "Show this table").unwrap_or(i32::MIN);
        assert!(start > middle);
    }
}
