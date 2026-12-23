//! Screenshot capture at the end of a demo run.

use super::*;

impl DBreakApp {
    pub(super) fn maybe_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot_path.clone() else {
            return;
        };
        let ready = match self.demo.as_deref() {
            // stage: shot once the edits are staged; submit: once the page reloaded.
            Some("stage") => self.demo_state == DemoStep::Step(1),
            Some(m)
                if m.starts_with("table:")
                    || m.starts_with("ddl:")
                    || m == "complete"
                    || m == "history"
                    || m == "plan"
                    || m == "explain-graph"
                    || m == "explain-compare"
                    || m == "generator"
                    || m == "fetch-more"
                    || m == "chain"
                    || m == "palette"
                    || [
                        "sort",
                        "newrow",
                        "transpose",
                        "record",
                        "viewer",
                        "viewer-image",
                        "filter",
                        "export",
                        "fk",
                        "sources",
                        "readonly",
                        "readonly-allow",
                        "editor",
                        "source-new",
                        "source-errors",
                        "source-browse",
                        "server-source",
                        "password-prompt",
                        "source-command",
                        "source-ssh",
                        "duckdb-file",
                        "import-preview",
                        "settings-security",
                        "mcp-panel",
                        "mcp-audit",
                        "mcp-clients",
                        "mcp-grant",
                        "erd",
                        "erd-light",
                        "erd-focus",
                        "erd-path",
                        "erd-present",
                        "narrow-erd",
                        "graph",
                        "sqlite",
                        "mysql",
                        "engines",
                        "assistant",
                        "assistant-tools",
                        "assistant-cli",
                        "settings-ai-cli",
                        "assistant-models",
                        "assistant-inline",
                        "index-advice",
                        "ai-error",
                        "settings-ai",
                        "settings-privacy",
                        "settings",
                        "theme-editor",
                        "welcome",
                        "welcome-sample",
                        "cheat-sheet",
                        "about",
                        "update",
                        "confirm",
                        "layout",
                        "terminal",
                        "terminal-colors",
                        "menus",
                        "menus:table",
                        "menus:source",
                        "menus:schema",
                        "menus:column",
                        "menus:rename",
                        "import",
                        "find",
                        "goto",
                        "goto-col",
                        "suggest-where",
                        "suggest-join",
                        "filter-row",
                        "filter-values",
                        "structure",
                        "structure-pickers",
                        "aggregate",
                        "paste-rows",
                        "design",
                        "design-alter",
                        "design-relation",
                        "design-nm",
                        "design-code",
                        "design-groups",
                        "migrations",
                        "timeline",
                        "export-migration",
                        "compare",
                        "compare-window",
                        "format",
                        "multicursor",
                        "keymap",
                        "fk-nav",
                        "related",
                        "colstats",
                        "editors",
                        "json-tree",
                        "pinned",
                        "chart",
                        "ask-result",
                        "commit-preview",
                        "access-modes",
                        "export-ask",
                        "more-available",
                        "proposal-preview",
                        "narrow",
                        "narrow-table",
                        "connections",
                        "databases",
                        "workspaces",
                        "settings-fonts",
                        "tabs",
                        "tab-menu",
                        "explorer-rail",
                        "explorer-folders",
                        "explorer-pick",
                    ]
                    .contains(&m) =>
            {
                self.demo_state == DemoStep::Ready
            }
            Some("submit") => {
                self.demo_state == DemoStep::Step(2)
                    && self.consoles[self.active].tabs.iter().any(|t| {
                        !t.running
                            && t.pending.is_empty()
                            && t.page.is_some()
                            && !self.consoles[self.active].pending.contains_key(&0)
                    })
                    && self.consoles[self.active].pending.is_empty()
            }
            _ => {
                self.consoles[self.active]
                    .tabs
                    .iter()
                    .any(|t| t.page.is_some() || t.error.is_some())
                    || (self.demo.is_none() && ctx.input(|i| i.time) > 4.0)
            }
        };
        if !ready {
            // Idle apps do not repaint; keep checking.
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        if ready && !self.screenshot_requested {
            self.screenshot_requested = true;
            let ctx2 = ctx.clone();
            ctx.request_screenshot(move |image| {
                let [w, h] = image.resolution();
                let rgba: Vec<u8> = image.as_raw().to_vec();
                match image::save_buffer(&path, &rgba, w as u32, h as u32, image::ColorType::Rgba8)
                {
                    Ok(()) => tracing::info!("screenshot saved to {path}"),
                    Err(e) => tracing::error!("screenshot failed: {e}"),
                }
                ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx2.request_repaint();
            });
        }
    }
}
