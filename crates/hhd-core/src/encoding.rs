//! Single-byte text decoding for the "Decoded text" column and the
//! inspector's character rows. HxD offers Windows (ANSI), DOS/OEM,
//! Macintosh and EBCDIC; v1 implements Windows-1252 fully and treats the
//! others as Latin-1-compatible fallbacks (see docs/ARCHITECTURE.md).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextCharset {
    WindowsAnsi,
    DosOem,
    Macintosh,
    Ebcdic,
}

impl TextCharset {
    pub fn label(&self) -> &'static str {
        match self {
            TextCharset::WindowsAnsi => "Windows (ANSI)",
            TextCharset::DosOem => "DOS/IBM-ASCII (OEM)",
            TextCharset::Macintosh => "Macintosh",
            TextCharset::Ebcdic => "EBCDIC",
        }
    }
    pub const ALL: [TextCharset; 4] = [
        TextCharset::WindowsAnsi,
        TextCharset::DosOem,
        TextCharset::Macintosh,
        TextCharset::Ebcdic,
    ];
}

/// Windows-1252 mapping for 0x80..=0x9F (0xA0..=0xFF is Latin-1).
const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

pub fn decode_char(byte: u8, charset: TextCharset) -> char {
    match charset {
        TextCharset::WindowsAnsi => {
            if (0x80..=0x9F).contains(&byte) {
                CP1252_HIGH[(byte - 0x80) as usize]
            } else {
                byte as char // Latin-1 agrees with 1252 outside 0x80..0x9F
            }
        }
        // Fallback tables for now: ASCII + Latin-1 superset behaviour.
        _ => byte as char,
    }
}

/// Character shown in the text column: '.' for control/non-printing bytes.
pub fn display_char(byte: u8, charset: TextCharset) -> char {
    let c = decode_char(byte, charset);
    if c.is_control() || c == '\u{FFFD}' {
        '.'
    } else {
        c
    }
}

/// Encode a typed character back to a byte, if it is representable.
pub fn encode_char(c: char, charset: TextCharset) -> Option<u8> {
    match charset {
        TextCharset::WindowsAnsi => {
            if (c as u32) < 0x80 {
                return Some(c as u8);
            }
            if let Some(i) = CP1252_HIGH.iter().position(|&h| h == c) {
                return Some(0x80 + i as u8);
            }
            if (0xA0..=0xFF).contains(&(c as u32)) {
                return Some(c as u8);
            }
            None
        }
        _ => {
            let v = c as u32;
            if v < 0x100 {
                Some(v as u8)
            } else {
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ansi_roundtrip() {
        assert_eq!(decode_char(b'A', TextCharset::WindowsAnsi), 'A');
        assert_eq!(decode_char(0x80, TextCharset::WindowsAnsi), '€');
        assert_eq!(decode_char(0xE9, TextCharset::WindowsAnsi), 'é');
        assert_eq!(display_char(0x00, TextCharset::WindowsAnsi), '.');
        assert_eq!(display_char(0x0A, TextCharset::WindowsAnsi), '.');
        assert_eq!(encode_char('é', TextCharset::WindowsAnsi), Some(0xE9));
        assert_eq!(encode_char('€', TextCharset::WindowsAnsi), Some(0x80));
        assert_eq!(encode_char('世', TextCharset::WindowsAnsi), None);
    }
}
