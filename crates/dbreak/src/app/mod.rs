//! The window: an IDE shell (see `shell.rs`) around the screens drawn here —
//! schema explorer, SQL consoles, result grids, history and output.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;

use egui::{Color32, CornerRadius, Key, Margin, Modifiers, RichText, Sense, TextStyle};
use egui_dock::DockState;
use egui_extras::{Column as TCol, TableBuilder};

use crate::driver::{
    self as db, ColumnInfo, ConnectionInfo, DbHandle, Dml, Page, Request, Response, RunMode,
    TableInfo, TypeKind,
};
use crate::secrets::Secrets;
use crate::sql;
use crate::workspace::{self as wsp, DataSource, Group};
use crate::{complete, ddl, export, plan, view};
use dbreak_core::text::with_commas;

use crate::logging::LogErr;
use crate::ui::highlight::highlight;
use crate::ui::tokens::{FS_SMALL, S1, S2, S3};
use crate::ui::widgets as w;
use crate::ui::{CommandPalette, Palette, PaletteItem, ToastKind, Toasts, icon, pal};

// Windows and panels live under views/; `#[path]` keeps them direct children
// of `app` (they reach its state through `super::*`).
#[path = "views/about.rs"]
mod about;
#[path = "views/appearance.rs"]
mod appearance;
#[path = "views/assistant.rs"]
mod assistant;
#[path = "views/cell_editors.rs"]
mod cell_editors;
#[path = "views/chart.rs"]
mod chart;
#[path = "views/cli_provider.rs"]
mod cli_provider;
#[path = "views/commit_preview.rs"]
mod commit_preview;
#[path = "views/compare.rs"]
mod compare;
#[path = "views/confirm.rs"]
mod confirm;
#[path = "views/connections.rs"]
mod connections;
#[path = "views/datafiles.rs"]
mod datafiles;
#[path = "views/datagen_win.rs"]
mod datagen_win;
#[path = "views/describe.rs"]
mod describe;
#[path = "views/design.rs"]
mod design;
#[path = "views/design_code.rs"]
mod design_code;
#[path = "views/editor.rs"]
mod editor;
mod egui_gc;
#[path = "views/erd.rs"]
mod erd;
#[path = "views/export_dialog.rs"]
mod export_dialog;
#[path = "views/files.rs"]
mod files;
#[path = "views/find_panel.rs"]
mod find_panel;
#[path = "views/grid.rs"]
mod grid;
#[path = "views/history.rs"]
mod history;
#[path = "views/import_dialog.rs"]
mod import_dialog;
#[path = "views/index_advice.rs"]
mod index_advice;
#[path = "views/inline_ai.rs"]
mod inline_ai;
#[path = "views/keymap_page.rs"]
mod keymap_page;
#[path = "views/leave.rs"]
mod leave;
mod mcp;
#[path = "views/mcp_clients_ui.rs"]
mod mcp_clients_ui;
#[path = "views/mcp_grants_ui.rs"]
mod mcp_grants_ui;
#[path = "views/mcp_panel.rs"]
mod mcp_panel;
mod menus;
#[path = "views/migrations.rs"]
mod migrations;
#[path = "views/navigate.rs"]
mod navigate;
mod parse_check;
#[path = "views/plan_graph.rs"]
mod plan_graph;
#[path = "views/proposals.rs"]
mod proposals;
#[path = "views/security.rs"]
mod security;
#[path = "views/settings_page.rs"]
mod settings_page;
mod shell;
#[path = "views/sources/mod.rs"]
mod sources;
#[path = "views/structure.rs"]
mod structure;
#[path = "views/table.rs"]
mod table;
#[path = "views/tabs.rs"]
mod tabs;
#[path = "views/terminal.rs"]
mod terminal;
#[path = "views/termview.rs"]
mod termview;
#[path = "views/titlebar.rs"]
mod titlebar;
#[path = "views/toolwin.rs"]
mod toolwin;
#[path = "views/update_ui.rs"]
mod update_ui;
#[path = "views/welcome.rs"]
mod welcome;
#[path = "views/workspaces.rs"]
mod workspaces;
pub(crate) use workspaces::window_title;

/// The text of a new workspace's first console (the demo café's table).
/// X16: "Try the sample shop" replaces it while nobody has edited it.
const STARTER_TEXT: &str = "select * from menu\n";
// Console and result-tab state, the commands that change it, worker
// responses and the two big views (X7: split out of this file).
mod action;
pub mod bench;
pub(crate) mod build_info;
mod commands;
#[path = "state/console.rs"]
mod console_state;
#[path = "views/console.rs"]
mod console_ui;
#[cfg(feature = "demo")]
mod demo;
mod diagnostics;
#[path = "state/edits.rs"]
mod edits;
#[path = "state/groups.rs"]
mod groups;
mod mac_menu;
mod responses;
#[path = "state/results.rs"]
mod results_state;
#[path = "views/results/mod.rs"]
mod results_ui;
#[cfg(feature = "demo")]
#[path = "demo/screenshot.rs"]
mod screenshot;
pub(crate) mod update;
use action::{ChainAction, ConsoleAction};
use assistant::{Ask, Assistant};
use commit_preview::CommitPreview;
use confirm::{Check, Confirm};
use console_state::*;
use edits::*;
use grid::{KeyMark, grid, plan_view};
use groups::*;
use results_state::*;
use shell::{ResultsPlacement, Settings, SideView, Tab};
use sources::{SourceEditor, SourceState};
use table::Nav;
pub use titlebar::{TitleBar, resolve as titlebar_mode, viewport as titlebar_viewport};

const NULL_TEXT: &str = "<null>";
const DEFAULT_TEXT: &str = "<default>";

use dbreak_config::history::{self as history_file, HistoryEntry};

/// Where a demo / screenshot run is (`DBREAK_DEMO`). Every mode starts at
/// [`DemoStep::Start`] and the screenshot is taken at [`DemoStep::Ready`];
/// the steps in between belong to the mode (a numbered step per wait, plus
/// a few counted frames for panels to settle).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum DemoStep {
    #[default]
    Start,
    /// A mode's own intermediate step (never 0 or 3, which are the named
    /// ones, for the screenshot table's sake).
    Step(u8),
    Ready,
}

impl DemoStep {
    /// The following numbered step: frame counters walk `Step(7)` →
    /// `Step(8)` … and the mode turns the last one into `Ready`.
    #[cfg_attr(
        all(not(feature = "demo"), not(test)),
        expect(dead_code, reason = "used by the demo modes (and their tests) only")
    )]
    fn next(self) -> Self {
        match self {
            Self::Start => Self::Step(1),
            Self::Step(2) => Self::Ready,
            Self::Step(n) => Self::Step(n.saturating_add(1)),
            Self::Ready => Self::Step(4),
        }
    }
}

pub struct DBreakApp {
    explorer_filter: String,
    /// X13: the explorer's open nodes and selection.
    tree: sources::ExplorerTree,

    consoles: Vec<Console>,
    active: usize,
    next_console: usize,
    page_size: usize,
    tx_mode: TxMode,
    next_id: u64,

    /// W4a: keymap page.
    keymap_page: keymap_page::KeymapPage,
    /// W4a: keyword case used by Format (settings.json).
    keyword_case: crate::format::KeywordCase,
    /// X4: DBML code pane width (remembered in settings).
    code_pane_w: f32,
    /// X9 (2): the first frame has been built (startup timing).
    drew_once: bool,
    /// X9 (2): Settings → Editor → close an unread open result after (min).
    cursor_idle_min: u32,
    /// X15 (A2): Settings → Data sources → close idle connections.
    connections: dbreak_config::settings::ConnectionSettings,
    /// Review #23: Settings → SSH.
    ssh_settings: shell::SshSettings,
    /// W4a: ⇧F6 rename popup.
    rename: Option<editor::RenameState>,
    /// Statements waiting for `:name` values, and the remembered values.
    param_prompt: Option<console_ui::ParamPrompt>,
    param_values: BTreeMap<String, String>,
    /// Show each statement's result under the editor (notebook-like) as well.
    results_in_editor: bool,
    /// W1b: console results in the bottom tool window or inside the console tab.
    results_placement: ResultsPlacement,
    /// W2b: the `native_title_bar` setting (applies on the next start).
    native_title_bar: bool,
    /// W2b: the title bar this run was started with.
    titlebar: TitleBar,
    /// W1b: one-shot dock requests: bring a table tab / a tool tab to the
    /// front, collapse (`Some(true)`), expand or toggle (`None`) the tool window.
    focus_table: Option<u64>,
    focus_tool: Option<Tab>,
    /// Placement the editor / tool window split was last sized for.
    placement_applied: ResultsPlacement,
    tool_collapse: Option<Option<bool>>,
    /// Output tool window rows, capped (`push_log`).
    log: VecDeque<LogLine>,
    show_log: bool,
    autorun: bool,
    /// DBREAK_SCREENSHOT=<path.png>: save a frame once results are in, then quit.
    screenshot_path: Option<String>,
    #[cfg_attr(
        not(feature = "demo"),
        expect(dead_code, reason = "read by the demo modes only")
    )]
    screenshot_requested: bool,
    /// DBREAK_DEMO=stage|submit: stage a few edits on the first editable
    /// result (and submit them) — used for screenshots and smoke tests.
    demo: Option<String>,
    demo_state: DemoStep,
    demo_force_complete: bool,
    /// X6: parse-check results from the background passes.
    parse_chan: parse_check::ParseChan,
    /// Review M26: the last console linted for the Problems tab (key,
    /// findings).
    lint_cache: std::cell::RefCell<Option<(u64, std::rc::Rc<Vec<toolwin::Problem>>)>>,
    /// W2b: when the current demo step started (seconds, egui time).
    #[cfg_attr(
        not(feature = "demo"),
        expect(dead_code, reason = "read by the demo modes only")
    )]
    demo_t0: f64,
    /// X15: input events a demo injects into the next frame (a real
    /// right-click on a tab for the "tab-menu" shot).
    #[cfg_attr(
        not(feature = "demo"),
        expect(dead_code, reason = "read by the demo modes only")
    )]
    demo_input: Vec<egui::Event>,

    // ---- V1 shell
    /// X2: active theme, user themes, appearance, theme editor.
    themes: appearance::Themes,
    /// Taken out while the dock is drawn (the tab viewer borrows the app).
    dock: Option<DockState<Tab>>,
    side: Option<SideView>,
    toasts: Toasts,
    palette: CommandPalette,
    logo: Option<egui::TextureHandle>,
    /// Last folder chosen in a save dialog (settings.json; "" = Downloads).
    export_dir: String,
    /// Save layout / settings to ~/.config/dbreak (off in demo runs).
    persist: bool,
    layout_saved: String,
    layout_checked_at: f64,
    settings_saved: Settings,
    /// Whether the console pane was last sized for results-in-editor.
    notebook_applied: bool,

    // ---- V2 data table
    /// Density, freeze and per-table column widths / hidden columns.
    grid_prefs: shell::GridPrefs,
    /// The result tab that last got a click: grid shortcuts go there.
    focus_result: Option<u64>,
    /// The Record dock tab (selected row, vertical).
    show_record: bool,

    // ---- V3 workspace
    ctx: egui::Context,
    ws_name: String,
    /// `~/.config/dbreak/workspaces/<name>` (None in demo runs).
    ws_dir: Option<std::path::PathBuf>,
    /// X15 (C2): `~/.config/dbreak`, where the workspaces are listed and
    /// renamed (None in demo / test runs: only this workspace is listed).
    ws_root: Option<std::path::PathBuf>,
    /// X15 review R12: this process's pid in the workspace folder's
    /// `.lock` (no rename while another window holds it); gone at exit.
    ws_lock: Option<wsp::WorkspaceLock>,
    /// X15 (C2): the Rename workspace window.
    rename_ws: Option<workspaces::RenameWs>,
    ws_saved: String,
    /// Review M4: `workspace.toml` as this window last read or wrote it.
    ws_base: wsp::WorkspaceFile,
    /// Review H15: `workspace.toml` could not be read nor kept: never
    /// written in this run.
    ws_blocked: bool,
    /// The last save of `workspace.toml` failed (said once).
    ws_save_failed: bool,
    /// Review H16: the user confirmed closing the window with work in it.
    leave_ok: bool,
    sources: Vec<SourceState>,
    /// X18: the explorer's folders of saved sources, in order (empty ones
    /// too; `folders` in workspace.toml).
    folders: Vec<String>,
    /// Source new consoles bind to (the last one picked).
    active_source: String,
    secrets: Secrets,
    /// (source index, console uid to re-run in) waiting for "allow writes".
    guard_confirm: Option<(String, Option<u64>)>,
    /// X8: benchmark switches (`DBREAK_EXIT_AFTER_FIRST_FRAME`, …).
    bench: bench::Bench,
    /// W2c: Find in files (the tool window's `Find` tab).
    find: find_panel::FindPanel,
    show_find: bool,
    /// X2: the Settings tab in the editor area.
    show_settings: bool,
    /// X2: the first-run Welcome tab.
    show_welcome: bool,
    /// X2: the ⌘? cheat sheet.
    cheat_sheet: bool,
    settings_page: settings_page::SettingsPage,
    /// X2: a dock tab to bring to the front on the next `sync_dock`.
    focus_tab: Option<Tab>,
    /// X2: slim (run controls in the console toolbar) or classic top bar.
    top_bar: appearance::TopBar,
    /// W2b: refresh this source's explorer once that console is idle.
    reload_after: Option<(u64, String)>,
    snippets: Vec<crate::snippets::Snippet>,
    query_files: Vec<String>,
    query_scan_at: f64,
    /// Queries panel: (file, new name) being renamed.
    renaming: Option<(String, String)>,
    new_workspace: Option<String>,
    /// Bring this console's dock tab to the front once.
    focus_console: Option<u64>,

    // ---- V4 ERD

    // ---- W3b schema compare
    compares: Vec<compare::CompareView>,
    /// Bring this Compare tab to the front once.
    focus_compare: Option<u64>,
    /// Demo `compare`: the session that makes / drops the scratch schema.
    #[cfg_attr(
        not(feature = "demo"),
        expect(dead_code, reason = "read by the demo modes only")
    )]
    demo_db: Option<(usize, DbHandle)>,

    // ---- V6 terminal
    /// The terminal popup is open, at this y (the activity-bar button's top).
    terminal_menu: Option<f32>,
    terminal_button_hovered: bool,
    /// Preferred terminal app ("" = the platform default).
    terminal_app: String,

    // ---- W2a built-in terminal (tool window `Terminal` tab)
    /// One-shot: the editor area's share of the height (terminal demos).
    tool_top_fraction: Option<f32>,

    // ---- V6 assistant
    assistant: Assistant,
    show_assistant: bool,
    /// Bring the Assistant tab to the front once.
    focus_assistant: bool,
    ai: crate::ai::AiSettings,
    /// X9 (4): AI proposals (MCP `propose_change`), shared with the MCP
    /// server; only a click here applies one.
    proposals: std::sync::Arc<crate::mcp::proposals::ProposalStore>,
    proposals_ui: proposals::ProposalsUi,
    /// X9 (4): the inline ⌘I edit in the console, when open.
    inline: Option<inline_ai::InlineAi>,
    /// X9 (4): index advice for a plan tab, when asked.
    index_advice: Option<index_advice::IndexAdvice>,
    /// X9 (4): the workspace's semantic layer (`semantics.toml`).
    semantics: crate::semantics::SemanticsFile,
    /// Why `semantics.toml` could not be read (it is then never written).
    semantics_error: Option<String>,

    // ---- V6 MCP server
    mcp: mcp::McpState,

    // ---- W4b data navigation

    // ---- S21: field groups (`state/groups.rs`)
    /// Statement history, favorites, the ⌘E popup.
    history: History,
    /// Value caches behind the completion popups.
    values: ValueCache,
    /// V4 ERD tabs.
    erd: ErdState,
    /// W2a built-in terminals.
    term: TermState,
    /// Windows and popups in front of the dock.
    dialogs: Dialogs,
    /// X15 (B1): pins, colours, queued tab ops, the Rename / Save as popup.
    tabs: tabs::TabsUi,
}

impl DBreakApp {
    pub fn new(cc: &eframe::CreationContext<'_>, ws_name: String) -> Self {
        bench::phase("window + GL context (eframe)");
        // Demo / screenshot runs never read or write the owner's saved state.
        let unattended =
            crate::env::var_os("SCREENSHOT").is_some() || crate::env::var_os("DEMO").is_some();
        // DBREAK_KEEP_STATE=1: shoot a real workspace (with HOME pointed
        // somewhere harmless); the keychain stays off in unattended runs.
        let persist = !unattended || crate::env::var_os("KEEP_STATE").is_some();
        if persist {
            crate::env::migrate_config_dir();
        }
        Self::new_with(&cc.egui_ctx, ws_name, unattended, persist)
    }

    /// The app on any egui context. `unattended` keeps passwords in memory
    /// (no keychain, no master-password file); without `persist` nothing is
    /// read from or written to the config folder. Tests build it with
    /// `(ctx, "test", true, false)`: all in memory.
    fn new_with(
        egui_ctx: &egui::Context,
        ws_name: String,
        unattended: bool,
        persist: bool,
    ) -> Self {
        let ws_dir = if persist {
            wsp::config_root().map(|root| {
                if ws_name == wsp::DEFAULT_WORKSPACE {
                    wsp::migrate_legacy(&root);
                }
                let dir = wsp::workspace_dir(&root, &ws_name);
                std::fs::create_dir_all(dir.join("queries")).log_warn("create the queries dir");
                dir
            })
        } else {
            None
        };
        Self::new_in(egui_ctx, ws_name, unattended, persist, ws_dir)
    }

    /// The app on workspace folder `ws_dir` (`None`: nothing on disk).
    /// Without `persist` nothing outside that folder is read or written
    /// (no recent list, user themes, snippets, history or keymap); tests
    /// pass a temp folder that way (review R9).
    fn new_in(
        egui_ctx: &egui::Context,
        ws_name: String,
        unattended: bool,
        persist: bool,
        ws_dir: Option<std::path::PathBuf>,
    ) -> Self {
        crate::ui::fonts::install(egui_ctx, Default::default());
        crate::ui::fit::install(egui_ctx);
        bench::phase("fonts");
        // X15 (C2): the config root lists the workspaces; opening one
        // puts it first in the recent list.
        let ws_root = if persist { wsp::config_root() } else { None };
        if let Some(root) = &ws_root {
            wsp::touch_recent(root, &ws_name);
        }
        let settings = match &ws_dir {
            Some(d) => shell::load_settings(d),
            None => Settings::default(),
        };
        // Before any source connects (review #23).
        dbreak_driver::ssh_system::set_use_control_master(settings.base.ssh.use_control_master);
        bench::phase("config dir + settings.json");
        let themes = appearance::Themes::from_settings(&settings, persist && ws_dir.is_some());
        themes.apply(egui_ctx);
        bench::phase("themes");
        let ctx = egui_ctx.clone();
        let demo = if cfg!(feature = "demo") {
            crate::env::var("DEMO")
        } else {
            None
        };
        let settings_terminal = settings.base.terminal.clone();
        let settings_top_bar = settings.top_bar;
        let settings_export_dir = settings.base.export_dir.clone();
        let settings_ai = settings.ai.clone();
        let settings_mcp = settings.mcp.clone();

        // ---- data sources: saved ones, plus an unsaved one from PG* vars.
        let ws_file = ws_dir
            .as_deref()
            .map(files::read_workspace)
            .unwrap_or_default();
        let files::ReadWorkspace {
            file: ws_file,
            error: ws_error,
            blocked: ws_blocked,
        } = ws_file;
        let ws_base = ws_file.clone();
        let mut file_notes: Vec<String> = ws_error.into_iter().collect();
        // X8: demo / screenshot runs keep passwords in memory only. Otherwise
        // the OS keychain, or the master-password file when there is none
        // (DBREAK_NO_KEYCHAIN=1, a keyring error) or Settings → Security
        // asks for it (`security.toml`).
        let mut secrets = if unattended {
            Secrets::new(false)
        } else {
            let root = crate::workspace::config_root();
            let prefs = root
                .as_deref()
                .map(crate::secrets::SecurityPrefs::load)
                .unwrap_or_default();
            let file = root.map(|r| r.join(crate::secrets::SECRETS_FILE));
            let backend = crate::secrets::choose_backend(
                crate::env::var_os("NO_KEYCHAIN").is_none(),
                file.is_some(),
                prefs.force_master_file,
            );
            Secrets::with_backend(backend, file)
        };
        bench::phase("workspace.toml + secrets backend");
        // X18: the folders, with any a source names but the list lacks.
        let ws_folders = {
            let mut o = sources::Order {
                slots: Vec::new(),
                folders: ws_file.folders.clone(),
            };
            o.slots = ws_file
                .sources
                .iter()
                .map(|d| sources::Slot {
                    id: d.id.clone(),
                    folder: d.folder.clone(),
                })
                .collect();
            o.normalize();
            o.folders
        };
        let mut sources: Vec<SourceState> = ws_file
            .sources
            .iter()
            .map(|d| SourceState::new(d.clone(), true, &ctx))
            .collect();
        // Environment sources (review S11: one parser with `dbreak --mcp`):
        // PG* first, then DBREAK_SQLITE and DBREAK_MYSQL, all unsaved, before
        // the saved ones; passwords in memory only. X2 demo `welcome` starts
        // without any source (PG* ignored).
        let mut env = false;
        let mut unsaved = 0;
        for e in wsp::env_sources() {
            let wsp::EnvSource { ds, password } = e;
            if ds.id != "env" {
                if ds.kind != wsp::Kind::Sqlite {
                    secrets.remember(&ds.id, password);
                }
                sources.insert(unsaved, SourceState::new(ds, false, &ctx));
                unsaved += 1;
                continue;
            }
            if matches!(demo.as_deref(), Some("welcome" | "welcome-sample")) {
                continue;
            }
            env = true;
            let database = ds.database.clone();
            secrets.remember("env", password.clone());
            // Demo modes with two sources: the same DB as dev + prod (W1b
            // `erd` draws the prod one, red badge).
            if matches!(
                demo.as_deref(),
                Some("sources" | "readonly" | "readonly-allow" | "erd")
            ) {
                let mut dev = ds.clone();
                dev.name = format!("{database}-dev");
                dev.group = Group::Dev;
                let mut prod = ds;
                prod.id = "env-prod".into();
                prod.name = format!("{database}-prod");
                prod.group = Group::Prod;
                prod.read_only = true;
                secrets.remember("env-prod", password);
                sources.insert(unsaved, SourceState::new(dev, false, &ctx));
                sources.insert(unsaved + 1, SourceState::new(prod, false, &ctx));
                unsaved += 2;
            } else {
                let mut ds = ds;
                if demo.as_deref() == Some("terminal") {
                    ds.name = format!("{database}-prod");
                    ds.group = Group::Prod;
                }
                // X12 demo: the env source as a server source (no database).
                if matches!(demo.as_deref(), Some("server-source" | "databases")) {
                    ds.name = "demo-server".into();
                    ds.database.clear();
                }
                sources.insert(unsaved, SourceState::new(ds, false, &ctx));
                unsaved += 1;
            }
        }
        // X12: consoles bound to a database of a server source get that
        // run-time source back (such sources are never saved themselves).
        for e in &ws_file.consoles {
            if sources.iter().any(|s| s.ds.id == e.source) {
                continue;
            }
            if let Some((pid, db)) = wsp::split_child_id(&e.source)
                && let Some(p) = sources.iter().find(|s| s.ds.id == pid && s.is_server())
            {
                let child = SourceState::child_of(p, db, &ctx);
                sources.push(child);
            }
        }
        let show_welcome = sources.is_empty()
            && matches!(demo.as_deref(), None | Some("welcome" | "welcome-sample"));
        let has = |id: &str| sources.iter().any(|s| s.ds.id == id);
        let active_source = if matches!(demo.as_deref(), Some("readonly" | "readonly-allow")) {
            "env-prod".to_owned()
        } else if demo.as_deref() == Some("sqlite") && has("env-sqlite") {
            "env-sqlite".to_owned()
        } else if demo.as_deref() == Some("mysql") && has("env-mysql") {
            "env-mysql".to_owned()
        } else if has(&ws_file.active_source) && !env {
            ws_file.active_source.clone()
        } else {
            sources.first().map(|s| s.ds.id.clone()).unwrap_or_default()
        };

        // ---- consoles: the workspace's files, or one fresh console.
        let default_text = crate::env::var("EDITOR")
            .map(|s| s + "\n")
            .unwrap_or_else(|| STARTER_TEXT.to_owned());
        let queries = ws_dir.as_ref().map(|d| d.join("queries"));
        let proposals_store = proposals::store_for(ws_dir.as_deref());
        let (semantics, semantics_error) =
            match ws_dir.as_deref().map(crate::semantics::SemanticsFile::load) {
                Some(Ok(f)) => (f, None),
                Some(Err(e)) => (Default::default(), Some(e.to_string())),
                None => (Default::default(), None),
            };
        let mut consoles: Vec<Console> = Vec::new();
        if let Some(q) = &queries {
            for e in &ws_file.consoles {
                let loaded = files::ConsoleText::read(&q.join(&e.file));
                let mut c = Console::new(
                    e.uid,
                    e.file.trim_end_matches(".sql").to_owned(),
                    ctx.clone(),
                    loaded.text.clone(),
                );
                loaded.apply(&mut c);
                file_notes.extend(loaded.note);
                c.file = Some(e.file.clone());
                c.source = if has(&e.source) {
                    e.source.clone()
                } else {
                    active_source.clone()
                };
                consoles.push(c);
            }
        }
        if consoles.is_empty() {
            let file = "console.sql".to_owned();
            let there = queries
                .as_ref()
                .map(|q| q.join(&file))
                .filter(|p| p.exists());
            let loaded = match &there {
                Some(p) => files::ConsoleText::read(p),
                None => files::ConsoleText {
                    text: default_text.clone(),
                    ..Default::default()
                },
            };
            let mut c = Console::new(1, "console".into(), ctx.clone(), loaded.text.clone());
            loaded.apply(&mut c);
            file_notes.extend(loaded.note);
            if let Some(q) = &queries {
                if there.is_none() {
                    dbreak_config::files::write_atomic(&q.join(&file), &c.editor)
                        .log_warn("write the first console file");
                }
                c.file = Some(file);
            }
            c.source = active_source.clone();
            consoles.push(c);
        }
        if crate::env::var_os("EDITOR").is_some() {
            consoles[0].editor = default_text;
        }
        shell::reserve_uids(consoles.iter().map(|c| c.uid).max().unwrap_or(1));
        let uids: Vec<u64> = consoles.iter().map(|c| c.uid).collect();
        let (dock, layout_migrated) = ws_dir
            .as_deref()
            .and_then(|d| shell::load_layout(d, &uids))
            .unwrap_or_else(|| (shell::default_dock(uids[0]), false));
        bench::phase("sources + consoles + layout");
        let snippets = files::all_snippets(ws_dir.as_deref(), ws_root.as_deref());
        // The console in front of the restored layout is the active one.
        let front = dock.main_surface().iter().find_map(|n| {
            let leaf = n.get_leaf()?;
            match leaf.tabs().get(leaf.active.0) {
                Some(Tab::Console(u)) => Some(*u),
                _ => None,
            }
        });
        let first_active = front
            .and_then(|u| consoles.iter().position(|c| c.uid == u))
            .unwrap_or(0);

        bench::phase("snippets");
        let history = match history_path() {
            Some(p) if persist => history_file::load(&p),
            _ => Vec::new(),
        };
        bench::phase("history");
        let mut app = Self {
            explorer_filter: String::new(),
            tree: sources::ExplorerTree::default(),
            consoles,
            active: first_active,
            next_console: 2,
            page_size: bench::Bench::page_size().unwrap_or(db::DEFAULT_PAGE_SIZE),
            tx_mode: TxMode::Auto,
            next_id: 1,
            keymap_page: Default::default(),
            keyword_case: settings.base.keyword_case,
            code_pane_w: settings.base.code_pane_w,
            cursor_idle_min: settings.base.cursor_idle_min,
            connections: settings.base.connections,
            ssh_settings: settings.base.ssh,
            drew_once: false,
            rename: None,
            param_prompt: None,
            param_values: BTreeMap::new(),
            results_in_editor: false,
            // DBREAK_RESULTS=inline|bottom overrides the setting (demos, shots).
            results_placement: match crate::env::var("RESULTS").as_deref() {
                Some("inline") => ResultsPlacement::Inline,
                Some("bottom") => ResultsPlacement::Bottom,
                _ => settings.base.results_placement,
            },
            focus_table: None,
            focus_tool: None,
            placement_applied: settings.base.results_placement,
            native_title_bar: settings.base.native_title_bar,
            titlebar: titlebar::resolve(&ws_name),
            tool_collapse: None,
            log: VecDeque::new(),
            show_log: true,
            autorun: crate::env::var_os("AUTORUN").is_some(),
            screenshot_path: crate::env::var("SCREENSHOT"),
            screenshot_requested: false,
            demo,
            demo_state: DemoStep::Start,
            demo_t0: 0.0,
            demo_input: Vec::new(),
            demo_force_complete: false,
            parse_chan: parse_check::ParseChan::default(),
            lint_cache: Default::default(),
            themes,
            dock: Some(dock),
            // X2: Settings left the side panel for a tab.
            side: settings.base.side.map(|v| {
                if v == SideView::Settings {
                    SideView::Explorer
                } else {
                    v
                }
            }),
            toasts: Toasts::default(),
            palette: CommandPalette::default(),
            logo: load_logo(egui_ctx),
            export_dir: settings_export_dir,
            persist,
            layout_saved: String::new(),
            layout_checked_at: 0.0,
            // `persistent()`: an older settings file may hold `result:` keys.
            grid_prefs: settings.base.grid.persistent(),
            settings_saved: settings,
            notebook_applied: false,
            focus_result: None,
            show_record: false,
            ctx,
            ws_name,
            ws_saved: String::new(),
            ws_base,
            ws_blocked,
            ws_save_failed: false,
            leave_ok: false,
            ws_lock: ws_dir.as_deref().map(wsp::WorkspaceLock::take),
            ws_dir: ws_dir.clone(),
            ws_root,
            rename_ws: None,
            sources,
            folders: ws_folders,
            active_source,
            secrets,
            guard_confirm: None,
            bench: bench::Bench::from_env(),
            find: Default::default(),
            show_find: false,
            show_settings: false,
            show_welcome,
            cheat_sheet: false,
            settings_page: Default::default(),
            focus_tab: None,
            top_bar: settings_top_bar,
            reload_after: None,
            snippets,
            query_files: Vec::new(),
            query_scan_at: f64::NEG_INFINITY,
            renaming: None,
            new_workspace: None,
            focus_console: None,
            compares: Vec::new(),
            focus_compare: None,
            demo_db: None,
            terminal_menu: None,
            terminal_button_hovered: false,
            terminal_app: settings_terminal,
            tool_top_fraction: None,
            assistant: Assistant::default(),
            show_assistant: false,
            focus_assistant: false,
            ai: settings_ai,
            proposals: proposals_store,
            proposals_ui: Default::default(),
            inline: None,
            index_advice: None,
            semantics,
            semantics_error,
            mcp: mcp::McpState::new(settings_mcp, ws_dir.as_deref()),
            history: History {
                entries: history,
                ..History::default()
            },
            values: ValueCache::default(),
            erd: ErdState::default(),
            term: TermState::default(),
            dialogs: Dialogs::default(),
            tabs: tabs::TabsUi::default(),
        };
        // X13: the explorer as the last run left it (nothing connects).
        if let Some(saved) = app.ws_dir.as_deref().and_then(shell::load_explorer) {
            app.tree.restore(saved);
        }
        // X15 (B1): pins and colours of the restored tabs.
        if let (Some(dir), Some(dock)) = (app.ws_dir.as_deref(), app.dock.as_ref()) {
            let rows = shell::load_saved_tabs(dir);
            app.tabs.restore(rows, dock.main_surface());
        }
        app.load_favorites();
        for note in file_notes {
            app.log(note, true);
        }
        if let Some(d) = app.ws_dir.clone()
            && !wsp::lock_holders(&d).is_empty()
        {
            app.log(
                format!(
                    "workspace {} is open in another DBreak window too: each window keeps the \
                     other's saved changes, its own show the others' after a restart",
                    app.ws_name
                ),
                false,
            );
        }
        // X15 (C3): the files of `custom` font faces (warnings to Output).
        if app.themes.appearance.ui_face == crate::ui::fonts::UiFace::Custom
            || app.themes.appearance.mono_face == crate::ui::fonts::MonoFace::Custom
        {
            app.load_font_files(egui_ctx);
        }
        if let Some(note) = keymap_page::load_keymap(egui_ctx, app.persist) {
            app.log(note, true);
        }
        #[cfg(feature = "demo")]
        if let Some(m) = app.demo.as_deref()
            && !demo::known(m)
        {
            let note = format!("DBREAK_DEMO={m}: unknown demo mode (cargo xtask shots lists them)");
            app.log(note, true);
        }
        if layout_migrated {
            app.log(
                "layout: the saved layout is from before the editor area / tool window split \
                 (W1b); started from the default layout",
                false,
            );
        }
        // Sources from the environment (PG*, DBREAK_SQLITE / _MYSQL)
        // connect at once (demos); saved sources connect when opened in the
        // explorer or used by a console.
        // (X12: databases of a server source are unsaved too, but not env.)
        let env_source = |s: &SourceState| !s.saved && s.parent.is_none();
        if app.sources.iter().any(env_source) {
            for si in 0..app.sources.len() {
                if env_source(&app.sources[si]) {
                    app.connect_source(si);
                }
            }
        } else if app.sources.is_empty() && !app.show_welcome {
            // X2: a first run gets the Welcome tab instead of the editor.
            app.open_editor_new();
        }
        if app.demo.as_deref() == Some("editor")
            && let Some(si) = app.sources.iter().position(|s| !s.saved)
        {
            app.open_editor(si);
            if let Some(e) = app.dialogs.source_editor.as_mut() {
                e.draft.name = format!("{}-dev", e.draft.database);
                e.draft.group = Group::Dev;
            }
        }
        bench::phase("rest of App::new");
        app
    }

    /// New console bound to the active console's data source.
    fn new_console(&mut self, _ctx: &egui::Context) {
        let id = self.consoles[self.active].source.clone();
        let id = if id.is_empty() {
            self.active_source.clone()
        } else {
            id
        };
        self.new_console_bound(&id);
    }

    /// Close console `i`; `false` = it stays (the last one, or its text
    /// could not be saved: review H16, never thrown away silently).
    fn close_console(&mut self, i: usize) -> bool {
        if self.consoles.len() <= 1 {
            return false;
        }
        // Flush the file before the console goes.
        if self.queries_dir().is_some()
            && let Some(file) = self.consoles[i].file.clone()
            && self.consoles[i].editor != self.consoles[i].saved_text
            && let Err(e) = self.write_console(i)
        {
            self.log(
                format!("{file} not saved ({e}), so its console stays open: Save as… first"),
                true,
            );
            return false;
        }
        // egui keeps the editor's undo history (copies of the text) per id.
        editor::forget_text_edit(&self.ctx, editor::editor_id(self.consoles[i].uid));
        let closed = self.consoles.remove(i);
        for t in &closed.tabs {
            self.forget_result_state(t);
        }
        closed.egui.drop_state(&self.ctx);
        // Its unanswered common-values queries: free those columns.
        self.values.forget_pending(closed.aux.values());
        if self.active >= self.consoles.len() {
            self.active = self.consoles.len() - 1;
        }
        true
    }

    fn push_history(&mut self, ci: usize, sql_text: &str) -> u64 {
        let seq = self.history.entries.last().map_or(0, |e| e.seq) + 1;
        let e = HistoryEntry {
            seq,
            ok: None,
            when: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            console: self.consoles[ci].name.clone(),
            source: self.source_name(ci),
            source_id: self.consoles[ci].source.clone(),
            sql: sql_text.to_owned(),
        };
        // Demo / screenshot runs never write the owner's config folder.
        if self.persist
            && let Some(p) = history_path()
        {
            history_file::append(&p, &e);
        }
        self.history.entries.push(e);
        if self.history.entries.len() > history_file::LIMIT {
            let drop = self.history.entries.len() - history_file::LIMIT;
            self.history.entries.drain(0..drop);
            // The file keeps growing until it is compacted at exit.
            self.history.compact = true;
        }
        seq
    }

    fn log(&mut self, text: impl Into<String>, is_error: bool) {
        self.log_entry(text, is_error, is_error);
    }

    /// An Output line; `toast`: also say it bottom-right (errors only).
    fn log_entry(&mut self, text: impl Into<String>, is_error: bool, toast: bool) {
        let when = chrono::Local::now().format("%H:%M:%S").to_string();
        let text = text.into();
        if is_error && toast {
            self.toasts.push(ToastKind::Error, clip_error(&text));
        }
        push_log(&mut self.log, when, &text, is_error);
    }

    fn notify(&mut self, kind: ToastKind, text: impl Into<String>) {
        self.toasts.push(kind, text);
    }

    fn output_log(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let mut clear = false;
        egui::Frame::new()
            .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} lines", self.log.len()))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if w::icon_button(ui, icon::BROOM, "clear the output").clicked() {
                            clear = true;
                        }
                    });
                });
                // One row per line: only the visible rows are laid out.
                let row_h = ui
                    .text_style_height(&TextStyle::Monospace)
                    .max(ui.text_style_height(&TextStyle::Body));
                let log = &self.log;
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, log.len(), |ui, rows| {
                        for line in log.range(rows) {
                            ui.horizontal(|ui| {
                                ui.set_height(row_h);
                                // Continuation rows keep the columns aligned.
                                let when = if line.when.is_empty() {
                                    "        "
                                } else {
                                    line.when.as_str()
                                };
                                ui.label(
                                    RichText::new(when)
                                        .monospace()
                                        .size(FS_SMALL)
                                        .color(p.text_faint),
                                );
                                if line.is_error {
                                    let mark = if line.when.is_empty() {
                                        Color32::TRANSPARENT
                                    } else {
                                        p.danger
                                    };
                                    ui.label(RichText::new(icon::WARNING_CIRCLE).color(mark));
                                    ui.label(RichText::new(&line.text).monospace().color(p.danger));
                                } else {
                                    ui.label(
                                        RichText::new(&line.text).monospace().color(p.text_dim),
                                    );
                                }
                            });
                        }
                    });
            });
        if clear {
            self.log.clear();
        }
    }
}

/// Largest texture side DBreak lets egui use. eframe reports the GPU limit
/// (16384 on Apple Silicon) and egui's font atlas may grow to that square
/// before it resets: 16384² RGBA is 1 GB on the heap and again on the GPU.
/// Zooming a canvas rasterises its glyphs at every size, so a day-long
/// session reached 2.5 GB. At 4096 the atlas resets at 64 MB and is rebuilt
/// from the glyphs on screen (one frame, nothing visible).
pub(crate) const MAX_TEXTURE_SIDE: usize = 4096;

/// `max_texture_side` for `RawInput`: the GPU's value, capped. egui-winit
/// sends the value with the first frame only (`take_egui_input` moves it
/// out) and egui keeps the last one it got when a frame brings `None`, so
/// `None` stays `None`: writing the cap every frame would raise a smaller
/// GPU limit (2048) to 4096 from frame 2 on, and the atlas upload fails.
pub(crate) fn cap_texture_side(reported: Option<usize>) -> Option<usize> {
    reported.map(|m| m.min(MAX_TEXTURE_SIDE))
}

impl eframe::App for DBreakApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        raw_input.max_texture_side = cap_texture_side(raw_input.max_texture_side);
        #[cfg(feature = "demo")]
        raw_input.events.append(&mut self.demo_input);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let first_frame = !self.drew_once;
        if first_frame {
            bench::phase("event loop to the first ui()");
        }
        self.ui_frame(ui, frame);
        if first_frame {
            self.drew_once = true;
            bench::phase("first ui() (layout, font atlas)");
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.persist && self.history.compact {
            save_history(&self.history.entries);
        }
        let ctx = self.ctx.clone();
        self.autosave_consoles(&ctx, true);
        self.flush_designs();
        self.save_workspace_if_changed();
        // Out of the workspace's `.lock` (also on drop; this is the exit
        // eframe always runs).
        self.ws_lock = None;
    }
}

// Review R9: the idle-close limit frame tests use instead of the setting
// (minutes); `None` = the setting.
#[cfg(test)]
thread_local! {
    pub(crate) static IDLE_CLOSE_TEST: std::cell::Cell<Option<std::time::Duration>> =
        const { std::cell::Cell::new(None) };
}

impl DBreakApp {
    /// X9 (2) / X15 (A2): the session timers from Settings; an atomic
    /// store per session, cheap enough every frame.
    fn apply_session_timers(&self) {
        let idle = (self.cursor_idle_min > 0)
            .then(|| std::time::Duration::from_secs(u64::from(self.cursor_idle_min) * 60));
        let close = self.connections.idle_close();
        // The setting is in minutes; frame tests set a shorter limit.
        #[cfg(test)]
        let close = IDLE_CLOSE_TEST.with(std::cell::Cell::get).or(close);
        // The "connections" demo shows a console closed while idle: every
        // console after the first gets a 2 s limit there.
        #[cfg(feature = "demo")]
        let short = self.demo.as_deref() == Some("connections");
        #[cfg(not(feature = "demo"))]
        let short = false;
        for (i, c) in self.consoles.iter().enumerate() {
            c.db.set_cursor_idle(idle);
            c.db.set_idle_close(if short && i > 0 {
                Some(std::time::Duration::from_secs(2))
            } else {
                close
            });
        }
        // Explorer sessions never hold a result open; they idle-close too.
        for s in &self.sources {
            s.db.set_idle_close(close);
        }
    }

    fn ui_frame(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        for line in crate::env::take_notes() {
            self.log(line, false);
        }
        self.drain_responses();
        // macOS app menu: About DBreak / Check for Updates… (no-op elsewhere).
        match mac_menu::poll(ui.ctx()) {
            Some(mac_menu::MenuPick::About) => self.dialogs.about_open = true,
            Some(mac_menu::MenuPick::CheckUpdates) => self.open_updates(),
            // Review H16: ⌘Q goes through the same gate as the window's ×.
            Some(mac_menu::MenuPick::Quit) => {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            None => {}
        }
        self.track_last_workspace(ui.ctx());
        self.apply_session_timers();
        // Review #23: Settings → SSH applies to tunnels opened from now on.
        dbreak_driver::ssh_system::set_use_control_master(self.ssh_settings.use_control_master);
        self.poll_find();
        // A chord being recorded on the Keymap page takes every key.
        self.keymap_capture(ui.ctx());
        // ⌘⇧F before anything that takes ⌘F (find in a result).
        if crate::keymap::take(ui.ctx(), crate::keymap::Cmd::FindInFiles) {
            self.open_find(None, None);
        }
        // X15 (B3): before any widget sees Tab or ` (an editor types them,
        // the terminal sends them to the shell).
        self.early_keys(ui.ctx());
        self.ai_poll();
        self.tick_mcp();
        self.sweep_idle_sessions();
        let ctx = ui.ctx().clone();
        self.tick_proposals(ctx.input(|i| i.time));
        self.index_advice_poll();
        self.tick_sources(&ctx);
        self.tick_erds();
        let now = ctx.input(|i| i.time);
        self.tick_designs(now);
        self.tick_reload_after();
        self.autosave_consoles(&ctx, false);
        #[cfg(feature = "demo")]
        if self.demo.is_some() {
            let active = self.consoles[self.active].active_tab;
            self.run_demo(&ctx, active);
        }
        self.shell(ui);
        self.terminal_popup(&ctx);
        self.source_editor_window(&ctx);
        self.conn_import_window(&ctx);
        self.password_prompt(&ctx);
        self.guard_confirm_window(&ctx);
        self.rename_window(&ctx);
        self.name_dlg_window(&ctx);
        self.properties_window(&ctx);
        self.new_workspace_window(&ctx);
        self.rename_workspace_window(&ctx);
        self.param_window(&ctx);
        self.themes_tick(&ctx);
        self.parse_tick(&ctx);
        self.keymap(&ctx);
        self.about_window(&ctx);
        self.update_window(&ctx);
        self.keymap_window(&ctx);
        self.export_window(&ctx);
        self.import_window(&ctx);
        self.compare_window(&ctx);
        self.generator_window(&ctx);
        self.migrations_window(&ctx);
        self.export_migration_window(&ctx);
        self.confirm_window(&ctx);
        self.commit_preview_window(&ctx);
        self.gate_quit(&ctx);
        self.proposals_window(&ctx);
        self.describe_window(&ctx);
        self.related_window(&ctx);
        self.connections_popup(&ctx);
        self.db_picker_window(&ctx);
        self.folder_dlg_window(&ctx);
        self.show_picker_window(&ctx);
        self.viewer_io();
        self.cheat_sheet_window(&ctx);
        focus_ring(&ctx);
        #[cfg(feature = "demo")]
        self.maybe_screenshot(&ctx);
        self.bench_tick(&ctx, frame.info().cpu_usage);
    }
}

/// X2 (uxui §4.2): a 2 px `focus_ring` 1 px outside the focused control,
/// only while the last input was Tab / an arrow key (a click hides it), and
/// only when Settings → Appearance → Focus ring is on. Large widgets (the
/// SQL editor, grids) are skipped: arrows inside them are not navigation.
fn focus_ring(ctx: &egui::Context) {
    let kid = egui::Id::unique("last_input_keyboard");
    let (key, click) = ctx.input(|i| {
        let key = i.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key {
                    key: Key::Tab
                        | Key::ArrowUp
                        | Key::ArrowDown
                        | Key::ArrowLeft
                        | Key::ArrowRight,
                    pressed: true,
                    ..
                }
            )
        });
        (key, i.pointer.any_pressed())
    });
    let mut kb: bool = ctx.data(|d| d.get_temp(kid)).unwrap_or(false);
    if key {
        kb = true;
    }
    if click {
        kb = false;
    }
    ctx.data_mut(|d| d.insert_temp(kid, kb));
    if !kb || !crate::ui::tokens::appearance().focus_ring {
        return;
    }
    let Some(id) = ctx.memory(|m| m.focused()) else {
        return;
    };
    let Some(r) = ctx.read_response(id) else {
        return;
    };
    if r.rect.height() > 64.0 || r.rect.width() > 640.0 {
        return;
    }
    let p = crate::ui::tokens::active();
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("focus_ring_layer"),
    ))
    .rect_stroke(
        r.rect.expand(3.0),
        CornerRadius::same(crate::ui::tokens::RADIUS + 2),
        egui::Stroke::new(2.0, p.focus_ring),
        egui::StrokeKind::Inside,
    );
}

impl DBreakApp {
    /// X15 (B3): shortcuts taken at the start of the frame: next / previous
    /// tab (Ctrl+Tab would otherwise type a tab into a focused editor) and
    /// the terminal toggle (a focused terminal would send the key to its
    /// shell).
    fn early_keys(&mut self, ctx: &egui::Context) {
        // Review M6: a dialog answers for what was in front when it opened.
        if crate::ui::dialog::any_open(ctx) {
            return;
        }
        use crate::keymap::Cmd;
        let hit = |c: Cmd| crate::keymap::take(ctx, c);
        if hit(Cmd::TabNext) {
            self.run_action(ctx, shell::Action::CycleTab(true));
        }
        if hit(Cmd::TabPrev) {
            self.run_action(ctx, shell::Action::CycleTab(false));
        }
        if hit(Cmd::TerminalToggle) {
            self.run_action(ctx, shell::Action::ToggleTerminal);
        }
    }

    /// Global shortcuts, from the keymap registry (`crate::keymap`, the
    /// Keymap page shows and rebinds them).
    fn keymap(&mut self, ctx: &egui::Context) {
        if crate::ui::dialog::any_open(ctx) {
            return;
        }
        use crate::keymap::Cmd;
        let hit = |c: Cmd| crate::keymap::take(ctx, c);
        if hit(Cmd::Palette) {
            self.palette.toggle();
        }
        if hit(Cmd::ToggleSide) {
            self.run_action(ctx, shell::Action::ToggleSide);
        }
        if hit(Cmd::ExplorerToggle) {
            self.toggle_explorer();
        }
        // X15 (B3): consoles and tabs.
        for (c, a) in [
            (Cmd::ConsoleSave, shell::Action::SaveConsole),
            (Cmd::ConsoleSaveAs, shell::Action::SaveConsoleAs),
            (Cmd::TabRename, shell::Action::RenameTab),
            (Cmd::TabPin, shell::Action::PinTab),
            (Cmd::TabCloseOthers, shell::Action::CloseOtherTabs),
            (Cmd::WorkspaceSwitch, shell::Action::PickWorkspace),
        ] {
            if hit(c) {
                self.run_action(ctx, a);
            }
        }
        if hit(Cmd::NewConsole) {
            self.new_console(ctx);
        }
        if hit(Cmd::CloseResult) {
            self.run_action(ctx, shell::Action::CloseResult);
        }
        if hit(Cmd::Assistant) {
            self.ask(Ask::WriteQuery);
        }
        if hit(Cmd::ToggleHistory) {
            self.history.show = !self.history.show;
        }
        if hit(Cmd::Explain) {
            self.explain_at_caret(false);
        }
        if hit(Cmd::ToggleOutput) {
            self.show_log = !self.show_log;
        }
        if hit(Cmd::ToggleToolWindow) {
            self.tool_collapse = Some(None);
        }
        if hit(Cmd::FocusTerminal) {
            self.run_action(ctx, shell::Action::FocusTerminal);
        }
        if hit(Cmd::Keymap) {
            self.keymap_page.open = !self.keymap_page.open;
        }
        if hit(Cmd::Settings) {
            self.open_settings(None);
        }
        if hit(Cmd::CheatSheet) {
            self.cheat_sheet = !self.cheat_sheet;
        }
        if hit(Cmd::ExplorerLocate) {
            self.locate_active();
        }
        if hit(Cmd::ReloadPage) {
            let c = &self.consoles[self.active];
            if let Some(t) = c.tabs.get(c.active_tab)
                && let Some(p) = &t.page
                && t.pending.is_empty()
            {
                let (tab, offset) = (c.active_tab, p.offset);
                self.reload_page(tab, offset);
            }
        }
    }
}

// ------------------------------------------------------------------ editing

/// Search field with a magnifying-glass icon (explorer, history).
/// Returns the text field's response (X13: the explorer moves the focus
/// into and out of it).
fn search_box(ui: &mut egui::Ui, text: &mut String, hint: &str) -> egui::Response {
    let p = pal(ui);
    egui::Frame::new()
        .fill(p.bg)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(crate::ui::tokens::RADIUS))
        .inner_margin(Margin::symmetric(S2 as i8, 0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon::MAGNIFYING_GLASS).color(p.text_faint));
                ui.add(w::bare_input(text, hint, f32::INFINITY))
            })
            .inner
        })
        .inner
}

/// (console, tab) of the first explorer-opened tab showing `schema.name` from
/// `source_id`. Tables typed in a console (`from_console`) do not count.
fn find_table_tab<'a>(
    consoles: impl IntoIterator<Item = &'a [ResultTab]>,
    source_id: &str,
    schema: &str,
    name: &str,
) -> Option<(usize, usize)> {
    consoles.into_iter().enumerate().find_map(|(ci, tabs)| {
        tabs.iter()
            .position(|t| {
                t.source_id == source_id
                    && matches!(&t.source, Source::Table { schema: s, name: n, from_console: false, .. }
                        if s == schema && n == name)
            })
            .map(|ti| (ci, ti))
    })
}

/// The DBreak mark without its tile (docs/logo-mark.png, 256 px), for the
/// top bar and the About window; the app icon is docs/app-icon.png.
fn load_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(include_bytes!("../../../../docs/logo-mark.png")).ok()?;
    let img = img.into_rgba8();
    let (w, h) = img.dimensions();
    let color = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
    Some(ctx.load_texture("logo", color, egui::TextureOptions::LINEAR))
}

/// Columns that hold numbers (right-aligned, numeric stats), by the
/// dialect's type mapping.
fn is_numeric_type(c: &db::Column) -> bool {
    c.kind == TypeKind::Number
}

fn is_numeric(v: &str) -> bool {
    !v.is_empty()
        && v.bytes().all(|b| {
            b.is_ascii_digit() || b == b'.' || b == b'-' || b == b'+' || b == b'e' || b == b'E'
        })
        && v.bytes().any(|b| b.is_ascii_digit())
}

fn tab_title(sql_text: &str) -> String {
    let first = sql_text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("--"))
        .unwrap_or("");
    let mut t: String = dbreak_core::text::clip_chars(first, 28).to_owned();
    if first.chars().count() > 28 {
        t.push('…');
    }
    t
}

/// Keep inline errors short: first 5 lines or 1,024 chars, whichever is smaller.
fn clip_error(e: &str) -> String {
    let lines: Vec<&str> = e.lines().take(5).collect();
    let joined = lines.join("\n");
    let clipped: String = joined.chars().take(1024).collect();
    if clipped.len() < e.len() {
        format!("{clipped}…")
    } else {
        clipped
    }
}

/// Cache of the "what would Cmd+Enter run" highlight.
#[derive(Default)]
struct RunHint {
    key: Option<(u64, Range<usize>)>,
    range: Option<Range<usize>>,
}

impl RunHint {
    /// Byte range of the statement(s) `select_to_run` picks for this caret /
    /// selection, from the first start to the last end; None for an empty
    /// editor. Recomputed only when the text or the cursor changed.
    fn get(
        &mut self,
        f: crate::format::Flavor,
        text: &str,
        cursor: Range<usize>,
    ) -> Option<Range<usize>> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        std::mem::discriminant(&f).hash(&mut h);
        let key = (h.finish(), cursor.clone());
        if self.key.as_ref() != Some(&key) {
            self.range = run_hint_range(f, text, cursor);
            self.key = Some(key);
        }
        self.range.clone()
    }
}

/// See `RunHint::get` (pure, tested).
fn run_hint_range(
    f: crate::format::Flavor,
    text: &str,
    cursor: Range<usize>,
) -> Option<Range<usize>> {
    if text.trim().is_empty() {
        return None;
    }
    let sel = (cursor.start != cursor.end).then(|| cursor.clone());
    let picked = sql::select_to_run(f, text, cursor.end.min(text.len()), sel);
    let first = picked.first()?;
    let last = picked.last()?;
    Some(first.range.start..last.range.end)
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn history_path() -> Option<std::path::PathBuf> {
    shell::config_path("history.jsonl")
}

/// Compact `history.jsonl` to what is in memory (X7: the file is otherwise
/// append-only; see `dbreak_config::history`).
fn save_history(h: &[HistoryEntry]) {
    if let Some(p) = history_path() {
        history_file::rewrite(&p, h);
    }
}

#[cfg(test)]
mod tests {

    /// The GPU's limit is capped so the font atlas can never grow to a
    /// gigabyte; a frame without a value (every frame after the first)
    /// stays without one, so egui keeps the capped value it already has.
    #[test]
    fn texture_side_is_capped() {
        assert_eq!(cap_texture_side(Some(16384)), Some(4096));
        assert_eq!(cap_texture_side(Some(2048)), Some(2048));
        assert_eq!(cap_texture_side(None), None);
    }

    /// Through egui: the capped first value is kept on later frames, and a
    /// GPU limit below the cap is never raised.
    #[test]
    fn texture_side_survives_frames_without_a_value() {
        for (gpu, want) in [(16384, 4096), (2048, 2048)] {
            let ctx = egui::Context::default();
            for frame in 0..3 {
                let mut raw = egui::RawInput {
                    max_texture_side: (frame == 0).then_some(gpu),
                    ..Default::default()
                };
                raw.max_texture_side = cap_texture_side(raw.max_texture_side);
                let mut full = ctx.run_ui(raw, |_| {});
                full.textures_delta.clear();
                assert_eq!(ctx.input(|i| i.max_texture_side), want, "gpu {gpu}");
            }
        }
    }
    use super::*;

    #[test]
    fn demo_steps_count_like_the_old_numbers() {
        assert_eq!(DemoStep::default(), DemoStep::Start);
        assert_eq!(DemoStep::Start.next(), DemoStep::Step(1));
        assert_eq!(DemoStep::Step(2).next(), DemoStep::Ready);
        assert_eq!(DemoStep::Ready.next(), DemoStep::Step(4));
        // Settle counters: 7 … 12 walk to 13, which the mode turns Ready.
        let mut s = DemoStep::Step(7);
        for _ in 0..6 {
            s = s.next();
        }
        assert_eq!(s, DemoStep::Step(13));
    }

    fn paste_tab() -> ResultTab {
        let col = |n: &str| db::Column {
            name: n.into(),
            type_name: "text".into(),
            kind: TypeKind::Text,
        };
        let row = |v: &str| {
            vec![
                Some(format!("{v}a")),
                Some(format!("{v}b")),
                Some(format!("{v}c")),
            ]
        };
        ResultTab {
            page: Some(Page {
                columns: vec![col("a"), col("b"), col("c")],
                rows: vec![row("1"), row("2"), row("3")].into(),
                offset: 0,
                page_size: 500,
                total: 3,
                precise: true,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn keyset_needs_the_primary_key_leading_the_order() {
        let d = db::dialect(db::Engine::Postgres);
        let page = Page {
            columns: vec![
                db::Column::new("id", "int4", d),
                db::Column::new("name", "text", d),
            ],
            rows: vec![
                vec![Some("1".to_owned()), Some("a".to_owned())],
                vec![Some("9".to_owned()), None],
            ]
            .into(),
            offset: 0,
            page_size: 2,
            total: 3,
            precise: false,
        };
        let pk = vec!["id".to_owned()];
        let by = |cols: &[(&str, bool)]| -> Vec<(String, bool)> {
            cols.iter().map(|(c, a)| (c.to_string(), *a)).collect()
        };
        assert_eq!(
            keyset_keys(&by(&[("id", false), ("name", true)]), &pk, &page),
            Some(vec![("id".to_owned(), false, "9".to_owned(), true)])
        );
        // Not sorted, sorted by something else first, or no primary key.
        assert_eq!(keyset_keys(&[], &pk, &page), None);
        assert_eq!(
            keyset_keys(&by(&[("name", true), ("id", true)]), &pk, &page),
            None
        );
        assert_eq!(keyset_keys(&by(&[("id", true)]), &[], &page), None);
        // A NULL in the boundary row cannot be a keyset boundary.
        let pk2 = vec!["name".to_owned()];
        assert_eq!(keyset_keys(&by(&[("name", true)]), &pk2, &page), None);
        // Review #28: a SQLite key without type affinity holding integers
        // is compared as a number (`id > 500`, not `id > '500'`); a text
        // key of such a column stays a string.
        let lite = db::dialect(db::Engine::Sqlite);
        for ty in ["", "blob", "any"] {
            let page = Page {
                columns: vec![db::Column::new("id", ty, lite)],
                rows: vec![vec![Some("500".to_owned())], vec![Some("x7".to_owned())]].into(),
                offset: 0,
                page_size: 2,
                total: 2,
                precise: false,
            };
            let keys = keyset_keys(&by(&[("id", true)]), &pk, &page).unwrap();
            assert!(!keys[0].3, "{ty:?}: the last key x7 is text");
            let page = Page {
                rows: vec![vec![Some("500".to_owned())]].into(),
                ..page
            };
            let keys = keyset_keys(&by(&[("id", true)]), &pk, &page).unwrap();
            assert!(keys[0].3, "{ty:?}: 500 goes bare");
        }
    }

    #[test]
    fn paste_cells_fills_from_the_top_left_and_clips() {
        let s = |v: &str| Some(v.to_owned());
        let (view, vis) = (vec![0, 1, 2], vec![0, 1, 2]);
        let mut t = paste_tab();
        t.selected = Some((1, 1));
        assert_eq!(paste_cells(&mut t, &view, &vis, "x\ty\nz\t\n", false), 4);
        assert_eq!(t.pending.cells.get(&(1, 1)), Some(&s("x")));
        assert_eq!(t.pending.cells.get(&(2, 2)), Some(&None));
        assert_eq!((t.selected, t.sel_end), (Some((1, 1)), Some((2, 2))));
        // Past the last row / column is dropped.
        let mut t = paste_tab();
        t.selected = Some((2, 2));
        assert_eq!(paste_cells(&mut t, &view, &vis, "p\tq\nr\ts", false), 1);
        // One value fills a whole range.
        let mut t = paste_tab();
        t.selected = Some((0, 0));
        t.sel_end = Some((2, 1));
        assert_eq!(paste_cells(&mut t, &view, &vis, "k\n", false), 6);
        assert!(t.pending.cells.values().all(|v| v == &s("k")));
        // Nothing selected: nothing pasted.
        assert_eq!(paste_cells(&mut paste_tab(), &view, &vis, "k", false), 0);
    }

    #[test]
    fn a_transposed_paste_follows_the_screen() {
        let s = |v: &str| Some(v.to_owned());
        let (view, vis) = (vec![0, 1, 2], vec![0, 1, 2]);
        let mut t = paste_tab();
        t.selected = Some((0, 1));
        // Two cells of one line are two records side by side.
        assert_eq!(paste_cells(&mut t, &view, &vis, "x\ty", true), 2);
        assert_eq!(t.pending.cells.get(&(0, 1)), Some(&s("x")));
        assert_eq!(t.pending.cells.get(&(1, 1)), Some(&s("y")));
    }

    #[test]
    fn paste_rows_maps_by_header_or_position() {
        let s = |v: &str| Some(v.to_owned());
        let cols = HashMap::new();
        let prefs = shell::ColPrefs::default();
        let mut t = paste_tab();
        t.selected = Some((1, 0));
        assert_eq!(
            paste_rows(&mut t, &cols, &prefs, "C\ta\nX\tY\nX2\t\n"),
            (2, true)
        );
        assert_eq!(t.pending.inserted[0], vec![s("Y"), s(""), s("X")]);
        assert_eq!(t.pending.inserted[1], vec![None, s(""), s("X2")]);
        assert_eq!(t.pending.inserted_after, vec![Some(1), Some(1)]);
        assert_eq!(t.selected, Some((3, 0)));
        let mut t = paste_tab();
        assert_eq!(paste_rows(&mut t, &cols, &prefs, "1\t2"), (1, false));
        assert_eq!(t.pending.inserted[0], vec![s("1"), s("2"), s("")]);
        // A pinned column comes first in position mapping too.
        let pinned = shell::ColPrefs {
            pinned: vec!["c".into()],
            ..Default::default()
        };
        let mut t = paste_tab();
        paste_rows(&mut t, &cols, &pinned, "1\t2");
        assert_eq!(t.pending.inserted[0], vec![s("2"), s(""), s("1")]);
    }

    fn table_tab(source: &str, schema: &str, name: &str, from_console: bool) -> ResultTab {
        ResultTab {
            source_id: source.into(),
            source: Source::Table {
                schema: schema.into(),
                name: name.into(),
                from_console,
                order: Vec::new(),
                filter: String::new(),
            },
            ..Default::default()
        }
    }

    #[test]
    fn run_hint_follows_caret_and_selection() {
        let text = "select 1;\nselect 2;\n\nselect 3";
        // Caret inside the second statement.
        let r = run_hint_range(Default::default(), text, 13..13).unwrap();
        assert_eq!(&text[r], "select 2");
        // A selection over the first two picks both.
        let r = run_hint_range(Default::default(), text, 2..14).unwrap();
        assert_eq!(&text[r], "select 1;\nselect 2");
        // Empty editor: nothing.
        assert_eq!(run_hint_range(Default::default(), "  \n", 0..0), None);
    }

    #[test]
    fn run_hint_cache_recomputes_on_change() {
        let mut h = RunHint::default();
        assert_eq!(h.get(Default::default(), "select 1", 0..0), Some(0..8));
        assert_eq!(h.get(Default::default(), "select 1", 0..0), Some(0..8));
        assert_eq!(
            h.get(Default::default(), "select 1; select 22", 15..15),
            Some(10..19)
        );
    }

    #[test]
    fn finds_open_table_tab_across_consoles() {
        let c0 = vec![
            ResultTab::default(),
            table_tab("dev", "public", "menu", false),
        ];
        let c1 = vec![table_tab("prod", "public", "menu", false)];
        let all = [c0.as_slice(), c1.as_slice()];
        assert_eq!(find_table_tab(all, "dev", "public", "menu"), Some((0, 1)));
        assert_eq!(find_table_tab(all, "prod", "public", "menu"), Some((1, 0)));
    }

    #[test]
    fn other_schema_source_or_console_query_is_not_a_match() {
        let c0 = vec![
            table_tab("dev", "shop", "menu", false),
            table_tab("dev", "public", "menu", true),
        ];
        let all = [c0.as_slice()];
        assert_eq!(find_table_tab(all, "dev", "public", "menu"), None);
        assert_eq!(find_table_tab(all, "qa", "shop", "menu"), None);
        assert_eq!(find_table_tab(all, "dev", "shop", "orders"), None);
    }

    /// X9: three-column table with a primary key `a`, or none.
    fn edit_tab(pk: &[&str], cols: &[&str]) -> ResultTab {
        let mut t = table_tab("dev", "public", "menu", false);
        let col = |n: &str| db::Column {
            name: n.into(),
            type_name: "text".into(),
            kind: TypeKind::Text,
        };
        let row = |v: &str| cols.iter().map(|c| Some(format!("{v}{c}"))).collect();
        t.page = Some(Page {
            columns: cols.iter().map(|c| col(c)).collect(),
            rows: vec![row("1"), row("2"), row("3"), row("4")].into(),
            offset: 0,
            page_size: 500,
            total: 4,
            precise: true,
        });
        t.pk = Some(pk.iter().map(|s| (*s).to_owned()).collect());
        t
    }

    #[test]
    fn tables_without_a_primary_key_refuse_grid_edits() {
        let d: &'static dyn db::Dialect = &dbreak_core::dialect::mysql::MYSQL;
        // No PK and no row id: not editable, and Submit says why.
        let mut t = edit_tab(&[], &["a", "b"]);
        t.pending.cells.insert((0, 1), Some("x".into()));
        assert!(!t.editable());
        let why = t.no_row_identity().unwrap();
        assert!(why.contains("no primary key"), "{why}");
        assert_eq!(build_dml(&t, d).unwrap_err(), why);
        // A PostgreSQL table without a PK opened from the explorer carries
        // ctid: rows can be told apart, edits are allowed.
        let t = edit_tab(&[], &["a", "b", "ctid"]);
        assert!(t.no_row_identity().is_none() && t.editable());
        // With a PK: editable.
        let t = edit_tab(&["a"], &["a", "b"]);
        assert!(t.no_row_identity().is_none() && t.editable());
    }

    /// Owner's crash (cleanup round): after Revert all, every row the grid
    /// is asked to draw exists, and nothing points at a staged row.
    fn assert_reverted(t: &ResultTab) {
        let n = t.page.as_ref().map(|p| p.rows.len()).unwrap_or(0);
        assert!(t.pending.is_empty());
        assert!(t.pending.inserted_after.is_empty());
        let view = grid::display_rows(t, true);
        assert_eq!(view.len(), n);
        assert!(view.iter().all(|&r| r < n), "{view:?} vs {n} rows");
        for cell in [t.selected, t.sel_end].into_iter().flatten() {
            assert!(cell.0 < n, "selection {cell:?} past {n} rows");
        }
        assert!(t.scroll_to.is_none_or(|r| r < n));
        assert!(t.editing.is_none() && t.record_edit.is_none());
    }

    #[test]
    fn revert_all_after_an_edit_an_insert_a_delete_and_a_mix() {
        let s = |v: &str| Some(v.to_owned());
        // An edited cell, selected.
        let mut t = edit_tab(&["a"], &["a", "b"]);
        t.pending.cells.insert((1, 1), s("x"));
        t.selected = Some((1, 1));
        let _ = grid::display_rows(&t, true);
        revert_all(&mut t);
        assert_reverted(&t);
        assert_eq!(t.selected, Some((1, 1)), "a real row stays selected");
        // A new row, selected and in edit mode (what Add row leaves).
        let mut t = edit_tab(&["a"], &["a", "b"]);
        insert_row(&mut t, &HashMap::new());
        assert_eq!(grid::display_rows(&t, true).len(), 5);
        assert!(t.editing.is_some() && t.scroll_to == Some(4));
        t.selected = Some((4, 0));
        t.sel_end = Some((4, 1));
        revert_all(&mut t);
        assert_reverted(&t);
        assert_eq!(t.selected, None);
        // A deleted row.
        let mut t = edit_tab(&["a"], &["a", "b"]);
        delete_row(&mut t, 2);
        revert_all(&mut t);
        assert_reverted(&t);
        // All of them, inserts anchored below rows, a client sort on top.
        let mut t = edit_tab(&["a"], &["a", "b"]);
        t.sort = vec![view::SortKey { col: 0, asc: false }];
        t.pending.cells.insert((0, 1), s("x"));
        delete_row(&mut t, 3);
        t.selected = Some((1, 0));
        insert_row(&mut t, &HashMap::new());
        insert_row(&mut t, &HashMap::new());
        t.selected = Some((5, 1));
        assert_eq!(grid::display_rows(&t, true).len(), 6);
        revert_all(&mut t);
        assert_reverted(&t);
    }

    #[test]
    fn revert_all_after_a_partial_submit() {
        let s = |v: &str| Some(v.to_owned());
        let mut t = edit_tab(&["a"], &["a", "b"]);
        t.pending.deleted.insert(0);
        t.pending.cells.insert((2, 1), s("two"));
        t.pending.push_insert(vec![s("8a"), s("8b")], Some(1));
        t.pending.push_insert(vec![s("9a"), s("9b")], None);
        // Send the delete and the first insert: the page now has 4 rows
        // (3 left + the inserted one appended), one insert is still staged.
        let sent: BTreeSet<Origin> = [Origin::Delete(0), Origin::Insert(0)].into();
        apply_submitted(&mut t, &sent);
        assert_eq!(t.page.as_ref().unwrap().rows.len(), 4);
        assert_eq!(t.pending.inserted.len(), 1);
        let view = grid::display_rows(&t, true);
        assert_eq!(view.len(), 5);
        assert!(
            view.contains(&4),
            "the staged insert is drawn after the page"
        );
        t.selected = Some((4, 0));
        revert_all(&mut t);
        assert_reverted(&t);
    }

    #[test]
    fn a_row_updated_by_a_partial_submit_needs_a_reload_without_a_pk() {
        // Review #27: PostgreSQL moved the row to a new ctid; editing it
        // again by the old one matched 0 rows and rolled back.
        let d: &'static dyn db::Dialect = &dbreak_core::dialect::postgres::PG;
        let s = |v: &str| Some(v.to_owned());
        let mut t = edit_tab(&[], &["a", "b", "ctid"]);
        t.pending.cells.insert((0, 1), s("x"));
        t.pending.cells.insert((2, 1), s("y"));
        apply_submitted(&mut t, &[Origin::Update(0)].into());
        let page = t.page.as_ref().unwrap();
        assert_eq!(page.rows.text(0, 2), None, "old ctid forgotten");
        assert!(page.rows.text(2, 2).is_some());
        // The edit still staged on another row builds as before.
        let rest = build_dml(&t, d).unwrap();
        assert_eq!(rest.len(), 1);
        assert!(rest[0].preview.contains("ctid"), "{}", rest[0].preview);
        // A new edit on the written row is refused with the way out.
        t.pending.cells.insert((0, 1), s("again"));
        let e = build_dml(&t, d).unwrap_err();
        assert!(e.contains("reload"), "{e}");
        // With a primary key nothing changes.
        let mut t = edit_tab(&["a"], &["a", "b"]);
        t.pending.cells.insert((0, 1), s("x"));
        apply_submitted(&mut t, &[Origin::Update(0)].into());
        t.pending.cells.insert((0, 1), s("again"));
        assert!(build_dml(&t, d).is_ok());
    }

    #[test]
    fn partial_submit_keeps_unchecked_edits_staged() {
        let d: &'static dyn db::Dialect = &dbreak_core::dialect::postgres::PG;
        let s = |v: &str| Some(v.to_owned());
        let mut t = edit_tab(&["a"], &["a", "b"]);
        t.pending.deleted.insert(0);
        t.pending.cells.insert((1, 1), s("one"));
        t.pending.cells.insert((3, 1), s("three"));
        t.pending.inserted.push(vec![s("9a"), s("9b")]);
        t.pending.inserted_after.push(Some(2));
        let tagged = build_dml_tagged(&t, d).unwrap();
        let origins: Vec<Origin> = tagged.iter().map(|(o, _)| *o).collect();
        assert_eq!(
            origins,
            [
                Origin::Delete(0),
                Origin::Update(1),
                Origin::Update(3),
                Origin::Insert(0)
            ]
        );
        assert!(tagged.iter().all(|(_, d)| d.expected == 1));
        // Send the delete and the first update; keep the rest staged.
        let sent: BTreeSet<Origin> = [Origin::Delete(0), Origin::Update(1)].into();
        apply_submitted(&mut t, &sent);
        let page = t.page.as_ref().unwrap();
        assert_eq!(page.rows.len(), 3, "deleted row left the page");
        assert_eq!(
            page.rows.text(0, 1).map(|c| c.into_owned()),
            s("one"),
            "update written, row shifted up"
        );
        assert_eq!(page.total, 3);
        // Review #15: the page no longer mirrors the server's rows.
        assert!(t.paging_stale);
        // The kept update moved from row 3 to row 2; the insert stays.
        assert_eq!(t.pending.cells.len(), 1);
        assert_eq!(t.pending.cells.get(&(2, 1)), Some(&s("three")));
        assert!(t.pending.deleted.is_empty());
        assert_eq!(t.pending.inserted.len(), 1);
        assert_eq!(t.pending.inserted_after, vec![Some(1)]);
        // What is left still builds to the right statements.
        let rest = build_dml(&t, d).unwrap();
        assert_eq!(rest.len(), 2);
        assert!(rest[0].preview.contains("'three'") && rest[0].preview.contains("'4a'"));
    }
}
