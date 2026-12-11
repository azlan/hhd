//! "Copy as" clipboard formats (HxD's Edit > Copy as): source-code arrays
//! (Pascal/C/C#/Java/Visual Basic .NET/PureBasic) and formatted views of the
//! selection (Editor view / HTML / Richtext / TeX). Output shapes, wrap
//! counts and escape rules were probed live from HxD 2.5.0.0 (including its
//! TeX `%` -> `\%<y` quirk, reproduced verbatim); branding says HHD.
//! Lines end CRLF, as HxD emits them.

use crate::document::Offset;
use crate::encoding::{decode_char, display_char, TextCharset};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyAsFormat {
    Pascal,
    C,
    CSharp,
    Java,
    VbNet,
    PureBasic,
    EditorView,
    Html,
    Rtf,
    Tex,
}

/// Format `data` (the selection, starting at `start`) for the clipboard.
/// `title` is the document display name (full path, or tab title when
/// untitled); `stamp` is the preformatted local timestamp, e.g.
/// "11/12/2026 3:04:06 PM" (the frontend owns local time).
pub fn format_copy_as(
    fmt: CopyAsFormat,
    data: &[u8],
    start: Offset,
    title: &str,
    stamp: &str,
    bytes_per_row: usize,
    charset: TextCharset,
) -> String {
    if data.is_empty() {
        return String::new();
    }
    match fmt {
        CopyAsFormat::Pascal => fmt_pascal(data, start, title, stamp),
        CopyAsFormat::C => fmt_c_family(data, start, title, stamp, true),
        CopyAsFormat::CSharp => fmt_c_family(data, start, title, stamp, false),
        CopyAsFormat::Java => fmt_java(data, start, title, stamp),
        CopyAsFormat::VbNet => fmt_vb(data, start, title, stamp),
        CopyAsFormat::PureBasic => fmt_purebasic(data, start, title, stamp),
        CopyAsFormat::EditorView => fmt_editor_view(data, start, bytes_per_row, charset),
        CopyAsFormat::Html => fmt_html(data, start, title, bytes_per_row, charset),
        CopyAsFormat::Rtf => fmt_rtf(data, start, title, bytes_per_row, charset),
        CopyAsFormat::Tex => fmt_tex(data, start, title, bytes_per_row, charset),
    }
}

fn hx8(v: u64) -> String {
    format!("{v:08X}")
}

/// "{StartOffset(h): X, EndOffset(h): Y, Length(h): Z}" (last byte offset).
fn offset_info(data: &[u8], start: Offset) -> String {
    let end = start + data.len() as u64 - 1;
    format!(
        "StartOffset(h): {}, EndOffset(h): {}, Length(h): {}",
        hx8(start),
        hx8(end),
        hx8(data.len() as u64)
    )
}

/// Join tokens into data lines of `per_line` items; all but the last line
/// get a trailing comma.
fn wrapped_lines(tokens: &[String], per_line: usize, indent: &str) -> Vec<String> {
    let chunks: Vec<&[String]> = tokens.chunks(per_line.max(1)).collect();
    let last = chunks.len().saturating_sub(1);
    chunks
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            let mut line = format!("{}{}", indent, chunk.join(", "));
            if i < last {
                line.push(',');
            }
            line
        })
        .collect()
}

fn join_crlf(lines: &[String]) -> String {
    let mut s = String::new();
    for l in lines {
        s.push_str(l);
        s.push_str("\r\n");
    }
    s
}

fn tokens(data: &[u8], f: impl Fn(u8) -> String) -> Vec<String> {
    data.iter().map(|&b| f(b)).collect()
}

fn fmt_pascal(data: &[u8], start: Offset, title: &str, stamp: &str) -> String {
    let mut lines = vec![
        format!("{{ {title} ({stamp})"),
        format!("  {} }}", offset_info(data, start)),
        String::new(),
        format!("RawData: array[0..{}] of Byte = (", data.len() - 1),
    ];
    lines.extend(wrapped_lines(&tokens(data, |b| format!("${b:02X}")), 15, "  "));
    lines.push(");".into());
    lines.push(String::new());
    join_crlf(&lines)
}

fn fmt_c_family(data: &[u8], start: Offset, title: &str, stamp: &str, is_c: bool) -> String {
    let mut lines = vec![
        format!("/* {title} ({stamp})"),
        format!("   {} */", offset_info(data, start)),
        String::new(),
        if is_c {
            format!("unsigned char rawData[{}] = {{", data.len())
        } else {
            "byte[] rawData = {".into()
        },
    ];
    lines.extend(wrapped_lines(&tokens(data, |b| format!("0x{b:02X}")), 12, "\t"));
    lines.push("};".into());
    lines.push(String::new());
    join_crlf(&lines)
}

fn fmt_java(data: &[u8], start: Offset, title: &str, stamp: &str) -> String {
    let mut lines = vec![
        format!("/* {title} ({stamp})"),
        format!("   {} */", offset_info(data, start)),
        String::new(),
        "byte rawData[] = {".into(),
    ];
    lines.extend(wrapped_lines(&tokens(data, |b| format!("(byte)0x{b:02X}")), 6, "\t"));
    lines.push("};".into());
    lines.push(String::new());
    join_crlf(&lines)
}

fn fmt_vb(data: &[u8], start: Offset, title: &str, stamp: &str) -> String {
    let toks = tokens(data, |b| format!("&H{b:02X}"));
    let chunks: Vec<&[String]> = toks.chunks(12).collect();
    let last = chunks.len().saturating_sub(1);
    let mut lines = vec![
        format!("' {title} ({stamp})"),
        format!("' {}", offset_info(data, start)),
        String::new(),
        "Dim rawData As Byte() = { _".into(),
    ];
    for (i, chunk) in chunks.iter().enumerate() {
        let mut line = format!("\t{}", chunk.join(", "));
        line.push_str(if i < last { ", _" } else { " _" });
        lines.push(line);
    }
    lines.push("}".into());
    lines.push(String::new());
    join_crlf(&lines)
}

fn fmt_purebasic(data: &[u8], start: Offset, title: &str, stamp: &str) -> String {
    let mut lines = vec![
        format!("; {title} ({stamp})"),
        format!("; {}", offset_info(data, start)),
        String::new(),
        format!("#RawDataItemCount = {}", data.len()),
        String::new(),
        "DataSection".into(),
        "  DS_RawData:".into(),
    ];
    lines.extend(wrapped_lines(&tokens(data, |b| format!("${b:02X}")), 14, "  Data.b "));
    lines.push("EndDataSection".into());
    lines.push(String::new());
    lines.push("Structure RawDataArray".into());
    lines.push("  Items.b[#RawDataItemCount]".into());
    lines.push("EndStructure".into());
    lines.push(String::new());
    lines.push("Define *rawData.RawDataArray = ?DS_RawData".into());
    lines.push(String::new());
    join_crlf(&lines)
}

// -- shared row model for the view formats -----------------------------------

struct ViewRow {
    offset: u64,
    /// Selected byte per column, `None` outside the selection.
    cols: Vec<Option<u8>>,
}

fn view_rows(data: &[u8], start: Offset, bpr: usize) -> Vec<ViewRow> {
    let bpr = bpr.max(1);
    let first_row = start / bpr as u64;
    let last_row = (start + data.len() as u64 - 1) / bpr as u64;
    (first_row..=last_row)
        .map(|r| {
            let row_off = r * bpr as u64;
            let cols = (0..bpr)
                .map(|c| {
                    let off = row_off + c as u64;
                    if off >= start && off < start + data.len() as u64 {
                        Some(data[(off - start) as usize])
                    } else {
                        None
                    }
                })
                .collect();
            ViewRow { offset: row_off, cols }
        })
        .collect()
}

/// "XX XX ..." field: selected bytes shown, others blank; every cell is
/// two chars wide joined by single spaces (48-1 chars at 16 cols).
fn hex_field(cols: &[Option<u8>]) -> String {
    cols.iter()
        .map(|c| c.map(|b| format!("{b:02X}")).unwrap_or_else(|| "  ".into()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn header_cols(bpr: usize) -> String {
    (0..bpr).map(|c| format!("{c:02X}")).collect::<Vec<_>>().join(" ")
}

/// Last column index holding a selected byte.
fn last_selected(cols: &[Option<u8>]) -> usize {
    cols.iter().rposition(|c| c.is_some()).unwrap_or(0)
}

/// Decoded text for columns 0..=last selected (control chars become '.').
fn text_field(cols: &[Option<u8>], charset: TextCharset) -> String {
    let last = last_selected(cols);
    (0..=last)
        .map(|c| cols[c].map(|b| display_char(b, charset)).unwrap_or(' '))
        .collect()
}

fn fmt_editor_view(data: &[u8], start: Offset, bpr: usize, charset: TextCharset) -> String {
    let bpr = bpr.max(1);
    let mut s = format!("Offset(h) {}\r\n\r\n", header_cols(bpr));
    for row in view_rows(data, start, bpr) {
        s.push_str(&format!(
            "{}  {}  {}\r\n",
            hx8(row.offset),
            hex_field(&row.cols),
            text_field(&row.cols, charset)
        ));
    }
    s.push_str("\r\n");
    s
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn fmt_html(data: &[u8], start: Offset, title: &str, bpr: usize, charset: TextCharset) -> String {
    let bpr = bpr.max(1);
    let et = html_escape(title);
    let mut s = String::new();
    s.push_str("<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01//EN\" \"http://www.w3.org/TR/html4/strict.dtd\">\r\n");
    s.push_str("<html>\r\n<head>\r\n");
    s.push_str("<meta http-equiv=\"Content-Type\" content=\"text/html; charset=UTF-16\">\r\n");
    s.push_str("<meta name=\"Generator\" content=\"HHD\">\r\n");
    s.push_str(&format!("<title>{et}</title>\r\n"));
    s.push_str("<style type=\"text/css\">\r\n");
    s.push_str("  body { background-color:#FFFFFF }\r\n");
    s.push_str("  .offsetheader { color:#0000BF; line-height:200% }\r\n");
    s.push_str("  .offsetcol { color:#0000BF }\r\n");
    s.push_str("  .hexcol { color:#000000 }\r\n");
    s.push_str("  .textcol { color:#000000 }\r\n");
    s.push_str("  .generatorinfo { font:8pt Verdana, Arial, Helvetica, sans-serif; color:#999999 }\r\n");
    s.push_str("  .generatorlink { font-weight:bold; text-decoration:underline; color:#999999 }\r\n");
    s.push_str("</style>\r\n</head>\r\n<body>\r\n");
    s.push_str(&format!("<h1>{et}</h1>\r\n"));
    s.push_str("<pre>\r\n");
    s.push_str(&format!(
        "<span class=\"offsetheader\">Offset(h) {}</span>\r\n",
        header_cols(bpr)
    ));
    for row in view_rows(data, start, bpr) {
        s.push_str(&format!(
            "<span class=\"offsetcol\">{}</span>  <span class=\"hexcol\">{}</span>  <span class=\"textcol\">{}</span>\r\n",
            hx8(row.offset),
            hex_field(&row.cols),
            html_escape(&text_field(&row.cols, charset))
        ));
    }
    s.push_str("</pre>\r\n");
    s.push_str("<p class=\"generatorinfo\">Generated by HHD</p>\r\n");
    s.push_str("</body>\r\n</html>\r\n\r\n");
    s
}

/// RTF-escape one decoded char (control chars and the soft hyphen become
/// '.', non-ASCII printables become \uN?).
fn rtf_escape_char(c: char) -> String {
    match c {
        '\\' => "\\\\".into(),
        '{' => "\\{".into(),
        '}' => "\\}".into(),
        '\u{00AD}' => ".".into(),
        c if c.is_control() => ".".into(),
        c if c.is_ascii() => c.to_string(),
        c => format!("\\u{}?", c as u32),
    }
}

fn rtf_escape_text(s: &str) -> String {
    s.chars().map(rtf_escape_char).collect()
}

fn fmt_rtf(data: &[u8], start: Offset, title: &str, bpr: usize, charset: TextCharset) -> String {
    let bpr = bpr.max(1);
    let mut s = String::new();
    s.push_str("{\\rtf1\\ansi\\ansicpg-535\\uc1\\deff0\\deftab720{\\fonttbl{\\f0\\fmodern Courier New;}}\r\n");
    s.push_str("{\\colortbl\\red255\\green255\\blue255;\\red0\\green0\\blue0;\\red0\\green0\\blue191;}\r\n");
    s.push_str("{\\info{\\author HHD}\r\n");
    s.push_str(&format!("{{\\title {}}}}}\r\n", rtf_escape_text(title)));
    s.push_str("\\deflang1031\\pard\\plain\\f0\\fs20 \\cb0 \r\n");
    s.push_str(&format!("\\cf2 \\sa100 Offset(h) {}\\par\\pard\r\n", header_cols(bpr)));
    for (i, row) in view_rows(data, start, bpr).iter().enumerate() {
        if i > 0 {
            s.push_str("\\par ");
        }
        let last = last_selected(&row.cols);
        let text: String = (0..=last)
            .map(|c| match row.cols[c] {
                Some(b) => rtf_escape_char(decode_char(b, charset)),
                None => " ".into(),
            })
            .collect();
        s.push_str(&format!(
            "\\cf2 {}  \\cf1 {}  \\cf1 {}\r\n",
            hx8(row.offset),
            hex_field(&row.cols),
            text
        ));
    }
    s.push_str("\\par \r\n");
    s
}

/// TeX-escape one decoded char. Macro escapes carry a trailing space
/// (control-word terminator); `\%<y` and friends do not. The `%` mapping
/// reproduces an HxD quirk verbatim (probed: `%` -> `\%<y`).
fn tex_escape_char(c: char) -> String {
    match c {
        ' ' => "\\SPC ".into(),
        '"' => "\\QOT ".into(),
        '#' => "\\#".into(),
        '$' => "\\$".into(),
        '%' => "\\%<y".into(),
        '&' => "\\&".into(),
        '-' => "\\HYP ".into(),
        '<' => "\\LOW ".into(),
        '>' => "\\GRE ".into(),
        '\\' => "\\BS ".into(),
        '^' => "\\CIR ".into(),
        '~' => "\\TLD ".into(),
        '{' => "\\{".into(),
        '}' => "\\}".into(),
        '_' => "\\_".into(),
        '\u{00A4}' => "\\CURR ".into(),
        c if c.is_control() => ".".into(),
        c => c.to_string(),
    }
}

fn tex_escape_text(s: &str) -> String {
    s.chars().map(tex_escape_char).collect()
}

const TEX_PREAMBLE: &str = "\\documentclass[a4paper, 10pt]{article}\r\n\
\\usepackage[a4paper, margin=2cm]{geometry}\r\n\
\\usepackage[T1]{fontenc}\r\n\
\\usepackage{color}\r\n\
\\usepackage{alltt}\r\n\
\\usepackage{times}\r\n\
\\usepackage{textcomp}\r\n\
\\usepackage{marvosym}\r\n\
\\usepackage[ansinew]{inputenc}\r\n\
%% Special Characters\r\n\
\\newcommand\\SPC{\\hspace*{0.6em}}\r\n\
\\newcommand\\BS{\\mbox{\\char 92}}\r\n\
\\newcommand\\TLD{\\mbox{\\char 126}}\r\n\
\\newcommand\\CIR{\\mbox{\\char 94}}\r\n\
\\newcommand\\HYP{\\mbox{\\char 45}}\r\n\
\\newcommand\\QOT{\\mbox{\\char 34}}\r\n\
\\newcommand\\CURR{\\textcurrency}\r\n\
\\newcommand\\LOW{\\mbox{\\char 60}}\r\n\
\\newcommand\\GRE{\\mbox{\\char 62}}\r\n\
\\DeclareInputText{172}{\\textlnot}\r\n";

fn fmt_tex(data: &[u8], start: Offset, title: &str, bpr: usize, charset: TextCharset) -> String {
    let bpr = bpr.max(1);
    let mut s = String::new();
    s.push_str("% Generated by HHD\r\n\r\n");
    s.push_str(TEX_PREAMBLE);
    s.push_str("\r\n");
    s.push_str(&format!("\\title{{{}}}\r\n", tex_escape_text(title)));
    s.push_str("\\begin{document}\r\n\\begin{ttfamily}\r\n\\noindent\r\n");
    // header row
    let mut cols = String::from("Offset(h)");
    for c in 0..bpr {
        cols.push_str(&format!("\\SPC {c:02X}"));
    }
    s.push_str(&format!("\\textcolor[rgb]{{0,0,0.75}}{{{cols}\\vspace*{{0.5em}}}}\\\\\r\n"));
    for row in view_rows(data, start, bpr) {
        let hex: Vec<String> = row
            .cols
            .iter()
            .map(|c| c.map(|b| format!("{b:02X}")).unwrap_or_else(|| "\\SPC \\SPC".into()))
            .collect();
        let last = last_selected(&row.cols);
        let text: String = (0..=last)
            .map(|c| match row.cols[c] {
                Some(b) => tex_escape_char(display_char(b, charset)),
                None => "\\SPC ".to_string(),
            })
            .collect();
        s.push_str(&format!(
            "\\textcolor[rgb]{{0,0,0.75}}{{{}}}\\SPC \\SPC \\textcolor[rgb]{{0,0,0}}{{{}}}\\SPC \\SPC \\textcolor[rgb]{{0,0,0}}{{{}}}\\\\\r\n",
            hx8(row.offset),
            hex.join("\\SPC "),
            text
        ));
    }
    s.push_str("\r\n\\end{ttfamily}\r\n\\end{document}\r\n");
    s
}

// -- timestamp helpers (frontend supplies local wall-clock parts) ----------

/// "11/12/2026 3:04:06 PM" style stamp (HxD's format: unpadded M/D/h,
/// zero-padded minutes/seconds, 12-hour clock).
pub fn format_stamp(year: i64, month: u32, day: u32, hour24: u32, minute: u32, second: u32) -> String {
    let (h12, ampm) = match hour24 {
        0 => (12, "AM"),
        1..=11 => (hour24, "AM"),
        12 => (12, "PM"),
        h => (h - 12, "PM"),
    };
    format!("{month}/{day}/{year} {h12}:{minute:02}:{second:02} {ampm}")
}

/// Stamp from a Unix timestamp plus a UTC offset in seconds (civil-date
/// conversion; Howard Hinnant's algorithm).
pub fn format_stamp_from_unix(secs_utc: i64, offset_secs: i64) -> String {
    let t = secs_utc + offset_secs;
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format_stamp(y, m, d, (secs / 3600) as u32, ((secs % 3600) / 60) as u32, (secs % 60) as u32)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::TextCharset;

    const TITLE: &str = "C:\\f.bin";
    const STAMP: &str = "1/2/2026 3:04:05 AM";

    #[test]
    fn pascal_golden() {
        let got = format_copy_as(CopyAsFormat::Pascal, &[0x0A, 0x0B, 0x0C], 0xA, TITLE, STAMP, 16, TextCharset::WindowsAnsi);
        let want = "{ C:\\f.bin (1/2/2026 3:04:05 AM)\r\n  StartOffset(h): 0000000A, EndOffset(h): 0000000C, Length(h): 00000003 }\r\n\r\nRawData: array[0..2] of Byte = (\r\n  $0A, $0B, $0C\r\n);\r\n\r\n";
        assert_eq!(got, want);
    }

    #[test]
    fn c_wrap_12() {
        let data: Vec<u8> = (0..39).collect();
        let got = format_copy_as(CopyAsFormat::C, &data, 0, TITLE, STAMP, 16, TextCharset::WindowsAnsi);
        let lines: Vec<&str> = got.split("\r\n").collect();
        assert!(lines[4].starts_with("\t0x00,"), "{lines:?}");
        assert_eq!(lines[4].matches("0x").count(), 12);
        assert_eq!(lines[7].matches("0x").count(), 3);
        assert!(lines.contains(&"unsigned char rawData[39] = {"));
    }

    #[test]
    fn java_wrap_6_and_cast() {
        let data: Vec<u8> = (0..39).collect();
        let got = format_copy_as(CopyAsFormat::Java, &data, 0, TITLE, STAMP, 16, TextCharset::WindowsAnsi);
        assert!(got.contains("\t(byte)0x00, (byte)0x01"));
        let line2 = got.split("\r\n").nth(5).unwrap();
        assert!(line2.starts_with("\t(byte)0x06,"), "{line2}");
    }

    #[test]
    fn vb_continuation() {
        let got = format_copy_as(CopyAsFormat::VbNet, &[0x0A, 0x0B, 0x0C], 0xA, TITLE, STAMP, 16, TextCharset::WindowsAnsi);
        assert!(got.contains("Dim rawData As Byte() = { _\r\n\t&H0A, &H0B, &H0C _\r\n}\r\n"), "{got:?}");
    }

    #[test]
    fn purebasic_template() {
        let got = format_copy_as(CopyAsFormat::PureBasic, &[0xDE, 0xAD], 0, "Untitled1", STAMP, 16, TextCharset::WindowsAnsi);
        assert!(got.contains("#RawDataItemCount = 2\r\n"), "{got:?}");
        assert!(got.contains("  Data.b $DE, $AD\r\n"), "{got:?}");
        assert!(got.contains("Define *rawData.RawDataArray = ?DS_RawData\r\n"), "{got:?}");
    }

    #[test]
    fn editor_view_partial_row() {
        let got = format_copy_as(CopyAsFormat::EditorView, &[0x0A, 0x0B, 0x0C], 0xA, TITLE, STAMP, 16, TextCharset::WindowsAnsi);
        let want = "Offset(h) 00 01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F\r\n\r\n00000000                                0A 0B 0C                     ...\r\n\r\n";
        assert_eq!(got, want);
    }

    #[test]
    fn html_escapes() {
        let got = format_copy_as(CopyAsFormat::Html, &[0x3C, 0x3E, 0x26, 0x22], 0, TITLE, STAMP, 16, TextCharset::WindowsAnsi);
        assert!(got.contains("&lt;&gt;&amp;&quot;"), "{got}");
        assert!(got.contains("<meta name=\"Generator\" content=\"HHD\">"));
    }

    #[test]
    fn rtf_unicode_and_soft_hyphen() {
        let got = format_copy_as(CopyAsFormat::Rtf, &[0xDE, 0xAD, 0xBE, 0xEF], 0, TITLE, STAMP, 16, TextCharset::WindowsAnsi);
        assert!(got.contains("\\u222?.\\u190?\\u239?"), "{got}");
    }

    #[test]
    fn tex_percent_quirk_and_macros() {
        let got = format_copy_as(CopyAsFormat::Tex, &[0x25, 0x26, 0x7E, 0x3C], 0, TITLE, STAMP, 16, TextCharset::WindowsAnsi);
        assert!(got.contains("\\%<y\\&\\TLD \\LOW "), "{got}");
    }

    #[test]
    fn stamp_formatting() {
        assert_eq!(format_stamp(2026, 11, 12, 15, 4, 6), "11/12/2026 3:04:06 PM");
        assert_eq!(format_stamp(2026, 1, 2, 0, 0, 0), "1/2/2026 12:00:00 AM");
        assert_eq!(format_stamp(2026, 1, 2, 12, 0, 0), "1/2/2026 12:00:00 PM");
        // 2026-11-12 15:04:06 UTC
        assert_eq!(format_stamp_from_unix(1_794_495_846, 0), "11/12/2026 3:04:06 PM");
    }
}
