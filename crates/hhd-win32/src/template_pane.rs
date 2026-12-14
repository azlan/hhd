//! Binary-template pane (Results dock -> Template tab) for the Win32
//! frontend: loads a .ksy or DSL template through hhd_core, flattens
//! the decoded field tree into TreeView rows and maps a row back to its
//! byte range for hex-view selection. The data model is GUI-free (the
//! tests below cover flattening and range clamping).

use hhd_core::template::{parse_template, FieldNode, Template, TemplateTree, TemplateValue};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::dialogs::{self, wide};
use crate::{actions, App};

/// Longest tree label; the rest of the info goes to the status line.
const LABEL_MAX: usize = 160;

/// Above this size, applying a template needs confirmation: the
/// template engine decodes an in-memory `&[u8]`, so the whole document
/// is materialised in RAM (unlike normal editing through the piece
/// table, whose RAM use grows with edits, not file size).
const LARGE_READ_CONFIRM_THRESHOLD: u64 = 256 * 1024 * 1024;

/// IDYES from the Yes/No message box.
const IDYES: i32 = 6;

pub fn needs_large_read_confirm(len: u64) -> bool {
    len > LARGE_READ_CONFIRM_THRESHOLD
}

/// Confirm a >256 MiB full-document read (template load and Reload
/// share it). Returns false when the user declines. One paragraph:
/// msg_box_yesno's label only fits ~3 lines.
pub fn confirm_large_read(main: HWND, len: u64) -> bool {
    if !needs_large_read_confirm(len) {
        return true;
    }
    let mib = len.div_ceil(1024 * 1024);
    let text = format!(
        "This document is {len} bytes ({mib} MiB). Applying a template reads the whole file into memory, which may use a lot of RAM. Continue?"
    );
    dialogs::msg_box_yesno(main, &text, "HHD Hex Editor") == IDYES
}

/// Per-tab template state. The tree is a snapshot of the document at
/// apply time; edits afterwards only set `stale` (no auto re-apply,
/// by design -- the user re-applies explicitly).
#[derive(Debug)]
pub struct TemplateState {
    pub path: PathBuf,
    pub template: Template,
    pub tree: TemplateTree,
    /// Flattened rows in TreeView insertion order; row index ==
    /// TVITEM.lParam, so selection lookups stay O(1).
    pub rows: Vec<TemplateRow>,
    pub stale: bool,
}

impl TemplateState {
    /// Decode the (already parsed) template over `data` and rebuild
    /// the display rows.
    pub fn apply(&mut self, data: &[u8]) {
        self.tree = self.template.apply(data);
        self.rows = flatten_tree(&self.tree);
        self.stale = false;
    }

    /// Name used in summaries ("png.ksy").
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

/// One TreeView row for a FieldNode.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateRow {
    pub label: String,
    /// Full line (type, offset, byte count, value, enum, error) shown
    /// in the status bar when the row is selected.
    pub detail: String,
    pub offset: u64,
    pub len: u64,
    pub depth: usize,
    pub has_children: bool,
    /// Formatted primitive value for leaf rows (same text as in
    /// label/detail); None for containers and value-less rows.
    pub value: Option<String>,
}

impl TemplateRow {
    /// "Copy line": the full detail line (unshortened).
    pub fn copy_line(&self) -> String {
        self.detail.clone()
    }

    /// "Copy value": the formatted value, if the row has one.
    pub fn copy_value(&self) -> Option<String> {
        self.value.clone()
    }

    /// "Copy offset": as shown in the row (0x00000008).
    pub fn copy_offset(&self) -> String {
        format!("0x{:08X}", self.offset)
    }
}

/// Read, parse (by extension) and apply a template to `data`.
pub fn load_template_file(path: &Path, data: &[u8]) -> Result<TemplateState, String> {
    let src = std::fs::read_to_string(path)
        .map_err(|e| format!("Cannot read template {}:\n{e}", path.display()))?;
    let is_ksy = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("ksy"));
    let parsed = if is_ksy {
        hhd_core::ksy::parse_ksy(&src)
    } else {
        parse_template(&src)
    };
    let template = parsed.map_err(|e| format!("Cannot parse template {}:\n{e}", path.display()))?;
    let mut state = TemplateState {
        path: path.to_path_buf(),
        template,
        tree: TemplateTree {
            fields: Vec::new(),
            consumed: 0,
            errors: Vec::new(),
        },
        rows: Vec::new(),
        stale: false,
    };
    state.apply(data);
    Ok(state)
}

/// Depth-first flatten of the field tree (pre-order, children directly
/// after their parent) into display rows.
pub fn flatten_tree(tree: &TemplateTree) -> Vec<TemplateRow> {
    let mut out = Vec::new();
    for field in &tree.fields {
        push_row(field, 0, &mut out);
    }
    out
}

fn push_row(node: &FieldNode, depth: usize, out: &mut Vec<TemplateRow>) {
    out.push(TemplateRow {
        label: shorten(&label_of(node), LABEL_MAX),
        detail: detail_of(node),
        offset: node.offset,
        len: node.len,
        depth,
        has_children: !node.children.is_empty(),
        value: if node.children.is_empty() {
            node.value
                .as_ref()
                .map(|v| format_value(v, &node.type_name))
        } else {
            None
        },
    });
    for child in &node.children {
        push_row(child, depth + 1, out);
    }
}

fn label_of(node: &FieldNode) -> String {
    let mut s = format!("{} {} @0x{:08X}", node.name, node.type_name, node.offset);
    if node.children.is_empty() {
        if let Some(value) = &node.value {
            s.push_str(" = ");
            s.push_str(&format_value(value, &node.type_name));
        }
    }
    if let Some(label) = &node.enum_label {
        s.push_str(&format!(" [{label}]"));
    }
    if node.error.is_some() {
        s.push_str(" <error>");
    }
    s
}

fn detail_of(node: &FieldNode) -> String {
    let mut s = format!(
        "{} {} @0x{:08X} ({} byte{})",
        node.name,
        node.type_name,
        node.offset,
        node.len,
        if node.len == 1 { "" } else { "s" }
    );
    if node.children.is_empty() {
        if let Some(value) = &node.value {
            s.push_str(" = ");
            s.push_str(&format_value(value, &node.type_name));
        }
    }
    if let Some(label) = &node.enum_label {
        s.push_str(&format!(" [{label}]"));
    }
    if let Some(error) = &node.error {
        s.push_str(" - error: ");
        s.push_str(error);
    }
    s
}

/// Minimum hex digits for a primitive value (u2 -> 4, u8 -> 16).
fn int_hex_width(type_name: &str) -> usize {
    let base = type_name.split('[').next().unwrap_or(type_name);
    let digits: String = base
        .chars()
        .skip(1)
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let bytes = digits.parse::<usize>().unwrap_or(8);
    (bytes * 2).max(2)
}

fn format_value(value: &TemplateValue, type_name: &str) -> String {
    match value {
        TemplateValue::UInt(v) => {
            let w = int_hex_width(type_name);
            format!("0x{v:0w$X} ({v})")
        }
        TemplateValue::Int(v) if *v >= 0 => {
            let w = int_hex_width(type_name);
            format!("{v} (0x{v:0w$X})")
        }
        TemplateValue::Int(v) => format!("{v}"),
        TemplateValue::Float(v) => format!("{v}"),
        TemplateValue::Bytes(bytes) => {
            let mut hex = bytes
                .iter()
                .take(16)
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ");
            if bytes.len() > 16 {
                hex.push_str(" ...");
            }
            hex
        }
        TemplateValue::Str(text) => shorten(&format!("\"{}\"", escape_text(text)), 80),
    }
}

fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => out.push_str(&format!("\\x{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

/// Map a row to a document range clamped to the current length. An
/// out-of-bounds offset degenerates to the caret at EOF (len 0).
pub fn selection_range(row: &TemplateRow, doc_len: u64) -> (u64, u64) {
    let start = row.offset.min(doc_len);
    let len = row.len.min(doc_len.saturating_sub(start));
    (start, len)
}

// -- App: template pane -------------------------------------------------------

impl App {
    /// Analysis > Load template...: pick a file, parse and apply it to
    /// the active document, then show the Template pane.
    pub fn load_template_dialog(&mut self, main: HWND) {
        let filter = "Templates (*.ksy;*.tpl;*.txt)\0*.ksy;*.tpl;*.txt\0Kaitai Struct (*.ksy)\0*.ksy\0All files (*.*)\0*.*\0";
        let Some(paths) = actions::open_filename(main, "Load template", filter, false) else {
            return;
        };
        if let Some(path) = paths.into_iter().next() {
            self.load_template_path(main, path);
        }
    }

    pub fn load_template_path(&mut self, main: HWND, path: PathBuf) {
        self.load_template_path_inner(main, path, false);
    }

    /// Startup restore of the remembered template (Settings
    /// `last_template`): only when `--template` was not given and
    /// the file exists. Silent: no dialogs ever; failures (incl.
    /// the >256 MiB large-read threshold, which is never read
    /// silently) leave only a status-line note.
    pub fn restore_last_template(&mut self, main: HWND) {
        if self.startup_template.is_some() || self.last_template.is_empty() {
            return;
        }
        let path = PathBuf::from(&self.last_template);
        if !path.is_file() {
            self.status_message = format!("Last template not found: {}", self.last_template);
            self.update_status();
            return;
        }
        self.load_template_path_inner(main, path, true);
    }

    fn load_template_path_inner(&mut self, main: HWND, path: PathBuf, silent: bool) {
        let (is_ram, len) = match self.active_tab() {
            Some(tab) => (tab.doc.is_ram(), tab.doc.len()),
            None => return,
        };
        if is_ram {
            if silent {
                self.status_message =
                    "Last template not restored: templates do not apply to RAM documents".into();
                self.update_status();
            } else {
                dialogs::info_box(
                    main,
                    "HHD Hex Editor",
                    "Templates apply to file documents; RAM tabs are not supported.",
                );
            }
            return;
        }
        if silent {
            if needs_large_read_confirm(len) {
                self.status_message = format!(
                    "Last template not auto-restored: document is {len} bytes (over 256 MiB)"
                );
                self.update_status();
                return;
            }
            // At or under the threshold confirm_large_read would
            // not prompt, so a silent restore needs no confirmation.
        } else if !confirm_large_read(main, len) {
            return;
        }
        // Limitation: hhd_core templates decode an in-memory &[u8], so
        // applying one materialises the full document here even though
        // HexDocument normally streams it through the piece table.
        let data = match self.active_tab() {
            Some(tab) => match tab.doc.read_range(0, len) {
                Ok(d) => d,
                Err(e) => {
                    if silent {
                        self.status_message = format!(
                            "Last template not restored: cannot read the document: {e}"
                        );
                        self.update_status();
                    } else {
                        actions::error_box(main, &format!("Cannot read the document:\n{e}"));
                    }
                    return;
                }
            },
            None => return,
        };
        let state = match load_template_file(&path, &data) {
            Ok(s) => s,
            Err(e) => {
                if silent {
                    self.status_message =
                        format!("Last template not restored: {}", e.replace('\n', " "));
                    self.update_status();
                } else {
                    actions::error_box(main, &e);
                }
                return;
            }
        };
        let summary = format!(
            "Template {}: {} field(s), {} of {} bytes decoded{}",
            state.file_name(),
            state.rows.len(),
            state.tree.consumed,
            len,
            if state.tree.errors.is_empty() {
                String::new()
            } else {
                format!(", {} error(s)", state.tree.errors.len())
            }
        );
        if let Some(tab) = self.active_tab_mut() {
            tab.template = Some(state);
        }
        // Remember for the next startup (Settings `last_template`,
        // shared with hhd-wayland); persisted via the usual
        // save-on-change / save-on-close settings mechanism below.
        self.last_template = path.to_string_lossy().into_owned();
        // Loading must reveal the pane on its Template tab; the other
        // pane tabs keep their own state untouched.
        self.show_results = true;
        self.results_tab = 3;
        unsafe {
            SendMessageW(self.res_tab_hwnd, TCM_SETCURSEL, 3, 0);
        }
        self.layout_all(main);
        self.refresh_results_list();
        self.status_message = summary;
        self.update_status();
        self.invalidate_all();
        self.save_settings_now();
    }

    /// Analysis > Close template / the pane's Close button: drop the
    /// active tab's template (the pane stays open, showing an empty
    /// tree).
    pub fn close_template(&mut self, main: HWND) {
        match self.active_tab_mut() {
            Some(tab) => tab.template = None,
            None => return,
        }
        // Closing manually also forgets the remembered template,
        // so it is not restored at the next startup.
        self.last_template.clear();
        self.save_settings_now();
        self.status_message = "Template closed".into();
        self.update_status();
        if self.show_results && self.results_tab == 3 {
            self.refresh_results_list();
        }
        let _ = main;
    }

    /// Template pane Reload button: re-read the active document and
    /// re-apply the currently loaded template (the template file
    /// itself is not re-read), clearing the stale flag. The 256 MiB
    /// full-read confirmation applies here too.
    pub fn reload_template(&mut self, main: HWND) {
        let (len, has_template) = match self.active_tab() {
            Some(tab) => (tab.doc.len(), tab.template.is_some()),
            None => return,
        };
        if !has_template {
            return;
        }
        if !confirm_large_read(main, len) {
            return;
        }
        // Limitation as in load_template_path: templates decode an
        // in-memory slice, so the full document is materialised.
        let data = match self.active_tab() {
            Some(tab) => match tab.doc.read_range(0, len) {
                Ok(d) => d,
                Err(e) => {
                    actions::error_box(main, &format!("Cannot read the document:\n{e}"));
                    return;
                }
            },
            None => return,
        };
        let summary = match self.active_tab_mut() {
            Some(tab) => {
                let Some(state) = tab.template.as_mut() else {
                    return;
                };
                state.apply(&data);
                format!(
                    "Template {} reloaded: {} field(s), {} of {} bytes decoded{}",
                    state.file_name(),
                    state.rows.len(),
                    state.tree.consumed,
                    len,
                    if state.tree.errors.is_empty() {
                        String::new()
                    } else {
                        format!(", {} error(s)", state.tree.errors.len())
                    }
                )
            }
            None => return,
        };
        self.refresh_template_tree();
        self.refresh_template_path_label();
        self.status_message = summary;
        self.update_status();
        self.invalidate_all();
    }

    /// Rebuild the TreeView from the active tab's template rows (called
    /// when the pane/tab becomes visible and after apply/close).
    pub fn refresh_template_tree(&mut self) {
        if self.res_tree.is_null() {
            return;
        }
        unsafe {
            SendMessageW(self.res_tree, TVM_DELETEITEM, 0, TVI_ROOT);
        }
        self.refresh_template_path_label();
        let Some(tab) = self.active_tab() else {
            return;
        };
        let Some(state) = &tab.template else {
            return;
        };
        let mut last_at_depth: Vec<HTREEITEM> = Vec::new();
        let mut expand: Vec<HTREEITEM> = Vec::new();
        for (index, row) in state.rows.iter().enumerate() {
            let parent = if row.depth == 0 {
                TVI_ROOT
            } else {
                last_at_depth
                    .get(row.depth - 1)
                    .copied()
                    .unwrap_or(TVI_ROOT)
            };
            let text = wide(&row.label);
            let mut ins = TVINSERTSTRUCTW {
                hParent: parent,
                hInsertAfter: TVI_LAST,
                Anonymous: TVINSERTSTRUCTW_0 {
                    item: TVITEMW {
                        mask: TVIF_TEXT | TVIF_PARAM | TVIF_CHILDREN,
                        hItem: 0,
                        state: 0,
                        stateMask: 0,
                        pszText: text.as_ptr() as *mut u16,
                        cchTextMax: 0,
                        iImage: 0,
                        iSelectedImage: 0,
                        cChildren: if row.has_children { 1 } else { 0 },
                        lParam: index as isize,
                    },
                },
            };
            let item = unsafe {
                SendMessageW(self.res_tree, TVM_INSERTITEMW, 0, &mut ins as *mut _ as isize)
            } as HTREEITEM;
            if row.depth >= last_at_depth.len() {
                last_at_depth.push(item);
            } else {
                last_at_depth.truncate(row.depth);
                last_at_depth.push(item);
            }
            if row.has_children && item != 0 {
                expand.push(item);
            }
        }
        // Expand after all inserts: expanding a parent before its
        // children exist leaves it collapsed with just a "+" button.
        for item in expand {
            unsafe {
                SendMessageW(self.res_tree, TVM_EXPAND, TVE_EXPAND as usize, item as isize);
            }
        }
    }

    /// Path/status line above the tree (also flags a stale snapshot).
    pub fn refresh_template_path_label(&self) {
        if !self.res_tpl_reload.is_null() {
            let has_template = self
                .active_tab()
                .and_then(|t| t.template.as_ref())
                .is_some();
            unsafe {
                EnableWindow(self.res_tpl_reload, has_template as i32);
            }
        }
        if self.res_tpl_path.is_null() {
            return;
        }
        let text = match self.active_tab().and_then(|t| t.template.as_ref()) {
            Some(state) => format!(
                "{}{}{}",
                state.path.display(),
                if state.tree.errors.is_empty() {
                    String::new()
                } else {
                    format!(" ({} decode error(s))", state.tree.errors.len())
                },
                if state.stale {
                    " (document changed - reload the template to refresh)"
                } else {
                    ""
                }
            ),
            None => "No template loaded".to_string(),
        };
        dialogs::set_text(self.res_tpl_path, &text);
    }

    /// TVN_SELCHANGED: select the node's byte range (len 0 -> caret)
    /// and show its full details in the status line.
    pub fn template_row_selected(&mut self) {
        let index = unsafe {
            let item =
                SendMessageW(self.res_tree, TVM_GETNEXTITEM, TVGN_CARET as usize, 0) as HTREEITEM;
            if item == 0 {
                return;
            }
            let mut tv = TVITEMW {
                mask: TVIF_PARAM,
                hItem: item,
                state: 0,
                stateMask: 0,
                pszText: std::ptr::null_mut(),
                cchTextMax: 0,
                iImage: 0,
                iSelectedImage: 0,
                cChildren: 0,
                lParam: 0,
            };
            if SendMessageW(self.res_tree, TVM_GETITEMW, 0, &mut tv as *mut _ as isize) == 0 {
                return;
            }
            tv.lParam as usize
        };
        let Some(tab) = self.active_tab() else {
            return;
        };
        let Some(state) = &tab.template else {
            return;
        };
        let Some(row) = state.rows.get(index) else {
            return;
        };
        let (start, len) = selection_range(row, tab.doc.len());
        let bpr = self.effective_bpr_pub();
        let detail = row.detail.clone();
        if let Some(tab) = self.active_tab_mut() {
            if len == 0 {
                tab.move_to(start, bpr, false);
            } else {
                tab.select_range_caret_first(start, start + len);
            }
            tab.ensure_visible(bpr);
        }
        self.status_message = detail;
        self.update_status();
        self.invalidate_hex();
    }

    fn template_row_at_item(&self, item: HTREEITEM) -> Option<TemplateRow> {
        if item == 0 || self.res_tree.is_null() {
            return None;
        }
        let index = unsafe {
            let mut tv = TVITEMW {
                mask: TVIF_PARAM,
                hItem: item,
                state: 0,
                stateMask: 0,
                pszText: std::ptr::null_mut(),
                cchTextMax: 0,
                iImage: 0,
                iSelectedImage: 0,
                cChildren: 0,
                lParam: 0,
            };
            if SendMessageW(self.res_tree, TVM_GETITEMW, 0, &mut tv as *mut _ as isize) == 0 {
                return None;
            }
            tv.lParam as usize
        };
        self.active_tab()?
            .template
            .as_ref()?
            .rows
            .get(index)
            .cloned()
    }

    /// Tree right-click menu: Copy line / Copy value / Copy offset for
    /// the clicked row (no menu on empty space; Copy value is greyed
    /// for rows without a primitive value). The clicked row is
    /// selected first, so the copy target matches the selection.
    pub fn template_tree_context_menu(&mut self, main: HWND) {
        if self.res_tree.is_null() {
            return;
        }
        const MI_COPY_LINE: i32 = 90911;
        const MI_COPY_VALUE: i32 = 90912;
        const MI_COPY_OFFSET: i32 = 90913;
        unsafe {
            let mut screen_pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut screen_pt);
            let mut client_pt = screen_pt;
            ScreenToClient(self.res_tree, &mut client_pt);
            let mut hit = TVHITTESTINFO {
                pt: client_pt,
                flags: 0,
                hItem: 0,
            };
            let item = SendMessageW(self.res_tree, TVM_HITTEST, 0, &mut hit as *mut _ as isize)
                as HTREEITEM;
            if item == 0 {
                return;
            }
            SendMessageW(self.res_tree, TVM_SELECTITEM, TVGN_CARET as usize, item as isize);
            let Some(row) = self.template_row_at_item(item) else {
                return;
            };
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            AppendMenuW(menu, MF_STRING, MI_COPY_LINE as usize, wide("Copy line").as_ptr());
            let value_flags = if row.value.is_some() {
                MF_STRING
            } else {
                MF_STRING | MF_GRAYED
            };
            AppendMenuW(menu, value_flags, MI_COPY_VALUE as usize, wide("Copy value").as_ptr());
            AppendMenuW(menu, MF_STRING, MI_COPY_OFFSET as usize, wide("Copy offset").as_ptr());
            let cmd = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_RIGHTBUTTON,
                screen_pt.x,
                screen_pt.y,
                0,
                main,
                std::ptr::null(),
            );
            DestroyMenu(menu);
            let text = match cmd {
                MI_COPY_LINE => Some(row.copy_line()),
                MI_COPY_VALUE => row.copy_value(),
                MI_COPY_OFFSET => Some(row.copy_offset()),
                _ => None,
            };
            if let Some(text) = text {
                actions::set_clipboard_text(main, &text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, type_name: &str, offset: u64, len: u64) -> FieldNode {
        FieldNode {
            name: name.into(),
            type_name: type_name.into(),
            offset,
            len,
            value: None,
            children: Vec::new(),
            error: None,
            enum_label: None,
        }
    }

    #[test]
    fn flatten_is_preorder_with_depth_and_children_flags() {
        let mut parent = node("chunks", "chunk[1]", 8, 16);
        let mut child = node("length", "u4", 8, 4);
        child.value = Some(TemplateValue::UInt(13));
        parent.children.push(child);
        parent.children.push(node("crc", "u4", 20, 4));
        let tree = TemplateTree {
            fields: vec![node("magic", "u4", 0, 4), parent],
            consumed: 24,
            errors: Vec::new(),
        };
        let rows = flatten_tree(&tree);
        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows.iter()
                .map(|r| (r.depth, r.has_children))
                .collect::<Vec<_>>(),
            vec![(0, false), (0, true), (1, false), (1, false)]
        );
        assert!(rows[1].label.starts_with("chunks chunk[1] @0x00000008"));
        assert_eq!(rows[2].offset, 8);
        assert_eq!(rows[2].len, 4);
        // Container row has no value; leaf carries the formatted one.
        assert_eq!(rows[1].value, None);
        assert_eq!(rows[2].value.as_deref(), Some("0x0000000D (13)"));
    }

    #[test]
    fn labels_carry_value_enum_and_error() {
        let mut magic = node("magic", "u4", 0, 4);
        magic.value = Some(TemplateValue::UInt(0x8950_4E47));
        let mut kind = node("kind", "u1", 4, 1);
        kind.value = Some(TemplateValue::UInt(2));
        kind.enum_label = Some("PNG".into());
        let mut bad = node("tail", "u8", 6, 0);
        bad.error = Some("out of bounds".into());
        let tree = TemplateTree {
            fields: vec![magic, kind, bad],
            consumed: 5,
            errors: vec!["tail: out of bounds".into()],
        };
        let rows = flatten_tree(&tree);
        assert_eq!(
            rows[0].label,
            "magic u4 @0x00000000 = 0x89504E47 (2303741511)"
        );
        assert!(rows[1].label.ends_with("[PNG]"));
        assert!(rows[2].label.ends_with("<error>"));
        assert!(rows[2].detail.contains("out of bounds"));
    }

    #[test]
    fn long_labels_are_shortened() {
        let mut bytes = node("data", "bytes[64]", 0, 64);
        bytes.value = Some(TemplateValue::Bytes(vec![0xAB; 64]));
        let rows = flatten_tree(&TemplateTree {
            fields: vec![bytes],
            consumed: 64,
            errors: Vec::new(),
        });
        assert!(rows[0].label.chars().count() <= LABEL_MAX);
        assert!(rows[0].label.ends_with("..."));
    }

    #[test]
    fn copy_helpers_use_detail_value_and_offset() {
        let row = TemplateRow {
            label: "magic u4 @0x00000000 = 0x89504E47 (2303741511)".into(),
            detail: "magic u4 @0x00000000 (4 bytes) = 0x89504E47 (2303741511)".into(),
            offset: 8,
            len: 4,
            depth: 0,
            has_children: false,
            value: Some("0x89504E47 (2303741511)".into()),
        };
        assert_eq!(row.copy_line(), row.detail);
        assert_eq!(row.copy_value().as_deref(), Some("0x89504E47 (2303741511)"));
        assert_eq!(row.copy_offset(), "0x00000008");
        let parent = TemplateRow {
            value: None,
            has_children: true,
            ..row.clone()
        };
        assert_eq!(parent.copy_value(), None);
        assert_eq!(parent.copy_line(), row.detail);
    }

    #[test]
    fn selection_range_clamps_to_document() {
        let row = TemplateRow {
            label: String::new(),
            detail: String::new(),
            offset: 8,
            len: 4,
            depth: 0,
            has_children: false,
            value: None,
        };
        assert_eq!(selection_range(&row, 24), (8, 4));
        // Range crosses EOF: clamped length.
        assert_eq!(selection_range(&row, 10), (8, 2));
        // Offset past EOF: caret at EOF, nothing selected.
        assert_eq!(selection_range(&row, 4), (4, 0));
        let mut zero = row.clone();
        zero.len = 0;
        assert_eq!(selection_range(&zero, 24), (8, 0));
    }

    #[test]
    fn dsl_and_ksy_dispatch_by_extension() {
        let dir = std::env::temp_dir().join("hhd-win32-template-test");
        std::fs::create_dir_all(&dir).unwrap();
        let dsl = dir.join("sample.tpl");
        std::fs::write(&dsl, "meta:\n  endian: be\nseq:\n  - u2 width\n").unwrap();
        let ksy = dir.join("sample.ksy");
        std::fs::write(
            &ksy,
            "meta:\n  endian: be\nseq:\n  - id: width\n    type: u2\n",
        )
        .unwrap();
        let data = [0x12, 0x34];
        for path in [&dsl, &ksy] {
            let state = load_template_file(path, &data).unwrap();
            assert_eq!(state.rows.len(), 1);
            assert_eq!(state.tree.consumed, 2);
            assert!(
                state.rows[0].label.contains("0x1234 (4660)"),
                "{}",
                state.rows[0].label
            );
            assert!(!state.stale);
        }
        let _ = std::fs::remove_file(&dsl);
        let _ = std::fs::remove_file(&ksy);
    }

    #[test]
    fn large_read_confirm_threshold_is_256_mib() {
        assert_eq!(LARGE_READ_CONFIRM_THRESHOLD, 256 * 1024 * 1024);
        assert!(!needs_large_read_confirm(0));
        assert!(!needs_large_read_confirm(LARGE_READ_CONFIRM_THRESHOLD - 1));
        assert!(!needs_large_read_confirm(LARGE_READ_CONFIRM_THRESHOLD));
        assert!(needs_large_read_confirm(LARGE_READ_CONFIRM_THRESHOLD + 1));
        assert!(needs_large_read_confirm(u64::MAX));
    }

    #[test]
    fn parse_errors_report_line_numbers() {
        let dir = std::env::temp_dir().join("hhd-win32-template-test");
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("bad.tpl");
        std::fs::write(&bad, "seq:\n  - nope x\n").unwrap();
        let err = load_template_file(&bad, &[]).unwrap_err();
        assert!(err.contains("line 2"), "{err}");
        let _ = std::fs::remove_file(&bad);
    }
}