//! Hex view child window rendering (GDI, double-buffered): blue
//! offset/header columns, black hex (mauve odd columns, red modified),
//! decoded-text column, nibble caret bar + steady dashed ghost,
//! inspector-range outline, bookmark triangles. Geometry/hit-testing
//! follows the HxD layout (3-char byte pitch + group gaps).

#![allow(non_snake_case)]

use crate::settings::VisibleColumns;
use crate::tab::{Column, Tab};
use crate::App;
use hhd_core::document::OffsetBase;
use hhd_core::encoding::display_char;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

pub const COL_OFFSET: u32 = 0x00B40000; // RGB(0,0,180) in COLORREF (0x00BBGGRR)
pub const COL_DATA: u32 = 0x00000000;
pub const COL_ODD: u32 = rgb(128, 96, 96);
pub const COL_MODIFIED: u32 = rgb(200, 0, 0);
pub const COL_SEL_BG: u32 = rgb(66, 140, 255);
pub const COL_SEL_IDLE: u32 = rgb(190, 210, 240);
pub const COL_SEL_FG: u32 = rgb(255, 255, 255);
pub const COL_UNDEFINED: u32 = rgb(140, 140, 140);
pub const COL_HL: u32 = rgb(30, 100, 200);
pub const COL_GHOST: u32 = rgb(150, 150, 150);
pub const COL_BOOKMARK: u32 = rgb(210, 30, 30);
// Data-comparison diff highlighting (better than HxD's same-colour
// bold bytes): amber fill for every differing byte, deep-red fill +
// frame for the current jump target, red tick in the gutter per
// diff row. Amber/red read clearly on both light and dark themes
// and stay distinct from selection blue and modified-byte red text.
pub const COL_DIFF_BG: u32 = rgb(255, 176, 0);
pub const COL_DIFF_FG: u32 = rgb(43, 24, 0);
pub const COL_DIFF_CUR_BG: u32 = rgb(198, 40, 40);
pub const COL_DIFF_CUR_FG: u32 = rgb(255, 255, 255);
pub const COL_DIFF_FRAME: u32 = rgb(120, 8, 0);
pub const COL_DIFF_TICK: u32 = rgb(198, 40, 40);

pub const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

pub fn col_char_start(c: usize, group: usize) -> i32 {
    let extra = if group <= 1 { 0 } else { c / group };
    (c * 3 + extra) as i32
}

pub fn hex_width_chars(bpr: usize, group: usize) -> i32 {
    let extra = if group <= 1 { 0 } else { bpr.saturating_sub(1) / group };
    (bpr * 3 + extra) as i32
}

#[derive(Clone, Copy)]
pub struct Geom {
    pub marker_w: i32,
    pub offset_x: i32,
    pub offset_w: i32, // px
    pub hex_x: i32,    // px, unshifted row start
    pub text_x: i32,   // px, unshifted
    pub cell_w: i32,   // 2 chars + gap area (3 chars pitch minus?)
}

pub fn geom(app: &App, bpr: usize) -> Geom {
    let cw = app.char_w.max(1);
    let offset_digits = app.offset_width();
    let offset_w = cw * offset_digits as i32;
    // HxD leaves a wider gutter for its red bookmark glyph.
    let marker_w = cw + crate::dialogs::scale(8, app.dpi);
    let offset_x = marker_w;
    let hex_x = offset_x + offset_w + cw * 2;
    let show_hex = app.show_hex();
    let text_x = if show_hex {
        hex_x + hex_width_chars(bpr, app.byte_group) * cw + cw
    } else {
        hex_x
    };
    Geom { marker_w, offset_x, offset_w, hex_x, text_x, cell_w: cw * 3 }
}

/// Map client pixel coords to (offset, nibble, column).
#[allow(clippy::too_many_arguments)]
pub fn pos_to_offset(
    app: &App,
    tab: &Tab,
    x: i32,
    y: i32,
    bpr: usize,
    client_w: i32,
) -> Option<(u64, u8, Column)> {
    let _ = client_w;
    let g = geom(app, bpr);
    let cw = app.char_w.max(1);
    let row_h = app.row_h.max(1);
    if y < row_h {
        return None;
    }
    let row = tab.scroll_row + ((y - row_h) / row_h) as u64;
    let group = app.byte_group.max(1);
    let hs = tab.hscroll_bytes.max(0) as usize;
    let shift_chars = col_char_start(hs, group);
    let hex_screen_x = g.hex_x - shift_chars * cw;
    let text_screen_x = g.text_x - hs as i32 * cw;
    let show_hex = app.show_hex();
    let show_text = app.show_text();
    let (idx, nibble, column): (i64, u8, Column) = if show_text && x >= text_screen_x {
        let rel = ((x - text_screen_x) / cw) as i64;
        (tab.hscroll_bytes + rel, 0, Column::Text)
    } else if show_hex && x >= hex_screen_x {
        let u = (x - g.hex_x) as f32 / cw as f32 + shift_chars as f32;
        let mut found_idx = bpr as i64;
        let mut found_nib = 0u8;
        for c in 0..bpr {
            let s = col_char_start(c, group) as f32;
            if u < s + 0.5 {
                found_idx = c as i64;
                found_nib = 0;
                break;
            }
            if u < s + 1.5 {
                found_idx = c as i64;
                found_nib = 1;
                break;
            }
            if u < s + 3.5 {
                found_idx = c as i64 + 1;
                found_nib = 0;
                break;
            }
        }
        (found_idx, found_nib, Column::Hex)
    } else {
        return None;
    };
    let idx = if column == Column::Text { idx.min(bpr as i64 - 1) } else { idx };
    let row_va = tab.va_row_start(bpr, row);
    let slot = row_va as i128 * 2 + idx as i128 * 2 + nibble as i128;
    let slot = slot.clamp(0, tab.doc.len() as i128 * 2);
    Some(((slot / 2) as u64, (slot % 2) as u8, column))
}

/// Click test for a folded-range header's fold button (boxed
/// +/- in the 2-char gap before the hex column, HxD-style):
/// returns the undefined run's start when (x, y) is on the
/// button of a RAM header row.
pub fn header_toggle_at(app: &App, tab: &Tab, x: i32, y: i32, bpr: usize) -> Option<u64> {
    let row_h = app.row_h.max(1);
    if y < row_h {
        return None;
    }
    let row = tab.scroll_row + ((y - row_h) / row_h) as u64;
    if !tab.is_header_row(bpr, row) {
        return None;
    }
    let g = geom(app, bpr);
    let cw = app.char_w.max(1);
    if x >= g.hex_x - cw - 3 && x < g.hex_x - 3 {
        Some(tab.va_row_start(bpr, row))
    } else {
        None
    }
}

/// Expand a double-click word (text column only, printable run).
pub fn word_range_at(tab: &Tab, off: u64, charset: hhd_core::encoding::TextCharset) -> (u64, u64) {
    use hhd_core::encoding::decode_char;
    let len = tab.doc.len();
    if off >= len {
        return (off, off);
    }
    // HxD word characters: decoded char above space, except DEL
    // (printable ASCII plus high bytes; space/control break runs).
    let is_word = |b: u8| {
        let c = decode_char(b, charset);
        c > ' ' && c != '\u{7f}'
    };
    let first = tab.doc.byte_at(off).ok().flatten().unwrap_or(0);
    if !is_word(first) {
        return (off, off);
    }
    let mut start = off;
    while start > 0 {
        let from = start.saturating_sub(8192);
        let data = tab.doc.read_range(from, start - from).unwrap_or_default();
        let mut i = data.len();
        let mut stop = false;
        while i > 0 {
            i -= 1;
            if is_word(data[i]) {
                start = from + i as u64;
            } else {
                stop = true;
                break;
            }
        }
        if stop || from == 0 {
            break;
        }
    }
    let mut end = off + 1;
    while end < len {
        let take = 8192u64.min(len - end);
        let data = tab.doc.read_range(end, take).unwrap_or_default();
        let mut advanced = false;
        for &b in data.iter() {
            if is_word(b) {
                end += 1;
                advanced = true;
            } else {
                break;
            }
        }
        if !advanced {
            break;
        }
    }
    (start, end)
}

fn text_out(hdc: HDC, x: i32, y: i32, s: &str, color: u32, font: HFONT) {
    unsafe {
        if !font.is_null() {
            SelectObject(hdc, font as HGDIOBJ);
        }
        SetTextColor(hdc, color);
        let w: Vec<u16> = s.encode_utf16().collect();
        TextOutW(hdc, x, y, w.as_ptr(), w.len() as i32);
    }
}

fn fill_rect(hdc: HDC, x: i32, y: i32, w: i32, h: i32, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(color);
        let mut rc = RECT { left: x, top: y, right: x + w, bottom: y + h };
        FillRect(hdc, &mut rc, brush);
        DeleteObject(brush as HGDIOBJ);
    }
}

fn dashed_rect(hdc: HDC, x: i32, y: i32, w: i32, h: i32, color: u32) {
    if w <= 0 || h <= 0 {
        return;
    }
    unsafe {
        let pen = CreatePen(PS_DASH, 1, color);
        let old = SelectObject(hdc, pen as HGDIOBJ);
        let brush = GetStockObject(NULL_BRUSH);
        let oldb = SelectObject(hdc, brush);
        Rectangle(hdc, x, y, x + w, y + h);
        SelectObject(hdc, oldb);
        SelectObject(hdc, old);
        DeleteObject(pen as HGDIOBJ);
    }
}

fn caret_bar(hdc: HDC, x: i32, y: i32, h: i32) {
    unsafe {
        let pen = CreatePen(PS_SOLID, 2, 0);
        let old = SelectObject(hdc, pen as HGDIOBJ);
        let brush = GetStockObject(NULL_BRUSH);
        let oldb = SelectObject(hdc, brush);
        Rectangle(hdc, x - 1, y, x + 1, y + h);
        SelectObject(hdc, oldb);
        SelectObject(hdc, old);
        DeleteObject(pen as HGDIOBJ);
    }
}

/// Paint the hex view into `hdc` (already the target DC).
pub fn paint(app: &mut App, hdc: HDC, client_w: i32, client_h: i32) {
    unsafe {
        SetBkMode(hdc, TRANSPARENT as i32);
        if !app.hex_font.is_null() {
            SelectObject(hdc, app.hex_font as HGDIOBJ);
        }
        fill_rect(hdc, 0, 0, client_w, client_h, rgb(255, 255, 255));
        let cw = app.char_w.max(1);
        let row_h = app.row_h.max(1);
        let bpr = app.effective_bpr(client_w).max(1);
        let g = geom(app, bpr);
        let show_hex = app.show_hex();
        let show_text = app.show_text();
        let group = app.byte_group.max(1);

        // Format-page colours/fonts (HxD Options > Format).
        let rgba = |c: [u8; 4]| rgb(c[0] as u32, c[1] as u32, c[2] as u32);
        let col_offset = rgba(app.fmt_offset_fg);
        let col_data = rgba(app.fmt_data_fg);
        let col_odd = rgba(app.fmt_data_odd_fg);
        let col_modified = rgba(app.fmt_modified_fg);
        let col_sel_bg = rgba(app.fmt_sel_bg);
        let col_sel_fg = rgba(app.fmt_sel_fg);
        let bg_of = |c: [u8; 4]| if c[3] > 0 { Some(rgba(c)) } else { None };
        let bg_offset = bg_of(app.fmt_offset_bg);
        let bg_data = bg_of(app.fmt_data_bg);
        let bg_odd = bg_of(app.fmt_data_odd_bg);
        let bg_modified = bg_of(app.fmt_modified_bg);
        let f_offset = app.font_for(app.fmt_offset_bold, app.fmt_offset_italic, app.fmt_offset_underline);
        let f_data = app.font_for(app.fmt_data_bold, app.fmt_data_italic, app.fmt_data_underline);
        let f_odd = app.font_for(app.fmt_data_odd_bold, app.fmt_data_odd_italic, app.fmt_data_odd_underline);
        let f_mod = app.font_for(app.fmt_modified_bold, app.fmt_modified_italic, app.fmt_modified_underline);
        let f_diff = app.font_for(true, false, false);

        let Some(tab) = app.active_tab() else {
            text_out(hdc, client_w / 2 - cw * 8, client_h / 2, "No document open", rgb(128, 128, 128), app.hex_font);
            return;
        };
        let doc_len = tab.doc.len();
        let hs = tab.hscroll_bytes.clamp(0, bpr as i64);
        let hs_chars = col_char_start(hs.max(0) as usize, group);
        let focused = tab.editor_focused;
        let caret_visible = focused && app.caret_blink_on;

        // header
        if let Some(bg) = bg_offset {
            fill_rect(hdc, 0, 0, client_w, row_h, bg);
        }
        text_out(hdc, g.offset_x, 2, &format!("Offset({})", app.offset_letter()), col_offset, f_offset);
        if show_hex {
            for c in 0..bpr {
                if c % group != 0 {
                    continue;
                }
                let x = g.hex_x + (col_char_start(c, group) - hs_chars) * cw;
                if x > client_w + cw || x < -cw * 4 {
                    continue;
                }
                let s = if app.hex_upper { format!("{c:02X}") } else { format!("{c:02x}") };
                text_out(hdc, x, 2, &s, col_offset, f_offset);
            }
        }
        if show_text {
            let x = g.text_x - hs as i32 * cw;
            if x < client_w {
                text_out(hdc, x, 2, "Decoded text", col_offset, f_offset);
            }
        }
        // header rule
        fill_rect(hdc, 0, row_h - 1, client_w, 1, rgb(200, 200, 200));

        let visible_rows = tab.visible_rows.max(1);
        // RAM folding: display rows map to defined VA rows only;
        // per-row reads keep the infos indexing (r*bpr+c) uniform.
        let (first_off, infos) = if tab.doc.is_ram() {
            let mut v: Vec<hhd_core::document::ByteInfo> = Vec::new();
            let mut fo: u64 = tab.va_row_start(bpr, tab.scroll_row);
            for r in 0..visible_rows {
                let va = match tab
                    .doc
                    .display_row_offset_exp(bpr as u64, tab.scroll_row + r, &tab.collapsed_sections)
                {
                    Some(va) => va,
                    None => break,
                };
                if r == 0 {
                    fo = va;
                }
                let mut row_infos = tab.doc.read_range_info(va, bpr as u64).unwrap_or_default();
                row_infos.resize(
                    bpr,
                    hhd_core::document::ByteInfo {
                        value: 0,
                        modified: false,
                        undefined: true,
                    },
                );
                v.extend(row_infos);
            }
            (fo, v)
        } else {
            let fo = tab.scroll_row * bpr as u64;
            let want = (visible_rows * bpr as u64).min(doc_len.saturating_sub(fo));
            (fo, tab.doc.read_range_info(fo, want).unwrap_or_default())
        };
        let selection = tab.selection_range();
        let mut caret_hex: Option<(i32, i32)> = None; // (x,y)
        let mut caret_text: Option<(i32, i32)> = None;

        for r in 0..visible_rows {
            let y = row_h + r as i32 * row_h;
            if y >= client_h {
                break;
            }
            let row_off = if tab.doc.is_ram() {
                match tab
                    .doc
                    .display_row_offset_exp(bpr as u64, tab.scroll_row + r, &tab.collapsed_sections)
                {
                    Some(va) => va,
                    None => break,
                }
            } else {
                first_off + r as u64 * bpr as u64
            };
            if tab.bookmarks.iter().flatten().any(|&bk| bk == row_off) {
                // Small red bookmark ribbon in the gutter (HxD draws
                // a red flag icon at this position).
                unsafe {
                    let x0 = 1;
                    let x1 = (g.marker_w - 1).max(x0 + 6);
                    let y0 = y + 1;
                    let y1 = y + row_h - 1;
                    let pts = [
                        POINT { x: x0, y: y0 },
                        POINT { x: x1, y: y0 },
                        POINT { x: x1, y: y1 },
                        POINT { x: (x0 + x1) / 2, y: y0 + (y1 - y0) * 2 / 3 },
                        POINT { x: x0, y: y1 },
                    ];
                    let brush = CreateSolidBrush(COL_BOOKMARK);
                    let old = SelectObject(hdc, brush as HGDIOBJ);
                    let pen = CreatePen(PS_SOLID, 1, rgb(20, 20, 20));
                    let oldp = SelectObject(hdc, pen as HGDIOBJ);
                    Polygon(hdc, pts.as_ptr(), 5);
                    SelectObject(hdc, old);
                    SelectObject(hdc, oldp);
                    DeleteObject(brush as HGDIOBJ);
                    DeleteObject(pen as HGDIOBJ);
                }
            }
            // diff-row gutter tick (compare mode): red bar in the
            // marker column for rows containing a differing byte.
            if let Some(cmp) = &app.compare {
                let first = cmp.diffs.partition_point(|&d| d < row_off);
                if first < cmp.diffs.len() && cmp.diffs[first] < row_off + bpr as u64 {
                    fill_rect(hdc, 1, y + 2, 3, row_h - 4, COL_DIFF_TICK);
                }
            }
            if row_off < doc_len || (doc_len == 0 && r == 0) {
                let digits = app.offset_width();
                let off_text = match app.offset_base {
                    OffsetBase::Hex => {
                        if app.hex_upper {
                            format!("{row_off:0digits$X}")
                        } else {
                            format!("{row_off:0digits$x}")
                        }
                    }
                    OffsetBase::Decimal => format!("{row_off:0digits$}"),
                    OffsetBase::Octal => format!("{row_off:0digits$o}"),
                };
                if let Some(bg) = bg_offset {
                    fill_rect(hdc, 0, y, g.hex_x, row_h, bg);
                }
                text_out(hdc, g.offset_x, y + 2, &off_text, col_offset, f_offset);
            }
            // Mapped-section header row (RAM): one "<start> - <end>"
            // row per mapped section, with the fold button (boxed
            // +/-) in the gap before the hex column. Unmapped VA
            // never appears; clicking the button folds the section
            // to just this header row.
            if tab.is_header_row(bpr, tab.scroll_row + r) {
                let (gs, gl) = tab.doc.defined_range_at(row_off).unwrap_or((row_off, 0));
                let gap_end = gs + gl;
                let digits = app.offset_width();
                let fmt_off = |v: u64| -> String {
                    match app.offset_base {
                        OffsetBase::Hex => {
                            if app.hex_upper {
                                format!("{v:0digits$X}")
                            } else {
                                format!("{v:0digits$x}")
                            }
                        }
                        OffsetBase::Decimal => format!("{v:0digits$}"),
                        OffsetBase::Octal => format!("{v:0digits$o}"),
                    }
                };
                // Fold button in the gap before the hex column
                // (HxD-style boxed +/-, right cell nudged 3px left).
                let bx = g.hex_x - cw - 3;
                let pen = CreatePen(PS_SOLID, 1, col_offset);
                let old = SelectObject(hdc, pen as HGDIOBJ);
                let brush = GetStockObject(NULL_BRUSH);
                let oldb = SelectObject(hdc, brush);
                Rectangle(hdc, bx, y + 3, bx + cw, y + row_h - 3);
                SelectObject(hdc, oldb);
                SelectObject(hdc, old);
                DeleteObject(pen as HGDIOBJ);
                text_out(
                    hdc,
                    bx,
                    y + 2,
                    if tab.section_expanded(gs) { "-" } else { "+" },
                    col_offset,
                    f_offset,
                );
                let label = format!(
                    "{} - {}",
                    fmt_off(row_off),
                    fmt_off(gap_end.saturating_sub(1))
                );
                text_out(hdc, g.hex_x, y + 2, &label, col_offset, f_offset);
                if tab.caret >= gs && tab.caret < gs + gl {
                    // Caret inside a folded section rests on its
                    // header row (column clamped into the row).
                    let cidx = ((tab.caret - gs) as usize).min(bpr.saturating_sub(1));
                    caret_hex = Some((g.hex_x + (col_char_start(cidx, group) - hs_chars) * cw, y));
                    caret_text = Some((g.text_x + (cidx as i32 - hs as i32) * cw, y));
                }
                continue;
            }
            for c in 0..bpr {
                let idx = (r as usize * bpr + c) as usize;
                let info = infos.get(idx);
                let off = row_off + c as u64;
                let cell_x = g.hex_x + (col_char_start(c, group) - hs_chars) * cw;
                let text_x = g.text_x + (c as i32 - hs as i32) * cw;
                let selected = selection.map(|(s, e)| off >= s && off < e).unwrap_or(false);
                let (is_diff, is_cur) = match &app.compare {
                    Some(cmp) => (cmp.diffs.binary_search(&off).is_ok(), cmp.diffs.get(cmp.idx) == Some(&off)),
                    None => (false, false),
                };
                // per-element background (under the selection colours)
                if !selected {
                    if let Some(info0) = info {
                        let cell_bg = if is_cur {
                            Some(COL_DIFF_CUR_BG)
                        } else if is_diff {
                            Some(COL_DIFF_BG)
                        } else if info0.modified {
                            bg_modified
                        } else if c % 2 == 1 {
                            bg_odd
                        } else {
                            bg_data
                        };
                        if let Some(bg) = cell_bg {
                            if show_hex && cell_x < client_w {
                                fill_rect(hdc, cell_x, y, cw * 2, row_h, bg);
                            }
                            if show_text && text_x < client_w {
                                fill_rect(hdc, text_x, y, cw, row_h, bg);
                            }
                        }
                    }
                }
                if selected {
                    let (hex_col, text_col) = match tab.column {
                        Column::Hex => (col_sel_bg, COL_SEL_IDLE),
                        Column::Text => (COL_SEL_IDLE, col_sel_bg),
                    };
                    if show_hex && cell_x < client_w {
                        fill_rect(hdc, cell_x, y, cw * 2, row_h, hex_col);
                    }
                    if show_text && text_x < client_w {
                        fill_rect(hdc, text_x, y, cw, row_h, text_col);
                    }
                }
                let Some(info) = info else { continue };
                let (text_color, cell_font) = if is_cur && !info.undefined {
                    (COL_DIFF_CUR_FG, f_diff)
                } else if is_diff && !info.undefined {
                    (COL_DIFF_FG, f_diff)
                } else if info.modified {
                    (col_modified, f_mod)
                } else if info.undefined {
                    (COL_UNDEFINED, f_data)
                } else if c % 2 == 1 {
                    (col_odd, f_odd)
                } else {
                    (col_data, f_data)
                };
                if show_hex && cell_x < client_w && cell_x > -cw * 4 {
                    let hex_str = if info.undefined {
                        "--".to_string()
                    } else if app.hex_upper {
                        format!("{:02X}", info.value)
                    } else {
                        format!("{:02x}", info.value)
                    };
                    let col = if selected && tab.column == Column::Hex { col_sel_fg } else { text_color };
                    text_out(hdc, cell_x, y + 2, &hex_str, col, cell_font);
                }
                if show_text && text_x < client_w {
                    let ch = if info.undefined { '?' } else { display_char(info.value, app.charset) };
                    let (tcol_base, text_font) = if is_cur && !info.undefined {
                        (COL_DIFF_CUR_FG, f_diff)
                    } else if is_diff && !info.undefined {
                        (COL_DIFF_FG, f_diff)
                    } else if info.modified {
                        (col_modified, f_mod)
                    } else if info.undefined {
                        (COL_UNDEFINED, f_data)
                    } else {
                        (col_data, f_data)
                    };
                    let col = if selected && tab.column == Column::Text { col_sel_fg } else { tcol_base };
                    text_out(hdc, text_x, y + 2, &ch.to_string(), col, text_font);
                }
                if off == tab.caret {
                    caret_hex = Some((cell_x, y));
                    caret_text = Some((text_x, y));
                }
            }
        }

        // inspector-range highlight (multi-byte types only, and only
        // while the inspector pane is actually visible)
        if app.show_inspector && tab.caret < doc_len {
            if let Some((hl_start, hl_len)) = app.inspector_highlight(tab) {
                let hl_end = (hl_start + hl_len as u64).min(doc_len);
                if hl_end > hl_start {
                    let mut seg = hl_start;
                    while seg < hl_end {
                        let disp = tab.disp_row_of(bpr, seg);
                        let r = disp as i64 - tab.scroll_row as i64;
                        if r < 0 {
                            seg = tab.va_row_start(bpr, disp + 1).min(hl_end);
                            continue;
                        }
                        if r as u64 >= visible_rows {
                            break;
                        }
                        let row_start = tab.va_row_start(bpr, disp);
                        if tab.doc.is_undefined(seg) {
                            // Folded gap (RAM): skip to the next display row.
                            seg = tab.va_row_start(bpr, disp + 1).min(hl_end);
                            continue;
                        }
                        let y = row_h + r as i32 * row_h;
                        let row_end = (row_start + bpr as u64).min(hl_end);
                        let c0 = (seg - row_start) as usize;
                        let c1 = (row_end - row_start) as usize;
                        if c1 > 0 {
                            unsafe {
                                let pen = CreatePen(PS_SOLID, 2, COL_HL);
                                let old = SelectObject(hdc, pen as HGDIOBJ);
                                let brush = GetStockObject(NULL_BRUSH);
                                let oldb = SelectObject(hdc, brush);
                                if show_hex {
                                    let x0 = g.hex_x + (col_char_start(c0, group) - hs_chars) * cw - 1;
                                    let x1 = g.hex_x + (col_char_start(c1 - 1, group) - hs_chars) * cw + cw * 2 + 1;
                                    Rectangle(hdc, x0, y + 1, x1, y + row_h - 1);
                                }
                                if show_text {
                                    let x0 = g.text_x + (c0 as i32 - hs as i32) * cw - 1;
                                    let x1 = g.text_x + (c1 as i32 - hs as i32) * cw + 1;
                                    Rectangle(hdc, x0, y + 1, x1, y + row_h - 1);
                                }
                                SelectObject(hdc, oldb);
                                SelectObject(hdc, old);
                                DeleteObject(pen as HGDIOBJ);
                            }
                        }
                        seg = row_end;
                    }
                }
            }
        }

        // carets
        if focused {
            if let Some((hx, hy)) = caret_hex {
                if tab.column == Column::Hex {
                    if caret_visible && hx < client_w {
                        caret_bar(hdc, hx + tab.nibble_pos as i32 * cw, hy + 2, row_h - 4);
                    }
                } else if show_hex {
                    dashed_rect(hdc, hx, hy + 1, cw * 2 - 1, row_h - 2, COL_GHOST);
                }
            }
            if let Some((tx, ty)) = caret_text {
                if tab.column == Column::Text {
                    if caret_visible && tx < client_w {
                        caret_bar(hdc, tx - 1, ty + 2, row_h - 4);
                    }
                } else if show_text {
                    dashed_rect(hdc, tx, ty + 1, cw - 1, row_h - 2, COL_GHOST);
                }
            }
            // EOF caret
            if !tab.doc.is_ram() && (tab.caret == doc_len && doc_len > 0 || (doc_len == 0 && tab.caret == 0)) {
                let eof_row = doc_len / bpr as u64;
                let eof_col = (doc_len % bpr as u64) as usize;
                let r = eof_row as i64 - tab.scroll_row as i64;
                if r >= 0 && (r as u64) < visible_rows {
                    let y = row_h + r as i32 * row_h;
                    let hx = g.hex_x + (col_char_start(eof_col, group) - hs_chars) * cw;
                    let tx = g.text_x + (eof_col as i32 - hs as i32) * cw;
                    if tab.column == Column::Hex {
                        if show_text {
                            dashed_rect(hdc, tx, y + 1, cw - 1, row_h - 2, COL_GHOST);
                        }
                        if caret_visible && show_hex {
                            caret_bar(hdc, hx, y + 2, row_h - 4);
                        }
                    } else {
                        if show_hex {
                            dashed_rect(hdc, hx, y + 1, cw * 2 - 1, row_h - 2, COL_GHOST);
                        }
                        if caret_visible && show_text {
                            caret_bar(hdc, tx - 1, y + 2, row_h - 4);
                        }
                    }
                }
            }
        }
        // current-diff frame: heavy outline on the jump-target cell
        // so it stands apart from the other amber diffs.
        if let Some(cmp) = &app.compare {
            if let Some(&off) = cmp.diffs.get(cmp.idx) {
                let (drow, c) = if tab.doc.is_ram() {
                    let d = tab.disp_row_of(bpr, off);
                    (d, (off - tab.va_row_start(bpr, d)) as usize)
                } else {
                    (off / bpr as u64, (off % bpr as u64) as usize)
                };
                let r = drow as i64 - tab.scroll_row as i64;
                if r >= 0 && (r as u64) < visible_rows {
                    let y = row_h + r as i32 * row_h;
                    let frame = |x0: i32, wdt: i32| {
                        fill_rect(hdc, x0 - 1, y + 1, wdt + 2, 2, COL_DIFF_FRAME);
                        fill_rect(hdc, x0 - 1, y + row_h - 3, wdt + 2, 2, COL_DIFF_FRAME);
                        fill_rect(hdc, x0 - 1, y + 1, 2, row_h - 2, COL_DIFF_FRAME);
                        fill_rect(hdc, x0 + wdt - 1, y + 1, 2, row_h - 2, COL_DIFF_FRAME);
                    };
                    if show_hex {
                        let cell_x = g.hex_x + (col_char_start(c, group) - hs_chars) * cw;
                        frame(cell_x, cw * 2);
                    }
                    if show_text {
                        let tx = g.text_x + (c as i32 - hs as i32) * cw;
                        frame(tx, cw);
                    }
                }
            }
        }
        let _ = VisibleColumns::Both;
    }
}
