//! MySQL / MariaDB SQL text rules.

use super::Dialect;
use crate::model::{Engine, TypeKind};

pub struct Mysql;
pub static MYSQL: Mysql = Mysql;

/// MySQL keywords for completion (the common list plus its own words).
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
    "right",
    "inner",
    "cross",
    "straight_join",
    "on",
    "using",
    "group by",
    "order by",
    "limit",
    "offset",
    "insert into",
    "insert ignore into",
    "replace into",
    "on duplicate key update",
    "values",
    "update",
    "set",
    "delete from",
    "create table",
    "create index",
    "drop table",
    "alter table",
    "truncate table",
    "with",
    "recursive",
    "distinct",
    "having",
    "union",
    "case",
    "when",
    "then",
    "else",
    "end",
    "like",
    "regexp",
    "between",
    "exists",
    "true",
    "false",
    "begin",
    "start transaction",
    "commit",
    "rollback",
    "explain",
    "explain format=json",
    "explain analyze",
    "show tables",
    "show create table",
    "show processlist",
    "show variables like",
    "describe",
    "use",
    "auto_increment",
    "primary key",
    "foreign key",
    "references",
    "default",
    "engine=InnoDB",
    "unsigned",
    "count(*)",
    "ifnull",
    "coalesce",
    "now()",
    "date_format",
    "json_extract",
    "json_object",
    "group_concat",
];

/// Reserved words that are likely column / table names and must be quoted.
const RESERVED: &[&str] = &[
    "add",
    "all",
    "alter",
    "and",
    "as",
    "asc",
    "between",
    "by",
    "case",
    "change",
    "check",
    "column",
    "condition",
    "constraint",
    "create",
    "cross",
    "database",
    "default",
    "delete",
    "desc",
    "describe",
    "distinct",
    "drop",
    "else",
    "exists",
    "explain",
    "fetch",
    "for",
    "foreign",
    "from",
    "function",
    "generated",
    "grant",
    "group",
    "groups",
    "having",
    "in",
    "index",
    "inner",
    "insert",
    "interval",
    "into",
    "is",
    "join",
    "key",
    "keys",
    "kill",
    "lead",
    "left",
    "like",
    "limit",
    "lines",
    "load",
    "lock",
    "match",
    "not",
    "null",
    "of",
    "on",
    "option",
    "or",
    "order",
    "outer",
    "partition",
    "primary",
    "range",
    "rank",
    "read",
    "references",
    "rename",
    "repeat",
    "replace",
    "require",
    "right",
    "row",
    "rows",
    "schema",
    "select",
    "set",
    "show",
    "signal",
    "table",
    "then",
    "to",
    "trigger",
    "union",
    "unique",
    "update",
    "usage",
    "use",
    "using",
    "values",
    "when",
    "where",
    "window",
    "with",
    "write",
];

impl Mysql {
    /// [`Dialect::class_of`] of the text as the word scan reads it.
    fn class_plain(&self, sql: &str) -> crate::sql::Class {
        use crate::sql::{Class, Effect};
        let w = crate::sql::words(sql);
        if crate::sql::turns_writes_on(&w) {
            return Class::new(Effect::Dml, false);
        }
        let first = w.first().map(String::as_str).unwrap_or("");
        let second = w.get(1).map(String::as_str).unwrap_or("");
        match first {
            "describe" | "desc" | "use" | "help" | "checksum" => Class::READ,
            "check" if second == "table" => Class::READ,
            // SET GLOBAL / PERSIST change the server for everyone.
            "set" => {
                let global = matches!(second, "global" | "persist" | "persist_only" | "password")
                    || sql.to_ascii_lowercase().contains("@@global");
                if global {
                    Class::new(Effect::Ddl, false)
                } else {
                    Class::READ
                }
            }
            // `RESET MASTER` / `REPLICA` / `PERSIST` change the server.
            "reset" => Class::new(Effect::Ddl, matches!(second, "master" | "binary")),
            "flush" | "optimize" | "repair" | "kill" | "install" | "uninstall" | "purge"
            | "rename" => Class::new(Effect::Ddl, false),
            // `SELECT … INTO @var` reads; `INTO OUTFILE / DUMPFILE` writes a
            // file on the server.
            "select" if w.iter().any(|x| x == "into") => {
                let file = w
                    .windows(2)
                    .any(|p| p[0] == "into" && matches!(p[1].as_str(), "outfile" | "dumpfile"));
                if file {
                    Class::new(Effect::Dml, false)
                } else {
                    let mut rest: Vec<String> = w.clone();
                    rest.retain(|x| x != "into");
                    crate::sql::class_words(&rest)
                }
            }
            _ => crate::sql::class_words(&w),
        }
    }
}

/// Where the next executable comment opens in `s` and how long its marker
/// is: MySQL `/*!`, MariaDB `/*M!` (review #6).
fn exec_comment(s: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    while let Some(k) = s[from..].find("/*") {
        let at = from + k;
        let rest = &s[at + 2..];
        if rest.starts_with('!') {
            return Some((at, 3));
        }
        if rest.starts_with("M!") || rest.starts_with("m!") {
            return Some((at, 4));
        }
        from = at + 2;
    }
    None
}

/// Does `sql` hold a MySQL / MariaDB executable comment (`/*!`, `/*M!`)?
pub fn has_exec_comment(sql: &str) -> bool {
    exec_comment(sql).is_some()
}

/// Other readings of `sql` as MySQL runs it: with `/*!NNNNN` (MariaDB also
/// `/*M!NNNNNN`) / `*/` markers removed (the comment body is code), and with
/// backslash escapes inside strings removed (`'\''` is one string to MySQL).
fn mysql_readings(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    if has_exec_comment(sql) {
        let mut t = String::with_capacity(sql.len());
        let mut rest = sql;
        while let Some((i, len)) = exec_comment(rest) {
            t.push_str(&rest[..i]);
            let after = rest[i + len..].trim_start_matches(|c: char| c.is_ascii_digit());
            match after.find("*/") {
                Some(j) => {
                    t.push(' ');
                    t.push_str(&after[..j]);
                    t.push(' ');
                    rest = &after[j + 2..];
                }
                None => {
                    t.push_str(after);
                    rest = "";
                }
            }
        }
        t.push_str(rest);
        out.push(t);
    }
    if sql.contains('\\') {
        let base = out.last().cloned().unwrap_or_else(|| sql.to_owned());
        let mut t = String::with_capacity(base.len());
        let mut it = base.chars();
        while let Some(c) = it.next() {
            if c == '\\' {
                it.next();
            } else {
                t.push(c);
            }
        }
        out.push(t);
    }
    out
}

impl Dialect for Mysql {
    fn engine(&self) -> Engine {
        Engine::Mysql
    }
    fn name(&self) -> &'static str {
        "MySQL"
    }
    /// Backticks, only when needed: other characters than `[a-z0-9_$]`, a
    /// leading digit, or a reserved word.
    fn quote_ident(&self, s: &str) -> String {
        let plain = !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '$')
            && !s.starts_with(|c: char| c.is_ascii_digit())
            && !RESERVED.contains(&s);
        if plain {
            s.to_owned()
        } else {
            format!("`{}`", s.replace('`', "``"))
        }
    }
    fn quote_name(&self, s: &str) -> String {
        let q = self.quote_ident(s);
        if q == s && crate::sql::is_reserved(s) {
            format!("`{s}`")
        } else {
            q
        }
    }
    fn transactional_ddl(&self) -> bool {
        false
    }
    /// MySQL treats `\` as an escape in string literals (unless
    /// NO_BACKSLASH_ESCAPES), so both the quote and the backslash are doubled.
    fn literal(&self, v: Option<&str>) -> String {
        match v {
            None => "null".into(),
            Some(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "''")),
        }
    }
    /// A `bit` column reads the text `'1'` as its character code: `?+0`
    /// makes it the number.
    fn param_cast(&self, type_name: &str) -> String {
        let ty = type_name.split('(').next().unwrap_or("").trim();
        if ty.eq_ignore_ascii_case("bit") {
            // As an integer; `+ 0` would go through a double.
            " div 1".into()
        } else {
            String::new()
        }
    }
    fn placeholder(&self, _n: usize) -> String {
        "?".into()
    }
    fn kind_of(&self, type_name: &str) -> TypeKind {
        let t = type_name.to_ascii_lowercase();
        let base = t.split(['(', ' ']).next().unwrap_or("");
        match base {
            "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "bigint" | "decimal"
            | "numeric" | "float" | "double" | "real" | "year" | "bit" => TypeKind::Number,
            "date" | "datetime" | "timestamp" | "time" => TypeKind::Date,
            "json" => TypeKind::Json,
            "bool" | "boolean" => TypeKind::Bool,
            "binary" | "varbinary" | "blob" | "tinyblob" | "mediumblob" | "longblob"
            | "geometry" | "point" | "linestring" | "polygon" | "vector" => TypeKind::Bytes,
            _ => TypeKind::Text,
        }
    }
    fn keywords(&self) -> &'static [&'static str] {
        KEYWORDS
    }
    fn class_of(&self, sql: &str) -> crate::sql::Class {
        // Review #13: MySQL runs the text of `/*! … */` comments and reads
        // `\'` inside a string as a quote, both of which the word scan
        // misses; classify those readings too and keep the strictest.
        let mut c = self.class_plain(sql);
        for alt in mysql_readings(sql) {
            let a = self.class_plain(&alt);
            if a.effect > c.effect || (a.effect == c.effect && a.destructive) {
                c = a;
            }
        }
        c
    }
    /// FORMAT=JSON for the estimate; ANALYZE (8.0.18+) runs the statement and
    /// returns the indented tree with actual rows and times.
    fn explain(&self, sql: &str, analyze: bool) -> Option<String> {
        Some(if analyze {
            format!("explain analyze {sql}")
        } else {
            format!("explain format=json {sql}")
        })
    }
    fn distinct_from(&self, col: &str, lit: &str) -> String {
        format!("not ({col} <=> {lit})")
    }
    fn text_like(&self, col: &str, pattern: &str, negate: bool) -> String {
        let not = if negate { "not " } else { "" };
        format!("cast({col} as char) {not}like {pattern}")
    }
    fn regex_match(&self, col: &str, pattern: &str) -> Option<String> {
        Some(format!("cast({col} as char) regexp {pattern}"))
    }
    fn comparable(&self, type_name: &str) -> bool {
        !matches!(self.kind_of(type_name), TypeKind::Json | TypeKind::Bytes)
            || type_name.starts_with("varbinary")
            || type_name.starts_with("binary")
    }
    fn binds_parameters(&self) -> bool {
        true
    }
    fn ddl_note(&self) -> &'static str {
        "as returned by MySQL (SHOW CREATE TABLE / SHOW CREATE VIEW)"
    }
}

#[cfg(test)]
mod tests {
    use crate::dialect::dialect;
    use crate::model::{Engine, TypeKind};

    #[test]
    fn mysql_dialect() {
        let d = dialect(Engine::Mysql);
        assert_eq!(d.engine(), Engine::Mysql);
        assert_eq!(d.quote_ident("orders"), "orders");
        assert_eq!(d.quote_ident("order"), "`order`");
        assert_eq!(d.quote_ident("Order Items"), "`Order Items`");
        assert_eq!(d.quote_ident("a`b"), "`a``b`");
        assert_eq!(d.quote_ident("1st"), "`1st`");
        assert_eq!(d.literal(Some("it's a \\ path")), "'it''s a \\\\ path'");
        assert_eq!(d.literal(None), "null");
        assert_eq!(d.placeholder(3), "?");
        assert_eq!(d.paging(500, 501), " limit 501 offset 500");
        assert_eq!(d.kind_of("int unsigned"), TypeKind::Number);
        assert_eq!(d.kind_of("decimal(10,2)"), TypeKind::Number);
        assert_eq!(d.kind_of("varchar(120)"), TypeKind::Text);
        assert_eq!(d.kind_of("enum('new','paid')"), TypeKind::Text);
        assert_eq!(d.kind_of("datetime"), TypeKind::Date);
        assert_eq!(d.kind_of("json"), TypeKind::Json);
        assert_eq!(d.kind_of("longblob"), TypeKind::Bytes);
        assert!(d.is_read("show create table orders"));
        assert!(d.is_read("describe orders"));
        assert!(d.is_read("select * from orders"));
        assert!(!d.is_read("replace into t values (1)"));
        assert!(!d.is_read("set global max_connections = 10"));
        assert_eq!(
            d.explain("select 1", false).as_deref(),
            Some("explain format=json select 1")
        );
        assert_eq!(
            d.explain("select 1", true).as_deref(),
            Some("explain analyze select 1")
        );
        assert_eq!(d.row_id(), None);
        assert!(d.default_keyword());
        assert!(d.binds_parameters());
        assert!(!d.error_aborts_tx());
        assert_eq!(d.distinct_from("a", "'x'"), "not (a <=> 'x')");
        // Positional `?`: a repeated name is bound again.
        let (sql, names) = d.placeholders("select * from t where a = :a and b = `:b` or a = :a");
        assert_eq!(sql, "select * from t where a = ? and b = `:b` or a = ?");
        assert_eq!(names, vec!["a", "a"]);
        assert!(!d.comparable("json"));
        assert!(d.comparable("varchar(10)"));
    }

    #[test]
    fn executable_comments_and_backslash_quotes_are_classified() {
        use crate::sql::Effect;
        let d: &dyn crate::dialect::Dialect = &super::MYSQL;
        for (q, want) in [
            ("/*!50000 drop table orders */", Effect::Ddl),
            ("select 1 /*!50000 into outfile '/tmp/x' */", Effect::Dml),
            ("with a as (select '\\'' x) delete from orders", Effect::Dml),
            ("set session transaction read write", Effect::Dml),
            ("select 'it\\'s fine' from t", Effect::Read),
            ("select 1 /* plain comment */", Effect::Read),
            // Review #6: MariaDB runs `/*M! … */` too.
            ("select 1 /*M!100000 into outfile '/tmp/x' */", Effect::Dml),
            ("/*M! drop table orders */", Effect::Ddl),
        ] {
            assert_eq!(d.class_of(q).effect, want, "{q}");
        }
        assert!(d.class_of("/*!40000 drop table t */").destructive);
    }
}
