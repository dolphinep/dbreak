//! Console state: one editor, its connection, transaction mode, result
//! tabs and the statement chain it is running.

use super::*;

pub(super) struct LogLine {
    /// Empty on the continuation rows of a multi-line entry.
    pub(super) when: String,
    /// One display row (no newline).
    pub(super) text: String,
    pub(super) is_error: bool,
}

/// Output tool window: rows kept (the oldest go first).
pub(super) const LOG_MAX_LINES: usize = 5_000;
/// Output tool window: characters kept of one entry.
pub(super) const LOG_MAX_CHARS: usize = 2_000;

/// Append an Output entry: clipped to [`LOG_MAX_CHARS`] (with "…"), split
/// into one row per line so the panel can lay out only the visible rows,
/// and the log trimmed to [`LOG_MAX_LINES`] rows.
pub(super) fn push_log(log: &mut VecDeque<LogLine>, when: String, text: &str, is_error: bool) {
    let clipped;
    let text = match text.char_indices().nth(LOG_MAX_CHARS) {
        Some((cut, _)) => {
            clipped = format!("{}…", &text[..cut]);
            clipped.as_str()
        }
        None => text,
    };
    let mut when = Some(when);
    for row in text.lines() {
        log.push_back(LogLine {
            when: when.take().unwrap_or_default(),
            text: row.to_owned(),
            is_error,
        });
    }
    if let Some(when) = when {
        // An empty entry still gets its row.
        log.push_back(LogLine {
            when,
            text: String::new(),
            is_error,
        });
    }
    while log.len() > LOG_MAX_LINES {
        log.pop_front();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TxMode {
    Auto,
    Manual,
}

/// One console = one editor + one connection + its result tabs
/// (DataGrip: "one session = one connection").
pub(super) struct Console {
    /// Stable id for the dock tab.
    pub(super) uid: u64,
    /// The result uid last brought to the front in the dock.
    pub(super) shown_uid: Option<u64>,
    /// W1b: the console result in front in the Results tab.
    pub(super) results_uid: Option<u64>,
    pub(super) name: String,
    pub(super) db: DbHandle,
    pub(super) connected: bool,
    /// A Connect was sent and has not been answered yet.
    pub(super) connecting: bool,
    /// Data source id this console's session talks to (V3).
    pub(super) source: String,
    /// File under `queries/` (None in demo runs).
    pub(super) file: Option<String>,
    /// Made only to hold tables opened from the explorer: no dock tab, no
    /// file, closed with its last table. Shown (and given a file) once
    /// something wants this source's console (`console_for_source`).
    pub(super) table_host: bool,
    /// Text as last written to the file; `changed_at` starts the debounce.
    pub(super) saved_text: String,
    pub(super) changed_at: Option<f64>,
    /// Review M4: the file's bytes (hashed) as this window last read or
    /// wrote them; other bytes there now = another program changed it.
    pub(super) on_disk: Option<u64>,
    /// Review H15: why this console's file must not be written (it could
    /// not be read, nor kept aside).
    pub(super) no_write: Option<String>,
    /// The last automatic save failed (said once, not every second).
    pub(super) save_failed: bool,
    /// Statements the prod guard refused, waiting for "allow writes".
    pub(super) guard_block: Option<GuardBlock>,
    pub(super) editor: String,
    pub(super) cursor: Option<Range<usize>>,
    pub(super) completion: Option<crate::ui::suggest_popup::State>,
    /// Snippet / completion placeholders still ahead (Tab jumps), the group
    /// being edited, and the text length when it was entered.
    pub(super) stops: Vec<Vec<Range<usize>>>,
    pub(super) stop_active: Vec<Range<usize>>,
    pub(super) stop_len: usize,
    /// Editor text / caret of the previous frame, to notice typing.
    pub(super) editor_prev: (usize, usize),
    /// W1a: the statement Cmd+Enter would run (byte range), cached by
    /// (text hash, caret / selection) so `split` runs only when they change.
    pub(super) run_hint: RunHint,
    /// W1a: DML sent in the open manual transaction (Commit asks first).
    pub(super) tx_writes: Vec<String>,
    /// W2c: select this byte range and scroll it into view (Find in files).
    pub(super) goto: Option<Range<usize>>,
    /// W4a: extra carets (the widget's own caret is the primary one).
    pub(super) carets: Vec<crate::editing::Sel>,
    /// W4a: selections before each ⌥↑, for ⌥↓.
    pub(super) expand_stack: Vec<crate::editing::Sel>,
    /// X6: parse-check findings (advisory).
    pub(super) parse: parse_check::ParseState,
    /// X6: the plan pinned for "Compare plans" (tab title, plan).
    pub(super) pinned_plan: Option<(String, plan::Plan)>,
    /// W4a: the editor's rect last frame (⌘-click adds a caret there).
    pub(super) editor_rect: Option<egui::Rect>,
    /// W4a: where the caret was last drawn (popups anchor there).
    pub(super) caret_rect: Option<egui::Rect>,
    pub(super) in_tx: bool,
    pub(super) tabs: Vec<ResultTab>,
    pub(super) active_tab: usize,
    /// request id -> tab index
    pub(super) pending: HashMap<u64, usize>,
    /// `select count(*)` requests -> tab index (fills an "N+" total).
    pub(super) counts: HashMap<u64, usize>,
    /// W4b: one-off requests that feed no result tab (counts, statistics).
    pub(super) aux: HashMap<u64, navigate::Aux>,
    /// Statements waiting their turn: one runs at a time so an error can
    /// stop the chain (DataGrip asks Stop / Retry / Ignore inline).
    pub(super) queue: VecDeque<sql::Statement>,
    pub(super) chain_id: Option<u64>,
    pub(super) chain_current: Option<sql::Statement>,
    pub(super) chain_error: Option<String>,
    pub(super) ignore_errors: bool,
    /// egui state of the editor's scroll area and the Results strip
    /// (dropped when the console closes).
    pub(super) egui: egui_gc::Ids,
}

impl Console {
    pub(super) fn new(uid: u64, name: String, ctx: egui::Context, text: String) -> Self {
        Self {
            uid,
            shown_uid: None,
            results_uid: None,
            name,
            db: DbHandle::spawn(move || ctx.request_repaint()),
            connected: false,
            connecting: false,
            source: String::new(),
            file: None,
            table_host: false,
            saved_text: text.clone(),
            changed_at: None,
            on_disk: None,
            no_write: None,
            save_failed: false,
            guard_block: None,
            editor: text,
            cursor: None,
            completion: None,
            stops: Vec::new(),
            stop_active: Vec::new(),
            stop_len: 0,
            editor_prev: (0, 0),
            run_hint: RunHint::default(),
            tx_writes: Vec::new(),
            goto: None,
            carets: Vec::new(),
            expand_stack: Vec::new(),
            parse: parse_check::ParseState::default(),
            pinned_plan: None,
            editor_rect: None,
            caret_rect: None,
            in_tx: false,
            tabs: Vec::new(),
            active_tab: 0,
            pending: HashMap::new(),
            counts: HashMap::new(),
            aux: HashMap::new(),
            queue: VecDeque::new(),
            chain_id: None,
            chain_current: None,
            chain_error: None,
            ignore_errors: false,
            egui: egui_gc::Ids::default(),
        }
    }
}

/// What the prod guard refused in a console.
pub(super) struct GuardBlock {
    pub(super) statements: Vec<sql::Statement>,
    pub(super) message: String,
    /// S5a (#71): the confirmation level the refused run asked for; the
    /// rerun after "Allow writes" keeps it (an explorer Truncate / Drop
    /// still always asks).
    pub(super) check: Check,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_log_is_capped_and_lines_are_clipped() {
        let mut log = VecDeque::new();
        for i in 0..6_000 {
            push_log(&mut log, "12:00:00".into(), &format!("line {i}"), false);
        }
        assert_eq!(log.len(), LOG_MAX_LINES);
        assert_eq!(log.front().unwrap().text, "line 1000");
        assert_eq!(log.back().unwrap().text, "line 5999");

        let mut log = VecDeque::new();
        push_log(&mut log, "t".into(), &"é".repeat(10_000), true);
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].text.chars().count(), LOG_MAX_CHARS + 1);
        assert!(log[0].text.ends_with('…'));

        // A multi-line entry is one row per line; only the first has a time.
        let mut log = VecDeque::new();
        push_log(&mut log, "t".into(), "a\nb\nc", true);
        push_log(&mut log, "u".into(), "", false);
        let rows: Vec<_> = log
            .iter()
            .map(|l| (l.when.as_str(), l.text.as_str()))
            .collect();
        assert_eq!(rows, [("t", "a"), ("", "b"), ("", "c"), ("u", "")]);
    }
}
