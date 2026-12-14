//! HHD hex editor -- pure Win32 frontend (no toolkit, no resource
//! script): one main window with native menu/toolbar/tab/status
//! controls, a custom GDI hex view, a painted data-inspector pane
//! and a bottom Results pane, laid out after live HxD screenshots.
//! All byte work goes through `hhd_core`; this binary only owns
//! windows, painting and input translation. On non-Windows targets
//! this crate compiles to a stub (see crates/hhd-win32/README.md).

#![cfg_attr(windows, windows_subsystem = "windows")]
#![recursion_limit = "512"]

#[cfg(not(windows))]
fn main() {
    eprintln!("hhd-win32 is a Windows-only frontend; build hhd-wayland on this platform.");
}

#[cfg(windows)]
mod actions;
#[cfg(windows)]
mod dialogs;
#[cfg(windows)]
mod editor;
#[cfg(windows)]
mod hexview;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod tab;
#[cfg(windows)]
mod template_pane;

#[cfg(windows)]
use actions::*;
#[cfg(windows)]
use dialogs::{wide, DialogHandler, FindParams};
#[cfg(windows)]
use settings::{Settings, VisibleColumns};
#[cfg(windows)]
use tab::{Column, Tab};
#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::time::Instant;
#[cfg(windows)]
use windows_sys::Win32::Foundation::*;
#[cfg(windows)]
use windows_sys::Win32::Graphics::Gdi::*;
#[cfg(windows)]
use windows_sys::Win32::UI::Controls::*;
#[cfg(windows)]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[cfg(windows)]
pub fn get_key_state(vk: u16) -> bool {
    unsafe { GetKeyState(vk as i32) < 0 }
}

// -- command / control ids ---------------------------------------------------

pub const IDM_NEW: i32 = 20001;
pub const IDM_OPEN: i32 = 20002;
pub const IDM_CLOSE_TAB: i32 = 20003;
pub const IDM_SAVE: i32 = 20004;
pub const IDM_SAVE_AS: i32 = 20005;
pub const IDM_SAVE_ALL: i32 = 20006;
pub const IDM_CLOSE_ALL: i32 = 20007;
pub const IDM_SAVE_SEL: i32 = 20008;
pub const IDM_IMP_SREC: i32 = 20010;
pub const IDM_IMP_INTEL: i32 = 20011;
pub const IDM_IMP_ETL: i32 = 20012;
pub const IDM_EXP_INTEL: i32 = 20013;
pub const IDM_EXP_SREC: i32 = 20014;
pub const IDM_EXP_C: i32 = 20015;
pub const IDM_EXIT: i32 = 20017;
pub const IDM_UNDO: i32 = 20100;
pub const IDM_REDO: i32 = 20106;
pub const IDM_CUT: i32 = 20101;
pub const IDM_COPY: i32 = 20102;
pub const IDM_PASTE_INS: i32 = 20103;
pub const IDM_PASTE_WRITE: i32 = 20104;
pub const IDM_DELETE: i32 = 20105;
pub const IDM_COPYAS0: i32 = 20110; // ..20119
pub const IDM_INSERT_BYTES: i32 = 20130;
pub const IDM_FILL: i32 = 20131;
pub const IDM_SELECT_BLOCK: i32 = 20132;
pub const IDM_SELECT_ALL: i32 = 20133;
pub const IDM_COPY_OFFSET: i32 = 20134;
pub const IDM_FIND: i32 = 20200;
pub const IDM_REPLACE: i32 = 20201;
pub const IDM_FIND_NEXT: i32 = 20202;
pub const IDM_FIND_PREV: i32 = 20203;
pub const IDM_GOTO: i32 = 20204;
pub const IDM_ADAPT: i32 = 20300;
pub const IDM_BPR_DIALOG: i32 = 20301;
pub const IDM_ENC0: i32 = 20320; // ..20323 charset submenu
pub const IDM_BASE0: i32 = 20330; // ..20332 offset base
pub const IDM_VIS0: i32 = 20340; // ..20342 visible columns
pub const IDM_GROUP0: i32 = 20350; // ..20354 byte group
pub const IDM_INSP_TOGGLE: i32 = 20360;
pub const IDM_CHECKSUM_PANE: i32 = 20361;
pub const IDM_SEARCH_PANE: i32 = 20362;
pub const IDM_NEXT_TOOL: i32 = 20363;
pub const IDM_PREV_TOOL: i32 = 20364;
pub const IDM_REFRESH: i32 = 20365;
pub const IDM_END_COMPARE: i32 = 20366;
pub const IDM_CHECKSUM_SHOW: i32 = 20367; // Analysis > Checksums... (Generate dialog)
pub const IDM_STATS_PANE: i32 = 20368;
pub const IDM_TEMPLATE_PANE: i32 = 20369;
pub const IDM_STATS: i32 = 20400;
pub const IDM_COMPARE: i32 = 20402;
pub const IDM_TEMPLATE_LOAD: i32 = 20403;
pub const IDM_TEMPLATE_CLOSE: i32 = 20404;
pub const IDM_STUB_MEM: i32 = 20500;
pub const IDM_STUB_DISK: i32 = 20501;
pub const IDM_STUB_DISKIMG: i32 = 20502;
pub const IDM_CONCAT: i32 = 20503;
pub const IDM_SPLIT: i32 = 20504;
pub const IDM_SHREDDER: i32 = 20505;
pub const IDM_OPTIONS: i32 = 20506;
pub const IDM_MEM_SECTIONS: i32 = 20507;
pub const IDM_STUB_ACTIVATE: i32 = 20603;
pub const IDM_STUB_TILEV: i32 = 20600;
pub const IDM_STUB_TILEH: i32 = 20601;
pub const IDM_STUB_CASCADE: i32 = 20602;
pub const IDM_ABOUT: i32 = 20702;
pub const IDM_RECENT0: i32 = 20800; // ..20809
pub const IDM_DOC0: i32 = 20900; // .. dynamic

pub const IDC_TB_NEW: i32 = 3001;
pub const IDC_TB_OPEN: i32 = 3002;
pub const IDC_TB_SAVE: i32 = 3003;
pub const IDC_TB_SAVEAS: i32 = 3004;
pub const IDC_TB_UNDO: i32 = 3005;
pub const IDC_TB_REDO: i32 = 3006;
pub const IDC_TB_FIND: i32 = 3007;
pub const IDC_TB_GOTO: i32 = 3008;
pub const IDC_TB_INSP: i32 = 3009;
pub const IDC_ADAPT: i32 = 3010;

pub const IDC_HEX: i32 = 4001;
pub const IDC_HEX2: i32 = 4043;
pub const IDC_SPLITTER: i32 = 4003;
pub const IDC_TABS: i32 = 4004;
pub const IDC_BPR_COMBO: i32 = 4040;
pub const IDC_CHARSET_COMBO: i32 = 4041;
pub const IDC_BASE_COMBO: i32 = 4042;
pub const IDC_RES_TABS: i32 = 4010;
pub const IDC_RES_DOC: i32 = 4011;
pub const IDC_RES_REFRESH: i32 = 4012;
pub const IDC_RES_LIST: i32 = 4013;
pub const IDC_RES_EXPECTED: i32 = 4014;
pub const IDC_RES_TPL_OPEN: i32 = 4015;
pub const IDC_RES_TPL_CLOSE: i32 = 4016;
pub const IDC_RES_CLOSE: i32 = 4017;
pub const IDC_RES_TEMPLATE_TREE: i32 = 4018;
pub const IDC_RES_TPL_PATH: i32 = 4019;
pub const IDC_RES_TPL_RELOAD: i32 = 4024;
pub const IDC_INSP_FIRST: i32 = 4020;
pub const IDC_INSP_PREV: i32 = 4021;
pub const IDC_INSP_NEXT: i32 = 4022;
pub const IDC_INSP_LAST: i32 = 4023;
pub const IDC_ENDIAN_L: i32 = 4030;
pub const IDC_ENDIAN_B: i32 = 4031;
pub const IDC_HEXBASIS: i32 = 4032;

#[cfg(windows)]
pub struct CompareState {
    pub a: usize,
    pub b: usize,
    pub vertical: bool,
    pub diffs: Vec<u64>,
    pub idx: usize,
}

/// One displayed Generate-checksums result row.
#[cfg(windows)]
#[derive(Debug, Clone)]
pub struct ChecksumRow {
    pub algo_label: String,
    /// Uppercase hex, as HxD displays and copies it.
    pub value: String,
    pub usage: String,
    /// Compare text this row was computed against (None = no compare).
    pub expected: Option<String>,
}

#[cfg(windows)]
pub struct App {
    pub tabs: Vec<Tab>,
    pub active: usize,
    // live settings (mirrored to Settings on save)
    pub bytes_per_row: usize,
    pub charset: hhd_core::encoding::TextCharset,
    pub offset_base: hhd_core::document::OffsetBase,
    pub adapt_width: bool,
    pub visible_columns: VisibleColumns,
    pub byte_group: usize,
    pub hex_upper: bool,
    pub create_backup: bool,
    pub endian: hhd_core::inspector::Endian,
    pub hex_basis: bool,
    pub show_inspector: bool,
    pub show_results: bool,
    pub confirm_size_suppress: bool,
    pub recent_files: Vec<PathBuf>,
    pub untitled_counter: usize,
    pub status_message: String,

    pub find_params: FindParams,
    pub find_status: String,
    /// Go-to dialog radio memory (HxD remembers last-used base/mode
    /// for the session; None base = fall back to the global base).
    pub goto_base_mem: Option<usize>,
    pub goto_rel_mem: usize,

    pub inspector_selected: usize,
    pub inspector_scroll: usize,
    pub inspector_caret: Option<u64>,

    pub caret_blink_on: bool,
    pub blink_last: Instant,
    pub mode_seg_last_click: Option<Instant>,

    pub compare: Option<CompareState>,

    pub search_results: Vec<(u64, usize)>,
    pub search_row: Option<usize>,
    pub results_tab: usize,

    /// Generate-checksums pane (HxD model): documents a checksum
    /// was generated for (tab ids, first-generation order), the
    /// combo selection, and the last-used generation settings.
    /// The pane shows one row: the current algorithm applied to
    /// the combo-selected document (recomputed on combo change /
    /// Refresh, exactly like HxD).
    pub checksum_docs: Vec<u64>,
    pub checksum_doc_sel: usize,
    pub checksum_algo: Option<hhd_core::checksum::ChecksumAlgo>,
    pub checksum_scope_selected: bool,
    pub checksum_compare: Option<String>,
    pub checksum_row: Option<ChecksumRow>,
    /// Expected-result row visibility (HxD shows it when a compare
    /// is active, and in the initial empty pane).
    pub checksum_expected_visible: bool,
    pub checksum_calculating: bool,
    /// Generation of the latest checksum spawn; completions
    /// from older generations are dropped (tab switched).
    pub checksum_gen: u64,
    /// Generate-dialog state (selection, compare, custom params).
    pub generate_state: dialogs::GenerateState,
    pub stats_calculating: bool,
    pub stats_wanted: bool,
    pub stats_freq: Option<[u64; 256]>,
    pub stats_hover: Option<usize>,
    /// Histogram chart rect in main-window coords (set by layout).
    pub res_stats_rect: (i32, i32, i32, i32),
    /// Cached bar brushes (HGDIOBJ as usize), built lazily.
    pub stats_brushes: Vec<usize>,
    pub stats_scope: String,

    pub fill_passes: Vec<hhd_core::filetools::WipePass>,
    pub pattern_text: String,
    pub insert_count_text: String,

    // window handles
    pub main_hwnd: HWND,
    pub hex_hwnd: HWND,
    pub hex2_hwnd: HWND,
    pub insp_hwnd: HWND,
    pub splitter_hwnd: HWND,
    pub tabs_hwnd: HWND,
    pub status_hwnd: HWND,
    pub bpr_combo: HWND,
    pub charset_combo: HWND,
    pub base_combo: HWND,
    pub adapt_btn: HWND,
    pub tb_buttons: Vec<HWND>,
    pub res_tab_hwnd: HWND,
    pub res_doc: HWND,
    pub res_refresh: HWND,
    pub res_list: HWND,
    pub res_expected: HWND,
    pub res_expected_label: HWND,
    /// Template pane: native TreeView + path line + Open/Close.
    pub res_tree: HWND,
    pub res_tpl_open: HWND,
    pub res_tpl_close: HWND,
    pub res_tpl_reload: HWND,
    pub res_tpl_path: HWND,
    pub res_icons: HIMAGELIST,
    pub insp_nav: [HWND; 4],
    pub insp_endian_l: HWND,
    pub insp_endian_b: HWND,
    pub insp_hexbasis: HWND,
    pub insp_groupbox: HWND,
    pub accel: HACCEL,
    pub menu_bar: HMENU,

    // metrics
    pub dpi: u32,
    pub char_w: i32,
    pub row_h: i32,
    pub hex_font: HFONT,
    pub ui_font: HFONT,
    pub ui_font_bold: HFONT,
    pub hex_client_w: i32,
    pub hex_client_h: i32,
    pub cmp_w_a: i32,
    pub cmp_w_b: i32,

    // layout (logical units)
    pub inspector_w: i32,
    pub results_h: i32,
    // main window placement, physical px (w/h 0 = not set yet)
    pub window_x: i32,
    pub window_y: i32,
    pub window_w: i32,
    pub window_h: i32,
    pub window_maximized: bool,

    pub drag_anchor: Option<u64>,
    pub mouse_dragging: bool,
    pub hover_btn: i32,
    pub startup_readonly: bool,
    /// `--template <file>` CLI argument, applied after the window
    /// is created (the pane controls must exist first).
    pub startup_template: Option<std::path::PathBuf>,
    /// Last successfully loaded template path (Settings
    /// `last_template`, shared key with hhd-wayland); restored
    /// at startup when `--template` was not given.
    pub last_template: String,
    // Options-dialog state mirrored from Settings
    pub open_maximized: bool,
    pub parallel_instances: bool,
    pub config_mode: String,
    pub theme: String,
    pub warn_disk_write: bool,
    pub open_disks_readonly: bool,
    pub notify_clipboard_filtered: bool,
    pub notify_text_filtered: bool,
    pub explorer_open: bool,
    pub explorer_readonly: bool,
    pub font_family: String,
    pub font_size: f32,
    pub font_path: String,
    pub font_loaded_path: String,
    pub font_cache: std::collections::HashMap<(bool, bool, bool), HFONT>,
    pub fmt_offset_fg: [u8; 4],
    pub fmt_data_fg: [u8; 4],
    pub fmt_data_odd_fg: [u8; 4],
    pub fmt_modified_fg: [u8; 4],
    pub fmt_sel_bg: [u8; 4],
    pub fmt_sel_fg: [u8; 4],
    pub fmt_offset_bg: [u8; 4],
    pub fmt_data_bg: [u8; 4],
    pub fmt_data_odd_bg: [u8; 4],
    pub fmt_modified_bg: [u8; 4],
    pub fmt_offset_bold: bool,
    pub fmt_data_bold: bool,
    pub fmt_data_odd_bold: bool,
    pub fmt_modified_bold: bool,
    pub fmt_offset_italic: bool,
    pub fmt_data_italic: bool,
    pub fmt_data_odd_italic: bool,
    pub fmt_modified_italic: bool,
    pub fmt_offset_underline: bool,
    pub fmt_data_underline: bool,
    pub fmt_data_odd_underline: bool,
    pub fmt_modified_underline: bool,
    pub inspector_hidden: Vec<String>,
    pub inspector_order: Vec<String>,
    pub inspector_renames: Vec<(String, String)>,
    pub export_intel_bpl: usize,
    pub export_srecord_bpl: usize,
    pub export_src_chars_mode: bool,
    pub export_src_chars: usize,
    pub export_src_bytes: usize,
    pub split_drag_x: i32,
    pub split_drag_w: i32,
}

#[cfg(windows)]
impl App {
    pub fn new(initial: Vec<PathBuf>) -> Self {
        let saved = settings::load_settings(&settings::settings_path());
        let mut app = App {
            tabs: Vec::new(),
            active: 0,
            bytes_per_row: saved.bytes_per_row,
            charset: saved.charset,
            offset_base: saved.offset_base,
            adapt_width: saved.adapt_width,
            visible_columns: saved.visible_columns,
            byte_group: saved.byte_group,
            hex_upper: saved.hex_upper,
            create_backup: saved.create_backup,
            endian: saved.endian,
            hex_basis: saved.hex_basis,
            show_inspector: saved.show_inspector,
            show_results: saved.show_results,
            confirm_size_suppress: !saved.ask_on_size_change,
            recent_files: saved.recent_files,
            untitled_counter: 1,
            status_message: String::new(),
            find_params: FindParams {
                tab: saved.find_tab,
                text: saved.find_text.clone(),
                replace_text: saved.replace_text.clone(),
                int_text: saved.find_int_text.clone(),
                float_text: saved.find_float_text.clone(),
                case_insensitive: saved.find_case_insensitive,
                utf16: saved.find_utf16,
                bits: saved.find_int_bits,
                endian_big: saved.find_endian == hhd_core::inspector::Endian::Big,
                float_kind: match saved.find_float_kind {
                    hhd_core::search::FloatKind::F32 => 0,
                    hhd_core::search::FloatKind::Real48 => 1,
                    hhd_core::search::FloatKind::F64 => 2,
                    hhd_core::search::FloatKind::Float80 => 3,
                },
                direction: saved.find_direction,
                prompt: saved.replace_prompt,
            },
            find_status: String::new(),
            goto_base_mem: None,
            goto_rel_mem: 0,
            inspector_selected: 0,
            inspector_scroll: 0,
            inspector_caret: None,
            caret_blink_on: true,
            blink_last: Instant::now(),
            mode_seg_last_click: None,
            compare: None,
            search_results: Vec::new(),
            search_row: None,
            results_tab: 0,
            checksum_docs: Vec::new(),
            checksum_doc_sel: 0,
            checksum_algo: None,
            checksum_scope_selected: false,
            checksum_compare: None,
            checksum_row: None,
            checksum_expected_visible: false,
            checksum_calculating: false,
            checksum_gen: 0,
            generate_state: dialogs::GenerateState {
                algo_sel: if saved.checksum_algo >= 0 { Some(saved.checksum_algo as usize) } else { None },
                compare_checked: false,
                compare_text: String::new(),
                custom_checksum: dialogs::CustomChecksumParams {
                    result_bits: saved.checksum_result_bits,
                    addend_bits: saved.checksum_addend_bits,
                    big_endian: saved.checksum_big_endian,
                },
                custom_crc: dialogs::CustomCrcParams {
                    width: saved.checksum_crc_width,
                    poly: saved.checksum_crc_poly,
                    init: saved.checksum_crc_init,
                    refin: saved.checksum_crc_refin,
                    refout: saved.checksum_crc_refout,
                    xorout: saved.checksum_crc_xorout,
                },
            },
            stats_calculating: false,
            stats_wanted: false,
            stats_freq: None,
            stats_hover: None,
            res_stats_rect: (0, 0, 0, 0),
            stats_brushes: Vec::new(),
            stats_scope: String::new(),
            fill_passes: vec![hhd_core::filetools::WipePass::Hex(vec![0])],
            pattern_text: String::new(),
            insert_count_text: String::new(),
            main_hwnd: 0 as HWND,
            hex_hwnd: 0 as HWND,
            hex2_hwnd: 0 as HWND,
            insp_hwnd: 0 as HWND,
            splitter_hwnd: 0 as HWND,
            tabs_hwnd: 0 as HWND,
            status_hwnd: 0 as HWND,
            bpr_combo: 0 as HWND,
            charset_combo: 0 as HWND,
            base_combo: 0 as HWND,
            adapt_btn: 0 as HWND,
            tb_buttons: Vec::new(),
            res_tab_hwnd: 0 as HWND,
            res_doc: 0 as HWND,
            res_refresh: 0 as HWND,
            res_list: 0 as HWND,
            res_expected: 0 as HWND,
            res_expected_label: 0 as HWND,
            res_tree: 0 as HWND,
            res_tpl_open: 0 as HWND,
            res_tpl_close: 0 as HWND,
            res_tpl_reload: 0 as HWND,
            res_tpl_path: 0 as HWND,
            res_icons: 0 as HIMAGELIST,
            insp_nav: [0 as HWND; 4],
            insp_endian_l: 0 as HWND,
            insp_endian_b: 0 as HWND,
            insp_hexbasis: 0 as HWND,
            insp_groupbox: 0 as HWND,
            accel: 0 as HACCEL,
            menu_bar: 0 as HMENU,
            dpi: 96,
            char_w: 8,
            row_h: 16,
            hex_font: 0 as HFONT,
            ui_font: 0 as HFONT,
            ui_font_bold: 0 as HFONT,
            hex_client_w: 0,
            hex_client_h: 0,
            cmp_w_a: 0,
            cmp_w_b: 0,
            inspector_w: saved.inspector_w,
            results_h: saved.results_h,
            window_x: saved.window_x,
            window_y: saved.window_y,
            window_w: saved.window_w,
            window_h: saved.window_h,
            window_maximized: saved.window_maximized,
            drag_anchor: None,
            mouse_dragging: false,
            hover_btn: 0,
            startup_readonly: std::env::args().any(|a| a == "--readonly"),
            startup_template: None,
            last_template: saved.last_template.clone(),
            open_maximized: saved.open_maximized,
            parallel_instances: saved.parallel_instances,
            config_mode: saved.config_mode.clone(),
            theme: saved.theme.clone(),
            warn_disk_write: saved.warn_disk_write,
            open_disks_readonly: saved.open_disks_readonly,
            notify_clipboard_filtered: saved.notify_clipboard_filtered,
            notify_text_filtered: saved.notify_text_filtered,
            explorer_open: saved.explorer_open,
            explorer_readonly: saved.explorer_readonly,
            font_family: saved.font_family.clone(),
            font_size: saved.font_size,
            font_path: saved.font_path.clone(),
            font_loaded_path: String::new(),
            font_cache: std::collections::HashMap::new(),
            fmt_offset_fg: saved.fmt_offset_fg,
            fmt_data_fg: saved.fmt_data_fg,
            fmt_data_odd_fg: saved.fmt_data_odd_fg,
            fmt_modified_fg: saved.fmt_modified_fg,
            fmt_sel_bg: saved.fmt_sel_bg,
            fmt_sel_fg: saved.fmt_sel_fg,
            fmt_offset_bg: saved.fmt_offset_bg,
            fmt_data_bg: saved.fmt_data_bg,
            fmt_data_odd_bg: saved.fmt_data_odd_bg,
            fmt_modified_bg: saved.fmt_modified_bg,
            fmt_offset_bold: saved.fmt_offset_bold,
            fmt_data_bold: saved.fmt_data_bold,
            fmt_data_odd_bold: saved.fmt_data_odd_bold,
            fmt_modified_bold: saved.fmt_modified_bold,
            fmt_offset_italic: saved.fmt_offset_italic,
            fmt_data_italic: saved.fmt_data_italic,
            fmt_data_odd_italic: saved.fmt_data_odd_italic,
            fmt_modified_italic: saved.fmt_modified_italic,
            fmt_offset_underline: saved.fmt_offset_underline,
            fmt_data_underline: saved.fmt_data_underline,
            fmt_data_odd_underline: saved.fmt_data_odd_underline,
            fmt_modified_underline: saved.fmt_modified_underline,
            inspector_hidden: saved.inspector_hidden.clone(),
            inspector_order: saved.inspector_order.clone(),
            inspector_renames: saved.inspector_renames.clone(),
            export_intel_bpl: saved.export_intel_bpl,
            export_srecord_bpl: saved.export_srecord_bpl,
            export_src_chars_mode: saved.export_src_chars_mode,
            export_src_chars: saved.export_src_chars,
            export_src_bytes: saved.export_src_bytes,
            split_drag_x: 0,
            split_drag_w: 0,
        };
        for p in initial {
            if p.is_file() {
                let _ = app.open_path_idx(p);
            }
        }
        if app.startup_readonly {
            for t in &mut app.tabs {
                t.readonly = true;
            }
        }
        if app.tabs.is_empty() {
            app.new_tab(hhd_core::document::HexDocument::new_empty(), None);
        }
        app
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }
    pub fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    pub fn current_settings(&self) -> Settings {
        let fp = &self.find_params;
        Settings {
            ask_on_size_change: !self.confirm_size_suppress,
            offset_base: self.offset_base,
            bytes_per_row: self.bytes_per_row,
            charset: self.charset,
            show_inspector: self.show_inspector,
            show_results: self.show_results,
            adapt_width: self.adapt_width,
            visible_columns: self.visible_columns,
            byte_group: self.byte_group,
            recent_files: self.recent_files.clone(),
            hex_upper: self.hex_upper,
            create_backup: self.create_backup,
            endian: self.endian,
            hex_basis: self.hex_basis,
            inspector_w: self.inspector_w,
            results_h: self.results_h,
            window_x: self.window_x,
            window_y: self.window_y,
            window_w: self.window_w,
            window_h: self.window_h,
            window_maximized: self.window_maximized,
            find_text: fp.text.clone(),
            replace_text: fp.replace_text.clone(),
            find_tab: fp.tab,
            find_case_insensitive: fp.case_insensitive,
            find_direction: fp.direction,
            find_utf16: fp.utf16,
            find_int_text: fp.int_text.clone(),
            find_int_bits: fp.bits,
            find_endian: if fp.endian_big { hhd_core::inspector::Endian::Big } else { hhd_core::inspector::Endian::Little },
            find_float_text: fp.float_text.clone(),
            find_float_kind: match fp.float_kind {
                1 => hhd_core::search::FloatKind::Real48,
                2 => hhd_core::search::FloatKind::F64,
                3 => hhd_core::search::FloatKind::Float80,
                _ => hhd_core::search::FloatKind::F32,
            },
            replace_prompt: fp.prompt,
            open_maximized: self.open_maximized,
            parallel_instances: self.parallel_instances,
            config_mode: self.config_mode.clone(),
            theme: self.theme.clone(),
            warn_disk_write: self.warn_disk_write,
            open_disks_readonly: self.open_disks_readonly,
            notify_clipboard_filtered: self.notify_clipboard_filtered,
            notify_text_filtered: self.notify_text_filtered,
            explorer_open: self.explorer_open,
            explorer_readonly: self.explorer_readonly,
            font_family: self.font_family.clone(),
            font_size: self.font_size,
            font_path: self.font_path.clone(),
            last_template: self.last_template.clone(),
            fmt_offset_fg: self.fmt_offset_fg,
            fmt_data_fg: self.fmt_data_fg,
            fmt_data_odd_fg: self.fmt_data_odd_fg,
            fmt_modified_fg: self.fmt_modified_fg,
            fmt_sel_bg: self.fmt_sel_bg,
            fmt_sel_fg: self.fmt_sel_fg,
            fmt_offset_bg: self.fmt_offset_bg,
            fmt_data_bg: self.fmt_data_bg,
            fmt_data_odd_bg: self.fmt_data_odd_bg,
            fmt_modified_bg: self.fmt_modified_bg,
            fmt_offset_bold: self.fmt_offset_bold,
            fmt_data_bold: self.fmt_data_bold,
            fmt_data_odd_bold: self.fmt_data_odd_bold,
            fmt_modified_bold: self.fmt_modified_bold,
            fmt_offset_italic: self.fmt_offset_italic,
            fmt_data_italic: self.fmt_data_italic,
            fmt_data_odd_italic: self.fmt_data_odd_italic,
            fmt_modified_italic: self.fmt_modified_italic,
            fmt_offset_underline: self.fmt_offset_underline,
            fmt_data_underline: self.fmt_data_underline,
            fmt_data_odd_underline: self.fmt_data_odd_underline,
            fmt_modified_underline: self.fmt_modified_underline,
            inspector_hidden: self.inspector_hidden.clone(),
            inspector_order: self.inspector_order.clone(),
            inspector_renames: self.inspector_renames.clone(),
            export_intel_bpl: self.export_intel_bpl,
            export_srecord_bpl: self.export_srecord_bpl,
            export_src_chars_mode: self.export_src_chars_mode,
            export_src_chars: self.export_src_chars,
            export_src_bytes: self.export_src_bytes,
            checksum_algo: self.generate_state.algo_sel.map(|s| s as i32).unwrap_or(-1),
            checksum_result_bits: self.generate_state.custom_checksum.result_bits,
            checksum_addend_bits: self.generate_state.custom_checksum.addend_bits,
            checksum_big_endian: self.generate_state.custom_checksum.big_endian,
            checksum_crc_width: self.generate_state.custom_crc.width,
            checksum_crc_poly: self.generate_state.custom_crc.poly,
            checksum_crc_init: self.generate_state.custom_crc.init,
            checksum_crc_refin: self.generate_state.custom_crc.refin,
            checksum_crc_refout: self.generate_state.custom_crc.refout,
            checksum_crc_xorout: self.generate_state.custom_crc.xorout,
        }
    }

    /// Remember the main window's normal rect + maximized state
    /// (physical px) in the in-memory settings copy. Skipped while
    /// minimized so the last normal placement survives.
    pub fn capture_window_rect(&mut self, hwnd: HWND) {
        unsafe {
            if IsIconic(hwnd) != 0 {
                return;
            }
            let mut wp = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..std::mem::zeroed()
            };
            if GetWindowPlacement(hwnd, &mut wp) != 0 {
                self.window_maximized = wp.showCmd == SW_SHOWMAXIMIZED as u32;
                let r = wp.rcNormalPosition;
                self.window_x = r.left;
                self.window_y = r.top;
                self.window_w = r.right - r.left;
                self.window_h = r.bottom - r.top;
            }
        }
    }

    pub fn save_settings_now(&self) {
        let path = settings::settings_path();
        let _ = settings::save_settings_to(&path, &self.current_settings());
        if self.config_mode == "preserve_readonly" {
            settings::set_readonly(&path, true);
        }
    }

    /// Window-close save honouring the configuration mode (HxD
    /// "Configuration changes (after quitting)"): preserve,
    /// preserve+readonly, or discard (= reset to defaults keeping
    /// recent files, then readonly).
    pub fn on_close_save(&self) {
        let path = settings::settings_path();
        if self.config_mode == "reset" {
            let mut def = Settings::default();
            def.recent_files = self.recent_files.clone();
            def.config_mode = "reset".into();
            let _ = settings::save_settings_to(&path, &def);
            settings::set_readonly(&path, true);
        } else {
            self.save_settings_now();
        }
    }

    pub fn apply_settings(&mut self, s: &Settings) {
        self.confirm_size_suppress = !s.ask_on_size_change;
        self.offset_base = s.offset_base;
        self.bytes_per_row = s.bytes_per_row.clamp(1, 4096);
        self.charset = s.charset;
        self.show_inspector = s.show_inspector;
        self.show_results = s.show_results;
        self.adapt_width = s.adapt_width;
        self.visible_columns = s.visible_columns;
        self.byte_group = s.byte_group;
        self.hex_upper = s.hex_upper;
        self.create_backup = s.create_backup;
        self.endian = s.endian;
        self.hex_basis = s.hex_basis;
        self.inspector_w = s.inspector_w;
        self.results_h = s.results_h;
        self.window_x = s.window_x;
        self.window_y = s.window_y;
        self.window_w = s.window_w;
        self.window_h = s.window_h;
        self.window_maximized = s.window_maximized;
        self.open_maximized = s.open_maximized;
        self.parallel_instances = s.parallel_instances;
        self.config_mode = s.config_mode.clone();
        self.theme = s.theme.clone();
        self.warn_disk_write = s.warn_disk_write;
        self.open_disks_readonly = s.open_disks_readonly;
        self.notify_clipboard_filtered = s.notify_clipboard_filtered;
        self.notify_text_filtered = s.notify_text_filtered;
        self.explorer_open = s.explorer_open;
        self.explorer_readonly = s.explorer_readonly;
        self.font_family = s.font_family.clone();
        self.font_size = s.font_size;
        self.font_path = s.font_path.clone();
        self.last_template = s.last_template.clone();
        self.fmt_offset_fg = s.fmt_offset_fg;
        self.fmt_data_fg = s.fmt_data_fg;
        self.fmt_data_odd_fg = s.fmt_data_odd_fg;
        self.fmt_modified_fg = s.fmt_modified_fg;
        self.fmt_sel_bg = s.fmt_sel_bg;
        self.fmt_sel_fg = s.fmt_sel_fg;
        self.fmt_offset_bg = s.fmt_offset_bg;
        self.fmt_data_bg = s.fmt_data_bg;
        self.fmt_data_odd_bg = s.fmt_data_odd_bg;
        self.fmt_modified_bg = s.fmt_modified_bg;
        self.fmt_offset_bold = s.fmt_offset_bold;
        self.fmt_data_bold = s.fmt_data_bold;
        self.fmt_data_odd_bold = s.fmt_data_odd_bold;
        self.fmt_modified_bold = s.fmt_modified_bold;
        self.fmt_offset_italic = s.fmt_offset_italic;
        self.fmt_data_italic = s.fmt_data_italic;
        self.fmt_data_odd_italic = s.fmt_data_odd_italic;
        self.fmt_modified_italic = s.fmt_modified_italic;
        self.fmt_offset_underline = s.fmt_offset_underline;
        self.fmt_data_underline = s.fmt_data_underline;
        self.fmt_data_odd_underline = s.fmt_data_odd_underline;
        self.fmt_modified_underline = s.fmt_modified_underline;
        self.inspector_hidden = s.inspector_hidden.clone();
        self.inspector_order = s.inspector_order.clone();
        self.inspector_renames = s.inspector_renames.clone();
        self.export_intel_bpl = s.export_intel_bpl.clamp(1, 255);
        self.export_srecord_bpl = s.export_srecord_bpl.clamp(1, 250);
        self.export_src_chars_mode = s.export_src_chars_mode;
        self.export_src_chars = s.export_src_chars.max(1);
        self.export_src_bytes = s.export_src_bytes.max(1);
        self.inspector_selected = 0;
        self.rebuild_hex_fonts();
    }

    // -- formatting helpers -----------------------------------------------------

    pub fn offset_letter(&self) -> &'static str {
        match self.offset_base {
            hhd_core::document::OffsetBase::Hex => "h",
            hhd_core::document::OffsetBase::Decimal => "d",
            hhd_core::document::OffsetBase::Octal => "o",
        }
    }

    pub fn fmt_offset_h(&self, v: u64) -> String {
        match self.offset_base {
            hhd_core::document::OffsetBase::Hex => {
                if self.hex_upper { format!("{v:X}") } else { format!("{v:x}") }
            }
            hhd_core::document::OffsetBase::Decimal => format!("{v}"),
            hhd_core::document::OffsetBase::Octal => format!("{v:o}"),
        }
    }

    pub fn offset_width(&self) -> usize {
        let len = self.active_tab().map(|t| t.doc.len()).unwrap_or(0);
        let base = self.offset_base;
        let s = match base {
            hhd_core::document::OffsetBase::Hex => format!("{len:X}"),
            hhd_core::document::OffsetBase::Decimal => format!("{len}"),
            hhd_core::document::OffsetBase::Octal => format!("{len:o}"),
        };
        s.len().max(8)
    }

    pub fn show_hex(&self) -> bool {
        matches!(self.visible_columns, VisibleColumns::Both | VisibleColumns::HexOnly)
    }
    pub fn show_text(&self) -> bool {
        matches!(self.visible_columns, VisibleColumns::Both | VisibleColumns::TextOnly)
    }

    pub fn effective_bpr(&self, client_w: i32) -> usize {
        if !self.adapt_width || client_w <= 0 {
            return self.bytes_per_row.max(1);
        }
        let cw = self.char_w.max(1) as f32;
        let off_w = self.offset_width() as f32 * cw;
        let group = self.byte_group.max(1);
        let per_byte = (if self.show_hex() { 3.0 } else { 0.0 })
            + (if self.show_text() { 1.0 } else { 0.0 })
            + if self.show_hex() && group > 1 { 1.0 / group as f32 } else { 0.0 };
        let gap = if self.show_hex() && self.show_text() { cw } else { 0.0 };
        // Overhead fitted to live HxD probes (bpr at 7 window
        // widths): 2cw gutter + offset + 2cw gap + hex/text gap
        // + 24px scrollbar/margins reproduces HxD exactly.
        let avail = (client_w as f32 - cw * 2.0 - off_w - cw * 2.0 - gap - 24.0).max(per_byte * cw);
        let cols = (avail / (per_byte * cw)).floor() as usize;
        cols.clamp(1, 4096)
    }

    pub fn effective_bpr_pub(&self) -> usize {
        self.effective_bpr(self.hex_client_w)
    }

    pub fn inspector_rows(&self) -> Vec<hhd_core::inspector::InspectorRow> {
        let raw = match self.active_tab() {
            Some(t) => hhd_core::inspector::inspect(&t.doc, t.caret, self.endian, self.hex_basis),
            None => Vec::new(),
        };
        apply_inspector_prefs(raw, &self.inspector_hidden, &self.inspector_order, &self.inspector_renames)
    }

    pub fn inspector_highlight(&self, tab: &Tab) -> Option<(u64, usize)> {
        let rows = self.inspector_rows();
        rows.get(self.inspector_selected)
            .filter(|r| r.byte_len > 1)
            .map(|r| (tab.caret, r.byte_len))
    }

    pub fn double_buffer_ok(&self, w: i32, h: i32) -> bool {
        w > 0 && h > 0 && (w as i64) * (h as i64) < 32_000_000
    }

    // -- invalidation / focus / blink ------------------------------------------

    pub fn invalidate_hex(&self) {
        if !self.hex_hwnd.is_null() {
            unsafe { InvalidateRect(self.hex_hwnd, std::ptr::null(), 0) };
        }
        if self.compare.is_some() && !self.hex2_hwnd.is_null() {
            unsafe { InvalidateRect(self.hex2_hwnd, std::ptr::null(), 0) };
        }
    }
    pub fn invalidate_inspector(&self) {
        if !self.insp_hwnd.is_null() {
            unsafe { InvalidateRect(self.insp_hwnd, std::ptr::null(), 0) };
        }
    }
    pub fn invalidate_all(&self) {
        self.invalidate_hex();
        self.invalidate_inspector();
    }

    pub fn focus_hex(&self, _main: HWND) {
        if !self.hex_hwnd.is_null() {
            unsafe { SetFocus(self.hex_hwnd) };
        }
    }

    pub fn reset_blink(&mut self) {
        self.caret_blink_on = true;
        self.blink_last = Instant::now();
        if !self.main_hwnd.is_null() {
            unsafe {
                KillTimer(self.main_hwnd, 1);
                SetTimer(self.main_hwnd, 1, 530, None);
            }
        }
    }

    pub fn invalidate_toolbar(&self) {
        for b in &self.tb_buttons {
            if !b.is_null() {
                unsafe { InvalidateRect(*b, std::ptr::null(), 0) };
            }
        }
        if !self.adapt_btn.is_null() {
            unsafe { InvalidateRect(self.adapt_btn, std::ptr::null(), 0) };
        }
    }

    pub fn after_edit(&mut self) {
        // Template trees are snapshots: mark them stale (no auto
        // re-apply), the pane's path line tells the user to reload.
        if let Some(tab) = self.active_tab_mut() {
            if let Some(state) = &mut tab.template {
                state.stale = true;
            }
        }
        if self.show_results && self.results_tab == 3 {
            self.refresh_template_path_label();
        }
        self.reset_blink();
        self.invalidate_toolbar();
        // inspector edit buffers reset implicitly (rows recomputed)
        self.inspector_caret = self.active_tab().map(|t| t.caret);
        self.refresh_tabs();
        self.update_status();
        self.update_hex_scrollbar();
        self.invalidate_all();
    }

    pub fn after_action(&mut self) {
        self.check_active_tab_changed();
        self.invalidate_toolbar();
        self.refresh_tabs();
        self.update_status();
        self.update_hex_scrollbar();
        self.invalidate_all();
    }

    pub fn s(&self, v: i32) -> i32 {
        crate::dialogs::scale(v, self.dpi)
    }
}

/// Apply Data-inspector Options preferences (hidden types, custom
/// order, renames) to core rows.
#[cfg(windows)]
pub fn apply_inspector_prefs(
    rows: Vec<hhd_core::inspector::InspectorRow>,
    hidden: &[String],
    order: &[String],
    renames: &[(String, String)],
) -> Vec<hhd_core::inspector::InspectorRow> {
    let hidden_set: std::collections::HashSet<&str> = hidden.iter().map(String::as_str).collect();
    let mut kept: Vec<hhd_core::inspector::InspectorRow> = rows
        .into_iter()
        .filter(|r| !hidden_set.contains(r.label.as_str()))
        .collect();
    if !order.is_empty() {
        let rank = |label: &str| {
            order
                .iter()
                .position(|o| o == label)
                .unwrap_or(usize::MAX)
        };
        kept.sort_by_key(|r| rank(&r.label));
    }
    for row in &mut kept {
        if let Some((_, name)) = renames.iter().find(|(k, _)| k == &row.label) {
            if !name.is_empty() {
                row.label = name.clone();
            }
        }
    }
    kept
}

/// Canonical Data-inspector type labels (for the Options dialog list).
#[cfg(windows)]
pub fn inspector_type_labels() -> Vec<String> {
    let doc = hhd_core::document::HexDocument::new_empty();
    hhd_core::inspector::inspect(&doc, 0, hhd_core::inspector::Endian::Little, false)
        .into_iter()
        .map(|r| r.label)
        .collect()
}

// -- fonts / scrollbar / status / tabs -----------------------------------------

#[cfg(windows)]
impl App {
    pub fn resolved_font_family(&self) -> String {
        if !self.font_family.trim().is_empty() {
            self.font_family.clone()
        } else {
            "Consolas".into()
        }
    }

    pub fn hex_font_height_px(&self) -> i32 {
        let dpi = self.dpi.max(96) as i32;
        if self.font_size >= 1.0 {
            ((self.font_size * dpi as f32 / 72.0).round() as i32).max(6)
        } else {
            (9 * dpi / 72).max(8)
        }
    }

    /// (Re)build the hex font cache from current family/size/path
    /// settings and re-measure char metrics from the base font.
    pub fn rebuild_hex_fonts(&mut self) {
        unsafe {
            // Register/unregister a custom TTF/OTF file (FR_PRIVATE).
            if self.font_path != self.font_loaded_path {
                if !self.font_loaded_path.is_empty() {
                    let old = wide(&self.font_loaded_path.clone());
                    RemoveFontResourceExW(old.as_ptr(), 0x20, std::ptr::null_mut());
                }
                if !self.font_path.is_empty() {
                    let newp = wide(&self.font_path.clone());
                    AddFontResourceExW(newp.as_ptr(), 0x20, std::ptr::null_mut());
                }
                self.font_loaded_path = self.font_path.clone();
            }
            for (_, f) in self.font_cache.drain() {
                if !f.is_null() {
                    DeleteObject(f as HGDIOBJ);
                }
            }
            let family = self.resolved_font_family();
            let h = self.hex_font_height_px();
            let base = dialogs::create_hex_font(&family, h, false, false, false);
            self.font_cache.insert((false, false, false), base);
            self.hex_font = base;
            let dpi = self.dpi.max(96) as i32;
            let dc = GetDC(0 as HWND);
            if !dc.is_null() {
                let mdc = CreateCompatibleDC(dc);
                let old = SelectObject(mdc, base as HGDIOBJ);
                let mut tm = std::mem::zeroed::<TEXTMETRICW>();
                GetTextMetricsW(mdc, &mut tm);
                self.char_w = (tm.tmAveCharWidth.max(1)) as i32;
                self.row_h = ((tm.tmHeight as i32) + (tm.tmExternalLeading as i32) + dpi / 48).max(8);
                SelectObject(mdc, old);
                DeleteDC(mdc);
                ReleaseDC(0 as HWND, dc);
            }
        }
    }

    pub fn font_for(&mut self, bold: bool, italic: bool, underline: bool) -> HFONT {
        if let Some(f) = self.font_cache.get(&(bold, italic, underline)) {
            return *f;
        }
        let family = self.resolved_font_family();
        let h = self.hex_font_height_px();
        let f = dialogs::create_hex_font(&family, h, bold, italic, underline);
        self.font_cache.insert((bold, italic, underline), f);
        f
    }

    pub fn make_fonts(&mut self) {
        unsafe {
            for f in [self.ui_font, self.ui_font_bold] {
                if !f.is_null() {
                    DeleteObject(f as HGDIOBJ);
                }
            }
            let dpi = self.dpi.max(96) as i32;
            let ui_h = (8 * dpi / 72).max(8);
            let uface = wide("Tahoma");
            self.ui_font = CreateFontW(-ui_h, 0, 0, 0, FW_NORMAL as i32, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, CLEARTYPE_QUALITY as u32, DEFAULT_PITCH as u32, uface.as_ptr());
            self.ui_font_bold = CreateFontW(-ui_h, 0, 0, 0, FW_BOLD as i32, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, CLEARTYPE_QUALITY as u32, DEFAULT_PITCH as u32, uface.as_ptr());
        }
        self.rebuild_hex_fonts();
    }

    pub fn update_hex_scrollbar(&self) {
        // Scrollbar belongs to the pane showing the active tab.
        let (hwnd, cw) = match &self.compare {
            Some(cmp) if self.active == cmp.b && !self.hex2_hwnd.is_null() => (self.hex2_hwnd, self.cmp_w_b),
            Some(_) => (self.hex_hwnd, self.cmp_w_a),
            None => (self.hex_hwnd, self.hex_client_w),
        };
        if hwnd.is_null() {
            return;
        }
        let Some(tab) = self.active_tab() else { return };
        let bpr = self.effective_bpr(cw).max(1);
        let total = tab.disp_total_rows(bpr);
        let vis = tab.visible_rows.max(1);
        unsafe {
            let mut info = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: (total.saturating_sub(1)).min(i32::MAX as u64) as i32,
                nPage: vis.min(i32::MAX as u64) as u32,
                nPos: tab.scroll_row.min(i32::MAX as u64) as i32,
                nTrackPos: 0,
            };
            SetScrollInfo(hwnd, SB_VERT, &info, 1);
            let _ = &mut info;
        }
    }

    pub fn update_inspector_scrollbar(&self) {
        if self.insp_hwnd.is_null() {
            return;
        }
        let rows = self.inspector_rows().len();
        let mut rc = unsafe { std::mem::zeroed::<RECT>() };
        unsafe {
            GetClientRect(self.insp_hwnd, &mut rc);
        }
        let lr = editor::insp_list_rect(self, rc.right - rc.left, rc.bottom - rc.top);
        let vis = (lr.h / lr.row_h.max(1)).max(1) as i32;
        unsafe {
            let mut info = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: (rows.saturating_sub(1)).min(i32::MAX as usize) as i32,
                nPage: vis as u32,
                nPos: self.inspector_scroll.min(i32::MAX as usize) as i32,
                nTrackPos: 0,
            };
            SetScrollInfo(self.insp_hwnd, SB_VERT, &info, 1);
            let _ = &mut info;
        }
    }

    pub fn update_status(&self) {
        if !self.main_hwnd.is_null() {
            let title = match self.active_tab() {
                Some(tab) => match tab.doc.path() {
                    Some(p) => format!("HHD - [{}]", p.display()),
                    None => "HHD Hex Editor".to_string(),
                },
                None => "HHD Hex Editor".to_string(),
            };
            dialogs::set_text(self.main_hwnd, &title);
        }
        if self.status_hwnd.is_null() {
            return;
        }
        // SB_SETTEXTW = WM_USER + 1; wParam = part index
        let set = |part: usize, text: &str| unsafe {
            let w = wide(text);
            SendMessageW(self.status_hwnd, SB_SETTEXTW, part, w.as_ptr() as isize);
        };
        // SB_SETPARTS edges are set in layout_all (width-dependent)
        match self.active_tab() {
            Some(tab) => {
                // HxD shows the block start in Offset while a mouse
                // drag is in progress; the caret byte otherwise.
                let caret_display = if self.mouse_dragging {
                    tab.selection_range().map(|(s, _)| s).unwrap_or(tab.caret)
                } else {
                    tab.caret
                };
                set(0, &format!("Offset({}): {}", self.offset_letter(), self.fmt_offset_h(caret_display)));
                match tab.selection_range() {
                    Some((s, e)) => {
                        set(1, &format!("Block({}): {}-{}", self.offset_letter(), self.fmt_offset_h(s), self.fmt_offset_h(e - 1)));
                        set(2, &format!("Length({}): {}", self.offset_letter(), self.fmt_offset_h(e - s)));
                    }
                    None => {
                        set(1, "");
                        set(2, "");
                    }
                }
                set(3, if tab.doc.is_modified() { "* Modified *" } else { "" });
                let mode = if tab.insert_mode { "Insert" } else { "Overwrite" };
                set(4, mode);
                // HxD keeps the status bar minimal: Offset and mode
                // always, Block/Length/Modified only when relevant, and
                // no charset/column/bookmark text (bookmarks use the
                // hex-view gutter instead).
                let mut last = String::new();
                if !self.status_message.is_empty() {
                    last.push_str(&self.status_message);
                }
                if let Some(cmp) = &self.compare {
                    if !last.is_empty() {
                        last.push_str(" | ");
                    }
                    last.push_str(&format!("Compare {}/{}", cmp.idx + 1, cmp.diffs.len().max(1)));
                }
                set(5, &last);
            }
            None => {
                set(0, "No document");
                for p in 1..6 {
                    set(p, "");
                }
            }
        }
        let _ = VisibleColumns::Both;
    }

    pub fn refresh_tabs(&self) {
        if self.tabs_hwnd.is_null() {
            return;
        }
        unsafe {
            // TCM_DELETEALLITEMS = 0x1309
            SendMessageW(self.tabs_hwnd, TCM_DELETEALLITEMS, 0, 0);
            for (i, tab) in self.tabs.iter().enumerate() {
                let label = format!("{}{}", tab.title(), if tab.doc.is_modified() { " *" } else { "" });
                let buf = wide(&label);
                let mut tc = TCITEMW {
                    mask: TCIF_TEXT,
                    dwState: 0,
                    dwStateMask: 0,
                    pszText: buf.as_ptr() as *mut u16,
                    cchTextMax: 0,
                    iImage: -1,
                    lParam: i as isize,
                };
                SendMessageW(self.tabs_hwnd, TCM_INSERTITEMW, i, &mut tc as *mut _ as isize);
            }
            SendMessageW(self.tabs_hwnd, TCM_SETCURSEL, self.active, 0);
        }
    }

    pub fn sync_toolbar_combos(&self) {
        unsafe {
            if !self.bpr_combo.is_null() {
                let txt = self.effective_bpr_pub().to_string();
                let w = wide(&txt);
                SendMessageW(self.bpr_combo, WM_SETTEXT, 0, w.as_ptr() as isize);
                // WM_SETTEXT leaves the combo edit text selected
                // (the "16" highlighted on startup); collapse the
                // selection to the end. 0x00B1 = EM_SETSEL.
                let len = txt.len();
                SendMessageW(self.bpr_combo, 0x00B1, len, len as isize);
            }
            if !self.charset_combo.is_null() {
                let sel = hhd_core::encoding::TextCharset::ALL.iter().position(|c| *c == self.charset).unwrap_or(0);
                SendMessageW(self.charset_combo, CB_SETCURSEL, sel, 0);
            }
            if !self.base_combo.is_null() {
                let sel = match self.offset_base {
                    hhd_core::document::OffsetBase::Hex => 0,
                    hhd_core::document::OffsetBase::Decimal => 1,
                    hhd_core::document::OffsetBase::Octal => 2,
                };
                SendMessageW(self.base_combo, CB_SETCURSEL, sel, 0);
            }
            // inspector endian radios + hex basis (auto-radios also
            // track themselves; keep app state authoritative)
            if !self.insp_endian_l.is_null() {
                dialogs::set_checked(self.insp_endian_l, self.endian == hhd_core::inspector::Endian::Little);
                dialogs::set_checked(self.insp_endian_b, self.endian == hhd_core::inspector::Endian::Big);
            }
            if !self.insp_hexbasis.is_null() {
                dialogs::set_checked(self.insp_hexbasis, self.hex_basis);
            }
        }
    }
}

// -- listview helpers ------------------------------------------------------------

#[cfg(windows)]
pub fn lv_set_columns(list: HWND, cols: &[(&str, i32)]) {
    unsafe {
        // LVM_DELETEALLITEMS = 0x1009, LVM_DELETECOLUMN = 0x101C
        SendMessageW(list, LVM_DELETEALLITEMS, 0, 0);
        loop {
            if SendMessageW(list, LVM_DELETECOLUMN, 0, 0) == 0 {
                break;
            }
        }
        for (i, (title, width)) in cols.iter().enumerate() {
            let buf = wide(title);
            let mut col = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_WIDTH,
                fmt: 0,
                cx: *width,
                pszText: buf.as_ptr() as *mut u16,
                cchTextMax: title.chars().count() as i32 + 1,
                iSubItem: i as i32,
                iImage: 0,
                iOrder: 0,
                cxMin: 0,
                cxIdeal: 0,
                cxDefault: 0,
            };
            SendMessageW(list, LVM_INSERTCOLUMNW, i, &mut col as *mut _ as isize);
        }
    }
}

#[cfg(windows)]
pub fn lv_add_row(list: HWND, idx: usize, texts: &[String]) {
    unsafe {
        let first = texts.first().cloned().unwrap_or_default();
        let buf = wide(&first);
        let mut item = LVITEMW {
            mask: LVIF_TEXT,
            iItem: idx as i32,
            iSubItem: 0,
            state: 0,
            stateMask: 0,
            pszText: buf.as_ptr() as *mut u16,
            cchTextMax: first.chars().count() as i32 + 1,
            iImage: 0,
            lParam: idx as isize,
            iIndent: 0,
            iGroupId: 0,
            cColumns: 0,
            puColumns: std::ptr::null_mut(),
            piColFmt: std::ptr::null_mut(),
            iGroup: 0,
        };
        SendMessageW(list, LVM_INSERTITEMW, 0, &mut item as *mut _ as isize);
        for (sub, t) in texts.iter().enumerate().skip(1) {
            let b = wide(t);
            let mut it2 = LVITEMW {
                mask: LVIF_TEXT,
                iItem: idx as i32,
                iSubItem: sub as i32,
                state: 0,
                stateMask: 0,
                pszText: b.as_ptr() as *mut u16,
                cchTextMax: t.chars().count() as i32 + 1,
                iImage: 0,
                lParam: 0,
                iIndent: 0,
                iGroupId: 0,
                cColumns: 0,
                puColumns: std::ptr::null_mut(),
                piColFmt: std::ptr::null_mut(),
                iGroup: 0,
            };
            SendMessageW(list, LVM_SETITEMTEXTW, idx, &mut it2 as *mut _ as isize);
        }
        let _ = &mut item;
    }
}

/// Row with an icon in column 0 (image-list index; -1 = none).
#[cfg(windows)]
pub fn lv_add_row_img(list: HWND, idx: usize, texts: &[String], image: i32) {
    unsafe {
        const LVIF_IMAGE: u32 = 0x0002;
        let first = texts.first().cloned().unwrap_or_default();
        let buf = wide(&first);
        let mut item = LVITEMW {
            mask: LVIF_TEXT | LVIF_IMAGE,
            iItem: idx as i32,
            iSubItem: 0,
            state: 0,
            stateMask: 0,
            pszText: buf.as_ptr() as *mut u16,
            cchTextMax: first.chars().count() as i32 + 1,
            iImage: image,
            lParam: idx as isize,
            iIndent: 0,
            iGroupId: 0,
            cColumns: 0,
            puColumns: std::ptr::null_mut(),
            piColFmt: std::ptr::null_mut(),
            iGroup: 0,
        };
        SendMessageW(list, LVM_INSERTITEMW, 0, &mut item as *mut _ as isize);
        for (sub, t) in texts.iter().enumerate().skip(1) {
            let b = wide(t);
            let mut it2 = LVITEMW {
                mask: LVIF_TEXT,
                iItem: idx as i32,
                iSubItem: sub as i32,
                state: 0,
                stateMask: 0,
                pszText: b.as_ptr() as *mut u16,
                cchTextMax: t.chars().count() as i32 + 1,
                iImage: 0,
                lParam: 0,
                iIndent: 0,
                iGroupId: 0,
                cColumns: 0,
                puColumns: std::ptr::null_mut(),
                piColFmt: std::ptr::null_mut(),
                iGroup: 0,
            };
            SendMessageW(list, LVM_SETITEMTEXTW, idx, &mut it2 as *mut _ as isize);
        }
        let _ = &mut item;
    }
}

/// Small imagelist with HxD's compare icons: 0 = blue check circle
/// (match), 1 = red cross circle (mismatch). Magenta-masked.
#[cfg(windows)]
pub fn make_check_icons(sz: i32) -> HIMAGELIST {
    unsafe {
        const ILC_COLOR32: u32 = 0x0020;
        const ILC_MASK: u32 = 0x0100;
        let il = ImageList_Create(sz, sz, ILC_COLOR32 | ILC_MASK, 2, 0);
        if il == 0 {
            return il;
        }
        let screen = GetDC(0 as HWND);
        let dc = CreateCompatibleDC(screen);
        let m = (sz / 16).max(1);
        let px = |f: i32| (sz * f) / 16;
        for (color, check) in [(crate::hexview::rgb(0, 120, 215), true), (crate::hexview::rgb(205, 35, 35), false)] {
            // Colour bitmap: white background, filled circle, white glyph.
            let bmp = CreateCompatibleBitmap(screen, sz, sz);
            let old = SelectObject(dc, bmp as HGDIOBJ);
            let bg = CreateSolidBrush(0x00FF_FFFF);
            let mut rc = RECT { left: 0, top: 0, right: sz, bottom: sz };
            FillRect(dc, &mut rc, bg);
            DeleteObject(bg as HGDIOBJ);
            let br = CreateSolidBrush(color);
            let pen = CreatePen(PS_SOLID, 1, color);
            SelectObject(dc, br as HGDIOBJ);
            SelectObject(dc, pen as HGDIOBJ);
            Ellipse(dc, m, m, sz - m, sz - m);
            let wp = CreatePen(PS_SOLID, (sz / 8).max(1), 0x00FF_FFFF);
            SelectObject(dc, wp as HGDIOBJ);
            if check {
                MoveToEx(dc, px(4), px(9), std::ptr::null_mut());
                LineTo(dc, px(7), px(11));
                LineTo(dc, px(12), px(5));
            } else {
                MoveToEx(dc, px(5), px(5), std::ptr::null_mut());
                LineTo(dc, px(11), px(11));
                MoveToEx(dc, px(11), px(5), std::ptr::null_mut());
                LineTo(dc, px(5), px(11));
            }
            SelectObject(dc, old);
            DeleteObject(wp as HGDIOBJ);
            DeleteObject(br as HGDIOBJ);
            DeleteObject(pen as HGDIOBJ);
            // Monochrome mask: 1 (white) = transparent corners,
            // 0 (black) disc = opaque circle.
            let mask = CreateBitmap(sz, sz, 1, 1, std::ptr::null());
            let oldm = SelectObject(dc, mask as HGDIOBJ);
            let white = GetStockObject(WHITE_BRUSH);
            FillRect(dc, &mut rc, white as HBRUSH);
            let black_br = CreateSolidBrush(0);
            let black_pen = CreatePen(PS_SOLID, 1, 0);
            SelectObject(dc, black_br as HGDIOBJ);
            SelectObject(dc, black_pen as HGDIOBJ);
            Ellipse(dc, m, m, sz - m, sz - m);
            SelectObject(dc, oldm);
            DeleteObject(black_br as HGDIOBJ);
            DeleteObject(black_pen as HGDIOBJ);
            ImageList_Add(il, bmp, mask);
            DeleteObject(mask as HGDIOBJ);
            DeleteObject(bmp as HGDIOBJ);
        }
        DeleteDC(dc);
        ReleaseDC(0 as HWND, screen);
        il
    }
}

#[cfg(windows)]
impl App {
    pub fn refresh_results_list(&mut self) {
        if self.res_list.is_null() {
            return;
        }
        if self.results_tab == 3 {
            // Template pane: the TreeView is the whole content.
            self.refresh_template_tree();
            return;
        }
        let s = |v: i32| self.s(v);
        if self.results_tab == 0 {
            // HxD columns: icon | Algorithm | Checksum | Usage.
            lv_set_columns(self.res_list, &[("", s(24)), ("Algorithm", s(120)), ("Checksum", s(270)), ("Usage", s(130))]);
            if let Some(row) = &self.checksum_row {
                let image = match &row.expected {
                    None => -1,
                    Some(exp) if row.value.eq_ignore_ascii_case(exp.trim()) => 0,
                    Some(_) => 1,
                };
                lv_add_row_img(
                    self.res_list,
                    0,
                    &[String::new(), row.algo_label.clone(), row.value.clone(), row.usage.clone()],
                    image,
                );
            }
            // Document combo (entries = docs a checksum was
            // generated for) + read-only Expected text.
            unsafe {
                if !self.res_doc.is_null() {
                    SendMessageW(self.res_doc, CB_RESETCONTENT, 0, 0);
                    for id in &self.checksum_docs {
                        if let Some(tab) = self.tabs.iter().find(|t| t.id == *id) {
                            let wbuf = wide(&tab.menu_title());
                            SendMessageW(self.res_doc, CB_ADDSTRING, 0, wbuf.as_ptr() as isize);
                        }
                    }
                    let count = SendMessageW(self.res_doc, CB_GETCOUNT, 0, 0);
                    if count > 0 {
                        SendMessageW(self.res_doc, CB_SETCURSEL, self.checksum_doc_sel.min(count as usize - 1), 0);
                    }
                }
                if !self.res_expected.is_null() {
                    let txt = self.checksum_compare.clone().unwrap_or_default();
                    dialogs::set_text(self.res_expected, &txt);
                }
            }
        } else {
            lv_set_columns(self.res_list, &[("Offset", s(120)), ("Excerpt (hex)", s(420)), ("Excerpt (text)", s(340))]);
            let charset = self.charset;
            let excerpts: Vec<(String, String, String, String, String, String)> = match self.active_tab() {
                Some(tab) => self
                    .search_results
                    .iter()
                    .map(|&(hit, plen)| search_excerpt(&tab.doc, hit, plen, charset))
                    .collect(),
                None => Vec::new(),
            };
            for (i, ((hit, _plen), (ph, mh, poh, pt, mt, pot))) in self.search_results.iter().zip(excerpts.iter()).enumerate() {
                let hex = [ph.as_str(), mh.as_str(), poh.as_str()].iter().filter(|x| !x.is_empty()).map(|x| *x).collect::<Vec<_>>().join(" ");
                let txt = format!("{pt}{mt}{poh2}", poh2 = pot);
                lv_add_row(self.res_list, i, &[self.fmt_offset_h(*hit), hex, txt]);
            }
        }
    }
}

#[cfg(windows)]
fn search_excerpt(
    doc: &hhd_core::document::HexDocument,
    hit: u64,
    plen: usize,
    charset: hhd_core::encoding::TextCharset,
) -> (String, String, String, String, String, String) {
    let len = doc.len();
    let mut start = hit.saturating_sub(16);
    if len >= 32 {
        start = start.min(len - 32);
    }
    let end = (start + 32).min(len);
    let data = doc.read_range(start, end - start).unwrap_or_default();
    let m0 = hit.saturating_sub(start) as usize;
    let m1 = (m0 + plen).min(data.len());
    let hex_part = |b: &[u8]| b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ");
    let txt_part = |b: &[u8]| b.iter().map(|&x| hhd_core::encoding::display_char(x, charset)).collect::<String>();
    if m0 <= data.len() && m1 >= m0 {
        (
            hex_part(&data[..m0]),
            hex_part(&data[m0..m1]),
            hex_part(&data[m1..]),
            txt_part(&data[..m0]),
            txt_part(&data[m0..m1]),
            txt_part(&data[m1..]),
        )
    } else {
        (hex_part(&data), String::new(), String::new(), txt_part(&data), String::new(), String::new())
    }
}

// -- layout ---------------------------------------------------------------------

#[cfg(windows)]
impl App {
    fn draw_stats_histogram(&mut self, hdc: HDC) {
        let (x, y, w, h) = self.res_stats_rect;
        if w <= 0 || h <= 0 {
            return;
        }
        unsafe {
            let old_font = SelectObject(hdc, self.ui_font as HGDIOBJ);
            let label_h = self.s(20);
            match &self.stats_freq {
                Some(freq) => {
                    let ent = hhd_core::checksum::entropy(freq);
                    let label = wide(&format!("Shannon entropy: {ent:.4} bits/byte"));
                    TextOutW(hdc, x, y, label.as_ptr(), label.len() as i32);
                    let cy = y + label_h;
                    let ch = (h - label_h).max(0);
                    if self.stats_brushes.len() < 256 {
                        self.stats_brushes.clear();
                        for v in 0..256usize {
                            let t = v as f64 / 255.0;
                            let r = (191.0 * (1.0 - t)).round() as u8;
                            let b = (255.0 - 127.0 * t).round() as u8;
                            let color = (r as u32) | ((r as u32) << 8) | ((b as u32) << 16);
                            self.stats_brushes.push(CreateSolidBrush(color) as usize);
                        }
                    }
                    let maxf = freq.iter().copied().max().unwrap_or(0).max(1) as f64;
                    let bw = w as f64 / 256.0;
                    for v in 0..256usize {
                        let c = freq[v];
                        if c == 0 {
                            continue;
                        }
                        let bh = ((c as f64 / maxf) * (ch - 2) as f64).round().max(1.0) as i32;
                        let bx = x + (v as f64 * bw) as i32;
                        let bw_px = (bw.ceil() as i32).max(1);
                        let mut rect = RECT { left: bx, top: cy + ch - bh, right: (bx + bw_px).min(x + w), bottom: cy + ch };
                        FillRect(hdc, &mut rect, self.stats_brushes[v] as HBRUSH);
                    }
                    if let Some(v) = self.stats_hover {
                        let bx = x + (v as f64 * bw) as i32;
                        let bw_px = (bw.ceil() as i32).max(1);
                        let mut rect = RECT { left: bx, top: cy, right: (bx + bw_px).min(x + w), bottom: cy + ch };
                        let black = CreateSolidBrush(0);
                        FrameRect(hdc, &mut rect, black);
                        DeleteObject(black as HGDIOBJ);
                    }
                }
                None => {
                    let msg = if self.stats_calculating { "Calculating..." } else { "No statistics yet" };
                    let t = wide(msg);
                    TextOutW(hdc, x, y, t.as_ptr(), t.len() as i32);
                }
            }
            SelectObject(hdc, old_font);
        }
    }

    pub fn layout_all(&mut self, main: HWND) {
        unsafe {
            let mut rc = std::mem::zeroed::<RECT>();
            GetClientRect(main, &mut rc);
            let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
            if w <= 0 || h <= 0 {
                return;
            }
            let dpi_local = self.dpi;
            let s = |v: i32| crate::dialogs::scale(v, dpi_local);
            let toolbar_h = s(32);
            let tab_h = s(23);
            // status height (created window)
            let status_h = if self.status_hwnd.is_null() {
                s(23)
            } else {
                let mut sr = std::mem::zeroed::<RECT>();
                GetWindowRect(self.status_hwnd, &mut sr);
                (sr.bottom - sr.top).max(s(18))
            };
            let results_h_px = if self.show_results { s(self.results_h.max(60)) } else { 0 };
            let middle_y = toolbar_h + tab_h;
            let middle_h = (h - middle_y - results_h_px - status_h).max(s(40));
            let insp_w_px = if self.show_inspector {
                s(self.inspector_w).clamp(s(110), (w - s(120)).max(s(110)))
            } else {
                0
            };
            let split_w = if self.show_inspector { s(6) } else { 0 };
            let hex_w = (w - insp_w_px - split_w).max(s(80));

            let mv = |hwnd: HWND, x: i32, y: i32, cw: i32, ch: i32| {
                if !hwnd.is_null() {
                    MoveWindow(hwnd, x, y, cw, ch, 1);
                }
            };
            mv(self.tabs_hwnd, 0, toolbar_h, w, tab_h);
            if let Some((ca, cb, cvert)) = self.compare.as_ref().map(|c| (c.a, c.b, c.vertical)) {
                // Dual-pane comparison: main hex window shows tab a,
                // second hex window shows tab b (bound via GWLP_USERDATA).
                let (ax, ay, aw, ah, bx, by, bw, bh) = if cvert {
                    let hw = hex_w / 2;
                    (0, middle_y, hw, middle_h, hw, middle_y, hex_w - hw, middle_h)
                } else {
                    let hh = middle_h / 2;
                    (0, middle_y, hex_w, hh, 0, middle_y + hh, hex_w, middle_h - hh)
                };
                mv(self.hex_hwnd, ax, ay, aw, ah);
                if !self.hex2_hwnd.is_null() {
                    ShowWindow(self.hex2_hwnd, SW_SHOW);
                    mv(self.hex2_hwnd, bx, by, bw, bh);
                    SetWindowLongPtrW(self.hex2_hwnd, GWLP_USERDATA, (cb + 1) as isize);
                }
                SetWindowLongPtrW(self.hex_hwnd, GWLP_USERDATA, (ca + 1) as isize);
                self.cmp_w_a = aw;
                self.cmp_w_b = bw;
                self.hex_client_w = aw;
                self.hex_client_h = ah;
            } else {
                mv(self.hex_hwnd, 0, middle_y, hex_w, middle_h);
                if !self.hex2_hwnd.is_null() {
                    ShowWindow(self.hex2_hwnd, SW_HIDE);
                }
                SetWindowLongPtrW(self.hex_hwnd, GWLP_USERDATA, 0);
                self.cmp_w_a = 0;
                self.cmp_w_b = 0;
                self.hex_client_w = hex_w;
                self.hex_client_h = middle_h;
            }
            if self.show_inspector {
                mv(self.splitter_hwnd, hex_w, middle_y, split_w, middle_h);
                mv(self.insp_hwnd, hex_w + split_w, middle_y, insp_w_px, middle_h);
            } else {
                mv(self.splitter_hwnd, hex_w, middle_y, 0, 0);
                mv(self.insp_hwnd, hex_w, middle_y, 0, 0);
            }

            // toolbar row: buttons then combos (HxD order)
            let btn_w = s(30);
            let btn_h = s(26);
            let by = s(3);
            let mut x = s(6);
            let put = |hwnd: HWND, x: &mut i32, bw: i32| {
                if !hwnd.is_null() {
                    MoveWindow(hwnd, *x, by, bw, btn_h, 1);
                }
                *x += bw + s(2);
            };
            // tb_buttons order: New Open Save SaveAs Undo Redo Find Goto InspToggle
            let order = [IDC_TB_NEW, IDC_TB_OPEN, IDC_TB_SAVE, IDC_TB_SAVEAS, IDC_TB_UNDO, IDC_TB_REDO, IDC_TB_FIND, IDC_TB_GOTO, IDC_TB_INSP];
            for (i, &id) in order.iter().enumerate() {
                if i == 4 {
                    x += s(4);
                }
                if let Some(&bh) = self.tb_buttons.get(i) {
                    let _ = id;
                    put(bh, &mut x, btn_w);
                } else {
                    x += btn_w + s(2);
                }
            }
            x += s(4);
            // adapt toggle button
            if !self.adapt_btn.is_null() {
                MoveWindow(self.adapt_btn, x, by, s(24), btn_h, 1);
                x += s(26);
            }
            // Combos ignore the requested height (comctl sizes them
            // from the font), so position them by their measured
            // height, centred on the toolbar button centre line.
            let combo_h = s(22);
            let cy = s(5);
            let tb_center = by + btn_h / 2;
            if !self.bpr_combo.is_null() {
                place_combo_centered(self.bpr_combo, x, s(58), tb_center, combo_h, cy, self.ui_font);
                x += s(62);
            }
            if !self.charset_combo.is_null() {
                place_combo_centered(self.charset_combo, x, s(170), tb_center, combo_h, cy, self.ui_font);
                x += s(174);
            }
            if !self.base_combo.is_null() {
                place_combo_centered(self.base_combo, x, s(62), tb_center, combo_h, cy, self.ui_font);
            }

            // results pane
            let ry = middle_y + middle_h;
            if self.show_results {
                let rt_h = s(22);
                mv(self.res_tab_hwnd, 0, ry, w, rt_h);
                if !self.res_tab_hwnd.is_null() {
                    ShowWindow(self.res_tab_hwnd, SW_SHOW);
                }
                let row_y = ry + rt_h + s(3);
                let is_check = self.results_tab == 0;
                let is_stats = self.results_tab == 2;
                let is_template = self.results_tab == 3;
                let vis = |hwnd: HWND, on: bool| {
                    if !hwnd.is_null() {
                        ShowWindow(hwnd, if on { SW_SHOW } else { SW_HIDE });
                    }
                };
                // Document combo + Refresh on the checksum tab; the
                // Expected row shows only when a compare is active
                // (or initially, before any generation).
                let exp_visible = is_check && self.checksum_expected_visible;
                vis(self.res_doc, is_check);
                vis(self.res_refresh, is_check);
                vis(self.res_expected, exp_visible);
                vis(self.res_expected_label, exp_visible);
                if is_check {
                    if !self.res_doc.is_null() {
                        place_combo_centered(self.res_doc, s(8), (w - s(92)).max(s(60)), row_y + s(12), s(22), row_y, self.ui_font);
                    }
                    if !self.res_refresh.is_null() {
                        MoveWindow(self.res_refresh, w - s(84), row_y, s(76), s(24), 1);
                    }
                }
                let list_y = row_y + s(28);
                let exp_h = if exp_visible { s(24) } else { 0 };
                mv(self.res_list, 0, list_y, w, (ry + results_h_px - list_y - exp_h).max(0));
                vis(self.res_list, !is_stats && !is_template);
                // Template tab: path line + Open/Close row, tree below.
                vis(self.res_tpl_path, is_template);
                vis(self.res_tpl_open, is_template);
                vis(self.res_tpl_close, is_template);
                vis(self.res_tpl_reload, is_template);
                vis(self.res_tree, is_template);
                if is_template {
                    let close_x = w - s(84);
                    let open_x = close_x - s(80);
                    let reload_x = open_x - s(80);
                    if !self.res_tpl_path.is_null() {
                        MoveWindow(self.res_tpl_path, s(8), row_y + s(4), (reload_x - s(16)).max(s(80)), s(18), 1);
                    }
                    if !self.res_tpl_open.is_null() {
                        MoveWindow(self.res_tpl_open, open_x, row_y, s(76), s(24), 1);
                    }
                    if !self.res_tpl_reload.is_null() {
                        MoveWindow(self.res_tpl_reload, reload_x, row_y, s(76), s(24), 1);
                        let has_tpl = self.active_tab().and_then(|t| t.template.as_ref()).is_some();
                        unsafe {
                            EnableWindow(self.res_tpl_reload, has_tpl as i32);
                        }
                    }
                    if !self.res_tpl_close.is_null() {
                        MoveWindow(self.res_tpl_close, close_x, row_y, s(76), s(24), 1);
                    }
                    mv(self.res_tree, 0, list_y, w, (ry + results_h_px - list_y).max(0));
                }
                self.res_stats_rect = (s(8), list_y + s(22), (w - s(16)).max(0), (ry + results_h_px - list_y - s(30)).max(0));
                if exp_visible {
                    let ey = ry + results_h_px - s(24) + s(2);
                    if !self.res_expected.is_null() {
                        // HxD's Expected edit spans the remaining width.
                        MoveWindow(self.res_expected, s(150), ey, (w - s(158)).max(s(60)), s(20), 1);
                    }
                    if !self.res_expected_label.is_null() {
                        MoveWindow(self.res_expected_label, s(8), ey + s(2), s(140), s(18), 1);
                    }
                }
            } else {
                for hnd in [self.res_tab_hwnd, self.res_doc, self.res_refresh, self.res_list, self.res_expected, self.res_expected_label, self.res_tree, self.res_tpl_open, self.res_tpl_close, self.res_tpl_reload, self.res_tpl_path] {
                    if !hnd.is_null() {
                        ShowWindow(hnd, SW_HIDE);
                    }
                }
            }

            mv(self.status_hwnd, 0, h - status_h, w, status_h);
            // status parts
            if !self.status_hwnd.is_null() {
                // Offset | Block | Length | Modified | mode | transient
                // (mode starts at ~680px like HxD's status bar).
                let mut edges: Vec<i32> = vec![s(180), s(400), s(560), s(680), s(820), -1];
                SendMessageW(self.status_hwnd, SB_SETPARTS, edges.len(), edges.as_mut_ptr() as isize);
            }
            self.update_hex_scrollbar();
            self.update_status();
        }
    }

    pub fn layout_inspector_children(&self, w: i32, h: i32) {
        unsafe {
            let dpi_local = self.dpi;
            let s = |v: i32| crate::dialogs::scale(v, dpi_local);
            let nav_y = s(24) + s(22) + s(3);
            let nav_w = s(34);
            let nav_h = s(22);
            for (i, &bh) in self.insp_nav.iter().enumerate() {
                if !bh.is_null() {
                    MoveWindow(bh, s(6) + i as i32 * (nav_w + s(2)), nav_y, nav_w, nav_h, 1);
                }
            }
            let bottom_gb_y = h - s(88);
            if !self.insp_groupbox.is_null() {
                MoveWindow(self.insp_groupbox, s(6), bottom_gb_y, w - s(12), s(54), 1);
            }
            if !self.insp_endian_l.is_null() {
                MoveWindow(self.insp_endian_l, s(16), bottom_gb_y + s(22), s(120), s(20), 1);
            }
            if !self.insp_endian_b.is_null() {
                MoveWindow(self.insp_endian_b, s(150), bottom_gb_y + s(22), s(120), s(20), 1);
            }
            if !self.insp_hexbasis.is_null() {
                MoveWindow(self.insp_hexbasis, s(8), bottom_gb_y + s(58), w - s(16), s(20), 1);
            }
        }
    }
}

// -- child creation helpers ---------------------------------------------------------

#[cfg(windows)]
pub fn create_child(parent: HWND, class: &str, text: &str, style: WINDOW_STYLE, x: i32, y: i32, w: i32, h: i32, id: i32, ex: WINDOW_EX_STYLE, font: HFONT) -> HWND {
    unsafe {
        let t = wide(text);
        let hwnd = CreateWindowExW(
            ex,
            dialogs::pcw(class),
            t.as_ptr(),
            style | WS_CHILD | WS_VISIBLE,
            x,
            y,
            w,
            h,
            parent,
            id as *mut c_void,
            0 as HINSTANCE,
            std::ptr::null(),
        );
        if !hwnd.is_null() && !font.is_null() {
            SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
        }
        hwnd
    }
}

/// Position a combo so its (font-dictated) actual height is centred
/// on `center_y`: comctl ignores the requested height, so measure
/// the real rect after a provisional move and re-centre.
#[cfg(windows)]
fn place_combo_centered(hwnd: HWND, x: i32, w: i32, center_y: i32, req_h: i32, top_y: i32, font: HFONT) {
    unsafe {
        if hwnd.is_null() {
            return;
        }
        // Toolbar combos 6px taller: comctl derives the window
        // height from the edit-box item height (itemheight+6)
        // and resets it on MoveWindow, so re-apply every layout.
        // Never MoveWindow(req_h) here: at >100% DPI req_h
        // exceeds the derived height and comctl honors it,
        // leaving dead space under the top-anchored button.
        // Target item height comes from font metrics (native
        // item height = tmHeight+2, measured; reading
        // CB_GETITEMHEIGHT is unreliable: owner-drawn combos
        // report their creation-height-derived value instead).
        // GWLP_USERDATA caches the computed base (unused
        // otherwise on these controls).
        // (+6 rather than +4: the first extra pixels land below
        // the text; +6 puts a pixel above it too.)
        let _ = (req_h, top_y);
        let mut base = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if base == 0 {
            if !font.is_null() {
                let dc = GetDC(hwnd);
                if !dc.is_null() {
                    let old = SelectObject(dc, font as HGDIOBJ);
                    let mut tm = std::mem::zeroed::<TEXTMETRICW>();
                    if GetTextMetricsW(dc, &mut tm) != 0 && tm.tmHeight > 2 {
                        // Native item height = tmHeight + 2 (measured).
                        base = tm.tmHeight as isize + 2;
                    }
                    SelectObject(dc, old);
                    ReleaseDC(hwnd, dc);
                }
            }
            if base > 0 {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, base);
                // List items get a moderately taller height
                // (base+2; their font-default height reads cramped
                // against the taller selection field, full +6 was
                // too airy).
                let count = SendMessageW(hwnd, CB_GETCOUNT, 0, 0).max(0);
                for i in 0..count {
                    SendMessageW(hwnd, CB_SETITEMHEIGHT, i as usize, base + 2);
                }
            }
        }
        if base > 0 {
            SendMessageW(hwnd, CB_SETITEMHEIGHT, usize::MAX, base + 6);
        }
        let mut r = std::mem::zeroed::<RECT>();
        GetWindowRect(hwnd, &mut r);
        let hh = (r.bottom - r.top).max(1);
        // 1px below exact center: native combo text is anchored
        // to the edit-box top (pad invariant), so this is what
        // puts a pixel above the text relative to the buttons.
        MoveWindow(hwnd, x, center_y - hh / 2 + 1, w, hh, 1);
        // (Editable bpr combo text centering is handled by the
        // edit-child paint subclass, not here.)
    }
}

#[cfg(windows)]
fn build_children(app: &mut App, parent: HWND) {
    unsafe {
        let dpi_local = app.dpi;
        let s = |v: i32| crate::dialogs::scale(v, dpi_local);
        let uif = app.ui_font;
        // toolbar buttons (owner-drawn glyphs)
        let tb_defs: [(i32, &str); 9] = [
            (IDC_TB_NEW, "New"),
            (IDC_TB_OPEN, "Open"),
            (IDC_TB_SAVE, "Save"),
            (IDC_TB_SAVEAS, "Save As"),
            (IDC_TB_UNDO, "Undo"),
            (IDC_TB_REDO, "Redo"),
            (IDC_TB_FIND, "Find"),
            (IDC_TB_GOTO, "Go to"),
            (IDC_TB_INSP, "Data inspector"),
        ];
        for (id, tip) in tb_defs {
            let b = create_child(
                parent,
                "BUTTON",
                "",
                0x0000000B | WS_TABSTOP, // BS_OWNERDRAW
                s(6),
                s(3),
                s(30),
                s(26),
                id,
                0,
                uif,
            );
            app.tb_buttons.push(b);
            subclass_toolbar_button(b);
            add_tooltip(parent, b, tip);
        }
        app.adapt_btn = create_child(parent, "BUTTON", "", 0x0000000B | WS_TABSTOP, s(10), s(3), s(24), s(26), IDC_ADAPT, 0, uif);
        subclass_toolbar_button(app.adapt_btn);
        add_tooltip(parent, app.adapt_btn, "Adapt to window width");
        // combos
        app.bpr_combo = create_child(parent, "COMBOBOX", &app.bytes_per_row.to_string(), 0x0012 | WS_TABSTOP | WS_VSCROLL, s(300), s(5), s(58), s(22), IDC_BPR_COMBO, WS_EX_CLIENTEDGE, uif); // DROPDOWN|OWNERDRAWFIXED
        for it in ["8", "16", "32", "48", "64", "128"] {
            let wbuf = wide(it);
            SendMessageW(app.bpr_combo, CB_ADDSTRING, 0, wbuf.as_ptr() as isize);
        }
        add_tooltip(parent, app.bpr_combo, "Bytes per row");
        subclass_bpr_edit(app.bpr_combo);
        let cs_labels: Vec<&str> = hhd_core::encoding::TextCharset::ALL.iter().map(|c| c.label()).collect();
        app.charset_combo = create_child(parent, "COMBOBOX", "", 0x0013 | WS_TABSTOP | WS_VSCROLL, s(400), s(5), s(170), s(22), IDC_CHARSET_COMBO, WS_EX_CLIENTEDGE, uif); // DROPDOWNLIST|OWNERDRAWFIXED
        for it in &cs_labels {
            let wbuf = wide(it);
            SendMessageW(app.charset_combo, CB_ADDSTRING, 0, wbuf.as_ptr() as isize);
        }
        add_tooltip(parent, app.charset_combo, "Text encoding");
        app.base_combo = create_child(parent, "COMBOBOX", "", 0x0013 | WS_TABSTOP | WS_VSCROLL, s(600), s(5), s(62), s(22), IDC_BASE_COMBO, WS_EX_CLIENTEDGE, uif); // DROPDOWNLIST|OWNERDRAWFIXED
        for it in ["hex", "dec", "oct"] {
            let wbuf = wide(it);
            SendMessageW(app.base_combo, CB_ADDSTRING, 0, wbuf.as_ptr() as isize);
        }
        add_tooltip(parent, app.base_combo, "Offset base");
        // tab control
        app.tabs_hwnd = create_child(parent, "SysTabControl32", "", WS_TABSTOP, 0, s(32), s(600), s(23), IDC_TABS, 0, uif);
        subclass_tabs(app.tabs_hwnd);
        // hex view
        app.hex_hwnd = create_child(parent, "HHDHexView", "", WS_VSCROLL | WS_TABSTOP, 0, s(60), s(600), s(300), IDC_HEX, WS_EX_CLIENTEDGE, app.hex_font);
        // Second hex view, shown only for dual-pane data comparison
        // (bound to the partner tab via GWLP_USERDATA, see hex_wndproc).
        app.hex2_hwnd = create_child(parent, "HHDHexView", "", WS_VSCROLL | WS_TABSTOP, 0, s(60), s(300), s(300), IDC_HEX2, WS_EX_CLIENTEDGE, app.hex_font);
        // splitter
        app.splitter_hwnd = create_child(parent, "HHDSplitter", "", WS_TABSTOP, s(600), s(60), s(6), s(300), IDC_SPLITTER, 0, uif);
        // inspector pane + children
        app.insp_hwnd = create_child(parent, "HHDInspector", "", WS_TABSTOP | WS_VSCROLL, s(610), s(60), s(280), s(300), 4002, WS_EX_CLIENTEDGE, uif);
        let nav_labels = ["|<", "<", ">", ">|"];
        let nav_ids = [IDC_INSP_FIRST, IDC_INSP_PREV, IDC_INSP_NEXT, IDC_INSP_LAST];
        for i in 0..4 {
            app.insp_nav[i] = create_child(app.insp_hwnd, "BUTTON", nav_labels[i], 0 | WS_TABSTOP, s(6), s(50), s(34), s(22), nav_ids[i], 0, uif);
        }
        app.insp_groupbox = create_child(app.insp_hwnd, "BUTTON", "Byte order", 7, s(6), s(200), s(268), s(54), -1, 0, uif);
        app.insp_endian_l = create_child(app.insp_hwnd, "BUTTON", "Little endian", 9 | WS_TABSTOP | WS_GROUP, s(16), s(222), s(120), s(20), IDC_ENDIAN_L, 0, uif);
        app.insp_endian_b = create_child(app.insp_hwnd, "BUTTON", "Big endian", 9 | WS_TABSTOP, s(150), s(222), s(120), s(20), IDC_ENDIAN_B, 0, uif);
        app.insp_hexbasis = create_child(app.insp_hwnd, "BUTTON", "Hexadecimal basis (for integral numbers)", 3 | WS_TABSTOP, s(8), s(258), s(260), s(20), IDC_HEXBASIS, 0, uif);
        // results pane controls
        app.res_tab_hwnd = create_child(parent, "SysTabControl32", "", WS_TABSTOP, 0, s(400), s(600), s(22), IDC_RES_TABS, 0, uif);
        for (i, lab) in ["Checksum", "Search (0 hits)", "Statistics", "Template"].iter().enumerate() {
            let buf = wide(lab);
            let mut tc = TCITEMW { mask: TCIF_TEXT, dwState: 0, dwStateMask: 0, pszText: buf.as_ptr() as *mut u16, cchTextMax: 0, iImage: -1, lParam: 0 };
            SendMessageW(app.res_tab_hwnd, TCM_INSERTITEMW, i, &mut tc as *mut _ as isize);
        }
        // Document combo (HxD: one entry per document a checksum
        // was generated for; filled by refresh_results_list).
        app.res_doc = create_child(parent, "COMBOBOX", "", 0x0003 | WS_TABSTOP | WS_VSCROLL, s(8), s(430), s(500), s(22), IDC_RES_DOC, WS_EX_CLIENTEDGE, uif);
        app.res_refresh = create_child(parent, "BUTTON", "Refresh", 0 | WS_TABSTOP, s(500), s(430), s(76), s(24), IDC_RES_REFRESH, 0, uif);
        app.res_list = create_child(parent, "SysListView32", "", WS_TABSTOP | 1 | 4, 0, s(460), s(600), s(120), IDC_RES_LIST, WS_EX_CLIENTEDGE, uif);
        // Full-row selection + check/cross icons for the checksum tab.
        app.res_icons = make_check_icons(s(16).max(16));
        if app.res_icons != 0 {
            SendMessageW(app.res_list, 0x1003, 1, app.res_icons as isize); // LVM_SETIMAGELIST, LVSIL_SMALL=1
        }
        SendMessageW(app.res_list, 0x1036, 0x20, 0x20); // LVM_SETEXTENDEDLISTVIEWSTYLE: LVS_EX_FULLROWSELECT
        subclass_res_list(app.res_list);
        // Expected-result label + read-only edit (text comes from
        // the Generate dialog's Compare field, as in HxD).
        let _exp_label = create_child(parent, "STATIC", "Expected result:", 0, s(8), s(585), s(140), s(18), -1, 0, uif);
        app.store_expected_label(_exp_label);
        app.res_expected = create_child(parent, "EDIT", "", WS_TABSTOP | 0x0800, s(150), s(583), s(200), s(20), IDC_RES_EXPECTED, WS_EX_CLIENTEDGE, uif); // ES_READONLY (ES_LEFT = 0)
        // Template tab: path line, Open/Close buttons and a native
        // TreeView filling the rest of the pane (shown by layout_all).
        app.res_tpl_path = create_child(parent, "STATIC", "", 0, s(8), s(430), s(400), s(18), IDC_RES_TPL_PATH, 0, uif);
        app.res_tpl_open = create_child(parent, "BUTTON", "Open...", 0 | WS_TABSTOP, s(500), s(430), s(76), s(24), IDC_RES_TPL_OPEN, 0, uif);
        app.res_tpl_close = create_child(parent, "BUTTON", "Close", 0 | WS_TABSTOP, s(580), s(430), s(76), s(24), IDC_RES_TPL_CLOSE, 0, uif);
        app.res_tpl_reload = create_child(parent, "BUTTON", "Reload", 0 | WS_TABSTOP, s(420), s(430), s(76), s(24), IDC_RES_TPL_RELOAD, 0, uif);
        unsafe {
            EnableWindow(app.res_tpl_reload, 0);
        }
        app.res_tree = create_child(
            parent,
            "SysTreeView32",
            "",
            WS_TABSTOP | 0x0001 | 0x0002 | 0x0004 | 0x0020 | WS_HSCROLL | WS_VSCROLL, // TVS_HASBUTTONS|HASLINES|LINESATROOT|SHOWSELALWAYS
            0,
            s(460),
            s(600),
            s(120),
            IDC_RES_TEMPLATE_TREE,
            WS_EX_CLIENTEDGE,
            uif,
        );
        subclass_res_tree(app.res_tree);
        // status bar
        app.status_hwnd = CreateWindowExW(
            0,
            dialogs::pcw("msctls_statusbar32"),
            wide("").as_ptr(),
            WS_CHILD | WS_VISIBLE,
            0,
            0,
            100,
            s(23),
            parent,
            4005 as *mut c_void,
            0 as HINSTANCE,
            std::ptr::null(),
        );
        if !app.status_hwnd.is_null() {
            SendMessageW(app.status_hwnd, WM_SETFONT, app.ui_font as usize, 1);
            editor::subclass_status(app.status_hwnd);
        }
        app.sync_toolbar_combos();
    }
}

#[cfg(windows)]
impl App {
    fn store_expected_label(&mut self, hwnd: HWND) {
        self.res_expected_label = hwnd;
    }
}

#[cfg(windows)]
fn add_tooltip(parent: HWND, target: HWND, text: &str) {
    unsafe {
        thread_local! {
            static TT: std::cell::RefCell<Option<HWND>> = const { std::cell::RefCell::new(None) };
        }
        let tt = TT.with(|c| {
            let mut slot = c.borrow_mut();
            if let Some(h) = *slot {
                if !h.is_null() && IsWindow(h) != 0 {
                    return h;
                }
            }
            let h = CreateWindowExW(
                0x80, // WS_EX_TOPMOST
                TOOLTIPS_CLASS,
                wide("").as_ptr(),
                0x3 /* TTS_ALWYSHTIP | TTS_NOPREFIX */,
                0,
                0,
                0,
                0,
                parent,
                0 as *mut c_void,
                0 as HINSTANCE,
                std::ptr::null(),
            );
            *slot = Some(h);
            h
        });
        if tt.is_null() || target.is_null() {
            return;
        }
        let mut ti = TTTOOLINFOW {
            cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_IDISHWND,
            hwnd: target,
            uId: target as usize,
            rect: std::mem::zeroed::<RECT>(),
            hinst: 0 as HINSTANCE,
            lpszText: dialogs::pcw(text) as *mut u16,
            lParam: 0,
            lpReserved: std::ptr::null_mut(),
        };
        SendMessageW(tt, TTM_ADDTOOL, 0, &mut ti as *mut _ as isize);
        let _ = &mut ti;
    }
}

// -- menus -----------------------------------------------------------------------

#[cfg(windows)]
fn mi(menu: HMENU, text: &str, id: i32) {
    unsafe {
        AppendMenuW(menu, MF_STRING, id as usize, wide(text).as_ptr());
    }
}
#[cfg(windows)]
fn mi_sep(menu: HMENU) {
    unsafe {
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    }
}
#[cfg(windows)]
fn mi_sub(menu: HMENU, text: &str) -> HMENU {
    unsafe {
        let sub = CreatePopupMenu();
        AppendMenuW(menu, MF_POPUP, sub as usize, wide(text).as_ptr());
        sub
    }
}

#[cfg(windows)]
fn build_menu() -> HMENU {
    unsafe {
        let bar = CreateMenu();
        // File
        let file = mi_sub(bar, "&File");
        mi(file, "&New\tCtrl+N", IDM_NEW);
        mi(file, "&Open...\tCtrl+O", IDM_OPEN);
        mi(file, "&Close\tCtrl+F4", IDM_CLOSE_TAB);
        mi(file, "&Save\tCtrl+S", IDM_SAVE);
        mi(file, "Save &as...\tCtrl+Shift+S", IDM_SAVE_AS);
        mi_sep(file);
        mi(file, "Save all", IDM_SAVE_ALL);
        mi(file, "Close all", IDM_CLOSE_ALL);
        mi_sep(file);
        mi(file, "Save selection...", IDM_SAVE_SEL);
        mi_sep(file);
        let imp = mi_sub(file, "&Import");
        mi(imp, "Motorola S-Record...", IDM_IMP_SREC);
        mi(imp, "Intel Hex...", IDM_IMP_INTEL);
        mi(imp, "ETL Extended...", IDM_IMP_ETL);
        let exp = mi_sub(file, "&Export");
        mi(exp, "Intel HEX...", IDM_EXP_INTEL);
        mi(exp, "Motorola S-Record...", IDM_EXP_SREC);
        mi(exp, "C array...", IDM_EXP_C);
        mi_sep(file);
        let rec = mi_sub(file, "&Recent files");
        mi(rec, "(none)", 0);
        mi_sep(file);
        mi(file, "E&xit", IDM_EXIT);
        // Edit
        let edit = mi_sub(bar, "&Edit");
        mi(edit, "&Undo\tCtrl+Z", IDM_UNDO);
        mi(edit, "&Cut\tCtrl+X", IDM_CUT);
        mi(edit, "&Copy\tCtrl+C", IDM_COPY);
        mi(edit, "Paste &insert\tCtrl+V", IDM_PASTE_INS);
        mi(edit, "Paste &write\tCtrl+B", IDM_PASTE_WRITE);
        mi(edit, "&Delete\tDel", IDM_DELETE);
        mi_sep(edit);
        let ca = mi_sub(edit, "&Copy as");
        for (i, lab) in ["Pascal", "C", "C#", "Java", "Visual Basic .NET", "PureBasic", "Editor view", "HTML", "Richtext", "TeX"].iter().enumerate() {
            if i == 6 {
                mi_sep(ca);
            }
            mi(ca, lab, IDM_COPYAS0 + i as i32);
        }
        mi(edit, "&Insert bytes...", IDM_INSERT_BYTES);
        mi(edit, "&Fill selection...", IDM_FILL);
        mi_sep(edit);
        mi(edit, "Select &block...\tCtrl+E", IDM_SELECT_BLOCK);
        mi(edit, "Select &all\tCtrl+A", IDM_SELECT_ALL);
        mi(edit, "Copy &offset\tAlt+Ins", IDM_COPY_OFFSET);
        // Search
        let search = mi_sub(bar, "&Search");
        mi(search, "&Find\tCtrl+F", IDM_FIND);
        mi(search, "&Replace...\tCtrl+R", IDM_REPLACE);
        mi_sep(search);
        mi(search, "Find &again\tF3", IDM_FIND_NEXT);
        mi(search, "Find again (re&versed)\tShift+F3", IDM_FIND_PREV);
        mi_sep(search);
        mi(search, "&Go to...\tCtrl+G", IDM_GOTO);
        // View
        let view = mi_sub(bar, "&View");
        mi(view, "&Adapt to window width", IDM_ADAPT);
        mi(view, "&Bytes per row...", IDM_BPR_DIALOG);
        mi_sep(view);
        let enc = mi_sub(view, "Text &encoding");
        for (i, cs) in hhd_core::encoding::TextCharset::ALL.iter().enumerate() {
            mi(enc, cs.label(), IDM_ENC0 + i as i32);
        }
        let ob = mi_sub(view, "&Offset base");
        mi(ob, "Hexadecimal", IDM_BASE0);
        mi(ob, "Decimal", IDM_BASE0 + 1);
        mi(ob, "Octal", IDM_BASE0 + 2);
        let vc = mi_sub(view, "Visible &columns");
        mi(vc, "Hex and text", IDM_VIS0);
        mi(vc, "Hex only", IDM_VIS0 + 1);
        mi(vc, "Text only", IDM_VIS0 + 2);
        let bg = mi_sub(view, "Byte &group size");
        for (i, v) in [1, 2, 4, 8, 16].iter().enumerate() {
            mi(bg, &v.to_string(), IDM_GROUP0 + i as i32);
        }
        mi_sep(view);
        mi(view, "&Data inspector\tCtrl+Alt+D", IDM_INSP_TOGGLE);
        mi(view, "&Checksums\tCtrl+Alt+C", IDM_CHECKSUM_PANE);
        mi(view, "&Search results\tCtrl+Alt+S", IDM_SEARCH_PANE);
        mi(view, "Statistics pane", IDM_STATS_PANE);
        mi(view, "&Template pane", IDM_TEMPLATE_PANE);
        mi_sep(view);
        mi(view, "&Next tool window\tAlt+F7", IDM_NEXT_TOOL);
        mi(view, "&Prev tool window\tShift+Alt+F7", IDM_PREV_TOOL);
        mi_sep(view);
        mi(view, "&Refresh\tF5", IDM_REFRESH);
        // Analysis
        let analysis = mi_sub(bar, "&Analysis");
        mi(analysis, "&Statistics", IDM_STATS);
        mi(analysis, "&Checksums...", IDM_CHECKSUM_SHOW);
        mi_sep(analysis);
        mi(analysis, "Load &template...", IDM_TEMPLATE_LOAD);
        mi(analysis, "Close template", IDM_TEMPLATE_CLOSE);
        mi_sep(analysis);
        let dc = mi_sub(analysis, "&Data comparison");
        mi(dc, "Compare two files...", IDM_COMPARE);
        mi(dc, "End data comparison", IDM_END_COMPARE);
        // Tools
        let tools = mi_sub(bar, "&Tools");
        mi(tools, "Open main memory...\tShift+Ctrl+M", IDM_STUB_MEM);
        mi(tools, "Memory sections...", IDM_MEM_SECTIONS);
        mi(tools, "Open &disk...\tShift+Ctrl+D", IDM_STUB_DISK);
        mi(tools, "Open disk &image...\tShift+Ctrl+I", IDM_STUB_DISKIMG);
        mi_sep(tools);
        let ft = mi_sub(tools, "&File tools");
        mi(ft, "&Concatenate...", IDM_CONCAT);
        mi(ft, "&Split...", IDM_SPLIT);
        mi_sep(ft);
        mi(ft, "&Wipe securely (Shredder)...", IDM_SHREDDER);
        mi_sep(tools);
        mi(tools, "&Options...\tCtrl+Alt+O", IDM_OPTIONS);
        // Window
        let win = mi_sub(bar, "&Window");
        mi(win, "Tile vertically", IDM_STUB_TILEV);
        mi(win, "Tile horizontally", IDM_STUB_TILEH);
        mi(win, "Cascade", IDM_STUB_CASCADE);
        mi_sep(win);
        mi(win, "Activate document window", IDM_STUB_ACTIVATE);
        mi_sep(win);
        // dynamic document items appended in WM_INITMENUPOPUP
        // Help
        let help = mi_sub(bar, "&Help");
        mi(help, "&About", IDM_ABOUT);
        bar
    }
}

// -- toolbar glyphs ----------------------------------------------------------------

#[cfg(windows)]
fn pen_brush(_hdc: HDC, color: u32, width: i32) -> (HPEN, HBRUSH) {
    unsafe {
        let pen = CreatePen(PS_SOLID, width.max(1), color);
        let brush = CreateSolidBrush(color);
        (pen, brush)
    }
}
#[cfg(windows)]
fn unpen(hdc: HDC, pen: HPEN, old_pen: HGDIOBJ, brush: HBRUSH, old_brush: HGDIOBJ) {
    unsafe {
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        DeleteObject(pen as HGDIOBJ);
        DeleteObject(brush as HGDIOBJ);
    }
}

#[cfg(windows)]
fn draw_toolbar_glyph(hdc: HDC, id: i32, rc: &RECT, disabled: bool, pressed: bool) {
    unsafe {
        let x = rc.left + (rc.right - rc.left) / 2;
        let y = rc.top + (rc.bottom - rc.top) / 2;
        let u = ((rc.right - rc.left) as f32 / 30.0).max(0.5);
        let px = |v: f32| -> i32 { (v * u) as i32 };
        let w1 = px(1.2).max(1);
        let w2 = px(2.0).max(1);
        let w3 = px(3.0).max(2);
        let dark = if disabled { hexview::rgb(130, 130, 130) } else { hexview::rgb(35, 35, 35) };
        let blue: u32 = if disabled { hexview::rgb(130, 130, 130) } else { hexview::rgb(30, 90, 200) };
        let green: u32 = if disabled { hexview::rgb(130, 130, 130) } else { hexview::rgb(35, 155, 70) };
        let gfill = |r: u32, g: u32, b: u32| -> u32 {
            if disabled { hexview::rgb(175, 175, 175) } else { hexview::rgb(r, g, b) }
        };
        match id {
            IDC_TB_NEW => {
                // soft shadow
                let sb = CreateSolidBrush(hexview::rgb(185, 185, 185));
                let sob = SelectObject(hdc, sb as HGDIOBJ);
                Rectangle(hdc, x - px(6.0), y - px(9.0), x + px(8.0), y + px(10.0));
                SelectObject(hdc, sob);
                DeleteObject(sb as HGDIOBJ);
                // page
                let (pen, brush) = pen_brush(hdc, dark, w1);
                let op = SelectObject(hdc, pen as HGDIOBJ);
                let wb = CreateSolidBrush(0xFFFFFF);
                let ob = SelectObject(hdc, wb as HGDIOBJ);
                Rectangle(hdc, x - px(7.0), y - px(10.0), x + px(7.0), y + px(10.0));
                SelectObject(hdc, ob);
                DeleteObject(wb as HGDIOBJ);
                // folded corner
                let fb = CreateSolidBrush(hexview::rgb(215, 225, 240));
                let fob = SelectObject(hdc, fb as HGDIOBJ);
                let fold = [
                    POINT { x: x + px(3.0), y: y - px(10.0) },
                    POINT { x: x + px(3.0), y: y - px(6.0) },
                    POINT { x: x + px(7.0), y: y - px(6.0) },
                ];
                Polygon(hdc, fold.as_ptr(), 3);
                SelectObject(hdc, fob);
                DeleteObject(fb as HGDIOBJ);
                MoveToEx(hdc, x + px(3.0), y - px(10.0), std::ptr::null_mut());
                LineTo(hdc, x + px(3.0), y - px(6.0));
                LineTo(hdc, x + px(7.0), y - px(6.0));
                // text lines
                let p2 = CreatePen(PS_SOLID, w1, blue);
                let op2 = SelectObject(hdc, p2 as HGDIOBJ);
                for i in 0..3 {
                    let ly = y - px(2.0) + i * px(4.0);
                    MoveToEx(hdc, x - px(4.0), ly, std::ptr::null_mut());
                    LineTo(hdc, x + px(4.0), ly);
                }
                SelectObject(hdc, op2);
                DeleteObject(p2 as HGDIOBJ);
                unpen(hdc, pen, op, brush, 0 as HGDIOBJ);
            }
            IDC_TB_OPEN => {
                let (pen, brush) = pen_brush(hdc, dark, w1);
                let op = SelectObject(hdc, pen as HGDIOBJ);
                // back panel with tab
                let bb = CreateSolidBrush(gfill(242, 193, 78));
                let obb = SelectObject(hdc, bb as HGDIOBJ);
                let pts = [
                    POINT { x: x - px(11.0), y: y - px(7.0) },
                    POINT { x: x - px(6.0), y: y - px(7.0) },
                    POINT { x: x - px(4.0), y: y - px(4.0) },
                    POINT { x: x + px(11.0), y: y - px(4.0) },
                    POINT { x: x + px(11.0), y: y + px(9.0) },
                    POINT { x: x - px(11.0), y: y + px(9.0) },
                ];
                Polygon(hdc, pts.as_ptr(), 6);
                SelectObject(hdc, obb);
                DeleteObject(bb as HGDIOBJ);
                // front panel
                let fb = CreateSolidBrush(gfill(255, 224, 138));
                let ofb = SelectObject(hdc, fb as HGDIOBJ);
                Rectangle(hdc, x - px(11.0), y - px(3.0), x + px(11.0), y + px(9.0));
                SelectObject(hdc, ofb);
                DeleteObject(fb as HGDIOBJ);
                unpen(hdc, pen, op, brush, 0 as HGDIOBJ);
            }
            IDC_TB_SAVEAS => {
                draw_floppy(hdc, x - px(1.5), y - px(1.0), px, disabled);
                // pencil over the bottom-right corner: yellow body,
                // wood tip + lead, pink eraser end
                let yellow = gfill(250, 190, 45);
                let (pen, brush) = pen_brush(hdc, yellow, w3);
                let op = SelectObject(hdc, pen as HGDIOBJ);
                MoveToEx(hdc, x + px(5.0), y + px(8.0), std::ptr::null_mut());
                LineTo(hdc, x + px(11.0), y + px(2.0));
                SelectObject(hdc, op);
                let ep = CreatePen(PS_SOLID, w3, gfill(238, 150, 170));
                let oep = SelectObject(hdc, ep as HGDIOBJ);
                MoveToEx(hdc, x + px(11.0), y + px(2.0), std::ptr::null_mut());
                LineTo(hdc, x + px(12.5), y + px(0.5));
                SelectObject(hdc, oep);
                DeleteObject(ep as HGDIOBJ);
                // wood tip
                let tb = CreateSolidBrush(gfill(242, 205, 150));
                let otb = SelectObject(hdc, tb as HGDIOBJ);
                let tip = [
                    POINT { x: x + px(5.0), y: y + px(8.0) },
                    POINT { x: x + px(3.5), y: y + px(10.5) },
                    POINT { x: x + px(7.5), y: y + px(10.0) },
                ];
                Polygon(hdc, tip.as_ptr(), 3);
                SelectObject(hdc, otb);
                DeleteObject(tb as HGDIOBJ);
                // lead point
                let lb2 = CreateSolidBrush(dark);
                let olb = SelectObject(hdc, lb2 as HGDIOBJ);
                let lead = [
                    POINT { x: x + px(4.6), y: y + px(9.2) },
                    POINT { x: x + px(3.5), y: y + px(10.5) },
                    POINT { x: x + px(6.2), y: y + px(9.8) },
                ];
                Polygon(hdc, lead.as_ptr(), 3);
                SelectObject(hdc, olb);
                DeleteObject(lb2 as HGDIOBJ);
                unpen(hdc, pen, op, brush, 0 as HGDIOBJ);
            }
            IDC_TB_SAVE => draw_floppy(hdc, x, y, px, disabled),
            IDC_TB_UNDO | IDC_TB_REDO => {
                // Curved arrow: tail sweeps ~200deg around to a head
                // pointing outward at the upper corner (undo: head at
                // upper-left pointing left; redo mirrored).
                let undo = id == IDC_TB_UNDO;
                let (pen, brush) = pen_brush(hdc, blue, w3);
                let op = SelectObject(hdc, pen as HGDIOBJ);
                let (ccx, ccy) = if undo { (x + px(1.0), y + px(1.0)) } else { (x - px(1.0), y + px(1.0)) };
                let rad = px(8.0) as f32;
                let mut prev: Option<(i32, i32)> = None;
                for i in 0..=24 {
                    let f = i as f32 / 24.0;
                    let th_deg = if undo { 50.0 - 196.0 * f } else { 130.0 + 196.0 * f };
                    let th = th_deg.to_radians();
                    let cxp = ccx + (th.cos() * rad) as i32;
                    let cyp = ccy + (th.sin() * rad) as i32;
                    if let Some((qx, qy)) = prev {
                        MoveToEx(hdc, qx, qy, std::ptr::null_mut());
                        LineTo(hdc, cxp, cyp);
                    }
                    prev = Some((cxp, cyp));
                }
                SelectObject(hdc, op);
                // filled arrowhead at the arc start (upper corner)
                let (tip, b1, b2) = if undo {
                    (
                        POINT { x: x - px(10.0), y: y - px(3.0) },
                        POINT { x: x - px(5.0), y: y - px(7.5) },
                        POINT { x: x - px(5.0), y: y + px(1.5) },
                    )
                } else {
                    (
                        POINT { x: x + px(10.0), y: y - px(3.0) },
                        POINT { x: x + px(5.0), y: y - px(7.5) },
                        POINT { x: x + px(5.0), y: y + px(1.5) },
                    )
                };
                let pts = [tip, b1, b2];
                let hb = CreateSolidBrush(blue);
                let oh = SelectObject(hdc, hb as HGDIOBJ);
                let op2 = SelectObject(hdc, pen as HGDIOBJ);
                Polygon(hdc, pts.as_ptr(), 3);
                SelectObject(hdc, op2);
                SelectObject(hdc, oh);
                DeleteObject(hb as HGDIOBJ);
                unpen(hdc, pen, op, brush, 0 as HGDIOBJ);
            }
            IDC_TB_FIND => {
                // lens fill
                let lb = CreateSolidBrush(gfill(185, 218, 246));
                let olb = SelectObject(hdc, lb as HGDIOBJ);
                Ellipse(hdc, x - px(7.0), y - px(8.0), x + px(4.0), y + px(3.0));
                SelectObject(hdc, olb);
                DeleteObject(lb as HGDIOBJ);
                // glass highlight
                let hb = CreateSolidBrush(0xFFFFFF);
                let ohb = SelectObject(hdc, hb as HGDIOBJ);
                Ellipse(hdc, x - px(5.0), y - px(6.0), x - px(1.0), y - px(3.0));
                SelectObject(hdc, ohb);
                DeleteObject(hb as HGDIOBJ);
                // rim + handle
                let (pen, brush) = pen_brush(hdc, dark, w3);
                let op = SelectObject(hdc, pen as HGDIOBJ);
                let nb = GetStockObject(NULL_BRUSH);
                let ob = SelectObject(hdc, nb);
                Ellipse(hdc, x - px(7.0), y - px(8.0), x + px(4.0), y + px(3.0));
                SelectObject(hdc, ob);
                MoveToEx(hdc, x + px(2.0), y + px(2.0), std::ptr::null_mut());
                LineTo(hdc, x + px(9.0), y + px(9.0));
                unpen(hdc, pen, op, brush, 0 as HGDIOBJ);
            }
            IDC_TB_GOTO => {
                // solid arrow to a vertical bar
                let (pen, brush) = pen_brush(hdc, green, w1);
                let op = SelectObject(hdc, pen as HGDIOBJ);
                let pts = [
                    POINT { x: x - px(10.0), y: y - px(2.0) },
                    POINT { x: x + px(4.0), y: y - px(2.0) },
                    POINT { x: x + px(4.0), y: y - px(5.0) },
                    POINT { x: x + px(10.0), y: y },
                    POINT { x: x + px(4.0), y: y + px(5.0) },
                    POINT { x: x + px(4.0), y: y + px(2.0) },
                    POINT { x: x - px(10.0), y: y + px(2.0) },
                ];
                Polygon(hdc, pts.as_ptr(), 7);
                Rectangle(hdc, x + px(10.0), y - px(7.0), x + px(12.0), y + px(7.0));
                unpen(hdc, pen, op, brush, 0 as HGDIOBJ);
            }
            IDC_TB_INSP => {
                let (pen, brush) = pen_brush(hdc, dark, w1);
                let op = SelectObject(hdc, pen as HGDIOBJ);
                // body
                let wb = CreateSolidBrush(0xFFFFFF);
                let ob = SelectObject(hdc, wb as HGDIOBJ);
                Rectangle(hdc, x - px(10.0), y - px(9.0), x + px(10.0), y + px(9.0));
                SelectObject(hdc, ob);
                DeleteObject(wb as HGDIOBJ);
                // title strip
                let tb = CreateSolidBrush(gfill(199, 221, 242));
                let otb = SelectObject(hdc, tb as HGDIOBJ);
                Rectangle(hdc, x - px(10.0), y - px(9.0), x + px(10.0), y - px(5.0));
                SelectObject(hdc, otb);
                DeleteObject(tb as HGDIOBJ);
                // right sidebar
                let sb = CreateSolidBrush(gfill(169, 198, 232));
                let osb = SelectObject(hdc, sb as HGDIOBJ);
                Rectangle(hdc, x + px(4.0), y - px(5.0), x + px(10.0), y + px(9.0));
                SelectObject(hdc, osb);
                DeleteObject(sb as HGDIOBJ);
                // body lines
                let gp = CreatePen(PS_SOLID, w1, hexview::rgb(150, 150, 150));
                let ogp = SelectObject(hdc, gp as HGDIOBJ);
                for i in 0..3 {
                    let ly = y - px(1.0) + i * px(4.0);
                    MoveToEx(hdc, x - px(7.0), ly, std::ptr::null_mut());
                    LineTo(hdc, x + px(1.0), ly);
                }
                SelectObject(hdc, ogp);
                DeleteObject(gp as HGDIOBJ);
                // sidebar grip dots
                let db = CreateSolidBrush(dark);
                let odb = SelectObject(hdc, db as HGDIOBJ);
                Rectangle(hdc, x + px(6.0), y + px(1.0), x + px(7.0), y + px(2.0));
                Rectangle(hdc, x + px(6.0), y + px(4.0), x + px(7.0), y + px(5.0));
                SelectObject(hdc, odb);
                DeleteObject(db as HGDIOBJ);
                unpen(hdc, pen, op, brush, 0 as HGDIOBJ);
            }
            IDC_ADAPT => {
                // "Fit to width": end bars with a double-headed arrow
                // between them (adapts the row width to the window).
                let (pen, brush) = pen_brush(hdc, if pressed { blue } else { dark }, w2);
                let op = SelectObject(hdc, pen as HGDIOBJ);
                MoveToEx(hdc, x - px(9.0), y - px(6.0), std::ptr::null_mut());
                LineTo(hdc, x - px(9.0), y + px(6.0));
                MoveToEx(hdc, x + px(9.0), y - px(6.0), std::ptr::null_mut());
                LineTo(hdc, x + px(9.0), y + px(6.0));
                MoveToEx(hdc, x - px(9.0), y, std::ptr::null_mut());
                LineTo(hdc, x + px(9.0), y);
                MoveToEx(hdc, x - px(5.0), y - px(4.0), std::ptr::null_mut());
                LineTo(hdc, x - px(9.0), y);
                LineTo(hdc, x - px(5.0), y + px(4.0));
                MoveToEx(hdc, x + px(5.0), y - px(4.0), std::ptr::null_mut());
                LineTo(hdc, x + px(9.0), y);
                LineTo(hdc, x + px(5.0), y + px(4.0));
                unpen(hdc, pen, op, brush, 0 as HGDIOBJ);
            }
            _ => {}
        }
    }
}

#[cfg(windows)]
fn draw_floppy(hdc: HDC, x: i32, y: i32, px: impl Fn(f32) -> i32, disabled: bool) {
    unsafe {
        let dark = if disabled { hexview::rgb(130, 130, 130) } else { hexview::rgb(35, 35, 35) };
        let body_c = if disabled { hexview::rgb(150, 150, 150) } else { hexview::rgb(42, 91, 215) };
        let (pen, brush) = pen_brush(hdc, dark, px(1.2).max(1));
        let op = SelectObject(hdc, pen as HGDIOBJ);
        // body
        let db = CreateSolidBrush(body_c);
        let ob = SelectObject(hdc, db as HGDIOBJ);
        Rectangle(hdc, x - px(9.0), y - px(9.0), x + px(9.0), y + px(9.0));
        SelectObject(hdc, ob);
        DeleteObject(db as HGDIOBJ);
        // shutter
        let sb = CreateSolidBrush(if disabled { hexview::rgb(190, 190, 190) } else { hexview::rgb(215, 215, 215) });
        let osb = SelectObject(hdc, sb as HGDIOBJ);
        Rectangle(hdc, x - px(5.0), y - px(9.0), x + px(5.0), y - px(2.0));
        SelectObject(hdc, osb);
        DeleteObject(sb as HGDIOBJ);
        // shutter window slot
        let kb = CreateSolidBrush(dark);
        let okb = SelectObject(hdc, kb as HGDIOBJ);
        Rectangle(hdc, x - px(2.0), y - px(7.0), x + px(2.0), y - px(4.0));
        SelectObject(hdc, okb);
        DeleteObject(kb as HGDIOBJ);
        // label
        let wb = CreateSolidBrush(if disabled { hexview::rgb(210, 210, 210) } else { 0xFFFFFF });
        let ob2 = SelectObject(hdc, wb as HGDIOBJ);
        Rectangle(hdc, x - px(6.0), y + px(2.0), x + px(6.0), y + px(8.0));
        SelectObject(hdc, ob2);
        DeleteObject(wb as HGDIOBJ);
        // label lines
        let gp = CreatePen(PS_SOLID, px(1.2).max(1), hexview::rgb(140, 140, 140));
        let ogp = SelectObject(hdc, gp as HGDIOBJ);
        MoveToEx(hdc, x - px(4.0), y + px(4.0), std::ptr::null_mut());
        LineTo(hdc, x + px(4.0), y + px(4.0));
        MoveToEx(hdc, x - px(4.0), y + px(6.0), std::ptr::null_mut());
        LineTo(hdc, x + px(2.0), y + px(6.0));
        SelectObject(hdc, ogp);
        DeleteObject(gp as HGDIOBJ);
        unpen(hdc, pen, op, brush, 0 as HGDIOBJ);
    }
}

// -- main window procedure -------------------------------------------------------

#[cfg(windows)]
unsafe extern "system" fn main_wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> LRESULT {
    unsafe {
        let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
        if app_ptr.is_null() {
            if msg == WM_CREATE {
                let cs = &*(lp as *const CREATESTRUCTW);
                let ptr = cs.lpCreateParams as *mut App;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
                let app = &mut *ptr;
                app.main_hwnd = hwnd;
                app.dpi = GetDpiForWindow(hwnd).max(96);
                app.make_fonts();
                app.menu_bar = build_menu();
                SetMenu(hwnd, app.menu_bar);
                build_children(app, hwnd);
                DragAcceptFiles(hwnd, 1);
                app.layout_all(hwnd);
                app.refresh_results_list();
                app.refresh_tabs();
                app.update_status();
                app.reset_blink();
                SetFocus(app.hex_hwnd);
                return 0;
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let app = &mut *app_ptr;
        match msg {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                app.check_active_tab_changed();
                let mut ps = std::mem::zeroed::<PAINTSTRUCT>();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = std::mem::zeroed::<RECT>();
                GetClientRect(hwnd, &mut rc);
                let brush = CreateSolidBrush(GetSysColor(COLOR_BTNFACE));
                FillRect(hdc, &mut rc, brush);
                DeleteObject(brush as HGDIOBJ);
                if app.show_results && app.results_tab == 2 {
                    app.draw_stats_histogram(hdc);
                }
                EndPaint(hwnd, &mut ps);
                0
            }
            WM_MOUSEMOVE => {
                if app.show_results && app.results_tab == 2 {
                    let mx = (lp as u32 & 0xFFFF) as i16 as i32;
                    let my = ((lp as u32 >> 16) & 0xFFFF) as i16 as i32;
                    let (x, y, w, h) = app.res_stats_rect;
                    let cy = y + app.s(20);
                    let ch = h - app.s(20);
                    let mut hover: Option<usize> = None;
                    if w > 0 && mx >= x && mx < x + w && my >= cy && my < cy + ch {
                        hover = Some((((mx - x) as i64 * 256) / w as i64).clamp(0, 255) as usize);
                    }
                    if app.stats_hover != hover {
                        app.stats_hover = hover;
                        if let Some(v) = hover {
                            if let Some(freq) = &app.stats_freq {
                                let total: u64 = freq.iter().sum();
                                let count = freq[v];
                                let maxf = freq.iter().copied().max().unwrap_or(0);
                                let pct = if total > 0 { count as f64 * 100.0 / total as f64 } else { 0.0 };
                                let maxmark = if count > 0 && count == maxf { " (Maximum)" } else { "" };
                                app.status_message = format!("Offset(h): {v:X}h  {pct:.2}%{maxmark}  Count: {count}");
                            }
                        } else {
                            app.status_message = String::new();
                        }
                        app.update_status();
                        let mut r = RECT { left: x, top: y, right: x + w, bottom: y + h };
                        InvalidateRect(hwnd, &mut r, 0);
                    }
                }
                0
            }
            WM_SIZE => {
                if (wp as u32 & 0xFFFF) != 2 {
                    // SIZE_MINIMIZED: keep last normal placement
                    app.capture_window_rect(hwnd);
                }
                app.layout_all(hwnd);
                if app.adapt_width && !app.bpr_combo.is_null() {
                    let txt = app.effective_bpr_pub().to_string();
                    let w = wide(&txt);
                    SendMessageW(app.bpr_combo, WM_SETTEXT, 0, w.as_ptr() as isize);
                }
                0
            }
            WM_DPICHANGED => {
                let new_dpi = (wp & 0xFFFF) as u32;
                app.dpi = new_dpi.max(96);
                app.make_fonts();
                let rect = &*(lp as *const RECT);
                SetWindowPos(hwnd, 0 as HWND, rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top, SWP_NOZORDER | SWP_NOACTIVATE);
                app.layout_all(hwnd);
                app.invalidate_all();
                0
            }
            WM_MOVE => {
                app.capture_window_rect(hwnd);
                0
            }
            WM_EXITSIZEMOVE => {
                // interactive move/resize finished: persist placement now
                app.capture_window_rect(hwnd);
                app.save_settings_now();
                0
            }
            WM_SYSCOMMAND => {
                let r = DefWindowProcW(hwnd, msg, wp, lp);
                let cmd = wp & 0xFFF0;
                if cmd == SC_MAXIMIZE as usize || cmd == SC_RESTORE as usize {
                    app.capture_window_rect(hwnd);
                    app.save_settings_now();
                }
                r
            }
            WM_TIMER => {
                if wp == 1 && app.blink_last.elapsed() >= std::time::Duration::from_millis(530) {
                    app.caret_blink_on = !app.caret_blink_on;
                    app.blink_last = Instant::now();
                    app.invalidate_hex();
                }
                0
            }
            WM_COMMAND => {
                let id = (wp & 0xFFFF) as i32;
                let code = ((wp >> 16) & 0xFFFF) as u32;
                if lp == 0 {
                    // menu / accelerator
                    app.handle_command_id(hwnd, id);
                } else {
                    app.handle_control_command(hwnd, id, code, lp as HWND);
                }
                0
            }
            WM_NOTIFY => {
                let hdr = &*(lp as *const NMHDR);
                app.handle_notify(hwnd, hdr);
                0
            }
            WM_DRAWITEM => {
                let dis = &*(lp as *const DRAWITEMSTRUCT);
                draw_item(app, dis);
                1
            }
            WM_INITMENUPOPUP => {
                app.update_popup_menu(wp as HMENU, (lp & 0xFFFF) as i32);
                0
            }
            WM_CLOSE => {
                if app.try_quit(hwnd) {
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_DESTROY => {
                app.capture_window_rect(hwnd);
                app.on_close_save();
                KillTimer(hwnd, 1);
                PostQuitMessage(0);
                0
            }
            WM_DROPFILES => {
                let count = DragQueryFileW(wp as HDROP, 0xFFFFFFFF, std::ptr::null_mut(), 0);
                for i in 0..count {
                    let len = DragQueryFileW(wp as HDROP, i, std::ptr::null_mut(), 0);
                    let mut buf = vec![0u16; (len + 1) as usize];
                    DragQueryFileW(wp as HDROP, i, buf.as_mut_ptr(), buf.len() as u32);
                    let path = String::from_utf16_lossy(&buf[..len as usize]);
                    app.open_path_idx(PathBuf::from(path));
                }
                DragFinish(wp as HDROP);
                app.refresh_tabs();
                app.focus_hex(hwnd);
                app.invalidate_all();
                0
            }
            WM_CHECKSUMS_DONE => {
                app.on_checksums_done(wp, lp as usize);
                let main_h = app.main_hwnd;
                app.layout_all(main_h);
                app.refresh_results_list();
                app.update_status();
                0
            }
            WM_STATS_DONE => {
                app.on_stats_done(hwnd, wp);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

#[cfg(windows)]
type HDROP = *mut c_void;

#[cfg(windows)]
extern "system" {
    fn DragAcceptFiles(hwnd: HWND, accept: i32);
    fn DragQueryFileW(drop: HDROP, index: u32, buf: *mut u16, len: u32) -> u32;
    fn DragFinish(drop: HDROP);
    fn SetProcessDpiAwarenessContext(context: *mut c_void) -> i32;
}

#[cfg(windows)]
extern "system" {
    fn SetWindowSubclass(hwnd: HWND, proc: isize, id: usize, data: usize) -> i32;
    fn DefSubclassProc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> LRESULT;
}

#[cfg(windows)]
unsafe extern "system" fn tb_subclass_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize, _id: usize, _data: usize) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEMOVE => {
                let app_ptr = crate::editor::app_of(hwnd);
                if !app_ptr.is_null() {
                    let app = &mut *app_ptr;
                    let id = GetDlgCtrlID(hwnd) as i32;
                    if app.hover_btn != id {
                        app.hover_btn = id;
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                }
                DefSubclassProc(hwnd, msg, wp, lp)
            }
            WM_MOUSELEAVE => {
                let app_ptr = crate::editor::app_of(hwnd);
                if !app_ptr.is_null() {
                    let app = &mut *app_ptr;
                    let id = GetDlgCtrlID(hwnd) as i32;
                    if app.hover_btn == id {
                        app.hover_btn = 0;
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                }
                DefSubclassProc(hwnd, msg, wp, lp)
            }
            _ => DefSubclassProc(hwnd, msg, wp, lp),
        }
    }
}

#[cfg(windows)]
fn subclass_toolbar_button(hwnd: HWND) {
    unsafe {
        SetWindowSubclass(hwnd, tb_subclass_proc as *const () as isize, 1, 0);
    }
}

/// Results-list keys for the checksum row: Ctrl+C copies the value,
/// Delete clears the row (HxD context-menu/keyboard behaviour).
/// Ctrl state is tracked from keydown/keyup sequence: GetKeyState
/// at dispatch time loses it when events are batched.
#[cfg(windows)]
unsafe extern "system" fn res_list_subclass_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize, _id: usize, _data: usize) -> LRESULT {
    unsafe {
        thread_local! {
            static CTRL_DOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        if msg == WM_KEYDOWN && wp == VK_CONTROL as usize {
            CTRL_DOWN.with(|c| c.set(true));
        } else if msg == WM_KEYUP && wp == VK_CONTROL as usize {
            CTRL_DOWN.with(|c| c.set(false));
        } else if msg == WM_KEYDOWN {
            let app_ptr = crate::editor::app_of(hwnd);
            if !app_ptr.is_null() {
                let app = &mut *app_ptr;
                if app.results_tab == 0 && app.checksum_row.is_some() {
                    if wp == VK_DELETE as usize {
                        app.delete_checksum_row();
                        return 0;
                    }
                    let ctrl = CTRL_DOWN.with(|c| c.get()) || get_key_state(VK_CONTROL);
                    if wp == 0x43 && ctrl {
                        app.copy_checksum_row();
                        return 0;
                    }
                }
            }
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

#[cfg(windows)]
fn subclass_res_list(hwnd: HWND) {
    unsafe {
        SetWindowSubclass(hwnd, res_list_subclass_proc as *const () as isize, 1, 0);
    }
}

/// Enter on the template tree's caret row must select the row's
/// byte range like a click. A caret change fires TVN_SELCHANGED,
/// but Enter changes no selection, so intercept it here (the
/// TVN_KEYDOWN notify handler in handle_notify covers the case
/// where the notify is delivered instead).
#[cfg(windows)]
unsafe extern "system" fn res_tree_subclass_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize, _id: usize, _data: usize) -> LRESULT {
    unsafe {
        if msg == WM_KEYDOWN && wp == VK_RETURN as usize {
            let app_ptr = crate::editor::app_of(hwnd);
            if !app_ptr.is_null() {
                let app = &mut *app_ptr;
                if app.results_tab == 3 {
                    app.template_row_selected();
                    return 0;
                }
            }
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

#[cfg(windows)]
fn subclass_res_tree(hwnd: HWND) {
    unsafe {
        SetWindowSubclass(hwnd, res_tree_subclass_proc as *const () as isize, 1, 0);
    }
}

/// Middle-click on a document tab closes that tab (with the
/// usual modified-tab confirmation via request_close_tab).
#[cfg(windows)]
unsafe extern "system" fn tabs_subclass_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize, _id: usize, _data: usize) -> LRESULT {
    unsafe {
        const WM_MBUTTONDOWN: u32 = 0x0207;
        const TCM_HITTEST: u32 = 0x130D;
        if msg == WM_MBUTTONDOWN {
            let app_ptr = crate::editor::app_of(hwnd);
            if !app_ptr.is_null() {
                #[repr(C)]
                struct TCHitTestInfo {
                    pt: POINT,
                    flags: u32,
                }
                let mut hit = TCHitTestInfo {
                    pt: POINT {
                        x: (lp & 0xFFFF) as i16 as i32,
                        y: ((lp >> 16) & 0xFFFF) as i16 as i32,
                    },
                    flags: 0,
                };
                let idx = SendMessageW(hwnd, TCM_HITTEST, 0, &mut hit as *mut _ as isize);
                if idx >= 0 {
                    let app = &mut *app_ptr;
                    let main = app.main_hwnd;
                    app.request_close_tab(main, idx as usize);
                    return 0;
                }
            }
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

#[cfg(windows)]
fn subclass_tabs(hwnd: HWND) {
    unsafe {
        SetWindowSubclass(hwnd, tabs_subclass_proc as *const () as isize, 1, 0);
    }
}

/// Custom paint for the editable bpr combo's edit child: native
/// EDIT text is top-anchored, so draw bg + text (with selection)
/// shifted down 1 logical px to match the owner-drawn combos'
/// centered text. The system caret is hidden while focused; we
/// draw a static caret at the (shifted) text position instead.
#[cfg(windows)]
unsafe extern "system" fn bpr_edit_subclass_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize, _id: usize, _data: usize) -> LRESULT {
    unsafe {
        const WM_PAINT: u32 = 0x000F;
        const WM_SETFOCUS: u32 = 0x0007;
        const EM_GETSEL: u32 = 0x00B0;
        if msg == WM_SETFOCUS {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            HideCaret(hwnd);
            return r;
        }
        if msg == WM_PAINT {
            let parent = GetParent(hwnd);
            let grand = if parent.is_null() { hwnd } else { GetParent(parent) };
            let app_ptr = GetWindowLongPtrW(grand, GWLP_USERDATA) as *mut App;
            let dpi = if app_ptr.is_null() { 96 } else { (*app_ptr).dpi.max(96) };
            let dy = crate::dialogs::scale(1, dpi);
            let mut ps = std::mem::zeroed::<PAINTSTRUCT>();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_null() {
                let mut rc = std::mem::zeroed::<RECT>();
                GetClientRect(hwnd, &mut rc);
                let brush = CreateSolidBrush(GetSysColor(COLOR_WINDOW));
                let mut bg = rc;
                FillRect(hdc, &mut bg, brush);
                DeleteObject(brush as HGDIOBJ);
                let font = SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT;
                let old_font = if font.is_null() {
                    0 as HFONT
                } else {
                    SelectObject(hdc, font as HGDIOBJ) as HFONT
                };
                let mut tm = std::mem::zeroed::<TEXTMETRICW>();
                GetTextMetricsW(hdc, &mut tm);
                let mut buf = vec![0u16; 256];
                let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), 256).max(0) as usize;
                let (sel_start, sel_end) = {
                    let mut a: i32 = 0;
                    let mut b: i32 = 0;
                    SendMessageW(hwnd, EM_GETSEL, &mut a as *mut i32 as usize, &mut b as *mut i32 as isize);
                    (a.max(0) as usize, b.max(0) as usize)
                };
                let focused = GetFocus() == hwnd;
                let x0 = crate::dialogs::scale(2, dpi);
                let y0 = crate::dialogs::scale(1, dpi) + dy;
                let text_w = |hdc: HDC, s: &[u16]| -> i32 {
                    let mut sz = std::mem::zeroed::<SIZE>();
                    if !s.is_empty() {
                        GetTextExtentPoint32W(hdc, s.as_ptr(), s.len() as i32, &mut sz);
                    }
                    sz.cx
                };
                SetBkMode(hdc, TRANSPARENT as i32);
                // pre-selection segment
                SetTextColor(hdc, GetSysColor(COLOR_WINDOWTEXT));
                if sel_start > 0 {
                    TextOutW(hdc, x0, y0, buf.as_ptr(), sel_start as i32);
                }
                // selected segment
                let mut x = x0 + text_w(hdc, &buf[..sel_start.min(n)]);
                if sel_end > sel_start {
                    let w = text_w(hdc, &buf[sel_start..sel_end.min(n)]);
                    let mut sr = RECT {
                        left: x,
                        top: 0,
                        right: x + w,
                        bottom: rc.bottom,
                    };
                    let hb = CreateSolidBrush(GetSysColor(COLOR_HIGHLIGHT));
                    FillRect(hdc, &mut sr, hb);
                    DeleteObject(hb as HGDIOBJ);
                    SetTextColor(hdc, GetSysColor(COLOR_HIGHLIGHTTEXT));
                    TextOutW(hdc, x, y0, buf.as_ptr().add(sel_start), (sel_end - sel_start) as i32);
                    x += w;
                }
                // post-selection segment
                SetTextColor(hdc, GetSysColor(COLOR_WINDOWTEXT));
                if sel_end < n {
                    TextOutW(hdc, x, y0, buf.as_ptr().add(sel_end), (n - sel_end) as i32);
                }
                // static caret at the shifted caret position
                if focused {
                    let caret_pos = sel_end.min(n);
                    let cx = x0 + text_w(hdc, &buf[..caret_pos]);
                    let pen = CreatePen(PS_SOLID, 1, GetSysColor(COLOR_WINDOWTEXT));
                    let oldp = SelectObject(hdc, pen as HGDIOBJ);
                    let nb = GetStockObject(NULL_BRUSH);
                    let oldb = SelectObject(hdc, nb);
                    Rectangle(hdc, cx, y0, cx + 1, y0 + tm.tmHeight);
                    SelectObject(hdc, oldb);
                    SelectObject(hdc, oldp);
                    DeleteObject(pen as HGDIOBJ);
                }
                if !font.is_null() {
                    SelectObject(hdc, old_font as HGDIOBJ);
                }
                EndPaint(hwnd, &mut ps);
                return 0;
            }
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

static mut FOUND_EDIT: HWND = 0 as HWND;

#[cfg(windows)]
unsafe extern "system" fn find_edit_cb(hwnd: HWND, _lp: isize) -> i32 {
    unsafe {
        let mut cls = [0u16; 16];
        let n = GetClassNameW(hwnd, cls.as_mut_ptr(), 16);
        if n == 4 && &cls[..4] == [b'E' as u16, b'd' as u16, b'i' as u16, b't' as u16] {
            FOUND_EDIT = hwnd;
            return 0;
        }
        1
    }
}

#[cfg(windows)]
fn subclass_bpr_edit(combo: HWND) {
    unsafe {
        FOUND_EDIT = 0 as HWND;
        EnumChildWindows(combo, Some(find_edit_cb), 0);
        if !FOUND_EDIT.is_null() {
            SetWindowSubclass(FOUND_EDIT, bpr_edit_subclass_proc as *const () as isize, 1, 0);
        }
    }
}

#[cfg(windows)]
/// Owner-drawn toolbar combos: native combo text is
/// top-anchored, so we draw the selection field and list
/// items with vertically centered text instead.
#[cfg(windows)]
fn draw_combo_item(app: &App, dis: &DRAWITEMSTRUCT) {
    unsafe {
        let hdc = dis.hDC;
        let rc = dis.rcItem;
        let hwnd = dis.hwndItem;
        // WM_GETFONT on the combo proved unreliable here (null ->
        // stock-font garbage); the toolbar font is ours anyway.
        let combo_font = app.ui_font;
        let old_font = if combo_font.is_null() {
            0 as HFONT
        } else {
            SelectObject(hdc, combo_font as HGDIOBJ) as HFONT
        };
        SetBkMode(hdc, TRANSPARENT as i32);
        // Known item labels (CB_GETLBTEXT proved unreliable on
        // owner-drawn combos here). Field draws are inset by the
        // client edge (rc.left > 0); list items start at left=0.
        // Both carry itemID = the item index (field: current sel).
        let item_text: Vec<u16> = match dis.CtlID as i32 {
            IDC_CHARSET_COMBO => hhd_core::encoding::TextCharset::ALL
                .get(dis.itemID as usize)
                .map(|c| wide(c.label()))
                .unwrap_or_default(),
            IDC_BASE_COMBO => ["hex", "dec", "oct"]
                .get(dis.itemID as usize)
                .map(|s| wide(s))
                .unwrap_or_default(),
            IDC_BPR_COMBO => ["8", "16", "32", "48", "64", "128"]
                .get(dis.itemID as usize)
                .map(|s| wide(s))
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let item_len = item_text.len().saturating_sub(1) as i32;
        if rc.left == 0 {
            // Dropdown list item.
            let selected = (dis.itemState & ODS_SELECTED) != 0;
            let disabled = (dis.itemState & ODS_DISABLED) != 0;
            let bg = if selected {
                GetSysColor(COLOR_HIGHLIGHT)
            } else {
                GetSysColor(COLOR_WINDOW)
            };
            let brush = CreateSolidBrush(bg);
            let mut r2 = rc;
            FillRect(hdc, &mut r2, brush);
            DeleteObject(brush as HGDIOBJ);
            let fg = if disabled {
                GetSysColor(COLOR_GRAYTEXT)
            } else if selected {
                GetSysColor(COLOR_HIGHLIGHTTEXT)
            } else {
                GetSysColor(COLOR_WINDOWTEXT)
            };
            SetTextColor(hdc, fg);
            let mut tr = rc;
            tr.left += crate::dialogs::scale(3, app.dpi);
            DrawTextW(
                hdc,
                item_text.as_ptr(),
                item_len,
                &mut tr,
                DT_VCENTER | DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS,
            );
            if (dis.itemState & ODS_FOCUS) != 0 {
                let mut fr = rc;
                fr.left += 1;
                fr.top += 1;
                fr.right -= 1;
                fr.bottom -= 1;
                DrawFocusRect(hdc, &mut fr);
            }
        } else {
            // Selection field: white field + centered text. The
            // dropdown button is NOT part of rcItem (the combo
            // paints it natively outside the client-edge inset),
            // so owner-draw must not draw a button here.
            let disabled = (dis.itemState & ODS_DISABLED) != 0;
            let brush = CreateSolidBrush(GetSysColor(COLOR_WINDOW));
            let mut field = rc;
            FillRect(hdc, &mut field, brush);
            DeleteObject(brush as HGDIOBJ);
            SetTextColor(
                hdc,
                if disabled {
                    GetSysColor(COLOR_GRAYTEXT)
                } else {
                    GetSysColor(COLOR_WINDOWTEXT)
                },
            );
            // Editable bpr combo: field text is the typed value,
            // not the item label.
            let mut field_text = item_text.clone();
            if dis.CtlID as i32 == IDC_BPR_COMBO {
                let mut buf = vec![0u16; 64];
                let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), 64).max(0) as usize;
                buf.truncate(n);
                buf.push(0);
                field_text = buf;
            }
            let field_len = field_text.len().saturating_sub(1) as i32;
            let mut tr = field;
            tr.left += crate::dialogs::scale(3, app.dpi);
            DrawTextW(
                hdc,
                field_text.as_ptr(),
                field_len,
                &mut tr,
                DT_VCENTER | DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS,
            );
        }
        if !combo_font.is_null() {
            SelectObject(hdc, old_font as HGDIOBJ);
        }
    }
}

#[cfg(windows)]
fn draw_item(app: &App, dis: &DRAWITEMSTRUCT) {
    unsafe {
        if dis.CtlType == ODT_COMBOBOX as u32 {
            draw_combo_item(app, dis);
            return;
        }
        let hdc = dis.hDC;
        let rc = &dis.rcItem;
        let pressed = (dis.itemState & ODS_SELECTED) != 0;
        let disabled = (dis.itemState & ODS_DISABLED) != 0;
        let focused = (dis.itemState & ODS_FOCUS) != 0;
        let ctl_id = dis.CtlID as i32;
        let hovered = app.hover_btn == ctl_id && ctl_id != 0;
        let bg = if pressed {
            hexview::rgb(200, 220, 250)
        } else if hovered && !disabled {
            hexview::rgb(229, 241, 251)
        } else {
            GetSysColor(COLOR_BTNFACE)
        };
        let brush = CreateSolidBrush(bg);
        let mut r2 = *rc;
        FillRect(hdc, &mut r2, brush);
        DeleteObject(brush as HGDIOBJ);
        // Flat toolbar chrome: border only when pressed/hovered.
        if pressed || hovered {
            let edge = if pressed { hexview::rgb(120, 120, 120) } else { hexview::rgb(153, 190, 232) };
            let pen = CreatePen(PS_SOLID, 1, edge);
            let old = SelectObject(hdc, pen as HGDIOBJ);
            let nb = GetStockObject(NULL_BRUSH);
            let oldb = SelectObject(hdc, nb);
            Rectangle(hdc, rc.left, rc.top, rc.right, rc.bottom);
            SelectObject(hdc, oldb);
            SelectObject(hdc, old);
            DeleteObject(pen as HGDIOBJ);
        }
        let mut grc = *rc;
        if pressed {
            grc.left += 1;
            grc.top += 1;
        }
        let id = dis.CtlID as i32;
        // adapt button pressed state reflects adapt_width when enabled
        let pressed_glyph = if id == IDC_ADAPT { pressed || app.adapt_width } else { pressed };
        let disabled_glyph = disabled
            || (id == IDC_TB_UNDO && !app.active_tab().map(|t| t.doc.can_undo()).unwrap_or(false))
            || (id == IDC_TB_REDO && !app.active_tab().map(|t| t.doc.can_redo()).unwrap_or(false));
        draw_toolbar_glyph(hdc, id, &grc, disabled_glyph, pressed_glyph);
        if focused {
            let mut fr = *rc;
            fr.left += 2;
            fr.top += 2;
            fr.right -= 2;
            fr.bottom -= 2;
            DrawFocusRect(hdc, &mut fr);
        }
    }
}

#[cfg(windows)]
impl App {
    pub fn handle_control_command(&mut self, main: HWND, id: i32, code: u32, ctrl: HWND) {
        // The Ctrl+C accelerator with the results list focused
        // arrives here (lParam = focused control), not through
        // handle_command_id: route it to the checksum row.
        if id == IDM_COPY && ctrl == self.res_list && self.results_tab == 0 && self.checksum_row.is_some() {
            self.copy_checksum_row();
            return;
        }
        // BN_CLICKED = 0, CBN_SELCHANGE = 1, CBN_EDITCHANGE = 5, EN_CHANGE = 0x300
        match id {
            IDC_TB_NEW => self.handle_command_id(main, IDM_NEW),
            IDC_TB_OPEN => self.handle_command_id(main, IDM_OPEN),
            IDC_TB_SAVE => self.handle_command_id(main, IDM_SAVE),
            IDC_TB_SAVEAS => self.handle_command_id(main, IDM_SAVE_AS),
            IDC_TB_UNDO => self.handle_command_id(main, IDM_UNDO),
            IDC_TB_REDO => {
                self.redo();
                self.after_edit();
            }
            IDC_TB_FIND => self.handle_command_id(main, IDM_FIND),
            IDC_TB_GOTO => self.handle_command_id(main, IDM_GOTO),
            IDC_TB_INSP => {
                self.show_inspector = !self.show_inspector;
                self.layout_all(main);
                self.invalidate_all();
            }
            IDC_ADAPT => {
                self.adapt_width = !self.adapt_width;
                self.layout_all(main);
                self.sync_toolbar_combos();
                self.invalidate_hex();
                self.focus_hex(main);
            }
            IDC_BPR_COMBO => {
                // CBN_SELCHANGE(1) / CBN_EDITCHANGE(5) / CBN_SELENDOK(9);
                // editable combos report list selection via SELENDOK.
                if code == 1 || code == 5 || code == 9 {
                    // List selection: read item text (edit text may lag
                    // at SELENDOK time); typed entries use edit text.
                    let sel = dialogs::combo_sel(ctrl);
                    let t = if sel >= 0 { dialogs::combo_item_text(ctrl, sel) } else { dialogs::text_of(ctrl) };
                    if let Ok(n) = t.trim().parse::<usize>() {
                        if (1..=4096).contains(&n) {
                            self.bytes_per_row = n;
                            if let Some(tab) = self.active_tab_mut() {
                                tab.ensure_visible(n);
                            }
                            self.update_hex_scrollbar();
                            self.invalidate_hex();
                        }
                    }
                }
            }
            IDC_CHARSET_COMBO => {
                if code == 1 || code == 9 {
                    let sel = dialogs::combo_sel(ctrl);
                    if let Some(cs) = hhd_core::encoding::TextCharset::ALL.get(sel.max(0) as usize) {
                        self.charset = *cs;
                        self.invalidate_hex();
                        self.update_status();
                    }
                }
            }
            IDC_BASE_COMBO => {
                if code == 1 || code == 9 {
                    self.offset_base = match dialogs::combo_sel(ctrl) {
                        1 => hhd_core::document::OffsetBase::Decimal,
                        2 => hhd_core::document::OffsetBase::Octal,
                        _ => hhd_core::document::OffsetBase::Hex,
                    };
                    self.invalidate_all();
                    self.update_status();
                }
            }
            IDC_INSP_FIRST => {
                let bpr = self.effective_bpr_pub();
                if let Some(tab) = self.active_tab_mut() {
                    tab.move_to(0, bpr, false);
                }
                self.after_edit();
            }
            IDC_INSP_PREV | IDC_INSP_NEXT | IDC_INSP_LAST => {
                let rows = self.inspector_rows();
                let step = rows.get(self.inspector_selected).map(|r| r.byte_len.max(1) as u64).unwrap_or(1);
                let bpr = self.effective_bpr_pub();
                if let Some(tab) = self.active_tab_mut() {
                    let len = tab.doc.len();
                    let target = match id {
                        IDC_INSP_PREV => tab.caret.saturating_sub(step),
                        IDC_INSP_NEXT => (tab.caret + step).min(len),
                        _ => len,
                    };
                    tab.move_to(target, bpr, false);
                }
                self.after_edit();
            }
            IDC_ENDIAN_L => {
                self.endian = hhd_core::inspector::Endian::Little;
                self.invalidate_inspector();
                self.invalidate_hex();
            }
            IDC_ENDIAN_B => {
                self.endian = hhd_core::inspector::Endian::Big;
                self.invalidate_inspector();
                self.invalidate_hex();
            }
            IDC_HEXBASIS => {
                self.hex_basis = dialogs::is_checked(ctrl);
                self.invalidate_inspector();
            }
            IDC_RES_REFRESH => {
                self.results_tab = 0;
                self.spawn_checksum_compute(main);
                self.refresh_results_list();
                self.layout_all(main);
            }
            IDC_RES_DOC => {
                // Document combo (CBN_SELCHANGE): recompute the row
                // for the newly selected document.
                if code == 1 {
                    let sel = dialogs::combo_sel(ctrl);
                    if sel >= 0 && (sel as usize) != self.checksum_doc_sel {
                        self.checksum_doc_sel = sel as usize;
                        self.spawn_checksum_compute(main);
                        self.refresh_results_list();
                        self.layout_all(main);
                    }
                }
            }
            IDC_RES_CLOSE => {
                self.show_results = false;
                self.layout_all(main);
            }
            IDC_RES_TPL_OPEN => self.load_template_dialog(main),
            IDC_RES_TPL_CLOSE => self.close_template(main),
            IDC_RES_TPL_RELOAD => self.reload_template(main),
            _ => {}
        }
    }

    pub fn handle_notify(&mut self, main: HWND, hdr: &NMHDR) {
        unsafe {
            if hdr.idFrom == IDC_TABS as usize && hdr.code == TCN_SELCHANGE {
                let sel = SendMessageW(self.tabs_hwnd, TCM_GETCURSEL, 0, 0) as usize;
                if sel < self.tabs.len() && sel != self.active {
                    if let Some(tab) = self.active_tab_mut() {
                        tab.close_nibble_group();
                    }
                    self.active = sel;
                    self.inspector_selected = 0;
                    self.inspector_scroll = 0;
                    self.reset_blink();
                    self.focus_hex(main);
                    self.update_status();
                    self.update_hex_scrollbar();
                    self.invalidate_all();
                    // The Template pane follows the active document.
                    if self.show_results && self.results_tab == 3 {
                        self.refresh_results_list();
                    }
                }
                return;
            }
            if hdr.idFrom == IDC_RES_TEMPLATE_TREE as usize && hdr.code == TVN_KEYDOWN {
                // Enter on the caret row: TreeView selection does not
                // change, so no TVN_SELCHANGED follows -- select the
                // row's range explicitly (same as a click).
                #[repr(C)]
                struct TvKeyDown {
                    hdr: NMHDR,
                    w_vkey: u16,
                    flags: u32,
                }
                let kd = &*(hdr as *const NMHDR as *const TvKeyDown);
                if kd.w_vkey == VK_RETURN as u16 {
                    self.template_row_selected();
                }
                return;
            }
            if hdr.idFrom == IDC_RES_TEMPLATE_TREE as usize && hdr.code == NM_RCLICK {
                self.template_tree_context_menu(main);
                return;
            }
            if hdr.idFrom == IDC_RES_TEMPLATE_TREE as usize && hdr.code == TVN_SELCHANGEDW {
                self.template_row_selected();
                return;
            }
            if hdr.idFrom == IDC_RES_TABS as usize && hdr.code == TCN_SELCHANGE {
                let sel = SendMessageW(self.res_tab_hwnd, TCM_GETCURSEL, 0, 0) as usize;
                self.results_tab = sel;
                // update tab labels (search hit count)
                let lbl = format!("Search ({} hits)", self.search_results.len());
                let buf = wide(&lbl);
                let mut tc = TCITEMW { mask: TCIF_TEXT, dwState: 0, dwStateMask: 0, pszText: buf.as_ptr() as *mut u16, cchTextMax: 0, iImage: -1, lParam: 0 };
                SendMessageW(self.res_tab_hwnd, TCM_SETITEMW, 1, &mut tc as *mut _ as isize); // TCM_SETITEMW
                self.layout_all(main);
                self.refresh_results_list();
                return;
            }
            if hdr.idFrom == IDC_RES_LIST as usize && hdr.code == NM_DBLCLK {
                let nm = &*(hdr as *const NMHDR as *const NMITEMACTIVATE);
                let idx = nm.iItem as usize;
                if self.results_tab == 1 {
                    if let Some(&(hit, plen)) = self.search_results.get(idx) {
                        self.search_row = Some(idx);
                        let bpr = self.effective_bpr_pub();
                        if let Some(tab) = self.active_tab_mut() {
                            tab.select_range_caret_first(hit, hit + plen as u64);
                            tab.ensure_visible(bpr);
                        }
                        self.focus_hex(main);
                        self.invalidate_hex();
                        self.update_status();
                    }
                }
                return;
            }
            if hdr.idFrom == IDC_RES_LIST as usize && hdr.code == NM_CLICK {
                let nm = &*(hdr as *const NMHDR as *const NMITEMACTIVATE);
                if nm.iItem >= 0 && self.results_tab == 1 {
                    self.search_row = Some(nm.iItem as usize);
                }
            }
            if hdr.idFrom == IDC_RES_LIST as usize && hdr.code == NM_RCLICK && self.results_tab == 0 && self.checksum_row.is_some() {
                self.checksum_row_context_menu(main);
            }
        }
    }

    /// HxD checksum-row context menu: Copy / Copy with details / Delete.
    pub fn checksum_row_context_menu(&mut self, main: HWND) {
        const MI_COPY: i32 = 90901;
        const MI_DETAILS: i32 = 90902;
        const MI_DELETE: i32 = 90903;
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            AppendMenuW(menu, MF_STRING, MI_COPY as usize, wide("Copy\tCtrl+C").as_ptr());
            AppendMenuW(menu, MF_STRING, MI_DETAILS as usize, wide("Copy with details").as_ptr());
            AppendMenuW(menu, MF_STRING, MI_DELETE as usize, wide("Delete\tDel").as_ptr());
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            let cmd = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, main, std::ptr::null());
            DestroyMenu(menu);
            match cmd {
                MI_COPY | MI_DETAILS => self.copy_checksum_row(),
                MI_DELETE => self.delete_checksum_row(),
                _ => {}
            }
        }
    }

    pub fn try_quit(&mut self, main: HWND) -> bool {
        let idxs: Vec<usize> = (0..self.tabs.len()).collect();
        for idx in idxs {
            if self.tabs.get(idx).map(|t| t.doc.is_modified()).unwrap_or(false) {
                if !self.confirm_close_tab(main, idx) {
                    return false;
                }
            }
        }
        true
    }

    pub fn update_popup_menu(&mut self, menu: HMENU, pos: i32) {
        unsafe {
            let check = |menu: HMENU, id: i32, on: bool| {
                let flags = MF_BYCOMMAND | if on { MF_CHECKED } else { MF_UNCHECKED };
                CheckMenuItem(menu, id as u32, flags);
            };
            let enable = |menu: HMENU, id: i32, on: bool| {
                EnableMenuItem(menu, id as u32, if on { MF_ENABLED } else { MF_GRAYED });
            };
            match pos {
                0 => {
                    // File: rebuild Recent submenu (index 16)
                    let rec = GetSubMenu(menu, 16); if !rec.is_null() {
                        // clear
                        while GetMenuItemCount(rec) > 0 {
                            DeleteMenu(rec, 0, MF_BYPOSITION);
                        }
                        if self.recent_files.is_empty() {
                            AppendMenuW(rec, MF_STRING | MF_GRAYED, 0, wide("(none)").as_ptr());
                        } else {
                            let recents = self.recent_files.clone();
                            for (i, p) in recents.iter().enumerate() {
                                AppendMenuW(rec, MF_STRING, (IDM_RECENT0 + i as i32) as usize, wide(&p.display().to_string()).as_ptr());
                            }
                        }
                    }
                }
                1 => {
                    // Edit enablement
                    let (can_undo, has_sel, clipboard) = match self.active_tab() {
                        Some(t) => (t.doc.can_undo(), t.selection_range().is_some(), clipboard_has_text(self.main_hwnd)),
                        None => (false, false, false),
                    };
                    enable(menu, IDM_UNDO, can_undo);
                    enable(menu, IDM_CUT, has_sel);
                    enable(menu, IDM_COPY, has_sel);
                    enable(menu, IDM_PASTE_INS, clipboard);
                    enable(menu, IDM_PASTE_WRITE, clipboard);
                    enable(menu, IDM_DELETE, has_sel || self.active_tab().map(|t| t.nibble_pos == 0).unwrap_or(false));
                    enable(menu, IDM_FILL, has_sel);
                    enable(menu, IDM_SAVE_SEL, has_sel);
                }
                3 => {
                    // View checks
                    check(menu, IDM_ADAPT, self.adapt_width);
                    check(menu, IDM_INSP_TOGGLE, self.show_inspector);
                    check(menu, IDM_CHECKSUM_PANE, self.show_results && self.results_tab == 0);
                    check(menu, IDM_SEARCH_PANE, self.show_results && self.results_tab == 1);
                    check(menu, IDM_STATS_PANE, self.show_results && self.results_tab == 2);
                    check(menu, IDM_TEMPLATE_PANE, self.show_results && self.results_tab == 3);
                    // submenus by index: Adapt0 Bpr1 sep2 Enc3 Base4 Vis5 Group6 sep7 Insp8 Check9 Search10 sep11 Next12 Prev13 sep14 Refresh15
                    let enc = GetSubMenu(menu, 3); if !enc.is_null() {
                        for (i, cs) in hhd_core::encoding::TextCharset::ALL.iter().enumerate() {
                            check(enc, IDM_ENC0 + i as i32, *cs == self.charset);
                        }
                    }
                    let ob = GetSubMenu(menu, 4); if !ob.is_null() {
                        check(ob, IDM_BASE0, self.offset_base == hhd_core::document::OffsetBase::Hex);
                        check(ob, IDM_BASE0 + 1, self.offset_base == hhd_core::document::OffsetBase::Decimal);
                        check(ob, IDM_BASE0 + 2, self.offset_base == hhd_core::document::OffsetBase::Octal);
                    }
                    let vc = GetSubMenu(menu, 5); if !vc.is_null() {
                        check(vc, IDM_VIS0, self.visible_columns == VisibleColumns::Both);
                        check(vc, IDM_VIS0 + 1, self.visible_columns == VisibleColumns::HexOnly);
                        check(vc, IDM_VIS0 + 2, self.visible_columns == VisibleColumns::TextOnly);
                    }
                    let bg = GetSubMenu(menu, 6); if !bg.is_null() {
                        for (i, v) in [1usize, 2, 4, 8, 16].iter().enumerate() {
                            check(bg, IDM_GROUP0 + i as i32, *v == self.byte_group);
                        }
                    }
                }
                4 => {
                    // Analysis: End compare enable, template close
                    // only when the active tab has one loaded.
                    enable(menu, IDM_END_COMPARE, self.compare.is_some());
                    enable(menu, IDM_TEMPLATE_CLOSE, self.active_tab().map(|t| t.template.is_some()).unwrap_or(false));
                }
                6 if GetSubMenu(self.menu_bar, 6) == menu => {
                    // Window (bar index 6 of File/Edit/Search/View/
                    // Analysis/Tools/Window/Help; the handle check keeps
                    // same-index submenu popups from matching): rebuild
                    // doc list (dynamic items are the last entries after
                    // the second separator)
                    // Delete existing doc items by id range first.
                    for i in 0..32 {
                        DeleteMenu(menu, (IDM_DOC0 + i) as u32, MF_BYCOMMAND);
                    }
                    let tabs: Vec<(String, bool)> = self.tabs.iter().enumerate().map(|(i, t)| (t.menu_title(), i == self.active)).collect();
                    for (i, (title, active)) in tabs.iter().enumerate() {
                        let text = format!("{}. {}", i + 1, title);
                        AppendMenuW(menu, MF_STRING, (IDM_DOC0 + i as i32) as usize, wide(&text).as_ptr());
                        if *active {
                            CheckMenuItem(menu, (IDM_DOC0 + i as i32) as u32, MF_BYCOMMAND | MF_CHECKED);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

// -- command dispatch ------------------------------------------------------------

#[cfg(windows)]
pub const IDM_COMPARE_NEXT: i32 = 20998;
#[cfg(windows)]
pub const IDM_COMPARE_PREV: i32 = 20997;

#[cfg(windows)]
impl App {
    pub fn handle_command_id(&mut self, main: HWND, id: i32) {
        match id {
            IDM_NEW => {
                self.new_tab(hhd_core::document::HexDocument::new_empty(), None);
                self.refresh_tabs();
                self.focus_hex(main);
                self.after_action();
            }
            IDM_OPEN => self.open_file_dialog(main),
            IDM_CLOSE_TAB => {
                let idx = self.active;
                self.request_close_tab(main, idx);
                self.after_action();
            }
            IDM_SAVE => {
                self.save_active(main);
                self.after_action();
            }
            IDM_SAVE_AS => {
                self.save_as_active(main);
                self.after_action();
            }
            IDM_SAVE_ALL => {
                let prev = self.active;
                for i in 0..self.tabs.len() {
                    if self.tabs[i].doc.is_modified() {
                        self.active = i;
                        if !self.save_active(main) {
                            break;
                        }
                    }
                }
                self.active = prev;
                self.after_action();
            }
            IDM_CLOSE_ALL => {
                self.close_all(main);
                self.after_action();
                self.focus_hex(main);
            }
            IDM_SAVE_SEL => self.save_selection(main),
            IDM_IMP_INTEL => {
                self.import_file(main, "intel");
                self.after_action();
            }
            IDM_IMP_SREC => {
                self.import_file(main, "srecord");
                self.after_action();
            }
            IDM_IMP_ETL => {
                self.import_file(main, "etl");
                self.after_action();
            }
            IDM_EXP_INTEL => self.export_file(main, "intel"),
            IDM_EXP_SREC => self.export_file(main, "srecord"),
            IDM_EXP_C => self.export_file(main, "c"),
            IDM_EXIT => {
                if self.try_quit(main) {
                    unsafe { DestroyWindow(main) };
                }
            }
            IDM_UNDO => {
                self.undo();
                self.after_edit();
            }
            IDM_REDO => {
                self.redo();
                self.after_edit();
            }
            IDM_CUT => {
                self.cut_selection(main);
                self.after_edit();
            }
            IDM_COPY => {
                // Ctrl+C arrives here via accelerator (before the
                // list subclass): route to the checksum row when
                // the results list has focus on its Checksum tab.
                if self.results_tab == 0 && !self.res_list.is_null() && unsafe { GetFocus() } == self.res_list && self.checksum_row.is_some() {
                    self.copy_checksum_row();
                } else {
                    self.copy_selection(main, false);
                    self.update_status();
                }
            }
            IDM_COPYAS0..=20119 => {
                let fmts = [
                    hhd_core::copyas::CopyAsFormat::Pascal,
                    hhd_core::copyas::CopyAsFormat::C,
                    hhd_core::copyas::CopyAsFormat::CSharp,
                    hhd_core::copyas::CopyAsFormat::Java,
                    hhd_core::copyas::CopyAsFormat::VbNet,
                    hhd_core::copyas::CopyAsFormat::PureBasic,
                    hhd_core::copyas::CopyAsFormat::EditorView,
                    hhd_core::copyas::CopyAsFormat::Html,
                    hhd_core::copyas::CopyAsFormat::Rtf,
                    hhd_core::copyas::CopyAsFormat::Tex,
                ];
                if let Some(f) = fmts.get((id - IDM_COPYAS0) as usize) {
                    let f = *f;
                    self.copy_selection_as(main, f);
                    self.update_status();
                }
            }
            IDM_PASTE_INS => {
                self.paste(main, true);
                self.after_edit();
            }
            IDM_PASTE_WRITE => {
                self.paste(main, false);
                self.after_edit();
            }
            IDM_DELETE => {
                if self.results_tab == 0 && !self.res_list.is_null() && unsafe { GetFocus() } == self.res_list && self.checksum_row.is_some() {
                    self.delete_checksum_row();
                } else if !self.delete_selection(main) {
                    self.delete_byte_fallback(main, true);
                }
                self.after_edit();
            }
            IDM_INSERT_BYTES => {
                self.do_insert_bytes(main);
                self.after_edit();
            }
            IDM_FILL => {
                self.do_fill(main);
                self.after_edit();
            }
            IDM_SELECT_BLOCK => {
                self.do_select_block(main);
                self.update_status();
                self.invalidate_hex();
            }
            IDM_SELECT_ALL => {
                let len = self.active_tab().map(|t| t.doc.len()).unwrap_or(0);
                if let Some(tab) = self.active_tab_mut() {
                    tab.select_range_caret_first(0, len);
                }
                self.preview_selection(main);
            }
            IDM_COPY_OFFSET => {
                self.copy_caret_offset(main);
                self.update_status();
            }
            IDM_FIND => self.open_find_dialog(main, false),
            IDM_REPLACE => self.open_find_dialog(main, true),
            IDM_FIND_NEXT => {
                self.do_find(true, false);
                self.update_status();
                self.invalidate_hex();
            }
            IDM_FIND_PREV => {
                self.do_find(false, false);
                self.update_status();
                self.invalidate_hex();
            }
            IDM_GOTO => {
                self.do_goto(main);
                self.update_status();
                self.invalidate_hex();
            }
            IDM_ADAPT => {
                self.adapt_width = !self.adapt_width;
                self.layout_all(main);
                self.sync_toolbar_combos();
                self.invalidate_hex();
            }
            IDM_BPR_DIALOG => self.bytes_per_row_dialog(main),
            IDM_ENC0..=20323 => {
                if let Some(cs) = hhd_core::encoding::TextCharset::ALL.get((id - IDM_ENC0) as usize) {
                    self.charset = *cs;
                    self.sync_toolbar_combos();
                    self.invalidate_hex();
                    self.update_status();
                }
            }
            IDM_BASE0..=20332 => {
                self.offset_base = match id - IDM_BASE0 {
                    1 => hhd_core::document::OffsetBase::Decimal,
                    2 => hhd_core::document::OffsetBase::Octal,
                    _ => hhd_core::document::OffsetBase::Hex,
                };
                self.sync_toolbar_combos();
                self.invalidate_all();
                self.update_status();
            }
            IDM_VIS0..=20342 => {
                self.visible_columns = match id - IDM_VIS0 {
                    1 => VisibleColumns::HexOnly,
                    2 => VisibleColumns::TextOnly,
                    _ => VisibleColumns::Both,
                };
                if (self.visible_columns == VisibleColumns::HexOnly && self.active_tab().map(|t| t.column == Column::Text).unwrap_or(false))
                    || (self.visible_columns == VisibleColumns::TextOnly && self.active_tab().map(|t| t.column == Column::Hex).unwrap_or(false))
                {
                    if let Some(tab) = self.active_tab_mut() {
                        tab.column = Column::Hex;
                    }
                }
                self.invalidate_hex();
            }
            IDM_GROUP0..=20354 => {
                let groups = [1usize, 2, 4, 8, 16];
                if let Some(g) = groups.get((id - IDM_GROUP0) as usize) {
                    self.byte_group = *g;
                    self.invalidate_hex();
                }
            }
            IDM_INSP_TOGGLE => {
                self.show_inspector = !self.show_inspector;
                self.layout_all(main);
                self.invalidate_all();
            }
            IDM_CHECKSUM_SHOW => {
                // Analysis > Checksums... opens the Generate dialog.
                self.generate_checksums(main);
            }
            IDM_CHECKSUM_PANE | IDM_SEARCH_PANE | IDM_STATS_PANE | IDM_TEMPLATE_PANE => {
                // View-menu entries toggle (clicking the already-visible
                // pane hides it).
                let tab = match id {
                    IDM_SEARCH_PANE => 1,
                    IDM_STATS_PANE => 2,
                    IDM_TEMPLATE_PANE => 3,
                    _ => 0,
                };
                if self.show_results && self.results_tab == tab {
                    self.show_results = false;
                    self.layout_all(main);
                    self.invalidate_all();
                } else {
                    self.show_results = true;
                    self.results_tab = tab;
                    unsafe {
                        SendMessageW(self.res_tab_hwnd, TCM_SETCURSEL, self.results_tab, 0);
                    }
                    self.layout_all(main);
                    self.refresh_results_list();
                    if tab == 2 && self.stats_freq.is_none() && !self.stats_calculating {
                        self.spawn_stats(main);
                        self.status_message = "Calculating statistics...".into();
                        self.update_status();
                    }
                    if self.results_tab == 1 {
                        let lbl = format!("Search ({} hits)", self.search_results.len());
                        let buf = wide(&lbl);
                        unsafe {
                            let mut tc = TCITEMW { mask: TCIF_TEXT, dwState: 0, dwStateMask: 0, pszText: buf.as_ptr() as *mut u16, cchTextMax: 0, iImage: -1, lParam: 0 };
                            SendMessageW(self.res_tab_hwnd, TCM_SETITEMW, 1, &mut tc as *mut _ as isize);
                        }
                    }
                }
            }
            IDM_NEXT_TOOL => self.cycle_tool_window(main, true),
            IDM_PREV_TOOL => self.cycle_tool_window(main, false),
            IDM_REFRESH => {
                self.refresh_active(main);
                self.after_edit();
            }
            IDM_END_COMPARE => {
                self.compare = None;
                self.status_message = String::new();
                self.layout_all(main);
                self.update_status();
                self.invalidate_hex();
            }
            IDM_TEMPLATE_LOAD => self.load_template_dialog(main),
            IDM_TEMPLATE_CLOSE => self.close_template(main),
            IDM_STATS => {
                self.spawn_stats(main);
                self.status_message = "Calculating statistics...".into();
                self.update_status();
            }
            IDM_COMPARE => self.do_compare_open(main),
            IDM_COMPARE_NEXT => self.compare_cycle(true),
            IDM_COMPARE_PREV => self.compare_cycle(false),
            IDM_STUB_MEM => self.open_ram_dialog(main),
            IDM_MEM_SECTIONS => self.open_memory_sections(main),
            IDM_STUB_DISK | IDM_STUB_DISKIMG => {
                dialogs::info_box(main, "HHD Hex Editor", "The disk editor is not part of this frontend (out of scope). File and RAM editing are fully supported.");
            }
            IDM_STUB_ACTIVATE => {
                dialogs::info_box(main, "HHD Hex Editor", "Activating document windows is not supported by this frontend yet (tabs are used instead).");
            }
            IDM_STUB_TILEV | IDM_STUB_TILEH | IDM_STUB_CASCADE => {
                dialogs::info_box(main, "HHD Hex Editor", "Tiling document windows is not supported by this frontend yet (tabs are used instead).");
            }
            IDM_CONCAT => self.do_concat(main),
            IDM_SPLIT => self.do_split(main),
            IDM_SHREDDER => self.do_shredder(main),
            IDM_OPTIONS => self.open_options(main),
            IDM_ABOUT => dialogs::about_dialog(main),
            IDM_RECENT0..=20809 => {
                let i = (id - IDM_RECENT0) as usize;
                if let Some(p) = self.recent_files.get(i).cloned() {
                    self.open_path_idx(p);
                    self.refresh_tabs();
                    self.focus_hex(main);
                    self.after_action();
                }
            }
            IDM_DOC0..=20931 => {
                let idx = (id - IDM_DOC0) as usize;
                if idx < self.tabs.len() {
                    if let Some(tab) = self.active_tab_mut() {
                        tab.close_nibble_group();
                    }
                    self.active = idx;
                    self.inspector_selected = 0;
                    self.inspector_scroll = 0;
                    self.refresh_tabs();
                    self.focus_hex(main);
                    self.after_action();
                }
            }
            _ => {}
        }
    }

    fn preview_selection(&mut self, _main: HWND) {
        self.reset_blink();
        self.update_status();
        self.invalidate_hex();
    }

    fn cycle_tool_window(&mut self, main: HWND, forward: bool) {
        unsafe {
            let cur = GetFocus();
            let mut order: Vec<HWND> = vec![self.hex_hwnd];
            if self.show_inspector {
                order.push(self.insp_hwnd);
            }
            if self.show_results {
                order.push(if self.results_tab == 3 { self.res_tree } else { self.res_list });
            }
            let idx = order.iter().position(|&h| h == cur).unwrap_or(0);
            let next = if forward {
                order[(idx + 1) % order.len()]
            } else if idx == 0 {
                order[order.len() - 1]
            } else {
                order[idx - 1]
            };
            SetFocus(next);
            let _ = main;
        }
    }

    pub fn open_find_dialog(&mut self, main: HWND, replace: bool) {
        let p = self.find_params.clone();
        if let Some((action, params)) = dialogs::find_dialog(main, &p, replace) {
            self.find_params = params;
            self.save_settings_now();
            match action {
                IDOK => {
                    if replace {
                        self.do_replace(main);
                    } else {
                        self.do_find_direction(main);
                    }
                }
                dialogs::ID_SEARCH_ALL => self.do_search_all(main),
                dialogs::ID_REPLACE_ALL => self.do_replace_all(main),
                _ => {}
            }
        }
        self.reset_blink();
        self.update_status();
        self.invalidate_all();
        self.focus_hex(main);
    }

    pub fn open_options(&mut self, main: HWND) {
        let draft = self.current_settings();
        let (old_open, old_ro) = (self.explorer_open, self.explorer_readonly);
        if let Some(new) = dialogs::options_dialog(main, &draft) {
            let (eo, er) = (new.explorer_open, new.explorer_readonly);
            self.apply_settings(&new);
            if eo != old_open || er != old_ro {
                apply_explorer_integration(eo, er);
            }
            self.save_settings_now();
            self.layout_all(main);
            self.sync_toolbar_combos();
            self.invalidate_all();
        }
        self.focus_hex(main);
    }

    pub fn bytes_per_row_dialog(&mut self, main: HWND) {
        #[allow(non_snake_case)]
        struct BprState {
            val: String,
        }
        impl DialogHandler for BprState {
            fn command(&mut self, b: &dialogs::Builder, id: i32, _c: u32) -> Option<i32> {
                if id == IDOK {
                    self.val = dialogs::text_of(b.get(10));
                    Some(IDOK)
                } else {
                    None
                }
            }
        }
        let init = self.bytes_per_row.to_string();
        let (st, res) = dialogs::run(main, "Bytes per row", 260, 132, BprState { val: init.clone() }, move |b: &dialogs::Builder, _s: &mut BprState| {
            b.label("Bytes per row:", 12, 10, 200, 18);
            let e = b.edit(10, &init, 12, 32, 236, 22);
            unsafe {
                SendMessageW(e, 0x00B1, 0, -1);
                SetFocus(e);
            }
            b.def_button(IDOK, "OK", 92, 96, 76, 26);
            b.button(IDCANCEL, "Cancel", 176, 96, 76, 26);
        });
        if res == IDOK {
            if let Ok(n) = st.val.trim().parse::<usize>() {
                if (1..=4096).contains(&n) {
                    self.bytes_per_row = n;
                    self.save_settings_now();
                    self.layout_all(main);
                    self.sync_toolbar_combos();
                    self.invalidate_hex();
                    self.focus_hex(main);
                }
            }
        }
    }

    // -- hex keyboard --------------------------------------------------------------

    pub fn hex_keydown(&mut self, main: HWND, vk: u16, ctrl: bool, shift: bool) -> bool {
        let bpr = self.effective_bpr_pub();
        let alt = get_key_state(VK_MENU);
        let mut edited = false;
        // Ctrl+Alt tool toggles first
        if ctrl && alt {
            match vk {
                0x44 => {
                    self.handle_command_id(main, IDM_INSP_TOGGLE); // D
                    return true;
                }
                0x43 => {
                    self.handle_command_id(main, IDM_CHECKSUM_PANE); // C
                    return true;
                }
                0x53 => {
                    self.handle_command_id(main, IDM_SEARCH_PANE); // S
                    return true;
                }
                0x4F => {
                    self.handle_command_id(main, IDM_OPTIONS); // O
                    return true;
                }
                _ => return false,
            }
        }
        let tab_exists = self.active_tab().is_some();
        if !tab_exists {
            return false;
        }
        match vk {
            VK_LEFT => {
                if let Some(t) = self.active_tab_mut() {
                    if ctrl {
                        t.ctrl_left(bpr, shift);
                    } else {
                        t.plain_left(bpr, shift);
                    }
                }
                true
            }
            VK_RIGHT => {
                if let Some(t) = self.active_tab_mut() {
                    if ctrl {
                        t.ctrl_right(bpr, shift);
                    } else {
                        t.plain_right(bpr, shift);
                    }
                }
                true
            }
            VK_UP => {
                if let Some(t) = self.active_tab_mut() {
                    t.move_vertical(false, bpr, shift);
                }
                true
            }
            VK_DOWN => {
                if let Some(t) = self.active_tab_mut() {
                    t.move_vertical(true, bpr, shift);
                }
                true
            }
            VK_HOME => {
                if let Some(t) = self.active_tab_mut() {
                    if ctrl {
                        t.move_to(0, bpr, shift);
                    } else {
                        t.move_home(bpr, shift);
                    }
                }
                true
            }
            VK_END => {
                if let Some(t) = self.active_tab_mut() {
                    if ctrl {
                        let len = t.doc.len();
                        t.move_to(len, bpr, shift);
                    } else {
                        t.move_end(bpr, shift);
                    }
                }
                true
            }
            VK_PRIOR => {
                if let Some(t) = self.active_tab_mut() {
                    t.move_page(false, bpr, shift);
                }
                true
            }
            VK_NEXT => {
                if let Some(t) = self.active_tab_mut() {
                    t.move_page(true, bpr, shift);
                }
                true
            }
            VK_RETURN => {
                // RAM sections: Enter on a section header (or inside
                // a mapped section) folds/unfolds that section.
                let mut toggled = false;
                if let Some(t) = self.active_tab_mut() {
                    toggled = t.doc.is_ram() && t.toggle_section_at(t.caret, bpr);
                }
                toggled
            }
            VK_TAB => {
                let (sh, st) = (self.show_hex(), self.show_text());
                if let Some(t) = self.active_tab_mut() {
                    let target = match t.column {
                        Column::Hex => Column::Text,
                        Column::Text => Column::Hex,
                    };
                    let can = match target {
                        Column::Text => st,
                        Column::Hex => sh,
                    };
                    if can {
                        t.column = target;
                    }
                }
                true
            }
            VK_ESCAPE => {
                if let Some(t) = self.active_tab_mut() {
                    t.anchor = None;
                }
                true
            }
            VK_DELETE => {
                if !self.delete_selection(main) {
                    self.delete_byte_fallback(main, true);
                }
                edited = true;
                true
            }
            VK_BACK => {
                if !self.delete_selection(main) {
                    self.delete_byte_fallback(main, false);
                }
                edited = true;
                true
            }
            VK_INSERT => {
                if alt {
                    self.copy_caret_offset(main);
                } else if ctrl {
                    self.copy_selection(main, false);
                    self.update_status();
                } else if shift {
                    self.paste(main, true);
                    edited = true;
                } else if let Some(t) = self.active_tab_mut() {
                    t.close_nibble_group();
                    t.insert_mode = !t.insert_mode;
                    self.update_status();
                }
                true
            }
            VK_F3 => {
                self.do_find(!shift, false);
                true
            }
            VK_F5 => {
                self.refresh_active(main);
                edited = true;
                true
            }
            VK_F6 => {
                self.compare_cycle(!shift);
                true
            }
            0x30..=0x39 if ctrl => {
                // bookmarks Ctrl+Shift+0-9 set, Ctrl+0-9 go (HxD convention)
                let d = (vk - 0x30) as usize;
                if shift {
                    if let Some(t) = self.active_tab_mut() {
                        t.bookmarks[d] = Some(t.caret);
                    }
                } else if let Some(off) = self.active_tab().and_then(|t| t.bookmarks[d]) {
                    if let Some(t) = self.active_tab_mut() {
                        t.move_to(off, bpr, false);
                    }
                }
                self.update_status();
                true
            }
            _ if ctrl => {
                // letter shortcuts (also in the accelerator table;
                // handling here covers focus inside child windows)
                match vk {
                    0x4E => self.handle_command_id(main, IDM_NEW),       // N
                    0x4F => self.handle_command_id(main, IDM_OPEN),      // O
                    0x53 => {
                        if shift {
                            self.handle_command_id(main, IDM_SAVE_AS)
                        } else {
                            self.handle_command_id(main, IDM_SAVE)
                        }
                    } // S
                    0x57 => self.handle_command_id(main, IDM_CLOSE_TAB), // W
                    0x5A => {
                        self.undo();
                        edited = true;
                    } // Z
                    0x59 => {
                        self.redo();
                        edited = true;
                    } // Y
                    0x58 => {
                        self.cut_selection(main);
                        edited = true;
                    } // X
                    0x43 => {
                        self.copy_selection(main, false);
                        self.update_status();
                    } // C
                    0x56 => {
                        self.paste(main, true);
                        edited = true;
                    } // V paste insert
                    0x42 => {
                        self.paste(main, false);
                        edited = true;
                    } // B paste write
                    0x41 => {
                        let len = self.active_tab().map(|t| t.doc.len()).unwrap_or(0);
                        if let Some(t) = self.active_tab_mut() {
                            t.select_range(0, len);
                        }
                    } // A
                    0x46 => self.handle_command_id(main, IDM_FIND),     // F
                    0x52 => self.handle_command_id(main, IDM_REPLACE),  // R
                    0x47 => self.handle_command_id(main, IDM_GOTO),     // G
                    0x45 => self.handle_command_id(main, IDM_SELECT_BLOCK), // E
                    _ => return false,
                }
                true
            }
            VK_F4 if ctrl => {
                self.handle_command_id(main, IDM_CLOSE_TAB);
                true
            }
            _ => false,
        };
        if edited {
            self.after_edit();
        }
        // status reflects caret moves immediately
        self.update_status();
        true
    }
}

// -- entry point -------------------------------------------------------------------

#[cfg(windows)]
extern "system" {
    fn GetDpiForSystem() -> u32;
    fn GetDpiForWindow(hwnd: HWND) -> u32;
}

#[cfg(windows)]
fn register_class(name: &str, proc: WNDPROC, bg: bool) {
    unsafe {
        let wc = WNDCLASSW {
            style: 0x000B, // CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS (word-select, inspector edit)
            lpfnWndProc: proc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hIcon: LoadIconW(0 as HINSTANCE, IDI_APPLICATION),
            hCursor: LoadCursorW(0 as HINSTANCE, IDC_ARROW),
            hbrBackground: if bg { ((COLOR_BTNFACE as usize) + 1) as *mut c_void } else { 0 as HBRUSH },
            lpszMenuName: std::ptr::null(),
            lpszClassName: dialogs::pcw(name),
        };
        RegisterClassW(&wc);
    }
}

#[cfg(windows)]
fn build_accelerators() -> HACCEL {
    unsafe {
        let fv = |mods: u8| 1u8 | mods; // FVIRTKEY(1)|FCONTROL(8)|FSHIFT(2)|FALT(4)
        let a = |key: u16, mods: u8, cmd: i32| ACCEL { fVirt: fv(mods), key, cmd: cmd as u16 };
        let accels: Vec<ACCEL> = vec![
            a(0x4E, 8, IDM_NEW),
            a(0x4F, 8, IDM_OPEN),
            a(0x53, 8, IDM_SAVE),
            a(0x53, 8 | 2, IDM_SAVE_AS),
            a(0x4D, 4 | 8, IDM_STUB_MEM), // Shift+Ctrl+M: Open main memory (FSHIFT|FCONTROL)
            a(0x74, 8, IDM_CLOSE_TAB), // F4
            a(0x57, 8, IDM_CLOSE_TAB), // W
            a(0x5A, 8, IDM_UNDO),
            a(0x59, 8, IDM_REDO as i32),
            a(0x58, 8, IDM_CUT),
            a(0x43, 8, IDM_COPY),
            a(0x56, 8, IDM_PASTE_INS),
            a(0x42, 8, IDM_PASTE_WRITE),
            a(0x41, 8, IDM_SELECT_ALL),
            a(0x46, 8, IDM_FIND),
            a(0x52, 8, IDM_REPLACE),
            a(0x47, 8, IDM_GOTO),
            a(0x45, 8, IDM_SELECT_BLOCK),
            // No Insert accelerators: FVIRTKEY matching swallows plain
            // Ins (which must toggle overwrite/insert). All Ins combos
            // are handled in hex_keydown instead.
            a(0x44, 8 | 4, IDM_INSP_TOGGLE), // Ctrl+Alt+D
            a(0x43, 8 | 4, IDM_CHECKSUM_PANE), // Ctrl+Alt+C
            a(0x53, 8 | 4, IDM_SEARCH_PANE), // Ctrl+Alt+S
            a(0x4F, 8 | 4, IDM_OPTIONS), // Ctrl+Alt+O
            a(0x72, 2, IDM_FIND_PREV),  // Shift+F3 (before plain F3)
            a(0x72, 0, IDM_FIND_NEXT),  // F3
            a(0x74, 0, 0),              // placeholder removed below
            a(0x76, 0, IDM_REFRESH),    // F5
            a(0x75, 0, IDM_COMPARE_NEXT), // F6
            a(0x75, 2, IDM_COMPARE_PREV), // Shift+F6
        ];
        let accels: Vec<ACCEL> = accels.into_iter().filter(|x| x.cmd != 0).collect();
        CreateAcceleratorTableW(accels.as_ptr(), accels.len() as i32)
    }
}

#[cfg(windows)]
fn main() {
    unsafe {
        // PER_MONITOR_AWARE_V2 = -4
        SetProcessDpiAwarenessContext((-4isize) as *mut c_void);
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_TAB_CLASSES | ICC_LISTVIEW_CLASSES | ICC_BAR_CLASSES | ICC_COOL_CLASSES | ICC_TREEVIEW_CLASSES,
        };
        InitCommonControlsEx(&icc);
        register_class("HHDMain", Some(main_wndproc), true);
        register_class("HHDHexView", Some(editor::hex_wndproc), false);
        register_class("HHDInspector", Some(editor::inspector_wndproc), false);
        register_class("HHDSplitter", Some(editor::splitter_wndproc), false);

        // CLI: [--readonly] [--template <file>] [files...]
        let mut initial: Vec<PathBuf> = Vec::new();
        let mut startup_template: Option<PathBuf> = None;
        {
            let mut args = std::env::args().skip(1);
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--template" => startup_template = args.next().map(PathBuf::from),
                    _ if arg.starts_with("--template=") => {
                        startup_template = Some(PathBuf::from(&arg["--template=".len()..]));
                    }
                    _ => {
                        let p = PathBuf::from(arg);
                        if p.is_file() {
                            initial.push(p);
                        }
                    }
                }
            }
        }
        let mut app = Box::new(App::new(initial));
        app.startup_template = startup_template;
        let accel = build_accelerators();
        app.accel = accel;
        let app_ptr = Box::into_raw(app);
        let dpi = GetDpiForSystem().max(96) as i32;
        let s = |v: i32| (v * dpi + 48) / 96;
        let (mut w, mut h) = (s(1100), s(650));
        let scr_w = GetSystemMetrics(SM_CXSCREEN);
        let scr_h = GetSystemMetrics(SM_CYSCREEN);
        let (mut x, mut y) = (((scr_w - w) / 2).max(0), ((scr_h - h) / 2).max(0));
        // Restore the previous placement (physical px), clamped to
        // the virtual screen so a disconnected monitor or changed
        // DPI cannot strand the window off-screen.
        {
            let a = &*app_ptr;
            if a.window_w >= s(320) && a.window_h >= s(200) {
                let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
                let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
                let (mut rx, mut ry) = (a.window_x, a.window_y);
                let rw = a.window_w.min(vw);
                let rh = a.window_h.min(vh);
                // title bar (left edge) must land on a connected screen
                if rx + 160 >= vx && rx < vx + vw && ry >= vy - 8 && ry < vy + vh {
                    let lo_x = vx - rw + 160;
                    let hi_x = vx + vw - 160;
                    if lo_x <= hi_x {
                        rx = rx.clamp(lo_x, hi_x);
                    }
                    let lo_y = vy;
                    let hi_y = vy + vh - 48;
                    if lo_y <= hi_y {
                        ry = ry.clamp(lo_y, hi_y);
                    }
                    x = rx;
                    y = ry;
                    w = rw;
                    h = rh;
                }
            }
        }
        let title = wide("HHD Hex Editor");
        // Snapshot before creation: the creation-time WM_SIZE capture
        // would otherwise clobber the loaded maximized flag.
        let start_maximized = (*app_ptr).open_maximized || (*app_ptr).window_maximized;
        let hwnd = CreateWindowExW(
            0,
            dialogs::pcw("HHDMain"),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            0 as HWND,
            0 as HMENU,
            GetModuleHandleW(std::ptr::null()),
            app_ptr as *const c_void,
        );
        if hwnd.is_null() {
            drop(Box::from_raw(app_ptr));
            return;
        }
        if let Some(tpl) = (*app_ptr).startup_template.clone() {
            (*app_ptr).load_template_path(hwnd, tpl);
        } else {
            (*app_ptr).restore_last_template(hwnd);
        }
        let show_cmd = if start_maximized { SW_SHOWMAXIMIZED } else { SW_SHOW };
        let showing = ShowWindow(hwnd, show_cmd);
        let _ = showing;
        UpdateWindow(hwnd);
        {
            let app_ref = &*app_ptr;
            if !app_ref.hex_hwnd.is_null() {
                SetFocus(app_ref.hex_hwnd);
            }
        }
        let mut msg = std::mem::zeroed::<MSG>();
        loop {
            let r = GetMessageW(&mut msg, 0 as HWND, 0, 0);
            if r == 0 || r == -1 {
                break;
            }
            // Ctrl+C with the results list focused is eaten by
            // TranslateAcceleratorW below and its WM_COMMAND never
            // reaches handle_command_id, so intercept it here first
            // (Ctrl tracked from the keydown/keyup message sequence).
            {
                static CTRL_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if msg.message == WM_KEYDOWN && msg.wParam == VK_CONTROL as usize {
                    CTRL_DOWN.store(true, std::sync::atomic::Ordering::Relaxed);
                } else if msg.message == WM_KEYUP && msg.wParam == VK_CONTROL as usize {
                    CTRL_DOWN.store(false, std::sync::atomic::Ordering::Relaxed);
                } else if msg.message == WM_KEYDOWN && msg.wParam == 0x43 && CTRL_DOWN.load(std::sync::atomic::Ordering::Relaxed) {
                    let app = &mut *app_ptr;
                    if app.results_tab == 0 && app.checksum_row.is_some() && (msg.hwnd == app.res_list || GetFocus() == app.res_list) {
                        app.copy_checksum_row();
                        continue;
                    }
                }
            }
            if !accel.is_null() && TranslateAcceleratorW(hwnd, accel, &mut msg) != 0 {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        // app box is reclaimed via never (process exits); leak is fine
    }
}





