//! Editor glue for [`crate::suggest`]: the console's completion state and
//! how an accepted item is written into the text.

use crate::suggest::{self, Catalog};
pub use crate::suggest::{Item as Candidate, KEYWORDS, Kind};

#[derive(Debug, Clone)]
pub struct Completion {
    /// A one-line header for the popup (the `VALUES` column, …).
    pub hint: Option<String>,
    pub items: Vec<Candidate>,
}

/// Suggestions for the caret in `text`, or `None`.
pub fn complete(text: &str, caret: usize, cat: &Catalog, forced: bool) -> Option<Completion> {
    suggest::suggest(text, caret, cat, forced).map(|s| Completion {
        hint: s.hint,
        items: s.items,
    })
}

/// Replace `item.start..caret` in `text` with the item's insert text and
/// return the new caret (byte offset): at `$0` if present, else the end.
pub fn apply(text: &mut String, caret: usize, item: &Candidate) -> usize {
    let caret = caret.min(text.len());
    let start = item.start.min(caret);
    let (ins, at) = match item.insert.find("$0") {
        Some(i) => (item.insert.replacen("$0", "", 1), i),
        None => (item.insert.clone(), item.insert.len()),
    };
    text.replace_range(start..caret, &ins);
    start + at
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
        let c = apply(&mut t, 9, &item("sum($0)", 7));
        assert_eq!(t, "select sum() from t");
        assert_eq!(c, 11);
    }

    #[test]
    fn apply_without_marker_puts_caret_at_end() {
        let mut t = String::from("orders.sel");
        let c = apply(&mut t, 10, &item("select * from orders", 0));
        assert_eq!(t, "select * from orders");
        assert_eq!(c, t.len());
    }
}
