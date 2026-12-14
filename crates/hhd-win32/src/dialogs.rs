//! Minimal modal-dialog toolkit on raw Win32: a dialog is an
//! overlapped window owning ordinary child controls (EDIT/BUTTON/
//! COMBOBOX/LISTBOX/SysTabControl32) with a nested message loop and
//! `IsDialogMessageW` navigation. No resource templates are needed
//! (the crate ships no .rc), which keeps fonts/DPI handling explicit:
//! every dialog uses a Tahoma font scaled by the parent window DPI,
//! like HxD's dialogs.

#![allow(non_snake_case)]

use std::collections::hash_map::DefaultHasher;
use std::ffi::c_void;
use std::hash::{Hash, Hasher};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::PCWSTR;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

extern "system" {
    fn GetDpiForWindow(hwnd: HWND) -> u32;
    fn SetWindowSubclass(hwnd: HWND, proc: isize, id: usize, data: usize) -> i32;
    fn DefSubclassProc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> LRESULT;
}

/// Scale a logical (96-dpi) dialog unit to physical pixels.
pub fn scale(v: i32, dpi: u32) -> i32 {
    ((v as i64 * dpi as i64 + 48) / 96) as i32
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Leaked PCWSTR for class names / literals (rare per control).
pub fn pcw(s: &str) -> PCWSTR {
    let boxed: Box<[u16]> = wide(s).into_boxed_slice();
    Box::leak(boxed).as_ptr()
}

pub fn text_of(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

pub fn set_text(hwnd: HWND, s: &str) {
    unsafe {
        let w = wide(s);
        SetWindowTextW(hwnd, w.as_ptr());
    }
}

pub fn combo_item_text(hwnd: HWND, idx: i32) -> String {
    // CB_GETLBTEXTLEN = 0x149, CB_GETLBTEXT = 0x148
    unsafe {
        let len = SendMessageW(hwnd, 0x149, idx as usize, 0);
        if len < 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let n = SendMessageW(hwnd, 0x148, idx as usize, buf.as_mut_ptr() as isize);
        if n < 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

pub fn combo_sel(hwnd: HWND) -> i32 {
    unsafe { SendMessageW(hwnd, CB_GETCURSEL, 0, 0) as i32 }
}

pub fn set_combo_sel(hwnd: HWND, idx: i32) {
    unsafe {
        SendMessageW(hwnd, CB_SETCURSEL, idx as usize, 0);
    }
}

pub fn is_checked(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    // BM_GETCHECK = 0x00F0, BST_CHECKED = 1
    unsafe { SendMessageW(hwnd, 0x00F0, 0, 0) == 1 }
}

pub fn set_checked(hwnd: HWND, on: bool) {
    if hwnd.is_null() {
        return;
    }
    // BM_SETCHECK = 0x00F1
    unsafe {
        SendMessageW(hwnd, 0x00F1, if on { 1 } else { 0 }, 0);
    }
}

pub fn radio_checked(hwnd: HWND) -> bool {
    is_checked(hwnd)
}

// -- dialog framework -------------------------------------------------------

pub trait DialogHandler {
    /// Return Some(result-id) to close with that result.
    fn command(&mut self, _b: &Builder, _id: i32, _code: u32) -> Option<i32> {
        None
    }
    /// Owner-draw support (WM_DRAWITEM). Return true if handled.
    fn draw_item(&mut self, _b: &Builder, _dis: &DRAWITEMSTRUCT) -> bool {
        false
    }
    fn notify(&mut self, _b: &Builder, _hdr: &NMHDR) {}
    fn on_init(&mut self, _b: &Builder) {}
}

pub struct Builder {
    pub hwnd: HWND,
    pub dpi: u32,
    font: HFONT,
    // Per-dialog control metrics (100 = unchanged). Keeps a few
    // oversized dialogs close to HxD's proportions.
    dx: i32,
    dy: i32,
}

/// WM_CHAR filter for numeric EDITs: silently drops keystrokes
/// that are invalid in the dialog's currently selected base
/// (HxD filters its number fields the same way; paste is
/// unaffected and still validated on OK). `data` packs the
/// hex/dec/oct radio ids (one byte each).
/// WM_MOUSEWHEEL for LISTBOXes: scroll 10 rows per notch (the stock
/// control follows the system lines-per-notch, painfully slow over
/// the ~200-entry process list) via LB_SETTOPINDEX.
unsafe extern "system" fn listbox_wheel_subclass_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize, _id: usize, _data: usize) -> LRESULT {
    const WM_MOUSEWHEEL: u32 = 0x020A;
    const LB_GETCOUNT: u32 = 0x018B;
    const LB_GETTOPINDEX: u32 = 0x018E;
    const LB_SETTOPINDEX: u32 = 0x0197;
    const LB_GETITEMHEIGHT: u32 = 0x01A1;
    unsafe {
        if msg == WM_MOUSEWHEEL {
            let delta = ((wp >> 16) as i16) as i32;
            let lines = (delta / 120) * 10;
            if lines != 0 {
                let count = (SendMessageW(hwnd, LB_GETCOUNT, 0, 0) as i32).max(0);
                let top = (SendMessageW(hwnd, LB_GETTOPINDEX, 0, 0) as i32).max(0);
                let item_h = (SendMessageW(hwnd, LB_GETITEMHEIGHT, 0, 0) as i32).max(1);
                let mut rc = std::mem::zeroed::<RECT>();
                GetClientRect(hwnd, &mut rc);
                let vis = ((rc.bottom - rc.top).max(item_h) / item_h).max(1);
                let max_top = (count - vis).max(0);
                let new_top = (top - lines).clamp(0, max_top);
                SendMessageW(hwnd, LB_SETTOPINDEX, new_top as usize, 0);
                return 0;
            }
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

unsafe extern "system" fn numeric_edit_subclass_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize, _id: usize, data: usize) -> LRESULT {
    unsafe {
        if msg == WM_CHAR {
            let c = wp as u32;
            if c >= 32 {
                let parent = GetParent(hwnd);
                let dec_id = ((data >> 8) & 0xFF) as i32;
                let oct_id = ((data >> 16) & 0xFF) as i32;
                let base = if IsDlgButtonChecked(parent, dec_id) == BST_CHECKED {
                    1
                } else if IsDlgButtonChecked(parent, oct_id) == BST_CHECKED {
                    2
                } else {
                    0
                };
                let ch = char::from_u32(c).unwrap_or('\0');
                let ok = match base {
                    1 => ch.is_ascii_digit() || ch == '+' || ch == '-',
                    2 => ('0'..='7').contains(&ch) || ch == '+' || ch == '-',
                    _ => ch.is_ascii_hexdigit() || ch == '+' || ch == '-' || ch == 'x' || ch == 'X' || ch == 'h' || ch == 'H',
                };
                if !ok {
                    return 0;
                }
            }
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

impl Builder {
    pub fn s(&self, v: i32) -> i32 {
        scale(v, self.dpi)
    }
    pub fn get(&self, id: i32) -> HWND {
        unsafe { GetDlgItem(self.hwnd, id) }
    }
    pub fn show(&self, id: i32, visible: bool) {
        let h = self.get(id);
        if !h.is_null() {
            unsafe { ShowWindow(h, if visible { SW_SHOW } else { SW_HIDE }) };
        }
    }
    pub fn enable(&self, id: i32, on: bool) {
        let h = self.get(id);
        if !h.is_null() {
            unsafe { EnableWindow(h, on as i32) };
        }
    }
    fn apply_font(&self, h: HWND) {
        if !self.font.is_null() {
            unsafe { SendMessageW(h, WM_SETFONT, self.font as usize, 1) };
        }
    }
    fn create(&self, class: &str, text: &str, style: WINDOW_STYLE, x: i32, y: i32, w: i32, h: i32, id: i32) -> HWND {
        unsafe {
            let t = wide(text);
            let ex = if class == "EDIT" || class == "LISTBOX" || class == "HHDFmtPreview" { WS_EX_CLIENTEDGE } else { 0 };
            let hwnd = CreateWindowExW(
                ex,
                pcw(class),
                t.as_ptr(),
                style | WS_CHILD | WS_VISIBLE,
                self.s(x * self.dx / 100),
                self.s(y * self.dy / 100),
                self.s(w * self.dx / 100),
                self.s(h * self.dy / 100),
                self.hwnd,
                id as *mut c_void,
                0 as HINSTANCE,
                std::ptr::null(),
            );
            if !hwnd.is_null() {
                self.apply_font(hwnd);
                // Newer siblings must paint above earlier ones (e.g.
                // controls inside a groupbox created before them).
                SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            hwnd
        }
    }
    pub fn button(&self, id: i32, text: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
        self.create("BUTTON", text, BS_PUSHBUTTON as u32 | WS_TABSTOP, x, y, w, h, id)
    }
    pub fn def_button(&self, id: i32, text: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
        self.create("BUTTON", text, BS_DEFPUSHBUTTON as u32 | WS_TABSTOP, x, y, w, h, id)
    }
    pub fn label(&self, text: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
        self.create("STATIC", text, 0, x, y, w, h, -1)
    }
    pub fn edit(&self, id: i32, text: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
        self.create("EDIT", text, WS_TABSTOP | (ES_AUTOHSCROLL as u32), x, y, w, h, id)
    }
    /// EDIT restricted to numeric keystrokes for the dialog's base
    /// radios (hex/dec/oct ids) — see `numeric_edit_subclass_proc`.
    pub fn edit_numeric(&self, id: i32, text: &str, x: i32, y: i32, w: i32, h: i32, hex_id: i32, dec_id: i32, oct_id: i32) -> HWND {
        let hwnd = self.edit(id, text, x, y, w, h);
        if !hwnd.is_null() {
            unsafe {
                SetWindowSubclass(hwnd, numeric_edit_subclass_proc as *const () as isize, 1, (hex_id.max(0) | (dec_id.max(0) << 8) | (oct_id.max(0) << 16)) as usize);
            }
        }
        hwnd
    }
    pub fn checkbox(&self, id: i32, text: &str, x: i32, y: i32, w: i32, h: i32, checked: bool) -> HWND {
        let hwnd = self.create("BUTTON", text, BS_AUTOCHECKBOX as u32 | WS_TABSTOP, x, y, w, h, id);
        set_checked(hwnd, checked);
        hwnd
    }
    /// First radio of a group must pass group=true (WS_GROUP).
    pub fn radio(&self, id: i32, text: &str, x: i32, y: i32, w: i32, h: i32, group: bool, checked: bool) -> HWND {
        let mut style = BS_AUTORADIOBUTTON as u32 | WS_TABSTOP;
        if group {
            style |= WS_GROUP;
        }
        let hwnd = self.create("BUTTON", text, style, x, y, w, h, id);
        if checked {
            set_checked(hwnd, true);
        }
        hwnd
    }
    pub fn groupbox(&self, text: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
        self.create("BUTTON", text, BS_GROUPBOX as u32, x, y, w, h, -1)
    }
    /// Label with a real id (for show/hide paging in Options).
    pub fn label_id(&self, id: i32, text: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
        self.create("STATIC", text, 0, x, y, w, h, id)
    }
    /// Groupbox with a real id (for show/hide paging in Options).
    pub fn groupbox_id(&self, id: i32, text: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
        self.create("BUTTON", text, BS_GROUPBOX as u32, x, y, w, h, id)
    }
    pub fn combo(&self, id: i32, items: &[&str], sel: i32, x: i32, y: i32, w: i32, h: i32) -> HWND {
        let hwnd = self.create("COMBOBOX", "", CBS_DROPDOWNLIST as u32 | WS_TABSTOP | WS_VSCROLL, x, y, w, h, id);
        unsafe {
            for it in items {
                let wbuf = wide(it);
                SendMessageW(hwnd, CB_ADDSTRING, 0, wbuf.as_ptr() as isize);
            }
            if sel >= 0 {
                SendMessageW(hwnd, CB_SETCURSEL, sel as usize, 0);
            }
        }
        hwnd
    }
    pub fn combo_edit(&self, id: i32, text: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
        let hwnd = self.create("COMBOBOX", "", CBS_DROPDOWN as u32 | WS_TABSTOP | WS_VSCROLL, x, y, w, h, id);
        // Creation-time text is not reliably applied to the edit part.
        set_text(hwnd, text);
        hwnd
    }
    pub fn listbox(&self, id: i32, x: i32, y: i32, w: i32, h: i32) -> HWND {
        let hwnd = self.create("LISTBOX", "", WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY as u32 | LBS_HASSTRINGS as u32, x, y, w, h, id);
        if !hwnd.is_null() {
            unsafe {
                SetWindowSubclass(hwnd, listbox_wheel_subclass_proc as *const () as isize, 1, 0);
            }
        }
        hwnd
    }
    /// Multi-select variant (click toggles items; used by the
    /// RAM section-selective mapping dialog).
    pub fn listbox_multi(&self, id: i32, x: i32, y: i32, w: i32, h: i32) -> HWND {
        // 0x0008 = LBS_MULTIPLESEL
        let hwnd = self.create("LISTBOX", "", WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY as u32 | LBS_HASSTRINGS as u32 | 0x0008, x, y, w, h, id);
        if !hwnd.is_null() {
            unsafe {
                SetWindowSubclass(hwnd, listbox_wheel_subclass_proc as *const () as isize, 1, 0);
            }
        }
        hwnd
    }
    pub fn tab_control(&self, id: i32, labels: &[&str], x: i32, y: i32, w: i32, h: i32) -> HWND {
        let hwnd = self.create("SysTabControl32", "", WS_TABSTOP, x, y, w, h, id);
        unsafe {
            for (i, lab) in labels.iter().enumerate() {
                let buf = wide(lab);
                let mut tc = TCITEMW {
                    mask: TCIF_TEXT,
                    dwState: 0,
                    dwStateMask: 0,
                    pszText: buf.as_ptr() as *mut u16,
                    cchTextMax: 0,
                    iImage: -1,
                    lParam: 0,
                };
                SendMessageW(hwnd, TCM_INSERTITEMW, i, &mut tc as *mut _ as isize);
            }
            SendMessageW(hwnd, TCM_SETCURSEL, 0, 0);
            // Shrink to the tab row: the created height leaves a
            // white strip below the tabs (tab client area).
            // TCM_GETITEMRECT = 0x130A.
            let mut ir = std::mem::zeroed::<RECT>();
            if SendMessageW(hwnd, 0x130A, 0, &mut ir as *mut _ as isize) != 0 && ir.bottom > 0 {
                let mut wr = std::mem::zeroed::<RECT>();
                GetWindowRect(hwnd, &mut wr);
                let h = ir.bottom + scale(2, self.dpi);
                SetWindowPos(hwnd, 0 as HWND, 0, 0, wr.right - wr.left, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        hwnd
    }
    /// Owner-drawn (fixed height) combo for colour pickers: the
    /// handler draws swatch + text in WM_DRAWITEM.
    pub fn owner_combo(&self, id: i32, items: &[&str], sel: i32, x: i32, y: i32, w: i32, h: i32) -> HWND {
        let hwnd = self.create(
            "COMBOBOX",
            "",
            0x0010 | 0x0003 | WS_TABSTOP | WS_VSCROLL, // CBS_OWNERDRAWFIXED | CBS_DROPDOWNLIST
            x,
            y,
            w,
            h,
            id,
        );
        unsafe {
            for it in items {
                let wbuf = wide(it);
                SendMessageW(hwnd, CB_ADDSTRING, 0, wbuf.as_ptr() as isize);
            }
            if sel >= 0 {
                SendMessageW(hwnd, CB_SETCURSEL, sel as usize, 0);
            }
            // Taller fixed items: the default item height clips font
            // descenders (g/y/p) at high DPI. CB_SETITEMHEIGHT = 0x153;
            // wParam 0 = list items, -1 (usize::MAX) = edit field.
            let item_h = scale(20, self.dpi);
            SendMessageW(hwnd, 0x153, 0, item_h as isize);
            SendMessageW(hwnd, 0x153, usize::MAX, item_h as isize);
        }
        hwnd
    }
    pub fn listview(&self, id: i32, x: i32, y: i32, w: i32, h: i32) -> HWND {
        self.create("SysListView32", "", WS_TABSTOP | LVS_REPORT | LVS_SINGLESEL as u32, x, y, w, h, id)
    }
}

struct DlgState<S: DialogHandler> {
    handler: S,
    builder: Builder,
    result: i32,
    closed: bool,
}

unsafe extern "system" fn dialog_wndproc<S: DialogHandler>(
    hwnd: HWND,
    msg: u32,
    wp: usize,
    lp: isize,
) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DlgState<S>;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let st = &mut *ptr;
        match msg {
            WM_COMMAND => {
                let id = (wp & 0xFFFF) as i32;
                let code = ((wp >> 16) & 0xFFFF) as u32;
                if id == IDCANCEL {
                    if let Some(r) = st.handler.command(&st.builder, IDCANCEL, code) {
                        st.result = r;
                    } else {
                        st.result = IDCANCEL;
                    }
                    DestroyWindow(hwnd);
                    return 0;
                }
                if let Some(r) = st.handler.command(&st.builder, id, code) {
                    st.result = r;
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_NOTIFY => {
                let hdr = &*(lp as *const NMHDR);
                st.handler.notify(&st.builder, hdr);
                0
            }
            WM_DRAWITEM => {
                let dis = &*(lp as *const DRAWITEMSTRUCT);
                if st.handler.draw_item(&st.builder, dis) {
                    1
                } else {
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
            }
            WM_CLOSE => {
                if let Some(r) = st.handler.command(&st.builder, IDCANCEL, 0) {
                    st.result = r;
                } else {
                    st.result = IDCANCEL;
                }
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                st.closed = true;
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn dialog_class<S: DialogHandler + 'static>() -> PCWSTR {
    let mut hasher = DefaultHasher::new();
    std::any::TypeId::of::<S>().hash(&mut hasher);
    let name = format!("HHDDialog{:x}", hasher.finish());
    let cls = pcw(&name);
    unsafe {
        let wc = WNDCLASSW {
            style: 0, // CS_* are plain u32s in this binding
            lpfnWndProc: Some(dialog_wndproc::<S>),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hIcon: 0 as HICON,
            hCursor: 0 as HCURSOR,
            hbrBackground: ((COLOR_BTNFACE as usize) + 1) as *mut c_void,
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls,
        };
        // CS_HREDRAW(0x0002) | CS_VREDRAW(0x0001)
        let mut wc = wc;
        wc.style = 0x0003;
        RegisterClassW(&wc);
    }
    cls
}

/// Create a monospace hex-view font with the given attributes.
/// `height_px` is the positive pixel height (font is created with
/// negative height = cell height).
pub fn create_hex_font(family: &str, height_px: i32, bold: bool, italic: bool, underline: bool) -> HFONT {
    unsafe {
        let face = wide(if family.is_empty() { "Consolas" } else { family });
        CreateFontW(
            -height_px.max(6),
            0,
            0,
            0,
            if bold { FW_BOLD as i32 } else { FW_NORMAL as i32 },
            italic as u32,
            underline as u32,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            FIXED_PITCH as u32,
            face.as_ptr(),
        )
    }
}

fn make_font(dpi: u32, bold: bool) -> HFONT {
    unsafe {
        // HxD's dialogs use Tahoma 8pt; 9pt made every dialog
        // noticeably larger than the reference.
        let h = ((8 * dpi as i32) / 72).max(8);
        let face = wide("Tahoma");
        CreateFontW(
            -h,
            0,
            0,
            0,
            if bold { FW_BOLD as i32 } else { FW_NORMAL as i32 },
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            face.as_ptr(),
        )
    }
}

/// Run a modal dialog. `build` adds controls; handler commands may
/// close it with a result id. Returns (state, result-id).
pub fn run<S, F>(parent: HWND, title: &str, w: i32, h: i32, handler: S, build: F) -> (S, i32)
where
    S: DialogHandler + 'static,
    F: FnOnce(&Builder, &mut S),
{
    run_metrics(parent, title, w, h, 100, 100, handler, build)
}

/// Like `run`, but scales this dialog's client size and every control
/// by dx/dy percent (HxD-sized metrics for the few dialogs that were
/// visibly oversized).
pub fn run_metrics<S, F>(parent: HWND, title: &str, w: i32, h: i32, dx: i32, dy: i32, handler: S, build: F) -> (S, i32)
where
    S: DialogHandler + 'static,
    F: FnOnce(&Builder, &mut S),
{
    unsafe {
        let cls = dialog_class::<S>();
        let dpi = if parent.is_null() { 96 } else { GetDpiForWindow(parent) }.max(96);
        let font = make_font(dpi, false);
        let pw = scale(w * dx / 100, dpi);
        let ph = scale(h * dy / 100, dpi);
        // Clamp to the whole virtual screen (not the primary), so a
        // dialog centred on a parent on a secondary monitor stays there.
        let (vx, vy) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let (vw, vh) = (GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1), GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1));
        let clamp_vs = |v: i32, size: i32, lo: i32, span: i32| {
            let hi = lo + span - size;
            if lo <= hi { v.clamp(lo, hi) } else { lo }
        };
        let (mut x, mut y) = (vx + (vw - pw) / 2, vy + (vh - ph) / 2);
        if !parent.is_null() {
            let mut pr = std::mem::zeroed::<RECT>();
            GetWindowRect(parent, &mut pr);
            x = pr.left + ((pr.right - pr.left) - pw) / 2;
            y = pr.top + ((pr.bottom - pr.top) - ph) / 2;
        }
        x = clamp_vs(x, pw, vx, vw);
        y = clamp_vs(y, ph, vy, vh);
        // pw/ph are desired CLIENT sizes; grow to the outer window
        // size so the caption does not clip bottom controls.
        let (win_w, win_h) = {
            let mut wr = RECT { left: 0, top: 0, right: pw, bottom: ph };
            AdjustWindowRectEx(&mut wr, WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU, 0, 0);
            (wr.right - wr.left, wr.bottom - wr.top)
        };
        x = clamp_vs(x, win_w, vx, vw);
        y = clamp_vs(y, win_h, vy, vh);
        let t = wide(title);
        let hwnd = CreateWindowExW(
            0,
            cls,
            t.as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            x,
            y,
            win_w,
            win_h,
            parent,
            0 as *mut c_void,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return (handler, IDCANCEL);
        }
        let st: Box<DlgState<S>> = Box::new(DlgState::<S> {
            handler,
            builder: Builder { hwnd, dpi, font, dx, dy },
            result: IDCANCEL,
            closed: false,
        });
        let st_ptr: *mut DlgState<S> = Box::into_raw(st);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
        {
            let st_ref = &mut *st_ptr;
            build(&st_ref.builder, &mut st_ref.handler);
            st_ref.handler.on_init(&st_ref.builder);
        }
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        if !parent.is_null() {
            EnableWindow(parent, 0);
        }
        let mut msg = std::mem::zeroed::<MSG>();
        loop {
            let r = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if r == 0 || r == -1 {
                break;
            }
            if (*st_ptr).closed {
                break;
            }
            if msg.message == WM_KEYDOWN && msg.wParam == VK_ESCAPE as usize {
                let st_ref = &mut *st_ptr;
                if let Some(res) = st_ref.handler.command(&st_ref.builder, IDCANCEL, 0) {
                    st_ref.result = res;
                } else {
                    st_ref.result = IDCANCEL;
                }
                DestroyWindow(hwnd);
                continue;
            }
            let handled = IsDialogMessageW(hwnd, &mut msg);
            if handled == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if (*st_ptr).closed {
                break;
            }
        }
        if !parent.is_null() {
            EnableWindow(parent, 1);
            if IsWindow(parent) != 0 {
                SetFocus(parent);
            }
        }
        let boxed: Box<DlgState<S>> = Box::from_raw(st_ptr);
        let result = boxed.result;
        if !boxed.builder.font.is_null() {
            DeleteObject(boxed.builder.font as HGDIOBJ);
        }
        let handler = std::ptr::read(&boxed.handler as *const S);
        // Forget the box shell so the moved-out handler husk is
        // never dropped a second time (Builder fields are POD).
        std::mem::forget(boxed);
        (handler, result)
    }
}

// -- confirm / info -----------------------------------------------------------

pub struct ConfirmState {
    pub dont_ask: bool,
}

impl DialogHandler for ConfirmState {
    fn command(&mut self, b: &Builder, id: i32, _code: u32) -> Option<i32> {
        self.dont_ask = is_checked(b.get(50));
        match id {
            IDOK => Some(IDOK),
            IDCANCEL => Some(IDCANCEL),
            // e.g. the "Do not ask again" checkbox (id 50): read state
            // above but keep the dialog open.
            _ => None,
        }
    }
}

/// (proceed, dont_ask)
pub fn confirm_box(parent: HWND, title: &str, text: &str, ok_text: &str, with_dont_ask: bool) -> (bool, bool) {
    let st = ConfirmState { dont_ask: false };
    let text_owned = text.to_string();
    let ok_owned = ok_text.to_string();
    let (st, res) = run(parent, title, 400, if with_dont_ask { 150 } else { 125 }, st, move |b: &Builder, _s: &mut ConfirmState| {
        b.label(&text_owned, 52, 14, 336, 52);
        if with_dont_ask {
            b.checkbox(50, "Do not ask this question again", 52, 70, 300, 20, false);
        }
        b.button(IDCANCEL, "Cancel", 232, 102, 76, 26);
        b.def_button(IDOK, &ok_owned, 316, 102, 76, 26);
    });
    (res == IDOK, st.dont_ask)
}

pub fn info_box(parent: HWND, title: &str, text: &str) {
    let st = ConfirmState { dont_ask: false };
    let text_owned = text.to_string();
    let _ = run(parent, title, 380, 130, st, move |b: &Builder, _s: &mut ConfirmState| {
        b.label(&text_owned, 16, 14, 348, 64);
        b.def_button(IDOK, "OK", 288, 92, 76, 26);
    });
}

// -- message box (parent-centred replacement for MessageBoxW) -----------------

const IDYES_: i32 = 6;
const IDNO_: i32 = 7;

struct MsgBoxState;

impl DialogHandler for MsgBoxState {
    fn command(&mut self, _b: &Builder, id: i32, _code: u32) -> Option<i32> {
        match id {
            IDYES_ | IDNO_ | IDOK | IDCANCEL => Some(id),
            _ => None,
        }
    }
}

/// Paints the MessageBox "?" glyph (blue circle, white ?) — the
/// stock IDI_QUESTION via STM_SETICON did not render reliably here.
unsafe extern "system" fn qicon_wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = std::mem::zeroed::<PAINTSTRUCT>();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = std::mem::zeroed::<RECT>();
                GetClientRect(hwnd, &mut rc);
                let bg = GetSysColorBrush(COLOR_BTNFACE);
                let mut brc = rc;
                FillRect(hdc, &mut brc, bg);
                let pen = CreatePen(PS_SOLID, 1, crate::hexview::rgb(0, 84, 153));
                let open = SelectObject(hdc, pen as HGDIOBJ);
                let brush = CreateSolidBrush(crate::hexview::rgb(0, 120, 215));
                let ob = SelectObject(hdc, brush as HGDIOBJ);
                Ellipse(hdc, rc.left + 1, rc.top + 1, rc.right - 1, rc.bottom - 1);
                SelectObject(hdc, ob);
                DeleteObject(brush as HGDIOBJ);
                SelectObject(hdc, open);
                DeleteObject(pen as HGDIOBJ);
                let fh = ((rc.bottom - rc.top) * 62 / 100).max(8);
                let face = wide("Tahoma");
                let font = CreateFontW(
                    -fh, 0, 0, 0, FW_BOLD as i32, 0, 0, 0,
                    DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32,
                    CLEARTYPE_QUALITY as u32, DEFAULT_PITCH as u32, face.as_ptr(),
                );
                let of = SelectObject(hdc, font as HGDIOBJ);
                SetBkMode(hdc, TRANSPARENT as i32);
                SetTextColor(hdc, 0xFFFFFF);
                let q = wide("?");
                let mut trc = rc;
                DrawTextW(hdc, q.as_ptr(), 1, &mut trc, 0x00000001 | 0x00000004 | 0x00000020);
                // DT_CENTER | DT_VCENTER | DT_SINGLELINE
                SelectObject(hdc, of);
                DeleteObject(font as HGDIOBJ);
                EndPaint(hwnd, &mut ps);
                0
            }
            WM_ERASEBKGND => 1,
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn ensure_qicon_class() {
    unsafe {
        let wc = WNDCLASSW {
            style: 0x0003,
            lpfnWndProc: Some(qicon_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hIcon: 0 as HICON,
            hCursor: 0 as HCURSOR,
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            lpszMenuName: std::ptr::null(),
            lpszClassName: pcw("HHDQIcon"),
        };
        RegisterClassW(&wc);
    }
}

/// Parent-centred MessageBox look-alike (system MessageBoxW centres
/// on the primary screen, which strands it on multi-monitor setups).
/// Returns IDYES_/IDNO_/IDOK/IDCANCEL.
pub fn msg_box_custom(parent: HWND, text: &str, title: &str, yes_no_cancel: bool, question_icon: bool) -> i32 {
    if question_icon {
        ensure_qicon_class();
    }
    let (w, h) = if yes_no_cancel { (400, 140) } else { (400, 125) };
    let text_owned = text.to_string();
    let (_st, res) = run(parent, title, w, h, MsgBoxState, move |b: &Builder, _s: &mut MsgBoxState| {
        if question_icon {
            b.create("HHDQIcon", "", 0, 16, 16, 32, 32, -1);
            b.label(&text_owned, 60, 16, 324, 56);
        } else {
            b.label(&text_owned, 16, 14, 368, 64);
        }
        let by = h - 48;
        if yes_no_cancel {
            b.def_button(IDYES_, "Yes", w - 256, by, 76, 26);
            b.button(IDNO_, "No", w - 172, by, 76, 26);
            b.button(IDCANCEL, "Cancel", w - 88, by, 76, 26);
        } else {
            b.def_button(IDOK, "OK", w - 88, by, 76, 26);
        }
    });
    res
}

/// Two-button Yes/No variant (HxD's RAM direct-write warning).
/// Returns IDYES_/IDNO_.
pub fn msg_box_yesno(parent: HWND, text: &str, title: &str) -> i32 {
    ensure_qicon_class();
    let (w, h) = (400, 125);
    let text_owned = text.to_string();
    let (_st, res) = run(parent, title, w, h, MsgBoxState, move |b: &Builder, _s: &mut MsgBoxState| {
        b.create("HHDQIcon", "", 0, 16, 16, 32, 32, -1);
        b.label(&text_owned, 60, 16, 324, 56);
        let by = h - 48;
        b.def_button(IDYES_, "Yes", w - 172, by, 76, 26);
        b.button(IDNO_, "No", w - 88, by, 76, 26);
    });
    res
}

// Replace prompt --------------------------------------------------------------

/// HxD's per-occurrence replace confirmation ("Confirm" dialog).
pub enum ReplacePrompt {
    Yes,
    No,
    Cancel,
    All,
}

struct ReplacePromptState;

impl DialogHandler for ReplacePromptState {
    fn command(&mut self, _b: &Builder, id: i32, _c: u32) -> Option<i32> {
        match id {
            9101 | 9102 | 9103 | IDCANCEL => Some(id),
            _ => None,
        }
    }
}

pub fn replace_prompt_dialog(parent: HWND, search: &str, repl: &str) -> ReplacePrompt {
    ensure_qicon_class();
    let text = format!("Replace this occurrence of \"{search}\" by \"{repl}\"?");
    let (_st, res) = run(parent, "Confirm", 400, 140, ReplacePromptState, move |b: &Builder, _s: &mut ReplacePromptState| {
        b.create("HHDQIcon", "", 0, 16, 16, 32, 32, -1);
        b.label(&text, 60, 16, 324, 56);
        b.def_button(9101, "Yes", 36, 92, 76, 26);
        b.button(9102, "No", 120, 92, 76, 26);
        b.button(IDCANCEL, "Cancel", 204, 92, 76, 26);
        b.button(9103, "All", 288, 92, 76, 26);
    });
    match res {
        9101 => ReplacePrompt::Yes,
        9102 => ReplacePrompt::No,
        9103 => ReplacePrompt::All,
        _ => ReplacePrompt::Cancel,
    }
}

/// HxD's size-change confirmation for replace operations (no
/// "do not ask again" checkbox, unlike the generic size prompt).
pub fn confirm_replace_size_box(parent: HWND) -> bool {
    ensure_qicon_class();
    let st = ConfirmState { dont_ask: false };
    let (_st, res) = run(parent, "Confirm", 400, 140, st, move |b: &Builder, _s: &mut ConfirmState| {
        b.create("HHDQIcon", "", 0, 16, 16, 32, 32, -1);
        b.label("This replace operation changes the file size. Do you want to proceed?", 60, 16, 324, 56);
        b.button(IDCANCEL, "Cancel", 232, 92, 76, 26);
        b.def_button(IDOK, "OK", 316, 92, 76, 26);
    });
    res == IDOK
}

// Size-change confirmation ---------------------------------------------------

/// Returns (proceed, dont_ask). Text matches HxD's prompt.
pub fn confirm_size_box(parent: HWND) -> (bool, bool) {
    confirm_box(
        parent,
        "Confirm",
        "This operation changes the file-size. Do you want to proceed?",
        "OK",
        true,
    )
}

// Go to --------------------------------------------------------------------

pub struct GotoState {
    pub text: String,
    pub base: usize,     // 0 hex 1 dec 2 oct
    pub relative: usize, // 0 begin 1 current 2 end
    pub caret: u64,
    pub len: u64,
    /// Validated jump target (None = HxD silent end-mode cancel).
    pub target: Option<u64>,
}

impl DialogHandler for GotoState {
    fn command(&mut self, b: &Builder, id: i32, _c: u32) -> Option<i32> {
        if id == IDOK {
            self.text = text_of(b.get(10));
            self.base = if is_checked(b.get(21)) { 1 } else if is_checked(b.get(22)) { 2 } else { 0 };
            self.relative = if is_checked(b.get(31)) { 1 } else if is_checked(b.get(32)) { 2 } else { 0 };
            let base = match self.base { 1 => hhd_core::document::OffsetBase::Decimal, 2 => hhd_core::document::OffsetBase::Octal, _ => hhd_core::document::OffsetBase::Hex };
            let mode = match self.relative { 1 => hhd_core::document::GotoMode::Current, 2 => hhd_core::document::GotoMode::End, _ => hhd_core::document::GotoMode::Begin };
            // Validate in-dialog (HxD keeps the dialog open on error).
            match hhd_core::document::parse_goto(&self.text, self.caret, self.len, base, mode) {
                Ok(hhd_core::document::GotoOutcome::Target(t)) => {
                    self.target = Some(t);
                    Some(IDOK)
                }
                Ok(hhd_core::document::GotoOutcome::SilentCancel) => {
                    self.target = None;
                    Some(IDOK)
                }
                Err(e) => {
                    crate::actions::error_box(b.hwnd, &e);
                    None
                }
            }
        } else {
            None
        }
    }
}

/// (target, base, relative) on OK — target is None for HxD's silent
/// end-mode overflow cancel; None overall = user cancelled.
/// Validation runs inside the dialog (HxD keeps it open on error).
pub fn goto_dialog(parent: HWND, initial: &str, base: usize, relative: usize, caret: u64, len: u64) -> Option<(Option<u64>, usize, usize)> {
    let st = GotoState { text: initial.to_string(), base, relative, caret, len, target: None };
    let init = initial.to_string();
    let (st, res) = run(parent, "Go to", 232, 222, st, move |b: &Builder, _s: &mut GotoState| {
        b.label("Offset:", 12, 12, 200, 18);
        let e = b.edit_numeric(10, &init, 12, 30, 208, 20, 20, 21, 22);
        unsafe {
            SendMessageW(e, EM_SETSEL, 0, -1);
            SetFocus(e);
        }
        b.groupbox("", 12, 60, 208, 36);
        b.radio(20, "hex", 20, 76, 62, 18, true, base == 0);
        b.radio(21, "dec", 86, 76, 62, 18, false, base == 1);
        b.radio(22, "oct", 152, 76, 62, 18, false, base == 2);
        b.groupbox("Offset relative to", 12, 100, 208, 88);
        b.radio(30, "begin", 22, 122, 180, 18, true, relative == 0);
        b.radio(31, "current offset", 22, 146, 180, 18, false, relative == 1);
        b.radio(32, "end (backwards)", 22, 170, 180, 18, false, relative == 2);
        b.def_button(IDOK, "OK", 66, 196, 70, 22);
        b.button(IDCANCEL, "Cancel", 144, 196, 70, 22);
    });
    if res != IDOK {
        return None;
    }
    Some((st.target, st.base, st.relative))
}

// Select block --------------------------------------------------------------

pub struct SelectBlockState {
    pub from: String,
    pub to: String, // end-offset or length value, per use_length
    pub use_length: bool,
    pub base: usize,
    pub len: u64,
    /// Validated (start, end_exclusive); (len, len) = caret-at-EOF marker.
    pub result: Option<(u64, u64)>,
}

impl DialogHandler for SelectBlockState {
    fn command(&mut self, b: &Builder, id: i32, _c: u32) -> Option<i32> {
        if id == IDOK {
            self.from = text_of(b.get(10));
            self.use_length = is_checked(b.get(21));
            self.to = if self.use_length { text_of(b.get(12)) } else { text_of(b.get(11)) };
            self.base = if is_checked(b.get(31)) { 1 } else if is_checked(b.get(32)) { 2 } else { 0 };
            // Validate in-dialog (HxD keeps the dialog open on error).
            match validate_select_block(&self.from, &self.to, self.use_length, self.base, self.len) {
                Ok(v) => {
                    self.result = Some(v);
                    Some(IDOK)
                }
                Err(e) => {
                    crate::actions::error_box(b.hwnd, &e);
                    None
                }
            }
        } else {
            None
        }
    }
}

/// HxD select-block validation (probed live): offsets are inclusive
/// positions 0..=len; past-end values name the offending offset;
/// length mode clamps to EOF; From=To=len yields the (len, len)
/// caret-at-EOF marker.
fn validate_select_block(from_s: &str, to_s: &str, use_length: bool, base_i: usize, len: u64) -> Result<(u64, u64), String> {
    use hhd_core::document::{fmt_offset_base, parse_number_hxd, OffsetBase};
    let base = match base_i { 1 => OffsetBase::Decimal, 2 => OffsetBase::Octal, _ => OffsetBase::Hex };
    let not_contained = |v: u64| format!("The file does not contain the offset {}.", fmt_offset_base(v, base));
    let from = parse_number_hxd(from_s, base)?;
    if from > len {
        return Err(not_contained(from));
    }
    if use_length {
        let n = parse_number_hxd(to_s, base)?;
        if n == 0 {
            return Err("The entered number is smaller than the minimum permissible (1).".into());
        }
        Ok((from, from.saturating_add(n).min(len)))
    } else {
        let to = parse_number_hxd(to_s, base)?;
        if to > len {
            return Err(not_contained(to));
        }
        if to < from {
            return Err("The specified offsets result in an empty selection.".into());
        }
        Ok((from, (to + 1).min(len)))
    }
}

pub fn select_block_dialog(
    parent: HWND,
    from: &str,
    to: &str,
    use_length: bool,
    base: usize,
    len: u64,
) -> Option<(u64, u64)> {
    let st = SelectBlockState {
        from: from.to_string(),
        to: to.to_string(),
        use_length,
        base,
        len,
        result: None,
    };
    let from_o = from.to_string();
    let to_o = to.to_string();
    let (st, res) = run(parent, "Select block", 280, 262, st, move |b: &Builder, _s: &mut SelectBlockState| {
        b.label("Start-offset:", 12, 10, 200, 18);
        let e = b.edit_numeric(10, &from_o, 12, 30, 256, 22, 30, 31, 32);
        unsafe {
            SendMessageW(e, EM_SETSEL, 0, -1);
            SetFocus(e);
        }
        b.radio(20, "End-offset:", 12, 60, 160, 20, true, !use_length);
        b.edit_numeric(11, &to_o, 12, 82, 256, 22, 30, 31, 32);
        b.radio(21, "Length:", 12, 112, 160, 20, false, use_length);
        b.edit_numeric(12, "1", 12, 134, 256, 22, 30, 31, 32);
        b.radio(30, "hex", 12, 172, 70, 20, true, base == 0);
        b.radio(31, "dec", 86, 172, 70, 20, false, base == 1);
        b.radio(32, "oct", 160, 172, 70, 20, false, base == 2);
        b.def_button(IDOK, "OK", 104, 206, 76, 26);
        b.button(IDCANCEL, "Cancel", 188, 206, 76, 26);
        // hint text lives below buttons? keep dialog height as-is
        let _ = b.label("", 12, 238, 256, 4);
    });
    if res != IDOK {
        return None;
    }
    st.result
}

// Find / Replace ----------------------------------------------------------------

pub const ID_SEARCH_ALL: i32 = 3;
pub const ID_REPLACE_ALL: i32 = 4;

#[derive(Debug, Clone)]
pub struct FindParams {
    pub tab: usize, // 0 text 1 hex 2 integer 3 float
    pub text: String,
    pub replace_text: String,
    pub int_text: String,
    pub float_text: String,
    pub case_insensitive: bool,
    pub utf16: bool,
    pub bits: u32, // 0 = any
    pub endian_big: bool,
    pub float_kind: usize, // 0 f32 1 real48 2 f64 3 f80
    pub direction: usize,  // 0 all 1 forward 2 backward
    pub prompt: bool,
}

pub struct FindState {
    pub p: FindParams,
    pub with_replace: bool,
}

const F_TAB: i32 = 60;
const F_SEARCH: i32 = 61;
const F_REPL: i32 = 62;
const F_ENC: i32 = 70;
const F_CASE: i32 = 71;
const F_BITS: i32 = 72;
const F_ENDIAN: i32 = 73;
const F_RAD0: i32 = 74; // float radios 74..77
const F_DIR0: i32 = 80; // direction radios 80..82
const F_PROMPT: i32 = 65;
const F_HINT: i32 = 90;
const F_L_ENC: i32 = 91;
const F_L_BITS: i32 = 92;
const F_L_END: i32 = 93;
const F_L_FLOAT: i32 = 94;

fn find_show_tab(b: &Builder, tab: usize) {
    // text tab
    b.show(F_L_ENC, tab == 0);
    b.show(F_ENC, tab == 0);
    b.show(F_CASE, tab == 0);
    // hex length hint
    b.show(F_HINT, tab == 1);
    // integer tab
    b.show(F_L_BITS, tab == 2);
    b.show(F_BITS, tab == 2);
    // Byte order applies to integer search only (HxD float tab has none;
    // showing it there overlapped the float-type radios).
    b.show(F_L_END, tab == 2);
    b.show(F_ENDIAN, tab == 2);
    // float tab
    b.show(F_L_FLOAT, tab == 3);
    for i in 0..4 {
        b.show(F_RAD0 + i as i32, tab == 3);
    }
}

impl FindState {
    fn read_fields(&mut self, b: &Builder) {
        self.p.tab = unsafe { SendMessageW(b.get(F_TAB), TCM_GETCURSEL, 0, 0) as usize };
        let t = text_of(b.get(F_SEARCH));
        match self.p.tab {
            2 => self.p.int_text = t,
            3 => self.p.float_text = t,
            _ => self.p.text = t,
        }
        if self.with_replace {
            self.p.replace_text = text_of(b.get(F_REPL));
            self.p.prompt = is_checked(b.get(F_PROMPT));
        }
        self.p.case_insensitive = !is_checked(b.get(F_CASE));
        self.p.utf16 = combo_sel(b.get(F_ENC)) == 1;
        let bits_items = [0u32, 8, 16, 24, 32, 64];
        self.p.bits = bits_items.get(combo_sel(b.get(F_BITS)).max(0) as usize).copied().unwrap_or(0);
        self.p.endian_big = combo_sel(b.get(F_ENDIAN)) == 1;
        self.p.float_kind = (0..4).find(|&i| is_checked(b.get(F_RAD0 + i as i32))).unwrap_or(0);
        self.p.direction = (0..3).find(|&i| is_checked(b.get(F_DIR0 + i as i32))).unwrap_or(1);
    }
}

impl DialogHandler for FindState {
    fn command(&mut self, b: &Builder, id: i32, _c: u32) -> Option<i32> {
        match id {
            IDOK | ID_SEARCH_ALL | ID_REPLACE_ALL => {
                self.read_fields(b);
                Some(id)
            }
            IDCANCEL => Some(IDCANCEL),
            _ => None,
        }
    }
    fn notify(&mut self, b: &Builder, hdr: &NMHDR) {
        if hdr.idFrom == F_TAB as usize && hdr.code == TCN_SELCHANGE {
            let tab = unsafe { SendMessageW(b.get(F_TAB), TCM_GETCURSEL, 0, 0) } as usize;
            find_show_tab(b, tab);
        }
    }
    fn on_init(&mut self, b: &Builder) {
        find_show_tab(b, self.p.tab);
    }
}

/// Returns (action-id, params); action is IDOK / ID_SEARCH_ALL /
/// ID_REPLACE_ALL, None on cancel.
pub fn find_dialog(parent: HWND, p: &FindParams, with_replace: bool) -> Option<(i32, FindParams)> {
    let st = FindState { p: p.clone(), with_replace };
    let search_initial = match p.tab {
        2 => p.int_text.clone(),
        3 => p.float_text.clone(),
        _ => p.text.clone(),
    };
    let repl_initial = p.replace_text.clone();
    let case_sensitive = !p.case_insensitive;
    let dir = p.direction;
    let fkind = p.float_kind;
    let bits_sel = [0u32, 8, 16, 24, 32, 64].iter().position(|&x| x == p.bits).unwrap_or(0) as i32;
    let endian_sel = if p.endian_big { 1 } else { 0 };
    let (st, res) = run_metrics(
        parent,
        if with_replace { "Replace" } else { "Find" },
        460,
        if with_replace { 330 } else { 290 },
        87,
        93,
        st,
        move |b: &Builder, _s: &mut FindState| {
            let tabs = b.tab_control(F_TAB, &["Text-string", "Hex-values", "Integer number", "Floating point number"], 12, 8, 436, 30);
            unsafe { SendMessageW(tabs, TCM_SETCURSEL, p.tab, 0) };
            b.label("Search for:", 12, 48, 80, 20);
            b.combo_edit(F_SEARCH, &search_initial, 96, 46, 352, 22);
            if with_replace {
                b.label("Replace with:", 12, 76, 84, 20);
                b.combo_edit(F_REPL, &repl_initial, 96, 74, 352, 22);
            }
            let oy = if with_replace { 106 } else { 76 };
            b.groupbox("Options", 12, oy, 290, 104);
            // text
            let le = b.label("Text encoding:", 24, oy + 24, 96, 18);
            unsafe { SetWindowLongPtrW(le, GWLP_ID, F_L_ENC as isize) };
            b.combo(F_ENC, &["(Editor encoding)", "Unicode (UTF-16 little endian)"], if p.utf16 { 1 } else { 0 }, 120, oy + 22, 170, 22);
            b.checkbox(F_CASE, "Case sensitive", 24, oy + 52, 160, 20, case_sensitive);
            // hint (hex tab)
            let h = b.label("Hex pattern e.g. DE AD BE EF", 24, oy + 24, 260, 18);
            unsafe { SetWindowLongPtrW(h, GWLP_ID, F_HINT as isize) };
            // integer
            let lb = b.label("Bitwidth:", 24, oy + 24, 70, 18);
            unsafe { SetWindowLongPtrW(lb, GWLP_ID, F_L_BITS as isize) };
            b.combo(F_BITS, &["(any)", "(U)Int8", "(U)Int16", "(U)Int24", "(U)Int64"], bits_sel, 96, oy + 22, 110, 22);
            let lend = b.label("Byte order:", 24, oy + 54, 70, 18);
            unsafe { SetWindowLongPtrW(lend, GWLP_ID, F_L_END as isize) };
            b.combo(F_ENDIAN, &["Little endian (Intel, AMD64, ...)", "Big endian (Motorola, SPARC, ...)"], endian_sel, 96, oy + 52, 194, 22);
            // float
            let lf = b.label("Floating point type:", 24, oy + 24, 160, 18);
            unsafe { SetWindowLongPtrW(lf, GWLP_ID, F_L_FLOAT as isize) };
            b.radio(F_RAD0, "Single (float32), 4 bytes", 24, oy + 44, 200, 18, true, fkind == 0);
            b.radio(F_RAD0 + 1, "Real, 6 bytes", 24, oy + 62, 200, 18, false, fkind == 1);
            b.radio(F_RAD0 + 2, "Double (float64), 8 bytes", 24, oy + 80, 200, 18, false, fkind == 2);
            b.radio(F_RAD0 + 3, "Extended (float80), 10 bytes", 206, oy + 44, 180, 18, false, fkind == 3);
            b.groupbox("Search direction", 310, oy, 138, 104);
            b.radio(F_DIR0, "All", 322, oy + 24, 110, 18, true, dir == 0);
            b.radio(F_DIR0 + 1, "Forward", 322, oy + 44, 110, 18, false, dir == 1);
            b.radio(F_DIR0 + 2, "Backward", 322, oy + 64, 110, 18, false, dir == 2);
            let by = oy + 116;
            if with_replace {
                b.checkbox(F_PROMPT, "Prompt on replace", 12, by, 180, 20, p.prompt);
            }
            b.button(IDCANCEL, "Cancel", 368, by + 28, 80, 26);
            if with_replace {
                b.button(ID_REPLACE_ALL, "Replace all", 196, by + 28, 88, 26);
            } else {
                b.button(ID_SEARCH_ALL, "Search all", 196, by + 28, 88, 26);
            }
            b.def_button(IDOK, "OK", 288, by + 28, 76, 26);
            // Assign stable ids to the static labels created above is
            // not possible via GetDlgItem(-1); find_show_tab toggles
            // by the F_* ids for controls, and labels are toggled via
            // their creation order is fragile — instead the labels
            // share ids F_L_* through direct SetWindowLong below.
            let _ = (F_HINT, F_L_ENC, F_L_BITS, F_L_END, F_L_FLOAT);
        },
    );
    if res == IDCANCEL {
        return None;
    }
    Some((res, st.p))
}

// Insert bytes ----------------------------------------------------------------

pub struct InsertState {
    pub pattern: String,
    pub count: String,
}

impl DialogHandler for InsertState {
    fn command(&mut self, b: &Builder, id: i32, _c: u32) -> Option<i32> {
        if id == IDOK {
            self.pattern = text_of(b.get(10));
            self.count = text_of(b.get(11));
            Some(IDOK)
        } else {
            None
        }
    }
}

pub fn insert_bytes_dialog(parent: HWND, pattern: &str, count: &str) -> Option<(String, String)> {
    let st = InsertState { pattern: pattern.to_string(), count: count.to_string() };
    let pat = pattern.to_string();
    let cnt = count.to_string();
    let (st, res) = run(parent, "Insert bytes", 320, 170, st, move |b: &Builder, _s: &mut InsertState| {
        b.label("Pattern (hex), repeated to reach the byte count:", 12, 10, 296, 18);
        let e = b.edit(10, &pat, 12, 32, 296, 22);
        unsafe {
            SendMessageW(e, EM_SETSEL, 0, -1);
            SetFocus(e);
        }
        b.label("Byte count:", 12, 62, 90, 20);
        b.edit(11, &cnt, 104, 60, 120, 22);
        b.def_button(IDOK, "Insert", 144, 130, 76, 26);
        b.button(IDCANCEL, "Cancel", 228, 130, 76, 26);
    });
    if res != IDOK {
        return None;
    }
    Some((st.pattern, st.count))
}

// Fill selection (multi-pass) --------------------------------------------------

use hhd_core::filetools::WipePass;

pub fn pass_label(p: &WipePass) -> String {
    match p {
        WipePass::Hex(bytes) => bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "),
        WipePass::Random(lo, hi) => format!("Random bytes ({lo}-{hi})"),
    }
}

pub struct FillState {
    pub passes: Vec<WipePass>,
    pub selected: usize,
    pub random: bool,
    pub hex: String,
    pub lo: String,
    pub hi: String,
}

const FL_LIST: i32 = 10;
const FL_ADD: i32 = 20;
const FL_DEL: i32 = 21;
const FL_ZERO: i32 = 22;
const FL_DOD: i32 = 23;
const FL_RHEX: i32 = 30;
const FL_RRND: i32 = 31;
const FL_HEX: i32 = 32;
const FL_LO: i32 = 33;
const FL_HI: i32 = 34;
const FL_ERR: i32 = 40;

impl FillState {
    fn parse_fields(&self, b: &Builder) -> Result<WipePass, String> {
        if is_checked(b.get(FL_RRND)) {
            let lo: u8 = text_of(b.get(FL_LO)).trim().parse().map_err(|_| "Random range bounds must be numbers (0-255)".to_string())?;
            let hi: u8 = text_of(b.get(FL_HI)).trim().parse().map_err(|_| "Random range bounds must be numbers (0-255)".to_string())?;
            if lo > hi {
                return Err("Random range minimum must not exceed maximum".into());
            }
            Ok(WipePass::Random(lo, hi))
        } else {
            let t = text_of(b.get(FL_HEX));
            hhd_core::search::parse_hex_pattern(t.trim()).map(WipePass::Hex).map_err(|e| e)
        }
    }
    fn commit_fields(&mut self, b: &Builder) -> Result<(), String> {
        if self.selected < self.passes.len() {
            let p = self.parse_fields(b)?;
            self.passes[self.selected] = p;
        }
        Ok(())
    }
    fn load_fields(&mut self, b: &Builder) {
        if let Some(p) = self.passes.get(self.selected) {
            match p {
                WipePass::Hex(bytes) => {
                    self.random = false;
                    self.hex = bytes.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ");
                }
                WipePass::Random(lo, hi) => {
                    self.random = true;
                    self.lo = lo.to_string();
                    self.hi = hi.to_string();
                    if self.hex.is_empty() {
                        self.hex = "00".into();
                    }
                }
            }
        }
        set_checked(b.get(FL_RHEX), !self.random);
        set_checked(b.get(FL_RRND), self.random);
        set_text(b.get(FL_HEX), &self.hex);
        set_text(b.get(FL_LO), &self.lo);
        set_text(b.get(FL_HI), &self.hi);
        b.enable(FL_HEX, !self.random);
        b.enable(FL_LO, self.random);
        b.enable(FL_HI, self.random);
        b.enable(FL_DEL, self.passes.len() > 1);
    }
    fn refresh_list(&self, b: &Builder) {
        let lb = b.get(FL_LIST);
        unsafe {
            SendMessageW(lb, LB_RESETCONTENT, 0, 0);
            for p in &self.passes {
                let wbuf = wide(&pass_label(p));
                SendMessageW(lb, LB_ADDSTRING, 0, wbuf.as_ptr() as isize);
            }
            if !self.passes.is_empty() {
                SendMessageW(lb, 0x0186, self.selected, 0); // LB_SETCURSEL
            }
        }
    }
    fn set_error(&self, b: &Builder, msg: &str) {
        set_text(b.get(FL_ERR), msg);
    }
    fn preset(&mut self, b: &Builder, dod: bool) {
        self.passes = if dod {
            vec![WipePass::Hex(vec![0x00]), WipePass::Hex(vec![0xFF]), WipePass::Random(0, 255)]
        } else {
            vec![WipePass::Hex(vec![0x00])]
        };
        self.selected = 0;
        self.refresh_list(b);
        self.load_fields(b);
        self.set_error(b, "");
    }
}

impl DialogHandler for FillState {
    fn on_init(&mut self, b: &Builder) {
        self.refresh_list(b);
        self.load_fields(b);
    }
    fn command(&mut self, b: &Builder, id: i32, _c: u32) -> Option<i32> {
        match id {
            IDOK => {
                if let Err(e) = self.commit_fields(b) {
                    self.set_error(b, &e);
                    return None;
                }
                if self.passes.is_empty() {
                    self.set_error(b, "At least one pass is required");
                    return None;
                }
                Some(IDOK)
            }
            IDCANCEL => Some(IDCANCEL),
            FL_ADD => {
                if let Err(e) = self.commit_fields(b) {
                    self.set_error(b, &e);
                    return None;
                }
                let newp = self.passes.get(self.selected).cloned().unwrap_or(WipePass::Hex(vec![0]));
                self.passes.push(newp);
                self.selected = self.passes.len() - 1;
                self.refresh_list(b);
                self.load_fields(b);
                None
            }
            FL_DEL => {
                if self.passes.len() > 1 && self.selected < self.passes.len() {
                    self.passes.remove(self.selected);
                    self.selected = self.selected.min(self.passes.len() - 1);
                    self.refresh_list(b);
                    self.load_fields(b);
                }
                None
            }
            FL_ZERO => {
                self.preset(b, false);
                None
            }
            FL_DOD => {
                self.preset(b, true);
                None
            }
            FL_RHEX | FL_RRND => {
                let _ = self.commit_fields(b);
                self.random = is_checked(b.get(FL_RRND));
                self.load_fields(b);
                None
            }
            _ => None,
        }
    }
    fn notify(&mut self, b: &Builder, hdr: &NMHDR) {
        const LBN_SELCHANGE: u32 = 1;
        if hdr.idFrom == FL_LIST as usize && hdr.code == LBN_SELCHANGE {
            let _ = self.commit_fields(b);
            let sel = unsafe { SendMessageW(b.get(FL_LIST), 0x0188, 0, 0) }; // LB_GETCURSEL
            if sel >= 0 && (sel as usize) < self.passes.len() {
                self.selected = sel as usize;
                self.load_fields(b);
            }
        }
    }
}

pub fn fill_dialog(parent: HWND, passes: &[WipePass]) -> Option<Vec<WipePass>> {
    let st = FillState {
        passes: if passes.is_empty() { vec![WipePass::Hex(vec![0])] } else { passes.to_vec() },
        selected: 0,
        random: false,
        hex: "00".into(),
        lo: "0".into(),
        hi: "255".into(),
    };
    let (st, res) = run(parent, "Fill selection", 520, 308, st, |b: &Builder, _s: &mut FillState| {
        b.label("Passes", 12, 8, 170, 18);
        b.listbox(FL_LIST, 12, 28, 170, 130);
        b.button(FL_ADD, "Add", 12, 164, 80, 24);
        b.button(FL_DEL, "Delete", 96, 164, 80, 24);
        b.groupbox("Fill pattern of pass", 196, 8, 312, 150);
        b.radio(FL_RHEX, "Hex-values:", 208, 32, 120, 20, true, true);
        b.edit(FL_HEX, "00", 330, 30, 168, 22);
        b.radio(FL_RRND, "Random bytes:", 208, 60, 140, 20, false, false);
        b.label("Range (decimal):", 208, 90, 120, 18);
        b.edit(FL_LO, "0", 330, 88, 60, 22);
        b.label("-", 394, 90, 14, 18);
        b.edit(FL_HI, "255", 412, 88, 60, 22);
        b.groupbox("Preset deletion methods", 12, 196, 496, 50);
        b.button(FL_ZERO, "Zerobytes", 24, 214, 110, 24);
        b.button(FL_DOD, "DoD Sanitizing", 142, 214, 140, 24);
        let err = b.label("", 12, 248, 380, 18);
        unsafe { SendMessageW(err, WM_SETFONT, 0, 0) };
        // FL_ERR label shares id via direct assignment below in on_init
        // is not possible; instead recreate semantics: label id -1,
        // error text set through stored hwnd would need id. Workaround:
        // the label above (last static) is addressed by scanning
        // children in set_error via GetDlgItem(FL_ERR) — so set its id:
        unsafe { SetWindowLongPtrW(err, GWLP_ID, FL_ERR as isize); }
        b.def_button(IDOK, "OK", 352, 270, 76, 24);
        b.button(IDCANCEL, "Cancel", 436, 270, 76, 24);
    });
    if res != IDOK {
        return None;
    }
    Some(st.passes)
}

// Generate checksums (HxD Analysis > Checksums...) ---------------------------

use hhd_core::checksum::ChecksumAlgo;

#[derive(Debug, Clone, PartialEq)]
pub struct CustomChecksumParams {
    pub result_bits: u32,
    pub addend_bits: u32,
    pub big_endian: bool,
}

impl Default for CustomChecksumParams {
    fn default() -> Self {
        Self { result_bits: 64, addend_bits: 8, big_endian: true }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CustomCrcParams {
    pub width: u32,
    pub poly: u32,
    pub init: u32,
    pub refin: bool,
    pub refout: bool,
    pub xorout: u32,
}

impl Default for CustomCrcParams {
    fn default() -> Self {
        Self { width: 32, poly: 0, init: 0, refin: false, refout: false, xorout: 0 }
    }
}

pub fn custom_checksum_algo(p: &CustomChecksumParams) -> ChecksumAlgo {
    ChecksumAlgo::Custom {
        result_bits: p.result_bits,
        addend_bits: p.addend_bits,
        big_endian: p.big_endian,
    }
}

pub fn custom_crc_algo(p: &CustomCrcParams) -> ChecksumAlgo {
    ChecksumAlgo::CustomCrc {
        width: p.width,
        poly: p.poly,
        init: p.init,
        refin: p.refin,
        refout: p.refout,
        xorout: p.xorout,
    }
}

/// Session-persistent Generate-dialog state (HxD keeps the dialog
/// form alive: selection/compare/custom params survive reopens).
#[derive(Debug, Clone, PartialEq)]
pub struct GenerateState {
    pub algo_sel: Option<usize>,
    pub compare_checked: bool,
    pub compare_text: String,
    pub custom_checksum: CustomChecksumParams,
    pub custom_crc: CustomCrcParams,
}

impl Default for GenerateState {
    fn default() -> Self {
        Self {
            algo_sel: None,
            compare_checked: false,
            compare_text: String::new(),
            custom_checksum: CustomChecksumParams::default(),
            custom_crc: CustomCrcParams::default(),
        }
    }
}

const GC_LIST: i32 = 10;
const GC_CUSTOM_SUM: i32 = 20;
const GC_CUSTOM_CRC: i32 = 21;
const GC_SCOPE_ALL: i32 = 30;
const GC_SCOPE_SEL: i32 = 31;
const GC_COMPARE: i32 = 40;
const GC_COMPARE_EDIT: i32 = 41;

pub struct GenerateHandler {
    pub st: GenerateState,
    has_selection: bool,
    scope_selected: bool,
}

impl GenerateHandler {
    fn read_fields(&mut self, b: &Builder) {
        let sel = unsafe { SendMessageW(b.get(GC_LIST), LB_GETCURSEL, 0, 0) };
        self.st.algo_sel = if sel >= 0 { Some(sel as usize) } else { None };
        self.st.compare_checked = is_checked(b.get(GC_COMPARE));
        self.st.compare_text = text_of(b.get(GC_COMPARE_EDIT));
        self.scope_selected = self.has_selection && is_checked(b.get(GC_SCOPE_SEL));
    }
    fn refresh_crc_label(&self, b: &Builder) {
        // Rebuild the list (delete+insert proved unreliable here);
        // the Custom CRC entry's label carries the new bitwidth.
        unsafe {
            let lb = b.get(GC_LIST);
            let sel = SendMessageW(lb, LB_GETCURSEL, 0, 0);
            SendMessageW(lb, LB_RESETCONTENT, 0, 0);
            let algos = ChecksumAlgo::dialog_list(
                custom_checksum_algo(&self.st.custom_checksum),
                custom_crc_algo(&self.st.custom_crc),
            );
            for a in &algos {
                let wbuf = wide(&a.label());
                SendMessageW(lb, LB_ADDSTRING, 0, wbuf.as_ptr() as isize);
            }
            if sel >= 0 {
                SendMessageW(lb, LB_SETCURSEL, sel as usize, 0);
            }
        }
    }
}

impl DialogHandler for GenerateHandler {
    fn command(&mut self, b: &Builder, id: i32, code: u32) -> Option<i32> {
        const BN_CLICKED: u32 = 0;
        match id {
            GC_CUSTOM_SUM => {
                if let Some(p) = custom_checksum_dialog(b.hwnd, &self.st.custom_checksum) {
                    self.st.custom_checksum = p;
                }
                None
            }
            GC_CUSTOM_CRC => {
                if let Some(p) = custom_crc_dialog(b.hwnd, &self.st.custom_crc) {
                    self.st.custom_crc = p;
                    self.refresh_crc_label(b);
                }
                None
            }
            GC_COMPARE if code == BN_CLICKED => {
                b.enable(GC_COMPARE_EDIT, is_checked(b.get(GC_COMPARE)));
                None
            }
            // ListBox selection changes arrive as WM_COMMAND with
            // code LBN_SELCHANGE (1), not WM_NOTIFY.
            GC_LIST if code == 1 => {
                let sel = unsafe { SendMessageW(b.get(GC_LIST), LB_GETCURSEL, 0, 0) };
                if sel >= 0 {
                    self.st.algo_sel = Some(sel as usize);
                    b.enable(IDOK, true);
                }
                None
            }
            IDOK => {
                self.read_fields(b);
                if self.st.algo_sel.is_none() {
                    // OK is disabled without a selection; guard anyway.
                    return None;
                }
                Some(IDOK)
            }
            IDCANCEL => {
                self.read_fields(b);
                Some(IDCANCEL)
            }
            _ => None,
        }
    }
    fn notify(&mut self, b: &Builder, hdr: &NMHDR) {
        const LBN_SELCHANGE: u32 = 1;
        if hdr.idFrom == GC_LIST as usize && hdr.code == LBN_SELCHANGE {
            let sel = unsafe { SendMessageW(b.get(GC_LIST), LB_GETCURSEL, 0, 0) };
            if sel >= 0 {
                self.st.algo_sel = Some(sel as usize);
                b.enable(IDOK, true);
            }
        }
    }
}

/// Runs the Generate dialog, updating `state` either way (HxD keeps
/// the form alive). On OK returns (algo index into
/// `ChecksumAlgo::dialog_list`, scope_selected, compare_checked,
/// compare_text). Scope auto-defaults per open: Selected data (and
/// enabled) iff a selection exists, else All (group disabled).
pub fn generate_checksums_dialog(
    parent: HWND,
    state: &mut GenerateState,
    has_selection: bool,
) -> Option<(usize, bool, bool, String)> {
    let algos = ChecksumAlgo::dialog_list(
        custom_checksum_algo(&state.custom_checksum),
        custom_crc_algo(&state.custom_crc),
    );
    let labels: Vec<String> = algos.iter().map(|a| a.label()).collect();
    let handler = GenerateHandler {
        st: state.clone(),
        has_selection,
        scope_selected: has_selection,
    };
    let sel_init = state.algo_sel;
    let compare_init = state.compare_checked;
    let compare_text_init = state.compare_text.clone();
    let (handler, res) = run(parent, "Generate checksums", 360, 340, handler, move |b: &Builder, _s: &mut GenerateHandler| {
        b.label("Available algorithms:", 12, 10, 200, 18);
        let lb = b.listbox(GC_LIST, 12, 30, 336, 112);
        unsafe {
            for lab in &labels {
                let wbuf = wide(lab);
                SendMessageW(lb, LB_ADDSTRING, 0, wbuf.as_ptr() as isize);
            }
            if let Some(sel) = sel_init {
                SendMessageW(lb, LB_SETCURSEL, sel.min(16), 0);
            }
            SetFocus(lb);
        }
        b.button(GC_CUSTOM_SUM, "Custom checksum...", 12, 150, 170, 23);
        b.button(GC_CUSTOM_CRC, "Custom CRC...", 12, 178, 170, 23);
        let scope_box = b.groupbox("Scope", 192, 144, 156, 62);
        b.radio(GC_SCOPE_ALL, "All", 202, 164, 130, 18, true, !has_selection);
        b.radio(GC_SCOPE_SEL, "Selected data", 202, 184, 130, 18, false, has_selection);
        if !has_selection {
            unsafe { EnableWindow(scope_box, 0) };
            b.enable(GC_SCOPE_ALL, false);
            b.enable(GC_SCOPE_SEL, false);
        }
        b.checkbox(GC_COMPARE, "Compare with checksum:", 12, 214, 220, 20, compare_init);
        let cmp_edit = b.edit(GC_COMPARE_EDIT, &compare_text_init, 12, 238, 336, 22);
        if !compare_init {
            unsafe { EnableWindow(cmp_edit, 0) };
        }
        let ok = b.def_button(IDOK, "OK", 188, 300, 76, 26);
        b.button(IDCANCEL, "Cancel", 272, 300, 76, 26);
        if sel_init.is_none() {
            unsafe { EnableWindow(ok, 0) };
        }
    });
    let scope_selected = handler.scope_selected;
    *state = handler.st;
    if res != IDOK {
        return None;
    }
    Some((
        state.algo_sel.unwrap_or(0),
        scope_selected,
        state.compare_checked,
        state.compare_text.clone(),
    ))
}

// Open main memory (RAM editor process picker) -------------------------------

const RAM_LIST: i32 = 96;
const RAM_HIDE: i32 = 97;
const RAM_FILTER: i32 = 98;

pub struct RamOpenHandler {
    pub processes: Vec<(u32, String)>,
    /// Indices into `processes` currently shown in the list.
    pub filtered: Vec<usize>,
    pub sel: Option<usize>,
    pub hide_unreadable: bool,
}

impl RamOpenHandler {
    fn read_fields(&mut self, b: &Builder) {
        let sel = unsafe { SendMessageW(b.get(RAM_LIST), LB_GETCURSEL, 0, 0) };
        self.sel = if sel >= 0 {
            self.filtered.get(sel as usize).copied()
        } else {
            None
        };
        self.hide_unreadable = is_checked(b.get(RAM_HIDE));
    }

    fn refill(&mut self, b: &Builder) {
        let q = text_of(b.get(RAM_FILTER)).to_lowercase();
        self.filtered = self
            .processes
            .iter()
            .enumerate()
            .filter(|(_, (pid, name))| {
                q.is_empty()
                    || name.to_lowercase().contains(&q)
                    || pid.to_string().contains(&q)
            })
            .map(|(i, _)| i)
            .collect();
        unsafe {
            let lb = b.get(RAM_LIST);
            SendMessageW(lb, LB_RESETCONTENT, 0, 0);
            for &pi in &self.filtered {
                let (pid, name) = &self.processes[pi];
                let wbuf = wide(&format!("{name} ({pid})"));
                SendMessageW(lb, LB_ADDSTRING, 0, wbuf.as_ptr() as isize);
            }
            if self.filtered.is_empty() {
                self.sel = None;
                b.enable(IDOK, false);
            } else {
                SendMessageW(lb, LB_SETCURSEL, 0, 0);
                self.sel = Some(self.filtered[0]);
                b.enable(IDOK, true);
            }
        }
    }
}

impl DialogHandler for RamOpenHandler {
    fn command(&mut self, b: &Builder, id: i32, code: u32) -> Option<i32> {
        const BN_CLICKED: u32 = 0;
        match id {
            RAM_FILTER if code == 0x0300 => {
                // EN_CHANGE: refilter the list live.
                self.refill(b);
                None
            }
            RAM_LIST if code == 1 || code == 2 => {
                self.read_fields(b);
                if self.sel.is_some() {
                    b.enable(IDOK, true);
                }
                if code == 2 && self.sel.is_some() {
                    return Some(IDOK); // LBN_DBLCLK
                }
                None
            }
            IDOK => {
                self.read_fields(b);
                if self.sel.is_none() {
                    return None;
                }
                Some(IDOK)
            }
            IDCANCEL => {
                self.read_fields(b);
                Some(IDCANCEL)
            }
            _ => {
                let _ = BN_CLICKED;
                None
            }
        }
    }
}

/// HxD "Open main memory" picker. Returns (pid, exe name,
/// hide_unreadable) for the chosen process.
pub fn ram_open_dialog(
    parent: HWND,
    processes: Vec<(u32, String)>,
) -> Option<(u32, String, bool)> {
    let labels: Vec<String> = processes
        .iter()
        .map(|(pid, name)| format!("{name} ({pid})"))
        .collect();
    let has_items = !processes.is_empty();
    let all: Vec<usize> = (0..processes.len()).collect();
    let handler = RamOpenHandler {
        processes,
        filtered: all,
        sel: if has_items { Some(0) } else { None },
        hide_unreadable: true,
    };
    let (handler, res) = run(parent, "Open main memory", 380, 338, handler, move |b: &Builder, _s: &mut RamOpenHandler| {
        b.label("Filter:", 12, 12, 56, 18);
        let fe = b.edit(RAM_FILTER, "", 72, 10, 296, 22);
        b.label("Process name (Process ID)", 12, 38, 300, 18);
        let lb = b.listbox(RAM_LIST, 12, 58, 356, 200);
        unsafe {
            for lab in &labels {
                let wbuf = wide(lab);
                SendMessageW(lb, LB_ADDSTRING, 0, wbuf.as_ptr() as isize);
            }
            if has_items {
                SendMessageW(lb, LB_SETCURSEL, 0, 0);
                SetFocus(fe);
            }
        }
        b.checkbox(RAM_HIDE, "Hide unreadable memory regions", 12, 266, 300, 20, true);
        let ok = b.def_button(IDOK, "OK", 208, 298, 76, 26);
        b.button(IDCANCEL, "Cancel", 292, 298, 76, 26);
        if !has_items {
            unsafe { EnableWindow(ok, 0) };
        }
    });
    if res != IDOK {
        return None;
    }
    let idx = handler.sel?;
    let (pid, name) = handler.processes.get(idx)?.clone();
    Some((pid, name, handler.hide_unreadable))
}

// Memory sections picker (RAM editor) ----------------------------------------

const SEC_LIST: i32 = 99;

pub struct MemSectionsHandler {
    pub regions: Vec<hhd_core::process::ProcessRegion>,
    pub sel: Option<usize>,
}

impl MemSectionsHandler {
    fn read_fields(&mut self, b: &Builder) {
        let sel = unsafe { SendMessageW(b.get(SEC_LIST), LB_GETCURSEL, 0, 0) };
        self.sel = if sel >= 0 { Some(sel as usize) } else { None };
    }
}

impl DialogHandler for MemSectionsHandler {
    fn command(&mut self, b: &Builder, id: i32, code: u32) -> Option<i32> {
        match id {
            SEC_LIST if code == 1 || code == 2 => {
                self.read_fields(b);
                if self.sel.is_some() {
                    b.enable(IDOK, true);
                }
                if code == 2 && self.sel.is_some() {
                    return Some(IDOK); // LBN_DBLCLK
                }
                None
            }
            IDOK => {
                self.read_fields(b);
                if self.sel.is_none() {
                    return None;
                }
                Some(IDOK)
            }
            IDCANCEL => {
                self.read_fields(b);
                Some(IDCANCEL)
            }
            _ => None,
        }
    }
}

fn fmt_section_size(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{} KiB", size / 1024)
    } else if size < 1024 * 1024 * 1024 {
        format!("{} MiB", size / (1024 * 1024))
    } else {
        format!("{} GiB", size / (1024 * 1024 * 1024))
    }
}

/// HxD-style memory sections list for a RAM document. Returns the
/// chosen section's base VA (jump target).
pub fn memory_sections_dialog(
    parent: HWND,
    regions: Vec<hhd_core::process::ProcessRegion>,
    caret: u64,
) -> Option<u64> {
    let labels: Vec<String> = regions
        .iter()
        .map(|r| {
            let prot = format!(
                "{}{}",
                if r.readable { "R" } else { "-" },
                if r.writable { "W" } else { "-" }
            );
            format!(
                "{:012X} - {:012X}  {:>10}  {}",
                r.base,
                r.end.saturating_sub(1),
                fmt_section_size(r.end - r.base),
                prot
            )
        })
        .collect();
    let has_items = !regions.is_empty();
    let init_sel = regions
        .iter()
        .position(|r| caret >= r.base && caret < r.end)
        .or_else(|| regions.iter().position(|r| r.readable))
        .or(if has_items { Some(0) } else { None });
    let handler = MemSectionsHandler {
        regions,
        sel: init_sel,
    };
    let (_handler, res) = run(parent, "Memory sections", 400, 320, handler, move |b: &Builder, _s: &mut MemSectionsHandler| {
        b.label("Base - End  Size  Protection:", 12, 10, 300, 18);
        let lb = b.listbox(SEC_LIST, 12, 30, 376, 220);
        unsafe {
            for lab in &labels {
                let wbuf = wide(lab);
                SendMessageW(lb, LB_ADDSTRING, 0, wbuf.as_ptr() as isize);
            }
            if let Some(sel) = init_sel {
                SendMessageW(lb, LB_SETCURSEL, sel, 0);
                SendMessageW(lb, LB_SETTOPINDEX, sel.min(8), 0);
                SetFocus(lb);
            }
        }
        let ok = b.def_button(IDOK, "OK", 228, 288, 76, 26);
        b.button(IDCANCEL, "Cancel", 312, 288, 76, 26);
        if init_sel.is_none() {
            unsafe { EnableWindow(ok, 0) };
        }
    });
    if res != IDOK {
        return None;
    }
    let idx = _handler.sel?;
    _handler.regions.get(idx).map(|r| r.base)
}

// RAM section-selective mapping picker ---------------------------------------

const SECSEL_LIST: i32 = 150;
const SECSEL_ALL: i32 = 151;
const SECSEL_NONE: i32 = 152;

pub struct RamSectionsHandler {
    pub regions: Vec<hhd_core::process::ProcessRegion>,
    pub selected: Vec<usize>,
}

impl DialogHandler for RamSectionsHandler {
    fn command(&mut self, b: &Builder, id: i32, _code: u32) -> Option<i32> {
        match id {
            SECSEL_ALL => {
                unsafe { SendMessageW(b.get(SECSEL_LIST), LB_SETSEL, 1, -1) };
                None
            }
            SECSEL_NONE => {
                unsafe { SendMessageW(b.get(SECSEL_LIST), LB_SETSEL, 0, -1) };
                None
            }
            IDOK => {
                let lb = b.get(SECSEL_LIST);
                let count = unsafe { SendMessageW(lb, LB_GETSELCOUNT, 0, 0) };
                if count <= 0 {
                    return None; // nothing mapped: keep the dialog open
                }
                // LB_GETSELITEMS (not LB_GETSEL, which is the
                // single-select message): fills the buffer with
                // selected indices, returns how many were copied.
                let mut buf = vec![0i32; count as usize];
                let got = unsafe {
                    SendMessageW(lb, LB_GETSELITEMS, count as usize, buf.as_mut_ptr() as isize)
                };
                self.selected = buf[..got.max(0) as usize]
                    .iter()
                    .filter(|&&i| i >= 0)
                    .map(|&i| i as usize)
                    .collect();
                if self.selected.is_empty() {
                    return None;
                }
                Some(IDOK)
            }
            IDCANCEL => Some(IDCANCEL),
            _ => None,
        }
    }
}

/// Section-selective mapping step after the process picker:
/// choose which readable sections to map into the RAM document.
/// Returns the kept section bases (all selected by default), or
/// None when cancelled.
pub fn ram_sections_dialog(
    parent: HWND,
    pid: u32,
    name: &str,
    regions: Vec<hhd_core::process::ProcessRegion>,
) -> Option<Vec<u64>> {
    let labels: Vec<String> = regions
        .iter()
        .map(|r| {
            let prot = format!(
                "{}{}",
                if r.readable { "R" } else { "-" },
                if r.writable { "W" } else { "-" }
            );
            format!(
                "{:012X} - {:012X}  {:>10}  {}",
                r.base,
                r.end.saturating_sub(1),
                fmt_section_size(r.end - r.base),
                prot
            )
        })
        .collect();
    let handler = RamSectionsHandler {
        regions,
        selected: Vec::new(),
    };
    let (handler, res) = run(parent, "Memory sections", 460, 348, handler, move |b: &Builder, _s: &mut RamSectionsHandler| {
        b.label(
            &format!("Sections in {name} ({pid}) to map:"),
            12, 10, 436, 18,
        );
        b.label("Base - End  Size  Protection:", 12, 28, 300, 18);
        let lb = b.listbox_multi(SECSEL_LIST, 12, 48, 436, 240);
        unsafe {
            for lab in &labels {
                let wbuf = wide(lab);
                SendMessageW(lb, LB_ADDSTRING, 0, wbuf.as_ptr() as isize);
            }
            SendMessageW(lb, LB_SETSEL, 1, -1); // all selected by default
            SetFocus(lb);
        }
        b.button(SECSEL_ALL, "Select all", 12, 298, 90, 26);
        b.button(SECSEL_NONE, "Select none", 108, 298, 96, 26);
        b.def_button(IDOK, "OK", 292, 298, 76, 26);
        b.button(IDCANCEL, "Cancel", 376, 298, 76, 26);
    });
    if res != IDOK {
        return None;
    }
    Some(
        handler
            .selected
            .iter()
            .filter_map(|&i| handler.regions.get(i).map(|r| r.base))
            .collect(),
    )
}

// Custom checksum sub-dialog -------------------------------------------------

const CS_RES0: i32 = 50;
const CS_ADD0: i32 = 60;
const CS_END_LE: i32 = 70;
const CS_END_BE: i32 = 71;
const CS_BITS: [u32; 4] = [8, 16, 32, 64];

pub struct CustomChecksumHandler {
    pub p: CustomChecksumParams,
}

impl CustomChecksumHandler {
    fn sync_endian_enabled(&self, b: &Builder) {
        let on = self.p.addend_bits > 8;
        b.enable(CS_END_LE, on);
        b.enable(CS_END_BE, on);
    }
    fn read_radios(&mut self, b: &Builder) {
        if let Some(i) = (0..4).find(|&i| is_checked(b.get(CS_RES0 + i as i32))) {
            self.p.result_bits = CS_BITS[i];
        }
        if let Some(i) = (0..4).find(|&i| is_checked(b.get(CS_ADD0 + i as i32))) {
            self.p.addend_bits = CS_BITS[i];
        }
        // Creation-order priority (LE before BE): clicking LE does
        // not uncheck BE (radio groups follow z-order here), so the
        // earliest-created checked radio is the last one clicked.
        if is_checked(b.get(CS_END_LE)) {
            self.p.big_endian = false;
        } else if is_checked(b.get(CS_END_BE)) {
            self.p.big_endian = true;
        }
    }
}

impl DialogHandler for CustomChecksumHandler {
    fn command(&mut self, b: &Builder, id: i32, _code: u32) -> Option<i32> {
        match id {
            IDOK => {
                self.read_radios(b);
                Some(IDOK)
            }
            IDCANCEL => Some(IDCANCEL),
            id if (CS_ADD0..=CS_ADD0 + 3).contains(&id) => {
                self.read_radios(b);
                self.sync_endian_enabled(b);
                None
            }
            _ => None,
        }
    }
}

pub fn custom_checksum_dialog(parent: HWND, initial: &CustomChecksumParams) -> Option<CustomChecksumParams> {
    let handler = CustomChecksumHandler { p: initial.clone() };
    let res_bits = initial.result_bits;
    let add_bits = initial.addend_bits;
    let big_initial = initial.big_endian;
    let (handler, res) = run(parent, "Custom checksum", 300, 260, handler, move |b: &Builder, _s: &mut CustomChecksumHandler| {
        b.groupbox("&Result bit width", 12, 8, 276, 52);
        for (i, bits) in CS_BITS.iter().enumerate() {
            b.radio(CS_RES0 + i as i32, &bits.to_string(), 24 + (i as i32) * 66, 32, 60, 18, i == 0, *bits == res_bits);
        }
        b.groupbox("Addends", 12, 70, 276, 136);
        b.groupbox("&Bit width", 22, 92, 256, 48);
        for (i, bits) in CS_BITS.iter().enumerate() {
            b.radio(CS_ADD0 + i as i32, &bits.to_string(), 34 + (i as i32) * 60, 116, 54, 18, i == 0, *bits == add_bits);
        }
        let endian_box = b.groupbox("Byte &order", 22, 150, 256, 48);
        b.radio(CS_END_LE, "Little Endian", 34, 174, 110, 18, true, !big_initial);
        b.radio(CS_END_BE, "Big Endian", 154, 174, 110, 18, false, big_initial);
        if add_bits <= 8 {
            unsafe { EnableWindow(endian_box, 0) };
            b.enable(CS_END_LE, false);
            b.enable(CS_END_BE, false);
        }
        b.def_button(IDOK, "OK", 124, 222, 76, 24);
        b.button(IDCANCEL, "Cancel", 208, 222, 76, 24);
    });
    if res != IDOK {
        return None;
    }
    Some(handler.p)
}

// Custom CRC sub-dialog ------------------------------------------------------

const CC_W0: i32 = 50;
const CC_POLY: i32 = 60;
const CC_INIT: i32 = 61;
const CC_XOR: i32 = 62;
const CC_REFIN: i32 = 70;
const CC_REFOUT: i32 = 71;
const CC_WIDTHS: [u32; 4] = [8, 16, 24, 32];

fn crc_mask(width: u32) -> u32 {
    if width >= 32 { u32::MAX } else { (1u32 << width) - 1 }
}

fn parse_hex_clamped(text: &str, max: u32) -> u32 {
    let t = text.trim();
    if t.is_empty() {
        return 0;
    }
    match u64::from_str_radix(t, 16) {
        Ok(v) => (v.min(max as u64)) as u32,
        Err(_) => 0,
    }
}

pub struct CustomCrcHandler {
    pub p: CustomCrcParams,
}

impl CustomCrcHandler {
    fn clamp_edits(&self, b: &Builder) {
        let max = crc_mask(self.p.width);
        for id in [CC_POLY, CC_INIT, CC_XOR] {
            let text = text_of(b.get(id));
            // Only clamp values that parse; leave partial input alone.
            if let Ok(v) = u64::from_str_radix(text.trim(), 16) {
                if v > max as u64 {
                    set_text(b.get(id), &format!("{max:X}"));
                }
            }
        }
    }
    fn read_fields(&mut self, b: &Builder) {
        if let Some(i) = (0..4).find(|&i| is_checked(b.get(CC_W0 + i as i32))) {
            self.p.width = CC_WIDTHS[i];
        }
        let max = crc_mask(self.p.width);
        self.p.poly = parse_hex_clamped(&text_of(b.get(CC_POLY)), max);
        self.p.init = parse_hex_clamped(&text_of(b.get(CC_INIT)), max);
        self.p.xorout = parse_hex_clamped(&text_of(b.get(CC_XOR)), max);
        self.p.refin = is_checked(b.get(CC_REFIN));
        self.p.refout = is_checked(b.get(CC_REFOUT));
    }
}

impl DialogHandler for CustomCrcHandler {
    fn command(&mut self, b: &Builder, id: i32, _code: u32) -> Option<i32> {
        match id {
            IDOK => {
                self.read_fields(b);
                Some(IDOK)
            }
            IDCANCEL => Some(IDCANCEL),
            id if (CC_W0..=CC_W0 + 3).contains(&id) => {
                if let Some(i) = (0..4).find(|&i| is_checked(b.get(CC_W0 + i as i32))) {
                    self.p.width = CC_WIDTHS[i];
                }
                self.clamp_edits(b);
                None
            }
            _ => None,
        }
    }
}

pub fn custom_crc_dialog(parent: HWND, initial: &CustomCrcParams) -> Option<CustomCrcParams> {
    let handler = CustomCrcHandler { p: initial.clone() };
    let width_init = initial.width;
    let (poly_t, init_t, xor_t) = (format!("{:X}", initial.poly), format!("{:X}", initial.init), format!("{:X}", initial.xorout));
    let refin_init = initial.refin;
    let refout_init = initial.refout;
    let (handler, res) = run(parent, "Custom CRC", 310, 200, handler, move |b: &Builder, _s: &mut CustomCrcHandler| {
        b.groupbox("Bitwidth", 12, 8, 286, 48);
        for (i, w) in CC_WIDTHS.iter().enumerate() {
            b.radio(CC_W0 + i as i32, &w.to_string(), 24 + (i as i32) * 72, 32, 64, 18, i == 0, *w == width_init);
        }
        b.label("Polynomial:", 12, 68, 90, 18);
        b.edit(CC_POLY, &poly_t, 106, 66, 84, 22);
        b.label("Initial value:", 12, 96, 90, 18);
        b.edit(CC_INIT, &init_t, 106, 94, 84, 22);
        b.label("Output XOR:", 12, 124, 90, 18);
        b.edit(CC_XOR, &xor_t, 106, 122, 84, 22);
        b.groupbox("Reflection", 202, 60, 96, 88);
        b.checkbox(CC_REFIN, "Input", 214, 82, 76, 18, refin_init);
        b.checkbox(CC_REFOUT, "Output", 214, 112, 76, 18, refout_init);
        b.def_button(IDOK, "OK", 142, 162, 76, 24);
        b.button(IDCANCEL, "Cancel", 226, 162, 76, 24);
    });
    if res != IDOK {
        return None;
    }
    Some(handler.p)
}

// Options (tabbed, HxD layout) -------------------------------------------------
//
// Five pages (General / Format / View / Data inspector / Export)
// editing a draft Settings copy; OK applies, Cancel discards --
// following the HxD Options dialog, with its page
// order and its Format preview pane / colour combos.

use windows_sys::Win32::UI::Controls::Dialogs::{ChooseColorW, ChooseFontW, CHOOSECOLORW, CHOOSEFONTW};

const OPT_TAB: i32 = 900;
// General
const OPT_EXPL_OPEN: i32 = 101;
const OPT_EXPL_RO: i32 = 102;
const OPT_CUSTOMIZE: i32 = 103;
const OPT_THEME: i32 = 111;
const OPT_MAX: i32 = 112;
const OPT_PARALLEL: i32 = 113;
const OPT_BACKUP: i32 = 120;
const OPT_DISKRO: i32 = 121;
const OPT_WARNDISK: i32 = 130;
const OPT_ASKSIZE: i32 = 131;
const OPT_NOTCLIP: i32 = 132;
const OPT_NOTTEXT: i32 = 133;
const OPT_CFG0: i32 = 140; // +1 preserve_readonly, +2 reset(discard)
// Format
const OPT_ELEM: i32 = 200;
const OPT_FG: i32 = 201;
const OPT_BG: i32 = 202;
const OPT_PREVIEW: i32 = 203;
const OPT_BOLD: i32 = 210;
const OPT_ITALIC: i32 = 211;
const OPT_UNDER: i32 = 212;
const OPT_FONTLABEL: i32 = 220;
const OPT_FONT_CHOOSE: i32 = 221;
const OPT_FONT_PATH: i32 = 222;
const OPT_FONT_PATH_BTN: i32 = 223;
// View
const OPT_ADAPT: i32 = 301;
const OPT_SHOWINSP: i32 = 302;
const OPT_SHOWRES: i32 = 303;
const OPT_BPR: i32 = 304;
const OPT_VISCOL: i32 = 305;
const OPT_GROUP0: i32 = 310; // +0..4 = 1,2,4,8,16
const OPT_ENC0: i32 = 320; // +0..3 charsets
const OPT_BASE0: i32 = 330; // +0 hex,1 dec,2 oct
const OPT_CASE0: i32 = 340; // +0 upper,1 lower
// Data inspector
const OPT_INSP_LIST: i32 = 400;
const OPT_INSP_UP: i32 = 401;
const OPT_INSP_DOWN: i32 = 402;
const OPT_INSP_RENAME: i32 = 403;
const OPT_INSP_RESET: i32 = 404;
// Export
const OPT_SRC_BYTES: i32 = 503;
const OPT_SRC_CHARS: i32 = 504;
const OPT_SRC_RAD_BYTES: i32 = 505;
const OPT_SRC_RAD_CHARS: i32 = 506;
const OPT_SREC: i32 = 510;
const OPT_INTEL: i32 = 520;

const OPT_PAGES: [&[i32]; 5] = [
    &[OPT_EXPL_OPEN, OPT_EXPL_RO, OPT_CUSTOMIZE, OPT_THEME, OPT_MAX, OPT_PARALLEL, OPT_BACKUP, OPT_DISKRO, OPT_WARNDISK, OPT_ASKSIZE, OPT_NOTCLIP, OPT_NOTTEXT, OPT_CFG0, OPT_CFG0 + 1, OPT_CFG0 + 2, 150, 151, 152, 153, 154, 155],
    &[OPT_ELEM, OPT_FG, OPT_BG, OPT_BOLD, OPT_ITALIC, OPT_UNDER, OPT_PREVIEW, OPT_FONTLABEL, OPT_FONT_CHOOSE, OPT_FONT_PATH, OPT_FONT_PATH_BTN, 230, 231, 232, 233, 234, 235],
    &[OPT_ADAPT, OPT_SHOWINSP, OPT_SHOWRES, OPT_BPR, OPT_VISCOL, OPT_GROUP0, OPT_GROUP0 + 1, OPT_GROUP0 + 2, OPT_GROUP0 + 3, OPT_GROUP0 + 4, OPT_ENC0, OPT_ENC0 + 1, OPT_ENC0 + 2, OPT_ENC0 + 3, OPT_BASE0, OPT_BASE0 + 1, OPT_BASE0 + 2, OPT_CASE0, OPT_CASE0 + 1, 350, 351, 352, 353, 354, 355, 356],
    &[OPT_INSP_LIST, OPT_INSP_UP, OPT_INSP_DOWN, OPT_INSP_RENAME, OPT_INSP_RESET, 410],
    &[OPT_SRC_BYTES, OPT_SRC_CHARS, OPT_SRC_RAD_BYTES, OPT_SRC_RAD_CHARS, OPT_SREC, OPT_INTEL, 501, 502, 507, 508, 509, 511, 512, 513],
];

const COLOR_PALETTE: [(&str, [u8; 3]); 14] = [
    ("Black", [0, 0, 0]),
    ("White", [255, 255, 255]),
    ("Gray", [128, 128, 128]),
    ("Dark red", [128, 0, 0]),
    ("Red", [255, 0, 0]),
    ("Dark green", [0, 128, 0]),
    ("Green", [0, 255, 0]),
    ("Dark blue", [0, 0, 128]),
    ("Blue", [0, 0, 255]),
    ("Cyan", [0, 255, 255]),
    ("Magenta", [255, 0, 255]),
    ("Yellow", [255, 255, 0]),
    ("Orange", [255, 165, 0]),
    ("Purple", [128, 0, 128]),
];

fn elem_fg(d: &crate::settings::Settings, el: usize) -> [u8; 4] {
    match el {
        0 => d.fmt_offset_fg,
        1 => d.fmt_data_fg,
        2 => d.fmt_data_odd_fg,
        3 => d.fmt_modified_fg,
        _ => d.fmt_sel_fg,
    }
}
fn elem_bg(d: &crate::settings::Settings, el: usize) -> [u8; 4] {
    match el {
        0 => d.fmt_offset_bg,
        1 => d.fmt_data_bg,
        2 => d.fmt_data_odd_bg,
        3 => d.fmt_modified_bg,
        _ => d.fmt_sel_bg,
    }
}
fn set_elem_fg(d: &mut crate::settings::Settings, el: usize, v: [u8; 4]) {
    match el {
        0 => d.fmt_offset_fg = v,
        1 => d.fmt_data_fg = v,
        2 => d.fmt_data_odd_fg = v,
        3 => d.fmt_modified_fg = v,
        _ => d.fmt_sel_fg = v,
    }
}
fn set_elem_bg(d: &mut crate::settings::Settings, el: usize, v: [u8; 4]) {
    match el {
        0 => d.fmt_offset_bg = v,
        1 => d.fmt_data_bg = v,
        2 => d.fmt_data_odd_bg = v,
        3 => d.fmt_modified_bg = v,
        _ => d.fmt_sel_bg = v,
    }
}
fn elem_attrs(d: &crate::settings::Settings, el: usize) -> (bool, bool, bool) {
    match el {
        0 => (d.fmt_offset_bold, d.fmt_offset_italic, d.fmt_offset_underline),
        1 => (d.fmt_data_bold, d.fmt_data_italic, d.fmt_data_underline),
        2 => (d.fmt_data_odd_bold, d.fmt_data_odd_italic, d.fmt_data_odd_underline),
        3 => (d.fmt_modified_bold, d.fmt_modified_italic, d.fmt_modified_underline),
        _ => (false, false, false),
    }
}
fn set_elem_attr(d: &mut crate::settings::Settings, el: usize, which: u8, v: bool) {
    match (el, which) {
        (0, 0) => d.fmt_offset_bold = v,
        (0, 1) => d.fmt_offset_italic = v,
        (0, 2) => d.fmt_offset_underline = v,
        (1, 0) => d.fmt_data_bold = v,
        (1, 1) => d.fmt_data_italic = v,
        (1, 2) => d.fmt_data_underline = v,
        (2, 0) => d.fmt_data_odd_bold = v,
        (2, 1) => d.fmt_data_odd_italic = v,
        (2, 2) => d.fmt_data_odd_underline = v,
        (3, 0) => d.fmt_modified_bold = v,
        (3, 1) => d.fmt_modified_italic = v,
        (3, 2) => d.fmt_modified_underline = v,
        _ => {}
    }
}

fn choose_color(parent: HWND, initial: [u8; 4]) -> Option<[u8; 4]> {
    unsafe {
        let mut cust = [0u32; 16];
        let mut cc = CHOOSECOLORW {
            lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
            hwndOwner: parent,
            hInstance: 0 as HINSTANCE,
            rgbResult: crate::hexview::rgb(initial[0] as u32, initial[1] as u32, initial[2] as u32),
            lpCustColors: cust.as_mut_ptr(),
            Flags: 0x1, // CC_RGBINIT
            lCustData: 0,
            lpfnHook: None,
            lpTemplateName: std::ptr::null(),
        };
        if ChooseColorW(&mut cc) != 0 {
            let c = cc.rgbResult;
            Some([(c & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8, 255])
        } else {
            None
        }
    }
}

pub struct OptionsState {
    pub draft: crate::settings::Settings,
    page: usize,
    fmt_element: usize,
    insp_work: Vec<String>,
    insp_sel: Option<usize>,
    preview_hwnd: HWND,
}

impl OptionsState {
    fn show_page(&mut self, b: &Builder, page: usize) {
        self.page = page;
        unsafe {
            SendMessageW(b.get(OPT_TAB), TCM_SETCURSEL, page, 0);
        }
        for p in 0..5 {
            for &id in OPT_PAGES[p] {
                b.show(id, p == page);
            }
        }
    }

    fn push_preview(&self, b: &Builder) {
        if self.preview_hwnd.is_null() {
            return;
        }
        let boxed = Box::new(PreviewState::new(self.draft.clone(), b.dpi));
        unsafe {
            SendMessageW(self.preview_hwnd, WM_PREVIEW_UPDATE, 0, Box::into_raw(boxed) as isize);
        }
    }

    fn refresh_fmt(&mut self, b: &Builder) {
        let el = self.fmt_element;
        let fg = elem_fg(&self.draft, el);
        let fg_idx = COLOR_PALETTE.iter().position(|(_, c)| *c == [fg[0], fg[1], fg[2]]).unwrap_or(COLOR_PALETTE.len());
        set_combo_sel(b.get(OPT_FG), fg_idx as i32);
        let bg = elem_bg(&self.draft, el);
        let bg_idx = if bg[3] == 0 {
            0usize
        } else {
            COLOR_PALETTE.iter().position(|(_, c)| *c == [bg[0], bg[1], bg[2]]).map(|i| i + 1).unwrap_or(COLOR_PALETTE.len() + 1)
        };
        set_combo_sel(b.get(OPT_BG), bg_idx as i32);
        let (bold, italic, under) = elem_attrs(&self.draft, el);
        set_checked(b.get(OPT_BOLD), bold);
        set_checked(b.get(OPT_ITALIC), italic);
        set_checked(b.get(OPT_UNDER), under);
        let attrs_on = el < 4;
        b.enable(OPT_BOLD, attrs_on);
        b.enable(OPT_ITALIC, attrs_on);
        b.enable(OPT_UNDER, attrs_on);
        self.push_preview(b);
    }

    fn font_desc(&self) -> String {
        let fam = if self.draft.font_family.trim().is_empty() { "Consolas".to_string() } else { self.draft.font_family.clone() };
        let pt = if self.draft.font_size >= 1.0 { self.draft.font_size.round() as i32 } else { 9 };
        format!("{fam}, {pt}pt")
    }

    fn rebuild_insp_list(&mut self, b: &Builder) {
        unsafe {
            let lv = b.get(OPT_INSP_LIST);
            SendMessageW(lv, LVM_DELETEALLITEMS, 0, 0);
            for (i, canonical) in self.insp_work.iter().enumerate() {
                let disp = self
                    .draft
                    .inspector_renames
                    .iter()
                    .find(|(k, _)| k == canonical)
                    .map(|(_, v)| v.clone())
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| canonical.clone());
                crate::lv_add_row(lv, i, &[canonical.clone(), disp]);
                let checked = !self.draft.inspector_hidden.iter().any(|h| h == canonical);
                let mut item = LVITEMW {
                    mask: LVIF_STATE,
                    iItem: i as i32,
                    iSubItem: 0,
                    state: (if checked { 2 } else { 1 }) << 12,
                    stateMask: LVIS_STATEIMAGEMASK,
                    pszText: std::ptr::null_mut(),
                    cchTextMax: 0,
                    iImage: 0,
                    lParam: 0,
                    iIndent: 0,
                    iGroupId: 0,
                    cColumns: 0,
                    puColumns: std::ptr::null_mut(),
                    piColFmt: std::ptr::null_mut(),
                    iGroup: 0,
                };
                SendMessageW(lv, LVM_SETITEMSTATE, i, &mut item as *mut _ as isize);
            }
            if let Some(sel) = self.insp_sel {
                if sel < self.insp_work.len() {
                    SendMessageW(lv, LVM_SETITEMSTATE, sel, &mut LVITEMW {
                        mask: LVIF_STATE,
                        iItem: sel as i32,
                        iSubItem: 0,
                        state: LVIS_SELECTED,
                        stateMask: LVIS_SELECTED,
                        pszText: std::ptr::null_mut(),
                        cchTextMax: 0,
                        iImage: 0,
                        lParam: 0,
                        iIndent: 0,
                        iGroupId: 0,
                        cColumns: 0,
                        puColumns: std::ptr::null_mut(),
                        piColFmt: std::ptr::null_mut(),
                        iGroup: 0,
                    } as *mut _ as isize);
                }
            }
        }
        self.refresh_insp_buttons(b);
    }

    fn refresh_insp_buttons(&self, b: &Builder) {
        let (up_on, down_on) = match self.insp_sel {
            Some(i) => (i > 0, i + 1 < self.insp_work.len()),
            None => (false, false),
        };
        b.enable(OPT_INSP_UP, up_on);
        b.enable(OPT_INSP_DOWN, down_on);
        b.enable(OPT_INSP_RENAME, self.insp_sel.is_some());
    }

    fn read_all(&mut self, b: &Builder) {
        let d = &mut self.draft;
        d.explorer_open = is_checked(b.get(OPT_EXPL_OPEN));
        d.explorer_readonly = is_checked(b.get(OPT_EXPL_RO));
        d.theme = ["default", "light", "dark"].get(combo_sel(b.get(OPT_THEME)).max(0) as usize).unwrap_or(&"default").to_string();
        d.open_maximized = is_checked(b.get(OPT_MAX));
        d.parallel_instances = is_checked(b.get(OPT_PARALLEL));
        d.create_backup = is_checked(b.get(OPT_BACKUP));
        d.open_disks_readonly = is_checked(b.get(OPT_DISKRO));
        d.warn_disk_write = is_checked(b.get(OPT_WARNDISK));
        d.ask_on_size_change = is_checked(b.get(OPT_ASKSIZE));
        d.notify_clipboard_filtered = is_checked(b.get(OPT_NOTCLIP));
        d.notify_text_filtered = is_checked(b.get(OPT_NOTTEXT));
        d.config_mode = if is_checked(b.get(OPT_CFG0 + 2)) {
            "reset".into()
        } else if is_checked(b.get(OPT_CFG0 + 1)) {
            "preserve_readonly".into()
        } else {
            "preserve".into()
        };
        // View
        d.adapt_width = is_checked(b.get(OPT_ADAPT));
        d.show_inspector = is_checked(b.get(OPT_SHOWINSP));
        d.show_results = is_checked(b.get(OPT_SHOWRES));
        if let Ok(n) = text_of(b.get(OPT_BPR)).trim().parse::<usize>() {
            if (1..=4096).contains(&n) {
                d.bytes_per_row = n;
            }
        }
        d.visible_columns = match combo_sel(b.get(OPT_VISCOL)) {
            1 => crate::settings::VisibleColumns::HexOnly,
            2 => crate::settings::VisibleColumns::TextOnly,
            _ => crate::settings::VisibleColumns::Both,
        };
        let groups = [1usize, 2, 4, 8, 16];
        if let Some(i) = (0..5).find(|&i| is_checked(b.get(OPT_GROUP0 + i as i32))) {
            d.byte_group = groups[i];
        }
        if let Some(i) = (0..4).find(|&i| is_checked(b.get(OPT_ENC0 + i as i32))) {
            d.charset = hhd_core::encoding::TextCharset::ALL[i];
        }
        if let Some(i) = (0..3).find(|&i| is_checked(b.get(OPT_BASE0 + i as i32))) {
            d.offset_base = [hhd_core::document::OffsetBase::Hex, hhd_core::document::OffsetBase::Decimal, hhd_core::document::OffsetBase::Octal][i];
        }
        d.hex_upper = is_checked(b.get(OPT_CASE0));
        // Format (font file path edit)
        d.font_path = text_of(b.get(OPT_FONT_PATH));
        // Export
        let parse_usize = |id: i32, lo: usize, hi: usize, cur: usize| -> usize {
            text_of(b.get(id)).trim().parse::<usize>().ok().filter(|n| (lo..=hi).contains(n)).unwrap_or(cur)
        };
        d.export_src_bytes = parse_usize(OPT_SRC_BYTES, 1, 4096, d.export_src_bytes);
        d.export_src_chars = parse_usize(OPT_SRC_CHARS, 1, 100_000, d.export_src_chars);
        d.export_srecord_bpl = parse_usize(OPT_SREC, 1, 250, d.export_srecord_bpl);
        d.export_intel_bpl = parse_usize(OPT_INTEL, 1, 255, d.export_intel_bpl);
        d.export_src_chars_mode = is_checked(b.get(OPT_SRC_RAD_CHARS));
        // Inspector order is tracked live in insp_work
        d.inspector_order = self.insp_work.clone();
    }
}

impl DialogHandler for OptionsState {
    fn on_init(&mut self, b: &Builder) {
        self.show_page(b, 0);
        self.refresh_fmt(b);
        self.rebuild_insp_list(b);
    }
    fn command(&mut self, b: &Builder, id: i32, code: u32) -> Option<i32> {
        match id {
            IDOK => {
                self.read_all(b);
                Some(IDOK)
            }
            IDCANCEL => Some(IDCANCEL),
            OPT_ELEM if code == 1 => {
                // LBN_SELCHANGE
                let sel = unsafe { SendMessageW(b.get(OPT_ELEM), 0x188, 0, 0) }; // LB_GETCURSEL
                if sel >= 0 {
                    self.fmt_element = sel as usize;
                    self.refresh_fmt(b);
                }
                None
            }
            OPT_FG if code == 1 || code == 9 => {
                let idx = combo_sel(b.get(OPT_FG));
                if idx == COLOR_PALETTE.len() as i32 {
                    let cur = elem_fg(&self.draft, self.fmt_element);
                    if let Some(c) = choose_color(b.hwnd, cur) {
                        set_elem_fg(&mut self.draft, self.fmt_element, c);
                    }
                } else if let Some((_, c)) = COLOR_PALETTE.get(idx.max(0) as usize) {
                    set_elem_fg(&mut self.draft, self.fmt_element, [c[0], c[1], c[2], 255]);
                }
                self.refresh_fmt(b);
                None
            }
            OPT_BG if code == 1 || code == 9 => {
                let idx = combo_sel(b.get(OPT_BG));
                if idx == 0 {
                    set_elem_bg(&mut self.draft, self.fmt_element, [0, 0, 0, 0]);
                } else if idx == COLOR_PALETTE.len() as i32 + 1 {
                    let cur = elem_bg(&self.draft, self.fmt_element);
                    let init = if cur[3] == 0 { [255, 255, 255, 255] } else { cur };
                    if let Some(c) = choose_color(b.hwnd, init) {
                        set_elem_bg(&mut self.draft, self.fmt_element, c);
                    }
                } else if let Some((_, c)) = COLOR_PALETTE.get((idx.max(1) - 1) as usize) {
                    set_elem_bg(&mut self.draft, self.fmt_element, [c[0], c[1], c[2], 255]);
                }
                self.refresh_fmt(b);
                None
            }
            OPT_BOLD => {
                set_elem_attr(&mut self.draft, self.fmt_element, 0, is_checked(b.get(OPT_BOLD)));
                self.push_preview(b);
                None
            }
            OPT_ITALIC => {
                set_elem_attr(&mut self.draft, self.fmt_element, 1, is_checked(b.get(OPT_ITALIC)));
                self.push_preview(b);
                None
            }
            OPT_UNDER => {
                set_elem_attr(&mut self.draft, self.fmt_element, 2, is_checked(b.get(OPT_UNDER)));
                self.push_preview(b);
                None
            }
            OPT_FONT_CHOOSE => {
                self.choose_font(b);
                None
            }
            OPT_FONT_PATH_BTN => {
                if let Some(paths) = crate::actions::open_filename(b.hwnd, "Font file (TTF/OTF)", "Font files (*.ttf;*.otf)\0*.ttf;*.otf\0All files (*.*)\0*.*\0", false) {
                    if let Some(p) = paths.into_iter().next() {
                        let s = p.display().to_string();
                        set_text(b.get(OPT_FONT_PATH), &s);
                        self.draft.font_path = s;
                    }
                }
                None
            }
            OPT_CUSTOMIZE => {
                info_box(
                    b.hwnd,
                    "Explorer context-menu",
                    "The \u{201C}Open with HHD\u{201D} commands are stored as shell verbs under\nHKCU\\Software\\Classes\\*\\shell (applied when you click OK).\nOn Windows 11 they appear under \u{201C}Show more options\u{201D} in the context menu; use Windows Settings to customize which shell extensions are shown.",
                );
                None
            }
            OPT_ADAPT => {
                let on = is_checked(b.get(OPT_ADAPT));
                b.enable(OPT_BPR, !on);
                None
            }
            OPT_INSP_UP => {
                if let Some(i) = self.insp_sel {
                    if i > 0 {
                        self.insp_work.swap(i - 1, i);
                        self.insp_sel = Some(i - 1);
                        self.draft.inspector_order = self.insp_work.clone();
                        self.rebuild_insp_list(b);
                    }
                }
                None
            }
            OPT_INSP_DOWN => {
                if let Some(i) = self.insp_sel {
                    if i + 1 < self.insp_work.len() {
                        self.insp_work.swap(i, i + 1);
                        self.insp_sel = Some(i + 1);
                        self.draft.inspector_order = self.insp_work.clone();
                        self.rebuild_insp_list(b);
                    }
                }
                None
            }
            OPT_INSP_RENAME => {
                if let Some(i) = self.insp_sel {
                    if let Some(canonical) = self.insp_work.get(i).cloned() {
                        let current = self
                            .draft
                            .inspector_renames
                            .iter()
                            .find(|(k, _)| k == &canonical)
                            .map(|(_, v)| v.clone())
                            .unwrap_or_else(|| canonical.clone());
                        if let Some(new_name) = rename_dialog(b.hwnd, &current) {
                            self.draft.inspector_renames.retain(|(k, _)| k != &canonical);
                            if !new_name.trim().is_empty() && new_name != canonical {
                                self.draft.inspector_renames.push((canonical, new_name));
                            }
                            self.rebuild_insp_list(b);
                        }
                    }
                }
                None
            }
            OPT_INSP_RESET => {
                self.draft.inspector_hidden.clear();
                self.draft.inspector_order.clear();
                self.draft.inspector_renames.clear();
                self.insp_work = crate::inspector_type_labels();
                self.insp_sel = None;
                self.rebuild_insp_list(b);
                None
            }
            _ => None,
        }
    }
    fn notify(&mut self, b: &Builder, hdr: &NMHDR) {
        if hdr.idFrom == OPT_TAB as usize && hdr.code == TCN_SELCHANGE {
            let page = unsafe { SendMessageW(b.get(OPT_TAB), TCM_GETCURSEL, 0, 0) } as usize;
            self.show_page(b, page.min(4));
            return;
        }
        if hdr.idFrom == OPT_INSP_LIST as usize && hdr.code == LVN_ITEMCHANGED {
            let nl = unsafe { &*(hdr as *const NMHDR as *const NMLISTVIEW) };
            let i = nl.iItem.max(0) as usize;
            // Sync visibility from the item's actual checkbox state
            // (LVM_GETITEMSTATE) — uChanged bits proved unreliable.
            if let Some(canonical) = self.insp_work.get(i).cloned() {
                let st = unsafe { SendMessageW(b.get(OPT_INSP_LIST), 0x102C, i, LVIS_STATEIMAGEMASK as isize) };
                let checked = ((st >> 12) & 0xF) == 2;
                if checked {
                    self.draft.inspector_hidden.retain(|h| h != &canonical);
                } else if !self.draft.inspector_hidden.contains(&canonical) {
                    self.draft.inspector_hidden.push(canonical);
                }
            }
            if nl.uNewState & LVIS_SELECTED != 0 {
                self.insp_sel = Some(i);
                self.refresh_insp_buttons(b);
            }
        }
    }
    fn draw_item(&mut self, b: &Builder, dis: &DRAWITEMSTRUCT) -> bool {
        unsafe {
            let id = dis.CtlID as i32;
            let hdc = dis.hDC;
            let rc = &dis.rcItem;
            if dis.CtlType == ODT_COMBOBOX && (id == OPT_FG || id == OPT_BG) {
                let hwnd_item = dis.hwndItem;
                let mut idx = dis.itemID as i32;
                if idx < 0 {
                    idx = combo_sel(hwnd_item);
                }
                // Text from the palette index (CB_GETLBTEXT during
                // WM_DRAWITEM proved unreliable here).
                let text: String = if id == OPT_FG {
                    if idx == COLOR_PALETTE.len() as i32 {
                        "Custom...".to_string()
                    } else {
                        COLOR_PALETTE.get(idx.max(0) as usize).map(|(n, _)| n.to_string()).unwrap_or_default()
                    }
                } else if idx == 0 {
                    "Window Background".to_string()
                } else if idx == COLOR_PALETTE.len() as i32 + 1 {
                    "Custom...".to_string()
                } else {
                    COLOR_PALETTE.get((idx.max(1) - 1) as usize).map(|(n, _)| n.to_string()).unwrap_or_default()
                };
                let selected = (dis.itemState & ODS_SELECTED) != 0;
                // background
                let bgc = if selected { GetSysColor(COLOR_HIGHLIGHT) } else { 0xFFFFFF };
                let brush = CreateSolidBrush(bgc);
                let mut r2 = *rc;
                FillRect(hdc, &mut r2, brush);
                DeleteObject(brush as HGDIOBJ);
                // swatch colour for this item
                let (swatch, is_none) = if id == OPT_FG {
                    if idx == COLOR_PALETTE.len() as i32 {
                        let c = elem_fg(&self.draft, self.fmt_element);
                        (crate::hexview::rgb(c[0] as u32, c[1] as u32, c[2] as u32), false)
                    } else if let Some((_, c)) = COLOR_PALETTE.get(idx.max(0) as usize) {
                        (crate::hexview::rgb(c[0] as u32, c[1] as u32, c[2] as u32), false)
                    } else {
                        (0xFFFFFF, false)
                    }
                } else if idx == 0 {
                    (0xFFFFFF, true)
                } else if idx == COLOR_PALETTE.len() as i32 + 1 {
                    let c = elem_bg(&self.draft, self.fmt_element);
                    if c[3] == 0 { (0xFFFFFF, true) } else { (crate::hexview::rgb(c[0] as u32, c[1] as u32, c[2] as u32), false) }
                } else if let Some((_, c)) = COLOR_PALETTE.get((idx.max(1) - 1) as usize) {
                    (crate::hexview::rgb(c[0] as u32, c[1] as u32, c[2] as u32), false)
                } else {
                    (0xFFFFFF, true)
                };
                let cy = (rc.top + rc.bottom) / 2;
                let sh = ((rc.bottom - rc.top) * 2 / 3).max(6);
                let sw = RECT { left: rc.left + 3, top: cy - sh / 2, right: rc.left + 3 + sh, bottom: cy + sh / 2 };
                let sb = CreateSolidBrush(swatch);
                let mut sw2 = sw;
                FillRect(hdc, &mut sw2, sb);
                DeleteObject(sb as HGDIOBJ);
                // swatch border
                let gp = CreatePen(PS_SOLID, 1, crate::hexview::rgb(120, 120, 120));
                let ogp = SelectObject(hdc, gp as HGDIOBJ);
                let nb = GetStockObject(NULL_BRUSH);
                let onb = SelectObject(hdc, nb);
                Rectangle(hdc, sw.left, sw.top, sw.right, sw.bottom);
                if is_none {
                    MoveToEx(hdc, sw.left + 1, sw.bottom - 1, std::ptr::null_mut());
                    LineTo(hdc, sw.right - 1, sw.top + 1);
                }
                SelectObject(hdc, onb);
                SelectObject(hdc, ogp);
                DeleteObject(gp as HGDIOBJ);
                // text (vertically centred in the item rect)
                let old_font = if !b.font.is_null() {
                    SelectObject(hdc, b.font as HGDIOBJ)
                } else {
                    0 as HGDIOBJ
                };
                SetBkMode(hdc, TRANSPARENT as i32);
                SetTextColor(hdc, if selected { 0xFFFFFF } else { 0 });
                let tw = wide(&text);
                let mut trc = RECT { left: sw.right + 6, top: rc.top, right: (rc.right - 4).max(sw.right + 6), bottom: rc.bottom };
                DrawTextW(hdc, tw.as_ptr(), tw.len() as i32 - 1, &mut trc, 0x00000004 | 0x00000020 | 0x00008000 | 0x00000800);
                // DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX
                if !old_font.is_null() {
                    SelectObject(hdc, old_font);
                }
                return true;
            }
            if dis.CtlType == ODT_BUTTON && (id == OPT_INSP_UP || id == OPT_INSP_DOWN) {
                let disabled = (dis.itemState & ODS_DISABLED) != 0;
                let pressed = (dis.itemState & ODS_SELECTED) != 0;
                let bgc = if pressed { GetSysColor(COLOR_BTNFACE) } else { GetSysColor(COLOR_BTNFACE) };
                let brush = CreateSolidBrush(bgc);
                let mut r2 = *rc;
                FillRect(hdc, &mut r2, brush);
                DeleteObject(brush as HGDIOBJ);
                let cx = (rc.left + rc.right) / 2;
                let cy = (rc.top + rc.bottom) / 2;
                let inset = 3;
                let circ = CreateSolidBrush(if disabled { crate::hexview::rgb(170, 170, 170) } else { crate::hexview::rgb(46, 160, 67) });
                let ocirc = SelectObject(hdc, circ as HGDIOBJ);
                Ellipse(hdc, rc.left + inset, rc.top + inset, rc.right - inset, rc.bottom - inset);
                SelectObject(hdc, ocirc);
                DeleteObject(circ as HGDIOBJ);
                let wb = CreateSolidBrush(0xFFFFFF);
                let owb = SelectObject(hdc, wb as HGDIOBJ);
                let w = (((rc.right - rc.left) as f32) * 0.28) as i32;
                let hh = (((rc.bottom - rc.top) as f32) * 0.22) as i32;
                let tri = if id == OPT_INSP_UP {
                    [
                        POINT { x: cx - w, y: cy + hh },
                        POINT { x: cx + w, y: cy + hh },
                        POINT { x: cx, y: cy - hh },
                    ]
                } else {
                    [
                        POINT { x: cx - w, y: cy - hh },
                        POINT { x: cx + w, y: cy - hh },
                        POINT { x: cx, y: cy + hh },
                    ]
                };
                Polygon(hdc, tri.as_ptr(), 3);
                SelectObject(hdc, owb);
                DeleteObject(wb as HGDIOBJ);
                return true;
            }
            false
        }
    }
}

impl OptionsState {
    fn choose_font(&mut self, b: &Builder) {
        unsafe {
            let dpi = b.dpi.max(96) as i32;
            let height_px = if self.draft.font_size >= 1.0 {
                ((self.draft.font_size * dpi as f32 / 72.0).round() as i32).max(6)
            } else {
                (9 * dpi / 72).max(8)
            };
            let fam = if self.draft.font_family.trim().is_empty() { "Consolas".to_string() } else { self.draft.font_family.clone() };
            let mut lf = LOGFONTW {
                lfHeight: -height_px,
                lfWidth: 0,
                lfEscapement: 0,
                lfOrientation: 0,
                lfWeight: FW_NORMAL as i32,
                lfItalic: 0,
                lfUnderline: 0,
                lfStrikeOut: 0,
                lfCharSet: DEFAULT_CHARSET as u8,
                lfOutPrecision: OUT_DEFAULT_PRECIS as u8,
                lfClipPrecision: CLIP_DEFAULT_PRECIS as u8,
                lfQuality: CLEARTYPE_QUALITY as u8,
                lfPitchAndFamily: (FIXED_PITCH as u32 & 0xFF) as u8,
                lfFaceName: [0u16; 32],
            };
            for (i, u) in fam.encode_utf16().take(31).enumerate() {
                lf.lfFaceName[i] = u;
            }
            let mut cf = CHOOSEFONTW {
                lStructSize: std::mem::size_of::<CHOOSEFONTW>() as u32,
                hwndOwner: b.hwnd,
                hDC: 0 as HDC,
                lpLogFont: &mut lf,
                iPointSize: 0,
                Flags: 0x1041, // CF_INITTOLOGFONTSTRUCT | CF_SCREENFONTS | CF_FORCEFONTEXIST
                rgbColors: 0,
                lCustData: 0,
                lpfnHook: None,
                lpTemplateName: std::ptr::null(),
                hInstance: 0 as HINSTANCE,
                lpszStyle: std::ptr::null_mut(),
                nFontType: 0,
                ___MISSING_ALIGNMENT__: 0,
                nSizeMin: 0,
                nSizeMax: 0,
            };
            if ChooseFontW(&mut cf) != 0 {
                let end = lf.lfFaceName.iter().position(|&c| c == 0).unwrap_or(32);
                let name = String::from_utf16_lossy(&lf.lfFaceName[..end]);
                if !name.trim().is_empty() {
                    self.draft.font_family = name;
                }
                if cf.iPointSize > 0 {
                    self.draft.font_size = cf.iPointSize as f32 / 10.0;
                }
                self.draft.font_path.clear();
                set_text(b.get(OPT_FONT_PATH), "");
                let desc = self.font_desc();
                set_text(b.get(OPT_FONTLABEL), &desc);
                self.push_preview(b);
            }
        }
    }
}

struct RenameState {
    text: String,
}

impl DialogHandler for RenameState {
    fn command(&mut self, b: &Builder, id: i32, _c: u32) -> Option<i32> {
        if id == IDOK {
            self.text = text_of(b.get(10));
            Some(IDOK)
        } else {
            None
        }
    }
}

fn rename_dialog(parent: HWND, initial: &str) -> Option<String> {
    let st = RenameState { text: initial.to_string() };
    let init = initial.to_string();
    let (st, res) = run(parent, "Rename data type", 300, 126, st, move |b: &Builder, _s: &mut RenameState| {
        b.label("Display name:", 12, 10, 200, 18);
        let e = b.edit(10, &init, 12, 32, 276, 22);
        unsafe {
            SendMessageW(e, EM_SETSEL, 0, -1);
            SetFocus(e);
        }
        b.def_button(IDOK, "OK", 124, 86, 76, 26);
        b.button(IDCANCEL, "Cancel", 208, 86, 76, 26);
    });
    if res != IDOK {
        return None;
    }
    Some(st.text)
}

pub fn options_dialog(parent: HWND, draft: &crate::settings::Settings) -> Option<crate::settings::Settings> {
    use hhd_core::document::OffsetBase;
    use hhd_core::encoding::TextCharset;
    ensure_preview_class();
    let labels = crate::inspector_type_labels();
    let mut insp_work: Vec<String> = draft
        .inspector_order
        .iter()
        .filter(|l| labels.contains(l))
        .cloned()
        .collect();
    for l in &labels {
        if !insp_work.contains(l) {
            insp_work.push(l.clone());
        }
    }
    let st = OptionsState {
        draft: draft.clone(),
        page: 0,
        fmt_element: 0,
        insp_work,
        insp_sel: None,
        preview_hwnd: 0 as HWND,
    };
    let d = draft.clone();
    let theme_sel = ["default", "light", "dark"].iter().position(|t| *t == d.theme).unwrap_or(0) as i32;
    let vis_sel = match d.visible_columns {
        crate::settings::VisibleColumns::Both => 0,
        crate::settings::VisibleColumns::HexOnly => 1,
        crate::settings::VisibleColumns::TextOnly => 2,
    };
    let base_sel = match d.offset_base {
        OffsetBase::Hex => 0,
        OffsetBase::Decimal => 1,
        OffsetBase::Octal => 2,
    };
    let enc_sel = TextCharset::ALL.iter().position(|c| *c == d.charset).unwrap_or(0) as i32;
    let group_sel = [1usize, 2, 4, 8, 16].iter().position(|&x| x == d.byte_group).unwrap_or(0);
    let cfg_sel = match d.config_mode.as_str() {
        "preserve_readonly" => 1,
        "reset" => 2,
        _ => 0,
    };
    let cs_labels: Vec<&str> = TextCharset::ALL.iter().map(|c| c.label()).collect();
    let mut fg_items: Vec<&str> = COLOR_PALETTE.iter().map(|(n, _)| *n).collect();
    fg_items.push("Custom...");
    let mut bg_items: Vec<&str> = vec!["Window Background"];
    bg_items.extend(COLOR_PALETTE.iter().map(|(n, _)| *n));
    bg_items.push("Custom...");
    let bpr_text = d.bytes_per_row.to_string();
    let src_bytes_text = d.export_src_bytes.to_string();
    let src_chars_text = d.export_src_chars.to_string();
    let srec_text = d.export_srecord_bpl.to_string();
    let intel_text = d.export_intel_bpl.to_string();
    let font_path_text = d.font_path.clone();
    let font_desc = {
        let fam = if d.font_family.trim().is_empty() { "Consolas".to_string() } else { d.font_family.clone() };
        let pt = if d.font_size >= 1.0 { d.font_size.round() as i32 } else { 9 };
        format!("{fam}, {pt}pt")
    };
    let (st, res) = run_metrics(parent, "Options", 560, 580, 89, 97, st, move |b: &Builder, s: &mut OptionsState| {
        b.tab_control(OPT_TAB, &["General", "Format", "View", "Data inspector", "Export"], 12, 8, 536, 32);
        // ---- General ----
        b.groupbox_id(150, "Integration into Explorer context-menu", 12, 48, 536, 84);
        b.checkbox(OPT_EXPL_OPEN, "Open with HHD", 24, 68, 220, 20, d.explorer_open);
        b.checkbox(OPT_EXPL_RO, "Open with HHD (readonly)", 290, 68, 230, 20, d.explorer_readonly);
        b.button(OPT_CUSTOMIZE, "Customize Explorer context-menu", 24, 94, 512, 24);
        b.groupbox_id(151, "Misc", 12, 140, 536, 118);
        b.label_id(155, "Theme:", 24, 158, 120, 18);
        b.combo(OPT_THEME, &["Default", "Light", "Dark"], theme_sel, 24, 178, 512, 24);
        b.checkbox(OPT_MAX, "Open first editor window maximized", 24, 208, 360, 20, d.open_maximized);
        b.checkbox(OPT_PARALLEL, "Runnable in parallel (multiple instances)", 24, 230, 420, 20, d.parallel_instances);
        b.groupbox_id(152, "Security", 12, 266, 536, 62);
        b.checkbox(OPT_BACKUP, "Create backups (BAK files)", 24, 284, 340, 20, d.create_backup);
        b.checkbox(OPT_DISKRO, "Open disks as readonly by default", 24, 306, 360, 20, d.open_disks_readonly);
        b.groupbox_id(153, "Notifications", 12, 336, 536, 104);
        b.checkbox(OPT_WARNDISK, "Warning when opening a disk with write access", 24, 356, 460, 18, d.warn_disk_write);
        b.checkbox(OPT_ASKSIZE, "Confirm file size changes", 24, 376, 300, 18, d.ask_on_size_change);
        b.checkbox(OPT_NOTCLIP, "Notify when text copied to clipboard was filtered", 24, 396, 480, 18, d.notify_clipboard_filtered);
        b.checkbox(OPT_NOTTEXT, "Notify when characters of a text selection were filtered", 24, 416, 500, 18, d.notify_text_filtered);
        b.groupbox_id(154, "Configuration changes (after quitting)", 12, 448, 536, 82);
        b.radio(OPT_CFG0, "Preserve", 24, 468, 200, 20, true, cfg_sel == 0);
        b.radio(OPT_CFG0 + 1, "Preserve, then make configuration readonly", 24, 488, 420, 20, false, cfg_sel == 1);
        b.radio(OPT_CFG0 + 2, "Discard (= configuration is readonly)", 24, 508, 420, 20, false, cfg_sel == 2);
        // ---- Format ----
        b.label_id(230, "Element:", 12, 48, 120, 18);
        let elem = b.listbox(OPT_ELEM, 12, 68, 170, 104);
        unsafe {
            for it in ["Offsets and header", "Hex & text", "Hex (odd columns)", "Modified data", "Selection"] {
                let wbuf = wide(it);
                SendMessageW(elem, LB_ADDSTRING, 0, wbuf.as_ptr() as isize);
            }
            SendMessageW(elem, LB_SETCURSEL, 0, 0);
        }
        b.label_id(231, "Foreground color:", 196, 48, 160, 18);
        b.owner_combo(OPT_FG, &fg_items, 0, 196, 68, 200, 24);
        b.label_id(232, "Background color:", 196, 100, 160, 18);
        b.owner_combo(OPT_BG, &bg_items, 0, 196, 120, 200, 24);
        b.groupbox_id(233, "Text attributes", 412, 48, 136, 104);
        b.checkbox(OPT_BOLD, "Bold", 424, 68, 110, 20, false);
        b.checkbox(OPT_ITALIC, "Italic", 424, 90, 110, 20, false);
        b.checkbox(OPT_UNDER, "Underlined", 424, 112, 120, 20, false);
        let prev = b.create("HHDFmtPreview", "", 0, 12, 188, 536, 124, OPT_PREVIEW);
        s.preview_hwnd = prev;
        b.groupbox_id(234, "Font", 12, 324, 536, 124);
        let fl = b.create("STATIC", &font_desc, 0x00000001, 12, 348, 536, 20, OPT_FONTLABEL); // SS_CENTER
        let _ = fl;
        b.button(OPT_FONT_CHOOSE, "Choose...", 232, 376, 96, 26);
        b.label_id(235, "Font file:", 24, 412, 80, 20);
        b.edit(OPT_FONT_PATH, &font_path_text, 110, 410, 330, 22);
        b.button(OPT_FONT_PATH_BTN, "...", 448, 410, 36, 22);
        // ---- View ----
        b.groupbox_id(350, "Layout", 12, 48, 536, 208);
        b.checkbox(OPT_ADAPT, "Fit to window width", 24, 68, 220, 20, d.adapt_width);
        b.checkbox(OPT_SHOWINSP, "Show Data inspector", 260, 68, 200, 20, d.show_inspector);
        b.checkbox(OPT_SHOWRES, "Show Results pane", 24, 92, 220, 20, d.show_results);
        b.label_id(351, "Bytes per row:", 24, 122, 120, 18);
        b.combo_edit(OPT_BPR, &bpr_text, 24, 142, 180, 24);
        b.label_id(352, "Visible columns:", 230, 122, 140, 18);
        b.combo(OPT_VISCOL, &["Hex and text", "Hex only", "Text only"], vis_sel, 230, 142, 180, 24);
        b.groupbox_id(353, "Byte group size", 424, 104, 124, 140);
        for i in 0..5 {
            let vals = ["1 byte", "2 bytes", "4 bytes", "8 bytes", "16 bytes"];
            b.radio(OPT_GROUP0 + i as i32, vals[i], 438, 126 + i as i32 * 22, 100, 20, i == 0, group_sel == i);
        }
        b.groupbox_id(354, "Text encoding", 12, 268, 264, 118);
        for i in 0..4 {
            b.radio(OPT_ENC0 + i as i32, cs_labels[i], 24, 290 + i as i32 * 22, 220, 20, i == 0, enc_sel == i as i32);
        }
        b.groupbox_id(355, "Offset base", 288, 268, 260, 118);
        for (i, lab) in ["hexadecimal (16)", "decimal (10)", "octal (8)"].iter().enumerate() {
            b.radio(OPT_BASE0 + i as i32, lab, 300, 290 + i as i32 * 22, 220, 20, i == 0, base_sel == i);
        }
        b.groupbox_id(356, "Hexadecimal numbers capitalization", 12, 398, 536, 88);
        b.radio(OPT_CASE0, "Upper case (ABCDEF)", 24, 420, 240, 20, true, d.hex_upper);
        b.radio(OPT_CASE0 + 1, "Lower case (abcdef)", 24, 442, 240, 20, false, !d.hex_upper);
        // ---- Data inspector ----
        b.groupbox_id(410, "Available data types", 12, 48, 536, 340);
        let lv = b.listview(OPT_INSP_LIST, 24, 68, 440, 260);
        unsafe {
            // LVM_SETEXTENDEDLISTVIEWSTYLE (0x1036), mask = LVS_EX_CHECKBOXES
            // (0x4) | LVS_EX_FULLROWSELECT (0x20), set both bits.
            SendMessageW(lv, 0x1036, 0x24, 0x24);
        }
        crate::lv_set_columns(lv, &[("Type", b.s(210)), ("Display name", b.s(220))]);
        b.create("BUTTON", "", 0x0000000B | WS_TABSTOP, 496, 86, 36, 36, OPT_INSP_UP);
        b.create("BUTTON", "", 0x0000000B | WS_TABSTOP, 496, 130, 36, 36, OPT_INSP_DOWN);
        b.button(OPT_INSP_RENAME, "Rename...", 340, 338, 88, 26);
        b.button(OPT_INSP_RESET, "Reset", 438, 338, 90, 26);
        // ---- Export ----
        b.groupbox_id(501, "Source code", 12, 48, 536, 150);
        b.label_id(502, "Bytes per line:", 24, 70, 200, 18);
        b.edit(OPT_SRC_BYTES, &src_bytes_text, 24, 92, 300, 24);
        b.label_id(507, "Characters per line:", 24, 126, 200, 18);
        b.edit(OPT_SRC_CHARS, &src_chars_text, 24, 148, 300, 24);
        b.groupbox_id(508, "Line break determined by", 340, 62, 196, 120);
        b.radio(OPT_SRC_RAD_BYTES, "Bytes per line", 352, 86, 170, 20, true, !d.export_src_chars_mode);
        b.radio(OPT_SRC_RAD_CHARS, "Characters per line", 352, 110, 180, 20, false, d.export_src_chars_mode);
        b.groupbox_id(509, "Motorola S-Record", 12, 206, 536, 86);
        b.label_id(511, "Bytes per line:", 24, 228, 200, 18);
        b.edit(OPT_SREC, &srec_text, 24, 250, 300, 24);
        b.groupbox_id(512, "Intel Hex", 12, 302, 536, 86);
        b.label_id(513, "Bytes per line:", 24, 324, 200, 18);
        b.edit(OPT_INTEL, &intel_text, 24, 346, 300, 24);
        // ---- buttons ----
        b.def_button(IDOK, "OK", 352, 534, 76, 26);
        b.button(IDCANCEL, "Cancel", 436, 534, 76, 26);
    });
    if res != IDOK {
        return None;
    }
    Some(st.draft)
}

// Statistics ------------------------------------------------------------------

pub struct SimpleState;

impl DialogHandler for SimpleState {
    fn command(&mut self, _b: &Builder, id: i32, _c: u32) -> Option<i32> {
        if id == IDOK || id == IDCANCEL {
            Some(id)
        } else {
            None
        }
    }
}

pub fn about_dialog(parent: HWND) {
    let _ = run(parent, "About HHD", 380, 190, SimpleState, |b: &Builder, _s: &mut SimpleState| {
        b.label("HHD Hex Editor — pure Win32 frontend", 16, 12, 348, 20);
        b.label("Version 0.1.0", 16, 36, 348, 18);
        b.label("A clean-room reimplementation of the HxD workflow.", 16, 62, 348, 18);
        b.label("Backend: hhd-core (piece-table document, search, inspector,\nchecksums, formats).", 16, 86, 348, 36);
        b.label("Frontend: raw Windows API (windows-sys), no toolkit.", 16, 126, 348, 18);
        b.def_button(IDOK, "OK", 288, 152, 76, 26);
    });
}


// -- Format preview pane ------------------------------------------------------
//
// Static sample dump painted with the draft format settings (HxD
// Options > Format preview). State is heap-boxed in the window
// userdata; updates arrive via WM_PREVIEW_UPDATE (lParam = boxed
// PreviewState). Fonts are created per update and deleted with the
// previous state.

pub const WM_PREVIEW_UPDATE: u32 = 0x801E;

pub struct PreviewState {
    pub draft: crate::settings::Settings,
    pub dpi: u32,
    fonts: [HFONT; 4], // offset, data, odd, modified
}

impl PreviewState {
    pub fn new(draft: crate::settings::Settings, dpi: u32) -> Self {
        let family = if draft.font_family.trim().is_empty() { "Consolas".to_string() } else { draft.font_family.clone() };
        let height_px = if draft.font_size >= 1.0 {
            ((draft.font_size * dpi.max(96) as f32 / 72.0).round() as i32).max(6)
        } else {
            (9 * dpi.max(96) as i32 / 72).max(8)
        };
        let fonts = [
            create_hex_font(&family, height_px, draft.fmt_offset_bold, draft.fmt_offset_italic, draft.fmt_offset_underline),
            create_hex_font(&family, height_px, draft.fmt_data_bold, draft.fmt_data_italic, draft.fmt_data_underline),
            create_hex_font(&family, height_px, draft.fmt_data_odd_bold, draft.fmt_data_odd_italic, draft.fmt_data_odd_underline),
            create_hex_font(&family, height_px, draft.fmt_modified_bold, draft.fmt_modified_italic, draft.fmt_modified_underline),
        ];
        Self { draft, dpi, fonts }
    }
}

impl Drop for PreviewState {
    fn drop(&mut self) {
        unsafe {
            for f in self.fonts {
                if !f.is_null() {
                    DeleteObject(f as HGDIOBJ);
                }
            }
        }
    }
}

fn rgba_of(c: [u8; 4]) -> u32 {
    crate::hexview::rgb(c[0] as u32, c[1] as u32, c[2] as u32)
}

fn preview_paint(hwnd: HWND, hdc: HDC) {
    unsafe {
        let st_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const PreviewState;
        if st_ptr.is_null() {
            return;
        }
        let st = &*st_ptr;
        let d = &st.draft;
        let mut rc = std::mem::zeroed::<RECT>();
        GetClientRect(hwnd, &mut rc);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        // white background
        let wb = GetStockObject(WHITE_BRUSH);
        let mut brc = rc;
        FillRect(hdc, &mut brc, wb as HBRUSH);
        // metrics from the data font
        let old = SelectObject(hdc, st.fonts[1] as HGDIOBJ);
        let mut tm = std::mem::zeroed::<TEXTMETRICW>();
        GetTextMetricsW(hdc, &mut tm);
        let cw = (tm.tmAveCharWidth.max(1)) as i32;
        let rh = ((tm.tmHeight as i32) + (tm.tmExternalLeading as i32) + 2).max(10);
        SelectObject(hdc, old);
        SetBkMode(hdc, TRANSPARENT as i32);
        let col_offset = rgba_of(d.fmt_offset_fg);
        let col_data = rgba_of(d.fmt_data_fg);
        let col_odd = rgba_of(d.fmt_data_odd_fg);
        let col_mod = rgba_of(d.fmt_modified_fg);
        let col_sel_bg = rgba_of(d.fmt_sel_bg);
        let col_sel_fg = rgba_of(d.fmt_sel_fg);
        let bg_sel_idle = crate::hexview::rgb(190, 210, 240);
        let bg_of = |c: [u8; 4]| if c[3] > 0 { Some(rgba_of(c)) } else { None };
        let x0 = cw;
        let hex_x = x0 + 10 * cw;
        let text_x = hex_x + 8 * 3 * cw + cw;
        let draw = |x: i32, y: i32, txt: &str, color: u32, font: HFONT| {
            if x > w {
                return;
            }
            if !font.is_null() {
                let _ = SelectObject(hdc, font as HGDIOBJ);
            }
            SetTextColor(hdc, color);
            let wbuf: Vec<u16> = txt.encode_utf16().collect();
            TextOutW(hdc, x, y, wbuf.as_ptr(), wbuf.len() as i32);
        };
        let fill = |x: i32, y: i32, fw: i32, fh: i32, color: u32| {
            let b = CreateSolidBrush(color);
            let mut r2 = RECT { left: x, top: y, right: x + fw, bottom: y + fh };
            FillRect(hdc, &mut r2, b);
            DeleteObject(b as HGDIOBJ);
        };
        // header
        if let Some(bg) = bg_of(d.fmt_offset_bg) {
            fill(0, 0, w, rh, bg);
        }
        draw(x0, 2, "offset(h)", col_offset, st.fonts[0]);
        for c in 0..8 {
            draw(hex_x + (c * 3) as i32 * cw, 2, &format!("{c:02X}"), col_offset, st.fonts[0]);
        }
        draw(text_x, 2, "Decoded text", col_offset, st.fonts[0]);
        const SAMPLE: [[u8; 8]; 5] = [
            [0x44, 0x61, 0x74, 0x61, 0, 0, 0, 0],
            [0x4D, 0x6F, 0x64, 0x69, 0x66, 0x69, 0x65, 0x64],
            [0x20, 0x64, 0x61, 0x74, 0x61, 0, 0, 0],
            [0x53, 0x65, 0x6C, 0x65, 0x63, 0x74, 0x69, 0x6F],
            [0x6E, 0, 0, 0, 0, 0, 0, 0],
        ];
        const OFFS: [&str; 5] = ["00000000", "00000008", "00000010", "00000018", "00000020"];
        for r in 0..5 {
            let y = rh * (r as i32 + 1) + 2;
            if y > h {
                break;
            }
            let is_sel = r >= 3;
            let is_mod = r == 1 || r == 2;
            if let Some(bg) = bg_of(d.fmt_offset_bg) {
                fill(0, y, hex_x, rh, bg);
            }
            draw(x0, y, OFFS[r], col_offset, st.fonts[0]);
            for c in 0..8usize {
                let b = SAMPLE[r][c];
                let (fg, font, bgc) = if is_sel {
                    (col_sel_fg, st.fonts[1], Some(col_sel_bg))
                } else if is_mod {
                    (col_mod, st.fonts[3], bg_of(d.fmt_modified_bg))
                } else if c % 2 == 1 {
                    (col_odd, st.fonts[2], bg_of(d.fmt_data_odd_bg))
                } else {
                    (col_data, st.fonts[1], bg_of(d.fmt_data_bg))
                };
                let cxp = hex_x + (c * 3) as i32 * cw;
                if let Some(bg) = bgc {
                    fill(cxp, y, cw * 2, rh, bg);
                }
                draw(cxp, y, &format!("{b:02X}"), fg, font);
                // decoded-text cell
                let txp = text_x + c as i32 * cw;
                let ch = hhd_core::encoding::display_char(b, d.charset);
                if is_sel {
                    fill(txp, y, cw, rh, bg_sel_idle);
                    draw(txp, y, &ch.to_string(), col_data, st.fonts[1]);
                } else {
                    if let Some(bg) = bgc {
                        if !is_mod {
                            // data/odd element bg also under text
                        }
                        fill(txp, y, cw, rh, bg);
                    }
                    draw(txp, y, &ch.to_string(), fg, font);
                }
            }
        }
        let _ = (w, h);
    }
}

unsafe extern "system" fn preview_wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = std::mem::zeroed::<PAINTSTRUCT>();
                let hdc = BeginPaint(hwnd, &mut ps);
                preview_paint(hwnd, hdc);
                EndPaint(hwnd, &mut ps);
                0
            }
            WM_ERASEBKGND => 1,
            WM_PREVIEW_UPDATE => {
                // Delete previous state (frees its fonts), store new.
                let old_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PreviewState;
                if !old_ptr.is_null() {
                    drop(Box::from_raw(old_ptr));
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp);
                InvalidateRect(hwnd, std::ptr::null(), 1);
                0
            }
            WM_NCDESTROY => {
                let old_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PreviewState;
                if !old_ptr.is_null() {
                    drop(Box::from_raw(old_ptr));
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

pub fn ensure_preview_class() {
    unsafe {
        let wc = WNDCLASSW {
            style: 0x0003,
            lpfnWndProc: Some(preview_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hIcon: 0 as HICON,
            hCursor: 0 as HCURSOR,
            hbrBackground: GetStockObject(WHITE_BRUSH) as HBRUSH,
            lpszMenuName: std::ptr::null(),
            lpszClassName: pcw("HHDFmtPreview"),
        };
        RegisterClassW(&wc);
    }
}

