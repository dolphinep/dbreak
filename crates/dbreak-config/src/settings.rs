//! A workspace's `settings.json` (review S12): the one schema, defaults and
//! file I/O shared by the app and `dbreak --mcp`. The app keeps the fields
//! typed by its UI crates (appearance, top bar, Assistant, in-app MCP) in its
//! own struct, which flattens this one in, so the file is one JSON object as
//! before. Unknown fields are ignored on read (no `deny_unknown_fields`); a
//! file that does not parse gives the defaults.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use dbreak_core::format::KeywordCase;

/// The file name under a workspace directory.
pub const SETTINGS_FILE: &str = "settings.json";

/// X9 (2): minutes an open result may sit unread before it is closed; the
/// driver's `DEFAULT_CURSOR_IDLE` is this many minutes.
pub const DEFAULT_CURSOR_IDLE_MIN: u32 = 5;

/// The theme id a fresh install uses for dark (and the default theme).
pub fn default_dark() -> String {
    "dbreak-dark".into()
}

/// The theme id a fresh install uses for light.
pub fn default_light() -> String {
    "dbreak-light".into()
}

fn default_cursor_idle_min() -> u32 {
    DEFAULT_CURSOR_IDLE_MIN
}

fn is_zero(x: &f32) -> bool {
    *x == 0.0
}

/// The part of `settings.json` that is not typed by a UI crate.
#[derive(Serialize, Deserialize, PartialEq, Clone, Debug)]
pub struct Settings {
    /// X2: theme id (`dbreak-dark`, a user theme's file stem); pre-X2
    /// files say `dark` / `light`.
    pub theme: String,
    /// X2: follow the OS between `theme_dark` and `theme_light`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_os: bool,
    #[serde(default = "default_dark")]
    pub theme_dark: String,
    #[serde(default = "default_light")]
    pub theme_light: String,
    pub side: Option<SideView>,
    /// Data table preferences (V2); absent in older files.
    #[serde(default)]
    pub grid: GridPrefs,
    /// Preferred terminal app for "Open terminal here" (V6; "" = default).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub terminal: String,
    /// Last folder picked in an export save dialog (W1a; "" = Downloads).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub export_dir: String,
    /// W1b: console results in the bottom tool window or under the editor.
    #[serde(default)]
    pub results_placement: ResultsPlacement,
    /// W2b: the OS title bar instead of ours (read at start).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native_title_bar: bool,
    /// W4a: keyword case for Format SQL.
    #[serde(default)]
    pub keyword_case: KeywordCase,
    /// X4: width of the Design-mode DBML code pane (0 = default).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub code_pane_w: f32,
    /// X9 (2): minutes an open result may sit unread before it is closed
    /// (0 = until the next statement).
    #[serde(default = "default_cursor_idle_min")]
    pub cursor_idle_min: u32,
    /// Review #23: system ssh and ControlMaster (absent in older files).
    #[serde(default)]
    pub ssh: SshSettings,
    /// X15 (A2): console / explorer connections (absent in older files).
    #[serde(default)]
    pub connections: ConnectionSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: default_dark(),
            follow_os: false,
            theme_dark: default_dark(),
            theme_light: default_light(),
            side: Some(SideView::Explorer),
            grid: GridPrefs::default(),
            terminal: String::new(),
            export_dir: String::new(),
            results_placement: ResultsPlacement::Bottom,
            native_title_bar: false,
            keyword_case: KeywordCase::default(),
            code_pane_w: 0.0,
            cursor_idle_min: DEFAULT_CURSOR_IDLE_MIN,
            ssh: SshSettings::default(),
            connections: ConnectionSettings::default(),
        }
    }
}

impl Settings {
    /// `settings.json` under the workspace directory `dir`.
    pub fn load(dir: &Path) -> Self {
        load(dir)
    }
}

/// `settings.json` under `dir` as `T` (the app passes its own struct that
/// flattens [`Settings`]); missing or not JSON = `T::default()`. A value
/// this build cannot read (written by a newer build: a font, theme mode …
/// it does not know) falls back to its default alone; every other setting
/// is kept (see [`lenient`]).
pub fn load<T: Serialize + DeserializeOwned + Default>(dir: &Path) -> T {
    let Ok(text) = std::fs::read_to_string(dir.join(SETTINGS_FILE)) else {
        return T::default();
    };
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(v) => lenient(v),
        Err(e) => {
            tracing::warn!("{SETTINGS_FILE} is not JSON ({e}); using the defaults");
            T::default()
        }
    }
}

/// `v` as `T`, keeping what can be read: on a failure, start from
/// `T::default()` and lay the keys of `v` over it one by one (objects key by
/// key, two levels down); a key that does not fit keeps its default and is
/// logged. A newer build's file read by an older build so loses only the
/// values the older build cannot know.
pub fn lenient<T: Serialize + DeserializeOwned + Default>(v: serde_json::Value) -> T {
    use serde_json::Value;
    if let Ok(t) = serde_json::from_value::<T>(v.clone()) {
        return t;
    }
    let Ok(mut base) = serde_json::to_value(T::default()) else {
        return T::default();
    };
    let fits = |doc: &Value| serde_json::from_value::<T>(doc.clone()).is_ok();
    if !fits(&base) || !v.is_object() {
        return T::default();
    }
    let mut dropped = Vec::new();
    overlay(&mut base, &v, &[], 2, &fits, &mut dropped);
    if !dropped.is_empty() {
        tracing::warn!(
            "{SETTINGS_FILE}: not understood by this build, defaults used for {}",
            dropped.join(", ")
        );
    }
    serde_json::from_value(base).unwrap_or_default()
}

/// Lay each key of `src` into the object at `path` in `doc` when the whole
/// document still reads (`fits`); an object that does not fit as a whole is
/// laid key by key (`depth` levels).
fn overlay(
    doc: &mut serde_json::Value,
    src: &serde_json::Value,
    path: &[String],
    depth: usize,
    fits: &dyn Fn(&serde_json::Value) -> bool,
    dropped: &mut Vec<String>,
) {
    use serde_json::Value;
    let Value::Object(keys) = src else {
        return;
    };
    for (k, val) in keys {
        let mut at: Vec<String> = path.to_vec();
        at.push(k.clone());
        let old = get_at(doc, &at).cloned();
        set_at(doc, &at, val.clone());
        if fits(doc) {
            continue;
        }
        match old {
            Some(prev) => set_at(doc, &at, prev),
            None => remove_at(doc, &at),
        }
        let into = matches!(get_at(doc, &at), Some(Value::Object(_)) | None);
        if depth > 0 && val.is_object() && into {
            if get_at(doc, &at).is_none() {
                set_at(doc, &at, Value::Object(Default::default()));
                if !fits(doc) {
                    remove_at(doc, &at);
                    dropped.push(at.join("."));
                    continue;
                }
            }
            overlay(doc, val, &at, depth - 1, fits, dropped);
        } else {
            dropped.push(at.join("."));
        }
    }
}

fn get_at<'a>(doc: &'a serde_json::Value, path: &[String]) -> Option<&'a serde_json::Value> {
    path.iter().try_fold(doc, |d, k| d.get(k))
}

fn set_at(doc: &mut serde_json::Value, path: &[String], val: serde_json::Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    if let Some(o) = get_at_mut(doc, parents).and_then(|d| d.as_object_mut()) {
        o.insert(last.clone(), val);
    }
}

fn remove_at(doc: &mut serde_json::Value, path: &[String]) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    if let Some(o) = get_at_mut(doc, parents).and_then(|d| d.as_object_mut()) {
        o.remove(last);
    }
}

fn get_at_mut<'a>(
    doc: &'a mut serde_json::Value,
    path: &[String],
) -> Option<&'a mut serde_json::Value> {
    path.iter().try_fold(doc, |d, k| d.get_mut(k))
}

/// Write `settings` as pretty JSON to `settings.json` under `dir` (creating
/// it); a failure is logged, never fatal.
pub fn save<T: Serialize>(dir: &Path, settings: &T) {
    let body = match serde_json::to_string_pretty(settings) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("{SETTINGS_FILE} not saved: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        tracing::warn!("create the config dir: {e}");
    }
    if let Err(e) = std::fs::write(dir.join(SETTINGS_FILE), body) {
        tracing::warn!("{SETTINGS_FILE} not saved: {e}");
    }
}

/// Left side panel views (activity bar).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum SideView {
    Explorer,
    Queries,
    Settings,
}

/// Where a console's results show (W1b; DataGrip offers both).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResultsPlacement {
    /// The `Results` tab of the bottom tool window.
    #[default]
    Bottom,
    /// Under the editor, inside the console tab (the pre-W1b look).
    Inline,
}

impl ResultsPlacement {
    pub fn toggled(self) -> Self {
        match self {
            Self::Bottom => Self::Inline,
            Self::Inline => Self::Bottom,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Bottom => "bottom",
            Self::Inline => "inline",
        }
    }
}

/// Row density, frozen first column and per-table column preferences.
#[derive(Serialize, Deserialize, PartialEq, Clone, Debug)]
#[serde(default)]
pub struct GridPrefs {
    pub compact: bool,
    pub freeze_first: bool,
    /// Security audit #21: CSV / TSV exports and grid copies put a `'` before
    /// text that a spreadsheet would run as a formula (`=`, `+`, `-`, `@`, tab,
    /// CR; plain numbers are kept). On by default; `false` writes values as
    /// they are.
    pub formula_guard: bool,
    /// `schema.table` → widths and hidden columns. Console results use a
    /// `result:<uid>` key that is never written to disk.
    pub tables: BTreeMap<String, ColPrefs>,
}

impl Default for GridPrefs {
    fn default() -> Self {
        Self {
            compact: false,
            freeze_first: false,
            formula_guard: true,
            tables: BTreeMap::new(),
        }
    }
}

impl GridPrefs {
    /// The part worth saving: table entries only.
    pub fn persistent(&self) -> Self {
        Self {
            compact: self.compact,
            freeze_first: self.freeze_first,
            formula_guard: self.formula_guard,
            tables: self
                .tables
                .iter()
                .filter(|(k, v)| !k.starts_with("result:") && **v != ColPrefs::default())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    }
}

#[derive(Serialize, Deserialize, PartialEq, Clone, Default, Debug)]
#[serde(default)]
pub struct ColPrefs {
    pub widths: BTreeMap<String, f32>,
    pub hidden: BTreeSet<String>,
    /// X1: pinned columns, in the order they were pinned; they show first
    /// and stay put while the grid scrolls sideways.
    pub pinned: Vec<String>,
}

/// X15 (A2): minutes a console or explorer connection may sit unused
/// before it is closed (it opens again on the next request).
pub const DEFAULT_IDLE_CLOSE_MIN: u32 = 30;

/// Settings → Data sources → Connections (X15 A2).
#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Copy, Debug)]
#[serde(default)]
pub struct ConnectionSettings {
    /// Close a console / explorer connection unused this many minutes
    /// (0 = never). Never one with an open transaction or result.
    pub idle_close_min: u32,
}

impl Default for ConnectionSettings {
    fn default() -> Self {
        Self {
            idle_close_min: DEFAULT_IDLE_CLOSE_MIN,
        }
    }
}

impl ConnectionSettings {
    /// The idle-close time (`None` = never), as the driver takes it.
    pub fn idle_close(&self) -> Option<std::time::Duration> {
        (self.idle_close_min > 0)
            .then(|| std::time::Duration::from_secs(u64::from(self.idle_close_min) * 60))
    }
}

/// Settings → SSH (review #23).
#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Copy, Debug)]
#[serde(default)]
pub struct SshSettings {
    /// System ssh tunnels may ride on a ControlMaster the user already runs
    /// (DBreak never starts one, and cancels its forward on disconnect);
    /// `false` adds `-o ControlPath=none`: every tunnel has its own login.
    pub use_control_master: bool,
}

impl Default for SshSettings {
    fn default() -> Self {
        Self {
            use_control_master: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formula_guard_is_on_unless_the_file_turns_it_off() {
        let s: Settings = serde_json::from_str(r#"{"theme":"dark","side":null}"#).unwrap();
        assert!(s.grid.formula_guard);
        let s: Settings =
            serde_json::from_str(r#"{"theme":"dark","side":null,"grid":{"compact":true}}"#)
                .unwrap();
        assert!(s.grid.formula_guard);
        let s: Settings =
            serde_json::from_str(r#"{"theme":"dark","side":null,"grid":{"formula_guard":false}}"#)
                .unwrap();
        assert!(!s.grid.formula_guard);
        assert!(!s.grid.persistent().formula_guard);
    }

    #[test]
    fn results_placement_defaults_to_bottom_and_reads_old_settings() {
        let s: Settings = serde_json::from_str(r#"{"theme":"dark","side":null}"#).unwrap();
        assert_eq!(s.results_placement, ResultsPlacement::Bottom);
        let s: Settings =
            serde_json::from_str(r#"{"theme":"dark","side":null,"results_placement":"inline"}"#)
                .unwrap();
        assert_eq!(s.results_placement, ResultsPlacement::Inline);
    }

    /// Review #23: files from before the SSH page use a running
    /// ControlMaster; the switch round-trips.
    #[test]
    fn ssh_control_master_defaults_on_and_round_trips() {
        let s: Settings = serde_json::from_str(r#"{"theme":"dark","side":null}"#).unwrap();
        assert!(s.ssh.use_control_master);
        let s: Settings = serde_json::from_str(
            r#"{"theme":"dark","side":null,"ssh":{"use_control_master":false}}"#,
        )
        .unwrap();
        assert!(!s.ssh.use_control_master);
        let again: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(!again.ssh.use_control_master);
        let s: Settings = serde_json::from_str(r#"{"theme":"dark","side":null,"ssh":{}}"#).unwrap();
        assert!(s.ssh.use_control_master);
    }

    #[test]
    fn unknown_fields_are_ignored_and_a_bad_file_is_the_default() {
        let s: Settings = serde_json::from_str(
            r#"{"theme":"nord","side":"Queries","appearance":{"density":"compact"},"ai":{}}"#,
        )
        .unwrap();
        assert_eq!(s.theme, "nord");
        assert_eq!(s.side, Some(SideView::Queries));
        let dir = std::env::temp_dir().join(format!("dbreak-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SETTINGS_FILE), "{ not json").unwrap();
        assert_eq!(Settings::load(&dir), Settings::default());
        let mut s = Settings::default();
        s.ssh.use_control_master = false;
        s.code_pane_w = 320.0;
        save(&dir, &s);
        assert_eq!(Settings::load(&dir), s);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(Settings::load(&dir).ssh.use_control_master);
    }

    /// A file from a newer build: values this build cannot read keep their
    /// defaults, everything else (siblings in the same object too) is kept.
    #[test]
    fn values_this_build_cannot_read_fall_back_one_by_one() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"theme":"nord","side":"Queries","results_placement":"floating",
                "code_pane_w":320.0,
                "connections":{"idle_close_min":"soon","later":1},
                "ssh":{"use_control_master":false}}"#,
        )
        .unwrap();
        let s: Settings = lenient(v);
        assert_eq!(s.theme, "nord");
        assert_eq!(s.side, Some(SideView::Queries));
        assert_eq!(s.results_placement, ResultsPlacement::Bottom);
        assert_eq!(s.code_pane_w, 320.0);
        assert_eq!(
            s.connections.idle_close_min,
            ConnectionSettings::default().idle_close_min
        );
        assert!(!s.ssh.use_control_master);
        // Not an object at all: the defaults.
        let s: Settings = lenient(serde_json::json!([1, 2]));
        assert_eq!(s, Settings::default());
    }
}
