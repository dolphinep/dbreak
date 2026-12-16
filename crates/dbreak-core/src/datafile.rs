//! X9 (3) "Open data file": which files DuckDB can open as a table, the
//! view name each gets and the view's SQL. Pure; the DuckDB driver runs the
//! SQL, the app decides which dropped files to offer.
//!
//! The view is `create or replace view "<name>" as select * from <reader>(…)`,
//! so the file is read again on every query (nothing is copied). This SQL is
//! DBreak's own (see `docs/SAFETY.md`): it is shown in the session log.

/// A file DuckDB reads directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Csv,
    Tsv,
    Parquet,
    Json,
    /// Needs DuckDB's `excel` extension already installed (it is never
    /// downloaded); otherwise the view fails with a clear note.
    Xlsx,
}

/// Extensions offered in the file picker (lower case, no dot).
pub const EXTENSIONS: &[&str] = &[
    "csv", "tsv", "tab", "parquet", "pq", "json", "jsonl", "ndjson", "xlsx",
];

impl FileKind {
    /// The kind for a path, by extension (case-insensitive).
    pub fn of(path: &str) -> Option<Self> {
        let ext = std::path::Path::new(path)
            .extension()?
            .to_str()?
            .to_ascii_lowercase();
        Some(match ext.as_str() {
            "csv" => FileKind::Csv,
            "tsv" | "tab" => FileKind::Tsv,
            "parquet" | "pq" => FileKind::Parquet,
            "json" | "jsonl" | "ndjson" => FileKind::Json,
            "xlsx" => FileKind::Xlsx,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            FileKind::Csv => "CSV",
            FileKind::Tsv => "TSV",
            FileKind::Parquet => "Parquet",
            FileKind::Json => "JSON",
            FileKind::Xlsx => "Excel",
        }
    }
}

/// `'text'` with quotes doubled.
fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// `path` as a DuckDB file pattern that matches only that file. DuckDB
/// globs every path with `*`, `?` or `[` in it (no literal-name check
/// first), so a picked file `report*.csv` would also read its siblings
/// (security audit S5c #58). In each path segment that has one of those,
/// every `*`, `?`, `[` and (outside Windows, where it is a separator) `\`
/// becomes a one-character bracket class (`[*]`, `[?]`, `[[]`, `[\]`),
/// which DuckDB's glob matches literally; other segments stay as they are
/// (DuckDB uses them without matching).
pub fn glob_literal(path: &str) -> String {
    let is_sep = |c: char| c == '/' || (cfg!(windows) && c == '\\');
    let mut out = String::with_capacity(path.len() + 8);
    for seg in path.split_inclusive(is_sep) {
        if !seg.contains(['*', '?', '[']) {
            out.push_str(seg);
            continue;
        }
        for c in seg.chars() {
            match c {
                '*' | '?' | '[' => {
                    out.push('[');
                    out.push(c);
                    out.push(']');
                }
                '\\' if !is_sep(c) => out.push_str("[\\]"),
                c => out.push(c),
            }
        }
    }
    out
}

/// The table function call that reads exactly the file at `path`.
pub fn reader(kind: FileKind, path: &str) -> String {
    let p = lit(&glob_literal(path));
    match kind {
        FileKind::Csv => format!("read_csv_auto({p})"),
        FileKind::Tsv => format!("read_csv_auto({p}, delim = '\\t')"),
        FileKind::Parquet => format!("read_parquet({p})"),
        FileKind::Json => format!("read_json_auto({p})"),
        FileKind::Xlsx => format!("read_xlsx({p})"),
    }
}

/// A view name from the file name: lower case, `[a-z0-9_]`, not starting
/// with a digit, unique among `taken` (`sales`, `sales_2`, …).
pub fn view_name(path: &str, taken: &[String]) -> String {
    let stem = std::path::Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("data");
    let mut name: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = name.trim_matches('_');
    name = if trimmed.is_empty() {
        "data".to_owned()
    } else {
        trimmed.to_owned()
    };
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        name = format!("t_{name}");
    }
    if !taken.iter().any(|t| t == &name) {
        return name;
    }
    (2..)
        .map(|i| format!("{name}_{i}"))
        .find(|n| !taken.iter().any(|t| t == n))
        .unwrap_or(name)
}

/// One data file as a view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileView {
    pub path: String,
    pub kind: FileKind,
    pub name: String,
    /// `create or replace view …`.
    pub sql: String,
}

/// The views for `paths` in order; files of an unknown kind are returned
/// in the second list.
pub fn views(paths: &[String]) -> (Vec<FileView>, Vec<String>) {
    let mut out: Vec<FileView> = Vec::new();
    let mut skipped = Vec::new();
    for p in paths {
        let Some(kind) = FileKind::of(p) else {
            skipped.push(p.clone());
            continue;
        };
        let taken: Vec<String> = out.iter().map(|v| v.name.clone()).collect();
        let name = view_name(p, &taken);
        let sql = format!(
            "create or replace view {} as select * from {}",
            crate::sql::quote_ident(&name),
            reader(kind, p)
        );
        out.push(FileView {
            path: p.clone(),
            kind,
            name,
            sql,
        });
    }
    (out, skipped)
}

/// A short title for a data-file source: the one file name, or "3 files".
pub fn source_name(paths: &[String]) -> String {
    match paths {
        [one] => std::path::Path::new(one)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("data file")
            .to_owned(),
        many => format!("{} data files", many.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_by_extension() {
        assert_eq!(FileKind::of("/d/Sales.CSV"), Some(FileKind::Csv));
        assert_eq!(FileKind::of("a.tsv"), Some(FileKind::Tsv));
        assert_eq!(FileKind::of("a.parquet"), Some(FileKind::Parquet));
        assert_eq!(FileKind::of("a.ndjson"), Some(FileKind::Json));
        assert_eq!(FileKind::of("a.xlsx"), Some(FileKind::Xlsx));
        assert_eq!(FileKind::of("a.txt"), None);
        assert_eq!(FileKind::of("noext"), None);
        for e in EXTENSIONS {
            assert!(FileKind::of(&format!("x.{e}")).is_some(), "{e}");
        }
    }

    #[test]
    fn view_names_are_identifiers_and_unique() {
        assert_eq!(view_name("/d/Sales 2026.csv", &[]), "sales_2026");
        assert_eq!(view_name("2026-orders.parquet", &[]), "t_2026_orders");
        assert_eq!(view_name("ข้อมูล.csv", &[]), "data");
        let taken = vec!["sales".to_owned(), "sales_2".to_owned()];
        assert_eq!(view_name("x/sales.json", &taken), "sales_3");
    }

    #[test]
    fn glob_characters_in_a_file_name_match_only_that_file() {
        assert_eq!(glob_literal("/d/sales.csv"), "/d/sales.csv");
        assert_eq!(
            reader(FileKind::Csv, "/d/report*[1]?.csv"),
            "read_csv_auto('/d/report[*][[]1][?].csv')"
        );
        // A directory with glob characters is escaped too; a plain one is not.
        assert_eq!(glob_literal("/a*b/x[y/c.csv"), "/a[*]b/x[[]y/c.csv");
        if !cfg!(windows) {
            // A backslash is a name character here: kept in a plain segment,
            // a bracket class (not DuckDB's glob escape) in a glob segment.
            assert_eq!(glob_literal("/a\\b/c*.csv"), "/a\\b/c[*].csv");
            assert_eq!(glob_literal("/d/x\\*.csv"), "/d/x[\\][*].csv");
        }
        let (v, _) = views(&["/d/it's*.parquet".to_owned()]);
        assert!(
            v[0].sql.ends_with("read_parquet('/d/it''s[*].parquet')"),
            "{}",
            v[0].sql
        );
    }

    #[test]
    fn views_quote_paths_and_skip_unknown_files() {
        let (v, skipped) = views(&[
            "/d/it's.csv".to_owned(),
            "/d/notes.txt".to_owned(),
            "/d/its.tsv".to_owned(),
        ]);
        assert_eq!(skipped, ["/d/notes.txt"]);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "it_s");
        assert_eq!(
            v[0].sql,
            "create or replace view it_s as select * from read_csv_auto('/d/it''s.csv')"
        );
        assert_eq!(
            v[1].sql,
            "create or replace view its as select * from read_csv_auto('/d/its.tsv', delim = '\\t')"
        );
        assert_eq!(source_name(&["/d/a.csv".into()]), "a.csv");
        assert_eq!(source_name(&["a".into(), "b".into()]), "2 data files");
    }
}
