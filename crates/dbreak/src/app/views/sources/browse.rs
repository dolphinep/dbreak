//! X12 C: the Browse… button beside the Database field (PostgreSQL /
//! MySQL). It checks the fields a connection needs, then lists the
//! server's databases with the form's values on a background thread (the
//! same path as Test connection: password command, SSH tunnel, the typed
//! or stored password) and shows them in a small list under the field; a
//! click fills the field. Errors are said under the field like validation
//! errors.

use std::sync::mpsc::Receiver;

use super::editor::{mark, message};
use super::validate::{Severity, connect_errors};
use super::*;

/// More entries than this get a filter box.
const FILTER_FROM: usize = 8;

/// The Browse… button's state.
#[derive(Default)]
pub(in crate::app) enum Browse {
    #[default]
    Idle,
    /// Listing on a background thread.
    Running(Receiver<Result<Vec<String>, String>>),
    /// The list is open under the field.
    Open { names: Vec<String>, filter: String },
    /// Listing failed: said under the field until the next Browse… or edit.
    Failed(String),
}

/// The names of `names` that `filter` keeps (substring, ignoring case).
pub(super) fn filtered<'a>(names: &'a [String], filter: &str) -> Vec<&'a str> {
    let f = filter.trim().to_lowercase();
    names
        .iter()
        .map(String::as_str)
        .filter(|n| f.is_empty() || n.to_lowercase().contains(&f))
        .collect()
}

impl SourceEditor {
    /// Browse… clicked: `true` when the fields a connection needs are fine;
    /// otherwise they show their errors and the first one gets the focus.
    pub(super) fn check_connect(&mut self) -> bool {
        let errs = self.problems();
        let bad: Vec<Field> = connect_errors(&errs).iter().map(|e| e.field).collect();
        for f in &bad {
            self.inline.touch.reveal(*f);
        }
        self.inline.focus = bad.first().copied();
        bad.is_empty()
    }

    /// Browse… is listing (demo runs wait for it).
    #[cfg(feature = "demo")]
    pub(in crate::app) fn browsing(&self) -> bool {
        matches!(self.browse, Browse::Running(_))
    }

    /// Collect a finished listing (every frame).
    pub(super) fn poll_browse(&mut self) {
        if let Browse::Running(rx) = &self.browse
            && let Ok(r) = rx.try_recv()
        {
            self.browse = match r {
                Ok(names) => Browse::Open {
                    names,
                    filter: String::new(),
                },
                Err(e) => Browse::Failed(e),
            };
        }
    }
}

/// The Browse… button (right of the Database field); `true` when clicked.
pub(super) fn button(ui: &mut egui::Ui, e: &SourceEditor) -> bool {
    if matches!(e.browse, Browse::Running(_)) {
        ui.spinner();
        ui.add_enabled(false, egui::Button::new("Browse…"))
            .on_disabled_hover_text("listing the server's databases…");
        return false;
    }
    ui.button(format!("{}  Browse…", icon::LIST_MAGNIFYING_GLASS))
        .on_hover_text("connect with these settings and pick one of the server's databases")
        .clicked()
}

/// Under the Database field: the error of the last Browse… (a danger
/// border on `field` too), or the open list as a popup below `field`.
pub(super) fn below(ui: &mut egui::Ui, p: &Palette, e: &mut SourceEditor, field: egui::Rect) {
    match &mut e.browse {
        Browse::Failed(msg) => {
            mark(ui, p, field, Severity::Error);
            let msg = format!("Browse…: {}", dbreak_core::text::one_line(msg));
            message(ui, p, Severity::Error, &msg);
        }
        Browse::Open { names, filter } => {
            let mut picked = None;
            let mut close = false;
            let id = egui::Id::unique("source_editor_browse_databases");
            let area = egui::Area::new(id)
                .order(egui::Order::Tooltip)
                .fixed_pos(field.left_bottom() + egui::vec2(0.0, 2.0))
                .fade_in(false)
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_width(field.width().max(220.0));
                        if names.len() > FILTER_FROM {
                            let r = ui.add(
                                egui::TextEdit::singleline(filter)
                                    .hint_text(w::hint("filter"))
                                    .desired_width(f32::INFINITY),
                            );
                            if !r.has_focus() && filter.is_empty() {
                                r.request_focus();
                            }
                        }
                        let shown = filtered(names, filter);
                        if shown.is_empty() {
                            ui.label(
                                RichText::new(if names.is_empty() {
                                    "the server lists no databases"
                                } else {
                                    "no database matches"
                                })
                                .size(FS_SMALL)
                                .color(p.text_faint),
                            );
                        }
                        egui::ScrollArea::vertical()
                            .max_height(220.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for n in shown {
                                    let on = n == e.draft.database;
                                    if ui
                                        .add(
                                            egui::Button::selectable(
                                                on,
                                                dbreak_core::text::clip(n, 48),
                                            )
                                            .min_size(egui::vec2(ui.available_width(), 0.0)),
                                        )
                                        .on_hover_text(n)
                                        .clicked()
                                    {
                                        picked = Some(n.to_owned());
                                    }
                                }
                            });
                    });
                });
            // Esc or a click elsewhere closes the list (Esc not the window).
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                close = true;
            }
            let outside = ui.input(|i| {
                i.pointer.any_pressed()
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|at| !area.response.rect.contains(at))
            });
            if let Some(n) = picked {
                e.draft.database = n;
                e.inline.touch.changed(Field::Database);
                close = true;
            }
            if close || outside {
                e.browse = Browse::Idle;
            }
        }
        Browse::Idle | Browse::Running(_) => {}
    }
}

impl DBreakApp {
    /// The password a connection from the editor's form uses: the typed
    /// one, else the one the edited source already has (memory / store; a
    /// database of a server source edits its server).
    pub(super) fn editor_password(&mut self) -> String {
        let Some(e) = self.dialogs.source_editor.as_ref() else {
            return String::new();
        };
        if e.password_changed {
            return e.password.clone();
        }
        let id = e.editing.clone().unwrap_or_default();
        self.src_index(&id)
            .and_then(|si| self.known_password(si))
            .unwrap_or_default()
    }

    /// X12 C: Browse… clicked: check the connection fields, then list the
    /// server's databases with the form's values on a background thread.
    pub(in crate::app) fn start_browse(&mut self) {
        let Some(e) = self.dialogs.source_editor.as_mut() else {
            return;
        };
        if !e.check_connect() {
            e.browse = Browse::Idle;
            return;
        }
        let ds = e.folded();
        let pw = self.editor_password();
        let mut info = ConnectionInfo::from_source(&ds, pw);
        info.read_only = true;
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        crate::logging::spawn("browse-databases", move || {
            let r = db::list_server_databases(&info)
                .map(|v| v.into_iter().map(|d| d.name).collect())
                .map_err(|e| db::describe(&e));
            tx.send(r).log_debug("browse databases: editor closed");
            ctx.request_repaint();
        });
        if let Some(e) = self.dialogs.source_editor.as_mut() {
            e.browse = Browse::Running(rx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_keeps_names_containing_it_ignoring_case() {
        let names: Vec<String> = ["shop", "Shop_Archive", "analytics", "ร้านค้า"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(
            filtered(&names, ""),
            ["shop", "Shop_Archive", "analytics", "ร้านค้า"]
        );
        assert_eq!(filtered(&names, " SHOP "), ["shop", "Shop_Archive"]);
        assert_eq!(filtered(&names, "ค้า"), ["ร้านค้า"]);
        assert!(filtered(&names, "zzz").is_empty());
    }
}
