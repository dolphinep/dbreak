//! W4b: what a result chart shows — the spec (kind, X, Y columns,
//! aggregation), the series built from result rows, and the spec the
//! Assistant may propose in a fenced JSON block. Pure, no UI.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::model::{RowRef, Rows};

use serde_json::Value;

/// Rows a chart reads at most (the loaded page is the usual source).
pub const MAX_ROWS: usize = 10_000;
/// Categories a bar / line chart keeps; the rest are counted as skipped.
pub const MAX_CATEGORIES: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ChartKind {
    #[default]
    Bar,
    Line,
    Scatter,
}

impl ChartKind {
    pub const ALL: [ChartKind; 3] = [ChartKind::Bar, ChartKind::Line, ChartKind::Scatter];
    pub fn label(self) -> &'static str {
        match self {
            ChartKind::Bar => "Bar",
            ChartKind::Line => "Line",
            ChartKind::Scatter => "Scatter",
        }
    }
    fn parse(s: &str) -> Option<ChartKind> {
        match s.trim().to_ascii_lowercase().as_str() {
            "bar" | "column" => Some(ChartKind::Bar),
            "line" => Some(ChartKind::Line),
            "scatter" | "points" => Some(ChartKind::Scatter),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Agg {
    #[default]
    None,
    Sum,
    Count,
    Avg,
}

impl Agg {
    pub const ALL: [Agg; 4] = [Agg::None, Agg::Sum, Agg::Count, Agg::Avg];
    pub fn label(self) -> &'static str {
        match self {
            Agg::None => "none",
            Agg::Sum => "sum",
            Agg::Count => "count",
            Agg::Avg => "avg",
        }
    }
    fn parse(s: &str) -> Option<Agg> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "none" => Some(Agg::None),
            "sum" => Some(Agg::Sum),
            "count" => Some(Agg::Count),
            "avg" | "average" | "mean" => Some(Agg::Avg),
            _ => None,
        }
    }
}

/// A chart by column names (what the Assistant proposes).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ChartSpec {
    pub kind: ChartKind,
    pub x: String,
    pub y: Vec<String>,
    pub agg: Agg,
}

/// The first fenced block of `text` that is a JSON object with a `chart`
/// key: `{"chart":"bar","x":"kind","y":["active"],"agg":"sum"}` (`y` may
/// be one name).
pub fn spec_from_reply(text: &str) -> Option<ChartSpec> {
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let body_at = after.find('\n').map(|i| i + 1).unwrap_or(0);
        let Some(end) = after[body_at..].find("```") else {
            break;
        };
        let body = &after[body_at..body_at + end];
        if let Some(spec) = parse_spec(body) {
            return Some(spec);
        }
        rest = &after[body_at + end + 3..];
    }
    None
}

fn parse_spec(body: &str) -> Option<ChartSpec> {
    let v: Value = serde_json::from_str(body.trim()).ok()?;
    let o = v.as_object()?;
    let kind = ChartKind::parse(o.get("chart")?.as_str()?)?;
    let x = o.get("x")?.as_str()?.to_owned();
    let y = match o.get("y") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    let agg = match o.get("agg").or_else(|| o.get("aggregation")) {
        Some(Value::String(s)) => Agg::parse(s)?,
        _ => Agg::None,
    };
    Some(ChartSpec { kind, x, y, agg })
}

/// One plotted series.
#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub name: String,
    pub points: Vec<[f64; 2]>,
}

/// What the plot draws: categorical X labels (bars / grouped lines) or a
/// numeric X axis (`labels` None), plus how many rows were left out.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ChartData {
    pub labels: Option<Vec<String>>,
    pub series: Vec<Series>,
    pub skipped: usize,
    pub rows: usize,
}

fn num(v: Option<Cow<'_, str>>) -> Option<f64> {
    v.and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|f| f.is_finite())
}

/// Whether column `c` holds numbers (every non-NULL value parses).
pub fn is_numeric(rows: &Rows, c: usize) -> bool {
    numeric_in(rows.iter().take(MAX_ROWS), c)
}

fn numeric_in<'a>(rows: impl Iterator<Item = RowRef<'a>>, c: usize) -> bool {
    let mut any = false;
    for r in rows {
        let v = r.value(c);
        if v.is_null() {
            continue;
        }
        if v.number().is_none() && num(v.text()).is_none() {
            return false;
        }
        any = true;
    }
    any
}

/// A first guess: X = the first non-numeric column (else the first),
/// Y = the first numeric column that is not X; bars for categories, a line
/// for numeric X.
pub fn default_pick(columns: &[String], rows: &Rows) -> (usize, Vec<usize>, ChartKind) {
    let numeric: Vec<bool> = (0..columns.len()).map(|c| is_numeric(rows, c)).collect();
    let x = numeric.iter().position(|n| !n).unwrap_or(0);
    let y: Vec<usize> = (0..columns.len())
        .filter(|&c| c != x && numeric[c])
        .take(1)
        .collect();
    let kind = if numeric.get(x).copied().unwrap_or(false) {
        ChartKind::Line
    } else {
        ChartKind::Bar
    };
    (x, y, kind)
}

/// Column indexes of a spec by name (case-insensitive); None when X is
/// missing. Unknown Y names are dropped.
pub fn resolve(spec: &ChartSpec, columns: &[String]) -> Option<(usize, Vec<usize>)> {
    let find = |n: &str| columns.iter().position(|c| c.eq_ignore_ascii_case(n));
    let x = find(&spec.x)?;
    Some((x, spec.y.iter().filter_map(|n| find(n)).collect()))
}

/// Build the series of `ys` against `x`. Categories keep their first-seen
/// order. `Agg::None` plots each row; the others group rows by X. Count
/// with no Y column counts rows.
pub fn build(
    columns: &[String],
    rows: &Rows,
    x: usize,
    ys: &[usize],
    agg: Agg,
    kind: ChartKind,
) -> ChartData {
    let rows_used: Vec<RowRef<'_>> = rows.iter().take(MAX_ROWS).collect();
    let mut out = ChartData {
        rows: rows_used.len(),
        skipped: rows.len() - rows_used.len(),
        ..Default::default()
    };
    let numeric_x = kind != ChartKind::Bar && numeric_in(rows_used.iter().copied(), x);
    let count_rows = ys.is_empty() && agg == Agg::Count;
    let ys: Vec<Option<usize>> = if count_rows {
        vec![None]
    } else {
        ys.iter().map(|&y| Some(y)).collect()
    };
    let name_of = |y: Option<usize>| match y {
        Some(y) => {
            let n = columns.get(y).cloned().unwrap_or_default();
            if agg == Agg::None {
                n
            } else {
                format!("{}({n})", agg.label())
            }
        }
        None => "count".to_owned(),
    };
    let x_text = |r: &RowRef<'_>| r.get(x).map_or_else(|| "NULL".to_owned(), Cow::into_owned);

    if numeric_x {
        for &y in &ys {
            let mut pts: Vec<[f64; 2]> = Vec::new();
            let mut groups: Vec<(f64, f64, usize)> = Vec::new();
            let mut at: HashMap<u64, usize> = HashMap::new();
            for r in &rows_used {
                let Some(xv) = num(r.get(x)) else {
                    out.skipped += 1;
                    continue;
                };
                let yv = match y {
                    Some(y) => num(r.get(y)),
                    None => Some(1.0),
                };
                if agg == Agg::None {
                    match yv {
                        Some(yv) => pts.push([xv, yv]),
                        None => out.skipped += 1,
                    }
                    continue;
                }
                let i = *at.entry(xv.to_bits()).or_insert_with(|| {
                    groups.push((xv, 0.0, 0));
                    groups.len() - 1
                });
                accumulate(&mut groups[i], yv, agg, &mut out.skipped);
            }
            if agg != Agg::None {
                pts = groups.iter().map(|g| [g.0, finish(g, agg)]).collect();
            }
            if kind == ChartKind::Line {
                pts.sort_by(|a, b| a[0].total_cmp(&b[0]));
            }
            out.series.push(Series {
                name: name_of(y),
                points: pts,
            });
        }
        return out;
    }

    // Categorical X: each row its own slot (agg none) or one per value.
    let mut labels: Vec<String> = Vec::new();
    if agg == Agg::None {
        for r in rows_used.iter().take(MAX_CATEGORIES * 4) {
            labels.push(x_text(r));
        }
        out.skipped += rows_used.len() - labels.len();
        for &y in &ys {
            let mut pts = Vec::new();
            for (i, r) in rows_used.iter().take(labels.len()).enumerate() {
                match y.and_then(|y| num(r.get(y))) {
                    Some(v) => pts.push([i as f64, v]),
                    None => out.skipped += 1,
                }
            }
            out.series.push(Series {
                name: name_of(y),
                points: pts,
            });
        }
    } else {
        let mut at: HashMap<String, usize> = HashMap::new();
        for r in &rows_used {
            let k = x_text(r);
            if !at.contains_key(&k) && labels.len() < MAX_CATEGORIES {
                at.insert(k.clone(), labels.len());
                labels.push(k);
            }
        }
        for &y in &ys {
            let mut groups: Vec<(f64, f64, usize)> =
                (0..labels.len()).map(|i| (i as f64, 0.0, 0)).collect();
            for r in &rows_used {
                let Some(&i) = at.get(&x_text(r)) else {
                    out.skipped += 1;
                    continue;
                };
                let yv = match y {
                    Some(y) => num(r.get(y)),
                    None => Some(1.0),
                };
                accumulate(&mut groups[i], yv, agg, &mut out.skipped);
            }
            out.series.push(Series {
                name: name_of(y),
                points: groups.iter().map(|g| [g.0, finish(g, agg)]).collect(),
            });
        }
    }
    out.labels = Some(labels);
    out
}

/// Fold one Y value into a group (x, total, n).
fn accumulate(g: &mut (f64, f64, usize), yv: Option<f64>, agg: Agg, skipped: &mut usize) {
    match (agg, yv) {
        // Count counts non-NULL values (rows when no Y).
        (Agg::Count, Some(_)) => g.2 += 1,
        (Agg::Count, None) => {}
        (_, Some(v)) => {
            g.1 += v;
            g.2 += 1;
        }
        (_, None) => *skipped += 1,
    }
}

fn finish(g: &(f64, f64, usize), agg: Agg) -> f64 {
    match agg {
        Agg::Count => g.2 as f64,
        Agg::Avg if g.2 > 0 => g.1 / g.2 as f64,
        Agg::Avg => 0.0,
        _ => g.1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(r: &[&[Option<&str>]]) -> Rows {
        r.iter()
            .map(|r| r.iter().map(|v| v.map(str::to_owned)).collect())
            .collect::<Vec<Vec<Option<String>>>>()
            .into()
    }

    fn cols(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn spec_comes_from_a_fenced_json_block() {
        let reply = "Here is the idea.\n\n```sql\nselect 1\n```\n\n```json\n{\"chart\":\"bar\",\"x\":\"kind\",\"y\":\"active\",\"agg\":\"sum\"}\n```";
        assert_eq!(
            spec_from_reply(reply),
            Some(ChartSpec {
                kind: ChartKind::Bar,
                x: "kind".into(),
                y: vec!["active".into()],
                agg: Agg::Sum,
            })
        );
        assert_eq!(
            spec_from_reply("```\n{\"chart\":\"pie\",\"x\":\"a\"}\n```"),
            None
        );
        assert_eq!(spec_from_reply("```json\n{\"x\":\"a\"}\n```"), None);
        assert_eq!(spec_from_reply("no blocks"), None);
    }

    #[test]
    fn grouped_bars_sum_count_and_avg() {
        let c = cols(&["kind", "price"]);
        let r = rows(&[
            &[Some("main"), Some("65")],
            &[Some("drink"), Some("30")],
            &[Some("main"), Some("75")],
            &[Some("drink"), None],
        ]);
        let d = build(&c, &r, 0, &[1], Agg::Sum, ChartKind::Bar);
        assert_eq!(d.labels, Some(vec!["main".into(), "drink".into()]));
        assert_eq!(d.series[0].name, "sum(price)");
        assert_eq!(d.series[0].points, vec![[0.0, 140.0], [1.0, 30.0]]);
        assert_eq!(d.skipped, 1);
        let d = build(&c, &r, 0, &[1], Agg::Avg, ChartKind::Bar);
        assert_eq!(d.series[0].points, vec![[0.0, 70.0], [1.0, 30.0]]);
        let d = build(&c, &r, 0, &[1], Agg::Count, ChartKind::Bar);
        assert_eq!(d.series[0].points, vec![[0.0, 2.0], [1.0, 1.0]]);
        let d = build(&c, &r, 0, &[], Agg::Count, ChartKind::Bar);
        assert_eq!(d.series[0].name, "count");
        assert_eq!(d.series[0].points, vec![[0.0, 2.0], [1.0, 2.0]]);
    }

    #[test]
    fn numeric_x_lines_are_sorted_and_scatter_keeps_rows() {
        let c = cols(&["day", "sold", "kcal"]);
        let r = rows(&[
            &[Some("3"), Some("9"), Some("300")],
            &[Some("1"), Some("4"), None],
            &[Some("2"), Some("6"), Some("280")],
        ]);
        let d = build(&c, &r, 0, &[1, 2], Agg::None, ChartKind::Line);
        assert_eq!(d.labels, None);
        assert_eq!(d.series[0].points, vec![[1.0, 4.0], [2.0, 6.0], [3.0, 9.0]]);
        assert_eq!(d.series[1].points.len(), 2);
        assert_eq!(d.skipped, 1);
        let d = build(&c, &r, 1, &[2], Agg::None, ChartKind::Scatter);
        assert_eq!(d.series[0].points, vec![[9.0, 300.0], [6.0, 280.0]]);
    }

    #[test]
    fn default_pick_and_resolve() {
        let c = cols(&["id", "kind", "active"]);
        let r = rows(&[&[Some("1"), Some("main"), Some("2")]]);
        assert_eq!(default_pick(&c, &r), (1, vec![0], ChartKind::Bar));
        let spec = ChartSpec {
            kind: ChartKind::Bar,
            x: "KIND".into(),
            y: vec!["active".into(), "nope".into()],
            agg: Agg::None,
        };
        assert_eq!(resolve(&spec, &c), Some((1, vec![2])));
    }
}
