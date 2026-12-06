//! W4a: the Keymap page — every shortcut from `crate::keymap`, grouped by
//! area, searchable, rebindable (click a chord, press the new keys), with
//! conflicts shown. Changes go to `~/.config/dbreak/keymap.toml` (only what
//! differs from the defaults); demo / screenshot runs keep them in memory.

use egui::{Color32, CornerRadius, Event, Key, Margin, RichText, Sense};

use super::*;
use crate::keymap::{self as km, Area, Chord, Cmd, DEFS, Keymap};
use crate::logging::LogErr;

#[derive(Default)]
pub(super) struct KeymapPage {
    pub open: bool,
    pub search: String,
    /// Waiting for keys: the command, and which chord to replace (None = add).
    pub capture: Option<(Cmd, Option<usize>)>,
}

fn keymap_path() -> Option<std::path::PathBuf> {
    shell::config_path("keymap.toml")
}

/// Load `keymap.toml` at start (persisting runs only).
pub(super) fn load_keymap(persist: bool) -> Option<String> {
    if !persist {
        return None;
    }
    let text = std::fs::read_to_string(keymap_path()?).ok()?;
    match Keymap::from_toml(&text) {
        Ok(k) => {
            km::install(k);
            None
        }
        Err(e) => Some(format!("keymap.toml not read (defaults in use): {e}")),
    }
}

/// Does a row match the search (label, id, area or chord text)?
pub(super) fn row_matches(def: &km::Def, chords: &[Chord], q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let q = q.to_lowercase();
    def.label.to_lowercase().contains(&q)
        || def.id.contains(&q)
        || def.area.label().to_lowercase().contains(&q)
        || chords
            .iter()
            .any(|c| c.label().to_lowercase().contains(&q) || c.to_config().to_lowercase() == q)
}

/// Areas live while the caret is in a text field.
fn typing_area(a: Area) -> bool {
    matches!(a, Area::Console | Area::Navigation | Area::Window)
}

fn is_function_key(k: Key) -> bool {
    let n = k.name();
    n.len() > 1 && n.starts_with('F') && n[1..].chars().all(|c| c.is_ascii_digit())
}

fn is_modifier_only(e: &Event) -> bool {
    // egui sends no key events for bare modifiers; keep the guard for clarity.
    !matches!(e, Event::Key { pressed: true, .. })
}

impl DBreakApp {
    fn save_keymap(&mut self, k: Keymap) {
        km::install(k.clone());
        if !self.persist {
            return;
        }
        let Some(p) = keymap_path() else {
            return;
        };
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).log_warn("create the keymap dir");
        }
        if let Err(e) = std::fs::write(&p, k.to_toml()) {
            self.log(format!("keymap not saved: {e}"), true);
        }
    }

    /// While a chord is being recorded, every key goes to it (call first in
    /// the frame so no other handler sees the keys).
    pub(super) fn keymap_capture(&mut self, ctx: &egui::Context) {
        let Some((cmd, slot)) = self.keymap_page.capture else {
            return;
        };
        let mut got: Option<Option<Chord>> = None;
        ctx.input_mut(|i| {
            for e in &i.events {
                if is_modifier_only(e) {
                    continue;
                }
                if let Event::Key { key, modifiers, .. } = e {
                    got = Some(if *key == Key::Escape && modifiers.is_none() {
                        None
                    } else {
                        Some(Chord::from_event(*key, *modifiers))
                    });
                    break;
                }
            }
            i.events
                .retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_) | Event::Paste(_)));
        });
        let Some(got) = got else {
            return;
        };
        self.keymap_page.capture = None;
        let Some(chord) = got else {
            return;
        };
        if typing_area(km::def(cmd).area) && chord.is_bare() && !is_function_key(chord.key) {
            self.notify(
                ToastKind::Error,
                format!(
                    "{} alone would type into the editor; add ⌘, ⌃ or ⌥",
                    chord.label()
                ),
            );
            return;
        }
        let mut k = km::current();
        let mut chords = k.chords(cmd);
        match slot {
            Some(n) if n < chords.len() => chords[n] = chord,
            _ if !chords.contains(&chord) => chords.push(chord),
            _ => {}
        }
        let clash = k.clashes(cmd, chord);
        k.set(cmd, chords);
        self.save_keymap(k);
        if !clash.is_empty() {
            let names: Vec<&str> = clash.iter().map(|c| km::def(*c).label).collect();
            self.notify(
                ToastKind::Error,
                format!("{} is also bound to: {}", chord.label(), names.join(", ")),
            );
        }
    }

    pub(super) fn keymap_window(&mut self, ctx: &egui::Context) {
        if !self.keymap_page.open {
            return;
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        let mut open = true;
        let k = km::current();
        let conflicts = k.conflicts();
        let mut new_k: Option<Keymap> = None;
        let capture = self.keymap_page.capture;
        let mut start_capture: Option<(Cmd, Option<usize>)> = None;
        let list_h = (ctx.content_rect().height() - 260.0).clamp(200.0, 520.0);
        let shown = crate::ui::dialog::modal(
            ctx,
            "keymap",
            icon::KEYBOARD,
            "Keymap",
            crate::ui::dialog::W_L,
            false,
            |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                k != Keymap::default(),
                                egui::Button::new(format!(
                                    "{}  Reset to defaults",
                                    icon::ARROW_COUNTER_CLOCKWISE
                                )),
                            )
                            .clicked()
                        {
                            let mut d = k.clone();
                            d.reset_all();
                            new_k = Some(d);
                        }
                        if conflicts.is_empty() {
                            w::badge(ui, "no conflicts", p.success, p.surface2);
                        } else {
                            w::badge(
                                ui,
                                &match conflicts.len() {
                                    1 => "1 conflict".to_owned(),
                                    n => format!("{n} conflicts"),
                                },
                                p.danger,
                                p.danger_bg,
                            );
                        }
                        search_box(ui, &mut self.keymap_page.search, "Search actions or keys…");
                    });
                });
                ui.label(
                    RichText::new(
                        "click a shortcut to change it, press the new keys (Esc cancels) · \
                         grey rows are handled by their widget",
                    )
                    .size(FS_SMALL)
                    .color(p.text_faint),
                );
                ui.add_space(S1);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(list_h)
                    .show(ui, |ui| {
                        for area in Area::ALL {
                            let rows: Vec<&km::Def> = DEFS
                                .iter()
                                .filter(|d| d.area == area)
                                .filter(|d| {
                                    row_matches(d, &k.chords(d.cmd), &self.keymap_page.search)
                                })
                                .collect();
                            if rows.is_empty() {
                                continue;
                            }
                            ui.add_space(S2);
                            ui.label(
                                RichText::new(area.label().to_uppercase())
                                    .size(FS_SMALL)
                                    .color(p.text_dim)
                                    .family(crate::ui::tokens::semibold()),
                            );
                            egui::Grid::new(("keymap_area", area.label()))
                                .num_columns(3)
                                .striped(true)
                                .spacing([S3, 4.0])
                                .min_col_width(60.0)
                                .show(ui, |ui| {
                                    for d in rows {
                                        let chords = k.chords(d.cmd);
                                        let fg = if d.fixed { p.text_faint } else { p.text };
                                        let clashes: Vec<&(Cmd, Cmd, Chord)> = conflicts
                                            .iter()
                                            .filter(|(a, b, _)| *a == d.cmd || *b == d.cmd)
                                            .collect();
                                        ui.horizontal(|ui| {
                                            ui.set_min_width(300.0);
                                            ui.label(RichText::new(d.label).color(fg));
                                            if !k.is_default(d.cmd) {
                                                ui.label(
                                                    RichText::new("changed")
                                                        .size(FS_SMALL)
                                                        .color(p.yolk_text),
                                                );
                                            }
                                        });
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            for (n, c) in chords.iter().enumerate() {
                                                let rec = capture == Some((d.cmd, Some(n)));
                                                let bad = clashes.iter().any(|(_, _, x)| x == c);
                                                let r = chord_chip(
                                                    ui,
                                                    p,
                                                    &if rec {
                                                        "press keys…".into()
                                                    } else {
                                                        c.label()
                                                    },
                                                    rec,
                                                    bad,
                                                    d.fixed,
                                                );
                                                if !d.fixed && r.clicked() {
                                                    start_capture = Some((d.cmd, Some(n)));
                                                }
                                                if !d.fixed && r.secondary_clicked() {
                                                    let mut v = chords.clone();
                                                    v.remove(n);
                                                    let mut nk = k.clone();
                                                    nk.set(d.cmd, v);
                                                    new_k = Some(nk);
                                                }
                                                r.on_hover_text(if d.fixed {
                                                    "handled by its widget".to_owned()
                                                } else {
                                                    format!(
                                                        "{}\nclick: change · right-click: remove",
                                                        c.to_config()
                                                    )
                                                });
                                            }
                                            if !d.fixed {
                                                let rec = capture == Some((d.cmd, None));
                                                if rec {
                                                    chord_chip(
                                                        ui,
                                                        p,
                                                        "press keys…",
                                                        true,
                                                        false,
                                                        false,
                                                    );
                                                } else if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new(icon::PLUS)
                                                                .color(p.text_dim),
                                                        )
                                                        .frame(false),
                                                    )
                                                    .on_hover_text("add a shortcut")
                                                    .clicked()
                                                {
                                                    start_capture = Some((d.cmd, None));
                                                }
                                            }
                                        });
                                        ui.horizontal(|ui| {
                                            if let Some((a, b, c)) = clashes.first() {
                                                let other = if *a == d.cmd { *b } else { *a };
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} {} also: {}",
                                                        icon::WARNING,
                                                        c.label(),
                                                        km::def(other).label
                                                    ))
                                                    .size(FS_SMALL)
                                                    .color(p.danger),
                                                );
                                            }
                                            if !d.fixed
                                                && !k.is_default(d.cmd)
                                                && w::icon_button(
                                                    ui,
                                                    icon::ARROW_COUNTER_CLOCKWISE,
                                                    "back to the default",
                                                )
                                                .clicked()
                                            {
                                                let mut nk = k.clone();
                                                nk.reset(d.cmd);
                                                new_k = Some(nk);
                                            }
                                        });
                                        ui.end_row();
                                    }
                                });
                        }
                    });
                crate::ui::dialog::footer(ui, |ui| {
                    if crate::ui::dialog::primary(ui, "Done", true, false).clicked() {
                        open = false;
                    }
                });
            },
        );
        if shown.cancel && capture.is_none() {
            open = false;
        }
        if let Some(c) = start_capture {
            self.keymap_page.capture = Some(c);
        }
        if let Some(nk) = new_k {
            self.save_keymap(nk);
        }
        if !open {
            self.keymap_page.open = false;
            self.keymap_page.capture = None;
        }
    }

    /// Demo "keymap": the page open, one changed binding that clashes and a
    /// chord being recorded (in memory only).
    pub(super) fn keymap_demo(&mut self) {
        if self.demo_state != 0 {
            return;
        }
        let mut k = Keymap::default();
        if let Some(c) = Chord::parse("cmd+B") {
            k.set(Cmd::JoinLines, vec![c]);
        }
        if let Some(c) = Chord::parse("cmd+alt+F") {
            k.set(Cmd::FormatFile, vec![c]);
        }
        km::install(k);
        self.keymap_page.open = true;
        self.keymap_page.capture = Some((Cmd::FormatStatement, Some(0)));
        self.demo_state = 3;
    }
}

fn chord_chip(
    ui: &mut egui::Ui,
    p: &Palette,
    text: &str,
    recording: bool,
    bad: bool,
    fixed: bool,
) -> egui::Response {
    let (fg, bg, stroke) = if recording {
        (p.on_accent, p.accent, p.accent)
    } else if bad {
        (p.danger, p.danger_bg, p.danger)
    } else if fixed {
        (p.text_faint, Color32::TRANSPARENT, p.border)
    } else {
        (p.text, p.surface2, p.border)
    };
    egui::Frame::new()
        .fill(bg)
        .stroke(egui::Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| {
            // Inter has the key symbols (⌘ ⌥ ⇧ ⌃); the mono font does not.
            ui.label(RichText::new(text).color(fg));
        })
        .response
        .interact(Sense::click())
        .on_hover_cursor(if fixed {
            egui::CursorIcon::Default
        } else {
            egui::CursorIcon::PointingHand
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_finds_rows_by_label_id_area_and_keys() {
        let d = km::def(Cmd::FormatStatement);
        let chords = Keymap::default().chords(Cmd::FormatStatement);
        assert!(row_matches(d, &chords, ""));
        assert!(row_matches(d, &chords, "FORMAT"));
        assert!(row_matches(d, &chords, "console.format"));
        assert!(row_matches(d, &chords, "console"));
        assert!(row_matches(d, &chords, "cmd+alt+l"));
        assert!(!row_matches(d, &chords, "terminal"));
    }

    #[test]
    fn bare_keys_are_refused_only_where_people_type() {
        assert!(typing_area(Area::Console));
        assert!(!typing_area(Area::Erd));
        assert!(is_function_key(Key::F5));
        assert!(is_function_key(Key::F12));
        assert!(!is_function_key(Key::F));
    }
}
