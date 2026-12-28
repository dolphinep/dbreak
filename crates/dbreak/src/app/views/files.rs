//! V3: the workspace on disk — `workspace.toml`, consoles as `.sql` files
//! (auto-saved), the Queries panel, snippets, switching workspaces.

use std::path::{Path, PathBuf};

use egui::{RichText, Sense};

use super::*;
use crate::logging::LogErr;
use crate::workspace::{self as wsp, ConsoleEntry, Snippet, SnippetsFile, WorkspaceFile};
use dbreak_config::files;

/// Auto-save a console this long after the last keystroke.
const AUTOSAVE_SECS: f64 = 1.0;

/// `workspace.toml` as read at start.
#[derive(Default)]
pub(super) struct ReadWorkspace {
    pub file: WorkspaceFile,
    /// What went wrong, for Output.
    pub error: Option<String>,
    /// Review H15: the file could be neither read nor kept aside, so this
    /// run never writes it.
    pub blocked: bool,
}

pub(super) fn read_workspace(dir: &Path) -> ReadWorkspace {
    let path = dir.join(WORKSPACE_FILE);
    let (error, copy) = match files::read(&path) {
        files::Found::Missing => return ReadWorkspace::default(),
        files::Found::Text(text) => match WorkspaceFile::from_toml(&text) {
            Ok(file) => {
                return ReadWorkspace {
                    file,
                    ..Default::default()
                };
            }
            Err(e) => (e.to_string(), files::keep_bad(&path)),
        },
        files::Found::Unreadable { error, copy } => (error, copy),
    };
    ReadWorkspace {
        file: WorkspaceFile::default(),
        blocked: copy.is_none(),
        error: Some(match &copy {
            Some(c) => format!(
                "{WORKSPACE_FILE} could not be read ({error}): started without its data sources. \
                 The file is kept as {}; repair it and put it back",
                c.file_name().unwrap_or_default().to_string_lossy()
            ),
            None => format!(
                "{WORKSPACE_FILE} could not be read ({error}) nor copied: it is left as it is, \
                 and changes to data sources are not saved in this run"
            ),
        }),
    }
}

const WORKSPACE_FILE: &str = "workspace.toml";

fn hash_of(bytes: &[u8]) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::hash::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// A console file as opened (review H15: unreadable is not empty).
#[derive(Default)]
pub(super) struct ConsoleText {
    pub text: String,
    pub on_disk: Option<u64>,
    pub no_write: Option<String>,
    pub note: Option<String>,
}

impl ConsoleText {
    pub fn read(path: &Path) -> Self {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        match files::read(path) {
            files::Found::Missing => Self::default(),
            files::Found::Text(text) => Self {
                on_disk: Some(hash_of(text.as_bytes())),
                text,
                ..Default::default()
            },
            files::Found::Unreadable {
                copy: Some(copy), ..
            } => {
                let bytes = std::fs::read(path).unwrap_or_default();
                Self {
                    text: String::from_utf8_lossy(&bytes).into_owned(),
                    on_disk: Some(hash_of(&bytes)),
                    no_write: None,
                    note: Some(format!(
                        "{name} is not UTF-8 text: unreadable characters show as \u{fffd}. The \
                         original is kept as {}",
                        copy.file_name().unwrap_or_default().to_string_lossy()
                    )),
                }
            }
            files::Found::Unreadable { error, copy: None } => Self {
                note: Some(format!("{name} could not be read: {error}")),
                no_write: Some(format!("it could not be read: {error}")),
                ..Default::default()
            },
        }
    }

    /// Give console `c` its file state (its text is already in).
    pub fn apply(&self, c: &mut Console) {
        c.on_disk = self.on_disk;
        c.no_write.clone_from(&self.no_write);
    }
}

/// X6: every snippet a console knows: built-ins, then the user's
/// `~/.config/dbreak/snippets.toml` (a commented template is written on
/// first use), then the workspace's `snippets.toml`. Demo / screenshot runs
/// (`dir` = None) read neither file; `user_root` is the config root
/// (`None`: no user file, as in tests on a temp workspace).
pub(super) fn all_snippets(
    dir: Option<&Path>,
    user_root: Option<&Path>,
) -> Vec<crate::snippets::Snippet> {
    use crate::snippets as sn;
    let mut user = Vec::new();
    if dir.is_some()
        && let Some(root) = user_root
    {
        let path = root.join("snippets.toml");
        match files::read(&path) {
            files::Found::Text(text) => match sn::parse(&text) {
                Ok(v) => user = v,
                Err(e) => tracing::warn!("snippets.toml unreadable: {e}"),
            },
            files::Found::Missing => {
                files::write_atomic(&path, sn::TEMPLATE).log_warn("write the snippets template");
            }
            // Review W5: never written over with the template.
            files::Found::Unreadable { error, .. } => {
                tracing::warn!("snippets.toml unreadable: {error}");
            }
        }
    }
    let ws = sn::from_workspace(&load_snippets(dir));
    let all = sn::merge([sn::builtins(), user, ws]);
    sn::set_active(all.clone());
    all
}

/// `snippets.toml` of the workspace; written with the defaults on first use.
pub(super) fn load_snippets(dir: Option<&Path>) -> Vec<Snippet> {
    let Some(dir) = dir else {
        return wsp::default_snippets();
    };
    let path = dir.join("snippets.toml");
    match files::read(&path) {
        files::Found::Text(text) => match toml::from_str::<SnippetsFile>(&text) {
            Ok(f) => f.snippets,
            Err(e) => {
                tracing::warn!("snippets.toml unreadable: {e}");
                wsp::default_snippets()
            }
        },
        files::Found::Unreadable { error, .. } => {
            tracing::warn!("snippets.toml unreadable: {error}");
            wsp::default_snippets()
        }
        files::Found::Missing => {
            let f = SnippetsFile {
                snippets: wsp::default_snippets(),
            };
            if let Ok(body) = toml::to_string_pretty(&f) {
                let body = format!(
                    "# Snippets: type the abbreviation in a console and press Tab.\n\n{body}"
                );
                files::write_atomic(&path, body).log_warn("write the default snippets file");
            }
            f.snippets
        }
    }
}

impl DBreakApp {
    pub(super) fn queries_dir(&self) -> Option<PathBuf> {
        self.ws_dir.as_ref().map(|d| d.join("queries"))
    }

    /// What `workspace.toml` should say now.
    pub(super) fn workspace_file(&self) -> WorkspaceFile {
        // X12: a binding to a database of a saved server source is kept too
        // (that source is made again at start).
        let saved = |id: &str| self.keeps_binding(id);
        WorkspaceFile {
            active_source: if saved(&self.active_source) {
                self.active_source.clone()
            } else {
                String::new()
            },
            folders: self.folders.clone(),
            sources: self
                .sources
                .iter()
                .filter(|s| s.saved)
                .map(|s| s.ds.clone())
                .collect(),
            consoles: self
                .consoles
                .iter()
                .filter_map(|c| {
                    Some(ConsoleEntry {
                        uid: c.uid,
                        file: c.file.clone()?,
                        source: if saved(&c.source) {
                            c.source.clone()
                        } else {
                            String::new()
                        },
                    })
                })
                .collect(),
        }
    }

    pub(super) fn save_workspace_if_changed(&mut self) {
        let Some(dir) = self.ws_dir.clone() else {
            return;
        };
        let ours = self.workspace_file();
        let body = match ours.to_toml() {
            Ok(b) => b,
            Err(e) => return self.workspace_not_saved(&e),
        };
        if body == self.ws_saved || self.ws_blocked {
            return;
        }
        let path = dir.join(WORKSPACE_FILE);
        // Review M4: another window on this workspace may have saved too.
        let disk = match files::read(&path) {
            files::Found::Text(t) => match WorkspaceFile::from_toml(&t) {
                Ok(f) => Some(f),
                Err(_) => {
                    files::keep_bad(&path);
                    None
                }
            },
            _ => None,
        };
        let merged = match &disk {
            Some(d) => wsp::merge(&self.ws_base, d, &ours),
            None => ours.clone(),
        };
        let text = match merged.to_toml() {
            Ok(t) => {
                format!("# DBreak workspace. Passwords are in the OS keychain, never here.\n\n{t}")
            }
            Err(e) => return self.workspace_not_saved(&e),
        };
        match files::write_atomic(&path, text) {
            Ok(()) => {
                self.ws_saved = body;
                self.ws_base = ours;
                self.ws_save_failed = false;
            }
            Err(e) => self.workspace_not_saved(&e),
        }
    }

    /// Said once until a save works again (saving is tried all the time).
    fn workspace_not_saved(&mut self, e: &dyn std::fmt::Display) {
        if !std::mem::replace(&mut self.ws_save_failed, true) {
            self.log(format!("{WORKSPACE_FILE} not saved: {e}"), true);
        }
    }

    /// Write console `ci`'s text to its file. A file another program changed
    /// since is left alone: the text goes to a new file beside it, which
    /// becomes the console's (returned). `Err` = nothing was written.
    pub(super) fn write_console(&mut self, ci: usize) -> Result<Option<String>, String> {
        let dir = self.queries_dir().ok_or("no workspace on disk")?;
        let c = &self.consoles[ci];
        let file = c.file.clone().ok_or("the console has no file")?;
        if let Some(why) = &c.no_write {
            return Err(why.clone());
        }
        let text = c.editor.clone();
        let theirs = std::fs::read(dir.join(&file)).ok().map(|b| hash_of(&b));
        let ours = hash_of(text.as_bytes());
        let clash = theirs.is_some_and(|t| t != ours && c.on_disk.is_some_and(|d| d != t));
        let target = if clash {
            let stem = file.trim_end_matches(".sql");
            (2..)
                .map(|n| format!("{stem}_{n}.sql"))
                .find(|f| !dir.join(f).exists())
                .unwrap_or_else(|| file.clone())
        } else {
            file.clone()
        };
        files::write_atomic(&dir.join(&target), &text).map_err(|e| e.to_string())?;
        let c = &mut self.consoles[ci];
        c.saved_text = text;
        c.changed_at = None;
        c.on_disk = Some(ours);
        c.save_failed = false;
        if !clash {
            return Ok(None);
        }
        c.name = target.trim_end_matches(".sql").to_owned();
        c.file = Some(target.clone());
        self.query_scan_at = f64::NEG_INFINITY;
        self.log(
            format!(
                "queries/{file} was changed by another window or program: it is left alone, this \
                 console is saved as queries/{target}"
            ),
            false,
        );
        self.notify(
            ToastKind::Info,
            format!("{file} changed on disk: saved as {target}"),
        );
        Ok(Some(target))
    }

    /// Write consoles whose text changed more than a second ago.
    pub(super) fn autosave_consoles(&mut self, ctx: &egui::Context, force: bool) {
        if self.queries_dir().is_none() {
            return;
        }
        let now = ctx.input(|i| i.time);
        for ci in 0..self.consoles.len() {
            let c = &mut self.consoles[ci];
            if c.file.is_none() {
                continue;
            }
            if c.editor == c.saved_text {
                c.changed_at = None;
                continue;
            }
            let since = *c.changed_at.get_or_insert(now);
            let wait = AUTOSAVE_SECS - (now - since);
            if wait > 0.0 && !force {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
                continue;
            }
            if let Err(e) = self.write_console(ci) {
                let c = &mut self.consoles[ci];
                // Tried again a second later, said once.
                c.changed_at = Some(now);
                if !std::mem::replace(&mut c.save_failed, true) {
                    let file = c.file.clone().unwrap_or_default();
                    self.log(
                        format!("{file} not saved: {e}. Save as… keeps the text elsewhere"),
                        true,
                    );
                }
            }
        }
    }

    /// `console_N` that is neither open nor on disk.
    pub(super) fn unique_console_name(&mut self) -> String {
        let dir = self.queries_dir();
        loop {
            let name = format!("console_{}", self.next_console);
            self.next_console += 1;
            let open = self.consoles.iter().any(|c| c.name == name);
            let on_disk = dir
                .as_ref()
                .is_some_and(|d| d.join(format!("{name}.sql")).exists());
            if !open && !on_disk {
                return name;
            }
        }
    }

    /// A new console bound to source `id`, with its own file.
    pub(super) fn new_console_bound(&mut self, id: &str) {
        let name = self.unique_console_name();
        self.push_console(name, String::new(), id.to_owned());
    }

    /// Add a console (file `<name>.sql` when the workspace is on disk) and
    /// make it active; connects it when its source is live.
    pub(super) fn push_console(&mut self, name: String, text: String, source: String) {
        self.push_console_as(name, text, source, false);
    }

    /// A hidden console that only holds explorer tables of `source`
    /// (`Console::table_host`).
    pub(super) fn push_table_host(&mut self, source: String) {
        let name = self.unique_console_name();
        self.push_console_as(name, String::new(), source, true);
    }

    fn push_console_as(&mut self, name: String, text: String, source: String, table_host: bool) {
        let mut c = Console::new(shell::new_uid(), name, self.ctx.clone(), text);
        c.source = source;
        c.table_host = table_host;
        self.consoles.push(c);
        if !table_host {
            self.give_console_file(self.consoles.len() - 1);
        }
        self.active = self.consoles.len() - 1;
        self.focus_console = Some(self.consoles[self.active].uid);
        let ci = self.active;
        if let Some(si) = self.console_source(ci)
            && (self.sources[si].connected.is_some() || self.sources[si].connecting)
        {
            self.ensure_console(ci);
            self.connect_source(si);
        }
    }

    /// Write `queries/<name>.sql` for console `ci` (when the workspace is on
    /// disk) so its text is saved from now on.
    fn give_console_file(&mut self, ci: usize) {
        let Some(dir) = self.queries_dir() else {
            return;
        };
        let c = &mut self.consoles[ci];
        let file = format!("{}.sql", c.name);
        let path = dir.join(&file);
        if !path.exists()
            && files::write_atomic(&path, &c.editor)
                .log_warn("write the new console file")
                .is_some()
        {
            c.on_disk = Some(hash_of(c.editor.as_bytes()));
        }
        c.saved_text = c.editor.clone();
        c.file = Some(file);
        self.query_scan_at = f64::NEG_INFINITY;
    }

    /// Turn a hidden table host into a normal console (dock tab + file).
    pub(super) fn reveal_console(&mut self, ci: usize) {
        if std::mem::take(&mut self.consoles[ci].table_host) {
            self.give_console_file(ci);
        }
    }

    /// Close hidden table hosts whose last table is gone.
    pub(super) fn prune_table_hosts(&mut self) {
        while let Some(ci) = self
            .consoles
            .iter()
            .position(|c| c.table_host && !c.tabs.iter().any(|t| t.in_editor_area()))
        {
            if self.consoles.len() <= 1 {
                // Never close the last console: show it instead.
                self.reveal_console(ci);
                break;
            }
            if !self.close_console(ci) {
                break;
            }
        }
    }

    /// Open `queries/<file>` (or focus the console that has it).
    pub(super) fn open_query(&mut self, file: &str) {
        if let Some(ci) = self
            .consoles
            .iter()
            .position(|c| c.file.as_deref() == Some(file))
        {
            self.active = ci;
            self.focus_console = Some(self.consoles[ci].uid);
            return;
        }
        let Some(dir) = self.queries_dir() else {
            return;
        };
        let loaded = ConsoleText::read(&dir.join(file));
        let name = file.trim_end_matches(".sql").to_owned();
        let source = self.active_source.clone();
        self.push_console(name, loaded.text.clone(), source);
        if let Some(c) = self.consoles.last_mut() {
            loaded.apply(c);
        }
        if let Some(note) = loaded.note {
            self.log(note, true);
        }
    }

    pub(super) fn rename_query(&mut self, old: &str, new_name: &str) -> Result<(), String> {
        let dir = self.queries_dir().ok_or("no workspace on disk")?;
        let stem = wsp::file_stem(new_name);
        let new_file = format!("{stem}.sql");
        if new_file == old {
            return Ok(());
        }
        if dir.join(&new_file).exists() {
            return Err(format!("{new_file} already exists"));
        }
        // Save pending text first so nothing is lost in the move.
        if let Some(ci) = self
            .consoles
            .iter()
            .position(|c| c.file.as_deref() == Some(old) && c.editor != c.saved_text)
            && let Some(other) = self.write_console(ci)?
        {
            return Err(format!(
                "{old} was changed by another window; this console is {other} now"
            ));
        }
        std::fs::rename(dir.join(old), dir.join(&new_file)).map_err(|e| e.to_string())?;
        for c in self
            .consoles
            .iter_mut()
            .filter(|c| c.file.as_deref() == Some(old))
        {
            c.file = Some(new_file.clone());
            c.name = stem.clone();
        }
        self.query_scan_at = f64::NEG_INFINITY;
        Ok(())
    }

    pub(super) fn delete_query(&mut self, file: &str) {
        let Some(dir) = self.queries_dir() else {
            return;
        };
        if let Some(ci) = self
            .consoles
            .iter()
            .position(|c| c.file.as_deref() == Some(file))
        {
            if self.consoles.len() <= 1 {
                self.notify(ToastKind::Error, "keep at least one console open");
                return;
            }
            // Its text goes with the file: nothing to save first.
            self.consoles[ci].saved_text = self.consoles[ci].editor.clone();
            self.close_console(ci);
        }
        if let Err(e) = std::fs::remove_file(dir.join(file)) {
            self.log(format!("{file} not deleted: {e}"), true);
        }
        self.query_scan_at = f64::NEG_INFINITY;
    }

    fn scan_queries(&mut self, now: f64) {
        if now - self.query_scan_at < 2.0 {
            return;
        }
        self.query_scan_at = now;
        let Some(dir) = self.queries_dir() else {
            return;
        };
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| n.ends_with(".sql"))
                    .collect()
            })
            .unwrap_or_default();
        v.sort_by_key(|n| n.to_lowercase());
        self.query_files = v;
    }

    /// Side panel "Queries": console files, then snippets.
    pub(super) fn queries_panel(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let now = ui.input(|i| i.time);
        self.scan_queries(now);
        let on_disk = self.ws_dir.is_some();
        let files: Vec<String> = if on_disk {
            self.query_files.clone()
        } else {
            self.consoles
                .iter()
                .filter(|c| !c.table_host)
                .map(|c| c.name.clone())
                .collect()
        };
        let mut new = false;
        w::panel_header(ui, "Queries", |ui| {
            if w::icon_button(
                ui,
                icon::FILE_PLUS,
                &crate::keymap::hint(ui.ctx(), "New console", crate::keymap::Cmd::NewConsole),
            )
            .clicked()
            {
                new = true;
            }
            w::badge(ui, &files.len().to_string(), p.text_dim, p.surface2);
        });
        ui.label(
            RichText::new(match &self.ws_dir {
                Some(_) => format!("workspace {} · queries/*.sql", self.ws_name),
                None => "demo run: consoles are not saved".to_owned(),
            })
            .size(FS_SMALL)
            .color(p.text_faint),
        );
        ui.add_space(S1);
        let mut open: Option<String> = None;
        let mut delete: Option<String> = None;
        let mut start_rename: Option<String> = None;
        let mut finish_rename: Option<(String, String)> = None;
        egui::ScrollArea::vertical()
            .id_salt("queries_list")
            .max_height((ui.available_height() - 150.0).max(120.0))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for f in &files {
                    let console = self.consoles.iter().position(|c| {
                        if on_disk {
                            c.file.as_deref() == Some(f.as_str())
                        } else {
                            &c.name == f
                        }
                    });
                    if let Some((old, buf)) = &mut self.renaming
                        && old == f
                    {
                        let r = ui.add(
                            egui::TextEdit::singleline(buf)
                                .desired_width(f32::INFINITY)
                                .hint_text(w::hint("new name")),
                        );
                        r.request_focus();
                        if ui.input(|i| i.key_pressed(Key::Enter)) {
                            finish_rename = Some((old.clone(), buf.clone()));
                        } else if ui.input(|i| i.key_pressed(Key::Escape)) || r.lost_focus() {
                            finish_rename = Some((old.clone(), String::new()));
                        }
                        continue;
                    }
                    let active = console == Some(self.active);
                    let r = ui
                        .horizontal(|ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(icon::FILE_SQL).color(if console.is_some() {
                                p.accent_text
                            } else {
                                p.text_faint
                            }));
                            ui.label(RichText::new(f.trim_end_matches(".sql")).color(if active {
                                p.text
                            } else {
                                p.text_dim
                            }));
                            if let Some(ci) = console {
                                if let Some(si) = self.console_source(ci) {
                                    ui.label(
                                        RichText::new("●")
                                            .size(FS_SMALL)
                                            .color(sources::src_color(&self.sources[si].ds)),
                                    );
                                }
                                if self.consoles[ci].editor != self.consoles[ci].saved_text
                                    && on_disk
                                {
                                    ui.label(RichText::new("•").color(p.yolk_text));
                                }
                            }
                        })
                        .response
                        .interact(Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if r.hovered() {
                        ui.painter().rect_filled(
                            r.rect,
                            crate::ui::tokens::RADIUS,
                            p.row_selected.gamma_multiply(0.5),
                        );
                    }
                    if r.clicked() {
                        open = Some(f.clone());
                    }
                    if on_disk {
                        r.context_menu(|ui| {
                            if ui.button(format!("{}  Open", icon::FILE_SQL)).clicked() {
                                open = Some(f.clone());
                                ui.close();
                            }
                            if ui
                                .button(format!("{}  Rename…", icon::PENCIL_SIMPLE))
                                .clicked()
                            {
                                start_rename = Some(f.clone());
                                ui.close();
                            }
                            if ui.button(format!("{}  Delete…", icon::TRASH)).clicked() {
                                delete = Some(f.clone());
                                ui.close();
                            }
                        });
                    }
                }
                if files.is_empty() {
                    ui.label(RichText::new("No saved consoles yet.").color(p.text_faint));
                }
            });
        ui.add_space(S2);
        ui.separator();
        w::panel_header(ui, "Snippets", |_| {});
        for s in self
            .snippets
            .iter()
            .filter(|s| s.scope == crate::snippets::Scope::Sql)
        {
            ui.horizontal(|ui| {
                w::key_hint(ui, &s.prefix);
                ui.add(
                    egui::Label::new(
                        RichText::new(s.body.trim_end())
                            .monospace()
                            .size(FS_SMALL + 0.5)
                            .color(p.text_dim),
                    )
                    .truncate(),
                )
                .on_hover_text(&s.description);
            });
        }
        ui.label(
            RichText::new("type the prefix, then Tab · ~/.config/dbreak/snippets.toml")
                .size(FS_SMALL)
                .color(p.text_faint),
        );

        if new {
            let id = self.consoles[self.active].source.clone();
            self.new_console_bound(&id);
        }
        if let Some(f) = open {
            if on_disk {
                self.open_query(&f);
            } else if let Some(ci) = self.consoles.iter().position(|c| c.name == f) {
                self.active = ci;
                self.focus_console = Some(self.consoles[ci].uid);
            }
        }
        if let Some(f) = start_rename {
            self.renaming = Some((f.clone(), f.trim_end_matches(".sql").to_owned()));
        }
        if let Some((old, new_name)) = finish_rename {
            self.renaming = None;
            if !new_name.trim().is_empty()
                && let Err(e) = self.rename_query(&old, &new_name)
            {
                self.notify(ToastKind::Error, e);
            }
        }
        if let Some(f) = delete {
            self.confirm_forget(confirm::Forget::Query(f));
        }
    }

    // ---------------------------------------------------------- snippets

    /// Tab in the editor: expand a snippet abbreviation before the caret.
    /// Returns true when it did (the key is consumed).
    pub(super) fn try_expand_snippet(&mut self, ctx: &egui::Context) -> bool {
        let c = &self.consoles[self.active];
        let caret = c
            .cursor
            .as_ref()
            .filter(|r| r.start == r.end)
            .map(|r| r.end)
            .unwrap_or(usize::MAX);
        let Some((range, text)) = crate::snippets::expand_at(
            &c.editor,
            caret,
            crate::snippets::Scope::Sql,
            &self.snippets,
        ) else {
            return false;
        };
        let text = text.to_owned();
        if !ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab)) {
            return false;
        }
        let e = complete::expand_placeholders(&text);
        let mut full = self.consoles[self.active].editor.clone();
        full.replace_range(range.clone(), &e.text);
        let ci = self.active;
        self.enter_stops(ctx, ci, full, range.start, e.stops);
        true
    }

    // -------------------------------------------------------- workspaces

    /// Every workspace, the recently opened ones first (X15); a run
    /// without a config dir (demo, tests) knows only its own.
    pub(super) fn workspaces(&self) -> Vec<String> {
        let (mut v, recent) = match &self.ws_root {
            Some(r) => (wsp::list_workspaces(r), wsp::load_recent(r)),
            None => (Vec::new(), Vec::new()),
        };
        if !v.contains(&self.ws_name) {
            v.push(self.ws_name.clone());
            v.sort();
        }
        wsp::by_recent(&v, &recent)
    }

    /// Start DBreak on workspace `name` in a new window; close this one
    /// unless `keep` (the new process reads what we flush now).
    pub(super) fn switch_workspace(&mut self, ctx: &egui::Context, name: &str, keep: bool) {
        if !wsp::valid_name(name) {
            self.notify(
                ToastKind::Error,
                "workspace names: letters, digits, - and _",
            );
            return;
        }
        self.autosave_consoles(ctx, true);
        self.save_workspace_if_changed();
        let exe = match std::env::current_exe() {
            Ok(e) => e,
            Err(e) => {
                self.log(format!("cannot find the app binary: {e}"), true);
                return;
            }
        };
        match std::process::Command::new(exe)
            .arg("--workspace")
            .arg(name)
            .spawn()
        {
            Ok(_) => {
                if let Some(root) = &self.ws_root {
                    wsp::touch_recent(root, name);
                }
                self.log(format!("opened workspace {name}"), false);
                if !keep {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Err(e) => self.log(format!("could not start workspace {name}: {e}"), true),
        }
    }

    /// Small window: name a new workspace.
    pub(super) fn new_workspace_window(&mut self, ctx: &egui::Context) {
        let Some(mut name) = self.new_workspace.take() else {
            return;
        };
        let mut go = false;
        let mut cancel = false;
        let exists = self.ws_root.as_deref().is_some_and(|r| {
            wsp::valid_name(name.trim()) && wsp::workspace_dir(r, name.trim()).exists()
        });
        let shown = crate::ui::dialog::modal(
            ctx,
            "new_workspace",
            icon::FOLDER_SIMPLE_PLUS,
            "New workspace",
            crate::ui::dialog::W_S,
            false,
            |ui| {
                let p = pal(ui);
                let r = ui.add(
                    egui::TextEdit::singleline(&mut name)
                        .hint_text(w::hint("client-a"))
                        .desired_width(f32::INFINITY),
                );
                crate::ui::dialog::autofocus(ui, &r);
                let (text, color) = if !name.trim().is_empty() && !wsp::valid_name(name.trim()) {
                    ("letters, digits, - and _ only (at most 64)", p.danger)
                } else if exists {
                    (
                        "a workspace of this name exists: it opens in a new window",
                        p.text_dim,
                    )
                } else {
                    (
                        "its own data sources, layout and queries; opens in a new window",
                        p.text_faint,
                    )
                };
                ui.label(RichText::new(text).size(FS_SMALL).color(color));
                crate::ui::dialog::footer(ui, |ui| {
                    let label = if exists { "Open" } else { "Create & open" };
                    if crate::ui::dialog::primary_keyed(
                        ui,
                        label,
                        wsp::valid_name(name.trim()),
                        false,
                    ) {
                        go = true;
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        cancel = true;
                    }
                });
            },
        );
        let name = name.trim().to_owned();
        if go && wsp::valid_name(&name) {
            // X15 (C2): an existing name opens that workspace instead.
            if let Some(root) = &self.ws_root
                && !wsp::workspace_dir(root, &name).exists()
                && let Err(e) = wsp::create_workspace(root, &name)
            {
                self.log(format!("workspace {name} not created: {e}"), true);
            }
            self.switch_workspace(ctx, &name.clone(), true);
            return;
        }
        if !(cancel || shown.cancel) {
            self.new_workspace = Some(name);
        }
    }
}
