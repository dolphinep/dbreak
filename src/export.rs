//! Export a result page as CSV or JSON text (clipboard or file).

use crate::db::Page;

/// RFC 4180-style CSV: header row, `"` doubled, fields quoted when needed,
/// NULL as an empty field (an empty string is quoted `""` to stay distinct).
pub fn csv(page: &Page) -> String {
    let mut out = String::new();
    let header: Vec<String> = page.columns.iter().map(|c| quote(&c.name)).collect();
    out.push_str(&header.join(","));
    out.push('\n');
    for row in &page.rows {
        let fields: Vec<String> = row
            .iter()
            .map(|c| match c {
                None => String::new(),
                Some(v) if v.is_empty() => "\"\"".into(),
                Some(v) => quote(v),
            })
            .collect();
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

fn quote(v: &str) -> String {
    if v.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_owned()
    }
}

/// JSON array of objects; numbers and booleans are emitted bare, NULL as
/// `null`, everything else as a string (values arrive in text format).
pub fn json(page: &Page) -> String {
    let rows: Vec<serde_json::Value> = page
        .rows
        .iter()
        .map(|row| {
            let obj: serde_json::Map<String, serde_json::Value> = page
                .columns
                .iter()
                .zip(row)
                .map(|(c, v)| (c.name.clone(), cell(v.as_deref(), &c.type_name)))
                .collect();
            serde_json::Value::Object(obj)
        })
        .collect();
    serde_json::to_string_pretty(&rows).unwrap_or_default()
}

fn cell(v: Option<&str>, type_name: &str) -> serde_json::Value {
    let Some(v) = v else {
        return serde_json::Value::Null;
    };
    match type_name {
        "int2" | "int4" | "int8" | "oid" => v
            .parse::<i64>()
            .ok()
            .map(serde_json::Value::from)
            .unwrap_or_else(|| serde_json::Value::String(v.to_owned())),
        "numeric" | "float4" | "float8" => v
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(v.to_owned())),
        "bool" => serde_json::Value::Bool(v == "t" || v == "true"),
        "json" | "jsonb" => {
            serde_json::from_str(v).unwrap_or_else(|_| serde_json::Value::String(v.to_owned()))
        }
        _ => serde_json::Value::String(v.to_owned()),
    }
}

/// Where "Save" puts files: `~/Downloads/<name>-<timestamp>.<ext>`.
pub fn save(name: &str, ext: &str, body: &str) -> std::io::Result<std::path::PathBuf> {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_default();
    let dir = home.join("Downloads");
    std::fs::create_dir_all(&dir)?;
    let safe: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .take(40)
        .collect();
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let path = dir.join(format!("{safe}-{stamp}.{ext}"));
    std::fs::write(&path, body)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Column;

    fn page() -> Page {
        Page {
            columns: vec![
                Column {
                    name: "id".into(),
                    type_name: "int4".into(),
                },
                Column {
                    name: "name".into(),
                    type_name: "text".into(),
                },
                Column {
                    name: "tags".into(),
                    type_name: "jsonb".into(),
                },
            ],
            rows: vec![
                vec![
                    Some("1".into()),
                    Some("a,b".into()),
                    Some("{\"n\":1}".into()),
                ],
                vec![Some("2".into()), None, Some("".into())],
            ],
            offset: 0,
            page_size: 500,
            total: 2,
            precise: true,
        }
    }

    #[test]
    fn csv_quotes_commas_and_keeps_null_distinct_from_empty() {
        let c = csv(&page());
        assert_eq!(c, "id,name,tags\n1,\"a,b\",\"{\"\"n\"\":1}\"\n2,,\"\"\n");
    }

    #[test]
    fn json_types_numbers_nulls_and_nested_json() {
        let j = json(&page());
        assert!(j.contains("\"id\": 1,"));
        assert!(j.contains("\"name\": null"));
        assert!(j.contains("\"n\": 1"));
    }
}
