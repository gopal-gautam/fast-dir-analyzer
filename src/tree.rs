//! Compact arena tree of scanned directories and files.
//!
//! Directories live in `dirs` indexed by id; a directory's files are one contiguous
//! run in `files`; all names are UTF-16 in one shared pool and only decoded for display.

use serde::{Deserialize, Serialize};

use crate::scan::{DirBatch, FileRec};
pub use crate::scan::{dflag, fattr};

pub const NO_PARENT: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SizeMode {
    /// Space actually used on disk (allocation size).
    #[default]
    Alloc,
    /// File length as reported by Explorer's "Size".
    Logical,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NameRef {
    off: u32,
    len: u32,
}

#[derive(Clone, Debug)]
pub struct DirNode {
    pub parent: u32,
    pub name: NameRef,
    pub children: Vec<u32>,
    files_start: u32,
    files_len: u32,
    pub own_logical: u64,
    pub own_alloc: u64,
    pub total_logical: u64,
    pub total_alloc: u64,
    /// Files in the whole subtree.
    pub file_count: u64,
    /// Directories in the subtree, excluding this one.
    pub dir_count: u64,
    pub modified: u32,
    pub flags: u8,
    /// Which mode `children` is currently sorted by, and the tree version at that time.
    sorted: Option<(SizeMode, u64)>,
}

impl DirNode {
    fn placeholder(parent: u32, name: NameRef, modified: u32, flags: u8) -> Self {
        DirNode {
            parent,
            name,
            children: Vec::new(),
            files_start: 0,
            files_len: 0,
            own_logical: 0,
            own_alloc: 0,
            total_logical: 0,
            total_alloc: 0,
            file_count: 0,
            dir_count: 0,
            modified,
            flags,
            sorted: None,
        }
    }

    pub fn size(&self, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::Alloc => self.total_alloc,
            SizeMode::Logical => self.total_logical,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FileEntry {
    pub name: NameRef,
    pub logical: u64,
    pub alloc: u64,
    pub modified: u32,
    pub attrs: u8,
}

impl FileEntry {
    pub fn size(&self, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::Alloc => self.alloc,
            SizeMode::Logical => self.logical,
        }
    }
}

/// A borrowed file description for bulk insertion.
#[derive(Clone, Copy, Debug)]
pub struct FileView<'a> {
    pub name: &'a [u16],
    pub logical: u64,
    pub alloc: u64,
    pub modified: u32,
    pub attrs: u8,
}

pub struct Tree {
    dirs: Vec<DirNode>,
    files: Vec<FileEntry>,
    names: Vec<u16>,
    keep_files: bool,
    /// Bumped on every change; invalidates sort caches.
    version: u64,
}

impl Tree {
    /// A tree whose root (id 0) is `root_path`. With `keep_files == false` only
    /// per-directory totals are kept (low-memory mode).
    pub fn new(root_path: &str, keep_files: bool) -> Self {
        let mut t = Tree {
            dirs: Vec::new(),
            files: Vec::new(),
            names: Vec::new(),
            keep_files,
            version: 0,
        };
        let root_name: Vec<u16> = root_path.encode_utf16().collect();
        let name = t.push_name(&root_name);
        t.dirs.push(DirNode::placeholder(NO_PARENT, name, 0, 0));
        t
    }

    fn push_name(&mut self, name: &[u16]) -> NameRef {
        let off = self.names.len() as u32;
        self.names.extend_from_slice(name);
        NameRef {
            off,
            len: name.len() as u32,
        }
    }

    fn ensure(&mut self, id: u32) {
        let need = id as usize + 1;
        if self.dirs.len() < need {
            self.dirs.resize(
                need,
                DirNode::placeholder(NO_PARENT, NameRef::default(), 0, dflag::REMOVED),
            );
        }
    }

    pub fn keeps_files(&self) -> bool {
        self.keep_files
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn root(&self) -> u32 {
        0
    }

    pub fn len_dirs(&self) -> usize {
        self.dirs.len()
    }

    pub fn dir(&self, id: u32) -> &DirNode {
        &self.dirs[id as usize]
    }

    pub fn size(&self, id: u32, mode: SizeMode) -> u64 {
        self.dirs[id as usize].size(mode)
    }

    pub fn files_of(&self, id: u32) -> &[FileEntry] {
        let d = &self.dirs[id as usize];
        &self.files[d.files_start as usize..(d.files_start + d.files_len) as usize]
    }

    pub fn file(&self, dir: u32, idx: u32) -> &FileEntry {
        &self.files_of(dir)[idx as usize]
    }

    pub fn name_units(&self, r: NameRef) -> &[u16] {
        &self.names[r.off as usize..(r.off + r.len) as usize]
    }

    pub fn name(&self, r: NameRef) -> String {
        String::from_utf16_lossy(self.name_units(r))
    }

    pub fn dir_name(&self, id: u32) -> String {
        self.name(self.dirs[id as usize].name)
    }

    pub fn path_of(&self, id: u32) -> String {
        let mut chain = Vec::new();
        let mut cur = id;
        while cur != NO_PARENT {
            chain.push(cur);
            cur = self.dirs[cur as usize].parent;
        }
        let mut out = String::new();
        for (i, &d) in chain.iter().rev().enumerate() {
            if i > 0 && !out.ends_with(['\\', '/']) {
                out.push(std::path::MAIN_SEPARATOR);
            }
            out.push_str(&self.dir_name(d));
        }
        out
    }

    pub fn file_path(&self, dir: u32, idx: u32) -> String {
        let mut p = self.path_of(dir);
        if !p.ends_with(['\\', '/']) {
            p.push(std::path::MAIN_SEPARATOR);
        }
        p.push_str(&self.name(self.file(dir, idx).name));
        p
    }

    /// Store a directory's files as one contiguous run; returns (count, logical, alloc).
    fn store_files(&mut self, id: u32, files: Vec<FileRec>) -> (u64, u64, u64) {
        self.store_views(
            id,
            files.iter().map(|f| FileView {
                name: &f.name,
                logical: f.logical,
                alloc: f.alloc,
                modified: f.modified,
                attrs: f.attrs,
            }),
        )
    }

    fn store_views<'a>(
        &mut self,
        id: u32,
        files: impl Iterator<Item = FileView<'a>>,
    ) -> (u64, u64, u64) {
        let (mut l, mut a, mut n) = (0u64, 0u64, 0u64);
        let start = self.files.len() as u32;
        for f in files {
            n += 1;
            l += f.logical;
            a += f.alloc;
            if self.keep_files {
                let name = self.push_name(f.name);
                self.files.push(FileEntry {
                    name,
                    logical: f.logical,
                    alloc: f.alloc,
                    modified: f.modified,
                    attrs: f.attrs,
                });
            }
        }
        let d = &mut self.dirs[id as usize];
        d.files_start = start;
        d.files_len = self.files.len() as u32 - start;
        d.own_logical = l;
        d.own_alloc = a;
        (n, l, a)
    }

    /// Insert one live directory listing and add its sizes to every ancestor.
    pub fn insert(&mut self, b: DirBatch) {
        self.version += 1;
        self.ensure(b.id);
        if b.parent == NO_PARENT && !b.name.is_empty() {
            let name = self.push_name(&b.name);
            self.dirs[b.id as usize].name = name;
        }
        if b.parent == NO_PARENT {
            self.dirs[b.id as usize].flags &= !dflag::REMOVED;
        }
        let n_sub = b.subdirs.len() as u64;
        for s in &b.subdirs {
            self.ensure(s.id);
            let name = self.push_name(&s.name);
            self.dirs[s.id as usize] = DirNode::placeholder(b.id, name, s.modified, s.flags);
        }
        {
            let d = &mut self.dirs[b.id as usize];
            d.children.extend(b.subdirs.iter().map(|s| s.id));
            d.flags |= dflag::SCANNED | b.flags;
            d.sorted = None;
        }
        let (n, l, a) = self.store_files(b.id, b.files);
        let mut cur = b.id;
        while cur != NO_PARENT {
            let d = &mut self.dirs[cur as usize];
            d.total_logical += l;
            d.total_alloc += a;
            d.file_count += n;
            d.dir_count += n_sub;
            cur = d.parent;
        }
    }

    /// Children of `id`, sorted by size descending in `mode` (cached until the tree changes).
    pub fn children_sorted(&mut self, id: u32, mode: SizeMode) -> &[u32] {
        let version = self.version;
        let stale = self.dirs[id as usize].sorted != Some((mode, version));
        if stale {
            let mut kids = std::mem::take(&mut self.dirs[id as usize].children);
            kids.sort_unstable_by(|&x, &y| {
                self.dirs[y as usize]
                    .size(mode)
                    .cmp(&self.dirs[x as usize].size(mode))
            });
            let d = &mut self.dirs[id as usize];
            d.children = kids;
            d.sorted = Some((mode, version));
        }
        &self.dirs[id as usize].children
    }

    fn subtract_up(&mut self, from: u32, l: u64, a: u64, files: u64, dirs: u64) {
        let mut cur = from;
        while cur != NO_PARENT {
            let d = &mut self.dirs[cur as usize];
            d.total_logical -= l;
            d.total_alloc -= a;
            d.file_count -= files;
            d.dir_count -= dirs;
            cur = d.parent;
        }
    }

    /// Detach a deleted directory and subtract its totals from all ancestors.
    pub fn remove_subtree(&mut self, id: u32) {
        let d = &self.dirs[id as usize];
        if d.flags & dflag::REMOVED != 0 || d.parent == NO_PARENT {
            return;
        }
        let (parent, l, a, f, n) = (
            d.parent,
            d.total_logical,
            d.total_alloc,
            d.file_count,
            d.dir_count + 1,
        );
        self.subtract_up(parent, l, a, f, n);
        self.dirs[parent as usize].children.retain(|&c| c != id);
        self.dirs[id as usize].flags |= dflag::REMOVED;
        self.version += 1;
    }

    /// Mark a deleted file and subtract it from its directory and ancestors.
    pub fn remove_file(&mut self, dir: u32, idx: u32) {
        let i = (self.dirs[dir as usize].files_start + idx) as usize;
        let f = self.files[i];
        if f.attrs & fattr::REMOVED != 0 {
            return;
        }
        self.files[i].attrs |= fattr::REMOVED;
        let d = &mut self.dirs[dir as usize];
        d.own_logical -= f.logical;
        d.own_alloc -= f.alloc;
        self.subtract_up(dir, f.logical, f.alloc, 1, 0);
        self.version += 1;
    }

    // ---- bulk building (MFT engine) ----

    /// Add a directory under `parent` without totals; call `finalize` when done.
    pub fn add_dir(&mut self, parent: u32, name: &[u16], modified: u32, flags: u8) -> u32 {
        let id = self.dirs.len() as u32;
        let name = self.push_name(name);
        self.dirs.push(DirNode::placeholder(
            parent,
            name,
            modified,
            flags | dflag::SCANNED,
        ));
        self.dirs[parent as usize].children.push(id);
        id
    }

    /// Set a directory's files (once per directory) during a bulk build.
    pub fn set_files(&mut self, id: u32, files: Vec<FileRec>) {
        let (n, _, _) = self.store_files(id, files);
        self.dirs[id as usize].file_count = n;
    }

    /// Like [`Tree::set_files`] but borrows names, avoiding a copy per file.
    pub fn set_file_views<'a>(&mut self, id: u32, files: impl Iterator<Item = FileView<'a>>) {
        let (n, _, _) = self.store_views(id, files);
        self.dirs[id as usize].file_count = n;
    }

    /// Compute all totals bottom-up after a bulk build.
    pub fn finalize(&mut self) {
        // Children always have larger ids than parents in a bulk build, so a reverse
        // pass sees every child before its parent.
        for d in self.dirs.iter_mut() {
            d.total_logical = d.own_logical;
            d.total_alloc = d.own_alloc;
            d.dir_count = 0;
        }
        self.dirs[0].flags |= dflag::SCANNED;
        for id in (1..self.dirs.len()).rev() {
            let d = &self.dirs[id];
            let (p, l, a, f, n) = (
                d.parent,
                d.total_logical,
                d.total_alloc,
                d.file_count,
                d.dir_count,
            );
            if p == NO_PARENT {
                continue;
            }
            let pd = &mut self.dirs[p as usize];
            pd.total_logical += l;
            pd.total_alloc += a;
            pd.file_count += f;
            pd.dir_count += n + 1;
        }
        self.version += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{DirBatch, FileRec, SubDir};

    const SEP: char = std::path::MAIN_SEPARATOR;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn file(name: &str, logical: u64, alloc: u64) -> FileRec {
        FileRec {
            name: w(name),
            logical,
            alloc,
            modified: 7,
            attrs: 0,
        }
    }
    fn sub(id: u32, name: &str) -> SubDir {
        SubDir {
            id,
            name: w(name),
            modified: 0,
            flags: 0,
        }
    }
    fn batch(id: u32, parent: u32, subdirs: Vec<SubDir>, files: Vec<FileRec>) -> DirBatch {
        DirBatch {
            id,
            parent,
            name: Vec::new(),
            subdirs,
            files,
            flags: 0,
        }
    }

    /// root(0) -> a(1) -> b(2) with one 100/4096 file in b.
    fn chain(keep_files: bool) -> Tree {
        let mut t = Tree::new("ROOT", keep_files);
        t.insert(batch(0, NO_PARENT, vec![sub(1, "a")], vec![]));
        t.insert(batch(1, 0, vec![sub(2, "b")], vec![]));
        t.insert(batch(2, 1, vec![], vec![file("f.bin", 100, 4096)]));
        t
    }

    #[test]
    fn insert_aggregates_to_ancestors() {
        let t = chain(true);
        for id in [0, 1, 2] {
            assert_eq!(t.dir(id).total_logical, 100, "dir {id}");
            assert_eq!(t.dir(id).total_alloc, 4096, "dir {id}");
            assert_eq!(t.dir(id).file_count, 1, "dir {id}");
        }
        assert_eq!(t.dir(0).dir_count, 2);
        assert_eq!(t.dir(1).dir_count, 1);
        assert_eq!(t.dir(2).dir_count, 0);
        assert_eq!(t.dir(2).own_alloc, 4096);
        assert_eq!(t.dir(1).own_alloc, 0);
        assert_eq!(t.files_of(2).len(), 1);
        assert_eq!(t.name(t.files_of(2)[0].name), "f.bin");
        assert_eq!(t.path_of(2), format!("ROOT{SEP}a{SEP}b"));
        assert_eq!(t.file_path(2, 0), format!("ROOT{SEP}a{SEP}b{SEP}f.bin"));
        assert_eq!(t.dir_name(1), "a");
        assert!(t.dir(2).flags & dflag::SCANNED != 0);
    }

    #[test]
    fn root_with_trailing_separator_is_not_doubled() {
        let mut t = Tree::new(&format!("C:{SEP}"), true);
        t.insert(batch(0, NO_PARENT, vec![sub(1, "x")], vec![]));
        assert_eq!(t.path_of(1), format!("C:{SEP}x"));
    }

    #[test]
    fn unscanned_child_exists_as_placeholder() {
        let mut t = Tree::new("R", true);
        t.insert(batch(0, NO_PARENT, vec![sub(5, "late")], vec![]));
        assert_eq!(t.dir(5).parent, 0);
        assert_eq!(t.dir_name(5), "late");
        assert_eq!(t.dir(5).flags & dflag::SCANNED, 0);
        assert_eq!(t.dir(0).children, vec![5]);
    }

    #[test]
    fn children_sorted_by_mode_desc() {
        let mut t = Tree::new("R", true);
        t.insert(batch(
            0,
            NO_PARENT,
            vec![sub(1, "x"), sub(2, "y"), sub(3, "z")],
            vec![],
        ));
        // x: big logical, small alloc (compressed); y: middle; z: small logical, big alloc.
        t.insert(batch(1, 0, vec![], vec![file("x", 1000, 10)]));
        t.insert(batch(2, 0, vec![], vec![file("y", 500, 500)]));
        t.insert(batch(3, 0, vec![], vec![file("z", 1, 4096)]));
        assert_eq!(
            t.children_sorted(0, SizeMode::Alloc).to_vec(),
            vec![3, 2, 1]
        );
        assert_eq!(
            t.children_sorted(0, SizeMode::Logical).to_vec(),
            vec![1, 2, 3]
        );
        assert_eq!(t.size(3, SizeMode::Alloc), 4096);
        assert_eq!(t.size(3, SizeMode::Logical), 1);
    }

    #[test]
    fn sort_cache_refreshes_after_new_data() {
        let mut t = Tree::new("R", true);
        t.insert(batch(0, NO_PARENT, vec![sub(1, "x"), sub(2, "y")], vec![]));
        t.insert(batch(1, 0, vec![], vec![file("x", 10, 10)]));
        assert_eq!(t.children_sorted(0, SizeMode::Alloc).to_vec(), vec![1, 2]);
        t.insert(batch(2, 0, vec![], vec![file("y", 99, 99)]));
        assert_eq!(t.children_sorted(0, SizeMode::Alloc).to_vec(), vec![2, 1]);
    }

    #[test]
    fn remove_subtree_subtracts_from_ancestors() {
        let mut t = chain(true);
        t.remove_subtree(1);
        assert_eq!(t.dir(0).total_alloc, 0);
        assert_eq!(t.dir(0).total_logical, 0);
        assert_eq!(t.dir(0).file_count, 0);
        assert_eq!(t.dir(0).dir_count, 0);
        assert!(!t.dir(0).children.contains(&1));
        assert!(t.dir(1).flags & dflag::REMOVED != 0);
    }

    #[test]
    fn remove_file_subtracts_from_dir_and_ancestors() {
        let mut t = chain(true);
        t.remove_file(2, 0);
        for id in [0, 1, 2] {
            assert_eq!(t.dir(id).total_alloc, 0, "dir {id}");
            assert_eq!(t.dir(id).file_count, 0, "dir {id}");
        }
        assert_eq!(t.dir(2).own_alloc, 0);
        assert!(t.files_of(2)[0].attrs & fattr::REMOVED != 0);
        // Removing twice is a no-op.
        t.remove_file(2, 0);
        assert_eq!(t.dir(0).file_count, 0);
    }

    #[test]
    fn low_memory_mode_keeps_counts_drops_files() {
        let t = chain(false);
        assert_eq!(t.dir(0).total_alloc, 4096);
        assert_eq!(t.dir(0).file_count, 1);
        assert!(t.files_of(2).is_empty());
        assert!(!t.keeps_files());
    }

    #[test]
    fn bulk_build_then_finalize_computes_totals() {
        let mut t = Tree::new("R", true);
        let a = t.add_dir(0, &w("a"), 0, 0);
        let b = t.add_dir(a, &w("b"), 0, 0);
        let c = t.add_dir(0, &w("c"), 0, 0);
        t.set_files(0, vec![file("r", 1, 1)]);
        t.set_files(b, vec![file("x", 10, 16), file("y", 20, 32)]);
        t.set_files(c, vec![file("z", 5, 8)]);
        t.finalize();
        assert_eq!(t.dir(0).total_logical, 36);
        assert_eq!(t.dir(0).total_alloc, 57);
        assert_eq!(t.dir(0).file_count, 4);
        assert_eq!(t.dir(0).dir_count, 3);
        assert_eq!(t.dir(a).total_alloc, 48);
        assert_eq!(t.dir(a).dir_count, 1);
        assert_eq!(t.files_of(b).len(), 2);
        assert_eq!(t.path_of(b), format!("R{SEP}a{SEP}b"));
        assert!(t.dir(b).flags & dflag::SCANNED != 0);
    }
}
