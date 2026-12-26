//! HHD hex editor -- direct Wayland + Cairo frontend.
//!
//! A second frontend proving the same `hhd-core` backend drives a
//! frontend with nothing but the Wayland protocols (compositor,
//! SHM, seat, xdg-shell, data-device), Cairo painting into SHM
//! buffers, xkbcommon for keymaps, and a small custom widget
//! toolkit (`ui.rs`) mirroring the HxD menus,
//! dialogs and editing model. See README.md in this crate.

#![recursion_limit = "512"]

mod template_pane;
mod ui;

use std::fs::File;
use std::io::{Read, Seek};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::FileExt;
use std::os::unix::io::AsFd;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use hhd_core::document::{HexDocument, Offset, OffsetBase};
use hhd_core::encoding::{decode_char, display_char, encode_char, TextCharset};
use hhd_core::filetools::WipePass;
use hhd_core::inspector::{encode_value, inspect, Endian};
use hhd_core::search::{find_all_from, parse_hex_dump, parse_hex_pattern};
use ui::{CursorKind, FieldOutcome, FontKind, MenuDef, MenuItem, Rect, Rgb, Ui, UiState};
use wayland_client::{
    delegate_noop,
    protocol::{
        wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer,
        wl_data_source, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
        wl_shm_pool, wl_surface,
    },
    Connection, Dispatch, QueueHandle, WEnum,
};
use wayland_protocols::xdg::decoration::zv1::client::{
    zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1,
};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    wp_cursor_shape_device_v1::Shape as CursorShapeEnum,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use xkbcommon::xkb::{
    self, Context, KeyDirection, Keymap, State, STATE_MODS_DEPRESSED, STATE_MODS_LATCHED,
    STATE_MODS_LOCKED,
};

/// xdg-session-management-v1 client bindings. The staging protocol landed
/// in wayland-protocols 1.48; the vendored wayland-protocols 0.32 crate
/// ships the XML but declares no module for it yet, so generate from the
/// vendored XML (same macro shape the crate uses internally).
mod xdg_session_management {
    #![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables)]
    #![allow(non_upper_case_globals, non_snake_case, unused_imports, missing_docs, clippy::all)]

    pub mod client {
        use wayland_client;
        use wayland_client::protocol::*;
        use wayland_protocols::xdg::shell::client::*;

        pub mod __interfaces {
            use wayland_client::protocol::__interfaces::*;
            use wayland_protocols::xdg::shell::client::__interfaces::*;
            wayland_scanner::generate_interfaces!("./protocols/xdg-session-management-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("./protocols/xdg-session-management-v1.xml");
    }
}
use xdg_session_management::client::{
    xdg_session_manager_v1, xdg_session_v1, xdg_toplevel_session_v1,
};

const BPR_DEFAULT: u64 = 16;

// ---------------------------------------------------------------- settings

#[derive(Clone, Copy, PartialEq)]
enum VisibleColumns {
    Both,
    HexOnly,
    TextOnly,
}

#[derive(Clone)]
struct WSettings {
    ask_on_size_change: bool,
    offset_base: OffsetBase,
    bytes_per_row: usize,
    charset: TextCharset,
    show_inspector: bool,
    show_results: bool,
    adapt_width: bool,
    visible_columns: VisibleColumns,
    byte_group: usize,
    hex_upper: bool,
    recent_files: Vec<PathBuf>,
    export_intel_bpl: usize,
    export_srecord_bpl: usize,
    create_backup: bool,
    open_maximized: bool,
    window_x: i32,
    window_y: i32,
    window_w: u32,
    window_h: u32,
    window_maximized: bool,
    /// Compositor-issued xdg-session-management id (persisted here so the
    /// next launch can restore position/size/workspace where supported).
    session_id: Option<String>,
    endian: Endian,
    hex_basis: bool,
    inspector_w: i32,
    results_h: i32,
    find_text: String,
    replace_text: String,
    find_tab: usize,
    find_case_insensitive: bool,
    find_direction: usize,
    find_utf16: bool,
    find_int_text: String,
    find_int_bits: u32,
    find_endian: Endian,
    find_float_text: String,
    find_float_kind: hhd_core::search::FloatKind,
    replace_prompt: bool,
    warn_disk_write: bool,
    open_disks_readonly: bool,
    notify_clipboard_filtered: bool,
    notify_text_filtered: bool,
    explorer_open: bool,
    explorer_readonly: bool,
    parallel_instances: bool,
    config_mode: String,
    theme: String,
    font_family: String,
    font_size: f32,
    font_path: String,
    fmt_offset_fg: [u8; 4],
    fmt_data_fg: [u8; 4],
    fmt_data_odd_fg: [u8; 4],
    fmt_modified_fg: [u8; 4],
    fmt_sel_bg: [u8; 4],
    fmt_sel_fg: [u8; 4],
    fmt_offset_bg: [u8; 4],
    fmt_data_bg: [u8; 4],
    fmt_data_odd_bg: [u8; 4],
    fmt_modified_bg: [u8; 4],
    fmt_offset_bold: bool,
    fmt_data_bold: bool,
    fmt_data_odd_bold: bool,
    fmt_modified_bold: bool,
    fmt_offset_italic: bool,
    fmt_data_italic: bool,
    fmt_data_odd_italic: bool,
    fmt_modified_italic: bool,
    fmt_offset_underline: bool,
    fmt_data_underline: bool,
    fmt_data_odd_underline: bool,
    fmt_modified_underline: bool,
    inspector_hidden: Vec<String>,
    inspector_order: Vec<String>,
    inspector_renames: Vec<(String, String)>,
    export_src_chars_mode: bool,
    export_src_chars: usize,
    export_src_bytes: usize,
    // Generate-checksums dialog state (shared keys with hhd-win32).
    checksum_algo: i32,
    checksum_result_bits: u32,
    checksum_addend_bits: u32,
    checksum_big_endian: bool,
    checksum_crc_width: u32,
    checksum_crc_poly: u32,
    checksum_crc_init: u32,
    checksum_crc_refin: bool,
    checksum_crc_refout: bool,
    checksum_crc_xorout: u32,
    // Last template successfully applied (shared key with
    // hhd-win32); restored silently at startup, no --template.
    last_template: String,
}

impl Default for WSettings {
    fn default() -> Self {
        Self {
            ask_on_size_change: true,
            offset_base: OffsetBase::Hex,
            bytes_per_row: 16,
            charset: TextCharset::WindowsAnsi,
            show_inspector: true,
            show_results: true,
            adapt_width: false,
            visible_columns: VisibleColumns::Both,
            byte_group: 1,
            hex_upper: true,
            recent_files: Vec::new(),
            export_intel_bpl: 32,
            export_srecord_bpl: 32,
            create_backup: true,
            open_maximized: false,
            window_x: 0,
            window_y: 0,
            window_w: 1100,
            window_h: 650,
            window_maximized: false,
            session_id: None,
            endian: Endian::Little,
            hex_basis: false,
            inspector_w: 280,
            results_h: 150,
            find_text: String::new(),
            replace_text: String::new(),
            find_tab: 0,
            find_case_insensitive: true,
            find_direction: 1,
            find_utf16: false,
            find_int_text: String::new(),
            find_int_bits: 0,
            find_endian: Endian::Little,
            find_float_text: String::new(),
            find_float_kind: hhd_core::search::FloatKind::F32,
            replace_prompt: false,
            warn_disk_write: true,
            open_disks_readonly: true,
            notify_clipboard_filtered: true,
            notify_text_filtered: true,
            explorer_open: false,
            explorer_readonly: false,
            parallel_instances: false,
            config_mode: "preserve".to_string(),
            theme: "default".to_string(),
            font_family: String::new(),
            font_size: 0.0,
            font_path: String::new(),
            fmt_offset_fg: [0, 0, 180, 255],
            fmt_data_fg: [0, 0, 0, 255],
            fmt_data_odd_fg: [128, 96, 96, 255],
            fmt_modified_fg: [200, 0, 0, 255],
            fmt_sel_bg: [61, 174, 233, 255],
            fmt_sel_fg: [255, 255, 255, 255],
            fmt_offset_bg: [0, 0, 0, 0],
            fmt_data_bg: [0, 0, 0, 0],
            fmt_data_odd_bg: [0, 0, 0, 0],
            fmt_modified_bg: [0, 0, 0, 0],
            fmt_offset_bold: false,
            fmt_data_bold: false,
            fmt_data_odd_bold: false,
            fmt_modified_bold: false,
            fmt_offset_italic: false,
            fmt_data_italic: false,
            fmt_data_odd_italic: false,
            fmt_modified_italic: false,
            fmt_offset_underline: false,
            fmt_data_underline: false,
            fmt_data_odd_underline: false,
            fmt_modified_underline: false,
            inspector_hidden: Vec::new(),
            inspector_order: Vec::new(),
            inspector_renames: Vec::new(),
            export_src_chars_mode: true,
            export_src_chars: 80,
            export_src_bytes: 16,
            checksum_algo: -1,
            checksum_result_bits: 64,
            checksum_addend_bits: 8,
            checksum_big_endian: true,
            checksum_crc_width: 32,
            checksum_crc_poly: 0,
            checksum_crc_init: 0,
            checksum_crc_refin: false,
            checksum_crc_refout: false,
            checksum_crc_xorout: 0,
            last_template: String::new(),
        }
    }
}

/// Read the config honouring the legacy sibling: whichever of
/// hhd.jsonc / hhd-wayland.json exists newer (mtime) wins, so a
/// stale hhd.jsonc does not shadow current settings.
fn read_config_text() -> Option<String> {
    let canonical = settings_path();
    let legacy = canonical.with_file_name("hhd-wayland.json");
    let mtime = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let use_legacy = matches!((mtime(&canonical), mtime(&legacy)), (Some(c), Some(l)) if l > c)
        || (mtime(&canonical).is_none() && mtime(&legacy).is_some());
    let (first, second) = if use_legacy { (&legacy, &canonical) } else { (&canonical, &legacy) };
    std::fs::read_to_string(first)
        .or_else(|_| std::fs::read_to_string(second))
        .ok()
}

/// Minimal JSONC tolerance for hand-edited configs: strip `//`
/// and `/* */` comments and trailing commas (string-aware) so
/// serde_json accepts hhd.jsonc files (starting with a
/// `// HHD settings` header).
fn strip_jsonc(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            out.push(b);
            if b == b'\\' && i + 1 < bytes.len() {
                out.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => {
                in_str = true;
                out.push(b);
                i += 1;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b'}' | b']' => {
                // Drop a trailing comma before the closer.
                let mut j = out.len();
                while j > 0 && matches!(out[j - 1], b' ' | b'\t' | b'\r' | b'\n') {
                    j -= 1;
                }
                if j > 0 && out[j - 1] == b',' {
                    out.remove(j - 1);
                }
                out.push(b);
                i += 1;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn session_id_of(v: &serde_json::Value) -> Option<String> {
    v.get("session_id")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Per-config flock guarding the persisted session id: only the instance
/// holding it may pass the saved id to get_session (see App::init_session).
fn try_session_lock() -> Option<File> {
    let dir = settings_path().parent()?.to_path_buf();
    std::fs::create_dir_all(&dir).ok()?;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(dir.join("session.lock"))
        .ok()?;
    let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    (rc == 0).then_some(f)
}

fn settings_path() -> PathBuf {
    // Canonical config name shared with the Win32 frontend;
    // load_settings picks the newer of hhd.jsonc and the legacy
    // hhd-wayland.json sibling, saves always write hhd.jsonc.
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
        if !x.is_empty() {
            return PathBuf::from(x).join("hhd/hhd.jsonc");
        }
    }
    if let Some(h) = std::env::var_os("HOME") {
        return PathBuf::from(h).join(".config/hhd/hhd.jsonc");
    }
    std::env::temp_dir().join("hhd.jsonc")
}

fn load_settings() -> WSettings {
    let mut s = WSettings::default();
    let Some(text) = read_config_text() else {
        return s;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&strip_jsonc(&text)) else {
        return s;
    };
    let get = |k: &str| v.get(k);
    if let Some(b) = get("ask_on_size_change").and_then(|x| x.as_bool()) {
        s.ask_on_size_change = b;
    }
    if let Some(t) = get("offset_base").and_then(|x| x.as_str()) {
        s.offset_base = match t {
            "dec" => OffsetBase::Decimal,
            "oct" => OffsetBase::Octal,
            _ => OffsetBase::Hex,
        };
    }
    if let Some(n) = get("bytes_per_row").and_then(|x| x.as_u64()) {
        if (1..=4096).contains(&n) {
            s.bytes_per_row = n as usize;
        }
    }
    if let Some(t) = get("charset").and_then(|x| x.as_str()) {
        if let Some(cs) = TextCharset::ALL.iter().find(|c| c.label() == t) {
            s.charset = *cs;
        }
    }
    if let Some(b) = get("show_inspector").and_then(|x| x.as_bool()) {
        s.show_inspector = b;
    }
    if let Some(b) = get("adapt_width").and_then(|x| x.as_bool()) {
        s.adapt_width = b;
    }
    if let Some(t) = get("visible_columns").and_then(|x| x.as_str()) {
        s.visible_columns = match t {
            "text" => VisibleColumns::TextOnly,
            "hex" => VisibleColumns::HexOnly,
            _ => VisibleColumns::Both,
        };
    }
    if let Some(n) = get("byte_group").and_then(|x| x.as_u64()) {
        if [1u64, 2, 4, 8, 16].contains(&n) {
            s.byte_group = n as usize;
        }
    }
    if let Some(b) = get("hex_upper_case").and_then(|x| x.as_bool()) {
        s.hex_upper = b;
    }
    if let Some(arr) = get("recent_files").and_then(|x| x.as_array()) {
        s.recent_files = arr
            .iter()
            .filter_map(|x| x.as_str())
            .map(PathBuf::from)
            .take(10)
            .collect();
    }
    if let Some(n) = get("export_intel_bytes_per_line").and_then(|x| x.as_u64()) {
        if (1..=255).contains(&n) {
            s.export_intel_bpl = n as usize;
        }
    }
    if let Some(n) = get("export_srecord_bytes_per_line").and_then(|x| x.as_u64()) {
        if (1..=250).contains(&n) {
            s.export_srecord_bpl = n as usize;
        }
    }
    if let Some(b) = get("create_backups").and_then(|x| x.as_bool()) {
        s.create_backup = b;
    }
    if let Some(b) = get("open_maximized").and_then(|x| x.as_bool()) {
        s.open_maximized = b;
    }
    // Canon keys (hhd-win32); legacy window_width/height accepted.
    if let Some(n) = get("window_w").and_then(|x| x.as_u64()).or_else(|| get("window_width").and_then(|x| x.as_u64())) {
        if (200..=10000).contains(&n) {
            s.window_w = n as u32;
        }
    }
    if let Some(n) = get("window_h").and_then(|x| x.as_u64()).or_else(|| get("window_height").and_then(|x| x.as_u64())) {
        if (200..=10000).contains(&n) {
            s.window_h = n as u32;
        }
    }
    if let Some(n) = get("window_x").and_then(|x| x.as_i64()) {
        s.window_x = n.clamp(-20000, 20000) as i32;
    }
    if let Some(n) = get("window_y").and_then(|x| x.as_i64()) {
        s.window_y = n.clamp(-20000, 20000) as i32;
    }
    if let Some(b) = get("window_maximized").and_then(|x| x.as_bool()) {
        s.window_maximized = b;
    }
    s.session_id = session_id_of(&v);
    if let Some(b) = get("show_results").and_then(|x| x.as_bool()) {
        s.show_results = b;
    }
    if let Some(t) = get("inspector_endian").and_then(|x| x.as_str()) {
        s.endian = if t == "big" { Endian::Big } else { Endian::Little };
    }
    if let Some(b) = get("hex_basis").and_then(|x| x.as_bool()) {
        s.hex_basis = b;
    }
    if let Some(n) = get("inspector_w").and_then(|x| x.as_i64()) {
        s.inspector_w = n.clamp(120, 2000) as i32;
    }
    if let Some(n) = get("results_h").and_then(|x| x.as_i64()) {
        s.results_h = n.clamp(60, 1200) as i32;
    }
    if let Some(t) = get("find_text").and_then(|x| x.as_str()) { s.find_text = t.to_string(); }
    if let Some(t) = get("replace_text").and_then(|x| x.as_str()) { s.replace_text = t.to_string(); }
    if let Some(n) = get("find_tab").and_then(|x| x.as_u64()) { s.find_tab = (n as usize).min(3); }
    if let Some(b) = get("find_case_insensitive").and_then(|x| x.as_bool()) { s.find_case_insensitive = b; }
    if let Some(n) = get("find_direction").and_then(|x| x.as_u64()) { s.find_direction = (n as usize).min(2); }
    if let Some(b) = get("find_utf16").and_then(|x| x.as_bool()) { s.find_utf16 = b; }
    if let Some(t) = get("find_int_text").and_then(|x| x.as_str()) { s.find_int_text = t.to_string(); }
    if let Some(n) = get("find_int_bits").and_then(|x| x.as_u64()) { s.find_int_bits = n as u32; }
    if let Some(t) = get("find_endian").and_then(|x| x.as_str()) {
        s.find_endian = if t == "big" { Endian::Big } else { Endian::Little };
    }
    if let Some(t) = get("find_float_text").and_then(|x| x.as_str()) { s.find_float_text = t.to_string(); }
    if let Some(t) = get("find_float_kind").and_then(|x| x.as_str()) {
        s.find_float_kind = match t {
            "real48" => hhd_core::search::FloatKind::Real48,
            "f64" => hhd_core::search::FloatKind::F64,
            "f80" => hhd_core::search::FloatKind::Float80,
            _ => hhd_core::search::FloatKind::F32,
        };
    }
    if let Some(b) = get("replace_prompt").and_then(|x| x.as_bool()) { s.replace_prompt = b; }
    if let Some(b) = get("warn_disk_write").and_then(|x| x.as_bool()) { s.warn_disk_write = b; }
    if let Some(b) = get("open_disks_readonly").and_then(|x| x.as_bool()) { s.open_disks_readonly = b; }
    if let Some(b) = get("notify_clipboard_filtered").and_then(|x| x.as_bool()) { s.notify_clipboard_filtered = b; }
    if let Some(b) = get("notify_text_filtered").and_then(|x| x.as_bool()) { s.notify_text_filtered = b; }
    if let Some(b) = get("explorer_open").and_then(|x| x.as_bool()) { s.explorer_open = b; }
    if let Some(b) = get("explorer_readonly").and_then(|x| x.as_bool()) { s.explorer_readonly = b; }
    if let Some(b) = get("parallel_instances").and_then(|x| x.as_bool()) {
        s.parallel_instances = b;
    }
    if let Some(t) = get("config_mode").and_then(|x| x.as_str()) {
        s.config_mode = t.to_string();
    }
    if let Some(t) = get("theme").and_then(|x| x.as_str()) {
        s.theme = t.to_string();
    }
    if let Some(t) = get("font_family").and_then(|x| x.as_str()) {
        s.font_family = t.to_string();
    }
    if let Some(f) = get("font_size").and_then(|x| x.as_f64()) {
        if (0.0..=72.0).contains(&f) {
            s.font_size = f as f32;
        }
    }
    if let Some(t) = get("font_path").and_then(|x| x.as_str()) {
        s.font_path = t.to_string();
    }
    let col = |k: &str, dst: &mut [u8; 4]| {
        if let Some(arr) = get(k).and_then(|x| x.as_array()) {
            if arr.len() == 4 {
                for (i, v) in arr.iter().enumerate() {
                    if let Some(n) = v.as_u64() {
                        dst[i] = n.min(255) as u8;
                    }
                }
            }
        }
    };
    col("fmt_offset_fg", &mut s.fmt_offset_fg);
    col("fmt_data_fg", &mut s.fmt_data_fg);
    col("fmt_data_odd_fg", &mut s.fmt_data_odd_fg);
    col("fmt_modified_fg", &mut s.fmt_modified_fg);
    col("fmt_sel_bg", &mut s.fmt_sel_bg);
    col("fmt_sel_fg", &mut s.fmt_sel_fg);
    // Migration: an all-black data+odd
    // pair from an old config gets the mauve-brown odd default.
    if s.fmt_data_fg == [0, 0, 0, 255] && s.fmt_data_odd_fg == [0, 0, 0, 255] {
        s.fmt_data_odd_fg = [128, 96, 96, 255];
    }
    if let Some(b) = get("fmt_offset_bold").and_then(|x| x.as_bool()) {
        s.fmt_offset_bold = b;
    }
    if let Some(b) = get("fmt_data_bold").and_then(|x| x.as_bool()) {
        s.fmt_data_bold = b;
    }
    if let Some(b) = get("fmt_data_odd_bold").and_then(|x| x.as_bool()) {
        s.fmt_data_odd_bold = b;
    }
    if let Some(b) = get("fmt_modified_bold").and_then(|x| x.as_bool()) {
        s.fmt_modified_bold = b;
    }
    col("fmt_offset_bg", &mut s.fmt_offset_bg);
    col("fmt_data_bg", &mut s.fmt_data_bg);
    col("fmt_data_odd_bg", &mut s.fmt_data_odd_bg);
    col("fmt_modified_bg", &mut s.fmt_modified_bg);
    if let Some(b) = get("fmt_offset_italic").and_then(|x| x.as_bool()) { s.fmt_offset_italic = b; }
    if let Some(b) = get("fmt_data_italic").and_then(|x| x.as_bool()) { s.fmt_data_italic = b; }
    if let Some(b) = get("fmt_data_odd_italic").and_then(|x| x.as_bool()) { s.fmt_data_odd_italic = b; }
    if let Some(b) = get("fmt_modified_italic").and_then(|x| x.as_bool()) { s.fmt_modified_italic = b; }
    if let Some(b) = get("fmt_offset_underline").and_then(|x| x.as_bool()) { s.fmt_offset_underline = b; }
    if let Some(b) = get("fmt_data_underline").and_then(|x| x.as_bool()) { s.fmt_data_underline = b; }
    if let Some(b) = get("fmt_data_odd_underline").and_then(|x| x.as_bool()) { s.fmt_data_odd_underline = b; }
    if let Some(b) = get("fmt_modified_underline").and_then(|x| x.as_bool()) { s.fmt_modified_underline = b; }
    let strs = |k: &str, dst: &mut Vec<String>| {
        if let Some(arr) = get(k).and_then(|x| x.as_array()) {
            *dst = arr
                .iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect();
        }
    };
    strs("inspector_hidden", &mut s.inspector_hidden);
    strs("inspector_order", &mut s.inspector_order);
    if let Some(obj) = get("inspector_renames").and_then(|x| x.as_object()) {
        s.inspector_renames = obj
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|t| (k.clone(), t.to_string())))
            .collect();
    } else if let Some(arr) = get("inspector_renames").and_then(|x| x.as_array()) {
        // Tolerate the [[label, name], ...] pair-array form.
        s.inspector_renames = arr
            .iter()
            .filter_map(|p| {
                let a = p.as_array()?;
                if a.len() == 2 {
                    Some((a[0].as_str()?.to_string(), a[1].as_str()?.to_string()))
                } else {
                    None
                }
            })
            .collect();
    }
    if let Some(b) = get("export_src_chars_mode").and_then(|x| x.as_bool()) {
        s.export_src_chars_mode = b;
    }
    if let Some(n) = get("export_src_chars_per_line").and_then(|x| x.as_u64()) {
        if (1..=100000).contains(&n) {
            s.export_src_chars = n as usize;
        }
    }
    if let Some(n) = get("export_src_bytes_per_line").and_then(|x| x.as_u64()) {
        if (1..=4096).contains(&n) {
            s.export_src_bytes = n as usize;
        }
    }
    if let Some(n) = get("checksum_algo").and_then(|x| x.as_i64()) {
        if (-1..=16).contains(&n) {
            s.checksum_algo = n as i32;
        }
    }
    if let Some(n) = get("checksum_result_bits").and_then(|x| x.as_u64()) {
        if [8, 16, 32, 64].contains(&n) {
            s.checksum_result_bits = n as u32;
        }
    }
    if let Some(n) = get("checksum_addend_bits").and_then(|x| x.as_u64()) {
        if [8, 16, 32, 64].contains(&n) {
            s.checksum_addend_bits = n as u32;
        }
    }
    if let Some(b) = get("checksum_big_endian").and_then(|x| x.as_bool()) {
        s.checksum_big_endian = b;
    }
    if let Some(n) = get("checksum_crc_width").and_then(|x| x.as_u64()) {
        if [8, 16, 24, 32].contains(&n) {
            s.checksum_crc_width = n as u32;
        }
    }
    let crc_mask: u32 = if s.checksum_crc_width >= 32 { u32::MAX } else { (1u32 << s.checksum_crc_width) - 1 };
    if let Some(n) = get("checksum_crc_poly").and_then(|x| x.as_u64()) {
        s.checksum_crc_poly = (n as u32) & crc_mask;
    }
    if let Some(n) = get("checksum_crc_init").and_then(|x| x.as_u64()) {
        s.checksum_crc_init = (n as u32) & crc_mask;
    }
    if let Some(n) = get("checksum_crc_xorout").and_then(|x| x.as_u64()) {
        s.checksum_crc_xorout = (n as u32) & crc_mask;
    }
    if let Some(b) = get("checksum_crc_refin").and_then(|x| x.as_bool()) {
        s.checksum_crc_refin = b;
    }
    if let Some(b) = get("checksum_crc_refout").and_then(|x| x.as_bool()) {
        s.checksum_crc_refout = b;
    }
    if let Some(t) = get("last_template").and_then(|x| x.as_str()) {
        s.last_template = t.to_string();
    }
    s
}

fn save_settings(s: &WSettings) {
    let path = settings_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Canon: a readonly config file must be made writable first.
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644));
    }
    let v = serde_json::json!({
        "ask_on_size_change": s.ask_on_size_change,
        "offset_base": match s.offset_base {
            OffsetBase::Hex => "hex",
            OffsetBase::Decimal => "dec",
            OffsetBase::Octal => "oct",
        },
        "bytes_per_row": s.bytes_per_row,
        "charset": s.charset.label(),
        "show_inspector": s.show_inspector,
        "adapt_width": s.adapt_width,
        "visible_columns": match s.visible_columns {
            VisibleColumns::Both => "both",
            VisibleColumns::TextOnly => "text",
            VisibleColumns::HexOnly => "hex",
        },
        "byte_group": s.byte_group,
        "hex_upper_case": s.hex_upper,
        "recent_files": s.recent_files.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        "export_intel_bytes_per_line": s.export_intel_bpl,
        "export_srecord_bytes_per_line": s.export_srecord_bpl,
        "create_backups": s.create_backup,
        "open_maximized": s.open_maximized,
        "window_x": s.window_x,
        "window_y": s.window_y,
        "window_w": s.window_w,
        "window_h": s.window_h,
        "window_maximized": s.window_maximized,
        "session_id": s.session_id,
        "show_results": s.show_results,
        "inspector_endian": match s.endian { Endian::Little => "little", Endian::Big => "big" },
        "hex_basis": s.hex_basis,
        "inspector_w": s.inspector_w,
        "results_h": s.results_h,
        "find_text": s.find_text,
        "replace_text": s.replace_text,
        "find_tab": s.find_tab,
        "find_case_insensitive": s.find_case_insensitive,
        "find_direction": s.find_direction,
        "find_utf16": s.find_utf16,
        "find_int_text": s.find_int_text,
        "find_int_bits": s.find_int_bits,
        "find_endian": match s.find_endian { Endian::Little => "little", Endian::Big => "big" },
        "find_float_text": s.find_float_text,
        "find_float_kind": match s.find_float_kind {
            hhd_core::search::FloatKind::F32 => "f32",
            hhd_core::search::FloatKind::Real48 => "real48",
            hhd_core::search::FloatKind::F64 => "f64",
            hhd_core::search::FloatKind::Float80 => "f80",
        },
        "replace_prompt": s.replace_prompt,
        "warn_disk_write": s.warn_disk_write,
        "open_disks_readonly": s.open_disks_readonly,
        "notify_clipboard_filtered": s.notify_clipboard_filtered,
        "notify_text_filtered": s.notify_text_filtered,
        "explorer_open": s.explorer_open,
        "explorer_readonly": s.explorer_readonly,
        "parallel_instances": s.parallel_instances,
        "config_mode": s.config_mode,
        "theme": s.theme,
        "font_family": s.font_family,
        "font_size": s.font_size,
        "font_path": s.font_path,
        "fmt_offset_fg": s.fmt_offset_fg,
        "fmt_data_fg": s.fmt_data_fg,
        "fmt_data_odd_fg": s.fmt_data_odd_fg,
        "fmt_modified_fg": s.fmt_modified_fg,
        "fmt_sel_bg": s.fmt_sel_bg,
        "fmt_sel_fg": s.fmt_sel_fg,
        "fmt_offset_bold": s.fmt_offset_bold,
        "fmt_data_bold": s.fmt_data_bold,
        "fmt_data_odd_bold": s.fmt_data_odd_bold,
        "fmt_modified_bold": s.fmt_modified_bold,
        "fmt_offset_bg": s.fmt_offset_bg,
        "fmt_data_bg": s.fmt_data_bg,
        "fmt_data_odd_bg": s.fmt_data_odd_bg,
        "fmt_modified_bg": s.fmt_modified_bg,
        "fmt_offset_italic": s.fmt_offset_italic,
        "fmt_data_italic": s.fmt_data_italic,
        "fmt_data_odd_italic": s.fmt_data_odd_italic,
        "fmt_modified_italic": s.fmt_modified_italic,
        "fmt_offset_underline": s.fmt_offset_underline,
        "fmt_data_underline": s.fmt_data_underline,
        "fmt_data_odd_underline": s.fmt_data_odd_underline,
        "fmt_modified_underline": s.fmt_modified_underline,
        "inspector_hidden": s.inspector_hidden,
        "inspector_order": s.inspector_order,
        "inspector_renames": s.inspector_renames.iter().cloned().collect::<std::collections::HashMap<_, _>>(),
        "export_src_chars_mode": s.export_src_chars_mode,
        "export_src_chars_per_line": s.export_src_chars,
        "export_src_bytes_per_line": s.export_src_bytes,
        "checksum_algo": s.checksum_algo,
        "checksum_result_bits": s.checksum_result_bits,
        "checksum_addend_bits": s.checksum_addend_bits,
        "checksum_big_endian": s.checksum_big_endian,
        "checksum_crc_width": s.checksum_crc_width,
        "checksum_crc_poly": s.checksum_crc_poly,
        "checksum_crc_init": s.checksum_crc_init,
        "checksum_crc_refin": s.checksum_crc_refin,
        "checksum_crc_refout": s.checksum_crc_refout,
        "checksum_crc_xorout": s.checksum_crc_xorout,
        "last_template": s.last_template,
    });
    let body = serde_json::to_string_pretty(&v).unwrap_or_default();
    let _ = std::fs::write(&path, format!("// HHD settings (JSONC: comments and trailing commas are OK)\n{body}"));
    if s.config_mode == "preserve_readonly" {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444));
    }
}

/// Apply Data-inspector preferences (hidden/order/renames are
/// applied by callers for display; this handles hidden+order).
fn apply_inspector_prefs(
    rows: Vec<hhd_core::inspector::InspectorRow>,
    s: &WSettings,
) -> Vec<hhd_core::inspector::InspectorRow> {
    let mut v: Vec<_> = rows
        .into_iter()
        .filter(|r| !s.inspector_hidden.iter().any(|h| h == &r.label))
        .collect();
    if !s.inspector_order.is_empty() {
        let ord = &s.inspector_order;
        v.sort_by_key(|r| {
            ord.iter()
                .position(|l| l == &r.label)
                .unwrap_or(usize::MAX)
        });
    }
    v
}

/// Bytes per line for C-array export (chars budget / 6, or the
/// explicit byte count), mirroring the Windows build.
fn src_bytes_per_line(chars_mode: bool, chars: usize, bytes: usize) -> usize {
    if chars_mode {
        (chars / 6).max(1)
    } else {
        bytes.max(1)
    }
}

// Custom font file (canon font_path) via system FreeType + Cairo's
// FT backend. cairo-rs's `freetype` feature would need the
// freetype-rs crate; linking libfreetype directly avoids a new
// dependency (Cairo already pulls it in at runtime on Linux).
// Faces are cached process-wide and intentionally never freed:
// Cairo borrows the FT_Face, and distinct font files are few.
#[link(name = "freetype")]
extern "C" {
    fn FT_Init_FreeType(library: *mut *mut std::ffi::c_void) -> i32;
    fn FT_New_Face(
        library: *mut std::ffi::c_void,
        filepath: *const std::ffi::c_char,
        face_index: libc::c_long,
        face: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn FT_Done_Face(face: *mut std::ffi::c_void) -> i32;
}

extern "C" {
    fn cairo_ft_font_face_create_for_ft_face(
        face: *mut std::ffi::c_void,
        load_flags: i32,
    ) -> *mut cairo::ffi::cairo_font_face_t;
    fn cairo_font_face_status(face: *mut cairo::ffi::cairo_font_face_t) -> cairo::ffi::cairo_status_t;
}

thread_local! {
    static FONT_FACE_CACHE: RefCell<HashMap<String, Option<cairo::FontFace>>> =
        RefCell::new(HashMap::new());
}

static FT_LIBRARY: OnceLock<usize> = OnceLock::new();

fn load_font_face(path: &str) -> Option<cairo::FontFace> {
    if path.is_empty() {
        return None;
    }
    FONT_FACE_CACHE.with(|cache| {
        if let Some(f) = cache.borrow().get(path) {
            return f.clone();
        }
        let lib = *FT_LIBRARY.get_or_init(|| unsafe {
            let mut l: *mut std::ffi::c_void = std::ptr::null_mut();
            if FT_Init_FreeType(&mut l) != 0 {
                0
            } else {
                l as usize
            }
        });
        let loaded = (lib != 0).then(|| unsafe {
            let cpath = std::ffi::CString::new(path).ok()?;
            let mut ft_face: *mut std::ffi::c_void = std::ptr::null_mut();
            if FT_New_Face(lib as *mut _, cpath.as_ptr(), 0, &mut ft_face) != 0 || ft_face.is_null() {
                return None;
            }
            let ptr = cairo_ft_font_face_create_for_ft_face(ft_face, 0);
            if ptr.is_null() {
                FT_Done_Face(ft_face);
                return None;
            }
            let face = cairo::FontFace::from_raw_full(ptr);
            (cairo_font_face_status(ptr) == 0).then_some(face)
        });
        let loaded = loaded.flatten();
        cache.borrow_mut().insert(path.to_string(), loaded.clone());
        loaded
    })
}

fn view_opts(s: &WSettings) -> ViewOpts {
    ViewOpts {
        bpr: s.bytes_per_row,
        adapt: s.adapt_width,
        byte_group: s.byte_group,
        show_hex: matches!(s.visible_columns, VisibleColumns::Both | VisibleColumns::HexOnly),
        show_text: matches!(s.visible_columns, VisibleColumns::Both | VisibleColumns::TextOnly),
        offset_base: s.offset_base,
        hex_upper: s.hex_upper,
        charset: s.charset,
        fmt: FmtColors {
            offset: rgba(s.fmt_offset_fg),
            data: rgba(s.fmt_data_fg),
            odd: rgba(s.fmt_data_odd_fg),
            modified: rgba(s.fmt_modified_fg),
            sel_bg: rgba(s.fmt_sel_bg),
            sel_fg: rgba(s.fmt_sel_fg),
            bg_offset: rgba4(s.fmt_offset_bg),
            bg_data: rgba4(s.fmt_data_bg),
            bg_odd: rgba4(s.fmt_data_odd_bg),
            bg_modified: rgba4(s.fmt_modified_bg),
            offset_bold: s.fmt_offset_bold,
            data_bold: s.fmt_data_bold,
            odd_bold: s.fmt_data_odd_bold,
            modified_bold: s.fmt_modified_bold,
            offset_italic: s.fmt_offset_italic,
            data_italic: s.fmt_data_italic,
            odd_italic: s.fmt_data_odd_italic,
            modified_italic: s.fmt_modified_italic,
            offset_underline: s.fmt_offset_underline,
            data_underline: s.fmt_data_underline,
            odd_underline: s.fmt_data_odd_underline,
            modified_underline: s.fmt_modified_underline,
        },
        font_size: if s.font_size > 0.0 { s.font_size as f64 } else { 14.0 },
        font_family: s.font_family.clone(),
        font_face: load_font_face(&s.font_path),
    }
}

fn fmt_offset(v: Offset, base: OffsetBase) -> String {
    match base {
        OffsetBase::Hex => format!("{v:X}"),
        OffsetBase::Decimal => format!("{v}"),
        OffsetBase::Octal => format!("{v:o}"),
    }
}

fn fmt_offset_case(v: Offset, base: OffsetBase, upper: bool) -> String {
    match base {
        OffsetBase::Hex => {
            if upper {
                format!("{v:X}")
            } else {
                format!("{v:x}")
            }
        }
        _ => fmt_offset(v, base),
    }
}

fn offset_width(len: Offset, base: OffsetBase) -> usize {
    fmt_offset(len, base).len().max(8)
}

#[derive(Clone)]
struct ViewOpts {
    bpr: usize,
    adapt: bool,
    byte_group: usize,
    show_hex: bool,
    show_text: bool,
    offset_base: OffsetBase,
    hex_upper: bool,
    charset: TextCharset,
    fmt: FmtColors,
    font_size: f64,
    font_family: String,
    font_face: Option<cairo::FontFace>,
}

// ------------------------------------------------------------------ editor

#[derive(Clone, Copy, PartialEq)]
enum Column {
    Hex,
    Text,
}

#[derive(Clone, Copy)]
struct FmtColors {
    offset: Rgb,
    data: Rgb,
    odd: Rgb,
    modified: Rgb,
    sel_bg: Rgb,
    sel_fg: Rgb,
    bg_offset: (f64, f64, f64, f64),
    bg_data: (f64, f64, f64, f64),
    bg_odd: (f64, f64, f64, f64),
    bg_modified: (f64, f64, f64, f64),
    offset_bold: bool,
    data_bold: bool,
    odd_bold: bool,
    modified_bold: bool,
    offset_italic: bool,
    data_italic: bool,
    odd_italic: bool,
    modified_italic: bool,
    offset_underline: bool,
    data_underline: bool,
    odd_underline: bool,
    modified_underline: bool,
}

fn rgba4(c: [u8; 4]) -> (f64, f64, f64, f64) {
    (
        c[0] as f64 / 255.0,
        c[1] as f64 / 255.0,
        c[2] as f64 / 255.0,
        c[3] as f64 / 255.0,
    )
}

fn rgba(c: [u8; 4]) -> Rgb {
    (c[0] as f64 / 255.0, c[1] as f64 / 255.0, c[2] as f64 / 255.0)
}

#[derive(Clone, Copy, Default)]
struct Metrics {
    cw: f64,
    row_h: f64,
    header_h: f64,
    oy: f64,
    hex_x0: f64,
    text_x0: f64,
    bpr: u64,
    rows: u64,
    group: usize,
    show_hex: bool,
    show_text: bool,
    hscroll: u64,
    vis: u64,
    sb_rect: Rect,
}

struct Editor {
    /// Unique per-tab identity (stable across index shifts on
    /// close): lets the app notice active-document changes
    /// (checksum pane invalidation) on every activation path.
    id: u64,
    doc: HexDocument,
    caret: u64,
    slot: u8,
    text_col: bool,
    insert_mode: bool,
    anchor: Option<u64>,
    /// RAM view: defined-section starts the user has folded
    /// (header row only; all sections expanded by default).
    collapsed_sections: Vec<u64>,
    scroll_row: u64,
    hscroll_bytes: i64,
    readonly: bool,
    bookmarks: [Option<u64>; 10],
    /// Binary template loaded for this document (Results >
    /// Template pane); snapshot flagged stale on edits. Its
    /// collapsed set hides descendants in the template pane.
    template: Option<template_pane::TemplateState>,
    metrics: Metrics,
}

impl Editor {
    fn new(doc: HexDocument) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            doc,
            caret: 0,
            slot: 0,
            text_col: false,
            insert_mode: false,
            anchor: None,
            collapsed_sections: Vec::new(),
            scroll_row: 0,
            hscroll_bytes: 0,
            readonly: false,
            bookmarks: [None; 10],
            template: None,
            metrics: Metrics {
                cw: 8.5,
                row_h: 20.0,
                header_h: 24.0,
                bpr: BPR_DEFAULT,
                rows: 20,
                group: 1,
                show_hex: true,
                show_text: true,
                ..Default::default()
            },
        }
    }

    fn title(&self) -> String {
        let mut t = if let Some((pid, name)) = self.doc.ram_info() {
            format!("{name} ({pid})")
        } else {
            match self.doc.path().and_then(|p| p.file_name()) {
                Some(n) => n.to_string_lossy().into_owned(),
                None => "Untitled".to_string(),
            }
        };
        if self.readonly {
            t.push_str(" (read-only)");
        }
        if self.doc.is_modified() {
            t.push('*');
        }
        t
    }

    /// Window-menu label: HxD lists the full path for file-backed docs
    /// (tab labels stay basename-only via `title()`).
    fn menu_title(&self) -> String {
        match self.doc.path() {
            Some(p) => p.display().to_string(),
            None => self.title(),
        }
    }

    fn len(&self) -> u64 {
        self.doc.len()
    }

    fn caret_g(&self) -> u64 {
        self.caret * 2 + self.slot as u64
    }

    fn set_caret_g(&mut self, g: u64) {
        let g = g.min(self.len() * 2);
        self.caret = g / 2;
        self.slot = (g % 2) as u8;
    }

    fn selection(&self) -> Option<(u64, u64)> {
        let a = self.anchor?;
        let c = self.caret_g();
        if a == c {
            None
        } else {
            Some((a.min(c), a.max(c)))
        }
    }

    fn selection_bytes(&self) -> Option<(u64, u64)> {
        let (lo, hi) = self.selection()?;
        Some((lo / 2, ((hi + 1) / 2).min(self.len())))
    }

    /// Display-row helpers for RAM folding (collapsed undefined
    /// runs are single header rows; expanded ones show data rows).
    fn disp_row_of(&self, off: u64) -> u64 {
        let bpr = self.metrics.bpr.max(1);
        if self.doc.is_ram() {
            self.doc.offset_display_row_exp(bpr, off, &self.collapsed_sections)
        } else {
            off / bpr
        }
    }

    fn va_row_start(&self, disp_row: u64) -> u64 {
        let bpr = self.metrics.bpr.max(1);
        if self.doc.is_ram() {
            self.doc
                .display_row_offset_exp(bpr, disp_row, &self.collapsed_sections)
                .unwrap_or(self.len())
        } else {
            disp_row * bpr
        }
    }

    fn disp_total_rows(&self) -> u64 {
        let bpr = self.metrics.bpr.max(1);
        if self.doc.is_ram() {
            self.doc.display_row_count_exp(bpr, &self.collapsed_sections)
        } else if self.len() == 0 {
            1
        } else {
            self.len().div_ceil(bpr)
        }
    }

    fn is_header_row(&self, disp_row: u64) -> bool {
        let bpr = self.metrics.bpr.max(1);
        self.doc.is_ram()
            && self
                .doc
                .display_row_is_header_exp(bpr, disp_row, &self.collapsed_sections)
    }

    fn section_expanded(&self, run_start: u64) -> bool {
        !self.collapsed_sections.contains(&run_start)
    }

    /// True for bytes inside an undefined run (unmapped VA is
    /// never shown or walked by arrow movement).
    fn ram_skipped(&self, pos: u64) -> bool {
        self.doc.is_undefined(pos)
    }

    /// Toggle one mapped section folded/unfolded (`pos` anywhere
    /// inside the section). Returns true when toggled.
    fn toggle_section_at(&mut self, pos: u64) -> bool {
        let Some((s, _)) = self.doc.defined_range_at(pos) else {
            return false;
        };
        if let Some(i) = self.collapsed_sections.iter().position(|&g| g == s) {
            self.collapsed_sections.remove(i);
        } else {
            self.collapsed_sections.push(s);
            self.collapsed_sections.sort_unstable();
        }
        let total = self.disp_total_rows();
        let max_scroll = total.saturating_sub(self.metrics.rows.max(1));
        if self.scroll_row > max_scroll {
            self.scroll_row = max_scroll;
        }
        self.ensure_visible();
        true
    }

    /// Click test for a folded header's fold button (boxed +/-
    /// in the 2-char gap before the hex column, HxD-style):
    /// run start when hit.
    fn header_toggle_at(&self, x: f64, y: f64) -> Option<u64> {
        let m = &self.metrics;
        if y < m.oy + m.header_h {
            return None;
        }
        let rowf = (y - m.oy - m.header_h) / m.row_h;
        if rowf < 0.0 {
            return None;
        }
        let row = self.scroll_row + rowf.floor() as u64;
        if !self.is_header_row(row) {
            return None;
        }
        let x0 = self.byte_hex_x(0);
        if x >= x0 - m.cw - 3.0 && x < x0 - 3.0 {
            Some(self.va_row_start(row))
        } else {
            None
        }
    }

    fn move_plain(&mut self, delta: i64) {
        if self.doc.is_ram() {
            if delta >= 0 {
                let mut t = self.caret + 1;
                while t < self.len() && self.ram_skipped(t) {
                    t += 1;
                }
                self.caret = t.min(self.len());
                self.slot = 0;
            } else if self.slot == 1 && delta == -1 {
                self.slot = 0;
            } else {
                let mut t = self.caret;
                while t > 0 {
                    t -= 1;
                    if !self.ram_skipped(t) {
                        break;
                    }
                }
                self.caret = t;
                self.slot = 0;
            }
            self.anchor = None;
            return;
        }
        if delta >= 0 {
            self.caret = (self.caret as i64 + delta).clamp(0, self.len() as i64) as u64;
            self.slot = 0;
        } else if self.slot == 1 && delta == -1 {
            self.slot = 0;
        } else {
            self.caret = (self.caret as i64 + delta).max(0) as u64;
            self.slot = 0;
        }
        self.anchor = None;
    }

    fn move_slot(&mut self, delta: i64, extend: bool) {
        if self.doc.is_ram() {
            if extend && self.anchor.is_none() {
                self.anchor = Some(self.caret_g());
            }
            if !extend {
                self.anchor = None;
            }
            let len2 = (self.len() * 2) as i64;
            let mut g = (self.caret_g() as i64 + delta).clamp(0, len2);
            let step = delta.signum();
            while g > 0 && g < len2 && self.ram_skipped((g / 2) as u64) {
                g += step;
            }
            self.set_caret_g(g as u64);
            if extend && self.anchor == Some(self.caret_g()) {
                self.anchor = None;
            }
            return;
        }
        if extend && self.anchor.is_none() {
            self.anchor = Some(self.caret_g());
        }
        if !extend {
            self.anchor = None;
        }
        let g = (self.caret_g() as i64 + delta).clamp(0, (self.len() * 2) as i64);
        self.set_caret_g(g as u64);
        if extend && self.anchor == Some(self.caret_g()) {
            self.anchor = None;
        }
    }

    fn move_byte_abs(&mut self, byte: u64, slot: u8, extend: bool) {
        if extend && self.anchor.is_none() {
            self.anchor = Some(self.caret_g());
        }
        if !extend {
            self.anchor = None;
        }
        self.caret = byte.min(self.len());
        self.slot = if self.caret >= self.len() { 0 } else { slot };
        if extend && self.anchor == Some(self.caret_g()) {
            self.anchor = None;
        }
    }

    /// Move caret to `off` and centre its row in the viewport
    /// (canon Go-to behaviour), clamped to the scroll range.
    fn move_to_centered(&mut self, off: u64) {
        self.caret = off.min(self.len());
        self.slot = 0;
        self.anchor = None;
        let vis = self.metrics.rows.max(1);
        let row = self.disp_row_of(self.caret);
        let total = self.disp_total_rows().max(1);
        let max_scroll = total.saturating_sub(vis);
        self.scroll_row = row.saturating_sub(vis / 2).min(max_scroll);
    }

    fn ensure_visible(&mut self) {
        let row = self.disp_row_of(self.caret);
        let rows = self.metrics.rows.max(1);
        if row < self.scroll_row {
            self.scroll_row = row;
        } else if row >= self.scroll_row + rows {
            self.scroll_row = row + 1 - rows;
        }
    }

    fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.selection_bytes() else {
            return false;
        };
        if end <= start {
            self.anchor = None;
            return false;
        }
        let _ = self.doc.delete(start, end - start);
        self.caret = start;
        self.slot = 0;
        self.anchor = None;
        true
    }

    fn type_hex_digit(&mut self, d: u8) {
        self.anchor = None;
        if self.caret >= self.len() {
            if self.slot == 0 {
                self.doc.set_edit_hint(self.caret, 1);
                let _ = self.doc.insert(self.caret, &[d << 4]);
                self.slot = 1;
            }
            return;
        }
        let Ok(Some(b)) = self.doc.byte_at(self.caret) else {
            return;
        };
        if self.insert_mode && self.slot == 0 {
            self.doc.set_edit_hint(self.caret, 1);
            let _ = self.doc.insert(self.caret, &[d << 4]);
            self.slot = 1;
            return;
        }
        // Undo of a nibble write restores the caret between nibbles.
        self.doc.set_edit_hint(self.caret, 1);
        if self.slot == 0 {
            let _ = self.doc.overwrite(self.caret, &[(d << 4) | (b & 0x0F)]);
            self.slot = 1;
        } else {
            let _ = self.doc.overwrite(self.caret, &[(b & 0xF0) | d]);
            self.caret += 1;
            self.slot = 0;
        }
    }

    fn type_text_char(&mut self, c: char, charset: TextCharset) {
        self.anchor = None;
        let Some(b) = encode_char(c, charset) else {
            return;
        };
        if self.caret >= self.len() {
            if self.insert_mode {
                let _ = self.doc.insert(self.caret, &[b]);
                self.caret += 1;
                self.slot = 0;
            }
            return;
        }
        if self.insert_mode {
            let _ = self.doc.insert(self.caret, &[b]);
            self.caret += 1;
            self.slot = 0;
        } else {
            let _ = self.doc.overwrite(self.caret, &[b]);
            self.caret += 1;
            self.slot = 0;
        }
    }

    /// Screen position of the caret (for Shift+F10 context menu).
    fn caret_screen_pos(&self) -> Option<(f64, f64)> {
        let m = &self.metrics;
        let bpr = m.bpr.max(1);
        let row = self.disp_row_of(self.caret);
        if row < self.scroll_row || row >= self.scroll_row + m.rows {
            return None;
        }
        let idx = if self.doc.is_ram() {
            self.caret - self.va_row_start(row)
        } else {
            self.caret % bpr
        };
        let x = if self.text_col {
            self.byte_text_x(idx)
        } else {
            self.byte_hex_x(idx)
        };
        let y = m.oy + m.header_h + (row - self.scroll_row) as f64 * m.row_h;
        Some((x, y))
    }

    fn byte_hex_x(&self, i: u64) -> f64 {
        let m = &self.metrics;
        let gap = if m.group > 1 {
            (i / m.group as u64) as f64 * m.cw
        } else {
            0.0
        };
        m.hex_x0 + i as f64 * 3.0 * m.cw + gap
    }

    fn byte_text_x(&self, i: u64) -> f64 {
        self.metrics.text_x0 + i as f64 * self.metrics.cw
    }

    fn caret_at(&self, x: f64, y: f64) -> Option<(u64, u8, Column)> {
        let m = &self.metrics;
        if y < m.oy + m.header_h {
            return None;
        }
        let rowf = (y - m.oy - m.header_h) / m.row_h;
        if rowf < 0.0 {
            return None;
        }
        let row = self.scroll_row + rowf.floor() as u64;
        let row_start = self.va_row_start(row);
        let vis_count = if m.vis == 0 && m.hscroll == 0 { m.bpr } else { m.vis };
        if vis_count == 0 {
            return None;
        }
        // nearest nibble slot by center distance (handles group gaps)
        let mut best: Option<(f64, u64, u8, Column)> = None;
        for i in 0..vis_count {
            if m.show_hex {
                let bx = self.byte_hex_x(i);
                for slot in 0..2u8 {
                    let cx = bx + slot as f64 * m.cw + m.cw / 2.0;
                    let d = (x - cx).abs();
                    if best.is_none_or(|(bd, _, _, _)| d < bd) {
                        best = Some((d, row_start + m.hscroll + i, slot, Column::Hex));
                    }
                }
            }
            if m.show_text {
                let tx = self.byte_text_x(i);
                for slot in 0..2u8 {
                    let cx = tx + slot as f64 * m.cw / 2.0 + if slot == 0 { m.cw * 0.25 } else { m.cw * 0.75 };
                    let d = (x - cx).abs();
                    if best.is_none_or(|(bd, _, _, _)| d < bd) {
                        best = Some((d, row_start + m.hscroll + i, slot, Column::Text));
                    }
                }
            }
        }
        let (_, byte, slot, col) = best?;
        // only accept clicks in the column areas (not header/gaps far away)
        let in_hex = m.show_hex && x >= m.hex_x0 - m.cw && x <= self.byte_hex_x(vis_count - 1) + 3.0 * m.cw;
        let in_text = m.show_text && x >= m.text_x0 - m.cw && x <= self.byte_text_x(vis_count - 1) + 2.0 * m.cw;
        if !in_hex && !in_text {
            return None;
        }
        let byte = byte.min(self.len());
        // Text column: caret always at the char start (canon
        // pos_to_offset returns nibble 0 for text hits).
        let slot = if col == Column::Text || byte >= self.len() { 0 } else { slot };
        Some((byte, slot, col))
    }

    fn draw(
        &mut self,
        ctx: &cairo::Context,
        area: Rect,
        opts: &ViewOpts,
        show_caret: bool,
        blink_on: bool,
        highlight: Option<(u64, u64)>,
        diff: Option<(&[u64], Option<u64>)>,
    ) {
        let family: &str = if opts.font_family.is_empty() {
            "Monospace"
        } else {
            &opts.font_family
        };
        ctx.set_font_size(opts.font_size);
        if let Some(face) = &opts.font_face {
            ctx.set_font_face(face);
        } else {
            ctx.select_font_face(family, cairo::FontSlant::Normal, cairo::FontWeight::Normal);
        }
        let cw = ctx.text_extents("0").map(|e| e.x_advance()).unwrap_or(8.5);
        let font_h = ctx.font_extents().map(|e| e.height()).unwrap_or(17.0);
        let row_h = font_h * 1.35;
        let header_h = row_h * 1.25;
        let digits = offset_width(self.len(), opts.offset_base);
        let pad = 10.0;
        // bytes-per-row (adapt-to-width formula)
        let hex_pitch_unit = |show_hex: bool, show_text: bool, group: usize| -> f64 {
            (if show_hex { 3.0 } else { 0.0 })
                + (if show_text { 1.0 } else { 0.0 })
                + (if show_hex && group > 1 { 1.0 / group as f64 } else { 0.0 })
        };
        let per_byte = hex_pitch_unit(opts.show_hex, opts.show_text, opts.byte_group);
        let off_w = digits as f64 * cw;
        let gap = if opts.show_hex && opts.show_text { cw } else { 0.0 };
        let bpr: u64 = if opts.adapt {
            // Overhead fitted to live HxD probes (see Win32
            // effective_bpr): 2cw gutter + offset + 2cw gap +
            // hex/text gap + 24px scrollbar/margins.
            let avail_chars = (area.w - 2.0 * cw - off_w - 2.0 * cw - gap - 24.0).max(per_byte * cw);
            ((avail_chars / (per_byte * cw)).floor() as usize).clamp(1, 4096) as u64
        } else {
            opts.bpr.max(1) as u64
        };
        let hex_x0 = area.x + pad + off_w + 2.0 * cw;
        let hex_width = bpr as f64 * 3.0 * cw
            + if opts.byte_group > 1 {
                ((bpr - 1) / opts.byte_group as u64) as f64 * cw
            } else {
                0.0
            };
        let text_x0 = hex_x0 + hex_width + 2.0 * cw;
        let rows = (((area.h - header_h) / row_h).floor() as i64).max(1) as u64;
        self.hscroll_bytes = self.hscroll_bytes.clamp(0, bpr as i64);
        let hs = self.hscroll_bytes as u64;
        let vis = bpr - hs;
        self.metrics = Metrics {
            cw,
            row_h,
            header_h,
            oy: area.y,
            hex_x0: if opts.show_text && !opts.show_hex { area.x + pad + off_w + 2.0 * cw } else { hex_x0 },
            text_x0: if !opts.show_hex { hex_x0 } else { text_x0 },
            bpr,
            rows,
            group: opts.byte_group,
            show_hex: opts.show_hex,
            show_text: opts.show_text,
            hscroll: hs,
            vis,
            sb_rect: Rect::new(
                area.right() - 14.0,
                area.y + header_h,
                14.0,
                (area.h - header_h).max(0.0),
            ),
        };

        // Background only inside our area (menu/toolbar/tabs are
        // painted before us and must not be erased).
        ctx.set_source_rgb(252.0 / 255.0, 252.0 / 255.0, 252.0 / 255.0);
        ctx.rectangle(area.x, area.y, area.w, area.h);
        let _ = ctx.fill();

        // header (+ per-element offset background, canon)
        if opts.fmt.bg_offset.3 > 0.0 {
            let c = opts.fmt.bg_offset;
            ctx.set_source_rgba(c.0, c.1, c.2, c.3);
            ctx.rectangle(area.x, area.y, area.w, header_h);
            let _ = ctx.fill();
        }
        let hy = area.y + header_h * 0.72;
        let cols: Rgb = opts.fmt.offset;
        let base_letter = match opts.offset_base {
            OffsetBase::Hex => "h",
            OffsetBase::Decimal => "d",
            OffsetBase::Octal => "o",
        };
        draw_str(ctx, area.x + pad, hy, &format!("Offset({base_letter})"), cols, opts.font_size, family, opts.font_face.as_ref(), opts.fmt.offset_bold, opts.fmt.offset_italic, opts.fmt.offset_underline);
        if opts.show_hex {
            for i in 0..bpr {
                if i % opts.byte_group.max(1) as u64 != 0 {
                    continue;
                }
                let lbl = if opts.hex_upper {
                    format!("{i:02X}")
                } else {
                    format!("{i:02x}")
                };
                draw_str(ctx, self.byte_hex_x(i), hy, &lbl, cols, opts.font_size, family, opts.font_face.as_ref(), opts.fmt.offset_bold, opts.fmt.offset_italic, opts.fmt.offset_underline);
            }
        }
        if opts.show_text {
            draw_str(ctx, self.byte_text_x(0), hy, "Decoded text", cols, opts.font_size, family, opts.font_face.as_ref(), opts.fmt.offset_bold, opts.fmt.offset_italic, opts.fmt.offset_underline);
        }
        ctx.set_source_rgb(212.0 / 255.0, 215.0 / 255.0, 218.0 / 255.0);
        ctx.set_line_width(1.0);
        ctx.move_to(area.x, area.y + header_h);
        ctx.line_to(area.right(), area.y + header_h);
        let _ = ctx.stroke();

        let sel = self.selection();
        let mut cur_hex: Option<(f64, f64)> = None;
        let mut cur_text: Option<(f64, f64)> = None;
        for r in 0..rows {
            let row_idx = self.scroll_row + r;
            let row_start = if self.doc.is_ram() {
                match self
                    .doc
                    .display_row_offset_exp(bpr, row_idx, &self.collapsed_sections)
                {
                    Some(va) => va,
                    None => break,
                }
            } else {
                row_idx * bpr
            };
            if row_start > self.len() {
                break;
            }
            let y_top = area.y + header_h + r as f64 * row_h;
            let baseline = y_top + row_h * 0.78;
            if opts.fmt.bg_offset.3 > 0.0 {
                let c = opts.fmt.bg_offset;
                ctx.set_source_rgba(c.0, c.1, c.2, c.3);
                ctx.rectangle(area.x, y_top, self.metrics.hex_x0 - area.x, row_h);
                let _ = ctx.fill();
            }
            let off_text = format!("{:0>width$}", fmt_offset_case(row_start, opts.offset_base, opts.hex_upper), width = digits);
            draw_str(ctx, area.x + pad, baseline, &off_text, cols, opts.font_size, family, opts.font_face.as_ref(), opts.fmt.offset_bold, opts.fmt.offset_italic, opts.fmt.offset_underline);
            // Orange gutter marker on rows starting at a bookmark.
            if self.bookmarks.iter().any(|b| *b == Some(row_start)) {
                ctx.set_source_rgb(1.0, 0.55, 0.0);
                ctx.move_to(area.x + 1.0, y_top + 4.0);
                ctx.line_to(area.x + 1.0, y_top + row_h - 4.0);
                ctx.line_to(area.x + 8.0, y_top + row_h / 2.0);
                ctx.close_path();
                let _ = ctx.fill();
            }
            let vis_start = row_start + hs;
            // Diff-row gutter tick (compare mode): red bar in the
            // marker column for rows containing a differing byte.
            if let Some((ds, _)) = diff {
                let first = ds.partition_point(|&d| d < vis_start);
                if first < ds.len() && ds[first] < vis_start + vis {
                    ctx.set_source_rgb(198.0 / 255.0, 40.0 / 255.0, 40.0 / 255.0);
                    ctx.rectangle(area.x + 1.0, y_top + 2.0, 3.0, row_h - 4.0);
                    let _ = ctx.fill();
                }
            }
            // Mapped-section header row (RAM): one "<start> - <end>"
            // row per mapped section, with the fold button (boxed
            // +/-, in the gap before the hex
            // column) as the fold/unfold click target. Unmapped VA
            // never appears; an expanded section's data rows follow.
            if self.is_header_row(row_idx) {
                let (gs, gl) = self
                    .doc
                    .defined_range_at(row_start)
                    .unwrap_or((row_start, 0));
                // Fold button in the gap before the hex column
                // (right cell, nudged 3px left).
                let bx = self.byte_hex_x(0) - cw - 3.0;
                ctx.set_source_rgb(cols.0, cols.1, cols.2);
                ctx.set_line_width(1.0);
                ctx.rectangle(bx, y_top + 3.0, cw, row_h - 6.0);
                let _ = ctx.stroke();
                draw_str(
                    ctx,
                    bx,
                    baseline,
                    if self.section_expanded(gs) { "-" } else { "+" },
                    cols,
                    opts.font_size,
                    family,
                    opts.font_face.as_ref(),
                    opts.fmt.offset_bold,
                    opts.fmt.offset_italic,
                    opts.fmt.offset_underline,
                );
                let label = format!(
                    "{} - {}",
                    fmt_offset_case(row_start, opts.offset_base, opts.hex_upper),
                    fmt_offset_case((gs + gl).saturating_sub(1), opts.offset_base, opts.hex_upper)
                );
                draw_str(
                    ctx,
                    self.byte_hex_x(0),
                    baseline,
                    &label,
                    cols,
                    opts.font_size,
                    family,
                    opts.font_face.as_ref(),
                    opts.fmt.offset_bold,
                    opts.fmt.offset_italic,
                    opts.fmt.offset_underline,
                );
                if self.caret == row_start {
                    cur_hex = Some((self.byte_hex_x(0), y_top));
                    cur_text = Some((self.byte_text_x(0), y_top));
                }
                continue;
            }
            let infos = if vis > 0 && vis_start <= self.len() {
                self.doc.read_range_info(vis_start, vis).unwrap_or_default()
            } else {
                Vec::new()
            };
            for (i, info) in infos.iter().enumerate() {
                let byte = vis_start + i as u64;
                let g = byte * 2;
                let selected = sel.is_some_and(|(lo, hi)| g < hi && g + 2 > lo);
                let bx = self.byte_hex_x(i as u64);
                let tx = self.byte_text_x(i as u64);
                let (is_diff, is_cur) = match diff {
                    Some((ds, cur)) => (ds.binary_search(&byte).is_ok(), cur == Some(byte)),
                    None => (false, false),
                };
                if is_cur {
                    cur_hex = Some((bx, y_top));
                    cur_text = Some((tx, y_top));
                }
                // Per-element background (under the selection
                // colours), then selection fill (HxD model).
                let idle_sel: Rgb = (216.0 / 255.0, 222.0 / 255.0, 227.0 / 255.0);
                if !selected {
                    let cell_bg = if is_cur {
                        (198.0 / 255.0, 40.0 / 255.0, 40.0 / 255.0, 1.0)
                    } else if is_diff {
                        (1.0, 176.0 / 255.0, 0.0, 1.0)
                    } else if info.modified {
                        opts.fmt.bg_modified
                    } else if i % 2 == 1 {
                        opts.fmt.bg_odd
                    } else {
                        opts.fmt.bg_data
                    };
                    if cell_bg.3 > 0.0 {
                        ctx.set_source_rgba(cell_bg.0, cell_bg.1, cell_bg.2, cell_bg.3);
                        if opts.show_hex {
                            ctx.rectangle(bx, y_top, 2.0 * cw, row_h);
                            let _ = ctx.fill();
                        }
                        if opts.show_text {
                            ctx.rectangle(tx, y_top, cw, row_h);
                            let _ = ctx.fill();
                        }
                    }
                }
                if selected {
                    if opts.show_hex {
                        let c = if self.text_col { idle_sel } else { opts.fmt.sel_bg };
                        ctx.set_source_rgb(c.0, c.1, c.2);
                        ctx.rectangle(bx - 1.0, y_top + 2.0, 2.0 * cw + 1.0, row_h - 4.0);
                        let _ = ctx.fill();
                    }
                    if opts.show_text {
                        let c = if self.text_col { opts.fmt.sel_bg } else { idle_sel };
                        ctx.set_source_rgb(c.0, c.1, c.2);
                        ctx.rectangle(tx - 1.0, y_top + 2.0, cw + 1.0, row_h - 4.0);
                        let _ = ctx.fill();
                    }
                }
                let normal_col = |is_hex: bool| -> (Rgb, bool, bool, bool) {
                    if is_cur && !info.undefined {
                        ((1.0, 1.0, 1.0), true, false, false)
                    } else if is_diff && !info.undefined {
                        ((43.0 / 255.0, 24.0 / 255.0, 0.0), true, false, false)
                    } else if info.modified {
                        (
                            opts.fmt.modified,
                            opts.fmt.modified_bold,
                            opts.fmt.modified_italic,
                            opts.fmt.modified_underline,
                        )
                    } else if info.undefined {
                        (
                            (140.0 / 255.0, 140.0 / 255.0, 140.0 / 255.0),
                            opts.fmt.data_bold,
                            opts.fmt.data_italic,
                            opts.fmt.data_underline,
                        )
                    } else if is_hex && i % 2 == 1 {
                        (
                            opts.fmt.odd,
                            opts.fmt.odd_bold,
                            opts.fmt.odd_italic,
                            opts.fmt.odd_underline,
                        )
                    } else {
                        (
                            opts.fmt.data,
                            opts.fmt.data_bold,
                            opts.fmt.data_italic,
                            opts.fmt.data_underline,
                        )
                    }
                };
                if opts.show_hex {
                    let hx = if info.undefined {
                        "--".to_string()
                    } else if opts.hex_upper {
                        format!("{:02X}", info.value)
                    } else {
                        format!("{:02x}", info.value)
                    };
                    let (base_col, bold, italic, underline) = normal_col(true);
                    let col = if selected && !self.text_col {
                        opts.fmt.sel_fg
                    } else {
                        base_col
                    };
                    draw_str(ctx, bx, baseline, &hx, col, opts.font_size, family, opts.font_face.as_ref(), bold, italic, underline);
                }
                if opts.show_text {
                    let ch = if info.undefined {
                        '?'
                    } else {
                        display_char(info.value, opts.charset)
                    };
                    let (base_col, bold, italic, underline) = normal_col(false);
                    let col = if selected && self.text_col {
                        opts.fmt.sel_fg
                    } else {
                        base_col
                    };
                    draw_str(ctx, tx, baseline, &ch.to_string(), col, opts.font_size, family, opts.font_face.as_ref(), bold, italic, underline);
                }
            }
        }

        // Inspector byte-range highlight: blue outline around the
        // selected row's bytes, segmented per row (both columns).
        if let Some((hstart, hlen)) = highlight {
            let hend = hstart + hlen;
            ctx.set_source_rgb(61.0 / 255.0, 174.0 / 255.0, 233.0 / 255.0);
            ctx.set_line_width(1.5);
            for r in 0..rows {
                let row_idx = self.scroll_row + r;
                let row_start = self.va_row_start(row_idx);
                let vis_start = row_start + hs;
                let row_end = vis_start + vis;
                if row_end <= hstart || vis_start >= hend || vis == 0 {
                    continue;
                }
                let y_top = area.y + header_h + r as f64 * row_h;
                let first = hstart.max(vis_start) - vis_start;
                let last = hend.min(row_end) - vis_start;
                if opts.show_hex {
                    let x0 = self.byte_hex_x(first) - 1.0;
                    let x1 = self.byte_hex_x(last - 1) + 2.0 * cw + 1.0;
                    ctx.rectangle(x0, y_top + 2.0, x1 - x0, row_h - 4.0);
                    let _ = ctx.stroke();
                }
                if opts.show_text {
                    let x0 = self.byte_text_x(first) - 1.0;
                    let x1 = self.byte_text_x(last - 1) + cw + 1.0;
                    ctx.rectangle(x0, y_top + 2.0, x1 - x0, row_h - 4.0);
                    let _ = ctx.stroke();
                }
            }
        }

        // caret (blinking bar; steady dashed ghost in the inactive
        // column). Hidden entirely while a dialog/text field owns
        // the keyboard (show_caret = false from the App).
        let caret_row = self.disp_row_of(self.caret);
        let caret_idx = self
            .caret
            .checked_sub(self.va_row_start(caret_row) + hs)
            .filter(|d| *d < vis);
        if show_caret
            && caret_row >= self.scroll_row
            && caret_row < self.scroll_row + rows
            && caret_idx.is_some()
        {
            let r = (caret_row - self.scroll_row) as f64;
            let y_top = area.y + header_h + r * row_h;
            let idx = caret_idx.unwrap();
            let hex_cx = self.byte_hex_x(idx) + self.slot as f64 * cw;
            let text_cx = self.byte_text_x(idx) + self.slot as f64 * (cw / 2.0);
            let (ax, gx, gw) = if self.text_col {
                (text_cx, self.byte_hex_x(idx), 2.0 * cw)
            } else {
                (hex_cx, self.byte_text_x(idx), cw)
            };
            if blink_on {
                ctx.set_source_rgb(0.0, 0.0, 0.0);
                ctx.set_line_width(1.5);
                ctx.move_to(ax - 0.75, y_top + 3.0);
                ctx.line_to(ax - 0.75, y_top + row_h - 3.0);
                let _ = ctx.stroke();
            }
            let ghost_visible = if self.text_col { opts.show_hex } else { opts.show_text };
            if ghost_visible {
                ctx.set_dash(&[3.0, 2.0], 0.0);
                ctx.set_line_width(1.0);
                ctx.rectangle(gx - 1.0, y_top + 2.0, gw + 1.0, row_h - 4.0);
                let _ = ctx.stroke();
                ctx.set_dash(&[], 0.0);
            }
        }

        // Current-diff frame (compare mode): heavy outline on the
        // jump-target cell so it stands apart from the other diffs.
        if diff.is_some() {
            ctx.set_source_rgb(120.0 / 255.0, 8.0 / 255.0, 0.0);
            ctx.set_line_width(2.0);
            if opts.show_hex {
                if let Some((hx, hy)) = cur_hex {
                    ctx.rectangle(hx - 1.0, hy + 1.0, 2.0 * cw + 2.0, row_h - 2.0);
                    let _ = ctx.stroke();
                }
            }
            if opts.show_text {
                if let Some((tx, ty)) = cur_text {
                    ctx.rectangle(tx - 1.0, ty + 1.0, cw + 2.0, row_h - 2.0);
                    let _ = ctx.stroke();
                }
            }
        }

        // Vertical scrollbar (14px track below the header).
        {
            let sb = self.metrics.sb_rect;
            if sb.h > 0.0 {
                fill_rounded_ctx(ctx, Rect::new(sb.x + 1.0, sb.y + 2.0, sb.w - 2.0, (sb.h - 4.0).max(0.0)), 4.0, (233.0 / 255.0, 238.0 / 255.0, 241.0 / 255.0));
                let total_rows = self.disp_total_rows();
                let max_scroll = total_rows.saturating_sub(rows);
                let thumb_h = if total_rows > 0 {
                    ((rows as f64 / total_rows as f64) * sb.h).clamp(20.0, sb.h)
                } else {
                    sb.h
                };
                let thumb_y = if max_scroll > 0 {
                    sb.y + (self.scroll_row as f64 / max_scroll as f64) * (sb.h - thumb_h)
                } else {
                    sb.y
                };
                if thumb_h < sb.h - 2.0 {
                    fill_rounded_ctx(ctx, Rect::new(sb.x + 3.0, thumb_y + 1.0, sb.w - 6.0, thumb_h - 2.0), 4.0, (150.0 / 255.0, 156.0 / 255.0, 161.0 / 255.0));
                }
            }
        }
    }
}

fn rounded_path(ctx: &cairo::Context, r: Rect, radius: f64) {
    let rad = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
    let (x, y, w, h) = (r.x, r.y, r.w, r.h);
    ctx.new_path();
    ctx.move_to(x + rad, y);
    ctx.line_to(x + w - rad, y);
    ctx.arc(x + w - rad, y + rad, rad, -std::f64::consts::FRAC_PI_2, 0.0);
    ctx.line_to(x + w, y + h - rad);
    ctx.arc(x + w - rad, y + h - rad, rad, 0.0, std::f64::consts::FRAC_PI_2);
    ctx.line_to(x + rad, y + h);
    ctx.arc(x + rad, y + h - rad, rad, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    ctx.line_to(x, y + rad);
    ctx.arc(x + rad, y + rad, rad, std::f64::consts::PI, std::f64::consts::TAU * 0.75); // 3PI/2 = top point (see ui.rs rrect_path)
    ctx.close_path();
}

fn fill_rounded_ctx(ctx: &cairo::Context, r: Rect, radius: f64, rgb: (f64, f64, f64)) {
    ctx.set_source_rgb(rgb.0, rgb.1, rgb.2);
    rounded_path(ctx, r, radius);
    let _ = ctx.fill();
}

fn draw_focus_outline(ctx: &cairo::Context, r: Rect, color: (f64, f64, f64)) {
    ctx.set_source_rgb(color.0, color.1, color.2);
    ctx.set_line_width(2.0);
    rounded_path(ctx, r.inset(1.0), 6.0);
    let _ = ctx.stroke();
}

fn draw_str(
    ctx: &cairo::Context,
    x: f64,
    baseline: f64,
    s: &str,
    rgb: (f64, f64, f64),
    size: f64,
    family: &str,
    face: Option<&cairo::FontFace>,
    bold: bool,
    italic: bool,
    underline: bool,
) {
    ctx.set_font_size(size);
    if let Some(f) = face {
        ctx.set_font_face(f);
    } else {
        ctx.select_font_face(
            family,
            if italic {
                cairo::FontSlant::Italic
            } else {
                cairo::FontSlant::Normal
            },
            if bold {
                cairo::FontWeight::Bold
            } else {
                cairo::FontWeight::Normal
            },
        );
    }
    ctx.set_source_rgb(rgb.0, rgb.1, rgb.2);
    let width = ctx.text_extents(s).map(|e| e.x_advance()).unwrap_or(0.0);
    ctx.move_to(x, baseline);
    let _ = ctx.show_text(s);
    if underline && width > 0.0 {
        ctx.set_line_width(1.0);
        ctx.move_to(x, baseline + 2.0);
        ctx.line_to(x + width, baseline + 2.0);
        let _ = ctx.stroke();
    }
}

// ---------------------------------------------------------------- actions

#[derive(Clone)]
enum PendingOp {
    DeleteRange(u64, u64),
    InsertTyped { pos: u64, byte: u8 },
    InsertBytesAt(u64, Vec<u8>),
    PasteInsert(Vec<u8>),
    PasteOverwrite(Vec<u8>),
    ReplaceOne {
        off: u64,
        old_len: u64,
        replacement: Vec<u8>,
    },
    InspectorReplace {
        off: u64,
        old_len: u64,
        replacement: Vec<u8>,
    },
    InsertRepeated {
        start: u64,
        delete_end: Option<u64>,
        data: Vec<u8>,
    },
    // Typing over a selection: delete it and type one char/digit,
    // one undo group (HxD behaviour).
    TypeOverSelection {
        start: u64,
        end: u64,
        hex_digit: Option<u8>,
        text_byte: Option<u8>,
    },
}

#[derive(Clone)]
enum ConfirmKind {
    SizeChange(PendingOp),
    CloseTab(usize),
    RamSave { close_idx: Option<usize> },
    Quit,
    CloseAll,
    PromptReplace {
        off: u64,
        old_len: u64,
        replacement: Vec<u8>,
        find: Box<FindState>,
    },
    PromptReplaceSize {
        off: u64,
        old_len: u64,
        replacement: Vec<u8>,
        find: Box<FindState>,
        continue_prompt: bool,
    },
    PromptReplaceAllSize {
        batch: Vec<(u64, u64, Vec<u8>)>,
    },
    TemplateLoad {
        path: PathBuf,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum FindTab {
    Text,
    Hex,
    Integer,
    Float,
}

#[derive(Clone, Copy, PartialEq)]
enum FindDir {
    Forward,
    Backward,
    All,
}

#[derive(Clone)]
struct FindState {
    tab: FindTab,
    text: String,
    hex: String,
    int_text: String,
    float_text: String,
    float_kind: hhd_core::search::FloatKind,
    int_bits: Option<u32>,
    endian: Endian,
    case_insensitive: bool,
    utf16le: bool,
    direction: FindDir,
    // replace fields
    replace_text: String,
    replace_hex: String,
    prompt_on_replace: bool,
}

impl Default for FindState {
    fn default() -> Self {
        Self {
            tab: FindTab::Text,
            text: String::new(),
            hex: String::new(),
            int_text: String::new(),
            float_text: String::new(),
            float_kind: hhd_core::search::FloatKind::F32,
            int_bits: None,
            endian: Endian::Little,
            case_insensitive: true,
            utf16le: false,
            direction: FindDir::Forward,
            replace_text: String::new(),
            replace_hex: String::new(),
            prompt_on_replace: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum GotoRel {
    Begin,
    Current,
    End,
}

#[derive(Clone, PartialEq)]
struct CustomChecksumParams {
    result_bits: u32,
    addend_bits: u32,
    big_endian: bool,
}

impl Default for CustomChecksumParams {
    fn default() -> Self {
        Self { result_bits: 64, addend_bits: 8, big_endian: true }
    }
}

#[derive(Clone, PartialEq)]
struct CustomCrcParams {
    width: u32,
    poly: u32,
    init: u32,
    refin: bool,
    refout: bool,
    xorout: u32,
}

impl Default for CustomCrcParams {
    fn default() -> Self {
        Self { width: 32, poly: 0, init: 0, refin: false, refout: false, xorout: 0 }
    }
}

fn custom_checksum_algo(p: &CustomChecksumParams) -> hhd_core::checksum::ChecksumAlgo {
    hhd_core::checksum::ChecksumAlgo::Custom {
        result_bits: p.result_bits,
        addend_bits: p.addend_bits,
        big_endian: p.big_endian,
    }
}

fn custom_crc_algo(p: &CustomCrcParams) -> hhd_core::checksum::ChecksumAlgo {
    hhd_core::checksum::ChecksumAlgo::CustomCrc {
        width: p.width,
        poly: p.poly,
        init: p.init,
        refin: p.refin,
        refout: p.refout,
        xorout: p.xorout,
    }
}

/// Session-persistent Generate-dialog state (mirrors hhd-win32).
#[derive(Clone, PartialEq)]
struct GenerateState {
    algo_sel: Option<usize>,
    compare_checked: bool,
    compare_text: String,
    custom_checksum: CustomChecksumParams,
    custom_crc: CustomCrcParams,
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

/// One displayed Generate-checksums result row.
#[derive(Clone)]
struct ChecksumRow {
    algo_label: String,
    value: String,
    usage: String,
    expected: Option<String>,
}

fn crc_mask(width: u32) -> u32 {
    if width >= 32 { u32::MAX } else { (1u32 << width) - 1 }
}

fn clamp_hex_field(s: &mut String, max: u32) {
    if let Ok(v) = u64::from_str_radix(s.trim(), 16) {
        if v > max as u64 {
            *s = format!("{max:X}");
        }
    }
}

fn parse_hex_clamped(text: &str, max: u32) -> u32 {
    let t = text.trim();
    if t.is_empty() {
        return 0;
    }
    match u64::from_str_radix(t, 16) {
        Ok(v) => v.min(max as u64) as u32,
        Err(_) => 0,
    }
}

enum Dialog {
    Goto {
        input: String,
        base: OffsetBase,
        relative: GotoRel,
        error: String,
    },
    SelectBlock {
        start: String,
        end: String,
        use_length: bool,
        base: OffsetBase,
        error: String,
    },
    Fill {
        passes: Vec<WipePass>,
        selected: Option<usize>,
        random: bool,
        hex: String,
        lo: String,
        hi: String,
        error: String,
    },
    InsertBytes {
        pattern: String,
        count: String,
        error: String,
    },
    Confirm {
        message: String,
        buttons: Vec<String>,
        dont_ask: bool,
    },
    About,
    Error {
        text: String,
    },
    Warning {
        text: String,
    },
    Info {
        text: String,
    },
    BytesPerRow {
        input: String,
    },
    Options {
        draft: WSettings,
        page: usize,
        scroll: f64,
        intel_bpl: String,
        srecord_bpl: String,
        c_chars: String,
        c_bytes: String,
        font_size_text: String,
        bpr_text: String,
        fmt_texts: [String; 6],
        fmt_bg_texts: [String; 4],
        renames: Vec<String>,
    },
    Find {
        state: FindState,
        error: bool,
        status: String,
    },
    Replace {
        state: FindState,
        error: bool,
        status: String,
    },

    Compare {
        src1: String,
        src2: String,
        vertical: bool,
        scope_all: bool,
    },
    Split {
        src: String,
        base: String,
        numbered: bool,
        preset: usize,
        custom: String,
        unit: usize,
    },
    Concat {
        files: Vec<PathBuf>,
        selected: Option<usize>,
        output: String,
        scroll: f64,
    },
    Wipe {
        files: Vec<PathBuf>,
        passes: Vec<WipePass>,
        selected: Option<usize>,
        random: bool,
        hex: String,
        lo: String,
        hi: String,
        error: String,
    },
    ShredderConfirm {
        files: Vec<PathBuf>,
        passes: Vec<WipePass>,
        selected: Option<usize>,
        random: bool,
        hex: String,
        lo: String,
        hi: String,
    },
    GenerateChecksums {
        sel: Option<usize>,
        scroll: f64,
        scope_selected: bool,
        compare: bool,
        compare_text: String,
    },
    RamOpen {
        processes: Vec<(u32, String)>,
        selected: usize,
        hide_unreadable: bool,
        scroll: f64,
        prefix: String,
        filter: String,
    },
    /// Section-selective mapping step after the process picker.
    RamSections {
        pid: u32,
        name: String,
        regions: Vec<hhd_core::process::ProcessRegion>,
        checked: Vec<bool>,
        cursor: usize,
        scroll: f64,
    },
    MemorySections {
        regions: Vec<hhd_core::process::ProcessRegion>,
        selected: usize,
        scroll: f64,
    },
    CustomChecksum {
        result_bits: u32,
        addend_bits: u32,
        big_endian: bool,
    },
    CustomCrc {
        width: u32,
        poly: String,
        init: String,
        xorout: String,
        refin: bool,
        refout: bool,
    },
}

const DISK_RAM_TEXT: &str = "The disk editor is not part of this frontend (out of scope). File and RAM editing are fully supported.";
const TILE_TEXT: &str = "Tiling document windows is not supported by this frontend yet (tabs are used instead).";

#[derive(Clone)]
enum Action {
    New,
    Open,
    OpenRecent(usize),
    OpenRamPicker,
    MemorySections,
    CloseTab(usize),
    Save,
    SaveAs,
    SaveAll,
    CloseAll,
    SaveSelection,
    ImportIntel,
    ImportSRecord,
    ImportEtl,
    ExportIntel,
    ExportSRecord,
    ExportC,
    Quit,
    Undo,
    Redo,
    Cut,
    Copy,
    CopyAs(hhd_core::copyas::CopyAsFormat),
    PasteInsert,
    PasteOverwrite,
    DeleteSel,
    DeleteForward,
    InsertBytes,
    FillSelection,
    SelectBlock,
    SelectAll,
    CopyOffset,
    FindOpen,
    ReplaceOpen,
    FindNext,
    FindPrev,
    Goto,
    GotoOffset(u64),
    GenerateChecksums,
    CopyChecksum,
    DeleteChecksumRow,
    Statistics,
    LoadTemplate,
    CloseTemplate,
    CompareOpen,
    SplitOpen,
    ConcatOpen,
    ShredderOpen,
    Options,
    OptionsInspectorPage,
    About,
    Info(&'static str),
    BytesPerRowOpen,
    SwitchTab(usize),
    Refresh,
    ToggleInsertMode,
    EndCompare,
    SearchHitJump(u64, usize),
    ConfirmChoice(usize),
}

// -------------------------------------------------------------------- app

#[derive(Clone)]
struct CompareState {
    a: usize,
    b: usize,
    vertical: bool,
    diffs: Vec<u64>,
    idx: usize,
}

struct InspectorState {
    width: f64,
    selected: Option<usize>,
    endian: Endian,
    hex_basis: bool,
    scroll: f64,
}

struct PoolData {
    file: File,
    pool: wl_shm_pool::WlShmPool,
    buffers: [wl_buffer::WlBuffer; 2],
    busy: [bool; 2],
    w: u32,
    h: u32,
    gen: usize,
}

struct Kbd {
    state: State,
    ctrl_mask: u32,
    shift_mask: u32,
    alt_mask: u32,
}

// ---- right-click context menus (editor + inspector) ----

#[derive(Clone, Copy, PartialEq)]
enum CtxKind {
    Editor,
    Inspector,
    ChecksumRow,
}

#[derive(Clone, Copy)]
enum CtxAct {
    Undo,
    Cut,
    Copy,
    PasteInsert,
    PasteOverwrite,
    DeleteForward,
    Fill,
    SelectBlock,
    SelectAll,
    CopyOffset,
    Options,
    CopyChecksum,
    CopyChecksumDetails,
    DeleteChecksumRow,
}

#[derive(Clone)]
enum CtxItem {
    Sep,
    Act {
        label: &'static str,
        shortcut: &'static str,
        enabled: bool,
        act: CtxAct,
    },
}

#[derive(Clone)]
struct CtxMenu {
    kind: CtxKind,
    x: f64,
    y: f64,
    items: Vec<CtxItem>,
    /// Index into `items` of the keyboard/hover highlight
    /// (Act rows only).
    highlight: Option<usize>,
}

struct CursorDevice {
    pointer: wl_pointer::WlPointer,
    device: WpCursorShapeDeviceV1,
    enter_serial: u32,
    shape: Option<CursorShape>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CursorShape {
    Arrow,
    Text,
    Pointer,
    EwResize,
    NsResize,
    NwseResize,
    NeswResize,
}

/// CSD window-frame grab width (px): wider than Mutter's SSD
/// border so the invisible resize zone is findable by mouse.
const CSD_EDGE_W: f64 = 10.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum ToolFocus {
    Editor,
    Inspector,
    Results,
}

/// Keyboard focus implied by a pointer press at (x, y): the pane
/// under the pointer owns the keyboard until the next press (or Esc,
/// which returns to the editor). Hidden panes pass None; presses
/// outside every pane (menu bar, toolbar, title bar) return None so
/// the current focus is kept.
fn focus_for_press(
    x: f64,
    y: f64,
    editor: Rect,
    inspector: Option<Rect>,
    results: Option<Rect>,
) -> Option<ToolFocus> {
    if inspector.is_some_and(|r| r.contains(x, y)) {
        Some(ToolFocus::Inspector)
    } else if results.is_some_and(|r| r.contains(x, y)) {
        Some(ToolFocus::Results)
    } else if editor.contains(x, y) {
        Some(ToolFocus::Editor)
    } else {
        None
    }
}

/// Focus after a press: the pane under the press wins over `current`
/// (a miss keeps it). Widget handlers run during the frame draw and
/// may select rows after the press was handled, so the latest press
/// is re-applied at the end of the frame with this same rule.
fn focus_after_press(
    current: ToolFocus,
    x: f64,
    y: f64,
    editor: Rect,
    inspector: Option<Rect>,
    results: Option<Rect>,
) -> ToolFocus {
    focus_for_press(x, y, editor, inspector, results).unwrap_or(current)
}

struct App {
    running: bool,
    tabs: Vec<Editor>,
    active: usize,
    settings: WSettings,
    ui: UiState,
    // wayland objects
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    decoration_manager: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    toplevel_decoration: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,
    // xdg-session-management (optional global; KWin/Mutter only today).
    session_manager: Option<xdg_session_manager_v1::XdgSessionManagerV1>,
    session: Option<xdg_session_v1::XdgSessionV1>,
    toplevel_session: Option<xdg_toplevel_session_v1::XdgToplevelSessionV1>,
    /// True when this instance owns the persisted session id (holds the
    /// session.lock flock); a second concurrent instance runs ephemeral.
    session_adopt: bool,
    session_lock: Option<File>,
    scale: i32,
    applied_scale: i32,
    size: (u32, u32),
    configured: bool,
    maximize_pending: bool,
    pool: Option<PoolData>,
    next_pool_gen: usize,
    pending_redraw: bool,
    dirty: bool,
    last_title: String,
    keyboard: Option<Kbd>,
    keyboard_proxy: Option<wl_keyboard::WlKeyboard>,
    pointer_proxy: Option<wl_pointer::WlPointer>,
    serial: u32,
    seat: Option<wl_seat::WlSeat>,
    data_manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    data_device: Option<wl_data_device::WlDataDevice>,
    data_source: Option<wl_data_source::WlDataSource>,
    clipboard_text: String,
    own_clipboard: bool,
    data_offer: Option<(wl_data_offer::WlDataOffer, Vec<String>, bool)>,
    pending_offer: Option<(wl_data_offer::WlDataOffer, Vec<String>)>,
    drop_offer: Option<wl_data_offer::WlDataOffer>,
    drop_mimes: Vec<String>,
    expect_own_offer: bool,
    // frontend state
    actions: Vec<Action>,
    menu_hits: Vec<Vec<String>>,
    dialog: Option<Dialog>,
    confirm_kind: Option<ConfirmKind>,
    inspector: InspectorState,
    find: FindState,
    // Go-to dialog radio memory (HxD remembers last-used base/mode
    // for the session; None base = fall back to the global base).
    goto_base_mem: Option<OffsetBase>,
    goto_rel_mem: GotoRel,
    search_results: Vec<(u64, usize)>,
    search_dock_open: bool,
    search_dock_tab: usize,
    search_dock_h: f64,
    search_selected_row: Option<usize>,
    search_scroll: f64,
    template_selected_row: Option<usize>,
    template_scroll: f64,
    last_row_click: Option<(Instant, usize)>,
    last_mode_click: Option<Instant>,
    // Generate-checksums pane (HxD model, mirrors hhd-win32):
    // documents a checksum was generated for + last-used settings;
    // one recomputed row for the combo-selected document.
    checksum_docs: Vec<u64>,
    checksum_doc_sel: usize,
    checksum_algo: Option<hhd_core::checksum::ChecksumAlgo>,
    checksum_scope_selected: bool,
    checksum_compare: Option<String>,
    checksum_row: Option<ChecksumRow>,
    checksum_row_selected: bool,
    checksum_row_rect: Rect,
    checksum_expected_visible: bool,
    checksum_rx: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    generate_state: GenerateState,
    stats_freq: Option<[u64; 256]>,
    stats_hover: Option<usize>,
    stats_scope: String,
    stats_rx: Option<std::sync::mpsc::Receiver<[u64; 256]>>,
    compare: Option<CompareState>,
    compare_panes: Option<(Rect, Rect)>,
    status_msg: Option<String>,
    editor_rect: Rect,
    /// Tab-strip rects from the last draw (middle-click close).
    tab_rects: Vec<Rect>,
    /// Editable toolbar bytes-per-row text buffer (synced from
    /// settings whenever the field is not focused).
    bpr_edit_text: String,
    inspector_rect: Rect,
    results_rect: Rect,
    tool_focus: ToolFocus,
    cursor_theme: Option<wayland_cursor::CursorTheme>,
    cursor_surface: Option<wl_surface::WlSurface>,
    cursor_shape: Option<CursorShape>,
    /// Latest wl_pointer.enter serial (KWin only accepts this
    /// serial for set_cursor/set_shape; button serials drift).
    last_enter_serial: u32,
    cursor_shape_manager: Option<WpCursorShapeManagerV1>,
    cursor_devices: Vec<CursorDevice>,
    dialog_rect: Option<Rect>,
    // CSD fallback (compositor without server decorations, e.g.
    // GNOME/Mutter): own titlebar geometry + maximized state.
    titlebar_rect: Rect,
    toplevel_maximized: bool,
    pending_clipboard: Option<Action>,
    qh_stored: Option<QueueHandle<App>>,
    conn_stored: Option<Connection>,
    shift_down: bool,
    // caret blink state (HxD: 530 ms toggle, reset on caret move)
    blink_visible: bool,
    blink_last: Instant,
    blink_sig: (usize, u64, bool, Option<u64>),
    // pointer drag / double-click tracking
    left_down: bool,
    dragging: bool,
    sb_dragging: bool,
    drag_anchor_g: u64,
    last_click: Option<(Instant, (f64, f64))>,
    // right-click context menu
    ctx_menu: Option<CtxMenu>,
    // inspector inline-edit buffers, keyed "{label}@{caret}"
    inspector_texts: HashMap<String, String>,
    inspector_last_caret: u64,
    inspector_last_tab: u64,
    inspector_focus_id: Option<String>,
}

impl App {
    fn active_editor(&mut self) -> &mut Editor {
        &mut self.tabs[self.active]
    }
    fn editor(&self) -> &Editor {
        &self.tabs[self.active]
    }

    fn init_xdg_surface(&mut self, qh: &QueueHandle<Self>) {
        let Some(wm_base) = self.wm_base.as_ref() else { return };
        let Some(surface) = self.surface.clone() else { return };
        let xs = wm_base.get_xdg_surface(&surface, qh, ());
        let tl = xs.get_toplevel(qh, ());
        tl.set_app_id("hhd".to_string());
        if self.settings.open_maximized || self.settings.window_maximized {
            // Deferred until after the first configure ack
            // (KWin ignores maximize requests sent before map).
            self.maximize_pending = true;
        }
        xs.set_window_geometry(0, 0, self.size.0 as i32, self.size.1 as i32);
        self.update_title(&tl);
        if let Some(mgr) = self.decoration_manager.as_ref() {
            let deco = mgr.get_toplevel_decoration(&tl, qh, ());
            deco.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
            self.toplevel_decoration = Some(deco);
        }
        // Must run before the first commit (restore_toplevel is only
        // valid pre-map; after commit it is a protocol error).
        self.init_session(qh, &tl);
        surface.commit();
        self.xdg_surface = Some(xs);
        self.toplevel = Some(tl);
    }

    /// Deferred from the registry handler: run after a full dispatch
    /// batch so every global it advertised (incl. the session manager)
    /// is bound before the toplevel commits for the first time.
    fn maybe_init_xdg_surface(&mut self, qh: &QueueHandle<Self>) {
        if self.xdg_surface.is_none() && self.wm_base.is_some() && self.surface.is_some() {
            self.init_xdg_surface(qh);
        }
    }

    /// xdg-session-management: restore (or start tracking) this window's
    /// compositor-side session state. No-op without the global (sway /
    /// wlroots today). A second concurrent instance (session.lock held
    /// by the first) gets an ephemeral session and never passes the
    /// saved id — get_session with an in-use id is a protocol error.
    fn init_session(&mut self, qh: &QueueHandle<Self>, tl: &xdg_toplevel::XdgToplevel) {
        let Some(mgr) = self.session_manager.clone() else { return };
        self.session_lock = try_session_lock();
        self.session_adopt = self.session_lock.is_some();
        let saved = if self.session_adopt {
            self.settings.session_id.clone().filter(|s| !s.is_empty())
        } else {
            None
        };
        let session = mgr.get_session(
            xdg_session_manager_v1::Reason::Launch,
            saved.clone(),
            qh,
            (),
        );
        let ts = if saved.is_some() {
            session.restore_toplevel(tl, "main".to_string(), qh, ())
        } else {
            session.add_toplevel(tl, "main".to_string(), qh, ())
        };
        self.session = Some(session);
        self.toplevel_session = Some(ts);
    }

    fn update_title(&self, tl: &xdg_toplevel::XdgToplevel) {
        let name = self.editor().title();
        tl.set_title(format!("{name} — HHD Hex Editor"));
    }

    // ---- file / tab actions ----

    fn push_recent(&mut self, path: &Path) {
        let p = path.to_path_buf();
        self.settings.recent_files.retain(|r| r != &p);
        self.settings.recent_files.insert(0, p);
        self.settings.recent_files.truncate(10);
        save_settings(&self.settings);
    }

    fn open_path_tab(&mut self, path: &Path) {
        match HexDocument::open_path(path) {
            Ok(doc) => {
                self.tabs.push(Editor::new(doc));
                self.active = self.tabs.len() - 1;
                self.push_recent(path);
                self.dirty = true;
            }
            Err(e) => {
                self.dialog = Some(Dialog::Error {
                    text: format!("Cannot open {}: {e}", path.display()),
                });
            }
        }
    }

    fn request_close_tab(&mut self, idx: usize) {
        if self.tabs[idx].doc.is_modified() {
            self.confirm_kind = Some(ConfirmKind::CloseTab(idx));
            self.dialog = Some(Dialog::Confirm {
                message: "The document has been modified. Save changes?".to_string(),
                buttons: vec!["Save".into(), "Discard".into(), "Cancel".into()],
                dont_ask: false,
            });
        } else {
            self.close_tab_now(idx);
        }
    }

    fn close_tab_now(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        // Closing either compared document ends the comparison;
        // closing an earlier tab shifts the compare indices.
        if self.compare.is_some() {
            let (a, b) = {
                let c = self.compare.as_ref().unwrap();
                (c.a, c.b)
            };
            if idx == a || idx == b {
                self.compare = None;
                self.compare_panes = None;
            } else {
                let c = self.compare.as_mut().unwrap();
                if idx < a {
                    c.a -= 1;
                }
                if idx < b {
                    c.b -= 1;
                }
            }
        }
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            self.tabs.push(Editor::new(HexDocument::new_empty()));
            self.active = 0;
        } else if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        } else if idx < self.active {
            self.active -= 1;
        }
        self.purge_checksum_docs();
        self.dirty = true;
    }

    fn request_quit(&mut self) {
        if self.tabs.iter().any(|t| t.doc.is_modified()) {
            self.confirm_kind = Some(ConfirmKind::Quit);
            self.dialog = Some(Dialog::Confirm {
                message: "Some documents have been modified. Quit anyway?".to_string(),
                buttons: vec!["Quit".into(), "Cancel".into()],
                dont_ask: false,
            });
        } else {
            self.running = false;
        }
    }

    fn maybe_backup(&self, path: &Path) {
        if self.settings.create_backup && path.is_file() {
            let mut bak = path.as_os_str().to_os_string();
            bak.push(".bak");
            let _ = std::fs::copy(path, PathBuf::from(bak));
        }
    }

    /// RAM save flow: HxD's direct-write warning (Yes/No), then the
    /// ConfirmChoice handler flushes. `close_idx` continues a tab
    /// close after a successful flush.
    fn save_ram_flow(&mut self, close_idx: Option<usize>) {
        let idx = close_idx.unwrap_or(self.active);
        if !self.tabs[idx].doc.is_modified() {
            return;
        }
        self.confirm_kind = Some(ConfirmKind::RamSave { close_idx });
        self.dialog = Some(Dialog::Confirm {
            message: "The data will be written directly without a backup and changes cannot be undone.\nSave anyway?".to_string(),
            buttons: vec!["Yes".into(), "No".into()],
            dont_ask: false,
        });
    }

    fn save_active(&mut self) {
        if self.tabs[self.active].doc.is_ram() {
            self.save_ram_flow(None);
            return;
        }
        // Canon: readonly (or untitled) tabs save via Save As.
        if self.tabs[self.active].doc.path().is_none() || self.tabs[self.active].readonly {
            self.save_active_as();
            return;
        }
        if let Some(p) = self.tabs[self.active].doc.path().map(|p| p.to_path_buf()) {
            self.maybe_backup(&p);
        }
        let _ = self.tabs[self.active].doc.save();
        self.dirty = true;
    }

    fn save_active_as(&mut self) {
        if self.tabs[self.active].doc.is_ram() {
            // HxD's Save As on RAM docs creates an empty file then
            // fails (System Error 87) — refused here instead.
            self.dialog = Some(Dialog::Info {
                text: "Save As is not available for RAM documents.\nUse Ctrl+S to write changes directly to the process.".to_string(),
            });
            self.dirty = true;
            return;
        }
        let title = self.editor().title();
        let Some(path) = rfd::FileDialog::new()
            .set_title("Save as")
            .set_file_name(&title)
            .save_file()
        else {
            return;
        };
        self.maybe_backup(&path);
        if self.tabs[self.active].doc.save_as(&path).is_ok() {
            self.push_recent(&path);
        }
        self.dirty = true;
    }

    // ---- size-change gating ----

    fn gate(&mut self, op: PendingOp) {
        if !self.settings.ask_on_size_change {
            self.apply_pending(op);
            return;
        }
        self.confirm_kind = Some(ConfirmKind::SizeChange(op));
        self.dialog = Some(Dialog::Confirm {
            message: "This operation changes the file-size. Do you want to proceed?".to_string(),
            buttons: vec!["OK".into(), "Cancel".into()],
            dont_ask: false,
        });
    }

    fn apply_pending(&mut self, op: PendingOp) {
        let ed = &mut self.tabs[self.active];
        match op {
            PendingOp::DeleteRange(start, len) => {
                let _ = ed.doc.delete(start, len);
                ed.caret = start.min(ed.len());
                ed.slot = 0;
                ed.anchor = None;
            }
            PendingOp::InsertTyped { pos, byte } => {
                ed.doc.set_edit_hint(pos, 1);
                let _ = ed.doc.insert(pos, &[byte]);
                ed.caret = pos;
                ed.slot = 1;
                ed.anchor = None;
            }
            PendingOp::InsertBytesAt(pos, bytes) => {
                let _ = ed.doc.insert(pos, &bytes);
                ed.caret = (pos + bytes.len() as u64).min(ed.len());
                ed.slot = 0;
                ed.anchor = None;
            }
            PendingOp::PasteInsert(bytes) => {
                let start = ed
                    .selection_bytes()
                    .map(|(s, _)| s)
                    .unwrap_or_else(|| ed.caret.min(ed.len()));
                ed.doc.set_edit_hint(start, 0);
                ed.doc.begin_group();
                ed.delete_selection();
                let at = ed.caret.min(ed.len());
                if ed.doc.insert(at, &bytes).is_ok() {
                    ed.caret = at + bytes.len() as u64;
                }
                ed.slot = 0;
                ed.doc.end_group();
            }
            PendingOp::PasteOverwrite(bytes) => {
                let start = ed
                    .selection_bytes()
                    .map(|(s, _)| s)
                    .unwrap_or_else(|| ed.caret.min(ed.len()));
                ed.doc.set_edit_hint(start, 0);
                ed.doc.begin_group();
                ed.delete_selection();
                let at = ed.caret.min(ed.len());
                let avail = (ed.len() - at) as usize;
                let n = avail.min(bytes.len());
                if n > 0 {
                    let _ = ed.doc.overwrite(at, &bytes[..n]);
                }
                if bytes.len() > n {
                    let _ = ed.doc.insert(at + n as u64, &bytes[n..]);
                }
                ed.caret = (at + bytes.len() as u64).min(ed.len());
                ed.slot = 0;
                ed.doc.end_group();
            }
            PendingOp::ReplaceOne { off, old_len, replacement } => {
                let _ = ed.doc.replace(off, old_len, &replacement);
                ed.caret = (off + replacement.len() as u64).min(ed.len());
                ed.slot = 0;
                ed.anchor = None;
            }
            PendingOp::InsertRepeated { start, delete_end, data } => {
                ed.doc.set_edit_hint(start, 0);
                ed.doc.begin_group();
                if let Some(e) = delete_end {
                    let _ = ed.doc.delete(start, e - start);
                }
                let pos = start.min(ed.len());
                let _ = ed.doc.insert(pos, &data);
                ed.doc.end_group();
                ed.caret = pos;
                ed.slot = 0;
                ed.anchor = None;
            }
            PendingOp::InspectorReplace { off, old_len, replacement } => {
                ed.doc.set_edit_hint(off, 0);
                let _ = ed.doc.replace(off, old_len, &replacement);
                ed.caret = off;
                ed.slot = 0;
            }
            PendingOp::TypeOverSelection { start, end, hex_digit, text_byte } => {
                ed.doc.set_edit_hint(start, 1);
                ed.doc.begin_group();
                let _ = ed.doc.delete(start, end - start);
                ed.caret = start;
                ed.slot = 0;
                ed.anchor = None;
                if let Some(d) = hex_digit {
                    ed.type_hex_digit(d);
                } else if let Some(b) = text_byte {
                    if ed.insert_mode || ed.caret >= ed.len() {
                        let _ = ed.doc.insert(ed.caret, &[b]);
                    } else {
                        let _ = ed.doc.overwrite(ed.caret, &[b]);
                    }
                    ed.caret = (ed.caret + 1).min(ed.len());
                    ed.slot = 0;
                }
                ed.doc.end_group();
            }
        }
        ed.ensure_visible();
        self.mark_template_stale();
        self.dirty = true;
    }

    // ---- clipboard ----

    fn ensure_data_device(&mut self, qh: &QueueHandle<Self>) {
        if self.data_device.is_some() {
            return;
        }
        if let (Some(mgr), Some(seat)) = (self.data_manager.as_ref(), self.seat.as_ref()) {
            self.data_device = Some(mgr.get_data_device(seat, qh, ()));
        }
    }

    fn selected_text(&self) -> Option<String> {
        let ed = self.editor();
        let (start, end) = ed.selection_bytes()?;
        let bytes = ed.doc.read_range(start, end - start).ok()?;
        if ed.text_col {
            Some(
                bytes
                    .iter()
                    .map(|b| decode_char(*b, self.settings.charset))
                    .collect(),
            )
        } else {
            Some(
                bytes
                    .iter()
                    .map(|b| {
                        if self.settings.hex_upper {
                            format!("{b:02X}")
                        } else {
                            format!("{b:02x}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        }
    }

    fn set_clipboard(&mut self, qh: &QueueHandle<Self>, text: String) {
        self.clipboard_text = text;
        self.own_clipboard = true;
        let (Some(mgr), Some(dev)) = (self.data_manager.as_ref(), self.data_device.as_ref())
        else {
            return;
        };
        if let Some(old) = self.data_source.take() {
            old.destroy();
        }
        let src = mgr.create_data_source(qh, ());
        src.offer("text/plain;charset=utf-8".to_string());
        src.offer("text/plain".to_string());
        dev.set_selection(Some(&src), self.serial);
        self.expect_own_offer = true;
        self.data_source = Some(src);
    }

    fn copy_selection(&mut self, qh: &QueueHandle<Self>) {
        // HxD: copy acts on the selection only; with no selection the
        // clipboard is left untouched.
        let prepared = (|| {
            let ed = self.editor();
            let (s, e) = ed.selection_bytes()?;
            if s >= e {
                return None;
            }
            let text = self.selected_text()?;
            // Text-column copy with NUL bytes: NULs become U+FFFD on
            // the system clipboard, with a warning (HxD behaviour).
            let warn_nul = ed.text_col && text.contains('\0');
            let clip = if warn_nul {
                text.replace('\0', "\u{FFFD}")
            } else {
                text
            };
            Some((clip, warn_nul, e - s))
        })();
        let Some(prepared) = prepared else { return };
        let (clip, warn_nul, n) = prepared;
        self.set_clipboard(qh, clip);
        if warn_nul && self.settings.notify_clipboard_filtered {
            self.dialog = Some(Dialog::Warning {
                text: "The text copied to the clipboard was filtered. It contained null \
                 characters (00h), which are interpreted in Windows' clipboard as \
                 text termination, and therefore they were replaced by \u{FFFD}.\n\n\
                 This limitation only affects exchange with other applications, \
                 internally HxD uses its own clipboard that never filters."
                    .to_string(),
            });
        }
        self.status_msg = Some(format!("Copied {n} byte(s)"));
        self.dirty = true;
    }

    fn copy_as(&mut self, qh: &QueueHandle<Self>, fmt: hhd_core::copyas::CopyAsFormat) {
        let ed = self.editor();
        // Selection if present, else the single caret byte (HxD).
        let (start, end) = match ed.selection_bytes() {
            Some(v) => v,
            None => (
                ed.caret.min(ed.len()),
                (ed.caret + 1).min(ed.len()),
            ),
        };
        if start >= end {
            return;
        }
        let Ok(bytes) = ed.doc.read_range(start, end - start) else {
            return;
        };
        let title = ed
            .doc
            .path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| ed.title());
        let stamp = utc_stamp_now();
        let text = hhd_core::copyas::format_copy_as(
            fmt,
            &bytes,
            start,
            &title,
            &stamp,
            self.settings.bytes_per_row,
            self.settings.charset,
        );
        self.set_clipboard(qh, text);
        self.status_msg = Some(format!("Copied {} byte(s)", end - start));
        self.dirty = true;
    }

    /// Receive a drag-and-drop offer's text via a pipe (bounded poll,
    /// same pattern as clipboard receive).
    fn receive_offer_text(
        &self,
        conn: &Connection,
        offer: &wl_data_offer::WlDataOffer,
        mime: &str,
    ) -> Option<String> {
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return None;
        }
        unsafe {
            let flags = libc::fcntl(fds[0], libc::F_GETFL);
            libc::fcntl(fds[0], libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        offer.receive(mime.to_string(), unsafe { std::os::fd::BorrowedFd::borrow_raw(fds[1]) });
        unsafe { libc::close(fds[1]) };
        let _ = conn.flush();
        let mut rd = unsafe { File::from_raw_fd(fds[0]) };
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        for _ in 0..200 {
            let mut pfd = libc::pollfd {
                fd: rd.as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let r = unsafe { libc::poll(&mut pfd, 1, 10) };
            if r > 0 {
                match rd.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => out.extend_from_slice(&buf[..n]),
                    Err(_) => break,
                }
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&out).into_owned())
        }
    }

    fn receive_clipboard_text(&mut self, conn: &Connection) -> Option<String> {
        if self.own_clipboard
            && self.data_offer.as_ref().is_some_and(|(_, _, own)| *own)
        {
            return Some(self.clipboard_text.clone());
        }
        let (offer, mimes, _) = self.data_offer.as_ref()?;
        let mime = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING"]
            .iter()
            .find(|m| mimes.iter().any(|x| x == *m))?
            .to_string();
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return None;
        }
        unsafe {
            let flags = libc::fcntl(fds[0], libc::F_GETFL);
            libc::fcntl(fds[0], libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        offer.receive(mime.clone(), unsafe { std::os::fd::BorrowedFd::borrow_raw(fds[1]) });
        unsafe { libc::close(fds[1]) };
        // Blocked inside dispatch polling the pipe: flush or the
        // request never reaches the compositor.
        let _ = conn.flush();
        let mut rd = unsafe { File::from_raw_fd(fds[0]) };
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        for _ in 0..200 {
            let mut pfd = libc::pollfd {
                fd: rd.as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let r = unsafe { libc::poll(&mut pfd, 1, 10) };
            if r > 0 {
                match rd.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => out.extend_from_slice(&buf[..n]),
                    Err(_) => break,
                }
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&out).into_owned())
        }
    }

    fn paste(&mut self, conn: &Connection, insert_mode: bool) {
        let Some(text) = self.receive_clipboard_text(conn).filter(|t| !t.is_empty()) else {
            self.status_msg = Some("Clipboard contains no text".to_string());
            self.dirty = true;
            return;
        };
        // Decide bytes + gating without holding an editor borrow.
        enum Action2 {
            Gate(PendingOp),
            Apply(PendingOp),
            Status(String),
            Error(String),
        }
        let act = {
            let ed = self.editor();
            let cs = self.settings.charset;
            if ed.text_col {
                let data: Vec<u8> = text
                    .chars()
                    .map(|c| encode_char(c, cs).unwrap_or(0))
                    .collect();
                if data.is_empty() {
                    Action2::Status("Clipboard text is not valid hex data".to_string())
                } else {
                    let len = ed.len();
                    let start = ed
                        .selection_bytes()
                        .map(|(s, _)| s)
                        .unwrap_or_else(|| ed.caret.min(len));
                    let gated = insert_mode
                        || ed.selection().is_some()
                        || start + data.len() as u64 > len;
                    let op = if insert_mode {
                        PendingOp::PasteInsert(data)
                    } else {
                        PendingOp::PasteOverwrite(data)
                    };
                    if gated {
                        Action2::Gate(op)
                    } else {
                        Action2::Apply(op)
                    }
                }
            } else {
                let mut v = parse_hex_dump(&text);
                if v.is_empty() {
                    v = parse_hex_pattern(text.trim()).unwrap_or_default();
                }
                if v.is_empty() {
                    Action2::Error(
                        "Pasting is not possible, as the text in the clipboard contains \
                         invalid hex-values.\n\n\
                         If you want to paste text, move to the text-column."
                            .to_string(),
                    )
                } else {
                    let len = ed.len();
                    let start = ed
                        .selection_bytes()
                        .map(|(s, _)| s)
                        .unwrap_or_else(|| ed.caret.min(len));
                    let gated = insert_mode
                        || ed.selection().is_some()
                        || start + v.len() as u64 > len;
                    let op = if insert_mode {
                        PendingOp::PasteInsert(v)
                    } else {
                        PendingOp::PasteOverwrite(v)
                    };
                    if gated {
                        Action2::Gate(op)
                    } else {
                        Action2::Apply(op)
                    }
                }
            }
        };
        match act {
            Action2::Gate(op) => self.gate(op),
            Action2::Apply(op) => self.apply_pending(op),
            Action2::Status(s) => {
                self.status_msg = Some(s);
                self.dirty = true;
            }
            Action2::Error(t) => {
                self.dialog = Some(Dialog::Error { text: t });
                self.dirty = true;
            }
        }
    }

    fn paste_insert(&mut self, conn: &Connection) {
        self.paste(conn, true);
    }

    fn paste_overwrite(&mut self, conn: &Connection) {
        self.paste(conn, false);
    }

    // ---- find / replace ----

    fn build_replace_bytes(&self, st: &FindState) -> Result<Vec<u8>, String> {
        match st.tab {
            FindTab::Text => {
                if st.utf16le {
                    let mut out = Vec::new();
                    for c in st.replace_text.chars() {
                        let b = encode_char(c, self.settings.charset)
                            .ok_or_else(|| format!("character not in charset: {c}"))?;
                        out.push(b);
                        out.push(0);
                    }
                    Ok(out)
                } else {
                    let mut out = Vec::new();
                    for c in st.replace_text.chars() {
                        out.push(
                            encode_char(c, self.settings.charset)
                                .ok_or_else(|| format!("character not in charset: {c}"))?,
                        );
                    }
                    Ok(out)
                }
            }
            FindTab::Hex => parse_hex_pattern(st.replace_hex.trim()),
            FindTab::Integer => {
                let pats = hhd_core::search::encode_int_patterns(
                    st.replace_text.trim(),
                    st.int_bits,
                    st.endian,
                )?;
                // Replacement uses the width of the matched pattern at
                // apply time (searched per-pattern); for replace-all
                // we replace per pattern with its own width encoding.
                let _ = pats;
                Err("REPLACE_PER_PATTERN".to_string())
            }
            FindTab::Float => hhd_core::search::encode_float_pattern(
                st.float_kind,
                st.replace_text.trim(),
                self.inspector.endian,
            ),
        }
    }

    fn build_find_patterns(&self, st: &FindState) -> Result<Vec<Vec<u8>>, String> {
        match st.tab {
            FindTab::Text => {
                let mut pat = Vec::new();
                for c in st.text.chars() {
                    let b = encode_char(c, self.settings.charset)
                        .ok_or_else(|| format!("character not in charset: {c}"))?;
                    pat.push(b);
                    if st.utf16le {
                        pat.push(0);
                    }
                }
                if pat.is_empty() {
                    Err("empty search text".to_string())
                } else {
                    Ok(vec![pat])
                }
            }
            FindTab::Hex => Ok(vec![parse_hex_pattern(st.hex.trim())?]),
            FindTab::Integer => {
                hhd_core::search::encode_int_patterns(st.int_text.trim(), st.int_bits, st.endian)
            }
            FindTab::Float => Ok(vec![hhd_core::search::encode_float_pattern(
                st.float_kind,
                st.float_text.trim(),
                self.inspector.endian,
            )?]),
        }
    }

    fn select_range(&mut self, start: u64, len: u64) {
        let ed = &mut self.tabs[self.active];
        ed.anchor = Some(start * 2);
        ed.caret = (start + len).min(ed.len());
        ed.slot = 0;
        ed.ensure_visible();
        self.dirty = true;
    }

    /// Like `select_range` but the caret rests at the range start
    /// (anchor at the end) — HxD's resting caret for find hits,
    /// select-all/select-block, and word selection.
    fn select_range_caret_first(&mut self, start: u64, len: u64) {
        let ed = &mut self.tabs[self.active];
        ed.anchor = Some((start + len).min(ed.len()) * 2);
        ed.caret = start;
        ed.slot = 0;
        ed.ensure_visible();
        self.dirty = true;
    }

    fn find_ci(&self) -> bool {
        // Case-insensitive matching applies to the Text tab only.
        self.find.case_insensitive && self.find.tab == FindTab::Text
    }

    fn find_next_match(&mut self, forward: bool) -> Option<(u64, usize)> {
        let dir = if forward {
            FindDir::Forward
        } else {
            FindDir::Backward
        };
        self.search_hit(dir, false)
    }

    /// First hit of any pattern at/after `from` (forward), or the last
    /// hit at/before the limit (backward) / first from 0 (All).
    fn search_hit(&self, dir: FindDir, inclusive: bool) -> Option<(u64, usize)> {
        let pats = self.build_find_patterns(&self.find.clone()).ok()?;
        if pats.is_empty() {
            return None;
        }
        let ci = self.find_ci();
        let ed = self.editor();
        let first_from = |from: u64| -> Option<(u64, usize)> {
            let mut best: Option<(u64, usize)> = None;
            for p in &pats {
                if let Ok(mut h) = find_all_from(&ed.doc, p, from, ci, Some(1)) {
                    if let Some(h0) = h.pop() {
                        if best.is_none_or(|(bh, _)| h0 < bh) {
                            best = Some((h0, p.len()));
                        }
                    }
                }
            }
            best
        };
        match dir {
            FindDir::All => first_from(0),
            FindDir::Forward => {
                let sel = ed.selection_bytes();
                let start = match sel {
                    Some((_, e)) => e,
                    None => {
                        if inclusive {
                            ed.caret
                        } else {
                            ed.caret + 1
                        }
                    }
                };
                match first_from(start) {
                    Some(h) => Some(h),
                    None => {
                        let w = first_from(0);
                        match w {
                            Some((h, _))
                                if h == ed.caret && sel.is_none() && start > 0 =>
                            {
                                first_from(h + 1)
                            }
                            other => other,
                        }
                    }
                }
            }
            FindDir::Backward => {
                let sel = ed.selection_bytes();
                let limit: i128 = match sel {
                    Some((s, _)) => s as i128 - 1,
                    None => ed.caret as i128 - 1,
                };
                let last_upto = |lim: i128| -> Option<(u64, usize)> {
                    if lim < 0 {
                        return None;
                    }
                    let mut best: Option<(u64, usize)> = None;
                    for p in &pats {
                        if let Ok(all) = find_all_from(&ed.doc, p, 0, ci, None) {
                            if let Some(h) =
                                all.iter().rev().find(|&&h| h as i128 <= lim)
                            {
                                if best.is_none_or(|(bh, _)| *h > bh) {
                                    best = Some((*h, p.len()));
                                }
                            }
                        }
                    }
                    best
                };
                if limit >= 0 {
                    if let Some(hit) = last_upto(limit) {
                        return Some(hit);
                    }
                }
                last_upto(i64::MAX as i128)
            }
        }
    }

    fn find_display_text(st: &FindState) -> String {
        match st.tab {
            FindTab::Text => st.text.clone(),
            FindTab::Hex => st.hex.clone(),
            FindTab::Integer => st.int_text.clone(),
            FindTab::Float => st.float_text.clone(),
        }
    }

    fn set_find_status(&mut self, msg: String) {
        match &mut self.dialog {
            Some(Dialog::Find { status, .. }) | Some(Dialog::Replace { status, .. }) => {
                *status = msg
            }
            _ => self.status_msg = Some(msg),
        }
        self.dirty = true;
    }

    /// Persist find/replace dialog state into settings (canon:
    /// hhd-win32 keeps these across restarts).
    fn sync_find_to_settings(&mut self) {
        let f = &self.find;
        let st = &mut self.settings;
        st.find_text = match f.tab {
            FindTab::Hex => f.hex.clone(),
            _ => f.text.clone(),
        };
        st.replace_text = f.replace_text.clone();
        st.find_tab = match f.tab {
            FindTab::Text => 0,
            FindTab::Hex => 1,
            FindTab::Integer => 2,
            FindTab::Float => 3,
        };
        st.find_case_insensitive = f.case_insensitive;
        st.find_direction = match f.direction {
            FindDir::All => 0,
            FindDir::Forward => 1,
            FindDir::Backward => 2,
        };
        st.find_utf16 = f.utf16le;
        st.find_int_text = f.int_text.clone();
        st.find_int_bits = f.int_bits.unwrap_or(0);
        st.find_endian = f.endian;
        st.find_float_text = f.float_text.clone();
        st.find_float_kind = f.float_kind;
        st.replace_prompt = f.prompt_on_replace;
        save_settings(&self.settings);
    }

    fn do_find_next(&mut self, forward: bool) {
        self.sync_find_to_settings();
        if let Err(e) = self.build_find_patterns(&self.find.clone()) {
            self.set_find_status(e);
            return;
        }
        match self.find_next_match(forward) {
            Some((off, len)) => {
                self.select_range_caret_first(off, len as u64);
                let msg = format!("Found at offset 0x{off:X}");
                self.set_find_status(msg);
            }
            None => {
                let disp = Self::find_display_text(&self.find);
                self.set_find_status(format!("Can't find \"{disp}\""));
            }
        }
    }

    /// Find honoring the dialog's direction radios (F3).
    fn do_find_direction(&mut self) {
        self.sync_find_to_settings();
        if let Err(e) = self.build_find_patterns(&self.find.clone()) {
            self.set_find_status(e);
            return;
        }
        let dir = self.find.direction;
        match self.search_hit(dir, true) {
            Some((off, len)) => {
                self.select_range_caret_first(off, len as u64);
                let msg = format!("Found at offset 0x{off:X}");
                self.set_find_status(msg);
            }
            None => {
                let disp = Self::find_display_text(&self.find);
                match &mut self.dialog {
                    Some(Dialog::Find { status, .. })
                    | Some(Dialog::Replace { status, .. }) => {
                        *status = format!("Can't find \"{disp}\"");
                        self.dirty = true;
                    }
                    _ => {
                        self.dialog = Some(Dialog::Error {
                            text: format!("Can't find \"{disp}\"."),
                        });
                        self.dirty = true;
                    }
                }
            }
        }
    }

    fn do_find_all(&mut self) {
        self.sync_find_to_settings();
        let pats = match self.build_find_patterns(&self.find.clone()) {
            Ok(p) => p,
            Err(e) => {
                self.set_find_status(e);
                return;
            }
        };
        let ci = self.find_ci();
        let mut hits: Vec<(u64, usize)> = Vec::new();
        {
            let ed = self.editor();
            for pat in &pats {
                if let Ok(found) = find_all_from(&ed.doc, pat, 0, ci, None) {
                    hits.extend(found.into_iter().map(|h| (h, pat.len())));
                }
            }
        }
        hits.sort();
        hits.dedup();
        self.search_results = hits.clone();
        self.search_selected_row = None;
        self.search_scroll = 0.0;
        self.search_dock_open = true;
        self.search_dock_tab = 1;
        self.settings.show_results = true;
        save_settings(&self.settings);
        if let Some(&(h, l)) = hits.last() {
            self.select_range_caret_first(h, l as u64);
        }
        self.status_msg = Some(if hits.is_empty() {
            format!("Can't find \"{}\"", Self::find_display_text(&self.find))
        } else {
            format!("{} hit(s)", hits.len())
        });
        self.dirty = true;
    }

    fn ops_range(&self) -> (u64, u64, String) {
        let ed = self.editor();
        match ed.selection_bytes() {
            Some((s, e)) => (
                s,
                e - s,
                format!("Selection 0x{s:X}..0x{e:X} ({} bytes)", e - s),
            ),
            None => (0, ed.len(), format!("Whole file ({} bytes)", ed.len())),
        }
    }

    fn checksum_range(tab: &Editor, scope_selected: bool) -> (u64, u64) {
        if scope_selected {
            if let Some((s, e)) = tab.selection_bytes() {
                return (s, e - s);
            }
        }
        (0, tab.doc.len())
    }

    /// Drop combo entries whose document was closed (HxD removes
    /// the entry with the document), keeping the selection valid
    /// and recomputing if the displayed document changed.
    fn purge_checksum_docs(&mut self) {
        let before = self.checksum_docs.clone();
        self.checksum_docs.retain(|id| self.tabs.iter().any(|t| t.id == *id));
        if self.checksum_docs.len() == before.len() {
            return;
        }
        let old_sel_doc = before.get(self.checksum_doc_sel).copied();
        if self.checksum_docs.is_empty() {
            self.checksum_doc_sel = 0;
            self.checksum_row = None;
            self.checksum_row_selected = false;
            self.checksum_rx = None;
        } else {
            self.checksum_doc_sel = self.checksum_doc_sel.min(self.checksum_docs.len() - 1);
            if old_sel_doc != self.checksum_docs.get(self.checksum_doc_sel).copied() {
                self.spawn_checksum_compute();
            }
        }
        self.dirty = true;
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
    fn spawn_checksum_compute(&mut self) {
        let Some(algo) = self.checksum_algo else { return };
        let Some(&doc_id) = self.checksum_docs.get(self.checksum_doc_sel) else { return };
        let Some(tab) = self.tabs.iter().find(|t| t.id == doc_id) else { return };
        let (s, l) = Self::checksum_range(tab, self.checksum_scope_selected);
        let snapshot = tab.doc.clone();
        self.checksum_row = None;
        self.checksum_row_selected = false;
        let (tx, rx) = std::sync::mpsc::channel();
        self.checksum_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(
                hhd_core::checksum::compute(&snapshot, s, l, algo)
                    .map(|v| v.to_ascii_uppercase())
                    .map_err(|e| e.to_string()),
            );
        });
    }

    fn sync_generate_to_settings(&mut self) {
        let gs = &self.generate_state;
        self.settings.checksum_algo = gs.algo_sel.map(|s| s as i32).unwrap_or(-1);
        self.settings.checksum_result_bits = gs.custom_checksum.result_bits;
        self.settings.checksum_addend_bits = gs.custom_checksum.addend_bits;
        self.settings.checksum_big_endian = gs.custom_checksum.big_endian;
        self.settings.checksum_crc_width = gs.custom_crc.width;
        self.settings.checksum_crc_poly = gs.custom_crc.poly;
        self.settings.checksum_crc_init = gs.custom_crc.init;
        self.settings.checksum_crc_refin = gs.custom_crc.refin;
        self.settings.checksum_crc_refout = gs.custom_crc.refout;
        self.settings.checksum_crc_xorout = gs.custom_crc.xorout;
    }

    /// Client-side decorations are needed when the compositor
    /// offers no server-side ones (GNOME/Mutter has no
    /// zxdg_decoration_manager at all; KDE/KWin does).
    fn use_csd(&self) -> bool {
        self.decoration_manager.is_none()
    }

    /// CSD titlebar/edge press handling: interactive move on
    /// titlebar press, maximize toggle on double-click, edge
    /// resize on frame-border presses. Returns true when handled.
    fn csd_press(&mut self, px: f64, py: f64, w: f64, h: f64) -> bool {
        if !self.use_csd() {
            return false;
        }
        let dbg = std::env::var_os("HHD_DEBUG_CSD").is_some();
        if dbg {
            eprintln!("csd: press ({px:.0},{py:.0}) serial={} maximized={}", self.serial, self.toplevel_maximized);
        }
        let edge_w = CSD_EDGE_W;
        if !self.toplevel_maximized {
            use xdg_toplevel::ResizeEdge as E;
            let (top, bottom, left, right) = (py < edge_w, py > h - edge_w, px < edge_w, px > w - edge_w);
            let edge = match (top, bottom, left, right) {
                (true, _, true, _) => E::TopLeft,
                (true, _, _, true) => E::TopRight,
                (_, true, true, _) => E::BottomLeft,
                (_, true, _, true) => E::BottomRight,
                (true, _, _, _) => E::Top,
                (_, true, _, _) => E::Bottom,
                (_, _, true, _) => E::Left,
                (_, _, _, true) => E::Right,
                _ => E::None,
            };
            if edge != E::None {
                if let (Some(tl), Some(seat)) = (&self.toplevel, &self.seat) {
                    tl.resize(seat, self.serial, edge);
                }
                return true;
            }
        }
        if self.titlebar_rect.contains(px, py) {
            let is_double = self.last_click.is_some_and(|(t, (lx, ly))| {
                t.elapsed() < Duration::from_millis(400)
                    && (px - lx).abs() < 8.0
                    && (py - ly).abs() < 8.0
            });
            self.last_click = Some((Instant::now(), (px, py)));
            if is_double {
                if let Some(tl) = &self.toplevel {
                    if self.toplevel_maximized {
                        tl.unset_maximized();
                    } else {
                        tl.set_maximized();
                    }
                }
            } else if let (Some(tl), Some(seat)) = (&self.toplevel, &self.seat) {
                if dbg {
                    eprintln!("csd: _move serial={}", self.serial);
                }
                tl._move(seat, self.serial);
            } else if dbg {
                eprintln!("csd: _move SKIPPED toplevel={} seat={}", self.toplevel.is_some(), self.seat.is_some());
            }
            return true;
        }
        false
    }

    /// Reopen the Generate dialog from session state (after a
    /// custom-params sub-dialog closes, by OK or Cancel alike).
    fn restore_generate_dialog(&mut self) {
        self.dialog = Some(Dialog::GenerateChecksums {
            sel: self.generate_state.algo_sel,
            scroll: 0.0,
            scope_selected: self.editor().selection_bytes().is_some(),
            compare: self.generate_state.compare_checked,
            compare_text: self.generate_state.compare_text.clone(),
        });
    }

    fn open_generate_dialog(&mut self) {
        let has_sel = self.editor().selection_bytes().is_some();
        self.dialog = Some(Dialog::GenerateChecksums {
            sel: self.generate_state.algo_sel,
            scroll: 0.0,
            scope_selected: has_sel,
            compare: self.generate_state.compare_checked,
            compare_text: self.generate_state.compare_text.clone(),
        });
        self.dirty = true;
    }

    /// Generate dialog OK: settings become current, the active
    /// document joins the pane combo, and its row is computed.
    fn generate_ok(&mut self, sel: usize, scope_selected: bool) {
        let algos = hhd_core::checksum::ChecksumAlgo::dialog_list(
            custom_checksum_algo(&self.generate_state.custom_checksum),
            custom_crc_algo(&self.generate_state.custom_crc),
        );
        let Some(algo) = algos.get(sel).copied() else { return };
        self.checksum_algo = Some(algo);
        self.checksum_scope_selected = scope_selected;
        self.checksum_compare = if self.generate_state.compare_checked {
            Some(self.generate_state.compare_text.clone())
        } else {
            None
        };
        self.checksum_expected_visible = self.generate_state.compare_checked;
        let id = self.editor().id;
        self.checksum_doc_sel = self.ensure_checksum_doc(id);
        self.search_dock_open = true;
        self.search_dock_tab = 0;
        self.settings.show_results = true;
        self.sync_generate_to_settings();
        save_settings(&self.settings);
        self.spawn_checksum_compute();
        self.dirty = true;
    }

    fn copy_checksum_row(&mut self, qh: &QueueHandle<Self>) {
        if let Some(row) = &self.checksum_row {
            let v = row.value.clone();
            self.set_clipboard(qh, v);
        }
    }

    fn delete_checksum_row(&mut self) {
        self.checksum_row = None;
        self.checksum_row_selected = false;
        self.dirty = true;
    }

    fn spawn_stats(&mut self) {
        let (s, l, scope) = self.ops_range();
        let snapshot = self.editor().doc.clone();
        self.stats_scope = scope;
        self.stats_freq = None;
        let (tx, rx) = std::sync::mpsc::channel();
        self.stats_rx = Some(rx);
        std::thread::spawn(move || {
            if let Ok(f) = hhd_core::checksum::byte_frequencies(&snapshot, s, l) {
                let _ = tx.send(f);
            }
        });
    }

    /// Drain finished background checksum/statistics results.
    fn poll_background(&mut self) {
        let mut ready = false;
        if let Some(rx) = &self.checksum_rx {
            match rx.try_recv() {
                Ok(Ok(value)) => {
                    self.checksum_rx = None;
                    if let Some(algo) = self.checksum_algo {
                        self.checksum_row = Some(ChecksumRow {
                            algo_label: algo.label(),
                            value,
                            usage: algo.usage().to_string(),
                            expected: self.checksum_compare.clone(),
                        });
                        self.checksum_expected_visible = self.checksum_compare.is_some();
                        self.checksum_row_selected = false;
                    }
                    ready = true;
                }
                Ok(Err(e)) => {
                    self.checksum_rx = None;
                    self.dialog = Some(Dialog::Error {
                        text: format!("Checksum failed:\n{e}"),
                    });
                    ready = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.checksum_rx = None;
                    ready = true;
                }
            }
        }
        if let Some(rx) = &self.stats_rx {
            match rx.try_recv() {
                Ok(f) => {
                    self.stats_freq = Some(f);
                    self.stats_rx = None;
                    ready = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.stats_rx = None;
                    ready = true;
                }
            }
        }
        if ready {
            self.dirty = true;
        }
    }

    fn do_replace_next(&mut self, prompt: bool) {
        self.sync_find_to_settings();
        let Some((off, len)) = self.find_next_match(true) else {
            let disp = Self::find_display_text(&self.find);
            self.set_find_status(format!("Can't find \"{disp}\""));
            return;
        };
        self.select_range_caret_first(off, len as u64);
        let repl = match self.build_replace_bytes(&self.find.clone()) {
            Ok(r) => r,
            Err(e) if e == "REPLACE_PER_PATTERN" => {
                // integer replace: encode at the matched width
                let bits = (len * 8) as u32;
                match hhd_core::search::encode_int_patterns(
                    self.find.replace_text.trim(),
                    Some(bits),
                    self.find.endian,
                ) {
                    Ok(mut p) if !p.is_empty() => p.remove(0),
                    _ => {
                        self.status_msg = Some("invalid replacement".to_string());
                        return;
                    }
                }
            }
            Err(e) => {
                self.status_msg = Some(e);
                return;
            }
        };
        if prompt {
            let search_disp = Self::find_display_text(&self.find).to_string();
            let repl_disp = match self.find.tab {
                FindTab::Integer => self.find.int_text.trim().to_string(),
                FindTab::Float => self.find.float_text.trim().to_string(),
                _ => self.find.replace_text.trim().to_string(),
            };
            let find = Box::new(self.find.clone());
            self.confirm_kind = Some(ConfirmKind::PromptReplace {
                off,
                old_len: len as u64,
                replacement: repl,
                find,
            });
            self.dialog = Some(Dialog::Confirm {
                message: format!("Replace this occurrence of \"{search_disp}\" by \"{repl_disp}\"?"),
                buttons: vec!["Yes".into(), "No".into(), "Cancel".into(), "All".into()],
                dont_ask: false,
            });
        } else if repl.len() as u64 == len as u64 || !self.settings.ask_on_size_change {
            self.apply_pending(PendingOp::ReplaceOne {
                off,
                old_len: len as u64,
                replacement: repl,
            });
        } else {
            // Replace-specific size confirm (HxD), single step only.
            self.confirm_kind = Some(ConfirmKind::PromptReplaceSize {
                off,
                old_len: len as u64,
                replacement: repl,
                find: Box::new(self.find.clone()),
                continue_prompt: false,
            });
            self.dialog = Some(Dialog::Confirm {
                message: "This replace operation changes the file size. Do you want to proceed?".into(),
                buttons: vec!["OK".into(), "Cancel".into()],
                dont_ask: false,
            });
        }
    }

    fn apply_prompt_batch(&mut self, batch: Vec<(u64, u64, Vec<u8>)>) {
        let count = batch.len();
        let ed = &mut self.tabs[self.active];
        ed.doc.begin_group();
        for (off, len, repl) in batch.iter().rev() {
            let _ = ed.doc.replace(*off, *len, repl);
        }
        ed.doc.end_group();
        self.mark_template_stale();
        self.status_msg = Some(format!("Replaced {count} occurrence(s)"));
        self.dirty = true;
    }

    /// Prompted Replace-All: the current occurrence (at `off`) plus
    /// every later occurrence, without further prompts. One size
    /// confirmation for the whole batch when any replacement changes
    /// the file size.
    fn prompt_replace_all(&mut self, off: u64, cur_repl: Vec<u8>) {
        let ci = self.find_ci();
        let pats = match self.build_find_patterns(&self.find.clone()) {
            Ok(p) => p,
            Err(e) => {
                self.status_msg = Some(e);
                return;
            }
        };
        let mut batch: Vec<(u64, u64, Vec<u8>)> = Vec::new();
        if self.find.tab == FindTab::Integer {
            let ed = &self.tabs[self.active];
            for pat in &pats {
                let bits = (pat.len() * 8) as u32;
                let repl = hhd_core::search::encode_int_patterns(self.find.replace_text.trim(), Some(bits), self.find.endian)
                    .ok()
                    .and_then(|mut v| if v.is_empty() { None } else { Some(v.remove(0)) })
                    .unwrap_or_default();
                if let Ok(found) = find_all_from(&ed.doc, pat, off, ci, None) {
                    for h in found {
                        batch.push((h, pat.len() as u64, repl.clone()));
                    }
                }
            }
        } else {
            let ed = &self.tabs[self.active];
            for pat in &pats {
                if let Ok(found) = find_all_from(&ed.doc, pat, off, ci, None) {
                    for h in found {
                        batch.push((h, pat.len() as u64, cur_repl.clone()));
                    }
                }
            }
        }
        batch.sort_by_key(|&(h, _, _)| h);
        batch.dedup_by(|a, b| a.0 == b.0);
        let size_changes = batch.iter().any(|&(_, l, ref r)| r.len() as u64 != l);
        if size_changes && self.settings.ask_on_size_change {
            self.confirm_kind = Some(ConfirmKind::PromptReplaceAllSize { batch });
            self.dialog = Some(Dialog::Confirm {
                message: "This replace operation changes the file size. Do you want to proceed?".into(),
                buttons: vec!["OK".into(), "Cancel".into()],
                dont_ask: false,
            });
            return;
        }
        self.apply_prompt_batch(batch);
    }

    fn do_replace_all(&mut self) {
        self.sync_find_to_settings();
        let pats = match self.build_find_patterns(&self.find.clone()) {
            Ok(p) => p,
            Err(e) => {
                self.status_msg = Some(e);
                return;
            }
        };
        // Integer tab: replacement width follows each pattern width.
        if self.find.tab == FindTab::Integer {
            let ci = self.find_ci();
            let ed = &mut self.tabs[self.active];
            let mut total = 0;
            ed.doc.begin_group();
            for pat in &pats {
                let bits = (pat.len() * 8) as u32;
                let repl = hhd_core::search::encode_int_patterns(
                    self.find.replace_text.trim(),
                    Some(bits),
                    self.find.endian,
                )
                .ok()
                .and_then(|mut v| if v.is_empty() { None } else { Some(v.remove(0)) })
                .unwrap_or_default();
                if let Ok(found) = find_all_from(&ed.doc, pat, 0, ci, None) {
                    for &off in found.iter().rev() {
                        if ed.doc.replace(off, pat.len() as u64, &repl).is_ok() {
                            total += 1;
                        }
                    }
                }
            }
            ed.doc.end_group();
            self.mark_template_stale();
            self.status_msg = Some(format!("Replaced {total} occurrence(s)"));
            self.dirty = true;
            return;
        }
        let repl = match self.build_replace_bytes(&self.find.clone()) {
            Ok(r) => r,
            Err(e) => {
                self.status_msg = Some(e);
                return;
            }
        };
        // Batch model (shared with prompted Replace-All): collect
        // every hit, confirm once if any replacement changes size.
        let mut batch: Vec<(u64, u64, Vec<u8>)> = Vec::new();
        {
            let ed = &self.tabs[self.active];
            let ci = self.find_ci();
            for pat in &pats {
                if let Ok(found) = find_all_from(&ed.doc, pat, 0, ci, None) {
                    for h in found {
                        batch.push((h, pat.len() as u64, repl.clone()));
                    }
                }
            }
        }
        batch.sort_by_key(|&(h, _, _)| h);
        batch.dedup_by(|a, b| a.0 == b.0);
        let size_changes = batch.iter().any(|&(_, l, ref r)| r.len() as u64 != l);
        if size_changes && self.settings.ask_on_size_change {
            self.confirm_kind = Some(ConfirmKind::PromptReplaceAllSize { batch });
            self.dialog = Some(Dialog::Confirm {
                message: "This replace operation changes the file size. Do you want to proceed?".into(),
                buttons: vec!["OK".into(), "Cancel".into()],
                dont_ask: false,
            });
        } else {
            self.apply_prompt_batch(batch);
        }
    }

    // ---- actions ----

    fn open_options_dialog(&mut self, page: usize) {
                let d = &self.settings;
                let hexcol = |c: [u8; 4]| format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
                let hexcol_a = |c: [u8; 4]| {
                    if c[3] == 255 {
                        format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
                    } else {
                        format!("#{:02X}{:02X}{:02X}{:02X}", c[0], c[1], c[2], c[3])
                    }
                };
                // Canonical inspector labels (for the rename fields).
                let labels: Vec<String> = inspect(
                    &HexDocument::new_empty(),
                    0,
                    Endian::Little,
                    false,
                )
                .iter()
                .map(|r| r.label.clone())
                .collect();
                let renames: Vec<String> = labels
                    .iter()
                    .map(|l| {
                        d.inspector_renames
                            .iter()
                            .find(|(k, _)| k == l)
                            .map(|(_, v)| v.clone())
                            .unwrap_or_default()
                    })
                    .collect();
                self.dialog = Some(Dialog::Options {
                    draft: d.clone(),
                    page,
                    scroll: 0.0,
                    intel_bpl: d.export_intel_bpl.to_string(),
                    srecord_bpl: d.export_srecord_bpl.to_string(),
                    c_chars: d.export_src_chars.to_string(),
                    c_bytes: d.export_src_bytes.to_string(),
                    font_size_text: if d.font_size == 0.0 {
                        "0".to_string()
                    } else {
                        format!("{}", d.font_size)
                    },
                    bpr_text: d.bytes_per_row.to_string(),
                    fmt_texts: [
                        hexcol(d.fmt_offset_fg),
                        hexcol(d.fmt_data_fg),
                        hexcol(d.fmt_data_odd_fg),
                        hexcol(d.fmt_modified_fg),
                        hexcol(d.fmt_sel_bg),
                        hexcol(d.fmt_sel_fg),
                    ],
                    fmt_bg_texts: [
                        hexcol_a(d.fmt_offset_bg),
                        hexcol_a(d.fmt_data_bg),
                        hexcol_a(d.fmt_data_odd_bg),
                        hexcol_a(d.fmt_modified_bg),
                    ],
                    renames,
                });
    }

    fn apply_action(&mut self, action: Action, qh: &QueueHandle<Self>, conn: &Connection) {
        match action {
            Action::New => {
                self.tabs.push(Editor::new(HexDocument::new_empty()));
                self.active = self.tabs.len() - 1;
                self.dirty = true;
            }
            Action::Open => {
                if let Some(p) = rfd::FileDialog::new().set_title("Open").pick_file() {
                    self.open_path_tab(&p);
                }
            }
            Action::OpenRecent(i) => {
                if let Some(p) = self.settings.recent_files.get(i).cloned() {
                    self.open_path_tab(&p);
                }
            }
            Action::SwitchTab(i) => {
                if i < self.tabs.len() {
                    self.active = i;
                    self.dirty = true;
                }
            }
            Action::CloseTab(i) => self.request_close_tab(i),
            Action::Save => self.save_active(),
            Action::SaveAs => self.save_active_as(),
            Action::SaveAll => {
                let paths: Vec<PathBuf> = self
                    .tabs
                    .iter()
                    .filter(|t| !t.readonly)
                    .filter_map(|t| t.doc.path().map(|p| p.to_path_buf()))
                    .collect();
                for p in &paths {
                    self.maybe_backup(p);
                }
                for t in self.tabs.iter_mut() {
                    if t.doc.path().is_some() && !t.readonly {
                        let _ = t.doc.save();
                    }
                }
                self.dirty = true;
            }
            Action::CloseAll => {
                if self.tabs.iter().any(|t| t.doc.is_modified()) {
                    self.confirm_kind = Some(ConfirmKind::CloseAll);
                    self.dialog = Some(Dialog::Confirm {
                        message: "Some documents have been modified. Close all anyway?".to_string(),
                        buttons: vec!["Close all".into(), "Cancel".into()],
                        dont_ask: false,
                    });
                } else {
                    self.tabs = vec![Editor::new(HexDocument::new_empty())];
                    self.active = 0;
                    self.compare = None;
                    self.compare_panes = None;
                    self.dirty = true;
                }
            }
            Action::SaveSelection => {
                // HxD: saving a selection requires one.
                let prepared = {
                    let ed = self.editor();
                    ed.selection_bytes().map(|(s, e)| {
                        let stem = ed
                            .doc
                            .path()
                            .and_then(|p| p.file_stem())
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "untitled".to_string());
                        (s, e, stem)
                    })
                };
                let Some((start, end, stem)) = prepared else {
                    self.status_msg = Some("No selection to save".to_string());
                    self.dirty = true;
                    return;
                };
                let fname = format!("{stem}-selection.bin");
                if let Some(path) = rfd::FileDialog::new()
                    .set_title("Save selection")
                    .set_file_name(&fname)
                    .save_file()
                {
                    let ed = self.editor();
                    if let Ok(mut f) = File::create(&path) {
                        let _ = ed.doc.write_range(start, end - start, &mut f);
                        self.push_recent(&path);
                    }
                }
            }
            Action::ImportIntel | Action::ImportSRecord | Action::ImportEtl => {
                let Some(p) = rfd::FileDialog::new().set_title("Import").pick_file() else {
                    return;
                };
                let Ok(text) = std::fs::read_to_string(&p) else {
                    self.dialog = Some(Dialog::Error {
                        text: format!("Cannot read {}", p.display()),
                    });
                    return;
                };
                let res = match action {
                    Action::ImportIntel => hhd_core::formats::import_intel_hex(&text),
                    Action::ImportSRecord => hhd_core::formats::import_srecord(&text),
                    _ => hhd_core::formats::import_etl(&text),
                };
                match res {
                    Ok(doc) => {
                        self.tabs.push(Editor::new(doc));
                        self.active = self.tabs.len() - 1;
                        self.dirty = true;
                    }
                    Err(e) => {
                        self.dialog = Some(Dialog::Error { text: e });
                    }
                }
            }
            Action::ExportIntel | Action::ExportSRecord | Action::ExportC => {
                let Some(path) = rfd::FileDialog::new().set_title("Export").save_file() else {
                    return;
                };
                let Ok(mut f) = File::create(&path) else {
                    self.dialog = Some(Dialog::Error {
                        text: format!("Cannot create {}", path.display()),
                    });
                    return;
                };
                let ed = self.editor();
                let (start, end) = ed.selection_bytes().unwrap_or((0, ed.len()));
                let len = end - start;
                let r = match action {
                    Action::ExportIntel => hhd_core::formats::export_intel_hex(
                        &ed.doc,
                        start,
                        len,
                        start,
                        self.settings.export_intel_bpl,
                        &mut f,
                    ),
                    Action::ExportSRecord => hhd_core::formats::export_srecord(
                        &ed.doc,
                        start,
                        len,
                        start,
                        self.settings.export_srecord_bpl,
                        &mut f,
                    ),
                    _ => hhd_core::formats::export_c_array(
                        &ed.doc,
                        start,
                        len,
                        &path
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "data".into()),
                        src_bytes_per_line(
                            self.settings.export_src_chars_mode,
                            self.settings.export_src_chars,
                            self.settings.export_src_bytes,
                        ),
                        &mut f,
                    ),
                };
                if let Err(e) = r {
                    self.dialog = Some(Dialog::Error { text: e.to_string() });
                }
            }
            Action::Quit => self.request_quit(),
            Action::Undo => {
                let ed = &mut self.tabs[self.active];
                let mut edited = false;
                if let Some(hint) = ed.doc.undo() {
                    edited = true;
                    if let Some((pos, slot)) = hint {
                        ed.caret = pos.min(ed.len());
                        ed.slot = slot;
                    }
                }
                ed.anchor = None;
                ed.ensure_visible();
                if edited {
                    self.mark_template_stale();
                }
                self.dirty = true;
            }
            Action::Redo => {
                let ed = &mut self.tabs[self.active];
                let mut edited = false;
                if let Some(hint) = ed.doc.redo() {
                    edited = true;
                    if let Some((pos, slot)) = hint {
                        ed.caret = pos.min(ed.len());
                        ed.slot = slot;
                    }
                }
                ed.anchor = None;
                ed.ensure_visible();
                if edited {
                    self.mark_template_stale();
                }
                self.dirty = true;
            }
            Action::Cut => {
                self.copy_selection(qh);
                // Like Ctrl+X: size-changing cut goes through the gate.
                let ed = &mut self.tabs[self.active];
                if let Some((s, e)) = ed.selection_bytes() {
                    self.gate(PendingOp::DeleteRange(s, e - s));
                }
                self.dirty = true;
            }
            Action::Copy => self.copy_selection(qh),
            Action::CopyAs(fmt) => self.copy_as(qh, fmt),
            Action::CopyOffset => {
                let v = fmt_offset_case(
                    self.editor().caret,
                    self.settings.offset_base,
                    self.settings.hex_upper,
                );
                self.set_clipboard(qh, v);
            }
            Action::PasteInsert => self.paste_insert(conn),
            Action::PasteOverwrite => self.paste_overwrite(conn),
            Action::DeleteSel => {
                let ed = &mut self.tabs[self.active];
                if let Some((s, e)) = ed.selection_bytes() {
                    self.gate(PendingOp::DeleteRange(s, e - s));
                }
            }
            Action::DeleteForward => {
                // Context-menu Delete: selection, else the byte at
                // the caret (only at a nibble boundary, like Del).
                let ed = &mut self.tabs[self.active];
                if let Some((s, e)) = ed.selection_bytes() {
                    self.gate(PendingOp::DeleteRange(s, e - s));
                } else if ed.slot == 0 && ed.caret < ed.len() {
                    let p = ed.caret;
                    self.gate(PendingOp::DeleteRange(p, 1));
                }
            }
            Action::SelectAll => {
                let ed = &mut self.tabs[self.active];
                ed.anchor = Some(ed.len() * 2);
                ed.caret = 0;
                ed.slot = 0;
                self.dirty = true;
            }
            Action::InsertBytes => {
                self.dialog = Some(Dialog::InsertBytes {
                    pattern: "00".to_string(),
                    count: "256".to_string(),
                    error: String::new(),
                });
            }
            Action::FillSelection => {
                self.dialog = Some(Dialog::Fill {
                    passes: vec![WipePass::Hex(vec![0])],
                    selected: Some(0),
                    random: false,
                    hex: "00".to_string(),
                    lo: "0".to_string(),
                    hi: "255".to_string(),
                    error: String::new(),
                });
            }
            Action::SelectBlock => {
                let ed = self.editor();
                let (s, e) = ed
                    .selection_bytes()
                    .unwrap_or((ed.caret, ed.caret));
                self.dialog = Some(Dialog::SelectBlock {
                    start: fmt_offset_case(s, self.settings.offset_base, self.settings.hex_upper),
                    end: fmt_offset_case(
                        e.saturating_sub(1).max(s),
                        self.settings.offset_base,
                        self.settings.hex_upper,
                    ),
                    use_length: false,
                    base: self.settings.offset_base,
                    error: String::new(),
                });
            }
            Action::Goto => {
                let base = self.goto_base_mem.unwrap_or(self.settings.offset_base);
                let init = fmt_offset_case(
                    self.editor().caret,
                    base,
                    self.settings.hex_upper,
                );
                self.dialog = Some(Dialog::Goto {
                    input: init,
                    base,
                    relative: self.goto_rel_mem,
                    error: String::new(),
                });
            }
            Action::GotoOffset(off) => {
                let ed = &mut self.tabs[self.active];
                ed.caret = off.min(ed.len());
                ed.slot = 0;
                ed.anchor = None;
                ed.ensure_visible();
                self.dirty = true;
            }
            Action::FindOpen => {
                self.dialog = Some(Dialog::Find {
                    state: self.find.clone(),
                    error: false,
                    status: String::new(),
                });
            }
            Action::ReplaceOpen => {
                self.dialog = Some(Dialog::Replace {
                    state: self.find.clone(),
                    error: false,
                    status: String::new(),
                });
            }
            Action::FindNext => self.do_find_next(true),
            Action::FindPrev => self.do_find_next(false),
            Action::GenerateChecksums => {
                // Analysis > Checksums... opens the Generate dialog.
                self.open_generate_dialog();
            }
            Action::CopyChecksum => self.copy_checksum_row(qh),
            Action::DeleteChecksumRow => self.delete_checksum_row(),
            Action::Statistics => {
                if self.stats_freq.is_none() && self.stats_rx.is_none() {
                    self.spawn_stats();
                }
                self.toggle_results_pane(2, true);
            }
            Action::SearchHitJump(off, len) => {
                self.select_range_caret_first(off, len as u64);
            }
            Action::LoadTemplate => self.load_template_dialog(),
            Action::CloseTemplate => self.close_template(),
            Action::CompareOpen => {
                let src1 = self
                    .editor()
                    .doc
                    .path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                let src2 = self
                    .tabs
                    .iter()
                    .enumerate()
                    .find(|(i, t)| *i != self.active && t.doc.path().is_some())
                    .and_then(|(_, t)| t.doc.path().map(|p| p.display().to_string()))
                    .unwrap_or_default();
                self.dialog = Some(Dialog::Compare {
                    src1,
                    src2,
                    vertical: true,
                    scope_all: true,
                });
            }
            Action::EndCompare => {
                self.compare = None;
                self.compare_panes = None;
                self.dirty = true;
            }
            Action::SplitOpen => {
                let src = self
                    .editor()
                    .doc
                    .path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                self.dialog = Some(Dialog::Split {
                    src,
                    base: String::new(),
                    numbered: true,
                    preset: 0,
                    custom: "1".to_string(),
                    unit: 1,
                });
            }
            Action::ConcatOpen => {
                self.dialog = Some(Dialog::Concat {
                    files: Vec::new(),
                    selected: None,
                    output: String::new(),
                    scroll: 0.0,
                });
            }
            Action::ShredderOpen => {
                // HxD flow: pick the files first, then configure passes.
                if let Some(picked) = rfd::FileDialog::new()
                    .set_title("Delete files (IRREVOCABLY)")
                    .pick_files()
                {
                    if !picked.is_empty() {
                        self.dialog = Some(Dialog::Wipe {
                            files: picked,
                            passes: vec![WipePass::Hex(vec![0])],
                            selected: Some(0),
                            random: false,
                            hex: "00".to_string(),
                            lo: "0".to_string(),
                            hi: "255".to_string(),
                            error: String::new(),
                        });
                    }
                }
            }
            Action::Options => self.open_options_dialog(0),
            Action::OptionsInspectorPage => self.open_options_dialog(3),
            Action::About => {
                self.dialog = Some(Dialog::About);
            }
            Action::Info(text) => {
                self.dialog = Some(Dialog::Info { text: text.to_string() });
            }
            Action::OpenRamPicker => {
                let processes = hhd_core::list_processes();
                self.dialog = Some(Dialog::RamOpen {
                    processes,
                    selected: 0,
                    hide_unreadable: true,
                    scroll: 0.0,
                    prefix: String::new(),
                    filter: String::new(),
                });
            }
            Action::MemorySections => {
                if !self.editor().doc.is_ram() {
                    self.dialog = Some(Dialog::Info {
                        text: "Memory sections are available in RAM documents only.\nOpen main memory first (Tools > Open main memory...).".to_string(),
                    });
                    self.dirty = true;
                } else {
                    let caret = self.editor().caret;
                    let regions: Vec<_> = self
                        .editor()
                        .doc
                        .ram_regions()
                        .iter()
                        .filter(|r| r.committed)
                        .cloned()
                        .collect();
                    let selected = regions
                        .iter()
                        .position(|r| caret >= r.base && caret < r.end)
                        .or_else(|| regions.iter().position(|r| r.readable))
                        .unwrap_or(0);
                    let scroll = selected.saturating_sub(3) as f64;
                    self.dialog = Some(Dialog::MemorySections {
                        regions,
                        selected,
                        scroll,
                    });
                }
            }
            Action::BytesPerRowOpen => {
                self.dialog = Some(Dialog::BytesPerRow {
                    input: self.settings.bytes_per_row.to_string(),
                });
            }
            Action::Refresh => {
                if self.editor().doc.is_ram() {
                    // RAM F5: drop the page cache (edits stay buffered).
                    self.tabs[self.active].doc.refresh_ram();
                    self.status_msg = Some("Refreshed".to_string());
                    self.dirty = true;
                } else {
                    // F5 (HxD Refresh): reload from disk if unmodified,
                    // preserving the caret.
                    let path = self.editor().doc.path().map(|p| p.to_path_buf());
                    if self.editor().doc.is_modified() {
                        self.status_msg = Some("Refresh skipped: unsaved changes".to_string());
                    } else if let Some(p) = path {
                        match HexDocument::open_path(&p) {
                            Ok(doc) => {
                                let ed = &mut self.tabs[self.active];
                                ed.caret = ed.caret.min(doc.len());
                                ed.doc = doc;
                                ed.anchor = None;
                                ed.slot = 0;
                                ed.scroll_row = 0;
                                ed.ensure_visible();
                                self.mark_template_stale();
                                self.status_msg = Some("Refreshed".to_string());
                            }
                            Err(e) => {
                                self.dialog = Some(Dialog::Error {
                                    text: format!("Refresh failed:\n{e}"),
                                });
                            }
                        }
                    }
                    self.dirty = true;
                }
            }
            Action::ToggleInsertMode => {
                let ed = &mut self.tabs[self.active];
                ed.insert_mode = !ed.insert_mode;
                self.dirty = true;
            }
            Action::ConfirmChoice(choice) => {
                // The answered confirm dialog is done; handlers may
                // install a follow-up dialog (gated op, next prompt).
                self.dialog = None;
                match self.confirm_kind.take() {
                    Some(ConfirmKind::SizeChange(op)) => {
                        if choice == 0 {
                            // dont-ask checkbox lives in the dialog; it was
                            // applied when the button was pressed.
                            self.apply_pending(op);
                        }
                    }
                    Some(ConfirmKind::CloseTab(i)) => match choice {
                        0 => {
                            if self.tabs[i].doc.is_ram() {
                                // RAM: direct-write warning first, then
                                // flush + close (RamSave handler).
                                self.save_ram_flow(Some(i));
                            } else {
                                // Save, then close if save succeeded
                                self.save_active();
                                if !self.tabs[i].doc.is_modified() {
                                    self.close_tab_now(i);
                                }
                            }
                        }
                        1 => self.close_tab_now(i),
                        _ => {}
                    },
                    Some(ConfirmKind::RamSave { close_idx }) => {
                        if choice == 0 {
                            let idx = close_idx.unwrap_or(self.active);
                            match self.tabs[idx].doc.flush_ram() {
                                Ok(()) => {
                                    self.status_msg = Some("Saved".to_string());
                                    if close_idx.is_some() {
                                        self.close_tab_now(idx);
                                    }
                                }
                                Err(e) => {
                                    self.dialog = Some(Dialog::Error {
                                        text: format!("Cannot save:\n{e}"),
                                    });
                                }
                            }
                        }
                        self.dirty = true;
                    }
                    Some(ConfirmKind::TemplateLoad { path }) => {
                        if choice == 0 {
                            self.apply_template_path(path);
                        }
                    }
                    Some(ConfirmKind::Quit) => {
                        if choice == 0 {
                            self.running = false;
                        }
                    }
                    Some(ConfirmKind::CloseAll) => {
                        if choice == 0 {
                            self.tabs = vec![Editor::new(HexDocument::new_empty())];
                            self.active = 0;
                            self.compare = None;
                            self.compare_panes = None;
                            self.dirty = true;
                        }
                    }
                    Some(ConfirmKind::PromptReplace { off, old_len, replacement, find }) => {
                        match choice {
                            0 => {
                                // Yes: replace this occurrence, then keep
                                // prompting at the next hit (HxD model).
                                // Size-changing replacements first get the
                                // replace-specific size confirm.
                                self.find = (*find).clone();
                                let same = replacement.len() as u64 == old_len;
                                if same || !self.settings.ask_on_size_change {
                                    let op = PendingOp::ReplaceOne {
                                        off,
                                        old_len,
                                        replacement,
                                    };
                                    self.apply_pending(op);
                                    self.do_replace_next(prompt_continue(&self.find));
                                } else {
                                    self.confirm_kind = Some(ConfirmKind::PromptReplaceSize {
                                        off,
                                        old_len,
                                        replacement,
                                        find,
                                        continue_prompt: true,
                                    });
                                    self.dialog = Some(Dialog::Confirm {
                                        message: "This replace operation changes the file size. Do you want to proceed?".into(),
                                        buttons: vec!["OK".into(), "Cancel".into()],
                                        dont_ask: false,
                                    });
                                }
                            }
                            1 => {
                                // No: skip this occurrence and end the
                                // prompted session (HxD: caret past match).
                                self.find = (*find).clone();
                                let ed = &mut self.tabs[self.active];
                                ed.anchor = None;
                                ed.caret = (off + old_len).min(ed.len());
                                ed.slot = 0;
                                ed.ensure_visible();
                            }
                            3 => {
                                // All: replace current + all remaining.
                                self.find = (*find).clone();
                                self.prompt_replace_all(off, replacement);
                            }
                            _ => {}
                        }
                    }
                    Some(ConfirmKind::PromptReplaceSize { off, old_len, replacement, find, continue_prompt }) => {
                        if choice == 0 {
                            self.find = (*find).clone();
                            self.apply_pending(PendingOp::ReplaceOne {
                                off,
                                old_len,
                                replacement,
                            });
                            if continue_prompt {
                                self.do_replace_next(prompt_continue(&self.find));
                            }
                        }
                    }
                    Some(ConfirmKind::PromptReplaceAllSize { batch }) => {
                        if choice == 0 {
                            self.apply_prompt_batch(batch);
                        }
                    }
                    None => {}
                }
                self.dirty = true;
            }
        }
    }

    /// Record a pointer enter (device + latest enter serial,
    /// which set_shape/set_cursor must use).
    fn note_pointer_enter(&mut self, pointer: &wl_pointer::WlPointer, qh: &QueueHandle<Self>, serial: u32) {
        if let Some(d) = self.cursor_devices.iter_mut().find(|d| &d.pointer == pointer) {
            d.enter_serial = serial;
            return;
        }
        if let Some(manager) = self.cursor_shape_manager.clone() {
            let device = manager.get_pointer(pointer, qh, ());
            self.cursor_devices.push(CursorDevice {
                pointer: pointer.clone(),
                device,
                enter_serial: serial,
                shape: None,
            });
        }
    }

    /// Set the pointer cursor shape for the current position:
    /// text beam over the editor and text fields, arrow
    /// elsewhere. Without this the compositor keeps whatever
    /// shape the previous surface set (sticky I-beam bug).
    fn update_pointer_cursor(
        &mut self,
        pointer: &wl_pointer::WlPointer,
        conn: &Connection,
        qh: &QueueHandle<Self>,
        force: bool,
    ) {
        let (x, y) = self.ui.pointer;
        let in_text = self.ui.text_rects.iter().any(|r| r.contains(x, y));
        let in_link = self.ui.click_rects.iter().any(|r| r.contains(x, y));
        // CSD frame edges win over widget cursors: show the resize
        // cursor so the (invisible) grab zone is discoverable.
        let edge_shape = if self.use_csd() && !self.toplevel_maximized {
            let (ww, wh) = (self.size.0 as f64, self.size.1 as f64);
            let ew = CSD_EDGE_W;
            let l = x < ew;
            let r = x >= ww - ew;
            let t = y < ew;
            let b = y >= wh - ew;
            if (l && t) || (r && b) {
                Some(CursorShape::NwseResize)
            } else if (r && t) || (l && b) {
                Some(CursorShape::NeswResize)
            } else if l || r {
                Some(CursorShape::EwResize)
            } else if t || b {
                Some(CursorShape::NsResize)
            } else {
                None
            }
        } else {
            None
        };
        // Topmost (last pushed) waygui cursor rect: fields register
        // Text, splitters register resize shapes, dialogs/menus/combo
        // lists register Default so they mask the editor beneath.
        let cursor_at = self
            .ui
            .cursor_rects
            .iter()
            .rev()
            .find(|(r, _)| r.contains(x, y))
            .map(|(_, k)| *k);
        let desired = if let Some(s) = edge_shape {
            s
        } else if let Some(kind) = cursor_at {
            match kind {
                CursorKind::Text => CursorShape::Text,
                CursorKind::Pointer => CursorShape::Pointer,
                CursorKind::EwResize => CursorShape::EwResize,
                CursorKind::NsResize => CursorShape::NsResize,
                CursorKind::NwseResize => CursorShape::NwseResize,
                CursorKind::NeswResize => CursorShape::NeswResize,
                _ => CursorShape::Arrow,
            }
        } else if in_text || (self.dialog.is_none() && self.editor_rect.contains(x, y)) {
            CursorShape::Text
        } else if in_link {
            CursorShape::Pointer
        } else {
            CursorShape::Arrow
        };
        // Preferred: cursor-shape-v1 set_shape (no buffer
        // surface). Serial must be this pointer's latest
        // enter serial.
        if self.cursor_shape_manager.is_some() {
            let pos = self
                .cursor_devices
                .iter()
                .position(|d| &d.pointer == pointer);
            if let Some(pos) = pos {
                let d = &mut self.cursor_devices[pos];
                if !force && d.shape == Some(desired) {
                    return;
                }
                if d.enter_serial == 0 {
                    return;
                }
                let shape = match desired {
                    CursorShape::Arrow => CursorShapeEnum::Default,
                    CursorShape::Text => CursorShapeEnum::Text,
                    CursorShape::Pointer => CursorShapeEnum::Pointer,
                    CursorShape::EwResize => CursorShapeEnum::EwResize,
                    CursorShape::NsResize => CursorShapeEnum::NsResize,
                    CursorShape::NwseResize => CursorShapeEnum::NwseResize,
                    CursorShape::NeswResize => CursorShapeEnum::NeswResize,
                };
                d.device.set_shape(d.enter_serial, shape);
                d.shape = Some(desired);
                if std::env::var_os("HHD_CURSOR_DEBUG").is_some() {
                    eprintln!(
                        "cursor: set_shape {desired:?} serial={} pos=({x:.0},{y:.0}) force={force}",
                        d.enter_serial
                    );
                }
                self.cursor_shape = Some(desired);
                return;
            }
        }
        if !force && self.cursor_shape == Some(desired) && self.cursor_surface.is_some() {
            return;
        }
        let Some(shm) = self.shm.clone() else {
            return;
        };
        let Some(compositor) = self.compositor.clone() else {
            return;
        };
        if self.cursor_theme.is_none() {
            // Nominal logical size: the compositor applies
            // output scaling to cursor buffers itself, so
            // multiplying by the output scale here doubles
            // the rendered pointer. XCURSOR_SIZE (read by
            // load_or) still overrides when set.
            self.cursor_theme =
                wayland_cursor::CursorTheme::load_or(conn, shm, "default", 24).ok();
        }
        let Some(theme) = self.cursor_theme.as_mut() else {
            return;
        };
        let name = match desired {
            CursorShape::Arrow => "left_ptr",
            CursorShape::Text => "xterm",
            CursorShape::Pointer => "pointer",
            CursorShape::EwResize => "ew-resize",
            CursorShape::NsResize => "ns-resize",
            CursorShape::NwseResize => "nwse-resize",
            CursorShape::NeswResize => "nesw-resize",
        };
        let mut grabbed = theme.get_cursor(name).map(|c| {
            let img = &c[0];
            (img.clone(), img.hotspot())
        });
        if grabbed.is_none() {
            grabbed = theme.get_cursor("left_ptr").map(|c| {
                let img = &c[0];
                (img.clone(), img.hotspot())
            });
        }
        let Some((buffer, hotspot)) = grabbed else {
            if std::env::var_os("HHD_CURSOR_DEBUG").is_some() {
                eprintln!("cursor: no cursor image for {desired:?}");
            }
            return;
        };
        if std::env::var_os("HHD_CURSOR_DEBUG").is_some() {
            eprintln!(
                "cursor: set {desired:?} serial={} hotspot={hotspot:?} pos=({x:.0},{y:.0}) force={force}",
                self.serial
            );
        }
        if self.cursor_surface.is_none() {
            self.cursor_surface = Some(compositor.create_surface(qh, ()));
        }
        let surface = self.cursor_surface.as_ref().unwrap();
        // Attach before set_cursor: the compositor snapshots
        // the surface buffer at set_cursor time, so attaching
        // first is what makes the new shape (not the shape
        // inherited from the previous surface) take effect.
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        // KWin only accepts the latest wl_pointer.enter serial
        // here (focusedSerial); self.serial drifts to button
        // serials after clicks and would be ignored, sticking
        // the previous shape (e.g. I-beam over the menu bar).
        let serial = if self.last_enter_serial != 0 {
            self.last_enter_serial
        } else {
            self.serial
        };
        pointer.set_cursor(serial, Some(surface), hotspot.0 as i32, hotspot.1 as i32);
        self.cursor_shape = Some(desired);
    }

    /// Alt+F7 / Shift+Alt+F7: cycle keyboard focus between the
    /// visible tool panes (Win32 cycle_tool_window).
    fn cycle_tool_window(&mut self, forward: bool) {
        let mut order = vec![ToolFocus::Editor];
        if self.settings.show_inspector {
            order.push(ToolFocus::Inspector);
        }
        if self.search_dock_open {
            order.push(ToolFocus::Results);
        }
        let idx = order.iter().position(|&f| f == self.tool_focus).unwrap_or(0);
        let len = order.len();
        self.tool_focus = if forward {
            order[(idx + 1) % len]
        } else if idx == 0 {
            order[len - 1]
        } else {
            order[idx - 1]
        };
    }

    // ---- keyboard ----

    fn on_key(
        &mut self,
        qh: &QueueHandle<Self>,
        conn: &Connection,
        sym: u32,
        ctrl: bool,
        shift: bool,
        alt: bool,
        utf8: &str,
    ) {
        use xkbcommon::xkb::keysyms::*;
        // Ctrl+Shift+S arrives as keysym 'S'; normalize to lowercase
        // so letter matches below work with modifiers held.
        let sym = if (0x41..=0x5a).contains(&sym) { sym + 32 } else { sym };
        // status_msg persists until overwritten.
        // Editor context-menu keyboard handling (no modifiers):
        // Up/Down move the highlight (wrapping incl. disabled
        // rows), Enter/Space activates only when enabled.
        if !ctrl && !alt && !shift
            && self
                .ctx_menu
                .as_ref()
                .is_some_and(|c| matches!(c.kind, CtxKind::Editor | CtxKind::ChecksumRow))
        {
            use xkbcommon::xkb::keysyms::*;
            match sym {
                s if s == KEY_Escape => {
                    self.ctx_menu = None;
                    self.dirty = true;
                    return;
                }
                s if s == KEY_Up => {
                    self.ctx_move_highlight(-1);
                    self.dirty = true;
                    return;
                }
                s if s == KEY_Down => {
                    self.ctx_move_highlight(1);
                    self.dirty = true;
                    return;
                }
                s if s == KEY_Return || s == KEY_KP_Enter || s == KEY_space => {
                    let act = self.ctx_menu.as_ref().and_then(|ctx| {
                        ctx.highlight.and_then(|i| match ctx.items.get(i) {
                            Some(CtxItem::Act {
                                enabled: true, act, ..
                            }) => Some(*act),
                            _ => None,
                        })
                    });
                    if let Some(act) = act {
                        self.ctx_execute(&act);
                        self.ctx_menu = None;
                    }
                    self.dirty = true;
                    return;
                }
                _ => {}
            }
        }
        if ctrl && alt {
            match sym {
                s if s == KEY_d => {
                    self.settings.show_inspector = !self.settings.show_inspector;
                    save_settings(&self.settings);
                    self.dirty = true;
                }
                s if s == KEY_c => self.toggle_results_pane(0, false),
                s if s == KEY_o => self.actions.push(Action::Options),
                s if s == KEY_s => {
                    self.toggle_results_pane(1, false);
                }
                _ => {}
            }
            return;
        }
        if ctrl {
            // Bookmarks: Ctrl+0-9 go, Ctrl+Shift+0-9 set (HxD).
            // Shifted digits arrive as symbols (! @ # ...), plain
            // digits as '0'..'9'; keypad digits are 0xffb0.. .
            let digit: Option<usize> = match sym {
                0x30..=0x39 => Some((sym - 0x30) as usize),
                0xffb0..=0xffb9 => Some((sym - 0xffb0) as usize),
                0x21 => Some(1),
                0x40 => Some(2),
                0x23 => Some(3),
                0x24 => Some(4),
                0x25 => Some(5),
                0x5e => Some(6),
                0x26 => Some(7),
                0x2a => Some(8),
                0x28 => Some(9),
                0x29 => Some(0),
                _ => None,
            };
            if let Some(i) = digit {
                if shift {
                    let pos = {
                        let ed = &mut self.tabs[self.active];
                        ed.bookmarks[i] = Some(ed.caret);
                        ed.caret
                    };
                    self.status_msg =
                        Some(format!("Bookmark {i} set at 0x{pos:X}"));
                } else {
                    let target = self.tabs[self.active].bookmarks[i];
                    if let Some(off) = target {
                        let ed = &mut self.tabs[self.active];
                        ed.caret = off.min(ed.len());
                        ed.slot = 0;
                        ed.anchor = None;
                        ed.ensure_visible();
                    }
                }
                self.dirty = true;
                return;
            }
            match sym {
                s if s == KEY_q => self.actions.push(Action::Quit),
                s if s == KEY_s && shift => self.actions.push(Action::SaveAs),
                s if s == KEY_m && shift => self.actions.push(Action::OpenRamPicker),
                s if s == KEY_s => self.actions.push(Action::Save),
                s if s == KEY_o => self.actions.push(Action::Open),
                s if s == KEY_n => self.actions.push(Action::New),
                s if s == KEY_w || s == KEY_F4 => {
                    let i = self.active;
                    self.request_close_tab(i);
                }
                s if s == KEY_Tab => {
                    let n = self.tabs.len();
                    if n > 0 {
                        self.active = (self.active + 1) % n;
                        self.dirty = true;
                    }
                }
                s if s == KEY_ISO_Left_Tab => {
                    let n = self.tabs.len();
                    if n > 0 {
                        self.active = (self.active + n - 1) % n;
                        self.dirty = true;
                    }
                }
                s if s == KEY_z && !shift => self.actions.push(Action::Undo),
                s if s == KEY_y || (s == KEY_z && shift) => self.actions.push(Action::Redo),
                s if s == KEY_a => self.actions.push(Action::SelectAll),
                s if s == KEY_c => {
                    // Results focus on the Checksum tab copies the
                    // checksum row (HxD), not the editor selection.
                    if self.tool_focus == ToolFocus::Results
                        && self.search_dock_tab == 0
                        && self.checksum_row.is_some()
                        && self.checksum_row_selected
                    {
                        self.copy_checksum_row(qh);
                    } else {
                        self.copy_selection(qh);
                    }
                }
                s if s == KEY_x => {
                    self.copy_selection(qh);
                    let ed = &mut self.tabs[self.active];
                    if let Some((s, e)) = ed.selection_bytes() {
                        self.gate(PendingOp::DeleteRange(s, e - s));
                    }
                }
                s if s == KEY_v => self.paste_insert(conn),
                s if s == KEY_b => self.paste_overwrite(conn),
                s if s == KEY_f => self.actions.push(Action::FindOpen),
                s if s == KEY_h || s == KEY_r => self.actions.push(Action::ReplaceOpen),
                s if s == KEY_g => self.actions.push(Action::Goto),
                s if s == KEY_e => self.actions.push(Action::SelectBlock),
                s if s == KEY_k => self.actions.push(Action::CompareOpen),
                s if s == KEY_Insert => self.copy_selection(qh),
                s if s == KEY_Home => {
                    self.active_editor().move_byte_abs(0, 0, shift);
                    self.active_editor().ensure_visible();
                    self.dirty = true;
                }
                s if s == KEY_End => {
                    let l = self.editor().len();
                    self.active_editor().move_byte_abs(l, 0, shift);
                    self.active_editor().ensure_visible();
                    self.dirty = true;
                }
                s if s == KEY_Left => {
                    self.active_editor().move_slot(-1, shift);
                    self.active_editor().ensure_visible();
                    self.dirty = true;
                }
                s if s == KEY_Right => {
                    self.active_editor().move_slot(1, shift);
                    self.active_editor().ensure_visible();
                    self.dirty = true;
                }
                _ => {}
            }
            return;
        }
        if alt && sym == KEY_F7 {
            self.cycle_tool_window(!shift);
            self.dirty = true;
            return;
        }
        if alt && sym == KEY_Insert {
            let v = fmt_offset_case(
                self.editor().caret,
                self.settings.offset_base,
                self.settings.hex_upper,
            );
            self.set_clipboard(qh, v);
            return;
        }
        // Tool-window focus: arrows drive the inspector/results
        // selection instead of the editor caret (Esc returns).
        if !ctrl && !alt && self.tool_focus != ToolFocus::Editor {
            match self.tool_focus {
                ToolFocus::Inspector => {
                    let ed = &self.tabs[self.active];
                    let caret = ed.caret.min(ed.len());
                    let rows = apply_inspector_prefs(
                        inspect(&ed.doc, caret, self.inspector.endian, self.inspector.hex_basis),
                        &self.settings,
                    )
                    .len();
                    if rows > 0 {
                        let cur = self.inspector.selected.unwrap_or(0).min(rows - 1);
                        let next = match sym {
                            s if s == KEY_Up => cur.saturating_sub(1),
                            s if s == KEY_Down => (cur + 1).min(rows - 1),
                            s if s == KEY_Prior => cur.saturating_sub(10),
                            s if s == KEY_Next => (cur + 10).min(rows - 1),
                            s if s == KEY_Home => 0,
                            s if s == KEY_End => rows - 1,
                            _ => cur,
                        };
                        self.inspector.selected = Some(next);
                    }
                }
                ToolFocus::Results => {
                    if self.search_dock_tab == 0
                        && sym == KEY_Delete
                        && self.checksum_row.is_some()
                        && self.checksum_row_selected
                    {
                        self.delete_checksum_row();
                    } else if self.search_dock_tab == 1 && !self.search_results.is_empty() {
                        let rows = self.search_results.len();
                        let cur = self.search_selected_row.unwrap_or(0).min(rows - 1);
                        match sym {
                            s if s == KEY_Up => {
                                self.search_selected_row = Some(cur.saturating_sub(1))
                            }
                            s if s == KEY_Down => {
                                self.search_selected_row = Some((cur + 1).min(rows - 1))
                            }
                            s if s == KEY_Prior => {
                                self.search_selected_row = Some(cur.saturating_sub(10))
                            }
                            s if s == KEY_Next => {
                                self.search_selected_row = Some((cur + 10).min(rows - 1))
                            }
                            s if s == KEY_Home => self.search_selected_row = Some(0),
                            s if s == KEY_End => self.search_selected_row = Some(rows - 1),
                            s if s == KEY_Return || s == KEY_KP_Enter => {
                                let (off, len) = self.search_results[cur];
                                self.actions.push(Action::SearchHitJump(off, len));
                            }
                            _ => {}
                        }
                    } else if self.search_dock_tab == 3 {
                        // Visible rows only: collapsed subtrees are
                        // skipped. Left/Right collapse/expand or
                        // move to parent/child; Enter/Space toggles
                        // a parent (Enter on a leaf re-selects it).
                        let resolved = {
                            let ed = self.editor();
                            ed.template.as_ref().and_then(|state| {
                                if state.rows.is_empty() {
                                    None
                                } else {
                                    let visible = template_pane::visible_row_indices(
                                        &state.rows,
                                        &state.collapsed,
                                    );
                                    let cur = template_pane::resolve_selection(
                                        &state.rows,
                                        &state.collapsed,
                                        self.template_selected_row,
                                    )
                                    .unwrap_or(visible[0]);
                                    Some((cur, visible))
                                }
                            })
                        };
                        if let Some((cur, visible)) = resolved {
                            let pos =
                                visible.iter().position(|&i| i == cur).unwrap_or(0);
                            let last = visible.len() - 1;
                            match sym {
                                s if s == KEY_Up => {
                                    self.template_row_selected(
                                        visible[pos.saturating_sub(1)],
                                    )
                                }
                                s if s == KEY_Down => {
                                    self.template_row_selected(
                                        visible[(pos + 1).min(last)],
                                    )
                                }
                                s if s == KEY_Prior => {
                                    self.template_row_selected(
                                        visible[pos.saturating_sub(10)],
                                    )
                                }
                                s if s == KEY_Next => {
                                    self.template_row_selected(
                                        visible[(pos + 10).min(last)],
                                    )
                                }
                                s if s == KEY_Home => {
                                    self.template_row_selected(visible[0])
                                }
                                s if s == KEY_End => {
                                    self.template_row_selected(visible[last])
                                }
                                s if s == KEY_Left => {
                                    let next = self.tabs[self.active]
                                        .template
                                        .as_mut()
                                        .map_or(cur, |state| {
                                            template_pane::handle_left_key(
                                                &state.rows,
                                                &mut state.collapsed,
                                                cur,
                                            )
                                        });
                                    self.template_row_selected(next);
                                }
                                s if s == KEY_Right => {
                                    let next = self.tabs[self.active]
                                        .template
                                        .as_mut()
                                        .map_or(cur, |state| {
                                            template_pane::handle_right_key(
                                                &state.rows,
                                                &mut state.collapsed,
                                                cur,
                                            )
                                        });
                                    self.template_row_selected(next);
                                }
                                s if s == KEY_Return
                                    || s == KEY_KP_Enter
                                    || s == KEY_space =>
                                {
                                    let toggled = self.tabs[self.active]
                                        .template
                                        .as_mut()
                                        .map_or(false, |state| {
                                            template_pane::toggle_collapsed(
                                                &state.rows,
                                                &mut state.collapsed,
                                                cur,
                                            )
                                        });
                                    if toggled
                                        || sym == KEY_Return
                                        || sym == KEY_KP_Enter
                                    {
                                        self.template_row_selected(cur);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                ToolFocus::Editor => {}
            }
            if sym == KEY_Escape {
                self.tool_focus = ToolFocus::Editor;
            }
            self.dirty = true;
            return;
        }
        match sym {
            s if s == KEY_Escape => {
                self.active_editor().anchor = None;
                self.ctx_menu = None;
                self.ui.open_menu = None;
                self.ui.open_submenu = None;
                self.ui.open_combo = None;
                self.dirty = true;
            }
            s if s == KEY_Tab || s == KEY_ISO_Left_Tab => {
                let ed = &mut self.tabs[self.active];
                let opts = view_opts(&self.settings);
                let other_ok = if ed.text_col { opts.show_hex } else { opts.show_text };
                if other_ok {
                    ed.text_col = !ed.text_col;
                }
            }
            s if s == KEY_Left || s == KEY_Right => {
                let a = if shift {
                    Some(self.editor().anchor.unwrap_or_else(|| self.editor().caret_g()))
                } else {
                    None
                };
                self.active_editor().move_plain(if s == KEY_Left { -1 } else { 1 });
                self.active_editor().anchor = a.filter(|_| shift);
                if self.editor().anchor == Some(self.editor().caret_g()) {
                    self.active_editor().anchor = None;
                }
            }
            s if s == KEY_Up => self.move_rows(-1, shift),
            s if s == KEY_Down => self.move_rows(1, shift),
            s if s == KEY_Prior => {
                let r = self.editor().metrics.rows as i64;
                self.move_rows(-r, shift)
            }
            s if s == KEY_Next => {
                let r = self.editor().metrics.rows as i64;
                self.move_rows(r, shift)
            }
            s if s == KEY_Home => {
                if self.editor().doc.is_ram() {
                    let ed = self.editor();
                    let t = ed.va_row_start(ed.disp_row_of(ed.caret));
                    self.active_editor().move_byte_abs(t, 0, shift);
                } else {
                    let bpr = self.editor().metrics.bpr.max(1);
                    let c = self.editor().caret;
                    self.active_editor().move_byte_abs(c - c % bpr, 0, shift);
                }
            }
            s if s == KEY_End => {
                if self.editor().doc.is_ram() {
                    let ed = self.editor();
                    let bpr = ed.metrics.bpr.max(1);
                    let row_start = ed.va_row_start(ed.disp_row_of(ed.caret));
                    let mut end = (row_start + bpr).min(ed.len());
                    if let Some((s, l)) = ed
                        .doc
                        .defined_ranges()
                        .into_iter()
                        .find(|(s, l)| row_start >= *s && row_start < s + l)
                    {
                        end = end.min(s + l);
                    }
                    self.active_editor().move_byte_abs(end, 0, shift);
                } else {
                    let bpr = self.editor().metrics.bpr.max(1);
                    let c = self.editor().caret;
                    let end = (c - c % bpr + bpr).min(self.editor().len());
                    self.active_editor().move_byte_abs(end, 0, shift);
                }
            }
            s if s == KEY_Insert => {
                if shift {
                    self.paste_insert(conn);
                } else {
                    let ed = &mut self.tabs[self.active];
                    ed.insert_mode = !ed.insert_mode;
                }
            }
            s if s == KEY_BackSpace => {
                let ed = &mut self.tabs[self.active];
                if ed.selection().is_some() {
                    let (s, e) = ed.selection_bytes().unwrap();
                    self.gate(PendingOp::DeleteRange(s, e - s));
                } else if ed.slot == 1 {
                    // HxD: Backspace between nibbles is ignored.
                } else if ed.caret > 0 {
                    let p = ed.caret - 1;
                    self.gate(PendingOp::DeleteRange(p, 1));
                }
            }
            s if s == KEY_Delete => {
                let ed = &mut self.tabs[self.active];
                if ed.selection().is_some() {
                    let (s, e) = ed.selection_bytes().unwrap();
                    self.gate(PendingOp::DeleteRange(s, e - s));
                } else if ed.slot == 0 && ed.caret < ed.len() {
                    let p = ed.caret;
                    self.gate(PendingOp::DeleteRange(p, 1));
                }
            }
            s if s == KEY_F3 => {
                if shift {
                    self.do_find_next(false);
                } else {
                    self.do_find_direction();
                }
            }
            s if s == KEY_F5 => self.actions.push(Action::Refresh),
            s if s == KEY_F6 => self.compare_jump(shift),
            s if s == KEY_F10 && shift => {
                // Shift+F10: editor context menu at the caret.
                if let Some((x, y)) = self.editor().caret_screen_pos() {
                    let inside = self.editor().selection().is_some();
                    self.open_editor_ctx(x, y, inside);
                }
            }
            s if s == KEY_Return || s == KEY_KP_Enter => {
                // RAM sections: Enter inside a mapped section
                // folds/unfolds it.
                let c = self.editor().caret;
                self.active_editor().toggle_section_at(c);
            }
            _ => {
                if let Some(c) = utf8.chars().next() {
                    let ed = &mut self.tabs[self.active];
                    if ed.text_col {
                        if !c.is_control() {
                            self.type_text_gated(c);
                        }
                    } else if let Some(d) = c.to_digit(16) {
                        self.type_hex_gated(d as u8);
                    }
                }
            }
        }
        self.active_editor().ensure_visible();
        self.dirty = true;
    }

    fn type_hex_gated(&mut self, d: u8) {
        let ed = self.editor();
        if let Some((s, e)) = ed.selection_bytes() {
            self.gate(PendingOp::TypeOverSelection {
                start: s,
                end: e,
                hex_digit: Some(d),
                text_byte: None,
            });
            return;
        }
        let size_change = ed.caret >= ed.len() && ed.slot == 0
            || (ed.insert_mode && ed.slot == 0 && ed.caret < ed.len());
        if size_change {
            let pos = ed.caret;
            self.gate(PendingOp::InsertTyped { pos, byte: d << 4 });
        } else {
            self.active_editor().type_hex_digit(d);
            self.mark_template_stale();
        }
    }

    fn type_text_gated(&mut self, c: char) {
        let ed = self.editor();
        let Some(b) = encode_char(c, self.settings.charset) else {
            return;
        };
        if let Some((s, e)) = ed.selection_bytes() {
            self.gate(PendingOp::TypeOverSelection {
                start: s,
                end: e,
                hex_digit: None,
                text_byte: Some(b),
            });
        } else if ed.insert_mode || ed.caret >= ed.len() {
            let pos = ed.caret;
            self.gate(PendingOp::InsertBytesAt(pos, vec![b]));
        } else {
            let cs = self.settings.charset;
            self.tabs[self.active].type_text_char(c, cs);
            self.mark_template_stale();
        }
    }

    fn move_rows(&mut self, delta: i64, shift: bool) {
        if self.tabs[self.active].doc.is_ram() {
            let ed = &mut self.tabs[self.active];
            let total = ed.disp_total_rows();
            if total > 0 {
                let bpr = ed.metrics.bpr.max(1);
                let cur = ed.disp_row_of(ed.caret);
                let target_disp =
                    (cur as i64 + delta).clamp(0, total.saturating_sub(1) as i64) as u64;
                if let Some(row_start) =
                    ed.doc
                        .display_row_offset_exp(bpr, target_disp, &ed.collapsed_sections)
                {
                    let col = ed.caret % bpr;
                    let mut target = row_start + col;
                    if let Some((s, l)) = ed
                        .doc
                        .defined_ranges()
                        .into_iter()
                        .find(|(s, l)| row_start >= *s && row_start < s + l)
                    {
                        target = target.min(s + l);
                    }
                    let slot = ed.slot;
                    ed.move_byte_abs(target, slot, shift);
                    ed.ensure_visible();
                }
            }
            self.dirty = true;
            return;
        }
        let ed = &mut self.tabs[self.active];
        let bpr = ed.metrics.bpr.max(1) as i64;
        let slot = ed.slot;
        let b = (ed.caret as i64 + delta * bpr).clamp(0, ed.len() as i64) as u64;
        ed.move_byte_abs(b, slot, shift);
        ed.ensure_visible();
        self.dirty = true;
    }

    fn find_or_open_tab(&mut self, path: &Path) -> Option<usize> {
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.doc.path() == Some(path))
        {
            return Some(i);
        }
        match HexDocument::open_path(path) {
            Ok(doc) => {
                self.tabs.push(Editor::new(doc));
                self.push_recent(path);
                Some(self.tabs.len() - 1)
            }
            Err(e) => {
                self.dialog = Some(Dialog::Error {
                    text: format!("Cannot open {}: {e}", path.display()),
                });
                None
            }
        }
    }

    fn start_compare(&mut self, src1: &str, src2: &str, vertical: bool, scope_all: bool) {
        let Some(a) = self.find_or_open_tab(Path::new(src1.trim())) else {
            return;
        };
        let Some(b) = self.find_or_open_tab(Path::new(src2.trim())) else {
            return;
        };
        let scope = if scope_all {
            None
        } else {
            self.tabs[a].selection_bytes()
        };
        let diffs = compute_diffs(&self.tabs[a].doc, &self.tabs[b].doc, scope);
        self.active = a;
        let first = diffs.first().copied();
        let idx0 = first
            .and_then(|t| diffs.iter().position(|&d| d == t))
            .unwrap_or(0);
        self.compare = Some(CompareState {
            a,
            b,
            vertical,
            diffs,
            idx: idx0,
        });
        match first {
            Some(t) => self.compare_select(t),
            None => self.status_msg = Some("No differences".to_string()),
        }
        self.dirty = true;
    }

    /// Select the diff byte in both panes (HxD compare model).
    fn compare_select(&mut self, target: u64) {
        let Some(cmp) = self.compare.clone() else {
            return;
        };
        if let Some(c) = self.compare.as_mut() {
            c.idx = cmp.diffs.iter().position(|&d| d == target).unwrap_or(c.idx);
        }
        for tab in [cmp.a, cmp.b] {
            let ed = &mut self.tabs[tab];
            if target < ed.len() {
                ed.anchor = Some(target * 2);
                ed.caret = target;
                ed.slot = 1;
            } else {
                ed.anchor = None;
                ed.caret = ed.len();
                ed.slot = 0;
            }
            ed.ensure_visible();
        }
        self.dirty = true;
    }

    fn compare_jump(&mut self, backward: bool) {
        let Some(cmp) = self.compare.clone() else {
            return;
        };
        if cmp.diffs.is_empty() {
            self.status_msg = Some("No differences".to_string());
            self.dirty = true;
            return;
        }
        let caret = self.tabs[cmp.a].caret;
        let target = if backward {
            cmp.diffs
                .iter()
                .rev()
                .find(|&&d| d < caret)
                .copied()
                .unwrap_or(*cmp.diffs.last().unwrap())
        } else {
            cmp.diffs
                .iter()
                .find(|&&d| d > caret)
                .copied()
                .unwrap_or(cmp.diffs[0])
        };
        self.compare_select(target);
    }
}

/// Parse a text/uri-list payload into local file paths.
fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim().trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix("file://") else {
            continue;
        };
        // file://host/path — keep the path part for local hosts.
        let path_part = if let Some(idx) = rest.find('/') {
            &rest[idx..]
        } else {
            continue;
        };
        // Percent-decode.
        let bytes = path_part.as_bytes();
        let mut decoded: Vec<u8> = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16) {
                    decoded.push(v);
                    i += 3;
                    continue;
                }
            }
            decoded.push(bytes[i]);
            i += 1;
        }
        let p = PathBuf::from(String::from_utf8_lossy(&decoded).into_owned());
        if p.is_file() {
            out.push(p);
        }
    }
    out
}

fn prompt_continue(st: &FindState) -> bool {
    st.prompt_on_replace
}

/// Resolve a Go-to-dialog input to an absolute offset (HxD
/// semantics: End-relative counts back from the LAST byte).
fn goto_target(
    caret: u64,
    len: u64,
    base: OffsetBase,
    relative: GotoRel,
    input: &str,
) -> Result<hhd_core::document::GotoOutcome, String> {
    // HxD semantics (probed live, mirrors hhd-win32): the magnitude's
    // sign is ignored in every mode; Begin = absolute (EOF accepted),
    // Current = caret + magnitude, End = (len - 1) - magnitude with
    // overflow silently cancelling.
    let mode = match relative {
        GotoRel::Begin => hhd_core::document::GotoMode::Begin,
        GotoRel::Current => hhd_core::document::GotoMode::Current,
        GotoRel::End => hhd_core::document::GotoMode::End,
    };
    hhd_core::document::parse_goto(input, caret, len, base, mode)
}

/// Split-dialog size presets (HxD labels/values).
const SPLIT_PRESETS: [(&str, u64); 6] = [
    ("5¼-Floppy disk (1200 KiB)", 1200 * 1024),
    ("3½-Floppy disk (1440 KiB)", 1440 * 1024),
    ("Zip 100 disk (100 MiB)", 100 * 1024 * 1024),
    ("Zip 200 disk (200 MiB)", 200 * 1024 * 1024),
    ("CD-ROM (650 MiB)", 650 * 1024 * 1024),
    ("CD-ROM (700 MiB)", 700 * 1024 * 1024),
];

/// Split-dialog size units.
const SPLIT_UNITS: [(&str, u64); 4] = [("Bytes", 1), ("KiB", 1024), ("MiB", 1 << 20), ("GiB", 1 << 30)];

/// Preset Fill pass lists (HxD): Zerobytes = one 00 pass;
/// DoD Sanitizing = 00, FF, random.
fn fill_preset_passes(dod: bool) -> Vec<WipePass> {
    if dod {
        vec![
            WipePass::Hex(vec![0x00]),
            WipePass::Hex(vec![0xFF]),
            WipePass::Random(0, 255),
        ]
    } else {
        vec![WipePass::Hex(vec![0x00])]
    }
}

/// Parse the Fill dialog's pattern fields into a pass.
fn parse_fill_fields(
    random: bool,
    hex: &str,
    lo: &str,
    hi: &str,
) -> Result<WipePass, String> {
    if random {
        let lo: u8 = lo
            .trim()
            .parse()
            .map_err(|_| "Random range bounds must be numbers (0-255)".to_string())?;
        let hi: u8 = hi
            .trim()
            .parse()
            .map_err(|_| "Random range bounds must be numbers (0-255)".to_string())?;
        if lo > hi {
            return Err("Random range minimum must not exceed maximum".to_string());
        }
        Ok(WipePass::Random(lo, hi))
    } else {
        let p = parse_hex_pattern(hex.trim())?;
        if p.is_empty() {
            return Err("Enter a valid hex pattern, e.g. 00 FF".to_string());
        }
        Ok(WipePass::Hex(p))
    }
}

/// Load a pass into the Fill dialog fields.
fn load_fill_fields(
    p: &WipePass,
    random: &mut bool,
    hex: &mut String,
    lo: &mut String,
    hi: &mut String,
) {
    match p {
        WipePass::Hex(bytes) => {
            *random = false;
            *hex = bytes
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ");
        }
        WipePass::Random(l, h) => {
            *random = true;
            *lo = l.to_string();
            *hi = h.to_string();
        }
    }
}

/// Small xorshift RNG for random fill passes (mirrors the
/// Windows build's FillRng).
struct FillRng(u64);

impl FillRng {
    fn new(seed: u64) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self(
            nanos
                ^ ((std::process::id() as u64) << 32)
                ^ seed.wrapping_mul(0x2545_F491_4F6C_DD1D)
                | 1,
        )
    }

    fn byte(&mut self, lo: u8, hi: u8) -> u8 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        let span = (hi as u32 - lo as u32) + 1;
        lo + (x % span as u64) as u8
    }
}

/// Excerpt segments (hex before/hit/after, text before/hit/after)
/// for a search hit, hit centred in a 32-byte window (HxD model).
/// Truncate `s` to fit `max_w` (HxD listview ellipsis behaviour).
fn fit_text(ui: &Ui, s: &str, kind: FontKind, size: f64, max_w: f64) -> String {
    if ui.measure(s, kind, size) <= max_w {
        return s.to_string();
    }
    let avail = (max_w - ui.measure("...", kind, size)).max(0.0);
    let mut out = String::new();
    for ch in s.chars() {
        let next = format!("{out}{ch}");
        if ui.measure(&next, kind, size) > avail {
            break;
        }
        out = next;
    }
    out.push_str("...");
    out
}

fn search_excerpt(
    doc: &HexDocument,
    hit: u64,
    plen: usize,
    charset: TextCharset,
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
    let hex_part = |b: &[u8]| {
        b.iter()
            .map(|x| format!("{x:02X}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let txt_part = |b: &[u8]| b.iter().map(|x| display_char(*x, charset)).collect::<String>();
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
        (
            hex_part(&data),
            String::new(),
            String::new(),
            txt_part(&data),
            String::new(),
            String::new(),
        )
    }
}

/// Byte offsets where two documents differ (undefined/past-end
/// bytes compare as None), over `scope` or both whole documents.
fn compute_diffs(
    a: &HexDocument,
    b: &HexDocument,
    scope: Option<(u64, u64)>,
) -> Vec<u64> {
    let (start, end) = scope.unwrap_or((0, a.len().max(b.len())));
    let mut diffs = Vec::new();
    let mut off = start;
    while off < end {
        let n = 65536u64.min(end - off);
        let ia = a.read_range_info(off, n).unwrap_or_default();
        let ib = b.read_range_info(off, n).unwrap_or_default();
        for i in 0..n as usize {
            let ba = ia.get(i).filter(|x| !x.undefined).map(|x| x.value);
            let bb = ib.get(i).filter(|x| !x.undefined).map(|x| x.value);
            if ba != bb {
                diffs.push(off + i as u64);
            }
        }
        off += n;
    }
    diffs
}

// ---------------------------------------------------------------- drawing

impl App {
    fn clipboard_has_text(&self) -> bool {
        if self.own_clipboard && !self.clipboard_text.is_empty() {
            return true;
        }
        if let Some((_, mimes, _)) = &self.data_offer {
            return mimes.iter().any(|m| {
                m == "text/plain;charset=utf-8"
                    || m == "text/plain"
                    || m == "UTF8_STRING"
                    || m == "STRING"
            });
        }
        false
    }

    fn open_editor_ctx(&mut self, x: f64, y: f64, click_inside: bool) {
        let ed = self.editor();
        let undo = ed.doc.can_undo();
        let clip = self.clipboard_has_text();
        let delete_en = click_inside || ed.slot == 0;
        let items = vec![
            CtxItem::Act { label: "Undo", shortcut: "Ctrl+Z", enabled: undo, act: CtxAct::Undo },
            CtxItem::Sep,
            CtxItem::Act { label: "Cut", shortcut: "Ctrl+X", enabled: click_inside, act: CtxAct::Cut },
            CtxItem::Act { label: "Copy", shortcut: "Ctrl+C", enabled: click_inside, act: CtxAct::Copy },
            CtxItem::Act { label: "Paste insert", shortcut: "Ctrl+V", enabled: clip, act: CtxAct::PasteInsert },
            CtxItem::Act { label: "Paste write", shortcut: "Ctrl+B", enabled: clip, act: CtxAct::PasteOverwrite },
            CtxItem::Act { label: "Delete", shortcut: "Del", enabled: delete_en, act: CtxAct::DeleteForward },
            CtxItem::Sep,
            CtxItem::Act { label: "Fill selection...", shortcut: "", enabled: click_inside, act: CtxAct::Fill },
            CtxItem::Sep,
            CtxItem::Act { label: "Select block...", shortcut: "Ctrl+E", enabled: true, act: CtxAct::SelectBlock },
            CtxItem::Act { label: "Select all", shortcut: "Ctrl+A", enabled: true, act: CtxAct::SelectAll },
            CtxItem::Act { label: "Copy offset", shortcut: "Alt+Ins", enabled: true, act: CtxAct::CopyOffset },
        ];
        self.ctx_menu = Some(CtxMenu {
            kind: CtxKind::Editor,
            x,
            y,
            items,
            highlight: None,
        });
        self.dirty = true;
    }

    fn open_checksum_ctx(&mut self, x: f64, y: f64) {
        self.checksum_row_selected = true;
        self.ctx_menu = Some(CtxMenu {
            kind: CtxKind::ChecksumRow,
            x,
            y,
            items: vec![
                CtxItem::Act { label: "Copy", shortcut: "Ctrl+C", enabled: true, act: CtxAct::CopyChecksum },
                CtxItem::Act { label: "Copy with details", shortcut: "", enabled: true, act: CtxAct::CopyChecksumDetails },
                CtxItem::Act { label: "Delete", shortcut: "Del", enabled: true, act: CtxAct::DeleteChecksumRow },
            ],
            highlight: None,
        });
        self.dirty = true;
    }

    fn open_inspector_ctx(&mut self, x: f64, y: f64) {
        self.ctx_menu = Some(CtxMenu {
            kind: CtxKind::Inspector,
            x,
            y,
            items: vec![CtxItem::Act {
                label: "Options...",
                shortcut: "",
                enabled: true,
                act: CtxAct::Options,
            }],
            highlight: None,
        });
        self.dirty = true;
    }

    fn ctx_execute(&mut self, act: &CtxAct) {
        let a = match act {
            CtxAct::Undo => Action::Undo,
            CtxAct::Cut => Action::Cut,
            CtxAct::Copy => Action::Copy,
            CtxAct::PasteInsert => Action::PasteInsert,
            CtxAct::PasteOverwrite => Action::PasteOverwrite,
            CtxAct::DeleteForward => Action::DeleteForward,
            CtxAct::Fill => Action::FillSelection,
            CtxAct::SelectBlock => Action::SelectBlock,
            CtxAct::SelectAll => Action::SelectAll,
            CtxAct::CopyOffset => Action::CopyOffset,
            CtxAct::Options => Action::OptionsInspectorPage,
            CtxAct::CopyChecksum | CtxAct::CopyChecksumDetails => Action::CopyChecksum,
            CtxAct::DeleteChecksumRow => Action::DeleteChecksumRow,
        };
        self.actions.push(a);
    }

    fn ctx_move_highlight(&mut self, delta: i32) {
        if let Some(ctx) = &mut self.ctx_menu {
            let act_idx: Vec<usize> = ctx
                .items
                .iter()
                .enumerate()
                .filter_map(|(i, it)| {
                    if matches!(it, CtxItem::Act { .. }) {
                        Some(i)
                    } else {
                        None
                    }
                })
                .collect();
            if act_idx.is_empty() {
                ctx.highlight = None;
                return;
            }
            ctx.highlight = Some(match ctx.highlight {
                None => {
                    if delta < 0 {
                        *act_idx.last().unwrap()
                    } else {
                        act_idx[0]
                    }
                }
                Some(cur) => {
                    let pos = act_idx.iter().position(|&i| i == cur).unwrap_or(0) as i32;
                    act_idx[(pos + delta).rem_euclid(act_idx.len() as i32) as usize]
                }
            });
        }
    }

    /// Identifier run [A-Za-z0-9_] around `byte` (document-wide),
    /// for text-column double-click word selection.
    fn word_range_at(&self, byte: u64) -> Option<(u64, u64)> {
        let ed = self.editor();
        let cs = self.settings.charset;
        // HxD word characters: decoded char above space, except DEL.
        let is_word = |b: u8| {
            let c = decode_char(b, cs);
            c > ' ' && c != '\u{7f}'
        };
        let first = ed.doc.read_range(byte, 1).ok()?;
        if first.is_empty() || !is_word(first[0]) {
            return None;
        }
        let mut s = byte;
        let mut e = byte + 1;
        loop {
            let want = 8192u64.min(ed.len().saturating_sub(e));
            if want == 0 {
                break;
            }
            let chunk = ed.doc.read_range(e, want).unwrap_or_default();
            let mut n = 0usize;
            while n < chunk.len() && is_word(chunk[n]) {
                n += 1;
            }
            e += n as u64;
            if n < chunk.len() || e >= ed.len() {
                break;
            }
        }
        loop {
            if s == 0 {
                break;
            }
            let want = 8192u64.min(s);
            let start = s - want;
            let chunk = ed.doc.read_range(start, want).unwrap_or_default();
            let mut n = 0u64;
            while n < chunk.len() as u64 && is_word(chunk[chunk.len() - 1 - n as usize]) {
                n += 1;
            }
            s -= n;
            if n < want {
                break;
            }
        }
        Some((s, e))
    }

    /// Set a tab's scroll_row from a scrollbar pointer Y
    /// (ratio over the whole track, clamped to max scroll).
    fn scroll_from_sb(&mut self, tab: usize, py: f64) {
        let ed = &mut self.tabs[tab];
        let sb = ed.metrics.sb_rect;
        let total = ed.disp_total_rows();
        let max_scroll = total.saturating_sub(ed.metrics.rows);
        let ratio = ((py - sb.y) / sb.h.max(1.0)).clamp(0.0, 1.0);
        ed.scroll_row = ((ratio * total as f64) as u64).min(max_scroll);
    }

    fn word_select_at(&mut self, byte: u64) {
        let range = self.word_range_at(byte);
        let ed = &mut self.tabs[self.active];
        ed.text_col = true;
        match range {
            Some((s, e)) => {
                // HxD: anchor at run end, caret at run start.
                ed.anchor = Some(e * 2);
                ed.caret = s;
                ed.slot = 0;
            }
            None => {
                ed.anchor = None;
                ed.caret = byte;
                ed.slot = 0;
            }
        }
        ed.ensure_visible();
        self.dirty = true;
    }

    fn draw_ctx_menu(&mut self, ui: &mut Ui, win_w: f64, win_h: f64) {
        let Some(mut ctx) = self.ctx_menu.take() else {
            return;
        };
        let width = if ctx.kind == CtxKind::Editor { 215.0 } else { 150.0 };
        let item_h = 24.0;
        let height: f64 = ctx
            .items
            .iter()
            .map(|it| if matches!(it, CtxItem::Sep) { 9.0 } else { item_h })
            .sum();
        let x = ctx.x.min((win_w - width - 12.0).max(0.0));
        let y = ctx.y.min((win_h - height - 12.0).max(0.0));
        let rect = Rect::new(x, y, width + 8.0, height + 8.0);
        ui.block_press(rect);
        ui.panel_shadow(rect, 6.0);
        ui.fill_rrect(rect, 6.0, ui.st.palette.surface);
        ui.stroke_rrect(rect, 6.0, ui.st.palette.border, 1.0);
        let ix = x + 4.0;
        let iw = width;
        let saved = ui.st.claim_priority;
        ui.st.claim_priority = true;
        let mut chosen: Option<CtxAct> = None;
        let mut iy = y + 4.0;
        for (idx, item) in ctx.items.iter().enumerate() {
            match item {
                CtxItem::Sep => {
                    ui.hline(ix + 8.0, ix + iw - 8.0, iy + 4.5, ui.st.palette.border);
                    iy += 9.0;
                }
                CtxItem::Act {
                    label,
                    shortcut,
                    enabled,
                    act,
                } => {
                    let r = Rect::new(ix, iy, iw, item_h);
                    if ui.hovered(r) {
                        ctx.highlight = Some(idx);
                    }
                    if ctx.highlight == Some(idx) && *enabled {
                        ui.fill_rrect(Rect::new(r.x, r.y + 1.0, r.w, r.h - 2.0), 4.0, ui.st.palette.sel_bg);
                    }
                    let fg = if !*enabled { ui.st.palette.text_dim } else if ctx.highlight == Some(idx) { ui.st.palette.on_accent } else { ui.st.palette.text };
                    ui.text(r.x + 6.0, iy + (item_h - 16.0) / 2.0, label, FontKind::Sans, 13.0, fg);
                    if !shortcut.is_empty() {
                        let sw = ui.measure(shortcut, FontKind::Sans, 13.0);
                        ui.text(
                            ix + iw - sw - 8.0,
                            iy + (item_h - 16.0) / 2.0,
                            shortcut,
                            FontKind::Sans,
                            13.0,
                            fg,
                        );
                    }
                    if *enabled {
                        if let Some((px, py)) = ui.st.press {
                            if r.contains(px, py) {
                                ui.st.press_claimed = true;
                                ui.st.active = None;
                                chosen = Some(*act);
                            }
                        }
                    }
                    iy += item_h;
                }
            }
        }
        ui.st.claim_priority = saved;
        if let Some(act) = chosen {
            self.ctx_execute(&act);
            // ctx_menu stays None: closed.
        } else {
            self.ctx_menu = Some(ctx);
        }
    }

    fn build_menus(&self) -> Vec<MenuDef> {
        // Structure, labels, order and shortcut texts mirror the
        // Win32 canon menu (hhd-win32 build_menu + popup updates).
        let ed = self.editor();
        let can_undo = ed.doc.can_undo();
        let has_sel = ed.selection_bytes().is_some();
        let slot0 = ed.slot == 0;
        let clip_text = !self.clipboard_text.is_empty()
            || self.data_offer.as_ref().is_some_and(|(_, mimes, _)| {
                mimes.iter().any(|m| m.starts_with("text/plain"))
            });
        let cs = self.settings.charset;
        let mut recent_items = Vec::new();
        if self.settings.recent_files.is_empty() {
            recent_items.push(MenuItem::Action {
                label: "(none)".to_string(),
                shortcut: "",
                enabled: false,
                check: None,
            });
        }
        for p in &self.settings.recent_files {
            recent_items.push(MenuItem::action(&p.display().to_string(), ""));
        }
        let window_items: Vec<MenuItem> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let mut it = MenuItem::action(&format!("{}. {}", i + 1, t.menu_title()), "");
                if let MenuItem::Action { check, .. } = &mut it {
                    *check = Some(i == self.active);
                }
                it
            })
            .collect();
        vec![
            MenuDef {
                label: "File",
                items: vec![
                    MenuItem::action("New", "Ctrl+N"),
                    MenuItem::action("Open...", "Ctrl+O"),
                    MenuItem::action("Close", "Ctrl+F4"),
                    MenuItem::action("Save", "Ctrl+S"),
                    MenuItem::action("Save as...", "Ctrl+Shift+S"),
                    MenuItem::sep(),
                    MenuItem::action("Save all", ""),
                    MenuItem::action("Close all", ""),
                    MenuItem::sep(),
                    MenuItem::action_enabled("Save selection...", "", has_sel),
                    MenuItem::sep(),
                    MenuItem::sub("Import", vec![
                        MenuItem::action("Motorola S-Record...", ""),
                        MenuItem::action("Intel Hex...", ""),
                        MenuItem::action("ETL Extended...", ""),
                    ]),
                    MenuItem::sub("Export", vec![
                        MenuItem::action("Intel HEX...", ""),
                        MenuItem::action("Motorola S-Record...", ""),
                        MenuItem::action("C array...", ""),
                    ]),
                    MenuItem::sep(),
                    MenuItem::sub("Recent files", recent_items),
                    MenuItem::sep(),
                    MenuItem::action("Exit", ""),
                ],
            },
            MenuDef {
                label: "Edit",
                items: vec![
                    MenuItem::action_enabled("Undo", "Ctrl+Z", can_undo),
                    MenuItem::action_enabled("Cut", "Ctrl+X", has_sel),
                    MenuItem::action_enabled("Copy", "Ctrl+C", has_sel),
                    MenuItem::action_enabled("Paste insert", "Ctrl+V", clip_text),
                    MenuItem::action_enabled("Paste write", "Ctrl+B", clip_text),
                    MenuItem::action_enabled("Delete", "Del", has_sel || slot0),
                    MenuItem::sep(),
                    MenuItem::sub("Copy as", {
                        use hhd_core::copyas::CopyAsFormat as F;
                        let mut v: Vec<MenuItem> = [
                            ("Pascal", F::Pascal),
                            ("C", F::C),
                            ("C#", F::CSharp),
                            ("Java", F::Java),
                            ("Visual Basic .NET", F::VbNet),
                            ("PureBasic", F::PureBasic),
                        ]
                        .iter()
                        .map(|(l, _)| MenuItem::action(l, ""))
                        .collect();
                        v.push(MenuItem::sep());
                        for (l, _) in [
                            ("Editor view", F::EditorView),
                            ("HTML", F::Html),
                            ("Richtext", F::Rtf),
                            ("TeX", F::Tex),
                        ] {
                            v.push(MenuItem::action(l, ""));
                        }
                        v
                    }),
                    MenuItem::action("Insert bytes...", ""),
                    MenuItem::action_enabled("Fill selection...", "", has_sel),
                    MenuItem::sep(),
                    MenuItem::action("Select block...", "Ctrl+E"),
                    MenuItem::action("Select all", "Ctrl+A"),
                    MenuItem::action("Copy offset", "Alt+Ins"),
                ],
            },
            MenuDef {
                label: "Search",
                items: vec![
                    MenuItem::action("Find", "Ctrl+F"),
                    MenuItem::action("Replace...", "Ctrl+R"),
                    MenuItem::sep(),
                    MenuItem::action("Find again", "F3"),
                    MenuItem::action("Find again (reversed)", "Shift+F3"),
                    MenuItem::sep(),
                    MenuItem::action("Go to...", "Ctrl+G"),
                ],
            },
            MenuDef {
                label: "View",
                items: vec![
                    MenuItem::check("Adapt to window width", self.settings.adapt_width),
                    MenuItem::action("Bytes per row...", ""),
                    MenuItem::sep(),
                    MenuItem::sub("Text encoding", {
                        TextCharset::ALL
                            .iter()
                            .map(|c| MenuItem::radio(c.label(), *c == cs))
                            .collect()
                    }),
                    MenuItem::sub("Offset base", vec![
                        MenuItem::radio("Hexadecimal", self.settings.offset_base == OffsetBase::Hex),
                        MenuItem::radio("Decimal", self.settings.offset_base == OffsetBase::Decimal),
                        MenuItem::radio("Octal", self.settings.offset_base == OffsetBase::Octal),
                    ]),
                    MenuItem::sub("Visible columns", vec![
                        MenuItem::radio("Hex and text", self.settings.visible_columns == VisibleColumns::Both),
                        MenuItem::radio("Hex only", self.settings.visible_columns == VisibleColumns::HexOnly),
                        MenuItem::radio("Text only", self.settings.visible_columns == VisibleColumns::TextOnly),
                    ]),
                    MenuItem::sub("Byte group size", {
                        [1usize, 2, 4, 8, 16]
                            .iter()
                            .map(|&v| MenuItem::radio(&v.to_string(), self.settings.byte_group == v))
                            .collect()
                    }),
                    MenuItem::sep(),
                    MenuItem::check_sc("Data inspector", "Ctrl+Alt+D", self.settings.show_inspector),
                    MenuItem::check_sc("Checksums", "Ctrl+Alt+C", self.search_dock_open && self.search_dock_tab == 0),
                    MenuItem::check_sc("Search results", "Ctrl+Alt+S", self.search_dock_open && self.search_dock_tab == 1),
                    MenuItem::check("Template pane", self.search_dock_open && self.search_dock_tab == 3),
                    MenuItem::sep(),
                    MenuItem::action("Next tool window", "Alt+F7"),
                    MenuItem::action("Prev tool window", "Shift+Alt+F7"),
                    MenuItem::sep(),
                    MenuItem::action("Refresh", "F5"),
                ],
            },
            MenuDef {
                label: "Analysis",
                items: vec![
                    MenuItem::action("Statistics", ""),
                    MenuItem::action("Checksums...", ""),
                    MenuItem::sep(),
                    MenuItem::action("Load template...", ""),
                    MenuItem::action_enabled(
                        "Close template",
                        "",
                        self.editor().template.is_some(),
                    ),
                    MenuItem::sep(),
                    MenuItem::sub("Data comparison", vec![
                        MenuItem::action("Compare two files...", ""),
                        MenuItem::action_enabled("End data comparison", "", self.compare.is_some()),
                    ]),
                ],
            },
            MenuDef {
                label: "Tools",
                items: vec![
                    MenuItem::action("Open main memory...", "Shift+Ctrl+M"),
                    MenuItem::action("Memory sections...", ""),
                    MenuItem::action("Open disk...", "Shift+Ctrl+D"),
                    MenuItem::action("Open disk image...", "Shift+Ctrl+I"),
                    MenuItem::sep(),
                    MenuItem::sub("File tools", vec![
                        MenuItem::action("Concatenate...", ""),
                        MenuItem::action("Split...", ""),
                        MenuItem::sep(),
                        MenuItem::action("Wipe securely (Shredder)...", ""),
                    ]),
                    MenuItem::sep(),
                    MenuItem::action("Options...", "Ctrl+Alt+O"),
                ],
            },
            MenuDef {
                label: "Window",
                items: {
                    let mut v = vec![
                        MenuItem::action("Tile vertically", ""),
                        MenuItem::action("Tile horizontally", ""),
                        MenuItem::action("Cascade", ""),
                        MenuItem::sep(),
                        MenuItem::action("Activate document window", ""),
                        MenuItem::sep(),
                    ];
                    v.extend(window_items);
                    v
                },
            },
            MenuDef {
                label: "Help",
                items: vec![MenuItem::action("About", "")],
            },
        ]
    }
    fn map_menu_hit(&mut self, path: Vec<String>) {
        // Any menu selection closes the menu (HxD behaviour).
        self.ui.open_menu = None;
        self.ui.open_submenu = None;
        let p: Vec<&str> = path.iter().map(|s| s.as_str()).collect();
        let s = self.settings.clone();
        // View settings applied directly
        match p.as_slice() {
            ["View", "Data inspector"] => {
                self.settings.show_inspector = !s.show_inspector;
                save_settings(&self.settings);
                self.dirty = true;
                return;
            }
            ["View", "Adapt to window width"] => {
                self.settings.adapt_width = !s.adapt_width;
                save_settings(&self.settings);
                self.dirty = true;
                return;
            }
            ["View", "Checksums"] => {
                self.toggle_results_pane(0, false);
                return;
            }
            ["View", "Search results"] => {
                self.toggle_results_pane(1, false);
                return;
            }
            ["View", "Template pane"] => {
                self.toggle_results_pane(3, false);
                return;
            }
            ["View", "Next tool window"] => {
                self.cycle_tool_window(true);
                self.dirty = true;
                return;
            }
            ["View", "Prev tool window"] => {
                self.cycle_tool_window(false);
                self.dirty = true;
                return;
            }
            ["View", "Byte group size", v] => {
                if let Ok(n) = v.parse::<usize>() {
                    self.settings.byte_group = n;
                    save_settings(&self.settings);
                    self.dirty = true;
                }
                return;
            }
            ["View", "Text encoding", label] => {
                if let Some(cs) = TextCharset::ALL.iter().find(|c| c.label() == *label) {
                    self.settings.charset = *cs;
                    save_settings(&self.settings);
                    self.dirty = true;
                }
                return;
            }
            ["View", "Offset base", label] => {
                self.settings.offset_base = match *label {
                    "Decimal" => OffsetBase::Decimal,
                    "Octal" => OffsetBase::Octal,
                    _ => OffsetBase::Hex,
                };
                save_settings(&self.settings);
                self.dirty = true;
                return;
            }
            ["View", "Visible columns", label] => {
                self.settings.visible_columns = match *label {
                    "Hex only" => VisibleColumns::HexOnly,
                    "Text only" => VisibleColumns::TextOnly,
                    _ => VisibleColumns::Both,
                };
                // keep caret in a visible column
                let ed = &mut self.tabs[self.active];
                if self.settings.visible_columns == VisibleColumns::HexOnly {
                    ed.text_col = false;
                }
                if self.settings.visible_columns == VisibleColumns::TextOnly {
                    ed.text_col = true;
                }
                save_settings(&self.settings);
                self.dirty = true;
                return;
            }
            _ => {}
        }
        let action = match p.as_slice() {
            ["File", "New"] => Some(Action::New),
            ["File", "Open..."] => Some(Action::Open),
            ["File", "Close"] => Some(Action::CloseTab(self.active)),
            ["File", "Save"] => Some(Action::Save),
            ["File", "Save as..."] => Some(Action::SaveAs),
            ["File", "Save all"] => Some(Action::SaveAll),
            ["File", "Close all"] => Some(Action::CloseAll),
            ["File", "Save selection..."] => Some(Action::SaveSelection),
            ["File", "Import", "Motorola S-Record..."] => Some(Action::ImportSRecord),
            ["File", "Import", "Intel Hex..."] => Some(Action::ImportIntel),
            ["File", "Import", "ETL Extended..."] => Some(Action::ImportEtl),
            ["File", "Export", "Intel HEX..."] => Some(Action::ExportIntel),
            ["File", "Export", "Motorola S-Record..."] => Some(Action::ExportSRecord),
            ["File", "Export", "C array..."] => Some(Action::ExportC),
            ["File", "Exit"] => Some(Action::Quit),
            ["File", "Recent files", disp] => self
                .settings
                .recent_files
                .iter()
                .position(|r| r.display().to_string() == *disp)
                .map(Action::OpenRecent),
            ["Edit", "Undo"] => Some(Action::Undo),
            ["Edit", "Redo"] => Some(Action::Redo),
            ["Edit", "Cut"] => Some(Action::Cut),
            ["Edit", "Copy"] => Some(Action::Copy),
            ["Edit", "Paste insert"] => Some(Action::PasteInsert),
            ["Edit", "Paste write"] => Some(Action::PasteOverwrite),
            ["Edit", "Delete"] => Some(Action::DeleteSel),
            ["Edit", "Insert bytes..."] => Some(Action::InsertBytes),
            ["Edit", "Fill selection..."] => Some(Action::FillSelection),
            ["Edit", "Select block..."] => Some(Action::SelectBlock),
            ["Edit", "Select all"] => Some(Action::SelectAll),
            ["Edit", "Copy offset"] => Some(Action::CopyOffset),
            ["Edit", "Copy as", label] => {
                use hhd_core::copyas::CopyAsFormat as F;
                let fmt = match *label {
                    "Pascal" => F::Pascal,
                    "C" => F::C,
                    "C#" => F::CSharp,
                    "Java" => F::Java,
                    "Visual Basic .NET" => F::VbNet,
                    "PureBasic" => F::PureBasic,
                    "Editor view" => F::EditorView,
                    "HTML" => F::Html,
                    "Richtext" => F::Rtf,
                    "TeX" => F::Tex,
                    _ => return,
                };
                Some(Action::CopyAs(fmt))
            }
            ["Search", "Find"] => Some(Action::FindOpen),
            ["Search", "Replace..."] => Some(Action::ReplaceOpen),
            ["Search", "Find again"] => Some(Action::FindNext),
            ["Search", "Find again (reversed)"] => Some(Action::FindPrev),
            ["Search", "Go to..."] => Some(Action::Goto),
            ["View", "Refresh"] => Some(Action::Refresh),
            ["View", "Bytes per row..."] => Some(Action::BytesPerRowOpen),
            ["Analysis", "Statistics"] => Some(Action::Statistics),
            ["Analysis", "Checksums..."] => Some(Action::GenerateChecksums),
            ["Analysis", "Load template..."] => Some(Action::LoadTemplate),
            ["Analysis", "Close template"] => Some(Action::CloseTemplate),
            ["Analysis", "Data comparison", "Compare two files..."] => Some(Action::CompareOpen),
            ["Analysis", "Data comparison", "End data comparison"] => Some(Action::EndCompare),
            ["Tools", "Open main memory..."] => Some(Action::OpenRamPicker),
            ["Tools", "Memory sections..."] => Some(Action::MemorySections),
            ["Tools", "Open disk..."] => Some(Action::Info(DISK_RAM_TEXT)),
            ["Tools", "Open disk image..."] => Some(Action::Info(DISK_RAM_TEXT)),
            ["Tools", "File tools", "Concatenate..."] => Some(Action::ConcatOpen),
            ["Tools", "File tools", "Split..."] => Some(Action::SplitOpen),
            ["Tools", "File tools", "Wipe securely (Shredder)..."] => Some(Action::ShredderOpen),
            ["Tools", "Options..."] => Some(Action::Options),
            ["Help", "About"] => Some(Action::About),
            ["Window", "Tile vertically"] => Some(Action::Info(TILE_TEXT)),
            ["Window", "Tile horizontally"] => Some(Action::Info(TILE_TEXT)),
            ["Window", "Cascade"] => Some(Action::Info(TILE_TEXT)),
            ["Window", "Activate document window"] => Some(Action::Info(DISK_RAM_TEXT)),
            ["Window", label] => self
                .tabs
                .iter()
                .enumerate()
                .position(|(i, t)| format!("{}. {}", i + 1, t.menu_title()).as_str() == *label)
                .map(Action::SwitchTab),
            _ => None,
        };
        if let Some(a) = action {
            self.actions.push(a);
        }
    }

    fn draw_frame(&mut self, ctx: &cairo::Context, w: f64, h: f64) {
        // Actions pushed by the keyboard handler between frames must
        // survive until execution at the end of this frame.
        let pre_actions: Vec<Action> = std::mem::take(&mut self.actions);
        let ctx_was_open = self.ctx_menu.is_some();
        // Blink phase resets whenever the caret state changes.
        {
            let ed0 = &self.tabs[self.active];
            let sig = (self.active, ed0.caret_g(), ed0.text_col, ed0.anchor);
            if sig != self.blink_sig {
                self.blink_sig = sig;
                self.blink_visible = true;
                self.blink_last = Instant::now();
            }
        }
        {
            // Closed documents drop out of the checksum combo on
            // every activation path (idempotent when nothing closed).
            self.purge_checksum_docs();
        }
        let menus = self.build_menus();
        let win = Rect::new(0.0, 0.0, w, h);
        // Take UiState out so widget drawing (holding &mut UiState
        // locally) never conflicts with &mut self editor access.
        let mut ui_state = std::mem::take(&mut self.ui);
        // Theme + editor font settings (Windows-build Options).
        ui_state.palette = if self.settings.theme == "dark" {
            ui::PALETTE_DARK
        } else {
            ui::PALETTE_LIGHT
        };
        ui_state.font_family = self.settings.font_family.clone();
        ui_state.font_face = load_font_face(&self.settings.font_path);
        ui_state.font_size = self.settings.font_size as f64;
        let mut ui = Ui::new(ctx, &mut ui_state);
        ui.begin_frame();
        // Modal gating: background widgets ignore presses while a
        // dialog is open (cleared below for the dialog itself).
        ui.st.modal = self.dialog.is_some();
        ui.fill(win, ui.st.palette.window);

        let mut y = 0.0;
        // CSD titlebar (only when the compositor provides no
        // server-side decorations, e.g. GNOME/Mutter): drag area,
        // double-click maximize, min/max/close buttons.
        if self.use_csd() {
            const BAR_H: f64 = 36.0;
            self.titlebar_rect = Rect::new(0.0, 0.0, w, BAR_H);
            ui.fill(self.titlebar_rect, ui.st.palette.button);
            ui.hline(0.0, w, BAR_H - 0.5, ui.st.palette.border);
            let title = format!("{} \u{2014} HHD Hex Editor", self.editor().title());
            ui.text(10.0, ui.line_top(self.titlebar_rect, 13.0), &title, FontKind::Sans, 13.0, ui.st.palette.text);
            let bw = 46.0;
            let btns = [
                ("csd_min", w - bw * 3.0),
                ("csd_max", w - bw * 2.0),
                ("csd_close", w - bw),
            ];
            for (i, (id, bx)) in btns.iter().enumerate() {
                let r = Rect::new(*bx, 0.0, bw, BAR_H);
                let hovered = ui.hovered(r);
                if ui.pressed(id, r) {
                    match i {
                        0 => {
                            if let Some(tl) = &self.toplevel {
                                tl.set_minimized();
                            }
                        }
                        1 => {
                            if std::env::var_os("HHD_DEBUG_CSD").is_some() {
                                eprintln!("csd: max toggle clicked, flag={}", self.toplevel_maximized);
                            }
                            if let Some(tl) = &self.toplevel {
                                if self.toplevel_maximized {
                                    tl.unset_maximized();
                                } else {
                                    tl.set_maximized();
                                }
                            }
                        }
                        _ => self.request_quit(),
                    }
                }
                if hovered {
                    let bg = if i == 2 { (0.85, 0.25, 0.25) } else { ui.st.palette.button_hover };
                    ui.fill(r, bg);
                }
                let cx = r.x + r.w / 2.0;
                let cy = r.y + r.h / 2.0;
                let fg = if hovered && i == 2 { (1.0, 1.0, 1.0) } else { ui.st.palette.text };
                ui.ctx.set_source_rgb(fg.0, fg.1, fg.2);
                ui.ctx.set_line_width(1.4);
                match i {
                    0 => {
                        ui.ctx.move_to(cx - 6.0, cy);
                        ui.ctx.line_to(cx + 6.0, cy);
                    }
                    1 => {
                        if self.toplevel_maximized {
                            ui.ctx.rectangle(cx - 6.0, cy - 4.0, 10.0, 9.0);
                            ui.ctx.move_to(cx - 4.0, cy - 4.0);
                            ui.ctx.line_to(cx - 4.0, cy - 7.0);
                            ui.ctx.line_to(cx + 6.0, cy - 7.0);
                            ui.ctx.line_to(cx + 6.0, cy + 3.0);
                        } else {
                            ui.ctx.rectangle(cx - 6.0, cy - 6.0, 12.0, 12.0);
                        }
                    }
                    _ => {
                        ui.ctx.move_to(cx - 5.0, cy - 5.0);
                        ui.ctx.line_to(cx + 5.0, cy + 5.0);
                        ui.ctx.move_to(cx + 5.0, cy - 5.0);
                        ui.ctx.line_to(cx - 5.0, cy + 5.0);
                    }
                }
                let _ = ui.ctx.stroke();
            }
            y += BAR_H;
        }
        if let Some(hit) = ui.menu_bar(0.0, y, w, &menus) {
            self.menu_hits.push(hit.path);
        }
        ui.block_open_menu(&menus, 26.0 + if self.use_csd() { 36.0 } else { 0.0 });
        y += 26.0;
        // toolbar
        let tb_h = 30.0;
        let mut tx = 6.0;
        let btn = |ui: &mut Ui, tx: &mut f64, y: f64, id: &str, label: &str, enabled: bool| -> bool {
            let tw = ui.measure(label, FontKind::Sans, 13.0) + 20.0;
            let r = Rect::new(*tx, y + 3.0, tw, 24.0);
            *tx += tw + 4.0;
            ui.tool_button(id, r, label, enabled)
        };
        let can_undo = self.editor().doc.can_undo();
        let can_redo = self.editor().doc.can_redo();
        if btn(&mut ui, &mut tx, y, "tb_new", "New", true) { self.actions.push(Action::New); }
        if btn(&mut ui, &mut tx, y, "tb_open", "Open", true) { self.actions.push(Action::Open); }
        if btn(&mut ui, &mut tx, y, "tb_save", "Save", true) { self.actions.push(Action::Save); }
        if btn(&mut ui, &mut tx, y, "tb_saveas", "Save As", true) { self.actions.push(Action::SaveAs); }
        ui.fill(Rect::new(tx + 2.0, y + 6.0, 1.0, 18.0), ui.st.palette.border);
        tx += 10.0;
        if btn(&mut ui, &mut tx, y, "tb_undo", "Undo", can_undo) { self.actions.push(Action::Undo); }
        if btn(&mut ui, &mut tx, y, "tb_redo", "Redo", can_redo) { self.actions.push(Action::Redo); }
        ui.fill(Rect::new(tx + 2.0, y + 6.0, 1.0, 18.0), ui.st.palette.border);
        tx += 10.0;
        ui.text(tx, ui.line_top(Rect::new(tx, y, 0.0, tb_h), 13.0), "Bytes/row:", FontKind::Sans, 13.0, ui.st.palette.text);
        tx += ui.measure("Bytes/row:", FontKind::Sans, 13.0) + 4.0;
        let bpr_opts: Vec<String> = [8usize, 16, 32, 48, 64, 128].iter().map(|v| v.to_string()).collect();
        // Editable combo: also fit the current typed text
        // (field excludes the arrow zone, unlike dropdown-only).
        let bpr_w = ui
            .combo_fit_width(&bpr_opts)
            .max(ui.measure(&self.bpr_edit_text, FontKind::Sans, 13.0) + 38.0);
        // Editable like Win32: type a custom value or pick a preset.
        // Applies live on each edit (Win32 CBN_EDITCHANGE parity).
        if ui.st.focus.as_deref() != Some("tb_bpr") {
            self.bpr_edit_text = self.settings.bytes_per_row.to_string();
        }
        let bpr_out = ui.combo_edit(
            "tb_bpr",
            Rect::new(tx, y + 3.0, bpr_w, 24.0),
            &mut self.bpr_edit_text,
            &bpr_opts,
        );
        match bpr_out {
            FieldOutcome::Changed | FieldOutcome::Submitted => {
                if let Ok(n) = self.bpr_edit_text.trim().parse::<usize>() {
                    if (1..=4096).contains(&n) && n != self.settings.bytes_per_row {
                        self.settings.bytes_per_row = n;
                        save_settings(&self.settings);
                        self.dirty = true;
                    }
                }
            }
            FieldOutcome::Cancelled => {
                self.bpr_edit_text = self.settings.bytes_per_row.to_string();
            }
            FieldOutcome::None => {}
        }
        tx += bpr_w + 4.0;
        let cs_opts: Vec<String> = TextCharset::ALL.iter().map(|c| c.label().to_string()).collect();
        let cs_w = ui.combo_fit_width(&cs_opts);
        ui.combo("tb_charset", Rect::new(tx, y + 3.0, cs_w, 24.0), self.settings.charset.label(), &cs_opts);
        tx += cs_w + 4.0;
        let ob_opts = ["hex".to_string(), "dec".to_string(), "oct".to_string()];
        let ob_cur = match self.settings.offset_base {
            OffsetBase::Hex => "hex",
            OffsetBase::Decimal => "dec",
            OffsetBase::Octal => "oct",
        };
        let ob_w = ui.combo_fit_width(&ob_opts);
        ui.combo("tb_offbase", Rect::new(tx, y + 3.0, ob_w, 24.0), ob_cur, &ob_opts);
        tx += ob_w + 4.0;
        if btn(&mut ui, &mut tx, y, "tb_find", "Find", true) { self.actions.push(Action::FindOpen); }
        if btn(&mut ui, &mut tx, y, "tb_goto", "Go to", true) { self.actions.push(Action::Goto); }
        ui.fill(Rect::new(tx + 1.0, y + 6.0, 1.0, 18.0), ui.st.palette.border);
        let mut show_insp = self.settings.show_inspector;
        if ui.checkbox("tb_inspector", Rect::new(tx + 4.0, y + 3.0, 110.0, 24.0), "Inspector", &mut show_insp) {
            self.settings.show_inspector = show_insp;
            save_settings(&self.settings);
            self.dirty = true;
        }
        // Pre-block open toolbar-combo dropdowns (and dismiss them on
        // outside press) before tabs/editor draw, so option clicks over
        // the tab bar don't also switch tabs. The list itself is drawn
        // late by combo_overlay(), like waypaint.
        ui.block_open_combo();
        y += tb_h;
        ui.hline(0.0, w, y - 0.5, ui.st.palette.border);

        // No recent-files quick row (Win32 canon: recents live
        // only in File > Recent files).

        // tabs
        let tab_h = 28.0;
        ui.fill(Rect::new(0.0, y, w, tab_h), ui.st.palette.button_hover);
        let mut tx = 4.0;
        let titles: Vec<String> = self.tabs.iter().map(|t| t.title()).collect();
        self.tab_rects.clear();
        for (i, title) in titles.iter().enumerate() {
            let tw = (ui.measure(title, FontKind::Sans, 13.0) + 40.0).clamp(110.0, 230.0);
            let r = Rect::new(tx, y + 2.0, tw, tab_h - 2.0);
            self.tab_rects.push(r);
            let active_tab = i == self.active;
            let pill = Rect::new(r.x, y + 3.0, tw, tab_h - 6.0);
            if active_tab {
                ui.fill_rrect(pill, 6.0, ui.st.palette.surface);
                ui.stroke_rrect(pill, 6.0, ui.st.palette.border, 1.0);
            } else if ui.hovered(r) {
                ui.fill_rrect(pill, 6.0, ui.st.palette.button);
            }
            let fg = if active_tab || ui.hovered(r) { ui.st.palette.text } else { ui.st.palette.text_dim };
            // clip long titles
            let mut shown = title.clone();
            while ui.measure(&shown, FontKind::Sans, 13.0) > tw - 36.0 && shown.len() > 1 {
                shown.pop();
            }
            ui.text(pill.x + 8.0, ui.line_top(pill, 13.0), &shown, FontKind::Sans, 13.0, fg);
            // The × must claim the press before the whole-tab
            // clickable (first claimant wins; see ui.rs claim_press).
            let xr = Rect::new(pill.right() - 22.0, pill.y + 2.0, 18.0, pill.h - 4.0);
            if ui.button(&format!("tabx_{i}"), xr, "×", true) {
                self.actions.push(Action::CloseTab(i));
            }
            if ui.pressed(&format!("tab_{i}"), r) {
                self.actions.push(Action::SwitchTab(i));
            }
            tx += tw + 3.0;
            if tx > w - 40.0 {
                break;
            }
        }
        y += tab_h;
        ui.hline(0.0, w, y - 0.5, ui.st.palette.border);

        // main split: editor | inspector (+ optional bottom dock)
        let status_h = 26.0;
        let main_y = y;
        let dock_h = if self.search_dock_open { self.search_dock_h } else { 0.0 };
        let main_h = (h - y - status_h - dock_h).max(60.0);
        let insp_w = if self.settings.show_inspector {
            self.inspector.width.clamp(180.0, (w - 300.0).max(180.0))
        } else {
            0.0
        };
        let editor_w = (w - insp_w).max(200.0);
        let editor_rect = Rect::new(0.0, main_y, editor_w, main_h);
        self.editor_rect = editor_rect;
        let opts = view_opts(&self.settings);
        {
            // Tool focus follows pane visibility.
            if !self.settings.show_inspector && self.tool_focus == ToolFocus::Inspector {
                self.tool_focus = ToolFocus::Editor;
            }
            if !self.search_dock_open {
                if self.tool_focus == ToolFocus::Results {
                    self.tool_focus = ToolFocus::Editor;
                }
                self.results_rect = Rect::new(0.0, 0.0, 0.0, 0.0);
            }
            // Caret is painted only while the editor owns the
            // keyboard (no dialog, no focused text field, editor
            // tool focus).
            let show_caret = self.dialog.is_none()
                && ui.st.focus.is_none()
                && self.tool_focus == ToolFocus::Editor;
            let blink_on = self.blink_visible;
            let highlight = if self.settings.show_inspector {
                self.inspector.selected.and_then(|sel| {
                    let ed = &self.tabs[self.active];
                    let caret = ed.caret.min(ed.len());
                    let rows = apply_inspector_prefs(
                        inspect(
                            &ed.doc,
                            caret,
                            self.inspector.endian,
                            self.inspector.hex_basis,
                        ),
                        &self.settings,
                    );
                    rows.get(sel)
                        .filter(|r| r.byte_len > 1)
                        .map(|r| (caret, r.byte_len as u64))
                })
            } else {
                None
            };
            if let Some(cmp) = self.compare.clone() {
                // Data comparison: two tiled panes, scroll synced
                // from the active tab (Windows-build model).
                let srow = self.tabs[self.active].scroll_row;
                self.tabs[cmp.a].scroll_row = srow;
                self.tabs[cmp.b].scroll_row = srow;
                let (ra, rb) = if cmp.vertical {
                    let hw = editor_w / 2.0;
                    (
                        Rect::new(0.0, main_y, hw, main_h),
                        Rect::new(hw, main_y, editor_w - hw, main_h),
                    )
                } else {
                    let hh = main_h / 2.0;
                    (
                        Rect::new(0.0, main_y, editor_w, hh),
                        Rect::new(0.0, main_y + hh, editor_w, main_h - hh),
                    )
                };
                self.compare_panes = Some((ra, rb));
                let diff_arg = self.compare.as_ref().map(|c| (c.diffs.as_slice(), c.diffs.get(c.idx).copied()));
                for (tab, rect) in [(cmp.a, ra), (cmp.b, rb)] {
                    let hl = if tab == self.active { highlight } else { None };
                    self.tabs[tab].draw(ctx, rect, &opts, show_caret, blink_on, hl, diff_arg);
                }
                if cmp.vertical {
                    ui.fill(Rect::new(ra.right() - 0.5, main_y, 1.0, main_h), ui.st.palette.border);
                } else {
                    ui.fill(Rect::new(0.0, ra.bottom() - 0.5, editor_w, 1.0), ui.st.palette.border);
                }
            } else {
                self.compare_panes = None;
                let ed = &mut self.tabs[self.active];
                ed.draw(ctx, editor_rect, &opts, show_caret, blink_on, highlight, None);
            }
        }
        if self.settings.show_inspector {
            let split_x = editor_w;
            let sr = Rect::new(split_x - 3.0, main_y, 6.0, main_h);
            if ui.hovered(sr) || ui.st.active.as_deref() == Some("insp_splitter") {
                ui.fill(Rect::new(split_x - 1.5, main_y, 3.0, main_h), ui.st.palette.accent);
            } else {
                ui.fill(Rect::new(split_x - 0.5, main_y, 1.0, main_h), ui.st.palette.border);
            }
            if let Some(nx) = ui.v_splitter("insp_splitter", sr) {
                self.inspector.width = (w - nx).clamp(180.0, 650.0);
                self.settings.inspector_w = self.inspector.width as i32;
                self.dirty = true;
            }
            let ir = Rect::new(split_x + 3.0, main_y, insp_w - 3.0, main_h);
            self.inspector_rect = ir;
            self.draw_inspector(&mut ui, ir);
            if self.tool_focus == ToolFocus::Inspector {
                draw_focus_outline(ui.ctx, ir, ui.st.palette.accent);
            }
        } else {
            self.inspector_rect = Rect::new(w, main_y, 0.0, 0.0);
        }

        // Search-results / checksum dock (HxD bottom panel).
        if self.search_dock_open {
            let dy = main_y + main_h;
            let sr = Rect::new(0.0, dy - 3.0, w, 6.0);
            if ui.hovered(sr) || ui.st.active.as_deref() == Some("search_splitter") {
                ui.fill(Rect::new(0.0, dy - 1.5, w, 3.0), ui.st.palette.accent);
            } else {
                ui.fill(Rect::new(0.0, dy - 0.5, w, 1.0), ui.st.palette.border);
            }
            if let Some(ny) = ui.h_splitter("search_splitter", sr) {
                self.search_dock_h = (h - status_h - ny).clamp(90.0, (h * 0.6).max(120.0));
                self.settings.results_h = self.search_dock_h as i32;
                self.dirty = true;
            }
            let dock = Rect::new(0.0, dy, w, dock_h);
            self.results_rect = dock;
            self.draw_search_dock(&mut ui, dock);
            if self.tool_focus == ToolFocus::Results {
                draw_focus_outline(ui.ctx, dock, ui.st.palette.accent);
            }
        }

        // status bar
        let sy = h - status_h;
        let st_y = ui.line_top(Rect::new(0.0, sy, 0.0, status_h), 13.0);
        ui.fill(Rect::new(0.0, sy, w, status_h), ui.st.palette.window);
        ui.hline(0.0, w, sy + 0.5, ui.st.palette.border);
        let ed = &self.tabs[self.active];
        let base_letter = match self.settings.offset_base {
            OffsetBase::Hex => "h",
            OffsetBase::Decimal => "d",
            OffsetBase::Octal => "o",
        };
        let off_label = format!("Offset({base_letter}): {}", fmt_offset_case(ed.caret, self.settings.offset_base, self.settings.hex_upper));
        let ow = ui.measure(&off_label, FontKind::Sans, 13.0) + 16.0;
        let off_r = Rect::new(4.0, sy + 2.0, ow, status_h - 4.0);
        if ui.hovered(off_r) { ui.fill_rrect(off_r, 4.0, ui.st.palette.button_hover); }
        if ui.clickable("status_offset", off_r) {
            self.actions.push(Action::Goto);
        }
        ui.text(8.0, st_y, &off_label, FontKind::Sans, 13.0, ui.st.palette.text);
        let mut sx = 8.0 + ow + 10.0;
        ui.fill(Rect::new(sx - 5.0, sy + 4.0, 1.0, status_h - 8.0), ui.st.palette.border);
        if let Some((bs, be)) = ed.selection_bytes() {
            let bl = format!(
                "Block({base_letter}): {}-{}",
                fmt_offset_case(bs, self.settings.offset_base, self.settings.hex_upper),
                fmt_offset_case(be.saturating_sub(1), self.settings.offset_base, self.settings.hex_upper)
            );
            let bw2 = ui.measure(&bl, FontKind::Sans, 13.0) + 16.0;
            let blk_r = Rect::new(sx, sy + 2.0, bw2, status_h - 4.0);
            if ui.hovered(blk_r) { ui.fill_rrect(blk_r, 4.0, ui.st.palette.button_hover); }
            if ui.clickable("status_block", blk_r) {
                self.actions.push(Action::SelectBlock);
            }
            ui.text(sx + 4.0, st_y, &bl, FontKind::Sans, 13.0, ui.st.palette.text);
            sx += bw2;
            let ll = format!("Length({base_letter}): {}", fmt_offset_case(be - bs, self.settings.offset_base, self.settings.hex_upper));
            let lw = ui.measure(&ll, FontKind::Sans, 13.0) + 16.0;
            let len_r = Rect::new(sx, sy + 2.0, lw, status_h - 4.0);
            if ui.hovered(len_r) { ui.fill_rrect(len_r, 4.0, ui.st.palette.button_hover); }
            if ui.clickable("status_length", len_r) {
                self.actions.push(Action::SelectBlock);
            }
            ui.text(sx + 4.0, st_y, &ll, FontKind::Sans, 13.0, ui.st.palette.text);
            sx += lw + 6.0;
            ui.fill(Rect::new(sx - 3.0, sy + 4.0, 1.0, status_h - 8.0), ui.st.palette.border);
        }
        if ed.doc.is_modified() {
            ui.text(sx + 4.0, st_y, "* Modified *", FontKind::Sans, 13.0, ui.st.palette.text);
            sx += ui.measure("* Modified *", FontKind::Sans, 13.0) + 16.0;
        }
        // Insert/Overwrite segment: single click does nothing,
        // double-click toggles (HxD/canon semantics).
        let mode = if ed.insert_mode { "Insert" } else { "Overwrite" };
        let mw = ui.measure(mode, FontKind::Sans, 13.0) + 16.0;
        let mode_r = Rect::new(sx, sy + 2.0, mw, status_h - 4.0);
        if ui.hovered(mode_r) { ui.fill_rrect(mode_r, 4.0, ui.st.palette.button_hover); }
        if ui.clickable("status_mode", mode_r) {
            let now = Instant::now();
            let dbl = self
                .last_mode_click
                .is_some_and(|t| now.duration_since(t) < Duration::from_millis(500));
            self.last_mode_click = if dbl { None } else { Some(now) };
            if dbl {
                self.actions.push(Action::ToggleInsertMode);
            }
        }
        ui.text(sx + 4.0, st_y, mode, FontKind::Sans, 13.0, ui.st.palette.text);
        sx += mw + 6.0;
        ui.fill(Rect::new(sx - 3.0, sy + 4.0, 1.0, status_h - 8.0), ui.st.palette.border);
        let col = if ed.text_col { "Text" } else { "Hex" };
        let mut st = format!("{col} | {cs}", cs = self.settings.charset.label());
        if let Some(msg) = &self.status_msg {
            st.push_str(&format!(" | {msg}"));
        }
        // First set bookmark slot (HxD status-bar label).
        if let Some((i, v)) = ed
            .bookmarks
            .iter()
            .enumerate()
            .find_map(|(i, b)| b.map(|v| (i, v)))
        {
            let vs = fmt_offset_case(v, OffsetBase::Hex, self.settings.hex_upper);
            st.push_str(&format!(" | Bookmark {i}: 0x{vs}"));
        }
        if let Some(cmp) = &self.compare {
            st.push_str(&format!(" | Compare {}/{}", cmp.idx + 1, cmp.diffs.len().max(1)));
        }
        ui.text(sx + 4.0, st_y, &st, FontKind::Sans, 13.0, ui.st.palette.text_dim);

        // open menu dropdown above everything except dialogs
        if let Some(hit) = ui.menu_dropdown(&menus, 26.0 + if self.use_csd() { 36.0 } else { 0.0 }) {
            self.menu_hits.push(hit.path);
        }

        // dialogs on top
        ui.st.modal = false;
        if self.dialog.is_some() {
            self.draw_dialog(&mut ui, win);
        }
        ui.dialog_end();
        // right-click context menus above everything but combos
        self.draw_ctx_menu(&mut ui, w, h);

        // combo dropdowns above everything (registered by combo()
        // calls this frame; selection routed by combo id). Re-run the
        // pre-block after dialogs so dialog/dock combos registered
        // this frame also block and dismiss correctly.
        ui.block_open_combo();
        if let Some((cid, idx)) = ui.combo_overlay() {
            self.apply_combo_choice(cid, idx);
        }

        // post-frame pointer handling: unclaimed press closes menus,
        // combos and text focus; an unclaimed press in the editor
        // places the caret (on mouse-down).
        if let Some((px, py)) = ui.st.press {
            if std::env::var_os("HHD_DEBUG_CSD").is_some() {
                eprintln!("csd: frame press ({px:.0},{py:.0}) claimed={} blocked={} dialog={}", ui.st.press_claimed, ui.st.blocked(px, py), self.dialog.is_some());
            }
            if !ui.st.press_claimed {
                ui.close_menus();
                ui.close_combo();
                ui.st.focus = None;
                if ctx_was_open {
                    // Any left press dismisses the context menu and
                    // is suppressed for caret placement.
                    self.ctx_menu = None;
                    self.dirty = true;
                } else if self.dialog.is_none() && !ui.st.blocked(px, py) {
                  if self.csd_press(px, py, w, h) {
                      self.dirty = true;
                  } else {
                    // In compare mode the clicked pane's tab becomes
                    // active; its metrics (from the pane draw) pick.
                    let pane_tab = if let Some((ra, rb)) = self.compare_panes {
                        match self.compare.as_ref() {
                            Some(cmp) if ra.contains(px, py) => Some(cmp.a),
                            Some(cmp) if rb.contains(px, py) => Some(cmp.b),
                            _ => None,
                        }
                    } else if editor_rect.contains(px, py) {
                        Some(self.active)
                    } else {
                        None
                    };
                    if let Some(tab) = pane_tab {
                        self.active = tab;
                    }
                    let sb_hit = pane_tab.is_some_and(|tab| {
                        let sb = self.tabs[tab].metrics.sb_rect;
                        sb.h > 0.0 && sb.contains(px, py)
                    });
                    if sb_hit {
                        // Scrollbar takes precedence over cell picking.
                        self.sb_dragging = true;
                        let tab = self.active;
                        self.scroll_from_sb(tab, py);
                        self.dirty = true;
                    } else if pane_tab.is_some() {
                        // Folded-header marker click folds/unfolds
                        // the RAM range instead of placing the caret.
                        let toggle_start = if self.shift_down {
                            None
                        } else {
                            self.tabs[self.active].header_toggle_at(px, py)
                        };
                        if let Some(run_start) = toggle_start {
                            self.tabs[self.active].toggle_section_at(run_start);
                            self.dirty = true;
                        } else if let Some((byte, slot, col)) = self.tabs[self.active].caret_at(px, py) {
                        let is_double = self.last_click.is_some_and(|(t, (lx, ly))| {
                            t.elapsed() < Duration::from_millis(400)
                                && (px - lx).abs() < 8.0
                                && (py - ly).abs() < 8.0
                        });
                        self.last_click = Some((Instant::now(), (px, py)));
                        if is_double && col == Column::Text {
                            self.word_select_at(byte);
                        } else {
                            let ed = &mut self.tabs[self.active];
                            ed.text_col = col == Column::Text;
                            if self.shift_down {
                                if ed.anchor.is_none() {
                                    ed.anchor = Some(ed.caret_g());
                                }
                                self.drag_anchor_g = ed.anchor.unwrap();
                            } else {
                                ed.anchor = None;
                                // Drag anchor snaps to the byte's
                                // slot 0 (canon WM_LBUTTONDOWN +
                                // first MOUSEMOVE), even when the
                                // press landed on the second nibble.
                                self.drag_anchor_g = byte * 2;
                            }
                            ed.caret = byte;
                            ed.slot = slot;
                            if ed.anchor == Some(ed.caret_g()) {
                                ed.anchor = None;
                            }
                            self.dragging = true;
                            ed.ensure_visible();
                            self.dirty = true;
                        }
                        }
                    }
                  }
                }
            }
        }
        // Scrollbar drag: row follows the pointer ratio.
        if self.sb_dragging && self.left_down && self.dialog.is_none() {
            let py = ui.st.pointer.1;
            let tab = self.active;
            self.scroll_from_sb(tab, py);
            self.dirty = true;
        }
        // Editor drag: while the left button is held after an
        // editor press, the caret follows the pointer slot and
        // the selection extends from the drag anchor.
        if self.dragging && self.left_down && self.dialog.is_none() && self.ctx_menu.is_none() {
            let (px, py) = ui.st.pointer;
            if editor_rect.contains(px, py) {
                if let Some((byte, slot, col)) = self.tabs[self.active].caret_at(px, py) {
                    let ed = &mut self.tabs[self.active];
                    if ed.anchor.is_none() {
                        ed.anchor = Some(self.drag_anchor_g);
                    }
                    ed.text_col = col == Column::Text;
                    ed.caret = byte;
                    // Dragging end snaps to slot 0 (canon: caret
                    // bar at the byte start, never between
                    // nibbles mid-drag).
                    ed.slot = 0;
                    if ed.anchor == Some(ed.caret_g()) {
                        ed.anchor = None;
                    }
                    ed.ensure_visible();
                    self.dirty = true;
                }
            }
        }
        // Middle-button press on a tab closes it (like the ×).
        if let Some((px, py)) = ui.st.middle_press {
            if self.dialog.is_none() {
                if let Some(i) = self.tab_rects.iter().position(|r| r.contains(px, py)) {
                    self.actions.push(Action::CloseTab(i));
                    self.dirty = true;
                }
            }
        }
        // Right-button press opens context menus (editor/inspector).
        if let Some((px, py)) = ui.st.right_press {
            if self.dialog.is_none() {
                if self.search_dock_open
                    && self.search_dock_tab == 0
                    && self.checksum_row.is_some()
                    && self.checksum_row_rect.contains(px, py)
                {
                    ui.close_menus();
                    ui.close_combo();
                    self.open_checksum_ctx(px, py);
                } else if self.settings.show_inspector && self.inspector_rect.contains(px, py) {
                    ui.close_menus();
                    self.open_inspector_ctx(px, py);
                } else if editor_rect.contains(px, py) {
                    if let Some((ra, rb)) = self.compare_panes {
                        if let Some(cmp) = self.compare.as_ref() {
                            if ra.contains(px, py) {
                                self.active = cmp.a;
                            } else if rb.contains(px, py) {
                                self.active = cmp.b;
                            }
                        }
                    }
                    match self.tabs[self.active].caret_at(px, py) {
                        Some((byte, _, _)) => {
                            let inside = self
                                .tabs[self.active]
                                .selection_bytes()
                                .is_some_and(|(s, e)| byte >= s && byte < e);
                            ui.close_menus();
                            ui.close_combo();
                            self.open_editor_ctx(px, py, inside);
                        }
                        None => {
                            self.ctx_menu = None;
                        }
                    }
                } else {
                    self.ctx_menu = None;
                }
            }
        }
        // wheel routing
        if ui.st.wheel != 0 {
            let steps = ui.st.wheel;
            if std::env::var_os("HHD_SCROLL_DEBUG").is_some() {
                eprintln!("wheel steps={steps} ptr=({:.0},{:.0}) region={:?} docktab={} search_scroll={}", ui.st.pointer.0, ui.st.pointer.1, ui.st.scroll_region_at_pointer(), self.search_dock_tab, self.search_scroll);
            }
            if self.dialog.is_some() {
                self.dialog_wheel(steps);
            } else if let Some(id) = ui.st.scroll_region_at_pointer() {
                if id == "inspector" {
                    self.inspector.scroll = (self.inspector.scroll + steps as f64 * 30.0).max(0.0);
                    self.dirty = true;
                } else if id == "search_dock" && self.search_dock_tab == 1 {
                    self.search_scroll = (self.search_scroll + steps as f64 * 30.0).clamp(0.0, self.search_results.len() as f64 * 20.0);
                    self.dirty = true;
                } else if id == "search_dock" && self.search_dock_tab == 3 {
                    let n = self.editor().template.as_ref().map_or(0, |s| {
                        template_pane::visible_count(&s.rows, &s.collapsed)
                    });
                    self.template_scroll = (self.template_scroll + steps as f64 * 30.0)
                        .clamp(0.0, n as f64 * 20.0);
                    self.dirty = true;
                }
            } else if editor_rect.contains(ui.st.pointer.0, ui.st.pointer.1) {
                let ed = &mut self.tabs[self.active];
                if self.shift_down {
                    // Shift+wheel scrolls horizontally (HxD).
                    let bpr = ed.metrics.bpr.max(1) as i64;
                    ed.hscroll_bytes = (ed.hscroll_bytes + steps).clamp(0, bpr);
                } else {
                    let max_row = ed.disp_total_rows();
                    let cur = ed.scroll_row as i64;
                    ed.scroll_row = (cur + steps * 3).clamp(0, max_row as i64) as u64;
                }
                self.dirty = true;
            }
        }
        // Horizontal wheel / trackpad X scroll.
        if ui.st.wheel_x != 0
            && self.dialog.is_none()
            && editor_rect.contains(ui.st.pointer.0, ui.st.pointer.1)
        {
            let ed = &mut self.tabs[self.active];
            let bpr = ed.metrics.bpr.max(1) as i64;
            ed.hscroll_bytes = (ed.hscroll_bytes + ui.st.wheel_x).clamp(0, bpr);
            self.dirty = true;
        }
        // Widget handlers run while drawing; a template/checksum row
        // click selects on release, which can land in the same frame
        // as a newer press in another pane (a fast follow-up click).
        // Re-assert the newest press's pane so it keeps the keyboard.
        if let Some((px, py)) = ui.st.press {
            if self.dialog.is_none() {
                self.apply_press_focus(px, py);
            }
        }
        // Text-field Ctrl+C/X: publish to the Wayland clipboard.
        if let Some(txt) = ui.st.clipboard_out.take() {
            if let Some(qh) = self.qh_stored.clone() {
                self.set_clipboard(&qh, txt);
            }
        }
        ui.end_frame();
        drop(ui);
        self.ui = ui_state;

        let hits: Vec<Vec<String>> = std::mem::take(&mut self.menu_hits);
        for hit in hits {
            self.map_menu_hit(hit);
        }
        let mut actions: Vec<Action> = pre_actions;
        actions.extend(std::mem::take(&mut self.actions));
        for a in actions {
            // Clipboard actions need the queue handle/connection;
            // they are deferred to the event loop (pending_clipboard).
            self.apply_action_deferred(a);
        }
    }

    fn apply_combo_choice(&mut self, id: String, idx: usize) {
        match id.as_str() {
            "tb_bpr" => {
                self.settings.bytes_per_row = [8usize, 16, 32, 48, 64, 128][idx];
                save_settings(&self.settings);
                self.bpr_edit_text = self.settings.bytes_per_row.to_string();
            }
            "tb_charset" => {
                self.settings.charset = TextCharset::ALL[idx];
                save_settings(&self.settings);
            }
            "tb_offbase" => {
                self.settings.offset_base = match idx {
                    1 => OffsetBase::Decimal,
                    2 => OffsetBase::Octal,
                    _ => OffsetBase::Hex,
                };
                save_settings(&self.settings);
            }
            "opt_theme" => {
                if let Some(Dialog::Options { draft, .. }) = self.dialog.as_mut() {
                    draft.theme = ["default", "light", "dark"][idx].to_string();
                }
                return;
            }
            "opt_offbase" | "opt_bpr" | "opt_charset" | "opt_vis" | "opt_group" => {
                if let Some(Dialog::Options { draft, .. }) = self.dialog.as_mut() {
                    match id.as_str() {
                        "opt_offbase" => {
                            draft.offset_base = match idx {
                                1 => OffsetBase::Decimal,
                                2 => OffsetBase::Octal,
                                _ => OffsetBase::Hex,
                            }
                        }
                        "opt_bpr" => {
                            draft.bytes_per_row = [8usize, 16, 32, 48, 64, 128][idx];
                        }
                        "opt_charset" => draft.charset = TextCharset::ALL[idx],
                        "opt_vis" => {
                            draft.visible_columns = match idx {
                                1 => VisibleColumns::HexOnly,
                                2 => VisibleColumns::TextOnly,
                                _ => VisibleColumns::Both,
                            }
                        }
                        _ => draft.byte_group = [1usize, 2, 4, 8, 16][idx],
                    }
                }
                return;
            }
            "find_intbits" | "find_floatkind" | "find_dir" | "find_endian" => {
                let state = match self.dialog.as_mut() {
                    Some(Dialog::Find { state, .. }) => Some(state),
                    Some(Dialog::Replace { state, .. }) => Some(state),
                    _ => None,
                };
                if let Some(state) = state {
                    match id.as_str() {
                        "find_intbits" => {
                            state.int_bits = [None, Some(8), Some(16), Some(24), Some(32), Some(64)][idx]
                        }
                        "find_floatkind" => {
                            state.float_kind = [
                                hhd_core::search::FloatKind::F32,
                                hhd_core::search::FloatKind::F64,
                                hhd_core::search::FloatKind::Real48,
                                hhd_core::search::FloatKind::Float80,
                            ][idx]
                        }
                        "find_dir" => {
                            state.direction = [FindDir::Forward, FindDir::Backward, FindDir::All][idx]
                        }
                        _ => {
                            state.endian = if idx == 0 { Endian::Little } else { Endian::Big }
                        }
                    }
                }
                return;
            }
            "split_preset" => {
                if let Some(Dialog::Split { preset, .. }) = self.dialog.as_mut() {
                    *preset = idx;
                }
                return;
            }
            "split_unit" => {
                if let Some(Dialog::Split { unit, .. }) = self.dialog.as_mut() {
                    *unit = idx;
                }
                return;
            }
            "dock_doc" => {
                // Checksums-pane document combo: recompute the row
                // for the newly selected document.
                if idx != self.checksum_doc_sel && idx < self.checksum_docs.len() {
                    self.checksum_doc_sel = idx;
                    self.spawn_checksum_compute();
                }
                return;
            }
            _ => return,
        }
        self.dirty = true;
    }

    fn dialog_wheel(&mut self, steps: i64) {
        match self.dialog.as_mut() {
            | Some(Dialog::Concat { scroll, .. })
            | Some(Dialog::Options { scroll, .. }) => {
                *scroll = (*scroll + steps as f64 * 36.0).max(0.0);
                self.dirty = true;
            }
            Some(Dialog::GenerateChecksums { scroll, .. }) => {
                // Scroll is in rows (17 entries, ~7 visible).
                *scroll = (*scroll + steps as f64).clamp(0.0, 10.0);
                self.dirty = true;
            }
            Some(Dialog::MemorySections { scroll, .. }) => {
                *scroll = (*scroll + steps as f64 * 3.0).clamp(0.0, 1_000_000.0);
                self.dirty = true;
            }
            Some(Dialog::RamOpen { scroll, prefix, .. }) => {
                *scroll = (*scroll + steps as f64 * 3.0).clamp(0.0, 1_000_000.0);
                prefix.clear();
                self.dirty = true;
            }
            Some(Dialog::RamSections { scroll, .. }) => {
                *scroll = (*scroll + steps as f64 * 3.0).clamp(0.0, 1_000_000.0);
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn apply_action_deferred(&mut self, action: Action) {
        // Actions reachable from draw-time widgets that need the
        // queue handle / connection (clipboard) are queued as
        // pending clipboard ops consumed by the event loop.
        match action {
            Action::Copy | Action::Cut | Action::CopyAs(_) | Action::CopyOffset
            | Action::PasteInsert | Action::PasteOverwrite => {
                self.pending_clipboard = Some(action);
            }
            other => {
                let qh = self.qh_stored.clone().unwrap();
                let conn = self.conn_stored.clone().unwrap();
                self.apply_action(other, &qh, &conn);
            }
        }
        // Any action may have opened a dialog / changed state.
        self.dirty = true;
    }

    /// Commit one inspector inline edit (lost-focus / Enter).
    /// Mirrors the Windows build: encode errors go to the error
    /// dialog (buffers kept); same-length encodes overwrite in
    /// place; length-changing encodes go through the size gate.
    fn commit_inspector_field(
        &mut self,
        label: &str,
        rows: &[hhd_core::inspector::InspectorRow],
    ) {
        let caret = {
            let ed = self.editor();
            ed.caret.min(ed.len())
        };
        let key = format!("{label}@{caret}");
        let Some(text) = self.inspector_texts.get(&key).cloned() else {
            return;
        };
        let Some(row) = rows.iter().find(|r| r.label == label) else {
            return;
        };
        let (kind, byte_len) = (row.kind, row.byte_len);
        let bytes = match encode_value(
            kind,
            &text,
            self.inspector.endian,
            self.inspector.hex_basis,
        ) {
            Ok(b) => b,
            Err(e) => {
                self.dialog = Some(Dialog::Error { text: e });
                self.dirty = true;
                return;
            }
        };
        let direct = bytes.len() == byte_len;
        if direct {
            let ed = &mut self.tabs[self.active];
            ed.doc.set_edit_hint(caret, 0);
            let _ = ed.doc.overwrite(caret, &bytes);
            ed.caret = caret;
            ed.slot = 0;
        } else {
            self.gate(PendingOp::InspectorReplace {
                off: caret,
                old_len: byte_len as u64,
                replacement: bytes,
            });
        }
        if direct {
            self.mark_template_stale();
        }
        self.inspector_texts.clear();
        self.dirty = true;
    }

    /// Results-pane toggle (canon): View/Ctrl+Alt entries hide the
    /// pane when its tab is already showing; show_only only shows.
    /// Persists `show_results`. Checksums are generated on demand
    /// (Analysis > Checksums...), never auto-spawned here.
    fn toggle_results_pane(&mut self, tab: usize, show_only: bool) {
        if !show_only && self.search_dock_open && self.search_dock_tab == tab {
            self.search_dock_open = false;
        } else {
            self.search_dock_open = true;
            self.search_dock_tab = tab;
        }
        self.settings.show_results = self.search_dock_open;
        save_settings(&self.settings);
        self.dirty = true;
    }


    /// Template trees are snapshots: mark stale on document edits
    /// (no auto re-apply -- the pane path line tells the user to
    /// reload, mirroring hhd-win32's after_edit).
    fn mark_template_stale(&mut self) {
        if let Some(state) = &mut self.tabs[self.active].template {
            state.stale = true;
        }
    }

    /// Analysis > Load template... / pane Open...: pick a file,
    /// parse and apply it to the active document, then show the
    /// Template pane (rfd/portal plumbing like other opens).
    fn load_template_dialog(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Load template")
            .add_filter("Templates (*.ksy;*.tpl;*.txt)", &["ksy", "tpl", "txt"])
            .pick_file();
        if let Some(path) = picked {
            self.load_template_path(path);
        }
    }

    fn load_template_path(&mut self, path: PathBuf) {
        if self.editor().doc.is_ram() {
            self.dialog = Some(Dialog::Info {
                text: "Templates apply to file documents; RAM tabs are not supported."
                    .to_string(),
            });
            self.dirty = true;
            return;
        }
        let len = self.editor().len();
        if template_pane::needs_large_read_confirm(len) {
            let mib = len.div_ceil(1024 * 1024);
            // One paragraph: the Confirm dialog wraps the message.
            self.confirm_kind = Some(ConfirmKind::TemplateLoad { path });
            self.dialog = Some(Dialog::Confirm {
                message: format!(
                    "This document is {len} bytes ({mib} MiB). Applying a template reads the whole file into memory, which may use a lot of RAM. Continue?"
                ),
                buttons: vec!["Yes".into(), "No".into()],
                dont_ask: false,
            });
            self.dirty = true;
            return;
        }
        self.apply_template_path(path);
    }

    /// Read the whole document and parse/apply the template (also
    /// the confirmed path for >256 MiB docs; hhd_core templates
    /// decode an in-memory `&[u8]`, unlike piece-table editing).
    fn apply_template_path(&mut self, path: PathBuf) {
        let len = self.editor().len();
        let data = match self.editor().doc.read_range(0, len) {
            Ok(d) => d,
            Err(e) => {
                self.dialog = Some(Dialog::Error {
                    text: format!("Cannot read the document:\n{e}"),
                });
                self.dirty = true;
                return;
            }
        };
        let state = match template_pane::load_template_file(&path, &data) {
            Ok(s) => s,
            Err(e) => {
                self.dialog = Some(Dialog::Error { text: e });
                self.dirty = true;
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
        self.settings.last_template = path.to_string_lossy().into_owned();
        self.tabs[self.active].template = Some(state);
        self.template_selected_row = None;
        self.template_scroll = 0.0;
        // Loading reveals the pane on its Template tab; the other
        // pane tabs keep their own state untouched. The toggle
        // persists settings, including last_template.
        self.toggle_results_pane(3, true);
        self.status_msg = Some(summary);
        self.dirty = true;
    }

    /// Analysis > Close template / the pane's Close button: drop
    /// the active tab's template (the pane stays open, empty).
    fn close_template(&mut self) {
        let had_template = self.tabs[self.active].template.take().is_some();
        self.settings.last_template.clear();
        save_settings(&self.settings);
        if had_template {
            self.template_selected_row = None;
            self.template_scroll = 0.0;
            self.status_msg = Some("Template closed".to_string());
        }
        self.dirty = true;
    }

    /// Panes the pointer can move keyboard focus to. The inspector
    /// and Results dock only participate while visible (their rects
    /// are stale when hidden).
    fn focus_panes(&self) -> (Rect, Option<Rect>, Option<Rect>) {
        (
            self.editor_rect,
            self.settings.show_inspector.then_some(self.inspector_rect),
            self.search_dock_open.then_some(self.results_rect),
        )
    }

    /// Pointer press -> keyboard focus (see `focus_after_press`).
    fn apply_press_focus(&mut self, x: f64, y: f64) {
        let (editor, inspector, results) = self.focus_panes();
        self.tool_focus = focus_after_press(
            self.tool_focus,
            x,
            y,
            editor,
            inspector,
            results,
        );
    }

    /// Template list click / keyboard nav: select the node's byte
    /// range (len 0 -> caret), scroll it visible, and show its
    /// full details in the status line.
    fn template_row_selected(&mut self, idx: usize) {
        // A hidden row (under a collapsed ancestor) selects its
        // nearest visible ancestor instead.
        let Some((resolved, row)) = self.tabs[self.active]
            .template
            .as_ref()
            .filter(|s| s.rows.get(idx).is_some())
            .map(|s| {
                let resolved =
                    template_pane::nearest_visible_ancestor(&s.rows, &s.collapsed, idx);
                (resolved, s.rows[resolved].clone())
            })
        else {
            return;
        };
        self.template_selected_row = Some(resolved);
        let (start, len) = template_pane::selection_range(&row, self.editor().len());
        if len == 0 {
            let ed = &mut self.tabs[self.active];
            ed.caret = start.min(ed.len());
            ed.slot = 0;
            ed.anchor = None;
            ed.ensure_visible();
        } else {
            self.select_range_caret_first(start, len);
        }
        self.status_msg = Some(row.detail);
        self.dirty = true;
    }

    fn draw_search_dock(&mut self, ui: &mut Ui, rect: Rect) {
        ui.fill(rect, ui.st.palette.window);
        ui.register_scroll("search_dock", rect);
        ui.hline(rect.x, rect.right(), rect.y + 0.5, ui.st.palette.border);
        let hy = rect.y + 4.0;
        let mut tx = rect.x + 6.0;
        let tab_labels = [
            "Checksum".to_string(),
            format!("Search ({} hits)", self.search_results.len()),
            "Statistics".to_string(),
            "Template".to_string(),
        ];
        for (i, label) in tab_labels.iter().enumerate() {
            let tw = ui.measure(label, FontKind::Sans, 13.0) + 16.0;
            let r = Rect::new(tx, hy, tw, 22.0);
            if self.search_dock_tab == i {
                ui.fill_rrect(r, 6.0, ui.st.palette.button_hover);
            } else if ui.hovered(r) {
                ui.fill_rrect(r, 6.0, ui.st.palette.button);
            }
            ui.text(r.x + 8.0, ui.line_top(r, 13.0), label, FontKind::Sans, 13.0, if self.search_dock_tab == i || ui.hovered(r) { ui.st.palette.text } else { ui.st.palette.text_dim });
            if ui.pressed(&format!("dock_tab_{i}"), r) {
                self.search_dock_tab = i;
            }
            tx += tw + 2.0;
        }
        if ui.button("dock_close_x", Rect::new(rect.right() - 30.0, hy, 24.0, 22.0), "×", true) {
            self.search_dock_open = false;
            self.settings.show_results = false;
            save_settings(&self.settings);
            self.dirty = true;
        }
        let by = hy + 28.0;
        if self.search_dock_tab == 0 {
            // Checksum tab (HxD model): document combo + Refresh,
            // one result row for the combo-selected document.
            let labels: Vec<String> = self
                .checksum_docs
                .iter()
                .filter_map(|id| self.tabs.iter().find(|t| t.id == *id).map(|t| t.menu_title()))
                .collect();
            let current = labels.get(self.checksum_doc_sel).cloned().unwrap_or_default();
            let combo_w = (rect.right() - 100.0 - (rect.x + 8.0)).max(120.0);
            ui.combo("dock_doc", Rect::new(rect.x + 8.0, by - 3.0, combo_w, 22.0), &current, &labels);
            if ui.button("dock_refresh", Rect::new(rect.right() - 90.0, by - 3.0, 80.0, 22.0), "Refresh", true) {
                self.spawn_checksum_compute();
            }
            let mut y = by + 24.0;
            ui.text(rect.x + 40.0, y, "Algorithm", FontKind::Sans, 12.0, ui.st.palette.text_dim);
            ui.text(rect.x + 190.0, y, "Checksum", FontKind::Sans, 12.0, ui.st.palette.text_dim);
            ui.text(rect.x + 470.0, y, "Usage", FontKind::Sans, 12.0, ui.st.palette.text_dim);
            y += 20.0;
            self.checksum_row_rect = Rect::new(0.0, 0.0, 0.0, 0.0);
            if self.checksum_rx.is_some() {
                ui.text(rect.x + 8.0, y, "Calculating...", FontKind::Sans, 13.0, ui.st.palette.text);
            } else if let Some(row) = self.checksum_row.clone() {
                let r = Rect::new(rect.x + 2.0, y - 2.0, rect.w - 4.0, 20.0);
                self.checksum_row_rect = r;
                if self.checksum_row_selected {
                    ui.fill_rrect(r, 4.0, ui.st.palette.button_hover);
                }
                if let Some(exp) = &row.expected {
                    let ok = row.value.eq_ignore_ascii_case(exp.trim());
                    ui.draw_check_icon(r.x + 16.0, r.y + r.h / 2.0, 7.0, ok);
                }
                ui.text(rect.x + 40.0, y, &fit_text(ui, &row.algo_label, FontKind::Sans, 12.0, 140.0), FontKind::Sans, 12.0, ui.st.palette.text);
                ui.text(rect.x + 190.0, y, &fit_text(ui, &row.value, FontKind::Mono, 12.0, 270.0), FontKind::Mono, 12.0, ui.st.palette.text);
                ui.text(rect.x + 470.0, y, &fit_text(ui, &row.usage, FontKind::Sans, 12.0, 300.0), FontKind::Sans, 12.0, ui.st.palette.text);
                if ui.clickable("dock_checksum_row", r) {
                    self.checksum_row_selected = true;
                    self.dirty = true;
                }
                y += 20.0;
            }
            let _ = y;
            // Read-only Expected row at the dock bottom (shown when
            // a compare is active, and in the initial empty pane).
            if self.checksum_expected_visible {
                let ey = rect.bottom() - 26.0;
                ui.text(rect.x + 8.0, ey + 2.0, "Expected result:", FontKind::Sans, 13.0, ui.st.palette.text);
                let ew = ui.measure("Expected result:", FontKind::Sans, 13.0) + 16.0;
                let exp_text = self.checksum_compare.clone().unwrap_or_default();
                let field_rect = Rect::new(rect.x + ew, ey - 2.0, (rect.right() - rect.x - ew - 16.0).max(80.0), 22.0);
                ui.stroke_rrect(field_rect, 4.0, ui.st.palette.border, 1.0);
                ui.text(field_rect.x + 6.0, ui.line_top(field_rect, 13.0), &exp_text, FontKind::Sans, 13.0, ui.st.palette.text);
            }
        } else if self.search_dock_tab == 1 {
            // Search tab.
            let charset = self.settings.charset;
            let results = self.search_results.clone();
            let excerpts: Vec<(String, String, String, String, String, String)> = {
                let ed = self.editor();
                results
                    .iter()
                    .map(|&(hit, plen)| search_excerpt(&ed.doc, hit, plen, charset))
                    .collect()
            };
            let row_h = 20.0;
            let mut y = by + 2.0;
            // Text column sits after the widest hex excerpt (grid layout).
            let hex_w = excerpts
                .iter()
                .map(|(a, b, c, _, _, _)| {
                    let joined = [a.as_str(), b.as_str(), c.as_str()]
                        .iter()
                        .filter(|p| !p.is_empty())
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" ");
                    ui.measure(&joined, FontKind::Mono, 12.0)
                })
                .fold(0.0f64, f64::max)
                .max(ui.measure("Excerpt (hex)", FontKind::Sans, 12.0));
            let text_x = rect.x + 130.0 + hex_w + 16.0;
            ui.text(rect.x + 8.0, y, "Offset", FontKind::Sans, 12.0, ui.st.palette.text_dim);
            ui.text(rect.x + 130.0, y, "Excerpt (hex)", FontKind::Sans, 12.0, ui.st.palette.text_dim);
            ui.text(text_x, y, "Excerpt (text)", FontKind::Sans, 12.0, ui.st.palette.text_dim);
            y += row_h;
            let vis = ((rect.bottom() - y) / row_h).floor().max(1.0) as usize;
            let max_scroll = (results.len().saturating_sub(vis) as f64 * row_h).max(0.0);
            self.search_scroll = self.search_scroll.clamp(0.0, max_scroll);
            let skip = (self.search_scroll / row_h) as usize;
            let seg = |ui: &mut Ui, mut x: f64, y: f64, parts: [&str; 3], hex: bool| {
                for (j, p) in parts.iter().enumerate() {
                    if p.is_empty() {
                        continue;
                    }
                    if hex && j > 0 && (!parts[0].is_empty() || j == 2) {
                        // single space between hex segments (HxD layout)
                        let main_nonempty = !parts[1].is_empty();
                        if (j == 1 && !parts[0].is_empty()) || (j == 2 && main_nonempty) {
                            ui.text(x, y, " ", FontKind::Mono, 12.0, ui.st.palette.text);
                            x += ui.measure(" ", FontKind::Mono, 12.0);
                        }
                    }
                    let kind = if j == 1 { FontKind::MonoBold } else { FontKind::Mono };
                    ui.text(x, y, p, kind, 12.0, ui.st.palette.text);
                    x += ui.measure(p, kind, 12.0);
                }
            };
            for (vi, idx) in (skip..results.len()).take(vis).enumerate() {
                let ry = y + vi as f64 * row_h;
                let r = Rect::new(rect.x + 2.0, ry - 2.0, rect.w - 4.0, row_h);
                if self.search_selected_row == Some(idx) {
                    ui.fill_rrect(r, 4.0, ui.st.palette.button_hover);
                }
                let (hit, plen) = results[idx];
                let off = fmt_offset_case(hit, self.settings.offset_base, self.settings.hex_upper);
                ui.text(rect.x + 8.0, ry, &off, FontKind::Mono, 12.0, ui.st.palette.text);
                let (pre_h, main_h, post_h, pre_t, main_t, post_t) = &excerpts[idx];
                seg(ui, rect.x + 130.0, ry, [pre_h.as_str(), main_h.as_str(), post_h.as_str()], true);
                seg(ui, text_x, ry, [pre_t.as_str(), main_t.as_str(), post_t.as_str()], false);
                if ui.clickable(&format!("dock_row_{idx}"), r) {
                    let now = Instant::now();
                    let dbl = self
                        .last_row_click
                        .is_some_and(|(t, i)| i == idx && t.elapsed() < Duration::from_millis(400));
                    self.last_row_click = Some((now, idx));
                    self.search_selected_row = Some(idx);
                    if dbl {
                        self.actions.push(Action::SearchHitJump(hit, plen));
                    }
                    self.dirty = true;
                }
            }
        } else if self.search_dock_tab == 2 {
            // Statistics tab: byte-frequency heatmap (HxD model).
            let mut y = by + 2.0;
            if self.stats_rx.is_some() {
                ui.text(rect.x + 8.0, y, "Calculating...", FontKind::Sans, 13.0, ui.st.palette.text);
            } else if let Some(freq) = self.stats_freq {
                let ent = hhd_core::checksum::entropy(&freq);
                ui.text(rect.x + 8.0, y, &format!("Shannon entropy: {ent:.4} bits/byte"), FontKind::Sans, 13.0, ui.st.palette.text);
                y += 22.0;
                let chart = Rect::new(rect.x + 8.0, y, (rect.w - 16.0).max(0.0), (rect.bottom() - y - 8.0).max(20.0));
                ui.fill_rrect(chart, 4.0, ui.st.palette.surface);
                ui.stroke_rrect(chart, 4.0, ui.st.palette.border, 1.0);
                let maxf = freq.iter().copied().max().unwrap_or(0).max(1) as f64;
                let bw = chart.w / 256.0;
                for v in 0..256 {
                    if freq[v] == 0 {
                        continue;
                    }
                    let bh = (freq[v] as f64 / maxf) * (chart.h - 4.0);
                    let t = v as f64 / 255.0;
                    let r = 191.0 * (1.0 - t) / 255.0;
                    let b = (255.0 - 127.0 * t) / 255.0;
                    ui.fill(Rect::new(chart.x + v as f64 * bw, chart.bottom() - 2.0 - bh, bw.max(1.0), bh), (r, r, b));
                }
                let (px, py) = ui.st.pointer;
                let mut hover: Option<usize> = None;
                if chart.w > 0.0 && px >= chart.x && px < chart.right() && py >= chart.y && py < chart.bottom() {
                    hover = Some((((px - chart.x) * 256.0) / chart.w).floor().clamp(0.0, 255.0) as usize);
                }
                if hover != self.stats_hover {
                    self.stats_hover = hover;
                    if let Some(v) = hover {
                        let total: u64 = freq.iter().sum();
                        let count = freq[v];
                        let maxf2 = freq.iter().copied().max().unwrap_or(0);
                        let pct = if total > 0 { count as f64 * 100.0 / total as f64 } else { 0.0 };
                        let maxmark = if count > 0 && count == maxf2 { " (Maximum)" } else { "" };
                        self.status_msg = Some(format!("Offset(h): {v:X}h  {pct:.2}%{maxmark}  Count: {count}"));
                    } else {
                        self.status_msg = None;
                    }
                    self.dirty = true;
                }
            } else {
                ui.text(rect.x + 8.0, y, "No statistics yet", FontKind::Sans, 13.0, ui.st.palette.text);
            }
        } else {
            // Template tab: path/status line, Open/Close buttons and
            // a flat pre-order list indented by depth; parents carry
            // a [+]/[-] marker toggling a collapsed set that hides
            // their descendants (see template_pane).
            let (path_line, has_template, rows, collapsed) = {
                let ed = self.editor();
                match &ed.template {
                    Some(state) => (
                        template_pane::summary_line(Some(state)),
                        true,
                        state.rows.clone(),
                        state.collapsed.clone(),
                    ),
                    None => (
                        template_pane::summary_line(None),
                        false,
                        Vec::new(),
                        std::collections::HashSet::new(),
                    ),
                }
            };
            ui.text(
                rect.x + 8.0,
                by + 2.0,
                &fit_text(ui, &path_line, FontKind::Sans, 12.0, (rect.w - 180.0).max(40.0)),
                FontKind::Sans,
                12.0,
                ui.st.palette.text_dim,
            );
            if ui.button(
                "dock_template_open",
                Rect::new(rect.right() - 170.0, by - 3.0, 80.0, 22.0),
                "Open...",
                true,
            ) {
                self.actions.push(Action::LoadTemplate);
            }
            if ui.button(
                "dock_template_close",
                Rect::new(rect.right() - 82.0, by - 3.0, 80.0, 22.0),
                "Close",
                has_template,
            ) {
                self.close_template();
            }
            let y = by + 24.0;
            if !has_template {
                ui.text(
                    rect.x + 8.0,
                    y,
                    "No template loaded. Use Open... or Analysis > Load template...",
                    FontKind::Sans,
                    13.0,
                    ui.st.palette.text_dim,
                );
            } else {
                let row_h = 20.0;
                let vis = ((rect.bottom() - y) / row_h).floor().max(1.0) as usize;
                // Visible rows only: descendants of collapsed
                // parents are hidden. The stored selection is an
                // underlying row index; resolve it here in case a
                // collapse or reload hid or invalidated it.
                let visible =
                    template_pane::visible_row_indices(&rows, &collapsed);
                self.template_selected_row = template_pane::resolve_selection(
                    &rows,
                    &collapsed,
                    self.template_selected_row,
                );
                let max_scroll =
                    (visible.len().saturating_sub(vis) as f64 * row_h).max(0.0);
                self.template_scroll = self.template_scroll.clamp(0.0, max_scroll);
                // Keep the (keyboard/click) selection visible.
                if let Some(sel) = self.template_selected_row {
                    if let Some(pos) = visible.iter().position(|&i| i == sel) {
                        let skip = (self.template_scroll / row_h) as usize;
                        if pos < skip {
                            self.template_scroll = pos as f64 * row_h;
                        } else if pos >= skip + vis {
                            self.template_scroll = (pos + 1 - vis) as f64 * row_h;
                        }
                    }
                }
                let skip = (self.template_scroll / row_h) as usize;
                let marker_w = ui.measure("[-]", FontKind::Mono, 12.0);
                for (vi, &idx) in
                    visible.iter().skip(skip).take(vis).enumerate()
                {
                    let ry = y + vi as f64 * row_h;
                    let r = Rect::new(rect.x + 2.0, ry - 2.0, rect.w - 4.0, row_h);
                    if self.template_selected_row == Some(idx) {
                        ui.fill_rrect(r, 4.0, ui.st.palette.button_hover);
                    }
                    let row = &rows[idx];
                    let indent = rect.x + 8.0 + row.depth as f64 * 18.0;
                    // Marker first: it claims the press ahead of the
                    // full-row clickable below, so a marker click
                    // toggles (and selects) while clicks elsewhere
                    // in the row keep the plain select behaviour.
                    // Leaf rows reserve the same width as a spacer.
                    if let Some(marker) =
                        template_pane::marker_for(row, &collapsed, idx)
                    {
                        ui.text(
                            indent,
                            ry,
                            marker,
                            FontKind::Mono,
                            12.0,
                            ui.st.palette.text,
                        );
                        let marker_rect =
                            Rect::new(indent, ry - 2.0, marker_w + 6.0, row_h);
                        if ui.clickable(
                            &format!("dock_template_toggle_{idx}"),
                            marker_rect,
                        ) {
                            let toggled = self.tabs[self.active]
                                .template
                                .as_mut()
                                .map_or(false, |state| {
                                    template_pane::toggle_collapsed(
                                        &state.rows,
                                        &mut state.collapsed,
                                        idx,
                                    )
                                });
                            if toggled {
                                self.template_row_selected(idx);
                            }
                        }
                    }
                    let label_x = indent + marker_w + 6.0;
                    ui.text(
                        label_x,
                        ry,
                        &fit_text(
                            ui,
                            &row.label,
                            FontKind::Mono,
                            12.0,
                            (rect.right() - label_x - 8.0).max(40.0),
                        ),
                        FontKind::Mono,
                        12.0,
                        ui.st.palette.text,
                    );
                    if ui.clickable(&format!("dock_template_row_{idx}"), r) {
                        self.template_row_selected(idx);
                    }
                }
            }
        }
    }

    fn draw_inspector(&mut self, ui: &mut Ui, rect: Rect) {
        ui.fill(rect, ui.st.palette.window);
        ui.register_scroll("inspector", rect);
        let ed = &self.tabs[self.active];
        let caret = ed.caret.min(ed.len());
        let doc_len = ed.len();
        // Edit buffers reseed when the caret moves (Windows build).
        if caret != self.inspector_last_caret || ed.id != self.inspector_last_tab {
            self.inspector_texts.clear();
            self.inspector_last_caret = caret;
            self.inspector_last_tab = ed.id;
        }
        let rows = apply_inspector_prefs(
            inspect(&ed.doc, caret, self.inspector.endian, self.inspector.hex_basis),
            &self.settings,
        );
        if self
            .inspector
            .selected
            .is_some_and(|s| s >= rows.len())
        {
            self.inspector.selected = None;
        }
        let mut y = rect.y + 4.0;
        ui.text(rect.x + 8.0, y, "Data inspector", FontKind::SansBold, 13.0, ui.st.palette.text);
        y += 22.0;
        // Array navigation: |<  <  >  >| by the selected row's step.
        let step: u64 = self
            .inspector
            .selected
            .and_then(|s| rows.get(s))
            .map(|r| (r.byte_len as u64).max(1))
            .unwrap_or(1);
        let nav = [
            ("insp_nav_first", "|<", 0u64),
            ("insp_nav_prev", "<", caret.saturating_sub(step)),
            ("insp_nav_next", ">", (caret + step).min(doc_len)),
            ("insp_nav_last", ">|", doc_len),
        ];
        let mut nx = rect.x + 8.0;
        for (id, label, target) in nav {
            if ui.button(id, Rect::new(nx, y, 44.0, 20.0), label, true) {
                self.actions.push(Action::GotoOffset(target));
            }
            nx += 48.0;
        }
        y += 26.0;
        ui.hline(rect.x, rect.right(), y - 4.0, ui.st.palette.border);
        // Bottom controls (byte order + hex basis) like the
        // Windows build; the row list scrolls above them.
        let ctrl_y = rect.bottom() - 54.0;
        ui.hline(rect.x, rect.right(), ctrl_y, ui.st.palette.border);
        let le_r = Rect::new(rect.right() - 86.0, ctrl_y + 4.0, 40.0, 20.0);
        let be_r = Rect::new(rect.right() - 44.0, ctrl_y + 4.0, 40.0, 20.0);
        // Segmented LE/BE toggle (Breeze style): recessed
        // container, active segment filled accent-blue.
        ui.fill_rrect(Rect::new(le_r.x - 2.0, le_r.y - 2.0, be_r.right() - le_r.x + 4.0, le_r.h + 4.0), 6.0, ui.st.palette.button_hover);
        if ui.segmented_button("insp_le", le_r, "LE", self.inspector.endian == Endian::Little) {
            self.inspector.endian = Endian::Little;
            self.settings.endian = Endian::Little;
            self.dirty = true;
        }
        if ui.segmented_button("insp_be", be_r, "BE", self.inspector.endian == Endian::Big) {
            self.inspector.endian = Endian::Big;
            self.settings.endian = Endian::Big;
            self.dirty = true;
        }
        ui.text(rect.x + 8.0, ctrl_y + 6.0, "Byte order", FontKind::Sans, 12.0, ui.st.palette.text);
        let mut hex_on = self.inspector.hex_basis;
        if ui.checkbox("insp_hexbasis", Rect::new(rect.x + 8.0, ctrl_y + 28.0, 200.0, 20.0), "Hex basis", &mut hex_on) {
            self.inspector.hex_basis = hex_on;
            self.settings.hex_basis = hex_on;
            self.dirty = true;
        }

        let row_h = 21.0;
        let visible = (((ctrl_y - 4.0) - y) / row_h).floor().max(1.0) as usize;
        let max_scroll = (rows.len().saturating_sub(visible) as f64 * row_h).max(0.0);
        self.inspector.scroll = self.inspector.scroll.clamp(0.0, max_scroll);
        let skip = (self.inspector.scroll / row_h) as usize;
        let label_w = (rect.w * 0.52).max(80.0);
        let mut pending_commit: Option<String> = None;
        for (i, row) in rows.iter().enumerate().skip(skip).take(visible.max(1)) {
            let ry = y + (i - skip) as f64 * row_h;
            let rr = Rect::new(rect.x + 2.0, ry, rect.w - 4.0, row_h - 2.0);
            let selected = self.inspector.selected == Some(i);
            if selected {
                ui.fill_rrect(rr, 4.0, ui.st.palette.button_hover);
                ui.fill_rrect(Rect::new(rr.x + 1.0, rr.y + 2.0, 3.0, rr.h - 4.0), 1.5, ui.st.palette.accent);
            } else if ui.hovered(rr) {
                ui.fill_rrect(rr, 4.0, ui.st.palette.button_hover);
            }
            let dim = row.display == "Invalid";
            let fg = if dim { ui.st.palette.text_dim } else { ui.st.palette.text };
            let dlabel = self
                .settings
                .inspector_renames
                .iter()
                .find(|(k, _)| *k == row.label)
                .map(|(_, v)| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&row.label);
            ui.text(rr.x + 6.0, ry + 3.0, dlabel, FontKind::Sans, 12.0, fg);
            if row.editable {
                let key = format!("{}@{caret}", row.label);
                let fid = format!("insp_edit_{key}");
                let buf = self
                    .inspector_texts
                    .entry(key)
                    .or_insert_with(|| row.display.clone());
                let out = ui.text_field(
                    &fid,
                    Rect::new(rr.x + label_w, ry + 1.0, rr.w - label_w - 6.0, row_h - 3.0),
                    buf,
                    true,
                );
                if matches!(out, FieldOutcome::Submitted) {
                    ui.st.focus = None;
                    self.inspector_focus_id = None;
                    pending_commit = Some(row.label.clone());
                }
            } else {
                let mut val = row.display.clone();
                while ui.measure(&val, FontKind::Sans, 12.0) > rr.w - label_w - 12.0 && val.len() > 4 {
                    val.pop();
                }
                ui.text(rr.x + label_w, ry + 3.0, &val, FontKind::Sans, 12.0, fg);
            }
            // Go-to link claims before the whole-row clickable.
            if let Some(off) = row.goto_offset {
                let gr = Rect::new(rr.x + label_w - 56.0, ry + 2.0, 52.0, row_h - 4.0);
                ui.text(gr.x + 2.0, ry + 3.0, "go to:", FontKind::Sans, 12.0, ui.st.palette.accent);
                ui.link(gr);
                if ui.clickable(&format!("insp_goto_{i}"), gr) {
                    self.actions.push(Action::GotoOffset(off));
                }
            }
            if ui.clickable(&format!("insp_row_{i}"), rr) {
                self.inspector.selected = Some(i);
                self.dirty = true;
            }
        }
        // Commit on Enter, else on focus loss (click-away, Esc,
        // focus moving to another field) — Windows-build rules.
        if let Some(label) = pending_commit {
            self.commit_inspector_field(&label, &rows);
        } else {
            let cur_focus = ui
                .st
                .focus
                .clone()
                .filter(|f| f.starts_with("insp_edit_"));
            if self.inspector_focus_id.is_some() && self.inspector_focus_id != cur_focus {
                if let Some(prev) = self.inspector_focus_id.take() {
                    let key = &prev["insp_edit_".len()..];
                    let label = key.rsplit_once('@').map(|(l, _)| l.to_string());
                    if let Some(label) = label {
                        self.commit_inspector_field(&label, &rows);
                    }
                }
            }
            self.inspector_focus_id = cur_focus;
        }
    }

    fn draw_dialog(&mut self, ui: &mut Ui, win: Rect) {
        // Take the dialog out so field borrows stay simple.
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let mut close: bool;
        let is_error_dialog = matches!(dialog, Dialog::Error { .. });
        let is_warning_dialog = matches!(dialog, Dialog::Warning { .. });
        let is_info_dialog = matches!(dialog, Dialog::Info { .. });
        match &mut dialog {
            Dialog::Goto { input, base, relative, error } => {
                if ui.st.focus.is_none() {
                    ui.st.focus = Some("goto_input".to_string());
                }
                let (content, x_clicked) = ui.dialog(win, "Go to", 340.0, 270.0);
                close = x_clicked;
                let mut y = content.y;
                ui.text(content.x, y + 3.0, "Offset:", FontKind::Sans, 13.0, ui.st.palette.text);
                let out = ui.text_field("goto_input", Rect::new(content.x + 52.0, y, 220.0, 24.0), input, true);
                if matches!(out, FieldOutcome::Cancelled) {
                    close = true;
                }
                y += 32.0;
                let bases = [
                    (OffsetBase::Hex, "hex"),
                    (OffsetBase::Decimal, "dec"),
                    (OffsetBase::Octal, "oct"),
                ];
                let mut bx = content.x;
                for (i, (b, lbl)) in bases.iter().enumerate() {
                    if ui.radio(&format!("goto_base_{i}"), Rect::new(bx, y, 70.0, 22.0), lbl, *base == *b) {
                        *base = *b;
                    }
                    bx += 74.0;
                }
                y += 28.0;
                ui.text(content.x, y, "Offset relative to", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 22.0;
                let rels = [
                    (GotoRel::Begin, "begin"),
                    (GotoRel::Current, "current offset"),
                    (GotoRel::End, "end (backwards)"),
                ];
                for (i, (r, lbl)) in rels.iter().enumerate() {
                    if ui.radio(&format!("goto_rel_{i}"), Rect::new(content.x, y, 220.0, 22.0), lbl, *relative == *r) {
                        *relative = *r;
                    }
                    y += 24.0;
                }
                if !error.is_empty() {
                    ui.text(content.x, y, error, FontKind::Sans, 13.0, ui.st.palette.text);
                    y += 20.0;
                }
                let do_ok = ui.button("dlg_ok", Rect::new(content.x, y, 70.0, 26.0), "OK", true);
                if do_ok || matches!(out, FieldOutcome::Submitted) {
                    match self.do_goto(input, *base, *relative) {
                        Ok(()) => close = true,
                        Err(e) => *error = e,
                    }
                }
            }
            Dialog::SelectBlock { start, end, use_length, base, error } => {
                if ui.st.focus.is_none() {
                    ui.st.focus = Some("sel_start".to_string());
                }
                let (content, x_clicked) = ui.dialog(win, "Select block", 340.0, 250.0);
                close = x_clicked;
                let mut y = content.y;
                ui.text(content.x, y + 3.0, "Start-offset:", FontKind::Sans, 13.0, ui.st.palette.text);
                let o1 = ui.text_field("sel_start", Rect::new(content.x + 92.0, y, 160.0, 24.0), start, true);
                y += 32.0;
                if ui.radio("sel_mode_end", Rect::new(content.x, y, 110.0, 22.0), "End-offset:", !*use_length) {
                    *use_length = false;
                }
                let o2 = ui.text_field("sel_end", Rect::new(content.x + 112.0, y - 2.0, 140.0, 24.0), end, true);
                y += 28.0;
                if ui.radio("sel_mode_len", Rect::new(content.x, y, 90.0, 22.0), "Length:", *use_length) {
                    *use_length = true;
                }
                let lw = ui.measure("(in the selected base)", FontKind::Sans, 13.0);
                ui.text(content.x + 96.0, y + 3.0, "(in the selected base)", FontKind::Sans, 13.0, ui.st.palette.text_dim);
                let _ = lw;
                y += 28.0;
                let bases = [
                    (OffsetBase::Hex, "hex"),
                    (OffsetBase::Decimal, "dec"),
                    (OffsetBase::Octal, "oct"),
                ];
                let mut bx = content.x;
                for (i, (b, lbl)) in bases.iter().enumerate() {
                    if ui.radio(&format!("sel_base_{i}"), Rect::new(bx, y, 70.0, 22.0), lbl, *base == *b) {
                        *base = *b;
                    }
                    bx += 74.0;
                }
                y += 28.0;
                if !error.is_empty() {
                    ui.text(content.x, y, error, FontKind::Sans, 13.0, ui.st.palette.text);
                    y += 20.0;
                }
                let do_sel = ui.button("dlg_ok", Rect::new(content.x, y, 80.0, 26.0), "Select", true);
                if do_sel
                    || matches!(o1, FieldOutcome::Submitted)
                    || matches!(o2, FieldOutcome::Submitted)
                {
                    match self.do_select_block(start, end, *use_length, *base) {
                        Ok(()) => close = true,
                        Err(e) => *error = e,
                    }
                }
                if matches!(o1, FieldOutcome::Cancelled) || matches!(o2, FieldOutcome::Cancelled) {
                    close = true;
                }
            }
            Dialog::Fill { passes, selected, random, hex, lo, hi, error } => {
                let (content, x_clicked) = ui.dialog(win, "Fill selection", 540.0, 300.0);
                close = x_clicked;
                let mut y = content.y;
                // Commit the pattern fields into the selected pass
                // (when valid), mirroring the Windows build.
                let commit_fields = |passes: &mut Vec<WipePass>,
                                     selected: Option<usize>,
                                     random: bool,
                                     hex: &str,
                                     lo: &str,
                                     hi: &str|
                 -> Result<(), String> {
                    let pass = parse_fill_fields(random, hex, lo, hi)?;
                    if let Some(i) = selected {
                        if i < passes.len() {
                            passes[i] = pass;
                        }
                    }
                    Ok(())
                };

                // Left column: pass list + Add/Delete.
                let list_w = 175.0;
                ui.text(content.x, y, "Passes", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 20.0;
                let list_y = y;
                let row_h = 22.0;
                let max_rows = 6usize;
                for i in 0..passes.len().min(max_rows) {
                    let r = Rect::new(content.x, list_y + i as f64 * row_h, list_w, row_h);
                    if *selected == Some(i) {
                        ui.fill_rrect(r, 4.0, ui.st.palette.button_hover);
                    }
                    ui.text(r.x + 6.0, r.y + 3.0, &format!("{}. pass", i + 1), FontKind::Sans, 13.0, ui.st.palette.text);
                    if ui.clickable(&format!("fill_pass_{i}"), r) {
                        let _ = commit_fields(passes, *selected, *random, hex, lo, hi);
                        *selected = Some(i);
                        load_fill_fields(&passes[i].clone(), random, hex, lo, hi);
                    }
                }
                y = list_y + (passes.len().min(max_rows) as f64) * row_h + 4.0;
                if ui.button("fill_add", Rect::new(content.x, y, 60.0, 24.0), "Add", true) {
                    if commit_fields(passes, *selected, *random, hex, lo, hi).is_ok() {
                        let new_pass = selected
                            .and_then(|i| passes.get(i).cloned())
                            .unwrap_or(WipePass::Hex(vec![0]));
                        passes.push(new_pass);
                        *selected = Some(passes.len() - 1);
                        load_fill_fields(&passes[passes.len() - 1].clone(), random, hex, lo, hi);
                    }
                }
                let can_delete = selected.is_some() && passes.len() > 1;
                if ui.button("fill_del", Rect::new(content.x + 66.0, y, 70.0, 24.0), "Delete", can_delete) {
                    if let Some(i) = selected.take() {
                        if i < passes.len() {
                            passes.remove(i);
                        }
                        *selected = if passes.is_empty() {
                            None
                        } else {
                            Some(i.min(passes.len() - 1))
                        };
                        if let Some(si) = *selected {
                            load_fill_fields(&passes[si].clone(), random, hex, lo, hi);
                        }
                    }
                }

                // Right column: fill pattern of the selected pass.
                let gx = content.x + list_w + 16.0;
                let gw = content.w - list_w - 16.0;
                let mut gy = content.y;
                ui.stroke_rrect(Rect::new(gx - 6.0, gy - 4.0, gw + 12.0, 118.0), 6.0, ui.st.palette.border, 1.0);
                ui.text(gx, gy, "Fill pattern of pass", FontKind::Sans, 13.0, ui.st.palette.text);
                gy += 24.0;
                let mut fields_changed = false;
                if ui.radio("fill_rhex", Rect::new(gx, gy, 140.0, 22.0), "Hex-values:", !*random) {
                    *random = false;
                    fields_changed = true;
                }
                gy += 24.0;
                let o_hex = ui.text_field("fill_hex", Rect::new(gx + 20.0, gy, 220.0, 24.0), hex, !*random);
                if matches!(o_hex, FieldOutcome::Changed) {
                    fields_changed = true;
                }
                gy += 30.0;
                if ui.radio("fill_rrnd", Rect::new(gx, gy, 150.0, 22.0), "Random bytes:", *random) {
                    *random = true;
                    fields_changed = true;
                }
                gy += 24.0;
                ui.text(gx + 20.0, gy + 3.0, "Range (decimal):", FontKind::Sans, 13.0, ui.st.palette.text);
                let range_x = gx + 20.0 + ui.measure("Range (decimal):", FontKind::Sans, 13.0) + 6.0;
                let o_lo = ui.text_field("fill_lo", Rect::new(range_x, gy, 50.0, 24.0), lo, *random);
                ui.text(range_x + 54.0, gy + 3.0, "-", FontKind::Sans, 13.0, ui.st.palette.text);
                let o_hi = ui.text_field("fill_hi", Rect::new(range_x + 66.0, gy, 50.0, 24.0), hi, *random);
                if matches!(o_lo, FieldOutcome::Changed) || matches!(o_hi, FieldOutcome::Changed) {
                    fields_changed = true;
                }
                if fields_changed {
                    let _ = commit_fields(passes, *selected, *random, hex, lo, hi);
                }
                // Live parse error (red), like the Windows build.
                if let Err(e) = parse_fill_fields(*random, hex, lo, hi) {
                    ui.text(gx, gy + 28.0, &e, FontKind::Sans, 13.0, (0.8, 0.0, 0.0));
                }

                // Presets.
                let py = content.y + 150.0;
                ui.stroke_rrect(Rect::new(content.x - 4.0, py - 4.0, content.w + 8.0, 52.0), 6.0, ui.st.palette.border, 1.0);
                ui.text(content.x, py, "Preset deletion methods", FontKind::Sans, 13.0, ui.st.palette.text);
                if ui.button("fill_preset_zero", Rect::new(content.x, py + 20.0, 100.0, 24.0), "Zerobytes", true) {
                    *passes = fill_preset_passes(false);
                    *selected = Some(0);
                    load_fill_fields(&passes[0].clone(), random, hex, lo, hi);
                }
                if ui.button("fill_preset_dod", Rect::new(content.x + 108.0, py + 20.0, 140.0, 24.0), "DoD Sanitizing", true) {
                    *passes = fill_preset_passes(true);
                    *selected = Some(0);
                    load_fill_fields(&passes[0].clone(), random, hex, lo, hi);
                }

                y = py + 62.0;
                if !error.is_empty() {
                    ui.text(content.x, y, error, FontKind::Sans, 13.0, (0.8, 0.0, 0.0));
                    y += 20.0;
                }
                let bx = content.right() - 160.0;
                if ui.button("dlg_ok", Rect::new(bx, y, 70.0, 26.0), "OK", true) {
                    match commit_fields(passes, *selected, *random, hex, lo, hi) {
                        Ok(()) => match self.do_fill_passes(passes) {
                            Ok(()) => close = true,
                            Err(e) => *error = e,
                        },
                        Err(e) => *error = e,
                    }
                }
                if ui.button("dlg_cancel", Rect::new(bx + 78.0, y, 70.0, 26.0), "Cancel", true) {
                    close = true;
                }
                if ui.take_key(ui::keys::ESCAPE) {
                    close = true;
                }
            }
            Dialog::InsertBytes { pattern, count, error } => {
                if ui.st.focus.is_none() {
                    ui.st.focus = Some("ins_pat".to_string());
                }
                let (content, x_clicked) = ui.dialog(win, "Insert bytes", 380.0, 220.0);
                close = x_clicked;
                let mut y = content.y;
                ui.text(content.x, y, "Pattern (hex), repeated to reach the byte count:", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 22.0;
                let o1 = ui.text_field("ins_pat", Rect::new(content.x, y, 260.0, 24.0), pattern, true);
                y += 32.0;
                ui.text(content.x, y + 3.0, "Byte count:", FontKind::Sans, 13.0, ui.st.palette.text);
                let o2 = ui.text_field("ins_count", Rect::new(content.x + 92.0, y, 120.0, 24.0), count, true);
                y += 32.0;
                if !error.is_empty() {
                    ui.text(content.x, y, error, FontKind::Sans, 13.0, ui.st.palette.text);
                    y += 20.0;
                }
                let apply = |app: &mut App, pattern: &str, count: &str, error: &mut String| -> bool {
                    let pat = match parse_hex_pattern(pattern.trim()) {
                        Ok(p) if !p.is_empty() => p,
                        _ => {
                            *error = "Enter a valid hex pattern, e.g. DE AD".to_string();
                            return false;
                        }
                    };
                    let count: u64 = match count.trim().parse() {
                        Ok(v) if v > 0 => v,
                        _ => {
                            *error = "Byte count must be greater than 0".to_string();
                            return false;
                        }
                    };
                    if count > 16 * 1024 * 1024 {
                        *error = "Byte count is too large for this operation".to_string();
                        return false;
                    }
                    let mut data = Vec::with_capacity(count as usize);
                    while (data.len() as u64) < count {
                        let take = (pat.len() as u64).min(count - data.len() as u64) as usize;
                        data.extend_from_slice(&pat[..take]);
                    }
                    let ed = app.editor();
                    let (sel, caret_pos) = (ed.selection_bytes(), ed.caret.min(ed.len()));
                    let start = sel.map(|(s, _)| s).unwrap_or(caret_pos);
                    app.gate(PendingOp::InsertRepeated {
                        start,
                        delete_end: sel.map(|(_, e)| e),
                        data,
                    });
                    true
                };
                let do_ins = ui.button("dlg_ok", Rect::new(content.x, y, 80.0, 26.0), "Insert", true);
                if do_ins
                    || matches!(o1, FieldOutcome::Submitted)
                    || matches!(o2, FieldOutcome::Submitted)
                {
                    if apply(self, pattern, count, error) {
                        close = true;
                    }
                }
                if matches!(o1, FieldOutcome::Cancelled) || matches!(o2, FieldOutcome::Cancelled) {
                    close = true;
                }
            }
            Dialog::Confirm { message, buttons, dont_ask } => {
                let h = if self.confirm_kind.as_ref().is_some_and(|k| matches!(k, ConfirmKind::SizeChange(_))) { 170.0 } else { 140.0 };
                let (content, x_clicked) = ui.dialog(win, "Confirm", 380.0, h);
                close = x_clicked;
                let mut y = content.y;
                // wrap message by words roughly
                let words: Vec<&str> = message.split_whitespace().collect();
                let mut line = String::new();
                for wd in words {
                    let trial = if line.is_empty() { wd.to_string() } else { format!("{line} {wd}") };
                    if ui.measure(&trial, FontKind::Sans, 13.0) > content.w && !line.is_empty() {
                        ui.text(content.x, y, &line, FontKind::Sans, 13.0, ui.st.palette.text);
                        y += 18.0;
                        line = wd.to_string();
                    } else {
                        line = trial;
                    }
                }
                if !line.is_empty() {
                    ui.text(content.x, y, &line, FontKind::Sans, 13.0, ui.st.palette.text);
                    y += 18.0;
                }
                y += 8.0;
                let show_dont_ask = self
                    .confirm_kind
                    .as_ref()
                    .is_some_and(|k| matches!(k, ConfirmKind::SizeChange(_)));
                if show_dont_ask {
                    ui.checkbox("confirm_dontask", Rect::new(content.x, y, 260.0, 22.0), "Do not ask this question again", dont_ask);
                    y += 26.0;
                }
                let bw = 84.0;
                let total_w = buttons.len() as f64 * (bw + 8.0) - 8.0;
                let mut bx = content.right() - total_w;
                let labels = buttons.clone();
                for (i, label) in labels.iter().enumerate() {
                    if ui.button(&format!("confirm_{i}"), Rect::new(bx, y, bw, 27.0), label, true) {
                        if show_dont_ask && *dont_ask && i == 0 {
                            self.settings.ask_on_size_change = false;
                            save_settings(&self.settings);
                        }
                        self.actions.push(Action::ConfirmChoice(i));
                        close = true;
                    }
                    bx += bw + 8.0;
                }
                if ui.take_key(ui::keys::ESCAPE) {
                    close = true;
                    self.confirm_kind = None;
                }
                // Enter activates the default (first) button, HxD-style.
                if ui.take_key(ui::keys::RETURN) {
                    if show_dont_ask && *dont_ask {
                        self.settings.ask_on_size_change = false;
                        save_settings(&self.settings);
                    }
                    self.actions.push(Action::ConfirmChoice(0));
                    close = true;
                }
            }
            Dialog::About => {
                let (content, x_clicked) = ui.dialog(win, "About HHD", 380.0, 200.0);
                close = x_clicked;
                let mut y = content.y;
                for line in [
                    "HHD Hex Editor",
                    "",
                    "A clean-room clone of the HxD workflow.",
                    "This frontend: direct Wayland + Cairo.",
                    "",
                    "Backend: hhd-core (piece-table document).",
                ] {
                    ui.text(content.x, y, line, FontKind::Sans, 13.0, ui.st.palette.text);
                    y += 20.0;
                }
                if ui.button("dlg_ok", Rect::new(content.right() - 78.0, y + 4.0, 70.0, 26.0), "OK", true) {
                    close = true;
                }
                if ui.take_key(ui::keys::ESCAPE) || ui.take_key(ui::keys::RETURN) {
                    close = true;
                }
            }
            Dialog::Error { text } | Dialog::Warning { text } | Dialog::Info { text } => {
                let title = if is_info_dialog {
                    "HHD Hex Editor"
                } else if is_error_dialog {
                    "HxD"
                } else {
                    "Warning"
                };
                let dh = if is_warning_dialog || is_info_dialog { 210.0 } else { 140.0 };
                let (content, x_clicked) = ui.dialog(win, title, 380.0, dh);
                close = x_clicked;
                let mut y = content.y;
                let words: Vec<&str> = text.split_whitespace().collect();
                let mut line = String::new();
                for wd in words {
                    let trial = if line.is_empty() { wd.to_string() } else { format!("{line} {wd}") };
                    if ui.measure(&trial, FontKind::Sans, 13.0) > content.w && !line.is_empty() {
                        ui.text(content.x, y, &line, FontKind::Sans, 13.0, ui.st.palette.text);
                        y += 18.0;
                        line = wd.to_string();
                    } else {
                        line = trial;
                    }
                }
                if !line.is_empty() {
                    ui.text(content.x, y, &line, FontKind::Sans, 13.0, ui.st.palette.text);
                }
                if ui.button("dlg_ok", Rect::new(content.right() - 78.0, content.bottom() - 34.0, 70.0, 26.0), "OK", true) {
                    close = true;
                }
                if ui.take_key(ui::keys::ESCAPE) || ui.take_key(ui::keys::RETURN) {
                    close = true;
                }
            }
            Dialog::BytesPerRow { input } => {
                if ui.st.focus.is_none() {
                    ui.st.focus = Some("bpr_input".to_string());
                }
                let (content, x_clicked) = ui.dialog(win, "Bytes per row", 300.0, 160.0);
                close = x_clicked;
                let mut y = content.y;
                ui.text(content.x, y + 3.0, "Bytes per row:", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 26.0;
                let out = ui.text_field("bpr_input", Rect::new(content.x, y, 270.0, 24.0), input, true);
                if matches!(out, FieldOutcome::Cancelled) {
                    close = true;
                }
                y += 38.0;
                let do_ok = ui.button("dlg_ok", Rect::new(content.x, y, 70.0, 26.0), "OK", true);
                let cancel = ui.button("dlg_cancel", Rect::new(content.x + 78.0, y, 70.0, 26.0), "Cancel", true);
                if cancel {
                    close = true;
                }
                if do_ok || matches!(out, FieldOutcome::Submitted) {
                    // Canon: out-of-range input is silently ignored.
                    if let Ok(n) = input.trim().parse::<usize>() {
                        if (1..=4096).contains(&n) {
                            self.settings.bytes_per_row = n;
                            save_settings(&self.settings);
                        }
                    }
                    close = true;
                }
            }
            Dialog::Options {
                draft,
                page,
                scroll,
                intel_bpl,
                srecord_bpl,
                c_chars,
                c_bytes,
                font_size_text,
                bpr_text,
                fmt_texts,
                fmt_bg_texts,
                renames,
            } => {
                let (content, x_clicked) = ui.dialog(win, "Options", 700.0, 540.0);
                close = x_clicked;
                let mut y = content.y;
                // Page tabs: General / View / Format / Data inspector / Export.
                let tabs = ["General", "View", "Format", "Data inspector", "Export"];
                let mut tx = content.x;
                for (i, t) in tabs.iter().enumerate() {
                    let tw = ui.measure(t, FontKind::Sans, 13.0) + 20.0;
                    let r = Rect::new(tx, y, tw, 26.0);
                    if *page == i {
                        ui.fill_rrect(r, 6.0, ui.st.palette.surface);
                        ui.stroke_rrect(r, 6.0, ui.st.palette.border, 1.0);
                    } else if ui.hovered(r) {
                        ui.fill_rrect(r, 6.0, ui.st.palette.button_hover);
                    }
                    ui.text(r.x + 10.0, ui.line_top(r, 13.0), t, FontKind::Sans, 13.0, if *page == i || ui.hovered(r) { ui.st.palette.text } else { ui.st.palette.text_dim });
                    if ui.pressed(&format!("opt_tab_{i}"), r) {
                        *page = i;
                        *scroll = 0.0;
                    }
                    tx += tw + 2.0;
                }
                y += 34.0;
                let area = Rect::new(content.x, y, content.w, content.bottom() - 40.0 - y);
                ui.register_scroll("options", area);
                let pal_text = ui.st.palette.text;
                match *page {
                    0 => {
                        // General
                        ui.text(content.x, y, "Theme:", FontKind::Sans, 13.0, pal_text);
                        y += 22.0;
                        let themes = ["Default", "Light", "Dark"];
                        let theme_cur = match draft.theme.as_str() {
                            "dark" => "Dark",
                            "light" => "Light",
                            _ => "Default",
                        };
                        ui.combo("opt_theme", Rect::new(content.x, y, 150.0, 24.0), theme_cur, &themes.iter().map(|t| t.to_string()).collect::<Vec<_>>());
                        y += 34.0;
                        if ui.checkbox("opt_max", Rect::new(content.x, y, 420.0, 22.0), "Open maximized (applies at next launch)", &mut draft.open_maximized) { self.dirty = true; }
                        y += 26.0;
                        if ui.checkbox("opt_par", Rect::new(content.x, y, 520.0, 22.0), "Allow parallel instances (stored; multiple HHD processes are permitted)", &mut draft.parallel_instances) { self.dirty = true; }
                        y += 26.0;
                        if ui.checkbox("opt_bak", Rect::new(content.x, y, 460.0, 22.0), "Create backup (.bak) before overwriting a file", &mut draft.create_backup) { self.dirty = true; }
                        y += 26.0;
                        if ui.checkbox("opt_ask", Rect::new(content.x, y, 420.0, 22.0), "Confirm file size changes", &mut draft.ask_on_size_change) { self.dirty = true; }
                        y += 26.0;
                        // Explorer/disk/notify prefs (canon General page;
                        // explorer verbs are stored-only on Wayland).
                        ui.checkbox("opt_expl_open", Rect::new(content.x, y, 220.0, 22.0), "Open with HHD", &mut draft.explorer_open);
                        ui.checkbox("opt_expl_ro", Rect::new(content.x + 226.0, y, 230.0, 22.0), "Open with HHD (readonly)", &mut draft.explorer_readonly);
                        y += 26.0;
                        if ui.checkbox("opt_diskro", Rect::new(content.x, y, 360.0, 22.0), "Open disks as readonly by default", &mut draft.open_disks_readonly) { self.dirty = true; }
                        y += 26.0;
                        if ui.checkbox("opt_warndisk", Rect::new(content.x, y, 460.0, 22.0), "Warning when opening a disk with write access", &mut draft.warn_disk_write) { self.dirty = true; }
                        y += 26.0;
                        if ui.checkbox("opt_notclip", Rect::new(content.x, y, 480.0, 22.0), "Notify when text copied to clipboard was filtered", &mut draft.notify_clipboard_filtered) { self.dirty = true; }
                        y += 26.0;
                        if ui.checkbox("opt_nottext", Rect::new(content.x, y, 500.0, 22.0), "Notify when characters of a text selection were filtered", &mut draft.notify_text_filtered) { self.dirty = true; }
                        y += 32.0;
                        ui.text(content.x, y, "Configuration file:", FontKind::Sans, 13.0, pal_text);
                        y += 22.0;
                        if ui.radio("opt_cfg_keep", Rect::new(content.x, y, 200.0, 22.0), "Preserve", draft.config_mode == "preserve") {
                            draft.config_mode = "preserve".to_string();
                        }
                        y += 24.0;
                        if ui.radio("opt_cfg_ro", Rect::new(content.x, y, 420.0, 22.0), "Preserve, then make configuration readonly", draft.config_mode == "preserve_readonly") {
                            draft.config_mode = "preserve_readonly".to_string();
                        }
                        y += 24.0;
                        if ui.radio("opt_cfg_reset", Rect::new(content.x, y, 260.0, 22.0), "Discard (= configuration is readonly)", draft.config_mode == "reset") {
                            draft.config_mode = "reset".to_string();
                        }
                    }
                    1 => {
                        // View
                        if ui.checkbox("opt_adapt", Rect::new(content.x, y, 300.0, 22.0), "Adapt to window width", &mut draft.adapt_width) { self.dirty = true; }
                        y += 26.0;
                        if ui.checkbox("opt_insp", Rect::new(content.x, y, 300.0, 22.0), "Show data inspector", &mut draft.show_inspector) { self.dirty = true; }
                        y += 32.0;
                        ui.text(content.x, y, "Bytes per row:", FontKind::Sans, 13.0, pal_text);
                        y += 22.0;
                        ui.text_field("opt_bprn", Rect::new(content.x, y, 110.0, 24.0), bpr_text, true);
                        y += 34.0;
                        ui.text(content.x, y, "Byte group size:", FontKind::Sans, 13.0, pal_text);
                        y += 22.0;
                        let bg = ["1", "2", "4", "8", "16"];
                        ui.combo("opt_group", Rect::new(content.x, y, 100.0, 24.0), &draft.byte_group.to_string(), &bg.iter().map(|s| s.to_string()).collect::<Vec<_>>());
                        y += 34.0;
                        ui.text(content.x, y, "Text encoding:", FontKind::Sans, 13.0, pal_text);
                        y += 22.0;
                        let cs_opts: Vec<String> = TextCharset::ALL.iter().map(|c| c.label().to_string()).collect();
                        ui.combo("opt_charset", Rect::new(content.x, y, 220.0, 24.0), draft.charset.label(), &cs_opts);
                        y += 34.0;
                        ui.text(content.x, y, "Offset base:", FontKind::Sans, 13.0, pal_text);
                        y += 22.0;
                        let ob = ["Hexadecimal", "Decimal", "Octal"];
                        let ob_cur = match draft.offset_base { OffsetBase::Hex => ob[0], OffsetBase::Decimal => ob[1], OffsetBase::Octal => ob[2] };
                        ui.combo("opt_offbase", Rect::new(content.x, y, 170.0, 24.0), ob_cur, &ob.iter().map(|s| s.to_string()).collect::<Vec<_>>());
                        y += 34.0;
                        if ui.checkbox("opt_hexupper", Rect::new(content.x, y, 300.0, 22.0), "Uppercase hex digits", &mut draft.hex_upper) { self.dirty = true; }
                        y += 30.0;
                        ui.text(content.x, y, "Visible columns:", FontKind::Sans, 13.0, pal_text);
                        y += 22.0;
                        let vc = ["Hex and text", "Hex only", "Text only"];
                        let vc_cur = match draft.visible_columns { VisibleColumns::Both => vc[0], VisibleColumns::HexOnly => vc[1], VisibleColumns::TextOnly => vc[2] };
                        ui.combo("opt_vis", Rect::new(content.x, y, 190.0, 24.0), vc_cur, &vc.iter().map(|s| s.to_string()).collect::<Vec<_>>());
                    }
                    2 => {
                        // Format: colours + fonts (canon element list
                        // with fg/bg fields and Bold/Italic/Underline).
                        let mut rows: [(&str, Option<&mut bool>, Option<&mut bool>, Option<&mut bool>); 6] = [
                            ("Offsets and header:", Some(&mut draft.fmt_offset_bold), Some(&mut draft.fmt_offset_italic), Some(&mut draft.fmt_offset_underline)),
                            ("Hex & text:", Some(&mut draft.fmt_data_bold), Some(&mut draft.fmt_data_italic), Some(&mut draft.fmt_data_underline)),
                            ("Hex (odd columns):", Some(&mut draft.fmt_data_odd_bold), Some(&mut draft.fmt_data_odd_italic), Some(&mut draft.fmt_data_odd_underline)),
                            ("Modified data:", Some(&mut draft.fmt_modified_bold), Some(&mut draft.fmt_modified_italic), Some(&mut draft.fmt_modified_underline)),
                            ("Selection background:", None, None, None),
                            ("Selection foreground:", None, None, None),
                        ];
                        for (i, (label, bold, italic, underline)) in rows.iter_mut().enumerate() {
                            ui.text(content.x, y + 3.0, label, FontKind::Sans, 13.0, pal_text);
                            ui.text_field(&format!("opt_fmt_{i}"), Rect::new(content.x + 190.0, y, 100.0, 24.0), &mut fmt_texts[i], true);
                            if i < 4 {
                                ui.text_field(&format!("opt_fmtbg_{i}"), Rect::new(content.x + 296.0, y, 100.0, 24.0), &mut fmt_bg_texts[i], true);
                            }
                            if let Some(b) = bold {
                                ui.checkbox(&format!("opt_fmtb_{i}"), Rect::new(content.x + 404.0, y, 62.0, 22.0), "Bold", b);
                            }
                            if let Some(it) = italic {
                                ui.checkbox(&format!("opt_fmti_{i}"), Rect::new(content.x + 470.0, y, 72.0, 22.0), "Italic", it);
                            }
                            if let Some(u) = underline {
                                ui.checkbox(&format!("opt_fmtu_{i}"), Rect::new(content.x + 546.0, y, 96.0, 22.0), "Underline", u);
                            }
                            y += 30.0;
                        }
                        y += 8.0;
                        ui.text(content.x, y + 3.0, "Font size (0 = automatic):", FontKind::Sans, 13.0, pal_text);
                        ui.text_field("opt_fsize", Rect::new(content.x + 220.0, y, 90.0, 24.0), font_size_text, true);
                        y += 34.0;
                        ui.text(content.x, y + 3.0, "Font family name (info):", FontKind::Sans, 13.0, pal_text);
                        ui.text_field("opt_ffam", Rect::new(content.x + 220.0, y, 240.0, 24.0), &mut draft.font_family, true);
                        y += 34.0;
                        ui.text(content.x, y + 3.0, "Font file (TTF/OTF, optional):", FontKind::Sans, 13.0, pal_text);
                        ui.text_field("opt_fpath", Rect::new(content.x + 220.0, y, 240.0, 24.0), &mut draft.font_path, true);
                        if ui.button("opt_fpick", Rect::new(content.x + 464.0, y, 34.0, 24.0), "...", true) {
                            if let Some(p) = rfd::FileDialog::new()
                                .set_title("Font file")
                                .add_filter("Font", &["ttf", "otf"])
                                .pick_file()
                            {
                                draft.font_path = p.display().to_string();
                            }
                        }
                        y += 28.0;
                        ui.text(content.x, y, "Leave font file empty to use the built-in monospace font.", FontKind::Sans, 12.0, ui.st.palette.text_dim);
                    }
                    3 => {
                        // Data inspector preferences.
                        let labels: Vec<String> = inspect(&HexDocument::new_empty(), 0, Endian::Little, false)
                            .iter()
                            .map(|r| r.label.clone())
                            .collect();
                        // Effective order: saved order first, then missing canonical.
                        let mut eff: Vec<String> = draft
                            .inspector_order
                            .iter()
                            .filter(|l| labels.iter().any(|c| c == *l))
                            .cloned()
                            .collect();
                        for l in &labels {
                            if !eff.contains(l) {
                                eff.push(l.clone());
                            }
                        }
                        ui.text(content.x, y, "Visible", FontKind::SansBold, 13.0, pal_text);
                        ui.text(content.x + 70.0, y, "Type", FontKind::SansBold, 13.0, pal_text);
                        ui.text(content.x + 320.0, y, "Display name", FontKind::SansBold, 13.0, pal_text);
                        ui.text(content.x + 560.0, y, "Order", FontKind::SansBold, 13.0, pal_text);
                        y += 24.0;
                        let row_h = 24.0;
                        let vis = ((area.bottom() - y) / row_h).floor().max(1.0) as usize;
                        let max_scroll = (eff.len().saturating_sub(vis) as f64 * row_h).max(0.0);
                        *scroll = scroll.clamp(0.0, max_scroll);
                        let skip = (*scroll / row_h) as usize;
                        for (vi, label) in eff.iter().enumerate().skip(skip).take(vis) {
                            let ry = y + (vi - skip) as f64 * row_h;
                            let mut visible = !draft.inspector_hidden.iter().any(|h| h == label);
                            if ui.checkbox(&format!("insp_vis_{vi}"), Rect::new(content.x, ry, 60.0, 20.0), "", &mut visible) {
                                if visible {
                                    draft.inspector_hidden.retain(|h| h != label);
                                } else if !draft.inspector_hidden.iter().any(|h| h == label) {
                                    draft.inspector_hidden.push(label.clone());
                                }
                            }
                            ui.text(content.x + 70.0, ry + 2.0, label, FontKind::Sans, 13.0, pal_text);
                            let ci = labels.iter().position(|l| l == label).unwrap_or(0);
                            if ci < renames.len() {
                                ui.text_field(&format!("insp_rename_{ci}"), Rect::new(content.x + 320.0, ry - 1.0, 180.0, 22.0), &mut renames[ci], true);
                            }
                            if ui.button(&format!("insp_up_{vi}"), Rect::new(content.x + 560.0, ry, 44.0, 20.0), "Up", vi > 0) {
                                let mut e2 = eff.clone();
                                e2.swap(vi - 1, vi);
                                draft.inspector_order = e2;
                            }
                            if ui.button(&format!("insp_down_{vi}"), Rect::new(content.x + 608.0, ry, 52.0, 20.0), "Down", vi + 1 < eff.len()) {
                                let mut e2 = eff.clone();
                                e2.swap(vi, vi + 1);
                                draft.inspector_order = e2;
                            }
                        }
                        let by = area.bottom() - 28.0;
                        if ui.button("insp_reset", Rect::new(content.x, by, 180.0, 24.0), "Reset data inspector", true) {
                            draft.inspector_hidden.clear();
                            draft.inspector_order.clear();
                            draft.inspector_renames.clear();
                            for r in renames.iter_mut() {
                                r.clear();
                            }
                        }
                    }
                    _ => {
                        // Export
                        ui.text(content.x, y, "Intel HEX bytes per line:", FontKind::Sans, 13.0, pal_text);
                        y += 22.0;
                        ui.text_field("opt_intel", Rect::new(content.x, y, 110.0, 24.0), intel_bpl, true);
                        y += 36.0;
                        ui.text(content.x, y, "Motorola S-Record bytes per line:", FontKind::Sans, 13.0, pal_text);
                        y += 22.0;
                        ui.text_field("opt_srec", Rect::new(content.x, y, 110.0, 24.0), srecord_bpl, true);
                        y += 38.0;
                        if ui.checkbox("opt_cmode", Rect::new(content.x, y, 520.0, 22.0), "Limit C-array export by characters per line (otherwise by bytes)", &mut draft.export_src_chars_mode) { self.dirty = true; }
                        y += 30.0;
                        ui.text(content.x, y + 3.0, "C export characters per line:", FontKind::Sans, 13.0, pal_text);
                        ui.text_field("opt_cchars", Rect::new(content.x + 240.0, y, 110.0, 24.0), c_chars, draft.export_src_chars_mode);
                        y += 34.0;
                        ui.text(content.x, y + 3.0, "C export bytes per line:", FontKind::Sans, 13.0, pal_text);
                        ui.text_field("opt_cbytes", Rect::new(content.x + 240.0, y, 110.0, 24.0), c_bytes, !draft.export_src_chars_mode);
                    }
                }
                // Footer OK/Cancel.
                let by = content.bottom() - 34.0;
                let bx = content.right() - 160.0;
                if ui.button("dlg_ok", Rect::new(bx, by, 70.0, 26.0), "OK", true) {
                    let parse_range = |t: &str, lo: usize, hi: usize, dst: &mut usize| {
                        if let Ok(n) = t.trim().parse::<usize>() {
                            if (lo..=hi).contains(&n) {
                                *dst = n;
                            }
                        }
                    };
                    parse_range(intel_bpl, 1, 255, &mut draft.export_intel_bpl);
                    parse_range(srecord_bpl, 1, 250, &mut draft.export_srecord_bpl);
                    parse_range(c_chars, 1, 100000, &mut draft.export_src_chars);
                    parse_range(c_bytes, 1, 4096, &mut draft.export_src_bytes);
                    parse_range(bpr_text, 1, 4096, &mut draft.bytes_per_row);
                    if let Ok(f) = font_size_text.trim().parse::<f32>() {
                        draft.font_size = f.clamp(0.0, 32.0);
                    }
                    let parse_col = |t: &str| -> Option<[u8; 4]> {
                        let h = t.trim().strip_prefix('#').unwrap_or(t.trim());
                        if h.len() == 6 {
                            let r = u8::from_str_radix(&h[0..2], 16).ok()?;
                            let g = u8::from_str_radix(&h[2..4], 16).ok()?;
                            let b = u8::from_str_radix(&h[4..6], 16).ok()?;
                            return Some([r, g, b, 255]);
                        }
                        None
                    };
                    if let Some(c) = parse_col(&fmt_texts[0]) { draft.fmt_offset_fg = c; }
                    if let Some(c) = parse_col(&fmt_texts[1]) { draft.fmt_data_fg = c; }
                    if let Some(c) = parse_col(&fmt_texts[2]) { draft.fmt_data_odd_fg = c; }
                    if let Some(c) = parse_col(&fmt_texts[3]) { draft.fmt_modified_fg = c; }
                    if let Some(c) = parse_col(&fmt_texts[4]) { draft.fmt_sel_bg = c; }
                    if let Some(c) = parse_col(&fmt_texts[5]) { draft.fmt_sel_fg = c; }
                    let parse_col_a = |t: &str| -> Option<[u8; 4]> {
                        let h = t.trim().strip_prefix('#').unwrap_or(t.trim());
                        if h.len() == 6 {
                            let r = u8::from_str_radix(&h[0..2], 16).ok()?;
                            let g = u8::from_str_radix(&h[2..4], 16).ok()?;
                            let b = u8::from_str_radix(&h[4..6], 16).ok()?;
                            return Some([r, g, b, 255]);
                        }
                        if h.len() == 8 {
                            let r = u8::from_str_radix(&h[0..2], 16).ok()?;
                            let g = u8::from_str_radix(&h[2..4], 16).ok()?;
                            let b = u8::from_str_radix(&h[4..6], 16).ok()?;
                            let a = u8::from_str_radix(&h[6..8], 16).ok()?;
                            return Some([r, g, b, a]);
                        }
                        None
                    };
                    if let Some(c) = parse_col_a(&fmt_bg_texts[0]) { draft.fmt_offset_bg = c; }
                    if let Some(c) = parse_col_a(&fmt_bg_texts[1]) { draft.fmt_data_bg = c; }
                    if let Some(c) = parse_col_a(&fmt_bg_texts[2]) { draft.fmt_data_odd_bg = c; }
                    if let Some(c) = parse_col_a(&fmt_bg_texts[3]) { draft.fmt_modified_bg = c; }
                    let labels: Vec<String> = inspect(&HexDocument::new_empty(), 0, Endian::Little, false)
                        .iter()
                        .map(|r| r.label.clone())
                        .collect();
                    draft.inspector_renames = labels
                        .iter()
                        .zip(renames.iter())
                        .filter(|(_, v)| !v.trim().is_empty())
                        .map(|(l, v)| (l.clone(), v.clone()))
                        .collect();
                    self.settings = draft.clone();
                    save_settings(&self.settings);
                    self.dirty = true;
                    close = true;
                }
                if ui.button("dlg_cancel", Rect::new(bx + 78.0, by, 70.0, 26.0), "Cancel", true) {
                    close = true;
                }
                if ui.take_key(ui::keys::ESCAPE) {
                    close = true;
                }
            }
            Dialog::Find { state, error, status } => {
                close = self.draw_find_replace(ui, win, state, None, error, status, false);
            }
            Dialog::Replace { state, error, status } => {
                close = self.draw_find_replace(ui, win, state, None, error, status, true);
            }
            Dialog::Compare { src1, src2, vertical, scope_all } => {
                let (content, x_clicked) = ui.dialog(win, "Compare", 460.0, 365.0);
                close = x_clicked;
                let mut y = content.y;
                let src_row = |ui: &mut Ui, y: &mut f64, n: usize, label: &str, val: &mut String, app: &mut App| {
                    ui.text(content.x, *y, label, FontKind::Sans, 13.0, ui.st.palette.text);
                    *y += 22.0;
                    ui.text_field(
                        &format!("cmp_src{n}"),
                        Rect::new(content.x, *y, content.w - 36.0, 24.0),
                        val,
                        true,
                    );
                    if ui.button(&format!("cmp_pick{n}"), Rect::new(content.right() - 32.0, *y, 32.0, 24.0), "...", true) {
                        let title = format!("{n}. Data source");
                        if let Some(p) = rfd::FileDialog::new().set_title(&title).pick_file() {
                            *val = p.display().to_string();
                        }
                    }
                    let _ = app;
                    *y += 34.0;
                };
                src_row(ui, &mut y, 1, "1. Data source:", src1, self);
                src_row(ui, &mut y, 2, "2. Data source:", src2, self);
                ui.text(content.x, y, "Window arrangement", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 20.0;
                if ui.radio("cmp_tile_v", Rect::new(content.x, y, 220.0, 22.0), "Tile vertically", *vertical) {
                    *vertical = true;
                }
                y += 24.0;
                if ui.radio("cmp_tile_h", Rect::new(content.x, y, 220.0, 22.0), "Tile horizontally", !*vertical) {
                    *vertical = false;
                }
                y += 30.0;
                ui.text(content.x, y, "Scope", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 20.0;
                if ui.radio("cmp_scope_all", Rect::new(content.x, y, 220.0, 22.0), "All", *scope_all) {
                    *scope_all = true;
                }
                y += 24.0;
                if ui.radio("cmp_scope_sel", Rect::new(content.x, y, 220.0, 22.0), "Selected data", !*scope_all) {
                    *scope_all = false;
                }
                y += 36.0;
                let bx = content.right() - 160.0;
                if ui.button("dlg_ok", Rect::new(bx, y, 70.0, 26.0), "OK", true) {
                    let (s1, s2, vert, sa) = (src1.clone(), src2.clone(), *vertical, *scope_all);
                    self.start_compare(&s1, &s2, vert, sa);
                    if self.compare.is_some() {
                        close = true;
                    }
                    // On failure start_compare installed an Error
                    // dialog in self.dialog (kept by draw_dialog).
                }
                if ui.button("dlg_cancel", Rect::new(bx + 78.0, y, 70.0, 26.0), "Cancel", true) {
                    close = true;
                }
                if ui.take_key(ui::keys::ESCAPE) {
                    close = true;
                }
            }
            Dialog::Split { src, base, numbered, preset, custom, unit } => {
                let (content, x_clicked) = ui.dialog(win, "Split file", 520.0, 340.0);
                close = x_clicked;
                let mut y = content.y;
                ui.text(content.x, y + 3.0, "File to split:", FontKind::Sans, 13.0, ui.st.palette.text);
                let o1 = ui.text_field("split_src", Rect::new(content.x + 92.0, y, 320.0, 24.0), src, true);
                if ui.button("split_src_pick", Rect::new(content.x + 416.0, y, 34.0, 24.0), "...", true) {
                    if let Some(p) = rfd::FileDialog::new().set_title("File to split").pick_file() {
                        *src = p.display().to_string();
                    }
                }
                y += 34.0;
                ui.text(content.x, y, "Base name for partial files (incl. path):", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 22.0;
                let o2 = ui.text_field("split_base", Rect::new(content.x, y, 320.0, 24.0), base, true);
                if ui.button("split_base_pick", Rect::new(content.x + 324.0, y, 34.0, 24.0), "...", true) {
                    if let Some(p) = rfd::FileDialog::new()
                        .set_title("Base name for partial files")
                        .set_file_name("part")
                        .save_file()
                    {
                        *base = p.display().to_string();
                    }
                }
                y += 38.0;
                ui.stroke_rrect(Rect::new(content.x - 4.0, y - 4.0, content.w + 8.0, 74.0), 6.0, ui.st.palette.border, 1.0);
                ui.text(content.x, y, "Naming pattern for partial files", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 20.0;
                if ui.radio("split_num", Rect::new(content.x, y, 220.0, 22.0), "Number consecutively", *numbered) {
                    *numbered = true;
                }
                y += 24.0;
                if ui.radio("split_prompt", Rect::new(content.x, y, 220.0, 22.0), "Prompt for name", !*numbered) {
                    *numbered = false;
                }
                y += 38.0;
                ui.stroke_rrect(Rect::new(content.x - 4.0, y - 4.0, content.w + 8.0, 86.0), 6.0, ui.st.palette.border, 1.0);
                ui.text(content.x, y, "Size of partial files", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 22.0;
                let preset_labels: Vec<String> = std::iter::once("Custom".to_string())
                    .chain(SPLIT_PRESETS.iter().map(|(l, _)| l.to_string()))
                    .collect();
                let preset_cur = if *preset == 0 {
                    "Custom".to_string()
                } else {
                    SPLIT_PRESETS[*preset - 1].0.to_string()
                };
                ui.combo("split_preset", Rect::new(content.x, y, 260.0, 24.0), &preset_cur, &preset_labels);
                y += 32.0;
                let o3 = ui.text_field("split_custom", Rect::new(content.x, y, 120.0, 24.0), custom, *preset == 0);
                let unit_labels: Vec<String> = SPLIT_UNITS.iter().map(|(l, _)| l.to_string()).collect();
                ui.combo(
                    "split_unit",
                    Rect::new(content.x + 126.0, y, 90.0, 24.0),
                    SPLIT_UNITS[*unit].0,
                    &unit_labels,
                );
                y += 40.0;
                let do_ok = ui.button("dlg_ok", Rect::new(content.x, y, 70.0, 26.0), "OK", true);
                if ui.button("dlg_cancel", Rect::new(content.x + 78.0, y, 70.0, 26.0), "Cancel", true) {
                    close = true;
                }
                if matches!(o1, FieldOutcome::Cancelled)
                    || matches!(o2, FieldOutcome::Cancelled)
                    || matches!(o3, FieldOutcome::Cancelled)
                {
                    close = true;
                }
                if do_ok {
                    let part_size = if *preset == 0 {
                        let v: u64 = custom.trim().parse().unwrap_or(0);
                        v.saturating_mul(SPLIT_UNITS[*unit].1)
                    } else {
                        SPLIT_PRESETS[*preset - 1].1
                    };
                    let srcp = PathBuf::from(src.trim());
                    let len = std::fs::metadata(&srcp).map(|m| m.len()).unwrap_or(0);
                    if part_size == 0 || len == 0 {
                        self.dialog = Some(Dialog::Error {
                            text: "Enter a file and a part size greater than zero.".to_string(),
                        });
                    } else {
                        let count = hhd_core::filetools::split_part_count(len, part_size);
                        let guessed = hhd_core::filetools::split_part_names(Path::new(base.trim()), count);
                        let mut names: Vec<PathBuf> = Vec::new();
                        let mut cancelled = false;
                        if *numbered {
                            names = guessed;
                        } else {
                            for g in &guessed {
                                let fname = g
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                let mut dlg = rfd::FileDialog::new()
                                    .set_title("Name for partial file")
                                    .set_file_name(&fname);
                                if let Some(parent) = g.parent() {
                                    dlg = dlg.set_directory(parent.to_path_buf());
                                }
                                match dlg.save_file() {
                                    Some(p) => names.push(p),
                                    None => {
                                        cancelled = true;
                                        break;
                                    }
                                }
                            }
                        }
                        if cancelled {
                            self.status_msg = Some("Split cancelled".to_string());
                            self.dirty = true;
                        } else {
                            match hhd_core::filetools::split_file(&srcp, part_size, &names) {
                                Ok(written) => {
                                    self.status_msg =
                                        Some(format!("Split into {} part(s)", written.len()));
                                    close = true;
                                    self.dirty = true;
                                }
                                Err(e) => {
                                    self.dialog = Some(Dialog::Error {
                                        text: format!("Split failed:\n{e}"),
                                    });
                                }
                            }
                        }
                    }
                }
                if ui.take_key(ui::keys::ESCAPE) {
                    close = true;
                }
            }
            Dialog::Concat { files, selected, output, scroll } => {
                let (content, x_clicked) = ui.dialog(win, "Concatenate files", 520.0, 360.0);
                close = x_clicked;
                let mut y = content.y;
                ui.text(content.x, y, "File list (in order of concatenation)", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 22.0;
                let list_h = 140.0;
                let row_h = 20.0;
                let visible = (list_h / row_h) as usize;
                let max_scroll = (files.len().saturating_sub(visible) as f64 * row_h).max(0.0);
                *scroll = scroll.clamp(0.0, max_scroll);
                let skip = (*scroll / row_h) as usize;
                ui.stroke_rrect(Rect::new(content.x, y, 300.0, list_h), 6.0, ui.st.palette.border, 1.0);
                for (vi, i) in (skip..files.len()).take(visible).enumerate() {
                    let r = Rect::new(content.x + 2.0, y + 2.0 + vi as f64 * row_h, 296.0, row_h - 2.0);
                    if *selected == Some(i) {
                        ui.fill_rrect(r, 4.0, ui.st.palette.button_hover);
                    }
                    let mut lbl = files[i].display().to_string();
                    while ui.measure(&lbl, FontKind::Mono, 12.0) > 290.0 && lbl.len() > 4 {
                        lbl.pop();
                    }
                    ui.text(r.x + 4.0, r.y + 2.0, &lbl, FontKind::Mono, 12.0, ui.st.palette.text);
                    if ui.clickable(&format!("concat_row_{i}"), r) {
                        *selected = Some(i);
                    }
                }
                let bx = content.x + 308.0;
                let can_up = selected.is_some_and(|i| i > 0);
                let can_down = selected.is_some_and(|i| i + 1 < files.len());
                if ui.button("concat_up", Rect::new(bx, y, 70.0, 26.0), "Up", can_up) {
                    if let Some(i) = *selected {
                        files.swap(i - 1, i);
                        *selected = Some(i - 1);
                    }
                }
                if ui.button("concat_down", Rect::new(bx, y + 32.0, 70.0, 26.0), "Down", can_down) {
                    if let Some(i) = *selected {
                        files.swap(i, i + 1);
                        *selected = Some(i + 1);
                    }
                }
                y += list_h + 10.0;
                if ui.button("concat_add", Rect::new(content.x, y, 80.0, 26.0), "Add...", true) {
                    if let Some(picked) = rfd::FileDialog::new().set_title("Add files").pick_files() {
                        files.extend(picked);
                    }
                }
                if ui.button("concat_del", Rect::new(content.x + 86.0, y, 80.0, 26.0), "Delete", selected.is_some()) {
                    if let Some(i) = selected.take() {
                        if i < files.len() {
                            files.remove(i);
                        }
                    }
                }
                if ui.button("concat_clear", Rect::new(content.x + 172.0, y, 80.0, 26.0), "Clear", true) {
                    files.clear();
                    *selected = None;
                }
                y += 36.0;
                ui.text(content.x, y + 3.0, "Output file name:", FontKind::Sans, 13.0, ui.st.palette.text);
                let ow = ui.measure("Output file name:", FontKind::Sans, 13.0) + 8.0;
                let o_out = ui.text_field("concat_output", Rect::new(content.x + ow, y, 320.0, 24.0), output, true);
                if ui.button("concat_out_pick", Rect::new(content.x + ow + 324.0, y, 34.0, 24.0), "...", true) {
                    if let Some(p) = rfd::FileDialog::new()
                        .set_title("Output file name")
                        .set_file_name("concatenated.bin")
                        .save_file()
                    {
                        *output = p.display().to_string();
                    }
                }
                y += 36.0;
                if ui.button("dlg_ok", Rect::new(content.x, y, 70.0, 26.0), "OK", true) {
                    match hhd_core::filetools::concatenate_files(files, Path::new(output.trim())) {
                        Ok(n) => {
                            self.status_msg =
                                Some(format!("Concatenated into {output} ({n} bytes)"));
                            close = true;
                            self.dirty = true;
                        }
                        Err(e) => {
                            self.dialog = Some(Dialog::Error {
                                text: format!("Concatenate failed:\n{e}"),
                            });
                        }
                    }
                }
                if ui.button("dlg_cancel", Rect::new(content.x + 78.0, y, 70.0, 26.0), "Cancel", true) {
                    close = true;
                }
                if matches!(o_out, FieldOutcome::Cancelled) {
                    close = true;
                }
                if ui.take_key(ui::keys::ESCAPE) {
                    close = true;
                }
            }
            Dialog::Wipe { files, passes, selected, random, hex, lo, hi, error } => {
                let (content, x_clicked) = ui.dialog(win, "Wipe securely (Shredder)", 540.0, 330.0);
                close = x_clicked;
                let mut y = content.y;
                let list_w = 210.0;
                ui.text(content.x, y, "Passes", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 20.0;
                let list_y = y;
                let row_h = 22.0;
                let max_rows = 6usize;
                for i in 0..passes.len().min(max_rows) {
                    let label = match &passes[i] {
                        WipePass::Hex(bytes) => bytes
                            .iter()
                            .map(|b| format!("{b:02X}"))
                            .collect::<Vec<_>>()
                            .join(" "),
                        WipePass::Random(l, h) => format!("Random bytes ({l}-{h})"),
                    };
                    let r = Rect::new(content.x, list_y + i as f64 * row_h, list_w, row_h);
                    if *selected == Some(i) {
                        ui.fill_rrect(r, 4.0, ui.st.palette.button_hover);
                    }
                    ui.text(r.x + 6.0, r.y + 3.0, &label, FontKind::Sans, 13.0, ui.st.palette.text);
                    if ui.clickable(&format!("wipe_pass_{i}"), r) {
                        *selected = Some(i);
                        load_fill_fields(&passes[i].clone(), random, hex, lo, hi);
                    }
                }
                y = list_y + (passes.len().min(max_rows) as f64) * row_h + 4.0;
                if ui.button("wipe_add", Rect::new(content.x, y, 60.0, 24.0), "Add", true) {
                    let parsed = if *random {
                        let lo_v: u8 = lo.trim().parse().unwrap_or(0);
                        let hi_v: u8 = hi.trim().parse().unwrap_or(255);
                        if lo_v <= hi_v {
                            Ok(WipePass::Random(lo_v, hi_v))
                        } else {
                            Err("random range minimum must not exceed maximum".to_string())
                        }
                    } else {
                        parse_hex_pattern(hex.trim()).map(WipePass::Hex)
                    };
                    match parsed {
                        Ok(pass) => {
                            passes.push(pass);
                            *selected = Some(passes.len() - 1);
                            *error = String::new();
                        }
                        Err(e) => {
                            *error = format!("Invalid pass pattern:\n{e}");
                        }
                    }
                }
                if ui.button("wipe_del", Rect::new(content.x + 66.0, y, 70.0, 24.0), "Delete", selected.is_some()) {
                    if let Some(i) = selected.take() {
                        if i < passes.len() {
                            passes.remove(i);
                        }
                    }
                }

                let gx = content.x + list_w + 16.0;
                let gw = content.w - list_w - 16.0;
                let mut gy = content.y;
                ui.stroke_rrect(Rect::new(gx - 6.0, gy - 4.0, gw + 12.0, 118.0), 6.0, ui.st.palette.border, 1.0);
                ui.text(gx, gy, "Fill pattern of pass", FontKind::Sans, 13.0, ui.st.palette.text);
                gy += 24.0;
                if ui.radio("wipe_rhex", Rect::new(gx, gy, 140.0, 22.0), "Hex-values:", !*random) {
                    *random = false;
                }
                gy += 24.0;
                let _ = ui.text_field("wipe_hex", Rect::new(gx + 20.0, gy, 160.0, 24.0), hex, !*random);
                gy += 30.0;
                if ui.radio("wipe_rrnd", Rect::new(gx, gy, 150.0, 22.0), "Random bytes:", *random) {
                    *random = true;
                }
                gy += 24.0;
                ui.text(gx + 20.0, gy + 3.0, "Range (decimal):", FontKind::Sans, 13.0, ui.st.palette.text);
                let range_x = gx + 20.0 + ui.measure("Range (decimal):", FontKind::Sans, 13.0) + 6.0;
                let _ = ui.text_field("wipe_lo", Rect::new(range_x, gy, 50.0, 24.0), lo, *random);
                ui.text(range_x + 54.0, gy + 3.0, "-", FontKind::Sans, 13.0, ui.st.palette.text);
                let _ = ui.text_field("wipe_hi", Rect::new(range_x + 66.0, gy, 50.0, 24.0), hi, *random);

                let py = content.y + 150.0;
                ui.text(content.x, py, "Preset deletion methods", FontKind::Sans, 13.0, ui.st.palette.text);
                if ui.button("wipe_preset_zero", Rect::new(content.x, py + 20.0, 100.0, 24.0), "Zerobytes", true) {
                    *passes = vec![WipePass::Hex(vec![0x00])];
                    *selected = Some(0);
                }
                if ui.button("wipe_preset_dod", Rect::new(content.x + 108.0, py + 20.0, 140.0, 24.0), "DoD Sanitizing", true) {
                    *passes = fill_preset_passes(true);
                    *selected = Some(0);
                }

                y = py + 56.0;
                if !error.is_empty() {
                    for line in error.lines() {
                        ui.text(content.x, y, line, FontKind::Sans, 13.0, (0.8, 0.0, 0.0));
                        y += 18.0;
                    }
                }
                let bx = content.right() - 160.0;
                if ui.button("dlg_ok", Rect::new(bx, y, 70.0, 26.0), "OK", true) {
                    if passes.is_empty() {
                        *error = "No passes configured.".to_string();
                    } else {
                        self.dialog = Some(Dialog::ShredderConfirm {
                            files: files.clone(),
                            passes: passes.clone(),
                            selected: *selected,
                            random: *random,
                            hex: hex.clone(),
                            lo: lo.clone(),
                            hi: hi.clone(),
                        });
                        close = true;
                    }
                }
                if ui.button("dlg_cancel", Rect::new(bx + 78.0, y, 70.0, 26.0), "Cancel", true) {
                    close = true;
                }
                if ui.take_key(ui::keys::ESCAPE) {
                    close = true;
                }
            }
            Dialog::MemorySections { regions, selected, scroll } => {
                const KEY_DOWN: u32 = 0xff54;
                const KEY_UP: u32 = 0xff52;
                const KEY_HOME: u32 = 0xff50;
                const KEY_END: u32 = 0xff57;
                const KEY_PRIOR: u32 = 0xff55;
                const KEY_NEXT: u32 = 0xff56;
                if ui.st.focus.is_none() {
                    ui.st.focus = Some("sec_list".to_string());
                }
                let (content, x_clicked) = ui.dialog(win, "Memory sections", 420.0, 340.0);
                close = x_clicked;
                let total = regions.len();
                let fmt_size = |size: u64| -> String {
                    if size < 1024 {
                        format!("{size} B")
                    } else if size < 1024 * 1024 {
                        format!("{} KiB", size / 1024)
                    } else if size < 1024 * 1024 * 1024 {
                        format!("{} MiB", size / (1024 * 1024))
                    } else {
                        format!("{} GiB", size / (1024 * 1024 * 1024))
                    }
                };
                let mut y = content.y;
                ui.text(content.x, y + 3.0, "Base - End  Size  Protection:", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 24.0;
                let list_rect = Rect::new(content.x, y, content.w, 200.0);
                ui.fill_rrect(list_rect, 4.0, ui.st.palette.surface);
                ui.stroke_rrect(list_rect, 4.0, ui.st.palette.border, 1.0);
                let row_h = 24.0;
                let vis = (list_rect.h / row_h).floor().max(1.0) as usize;
                let mut changed = false;
                if total > 0 {
                    if *selected >= total {
                        *selected = total - 1;
                    }
                    let cur = *selected;
                    let mut n = cur;
                    if ui.take_key(KEY_DOWN) { n = (cur + 1).min(total - 1); }
                    if ui.take_key(KEY_UP) { n = cur.saturating_sub(1); }
                    if ui.take_key(KEY_HOME) { n = 0; }
                    if ui.take_key(KEY_END) { n = total - 1; }
                    if ui.take_key(KEY_NEXT) { n = (cur + vis).min(total - 1); }
                    if ui.take_key(KEY_PRIOR) { n = cur.saturating_sub(vis); }
                    if n != cur {
                        *selected = n;
                        changed = true;
                    }
                }
                let max_first = total.saturating_sub(vis);
                *scroll = scroll.clamp(0.0, max_first as f64);
                let mut sb_dragging = false;
                if total > vis {
                    let sb_rect = Rect::new(list_rect.right() - 16.0, list_rect.y, 16.0, list_rect.h);
                    if let Some((px, py)) = ui.st.press {
                        if sb_rect.contains(px, py) {
                            let ratio = ((py - sb_rect.y) / sb_rect.h.max(1.0)).clamp(0.0, 1.0);
                            *scroll = (ratio * total as f64).min(max_first as f64);
                            ui.st.press_claimed = true;
                            ui.st.active = Some("sec_sb".to_string());
                            sb_dragging = true;
                            self.dirty = true;
                        }
                    }
                    if let Some(py) = ui.h_splitter("sec_sb", sb_rect) {
                        sb_dragging = true;
                        let ratio = ((py - sb_rect.y) / sb_rect.h.max(1.0)).clamp(0.0, 1.0);
                        *scroll = (ratio * total as f64).min(max_first as f64);
                        self.dirty = true;
                    }
                }
                let first = *scroll as usize;
                for vi in 0..vis {
                    let i = first + vi;
                    if i >= total {
                        break;
                    }
                    let r = Rect::new(list_rect.x + 2.0, list_rect.y + 2.0 + vi as f64 * row_h, list_rect.w - 4.0, row_h - 2.0);
                    let is_sel = i == *selected;
                    if is_sel {
                        ui.fill_rrect(r, 3.0, ui.st.palette.sel_bg);
                    }
                    let fg = if is_sel { ui.st.palette.on_accent } else { ui.st.palette.text };
                    let reg = &regions[i];
                    let prot = format!(
                        "{}{}",
                        if reg.readable { "R" } else { "-" },
                        if reg.writable { "W" } else { "-" }
                    );
                    let label = format!(
                        "{:012X} - {:012X}  {:>10}  {}",
                        reg.base,
                        reg.end.saturating_sub(1),
                        fmt_size(reg.end - reg.base),
                        prot
                    );
                    ui.text(r.x + 6.0, ui.line_top(r, 13.0), &label, FontKind::Mono, 12.0, fg);
                    if !sb_dragging && ui.clickable(&format!("sec_row_{i}"), r) {
                        *selected = i;
                        changed = true;
                        ui.st.focus = Some("sec_list".to_string());
                        self.dirty = true;
                    }
                }
                if total > vis {
                    let th = (list_rect.h * vis as f64 / total as f64).max(12.0);
                    let ty = list_rect.y + (list_rect.h - th) * (*scroll / max_first.max(1) as f64);
                    ui.fill_rrect(Rect::new(list_rect.right() - 8.0, ty, 5.0, th), 2.0, ui.st.palette.border);
                }
                if changed && total > 0 {
                    let s = *selected;
                    let first = *scroll as usize;
                    if s < first {
                        *scroll = s as f64;
                    } else if s >= first + vis {
                        *scroll = (s + 1 - vis) as f64;
                    }
                    *scroll = scroll.clamp(0.0, max_first as f64);
                    self.dirty = true;
                }
                let by = content.bottom() - 34.0;
                let bx = content.right() - 160.0;
                let mut jump_now = false;
                if ui.button("dlg_ok", Rect::new(bx, by, 70.0, 26.0), "OK", total > 0) {
                    jump_now = true;
                }
                if ui.button("dlg_cancel", Rect::new(bx + 78.0, by, 70.0, 26.0), "Cancel", true) {
                    close = true;
                }
                if total > 0 && ui.take_key(ui::keys::RETURN) {
                    jump_now = true;
                }
                if ui.take_key(ui::keys::ESCAPE) {
                    close = true;
                }
                if jump_now && total > 0 {
                    let base = regions[*selected].base;
                    let ed = &mut self.tabs[self.active];
                    // Center the jump target in the viewport (Go-to behavior).
                    ed.move_to_centered(base);
                    close = true;
                    self.dirty = true;
                }
            }
            Dialog::RamOpen { processes, selected, hide_unreadable, scroll, prefix, filter } => {
                const KEY_DOWN: u32 = 0xff54;
                const KEY_UP: u32 = 0xff52;
                const KEY_HOME: u32 = 0xff50;
                const KEY_END: u32 = 0xff57;
                const KEY_PRIOR: u32 = 0xff55;
                const KEY_NEXT: u32 = 0xff56;
                if ui.st.focus.is_none() {
                    ui.st.focus = Some("ram_filter".to_string());
                }
                let (content, x_clicked) = ui.dialog(win, "Open main memory", 380.0, 340.0);
                close = x_clicked;
                let mut y = content.y;
                ui.text(content.x, y + 3.0, "Filter:", FontKind::Sans, 13.0, ui.st.palette.text);
                let fout = ui.text_field(
                    "ram_filter",
                    Rect::new(content.x + 52.0, y, content.w - 52.0, 24.0),
                    filter,
                    true,
                );
                let filter_submitted = matches!(fout, FieldOutcome::Submitted);
                if matches!(fout, FieldOutcome::Changed) {
                    *selected = 0;
                    *scroll = 0.0;
                    prefix.clear();
                }
                if matches!(fout, FieldOutcome::Cancelled) {
                    close = true;
                }
                y += 32.0;
                ui.text(content.x, y + 3.0, "Process name (Process ID)", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 24.0;
                let filter_lower = filter.to_lowercase();
                let filtered: Vec<usize> = processes
                    .iter()
                    .enumerate()
                    .filter(|(_, (pid, name))| {
                        filter_lower.is_empty()
                            || name.to_lowercase().contains(&filter_lower)
                            || pid.to_string().contains(&filter_lower)
                    })
                    .map(|(i, _)| i)
                    .collect();
                let total = filtered.len();
                let list_rect = Rect::new(content.x, y, content.w, 160.0);
                ui.fill_rrect(list_rect, 4.0, ui.st.palette.surface);
                ui.stroke_rrect(list_rect, 4.0, ui.st.palette.border, 1.0);
                let row_h = 24.0;
                let vis = (list_rect.h / row_h).floor().max(1.0) as usize;
                let mut changed = false;
                if total > 0 {
                    if *selected >= total {
                        *selected = total - 1;
                    }
                    let cur = *selected;
                    let mut n = cur;
                    if ui.take_key(KEY_DOWN) { n = (cur + 1).min(total - 1); }
                    if ui.take_key(KEY_UP) { n = cur.saturating_sub(1); }
                    if ui.take_key(KEY_HOME) { n = 0; }
                    if ui.take_key(KEY_END) { n = total - 1; }
                    if ui.take_key(KEY_NEXT) { n = (cur + vis).min(total - 1); }
                    if ui.take_key(KEY_PRIOR) { n = cur.saturating_sub(vis); }
                    if n != cur {
                        *selected = n;
                        changed = true;
                        prefix.clear();
                    }
                }
                // Type-ahead: printable keys jump to the next
                // process whose name starts with the typed prefix.
                {
                    let mut typed = String::new();
                    let mut i = 0;
                    while i < ui.st.keys.len() {
                        let k = &ui.st.keys[i];
                        if !k.ctrl
                            && !k.utf8.is_empty()
                            && k.utf8.chars().all(|c| !c.is_control())
                        {
                            typed.push_str(&k.utf8);
                            ui.st.keys.remove(i);
                        } else {
                            i += 1;
                        }
                    }
                    if !typed.is_empty() && total > 0 {
                        prefix.push_str(&typed.to_lowercase());
                        let find = |p: &str| -> Option<usize> {
                            (0..total).find_map(|j| {
                                let pos = (*selected + 1 + j) % total;
                                processes[filtered[pos]]
                                    .1
                                    .to_lowercase()
                                    .starts_with(p)
                                    .then_some(pos)
                            })
                        };
                        if let Some(idx) = find(prefix) {
                            *selected = idx;
                            changed = true;
                        } else if prefix.chars().count() > 1 {
                            let last = prefix.chars().last().unwrap().to_string();
                            if let Some(idx) = find(&last) {
                                *selected = idx;
                                changed = true;
                                *prefix = last;
                            }
                        }
                    }
                }
                let max_first = total.saturating_sub(vis);
                *scroll = scroll.clamp(0.0, max_first as f64);
                // Scrollbar track/thumb drag (jump-to-click, like the
                // editor scrollbar). Claimed before the rows below so
                // a drag doesn't also select rows on release.
                let mut sb_dragging = false;
                if total > vis {
                    let sb_rect = Rect::new(list_rect.right() - 16.0, list_rect.y, 16.0, list_rect.h);
                    // Jump on the press itself: with press+release
                    // batched into one frame, h_splitter clears its
                    // active state and returns None without applying.
                    if let Some((px, py)) = ui.st.press {
                        if sb_rect.contains(px, py) {
                            let ratio = ((py - sb_rect.y) / sb_rect.h.max(1.0)).clamp(0.0, 1.0);
                            *scroll = (ratio * total as f64).min(max_first as f64);
                            ui.st.press_claimed = true;
                            ui.st.active = Some("ram_sb".to_string());
                            sb_dragging = true;
                            self.dirty = true;
                        }
                    }
                    if let Some(py) = ui.h_splitter("ram_sb", sb_rect) {
                        sb_dragging = true;
                        let ratio = ((py - sb_rect.y) / sb_rect.h.max(1.0)).clamp(0.0, 1.0);
                        *scroll = (ratio * total as f64).min(max_first as f64);
                        self.dirty = true;
                    }
                }
                let first = *scroll as usize;
                for vi in 0..vis {
                    let i = first + vi;
                    if i >= total {
                        break;
                    }
                    let r = Rect::new(list_rect.x + 2.0, list_rect.y + 2.0 + vi as f64 * row_h, list_rect.w - 4.0, row_h - 2.0);
                    let is_sel = i == *selected;
                    if is_sel {
                        ui.fill_rrect(r, 3.0, ui.st.palette.sel_bg);
                    }
                    let fg = if is_sel { ui.st.palette.on_accent } else { ui.st.palette.text };
                    let (pid, name) = &processes[filtered[i]];
                    ui.text(r.x + 6.0, ui.line_top(r, 13.0), &format!("{name} ({pid})"), FontKind::Sans, 13.0, fg);
                    if !sb_dragging && ui.clickable(&format!("ram_row_{i}"), r) {
                        *selected = i;
                        changed = true;
                        prefix.clear();
                        ui.st.focus = Some("ram_list".to_string());
                        self.dirty = true;
                    }
                }
                if total > vis {
                    let th = (list_rect.h * vis as f64 / total as f64).max(12.0);
                    let ty = list_rect.y + (list_rect.h - th) * (*scroll / max_first.max(1) as f64);
                    ui.fill_rrect(Rect::new(list_rect.right() - 8.0, ty, 5.0, th), 2.0, ui.st.palette.border);
                }
                // Keep a changed selection visible (wheel/drag scroll
                // deliberately does not move the selection).
                if changed && total > 0 {
                    let s = *selected;
                    let first = *scroll as usize;
                    if s < first {
                        *scroll = s as f64;
                    } else if s >= first + vis {
                        *scroll = (s + 1 - vis) as f64;
                    }
                    *scroll = scroll.clamp(0.0, max_first as f64);
                    self.dirty = true;
                }
                let mut y = list_rect.bottom() + 12.0;
                ui.checkbox("ram_hide", Rect::new(content.x, y, 300.0, 22.0), "Hide unreadable memory regions", hide_unreadable);
                y += 30.0;
                let _ = y;
                let by = content.bottom() - 34.0;
                let bx = content.right() - 160.0;
                let mut open_now = filter_submitted;
                if ui.button("dlg_ok", Rect::new(bx, by, 70.0, 26.0), "OK", total > 0) {
                    open_now = true;
                }
                if ui.button("dlg_cancel", Rect::new(bx + 78.0, by, 70.0, 26.0), "Cancel", true) {
                    close = true;
                }
                if total > 0 && ui.take_key(ui::keys::RETURN) {
                    open_now = true;
                }
                if ui.take_key(ui::keys::ESCAPE) {
                    close = true;
                }
                if open_now && total > 0 {
                    let (pid, name) = processes[filtered[*selected]].clone();
                    // Section-selective mapping step.
                    match hhd_core::process::list_ram_sections(pid, &name) {
                        Ok(regions) => {
                            let n = regions.len();
                            self.dialog = Some(Dialog::RamSections {
                                pid,
                                name,
                                regions,
                                checked: vec![true; n],
                                cursor: 0,
                                scroll: 0.0,
                            });
                        }
                        Err(e) => {
                            self.dialog = Some(Dialog::Error {
                                text: format!("Cannot read memory sections:\n{e}"),
                            });
                        }
                    }
                    close = true;
                    self.dirty = true;
                }
            }
            Dialog::RamSections { pid, name, regions, checked, cursor, scroll } => {
                const KEY_DOWN: u32 = 0xff54;
                const KEY_UP: u32 = 0xff52;
                const KEY_HOME: u32 = 0xff50;
                const KEY_END: u32 = 0xff57;
                const KEY_PRIOR: u32 = 0xff55;
                const KEY_NEXT: u32 = 0xff56;
                const KEY_SPACE: u32 = 0x20;
                if ui.st.focus.is_none() {
                    ui.st.focus = Some("secmap_list".to_string());
                }
                let (content, x_clicked) = ui.dialog(win, "Memory sections", 480.0, 420.0);
                close = x_clicked;
                let total = regions.len();
                let fmt_size = |size: u64| -> String {
                    if size < 1024 {
                        format!("{size} B")
                    } else if size < 1024 * 1024 {
                        format!("{} KiB", size / 1024)
                    } else if size < 1024 * 1024 * 1024 {
                        format!("{} MiB", size / (1024 * 1024))
                    } else {
                        format!("{} GiB", size / (1024 * 1024 * 1024))
                    }
                };
                let mut y = content.y;
                ui.text(
                    content.x,
                    y + 3.0,
                    &format!("Sections in {name} ({pid}) to map:"),
                    FontKind::Sans,
                    13.0,
                    ui.st.palette.text,
                );
                y += 24.0;
                let list_rect = Rect::new(content.x, y, content.w, 260.0);
                ui.fill_rrect(list_rect, 4.0, ui.st.palette.surface);
                ui.stroke_rrect(list_rect, 4.0, ui.st.palette.border, 1.0);
                let row_h = 24.0;
                let vis = (list_rect.h / row_h).floor().max(1.0) as usize;
                let mut changed = false;
                if total > 0 {
                    if *cursor >= total {
                        *cursor = total - 1;
                    }
                    let cur = *cursor;
                    let mut n = cur;
                    if ui.take_key(KEY_DOWN) { n = (cur + 1).min(total - 1); }
                    if ui.take_key(KEY_UP) { n = cur.saturating_sub(1); }
                    if ui.take_key(KEY_HOME) { n = 0; }
                    if ui.take_key(KEY_END) { n = total - 1; }
                    if ui.take_key(KEY_NEXT) { n = (cur + vis).min(total - 1); }
                    if ui.take_key(KEY_PRIOR) { n = cur.saturating_sub(vis); }
                    if n != cur {
                        *cursor = n;
                        changed = true;
                    }
                    if ui.take_key(KEY_SPACE) {
                        if let Some(c) = checked.get_mut(*cursor) {
                            *c = !*c;
                        }
                        self.dirty = true;
                    }
                }
                let max_first = total.saturating_sub(vis);
                *scroll = scroll.clamp(0.0, max_first as f64);
                let mut sb_dragging = false;
                if total > vis {
                    let sb_rect = Rect::new(list_rect.right() - 16.0, list_rect.y, 16.0, list_rect.h);
                    if let Some((px, py)) = ui.st.press {
                        if sb_rect.contains(px, py) {
                            let ratio = ((py - sb_rect.y) / sb_rect.h.max(1.0)).clamp(0.0, 1.0);
                            *scroll = (ratio * total as f64).min(max_first as f64);
                            ui.st.press_claimed = true;
                            ui.st.active = Some("secmap_sb".to_string());
                            sb_dragging = true;
                            self.dirty = true;
                        }
                    }
                    if let Some(py) = ui.h_splitter("secmap_sb", sb_rect) {
                        sb_dragging = true;
                        let ratio = ((py - sb_rect.y) / sb_rect.h.max(1.0)).clamp(0.0, 1.0);
                        *scroll = (ratio * total as f64).min(max_first as f64);
                        self.dirty = true;
                    }
                }
                let first = *scroll as usize;
                for vi in 0..vis {
                    let i = first + vi;
                    if i >= total {
                        break;
                    }
                    let r = Rect::new(list_rect.x + 2.0, list_rect.y + 2.0 + vi as f64 * row_h, list_rect.w - 4.0, row_h - 2.0);
                    let is_cursor = i == *cursor;
                    if is_cursor {
                        ui.fill_rrect(r, 3.0, ui.st.palette.sel_bg);
                    }
                    let fg = if is_cursor { ui.st.palette.on_accent } else { ui.st.palette.text };
                    // Checkbox square.
                    let cb = Rect::new(r.x + 6.0, r.y + (row_h - 16.0) / 2.0, 14.0, 14.0);
                    ui.stroke_rrect(cb, 2.0, ui.st.palette.border, 1.0);
                    if checked.get(i).copied().unwrap_or(false) {
                        ui.fill_rrect(
                            Rect::new(cb.x + 3.0, cb.y + 3.0, cb.w - 6.0, cb.h - 6.0),
                            1.0,
                            ui.st.palette.text,
                        );
                    }
                    let reg = &regions[i];
                    let prot = format!(
                        "{}{}",
                        if reg.readable { "R" } else { "-" },
                        if reg.writable { "W" } else { "-" }
                    );
                    let label = format!(
                        "{:012X} - {:012X}  {:>10}  {}",
                        reg.base,
                        reg.end.saturating_sub(1),
                        fmt_size(reg.end - reg.base),
                        prot
                    );
                    ui.text(r.x + 28.0, ui.line_top(r, 13.0), &label, FontKind::Mono, 12.0, fg);
                    if !sb_dragging && ui.clickable(&format!("secmap_row_{i}"), r) {
                        *cursor = i;
                        if let Some(c) = checked.get_mut(i) {
                            *c = !*c;
                        }
                        changed = true;
                        ui.st.focus = Some("secmap_list".to_string());
                        self.dirty = true;
                    }
                }
                if total > vis {
                    let th = (list_rect.h * vis as f64 / total as f64).max(12.0);
                    let ty = list_rect.y + (list_rect.h - th) * (*scroll / max_first.max(1) as f64);
                    ui.fill_rrect(Rect::new(list_rect.right() - 8.0, ty, 5.0, th), 2.0, ui.st.palette.border);
                }
                if changed && total > 0 {
                    let s = *cursor;
                    let first = *scroll as usize;
                    if s < first {
                        *scroll = s as f64;
                    } else if s >= first + vis {
                        *scroll = (s + 1 - vis) as f64;
                    }
                    *scroll = scroll.clamp(0.0, max_first as f64);
                    self.dirty = true;
                }
                let any_checked = checked.iter().any(|c| *c);
                let by = content.bottom() - 34.0;
                let mut open_now = false;
                if ui.button("secmap_all", Rect::new(content.x, by, 90.0, 26.0), "Select all", true) {
                    for c in checked.iter_mut() {
                        *c = true;
                    }
                    self.dirty = true;
                }
                if ui.button("secmap_none", Rect::new(content.x + 98.0, by, 96.0, 26.0), "Select none", true) {
                    for c in checked.iter_mut() {
                        *c = false;
                    }
                    self.dirty = true;
                }
                let bx = content.right() - 160.0;
                if ui.button("dlg_ok", Rect::new(bx, by, 70.0, 26.0), "OK", any_checked) {
                    open_now = true;
                }
                if ui.button("dlg_cancel", Rect::new(bx + 78.0, by, 70.0, 26.0), "Cancel", true) {
                    close = true;
                }
                if any_checked && ui.take_key(ui::keys::RETURN) {
                    open_now = true;
                }
                if ui.take_key(ui::keys::ESCAPE) {
                    close = true;
                }
                if open_now && any_checked {
                    let keep: Vec<u64> = regions
                        .iter()
                        .zip(checked.iter())
                        .filter(|(_, c)| **c)
                        .map(|(r, _)| r.base)
                        .collect();
                    match HexDocument::open_ram_ex(*pid, name.clone(), Some(keep)) {
                        Ok(doc) => {
                            self.tabs.push(Editor::new(doc));
                            self.active = self.tabs.len() - 1;
                            let ed = &mut self.tabs[self.active];
                            if let Some(first) = ed.doc.first_defined_offset() {
                                ed.caret = first;
                                ed.ensure_visible();
                            }
                        }
                        Err(e) => {
                            self.dialog = Some(Dialog::Error {
                                text: format!("Cannot open process memory:\n{e}"),
                            });
                        }
                    }
                    close = true;
                    self.dirty = true;
                }
            }
            Dialog::GenerateChecksums { sel, scroll, scope_selected, compare, compare_text } => {
                // xkb keysyms for list navigation.
                const KEY_DOWN: u32 = 0xff54;
                const KEY_UP: u32 = 0xff52;
                const KEY_HOME: u32 = 0xff50;
                const KEY_END: u32 = 0xff57;
                const KEY_PRIOR: u32 = 0xff55;
                const KEY_NEXT: u32 = 0xff56;
                if ui.st.focus.is_none() {
                    ui.st.focus = Some("gen_list".to_string());
                }
                let (content, x_clicked) = ui.dialog(win, "Generate checksums", 440.0, 470.0);
                close = x_clicked;
                let has_sel = self.editor().selection_bytes().is_some();
                if !has_sel {
                    *scope_selected = false;
                }
                // Save-back helper (form kept alive across opens).
                macro_rules! saveback {
                    () => {{
                        self.generate_state.algo_sel = *sel;
                        self.generate_state.compare_checked = *compare;
                        self.generate_state.compare_text = compare_text.clone();
                    }};
                }
                if x_clicked {
                    saveback!();
                }
                let algos = hhd_core::checksum::ChecksumAlgo::dialog_list(
                    custom_checksum_algo(&self.generate_state.custom_checksum),
                    custom_crc_algo(&self.generate_state.custom_crc),
                );
                let labels: Vec<String> = algos.iter().map(|a| a.label()).collect();
                let total = labels.len();
                let mut y = content.y;
                ui.text(content.x, y + 3.0, "Available algorithms:", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 24.0;
                let list_rect = Rect::new(content.x, y, content.w, 168.0);
                ui.fill_rrect(list_rect, 4.0, ui.st.palette.surface);
                ui.stroke_rrect(list_rect, 4.0, ui.st.palette.border, 1.0);
                let row_h = 24.0;
                let vis = (list_rect.h / row_h).floor().max(1.0) as usize;
                let mut changed = false;
                // Keyboard navigation (queued keys; the compare text
                // field keeps them while it has focus).
                let list_focused = ui.st.focus.as_deref() != Some("gen_compare");
                if list_focused {
                    let cur = sel.unwrap_or(0);
                    let mut n = cur;
                    if ui.take_key(KEY_DOWN) {
                        n = (cur + 1).min(total - 1);
                    }
                    if ui.take_key(KEY_UP) {
                        n = cur.saturating_sub(1);
                    }
                    if ui.take_key(KEY_HOME) {
                        n = 0;
                    }
                    if ui.take_key(KEY_END) {
                        n = total - 1;
                    }
                    if ui.take_key(KEY_NEXT) {
                        n = (cur + vis).min(total - 1);
                    }
                    if ui.take_key(KEY_PRIOR) {
                        n = cur.saturating_sub(vis);
                    }
                    if n != cur || sel.is_none() {
                        *sel = Some(n);
                        changed = true;
                    }
                }
                let max_first = total.saturating_sub(vis);
                if *scroll > max_first as f64 {
                    *scroll = max_first as f64;
                }
                if *scroll < 0.0 {
                    *scroll = 0.0;
                }
                let first = *scroll as usize;
                for vi in 0..vis {
                    let i = first + vi;
                    if i >= total {
                        break;
                    }
                    let r = Rect::new(list_rect.x + 2.0, list_rect.y + 2.0 + vi as f64 * row_h, list_rect.w - 4.0, row_h - 2.0);
                    let selected = *sel == Some(i);
                    if selected {
                        ui.fill_rrect(r, 3.0, ui.st.palette.sel_bg);
                    }
                    let fg = if selected { ui.st.palette.on_accent } else { ui.st.palette.text };
                    ui.text(r.x + 6.0, ui.line_top(r, 13.0), &labels[i], FontKind::Sans, 13.0, fg);
                    if ui.clickable(&format!("gen_algo_{i}"), r) {
                        *sel = Some(i);
                        changed = true;
                        ui.st.focus = Some("gen_list".to_string());
                    }
                }
                // Scrollbar thumb (proportional).
                if total > vis {
                    let th = (list_rect.h * vis as f64 / total as f64).max(12.0);
                    let ty = list_rect.y + (list_rect.h - th) * (*scroll / max_first.max(1) as f64);
                    ui.fill_rrect(Rect::new(list_rect.right() - 8.0, ty, 5.0, th), 2.0, ui.st.palette.border);
                }
                if changed {
                    if let Some(s) = *sel {
                        let mut sc = *scroll;
                        if s < first {
                            sc = s as f64;
                        } else if s >= first + vis {
                            sc = (s + 1 - vis) as f64;
                        }
                        if sc != *scroll {
                            *scroll = sc;
                            // Repaint next frame with the new scroll
                            // (no periodic redraw while dialog open).
                            self.dirty = true;
                        }
                    }
                }
                y = list_rect.bottom() + 12.0;
                // Custom params buttons (left) + Scope box (right).
                if ui.button("gen_custom_sum", Rect::new(content.x, y, 180.0, 26.0), "Custom checksum...", true) {
                    saveback!();
                    let p = self.generate_state.custom_checksum.clone();
                    self.dialog = Some(Dialog::CustomChecksum {
                        result_bits: p.result_bits,
                        addend_bits: p.addend_bits,
                        big_endian: p.big_endian,
                    });
                    close = true;
                }
                if ui.button("gen_custom_crc", Rect::new(content.x, y + 32.0, 180.0, 26.0), "Custom CRC...", true) {
                    saveback!();
                    let p = self.generate_state.custom_crc.clone();
                    self.dialog = Some(Dialog::CustomCrc {
                        width: p.width,
                        poly: format!("{:X}", p.poly),
                        init: format!("{:X}", p.init),
                        xorout: format!("{:X}", p.xorout),
                        refin: p.refin,
                        refout: p.refout,
                    });
                    close = true;
                }
                let scope_box = Rect::new(content.x + 196.0, y - 6.0, content.w - 196.0, 64.0);
                ui.stroke_rrect(scope_box, 6.0, ui.st.palette.border, 1.0);
                ui.text(scope_box.x + 8.0, scope_box.y + 2.0, "Scope", FontKind::Sans, 13.0, ui.st.palette.text);
                if ui.radio("gen_scope_all", Rect::new(scope_box.x + 10.0, scope_box.y + 20.0, 130.0, 22.0), "All", !*scope_selected) && has_sel {
                    *scope_selected = false;
                }
                if ui.radio("gen_scope_sel", Rect::new(scope_box.x + 10.0, scope_box.y + 42.0, 160.0, 22.0), "Selected data", *scope_selected) && has_sel {
                    *scope_selected = true;
                }
                y += 72.0;
                ui.checkbox("gen_compare_cb", Rect::new(content.x, y, 240.0, 22.0), "Compare with checksum:", compare);
                y += 28.0;
                let out = ui.text_field("gen_compare", Rect::new(content.x, y, content.w, 24.0), compare_text, *compare);
                let submitted = matches!(out, FieldOutcome::Submitted);
                if matches!(out, FieldOutcome::Cancelled) {
                    saveback!();
                    close = true;
                }
                y += 38.0;
                let bx = content.right() - 160.0;
                let do_ok = ui.button("dlg_ok", Rect::new(bx, y, 74.0, 26.0), "OK", sel.is_some())
                    || submitted
                    || (list_focused && ui.take_key(ui::keys::RETURN));
                if do_ok {
                    if let Some(s) = *sel {
                        saveback!();
                        let scope = has_sel && *scope_selected;
                        self.generate_ok(s, scope);
                        close = true;
                    }
                }
                if ui.button("dlg_cancel", Rect::new(bx + 80.0, y, 74.0, 26.0), "Cancel", true) || ui.take_key(ui::keys::ESCAPE) {
                    saveback!();
                    close = true;
                }
            }
            Dialog::CustomChecksum { result_bits, addend_bits, big_endian } => {
                let (content, x_clicked) = ui.dialog(win, "Custom checksum", 360.0, 320.0);
                close = x_clicked;
                if x_clicked {
                    self.restore_generate_dialog();
                }
                let mut y = content.y;
                ui.stroke_rrect(Rect::new(content.x, y, content.w, 56.0), 6.0, ui.st.palette.border, 1.0);
                ui.text(content.x + 8.0, y + 2.0, "Result bit width", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 26.0;
                let mut bx = content.x + 12.0;
                for (i, b) in [8u32, 16, 32, 64].iter().enumerate() {
                    if ui.radio(&format!("cs_res_{i}"), Rect::new(bx, y, 64.0, 22.0), &b.to_string(), *result_bits == *b) {
                        *result_bits = *b;
                    }
                    bx += 68.0;
                }
                y += 42.0;
                let gy = y;
                ui.stroke_rrect(Rect::new(content.x, gy, content.w, 150.0), 6.0, ui.st.palette.border, 1.0);
                ui.text(content.x + 8.0, gy + 2.0, "Addends", FontKind::Sans, 13.0, ui.st.palette.text);
                let mut y2 = gy + 26.0;
                ui.stroke_rrect(Rect::new(content.x + 10.0, y2, content.w - 20.0, 52.0), 6.0, ui.st.palette.border, 1.0);
                ui.text(content.x + 18.0, y2 + 2.0, "Bit width", FontKind::Sans, 13.0, ui.st.palette.text);
                y2 += 26.0;
                let mut bx = content.x + 22.0;
                for (i, b) in [8u32, 16, 32, 64].iter().enumerate() {
                    if ui.radio(&format!("cs_add_{i}"), Rect::new(bx, y2, 64.0, 22.0), &b.to_string(), *addend_bits == *b) {
                        *addend_bits = *b;
                    }
                    bx += 68.0;
                }
                y2 += 40.0;
                ui.stroke_rrect(Rect::new(content.x + 10.0, y2, content.w - 20.0, 52.0), 6.0, ui.st.palette.border, 1.0);
                ui.text(content.x + 18.0, y2 + 2.0, "Byte order", FontKind::Sans, 13.0, ui.st.palette.text);
                y2 += 26.0;
                let endian_on = *addend_bits > 8;
                if ui.radio("cs_endian_le", Rect::new(content.x + 22.0, y2, 130.0, 22.0), "Little Endian", !*big_endian) && endian_on {
                    *big_endian = false;
                }
                if ui.radio("cs_endian_be", Rect::new(content.x + 158.0, y2, 130.0, 22.0), "Big Endian", *big_endian) && endian_on {
                    *big_endian = true;
                }
                y = gy + 166.0;
                let bx = content.right() - 160.0;
                if ui.button("dlg_ok", Rect::new(bx, y, 74.0, 26.0), "OK", true) {
                    self.generate_state.custom_checksum = CustomChecksumParams {
                        result_bits: *result_bits,
                        addend_bits: *addend_bits,
                        big_endian: *big_endian,
                    };
                    self.restore_generate_dialog();
                    close = true;
                }
                if ui.button("dlg_cancel", Rect::new(bx + 80.0, y, 74.0, 26.0), "Cancel", true) || ui.take_key(ui::keys::ESCAPE) {
                    self.restore_generate_dialog();
                    close = true;
                }
            }
            Dialog::CustomCrc { width, poly, init, xorout, refin, refout } => {
                let (content, x_clicked) = ui.dialog(win, "Custom CRC", 370.0, 260.0);
                close = x_clicked;
                if x_clicked {
                    self.restore_generate_dialog();
                }
                let mut y = content.y;
                ui.stroke_rrect(Rect::new(content.x, y, content.w, 56.0), 6.0, ui.st.palette.border, 1.0);
                ui.text(content.x + 8.0, y + 2.0, "Bitwidth", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 26.0;
                let mut bx = content.x + 12.0;
                for (i, w) in [8u32, 16, 24, 32].iter().enumerate() {
                    if ui.radio(&format!("cc_w_{i}"), Rect::new(bx, y, 72.0, 22.0), &w.to_string(), *width == *w) {
                        *width = *w;
                        let max = crc_mask(*width);
                        clamp_hex_field(poly, max);
                        clamp_hex_field(init, max);
                        clamp_hex_field(xorout, max);
                    }
                    bx += 76.0;
                }
                y += 42.0;
                ui.text(content.x, y + 3.0, "Polynomial:", FontKind::Sans, 13.0, ui.st.palette.text);
                let o1 = ui.text_field("cc_poly", Rect::new(content.x + 100.0, y, 110.0, 24.0), poly, true);
                y += 32.0;
                ui.text(content.x, y + 3.0, "Initial value:", FontKind::Sans, 13.0, ui.st.palette.text);
                let o2 = ui.text_field("cc_init", Rect::new(content.x + 100.0, y, 110.0, 24.0), init, true);
                y += 32.0;
                ui.text(content.x, y + 3.0, "Output XOR:", FontKind::Sans, 13.0, ui.st.palette.text);
                let o3 = ui.text_field("cc_xor", Rect::new(content.x + 100.0, y, 110.0, 24.0), xorout, true);
                // Reflection box to the right of the value fields.
                let rx = content.x + 228.0;
                let ry = content.y + 74.0;
                ui.stroke_rrect(Rect::new(rx, ry, content.w - 228.0, 100.0), 6.0, ui.st.palette.border, 1.0);
                ui.text(rx + 8.0, ry + 2.0, "Reflection", FontKind::Sans, 13.0, ui.st.palette.text);
                ui.checkbox("cc_refin", Rect::new(rx + 10.0, ry + 26.0, 90.0, 22.0), "Input", refin);
                ui.checkbox("cc_refout", Rect::new(rx + 10.0, ry + 56.0, 90.0, 22.0), "Output", refout);
                y += 42.0;
                let bx = content.right() - 160.0;
                let submitted = matches!(o1, FieldOutcome::Submitted)
                    || matches!(o2, FieldOutcome::Submitted)
                    || matches!(o3, FieldOutcome::Submitted);
                let do_ok = ui.button("dlg_ok", Rect::new(bx, y, 74.0, 26.0), "OK", true) || submitted;
                if do_ok {
                    let max = crc_mask(*width);
                    self.generate_state.custom_crc = CustomCrcParams {
                        width: *width,
                        poly: parse_hex_clamped(poly, max),
                        init: parse_hex_clamped(init, max),
                        refin: *refin,
                        refout: *refout,
                        xorout: parse_hex_clamped(xorout, max),
                    };
                    self.restore_generate_dialog();
                    close = true;
                }
                if ui.button("dlg_cancel", Rect::new(bx + 80.0, y, 74.0, 26.0), "Cancel", true) || ui.take_key(ui::keys::ESCAPE) {
                    self.restore_generate_dialog();
                    close = true;
                }
                if matches!(o1, FieldOutcome::Cancelled) || matches!(o2, FieldOutcome::Cancelled) || matches!(o3, FieldOutcome::Cancelled) {
                    self.restore_generate_dialog();
                    close = true;
                }
            }
            Dialog::ShredderConfirm { files, passes, selected, random, hex, lo, hi } => {
                let (content, x_clicked) = ui.dialog(win, "Delete files (IRREVOCABLY)", 460.0, 170.0);
                close = x_clicked;
                let mut y = content.y;
                ui.text(
                    content.x,
                    y,
                    &format!(
                        "Delete {} file(s) irrevocably, overwriting them with {} pass(es) first?",
                        files.len(),
                        passes.len()
                    ),
                    FontKind::Sans,
                    13.0,
                    ui.st.palette.text,
                );
                y += 40.0;
                if ui.button("dlg_delete", Rect::new(content.x, y, 80.0, 26.0), "Delete", true) {
                    let mut errs = Vec::new();
                    for f in files.iter() {
                        if let Err(e) = hhd_core::filetools::wipe_file(f, passes) {
                            errs.push(format!("{}: {e}", f.display()));
                        }
                    }
                    close = true;
                    if errs.is_empty() {
                        self.status_msg = Some("Files wiped securely".to_string());
                        self.dirty = true;
                    } else {
                        self.dialog = Some(Dialog::Error {
                            text: errs.join("\n"),
                        });
                    }
                }
                if ui.button("dlg_cancel", Rect::new(content.x + 88.0, y, 80.0, 26.0), "Cancel", true) {
                    // Back to the passes configuration (HxD flow).
                    self.dialog = Some(Dialog::Wipe {
                        files: files.clone(),
                        passes: passes.clone(),
                        selected: *selected,
                        random: *random,
                        hex: hex.clone(),
                        lo: lo.clone(),
                        hi: hi.clone(),
                        error: String::new(),
                    });
                    close = true;
                }
                if ui.take_key(ui::keys::ESCAPE) {
                    self.dialog = Some(Dialog::Wipe {
                        files: files.clone(),
                        passes: passes.clone(),
                        selected: *selected,
                        random: *random,
                        hex: hex.clone(),
                        lo: lo.clone(),
                        hi: hi.clone(),
                        error: String::new(),
                    });
                    close = true;
                }
            }
        }
        // A dialog action during draw (find-all, gated confirm,
        // prompt-replace) may have installed a replacement dialog
        // in self.dialog; only restore the taken one if not.
        if self.dialog.is_some() {
            self.dirty = true;
        } else if close {
            self.dialog = None;
            // Not self.ui: during draw_frame our UiState is taken
            // out into the local `ui`, so clearing self.ui (the
            // empty placeholder) would leave a stale dialog focus
            // id that routes all editor keys to a dead text field.
            ui.st.focus = None;
            self.dirty = true;
        } else {
            self.dialog = Some(dialog);
            self.dialog_rect = Some(win);
        }
    }

    fn draw_find_replace(
        &mut self,
        ui: &mut Ui,
        win: Rect,
        state: &mut FindState,
        _unused: Option<()>,
        error: &mut bool,
        status: &mut String,
        is_replace: bool,
    ) -> bool {
        if ui.st.focus.is_none() {
            ui.st.focus = Some(
                match state.tab {
                    FindTab::Text => "find_text",
                    FindTab::Hex => "find_hex",
                    FindTab::Integer => "find_int",
                    FindTab::Float => "find_float",
                }
                .to_string(),
            );
        }
        let title = if is_replace { "Replace" } else { "Find" };
        let (content, x_clicked) = ui.dialog(win, title, 520.0, 430.0);
        let mut close = x_clicked;
        let mut y = content.y;
        // tabs
        let tabs = ["Text", "Hex", "Integer", "Float"];
        let mut tx = content.x;
        for (i, t) in tabs.iter().enumerate() {
            let tw = ui.measure(t, FontKind::Sans, 13.0) + 24.0;
            let r = Rect::new(tx, y, tw, 26.0);
            let active = state.tab as usize == i;
            if active {
                ui.fill_rrect(r, 6.0, ui.st.palette.surface);
                ui.stroke_rrect(r, 6.0, ui.st.palette.border, 1.0);
            } else if ui.hovered(r) {
                ui.fill_rrect(r, 6.0, ui.st.palette.button_hover);
            }
            ui.text(r.x + 12.0, ui.line_top(r, 13.0), t, FontKind::Sans, 13.0, if active || ui.hovered(r) { ui.st.palette.text } else { ui.st.palette.text_dim });
            if ui.pressed(&format!("findtab_{i}"), r) {
                state.tab = match i { 0 => FindTab::Text, 1 => FindTab::Hex, 2 => FindTab::Integer, _ => FindTab::Float };
            }
            tx += tw + 2.0;
        }
        y += 34.0;
        let mut submitted = false;
        match state.tab {
            FindTab::Text => {
                ui.text(content.x, y, "Search text:", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 22.0;
                let out = ui.text_field("find_text", Rect::new(content.x, y, content.w, 24.0), &mut state.text, true);
                submitted |= matches!(out, FieldOutcome::Submitted);
                if matches!(out, FieldOutcome::Cancelled) { close = true; }
                y += 32.0;
                ui.checkbox("find_utf16", Rect::new(content.x, y, 220.0, 22.0), "UTF-16LE encoding", &mut state.utf16le);
                y += 26.0;
            }
            FindTab::Hex => {
                ui.text(content.x, y, "Search bytes (hex):", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 22.0;
                let out = ui.text_field("find_hex", Rect::new(content.x, y, content.w, 24.0), &mut state.hex, true);
                submitted |= matches!(out, FieldOutcome::Submitted);
                if matches!(out, FieldOutcome::Cancelled) { close = true; }
                y += 32.0;
            }
            FindTab::Integer => {
                ui.text(content.x, y, "Integer value:", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 22.0;
                let out = ui.text_field("find_int", Rect::new(content.x, y, 220.0, 24.0), &mut state.int_text, true);
                submitted |= matches!(out, FieldOutcome::Submitted);
                if matches!(out, FieldOutcome::Cancelled) { close = true; }
                y += 32.0;
                ui.text(content.x, y, "Width:", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 22.0;
                let widths = ["Any", "8", "16", "24", "32", "64"];
                let cur = match state.int_bits { None => "Any", Some(8) => "8", Some(16) => "16", Some(24) => "24", Some(32) => "32", _ => "64" };
                ui.combo("find_intbits", Rect::new(content.x, y, 110.0, 24.0), cur, &widths.iter().map(|s| s.to_string()).collect::<Vec<_>>());
                y += 32.0;
            }
            FindTab::Float => {
                ui.text(content.x, y, "Float value:", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 22.0;
                let out = ui.text_field("find_float", Rect::new(content.x, y, 220.0, 24.0), &mut state.float_text, true);
                submitted |= matches!(out, FieldOutcome::Submitted);
                if matches!(out, FieldOutcome::Cancelled) { close = true; }
                y += 32.0;
                ui.text(content.x, y, "Kind:", FontKind::Sans, 13.0, ui.st.palette.text);
                y += 22.0;
                let kinds = ["Single (float32)", "64-bit float", "Real48", "Extended (80-bit)"];
                let allk = [
                    hhd_core::search::FloatKind::F32,
                    hhd_core::search::FloatKind::F64,
                    hhd_core::search::FloatKind::Real48,
                    hhd_core::search::FloatKind::Float80,
                ];
                let cur = kinds[allk.iter().position(|k| *k == state.float_kind).unwrap_or(0)];
                ui.combo("find_floatkind", Rect::new(content.x, y, 190.0, 24.0), cur, &kinds.iter().map(|s| s.to_string()).collect::<Vec<_>>());
                y += 32.0;
            }
        }
        ui.checkbox("find_ci", Rect::new(content.x, y, 230.0, 22.0), "Case insensitive", &mut state.case_insensitive);
        y += 26.0;
        ui.text(content.x, y, "Direction:", FontKind::Sans, 13.0, ui.st.palette.text);
        y += 22.0;
        let dirs = ["Forward", "Backward", "All"];
        let curd = match state.direction { FindDir::Forward => dirs[0], FindDir::Backward => dirs[1], FindDir::All => dirs[2] };
        ui.combo("find_dir", Rect::new(content.x, y, 140.0, 24.0), curd, &dirs.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        // endian for int only (float follows inspector byte order)
        if matches!(state.tab, FindTab::Integer) {
            let ex = content.x + 160.0;
            let ends = ["Little endian", "Big endian"];
            let cure = if state.endian == Endian::Little { ends[0] } else { ends[1] };
            ui.combo("find_endian", Rect::new(ex, y, 150.0, 24.0), cure, &ends.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        }
        y += 34.0;
        if is_replace {
            let (label, field) = match state.tab {
                FindTab::Hex => ("Replace with (hex):", &mut state.replace_hex),
                _ => ("Replace with:", &mut state.replace_text),
            };
            ui.text(content.x, y, label, FontKind::Sans, 13.0, ui.st.palette.text);
            y += 22.0;
            let out = ui.text_field("replace_text", Rect::new(content.x, y, content.w, 24.0), field, true);
            submitted |= matches!(out, FieldOutcome::Submitted);
            if matches!(out, FieldOutcome::Cancelled) { close = true; }
            y += 32.0;
            ui.checkbox("replace_prompt", Rect::new(content.x, y, 220.0, 22.0), "Prompt on replace", &mut state.prompt_on_replace);
            y += 26.0;
        }
        if *error {
            ui.text(content.x, y, "Invalid search pattern", FontKind::Sans, 13.0, (0.8, 0.0, 0.0));
        } else if !status.is_empty() {
            ui.text(content.x, y, status, FontKind::Sans, 13.0, ui.st.palette.text_dim);
        }
        // buttons row at bottom
        let by = content.bottom() - 34.0;
        let mut bx = content.x;
        let btn = |ui: &mut Ui, id: &str, label: &str, enabled: bool, bx: &mut f64| -> bool {
            let tw = ui.measure(label, FontKind::Sans, 13.0) + 24.0;
            let r = Rect::new(*bx, by, tw, 27.0);
            *bx += tw + 8.0;
            ui.button(id, r, label, enabled)
        };
        match state.direction {
            FindDir::All => {
                if btn(ui, "find_all", "Find all", true, &mut bx) {
                    match self.build_find_patterns(state) {
                        Ok(_) => {
                            self.find = state.clone();
                            self.do_find_all();
                            // Search-all opens the results dock; the
                            // Find dialog stays open above it.
                            return false;
                        }
                        Err(_) => *error = true,
                    }
                }
            }
            _ => {
                if btn(ui, "find_next", "Find next", true, &mut bx) || submitted {
                    self.find = state.clone();
                    match self.build_find_patterns(state) {
                        Ok(_) => {
                            *error = false;
                            self.do_find_next(state.direction == FindDir::Forward);
                        }
                        Err(_) => *error = true,
                    }
                }
            }
        }
        if is_replace {
            if btn(ui, "repl_next", "Replace next", true, &mut bx) {
                self.find = state.clone();
                match self.build_replace_bytes(state) {
                    Ok(_) | Err(_) => {
                        *error = false;
                        self.do_replace_next(state.prompt_on_replace);
                        if self.confirm_kind.is_some() {
                            return false; // prompt confirm now showing
                        }
                    }
                }
            }
            if btn(ui, "repl_all", "Replace all", true, &mut bx) {
                self.find = state.clone();
                match self.build_find_patterns(state) {
                    Ok(_) => {
                        *error = false;
                        let before = self.dialog.take();
                        let _ = before;
                        self.do_replace_all();
                        if self.dialog.is_none() {
                            // keep replace dialog open after replace-all
                            return false;
                        }
                        return false;
                    }
                    Err(_) => *error = true,
                }
            }
        }
        if btn(ui, "dlg_cancel", "Close", true, &mut bx) {
            close = true;
        }
        if !close {
            self.find = state.clone();
        }
        let _ = submitted;
        close
    }

    fn do_goto(
        &mut self,
        input: &str,
        base: OffsetBase,
        relative: GotoRel,
    ) -> Result<(), String> {
        let (caret, len) = {
            let ed = self.editor();
            (ed.caret, ed.len())
        };
        let outcome = goto_target(caret, len, base, relative, input)?;
        self.goto_base_mem = Some(base);
        self.goto_rel_mem = relative;
        if let hhd_core::document::GotoOutcome::Target(off) = outcome {
            let ed = &mut self.tabs[self.active];
            ed.move_to_centered(off);
            self.dirty = true;
        }
        Ok(())
    }

    fn do_select_block(
        &mut self,
        start: &str,
        end: &str,
        use_length: bool,
        base: OffsetBase,
    ) -> Result<(), String> {
        use hhd_core::document::{fmt_offset_base, parse_number_hxd};
        let len = self.editor().len();
        let not_contained = |v: u64| format!("The file does not contain the offset {}.", fmt_offset_base(v, base));
        let from = parse_number_hxd(start, base)?;
        if from > len {
            return Err(not_contained(from));
        }
        let end_excl = if use_length {
            let n = parse_number_hxd(end, base)?;
            if n == 0 {
                return Err("The entered number is smaller than the minimum permissible (1).".to_string());
            }
            from.saturating_add(n).min(len)
        } else {
            let to = parse_number_hxd(end, base)?;
            if to > len {
                return Err(not_contained(to));
            }
            if to < from {
                return Err("The specified offsets result in an empty selection.".to_string());
            }
            (to + 1).min(len)
        };
        if end_excl > from {
            self.select_range_caret_first(from, end_excl - from);
        } else {
            // (len, len) marker: caret at EOF, no selection.
            let ed = &mut self.tabs[self.active];
            ed.anchor = None;
            ed.caret = from;
            ed.slot = 0;
            ed.ensure_visible();
            self.dirty = true;
        }
        Ok(())
    }

    /// Apply all Fill passes sequentially over the selection as
    /// one undo group (HxD multi-pass fill).
    fn do_fill_passes(&mut self, passes: &[WipePass]) -> Result<(), String> {
        if passes.is_empty() {
            return Err("No passes configured".to_string());
        }
        let ed = &mut self.tabs[self.active];
        let Some((s, e)) = ed.selection_bytes() else {
            return Err("Select a block first (click-drag or Shift+arrows)".to_string());
        };
        ed.doc.set_edit_hint(s, 0);
        ed.doc.begin_group();
        let mut rng = FillRng::new(s);
        for pass in passes {
            match pass {
                WipePass::Hex(pat) => {
                    let _ = ed.doc.fill(s, e - s, pat);
                }
                WipePass::Random(lo, hi) => {
                    let mut pos = s;
                    let mut remaining = e - s;
                    while remaining > 0 {
                        let want = remaining.min(64 * 1024);
                        let buf: Vec<u8> =
                            (0..want).map(|_| rng.byte(*lo, *hi)).collect();
                        let _ = ed.doc.overwrite(pos, &buf);
                        pos += want;
                        remaining -= want;
                    }
                }
            }
        }
        ed.doc.end_group();
        ed.caret = e.min(ed.len());
        ed.slot = 0;
        ed.anchor = None;
        ed.ensure_visible();
        self.mark_template_stale();
        self.dirty = true;
        Ok(())
    }

    /// Caret blink tick: toggle visibility every 530 ms while the
    /// editor owns the keyboard. Returns true if it toggled.
    fn blink_tick(&mut self) -> bool {
        if self.dialog.is_none()
            && self.ui.focus.is_none()
            && self.blink_last.elapsed() >= Duration::from_millis(530)
        {
            self.blink_visible = !self.blink_visible;
            self.blink_last = Instant::now();
            self.dirty = true;
            true
        } else {
            false
        }
    }

    /// Poll timeout (ms) until the next blink toggle, or -1 to
    /// block indefinitely (caret hidden: dialog or text focus).
    fn blink_timeout_ms(&self) -> i32 {
        if self.dialog.is_some() || self.ui.focus.is_some() {
            return -1;
        }
        let elapsed = self.blink_last.elapsed().as_millis() as i64;
        (530 - elapsed).clamp(0, 530) as i32
    }

    // ---- redraw / pool ----

    /// Returns true if a frame was drawn+presented. False means
    /// both buffers are busy (or setup incomplete): the caller
    /// must dispatch events to receive buffer releases instead
    /// of spinning.
    fn redraw(&mut self, qh: &QueueHandle<Self>) -> bool {
        if !self.configured || self.surface.is_none() || self.shm.is_none() {
            return false;
        }
        let scale = self.scale.max(1) as u32;
        let bw = self.size.0.max(1) * scale;
        let bh = self.size.1.max(1) * scale;
        let need_new = match &self.pool {
            Some(p) if p.w == bw && p.h == bh => false,
            // Resize: recreate the pool immediately even if buffers
            // are busy. Waiting for releases here deadlocks (the
            // compositor holds the old buffers until a new attach).
            _ => true,
        };
        if need_new {
            self.make_pool(qh, bw, bh);
        }
        let idx = {
            let Some(p) = self.pool.as_ref() else { return false };
            if p.w != bw || p.h != bh {
                return false;
            }
            if p.busy[0] && p.busy[1] {
                self.pending_redraw = true;
                return false;
            }
            if !p.busy[0] { 0 } else { 1 }
        };
        let mut img = match cairo::ImageSurface::create(cairo::Format::ARgb32, bw as i32, bh as i32) {
            Ok(s) => s,
            Err(_) => return false,
        };
        {
            let ctx = cairo::Context::new(&img).unwrap();
            ctx.scale(scale as f64, scale as f64);
            // Clear before drawing: actions executed at the end of
            // draw_frame may set dirty again (e.g. opening a dialog).
            self.dirty = false;
            self.draw_frame(&ctx, self.size.0 as f64, self.size.1 as f64);
        }
        let Some(pool) = self.pool.as_mut() else { return false };
        let stride = img.stride() as usize;
        let row_bytes = bw as usize * 4;
        if let Ok(data) = img.data() {
            for yy in 0..bh as usize {
                let off = (idx * bw as usize * bh as usize * 4 + yy * row_bytes) as u64;
                let _ = pool.file.write_all_at(&data[yy * stride..yy * stride + row_bytes], off);
            }
        }
        let buffer = pool.buffers[idx].clone();
        pool.busy[idx] = true;
        let surface = self.surface.as_ref().unwrap().clone();
        if self.applied_scale != self.scale {
            surface.set_buffer_scale(self.scale.max(1));
            self.applied_scale = self.scale;
        }
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, bw as i32, bh as i32);
        surface.commit();
        self.pending_redraw = false;
        // Layout may have changed under a stationary pointer (dialog
        // opened/closed by keyboard): refresh the cursor shape from
        // this frame's rects instead of waiting for motion.
        if self.last_enter_serial != 0 {
            if let (Some(ptr), Some(conn)) =
                (self.pointer_proxy.clone(), self.conn_stored.clone())
            {
                self.update_pointer_cursor(&ptr, &conn, qh, false);
            }
        }
        true
    }

    fn make_pool(&mut self, qh: &QueueHandle<Self>, bw: u32, bh: u32) {
        let Some(shm) = self.shm.as_ref() else { return };
        if let Some(old) = self.pool.take() {
            old.buffers[0].destroy();
            old.buffers[1].destroy();
            old.pool.destroy();
        }
        let path = std::env::temp_dir().join(format!("hhd-{}.img", std::process::id()));
        let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
        else {
            return;
        };
        let _ = std::fs::remove_file(&path);
        let one = (bw * bh * 4) as u64;
        if file.set_len(one * 2).is_err() {
            return;
        }
        let pool = shm.create_pool(file.as_fd(), (one * 2) as i32, qh, ());
        let gen = self.next_pool_gen;
        self.next_pool_gen = (self.next_pool_gen + 1) % 1024;
        let mk = |qh: &QueueHandle<Self>, off: i32, ud: usize| {
            pool.create_buffer(off, bw as i32, bh as i32, (bw * 4) as i32, wl_shm::Format::Argb8888, qh, ud)
        };
        let buffers = [mk(qh, 0, gen * 2), mk(qh, one as i32, gen * 2 + 1)];
        self.pool = Some(PoolData {
            file,
            pool,
            buffers,
            busy: [false, false],
            w: bw,
            h: bh,
            gen,
        });
    }
}

fn utc_stamp_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = hhd_core::inspector::civil_from_days(days);
    let (hh, mm, ss) = ((rem / 3600) as u32, ((rem / 60) % 60) as u32, (rem % 60) as u32);
    hhd_core::copyas::format_stamp(y, m, d, hh, mm, ss)
}

delegate_noop!(App: ignore wl_compositor::WlCompositor);
delegate_noop!(App: ignore wl_surface::WlSurface);
delegate_noop!(App: ignore WpCursorShapeManagerV1);
delegate_noop!(App: ignore WpCursorShapeDeviceV1);
delegate_noop!(App: ignore wl_shm::WlShm);
delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(App: ignore zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
delegate_noop!(App: ignore xdg_session_manager_v1::XdgSessionManagerV1);

impl Dispatch<xdg_session_v1::XdgSessionV1, ()> for App {
    fn event(state: &mut Self, _: &xdg_session_v1::XdgSessionV1, event: xdg_session_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            // New compositor session: persist its id for the next launch
            // (only the flock-owning instance may replace the saved id).
            xdg_session_v1::Event::Created { session_id } => {
                if state.session_adopt {
                    state.settings.session_id = Some(session_id);
                    save_settings(&state.settings);
                }
            }
            xdg_session_v1::Event::Restored => {}
            // Another client took over the session: our handles are inert.
            xdg_session_v1::Event::Replaced => {
                state.session = None;
                state.toplevel_session = None;
                state.session_adopt = false;
            }
        }
    }
}

impl Dispatch<xdg_toplevel_session_v1::XdgToplevelSessionV1, ()> for App {
    fn event(state: &mut Self, _: &xdg_toplevel_session_v1::XdgToplevelSessionV1, event: xdg_toplevel_session_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            // Compositor-restored state (incl. maximized) wins over the
            // settings-based maximize request (emitted before the first
            // configure, so this still suppresses maximize_pending).
            xdg_toplevel_session_v1::Event::Restored => state.maximize_pending = false,
        }
    }
}
delegate_noop!(App: ignore zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1);

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match &interface[..] {
                "wl_compositor" => {
                    let comp = registry.bind::<wl_compositor::WlCompositor, _, _>(name, version.min(5), qh, ());
                    state.surface = Some(comp.create_surface(qh, ()));
                    state.compositor = Some(comp);
                    // init_xdg_surface deferred to the main loop (see
                    // maybe_init_xdg_surface).
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind::<wl_shm::WlShm, _, _>(name, 1, qh, ()));
                }
                "wl_seat" => {
                    state.seat = Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(7), qh, ()));
                    state.ensure_data_device(qh);
                }
                "wl_data_device_manager" => {
                    state.data_manager = Some(registry.bind::<wl_data_device_manager::WlDataDeviceManager, _, _>(name, version.min(3), qh, ()));
                    state.ensure_data_device(qh);
                }
                "wl_output" => {
                    registry.bind::<wl_output::WlOutput, _, _>(name, version.min(2), qh, ());
                }
                "wp_cursor_shape_manager_v1" => {
                    state.cursor_shape_manager =
                        Some(registry.bind::<WpCursorShapeManagerV1, _, _>(name, version.min(2), qh, ()));
                }
                "zxdg_decoration_manager_v1" => {
                    state.decoration_manager = Some(registry.bind::<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, _, _>(name, version.min(1), qh, ()));
                    if let (Some(tl), None) = (state.toplevel.as_ref(), state.toplevel_decoration.as_ref()) {
                        let deco = state.decoration_manager.as_ref().unwrap().get_toplevel_decoration(tl, qh, ());
                        deco.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
                        state.toplevel_decoration = Some(deco);
                    }
                }
                "xdg_wm_base" => {
                    let wm = registry.bind::<xdg_wm_base::XdgWmBase, _, _>(name, version.min(2), qh, ());
                    state.wm_base = Some(wm);
                }
                "xdg_session_manager_v1" => {
                    state.session_manager = Some(registry.bind::<xdg_session_manager_v1::XdgSessionManagerV1, _, _>(name, version.min(1), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(_: &mut Self, wm_base: &xdg_wm_base::XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(state: &mut Self, xs: &xdg_surface::XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = event {
            xs.ack_configure(serial);
            state.configured = true;
            state.dirty = true;
            // Keep the compositor's decoration geometry in sync
            // with the surface size (else SSD titlebars keep the
            // initial width when maximized/resized — KWin quirk).
            xs.set_window_geometry(0, 0, state.size.0 as i32, state.size.1 as i32);
            if state.maximize_pending {
                state.maximize_pending = false;
                if let Some(tl) = state.toplevel.as_ref() {
                    tl.set_maximized();
                }
            }
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(state: &mut Self, _: &xdg_toplevel::XdgToplevel, event: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            // Window close goes through the same modified-document
            // confirmation as Ctrl+Q (ignored while a dialog is up).
            xdg_toplevel::Event::Close => {
                if state.dialog.is_none() {
                    state.request_quit();
                }
            }
            xdg_toplevel::Event::Configure { width, height, states } => {
                // States arrive as raw protocol enum bytes;
                // maximized = 1 (xdg-shell.xml).
                let maximized = states.iter().any(|s| *s == 1);
                if std::env::var_os("HHD_DEBUG_CSD").is_some() {
                    eprintln!("csd: configure maximized={maximized} size={width}x{height}");
                }
                let prev_maximized = state.toplevel_maximized;
                let prev_w = state.size.0;
                if width > 0 && height > 0 {
                    state.size = (width as u32, height as u32);
                    state.dirty = true;
                }
                // Un-maximize transition: Mutter drops the state but
                // may send no smaller size (xdg-shell v1 has no
                // client resize request), leaving the window
                // full-size. Resize ourselves to the saved normal
                // size by shrinking the buffer/geometry.
                if prev_maximized && !maximized && (width == 0 || state.size.0 >= prev_w) {
                    let nw = state.settings.window_w.max(200);
                    let nh = state.settings.window_h.max(200);
                    if (nw, nh) != state.size {
                        state.size = (nw, nh);
                        if let Some(xs) = &state.xdg_surface {
                            xs.set_window_geometry(0, 0, nw as i32, nh as i32);
                        }
                        state.dirty = true;
                    }
                }
                // Persist size + maximized state for restart
                // restore (Wayland has no client-set position).
                // The maximized size is NOT stored as the normal
                // size, mirroring Win32's separate normal rect.
                state.toplevel_maximized = maximized;
                state.settings.window_maximized = maximized;
                if !maximized && width > 0 && height > 0 && (width as u32) == state.size.0 {
                    state.settings.window_w = width as u32;
                    state.settings.window_h = height as u32;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, usize> for App {
    fn event(state: &mut Self, _: &wl_buffer::WlBuffer, event: wl_buffer::Event, idx: &usize, _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_buffer::Event::Release = event {
            if let Some(p) = state.pool.as_mut() {
                // Ignore stale releases from destroyed pools.
                if *idx / 2 == p.gen {
                    p.busy[*idx % 2] = false;
                }
            }
            if state.pending_redraw || state.dirty {
                state.redraw(qh);
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for App {
    fn event(state: &mut Self, _: &wl_output::WlOutput, event: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Scale { factor } = event {
            if factor > 0 && factor != state.scale {
                state.scale = factor;
                state.dirty = true;
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(state: &mut Self, seat: &wl_seat::WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } = event {
            if caps.contains(wl_seat::Capability::Keyboard) {
                if let Some(old) = state.keyboard_proxy.take() {
                    old.release();
                }
                state.keyboard_proxy = Some(seat.get_keyboard(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Pointer) {
                if let Some(old) = state.pointer_proxy.take() {
                    old.release();
                }
                state.pointer_proxy = Some(seat.get_pointer(qh, ()));
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(state: &mut Self, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &(), conn: &Connection, qh: &QueueHandle<Self>) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if let WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) = format {
                    let mut bytes = vec![0u8; size as usize];
                    let mut file = File::from(fd);
                    // The keymap fd's offset is unspecified (and shared
                    // across dup'd keyboard objects): always rewind.
                    let _ = file.seek(std::io::SeekFrom::Start(0));
                    let _ = file.read_exact(&mut bytes);
                    let text = String::from_utf8_lossy(&bytes).trim_end_matches('\0').to_string();
                    let ctx = Context::new(xkb::CONTEXT_NO_FLAGS);
                    if let Some(keymap) = Keymap::new_from_string(&ctx, text, xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS) {
                        let mask = |name: &str| {
                            let i = keymap.mod_get_index(name);
                            if i == xkb::MOD_INVALID { 0 } else { 1u32 << i }
                        };
                        state.keyboard = Some(Kbd {
                            state: State::new(&keymap),
                            ctrl_mask: mask("Control"),
                            shift_mask: mask("Shift"),
                            alt_mask: mask("Mod1"),
                        });
                    }
                }
            }
            wl_keyboard::Event::Enter { serial, .. } => {
                state.serial = serial;
            }
            wl_keyboard::Event::Modifiers { mods_depressed, mods_latched, mods_locked, group, .. } => {
                if let Some(kbd) = state.keyboard.as_mut() {
                    kbd.state.update_mask(mods_depressed, mods_latched, mods_locked, group, group, group);
                    let m = kbd
                        .state
                        .serialize_mods(STATE_MODS_DEPRESSED | STATE_MODS_LATCHED | STATE_MODS_LOCKED);
                    state.shift_down = kbd.shift_mask != 0 && m & kbd.shift_mask != 0;
                }
            }
            wl_keyboard::Event::Key { serial, key, state: key_state, .. } => {
                state.serial = serial;
                if let WEnum::Value(wl_keyboard::KeyState::Pressed) = key_state {
                    let Some(kbd) = state.keyboard.as_mut() else { return };
                    let kc: xkb::Keycode = (key + 8).into();
                    kbd.state.update_key(kc, KeyDirection::Down);
                    let sym = kbd.state.key_get_one_sym(kc);
                    let mods = kbd.state.serialize_mods(STATE_MODS_DEPRESSED | STATE_MODS_LATCHED | STATE_MODS_LOCKED);
                    let ctrl = kbd.ctrl_mask != 0 && mods & kbd.ctrl_mask != 0;
                    let shift = kbd.shift_mask != 0 && mods & kbd.shift_mask != 0;
                    let alt = kbd.alt_mask != 0 && mods & kbd.alt_mask != 0;
                    let utf8 = xkb::keysym_to_utf8(sym);
                    if state.ui.focus.is_some() || state.dialog.is_some() {
                        state.ui.push_key(ui::KeyEv { sym: sym.raw(), ctrl, shift, utf8 });
                    } else {
                        state.on_key(qh, conn, sym.raw(), ctrl, shift, alt, &utf8);
                    }
                    state.dirty = true;
                } else if let Some(kbd) = state.keyboard.as_mut() {
                    kbd.state.update_key((key + 8).into(), KeyDirection::Up);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(state: &mut Self, pointer: &wl_pointer::WlPointer, event: wl_pointer::Event, _: &(), conn: &Connection, qh: &QueueHandle<Self>) {
        match event {
            wl_pointer::Event::Enter { serial, surface_x, surface_y, .. } => {
                state.serial = serial;
                state.last_enter_serial = serial;
                state.ui.on_move(surface_x, surface_y);
                state.note_pointer_enter(pointer, qh, serial);
                state.update_pointer_cursor(pointer, conn, qh, true);
            }
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => {
                state.ui.on_move(surface_x, surface_y);
                state.update_pointer_cursor(pointer, conn, qh, false);
            }
            wl_pointer::Event::Button { serial, button, state: btn_state, .. } => {
                state.serial = serial;
                let (x, y) = state.ui.pointer;
                match btn_state {
                    WEnum::Value(wl_pointer::ButtonState::Pressed) => {
                        if button == 0x110 {
                            state.ui.on_press(x, y);
                            state.left_down = true;
                            if state.dialog.is_none() {
                                state.apply_press_focus(x, y);
                            }
                        } else if button == 0x111 {
                            state.ui.on_right_press(x, y);
                        } else if button == 0x112 {
                            state.ui.on_middle_press(x, y);
                        }
                        state.update_pointer_cursor(pointer, conn, qh, true);
                    }
                    WEnum::Value(wl_pointer::ButtonState::Released) => {
                        if button == 0x110 {
                            state.ui.on_release(x, y);
                            state.left_down = false;
                            state.dragging = false;
                            state.sb_dragging = false;
                        }
                    }
                    _ => {}
                }
            }
            wl_pointer::Event::AxisDiscrete { axis, discrete } => {
                if axis == WEnum::Value(wl_pointer::Axis::VerticalScroll) {
                    state.ui.on_wheel(discrete as i64);
                } else if axis == WEnum::Value(wl_pointer::Axis::HorizontalScroll) {
                    state.ui.on_wheel_x(discrete as i64);
                }
            }
            wl_pointer::Event::Axis { axis, value, .. } => {
                if axis == WEnum::Value(wl_pointer::Axis::VerticalScroll) && value.abs() >= 10.0 {
                    state.ui.on_wheel(if value > 0.0 { 1 } else { -1 });
                } else if axis == WEnum::Value(wl_pointer::Axis::HorizontalScroll) {
                    // Accumulate smooth trackpad values into steps.
                    state.ui.wheel_x_acc += value / 10.0;
                    let steps = state.ui.wheel_x_acc.trunc() as i64;
                    if steps != 0 {
                        state.ui.wheel_x_acc -= steps as f64;
                        state.ui.on_wheel_x(steps);
                    }
                }
            }
            _ => {}
        }
        // Pointer activity must repaint (hover, menus, pressed
        // states) even when no edit happened.
        state.dirty = true;
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for App {
    wayland_client::event_created_child!(App, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ())
    ]);

    fn event(state: &mut Self, _: &wl_data_device::WlDataDevice, event: wl_data_device::Event, _: &(), conn: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_device::Event::Enter { serial, surface, id, .. } => {
                // Drag-and-drop: accept text/uri-list over our surface.
                if let Some(id) = id {
                    let ours = state.surface.as_ref() == Some(&surface);
                    let mimes = match state.pending_offer.take() {
                        Some((pending, mimes)) if pending == id => mimes,
                        Some((stale, _)) => {
                            stale.destroy();
                            Vec::new()
                        }
                        None => Vec::new(),
                    };
                    if ours && mimes.iter().any(|m| m == "text/uri-list") {
                        use wayland_client::protocol::wl_data_device_manager::DndAction;
                        id.set_actions(
                            DndAction::Copy | DndAction::Move,
                            DndAction::Copy,
                        );
                        id.accept(serial, Some("text/uri-list".to_string()));
                        state.drop_offer = Some(id);
                        state.drop_mimes = mimes;
                    } else {
                        state.drop_offer = None;
                        state.drop_mimes = Vec::new();
                    }
                }
            }
            wl_data_device::Event::Motion { .. } => {}
            wl_data_device::Event::Leave => {
                state.drop_offer = None;
                state.drop_mimes = Vec::new();
            }
            wl_data_device::Event::Drop => {
                if let Some(offer) = state.drop_offer.take() {
                    let has_uri = state.drop_mimes.iter().any(|m| m == "text/uri-list");
                    state.drop_mimes = Vec::new();
                    if has_uri {
                        if let Some(text) = state.receive_offer_text(conn, &offer, "text/uri-list") {
                            for path in parse_uri_list(&text) {
                                state.open_path_tab(&path);
                            }
                        }
                    }
                    offer.destroy();
                }
            }
            wl_data_device::Event::DataOffer { id } => {
                if let Some((old, _)) = state.pending_offer.take() {
                    old.destroy();
                }
                state.pending_offer = Some((id, Vec::new()));
            }
            wl_data_device::Event::Selection { id } => {
                if let Some((old, _, _)) = state.data_offer.take() {
                    old.destroy();
                }
                let own = id.is_some() && state.expect_own_offer;
                state.expect_own_offer = false;
                if !own {
                    state.own_clipboard = false;
                }
                state.data_offer = id.map(|offer| {
                    let mimes = match state.pending_offer.take() {
                        Some((pending, mimes)) if pending == offer => mimes,
                        Some((stale, _)) => {
                            stale.destroy();
                            Vec::new()
                        }
                        None => Vec::new(),
                    };
                    (offer, mimes, own)
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for App {
    fn event(state: &mut Self, offer: &wl_data_offer::WlDataOffer, event: wl_data_offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            if let Some((pending, mimes)) = state.pending_offer.as_mut() {
                if pending == offer {
                    mimes.push(mime_type);
                    return;
                }
            }
            if let Some((stored, mimes, _)) = state.data_offer.as_mut() {
                if stored == offer {
                    mimes.push(mime_type);
                }
            }
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for App {
    fn event(state: &mut Self, _: &wl_data_source::WlDataSource, event: wl_data_source::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_source::Event::Send { fd, .. } => {
                use std::io::Write as _;
                let mut file = File::from(fd);
                let _ = file.write_all(state.clipboard_text.as_bytes());
                let _ = file.flush();
            }
            wl_data_source::Event::Cancelled => {
                state.data_source = None;
                state.own_clipboard = false;
            }
            _ => {}
        }
    }
}

/// Dispatch pending Wayland events, waiting at most `timeout_ms`
/// (-1 = forever) for new ones. Gives the caret blink a periodic
/// wakeup even when the compositor sends nothing.
fn dispatch_timed(
    queue: &mut wayland_client::EventQueue<App>,
    state: &mut App,
    timeout_ms: i32,
) -> Result<usize, String> {
    let n = queue.dispatch_pending(state).map_err(|e| e.to_string())?;
    if n > 0 {
        return Ok(n);
    }
    queue.flush().map_err(|e| e.to_string())?;
    if let Some(guard) = queue.prepare_read() {
        let fd = guard.connection_fd();
        let mut pfd = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let r = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if r > 0 && (pfd.revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP)) != 0 {
            match guard.read() {
                Ok(_) => {}
                Err(e) => {
                    // WaylandError is not nameable here; a WouldBlock
                    // io error just means "no events yet" (same
                    // tolerance as wayland-client's blocking_read).
                    let s = format!("{e:?}");
                    if !s.contains("WouldBlock") {
                        return Err(s);
                    }
                }
            }
        }
        // Timeout/EINTR: dropping the guard cancels the read.
    }
    queue.dispatch_pending(state).map_err(|e| e.to_string())
}

fn main() {
    // CLI: [--readonly] [--template <file>] [files...]
    let mut files: Vec<PathBuf> = Vec::new();
    let mut readonly = false;
    let mut template_path: Option<PathBuf> = None;
    {
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--readonly" => readonly = true,
                "--template" => template_path = args.next().map(PathBuf::from),
                _ if arg.starts_with("--template=") => {
                    template_path = Some(PathBuf::from(&arg["--template=".len()..]));
                }
                _ => {
                    let p = PathBuf::from(arg);
                    if p.is_file() {
                        files.push(p);
                    }
                }
            }
        }
    }
    let mut settings = load_settings();
    let mut tabs: Vec<Editor> = Vec::new();
    for p in files.iter() {
        match HexDocument::open_path(p) {
            Ok(doc) => tabs.push(Editor::new(doc)),
            Err(e) => eprintln!("hhd: cannot open {}: {e}", p.display()),
        }
    }
    if readonly {
        for t in &mut tabs {
            t.readonly = true;
        }
    }
    if tabs.is_empty() {
        tabs.push(Editor::new(HexDocument::new_empty()));
    }
    let active = tabs.len() - 1;
    // --template wins; otherwise restore the last applied template
    // silently (stderr/status only, no dialog) into the active tab.
    let cli_template_given = template_path.is_some();
    let restored_template = if cli_template_given {
        None
    } else {
        let p = PathBuf::from(&settings.last_template);
        (!settings.last_template.is_empty() && p.is_file()).then_some(p)
    };
    let is_restored = !cli_template_given && restored_template.is_some();
    let missing_last_template = !cli_template_given
        && !settings.last_template.is_empty()
        && !PathBuf::from(&settings.last_template).is_file();
    let startup_tpl = template_path.or(restored_template);
    // Decode the startup template into the active tab up front so
    // the GUI starts with the Template pane populated.
    let mut startup_template = false;
    let mut startup_status_msg: Option<String> = missing_last_template
        .then(|| format!("Last template not found: {}", settings.last_template));
    if let Some(tpl) = startup_tpl {
        if let Some(tab) = tabs.last_mut() {
            let len = tab.doc.len();
            if is_restored && template_pane::needs_large_read_confirm(len) {
                // Never materialise a large document for a silent
                // restore; keep last_template for smaller documents.
                let msg = format!(
                    "Last template not auto-restored: document is {len} bytes (over 256 MiB)"
                );
                eprintln!("hhd: {msg}");
                startup_status_msg = Some(msg);
            } else {
                match tab.doc.read_range(0, len) {
                    Ok(data) => match template_pane::load_template_file(&tpl, &data) {
                        Ok(state) => {
                            tab.template = Some(state);
                            startup_template = true;
                            settings.last_template = tpl.to_string_lossy().into_owned();
                        }
                        Err(e) => {
                            eprintln!("hhd: {e}");
                            startup_status_msg = Some(if is_restored {
                                format!("Last template not restored: {}", e.replace('\n', " "))
                            } else {
                                e
                            });
                        }
                    },
                    Err(e) => {
                        let msg = format!("hhd: cannot read document for template: {e}");
                        eprintln!("{msg}");
                        startup_status_msg = Some(if is_restored {
                            format!("Last template not restored: cannot read the document: {e}")
                        } else {
                            msg
                        });
                    }
                }
            }
        }
    }

    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("hhd: no Wayland display ({e}); hhd-wayland requires a Wayland compositor (WAYLAND_DISPLAY)");
            std::process::exit(1);
        }
    };
    let mut queue = conn.new_event_queue::<App>();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());

    let init_size = ((if settings.window_w >= 200 { settings.window_w } else { 1100 }).max(200), (if settings.window_h >= 200 { settings.window_h } else { 650 }).max(200));
    // Canon: find-dialog state, inspector prefs and Results-pane
    // visibility/size persist across restarts (hhd-win32 settings).
    let init_find = FindState {
        tab: match settings.find_tab {
            1 => FindTab::Hex,
            2 => FindTab::Integer,
            3 => FindTab::Float,
            _ => FindTab::Text,
        },
        text: settings.find_text.clone(),
        hex: settings.find_text.clone(),
        int_text: settings.find_int_text.clone(),
        float_text: settings.find_float_text.clone(),
        float_kind: settings.find_float_kind,
        int_bits: if settings.find_int_bits == 0 {
            None
        } else {
            Some(settings.find_int_bits)
        },
        endian: settings.find_endian,
        case_insensitive: settings.find_case_insensitive,
        utf16le: settings.find_utf16,
        direction: match settings.find_direction {
            0 => FindDir::All,
            2 => FindDir::Backward,
            _ => FindDir::Forward,
        },
        replace_text: settings.replace_text.clone(),
        replace_hex: String::new(),
        prompt_on_replace: settings.replace_prompt,
    };
    let init_insp_endian = settings.endian;
    let init_hex_basis = settings.hex_basis;
    let init_insp_w = settings.inspector_w as f64;
    let init_show_results = settings.show_results;
    let init_results_h = settings.results_h as f64;
    let init_maximized = settings.window_maximized;
    let init_generate = GenerateState {
        algo_sel: if settings.checksum_algo >= 0 {
            Some(settings.checksum_algo as usize)
        } else {
            None
        },
        compare_checked: false,
        compare_text: String::new(),
        custom_checksum: CustomChecksumParams {
            result_bits: settings.checksum_result_bits,
            addend_bits: settings.checksum_addend_bits,
            big_endian: settings.checksum_big_endian,
        },
        custom_crc: CustomCrcParams {
            width: settings.checksum_crc_width,
            poly: settings.checksum_crc_poly,
            init: settings.checksum_crc_init,
            refin: settings.checksum_crc_refin,
            refout: settings.checksum_crc_refout,
            xorout: settings.checksum_crc_xorout,
        },
    };
    let bpr_edit_text = settings.bytes_per_row.to_string();
    let mut state = App {
        running: true,
        tabs,
        active,
        settings,
        bpr_edit_text,
        ui: UiState::new(),
        compositor: None,
        shm: None,
        wm_base: None,
        surface: None,
        xdg_surface: None,
        toplevel: None,
        decoration_manager: None,
        toplevel_decoration: None,
        session_manager: None,
        session: None,
        toplevel_session: None,
        session_adopt: false,
        session_lock: None,
        scale: 1,
        applied_scale: 0,
        size: init_size,
        configured: false,
        maximize_pending: false,
        pool: None,
        next_pool_gen: 0,
        pending_redraw: false,
        dirty: true,
        last_title: String::new(),
        keyboard: None,
        keyboard_proxy: None,
        pointer_proxy: None,
        serial: 0,
        seat: None,
        data_manager: None,
        data_device: None,
        data_source: None,
        clipboard_text: String::new(),
        own_clipboard: false,
        data_offer: None,
        pending_offer: None,
        drop_offer: None,
        drop_mimes: Vec::new(),
        expect_own_offer: false,
        actions: Vec::new(),
        menu_hits: Vec::new(),
        dialog: None,
        confirm_kind: None,
        inspector: InspectorState {
            width: init_insp_w,
            selected: None,
            endian: init_insp_endian,
            hex_basis: init_hex_basis,
            scroll: 0.0,
        },
        find: init_find,
        search_results: Vec::new(),
        goto_base_mem: None,
        goto_rel_mem: GotoRel::Begin,
        search_dock_open: init_show_results || startup_template,
        search_dock_tab: if startup_template { 3 } else { 1 },
        search_dock_h: init_results_h.clamp(90.0, 1200.0),
        search_selected_row: None,
        search_scroll: 0.0,
        template_selected_row: None,
        template_scroll: 0.0,
        last_row_click: None,
        last_mode_click: None,
        checksum_docs: Vec::new(),
        checksum_doc_sel: 0,
        checksum_algo: None,
        checksum_scope_selected: false,
        checksum_compare: None,
        checksum_row: None,
        checksum_row_selected: false,
        checksum_row_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
        checksum_expected_visible: true,
        checksum_rx: None,
        generate_state: init_generate,
        stats_freq: None,
        stats_hover: None,
        stats_scope: String::new(),
        stats_rx: None,
        compare: None,
        compare_panes: None,
        status_msg: startup_status_msg,
        editor_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
        tab_rects: Vec::new(),
        inspector_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
        results_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
        tool_focus: ToolFocus::Editor,
        cursor_theme: None,
        cursor_surface: None,
        cursor_shape: None,
        last_enter_serial: 0,
        cursor_shape_manager: None,
        cursor_devices: Vec::new(),
        dialog_rect: None,
        titlebar_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
        toplevel_maximized: init_maximized,
        pending_clipboard: None,
        qh_stored: None,
        conn_stored: None,
        shift_down: false,
        blink_visible: true,
        blink_last: Instant::now(),
        blink_sig: (usize::MAX, 0, false, None),
        left_down: false,
        dragging: false,
        sb_dragging: false,
        drag_anchor_g: 0,
        last_click: None,
        ctx_menu: None,
        inspector_texts: HashMap::new(),
        inspector_last_caret: u64::MAX,
        inspector_last_tab: 0,
        inspector_focus_id: None,
    };
    state.qh_stored = Some(qh.clone());
    state.conn_stored = Some(conn.clone());

    while state.running {
        state.maybe_init_xdg_surface(&qh);
        // clipboard actions deferred from draw-time buttons
        if let Some(a) = state.pending_clipboard.take() {
            state.apply_action(a, &qh, &conn);
        }
        // background checksum/statistics results
        state.poll_background();
        // Text-field Ctrl+V: fetch clipboard text for the field.
        if let Some(fid) = state.ui.paste_request.take() {
            if let Some(text) = state.receive_clipboard_text(&conn) {
                if !text.is_empty() {
                    // Single-line fields: strip newlines.
                    let text: String = text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
                    state.ui.pending_paste = Some((fid, text));
                    state.dirty = true;
                }
            }
        }
        // Redraw before blocking: actions executed during the last
        // draw (e.g. opening a dialog) set dirty again. If both
        // buffers are busy, redraw returns false and we dispatch
        // below to receive the wl_buffer.release events.
        if state.dirty && state.configured && state.redraw(&qh) {
            continue;
        }
        // Caret blink: fire a timed tick, then wait at most until
        // the next toggle (or forever while a dialog owns focus).
        state.blink_tick();
        if state.dirty && state.configured && state.redraw(&qh) {
            continue;
        }
        let timeout = state.blink_timeout_ms();
        match dispatch_timed(&mut queue, &mut state, timeout) {
            Ok(_) => {}
            Err(e) => {
                eprintln!("hhd: connection error: {e}");
                break;
            }
        }
        state.blink_tick();
        // Window title follows the active tab (name + modified
        // marker); refresh whenever the composed string changes
        // (tab switches between equally-modified docs included).
        let title_now = format!("{} — HHD Hex Editor", state.editor().title());
        if title_now != state.last_title {
            if let Some(tl) = state.toplevel.as_ref() {
                tl.set_title(title_now.clone());
            }
            state.last_title = title_now;
        }
    }
    // Ephemeral session (second concurrent instance): delete its
    // compositor-side state instead of orphaning it. An adopted
    // session persists by design (disconnect alone preserves it).
    if !state.session_adopt {
        if let Some(s) = state.session.take() {
            s.remove();
        }
    }
    let _ = queue.flush();
    // Config mode "reset" (Windows build): on exit, save defaults
    // plus the current recent-files list.
    if state.settings.config_mode == "reset" {
        let mut d = WSettings::default();
        d.recent_files = state.settings.recent_files.clone();
        save_settings(&d);
    } else {
        save_settings(&state.settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonc_comments_and_trailing_commas() {
        let good = strip_jsonc("// hi\n{\"a\": 1, /* x */ \"b\": \"//not a comment\",}\n");
        let v: serde_json::Value = serde_json::from_str(&good).unwrap();
        assert_eq!(v["b"], "//not a comment");
        assert_eq!(v["a"], 1);
    }

    #[test]
    fn goto_begin_absolute() {
        use hhd_core::document::GotoOutcome::*;
        assert_eq!(
            goto_target(0x50, 0x100, OffsetBase::Hex, GotoRel::Begin, "20"),
            Ok(Target(0x20))
        );
        assert_eq!(
            goto_target(0x50, 0x100, OffsetBase::Hex, GotoRel::Begin, "0x2A"),
            Ok(Target(0x2A))
        );
        // HxD (probed live): signs are ignored in Begin mode; the
        // magnitude is the absolute offset.
        assert_eq!(
            goto_target(0x50, 0x100, OffsetBase::Hex, GotoRel::Begin, "-5"),
            Ok(Target(5))
        );
        assert!(goto_target(0x50, 0x100, OffsetBase::Hex, GotoRel::Begin, "200").is_err());
    }

    #[test]
    fn goto_current_relative() {
        use hhd_core::document::GotoOutcome::*;
        assert_eq!(
            goto_target(0x50, 0x100, OffsetBase::Hex, GotoRel::Current, "+10"),
            Ok(Target(0x60))
        );
        // HxD ignores the sign here too: caret + magnitude.
        assert_eq!(
            goto_target(0x50, 0x100, OffsetBase::Hex, GotoRel::Current, "-10"),
            Ok(Target(0x60))
        );
        assert_eq!(
            goto_target(0x50, 0x100, OffsetBase::Hex, GotoRel::Current, "10"),
            Ok(Target(0x60))
        );
        assert!(goto_target(0x50, 0x100, OffsetBase::Hex, GotoRel::Current, "60").is_ok());
    }

    #[test]
    fn goto_end_backwards_from_eof() {
        use hhd_core::document::GotoOutcome::*;
        // HxD (probed live): End counts back from the last byte:
        // End+0 -> len-1, End+0x10 -> len-1-0x10.
        assert_eq!(
            goto_target(0, 0x100, OffsetBase::Hex, GotoRel::End, "0"),
            Ok(Target(0xFF))
        );
        assert_eq!(
            goto_target(0, 0x100, OffsetBase::Hex, GotoRel::End, "10"),
            Ok(Target(0xEF))
        );
        // Distance past the start silently cancels (no move, no error).
        assert_eq!(
            goto_target(0, 0x100, OffsetBase::Hex, GotoRel::End, "999"),
            Ok(SilentCancel)
        );
    }

    #[test]
    fn uri_list_parsing() {
        let got = parse_uri_list(
            "file:///tmp/opencode/big.bin\r\n# comment\r\nfile:///tmp/nope/missing.bin\nfile:///tmp/with%20space.bin\n",
        );
        // Only existing files are kept (big.bin created by tests? use /etc/hosts as stable existing file instead)
        let got2 = parse_uri_list("file:///etc/hosts\r\nfile:///nonexistent/x.bin\n");
        assert_eq!(got2, vec![PathBuf::from("/etc/hosts")]);
        let _ = got;
    }

    #[test]
    fn session_id_setting_parsing() {
        assert_eq!(session_id_of(&serde_json::json!({})), None);
        assert_eq!(
            session_id_of(&serde_json::json!({"session_id": "abc-1"})),
            Some("abc-1".to_string())
        );
        assert_eq!(session_id_of(&serde_json::json!({"session_id": ""})), None);
        assert_eq!(session_id_of(&serde_json::json!({"session_id": 42})), None);
        assert_eq!(session_id_of(&serde_json::json!({"session_id": null})), None);
    }

    #[test]
    fn goto_decimal_base() {
        assert_eq!(
            goto_target(0, 1000, OffsetBase::Decimal, GotoRel::Begin, "255"),
            Ok(hhd_core::document::GotoOutcome::Target(255))
        );
        assert!(goto_target(0, 1000, OffsetBase::Decimal, GotoRel::Begin, "FF").is_err());
    }

    // ---- pointer press -> tool focus ------------------------------
    //
    // Layout mirror used by the focus tests: editor left, inspector
    // right, Results dock across the bottom.
    fn panes() -> (Rect, Option<Rect>, Option<Rect>) {
        (
            Rect::new(0.0, 140.0, 900.0, 594.0),
            Some(Rect::new(903.0, 140.0, 297.0, 594.0)),
            Some(Rect::new(0.0, 734.0, 1200.0, 66.0)),
        )
    }

    #[test]
    fn hex_press_takes_focus_back_from_results() {
        let (ed, insp, res) = panes();
        // Regression: a template-row click leaves focus on Results;
        // the next hex-view press must own the keyboard again even
        // when the row's release is processed after that press.
        assert_eq!(
            focus_after_press(ToolFocus::Results, 100.0, 200.0, ed, insp, res),
            ToolFocus::Editor
        );
        assert_eq!(focus_for_press(100.0, 200.0, ed, insp, res), Some(ToolFocus::Editor));
    }

    #[test]
    fn template_row_press_keeps_results_focus() {
        let (ed, insp, res) = panes();
        // Row clicks focus the dock (arrow-key navigation follows).
        assert_eq!(
            focus_after_press(ToolFocus::Editor, 120.0, 760.0, ed, insp, res),
            ToolFocus::Results
        );
        assert_eq!(
            focus_after_press(ToolFocus::Results, 400.0, 750.0, ed, insp, res),
            ToolFocus::Results
        );
    }

    #[test]
    fn inspector_press_focuses_inspector() {
        let (ed, insp, res) = panes();
        assert_eq!(
            focus_after_press(ToolFocus::Editor, 950.0, 300.0, ed, insp, res),
            ToolFocus::Inspector
        );
    }

    #[test]
    fn hidden_panes_do_not_take_focus() {
        // With the inspector hidden the editor spans the full width
        // and the dock rect is stale; neither may claim the press.
        let ed = Rect::new(0.0, 140.0, 1200.0, 594.0);
        assert_eq!(
            focus_after_press(ToolFocus::Editor, 950.0, 300.0, ed, None, None),
            ToolFocus::Editor
        );
        assert_eq!(focus_for_press(950.0, 300.0, ed, None, None), Some(ToolFocus::Editor));
    }

    #[test]
    fn press_outside_panes_keeps_focus() {
        let (ed, insp, res) = panes();
        // Menu bar / toolbar / title bar presses never move focus.
        for current in [ToolFocus::Editor, ToolFocus::Inspector, ToolFocus::Results] {
            assert_eq!(focus_for_press(10.0, 20.0, ed, insp, res), None);
            assert_eq!(focus_after_press(current, 10.0, 20.0, ed, insp, res), current);
        }
        // The editor/dock boundary belongs to the dock (its rect
        // starts there); the byte row above it stays the editor's.
        assert_eq!(focus_for_press(100.0, 733.0, ed, insp, res), Some(ToolFocus::Editor));
        assert_eq!(focus_for_press(100.0, 734.0, ed, insp, res), Some(ToolFocus::Results));
    }
}
