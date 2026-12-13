//! Child-window procedures: the hex view (painting/input), the
//! data-inspector pane (painted rows + inline value editing), the
//! splitter between them, and the status-bar subclass (clickable
//! Offset/Block/Length/Insert panels like HxD).

#![allow(non_snake_case)]

use crate::actions::*;
use crate::dialogs::{pcw, wide};
use crate::hexview::{header_toggle_at, paint as hex_paint, pos_to_offset, word_range_at};
use crate::tab::Column;
use crate::App;
use hhd_core::inspector::ValueKind;
use std::ffi::c_void;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

pub const MK_LBUTTON: usize = 0x0001;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

extern "system" {
    fn SetWindowSubclass(hwnd: HWND, proc: isize, id: usize, data: usize) -> i32;
    fn RemoveWindowSubclass(hwnd: HWND, proc: isize, id: usize) -> i32;
    fn DefSubclassProc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> LRESULT;
}

pub fn app_of(hwnd: HWND) -> *mut App {
    unsafe {
        let parent = GetParent(hwnd);
        let target = if parent.is_null() { hwnd } else { parent };
        GetWindowLongPtrW(target, GWLP_USERDATA) as *mut App
    }
}

fn key_down(vk: u16) -> bool {
    // GetKeyState is in windows-sys Win32_UI_Input_KeyboardAndMouse;
    // declared via the crate re-export in main through a helper.
    crate::get_key_state(vk)
}

// -- hex view ------------------------------------------------------------------

pub unsafe extern "system" fn hex_wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> LRESULT {
    unsafe {
        let app_ptr = app_of(hwnd);
        if app_ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let app = &mut *app_ptr;
        // Compare dual-pane: this window may be bound to a fixed tab
        // via GWLP_USERDATA (index+1). Make it active for this message;
        // PAINT restores the previous active tab afterwards so passive
        // repaints (blink timer) don't disturb status/tab state.
        let pane_tab = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as i64 - 1;
        let prev_active = app.active;
        if pane_tab >= 0 && (pane_tab as usize) < app.tabs.len() {
            app.active = pane_tab as usize;
            let mut rc = std::mem::zeroed::<RECT>();
            GetClientRect(hwnd, &mut rc);
            app.hex_client_w = rc.right;
            app.hex_client_h = rc.bottom;
        }
        let result = match msg {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps = std::mem::zeroed::<PAINTSTRUCT>();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = std::mem::zeroed::<RECT>();
                GetClientRect(hwnd, &mut rc);
                let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
                app.hex_client_w = w;
                app.hex_client_h = h;
                // visible-rows bookkeeping for paging/ensure-visible
                let vis = ((h - app.row_h) / app.row_h.max(1)).max(1);
                if let Some(tab) = app.active_tab_mut() {
                    tab.visible_rows = vis as u64;
                }
                if app.double_buffer_ok(w, h) {
                    let mdc = CreateCompatibleDC(hdc);
                    let bmp = CreateCompatibleBitmap(hdc, w.max(1), h.max(1));
                    let old = SelectObject(mdc, bmp as HGDIOBJ);
                    hex_paint(app, mdc, w, h);
                    BitBlt(hdc, 0, 0, w, h, mdc, 0, 0, SRCCOPY);
                    SelectObject(mdc, old);
                    DeleteObject(bmp as HGDIOBJ);
                    DeleteDC(mdc);
                } else {
                    hex_paint(app, hdc, w, h);
                }
                EndPaint(hwnd, &mut ps);
                0
            }
            WM_SETFOCUS => {
                if let Some(tab) = app.active_tab_mut() {
                    tab.editor_focused = true;
                }
                app.reset_blink();
                app.invalidate_hex();
                0
            }
            WM_KILLFOCUS => {
                if let Some(tab) = app.active_tab_mut() {
                    tab.editor_focused = false;
                }
                app.invalidate_hex();
                0
            }
            WM_LBUTTONDOWN => {
                SetFocus(hwnd);
                let x = (lp & 0xFFFF) as i16 as i32;
                let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
                let shift = key_down(VK_SHIFT);
                let bpr = app.effective_bpr(app.hex_client_w);
                // Folded-header marker click folds/unfolds the RAM
                // range instead of placing the caret (Shift+click
                // still extends the selection onto the row).
                if !shift {
                    let toggle_at = app
                        .active_tab()
                        .and_then(|t| header_toggle_at(app, t, x, y, bpr));
                    if let Some(run_start) = toggle_at {
                        if let Some(tab) = app.active_tab_mut() {
                            tab.toggle_section_at(run_start, bpr);
                        }
                        app.update_hex_scrollbar();
                        app.reset_blink();
                        app.update_status();
                        app.invalidate_all();
                        return 0;
                    }
                }
                let hit = app
                    .active_tab()
                    .and_then(|t| pos_to_offset(app, t, x, y, bpr, app.hex_client_w));
                if let Some((off, nib, column)) = hit {
                    let mut new_drag = app.drag_anchor;
                    if let Some(tab) = app.active_tab_mut() {
                        tab.close_nibble_group();
                        if shift {
                            if tab.anchor.is_none() {
                                tab.anchor = Some(tab.caret);
                                tab.anchor_nibble = tab.nibble_pos;
                            }
                            new_drag = tab.anchor;
                        } else {
                            tab.anchor = None;
                            new_drag = Some(off);
                        }
                        tab.caret = off;
                        tab.column = column;
                        tab.nibble_pos = nib;
                    }
                    app.drag_anchor = new_drag;
                    app.mouse_dragging = false;
                    app.reset_blink();
                    app.update_status();
                    SetCapture(hwnd);
                    app.invalidate_all();
                }
                0
            }
            WM_LBUTTONDBLCLK => {
                let x = (lp & 0xFFFF) as i16 as i32;
                let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
                let bpr = app.effective_bpr(app.hex_client_w);
                let hit = app
                    .active_tab()
                    .and_then(|t| pos_to_offset(app, t, x, y, bpr, app.hex_client_w));
                if let Some((off, _nib, column)) = hit {
                    let charset = app.charset;
                    if column == Column::Text {
                        let (s, e) = app.active_tab().map(|t| word_range_at(t, off, charset)).unwrap_or((off, off));
                        if let Some(tab) = app.active_tab_mut() {
                            tab.close_nibble_group();
                            if s == e {
                                tab.anchor = None;
                                tab.caret = off;
                                tab.nibble_pos = 0;
                            } else {
                                tab.select_range(s, e);
                                tab.anchor = Some(e);
                                tab.anchor_nibble = 0;
                                tab.caret = s;
                                tab.nibble_pos = 0;
                            }
                            tab.column = column;
                        }
                    } else if let Some(tab) = app.active_tab_mut() {
                        tab.close_nibble_group();
                        tab.anchor = None;
                        tab.caret = off;
                        tab.column = column;
                        tab.nibble_pos = _nib;
                    }
                    app.drag_anchor = Some(off);
                    app.mouse_dragging = false;
                    app.reset_blink();
                    app.update_status();
                    SetCapture(hwnd);
                    app.invalidate_all();
                }
                0
            }
            WM_MOUSEMOVE => {
                if GetCapture() == hwnd && (wp & MK_LBUTTON) != 0 {
                    let x = (lp & 0xFFFF) as i16 as i32;
                    let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
                    let bpr = app.effective_bpr(app.hex_client_w);
                    let hit = app
                        .active_tab()
                        .and_then(|t| pos_to_offset(app, t, x, y, bpr, app.hex_client_w));
                    if let Some((off, _nib, column)) = hit {
                        let da = app.drag_anchor;
                        if let Some(tab) = app.active_tab_mut() {
                            if tab.anchor.is_none() {
                                // Drag anchor snaps to byte slot 0 (HxD:
                                // probed live - a drag that starts on the
                                // second digit of a byte still anchors at
                                // that byte's slot 0).
                                tab.anchor = da;
                                tab.anchor_nibble = 0;
                            }
                            tab.caret = off;
                            tab.column = column;
                            // HxD mouse drag: the moving end also snaps
                            // to byte slot 0 - the caret bar sits at the
                            // start of the byte under the pointer, never
                            // between its nibbles, wherever in the byte
                            // the pointer is.
                            tab.nibble_pos = 0;
                        }
                        app.mouse_dragging = true;
                        app.reset_blink();
                        app.update_status();
                        app.invalidate_all();
                    }
                }
                0
            }
            WM_LBUTTONUP => {
                if GetCapture() == hwnd {
                    ReleaseCapture();
                }
                app.mouse_dragging = false;
                app.update_status();
                0
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp >> 16) as i16) as i32;
                let shift = key_down(VK_SHIFT);
                let rows_delta = (delta / 120) * 3;
                let bpr = app.effective_bpr(app.hex_client_w);
                if shift {
                    if let Some(tab) = app.active_tab_mut() {
                        // Shift+wheel: horizontal column scroll
                        let step = rows_delta.signum() * -1;
                        tab.hscroll_bytes = (tab.hscroll_bytes + (step * 4) as i64).clamp(0, bpr as i64);
                    }
                } else if let Some(tab) = app.active_tab_mut() {
                    let total_rows = tab.disp_total_rows(bpr);
                    let max_scroll = total_rows.saturating_sub(tab.visible_rows);
                    let new = (tab.scroll_row as i64 - rows_delta as i64).clamp(0, max_scroll as i64) as u64;
                    tab.scroll_row = new;
                }
                app.update_hex_scrollbar();
                app.invalidate_hex();
                0
            }
            WM_VSCROLL => {
                let bpr = app.effective_bpr(app.hex_client_w);
                let code = wp & 0xFFFF;
                let pos = ((wp >> 16) & 0xFFFF) as i32;
                if let Some(tab) = app.active_tab_mut() {
                    let total = tab.disp_total_rows(bpr);
                    let vis = tab.visible_rows.max(1);
                    let max_scroll = total.saturating_sub(vis);
                    tab.scroll_row = match code as i32 {
                        SB_LINEUP => tab.scroll_row.saturating_sub(1),
                        SB_LINEDOWN => (tab.scroll_row + 1).min(max_scroll),
                        SB_PAGEUP => tab.scroll_row.saturating_sub(vis),
                        SB_PAGEDOWN => (tab.scroll_row + vis).min(max_scroll),
                        SB_THUMBTRACK => (pos as u64).min(max_scroll),
                        SB_TOP => 0,
                        SB_BOTTOM => max_scroll,
                        _ => tab.scroll_row,
                    };
                }
                app.update_hex_scrollbar();
                app.invalidate_hex();
                0
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                // SYSKEYDOWN: Alt+key combos (e.g. Alt+Ins) arrive here,
                // not as WM_KEYDOWN.
                let vk = wp as u16;
                let ctrl = key_down(VK_CONTROL);
                let shift = key_down(VK_SHIFT);
                let main = app.main_hwnd;
                let handled = app.hex_keydown(main, vk, ctrl, shift);
                if handled {
                    app.reset_blink();
                    app.invalidate_all();
                    app.update_hex_scrollbar();
                }
                if handled {
                    0
                } else {
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
            }
            WM_CHAR => {
                let ch = wp as u32;
                if ch < 0x20 || ch == 0x7F {
                    return 0;
                }
                if key_down(VK_CONTROL) || key_down(VK_MENU) {
                    return 0;
                }
                let Some(c) = char::from_u32(ch) else { return 0 };
                let main = app.main_hwnd;
                let column = app.active_tab().map(|t| t.column);
                match column {
                    Some(Column::Hex) => {
                        if let Some(d) = c.to_digit(16) {
                            app.type_hex_digit(main, d as u8);
                            app.after_edit();
                        }
                    }
                    Some(Column::Text) => {
                        if let Some(b) = hhd_core::encoding::encode_char(c, app.charset) {
                            app.type_byte(main, b);
                            app.after_edit();
                        }
                    }
                    None => {}
                }
                0
            }
            WM_CONTEXTMENU => {
                // lp is already in SCREEN coordinates (signed 16-bit
                // halves); -1/-1 means keyboard invocation (Shift+F10).
                // TrackPopupMenu wants screen coords; the inside-
                // selection hit test wants client coords.
                let sx = lp as i16 as i32;
                let sy = (lp >> 16) as i16 as i32;
                let (pt, cx, cy) = if sx == -1 && sy == -1 {
                    (caret_screen_point(app, hwnd), -1, -1)
                } else {
                    let mut cp = POINT { x: sx, y: sy };
                    ScreenToClient(hwnd, &mut cp);
                    (POINT { x: sx, y: sy }, cp.x, cp.y)
                };
                show_hex_context_menu(app, pt.x, pt.y, cx, cy);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        };
        if msg == WM_PAINT {
            app.active = prev_active;
        }
        result
    }
}

pub fn total_rows(len: u64, bpr: usize) -> u64 {
    if len == 0 {
        1
    } else {
        len.div_ceil(bpr.max(1) as u64)
    }
}

fn caret_screen_point(app: &App, hwnd: HWND) -> POINT {
    unsafe {
        let mut rc = std::mem::zeroed::<RECT>();
        GetClientRect(hwnd, &mut rc);
        let mut p = POINT { x: rc.left + 40, y: rc.top + 60 };
        if let Some(tab) = app.active_tab() {
            let bpr = app.effective_bpr(app.hex_client_w).max(1);
            let row = tab.disp_row_of(bpr, tab.caret).saturating_sub(tab.scroll_row) as i32;
            p.y += row * app.row_h;
        }
        ClientToScreen(hwnd, &mut p);
        p
    }
}

fn show_hex_context_menu(app: &mut App, sx: i32, sy: i32, cx: i32, cy: i32) {
    unsafe {
        let menu = CreatePopupMenu();
        let (can_undo, has_sel, click_inside, nibble_pos) = match app.active_tab() {
            Some(t) => {
                let inside = if cx >= 0 {
                    let bpr = app.effective_bpr(app.hex_client_w);
                    t.selection_range().and_then(|(s, e)| {
                        pos_to_offset(app, t, cx, cy, bpr, app.hex_client_w).map(|(off, _, _)| off >= s && off < e)
                    }).unwrap_or(false)
                } else {
                    t.selection_range().is_some()
                };
                (t.doc.can_undo(), t.selection_range().is_some(), inside, t.nibble_pos)
            }
            None => (false, false, false, 0),
        };
        let sel_active = has_sel && click_inside;
        let clip = clipboard_has_text(app.main_hwnd);
        let item = |label: &str, id: i32, enabled: bool| {
            let flags = if enabled { MF_STRING } else { MF_STRING | MF_GRAYED };
            AppendMenuW(menu, flags, id as usize, wide(label).as_ptr());
        };
        item("Undo", crate::IDM_UNDO, can_undo);
        item("Cut", crate::IDM_CUT, sel_active);
        item("Copy", crate::IDM_COPY, sel_active);
        item("Paste insert", crate::IDM_PASTE_INS, clip);
        item("Paste write", crate::IDM_PASTE_WRITE, clip);
        item("Delete", crate::IDM_DELETE, sel_active || nibble_pos == 0);
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        item("Fill selection...", crate::IDM_FILL, sel_active);
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        item("Select block...", crate::IDM_SELECT_BLOCK, true);
        item("Select all", crate::IDM_SELECT_ALL, true);
        item("Copy offset", crate::IDM_COPY_OFFSET, true);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_LEFTALIGN, sx, sy, 0, app.main_hwnd, std::ptr::null());
        let _ = DestroyMenu(menu);
        if cmd != 0 {
            app.handle_command_id(app.main_hwnd, cmd as i32);
        }
    }
}

// -- inspector -------------------------------------------------------------------

pub struct InspListRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub row_h: i32,
}

pub fn insp_list_rect(app: &App, w: i32, h: i32) -> InspListRect {
    let s = |v: i32| crate::dialogs::scale(v, app.dpi);
    let header_h = s(24);
    let tab_h = s(22);
    let nav_h = s(28);
    let bottom_h = s(88);
    let y = header_h + tab_h + nav_h;
    InspListRect { x: 0, y, w, h: (h - y - bottom_h).max(0), row_h: s(21) }
}

pub unsafe extern "system" fn inspector_wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> LRESULT {
    unsafe {
        let app_ptr = app_of(hwnd);
        if app_ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let app = &mut *app_ptr;
        match msg {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps = std::mem::zeroed::<PAINTSTRUCT>();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = std::mem::zeroed::<RECT>();
                GetClientRect(hwnd, &mut rc);
                let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
                if app.double_buffer_ok(w, h) {
                    let mdc = CreateCompatibleDC(hdc);
                    let bmp = CreateCompatibleBitmap(hdc, w.max(1), h.max(1));
                    let old = SelectObject(mdc, bmp as HGDIOBJ);
                    paint_inspector(app, mdc, w, h);
                    BitBlt(hdc, 0, 0, w, h, mdc, 0, 0, SRCCOPY);
                    SelectObject(mdc, old);
                    DeleteObject(bmp as HGDIOBJ);
                    DeleteDC(mdc);
                } else {
                    paint_inspector(app, hdc, w, h);
                }
                EndPaint(hwnd, &mut ps);
                0
            }
            WM_SIZE => {
                let w = (lp & 0xFFFF) as i32;
                let h = ((lp >> 16) & 0xFFFF) as i32;
                app.layout_inspector_children(w, h);
                app.update_inspector_scrollbar();
                0
            }
            WM_COMMAND => {
                // forward child button notifications to the main proc
                SendMessageW(GetParent(hwnd), WM_COMMAND, wp, lp);
                0
            }
            WM_LBUTTONDOWN => {
                SetFocus(hwnd);
                let x = (lp & 0xFFFF) as i16 as i32;
                let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
                let s = |v: i32| crate::dialogs::scale(v, app.dpi);
                // close X in header
                if x >= w_of(hwnd) - s(22) && y < s(24) {
                    app.show_inspector = false;
                    let main = app.main_hwnd;
                    app.layout_all(main);
                    app.invalidate_all();
                    return 0;
                }
                let mut rc = std::mem::zeroed::<RECT>();
                GetClientRect(hwnd, &mut rc);
                let lr = insp_list_rect(app, rc.right, rc.bottom);
                if y >= lr.y && y < lr.y + lr.h {
                    let idx = app.inspector_scroll + ((y - lr.y) / lr.row_h.max(1)) as usize;
                    let rows = app.inspector_rows();
                    if idx < rows.len() {
                        app.inspector_selected = idx;
                        // "go to:" link?
                        let goto_x = lr.x + (lr.w * 38) / 100;
                        let goto_w = lr.w * 18 / 100;
                        if x >= goto_x && x < goto_x + goto_w {
                            if rows[idx].byte_len > 1 {
                            if let Some(target) = rows[idx].goto_offset {
                                let bpr = app.effective_bpr_pub();
                                if let Some(tab) = app.active_tab_mut() {
                                    tab.move_to(target, bpr, false);
                                }
                                app.reset_blink();
                                app.update_status();
                                app.invalidate_all();
                                return 0;
                            }
                            }
                        }
                        // HxD: single click on the value starts editing.
                        let value_x = lr.x + (lr.w * 56) / 100;
                        if x >= value_x && rows[idx].editable {
                            let row_h_clone = rows[idx].clone();
                            let caret = app.active_tab().map(|t| t.caret).unwrap_or(0);
                            let row_top = lr.y + ((y - lr.y) / lr.row_h.max(1)) * lr.row_h;
                            start_inspector_edit(app, hwnd, idx, &row_h_clone, caret, value_x, row_top, lr.w - value_x - 4, lr.row_h);
                            return 0;
                        }
                        app.invalidate_inspector();
                    }
                }
                0
            }
            WM_LBUTTONDBLCLK => {
                let x = (lp & 0xFFFF) as i16 as i32;
                let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
                let mut rc = std::mem::zeroed::<RECT>();
                GetClientRect(hwnd, &mut rc);
                let lr = insp_list_rect(app, rc.right, rc.bottom);
                if y >= lr.y && y < lr.y + lr.h {
                    let idx = app.inspector_scroll + ((y - lr.y) / lr.row_h.max(1)) as usize;
                    let rows = app.inspector_rows();
                    if idx < rows.len() && rows[idx].editable {
                        let value_x = lr.x + (lr.w * 56) / 100;
                        if x >= value_x {
                            let row_h_clone = rows[idx].clone();
                            let caret = app.active_tab().map(|t| t.caret).unwrap_or(0);
                            start_inspector_edit(app, hwnd, idx, &row_h_clone, caret, value_x, lr.y + ((y - lr.y) / lr.row_h.max(1)) * lr.row_h, lr.w - value_x - 4, lr.row_h);
                        }
                    }
                }
                0
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp >> 16) as i16) as i32;
                let rows = app.inspector_rows().len();
                let mut rc = std::mem::zeroed::<RECT>();
                GetClientRect(hwnd, &mut rc);
                let lr = insp_list_rect(app, rc.right, rc.bottom);
                let vis = (lr.h / lr.row_h.max(1)).max(1) as usize;
                let max_scroll = rows.saturating_sub(vis);
                let d = (delta / 120) * 3;
                let new = (app.inspector_scroll as i64 - d as i64).clamp(0, max_scroll as i64) as usize;
                app.inspector_scroll = new;
                app.update_inspector_scrollbar();
                app.invalidate_inspector();
                0
            }
            WM_VSCROLL => {
                let rows = app.inspector_rows().len();
                let mut rc = std::mem::zeroed::<RECT>();
                GetClientRect(hwnd, &mut rc);
                let lr = insp_list_rect(app, rc.right, rc.bottom);
                let vis = (lr.h / lr.row_h.max(1)).max(1) as usize;
                let max_scroll = rows.saturating_sub(vis);
                let code = (wp & 0xFFFF) as i32;
                let pos = ((wp >> 16) & 0xFFFF) as i32;
                app.inspector_scroll = match code {
                    x if x == SB_LINEUP as i32 => app.inspector_scroll.saturating_sub(1),
                    x if x == SB_LINEDOWN as i32 => (app.inspector_scroll + 1).min(max_scroll),
                    x if x == SB_PAGEUP as i32 => app.inspector_scroll.saturating_sub(vis),
                    x if x == SB_PAGEDOWN as i32 => (app.inspector_scroll + vis).min(max_scroll),
                    x if x == SB_THUMBTRACK as i32 => (pos as usize).min(max_scroll),
                    x if x == SB_TOP as i32 => 0,
                    x if x == SB_BOTTOM as i32 => max_scroll,
                    _ => app.inspector_scroll,
                };
                app.update_inspector_scrollbar();
                app.invalidate_inspector();
                0
            }
            0x8014 => {
                if wp != 0 {
                    let boxed: Box<InspEditResult> = Box::from_raw(wp as *mut _);
                    let main = app.main_hwnd;
                    let kind = boxed.kind.clone();
                    app.apply_inspector_edit(main, kind, &boxed.text, boxed.caret, boxed.byte_len);
                    app.after_edit();
                }
                0
            }
            WM_CONTEXTMENU => {
                // lp is already in SCREEN coordinates (see hex view).
                let sx = lp as i16 as i32;
                let sy = (lp >> 16) as i16 as i32;
                let p = if sx == -1 && sy == -1 {
                    let mut r = std::mem::zeroed::<RECT>();
                    GetClientRect(hwnd, &mut r);
                    let mut cp = POINT { x: r.left + 10, y: r.top + 10 };
                    ClientToScreen(hwnd, &mut cp);
                    cp
                } else {
                    POINT { x: sx, y: sy }
                };
                let menu = CreatePopupMenu();
                AppendMenuW(menu, MF_STRING, crate::IDM_OPTIONS as usize, wide("Options...").as_ptr());
                let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_LEFTALIGN, p.x, p.y, 0, app.main_hwnd, std::ptr::null());
                let _ = DestroyMenu(menu);
                if cmd != 0 {
                    app.handle_command_id(app.main_hwnd, cmd as i32);
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn w_of(hwnd: HWND) -> i32 {
    unsafe {
        let mut rc = std::mem::zeroed::<RECT>();
        GetClientRect(hwnd, &mut rc);
        rc.right - rc.left
    }
}

fn paint_inspector(app: &App, hdc: HDC, w: i32, h: i32) {
    unsafe {
        SetBkMode(hdc, TRANSPARENT as i32);
        if !app.ui_font.is_null() {
            SelectObject(hdc, app.ui_font as HGDIOBJ);
        }
        // background
        let brush = CreateSolidBrush(0x00F0F0F0);
        let mut rc = RECT { left: 0, top: 0, right: w, bottom: h };
        FillRect(hdc, &mut rc, brush);
        DeleteObject(brush as HGDIOBJ);
        let s = |v: i32| crate::dialogs::scale(v, app.dpi);
        // header "Special editors" + close X
        SetTextColor(hdc, 0);
        let t: Vec<u16> = "Special editors".encode_utf16().collect();
        TextOutW(hdc, s(6), s(4), t.as_ptr(), t.len() as i32);
        let xw = s(18);
        let xt: Vec<u16> = "×".encode_utf16().collect();
        TextOutW(hdc, w - xw - s(3), s(2), xt.as_ptr(), xt.len() as i32);
        // header separator
        let line_brush = CreateSolidBrush(crate::hexview::rgb(190, 190, 190));
        let mut lr = RECT { left: 0, top: s(24) - 1, right: w, bottom: s(24) };
        FillRect(hdc, &mut lr, line_brush);
        DeleteObject(line_brush as HGDIOBJ);
        // Data inspector tab label
        let dt: Vec<u16> = "Data inspector".encode_utf16().collect();
        TextOutW(hdc, s(8), s(28), dt.as_ptr(), dt.len() as i32);
        // rows
        let list = insp_list_rect(app, w, h);
        let rows = app.inspector_rows();
        let label_w = list.w * 38 / 100;
        let goto_w = list.w * 18 / 100;
        let value_x = list.x + list.w * 56 / 100;
        // list bg white
        let wb = CreateSolidBrush(0x00FFFFFF);
        let mut brc = RECT { left: list.x + 1, top: list.y, right: list.x + list.w - s(14), bottom: list.y + list.h };
        FillRect(hdc, &mut brc, wb);
        DeleteObject(wb as HGDIOBJ);
        let vis = (list.h / list.row_h.max(1)).max(0) as usize;
        for vi in 0..vis {
            let idx = app.inspector_scroll + vi;
            if idx >= rows.len() {
                break;
            }
            let row = &rows[idx];
            let y = list.y + vi as i32 * list.row_h;
            // striped bg
            if idx % 2 == 1 {
                let b = CreateSolidBrush(crate::hexview::rgb(245, 245, 245));
                let mut r2 = RECT { left: list.x + 1, top: y, right: list.x + list.w - s(14), bottom: y + list.row_h };
                FillRect(hdc, &mut r2, b);
                DeleteObject(b as HGDIOBJ);
            }
            // separator
            let lb = CreateSolidBrush(crate::hexview::rgb(220, 220, 220));
            let mut sr = RECT { left: list.x + 1, top: y + list.row_h - 1, right: list.x + list.w - s(14), bottom: y + list.row_h };
            FillRect(hdc, &mut sr, lb);
            DeleteObject(lb as HGDIOBJ);
            let selected = idx == app.inspector_selected;
            if selected {
                let b = CreateSolidBrush(crate::hexview::rgb(0, 120, 215));
                let mut r3 = RECT { left: list.x + 1, top: y, right: list.x + label_w, bottom: y + list.row_h };
                FillRect(hdc, &mut r3, b);
                DeleteObject(b as HGDIOBJ);
                SetTextColor(hdc, 0x00FFFFFF);
            } else {
                SetTextColor(hdc, 0);
            }
            let lt: Vec<u16> = row.label.encode_utf16().collect();
            TextOutW(hdc, list.x + s(4), y + 2, lt.as_ptr(), lt.len() as i32);
            if selected {
                SetTextColor(hdc, 0);
            }
            if row.byte_len > 1 {
                if let Some(_target) = row.goto_offset {
                SetTextColor(hdc, crate::hexview::rgb(0, 0, 255));
                let gt: Vec<u16> = "go to:".encode_utf16().collect();
                TextOutW(hdc, list.x + label_w, y + 2, gt.as_ptr(), gt.len() as i32);
                // underline
                let ub = CreateSolidBrush(crate::hexview::rgb(0, 0, 255));
                let mut ur = RECT { left: list.x + label_w, top: y + list.row_h - 4, right: list.x + label_w + goto_w - s(8), bottom: y + list.row_h - 3 };
                FillRect(hdc, &mut ur, ub);
                DeleteObject(ub as HGDIOBJ);
                SetTextColor(hdc, 0);
                }
            }
            let _ = goto_w;
            let vt: Vec<u16> = row.display.encode_utf16().chain(std::iter::once(0)).collect();
            // clip value text to pane minus scrollbar
            let save = SaveDC(hdc);
            let mut clip = RECT { left: value_x, top: y, right: list.x + list.w - s(14), bottom: y + list.row_h };
            IntersectClipRect(hdc, clip.left, clip.top, clip.right, clip.bottom);
            TextOutW(hdc, value_x, y + 2, vt.as_ptr(), (vt.len() as i32) - 1);
            RestoreDC(hdc, save);
            let _ = &mut clip;
        }
        let _ = value_x;
    }
}

pub struct InspEditResult {
    pub kind: ValueKind,
    pub text: String,
    pub caret: u64,
    pub byte_len: usize,
}

struct InspEditData {
    kind: ValueKind,
    caret: u64,
    byte_len: usize,
}

fn start_inspector_edit(app: &App, insp: HWND, _idx: usize, row: &hhd_core::inspector::InspectorRow, caret: u64, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        // Replace any live edit (single-click + double-click can both fire).
        let existing = GetDlgItem(insp, 4150);
        if !existing.is_null() {
            DestroyWindow(existing);
        }
        let data = Box::new(InspEditData { kind: row.kind.clone(), caret, byte_len: row.byte_len });
        let ptr = Box::into_raw(data);
        let t = wide(&row.display);
        // Built-in EDIT class (real text editing/selection/rendering),
        // subclassed only to intercept Enter/Esc for commit/cancel.
        let hwnd = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            pcw("EDIT"),
            t.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP,
            x,
            y,
            w,
            h,
            insp,
            4150 as *mut c_void,
            0 as HINSTANCE,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            drop(Box::from_raw(ptr));
            return;
        }
        if !app.ui_font.is_null() {
            SendMessageW(hwnd, WM_SETFONT, app.ui_font as usize, 1);
        }
        SetWindowSubclass(hwnd, insp_edit_subclass_proc as isize, 1, ptr as usize);
        SendMessageW(hwnd, 0x00B1, 0, -1); // EM_SETSEL (select all)
        SetFocus(hwnd);
    }
}

pub unsafe extern "system" fn insp_edit_subclass_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize, _id: usize, data: usize) -> LRESULT {
    unsafe {
        match msg {
            WM_KEYDOWN => {
                let vk = wp as u16;
                if vk == VK_RETURN {
                    let len = GetWindowTextLengthW(hwnd);
                    let mut buf = vec![0u16; (len + 1) as usize];
                    let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
                    let text = if n > 0 { String::from_utf16_lossy(&buf[..n as usize]) } else { String::new() };
                    let parent = GetParent(hwnd);
                    if data != 0 {
                        let taken = Box::from_raw(data as *mut InspEditData);
                        RemoveWindowSubclass(hwnd, insp_edit_subclass_proc as isize, 1);
                        let res = Box::new(InspEditResult { kind: taken.kind, text, caret: taken.caret, byte_len: taken.byte_len });
                        PostMessageW(parent, WM_APP + 20, Box::into_raw(res) as usize, 0);
                    }
                    DestroyWindow(hwnd);
                    return 0;
                }
                if vk == VK_ESCAPE {
                    if data != 0 {
                        drop(Box::from_raw(data as *mut InspEditData));
                        RemoveWindowSubclass(hwnd, insp_edit_subclass_proc as isize, 1);
                    }
                    DestroyWindow(hwnd);
                    return 0;
                }
                DefSubclassProc(hwnd, msg, wp, lp)
            }
            WM_NCDESTROY => {
                if data != 0 {
                    drop(Box::from_raw(data as *mut InspEditData));
                    RemoveWindowSubclass(hwnd, insp_edit_subclass_proc as isize, 1);
                }
                DefSubclassProc(hwnd, msg, wp, lp)
            }
            _ => DefSubclassProc(hwnd, msg, wp, lp),
        }
    }
}

// -- splitter --------------------------------------------------------------------

pub unsafe extern "system" fn splitter_wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> LRESULT {
    unsafe {
        let app_ptr = app_of(hwnd);
        if app_ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let app = &mut *app_ptr;
        match msg {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps = std::mem::zeroed::<PAINTSTRUCT>();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = std::mem::zeroed::<RECT>();
                GetClientRect(hwnd, &mut rc);
                let brush = CreateSolidBrush(0x00F0F0F0);
                FillRect(hdc, &mut rc, brush);
                DeleteObject(brush as HGDIOBJ);
                let lb = CreateSolidBrush(crate::hexview::rgb(180, 180, 180));
                let mid = (rc.right - rc.left) / 2;
                let mut gr = RECT { left: mid, top: 0, right: mid + 1, bottom: rc.bottom - rc.top };
                FillRect(hdc, &mut gr, lb);
                DeleteObject(lb as HGDIOBJ);
                EndPaint(hwnd, &mut ps);
                0
            }
            WM_LBUTTONDOWN => {
                SetCapture(hwnd);
                app.split_drag_x = (lp & 0xFFFF) as i16 as i32;
                app.split_drag_w = app.inspector_w;
                0
            }
            WM_MOUSEMOVE => {
                if GetCapture() == hwnd && (wp & MK_LBUTTON) != 0 {
                    let x = (lp & 0xFFFF) as i16 as i32;
                    let dx = x - app.split_drag_x;
                    let scale_div = ((app.dpi.max(96)) as i32) / 96;
                    let dx_logical = if scale_div > 0 { dx / scale_div } else { dx };
                    let new_w = (app.split_drag_w - dx_logical).clamp(110, 1600);
                    app.inspector_w = new_w;
                    let main = app.main_hwnd;
                    app.layout_all(main);
                }
                0
            }
            WM_LBUTTONUP => {
                if GetCapture() == hwnd {
                    ReleaseCapture();
                }
                0
            }
            WM_SETCURSOR => {
                let cur = LoadCursorW(0 as HINSTANCE, wide("").as_ptr());
                let _ = cur;
                // IDC_SIZEWE = 32644
                let cur = LoadCursorW(0 as HINSTANCE, 32644 as *const u16);
                SetCursor(cur);
                1
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

// -- status bar subclass -------------------------------------------------------------

pub unsafe extern "system" fn status_subclass_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize, _id: usize, _data: usize) -> LRESULT {
    unsafe {
        if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONDBLCLK {
            let app_ptr = app_of(hwnd);
            if !app_ptr.is_null() {
                let app = &mut *app_ptr;
                let x = (lp & 0xFFFF) as i16 as i32;
                // SB_GETRECT = 0x1006
                for part in 0..5u32 {
                    let mut rc = std::mem::zeroed::<RECT>();
                    SendMessageW(hwnd, windows_sys::Win32::UI::Controls::SB_GETRECT, part as usize, &mut rc as *mut _ as isize);
                    if x >= rc.left && x < rc.right {
                        let main = app.main_hwnd;
                        match part {
                            0 => app.do_goto(main),
                            1 | 2 => {
                                if app.active_tab().and_then(|t| t.selection_range()).is_some() {
                                    app.do_select_block(main);
                                }
                            }
                            4 => {
                                // HxD: single click does nothing; double-click
                                // toggles overwrite/insert (like the Ins key).
                                // The status class may deliver the second
                                // press as WM_LBUTTONDBLCLK instead of a
                                // second WM_LBUTTONDOWN; accept either path
                                // (exactly one toggle per double-click).
                                let dbl = if msg == WM_LBUTTONDBLCLK {
                                    app.mode_seg_last_click = None;
                                    true
                                } else {
                                    let now = std::time::Instant::now();
                                    let d = app
                                        .mode_seg_last_click
                                        .map_or(false, |t| now.duration_since(t) < std::time::Duration::from_millis(500));
                                    app.mode_seg_last_click = if d { None } else { Some(now) };
                                    d
                                };
                                if dbl {
                                    if let Some(tab) = app.active_tab_mut() {
                                        tab.insert_mode = !tab.insert_mode;
                                    }
                                    app.update_status();
                                    app.invalidate_hex();
                                }
                            }
                            _ => {}
                        }
                        return 0;
                    }
                }
            }
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

pub fn subclass_status(hwnd: HWND) {
    unsafe {
        SetWindowSubclass(hwnd, status_subclass_proc as *const () as isize, 1, 0);
    }
}
