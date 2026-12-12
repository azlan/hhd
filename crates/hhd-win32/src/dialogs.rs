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
    fn notify(&mut self, _b: &Builder, _hdr: &NMHDR) {}
    fn on_init(&mut self, _b: &Builder) {}
}

pub struct Builder {
    pub hwnd: HWND,
    pub dpi: u32,
    font: HFONT,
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
            let ex = if class == "EDIT" || class == "LISTBOX" { WS_EX_CLIENTEDGE } else { 0 };
            let hwnd = CreateWindowExW(
                ex,
                pcw(class),
                t.as_ptr(),
                style | WS_CHILD | WS_VISIBLE,
                self.s(x),
                self.s(y),
                self.s(w),
                self.s(h),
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
        self.create("COMBOBOX", text, CBS_DROPDOWN as u32 | WS_TABSTOP | WS_VSCROLL, x, y, w, h, id)
    }
    pub fn listbox(&self, id: i32, x: i32, y: i32, w: i32, h: i32) -> HWND {
        self.create("LISTBOX", "", WS_TABSTOP | LBS_NOTIFY as u32 | LBS_HASSTRINGS as u32, x, y, w, h, id)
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

fn make_font(dpi: u32, bold: bool) -> HFONT {
    unsafe {
        let h = ((9 * dpi as i32) / 72).max(8);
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
    unsafe {
        let cls = dialog_class::<S>();
        let dpi = if parent.is_null() { 96 } else { GetDpiForWindow(parent) }.max(96);
        let font = make_font(dpi, false);
        let pw = scale(w, dpi);
        let ph = scale(h, dpi);
        let (mut x, mut y) = (100, 100);
        if !parent.is_null() {
            let mut pr = std::mem::zeroed::<RECT>();
            GetWindowRect(parent, &mut pr);
            x = pr.left + ((pr.right - pr.left) - pw) / 2;
            y = pr.top + ((pr.bottom - pr.top) - ph) / 2;
        }
        let scr_w = GetSystemMetrics(SM_CXSCREEN);
        let scr_h = GetSystemMetrics(SM_CYSCREEN);
        x = x.clamp(0, (scr_w - pw).max(0));
        y = y.clamp(0, (scr_h - ph).max(0));
        // pw/ph are desired CLIENT sizes; grow to the outer window
        // size so the caption does not clip bottom controls.
        let (win_w, win_h) = {
            let mut wr = RECT { left: 0, top: 0, right: pw, bottom: ph };
            AdjustWindowRectEx(&mut wr, WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU, 0, WS_EX_DLGMODALFRAME);
            (wr.right - wr.left, wr.bottom - wr.top)
        };
        x = x.clamp(0, (scr_w - win_w).max(0));
        y = y.clamp(0, (scr_h - win_h).max(0));
        let t = wide(title);
        let hwnd = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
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
            builder: Builder { hwnd, dpi, font },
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
            _ => Some(IDCANCEL),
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
}

impl DialogHandler for GotoState {
    fn command(&mut self, b: &Builder, id: i32, _c: u32) -> Option<i32> {
        if id == IDOK {
            self.text = text_of(b.get(10));
            self.base = if is_checked(b.get(21)) { 1 } else if is_checked(b.get(22)) { 2 } else { 0 };
            self.relative = if is_checked(b.get(31)) { 1 } else if is_checked(b.get(32)) { 2 } else { 0 };
            Some(IDOK)
        } else {
            None
        }
    }
}

/// (text, base, relative) — relative: 0=begin, 1=current, 2=end(backwards)
pub fn goto_dialog(parent: HWND, initial: &str, base: usize, relative: usize) -> Option<(String, usize, usize)> {
    let st = GotoState { text: initial.to_string(), base, relative };
    let init = initial.to_string();
    let (st, res) = run(parent, "Go to", 260, 196, st, move |b: &Builder, _s: &mut GotoState| {
        b.label("Offset:", 12, 10, 200, 18);
        let e = b.edit(10, &init, 12, 30, 236, 22);
        unsafe {
            SendMessageW(e, EM_SETSEL, 0, -1);
            SetFocus(e);
        }
        b.radio(20, "hex", 12, 62, 70, 20, true, base == 0);
        b.radio(21, "dec", 86, 62, 70, 20, false, base == 1);
        b.radio(22, "oct", 160, 62, 70, 20, false, base == 2);
        b.groupbox("Offset relative to", 12, 90, 236, 62);
        b.radio(30, "begin", 22, 110, 90, 18, true, relative == 0);
        b.radio(31, "current offset", 22, 130, 200, 18, false, relative == 1);
        b.radio(32, "end (backwards)", 120, 110, 120, 18, false, relative == 2);
        b.def_button(IDOK, "OK", 92, 162, 76, 26);
        b.button(IDCANCEL, "Cancel", 176, 162, 76, 26);
    });
    if res != IDOK {
        return None;
    }
    Some((st.text, st.base, st.relative))
}

// Select block --------------------------------------------------------------

pub struct SelectBlockState {
    pub from: String,
    pub to: String, // end-offset or length value, per use_length
    pub use_length: bool,
    pub base: usize,
}

impl DialogHandler for SelectBlockState {
    fn command(&mut self, b: &Builder, id: i32, _c: u32) -> Option<i32> {
        if id == IDOK {
            self.from = text_of(b.get(10));
            self.use_length = is_checked(b.get(21));
            self.to = if self.use_length { text_of(b.get(12)) } else { text_of(b.get(11)) };
            self.base = if is_checked(b.get(31)) { 1 } else if is_checked(b.get(32)) { 2 } else { 0 };
            Some(IDOK)
        } else {
            None
        }
    }
}

pub fn select_block_dialog(
    parent: HWND,
    from: &str,
    to: &str,
    use_length: bool,
    base: usize,
) -> Option<(String, String, bool, usize)> {
    let st = SelectBlockState {
        from: from.to_string(),
        to: to.to_string(),
        use_length,
        base,
    };
    let from_o = from.to_string();
    let to_o = to.to_string();
    let (st, res) = run(parent, "Select block", 280, 262, st, move |b: &Builder, _s: &mut SelectBlockState| {
        b.label("Start-offset:", 12, 10, 200, 18);
        let e = b.edit(10, &from_o, 12, 30, 256, 22);
        unsafe {
            SendMessageW(e, EM_SETSEL, 0, -1);
            SetFocus(e);
        }
        b.radio(20, "End-offset:", 12, 60, 160, 20, true, !use_length);
        b.edit(11, &to_o, 12, 82, 256, 22);
        b.radio(21, "Length:", 12, 112, 160, 20, false, use_length);
        b.edit(12, "1", 12, 134, 256, 22);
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
    Some((st.from, st.to, st.use_length, st.base))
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
    b.show(F_L_END, tab == 2 || tab == 3);
    b.show(F_ENDIAN, tab == 2 || tab == 3);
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
    let (st, res) = run(
        parent,
        if with_replace { "Replace" } else { "Find" },
        460,
        if with_replace { 330 } else { 290 },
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
            let le = b.label("Text encoding:", 24, oy + 24, 110, 18);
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

// Options ---------------------------------------------------------------------

pub struct OptionsState {
    pub draft: crate::settings::Settings,
}

impl DialogHandler for OptionsState {
    fn command(&mut self, b: &Builder, id: i32, _c: u32) -> Option<i32> {
        if id == IDOK {
            let d = &mut self.draft;
            d.ask_on_size_change = is_checked(b.get(100));
            d.hex_upper = is_checked(b.get(101));
            d.create_backup = is_checked(b.get(102));
            d.adapt_width = is_checked(b.get(110));
            d.show_inspector = is_checked(b.get(111));
            d.show_results = is_checked(b.get(112));
            if let Ok(n) = text_of(b.get(113)).trim().parse::<usize>() {
                if (1..=4096).contains(&n) { d.bytes_per_row = n; }
            }
            let groups = [1usize, 2, 4, 8, 16];
            d.byte_group = groups.get(combo_sel(b.get(114)).max(0) as usize).copied().unwrap_or(1);
            d.visible_columns = match combo_sel(b.get(115)) { 1 => crate::settings::VisibleColumns::HexOnly, 2 => crate::settings::VisibleColumns::TextOnly, _ => crate::settings::VisibleColumns::Both };
            d.offset_base = match combo_sel(b.get(116)) { 1 => hhd_core::document::OffsetBase::Decimal, 2 => hhd_core::document::OffsetBase::Octal, _ => hhd_core::document::OffsetBase::Hex };
            let cs_labels: Vec<&str> = hhd_core::encoding::TextCharset::ALL.iter().map(|c| c.label()).collect();
            if let Some(cs) = hhd_core::encoding::TextCharset::ALL.get(combo_sel(b.get(117)).max(0) as usize) {
                d.charset = *cs;
            }
            let _ = cs_labels;
            d.endian = if combo_sel(b.get(120)) == 1 { hhd_core::inspector::Endian::Big } else { hhd_core::inspector::Endian::Little };
            d.hex_basis = is_checked(b.get(121));
            Some(IDOK)
        } else {
            None
        }
    }
}

pub fn options_dialog(parent: HWND, draft: &crate::settings::Settings) -> Option<crate::settings::Settings> {
    use crate::settings::VisibleColumns;
    use hhd_core::document::OffsetBase;
    let d = draft.clone();
    let st = OptionsState { draft: d.clone() };
    let bpr = d.bytes_per_row.to_string();
    let group_sel = [1usize, 2, 4, 8, 16].iter().position(|&x| x == d.byte_group).unwrap_or(0) as i32;
    let vis_sel = match d.visible_columns { VisibleColumns::Both => 0, VisibleColumns::HexOnly => 1, VisibleColumns::TextOnly => 2 };
    let base_sel = match d.offset_base { OffsetBase::Hex => 0, OffsetBase::Decimal => 1, OffsetBase::Octal => 2 };
    let cs_sel = hhd_core::encoding::TextCharset::ALL.iter().position(|c| *c == d.charset).unwrap_or(0) as i32;
    let cs_labels: Vec<&str> = hhd_core::encoding::TextCharset::ALL.iter().map(|c| c.label()).collect();
    let cs_refs: Vec<&str> = cs_labels.clone();
    let (st, res) = run(parent, "Options", 536, 430, st, move |b: &Builder, _s: &mut OptionsState| {
        b.groupbox("General", 12, 8, 512, 92);
        b.checkbox(100, "Ask before file-size changes", 24, 30, 400, 20, d.ask_on_size_change);
        b.checkbox(101, "Uppercase hex digits", 24, 54, 400, 20, d.hex_upper);
        b.checkbox(102, "Create backup (.bak) before saving", 24, 78, 400, 20, d.create_backup);
        b.groupbox("View", 12, 108, 512, 128);
        b.checkbox(110, "Adapt to window width", 24, 130, 240, 20, d.adapt_width);
        b.checkbox(111, "Show Data inspector", 24, 154, 240, 20, d.show_inspector);
        b.checkbox(112, "Show Results pane (checksums / search)", 24, 178, 248, 20, d.show_results);
        b.label("Bytes per row:", 280, 132, 90, 18);
        b.edit(113, &bpr, 374, 130, 70, 22);
        b.label("Byte group size:", 280, 158, 110, 18);
        b.combo(114, &["1", "2", "4", "8", "16"], group_sel, 392, 156, 60, 22);
        b.label("Visible columns:", 280, 184, 108, 18);
        b.combo(115, &["Hex and text", "Hex only", "Text only"], vis_sel, 392, 182, 130, 22);
        b.label("Offset base:", 24, 206, 90, 18);
        b.combo(116, &["Hexadecimal", "Decimal", "Octal"], base_sel, 116, 204, 140, 22);
        b.label("Text encoding:", 280, 210, 108, 18);
        b.combo(117, &cs_refs, cs_sel, 392, 208, 130, 22);
        b.groupbox("Data inspector", 12, 244, 512, 72);
        b.label("Default byte order:", 24, 268, 140, 18);
        b.combo(120, &["Little endian", "Big endian"], if d.endian == hhd_core::inspector::Endian::Big { 1 } else { 0 }, 168, 266, 160, 22);
        b.checkbox(121, "Hexadecimal basis (for integral numbers)", 24, 292, 400, 20, d.hex_basis);
        b.groupbox("Export", 12, 324, 512, 52);
        b.label("Export bytes-per-line settings are kept in hhd.jsonc (egui frontend).", 24, 344, 480, 18);
        b.def_button(IDOK, "OK", 360, 392, 76, 26);
        b.button(IDCANCEL, "Cancel", 444, 392, 76, 26);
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

pub fn statistics_dialog(parent: HWND, scope: &str, summary: &str) {
    let scope_o = scope.to_string();
    let sum_o = summary.replace('\n', "\r\n");
    let _ = run(parent, "Statistics", 480, 380, SimpleState, move |b: &Builder, _s: &mut SimpleState| {
        b.label(&scope_o, 12, 8, 456, 18);
        // multiline read-only edit with the summary + top bytes
        let e = b.create(
            "EDIT",
            &sum_o,
            WS_TABSTOP | ES_MULTILINE as u32 | ES_READONLY as u32 | WS_VSCROLL | ES_AUTOVSCROLL as u32,
            12,
            32,
            456,
            300,
            10,
        );
        unsafe { SendMessageW(e, WM_SETFONT, 0, 0) };
        b.def_button(IDOK, "OK", 392, 342, 76, 26);
    });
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

