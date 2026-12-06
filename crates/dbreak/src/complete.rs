//! Editor glue for [`crate::suggest`]: the console's completion state and
//! how an accepted item is written into the text.

#[cfg(test)]
use crate::suggest::Kind;
pub use crate::suggest::{Item as Candidate, KEYWORDS};

/// Snippet text with its placeholders resolved: `${1:table}` keeps its
/// default text, `$1` is empty, `$0` is the final caret. `stops` holds the
/// ranges (in `text`) of each placeholder group in Tab order (1, 2, …, then
/// 0); a number used twice gives two ranges that are edited together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expanded {
    pub text: String,
    pub stops: Vec<Vec<std::ops::Range<usize>>>,
}

pub fn expand_placeholders(src: &str) -> Expanded {
    let mut text = String::with_capacity(src.len());
    let mut groups: std::collections::BTreeMap<u32, Vec<std::ops::Range<usize>>> =
        Default::default();
    let b = src.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'$' {
            // `${n:default}`
            if b.get(i + 1) == Some(&b'{') {
                let digits = src[i + 2..].bytes().take_while(u8::is_ascii_digit).count();
                let after = i + 2 + digits;
                if digits > 0 && matches!(b.get(after), Some(b':') | Some(b'}')) {
                    let n: u32 = src[i + 2..after].parse().unwrap_or(0);
                    let (def, end) = if b[after] == b'}' {
                        ("", after + 1)
                    } else if let Some(close) = src[after + 1..].find('}') {
                        (&src[after + 1..after + 1 + close], after + 2 + close)
                    } else {
                        text.push('$');
                        i += 1;
                        continue;
                    };
                    let start = text.len();
                    text.push_str(def);
                    groups.entry(n).or_default().push(start..text.len());
                    i = end;
                    continue;
                }
            }
            // `$n`
            let digits = src[i + 1..].bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 {
                let n: u32 = src[i + 1..i + 1 + digits].parse().unwrap_or(0);
                groups.entry(n).or_default().push(text.len()..text.len());
                i += 1 + digits;
                continue;
            }
        }
        let ch = src[i..].chars().next().unwrap_or(' ');
        text.push(ch);
        i += ch.len_utf8();
    }
    let zero = groups.remove(&0);
    let mut stops: Vec<_> = groups.into_values().collect();
    if let Some(z) = zero {
        stops.push(z);
    }
    Expanded { text, stops }
}

/// Replace `item.start..caret` in `text` with the item's insert text.
/// Returns where the inserted text starts and its placeholder groups
/// (relative to that start); with no placeholders the caret goes to the end.
pub fn apply(text: &mut String, caret: usize, item: &Candidate) -> (usize, Expanded) {
    let caret = caret.min(text.len());
    let start = item.start.min(caret);
    let mut e = expand_placeholders(&item.insert);
    if e.stops.is_empty() {
        let end = e.text.len();
        e.stops.push(std::iter::once(end..end).collect());
    }
    text.replace_range(start..caret, &e.text);
    (start, e)
}

/// Shift `stops` after the active group was edited: each active range grew
/// by `delta / active.len()` bytes, so a later range moves by that much for
/// every active range in front of it.
pub fn shift_stops(
    stops: &mut [Vec<std::ops::Range<usize>>],
    active: &[std::ops::Range<usize>],
    delta: isize,
) {
    if active.is_empty() {
        return;
    }
    let each = delta / active.len() as isize;
    for g in stops.iter_mut() {
        for r in g.iter_mut() {
            let before = active.iter().filter(|a| a.start <= r.start).count() as isize;
            let mv = |x: usize| (x as isize + each * before).max(0) as usize;
            *r = mv(r.start)..mv(r.end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(insert: &str, start: usize) -> Candidate {
        Candidate {
            label: insert.into(),
            insert: insert.into(),
            detail: String::new(),
            kind: Kind::Function,
            start,
            score: 0,
        }
    }

    #[test]
    fn apply_replaces_word_and_puts_caret_at_marker() {
        let mut t = String::from("select su from t");
        let (start, e) = apply(&mut t, 9, &item("sum($0)", 7));
        assert_eq!(t, "select sum() from t");
        assert_eq!(start + e.stops[0][0].start, 11);
    }

    #[test]
    fn apply_without_marker_puts_caret_at_end() {
        let mut t = String::from("orders.sel");
        let (start, e) = apply(&mut t, 10, &item("select * from orders", 0));
        assert_eq!(t, "select * from orders");
        assert_eq!(start + e.stops[0][0].start, t.len());
    }

    #[test]
    fn placeholders_keep_defaults_and_order_zero_last() {
        let e = expand_placeholders("select * from ${1:table} where ${2:cond}$0");
        assert_eq!(e.text, "select * from table where cond");
        assert_eq!(e.stops, vec![vec![14..19], vec![26..30], vec![30..30]]);
    }

    #[test]
    fn repeated_placeholder_gives_mirrored_ranges() {
        let e = expand_placeholders("join ${1:t} on ${2:a}.id = ${2:a}.x$0");
        assert_eq!(e.text, "join t on a.id = a.x");
        assert_eq!(e.stops[1], vec![10..11, 17..18]);
        // Typing "orders" over both `a`s (+5 bytes each) moves `$0` by 10.
        let mut rest = vec![e.stops[2].clone()];
        shift_stops(&mut rest, &e.stops[1], 10);
        assert_eq!(rest[0], vec![30..30]);
    }

    #[test]
    fn plain_dollar_signs_are_kept() {
        let e = expand_placeholders("select $$x$$, $a");
        assert_eq!(e.text, "select $$x$$, $a");
        assert!(e.stops.is_empty());
    }
}
