//! SQLite's SQL text rules.

use super::Dialect;
use crate::model::{Engine, TypeKind};

pub struct Sqlite;
pub static SQLITE: Sqlite = Sqlite;

/// SQLite keywords for completion (the common list plus its own words).
const KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "and",
    "or",
    "not",
    "in",
    "is",
    "null",
    "as",
    "join",
    "left",
    "inner",
    "cross",
    "on",
    "using",
    "group by",
    "order by",
    "limit",
    "offset",
    "insert into",
    "insert or replace into",
    "insert or ignore into",
    "values",
    "update",
    "set",
    "delete from",
    "create table",
    "create index",
    "drop table",
    "alter table",
    "with",
    "recursive",
    "returning",
    "distinct",
    "having",
    "union",
    "case",
    "when",
    "then",
    "else",
    "end",
    "like",
    "glob",
    "between",
    "exists",
    "true",
    "false",
    "begin",
    "commit",
    "rollback",
    "explain query plan",
    "pragma",
    "attach database",
    "vacuum",
    "primary key",
    "autoincrement",
    "references",
    "default",
    "without rowid",
    "strict",
    "index",
    "view",
    "rowid",
    "count(*)",
    "ifnull",
    "coalesce",
    "date('now')",
    "datetime('now')",
    "json_extract",
];

impl Dialect for Sqlite {
    fn engine(&self) -> Engine {
        Engine::Sqlite
    }
    fn name(&self) -> &'static str {
        "SQLite"
    }
    /// Same rule as PostgreSQL: double quotes, only when needed (SQLite
    /// folds nothing, but lower-case names need no quotes either way).
    fn quote_ident(&self, s: &str) -> String {
        crate::sql::quote_ident(s)
    }
    fn literal(&self, v: Option<&str>) -> String {
        crate::sql::literal(v)
    }
    fn placeholder(&self, n: usize) -> String {
        format!("?{n}")
    }
    /// Declared type → affinity (sqlite.org/datatype3.html, rule order),
    /// with date / bool / json names on top since apps declare them.
    fn kind_of(&self, type_name: &str) -> TypeKind {
        let t = type_name.to_ascii_uppercase();
        if t.contains("JSON") {
            TypeKind::Json
        } else if t.starts_with("BOOL") {
            TypeKind::Bool
        } else if t.contains("DATE") || t.contains("TIME") {
            TypeKind::Date
        } else if t.contains("INT") {
            TypeKind::Number
        } else if t.contains("CHAR") || t.contains("CLOB") || t.contains("TEXT") {
            TypeKind::Text
        } else if t.contains("BLOB") {
            TypeKind::Bytes
        } else if t.contains("REAL")
            || t.contains("FLOA")
            || t.contains("DOUB")
            || t.contains("NUMERIC")
            || t.contains("DECIMAL")
        {
            TypeKind::Number
        } else {
            TypeKind::Text
        }
    }
    fn keywords(&self) -> &'static [&'static str] {
        KEYWORDS
    }
    /// `pragma x` reads, `pragma x = y` sets; `vacuum`, `attach`, `reindex` write.
    fn class_of(&self, sql: &str) -> crate::sql::Class {
        use crate::sql::{Class, Effect};
        let w = crate::sql::words(self.flavor(), sql);
        match w.first().map(String::as_str) {
            // `PRAGMA x` / `PRAGMA table_info(t)` read; `PRAGMA x = y` sets.
            Some("pragma") => {
                // Review #14: `pragma x(v)` sets too.
                let set = crate::sql::pragma_sets(self.flavor(), sql);
                if set {
                    Class::new(Effect::Ddl, false)
                } else {
                    Class::READ
                }
            }
            _ => crate::sql::class_of(self.flavor(), sql),
        }
    }
    fn explain(&self, sql: &str, _analyze: bool) -> Option<String> {
        Some(format!("explain query plan {sql}"))
    }
    fn row_id(&self) -> Option<&'static str> {
        Some("rowid")
    }
    fn default_keyword(&self) -> bool {
        false
    }
    fn text_like(&self, col: &str, pattern: &str, negate: bool) -> String {
        // LIKE is case-insensitive for ASCII in SQLite; it has no default
        // escape character, so name the one `like_escape` uses.
        let not = if negate { "not " } else { "" };
        format!("cast({col} as text) {not}like {pattern} escape '\\'")
    }
    fn distinct_from(&self, col: &str, lit: &str) -> String {
        format!("{col} is not {lit}")
    }
    fn regex_match(&self, _col: &str, _pattern: &str) -> Option<String> {
        None
    }
    fn binds_parameters(&self) -> bool {
        true
    }
    fn ddl_note(&self) -> &'static str {
        "as stored by SQLite (sqlite_master.sql, with its indexes)"
    }
}

#[cfg(test)]
mod tests {
    use crate::dialect::dialect;
    use crate::model::{Engine, TypeKind};

    #[test]
    fn sqlite_dialect() {
        let d = dialect(Engine::Sqlite);
        assert_eq!(d.engine(), Engine::Sqlite);
        assert_eq!(d.quote_ident("orders"), "orders");
        assert_eq!(d.quote_ident("Order Items"), "\"Order Items\"");
        assert_eq!(d.literal(Some("it's")), "'it''s'");
        assert_eq!(d.placeholder(3), "?3");
        assert_eq!(d.param_cast("integer"), "");
        assert_eq!(d.paging(500, 501), " limit 501 offset 500");
        assert_eq!(d.kind_of("INTEGER"), TypeKind::Number);
        assert_eq!(d.kind_of("decimal(10, 2)"), TypeKind::Number);
        assert_eq!(d.kind_of("varchar(40)"), TypeKind::Text);
        assert_eq!(d.kind_of("datetime"), TypeKind::Date);
        assert_eq!(d.kind_of("boolean"), TypeKind::Bool);
        assert_eq!(d.kind_of("json"), TypeKind::Json);
        assert_eq!(d.kind_of("blob"), TypeKind::Bytes);
        assert!(d.is_read("pragma table_info(orders)"));
        assert!(!d.is_read("pragma foreign_keys = off"));
        assert!(!d.is_read("insert or replace into t values (1)"));
        assert!(d.is_read("with x as (select 1) select * from x"));
        assert_eq!(
            d.explain("select 1", true).as_deref(),
            Some("explain query plan select 1")
        );
        assert_eq!(d.row_id(), Some("rowid"));
        assert!(!d.default_keyword());
        assert!(d.binds_parameters());
        let (sql, names) = d.placeholders("select * from t where a = :a and b = :b or a = :a");
        assert_eq!(sql, "select * from t where a = ?1 and b = ?2 or a = ?1");
        assert_eq!(names, vec!["a", "b"]);
        assert_eq!(
            d.text_like("name", "'%a%'", false),
            "cast(name as text) like '%a%' escape '\\'"
        );
    }
}
