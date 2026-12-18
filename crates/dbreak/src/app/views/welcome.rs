//! X2: the first-run Welcome tab (shown when the workspace has no data
//! sources) and the keyboard cheat sheet (`Cmd::CheatSheet`, ⌘?).
//!
//! X16 first run: someone who downloaded the app has no Docker demo, so the
//! Welcome tab offers a sample SQLite database built in place
//! ([`SAMPLE_SQL`], decision D8: the English `shop`), the connection import
//! (DataGrip / DBeaver / TablePlus) and, with DuckDB, Open data file.

use egui::{CornerRadius, Frame, Margin, RichText, Sense, Stroke, vec2};

use super::*;
use crate::connimport::App as ImportApp;
use crate::keymap::{self as km, Area};
use crate::ui::tokens::{self, FS_HEADING, RADIUS, S4, semibold};

/// The Docker demo database of `demo/up.sh` (local only, documented creds).
const DEMO_ID: &str = "demo-pg";

/// X16: the `shop` sample (14 tables and a view, generated rows) that "Try the sample
/// shop" writes to `<workspace>/samples/shop.sqlite` on first use.
const SAMPLE_SQL: &str = include_str!("../../../../../demo/seed-sqlite.sql");
/// The sample's file name and the source's display name.
const SAMPLE_FILE: &str = "shop.sqlite";
const SAMPLE_NAME: &str = "shop (sample)";
/// The first console on the sample: the latest orders with their totals.
const SAMPLE_QUERY: &str = "-- The sample shop: 14 tables. Run the statement at the caret.
select o.id, c.full_name, o.status, o.placed_at,
       sum(i.qty * i.unit_price) as total
from orders o
join customers c on c.id = o.customer_id
join order_items i on i.order_id = o.id
group by o.id, c.full_name, o.status, o.placed_at
order by o.placed_at desc
limit 100;
";

/// Builds the sample database at `path` (through a temp file, so a failed
/// run never leaves half a database behind). An existing file is kept.
fn build_sample(path: &std::path::Path) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("sqlite.part");
    if tmp.exists() {
        std::fs::remove_file(&tmp).map_err(|e| e.to_string())?;
    }
    let built = rusqlite::Connection::open(&tmp)
        .and_then(|c| c.execute_batch(SAMPLE_SQL).map(|()| c))
        .and_then(|c| c.close().map_err(|(_, e)| e))
        .map_err(|e| format!("build the sample: {e}"));
    if let Err(e) = built {
        std::fs::remove_file(&tmp).log_debug("remove the partial sample");
        return Err(e);
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("save the sample: {e}"))
}

impl DBreakApp {
    pub(super) fn welcome_tab(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let mut picked: Option<Card> = None;
        // Only the Docker demo link (feature `demo`) sets it.
        #[cfg(feature = "demo")]
        let mut demo = false;
        #[cfg(not(feature = "demo"))]
        let demo = false;
        egui::ScrollArea::vertical()
            .id_salt("welcome_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let w = ui.available_width().min(720.0);
                let pad = ((ui.available_width() - w) / 2.0).max(S4);
                Frame::new()
                    .inner_margin(Margin {
                        left: pad as i8,
                        right: 0,
                        top: 40,
                        bottom: 24,
                    })
                    .show(ui, |ui| {
                        ui.set_max_width(w);
                        ui.horizontal(|ui| {
                            if let Some(tex) = &self.logo {
                                ui.add(
                                    egui::Image::from_texture(tex)
                                        .fit_to_exact_size(vec2(40.0, 40.0)),
                                );
                            }
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("Welcome to DBreak")
                                        .family(semibold())
                                        .size(FS_HEADING + 8.0),
                                );
                                ui.label(
                                    RichText::new(
                                        "A database IDE, freshly served. Connect a database to start.",
                                    )
                                    .color(p.text_dim),
                                );
                            });
                        });
                        ui.add_space(28.0);
                        let card_w = (w - S3) / 2.0;
                        let engines = if cfg!(feature = "duckdb") {
                            "PostgreSQL, MySQL, SQLite or DuckDB"
                        } else {
                            "PostgreSQL, MySQL or SQLite"
                        };
                        let connect = format!("{engines}; paste a postgres:// or mysql:// URL");
                        let mut cards: Vec<(&str, &str, String, Card)> = vec![
                            (
                                icon::PLUGS_CONNECTED,
                                "Connect a database",
                                connect,
                                Card::Connect,
                            ),
                            (
                                icon::STOREFRONT,
                                "Try the sample shop",
                                "orders, customers and products in a SQLite file; no server, no Docker"
                                    .to_owned(),
                                Card::Sample,
                            ),
                            (
                                icon::DOWNLOAD_SIMPLE,
                                "Import connections",
                                "from DataGrip, DBeaver or TablePlus; passwords are never read"
                                    .to_owned(),
                                Card::Import,
                            ),
                        ];
                        if cfg!(feature = "duckdb") {
                            cards.push((
                                icon::FILE_CSV,
                                "Open a data file",
                                "CSV, Parquet or JSON as tables you query with SQL".to_owned(),
                                Card::DataFile,
                            ));
                        }
                        cards.push((
                            icon::PALETTE,
                            "Import a VS Code theme",
                            ".json or .tmTheme; or pick one of 11 presets in Settings".to_owned(),
                            Card::Theme,
                        ));
                        cards.push((
                            icon::KEYBOARD,
                            "Keyboard cheat sheet",
                            cheat_hint(ui.ctx()),
                            Card::Cheat,
                        ));
                        for row in cards.chunks(2) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = S3;
                                for (glyph, title, sub, k) in row {
                                    let primary = *k == Card::Connect;
                                    if welcome_card(ui, card_w, glyph, title, sub, primary)
                                        .clicked()
                                    {
                                        picked = Some(*k);
                                    }
                                }
                            });
                            ui.add_space(S3);
                        }
                        #[cfg(feature = "demo")]
                        {
                            // A clone of the repo still has the Docker demo.
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("From a clone of the repo:")
                                        .size(FS_SMALL)
                                        .color(p.text_faint),
                                );
                                if ui
                                    .link(
                                        RichText::new(
                                            "the Docker demo database (demo/up.sh, 127.0.0.1:55439)",
                                        )
                                        .size(FS_SMALL),
                                    )
                                    .clicked()
                                {
                                    demo = true;
                                }
                            });
                            ui.add_space(S2);
                        }
                        ui.add_space(S3);
                        ui.label(RichText::new("Good to know").family(semibold()));
                        ui.add_space(S1);
                        for (what, cmd) in [
                            ("Search commands, tables and settings", km::Cmd::Palette),
                            ("Run the statement at the caret", km::Cmd::Run),
                            ("Settings: themes, fonts, density", km::Cmd::Settings),
                            ("New console", km::Cmd::NewConsole),
                        ] {
                            ui.horizontal(|ui| {
                                w::key_hint(ui, &km::label(ui.ctx(), cmd));
                                ui.label(RichText::new(what).color(p.text_dim));
                            });
                        }
                    });
            });
        if demo {
            self.open_demo_source();
        }
        let ctx = ui.ctx().clone();
        match picked {
            None => {}
            Some(Card::Connect) => self.run_action(&ctx, shell::Action::NewSource),
            Some(Card::Sample) => self.open_sample_shop(),
            Some(Card::Import) => self.open_conn_import(ImportApp::DataGrip),
            Some(Card::DataFile) => self.run_action(&ctx, shell::Action::OpenDataFile),
            Some(Card::Theme) => self.run_action(&ctx, shell::Action::ImportTheme),
            Some(Card::Cheat) => self.cheat_sheet = true,
        }
    }

    /// Where the sample lives: `<workspace>/samples/`, or a temp folder
    /// for a workspace that is not on disk (tests, demo / screenshot runs).
    fn sample_path(&self) -> std::path::PathBuf {
        let dir = match &self.ws_dir {
            Some(d) => d.join("samples"),
            None => std::env::temp_dir().join(format!("dbreak-sample-{}", std::process::id())),
        };
        dir.join(SAMPLE_FILE)
    }

    /// X16 "Try the sample shop": build the sample once, add it as a saved
    /// SQLite source (dev), and open a console on it with a first query.
    pub(super) fn open_sample_shop(&mut self) {
        let path = self.sample_path();
        if let Err(e) = build_sample(&path) {
            self.log(format!("sample shop: {e}"), true);
            return;
        }
        let path_text = path.to_string_lossy().into_owned();
        let id = match self
            .sources
            .iter()
            .find(|s| s.ds.kind == wsp::Kind::Sqlite && s.ds.path == path_text)
        {
            Some(s) => s.ds.id.clone(),
            None => {
                let ds = DataSource {
                    id: wsp::new_id(),
                    name: SAMPLE_NAME.into(),
                    kind: wsp::Kind::Sqlite,
                    path: path_text,
                    port: 0,
                    user: String::new(),
                    database: String::new(),
                    group: Group::Dev,
                    ..Default::default()
                };
                let id = ds.id.clone();
                let ctx = self.ctx.clone();
                let saved = self.ws_dir.is_some();
                self.sources.push(SourceState::new(ds, saved, &ctx));
                self.log(format!("{SAMPLE_NAME} added: {}", path.display()), false);
                id
            }
        };
        // The empty console of a first run takes the query; otherwise a
        // new console (never over someone's text).
        let active = &self.consoles[self.active];
        let untouched = active.editor.trim().is_empty() || active.editor == STARTER_TEXT;
        if untouched && active.source.is_empty() {
            let ci = self.active;
            // The caret on `select`, so the run key runs it at once.
            let at = SAMPLE_QUERY.find("select").unwrap_or(0);
            let ctx = self.ctx.clone();
            self.set_editor(
                &ctx,
                ci,
                SAMPLE_QUERY.to_owned(),
                crate::editing::Sel::caret(at),
            );
            self.bind_console(ci, &id);
        } else {
            let name = self.unique_console_name();
            self.push_console(name, SAMPLE_QUERY.to_owned(), id.clone());
            if let Some(si) = self.src_index(&id) {
                self.connect_source(si);
            }
        }
        self.show_welcome = false;
    }

    /// Add the Docker demo database (unsaved, password in memory) and bind
    /// the active console to it.
    pub(super) fn open_demo_source(&mut self) {
        if self.src_index(DEMO_ID).is_none() {
            let ds = DataSource {
                id: DEMO_ID.into(),
                name: "breakfast (demo)".into(),
                host: "127.0.0.1".into(),
                port: 55439,
                user: "breakfast".into(),
                database: "breakfast".into(),
                group: Group::Dev,
                ..Default::default()
            };
            self.secrets.remember(DEMO_ID, "breakfast".into());
            let ctx = self.ctx.clone();
            self.sources.insert(0, SourceState::new(ds, false, &ctx));
            self.log(
                "demo database added for this session (start it with demo/up.sh)".to_owned(),
                false,
            );
        }
        self.bind_console(self.active, DEMO_ID);
        self.show_welcome = false;
    }

    /// ⌘? — every command with its current chords, by area.
    pub(super) fn cheat_sheet_window(&mut self, ctx: &egui::Context) {
        if !self.cheat_sheet {
            return;
        }
        let keymap = km::of(ctx);
        let p = tokens::active();
        let list_h = (ctx.content_rect().height() - 200.0).clamp(240.0, 620.0);
        let mut close = false;
        let shown = crate::ui::dialog::modal(
            ctx,
            "cheat_sheet",
            icon::KEYBOARD,
            "Keyboard shortcuts",
            crate::ui::dialog::W_L,
            true,
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("cheat_scroll")
                    .max_height(list_h)
                    .show(ui, |ui| {
                        ui.columns(2, |cols| {
                            for (n, area) in Area::ALL.iter().enumerate() {
                                let ui = &mut cols[usize::from(n >= 3)];
                                ui.add_space(S2);
                                ui.label(
                                    RichText::new(area.label())
                                        .family(semibold())
                                        .color(p.text_dim),
                                );
                                for d in km::DEFS.iter().filter(|d| d.area == *area) {
                                    let chords = keymap.chords(d.cmd);
                                    let Some(c) = chords.first() else {
                                        continue;
                                    };
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(d.label).size(FS_SMALL));
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                w::key_hint(ui, &c.label());
                                            },
                                        );
                                    });
                                }
                            }
                        });
                    });
                crate::ui::dialog::footer(ui, |ui| {
                    if crate::ui::dialog::primary(ui, "Done", true, false).clicked() {
                        close = true;
                    }
                    if crate::ui::dialog::secondary(ui, "Edit keymap…").clicked() {
                        close = true;
                        self.open_settings(Some(settings_page::Page::Keymap));
                    }
                });
            },
        );
        if shown.cancel || close {
            self.cheat_sheet = false;
        }
    }
}

/// The Welcome cards.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Card {
    Connect,
    Sample,
    Import,
    DataFile,
    Theme,
    Cheat,
}

fn cheat_hint(ctx: &egui::Context) -> String {
    match km::label(ctx, km::Cmd::CheatSheet) {
        k if k.is_empty() => "every shortcut on one page".to_owned(),
        k => format!("every shortcut on one page ({k})"),
    }
}

/// A clickable card: icon, title, one line below.
fn welcome_card(
    ui: &mut egui::Ui,
    width: f32,
    glyph: &str,
    title: &str,
    sub: &str,
    primary: bool,
) -> egui::Response {
    let p = pal(ui);
    let (rect, r) = ui.allocate_exact_size(vec2(width, 76.0), Sense::click());
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if r.hovered() { p.surface2 } else { p.surface };
    let stroke = if primary {
        p.accent
    } else if r.hovered() {
        p.border_strong
    } else {
        p.border
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(RADIUS + 2),
        fill,
        Stroke::new(1.0, stroke),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.left_center() + vec2(22.0, 0.0),
        egui::Align2::LEFT_CENTER,
        glyph,
        egui::FontId::proportional(24.0),
        if primary { p.accent_text } else { p.text_dim },
    );
    painter.text(
        rect.left_top() + vec2(58.0, 18.0),
        egui::Align2::LEFT_TOP,
        title,
        egui::FontId::new(14.0, semibold()),
        p.text,
    );
    let sub = painter.layout(
        sub.to_owned(),
        egui::FontId::proportional(FS_SMALL),
        p.text_dim,
        width - 72.0,
    );
    painter.galley(rect.left_top() + vec2(58.0, 40.0), sub, p.text_dim);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "dbreak-welcome-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        if d.exists() {
            std::fs::remove_dir_all(&d).unwrap();
        }
        d
    }

    #[test]
    fn the_sample_shop_builds_and_its_first_query_returns_rows() {
        let dir = temp_dir("build");
        let path = dir.join("samples").join(SAMPLE_FILE);
        build_sample(&path).unwrap();
        let c = rusqlite::Connection::open(&path).unwrap();
        let tables: i64 = c
            .query_row(
                "select count(*) from sqlite_master where type = 'table'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(tables >= 14, "the shop tables: {tables}");
        let orders: i64 = c
            .query_row("select count(*) from orders", [], |r| r.get(0))
            .unwrap();
        assert!(orders > 0);
        let mut q = c.prepare(SAMPLE_QUERY).unwrap();
        let n = q.query_map([], |_| Ok(())).unwrap().count();
        assert!(n > 0 && n <= 100, "{n}");
        drop(q);
        drop(c);
        // A second call keeps the file (rows the user edited survive).
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        build_sample(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            before
        );
        assert!(!path.with_extension("sqlite.part").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn try_the_sample_shop_adds_one_saved_sqlite_source_under_the_workspace() {
        let dir = temp_dir("app");
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut a = DBreakApp::new_in(&ctx, "test".into(), true, false, Some(dir.clone()));
        assert!(a.sources.is_empty());
        a.open_sample_shop();
        a.open_sample_shop();
        let lite: Vec<&SourceState> = a
            .sources
            .iter()
            .filter(|s| s.ds.kind == wsp::Kind::Sqlite)
            .collect();
        assert_eq!(lite.len(), 1, "a second click reuses the source");
        let s = lite[0];
        assert!(s.saved);
        assert_eq!(s.ds.name, SAMPLE_NAME);
        assert_eq!(s.ds.group, Group::Dev);
        assert_eq!(
            std::path::Path::new(&s.ds.path),
            dir.join("samples").join(SAMPLE_FILE)
        );
        assert!(dir.join("samples").join(SAMPLE_FILE).exists());
        assert!(!a.show_welcome);
        let bound: Vec<&Console> = a.consoles.iter().filter(|c| c.source == s.ds.id).collect();
        assert_eq!(bound.len(), 2, "the empty first console, then a new one");
        assert_eq!(a.consoles.len(), 2, "no empty console left behind");
        assert!(bound.iter().all(|c| c.editor == SAMPLE_QUERY));
        drop(a);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
