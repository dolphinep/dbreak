//! X13: the explorer tree's model, without egui: a stable key per node, the
//! open / closed state, the one selected node.
//!
//! The explorer draws its rows itself (`sources::tree_row`): a click on a
//! row selects it, only the chevron opens or closes it, and a double-click
//! opens a table (or toggles any other node).

use std::collections::BTreeMap;

/// One node of the explorer, as a key that stays the same between frames
/// (and runs: X13 keeps the open nodes in `layout.json`).
///
/// Source ids are `DataSource::id`; a database of a server source (X12) is
/// a source of its own with the id `<server>/<db>` below its database row.
#[derive(
    Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub(in crate::app) enum NodeKey {
    /// A data source root.
    Source(String),
    /// X12: database `.1` of server source `.0`, open or not (one key
    /// before and after its run-time source exists).
    Database(String, String),
    /// Source id, schema.
    Schema(String, String),
    /// Source id, schema, table or view.
    Table(String, String, String),
    /// A group row: under a table (`columns`, `keys`, `indexes`) or under a
    /// schema (`table` empty: `routines`, `sequences`, `triggers`).
    Folder {
        source: String,
        schema: String,
        table: String,
        folder: String,
    },
    /// A column of a table.
    Column {
        source: String,
        schema: String,
        table: String,
        column: String,
    },
    /// A key, index, routine, sequence or trigger in a folder.
    Item {
        source: String,
        schema: String,
        table: String,
        folder: String,
        name: String,
    },
}

impl NodeKey {
    /// A folder under a table (`table` = "" for one under a schema).
    pub fn folder(source: &str, schema: &str, table: &str, folder: &str) -> Self {
        Self::Folder {
            source: source.to_owned(),
            schema: schema.to_owned(),
            table: table.to_owned(),
            folder: folder.to_owned(),
        }
    }
}

/// The explorer's state: what is open, what is selected.
#[derive(Default, Debug)]
pub(in crate::app) struct ExplorerTree {
    /// Nodes opened (true) or closed (false) by hand; the others use the
    /// default their row gives ([`Self::is_open`]).
    open: BTreeMap<NodeKey, bool>,
    /// The selected node (at most one).
    pub sel: Option<NodeKey>,
}

impl ExplorerTree {
    /// Whether `key` is open; `default` when nobody opened or closed it.
    pub fn is_open(&self, key: &NodeKey, default: bool) -> bool {
        self.open.get(key).copied().unwrap_or(default)
    }

    pub fn set_open(&mut self, key: NodeKey, open: bool) {
        self.open.insert(key, open);
    }

    /// X13: a table opened anywhere (explorer, Go to anything, ERD,
    /// Structure, Find) becomes the selection, so the explorer's Refresh
    /// acts on it.
    pub fn opened_table(&mut self, source: &str, schema: &str, name: &str) {
        self.sel = Some(NodeKey::Table(
            source.to_owned(),
            schema.to_owned(),
            name.to_owned(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(t: &str) -> NodeKey {
        NodeKey::Table("pg".into(), "public".into(), t.into())
    }

    #[test]
    fn nodes_use_their_default_until_opened_or_closed_by_hand() {
        let mut t = ExplorerTree::default();
        let k = NodeKey::Schema("pg".into(), "public".into());
        assert!(t.is_open(&k, true));
        assert!(!t.is_open(&k, false));
        t.set_open(k.clone(), false);
        assert!(!t.is_open(&k, true));
        t.set_open(k.clone(), true);
        assert!(t.is_open(&k, false));
    }

    #[test]
    fn opening_a_table_selects_it_and_replaces_the_selection() {
        let mut t = ExplorerTree {
            sel: Some(NodeKey::Source("pg".into())),
            ..Default::default()
        };
        t.opened_table("pg", "public", "menu");
        assert_eq!(t.sel, Some(table("menu")));
        t.opened_table("pg", "public", "orders");
        assert_eq!(t.sel, Some(table("orders")));
    }
}
