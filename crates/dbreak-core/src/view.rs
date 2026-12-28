//! Pure logic behind the data table: client-side sort, filter chips (to a
//! SQL WHERE and evaluated on the page), and value kinds. No egui here, so
//! everything is unit-tested.

use crate::CoreResult;
use std::cmp::Ordering;

use crate::dialect::Dialect;

/// How a column's text values compare.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Number,
    /// date / time / timestamp(tz): compared chronologically.
    Time,
    Bool,
    Text,
}

/// Kind of a PostgreSQL type name (as `pg_type.typname`); the drivers map
/// their own type names through their dialect (`Column::kind`).
#[cfg(test)]
pub fn kind_of(type_name: &str) -> Kind {
    use crate::dialect::Dialect;
    Kind::from(crate::dialect::postgres::PG.kind_of(type_name))
}

/// The coarser kind the grid's sort / filter code compares by.
impl From<crate::model::TypeKind> for Kind {
    fn from(t: crate::model::TypeKind) -> Self {
        use crate::model::TypeKind;
        match t {
            TypeKind::Number => Kind::Number,
            TypeKind::Date => Kind::Time,
            TypeKind::Bool => Kind::Bool,
            TypeKind::Text | TypeKind::Json | TypeKind::Bytes => Kind::Text,
        }
    }
}

fn parse_number(v: &str) -> Option<f64> {
    let t = v.trim();
    if let Ok(n) = t.parse::<f64>() {
        return Some(n);
    }
    // money: "$1,234.50" / "-$3.00"
    let cleaned: String = t
        .chars()
        .filter(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        cleaned.parse().ok()
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `HH:MM[:SS[.ffffff]]` → seconds (fraction kept).
fn parse_clock(s: &str) -> Option<f64> {
    let mut parts = s.split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let sec: f64 = match parts.next() {
        Some(x) => x.parse().ok()?,
        None => 0.0,
    };
    Some(h * 3600.0 + m * 60.0 + sec)
}

/// `+07`, `-03:30`, `+0530`, `Z` → offset in seconds.
fn parse_offset(s: &str) -> Option<f64> {
    if s == "Z" {
        return Some(0.0);
    }
    let sign = match s.chars().next()? {
        '+' => 1.0,
        '-' => -1.0,
        _ => return None,
    };
    let digits: String = s[1..].chars().filter(|c| c.is_ascii_digit()).collect();
    let (h, m) = match digits.len() {
        2 => (digits.parse::<f64>().ok()?, 0.0),
        4 => (
            digits[..2].parse::<f64>().ok()?,
            digits[2..].parse::<f64>().ok()?,
        ),
        _ => return None,
    };
    Some(sign * (h * 3600.0 + m * 60.0))
}

/// A PostgreSQL date / time / timestamp in text output (ISO style) as
/// seconds since the epoch (UTC when an offset is given). Time-of-day values
/// become seconds since midnight. `None` for anything else (`infinity`, BC).
pub fn parse_time(v: &str) -> Option<f64> {
    let v = v.trim();
    match v {
        "infinity" => return Some(f64::INFINITY),
        "-infinity" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    if v.ends_with(" BC") {
        return None;
    }
    // Time of day, maybe with an offset: "10:54:50.7103+07".
    // The first two bytes must be ASCII so slicing at byte 1 stays on a char
    // boundary (S5b #25: text such as `é:00` in a time column).
    if v.len() >= 5 && v.as_bytes()[2] == b':' && v.as_bytes()[..2].is_ascii() {
        let split = v[1..].find(['+', '-']).map(|i| i + 1);
        return match split {
            Some(i) => Some(parse_clock(&v[..i])? - parse_offset(&v[i..])?),
            None => parse_clock(v),
        };
    }
    let (date, rest) = match v.split_once([' ', 'T']) {
        Some((d, r)) => (d, Some(r)),
        None => (v, None),
    };
    let mut dp = date.splitn(3, '-');
    let y: i64 = dp.next()?.parse().ok()?;
    let m: i64 = dp.next()?.parse().ok()?;
    let d: i64 = dp.next()?.parse().ok()?;
    let mut secs = days_from_civil(y, m, d) as f64 * 86_400.0;
    if let Some(rest) = rest {
        let split = rest.find(['+', '-', 'Z']);
        let (clock, off) = match split {
            Some(i) => (&rest[..i], Some(&rest[i..])),
            None => (rest, None),
        };
        secs += parse_clock(clock)?;
        if let Some(off) = off {
            secs -= parse_offset(off)?;
        }
    }
    Some(secs)
}

/// Compare two non-NULL values of one kind. Values that do not parse as
/// their kind sort after the ones that do, then as text.
pub fn compare_values(a: &str, b: &str, kind: Kind) -> Ordering {
    let parsed = |f: fn(&str) -> Option<f64>| match (f(a), f(b)) {
        // Review #21: a total order (NaN after every number); `Equal` for
        // NaN broke the sort's total order, which Rust's sort may panic on.
        (Some(x), Some(y)) => Some(x.total_cmp(&y)),
        (Some(_), None) => Some(Ordering::Less),
        (None, Some(_)) => Some(Ordering::Greater),
        (None, None) => None,
    };
    let numeric = match kind {
        Kind::Number => parsed(parse_number),
        Kind::Time => parsed(parse_time),
        Kind::Bool => Some(bool_rank(a).cmp(&bool_rank(b))),
        Kind::Text => None,
    };
    match numeric {
        Some(o) if o != Ordering::Equal => o,
        Some(_) if kind != Kind::Text => Ordering::Equal,
        _ => text_cmp(a, b),
    }
}

fn bool_rank(v: &str) -> u8 {
    match v {
        "f" | "false" => 0,
        "t" | "true" => 1,
        _ => 2,
    }
}

/// Locale-insensitive, case-folded comparison; ties broken by the raw text
/// so the order is total and stable.
fn text_cmp(a: &str, b: &str) -> Ordering {
    let fa = a.chars().flat_map(char::to_lowercase);
    let fb = b.chars().flat_map(char::to_lowercase);
    fa.cmp(fb).then_with(|| a.cmp(b))
}

/// One sort key: column index and direction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SortKey {
    pub col: usize,
    pub asc: bool,
}

/// Compare two rows by the keys; NULLs always sort last (either direction).
pub fn compare_rows(
    a: &[Option<String>],
    b: &[Option<String>],
    keys: &[SortKey],
    kinds: &[Kind],
) -> Ordering {
    for k in keys {
        let va = a.get(k.col).and_then(|v| v.as_deref());
        let vb = b.get(k.col).and_then(|v| v.as_deref());
        let o = match (va, vb) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(x), Some(y)) => {
                let kind = kinds.get(k.col).copied().unwrap_or(Kind::Text);
                let o = compare_values(x, y, kind);
                if k.asc { o } else { o.reverse() }
            }
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}

/// X9 (2): one sort key of one cell, extracted once per sort (typed lanes
/// give their number without parsing). Orders exactly like
/// [`compare_values`] / [`compare_rows`].
enum SortVal<'a> {
    Null,
    Num(f64),
    Raw(std::borrow::Cow<'a, str>),
}

fn sort_val<'a>(v: crate::rows::Value<'a>, kind: Kind) -> SortVal<'a> {
    use crate::rows::Value;
    fn text(v: Value<'_>) -> std::borrow::Cow<'_, str> {
        v.text().unwrap_or_default()
    }
    match (v, kind) {
        (Value::Null, _) => SortVal::Null,
        (Value::Int(_) | Value::Float(_), Kind::Number) => {
            SortVal::Num(v.number().unwrap_or_default())
        }
        (
            Value::Time {
                micros,
                suffix,
                date_only,
            },
            Kind::Time,
        ) => {
            let off = if date_only || suffix.is_empty() {
                Some(0.0)
            } else {
                parse_offset(suffix)
            };
            match off {
                Some(o) => SortVal::Num(micros as f64 / 1e6 - o),
                None => SortVal::Raw(text(v)),
            }
        }
        (_, Kind::Number) => {
            let t = text(v);
            match parse_number(&t) {
                Some(n) => SortVal::Num(n),
                None => SortVal::Raw(t),
            }
        }
        (_, Kind::Time) => {
            let t = text(v);
            match parse_time(&t) {
                Some(n) => SortVal::Num(n),
                None => SortVal::Raw(t),
            }
        }
        (_, Kind::Bool) => SortVal::Num(f64::from(bool_rank(&text(v)))),
        (_, Kind::Text) => SortVal::Raw(text(v)),
    }
}

fn cmp_sort_vals(a: &SortVal<'_>, b: &SortVal<'_>, asc: bool) -> Ordering {
    let o = match (a, b) {
        (SortVal::Null, SortVal::Null) => return Ordering::Equal,
        (SortVal::Null, _) => return Ordering::Greater,
        (_, SortVal::Null) => return Ordering::Less,
        (SortVal::Num(x), SortVal::Num(y)) => x.total_cmp(y),
        (SortVal::Num(_), SortVal::Raw(_)) => Ordering::Less,
        (SortVal::Raw(_), SortVal::Num(_)) => Ordering::Greater,
        (SortVal::Raw(x), SortVal::Raw(y)) => text_cmp(x, y),
    };
    if asc { o } else { o.reverse() }
}

/// Row indices of `rows` in sorted order (stable: equal rows keep their
/// page order). Keys are extracted once (not parsed per comparison).
pub fn sorted_indices(rows: &crate::rows::Rows, keys: &[SortKey], kinds: &[Kind]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..rows.len()).collect();
    if keys.is_empty() {
        return idx;
    }
    let cols: Vec<Vec<SortVal<'_>>> = keys
        .iter()
        .map(|k| {
            let kind = kinds.get(k.col).copied().unwrap_or(Kind::Text);
            rows.column(k.col).map(|v| sort_val(v, kind)).collect()
        })
        .collect();
    idx.sort_by(|&x, &y| {
        for (k, col) in keys.iter().zip(&cols) {
            let o = cmp_sort_vals(&col[x], &col[y], k.asc);
            if o != Ordering::Equal {
                return o;
            }
        }
        Ordering::Equal
    });
    idx
}

/// Header click on column `col`. Plain click: asc → desc → off, and it
/// replaces the other keys. Shift+click: add / flip / remove this key only.
pub fn click_sort(keys: &mut Vec<SortKey>, col: usize, add: bool) {
    let pos = keys.iter().position(|k| k.col == col);
    if add {
        match pos {
            Some(i) if keys[i].asc => keys[i].asc = false,
            Some(i) => {
                keys.remove(i);
            }
            None => keys.push(SortKey { col, asc: true }),
        }
    } else {
        let next = match pos.map(|i| keys[i].asc) {
            Some(true) if keys.len() == 1 => Some(false),
            Some(false) if keys.len() == 1 => None,
            _ => Some(true),
        };
        keys.clear();
        if let Some(asc) = next {
            keys.push(SortKey { col, asc });
        }
    }
}

// ------------------------------------------------------------------ chips

/// Operator of a filter chip.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    Contains,
    NotContains,
    StartsWith,
    In,
    IsNull,
    NotNull,
    /// X1 filter row `~re` (not offered in the operator list).
    Regex,
}

impl Op {
    pub const ALL: [Op; 12] = [
        Op::Eq,
        Op::Ne,
        Op::Gt,
        Op::Ge,
        Op::Lt,
        Op::Le,
        Op::Contains,
        Op::NotContains,
        Op::StartsWith,
        Op::In,
        Op::IsNull,
        Op::NotNull,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Op::Eq => "=",
            Op::Ne => "≠",
            Op::Gt => ">",
            Op::Ge => "≥",
            Op::Lt => "<",
            Op::Le => "≤",
            Op::Contains => "contains",
            Op::NotContains => "not contains",
            Op::StartsWith => "starts with",
            Op::In => "in",
            Op::IsNull => "is null",
            Op::NotNull => "is not null",
            Op::Regex => "~",
        }
    }

    /// Operators that take no value.
    pub fn unary(self) -> bool {
        matches!(self, Op::IsNull | Op::NotNull)
    }
}

/// `column · operator · value`, compiled to SQL for tables opened from the
/// explorer or evaluated on the loaded page for console results.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Chip {
    pub col: String,
    pub op: Op,
    pub value: String,
}

/// Escape `%`, `_` and `\` for a LIKE pattern (default escape character).
fn like_escape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for ch in v.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn in_list(v: &str) -> Vec<&str> {
    v.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

impl Chip {
    /// The chip as one PostgreSQL predicate.
    #[cfg(test)]
    pub fn sql(&self) -> String {
        self.sql_in(&crate::dialect::postgres::PG)
    }

    /// The chip as one SQL predicate of dialect `d` (values are always quoted
    /// literals; the engine coerces them to the column type).
    pub fn sql_in(&self, d: &dyn Dialect) -> String {
        let c = d.quote_ident(&self.col);
        let v = Some(self.value.as_str());
        let literal = |v: Option<&str>| d.literal(v);
        match self.op {
            Op::Eq => format!("{c} = {}", literal(v)),
            Op::Ne => d.distinct_from(&c, &literal(v)),
            Op::Gt => format!("{c} > {}", literal(v)),
            Op::Ge => format!("{c} >= {}", literal(v)),
            Op::Lt => format!("{c} < {}", literal(v)),
            Op::Le => format!("{c} <= {}", literal(v)),
            Op::Contains => d.text_like(
                &c,
                &literal(Some(&format!("%{}%", like_escape(&self.value)))),
                false,
            ),
            Op::NotContains => d.text_like(
                &c,
                &literal(Some(&format!("%{}%", like_escape(&self.value)))),
                true,
            ),
            Op::StartsWith => d.text_like(
                &c,
                &literal(Some(&format!("{}%", like_escape(&self.value)))),
                false,
            ),
            Op::In => {
                let items: Vec<String> = in_list(&self.value)
                    .into_iter()
                    .map(|s| literal(Some(s)))
                    .collect();
                if items.is_empty() {
                    "false".into()
                } else {
                    format!("{c} in ({})", items.join(", "))
                }
            }
            Op::IsNull => format!("{c} is null"),
            Op::NotNull => format!("{c} is not null"),
            Op::Regex => d
                .regex_match(&c, &literal(v))
                .unwrap_or_else(|| "false".into()),
        }
    }

    /// Short text for the chip itself.
    pub fn label(&self) -> String {
        if self.op.unary() {
            format!("{} {}", self.col, self.op.label())
        } else {
            format!("{} {} {}", self.col, self.op.label(), self.value)
        }
    }

    /// Client-side evaluation on one cell (SQL semantics: NULL matches only
    /// `is null`, and `≠`, which is `is distinct from`).
    pub fn matches(&self, cell: Option<&str>, kind: Kind) -> bool {
        let Some(v) = cell else {
            return matches!(self.op, Op::IsNull | Op::Ne);
        };
        let fold = |s: &str| s.to_lowercase();
        let cmp = || compare_values(v, &self.value, kind);
        let eq = |x: &str| match kind {
            Kind::Text => x == v,
            _ => compare_values(v, x, kind) == Ordering::Equal,
        };
        match self.op {
            Op::Eq => eq(&self.value),
            Op::Ne => !eq(&self.value),
            Op::Gt => cmp() == Ordering::Greater,
            Op::Ge => cmp() != Ordering::Less,
            Op::Lt => cmp() == Ordering::Less,
            Op::Le => cmp() != Ordering::Greater,
            Op::Contains => fold(v).contains(&fold(&self.value)),
            Op::NotContains => !fold(v).contains(&fold(&self.value)),
            Op::StartsWith => fold(v).starts_with(&fold(&self.value)),
            Op::In => in_list(&self.value).into_iter().any(eq),
            Op::IsNull => false,
            Op::NotNull => true,
            Op::Regex => regex_matches(&self.value, v),
        }
    }
}

/// `re` on one cell. The last few compiled patterns are kept: a filter pass
/// asks for the same one on every row.
fn regex_matches(re: &str, v: &str) -> bool {
    const KEEP: usize = 8;
    type Compiled = Vec<(String, Option<regex::Regex>)>;
    thread_local! {
        static SEEN: std::cell::RefCell<Compiled> = const { std::cell::RefCell::new(Vec::new()) };
    }
    SEEN.with_borrow_mut(|seen| {
        let at = seen.iter().position(|(s, _)| s == re).unwrap_or_else(|| {
            if seen.len() == KEEP {
                seen.remove(0);
            }
            seen.push((re.to_owned(), regex::Regex::new(re).ok()));
            seen.len() - 1
        });
        seen[at].1.as_ref().is_some_and(|r| r.is_match(v))
    })
}

/// X1 filter-row mini-language: what one cell under a column header means,
/// as chips for column `col`.
///
/// `abc` contains · `"abc"` equals · `=5` `!=5` `>10` `>=` `<` `<=` ·
/// `1..9` between (either side may be empty) · `a,b,c` in · `null` /
/// `!null` · `!x` not contains · `^x` starts with · `~re` regex (only when
/// the engine has one: `regex_ok`).
pub fn parse_cell(col: &str, text: &str, regex_ok: bool) -> CoreResult<Vec<Chip>> {
    let t = text.trim();
    let chip = |op: Op, v: &str| Chip {
        col: col.to_owned(),
        op,
        value: v.trim().to_owned(),
    };
    let need = |op: Op, v: &str| {
        if v.trim().is_empty() {
            Err("a value is missing".into())
        } else {
            Ok(vec![chip(op, v)])
        }
    };
    if t.is_empty() {
        return Ok(Vec::new());
    }
    match t.to_ascii_lowercase().as_str() {
        "null" => return Ok(vec![chip(Op::IsNull, "")]),
        "!null" | "not null" => return Ok(vec![chip(Op::NotNull, "")]),
        _ => {}
    }
    for (prefix, op) in [
        (">=", Op::Ge),
        ("<=", Op::Le),
        ("!=", Op::Ne),
        ("<>", Op::Ne),
        (">", Op::Gt),
        ("<", Op::Lt),
        ("=", Op::Eq),
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            return need(op, rest);
        }
    }
    if let Some(re) = t.strip_prefix('~') {
        if !regex_ok {
            return Err("this engine has no regex match".into());
        }
        regex::Regex::new(re).map_err(|e| {
            e.to_string()
                .lines()
                .last()
                .unwrap_or("bad regex")
                .to_owned()
        })?;
        return need(Op::Regex, re);
    }
    if let Some(rest) = t.strip_prefix('!') {
        return need(Op::NotContains, rest);
    }
    if let Some(rest) = t.strip_prefix('^') {
        return need(Op::StartsWith, rest);
    }
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        return Ok(vec![chip(Op::Eq, &t[1..t.len() - 1])]);
    }
    if let Some((a, b)) = t.split_once("..") {
        let mut out = Vec::new();
        if !a.trim().is_empty() {
            out.push(chip(Op::Ge, a));
        }
        if !b.trim().is_empty() {
            out.push(chip(Op::Le, b));
        }
        if out.is_empty() {
            return Err("a range needs a start or an end".into());
        }
        return Ok(out);
    }
    if t.contains(',') {
        let items = in_list(t);
        if items.is_empty() {
            return Err("the list is empty".into());
        }
        return Ok(vec![chip(Op::In, &items.join(","))]);
    }
    Ok(vec![chip(Op::Contains, t)])
}

/// The free-text WHERE and the chips (PostgreSQL), joined with AND.
#[cfg(test)]
pub fn where_clause(free: &str, chips: &[Chip]) -> String {
    where_clause_in(&crate::dialect::postgres::PG, free, chips)
}

/// The free-text WHERE and the chips in dialect `d`, joined with AND; empty
/// when neither is set.
pub fn where_clause_in(d: &dyn Dialect, free: &str, chips: &[Chip]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let free = free.trim();
    if !free.is_empty() {
        parts.push(if chips.is_empty() {
            free.to_owned()
        } else {
            format!("({free})")
        });
    }
    parts.extend(chips.iter().map(|c| c.sql_in(d)));
    parts.join(" and ")
}

/// WHERE parts joined with AND, each in parentheses when there is more than
/// one (review #10: a free-text filter `a or b` joined bare with the keyset
/// predicate became `a or (b and key > …)`).
pub fn and_all(parts: &[String]) -> String {
    match parts {
        [one] => one.clone(),
        _ => parts
            .iter()
            .map(|p| format!("({p})"))
            .collect::<Vec<_>>()
            .join(" and "),
    }
}

/// Whether a row passes every chip (client-side filter).
pub fn row_passes(
    row: crate::rows::RowRef<'_>,
    chips: &[Chip],
    col_index: impl Fn(&str) -> Option<usize>,
    kinds: &[Kind],
) -> bool {
    chips.iter().all(|chip| match col_index(&chip.col) {
        Some(i) => chip.matches(
            row.get(i).as_deref(),
            kinds.get(i).copied().unwrap_or(Kind::Text),
        ),
        None => true,
    })
}

/// X1: spreadsheet text from the clipboard as rows of cells: tab-separated,
/// one row per line, Excel-style quotes (`"a\tb"`, `""` inside quotes). An
/// empty cell is NULL and `""` empty text, as in DBreak's own copy. A trailing newline does not
/// make an extra row.
pub fn parse_clip(s: &str) -> Vec<Vec<Option<String>>> {
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut row: Vec<Option<String>> = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    // The cell had quotes: empty text, not NULL.
    let mut had_quotes = false;
    let mut chars = s.chars().peekable();
    let finish = |cell: &mut String, had_quotes: &mut bool| {
        let text = std::mem::take(had_quotes) || !cell.is_empty();
        text.then(|| std::mem::take(cell))
    };
    while let Some(ch) = chars.next() {
        if quoted {
            match ch {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    cell.push('"');
                }
                '"' => quoted = false,
                _ => cell.push(ch),
            }
            continue;
        }
        match ch {
            '"' if cell.is_empty() && !had_quotes => {
                quoted = true;
                had_quotes = true;
            }
            '\t' => row.push(finish(&mut cell, &mut had_quotes)),
            '\r' => {}
            '\n' => {
                row.push(finish(&mut cell, &mut had_quotes));
                rows.push(std::mem::take(&mut row));
            }
            _ => cell.push(ch),
        }
    }
    if !cell.is_empty() || had_quotes || !row.is_empty() {
        row.push(finish(&mut cell, &mut had_quotes));
        rows.push(row);
    }
    rows
}

/// X1: whether the first clipboard row names columns: every non-empty cell
/// matches one of `names` (case-insensitive) and at least one does.
pub fn clip_has_header(first: &[Option<String>], names: &[&str]) -> bool {
    let mut any = false;
    for v in first.iter().flatten() {
        let v = v.trim();
        if !names.iter().any(|n| n.eq_ignore_ascii_case(v)) {
            return false;
        }
        any = true;
    }
    any
}

/// X1: aggregates of the selected cells for the status bar. `count` is the
/// non-NULL cells; the numeric ones exist when at least one cell of a
/// number column parses.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SelStats {
    pub cells: usize,
    pub count: usize,
    pub sum: Option<f64>,
    pub avg: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub median: Option<f64>,
    /// Every number was an integer (shown without decimals).
    pub ints: bool,
}

impl SelStats {
    /// Stats of `(value, is_number_column)` cells.
    pub fn of<S: AsRef<str>>(cells: impl Iterator<Item = (Option<S>, bool)>) -> Self {
        let mut st = SelStats {
            ints: true,
            ..Default::default()
        };
        let mut nums: Vec<f64> = Vec::new();
        for (v, number) in cells {
            st.cells += 1;
            let Some(v) = v else { continue };
            st.count += 1;
            if number
                && let Ok(x) = v.as_ref().trim().parse::<f64>()
                && x.is_finite()
            {
                st.ints &= x.fract() == 0.0;
                nums.push(x);
            }
        }
        if !nums.is_empty() {
            let n = nums.len() as f64;
            let sum: f64 = nums.iter().sum();
            nums.sort_by(f64::total_cmp);
            let mid = nums.len() / 2;
            let median = if nums.len().is_multiple_of(2) {
                f64::midpoint(nums[mid - 1], nums[mid])
            } else {
                nums[mid]
            };
            st.sum = Some(sum);
            st.avg = Some(sum / n);
            st.min = nums.first().copied();
            st.max = nums.last().copied();
            st.median = Some(median);
        }
        st
    }

    /// Label / value pairs in status-bar order.
    pub fn parts(&self) -> Vec<(&'static str, String)> {
        let mut v = vec![("COUNT", self.count.to_string())];
        let fmt = |x: f64, exact: bool| fmt_num(x, exact && self.ints);
        for (label, x, exact) in [
            ("SUM", self.sum, true),
            ("AVG", self.avg, false),
            ("MIN", self.min, true),
            ("MAX", self.max, true),
            ("MEDIAN", self.median, false),
        ] {
            if let Some(x) = x {
                v.push((label, fmt(x, exact)));
            }
        }
        v
    }
}

/// A number for the status bar: integers bare, otherwise up to 4 decimals
/// with trailing zeros dropped.
fn fmt_num(x: f64, int: bool) -> String {
    if int || x.fract() == 0.0 && x.abs() < 1e15 {
        return format!("{x:.0}");
    }
    let s = format!("{x:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_regex_chip_filters_and_a_bad_pattern_matches_nothing() {
        for i in 0..20 {
            let c = Chip {
                col: "a".into(),
                op: Op::Regex,
                value: format!("^x{i}$"),
            };
            assert!(c.matches(Some(&format!("x{i}")), Kind::Text));
            assert!(!c.matches(Some("y"), Kind::Text));
        }
        let bad = Chip {
            col: "a".into(),
            op: Op::Regex,
            value: "(".into(),
        };
        assert!(!bad.matches(Some("("), Kind::Text));
    }

    #[test]
    fn parse_time_rejects_a_multibyte_lead_without_panicking() {
        assert_eq!(parse_time("é:00"), None);
        assert_eq!(parse_time("éé:00:00"), None);
        assert!(parse_time("10:54:50").is_some());
    }

    #[test]
    fn clipboard_grid_parses_tabs_lines_and_quotes() {
        let s = |v: &str| Some(v.to_owned());
        assert_eq!(
            parse_clip("a\tb\n1\t\n"),
            vec![vec![s("a"), s("b")], vec![s("1"), None]]
        );
        assert_eq!(
            parse_clip("\"x\ty\"\t\"say \"\"hi\"\"\"\r\n\"two\nlines\""),
            vec![vec![s("x\ty"), s("say \"hi\"")], vec![s("two\nlines")]]
        );
        // A quoted empty cell is empty text, a bare one NULL.
        assert_eq!(
            parse_clip("\"\"\t\n\t\"\""),
            vec![vec![s(""), None], vec![None, s("")]]
        );
        assert!(parse_clip("").is_empty());
        assert_eq!(parse_clip("solo"), vec![vec![s("solo")]]);
    }

    #[test]
    fn clipboard_header_is_detected_by_column_names() {
        let row = |v: &[&str]| v.iter().map(|x| Some((*x).to_owned())).collect::<Vec<_>>();
        let names = ["id", "Name", "price"];
        assert!(clip_has_header(&row(&["name", "PRICE"]), &names));
        assert!(!clip_has_header(&row(&["name", "Coffee"]), &names));
        assert!(!clip_has_header(&[None], &names));
    }

    #[test]
    fn selection_stats_cover_numbers_and_text() {
        let cells = [
            (Some("1"), true),
            (Some("4"), true),
            (Some("2.5"), true),
            (None, true),
            (Some("abc"), false),
        ];
        let st = SelStats::of(cells.into_iter());
        assert_eq!((st.cells, st.count), (5, 4));
        assert_eq!(st.sum, Some(7.5));
        assert_eq!(st.avg, Some(2.5));
        assert_eq!(
            (st.min, st.max, st.median),
            (Some(1.0), Some(4.0), Some(2.5))
        );
        let parts = st.parts();
        assert_eq!(parts[0], ("COUNT", "4".to_owned()));
        assert_eq!(parts[1], ("SUM", "7.5".to_owned()));
        let ints = SelStats::of([(Some("2"), true), (Some("3"), true)].into_iter());
        assert_eq!(ints.median, Some(2.5));
        assert_eq!(
            ints.parts()
                .iter()
                .map(|p| p.1.as_str())
                .collect::<Vec<_>>(),
            ["2", "5", "2.5", "2", "3", "2.5"]
        );
        let text = SelStats::of([(Some("a"), false), (Some("b"), false)].into_iter());
        assert_eq!(text.parts().len(), 1);
    }

    fn ops(text: &str) -> Vec<(Op, String)> {
        parse_cell("c", text, true)
            .expect("parses")
            .into_iter()
            .map(|c| (c.op, c.value))
            .collect()
    }

    #[test]
    fn filter_row_mini_language() {
        let v = |s: &str| s.to_owned();
        assert_eq!(ops("abc"), [(Op::Contains, v("abc"))]);
        assert_eq!(ops("\"abc\""), [(Op::Eq, v("abc"))]);
        assert_eq!(ops("=5"), [(Op::Eq, v("5"))]);
        assert_eq!(ops("!= 5"), [(Op::Ne, v("5"))]);
        assert_eq!(ops(">10"), [(Op::Gt, v("10"))]);
        assert_eq!(ops(">=10"), [(Op::Ge, v("10"))]);
        assert_eq!(ops("<=2026-01-31"), [(Op::Le, v("2026-01-31"))]);
        assert_eq!(ops("1..9"), [(Op::Ge, v("1")), (Op::Le, v("9"))]);
        assert_eq!(ops("..9"), [(Op::Le, v("9"))]);
        assert_eq!(ops("a, b ,c"), [(Op::In, v("a,b,c"))]);
        assert_eq!(ops("NULL"), [(Op::IsNull, v(""))]);
        assert_eq!(ops("!null"), [(Op::NotNull, v(""))]);
        assert_eq!(ops("!x"), [(Op::NotContains, v("x"))]);
        assert_eq!(ops("^x"), [(Op::StartsWith, v("x"))]);
        assert_eq!(ops("~^a.+z$"), [(Op::Regex, v("^a.+z$"))]);
        assert!(ops("  ").is_empty());
    }

    #[test]
    fn filter_row_errors() {
        assert!(parse_cell("c", ">", true).is_err());
        assert!(parse_cell("c", "..", true).is_err());
        assert!(parse_cell("c", "~(", true).is_err());
        assert!(parse_cell("c", "~a", false).is_err());
    }

    #[test]
    fn regex_chip_sql_and_match() {
        let c = Chip {
            col: "name".into(),
            op: Op::Regex,
            value: "^Pa".into(),
        };
        assert_eq!(c.sql(), "name::text ~ '^Pa'");
        assert!(c.matches(Some("Pad thai"), Kind::Text));
        assert!(!c.matches(Some("pad"), Kind::Text));
        assert!(!c.matches(None, Kind::Text));
    }

    fn s(v: &str) -> Option<String> {
        Some(v.to_owned())
    }

    #[test]
    fn numbers_sort_numerically_not_as_text() {
        assert_eq!(compare_values("9", "10", Kind::Number), Ordering::Less);
        assert_eq!(compare_values("-2.5", "1e1", Kind::Number), Ordering::Less);
        assert_eq!(
            compare_values("$1,200.00", "$90.00", Kind::Number),
            Ordering::Greater
        );
        assert_eq!(compare_values("10", "10.0", Kind::Number), Ordering::Equal);
    }

    #[test]
    fn timestamps_sort_chronologically_across_offsets() {
        // 10:00+07 is 03:00 UTC, before 05:00+00.
        assert_eq!(
            compare_values(
                "2026-12-04 10:00:00+07",
                "2026-12-04 05:00:00+00",
                Kind::Time
            ),
            Ordering::Less
        );
        assert_eq!(
            compare_values("2026-02-01", "2026-10-01", Kind::Time),
            Ordering::Less
        );
        assert_eq!(
            compare_values("09:30:00", "10:00:00", Kind::Time),
            Ordering::Less
        );
        assert_eq!(
            compare_values(
                "2026-12-04 10:54:50.7103+00",
                "2026-12-04 10:54:50.71+00",
                Kind::Time
            ),
            Ordering::Greater
        );
        assert_eq!(
            compare_values("infinity", "2999-01-01", Kind::Time),
            Ordering::Greater
        );
        assert_eq!(parse_time("1970-01-02"), Some(86_400.0));
        assert_eq!(parse_time("1970-01-01 01:00:00+01:00"), Some(0.0));
    }

    #[test]
    fn text_sort_is_case_folded_and_thai_safe() {
        assert_eq!(
            compare_values("apple", "Banana", Kind::Text),
            Ordering::Less
        );
        assert_eq!(compare_values("B", "a", Kind::Text), Ordering::Greater);
        assert_eq!(
            compare_values("เมนู 2", "เมนู 10", Kind::Text),
            Ordering::Greater
        );
    }

    #[test]
    fn nulls_sort_last_in_both_directions() {
        let rows: crate::rows::Rows =
            vec![vec![s("2")], vec![None], vec![s("10")], vec![s("1")]].into();
        let kinds = [Kind::Number];
        let asc = sorted_indices(&rows, &[SortKey { col: 0, asc: true }], &kinds);
        assert_eq!(asc, vec![3, 0, 2, 1]);
        let desc = sorted_indices(&rows, &[SortKey { col: 0, asc: false }], &kinds);
        assert_eq!(desc, vec![2, 0, 3, 1]);
    }

    #[test]
    fn secondary_key_breaks_ties_and_sort_is_stable() {
        let rows: crate::rows::Rows = vec![
            vec![s("a"), s("2")],
            vec![s("b"), s("1")],
            vec![s("a"), s("1")],
            vec![s("b"), s("1")],
        ]
        .into();
        let kinds = [Kind::Text, Kind::Number];
        let keys = [SortKey { col: 0, asc: true }, SortKey { col: 1, asc: true }];
        assert_eq!(sorted_indices(&rows, &keys, &kinds), vec![2, 0, 1, 3]);
    }

    #[test]
    fn header_clicks_cycle_and_shift_adds_keys() {
        let mut k = Vec::new();
        click_sort(&mut k, 2, false);
        assert_eq!(k, vec![SortKey { col: 2, asc: true }]);
        click_sort(&mut k, 2, false);
        assert_eq!(k, vec![SortKey { col: 2, asc: false }]);
        click_sort(&mut k, 2, false);
        assert!(k.is_empty());
        click_sort(&mut k, 2, false);
        click_sort(&mut k, 0, true);
        assert_eq!(k.len(), 2);
        click_sort(&mut k, 0, true);
        assert_eq!(k[1], SortKey { col: 0, asc: false });
        click_sort(&mut k, 0, true);
        assert_eq!(k, vec![SortKey { col: 2, asc: true }]);
        // A plain click on another column replaces every key.
        click_sort(&mut k, 0, true);
        click_sort(&mut k, 1, false);
        assert_eq!(k, vec![SortKey { col: 1, asc: true }]);
    }

    fn chip(col: &str, op: Op, value: &str) -> Chip {
        Chip {
            col: col.into(),
            op,
            value: value.into(),
        }
    }

    #[test]
    fn chips_compile_to_a_where_clause() {
        let chips = vec![
            chip("price", Op::Gt, "50"),
            chip("calories", Op::IsNull, ""),
            chip("name", Op::Contains, "50%_off's"),
            chip("Id", Op::In, "1, 2,,3"),
        ];
        assert_eq!(
            where_clause("tags ? 'spicy'", &chips),
            "(tags ? 'spicy') and price > '50' and calories is null and \
             name::text ilike E'%50\\\\%\\\\_off''s%' and \"Id\" in ('1', '2', '3')"
        );
        assert_eq!(where_clause("  ", &[]), "");
        assert_eq!(where_clause("a = 1", &[]), "a = 1");
        assert_eq!(chip("x", Op::Ne, "a").sql(), "x is distinct from 'a'");
        assert_eq!(chip("x", Op::In, " ").sql(), "false");
    }

    #[test]
    fn chips_match_cells_like_sql_would() {
        let gt = chip("price", Op::Gt, "50");
        assert!(gt.matches(Some("120.00"), Kind::Number));
        assert!(!gt.matches(Some("9.5"), Kind::Number));
        assert!(!gt.matches(None, Kind::Number));
        assert!(chip("c", Op::IsNull, "").matches(None, Kind::Number));
        assert!(chip("c", Op::Ne, "1").matches(None, Kind::Number));
        assert!(chip("n", Op::Contains, "MENU").matches(Some("my menu"), Kind::Text));
        assert!(chip("n", Op::StartsWith, "เมนู 1").matches(Some("เมนู 12"), Kind::Text));
        assert!(chip("id", Op::In, "3, 10").matches(Some("10"), Kind::Number));
        assert!(chip("p", Op::Eq, "10").matches(Some("10.00"), Kind::Number));
        assert!(!chip("n", Op::Eq, "a").matches(Some("A"), Kind::Text));
        let rows: crate::rows::Rows = vec![vec![s("1"), None], vec![s("2"), s("x")]].into();
        let idx = |c: &str| ["id", "note"].iter().position(|n| *n == c);
        let kinds = [Kind::Number, Kind::Text];
        let chips = [chip("note", Op::NotNull, ""), chip("id", Op::Ge, "2")];
        assert!(!row_passes(rows.row(0), &chips, idx, &kinds));
        assert!(row_passes(rows.row(1), &chips, idx, &kinds));
    }

    #[test]
    fn kinds_follow_type_names() {
        assert_eq!(kind_of("numeric"), Kind::Number);
        assert_eq!(kind_of("timestamptz"), Kind::Time);
        assert_eq!(kind_of("bool"), Kind::Bool);
        assert_eq!(kind_of("jsonb"), Kind::Text);
    }

    #[test]
    fn and_all_keeps_an_or_filter_together() {
        assert_eq!(and_all(&["a = 1".into()]), "a = 1");
        assert_eq!(
            and_all(&["status = 'a' or status = 'b'".into(), "(id > 500)".into()]),
            "(status = 'a' or status = 'b') and ((id > 500))"
        );
    }

    #[test]
    fn nan_sorts_as_a_total_order() {
        let mut v: Vec<String> = ["3", "NaN", "1", "NaN", "2", "-0", "0"]
            .iter()
            .map(|x| (*x).to_owned())
            .collect();
        for _ in 0..3 {
            v.sort_by(|a, b| compare_values(a, b, Kind::Number));
        }
        assert_eq!(v, ["-0", "0", "1", "2", "3", "NaN", "NaN"]);
    }
}
