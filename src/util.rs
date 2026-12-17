//! Small formatting and string helpers.

/// Human-readable size in binary units with one decimal (`"1.5 GiB"`).
pub fn fmt_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1024.0;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", UNITS[i])
}

/// Integer with thousands separators (`"1,234,567"`).
pub fn fmt_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Lowercased extension of a UTF-16 file name, `""` if none.
/// Leading-dot names (`.gitignore`) and trailing dots have no extension.
pub fn ext_of(name: &[u16]) -> String {
    match name.iter().rposition(|&c| c == b'.' as u16) {
        Some(0) | None => String::new(),
        Some(p) if p + 1 == name.len() => String::new(),
        Some(p) => String::from_utf16_lossy(&name[p + 1..]).to_lowercase(),
    }
}

/// Seconds since 1980-01-01 UTC → `"YYYY-MM-DD"` (empty for 0).
pub fn fmt_date(secs_since_1980: u32) -> String {
    if secs_since_1980 == 0 {
        return String::new();
    }
    // Days since 1970-01-01, then civil-from-days (Howard Hinnant).
    let days = (secs_since_1980 as i64 + 315_532_800) / 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Windows FILETIME (100 ns since 1601) → seconds since 1980 (0 if earlier/unknown).
pub fn filetime_to_1980(ft: i64) -> u32 {
    const EPOCH_1980_FT_SECS: i64 = 11_960_035_200; // 1601→1980 in seconds
    let secs = ft / 10_000_000 - EPOCH_1980_FT_SECS;
    secs.clamp(0, u32::MAX as i64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn fmt_size_binary_units() {
        assert_eq!(fmt_size(0), "0 B");
        assert_eq!(fmt_size(1023), "1023 B");
        assert_eq!(fmt_size(1536), "1.5 KiB");
        assert_eq!(fmt_size(1536 * 1024 * 1024), "1.5 GiB");
        assert_eq!(fmt_size(5 * 1024u64.pow(4)), "5.0 TiB");
    }

    #[test]
    fn ext_of_lowercases_and_handles_dotfiles() {
        assert_eq!(ext_of(&w("A.TXT")), "txt");
        assert_eq!(ext_of(&w("archive.tar.gz")), "gz");
        assert_eq!(ext_of(&w(".gitignore")), "");
        assert_eq!(ext_of(&w("Makefile")), "");
        assert_eq!(ext_of(&w("trailing.")), "");
    }

    #[test]
    fn dates_round_trip_from_filetime() {
        // 2024-02-29 12:00:00 UTC as FILETIME.
        let unix = 1_709_208_000i64;
        let ft = (unix + 11_644_473_600) * 10_000_000;
        assert_eq!(fmt_date(filetime_to_1980(ft)), "2024-02-29");
        assert_eq!(fmt_date(0), "");
        assert_eq!(filetime_to_1980(0), 0);
    }

    #[test]
    fn fmt_count_thousands() {
        assert_eq!(fmt_count(0), "0");
        assert_eq!(fmt_count(1234567), "1,234,567");
    }
}
