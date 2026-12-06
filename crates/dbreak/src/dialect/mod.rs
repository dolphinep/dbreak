//! Pure, engine-specific SQL text rules (X7: moved out of `driver/`):
//! quoting, literals, placeholders, paging, type kinds, keywords, EXPLAIN.
//! No I/O; every method is unit-tested.

pub mod mysql;
pub mod postgres;
pub mod sqlite;

use crate::model::{Engine, TypeKind};

/// Pure, engine-specific SQL text rules. No I/O; every method is unit-tested.
pub trait Dialect: Sync {
    fn engine(&self) -> Engine;
    /// "PostgreSQL", "SQLite", "MySQL".
    fn name(&self) -> &'static str;
    /// Quote an identifier only when it needs it.
    fn quote_ident(&self, s: &str) -> String;
    /// A text value (or NULL) as a SQL literal.
    fn literal(&self, v: Option<&str>) -> String;
    /// Bind placeholder number `n` (1-based): `$1` or `?`.
    fn placeholder(&self, n: usize) -> String;
    /// Cast appended to a text parameter so the server converts it to the
    /// column type (`::int4` on PostgreSQL; nothing where the engine converts).
    fn param_cast(&self, _type_name: &str) -> String {
        String::new()
    }
    /// The paging tail of a SELECT: ` offset 0 limit 501` / ` limit 501 offset 0`.
    fn paging(&self, offset: usize, limit: usize) -> String {
        format!(" limit {limit} offset {offset}")
    }
    /// Kind of a type name as the driver reports it.
    fn kind_of(&self, type_name: &str) -> TypeKind;
    /// Words for the completion popup.
    fn keywords(&self) -> &'static [&'static str];
    /// Does the statement only read (prod guard)?
    fn is_read(&self, sql: &str) -> bool {
        crate::sql::classify(sql) == crate::sql::Access::Read
    }
    /// The statement wrapped in this engine's EXPLAIN whose output the plan
    /// tab can draw; `None` when there is none.
    fn explain(&self, sql: &str, analyze: bool) -> Option<String>;
    /// Hidden row id appended to tables without a primary key so edits can
    /// find their row (`ctid`, `rowid`); `None` = match on every column.
    fn row_id(&self) -> Option<&'static str> {
        None
    }
    /// An error inside a transaction aborts it (PostgreSQL): roll back at once.
    fn error_aborts_tx(&self) -> bool {
        false
    }
    /// `DEFAULT` is allowed as a value in INSERT / UPDATE.
    fn default_keyword(&self) -> bool {
        true
    }
    /// `c is distinct from v` (NULL-safe "not equal").
    fn distinct_from(&self, col: &str, lit: &str) -> String {
        format!("{col} is distinct from {lit}")
    }
    /// Case-insensitive LIKE on the column's text, with `\` as the escape
    /// character of `pattern` (a quoted literal).
    fn text_like(&self, col: &str, pattern: &str, negate: bool) -> String {
        let not = if negate { "not " } else { "" };
        format!("{col}::text {not}ilike {pattern}")
    }
    /// X1: regular-expression match of the column's text against `pattern`
    /// (a quoted literal); `None` when the engine has no built-in regex.
    fn regex_match(&self, col: &str, pattern: &str) -> Option<String> {
        Some(format!("{col}::text ~ {pattern}"))
    }
    /// Where "Show DDL" text comes from (hint under the DDL tab).
    fn ddl_note(&self) -> &'static str;
    /// Types that cannot be compared with `=` (left out of an all-column WHERE).
    fn comparable(&self, _type_name: &str) -> bool {
        true
    }
    /// Turn `:name` parameters into this engine's placeholders, returning
    /// the statement and the parameter names in placeholder order.
    fn placeholders(&self, sql: &str) -> (String, Vec<String>) {
        crate::sql::to_placeholders(sql, |n| self.placeholder(n))
    }
    /// `true`: console `:name` values go to the server as bind parameters
    /// (see [`Dialect::placeholders`]); `false`: they are inlined as literals,
    /// because the engine would type a text parameter as text (PostgreSQL).
    fn binds_parameters(&self) -> bool {
        false
    }
    /// W3a: an identifier for DDL — [`Dialect::quote_ident`], and reserved
    /// SQL words (`user`, `order`) quoted too.
    fn quote_name(&self, s: &str) -> String {
        let q = self.quote_ident(s);
        if q == s && crate::sql::is_reserved(s) {
            format!("\"{s}\"")
        } else {
            q
        }
    }
    /// W3a: DDL statements run inside BEGIN / COMMIT and roll back on error
    /// (PostgreSQL, SQLite); MySQL commits each one implicitly.
    fn transactional_ddl(&self) -> bool {
        true
    }
}

/// The dialect of an engine.
pub fn dialect(engine: Engine) -> &'static dyn Dialect {
    match engine {
        Engine::Postgres => &postgres::PG,
        Engine::Sqlite => &sqlite::SQLITE,
        Engine::Mysql => &mysql::MYSQL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TypeKind;

    #[test]
    fn postgres_dialect() {
        let d = dialect(Engine::Postgres);
        assert_eq!(d.quote_ident("menu"), "menu");
        assert_eq!(d.quote_ident("Order"), "\"Order\"");
        assert_eq!(d.literal(Some("it's")), "'it''s'");
        assert_eq!(d.literal(None), "NULL");
        assert_eq!(d.placeholder(2), "$2");
        assert_eq!(d.param_cast("int4"), "::int4");
        assert_eq!(d.param_cast("_text"), "::text[]");
        assert_eq!(d.paging(500, 501), " offset 500 limit 501");
        assert_eq!(d.kind_of("int8"), TypeKind::Number);
        assert_eq!(d.kind_of("timestamptz"), TypeKind::Date);
        assert_eq!(d.kind_of("jsonb"), TypeKind::Json);
        assert_eq!(d.kind_of("bytea"), TypeKind::Bytes);
        assert_eq!(d.kind_of("bool"), TypeKind::Bool);
        assert_eq!(d.kind_of("text"), TypeKind::Text);
        assert!(d.is_read("select 1"));
        assert!(!d.is_read("update menu set price = 1"));
        assert!(!d.is_read("explain analyze delete from menu"));
        assert_eq!(
            d.explain("select 1", false).as_deref(),
            Some("explain (format json) select 1")
        );
        assert_eq!(d.row_id(), Some("ctid"));
        assert!(d.error_aborts_tx());
        assert!(!d.comparable("json"));
        assert!(d.keywords().contains(&"ilike"));
        assert!(!d.binds_parameters());
    }

    #[test]
    fn placeholders_follow_the_dialect() {
        let d = dialect(Engine::Postgres);
        let (sql, names) = d.placeholders("select * from t where a = :a and b = :b or a = :a::int");
        assert_eq!(
            sql,
            "select * from t where a = $1 and b = $2 or a = $1::int"
        );
        assert_eq!(names, vec!["a", "b"]);
        // Positional `?`: one entry per occurrence; strings and comments untouched.
        let (sql, names) = crate::sql::to_placeholders(
            "select ':x', `:y` from t -- :z\nwhere a = :a and b = :a",
            |_| "?".into(),
        );
        assert_eq!(sql, "select ':x', `:y` from t -- :z\nwhere a = ? and b = ?");
        assert_eq!(names, vec!["a", "a"]);
    }
}
