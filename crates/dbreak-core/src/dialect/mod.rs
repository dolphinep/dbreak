//! Pure, engine-specific SQL text rules (X7: moved out of `driver/`):
//! quoting, literals, placeholders, paging, type kinds, keywords, EXPLAIN.
//! No I/O; every method is unit-tested.

pub mod duckdb;
pub mod mysql;
pub mod postgres;
pub mod sqlite;

use crate::model::{Engine, TypeKind};

/// One ORDER BY column of a keyset page boundary ([`Dialect::keyset_after`]).
#[derive(Debug, Clone, Copy)]
pub struct KeysetKey<'a> {
    pub column: &'a str,
    pub asc: bool,
    /// The last loaded row's value (never NULL: keyset needs NOT NULL keys).
    pub value: &'a str,
    /// The column is numeric: the value may go out unquoted.
    pub number: bool,
}

/// `-12`, `3.5`, `1e9`: safe to send as a bare numeric literal.
pub fn is_plain_number(v: &str) -> bool {
    let digits = v.strip_prefix('-').unwrap_or(v);
    digits.starts_with(|c: char| c.is_ascii_digit())
        && v.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E'))
        && v.parse::<f64>().is_ok_and(f64::is_finite)
}

/// Pure, engine-specific SQL text rules. No I/O; every method is unit-tested.
pub trait Dialect: Sync {
    fn engine(&self) -> Engine;
    /// The engine's lexical rules ([`crate::lex`]).
    fn flavor(&self) -> crate::lex::Flavor {
        self.engine().into()
    }
    /// "PostgreSQL", "SQLite", "MySQL".
    fn name(&self) -> &'static str;
    /// Quote an identifier only when it needs it.
    fn quote_ident(&self, s: &str) -> String;
    /// A text value (or NULL) as a SQL literal.
    fn literal(&self, v: Option<&str>) -> String;
    /// Bytes given as hex digits, as a SQL literal.
    fn bytes_literal(&self, hex: &str) -> String {
        format!("x'{hex}'")
    }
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
    /// X9 (2) keyset paging: the WHERE predicate that selects the rows after
    /// `keys` (the last loaded row's values of the ORDER BY columns, which
    /// together are unique and NOT NULL, e.g. the primary key). Expanded
    /// `(a > x) or (a = x and b > y)` form so mixed directions work on every
    /// engine; numbers go unquoted so MySQL compares them exactly.
    fn keyset_after(&self, keys: &[KeysetKey<'_>]) -> String {
        let lit = |k: &KeysetKey<'_>| {
            if k.number && is_plain_number(k.value) {
                k.value.to_owned()
            } else {
                self.literal(Some(k.value))
            }
        };
        let mut ors = Vec::with_capacity(keys.len());
        for (i, k) in keys.iter().enumerate() {
            let mut ands: Vec<String> = keys[..i]
                .iter()
                .map(|e| format!("{} = {}", self.quote_ident(e.column), lit(e)))
                .collect();
            let op = if k.asc { ">" } else { "<" };
            ands.push(format!("{} {op} {}", self.quote_ident(k.column), lit(k)));
            ors.push(format!("({})", ands.join(" and ")));
        }
        format!("({})", ors.join(" or "))
    }
    /// Kind of a type name as the driver reports it.
    fn kind_of(&self, type_name: &str) -> TypeKind;
    /// Words for the completion popup.
    fn keywords(&self) -> &'static [&'static str];
    /// X9: what the statement may do (access modes, prod guard); the
    /// generic rules of [`crate::sql::class_of`] plus this engine's own.
    fn class_of(&self, sql: &str) -> crate::sql::Class {
        crate::sql::class_of(self.flavor(), sql)
    }
    /// Does the statement only read (prod guard)? A locking read is a write.
    fn is_read(&self, sql: &str) -> bool {
        self.class_of(sql).effect == crate::sql::Effect::Read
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
    /// `SAVEPOINT` / `ROLLBACK TO SAVEPOINT` work inside a transaction
    /// (review #36: a failed grid submit inside the user's transaction
    /// goes back to a savepoint instead of rolling everything back).
    fn savepoints(&self) -> bool {
        true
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
        crate::sql::to_placeholders(self.flavor(), sql, |n| self.placeholder(n))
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
        Engine::Duckdb => &duckdb::DUCKDB,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TypeKind;

    /// S1: a corpus of statements that write, each in several disguises
    /// (case, comments, a `$` inside names, CTE / COPY wrappers): no dialect
    /// may call any of them a plain read.
    #[test]
    fn writes_never_classify_as_reads_in_any_dialect() {
        use crate::sql::Effect;
        let writes = [
            "delete from t",
            "update t set a = 1 where id = 2",
            "insert into t values (1)",
            "drop table t",
            "truncate t",
            "alter table t add column c int",
            "create table t (a int)",
            "merge into t using s on t.id = s.id when matched then delete",
            "select * into t2 from t",
        ];
        let disguises: [fn(&str) -> String; 7] = [
            |w| w.to_owned(),
            |w| w.to_uppercase(),
            |w| format!("/* select */ {w}"),
            |w| format!("-- select\n{w}"),
            |w| format!("with a$b$ as (select 1) {w}"),
            |w| format!("with x as (select 1 as a$q$) {w}"),
            |w| format!("  \n\t{w}  "),
        ];
        for engine in [
            Engine::Postgres,
            Engine::Sqlite,
            Engine::Mysql,
            Engine::Duckdb,
        ] {
            let d = dialect(engine);
            for w in writes {
                // MySQL: `SELECT … INTO name` fills variables, no table.
                if engine == Engine::Mysql && w.starts_with("select") {
                    continue;
                }
                // A CTE only stands before DML (engines reject `WITH … DROP`).
                let dml = ["delete", "update", "insert", "merge"]
                    .iter()
                    .any(|v| w.starts_with(v));
                for (k, f) in disguises.iter().enumerate() {
                    if matches!(k, 4 | 5) && !dml {
                        continue;
                    }
                    let q = f(w);
                    let c = d.class_of(&q);
                    assert_ne!(c.effect, Effect::Read, "{engine:?}: {q:?} read as a read");
                    assert_ne!(c.effect, Effect::Lock, "{engine:?}: {q:?} read as a lock");
                }
            }
        }
        let pg = dialect(Engine::Postgres);
        for q in [
            "copy (delete from t returning *) to stdout",
            "COPY (WITH x AS (SELECT 1) UPDATE t SET a = 1 RETURNING a) TO STDOUT",
        ] {
            assert_eq!(pg.class_of(q).effect, Effect::Dml, "{q}");
        }
    }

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
        // Review #59: a catalog name never becomes SQL of its own.
        assert_eq!(
            d.param_cast("evil; drop table t --"),
            "::\"evil; drop table t --\""
        );
        assert_eq!(d.param_cast("_My\"T"), "::\"My\"\"T\"[]");
        // Review #5: a backslash is never an escape the server could read.
        assert_eq!(d.literal(Some("\\' or 1=1 --")), "E'\\\\'' or 1=1 --'");
        assert_eq!(d.literal(Some("it's")), "'it''s'");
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
            crate::lex::Flavor::Mysql,
            "select ':x', `:y` from t -- :z\nwhere a = :a and b = :a",
            |_| "?".into(),
        );
        assert_eq!(sql, "select ':x', `:y` from t -- :z\nwhere a = ? and b = ?");
        assert_eq!(names, vec!["a", "a"]);
    }

    /// X9: the statement classifier across the three engines. `R` read,
    /// `L` locking read, `D` DML, `X` DDL; a trailing `!` = destructive.
    #[test]
    fn classifier_across_engines() {
        use crate::sql::Effect;
        let all = [Engine::Postgres, Engine::Mysql, Engine::Sqlite];
        let pg = [Engine::Postgres];
        let my = [Engine::Mysql];
        let lite = [Engine::Sqlite];
        let duck = [Engine::Duckdb];
        let cases: &[(&[Engine], &str, &str)] = &[
            // Plain reads, comments and strings that contain write words.
            (&all, "select * from orders", "R"),
            (&all, "  (select 1)", "R"),
            (&all, "SELECT 'delete from t' AS x", "R"),
            (&all, "-- drop table orders\nselect 1", "R"),
            (&all, "/* update t set a = 1 */ select 1", "R"),
            (&pg, "select $$truncate t$$", "R"),
            (&all, "select \"update\" from t", "R"),
            (&all, "values (1), (2)", "R"),
            (&all, "with a as (select 1) select * from a", "R"),
            (&all, "begin", "R"),
            (&all, "commit", "R"),
            (&all, "", "R"),
            // Locking reads: writes where only reads are allowed.
            (&all, "select * from orders where id = 1 for update", "L"),
            (&pg, "select * from orders for share", "L"),
            (
                &pg,
                "select * from orders for no key update skip locked",
                "L",
            ),
            (&my, "select * from orders lock in share mode", "L"),
            (
                &pg,
                "with o as (select 1) select * from orders for update",
                "L",
            ),
            (&pg, "lock table orders in access exclusive mode", "L"),
            (&my, "lock tables orders write", "L"),
            // DML, CTEs with DML.
            (&all, "insert into t values (1)", "D"),
            (&all, "update t set a = 1 where id = 2", "D"),
            (&all, "update t set a = 1", "D!"),
            (&all, "delete from t where id = 1", "D"),
            (&all, "DELETE FROM t", "D!"),
            (
                &pg,
                "with d as (delete from t returning *) select * from d",
                "D!",
            ),
            (
                &pg,
                "with d as (delete from t where id = 1 returning *) select * from d",
                "D",
            ),
            (
                &pg,
                "with s as (select 1 as n) insert into t select n from s",
                "D",
            ),
            (
                &pg,
                "WITH x AS (SELECT 1) UPDATE t SET a = 1 WHERE b = 2",
                "D",
            ),
            (
                &pg,
                "merge into t using s on t.id = s.id when matched then delete",
                "D",
            ),
            (&my, "replace into t values (1)", "D"),
            (&lite, "insert or replace into t values (1)", "D"),
            (&my, "load data infile 'x.csv' into table t", "D"),
            // COPY / CALL / DO: rows change, or may.
            (&pg, "copy orders from stdin", "D"),
            (&pg, "copy orders to '/tmp/x.csv'", "D"),
            (&pg, "copy (select * from orders) to stdout", "R"),
            // Review #29: a column named stdout, and DuckDB's COPY.
            (&pg, "copy (select stdout from logs) to '/tmp/x.csv'", "D"),
            (&duck, "copy (select * from orders) to 'out.csv'", "D"),
            (&duck, "copy (select 1 as stdout) to '/dev/stdout'", "D"),
            (&pg, "call refresh_totals()", "D"),
            (&my, "call refresh_totals()", "D"),
            (&pg, "do $$ begin delete from t; end $$", "D"),
            // EXPLAIN runs the statement only with ANALYZE.
            (&all, "explain select 1", "R"),
            (&pg, "explain (format json) delete from t", "R"),
            (&pg, "explain (analyze false) delete from t", "R"),
            (&pg, "explain analyze select 1", "R"),
            (&pg, "explain analyze delete from t", "D!"),
            (
                &pg,
                "explain (analyze, buffers, format json) insert into t values (1)",
                "D",
            ),
            (&pg, "explain analyze select * from t for update", "L"),
            (&my, "explain analyze update t set a = 1 where id = 1", "D"),
            (&my, "explain format=tree select 1", "R"),
            (&lite, "explain query plan select 1", "R"),
            // DDL and destructive DDL.
            (&all, "create table x (id int)", "X"),
            (&all, "create index i on t (a)", "X"),
            (&all, "alter table t add column x int", "X"),
            (&all, "alter table t drop column x", "X!"),
            (&all, "drop table t", "X!"),
            (&pg, "truncate t", "X!"),
            (&my, "truncate table t", "X!"),
            (&pg, "grant select on t to public", "X"),
            (&pg, "vacuum t", "X"),
            (&pg, "select * into backup from t", "X"),
            (&pg, "prepare p as delete from t", "D!"),
            (&pg, "prepare p as select 1", "R"),
            (&pg, "unknown_command now", "X"),
            // Engine rules.
            (&my, "show create table t", "R"),
            (&my, "describe t", "R"),
            (&my, "use shop", "R"),
            (&my, "set @a = 1", "R"),
            (&my, "set session sql_mode = ''", "R"),
            (&my, "set global max_connections = 10", "X"),
            (&my, "set @@global.max_connections = 10", "X"),
            (&my, "select count(*) into @n from t", "R"),
            (&my, "select * from t into outfile '/tmp/t.csv'", "D"),
            (&my, "rename table a to b", "X"),
            (&my, "flush privileges", "X"),
            (&lite, "pragma table_info(t)", "R"),
            (&lite, "pragma foreign_keys", "R"),
            (&lite, "pragma foreign_keys = off", "X"),
            (&lite, "attach database 'x.db' as x", "X"),
            (&lite, "vacuum", "X"),
        ];
        for (engines, sql, want) in cases {
            for e in *engines {
                let c = dialect(*e).class_of(sql);
                let effect = match c.effect {
                    Effect::Read => "R",
                    Effect::Lock => "L",
                    Effect::Dml => "D",
                    Effect::Ddl => "X",
                };
                let got = format!("{effect}{}", if c.destructive { "!" } else { "" });
                assert_eq!(&got, want, "{e:?}: {sql}");
                assert_eq!(dialect(*e).is_read(sql), *want == "R", "{e:?}: {sql}");
            }
        }
    }

    #[test]
    fn keyset_predicates_per_dialect() {
        let k = |column, asc, value, number| KeysetKey {
            column,
            asc,
            value,
            number,
        };
        let one = [k("id", true, "1000", true)];
        let two = [k("Group", false, "it's", false), k("id", true, "7", true)];
        let cases = [
            (
                Engine::Postgres,
                "((id > 1000))",
                "((\"Group\" < 'it''s') or (\"Group\" = 'it''s' and id > 7))",
            ),
            (
                Engine::Mysql,
                "((id > 1000))",
                "((`Group` < 'it''s') or (`Group` = 'it''s' and id > 7))",
            ),
            (
                Engine::Sqlite,
                "((id > 1000))",
                "((\"Group\" < 'it''s') or (\"Group\" = 'it''s' and id > 7))",
            ),
        ];
        for (e, want_one, want_two) in cases {
            let d = dialect(e);
            assert_eq!(d.keyset_after(&one), want_one, "{e:?}");
            assert_eq!(d.keyset_after(&two), want_two, "{e:?}");
        }
        // Not a plain number: quoted even in a numeric column.
        let d = dialect(Engine::Postgres);
        assert_eq!(
            d.keyset_after(&[k("n", true, "NaN", true)]),
            "((n > 'NaN'))"
        );
        assert_eq!(
            d.keyset_after(&[k("n", true, "1;drop", true)]),
            "((n > '1;drop'))"
        );
        assert_eq!(
            d.keyset_after(&[k("n", false, "-2.5e3", true)]),
            "((n < -2.5e3))"
        );
    }
}
