//! W4a: query history panel (search, regex, filters, favorites, row
//! actions) and the ⌘E "recent statements" popup of a console.
//!
//! History stays in `~/.config/dbreak/history.jsonl` (shared by workspaces,
//! now with `ok` per entry); favorites are per workspace in
//! `<ws>/favorites.toml`:
//!
//! ```toml
//! [[favorite]]
//! name = "Pricey dishes"
//! sql = "select * from menu where price > 80"
//! source = "breakfast"
//! ```

use egui::{Color32, CornerRadius, Key, Margin, RichText, Sense};

use super::*;
use crate::editing::Sel;

/// A pinned statement.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Favorite {
    pub name: String,
    pub sql: String,
    #[serde(default)]
    pub source: String,
    /// Review W6: its id (two sources may share a name).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_id: String,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct FavFile {
    #[serde(default, rename = "favorite")]
    favorites: Vec<Favorite>,
}

fn read_favorites(text: &str) -> Result<Vec<Favorite>, toml::de::Error> {
    toml::from_str::<FavFile>(text).map(|f| f.favorites)
}

pub(super) fn favorites_toml(v: &[Favorite]) -> String {
    toml::to_string(&FavFile {
        favorites: v.to_vec(),
    })
    .unwrap_or_default()
}

/// Default favorite name: the first non-comment line, shortened.
pub(super) fn favorite_name(sql: &str) -> String {
    let line = sql
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("--"))
        .unwrap_or("query");
    let mut s: String = dbreak_core::text::clip_chars(line, 40).to_owned();
    if line.chars().count() > 40 {
        s.push('…');
    }
    s
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum Status {
    #[default]
    All,
    Ok,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum Since {
    Today,
    Week,
    #[default]
    All,
}

/// What the history panel shows.
#[derive(Default)]
pub(super) struct HistoryFilter {
    pub text: String,
    pub regex: bool,
    /// Data source name; None = all.
    pub source: Option<String>,
    pub status: Status,
    pub since: Since,
}

/// The text matcher of a filter (case-insensitive). Err = bad regex.
pub(super) fn text_matcher(f: &HistoryFilter) -> Result<Option<regex::Regex>, String> {
    if f.text.is_empty() {
        return Ok(None);
    }
    let pattern = if f.regex {
        format!("(?i){}", f.text)
    } else {
        format!("(?i){}", regex::escape(&f.text))
    };
    regex::Regex::new(&pattern).map(Some).map_err(|e| {
        e.to_string()
            .lines()
            .last()
            .unwrap_or("bad regex")
            .to_owned()
    })
}

/// Does `e` pass the filter? `now` = local time as "YYYY-MM-DD HH:MM:SS".
pub(super) fn matches(
    e: &HistoryEntry,
    f: &HistoryFilter,
    re: Option<&regex::Regex>,
    now: chrono::NaiveDateTime,
) -> bool {
    if let Some(re) = re
        && !re.is_match(&e.sql)
    {
        return false;
    }
    if let Some(s) = &f.source
        && &e.source != s
    {
        return false;
    }
    match f.status {
        Status::All => {}
        Status::Ok if e.ok != Some(true) => return false,
        Status::Error if e.ok != Some(false) => return false,
        _ => {}
    }
    if f.since != Since::All {
        let Ok(when) = chrono::NaiveDateTime::parse_from_str(&e.when, "%Y-%m-%d %H:%M:%S") else {
            return false;
        };
        let ok = match f.since {
            Since::Today => when.date() == now.date(),
            Since::Week => when >= now - chrono::Duration::days(7),
            Since::All => true,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// Newest-first distinct statements run from console `name`, filtered.
pub(super) fn recent_for(history: &[HistoryEntry], console: &str, filter: &str) -> Vec<String> {
    let f = filter.to_lowercase();
    let mut seen = HashSet::new();
    history
        .iter()
        .rev()
        .filter(|e| e.console == console)
        .filter(|e| f.is_empty() || e.sql.to_lowercase().contains(&f))
        .filter(|e| seen.insert(e.sql.trim().to_owned()))
        .map(|e| e.sql.clone())
        .take(15)
        .collect()
}

/// UI state of the panel.
#[derive(Default)]
pub(super) struct HistoryState {
    pub filter: HistoryFilter,
    /// Favorite being renamed: index + text.
    pub fav_edit: Option<(usize, String)>,
}

/// ⌘E popup over a console.
pub(super) struct RecentPopup {
    pub uid: u64,
    pub filter: String,
    pub sel: usize,
    pub focus: bool,
}

/// Where a statement ran: the source's name as shown, and its id.
#[derive(Clone)]
struct RanOn {
    name: String,
    id: String,
}

impl RanOn {
    fn new(name: &str, id: &str) -> Self {
        Self {
            name: name.to_owned(),
            id: id.to_owned(),
        }
    }
}

enum Act {
    Paste(String),
    Rerun(String, RanOn),
    Open(String, RanOn),
    Copy(String),
    Star(usize),
    Unstar(usize),
    RenameFav(usize, String),
}

impl DBreakApp {
    /// Forget every history entry (favorites stay); after the confirmation.
    pub(super) fn clear_history(&mut self) {
        self.history.entries.clear();
        self.history.compact = false;
        if self.persist {
            save_history(&self.history.entries);
        }
        self.log("query history cleared", false);
    }

    pub(super) fn favorites_path(&self) -> Option<std::path::PathBuf> {
        self.ws_dir.as_ref().map(|d| d.join("favorites.toml"))
    }

    pub(super) fn load_favorites(&mut self) {
        self.history.favorites = match self.favorites_path() {
            Some(p) if self.persist => dbreak_config::files::read_text(&p)
                .map(|t| {
                    read_favorites(&t).unwrap_or_else(|e| {
                        // The next star would write over it.
                        dbreak_config::files::keep_bad(&p);
                        tracing::warn!("favorites.toml unreadable: {e}");
                        Vec::new()
                    })
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        };
    }

    fn save_favorites(&self) {
        if !self.persist {
            return;
        }
        if let Some(p) = self.favorites_path()
            && let Err(e) =
                dbreak_config::files::write_atomic(&p, favorites_toml(&self.history.favorites))
        {
            tracing::warn!("favorites not saved: {e}");
        }
    }

    /// A statement from the history ran: record ok / error.
    pub(super) fn history_done(&mut self, request: u64, ok: bool) {
        let Some(seq) = self.history.pending.remove(&request) else {
            return;
        };
        if let Some(e) = self.history.entries.iter_mut().rev().find(|e| e.seq == seq) {
            e.ok = Some(ok);
            // Written at exit (the file is append-only while running).
            self.history.compact = true;
        }
    }

    pub(super) fn history_panel(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let mut clear = false;
        let count = self.history.entries.len();
        w::panel_header(ui, "Query history", |ui| {
            if w::icon_button(ui, icon::BROOM, "forget the history (favorites stay)").clicked() {
                clear = true;
            }
            w::badge(ui, &with_commas(count), p.text_dim, p.surface2);
        });
        if clear && count > 0 {
            self.confirm_forget(confirm::Forget::History);
        }
        // Search + regex toggle.
        ui.horizontal(|ui| {
            let regex = &mut self.history.panel.filter.regex;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                w::icon_toggle(ui, regex, icon::ASTERISK, "regular expression");
                search_box(ui, &mut self.history.panel.filter.text, "Search history…");
            });
        });
        let re = text_matcher(&self.history.panel.filter);
        if let Err(e) = &re {
            ui.label(RichText::new(e).size(FS_SMALL).color(p.danger));
        }
        // Filters: source, status, date.
        let mut sources: Vec<String> = self
            .history
            .entries
            .iter()
            .map(|e| e.source.clone())
            .filter(|s| !s.is_empty())
            .collect();
        sources.sort();
        sources.dedup();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let f = &mut self.history.panel.filter;
            egui::ComboBox::from_id_salt("hist_source")
                .width(96.0)
                .selected_text(f.source.clone().unwrap_or_else(|| "All sources".into()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut f.source, None, "All sources");
                    for s in &sources {
                        ui.selectable_value(&mut f.source, Some(s.clone()), s);
                    }
                });
            let status_label = |s: Status| match s {
                Status::All => "Any result",
                Status::Ok => "OK only",
                Status::Error => "Errors only",
            };
            egui::ComboBox::from_id_salt("hist_status")
                .width(96.0)
                .selected_text(status_label(f.status))
                .show_ui(ui, |ui| {
                    for v in [Status::All, Status::Ok, Status::Error] {
                        ui.selectable_value(&mut f.status, v, status_label(v));
                    }
                });
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let f = &mut self.history.panel.filter;
            for (v, label) in [
                (Since::Today, "Today"),
                (Since::Week, "7 days"),
                (Since::All, "All time"),
            ] {
                ui.selectable_value(&mut f.since, v, label);
            }
        });
        ui.add_space(S1);
        let now = chrono::Local::now().naive_local();
        let re = re.ok().flatten();
        let mut acts: Vec<Act> = Vec::new();
        let starred: HashSet<String> = self
            .history
            .favorites
            .iter()
            .map(|f| f.sql.trim().to_owned())
            .collect();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // ---- favorites
                if !self.history.favorites.is_empty() {
                    ui.label(
                        RichText::new(format!("{}  FAVORITES", icon::STAR))
                            .size(FS_SMALL)
                            .color(p.yolk_text),
                    );
                    for (i, f) in self.history.favorites.iter().enumerate() {
                        let editing = self
                            .history
                            .panel
                            .fav_edit
                            .as_ref()
                            .filter(|(k, _)| *k == i)
                            .is_some();
                        row_frame(ui, p, |ui| {
                            ui.horizontal(|ui| {
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new(icon::STAR).color(p.yolk))
                                            .frame(false),
                                    )
                                    .on_hover_text("remove from favorites")
                                    .clicked()
                                {
                                    acts.push(Act::Unstar(i));
                                }
                                if editing {
                                    let (_, buf) =
                                        self.history.panel.fav_edit.as_mut().expect("checked");
                                    let r = ui.add(
                                        egui::TextEdit::singleline(buf)
                                            .desired_width(ui.available_width() - 90.0),
                                    );
                                    r.request_focus();
                                    if r.lost_focus() {
                                        acts.push(Act::RenameFav(i, buf.clone()));
                                    }
                                } else {
                                    let r = ui
                                        .add(
                                            egui::Label::new(RichText::new(&f.name).color(p.text))
                                                .truncate()
                                                .sense(Sense::click()),
                                        )
                                        .on_hover_text("double-click: rename");
                                    if r.double_clicked() {
                                        self.history.panel.fav_edit = Some((i, f.name.clone()));
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.add_space(22.0);
                                fit(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(first_line(&f.sql))
                                                .monospace()
                                                .size(FS_SMALL)
                                                .color(p.text_dim),
                                        )
                                        .truncate(),
                                    )
                                });
                                row_actions(
                                    ui,
                                    &f.sql,
                                    &RanOn::new(&f.source, &f.source_id),
                                    &mut acts,
                                );
                            });
                        });
                    }
                    ui.add_space(S2);
                    ui.label(RichText::new("HISTORY").size(FS_SMALL).color(p.text_faint));
                }
                // ---- history, newest first
                let mut shown = 0usize;
                for (k, e) in self.history.entries.iter().enumerate().rev() {
                    if !matches(e, &self.history.panel.filter, re.as_ref(), now) {
                        continue;
                    }
                    shown += 1;
                    if shown > 300 {
                        break;
                    }
                    let r = row_frame(ui, p, |ui| {
                        ui.horizontal(|ui| {
                            let star = starred.contains(e.sql.trim());
                            let (g, c) = if star {
                                (icon::STAR, p.yolk)
                            } else {
                                (icon::STAR, p.text_faint)
                            };
                            if ui
                                .add(egui::Button::new(RichText::new(g).color(c)).frame(false))
                                .on_hover_text(if star {
                                    "in favorites"
                                } else {
                                    "add to favorites"
                                })
                                .clicked()
                                && !star
                            {
                                acts.push(Act::Star(k));
                            }
                            let (mark, mc) = match e.ok {
                                Some(true) => (icon::CHECK, p.success),
                                Some(false) => (icon::WARNING_CIRCLE, p.danger),
                                None => (icon::CIRCLE_DASHED, p.text_faint),
                            };
                            ui.label(RichText::new(mark).color(mc));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(first_line(&e.sql)).monospace().color(p.text),
                                )
                                .truncate(),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.add_space(42.0);
                            // "12-06 05:19" is enough in a narrow panel.
                            let when = e.when.get(5..16).unwrap_or(&e.when);
                            fit(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(if e.source.is_empty() {
                                            format!("{when} · {}", e.console)
                                        } else {
                                            format!("{when} · {} · {}", e.console, e.source)
                                        })
                                        .size(FS_SMALL)
                                        .color(p.text_faint),
                                    )
                                    .truncate(),
                                )
                            });
                            row_actions(
                                ui,
                                &e.sql,
                                &RanOn::new(&e.source, &e.source_id),
                                &mut acts,
                            );
                        });
                    });
                    let r = r
                        .on_hover_text(format!(
                            "{}  {}  {}\n\n{}\n\nclick: paste into the console",
                            e.when, e.console, e.source, e.sql
                        ))
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if r.clicked() {
                        acts.push(Act::Paste(e.sql.clone()));
                    }
                }
                if self.history.entries.is_empty() {
                    ui.add_space(S3);
                    ui.label(RichText::new("Statements you run show up here.").color(p.text_faint));
                } else if shown == 0 {
                    ui.add_space(S3);
                    ui.label(RichText::new("Nothing matches the filters.").color(p.text_faint));
                }
            });
        let ctx = ui.ctx().clone();
        for a in acts {
            self.history_act(&ctx, a);
        }
    }

    fn history_act(&mut self, ctx: &egui::Context, a: Act) {
        match a {
            Act::Paste(sql_text) => {
                let c = &mut self.consoles[self.active];
                if !c.editor.ends_with('\n') && !c.editor.is_empty() {
                    c.editor.push('\n');
                }
                let at = c.editor.len();
                c.editor.push_str(&sql_text);
                c.editor.push('\n');
                c.cursor = Some(at..at);
            }
            Act::Copy(sql_text) => {
                ctx.copy_text(sql_text);
                self.notify(ToastKind::Info, "statement copied");
            }
            Act::Open(sql_text, source) => self.open_in_console(&sql_text, &source),
            Act::Rerun(sql_text, source) => {
                if self.ran_here(&source) {
                    self.run_statements(sql::split(self.flavor(self.active), &sql_text));
                } else {
                    // Never run on another source than the one it ran on.
                    self.open_in_console(&sql_text, &source);
                    self.notify(
                        ToastKind::Info,
                        format!(
                            "opened in a new console ({}): {} runs it",
                            if source.name.is_empty() {
                                "check its data source"
                            } else {
                                &source.name
                            },
                            crate::keymap::label(&self.ctx, crate::keymap::Cmd::Run)
                        ),
                    );
                }
            }
            Act::Star(k) => {
                if let Some(e) = self.history.entries.get(k) {
                    self.history.favorites.push(Favorite {
                        name: favorite_name(&e.sql),
                        sql: e.sql.clone(),
                        source: e.source.clone(),
                        source_id: e.source_id.clone(),
                    });
                    self.save_favorites();
                }
            }
            Act::Unstar(i) => {
                if i < self.history.favorites.len() {
                    self.history.favorites.remove(i);
                    self.history.panel.fav_edit = None;
                    self.save_favorites();
                }
            }
            Act::RenameFav(i, name) => {
                if let Some(f) = self.history.favorites.get_mut(i)
                    && !name.trim().is_empty()
                {
                    f.name = name.trim().to_owned();
                }
                self.history.panel.fav_edit = None;
                self.save_favorites();
            }
        }
    }

    /// The source a statement ran on: by id, else (an older entry) by a
    /// name only one source has.
    fn ran_on(&self, on: &RanOn) -> Option<usize> {
        if !on.id.is_empty() {
            return self.src_index(&on.id);
        }
        let mut named = (0..self.sources.len()).filter(|&i| self.sources[i].ds.name == on.name);
        named.next().filter(|_| named.next().is_none())
    }

    /// May "rerun" run in the active console?
    fn ran_here(&self, on: &RanOn) -> bool {
        (on.name.is_empty() && on.id.is_empty())
            || self
                .ran_on(on)
                .is_some_and(|si| self.sources[si].ds.id == self.consoles[self.active].source)
    }

    /// A new console bound to the source called `source` (else the active
    /// console's), holding `sql`.
    fn open_in_console(&mut self, sql_text: &str, source: &RanOn) {
        let id = self
            .ran_on(source)
            .map(|si| self.sources[si].ds.id.clone())
            .unwrap_or_else(|| self.consoles[self.active].source.clone());
        let name = self.unique_console_name();
        self.push_console(name, format!("{sql_text}\n"), id);
    }

    /// The ⌘E popup: recent statements of the active console.
    pub(super) fn recent_popup(&mut self, ctx: &egui::Context, at: egui::Rect) {
        let ci = self.active;
        let Some(rp) = self.history.recent.as_mut() else {
            return;
        };
        if rp.uid != self.consoles[ci].uid {
            return;
        }
        let items = recent_for(&self.history.entries, &self.consoles[ci].name, &rp.filter);
        let n = items.len();
        let (mut pick, mut close) = (None, false);
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) && n > 0 {
                rp.sel = (rp.sel + 1) % n;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) && n > 0 {
                rp.sel = (rp.sel + n - 1) % n;
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                pick = Some(rp.sel);
            }
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                close = true;
            }
        });
        rp.sel = rp.sel.min(n.saturating_sub(1));
        let title = format!("Recent in {}", self.consoles[ci].name);
        egui::Area::new(egui::Id::unique("recent_popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(at.left(), at.bottom() + 4.0))
            .show(ctx, |ui| {
                let p = pal(ui);
                egui::Frame::popup(ui.style())
                    .inner_margin(Margin::same(S1 as i8 + 2))
                    .show(ui, |ui| {
                        ui.set_width(460.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(icon::CLOCK_COUNTER_CLOCKWISE).color(p.text_dim),
                            );
                            ui.label(RichText::new(&title).size(FS_SMALL).color(p.text_dim));
                        });
                        let r = ui.add(w::bare_input(&mut rp.filter, "filter…", f32::INFINITY));
                        if rp.focus {
                            r.request_focus();
                            rp.focus = false;
                        }
                        ui.separator();
                        if items.is_empty() {
                            ui.label(
                                RichText::new("Nothing run from this console yet.")
                                    .color(p.text_faint),
                            );
                        }
                        for (i, s) in items.iter().enumerate() {
                            let r = egui::Frame::new()
                                .fill(if i == rp.sel {
                                    p.row_selected
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(Margin::symmetric(S1 as i8 + 2, 2))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(first_line(s)).monospace().color(p.text),
                                        )
                                        .truncate(),
                                    );
                                })
                                .response
                                .interact(Sense::click())
                                .on_hover_text(s);
                            if r.clicked() {
                                pick = Some(i);
                            }
                        }
                        ui.label(
                            RichText::new("↑↓ choose · ↵ insert at the caret · Esc close")
                                .size(FS_SMALL)
                                .color(p.text_faint),
                        );
                    });
            });
        if close {
            self.history.recent = None;
            ctx.memory_mut(|m| m.request_focus(editor::editor_id(self.consoles[ci].uid)));
        } else if let Some(i) = pick
            && let Some(s) = items.get(i)
        {
            self.history.recent = None;
            let sel = self.editor_sel(ctx, ci);
            let (text, sels) = crate::editing::insert_all(&self.consoles[ci].editor, &[sel], s);
            let caret = sels.first().copied().unwrap_or(Sel::caret(text.len()));
            self.set_editor(ctx, ci, text, caret);
        }
    }
}

impl DBreakApp {
    #[cfg(feature = "demo")]
    /// Demo "history": two older entries (in memory), four statements run
    /// from a second console (one fails, the chain goes on), one favorite,
    /// the panel open. Nothing is saved (demo runs never persist).
    pub(super) fn history_demo(&mut self, ctx: &egui::Context) {
        let ci = self.active;
        match self.demo_state {
            DemoStep::Start if !self.tables().is_empty() => {
                self.history.show = true;
                let src = self.source_name(ci);
                let day = |d: i64| {
                    (chrono::Local::now() - chrono::Duration::days(d))
                        .format("%Y-%m-%d 09:41:07")
                        .to_string()
                };
                for (when, sql_text, ok) in [
                    (day(9), "select * from orders where qty > 3", Some(true)),
                    (
                        day(2),
                        "update menu set price = price * 1.05 where id = 7",
                        Some(false),
                    ),
                ] {
                    let seq = self.history.entries.last().map_or(0, |e| e.seq) + 1;
                    self.history.entries.push(HistoryEntry {
                        when,
                        console: "console".into(),
                        source: src.clone(),
                        source_id: String::new(),
                        sql: sql_text.into(),
                        seq,
                        ok,
                    });
                }
                self.new_console(ctx);
                let text = "select * from menu where price > 80 order by price;\n\
                            select count(*) from orders;\n\
                            select * from menuu;\n\
                            select name, price from menu order by price desc limit 5;\n";
                let c = &mut self.consoles[self.active];
                c.editor = text.into();
                c.ignore_errors = true;
                self.run_statements(sql::split(self.flavor(self.active), text));
                self.demo_state = DemoStep::Step(1);
            }
            DemoStep::Step(1) => {
                let c = &self.consoles[self.active];
                if c.chain_id.is_none() && c.queue.is_empty() {
                    if let Some(e) = self
                        .history
                        .entries
                        .iter()
                        .find(|e| e.sql.contains("price > 80"))
                    {
                        self.history.favorites.push(Favorite {
                            name: "Pricey dishes".into(),
                            sql: e.sql.clone(),
                            source: e.source.clone(),
                            source_id: e.source_id.clone(),
                        });
                    }
                    self.history.panel.filter.since = Since::Week;
                    self.demo_state = DemoStep::Ready;
                }
            }
            _ => {}
        }
    }
}

fn first_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(90)
        .collect()
}

fn row_frame(ui: &mut egui::Ui, p: &Palette, add: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let r = egui::Frame::new()
        .inner_margin(Margin::symmetric(S1 as i8, 2))
        .corner_radius(CornerRadius::same(crate::ui::tokens::RADIUS))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        })
        .response
        .interact(Sense::click());
    if r.hovered() {
        ui.painter().rect_filled(
            r.rect,
            crate::ui::tokens::RADIUS,
            p.row_selected.gamma_multiply(0.35),
        );
    }
    r
}

/// Rerun / Open in console / Copy, right-aligned.
/// Width the three row actions take.
const ACTIONS_W: f32 = 104.0;

/// Lay out `add` in the row's width minus the actions, so a long first line
/// truncates instead of pushing the buttons out.
fn fit<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let w = (ui.available_width() - ACTIONS_W).max(40.0);
    let h = ui.spacing().interact_size.y;
    ui.allocate_ui_with_layout(
        egui::vec2(w, h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(w);
            add(ui)
        },
    )
    .inner
}

fn row_actions(ui: &mut egui::Ui, sql_text: &str, source: &RanOn, acts: &mut Vec<Act>) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if w::icon_button(ui, icon::COPY, "copy").clicked() {
            acts.push(Act::Copy(sql_text.to_owned()));
        }
        if w::icon_button(ui, icon::ARROW_SQUARE_OUT, "open in a new console").clicked() {
            acts.push(Act::Open(sql_text.to_owned(), source.clone()));
        }
        if w::icon_button(
            ui,
            icon::PLAY,
            "rerun (in this console when it is on the same source)",
        )
        .clicked()
        {
            acts.push(Act::Rerun(sql_text.to_owned(), source.clone()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(when: &str, source: &str, ok: Option<bool>, sql: &str) -> HistoryEntry {
        HistoryEntry {
            when: when.into(),
            console: "console".into(),
            source: source.into(),
            source_id: String::new(),
            sql: sql.into(),
            seq: 0,
            ok,
        }
    }

    fn now() -> chrono::NaiveDateTime {
        chrono::NaiveDateTime::parse_from_str("2026-12-06 12:00:00", "%Y-%m-%d %H:%M:%S").unwrap()
    }

    #[test]
    fn substring_and_regex_search() {
        let e = entry(
            "2026-12-06 11:00:00",
            "dev",
            Some(true),
            "select * from Menu where price > 80",
        );
        let mut f = HistoryFilter {
            text: "MENU".into(),
            ..Default::default()
        };
        let re = text_matcher(&f).unwrap();
        assert!(matches(&e, &f, re.as_ref(), now()));
        f.text = "price > \\d+".into();
        let re = text_matcher(&f).unwrap();
        assert!(
            !matches(&e, &f, re.as_ref(), now()),
            "plain text, not a regex"
        );
        f.regex = true;
        let re = text_matcher(&f).unwrap();
        assert!(matches(&e, &f, re.as_ref(), now()));
        f.text = "(".into();
        assert!(text_matcher(&f).is_err());
    }

    #[test]
    fn source_status_and_date_filters() {
        let today = entry("2026-12-06 09:00:00", "prod", Some(false), "x");
        let old = entry("2026-12-02 09:00:00", "dev", Some(true), "y");
        let ancient = entry("2026-10-01 09:00:00", "dev", None, "z");
        let mut f = HistoryFilter::default();
        for e in [&today, &old, &ancient] {
            assert!(matches(e, &f, None, now()));
        }
        f.source = Some("dev".into());
        assert!(!matches(&today, &f, None, now()));
        assert!(matches(&old, &f, None, now()));
        f.source = None;
        f.status = Status::Error;
        assert!(matches(&today, &f, None, now()));
        assert!(!matches(&old, &f, None, now()));
        assert!(
            !matches(&ancient, &f, None, now()),
            "unknown status is not an error"
        );
        f.status = Status::All;
        f.since = Since::Today;
        assert!(matches(&today, &f, None, now()));
        assert!(!matches(&old, &f, None, now()));
        f.since = Since::Week;
        assert!(matches(&old, &f, None, now()));
        assert!(!matches(&ancient, &f, None, now()));
    }

    #[test]
    fn favorites_round_trip_through_toml() {
        let v = vec![
            Favorite {
                name: "Pricey dishes".into(),
                sql: "select *\nfrom menu where price > 80".into(),
                source: "breakfast".into(),
                source_id: String::new(),
            },
            Favorite {
                name: "count".into(),
                sql: "select count(*) from orders".into(),
                source: String::new(),
                source_id: String::new(),
            },
        ];
        let text = favorites_toml(&v);
        assert!(text.contains("[[favorite]]"), "{text}");
        assert_eq!(read_favorites(&text).unwrap(), v);
        assert!(read_favorites("not toml [[").is_err());
    }

    #[test]
    fn recent_is_per_console_newest_first_and_distinct() {
        let mut h = vec![
            entry("2026-12-06 09:00:00", "dev", Some(true), "select 1"),
            entry("2026-12-06 09:01:00", "dev", Some(true), "select 2"),
            entry("2026-12-06 09:02:00", "dev", Some(true), "select 1"),
        ];
        let mut other = entry("2026-12-06 09:03:00", "dev", Some(true), "select 3");
        other.console = "other".into();
        h.push(other);
        assert_eq!(recent_for(&h, "console", ""), vec!["select 1", "select 2"]);
        assert_eq!(recent_for(&h, "console", "2"), vec!["select 2"]);
    }

    #[test]
    fn favorite_names_skip_comments() {
        assert_eq!(
            favorite_name("-- note\nselect * from menu"),
            "select * from menu"
        );
        assert_eq!(favorite_name(&"x".repeat(50)).chars().count(), 41);
    }
}
