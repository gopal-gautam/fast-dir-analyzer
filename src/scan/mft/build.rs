//! Turns parsed MFT records into a [`Tree`].
//!
//! Workers convert records into compact [`ChunkOut`]s in parallel; the builder merges
//! them into per-record arrays, then links directories breadth-first from the scan
//! root (so parent ids are always smaller than child ids) and attaches files.

use std::collections::VecDeque;

use super::record::ParsedRecord;
use crate::scan::walk_std::win_attrs;
use crate::scan::{dflag, fattr};
use crate::tree::{FileView, Tree};

const NONE: u32 = u32::MAX;
const ATTR_HIDDEN: u32 = 0x2;
const ATTR_SYSTEM: u32 = 0x4;
const ATTR_REPARSE: u32 = 0x400;

#[derive(Clone, Copy)]
struct Lite {
    rec: u64,
    base: u64,
    is_dir: bool,
    reparse: bool,
    attrs: u32,
    modified: u32,
    data: Option<(u64, u64)>,
}

#[derive(Clone, Copy)]
struct NameLite {
    /// Owning base record.
    rec: u64,
    parent: u64,
    start: u32,
    len: u32,
}

/// Compact output of one parsed chunk of the MFT.
#[derive(Default)]
pub struct ChunkOut {
    recs: Vec<Lite>,
    names: Vec<NameLite>,
    pool: Vec<u16>,
}

impl ChunkOut {
    pub fn push(&mut self, p: &ParsedRecord) {
        self.recs.push(Lite {
            rec: p.rec_no,
            base: p.base,
            is_dir: p.is_dir,
            reparse: p.has_reparse,
            attrs: p.attrs,
            modified: p.modified,
            data: p.data,
        });
        let owner = if p.base != 0 { p.base } else { p.rec_no };
        for i in 0..p.names.len() {
            let name = p.name(i);
            self.names.push(NameLite {
                rec: owner,
                parent: p.names[i].parent,
                start: self.pool.len() as u32,
                len: name.len() as u32,
            });
            self.pool.extend_from_slice(name);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.recs.is_empty()
    }
}

#[derive(Clone, Copy, Default)]
struct Info {
    logical: u64,
    alloc: u64,
    attrs: u32,
    modified: u32,
    /// bit 0: base record in use, bit 1: directory, bit 2: reparse point
    flags: u8,
}

const USED: u8 = 1;
const DIR: u8 = 2;
const REPARSE: u8 = 4;

pub struct BuildOpts {
    pub include_hidden: bool,
    pub dedup_hardlinks: bool,
    /// Lowercased directory names not to descend into.
    pub excluded: Vec<String>,
    pub keep_files: bool,
}

pub struct Builder {
    info: Vec<Info>,
    names: Vec<NameLite>,
    pool: Vec<u16>,
}

impl Builder {
    pub fn new(total_records: u64) -> Self {
        Builder {
            info: vec![Info::default(); total_records as usize],
            names: Vec::new(),
            pool: Vec::new(),
        }
    }

    fn slot(&mut self, rec: u64) -> Option<&mut Info> {
        self.info.get_mut(rec as usize)
    }

    pub fn merge(&mut self, c: ChunkOut) {
        for r in &c.recs {
            let owner = if r.base != 0 { r.base } else { r.rec };
            let Some(i) = self.slot(owner) else { continue };
            if let Some((l, a)) = r.data {
                i.logical += l;
                i.alloc += a;
            }
            if r.reparse {
                i.flags |= REPARSE;
            }
            if r.base == 0 {
                i.flags |= USED;
                if r.is_dir {
                    i.flags |= DIR;
                }
                i.attrs = r.attrs;
                i.modified = r.modified;
            }
        }
        let shift = self.pool.len() as u32;
        self.pool.extend_from_slice(&c.pool);
        self.names.extend(c.names.iter().map(|n| NameLite {
            start: n.start + shift,
            ..*n
        }));
    }

    fn name(&self, n: &NameLite) -> &[u16] {
        &self.pool[n.start as usize..(n.start + n.len) as usize]
    }

    fn is(&self, rec: u64, flag: u8) -> bool {
        self.info
            .get(rec as usize)
            .is_some_and(|i| i.flags & flag != 0)
    }

    /// Build the tree rooted at MFT record `root_rec`.
    pub fn build(self, root_rec: u64, root_display: &str, o: &BuildOpts) -> Result<Tree, String> {
        if !self.is(root_rec, USED) || !self.is(root_rec, DIR) {
            return Err(format!("MFT record {root_rec} is not a directory"));
        }
        let n_recs = self.info.len();
        let hidden_mask = if o.include_hidden {
            0
        } else {
            ATTR_HIDDEN | ATTR_SYSTEM
        };
        let live = |rec: u64| self.is(rec, USED);

        // Directory adjacency (CSR): parent record -> indices into `names`.
        let mut first = vec![0u32; n_recs + 1];
        let dir_names: Vec<u32> = (0..self.names.len() as u32)
            .filter(|&i| {
                let n = &self.names[i as usize];
                n.rec != n.parent && live(n.rec) && self.is(n.rec, DIR) && self.is(n.parent, DIR)
            })
            .collect();
        for &i in &dir_names {
            first[self.names[i as usize].parent as usize + 1] += 1;
        }
        for k in 1..first.len() {
            first[k] += first[k - 1];
        }
        let mut fill = first.clone();
        let mut kids = vec![0u32; dir_names.len()];
        for &i in &dir_names {
            let p = self.names[i as usize].parent as usize;
            kids[fill[p] as usize] = i;
            fill[p] += 1;
        }
        drop(fill);

        let mut tree = Tree::new(root_display, o.keep_files);
        let mut tid = vec![NONE; n_recs];
        tid[root_rec as usize] = 0;
        let mut queue = VecDeque::from([root_rec]);
        let mut seen_dir = vec![false; n_recs];
        seen_dir[root_rec as usize] = true;
        while let Some(rec) = queue.pop_front() {
            let parent_tid = tid[rec as usize];
            for &ni in &kids[first[rec as usize] as usize..first[rec as usize + 1] as usize] {
                let n = &self.names[ni as usize];
                if seen_dir[n.rec as usize] {
                    continue; // directories cannot be hard-linked; ignore duplicate names
                }
                let info = self.info[n.rec as usize];
                if info.attrs & hidden_mask != 0 {
                    continue;
                }
                seen_dir[n.rec as usize] = true;
                let name = self.name(n);
                let mut flags = 0;
                let reparse = info.flags & REPARSE != 0 || info.attrs & ATTR_REPARSE != 0;
                if reparse {
                    flags |= dflag::REPARSE;
                }
                if info.attrs & ATTR_HIDDEN != 0 {
                    flags |= dflag::HIDDEN;
                }
                let excluded = !o.excluded.is_empty()
                    && o.excluded
                        .contains(&String::from_utf16_lossy(name).to_lowercase());
                if excluded {
                    flags |= dflag::EXCLUDED;
                }
                let id = tree.add_dir(parent_tid, name, info.modified, flags);
                if !excluded && !reparse {
                    tid[n.rec as usize] = id;
                    queue.push_back(n.rec);
                }
            }
        }
        drop(seen_dir);

        // Files grouped by tree directory (CSR again).
        let n_dirs = tree.len_dirs();
        let mut seen_file = if o.dedup_hardlinks {
            vec![false; n_recs]
        } else {
            Vec::new()
        };
        let file_names: Vec<u32> = (0..self.names.len() as u32)
            .filter(|&i| {
                let n = &self.names[i as usize];
                if !live(n.rec) || self.is(n.rec, DIR) {
                    return false;
                }
                if tid.get(n.parent as usize).is_none_or(|&t| t == NONE) {
                    return false;
                }
                if self.info[n.rec as usize].attrs & hidden_mask != 0 {
                    return false;
                }
                if o.dedup_hardlinks {
                    let s = &mut seen_file[n.rec as usize];
                    if *s {
                        return false;
                    }
                    *s = true;
                }
                true
            })
            .collect();
        let mut ffirst = vec![0u32; n_dirs + 1];
        for &i in &file_names {
            ffirst[tid[self.names[i as usize].parent as usize] as usize + 1] += 1;
        }
        for k in 1..ffirst.len() {
            ffirst[k] += ffirst[k - 1];
        }
        let mut ffill = ffirst.clone();
        let mut order = vec![0u32; file_names.len()];
        for &i in &file_names {
            let d = tid[self.names[i as usize].parent as usize] as usize;
            order[ffill[d] as usize] = i;
            ffill[d] += 1;
        }
        for d in 0..n_dirs {
            let slice = &order[ffirst[d] as usize..ffirst[d + 1] as usize];
            if slice.is_empty() {
                continue;
            }
            tree.set_file_views(
                d as u32,
                slice.iter().map(|&i| {
                    let n = &self.names[i as usize];
                    let info = &self.info[n.rec as usize];
                    let mut attrs = win_attrs(info.attrs);
                    if info.flags & REPARSE != 0 {
                        attrs |= fattr::REPARSE;
                    }
                    FileView {
                        name: self.name(n),
                        logical: info.logical,
                        alloc: info.alloc,
                        modified: info.modified,
                        attrs,
                    }
                }),
            );
        }
        tree.finalize();
        Ok(tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::mft::record::tests::{
        SECTOR, file_name, make_record, nonresident_data, resident, std_info,
    };
    use crate::scan::mft::record::{ParsedRecord, parse};
    use crate::tree::dflag;

    const SEP: char = '\\';

    /// (record number, raw record) pairs describing a small volume.
    fn volume() -> Vec<(u64, Vec<u8>)> {
        let dir = 0x3;
        let file = 0x1;
        vec![
            (5, make_record(dir, 0, 1, &[file_name(5, ".", 3)])),
            (30, make_record(dir, 0, 1, &[file_name(5, "Users", 1)])),
            (31, make_record(dir, 0, 1, &[file_name(30, "Alice", 1)])),
            (
                40,
                make_record(
                    file,
                    0,
                    1,
                    &[
                        file_name(31, "a.txt", 1),
                        nonresident_data(0, 8192, 5000, None),
                    ],
                ),
            ),
            (
                41,
                make_record(
                    file,
                    0,
                    1,
                    &[file_name(30, "b.txt", 1), resident(0x80, &[], &[0; 100])],
                ),
            ),
            // Base record without $DATA; sizes live in extension record 50.
            (43, make_record(file, 0, 1, &[file_name(5, "big.iso", 1)])),
            (
                50,
                make_record(file, 43, 0, &[nonresident_data(0, 1 << 20, 1 << 20, None)]),
            ),
            (
                44,
                make_record(
                    file,
                    0,
                    1,
                    &[
                        std_info(0x2 | 0x4, 0),
                        file_name(5, "secret.sys", 1),
                        resident(0x80, &[], &[0; 10]),
                    ],
                ),
            ),
            // Two hard links.
            (
                45,
                make_record(
                    file,
                    0,
                    2,
                    &[
                        file_name(30, "l1", 1),
                        file_name(31, "l2", 1),
                        nonresident_data(0, 4096, 4000, None),
                    ],
                ),
            ),
            (46, make_record(dir, 0, 1, &[file_name(5, "Excluded", 1)])),
            (
                47,
                make_record(
                    file,
                    0,
                    1,
                    &[file_name(46, "x", 1), resident(0x80, &[], &[0; 200])],
                ),
            ),
            (
                48,
                make_record(
                    dir,
                    0,
                    1,
                    &[std_info(0x400 | 0x10, 0), file_name(30, "junction", 1)],
                ),
            ),
            // Orphan: parent does not exist.
            (
                60,
                make_record(
                    file,
                    0,
                    1,
                    &[file_name(999, "orphan", 1), resident(0x80, &[], &[0; 7])],
                ),
            ),
        ]
    }

    fn build_with(opts: BuildOpts) -> Tree {
        let mut b = Builder::new(64);
        // Two chunks, extension record before its base, to prove order independence.
        let mut recs = volume();
        recs.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        for part in recs.chunks(5) {
            let mut c = ChunkOut::default();
            let mut p = ParsedRecord::default();
            for (n, raw) in part {
                let mut raw = raw.clone();
                if parse(&mut raw, *n, SECTOR, &mut p) {
                    c.push(&p);
                }
            }
            b.merge(c);
        }
        b.build(5, "C:\\", &opts).expect("root is a directory")
    }

    fn opts() -> BuildOpts {
        BuildOpts {
            include_hidden: true,
            dedup_hardlinks: false,
            excluded: vec!["excluded".into()],
            keep_files: true,
        }
    }

    fn child(t: &Tree, parent: u32, name: &str) -> u32 {
        t.dir(parent)
            .children
            .iter()
            .copied()
            .find(|&c| t.dir_name(c) == name)
            .unwrap()
    }

    #[test]
    fn build_links_parent_child_and_totals() {
        let t = build_with(opts());
        let users = child(&t, 0, "Users");
        let alice = child(&t, users, "Alice");
        assert_eq!(t.path_of(alice), format!("C:{SEP}Users{SEP}Alice"));
        assert_eq!(t.dir(alice).total_logical, 5000 + 4000);
        assert_eq!(t.dir(users).total_logical, 5000 + 100 + 8000);
        assert_eq!(t.dir(0).total_logical, 5000 + 100 + (1 << 20) + 10 + 8000);
        assert_eq!(t.dir(0).dir_count, 4);
        assert_eq!(t.dir(0).file_count, 6);
        assert!(users < alice, "parents get smaller ids");
    }

    #[test]
    fn extension_record_sizes_merge_into_base() {
        let t = build_with(opts());
        let big = t
            .files_of(0)
            .iter()
            .find(|f| t.name(f.name) == "big.iso")
            .unwrap();
        assert_eq!((big.logical, big.alloc), (1 << 20, 1 << 20));
    }

    #[test]
    fn hardlinks_deduplicated_only_when_asked() {
        let mut o = opts();
        o.dedup_hardlinks = true;
        let t = build_with(o);
        assert_eq!(t.dir(0).total_logical, 5000 + 100 + (1 << 20) + 10 + 4000);
        assert_eq!(t.dir(0).file_count, 5);
    }

    #[test]
    fn hidden_system_files_skipped_when_disabled() {
        let mut o = opts();
        o.include_hidden = false;
        let t = build_with(o);
        assert!(t.files_of(0).iter().all(|f| t.name(f.name) != "secret.sys"));
        assert_eq!(t.dir(0).total_logical, 5000 + 100 + (1 << 20) + 8000);
    }

    #[test]
    fn excluded_and_reparse_dirs_flagged_not_descended() {
        let t = build_with(opts());
        let ex = child(&t, 0, "Excluded");
        assert!(t.dir(ex).flags & dflag::EXCLUDED != 0);
        assert_eq!(t.dir(ex).file_count, 0);
        let users = child(&t, 0, "Users");
        let j = child(&t, users, "junction");
        assert!(t.dir(j).flags & dflag::REPARSE != 0);
    }

    #[test]
    fn subfolder_root_builds_only_that_subtree() {
        let mut b = Builder::new(64);
        let mut c = ChunkOut::default();
        let mut p = ParsedRecord::default();
        for (n, mut raw) in volume() {
            if parse(&mut raw, n, SECTOR, &mut p) {
                c.push(&p);
            }
        }
        b.merge(c);
        let t = b.build(30, "C:\\Users", &opts()).unwrap();
        assert_eq!(t.dir(0).total_logical, 5000 + 100 + 8000);
        assert_eq!(t.dir(0).dir_count, 2);
    }

    #[test]
    fn non_directory_root_is_an_error() {
        let mut b = Builder::new(64);
        let mut c = ChunkOut::default();
        let mut p = ParsedRecord::default();
        for (n, mut raw) in volume() {
            if parse(&mut raw, n, SECTOR, &mut p) {
                c.push(&p);
            }
        }
        b.merge(c);
        assert!(b.build(40, "x", &opts()).is_err());
    }
}
