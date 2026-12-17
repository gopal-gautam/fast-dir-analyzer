//! Flattening the tree into the visible, size-sorted rows of the tree table.

pub use rustc_hash::FxHashSet;

use crate::scan::{dflag, fattr};
use crate::tree::{SizeMode, Tree};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Dir(u32),
    File { dir: u32, idx: u32 },
}

#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub item: Item,
    pub depth: u16,
    /// Directory with children or files that can be expanded.
    pub expandable: bool,
}

fn expandable(t: &Tree, d: u32, show_files: bool) -> bool {
    let n = t.dir(d);
    !n.children.is_empty() || (show_files && !t.files_of(d).is_empty())
}

enum Frame {
    Dir(u32, u16),
    Files(u32, u16),
}

/// Visible rows: every expanded directory shows its subfolders (largest first),
/// then, if `show_files`, its files (largest first).
pub fn flatten(
    t: &mut Tree,
    expanded: &FxHashSet<u32>,
    mode: SizeMode,
    show_files: bool,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut stack = vec![Frame::Dir(t.root(), 0)];
    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Dir(d, depth) => {
                rows.push(Row {
                    item: Item::Dir(d),
                    depth,
                    expandable: expandable(t, d, show_files),
                });
                if !expanded.contains(&d) {
                    continue;
                }
                // Files are emitted after every subfolder subtree, so push them first.
                if show_files {
                    stack.push(Frame::Files(d, depth + 1));
                }
                let kids: Vec<u32> = t.children_sorted(d, mode).to_vec();
                for &k in kids.iter().rev() {
                    if t.dir(k).flags & dflag::REMOVED == 0 {
                        stack.push(Frame::Dir(k, depth + 1));
                    }
                }
            }
            Frame::Files(d, depth) => {
                let fs = t.files_of(d);
                let mut idx: Vec<u32> = (0..fs.len() as u32)
                    .filter(|&i| fs[i as usize].attrs & fattr::REMOVED == 0)
                    .collect();
                idx.sort_unstable_by(|&a, &b| {
                    fs[b as usize].size(mode).cmp(&fs[a as usize].size(mode))
                });
                rows.extend(idx.into_iter().map(|idx| Row {
                    item: Item::File { dir: d, idx },
                    depth,
                    expandable: false,
                }));
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{DirBatch, FileRec, SubDir};
    use crate::tree::NO_PARENT;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// root: dirs small(1), big(2); files f1(10), f2(500); big contains file g(900).
    fn tree() -> Tree {
        let mut t = Tree::new("R", true);
        let sd = |id, n: &str| SubDir {
            id,
            name: w(n),
            modified: 0,
            flags: 0,
        };
        let f = |n: &str, s| FileRec {
            name: w(n),
            logical: s,
            alloc: s,
            modified: 0,
            attrs: 0,
        };
        t.insert(DirBatch {
            id: 0,
            parent: NO_PARENT,
            subdirs: vec![sd(1, "small"), sd(2, "big")],
            files: vec![f("f1", 10), f("f2", 500)],
            ..Default::default()
        });
        t.insert(DirBatch {
            id: 1,
            parent: 0,
            ..Default::default()
        });
        t.insert(DirBatch {
            id: 2,
            parent: 0,
            files: vec![f("g", 900)],
            ..Default::default()
        });
        t
    }

    #[test]
    fn collapsed_root_shows_only_root() {
        let mut t = tree();
        let rows = flatten(&mut t, &FxHashSet::default(), SizeMode::Alloc, true);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].item, Item::Dir(0));
        assert!(rows[0].expandable);
    }

    #[test]
    fn expanded_root_lists_dirs_then_files_by_size() {
        let mut t = tree();
        let exp: FxHashSet<u32> = [0].into_iter().collect();
        let rows = flatten(&mut t, &exp, SizeMode::Alloc, true);
        let items: Vec<Item> = rows.iter().map(|r| r.item).collect();
        assert_eq!(
            items,
            vec![
                Item::Dir(0),
                Item::Dir(2),
                Item::Dir(1),
                Item::File { dir: 0, idx: 1 },
                Item::File { dir: 0, idx: 0 }
            ]
        );
        assert_eq!(rows[1].depth, 1);
        assert!(!rows[2].expandable, "empty dir has nothing to expand");
    }

    #[test]
    fn nested_expansion_and_hidden_files() {
        let mut t = tree();
        let exp: FxHashSet<u32> = [0, 2].into_iter().collect();
        let rows = flatten(&mut t, &exp, SizeMode::Alloc, false);
        let items: Vec<Item> = rows.iter().map(|r| r.item).collect();
        assert_eq!(items, vec![Item::Dir(0), Item::Dir(2), Item::Dir(1)]);
        let rows = flatten(&mut t, &exp, SizeMode::Alloc, true);
        assert_eq!(rows[2].item, Item::File { dir: 2, idx: 0 });
        assert_eq!(rows[2].depth, 2);
    }

    #[test]
    fn removed_files_are_not_listed() {
        let mut t = tree();
        t.remove_file(0, 1);
        let exp: FxHashSet<u32> = [0].into_iter().collect();
        let rows = flatten(&mut t, &exp, SizeMode::Alloc, true);
        assert!(!rows.iter().any(|r| r.item == Item::File { dir: 0, idx: 1 }));
    }
}
