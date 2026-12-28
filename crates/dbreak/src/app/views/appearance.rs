//! X2: the active theme and its friends — preset / user theme lists, the
//! "Follow OS" pair, hot reload of `~/.config/dbreak/themes/*.toml`
//! (mtime poll, at most once a second, no restart), font sizes / density,
//! and VS Code import. Pure parsing lives in `crate::theme`; the colour view
//! in `crate::ui::tokens`.

use std::path::PathBuf;
use std::time::SystemTime;

use super::*;
use crate::theme::{self as th, Kind, Theme, UserTheme};
use crate::ui::fonts::{self, FontFiles, MonoFace, UiFace};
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

pub(super) use dbreak_config::settings::{default_dark, default_light};

pub(super) struct Themes {
    /// The theme on screen (the editor's working copy while it previews).
    pub current: Theme,
    /// Id picked by the user (what settings.json keeps).
    pub selected: String,
    pub follow_os: bool,
    pub dark_id: String,
    pub light_id: String,
    pub appearance: Appearance,
    /// X15 (C3): the files of the `custom` faces (settings.json).
    pub font_files: FontFiles,
    /// X15 (C3): why the UI / mono file is not in use (shown in Settings).
    pub font_errors: [Option<String>; 2],
    pub user: Vec<UserTheme>,
    /// `~/.config/dbreak/themes`; `None` in demo / screenshot runs.
    pub dir: Option<PathBuf>,
    fingerprint: Vec<(PathBuf, SystemTime)>,
    last_poll: f64,
    os_seen: Option<egui::Theme>,
    /// X6b: with Follow OS on, the top bar toggle overrides the OS until it
    /// switches away from this theme (not saved: a restart follows the OS).
    os_override: Option<egui::Theme>,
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
            selected: th::normalize_id(&s.base.theme),
            follow_os: s.base.follow_os,
            dark_id: s.base.theme_dark.clone(),
            light_id: s.base.theme_light.clone(),
            appearance: s.appearance.clamped(),
            font_files: s.font_files.clone(),
            font_errors: [None, None],
            user,
            dir,
            fingerprint,
            last_poll: 0.0,
            os_seen: None,
            os_override: None,
            dirty: false,
        };
        // X6b: DBREAK_UI_FONT=inter|plex-sans|source-sans wins for one run.
        if let Some(f) = crate::env::var("UI_FONT")
            .as_deref()
            .and_then(UiFace::parse)
        {
            t.appearance.ui_face = f;
        }
        // X15: DBREAK_MONO_FONT=plex-mono|jetbrains-mono|… likewise.
        if let Some(f) = crate::env::var("MONO_FONT")
            .as_deref()
            .and_then(MonoFace::parse)
        {
            t.appearance.mono_face = f;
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

/// X6b: a picked theme becomes the dark or the light slot by its kind.
fn pick_slot(dark: &mut String, light: &mut String, id: &str, kind: Kind) {
    match kind {
        Kind::Dark => *dark = id.to_owned(),
        Kind::Light => *light = id.to_owned(),
    }
}

/// X6b: where the toggle goes from a dark (or light) theme: the other slot,
/// or the default of that kind when the slot's theme is gone.
fn toggle_target(is_dark: bool, dark: &str, light: &str, exists: impl Fn(&str) -> bool) -> String {
    let (slot, fallback) = if is_dark {
        (light, default_light())
    } else {
        (dark, default_dark())
    };
    if exists(slot) {
        slot.to_owned()
    } else {
        fallback
    }
}

/// X6b: what Follow OS does this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OsStep {
    Stay,
    /// The OS theme changed (or is first seen): show that slot.
    Follow(egui::Theme),
    /// The OS switched away from the theme it had when the toggle
    /// overrode it: drop the override and follow again.
    Resume(egui::Theme),
}

fn os_step(
    os: Option<egui::Theme>,
    seen: Option<egui::Theme>,
    overridden_at: Option<egui::Theme>,
) -> OsStep {
    let Some(os) = os else {
        return OsStep::Stay;
    };
    match overridden_at {
        Some(at) if at == os => OsStep::Stay,
        Some(_) => OsStep::Resume(os),
        None if seen != Some(os) => OsStep::Follow(os),
        None => OsStep::Stay,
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
        // X6b: picking a theme always sets the slot of its kind, so the top
        // bar toggle comes back to it (was: only with Follow OS on).
        pick_slot(
            &mut self.themes.dark_id,
            &mut self.themes.light_id,
            id,
            t.meta.kind,
        );
        self.themes.selected = id.to_owned();
        self.themes.current = t;
        self.themes.apply(ctx);
    }

    /// The top bar / palette toggle: between the chosen dark theme and the
    /// chosen light theme (X6b: `theme_dark` / `theme_light`, set by every
    /// pick). With Follow OS on, the toggle overrides the OS until the OS
    /// switches again.
    pub(super) fn toggle_theme(&mut self, ctx: &egui::Context) {
        let id = {
            let t = &self.themes;
            toggle_target(t.is_dark(), &t.dark_id, &t.light_id, |id| {
                t.find(id).is_some()
            })
        };
        let Some(next) = self.themes.find(&id) else {
            return;
        };
        if self.themes.follow_os {
            let os = ctx.system_theme();
            self.themes.os_override = os;
            if os.is_some() {
                let back = if next.is_dark() { "light" } else { "dark" };
                self.toasts.push(
                    ToastKind::Info,
                    format!("Follow OS paused: back to the OS theme when it switches to {back}"),
                );
            }
        }
        self.select_theme(ctx, &id);
    }

    pub(super) fn set_appearance(&mut self, ctx: &egui::Context, a: Appearance) {
        if a != self.themes.appearance {
            let faces = (a.ui_face, a.mono_face)
                != (
                    self.themes.appearance.ui_face,
                    self.themes.appearance.mono_face,
                );
            self.themes.appearance = a.clamped();
            if faces {
                // X15 (C3): a `custom` face reads its file first.
                self.load_font_files(ctx);
            } else {
                self.themes.apply(ctx);
            }
        }
    }

    /// X15 (C3): read the files of the `custom` faces and hand them to the
    /// font installer, then apply. A file that is missing or unreadable
    /// leaves the default face in its place, with a warning in Output (and
    /// under the picker in Settings).
    pub(super) fn load_font_files(&mut self, ctx: &egui::Context) {
        let a = self.themes.appearance;
        let files = self.themes.font_files.clone();
        let slots = [
            (
                a.ui_face == UiFace::Custom,
                files.ui.as_str(),
                "UI font",
                UiFace::default().label(),
            ),
            (
                a.mono_face == MonoFace::Custom,
                files.mono.as_str(),
                "editor font",
                MonoFace::default().label(),
            ),
        ];
        let mut loaded: [Option<fonts::FontFile>; 2] = [None, None];
        let mut errors: [Option<String>; 2] = [None, None];
        for (i, (custom, path, what, fallback)) in slots.into_iter().enumerate() {
            if !custom {
                continue;
            }
            let res = if path.trim().is_empty() {
                Err("no file chosen".to_owned())
            } else {
                let full = crate::env::expand_home(path.trim());
                fonts::read_font_file(&full.to_string_lossy()).and_then(|f| {
                    if i == 0 && fonts::replaces_icons(&f) {
                        Err(
                            "it has glyphs of its own where the app's icons are (a Nerd \
                             Font?); it works as the editor font"
                                .to_owned(),
                        )
                    } else {
                        Ok(f)
                    }
                })
            };
            match res {
                Ok(f) => loaded[i] = Some(f),
                Err(e) => {
                    let shown = if path.is_empty() { "(none)" } else { path };
                    self.log(format!("{what} file {shown}: {e}; using {fallback}"), true);
                    errors[i] = Some(format!("{e}; using {fallback}"));
                }
            }
        }
        let [ui, mono] = loaded;
        fonts::set_files(ctx, ui, mono);
        self.themes.font_errors = errors;
        self.themes.apply(ctx);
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
            let step = os_step(os, self.themes.os_seen, self.themes.os_override);
            if os.is_some() {
                self.themes.os_seen = os;
            }
            let target = match step {
                OsStep::Stay => None,
                OsStep::Follow(t) => Some(t),
                OsStep::Resume(t) => {
                    self.themes.os_override = None;
                    self.toasts
                        .push(ToastKind::Info, "Following the OS theme again");
                    Some(t)
                }
            };
            if let Some(os) = target {
                let id = match os {
                    egui::Theme::Light => self.themes.light_id.clone(),
                    egui::Theme::Dark => self.themes.dark_id.clone(),
                };
                if let Some(t) = self.themes.find(&id) {
                    self.themes.selected = id;
                    self.themes.current = t;
                    self.themes.dirty = true;
                }
            }
        } else {
            self.themes.os_seen = None;
            self.themes.os_override = None;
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
                let res = dbreak_config::files::write_atomic(&path, th::to_toml(&t));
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
        // P3: reads the file and follows its `include` one level.
        match th::vscode::import_file(path) {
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

#[cfg(test)]
mod toggle_tests {
    use super::*;
    use egui::Theme::{Dark, Light};

    /// The slots after picks, then where the toggle goes.
    #[test]
    fn the_toggle_flips_between_the_picked_dark_and_light_themes() {
        let (mut dark, mut light) = (default_dark(), default_light());
        pick_slot(&mut dark, &mut light, "dracula", Kind::Dark);
        pick_slot(&mut dark, &mut light, "solarized-light", Kind::Light);
        let all = |_: &str| true;
        assert_eq!(toggle_target(true, &dark, &light, all), "solarized-light");
        assert_eq!(toggle_target(false, &dark, &light, all), "dracula");
        // Picking another dark theme only changes the dark slot.
        pick_slot(&mut dark, &mut light, "catppuccin-mocha", Kind::Dark);
        assert_eq!(light, "solarized-light");
        assert_eq!(toggle_target(false, &dark, &light, all), "catppuccin-mocha");
    }

    #[test]
    fn a_missing_slot_falls_back_to_the_default_of_its_kind() {
        let only_builtin = |id: &str| id.starts_with("dbreak-");
        assert_eq!(
            toggle_target(true, "dracula", "gone-light", only_builtin),
            default_light()
        );
        assert_eq!(
            toggle_target(false, "gone-dark", "dbreak-light", only_builtin),
            default_dark()
        );
    }

    #[test]
    fn follow_os_follows_changes_and_a_toggle_holds_until_the_os_switches() {
        // First sight and changes are followed; the same theme is not.
        assert_eq!(os_step(Some(Dark), None, None), OsStep::Follow(Dark));
        assert_eq!(os_step(Some(Dark), Some(Dark), None), OsStep::Stay);
        assert_eq!(
            os_step(Some(Light), Some(Dark), None),
            OsStep::Follow(Light)
        );
        assert_eq!(os_step(None, Some(Dark), None), OsStep::Stay);
        // Toggled while the OS was dark: held while it stays dark…
        assert_eq!(os_step(Some(Dark), Some(Dark), Some(Dark)), OsStep::Stay);
        // …and dropped when it switches to light.
        assert_eq!(
            os_step(Some(Light), Some(Dark), Some(Dark)),
            OsStep::Resume(Light)
        );
    }
}
