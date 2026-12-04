//! Execution plan model: parse the JSON that `EXPLAIN (FORMAT JSON)` returns
//! into a tree of nodes the UI can draw (DataGrip's plan tab shows the same
//! tree: node type, relation, cost, estimated / actual rows).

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
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub root: PlanNode,
    pub planning_ms: Option<f64>,
    pub execution_ms: Option<f64>,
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
    })
}

/// A plan drawn from a result page, if the page is one: PostgreSQL's single
/// `QUERY PLAN` cell in JSON.
pub fn from_page(page: &crate::driver::Page) -> Option<Plan> {
    let first = page.columns.first()?;
    if page.columns.len() == 1 && first.name == "QUERY PLAN" && page.rows.len() == 1 {
        let json = page.rows[0].first()?.as_deref()?;
        return parse(json);
    }
    None
}

/// `explain (…) select …` → `select …` (for the plan tab's title).
pub fn strip_explain(sql: &str) -> &str {
    sql.split_once(')')
        .map(|(_, rest)| rest.trim())
        .unwrap_or(sql)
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
    }

    #[test]
    fn plain_text_plan_is_none() {
        assert!(parse("Seq Scan on menu  (cost=0.00..45.00 rows=2500 width=20)").is_none());
    }
}
