//! App actions for the Win32 frontend: editing operations
//! (nibble typing, size-change confirmation,
//! paste modes), find/replace, clipboard, native file dialogs,
//! checksums/statistics worker threads, import/export, file tools,
//! data comparison. Everything byte-related goes
//! through `hhd_core`.

#![allow(non_snake_case)]

use crate::dialogs::*;
use crate::tab::{Column, Tab};
use crate::{App, ChecksumRow};
use hhd_core::checksum::{byte_frequencies, compute, entropy, ChecksumAlgo};
use hhd_core::copyas::{format_copy_as, CopyAsFormat};
use hhd_core::document::{HexDocument, Offset, OffsetBase};
use hhd_core::encoding::encode_char;
use hhd_core::filetools::{concatenate_files, split_file, split_part_count, split_part_names, wipe_file, WipePass};
use hhd_core::formats::{export_c_array, export_intel_hex, export_srecord, import_etl, import_intel_hex, import_srecord};
use hhd_core::inspector::{encode_value, Endian, ValueKind};
use hhd_core::search::{
    encode_float_pattern, encode_int_patterns, find_all_from, format_hex_dump, parse_hex_dump,
    parse_hex_pattern, FloatKind,
};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::System::DataExchange::*;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Controls::{TCIF_TEXT, TCITEMW, TCM_SETITEMW, TCM_SETCURSEL};
use windows_sys::Win32::UI::Controls::NMHDR;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const WM_CHECKSUMS_DONE: u32 = WM_APP + 10;
pub const WM_STATS_DONE: u32 = WM_APP + 11;

extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> HANDLE;
    fn GlobalFree(handle: HANDLE) -> HANDLE;
    fn GlobalLock(handle: HANDLE) -> *mut c_void;
    fn GlobalUnlock(handle: HANDLE) -> i32;
    fn GlobalSize(handle: HANDLE) -> usize;
}

const MB_YESNOCANCEL: u32 = 0x0003;
const IDYES: i32 = 6;
const IDNO: i32 = 7;
const IDCANCEL_: i32 = 2;
const CF_UNICODETEXT: u32 = 13;
const CF_TEXT: u32 = 1;
const GMEM_MOVEABLE: u32 = 0x0002;

pub fn msg_box(parent: HWND, text: &str, title: &str, kind: u32) -> i32 {
    // Custom parent-centred dialog (MessageBoxW centres on the
    // primary screen, stranding it away from the app window).
    crate::dialogs::msg_box_custom(parent, text, title, kind == MB_YESNOCANCEL, true)
}

pub fn error_box(parent: HWND, text: &str) {
    let _ = crate::dialogs::msg_box_custom(parent, text, "HHD Hex Editor", false, false);
}

pub fn wide_path(p: &Path) -> Vec<u16> {
    p.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

// -- clipboard ---------------------------------------------------------------

pub fn set_clipboard_text(owner: HWND, s: &str) {
    unsafe {
        if OpenClipboard(owner) == 0 {
            return;
        }
        let _ = EmptyClipboard();
        let mut w = wide(s);
        let bytes = w.len() * 2;
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if !handle.is_null() {
            let ptr = GlobalLock(handle) as *mut u16;
            if !ptr.is_null() {
                let data = std::mem::take(&mut w);
                std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
                GlobalUnlock(handle);
                SetClipboardData(CF_UNICODETEXT, handle);
            } else {
                GlobalFree(handle);
            }
        }
        CloseClipboard();
    }
}

pub fn get_clipboard_text(owner: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(owner) == 0 {
            return None;
        }
        let mut out = None;
        if IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 {
            let handle = GetClipboardData(CF_UNICODETEXT);
            if !handle.is_null() {
                let ptr = GlobalLock(handle) as *const u16;
                if !ptr.is_null() {
                    let size = GlobalSize(handle);
                    let units = size / 2;
                    let slice = std::slice::from_raw_parts(ptr, units);
                    let len = slice.iter().position(|&c| c == 0).unwrap_or(units);
                    out = Some(String::from_utf16_lossy(&slice[..len]));
                    GlobalUnlock(handle);
                }
            }
        }
        if out.is_none() && IsClipboardFormatAvailable(CF_TEXT) != 0 {
            let handle = GetClipboardData(CF_TEXT);
            if !handle.is_null() {
                let ptr = GlobalLock(handle);
                if !ptr.is_null() {
                    let size = GlobalSize(handle);
                    let slice = std::slice::from_raw_parts(ptr as *const u8, size);
                    let len = slice.iter().position(|&c| c == 0).unwrap_or(size);
                    out = Some(String::from_utf8_lossy(&slice[..len]).into_owned());
                    GlobalUnlock(handle);
                }
            }
        }
        CloseClipboard();
        out.filter(|t| !t.is_empty())
    }
}

pub fn clipboard_has_text(owner: HWND) -> bool {
    get_clipboard_text(owner).is_some()
}

// -- file dialogs --------------------------------------------------------------

pub(crate) fn open_filename(parent: HWND, title: &str, filter: &str, multi: bool) -> Option<Vec<PathBuf>> {
    unsafe {
        let mut buf = vec![0u16; 32768];
        let f = wide(filter);
        let t = wide(title);
        let mut flags = OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_PATHMUSTEXIST;
        if multi {
            flags |= OFN_ALLOWMULTISELECT | OFN_EXPLORER;
        }
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: parent,
            hInstance: 0 as HINSTANCE,
            lpstrFilter: f.as_ptr(),
            lpstrCustomFilter: std::ptr::null_mut(),
            nMaxCustFilter: 0,
            nFilterIndex: 1,
            lpstrFile: buf.as_mut_ptr(),
            nMaxFile: buf.len() as u32,
            lpstrFileTitle: std::ptr::null_mut(),
            nMaxFileTitle: 0,
            lpstrInitialDir: std::ptr::null(),
            lpstrTitle: t.as_ptr(),
            Flags: flags,
            nFileOffset: 0,
            nFileExtension: 0,
            lpstrDefExt: std::ptr::null(),
            lCustData: 0,
            lpfnHook: None,
            lpTemplateName: std::ptr::null(),
            pvReserved: std::ptr::null_mut(),
            dwReserved: 0,
            FlagsEx: 0,
        };
        // keep filter/title buffers alive through the call by leaking
        // small strings (same trick as dialogs::pcw)
        if GetOpenFileNameW(&mut ofn) == 0 {
            return None;
        }
        // parse: single path, or multi: dir\0file1\0file2\0\0
        let mut parts: Vec<String> = Vec::new();
        let mut start = 0usize;
        for i in 0..buf.len() {
            if buf[i] == 0 {
                if i == start {
                    break;
                }
                parts.push(String::from_utf16_lossy(&buf[start..i]));
                start = i + 1;
                if start >= buf.len() || buf[start] == 0 {
                    break;
                }
            }
        }
        // NOTE: filter/title wide vecs above were locals dropped at
        // return of the statement scope only after the call — they
        // live until end of fn, so the call above is safe.
        if parts.len() <= 1 {
            return if parts.is_empty() { None } else { Some(parts.into_iter().map(PathBuf::from).collect()) };
        }
        let dir = parts[0].clone();
        Some(
            parts[1..]
                .iter()
                .map(|f| {
                    let mut p = PathBuf::from(&dir);
                    p.push(f);
                    p
                })
                .collect(),
        )
    }
}

fn save_filename(parent: HWND, title: &str, filter: &str, initial_name: &str, def_ext: &str) -> Option<PathBuf> {
    unsafe {
        let mut buf = vec![0u16; 32768];
        for (i, u) in initial_name.encode_utf16().enumerate() {
            if i < buf.len() - 1 {
                buf[i] = u;
            }
        }
        let f = wide(filter);
        let t = wide(title);
        let de = wide(def_ext);
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: parent,
            hInstance: 0 as HINSTANCE,
            lpstrFilter: f.as_ptr(),
            lpstrCustomFilter: std::ptr::null_mut(),
            nMaxCustFilter: 0,
            nFilterIndex: 1,
            lpstrFile: buf.as_mut_ptr(),
            nMaxFile: buf.len() as u32,
            lpstrFileTitle: std::ptr::null_mut(),
            nMaxFileTitle: 0,
            lpstrInitialDir: std::ptr::null(),
            lpstrTitle: t.as_ptr(),
            Flags: OFN_OVERWRITEPROMPT | OFN_HIDEREADONLY,
            nFileOffset: 0,
            nFileExtension: 0,
            lpstrDefExt: if def_ext.is_empty() { std::ptr::null() } else { de.as_ptr() },
            lCustData: 0,
            lpfnHook: None,
            lpTemplateName: std::ptr::null(),
            pvReserved: std::ptr::null_mut(),
            dwReserved: 0,
            FlagsEx: 0,
        };
        if GetSaveFileNameW(&mut ofn) == 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        if len == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    }
}

// OPENFILENAMEW field types in windows-sys 0.59 use raw pointers for
// strings; the literals above are adjusted at compile time if needed.

// -- App: tabs/files -------------------------------------------------------------

impl App {
    pub fn new_tab(&mut self, doc: HexDocument, title_override: Option<String>) {
        let mut tab = Tab::new(doc);
        if title_override.is_none() && tab.doc.path().is_none() {
            tab.title_override = Some(format!("Untitled-{}", self.untitled_counter));
        } else {
            tab.title_override = title_override;
        }
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
    }

    pub fn open_path_idx(&mut self, path: PathBuf) -> Option<usize> {
        if let Some(i) = self.tabs.iter().position(|t| t.doc.path() == Some(path.as_path())) {
            self.active = i;
            return Some(i);
        }
        match HexDocument::open_path(&path) {
            Ok(doc) => {
                self.recent_files.retain(|p| p != &path);
                self.recent_files.insert(0, path.clone());
                self.recent_files.truncate(10);
                // avoid leaving a pristine Untitled-1 behind on first open
                if self.tabs.len() == 1
                    && self.tabs[0].doc.path().is_none()
                    && !self.tabs[0].doc.is_modified()
                    && self.tabs[0].doc.len() == 0
                {
                    self.tabs.remove(0);
                }
                self.new_tab(doc, None);
                Some(self.tabs.len() - 1)
            }
            Err(_) => None,
        }
    }

    pub fn open_path(&mut self, path: PathBuf, _title: Option<String>) -> bool {
        let ok = self.open_path_idx(path).is_some();
        if !ok {
            // caller shows the error with the Win32 dialog context
        }
        ok
    }

    pub fn open_file_dialog(&mut self, parent: HWND) {
        if let Some(paths) = open_filename(parent, "Open file", "All files (*.*)\0*.*\0", false) {
            for p in paths {
                if !self.open_path_idx(p.clone()).is_some() {
                    error_box(parent, &format!("Cannot open {}:\n{}", p.display(), "file could not be opened"));
                }
            }
            self.refresh_tabs();
            self.focus_hex(parent);
        }
    }

    pub fn open_ram_dialog(&mut self, parent: HWND) {
        let processes = hhd_core::list_processes();
        let Some((pid, name, _hide_unreadable)) = ram_open_dialog(parent, processes) else {
            return;
        };
        // Section-selective mapping step: choose which readable
        // sections to map (all selected by default).
        let sections = match hhd_core::process::list_ram_sections(pid, &name) {
            Ok(s) => s,
            Err(e) => {
                error_box(parent, &format!("Cannot read memory sections:\n{e}"));
                return;
            }
        };
        let Some(keep) = ram_sections_dialog(parent, pid, &name, sections) else {
            return;
        };
        match HexDocument::open_ram_ex(pid, name.clone(), Some(keep)) {
            Ok(doc) => {
                let title = format!("{name} ({pid})");
                self.new_tab(doc, Some(title));
                // Open scrolled to the first readable region (HxD
                // folds the leading unreadable range; we don't fold).
                let bpr = self.effective_bpr(self.hex_client_w);
                if let Some(tab) = self.active_tab_mut() {
                    if let Some(first) = tab.doc.first_defined_offset() {
                        tab.caret = first;
                        tab.ensure_visible(bpr);
                    }
                }
                self.refresh_tabs();
                self.focus_hex(parent);
            }
            Err(e) => error_box(parent, &format!("Cannot open process memory:\n{e}")),
        }
    }

    pub fn open_memory_sections(&mut self, parent: HWND) {
        let Some(tab) = self.active_tab() else { return };
        if !tab.doc.is_ram() {
            info_box(
                parent,
                "HHD Hex Editor",
                "Memory sections are available in RAM documents only.\nOpen main memory first (Tools > Open main memory...).",
            );
            return;
        }
        let regions: Vec<_> = tab
            .doc
            .ram_regions()
            .iter()
            .filter(|r| r.committed)
            .cloned()
            .collect();
        let caret = tab.caret;
        if let Some(base) = memory_sections_dialog(parent, regions, caret) {
            let bpr = self.effective_bpr(self.hex_client_w);
            if let Some(tab) = self.active_tab_mut() {
                tab.caret = base;
                tab.nibble_pos = 0;
                tab.anchor = None;
                tab.ensure_visible(bpr);
            }
            self.refresh_tabs();
            self.focus_hex(parent);
            self.update_status();
            self.invalidate_hex();
        }
    }

    /// RAM save: HxD warns that data is written directly without a
    /// backup (undo is lost), then flushes modified bytes through.
    fn save_ram_active(&mut self, parent: HWND) -> bool {
        let modified = self
            .active_tab()
            .map(|t| t.doc.is_modified())
            .unwrap_or(false);
        if !modified {
            return true;
        }
        let r = msg_box_yesno(
            parent,
            "The data will be written directly without a backup and changes cannot be undone.\nSave anyway?",
            "Warning",
        );
        if r != IDYES {
            return false;
        }
        match self.active_tab_mut().unwrap().doc.flush_ram() {
            Ok(()) => {
                self.status_message = "Saved".into();
                true
            }
            Err(e) => {
                error_box(parent, &format!("Cannot save:\n{e}"));
                false
            }
        }
    }

    pub fn save_active(&mut self, parent: HWND) -> bool {
        if self.active_tab().map(|t| t.doc.is_ram()).unwrap_or(false) {
            return self.save_ram_active(parent);
        }
        let do_backup = self.create_backup;
        let Some(tab) = self.active_tab_mut() else { return false };
        if tab.doc.path().is_none() || tab.readonly {
            return self.save_as_active(parent);
        }
        if do_backup {
            if let Some(p) = tab.doc.path().map(|p| p.to_path_buf()) {
                backup_file(&p);
            }
        }
        match self.active_tab_mut().unwrap().doc.save() {
            Ok(()) => {
                self.status_message = "Saved".into();
                true
            }
            Err(e) => {
                error_box(parent, &format!("Cannot save:\n{e}"));
                false
            }
        }
    }

    pub fn save_as_active(&mut self, parent: HWND) -> bool {
        if self.active_tab().map(|t| t.doc.is_ram()).unwrap_or(false) {
            // HxD's Save As on RAM docs creates an empty file then
            // fails (System Error 87) — refused here instead.
            info_box(
                parent,
                "HHD Hex Editor",
                "Save As is not available for RAM documents.\nUse Ctrl+S to write changes directly to the process.",
            );
            return false;
        }
        let current_name = self
            .active_tab()
            .and_then(|t| t.doc.path().map(|p| p.to_path_buf()));
        let initial = match &current_name {
            Some(p) => p.display().to_string(),
            None => "untitled.bin".to_string(),
        };
        let Some(path) = save_filename(parent, "Save as", "All files (*.*)\0*.*\0", &initial, "") else {
            return false;
        };
        if self.create_backup {
            backup_file(&path);
        }
        match self.active_tab_mut() {
            Some(tab) => match tab.doc.save_as(&path) {
                Ok(()) => {
                    tab.title_override = None;
                    self.status_message = format!("Saved as {}", path.display());
                    self.recent_files.retain(|p| p != &path);
                    self.recent_files.insert(0, path);
                    true
                }
                Err(e) => {
                    error_box(parent, &format!("Cannot save:\n{e}"));
                    false
                }
            },
            None => false,
        }
    }

    fn save_tab_idx(&mut self, parent: HWND, idx: usize) -> bool {
        let prev = self.active;
        self.active = idx;
        // untitled tab needs Save As even if unmodified-but-empty close
        let ok = self.save_active(parent);
        self.active = prev;
        let _ = idx;
        ok
    }

    /// Prompt to save a modified tab; returns true to proceed with close.
    pub fn confirm_close_tab(&mut self, parent: HWND, idx: usize) -> bool {
        let Some(tab) = self.tabs.get(idx) else { return true };
        if !tab.doc.is_modified() {
            return true;
        }
        let title = tab.title();
        let text = format!("Save changes to {title}?");
        let r = msg_box(parent, &text, "HHD Hex Editor", MB_YESNOCANCEL);
        match r {
            x if x == IDYES => self.save_tab_idx(parent, idx),
            x if x == IDNO => true,
            _ => false,
        }
    }

    pub fn request_close_tab(&mut self, parent: HWND, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        if !self.confirm_close_tab(parent, idx) {
            return;
        }
        self.close_tab_now(idx);
        self.refresh_tabs();
        self.focus_hex(parent);
    }

    pub fn close_tab_now(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        if let Some(cmp) = &self.compare {
            if idx == cmp.a || idx == cmp.b {
                self.compare = None;
            }
        }
        if let Some(cmp) = &mut self.compare {
            if idx < cmp.a {
                cmp.a -= 1;
            }
            if idx < cmp.b {
                cmp.b -= 1;
            }
        }
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            self.untitled_counter += 1;
            self.tabs.push(Tab::new(HexDocument::new_empty()));
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        self.purge_checksum_docs();
        // Compare panes (if any) must rebind/hide after index shifts.
        self.layout_all(self.main_hwnd);
    }

    pub fn close_all(&mut self, parent: HWND) -> bool {
        for idx in (0..self.tabs.len()).rev() {
            if !self.confirm_close_tab(parent, idx) {
                return false;
            }
        }
        self.tabs.clear();
        self.active = 0;
        self.untitled_counter += 1;
        self.new_tab(HexDocument::new_empty(), None);
        self.compare = None;
        self.purge_checksum_docs();
        self.layout_all(parent);
        self.refresh_tabs();
        true
    }

    // -- size-change confirmation ------------------------------------------------

    /// HxD asks before any operation that changes the file size.
    /// Returns true if `op` was applied immediately.
    pub fn confirm_size(&mut self, parent: HWND, op: Box<dyn FnOnce(&mut Tab)>) -> bool {
        if self.confirm_size_suppress {
            if let Some(tab) = self.active_tab_mut() {
                op(tab);
            }
            true
        } else {
            let (proceed, dont_ask) = confirm_size_box(parent);
            // The modal dialog leaves focus on the main window; without
            // this the next editor keystrokes are dropped (HxD refocuses).
            self.focus_hex(parent);
            if proceed {
                if dont_ask {
                    self.confirm_size_suppress = true;
                    self.save_settings_now();
                }
                if let Some(tab) = self.active_tab_mut() {
                    op(tab);
                }
                true
            } else {
                if let Some(tab) = self.active_tab_mut() {
                    tab.close_nibble_group();
                    tab.doc.clear_edit_hint();
                }
                false
            }
        }
    }

    fn request_delete(&mut self, parent: HWND, start: Offset, len: u64, caret_after: Offset) {
        if let Some(tab) = self.active_tab_mut() {
            tab.close_nibble_group();
        }
        let op: Box<dyn FnOnce(&mut Tab)> = Box::new(move |t: &mut Tab| {
            t.doc.set_edit_hint(start, 0);
            let _ = t.doc.delete(start, len);
            t.caret = caret_after.min(t.doc.len());
            t.anchor = None;
            t.nibble_pos = 0;
        });
        self.confirm_size(parent, op);
        let bpr = self.effective_bpr_pub();
        if let Some(t) = self.active_tab_mut() {
            t.ensure_visible(bpr);
        }
    }

    pub fn delete_selection(&mut self, parent: HWND) -> bool {
        let sel = self.active_tab().and_then(|t| t.selection_range());
        match sel {
            Some((s, e)) => {
                self.request_delete(parent, s, e - s, s);
                true
            }
            None => false,
        }
    }

    pub fn delete_byte_fallback(&mut self, parent: HWND, forward: bool) {
        let Some(t) = self.active_tab() else { return };
        if t.nibble_pos != 0 {
            return;
        }
        let (caret, len) = (t.caret, t.doc.len());
        if forward {
            if caret < len {
                self.request_delete(parent, caret, 1, caret);
            }
        } else if caret > 0 {
            self.request_delete(parent, caret - 1, 1, caret - 1);
        }
    }

    // -- typing --------------------------------------------------------------------

    pub fn type_byte(&mut self, parent: HWND, byte: u8) {
        let (caret, insert_mode, sel, len) = match self.active_tab() {
            Some(t) => (t.caret, t.insert_mode, t.selection_range(), t.doc.len()),
            None => return,
        };
        if insert_mode || caret >= len {
            let start = sel.map(|(s, _)| s).unwrap_or(caret.min(len));
            let op: Box<dyn FnOnce(&mut Tab)> = Box::new(move |t: &mut Tab| {
                t.doc.set_edit_hint(start, 0);
                t.doc.begin_group();
                if let Some((s, e)) = sel {
                    let _ = t.doc.delete(s, e - s);
                }
                let pos = start.min(t.doc.len());
                let _ = t.doc.insert(pos, &[byte]);
                t.doc.end_group();
                t.caret = pos + 1;
                t.anchor = None;
                t.nibble_pos = 0;
            });
            self.confirm_size(parent, op);
        } else {
            let Some(tab) = self.active_tab_mut() else { return };
            tab.close_nibble_group();
            if let Some((s, e)) = sel {
                tab.doc.set_edit_hint(s, 0);
                tab.doc.begin_group();
                let _ = tab.doc.delete(s, e - s);
                tab.caret = s;
                tab.anchor = None;
                let _ = tab.doc.overwrite(tab.caret, &[byte]);
                tab.caret += 1;
                tab.doc.end_group();
            } else {
                tab.doc.set_edit_hint(caret, 0);
                let _ = tab.doc.overwrite(caret, &[byte]);
                tab.caret = caret + 1;
            }
            tab.nibble_pos = 0;
        }
        let bpr = self.effective_bpr_pub();
        if let Some(t) = self.active_tab_mut() {
            t.ensure_visible(bpr);
        }
    }

    pub fn type_hex_digit(&mut self, parent: HWND, d: u8) {
        let (mut caret, mut pos, insert_mode, sel) = match self.active_tab() {
            Some(t) => (t.caret, t.nibble_pos, t.insert_mode, t.selection_range()),
            None => return,
        };
        let mut grouped_sel = false;
        if let Some((s, e)) = sel {
            let Some(tab) = self.active_tab_mut() else { return };
            tab.close_nibble_group();
            tab.doc.set_edit_hint(s, 1);
            tab.doc.begin_group();
            tab.edit_group_open = true;
            grouped_sel = true;
            let _ = tab.doc.delete(s, e - s);
            tab.caret = s;
            tab.anchor = None;
            tab.nibble_pos = 0;
            caret = s;
            pos = 0;
        }
        let len = self.active_tab().map(|t| t.doc.len()).unwrap_or(0);
        let insert_new = pos == 0 && (insert_mode || caret >= len);
        if insert_new {
            let insert_pos = caret.min(len);
            let byte = d << 4;
            if !grouped_sel {
                if let Some(tab) = self.active_tab_mut() {
                    tab.doc.set_edit_hint(insert_pos, 1);
                }
            }
            let op: Box<dyn FnOnce(&mut Tab)> = Box::new(move |t: &mut Tab| {
                let _ = t.doc.insert(insert_pos, &[byte]);
                if grouped_sel {
                    t.doc.end_group();
                    t.edit_group_open = false;
                }
                t.caret = insert_pos;
                t.nibble_pos = 1;
            });
            self.confirm_size(parent, op);
        } else {
            let Some(tab) = self.active_tab_mut() else { return };
            if !grouped_sel {
                tab.doc.set_edit_hint(caret, 1);
            }
            let old = tab.doc.byte_at(caret).ok().flatten().unwrap_or(0);
            if pos == 0 {
                let _ = tab.doc.overwrite(caret, &[(d << 4) | (old & 0x0F)]);
                tab.nibble_pos = 1;
            } else {
                let _ = tab.doc.overwrite(caret, &[(old & 0xF0) | d]);
                tab.caret += 1;
                tab.nibble_pos = 0;
            }
            if grouped_sel {
                tab.doc.end_group();
                tab.edit_group_open = false;
            }
        }
        let bpr = self.effective_bpr_pub();
        if let Some(t) = self.active_tab_mut() {
            t.ensure_visible(bpr);
        }
    }

    // -- copy / paste ---------------------------------------------------------------

    pub fn copy_selection(&mut self, parent: HWND, as_hex_dump: bool) {
        let Some(tab) = self.active_tab() else { return };
        let Some((s, e)) = tab.selection_range() else { return };
        if s >= e {
            return;
        }
        let data = tab.doc.read_range(s, e - s).unwrap_or_default();
        let text = if as_hex_dump {
            format_hex_dump(&data, s, self.bytes_per_row)
        } else if tab.column == Column::Hex {
            data.iter()
                .map(|b| if self.hex_upper { format!("{b:02X}") } else { format!("{b:02x}") })
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            data.iter().map(|&b| hhd_core::encoding::decode_char(b, self.charset)).collect()
        };
        let warn_nul = !as_hex_dump && tab.column == Column::Text && data.contains(&0) && text.contains('\0');
        let clip_text = if warn_nul { text.replace('\0', "\u{FFFD}") } else { text };
        set_clipboard_text(parent, &clip_text);
        if warn_nul && self.notify_clipboard_filtered {
            info_box(
                parent,
                "HHD Hex Editor",
                "The text copied to the clipboard was filtered. It contained null characters (00h), which are interpreted in Windows' clipboard as text termination, and therefore they were replaced by \u{FFFD}.\n\nThis limitation only affects exchange with other applications, internally HxD uses its own clipboard that never filters.",
            );
        }
        self.status_message = format!("Copied {} byte(s)", e - s);
    }

    pub fn copy_selection_as(&mut self, parent: HWND, fmt: CopyAsFormat) {
        let Some(tab) = self.active_tab() else { return };
        let (s, e) = match tab.selection_range() {
            Some(r) => r,
            None => (tab.caret, (tab.caret + 1).min(tab.doc.len())),
        };
        if s >= e {
            return;
        }
        let data = tab.doc.read_range(s, e - s).unwrap_or_default();
        let title = tab.doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| tab.title());
        let text = format_copy_as(fmt, &data, s, &title, &local_stamp_now(), self.bytes_per_row, self.charset);
        set_clipboard_text(parent, &text);
        self.status_message = format!("Copied {} byte(s)", e - s);
    }

    pub fn copy_caret_offset(&mut self, parent: HWND) {
        if let Some(t) = self.active_tab() {
            let s = self.fmt_offset_h(t.caret);
            set_clipboard_text(parent, &s);
        }
    }

    pub fn cut_selection(&mut self, parent: HWND) {
        self.copy_selection(parent, false);
        self.delete_selection(parent);
    }

    pub fn paste(&mut self, parent: HWND, insert_mode: bool) {
        let Some(text) = get_clipboard_text(parent) else {
            self.status_message = "Clipboard contains no text".into();
            return;
        };
        let charset = self.charset;
        let (column, sel, caret) = match self.active_tab() {
            Some(t) => (t.column, t.selection_range(), t.caret),
            None => return,
        };
        let data: Vec<u8> = if column == Column::Text {
            text.chars().map(|c| encode_char(c, charset).unwrap_or(0)).collect()
        } else {
            let mut v = parse_hex_dump(&text);
            if v.is_empty() {
                if let Ok(v2) = parse_hex_pattern(text.trim()) {
                    v = v2;
                }
            }
            if v.is_empty() {
                error_box(
                    parent,
                    "Pasting is not possible, as the text in the clipboard contains invalid hex-values.\n\nIf you want to paste text, move to the text-column.",
                );
                return;
            }
            v
        };
        if data.is_empty() {
            self.status_message = "Clipboard text is not valid hex data".into();
            return;
        }
        let doc_len = self.active_tab().map(|t| t.doc.len()).unwrap_or(0);
        let start = sel.map(|(s, _)| s).unwrap_or(caret.min(doc_len));
        let data_len = data.len() as u64;
        let gated = insert_mode || sel.is_some() || start + data_len > doc_len;
        let apply = move |t: &mut Tab| {
            t.close_nibble_group();
            t.doc.set_edit_hint(start, 0);
            t.doc.begin_group();
            if let Some((s, e)) = sel {
                let _ = t.doc.delete(s, e - s);
            }
            let pos = start.min(t.doc.len());
            if insert_mode || pos >= t.doc.len() {
                let _ = t.doc.insert(pos, &data);
            } else {
                let room = (t.doc.len() - pos) as usize;
                if data.len() <= room {
                    let _ = t.doc.overwrite(pos, &data);
                } else {
                    let _ = t.doc.overwrite(pos, &data[..room]);
                    let _ = t.doc.insert(t.doc.len(), &data[room..]);
                }
            }
            t.doc.end_group();
            t.caret = (pos + data_len).min(t.doc.len());
            t.anchor = None;
            t.nibble_pos = 0;
        };
        if gated {
            self.confirm_size(parent, Box::new(apply));
        } else if let Some(tab) = self.active_tab_mut() {
            apply(tab);
        }
        let bpr = self.effective_bpr_pub();
        if let Some(t) = self.active_tab_mut() {
            t.ensure_visible(bpr);
        }
    }

    // -- undo/redo -------------------------------------------------------------------

    pub fn undo(&mut self) {
        if let Some(tab) = self.active_tab_mut() {
            tab.close_nibble_group();
            match tab.doc.undo() {
                Some(Some((off, nib))) => {
                    tab.caret = off.min(tab.doc.len());
                    tab.nibble_pos = if tab.caret >= tab.doc.len() { 0 } else { nib };
                    tab.anchor = None;
                }
                Some(None) => {
                    tab.anchor = None;
                }
                None => {}
            }
        }
    }

    pub fn redo(&mut self) {
        if let Some(tab) = self.active_tab_mut() {
            match tab.doc.redo() {
                Some(Some((off, nib))) => {
                    tab.caret = off.min(tab.doc.len());
                    tab.nibble_pos = if tab.caret >= tab.doc.len() { 0 } else { nib };
                    tab.anchor = None;
                }
                Some(None) => {
                    tab.anchor = None;
                }
                None => {}
            }
        }
    }

    // -- find / replace ---------------------------------------------------------------

    fn find_patterns(&self) -> Result<Vec<Vec<u8>>, String> {
        let p = &self.find_params;
        match p.tab {
            0 => {
                let t = p.text.trim();
                if t.is_empty() {
                    return Err("Enter a search pattern first".into());
                }
                if p.utf16 {
                    let mut out = Vec::new();
                    for u in t.encode_utf16() {
                        out.extend_from_slice(&u.to_le_bytes());
                    }
                    return Ok(vec![out]);
                }
                if p.case_insensitive || t.is_ascii() {
                    Ok(vec![t.bytes().collect()])
                } else {
                    let mut out = Vec::new();
                    for c in t.chars() {
                        match encode_char(c, self.charset) {
                            Some(b) => out.push(b),
                            None => return Err(format!("character {c:?} cannot be searched in this encoding")),
                        }
                    }
                    Ok(vec![out])
                }
            }
            1 => {
                let t = p.text.trim();
                if t.is_empty() {
                    return Err("Enter a search pattern first".into());
                }
                Ok(vec![parse_hex_pattern(t)?])
            }
            2 => {
                let bits = if p.bits == 0 { None } else { Some(p.bits) };
                let endian = if p.endian_big { Endian::Big } else { Endian::Little };
                encode_int_patterns(p.int_text.trim(), bits, endian)
            }
            _ => {
                // Float byte order follows the inspector (the float tab
                // has no endian combo); integer search keeps its combo.
                let endian = self.endian;
                let kind = match p.float_kind {
                    1 => FloatKind::Real48,
                    2 => FloatKind::F64,
                    3 => FloatKind::Float80,
                    _ => FloatKind::F32,
                };
                Ok(vec![encode_float_pattern(kind, &p.float_text, endian)?])
            }
        }
    }

    fn replacement_bytes_for(&self, sel_len: usize) -> Result<Vec<u8>, String> {
        let p = &self.find_params;
        match p.tab {
            1 => {
                let t = p.replace_text.trim_end_matches(['\r', '\n']);
                if t.trim().is_empty() {
                    Ok(Vec::new())
                } else {
                    parse_hex_pattern(t)
                }
            }
            2 => {
                let bits = sel_len as u32 * 8;
                if ![8, 16, 24, 32, 64].contains(&bits) {
                    return Err("selection size does not match an integer width".into());
                }
                let endian = if p.endian_big { Endian::Big } else { Endian::Little };
                let pats = encode_int_patterns(p.replace_text.trim(), Some(bits), endian)?;
                Ok(pats.into_iter().next().unwrap_or_default())
            }
            3 => {
                let endian = self.endian;
                let kind = match p.float_kind {
                    1 => FloatKind::Real48,
                    2 => FloatKind::F64,
                    3 => FloatKind::Float80,
                    _ => FloatKind::F32,
                };
                encode_float_pattern(kind, &p.replace_text, endian)
            }
            _ => {
                let t = p.replace_text.trim_end_matches(['\r', '\n']);
                if p.utf16 {
                    let mut out = Vec::new();
                    for u in t.encode_utf16() {
                        out.extend_from_slice(&u.to_le_bytes());
                    }
                    Ok(out)
                } else {
                    // non-ASCII must encode in the editor charset
                    let mut out = Vec::new();
                    for c in t.chars() {
                        match encode_char(c, self.charset) {
                            Some(b) => out.push(b),
                            None => {
                                if (c as u32) < 128 {
                                    out.push(c as u8);
                                } else {
                                    return Err(format!("character {c:?} cannot be encoded"));
                                }
                            }
                        }
                    }
                    Ok(out)
                }
            }
        }
    }

    fn find_display_text(&self) -> &str {
        match self.find_params.tab {
            2 => &self.find_params.int_text,
            3 => &self.find_params.float_text,
            _ => &self.find_params.text,
        }
    }

    fn search_hit(
        &self,
        tab: &Tab,
        pats: &[Vec<u8>],
        ci: bool,
        direction: usize, // 0 all 1 fwd 2 bwd
        inclusive: bool,
    ) -> Option<(Offset, usize)> {
        let doc = &tab.doc;
        let first_from = |from: Offset| -> Option<(Offset, usize)> {
            pats.iter()
                .filter_map(|p| find_all_from(doc, p, from, ci, Some(1)).ok().and_then(|mut h| h.pop()).map(|h| (h, p.len())))
                .min_by_key(|&(h, _)| h)
        };
        match direction {
            0 => first_from(0),
            2 => {
                let limit = match tab.selection_range() {
                    Some((s, _)) => s.saturating_sub(1) as i128,
                    None => tab.caret as i128 - 1,
                };
                let last_upto = |lim: i128| -> Option<(Offset, usize)> {
                    pats.iter()
                        .filter_map(|p| {
                            find_all_from(doc, p, 0, ci, None).ok().and_then(|all| {
                                all.into_iter().rev().find(|&h| (h as i128) <= lim).map(|h| (h, p.len()))
                            })
                        })
                        .max_by_key(|&(h, _)| h)
                };
                if limit >= 0 {
                    if let Some(hit) = last_upto(limit) {
                        return Some(hit);
                    }
                }
                pats.iter()
                    .filter_map(|p| find_all_from(doc, p, 0, ci, None).ok().and_then(|all| all.into_iter().rev().next().map(|h| (h, p.len()))))
                    .max_by_key(|&(h, _)| h)
            }
            _ => {
                let start = match tab.selection_range() {
                    Some((_, e)) => e,
                    None => {
                        if inclusive {
                            tab.caret
                        } else {
                            tab.caret + 1
                        }
                    }
                };
                first_from(start).or_else(|| {
                    let w = first_from(0);
                    match w {
                        Some((h, _)) if h == tab.caret && tab.selection_range().is_none() && start > 0 => first_from(h + 1),
                        other => other,
                    }
                })
            }
        }
    }

    fn finish_find(&mut self, found: Option<(Offset, usize)>) -> bool {
        match found {
            Some((hit, len)) => {
                let bpr = self.effective_bpr_pub();
                if let Some(tab) = self.active_tab_mut() {
                    tab.select_range_caret_first(hit, hit + len as u64);
                    tab.ensure_visible(bpr);
                }
                self.find_status = format!("Found at offset 0x{hit:X}");
                true
            }
            None => {
                let disp = self.find_display_text().to_string();
                self.find_status = format!("Can't find \"{disp}\"");
                false
            }
        }
    }

    pub fn do_find(&mut self, forward: bool, inclusive: bool) {
        let pats = match self.find_patterns() {
            Ok(p) => p,
            Err(e) => {
                self.find_status = e;
                return;
            }
        };
        let ci = self.find_params.case_insensitive && self.find_params.tab == 0;
        let dir = if forward { 1 } else { 2 };
        let found = {
            let Some(tab) = self.active_tab() else { return };
            self.search_hit(tab, &pats, ci, dir, inclusive)
        };
        self.finish_find(found);
    }

    pub fn do_find_direction(&mut self, parent: HWND) -> bool {
        let pats = match self.find_patterns() {
            Ok(p) => p,
            Err(e) => {
                self.find_status = e.clone();
                error_box(parent, &e);
                return false;
            }
        };
        let ci = self.find_params.case_insensitive && self.find_params.tab == 0;
        let dir = self.find_params.direction;
        let found = {
            let Some(tab) = self.active_tab() else { return false };
            self.search_hit(tab, &pats, ci, dir, true)
        };
        let ok = self.finish_find(found);
        if !ok {
            let disp = self.find_display_text().to_string();
            error_box(parent, &format!("Can't find \"{disp}\"."));
        }
        ok
    }

    pub fn do_search_all(&mut self, parent: HWND) {
        let pats = match self.find_patterns() {
            Ok(p) => p,
            Err(e) => {
                self.find_status = e.clone();
                error_box(parent, &e);
                self.focus_hex(parent);
                self.reset_blink();
                return;
            }
        };
        let ci = self.find_params.case_insensitive && self.find_params.tab == 0;
        let mut hits: Vec<(Offset, usize)> = Vec::new();
        if let Some(tab) = self.active_tab() {
            for p in &pats {
                if let Ok(all) = find_all_from(&tab.doc, p, 0, ci, None) {
                    for h in all {
                        hits.push((h, p.len()));
                    }
                }
            }
        }
        hits.sort_by_key(|&(h, _)| h);
        hits.dedup_by_key(|x| x.0);
        let last = hits.last().copied();
        self.search_results = hits;
        self.search_row = if self.search_results.is_empty() { None } else { Some(self.search_results.len() - 1) };
        self.results_tab = 1;
        self.show_results = true;
        if let Some((hit, len)) = last {
            let bpr = self.effective_bpr_pub();
            if let Some(tab) = self.active_tab_mut() {
                tab.select_range_caret_first(hit, hit + len as u64);
                tab.ensure_visible(bpr);
            }
        }
        self.find_status = format!("{} hit(s)", self.search_results.len());
        // Sync the dock tab control + list with the new state (mirrors the
        // View-menu pane toggle; without this the dock keeps painting the
        // stale Checksum tab with the old hit count).
        if !self.res_tab_hwnd.is_null() {
            unsafe {
                SendMessageW(self.res_tab_hwnd, TCM_SETCURSEL, 1, 0);
                let lbl = format!("Search ({} hits)", self.search_results.len());
                let buf = wide(&lbl);
                let mut tc = TCITEMW { mask: TCIF_TEXT, dwState: 0, dwStateMask: 0, pszText: buf.as_ptr() as *mut u16, cchTextMax: 0, iImage: -1, lParam: 0 };
                SendMessageW(self.res_tab_hwnd, TCM_SETITEMW, 1, &mut tc as *mut _ as isize);
            }
        }
        self.layout_all(parent);
        self.refresh_results_list();
    }

    fn apply_replace_range_now(&mut self, s: Offset, e: Offset, repl: &[u8]) {
        if let Some(tab) = self.active_tab_mut() {
            tab.close_nibble_group();
            tab.doc.set_edit_hint(s, 0);
            let _ = tab.doc.replace(s, e - s, repl);
            tab.caret = (s + repl.len() as u64).min(tab.doc.len());
            tab.anchor = None;
            tab.nibble_pos = 0;
        }
    }

    fn apply_replace_range(&mut self, parent: HWND, s: Offset, e: Offset, repl: Vec<u8>) {
        let size_changes = repl.len() as u64 != e - s;
        if size_changes && !self.confirm_size_suppress && !confirm_replace_size_box(parent) {
            if let Some(tab) = self.active_tab_mut() {
                tab.close_nibble_group();
                tab.doc.clear_edit_hint();
            }
            return;
        }
        self.apply_replace_range_now(s, e, &repl);
    }

    pub fn do_replace(&mut self, parent: HWND) -> bool {
        let pats = match self.find_patterns() {
            Ok(p) => p,
            Err(e) => {
                self.find_status = e.clone();
                error_box(parent, &e);
                return false;
            }
        };
        let ci = self.find_params.case_insensitive && self.find_params.tab == 0;
        let dir = self.find_params.direction;
        if self.find_params.prompt {
            return self.do_replace_prompted(parent, &pats, ci, dir);
        } else {
            // replace the currently selected occurrence if it matches,
            // otherwise find + replace
            let cur = self.active_tab().and_then(|t| t.selection_range());
            let target = match cur {
                Some((s, e)) if pats.iter().any(|p| p.len() as u64 == e - s) => Some((s, (e - s) as usize)),
                _ => {
                    let found = {
                        let Some(tab) = self.active_tab() else { return false };
                        self.search_hit(tab, &pats, ci, dir, true)
                    };
                    found
                }
            };
            let Some((hit, len)) = target else {
                let disp = self.find_display_text().to_string();
                error_box(parent, &format!("Can't find \"{disp}\"."));
                return false;
            };
            self.finish_find(Some((hit, len)));
            match self.replacement_bytes_for(len) {
                Ok(repl) => {
                    self.apply_replace_range(parent, hit, hit + len as u64, repl);
                    true
                }
                Err(e) => {
                    error_box(parent, &e);
                    false
                }
            }
        }
    }

    fn replacement_display_text(&self) -> String {
        self.find_params.replace_text.trim_end_matches(['\r', '\n']).trim().to_string()
    }

    /// Next hit after a prompted replacement, without wraparound.
    /// Forward/dir-All: first hit at/after `from`. Backward: last hit
    /// starting before `before`.
    fn find_next_no_wrap(&self, tab: &Tab, pats: &[Vec<u8>], ci: bool, dir: usize, from: Offset, before: Offset) -> Option<(Offset, usize)> {
        let doc = &tab.doc;
        if dir == 2 {
            pats.iter()
                .filter_map(|p| {
                    find_all_from(doc, p, 0, ci, None).ok().and_then(|all| {
                        all.into_iter().rev().find(|&h| h < before).map(|h| (h, p.len()))
                    })
                })
                .max_by_key(|&(h, _)| h)
        } else {
            pats.iter()
                .filter_map(|p| find_all_from(doc, p, from, ci, Some(1)).ok().and_then(|mut h| h.pop()).map(|h| (h, p.len())))
                .min_by_key(|&(h, _)| h)
        }
    }

    /// Remaining hits for prompted Replace-All: the current hit plus
    /// every later one in the search direction (no wraparound).
    fn collect_remaining_hits(&self, tab: &Tab, pats: &[Vec<u8>], ci: bool, dir: usize, cur: Offset) -> Vec<(Offset, usize)> {
        let doc = &tab.doc;
        let mut hits: Vec<(Offset, usize)> = Vec::new();
        if dir == 2 {
            for p in pats {
                if let Ok(all) = find_all_from(doc, p, 0, ci, None) {
                    for h in all.into_iter().filter(|&h| h <= cur) {
                        hits.push((h, p.len()));
                    }
                }
            }
        } else {
            for p in pats {
                if let Ok(all) = find_all_from(doc, p, cur, ci, None) {
                    for h in all {
                        hits.push((h, p.len()));
                    }
                }
            }
        }
        hits.sort_by_key(|&(h, _)| h);
        hits.dedup_by(|a, b| a.0 == b.0);
        hits
    }

    /// HxD prompted replace loop: Yes replaces and re-prompts at the
    /// next occurrence; No skips the current occurrence and ends the
    /// session (caret past the match); All replaces the current and
    /// all remaining occurrences without further prompts; Cancel
    /// aborts (earlier replacements stand).
    fn do_replace_prompted(&mut self, parent: HWND, pats: &[Vec<u8>], ci: bool, dir: usize) -> bool {
        let bpr = self.effective_bpr_pub();
        let first = {
            let Some(tab) = self.active_tab() else { return false };
            self.search_hit(tab, pats, ci, dir, true)
        };
        let Some((mut hit, mut len)) = first else {
            self.finish_find(None);
            let disp = self.find_display_text().to_string();
            error_box(parent, &format!("Can't find \"{disp}\"."));
            return false;
        };
        let search_disp = self.find_display_text().to_string();
        let repl_disp = self.replacement_display_text();
        let mut replaced = 0usize;
        loop {
            if let Some(tab) = self.active_tab_mut() {
                tab.select_range_caret_first(hit, hit + len as u64);
                tab.ensure_visible(bpr);
            }
            let repl = match self.replacement_bytes_for(len) {
                Ok(r) => r,
                Err(e) => {
                    error_box(parent, &e);
                    break;
                }
            };
            match replace_prompt_dialog(parent, &search_disp, &repl_disp) {
                ReplacePrompt::Yes => {
                    if repl.len() as u64 != len as u64 && !self.confirm_size_suppress && !confirm_replace_size_box(parent) {
                        break;
                    }
                    let next_from = hit + repl.len() as u64;
                    let prev_hit = hit;
                    self.apply_replace_range_now(hit, hit + len as u64, &repl);
                    replaced += 1;
                    let next = {
                        let Some(tab) = self.active_tab() else { break };
                        if dir == 2 {
                            self.find_next_no_wrap(tab, pats, ci, dir, 0, prev_hit)
                        } else {
                            self.find_next_no_wrap(tab, pats, ci, dir, next_from, 0)
                        }
                    };
                    match next {
                        Some((h, l)) => {
                            hit = h;
                            len = l;
                        }
                        None => break,
                    }
                }
                ReplacePrompt::No => {
                    if let Some(tab) = self.active_tab_mut() {
                        tab.anchor = None;
                        tab.caret = if dir == 2 { hit } else { hit + len as u64 }.min(tab.doc.len());
                        tab.nibble_pos = 0;
                        tab.ensure_visible(bpr);
                    }
                    break;
                }
                ReplacePrompt::All => {
                    let batch = {
                        let Some(tab) = self.active_tab() else { break };
                        self.collect_remaining_hits(tab, pats, ci, dir, hit)
                    };
                    let mut repls: Vec<Vec<u8>> = Vec::new();
                    let mut failed = false;
                    for &(_, l) in &batch {
                        match self.replacement_bytes_for(l) {
                            Ok(r) => repls.push(r),
                            Err(e) => {
                                error_box(parent, &e);
                                failed = true;
                                break;
                            }
                        }
                    }
                    if failed {
                        break;
                    }
                    let size_changes = batch.iter().zip(&repls).any(|(&(_, l), r)| r.len() != l);
                    if size_changes && !self.confirm_size_suppress && !confirm_replace_size_box(parent) {
                        break;
                    }
                    let count = batch.len();
                    if let Some(tab) = self.active_tab_mut() {
                        tab.close_nibble_group();
                        tab.doc.begin_group();
                        for ((off, l), r) in batch.iter().zip(repls.iter()).rev() {
                            let _ = tab.doc.replace(*off, *l as u64, r);
                        }
                        tab.doc.end_group();
                        tab.anchor = None;
                    }
                    replaced += count;
                    break;
                }
                ReplacePrompt::Cancel => break,
            }
        }
        if replaced > 0 {
            self.find_status = format!("Replaced {replaced} occurrence(s)");
        }
        self.update_status();
        self.invalidate_all();
        true
    }

    pub fn do_replace_all(&mut self, parent: HWND) {
        let pats = match self.find_patterns() {
            Ok(p) => p,
            Err(e) => {
                self.find_status = e.clone();
                error_box(parent, &e);
                self.focus_hex(parent);
                self.reset_blink();
                return;
            }
        };
        let ci = self.find_params.case_insensitive && self.find_params.tab == 0;
        let mut hits: Vec<(Offset, usize)> = Vec::new();
        if let Some(tab) = self.active_tab() {
            for p in &pats {
                if let Ok(all) = find_all_from(&tab.doc, p, 0, ci, None) {
                    for h in all {
                        hits.push((h, p.len()));
                    }
                }
            }
        }
        hits.sort_by_key(|&(h, _)| h);
        hits.dedup_by(|a, b| a.0 == b.0);
        if hits.is_empty() {
            let disp = self.find_display_text().to_string();
            error_box(parent, &format!("Can't find \"{disp}\"."));
            return;
        }
        // replacement lengths are per-hit (integer widths)
        let mut repls: Vec<Vec<u8>> = Vec::new();
        for &(_, len) in &hits {
            match self.replacement_bytes_for(len) {
                Ok(r) => repls.push(r),
                Err(e) => {
                    error_box(parent, &e);
                    return;
                }
            }
        }
        let size_changes = hits.iter().zip(&repls).any(|(&(_, len), r)| r.len() != len);
        let count = hits.len();
        let op: Box<dyn FnOnce(&mut Tab)> = Box::new(move |t: &mut Tab| {
            t.close_nibble_group();
            t.doc.begin_group();
            for (&(off, len), repl) in hits.iter().zip(repls.iter()).rev() {
                let _ = t.doc.replace(off, len as u64, repl);
            }
            t.doc.end_group();
            t.anchor = None;
        });
        if size_changes && !self.confirm_size_suppress && !confirm_replace_size_box(parent) {
            // aborted by user
        } else if let Some(tab) = self.active_tab_mut() {
            op(tab);
        }
        self.status_message = format!("Replaced {count} occurrence(s)");
    }

    // -- goto / select block ---------------------------------------------------------

    pub fn do_goto(&mut self, parent: HWND) {
        let (caret, len) = self.active_tab().map(|t| (t.caret, t.doc.len())).unwrap_or((0, 0));
        let global_idx = match self.offset_base { OffsetBase::Hex => 0, OffsetBase::Decimal => 1, OffsetBase::Octal => 2 };
        let base_idx = self.goto_base_mem.unwrap_or(global_idx);
        let init = match base_idx {
            1 => format!("{caret}"),
            2 => format!("{caret:o}"),
            _ => self.fmt_offset_h(caret),
        };
        // Validation happens inside the dialog (HxD keeps it open on
        // error); None target = silent end-mode overflow cancel.
        let Some((target, base_i, rel_i)) = goto_dialog(parent, &init, base_idx, self.goto_rel_mem, caret, len) else {
            self.focus_hex(parent);
            self.reset_blink();
            return;
        };
        self.goto_base_mem = Some(base_i);
        self.goto_rel_mem = rel_i;
        if let Some(off) = target {
            let bpr = self.effective_bpr_pub();
            if let Some(tab) = self.active_tab_mut() {
                tab.move_to_centered(off.min(len), bpr);
            }
        }
        // Back to the editor with the caret blinking at the target.
        self.focus_hex(parent);
        self.reset_blink();
        self.update_status();
        self.invalidate_all();
    }

    pub fn do_select_block(&mut self, parent: HWND) {
        let (from_s, to_s, use_len) = {
            match self.active_tab().and_then(|t| t.selection_range()) {
                Some((s, e)) => (
                    self.fmt_offset_h(s),
                    self.fmt_offset_h(e.saturating_sub(1).max(s)),
                    false,
                ),
                None => {
                    let c = self.active_tab().map(|t| t.caret).unwrap_or(0);
                    (self.fmt_offset_h(c), self.fmt_offset_h(c), false)
                }
            }
        };
        let base_idx = match self.offset_base { OffsetBase::Hex => 0, OffsetBase::Decimal => 1, OffsetBase::Octal => 2 };
        let len_doc = self.active_tab().map(|t| t.doc.len()).unwrap_or(0);
        // Validation happens inside the dialog (HxD keeps it open on
        // error); the result is (start, end_exclusive).
        let Some((from, end)) = select_block_dialog(parent, &from_s, &to_s, use_len, base_idx, len_doc) else {
            self.focus_hex(parent);
            self.reset_blink();
            return;
        };
        let bpr = self.effective_bpr_pub();
        if let Some(tab) = self.active_tab_mut() {
            if end > from {
                tab.select_range_caret_first(from, end);
            } else {
                // (len, len) marker: caret at EOF, no selection.
                tab.move_to(from, bpr, false);
            }
        }
        self.focus_hex(parent);
        self.reset_blink();
        self.update_status();
        self.invalidate_all();
    }

    // -- insert / fill ---------------------------------------------------------------

    pub fn do_insert_bytes(&mut self, parent: HWND) {
        let Some((pat, cnt)) = insert_bytes_dialog(parent, &self.pattern_text, &self.insert_count_text) else {
            return;
        };
        self.pattern_text = pat.clone();
        self.insert_count_text = cnt.clone();
        let pattern = match parse_hex_pattern(pat.trim()) {
            Ok(p) if !p.is_empty() => p,
            _ => {
                error_box(parent, "Invalid hex pattern.");
                return;
            }
        };
        let count: u64 = match cnt.trim().parse() {
            Ok(n) if n > 0 => n,
            _ => {
                error_box(parent, "Byte count must be greater than zero.");
                return;
            }
        };
        let (caret, len) = match self.active_tab() {
            Some(t) => (t.caret, t.doc.len()),
            None => return,
        };
        let pos = caret.min(len);
        let op: Box<dyn FnOnce(&mut Tab)> = Box::new(move |t: &mut Tab| {
            t.close_nibble_group();
            t.doc.set_edit_hint(pos, 0);
            let mut data = Vec::with_capacity(count.min(1 << 20) as usize);
            while (data.len() as u64) < count {
                let take = (pattern.len() as u64).min(count - data.len() as u64) as usize;
                data.extend_from_slice(&pattern[..take]);
                if (data.len() as u64) >= count {
                    break;
                }
            }
            let _ = t.doc.insert(pos, &data);
            t.caret = pos;
            t.anchor = None;
            t.nibble_pos = 0;
        });
        self.confirm_size(parent, op);
        let bpr = self.effective_bpr_pub();
        if let Some(t) = self.active_tab_mut() {
            t.ensure_visible(bpr);
        }
    }

    pub fn do_fill(&mut self, parent: HWND) {
        // Fill needs a selection (HxD menu/state); with none, act on
        // the caret byte so the dialog still does something visible.
        let has_sel = self.active_tab().and_then(|t| t.selection_range()).is_some();
        if !has_sel {
            self.status_message = "Fill selection: nothing selected".into();
            // still allow choosing passes for later (dialog OK applies
            // to caret byte)
        }
        let Some(passes) = fill_dialog(parent, &self.fill_passes) else { return };
        self.fill_passes = passes;
        let (s, e) = match self.active_tab().and_then(|t| t.selection_range()) {
            Some(r) => r,
            None => {
                let c = self.active_tab().map(|t| t.caret).unwrap_or(0);
                let l = self.active_tab().map(|t| t.doc.len()).unwrap_or(0);
                (c.min(l), (c + 1).min(l))
            }
        };
        if s >= e {
            return;
        }
        let passes = self.fill_passes.clone();
        let op: Box<dyn FnOnce(&mut Tab)> = Box::new(move |t: &mut Tab| {
            t.close_nibble_group();
            t.doc.set_edit_hint(s, 0);
            t.doc.begin_group();
            let mut seed = 0x1234_5678_9ABC_DEF0u64 ^ (s ^ e);
            for p in &passes {
                let data = fill_pass_data(p, e - s, &mut seed);
                let _ = t.doc.overwrite(s, &data);
            }
            t.doc.end_group();
        });
        if let Some(tab) = self.active_tab_mut() {
            op(tab);
        }
    }

    // -- inspector edit ----------------------------------------------------------------

    pub fn apply_inspector_edit(&mut self, parent: HWND, kind: ValueKind, text: &str, caret: Offset, byte_len: usize) {
        let bytes = match encode_value(kind.clone(), text, self.endian, self.hex_basis) {
            Ok(b) => b,
            Err(e) => {
                error_box(parent, &e);
                self.focus_hex(parent);
                self.reset_blink();
                return;
            }
        };
        if bytes.len() == byte_len {
            if let Some(tab) = self.active_tab_mut() {
                tab.close_nibble_group();
                tab.doc.set_edit_hint(caret, 0);
                let _ = tab.doc.overwrite(caret, &bytes);
            }
        } else {
            let bl = byte_len as u64;
            let data = bytes;
            let op: Box<dyn FnOnce(&mut Tab)> = Box::new(move |t: &mut Tab| {
                t.close_nibble_group();
                t.doc.set_edit_hint(caret.min(t.doc.len()), 0);
                let _ = t.doc.replace(caret, bl, &data);
            });
            self.confirm_size(parent, op);
        }
    }

    // -- checksums / statistics -----------------------------------------------------------

    fn ops_range(tab: &Tab) -> (Offset, u64, String) {
        match tab.selection_range() {
            Some((s, e)) => (s, e - s, format!("Selection 0x{s:X}..0x{e:X} ({} bytes)", e - s)),
            None => (0, tab.doc.len(), format!("Whole file ({} bytes)", tab.doc.len())),
        }
    }

    fn checksum_range(tab: &Tab, scope_selected: bool) -> (Offset, u64) {
        if scope_selected {
            if let Some((s, e)) = tab.selection_range() {
                return (s, e - s);
            }
        }
        (0, tab.doc.len())
    }

    /// Drop combo entries whose document was closed (HxD removes
    /// the entry with the document), keeping the selection valid
    /// and recomputing if the displayed document changed.
    pub fn purge_checksum_docs(&mut self) {
        let before = self.checksum_docs.clone();
        self.checksum_docs.retain(|id| self.tabs.iter().any(|t| t.id == *id));
        if self.checksum_docs.len() == before.len() {
            return;
        }
        let old_sel_doc = before.get(self.checksum_doc_sel).copied();
        if self.checksum_docs.is_empty() {
            self.checksum_doc_sel = 0;
            self.checksum_row = None;
            self.checksum_gen += 1;
            self.checksum_calculating = false;
        } else {
            self.checksum_doc_sel = self.checksum_doc_sel.min(self.checksum_docs.len() - 1);
            if old_sel_doc != self.checksum_docs.get(self.checksum_doc_sel).copied() {
                let main = self.main_hwnd;
                self.spawn_checksum_compute(main);
            }
        }
        self.refresh_results_list();
    }

    /// Tab activation does not affect the checksums pane (entries
    /// are per document); only closed documents drop out.
    pub fn check_active_tab_changed(&mut self) {
        self.purge_checksum_docs();
        self.refresh_results_list();
    }

    fn ensure_checksum_doc(&mut self, tab_id: u64) -> usize {
        if let Some(i) = self.checksum_docs.iter().position(|&id| id == tab_id) {
            i
        } else {
            self.checksum_docs.push(tab_id);
            self.checksum_docs.len() - 1
        }
    }

    /// (Re)compute the pane row for the combo-selected document
    /// with the last-used algorithm/scope/compare settings.
    pub fn spawn_checksum_compute(&mut self, main: HWND) {
        let Some(algo) = self.checksum_algo else { return };
        let Some(&doc_id) = self.checksum_docs.get(self.checksum_doc_sel) else { return };
        let Some(tab) = self.tabs.iter().find(|t| t.id == doc_id) else { return };
        if self.checksum_calculating {
            return;
        }
        let (s, l) = Self::checksum_range(tab, self.checksum_scope_selected);
        let snapshot = tab.doc.clone();
        self.checksum_gen += 1;
        let gen = self.checksum_gen;
        self.checksum_row = None;
        self.checksum_calculating = true;
        let main_addr = main as usize;
        std::thread::spawn(move || {
            let value = compute(&snapshot, s, l, algo)
                .unwrap_or_default()
                .to_ascii_uppercase();
            let boxed = Box::new(value);
            unsafe {
                PostMessageW(main_addr as HWND, WM_CHECKSUMS_DONE, Box::into_raw(boxed) as usize, gen as isize);
            }
        });
    }

    /// Analysis > Checksums...: the Generate dialog (HxD). On OK the
    /// settings become current, the active document joins the pane
    /// combo, and its row is computed.
    pub fn generate_checksums(&mut self, main: HWND) {
        let Some(tab) = self.active_tab() else { return };
        let tab_id = tab.id;
        let has_selection = tab.selection_range().is_some();
        let result = generate_checksums_dialog(main, &mut self.generate_state, has_selection);
        let Some((sel, scope_selected, compare_checked, compare_text)) = result else {
            return;
        };
        let algos = ChecksumAlgo::dialog_list(
            custom_checksum_algo(&self.generate_state.custom_checksum),
            custom_crc_algo(&self.generate_state.custom_crc),
        );
        let Some(&algo) = algos.get(sel) else { return };
        self.checksum_algo = Some(algo);
        self.checksum_scope_selected = scope_selected;
        self.checksum_compare = if compare_checked { Some(compare_text) } else { None };
        self.checksum_doc_sel = self.ensure_checksum_doc(tab_id);
        self.checksum_expected_visible = compare_checked;
        self.show_results = true;
        self.results_tab = 0;
        unsafe {
            SendMessageW(self.res_tab_hwnd, 0x130C, 0, 0); // TCM_SETCURSEL
        }
        self.save_settings_now();
        self.layout_all(main);
        self.refresh_results_list();
        self.spawn_checksum_compute(main);
    }

    /// Pane row Copy / Copy with details (HxD copies the checksum
    /// value in both cases, as probed live).
    pub fn copy_checksum_row(&mut self) {
        if let Some(row) = &self.checksum_row {
            let value = row.value.clone();
            set_clipboard_text(self.main_hwnd, &value);
        }
    }

    pub fn delete_checksum_row(&mut self) {
        self.checksum_row = None;
        self.refresh_results_list();
    }

    pub fn spawn_stats(&mut self, main: HWND) {
        let Some(tab) = self.active_tab() else { return };
        if self.stats_calculating {
            return;
        }
        let (s, l, scope) = Self::ops_range(tab);
        let snapshot = tab.doc.clone();
        self.stats_scope = scope;
        self.stats_calculating = true;
        self.stats_wanted = true;
        let main_addr = main as usize;
        std::thread::spawn(move || {
            let f = byte_frequencies(&snapshot, s, l).unwrap_or([0; 256]);
            let boxed = Box::new(f);
            unsafe {
                PostMessageW(main_addr as HWND, WM_STATS_DONE, Box::into_raw(boxed) as usize, 0);
            }
        });
    }

    pub fn on_checksums_done(&mut self, ptr: usize, gen: usize) {
        // Drop completions from a previous spawn (refreshed or
        // regenerated since): their value is stale, and they must
        // not clear the new computation's flag.
        let stale = gen as u64 != self.checksum_gen;
        if ptr != 0 {
            let boxed: Box<String> = unsafe { Box::from_raw(ptr as *mut _) };
            if !stale {
                if let Some(algo) = self.checksum_algo {
                    self.checksum_row = Some(ChecksumRow {
                        algo_label: algo.label(),
                        value: *boxed,
                        usage: algo.usage().to_string(),
                        expected: self.checksum_compare.clone(),
                    });
                    self.checksum_expected_visible = self.checksum_compare.is_some();
                }
            }
        }
        if !stale {
            self.checksum_calculating = false;
        }
    }

    pub fn on_stats_done(&mut self, parent: HWND, ptr: usize) {
        self.stats_calculating = false;
        if ptr == 0 {
            return;
        }
        let boxed: Box<[u64; 256]> = unsafe { Box::from_raw(ptr as *mut _) };
        let freq = *boxed;
        self.stats_freq = Some(freq);
        if self.stats_wanted {
            self.stats_wanted = false;
            self.status_message = String::new();
            self.show_results = true;
            self.results_tab = 2;
            if !self.res_tab_hwnd.is_null() {
                unsafe {
                    SendMessageW(self.res_tab_hwnd, TCM_SETCURSEL, 2, 0);
                }
            }
            self.layout_all(parent);
            self.invalidate_all();
        }
    }

    // -- import / export -------------------------------------------------------------------

    pub fn export_file(&mut self, parent: HWND, kind: &str) {
        let (digest_name, filter, def_ext) = match kind {
            "intel" => ("Intel HEX", "Intel HEX files (*.hex)\0*.hex\0All files (*.*)\0*.*\0", "hex"),
            "srecord" => ("Motorola S-Record", "S-Record files (*.srec)\0*.srec\0All files (*.*)\0*.*\0", "srec"),
            _ => ("C array", "C source files (*.c)\0*.c\0All files (*.*)\0*.*\0", "c"),
        };
        let Some(path) = save_filename(parent, &format!("Export {digest_name}"), filter, "export.out", def_ext) else {
            return;
        };
        let Some(tab) = self.active_tab() else { return };
        let (s, l) = match tab.selection_range() {
            Some((s, e)) => (s, e - s),
            None => (0, tab.doc.len()),
        };
        let result = (|| -> Result<(), String> {
            let mut f = std::fs::File::create(&path).map_err(|e| e.to_string())?;
            match kind {
                "intel" => export_intel_hex(&tab.doc, s, l, 0, self.export_intel_bpl, &mut f).map_err(|e| e.to_string()),
                "srecord" => export_srecord(&tab.doc, s, l, 0, self.export_srecord_bpl, &mut f).map_err(|e| e.to_string()),
                _ => {
                    let name = tab.doc.path().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "data".into());
                    export_c_array(&tab.doc, s, l, &name, src_bytes_per_line(self.export_src_chars_mode, self.export_src_chars, self.export_src_bytes), &mut f).map_err(|e| e.to_string())
                }
            }
        })();
        match result {
            Ok(()) => self.status_message = format!("Exported to {}", path.display()),
            Err(e) => error_box(parent, &format!("Export failed:\n{e}")),
        }
    }

    pub fn import_file(&mut self, parent: HWND, kind: &str) {
        let (title, filter) = match kind {
            "intel" => ("Import Intel HEX", "Intel HEX files (*.hex)\0*.hex\0All files (*.*)\0*.*\0"),
            "srecord" => ("Import Motorola S-Record", "S-Record files (*.srec)\0*.srec\0All files (*.*)\0*.*\0"),
            _ => ("Import ETL Extended", "ETL files (*.etl)\0*.etl\0All files (*.*)\0*.*\0"),
        };
        let Some(paths) = open_filename(parent, title, filter, false) else { return };
        let Some(path) = paths.into_iter().next() else { return };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                error_box(parent, &format!("Cannot read {}:\n{e}", path.display()));
                return;
            }
        };
        let doc = match kind {
            "intel" => import_intel_hex(&text),
            "srecord" => import_srecord(&text),
            _ => import_etl(&text),
        };
        match doc {
            Ok(doc) => {
                let title_o = path.file_name().map(|n| n.to_string_lossy().into_owned());
                self.new_tab(doc, title_o.as_deref().map(|_| title_o.clone().unwrap()));
                self.refresh_tabs();
                self.focus_hex(parent);
            }
            Err(e) => error_box(parent, &format!("Import failed:\n{e}")),
        }
    }

    pub fn save_selection(&mut self, parent: HWND) {
        let Some((s, e)) = self.active_tab().and_then(|t| t.selection_range()) else {
            self.status_message = "Save selection: nothing selected".into();
            return;
        };
        let Some(path) = save_filename(parent, "Save selection", "All files (*.*)\0*.*\0", "selection.bin", "") else { return };
        let tab = self.active_tab().unwrap();
        match std::fs::File::create(&path) {
            Ok(mut f) => match tab.doc.write_range(s, e - s, &mut f) {
                Ok(()) => self.status_message = format!("Saved {} byte(s) to {}", e - s, path.display()),
                Err(err) => error_box(parent, &format!("Save failed:\n{err}")),
            },
            Err(err) => error_box(parent, &format!("Save failed:\n{err}")),
        }
    }

    pub fn refresh_active(&mut self, parent: HWND) {
        if self.active_tab().map(|t| t.doc.is_ram()).unwrap_or(false) {
            if let Some(tab) = self.active_tab_mut() {
                tab.doc.refresh_ram();
            }
            self.status_message = "Refreshed".into();
            self.update_status();
            self.invalidate_hex();
            return;
        }
        let path = self.active_tab().and_then(|t| t.doc.path().map(|p| p.to_path_buf()));
        let Some(path) = path else { return };
        let modified = self.active_tab().map(|t| t.doc.is_modified()).unwrap_or(false);
        if modified {
            return;
        }
        match HexDocument::open_path(&path) {
            Ok(doc) => {
                if let Some(tab) = self.active_tab_mut() {
                    let caret = tab.caret.min(doc.len());
                    *tab = Tab::new(doc);
                    tab.caret = caret;
                    tab.title_override = None;
                }
                self.status_message = "Refreshed".into();
            }
            Err(e) => error_box(parent, &format!("Refresh failed:\n{e}")),
        }
    }

    // -- file tools -------------------------------------------------------------------------

    pub fn do_split(&mut self, parent: HWND) {
        let Some((src, base, numbered, part_size)) = split_dialog(parent) else { return };
        let src_path = PathBuf::from(&src);
        let len = std::fs::metadata(&src_path).map(|m| m.len()).unwrap_or(0);
        if part_size == 0 || len == 0 {
            error_box(parent, "Enter a file and a part size greater than zero.");
            return;
        }
        let base_path = PathBuf::from(&base);
        let count = split_part_count(len, part_size);
        let guessed = split_part_names(&base_path, count);
        let mut names: Vec<PathBuf> = Vec::new();
        if numbered {
            names = guessed;
        } else {
            for g in &guessed {
                let fname = g.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                match save_filename(parent, "Name for partial file", "All files (*.*)\0*.*\0", &fname, "") {
                    Some(p) => names.push(p),
                    None => {
                        self.status_message = "Split cancelled".into();
                        return;
                    }
                }
            }
        }
        match split_file(&src_path, part_size, &names) {
            Ok(written) => self.status_message = format!("Split into {} part(s)", written.len()),
            Err(e) => error_box(parent, &format!("Split failed:\n{e}")),
        }
    }

    pub fn do_concat(&mut self, parent: HWND) {
        let Some((files, output)) = concat_dialog(parent) else { return };
        if files.is_empty() || output.is_empty() {
            error_box(parent, "Select at least one input file and an output file.");
            return;
        }
        match concatenate_files(&files, &PathBuf::from(&output)) {
            Ok(n) => self.status_message = format!("Wrote {n} byte(s)"),
            Err(e) => error_box(parent, &format!("Concatenate failed:\n{e}")),
        }
    }

    pub fn do_shredder(&mut self, parent: HWND) {
        let Some((files, passes)) = shredder_dialog(parent) else { return };
        if files.is_empty() {
            error_box(parent, "Select at least one file to wipe.");
            return;
        }
        let list = files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n");
        let (ok, _) = confirm_box(
            parent,
            "Wipe securely",
            &format!("The following files will be overwritten and deleted:\n\n{list}\n\nContinue?"),
            "Wipe",
            false,
        );
        if !ok {
            return;
        }
        for f in &files {
            if let Err(e) = wipe_file(f, &passes) {
                error_box(parent, &format!("Wipe failed for {}:\n{e}", f.display()));
                return;
            }
        }
        self.status_message = format!("Wiped {} file(s)", files.len());
    }

    // -- compare ----------------------------------------------------------------------------

    pub fn do_compare_open(&mut self, parent: HWND) {
        let Some((p1, p2, vertical)) = compare_dialog(parent) else { return };
        let i1 = self.open_path_idx(PathBuf::from(&p1));
        let i2 = self.open_path_idx(PathBuf::from(&p2));
        let (Some(a), Some(b)) = (i1, i2) else {
            error_box(parent, "Could not open both data sources.");
            return;
        };
        let diffs = compute_diffs(self, a, b);
        let first = diffs.first().copied();
        self.compare = Some(crate::CompareState { a, b, vertical, diffs, idx: 0 });
        self.active = a;
        self.layout_all(parent);
        if let Some(off) = first {
            for (idx, w) in [(a, self.cmp_w_a), (b, self.cmp_w_b)] {
                let bpr = self.effective_bpr(w).max(1);
                if let Some(t) = self.tabs.get_mut(idx) {
                    t.move_to(off, bpr, false);
                }
            }
        }
        if let Some(cmp) = &self.compare {
            self.status_message = format!("Data comparison: {} differing byte(s) (F6 next, Shift+F6 previous)", cmp.diffs.len());
        }
        self.update_status();
        self.refresh_tabs();
        self.focus_hex(parent);
    }

    pub fn compare_cycle(&mut self, forward: bool) {
        let Some(cmp) = &mut self.compare else { return };
        if cmp.diffs.is_empty() {
            self.status_message = "Data comparison: no differences".into();
            self.update_status();
            return;
        }
        if forward {
            cmp.idx = (cmp.idx + 1) % cmp.diffs.len();
        } else if cmp.idx == 0 {
            cmp.idx = cmp.diffs.len() - 1;
        } else {
            cmp.idx -= 1;
        }
        let off = cmp.diffs[cmp.idx];
        let idx_now = cmp.idx;
        let total = cmp.diffs.len();
        let (ca, cb) = (cmp.a, cmp.b);
        for (idx, w) in [(ca, self.cmp_w_a), (cb, self.cmp_w_b)] {
            let bpr = self.effective_bpr(w).max(1);
            if let Some(t) = self.tabs.get_mut(idx) {
                t.move_to(off, bpr, false);
            }
        }
        self.status_message = format!("Diff at 0x{off:X} ({}/{total})", idx_now + 1);
        self.update_status();
        self.invalidate_hex();
    }

}

// -- helpers -----------------------------------------------------------------------------------

/// Bytes per line for C-array export from the Export options:
/// either the explicit byte count, or derived from a
/// characters-per-line budget ("0xXX, " = 6 chars per byte).
pub fn src_bytes_per_line(chars_mode: bool, chars: usize, bytes: usize) -> usize {
    if chars_mode {
        (chars / 6).max(1)
    } else {
        bytes.max(1)
    }
}

/// Write/remove the Explorer shell verbs (HxD Options > General
/// "Open with HHD"[/readonly]) under the current user.
pub fn apply_explorer_integration(open: bool, readonly: bool) {
    unsafe {
        use windows_sys::Win32::System::Registry::*;
        let exe = std::env::current_exe().unwrap_or_default();
        let exe_s = exe.display().to_string();
        let set_verb = |suffix: &str, label: &str, cmd: &str| {
            let key_path = format!(r"Software\Classes\*\shell\{}", suffix);
            let kp = wide(&key_path);
            let mut hkey: HKEY = std::ptr::null_mut();
            if RegCreateKeyW(HKEY_CURRENT_USER, kp.as_ptr(), &mut hkey) != ERROR_SUCCESS {
                return;
            }
            let lw = wide(label);
            RegSetValueExW(hkey, std::ptr::null(), 0, REG_SZ, lw.as_ptr() as *const u8, (lw.len() * 2) as u32);
            let cw = wide("command");
            let mut hcmd: HKEY = std::ptr::null_mut();
            if RegCreateKeyW(hkey, cw.as_ptr(), &mut hcmd) == ERROR_SUCCESS {
                let vw = wide(cmd);
                RegSetValueExW(hcmd, std::ptr::null(), 0, REG_SZ, vw.as_ptr() as *const u8, (vw.len() * 2) as u32);
                RegCloseKey(hcmd);
            }
            RegCloseKey(hkey);
        };
        let del_verb = |suffix: &str| {
            let key_path = format!(r"Software\Classes\*\shell\{}", suffix);
            let kp = wide(&key_path);
            RegDeleteTreeW(HKEY_CURRENT_USER, kp.as_ptr());
        };
        if open {
            set_verb("HHD.Win32.Open", "Open with HHD", &format!("\"{}\" \"%1\"", exe_s));
        } else {
            del_verb("HHD.Win32.Open");
        }
        if readonly {
            set_verb("HHD.Win32.OpenReadonly", "Open with HHD (readonly)", &format!("\"{}\" --readonly \"%1\"", exe_s));
        } else {
            del_verb("HHD.Win32.OpenReadonly");
        }
    }
}

pub fn backup_file(path: &Path) {
    let mut bak = path.as_os_str().to_os_string();
    bak.push(".bak");
    let _ = std::fs::copy(path, PathBuf::from(bak));
}

pub fn parse_base_value(text: &str, base: OffsetBase) -> Result<u64, String> {
    let t = text.trim();
    let (digits, radix) = match base {
        OffsetBase::Hex => {
            let d = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
            let d = d.strip_suffix('h').or_else(|| d.strip_suffix('H')).unwrap_or(d);
            (d, 16)
        }
        OffsetBase::Decimal => (t, 10),
        OffsetBase::Octal => (t, 8),
    };
    if digits.is_empty() {
        return Err("empty number".into());
    }
    u64::from_str_radix(digits, radix).map_err(|_| format!("invalid number: {text}"))
}

fn compute_diffs(app: &App, a: usize, b: usize) -> Vec<Offset> {
    let (Some(ta), Some(tb)) = (app.tabs.get(a), app.tabs.get(b)) else {
        return Vec::new();
    };
    let end = ta.doc.len().max(tb.doc.len());
    let mut out = Vec::new();
    let mut off = 0u64;
    while off < end {
        let chunk = (64 * 1024u64).min(end - off);
        let da = ta.doc.read_range(off, chunk).unwrap_or_default();
        let db = tb.doc.read_range(off, chunk).unwrap_or_default();
        for i in 0..chunk as usize {
            if da.get(i).copied() != db.get(i).copied() {
                out.push(off + i as u64);
            }
        }
        off += chunk;
    }
    out
}

fn fill_pass_data(p: &WipePass, len: u64, seed: &mut u64) -> Vec<u8> {
    let mut data = Vec::with_capacity(len.min(1 << 22) as usize);
    match p {
        WipePass::Hex(pat) => {
            if pat.is_empty() {
                return vec![0u8; len as usize];
            }
            while (data.len() as u64) < len {
                let take = (pat.len() as u64).min(len - data.len() as u64) as usize;
                data.extend_from_slice(&pat[..take]);
            }
        }
        WipePass::Random(lo, hi) => {
            let mut x = *seed | 1;
            for _ in 0..len {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let span = (*hi as u32 - *lo as u32) + 1;
                data.push(lo + (x % span as u64) as u8);
            }
            *seed = x;
        }
    }
    data
}

fn local_stamp_now() -> String {
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    extern "system" {
        fn GetLocalTime(st: *mut SystemTime);
    }
    let mut st = SystemTime { year: 0, month: 0, day_of_week: 0, day: 0, hour: 0, minute: 0, second: 0, milliseconds: 0 };
    unsafe { GetLocalTime(&mut st) };
    hhd_core::copyas::format_stamp(st.year as i64, st.month as u32, st.day as u32, st.hour as u32, st.minute as u32, st.second as u32)
}

// -- split / concat / shredder / compare dialogs -------------------------------------------------

const SPLIT_PRESETS: [(&str, u64); 6] = [
    ("5¼-Floppy disk (1200 KiB)", 1200 * 1024),
    ("3½-Floppy disk (1440 KiB)", 1440 * 1024),
    ("Zip 100 disk (100 MiB)", 100 * 1024 * 1024),
    ("Zip 200 disk (200 MiB)", 200 * 1024 * 1024),
    ("CD-ROM (650 MiB)", 650 * 1024 * 1024),
    ("CD-ROM (700 MiB)", 700 * 1024 * 1024),
];
const SPLIT_UNITS: [(&str, u64); 4] = [("Bytes", 1), ("KiB", 1024), ("MiB", 1 << 20), ("GiB", 1 << 30)];

pub struct SplitState {
    pub src: String,
    pub base: String,
    pub numbered: bool,
    pub preset: usize,
    pub custom: String,
    pub unit: usize,
}

impl DialogHandler for SplitState {
    fn command(&mut self, b: &Builder, id: i32, _c: u32) -> Option<i32> {
        match id {
            101 => {
                if let Some(p) = open_filename(b.hwnd, "File to split", "All files (*.*)\0*.*\0", false).and_then(|v| v.into_iter().next()) {
                    self.src = p.display().to_string();
                    set_text(b.get(10), &self.src);
                    if self.base.is_empty() {
                        self.base = format!("{}\\part", p.parent().map(|x| x.display().to_string()).unwrap_or_default());
                        set_text(b.get(11), &self.base);
                    }
                }
                None
            }
            102 => {
                if let Some(p) = save_filename(b.hwnd, "Base name for partial files", "All files (*.*)\0*.*\0", "part", "") {
                    self.base = p.display().to_string();
                    set_text(b.get(11), &self.base);
                }
                None
            }
            IDOK => {
                self.src = text_of(b.get(10));
                self.base = text_of(b.get(11));
                self.numbered = is_checked(b.get(20));
                self.preset = combo_sel(b.get(12)).max(0) as usize;
                self.custom = text_of(b.get(13));
                self.unit = combo_sel(b.get(14)).max(0) as usize;
                Some(IDOK)
            }
            _ => None,
        }
    }
}

pub fn split_dialog(parent: HWND) -> Option<(String, String, bool, u64)> {
    let st = SplitState { src: String::new(), base: String::new(), numbered: true, preset: 0, custom: "0".into(), unit: 0 };
    let preset_labels: Vec<&str> = std::iter::once("Custom").chain(SPLIT_PRESETS.iter().map(|(l, _)| *l)).collect();
    let unit_labels: Vec<&str> = SPLIT_UNITS.iter().map(|(l, _)| *l).collect();
    let (st, res) = run(parent, "Split file", 480, 300, st, move |b: &Builder, _s: &mut SplitState| {
        b.label("File to split:", 12, 10, 200, 18);
        b.edit(10, "", 12, 32, 380, 22);
        b.button(101, "...", 400, 31, 36, 24);
        b.label("Base name for partial files (incl. path):", 12, 62, 300, 18);
        b.edit(11, "", 12, 84, 380, 22);
        b.button(102, "...", 400, 83, 36, 24);
        b.groupbox("Naming pattern for partial files", 12, 114, 456, 56);
        b.radio(20, "Number consecutively", 24, 136, 220, 20, true, true);
        b.radio(21, "Prompt for name", 24, 156, 220, 20, false, false);
        // NOTE: radio 21 id differs; split command reads id 20's sibling
        // state through is_checked(20) — prompt mode = !numbered.
        b.groupbox("Size of partial files", 12, 178, 456, 70);
        b.combo(12, &preset_labels, 0, 24, 200, 320, 22);
        b.edit(13, "0", 24, 224, 110, 22);
        b.combo(14, &unit_labels, 0, 142, 224, 120, 22);
        b.def_button(IDOK, "OK", 304, 260, 76, 26);
        b.button(IDCANCEL, "Cancel", 388, 260, 76, 26);
    });
    if res != IDOK {
        return None;
    }
    let part_size = if st.preset == 0 {
        let v: u64 = st.custom.trim().parse().unwrap_or(0);
        v.saturating_mul(SPLIT_UNITS[st.unit.min(3)].1)
    } else {
        SPLIT_PRESETS[st.preset - 1].1
    };
    Some((st.src, st.base, st.numbered, part_size))
}

pub struct ListFilesState {
    pub files: Vec<PathBuf>,
    pub selected: Option<usize>,
    pub output: String,
    pub with_passes: bool,
    pub passes: Vec<WipePass>,
    pub pass_selected: usize,
    pub random: bool,
    pub hex: String,
    pub lo: String,
    pub hi: String,
}

impl ListFilesState {
    fn refresh(&self, b: &Builder) {
        let lb = b.get(10);
        unsafe {
            SendMessageW(lb, LB_RESETCONTENT, 0, 0);
            for f in &self.files {
                let wbuf = wide(&f.display().to_string());
                SendMessageW(lb, LB_ADDSTRING, 0, wbuf.as_ptr() as isize);
            }
            if let Some(i) = self.selected {
                SendMessageW(lb, 0x0186, i, 0);
            }
        }
        let pb = b.get(30);
        if !pb.is_null() {
            unsafe {
                SendMessageW(pb, LB_RESETCONTENT, 0, 0);
                for p in &self.passes {
                    let wbuf = wide(&pass_label(p));
                    SendMessageW(pb, LB_ADDSTRING, 0, wbuf.as_ptr() as isize);
                }
                if !self.passes.is_empty() {
                    SendMessageW(pb, 0x0186, self.pass_selected, 0);
                }
            }
        }
    }
    fn parse_pass(&self, b: &Builder) -> Result<WipePass, String> {
        if is_checked(b.get(41)) {
            let lo: u8 = text_of(b.get(42)).trim().parse().map_err(|_| "Random range bounds must be numbers (0-255)".to_string())?;
            let hi: u8 = text_of(b.get(44)).trim().parse().map_err(|_| "Random range bounds must be numbers (0-255)".to_string())?;
            if lo > hi {
                return Err("Random range minimum must not exceed maximum".into());
            }
            Ok(WipePass::Random(lo, hi))
        } else {
            parse_hex_pattern(text_of(b.get(43)).trim()).map(WipePass::Hex)
        }
    }
    fn commit_pass(&mut self, b: &Builder) -> Result<(), String> {
        if self.pass_selected < self.passes.len() {
            let p = self.parse_pass(b)?;
            self.passes[self.pass_selected] = p;
        }
        Ok(())
    }
    fn load_pass(&mut self, b: &Builder) {
        if let Some(p) = self.passes.get(self.pass_selected) {
            match p {
                WipePass::Hex(bytes) => {
                    self.random = false;
                    self.hex = bytes.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ");
                }
                WipePass::Random(lo, hi) => {
                    self.random = true;
                    self.lo = lo.to_string();
                    self.hi = hi.to_string();
                }
            }
        }
        set_checked(b.get(40), !self.random);
        set_checked(b.get(41), self.random);
        set_text(b.get(43), &self.hex);
        set_text(b.get(42), &self.lo);
        set_text(b.get(44), &self.hi);
        b.enable(43, !self.random);
        b.enable(42, self.random);
        b.enable(44, self.random);
    }
}

impl DialogHandler for ListFilesState {
    fn on_init(&mut self, b: &Builder) {
        self.refresh(b);
        self.load_pass(b);
    }
    fn command(&mut self, b: &Builder, id: i32, _c: u32) -> Option<i32> {
        match id {
            101 => {
                // Add...
                if let Some(paths) = open_filename(b.hwnd, "Add files", "All files (*.*)\0*.*\0", true) {
                    self.files.extend(paths);
                    self.refresh(b);
                }
                None
            }
            102 => {
                if let Some(i) = self.selected.take() {
                    if i < self.files.len() {
                        self.files.remove(i);
                    }
                }
                self.refresh(b);
                None
            }
            103 => {
                self.files.clear();
                self.selected = None;
                self.refresh(b);
                None
            }
            104 => {
                if let Some(i) = self.selected {
                    if i > 0 {
                        self.files.swap(i - 1, i);
                        self.selected = Some(i - 1);
                        self.refresh(b);
                    }
                }
                None
            }
            105 => {
                if let Some(i) = self.selected {
                    if i + 1 < self.files.len() {
                        self.files.swap(i, i + 1);
                        self.selected = Some(i + 1);
                        self.refresh(b);
                    }
                }
                None
            }
            106 => {
                if let Some(p) = save_filename(b.hwnd, "Output file", "All files (*.*)\0*.*\0", "output.bin", "") {
                    self.output = p.display().to_string();
                    set_text(b.get(50), &self.output);
                }
                None
            }
            110 => {
                let _ = self.commit_pass(b);
                if let Some(p) = self.parse_pass(b).ok() {
                    self.passes.push(p);
                    self.pass_selected = self.passes.len() - 1;
                    self.refresh(b);
                    self.load_pass(b);
                }
                None
            }
            111 => {
                if self.passes.len() > 1 && self.pass_selected < self.passes.len() {
                    self.passes.remove(self.pass_selected);
                    self.pass_selected = self.pass_selected.min(self.passes.len() - 1);
                    self.refresh(b);
                    self.load_pass(b);
                }
                None
            }
            112 => {
                self.passes = vec![WipePass::Hex(vec![0])];
                self.pass_selected = 0;
                self.refresh(b);
                self.load_pass(b);
                None
            }
            113 => {
                self.passes = vec![WipePass::Hex(vec![0]), WipePass::Hex(vec![0xFF]), WipePass::Random(0, 255)];
                self.pass_selected = 0;
                self.refresh(b);
                self.load_pass(b);
                None
            }
            40 | 41 => {
                let _ = self.commit_pass(b);
                self.random = is_checked(b.get(41));
                self.load_pass(b);
                None
            }
            IDOK => {
                if self.with_passes && !self.files.is_empty() && !self.passes.is_empty() {
                    if let Err(e) = self.commit_pass(b) {
                        error_box(b.hwnd, &e);
                        return None;
                    }
                }
                self.output = text_of(b.get(50));
                Some(IDOK)
            }
            _ => None,
        }
    }
    fn notify(&mut self, b: &Builder, hdr: &NMHDR) {
        const LBN_SELCHANGE: u32 = 1;
        if hdr.idFrom == 10 && hdr.code == LBN_SELCHANGE {
            let sel = unsafe { SendMessageW(b.get(10), 0x0188, 0, 0) };
            self.selected = if sel >= 0 && (sel as usize) < self.files.len() { Some(sel as usize) } else { None };
        }
        if hdr.idFrom == 30 && hdr.code == LBN_SELCHANGE {
            let _ = self.commit_pass(b);
            let sel = unsafe { SendMessageW(b.get(30), 0x0188, 0, 0) };
            if sel >= 0 && (sel as usize) < self.passes.len() {
                self.pass_selected = sel as usize;
                self.load_pass(b);
            }
        }
    }
}

fn file_list_dialog(parent: HWND, title: &str, with_output: bool, with_passes: bool) -> Option<ListFilesState> {
    let st = ListFilesState {
        files: Vec::new(),
        selected: None,
        output: String::new(),
        with_passes,
        passes: vec![WipePass::Hex(vec![0])],
        pass_selected: 0,
        random: false,
        hex: "00".into(),
        lo: "0".into(),
        hi: "255".into(),
    };
    let h = if with_passes { 430 } else if with_output { 330 } else { 300 };
    let (st, res) = run(parent, title, 520, h, st, move |b: &Builder, _s: &mut ListFilesState| {
        b.label("File list (in order)", 12, 8, 320, 18);
        b.listbox(10, 12, 28, 360, 120);
        b.button(104, "Up", 380, 28, 80, 24);
        b.button(105, "Down", 380, 56, 80, 24);
        b.button(101, "Add...", 12, 156, 80, 24);
        b.button(102, "Delete", 96, 156, 80, 24);
        b.button(103, "Clear", 180, 156, 80, 24);
        if with_output {
            b.label("Output file name:", 12, 192, 200, 18);
            b.edit(50, "", 12, 212, 420, 22);
            b.button(106, "...", 440, 211, 36, 24);
        }
        if with_passes {
            let y0 = 196;
            b.label("Passes", 12, y0, 170, 18);
            b.listbox(30, 12, y0 + 20, 170, 80);
            b.button(110, "Add", 12, y0 + 106, 80, 24);
            b.button(111, "Delete", 96, y0 + 106, 80, 24);
            b.groupbox("Fill pattern of pass", 196, y0, 312, 112);
            b.radio(40, "Hex-values:", 208, y0 + 24, 110, 20, true, true);
            b.edit(43, "00", 322, y0 + 22, 168, 22);
            b.radio(41, "Random bytes:", 208, y0 + 52, 130, 20, false, false);
            b.label("Range (decimal):", 208, y0 + 82, 110, 18);
            b.edit(42, "0", 322, y0 + 80, 56, 22);
            b.label("-", 382, y0 + 82, 12, 18);
            b.edit(44, "255", 398, y0 + 80, 56, 22);
            b.button(112, "Zerobytes", 12, y0 + 152, 110, 24);
            b.button(113, "DoD Sanitizing", 130, y0 + 152, 140, 24);
        }
        b.def_button(IDOK, "OK", 352, h - 36, 76, 26);
        b.button(IDCANCEL, "Cancel", 436, h - 36, 76, 26);
    });
    if res != IDOK {
        return None;
    }
    Some(st)
}

pub fn concat_dialog(parent: HWND) -> Option<(Vec<PathBuf>, String)> {
    let st = file_list_dialog(parent, "Concatenate files", true, false)?;
    Some((st.files, st.output))
}

pub fn shredder_dialog(parent: HWND) -> Option<(Vec<PathBuf>, Vec<WipePass>)> {
    let st = file_list_dialog(parent, "Wipe securely (Shredder)", false, true)?;
    Some((st.files, st.passes))
}

pub struct CompareState {
    pub p1: String,
    pub p2: String,
    pub vertical: bool,
}

impl DialogHandler for CompareState {
    fn command(&mut self, b: &Builder, id: i32, _c: u32) -> Option<i32> {
        match id {
            101 => {
                if let Some(p) = open_filename(b.hwnd, "1. Data source", "All files (*.*)\0*.*\0", false).and_then(|v| v.into_iter().next()) {
                    self.p1 = p.display().to_string();
                    set_text(b.get(10), &self.p1);
                }
                None
            }
            102 => {
                if let Some(p) = open_filename(b.hwnd, "2. Data source", "All files (*.*)\0*.*\0", false).and_then(|v| v.into_iter().next()) {
                    self.p2 = p.display().to_string();
                    set_text(b.get(11), &self.p2);
                }
                None
            }
            IDOK => {
                self.p1 = text_of(b.get(10));
                self.p2 = text_of(b.get(11));
                self.vertical = is_checked(b.get(20));
                Some(IDOK)
            }
            _ => None,
        }
    }
}

pub fn compare_dialog(parent: HWND) -> Option<(String, String, bool)> {
    let st = CompareState { p1: String::new(), p2: String::new(), vertical: true };
    let (st, res) = run(parent, "Data comparison", 480, 220, st, |b: &Builder, _s: &mut CompareState| {
        b.label("1. Data source:", 12, 10, 200, 18);
        b.edit(10, "", 12, 32, 380, 22);
        b.button(101, "...", 400, 31, 36, 24);
        b.label("2. Data source:", 12, 62, 200, 18);
        b.edit(11, "", 12, 84, 380, 22);
        b.button(102, "...", 400, 83, 36, 24);
        b.radio(20, "Tile vertically", 12, 116, 160, 20, true, true);
        b.radio(21, "Tile horizontally", 176, 116, 180, 20, false, false);
        b.def_button(IDOK, "Compare", 304, 180, 76, 26);
        b.button(IDCANCEL, "Cancel", 388, 180, 76, 26);
    });
    if res != IDOK {
        return None;
    }
    Some((st.p1, st.p2, st.vertical))
}
