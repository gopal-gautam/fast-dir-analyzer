//! On-demand subtree queries: file-type breakdown and largest files.
//! Never run during a scan; cost is one pass over the selected subtree's files.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use rustc_hash::FxHashMap;

use crate::scan::{dflag, fattr};
use crate::tree::{SizeMode, Tree};

#[derive(Clone, Debug)]
pub struct TypeStat {
    /// Lowercase extension without the dot; empty for none.
    pub ext: String,
    pub bytes: u64,
    pub count: u64,
}

/// Visit every live directory of the subtree rooted at `dir`.
fn for_each_dir(t: &Tree, dir: u32, mut f: impl FnMut(u32)) {
    let mut stack = vec![dir];
    while let Some(d) = stack.pop() {
        f(d);
        for &c in &t.dir(d).children {
            if t.dir(c).flags & dflag::REMOVED == 0 {
                stack.push(c);
            }
        }
    }
}

/// Bytes and counts per extension under `dir`, largest first.
pub fn type_breakdown(t: &Tree, dir: u32, mode: SizeMode) -> Vec<TypeStat> {
    // Key on the raw UTF-16 extension; lowercase only once per distinct key at the end.
    let mut map: FxHashMap<&[u16], (u64, u64)> = FxHashMap::default();
    for_each_dir(t, dir, |d| {
        for f in t.files_of(d) {
            if f.attrs & fattr::REMOVED != 0 {
                continue;
            }
            let name = t.name_units(f.name);
            let ext: &[u16] = match name.iter().rposition(|&c| c == b'.' as u16) {
                Some(p) if p > 0 && p + 1 < name.len() => &name[p + 1..],
                _ => &[],
            };
            let e = map.entry(ext).or_default();
            e.0 += f.size(mode);
            e.1 += 1;
        }
    });
    let mut merged: FxHashMap<String, (u64, u64)> = FxHashMap::default();
    for (k, (b, c)) in map {
        let e = merged
            .entry(String::from_utf16_lossy(k).to_lowercase())
            .or_default();
        e.0 += b;
        e.1 += c;
    }
    let mut v: Vec<TypeStat> = merged
        .into_iter()
        .map(|(ext, (bytes, count))| TypeStat { ext, bytes, count })
        .collect();
    v.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.ext.cmp(&b.ext)));
    v
}

/// The `n` largest files under `dir` as `(dir, index)`, largest first.
pub fn largest_files(t: &Tree, dir: u32, n: usize, mode: SizeMode) -> Vec<(u32, u32)> {
    if n == 0 {
        return Vec::new();
    }
    let mut heap: BinaryHeap<Reverse<(u64, u32, u32)>> = BinaryHeap::with_capacity(n + 1);
    for_each_dir(t, dir, |d| {
        for (i, f) in t.files_of(d).iter().enumerate() {
            if f.attrs & fattr::REMOVED != 0 {
                continue;
            }
            let s = f.size(mode);
            if heap.len() < n {
                heap.push(Reverse((s, d, i as u32)));
            } else if heap.peek().is_some_and(|m| s > m.0.0) {
                heap.pop();
                heap.push(Reverse((s, d, i as u32)));
            }
        }
    });
    let mut v: Vec<(u64, u32, u32)> = heap.into_iter().map(|r| r.0).collect();
    v.sort_unstable_by_key(|x| Reverse(x.0));
    v.into_iter().map(|(_, d, i)| (d, i)).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::scan::{DirBatch, FileRec, SubDir};
    use crate::tree::NO_PARENT;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// root: a.TXT(100), b.jpg(50), dir sub(1): c.txt(30), d.jpg(500), README(7)
    pub(crate) fn sample() -> Tree {
        let f = |n: &str, s| FileRec {
            name: w(n),
            logical: s,
            alloc: s * 2,
            modified: 0,
            attrs: 0,
        };
        let mut t = Tree::new("R", true);
        t.insert(DirBatch {
            id: 0,
            parent: NO_PARENT,
            subdirs: vec![SubDir {
                id: 1,
                name: w("sub"),
                modified: 0,
                flags: 0,
            }],
            files: vec![f("a.TXT", 100), f("b.jpg", 50)],
            ..Default::default()
        });
        t.insert(DirBatch {
            id: 1,
            parent: 0,
            files: vec![f("c.txt", 30), f("d.jpg", 500), f("README", 7)],
            ..Default::default()
        });
        t
    }

    #[test]
    fn type_breakdown_groups_by_extension_desc() {
        let t = sample();
        let v = type_breakdown(&t, 0, SizeMode::Logical);
        let got: Vec<(&str, u64, u64)> = v
            .iter()
            .map(|s| (s.ext.as_str(), s.bytes, s.count))
            .collect();
        assert_eq!(got, vec![("jpg", 550, 2), ("txt", 130, 2), ("", 7, 1)]);
        let sub = type_breakdown(&t, 1, SizeMode::Alloc);
        assert_eq!(sub[0].bytes, 1000);
    }

    #[test]
    fn largest_files_top_n_in_order() {
        let t = sample();
        let v = largest_files(&t, 0, 3, SizeMode::Logical);
        let names: Vec<String> = v.iter().map(|&(d, i)| t.name(t.file(d, i).name)).collect();
        assert_eq!(names, vec!["d.jpg", "a.TXT", "b.jpg"]);
        assert_eq!(largest_files(&t, 1, 10, SizeMode::Logical).len(), 3);
    }

    #[test]
    fn removed_files_are_excluded() {
        let mut t = sample();
        t.remove_file(1, 1); // d.jpg
        let v = largest_files(&t, 0, 1, SizeMode::Logical);
        assert_eq!(t.name(t.file(v[0].0, v[0].1).name), "a.TXT");
        assert_eq!(type_breakdown(&t, 0, SizeMode::Logical)[0].ext, "txt");
    }
}
