//! W4b: pure helpers behind the special cell editors — which editor a
//! column gets, date / time text split and rebuilt around a calendar,
//! enum labels, boolean cycling, JSON tree edits by path, bytes as hex,
//! and Thai-safe clipping of long values. No UI here; everything is tested.

use chrono::{Datelike, NaiveDate};
use serde_json::Value;

use crate::driver::TypeKind;

// ------------------------------------------------------------ editor choice

/// The inline editor a cell gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorKind {
    Text,
    /// Calendar + time fields under the text field; `time` = has a time part.
    Date {
        time: bool,
    },
    /// true / false / NULL buttons.
    Bool,
    /// A dropdown of these labels (PostgreSQL enum types, MySQL `enum(...)`).
    Enum(Vec<String>),
}

/// Pick the editor of a column from its type name, kind and known labels.
pub fn editor_for(type_name: &str, kind: TypeKind, labels: Option<&[String]>) -> EditorKind {
    if let Some(l) = labels.filter(|l| !l.is_empty()) {
        return EditorKind::Enum(l.to_vec());
    }
    let ty = type_name.to_ascii_lowercase();
    match kind {
        TypeKind::Bool => EditorKind::Bool,
        TypeKind::Date if ty == "date" => EditorKind::Date { time: false },
        TypeKind::Date if ty.starts_with("time") && !ty.starts_with("timestamp") => {
            // A bare time has no calendar.
            EditorKind::Text
        }
        TypeKind::Date => EditorKind::Date { time: true },
        _ => EditorKind::Text,
    }
}

/// Labels of a MySQL `enum('a','b')` / `set(...)` column type.
pub fn mysql_enum_labels(column_type: &str) -> Option<Vec<String>> {
    let t = column_type.trim();
    let lower = t.to_ascii_lowercase();
    let inner = if lower.starts_with("enum(") {
        &t[5..]
    } else {
        return None;
    };
    let inner = inner.strip_suffix(')')?;
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = inner.chars().peekable();
    let mut in_q = false;
    while let Some(ch) = chars.next() {
        match (ch, in_q) {
            ('\'', false) => in_q = true,
            ('\'', true) if chars.peek() == Some(&'\'') => {
                chars.next();
                cur.push('\'');
            }
            ('\'', true) => {
                in_q = false;
                out.push(std::mem::take(&mut cur));
            }
            (c, true) => cur.push(c),
            _ => {}
        }
    }
    (!out.is_empty()).then_some(out)
}

// ------------------------------------------------------------ booleans

/// A boolean cell's value as true / false / unknown (NULL or odd text).
pub fn bool_value(v: Option<&str>) -> Option<bool> {
    match v?.trim().to_ascii_lowercase().as_str() {
        "t" | "true" | "1" | "yes" | "y" | "on" => Some(true),
        "f" | "false" | "0" | "no" | "n" | "off" => Some(false),
        _ => None,
    }
}

/// Space in the boolean editor: true → false → NULL → true (NULL skipped
/// for NOT NULL columns).
pub fn bool_cycle(v: Option<bool>, nullable: bool) -> Option<bool> {
    match v {
        Some(true) => Some(false),
        Some(false) if nullable => None,
        Some(false) => Some(true),
        None => Some(true),
    }
}

// ------------------------------------------------------------ dates

/// A date / timestamp value split for the calendar: the date, the time
/// text (`HH:MM:SS[.frac]`, empty for a plain date) and everything after
/// it kept verbatim (the timezone: `+07`, `+05:30`, ` UTC`, `Z`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateParts {
    pub date: NaiveDate,
    pub time: String,
    pub tz: String,
}

impl DateParts {
    /// Parse `YYYY-MM-DD[( |T)HH:MM[:SS[.frac]]][tz]`.
    pub fn parse(v: &str) -> Option<DateParts> {
        let v = v.trim();
        let date = NaiveDate::parse_from_str(v.get(..10)?, "%Y-%m-%d").ok()?;
        let rest = &v[10..];
        let Some(after) = rest.strip_prefix([' ', 'T']) else {
            return rest.is_empty().then(|| DateParts {
                date,
                time: String::new(),
                tz: String::new(),
            });
        };
        let end = after
            .char_indices()
            .find(|(_, c)| !(c.is_ascii_digit() || *c == ':' || *c == '.'))
            .map(|(i, _)| i)
            .unwrap_or(after.len());
        let time = &after[..end];
        if time.len() < 5 || time.as_bytes().get(2) != Some(&b':') {
            return None;
        }
        Some(DateParts {
            date,
            time: time.to_owned(),
            tz: after[end..].to_owned(),
        })
    }

    /// Back to text, in the shape it came in.
    pub fn render(&self) -> String {
        let d = self.date.format("%Y-%m-%d").to_string();
        if self.time.is_empty() {
            format!("{d}{}", self.tz)
        } else {
            format!("{d} {}{}", self.time, self.tz)
        }
    }

    /// (hours, minutes, seconds) of the time text; zeros when missing.
    pub fn hms(&self) -> (u32, u32, u32) {
        let mut it = self.time.split(':');
        let mut next = || {
            it.next()
                .and_then(|p| p.split('.').next())
                .and_then(|p| p.parse::<u32>().ok())
                .unwrap_or(0)
        };
        (next(), next(), next())
    }

    /// Replace hours / minutes / seconds, keeping a fractional part.
    pub fn set_hms(&mut self, h: u32, m: u32, s: u32) {
        let frac = self
            .time
            .split_once('.')
            .map(|(_, f)| format!(".{f}"))
            .unwrap_or_default();
        self.time = format!("{:02}:{:02}:{:02}{frac}", h.min(23), m.min(59), s.min(59));
    }
}

/// The month after (`delta` > 0) or before `(year, month)`.
pub fn shift_month(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let idx = year * 12 + month as i32 - 1 + delta;
    (idx.div_euclid(12), (idx.rem_euclid(12) + 1) as u32)
}

/// Day numbers of a month in a 6 × 7 grid, weeks starting on Monday;
/// `None` for the blanks before the 1st and after the last day.
pub fn month_grid(year: i32, month: u32) -> Vec<Option<u32>> {
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return vec![None; 42];
    };
    let (ny, nm) = shift_month(year, month, 1);
    let days = NaiveDate::from_ymd_opt(ny, nm, 1)
        .map(|n| (n - first).num_days() as u32)
        .unwrap_or(30);
    let lead = first.weekday().num_days_from_monday() as usize;
    let mut out = vec![None; 42];
    for d in 1..=days {
        out[lead + d as usize - 1] = Some(d);
    }
    out
}

// ------------------------------------------------------------ JSON tree

/// One step into a JSON document.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    Key(String),
    Index(usize),
}

/// The node at `path`, mutable.
pub fn node_mut<'a>(root: &'a mut Value, path: &[Step]) -> Option<&'a mut Value> {
    path.iter().try_fold(root, |v, s| match (s, v) {
        (Step::Key(k), Value::Object(m)) => m.get_mut(k),
        (Step::Index(i), Value::Array(a)) => a.get_mut(*i),
        _ => None,
    })
}

/// A typed leaf from what was typed: JSON literals (numbers, true, false,
/// null, quoted strings, objects, arrays) as themselves, anything else as a
/// string.
pub fn parse_leaf(text: &str) -> Value {
    let t = text.trim();
    if t.is_empty() {
        return Value::String(String::new());
    }
    match serde_json::from_str::<Value>(t) {
        Ok(v) => v,
        Err(_) => Value::String(text.to_owned()),
    }
}

/// A leaf as editable text (strings unquoted).
pub fn leaf_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Set the value at `path`.
pub fn set_at(root: &mut Value, path: &[Step], value: Value) -> bool {
    match node_mut(root, path) {
        Some(n) => {
            *n = value;
            true
        }
        None => false,
    }
}

/// Remove the entry at `path` (object key or array item).
pub fn remove_at(root: &mut Value, path: &[Step]) -> bool {
    let Some((last, parent)) = path.split_last() else {
        return false;
    };
    match (node_mut(root, parent), last) {
        (Some(Value::Object(m)), Step::Key(k)) => m.shift_remove(k).is_some(),
        (Some(Value::Array(a)), Step::Index(i)) if *i < a.len() => {
            a.remove(*i);
            true
        }
        _ => false,
    }
}

/// Add an entry to the container at `path`: a new key (`new_key`,
/// `new_key_2`, … when taken) for objects, an item at the end for arrays.
/// Returns the new entry's path.
pub fn add_to(root: &mut Value, path: &[Step], value: Value) -> Option<Vec<Step>> {
    let node = node_mut(root, path)?;
    let mut out = path.to_vec();
    match node {
        Value::Object(m) => {
            let mut key = "new_key".to_owned();
            let mut n = 2;
            while m.contains_key(&key) {
                key = format!("new_key_{n}");
                n += 1;
            }
            m.insert(key.clone(), value);
            out.push(Step::Key(key));
        }
        Value::Array(a) => {
            a.push(value);
            out.push(Step::Index(a.len() - 1));
        }
        _ => return None,
    }
    Some(out)
}

/// Rename object key `path`'s last step to `new`; false when it is taken.
pub fn rename_key(root: &mut Value, path: &[Step], new: &str) -> bool {
    let Some((Step::Key(old), parent)) = path.split_last() else {
        return false;
    };
    let Some(Value::Object(m)) = node_mut(root, parent) else {
        return false;
    };
    if old == new {
        return true;
    }
    if new.is_empty() || m.contains_key(new) {
        return false;
    }
    // Keep the key's position (serde_json keeps insertion order).
    let entries: Vec<(String, Value)> = std::mem::take(m).into_iter().collect();
    for (k, v) in entries {
        if &k == old {
            m.insert(new.to_owned(), v);
        } else {
            m.insert(k, v);
        }
    }
    true
}

// ------------------------------------------------------------ bytes

/// Bytes as PostgreSQL's hex input (`\x89504e47…`).
pub fn hex_literal(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(2 + bytes.len() * 2);
    s.push_str("\\x");
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// The first `n` bytes as `89 50 4e 47 …`.
pub fn hex_head(bytes: &[u8], n: usize) -> String {
    let mut parts: Vec<String> = bytes.iter().take(n).map(|b| format!("{b:02x}")).collect();
    if bytes.len() > n {
        parts.push("…".into());
    }
    parts.join(" ")
}

// ------------------------------------------------------------ Thai-safe clipping

/// Thai marks that sit on the previous character (no advance of their own).
pub fn is_thai_mark(c: char) -> bool {
    matches!(c, '\u{0E31}' | '\u{0E34}'..='\u{0E3A}' | '\u{0E47}'..='\u{0E4E}')
}

/// The first `n` characters, extended over trailing combining marks so a
/// tone mark or vowel is never cut off its consonant (which would draw a
/// dotted circle). Marks of other scripts (U+0300 block) count too.
pub fn clip_chars(s: &str, n: usize) -> &str {
    let mut it = s.char_indices();
    let Some((base, _)) = it.nth(n) else {
        return s;
    };
    let mut end = base;
    for (i, c) in s[base..].char_indices() {
        if is_thai_mark(c) || ('\u{0300}'..='\u{036F}').contains(&c) {
            end = base + i + c.len_utf8();
        } else {
            break;
        }
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_follows_type_and_labels() {
        let labels = vec!["main".to_owned(), "drink".to_owned()];
        assert_eq!(
            editor_for("dish_kind", TypeKind::Text, Some(&labels)),
            EditorKind::Enum(labels.clone())
        );
        assert_eq!(editor_for("bool", TypeKind::Bool, None), EditorKind::Bool);
        assert_eq!(
            editor_for("timestamptz", TypeKind::Date, None),
            EditorKind::Date { time: true }
        );
        assert_eq!(
            editor_for("date", TypeKind::Date, None),
            EditorKind::Date { time: false }
        );
        assert_eq!(editor_for("timetz", TypeKind::Date, None), EditorKind::Text);
        assert_eq!(
            editor_for("text", TypeKind::Text, Some(&[])),
            EditorKind::Text
        );
    }

    #[test]
    fn mysql_enum_labels_handle_quotes() {
        assert_eq!(
            mysql_enum_labels("enum('new','paid','it''s')").unwrap(),
            ["new", "paid", "it's"]
        );
        assert_eq!(mysql_enum_labels("varchar(20)"), None);
    }

    #[test]
    fn booleans_read_every_spelling_and_cycle() {
        assert_eq!(bool_value(Some("t")), Some(true));
        assert_eq!(bool_value(Some("0")), Some(false));
        assert_eq!(bool_value(None), None);
        assert_eq!(bool_cycle(Some(true), true), Some(false));
        assert_eq!(bool_cycle(Some(false), true), None);
        assert_eq!(bool_cycle(Some(false), false), Some(true));
        assert_eq!(bool_cycle(None, true), Some(true));
    }

    #[test]
    fn date_parts_keep_the_timezone_text() {
        let p = DateParts::parse("2026-12-06 07:30:00.25+07").unwrap();
        assert_eq!(p.time, "07:30:00.25");
        assert_eq!(p.tz, "+07");
        assert_eq!(p.hms(), (7, 30, 0));
        let mut q = p.clone();
        q.date = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        q.set_hms(9, 5, 7);
        assert_eq!(q.render(), "2026-12-24 09:05:07.25+07");
        let d = DateParts::parse("2026-02-01").unwrap();
        assert_eq!(d.render(), "2026-02-01");
        assert_eq!(
            DateParts::parse("2026-12-06T10:00Z").unwrap().render(),
            "2026-12-06 10:00Z"
        );
        assert_eq!(
            DateParts::parse("2026-12-06 10:00:00 Asia/Bangkok")
                .unwrap()
                .tz,
            " Asia/Bangkok"
        );
        assert!(DateParts::parse("tomorrow").is_none());
        assert!(DateParts::parse("2026-13-01").is_none());
    }

    #[test]
    fn month_grid_starts_on_monday() {
        // 1 Dec 2026 is a Tuesday.
        let g = month_grid(2026, 12);
        assert_eq!(&g[..3], &[None, Some(1), Some(2)]);
        assert_eq!(g.iter().flatten().count(), 31);
        assert_eq!(month_grid(2028, 2).iter().flatten().count(), 29);
        assert_eq!(shift_month(2026, 12, 1), (2027, 1));
        assert_eq!(shift_month(2026, 1, -1), (2025, 12));
    }

    #[test]
    fn json_tree_edits_by_path() {
        let mut v: Value =
            serde_json::from_str(r#"{"spicy": 3, "tags": ["a", "b"], "price": {"thb": 65}}"#)
                .unwrap();
        assert!(set_at(
            &mut v,
            &[Step::Key("spicy".into())],
            parse_leaf("5")
        ));
        assert!(set_at(
            &mut v,
            &[Step::Key("tags".into()), Step::Index(1)],
            parse_leaf("ไข่ดาว")
        ));
        let p = add_to(&mut v, &[Step::Key("price".into())], Value::Null).unwrap();
        assert_eq!(p.last(), Some(&Step::Key("new_key".into())));
        assert!(rename_key(&mut v, &p, "promo"));
        assert!(!rename_key(
            &mut v,
            &[Step::Key("price".into()), Step::Key("promo".into())],
            "thb"
        ));
        assert!(remove_at(
            &mut v,
            &[Step::Key("tags".into()), Step::Index(0)]
        ));
        assert_eq!(
            v.to_string(),
            r#"{"spicy":5,"tags":["ไข่ดาว"],"price":{"thb":65,"promo":null}}"#
        );
        assert_eq!(parse_leaf("true"), Value::Bool(true));
        assert_eq!(parse_leaf("hello"), Value::String("hello".into()));
        assert_eq!(leaf_text(&Value::String("x".into())), "x");
        assert_eq!(leaf_text(&parse_leaf("1.5")), "1.5");
        assert!(add_to(&mut v, &[Step::Key("spicy".into())], Value::Null).is_none());
    }

    #[test]
    fn bytes_as_hex() {
        assert_eq!(hex_literal(&[0x89, 0x50, 0x4e]), "\\x89504e");
        assert_eq!(hex_head(&[1, 2, 3], 2), "01 02 …");
    }

    #[test]
    fn clipping_never_orphans_thai_marks() {
        // ป + ั + ้ + น: cutting after 1 char must keep both marks.
        assert_eq!(clip_chars("ปั้น", 1), "ปั้");
        assert_eq!(clip_chars("น้ำพริก", 1), "น้");
        assert_eq!(clip_chars("abc", 2), "ab");
        assert_eq!(clip_chars("ab", 5), "ab");
        assert_eq!(clip_chars("cafe\u{301}!", 4), "cafe\u{301}");
    }
}
