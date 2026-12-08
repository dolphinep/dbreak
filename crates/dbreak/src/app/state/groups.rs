//! S21: clusters of `DBreakApp` fields that always travel together, as
//! sub-structs (no behaviour of their own; the app's methods reach into
//! them as before).

use super::*;

/// W2a built-in terminals (the tool window's `Terminal` tab).
#[derive(Default)]
pub(super) struct TermState {
    pub(super) tabs: Vec<termview::TermTab>,
    pub(super) active: usize,
    pub(super) uid: u64,
    /// Give the active terminal keyboard focus on the next frame.
    pub(super) focus_req: bool,
    /// Last grid size (rows, cols), for new terminals.
    pub(super) last_size: Option<(u16, u16)>,
}

/// X1 / X6: value caches behind the completion popups.
#[derive(Default)]
pub(super) struct ValueCache {
    /// Completion labels chosen recently, most recent first (ranking bonus).
    pub(super) recent: Vec<String>,
    /// X1: common values per (source, schema, table, column) for value
    /// suggestions, the ones being fetched, and a counter bumped on arrival.
    pub(super) cache: HashMap<(String, String, String, String), Vec<String>>,
    /// X6: Load distinct values results by source id + query: (time, rows).
    pub(super) distinct: HashMap<String, DistinctEntry>,
    pub(super) pending: HashSet<(String, String, String, String)>,
    pub(super) generation: u64,
    /// `generation` the open popups were built with.
    pub(super) generation_seen: u64,
}

/// Statement history, favorites and the ⌘E popup.
#[derive(Default)]
pub(super) struct History {
    pub(super) entries: Vec<HistoryEntry>,
    /// X7: `history.jsonl` is append-only while running; an ok / error mark
    /// set in place or entries trimmed past the limit compact it at exit.
    pub(super) compact: bool,
    pub(super) show: bool,
    /// W4a: history panel search + filters.
    pub(super) panel: history::HistoryState,
    /// W4a: pinned statements (`<ws>/favorites.toml`).
    pub(super) favorites: Vec<history::Favorite>,
    /// W4a: request id → history seq, waiting for ok / error.
    pub(super) pending: HashMap<u64, u64>,
    /// W4a: ⌘E recent statements popup.
    pub(super) recent: Option<history::RecentPopup>,
}

/// V4 ERD tabs.
#[derive(Default)]
pub(super) struct ErdState {
    pub(super) views: Vec<erd::ErdView>,
    /// Bring this ERD tab to the front once.
    pub(super) focus: Option<u64>,
    pub(super) png: Option<erd::PngJob>,
}

/// Windows and popups open in front of the dock (at most one of each).
#[derive(Default)]
pub(super) struct Dialogs {
    /// W1a: the About window is open.
    pub(super) about_open: bool,
    /// X6b: the password prompt of a source that asks on connect.
    pub(super) pw_prompt: Option<sources::PwPrompt>,
    /// W1a: the confirmation dialog in front of a risky write.
    pub(super) confirm: Option<Confirm>,
    /// X9: the commit preview in front of a grid Submit.
    pub(super) commit_preview: Option<CommitPreview>,
    /// W1a: the Export window.
    pub(super) export_dlg: Option<export_dialog::ExportDialog>,
    pub(super) source_editor: Option<SourceEditor>,
    /// W2b: the Rename… window of the explorer.
    pub(super) rename_dlg: Option<menus::RenameDlg>,
    /// W2c: the Import from CSV window.
    pub(super) import_dlg: Option<import_dialog::ImportDialog>,
    /// X8: the Import connections window (DataGrip / DBeaver / TablePlus).
    pub(super) conn_import: Option<security::ConnImport>,
    /// W2b: the Properties window (data source id).
    pub(super) props_source: Option<String>,
    /// W3b: the schema compare window.
    pub(super) compare_dlg: Option<compare::CompareDlg>,
    /// X6: the Generate data window.
    pub(super) gen_win: Option<Box<datagen_win::GenWin>>,
    /// X5: `Import migrations…` (ERD Design mode).
    pub(super) migrations_dlg: Option<migrations::MigrationsDlg>,
    /// X5: `Export migration…`.
    pub(super) export_mig_dlg: Option<migrations::ExportMigDlg>,
    pub(super) describe_win: Option<describe::DescribeWin>,
    /// W4b: the Related rows popover.
    pub(super) related: Option<navigate::RelatedPopup>,
}
