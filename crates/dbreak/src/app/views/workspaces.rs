//! X15 (C2): the workspace chip in the top bar. A click opens a menu of
//! every workspace (most recently opened first): another one's row opens a
//! submenu, Open here (replaces this window) or Open in new window,
//! New workspace…, Rename… (this
//! window's workspace) and Open folder. The recent order is the shared
//! `recent-workspaces.json` at the config root; the window title is
//! "DBreak — <workspace>" (plain "DBreak" for `default`).

use egui::{Frame, Margin, Stroke};

use super::*;
use crate::workspace as wsp;

/// The window title for workspace `ws`.
pub(crate) fn window_title(ws: &str) -> String {
    if ws == wsp::DEFAULT_WORKSPACE {
        "DBreak".to_owned()
    } else {
        format!("DBreak — {ws}")
    }
}

/// Where the chip was drawn last (egui temp data; the `workspaces` demo
/// clicks it).
pub(super) fn chip_id() -> egui::Id {
    egui::Id::unique("top_bar.workspace_chip")
}

/// What the chip's menu asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WsAct {
    /// Open workspace `.0` in a new window (this one stays).
    OpenNew(String),
    /// Open workspace `.0` here: a new window on it, this one closes.
    OpenHere(String),
    New,
    Rename,
    OpenFolder,
}

/// The Rename… window: the new name being typed.
#[derive(Clone, Debug, Default)]
pub(super) struct RenameWs {
    pub name: String,
    /// The last refusal (taken / invalid name, a file system error).
    pub error: Option<String>,
}

impl DBreakApp {
    /// The top bar chip: this window's workspace; click → the menu.
    pub(super) fn workspace_chip(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let chip = Frame::new()
            .fill(p.surface2)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(S2 as i8 + 2, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = S1;
                    ui.label(RichText::new(icon::FOLDER_SIMPLE).color(p.text_dim));
                    ui.label(RichText::new(&self.ws_name).size(12.5));
                    ui.label(
                        RichText::new(icon::CARET_DOWN)
                            .size(11.0)
                            .color(p.text_faint),
                    );
                });
            })
            .response
            .interact(Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(
                "workspace: its own data sources, layout and queries\n\
                 click: switch, new, rename",
            );
        let label = format!("workspace {}", self.ws_name);
        chip.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        ui.ctx().data_mut(|d| d.insert_temp(chip_id(), chip.rect));
        let mut act: Option<WsAct> = None;
        egui::Popup::menu(&chip).show(|ui| {
            ui.set_min_width(260.0);
            ui.set_max_width(300.0);
            act = self.workspace_menu(ui);
        });
        if let Some(a) = act {
            let ctx = ui.ctx().clone();
            self.workspace_act(&ctx, a);
        }
    }

    /// With several windows open, the one used last is the workspace the
    /// next plain start opens: a window that gains focus goes first in the
    /// recent list (persisting runs only; `ws_root` is `None` otherwise).
    pub(super) fn track_last_workspace(&self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.focused);
        let was = ctx.data_mut(|d| {
            let slot = d.get_temp_mut_or(egui::Id::unique("ws_window_focused"), focused);
            std::mem::replace(slot, focused)
        });
        if focused
            && !was
            && let Some(root) = &self.ws_root
        {
            wsp::touch_recent(root, &self.ws_name);
        }
    }

    /// The chip's menu (also drawn by tests on its own).
    pub(super) fn workspace_menu(&self, ui: &mut egui::Ui) -> Option<WsAct> {
        let p = pal(ui);
        let mut act = None;
        ui.label(
            RichText::new("WORKSPACES")
                .size(FS_SMALL)
                .color(p.text_faint),
        );
        for name in self.workspaces() {
            if name == self.ws_name {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::CHECK).color(p.accent_text));
                    ui.label(RichText::new(&name).strong());
                    ui.label(
                        RichText::new("this window")
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                });
                continue;
            }
            // The whole row opens a submenu with both ways to open it:
            // replace this window, or a window of its own beside it.
            ui.menu_button(format!("{}  {name}", icon::FOLDER_SIMPLE), |ui| {
                if ui
                    .button(format!("{}  Open here", icon::ARROW_SQUARE_IN))
                    .on_hover_text(format!("{name} replaces {} in this window", self.ws_name))
                    .clicked()
                {
                    act = Some(WsAct::OpenHere(name.clone()));
                }
                if ui
                    .button(format!("{}  Open in new window", icon::ARROW_SQUARE_OUT))
                    .on_hover_text(format!("{} stays open in this window", self.ws_name))
                    .clicked()
                {
                    act = Some(WsAct::OpenNew(name.clone()));
                }
            });
        }
        ui.separator();
        if ui
            .button(format!("{}  New workspace…", icon::FOLDER_SIMPLE_PLUS))
            .clicked()
        {
            act = Some(WsAct::New);
        }
        let can_rename = self.ws_name != wsp::DEFAULT_WORKSPACE && self.ws_root.is_some();
        let r = ui.add_enabled(
            can_rename,
            egui::Button::new(format!("{}  Rename {}…", icon::PENCIL_SIMPLE, self.ws_name)),
        );
        let r = if self.ws_name == wsp::DEFAULT_WORKSPACE {
            r.on_disabled_hover_text("the default workspace keeps its name")
        } else {
            r.on_disabled_hover_text("nothing on disk to rename in this run")
        };
        if r.clicked() {
            act = Some(WsAct::Rename);
        }
        if ui
            .add_enabled(
                self.ws_dir.is_some(),
                egui::Button::new(format!("{}  Open folder", icon::FOLDER_OPEN)),
            )
            .on_hover_text("the workspace's files: workspace.toml, layout, queries/")
            .clicked()
        {
            act = Some(WsAct::OpenFolder);
        }
        act
    }

    pub(super) fn workspace_act(&mut self, ctx: &egui::Context, a: WsAct) {
        match a {
            WsAct::OpenNew(name) => self.switch_workspace(ctx, &name, true),
            WsAct::OpenHere(name) => self.switch_workspace(ctx, &name, false),
            WsAct::New => self.new_workspace = Some(String::new()),
            WsAct::Rename => {
                self.rename_ws = Some(RenameWs {
                    name: self.ws_name.clone(),
                    error: None,
                });
            }
            WsAct::OpenFolder => {
                if let Some(dir) = self.ws_dir.clone() {
                    match open_folder(&dir) {
                        Ok(()) => self.log(format!("opened {}", dir.display()), false),
                        Err(e) => self.log(format!("could not open the folder: {e}"), true),
                    }
                }
            }
        }
    }

    /// Rename this window's workspace to `to`: its files are written first,
    /// the directory moves, the app follows it (title, recent list).
    pub(super) fn rename_this_workspace(
        &mut self,
        ctx: &egui::Context,
        to: &str,
    ) -> Result<(), String> {
        let Some(root) = self.ws_root.clone() else {
            return Err("nothing on disk to rename in this run".into());
        };
        self.autosave_consoles(ctx, true);
        self.save_workspace_if_changed();
        let from = self.ws_name.clone();
        let dir = match wsp::rename_workspace(&root, &from, to) {
            Ok(d) => d,
            Err(e) => {
                let e = e.to_string();
                // X15 review R12: not a problem of the name typed.
                if e.contains("another DBreak window") {
                    self.notify(ToastKind::Error, &e);
                }
                return Err(e);
            }
        };
        if let Some(lock) = &mut self.ws_lock {
            lock.moved_to(&dir);
        }
        self.ws_name = to.to_owned();
        self.ws_dir = Some(dir);
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(window_title(to)));
        self.log(format!("workspace {from} renamed to {to}"), false);
        Ok(())
    }

    /// The Rename… window.
    pub(super) fn rename_workspace_window(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.rename_ws.take() else {
            return;
        };
        let mut open = true;
        let mut go = false;
        let problem = self
            .ws_root
            .as_deref()
            .and_then(|r| wsp::new_name_problem(r, dlg.name.trim()))
            .filter(|_| dlg.name.trim() != self.ws_name);
        egui::Window::new(format!("{}  Rename workspace", icon::PENCIL_SIMPLE))
            .id(egui::Id::unique("rename_workspace"))
            .fade_in(false)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let p = pal(ui);
                let r = ui.add(
                    egui::TextEdit::singleline(&mut dlg.name)
                        .hint_text(w::hint("client-a"))
                        .desired_width(260.0),
                );
                r.request_focus();
                if let Some(e) = problem.as_ref().or(dlg.error.as_ref()) {
                    ui.label(RichText::new(e).size(FS_SMALL).color(p.danger));
                } else {
                    ui.label(
                        RichText::new("renames its folder; other windows keep their workspaces")
                            .size(FS_SMALL)
                            .color(p.text_faint),
                    );
                }
                ui.add_space(S2);
                let ok = problem.is_none() && dlg.name.trim() != self.ws_name;
                if w::primary_button(ui, ok, icon::CHECK, "Rename").clicked()
                    || (ok && r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
                {
                    go = true;
                }
            });
        if go {
            let to = dlg.name.trim().to_owned();
            match self.rename_this_workspace(ctx, &to) {
                Ok(()) => return,
                Err(e) => dlg.error = Some(e),
            }
        }
        if open && !ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.rename_ws = Some(dlg);
        }
    }
}

/// Show `dir` in the file manager.
pub(super) fn open_folder(dir: &std::path::Path) -> std::io::Result<()> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program)
        .arg(dir)
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    fn scratch_root(name: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("dbreak-app-ws-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        for n in ["default", "client-a", "shop", "analytics"] {
            wsp::create_workspace(&root, n).unwrap();
        }
        wsp::touch_recent(&root, "analytics");
        wsp::touch_recent(&root, "shop");
        root
    }

    fn app_on(ctx: &egui::Context, root: &std::path::Path, ws: &str) -> DBreakApp {
        let mut a = DBreakApp::new_with(ctx, ws.into(), true, false);
        a.ws_root = Some(root.to_path_buf());
        a.ws_dir = Some(wsp::workspace_dir(root, ws));
        a.ws_lock = Some(wsp::WorkspaceLock::take(&wsp::workspace_dir(root, ws)));
        a
    }

    #[test]
    fn the_title_names_every_workspace_but_default() {
        assert_eq!(window_title("default"), "DBreak");
        assert_eq!(window_title("client-a"), "DBreak — client-a");
    }

    /// Through real frames: the chip opens the menu with the workspaces in
    /// recent order (this one marked), and Rename… renames this window's
    /// workspace on disk; a taken name is refused in the window.
    #[test]
    fn the_chip_menu_lists_by_recent_and_renames_this_workspace() {
        let root = scratch_root("chip");
        let root2 = root.clone();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            // egui_dock's split handle has no accessible name (not ours).
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| app_on(ui.ctx(), &root2, "shop"));
                    a.shell(ui);
                    a.rename_workspace_window(ui.ctx());
                },
                None,
            );
        h.run_steps(3);
        h.get_by_label("workspace shop").click();
        h.run_steps(3);
        h.get_by_label("this window");
        let order: Vec<String> = h.state().as_ref().unwrap().workspaces();
        assert_eq!(order, ["shop", "analytics", "client-a", "default"]);
        h.get_by_label_contains("Rename shop").click();
        h.run_steps(3);
        assert!(h.state().as_ref().unwrap().rename_ws.is_some());
        // A taken name: said under the field, nothing renamed.
        h.state_mut()
            .as_mut()
            .unwrap()
            .rename_ws
            .as_mut()
            .unwrap()
            .name = "client-a".into();
        h.run_steps(2);
        h.get_by_label("a workspace named client-a exists");
        h.state_mut()
            .as_mut()
            .unwrap()
            .rename_ws
            .as_mut()
            .unwrap()
            .name = "shop-2026".into();
        h.run_steps(2);
        h.get_by_label(&format!("{}  Rename", icon::CHECK)).click();
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        assert!(a.rename_ws.is_none());
        assert_eq!(a.ws_name, "shop-2026");
        assert_eq!(a.ws_dir, Some(wsp::workspace_dir(&root, "shop-2026")));
        assert!(wsp::workspace_dir(&root, "shop-2026").is_dir());
        assert!(!wsp::workspace_dir(&root, "shop").exists());
        assert_eq!(wsp::load_recent(&root)[0], "shop-2026");
        std::fs::remove_dir_all(&root).ok();
    }

    /// `default` cannot be renamed; a run without a config dir lists only
    /// its own workspace and cannot rename either.
    #[test]
    fn default_and_diskless_runs_do_not_rename() {
        let root = scratch_root("default");
        let ctx = egui::Context::default();
        let mut a = app_on(&ctx, &root, "default");
        assert!(a.rename_this_workspace(&ctx, "main").is_err());
        assert!(wsp::workspace_dir(&root, "default").is_dir());
        a.ws_root = None;
        assert_eq!(a.workspaces(), ["default"]);
        assert!(a.rename_this_workspace(&ctx, "main").is_err());
        std::fs::remove_dir_all(&root).ok();
    }

    /// X15 review R12, through real frames: Rename… of a workspace another
    /// live process holds (its pid in `.lock`) is refused with a toast and
    /// the reason under the field; once that process is gone the rename
    /// goes through and this window's lock moves with the folder.
    #[test]
    fn a_workspace_open_in_another_window_is_not_renamed() {
        let root = scratch_root("locked");
        let root2 = root.clone();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1400.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, app: &mut Option<DBreakApp>| {
                    let a = app.get_or_insert_with(|| app_on(ui.ctx(), &root2, "shop"));
                    a.shell(ui);
                    a.rename_workspace_window(ui.ctx());
                },
                None,
            );
        h.run_steps(3);
        let shop = wsp::workspace_dir(&root, "shop");
        let me = std::process::id();
        #[cfg(windows)]
        let mut other = std::process::Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        #[cfg(not(windows))]
        let mut other = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        std::fs::write(shop.join(wsp::LOCK_FILE), format!("{me}\n{}\n", other.id())).unwrap();

        h.get_by_label("workspace shop").click();
        h.run_steps(3);
        h.get_by_label_contains("Rename shop").click();
        h.run_steps(3);
        let set_name = |h: &mut Harness<'_, Option<DBreakApp>>, n: &str| {
            h.state_mut()
                .as_mut()
                .unwrap()
                .rename_ws
                .as_mut()
                .unwrap()
                .name = n.into();
            h.run_steps(2);
        };
        set_name(&mut h, "shop-2");
        h.get_by_label(&format!("{}  Rename", icon::CHECK)).click();
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        assert!(a.rename_ws.is_some(), "the window stays open");
        assert_eq!(a.ws_name, "shop");
        assert!(shop.is_dir() && !wsp::workspace_dir(&root, "shop-2").exists());
        let said = h
            .query_all_by_label_contains("open in another DBreak window")
            .count();
        assert!(said >= 2, "under the field and in a toast ({said})");

        other.kill().unwrap();
        other.wait().unwrap();
        h.get_by_label(&format!("{}  Rename", icon::CHECK)).click();
        h.run_steps(3);
        let a = h.state().as_ref().unwrap();
        assert!(a.rename_ws.is_none());
        let moved = wsp::workspace_dir(&root, "shop-2");
        assert_eq!(a.ws_dir.as_deref(), Some(moved.as_path()));
        assert_eq!(a.ws_lock.as_ref().map(|l| l.dir()), Some(moved.as_path()));
        let lock = std::fs::read_to_string(moved.join(wsp::LOCK_FILE)).unwrap();
        assert!(lock.lines().any(|l| l == me.to_string()), "{lock}");
        std::fs::remove_dir_all(&root).ok();
    }
}
