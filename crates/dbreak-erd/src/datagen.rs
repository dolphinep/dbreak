//! X6 data generator (pure: no egui, no I/O, never touches a database).
//!
//! A [`GenPlan`] lists tables (from a W3a [`Design`]: a design document or
//! the live schema seeded into one) with a row count and one generator per
//! column. [`auto`] picks generators from column names and types;
//! [`ai_prompt`] / [`from_reply`] let the Assistant pick instead (the reply
//! is parsed, never run). [`script`] turns the plan into INSERT batches in
//! foreign-key order. Values come from a seeded SplitMix64, so the same
//! plan and seed give the same script.
//!
//! Foreign keys pick a random existing parent row with a scalar subquery
//! (`(select id from parent order by random() limit 1)`), so generated
//! parents inserted earlier in the same script are picked too and the
//! generator never needs to know server-assigned keys. Tables whose rows
//! may collide on a key made of picked values get the engine's
//! "skip conflicting rows" form (`on conflict do nothing`, `insert ignore`,
//! `insert or ignore`).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};

use crate::dialect::Dialect;
use crate::erd::design::{DColumn, DTable, Design, PType};
use crate::model::Engine;

/// One column's value source.
#[derive(Debug, Clone, PartialEq)]
pub enum Gen {
    /// Left out of the INSERT (identity / serial / default).
    Skip,
    Sequence {
        start: i64,
    },
    Uuid,
    FullName,
    FirstName,
    LastName,
    Email,
    Phone,
    Address,
    City,
    Lorem {
        words: u32,
    },
    DateRange {
        from: NaiveDate,
        to: NaiveDate,
        time: bool,
    },
    Pick(Vec<String>),
    /// A random row of the referenced table: (qualified table, column).
    FkPick {
        table: String,
        column: String,
    },
    IntRange {
        min: i64,
        max: i64,
    },
    DecRange {
        min: f64,
        max: f64,
        scale: u32,
    },
    Bool {
        true_ratio: f64,
    },
    Const(String),
}

/// The generator names the UI and the Assistant use.
pub const NAMES: [&str; 18] = [
    "skip",
    "sequence",
    "uuid",
    "full name",
    "first name",
    "last name",
    "email",
    "phone",
    "address",
    "city",
    "lorem",
    "date range",
    "enum pick",
    "fk pick",
    "int range",
    "decimal range",
    "bool",
    "constant",
];

impl Gen {
    pub fn name(&self) -> &'static str {
        match self {
            Gen::Skip => "skip",
            Gen::Sequence { .. } => "sequence",
            Gen::Uuid => "uuid",
            Gen::FullName => "full name",
            Gen::FirstName => "first name",
            Gen::LastName => "last name",
            Gen::Email => "email",
            Gen::Phone => "phone",
            Gen::Address => "address",
            Gen::City => "city",
            Gen::Lorem { .. } => "lorem",
            Gen::DateRange { .. } => "date range",
            Gen::Pick(_) => "enum pick",
            Gen::FkPick { .. } => "fk pick",
            Gen::IntRange { .. } => "int range",
            Gen::DecRange { .. } => "decimal range",
            Gen::Bool { .. } => "bool",
            Gen::Const(_) => "constant",
        }
    }

    /// The generator called `name` with default parameters; `fk` = the
    /// column's parent when it has one, `today` anchors date ranges.
    pub fn from_name(name: &str, fk: Option<&(String, String)>, today: NaiveDate) -> Option<Gen> {
        let n = name.trim().to_ascii_lowercase().replace(['_', '-'], " ");
        Some(match n.as_str() {
            "skip" | "default" => Gen::Skip,
            "sequence" | "seq" => Gen::Sequence { start: 1 },
            "uuid" => Gen::Uuid,
            "full name" | "name" => Gen::FullName,
            "first name" => Gen::FirstName,
            "last name" => Gen::LastName,
            "email" => Gen::Email,
            "phone" => Gen::Phone,
            "address" => Gen::Address,
            "city" => Gen::City,
            "lorem" | "text" => Gen::Lorem { words: 6 },
            "date range" | "date" | "timestamp" => Gen::DateRange {
                from: today - Duration::days(365),
                to: today,
                time: true,
            },
            "enum pick" | "enum" | "pick" => Gen::Pick(vec!["a".into(), "b".into()]),
            "fk pick" | "fk" => {
                let (table, column) = fk?.clone();
                Gen::FkPick { table, column }
            }
            "int range" | "int" | "integer" => Gen::IntRange { min: 1, max: 100 },
            "decimal range" | "decimal" | "numeric" | "money" => Gen::DecRange {
                min: 1.0,
                max: 500.0,
                scale: 2,
            },
            "bool" | "boolean" => Gen::Bool { true_ratio: 0.5 },
            "constant" | "const" => Gen::Const(String::new()),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColPlan {
    pub name: String,
    /// Type as the engine spells it (shown in the UI and the AI prompt).
    pub ty: String,
    pub how: Gen,
    /// Share of NULLs (0..=1); only for nullable columns.
    pub null_ratio: f64,
    pub nullable: bool,
    pub unique: bool,
    /// (qualified parent table, parent column) for FK columns.
    pub fk: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TablePlan {
    pub schema: String,
    pub name: String,
    pub rows: usize,
    pub include: bool,
    pub cols: Vec<ColPlan>,
}

impl TablePlan {
    pub fn qualified(&self) -> String {
        format!("{}.{}", self.schema, self.name)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenPlan {
    pub tables: Vec<TablePlan>,
    pub seed: u64,
    /// Rows per INSERT statement.
    pub batch: usize,
}

// ---- random numbers -------------------------------------------------

/// SplitMix64: tiny, seeded, good enough for test data.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// Uniform in [lo, hi] (inclusive).
    pub fn range(&mut self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo;
        }
        // In i128 so `i64::MIN..=i64::MAX` (from a hostile CHECK) neither
        // overflows nor wraps the span to zero (S5b #61).
        let span = (i128::from(hi) - i128::from(lo) + 1) as u128;
        (i128::from(lo) + (u128::from(self.next_u64()) % span) as i128) as i64
    }
    pub fn pick<'a>(&mut self, list: &'a [&'a str]) -> &'a str {
        list[(self.next_u64() % list.len() as u64) as usize]
    }
}

const FIRST: &[&str] = &[
    "Ann", "Ben", "Chai", "Dao", "Ella", "Fah", "Gus", "Hana", "Ivan", "Jin", "Kai", "Lena",
    "Mali", "Nok", "Omar", "Ploy", "Quinn", "Rin", "Sam", "Tara", "Uma", "Vic", "Wan", "Yui",
];
const LAST: &[&str] = &[
    "Adams", "Boonma", "Chen", "Diaz", "Evans", "Fischer", "Garcia", "Huang", "Ito", "Jensen",
    "Kaewdee", "Lopez", "Meyer", "Nakamura", "Olsen", "Park", "Rossi", "Saetang", "Tanaka", "Wong",
];
const STREETS: &[&str] = &[
    "Main St",
    "Oak Ave",
    "River Rd",
    "Sukhumvit Rd",
    "Market St",
    "Lake View",
    "Hill Lane",
    "Station Rd",
    "Garden Soi",
    "Harbour Way",
];
const CITIES: &[&str] = &[
    "Bangkok",
    "Chiang Mai",
    "Phuket",
    "Khon Kaen",
    "Osaka",
    "Berlin",
    "Lisbon",
    "Toronto",
    "Melbourne",
    "Seoul",
    "Nairobi",
    "Lima",
];
const LOREM: &[&str] = &[
    "lorem",
    "ipsum",
    "dolor",
    "sit",
    "amet",
    "consectetur",
    "adipiscing",
    "elit",
    "sed",
    "do",
    "eiusmod",
    "tempor",
    "incididunt",
    "ut",
    "labore",
    "et",
    "dolore",
    "magna",
    "aliqua",
    "enim",
    "minim",
    "veniam",
    "quis",
    "nostrud",
];

// ---- automatic choice -------------------------------------------------

/// Quoted literals of a CHECK expression that limits `col` to a list
/// (`col in ('a','b')`, PostgreSQL's `col = any (array['a'::text, …])`).
pub fn check_values(expr: &str, col: &str) -> Option<Vec<String>> {
    let low = expr.to_ascii_lowercase();
    if !(low.contains(" in (") || low.contains("any (array[")) {
        return None;
    }
    // The column must appear as a word outside the quoted values.
    let bare: String = low.split('\'').step_by(2).collect::<Vec<_>>().join(" ");
    let named = bare
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|w| w == col.to_ascii_lowercase());
    if !named {
        return None;
    }
    let mut out = Vec::new();
    let mut chars = expr.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if c != '\'' {
            continue;
        }
        let mut v = String::new();
        while let Some((_, d)) = chars.next() {
            if d == '\'' {
                if chars.peek().is_some_and(|(_, e)| *e == '\'') {
                    chars.next();
                    v.push('\'');
                    continue;
                }
                break;
            }
            v.push(d);
        }
        out.push(v);
    }
    (!out.is_empty()).then_some(out)
}

/// One side of a CHECK range; `open`: the value itself is not allowed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bound {
    pub at: f64,
    pub open: bool,
}

/// Bounds a CHECK puts on a number column: `col between 1 and 5`,
/// `(col >= 1) and (col <= 5)`, `col > 0` (min, max; missing sides `None`).
pub fn check_range(expr: &str, col: &str) -> (Option<Bound>, Option<Bound>) {
    let low = expr.to_ascii_lowercase().replace(['(', ')'], " ");
    let words: Vec<&str> = low.split_whitespace().collect();
    let col = col.to_ascii_lowercase();
    let num = |w: Option<&&str>, open| {
        w.and_then(|w| w.split("::").next())
            .and_then(|w| w.trim_matches('\'').parse::<f64>().ok())
            .map(|at| Bound { at, open })
    };
    let (mut lo, mut hi) = (None, None);
    for (i, w) in words.iter().enumerate() {
        if *w != col {
            continue;
        }
        match words.get(i + 1).copied() {
            Some("between") => {
                lo = num(words.get(i + 2), false);
                hi = num(words.get(i + 4), false);
            }
            Some(">=") => lo = num(words.get(i + 2), false),
            Some(">") => lo = num(words.get(i + 2), true),
            Some("<=") => hi = num(words.get(i + 2), false),
            Some("<") => hi = num(words.get(i + 2), true),
            _ => {}
        }
    }
    (lo, hi)
}

/// `g` narrowed to the CHECK bounds of `c` in `t`.
fn clamp_to_checks(g: Gen, t: &DTable, c: &DColumn) -> Gen {
    let (mut lo, mut hi) = (None, None);
    for k in &t.checks {
        let (a, b) = check_range(&k.expr, &c.name);
        lo = lo.or(a);
        hi = hi.or(b);
    }
    match g {
        Gen::IntRange { min, max } => {
            let min = lo.map_or(min, |b| {
                let n = b.at.ceil();
                n as i64 + i64::from(b.open && n == b.at)
            });
            let max = hi.map_or(max, |b| {
                let n = b.at.floor();
                n as i64 - i64::from(b.open && n == b.at)
            });
            Gen::IntRange {
                min,
                max: max.max(min),
            }
        }
        Gen::DecRange { min, max, scale } => {
            // The next value the scale can write.
            let step = 10f64.powi(-(scale as i32));
            let open = |b: Bound| if b.open { step } else { 0.0 };
            let min = lo.map_or(min, |b| b.at + open(b));
            let max = hi.map_or(max, |b| b.at - open(b)).max(min);
            Gen::DecRange { min, max, scale }
        }
        g => g,
    }
}

fn type_text(c: &DColumn) -> String {
    if c.raw.is_empty() {
        format!("{:?}", c.ty).to_ascii_lowercase()
    } else {
        c.raw.clone()
    }
}

/// The generator for column `c` of table `t` by name and type.
pub fn auto(d: &Design, t: &DTable, c: &DColumn, today: NaiveDate) -> Gen {
    let name = c.name.to_ascii_lowercase();
    let raw = c.raw.to_ascii_lowercase();
    let has = |w: &str| name.contains(w);
    let serial = matches!(c.ty, PType::Serial | PType::BigSerial)
        || c.auto
        || raw.contains("serial")
        || raw.contains("identity")
        || c.default.as_deref().is_some_and(|x| x.contains("nextval"));
    if serial || c.generated.is_some() {
        return Gen::Skip;
    }
    if let Some((table, column)) = fk_of(d, t, c) {
        return Gen::FkPick { table, column };
    }
    // A list of allowed values: an enum type, MySQL enum(…), or a CHECK.
    if let Some(e) = d.enums.iter().find(|e| e.named_by(&c.raw, &t.schema)) {
        return Gen::Pick(e.values.iter().map(|v| v.name.clone()).collect());
    }
    if let Some(v) = crate::celledit::mysql_enum_labels(&c.raw) {
        return Gen::Pick(v);
    }
    if let Some(v) = t.checks.iter().find_map(|k| check_values(&k.expr, &c.name)) {
        return Gen::Pick(v);
    }
    let date = |time| Gen::DateRange {
        from: today - Duration::days(365),
        to: today,
        time,
    };
    match c.ty {
        PType::Uuid => return Gen::Uuid,
        PType::Boolean => return Gen::Bool { true_ratio: 0.5 },
        PType::Date => return date(false),
        PType::Timestamp | PType::TimestampTz => return date(true),
        PType::Time => return Gen::Const("12:00:00".into()),
        PType::Json => return Gen::Const("{}".into()),
        PType::Bytes => return Gen::Skip,
        _ => {}
    }
    let numeric = matches!(c.ty, PType::Numeric(..) | PType::Real | PType::Double);
    let integer = matches!(c.ty, PType::Integer | PType::BigInt | PType::SmallInt);
    if c.pk && integer {
        return Gen::Sequence { start: 1 };
    }
    if integer || numeric {
        if has("price") || has("amount") || has("total") || has("cost") || has("salary") {
            return Gen::DecRange {
                min: 1.0,
                max: 500.0,
                scale: if integer { 0 } else { 2 },
            };
        }
        if has("qty") || has("quantity") {
            return Gen::IntRange { min: 1, max: 10 };
        }
        if has("age") {
            return Gen::IntRange { min: 18, max: 80 };
        }
        if has("stock") || has("count") {
            return Gen::IntRange { min: 0, max: 500 };
        }
        if has("year") {
            return Gen::IntRange {
                min: 1990,
                max: 2026,
            };
        }
        if integer {
            return Gen::IntRange { min: 1, max: 1000 };
        }
        let scale = match c.ty {
            PType::Numeric(_, s) => s,
            _ => 2,
        };
        return Gen::DecRange {
            min: 0.0,
            max: 1000.0,
            scale,
        };
    }
    if name.starts_with("is_") || name.starts_with("has_") {
        return Gen::Bool { true_ratio: 0.5 };
    }
    if has("uuid") || has("guid") {
        return Gen::Uuid;
    }
    if has("email") {
        return Gen::Email;
    }
    if has("phone") || has("mobile") || name == "tel" {
        return Gen::Phone;
    }
    if has("first_name") || has("firstname") || has("given") {
        return Gen::FirstName;
    }
    if has("last_name") || has("lastname") || has("surname") || has("family") {
        return Gen::LastName;
    }
    if has("full_name") || name == "name" || has("customer_name") || has("author") {
        return Gen::FullName;
    }
    if has("address") || has("street") || has("line1") || has("line_1") {
        return Gen::Address;
    }
    if has("city") || has("town") {
        return Gen::City;
    }
    if has("country") {
        return Gen::Pick(vec!["TH".into(), "JP".into(), "DE".into(), "US".into()]);
    }
    if has("postcode") || has("zip") {
        return Gen::IntRange {
            min: 10000,
            max: 99999,
        };
    }
    if has("sku") || has("code") {
        return Gen::Lorem { words: 1 };
    }
    if has("description") || has("body") || has("note") || has("comment") || has("text") {
        return Gen::Lorem { words: 10 };
    }
    if has("title") || name.ends_with("name") {
        return Gen::Lorem { words: 3 };
    }
    if has("method") || has("status") || has("kind") || has("type") || has("state") {
        return Gen::Pick(vec!["a".into(), "b".into(), "c".into()]);
    }
    match c.ty {
        PType::Char(n) | PType::Varchar(n) if n > 0 && n < 8 => Gen::Const("x".repeat(n as usize)),
        _ => Gen::Lorem { words: 2 },
    }
}

/// (qualified parent, parent column) of a single-column FK on `c`.
fn fk_of(d: &Design, t: &DTable, c: &DColumn) -> Option<(String, String)> {
    let fk = t
        .fks
        .iter()
        .find(|f| f.columns.len() == 1 && f.columns[0] == c.id)?;
    let parent = d.table(fk.ref_table)?;
    let pc = parent.columns.iter().find(|x| x.id == fk.ref_columns[0])?;
    Some((
        format!("{}.{}", parent.schema, parent.name),
        pc.name.clone(),
    ))
}

/// A plan for the tables `ids` of `d` (all when empty), `rows` each.
pub fn plan_for(d: &Design, ids: &[u32], rows: usize, today: NaiveDate) -> GenPlan {
    let tables = d
        .tables
        .iter()
        .filter(|t| ids.is_empty() || ids.contains(&t.id))
        .map(|t| TablePlan {
            schema: t.schema.clone(),
            name: t.name.clone(),
            rows,
            include: true,
            cols: t
                .columns
                .iter()
                .map(|c| {
                    let how = clamp_to_checks(auto(d, t, c, today), t, c);
                    let fk = fk_of(d, t, c);
                    let key = c.pk || fk.is_some();
                    ColPlan {
                        name: c.name.clone(),
                        ty: type_text(c),
                        null_ratio: if c.nullable && !key && how != Gen::Skip {
                            0.1
                        } else {
                            0.0
                        },
                        nullable: c.nullable,
                        unique: c.unique,
                        fk,
                        how,
                    }
                })
                .collect(),
        })
        .collect();
    let mut p = GenPlan {
        tables,
        seed: 42,
        batch: 100,
    };
    p.tables = fk_order(&p.tables);
    p
}

/// Parents before children (FK picks within the plan); cycles and
/// self-references keep their order.
pub fn fk_order(tables: &[TablePlan]) -> Vec<TablePlan> {
    let names: Vec<String> = tables.iter().map(TablePlan::qualified).collect();
    let deps: Vec<BTreeSet<usize>> = tables
        .iter()
        .enumerate()
        .map(|(i, t)| {
            t.cols
                .iter()
                .filter_map(|c| c.fk.as_ref())
                .filter_map(|(p, _)| names.iter().position(|n| n == p))
                .filter(|&j| j != i)
                .collect()
        })
        .collect();
    let mut done: Vec<bool> = vec![false; tables.len()];
    let mut out = Vec::with_capacity(tables.len());
    while out.len() < tables.len() {
        let next = (0..tables.len())
            .find(|&i| !done[i] && deps[i].iter().all(|&j| done[j]))
            // A cycle: take the first left, in plan order.
            .or_else(|| (0..tables.len()).find(|&i| !done[i]));
        let Some(i) = next else { break };
        done[i] = true;
        out.push(tables[i].clone());
    }
    out
}

// ---- values -----------------------------------------------------------

fn rand_fn(e: Engine) -> &'static str {
    match e {
        Engine::Mysql => "rand()",
        _ => "random()",
    }
}

fn uuid(r: &mut Rng) -> String {
    let a = r.next_u64();
    let b = r.next_u64();
    let hex = format!("{a:016x}{b:016x}");
    // Version 4, variant 10xx.
    format!(
        "{}-{}-4{}-{:x}{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        8 + (b >> 60 & 0x3),
        &hex[17..20],
        &hex[20..32]
    )
}

/// What a column type can hold.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Limits {
    /// Characters of a text type.
    chars: Option<usize>,
    /// Largest absolute number, and digits after the point.
    max: Option<f64>,
    scale: Option<u32>,
}

/// `varchar(8)`, `numeric(5,2)`, `tinyint` … in any spelling the plan
/// shows (`varchar(8)` from an engine, `numeric(5, 2)` from the design).
fn limits(ty: &str) -> Limits {
    let t = ty.to_ascii_lowercase();
    let base = t.split('(').next().unwrap_or("").trim();
    let args: Vec<u32> = t
        .split_once('(')
        .and_then(|(_, a)| a.split_once(')'))
        .map(|(a, _)| a.split(',').filter_map(|n| n.trim().parse().ok()).collect())
        .unwrap_or_default();
    let mut l = Limits::default();
    if base.contains("char") || base == "bpchar" {
        l.chars = match (args.first(), base) {
            (Some(0), _) => None,
            (Some(n), _) => Some(*n as usize),
            (None, "char" | "character" | "bpchar") => Some(1),
            (None, _) => None,
        };
    } else if base == "tinytext" {
        l.chars = Some(63);
    } else if base == "numeric" || base == "decimal" || base == "dec" {
        if let Some(p) = args.first().filter(|p| **p > 0) {
            let s = args.get(1).copied().unwrap_or(0).min(*p);
            l.scale = Some(s);
            l.max = Some(10f64.powi((p - s) as i32) - 10f64.powi(-(s as i32)));
        }
    } else {
        l.max = match base {
            "tinyint" | "int1" => Some(127.0),
            "smallint" | "int2" => Some(32_767.0),
            "mediumint" => Some(8_388_607.0),
            "integer" | "int" | "int4" => Some(2_147_483_647.0),
            _ => None,
        };
    }
    l
}

/// `s` in at most `chars` characters, `tail` (the row number that keeps it
/// unique) always whole.
fn fit(s: &str, tail: &str, chars: Option<usize>) -> String {
    let Some(max) = chars else {
        return format!("{s}{tail}");
    };
    let tail_len = tail.chars().count();
    if s.chars().count() + tail_len <= max {
        return format!("{s}{tail}");
    }
    // Too short for a separator: the bare number.
    let tail = if tail_len >= max { tail.trim() } else { tail };
    let room = max.saturating_sub(tail.chars().count());
    let head: String = s.chars().take(room).collect();
    let out = format!("{}{tail}", head.trim_end());
    out.chars().take(max).collect()
}

/// The SQL expression for row `i` (0-based over the table) of column `c`.
fn value(c: &ColPlan, i: usize, r: &mut Rng, d: &dyn Dialect) -> String {
    if c.nullable && c.null_ratio > 0.0 && r.unit() < c.null_ratio {
        return "null".into();
    }
    let lim = limits(&c.ty);
    let text = |s: String| d.literal(Some(&fit(&s, "", lim.chars)));
    // Unique text columns get the row number so values never repeat, short
    // columns too.
    let uniq = |s: String| {
        let tail = if c.unique {
            format!(" {}", i + 1)
        } else {
            String::new()
        };
        fit(&s, &tail, lim.chars)
    };
    match &c.how {
        Gen::Skip => "default".into(),
        Gen::Sequence { start } => (start + i as i64).to_string(),
        Gen::Uuid => text(uuid(r)),
        Gen::FullName => text(uniq(format!("{} {}", r.pick(FIRST), r.pick(LAST)))),
        Gen::FirstName => text(uniq(r.pick(FIRST).to_owned())),
        Gen::LastName => text(uniq(r.pick(LAST).to_owned())),
        Gen::Email => {
            let f = r.pick(FIRST).to_ascii_lowercase();
            let l = r.pick(LAST).to_ascii_lowercase();
            // The row number keeps unique e-mail columns unique.
            let whole = format!("{f}.{l}{}@example.com", i + 1);
            match lim.chars {
                // Cut in the middle would repeat: the number leads.
                Some(n) if whole.len() > n => text(format!("{}@ex.com", i + 1)),
                _ => text(whole),
            }
        }
        Gen::Phone => text(format!(
            "+66 {} {:03} {:04}",
            r.range(6, 9),
            r.range(0, 999),
            r.range(0, 9999)
        )),
        Gen::Address => text(format!("{} {}", r.range(1, 999), r.pick(STREETS))),
        Gen::City => text(r.pick(CITIES).to_owned()),
        Gen::Lorem { words } => {
            let w: Vec<&str> = (0..(*words).max(1)).map(|_| r.pick(LOREM)).collect();
            text(uniq(w.join(" ")))
        }
        Gen::DateRange { from, to, time } => {
            let days = (*to - *from).num_days().max(0);
            let day = *from + Duration::days(r.range(0, days));
            if *time {
                text(format!(
                    "{day} {:02}:{:02}:{:02}",
                    r.range(0, 23),
                    r.range(0, 59),
                    r.range(0, 59)
                ))
            } else {
                text(day.to_string())
            }
        }
        Gen::Pick(list) => {
            if list.is_empty() {
                "null".into()
            } else {
                let i = (r.next_u64() % list.len() as u64) as usize;
                text(list[i].clone())
            }
        }
        Gen::FkPick { table, column } => {
            let (s, t) = table.split_once('.').unwrap_or(("", table));
            let target = if s.is_empty() || d.engine() == Engine::Sqlite {
                d.quote_name(t)
            } else {
                format!("{}.{}", d.quote_name(s), d.quote_name(t))
            };
            format!(
                "(select {} from {target} order by {} limit 1)",
                d.quote_name(column),
                rand_fn(d.engine())
            )
        }
        Gen::IntRange { min, max } => {
            let top = lim.max.map_or(*max, |m| (*max).min(m as i64));
            let v = r.range((*min).min(top), top).to_string();
            // A number for a text column (postcodes) is written as text.
            if textual(&c.ty) { text(v) } else { v }
        }
        Gen::DecRange { min, max, scale } => {
            let max = lim.max.map_or(*max, |m| max.min(m));
            let min = min.min(max);
            let scale = lim.scale.map_or(*scale, |s| s.min(*scale));
            // Rounding up must not step over the type's last value.
            let step = 10f64.powi(scale as i32);
            let v = min + (max - min) * r.unit();
            let v = if (v * step).round() / step > max {
                (max * step).floor() / step
            } else {
                v
            };
            format!("{v:.*}", scale as usize)
        }
        Gen::Bool { true_ratio } => {
            if r.unit() < *true_ratio {
                "true".into()
            } else {
                "false".into()
            }
        }
        Gen::Const(v) => text(v.clone()),
    }
}

/// A text-like column type (`text`, `varchar(…)`, `char(2)`, `clob` …).
fn textual(ty: &str) -> bool {
    let t = ty.to_ascii_lowercase();
    ["char", "text", "clob", "string"]
        .iter()
        .any(|w| t.contains(w))
}

/// Rows of this table may collide on a key built from picked values.
fn may_conflict(t: &TablePlan) -> bool {
    t.cols.iter().any(|c| {
        matches!(c.how, Gen::FkPick { .. }) && c.unique
            || matches!(c.how, Gen::Pick(_) | Gen::IntRange { .. }) && c.unique
    }) || {
        // Composite keys of picks (junction tables): heuristically, two or
        // more FK picks and no generated key of its own.
        let picks = t
            .cols
            .iter()
            .filter(|c| matches!(c.how, Gen::FkPick { .. }))
            .count();
        picks >= 2 && !t.cols.iter().any(|c| c.how == Gen::Skip)
    }
}

/// One statement of the script, with the table it fills.
#[derive(Debug, Clone, PartialEq)]
pub struct Insert {
    pub table: String,
    pub rows: usize,
    pub sql: String,
}

/// INSERT batches for the included tables, parents first.
pub fn script(p: &GenPlan, d: &dyn Dialect) -> Vec<Insert> {
    let mut r = Rng::new(p.seed);
    let mut out = Vec::new();
    for t in fk_order(&p.tables)
        .iter()
        .filter(|t| t.include && t.rows > 0)
    {
        let cols: Vec<&ColPlan> = t.cols.iter().filter(|c| c.how != Gen::Skip).collect();
        let target = if d.engine() == Engine::Sqlite {
            d.quote_name(&t.name)
        } else {
            format!("{}.{}", d.quote_name(&t.schema), d.quote_name(&t.name))
        };
        let conflict = may_conflict(t);
        let (head, tail) = match (conflict, d.engine()) {
            (false, _) => ("insert into", ""),
            (true, Engine::Postgres | Engine::Duckdb) => ("insert into", " on conflict do nothing"),
            (true, Engine::Mysql) => ("insert ignore into", ""),
            (true, Engine::Sqlite) => ("insert or ignore into", ""),
        };
        // No column to fill: MySQL takes `() values (), ()`.
        let col_list = format!(
            " ({})",
            cols.iter()
                .map(|c| d.quote_name(&c.name))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let mut i = 0;
        while i < t.rows {
            let n = p.batch.max(1).min(t.rows - i);
            if cols.is_empty() && d.engine() != Engine::Mysql {
                // `default values` is one row.
                out.extend((0..n).map(|_| Insert {
                    table: t.qualified(),
                    rows: 1,
                    sql: format!("{head} {target} default values{tail}"),
                }));
                i += n;
                continue;
            }
            let rows: Vec<String> = (i..i + n)
                .map(|k| {
                    format!(
                        "({})",
                        cols.iter()
                            .map(|c| value(c, k, &mut r, d))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })
                .collect();
            let sql = format!(
                "{head} {target}{col_list} values\n  {}{tail}",
                rows.join(",\n  ")
            );
            out.push(Insert {
                table: t.qualified(),
                rows: n,
                sql,
            });
            i += n;
        }
    }
    out
}

/// The whole script as text (header + statements).
pub fn script_text(p: &GenPlan, d: &dyn Dialect) -> String {
    let stmts = script(p, d);
    let total: usize = stmts.iter().map(|s| s.rows).sum();
    let mut s = format!(
        "-- DBreak data generator: {total} rows in {} statements, seed {}\n",
        stmts.len(),
        p.seed
    );
    for st in &stmts {
        s.push_str(&st.sql);
        s.push_str(";\n");
    }
    s
}

// ---- Assistant ----------------------------------------------------------

/// The question for "Ask AI to choose": the columns and the generator
/// names, answered with a fenced `{"generators": {"table.column": name}}`.
pub fn ai_prompt(p: &GenPlan) -> String {
    let mut s = String::from(
        "Choose a test-data generator for each column below. Answer with one fenced JSON block \
         {\"generators\": {\"table.column\": \"generator\"}} using only these generator names: ",
    );
    s.push_str(&NAMES.join(", "));
    s.push_str(". Leave out columns whose current choice is fine. Do not write SQL.\n\n");
    for t in p.tables.iter().filter(|t| t.include) {
        s.push_str(&format!("table {}:\n", t.qualified()));
        for c in &t.cols {
            s.push_str(&format!(
                "- {}.{} {}{}{} (now: {})\n",
                t.name,
                c.name,
                c.ty,
                if c.nullable { "" } else { " not null" },
                c.fk.as_ref()
                    .map(|(p, k)| format!(" references {p}({k})"))
                    .unwrap_or_default(),
                c.how.name()
            ));
        }
    }
    s
}

/// `table.column → generator name` from an Assistant reply (the first
/// fenced or bare JSON object with a `generators` map).
pub fn from_reply(text: &str) -> Option<BTreeMap<String, String>> {
    let start = text.find("{\"generators\"").or_else(|| {
        let i = text.find("\"generators\"")?;
        text[..i].rfind('{')
    })?;
    // The balanced object from `start`.
    let mut depth = 0;
    let mut end = None;
    let mut in_str = false;
    let mut esc = false;
    for (i, ch) in text[start..].char_indices() {
        if in_str {
            match ch {
                '\\' if !esc => esc = true,
                '"' if !esc => in_str = false,
                _ => esc = false,
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(start + i + 1);
                    break;
                }
            }
            _ => {}
        }
    }
    let v: serde_json::Value = serde_json::from_str(&text[start..end?]).ok()?;
    let map = v.get("generators")?.as_object()?;
    let out: BTreeMap<String, String> = map
        .iter()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
        .collect();
    (!out.is_empty()).then_some(out)
}

/// Apply the Assistant's choices; returns how many columns changed. Unknown
/// names and FK picks on non-FK columns are ignored.
pub fn apply_choices(p: &mut GenPlan, map: &BTreeMap<String, String>, today: NaiveDate) -> usize {
    let mut n = 0;
    for t in &mut p.tables {
        for c in &mut t.cols {
            let keys = [
                format!("{}.{}", t.name, c.name),
                format!("{}.{}.{}", t.schema, t.name, c.name),
            ];
            let Some(name) = keys.iter().find_map(|k| map.get(k)) else {
                continue;
            };
            let Some(g) = Gen::from_name(name, c.fk.as_ref(), today) else {
                continue;
            };
            // Keep a list the column already had (an enum's labels).
            let g = match (&g, &c.how) {
                (Gen::Pick(_), Gen::Pick(old)) => Gen::Pick(old.clone()),
                _ => g,
            };
            if g != c.how {
                c.how = g;
                n += 1;
            }
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ColumnInfo, ConstraintInfo, TableInfo};
    use dbreak_core::model::ConstraintKind;

    #[test]
    fn rng_range_over_the_whole_i64_span_does_not_panic() {
        let mut r = Rng(7);
        let mut seen_negative = false;
        for _ in 0..100 {
            seen_negative |= r.range(i64::MIN, i64::MAX) < 0;
            assert!((-3..=3).contains(&r.range(-3, 3)));
            assert!(r.range(i64::MAX - 1, i64::MAX) >= i64::MAX - 1);
        }
        assert!(seen_negative);
    }

    fn col(name: &str, ty: &str, pk: bool, nullable: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: ty.into(),
            nullable,
            is_pk: pk,
            ..Default::default()
        }
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 6).expect("date")
    }

    fn shop() -> Design {
        let customers = TableInfo {
            schema: "shop".into(),
            name: "customers".into(),
            kind: "TABLE".into(),
            columns: vec![
                ColumnInfo {
                    has_default: true,
                    default: Some("nextval('shop.customers_id_seq'::regclass)".into()),
                    ..col("id", "integer", true, false)
                },
                col("email", "text", false, false),
                col("full_name", "text", false, false),
                col("phone", "text", false, true),
                col("created_at", "timestamp with time zone", false, false),
            ],
            constraints: vec![ConstraintInfo {
                name: "customers_pkey".into(),
                kind: ConstraintKind::Primary,
                columns: vec!["id".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let orders = TableInfo {
            schema: "shop".into(),
            name: "orders".into(),
            kind: "TABLE".into(),
            columns: vec![
                ColumnInfo {
                    has_default: true,
                    default: Some("nextval('shop.orders_id_seq'::regclass)".into()),
                    ..col("id", "integer", true, false)
                },
                col("customer_id", "integer", false, false),
                col("status", "text", false, false),
                col("total", "numeric(10,2)", false, false),
                col("paid", "boolean", false, false),
            ],
            constraints: vec![
                ConstraintInfo {
                    name: "orders_pkey".into(),
                    kind: ConstraintKind::Primary,
                    columns: vec!["id".into()],
                    ..Default::default()
                },
                ConstraintInfo {
                    name: "orders_customer_fk".into(),
                    kind: ConstraintKind::Foreign,
                    columns: vec!["customer_id".into()],
                    ref_table: Some(("shop".into(), "customers".into())),
                    ref_columns: vec!["id".into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        // Children first on purpose: the plan must reorder them.
        let mut d = Design::from_schema("t", Engine::Postgres, "shop", &[orders, customers]);
        let o = d.table_named_mut("orders").expect("orders");
        o.checks.push(crate::erd::design::DCheck {
            name: Some("orders_status_known".into()),
            expr: "CHECK ((status = ANY (ARRAY['new'::text, 'paid'::text, 'it''s'::text])))".into(),
        });
        d
    }

    fn pg() -> &'static dyn Dialect {
        &crate::dialect::postgres::PG
    }

    fn gen_of<'a>(p: &'a GenPlan, t: &str, c: &str) -> &'a Gen {
        &p.tables
            .iter()
            .find(|x| x.name == t)
            .and_then(|x| x.cols.iter().find(|y| y.name == c))
            .expect("column")
            .how
    }

    #[test]
    fn auto_picks_by_name_type_fk_and_check() {
        let p = plan_for(&shop(), &[], 10, today());
        assert_eq!(gen_of(&p, "customers", "id"), &Gen::Skip);
        assert_eq!(gen_of(&p, "customers", "email"), &Gen::Email);
        assert_eq!(gen_of(&p, "customers", "full_name"), &Gen::FullName);
        assert_eq!(gen_of(&p, "customers", "phone"), &Gen::Phone);
        assert!(matches!(
            gen_of(&p, "customers", "created_at"),
            Gen::DateRange { time: true, .. }
        ));
        assert_eq!(
            gen_of(&p, "orders", "customer_id"),
            &Gen::FkPick {
                table: "shop.customers".into(),
                column: "id".into()
            }
        );
        assert_eq!(
            gen_of(&p, "orders", "status"),
            &Gen::Pick(vec!["new".into(), "paid".into(), "it's".into()])
        );
        assert!(matches!(
            gen_of(&p, "orders", "total"),
            Gen::DecRange { scale: 2, .. }
        ));
        assert!(
            matches!(gen_of(&p, "orders", "paid"), Gen::Bool { .. }),
            "{:?}",
            gen_of(&p, "orders", "paid")
        );
        // Nullable non-key columns get some NULLs.
        let phone = &p.tables[0].cols.iter().find(|c| c.name == "phone");
        assert!(phone.is_some_and(|c| c.null_ratio > 0.0));
    }

    #[test]
    fn parents_come_first() {
        let p = plan_for(&shop(), &[], 10, today());
        let order: Vec<&str> = p.tables.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(order, ["customers", "orders"]);
    }

    #[test]
    fn script_batches_rows_in_fk_order_and_is_deterministic() {
        let mut p = plan_for(&shop(), &[], 250, today());
        p.batch = 100;
        let s = script(&p, pg());
        assert_eq!(s.len(), 6);
        assert_eq!(s.iter().map(|x| x.rows).sum::<usize>(), 500);
        assert!(
            s[0].sql.starts_with(
                "insert into shop.customers (email, full_name, phone, created_at) values"
            ),
            "{}",
            s[0].sql
        );
        assert!(
            s[3].sql
                .contains("(select id from shop.customers order by random() limit 1)"),
            "{}",
            s[3].sql
        );
        assert!(
            s[3].sql.contains("'it''s'")
                || s[3].sql.contains("'new'")
                || s[3].sql.contains("'paid'")
        );
        assert_eq!(script(&p, pg()), s);
        p.seed = 7;
        assert_ne!(script(&p, pg()), s);
        // Unique e-mails.
        let emails: BTreeSet<&str> = s[..3]
            .iter()
            .flat_map(|x| x.sql.split('\'').filter(|v| v.contains('@')))
            .collect();
        assert_eq!(emails.len(), 250);
        let text = script_text(&p, pg());
        assert!(text.starts_with("-- DBreak data generator: 500 rows in 6 statements"));
    }

    #[test]
    fn engines_differ_in_fk_pick_and_conflicts() {
        let mut p = plan_for(&shop(), &[], 3, today());
        // Make orders look like a junction: two picks and no own key.
        let o = p.tables.iter_mut().find(|t| t.name == "orders").expect("o");
        o.cols[0].how = Gen::FkPick {
            table: "shop.customers".into(),
            column: "id".into(),
        };
        let my = script(&p, &crate::dialect::mysql::MYSQL);
        assert!(my[1].sql.starts_with("insert ignore into"), "{}", my[1].sql);
        assert!(my[1].sql.contains("order by rand() limit 1"));
        let lite = script(&p, &crate::dialect::sqlite::SQLITE);
        assert!(
            lite[1].sql.starts_with("insert or ignore into orders"),
            "{}",
            lite[1].sql
        );
        let pgs = script(&p, pg());
        assert!(pgs[1].sql.ends_with("on conflict do nothing"));
    }

    #[test]
    fn nulls_follow_the_ratio() {
        let mut p = plan_for(&shop(), &[], 1000, today());
        p.batch = 1000;
        let c = p.tables[0]
            .cols
            .iter_mut()
            .find(|c| c.name == "phone")
            .expect("phone");
        c.null_ratio = 0.5;
        let s = script(&p, pg());
        let nulls = s[0].sql.matches(", null,").count();
        assert!((350..650).contains(&nulls), "{nulls}");
    }

    #[test]
    fn open_decimal_bounds_stay_inside_the_check() {
        let mut t = DTable::default();
        t.checks.push(crate::erd::design::DCheck {
            name: None,
            expr: "rate > 0 and rate < 1".into(),
        });
        let c = DColumn {
            name: "rate".into(),
            ..Default::default()
        };
        let g = Gen::DecRange {
            min: 0.0,
            max: 500.0,
            scale: 2,
        };
        assert_eq!(
            clamp_to_checks(g, &t, &c),
            Gen::DecRange {
                min: 0.01,
                max: 0.99,
                scale: 2
            }
        );
        let g = Gen::IntRange { min: -5, max: 9 };
        t.checks[0].expr = "rate > 0 and rate < 5".into();
        assert_eq!(clamp_to_checks(g, &t, &c), Gen::IntRange { min: 1, max: 4 });
    }

    /// A table that fills every column itself still gets all its rows.
    #[test]
    fn a_table_of_defaults_gets_every_row() {
        let mut p = plan_for(&shop(), &[], 3, today());
        p.tables.truncate(1);
        for c in &mut p.tables[0].cols {
            c.how = Gen::Skip;
        }
        for (d, n) in [
            (&crate::dialect::postgres::PG as &dyn Dialect, 3),
            (&crate::dialect::sqlite::SQLITE, 3),
            (&crate::dialect::mysql::MYSQL, 1),
        ] {
            let s = script(&p, d);
            assert_eq!(s.len(), n, "{s:?}");
            assert_eq!(s.iter().map(|x| x.rows).sum::<usize>(), 3);
            if n == 1 {
                assert!(s[0].sql.contains("() values\n  (),\n  (),\n  ()"), "{s:?}");
            }
        }
    }

    #[test]
    fn values_have_the_right_shape() {
        let mut r = Rng::new(1);
        let at = |at: f64| Some(Bound { at, open: false });
        let u = uuid(&mut r);
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        assert!(matches!(&u[19..20], "8" | "9" | "a" | "b"), "{u}");
        for _ in 0..100 {
            let v = r.range(3, 5);
            assert!((3..=5).contains(&v));
        }
        assert_eq!(
            check_values("status in ('a', 'b')", "status"),
            Some(vec!["a".into(), "b".into()])
        );
        assert_eq!(check_values("price >= 0", "price"), None);
        assert_eq!(
            check_range("CHECK (((stars >= 1) AND (stars <= 5)))", "stars"),
            (at(1.0), at(5.0))
        );
        assert_eq!(
            check_range("stars between 1 and 5", "stars"),
            (at(1.0), at(5.0))
        );
        assert_eq!(
            check_range("qty > 0", "qty"),
            (
                Some(Bound {
                    at: 0.0,
                    open: true
                }),
                None
            )
        );
        assert_eq!(
            check_range("(price >= (0)::numeric)", "price"),
            (at(0.0), None)
        );
    }

    #[test]
    fn assistant_reply_is_parsed_and_applied() {
        let mut p = plan_for(&shop(), &[], 5, today());
        let prompt = ai_prompt(&p);
        assert!(
            prompt.contains("- customers.email text not null (now: email)"),
            "{prompt}"
        );
        assert!(prompt.contains("references shop.customers(id)"));
        let reply = "Sure:\n```json\n{\"generators\": {\"customers.phone\": \"constant\", \
                     \"orders.total\": \"int range\", \"orders.status\": \"enum pick\", \
                     \"customers.email\": \"fk pick\", \"orders.paid\": \"nonsense\"}}\n```";
        let map = from_reply(reply).expect("map");
        assert_eq!(map.len(), 5);
        let n = apply_choices(&mut p, &map, today());
        // phone + total change; status keeps its list; fk pick on a non-FK
        // column and an unknown name are ignored.
        assert_eq!(n, 2);
        assert_eq!(gen_of(&p, "customers", "phone"), &Gen::Const(String::new()));
        assert!(matches!(gen_of(&p, "orders", "status"), Gen::Pick(v) if v.len() == 3));
        assert_eq!(gen_of(&p, "customers", "email"), &Gen::Email);
        assert!(from_reply("no json here").is_none());
    }

    /// The whole demo `shop` schema (from its seed SQL) as a script; with
    /// `DBREAK_GEN_OUT=file` the script is written there to run by hand
    /// against the demo database inside BEGIN / ROLLBACK.
    #[test]
    fn shop_seed_generates_a_script_for_every_table() {
        // The X6 seed adds the CHECK on orders.status (its value list).
        let text = format!(
            "{}\n{}",
            include_str!("../../../demo/seed-erd.sql"),
            include_str!("../../../demo/seed-x6.sql")
        );
        let (d, _) =
            crate::erd::sqlimport::design_from_sql("shop", Engine::Postgres, "shop", &text);
        assert!(d.tables.len() >= 10, "{}", d.tables.len());
        let p = plan_for(&d, &[], 20, today());
        let pos = |n: &str| p.tables.iter().position(|t| t.name == n).expect(n);
        assert!(pos("customers") < pos("orders"));
        assert!(pos("orders") < pos("order_items"));
        assert!(pos("products") < pos("cart_items"));
        let s = script_text(&p, pg());
        // Junction / composite-key tables skip conflicting rows.
        assert!(s.contains("insert into shop.product_categories (product_id, category_id) values"));
        assert!(s.contains("'cancelled'") || s.contains("'shipped'") || s.contains("'new'"));
        // postcode is text: its number is quoted.
        let addr = s
            .lines()
            .skip_while(|l| !l.starts_with("insert into shop.addresses"))
            .nth(1)
            .expect("row");
        assert!(
            addr.trim_end_matches([',', ')'])
                .split(", ")
                .nth(3)
                .is_some_and(|v| v.starts_with('\'')),
            "{addr}"
        );
        if let Ok(path) = std::env::var("DBREAK_GEN_OUT") {
            std::fs::write(path, &s).expect("write script");
        }
    }

    /// M14: every value fits its column, unique ones stay unique.
    #[test]
    fn values_fit_the_column() {
        let col = |ty: &str, unique: bool, how: Gen| ColPlan {
            name: "c".into(),
            ty: ty.into(),
            how,
            null_ratio: 0.0,
            nullable: false,
            unique,
            fk: None,
        };
        let d = crate::dialect::dialect(Engine::Postgres);
        let mut r = Rng::new(7);
        for (ty, how, max) in [
            ("varchar(8)", Gen::FullName, 8),
            ("varchar(8)", Gen::Lorem { words: 9 }, 8),
            ("character varying(12)", Gen::Email, 12),
            ("char(3)", Gen::LastName, 3),
        ] {
            let c = col(ty, true, how);
            let all: BTreeSet<String> = (0..200).map(|i| value(&c, i, &mut r, d)).collect();
            assert_eq!(all.len(), 200, "{ty}: repeated");
            assert!(
                all.iter().all(|v| v.chars().count() <= max + 2),
                "{ty}: {all:?}"
            );
        }
        for (ty, how, top) in [
            (
                "numeric(4,2)",
                Gen::DecRange {
                    min: 1.0,
                    max: 500.0,
                    scale: 2,
                },
                99.99,
            ),
            ("tinyint", Gen::IntRange { min: 1, max: 1000 }, 127.0),
            (
                "numeric(3)",
                Gen::DecRange {
                    min: 0.0,
                    max: 5000.0,
                    scale: 2,
                },
                999.0,
            ),
        ] {
            let c = col(ty, false, how);
            for i in 0..2000 {
                let v = value(&c, i, &mut r, d);
                assert!(v.parse::<f64>().unwrap() <= top, "{ty}: {v}");
            }
        }
    }
}
