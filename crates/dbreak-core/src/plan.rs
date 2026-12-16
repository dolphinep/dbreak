//! Execution plan model: parse what an engine's EXPLAIN returns into a tree of
//! nodes the UI can draw (DataGrip's plan tab shows the same tree: node type,
//! relation, cost, estimated / actual rows). PostgreSQL: `EXPLAIN (FORMAT
//! JSON)`; SQLite: the `EXPLAIN QUERY PLAN` rows (steps only, no costs);
//! MySQL: `EXPLAIN FORMAT=JSON` (estimates) and `EXPLAIN ANALYZE` (the
//! indented tree, with actual rows and times).

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct PlanNode {
    pub node_type: String,
    /// `relation (alias)` / index name / join type — whatever identifies the node.
    pub detail: String,
    pub startup_cost: f64,
    pub total_cost: f64,
    pub plan_rows: f64,
    pub plan_width: f64,
    /// Present only with ANALYZE.
    pub actual_rows: Option<f64>,
    pub actual_ms: Option<f64>,
    pub loops: Option<f64>,
    /// Extra lines shown under the node (Filter, Index Cond, Sort Key, …).
    pub extras: Vec<(String, String)>,
    pub children: Vec<PlanNode>,
    /// Reads the whole table (highlighted: the usual suspect).
    pub full_scan: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub root: PlanNode,
    pub planning_ms: Option<f64>,
    pub execution_ms: Option<f64>,
    /// The engine reports costs / row estimates / widths per node.
    pub costs: bool,
    pub widths: bool,
    /// What the tab says about the plan when there are no costs.
    pub note: Option<String>,
    /// The raw plan for "Copy …" and the button's label.
    pub raw: String,
    pub raw_label: &'static str,
}

const EXTRA_KEYS: &[&str] = &[
    "Filter",
    "Index Cond",
    "Recheck Cond",
    "Hash Cond",
    "Merge Cond",
    "Join Filter",
    "Sort Key",
    "Group Key",
    "Output",
    "Rows Removed by Filter",
    "Sort Method",
    "Heap Fetches",
    "Scan Direction",
    "Strategy",
    "Parallel Aware",
];

fn num(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn node(v: &Value) -> PlanNode {
    let node_type = text(v, "Node Type").unwrap_or_else(|| "?".into());
    let mut detail = String::new();
    if let Some(r) = text(v, "Relation Name") {
        detail.push_str(&r);
        if let Some(a) = text(v, "Alias")
            && a != r
        {
            detail.push_str(&format!(" {a}"));
        }
    }
    if let Some(i) = text(v, "Index Name") {
        if !detail.is_empty() {
            detail.push_str(" · ");
        }
        detail.push_str(&format!("using {i}"));
    }
    if let Some(j) = text(v, "Join Type") {
        if !detail.is_empty() {
            detail.push_str(" · ");
        }
        detail.push_str(&format!("{j} join"));
    }
    if let Some(c) = text(v, "CTE Name") {
        detail.push_str(&format!("cte {c}"));
    }
    let extras = EXTRA_KEYS
        .iter()
        .filter_map(|k| {
            v.get(*k).map(|x| {
                let s = match x {
                    Value::String(s) => s.clone(),
                    Value::Array(a) => a
                        .iter()
                        .map(|e| {
                            e.as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| e.to_string())
                        })
                        .collect::<Vec<_>>()
                        .join(", "),
                    other => other.to_string(),
                };
                ((*k).to_owned(), s)
            })
        })
        .collect();
    let children = v
        .get("Plans")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(node).collect())
        .unwrap_or_default();
    PlanNode {
        full_scan: node_type.contains("Seq Scan"),
        node_type,
        detail,
        startup_cost: num(v, "Startup Cost").unwrap_or(0.0),
        total_cost: num(v, "Total Cost").unwrap_or(0.0),
        plan_rows: num(v, "Plan Rows").unwrap_or(0.0),
        plan_width: num(v, "Plan Width").unwrap_or(0.0),
        actual_rows: num(v, "Actual Rows"),
        actual_ms: num(v, "Actual Total Time"),
        loops: num(v, "Actual Loops"),
        extras,
        children,
    }
}

/// Parse the text of the single `QUERY PLAN` cell. Returns `None` when it is
/// not the JSON format (e.g. the user typed a plain `explain`).
pub fn parse(json: &str) -> Option<Plan> {
    let v: Value = serde_json::from_str(json).ok()?;
    let top = v.as_array()?.first()?;
    let root = node(top.get("Plan")?);
    Some(Plan {
        root,
        planning_ms: num(top, "Planning Time"),
        execution_ms: num(top, "Execution Time"),
        costs: true,
        widths: true,
        note: None,
        raw: json.to_owned(),
        raw_label: "Copy JSON",
    })
}

/// A step of SQLite's plan: the detail text is the whole label.
fn step(detail: &str) -> PlanNode {
    PlanNode {
        node_type: detail.to_owned(),
        detail: String::new(),
        startup_cost: 0.0,
        total_cost: 0.0,
        plan_rows: 0.0,
        plan_width: 0.0,
        actual_rows: None,
        actual_ms: None,
        loops: None,
        extras: Vec::new(),
        children: Vec::new(),
        // "SCAN t" reads the table; "SCAN t USING COVERING INDEX i" does not.
        full_scan: detail.starts_with("SCAN ") && !detail.contains(" USING "),
    }
}

/// SQLite's `EXPLAIN QUERY PLAN` rows `(id, parent, notused, detail)` as a
/// tree. Several top-level steps hang under one "QUERY PLAN" root.
pub fn parse_sqlite(rows: &[(i64, i64, String)]) -> Option<Plan> {
    if rows.is_empty() {
        return None;
    }
    // Children by parent id. Every row is placed at most once, so a parent
    // cycle or repeated (id, parent) pairs cannot recurse forever or blow up;
    // a tree deeper than `MAX_NESTING` or larger than `MAX_PLAN_NODES` is not
    // a plan (S5b #23: rows come from any server or SQLite file).
    use crate::limits::{MAX_NESTING, MAX_PLAN_NODES};
    if rows.len() > MAX_PLAN_NODES {
        return None;
    }
    let mut kids: std::collections::HashMap<i64, Vec<usize>> = std::collections::HashMap::new();
    for (i, (id, p, _)) in rows.iter().enumerate() {
        if id != p {
            kids.entry(*p).or_default().push(i);
        }
    }
    fn build(
        parent: i64,
        depth: usize,
        rows: &[(i64, i64, String)],
        kids: &std::collections::HashMap<i64, Vec<usize>>,
        used: &mut [bool],
    ) -> Option<Vec<PlanNode>> {
        if depth > MAX_NESTING {
            return None;
        }
        let mut out = Vec::new();
        for &i in kids.get(&parent).map_or(&[][..], Vec::as_slice) {
            if std::mem::replace(&mut used[i], true) {
                continue;
            }
            let (id, _, d) = &rows[i];
            let mut n = step(d);
            n.children = build(*id, depth + 1, rows, kids, used)?;
            out.push(n);
        }
        Some(out)
    }
    let mut used = vec![false; rows.len()];
    let mut top = build(0, 0, rows, &kids, &mut used)?;
    let root = if top.len() == 1 {
        top.remove(0)
    } else {
        let mut r = step("QUERY PLAN");
        r.children = top;
        r
    };
    let raw = rows
        .iter()
        .map(|(id, p, d)| format!("{id}\t{p}\t{d}"))
        .collect::<Vec<_>>()
        .join("\n");
    Some(Plan {
        root,
        planning_ms: None,
        execution_ms: None,
        costs: false,
        widths: false,
        note: Some("SQLite EXPLAIN QUERY PLAN: the steps it takes, no costs".into()),
        raw,
        raw_label: "Copy plan",
    })
}

// ------------------------------------------------------------------ MySQL

/// A MySQL cost: a string ("41.25") in FORMAT=JSON, sometimes a number.
fn cost(v: &Value, key: &str) -> Option<f64> {
    match v.get(key)? {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

fn mysql_node(node_type: &str, detail: String) -> PlanNode {
    let mut n = step(node_type);
    n.full_scan = false;
    n.detail = detail;
    n
}

/// MySQL `access_type` → the words a reader understands.
fn access_label(access: &str) -> &'static str {
    match access {
        "ALL" => "Full table scan",
        "index" => "Full index scan",
        "range" => "Index range scan",
        "ref" | "ref_or_null" => "Index lookup",
        "eq_ref" => "Unique key lookup",
        "const" | "system" => "Single row",
        "fulltext" => "Full-text search",
        "index_merge" => "Index merge",
        _ => "Table access",
    }
}

fn mysql_table(t: &Value) -> PlanNode {
    let access = text(t, "access_type").unwrap_or_default();
    let mut detail = text(t, "table_name").unwrap_or_default();
    if let Some(k) = text(t, "key") {
        detail.push_str(&format!(" · using {k}"));
    }
    let mut n = mysql_node(access_label(&access), detail);
    n.full_scan = access == "ALL";
    // Each table's own share (read + evaluate); `prefix_cost` is cumulative
    // along the join and would count earlier tables again.
    if let Some(c) = t.get("cost_info") {
        n.startup_cost = cost(c, "read_cost").unwrap_or(0.0);
        n.total_cost = n.startup_cost + cost(c, "eval_cost").unwrap_or(0.0);
    }
    n.plan_rows = cost(t, "rows_examined_per_scan").unwrap_or(0.0);
    for (key, label) in [
        ("attached_condition", "Filter"),
        ("possible_keys", "Possible keys"),
        ("used_key_parts", "Key parts"),
        ("ref", "Ref"),
        ("rows_produced_per_join", "Rows produced"),
        ("filtered", "Filtered %"),
    ] {
        if let Some(x) = t.get(key) {
            let s = match x {
                Value::String(s) => s.clone(),
                Value::Array(a) => a
                    .iter()
                    .map(|e| {
                        e.as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| e.to_string())
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                other => other.to_string(),
            };
            n.extras.push((label.to_owned(), s));
        }
    }
    if let Some(q) = t.get("materialized_from_subquery") {
        n.children = mysql_children(q);
    }
    n
}

/// The operations inside one JSON object, in the order MySQL nests them.
fn mysql_children(v: &Value) -> Vec<PlanNode> {
    let mut out = Vec::new();
    let Some(obj) = v.as_object() else {
        return out;
    };
    for (key, val) in obj {
        match key.as_str() {
            "query_block" => out.push(mysql_block(val)),
            "table" => out.push(mysql_table(val)),
            "nested_loop" => {
                let mut n = mysql_node("Nested loop", String::new());
                for item in val.as_array().into_iter().flatten() {
                    n.children.extend(mysql_children(item));
                }
                n.total_cost = n.children.iter().map(|c| c.total_cost).sum();
                out.push(n);
            }
            "ordering_operation" | "grouping_operation" | "duplicates_removal" | "windowing"
            | "buffer_result" => {
                let name = match key.as_str() {
                    "ordering_operation" => "Sort",
                    "grouping_operation" => "Group",
                    "duplicates_removal" => "Distinct",
                    "windowing" => "Window",
                    _ => "Buffer",
                };
                let filesort = val.get("using_filesort").and_then(Value::as_bool) == Some(true);
                let temp = val.get("using_temporary_table").and_then(Value::as_bool) == Some(true);
                let mut how = Vec::new();
                if filesort {
                    how.push("filesort");
                }
                if temp {
                    how.push("temporary table");
                }
                let label = if how.is_empty() {
                    name.to_owned()
                } else {
                    format!("{name} ({})", how.join(", "))
                };
                let mut n = mysql_node(&label, String::new());
                n.children = mysql_children(val);
                let own = val
                    .get("cost_info")
                    .and_then(|c| cost(c, "sort_cost"))
                    .unwrap_or(0.0);
                n.total_cost = own + n.children.iter().map(|c| c.total_cost).sum::<f64>();
                out.push(n);
            }
            "union_result" => {
                let mut n = mysql_node("Union", String::new());
                for q in val
                    .get("query_specifications")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    n.children.extend(mysql_children(q));
                }
                out.push(n);
            }
            "attached_subqueries"
            | "optimized_away_subqueries"
            | "order_by_subqueries"
            | "select_list_subqueries"
            | "having_subqueries" => {
                for q in val.as_array().into_iter().flatten() {
                    out.extend(mysql_children(q));
                }
            }
            _ => {}
        }
    }
    out
}

fn mysql_block(qb: &Value) -> PlanNode {
    let id = qb
        .get("select_id")
        .map(|v| v.to_string())
        .unwrap_or_default();
    let mut n = mysql_node(&format!("Query block #{id}"), String::new());
    if let Some(c) = qb.get("cost_info") {
        n.total_cost = cost(c, "query_cost").unwrap_or(0.0);
    }
    if let Some(m) = text(qb, "message") {
        n.extras.push(("Note".into(), m));
    }
    n.children = mysql_children(qb);
    n
}

/// MySQL's `EXPLAIN FORMAT=JSON` text: a tree of query blocks, nested loops,
/// sorts and table accesses with cost estimates.
pub fn parse_mysql_json(json: &str) -> Option<Plan> {
    let v: Value = serde_json::from_str(json).ok()?;
    let qb = v.get("query_block")?;
    Some(Plan {
        root: mysql_block(qb),
        planning_ms: None,
        execution_ms: None,
        costs: true,
        widths: false,
        note: Some(
            "MySQL EXPLAIN FORMAT=JSON: cost = read + evaluate per table, rows = examined per scan"
                .into(),
        ),
        raw: json.to_owned(),
        raw_label: "Copy JSON",
    })
}

/// `name=1.5` inside a MySQL tree line.
fn tree_num(s: &str, key: &str) -> Option<f64> {
    let at = s.find(key)? + key.len();
    let rest = &s[at..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == 'e' || c == '+' || c == '-'))
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// MySQL's `EXPLAIN ANALYZE` / `FORMAT=TREE` text: one `-> step` per line,
/// indented four spaces per level, with `(cost=… rows=…)` and
/// `(actual time=a..b rows=… loops=…)`.
pub fn parse_mysql_tree(text: &str) -> Option<Plan> {
    let mut stack: Vec<(usize, PlanNode)> = Vec::new();
    let mut roots: Vec<PlanNode> = Vec::new();
    let mut analyzed = false;
    fn attach(stack: &mut Vec<(usize, PlanNode)>, roots: &mut Vec<PlanNode>, depth: usize) {
        while stack.last().is_some_and(|(d, _)| *d >= depth) {
            let (_, n) = stack.pop().expect("node");
            match stack.last_mut() {
                Some((_, p)) => p.children.push(n),
                None => roots.push(n),
            }
        }
    }
    for line in text.lines() {
        let trimmed = line.trim_start();
        let Some(body) = trimmed.strip_prefix("-> ") else {
            continue;
        };
        let depth = line.len() - trimmed.len();
        let label_end = body.find("  (").unwrap_or(body.len());
        let label = body[..label_end].trim();
        let figures = &body[label_end..];
        let mut n = mysql_node(label, String::new());
        n.full_scan = label.starts_with("Table scan on");
        if let Some(c) = figures.find("(cost=") {
            let part = &figures[c..];
            let part = &part[..part.find(')').unwrap_or(part.len())];
            n.total_cost = tree_num(part, "cost=").unwrap_or(0.0);
            n.plan_rows = tree_num(part, "rows=").unwrap_or(0.0);
        }
        if let Some(a) = figures.find("(actual time=") {
            analyzed = true;
            let part = &figures[a..];
            let part = &part[..part.find(')').unwrap_or(part.len())];
            n.actual_ms = part
                .split_once("..")
                .and_then(|(_, r)| tree_num(&format!("x={r}"), "x="));
            n.actual_rows = tree_num(part, "rows=");
            n.loops = tree_num(part, "loops=");
        }
        attach(&mut stack, &mut roots, depth);
        stack.push((depth, n));
    }
    attach(&mut stack, &mut roots, 0);
    let root = match roots.len() {
        0 => return None,
        1 => roots.remove(0),
        _ => {
            let mut r = mysql_node("Query", String::new());
            r.children = roots;
            r
        }
    };
    Some(Plan {
        root,
        planning_ms: None,
        execution_ms: None,
        costs: true,
        widths: false,
        note: Some(if analyzed {
            "MySQL EXPLAIN ANALYZE: estimated cost / rows, then what actually ran".into()
        } else {
            "MySQL EXPLAIN FORMAT=TREE: estimated cost / rows".into()
        }),
        raw: text.to_owned(),
        raw_label: "Copy plan",
    })
}

/// A plan drawn from a result page, if the page is one: PostgreSQL's single
/// `QUERY PLAN` cell in JSON, SQLite's plan rows, or MySQL's single
/// `EXPLAIN` cell (JSON or tree).
/// One operator of DuckDB's JSON plan (`explain (format json)` /
/// `explain (analyze, format json)`).
fn duck_node(v: &Value) -> PlanNode {
    let name = v
        .get("name")
        .or_else(|| v.get("operator_name"))
        .and_then(Value::as_str)
        .unwrap_or("?")
        .trim()
        .to_owned();
    let mut extras = Vec::new();
    let mut detail = String::new();
    let mut est = 0.0;
    if let Some(info) = v.get("extra_info").and_then(Value::as_object) {
        for (k, val) in info {
            let text = match val {
                Value::String(s) => s.clone(),
                Value::Array(a) => a
                    .iter()
                    .map(|x| {
                        x.as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| x.to_string())
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                other => other.to_string(),
            };
            match k.as_str() {
                "Estimated Cardinality" => est = text.trim().parse().unwrap_or(0.0),
                "Table" => detail = text,
                _ if !text.is_empty() => extras.push((k.clone(), text)),
                _ => {}
            }
        }
    }
    let actual_rows = v
        .get("operator_cardinality")
        .or_else(|| v.get("intermediate_rows"))
        .and_then(Value::as_f64);
    let actual_ms = v
        .get("operator_timing")
        .or_else(|| v.get("timing"))
        .and_then(Value::as_f64)
        .map(|s| s * 1000.0);
    let children = v
        .get("children")
        .and_then(Value::as_array)
        .map(|c| c.iter().map(duck_node).collect())
        .unwrap_or_default();
    PlanNode {
        full_scan: name == "SEQ_SCAN" || name == "TABLE_SCAN",
        node_type: name,
        detail,
        startup_cost: 0.0,
        total_cost: 0.0,
        plan_rows: est,
        plan_width: 0.0,
        actual_rows,
        actual_ms,
        loops: None,
        extras,
        children,
    }
}

/// DuckDB's JSON plan: an array of operators (`physical_plan`) or, with
/// ANALYZE, a profile object whose children are the operators under
/// RESULT_COLLECTOR / EXPLAIN_ANALYZE wrappers (skipped).
pub fn parse_duckdb_json(json: &str) -> Option<Plan> {
    let v: Value = serde_json::from_str(json).ok()?;
    let (mut root, analyzed, total_ms) = match &v {
        Value::Array(a) => {
            let mut top: Vec<PlanNode> = a.iter().map(duck_node).collect();
            let root = if top.len() == 1 {
                top.remove(0)
            } else {
                let mut r = step("QUERY PLAN");
                r.full_scan = false;
                r.children = top;
                r
            };
            (root, false, None)
        }
        Value::Object(o) => {
            let kids = o
                .get("children")
                .or_else(|| o.get("operator"))
                .map(|k| match k {
                    Value::Array(a) => a.iter().map(duck_node).collect(),
                    other => vec![duck_node(other)],
                })
                .unwrap_or_default();
            let mut r = step("QUERY");
            r.full_scan = false;
            r.children = kids;
            let ms = o.get("latency").and_then(Value::as_f64).map(|s| s * 1000.0);
            (r, true, ms)
        }
        _ => return None,
    };
    // Unwrap the profiler's own single-child wrappers.
    while root.children.len() == 1
        && matches!(
            root.node_type.as_str(),
            "QUERY" | "QUERY PLAN" | "RESULT_COLLECTOR" | "EXECUTE" | "EXPLAIN_ANALYZE"
        )
    {
        root = root.children.remove(0);
    }
    Some(Plan {
        root,
        planning_ms: None,
        execution_ms: total_ms,
        costs: false,
        widths: false,
        note: Some(if analyzed {
            "DuckDB EXPLAIN ANALYZE: rows and time per operator, no costs".into()
        } else {
            "DuckDB EXPLAIN: operators with estimated rows, no costs".into()
        }),
        raw: json.to_owned(),
        raw_label: "Copy JSON",
    })
}

pub fn from_page(page: &crate::model::Page) -> Option<Plan> {
    let first = page.columns.first()?;
    if page.columns.len() == 1 && first.name == "QUERY PLAN" && page.rows.len() == 1 {
        let json = page.rows.text(0, 0)?;
        return parse(&json);
    }
    if page.columns.len() == 1 && first.name == "EXPLAIN" && page.rows.len() == 1 {
        let cell = page.rows.text(0, 0)?;
        let cell = cell.as_ref();
        return if cell.trim_start().starts_with('{') {
            parse_mysql_json(cell)
        } else {
            parse_mysql_tree(cell)
        };
    }
    let names: Vec<&str> = page.columns.iter().map(|c| c.name.as_str()).collect();
    if names == ["explain_key", "explain_value"] && page.rows.len() == 1 {
        return parse_duckdb_json(&page.rows.text(0, 1)?);
    }
    if names == ["id", "parent", "notused", "detail"] {
        let rows: Vec<(i64, i64, String)> = page
            .rows
            .iter()
            .filter_map(|r| {
                let n = |i: usize| r.get(i)?.parse::<i64>().ok();
                Some((n(0)?, n(1)?, r.get(3).unwrap_or_default().into_owned()))
            })
            .collect();
        return parse_sqlite(&rows);
    }
    None
}

/// `explain (…) select …` → `select …` (for the plan tab's title); also
/// SQLite's `explain query plan …` and MySQL's `explain format=json …`.
pub fn strip_explain(sql: &str) -> &str {
    let lower = sql.to_ascii_lowercase();
    for prefix in [
        "explain query plan ",
        "explain format=json ",
        "explain analyze ",
    ] {
        if lower.starts_with(prefix) {
            return sql[prefix.len()..].trim();
        }
    }
    sql.split_once(')')
        .map(|(_, rest)| rest.trim())
        .unwrap_or(sql)
}

impl Plan {
    /// X9: the engine's estimate of the rows the statement returns, for the
    /// "export N rows?" question. PostgreSQL: the root's Plan Rows. MySQL
    /// JSON: a nested loop multiplies its tables' rows per scan. `None` when
    /// the engine gives no estimate (SQLite).
    pub fn estimated_rows(&self) -> Option<u64> {
        fn est(n: &PlanNode) -> Option<f64> {
            if n.plan_rows > 0.0 {
                return Some(n.plan_rows);
            }
            let kids: Vec<f64> = n.children.iter().filter_map(est).collect();
            if kids.is_empty() {
                None
            } else if n.node_type.starts_with("Nested loop") {
                Some(kids.iter().product())
            } else {
                kids.into_iter().reduce(f64::max)
            }
        }
        if !self.costs {
            return None;
        }
        est(&self.root).map(|r| r.round() as u64)
    }
}

impl PlanNode {
    /// `Seq Scan on menu m` / `Hash Join (Inner join)` — one-line label.
    pub fn label(&self) -> String {
        if self.detail.is_empty() {
            self.node_type.clone()
        } else if self.detail.starts_with("using ") || self.detail.ends_with(" join") {
            format!("{} ({})", self.node_type, self.detail)
        } else {
            format!("{} on {}", self.node_type, self.detail)
        }
    }

    /// Nodes in pre-order with their depth, for a flat list.
    pub fn flatten(&self) -> Vec<(usize, &PlanNode)> {
        fn walk<'a>(n: &'a PlanNode, d: usize, out: &mut Vec<(usize, &'a PlanNode)>) {
            out.push((d, n));
            for c in &n.children {
                walk(c, d + 1, out);
            }
        }
        let mut out = Vec::new();
        walk(self, 0, &mut out);
        out
    }

    /// Cost of this node without its children (what the node itself adds).
    pub fn own_cost(&self) -> f64 {
        let kids: f64 = self.children.iter().map(|c| c.total_cost).sum();
        (self.total_cost - kids).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_plan_rows_with_a_parent_cycle_end_quickly() {
        let r = |id, p| (id, p, "SCAN t".to_owned());
        // 1 -> 2 -> 1 used to recurse until the stack overflowed.
        let plan = parse_sqlite(&[r(1, 0), r(2, 1), r(1, 2)]).expect("plan");
        assert_eq!(plan.root.children.len(), 1);
        // Repeated (id, parent) pairs used to double the tree per level.
        let mut rows = vec![r(1, 0)];
        for k in 1..40 {
            rows.push(r(k + 1, k));
            rows.push(r(k + 1, k));
        }
        let t = std::time::Instant::now();
        assert!(parse_sqlite(&rows).is_some());
        assert!(t.elapsed().as_secs() < 1);
        // A chain deeper than the cap is not a plan.
        let deep: Vec<_> = (1..200).map(|k| r(k, k - 1)).collect();
        assert!(parse_sqlite(&deep).is_none());
    }

    const SAMPLE: &str = r#"[{"Plan":{"Node Type":"Hash Join","Join Type":"Inner","Startup Cost":80.5,"Total Cost":420.0,"Plan Rows":12000,"Plan Width":40,"Hash Cond":"(o.menu_id = m.id)","Plans":[{"Node Type":"Seq Scan","Relation Name":"orders","Alias":"o","Startup Cost":0.0,"Total Cost":200.0,"Plan Rows":12000,"Plan Width":24,"Filter":"(qty > 1)","Rows Removed by Filter":30},{"Node Type":"Hash","Startup Cost":60.0,"Total Cost":60.0,"Plan Rows":2500,"Plan Width":20,"Plans":[{"Node Type":"Index Scan","Relation Name":"menu","Alias":"m","Index Name":"menu_pkey","Startup Cost":0.0,"Total Cost":60.0,"Plan Rows":2500,"Plan Width":20}]}]},"Planning Time":0.3,"Execution Time":5.1}]"#;

    #[test]
    fn parses_tree_labels_and_extras() {
        let p = parse(SAMPLE).expect("plan");
        assert_eq!(p.root.label(), "Hash Join (Inner join)");
        assert_eq!(p.root.children.len(), 2);
        assert_eq!(p.root.children[0].label(), "Seq Scan on orders o");
        assert_eq!(
            p.root.children[0].extras[0],
            ("Filter".into(), "(qty > 1)".into())
        );
        let idx = &p.root.children[1].children[0];
        assert_eq!(idx.label(), "Index Scan on menu m · using menu_pkey");
        assert_eq!(p.root.flatten().len(), 4);
        assert_eq!(p.execution_ms, Some(5.1));
        assert!((p.root.own_cost() - 160.0).abs() < 1e-9);
        assert_eq!(p.estimated_rows(), Some(12000));
    }

    #[test]
    fn sqlite_query_plan_becomes_a_tree() {
        let rows = vec![
            (3, 0, "SCAN o".to_owned()),
            (
                5,
                0,
                "SEARCH m USING INTEGER PRIMARY KEY (rowid=?)".to_owned(),
            ),
            (8, 0, "USE TEMP B-TREE FOR ORDER BY".to_owned()),
        ];
        let p = parse_sqlite(&rows).expect("plan");
        assert_eq!(p.root.label(), "QUERY PLAN");
        assert_eq!(p.root.children.len(), 3);
        assert!(p.root.children[0].full_scan);
        assert!(!p.root.children[1].full_scan);
        assert!(!p.costs);
        assert_eq!(p.estimated_rows(), None, "SQLite gives no estimate");
        // Nested: a correlated subquery under its parent step.
        let rows = vec![
            (2, 0, "SCAN t".into()),
            (4, 2, "CORRELATED SCALAR SUBQUERY 1".into()),
        ];
        let p = parse_sqlite(&rows).expect("plan");
        assert_eq!(p.root.label(), "SCAN t");
        assert_eq!(p.root.children[0].label(), "CORRELATED SCALAR SUBQUERY 1");
        assert_eq!(strip_explain("EXPLAIN QUERY PLAN select 1"), "select 1");
        assert_eq!(strip_explain("explain (format json) select 1"), "select 1");
    }

    #[test]
    fn mysql_json_plan_becomes_a_tree() {
        let json = r#"{"query_block": {"select_id": 1, "cost_info": {"query_cost": "41.25"},
          "ordering_operation": {"using_filesort": true,
            "nested_loop": [
              {"table": {"table_name": "o", "access_type": "ALL", "rows_examined_per_scan": 400,
                 "cost_info": {"read_cost": "1.00", "prefix_cost": "41.00"},
                 "attached_condition": "(`breakfast`.`o`.`status` = 'paid')"}},
              {"table": {"table_name": "c", "access_type": "eq_ref", "key": "PRIMARY",
                 "rows_examined_per_scan": 1, "cost_info": {"prefix_cost": "41.25"}}}
            ]}}}"#;
        let p = parse_mysql_json(json).expect("plan");
        assert_eq!(p.root.label(), "Query block #1");
        assert_eq!(p.root.total_cost, 41.25);
        let sort = &p.root.children[0];
        assert_eq!(sort.node_type, "Sort (filesort)");
        let lp = &sort.children[0];
        assert_eq!(lp.node_type, "Nested loop");
        assert_eq!(lp.children.len(), 2);
        assert!(lp.children[0].full_scan);
        assert_eq!(lp.children[0].plan_rows, 400.0);
        assert_eq!(lp.children[0].extras[0].0, "Filter");
        assert_eq!(
            lp.children[1].label(),
            "Unique key lookup on c · using PRIMARY"
        );
        assert!(!lp.children[1].full_scan);
        // 400 rows of o, one c per o.
        assert_eq!(p.estimated_rows(), Some(400));
    }

    #[test]
    fn mysql_analyze_tree_nests_by_indent() {
        let text = "-> Nested loop inner join  (cost=181 rows=400) (actual time=0.1..1.9 rows=400 loops=1)\n    -> Table scan on o  (cost=41 rows=400) (actual time=0.05..0.4 rows=400 loops=1)\n    -> Single-row index lookup on c using PRIMARY (id=o.customer_id)  (cost=0.25 rows=1) (actual time=0.002..0.002 rows=1 loops=400)\n";
        let p = parse_mysql_tree(text).expect("plan");
        assert_eq!(p.root.node_type, "Nested loop inner join");
        assert_eq!(p.root.total_cost, 181.0);
        assert_eq!(p.root.actual_rows, Some(400.0));
        assert_eq!(p.root.actual_ms, Some(1.9));
        assert_eq!(p.root.children.len(), 2);
        assert!(p.root.children[0].full_scan);
        assert_eq!(p.root.children[1].loops, Some(400.0));
    }

    #[test]
    fn plain_text_plan_is_none() {
        assert!(parse("Seq Scan on menu  (cost=0.00..45.00 rows=2500 width=20)").is_none());
    }

    #[test]
    fn duckdb_json_plans() {
        let plain = r#"[{"name": "PROJECTION", "children": [{"name": "SEQ_SCAN", "children": [],
            "extra_info": {"Table": "memory.main.t", "Type": "Sequential Scan",
            "Projections": ["n", "id"], "Filters": "(n > 5)", "Estimated Cardinality": "20"}}],
            "extra_info": {"Projections": ["id"], "Estimated Cardinality": "20"}}]"#;
        let p = parse_duckdb_json(plain).expect("plan");
        assert_eq!(p.root.node_type, "PROJECTION");
        let scan = &p.root.children[0];
        assert_eq!(scan.detail, "memory.main.t");
        assert_eq!(scan.plan_rows, 20.0);
        assert!(scan.full_scan);
        assert!(
            scan.extras
                .iter()
                .any(|(k, v)| k == "Filters" && v == "(n > 5)")
        );
        let analyzed = r#"{"latency": 0.002, "children": [{"name": "RESULT_COLLECTOR", "timing": 0.0,
            "children": [{"name": "EXPLAIN_ANALYZE", "children": [{"name": "UNGROUPED_AGGREGATE",
            "operator_cardinality": 1, "operator_timing": 0.00001, "extra_info": {},
            "children": [{"name": "SEQ_SCAN", "operator_cardinality": 94, "operator_timing": 0.00003,
            "extra_info": {"Table": "memory.main.t"}, "children": []}]}]}]}]}"#;
        let p = parse_duckdb_json(analyzed).expect("analyzed plan");
        assert_eq!(p.root.node_type, "UNGROUPED_AGGREGATE");
        assert_eq!(p.root.children[0].actual_rows, Some(94.0));
        assert_eq!(p.execution_ms, Some(2.0));
    }
}
