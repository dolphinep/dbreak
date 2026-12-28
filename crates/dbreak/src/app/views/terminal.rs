//! V6: "Open terminal here" — the OS terminal, in the workspace directory,
//! with environment variables for the active data source (`PGHOST`, …) and
//! the source's pre-connect command (e.g. `cloud-sql-proxy …`) started first.
//!
//! The password is never written anywhere: not in the script, not in the
//! environment, not in the copied command (`psql` / `mysql -p` ask for it,
//! or use `~/.pgpass` / `~/.my.cnf`). The script also unsets the variables
//! that could carry one in from the app's own environment.
//!
//! The text builders are pure and tested; [`launch`] is the only part that
//! touches the OS.

use std::path::{Path, PathBuf};

use egui::{Margin, RichText, Sense, Stroke, vec2};

use super::*;
use crate::ui::tokens::{self, ACTIVITY_BAR_W, semibold};
use crate::workspace::{DataSource, Kind, SslMode};

/// Variables the launched shell must not inherit from the app.
pub(super) const SECRET_VARS: [&str; 4] = [
    "PGPASSWORD",
    "MYSQL_PWD",
    "DBREAK_MYSQL",
    "ANTHROPIC_API_KEY",
];

// ------------------------------------------------------------ pure builders

/// Environment for a shell working on `ds` — host, port, user and database
/// in the variables each engine's CLI reads. Never a password.
pub(super) fn env_vars(ds: &DataSource) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = vec![("DBREAK_SOURCE".into(), ds.name.clone())];
    let mut put = |k: &str, val: String| v.push((k.to_owned(), val));
    match ds.kind {
        Kind::Postgres => {
            put("PGHOST", ds.host.clone());
            put("PGPORT", ds.port.to_string());
            put("PGUSER", ds.user.clone());
            put("PGDATABASE", ds.database.clone());
            put("PGSSLMODE", ds.ssl.label().to_owned());
        }
        Kind::Mysql => {
            // The mysql client reads MYSQL_HOST and MYSQL_TCP_PORT; user and
            // database are for scripts (the copied command passes them).
            put("MYSQL_HOST", ds.host.clone());
            put("MYSQL_TCP_PORT", ds.port.to_string());
            put("MYSQL_USER", ds.user.clone());
            put("MYSQL_DATABASE", ds.database.clone());
        }
        Kind::Sqlite => put("DBREAK_SQLITE", ds.path.clone()),
        Kind::Duckdb => put("DBREAK_DUCKDB", ds.path.clone()),
    }
    v
}

/// Quote for a POSIX shell only when needed.
pub(super) fn sh_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@=,+%".contains(c));
    if plain {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// The CLI line to open `ds`, without the password (the client asks).
pub(super) fn connection_command(ds: &DataSource) -> String {
    let q = |s: &str| sh_quote(s);
    match ds.kind {
        Kind::Postgres => {
            let ssl = match ds.ssl {
                SslMode::Prefer => String::new(),
                m => format!("PGSSLMODE={} ", m.label()),
            };
            format!(
                "{ssl}psql -h {} -p {} -U {} -d {}",
                q(&ds.host),
                ds.port,
                q(&ds.user),
                q(&ds.database)
            )
        }
        Kind::Mysql => {
            let ssl = match ds.ssl {
                SslMode::Disable => " --ssl-mode=DISABLED",
                SslMode::Prefer => "",
                SslMode::Require => " --ssl-mode=REQUIRED",
                SslMode::VerifyFull => " --ssl-mode=VERIFY_IDENTITY",
            };
            let db = if ds.database.is_empty() {
                String::new()
            } else {
                format!(" {}", q(&ds.database))
            };
            // `-p` with no value: the client prompts for the password.
            format!(
                "mysql -h {} -P {} -u {} -p{ssl}{db}",
                q(&ds.host),
                ds.port,
                q(&ds.user)
            )
        }
        Kind::Sqlite => {
            if ds.path == ":memory:" || ds.path.is_empty() {
                "sqlite3".to_owned()
            } else {
                format!("sqlite3 {}", q(&ds.path))
            }
        }
        // The CLI opens the file in its own process; DuckDB lets one process
        // write a file at a time, so `-readonly` while DBreak holds it.
        Kind::Duckdb => {
            if ds.path == ":memory:" || ds.path.is_empty() {
                "duckdb".to_owned()
            } else {
                format!("duckdb -readonly {}", q(&ds.path))
            }
        }
    }
}

/// The POSIX shell script a terminal runs: cd, export the variables, start
/// the pre-connect command in the background, then hand over to the user's
/// interactive shell.
pub(super) fn unix_script(ds: &DataSource, dir: &Path) -> String {
    let mut s = String::from("#!/bin/sh\n");
    s.push_str(&format!(
        "# DBreak terminal for data source {} (no password in here)\n",
        sh_quote(&ds.name)
    ));
    s.push_str(&format!("unset {}\n", SECRET_VARS.join(" ")));
    s.push_str(&format!(
        "cd {} || exit 1\n",
        sh_quote(&dir.to_string_lossy())
    ));
    for (k, v) in env_vars(ds) {
        s.push_str(&format!("export {k}={}\n", sh_quote(&v)));
    }
    s.push_str(&format!(
        "echo {}\n",
        sh_quote(&format!("DBreak · {} · {}", ds.name, ds.label()))
    ));
    let pre = ds.pre_connect.trim();
    if !pre.is_empty() {
        s.push_str(&format!(
            "echo {}\n",
            sh_quote(&format!("starting in the background: {pre}"))
        ));
        s.push_str(&format!("( {pre} ) &\n"));
        s.push_str("DBREAK_PRE_CONNECT_PID=$!\nexport DBREAK_PRE_CONNECT_PID\nsleep 1\n");
    }
    s.push_str(&format!(
        "echo {}\n",
        sh_quote(&format!("connect: {}", connection_command(ds)))
    ));
    s.push_str("exec \"${SHELL:-/bin/sh}\" -i\n");
    s
}

/// A value inside `set "K=…"` / `cd /d "…"` of a batch file (review #1):
/// no quote, no line break, `%` doubled (a batch file expands `%x%`), no
/// `!` (delayed expansion).
fn cmd_quoted(v: &str) -> String {
    v.chars()
        .filter(|c| !matches!(c, '"' | '!' | '\r' | '\n'))
        .collect::<String>()
        .replace('%', "%%")
}

/// Text for `echo(` in a batch file (review #1): cmd's metacharacters
/// escaped with `^`, `%` doubled, `!` and line breaks dropped.
fn cmd_echo(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '\r' | '\n' => out.push(' '),
            '!' | '"' => {}
            '%' => out.push_str("%%"),
            '^' | '&' | '|' | '<' | '>' | '(' | ')' => {
                out.push('^');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

/// The same for Windows `cmd.exe` (run with `cmd /K`). Every value from the
/// data source is quoted or escaped: an imported name or host never becomes
/// a command (review #1). The pre-connect command is the user's own command
/// and runs as written.
pub(super) fn windows_script(ds: &DataSource, dir: &Path) -> String {
    let mut s = String::from("@echo off\r\n");
    s.push_str("rem DBreak terminal (no password in here)\r\n");
    for k in SECRET_VARS {
        s.push_str(&format!("set \"{k}=\"\r\n"));
    }
    s.push_str(&format!(
        "cd /d \"{}\"\r\n",
        cmd_quoted(&dir.to_string_lossy())
    ));
    for (k, v) in env_vars(ds) {
        s.push_str(&format!("set \"{k}={}\"\r\n", cmd_quoted(&v)));
    }
    let pre = ds.pre_connect.trim();
    if !pre.is_empty() {
        s.push_str(&format!(
            "echo(starting in the background: {}\r\n",
            cmd_echo(pre)
        ));
        s.push_str(&format!("start \"pre-connect\" /b cmd /c {pre}\r\n"));
    }
    s.push_str(&format!(
        "echo(DBreak - {} - {}\r\n",
        cmd_echo(&ds.name),
        cmd_echo(&ds.label())
    ));
    s
}

/// The pre-connect command as typed into an in-app terminal: in the
/// background, so the prompt comes back for `psql` / `mysql`.
pub(super) fn pre_connect_line(pre: &str) -> String {
    format!("( {pre} ) &")
}

/// `~/…` for paths under the home directory (what the popup shows).
pub(super) fn tilde(path: &Path) -> String {
    let p = path.to_string_lossy().into_owned();
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && p.starts_with(&h) => format!("~{}", &p[h.len()..]),
        _ => p,
    }
}

// ------------------------------------------------------------ launching

/// Terminal apps offered in Settings ("" = the platform default).
pub(super) fn terminal_choices() -> &'static [(&'static str, &'static str)] {
    if cfg!(target_os = "macos") {
        &[("", "Terminal (default)"), ("iTerm", "iTerm2")]
    } else if cfg!(windows) {
        &[("", "Windows Terminal, else cmd")]
    } else {
        &[("", "$TERMINAL, else x-terminal-emulator")]
    }
}

/// Write the script to the scratch dir and open the terminal on it.
/// `app`: preferred terminal ("" = default; macOS app name, or a command).
pub(super) fn launch(ds: &DataSource, dir: &Path, app: &str) -> Result<PathBuf, String> {
    // Review #10: an owner-only folder under the config root and a new file
    // each time (never the shared temp folder, never a planted file).
    let scratch = crate::workspace::private_dir("run").map_err(|e| format!("run folder: {e}"))?;
    clean_old_scripts(&scratch);
    let stem: String = ds
        .id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let stem = format!("terminal-{stem}-{}-{stamp}", std::process::id());
    let write = |name: String, body: String| {
        crate::workspace::write_new_private(&scratch, &name, &body).map_err(|e| e.to_string())
    };
    if cfg!(windows) {
        let path = write(format!("{stem}.cmd"), windows_script(ds, dir))?;
        let script = path.to_string_lossy().into_owned();
        let wt = if app.is_empty() { "wt" } else { app };
        let mut c = std::process::Command::new(wt);
        c.args(["-d", &dir.to_string_lossy(), "cmd", "/K", &script]);
        clean_env(&mut c);
        if c.spawn().is_err() {
            let mut c = std::process::Command::new("cmd");
            c.args(["/C", "start", "", "cmd", "/K", &script]);
            clean_env(&mut c);
            c.spawn().map_err(|e| format!("cmd: {e}"))?;
        }
        return Ok(path);
    }
    let path = write(format!("{stem}.command"), unix_script(ds, dir))?;
    if cfg!(target_os = "macos") {
        let name = if app.is_empty() { "Terminal" } else { app };
        let mut c = std::process::Command::new("open");
        c.args(["-a", name]).arg(&path);
        clean_env(&mut c);
        c.spawn().map_err(|e| format!("open -a {name}: {e}"))?;
    } else {
        let term = if !app.is_empty() {
            app.to_owned()
        } else {
            std::env::var("TERMINAL")
                .ok()
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "x-terminal-emulator".into())
        };
        let mut c = std::process::Command::new(&term);
        c.arg("-e").arg("sh").arg(&path);
        clean_env(&mut c);
        c.spawn().map_err(|e| format!("{term}: {e}"))?;
    }
    Ok(path)
}

/// Terminal scripts older than a day are removed (each launch writes a new
/// one; the terminal may still be reading a recent one).
fn clean_old_scripts(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let day = std::time::Duration::from_secs(24 * 3600);
    for e in entries.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > day);
        if old && e.file_name().to_string_lossy().starts_with("terminal-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn clean_env(c: &mut std::process::Command) {
    for k in SECRET_VARS {
        c.env_remove(k);
    }
}

// ------------------------------------------------------------ the popup

impl DBreakApp {
    /// Where a terminal starts: the workspace directory, else the home dir.
    pub(super) fn terminal_dir(&self) -> PathBuf {
        self.ws_dir
            .clone()
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    /// W2a "Open terminal here": an in-app terminal tab with the console's
    /// data source environment; its pre-connect command is typed in first.
    pub(super) fn open_terminal(&mut self) {
        let Some(si) = self.console_source(self.active) else {
            self.notify(ToastKind::Error, "no data source for this console");
            return;
        };
        self.open_terminal_for(si);
    }

    /// The same for data source `si` (explorer menu).
    pub(super) fn open_terminal_for(&mut self, si: usize) {
        let ds = self.sources[si].ds.clone();
        let cwd = self.terminal_dir();
        let mut type_in = Vec::new();
        let pre = ds.pre_connect.trim();
        if !pre.is_empty() {
            type_in.push(pre_connect_line(pre));
        }
        self.spawn_term(termview::TermSpec {
            label: ds.name.clone(),
            cwd,
            env: env_vars(&ds),
            type_in,
            shell: None,
            args: None,
            prod: ds.group == Group::Prod,
        });
        self.terminal_menu = None;
    }

    /// V6: the OS terminal app with the same environment.
    pub(super) fn open_external_terminal(&mut self) {
        let Some(si) = self.console_source(self.active) else {
            self.notify(ToastKind::Error, "no data source for this console");
            return;
        };
        self.open_external_terminal_for(si);
    }

    /// The same for data source `si` (explorer menu, W2b).
    pub(super) fn open_external_terminal_for(&mut self, si: usize) {
        let ds = self.sources[si].ds.clone();
        if self.demo.is_some() || self.screenshot_path.is_some() {
            self.log("demo run: the terminal was not opened", false);
            return;
        }
        let dir = self.terminal_dir();
        match launch(&ds, &dir, &self.terminal_app) {
            Ok(_) => {
                self.log(format!("opened a terminal for {}", ds.name), false);
                self.notify(ToastKind::Info, format!("terminal for {}", ds.name));
            }
            Err(e) => {
                self.log(format!("terminal: {e}"), true);
                self.notify(ToastKind::Error, format!("terminal: {e}"));
            }
        }
        self.terminal_menu = None;
    }

    pub(super) fn copy_connection_command(&mut self, ctx: &egui::Context) {
        let Some(si) = self.console_source(self.active) else {
            self.notify(ToastKind::Error, "no data source for this console");
            return;
        };
        ctx.copy_text(connection_command(&self.sources[si].ds));
        self.notify(ToastKind::Info, "connection command copied");
    }

    /// The popup next to the activity bar's terminal button (`terminal_menu`
    /// holds the button's top y).
    pub(super) fn terminal_popup(&mut self, ctx: &egui::Context) {
        let Some(y) = self.terminal_menu else {
            return;
        };
        let p = tokens::pal_ctx(ctx);
        let si = self.console_source(self.active);
        let mut act: Option<u8> = None;
        let area = egui::Area::new(egui::Id::unique("terminal_popup"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .fixed_pos(egui::pos2(ACTIVITY_BAR_W + 6.0, y))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(tokens::RADIUS))
                    .inner_margin(Margin::same(S3 as i8))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 4],
                        blur: 16,
                        spread: 0,
                        color: ui.visuals().popup_shadow.color,
                    })
                    .show(ui, |ui| {
                        ui.set_width(420.0);
                        ui.label(
                            RichText::new(format!("{}  Terminal", icon::TERMINAL_WINDOW))
                                .family(semibold())
                                .size(14.0),
                        );
                        let Some(si) = si else {
                            ui.label(
                                RichText::new("pick a data source for this console first")
                                    .color(p.text_dim),
                            );
                            return;
                        };
                        let ds = &self.sources[si].ds;
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(sources::engine_icon(ds.kind)).color(sources::src_color(ds)));
                            ui.label(RichText::new(&ds.name).strong());
                            ui.label(RichText::new(ds.label()).size(FS_SMALL).color(p.text_faint));
                        });
                        ui.add_space(S2);
                        let mono = |t: String, c| RichText::new(t).monospace().size(11.5).color(c);
                        ui.label(RichText::new("opens in").size(FS_SMALL).color(p.text_dim));
                        ui.label(mono(tilde(&self.terminal_dir()), p.text));
                        ui.add_space(S1);
                        ui.label(RichText::new("environment").size(FS_SMALL).color(p.text_dim));
                        for (k, v) in env_vars(ds) {
                            ui.label(mono(format!("{k}={v}"), p.text));
                        }
                        if !ds.pre_connect.trim().is_empty() {
                            ui.add_space(S1);
                            ui.label(
                                RichText::new("pre-connect, started first in the background")
                                    .size(FS_SMALL)
                                    .color(p.text_dim),
                            );
                            ui.label(mono(ds.pre_connect.trim().to_owned(), p.yolk_text));
                        }
                        ui.add_space(S1);
                        ui.label(
                            RichText::new("connection command").size(FS_SMALL).color(p.text_dim),
                        );
                        egui::Frame::new()
                            .fill(p.bg)
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(mono(connection_command(ds), p.accent_text));
                            });
                        ui.label(
                            RichText::new(format!(
                                "{}  no password is passed: the client asks, or use ~/.pgpass / ~/.my.cnf",
                                icon::LOCK_SIMPLE
                            ))
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
                        if ds.ssh.is_some() {
                            ui.label(
                                RichText::new("this source uses an SSH tunnel: the variables point at the DB as seen from the SSH host")
                                    .size(FS_SMALL)
                                    .color(p.yolk_text),
                            );
                        }
                        ui.add_space(S2);
                        ui.horizontal(|ui| {
                            if w::primary_button(ui, true, icon::TERMINAL, "Open terminal here")
                                .on_hover_text("a terminal tab inside DBreak")
                                .clicked()
                            {
                                act = Some(0);
                            }
                            if ui
                                .button(format!("{}  External", icon::ARROW_SQUARE_OUT))
                                .on_hover_text("your terminal app, same environment")
                                .clicked()
                            {
                                act = Some(3);
                            }
                            if ui
                                .button(format!("{}  Copy connection command", icon::COPY))
                                .clicked()
                            {
                                act = Some(1);
                            }
                            if ui
                                .button(format!("{}  Edit…", icon::PENCIL_SIMPLE))
                                .on_hover_text("set the pre-connect command (cloud-sql-proxy, ssh -L, …)")
                                .clicked()
                            {
                                act = Some(2);
                            }
                        });
                    });
            });
        let clicked_out = ctx.input(|i| i.pointer.any_pressed())
            && !area.response.contains_pointer()
            && !self.terminal_button_hovered;
        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
        match act {
            Some(0) => self.open_terminal(),
            Some(3) => {
                self.open_external_terminal();
                self.terminal_menu = None;
            }
            Some(1) => {
                self.copy_connection_command(ctx);
                self.terminal_menu = None;
            }
            Some(2) => {
                if let Some(si) = si {
                    self.open_editor(si);
                }
                self.terminal_menu = None;
            }
            _ => {
                if clicked_out || esc {
                    self.terminal_menu = None;
                }
            }
        }
    }

    /// The activity-bar button that toggles the popup.
    pub(super) fn terminal_button(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let (rect, r) = ui.allocate_exact_size(vec2(ACTIVITY_BAR_W, 40.0), Sense::click());
        let r = r.on_hover_text("Terminal: open a shell for this data source");
        self.terminal_button_hovered = r.hovered();
        let on = self.terminal_menu.is_some();
        if r.hovered() || on {
            ui.painter()
                .rect_filled(rect.shrink2(vec2(6.0, 2.0)), 6.0, p.surface2);
        }
        w::activity_icon(
            ui,
            rect,
            icon::TERMINAL,
            if r.hovered() || on {
                p.text
            } else {
                p.text_faint
            },
        );
        if r.clicked() {
            self.terminal_menu = if on { None } else { Some(rect.top()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pg() -> DataSource {
        DataSource {
            id: "ds-1".into(),
            name: "shop prod".into(),
            host: "10.0.0.5".into(),
            port: 5433,
            user: "app".into(),
            database: "shop".into(),
            ssl: SslMode::Require,
            pre_connect: "cloud-sql-proxy shop:asia-southeast1:db --port 5433".into(),
            ..Default::default()
        }
    }

    #[test]
    fn script_exports_target_and_never_a_password() {
        let ds = pg();
        // A password the app holds for this source must not reach the script.
        let info = ConnectionInfo::from_source(&ds, "s3cret-pw".into());
        assert_eq!(info.password, "s3cret-pw");
        let s = unix_script(&ds, Path::new("/tmp/ws dir"));
        assert!(!s.contains("s3cret-pw"));
        assert!(!s.contains("PGPASSWORD="));
        assert!(!s.contains("MYSQL_PWD="));
        assert!(s.contains("unset PGPASSWORD MYSQL_PWD DBREAK_MYSQL ANTHROPIC_API_KEY\n"));
        assert!(s.contains("cd '/tmp/ws dir' || exit 1\n"));
        assert!(s.contains("export PGHOST=10.0.0.5\n"));
        assert!(s.contains("export PGPORT=5433\n"));
        assert!(s.contains("export PGSSLMODE=require\n"));
        assert!(s.contains("export DBREAK_SOURCE='shop prod'\n"));
        // The pre-connect command starts first, in the background.
        let pre = s.find("( cloud-sql-proxy").unwrap();
        let shell = s.find("exec \"${SHELL:-/bin/sh}\" -i").unwrap();
        assert!(pre < shell);
        let w = windows_script(&ds, Path::new("C:\\ws"));
        assert!(!w.contains("s3cret-pw"));
        assert!(w.contains("set \"PGPASSWORD=\""));
    }

    #[test]
    fn windows_script_values_never_become_commands() {
        let mut ds = pg();
        ds.name = "x & calc.exe\r\nshutdown /s %PATH% !x!".into();
        ds.host = "h\" & del *".into();
        ds.pre_connect = String::new();
        let w = windows_script(&ds, Path::new("C:\\ws%TEMP%"));
        // Exactly the lines we wrote: no injected line from a value.
        let lines: Vec<&str> = w.split("\r\n").filter(|l| !l.is_empty()).collect();
        assert!(lines.iter().all(|l| l.starts_with("@echo off")
            || l.starts_with("rem ")
            || l.starts_with("set \"")
            || l.starts_with("cd /d \"")
            || l.starts_with("echo(")));
        assert!(w.contains("echo(DBreak - x ^& calc.exe  shutdown /s %%PATH%% x - "));
        assert!(w.contains("cd /d \"C:\\ws%%TEMP%%\"\r\n"));
        assert!(w.contains("set \"PGHOST=h & del *\"\r\n"));
        assert!(!w.contains('!'));
    }

    #[test]
    fn connection_commands_have_no_password() {
        let ds = pg();
        assert_eq!(
            connection_command(&ds),
            "PGSSLMODE=require psql -h 10.0.0.5 -p 5433 -U app -d shop"
        );
        let my = DataSource {
            kind: Kind::Mysql,
            port: 3306,
            ssl: SslMode::Prefer,
            ..pg()
        };
        let c = connection_command(&my);
        assert_eq!(c, "mysql -h 10.0.0.5 -P 3306 -u app -p shop");
        assert!(!c.contains("--password"));
        let lite = DataSource {
            kind: Kind::Sqlite,
            path: "/data/my shop.sqlite".into(),
            ..pg()
        };
        assert_eq!(connection_command(&lite), "sqlite3 '/data/my shop.sqlite'");
        assert_eq!(
            env_vars(&lite),
            vec![
                ("DBREAK_SOURCE".to_owned(), "shop prod".to_owned()),
                (
                    "DBREAK_SQLITE".to_owned(),
                    "/data/my shop.sqlite".to_owned()
                )
            ]
        );
    }

    #[test]
    fn pre_connect_runs_in_the_background_of_the_tab() {
        assert_eq!(
            pre_connect_line("cloud-sql-proxy shop --port 5433"),
            "( cloud-sql-proxy shop --port 5433 ) &"
        );
    }

    #[test]
    fn shell_quoting() {
        assert_eq!(sh_quote("abc-1.2"), "abc-1.2");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(sh_quote("a b"), "'a b'");
    }
}
