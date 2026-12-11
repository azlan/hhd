//! Intel HEX and Motorola S-Record import/export (with undefined gaps),
//! plus C source-code export -- the data-exchange formats from HxD's
//! File > Import / Export menus.

use crate::document::{HexDocument, Offset};
use std::io::{self, Write};

fn hex2(v: u8) -> String {
    format!("{v:02X}")
}

// -- Intel HEX -------------------------------------------------------------

fn parse_hex_bytes(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 {
        return Err("odd number of hex digits".into());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let hi = (b[i] as char).to_digit(16);
        let lo = (b[i + 1] as char).to_digit(16);
        match (hi, lo) {
            (Some(h), Some(l)) => out.push((h * 16 + l) as u8),
            _ => return Err(format!("invalid hex digit in '{}'", &s[i..i + 2])),
        }
        i += 2;
    }
    Ok(out)
}

/// Import Intel HEX text (8/16/20/32-bit addressing via record types
/// 02/04) into a sparse document; gaps become undefined regions.
pub fn import_intel_hex(text: &str) -> Result<HexDocument, String> {
    let mut base: u64 = 0;
    let mut segments: Vec<(Offset, Vec<u8>)> = Vec::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let body = line
            .strip_prefix(':')
            .ok_or_else(|| format!("line {}: Intel HEX record must start with ':'", lineno + 1))?;
        let bytes = parse_hex_bytes(body).map_err(|e| format!("line {}: {e}", lineno + 1))?;
        if bytes.len() < 5 {
            return Err(format!("line {}: record too short", lineno + 1));
        }
        let count = bytes[0] as usize;
        if bytes.len() != count + 5 {
            return Err(format!("line {}: byte count mismatch", lineno + 1));
        }
        let sum: u8 = bytes.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        if sum != 0 {
            return Err(format!("line {}: checksum error", lineno + 1));
        }
        let addr = ((bytes[1] as u64) << 8) | bytes[2] as u64;
        let rectype = bytes[3];
        let data = &bytes[4..4 + count];
        match rectype {
            0x00 => segments.push((base + addr, data.to_vec())),
            0x01 => break,
            0x02 => {
                if count != 2 {
                    return Err(format!("line {}: bad extended segment record", lineno + 1));
                }
                base = (((data[0] as u64) << 8) | data[1] as u64) << 4;
            }
            0x04 => {
                if count != 2 {
                    return Err(format!("line {}: bad extended linear record", lineno + 1));
                }
                base = (((data[0] as u64) << 8) | data[1] as u64) << 16;
            }
            0x03 | 0x05 => { /* start address: ignored */ }
            other => return Err(format!("line {}: unknown record type {other:#x}", lineno + 1)),
        }
    }
    Ok(HexDocument::from_sparse(segments))
}

/// Import ETL Extended text (HxD's ".eef" format): lines of the form
/// `X<type:1 digit><address:8 hex><length:2 hex><data><checksum:2 hex?>`.
/// Type 0 carries data at the 32-bit address, type 1 ends the file, other
/// types are skipped. The trailing checksum field is accepted but not
/// verified (its exact definition could not be probed conclusively).
pub fn import_etl(text: &str) -> Result<HexDocument, String> {
    let mut segments: Vec<(Offset, Vec<u8>)> = Vec::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let ln = lineno + 1;
        let bytes = line.as_bytes();
        let rectype = bytes.get(1).copied();
        if bytes.first() != Some(&b'X') || !matches!(rectype, Some(b'0'..=b'9')) {
            let found: String = line.chars().take(2).collect();
            return Err(format!(
                "line {ln}, column 1: An ETL extended record type was expected (X0 to X9) but found \"{found}\"."
            ));
        }
        let rectype = rectype.unwrap() - b'0';
        let rest = &line[2..];
        let need_hex = |s: &str, what: &str| -> Result<Vec<u8>, String> {
            parse_hex_bytes(s).map_err(|_| {
                format!("line {ln}: Two hexadecimal digits in the range of 00-FF were expected ({what}), but found \"{s}\".")
            })
        };
        if rest.len() < 10 {
            return Err(format!(
                "line {ln}, column {}: Two hexadecimal digits in the range of 00-FF were expected, but found \"{}\".",
                line.len(),
                &rest[rest.len().saturating_sub(2)..]
            ));
        }
        let addr_bytes = need_hex(&rest[..8], "address")?;
        let addr = u32::from_be_bytes(addr_bytes.try_into().unwrap()) as u64;
        let len_bytes = need_hex(&rest[8..10], "length")?;
        let count = len_bytes[0] as usize;
        let data_end = 10 + count * 2;
        if rest.len() < data_end {
            return Err(format!(
                "line {ln}, column {}: Two hexadecimal digits in the range of 00-FF were expected, but found \"{}\"",
                rest.len() + 2,
                ""
            ));
        }
        let data = need_hex(&rest[10..data_end], "data")?;
        let trailing = &rest[data_end..];
        if !trailing.is_empty() && trailing.len() != 2 {
            return Err(format!("line {ln}: trailing characters after record data"));
        }
        if !trailing.is_empty() {
            need_hex(trailing, "checksum")?;
        }
        match rectype {
            0 => segments.push((addr, data)),
            1 => break,
            _ => { /* other record types: skipped */ }
        }
    }
    Ok(HexDocument::from_sparse(segments))
}

fn intel_record(out: &mut impl Write, count: u8, addr: u16, rectype: u8, data: &[u8]) -> io::Result<()> {
    let mut sum = count
        .wrapping_add((addr >> 8) as u8)
        .wrapping_add(addr as u8)
        .wrapping_add(rectype);
    let mut s = format!(":{:02X}{:04X}{:02X}", count, addr, rectype);
    for &b in data {
        s.push_str(&hex2(b));
        sum = sum.wrapping_add(b);
    }
    s.push_str(&hex2(sum.wrapping_neg()));
    s.push_str("\r\n");
    out.write_all(s.as_bytes())
}

/// Export a range as Intel HEX (32-bit addressing). Undefined gaps break
/// records. `start_addr` is the address corresponding to `start`.
pub fn export_intel_hex<W: Write>(
    doc: &HexDocument,
    start: Offset,
    len: u64,
    start_addr: u64,
    bytes_per_line: usize,
    out: &mut W,
) -> io::Result<()> {
    let bpl = bytes_per_line.clamp(1, 255);
    let mut upper: u64 = u64::MAX; // force an initial type-04 record
    for (off, piece) in doc.pieces_in_range(start, len) {
        if piece.undefined {
            continue;
        }
        let mut addr = start_addr + (off - start);
        let mut remaining = piece.len;
        let mut doc_pos = off;
        while remaining > 0 {
            let hi = addr >> 16;
            if hi != upper && hi <= 0xFFFF {
                upper = hi;
                intel_record(out, 2, 0, 0x04, &[(hi >> 8) as u8, hi as u8])?;
            }
            let in_block = 0x10000 - (addr & 0xFFFF);
            let n = (bpl as u64).min(remaining).min(in_block) as usize;
            let mut buf = vec![0u8; n];
            doc.read_at(doc_pos, &mut buf)?;
            intel_record(out, n as u8, (addr & 0xFFFF) as u16, 0x00, &buf)?;
            addr += n as u64;
            remaining -= n as u64;
            doc_pos += n as u64;
        }
    }
    out.write_all(b":00000001FF\r\n")?;
    Ok(())
}

// -- Motorola S-Record -----------------------------------------------------

/// Import S-Record text (S1/S2/S3 data, S5 counts and S7/S8/S9 ignored)
/// into a sparse document.
pub fn import_srecord(text: &str) -> Result<HexDocument, String> {
    let mut segments: Vec<(Offset, Vec<u8>)> = Vec::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if !line.starts_with('S') || line.len() < 4 {
            return Err(format!("line {}: bad S-Record", lineno + 1));
        }
        let ty = line[1..2].chars().next().unwrap();
        let bytes = parse_hex_bytes(&line[2..]).map_err(|e| format!("line {}: {e}", lineno + 1))?;
        if bytes.is_empty() {
            return Err(format!("line {}: record too short", lineno + 1));
        }
        // checksum: low byte of sum of all bytes incl. checksum is 0xFF
        let sum: u8 = bytes.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        if sum != 0xFF {
            return Err(format!("line {}: checksum error", lineno + 1));
        }
        let count = bytes[0] as usize;
        if bytes.len() != count + 1 {
            return Err(format!("line {}: byte count mismatch", lineno + 1));
        }
        let addr_len = match ty {
            '1' | '7' => 2,
            '2' | '8' => 3,
            '3' | '9' => 4,
            '0' | '5' | '6' => 2,
            other => return Err(format!("line {}: unknown record type S{other}", lineno + 1)),
        };
        if bytes.len() < 1 + addr_len + 1 {
            return Err(format!("line {}: record too short", lineno + 1));
        }
        let mut addr: u64 = 0;
        for &b in &bytes[1..1 + addr_len] {
            addr = (addr << 8) | b as u64;
        }
        let data = &bytes[1 + addr_len..bytes.len() - 1];
        if matches!(ty, '1' | '2' | '3') && !data.is_empty() {
            segments.push((addr, data.to_vec()));
        }
    }
    Ok(HexDocument::from_sparse(segments))
}

fn srecord_record(out: &mut impl Write, ty: char, addr: u64, addr_len: usize, data: &[u8]) -> io::Result<()> {
    let count = (addr_len + data.len() + 1) as u8;
    let mut sum = count as u32;
    let mut s = format!("S{ty}{:02X}", count);
    for i in (0..addr_len).rev() {
        let b = (addr >> (8 * i)) as u8;
        s.push_str(&hex2(b));
        sum += b as u32;
    }
    for &b in data {
        s.push_str(&hex2(b));
        sum += b as u32;
    }
    s.push_str(&hex2((!sum) as u8));
    s.push_str("\r\n");
    out.write_all(s.as_bytes())
}

/// Export a range as Motorola S-Records, choosing S1/S2/S3 by the highest
/// address used. Undefined gaps break records.
pub fn export_srecord<W: Write>(
    doc: &HexDocument,
    start: Offset,
    len: u64,
    start_addr: u64,
    bytes_per_line: usize,
    out: &mut W,
) -> io::Result<()> {
    let bpl = bytes_per_line.clamp(1, 250);
    let end_addr = start_addr + len;
    let (ty, addr_len) = if end_addr <= 0x10000 {
        ('1', 2)
    } else if end_addr <= 0x1_000_000 {
        ('2', 3)
    } else {
        ('3', 4)
    };
    // S0 header (empty data, address 0): S0030000FC
    out.write_all(b"S0030000FC\r\n")?;
    for (off, piece) in doc.pieces_in_range(start, len) {
        if piece.undefined {
            continue;
        }
        let mut addr = start_addr + (off - start);
        let mut remaining = piece.len;
        let mut doc_pos = off;
        while remaining > 0 {
            let n = (bpl as u64).min(remaining) as usize;
            let mut buf = vec![0u8; n];
            doc.read_at(doc_pos, &mut buf)?;
            srecord_record(out, ty, addr, addr_len, &buf)?;
            addr += n as u64;
            remaining -= n as u64;
            doc_pos += n as u64;
        }
    }
    // Termination record with entry point 0 (S9 for S1 files, S8 for S2, S7 for S3).
    let (tty, tlen) = match ty {
        '1' => ('9', 4usize),
        '2' => ('8', 3usize),
        _ => ('7', 4usize),
    };
    srecord_record(out, tty, 0, tlen, &[])?;
    Ok(())
}

// -- C source export -------------------------------------------------------

/// Export a range as a C array initializer (`static const unsigned char`).
pub fn export_c_array<W: Write>(
    doc: &HexDocument,
    start: Offset,
    len: u64,
    name: &str,
    bytes_per_line: usize,
    out: &mut W,
) -> io::Result<()> {
    let bpl = bytes_per_line.max(1);
    let ident: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let ident = if ident.is_empty() { "data".to_string() } else { ident };
    writeln!(out, "/* StartOffset(h): {start:X}, Length: {len} */")?;
    writeln!(out, "static const unsigned char {ident}[] = {{")?;
    let actual = len.min(doc.len().saturating_sub(start));
    let mut pos = start;
    let mut first = true;
    while pos < start + actual {
        let n = (bpl as u64).min(start + actual - pos) as usize;
        let data = doc.read_range(pos, n as u64)?;
        let mut line = String::new();
        for (i, b) in data.iter().enumerate() {
            if i > 0 {
                line.push_str(", ");
            }
            if !first || i > 0 {
                // separator handled by the ", " above; keep formatting simple
            }
            line.push_str(&format!("0x{b:02X}"));
        }
        if pos + (n as u64) < start + actual {
            line.push(',');
        }
        writeln!(out, "    {line}")?;
        first = false;
        pos += n as u64;
    }
    writeln!(out, "}};")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intel_hex_roundtrip_with_gap() -> io::Result<()> {
        let doc = HexDocument::from_sparse(vec![(0x100, b"Hello".to_vec()), (0x110, vec![0x21])]);
        let mut text = Vec::new();
        export_intel_hex(&doc, 0, doc.len(), 0, 16, &mut text)?;
        let s = String::from_utf8(text).unwrap();
        assert!(s.contains(":020000040000FA"), "missing ext-linear record:\n{s}");
        assert!(s.contains(":00000001FF"));
        let back = import_intel_hex(&s).unwrap();
        assert_eq!(back.len(), 0x111);
        assert_eq!(back.read_range(0x100, 5).unwrap(), b"Hello");
        assert_eq!(back.read_range(0x110, 1).unwrap(), vec![0x21]);
        assert!(back.is_undefined(0x108));
        Ok(())
    }

    #[test]
    fn intel_hex_known_record() {
        // ":10010000214601360121470136007EFE09D2190140" is the classic example
        let text = ":10010000214601360121470136007EFE09D2190140\n:00000001FF\n";
        let doc = import_intel_hex(text).unwrap();
        assert_eq!(doc.read_range(0x100, 4).unwrap(), vec![0x21, 0x46, 0x01, 0x36]);
    }

    #[test]
    fn srecord_roundtrip() -> io::Result<()> {
        let doc = HexDocument::from_memory(b"Hello, S-record world!".to_vec());
        let mut text = Vec::new();
        export_srecord(&doc, 0, doc.len(), 0, 16, &mut text)?;
        let s = String::from_utf8(text).unwrap();
        let back = import_srecord(&s).unwrap();
        assert_eq!(back.read_range(0, doc.len()).unwrap(), b"Hello, S-record world!");
        assert!(s.starts_with("S0030000FC"), "{s}");
        Ok(())
    }

    #[test]
    fn etl_import_best_effort() {
        // X<type><addr:8hex><len:2hex><data><checksum:2hex>
        let text = "X00000000004DEADBEEF24\nX10000000000FF\n";
        let doc = import_etl(text).unwrap();
        assert_eq!(doc.read_range(0, 4).unwrap(), vec![0xDE, 0xAD, 0xBE, 0xEF]);
        // sparse gap before a second record at 0x100
        let text2 = "X00000000002AABBCC\nX00000010001EE\n";
        let doc2 = import_etl(text2).unwrap();
        assert_eq!(doc2.read_range(0x100, 1).unwrap(), vec![0xEE]);
        assert!(import_etl("hello\n").is_err());
    }

    #[test]
    fn c_array_export() -> io::Result<()> {
        let doc = HexDocument::from_memory(vec![0xDE, 0xAD, 0xBE, 0xEF]);
        let mut out = Vec::new();
        export_c_array(&doc, 0, 4, "my-data", 4, &mut out)?;
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("my_data[]"));
        assert!(s.contains("0xDE"));
        assert!(s.contains("0xEF"));
        Ok(())
    }
}
