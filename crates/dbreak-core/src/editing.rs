//! W4a: editor commands on a text + caret / selection model (pure, UI-free).
//!
//! Offsets are byte offsets into the text, always on char boundaries. A
//! selection is `anchor..head` (head = where the caret blinks); an empty one
//! is a plain caret. Every command returns the new text and selection(s);
//! the console applies them to its `TextEdit`.

use std::ops::Range;

use crate::format::{self, Flavor, Kind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Sel {
    pub anchor: usize,
    pub head: usize,
}

impl Sel {
    pub fn caret(at: usize) -> Self {
        Self {
            anchor: at,
            head: at,
        }
    }

    pub fn new(anchor: usize, head: usize) -> Self {
        Self { anchor, head }
    }

    /// Sorted byte range.
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    fn map(self, f: impl Fn(usize) -> usize) -> Self {
        Self {
            anchor: f(self.anchor),
            head: f(self.head),
        }
    }
}

/// Result of a single-selection command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub text: String,
    pub sel: Sel,
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at.min(text.len())]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0)
}

fn line_end(text: &str, at: usize) -> usize {
    let at = at.min(text.len());
    text[at..].find('\n').map(|i| at + i).unwrap_or(text.len())
}

/// Char column of `at` on its line.
fn column(text: &str, at: usize) -> usize {
    text[line_start(text, at)..at].chars().count()
}

/// Byte offset of char column `col` on the line starting at `ls` (clamped).
fn at_column(text: &str, ls: usize, col: usize) -> usize {
    let le = line_end(text, ls);
    text[ls..le]
        .char_indices()
        .nth(col)
        .map(|(b, _)| ls + b)
        .unwrap_or(le)
}

fn prev_char(text: &str, at: usize) -> usize {
    text[..at]
        .chars()
        .next_back()
        .map(|c| at - c.len_utf8())
        .unwrap_or(0)
}

fn next_char(text: &str, at: usize) -> usize {
    text[at..]
        .chars()
        .next()
        .map(|c| at + c.len_utf8())
        .unwrap_or(at)
}

/// Lines touched by `sel`: start of the first line .. end of the last line
/// (without its newline). A selection ending at column 0 of a later line
/// does not include that line.
pub fn lines_of(text: &str, sel: Sel) -> Range<usize> {
    let r = sel.range();
    let mut end = r.end;
    if !sel.is_empty() && end > r.start && line_start(text, end) == end {
        end -= 1;
    }
    line_start(text, r.start)..line_end(text, end)
}

/// A set of non-overlapping replacements, applied together.
struct Changes(Vec<(Range<usize>, String)>);

impl Changes {
    fn apply(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for (r, s) in &self.0 {
            out.push_str(&text[at..r.start]);
            out.push_str(s);
            at = r.end;
        }
        out.push_str(&text[at..]);
        out
    }

    /// New offset of old offset `p`. Inside a replaced range: its end. An
    /// insertion exactly at `p` pushes it right unless `left`.
    fn map_with(&self, p: usize, left: bool) -> usize {
        let mut delta: isize = 0;
        for (r, s) in &self.0 {
            if r.is_empty() {
                if r.start < p || (r.start == p && !left) {
                    delta += s.len() as isize;
                }
            } else if r.end <= p {
                delta += s.len() as isize - r.len() as isize;
            } else if r.start < p {
                return (r.start as isize + delta) as usize + s.len();
            }
        }
        (p as isize + delta) as usize
    }

    fn map(&self, p: usize) -> usize {
        self.map_with(p, false)
    }

    /// Map a selection: a caret moves right of insertions, a range keeps
    /// insertions at its start inside.
    fn map_sel(&self, sel: Sel) -> Sel {
        if sel.is_empty() {
            return Sel::caret(self.map(sel.head));
        }
        let r = sel.range();
        let (a, b) = (self.map_with(r.start, true), self.map(r.end));
        if sel.anchor <= sel.head {
            Sel::new(a, b)
        } else {
            Sel::new(b, a)
        }
    }
}

// ------------------------------------------------------------- comments

/// ⌘/: comment / uncomment the lines of the selection with `--`. With a
/// plain caret the caret then moves to the next line (repeatable).
pub fn toggle_line_comment(text: &str, sel: Sel) -> Edit {
    let span = lines_of(text, sel);
    let mut starts = vec![span.start];
    for (i, c) in text[span.clone()].char_indices() {
        if c == '\n' {
            starts.push(span.start + i + 1);
        }
    }
    let lines: Vec<Range<usize>> = starts.iter().map(|&s| s..line_end(text, s)).collect();
    let blank = |r: &Range<usize>| text[r.clone()].trim().is_empty();
    let indent = |r: &Range<usize>| {
        text[r.clone()].len() - text[r.clone()].trim_start_matches([' ', '\t']).len()
    };
    let all_commented = lines
        .iter()
        .filter(|r| !blank(r))
        .all(|r| text[r.start + indent(r)..r.end].starts_with("--"))
        && lines.iter().any(|r| !blank(r));
    let mut ch = Vec::new();
    if all_commented {
        for r in lines.iter().filter(|r| !blank(r)) {
            let at = r.start + indent(r);
            let len = if text[at..r.end].starts_with("-- ") {
                3
            } else {
                2
            };
            ch.push((at..at + len, String::new()));
        }
    } else {
        let min = lines
            .iter()
            .filter(|r| !blank(r))
            .map(indent)
            .min()
            .unwrap_or(0);
        for r in &lines {
            if !blank(r) || lines.len() == 1 {
                let at = r.start + min.min(r.len());
                ch.push((at..at, "-- ".to_owned()));
            }
        }
    }
    let ch = Changes(ch);
    let new_text = ch.apply(text);
    let mut new_sel = ch.map_sel(sel);
    if sel.is_empty() {
        // Same column, next line (stays put on the last line).
        let col = column(text, sel.head);
        let next = line_end(&new_text, new_sel.head);
        if next < new_text.len() {
            new_sel = Sel::caret(at_column(&new_text, next + 1, col));
        }
    }
    Edit {
        text: new_text,
        sel: new_sel,
    }
}

/// ⌥⌘/: wrap the selection in `/* */`, or unwrap it; with a caret, unwrap
/// the block comment around it or insert an empty one.
pub fn toggle_block_comment(text: &str, sel: Sel, flavor: Flavor) -> Edit {
    let r = sel.range();
    if !sel.is_empty() {
        let s = &text[r.clone()];
        let t = s.trim();
        if t.starts_with("/*") && t.ends_with("*/") && t.len() >= 4 {
            let lead = s.len() - s.trim_start().len();
            let open = r.start + lead;
            let close = open + t.len() - 2;
            let inner_start = if text[open + 2..].starts_with(' ') && open + 3 <= close {
                open + 3
            } else {
                open + 2
            };
            let inner_end = if close > inner_start && text[..close].ends_with(' ') {
                close - 1
            } else {
                close
            };
            let inner = text[inner_start..inner_end].to_owned();
            let ch = Changes(vec![(open..close + 2, inner.clone())]);
            return Edit {
                text: ch.apply(text),
                sel: Sel::new(open, open + inner.len()),
            };
        }
        let wrapped = format!("/* {s} */");
        let ch = Changes(vec![(r.clone(), wrapped)]);
        return Edit {
            text: ch.apply(text),
            sel: Sel::new(r.start + 3, r.end + 3),
        };
    }
    let at = sel.head;
    let inside = format::tokenize(text, flavor)
        .into_iter()
        .find(|t| t.kind == Kind::BlockComment && t.range.start < at && at < t.range.end);
    if let Some(t) = inside {
        let inner_sel = Sel::new(t.range.start, t.range.end);
        let e = toggle_block_comment(text, inner_sel, flavor);
        let shift = if text[t.range.start + 2..].starts_with(' ') {
            3
        } else {
            2
        };
        let caret = at
            .saturating_sub(shift)
            .max(t.range.start)
            .min(e.sel.range().end);
        return Edit {
            text: e.text,
            sel: Sel::caret(caret),
        };
    }
    let ch = Changes(vec![(at..at, "/*  */".to_owned())]);
    Edit {
        text: ch.apply(text),
        sel: Sel::caret(at + 3),
    }
}

// ---------------------------------------------------------------- lines

/// ⌘D: duplicate the line (caret) or the selection (the copy is selected).
pub fn duplicate(text: &str, sel: Sel) -> Edit {
    if sel.is_empty() {
        let ls = line_start(text, sel.head);
        let le = line_end(text, sel.head);
        let line = &text[ls..le];
        let mut out = String::with_capacity(text.len() + line.len() + 1);
        out.push_str(&text[..le]);
        out.push('\n');
        out.push_str(line);
        out.push_str(&text[le..]);
        return Edit {
            text: out,
            sel: Sel::caret(sel.head + line.len() + 1),
        };
    }
    let r = sel.range();
    let copy = &text[r.clone()];
    let mut out = String::with_capacity(text.len() + copy.len());
    out.push_str(&text[..r.end]);
    out.push_str(copy);
    out.push_str(&text[r.end..]);
    let n = copy.len();
    Edit {
        text: out,
        sel: if sel.anchor <= sel.head {
            Sel::new(r.end, r.end + n)
        } else {
            Sel::new(r.end + n, r.end)
        },
    }
}

/// ⌥⇧↑ / ⌥⇧↓: move the selected lines one line up / down.
pub fn move_lines(text: &str, sel: Sel, up: bool) -> Edit {
    let span = lines_of(text, sel);
    let block = &text[span.clone()];
    if up {
        if span.start == 0 {
            return Edit {
                text: text.to_owned(),
                sel,
            };
        }
        let ps = line_start(text, span.start - 1);
        let prev = &text[ps..span.start - 1];
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..ps]);
        out.push_str(block);
        out.push('\n');
        out.push_str(prev);
        out.push_str(&text[span.end..]);
        let d = prev.len() + 1;
        Edit {
            text: out,
            sel: sel.map(|p| p - d),
        }
    } else {
        if span.end >= text.len() {
            return Edit {
                text: text.to_owned(),
                sel,
            };
        }
        let ne = line_end(text, span.end + 1);
        let next = &text[span.end + 1..ne];
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..span.start]);
        out.push_str(next);
        out.push('\n');
        out.push_str(block);
        out.push_str(&text[ne..]);
        let d = next.len() + 1;
        Edit {
            text: out,
            sel: sel.map(|p| (p + d).min(text.len())),
        }
    }
}

/// ⇧⌘K: delete the selected lines; the caret keeps its column.
pub fn delete_lines(text: &str, sel: Sel) -> Edit {
    let span = lines_of(text, sel);
    let col = column(text, sel.head);
    let cut = if span.end < text.len() {
        span.start..span.end + 1
    } else if span.start > 0 {
        span.start - 1..span.end
    } else {
        span.clone()
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..cut.start]);
    out.push_str(&text[cut.end..]);
    let ls = line_start(&out, cut.start.min(out.len()));
    Edit {
        sel: Sel::caret(at_column(&out, ls, col)),
        text: out,
    }
}

/// ⌃⇧J: join the selected lines (or this line and the next) with one space.
pub fn join_lines(text: &str, sel: Sel) -> Edit {
    let mut span = lines_of(text, sel);
    if !text[span.clone()].contains('\n') {
        if span.end >= text.len() {
            return Edit {
                text: text.to_owned(),
                sel,
            };
        }
        span.end = line_end(text, span.end + 1);
    }
    let mut ch = Vec::new();
    let mut i = span.start;
    let mut first_join = None;
    while let Some(nl) = text[i..span.end].find('\n').map(|k| i + k) {
        let before = text[..nl].trim_end_matches([' ', '\t']).len().max(i);
        let after =
            nl + 1 + (text[nl + 1..].len() - text[nl + 1..].trim_start_matches([' ', '\t']).len());
        let after = after.min(span.end.max(nl + 1));
        let joiner = if after >= text.len()
            || text[after..].starts_with('\n')
            || before == line_start(text, nl)
        {
            ""
        } else {
            " "
        };
        first_join.get_or_insert(before);
        ch.push((before..after, joiner.to_owned()));
        i = after;
    }
    let ch = Changes(ch);
    let out = ch.apply(text);
    let caret = first_join.map(|b| ch.map(b)).unwrap_or(sel.head);
    Edit {
        text: out,
        sel: if sel.is_empty() {
            Sel::caret(caret)
        } else {
            ch.map_sel(sel)
        },
    }
}

// ----------------------------------------------------------- selection

fn word_byte(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The identifier under / just before `at` (unquoted word chars).
pub fn word_at(text: &str, at: usize) -> Option<Range<usize>> {
    let at = at.min(text.len());
    let mut s = at;
    while s > 0 {
        let p = prev_char(text, s);
        if !text[p..s].chars().all(word_byte) {
            break;
        }
        s = p;
    }
    let mut e = at;
    while e < text.len() {
        let n = next_char(text, e);
        if !text[e..n].chars().all(word_byte) {
            break;
        }
        e = n;
    }
    (s < e).then_some(s..e)
}

/// ⌥↑ extend selection: word → statement → whole text.
pub fn expand_selection(text: &str, sel: Sel, flavor: Flavor) -> Sel {
    let r = sel.range();
    if let Some(w) = word_at(text, r.start)
        && w.start <= r.start
        && r.end <= w.end
        && w != r
    {
        return Sel::new(w.start, w.end);
    }
    let stmts = crate::sql::split(flavor, text);
    if let Some(s) = stmts
        .iter()
        .find(|s| s.range.start <= r.start && r.end <= s.range.end && s.range != r)
    {
        return Sel::new(s.range.start, s.range.end);
    }
    // The caret in the gap after a statement picks that statement.
    if sel.is_empty()
        && let Some(s) = crate::sql::select_to_run(flavor, text, r.start, None)
            .into_iter()
            .next()
        && s.range != r
    {
        return Sel::new(s.range.start, s.range.end);
    }
    Sel::new(0, text.len())
}

/// Occurrences to rename: the identifier under the caret within its statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameTarget {
    /// The name as written at the caret (unquoted text for `"x"` / `` `x` ``).
    pub name: String,
    pub ranges: Vec<Range<usize>>,
}

/// ⇧F6: every occurrence of the identifier under the caret in the current
/// statement. Unquoted names match case-insensitively; quoted names match
/// exactly. Strings, comments, keywords-in-strings are never touched.
pub fn rename_targets(text: &str, caret: usize, flavor: Flavor) -> Option<RenameTarget> {
    let toks = format::tokenize(text, flavor);
    let hit = toks.iter().find(|t| {
        matches!(t.kind, Kind::Word | Kind::Quoted)
            && t.range.start <= caret
            && caret <= t.range.end
    })?;
    let stmt = crate::sql::split(flavor, text)
        .into_iter()
        .map(|s| s.range)
        .find(|r| r.start <= hit.range.start && hit.range.end <= r.end)
        .unwrap_or(0..text.len());
    let raw = &text[hit.range.clone()];
    let ranges: Vec<Range<usize>> = if hit.kind == Kind::Quoted {
        toks.iter()
            .filter(|t| {
                t.kind == Kind::Quoted
                    && stmt.start <= t.range.start
                    && t.range.end <= stmt.end
                    && &text[t.range.clone()] == raw
            })
            .map(|t| t.range.clone())
            .collect()
    } else {
        toks.iter()
            .filter(|t| {
                t.kind == Kind::Word
                    && stmt.start <= t.range.start
                    && t.range.end <= stmt.end
                    && text[t.range.clone()].eq_ignore_ascii_case(raw)
            })
            .map(|t| t.range.clone())
            .collect()
    };
    let name = if hit.kind == Kind::Quoted && raw.len() >= 2 {
        let q = raw.as_bytes()[0] as char;
        raw[1..].strip_suffix(q).unwrap_or(&raw[1..]).to_owned()
    } else {
        raw.to_owned()
    };
    Some(RenameTarget { name, ranges })
}

/// Replace every range with `new` (ranges from `rename_targets`).
pub fn apply_rename(text: &str, ranges: &[Range<usize>], new: &str) -> String {
    let mut sorted = ranges.to_vec();
    sorted.sort_by_key(|r| r.start);
    Changes(sorted.into_iter().map(|r| (r, new.to_owned())).collect()).apply(text)
}

// ---------------------------------------------------------- multi-caret

/// Sort carets and merge overlapping / equal ones.
pub fn normalize(sels: &mut Vec<Sel>) {
    sels.sort_by_key(|s| (s.range().start, s.range().end));
    let mut out: Vec<Sel> = Vec::with_capacity(sels.len());
    for s in sels.drain(..) {
        if let Some(last) = out.last_mut() {
            let (a, b) = (last.range(), s.range());
            if b.start < a.end || (a == b) || (a.is_empty() && b.is_empty() && a.start == b.start) {
                let merged = a.start.min(b.start)..a.end.max(b.end);
                *last = Sel::new(merged.start, merged.end);
                continue;
            }
        }
        out.push(s);
    }
    *sels = out;
}

/// Apply one replacement per caret (computed from the old text), keeping
/// the order of `sels`; returns the new text and carets.
fn edit_each(
    text: &str,
    sels: &[Sel],
    f: impl Fn(&str, Sel) -> (Range<usize>, String),
) -> (String, Vec<Sel>) {
    let mut order: Vec<usize> = (0..sels.len()).collect();
    order.sort_by_key(|&i| sels[i].range().start);
    let mut edits: Vec<(usize, Range<usize>, String)> = Vec::new();
    for &i in &order {
        let (r, s) = f(text, sels[i]);
        // Overlapping edits (two carets in one deletion): keep the first.
        if edits.last().is_some_and(|(_, prev, _)| r.start < prev.end) {
            continue;
        }
        edits.push((i, r, s));
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut delta: isize = 0;
    let mut carets = vec![None; sels.len()];
    for (i, r, s) in &edits {
        out.push_str(&text[at..r.start]);
        out.push_str(s);
        at = r.end;
        let new_end = (r.start as isize + delta) as usize + s.len();
        carets[*i] = Some(Sel::caret(new_end));
        delta += s.len() as isize - r.len() as isize;
    }
    out.push_str(&text[at..]);
    let mut v: Vec<Sel> = carets.into_iter().flatten().collect();
    normalize(&mut v);
    (out, v)
}

/// Typing: replace every selection with `s`.
pub fn insert_all(text: &str, sels: &[Sel], s: &str) -> (String, Vec<Sel>) {
    edit_each(text, sels, |_, sel| (sel.range(), s.to_owned()))
}

/// Backspace at every caret (deletes the selection when there is one).
pub fn backspace_all(text: &str, sels: &[Sel]) -> (String, Vec<Sel>) {
    edit_each(text, sels, |t, sel| {
        if sel.is_empty() {
            (prev_char(t, sel.head)..sel.head, String::new())
        } else {
            (sel.range(), String::new())
        }
    })
}

/// Forward delete at every caret.
pub fn delete_all(text: &str, sels: &[Sel]) -> (String, Vec<Sel>) {
    edit_each(text, sels, |t, sel| {
        if sel.is_empty() {
            (sel.head..next_char(t, sel.head), String::new())
        } else {
            (sel.range(), String::new())
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

/// Move every caret; `extend` keeps the anchors (shift + arrow).
pub fn move_all(text: &str, sels: &[Sel], m: Motion, extend: bool) -> Vec<Sel> {
    let mut v: Vec<Sel> = sels
        .iter()
        .map(|s| {
            if !extend && !s.is_empty() && matches!(m, Motion::Left | Motion::Right) {
                let r = s.range();
                return Sel::caret(if m == Motion::Left { r.start } else { r.end });
            }
            let h = s.head;
            let head = match m {
                Motion::Left => prev_char(text, h),
                Motion::Right => next_char(text, h),
                Motion::Home => line_start(text, h),
                Motion::End => line_end(text, h),
                Motion::Up => {
                    let ls = line_start(text, h);
                    if ls == 0 {
                        0
                    } else {
                        at_column(text, line_start(text, ls - 1), column(text, h))
                    }
                }
                Motion::Down => {
                    let le = line_end(text, h);
                    if le >= text.len() {
                        text.len()
                    } else {
                        at_column(text, le + 1, column(text, h))
                    }
                }
            };
            if extend {
                Sel::new(s.anchor, head)
            } else {
                Sel::caret(head)
            }
        })
        .collect();
    normalize(&mut v);
    v
}

/// ⌥⌘↓ / ⌥⌘↑: one more caret on the line below the last caret (above the
/// first), same column.
pub fn add_caret_vertical(text: &str, sels: &[Sel], down: bool) -> Vec<Sel> {
    let mut v = sels.to_vec();
    let edge = if down {
        sels.iter().map(|s| s.head).max()
    } else {
        sels.iter().map(|s| s.head).min()
    };
    // The column comes from the caret the column started at (the other
    // edge), so a short line in between does not pull it left.
    let origin = if down {
        sels.iter().map(|s| s.head).min()
    } else {
        sels.iter().map(|s| s.head).max()
    };
    if let (Some(h), Some(o)) = (edge, origin) {
        let col = column(text, o);
        if down {
            let le = line_end(text, h);
            if le < text.len() {
                v.push(Sel::caret(at_column(text, le + 1, col)));
            }
        } else {
            let ls = line_start(text, h);
            if ls > 0 {
                v.push(Sel::caret(at_column(text, line_start(text, ls - 1), col)));
            }
        }
    }
    normalize(&mut v);
    v
}

/// ⌘G: select the word under the last caret, or add the next occurrence of
/// the last selection's text (wrapping around) as one more selection.
pub fn add_next_occurrence(text: &str, sels: &[Sel]) -> Vec<Sel> {
    let mut v = sels.to_vec();
    let Some(last) = sels.iter().max_by_key(|s| s.range().end).copied() else {
        return v;
    };
    if last.is_empty() {
        if let Some(w) = word_at(text, last.head) {
            v.retain(|s| *s != last);
            v.push(Sel::new(w.start, w.end));
        }
        normalize(&mut v);
        return v;
    }
    let r = last.range();
    let needle = &text[r.clone()];
    let taken: Vec<Range<usize>> = sels.iter().map(|s| s.range()).collect();
    let found = text[r.end..]
        .match_indices(needle)
        .map(|(i, _)| r.end + i)
        .chain(text[..r.start].match_indices(needle).map(|(i, _)| i))
        .find(|&i| !taken.contains(&(i..i + needle.len())));
    if let Some(i) = found {
        v.push(Sel::new(i, i + needle.len()));
    }
    normalize(&mut v);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review H7, the rename twin: an unterminated name ending in Thai.
    #[test]
    fn rename_takes_an_unterminated_quoted_name() {
        let text = "select \"ก";
        let t = rename_targets(text, 8, Flavor::Postgres);
        assert!(t.is_none_or(|t| t.name == "ก"));
    }

    /// Text with `|` as the caret, or `[` `]` as a selection (anchor at `[`).
    fn parse(marked: &str) -> (String, Sel) {
        let text: String = marked
            .chars()
            .filter(|c| !matches!(c, '|' | '[' | ']'))
            .collect();
        if let Some(c) = marked.find('|') {
            return (text, Sel::caret(c));
        }
        let a = marked.find('[').unwrap();
        let b = marked.find(']').unwrap() - 1;
        (text, Sel::new(a, b))
    }

    fn show(e: &Edit) -> String {
        let mut s = e.text.clone();
        if e.sel.is_empty() {
            s.insert(e.sel.head, '|');
        } else {
            let r = e.sel.range();
            s.insert(r.end, ']');
            s.insert(r.start, '[');
        }
        s
    }

    fn run(f: impl Fn(&str, Sel) -> Edit, marked: &str) -> String {
        let (t, s) = parse(marked);
        show(&f(&t, s))
    }

    #[test]
    fn line_comment_toggles_and_moves_down() {
        assert_eq!(
            run(toggle_line_comment, "sel|ect 1;\nselect 2;"),
            "-- select 1;\nsel|ect 2;"
        );
        assert_eq!(
            run(toggle_line_comment, "-- select 1;\n|select 2;"),
            "-- select 1;\n-- |select 2;"
        );
        // Uncomment, both lines selected; indentation kept.
        assert_eq!(run(toggle_line_comment, "  [-- a\n  -- b]"), "  [a\n  b]");
        // Mixed lines: comment them all at the smallest indent.
        assert_eq!(
            run(toggle_line_comment, "[a\n  -- b\n]c"),
            "[-- a\n--   -- b\n]c"
        );
    }

    #[test]
    fn block_comment_wraps_and_unwraps() {
        let f = |t: &str, s: Sel| toggle_block_comment(t, s, Flavor::Postgres);
        assert_eq!(run(f, "select [a, b] from t"), "select /* [a, b] */ from t");
        assert_eq!(run(f, "select [/* a, b */] from t"), "select [a, b] from t");
        assert_eq!(run(f, "select /* a, |b */ from t"), "select a, |b from t");
        assert_eq!(run(f, "select |"), "select /* | */");
    }

    #[test]
    fn duplicate_line_or_selection() {
        assert_eq!(run(duplicate, "a\nb|c\nd"), "a\nbc\nb|c\nd");
        assert_eq!(run(duplicate, "x [ab] y"), "x ab[ab] y");
    }

    #[test]
    fn move_lines_up_and_down() {
        let up = |t: &str, s: Sel| move_lines(t, s, true);
        let down = |t: &str, s: Sel| move_lines(t, s, false);
        assert_eq!(run(up, "a\nb|b\nc"), "b|b\na\nc");
        assert_eq!(run(down, "a\nb|b\nc"), "a\nc\nb|b");
        assert_eq!(run(up, "a|\nb"), "a|\nb");
        assert_eq!(run(down, "a\nb|"), "a\nb|");
        assert_eq!(run(down, "[a\nb\n]c"), "c\n[a\nb]");
    }

    #[test]
    fn delete_line_keeps_column() {
        assert_eq!(run(delete_lines, "abc\nd|ef\nghi"), "abc\ng|hi");
        assert_eq!(run(delete_lines, "abc\nde|f"), "ab|c");
        assert_eq!(run(delete_lines, "on|ly"), "|");
    }

    #[test]
    fn join_lines_with_one_space() {
        assert_eq!(
            run(join_lines, "select a,|\n    b\nfrom t"),
            "select a,| b\nfrom t"
        );
        assert_eq!(
            run(join_lines, "[select a\n  from t\n  where x]"),
            "[select a from t where x]"
        );
        assert_eq!(run(join_lines, "last|"), "last|");
    }

    #[test]
    fn expand_selection_word_statement_all() {
        let text = "select id from menu;\nselect 2;";
        let caret = Sel::caret(9);
        let w = expand_selection(text, caret, Flavor::Postgres);
        assert_eq!(&text[w.range()], "id");
        let s = expand_selection(text, w, Flavor::Postgres);
        assert_eq!(&text[s.range()], "select id from menu");
        let all = expand_selection(text, s, Flavor::Postgres);
        assert_eq!(all.range(), 0..text.len());
    }

    #[test]
    fn rename_alias_within_the_statement_only() {
        let text = "select o.id, O.total from orders o where o.id > 1 and 'o.x' <> '' -- o\n;\nselect o.id from orders o;";
        let caret = text.find("o where").unwrap();
        let t = rename_targets(text, caret, Flavor::Postgres).unwrap();
        assert_eq!(t.name, "o");
        // o.id, O.total, orders o, o.id — not the string, comment or next statement.
        assert_eq!(t.ranges.len(), 4);
        let out = apply_rename(text, &t.ranges, "ord");
        assert!(out.starts_with(
            "select ord.id, ord.total from orders ord where ord.id > 1 and 'o.x' <> '' -- o\n;"
        ));
        assert!(out.ends_with("select o.id from orders o;"));
    }

    #[test]
    fn rename_quoted_identifier_matches_exactly() {
        let text = "select \"Total\", total from t where \"Total\" > 0";
        let t = rename_targets(text, 9, Flavor::Postgres).unwrap();
        assert_eq!(t.name, "Total");
        assert_eq!(t.ranges.len(), 2);
        let t = rename_targets("select `a` from `t` where `a` = 1", 9, Flavor::Mysql).unwrap();
        assert_eq!(t.ranges.len(), 2);
    }

    #[test]
    fn typing_at_several_carets() {
        let text = "a\nb\nc";
        let sels = vec![Sel::caret(1), Sel::caret(3), Sel::caret(5)];
        let (t, s) = insert_all(text, &sels, ",");
        assert_eq!(t, "a,\nb,\nc,");
        assert_eq!(s, vec![Sel::caret(2), Sel::caret(5), Sel::caret(8)]);
        let (t, s) = backspace_all(&t, &s);
        assert_eq!(t, text);
        assert_eq!(s, sels);
        let (t, _) = delete_all("xay", &[Sel::caret(0), Sel::caret(2)]);
        assert_eq!(t, "a");
    }

    #[test]
    fn selections_are_replaced_and_multibyte_is_safe() {
        let text = "ไทย ไทย";
        let sels = vec![Sel::new(0, 9), Sel::new(10, 19)];
        let (t, s) = insert_all(text, &sels, "x");
        assert_eq!(t, "x x");
        assert_eq!(s, vec![Sel::caret(1), Sel::caret(3)]);
        let (t, _) = backspace_all(text, &[Sel::caret(9)]);
        assert_eq!(t, "ไท ไทย");
    }

    #[test]
    fn carets_move_together_and_merge() {
        let text = "abc\nde\nfghi";
        let sels = vec![Sel::caret(2), Sel::caret(6)];
        assert_eq!(
            move_all(text, &sels, Motion::Down, false),
            vec![Sel::caret(6), Sel::caret(9)]
        );
        assert_eq!(
            move_all(text, &sels, Motion::Home, false),
            vec![Sel::caret(0), Sel::caret(4)]
        );
        // Two carets reaching the same spot become one.
        let v = move_all(text, &[Sel::caret(0), Sel::caret(1)], Motion::Left, false);
        assert_eq!(v, vec![Sel::caret(0)]);
        let v = move_all(text, &[Sel::caret(1)], Motion::Right, true);
        assert_eq!(v, vec![Sel::new(1, 2)]);
    }

    #[test]
    fn add_caret_below_and_above() {
        let text = "abcd\nab\nabcd";
        let v = add_caret_vertical(text, &[Sel::caret(3)], true);
        assert_eq!(v, vec![Sel::caret(3), Sel::caret(7)]);
        let v = add_caret_vertical(text, &v, true);
        assert_eq!(v, vec![Sel::caret(3), Sel::caret(7), Sel::caret(11)]);
        let v = add_caret_vertical(text, &[Sel::caret(11)], false);
        assert_eq!(v, vec![Sel::caret(7), Sel::caret(11)]);
    }

    #[test]
    fn next_occurrence_selects_word_then_adds_matches() {
        let text = "price, price * 2, xprice";
        let v = add_next_occurrence(text, &[Sel::caret(2)]);
        assert_eq!(v, vec![Sel::new(0, 5)]);
        let v = add_next_occurrence(text, &v);
        assert_eq!(v, vec![Sel::new(0, 5), Sel::new(7, 12)]);
        let v = add_next_occurrence(text, &v);
        assert_eq!(v.len(), 3);
        assert_eq!(v[2], Sel::new(19, 24));
    }

    #[test]
    fn normalize_merges_overlaps() {
        let mut v = vec![Sel::caret(5), Sel::new(1, 4), Sel::new(3, 6), Sel::caret(5)];
        normalize(&mut v);
        assert_eq!(v, vec![Sel::new(1, 6)]);
    }
}
