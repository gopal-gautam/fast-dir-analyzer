//! CSV export of folder totals.

use std::io::{self, Write};

use crate::scan::dflag;
use crate::tree::{SizeMode, Tree};
use crate::util::fmt_date;

fn field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// One row per folder under `root` (pre-order, largest first by `mode`),
/// down to `max_depth` levels below `root` (0 = unlimited).
pub fn write_csv(
    t: &mut Tree,
    root: u32,
    max_depth: u32,
    mode: SizeMode,
    w: &mut impl Write,
) -> io::Result<()> {
    let mut w = io::BufWriter::new(w);
    writeln!(
        w,
        "path,logical_bytes,allocated_bytes,files,folders,modified"
    )?;
    let mut stack = vec![(root, 0u32)];
    while let Some((d, depth)) = stack.pop() {
        let n = t.dir(d);
        writeln!(
            w,
            "{},{},{},{},{},{}",
            field(&t.path_of(d)),
            n.total_logical,
            n.total_alloc,
            n.file_count,
            n.dir_count,
            fmt_date(n.modified)
        )?;
        if max_depth == 0 || depth < max_depth {
            let kids: Vec<u32> = t.children_sorted(d, mode).to_vec();
            for &k in kids.iter().rev() {
                if t.dir(k).flags & dflag::REMOVED == 0 {
                    stack.push((k, depth + 1));
                }
            }
        }
    }
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{DirBatch, FileRec, SubDir};
    use crate::tree::NO_PARENT;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn sample() -> Tree {
        let mut t = Tree::new("R", true);
        let f = |s| FileRec {
            name: w("f"),
            logical: s,
            alloc: s + 1,
            modified: 0,
            attrs: 0,
        };
        t.insert(DirBatch {
            id: 0,
            parent: NO_PARENT,
            subdirs: vec![
                SubDir {
                    id: 1,
                    name: w("a,b \"q\""),
                    modified: 0,
                    flags: 0,
                },
                SubDir {
                    id: 2,
                    name: w("small"),
                    modified: 0,
                    flags: 0,
                },
            ],
            ..Default::default()
        });
        t.insert(DirBatch {
            id: 1,
            parent: 0,
            subdirs: vec![SubDir {
                id: 3,
                name: w("deep"),
                modified: 0,
                flags: 0,
            }],
            files: vec![f(100)],
            ..Default::default()
        });
        t.insert(DirBatch {
            id: 2,
            parent: 0,
            files: vec![f(5)],
            ..Default::default()
        });
        t.insert(DirBatch {
            id: 3,
            parent: 1,
            files: vec![f(7)],
            ..Default::default()
        });
        t
    }

    fn csv(t: &mut Tree, depth: u32) -> Vec<String> {
        let mut out = Vec::new();
        write_csv(t, 0, depth, SizeMode::Logical, &mut out).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn csv_header_rows_sorted_and_quoted() {
        let mut t = sample();
        let sep = std::path::MAIN_SEPARATOR;
        let l = csv(&mut t, 0);
        assert_eq!(
            l[0],
            "path,logical_bytes,allocated_bytes,files,folders,modified"
        );
        assert_eq!(l[1], "R,112,115,3,3,");
        assert_eq!(l[2], format!("\"R{sep}a,b \"\"q\"\"\",107,109,2,1,"));
        assert_eq!(l[3], format!("\"R{sep}a,b \"\"q\"\"{sep}deep\",7,8,1,0,"));
        assert_eq!(l[4], format!("R{sep}small,5,6,1,0,"));
        assert_eq!(l.len(), 5);
    }

    #[test]
    fn csv_respects_max_depth() {
        let mut t = sample();
        assert_eq!(csv(&mut t, 1).len(), 1 + 3, "root + 2 children");
    }
}
