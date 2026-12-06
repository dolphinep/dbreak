//! X9 (4): the semantic layer: `semantics.toml` in the workspace folder,
//! descriptions the AI assistant gets with the schema. They override the
//! database's own comments (PostgreSQL `COMMENT ON`, MySQL
//! `table_comment` / `column_comment`, DuckDB `comment`).
//!
//! ```toml
//! [glossary]
//! AOV = "average order value: revenue / paid orders"
//!
//! [table."shop.orders"]
//! description = "One row per checkout."
//! columns.status = "new → paid → shipped; cancelled when never paid"
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FILE: &str = "semantics.toml";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableSemantics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Column name → description.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub columns: BTreeMap<String, String>,
}

impl TableSemantics {
    pub fn is_empty(&self) -> bool {
        self.description
            .as_deref()
            .is_none_or(|d| d.trim().is_empty())
            && self.columns.values().all(|v| v.trim().is_empty())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticsFile {
    /// Term → meaning.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub glossary: BTreeMap<String, String>,
    /// `schema.table` → descriptions.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub table: BTreeMap<String, TableSemantics>,
}

impl SemanticsFile {
    pub fn path(ws_dir: &Path) -> PathBuf {
        ws_dir.join(FILE)
    }

    pub fn from_toml(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    /// The workspace's file; missing = empty. A broken file is an error
    /// (shown, and never overwritten by a save from this session).
    pub fn load(ws_dir: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(Self::path(ws_dir)) {
            Ok(t) => Self::from_toml(&t).map_err(|e| format!("{FILE}: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{FILE}: {e}")),
        }
    }

    /// Write through a `.partial` file and a rename.
    pub fn save(&self, ws_dir: &Path) -> Result<(), String> {
        let path = Self::path(ws_dir);
        let tmp = ws_dir.join(format!(".{FILE}.partial"));
        std::fs::write(&tmp, self.to_toml()).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }

    /// Set one table's descriptions (blank values are removed).
    pub fn set_table(&mut self, key: &str, mut t: TableSemantics) {
        t.description = t
            .description
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty());
        t.columns.retain(|_, v| {
            *v = v.trim().to_owned();
            !v.is_empty()
        });
        if t.is_empty() {
            self.table.remove(key);
        } else {
            self.table.insert(key.to_owned(), t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_documented_shape_and_round_trips() {
        let f = SemanticsFile::from_toml(
            r#"
[glossary]
AOV = "average order value"

[table."shop.orders"]
description = "One row per checkout."
columns.status = "new, paid, shipped, cancelled"
"#,
        )
        .unwrap();
        let t = &f.table["shop.orders"];
        assert_eq!(t.description.as_deref(), Some("One row per checkout."));
        assert_eq!(t.columns["status"], "new, paid, shipped, cancelled");
        assert_eq!(f.glossary["AOV"], "average order value");
        assert_eq!(SemanticsFile::from_toml(&f.to_toml()).unwrap(), f);
        assert_eq!(SemanticsFile::default().to_toml().trim(), "");
    }

    #[test]
    fn save_and_load_in_a_folder() {
        let dir = std::env::temp_dir().join(format!("dbreak-sem-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(SemanticsFile::load(&dir).unwrap(), SemanticsFile::default());
        let mut f = SemanticsFile::default();
        f.set_table(
            "shop.orders",
            TableSemantics {
                description: Some("  checkouts ".into()),
                columns: [
                    ("status".to_owned(), "lifecycle".to_owned()),
                    ("x".to_owned(), " ".to_owned()),
                ]
                .into(),
            },
        );
        assert_eq!(
            f.table["shop.orders"].description.as_deref(),
            Some("checkouts")
        );
        assert!(!f.table["shop.orders"].columns.contains_key("x"));
        f.save(&dir).unwrap();
        assert_eq!(SemanticsFile::load(&dir).unwrap(), f);
        // Blank everything: the table entry goes away.
        f.set_table("shop.orders", TableSemantics::default());
        assert!(f.table.is_empty());
        std::fs::write(dir.join(FILE), "[table\nbroken").unwrap();
        assert!(SemanticsFile::load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
