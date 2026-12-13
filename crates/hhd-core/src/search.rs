//! Byte-pattern search / replace over a [`HexDocument`], streaming in
//! 64 KiB chunks so it works on multi-gigabyte files. Patterns are plain
//! byte slices; the frontend turns text/hex input into bytes.

use crate::document::{DocResult, HexDocument, Offset};
use crate::inspector::{encode_value, Endian, ValueKind};

const CHUNK: u64 = 64 * 1024;

fn find_in_slice(hay: &[u8], needle: &[u8], case_insensitive: bool) -> Vec<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let first = needle[0].to_ascii_lowercase();
    let mut i = 0usize;
    while i + needle.len() <= hay.len() {
        // quick first-byte filter
        let cand = hay[i];
        let first_ok = if case_insensitive {
            cand.to_ascii_lowercase() == first
        } else {
            cand == needle[0]
        };
        if first_ok {
            let matched = if case_insensitive {
                hay[i..i + needle.len()]
                    .iter()
                    .zip(needle)
                    .all(|(a, b)| a.eq_ignore_ascii_case(b))
            } else {
                &hay[i..i + needle.len()] == needle
            };
            if matched {
                out.push(i);
            }
        }
        i += 1;
    }
    out
}

/// All occurrences of `pattern` at or after `start`, optionally capped.
pub fn find_all_from(
    doc: &HexDocument,
    pattern: &[u8],
    start: Offset,
    case_insensitive: bool,
    limit: Option<usize>,
) -> DocResult<Vec<Offset>> {
    let mut results = Vec::new();
    if pattern.is_empty() {
        return Ok(results);
    }
    // Search defined ranges only: undefined bytes (sparse gaps,
    // unreadable RAM regions) read as zero but are not real data —
    // matches there (or spanning a gap) must not be reported.
    let total = doc.len();
    if start >= total {
        return Ok(results);
    }
    let overlap = (pattern.len() as u64).saturating_sub(1);
    for (seg_start, seg_len) in doc.defined_ranges() {
        let seg_end = seg_start + seg_len;
        if seg_end <= start {
            continue;
        }
        let mut pos = start.max(seg_start);
        let mut prev_tail: Vec<u8> = Vec::new();
        while pos < seg_end {
            let want = CHUNK.min(seg_end - pos);
            let chunk = doc.read_range(pos, want)?;
            // Search window = previous tail + this chunk; the tail
            // belongs to the previous position, so drop hits fully
            // inside the tail. The tail never crosses into the
            // previous segment (reset per segment), so matches
            // cannot span an undefined gap.
            let mut window = Vec::with_capacity(prev_tail.len() + chunk.len());
            window.extend_from_slice(&prev_tail);
            window.extend_from_slice(&chunk);
            let window_start = pos - prev_tail.len() as u64;
            for hit in find_in_slice(&window, pattern, case_insensitive) {
                let abs = window_start + hit as u64;
                if abs >= start && results.last() != Some(&abs) {
                    results.push(abs);
                    if let Some(l) = limit {
                        if results.len() >= l {
                            return Ok(results);
                        }
                    }
                }
            }
            if chunk.len() <= overlap as usize {
                prev_tail = chunk;
            } else {
                prev_tail = chunk[chunk.len() - overlap as usize..].to_vec();
            }
            pos += want.max(1);
        }
    }
    Ok(results)
}

/// Next occurrence at or after `start` (forward), or at/before `start`
/// ending at `start` (backward) -- both in logical document coordinates.
pub fn find_next(
    doc: &HexDocument,
    pattern: &[u8],
    start: Offset,
    forward: bool,
    case_insensitive: bool,
) -> DocResult<Option<Offset>> {
    if pattern.is_empty() {
        return Ok(None);
    }
    if forward {
        let mut v = find_all_from(doc, pattern, start, case_insensitive, Some(1))?;
        return Ok(v.pop());
    }
    // Backward: scan from the beginning, keeping the last hit <= start.
    // (Occurrences before `start` only; callers pass caret-1 style starts
    // when they want strictly-before semantics.)
    let all = find_all_from(doc, pattern, 0, case_insensitive, None)?;
    Ok(all.into_iter().rev().find(|&o| o <= start))
}

/// Replace every occurrence of `pattern` with `replacement` (which may be a
/// different length) as a single undo group. Returns the count replaced.
pub fn replace_all(
    doc: &mut HexDocument,
    pattern: &[u8],
    replacement: &[u8],
    case_insensitive: bool,
) -> DocResult<usize> {
    let hits = find_all_from(doc, pattern, 0, case_insensitive, None)?;
    let count = hits.len();
    if count == 0 || pattern.is_empty() {
        return Ok(0);
    }
    doc.begin_group();
    for &off in hits.iter().rev() {
        doc.replace(off, pattern.len() as u64, replacement)?;
    }
    doc.end_group();
    Ok(count)
}

/// Parse a hex pattern like HxD's search box: `"DE AD BE EF"`, `"DEADBEEF"`
/// or `"0xDE 0xAD"`. Spaces and `,`/`-` separators are ignored.
pub fn parse_hex_pattern(input: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',' && *c != '-')
        .collect();
    let cleaned = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))
        .unwrap_or(&cleaned);
    if cleaned.is_empty() {
        return Err("empty hex pattern".into());
    }
    if cleaned.len() % 2 != 0 {
        return Err("hex pattern must have an even number of digits".into());
    }
    let mut out = Vec::with_capacity(cleaned.len() / 2);
    let b = cleaned.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let hi = (b[i] as char).to_digit(16);
        let lo = (b[i + 1] as char).to_digit(16);
        match (hi, lo) {
            (Some(h), Some(l)) => out.push((h * 16 + l) as u8),
            _ => return Err(format!("invalid hex digit in pattern: {}", &cleaned[i..i + 2])),
        }
        i += 2;
    }
    Ok(out)
}

/// Parse pasted hex-dump text: strips per-line offset columns
/// (e.g. `00000010  48 65 6C 6C 6F  |Hello|`), keeps hex byte tokens.
pub fn parse_hex_dump(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.split('|').next().unwrap_or(line);
        let toks: Vec<&str> = line.split_whitespace().collect();
        let start = if toks.len() >= 2
            && toks[0].len() >= 4
            && toks[0].chars().all(|c| c.is_ascii_hexdigit())
            && toks[1..].iter().all(|t| t.len() == 2)
        {
            1 // first token is the row offset
        } else {
            0
        };
        for tok in &toks[start..] {
            if tok.len() == 2 {
                if let Ok(b) = u8::from_str_radix(tok, 16) {
                    out.push(b);
                }
            }
        }
    }
    out
}

// -- integer / float search patterns (HxD Find dialog tabs) ----------------

/// Floating-point search shapes (HxD "Floating point number" tab).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatKind {
    F32,
    Real48,
    F64,
    Float80,
}

/// Encode a decimal integer search value into byte patterns. `bits = None`
/// is HxD's "(any)": one pattern per width (8/16/24/32/64). Signed and
/// unsigned interpretations share two's-complement bytes, so a value in
/// range for either yields one pattern per width.
pub fn encode_int_patterns(
    text: &str,
    bits: Option<u32>,
    endian: Endian,
) -> Result<Vec<Vec<u8>>, String> {
    let widths: Vec<u32> = match bits {
        Some(b) => vec![b],
        None => vec![8, 16, 24, 32, 64],
    };
    let mut out: Vec<Vec<u8>> = Vec::new();
    for w in widths {
        for signed in [true, false] {
            if let Ok(bytes) = encode_value(ValueKind::Int { bits: w, signed }, text, endian, false) {
                if !out.contains(&bytes) {
                    out.push(bytes);
                }
            }
        }
    }
    if out.is_empty() {
        Err(format!("invalid integer: {text}"))
    } else {
        Ok(out)
    }
}

/// Encode a decimal float search value into its byte pattern. (HxD's
/// float search always encodes little-endian, ignoring its byte-order
/// setting; frontends here pass the inspector byte order instead.)
pub fn encode_float_pattern(
    kind: FloatKind,
    text: &str,
    endian: Endian,
) -> Result<Vec<u8>, String> {
    match kind {
        FloatKind::F32 => encode_value(ValueKind::Float32, text, endian, false),
        FloatKind::F64 => encode_value(ValueKind::Float64, text, endian, false),
        FloatKind::Real48 => {
            let v: f64 = text.trim().parse().map_err(|_| format!("invalid float: {text}"))?;
            let mut b = encode_real48(v);
            if endian == Endian::Big {
                b.reverse();
            }
            Ok(b.to_vec())
        }
        FloatKind::Float80 => {
            let v: f64 = text.trim().parse().map_err(|_| format!("invalid float: {text}"))?;
            let mut b = encode_float80(v);
            if endian == Endian::Big {
                b.reverse();
            }
            Ok(b.to_vec())
        }
    }
}

/// Split a positive finite f64 into (fraction, exp) with value = f * 2^e
/// and f in [0.5, 1).
fn frexp_norm(v: f64) -> (f64, i32) {
    let mut f = v;
    let mut e: i32 = 0;
    while f >= 1.0 {
        f *= 0.5;
        e += 1;
    }
    while f < 0.5 {
        f *= 2.0;
        e -= 1;
    }
    (f, e)
}

/// Turbo Pascal / Delphi 48-bit Real (little-endian bit layout): mantissa
/// 39 bits (integer bit explicit), exponent 8 bits at bit 39 (bias 129),
/// sign at bit 47. Deliberately NOT HxD-compatible: live-probed HxD 2.5
/// Real search emits [exp8][mantissa52>>13 LE] with the implicit bit
/// dropped ("1.5" -> 81 00 00 00 00 40, which decodes to 1.0) — an HxD
/// encoder bug we don't replicate; the standard TP encoding stays.
fn encode_real48(v: f64) -> [u8; 6] {
    if v == 0.0 {
        return [0u8; 6];
    }
    let sign: u64 = if v.is_sign_negative() { 1 } else { 0 };
    if !v.is_finite() {
        let mant: u64 = if v.is_nan() { 1 << 38 } else { 0 };
        let bits = mant | (0xFFu64 << 39) | (sign << 47);
        return bits.to_le_bytes()[..6].try_into().unwrap();
    }
    let (f, e) = frexp_norm(v.abs());
    let mut mant = (f * 549755813888.0 /* 2^39 */).round() as u64;
    let mut exp = e + 128;
    if mant >= (1u64 << 39) {
        mant >>= 1;
        exp += 1;
    }
    if exp < 0 {
        return [0u8; 6];
    }
    if exp > 255 {
        let bits: u64 = (0xFFu64 << 39) | (sign << 47);
        return bits.to_le_bytes()[..6].try_into().unwrap();
    }
    let bits = mant | ((exp as u64) << 39) | (sign << 47);
    bits.to_le_bytes()[..6].try_into().unwrap()
}

/// x87 80-bit extended precision (little-endian): 64-bit mantissa with
/// explicit integer bit, then sign|exponent (bias 16383) as u16 LE.
/// Deliberately NOT HxD-compatible: live-probed HxD 2.5 Extended search
/// emits the float64 pattern (8 bytes; verified for 1.5 and 0.1) — an
/// HxD encoder bug we don't replicate; standard x87 stays.
fn encode_float80(v: f64) -> [u8; 10] {
    let mut out = [0u8; 10];
    let sign: u16 = if v.is_sign_negative() { 0x8000 } else { 0 };
    if v == 0.0 {
        out[9] = (sign >> 8) as u8;
        return out;
    }
    if !v.is_finite() {
        let mant: u64 = if v.is_nan() {
            0xC000_0000_0000_0000
        } else {
            0x8000_0000_0000_0000
        };
        out[..8].copy_from_slice(&mant.to_le_bytes());
        out[8..10].copy_from_slice(&(sign | 0x7FFF).to_le_bytes());
        return out;
    }
    let (f, e) = frexp_norm(v.abs());
    // value = (2f) * 2^(e-1); mantissa64 = 2f * 2^63 = f * 2^64 (exact)
    let mant = (f * 18446744073709551616.0 /* 2^64 */) as u64;
    let exp = (e - 1 + 16383) as u16;
    out[..8].copy_from_slice(&mant.to_le_bytes());
    out[8..10].copy_from_slice(&(sign | exp).to_le_bytes());
    out
}

/// Format bytes as a hex dump (offset column, hex bytes, ASCII gutter),
/// for clipboard "copy as hex dump" and CLI use.
pub fn format_hex_dump(data: &[u8], base_offset: Offset, bytes_per_row: usize) -> String {
    let bpr = bytes_per_row.max(1);
    let mut s = String::new();
    for (i, row) in data.chunks(bpr).enumerate() {
        s.push_str(&format!("{:08X}  ", base_offset + (i * bpr) as u64));
        for (j, b) in row.iter().enumerate() {
            if j > 0 {
                s.push(' ');
            }
            s.push_str(&format!("{b:02X}"));
        }
        if row.len() < bpr {
            for _ in row.len()..bpr {
                s.push_str("   ");
            }
        }
        s.push_str("  |");
        for b in row {
            s.push(crate::encoding::display_char(*b, crate::encoding::TextCharset::WindowsAnsi));
        }
        s.push_str("|\n");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_pattern_parsing() {
        assert_eq!(parse_hex_pattern("DE AD").unwrap(), vec![0xDE, 0xAD]);
        assert_eq!(parse_hex_pattern("deadbeef").unwrap(), vec![0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(parse_hex_pattern("0x41,42").unwrap(), vec![0x41, 0x42]);
        assert!(parse_hex_pattern("ABC").is_err());
        assert!(parse_hex_pattern("ZZ").is_err());
    }

    #[test]
    fn find_and_replace() {
        let mut d = HexDocument::from_memory(b"ab AB abab".to_vec());
        let hits = find_all_from(&d, b"ab", 0, false, None).unwrap();
        assert_eq!(hits, vec![0, 6, 8]);
        let ci = find_all_from(&d, b"ab", 0, true, None).unwrap();
        assert_eq!(ci, vec![0, 3, 6, 8]);
        assert_eq!(find_next(&d, b"ab", 1, true, false).unwrap(), Some(6));
        assert_eq!(find_next(&d, b"ab", 7, false, false).unwrap(), Some(6));
        let n = replace_all(&mut d, b"ab", b"XYZ", false).unwrap();
        assert_eq!(n, 3);
        assert_eq!(d.read_range(0, d.len()).unwrap(), b"XYZ AB XYZXYZ");
        let _ = d.undo(); // one group
        assert_eq!(d.read_range(0, d.len()).unwrap(), b"ab AB abab");
    }

    #[test]
    fn match_across_chunk_boundary() {
        // pattern straddles the internal 64 KiB chunk boundary
        let mut data = vec![0u8; 64 * 1024 + 4];
        data[64 * 1024 - 1] = 0xAA;
        data[64 * 1024] = 0xBB;
        data[64 * 1024 + 1] = 0xCC;
        let d = HexDocument::from_memory(data);
        let hits = find_all_from(&d, &[0xAA, 0xBB, 0xCC], 0, false, None).unwrap();
        assert_eq!(hits, vec![64 * 1024 - 1]);
    }

    #[test]
    fn search_excludes_undefined() {
        // Defined "AB" at 0 and "CD" at 0x100, undefined gap between.
        let d = HexDocument::from_sparse(vec![
            (0, b"AB".to_vec()),
            (0x100, b"CD".to_vec()),
        ]);
        // Zero patterns live only in the gap (reads as zeros) -> no hits.
        assert!(find_all_from(&d, &[0, 0], 0, false, None).unwrap().is_empty());
        // Pattern spanning defined -> gap must not match.
        assert!(find_all_from(&d, b"AB\x00", 0, false, None).unwrap().is_empty());
        // Pattern spanning gap -> defined must not match.
        assert!(find_all_from(&d, b"\x00\x00CD", 0, false, None).unwrap().is_empty());
        // Genuine in-segment hits still found.
        assert_eq!(find_all_from(&d, b"AB", 0, false, None).unwrap(), vec![0]);
        assert_eq!(find_all_from(&d, b"CD", 0, false, None).unwrap(), vec![0x100]);
        assert_eq!(find_next(&d, b"CD", 0, true, false).unwrap(), Some(0x100));
        assert_eq!(find_next(&d, b"AB", 0x100, false, false).unwrap(), Some(0));
    }

    #[test]
    fn hex_dump_paste_parsing() {
        let paste = "00000000  48 65 6C 6C 6F  |Hello|\n00000010  21        |!|\n";
        assert_eq!(parse_hex_dump(paste), b"Hello!");
        let dump = format_hex_dump(b"Hello!", 0x10, 4);
        assert!(dump.contains("00000010"));
        assert!(dump.contains("48 65 6C 6C"));
    }

    #[test]
    fn int_patterns_any_and_signed() {
        let any = encode_int_patterns("10", None, Endian::Little).unwrap();
        assert!(any.contains(&vec![0x0A]), "{any:?}");
        assert!(any.contains(&vec![0x0A, 0x00, 0x00, 0x00]), "{any:?}");
        assert_eq!(encode_int_patterns("-1", Some(8), Endian::Little).unwrap(), vec![vec![0xFF]]);
        assert_eq!(encode_int_patterns("200", Some(8), Endian::Little).unwrap(), vec![vec![0xC8]]);
        assert!(encode_int_patterns("99999999999999999999", Some(8), Endian::Little).is_err());
    }

    #[test]
    fn float_patterns() {
        assert_eq!(
            encode_float_pattern(FloatKind::F32, "1.5", Endian::Little).unwrap(),
            vec![0x00, 0x00, 0xC0, 0x3F]
        );
        assert_eq!(
            encode_float_pattern(FloatKind::F64, "1.5", Endian::Big).unwrap(),
            vec![0x3F, 0xF8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
        );
        assert_eq!(encode_real48(1.5), [0, 0, 0, 0, 0xE0, 0x40]);
        assert_eq!(encode_real48(0.0), [0u8; 6]);
        assert_eq!(encode_float80(1.5), [0, 0, 0, 0, 0, 0, 0, 0xC0, 0xFF, 0x3F]);
        assert_eq!(encode_float80(1.0), [0, 0, 0, 0, 0, 0, 0, 0x80, 0xFF, 0x3F]);
    }
}
