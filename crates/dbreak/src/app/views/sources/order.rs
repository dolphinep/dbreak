//! X18: the explorer's order of saved data sources and their folders,
//! without egui. Folders are one level deep and named by the user; a
//! source's folder is `DataSource.folder`, the order is the order of the
//! `[[source]]` entries in workspace.toml, and the folders' order (empty
//! ones too) is `WorkspaceFile.folders`.
//!
//! The explorer draws the folders first (each with its sources), then the
//! sources at the root. Only saved sources at the root of the tree take
//! part: env / demo sources and the databases of a server source are
//! neither moved nor drop targets.

/// A saved source as the order sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct Slot {
    pub id: String,
    pub folder: Option<String>,
}

/// What is being dragged (the egui drag-and-drop payload).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum Dragged {
    Source(String),
    Folder(String),
}

/// Where a dragged item lands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum Target {
    /// Before / after this source, in its folder (or at the root).
    Before(String),
    After(String),
    /// Into this folder (after its last source).
    Into(String),
    /// Out of any folder, at the end of the root.
    RootEnd,
    /// A folder before / after this folder.
    FolderBefore(String),
    FolderAfter(String),
}

/// A row that can take a drop, as drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum DropRow {
    Source(String),
    Folder(String),
}

/// Where the drop indicator goes: a line above / below row `i`, a box
/// around folder row `i`, or a line under the last row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum Mark {
    Above(usize),
    Below(usize),
    Box(usize),
    End,
}

/// The target under the pointer at `y`, over `rows` (top, bottom, row) as
/// drawn top to bottom, while dragging `what`. `None`: no drop here (the
/// item itself, a row that takes nothing, a source over a folder's own
/// rows that would change nothing is still allowed). Below every row, a
/// source goes to the end of the root.
pub(in crate::app) fn target_at(
    rows: &[(f32, f32, DropRow)],
    y: f32,
    what: &Dragged,
) -> Option<(Target, Mark)> {
    if let Some(i) = rows.iter().position(|(t, b, _)| (*t..*b).contains(&y)) {
        let (t, b, row) = &rows[i];
        let upper = y < (t + b) / 2.0;
        return match (what, row) {
            (Dragged::Source(_), DropRow::Folder(f)) => {
                Some((Target::Into(f.clone()), Mark::Box(i)))
            }
            (Dragged::Source(me), DropRow::Source(id)) if me != id => Some(if upper {
                (Target::Before(id.clone()), Mark::Above(i))
            } else {
                (Target::After(id.clone()), Mark::Below(i))
            }),
            (Dragged::Folder(me), DropRow::Folder(f)) if me != f => Some(if upper {
                (Target::FolderBefore(f.clone()), Mark::Above(i))
            } else {
                (Target::FolderAfter(f.clone()), Mark::Below(i))
            }),
            _ => None,
        };
    }
    let below = rows.last().is_some_and(|(_, b, _)| y >= *b);
    match what {
        Dragged::Source(_) if below => Some((Target::RootEnd, Mark::End)),
        _ => None,
    }
}

/// Why a folder name is refused (said under the field).
pub(in crate::app) fn name_problem(
    folders: &[String],
    name: &str,
    renaming: Option<&str>,
) -> Option<&'static str> {
    let n = name.trim();
    if n.is_empty() {
        return Some("type a name");
    }
    if folders
        .iter()
        .any(|f| f == n && Some(f.as_str()) != renaming)
    {
        return Some("a folder with this name exists");
    }
    None
}

/// The saved sources' order and the folders.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::app) struct Order {
    pub slots: Vec<Slot>,
    pub folders: Vec<String>,
}

impl Order {
    /// Folders named by a source but not listed go at the end; repeats go.
    pub fn normalize(&mut self) {
        let mut seen = Vec::new();
        for f in self.folders.drain(..) {
            if !seen.contains(&f) {
                seen.push(f);
            }
        }
        for s in &self.slots {
            if let Some(f) = &s.folder
                && !seen.contains(f)
            {
                seen.push(f.clone());
            }
        }
        self.folders = seen;
    }

    fn pos(&self, id: &str) -> Option<usize> {
        self.slots.iter().position(|s| s.id == id)
    }

    /// The sources of `folder` (`None` = the root), in order.
    pub fn members(&self, folder: Option<&str>) -> Vec<&str> {
        self.slots
            .iter()
            .filter(|s| s.folder.as_deref() == folder)
            .map(|s| s.id.as_str())
            .collect()
    }

    /// Move source `id` to `to`. False when nothing changed (an unknown
    /// id or folder, a source onto itself).
    pub fn move_source(&mut self, id: &str, to: &Target) -> bool {
        let Some(from) = self.pos(id) else {
            return false;
        };
        let before = self.clone();
        match to {
            Target::Before(other) | Target::After(other) => {
                if other == id || self.pos(other).is_none() {
                    return false;
                }
                let mut s = self.slots.remove(from);
                let Some(at) = self.pos(other) else {
                    return false;
                };
                s.folder = self.slots[at].folder.clone();
                let at = if matches!(to, Target::After(_)) {
                    at + 1
                } else {
                    at
                };
                self.slots.insert(at, s);
            }
            Target::Into(folder) => {
                if !self.folders.contains(folder) {
                    return false;
                }
                let mut s = self.slots.remove(from);
                s.folder = Some(folder.clone());
                // After the folder's last source (or where it was).
                let at = self
                    .slots
                    .iter()
                    .rposition(|o| o.folder.as_ref() == Some(folder))
                    .map_or(from, |i| i + 1);
                self.slots.insert(at, s);
            }
            Target::RootEnd => {
                let mut s = self.slots.remove(from);
                s.folder = None;
                self.slots.push(s);
            }
            Target::FolderBefore(_) | Target::FolderAfter(_) => return false,
        }
        *self != before
    }

    /// Move folder `name` before / after another folder.
    pub fn move_folder(&mut self, name: &str, to: &Target) -> bool {
        let (Target::FolderBefore(other) | Target::FolderAfter(other)) = to else {
            return false;
        };
        if other == name || !self.folders.iter().any(|f| f == other) {
            return false;
        }
        let Some(from) = self.folders.iter().position(|f| f == name) else {
            return false;
        };
        let before = self.folders.clone();
        let f = self.folders.remove(from);
        let Some(at) = self.folders.iter().position(|f| f == other) else {
            return false;
        };
        let at = if matches!(to, Target::FolderAfter(_)) {
            at + 1
        } else {
            at
        };
        self.folders.insert(at, f);
        self.folders != before
    }

    /// Source `id` one place up (`up`) or down among the sources of its
    /// folder (the keyboard's Move up / Move down).
    pub fn step(&mut self, id: &str, up: bool) -> bool {
        let Some(slot) = self.slots.iter().find(|s| s.id == id) else {
            return false;
        };
        let folder = slot.folder.clone();
        let sib = self.members(folder.as_deref());
        let Some(i) = sib.iter().position(|s| *s == id) else {
            return false;
        };
        let j = if up { i.checked_sub(1) } else { Some(i + 1) };
        let Some(other) = j.and_then(|j| sib.get(j)).map(|s| (*s).to_owned()) else {
            return false;
        };
        self.move_source(
            id,
            &if up {
                Target::Before(other)
            } else {
                Target::After(other)
            },
        )
    }

    /// A new, empty folder at the end. Err = why not.
    pub fn new_folder(&mut self, name: &str) -> Result<String, &'static str> {
        if let Some(why) = name_problem(&self.folders, name, None) {
            return Err(why);
        }
        let n = name.trim().to_owned();
        self.folders.push(n.clone());
        Ok(n)
    }

    /// Rename a folder; its sources follow.
    pub fn rename_folder(&mut self, old: &str, new: &str) -> Result<(), &'static str> {
        if !self.folders.iter().any(|f| f == old) {
            return Err("no such folder");
        }
        if let Some(why) = name_problem(&self.folders, new, Some(old)) {
            return Err(why);
        }
        let n = new.trim().to_owned();
        for f in &mut self.folders {
            if f == old {
                f.clone_from(&n);
            }
        }
        for s in &mut self.slots {
            if s.folder.as_deref() == Some(old) {
                s.folder = Some(n.clone());
            }
        }
        Ok(())
    }

    /// Delete a folder: its sources go back to the root, in place (no
    /// source is ever deleted). The number of sources moved.
    pub fn delete_folder(&mut self, name: &str) -> usize {
        self.folders.retain(|f| f != name);
        let mut n = 0;
        for s in &mut self.slots {
            if s.folder.as_deref() == Some(name) {
                s.folder = None;
                n += 1;
            }
        }
        n
    }
}

/// `items` reordered so the saved root sources (`movable`) take the order
/// of `ids`, each in one of the places they held before; every other item
/// keeps its index. Ids not in `ids` keep their relative order after it.
pub(in crate::app) fn reorder<T>(
    items: Vec<T>,
    movable: impl Fn(&T) -> bool,
    id_of: impl Fn(&T) -> &str,
    ids: &[String],
) -> Vec<T> {
    let places: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, t)| movable(t))
        .map(|(i, _)| i)
        .collect();
    let mut slots: Vec<Option<T>> = items.into_iter().map(Some).collect();
    let mut moving: Vec<T> = places.iter().filter_map(|&i| slots[i].take()).collect();
    let rank = |t: &T| {
        ids.iter()
            .position(|id| id == id_of(t))
            .unwrap_or(usize::MAX)
    };
    moving.sort_by_key(|t| rank(t));
    for (place, t) in places.into_iter().zip(moving) {
        slots[place] = Some(t);
    }
    slots.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(spec: &[(&str, Option<&str>)], folders: &[&str]) -> Order {
        Order {
            slots: spec
                .iter()
                .map(|(id, f)| Slot {
                    id: (*id).into(),
                    folder: f.map(str::to_owned),
                })
                .collect(),
            folders: folders.iter().map(|f| (*f).to_owned()).collect(),
        }
    }

    fn ids(o: &Order) -> Vec<(&str, Option<&str>)> {
        o.slots
            .iter()
            .map(|s| (s.id.as_str(), s.folder.as_deref()))
            .collect()
    }

    #[test]
    fn a_source_moves_before_and_after_another_and_takes_its_folder() {
        let mut o = order(&[("a", None), ("b", None), ("c", Some("F"))], &["F"]);
        assert!(o.move_source("a", &Target::After("b".into())));
        assert_eq!(ids(&o), [("b", None), ("a", None), ("c", Some("F"))]);
        assert!(o.move_source("c", &Target::Before("b".into())));
        assert_eq!(ids(&o), [("c", None), ("b", None), ("a", None)]);
        assert!(o.move_source("a", &Target::Before("c".into())));
        assert_eq!(ids(&o)[0], ("a", None));
        // Onto itself, an unknown target or the same place: nothing.
        assert!(!o.move_source("a", &Target::Before("a".into())));
        assert!(!o.move_source("a", &Target::Before("zz".into())));
        assert!(!o.move_source("a", &Target::Before("c".into())));
        assert!(!o.move_source("zz", &Target::RootEnd));
    }

    #[test]
    fn a_source_goes_into_a_folder_and_out_again() {
        let mut o = order(&[("a", None), ("b", Some("F")), ("c", None)], &["F", "E"]);
        assert!(o.move_source("c", &Target::Into("F".into())));
        assert_eq!(ids(&o), [("a", None), ("b", Some("F")), ("c", Some("F"))]);
        // An empty folder: the source stays in place, its folder changes.
        assert!(o.move_source("a", &Target::Into("E".into())));
        assert_eq!(ids(&o)[0], ("a", Some("E")));
        assert_eq!(o.members(Some("F")), ["b", "c"]);
        assert!(!o.move_source("a", &Target::Into("nope".into())));
        assert!(o.move_source("b", &Target::RootEnd));
        assert_eq!(ids(&o).last(), Some(&("b", None)));
        assert_eq!(o.members(None), ["b"]);
    }

    #[test]
    fn folders_reorder_among_themselves() {
        let mut o = order(&[], &["A", "B", "C"]);
        assert!(o.move_folder("C", &Target::FolderBefore("A".into())));
        assert_eq!(o.folders, ["C", "A", "B"]);
        assert!(o.move_folder("C", &Target::FolderAfter("B".into())));
        assert_eq!(o.folders, ["A", "B", "C"]);
        assert!(!o.move_folder("A", &Target::FolderBefore("A".into())));
        assert!(!o.move_folder("A", &Target::Before("x".into())));
    }

    #[test]
    fn new_rename_and_delete_folder() {
        let mut o = order(&[("a", Some("Client A")), ("b", None)], &["Client A"]);
        assert_eq!(o.new_folder("  side project "), Ok("side project".into()));
        assert_eq!(
            o.new_folder("Client A"),
            Err("a folder with this name exists")
        );
        assert_eq!(o.new_folder("   "), Err("type a name"));
        assert_eq!(
            o.rename_folder("Client A", "side project"),
            Err("a folder with this name exists")
        );
        // Same name again is fine (nothing changes).
        assert_eq!(o.rename_folder("Client A", "Client A"), Ok(()));
        assert_eq!(o.rename_folder("Client A", "Client B"), Ok(()));
        assert_eq!(o.folders, ["Client B", "side project"]);
        assert_eq!(ids(&o)[0], ("a", Some("Client B")));
        assert_eq!(o.rename_folder("gone", "x"), Err("no such folder"));
        // Delete: the folder goes, its source stays (at the root, in place).
        assert_eq!(o.delete_folder("Client B"), 1);
        assert_eq!(o.folders, ["side project"]);
        assert_eq!(ids(&o), [("a", None), ("b", None)]);
    }

    #[test]
    fn move_up_and_down_stays_inside_the_folder() {
        let mut o = order(
            &[("a", Some("F")), ("x", None), ("b", Some("F")), ("y", None)],
            &["F"],
        );
        assert!(o.step("b", true));
        assert_eq!(o.members(Some("F")), ["b", "a"]);
        assert!(!o.step("b", true), "first in its folder");
        assert!(o.step("x", false));
        assert_eq!(o.members(None), ["y", "x"]);
        assert!(!o.step("x", false), "last at the root");
    }

    #[test]
    fn normalize_adds_folders_only_sources_name() {
        let mut o = order(&[("a", Some("G"))], &["F", "F"]);
        o.normalize();
        assert_eq!(o.folders, ["F", "G"]);
    }

    #[test]
    fn the_drop_target_follows_the_pointer() {
        let rows = vec![
            (0.0, 20.0, DropRow::Folder("F".into())),
            (20.0, 40.0, DropRow::Source("a".into())),
            (40.0, 60.0, DropRow::Source("b".into())),
        ];
        let src = Dragged::Source("b".into());
        assert_eq!(
            target_at(&rows, 10.0, &src),
            Some((Target::Into("F".into()), Mark::Box(0)))
        );
        assert_eq!(
            target_at(&rows, 22.0, &src),
            Some((Target::Before("a".into()), Mark::Above(1)))
        );
        assert_eq!(
            target_at(&rows, 38.0, &src),
            Some((Target::After("a".into()), Mark::Below(1)))
        );
        assert_eq!(target_at(&rows, 50.0, &src), None, "onto itself");
        assert_eq!(
            target_at(&rows, 90.0, &src),
            Some((Target::RootEnd, Mark::End))
        );
        let folder = Dragged::Folder("G".into());
        assert_eq!(
            target_at(&rows, 15.0, &folder),
            Some((Target::FolderAfter("F".into()), Mark::Below(0)))
        );
        assert_eq!(target_at(&rows, 30.0, &folder), None);
        assert_eq!(target_at(&rows, 90.0, &folder), None);
    }

    #[test]
    fn reorder_moves_only_the_movable_items() {
        // env (unmovable) first, then saved sources c, a, b; a child of a.
        let items = vec!["env", "c", "a", "a/db", "b"];
        let out = reorder(
            items,
            |t| !t.contains('/') && *t != "env",
            |t| t,
            &["a".into(), "b".into(), "c".into()],
        );
        assert_eq!(out, ["env", "a", "b", "a/db", "c"]);
    }
}
