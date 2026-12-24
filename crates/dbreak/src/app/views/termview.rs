//! W2a: the built-in terminal, drawn in the tool window's `Terminal` tab.
//! A strip of terminal tabs (`+` new, `×` close) over a cell grid painted
//! with IBM Plex Mono; keys go to the shell while the grid has focus
//! (click it; Esc Esc or a click elsewhere gives focus back).
//!
//! The engine (PTY, parser, key bytes) is `crate::term`; this file is the
//! egui side only.

use std::path::{Path, PathBuf};

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Margin, Pos2, Rect, RichText, Sense, Stroke, Vec2, pos2, vec2};

use super::*;
#[cfg(feature = "demo")]
use crate::logging::LogErr;
use dbreak_term::input::{self as tin, Key as TKey, Mods};
use dbreak_term::{Color as TColor, SpawnOptions, TermState, Terminal};

/// Two Esc presses this close (seconds) give the focus back to the app.
const ESC_ESC: f64 = 0.4;
/// Wait this long (seconds) for the pane size to settle before resizing.
const RESIZE_DEBOUNCE: f64 = 0.08;

/// One terminal in the strip.
pub(super) struct TermTab {
    pub uid: u64,
    pub term: Terminal,
    /// Tab label: the data source's name, else the shell's.
    pub label: String,
    /// Last snapshot and the engine generation it was taken at.
    state: TermState,
    seen: u64,
    /// Lines scrolled up into the history (0 = live).
    offset: usize,
    /// Selection: anchor and head as (absolute line, column).
    sel: Option<((usize, u16), (usize, u16))>,
    /// A size waiting for the debounce, and since when.
    pending: Option<((u16, u16), f64)>,
    last_esc: f64,
    scroll_acc: f32,
    /// When the bell last rang (a short flash of the frame).
    bell_at: f64,
    /// X1: bound to a prod data source (red strip: psql is not guarded).
    pub prod: bool,
}

/// Everything a new terminal needs besides the PTY size.
pub(super) struct TermSpec {
    pub label: String,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// Typed into the shell once it starts (the pre-connect command).
    pub type_in: Vec<String>,
    /// Program override (demo runs use `/bin/sh` with a plain prompt).
    pub shell: Option<String>,
    pub args: Option<Vec<String>>,
    /// X1: the data source is prod (the tab gets the warning strip).
    pub prod: bool,
}

/// Arguments that make the shell a login shell (PATH from the profile, as
/// in a terminal app).
fn login_args(shell: &str) -> Vec<String> {
    let name = dbreak_term::pty::shell_name(shell);
    if matches!(name.as_str(), "zsh" | "bash" | "fish" | "ksh") {
        vec!["-l".into()]
    } else {
        Vec::new()
    }
}

/// X1: the one-line warning over a terminal bound to a prod data source.
pub(super) const PROD_STRIP_TEXT: &str = "prod · psql bypasses DBreak's read-only guard";

fn prod_strip(ui: &mut egui::Ui) {
    let p = pal(ui);
    egui::Frame::new()
        .fill(p.danger_bg)
        .inner_margin(Margin::symmetric(S2 as i8, 0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_height(24.0);
                ui.label(RichText::new(icon::WARNING).color(p.danger));
                ui.label(
                    RichText::new(PROD_STRIP_TEXT)
                        .color(p.text)
                        .size(FS_SMALL + 1.0),
                )
                .on_hover_text(
                    "statements typed here go straight to the server: no prod guard, \
                         no confirmation, no linter",
                );
            });
        });
}

/// Folder name for the header (never the full path: no home dir on screen).
pub(super) fn base_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}

// ------------------------------------------------------------ colours

/// xterm's 256-colour table (16–231 cube, 232–255 greys).
/// The first 16 come from the theme (X2).
pub(super) fn indexed(i: u8, ansi: &[Color32; 16]) -> Color32 {
    match i {
        0..=15 => ansi[usize::from(i)],
        16..=231 => {
            let i = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color32::from_rgb(level(i / 36), level((i / 6) % 6), level(i % 6))
        }
        _ => {
            let g = 8 + (i - 232) * 10;
            Color32::from_rgb(g, g, g)
        }
    }
}

/// A cell colour; `None` = the default (the caller's fg / bg).
fn resolve(c: TColor, ansi: &[Color32; 16]) -> Option<Color32> {
    match c {
        TColor::Default => None,
        TColor::Idx(i) => Some(indexed(i, ansi)),
        TColor::Rgb(r, g, b) => Some(Color32::from_rgb(r, g, b)),
    }
}

/// Final (fg, bg) of a cell: bold brightens the 8 basic colours, inverse
/// swaps, dim fades the text. `bg` is `None` when it is the pane's.
fn cell_colors(
    cell: &dbreak_term::TermCell,
    ansi: &[Color32; 16],
    fg0: Color32,
    bg0: Color32,
) -> (Color32, Option<Color32>) {
    let fg_c = match cell.fg {
        TColor::Idx(i) if cell.bold && i < 8 => TColor::Idx(i + 8),
        c => c,
    };
    let mut fg = resolve(fg_c, ansi).unwrap_or(fg0);
    let mut bg = resolve(cell.bg, ansi);
    if cell.inverse {
        let b = bg.unwrap_or(bg0);
        bg = Some(fg);
        fg = b;
    }
    if cell.dim {
        fg = fg.gamma_multiply(0.6);
    }
    (fg, bg)
}

// ------------------------------------------------------------ the tab

impl DBreakApp {
    /// Open a terminal tab from `spec` and bring the Terminal tool tab up.
    pub(super) fn spawn_term(&mut self, spec: TermSpec) {
        let ctx = self.ctx.clone();
        let shell = spec
            .shell
            .clone()
            .unwrap_or_else(dbreak_term::pty::default_shell);
        let args = spec.args.clone().unwrap_or_else(|| login_args(&shell));
        let (rows, cols) = self.term.last_size.unwrap_or((24, 100));
        let opts = SpawnOptions {
            shell: Some(shell),
            args,
            cwd: spec.cwd.clone(),
            env: spec.env,
            env_remove: terminal::SECRET_VARS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            rows,
            cols,
        };
        match Terminal::spawn(opts, move || ctx.request_repaint()) {
            Ok(term) => {
                for line in &spec.type_in {
                    let mut b = line.clone().into_bytes();
                    b.push(b'\r');
                    term.write(&b);
                }
                self.term.uid += 1;
                let label = if spec.label.is_empty() {
                    term.shell.clone()
                } else {
                    spec.label
                };
                self.log(
                    format!("terminal: {} in {}", term.shell, base_name(&spec.cwd)),
                    false,
                );
                self.term.tabs.push(TermTab {
                    uid: self.term.uid,
                    term,
                    label,
                    state: TermState::default(),
                    seen: 0,
                    offset: 0,
                    sel: None,
                    pending: None,
                    last_esc: f64::NEG_INFINITY,
                    scroll_acc: 0.0,
                    bell_at: f64::NEG_INFINITY,
                    prod: spec.prod,
                });
                self.term.active = self.term.tabs.len() - 1;
                self.term.focus_req = true;
                self.focus_tool = Some(Tab::Terminal);
            }
            Err(e) => {
                self.log(format!("terminal: {e:#}"), true);
                self.notify(ToastKind::Error, format!("terminal: {e:#}"));
            }
        }
    }

    /// A plain shell in the workspace directory (the `+` button).
    pub(super) fn new_plain_terminal(&mut self) {
        let cwd = self.terminal_dir();
        self.spawn_term(TermSpec {
            label: String::new(),
            cwd,
            env: Vec::new(),
            type_in: Vec::new(),
            shell: None,
            args: None,
            prod: false,
        });
    }

    fn close_term(&mut self, i: usize) {
        if i < self.term.tabs.len() {
            // Dropping the tab kills the shell. Its grid (`push_id(uid)`)
            // keeps no egui state of its own: an allocated rect and focus
            // only, nothing for `egui_gc` to remove.
            self.term.tabs.remove(i);
        }
        self.term.active = self.term.active.min(self.term.tabs.len().saturating_sub(1));
    }

    /// The `Terminal` tool tab: the strip, then the active terminal; the
    /// empty state when none is open.
    pub(super) fn terminal_view(&mut self, ui: &mut egui::Ui) {
        if self.term.tabs.is_empty() {
            self.terminal_empty(ui);
            return;
        }
        let p = pal(ui);
        let mut pick = None;
        let mut close = None;
        let mut add = false;
        egui::Frame::new()
            .fill(p.surface)
            .inner_margin(Margin::symmetric(S1 as i8, 2))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, t) in self.term.tabs.iter().enumerate() {
                        let on = i == self.term.active;
                        let mut text = if t.prod {
                            format!("{}  {}  ●", icon::TERMINAL, t.label)
                        } else {
                            format!("{}  {}", icon::TERMINAL, t.label)
                        };
                        if t.term.exited() {
                            text.push_str("  (exited)");
                        }
                        let r = ui.add(
                            egui::Button::new(RichText::new(text).size(FS_SMALL).color(
                                if t.prod {
                                    p.danger
                                } else if on {
                                    p.text
                                } else {
                                    p.text_dim
                                },
                            ))
                            .frame_when_inactive(on)
                            .fill(if on {
                                p.bg
                            } else {
                                Color32::TRANSPARENT
                            }),
                        );
                        if r.clicked() {
                            pick = Some(i);
                        }
                        if r.middle_clicked() {
                            close = Some(i);
                        }
                    }
                    if w::icon_button(ui, icon::PLUS, "new terminal (workspace folder)").clicked() {
                        add = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if w::icon_button(ui, icon::X, "close this terminal (ends the shell)")
                            .clicked()
                        {
                            close = Some(self.term.active);
                        }
                        if let Some(t) = self.term.tabs.get(self.term.active) {
                            let st = &t.state;
                            let mut info = format!(
                                "{} · {}  {}×{}",
                                t.term.shell,
                                base_name(&t.term.cwd),
                                st.cols,
                                st.rows
                            );
                            if st.offset > 0 {
                                info = format!("↑{} lines · {info}", st.offset);
                            }
                            ui.label(RichText::new(info).size(FS_SMALL).color(p.text_faint))
                                .on_hover_text(if st.title.is_empty() {
                                    "shell · folder  columns×rows".to_owned()
                                } else {
                                    st.title.clone()
                                });
                        }
                    });
                });
            });
        if let Some(i) = pick {
            self.term.active = i;
            self.term.focus_req = true;
        }
        if let Some(i) = close {
            self.close_term(i);
        }
        if add {
            self.new_plain_terminal();
        }
        if self.term.tabs.is_empty() {
            return;
        }
        let focus_req = std::mem::take(&mut self.term.focus_req);
        let ai = self.term.active;
        // X1: a prod terminal says, on one red line, that the read-only
        // guard does not cover it, and keeps a red bar down its left edge.
        if self.term.tabs[ai].prod {
            prod_strip(ui);
        }
        let grid_top = ui.cursor().top();
        let tab = &mut self.term.tabs[ai];
        let (size, copied, grid) = ui
            .push_id(tab.uid, |ui| term_grid(ui, tab, focus_req))
            .inner;
        self.term.grid_id = Some(grid);
        if self.term.tabs[ai].prod {
            let r = ui.max_rect();
            ui.painter().rect_filled(
                Rect::from_min_max(pos2(r.left(), grid_top), pos2(r.left() + 3.0, r.bottom())),
                0.0,
                p.danger,
            );
        }
        if let Some(s) = size {
            self.term.last_size = Some(s);
        }
        if copied {
            self.notify(ToastKind::Info, "copied");
        }
    }

    /// No terminal open: offer one.
    fn terminal_empty(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        let mut act = None;
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.5 - 70.0).max(S3));
            ui.label(RichText::new(icon::TERMINAL).size(34.0).color(p.text_faint));
            ui.add_space(S2);
            ui.label(
                RichText::new("No terminal open")
                    .family(crate::ui::tokens::semibold())
                    .size(14.0)
                    .color(p.text_dim),
            );
            ui.label(
                RichText::new(
                    "A shell inside DBreak. \"Open terminal here\" adds this console's \
                     data source environment (no password).",
                )
                .size(FS_SMALL)
                .color(p.text_faint),
            );
            ui.add_space(S2);
            let can = self.console_source(self.active).is_some();
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() - 520.0).max(0.0) / 2.0);
                if w::icon_label_button(
                    ui,
                    true,
                    icon::TERMINAL,
                    "Open terminal",
                    "a shell in the workspace folder",
                )
                .clicked()
                {
                    act = Some(0);
                }
                if w::icon_label_button(
                    ui,
                    can,
                    icon::TERMINAL_WINDOW,
                    "Open terminal here",
                    "a shell with this console's data source environment",
                )
                .clicked()
                {
                    act = Some(1);
                }
                if w::icon_label_button(
                    ui,
                    can,
                    icon::ARROW_SQUARE_OUT,
                    "Open in external terminal",
                    "your terminal app, same environment",
                )
                .clicked()
                {
                    act = Some(2);
                }
            });
        });
        match act {
            Some(0) => self.new_plain_terminal(),
            Some(1) => self.open_terminal(),
            Some(2) => self.open_external_terminal(),
            _ => {}
        }
    }
}

// ------------------------------------------------------------ demos

#[cfg(feature = "demo")]
/// The 16-colour / 256-colour / truecolor test the `terminal-colors` demo
/// runs (plain POSIX sh).
const COLOR_TEST: &str = r#"e=$(printf '\033')
printf 'ANSI 16\n'
for i in 0 1 2 3 4 5 6 7; do printf "${e}[3${i}m color$i ${e}[0m"; done; printf '\n'
for i in 0 1 2 3 4 5 6 7; do printf "${e}[1;3${i}m  bold$i ${e}[0m"; done; printf '\n'
for i in 0 1 2 3 4 5 6 7; do printf "${e}[4${i}m        ${e}[0m"; done; printf '\n'
for i in 0 1 2 3 4 5 6 7; do printf "${e}[10${i}m        ${e}[0m"; done; printf '\n'
printf "${e}[1mbold${e}[0m ${e}[2mdim${e}[0m ${e}[3mitalic${e}[0m ${e}[4munderline${e}[0m ${e}[7minverse${e}[0m  ภาษาไทย ok\n"
printf '\n256 colours\n'
i=16
while [ $i -lt 232 ]; do
  printf "${e}[48;5;${i}m  ${e}[0m"
  i=$((i+1))
  if [ $(( (i-16) % 36 )) -eq 0 ]; then printf '\n'; fi
done
i=232
while [ $i -lt 256 ]; do printf "${e}[48;5;${i}m   ${e}[0m"; i=$((i+1)); done; printf '\n'
printf '\ntruecolor\n'
c=0
while [ $c -lt 72 ]; do
  r=$((255 - c * 255 / 71)); g=$((c * 510 / 71)); b=$((c * 255 / 71))
  if [ $g -gt 255 ]; then g=$((510 - g)); fi
  printf "${e}[48;2;${r};${g};${b}m ${e}[0m"
  c=$((c+1))
done
printf '  24-bit\n'
"#;

impl DBreakApp {
    #[cfg(feature = "demo")]
    /// Demo shell: `/bin/sh` with a plain prompt, a throwaway HOME and a
    /// folder under the temp dir — no rc files, no home path, no host name
    /// on screen. `psql` from Homebrew's keg-only libpq is put on PATH.
    fn demo_term_spec(&mut self, label: &str, env: Vec<(String, String)>) -> Option<TermSpec> {
        let home = std::env::temp_dir().join("dbreak-demo-term");
        let cwd = home.join("breakfast");
        std::fs::create_dir_all(&cwd).ok()?;
        let mut env = env;
        let mut path = std::env::var("PATH").unwrap_or_default();
        for keg in ["/opt/homebrew/opt/libpq/bin", "/usr/local/opt/libpq/bin"] {
            if Path::new(keg).join("psql").exists() {
                path = format!("{keg}:{path}");
            }
        }
        env.extend([
            ("HOME".to_owned(), home.to_string_lossy().into_owned()),
            ("PS1".to_owned(), "dbreak $ ".to_owned()),
            ("ENV".to_owned(), String::new()),
            (
                "BASH_SILENCE_DEPRECATION_WARNING".to_owned(),
                "1".to_owned(),
            ),
            ("PATH".to_owned(), path),
        ]);
        Some(TermSpec {
            label: label.to_owned(),
            cwd,
            env,
            type_in: Vec::new(),
            shell: Some("/bin/sh".into()),
            args: Some(Vec::new()),
            prod: false,
        })
    }

    #[cfg(feature = "demo")]
    /// W2a demos. `terminal`: a tab for the demo source, `psql` (env only,
    /// password from a throwaway `.pgpass`) and `\dt`. `terminal-colors`:
    /// the colour test. `DemoStep::Ready` = ready for the shot.
    pub(super) fn term_demo(&mut self, mode: &str) {
        let screen_has = |app: &Self, needle: &str| {
            app.term.tabs.get(app.term.active).is_some_and(|t| {
                let st = t.term.snapshot(0);
                (0..st.rows).any(|r| st.row_text(r).contains(needle))
            })
        };
        match self.demo_state {
            DemoStep::Start => {
                let env = if mode == "terminal" {
                    if self.tables().is_empty() {
                        return;
                    }
                    let Some(si) = self.console_source(self.active) else {
                        return;
                    };
                    let ds = self.sources[si].ds.clone();
                    let mut env = terminal::env_vars(&ds);
                    // psql reads the password from this file (demo DB only).
                    let home = std::env::temp_dir().join("dbreak-demo-term");
                    let pass = home.join("pgpass");
                    if let Some(pw) = self.secrets.get(&ds.id)
                        && std::fs::create_dir_all(&home).is_ok()
                        && std::fs::write(
                            &pass,
                            format!("{}:{}:*:{}:{pw}\n", ds.host, ds.port, ds.user),
                        )
                        .is_ok()
                    {
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            std::fs::set_permissions(&pass, std::fs::Permissions::from_mode(0o600))
                                .log_warn("restrict the demo .pgpass");
                        }
                        env.push(("PGPASSFILE".into(), pass.to_string_lossy().into_owned()));
                    }
                    env.push(("PAGER".into(), "cat".into()));
                    (ds.name, env)
                } else {
                    ("sh".to_owned(), Vec::new())
                };
                let Some(mut spec) = self.demo_term_spec(&env.0, env.1) else {
                    return;
                };
                // X1: the `terminal` shot shows the prod strip (the demo
                // source stands in for a prod one; psql only runs `\dt`).
                spec.prod = mode == "terminal";
                if mode == "terminal-colors" {
                    std::fs::write(spec.cwd.join("colors.sh"), COLOR_TEST)
                        .log_warn("write the demo colors.sh");
                }
                self.tool_top_fraction = Some(if mode == "terminal" { 0.34 } else { 0.2 });
                self.spawn_term(spec);
                self.demo_state = DemoStep::Step(1);
            }
            // Start typing once the grid follows the pane (no resize mid-shot).
            DemoStep::Step(1)
                if screen_has(self, "dbreak $")
                    && self
                        .term
                        .tabs
                        .get(self.term.active)
                        .is_some_and(|t| Some(t.term.size()) == self.term.last_size) =>
            {
                let line: &[u8] = if mode == "terminal" {
                    b"psql\r"
                } else {
                    b"clear; sh colors.sh\r"
                };
                self.term.tabs[self.term.active].term.write(line);
                self.demo_state = DemoStep::Step(2);
            }
            DemoStep::Step(2)
                if mode == "terminal" && (screen_has(self, "=>") || screen_has(self, "=#")) =>
            {
                self.term.tabs[self.term.active].term.write(b"\\dt\r");
                self.demo_state = DemoStep::Step(4);
            }
            DemoStep::Step(2) if mode != "terminal" && screen_has(self, "24-bit") => {
                self.demo_state = DemoStep::Ready
            }
            DemoStep::Step(4) if screen_has(self, "rows)") => self.demo_state = DemoStep::Ready,
            _ => {}
        }
        // Shells answer on their own thread; keep polling.
        self.ctx
            .request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// Map an egui key to a terminal key.
fn term_key(k: Key) -> Option<TKey> {
    use egui::Key as K;
    Some(match k {
        K::Enter => TKey::Enter,
        K::Backspace => TKey::Backspace,
        K::Tab => TKey::Tab,
        K::Escape => TKey::Escape,
        K::ArrowUp => TKey::Up,
        K::ArrowDown => TKey::Down,
        K::ArrowLeft => TKey::Left,
        K::ArrowRight => TKey::Right,
        K::Home => TKey::Home,
        K::End => TKey::End,
        K::PageUp => TKey::PageUp,
        K::PageDown => TKey::PageDown,
        K::Insert => TKey::Insert,
        K::Delete => TKey::Delete,
        K::F1 => TKey::F(1),
        K::F2 => TKey::F(2),
        K::F3 => TKey::F(3),
        K::F4 => TKey::F(4),
        K::F5 => TKey::F(5),
        K::F6 => TKey::F(6),
        K::F7 => TKey::F(7),
        K::F8 => TKey::F(8),
        K::F9 => TKey::F(9),
        K::F10 => TKey::F(10),
        K::F11 => TKey::F(11),
        K::F12 => TKey::F(12),
        _ => return None,
    })
}

/// The character a letter / symbol key stands for (for Ctrl+key).
fn key_char(k: Key) -> Option<char> {
    let name = k.symbol_or_name();
    let mut cs = name.chars();
    match (cs.next(), cs.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    }
}

/// Grid cell under `pos` (clamped to the grid).
fn cell_at(pos: Pos2, origin: Pos2, cell: Vec2, st: &TermState) -> (u16, u16) {
    let col = ((pos.x - origin.x) / cell.x).floor();
    let row = ((pos.y - origin.y) / cell.y).floor();
    let clamp = |v: f32, n: u16| v.clamp(0.0, f32::from(n.max(1) - 1)) as u16;
    (clamp(row, st.rows), clamp(col, st.cols))
}

/// Draw terminal `t` in the rest of `ui` and handle its input. Returns the
/// grid size (rows, cols) and whether the selection was copied.
/// Draw a terminal's grid: (its size in cells, text copied this frame,
/// the grid's widget id for the focus check of `terminal.toggle`).
fn term_grid(
    ui: &mut egui::Ui,
    t: &mut TermTab,
    focus_req: bool,
) -> (Option<(u16, u16)>, bool, egui::Id) {
    let p = pal(ui);
    let font = FontId::monospace(crate::ui::tokens::term_font_size());
    let (cw, ch) = ui.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
    let cell = vec2(cw.max(1.0), ch.max(1.0));
    let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, p.term.bg);
    let inner = rect.shrink2(vec2(6.0, 4.0));
    let origin = inner.min;
    let now = ui.input(|i| i.time);

    // Resize the PTY to the pane, once the size has settled.
    let want = (
        ((inner.height() / cell.y).floor() as u16).max(2),
        ((inner.width() / cell.x).floor() as u16).max(10),
    );
    if want != t.term.size() {
        match t.pending {
            Some((s, since)) if s == want && now - since >= RESIZE_DEBOUNCE => {
                t.term.resize(want.0, want.1);
                t.pending = None;
            }
            Some((s, _)) if s == want => {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(40));
            }
            _ => {
                t.pending = Some((want, now));
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(90));
            }
        }
    }

    // Focus: click to type; Esc Esc or a click elsewhere gives it back.
    let id = resp.id;
    if focus_req || resp.clicked() || resp.drag_started() {
        resp.request_focus();
    }
    let focused = resp.has_focus() || ui.memory(|m| m.has_focus(id));
    if focused {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            )
        });
        let outside = ui.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| !rect.contains(pos))
        });
        if outside {
            ui.memory_mut(|m| m.surrender_focus(id));
        }
    }

    // Snapshot when the engine changed or the view moved.
    let refresh = |t: &mut TermTab| {
        t.state = t.term.snapshot(t.offset);
        t.offset = t.state.offset;
        t.seen = t.term.generation();
    };
    if t.term.generation() != t.seen || t.state.offset != t.offset {
        refresh(t);
    }

    // Wheel: history on the normal screen, arrow keys on the alternate one
    // (less, man, vim scroll that way).
    let mut copied = false;
    if resp.hovered() {
        let dy = ui.input(|i| i.smooth_scroll_delta.y);
        if dy != 0.0 {
            t.scroll_acc += dy;
            let lines = (t.scroll_acc / cell.y).trunc();
            if lines != 0.0 {
                t.scroll_acc -= lines * cell.y;
                let n = lines.abs() as usize;
                if t.state.alt_screen {
                    let k = if lines > 0.0 { TKey::Up } else { TKey::Down };
                    let b = tin::encode_key(k, Mods::default(), t.state.app_cursor);
                    t.term.write(&b.repeat(n));
                } else if lines > 0.0 {
                    t.offset = (t.offset + n).min(t.state.scrollback);
                } else {
                    t.offset = t.offset.saturating_sub(n);
                }
            }
            ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
        }
    }

    // Selection by cell, in absolute lines so it survives scrolling.
    if let Some(pos) = resp.interact_pointer_pos() {
        let (r, c) = cell_at(pos, origin, cell, &t.state);
        let at = (t.state.abs_line(r), c);
        if resp.drag_started() {
            t.sel = Some((at, at));
        } else if resp.dragged()
            && let Some((a, _)) = t.sel
        {
            t.sel = Some((a, at));
        }
    }
    if resp.clicked() {
        t.sel = None;
    }

    // Keyboard.
    if focused {
        let mut out: Vec<u8> = Vec::new();
        let mac = cfg!(target_os = "macos");
        let st = &t.state;
        let mut clear = false;
        let mut copy = false;
        let mut leave = false;
        ui.input_mut(|i| {
            let events = std::mem::take(&mut i.events);
            let mut keep = Vec::with_capacity(events.len());
            for e in events {
                let used = match &e {
                    egui::Event::Text(s) => {
                        out.extend_from_slice(s.as_bytes());
                        true
                    }
                    egui::Event::Paste(s) => {
                        out.extend(tin::paste_bytes(s, st.bracketed_paste));
                        true
                    }
                    egui::Event::Copy => {
                        if mac || t.sel.is_some_and(|(a, b)| a != b) {
                            copy = true;
                        } else {
                            out.push(0x03);
                        }
                        true
                    }
                    egui::Event::Cut if !mac => {
                        out.push(0x18);
                        true
                    }
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        if mac && modifiers.mac_cmd {
                            // ⌘K clears; other ⌘ shortcuts stay global.
                            if *key == Key::K {
                                clear = true;
                                true
                            } else {
                                false
                            }
                        } else if *key == Key::Escape && modifiers.is_none() {
                            if now - t.last_esc < ESC_ESC {
                                leave = true;
                                t.last_esc = f64::NEG_INFINITY;
                            } else {
                                out.push(0x1b);
                                t.last_esc = now;
                            }
                            true
                        } else if let Some(k) = term_key(*key) {
                            let m = Mods {
                                shift: modifiers.shift,
                                alt: modifiers.alt,
                                ctrl: modifiers.ctrl,
                            };
                            out.extend(tin::encode_key(k, m, st.app_cursor));
                            true
                        } else if modifiers.ctrl
                            && let Some(b) = key_char(*key).and_then(tin::ctrl_byte)
                        {
                            if modifiers.alt {
                                out.push(0x1b);
                            }
                            out.push(b);
                            true
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                if !used {
                    keep.push(e);
                }
            }
            i.events = keep;
        });
        if clear {
            t.term.clear();
            t.term.write(b"\x0c");
            t.sel = None;
            t.offset = 0;
        }
        if copy && let Some((a, b)) = t.sel {
            let text = t.term.text_range(a, b);
            if !text.is_empty() {
                ui.ctx().copy_text(text);
                copied = true;
            }
        }
        if leave {
            ui.memory_mut(|m| m.surrender_focus(id));
        }
        if !out.is_empty() {
            t.term.write(&out);
            t.offset = 0;
            t.sel = None;
        }
    }
    if t.term.generation() != t.seen || t.state.offset != t.offset {
        refresh(t);
    }

    let g = GridPaint {
        painter: &painter,
        origin,
        cell,
        font: &font,
        focused,
        p,
    };
    paint_grid(&g, &t.state, t.sel);
    if t.term.exited() {
        painter.text(
            pos2(inner.right(), inner.bottom()),
            egui::Align2::RIGHT_BOTTOM,
            "process exited · × closes",
            FontId::proportional(FS_SMALL),
            p.text_faint,
        );
    }
    if t.term.take_bell() {
        t.bell_at = now;
    }
    let ringing = now - t.bell_at < 0.2;
    if ringing {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(60));
    }
    if focused || ringing {
        let c = if ringing {
            p.yolk
        } else {
            p.accent.gamma_multiply(0.5)
        };
        painter.rect_stroke(
            rect.shrink(0.5),
            0.0,
            Stroke::new(1.0, c),
            egui::StrokeKind::Inside,
        );
    }
    (Some(want), copied, id)
}

/// Where and how the terminal's cell grid is painted.
struct GridPaint<'a> {
    painter: &'a egui::Painter,
    /// Top-left of cell (0, 0) on screen.
    origin: Pos2,
    /// Size of one cell.
    cell: Vec2,
    font: &'a FontId,
    /// The terminal has keyboard focus (solid cursor).
    focused: bool,
    p: &'a Palette,
}

fn paint_grid(g: &GridPaint<'_>, st: &TermState, sel: Option<((usize, u16), (usize, u16))>) {
    let GridPaint {
        painter,
        origin,
        cell,
        font,
        focused,
        p,
    } = *g;
    let fg0 = p.term.fg;
    let bg0 = p.term.bg;
    let ansi = &p.term.ansi;
    let sel = sel
        .filter(|(a, b)| a != b)
        .map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
    let x_of = |c: u16| origin.x + f32::from(c) * cell.x;
    for r in 0..st.rows {
        let y = origin.y + f32::from(r) * cell.y;
        let line = st.abs_line(r);
        // Backgrounds, merged into runs.
        let mut c = 0;
        while c < st.cols {
            let Some(cl) = st.cell(r, c) else { break };
            let (_, bg) = cell_colors(cl, ansi, fg0, bg0);
            let start = c;
            c += 1;
            while c < st.cols
                && st
                    .cell(r, c)
                    .is_some_and(|n| cell_colors(n, ansi, fg0, bg0).1 == bg)
            {
                c += 1;
            }
            if let Some(bg) = bg {
                painter.rect_filled(
                    Rect::from_min_max(pos2(x_of(start), y), pos2(x_of(c), y + cell.y)),
                    0.0,
                    bg,
                );
            }
        }
        // Selection.
        if let Some(((l0, c0), (l1, c1))) = sel
            && line >= l0
            && line <= l1
        {
            let a = if line == l0 { c0 } else { 0 };
            let b = if line == l1 { c1 + 1 } else { st.cols };
            painter.rect_filled(
                Rect::from_min_max(pos2(x_of(a), y), pos2(x_of(b.min(st.cols)), y + cell.y)),
                0.0,
                p.term.selection,
            );
        }
        // Text: runs of plain ASCII in one style as one galley; anything
        // else (Thai, CJK, symbols) cell by cell so the grid stays aligned.
        let mut c = 0;
        while c < st.cols {
            let Some(cl) = st.cell(r, c) else { break };
            if cl.wide_cont || (cl.text.is_empty() || cl.text == " ") && !cl.underline {
                c += 1;
                continue;
            }
            let (fg, _) = cell_colors(cl, ansi, fg0, bg0);
            let key = (fg, cl.bold, cl.italic, cl.underline);
            let ascii = |s: &str| s.len() == 1 && s.is_ascii();
            let start = c;
            let mut text = String::new();
            if ascii(&cl.text) || cl.text.is_empty() {
                while c < st.cols {
                    let Some(n) = st.cell(r, c) else { break };
                    let blank = n.text.is_empty();
                    if !(ascii(&n.text) || blank)
                        || n.wide_cont
                        || (
                            cell_colors(n, ansi, fg0, bg0).0,
                            n.bold,
                            n.italic,
                            n.underline,
                        ) != key
                    {
                        break;
                    }
                    text.push_str(if blank { " " } else { &n.text });
                    c += 1;
                }
            } else {
                text.push_str(&cl.text);
                c += if cl.wide { 2 } else { 1 };
            }
            draw_run(painter, &text, pos2(x_of(start), y), font, key);
        }
    }
    // Cursor: a block when focused, an outline otherwise.
    if st.cursor_visible {
        let (r, c) = st.cursor;
        if r < st.rows && c < st.cols {
            let wide = st.cell(r, c).is_some_and(|x| x.wide);
            let rect = Rect::from_min_size(
                pos2(x_of(c), origin.y + f32::from(r) * cell.y),
                vec2(cell.x * if wide { 2.0 } else { 1.0 }, cell.y),
            );
            if focused {
                painter.rect_filled(rect, 1.0, p.term.cursor);
                if let Some(cl) = st.cell(r, c)
                    && !cl.text.is_empty()
                {
                    draw_run(
                        painter,
                        &cl.text,
                        rect.min,
                        font,
                        (p.term.bg, cl.bold, cl.italic, cl.underline),
                    );
                }
            } else {
                painter.rect_stroke(
                    rect.shrink(0.5),
                    1.0,
                    Stroke::new(1.0, p.text_dim),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
}

/// One run of text in one style. Bold is drawn twice, half a pixel apart
/// (only the regular weight of Plex Mono is bundled).
fn draw_run(
    painter: &egui::Painter,
    text: &str,
    at: Pos2,
    font: &FontId,
    (fg, bold, italic, underline): (Color32, bool, bool, bool),
) {
    let mut job = LayoutJob::default();
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font.clone(),
            color: fg,
            italics: italic,
            underline: if underline {
                Stroke::new(1.0, fg)
            } else {
                Stroke::NONE
            },
            ..Default::default()
        },
    );
    let galley = painter.layout_job(job);
    if bold {
        painter.galley(at + vec2(0.5, 0.0), galley.clone(), fg);
    }
    painter.galley(at, galley, fg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_table() {
        let dark = &crate::ui::tokens::dark().term.ansi;
        let light_pal = Palette::of_theme(crate::theme::fallback(crate::theme::Kind::Light));
        let light = &light_pal.term.ansi;
        assert_eq!(indexed(1, dark), dark[1]);
        assert_eq!(indexed(9, light), light[9]);
        assert_ne!(dark[1], light[1]);
        assert_eq!(indexed(16, dark), Color32::from_rgb(0, 0, 0));
        assert_eq!(indexed(231, dark), Color32::from_rgb(255, 255, 255));
        assert_eq!(indexed(196, dark), Color32::from_rgb(255, 0, 0));
        assert_eq!(indexed(232, dark), Color32::from_rgb(8, 8, 8));
        assert_eq!(indexed(255, dark), Color32::from_rgb(238, 238, 238));
    }

    #[test]
    fn bold_brightens_and_inverse_swaps() {
        let fg0 = Color32::WHITE;
        let bg0 = Color32::BLACK;
        let dark = &crate::ui::tokens::dark().term.ansi;
        let c = dbreak_term::TermCell {
            fg: TColor::Idx(1),
            bold: true,
            ..Default::default()
        };
        assert_eq!(cell_colors(&c, dark, fg0, bg0), (indexed(9, dark), None));
        let inv = dbreak_term::TermCell {
            inverse: true,
            ..Default::default()
        };
        assert_eq!(cell_colors(&inv, dark, fg0, bg0), (bg0, Some(fg0)));
    }

    #[test]
    fn keys_map_and_header_shows_folder_only() {
        assert_eq!(term_key(Key::ArrowUp), Some(TKey::Up));
        assert_eq!(term_key(Key::A), None);
        assert_eq!(key_char(Key::C), Some('C'));
        assert_eq!(base_name(Path::new("/home/someone/ws/shop")), "shop");
        assert_eq!(login_args("/bin/zsh"), vec!["-l".to_owned()]);
        assert!(login_args("/bin/sh").is_empty());
    }
}
