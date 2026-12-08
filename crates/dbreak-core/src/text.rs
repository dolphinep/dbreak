//! Small text helpers shared by every crate: Thai-safe clipping and
//! thousands separators (review S10: one copy instead of eight).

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

/// `s` cut to `n` characters (Thai-safe, see [`clip_chars`]) with `mark`
/// appended when something was cut; `s` unchanged otherwise.
pub fn clip_with(s: &str, n: usize, mark: &str) -> String {
    let head = clip_chars(s, n);
    if head.len() == s.len() {
        s.to_owned()
    } else {
        format!("{head}{mark}")
    }
}

/// [`clip_with`] with a plain `…`.
pub fn clip(s: &str, n: usize) -> String {
    clip_with(s, n, "…")
}

/// Every run of whitespace (newlines included) as one space, trimmed.
pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// An integer with `,` every three digits (`-1234567` → `-1,234,567`).
pub fn with_commas(n: impl std::fmt::Display) -> String {
    let s = n.to_string();
    let (sign, digits) = match s.strip_prefix('-') {
        Some(d) => ("-", d),
        None => ("", s.as_str()),
    };
    let mut out = String::with_capacity(s.len() + digits.len() / 3);
    out.push_str(sign);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_never_orphans_thai_marks() {
        // ป + ั + ้ + น: cutting after 1 char must keep both marks.
        assert_eq!(clip_chars("ปั้น", 1), "ปั้");
        assert_eq!(clip_chars("น้ำพริก", 1), "น้");
        assert_eq!(clip_chars("abc", 2), "ab");
        assert_eq!(clip_chars("ab", 5), "ab");
        assert_eq!(clip_chars("cafe\u{301}!", 4), "cafe\u{301}");
    }

    #[test]
    fn clip_adds_the_mark_only_when_cut() {
        assert_eq!(clip("abcdef", 3), "abc…");
        assert_eq!(clip("abc", 3), "abc");
        assert_eq!(clip_with("abcdef", 2, " …(cut)"), "ab …(cut)");
        assert_eq!(clip("ปั้นข้าว", 1), "ปั้…");
        // Only marks after the cut: nothing visible is lost, no mark added.
        assert_eq!(clip("ปั้", 1), "ปั้");
        assert_eq!(one_line("  a\n  b\tc "), "a b c");
    }

    #[test]
    fn commas_every_three_digits() {
        assert_eq!(with_commas(0), "0");
        assert_eq!(with_commas(999), "999");
        assert_eq!(with_commas(1000), "1,000");
        assert_eq!(with_commas(1_234_567usize), "1,234,567");
        assert_eq!(with_commas(-1_234_567i64), "-1,234,567");
        assert_eq!(with_commas(-12i64), "-12");
    }
}
