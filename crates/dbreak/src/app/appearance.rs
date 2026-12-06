//! X2: the active theme and its friends — preset / user theme lists, the
//! "Follow OS" pair, hot reload of `~/.config/dbreak/themes/*.toml`
//! (mtime poll, at most once a second, no restart), font sizes / density,
//! and VS Code import. Pure parsing lives in `crate::theme`; the colour view
//! in `crate::ui::tokens`.

use std::path::PathBuf;
use std::time::SystemTime;

use super::*;
use crate::theme::{self as th, Kind, Theme, UserTheme};
use crate::ui::fonts::UiFace;
use crate::ui::tokens::{self, Appearance};

/// Where Run / Explain / Auto-Manual / the source picker live (X2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum TopBar {
    /// In the console toolbar; the top bar keeps search, history, terminal,
    /// theme and the logo.
    #[default]
    Slim,
    /// Everything in the top bar (before X2).
    Classic,
}

pub(super) fn default_dark() -> String {
    "dbreak-dark".into()
}

pub(super) fn default_light() -> String {
    "dbreak-light".into()
}

pub(super) struct Themes {
    /// The theme on screen (the editor's working copy while it previews).
    pub current: Theme,
    /// Id picked by the user (what settings.json keeps).
    pub selected: String,
    pub follow_os: bool,
    pub dark_id: String,
    pub light_id: String,
    pub appearance: Appearance,
    pub user: Vec<UserTheme>,
    /// `~/.config/dbreak/themes`; `None` in demo / screenshot runs.
    pub dir: Option<PathBuf>,
    fingerprint: Vec<(PathBuf, SystemTime)>,
    last_poll: f64,
    os_seen: Option<egui::Theme>,
    /// Re-apply on the next frame (visuals changed).
    pub dirty: bool,
}

impl Themes {
    pub fn from_settings(s: &Settings, persist: bool) -> Themes {
        let dir = if persist {
            shell::config_path("themes")
        } else {
            None
        };
        let user = dir.as_deref().map(th::load_user).unwrap_or_default();
        let fingerprint = dir.as_deref().map(th::scan).unwrap_or_default();
        let mut t = Themes {
            current: th::fallback(Kind::Dark).clone(),
            selected: th::normalize_id(&s.theme),
            follow_os: s.follow_os,
            dark_id: s.theme_dark.clone(),
            light_id: s.theme_light.clone(),
            appearance: s.appearance.clamped(),
            user,
            dir,
            fingerprint,
            last_poll: 0.0,
            os_seen: None,
            dirty: false,
        };
        // X6b: DBREAK_UI_FONT=inter|plex-sans|source-sans wins for one run.
        if let Some(f) = crate::env::var("UI_FONT")
            .as_deref()
            .and_then(UiFace::parse)
        {
            t.appearance.ui_face = f;
        }
        // DBREAK_THEME=<id> (or the old light / dark) wins for one run.
        if let Some(env) = crate::env::var("THEME") {
            t.selected = th::normalize_id(&env);
            t.follow_os = false;
        }
        t.current = t
            .find(&t.selected)
            .unwrap_or_else(|| th::fallback(Kind::Dark).clone());
        t
    }

    pub fn apply(&self, ctx: &egui::Context) {
        tokens::apply(ctx, &self.current, self.appearance);
    }

    /// A theme by id: user themes shadow presets of the same id.
    pub fn find(&self, id: &str) -> Option<Theme> {
        self.user
            .iter()
            .filter_map(|u| u.theme.as_ref().ok())
            .find(|t| t.meta.id == id)
            .cloned()
            .or_else(|| th::builtin_by_id(id).cloned())
    }

    /// Every theme for the gallery: presets, then user themes.
    pub fn all(&self) -> Vec<Theme> {
        let mut v: Vec<Theme> = th::builtin()
            .iter()
            .filter(|b| !self.user_has(&b.meta.id))
            .cloned()
            .collect();
        v.extend(
            self.user
                .iter()
                .filter_map(|u| u.theme.as_ref().ok())
                .cloned(),
        );
        v
    }

    fn user_has(&self, id: &str) -> bool {
        self.user
            .iter()
            .any(|u| u.theme.as_ref().is_ok_and(|t| t.meta.id == id))
    }

    pub fn is_dark(&self) -> bool {
        self.current.is_dark()
    }
}

impl DBreakApp {
    /// Switch to theme `id` (presets or user themes) without a restart.
    pub(super) fn select_theme(&mut self, ctx: &egui::Context, id: &str) {
        let Some(t) = self.themes.find(id) else {
            self.toasts
                .push(ToastKind::Error, format!("no theme named {id}"));
            return;
        };
        // With Follow OS on, picking a theme sets the slot of its kind.
        if self.themes.follow_os {
            match t.meta.kind {
                Kind::Dark => self.themes.dark_id = id.to_owned(),
                Kind::Light => self.themes.light_id = id.to_owned(),
            }
        }
        self.themes.selected = id.to_owned();
        self.themes.current = t;
        self.themes.apply(ctx);
    }

    /// The top bar / palette toggle: to the other member of the dark /
    /// light pair (stops following the OS).
    pub(super) fn toggle_theme(&mut self, ctx: &egui::Context) {
        self.themes.follow_os = false;
        let id = if self.themes.is_dark() {
            self.themes.light_id.clone()
        } else {
            self.themes.dark_id.clone()
        };
        let id = if self.themes.find(&id).is_some() {
            id
        } else if self.themes.is_dark() {
            default_light()
        } else {
            default_dark()
        };
        self.select_theme(ctx, &id);
    }

    pub(super) fn set_appearance(&mut self, ctx: &egui::Context, a: Appearance) {
        if a != self.themes.appearance {
            self.themes.appearance = a.clamped();
            self.themes.apply(ctx);
        }
    }

    /// Once per frame: hot reload of user themes and Follow OS.
    pub(super) fn themes_tick(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if let Some(dir) = self.themes.dir.clone()
            && now - self.themes.last_poll >= 1.0
        {
            self.themes.last_poll = now;
            let fp = th::scan(&dir);
            if fp != self.themes.fingerprint {
                self.themes.fingerprint = fp;
                self.themes.user = th::load_user(&dir);
                let mut notes = Vec::new();
                for u in &self.themes.user {
                    match &u.theme {
                        Err(e) => notes.push((format!("theme {}: {e}", file_label(&u.path)), true)),
                        Ok(_) if !u.notes.is_empty() => notes.push((
                            format!("theme {}: {}", file_label(&u.path), u.notes.join("; ")),
                            false,
                        )),
                        Ok(_) => {}
                    }
                }
                for (n, err) in notes {
                    self.log(n, err);
                }
                // The active theme reloads in place (or falls back if gone).
                if !self.theme_editor_open() {
                    let id = self.themes.selected.clone();
                    match self.themes.find(&id) {
                        Some(t) if t != self.themes.current => {
                            self.themes.current = t;
                            self.themes.dirty = true;
                        }
                        None => {
                            self.themes.current =
                                th::fallback(self.themes.current.meta.kind).clone();
                            self.themes.dirty = true;
                        }
                        _ => {}
                    }
                }
            }
        }
        // Keep polling while a user theme is on screen or Settings is open.
        let user_active = matches!(self.themes.current.meta.origin, th::Origin::User(_));
        if self.themes.dir.is_some() && (user_active || self.show_settings) {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        if self.themes.follow_os {
            let os = ctx.system_theme();
            if os.is_some() && os != self.themes.os_seen {
                self.themes.os_seen = os;
                let id = match os {
                    Some(egui::Theme::Light) => self.themes.light_id.clone(),
                    _ => self.themes.dark_id.clone(),
                };
                if let Some(t) = self.themes.find(&id) {
                    self.themes.selected = id;
                    self.themes.current = t;
                    self.themes.dirty = true;
                }
            }
        } else {
            self.themes.os_seen = None;
        }
        if self.themes.dirty {
            self.themes.dirty = false;
            self.themes.apply(ctx);
        }
    }

    /// Write `t` as `<themes>/<id>.toml` (demo runs: memory only) and
    /// select it. Returns the id.
    pub(super) fn save_user_theme(&mut self, ctx: &egui::Context, mut t: Theme) -> String {
        if th::builtin_by_id(&t.meta.id).is_some() {
            t.meta.id = format!("{}-custom", t.meta.id);
        }
        let id = t.meta.id.clone();
        match self.themes.dir.clone() {
            Some(dir) => {
                let path = dir.join(format!("{id}.toml"));
                let res = std::fs::create_dir_all(&dir)
                    .and_then(|()| std::fs::write(&path, th::to_toml(&t)));
                match res {
                    Ok(()) => {
                        t.meta.origin = th::Origin::User(path.clone());
                        self.toasts.push(
                            ToastKind::Success,
                            format!("saved theme {}", file_label(&path)),
                        );
                    }
                    Err(e) => self
                        .toasts
                        .push(ToastKind::Error, format!("theme not saved: {e}")),
                }
            }
            None => self.toasts.push(
                ToastKind::Info,
                "demo run: the theme is kept in memory only",
            ),
        }
        self.themes
            .user
            .retain(|u| u.theme.as_ref().map(|x| x.meta.id != id).unwrap_or(true));
        self.themes.user.push(UserTheme {
            path: PathBuf::from(format!("{id}.toml")),
            theme: Ok(t),
            notes: Vec::new(),
        });
        // The next poll must not see the new file as a change to undo.
        if let Some(dir) = &self.themes.dir {
            self.themes.fingerprint = th::scan(dir);
        }
        self.select_theme(ctx, &id);
        id
    }
}

impl DBreakApp {
    /// Import a VS Code `.json` / `.tmTheme` file (picker), save it as a
    /// user theme and select it.
    pub(super) fn import_theme_dialog(&mut self, ctx: &egui::Context) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Import a VS Code theme")
            .add_filter("VS Code / TextMate theme", &["json", "jsonc", "tmTheme"])
            .pick_file()
        else {
            return;
        };
        self.import_theme_file(ctx, &path);
    }

    pub(super) fn import_theme_file(&mut self, ctx: &egui::Context, path: &std::path::Path) {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                self.toasts
                    .push(ToastKind::Error, format!("{}: {e}", file_label(path)));
                return;
            }
        };
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "imported".into());
        match th::vscode::import(&text, &stem) {
            Ok((t, notes)) => {
                for n in &notes {
                    self.log(format!("import {}: {n}", file_label(path)), false);
                }
                let name = t.meta.name.clone();
                self.save_user_theme(ctx, t);
                self.toasts.push(
                    ToastKind::Success,
                    format!("imported {name} (notes in Output)"),
                );
            }
            Err(e) => self
                .toasts
                .push(ToastKind::Error, format!("{}: {e}", file_label(path))),
        }
    }
}

impl DBreakApp {
    /// True while the theme editor previews a working copy (hot reload
    /// must not replace it).
    pub(super) fn theme_editor_open(&self) -> bool {
        self.settings_page.editor.is_some()
    }
}

/// A file name for messages (never the full path: no home dir on screen).
fn file_label(p: &std::path::Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}
