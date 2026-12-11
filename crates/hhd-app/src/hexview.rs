//! The hex view widget: virtualized rendering of offset / hex / decoded
//! text columns. Only the visible rows are read from the backend document,
//! which is what makes multi-gigabyte files scroll instantly.
//!
//! Interaction follows the probed HxD model: the caret is a nibble slot
//! (clicking rounds to the nearest slot), the active caret blinks while
//! the ghost caret in the other column stays steady, Shift+click extends
//! the selection, double-click selects a word, and Shift+wheel / trackpad
//! X scrolls horizontally. Byte grouping, visible-columns and
//! adapt-to-window-width mirror HxD's View menu.

use super::app::{offset_letter, offset_width, App, Column, VisibleColumns};
use hhd_core::document::OffsetBase;
use hhd_core::encoding::{decode_char, display_char};
use egui::{Align2, Color32, FontId, PointerButton, Pos2, Rect, Sense, Stroke};

/// Char-unit x of byte `c`'s first digit within a hex row (3 chars per
/// byte: two digits + one space; plus one extra space char before each
/// new group when grouping is enabled, group > 1 -- HxD measured pitch
/// is exactly 3 advances at group 1).
fn col_char_start(c: usize, group: usize) -> f32 {
    let extra = if group <= 1 { 0 } else { c / group };
    (c * 3 + extra) as f32
}

/// Total char width of the hex area for `bpr` bytes (gaps only between
/// groups inside the row).
fn hex_width_chars(bpr: usize, group: usize) -> f32 {
    let extra = if group <= 1 { 0 } else { bpr.saturating_sub(1) / group };
    (bpr * 3 + extra) as f32
}

/// Map a pointer position to (offset, nibble_pos, column), if inside the
/// grid. Clicks round to the nearest nibble slot (HxD behaviour) and clamp
/// to the document bounds (EOF slot included).
#[allow(clippy::too_many_arguments)]
fn pos_to_offset(
    pos: Pos2,
    grid_min: Pos2,
    header_h: f32,
    row_h: f32,
    bpr: usize,
    scroll_row: u64,
    offset_w: f32,
    char_w: f32,
    doc_len: u64,
    hscroll_bytes: i64,
    byte_group: usize,
    visible: VisibleColumns,
) -> Option<(u64, u8, Column)> {
    let y = pos.y - (grid_min.y + header_h);
    if y < 0.0 {
        return None;
    }
    let row = scroll_row + (y / row_h) as u64;
    let group = byte_group.max(1);
    let show_hex = matches!(visible, VisibleColumns::Both | VisibleColumns::HexOnly);
    let show_text = matches!(visible, VisibleColumns::Both | VisibleColumns::TextOnly);
    let marker_w = char_w;
    let hex_x = grid_min.x + marker_w + offset_w + char_w * 2.0;
    let hs = hscroll_bytes.max(0) as usize;
    let shift_chars = col_char_start(hs, group);
    let hex_screen_x = hex_x - shift_chars * char_w;
    let text_origin = if show_hex {
        hex_x + hex_width_chars(bpr, group) * char_w + char_w
    } else {
        hex_x
    };
    let text_screen_x = text_origin - hs as f32 * char_w;

    let (idx, nibble, column): (i64, u8, Column) = if show_text && pos.x >= text_screen_x {
        let rel = (pos.x - text_screen_x) / char_w;
        (hscroll_bytes + rel.floor() as i64, 0, Column::Text)
    } else if show_hex && pos.x >= hex_screen_x {
        // char units from the row's hex start (unshifted)
        let u = (pos.x - hex_x) / char_w + shift_chars;
        let mut found_idx = bpr as i64;
        let mut found_nib = 0u8;
        for c in 0..bpr {
            let s = col_char_start(c, group);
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
    let idx = if column == Column::Text {
        idx.min(bpr as i64 - 1)
    } else {
        idx
    };
    // clamp the total slot to EOF
    let slot = row as i128 * bpr as i128 * 2 + idx as i128 * 2 + nibble as i128;
    let slot = slot.clamp(0, doc_len as i128 * 2);
    Some(((slot / 2) as u64, (slot % 2) as u8, column))
}

/// Expand a double-click "word" selection (text column only; HxD
/// hex-column double-click just places the caret) over the whole
/// document: the identifier run (alphanumeric or '_') around `off`.
/// Returns an empty range when the clicked byte is not a word char.
fn word_range_at(doc: &hhd_core::document::HexDocument, off: u64, charset: hhd_core::encoding::TextCharset) -> (u64, u64) {
    let len = doc.len();
    if off >= len {
        return (off, off);
    }
    let is_word = |b: u8| {
        let c = decode_char(b, charset);
        c.is_alphanumeric() || c == '_'
    };
    let first = doc.byte_at(off).ok().flatten().unwrap_or(0);
    if !is_word(first) {
        return (off, off);
    }
    // expand left in chunks
    let mut start = off;
    while start > 0 {
        let from = start.saturating_sub(8192);
        let data = doc.read_range(from, start - from).unwrap_or_default();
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
    // expand right in chunks
    let mut end = off + 1;
    while end < len {
        let take = 8192u64.min(len - end);
        let data = doc.read_range(end, take).unwrap_or_default();
        let mut advanced = false;
        for &b in data.iter() {
            if is_word(b) {
                end += 1;
                advanced = true;
            } else {
                break;
            }
        }
        if !advanced || end >= len || (end - off) < take + 1 {
            break;
        }
    }
    (start, end)
}

/// Text draw honouring the Format-page Bold attribute (egui fonts carry
/// no weight, so bold is a slight horizontal double-strike).
#[allow(clippy::too_many_arguments)]
fn draw_text(
    painter: &egui::Painter,
    pos: Pos2,
    align: Align2,
    text: impl Into<String>,
    font: FontId,
    color: Color32,
    bold: bool,
) {
    let text = text.into();
    painter.text(pos, align, text.clone(), font.clone(), color);
    if bold {
        painter.text(pos + egui::vec2(0.6, 0.0), align, text, font, color);
    }
}

/// Dashed rectangle outline (HxD's ghost caret style).
fn dashed_rect(painter: &egui::Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.0_f32, color);
    let dash = 3.0;
    let gap = 2.0;
    let mut x = rect.min.x;
    while x < rect.max.x {
        let xe = (x + dash).min(rect.max.x);
        painter.line_segment([Pos2::new(x, rect.min.y), Pos2::new(xe, rect.min.y)], stroke);
        painter.line_segment([Pos2::new(x, rect.max.y), Pos2::new(xe, rect.max.y)], stroke);
        x += dash + gap;
    }
    let mut y = rect.min.y;
    while y < rect.max.y {
        let ye = (y + dash).min(rect.max.y);
        painter.line_segment([Pos2::new(rect.min.x, y), Pos2::new(rect.min.x, ye)], stroke);
        painter.line_segment([Pos2::new(rect.max.x, y), Pos2::new(rect.max.x, ye)], stroke);
        y += dash + gap;
    }
}

pub fn show_hex_view(app: &mut App, ui: &mut egui::Ui) {
    let idx = app.active;
    show_hex_view_for(app, ui, idx);
}

/// Render the hex view for an arbitrary tab (compare mode renders two).
pub fn show_hex_view_for(app: &mut App, ui: &mut egui::Ui, tab_idx: usize) {
    let available = ui.available_size();
    let (rect, response) = ui.allocate_exact_size(available, Sense::click_and_drag());
    if tab_idx == app.active {
        app.hexview_id = Some(response.id);
        if app.pending_hex_focus {
            // Restore editor focus after a dialog (compare start/end)
            // without referencing a stale widget id from a prior layout.
            response.request_focus();
            app.pending_hex_focus = false;
        }
    }
    let painter = ui.painter_at(rect);

    // chrome painting
    painter.rect_filled(rect, 0.0, Color32::WHITE);

    let font = app.mono_font();
    let row_h = (font.size * 1.45).max(18.0);
    let char_galley = painter.layout_no_wrap("0".to_string(), font.clone(), Color32::BLACK);
    let char_w = char_galley.size().x.max(1.0).min(20.0).max(4.0);

    let charset = app.charset;
    let blink_on = app.caret_blink_on;
    let confirm_open = app.confirm_size_open;
    let visible = app.visible_columns;
    let byte_group = app.byte_group.max(1);
    let offset_base = app.offset_base;
    let insp_highlight = app.inspector_highlight;
    // Format-page element colours/bold + View hex case (Options dialog).
    let rgba = |c: [u8; 4]| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]);
    let offset_color = rgba(app.fmt_offset_fg);
    let data_color = rgba(app.fmt_data_fg);
    let odd_color = rgba(app.fmt_data_odd_fg);
    let modified_color = rgba(app.fmt_modified_fg);
    let sel_bg = rgba(app.fmt_sel_bg);
    let sel_fg = rgba(app.fmt_sel_fg);
    let offset_bold = app.fmt_offset_bold;
    let data_bold = app.fmt_data_bold;
    let odd_bold = app.fmt_data_odd_bold;
    let modified_bold = app.fmt_modified_bold;
    let hex_upper = app.hex_upper;
    let show_hex = matches!(visible, VisibleColumns::Both | VisibleColumns::HexOnly);
    let show_text = matches!(visible, VisibleColumns::Both | VisibleColumns::TextOnly);

    // Adapt-to-window-width: recompute bytes-per-row from the available
    // width (HxD View > Adapt to window width).
    if app.adapt_width && tab_idx == app.active {
        let doc_len0 = app.tabs.get(tab_idx).map(|t| t.doc.len()).unwrap_or(0);
        let off_w = offset_width(doc_len0, offset_base) as f32 * char_w;
        let per_byte_chars = (if show_hex { 3.0 } else { 0.0 })
            + (if show_text { 1.0 } else { 0.0 })
            + (if show_hex && byte_group > 1 { 1.0 / byte_group as f32 } else { 0.0 });
        let gap = if show_hex && show_text { char_w } else { 0.0 };
        let avail_chars = (available.x - char_w - off_w - char_w * 2.0 - gap - 14.0).max(per_byte_chars * char_w);
        let cols = (avail_chars / (per_byte_chars * char_w)).floor() as usize;
        app.bytes_per_row = cols.clamp(1, 4096);
    }
    let bpr = app.bytes_per_row.max(1);

    let Some(tab) = app.tabs.get_mut(tab_idx) else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "No document open",
            font,
            Color32::GRAY,
        );
        return;
    };

    let doc_len = tab.doc.len();
    let total_rows = if doc_len == 0 {
        1
    } else {
        doc_len.div_ceil(bpr as u64)
    };
    let offset_digits = offset_width(doc_len, offset_base);
    let offset_w = char_w * offset_digits as f32;
    let header_h = row_h;
    let scrollbar_w = 14.0;
    let visible_rows = (((rect.height() - header_h) / row_h).floor() as u64).max(1);
    tab.visible_rows = visible_rows;
    let max_scroll = total_rows.saturating_sub(visible_rows);
    if tab.scroll_row > max_scroll {
        tab.scroll_row = max_scroll;
    }
    let scroll_row = tab.scroll_row;
    if tab.hscroll_bytes < 0 {
        tab.hscroll_bytes = 0;
    }
    if tab.hscroll_bytes > bpr as i64 {
        tab.hscroll_bytes = bpr as i64;
    }
    let hscroll = tab.hscroll_bytes;
    let hs_chars = col_char_start(hscroll.max(0) as usize, byte_group);

    // focus tracking for keyboard handling in app.rs
    if response.clicked() || response.drag_started() {
        response.request_focus();
    }
    if response.clicked_by(PointerButton::Primary) {
        tab.editor_focused = true;
    }
    if !tab.focus_requested {
        response.request_focus();
        tab.focus_requested = true;
    }
    // Lock arrow/Tab/Esc keys to this widget while it has focus, so egui's
    // focus navigation doesn't steal focus into the inspector on the first
    // arrow press (which silently disabled all editor keyboard input).
    if response.has_focus() {
        ui.ctx().memory_mut(|m| {
            m.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            )
        });
    }
    // Paint the caret whenever the editor is the active surface (tab-scoped
    // focus flag), even before the widget itself receives egui focus --
    // e.g. right after launch. It hides while some other widget (inspector
    // text editor, dialog input) owns the keyboard focus.
    let any_focused = ui.ctx().memory(|m| m.focused().is_some());
    let focused = tab.editor_focused && (response.has_focus() || !any_focused);
    let caret_visible = focused && blink_on;

    // mouse wheel: vertical row scrolling (accumulated, ~3 rows per notch);
    // Shift+wheel or trackpad X scrolls horizontally by columns.
    if response.hovered() && !confirm_open {
        let input = ui.input(|i| (i.raw_scroll_delta, i.modifiers.shift));
        let delta = input.0;
        if input.1 || delta.x.abs() > 0.5 {
            let dx = if input.1 { delta.y } else { delta.x };
            if dx != 0.0 {
                let step = (-dx / 40.0).round() as i64;
                if step != 0 {
                    tab.hscroll_bytes = (tab.hscroll_bytes + step).clamp(0, bpr as i64);
                }
            }
        } else if delta.y != 0.0 {
            let total = tab.scroll_frac + (-delta.y / 40.0);
            let whole = total.trunc() as i64;
            if whole != 0 {
                let cur = tab.scroll_row as i128 + whole as i128;
                tab.scroll_row = cur.clamp(0, max_scroll as i128) as u64;
            }
            tab.scroll_frac = total - whole as f32;
        }
    }

    let marker_w = char_w;
    let hex_x = rect.min.x + marker_w + offset_w + char_w * 2.0;
    let cell_w = char_w * 3.0;
    let text_origin = if show_hex {
        hex_x + hex_width_chars(bpr, byte_group) * char_w + char_w
    } else {
        hex_x
    };

    // scrollbar interaction takes precedence over cell picking
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let shift_held = ui.input(|i| i.modifiers.shift);
    // egui reports clicked()/double_clicked() on the RELEASE frame, when
    // is_pointer_button_down_on() is already false -- gating caret placement
    // on it made plain clicks never move the caret. Place caret/anchor on
    // mouse-down instead (HxD does the same); drags then extend from there.
    let pressed = ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary));
    let on_scrollbar = pointer
        .map(|p| p.x > rect.max.x - scrollbar_w && p.y > rect.min.y + header_h)
        .unwrap_or(false);
    // Context menu open: a press outside it closes the menu and is
    // consumed (HxD/Win32 popup behaviour -- no caret placement).
    let suppress_click = if app.ctx_menu_open {
        let any_pressed = pressed
            || ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary));
        let outside = pointer.map(|p| !app.ctx_menu_rect.contains(p)).unwrap_or(false);
        if any_pressed && outside {
            app.ctx_menu_open = false;
            true
        } else {
            false
        }
    } else {
        false
    };
    if on_scrollbar && response.is_pointer_button_down_on() && max_scroll > 0 {
        if let Some(p) = pointer {
            let track_h = rect.height() - header_h;
            let ratio = ((p.y - (rect.min.y + header_h)) / track_h.max(1.0)).clamp(0.0, 1.0);
            tab.scroll_row = (ratio * total_rows as f32) as u64;
            if tab.scroll_row > max_scroll {
                tab.scroll_row = max_scroll;
            }
        }
    } else if !confirm_open && !suppress_click {
        if let Some(p) = pointer {
            if let Some((off, nib, column)) = pos_to_offset(
                p, rect.min, header_h, row_h, bpr, scroll_row, offset_w, char_w, doc_len, hscroll, byte_group, visible,
            ) {
                // HxD context menu: secondary click opens it without
                // moving the caret or touching the selection. Fields are
                // assigned directly (tab is borrowed) instead of via a
                // whole-App method call.
                if !on_scrollbar && response.clicked_by(PointerButton::Secondary) {
                    response.request_focus();
                    app.active = tab_idx;
                    let sel = tab.selection_range();
                    let inside = sel.map(|(s, e)| off >= s && off < e).unwrap_or(false);
                    app.ctx_menu_state = crate::app::ctx_menu_state(
                        tab.doc.can_undo(),
                        sel.is_some(),
                        inside,
                        tab.nibble_pos,
                        crate::app::clipboard_has_text(),
                    );
                    app.ctx_menu_pos = p;
                    app.ctx_menu_rect = Rect::ZERO;
                    app.ctx_menu_open = true;
                    app.ctx_menu_highlight = None;
                    app.insp_ctx_open = false;
                }
                // double_clicked first: egui may flag it on the second press
                // frame (same frame as `pressed`) or on its release; either
                // way it must win over plain caret placement. HxD word
                // selection exists only in the text column; hex-column
                // double-click falls through to plain caret placement.
                else if response.double_clicked() && column == Column::Text {
                    let (s, e) = word_range_at(&tab.doc, off, charset);
                    if s == e {
                        // Non-word char: HxD leaves just the caret.
                        tab.anchor = None;
                        tab.caret = off;
                        tab.nibble_pos = 0;
                    } else {
                        tab.select_range(s, e);
                        // HxD leaves the caret at the word start.
                        tab.anchor = Some(e);
                        tab.anchor_nibble = 0;
                        tab.caret = s;
                        tab.nibble_pos = 0;
                    }
                    tab.column = column;
                } else if pressed && response.hovered() && !on_scrollbar {
                    tab.close_nibble_group();
                    if shift_held {
                        if tab.anchor.is_none() {
                            tab.anchor = Some(tab.caret);
                            tab.anchor_nibble = tab.nibble_pos;
                        }
                        tab.drag_anchor = tab.anchor;
                    } else {
                        tab.anchor = None;
                        tab.drag_anchor = Some(off);
                    }
                    tab.caret = off;
                    tab.column = column;
                    tab.nibble_pos = nib;
                    app.active = tab_idx;
                } else if response.dragged() {
                    if tab.anchor.is_none() {
                        tab.anchor = tab.drag_anchor;
                        tab.anchor_nibble = 0;
                    }
                    tab.caret = off;
                    tab.column = column;
                    tab.nibble_pos = nib;
                }
            }
        }
    }

    // header row
    let header_y = rect.min.y;
    draw_text(
        &painter,
        Pos2::new(rect.min.x + marker_w, header_y + 2.0),
        Align2::LEFT_TOP,
        format!("Offset({})", offset_letter(offset_base)),
        font.clone(),
        offset_color,
        offset_bold,
    );
    if show_hex {
        for c in 0..bpr {
            if c % byte_group != 0 {
                continue;
            }
            let x = hex_x + (col_char_start(c, byte_group) - hs_chars) * char_w;
            draw_text(
                &painter,
                Pos2::new(x, header_y + 2.0),
                Align2::LEFT_TOP,
                if hex_upper { format!("{c:02X}") } else { format!("{c:02x}") },
                font.clone(),
                offset_color,
                offset_bold,
            );
        }
    }
    if show_text {
        draw_text(
            &painter,
            Pos2::new(text_origin - hscroll as f32 * char_w, header_y + 2.0),
            Align2::LEFT_TOP,
            "Decoded text",
            font.clone(),
            offset_color,
            offset_bold,
        );
    }
    painter.line_segment(
        [Pos2::new(rect.min.x, rect.min.y + header_h), Pos2::new(rect.right() - scrollbar_w, rect.min.y + header_h)],
        Stroke::new(1.0_f32, Color32::from_rgb(200, 200, 200)),
    );

    // data for visible rows
    let first_off = scroll_row * bpr as u64;
    let want = (visible_rows * bpr as u64).min(doc_len.saturating_sub(first_off));
    let infos = tab.doc.read_range_info(first_off, want).unwrap_or_default();
    let selection = tab.selection_range();
    let caret = tab.caret;
    let nibble_pos = tab.nibble_pos;
    let column = tab.column;

    let sel_color_active = sel_bg;
    let sel_color_idle = Color32::from_rgb(190, 210, 240);

    let mut caret_hex_rect: Option<Rect> = None;
    let mut caret_text_rect: Option<Rect> = None;

    for r in 0..visible_rows {
        let y = rect.min.y + header_h + r as f32 * row_h;
        if y + row_h > rect.max.y + row_h {
            break;
        }
        let row_off = first_off + r * bpr as u64;
        if row_off > doc_len && r > 0 && row_off > first_off + infos.len() as u64 {
            if row_off >= doc_len && infos.is_empty() {
                break;
            }
        }
        // bookmark marker
        if tab.bookmarks.iter().flatten().any(|&b| b == row_off) {
            painter.text(
                Pos2::new(rect.min.x, y + 2.0),
                Align2::LEFT_TOP,
                "\u{25B6}",
                font.clone(),
                Color32::from_rgb(200, 120, 0),
            );
        }
        // offset column
        if row_off < doc_len || (doc_len == 0 && r == 0) {
            let off_text = match offset_base {
                OffsetBase::Hex => {
                    if hex_upper {
                        format!("{row_off:0offset_digits$X}")
                    } else {
                        format!("{row_off:0offset_digits$x}")
                    }
                }
                OffsetBase::Decimal => format!("{row_off:0offset_digits$}"),
                OffsetBase::Octal => format!("{row_off:0offset_digits$o}"),
            };
            draw_text(
                &painter,
                Pos2::new(rect.min.x + marker_w, y + 2.0),
                Align2::LEFT_TOP,
                off_text,
                font.clone(),
                offset_color,
                offset_bold,
            );
        }
        for c in 0..bpr {
            let idx = (r * bpr as u64 + c as u64) as usize;
            let info = infos.get(idx);
            let off = row_off + c as u64;
            let cell_x = hex_x + (col_char_start(c, byte_group) - hs_chars) * char_w;
            let cell_rect = Rect::from_min_size(Pos2::new(cell_x, y), egui::vec2(cell_w, row_h));
            let text_cell_rect =
                Rect::from_min_size(Pos2::new(text_origin + (c as i64 - hscroll) as f32 * char_w, y), egui::vec2(char_w, row_h));

            let selected = selection
                .map(|(s, e)| off >= s && off < e)
                .unwrap_or(false);
            if selected {
                let (hex_col, text_col) = match column {
                    Column::Hex => (sel_color_active, sel_color_idle),
                    Column::Text => (sel_color_idle, sel_color_active),
                };
                if show_hex {
                    painter.rect_filled(cell_rect, 0.0, hex_col);
                }
                if show_text {
                    painter.rect_filled(text_cell_rect, 0.0, text_col);
                }
            }

            let Some(info) = info else { continue };
            let (text_color, cell_bold) = if info.modified {
                (modified_color, modified_bold)
            } else if info.undefined {
                (Color32::from_rgb(140, 140, 140), false)
            } else if c % 2 == 1 {
                (odd_color, odd_bold)
            } else {
                (data_color, data_bold)
            };
            if show_hex {
                let hex_str = if info.undefined {
                    "--".to_string()
                } else if hex_upper {
                    format!("{:02X}", info.value)
                } else {
                    format!("{:02x}", info.value)
                };
                draw_text(
                    &painter,
                    Pos2::new(cell_x, y + 2.0),
                    Align2::LEFT_TOP,
                    hex_str,
                    font.clone(),
                    if selected && column == Column::Hex {
                        sel_fg
                    } else {
                        text_color
                    },
                    cell_bold && !(selected && column == Column::Hex),
                );
            }
            if show_text {
                let ch = if info.undefined {
                    '?'
                } else {
                    display_char(info.value, charset)
                };
                // HxD: the odd-column colour applies to hex only; the
                // decoded-text column always uses the base data colour
                // (modified bytes still override in both columns).
                let (text_col_color, text_col_bold) = if info.modified {
                    (modified_color, modified_bold)
                } else if info.undefined {
                    (Color32::from_rgb(140, 140, 140), false)
                } else {
                    (data_color, data_bold)
                };
                draw_text(
                    &painter,
                    Pos2::new(text_origin + (c as i64 - hscroll) as f32 * char_w, y + 2.0),
                    Align2::LEFT_TOP,
                    ch.to_string(),
                    font.clone(),
                    if selected && column == Column::Text {
                        sel_fg
                    } else {
                        text_col_color
                    },
                    text_col_bold && !(selected && column == Column::Text),
                );
            }
            if off == caret {
                if show_hex {
                    caret_hex_rect = Some(cell_rect);
                }
                if show_text {
                    caret_text_rect = Some(text_cell_rect);
                }
                if tab_idx == app.active {
                    app.caret_screen_pos = Some(if column == Column::Text {
                        Pos2::new(text_cell_rect.min.x, text_cell_rect.min.y)
                    } else {
                        Pos2::new(
                            cell_rect.min.x + nibble_pos as f32 * char_w,
                            cell_rect.min.y,
                        )
                    });
                }
            }
        }
    }

    // Inspector range highlight: outline the bytes of the selected
    // inspector row's type (HxD highlights them in the editor).
    if let Some((hl_start, hl_len)) = insp_highlight {
        let hl_end = (hl_start + hl_len as u64).min(doc_len);
        if hl_end > hl_start {
            let hl_color = Color32::from_rgb(30, 100, 200);
            let mut seg_start = hl_start;
            while seg_start < hl_end {
                let row = seg_start / bpr as u64;
                let r = row as i64 - scroll_row as i64;
                if r < 0 {
                    seg_start = ((row + 1) * bpr as u64).min(hl_end);
                    continue;
                }
                if r as u64 >= visible_rows {
                    break;
                }
                let y = rect.min.y + header_h + r as f32 * row_h;
                let row_end = ((row + 1) * bpr as u64).min(hl_end);
                let c0 = (seg_start - row * bpr as u64) as usize;
                let c1 = (row_end - row * bpr as u64) as usize; // exclusive
                if show_hex && c1 > 0 {
                    let x0 = hex_x + (col_char_start(c0, byte_group) - hs_chars) * char_w - 1.0;
                    let x1 = hex_x + (col_char_start(c1 - 1, byte_group) - hs_chars) * char_w + cell_w * 0.66 + 1.0;
                    let rc = Rect::from_min_max(Pos2::new(x0, y + 1.0), Pos2::new(x1, y + row_h - 1.0));
                    painter.rect_stroke(rc, 0.0, Stroke::new(1.5_f32, hl_color), egui::StrokeKind::Inside);
                }
                if show_text && c1 > 0 {
                    let x0 = text_origin + (c0 as i64 - hscroll) as f32 * char_w - 1.0;
                    let x1 = text_origin + (c1 as i64 - hscroll) as f32 * char_w + 1.0;
                    let rc = Rect::from_min_max(Pos2::new(x0, y + 1.0), Pos2::new(x1, y + row_h - 1.0));
                    painter.rect_stroke(rc, 0.0, Stroke::new(1.5_f32, hl_color), egui::StrokeKind::Inside);
                }
                seg_start = row_end;
            }
        }
    }

    // Carets, HxD-style: the active caret is a plain vertical bar at the
    // exact nibble slot (precise for nibble editing); the ghost caret in
    // the inactive column is a steady dashed outline. Active blinks,
    // ghost does not.
    if focused {
        if let Some(r) = caret_hex_rect {
            if column == Column::Hex {
                if caret_visible {
                    let x = r.min.x + nibble_pos as f32 * char_w - 0.5;
                    painter.line_segment(
                        [Pos2::new(x, r.min.y + 2.0), Pos2::new(x, r.max.y - 2.0)],
                        Stroke::new(1.5_f32, Color32::BLACK),
                    );
                }
            } else {
                let shrink = Rect::from_min_size(
                    Pos2::new(r.min.x, r.min.y + 1.0),
                    egui::vec2(r.width() - char_w - 1.0, r.height() - 2.0),
                );
                dashed_rect(&painter, shrink, Color32::from_rgb(150, 150, 150));
            }
        }
        if let Some(r) = caret_text_rect {
            if column == Column::Text {
                if caret_visible {
                    painter.line_segment(
                        [Pos2::new(r.min.x - 1.0, r.min.y + 2.0), Pos2::new(r.min.x - 1.0, r.max.y - 2.0)],
                        Stroke::new(1.5_f32, Color32::BLACK),
                    );
                }
            } else {
                let shrink = Rect::from_min_size(
                    Pos2::new(r.min.x, r.min.y + 1.0),
                    egui::vec2(r.width() - 1.0, r.height() - 2.0),
                );
                dashed_rect(&painter, shrink, Color32::from_rgb(150, 150, 150));
            }
        }
    }

    // EOF caret (caret == len): same blinking vertical bar as the normal
    // caret (no hollow box), ghost outline in the other column.
    if focused && caret == doc_len {
        let eof_row = (doc_len / bpr as u64) as i64;
        let eof_col = (doc_len % bpr as u64) as usize;
        let r = eof_row - scroll_row as i64;
        if r >= 0 && (r as u64) < visible_rows {
            let y = rect.min.y + header_h + r as f32 * row_h;
            let hex_cell = Rect::from_min_size(
                Pos2::new(hex_x + (col_char_start(eof_col, byte_group) - hs_chars) * char_w, y),
                egui::vec2(cell_w, row_h),
            );
            let text_cell = Rect::from_min_size(
                Pos2::new(text_origin + (eof_col as i64 - hscroll) as f32 * char_w, y),
                egui::vec2(char_w, row_h),
            );
            let shrink = |rc: Rect| {
                Rect::from_min_size(
                    Pos2::new(rc.min.x, rc.min.y + 1.0),
                    egui::vec2(rc.width() - 1.0, rc.height() - 2.0),
                )
            };
            if show_text && column == Column::Hex {
                dashed_rect(&painter, shrink(text_cell), Color32::from_rgb(150, 150, 150));
            }
            if show_hex && column == Column::Text {
                dashed_rect(&painter, shrink(hex_cell), Color32::from_rgb(150, 150, 150));
            }
            if caret_visible {
                let active_rect = match column {
                    Column::Hex => hex_cell,
                    Column::Text => text_cell,
                };
                let active_shown = match column {
                    Column::Hex => show_hex,
                    Column::Text => show_text,
                };
                if active_shown {
                    if tab_idx == app.active {
                        app.caret_screen_pos = Some(Pos2::new(
                            active_rect.min.x
                                + match column {
                                    Column::Hex => nibble_pos as f32 * char_w,
                                    Column::Text => 0.0,
                                },
                            active_rect.min.y,
                        ));
                    }
                    let x = match column {
                        Column::Hex => active_rect.min.x + nibble_pos as f32 * char_w - 0.5,
                        Column::Text => active_rect.min.x - 1.0,
                    };
                    painter.line_segment(
                        [Pos2::new(x, active_rect.min.y + 2.0), Pos2::new(x, active_rect.max.y - 2.0)],
                        Stroke::new(1.5_f32, Color32::BLACK),
                    );
                }
            }
        }
    }

    // scrollbar
    let track = Rect::from_min_max(
        Pos2::new(rect.max.x - scrollbar_w, rect.min.y + header_h),
        Pos2::new(rect.max.x, rect.max.y),
    );
    painter.rect_filled(track, 0.0, Color32::from_rgb(230, 230, 230));
    if total_rows > 0 {
        let thumb_h = (visible_rows as f32 / total_rows as f32 * track.height()).max(20.0).min(track.height());
        let denom = total_rows.saturating_sub(visible_rows).max(1) as f32;
        let thumb_y = track.min.y + (scroll_row as f32 / denom) * (track.height() - thumb_h);
        let thumb = Rect::from_min_max(
            Pos2::new(track.min.x + 2.0, thumb_y),
            Pos2::new(track.max.x - 2.0, thumb_y + thumb_h),
        );
        painter.rect_filled(thumb, 3.0, Color32::from_rgb(170, 170, 170));
    }

    // Context menu paints last (foreground Area, above the scrollbar).
    show_ctx_menu(app, ui);
}

/// One row of the editor context menu: label left, shortcut right.
/// Returns via `app.ctx_menu_action` (consumed in update()).
/// `idx` is the keyboard-highlight row (HxD popup navigation).
fn ctx_item(
    app: &mut App,
    ui: &mut egui::Ui,
    idx: usize,
    enabled: bool,
    label: &str,
    shortcut: &str,
    action: crate::app::Action,
) {
    ui.horizontal(|ui| {
        let r = ui.add_enabled(enabled, egui::Button::new(label));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !shortcut.is_empty() {
                ui.label(shortcut);
            }
        });
        if r.hovered() {
            app.ctx_menu_highlight = Some(idx);
        }
        if app.ctx_menu_highlight == Some(idx) {
            ui.painter().rect_stroke(
                r.rect.expand(1.5),
                3.0,
                Stroke::new(1.0_f32, ui.visuals().selection.stroke.color),
                egui::StrokeKind::Inside,
            );
        }
        if r.clicked() {
            app.ctx_menu_action = Some(action);
            app.ctx_menu_open = false;
        }
    });
}

/// Paint the HxD editor context menu (foreground Area at the stored
/// position; item clicks queue `ctx_menu_action`). Outside-press close
/// is handled where the click is processed (suppress_click).
fn show_ctx_menu(app: &mut App, ui: &mut egui::Ui) {
    if !app.ctx_menu_open {
        return;
    }
    let ctx = ui.ctx().clone();
    let screen = ctx.screen_rect();
    let mut pos = app.ctx_menu_pos;
    pos.x = pos.x.min(screen.max.x - 230.0).max(screen.min.x);
    pos.y = pos.y.min(screen.max.y - 360.0).max(screen.min.y);
    let st = app.ctx_menu_state;
    let area = egui::Area::new(egui::Id::new("hhd_hex_ctx_menu"))
        .fixed_pos(pos)
        .order(egui::Order::Foreground)
        .show(&ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(215.0);
                for (idx, (label, shortcut, enabled, action)) in
                    crate::app::ctx_menu_items(st).iter().enumerate()
                {
                    if matches!(idx, 1 | 6 | 7) {
                        ui.separator();
                    }
                    if let Some(action) = action {
                        ctx_item(app, ui, idx, *enabled, label, shortcut, *action);
                    }
                }
            });
        });
    app.ctx_menu_rect = area.response.rect;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_range_identifier_runs() {
        let doc = hhd_core::document::HexDocument::from_memory(
            b"ab cd_ef gh\x00ij  kl".to_vec(),
        );
        let cs = hhd_core::encoding::TextCharset::WindowsAnsi;
        // letters + underscore form one identifier run
        assert_eq!(word_range_at(&doc, 6, cs), (3, 8));
        assert_eq!(word_range_at(&doc, 5, cs), (3, 8));
        assert_eq!(word_range_at(&doc, 0, cs), (0, 2));
        assert_eq!(word_range_at(&doc, 10, cs), (9, 11));
        // control byte and space: no word (empty range)
        assert_eq!(word_range_at(&doc, 11, cs), (11, 11));
        assert_eq!(word_range_at(&doc, 2, cs), (2, 2));
        assert_eq!(word_range_at(&doc, 12, cs), (12, 14));
    }

    #[test]
    fn hex_pitch_matches_hxd_three_advances_at_group_one() {
        // HxD measured: byte pitch = 3.0 advances at byte-group 1
        // (two digits + one space), wider only between groups when
        // grouping is enabled.
        assert_eq!(col_char_start(0, 1), 0.0);
        assert_eq!(col_char_start(1, 1), 3.0);
        assert_eq!(col_char_start(15, 1), 45.0);
        assert_eq!(hex_width_chars(16, 1), 48.0);
        // group 2: extra space before bytes 2, 4, 6, ...
        assert_eq!(col_char_start(1, 2), 3.0);
        assert_eq!(col_char_start(2, 2), 7.0);
        assert_eq!(col_char_start(3, 2), 10.0);
        assert_eq!(col_char_start(4, 2), 14.0);
        assert_eq!(hex_width_chars(16, 2), 55.0);
    }
}
