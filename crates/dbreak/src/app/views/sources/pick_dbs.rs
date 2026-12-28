//! X15 (C1): which databases of a server source the explorer shows. The
//! count badge beside a server source (and its "(N hidden)" hint) opens a
//! checklist of the last listing; Save writes `databases = [...]` to the
//! source in workspace.toml (every database ticked = no key) and closes the
//! opened databases it hides. MCP `list_sources` follows the same filter.

use std::collections::BTreeSet;

use super::super::confirm::ConfirmWhat;

use super::*;

/// Lists longer than this get a search box.
const SEARCH_FROM: usize = 8;

/// The open "Databases shown" popup of a server source.
#[derive(Clone, Debug)]
pub(in crate::app) struct DbPicker {
    /// The server source's id.
    pub source: String,
    /// The ticked databases.
    pub checked: BTreeSet<String>,
    /// Every name a listing gave since the popup opened (a Refresh ticks
    /// the new ones the way the saved filter would show them).
    seen: BTreeSet<String>,
    pub search: String,
    /// Under the badge.
    pub anchor: egui::Pos2,
    pub opened_at: f64,
    /// X15 review R5: last frame time the picker waited behind its
    /// "Hide databases?" confirmation (Esc / the click that closed that
    /// dialog must not close the picker too).
    resumed: f64,
    /// The filter field still has to take the keyboard (first frame shown).
    focus_search: bool,
}

impl DbPicker {
    pub fn new(ds: &DataSource, listed: &[db::DatabaseInfo], anchor: egui::Pos2, now: f64) -> Self {
        let mut p = DbPicker {
            source: ds.id.clone(),
            checked: BTreeSet::new(),
            seen: BTreeSet::new(),
            search: String::new(),
            anchor,
            opened_at: now,
            resumed: f64::NEG_INFINITY,
            focus_search: true,
        };
        p.merge(ds, listed);
        p
    }

    /// Take in a (new) listing: names not seen before are ticked when the
    /// saved filter shows them; the user's ticks on the others stay.
    pub fn merge(&mut self, ds: &DataSource, listed: &[db::DatabaseInfo]) {
        for d in listed {
            if self.seen.insert(d.name.clone()) && ds.shows_database(&d.name) {
                self.checked.insert(d.name.clone());
            }
        }
    }
}

/// How many of the `listed` databases source `ds` hides.
pub(super) fn hidden_count(ds: &DataSource, listed: &[db::DatabaseInfo]) -> usize {
    listed
        .iter()
        .filter(|d| !ds.shows_database(&d.name))
        .count()
}

/// The listed databases whose name contains `search` (ASCII case ignored).
pub(super) fn matching<'a>(
    listed: &'a [db::DatabaseInfo],
    search: &str,
) -> Vec<&'a db::DatabaseInfo> {
    let q = search.trim().to_ascii_lowercase();
    listed
        .iter()
        .filter(|d| q.is_empty() || d.name.to_ascii_lowercase().contains(&q))
        .collect()
}

/// The server source's count badge as a button (`shown` databases).
pub(super) fn count_button(ui: &mut egui::Ui, shown: usize) -> egui::Response {
    let p = pal(ui);
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(6.0, 1.0);
        ui.add(
            egui::Button::new(
                RichText::new(format!("{shown} {}", icon::CARET_DOWN))
                    .size(FS_SMALL)
                    .family(crate::ui::tokens::semibold())
                    .color(p.text_dim),
            )
            .fill(p.surface2)
            .corner_radius(CornerRadius::same(8)),
        )
    })
    .inner
}

impl DBreakApp {
    /// The badge (or the hidden hint) of server source `si` was clicked:
    /// open its popup (a second click closes it). Not listed yet: ask.
    pub(in crate::app) fn open_db_picker(&mut self, si: usize, anchor: egui::Pos2) {
        let s = &self.sources[si];
        if self
            .dialogs
            .db_picker
            .as_ref()
            .is_some_and(|p| p.source == s.ds.id)
        {
            self.dialogs.db_picker = None;
            return;
        }
        let listed = match &s.databases {
            Some(Ok(l)) => l.as_slice(),
            _ => &[],
        };
        let now = self.ctx.input(|i| i.time);
        self.dialogs.db_picker = Some(DbPicker::new(&s.ds, listed, anchor, now));
        if s.databases.is_none() {
            self.reload_schema(si);
        }
    }

    /// X15 review R5: the consoles that saving `checked` for server source
    /// `source` would close with work in them: "console on shop: open
    /// transaction", one line each.
    pub(in crate::app) fn hide_risks(
        &self,
        source: &str,
        checked: &BTreeSet<String>,
    ) -> Vec<String> {
        let Some(si) = self.src_index(source) else {
            return Vec::new();
        };
        let Some(Ok(listed)) = &self.sources[si].databases else {
            return Vec::new();
        };
        let mut ds = self.sources[si].ds.clone();
        ds.set_shown_databases(listed.iter().map(|d| d.name.as_str()), |d| {
            checked.contains(d)
        });
        let mut out = Vec::new();
        for child in self.children_of(source) {
            let db = &self.sources[child].ds.database;
            if ds.shows_database(db) {
                continue;
            }
            let id = &self.sources[child].ds.id;
            for (ci, c) in self.consoles.iter().enumerate() {
                if c.source == *id
                    && let Some(why) = self.console_unsaved(ci)
                {
                    out.push(format!("{} on {db}: {why}", c.name));
                }
            }
        }
        out
    }

    /// X15 review R5: Save in the picker: apply at once, or first ask when
    /// a database it hides has a console with work in it (the picker stays
    /// open behind the dialog; Cancel returns to it). True = applied.
    pub(super) fn save_db_filter(&mut self, source: &str, checked: &BTreeSet<String>) -> bool {
        let risks = self.hide_risks(source, checked);
        if risks.is_empty() {
            self.apply_db_filter(source, checked);
            return true;
        }
        let Some(si) = self.src_index(source) else {
            return true;
        };
        let name = self.sources[si].ds.name.clone();
        self.dialogs.confirm = Some(Confirm {
            what: ConfirmWhat::HideDatabases {
                source: source.to_owned(),
                checked: checked.clone(),
            },
            title: "Hide databases with unsaved work?".into(),
            reason: format!(
                "Hiding these databases of {name} closes their connections: an open \
                 transaction is rolled back and staged grid edits can no longer be submitted."
            ),
            sql: risks.join("\n"),
            rows: None,
            source_id: source.to_owned(),
            findings: Vec::new(),
            offer_skip: false,
            skip: false,
        });
        false
    }

    /// Save the popup: the filter goes on the source (workspace.toml is
    /// written with the next layout save), opened databases it hides close.
    pub(in crate::app) fn apply_db_filter(&mut self, source: &str, checked: &BTreeSet<String>) {
        let Some(si) = self.src_index(source) else {
            return;
        };
        let Some(Ok(listed)) = &self.sources[si].databases else {
            return;
        };
        let names: Vec<String> = listed.iter().map(|d| d.name.clone()).collect();
        let s = &mut self.sources[si];
        s.ds.set_shown_databases(names.iter().map(String::as_str), |d| checked.contains(d));
        let name = s.ds.name.clone();
        let shown = names.iter().filter(|d| s.ds.shows_database(d)).count();
        self.log(
            if shown == names.len() {
                format!("{name}: shows all {shown} databases")
            } else {
                format!("{name}: shows {shown} of {} databases", names.len())
            },
            false,
        );
        let hidden: Vec<String> = self
            .children_of(source)
            .into_iter()
            .map(|ci| self.sources[ci].ds.database.clone())
            .filter(|d| !self.sources[si].ds.shows_database(d))
            .collect();
        for d in &names {
            if !self.sources[si].ds.shows_database(d) {
                self.tree
                    .set_open(NodeKey::Database(source.to_owned(), d.clone()), false);
            }
        }
        self.close_databases(
            source,
            &hidden,
            "hidden in the explorer, its connection closed",
            false,
        );
    }

    /// The popup, under the badge, while open.
    pub(in crate::app) fn db_picker_window(&mut self, ctx: &egui::Context) {
        let Some(mut pick) = self.dialogs.db_picker.clone() else {
            return;
        };
        let Some(si) = self.src_index(&pick.source) else {
            self.dialogs.db_picker = None;
            return;
        };
        let now = ctx.input(|i| i.time);
        // R5: waiting for the "Hide databases?" answer: keep it, hidden.
        if matches!(
            self.dialogs.confirm,
            Some(Confirm {
                what: ConfirmWhat::HideDatabases { .. },
                ..
            })
        ) {
            pick.resumed = now;
            self.dialogs.db_picker = Some(pick);
            return;
        }
        let p = crate::ui::tokens::active();
        let s = &self.sources[si];
        if let Some(Ok(listed)) = &s.databases {
            pick.merge(&s.ds, listed);
        }
        let mut save = false;
        let mut close = false;
        let mut refresh = false;
        let area = egui::Area::new(egui::Id::unique("db_picker"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .pivot(egui::Align2::LEFT_TOP)
            .fixed_pos(pick.anchor + egui::vec2(0.0, 4.0))
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(280.0);
                    ui.set_max_width(340.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(icon::DATABASE).color(p.accent_text));
                        ui.label(RichText::new("Databases shown").strong());
                        ui.label(RichText::new(&s.ds.name).size(FS_SMALL).color(p.text_faint));
                    });
                    ui.separator();
                    let listed = match &s.databases {
                        Some(Ok(l)) => l,
                        Some(Err(e)) => {
                            ui.label(RichText::new(clip_error(e)).size(FS_SMALL).color(p.danger));
                            if ui.button("Retry").clicked() {
                                refresh = true;
                            }
                            return;
                        }
                        None => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new("listing databases…").color(p.text_faint));
                            });
                            return;
                        }
                    };
                    ui.horizontal(|ui| {
                        if ui.small_button("Select all").clicked() {
                            pick.checked = listed.iter().map(|d| d.name.clone()).collect();
                        }
                        if ui.small_button("None").clicked() {
                            pick.checked.clear();
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if w::icon_button(
                                ui,
                                icon::ARROWS_CLOCKWISE,
                                "Refresh: list the server's databases again",
                            )
                            .clicked()
                            {
                                refresh = true;
                            }
                        });
                    });
                    if listed.len() > SEARCH_FROM {
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut pick.search)
                                .hint_text(w::hint("filter databases"))
                                .desired_width(f32::INFINITY),
                        );
                        // Typing filters at once: the field has the keyboard.
                        if std::mem::take(&mut pick.focus_search) {
                            r.request_focus();
                        }
                    }
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let rows = matching(listed, &pick.search);
                            if rows.is_empty() {
                                ui.label(RichText::new("no database matches").color(p.text_faint));
                            }
                            for d in rows {
                                let mut on = pick.checked.contains(&d.name);
                                let mut r = ui.checkbox(&mut on, &d.name);
                                let mut tip = Vec::new();
                                if let Some(o) = &d.owner {
                                    tip.push(format!("owner {o}"));
                                }
                                if let Some(c) = d.comment.as_deref().filter(|c| !c.is_empty()) {
                                    tip.push(c.to_owned());
                                }
                                if !tip.is_empty() {
                                    r = r.on_hover_text(tip.join("\n"));
                                }
                                if r.changed() {
                                    if on {
                                        pick.checked.insert(d.name.clone());
                                    } else {
                                        pick.checked.remove(&d.name);
                                    }
                                }
                            }
                        });
                    ui.separator();
                    let n = listed
                        .iter()
                        .filter(|d| pick.checked.contains(&d.name))
                        .count();
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{n} of {} shown", listed.len()))
                                .size(FS_SMALL)
                                .color(p.text_faint),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if w::primary_button(ui, true, icon::CHECK, "Save").clicked() {
                                save = true;
                            }
                            if ui.button("Cancel").clicked() {
                                close = true;
                            }
                        });
                    });
                });
            });
        if refresh {
            self.reload_schema(si);
        }
        if save && self.save_db_filter(&pick.source.clone(), &pick.checked) {
            close = true;
        }
        // Just back from the confirmation: its Esc / click is not ours.
        let fresh = now - pick.resumed <= 0.2;
        let clicked_outside = ctx.input(|i| i.pointer.any_pressed())
            && !ctx
                .pointer_interact_pos()
                .is_some_and(|pos| area.response.rect.contains(pos))
            && now - pick.opened_at > 0.2;
        if close
            || (!fresh
                && (ctx.input(|i| i.key_pressed(Key::Escape))
                    || (clicked_outside && self.demo.is_none())))
        {
            self.dialogs.db_picker = None;
        } else {
            self.dialogs.db_picker = Some(pick);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{By, Queryable};

    fn info(name: &str) -> db::DatabaseInfo {
        db::DatabaseInfo {
            name: name.into(),
            owner: None,
            comment: None,
            is_current: false,
        }
    }

    fn server(databases: Option<Vec<String>>) -> DataSource {
        DataSource {
            id: "srv".into(),
            name: "pg16".into(),
            database: String::new(),
            databases,
            ..Default::default()
        }
    }

    #[test]
    fn the_picker_ticks_what_the_filter_shows_and_keeps_ticks_on_refresh() {
        let ds = server(Some(vec!["shop".into()]));
        let mut p = DbPicker::new(&ds, &[info("sales"), info("shop")], egui::Pos2::ZERO, 0.0);
        assert_eq!(p.checked, BTreeSet::from(["shop".to_owned()]));
        p.checked.insert("sales".into());
        // A refresh lists a new database: the filter hides it, the user's
        // tick on `sales` stays.
        p.merge(&ds, &[info("sales"), info("shop"), info("new")]);
        assert_eq!(
            p.checked,
            BTreeSet::from(["sales".to_owned(), "shop".to_owned()])
        );
        let all = server(None);
        assert_eq!(hidden_count(&all, &[info("a"), info("b")]), 0);
        assert_eq!(hidden_count(&ds, &[info("a"), info("shop")]), 1);
        let listed = [info("Shop"), info("sales")];
        let names: Vec<&str> = matching(&listed, "SHO")
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(names, ["Shop"]);
    }

    /// A connected server source with three databases, `shop` opened (a
    /// console bound to it).
    fn app_with_server(ctx: &egui::Context) -> DBreakApp {
        let mut a = DBreakApp::new_with(ctx, "test".into(), true, false);
        let mut s = SourceState::new(server(None), true, ctx);
        s.connected = Some("app@db:5432".into());
        s.databases = Some(Ok(vec![info("sales"), info("shop"), info("staging")]));
        a.sources.insert(0, s);
        a.tree.set_open(NodeKey::Source("srv".into()), true);
        let ci = a.open_database(0, "shop");
        let id = a.sources[ci].ds.id.clone();
        a.bind_console(0, &id);
        a
    }

    /// Through real frames: the badge opens the checklist, unticking two
    /// databases and Save writes the filter (workspace.toml text too),
    /// closes the opened `shop` (its console moves to the server) and the
    /// explorer says "(2 hidden)".
    #[test]
    fn the_badge_checklist_hides_databases_and_closes_an_open_one() {
        let mut h = Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            // egui_dock's split handle has no accessible name (not ours).
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| app_with_server(ui.ctx()));
                    a.shell(ui);
                    a.db_picker_window(ui.ctx());
                },
                None,
            );
        h.run_steps(3);
        h.get(
            By::new()
                .label(&format!("3 {}", icon::CARET_DOWN))
                .role(egui::accesskit::Role::Button),
        )
        .click();
        h.run_steps(3);
        assert!(h.state().as_ref().unwrap().dialogs.db_picker.is_some());
        h.get_by_label("Databases shown");
        let tick = |h: &Harness<'_, Option<DBreakApp>>, name: &str| {
            h.get(By::new().label(name).role(egui::accesskit::Role::CheckBox))
                .click();
        };
        tick(&h, "shop");
        tick(&h, "staging");
        h.run_steps(2);
        h.get_by_label("1 of 3 shown");
        h.get_by_label_contains("Save").click();
        h.run_steps(3);
        {
            let a = h.state().as_ref().unwrap();
            assert!(a.dialogs.db_picker.is_none());
            let srv = &a.sources[a.src_index("srv").unwrap()];
            assert_eq!(srv.ds.databases, Some(vec!["sales".to_owned()]));
            assert!(a.src_index("srv/shop").is_none(), "hidden + open = closed");
            assert_eq!(
                a.consoles[0].source, "srv",
                "its console moved to the server"
            );
            assert!(
                a.workspace_file()
                    .to_toml()
                    .unwrap()
                    .contains("databases = [\"sales\"]")
            );
            assert!(
                a.log
                    .iter()
                    .any(|l| l.text.contains("database shop hidden in the explorer")),
                "{:?}",
                a.log.iter().map(|l| &l.text).collect::<Vec<_>>()
            );
        }
        h.get_by_label("(2 hidden)");
        assert!(h.query_by_label("staging").is_none(), "not in the tree");
        // The hint opens the same popup; Select all + Save drops the filter.
        h.get_by_label("(2 hidden)").click();
        h.run_steps(3);
        h.get_by_label("Select all").click();
        h.run_steps(1);
        h.get_by_label_contains("Save").click();
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        assert_eq!(a.sources[a.src_index("srv").unwrap()].ds.databases, None);
    }

    /// X15 review R5, through real frames: hiding an open database whose
    /// console is in a transaction asks first; Cancel returns to the
    /// picker with nothing changed, "Hide and close" applies it.
    #[test]
    fn hiding_a_database_with_a_transaction_open_asks_first() {
        let mut h = Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let mut a = app_with_server(ui.ctx());
                        a.consoles[0].in_tx = true;
                        a.open_db_picker(0, egui::pos2(20.0, 20.0));
                        a
                    });
                    a.shell(ui);
                    a.confirm_window(ui.ctx());
                    a.db_picker_window(ui.ctx());
                },
                None,
            );
        h.run_steps(3);
        let save = |h: &mut Harness<'_, Option<DBreakApp>>| {
            h.get(
                By::new()
                    .label("shop")
                    .role(egui::accesskit::Role::CheckBox),
            )
            .click();
            h.run_steps(2);
            h.get_by_label_contains("Save").click();
            h.run_steps(3);
        };
        save(&mut h);
        {
            let a = h.state().as_ref().unwrap();
            assert!(a.dialogs.confirm.is_some(), "asks first");
            assert!(a.dialogs.db_picker.is_some(), "the picker waits");
            assert_eq!(a.sources[0].ds.databases, None, "nothing saved yet");
        }
        h.get_by_label("Hide databases with unsaved work?");
        h.get_by_label_contains("console on shop: open transaction");
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        {
            let a = h.state().as_ref().unwrap();
            assert!(a.dialogs.confirm.is_none());
            assert!(
                a.dialogs.db_picker.is_some(),
                "Cancel keeps the picker open"
            );
            assert_eq!(a.sources[0].ds.databases, None);
            assert!(a.src_index("srv/shop").is_some(), "still open");
            assert!(a.consoles[0].in_tx);
        }
        h.get_by_label("Databases shown");
        // `shop` is still unticked in the picker: Save asks again.
        h.get_by_label_contains("Save").click();
        h.run_steps(3);
        h.get_by_label_contains("Hide and close").click();
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        assert!(a.dialogs.confirm.is_none());
        assert!(a.dialogs.db_picker.is_none());
        assert!(a.src_index("srv/shop").is_none(), "closed after the yes");
        let srv = &a.sources[a.src_index("srv").unwrap()];
        assert_eq!(
            srv.ds.databases,
            Some(vec!["sales".to_owned(), "staging".to_owned()])
        );
    }

    /// X15 review R7 / R8, through real frames in the default 270 px
    /// explorer: a server source with a long name, a group, the env badge
    /// and two hidden databases keeps its badges inside the panel (the
    /// "(N hidden)" hint gives way first), and the header title is not
    /// overdrawn by its buttons.
    #[test]
    fn a_crowded_server_row_keeps_its_badges_inside_the_panel() {
        let mut h = Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let ctx = ui.ctx().clone();
                        let mut a = DBreakApp::new_with(&ctx, "test".into(), true, false);
                        let mut ds = server(Some(vec!["shop".into()]));
                        ds.name = "a-rather-long-server-name".into();
                        ds.group = Group::Prod;
                        let mut s = SourceState::new(ds, false, &ctx);
                        s.connected = Some("app@db:5432".into());
                        s.databases = Some(Ok(vec![info("sales"), info("shop"), info("staging")]));
                        a.sources.insert(0, s);
                        a
                    });
                    a.shell(ui);
                },
                None,
            );
        h.run_steps(3);
        // The explorer ends where the editor area's first tab begins.
        let right = h
            .get(
                By::new()
                    .label_contains("console")
                    .role(egui::accesskit::Role::Tab),
            )
            .rect()
            .left();
        for badge in ["env", "prod", "pg"] {
            let r = h.get_by_label(badge).rect();
            assert!(
                r.right() <= right + 4.0,
                "{badge} at {r:?}, panel ends {right}"
            );
        }
        assert!(
            h.query_by_label("(2 hidden)").is_none(),
            "the hint gave way"
        );
        // The name is cut with "…" rather than pushing the badges out.
        let name = h.get_by_label_contains("a-rather").rect();
        assert!(name.right() <= h.get_by_label("pg").rect().left());
        // The header: title and buttons do not overlap.
        let title = h.get_by_label_contains("EXPLORER").rect();
        let leftmost = h
            .get_all(By::new().role(egui::accesskit::Role::Button))
            .map(|b| b.rect())
            .filter(|r| {
                (title.top()..title.bottom()).contains(&r.center().y) && r.left() > title.left()
            })
            .map(|r| r.left())
            .fold(f32::INFINITY, f32::min);
        assert!(title.right() <= leftmost + 1.0, "{title:?} vs {leftmost}");
    }

    /// Escape closes the popup without saving.
    #[test]
    fn escape_leaves_the_filter_alone() {
        let mut h = Harness::builder()
            .with_size(egui::vec2(900.0, 600.0))
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let mut a = app_with_server(ui.ctx());
                        a.open_db_picker(0, egui::pos2(20.0, 20.0));
                        a
                    });
                    a.db_picker_window(ui.ctx());
                },
                None,
            );
        h.run_steps(3);
        h.get_by_label("None").click();
        h.run_steps(2);
        h.get_by_label("0 of 3 shown");
        h.key_press(Key::Escape);
        h.run_steps(2);
        let a = h.state().as_ref().unwrap();
        assert!(a.dialogs.db_picker.is_none());
        assert_eq!(a.sources[0].ds.databases, None);
        assert!(a.src_index("srv/shop").is_some());
    }
}
