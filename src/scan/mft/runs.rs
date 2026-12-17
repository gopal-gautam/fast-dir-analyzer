//! NTFS data-run (cluster run list) decoding and locating `$MFT`'s own extents.

use super::record::apply_fixups;

/// Decode a run list into absolute `(lcn, cluster_count)` extents.
/// Sparse runs are rejected (they cannot occur in `$MFT`).
pub fn decode_runs(mut b: &[u8]) -> Option<Vec<(i64, u64)>> {
    let mut out = Vec::new();
    let mut lcn: i64 = 0;
    loop {
        let h = *b.first()?;
        if h == 0 {
            return Some(out);
        }
        let len_sz = (h & 0x0F) as usize;
        let off_sz = (h >> 4) as usize;
        if len_sz == 0 || len_sz > 8 || off_sz == 0 || off_sz > 8 || b.len() < 1 + len_sz + off_sz {
            return None;
        }
        let mut len = 0u64;
        for i in 0..len_sz {
            len |= (b[1 + i] as u64) << (8 * i);
        }
        let mut off = 0i64;
        for i in 0..off_sz {
            off |= (b[1 + len_sz + i] as i64) << (8 * i);
        }
        // Sign-extend.
        let shift = 64 - 8 * off_sz as u32;
        off = (off << shift) >> shift;
        lcn += off;
        out.push((lcn, len));
        b = &b[1 + len_sz + off_sz..];
    }
}

#[derive(Debug)]
pub struct MftExtents {
    pub runs: Vec<(i64, u64)>,
    /// Clusters described by `runs` (compare against the MFT's size).
    pub clusters_covered: u64,
}

/// Find the unnamed non-resident `$DATA` of record 0 (`$MFT`) and decode its runs.
pub fn mft_extents(rec0: &mut [u8], sector: usize) -> Option<MftExtents> {
    if rec0.get(0..4)? != b"FILE" {
        return None;
    }
    apply_fixups(rec0, sector)?;
    let rd16 = |o: usize| Some(u16::from_le_bytes(rec0.get(o..o + 2)?.try_into().ok()?));
    let rd32 = |o: usize| Some(u32::from_le_bytes(rec0.get(o..o + 4)?.try_into().ok()?));
    let mut off = rd16(0x14)? as usize;
    let used = (rd32(0x18)? as usize).min(rec0.len());
    while off + 16 <= used {
        let ty = rd32(off)?;
        if ty == 0xFFFF_FFFF {
            break;
        }
        let len = rd32(off + 4)? as usize;
        if len < 16 || off + len > used {
            return None;
        }
        let a = &rec0[off..off + len];
        if ty == 0x80 && a[8] != 0 && a[9] == 0 {
            let run_off = u16::from_le_bytes([a[0x20], a[0x21]]) as usize;
            let runs = decode_runs(a.get(run_off..)?)?;
            let clusters_covered = runs.iter().map(|r| r.1).sum();
            return Some(MftExtents {
                runs,
                clusters_covered,
            });
        }
        off += len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::mft::record::tests::{SECTOR, make_record};

    #[test]
    fn decodes_positive_and_negative_offsets() {
        // len 0x10 @ +0x0100 ; len 8 @ -16 (relative) ; end
        let runs = decode_runs(&[0x21, 0x10, 0x00, 0x01, 0x11, 0x08, 0xF0, 0x00]).unwrap();
        assert_eq!(runs, vec![(256, 16), (240, 8)]);
    }

    #[test]
    fn rejects_truncated_and_sparse() {
        assert!(decode_runs(&[0x21, 0x10]).is_none());
        assert!(
            decode_runs(&[0x01, 0x10, 0x00]).is_none(),
            "sparse run in $MFT is invalid"
        );
    }

    #[test]
    fn finds_mft_data_runs_in_record_zero() {
        // Non-resident unnamed $DATA with a run list at 0x40.
        let mut a = vec![0u8; 0x50];
        a[0..4].copy_from_slice(&0x80u32.to_le_bytes());
        a[4..8].copy_from_slice(&0x50u32.to_le_bytes());
        a[8] = 1;
        a[0x18..0x20].copy_from_slice(&15u64.to_le_bytes()); // last VCN
        a[0x20..0x22].copy_from_slice(&0x40u16.to_le_bytes());
        a[0x28..0x30].copy_from_slice(&(16u64 * 4096).to_le_bytes());
        a[0x30..0x38].copy_from_slice(&(16u64 * 4096).to_le_bytes());
        a[0x40..0x45].copy_from_slice(&[0x21, 0x10, 0x00, 0x0C, 0x00]);
        let mut rec = make_record(0x1, 0, 1, &[a]);
        let m = mft_extents(&mut rec, SECTOR).unwrap();
        assert_eq!(m.runs, vec![(0x0C00, 16)]);
        assert_eq!(m.clusters_covered, 16);
    }
}
