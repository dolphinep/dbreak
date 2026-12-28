//! X9 (2): the packed row store behind [`crate::model::Page`].
//!
//! Before X9 a result was `Vec<Vec<Option<String>>>`: one heap allocation per
//! cell plus one per row (~100 B of overhead per row before the text itself).
//! [`Rows`] keeps rows in chunks of up to [`CHUNK_ROWS`]; inside a chunk every
//! column is one *lane*:
//!
//! * text: one byte buffer + a `u32` end offset per cell,
//! * integers (`i64`), floats (`f64`), booleans (one byte) and dates /
//!   timestamps (`i64` microseconds of the wall clock, one zone suffix per
//!   lane), chosen from the column's [`TypeKind`],
//!
//! plus a null bitmap. Text cells are handed out borrowed (`&str`); typed
//! cells are formatted only when someone asks for their text (the grid asks
//! for the visible ones). A typed lane only ever holds values whose text
//! comes back byte for byte (the parsers accept canonical text only and every
//! float / timestamp is checked by formatting it back); the first value that
//! would not round-trip turns the lane of that chunk into text, so what the
//! user sees is always exactly what the engine sent.

use std::borrow::Cow;
use std::fmt::Write as _;

use crate::model::TypeKind;

/// Rows per chunk: small enough that an edit (which rebuilds one lane of one
/// chunk) stays cheap, large enough that the chunk index stays short.
pub const CHUNK_ROWS: usize = 4096;

/// What the store tries for a column (from [`TypeKind`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Hint {
    #[default]
    Text,
    Number,
    Bool,
    Time,
}

impl From<TypeKind> for Hint {
    fn from(k: TypeKind) -> Self {
        match k {
            TypeKind::Number => Hint::Number,
            TypeKind::Bool => Hint::Bool,
            TypeKind::Date => Hint::Time,
            TypeKind::Text | TypeKind::Json | TypeKind::Bytes => Hint::Text,
        }
    }
}

/// One cell as stored. Text borrows the store; typed values are copied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value<'a> {
    Null,
    Text(&'a str),
    Int(i64),
    Float(f64),
    /// Microseconds of the wall clock since 1970-01-01, the zone suffix the
    /// engine printed (`+07`, empty for none) and whether it is a date only.
    Time {
        micros: i64,
        suffix: &'a str,
        date_only: bool,
    },
}

impl<'a> Value<'a> {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// The cell's text exactly as the engine sent it; `None` for NULL.
    pub fn text(self) -> Option<Cow<'a, str>> {
        match self {
            Value::Null => None,
            Value::Text(s) => Some(Cow::Borrowed(s)),
            v => {
                let mut s = String::new();
                v.write_text(&mut s);
                Some(Cow::Owned(s))
            }
        }
    }

    /// Append the text of a non-NULL value to `out`.
    pub fn write_text(self, out: &mut String) {
        match self {
            Value::Null => {}
            Value::Text(s) => out.push_str(s),
            Value::Int(i) => {
                let _ = write!(out, "{i}");
            }
            Value::Float(f) => {
                let _ = write!(out, "{f}");
            }
            Value::Time {
                micros,
                suffix,
                date_only,
            } => write_time(micros, date_only, out, suffix),
        }
    }

    /// The number a typed numeric lane holds (no parsing).
    pub fn number(self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(i as f64),
            Value::Float(f) => Some(f),
            _ => None,
        }
    }
}

// ------------------------------------------------------------------ lanes

#[derive(Debug, Clone)]
enum Data {
    /// No non-NULL value yet: the kind is decided by the first one.
    Undecided,
    Text {
        bytes: Vec<u8>,
        ends: Vec<u32>,
    },
    Int(Vec<i64>),
    Float(Vec<f64>),
    /// `long`: `true` / `false` rather than PostgreSQL's `t` / `f`.
    Bool {
        v: Vec<u8>,
        long: bool,
    },
    Time {
        v: Vec<i64>,
        suffix: Box<str>,
        date_only: bool,
    },
}

#[derive(Debug, Clone)]
struct Lane {
    hint: Hint,
    /// Bit set = NULL.
    nulls: Vec<u64>,
    data: Data,
}

fn bit(bits: &[u64], i: usize) -> bool {
    bits.get(i / 64).is_some_and(|w| w >> (i % 64) & 1 == 1)
}

fn set_bit(bits: &mut Vec<u64>, i: usize, on: bool) {
    let w = i / 64;
    if bits.len() <= w {
        bits.resize(w + 1, 0);
    }
    if on {
        bits[w] |= 1 << (i % 64);
    } else {
        bits[w] &= !(1 << (i % 64));
    }
}

/// Canonical decimal integer: `-?(0|[1-9][0-9]*)`, not `-0`, fits `i64`.
fn parse_int(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let digits = b.strip_prefix(b"-").unwrap_or(b);
    if digits.is_empty()
        || digits.len() > 19
        || !digits.iter().all(u8::is_ascii_digit)
        || (digits[0] == b'0' && (digits.len() > 1 || b.len() != digits.len()))
    {
        return None;
    }
    s.parse().ok()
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

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

const DAY_US: i64 = 86_400_000_000;

/// ISO text in PostgreSQL's output style: `YYYY-MM-DD`, or
/// `YYYY-MM-DD HH:MM:SS[.ffffff]` (trailing zeros of the fraction dropped)
/// followed by `suffix`.
fn write_time(micros: i64, date_only: bool, out: &mut String, suffix: &str) {
    let days = micros.div_euclid(DAY_US);
    let tod = micros.rem_euclid(DAY_US);
    let (y, m, d) = civil_from_days(days);
    let _ = write!(out, "{y:04}-{m:02}-{d:02}");
    if !date_only {
        let secs = tod / 1_000_000;
        let frac = tod % 1_000_000;
        let _ = write!(
            out,
            " {:02}:{:02}:{:02}",
            secs / 3600,
            secs / 60 % 60,
            secs % 60
        );
        if frac != 0 {
            let mut f = format!("{frac:06}");
            while f.ends_with('0') {
                f.pop();
            }
            out.push('.');
            out.push_str(&f);
        }
        out.push_str(suffix);
    }
}

/// Parse a date / timestamp the way [`write_time`] prints it; returns the
/// microseconds, whether it is a date only and the zone suffix. The caller
/// checks the round trip.
fn parse_time(s: &str) -> Option<(i64, bool, &str)> {
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let t = b.get(r)?;
        t.iter()
            .all(u8::is_ascii_digit)
            .then(|| t.iter().fold(0i64, |a, &c| a * 10 + i64::from(c - b'0')))
    };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || y == 0 {
        return None;
    }
    let days = days_from_civil(y, mo, d);
    if b.len() == 10 {
        return Some((days * DAY_US, true, ""));
    }
    if b.len() < 19 || b[10] != b' ' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (h, mi, se) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if h > 23 || mi > 59 || se > 59 {
        return None;
    }
    let mut i = 19;
    let mut frac = 0i64;
    if b.get(i) == Some(&b'.') {
        let start = i + 1;
        let mut j = start;
        while j < b.len() && b[j].is_ascii_digit() && j - start < 6 {
            frac = frac * 10 + i64::from(b[j] - b'0');
            j += 1;
        }
        if j == start {
            return None;
        }
        // More digits than microseconds hold: the text is kept as it is.
        if b.get(j).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        frac *= 10i64.pow((6 - (j - start)) as u32);
        i = j;
    }
    let suffix = &s[i..];
    let micros = days * DAY_US + ((h * 60 + mi) * 60 + se) * 1_000_000 + frac;
    Some((micros, false, suffix))
}

impl Lane {
    fn new(hint: Hint, rows: usize) -> Self {
        let mut l = Lane {
            hint,
            nulls: Vec::new(),
            data: Data::Undecided,
        };
        for i in 0..rows {
            set_bit(&mut l.nulls, i, true);
        }
        l
    }

    fn get(&self, i: usize) -> Value<'_> {
        if bit(&self.nulls, i) {
            return Value::Null;
        }
        match &self.data {
            Data::Undecided => Value::Null,
            Data::Text { bytes, ends } => {
                let start = if i == 0 { 0 } else { ends[i - 1] as usize };
                let end = ends[i] as usize;
                // Only whole `&str`s are ever pushed, so boundaries are valid.
                Value::Text(std::str::from_utf8(&bytes[start..end]).unwrap_or(""))
            }
            Data::Int(v) => Value::Int(v[i]),
            Data::Float(v) => Value::Float(v[i]),
            Data::Bool { v, long } => Value::Text(match (v[i] != 0, long) {
                (true, false) => "t",
                (false, false) => "f",
                (true, true) => "true",
                (false, true) => "false",
            }),
            Data::Time {
                v,
                suffix,
                date_only,
            } => Value::Time {
                micros: v[i],
                suffix,
                date_only: *date_only,
            },
        }
    }

    /// Push a placeholder for a NULL at `i` (the lane has `i` cells).
    fn push_null(&mut self, i: usize) {
        set_bit(&mut self.nulls, i, true);
        match &mut self.data {
            Data::Undecided => {}
            Data::Text { ends, .. } => {
                let e = ends.last().copied().unwrap_or(0);
                ends.push(e);
            }
            Data::Int(v) => v.push(0),
            Data::Float(v) => v.push(0.0),
            Data::Bool { v, .. } => v.push(0),
            Data::Time { v, .. } => v.push(0),
        }
    }

    /// Typed data for the first non-NULL value `s` of a lane with `n` NULLs
    /// before it, or `None` = text.
    fn decide(hint: Hint, s: &str, n: usize, scratch: &mut String) -> Option<Data> {
        match hint {
            Hint::Text => None,
            Hint::Number => {
                if parse_int(s).is_some() {
                    Some(Data::Int(vec![0; n]))
                } else if float_of(s, scratch).is_some() {
                    Some(Data::Float(vec![0.0; n]))
                } else {
                    None
                }
            }
            Hint::Bool => match s {
                "t" | "f" => Some(Data::Bool {
                    v: vec![0; n],
                    long: false,
                }),
                "true" | "false" => Some(Data::Bool {
                    v: vec![0; n],
                    long: true,
                }),
                _ => None,
            },
            Hint::Time => {
                let (_, date_only, suffix) = time_of(s, scratch)?;
                Some(Data::Time {
                    v: vec![0; n],
                    suffix: suffix.into(),
                    date_only,
                })
            }
        }
    }

    /// Push the non-NULL text `s` at `i`; returns false when the typed
    /// lane cannot hold it (the caller turns the lane into text).
    fn try_push_typed(&mut self, s: &str, scratch: &mut String) -> bool {
        match &mut self.data {
            Data::Undecided | Data::Text { .. } => false,
            Data::Int(v) => parse_int(s).map(|x| v.push(x)).is_some(),
            Data::Float(v) => float_of(s, scratch).map(|x| v.push(x)).is_some(),
            Data::Bool { v, long } => {
                let x = match (s, *long) {
                    ("t", false) | ("true", true) => 1,
                    ("f", false) | ("false", true) => 0,
                    _ => return false,
                };
                v.push(x);
                true
            }
            Data::Time {
                v,
                suffix,
                date_only,
            } => match time_of(s, scratch) {
                Some((m, d, suf)) if d == *date_only && suf == &**suffix => {
                    v.push(m);
                    true
                }
                _ => false,
            },
        }
    }

    fn push(&mut self, i: usize, cell: Option<&str>, scratch: &mut String) {
        let Some(s) = cell else {
            self.push_null(i);
            return;
        };
        if matches!(self.data, Data::Undecided) {
            self.data = Lane::decide(self.hint, s, i, scratch).unwrap_or_else(|| {
                let mut ends = Vec::with_capacity(64);
                ends.resize(i, 0);
                Data::Text {
                    bytes: Vec::new(),
                    ends,
                }
            });
        }
        if !matches!(self.data, Data::Text { .. }) {
            if self.try_push_typed(s, scratch) {
                return;
            }
            self.make_text(i);
        }
        if let Data::Text { bytes, ends } = &mut self.data {
            bytes.extend_from_slice(s.as_bytes());
            ends.push(u32::try_from(bytes.len()).unwrap_or(u32::MAX));
        }
    }

    /// Re-encode the first `n` cells as text (exact: typed lanes only hold
    /// values that format back to what was pushed).
    fn make_text(&mut self, n: usize) {
        if matches!(self.data, Data::Text { .. }) {
            return;
        }
        let mut bytes = Vec::new();
        let mut ends = Vec::with_capacity(n.max(64));
        let mut s = String::new();
        for i in 0..n {
            s.clear();
            self.get(i).write_text(&mut s);
            bytes.extend_from_slice(s.as_bytes());
            ends.push(u32::try_from(bytes.len()).unwrap_or(u32::MAX));
        }
        self.data = Data::Text { bytes, ends };
    }

    fn text_bytes(&self) -> usize {
        match &self.data {
            Data::Text { bytes, .. } => bytes.len(),
            _ => 0,
        }
    }

    fn heap_bytes(&self) -> usize {
        self.nulls.capacity() * 8
            + match &self.data {
                Data::Undecided => 0,
                Data::Text { bytes, ends } => bytes.capacity() + ends.capacity() * 4,
                Data::Int(v) => v.capacity() * 8,
                Data::Float(v) => v.capacity() * 8,
                Data::Bool { v, .. } => v.capacity(),
                Data::Time { v, suffix, .. } => v.capacity() * 8 + suffix.len(),
            }
    }

    fn shrink(&mut self) {
        self.nulls.shrink_to_fit();
        match &mut self.data {
            Data::Undecided => {}
            Data::Text { bytes, ends } => {
                bytes.shrink_to_fit();
                ends.shrink_to_fit();
            }
            Data::Int(v) => v.shrink_to_fit(),
            Data::Float(v) => v.shrink_to_fit(),
            Data::Bool { v, .. } => v.shrink_to_fit(),
            Data::Time { v, .. } => v.shrink_to_fit(),
        }
    }

    fn kind_name(&self) -> &'static str {
        match self.data {
            Data::Undecided => "undecided",
            Data::Text { .. } => "text",
            Data::Int(_) => "int",
            Data::Float(_) => "float",
            Data::Bool { .. } => "bool",
            Data::Time { .. } => "time",
        }
    }
}

/// A float whose Rust text is exactly `s` (so the lane can give it back).
fn float_of(s: &str, scratch: &mut String) -> Option<f64> {
    let f: f64 = s.parse().ok()?;
    scratch.clear();
    let _ = write!(scratch, "{f}");
    (scratch == s).then_some(f)
}

/// A date / timestamp that formats back to exactly `s`.
fn time_of<'s>(s: &'s str, scratch: &mut String) -> Option<(i64, bool, &'s str)> {
    let (m, d, suf) = parse_time(s)?;
    scratch.clear();
    write_time(m, d, scratch, suf);
    (scratch == s).then_some((m, d, suf))
}

#[derive(Debug, Clone)]
struct Chunk {
    len: usize,
    lanes: Vec<Lane>,
}

impl Chunk {
    fn new(hints: &[Hint], ncols: usize) -> Self {
        Chunk {
            len: 0,
            lanes: (0..ncols)
                .map(|c| Lane::new(hints.get(c).copied().unwrap_or_default(), 0))
                .collect(),
        }
    }

    fn full(&self) -> bool {
        self.len >= CHUNK_ROWS
            || self
                .lanes
                .iter()
                .any(|l| l.text_bytes() > (u32::MAX as usize) / 2)
    }
}

// ------------------------------------------------------------------ store

/// The rows of a result page: packed, chunked, columnar (see the module
/// docs). Cheap to append to; cells are read through [`Rows::get`] /
/// [`Rows::text`].
#[derive(Clone, Default)]
pub struct Rows {
    chunks: Vec<Chunk>,
    /// First row index of each chunk.
    starts: Vec<usize>,
    len: usize,
    ncols: usize,
    hints: Vec<Hint>,
    /// Bumped by every change: a cache key for views derived from the rows.
    generation: u64,
    scratch: String,
}

impl std::fmt::Debug for Rows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rows")
            .field("len", &self.len)
            .field("ncols", &self.ncols)
            .field("chunks", &self.chunks.len())
            .field("lanes", &self.lane_kinds())
            .finish()
    }
}

impl PartialEq for Rows {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len
            && (0..self.len).all(|r| {
                let n = self.ncols.max(other.ncols);
                (0..n).all(|c| self.text(r, c) == other.text(r, c))
            })
    }
}

impl From<Vec<Vec<Option<String>>>> for Rows {
    fn from(v: Vec<Vec<Option<String>>>) -> Self {
        let mut r = Rows::new();
        for row in v {
            r.push(row);
        }
        r
    }
}

impl FromIterator<Vec<Option<String>>> for Rows {
    fn from_iter<I: IntoIterator<Item = Vec<Option<String>>>>(it: I) -> Self {
        let mut r = Rows::new();
        for row in it {
            r.push(row);
        }
        r
    }
}

impl<'a> IntoIterator for &'a Rows {
    type Item = RowRef<'a>;
    type IntoIter = std::iter::Map<std::ops::Range<usize>, Box<dyn Fn(usize) -> RowRef<'a> + 'a>>;
    fn into_iter(self) -> Self::IntoIter {
        let f: Box<dyn Fn(usize) -> RowRef<'a> + 'a> = Box::new(move |r| self.row(r));
        (0..self.len).map(f)
    }
}

impl Rows {
    pub fn new() -> Self {
        Self::default()
    }

    /// A store that tries typed lanes for these column kinds.
    pub fn with_kinds(kinds: impl IntoIterator<Item = TypeKind>) -> Self {
        let mut r = Self::new();
        r.set_kinds(kinds);
        r
    }

    /// Set the column kinds; only while nothing is stored (later chunks
    /// use them too).
    pub fn set_kinds(&mut self, kinds: impl IntoIterator<Item = TypeKind>) {
        let hints: Vec<Hint> = kinds.into_iter().map(Hint::from).collect();
        if self.len == 0 {
            self.chunks.clear();
            self.starts.clear();
            self.ncols = self.ncols.max(hints.len());
            self.hints = hints;
        }
    }

    /// The same rows packed for these column kinds (a copy only when the
    /// store was built without them, e.g. from owned rows).
    pub fn typed(self, kinds: impl IntoIterator<Item = TypeKind>) -> Rows {
        let hints: Vec<Hint> = kinds.into_iter().map(Hint::from).collect();
        if hints == self.hints || hints.iter().all(|h| *h == Hint::Text) {
            return self;
        }
        let mut out = Rows {
            hints,
            ..Default::default()
        };
        out.ncols = out.hints.len();
        out.ncols = out.ncols.max(self.ncols);
        for r in 0..self.len {
            out.push(self.row_vec(r));
        }
        out
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Cells per row (the widest row pushed).
    pub fn ncols(&self) -> usize {
        self.ncols
    }

    /// Changes with every edit of the store (cache key).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn locate(&self, r: usize) -> (usize, usize) {
        let ci = self.starts.partition_point(|&s| s <= r) - 1;
        (ci, r - self.starts[ci])
    }

    /// The cell at row `r`, column `c` (`Null` outside the store).
    pub fn get(&self, r: usize, c: usize) -> Value<'_> {
        if r >= self.len {
            return Value::Null;
        }
        let (ci, i) = self.locate(r);
        match self.chunks[ci].lanes.get(c) {
            Some(l) => l.get(i),
            None => Value::Null,
        }
    }

    /// The text of a cell exactly as the engine sent it; `None` = NULL.
    pub fn text(&self, r: usize, c: usize) -> Option<Cow<'_, str>> {
        self.get(r, c).text()
    }

    pub fn is_null(&self, r: usize, c: usize) -> bool {
        self.get(r, c).is_null()
    }

    /// One row, borrowed.
    pub fn row(&self, r: usize) -> RowRef<'_> {
        RowRef { rows: self, r }
    }

    pub fn first(&self) -> Option<RowRef<'_>> {
        (self.len > 0).then(|| self.row(0))
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = RowRef<'_>> + DoubleEndedIterator + '_ {
        (0..self.len).map(move |r| self.row(r))
    }

    /// Every value of column `c` in row order, walking the chunks (no
    /// per-cell lookup): for scans over the whole store.
    pub fn column(&self, c: usize) -> impl Iterator<Item = Value<'_>> + '_ {
        self.chunks.iter().flat_map(move |ch| {
            let lane = ch.lanes.get(c);
            (0..ch.len).map(move |i| lane.map_or(Value::Null, |l| l.get(i)))
        })
    }

    /// The row as owned cells (copy, export, edits).
    pub fn row_vec(&self, r: usize) -> Vec<Option<String>> {
        (0..self.ncols)
            .map(|c| self.text(r, c).map(Cow::into_owned))
            .collect()
    }

    /// Every row as owned cells (tests and small results).
    pub fn to_vecs(&self) -> Vec<Vec<Option<String>>> {
        (0..self.len).map(|r| self.row_vec(r)).collect()
    }

    fn widen(&mut self, n: usize) {
        if n <= self.ncols {
            return;
        }
        for ch in &mut self.chunks {
            for c in ch.lanes.len()..n {
                ch.lanes.push(Lane::new(
                    self.hints.get(c).copied().unwrap_or_default(),
                    ch.len,
                ));
            }
        }
        self.ncols = n;
    }

    fn tail_chunk(&mut self) -> &mut Chunk {
        if self.chunks.last().is_none_or(Chunk::full) {
            self.starts.push(self.len);
            self.chunks.push(Chunk::new(&self.hints, self.ncols));
        }
        self.chunks.last_mut().expect("just pushed")
    }

    /// Append a row from borrowed cells (drivers: no allocation per cell).
    pub fn push_cells<'s>(&mut self, cells: impl IntoIterator<Item = Option<&'s str>>) {
        let mut scratch = std::mem::take(&mut self.scratch);
        let ncols = self.ncols;
        let ch = self.tail_chunk();
        let i = ch.len;
        let mut n = 0;
        let mut wider: Vec<Option<&str>> = Vec::new();
        for cell in cells {
            if n < ncols {
                ch.lanes[n].push(i, cell, &mut scratch);
            } else {
                wider.push(cell);
            }
            n += 1;
        }
        for lane in ch.lanes.iter_mut().skip(n) {
            lane.push_null(i);
        }
        ch.len += 1;
        self.len += 1;
        if !wider.is_empty() {
            // A row wider than the ones before: new lanes, NULL above.
            self.widen(n);
            let ch = self.chunks.last_mut().expect("tail");
            for (k, cell) in wider.into_iter().enumerate() {
                let lane = &mut ch.lanes[ncols + k];
                // The lane was created with `ch.len` NULLs; replace the last.
                lane.nulls.truncate((ch.len - 1).div_ceil(64).max(1));
                set_bit(&mut lane.nulls, ch.len - 1, false);
                if let Some(s) = cell {
                    lane.data = Data::Undecided;
                    let mut fresh = Lane::new(lane.hint, ch.len - 1);
                    fresh.push(ch.len - 1, Some(s), &mut scratch);
                    *lane = fresh;
                } else {
                    set_bit(&mut lane.nulls, ch.len - 1, true);
                }
            }
        }
        self.scratch = scratch;
        self.generation += 1;
    }

    /// Append an owned row.
    pub fn push(&mut self, row: Vec<Option<String>>) {
        self.push_cells(row.iter().map(|c| c.as_deref()));
    }

    /// Append every row of `other`.
    pub fn extend(&mut self, other: Rows) {
        if self.len == 0 && self.chunks.is_empty() {
            let generation = self.generation + other.generation + 1;
            *self = other;
            self.generation = generation;
            return;
        }
        self.widen(other.ncols);
        let mut other = other;
        other.widen(self.ncols);
        for ch in other.chunks {
            // Top up a small tail chunk first so pages of a few hundred rows
            // do not leave thousands of tiny chunks behind.
            let tail_room = self
                .chunks
                .last()
                .map_or(0, |t| CHUNK_ROWS.saturating_sub(t.len));
            if tail_room >= ch.len && !self.chunks.last().is_none_or(Chunk::full) {
                let tmp = Rows {
                    chunks: vec![ch],
                    starts: vec![0],
                    len: 0,
                    ncols: other.ncols,
                    hints: Vec::new(),
                    generation: 0,
                    scratch: String::new(),
                };
                let n = tmp.chunks[0].len;
                for r in 0..n {
                    let cells: Vec<Option<String>> = (0..self.ncols)
                        .map(|c| tmp.chunks[0].lanes[c].get(r).text().map(Cow::into_owned))
                        .collect();
                    self.push(cells);
                }
            } else {
                self.starts.push(self.len);
                self.len += ch.len;
                self.chunks.push(ch);
            }
        }
        self.generation += 1;
    }

    /// Keep the first `n` rows.
    pub fn truncate(&mut self, n: usize) {
        if n >= self.len {
            return;
        }
        let keep: Vec<Vec<Option<String>>> = (0..n).map(|r| self.row_vec(r)).collect();
        self.rebuild(keep);
    }

    fn rebuild(&mut self, rows: Vec<Vec<Option<String>>>) {
        let generation = self.generation + 1;
        let hints = std::mem::take(&mut self.hints);
        let ncols = self.ncols;
        *self = Rows {
            hints,
            ncols,
            ..Default::default()
        };
        for r in rows {
            self.push(r);
        }
        self.generation = generation;
    }

    /// Rebuild chunk `ci` from owned rows (edits); very long texts may need
    /// more than one chunk.
    fn rebuild_chunk(&mut self, ci: usize, rows: Vec<Vec<Option<String>>>) {
        let mut tmp = Rows {
            hints: self.hints.clone(),
            ncols: self.ncols,
            ..Default::default()
        };
        for r in rows {
            tmp.push(r);
        }
        self.chunks.splice(ci..=ci, tmp.chunks);
        // Row counts from this chunk on may have changed.
        let mut at = self.starts[ci];
        self.starts.truncate(ci);
        for ch in &self.chunks[ci..] {
            self.starts.push(at);
            at += ch.len;
        }
        self.len = at;
        self.generation += 1;
    }

    fn chunk_rows(&self, ci: usize) -> Vec<Vec<Option<String>>> {
        let start = self.starts[ci];
        (start..start + self.chunks[ci].len)
            .map(|r| self.row_vec(r))
            .collect()
    }

    /// Replace one cell (grid edits patched in place after a submit).
    pub fn set(&mut self, r: usize, c: usize, value: Option<String>) {
        if r >= self.len {
            return;
        }
        self.widen(c + 1);
        let (ci, i) = self.locate(r);
        let mut rows = self.chunk_rows(ci);
        rows[i][c] = value;
        self.rebuild_chunk(ci, rows);
    }

    /// Remove row `r`.
    pub fn remove(&mut self, r: usize) {
        if r >= self.len {
            return;
        }
        let (ci, i) = self.locate(r);
        let mut rows = self.chunk_rows(ci);
        rows.remove(i);
        self.rebuild_chunk(ci, rows);
    }

    /// Bytes this store holds on the heap (capacity, not just length).
    pub fn heap_bytes(&self) -> usize {
        self.chunks.capacity() * size_of::<Chunk>()
            + self.starts.capacity() * 8
            + self
                .chunks
                .iter()
                .map(|ch| {
                    ch.lanes.capacity() * size_of::<Lane>()
                        + ch.lanes.iter().map(Lane::heap_bytes).sum::<usize>()
                })
                .sum::<usize>()
    }

    /// Give unused capacity back (after the last page arrived).
    pub fn shrink_to_fit(&mut self) {
        for ch in &mut self.chunks {
            for l in &mut ch.lanes {
                l.shrink();
            }
        }
        self.chunks.shrink_to_fit();
        self.starts.shrink_to_fit();
    }

    /// Lane kind of each column in the first chunk (`int`, `text`, …), for
    /// tests and the bench output.
    pub fn lane_kinds(&self) -> Vec<&'static str> {
        self.chunks
            .first()
            .map(|ch| ch.lanes.iter().map(Lane::kind_name).collect())
            .unwrap_or_default()
    }
}

/// One borrowed row of a [`Rows`].
#[derive(Clone, Copy)]
pub struct RowRef<'a> {
    rows: &'a Rows,
    r: usize,
}

impl<'a> RowRef<'a> {
    pub fn index(&self) -> usize {
        self.r
    }

    /// Cells in the row.
    pub fn width(&self) -> usize {
        self.rows.ncols
    }

    /// The text of cell `c`; `None` = NULL (or no such column).
    pub fn get(&self, c: usize) -> Option<Cow<'a, str>> {
        self.rows.get(self.r, c).text()
    }

    /// Cell `c` as stored.
    pub fn value(&self, c: usize) -> Value<'a> {
        self.rows.get(self.r, c)
    }

    pub fn first(&self) -> Option<Cow<'a, str>> {
        self.get(0)
    }

    pub fn to_vec(&self) -> Vec<Option<String>> {
        self.rows.row_vec(self.r)
    }

    /// Every cell's text in column order (`None` = NULL).
    pub fn cells(self) -> impl ExactSizeIterator<Item = Option<Cow<'a, str>>> {
        (0..self.rows.ncols).map(move |c| self.get(c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Option<String> {
        Some(v.to_owned())
    }

    fn kinds(k: &[TypeKind]) -> Rows {
        Rows::with_kinds(k.iter().copied())
    }

    #[test]
    fn nulls_empty_strings_and_unicode_round_trip() {
        let mut r = Rows::new();
        let rows = vec![
            vec![s(""), None, s("ปั้น ปู่ 🍳")],
            vec![None, s("a\tb\nc"), s("")],
            vec![s("x"), s(""), None],
        ];
        for row in rows.clone() {
            r.push(row);
        }
        assert_eq!(r.len(), 3);
        assert_eq!(r.to_vecs(), rows);
        assert!(r.is_null(0, 1) && !r.is_null(0, 0));
        assert_eq!(r.text(0, 0).as_deref(), Some(""));
        assert_eq!(r.text(0, 2).as_deref(), Some("ปั้น ปู่ 🍳"));
        assert_eq!(r.get(1, 1), Value::Text("a\tb\nc"));
        // Out of range reads are NULL, never a panic.
        assert!(r.get(9, 0).is_null() && r.get(0, 9).is_null());
    }

    #[test]
    fn integers_are_stored_typed_and_print_back() {
        let mut r = kinds(&[TypeKind::Number]);
        for v in [
            "0",
            "-1",
            "42",
            "9223372036854775807",
            "-9223372036854775808",
        ] {
            r.push(vec![s(v)]);
        }
        r.push(vec![None]);
        assert_eq!(r.lane_kinds(), ["int"]);
        assert_eq!(r.get(2, 0), Value::Int(42));
        assert_eq!(r.get(2, 0).number(), Some(42.0));
        assert_eq!(r.text(3, 0).as_deref(), Some("9223372036854775807"));
        assert!(r.is_null(5, 0));
    }

    #[test]
    fn non_canonical_numbers_turn_the_lane_into_text() {
        // "007" and "1.50" would not print back the same: kept as text.
        let mut r = kinds(&[TypeKind::Number]);
        r.push(vec![s("1")]);
        r.push(vec![None]);
        r.push(vec![s("007")]);
        assert_eq!(r.lane_kinds(), ["text"]);
        assert_eq!(r.to_vecs(), vec![vec![s("1")], vec![None], vec![s("007")]]);
        let mut f = kinds(&[TypeKind::Number]);
        for v in ["1.5", "-0.25", "1.50", "1e+100", "NaN"] {
            f.push(vec![s(v)]);
        }
        assert_eq!(f.lane_kinds(), ["text"]);
        assert_eq!(f.text(2, 0).as_deref(), Some("1.50"));
        assert_eq!(f.text(3, 0).as_deref(), Some("1e+100"));
    }

    #[test]
    fn floats_and_numeric_text() {
        let mut f = kinds(&[TypeKind::Number]);
        for v in ["2.5", "-0.5", "100.25", "0.1"] {
            f.push(vec![s(v)]);
        }
        assert_eq!(f.lane_kinds(), ["float"]);
        assert_eq!(f.get(0, 0), Value::Float(2.5));
        assert_eq!(f.text(3, 0).as_deref(), Some("0.1"));
        // A number column whose first value is a money string: text.
        let mut m = kinds(&[TypeKind::Number]);
        m.push(vec![s("$1,234.50")]);
        assert_eq!(m.lane_kinds(), ["text"]);
    }

    #[test]
    fn booleans_keep_their_spelling() {
        let mut b = kinds(&[TypeKind::Bool, TypeKind::Bool]);
        b.push(vec![s("t"), s("true")]);
        b.push(vec![s("f"), None]);
        assert_eq!(b.lane_kinds(), ["bool", "bool"]);
        assert_eq!(b.get(0, 0), Value::Text("t"));
        assert_eq!(b.get(0, 1), Value::Text("true"));
        assert_eq!(b.text(1, 0).as_deref(), Some("f"));
        assert!(b.is_null(1, 1));
        // Another spelling in the same lane: text, unchanged.
        b.push(vec![s("yes"), s("false")]);
        assert_eq!(b.lane_kinds(), ["text", "bool"]);
        assert_eq!(b.text(0, 0).as_deref(), Some("t"));
        assert_eq!(b.text(2, 0).as_deref(), Some("yes"));
    }

    #[test]
    fn timestamps_are_typed_with_their_zone_suffix() {
        let mut t = kinds(&[TypeKind::Date, TypeKind::Date]);
        let vals = [
            ("2026-12-07 01:56:12.12345+07", "2026-12-07"),
            ("1999-01-31 23:59:59+07", "2000-02-29"),
            ("2026-12-07 00:00:00.000001+07", "0001-01-01"),
        ];
        for (a, b) in vals {
            t.push(vec![s(a), s(b)]);
        }
        assert_eq!(t.lane_kinds(), ["time", "time"]);
        for (i, (a, b)) in vals.iter().enumerate() {
            assert_eq!(t.text(i, 0).as_deref(), Some(*a));
            assert_eq!(t.text(i, 1).as_deref(), Some(*b));
        }
        // A different zone (DST) or an infinity: that lane becomes text.
        t.push(vec![s("2026-06-01 10:00:00+02"), s("infinity")]);
        assert_eq!(t.lane_kinds(), ["text", "text"]);
        assert_eq!(t.text(0, 0).as_deref(), Some(vals[0].0));
        assert_eq!(t.text(3, 1).as_deref(), Some("infinity"));
        // Time of day and non-canonical fractions stay text from the start.
        let mut u = kinds(&[TypeKind::Date]);
        u.push(vec![s("10:54:50")]);
        u.push(vec![s("2026-01-01 00:00:00.50")]);
        assert_eq!(u.lane_kinds(), ["text"]);
    }

    /// More rows than a chunk holds: none may be lost.
    #[test]
    fn rebuilding_a_chunk_keeps_every_row() {
        let mut a = kinds(&[TypeKind::Number]);
        for i in 0..5 {
            a.push(vec![s(&i.to_string())]);
        }
        let many = CHUNK_ROWS + 3;
        a.rebuild_chunk(0, (0..many).map(|i| vec![s(&i.to_string())]).collect());
        assert_eq!((a.len(), a.starts.len()), (many, 2));
        assert_eq!(a.text(0, 0).as_deref(), Some("0"));
        assert_eq!(
            a.text(many - 1, 0).as_deref(),
            Some((many - 1).to_string().as_str())
        );
    }

    #[test]
    fn times_finer_than_a_microsecond_stay_text() {
        let mut a = kinds(&[TypeKind::Date]);
        let t = "2026-01-01 00:00:00.1234567";
        a.push(vec![s(t)]);
        assert_eq!(a.lane_kinds(), ["text"]);
        assert_eq!(a.text(0, 0).as_deref(), Some(t));
    }

    #[test]
    fn chunks_extend_truncate_set_remove() {
        let mut a = kinds(&[TypeKind::Number, TypeKind::Text]);
        let n = CHUNK_ROWS + 10;
        for i in 0..n {
            a.push(vec![s(&i.to_string()), s(&format!("row {i}"))]);
        }
        assert_eq!(a.len(), n);
        assert_eq!(a.text(CHUNK_ROWS + 3, 1).as_deref(), Some("row 4099"));
        let mut b = kinds(&[TypeKind::Number, TypeKind::Text]);
        for i in n..n + 500 {
            b.push(vec![s(&i.to_string()), None]);
        }
        let g = a.generation();
        a.extend(b);
        assert!(a.generation() > g);
        assert_eq!(a.len(), n + 500);
        assert_eq!(a.get(n + 499, 0), Value::Int((n + 499) as i64));
        assert!(a.is_null(n + 499, 1));
        let col: Vec<i64> = a
            .column(0)
            .map(|v| match v {
                Value::Int(i) => i,
                _ => -1,
            })
            .collect();
        assert_eq!(col, (0..(n + 500) as i64).collect::<Vec<_>>());
        a.set(5, 1, s("edited"));
        a.set(6, 0, s("not a number"));
        assert_eq!(a.text(5, 1).as_deref(), Some("edited"));
        assert_eq!(a.text(6, 0).as_deref(), Some("not a number"));
        assert_eq!(a.text(7, 0).as_deref(), Some("7"));
        a.remove(0);
        assert_eq!(a.len(), n + 499);
        assert_eq!(a.text(0, 0).as_deref(), Some("1"));
        assert_eq!(a.text(CHUNK_ROWS, 1).as_deref(), Some("row 4097"));
        a.truncate(3);
        assert_eq!(a.len(), 3);
        assert_eq!(a.text(2, 1).as_deref(), Some("row 3"));
    }

    #[test]
    fn ragged_rows_widen_with_nulls() {
        let mut r = Rows::new();
        r.push(vec![s("a")]);
        r.push(vec![s("b"), s("c")]);
        r.push(vec![]);
        assert_eq!(r.ncols(), 2);
        assert_eq!(
            r.to_vecs(),
            vec![vec![s("a"), None], vec![s("b"), s("c")], vec![None, None]]
        );
    }

    #[test]
    fn packed_rows_are_small() {
        // 10 columns of a typical row: ids, names, a timestamp, flags.
        let mut r = kinds(&[
            TypeKind::Number,
            TypeKind::Number,
            TypeKind::Text,
            TypeKind::Text,
            TypeKind::Text,
            TypeKind::Date,
            TypeKind::Bool,
            TypeKind::Number,
            TypeKind::Text,
            TypeKind::Json,
        ]);
        let n = 20_000;
        for i in 0..n {
            r.push(vec![
                s(&i.to_string()),
                s(&(i % 97).to_string()),
                s(&format!("customer {i}")),
                s(&format!("user{i}@example.com")),
                s("Bangkok"),
                s(&format!(
                    "2026-12-07 01:{:02}:{:02}.123+07",
                    i / 60 % 60,
                    i % 60
                )),
                s(if i % 2 == 0 { "t" } else { "f" }),
                s(&format!("{}.5", i % 1000)),
                None,
                s(r#"{"plan":"free"}"#),
            ]);
        }
        r.shrink_to_fit();
        let per_row = r.heap_bytes() / n;
        eprintln!("packed 10-column row: {per_row} bytes");
        assert_eq!(
            r.lane_kinds(),
            [
                "int",
                "int",
                "text",
                "text",
                "text",
                "time",
                "bool",
                "float",
                "undecided",
                "text"
            ]
        );
        assert!(per_row < 160, "{per_row} bytes per row");
    }
}
