//! X13: the explorer tree's model, without egui: a stable key per node, the
//! open / closed state, the one selected node, and keyboard navigation over
//! the rows drawn in the last frame ([`VisRow`], built while drawing), and
//! what of it is kept in `layout.json` between runs ([`SavedTree`]).
//!
//! The explorer draws its rows itself (`sources::tree_row`): a click on a
//! row selects it, only the chevron opens or closes it, and a double-click
//! opens a table (or toggles any other node).

use std::collections::{BTreeMap, BTreeSet};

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
    /// X18: a folder of data sources (one level, named by the user).
    SourceFolder(String),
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
    /// The table this node is or belongs to (a table, its folders,
    /// columns, keys and indexes): (source, schema, table).
    pub fn table(&self) -> Option<(&str, &str, &str)> {
        match self {
            Self::Table(s, sc, t) => Some((s, sc, t)),
            Self::Folder {
                source,
                schema,
                table,
                ..
            }
            | Self::Column {
                source,
                schema,
                table,
                ..
            }
            | Self::Item {
                source,
                schema,
                table,
                ..
            } if !table.is_empty() => Some((source, schema, table)),
            _ => None,
        }
    }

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

/// One row as drawn, top to bottom (the tree's flat, visible order).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct VisRow {
    pub key: NodeKey,
    /// 0 = a source root.
    pub depth: usize,
    /// `None` for a leaf (no chevron), else whether it is open.
    pub open: Option<bool>,
}

/// A navigation key in the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum Move {
    Up,
    Down,
    /// Close an open node, else go to the parent.
    Left,
    /// Open a closed node, else go to its first child.
    Right,
    Home,
    End,
}

/// What a [`Move`] does to the rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum Step {
    /// Select this row.
    Select(usize),
    /// Open (true) or close this row.
    SetOpen(usize, bool),
    /// Nothing to do (an edge, a leaf, no rows).
    Stay,
}

/// The parent of row `i`: the nearest row above with a smaller depth.
pub(in crate::app) fn parent(rows: &[VisRow], i: usize) -> Option<usize> {
    let d = rows.get(i)?.depth;
    rows[..i].iter().rposition(|r| r.depth < d)
}

/// The first child of row `i` (the next row, when it is deeper).
pub(in crate::app) fn first_child(rows: &[VisRow], i: usize) -> Option<usize> {
    let d = rows.get(i)?.depth;
    rows.get(i + 1).filter(|r| r.depth > d).map(|_| i + 1)
}

/// What `mv` does from the selected row `cur` (`None`: nothing selected,
/// or the selection is not drawn: Up / Down start at an end).
pub(in crate::app) fn step(rows: &[VisRow], cur: Option<usize>, mv: Move) -> Step {
    let Some(last) = rows.len().checked_sub(1) else {
        return Step::Stay;
    };
    let Some(i) = cur.filter(|&i| i <= last) else {
        return match mv {
            Move::Up | Move::End => Step::Select(last),
            _ => Step::Select(0),
        };
    };
    match mv {
        Move::Up => Step::Select(i.saturating_sub(1)),
        Move::Down => Step::Select((i + 1).min(last)),
        Move::Home => Step::Select(0),
        Move::End => Step::Select(last),
        Move::Right => match rows[i].open {
            Some(false) => Step::SetOpen(i, true),
            Some(true) => first_child(rows, i).map_or(Step::Stay, Step::Select),
            None => Step::Stay,
        },
        Move::Left => match rows[i].open {
            Some(true) => Step::SetOpen(i, false),
            _ => parent(rows, i).map_or(Step::Stay, Step::Select),
        },
    }
}

/// X13: the tree in `layout.json`, under the key `explorer` (an object the
/// dock state does not know, so a version before X13 loads the file and
/// drops it). Every field is optional; keys this version cannot read (a
/// newer node kind) are skipped one by one.
#[derive(Clone, Default, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(in crate::app) struct SavedTree {
    /// Nodes opened by hand.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_keys"
    )]
    pub open: Vec<NodeKey>,
    /// Nodes closed by hand (ones open by default: the `public` schema).
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_keys"
    )]
    pub closed: Vec<NodeKey>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_key"
    )]
    pub selected: Option<NodeKey>,
    /// Follow the active tab.
    #[serde(default, skip_serializing_if = "is_false")]
    pub locate: bool,
    /// Collapse all was the last word on the nodes open by default.
    #[serde(default, skip_serializing_if = "is_false")]
    pub collapsed: bool,
    /// X15 (B2): the explorer panel is folded to its rail (`collapsed`
    /// above is the tree's Collapse all).
    #[serde(default, skip_serializing_if = "is_false")]
    pub rail: bool,
    /// The panel width the user dragged the explorer's edge to; missing =
    /// the width follows the tree ([`fit_width`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn lenient_keys<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<NodeKey>, D::Error> {
    let raw: Vec<serde_json::Value> = serde::Deserialize::deserialize(d)?;
    Ok(raw
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect())
}

fn lenient_key<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<NodeKey>, D::Error> {
    let raw: Option<serde_json::Value> = serde::Deserialize::deserialize(d)?;
    Ok(raw.and_then(|v| serde_json::from_value(v).ok()))
}

impl SavedTree {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl NodeKey {
    /// The source id this node lives under (a database's: its server's;
    /// X18: a source folder's: its name).
    pub fn root_source(&self) -> &str {
        let id = match self {
            Self::SourceFolder(name) => return name,
            Self::Source(id)
            | Self::Database(id, _)
            | Self::Schema(id, _)
            | Self::Table(id, ..) => id,
            Self::Folder { source, .. }
            | Self::Column { source, .. }
            | Self::Item { source, .. } => source,
        };
        crate::workspace::split_child_id(id).map_or(id.as_str(), |(parent, _)| parent)
    }

    /// Leaves (columns, keys, routines…) have no open state to keep.
    fn opens(&self) -> bool {
        !matches!(self, Self::Column { .. } | Self::Item { .. })
    }
}

/// How many frames a scroll request waits for its row to be drawn (a
/// path just opened draws the row a frame later).
const SCROLL_FRAMES: u8 = 4;

/// X13: what Refresh (⌘R / F5, the menus) reloads for a node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct Refresh {
    /// The source whose schema reloads (a server source: its databases).
    pub source: String,
    /// X12: a database row: its server, reloaded instead while the database
    /// is not open (no source of its own yet).
    pub server: Option<String>,
    /// A table (or a node of it): every open tab of it reloads its page too.
    pub table: Option<(String, String)>,
}

/// What refreshing `key` reloads.
pub(in crate::app) fn refresh_of(key: &NodeKey) -> Refresh {
    let plain = |source: &str| Refresh {
        source: source.to_owned(),
        server: None,
        table: None,
    };
    if let Some((source, schema, table)) = key.table() {
        return Refresh {
            table: Some((schema.to_owned(), table.to_owned())),
            ..plain(source)
        };
    }
    match key {
        NodeKey::Database(server, db) => Refresh {
            server: Some(server.clone()),
            ..plain(&crate::workspace::child_id(server, db))
        },
        // X18: a folder reloads nothing.
        NodeKey::SourceFolder(_) => plain(""),
        NodeKey::Source(source)
        | NodeKey::Schema(source, _)
        | NodeKey::Table(source, ..)
        | NodeKey::Folder { source, .. }
        | NodeKey::Column { source, .. }
        | NodeKey::Item { source, .. } => plain(source),
    }
}

/// The explorer's state: what is open, what is selected.
#[derive(Default, Debug)]
pub(in crate::app) struct ExplorerTree {
    /// Nodes opened (true) or closed (false) by hand; the others use the
    /// default their row gives ([`Self::is_open`]).
    open: BTreeMap<NodeKey, bool>,
    /// After Collapse all: the nodes that start open (env sources, the
    /// `public` schema, a table's columns) start closed too.
    defaults_off: bool,
    /// Follow the active tab: every tab change selects its table.
    pub locate: bool,
    /// The table last selected by following the active tab.
    pub followed: Option<NodeKey>,
    /// Open sources that show a Connect row instead of connecting: opened
    /// by a restored layout (nothing connects at start) or disconnected
    /// by hand. Opening, double-clicking or connecting one releases it.
    held: BTreeSet<String>,
    /// The selected node (at most one).
    pub sel: Option<NodeKey>,
    /// The rows drawn in the last frame, top to bottom.
    pub rows: Vec<VisRow>,
    /// Bring this row into view when it is drawn (centred = true), for a
    /// few frames at most.
    scroll_to: Option<(NodeKey, bool, u8)>,
    /// X15 (B2): the panel is folded to a rail of buttons (⌘1).
    pub rail: bool,
    /// The widest row drawn last frame (chevron, icon, name, badges and
    /// hints at full length), from the left of the rows.
    pub content_w: f32,
    /// The panel width while it follows the tree ([`fit_width`]; 0 = not
    /// measured yet).
    pub fit_w: f32,
    /// The panel width the user dragged its edge to; `None` = follow the
    /// tree (a double-click on the edge goes back to that).
    pub user_w: Option<f32>,
    /// The side panel as drawn last frame: its outer width and right edge.
    pub panel_w: f32,
    pub panel_right: f32,
}

/// Narrowest explorer panel (outer width): the header's title and its ⋯
/// menu with the fold button still fit at the last header level.
pub(in crate::app) const EXPLORER_MIN_W: f32 = 180.0;
/// Widest the explorer opens by itself (the old fixed width); the user can
/// drag it wider.
pub(in crate::app) const EXPLORER_FIT_MAX_W: f32 = 270.0;
/// Fitted widths go in steps of this many pixels, so a badge or a digit
/// more does not move the panel's edge.
const FIT_STEP: f32 = 10.0;

/// The outer panel width that shows rows `content` wide (`pad` = the
/// panel's frame margins and some air on the right), rounded up to a
/// [`FIT_STEP`] and clamped to [`EXPLORER_MIN_W`]..=[`EXPLORER_FIT_MAX_W`].
pub(in crate::app) fn fit_width(content: f32, pad: f32) -> f32 {
    (((content + pad) / FIT_STEP).ceil() * FIT_STEP).clamp(EXPLORER_MIN_W, EXPLORER_FIT_MAX_W)
}

/// The next width of a panel that follows its tree: it grows at once (a
/// row must not be cut), and shrinks only when `may_shrink` (the visible
/// rows changed: something closed, a source went), so it never breathes
/// with a spinner or a hint that comes and goes. `cur` 0 = first frame.
pub(in crate::app) fn next_fit(cur: f32, want: f32, may_shrink: bool) -> f32 {
    if cur <= 0.0 || want > cur || may_shrink {
        want
    } else {
        cur
    }
}

impl ExplorerTree {
    /// Whether `key` is open; `default` when nobody opened or closed it.
    pub fn is_open(&self, key: &NodeKey, default: bool) -> bool {
        self.open
            .get(key)
            .copied()
            .unwrap_or(default && !self.defaults_off)
    }

    /// Close every node (Collapse all); the selection stays.
    pub fn collapse_all(&mut self) {
        self.open.clear();
        self.defaults_off = true;
    }

    pub fn set_open(&mut self, key: NodeKey, open: bool) {
        if open && let NodeKey::Source(id) = &key {
            self.held.remove(id);
        }
        self.open.insert(key, open);
    }

    /// Source `id` waits for a click before it connects.
    pub fn is_held(&self, id: &str) -> bool {
        self.held.contains(id)
    }

    pub fn hold(&mut self, id: &str) {
        self.held.insert(id.to_owned());
    }

    pub fn release(&mut self, id: &str) {
        self.held.remove(id);
    }

    /// What `layout.json` keeps: nodes of sources `keep` says still exist.
    pub fn saved(&self, keep: impl Fn(&str) -> bool) -> SavedTree {
        let mut out = SavedTree {
            locate: self.locate,
            collapsed: self.defaults_off,
            rail: self.rail,
            width: self.user_w,
            selected: self.sel.clone().filter(|k| keep(k.root_source())),
            ..Default::default()
        };
        for (k, open) in &self.open {
            if k.opens() && keep(k.root_source()) {
                if *open {
                    out.open.push(k.clone());
                } else {
                    out.closed.push(k.clone());
                }
            }
        }
        out
    }

    /// The tree as a run before left it; open sources wait for a click
    /// (nothing connects at start).
    pub fn restore(&mut self, saved: SavedTree) {
        for k in saved.open {
            if let NodeKey::Source(id) = &k {
                self.held.insert(id.clone());
            }
            self.open.insert(k, true);
        }
        for k in saved.closed {
            self.open.insert(k, false);
        }
        self.sel = saved.selected;
        self.locate = saved.locate;
        self.defaults_off = saved.collapsed;
        self.rail = saved.rail;
        self.user_w = saved.width.filter(|w| w.is_finite() && *w > 0.0);
    }

    /// Index of the selected row among the rows drawn last.
    pub fn selected_row(&self) -> Option<usize> {
        let sel = self.sel.as_ref()?;
        self.rows.iter().position(|r| &r.key == sel)
    }

    /// Select `key` and bring its row into view.
    pub fn select_and_show(&mut self, key: NodeKey, centre: bool) {
        self.scroll_to = Some((key.clone(), centre, SCROLL_FRAMES));
        self.sel = Some(key);
    }

    /// Whether row `key` should be scrolled into view now (and how: centred
    /// or just visible); [`Self::scroll_done`] once it was.
    pub fn scroll_request(&self, key: &NodeKey) -> Option<bool> {
        match &self.scroll_to {
            Some((k, centre, _)) if k == key => Some(*centre),
            _ => None,
        }
    }

    /// The row of the scroll request was drawn (and scrolled to).
    pub fn scroll_done(&mut self) {
        self.scroll_to = None;
    }

    /// The scroll request ages by a frame (dropped when its row never came).
    pub fn age_scroll(&mut self) {
        if let Some((_, _, n)) = &mut self.scroll_to {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.scroll_to = None;
            }
        }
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

    fn row(depth: usize, open: Option<bool>, name: &str) -> VisRow {
        VisRow {
            key: NodeKey::Source(name.into()),
            depth,
            open,
        }
    }

    /// pg (open) / public (open) / menu (closed) / orders (leaf) /
    /// shop (closed) / mysql (closed).
    fn sample() -> Vec<VisRow> {
        vec![
            row(0, Some(true), "pg"),
            row(1, Some(true), "public"),
            row(2, Some(false), "menu"),
            row(2, None, "orders"),
            row(1, Some(false), "shop"),
            row(0, Some(false), "mysql"),
        ]
    }

    #[test]
    fn parent_and_first_child_follow_the_depths() {
        let rows = sample();
        assert_eq!(parent(&rows, 0), None);
        assert_eq!(parent(&rows, 1), Some(0));
        assert_eq!(parent(&rows, 3), Some(1));
        assert_eq!(parent(&rows, 4), Some(0));
        assert_eq!(parent(&rows, 5), None);
        assert_eq!(first_child(&rows, 0), Some(1));
        assert_eq!(first_child(&rows, 1), Some(2));
        // Closed or leaf: the next row is a sibling, not a child.
        assert_eq!(first_child(&rows, 2), None);
        assert_eq!(first_child(&rows, 3), None);
        assert_eq!(first_child(&rows, 5), None);
        assert_eq!(parent(&rows, 9), None);
    }

    #[test]
    fn arrow_keys_walk_the_visible_rows() {
        use Move::*;
        let rows = sample();
        let cases: &[(Option<usize>, Move, Step)] = &[
            // Nothing selected: Down / Home start at the top, Up / End at
            // the bottom.
            (None, Down, Step::Select(0)),
            (None, Home, Step::Select(0)),
            (None, Up, Step::Select(5)),
            (None, End, Step::Select(5)),
            (None, Right, Step::Select(0)),
            // A selection that is not drawn any more counts as none.
            (Some(42), Down, Step::Select(0)),
            (Some(0), Up, Step::Select(0)),
            (Some(0), Down, Step::Select(1)),
            (Some(5), Down, Step::Select(5)),
            (Some(4), Up, Step::Select(3)),
            (Some(3), Home, Step::Select(0)),
            (Some(1), End, Step::Select(5)),
            // Right: open a closed node, go into an open one, stay on a leaf.
            (Some(2), Right, Step::SetOpen(2, true)),
            (Some(0), Right, Step::Select(1)),
            (Some(1), Right, Step::Select(2)),
            (Some(3), Right, Step::Stay),
            // Left: close an open node, else go to the parent; a closed
            // root stays.
            (Some(1), Left, Step::SetOpen(1, false)),
            (Some(3), Left, Step::Select(1)),
            (Some(2), Left, Step::Select(1)),
            (Some(4), Left, Step::Select(0)),
            (Some(5), Left, Step::Stay),
        ];
        for (cur, mv, want) in cases {
            assert_eq!(step(&rows, *cur, *mv), *want, "{cur:?} {mv:?}");
        }
        assert_eq!(step(&[], Some(0), Down), Step::Stay);
    }

    #[test]
    fn a_scroll_request_waits_a_few_frames_for_its_row() {
        let mut t = ExplorerTree::default();
        let k = table("menu");
        t.select_and_show(k.clone(), true);
        assert_eq!(t.sel, Some(k.clone()));
        assert_eq!(t.scroll_request(&table("orders")), None);
        assert_eq!(t.scroll_request(&k), Some(true));
        t.scroll_done();
        assert_eq!(t.scroll_request(&k), None, "done once drawn");
        t.select_and_show(k.clone(), false);
        for _ in 0..SCROLL_FRAMES {
            assert_eq!(t.scroll_request(&k), Some(false));
            t.age_scroll();
        }
        assert_eq!(t.scroll_request(&k), None, "dropped when never drawn");
    }

    #[test]
    fn the_selected_row_is_found_among_the_drawn_rows() {
        let mut t = ExplorerTree {
            rows: sample(),
            ..Default::default()
        };
        assert_eq!(t.selected_row(), None);
        t.sel = Some(NodeKey::Source("orders".into()));
        assert_eq!(t.selected_row(), Some(3));
        t.sel = Some(table("hidden"));
        assert_eq!(t.selected_row(), None);
    }

    #[test]
    fn refresh_reloads_the_schema_and_a_tables_open_tabs() {
        let col = NodeKey::Column {
            source: "pg".into(),
            schema: "public".into(),
            table: "menu".into(),
            column: "price".into(),
        };
        let menu = Some(("public".to_owned(), "menu".to_owned()));
        /// Node, source reloaded, server instead, table whose tabs reload.
        type Case<'a> = (NodeKey, &'a str, Option<&'a str>, Option<(String, String)>);
        let cases: Vec<Case> = vec![
            (NodeKey::Source("pg".into()), "pg", None, None),
            (
                NodeKey::Database("srv".into(), "shop".into()),
                "srv/shop",
                Some("srv"),
                None,
            ),
            (
                NodeKey::Schema("pg".into(), "public".into()),
                "pg",
                None,
                None,
            ),
            (table("menu"), "pg", None, menu.clone()),
            (col, "pg", None, menu.clone()),
            (
                NodeKey::folder("pg", "public", "menu", "indexes"),
                "pg",
                None,
                menu.clone(),
            ),
            (
                NodeKey::Item {
                    source: "pg".into(),
                    schema: "public".into(),
                    table: "menu".into(),
                    folder: "keys".into(),
                    name: "menu_pkey".into(),
                },
                "pg",
                None,
                menu,
            ),
            // A routine belongs to its schema, not to a table.
            (
                NodeKey::Item {
                    source: "pg".into(),
                    schema: "public".into(),
                    table: String::new(),
                    folder: "routines".into(),
                    name: "f ()".into(),
                },
                "pg",
                None,
                None,
            ),
            (
                NodeKey::folder("pg", "public", "", "routines"),
                "pg",
                None,
                None,
            ),
            // A table of an opened database of a server source.
            (
                NodeKey::Table("srv/shop".into(), "public".into(), "orders".into()),
                "srv/shop",
                None,
                Some(("public".into(), "orders".into())),
            ),
        ];
        for (key, source, server, tbl) in cases {
            let r = refresh_of(&key);
            assert_eq!(r.source, source, "{key:?}");
            assert_eq!(r.server.as_deref(), server, "{key:?}");
            assert_eq!(r.table, tbl, "{key:?}");
        }
    }

    #[test]
    fn collapse_all_closes_every_node_and_keeps_the_selection() {
        let mut t = ExplorerTree::default();
        let src = NodeKey::Source("pg".into());
        let public = NodeKey::Schema("pg".into(), "public".into());
        t.set_open(src.clone(), true);
        t.set_open(table("menu"), true);
        t.sel = Some(table("menu"));
        t.collapse_all();
        assert!(!t.is_open(&src, false));
        assert!(!t.is_open(&table("menu"), false));
        // Nodes open by default (the public schema) are closed too.
        assert!(!t.is_open(&public, true));
        assert_eq!(t.sel, Some(table("menu")));
        // Opening one by hand works as before.
        t.set_open(src.clone(), true);
        assert!(t.is_open(&src, false));
    }

    #[test]
    fn the_saved_tree_round_trips_and_holds_restored_sources() {
        let mut t = ExplorerTree::default();
        let pg = NodeKey::Source("pg".into());
        let db = NodeKey::Database("srv".into(), "shop".into());
        let public = NodeKey::Schema("pg".into(), "public".into());
        let gone = NodeKey::Source("deleted".into());
        t.set_open(pg.clone(), true);
        t.set_open(db.clone(), true);
        t.set_open(public.clone(), false);
        t.set_open(gone, true);
        t.set_open(table("menu"), true);
        t.sel = Some(table("menu"));
        t.locate = true;
        let keep = |id: &str| id != "deleted";
        let saved = t.saved(keep);
        assert_eq!(saved.open, vec![pg.clone(), db.clone(), table("menu")]);
        assert_eq!(saved.closed, vec![public.clone()]);
        assert_eq!(saved.selected, Some(table("menu")));
        assert!(saved.locate && !saved.collapsed);
        let text = serde_json::to_string(&saved).unwrap();
        let back: SavedTree = serde_json::from_str(&text).unwrap();
        assert_eq!(back, saved);

        let mut r = ExplorerTree::default();
        r.restore(back);
        assert!(r.is_open(&pg, false));
        assert!(r.is_open(&db, false));
        assert!(!r.is_open(&public, true));
        assert_eq!(r.sel, Some(table("menu")));
        assert!(r.locate);
        // A restored open source waits for a click; opening it by hand
        // (or connecting) releases it.
        assert!(r.is_held("pg"));
        r.set_open(pg, true);
        assert!(!r.is_held("pg"));
    }

    #[test]
    fn a_saved_tree_skips_what_it_cannot_read() {
        // Nothing saved: no key at all.
        assert!(ExplorerTree::default().saved(|_| true).is_empty());
        assert_eq!(serde_json::to_string(&SavedTree::default()).unwrap(), "{}");
        let text = r#"{
            "open": [{"source": "pg"}, {"bucket": ["s3", "x"]}, 7],
            "selected": {"bucket": ["s3", "x"]},
            "future_field": true
        }"#;
        let t: SavedTree = serde_json::from_str(text).unwrap();
        assert_eq!(t.open, vec![NodeKey::Source("pg".into())]);
        assert_eq!(t.selected, None);
        assert!(t.closed.is_empty() && !t.locate);
    }

    #[test]
    fn nodes_know_the_source_they_live_under() {
        assert_eq!(NodeKey::Source("pg".into()).root_source(), "pg");
        assert_eq!(
            NodeKey::Database("srv".into(), "shop".into()).root_source(),
            "srv"
        );
        assert_eq!(
            NodeKey::Table("srv/shop".into(), "public".into(), "t".into()).root_source(),
            "srv"
        );
        assert_eq!(
            NodeKey::folder("pg", "public", "", "routines").root_source(),
            "pg"
        );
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

    #[test]
    fn the_fitted_width_steps_and_stays_in_its_range() {
        assert_eq!(fit_width(0.0, 24.0), EXPLORER_MIN_W);
        assert_eq!(fit_width(181.0, 24.0), 210.0);
        assert_eq!(fit_width(186.0, 24.0), 210.0);
        assert_eq!(fit_width(187.0, 24.0), 220.0);
        assert_eq!(fit_width(900.0, 24.0), EXPLORER_FIT_MAX_W);
    }

    #[test]
    fn a_fitted_panel_grows_at_once_and_shrinks_only_when_rows_change() {
        assert_eq!(next_fit(0.0, 200.0, false), 200.0, "first frame");
        assert_eq!(next_fit(200.0, 230.0, false), 230.0, "grows at once");
        assert_eq!(next_fit(230.0, 210.0, false), 230.0, "same rows: kept");
        assert_eq!(next_fit(230.0, 210.0, true), 210.0, "rows changed");
    }

    #[test]
    fn the_dragged_width_is_saved_and_restored() {
        let mut t = ExplorerTree {
            user_w: Some(321.0),
            ..Default::default()
        };
        let saved = t.saved(|_| true);
        assert_eq!(saved.width, Some(321.0));
        let json = serde_json::to_string(&saved).unwrap();
        assert!(json.contains("\"width\":321"), "{json}");
        t.user_w = None;
        assert!(
            !serde_json::to_string(&t.saved(|_| true))
                .unwrap()
                .contains("width")
        );
        let mut back = ExplorerTree::default();
        back.restore(serde_json::from_str(&json).unwrap());
        assert_eq!(back.user_w, Some(321.0));
    }
}
