//! Console state: one editor, its connection, transaction mode, result
//! tabs and the statement chain it is running.

use super::*;

pub(super) struct LogLine {
    pub(super) when: String,
    pub(super) text: String,
    pub(super) is_error: bool,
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
    /// Text as last written to the file; `changed_at` starts the debounce.
    pub(super) saved_text: String,
    pub(super) changed_at: Option<f64>,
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
            saved_text: text.clone(),
            changed_at: None,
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
        }
    }
}

/// What the prod guard refused in a console.
pub(super) struct GuardBlock {
    pub(super) statements: Vec<sql::Statement>,
    pub(super) message: String,
}
