//! Small building blocks every screen uses: icon buttons, toolbar groups,
//! chips, panel headers, key hints, empty states.

use egui::{Color32, CornerRadius, Frame, Margin, Response, RichText, Sense, Stroke, Ui, vec2};

use super::tokens::{FS_SMALL, RADIUS, S1, S2, S3, pal, semibold};

/// Phosphor icons (regular weight), e.g. `icon::PLAY`.
pub use egui_phosphor::regular as icon;

pub const ICON_SIZE: f32 = 15.0;

pub fn icon_text(icon: &str) -> RichText {
    RichText::new(icon).size(ICON_SIZE)
}

/// Frameless icon button with a tooltip; hover shows a soft background.
pub fn icon_button(ui: &mut Ui, icon: &str, tip: &str) -> Response {
    icon_button_enabled(ui, true, icon, tip)
}

pub fn icon_button_enabled(ui: &mut Ui, enabled: bool, icon: &str, tip: &str) -> Response {
    let r = ui.add_enabled(
        enabled,
        egui::Button::new(icon_text(icon))
            .frame_when_inactive(false)
            .min_size(vec2(26.0, 24.0)),
    );
    name_icon(&r, enabled, tip);
    if enabled {
        r.on_hover_text(tip)
    } else {
        r.on_disabled_hover_text(tip)
    }
}

/// An icon-only button's name for screen readers: its tooltip, not the
/// icon font's private-use character.
pub fn name_icon(r: &Response, enabled: bool, name: &str) {
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
}

/// Icon button that stays highlighted (accent) while `on` is true.
pub fn icon_toggle(ui: &mut Ui, on: &mut bool, icon: &str, tip: &str) -> Response {
    let p = pal(ui);
    let mut text = icon_text(icon);
    if *on {
        text = text.color(p.accent_text);
    }
    let mut r = ui
        .add(
            egui::Button::new(text)
                .frame_when_inactive(*on)
                .fill(if *on {
                    p.surface2
                } else {
                    Color32::TRANSPARENT
                })
                .min_size(vec2(26.0, 24.0)),
        )
        .on_hover_text(tip);
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    let on = *on;
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, tip));
    r
}

/// Frameless button with an icon and a label ("▶ Run").
pub fn icon_label_button(
    ui: &mut Ui,
    enabled: bool,
    icon: &str,
    label: &str,
    tip: &str,
) -> Response {
    let r = ui.add_enabled(
        enabled,
        egui::Button::new(format!("{icon}  {label}"))
            .frame_when_inactive(false)
            .min_size(vec2(0.0, 24.0)),
    );
    if enabled {
        r.on_hover_text(tip)
    } else {
        r.on_disabled_hover_text(tip)
    }
}

/// The one strong action of a group (mint fill). Disabled = flat and faint,
/// so "nothing to submit" is obvious at a glance.
pub fn primary_button(ui: &mut Ui, enabled: bool, icon: &str, label: &str) -> Response {
    let p = pal(ui);
    let (fill, fg, stroke) = if enabled {
        (p.accent, p.on_accent, Stroke::NONE)
    } else {
        (
            Color32::TRANSPARENT,
            p.text_faint,
            Stroke::new(1.0, p.border),
        )
    };
    let text = RichText::new(format!("{icon}  {label}"))
        .color(fg)
        .family(semibold());
    let button = egui::Button::new(text)
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(RADIUS))
        .min_size(vec2(0.0, 24.0));
    // Draw "disabled" ourselves: egui's disabled fade would also fade the fill.
    let r = ui.add(button.sense(if enabled {
        Sense::click()
    } else {
        Sense::hover()
    }));
    if enabled {
        r.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        name_icon(&r, false, label);
        r
    }
}

/// A rounded strip that groups related toolbar buttons.
pub fn toolbar_group<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ui);
    Frame::new()
        .fill(p.surface2)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(Margin::symmetric(2, 1))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                add(ui)
            })
            .inner
        })
        .inner
}

/// Scroll areas drawn into `ui` (and its children) stop hard at the edges
/// of their content: no rubber band past the first / last row or column
/// and no momentum carrying beyond them. egui 0.38 rubber-bands trackpad
/// scrolling by default and leaves the offset unclamped while it does,
/// which in the data grid read as the content "flowing" into empty space
/// (owner's report, cleanup round). With the band off egui clamps the
/// offset to `[0, content - viewport]` every frame, momentum phase included.
pub fn firm_scrolling(ui: &mut Ui) {
    ui.spacing_mut().scroll.kinetic.rubber_band = false;
}

/// A scroll offset clamped to `[0, content - viewport]` (0 when the content
/// fits; a NaN offset becomes 0).
pub fn clamp_scroll(offset: f32, content: f32, viewport: f32) -> f32 {
    let max = (content - viewport).max(0.0);
    if offset.is_nan() {
        return 0.0;
    }
    offset.clamp(0.0, max)
}

/// Thin vertical divider between toolbar groups.
pub fn vsep(ui: &mut Ui) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(S2 + 1.0, 18.0), Sense::hover());
    ui.painter()
        .vline(rect.center().x, rect.y_range(), Stroke::new(1.0, p.border));
}

/// Pill with an optional icon: connection state, tx mode, filters, badges.
/// X6b: size of the activity bar icons (one optical size for all of them).
pub const ACTIVITY_ICON: f32 = 20.0;

/// X6b: an activity bar icon, centred in `rect` by its ink (not its line
/// box), so glyphs of different heights sit on one visual centre.
pub fn activity_icon(ui: &Ui, rect: egui::Rect, glyph: &str, color: Color32) {
    let g = ui.painter().layout_no_wrap(
        glyph.to_owned(),
        egui::FontId::new(ACTIVITY_ICON, crate::ui::fonts::icons()),
        color,
    );
    let ink = if g.mesh_bounds.is_positive() {
        g.mesh_bounds
    } else {
        egui::Rect::from_min_size(egui::Pos2::ZERO, g.size())
    };
    let pos = rect.center() - ink.center().to_vec2();
    ui.painter().galley(pos, g, color);
}

pub fn chip(ui: &mut Ui, icon: Option<&str>, text: &str, fg: Color32, bg: Color32) -> Response {
    let label = match icon {
        Some(i) => format!("{i} {text}"),
        None => text.to_owned(),
    };
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(S2 as i8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(label).color(fg).size(FS_SMALL + 1.0));
        })
        .response
}

/// Small count badge ("1 change").
pub fn badge(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) -> Response {
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .color(fg)
                    .size(FS_SMALL)
                    .family(semibold()),
            );
        })
        .response
}

/// Coloured dot (connection state etc.).
pub fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

/// X15: an outlined dot (a connection closed while idle).
pub fn hollow_dot(ui: &mut Ui, color: Color32) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter()
        .circle_stroke(rect.center(), 3.0, Stroke::new(1.2, color));
    r
}

/// Header of a side panel: small caps title left, actions right.
pub fn panel_header(ui: &mut Ui, title: &str, actions: impl FnOnce(&mut Ui)) {
    panel_header_count(ui, title, None, actions);
}

/// [`panel_header`] with a count after the title ("EXPLORER  17", the
/// count fainter). X15 review R7: the actions are laid out first, from the
/// right; the title and count take what is left and end in "…" when the
/// panel is narrow, instead of being drawn over.
pub fn panel_header_count(
    ui: &mut Ui,
    title: &str,
    count: Option<usize>,
    actions: impl FnOnce(&mut Ui),
) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.set_min_height(28.0);
        ui.add_space(S1);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Icon buttons carry their own padding: packed closer, the
            // title keeps more of the panel.
            ui.spacing_mut().item_spacing.x = 2.0;
            actions(ui);
            ui.add_space(S1);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let font = egui::FontId::new(FS_SMALL, semibold());
                let mut job = egui::text::LayoutJob::default();
                job.append(
                    &title.to_uppercase(),
                    0.0,
                    egui::TextFormat::simple(font.clone(), p.text_dim),
                );
                if let Some(n) = count {
                    job.append(
                        &n.to_string(),
                        S1 + 2.0,
                        egui::TextFormat::simple(font, p.text_faint),
                    );
                }
                ui.add(egui::Label::new(job).truncate());
            });
        });
    });
}

/// A keyboard shortcut drawn as a key cap ("⌘↵").
pub fn key_hint(ui: &mut Ui, keys: &str) -> Response {
    let p = pal(ui);
    Frame::new()
        .fill(p.surface2)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(5, 0))
        .show(ui, |ui| {
            // Inter has the key symbols (⌘ ⇧ ⌃ ↵); the mono font does not.
            ui.label(RichText::new(keys).size(FS_SMALL).color(p.text_dim));
        })
        .response
}

/// Centred placeholder for an empty area: big icon, title, hint, key hints.
pub fn empty_state(ui: &mut Ui, icon: &str, title: &str, hint: &str, keys: &[(&str, &str)]) {
    let p = pal(ui);
    ui.vertical_centered(|ui| {
        let top = (ui.available_height() * 0.5 - 70.0).max(S3);
        ui.add_space(top);
        ui.label(RichText::new(icon).size(34.0).color(p.text_faint));
        ui.add_space(S2);
        ui.label(
            RichText::new(title)
                .family(semibold())
                .size(14.0)
                .color(p.text_dim),
        );
        ui.label(RichText::new(hint).color(p.text_faint));
        ui.add_space(S2);
        for (k, what) in keys {
            ui.horizontal(|ui| {
                // Centre the row: measure roughly, then pad.
                let w = 160.0;
                ui.add_space(((ui.available_width() - w) * 0.5).max(0.0));
                key_hint(ui, k);
                ui.label(RichText::new(*what).color(p.text_faint));
            });
        }
    });
}

/// A framed message strip (errors near the grid, chain prompt).
pub fn callout<R>(ui: &mut Ui, color: Color32, bg: Color32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let resp = Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(Margin {
            left: (S3 as i8),
            right: S2 as i8,
            top: S2 as i8,
            bottom: S2 as i8,
        })
        .show(ui, add);
    let r = resp.response.rect;
    ui.painter().rect_filled(
        egui::Rect::from_min_size(r.min, vec2(3.0, r.height())),
        CornerRadius {
            nw: RADIUS,
            sw: RADIUS,
            ne: 0,
            se: 0,
        },
        color,
    );
    resp.inner
}

/// X14: the placeholder of an input, for `TextEdit::hint_text` — italics in
/// the theme's `placeholder` colour, so an empty field never reads as a
/// filled one (the typed value stays `text`). Every hint goes through this;
/// a test greps the sources for a `hint_text(` without it.
pub fn hint(text: impl Into<String>) -> RichText {
    RichText::new(text)
        .italics()
        .color(super::tokens::active().placeholder)
}

/// X14: an editable combo — a text field with a drop-down of `options`
/// beside it: pick an entry, or type any value (`varchar(40)`, a custom
/// type). `selected` = the entry the text is (highlighted in the list);
/// None with text = custom, said at the top of the list.
pub fn combo_text(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    options: &[&str],
    selected: Option<usize>,
    width: f32,
    placeholder: &str,
) -> ComboText {
    let mut changed = false;
    let mut popup = egui::Id::NULL;
    ui.push_id(id_salt, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            changed |= ui
                .add(
                    egui::TextEdit::singleline(text)
                        .font(egui::TextStyle::Monospace)
                        .hint_text(hint(placeholder))
                        .desired_width((width - 18.0).max(24.0)),
                )
                .changed();
            // egui keeps a combo's open state under `<button id>.with("popup")`,
            // the button id made from `IdSalt::new(salt)`.
            popup = ui
                .make_persistent_id(egui::IdSalt::new("pick"))
                .with("popup");
            egui::ComboBox::from_id_salt("pick")
                .selected_text("")
                .width(14.0)
                .height(320.0)
                .show_ui(ui, |ui| {
                    if selected.is_none() && !text.trim().is_empty() {
                        ui.label(hint(format!("custom: {}", text.trim())));
                        ui.separator();
                    }
                    for (i, o) in options.iter().enumerate() {
                        if ui
                            .selectable_label(selected == Some(i), RichText::new(*o).monospace())
                            .clicked()
                            && text.as_str() != *o
                        {
                            *text = (*o).to_owned();
                            changed = true;
                        }
                    }
                })
                .response
                .on_hover_text("pick from the list, or type any value");
        });
    });
    ComboText { changed, popup }
}

/// What [`combo_text`] did.
#[derive(Clone, Copy, Debug)]
pub struct ComboText {
    /// The text changed (typed or picked).
    pub changed: bool,
    /// Id of the drop-down's open state (`egui::Popup::open_id` opens it).
    pub popup: egui::Id,
}

/// X14: an ordered multi-pick (index columns, FK columns): the picked
/// values as numbered chips in order, each with a remove button, then a
/// drop-down of the `options` not picked yet. Order = pick order (remove
/// and add again to move one to the end). True when `picked` changed.
pub fn ordered_pick(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    picked: &mut Vec<String>,
    options: &[String],
    add_label: &str,
) -> bool {
    let p = pal(ui);
    let mut changed = false;
    ui.push_id(id_salt, |ui| {
        ui.horizontal_wrapped(|ui| {
            let mut remove = None;
            for (i, v) in picked.iter().enumerate() {
                Frame::new()
                    .fill(p.surface2)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(S2 as i8, 1))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.x = S1;
                        ui.label(
                            RichText::new(format!("{}", i + 1))
                                .size(FS_SMALL)
                                .color(p.text_faint),
                        );
                        ui.label(RichText::new(v).monospace().color(p.text));
                        if ui
                            .add(egui::Button::new(icon_text(icon::X).size(FS_SMALL)).frame(false))
                            .on_hover_text("remove")
                            .clicked()
                        {
                            remove = Some(i);
                        }
                    });
            }
            if let Some(i) = remove {
                picked.remove(i);
                changed = true;
            }
            let left: Vec<&String> = options.iter().filter(|o| !picked.contains(o)).collect();
            ui.add_enabled_ui(!left.is_empty(), |ui| {
                egui::ComboBox::from_id_salt("add")
                    .selected_text(hint(add_label))
                    .height(320.0)
                    .show_ui(ui, |ui| {
                        for o in left {
                            if ui
                                .selectable_label(false, RichText::new(o).monospace())
                                .clicked()
                            {
                                picked.push(o.clone());
                                changed = true;
                            }
                        }
                    });
            });
        });
    });
    changed
}

/// Text input without its own frame, for use inside a chip / group.
pub fn bare_input<'t>(text: &'t mut String, hint: &str, width: f32) -> egui::TextEdit<'t> {
    // Cleanup round: centred in a fixed-height line, so the hint and the
    // typed text sit in the middle of the box drawn around them (the find
    // bar's hint sat at the top of its taller, rounded box).
    egui::TextEdit::singleline(text)
        .hint_text(self::hint(hint))
        .frame(Frame::NONE)
        .margin(Margin::symmetric(S1 as i8, 2))
        .align(egui::Align2::LEFT_CENTER)
        .min_size(vec2(0.0, INPUT_H))
        .desired_width(width)
}

/// Height of a [`bare_input`] line: the WHERE box, Find in page, the
/// explorer / history search fields. Their frames add no vertical margin.
pub const INPUT_H: f32 = 22.0;

/// X1 segmented control (uxui §2.9): one choice of a few. The chosen one
/// has a raised fill and a strong outline; the others are plain text.
/// `options`: (value, label, enabled, tooltip). Returns true on a change.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    value: &mut T,
    options: &[(T, &str, bool, &str)],
) -> bool {
    let p = pal(ui);
    let mut changed = false;
    Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (v, label, enabled, tip) in options {
                    let on = *value == *v;
                    let text = RichText::new(*label).color(if on { p.text } else { p.text_dim });
                    let b = egui::Button::new(text)
                        .fill(if on { p.surface2 } else { Color32::TRANSPARENT })
                        .stroke(if on {
                            Stroke::new(1.0, p.border_strong)
                        } else {
                            Stroke::NONE
                        })
                        .frame_when_inactive(on)
                        .corner_radius(CornerRadius::same(RADIUS - 1))
                        .min_size(vec2(0.0, 22.0));
                    let mut r = ui.add_enabled(*enabled, b);
                    if !tip.is_empty() {
                        r = if *enabled {
                            r.on_hover_text(*tip)
                        } else {
                            r.on_disabled_hover_text(*tip)
                        };
                    }
                    if r.clicked() && !on {
                        *value = *v;
                        changed = true;
                    }
                }
            });
        });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                rust_files(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }

    /// X14: every `hint_text` in the workspace takes its text from [`hint`]
    /// (placeholder colour + italics), never a plain string.
    #[test]
    fn every_hint_uses_the_placeholder_role() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates dir");
        let mut files = Vec::new();
        rust_files(crates, &mut files);
        assert!(files.len() > 50, "found {} files", files.len());
        let needle = concat!(".hint", "_text(");
        let mut bad = Vec::new();
        let mut seen = 0;
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap_or_default();
            for (at, _) in text.match_indices(needle) {
                seen += 1;
                let rest = text[at + needle.len()..].trim_start();
                let call: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
                    .collect();
                if !(call.ends_with("hint") && rest[call.len()..].starts_with('(')) {
                    let line = text[..at].lines().count();
                    bad.push(format!("{}:{line}", f.display()));
                }
            }
        }
        assert!(seen >= 50, "only {seen} hints found");
        assert!(bad.is_empty(), "hint_text without widgets::hint: {bad:?}");
    }

    #[test]
    fn hint_is_italic_in_the_placeholder_colour() {
        let h = hint("type here");
        assert_eq!(h.text(), "type here");
        let job = egui::WidgetText::from(h).into_layout_job(
            &egui::Style::default(),
            egui::FontSelection::Default,
            egui::Align::LEFT,
        );
        let fmt = &job.sections[0].format;
        assert!(fmt.italics);
        assert_eq!(fmt.color, super::super::tokens::active().placeholder);
    }
}
