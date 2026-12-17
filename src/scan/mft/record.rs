//! Parser for one NTFS FILE record (MFT entry). Allocation-free in steady state:
//! the caller reuses one [`ParsedRecord`] for every record.

const REF_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;

const ATTR_STANDARD_INFORMATION: u32 = 0x10;
const ATTR_FILE_NAME: u32 = 0x30;
const ATTR_DATA: u32 = 0x80;
const ATTR_REPARSE_POINT: u32 = 0xC0;
const ATTR_END: u32 = 0xFFFF_FFFF;

const NS_DOS: u8 = 2;

#[derive(Clone, Copy, Debug, Default)]
pub struct NameAttr {
    /// Parent directory's record number (sequence number stripped).
    pub parent: u64,
    pub namespace: u8,
    start: u32,
    len: u32,
}

#[derive(Debug, Default)]
pub struct ParsedRecord {
    pub rec_no: u64,
    /// Base record number for extension records, 0 for base records.
    pub base: u64,
    pub is_dir: bool,
    pub link_count: u16,
    /// Win32 `FILE_ATTRIBUTE_*` from `$STANDARD_INFORMATION` (0 if absent).
    pub attrs: u32,
    /// Last write, seconds since 1980.
    pub modified: u32,
    /// Unnamed `$DATA` (logical, on-disk) from the segment starting at VCN 0.
    pub data: Option<(u64, u64)>,
    pub has_reparse: bool,
    /// Non-DOS names (one per hard link).
    pub names: Vec<NameAttr>,
    name_buf: Vec<u16>,
}

impl ParsedRecord {
    pub fn name(&self, i: usize) -> &[u16] {
        let n = self.names[i];
        &self.name_buf[n.start as usize..(n.start + n.len) as usize]
    }

    pub fn name_str(&self, i: usize) -> String {
        String::from_utf16_lossy(self.name(i))
    }

    fn reset(&mut self, rec_no: u64) {
        self.rec_no = rec_no;
        self.base = 0;
        self.is_dir = false;
        self.link_count = 0;
        self.attrs = 0;
        self.modified = 0;
        self.data = None;
        self.has_reparse = false;
        self.names.clear();
        self.name_buf.clear();
    }
}

#[inline]
fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
#[inline]
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
#[inline]
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// Verify and undo the update-sequence fixups in place.
///
/// The stride is always 512 bytes, whatever the volume's sector size: NTFS
/// uses 512-byte update-sequence strides even on 4K-native disks. `_sector`
/// is kept for call-site symmetry with the volume geometry.
pub(crate) fn apply_fixups(buf: &mut [u8], _sector: usize) -> Option<()> {
    const STRIDE: usize = 512;
    let usa_off = u16_at(buf, 4)? as usize;
    let usa_count = u16_at(buf, 6)? as usize;
    if usa_count == 0 || (usa_count - 1) * STRIDE > buf.len() {
        return None;
    }
    let usn = u16_at(buf, usa_off)?;
    for i in 1..usa_count {
        let end = i * STRIDE - 2;
        if u16_at(buf, end)? != usn {
            return None;
        }
        let orig = u16_at(buf, usa_off + i * 2)?;
        buf[end..end + 2].copy_from_slice(&orig.to_le_bytes());
    }
    Some(())
}

/// Parse one FILE record into `out`. Returns false for unused, corrupt or non-FILE records.
pub fn parse(buf: &mut [u8], rec_no: u64, sector: usize, out: &mut ParsedRecord) -> bool {
    out.reset(rec_no);
    parse_inner(buf, sector, out).is_some()
}

fn parse_inner(buf: &mut [u8], sector: usize, out: &mut ParsedRecord) -> Option<()> {
    if buf.get(0..4)? != b"FILE" {
        return None;
    }
    let flags = u16_at(buf, 0x16)?;
    if flags & 0x1 == 0 {
        return None;
    }
    apply_fixups(buf, sector)?;
    let buf = &*buf;
    out.is_dir = flags & 0x2 != 0;
    out.link_count = u16_at(buf, 0x12)?;
    out.base = u64_at(buf, 0x20)? & REF_MASK;
    let used = (u32_at(buf, 0x18)? as usize).min(buf.len());
    let mut off = u16_at(buf, 0x14)? as usize;
    let mut dos_fallback: Option<NameAttr> = None;
    while off + 16 <= used {
        let ty = u32_at(buf, off)?;
        if ty == ATTR_END {
            break;
        }
        let len = u32_at(buf, off + 4)? as usize;
        if len < 16 || off + len > used {
            return None;
        }
        let a = &buf[off..off + len];
        let non_resident = a[8] != 0;
        let name_len = a[9];
        match ty {
            ATTR_STANDARD_INFORMATION if !non_resident => {
                let v = resident_value(a)?;
                out.modified = crate::util::filetime_to_1980(u64_at(v, 8)? as i64);
                out.attrs = u32_at(v, 0x20)?;
            }
            ATTR_FILE_NAME if !non_resident => {
                let v = resident_value(a)?;
                let parent = u64_at(v, 0)? & REF_MASK;
                let n = *v.get(0x40)? as usize;
                let ns = *v.get(0x41)?;
                let chars = v.get(0x42..0x42 + n * 2)?;
                let start = out.name_buf.len() as u32;
                out.name_buf.extend(
                    chars
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c)),
                );
                let na = NameAttr {
                    parent,
                    namespace: ns,
                    start,
                    len: n as u32,
                };
                if ns == NS_DOS {
                    dos_fallback.get_or_insert(na);
                } else {
                    out.names.push(na);
                }
            }
            ATTR_DATA if name_len == 0 => {
                if non_resident {
                    let start_vcn = u64_at(a, 0x10)?;
                    if start_vcn == 0 {
                        let attr_flags = u16_at(a, 0x0C)?;
                        let mut alloc = u64_at(a, 0x28)?;
                        let size = u64_at(a, 0x30)?;
                        if attr_flags & (0x0001 | 0x8000) != 0 && len >= 0x48 {
                            alloc = u64_at(a, 0x40)?;
                        }
                        out.data = Some((size, alloc));
                    }
                } else {
                    out.data = Some((u32_at(a, 0x10)? as u64, 0));
                }
            }
            ATTR_REPARSE_POINT => out.has_reparse = true,
            _ => {}
        }
        off += len;
    }
    if out.names.is_empty()
        && let Some(d) = dos_fallback
    {
        out.names.push(d);
    }
    Some(())
}

fn resident_value(a: &[u8]) -> Option<&[u8]> {
    let vlen = u32_at(a, 0x10)? as usize;
    let voff = u16_at(a, 0x14)? as usize;
    a.get(voff..voff + vlen)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const SECTOR: usize = 512;
    const REC: usize = 1024;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// Resident attribute with an optional name.
    pub(crate) fn resident(ty: u32, name: &[u16], value: &[u8]) -> Vec<u8> {
        let name_off = 0x18usize;
        let value_off = (name_off + name.len() * 2 + 7) & !7;
        let len = (value_off + value.len() + 7) & !7;
        let mut a = vec![0u8; len];
        a[0..4].copy_from_slice(&ty.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[8] = 0;
        a[9] = name.len() as u8;
        a[0x0A..0x0C].copy_from_slice(&(name_off as u16).to_le_bytes());
        a[0x10..0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
        a[0x14..0x16].copy_from_slice(&(value_off as u16).to_le_bytes());
        for (i, c) in name.iter().enumerate() {
            a[name_off + i * 2..name_off + i * 2 + 2].copy_from_slice(&c.to_le_bytes());
        }
        a[value_off..value_off + value.len()].copy_from_slice(value);
        a
    }

    /// Non-resident unnamed $DATA.
    pub(crate) fn nonresident_data(
        vcn0: u64,
        alloc: u64,
        size: u64,
        compressed: Option<u64>,
    ) -> Vec<u8> {
        let len = 0x48usize;
        let mut a = vec![0u8; len];
        a[0..4].copy_from_slice(&0x80u32.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[8] = 1;
        a[0x0A..0x0C].copy_from_slice(&0x40u16.to_le_bytes());
        if compressed.is_some() {
            a[0x0C..0x0E].copy_from_slice(&0x0001u16.to_le_bytes());
        }
        a[0x10..0x18].copy_from_slice(&vcn0.to_le_bytes());
        a[0x20..0x22].copy_from_slice(&0x40u16.to_le_bytes());
        a[0x28..0x30].copy_from_slice(&alloc.to_le_bytes());
        a[0x30..0x38].copy_from_slice(&size.to_le_bytes());
        a[0x38..0x40].copy_from_slice(&size.to_le_bytes());
        a[0x40..0x48].copy_from_slice(&compressed.unwrap_or(0).to_le_bytes());
        a
    }

    pub(crate) fn file_name(parent: u64, name: &str, ns: u8) -> Vec<u8> {
        let n = w(name);
        let mut v = vec![0u8; 0x42 + n.len() * 2];
        v[0..8].copy_from_slice(&parent.to_le_bytes());
        v[0x40] = n.len() as u8;
        v[0x41] = ns;
        for (i, c) in n.iter().enumerate() {
            v[0x42 + i * 2..0x44 + i * 2].copy_from_slice(&c.to_le_bytes());
        }
        resident(0x30, &[], &v)
    }

    pub(crate) fn std_info(attrs: u32, modified_ft: i64) -> Vec<u8> {
        let mut v = vec![0u8; 0x48];
        v[8..16].copy_from_slice(&modified_ft.to_le_bytes());
        v[0x20..0x24].copy_from_slice(&attrs.to_le_bytes());
        resident(0x10, &[], &v)
    }

    /// A 1 KiB FILE record with update-sequence fixups applied (as on disk).
    pub(crate) fn make_record(flags: u16, base: u64, links: u16, attrs: &[Vec<u8>]) -> Vec<u8> {
        let mut r = vec![0u8; REC];
        r[0..4].copy_from_slice(b"FILE");
        let usa_off = 0x30u16;
        let usa_count = (REC / SECTOR + 1) as u16;
        r[4..6].copy_from_slice(&usa_off.to_le_bytes());
        r[6..8].copy_from_slice(&usa_count.to_le_bytes());
        r[0x12..0x14].copy_from_slice(&links.to_le_bytes());
        let first = 0x38u16;
        r[0x14..0x16].copy_from_slice(&first.to_le_bytes());
        r[0x16..0x18].copy_from_slice(&flags.to_le_bytes());
        r[0x20..0x28].copy_from_slice(&base.to_le_bytes());
        let mut off = first as usize;
        for a in attrs {
            r[off..off + a.len()].copy_from_slice(a);
            off += a.len();
        }
        r[off..off + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        r[0x18..0x1C].copy_from_slice(&((off + 8) as u32).to_le_bytes());
        r[0x1C..0x20].copy_from_slice(&(REC as u32).to_le_bytes());
        // Fixups: stash each sector's last two bytes in the USA, stamp the USN there.
        let usn: u16 = 0x0BAD;
        r[0x30..0x32].copy_from_slice(&usn.to_le_bytes());
        for s in 0..REC / SECTOR {
            let end = (s + 1) * SECTOR - 2;
            let orig = [r[end], r[end + 1]];
            r[0x32 + s * 2..0x34 + s * 2].copy_from_slice(&orig);
            r[end..end + 2].copy_from_slice(&usn.to_le_bytes());
        }
        r
    }

    fn parsed(mut r: Vec<u8>) -> Option<ParsedRecord> {
        let mut p = ParsedRecord::default();
        parse(&mut r, 77, SECTOR, &mut p).then_some(p)
    }

    #[test]
    fn fixups_applied_and_checked() {
        // Put a name across the first sector boundary so the fixup matters.
        let long = "n".repeat(220);
        let r = make_record(0x1, 0, 1, &[file_name(5, &long, 1)]);
        let p = parsed(r.clone()).expect("valid record");
        assert_eq!(p.name_str(0), long);
        let mut bad = r;
        bad[SECTOR * 2 - 1] ^= 0xFF; // corrupt second sector's USN copy
        assert!(parsed(bad).is_none());
    }

    #[test]
    fn unused_or_foreign_record_rejected() {
        assert!(parsed(make_record(0x0, 0, 1, &[])).is_none());
        let mut r = make_record(0x1, 0, 1, &[]);
        r[0..4].copy_from_slice(b"BAAD");
        assert!(parsed(r).is_none());
    }

    #[test]
    fn resident_data_size() {
        let p = parsed(make_record(0x1, 0, 1, &[resident(0x80, &[], &[1u8; 300])])).unwrap();
        assert_eq!(p.data, Some((300, 0)));
        assert!(!p.is_dir);
        assert_eq!(p.rec_no, 77);
    }

    #[test]
    fn nonresident_data_sizes() {
        let p = parsed(make_record(
            0x1,
            0,
            1,
            &[nonresident_data(0, 8192, 5000, None)],
        ))
        .unwrap();
        assert_eq!(p.data, Some((5000, 8192)));
        let p = parsed(make_record(
            0x1,
            0,
            1,
            &[nonresident_data(0, 65536, 60000, Some(4096))],
        ))
        .unwrap();
        assert_eq!(
            p.data,
            Some((60000, 4096)),
            "compressed uses compressed size on disk"
        );
        let p = parsed(make_record(
            0x1,
            0,
            1,
            &[nonresident_data(16, 8192, 5000, None)],
        ))
        .unwrap();
        assert_eq!(p.data, None, "continuation segment carries no sizes");
    }

    #[test]
    fn named_streams_ignored() {
        let ads = resident(0x80, &w("Zone.Identifier"), &[0u8; 26]);
        let p = parsed(make_record(0x1, 0, 1, &[ads])).unwrap();
        assert_eq!(p.data, None);
    }

    #[test]
    fn dos_name_skipped_when_win32_present() {
        let p = parsed(make_record(
            0x1,
            0,
            1,
            &[
                file_name(5, "LONGNA~1.TXT", 2),
                file_name(5, "LongName.txt", 1),
            ],
        ))
        .unwrap();
        assert_eq!(p.names.len(), 1);
        assert_eq!(p.name_str(0), "LongName.txt");
        assert_eq!(p.names[0].parent, 5);
    }

    #[test]
    fn hard_links_give_multiple_names_and_parent_is_masked() {
        let parent_with_seq = (3u64 << 48) | 1234;
        let p = parsed(make_record(
            0x1,
            0,
            2,
            &[
                file_name(parent_with_seq, "a.txt", 1),
                file_name(99, "b.txt", 0),
            ],
        ))
        .unwrap();
        assert_eq!(p.names.len(), 2);
        assert_eq!(p.names[0].parent, 1234);
        assert_eq!(p.names[1].parent, 99);
        assert_eq!(p.link_count, 2);
    }

    #[test]
    fn directory_flag_and_std_info() {
        let ft = (1_709_208_000i64 + 11_644_473_600) * 10_000_000;
        let p = parsed(make_record(0x3, 0, 1, &[std_info(0x2 | 0x400, ft)])).unwrap();
        assert!(p.is_dir);
        assert_eq!(p.attrs, 0x402);
        assert_eq!(crate::util::fmt_date(p.modified), "2024-02-29");
    }

    #[test]
    fn extension_record_reports_base() {
        let base = (7u64 << 48) | 42;
        let p = parsed(make_record(
            0x1,
            base,
            0,
            &[nonresident_data(0, 4096, 10, None)],
        ))
        .unwrap();
        assert_eq!(p.base, 42);
        assert_eq!(p.data, Some((10, 4096)));
    }

    #[test]
    fn reused_record_is_reset() {
        let mut p = ParsedRecord::default();
        let mut a = make_record(
            0x1,
            0,
            1,
            &[file_name(5, "first", 1), resident(0x80, &[], &[0; 9])],
        );
        assert!(parse(&mut a, 1, SECTOR, &mut p));
        let mut b = make_record(0x3, 0, 1, &[]);
        assert!(parse(&mut b, 2, SECTOR, &mut p));
        assert!(p.names.is_empty());
        assert_eq!(p.data, None);
        assert!(p.is_dir);
    }

    #[test]
    fn fixups_use_512_byte_stride_on_4k_sector_volumes() {
        // NTFS always protects records in 512-byte strides, even when the
        // volume reports 4096-byte sectors (4Kn disks).
        let mut r = make_record(0x1, 0, 1, &[]);
        assert!(apply_fixups(&mut r, 4096).is_some());
        assert_eq!(&r[SECTOR - 2..SECTOR], &[0, 0], "first stride restored");
        assert_eq!(
            &r[2 * SECTOR - 2..2 * SECTOR],
            &[0, 0],
            "second stride restored"
        );
        let mut p = ParsedRecord::default();
        let mut r2 = make_record(0x1, 0, 1, &[]);
        assert!(parse(&mut r2, 5, 4096, &mut p));
    }
}
