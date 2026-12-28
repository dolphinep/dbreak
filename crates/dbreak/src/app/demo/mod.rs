//! Demo / screenshot mode (`DBREAK_DEMO`, driven by `cargo xtask shots`):
//! each mode drives the app into one state, then the frame is saved.

use super::*;

/// Every mode the shot table in `xtask/src/main.rs` runs (a test keeps the
/// two in step); `ddl:<table>` and `table:<name>` take a parameter.
pub(super) const MODES: &[&str] = &[
    "about",
    "update",
    "access-modes",
    "aggregate",
    "ai-error",
    "ask-result",
    "assistant",
    "assistant-inline",
    "assistant-cli",
    "assistant-tools",
    "chain",
    "chart",
    "cheat-sheet",
    "colstats",
    "commit-preview",
    "compare",
    "complete",
    "confirm",
    "connections",
    "databases",
    "design",
    "design-alter",
    "design-code",
    "design-groups",
    "design-nm",
    "design-relation",
    "duckdb-file",
    "editor",
    "editors",
    "engines",
    "erd",
    "erd-focus",
    "erd-light",
    "erd-path",
    "erd-present",
    "explain-compare",
    "explain-graph",
    "explorer-folders",
    "explorer-pick",
    "explorer-rail",
    "explorer-selection",
    "export",
    "export-ask",
    "export-migration",
    "fetch-more",
    "filter",
    "filter-row",
    "filter-values",
    "find",
    "find-in-result",
    "fk",
    "fk-nav",
    "format",
    "generator",
    "goto",
    "goto-col",
    "graph",
    "highlight",
    "history",
    "import-preview",
    "import",
    "index-advice",
    "json-tree",
    "keymap",
    "layout",
    "mcp-audit",
    "mcp-clients",
    "mcp-grant",
    "mcp-panel",
    "menus",
    "menus:source",
    "migrations",
    "more-available",
    "multicursor",
    "mysql",
    "narrow",
    "narrow-erd",
    "narrow-table",
    "newrow",
    "palette",
    "password-prompt",
    "paste-rows",
    "pinned",
    "plan",
    "proposal-preview",
    "readonly",
    "readonly-allow",
    "record",
    "related",
    "server-source",
    "settings",
    "settings-ai",
    "settings-ai-cli",
    "assistant-models",
    "settings-fonts",
    "settings-privacy",
    "settings-security",
    "sort",
    "source-command",
    "source-browse",
    "source-errors",
    "source-new",
    "source-ssh",
    "sources",
    "sqlite",
    "stage",
    "structure",
    "structure-pickers",
    "submit",
    "suggest-join",
    "suggest-where",
    "tab-menu",
    "table:menu",
    "tabs",
    "terminal",
    "terminal-colors",
    "theme-editor",
    "timeline",
    "transpose",
    "viewer",
    "viewer-image",
    "welcome",
    "welcome-sample",
    "workspaces",
];

/// Is `mode` one this build knows? An unknown `DBREAK_DEMO` is reported in
/// the Output log instead of silently showing the plain app.
pub(super) fn known(mode: &str) -> bool {
    mode.starts_with("ddl:") || mode.starts_with("table:") || MODES.contains(&mode)
}

impl DBreakApp {
    /// Scripted edits for DBREAK_DEMO (see field docs).
    pub(super) fn run_demo(&mut self, ctx: &egui::Context, tab: usize) {
        let Some(mode) = self.demo.clone() else {
            return;
        };
        if matches!(
            mode.as_str(),
            "erd"
                | "erd-light"
                | "erd-focus"
                | "graph"
                | "erd-export"
                | "erd-path"
                | "erd-present"
                | "narrow-erd"
        ) {
            self.erd_demo(ctx, &mode);
            return;
        }
        if mode == "compare" {
            self.compare_demo(ctx);
            return;
        }
        // W3b "compare-window": the Compare schemas window from `shop`.
        if mode == "compare-window" {
            if self.demo_state == DemoStep::Start
                && let Some(si) = self
                    .sources
                    .iter()
                    .position(|s| s.tables.iter().any(|t| t.schema == "shop"))
            {
                self.open_compare(Some((si, Some("shop".into()))));
                self.demo_state = DemoStep::Step(7);
            }
            if matches!(self.demo_state, DemoStep::Step(7..=12)) {
                self.demo_state = self.demo_state.next();
                if self.demo_state == DemoStep::Step(13) {
                    self.demo_state = DemoStep::Ready;
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            return;
        }
        if mode == "keymap" {
            self.keymap_demo();
            return;
        }
        if mode == "format" || mode == "multicursor" {
            self.editor_demo(ctx, &mode);
            return;
        }
        if matches!(
            mode.as_str(),
            "design"
                | "design-alter"
                | "design-relation"
                | "design-nm"
                | "design-code"
                | "design-groups"
                | "migrations"
                | "timeline"
                | "export-migration"
        ) {
            self.design_demo(ctx, &mode);
            return;
        }
        // W2a "terminal" / "terminal-colors": the built-in terminal.
        if mode == "terminal" || mode == "terminal-colors" {
            self.term_demo(&mode);
            return;
        }
        // W1a "highlight": three statements, the caret in the second; its
        // tint + gutter bar show what Cmd+Enter runs (and it is run).
        if mode == "highlight" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                let text = "-- Cmd+Enter runs the tinted statement\n\
                            select id, name, price from menu where price > 80 order by price;\n\n\
                            select m.name, count(o.id) as orders\n  \
                            from menu m\n  \
                            left join orders o on o.menu_id = m.id\n  \
                            group by m.name\n  \
                            order by orders desc\n  \
                            limit 10;\n\n\
                            select count(*) from orders;\n";
                let caret = text.find("left join").unwrap_or(0) + 5;
                let c = &mut self.consoles[self.active];
                c.editor = text.into();
                c.cursor = Some(caret..caret);
                self.execute_at_caret();
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // W1a "confirm": a DELETE without WHERE from the console stops at the
        // confirmation dialog (red linter warning, SQL, source). Nothing runs.
        if mode == "confirm" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                let text = "-- tidy up the test orders\ndelete from orders;\n";
                let caret = text.find("orders;").unwrap_or(0);
                let c = &mut self.consoles[self.active];
                c.editor = text.into();
                c.cursor = Some(caret..caret);
                self.execute_at_caret();
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // W1b "layout": three tables from the explorer beside the console,
        // a query's result in the bottom Results pane, a linter finding in
        // Problems.
        if mode == "layout" {
            if self.demo_state == DemoStep::Start
                && !self.tables().is_empty()
                && self.consoles[self.active].connected
            {
                self.show_log = true;
                for t in ["menu", "orders", "notes"] {
                    self.open_table("public".into(), t.into());
                }
                let text = "select m.name, count(o.id) as orders\n\
                            from menu m\n\
                            left join orders o on o.menu_id = m.id\n\
                            group by m.name\n\
                            order by orders desc;\n\n\
                            -- the linter flags this one (see Problems)\n\
                            delete from orders;\n";
                let c = &mut self.consoles[self.active];
                c.editor = text.into();
                c.cursor = Some(3..3);
                self.execute_at_caret();
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1)
                && self.consoles[self.active]
                    .tabs
                    .iter()
                    .all(|t| t.page.is_some() && !t.running)
                && self.consoles[self.active].pending.is_empty()
            {
                self.focus_console = Some(self.consoles[self.active].uid);
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // W2b "menus:rename": Rename… on public.menu → menus stops at the
        // confirmation dialog (nothing runs).
        if mode == "menus:rename" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                let text = menus::rename_sql(self.sources[0].ds.kind, "public", "menu", "menus");
                self.run_explorer_write(0, text, "Rename table?");
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // W2b "menus[:source|schema|column]": a right-click menu of the
        // explorer held open (see `menus::demo_menu_of`). A few frames pass
        // between steps so the popup has its size before the shot.
        if menus::demo_menu_of(&mode).is_some() {
            let now = ctx.input(|i| i.time);
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.demo_state = DemoStep::Step(1);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(1) && now - self.demo_t0 > 0.6 {
                // The popup has faded in.
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        // W2c "import": the Import window on demo/import-sample.csv → a new
        // table in public, mapping + preview on screen. Nothing is imported.
        if mode == "import" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                let path = std::path::PathBuf::from("demo/import-sample.csv");
                self.open_import(
                    0,
                    import_dialog::ImportInto::NewIn("public".into()),
                    Some(path),
                );
                self.demo_state = DemoStep::Step(1);
                self.demo_t0 = ctx.input(|i| i.time);
            } else if self.demo_state == DemoStep::Step(1)
                && ctx.input(|i| i.time) - self.demo_t0 > 0.6
            {
                // The window has settled on its size.
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        // W2c "find": usages of menu.price across the console, snippets and
        // schema objects (a view and a function in `reports`) in the Find tab.
        // "goto": the palette with a column query.
        // "goto-col": what picking `shop.reviews.body` does — the table opens
        // with the column scrolled into view and its header flashing.
        if mode == "goto-col" {
            let now = ctx.input(|i| i.time);
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.goto_column(0, "shop", "reviews", "body");
                self.demo_state = DemoStep::Step(1);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(1) && now - self.demo_t0 > 0.5 {
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        if mode == "find" || mode == "goto" {
            let now = ctx.input(|i| i.time);
            let routines = self.sources.first().is_some_and(|s| !s.routines.is_empty());
            if self.demo_state == DemoStep::Start
                && !self.tables().is_empty()
                && (routines || now > 6.0)
            {
                if mode == "find" {
                    let text = "-- weekly report\n\
                                select m.name, m.price, sum(o.qty) as sold\n\
                                from menu m\n\
                                join orders o on o.menu_id = m.id\n\
                                group by m.name, m.price\n\
                                order by sold desc;\n\n\
                                update menu set price = price * 1.05 where id = :id;\n";
                    let c = &mut self.consoles[self.active];
                    c.editor = text.into();
                    c.cursor = Some(3..3);
                    self.find_usages(Some("menu".into()), "price".into());
                    self.tool_top_fraction = Some(0.42);
                } else {
                    self.palette.open_with("price");
                }
                self.demo_state = DemoStep::Step(1);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(1)
                && self.find.running.is_none()
                && now - self.demo_t0 > 0.8
            {
                if mode == "find" {
                    self.find.sel = 1;
                }
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        // X2 "settings": the Settings tab at Appearance (theme gallery).
        // "theme-editor": the editor on a copy of DBreak Dark with two
        // edits (one that fails contrast) previewing live. Nothing is saved.
        // X15 C3 "settings-fonts": Appearance scrolled to the font pickers,
        // UI = Geist, editor = JetBrains Mono (in memory, nothing saved).
        if mode == "settings-fonts" && self.demo_state != DemoStep::Start {
            self.settings_fonts_demo(ctx);
            return;
        }
        if matches!(
            mode.as_str(),
            "settings" | "theme-editor" | "settings-fonts"
        ) {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.open_settings(Some(settings_page::Page::Appearance));
                if mode == "settings-fonts" {
                    let mut a = self.themes.appearance;
                    a.ui_face = crate::ui::fonts::UiFace::Geist;
                    a.mono_face = crate::ui::fonts::MonoFace::JetbrainsMono;
                    self.set_appearance(ctx, a);
                    self.settings_page.scroll_to_fonts = true;
                    self.show_log = false;
                    self.tool_collapse = Some(Some(true));
                    self.demo_t0 = ctx.input(|i| i.time);
                    self.demo_state = DemoStep::Step(1);
                    ctx.request_repaint();
                    return;
                }
                if mode == "theme-editor" {
                    self.start_theme_editor();
                    if let Some(ed) = self.settings_page.editor.as_mut() {
                        ed.name = "Night Toast".into();
                        ed.work.ui.accent = Color32::from_rgb(0xF5, 0xB9, 0x7A);
                        ed.work.ui.text_faint = Color32::from_rgb(0x4A, 0x50, 0x60);
                        self.themes.current = ed.work.clone();
                        self.themes.dirty = true;
                    }
                }
                self.show_log = false;
                // The page gets the height; the empty tool window folds.
                self.tool_collapse = Some(Some(true));
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        // X2 "welcome": first run, no data source (PG* ignored), the
        // Welcome tab after a few frames (fonts and logo loaded).
        if mode == "welcome" {
            if self.demo_state == DemoStep::Start && ctx.input(|i| i.time) > 1.0 {
                self.show_log = false;
                self.tool_collapse = Some(Some(true));
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        // X16 "welcome-sample": the Welcome tab's "Try the sample shop" on a
        // first run (the file goes to a temp folder: demo runs never write
        // the workspace), then its first query.
        if mode == "welcome-sample" {
            if self.demo_state == DemoStep::Start && ctx.input(|i| i.time) > 1.0 {
                self.show_log = false;
                self.open_sample_shop();
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1)
                && self.consoles[self.active].connected
                && self
                    .console_source(self.active)
                    .is_some_and(|si| !self.sources[si].tables.is_empty())
            {
                let at = self.consoles[self.active]
                    .editor
                    .find("select")
                    .unwrap_or(0);
                self.consoles[self.active].cursor = Some(at..at);
                self.execute_at_caret();
                self.demo_state = DemoStep::Step(2);
            } else if self.demo_state == DemoStep::Step(2) && self.demo_ready_tab().is_some() {
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        // X2 "cheat-sheet": the ⌘? overlay over the connected shell.
        if mode == "cheat-sheet" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.cheat_sheet = true;
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // Software update window with an offer filled in (no network).
        if mode == "update" {
            if !self.tables().is_empty() {
                self.update_demo();
            }
            return;
        }
        // W1a "about": the About window over the connected shell.
        if mode == "about" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.dialogs.about_open = true;
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // "ddl:<name>": open the DDL tab of a public table.
        if let Some(name) = mode.strip_prefix("ddl:") {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.open_ddl("public", name);
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // "history": a second console in its own transaction, history panel open,
        // a `:name` parameter prompt on screen.
        if mode == "history" {
            self.history_demo(ctx);
            return;
        }
        // V6 "assistant" / "ai-error" / "settings-ai": the chat with canned
        // replies (FakeProvider: no network, no key).
        if matches!(
            mode.as_str(),
            "assistant"
                | "assistant-tools"
                | "assistant-inline"
                | "ai-error"
                | "settings-ai"
                | "settings-privacy"
        ) {
            self.assistant_demo(&mode);
            return;
        }
        // X17: Settings → MCP panel / audit viewer.
        if matches!(
            mode.as_str(),
            "mcp-panel" | "mcp-audit" | "mcp-clients" | "mcp-grant"
        ) {
            self.mcp_panel_demo(&mode);
            return;
        }
        // X10: the agent-CLI demos (fake CLI scripts, never a real one).
        if matches!(
            mode.as_str(),
            "assistant-cli" | "settings-ai-cli" | "assistant-models"
        ) {
            self.cli_demo(&mode);
            return;
        }
        // X9 demos (nothing is written; see `x9_demo`).
        if matches!(
            mode.as_str(),
            "commit-preview"
                | "access-modes"
                | "export-ask"
                | "more-available"
                | "proposal-preview"
        ) {
            self.x9_demo(&mode);
            ctx.request_repaint();
            return;
        }
        // X11 "narrow" / "narrow-table": the Assistant docked right of a
        // narrow console / table leaf (read-only; Fake provider).
        if matches!(mode.as_str(), "narrow" | "narrow-table") {
            self.narrow_demo(&mode);
            ctx.request_repaint();
            return;
        }
        // X6 "fetch-more": public.orders, then Fetch more twice (rows
        // appended under the first page; read-only).
        if mode == "fetch-more" {
            let ready = |app: &Self| {
                app.consoles[app.active]
                    .tabs
                    .last()
                    .is_some_and(|t| t.page.is_some() && !t.running)
            };
            match self.demo_state {
                DemoStep::Start if !self.tables().is_empty() => {
                    self.page_size = 200;
                    self.open_table("public".into(), "orders".into());
                    self.demo_state = DemoStep::Step(1);
                }
                DemoStep::Step(1) | DemoStep::Step(2) if ready(self) => {
                    let i = self.consoles[self.active].tabs.len() - 1;
                    let next = self.consoles[self.active].tabs[i]
                        .page
                        .as_ref()
                        .map_or(0, |p| p.offset + p.rows.len());
                    self.consoles[self.active].tabs[i].append_next = true;
                    self.reload_page(i, next);
                    self.demo_state = if self.demo_state == DemoStep::Step(1) {
                        DemoStep::Step(2)
                    } else {
                        DemoStep::Step(4)
                    };
                }
                DemoStep::Step(4) if ready(self) => {
                    let i = self.consoles[self.active].tabs.len() - 1;
                    let t = &mut self.consoles[self.active].tabs[i];
                    t.scroll_to = Some(590);
                    t.selected = Some((590, 1));
                    self.demo_state = DemoStep::Ready;
                }
                _ => {}
            }
            return;
        }
        // X6 "generator": Generate data… on shop.orders with its parents
        // switched on (window only: nothing is applied).
        if mode == "generator" {
            if self.demo_state == DemoStep::Start
                && let Some(si) = self.console_source(self.active)
                && self.sources[si]
                    .tables
                    .iter()
                    .any(|t| t.schema == "shop" && t.name == "orders")
            {
                self.open_generator(si, "shop", "orders");
                if let Some(g) = self.dialogs.gen_win.as_mut() {
                    for t in &mut g.plan.tables {
                        t.include = true;
                        t.rows = if t.name == "orders" { 200 } else { 50 };
                    }
                    g.plan.batch = 50;
                    g.dirty = true;
                }
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // X9 (4) "index-advice": explain a filtered, sorted read on
        // shop.orders, then Suggest indexes (Fake provider: one kept, one
        // dropped by the pre-check). Nothing is created.
        if mode == "index-advice" {
            const Q: &str = "select id, customer_id, placed_at from shop.orders where status = 'new' order by placed_at desc limit 20";
            match self.demo_state {
                DemoStep::Start if !self.tables().is_empty() => {
                    self.consoles[self.active].editor = Q.into();
                    self.consoles[self.active].cursor = Some(5..5);
                    self.explain_at_caret(false);
                    self.demo_state = DemoStep::Step(1);
                }
                DemoStep::Step(1) => {
                    let c = &self.consoles[self.active];
                    if let Some(i) = c.tabs.iter().position(|t| {
                        t.plan.is_some() && !t.running && t.sql.contains("status = 'new'")
                    }) {
                        self.consoles[self.active].active_tab = i;
                        self.suggest_indexes(i);
                        self.demo_state = DemoStep::Step(2);
                    }
                }
                DemoStep::Step(2)
                    if self
                        .index_advice
                        .as_ref()
                        .is_some_and(|a| a.result.is_some()) =>
                {
                    self.demo_state = DemoStep::Ready;
                }
                _ => {}
            }
            return;
        }
        // X6 "explain-graph": explain analyze a join → Graph view.
        // "explain-compare": pin that plan, explain a filtered variant →
        // Compare. Read-only (EXPLAIN ANALYZE of SELECTs only).
        if mode == "explain-graph" || mode == "explain-compare" {
            const A: &str = "select m.name, count(*) from orders o join menu m on m.id = o.menu_id where o.qty > 1 group by m.name order by 2 desc";
            const B: &str = "select m.name, count(*) from orders o join menu m on m.id = o.menu_id where o.qty > 1 and m.id < 40 group by m.name order by 2 desc";
            // A finished plan tab whose statement contains `needle`.
            let has_plan = |app: &Self, needle: &str| {
                app.consoles[app.active]
                    .tabs
                    .iter()
                    .any(|t| t.plan.is_some() && !t.running && t.sql.contains(needle))
            };
            match self.demo_state {
                DemoStep::Start if !self.tables().is_empty() => {
                    self.consoles[self.active].editor = A.into();
                    self.consoles[self.active].cursor = Some(5..5);
                    self.explain_at_caret(true);
                    self.demo_state = DemoStep::Step(1);
                }
                DemoStep::Step(1) if has_plan(self, "o.qty > 1 group") => {
                    let c = &mut self.consoles[self.active];
                    if mode == "explain-graph" {
                        if let Some(t) = c.tabs.iter_mut().rev().find(|t| t.plan.is_some()) {
                            t.plan_ui.mode = plan_graph::PlanMode::Graph;
                        }
                        self.demo_state = DemoStep::Ready;
                    } else {
                        if let Some(t) = c.tabs.iter().rev().find(|t| t.plan.is_some())
                            && let Some(p) = &t.plan
                        {
                            c.pinned_plan = Some((t.title.clone(), p.clone()));
                        }
                        c.editor = B.into();
                        c.cursor = Some(5..5);
                        self.explain_at_caret(true);
                        self.demo_state = DemoStep::Step(2);
                    }
                }
                DemoStep::Step(2) if has_plan(self, "m.id < 40") => {
                    let c = &mut self.consoles[self.active];
                    if let Some(t) = c.tabs.iter_mut().rev().find(|t| t.plan.is_some()) {
                        t.plan_ui.mode = plan_graph::PlanMode::Compare;
                    }
                    self.demo_state = DemoStep::Ready;
                }
                _ => {}
            }
            return;
        }
        // "plan": explain analyze a join, screenshot the plan tab.
        if mode == "plan" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.consoles[self.active].editor =
                    "select m.name, count(*) from orders o join menu m on m.id = o.menu_id where o.qty > 1 group by m.name order by 2 desc".into();
                self.consoles[self.active].cursor = Some(5..5);
                self.explain_at_caret(true);
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1)
                && self.consoles[self.active]
                    .tabs
                    .last()
                    .is_some_and(|t| t.plan.is_some())
            {
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // "chain": three statements, the second fails → Stop/Retry/Ignore prompt,
        // results shown under the editor.
        if mode == "chain" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.results_in_editor = true;
                self.consoles[self.active].editor =
                    "select id, name, price from menu order by price desc limit 5;\nselect * from no_such_table;\nselect count(*) from orders;".into();
                let st = sql::split(self.flavor(self.active), &self.consoles[self.active].editor);
                self.run_statements(st);
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1)
                && self.consoles[self.active].chain_error.is_some()
            {
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // "palette": the command palette over a loaded schema, filtered to "men".
        if mode == "palette" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.palette.open_with("men");
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1) {
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // X6 "structure": shop.orders on its Structure side with a new
        // column, a comment, an index and a check pending (nothing applied).
        // X14 "structure-pickers": the same tab with the type list of a
        // column open and the new-index / new-FK pickers filled in.
        if mode == "structure" || mode == "structure-pickers" {
            let now = ctx.input(|i| i.time);
            let ci = self.active;
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.open_table("shop".into(), "orders".into());
                self.demo_state = DemoStep::Step(1);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(1)
                && let Some(t) = self.consoles[ci]
                    .tabs
                    .iter_mut()
                    .find(|t| t.page.is_some() && !t.running)
            {
                t.view = structure::View::Structure;
                self.demo_state = DemoStep::Step(2);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(2) && now - self.demo_t0 > 0.6 {
                if let Some(v) = self.consoles[ci]
                    .tabs
                    .iter_mut()
                    .find_map(|t| t.structure.as_mut())
                {
                    if mode == "structure" {
                        structure::demo_edits(v);
                    } else {
                        structure::demo_pickers(v);
                    }
                }
                self.demo_state = DemoStep::Step(4);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(4) && now - self.demo_t0 > 1.0 {
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        // X1 "filter-row": shop.products with three filter-row cells applied
        // on the server (contains, range, comparison).
        // X1 "filter-values": shop.orders, the value picker of `status` open
        // with two values ticked.
        if mode == "filter-row" || mode == "filter-values" {
            let now = ctx.input(|i| i.time);
            let table = if mode == "filter-row" {
                "products"
            } else {
                "orders"
            };
            let ci = self.active;
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.open_table("shop".into(), table.into());
                self.demo_state = DemoStep::Step(1);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(1)
                && let Some(t) = self.consoles[ci]
                    .tabs
                    .iter_mut()
                    .find(|t| t.page.is_some() && !t.running)
            {
                t.filter_row = true;
                if mode == "filter-row" {
                    for (c, v) in [("name", "1"), ("price", "50..100"), ("stock", ">10")] {
                        t.row_text.insert(c.into(), v.into());
                    }
                    t.row_dirty_at = Some(f64::MIN);
                }
                self.demo_state = DemoStep::Step(2);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(2) && now - self.demo_t0 > 1.2 {
                if mode == "filter-values" {
                    let d = self.dialect();
                    if let Some(t) = self.consoles[ci].tabs.iter_mut().find(|t| t.page.is_some()) {
                        let c = t
                            .page
                            .as_ref()
                            .and_then(|pg| pg.columns.iter().position(|x| x.name == "status"))
                            .unwrap_or(0);
                        let at = ctx
                            .data(|dm| {
                                dm.get_temp::<egui::Rect>(
                                    grid::filter_cell_id(t.uid, c).with("funnel"),
                                )
                            })
                            .map_or(egui::pos2(700.0, 200.0), |r| r.left_bottom());
                        let mut vp = table::ValuePick::new("status".into(), at, "", false);
                        vp.chosen.insert(Some("paid".into()));
                        vp.chosen.insert(Some("shipped".into()));
                        vp.age = 3;
                        let sql = table::value_pick_sql(t, d, "status");
                        let uid = t.uid;
                        t.value_pick = Some(vp);
                        if let Some(sql) = sql {
                            self.send_aux(ci, sql, navigate::Aux::ValuePick { uid });
                        }
                    }
                }
                self.demo_state = DemoStep::Step(4);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(4) && now - self.demo_t0 > 1.0 {
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        // X1 "aggregate": shop.products with `name` pinned and a price × stock
        // range selected: the status bar shows COUNT / SUM / AVG / MIN / MAX /
        // MEDIAN. X1 "paste-rows": four spreadsheet rows with a header pasted
        // as staged new rows (never submitted).
        if mode == "aggregate" || mode == "paste-rows" {
            let now = ctx.input(|i| i.time);
            let ci = self.active;
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.open_table("shop".into(), "products".into());
                self.demo_state = DemoStep::Step(1);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(1)
                && let Some(ti) = self.consoles[ci]
                    .tabs
                    .iter()
                    .position(|t| t.page.is_some() && !t.running)
            {
                let si = self.console_source(ci);
                let t = &mut self.consoles[ci].tabs[ti];
                let col = |t: &ResultTab, name: &str| {
                    t.page
                        .as_ref()
                        .and_then(|pg| pg.columns.iter().position(|x| x.name == name))
                        .unwrap_or(0)
                };
                if mode == "aggregate" {
                    let key = t.prefs_key();
                    self.grid_prefs
                        .tables
                        .entry(key)
                        .or_default()
                        .pinned
                        .push("name".into());
                    t.selected = Some((0, col(t, "price")));
                    t.sel_end = Some((11, col(t, "stock")));
                } else {
                    t.selected = Some((2, col(t, "name")));
                    let text = "sku\tname\tprice\tstock\n\
                                SKU-901\tOat latte\t95.00\t12\n\
                                SKU-902\tMatcha cloud\t110.00\t8\n\
                                SKU-903\tButter croissant\t65.00\t30\n\
                                SKU-904\tThai tea toast\t55.00\t\n";
                    paste_rows(
                        t,
                        sources::cols_in(&self.sources, si),
                        &shell::ColPrefs::default(),
                        text,
                    );
                    t.selected =
                        Some((t.page.as_ref().map_or(0, |p| p.rows.len()), col(t, "name")));
                    t.sel_end = None;
                }
                self.focus_result = Some(t.uid);
                self.demo_state = DemoStep::Step(2);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(2) && now - self.demo_t0 > 1.2 {
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        // X1 "suggest-join": the FK join condition offered right after ON.
        if mode == "suggest-join" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                let text =
                    "select o.id, c.name, o.status\nfrom shop.orders o\njoin shop.customers c on ";
                self.consoles[self.active].editor = text.into();
                self.consoles[self.active].cursor = Some(text.len()..text.len());
                self.demo_force_complete = true;
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1)
                && self.consoles[self.active].completion.is_some()
            {
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        // X1 "suggest-where": shop.orders open, `status = ` typed in the WHERE
        // bar, the popup listing the column's real values.
        if mode == "suggest-where" {
            let now = ctx.input(|i| i.time);
            let key = |s: &Self| {
                (
                    s.consoles[s.active].source.clone(),
                    "shop".to_owned(),
                    "orders".to_owned(),
                    "status".to_owned(),
                )
            };
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.open_table("shop".into(), "orders".into());
                self.demo_state = DemoStep::Step(1);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(1) {
                let ci = self.active;
                if let Some(t) = self.consoles[ci].tabs.iter_mut().find(|t| t.page.is_some()) {
                    t.filter_open = true;
                    if let Source::Table { filter, .. } = &mut t.source {
                        *filter = "status = ".into();
                    }
                    let id = table::where_input_id(t.uid);
                    let mut st = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
                    st.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                        egui::text::CCursor::new(9),
                    )));
                    st.store(ctx, id);
                    ctx.memory_mut(|m| m.request_focus(id));
                    self.want_values(Some(("shop".into(), "orders".into(), "status".into())));
                    self.demo_state = DemoStep::Step(2);
                    self.demo_t0 = now;
                }
            } else if self.demo_state == DemoStep::Step(2)
                && (self.values.cache.contains_key(&key(self)) || now - self.demo_t0 > 3.0)
            {
                let ci = self.active;
                let si = self.console_source(ci);
                let flavor = self.flavor(ci);
                let cache = &self.values.cache;
                let source = self.consoles[ci].source.clone();
                let values = |s: &str, t: &str, c: &str| {
                    cache
                        .get(&(source.clone(), s.to_owned(), t.to_owned(), c.to_owned()))
                        .cloned()
                        .unwrap_or_default()
                };
                if let Some(si) = si {
                    let src = &self.sources[si];
                    let cat = crate::suggest::Catalog {
                        tables: &src.tables,
                        enums: &src.enums,
                        keywords: self.dialect().keywords(),
                        flavor,
                        values: &values,
                        recent: &[],
                    };
                    let sug = crate::suggest::suggest_where(
                        "shop",
                        "orders",
                        "status = ",
                        9,
                        &cat,
                        false,
                    )
                    .map(crate::ui::suggest_popup::State::new);
                    if let Some(t) = self.consoles[ci].tabs.iter_mut().find(|t| t.page.is_some()) {
                        t.where_suggest = sug;
                        ctx.memory_mut(|m| m.request_focus(table::where_input_id(t.uid)));
                    }
                }
                self.demo_state = DemoStep::Step(4);
                self.demo_t0 = now;
            } else if self.demo_state == DemoStep::Step(4) {
                if let Some(t) = self.consoles[self.active]
                    .tabs
                    .iter()
                    .find(|t| t.page.is_some())
                {
                    ctx.memory_mut(|m| m.request_focus(table::where_input_id(t.uid)));
                }
                if now - self.demo_t0 > 0.5 {
                    self.demo_state = DemoStep::Ready;
                }
            }
            ctx.request_repaint();
            return;
        }
        // "complete": type `select m. from menu m` and open the popup after `m.`.
        if mode == "complete" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.consoles[self.active].editor =
                    "select m. from menu m join orders o on o.menu_id = m.id".into();
                self.consoles[self.active].cursor = Some(9..9);
                self.demo_force_complete = true;
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1)
                && self.consoles[self.active].completion.is_some()
            {
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // V5: a SQLite source, `select * from orders` run, its ERD beside it.
        if mode == "sqlite" {
            let Some(si) = self.console_source(self.active) else {
                return;
            };
            if self.demo_state == DemoStep::Start
                && !self.sources[si].tables.is_empty()
                && self.consoles[self.active].connected
            {
                self.show_log = false;
                self.execute_at_caret();
                let id = self.sources[si].ds.id.clone();
                self.open_erd(
                    &id,
                    erd::Scope::Schema("main".into()),
                    crate::ui::canvas::Mode::Diagram,
                    Some("main.orders".into()),
                );
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1)
                && self.demo_ready_tab().is_some()
                && self.erd.views.last().is_some_and(erd::ErdView::settled)
            {
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // V5: a MySQL source, a table open, then the EXPLAIN plan of a join.
        if mode == "mysql" {
            let Some(si) = self.console_source(self.active) else {
                return;
            };
            if self.demo_state == DemoStep::Start
                && !self.sources[si].tables.is_empty()
                && self.consoles[self.active].connected
            {
                self.show_log = false;
                let schema = self.sources[si].ds.database.clone();
                self.open_table(schema, "orders".into());
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1) && self.demo_ready_tab().is_some() {
                self.consoles[self.active].cursor = Some(5..5);
                self.explain_at_caret(false);
                self.demo_state = DemoStep::Step(2);
            } else if self.demo_state == DemoStep::Step(2)
                && self.consoles[self.active]
                    .tabs
                    .last()
                    .is_some_and(|t| t.plan.is_some())
            {
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // V5: one source per engine in the explorer, each with its icon.
        if mode == "engines" {
            let all = self.sources.len() >= 3
                && self.sources.iter().all(|s| !s.tables.is_empty() || s.saved);
            if self.demo_state == DemoStep::Start && all && self.consoles[self.active].connected {
                self.show_log = false;
                self.execute_at_caret();
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1) && self.demo_ready_tab().is_some() {
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // V3: two data sources (dev + prod, same demo DB), a console bound to dev.
        if mode == "sources" {
            let both = self.sources.len() >= 2 && self.sources.iter().all(|s| !s.tables.is_empty());
            if self.demo_state == DemoStep::Start && both && self.consoles[self.active].connected {
                self.execute_at_caret();
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1) && self.demo_ready_tab().is_some() {
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // V3: a console bound to the prod source refuses an UPDATE.
        if mode == "readonly" {
            if self.demo_state == DemoStep::Start && self.consoles[self.active].connected {
                self.consoles[self.active].editor =
                    "update menu set price = price * 1.1\nwhere category = 'drinks';\n".into();
                self.consoles[self.active].cursor = Some(3..3);
                self.execute_at_caret();
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1)
                && self.consoles[self.active].guard_block.is_some()
            {
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // V3 smoke test: refuse, allow writes, re-run (the server session
        // must have left read-only mode). Touches no rows.
        if mode == "readonly-allow" {
            if self.demo_state == DemoStep::Start && self.consoles[self.active].connected {
                self.consoles[self.active].editor =
                    "update menu set price = price where id = -1".into();
                self.execute_at_caret();
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1)
                && self.consoles[self.active].guard_block.is_some()
            {
                if let Some(si) = self.console_source(self.active) {
                    self.guard_confirm = Some((
                        self.sources[si].ds.id.clone(),
                        Some(self.consoles[self.active].uid),
                    ));
                }
                self.demo_state = DemoStep::Step(2);
            } else if self.demo_state == DemoStep::Step(2) && self.guard_confirm.is_some() {
                // Press the dialog's button: same path as a click.
                if let Some((id, uid)) = self.guard_confirm.take()
                    && let Some(si) = self.src_index(&id)
                {
                    self.allow_writes_and_rerun(si, uid);
                }
            } else if self.demo_state == DemoStep::Step(2)
                && self.consoles[self.active]
                    .tabs
                    .last()
                    .is_some_and(|t| t.affected.is_some() || t.error.is_some())
            {
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // V3: the connection editor with a finished "Test connection".
        if mode == "editor" {
            if self.demo_state == DemoStep::Start && self.dialogs.source_editor.is_some() {
                self.start_test();
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1)
                && self
                    .dialogs
                    .source_editor
                    .as_ref()
                    .is_some_and(|e| matches!(e.test, sources::TestState::Done(_)))
            {
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // X6b: the New data source window (password choice, default Ask)
        // and the password prompt over the env source. Nothing is saved.
        if mode == "source-new" {
            if self.demo_state == DemoStep::Start {
                self.open_editor_new();
                if let Some(e) = self.dialogs.source_editor.as_mut() {
                    e.draft.name = "staging".into();
                    e.draft.host = "db.internal".into();
                    e.draft.user = "app".into();
                    e.draft.database = "shop".into();
                }
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // X15 "connections": the status bar's connection popup over three
        // sessions of the PG* source: the console with a result, the
        // explorer, and a second console closed while idle (its idle limit is
        // 2 s in this demo). Read-only.
        if mode == "connections" {
            self.connections_demo(ctx);
            return;
        }
        // X15 C1 "databases": the PG* source as a server source showing only
        // `breakfast` (the filter in memory, nothing saved); the explorer's
        // "(N hidden)" hint and the databases popup under the badge.
        // Read-only.
        if mode == "databases" {
            self.databases_demo(ctx);
            return;
        }
        // X15 C2 "workspaces": the top bar's workspace chip menu over four
        // workspaces made under `$TMPDIR/dbreak-demo-ws/` (never the real
        // config dir), this window on `client-a`; opened by a real click
        // the demo injects. Nothing is switched or renamed.
        if mode == "workspaces" {
            self.workspaces_demo(ctx);
            return;
        }
        // X15 "tabs" / "tab-menu" / "explorer-rail": three consoles, one
        // pinned and two coloured, a result in the pinned one; "tab-menu"
        // right-clicks the pinned tab, "explorer-rail" folds the explorer.
        // Read-only (no workspace dir in demo runs, nothing is saved).
        if matches!(mode.as_str(), "tabs" | "tab-menu" | "explorer-rail") {
            self.tabs_demo(ctx, &mode);
            return;
        }
        // X18 "explorer-folders": four saved sources in memory (never
        // written: demo runs have no workspace folder) in two folders and
        // the root; "scratch" is caught mid-drag by injected pointer
        // events, the drop line under "shop-prod". Read-only.
        if mode == "explorer-folders" {
            self.folders_demo(ctx);
            return;
        }
        // X18 "explorer-pick": the PG* source shows `public` (without
        // `notes`) and `shop` only (the choice in memory, nothing saved);
        // the row's "(N hidden)" hint and the Show in the explorer popup
        // under it. Read-only.
        if mode == "explorer-pick" {
            self.pick_demo(ctx);
            return;
        }
        // X13 "explorer-selection": public.menu opened from the explorer is
        // the selection (its schema open, Follow the active tab on), the
        // tree has the keyboard focus. Read-only.
        if mode == "explorer-selection" {
            if self.demo_state == DemoStep::Start
                && self.consoles[self.active].connected
                && !self.tables().is_empty()
            {
                self.show_log = false;
                self.open_table("public".into(), "menu".into());
                let src = self.consoles[self.active].source.clone();
                self.locate_table(&src, "public", "menu");
                self.tree.locate = true;
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1) && self.demo_ready_tab().is_some() {
                self.ctx.memory_mut(|m| m.request_focus(sources::tree_id()));
                self.demo_state = DemoStep::Step(7);
            } else if matches!(self.demo_state, DemoStep::Step(7..=10)) {
                // A few frames for the focus and the scroll to settle.
                self.demo_state = self.demo_state.next();
                if self.demo_state == DemoStep::Step(11) {
                    self.demo_state = DemoStep::Ready;
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            return;
        }
        // X12 "server-source": the PG* source saved without a database lists
        // the server's databases; `breakfast` is opened (schemas → tables)
        // and a console bound to it runs its query. Read-only.
        if mode == "server-source" {
            if self.demo_state == DemoStep::Start
                && let Some(si) = self.sources.iter().position(|s| s.is_server())
                && matches!(self.sources[si].databases, Some(Ok(_)))
            {
                self.show_log = false;
                let ci = self.open_database(si, "breakfast");
                let id = self.sources[ci].ds.id.clone();
                let server = self.sources[si].ds.id.clone();
                self.tree
                    .set_open(sources::NodeKey::Database(server, "breakfast".into()), true);
                self.bind_console(self.active, &id);
                self.demo_state = DemoStep::Step(1);
            } else if self.demo_state == DemoStep::Step(1)
                && self.consoles[self.active].connected
                && self
                    .console_source(self.active)
                    .is_some_and(|i| !self.sources[i].tables.is_empty())
            {
                self.execute_at_caret();
                self.demo_state = DemoStep::Step(2);
            } else if self.demo_state == DemoStep::Step(2) && self.demo_ready_tab().is_some() {
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // X12 C "source-browse": Edit of the PG* source with the database
        // cleared, Browse… clicked: the server's databases in the list under
        // the field (read-only session; nothing saved).
        if mode == "source-browse" {
            match self.demo_state {
                DemoStep::Start => {
                    if self.sources.is_empty() {
                        self.demo_state = DemoStep::Ready;
                        return;
                    }
                    self.open_editor(0);
                    if let Some(e) = self.dialogs.source_editor.as_mut() {
                        e.draft.database.clear();
                    }
                    self.start_browse();
                    self.demo_state = DemoStep::Step(10);
                }
                DemoStep::Step(n) => {
                    let open = self
                        .dialogs
                        .source_editor
                        .as_ref()
                        .is_some_and(|e| !e.browsing());
                    // A few frames after the list arrived (or failed).
                    self.demo_state = if !open {
                        DemoStep::Step(10)
                    } else if n < 14 {
                        DemoStep::Step(n + 1)
                    } else {
                        DemoStep::Ready
                    };
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
                DemoStep::Ready => {}
            }
            return;
        }
        // X12 "source-errors": the New data source window after a Save
        // click with the host and user left empty and a bad port: inline
        // errors, focus on Host. X12 C: a URL that does not parse (said
        // under the URL line) and the name of the PG* source (a warning).
        // Nothing is saved.
        if mode == "source-errors" {
            if self.demo_state == DemoStep::Start {
                let taken = self
                    .sources
                    .first()
                    .map_or_else(|| "staging".to_owned(), |s| s.ds.name.clone());
                self.open_editor_new();
                if let Some(e) = self.dialogs.source_editor.as_mut() {
                    e.url = "postgres://staging.internal:54x".into();
                    e.apply_url();
                    e.draft.name = taken;
                    e.draft.host.clear();
                    e.port = "5432x".into();
                    e.draft.user.clear();
                    e.draft.database.clear();
                    e.check_all();
                }
                self.demo_state = DemoStep::Step(10);
            } else if let DemoStep::Step(n) = self.demo_state {
                // A few frames for the rows to settle (the first frame
                // wraps the messages narrow).
                self.demo_state = if n < 14 {
                    DemoStep::Step(n + 1)
                } else {
                    DemoStep::Ready
                };
                ctx.request_repaint();
            }
            return;
        }
        // X9 "source-ssh": the New data source window with an SSH tunnel
        // through the system ssh client (an ~/.ssh/config alias). Nothing
        // connects or is saved.
        if mode == "source-ssh" {
            if self.demo_state == DemoStep::Start {
                self.open_editor_new();
                if let Some(e) = self.dialogs.source_editor.as_mut() {
                    e.draft.name = "orders-prod".into();
                    e.draft.host = "10.0.4.12".into();
                    e.draft.user = "app".into();
                    e.draft.database = "orders".into();
                    e.use_ssh = true;
                    e.ssh.mode = crate::workspace::SshMode::System;
                    e.ssh.host = "bastion".into();
                    e.ssh.user = String::new();
                }
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // X9 "duckdb-file": demo/data/cafe-sales.csv + cafe-menu.parquet
        // opened as tables of an in-memory DuckDB source, a join run on
        // them (read-only; the files are only read).
        if mode == "duckdb-file" {
            match self.demo_state {
                DemoStep::Start => {
                    let dir = std::env::current_dir()
                        .unwrap_or_default()
                        .join("demo/data");
                    self.open_data_files(vec![
                        dir.join("cafe-sales.csv"),
                        dir.join("cafe-menu.parquet"),
                    ]);
                    self.demo_state = DemoStep::Step(1);
                }
                DemoStep::Step(1) => {
                    let Some(si) = self.console_source(self.active) else {
                        return;
                    };
                    if self.sources[si].tables.len() >= 2 && self.consoles[self.active].connected {
                        self.show_log = false;
                        let c = &mut self.consoles[self.active];
                        c.editor = "-- two files, one query: no import, no server\n\
                                    select m.name, m.kind, sum(s.qty) as sold,\n       \
                                    sum(s.qty * s.unit_price) as revenue\n\
                                    from cafe_sales s\n\
                                    join cafe_menu m on m.id = s.menu_id\n\
                                    group by all\n\
                                    order by revenue desc;\n"
                            .into();
                        c.cursor = Some(60..60);
                        self.execute_at_caret();
                        self.demo_state = DemoStep::Step(2);
                    }
                }
                DemoStep::Step(2) if self.demo_ready_tab().is_some() => {
                    self.demo_state = DemoStep::Ready
                }
                _ => {}
            }
            ctx.request_repaint();
            return;
        }
        // X8 "source-command": the New data source window with the
        // password command of an RDS IAM source (nothing runs or is saved).
        if mode == "source-command" {
            if self.demo_state == DemoStep::Start {
                self.open_editor_new();
                if let Some(e) = self.dialogs.source_editor.as_mut() {
                    e.draft.name = "orders-rds".into();
                    e.draft.host = "orders.cluster-abc123.ap-southeast-1.rds.amazonaws.com".into();
                    e.draft.user = "app_iam".into();
                    e.draft.database = "orders".into();
                    e.draft.ssl = crate::workspace::SslMode::VerifyFull;
                    e.pw_kind = crate::workspace::PwKind::Command;
                    e.pw_cmd = "aws rds generate-db-auth-token --hostname %HOSTNAME% --port %PORT% --username %USERNAME% --region ap-southeast-1".into();
                }
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // X8 "import-preview": Import connections over the DBeaver fixture
        // (never the owner's files; nothing is imported).
        if mode == "import-preview" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                self.open_settings(Some(settings_page::Page::DataSources));
                self.dialogs.conn_import = Some(security::ConnImport {
                    app: crate::connimport::App::DBeaver,
                    path: "crates/dbreak-config/tests/fixtures/dbeaver/data-sources.json".into(),
                    rows: Vec::new(),
                    error: None,
                    found: vec!["fixture".into()],
                });
                self.load_conn_import();
                self.show_log = false;
                self.tool_collapse = Some(Some(true));
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        // X8 "settings-security": Settings → Security with a master-password
        // file that does not exist yet (a fresh temp path) and the "Set a
        // master password" prompt; nothing is written.
        if mode == "settings-security" {
            if self.demo_state == DemoStep::Start && !self.tables().is_empty() {
                // Under target/ (git-ignored); never written by the demo.
                let path = std::path::Path::new("target")
                    .join(format!("dbreak-demo-secrets-{}", std::process::id()))
                    .join(crate::secrets::SECRETS_FILE);
                let mut s = Secrets::with_backend(crate::secrets::Backend::File, Some(path));
                for src in &self.sources {
                    if let Some(pw) = self.secrets.peek(&src.ds.id) {
                        s.remember(&src.ds.id, pw);
                    }
                }
                self.secrets = s;
                self.open_settings(Some(settings_page::Page::Security));
                self.open_master_prompt(String::new());
                if let Some(pr) = self.dialogs.pw_prompt.as_mut() {
                    pr.password = "correct horse".into();
                    pr.confirm = "correct horse".into();
                }
                self.show_log = false;
                self.tool_collapse = Some(Some(true));
                self.demo_state = DemoStep::Ready;
            }
            ctx.request_repaint();
            return;
        }
        if mode == "password-prompt" {
            if self.demo_state == DemoStep::Start && !self.sources.is_empty() {
                let si = 0;
                self.sources[si].ds.password_mode = crate::workspace::PasswordMode::Ask;
                let id = self.sources[si].ds.id.clone();
                self.secrets.forget(&id);
                self.open_password_prompt(si);
                self.demo_state = DemoStep::Ready;
            }
            return;
        }
        // W4b data navigation demos (see `navigate::nav_demo`).
        if matches!(mode.as_str(), "fk-nav" | "related" | "colstats") {
            self.nav_demo(&mode);
            return;
        }
        // W4b chart demos (see `chart::chart_demo`).
        if matches!(mode.as_str(), "chart" | "ask-result") {
            self.chart_demo(&mode);
            return;
        }
        // W4b cell editor demos (see `cell_editors::editors_demo`).
        if matches!(mode.as_str(), "editors" | "json-tree" | "pinned") {
            self.editors_demo(&mode);
            return;
        }
        // V2 data-table demos (see `v2_demo`).
        if matches!(
            mode.as_str(),
            "sort"
                | "newrow"
                | "transpose"
                | "record"
                | "viewer"
                | "viewer-image"
                | "filter"
                | "export"
                | "fk"
        ) {
            self.v2_demo(&mode);
            return;
        }
        // Cleanup round "find-in-result": public.menu from the explorer with
        // the WHERE box and an empty Find-in-result bar (its placeholder)
        // one above the other, to compare how their text sits.
        if mode == "find-in-result" {
            let loaded = |app: &Self| {
                app.consoles[app.active]
                    .tabs
                    .last()
                    .is_some_and(|t| t.page.is_some() && !t.running)
            };
            match self.demo_state {
                DemoStep::Start if !self.tables().is_empty() => {
                    self.open_table("public".into(), "menu".into());
                    self.demo_state = DemoStep::Step(1);
                }
                DemoStep::Step(1) if loaded(self) => {
                    let i = self.consoles[self.active].tabs.len() - 1;
                    let t = &mut self.consoles[self.active].tabs[i];
                    if let Source::Table { filter, .. } = &mut t.source {
                        *filter = "id < 40".into();
                    }
                    t.filter_open = true;
                    t.find = Some(table::Find::default());
                    self.load(i, None);
                    self.demo_state = DemoStep::Step(2);
                }
                DemoStep::Step(2) if loaded(self) => self.demo_state = DemoStep::Ready,
                _ => {}
            }
            return;
        }
        // "table:<name>": open the table from the explorer (OFFSET/LIMIT paging),
        // filter, sort, then jump to the last page.
        if let Some(name) = mode.strip_prefix("table:") {
            match self.demo_state {
                DemoStep::Start if !self.tables().is_empty() => {
                    self.open_table("public".into(), name.to_owned());
                    self.demo_state = DemoStep::Step(1);
                }
                DemoStep::Step(1)
                    if self.consoles[self.active]
                        .tabs
                        .last()
                        .is_some_and(|t| t.page.is_some() && !t.running) =>
                {
                    let i = self.consoles[self.active].tabs.len() - 1;
                    if let Source::Table { order, filter, .. } =
                        &mut self.consoles[self.active].tabs[i].source
                    {
                        *order = vec![("price".into(), false)];
                        *filter = "calories is not null".into();
                    }
                    self.load(i, None);
                    self.demo_state = DemoStep::Step(2);
                }
                DemoStep::Step(2)
                    if self.consoles[self.active]
                        .tabs
                        .last()
                        .is_some_and(|t| t.page.is_some() && !t.running) =>
                {
                    self.demo_state = DemoStep::Ready;
                }
                _ => {}
            }
            return;
        }
        if self.demo_state != DemoStep::Start {
            return;
        }
        if !self.consoles[self.active]
            .tabs
            .get(tab)
            .is_some_and(|t| t.editable())
        {
            return;
        }
        let si = self.console_source(self.active);
        let t = &mut self.consoles[self.active].tabs[tab];
        let page = t.page.as_ref().expect("page");
        if page.rows.len() < 3 {
            return;
        }
        let price = page.columns.iter().position(|c| c.name == "price");
        let name = page.columns.iter().position(|c| c.name == "name");
        let last = page.rows.len() - 1;
        if let Some(c) = price {
            set_cell(t, 0, c, Some("99.50".into()));
            if last > 0 {
                set_cell(t, last - 1, c, Some("1.25".into()));
            }
        }
        if let Some(c) = name {
            set_cell(t, 1, c, Some("เมนูที่แก้แล้ว".into()));
        }
        // Delete the last loaded row (the demo DB keeps unreferenced rows there).
        delete_row(t, last);
        insert_row(t, sources::cols_in(&self.sources, si));
        t.editing = None;
        let new_row = t.page.as_ref().map(|p| p.rows.len()).unwrap_or(0);
        if let Some(c) = name {
            set_cell(t, new_row, c, Some("ทดสอบ R2".into()));
        }
        if let Some(c) = price {
            set_cell(t, new_row, c, Some("12.5".into()));
        }
        t.selected = Some((0, price.unwrap_or(0)));
        let d = db::dialect(si.map(|i| self.sources[i].ds.kind).unwrap_or_default());
        let preview = match build_dml(t, d) {
            Ok(d) => d
                .into_iter()
                .map(|d| d.preview)
                .collect::<Vec<_>>()
                .join("\n"),
            Err(e) => e,
        };
        self.consoles[self.active].tabs[tab].preview = Some(preview);
        self.demo_state = DemoStep::Step(1);
        if mode == "submit" {
            self.submit_checked(tab, true, None);
            self.demo_state = DemoStep::Step(2);
        }
    }

    /// X9 demos. `commit-preview`: three edits staged on public.menu, then
    /// the commit preview with the DELETE unchecked (nothing is sent).
    /// `access-modes`: Settings → Data sources with the mode per source.
    /// `export-ask`: public.orders (200 of many rows loaded), Export → Whole
    /// result → the "export about N rows ≈ size?" question.
    /// `more-available`: a 10,000,000-row generate_series cut at 500 rows.
    /// `proposal-preview`: an AI proposal (one index, one UPDATE) queued in
    /// the memory store and opened for review; nothing is applied.
    /// X11: the toolbars of a narrow dock leaf next to the docked
    /// Assistant. `narrow`: a console with a streamed result under the
    /// editor (shoot with `DBREAK_RESULTS=inline`) while the Assistant
    /// answers a question (Fake provider). `narrow-table`: public.orders
    /// from the explorer (LIMIT chip, Data | Structure, pager) with the
    /// filter bar open. Nothing is written.
    fn narrow_demo(&mut self, mode: &str) {
        let reply_done =
            |a: &Assistant| a.job.is_none() && a.messages.last().is_some_and(|m| m.sql.is_some());
        match (mode, self.demo_state) {
            ("narrow", DemoStep::Start)
                if !self.tables().is_empty() && self.consoles[self.active].connected =>
            {
                self.show_assistant = true;
                self.tool_collapse = Some(Some(true));
                let c = &mut self.consoles[self.active];
                c.editor =
                    "-- every order, newest first\nselect * from orders order by id desc;\n".into();
                c.cursor = Some(40..40);
                self.execute_at_caret();
                self.ai_send(
                    "Top 5 menu items by quantity sold in the last 7 days, with revenue".into(),
                );
                self.demo_state = DemoStep::Step(1);
            }
            ("narrow", DemoStep::Step(1))
                if self.demo_ready_tab().is_some() && reply_done(&self.assistant) =>
            {
                self.demo_state = DemoStep::Ready;
            }
            ("narrow-table", DemoStep::Start) if !self.tables().is_empty() => {
                self.show_assistant = true;
                self.tool_collapse = Some(Some(true));
                self.open_table("public".into(), "orders".into());
                self.demo_state = DemoStep::Step(1);
            }
            ("narrow-table", DemoStep::Step(1)) => {
                if let Some(i) = self.demo_ready_tab() {
                    let t = &mut self.consoles[self.active].tabs[i];
                    t.filter_open = true;
                    t.selected = Some((2, 1));
                    self.demo_state = DemoStep::Ready;
                }
            }
            _ => {}
        }
    }

    fn x9_demo(&mut self, mode: &str) {
        let ready = |app: &Self| {
            app.consoles[app.active]
                .tabs
                .last()
                .is_some_and(|t| t.page.is_some() && !t.running)
        };
        let last = |app: &Self| app.consoles[app.active].tabs.len().saturating_sub(1);
        match (mode, self.demo_state) {
            ("access-modes", DemoStep::Start) if !self.tables().is_empty() => {
                self.open_settings(Some(settings_page::Page::DataSources));
                self.show_log = false;
                self.tool_collapse = Some(Some(true));
                self.demo_state = DemoStep::Ready;
            }
            ("more-available", DemoStep::Start) if self.consoles[self.active].connected => {
                let c = &mut self.consoles[self.active];
                c.editor = "-- ten million rows: DBreak reads the first page and stops\n\
                            select n, md5(n::text) as hash\n\
                            from generate_series(1, 10000000) as n;\n"
                    .into();
                c.cursor = Some(70..70);
                self.execute_at_caret();
                self.demo_state = DemoStep::Step(1);
            }
            ("more-available", DemoStep::Step(1)) if self.demo_ready_tab().is_some() => {
                self.demo_state = DemoStep::Ready
            }
            ("proposal-preview", DemoStep::Start) if !self.tables().is_empty() => {
                let Some(si) = self.console_source(self.active) else {
                    return;
                };
                let src = &self.sources[si];
                let stmts = vec![
                    "create index orders_status_placed_idx on shop.orders (status, placed_at)"
                        .to_owned(),
                    "update shop.orders set status = 'cancelled' where status = 'new' and placed_at < now() - interval '30 days'"
                        .to_owned(),
                ];
                let r = crate::mcp::proposals::classify(
                    db::dialect(src.ds.kind),
                    src.ds.access(),
                    &stmts,
                )
                .and_then(|st| {
                    self.proposals.submit(
                        &src.ds.name,
                        st,
                        "Orders stuck in 'new' for more than 30 days were never paid: cancel them. \
                         The index makes the status filter on the dashboard cheap.",
                        "claude-code (MCP)",
                    )
                });
                match r {
                    Ok(p) => {
                        self.tool_collapse = Some(Some(true));
                        self.open_proposals(Some(p.id));
                        self.demo_state = DemoStep::Step(1);
                    }
                    Err(e) => {
                        self.log(format!("demo: {e}"), true);
                        self.demo_state = DemoStep::Ready;
                    }
                }
            }
            ("proposal-preview", DemoStep::Step(1))
                if self.proposals_ui.selected.as_ref().is_some_and(|id| {
                    self.proposals_ui.estimates.contains_key(&(id.clone(), 1))
                }) =>
            {
                self.toasts.clear();
                self.demo_state = DemoStep::Ready;
            }
            ("commit-preview" | "export-ask", DemoStep::Start) if !self.tables().is_empty() => {
                self.page_size = 200;
                let table = if mode == "export-ask" {
                    "orders"
                } else {
                    "menu"
                };
                self.open_table("public".into(), table.into());
                self.demo_state = DemoStep::Step(1);
            }
            ("commit-preview", DemoStep::Step(1))
                if ready(self) && self.consoles[self.active].tabs[last(self)].pk.is_some() =>
            {
                let i = last(self);
                let t = &mut self.consoles[self.active].tabs[i];
                let page = t.page.as_ref().expect("page");
                let price = page.columns.iter().position(|c| c.name == "price");
                let name = page.columns.iter().position(|c| c.name == "name");
                let end = page.rows.len().saturating_sub(1);
                if let Some(c) = price {
                    set_cell(t, 0, c, Some("99.50".into()));
                }
                if let Some(c) = name {
                    set_cell(t, 1, c, Some("ข้าวไข่เจียว".into()));
                }
                delete_row(t, end);
                self.submit_checked(i, false, None);
                if let Some(cp) = self.dialogs.commit_preview.as_mut()
                    && let Some(d) = cp
                        .items
                        .iter_mut()
                        .find(|it| matches!(it.origin, Origin::Delete(_)))
                {
                    d.on = false;
                }
                self.demo_state = DemoStep::Ready;
            }
            ("export-ask", DemoStep::Step(1)) if ready(self) => {
                let i = last(self);
                let uid = self.consoles[self.active].tabs[i].uid;
                let mut dlg = export_dialog::ExportDialog::new(uid);
                dlg.scope = export_dialog::Scope::Whole;
                let ci = self.active;
                self.begin_export_ask(ci, i, &mut dlg, &export::Format::Csv, true);
                self.dialogs.export_dlg = Some(dlg);
                self.demo_state = DemoStep::Step(2);
            }
            ("export-ask", DemoStep::Step(2))
                if self
                    .dialogs
                    .export_dlg
                    .as_ref()
                    .and_then(|d| d.ask.as_ref())
                    .is_some_and(|a| a.estimate.is_some()) =>
            {
                self.demo_state = DemoStep::Ready;
            }
            _ => {}
        }
    }

    /// X15 C2 "workspaces" (see `run_demo`).
    fn workspaces_demo(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        match self.demo_state {
            DemoStep::Start if self.consoles[self.active].connected => {
                let root = std::env::temp_dir().join("dbreak-demo-ws");
                std::fs::remove_dir_all(&root).log_debug("demo: no old workspace dir");
                for n in ["default", "client-a", "shop-staging", "analytics"] {
                    if let Err(e) = wsp::create_workspace(&root, n) {
                        self.log(format!("demo: {e}"), true);
                    }
                }
                for n in ["analytics", "shop-staging", "client-a"] {
                    wsp::touch_recent(&root, n);
                }
                self.ws_root = Some(root);
                self.ws_name = "client-a".into();
                self.show_log = false;
                self.demo_t0 = now;
                self.demo_state = DemoStep::Step(1);
            }
            DemoStep::Step(1) if now - self.demo_t0 > 0.4 => {
                if let Some(r) = ctx.data(|d| d.get_temp::<egui::Rect>(workspaces::chip_id())) {
                    let pos = r.center();
                    self.demo_input.push(egui::Event::PointerMoved(pos));
                    self.demo_input.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    });
                    self.demo_state = DemoStep::Step(2);
                }
            }
            DemoStep::Step(2) => {
                if let Some(r) = ctx.data(|d| d.get_temp::<egui::Rect>(workspaces::chip_id())) {
                    self.demo_input.push(egui::Event::PointerButton {
                        pos: r.center(),
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    });
                }
                self.demo_t0 = now;
                self.demo_state = DemoStep::Step(3);
            }
            DemoStep::Step(3) if now - self.demo_t0 > 0.6 => {
                self.demo_state = DemoStep::Ready;
            }
            _ => {}
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// X15 C3 "settings-fonts" after the page opened: a real click on the
    /// editor font picker so its list shows (see `run_demo`).
    fn settings_fonts_demo(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        let rect = ctx.data(|d| d.get_temp::<egui::Rect>(settings_page::mono_combo_id()));
        match self.demo_state {
            DemoStep::Step(1) if now - self.demo_t0 > 0.4 => {
                if let Some(r) = rect {
                    let pos = r.center();
                    self.demo_input.push(egui::Event::PointerMoved(pos));
                    self.demo_input.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    });
                    self.demo_state = DemoStep::Step(2);
                }
            }
            DemoStep::Step(2) => {
                if let Some(r) = rect {
                    self.demo_input.push(egui::Event::PointerButton {
                        pos: r.center(),
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    });
                }
                self.demo_t0 = now;
                self.demo_state = DemoStep::Step(3);
            }
            DemoStep::Step(3) if now - self.demo_t0 > 0.6 => {
                self.demo_state = DemoStep::Ready;
            }
            _ => {}
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// X18 "explorer-pick" (see `run_demo`).
    fn pick_demo(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        match self.demo_state {
            DemoStep::Start
                if self.consoles[self.active].connected && !self.tables().is_empty() =>
            {
                self.show_log = false;
                let Some(si) = self.console_source(self.active) else {
                    return;
                };
                let listed: Vec<(String, String)> = self.sources[si]
                    .tables
                    .iter()
                    .map(|t| (t.schema.clone(), t.name.clone()))
                    .collect();
                let pairs: Vec<(&str, &str)> = listed
                    .iter()
                    .map(|(s, n)| (s.as_str(), n.as_str()))
                    .collect();
                let shown = wsp::Shown::from_ticks(
                    &pairs,
                    |s| s == "public" || s == "shop",
                    |s, n| !(s == "public" && n == "notes"),
                );
                self.sources[si].ds.set_shown(None, shown);
                self.demo_t0 = now;
                self.demo_state = DemoStep::Step(1);
            }
            DemoStep::Step(1) if now - self.demo_t0 > 0.3 => {
                let Some(si) = self.console_source(self.active) else {
                    return;
                };
                let id = self.sources[si].ds.id.clone();
                if let Some(r) = ctx.data(|d| d.get_temp::<egui::Rect>(sources::show_hint_id(&id)))
                {
                    self.open_show_picker(si, r.left_bottom());
                    if let Some(p) = self.dialogs.show_picker.as_mut() {
                        p.open.insert((None, "shop".into()));
                    }
                    self.demo_t0 = now;
                    self.demo_state = DemoStep::Step(2);
                }
            }
            DemoStep::Step(2) if now - self.demo_t0 > 0.4 => {
                self.demo_state = DemoStep::Ready;
            }
            _ => {}
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// X18 "explorer-folders" (see `run_demo`).
    fn folders_demo(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        let row = |ctx: &egui::Context, want: &sources::DropRow| {
            let (area, rows) = ctx.data(|d| {
                d.get_temp::<(egui::Rect, Vec<(f32, f32, sources::DropRow)>)>(sources::drops_id())
            })?;
            let (t, b, _) = rows.into_iter().find(|(_, _, r)| r == want)?;
            Some(egui::Rect::from_x_y_ranges(
                area.left()..=area.right(),
                t..=b,
            ))
        };
        let press = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        match self.demo_state {
            DemoStep::Start => {
                self.show_log = false;
                let add = |app: &mut Self,
                           id: &str,
                           kind: wsp::Kind,
                           group: Group,
                           folder: Option<&str>| {
                    let ds = DataSource {
                        id: id.into(),
                        name: id.into(),
                        kind,
                        group,
                        database: "shop".into(),
                        folder: folder.map(str::to_owned),
                        ..Default::default()
                    };
                    app.sources.push(SourceState::new(ds, true, &app.ctx));
                };
                add(
                    self,
                    "shop-prod",
                    wsp::Kind::Postgres,
                    Group::Prod,
                    Some("Client A"),
                );
                add(
                    self,
                    "shop-staging",
                    wsp::Kind::Postgres,
                    Group::Staging,
                    Some("Client A"),
                );
                add(
                    self,
                    "recipes",
                    wsp::Kind::Mysql,
                    Group::Dev,
                    Some("side project"),
                );
                add(self, "scratch", wsp::Kind::Postgres, Group::None, None);
                self.folders = vec!["Client A".into(), "side project".into()];
                self.tree.sel = Some(sources::NodeKey::Source("shop-staging".into()));
                self.demo_t0 = now;
                self.demo_state = DemoStep::Step(1);
            }
            DemoStep::Step(1) if now - self.demo_t0 > 0.5 => {
                if let Some(r) = row(ctx, &sources::DropRow::Source("scratch".into())) {
                    let at = egui::pos2(r.left() + 90.0, r.center().y);
                    self.demo_input.push(egui::Event::PointerMoved(at));
                    self.demo_input.push(press(at, true));
                    self.demo_t0 = now;
                    self.demo_state = DemoStep::Step(2);
                }
            }
            DemoStep::Step(2) if now - self.demo_t0 > 0.2 => {
                if let (Some(from), Some(to)) = (
                    row(ctx, &sources::DropRow::Source("scratch".into())),
                    row(ctx, &sources::DropRow::Source("shop-prod".into())),
                ) {
                    let a = egui::pos2(from.left() + 90.0, from.center().y);
                    let b = egui::pos2(to.left() + 90.0, to.bottom() - 4.0);
                    for k in 1..=4 {
                        self.demo_input
                            .push(egui::Event::PointerMoved(a + (b - a) * (k as f32 / 4.0)));
                    }
                    self.demo_t0 = now;
                    self.demo_state = DemoStep::Step(4);
                }
            }
            DemoStep::Step(4) if now - self.demo_t0 > 0.5 => {
                self.demo_state = DemoStep::Ready;
            }
            _ => {}
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// X15 C1 "databases" (see `run_demo`).
    fn databases_demo(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        let si = self.sources.iter().position(|s| s.is_server());
        match (self.demo_state, si) {
            (DemoStep::Start, Some(si)) => {
                let Some(Ok(listed)) = &self.sources[si].databases else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    return;
                };
                let keep: BTreeSet<String> = listed
                    .iter()
                    .map(|d| d.name.clone())
                    .filter(|d| d == "breakfast")
                    .collect();
                self.show_log = false;
                let id = self.sources[si].ds.id.clone();
                self.apply_db_filter(&id, &keep);
                self.tree.set_open(sources::NodeKey::Source(id), true);
                self.demo_t0 = now;
                self.demo_state = DemoStep::Step(1);
            }
            (DemoStep::Step(1), Some(si)) if now - self.demo_t0 > 0.3 => {
                let id = self.sources[si].ds.id.clone();
                if let Some(r) = ctx.data(|d| d.get_temp::<egui::Rect>(sources::badge_id(&id))) {
                    self.open_db_picker(si, r.left_bottom());
                    self.demo_t0 = now;
                    self.demo_state = DemoStep::Step(2);
                }
            }
            (DemoStep::Step(2), _) if now - self.demo_t0 > 0.4 => {
                self.demo_state = DemoStep::Ready;
            }
            _ => {}
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// X15 "connections" (see `run_demo`).
    fn connections_demo(&mut self, ctx: &egui::Context) {
        match self.demo_state {
            DemoStep::Start
                if self.consoles[self.active].connected && !self.tables().is_empty() =>
            {
                let c = &mut self.consoles[self.active];
                c.editor =
                    "select id, name, price from menu where price > 80 order by price;\n".into();
                c.cursor = Some(0..0);
                self.execute_at_caret();
                let src = self.consoles[self.active].source.clone();
                self.new_console_bound(&src);
                self.demo_state = DemoStep::Step(1);
            }
            DemoStep::Step(1) if self.consoles[self.active].connected => {
                let c = &mut self.consoles[self.active];
                c.editor = "select count(*) from orders;\n".into();
                c.cursor = Some(0..0);
                self.execute_at_caret();
                self.demo_state = DemoStep::Step(2);
            }
            DemoStep::Step(2)
                if self.demo_ready_tab().is_some()
                    && self.consoles[self.active].db.info().link == db::Link::Idle =>
            {
                // console_2 stays active: the status bar shows its idle dot.
                self.dialogs.connections = Some(connections::ConnPopup {
                    anchor: ctx.content_rect().right_bottom(),
                    opened_at: ctx.input(|i| i.time),
                    note: None,
                });
                self.demo_state = DemoStep::Step(3);
            }
            DemoStep::Step(3..=8) => {
                // A few frames for the popup to sit over the status bar.
                self.demo_state = self.demo_state.next();
                if self.demo_state == DemoStep::Step(9) {
                    self.demo_state = DemoStep::Ready;
                }
            }
            _ => {}
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// X15 "tabs" / "tab-menu" / "explorer-rail" (see `run_demo`).
    fn tabs_demo(&mut self, ctx: &egui::Context, mode: &str) {
        let now = ctx.input(|i| i.time);
        match self.demo_state {
            DemoStep::Start
                if self.consoles[self.active].connected && !self.tables().is_empty() =>
            {
                self.show_log = false;
                let src = self.consoles[self.active].source.clone();
                let c = &mut self.consoles[self.active];
                c.name = "scratch".into();
                c.editor = "-- notes for the menu review\n".into();
                self.new_console_bound(&src);
                let c = &mut self.consoles[self.active];
                c.name = "prices".into();
                c.editor = "select name, price from menu where price > 80;\n".into();
                let prices = c.uid;
                self.new_console_bound(&src);
                let c = &mut self.consoles[self.active];
                c.name = "orders".into();
                c.editor =
                    "select id, name, price\n  from menu\n order by price desc\n limit 12;\n"
                        .into();
                c.cursor = Some(0..0);
                let orders = c.uid;
                self.tabs.set_pinned(Tab::Console(orders), true);
                self.tabs
                    .set_color(Tab::Console(orders), Some(tabs::TabColor::Green));
                self.tabs
                    .set_color(Tab::Console(prices), Some(tabs::TabColor::Blue));
                if mode == "explorer-rail" {
                    self.tree.rail = true;
                }
                self.demo_state = DemoStep::Step(4);
            }
            DemoStep::Step(4) if self.consoles[self.active].connected => {
                self.execute_at_caret();
                self.demo_state = DemoStep::Step(5);
            }
            DemoStep::Step(5) if self.demo_ready_tab().is_some() => {
                self.demo_t0 = now;
                self.demo_state = DemoStep::Step(6);
            }
            DemoStep::Step(6) if now - self.demo_t0 > 0.4 => {
                let orders = Tab::Console(self.consoles[self.active].uid);
                match self.tabs.rects.get(&orders) {
                    Some(r) if mode == "tab-menu" => {
                        // A real right-click on the pinned tab: egui_dock
                        // opens its context menu (`tab_menu`).
                        let pos = r.center();
                        self.demo_input.push(egui::Event::PointerMoved(pos));
                        self.demo_input.push(egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Secondary,
                            pressed: true,
                            modifiers: Modifiers::NONE,
                        });
                        self.demo_state = DemoStep::Step(7);
                    }
                    Some(_) => {
                        self.demo_t0 = now;
                        self.demo_state = DemoStep::Step(8);
                    }
                    None => {}
                }
            }
            DemoStep::Step(7) => {
                if let Some(r) = self
                    .tabs
                    .rects
                    .get(&Tab::Console(self.consoles[self.active].uid))
                {
                    self.demo_input.push(egui::Event::PointerButton {
                        pos: r.center(),
                        button: egui::PointerButton::Secondary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    });
                }
                self.demo_t0 = now;
                self.demo_state = DemoStep::Step(8);
            }
            // The menu has faded in / the layout has settled.
            DemoStep::Step(8) if now - self.demo_t0 > 0.6 => {
                self.demo_state = DemoStep::Ready;
            }
            _ => {}
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }

    /// The last result of the active console, once its page is in.
    pub(super) fn demo_ready_tab(&self) -> Option<usize> {
        let c = &self.consoles[self.active];
        let i = c.tabs.len().checked_sub(1)?;
        let t = &c.tabs[i];
        (t.page.is_some() && !t.running && c.pending.is_empty()).then_some(i)
    }

    pub(super) fn demo_col(&self, tab: usize, name: &str) -> usize {
        self.consoles[self.active].tabs[tab]
            .page
            .as_ref()
            .and_then(|p| p.columns.iter().position(|c| c.name == name))
            .unwrap_or(0)
    }

    /// Scripted V2 screens: `Start` → open/run, `Step(1)` → act on the
    /// loaded page, `Step(2)` → wait for a second response, `Ready` → shoot.
    pub(super) fn v2_demo(&mut self, mode: &str) {
        if self.demo_state == DemoStep::Start {
            if self.tables().is_empty() || !self.consoles[self.active].connected {
                return;
            }
            match mode {
                "sort" => {
                    self.consoles[self.active].editor = "select * from orders".into();
                    self.execute_at_caret();
                }
                "fk" => {
                    self.consoles[self.active].editor =
                        "select * from menu where id < 40 order by id".into();
                    self.execute_at_caret();
                }
                "viewer-image" => {
                    let hex: String = include_bytes!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../../docs/logo-mark.png"
                    ))
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                    self.consoles[self.active].editor = format!(
                        "select 1 as id, 'DBreak logo' as name, '\\x{hex}'::bytea as photo"
                    );
                    self.execute_at_caret();
                    // Keep the huge literal out of the editor shot.
                    self.consoles[self.active].editor =
                        "select 1 as id, 'DBreak logo' as name, '\\x89504e47…'::bytea as photo"
                            .into();
                }
                _ => {
                    self.open_table("public".into(), "menu".into());
                    // W1b: a table-only shot; fold the empty tool window.
                    if matches!(mode, "transpose" | "record") {
                        self.tool_collapse = Some(Some(true));
                    }
                }
            }
            self.demo_state = DemoStep::Step(1);
            return;
        }
        let Some(tab) = self.demo_ready_tab() else {
            return;
        };
        let ci = self.active;
        let si = self.console_source(ci);
        if self.demo_state == DemoStep::Step(1) {
            let tags = self.demo_col(tab, "tags");
            let name = self.demo_col(tab, "name");
            let note = self.demo_col(tab, "note");
            let qty = self.demo_col(tab, "qty");
            let menu_id = self.demo_col(tab, "menu_id");
            let photo = self.demo_col(tab, "photo");
            let uid = self.consoles[ci].tabs[tab].uid;
            self.focus_result = Some(uid);
            let mut state = DemoStep::Ready;
            {
                let t = &mut self.consoles[ci].tabs[tab];
                match mode {
                    "sort" => {
                        // A staged edit first: it must follow its row.
                        set_cell(t, 0, note, Some("extra napkins".into()));
                        t.sort = vec![
                            view::SortKey {
                                col: qty,
                                asc: false,
                            },
                            view::SortKey {
                                col: menu_id,
                                asc: true,
                            },
                        ];
                        t.selected = Some((0, note));
                        t.scroll_to = Some(0);
                    }
                    "newrow" => {
                        t.selected = Some((3, name));
                        insert_row(t, sources::cols_in(&self.sources, si));
                    }
                    "transpose" => {
                        // W1b: the whole page transposed, sorted and filtered
                        // on the server; a staged edit follows after the reload.
                        if let Source::Table { order, .. } = &mut t.source {
                            *order = vec![("price".into(), false)];
                        }
                        t.chips = vec![view::Chip {
                            col: "calories".into(),
                            op: view::Op::Ge,
                            value: "300".into(),
                        }];
                        t.transpose = true;
                        state = DemoStep::Step(2);
                    }
                    "record" => {
                        // W1b Record view: one row as column | value.
                        t.selected = Some((4, name));
                        set_cell(t, 4, name, Some("ข้าวผัดอเมริกัน".into()));
                        t.record_view = true;
                    }
                    "viewer" => {
                        t.selected = Some((1, tags));
                        grid::open_viewer(t, 1, tags);
                    }
                    "viewer-image" => {
                        grid::open_viewer(t, 0, photo);
                    }
                    "filter" => {
                        if let Source::Table { filter, .. } = &mut t.source {
                            *filter = "price > 50".into();
                        }
                        t.chips = vec![
                            view::Chip {
                                col: "calories".into(),
                                op: view::Op::Ge,
                                value: "300".into(),
                            },
                            view::Chip {
                                col: "name".into(),
                                op: view::Op::Contains,
                                value: "เมนู 4".into(),
                            },
                        ];
                        state = DemoStep::Step(2);
                    }
                    "export" => state = DemoStep::Step(2),
                    "fk" => {
                        // id = 8 is referenced by orders: the submit fails.
                        if let Some(r) = t.page.as_ref().and_then(|p| {
                            p.rows
                                .iter()
                                .position(|row| row.get(0).as_deref() == Some("8"))
                        }) {
                            delete_row(t, r);
                            t.selected = Some((r, name));
                            t.scroll_to = Some(r);
                        }
                        state = DemoStep::Step(2);
                    }
                    _ => {}
                }
            }
            match mode {
                "filter" | "transpose" => self.load(tab, Some(0)),
                "export" => {
                    // W1a: the Export window over the table, CSV with options.
                    let uid = self.consoles[self.active].tabs[tab].uid;
                    self.open_export_dialog(uid);
                    if let Some(d) = &mut self.dialogs.export_dlg {
                        d.delimiter = ";".into();
                        d.opts.null_as = "NULL".into();
                    }
                }
                "fk" => self.submit_checked(tab, true, None),
                _ => {}
            }
            self.demo_state = state;
            return;
        }
        if self.demo_state == DemoStep::Step(4) {
            // One frame for the find jump to scroll.
            self.demo_state = DemoStep::Ready;
            return;
        }
        if self.demo_state == DemoStep::Step(2) {
            let t = &mut self.consoles[ci].tabs[tab];
            match mode {
                "filter" => {
                    t.find = Some(table::Find {
                        text: "เมนู 45".into(),
                        current: 2,
                        focus: false,
                        jump: true,
                    });
                    self.demo_state = DemoStep::Step(4);
                }
                "export" => self.demo_state = DemoStep::Ready,
                "transpose" => {
                    let name = self.demo_col(tab, "name");
                    let t = &mut self.consoles[ci].tabs[tab];
                    set_cell(t, 2, name, Some("ข้าวไข่เจียว".into()));
                    t.selected = Some((2, name));
                    self.demo_state = DemoStep::Ready;
                }
                "fk" if t.banner.is_some() => {
                    if let Some(b) = &mut t.banner {
                        b.open = true;
                    }
                    self.demo_state = DemoStep::Ready;
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shot table and the app agree on the mode names, both ways.
    #[test]
    fn xtask_shot_table_matches_the_modes() {
        let table = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../xtask/src/main.rs"
        ));
        let mut in_table = Vec::new();
        for (i, _) in table.match_indices("s(") {
            let before = table[..i].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue; // `args(`, `paths(`, …
            }
            // `s("mode", …)`, also when rustfmt breaks the line after `s(`.
            let rest = table[i + 2..].trim_start();
            let Some(rest) = rest.strip_prefix('"') else {
                continue;
            };
            let Some(end) = rest.find('"') else { continue };
            let mode = &rest[..end];
            if !mode.is_empty() {
                in_table.push(mode);
            }
        }
        assert!(in_table.len() > 50, "shot table not found");
        for m in &in_table {
            assert!(known(m), "xtask runs unknown demo mode {m:?}");
        }
        for m in MODES {
            assert!(in_table.contains(m), "demo mode {m:?} has no shot in xtask");
        }
        assert!(!known("no-such-mode"));
    }
}
