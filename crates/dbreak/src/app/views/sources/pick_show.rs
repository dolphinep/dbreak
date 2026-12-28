//! X18: "Choose what to show…": which databases (server sources, the X15
//! `databases` filter), schemas and tables a data source shows in the
//! explorer. A checklist tree in the look of the databases popup
//! (`pick_dbs`), with a search box, All / None per level and the quick
//! toggle "Show: selected only | everything" (`DataSource.show_all`,
//! applied at once; the selection stays). Save writes `schemas` / `tables`
//! (a server source: `[source.db_shown.<db>]`) to workspace.toml.
//!
//! A view preference, not a privacy gate: MCP and the Assistant ignore it
//! (agents have their own settings, X17). The explorer's text filter still
//! applies on top.

use std::collections::{BTreeMap, BTreeSet};

use crate::workspace::{Shown, qualified_table};

use super::*;

/// What a level's All / None applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum Level {
    Databases,
    Schemas,
    Tables,
}

/// The ticks of one scope (a plain source, or one database of a server
/// source).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::app) struct Ticks {
    pub schemas: BTreeSet<String>,
    pub tables: BTreeSet<(String, String)>,
}

impl Ticks {
    /// What `shown` shows of the `listed` (schema, table) pairs ("all"
    /// ignored: the picker edits the selection, not the toggle).
    pub fn of(shown: &Shown, listed: &[(String, String)]) -> Self {
        let mut t = Self::default();
        for (s, n) in listed {
            if shown.schemas.as_ref().is_none_or(|v| v.contains(s)) {
                t.schemas.insert(s.clone());
            }
            if shown
                .tables
                .as_ref()
                .is_none_or(|v| v.contains(&qualified_table(s, n)))
            {
                t.tables.insert((s.clone(), n.clone()));
            }
        }
        t
    }

    /// The choice to save for `listed`.
    pub fn to_shown(&self, listed: &[(String, String)]) -> Shown {
        let pairs: Vec<(&str, &str)> = listed
            .iter()
            .map(|(s, n)| (s.as_str(), n.as_str()))
            .collect();
        Shown::from_ticks(
            &pairs,
            |s| self.schemas.contains(s),
            |s, n| self.tables.contains(&(s.to_owned(), n.to_owned())),
        )
    }
}

/// Distinct (schema, table) pairs of a schema listing, sorted.
pub(in crate::app) fn pairs(tables: &[TableInfo]) -> Vec<(String, String)> {
    let set: BTreeSet<(String, String)> = tables
        .iter()
        .map(|t| (t.schema.clone(), t.name.clone()))
        .collect();
    set.into_iter().collect()
}

/// `schema` or `table` contains the search text (ASCII case ignored).
pub(in crate::app) fn matches(q: &str, schema: &str, table: &str) -> bool {
    let q = q.trim().to_ascii_lowercase();
    q.is_empty()
        || schema.to_ascii_lowercase().contains(&q)
        || table.to_ascii_lowercase().contains(&q)
}

/// How many of `tables` the saved choice of `ds` hides (whatever the
/// "everything" toggle says).
pub(in crate::app) fn hidden_tables(ds: &DataSource, tables: &[TableInfo]) -> usize {
    let shown = ds.shown(None);
    let mut d = DataSource {
        schemas: shown.schemas,
        tables: shown.tables,
        ..Default::default()
    };
    d.show_all = false;
    pairs(tables)
        .iter()
        .filter(|(s, n)| !d.shows_table(s, n))
        .count()
}

/// The source row's hint (long, short): "(N hidden)", or "(showing all)"
/// while the toggle is on everything and the choice hides some.
pub(in crate::app) fn tree_hint(ds: &DataSource, tables: &[TableInfo]) -> Option<(String, String)> {
    let hidden = hidden_tables(ds, tables);
    if hidden == 0 {
        None
    } else if ds.show_all {
        Some(("(showing all)".into(), "all".into()))
    } else {
        Some((format!("({hidden} hidden)"), format!("{hidden} hidden")))
    }
}

/// The open "Show in the explorer" popup of a source.
#[derive(Clone, Debug)]
pub(in crate::app) struct ShowPicker {
    /// The source's id (a server source for its databases).
    pub source: String,
    /// Server sources: the ticked databases.
    pub dbs: Option<BTreeSet<String>>,
    /// Ticks per scope (`None` = the source itself, else a database).
    pub ticks: BTreeMap<Option<String>, Ticks>,
    /// Open schema rows (scope, schema) and database rows.
    pub open: BTreeSet<(Option<String>, String)>,
    pub search: String,
    pub anchor: egui::Pos2,
    pub opened_at: f64,
    /// The databases were listed when `dbs` was filled (an empty `dbs` is
    /// the user's None from then on, not "not listed yet").
    dbs_listed: bool,
}

/// One scope as the popup lists it: its key, its (schema, table) pairs.
type Scope = (Option<String>, Vec<(String, String)>);

impl ShowPicker {
    /// Tick what is saved, scope by scope (`scopes` = the listings known).
    pub fn new(
        ds: &DataSource,
        dbs: Option<&[String]>,
        scopes: &[Scope],
        anchor: egui::Pos2,
        now: f64,
    ) -> Self {
        let mut p = Self {
            source: ds.id.clone(),
            dbs: dbs.map(|l| l.iter().filter(|d| ds.shows_database(d)).cloned().collect()),
            ticks: BTreeMap::new(),
            open: BTreeSet::new(),
            search: String::new(),
            anchor,
            opened_at: now,
            dbs_listed: dbs.is_some_and(|l| !l.is_empty()),
        };
        p.merge(ds, scopes);
        p
    }

    /// Scopes listed since the popup opened get their saved ticks.
    pub fn merge(&mut self, ds: &DataSource, scopes: &[Scope]) {
        for (db, listed) in scopes {
            if !self.ticks.contains_key(db) {
                let t = Ticks::of(&ds.shown(db.as_deref()), listed);
                self.ticks.insert(db.clone(), t);
            }
        }
    }

    /// The databases, when they were listed only after the popup opened:
    /// the shown ones get their ticks, once (an empty list of ticks is the
    /// user's None after that).
    fn list_dbs(&mut self, ds: &DataSource, listed: &[String]) {
        if let Some(set) = &mut self.dbs
            && !self.dbs_listed
            && !listed.is_empty()
        {
            self.dbs_listed = true;
            set.extend(listed.iter().filter(|d| ds.shows_database(d)).cloned());
        }
    }

    /// All (`on`) / None for one level, over the rows the search shows.
    pub fn set_level(&mut self, level: Level, on: bool, dbs: &[String], scopes: &[Scope]) {
        let q = self.search.clone();
        match level {
            Level::Databases => {
                if let Some(set) = &mut self.dbs {
                    for d in dbs.iter().filter(|d| matches(&q, d, "")) {
                        if on {
                            set.insert(d.clone());
                        } else {
                            set.remove(d);
                        }
                    }
                }
            }
            Level::Schemas | Level::Tables => {
                for (db, listed) in scopes {
                    let t = self.ticks.entry(db.clone()).or_default();
                    for (s, n) in listed.iter().filter(|(s, n)| matches(&q, s, n)) {
                        if level == Level::Schemas {
                            if on {
                                t.schemas.insert(s.clone());
                            } else {
                                t.schemas.remove(s);
                            }
                        } else if on {
                            t.tables.insert((s.clone(), n.clone()));
                        } else {
                            t.tables.remove(&(s.clone(), n.clone()));
                        }
                    }
                }
            }
        }
    }

    /// (shown, listed) tables over every scope: a table counts as shown
    /// when it and its schema are ticked.
    pub fn counts(&self, scopes: &[Scope]) -> (usize, usize) {
        let mut shown = 0;
        let mut all = 0;
        for (db, listed) in scopes {
            let on = self
                .dbs
                .as_ref()
                .is_none_or(|d| db.as_ref().is_none_or(|db| d.contains(db)));
            let t = self.ticks.get(db);
            for (s, n) in listed {
                all += 1;
                if on
                    && t.is_some_and(|t| {
                        t.schemas.contains(s) && t.tables.contains(&(s.clone(), n.clone()))
                    })
                {
                    shown += 1;
                }
            }
        }
        (shown, all)
    }
}

impl DBreakApp {
    /// The root source of `si` (a database of a server source: its server).
    fn show_root(&self, si: usize) -> usize {
        self.parent_index(si).unwrap_or(si)
    }

    /// What the popup lists for source `si` (a server source: one scope
    /// per opened database with its schema loaded).
    fn show_scopes(&self, si: usize) -> Vec<Scope> {
        let s = &self.sources[si];
        if s.is_server() {
            self.children_of(&s.ds.id)
                .into_iter()
                .filter(|&ci| !self.sources[ci].tables.is_empty())
                .map(|ci| {
                    let c = &self.sources[ci];
                    (Some(c.ds.database.clone()), pairs(&c.tables))
                })
                .collect()
        } else if s.tables.is_empty() {
            Vec::new()
        } else {
            vec![(None, pairs(&s.tables))]
        }
    }

    /// The database names a server source lists (`None` for others).
    fn show_dbs(&self, si: usize) -> Option<Vec<String>> {
        let s = &self.sources[si];
        if !s.is_server() {
            return None;
        }
        Some(match &s.databases {
            Some(Ok(l)) => l.iter().map(|d| d.name.clone()).collect(),
            _ => Vec::new(),
        })
    }

    /// Open (or, a second time, close) the popup of source `si` (a
    /// database: its server's) under `anchor`.
    pub(in crate::app) fn open_show_picker(&mut self, si: usize, anchor: egui::Pos2) {
        let si = self.show_root(si);
        let id = self.sources[si].ds.id.clone();
        if self
            .dialogs
            .show_picker
            .as_ref()
            .is_some_and(|p| p.source == id)
        {
            self.dialogs.show_picker = None;
            return;
        }
        let scopes = self.show_scopes(si);
        let dbs = self.show_dbs(si);
        let now = self.ctx.input(|i| i.time);
        let mut p = ShowPicker::new(&self.sources[si].ds, dbs.as_deref(), &scopes, anchor, now);
        // A single scope opens its schemas; the `public` schema too.
        for (db, listed) in &scopes {
            if let Some(db) = db {
                p.open.insert((None, db.clone()));
            }
            if listed.iter().any(|(s, _)| s == "public") {
                p.open.insert((db.clone(), "public".into()));
            }
        }
        self.dialogs.show_picker = Some(p);
        if self.sources[si].is_server() && self.sources[si].databases.is_none() {
            self.reload_schema(si);
        }
    }

    /// "Show: selected only | everything" (at once; the choice stays).
    pub(in crate::app) fn set_show_all(&mut self, si: usize, all: bool) {
        let si = self.show_root(si);
        self.sources[si].ds.show_all = all;
        self.sync_children(si);
        let name = self.sources[si].ds.name.clone();
        self.log(
            if all {
                format!("{name}: the explorer shows everything (your selection is kept)")
            } else {
                format!("{name}: the explorer shows the selected schemas and tables")
            },
            false,
        );
    }

    /// Save: schemas / tables per scope; the databases through the X15
    /// filter (which asks before closing a database with work in it).
    fn save_show_picker(&mut self, pick: &ShowPicker) {
        let Some(si) = self.src_index(&pick.source) else {
            return;
        };
        for (db, listed) in self.show_scopes(si) {
            if let Some(t) = pick.ticks.get(&db) {
                let shown = t.to_shown(&listed);
                self.sources[si].ds.set_shown(db.as_deref(), shown);
            }
        }
        self.sync_children(si);
        if let Some(dbs) = &pick.dbs {
            let now: BTreeSet<String> = self
                .show_dbs(si)
                .unwrap_or_default()
                .into_iter()
                .filter(|d| self.sources[si].ds.shows_database(d))
                .collect();
            if *dbs != now {
                self.save_db_filter(&pick.source, dbs);
            }
        }
    }

    /// The popup, under its anchor, while open.
    pub(in crate::app) fn show_picker_window(&mut self, ctx: &egui::Context) {
        let Some(mut pick) = self.dialogs.show_picker.clone() else {
            return;
        };
        let Some(si) = self.src_index(&pick.source) else {
            self.dialogs.show_picker = None;
            return;
        };
        let scopes = self.show_scopes(si);
        let dbs = self.show_dbs(si);
        pick.merge(&self.sources[si].ds.clone(), &scopes);
        if let Some(l) = &dbs {
            pick.list_dbs(&self.sources[si].ds, l);
        }
        let now = ctx.input(|i| i.time);
        let p = crate::ui::tokens::active();
        let s = &self.sources[si];
        let mut all = s.ds.show_all;
        let mut save = false;
        let mut close = false;
        let mut level: Option<(Level, bool)> = None;
        let server = s.is_server();
        let area = egui::Area::new(egui::Id::unique("show_picker"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .pivot(egui::Align2::LEFT_TOP)
            .fixed_pos(pick.anchor + egui::vec2(0.0, 4.0))
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(300.0);
                    ui.set_max_width(360.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(icon::FUNNEL_SIMPLE).color(p.accent_text));
                        ui.label(RichText::new("Show in the explorer").strong());
                        ui.label(RichText::new(&s.ds.name).size(FS_SMALL).color(p.text_faint));
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Show").size(FS_SMALL).color(p.text_dim));
                        w::segmented(
                            ui,
                            &mut all,
                            &[
                                (
                                    false,
                                    "Selected only",
                                    true,
                                    "hide what is not ticked below",
                                ),
                                (
                                    true,
                                    "Everything",
                                    true,
                                    "show all; the ticks below are kept",
                                ),
                            ],
                        );
                    });
                    search_box(ui, &mut pick.search, "Filter schemas and tables…");
                    let lv = |ui: &mut egui::Ui,
                              name: &str,
                              l: Level,
                              level: &mut Option<(Level, bool)>| {
                        ui.label(RichText::new(name).size(FS_SMALL).color(p.text_faint));
                        if ui
                            .small_button("All")
                            .on_hover_text(format!(
                                "tick every {} the search shows",
                                name.to_lowercase()
                            ))
                            .clicked()
                        {
                            *level = Some((l, true));
                        }
                        if ui
                            .small_button("None")
                            .on_hover_text(format!(
                                "untick every {} the search shows",
                                name.to_lowercase()
                            ))
                            .clicked()
                        {
                            *level = Some((l, false));
                        }
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if server {
                            lv(ui, "Databases", Level::Databases, &mut level);
                        }
                        lv(ui, "Schemas", Level::Schemas, &mut level);
                        lv(ui, "Tables", Level::Tables, &mut level);
                    });
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.add_enabled_ui(!all, |ui| {
                                self.show_tree(ui, &mut pick, &scopes, dbs.as_deref());
                            });
                        });
                    ui.separator();
                    let (n, total) = pick.counts(&scopes);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if all {
                                format!("showing all {total} tables")
                            } else {
                                format!("{n} of {total} tables shown")
                            })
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
        if let Some((l, on)) = level {
            pick.set_level(l, on, dbs.as_deref().unwrap_or_default(), &scopes);
        }
        if all != self.sources[si].ds.show_all {
            self.set_show_all(si, all);
        }
        if save {
            self.save_show_picker(&pick);
            close = true;
        }
        let clicked_outside = ctx.input(|i| i.pointer.any_pressed())
            && !ctx
                .pointer_interact_pos()
                .is_some_and(|pos| area.response.rect.contains(pos))
            && now - pick.opened_at > 0.2;
        if close
            || ctx.input(|i| i.key_pressed(Key::Escape))
            || (clicked_outside && self.demo.is_none())
        {
            self.dialogs.show_picker = None;
        } else {
            self.dialogs.show_picker = Some(pick);
        }
    }

    /// The checklist: databases (server sources), schemas, tables.
    fn show_tree(
        &self,
        ui: &mut egui::Ui,
        pick: &mut ShowPicker,
        scopes: &[Scope],
        dbs: Option<&[String]>,
    ) {
        let p = pal(ui);
        let q = pick.search.clone();
        let indent = ui.spacing().indent;
        let chevron = |ui: &mut egui::Ui, open: bool| {
            ui.add(
                egui::Button::new(
                    RichText::new(if open {
                        icon::CARET_DOWN
                    } else {
                        icon::CARET_RIGHT
                    })
                    .size(FS_SMALL)
                    .color(p.text_faint),
                )
                .frame(false),
            )
            .clicked()
        };
        let mut any = false;
        // Draws one scope's schemas and tables; true = a row matched.
        let scope_rows = |ui: &mut egui::Ui,
                          pick: &mut ShowPicker,
                          db: &Option<String>,
                          listed: &[(String, String)],
                          depth: f32|
         -> bool {
            let mut drew = false;
            let mut by_schema: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for (s, n) in listed.iter().filter(|(s, n)| matches(&q, s, n)) {
                by_schema.entry(s.as_str()).or_default().push(n.as_str());
            }
            for (schema, tables) in by_schema {
                drew = true;
                let key = (db.clone(), schema.to_owned());
                let open = !q.trim().is_empty() || pick.open.contains(&key);
                let t = pick.ticks.entry(db.clone()).or_default();
                let mut on = t.schemas.contains(schema);
                let ticked = tables
                    .iter()
                    .filter(|n| t.tables.contains(&(schema.to_owned(), (**n).to_owned())))
                    .count();
                ui.horizontal(|ui| {
                    ui.add_space(depth);
                    if chevron(ui, open) {
                        if open {
                            pick.open.remove(&key);
                        } else {
                            pick.open.insert(key.clone());
                        }
                    }
                    if ui.checkbox(&mut on, schema).changed() {
                        if on {
                            t.schemas.insert(schema.to_owned());
                        } else {
                            t.schemas.remove(schema);
                        }
                    }
                    ui.label(
                        RichText::new(format!("{ticked}/{}", tables.len()))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                });
                if !open {
                    continue;
                }
                let t = pick.ticks.entry(db.clone()).or_default();
                for n in tables {
                    let k = (schema.to_owned(), n.to_owned());
                    let mut tick = t.tables.contains(&k);
                    ui.horizontal(|ui| {
                        ui.add_space(depth + indent + CHEVRON_W);
                        ui.add_enabled_ui(on, |ui| {
                            if ui.checkbox(&mut tick, n).changed() {
                                if tick {
                                    t.tables.insert(k.clone());
                                } else {
                                    t.tables.remove(&k);
                                }
                            }
                        });
                    });
                }
            }
            drew
        };
        match dbs {
            Some(list) => {
                for d in list {
                    let scope = scopes
                        .iter()
                        .find(|(db, _)| db.as_deref() == Some(d.as_str()));
                    let inner =
                        scope.is_some_and(|(_, l)| l.iter().any(|(s, n)| matches(&q, s, n)));
                    if !matches(&q, d, "") && !inner {
                        continue;
                    }
                    any = true;
                    let key = (None, d.clone());
                    let open = pick.open.contains(&key) || (!q.trim().is_empty() && inner);
                    let mut on = pick.dbs.as_ref().is_some_and(|s| s.contains(d));
                    ui.horizontal(|ui| {
                        if chevron(ui, open) {
                            if open {
                                pick.open.remove(&key);
                            } else {
                                pick.open.insert(key.clone());
                            }
                        }
                        ui.label(RichText::new(icon::DATABASE).color(p.text_faint));
                        if ui.checkbox(&mut on, d).changed()
                            && let Some(set) = &mut pick.dbs
                        {
                            if on {
                                set.insert(d.clone());
                            } else {
                                set.remove(d);
                            }
                        }
                    });
                    if !open {
                        continue;
                    }
                    match scope {
                        Some((db, listed)) => {
                            ui.add_enabled_ui(on, |ui| scope_rows(ui, pick, db, listed, indent));
                        }
                        None => {
                            ui.horizontal(|ui| {
                                ui.add_space(indent + CHEVRON_W);
                                ui.label(
                                    RichText::new("open it in the explorer to choose its schemas")
                                        .size(FS_SMALL)
                                        .color(p.text_faint),
                                );
                            });
                        }
                    }
                }
                if list.is_empty() {
                    ui.label(RichText::new("listing databases…").color(p.text_faint));
                    return;
                }
            }
            None => {
                if let Some((db, listed)) = scopes.first() {
                    any = scope_rows(ui, pick, db, listed, 0.0);
                } else {
                    ui.label(
                        RichText::new("connect to choose its schemas and tables")
                            .color(p.text_faint),
                    );
                    return;
                }
            }
        }
        if !any {
            ui.label(RichText::new("nothing matches").color(p.text_faint));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed() -> Vec<(String, String)> {
        [("audit", "log"), ("public", "menu"), ("public", "orders")]
            .iter()
            .map(|(s, n)| ((*s).to_owned(), (*n).to_owned()))
            .collect()
    }

    #[test]
    fn ticks_follow_the_saved_choice_and_save_back() {
        let l = listed();
        let all = Ticks::of(&Shown::default(), &l);
        assert_eq!(all.schemas.len(), 2);
        assert_eq!(all.tables.len(), 3);
        assert!(all.to_shown(&l).is_all(), "every tick = no key");
        let mut t = all.clone();
        t.schemas.remove("audit");
        t.tables.remove(&("public".into(), "orders".into()));
        let shown = t.to_shown(&l);
        assert_eq!(shown.schemas, Some(vec!["public".to_owned()]));
        assert_eq!(
            shown.tables,
            Some(vec!["audit.log".to_owned(), "public.menu".to_owned()])
        );
        assert_eq!(Ticks::of(&shown, &l), t);
    }

    #[test]
    fn all_and_none_per_level_follow_the_search() {
        let ds = DataSource::default();
        let scopes: Vec<Scope> = vec![(None, listed())];
        let mut p = ShowPicker::new(&ds, None, &scopes, egui::Pos2::ZERO, 0.0);
        p.search = "ord".into();
        p.set_level(Level::Tables, false, &[], &scopes);
        assert_eq!(p.counts(&scopes), (2, 3));
        p.search.clear();
        p.set_level(Level::Schemas, false, &[], &scopes);
        assert_eq!(p.counts(&scopes), (0, 3));
        p.set_level(Level::Schemas, true, &[], &scopes);
        p.set_level(Level::Tables, true, &[], &scopes);
        assert_eq!(p.counts(&scopes), (3, 3));
        assert!(matches("MEN", "public", "menu"));
        assert!(matches("aud", "audit", "log"));
        assert!(!matches("x", "public", "menu"));
        // Databases: only the server's ticks.
        let srv = DataSource {
            database: String::new(),
            databases: Some(vec!["shop".into()]),
            ..Default::default()
        };
        let dbs = vec!["sales".to_owned(), "shop".to_owned()];
        let mut p = ShowPicker::new(&srv, Some(&dbs), &[], egui::Pos2::ZERO, 0.0);
        assert_eq!(p.dbs, Some(BTreeSet::from(["shop".to_owned()])));
        p.set_level(Level::Databases, true, &dbs, &[]);
        assert_eq!(p.dbs.as_ref().map(BTreeSet::len), Some(2));
        // None stays None, though the source has no filter yet; databases
        // listed late get their ticks once.
        let all = DataSource::default();
        let mut p = ShowPicker::new(&all, Some(&dbs), &[], egui::Pos2::ZERO, 0.0);
        p.set_level(Level::Databases, false, &dbs, &[]);
        p.list_dbs(&all, &dbs);
        assert_eq!(p.dbs.as_ref().map(BTreeSet::len), Some(0));
        let mut p = ShowPicker::new(&all, Some(&[]), &[], egui::Pos2::ZERO, 0.0);
        p.list_dbs(&all, &dbs);
        assert_eq!(p.dbs.as_ref().map(BTreeSet::len), Some(2));
    }

    #[test]
    fn the_row_hint_counts_hidden_tables_and_says_when_all_show() {
        let t = |s: &str, n: &str| TableInfo {
            schema: s.into(),
            name: n.into(),
            ..Default::default()
        };
        let tables = vec![
            t("public", "menu"),
            t("public", "orders"),
            t("audit", "log"),
        ];
        let mut ds = DataSource {
            schemas: Some(vec!["public".into()]),
            ..Default::default()
        };
        assert_eq!(hidden_tables(&ds, &tables), 1);
        assert_eq!(
            tree_hint(&ds, &tables),
            Some(("(1 hidden)".into(), "1 hidden".into()))
        );
        ds.show_all = true;
        assert_eq!(tree_hint(&ds, &tables).map(|h| h.1), Some("all".into()));
        ds.schemas = None;
        assert_eq!(tree_hint(&ds, &tables), None);
    }

    /// A connected source with `public.menu`, `public.orders` and
    /// `audit.log`, open in the explorer, `orders` not shown.
    fn harness() -> egui_kittest::Harness<'static, Option<DBreakApp>> {
        egui_kittest::Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| {
                        let ctx = ui.ctx().clone();
                        let mut a = DBreakApp::new_with(&ctx, "test".into(), true, false);
                        a.side = Some(SideView::Explorer);
                        let ds = DataSource {
                            id: "pg".into(),
                            name: "pg".into(),
                            database: "shop".into(),
                            tables: Some(vec!["public.menu".into(), "audit.log".into()]),
                            ..Default::default()
                        };
                        let mut s = SourceState::new(ds, true, &ctx);
                        s.connected = Some("app@db:5432".into());
                        let t = |sc: &str, n: &str| TableInfo {
                            schema: sc.into(),
                            name: n.into(),
                            kind: "TABLE".into(),
                            ..Default::default()
                        };
                        s.tables = vec![
                            t("public", "menu"),
                            t("public", "orders"),
                            t("audit", "log"),
                        ];
                        a.sources.insert(0, s);
                        a.tree.set_open(NodeKey::Source("pg".into()), true);
                        a
                    });
                    a.shell(ui);
                    a.show_picker_window(ui.ctx());
                },
                None,
            )
    }

    fn tree_has(h: &egui_kittest::Harness<'_, Option<DBreakApp>>, name: &str) -> bool {
        use egui_kittest::kittest::{By, Queryable};
        h.query(By::new().label(name).role(egui::accesskit::Role::Label))
            .is_some()
    }

    /// Through real frames: the hint opens the popup; "Everything" shows
    /// the hidden table at once and keeps the choice, "Selected only"
    /// hides it again; unticking a table + Save writes the choice.
    #[test]
    fn the_show_toggle_applies_at_once_and_keeps_the_selection() {
        use egui_kittest::kittest::{By, Queryable};
        let mut h = harness();
        h.run_steps(3);
        assert!(tree_has(&h, "menu"));
        assert!(!tree_has(&h, "orders"), "not shown");
        h.get_by_label("(1 hidden)").click();
        h.run_steps(3);
        h.get_by_label("Show in the explorer");
        h.get_by_label("2 of 3 tables shown");
        h.get_by_label("Everything").click();
        h.run_steps(3);
        {
            let a = h.state().as_ref().unwrap();
            assert!(a.sources[0].ds.show_all);
            assert_eq!(
                a.sources[0].ds.tables,
                Some(vec!["public.menu".to_owned(), "audit.log".to_owned()]),
                "the selection is kept"
            );
        }
        assert!(tree_has(&h, "orders"), "shown at once");
        h.get_by_label("Selected only").click();
        h.run_steps(3);
        assert!(!tree_has(&h, "orders"));
        // Untick `menu` and save.
        h.get(
            By::new()
                .label("menu")
                .role(egui::accesskit::Role::CheckBox),
        )
        .click();
        h.run_steps(2);
        h.get_by_label("1 of 3 tables shown");
        h.get_by_label_contains("Save").click();
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        assert!(a.dialogs.show_picker.is_none());
        assert_eq!(a.sources[0].ds.tables, Some(vec!["audit.log".to_owned()]));
        assert!(!a.sources[0].ds.show_all);
        assert!(
            a.workspace_file()
                .to_toml()
                .unwrap()
                .contains("tables = [\"audit.log\"]")
        );
    }
}
