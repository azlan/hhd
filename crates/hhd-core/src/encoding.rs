//! Single-byte text decoding for the "Decoded text" column and the
//! inspector's character rows. Windows-1252 plus full CP437 (DOS/OEM),
//! MacRoman and EBCDIC tables (`encoding_tables`, cross-checked against
//! HxD's Editor-view output).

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
        TextCharset::DosOem => crate::encoding_tables::CP437[byte as usize],
        TextCharset::Macintosh => crate::encoding_tables::MACINTOSH[byte as usize],
        TextCharset::Ebcdic => crate::encoding_tables::EBCDIC[byte as usize],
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

fn reverse_lookup(table: &[char; 256], c: char) -> Option<u8> {
    table.iter().position(|&t| t == c).map(|i| i as u8)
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
        TextCharset::DosOem => reverse_lookup(&crate::encoding_tables::CP437, c),
        TextCharset::Macintosh => reverse_lookup(&crate::encoding_tables::MACINTOSH, c),
        TextCharset::Ebcdic => reverse_lookup(&crate::encoding_tables::EBCDIC, c),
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

    #[test]
    fn dos_mac_ebcdic_tables() {
        // CP437 (values cross-checked against HxD's DOS Editor-view copy)
        assert_eq!(decode_char(0x80, TextCharset::DosOem), '\u{00C7}'); // Ç
        assert_eq!(decode_char(0x01, TextCharset::DosOem), '\u{263A}'); // ☺
        assert_eq!(decode_char(0xFF, TextCharset::DosOem), '\u{00A0}'); // NBSP
        assert_eq!(encode_char('\u{00C7}', TextCharset::DosOem), Some(0x80));
        // MacRoman
        assert_eq!(decode_char(0x80, TextCharset::Macintosh), '\u{00C4}'); // Ä
        assert_eq!(decode_char(0xF0, TextCharset::Macintosh), '\u{F8FF}'); // Apple logo
        assert_eq!(decode_char(0xBD, TextCharset::Macintosh), '\u{2126}'); // Ohm sign
        assert_eq!(encode_char('\u{00C4}', TextCharset::Macintosh), Some(0x80));
        // EBCDIC CP037
        assert_eq!(decode_char(0x81, TextCharset::Ebcdic), 'a');
        assert_eq!(decode_char(0xC1, TextCharset::Ebcdic), 'A');
        assert_eq!(decode_char(0x40, TextCharset::Ebcdic), ' ');
        assert_eq!(decode_char(0xF0, TextCharset::Ebcdic), '0');
        assert_eq!(encode_char('a', TextCharset::Ebcdic), Some(0x81));
        assert_eq!(encode_char('A', TextCharset::Ebcdic), Some(0xC1));
    }
}
