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
    /// Absolute `(lcn, cluster_count)` runs in VCN order.
    pub runs: Vec<(i64, u64)>,
    /// Clusters described by `runs` (compare against the MFT's size).
    pub clusters_covered: u64,
}

/// Volume geometry needed to locate `$MFT`'s pieces.
pub struct Geometry {
    pub cluster: u64,
    pub rec_size: usize,
    pub sector: usize,
}

/// Reads `len` bytes of the volume at byte offset `off`.
pub type ReadAt<'a> = dyn FnMut(u64, usize) -> Option<Vec<u8>> + 'a;

const ATTR_LIST: u32 = 0x20;
const DATA: u32 = 0x80;

#[inline]
fn rd16(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
#[inline]
fn rd32(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
#[inline]
fn rd64(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// Attributes of a fixed-up FILE record as `(type, bytes)`.
fn attributes(rec: &[u8]) -> Option<Vec<(u32, &[u8])>> {
    let mut out = Vec::new();
    let mut off = rd16(rec, 0x14)? as usize;
    let used = (rd32(rec, 0x18)? as usize).min(rec.len());
    while off + 16 <= used {
        let ty = rd32(rec, off)?;
        if ty == 0xFFFF_FFFF {
            break;
        }
        let len = rd32(rec, off + 4)? as usize;
        if len < 16 || off + len > used {
            return None;
        }
        out.push((ty, &rec[off..off + len]));
        off += len;
    }
    Some(out)
}

/// `(lowest_vcn, runs)` of an unnamed non-resident attribute.
fn nonresident_runs(a: &[u8]) -> Option<(u64, Vec<(i64, u64)>)> {
    if a.get(8) != Some(&1) || a.get(9) != Some(&0) {
        return None;
    }
    let vcn0 = rd64(a, 0x10)?;
    let run_off = rd16(a, 0x20)? as usize;
    Some((vcn0, decode_runs(a.get(run_off..)?)?))
}

/// Read `len` bytes starting at byte `off` of a file laid out by `segments`.
fn read_mapped(
    segments: &[(u64, Vec<(i64, u64)>)],
    cluster: u64,
    mut off: u64,
    len: usize,
    read: &mut ReadAt,
) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let vcn = off / cluster;
        let (lcn, run_end) = segments.iter().find_map(|(vcn0, runs)| {
            let mut start = *vcn0;
            for &(lcn, n) in runs {
                if vcn >= start && vcn < start + n {
                    return Some((lcn as u64 + (vcn - start), start + n));
                }
                start += n;
            }
            None
        })?;
        let within = off % cluster;
        let avail = (run_end - vcn) * cluster - within;
        let take = avail.min((len - out.len()) as u64) as usize;
        out.extend(read(lcn * cluster + within, take)?);
        off += take as u64;
    }
    Some(out)
}

/// Locate all of `$MFT`'s extents from record 0. When `$DATA` is split across
/// extension records (a fragmented MFT), follows record 0's `$ATTRIBUTE_LIST`
/// (resident or not) and reads those records through `read`.
pub fn mft_extents(rec0: &mut [u8], g: &Geometry, read: &mut ReadAt) -> Result<MftExtents, String> {
    const BAD: &str = "cannot decode $MFT record 0";
    if rec0.get(0..4) != Some(b"FILE") {
        return Err(BAD.into());
    }
    apply_fixups(rec0, g.sector).ok_or(BAD)?;
    let mut segments = Vec::new();
    let mut list = None;
    for (ty, a) in attributes(rec0).ok_or(BAD)? {
        match ty {
            DATA => segments.extend(nonresident_runs(a)),
            ATTR_LIST if a[8] == 0 => {
                let len = rd32(a, 0x10).ok_or(BAD)? as usize;
                let off = rd16(a, 0x14).ok_or(BAD)? as usize;
                list = Some(a.get(off..off + len).ok_or(BAD)?.to_vec());
            }
            ATTR_LIST => {
                let (vcn0, runs) = nonresident_runs(a).ok_or(BAD)?;
                let size = rd64(a, 0x30).ok_or(BAD)? as usize;
                let seg = [(vcn0, runs)];
                list = Some(
                    read_mapped(&seg, g.cluster, 0, size, read)
                        .ok_or("cannot read $MFT attribute list")?,
                );
            }
            _ => {}
        }
    }

    // Extension records holding further $DATA pieces.
    let mut pending: Vec<u64> = Vec::new();
    if let Some(list) = &list {
        let mut o = 0;
        while o + 0x1A <= list.len() {
            let ty = rd32(list, o).ok_or(BAD)?;
            let len = rd16(list, o + 4).ok_or(BAD)? as usize;
            if len == 0 {
                break;
            }
            let rec = rd64(list, o + 0x10).ok_or(BAD)? & 0xFFFF_FFFF_FFFF;
            if ty == DATA && list[o + 6] == 0 && rec != 0 && !pending.contains(&rec) {
                pending.push(rec);
            }
            o += len;
        }
    }
    // A record can only be read once the pieces covering it are known.
    while !pending.is_empty() {
        let before = pending.len();
        let mut i = 0;
        while i < pending.len() {
            let off = pending[i] * g.rec_size as u64;
            let Some(mut r) = read_mapped(&segments, g.cluster, off, g.rec_size, read) else {
                i += 1;
                continue;
            };
            if r.get(0..4) != Some(b"FILE") || apply_fixups(&mut r, g.sector).is_none() {
                return Err(format!("bad $MFT extension record {}", pending[i]));
            }
            let found: Vec<_> = attributes(&r)
                .ok_or(BAD)?
                .into_iter()
                .filter(|(ty, _)| *ty == DATA)
                .filter_map(|(_, a)| nonresident_runs(a))
                .collect();
            if found.is_empty() {
                return Err(format!("$MFT extension record {} has no data", pending[i]));
            }
            segments.extend(found);
            pending.swap_remove(i);
        }
        if pending.len() == before {
            return Err("cannot locate $MFT extension records".into());
        }
    }

    segments.sort_by_key(|s| s.0);
    let mut runs = Vec::new();
    let mut next_vcn = 0u64;
    for (vcn0, r) in segments {
        if vcn0 != next_vcn {
            return Err("gap in $MFT run list".into());
        }
        next_vcn += r.iter().map(|x| x.1).sum::<u64>();
        runs.extend(r);
    }
    if runs.is_empty() {
        return Err("$MFT has no data runs".into());
    }
    Ok(MftExtents {
        runs,
        clusters_covered: next_vcn,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::mft::record::tests::{SECTOR, make_record, resident};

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

    const CL: u64 = 1024;

    fn geo() -> Geometry {
        Geometry {
            cluster: CL,
            rec_size: 1024,
            sector: SECTOR,
        }
    }

    /// Unnamed non-resident `$DATA` piece starting at `vcn0` with raw run bytes.
    fn mft_data(vcn0: u64, run_bytes: &[u8]) -> Vec<u8> {
        let mut a = vec![0u8; 0x50];
        a[0..4].copy_from_slice(&0x80u32.to_le_bytes());
        a[4..8].copy_from_slice(&0x50u32.to_le_bytes());
        a[8] = 1;
        a[0x10..0x18].copy_from_slice(&vcn0.to_le_bytes());
        a[0x20..0x22].copy_from_slice(&0x40u16.to_le_bytes());
        a[0x40..0x40 + run_bytes.len()].copy_from_slice(run_bytes);
        a
    }

    /// `$ATTRIBUTE_LIST` entries for `$DATA` pieces: (starting VCN, record number).
    fn list_value(entries: &[(u64, u64)]) -> Vec<u8> {
        let mut v = Vec::new();
        for &(vcn, rec) in entries {
            let mut e = vec![0u8; 0x20];
            e[0..4].copy_from_slice(&0x80u32.to_le_bytes());
            e[4..6].copy_from_slice(&0x20u16.to_le_bytes());
            e[7] = 0x1A;
            e[8..16].copy_from_slice(&vcn.to_le_bytes());
            e[16..24].copy_from_slice(&rec.to_le_bytes());
            v.extend(e);
        }
        v
    }

    /// In-memory volume of 64 clusters.
    struct Vol(Vec<u8>);
    impl Vol {
        fn new() -> Self {
            Vol(vec![0u8; 64 * CL as usize])
        }
        fn put(&mut self, lcn: u64, bytes: &[u8]) {
            let o = (lcn * CL) as usize;
            self.0[o..o + bytes.len()].copy_from_slice(bytes);
        }
        fn reader(&self) -> impl FnMut(u64, usize) -> Option<Vec<u8>> + '_ {
            |off, len| {
                self.0
                    .get(off as usize..off as usize + len)
                    .map(<[u8]>::to_vec)
            }
        }
    }

    #[test]
    fn finds_mft_data_runs_in_record_zero() {
        // Unfragmented: one $DATA in record 0, no attribute list.
        let mut rec = make_record(0x1, 0, 1, &[mft_data(0, &[0x21, 0x10, 0x00, 0x0C, 0x00])]);
        let vol = Vol::new();
        let m = mft_extents(&mut rec, &geo(), &mut vol.reader()).unwrap();
        assert_eq!(m.runs, vec![(0x0C00, 16)]);
        assert_eq!(m.clusters_covered, 16);
    }

    /// $MFT in two pieces: VCN 0..4 at LCN 10 (records 0-3), VCN 4..8 at LCN 30,
    /// the second piece described by extension record 2.
    fn fragmented(list_attr: Vec<u8>, vol: &mut Vol) -> Vec<u8> {
        let ext = make_record(0x1, 0, 0, &[mft_data(4, &[0x11, 0x04, 0x1E, 0x00])]);
        vol.put(12, &ext); // record 2 = VCN 2 = LCN 10 + 2
        make_record(
            0x1,
            0,
            1,
            &[list_attr, mft_data(0, &[0x11, 0x04, 0x0A, 0x00])],
        )
    }

    #[test]
    fn follows_resident_attribute_list_to_extension_records() {
        let mut vol = Vol::new();
        let list = resident(0x20, &[], &list_value(&[(0, 0), (4, 2)]));
        let mut rec0 = fragmented(list, &mut vol);
        let m = mft_extents(&mut rec0, &geo(), &mut vol.reader()).unwrap();
        assert_eq!(m.runs, vec![(10, 4), (30, 4)]);
        assert_eq!(m.clusters_covered, 8);
    }

    #[test]
    fn follows_non_resident_attribute_list() {
        let mut vol = Vol::new();
        let value = list_value(&[(0, 0), (4, 2)]);
        vol.put(40, &value);
        // Non-resident $ATTRIBUTE_LIST: one cluster at LCN 40.
        let mut list = mft_data(0, &[0x11, 0x01, 0x28, 0x00]);
        list[0..4].copy_from_slice(&0x20u32.to_le_bytes());
        list[0x30..0x38].copy_from_slice(&(value.len() as u64).to_le_bytes());
        let mut rec0 = fragmented(list, &mut vol);
        let m = mft_extents(&mut rec0, &geo(), &mut vol.reader()).unwrap();
        assert_eq!(m.runs, vec![(10, 4), (30, 4)]);
    }

    #[test]
    fn missing_extension_record_is_an_error() {
        let mut vol = Vol::new();
        // Points at record 3, which holds no $DATA piece.
        let list = resident(0x20, &[], &list_value(&[(0, 0), (4, 3)]));
        let mut rec0 = fragmented(list, &mut vol);
        assert!(mft_extents(&mut rec0, &geo(), &mut vol.reader()).is_err());
    }
}
