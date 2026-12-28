//! The terminal state machine around `vt100`: hooks for what the parser
//! leaves to the host (title, replies to queries, bell) and plain-data
//! snapshots the UI draws from.

use std::num::NonZeroU16;

pub use vt100::Color;

/// Lines of history kept per terminal.
pub const SCROLLBACK: usize = 5_000;

/// What the parser reports outside the screen grid.
#[derive(Default)]
pub struct Hooks {
    /// Last OSC 0/2 window title.
    pub title: String,
    /// Bytes to send back to the program (answers to cursor-position and
    /// device-attribute queries); the reader thread writes them to the PTY.
    pub replies: Vec<u8>,
    /// A bell rang since the last snapshot.
    pub bell: bool,
}

impl vt100::Callbacks for Hooks {
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        self.bell = true;
    }

    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title = String::from_utf8_lossy(title).into_owned();
    }

    fn set_window_icon_name(&mut self, _: &mut vt100::Screen, name: &[u8]) {
        // OSC 0 sets both; keep the title when only the icon name comes.
        if self.title.is_empty() {
            self.title = String::from_utf8_lossy(name).into_owned();
        }
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        // One read's worth of queries; nothing real asks for more at once.
        if self.replies.len() > 4096 {
            return;
        }
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c, first) {
            // DSR 6: cursor position report (1-based).
            (None, 'n', 6) => {
                let (r, col) = screen.cursor_position();
                self.replies
                    .extend_from_slice(format!("\x1b[{};{}R", r + 1, col + 1).as_bytes());
            }
            // DSR 5: "terminal OK".
            (None, 'n', 5) => self.replies.extend_from_slice(b"\x1b[0n"),
            // DA1: a VT220-ish terminal with ANSI colour.
            (None, 'c', 0) => self.replies.extend_from_slice(b"\x1b[?62;22c"),
            // DA2 (`CSI > c`).
            (Some(b'>'), 'c', 0) => self.replies.extend_from_slice(b"\x1b[>0;10;1c"),
            _ => {}
        }
    }
}

pub type Parser = vt100::Parser<Hooks>;

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(1)).unwrap_or(NonZeroU16::MIN)
}

/// A parser of `rows` × `cols` with [`SCROLLBACK`] lines of history.
pub fn new_parser(rows: u16, cols: u16) -> Parser {
    vt100::Parser::new_with_callbacks(nz(rows), nz(cols), SCROLLBACK, Hooks::default())
}

/// Resize the parser's screen (the PTY is resized separately).
pub fn resize(parser: &mut Parser, rows: u16, cols: u16) {
    parser.set_size(nz(rows), nz(cols));
}

/// One cell as the UI draws it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TermCell {
    /// The grapheme ("" for a blank cell; may hold combining marks).
    pub text: String,
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    /// Takes two columns (the next cell is its continuation).
    pub wide: bool,
    /// The right half of a wide character: draw nothing.
    pub wide_cont: bool,
}

/// A copy of what is on screen (at a scrollback offset), cheap to draw from
/// without holding the parser lock.
#[derive(Clone, Debug, Default)]
pub struct TermState {
    pub rows: u16,
    pub cols: u16,
    /// Row-major, `rows * cols` cells.
    pub cells: Vec<TermCell>,
    /// Cursor (row, col) on the live screen.
    pub cursor: (u16, u16),
    /// The program wants the cursor shown, and the view is live (offset 0).
    pub cursor_visible: bool,
    /// Lines of history above the screen.
    pub scrollback: usize,
    /// How many lines the view is scrolled up (0 = live).
    pub offset: usize,
    pub title: String,
    pub alt_screen: bool,
    /// DECCKM: arrows send `ESC O x` instead of `ESC [ x`.
    pub app_cursor: bool,
    pub bracketed_paste: bool,
}

impl TermState {
    pub fn cell(&self, row: u16, col: u16) -> Option<&TermCell> {
        if row >= self.rows || col >= self.cols {
            return None;
        }
        self.cells
            .get(usize::from(row) * usize::from(self.cols) + usize::from(col))
    }

    /// The text of one row, trailing blanks trimmed.
    pub fn row_text(&self, row: u16) -> String {
        let mut s = String::new();
        for c in 0..self.cols {
            if let Some(cell) = self.cell(row, c) {
                if cell.wide_cont {
                    continue;
                }
                if cell.text.is_empty() {
                    s.push(' ');
                } else {
                    s.push_str(&cell.text);
                }
            }
        }
        s.trim_end().to_owned()
    }

    /// Absolute line (0 = oldest history line) of screen row `row`.
    pub fn abs_line(&self, row: u16) -> usize {
        self.scrollback - self.offset + usize::from(row)
    }
}

/// Snapshot the screen as seen `offset` lines up in the history (clamped).
/// The parser is left at the live view.
pub fn snapshot(parser: &mut Parser, offset: usize) -> TermState {
    let title = parser.callbacks().title.clone();
    let screen = parser.screen_mut();
    let sb = screen.scrollback_len();
    let offset = offset.min(sb);
    screen.set_scrollback(offset);
    let (rows, cols) = screen.size();
    let (rows, cols) = (rows.get(), cols.get());
    let mut cells = Vec::with_capacity(usize::from(rows) * usize::from(cols));
    for r in 0..rows {
        for c in 0..cols {
            cells.push(match screen.cell(r, c) {
                Some(cell) => TermCell {
                    text: cell.contents().to_owned(),
                    fg: cell.fgcolor(),
                    bg: cell.bgcolor(),
                    bold: cell.bold(),
                    dim: cell.dim(),
                    italic: cell.italic(),
                    underline: cell.underline(),
                    inverse: cell.inverse(),
                    wide: cell.is_wide(),
                    wide_cont: cell.is_wide_continuation(),
                },
                None => TermCell::default(),
            });
        }
    }
    screen.set_scrollback(0);
    TermState {
        rows,
        cols,
        cells,
        cursor: screen.cursor_position(),
        cursor_visible: !screen.hide_cursor() && offset == 0,
        scrollback: sb,
        offset,
        title,
        alt_screen: screen.alternate_screen(),
        app_cursor: screen.application_cursor(),
        bracketed_paste: screen.bracketed_paste(),
    }
}

/// Text of a selection between two (absolute line, column) points, either
/// order, end inclusive. Lines that wrapped join without a newline; trailing
/// blanks are trimmed.
pub fn text_range(parser: &mut Parser, a: (usize, u16), b: (usize, u16)) -> String {
    let (from, to) = if a <= b { (a, b) } else { (b, a) };
    let screen = parser.screen_mut();
    let sb = screen.scrollback_len();
    let (_, cols) = screen.size();
    let cols = cols.get();
    let mut out = String::new();
    for line in from.0..=to.0 {
        // Show the line on row 0 (history) or find its live row.
        let row = if line < sb {
            screen.set_scrollback(sb - line);
            0
        } else {
            screen.set_scrollback(0);
            match u16::try_from(line - sb) {
                Ok(r) if r < screen.size().0.get() => r,
                _ => break,
            }
        };
        let c0 = if line == from.0 { from.1 } else { 0 };
        let c1 = if line == to.0 {
            to.1.min(cols - 1)
        } else {
            cols - 1
        };
        let mut s = String::new();
        let mut c = c0;
        while c <= c1 {
            if let Some(cell) = screen.cell(row, c)
                && !cell.is_wide_continuation()
            {
                if cell.has_contents() {
                    s.push_str(cell.contents());
                } else {
                    s.push(' ');
                }
            }
            c += 1;
        }
        let wrapped = screen.row_wrapped(row);
        out.push_str(if wrapped && line != to.0 {
            &s
        } else {
            s.trim_end()
        });
        if line != to.0 && !wrapped {
            out.push('\n');
        }
    }
    screen.set_scrollback(0);
    out
}

/// Cmd+K: forget the history and blank the screen, cursor home.
pub fn clear(parser: &mut Parser) {
    parser.process(b"\x1b[H\x1b[2J");
    parser.screen_mut().clear_scrollback();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(rows: u16, cols: u16, bytes: &[u8]) -> (Parser, TermState) {
        let mut p = new_parser(rows, cols);
        p.process(bytes);
        let s = snapshot(&mut p, 0);
        (p, s)
    }

    #[test]
    fn plain_text_and_cursor() {
        let (_, s) = feed(4, 10, b"hi\r\nthere");
        assert_eq!(s.row_text(0), "hi");
        assert_eq!(s.row_text(1), "there");
        assert_eq!(s.cursor, (1, 5));
        assert!(s.cursor_visible);
        assert_eq!(s.cells.len(), 40);
    }

    #[test]
    fn sixteen_256_and_truecolor() {
        let (_, s) = feed(
            2,
            10,
            b"\x1b[31mr\x1b[0m\x1b[1;94mb\x1b[38;5;208mo\x1b[48;2;1;2;3mt\x1b[0m",
        );
        assert_eq!(s.cell(0, 0).unwrap().fg, Color::Idx(1));
        let b = s.cell(0, 1).unwrap();
        assert_eq!(b.fg, Color::Idx(12));
        assert!(b.bold);
        assert_eq!(s.cell(0, 2).unwrap().fg, Color::Idx(208));
        assert_eq!(s.cell(0, 3).unwrap().bg, Color::Rgb(1, 2, 3));
        assert_eq!(s.cell(0, 4).unwrap().fg, Color::Default);
    }

    #[test]
    fn text_attributes() {
        let (_, s) = feed(1, 8, b"\x1b[3mi\x1b[0;4mu\x1b[0;7mv\x1b[0;2md\x1b[0m");
        assert!(s.cell(0, 0).unwrap().italic);
        assert!(s.cell(0, 1).unwrap().underline);
        assert!(s.cell(0, 2).unwrap().inverse);
        assert!(s.cell(0, 3).unwrap().dim);
        assert!(!s.cell(0, 4).unwrap().italic);
    }

    #[test]
    fn cursor_moves_and_hide() {
        let (_, s) = feed(5, 10, b"\x1b[3;4HX\x1b[2AY\x1b[?25l");
        assert_eq!(s.cell(2, 3).unwrap().text, "X");
        assert_eq!(s.cell(0, 4).unwrap().text, "Y");
        assert_eq!(s.cursor, (0, 5));
        assert!(!s.cursor_visible);
    }

    #[test]
    fn scrollback_keeps_old_lines() {
        let mut bytes = Vec::new();
        for i in 0..10 {
            bytes.extend_from_slice(format!("line{i}\r\n").as_bytes());
        }
        let (mut p, s) = feed(3, 10, &bytes);
        // 10 lines + the empty cursor line on a 3-row screen: 8 in history.
        assert_eq!(s.scrollback, 8);
        assert_eq!(s.row_text(0), "line8");
        let up = snapshot(&mut p, 3);
        assert_eq!(up.offset, 3);
        assert_eq!(up.row_text(0), "line5");
        assert!(!up.cursor_visible);
        assert_eq!(up.abs_line(0), 5);
        // Clamped to the history there is.
        assert_eq!(snapshot(&mut p, 999).row_text(0), "line0");
        // The parser is back at the live view.
        assert_eq!(snapshot(&mut p, 0).row_text(0), "line8");
    }

    #[test]
    fn clear_screen_and_history() {
        let (mut p, s) = feed(2, 10, b"a\r\nb\r\nc\r\nd");
        assert!(s.scrollback > 0);
        // ED 2 blanks the screen.
        p.process(b"\x1b[2J");
        let s = snapshot(&mut p, 0);
        assert_eq!(s.row_text(0), "");
        assert!(s.scrollback > 0);
        clear(&mut p);
        let s = snapshot(&mut p, 0);
        assert_eq!(s.scrollback, 0);
        assert_eq!(s.cursor, (0, 0));
    }

    #[test]
    fn alternate_screen_round_trip() {
        let (mut p, s) = feed(3, 12, b"shell$ \x1b[?1049h\x1b[Hfull screen");
        assert!(s.alt_screen);
        assert_eq!(s.row_text(0), "full screen");
        p.process(b"\x1b[?1049l");
        let s = snapshot(&mut p, 0);
        assert!(!s.alt_screen);
        assert_eq!(s.row_text(0), "shell$");
    }

    #[test]
    fn modes_for_input() {
        let (_, s) = feed(2, 10, b"\x1b[?1h\x1b[?2004h");
        assert!(s.app_cursor);
        assert!(s.bracketed_paste);
    }

    #[test]
    fn title_and_queries_answered() {
        let (mut p, s) = feed(5, 20, b"\x1b]2;psql: shop\x07\x1b[2;3H\x1b[6n\x1b[c\x07");
        assert_eq!(s.title, "psql: shop");
        let hooks = p.callbacks_mut();
        assert_eq!(hooks.replies, b"\x1b[2;3R\x1b[?62;22c");
        assert!(hooks.bell);
    }

    #[test]
    fn wide_characters_take_two_cells() {
        let (_, s) = feed(1, 6, "a漢b".as_bytes());
        assert!(s.cell(0, 1).unwrap().wide);
        assert!(s.cell(0, 2).unwrap().wide_cont);
        assert_eq!(s.cell(0, 3).unwrap().text, "b");
        assert_eq!(s.row_text(0), "a漢b");
    }

    #[test]
    fn selection_text_across_history_and_wraps() {
        let (mut p, _) = feed(2, 5, b"one\r\ntwo\r\nabcdefgh\r\nx");
        // History: one, two, abcde (wrapped) ; screen: fgh, x.
        assert_eq!(text_range(&mut p, (0, 0), (1, 4)), "one\ntwo");
        assert_eq!(text_range(&mut p, (1, 1), (0, 1)), "ne\ntw");
        assert_eq!(text_range(&mut p, (2, 2), (3, 4)), "cdefgh");
        assert_eq!(text_range(&mut p, (3, 0), (4, 0)), "fgh\nx");
    }
}
