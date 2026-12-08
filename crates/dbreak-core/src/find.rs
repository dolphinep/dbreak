//! W2c: Find in files, the pure part. A query (text, case, whole word,
//! regex) becomes one regex; [`search`] runs it over documents (console
//! files, snippets, schema objects) line by line and groups the hits per
//! document. Runs on a worker thread in the app; `cancel` stops it between
//! lines.

use crate::CoreResult;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use regex::Regex;

/// What the Find box says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub case: bool,
    pub whole_word: bool,
    pub regex: bool,
}

/// Stop listing after this many hits in all.
pub const MAX_HITS: usize = 2000;

/// The query as a regex: the text escaped unless `regex`, `\b…\b` around it
/// for whole words, `(?i)` unless case-sensitive.
pub fn matcher(q: &Query) -> CoreResult<Regex> {
    let text = q.text.trim_end_matches(['\n', '\r']);
    if text.is_empty() {
        return Err("type something to find".into());
    }
    let mut pat = if q.regex {
        text.to_owned()
    } else {
        regex::escape(text)
    };
    if q.whole_word {
        pat = format!(r"\b(?:{pat})\b");
    }
    if !q.case {
        pat = format!("(?i){pat}");
    }
    Regex::new(&pat).map_err(|e| {
        e.to_string()
            .lines()
            .last()
            .unwrap_or("bad regex")
            .trim()
            .into()
    })
}

/// "Find usages" of a table or column: its name, optionally qualified by
/// `qualifier` (`public.menu`, `menu.price`, `m.price` all match `price`
/// with qualifier `menu`), as whole words.
pub fn usage_query(qualifier: Option<&str>, name: &str) -> Query {
    let name = regex::escape(name);
    let text = match qualifier {
        Some(q) => format!(r"(?:{}\.)?{name}", regex::escape(q)),
        None => name,
    };
    Query {
        text,
        case: false,
        whole_word: true,
        regex: true,
    }
}

/// One matching line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// 0-based line number.
    pub line: usize,
    /// Byte offset of the line in the document.
    pub offset: usize,
    pub text: String,
    /// Byte ranges of the matches inside `text`.
    pub ranges: Vec<Range<usize>>,
}

/// Hits of one document (index into the searched list).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub doc: usize,
    pub hits: Vec<Hit>,
}

/// Search `docs` (texts) with `re`. Returns the groups with at least one hit
/// and whether the search was cut short (cancelled or [`MAX_HITS`]).
pub fn search<S: AsRef<str>>(docs: &[S], re: &Regex, cancel: &AtomicBool) -> (Vec<Group>, bool) {
    let mut out = Vec::new();
    let mut total = 0usize;
    for (doc, text) in docs.iter().enumerate() {
        let text = text.as_ref();
        let mut hits = Vec::new();
        let mut offset = 0usize;
        for (line, raw) in text.split('\n').enumerate() {
            if cancel.load(Ordering::Relaxed) || total >= MAX_HITS {
                if !hits.is_empty() {
                    out.push(Group { doc, hits });
                }
                return (out, true);
            }
            let l = raw.strip_suffix('\r').unwrap_or(raw);
            let ranges: Vec<Range<usize>> = re
                .find_iter(l)
                .filter(|m| !m.is_empty())
                .map(|m| m.range())
                .collect();
            if !ranges.is_empty() {
                total += 1;
                hits.push(Hit {
                    line,
                    offset,
                    text: l.to_owned(),
                    ranges,
                });
            }
            offset += raw.len() + 1;
        }
        if !hits.is_empty() {
            out.push(Group { doc, hits });
        }
    }
    (out, false)
}

/// A long line cut around its first match for display: (text, ranges
/// shifted into it). Keeps `before` characters of context.
pub fn clip_line(hit: &Hit, max_chars: usize, before: usize) -> (String, Vec<Range<usize>>) {
    let text = &hit.text;
    if text.chars().count() <= max_chars {
        return (text.clone(), hit.ranges.clone());
    }
    let first = hit.ranges.first().map(|r| r.start).unwrap_or(0);
    let start_char = text[..first].chars().count().saturating_sub(before);
    let start = text
        .char_indices()
        .nth(start_char)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let end = text[start..]
        .char_indices()
        .nth(max_chars)
        .map(|(i, _)| start + i)
        .unwrap_or(text.len());
    let prefix = if start > 0 { "…" } else { "" };
    let shift = |i: usize| i - start + prefix.len();
    let ranges = hit
        .ranges
        .iter()
        .filter(|r| r.start >= start && r.end <= end)
        .map(|r| shift(r.start)..shift(r.end))
        .collect();
    (format!("{prefix}{}", &text[start..end]), ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(text: &str) -> Query {
        Query {
            text: text.into(),
            ..Default::default()
        }
    }

    fn run(docs: &[&str], query: &Query) -> Vec<Group> {
        let re = matcher(query).unwrap();
        search(docs, &re, &AtomicBool::new(false)).0
    }

    #[test]
    fn plain_text_is_escaped_and_case_insensitive() {
        let g = run(
            &["select * from MENU;\nselect 1", "menu.price * 2"],
            &q("menu."),
        );
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].doc, 1);
        assert_eq!(g[0].hits[0].ranges, vec![0..5]);
        let mut cs = q("MENU");
        cs.case = true;
        assert_eq!(run(&["menu MENU"], &cs)[0].hits[0].ranges, vec![5..9]);
    }

    #[test]
    fn whole_word_and_regex() {
        let mut w = q("menu");
        w.whole_word = true;
        let g = run(&["menu_items\nfrom menu m\n-- ข้อมูล menu"], &w);
        let lines: Vec<usize> = g[0].hits.iter().map(|h| h.line).collect();
        assert_eq!(lines, vec![1, 2]);
        assert_eq!(g[0].hits[1].offset, "menu_items\nfrom menu m\n".len());
        let mut r = q(r"price\s*>\s*\d+");
        r.regex = true;
        assert_eq!(
            run(&["where price > 80"], &r)[0].hits[0].ranges,
            vec![6..16]
        );
        r.text = "(".into();
        assert!(matcher(&r).is_err());
        assert!(matcher(&q("")).is_err());
    }

    #[test]
    fn usages_match_qualified_and_bare_names() {
        let u = usage_query(Some("menu"), "price");
        let g = run(
            &["select m.price, menu.price, price_old, menu_price\nprice"],
            &u,
        );
        let ranges: Vec<Range<usize>> = g[0].hits[0].ranges.clone();
        assert_eq!(ranges, vec![9..14, 16..26]);
        assert_eq!(g[0].hits[1].line, 1);
        let t = usage_query(Some("public"), "menu");
        assert_eq!(
            run(&["from public.menu join menu"], &t)[0].hits[0]
                .ranges
                .len(),
            2
        );
    }

    #[test]
    fn crlf_offsets_and_cancel() {
        let g = run(&["a\r\nb menu\r\n"], &q("menu"));
        assert_eq!(g[0].hits[0].offset, 3);
        assert_eq!(g[0].hits[0].text, "b menu");
        let re = matcher(&q("x")).unwrap();
        let (g, cut) = search(&["x\nx"], &re, &AtomicBool::new(true));
        assert!(g.is_empty() && cut);
    }

    #[test]
    fn hit_limit_cuts_the_search() {
        let big = "x\n".repeat(MAX_HITS + 10);
        let re = matcher(&q("x")).unwrap();
        let (g, cut) = search(&[big.as_str()], &re, &AtomicBool::new(false));
        assert!(cut);
        assert_eq!(g[0].hits.len(), MAX_HITS);
    }

    #[test]
    fn long_lines_are_clipped_around_the_match() {
        let text = format!("{}menu{}", "a".repeat(300), "b".repeat(300));
        let hit = Hit {
            line: 0,
            offset: 0,
            ranges: std::iter::once(300..304).collect(),
            text,
        };
        let (s, r) = clip_line(&hit, 50, 10);
        assert!(s.starts_with('…'));
        assert_eq!(&s[r[0].clone()], "menu");
        let short = Hit {
            line: 0,
            offset: 0,
            text: "menu".into(),
            ranges: std::iter::once(0..4).collect(),
        };
        assert_eq!(clip_line(&short, 50, 10).0, "menu");
    }
}
