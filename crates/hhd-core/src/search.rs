//! Byte-pattern search / replace over a [`HexDocument`], streaming in
//! 64 KiB chunks so it works on multi-gigabyte files. Patterns are plain
//! byte slices; the frontend turns text/hex input into bytes.

use crate::document::{DocResult, HexDocument, Offset};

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
    let total = doc.len();
    if start >= total {
        return Ok(results);
    }
    let overlap = (pattern.len() as u64).saturating_sub(1);
    let mut pos = start;
    let mut prev_tail: Vec<u8> = Vec::new();
    while pos < total {
        let want = CHUNK.min(total - pos);
        let chunk = doc.read_range(pos, want)?;
        // Search window = previous tail + this chunk; the tail belongs to
        // the previous position, so drop hits fully inside the tail.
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
    fn hex_dump_paste_parsing() {
        let paste = "00000000  48 65 6C 6C 6F  |Hello|\n00000010  21        |!|\n";
        assert_eq!(parse_hex_dump(paste), b"Hello!");
        let dump = format_hex_dump(b"Hello!", 0x10, 4);
        assert!(dump.contains("00000010"));
        assert!(dump.contains("48 65 6C 6C"));
    }
}
