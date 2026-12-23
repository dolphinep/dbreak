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
    /// X15 (B3): the active terminal grid's widget id, last drawn (it has
    /// the keyboard focus while you type in the shell).
    pub(super) grid_id: Option<egui::Id>,
}

/// A column whose common values are cached: (source id, schema, table,
/// column).
pub(super) type ValueKey = (String, String, String, String);

/// Columns whose common values are kept at most (the first fetched go
/// first; a column dropped is fetched again when needed).
pub(super) const MAX_TOP_VALUES: usize = 500;

/// X1 / X6: value caches behind the completion popups.
#[derive(Default)]
pub(super) struct ValueCache {
    /// Completion labels chosen recently, most recent first (ranking bonus).
    pub(super) recent: Vec<String>,
    /// X1: common values per (source, schema, table, column) for value
    /// suggestions, the ones being fetched, and a counter bumped on arrival.
    /// Write through [`Self::insert_top`].
    pub(super) cache: HashMap<ValueKey, Vec<String>>,
    /// `cache` keys in the order they were fetched (eviction).
    cache_order: VecDeque<ValueKey>,
    /// X6: Load distinct values results by source id + query: (time, rows).
    /// Write through [`Self::insert_distinct`].
    pub(super) distinct: HashMap<String, DistinctEntry>,
    pub(super) pending: HashSet<ValueKey>,
    pub(super) generation: u64,
    /// `generation` the open popups were built with.
    pub(super) generation_seen: u64,
}

impl ValueCache {
    /// The common values of `key` arrived (an empty list on failure). A
    /// reply nobody is waiting for any more (its source disconnected or
    /// went: [`Self::forget_source`]) is dropped, else it would re-cache the
    /// column of a forgotten source and keep it from being fetched again.
    pub(super) fn insert_top(&mut self, key: ValueKey, values: Vec<String>) {
        if !self.pending.remove(&key) {
            return;
        }
        if self.cache.insert(key.clone(), values).is_none() {
            self.cache_order.push_back(key);
        }
        while self.cache.len() > MAX_TOP_VALUES {
            let Some(old) = self.cache_order.pop_front() else {
                break;
            };
            self.cache.remove(&old);
        }
        self.generation += 1;
    }

    /// A Load distinct values answer; expired entries go at the same time
    /// (they are never shown again).
    pub(super) fn insert_distinct(&mut self, key: String, entry: DistinctEntry) {
        self.distinct
            .retain(|_, (at, _)| at.elapsed().as_secs_f64() < DISTINCT_TTL);
        self.distinct.insert(key, entry);
    }

    /// Drop what is cached for source `id` (it disconnected or went),
    /// and its queries in flight (their late replies are dropped).
    pub(super) fn forget_source(&mut self, id: &str) {
        self.cache.retain(|k, _| k.0 != id);
        self.cache_order.retain(|k| k.0 != id);
        self.pending.retain(|k| k.0 != id);
        let prefix = format!("{id}\u{1f}");
        self.distinct.retain(|k, _| !k.starts_with(&prefix));
    }

    /// A console closed with these side queries unanswered: their columns
    /// are no longer being fetched (else they never would be again).
    pub(super) fn forget_pending<'a>(
        &mut self,
        asked: impl IntoIterator<Item = &'a navigate::Aux>,
    ) {
        for a in asked {
            if let navigate::Aux::TopValues { key } = a {
                self.pending.remove(key);
            }
        }
    }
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
    /// X16: About's "with the last log lines" box for Copy diagnostics.
    pub(super) about_with_log: bool,
    /// The Software update window (About → Check for updates…).
    pub(super) update: update_ui::UpdateUi,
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
    /// X15: the status bar's connections popup.
    pub(super) connections: Option<connections::ConnPopup>,
    /// X15 (C1): the databases popup of a server source.
    pub(super) db_picker: Option<sources::DbPicker>,
    /// X18: the New folder… / Rename folder… window of the explorer.
    pub(super) folder_dlg: Option<sources::FolderDlg>,
    /// X18: the "Show in the explorer" popup (Choose what to show…).
    pub(super) show_picker: Option<sources::ShowPicker>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn key(source: &str, col: usize) -> ValueKey {
        (
            source.into(),
            "shop".into(),
            "orders".into(),
            format!("c{col}"),
        )
    }

    #[test]
    fn common_values_are_capped_and_dropped_per_source() {
        let mut v = ValueCache::default();
        for i in 0..MAX_TOP_VALUES + 10 {
            v.pending.insert(key("a", i));
            v.insert_top(key("a", i), vec!["x".into()]);
        }
        assert!(v.pending.is_empty());
        assert_eq!(v.cache.len(), MAX_TOP_VALUES);
        assert_eq!(v.cache_order.len(), MAX_TOP_VALUES);
        assert!(
            !v.cache.contains_key(&key("a", 9)),
            "first fetched go first"
        );
        assert!(v.cache.contains_key(&key("a", 10)));
        assert_eq!(v.generation, (MAX_TOP_VALUES + 10) as u64);
        // Fetched again: no second slot in the order.
        v.pending.insert(key("a", 10));
        v.insert_top(key("a", 10), Vec::new());
        assert_eq!(v.cache_order.len(), MAX_TOP_VALUES);

        v.pending.insert(key("b", 0));
        v.insert_top(key("b", 0), vec!["y".into()]);
        v.distinct
            .insert("a\u{1f}select 1".into(), (Instant::now(), Vec::new()));
        v.distinct
            .insert("ab\u{1f}select 1".into(), (Instant::now(), Vec::new()));
        v.forget_source("a");
        assert_eq!(v.cache.len(), 1);
        assert_eq!(v.cache_order.len(), 1);
        assert_eq!(
            v.distinct.keys().collect::<Vec<_>>(),
            ["ab\u{1f}select 1"],
            "another source whose id starts the same stays"
        );
    }

    /// A source disconnects while its common-values query runs: the late
    /// reply (rows or the disconnect error) is not cached, so after a
    /// reconnect the column is fetched again.
    #[test]
    fn late_values_of_a_forgotten_source_are_dropped() {
        let mut v = ValueCache::default();
        v.pending.insert(key("a", 1));
        v.pending.insert(key("b", 1));
        v.forget_source("a");
        assert!(!v.pending.contains(&key("a", 1)));
        assert!(v.pending.contains(&key("b", 1)), "other sources stay");
        let generation = v.generation;
        v.insert_top(key("a", 1), vec!["late".into()]);
        assert!(!v.cache.contains_key(&key("a", 1)));
        assert!(v.cache_order.is_empty());
        assert_eq!(v.generation, generation, "no popup rebuild");
        v.insert_top(key("b", 1), vec!["ok".into()]);
        assert!(v.cache.contains_key(&key("b", 1)));
    }

    #[test]
    fn expired_distinct_lists_go_on_insert() {
        let mut v = ValueCache::default();
        let old = Instant::now() - Duration::from_secs_f64(DISTINCT_TTL + 1.0);
        v.distinct.insert("s\u{1f}old".into(), (old, Vec::new()));
        v.distinct
            .insert("s\u{1f}fresh".into(), (Instant::now(), Vec::new()));
        v.insert_distinct("s\u{1f}new".into(), (Instant::now(), Vec::new()));
        let mut keys: Vec<&String> = v.distinct.keys().collect();
        keys.sort();
        assert_eq!(keys, ["s\u{1f}fresh", "s\u{1f}new"]);
    }

    #[test]
    fn unanswered_value_queries_are_freed() {
        let mut v = ValueCache::default();
        v.pending.insert(key("a", 1));
        v.pending.insert(key("a", 2));
        let asked = [
            navigate::Aux::TopValues { key: key("a", 1) },
            navigate::Aux::ExportEstimate { uid: 3 },
        ];
        v.forget_pending(asked.iter());
        assert_eq!(v.pending.len(), 1);
        assert!(v.pending.contains(&key("a", 2)));
    }
}
