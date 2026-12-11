//! Data inspector: interpret the bytes at the caret as integers, floats,
//! dates/times, characters, GUID and x86/x86-64 disassembly -- the rows of
//! HxD's right-hand "Special editors" pane. Pure functions over a document
//! range; the frontend only formats/edits what this returns.

use crate::document::{HexDocument, Offset};
use crate::encoding::decode_char;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endian {
    Little,
    Big,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Binary,
    Int { bits: u32, signed: bool },
    Leb128 { signed: bool },
    AnsiChar,
    WideChar,
    Utf8CodePoint,
    Float32,
    Float64,
    OleTime,
    FileTime,
    DosDate,
    DosTime,
    DosDateTime,
    TimeT32,
    TimeT64,
    Guid,
    Disassembly { bits: u32 },
}

#[derive(Debug, Clone)]
pub struct InspectorRow {
    pub label: String,
    pub display: String,
    pub kind: ValueKind,
    /// Bytes this interpretation occupies (for array navigation/editing).
    pub byte_len: usize,
    pub editable: bool,
    /// Target for the "go to:" link, if the value is a valid offset.
    pub goto_offset: Option<Offset>,
}

const INVALID: &str = "Invalid";

// -- date helpers (proleptic Gregorian, days since 1970-01-01) ------------

pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = ((m + 9) % 12) as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn fmt_datetime(epoch_days: i64, secs_of_day: i64) -> Option<String> {
    if !(0..86400).contains(&secs_of_day) {
        return None;
    }
    let (y, m, d) = civil_from_days(epoch_days);
    if !(1..=9999).contains(&y) {
        return None;
    }
    Some(format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60
    ))
}

fn fmt_unix(secs: i64) -> Option<String> {
    let days = secs.div_euclid(86400);
    let sod = secs.rem_euclid(86400);
    fmt_datetime(days, sod)
}

fn dos_date(u: u16) -> Option<String> {
    let day = (u & 0x1F) as u32;
    let month = ((u >> 5) & 0xF) as u32;
    let year = 1980 + ((u >> 9) & 0x7F) as i64;
    if month == 0 || month > 12 || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    fmt_datetime(days_from_civil(year, month, day), 0)
}

fn dos_time_secs(u: u16) -> Option<i64> {
    let sec = ((u & 0x1F) * 2) as i64;
    let min = ((u >> 5) & 0x3F) as i64;
    let hour = ((u >> 11) & 0x1F) as i64;
    if hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    Some(hour * 3600 + min * 60 + sec)
}

fn fmt_dos_time(u: u16) -> Option<String> {
    let s = dos_time_secs(u)?;
    Some(format!(
        "{:02}:{:02}:{:02}",
        s / 3600,
        (s % 3600) / 60,
        s % 60
    ))
}

fn fmt_dos_datetime(time_u: u16, date_u: u16) -> Option<String> {
    let day = (date_u & 0x1F) as u32;
    let month = ((date_u >> 5) & 0xF) as u32;
    let year = 1980 + ((date_u >> 9) & 0x7F) as i64;
    if month == 0 || month > 12 || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let sod = dos_time_secs(time_u)?;
    fmt_datetime(days_from_civil(year, month, day), sod)
}

fn fmt_ole(v: f64) -> Option<String> {
    if !v.is_finite() || v < 0.0 || v > 2_958_465.0 {
        return None;
    }
    let days = v.floor() as i64;
    let secs = (v.fract() * 86400.0).round() as i64;
    let (days, secs) = if secs >= 86400 {
        (days + 1, secs - 86400)
    } else {
        (days, secs)
    };
    fmt_datetime(days_from_civil(1899, 12, 30) + days, secs)
}

fn fmt_filetime(ticks: u64) -> Option<String> {
    let secs_total = (ticks / 10_000_000) as i64;
    fmt_unix(days_from_civil(1601, 1, 1) * 86400 + secs_total)
}

// -- integer helpers -------------------------------------------------------

fn read_uint(bytes: &[u8], endian: Endian) -> u128 {
    let mut v: u128 = 0;
    match endian {
        Endian::Little => {
            for (i, &b) in bytes.iter().enumerate() {
                v |= (b as u128) << (8 * i);
            }
        }
        Endian::Big => {
            for &b in bytes {
                v = (v << 8) | b as u128;
            }
        }
    }
    v
}

fn sign_extend(v: u128, bits: u32) -> i128 {
    let shift = 128 - bits;
    ((v << shift) as i128) >> shift
}

/// Decode ULEB128. Returns (value, bytes consumed).
pub fn decode_uleb128(bytes: &[u8]) -> Option<(u128, usize)> {
    let mut v: u128 = 0;
    let mut shift = 0u32;
    for (i, &b) in bytes.iter().enumerate() {
        if shift >= 128 {
            return None;
        }
        v |= ((b & 0x7F) as u128) << shift;
        shift += 7;
        if b & 0x80 == 0 {
            return Some((v, i + 1));
        }
        if i >= 18 {
            return None;
        }
    }
    None
}

/// Decode signed LEB128. Returns (value, bytes consumed).
pub fn decode_sleb128(bytes: &[u8]) -> Option<(i128, usize)> {
    let mut v: i128 = 0;
    let mut shift = 0u32;
    for (i, &b) in bytes.iter().enumerate() {
        if shift >= 127 {
            return None;
        }
        v |= ((b & 0x7F) as i128) << shift;
        shift += 7;
        if b & 0x80 == 0 {
            if shift < 128 && (b & 0x40) != 0 {
                v |= -1i128 << shift;
            }
            return Some((v, i + 1));
        }
        if i >= 18 {
            return None;
        }
    }
    None
}

pub fn encode_uleb128(mut v: u128) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut b = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
    out
}

pub fn encode_sleb128(mut v: i128) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut b = (v & 0x7F) as u8;
        v >>= 7;
        let done = (v == 0 && (b & 0x40) == 0) || (v == -1 && (b & 0x40) != 0);
        if !done {
            b |= 0x80;
        }
        out.push(b);
        if done {
            break;
        }
    }
    out
}

fn disassemble(bytes: &[u8], ip: u64, bits: u32) -> Option<String> {
    use iced_x86::{Decoder, DecoderOptions, Formatter, IntelFormatter};
    let mut decoder = Decoder::with_ip(bits, bytes, ip, DecoderOptions::NONE);
    let instr = decoder.decode();
    if instr.is_invalid() {
        return None;
    }
    let mut fmt = IntelFormatter::default();
    let mut out = String::new();
    fmt.format(&instr, &mut out);
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

// -- main entry ------------------------------------------------------------

/// Interpret bytes at `offset`. Rows whose bytes run past EOF show
/// "Invalid", exactly like HxD. `byte_len` is what array navigation steps
/// by and what an inspector edit replaces.
pub fn inspect(doc: &HexDocument, offset: Offset, endian: Endian, hex_basis: bool) -> Vec<InspectorRow> {
    let total = doc.len();
    let avail = |n: usize| -> Option<Vec<u8>> {
        if offset >= total || (n as u64) > total - offset {
            None
        } else {
            doc.read_range(offset, n as u64).ok().filter(|v| v.len() == n)
        }
    };
    let avail_upto = |n: usize| -> Vec<u8> {
        if offset >= total {
            Vec::new()
        } else {
            doc.read_range(offset, (n as u64).min(total - offset))
                .unwrap_or_default()
        }
    };
    let goto_abs = |v: u128| -> Option<Offset> {
        if v <= total as u128 {
            Some(v as u64)
        } else {
            None
        }
    };
    let goto_rel = |v: i128| -> Option<Offset> {
        let t = offset as i128 + v;
        if t >= 0 && t <= total as i128 {
            Some(t as u64)
        } else {
            None
        }
    };
    let fmt_int = |v: i128, signed: bool| -> String {
        if hex_basis {
            if signed && v < 0 {
                format!("-{v:X}", v = v.unsigned_abs())
            } else {
                format!("{v:X}")
            }
        } else {
            format!("{v}")
        }
    };

    let mut rows: Vec<InspectorRow> = Vec::new();
    let mut push = |label: &str,
                    display: Option<String>,
                    kind: ValueKind,
                    byte_len: usize,
                    editable: bool,
                    goto: Option<Offset>| {
        rows.push(InspectorRow {
            label: label.to_string(),
            display: display.unwrap_or_else(|| INVALID.to_string()),
            kind,
            byte_len,
            editable,
            goto_offset: goto,
        });
    };

    // Binary (bit sequence)
    push(
        "Binary (8 bit)",
        avail(1).map(|b| format!("{:08b}", b[0])),
        ValueKind::Binary,
        1,
        true,
        None,
    );

    // Integers 8/16/24/32/64, signed then unsigned per width (HxD order)
    for &bits in &[8u32, 16, 24, 32, 64] {
        let n = (bits / 8) as usize;
        let bytes = avail(n);
        let (sv, uv) = match &bytes {
            Some(b) => {
                let u = read_uint(b, endian);
                (sign_extend(u, bits), u)
            }
            None => (0, 0),
        };
        push(
            &format!("Int{bits}"),
            bytes.as_ref().map(|_| fmt_int(sv, true)),
            ValueKind::Int {
                bits,
                signed: true,
            },
            n,
            true,
            bytes.as_ref().and_then(|_| goto_rel(sv)),
        );
        push(
            &format!("UInt{bits}"),
            bytes.as_ref().map(|_| fmt_int(uv as i128, false)),
            ValueKind::Int {
                bits,
                signed: false,
            },
            n,
            true,
            bytes.as_ref().and_then(|_| goto_abs(uv)),
        );
    }

    // LEB128 / ULEB128
    let upto16 = avail_upto(16);
    match decode_sleb128(&upto16) {
        Some((v, len)) => push(
            "LEB128",
            Some(fmt_int(v, true)),
            ValueKind::Leb128 { signed: true },
            len,
            true,
            None,
        ),
        None => push("LEB128", None, ValueKind::Leb128 { signed: true }, 1, true, None),
    }
    match decode_uleb128(&upto16) {
        Some((v, len)) => push(
            "ULEB128",
            Some(fmt_int(v as i128, false)),
            ValueKind::Leb128 { signed: false },
            len,
            true,
            goto_abs(v),
        ),
        None => push("ULEB128", None, ValueKind::Leb128 { signed: false }, 1, true, None),
    }

    // Characters
    push(
        "AnsiChar / char8_t",
        avail(1).map(|b| {
            let c = decode_char(b[0], crate::encoding::TextCharset::WindowsAnsi);
            if c.is_control() {
                String::new()
            } else {
                c.to_string()
            }
        }),
        ValueKind::AnsiChar,
        1,
        true,
        None,
    );
    push(
        "WideChar / char16_t",
        avail(2).and_then(|b| {
            let u = read_uint(&b, endian) as u32;
            if (0xD800..=0xDFFF).contains(&u) {
                None
            } else {
                char::from_u32(u).map(|c| {
                    if c.is_control() {
                        format!("(U+{u:04X})")
                    } else {
                        format!("{c} (U+{u:04X})")
                    }
                })
            }
        }),
        ValueKind::WideChar,
        2,
        true,
        None,
    );
    {
        let upto4 = avail_upto(4);
        let mut decoded: Option<(char, usize)> = None;
        if !upto4.is_empty() {
            for len in 1..=upto4.len() {
                if let Ok(s) = std::str::from_utf8(&upto4[..len]) {
                    let mut chars = s.chars();
                    if let (Some(c), None) = (chars.next(), chars.next()) {
                        if c.len_utf8() == len {
                            decoded = Some((c, len));
                            break;
                        }
                    }
                }
            }
        }
        match decoded {
            Some((c, len)) => {
                let d = if c.is_control() {
                    format!("(U+{:04X})", c as u32)
                } else {
                    format!("{c} (U+{:04X})", c as u32)
                };
                push("UTF-8 code point", Some(d), ValueKind::Utf8CodePoint, len, true, None)
            }
            None => push("UTF-8 code point", None, ValueKind::Utf8CodePoint, 1, true, None),
        }
    }

    // Floats
    push(
        "Single (float32)",
        avail(4).map(|b| {
            let u = read_uint(&b, endian) as u32;
            format!("{}", f32::from_bits(u))
        }),
        ValueKind::Float32,
        4,
        true,
        None,
    );
    push(
        "Double (float64)",
        avail(8).map(|b| {
            let u = read_uint(&b, endian) as u64;
            format!("{}", f64::from_bits(u))
        }),
        ValueKind::Float64,
        8,
        true,
        None,
    );

    // Dates & times
    push(
        "OLETIME",
        avail(8).and_then(|b| {
            let u = read_uint(&b, endian) as u64;
            fmt_ole(f64::from_bits(u))
        }),
        ValueKind::OleTime,
        8,
        false,
        None,
    );
    push(
        "FILETIME",
        avail(8)
            .and_then(|b| fmt_filetime(read_uint(&b, endian) as u64))
            .or_else(|| {
                // Pure epoch (1601-01-01) is a legitimate FILETIME; only
                // show Invalid when bytes are missing, handled above.
                None
            }),
        ValueKind::FileTime,
        8,
        false,
        None,
    );
    push(
        "DOS date",
        avail(2).and_then(|b| dos_date(read_uint(&b, endian) as u16)),
        ValueKind::DosDate,
        2,
        false,
        None,
    );
    push(
        "DOS time",
        avail(2).and_then(|b| fmt_dos_time(read_uint(&b, endian) as u16)),
        ValueKind::DosTime,
        2,
        false,
        None,
    );
    push(
        "DOS time & date",
        avail(4).and_then(|b| {
            fmt_dos_datetime(
                read_uint(&b[0..2], endian) as u16,
                read_uint(&b[2..4], endian) as u16,
            )
            .or_else(|| {
                // Whole-word little-endian layout (time low, date high)
                fmt_dos_datetime(
                    read_uint(&b[0..2], Endian::Little) as u16,
                    read_uint(&b[2..4], Endian::Little) as u16,
                )
            })
        }),
        ValueKind::DosDateTime,
        4,
        false,
        None,
    );
    push(
        "time_t (32 bit)",
        avail(4).and_then(|b| fmt_unix(sign_extend(read_uint(&b, endian), 32) as i64)),
        ValueKind::TimeT32,
        4,
        false,
        None,
    );
    push(
        "time_t (64 bit)",
        avail(8).and_then(|b| fmt_unix(read_uint(&b, endian) as i64)),
        ValueKind::TimeT64,
        8,
        false,
        None,
    );

    // GUID: first three fields little-endian, rest raw (struct semantics)
    push(
        "GUID",
        avail(16).map(|b| {
            let d1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            let d2 = u16::from_le_bytes([b[4], b[5]]);
            let d3 = u16::from_le_bytes([b[6], b[7]]);
            format!(
                "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
                d1, d2, d3, b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
            )
        }),
        ValueKind::Guid,
        16,
        false,
        None,
    );

    // Disassembly
    let upto15 = avail_upto(15);
    for bits in [16u32, 32, 64] {
        let d = if upto15.is_empty() {
            None
        } else {
            disassemble(&upto15, offset, bits)
        };
        let len = d
            .as_ref()
            .map(|_| {
                use iced_x86::{Decoder, DecoderOptions};
                let mut dec = Decoder::with_ip(bits, &upto15, offset, DecoderOptions::NONE);
                let ins = dec.decode();
                if ins.is_invalid() {
                    1
                } else {
                    ins.len()
                }
            })
            .unwrap_or(1);
        push(
            &format!("Disassembly (x86-{bits})"),
            d,
            ValueKind::Disassembly { bits },
            len.max(1),
            false,
            None,
        );
    }

    rows
}

// -- editing ---------------------------------------------------------------

fn parse_magnitude(text: &str, hex_basis: bool, signed: bool) -> Result<(bool, u128), String> {
    let mut t = text.trim();
    let mut neg = false;
    if signed {
        if let Some(rest) = t.strip_prefix('-') {
            neg = true;
            t = rest.trim();
        } else if let Some(rest) = t.strip_prefix('+') {
            t = rest.trim();
        }
    }
    let hex_suffix = t.ends_with('h') || t.ends_with('H');
    let hex_prefix = t.starts_with("0x") || t.starts_with("0X");
    let digits = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    let digits = digits
        .strip_suffix('h')
        .or_else(|| digits.strip_suffix('H'))
        .unwrap_or(digits);
    if digits.is_empty() {
        return Err("empty number".into());
    }
    let radix = if hex_basis || hex_suffix || hex_prefix { 16 } else { 10 };
    let mag = u128::from_str_radix(digits, radix)
        .map_err(|_| format!("invalid number: {text}"))?;
    let _ = hex_suffix;
    Ok((neg, mag))
}

fn encode_int_bytes(value: u128, bits: u32, endian: Endian) -> Vec<u8> {
    let n = (bits / 8) as usize;
    let mut out = vec![0u8; n];
    match endian {
        Endian::Little => {
            for i in 0..n {
                out[i] = (value >> (8 * i)) as u8;
            }
        }
        Endian::Big => {
            for i in 0..n {
                out[i] = (value >> (8 * (n - 1 - i))) as u8;
            }
        }
    }
    out
}

/// Encode an inspector edit back to bytes. The result may differ in length
/// from the row's `byte_len` for variable-width kinds (UTF-8, LEB128);
/// callers should use a replace in that case.
pub fn encode_value(
    kind: ValueKind,
    text: &str,
    endian: Endian,
    hex_basis: bool,
) -> Result<Vec<u8>, String> {
    match kind {
        ValueKind::Binary => {
            let t = text.trim();
            if t.len() != 8 || !t.chars().all(|c| c == '0' || c == '1') {
                return Err("binary value must be exactly 8 bits (0/1)".into());
            }
            Ok(vec![u8::from_str_radix(t, 2).unwrap()])
        }
        ValueKind::Int { bits, signed } => {
            let (neg, mag) = parse_magnitude(text, hex_basis, signed)?;
            if signed {
                let min_mag: u128 = 1u128 << (bits - 1);
                let max_pos: u128 = if bits >= 128 { u128::MAX } else { (1u128 << (bits - 1)) - 1 };
                if neg && mag > min_mag {
                    return Err(format!("value out of range for Int{bits}"));
                }
                if !neg && mag > max_pos {
                    return Err(format!("value out of range for Int{bits}"));
                }
                let v: u128 = if neg {
                    (!mag).wrapping_add(1) & ((1u128 << bits) - 1)
                } else {
                    mag
                };
                // for bits==64, (1<<64)-1 fits; mask again cheaply
                let mask = if bits >= 128 { u128::MAX } else { (1u128 << bits) - 1 };
                Ok(encode_int_bytes(v & mask, bits, endian))
            } else {
                let max: u128 = if bits >= 128 { u128::MAX } else { (1u128 << bits) - 1 };
                if mag > max {
                    return Err(format!("value out of range for UInt{bits}"));
                }
                Ok(encode_int_bytes(mag, bits, endian))
            }
        }
        ValueKind::Leb128 { signed } => {
            if signed {
                let (neg, mag) = parse_magnitude(text, hex_basis, true)?;
                let v = mag as i128;
                Ok(encode_sleb128(if neg { -v } else { v }))
            } else {
                let (_, mag) = parse_magnitude(text, hex_basis, false)?;
                Ok(encode_uleb128(mag))
            }
        }
        ValueKind::Float32 => {
            let v: f32 = text.trim().parse().map_err(|_| format!("invalid float: {text}"))?;
            Ok(match endian {
                Endian::Little => v.to_bits().to_le_bytes().to_vec(),
                Endian::Big => v.to_bits().to_be_bytes().to_vec(),
            })
        }
        ValueKind::Float64 => {
            let v: f64 = text.trim().parse().map_err(|_| format!("invalid float: {text}"))?;
            Ok(match endian {
                Endian::Little => v.to_bits().to_le_bytes().to_vec(),
                Endian::Big => v.to_bits().to_be_bytes().to_vec(),
            })
        }
        ValueKind::AnsiChar => {
            let c = text.chars().next().ok_or("empty character")?;
            crate::encoding::encode_char(c, crate::encoding::TextCharset::WindowsAnsi)
                .map(|b| vec![b])
                .ok_or_else(|| format!("character {c:?} is not representable in ANSI"))
        }
        ValueKind::WideChar => {
            let c = text.chars().next().ok_or("empty character")?;
            let u = c as u16;
            Ok(match endian {
                Endian::Little => u.to_le_bytes().to_vec(),
                Endian::Big => u.to_be_bytes().to_vec(),
            })
        }
        ValueKind::Utf8CodePoint => {
            let c = text.chars().next().ok_or("empty character")?;
            Ok(c.to_string().into_bytes())
        }
        _ => Err("this type is read-only in the data inspector".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_roundtrip() {
        for (y, m, d) in [(1970, 1, 1), (1899, 12, 30), (2000, 2, 29), (2024, 12, 31), (1601, 1, 1)] {
            let days = days_from_civil(y, m, d);
            assert_eq!(civil_from_days(days), (y, m, d));
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
    }

    #[test]
    fn inspector_rows_at_zero() {
        let data: Vec<u8> = (0u8..=255).collect();
        let doc = HexDocument::from_memory(data);
        let rows = inspect(&doc, 0, Endian::Little, false);
        let get = |label: &str| rows.iter().find(|r| r.label == label).unwrap();
        assert_eq!(get("Binary (8 bit)").display, "00000000");
        assert_eq!(get("UInt16").display, "256");
        assert_eq!(get("UInt32").display, "50462976");
        assert_eq!(get("Int8").display, "0");
        assert_eq!(get("DOS date").display, "Invalid"); // day bits are 0
        assert_eq!(get("DOS time").display, "00:08:00");
        assert_eq!(get("DOS time & date").display, "1981-08-02 00:08:00");
        assert_eq!(
            get("GUID").display,
            "{03020100-0504-0706-0809-0A0B0C0D0E0F}"
        );
        assert_eq!(get("UTF-8 code point").display, "(U+0000)");
        let dis = get("Disassembly (x86-32)").display.clone();
        assert!(dis.contains("add"), "unexpected disassembly: {dis}");
        // goto: UInt16 value 256 points inside the document
        assert_eq!(get("UInt16").goto_offset, Some(256));
        assert_eq!(get("UInt8").goto_offset, Some(0));
    }

    #[test]
    fn inspector_at_eof_is_invalid() {
        let doc = HexDocument::from_memory(vec![1, 2, 3]);
        let rows = inspect(&doc, 3, Endian::Little, false);
        assert!(rows.iter().all(|r| r.display == "Invalid" || r.label.starts_with("Binary")));
        assert_eq!(rows[0].display, "Invalid");
    }

    #[test]
    fn leb_roundtrip() {
        assert_eq!(encode_uleb128(624), vec![0xF0, 0x04]);
        assert_eq!(decode_uleb128(&[0xF0, 0x04]).unwrap(), (624, 2));
        assert_eq!(encode_sleb128(-123456), encode_sleb128(-123456));
        let enc = encode_sleb128(-123456);
        assert_eq!(decode_sleb128(&enc).unwrap().0, -123456);
        assert_eq!(decode_uleb128(&encode_uleb128(u64::MAX as u128)).unwrap().0, u64::MAX as u128);
    }

    #[test]
    fn encode_edited_values() {
        use ValueKind::*;
        assert_eq!(
            encode_value(Int { bits: 24, signed: false }, "0x010203", Endian::Little, false).unwrap(),
            vec![0x03, 0x02, 0x01]
        );
        assert_eq!(
            encode_value(Int { bits: 16, signed: true }, "-2", Endian::Little, false).unwrap(),
            vec![0xFE, 0xFF]
        );
        assert!(encode_value(Int { bits: 8, signed: false }, "256", Endian::Little, false).is_err());
        assert!(encode_value(Int { bits: 8, signed: true }, "128", Endian::Little, false).is_err());
        assert_eq!(
            encode_value(Int { bits: 8, signed: true }, "-80", Endian::Little, true).unwrap(),
            vec![0x80]
        );
        assert_eq!(encode_value(Binary, "10100000", Endian::Little, false).unwrap(), vec![0xA0]);
    }

    #[test]
    fn date_formats() {
        assert_eq!(fmt_unix(0).unwrap(), "1970-01-01 00:00:00");
        assert_eq!(fmt_filetime(0).unwrap(), "1601-01-01 00:00:00");
        assert_eq!(fmt_ole(0.0).unwrap(), "1899-12-30 00:00:00");
        assert_eq!(fmt_ole(45000.5).unwrap(), "2023-03-15 12:00:00");
        assert_eq!(dos_date(0), None);
    }
}
