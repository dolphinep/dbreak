//! Keys → the bytes an xterm-compatible terminal sends to the program.
//! UI-free so it can be tested; the view maps egui keys onto [`Key`].

/// Keys that are not plain text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// F1–F12.
    F(u8),
}

/// Modifier state relevant to the encoding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl Mods {
    /// xterm's modifier parameter (1 + shift + 2·alt + 4·ctrl), 1 = none.
    fn param(self) -> u8 {
        1 + u8::from(self.shift) + 2 * u8::from(self.alt) + 4 * u8::from(self.ctrl)
    }
}

/// Bytes for `key`. `app_cursor` = DECCKM is on (arrows / Home / End as
/// `ESC O x`, what full-screen programs ask for).
pub fn encode_key(key: Key, mods: Mods, app_cursor: bool) -> Vec<u8> {
    let m = mods.param();
    // Cursor-style keys: ESC [ x, ESC O x, or ESC [ 1 ; m x with modifiers.
    let cursor = |c: u8| -> Vec<u8> {
        if m > 1 {
            format!("\x1b[1;{m}{}", c as char).into_bytes()
        } else if app_cursor {
            vec![0x1b, b'O', c]
        } else {
            vec![0x1b, b'[', c]
        }
    };
    // Tilde keys: ESC [ n ~ or ESC [ n ; m ~.
    let tilde = |n: u8| -> Vec<u8> {
        if m > 1 {
            format!("\x1b[{n};{m}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let alt = |b: Vec<u8>| -> Vec<u8> {
        if mods.alt {
            let mut v = vec![0x1b];
            v.extend(b);
            v
        } else {
            b
        }
    };
    match key {
        Key::Enter => alt(vec![b'\r']),
        Key::Backspace => alt(vec![if mods.ctrl { 0x08 } else { 0x7f }]),
        Key::Tab if mods.shift => b"\x1b[Z".to_vec(),
        Key::Tab => alt(vec![b'\t']),
        Key::Escape => vec![0x1b],
        Key::Up => cursor(b'A'),
        Key::Down => cursor(b'B'),
        Key::Right => cursor(b'C'),
        Key::Left => cursor(b'D'),
        Key::Home => cursor(b'H'),
        Key::End => cursor(b'F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F(n @ 1..=4) => {
            let c = b'P' + (n - 1);
            if m > 1 {
                format!("\x1b[1;{m}{}", c as char).into_bytes()
            } else {
                vec![0x1b, b'O', c]
            }
        }
        Key::F(n @ 5..=12) => {
            const CODES: [u8; 8] = [15, 17, 18, 19, 20, 21, 23, 24];
            tilde(CODES[usize::from(n - 5)])
        }
        Key::F(_) => Vec::new(),
    }
}

/// Ctrl+`c` as a control byte (Ctrl+A = 0x01 … Ctrl+Z = 0x1a, Ctrl+[ = ESC,
/// Ctrl+Space / Ctrl+@ = NUL, …), `None` for keys without one.
pub fn ctrl_byte(c: char) -> Option<u8> {
    match c.to_ascii_lowercase() {
        c @ 'a'..='z' => Some(c as u8 - b'a' + 1),
        ' ' | '@' | '2' => Some(0),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '-' | '7' => Some(0x1f),
        '/' => Some(0x1f),
        _ => None,
    }
}

const PASTE_END: &str = "\x1b[201~";

/// Pasted text: newlines as CR (what Enter sends), wrapped in the
/// bracketed-paste markers when the program turned them on (and with any
/// end marker inside the text removed, so a paste cannot end early).
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let body = text.replace("\r\n", "\n").replace('\n', "\r");
    if bracketed {
        // Again until none is left: removing one can join another.
        let mut body = body;
        while body.contains(PASTE_END) {
            body = body.replace(PASTE_END, "");
        }
        format!("\x1b[200~{body}{PASTE_END}").into_bytes()
    } else {
        body.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Mods = Mods {
        shift: false,
        alt: false,
        ctrl: false,
    };

    #[test]
    fn plain_keys() {
        assert_eq!(encode_key(Key::Enter, NONE, false), b"\r");
        assert_eq!(encode_key(Key::Backspace, NONE, false), b"\x7f");
        assert_eq!(encode_key(Key::Tab, NONE, false), b"\t");
        assert_eq!(encode_key(Key::Escape, NONE, false), b"\x1b");
        assert_eq!(encode_key(Key::Delete, NONE, false), b"\x1b[3~");
        assert_eq!(encode_key(Key::PageDown, NONE, false), b"\x1b[6~");
        assert_eq!(encode_key(Key::F(1), NONE, false), b"\x1bOP");
        assert_eq!(encode_key(Key::F(5), NONE, false), b"\x1b[15~");
    }

    #[test]
    fn arrows_follow_cursor_mode_and_modifiers() {
        assert_eq!(encode_key(Key::Up, NONE, false), b"\x1b[A");
        assert_eq!(encode_key(Key::Up, NONE, true), b"\x1bOA");
        assert_eq!(encode_key(Key::Home, NONE, false), b"\x1b[H");
        assert_eq!(encode_key(Key::End, NONE, true), b"\x1bOF");
        let ctrl = Mods { ctrl: true, ..NONE };
        assert_eq!(encode_key(Key::Right, ctrl, true), b"\x1b[1;5C");
        let shift = Mods {
            shift: true,
            ..NONE
        };
        assert_eq!(encode_key(Key::Tab, shift, false), b"\x1b[Z");
        assert_eq!(encode_key(Key::Delete, shift, false), b"\x1b[3;2~");
    }

    #[test]
    fn control_bytes() {
        assert_eq!(ctrl_byte('c'), Some(3));
        assert_eq!(ctrl_byte('C'), Some(3));
        assert_eq!(ctrl_byte('a'), Some(1));
        assert_eq!(ctrl_byte('z'), Some(26));
        assert_eq!(ctrl_byte('['), Some(0x1b));
        assert_eq!(ctrl_byte(' '), Some(0));
        assert_eq!(ctrl_byte('1'), None);
    }

    #[test]
    fn paste_converts_newlines_and_brackets() {
        assert_eq!(paste_bytes("a\nb\r\nc", false), b"a\rb\rc");
        assert_eq!(
            paste_bytes("x\x1b[201~y", true),
            b"\x1b[200~xy\x1b[201~".to_vec()
        );
        assert_eq!(
            paste_bytes("x\x1b[2\x1b[201~01~y", true),
            b"\x1b[200~xy\x1b[201~".to_vec()
        );
    }
}
