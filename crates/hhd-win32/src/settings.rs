//! Settings for the Win32 frontend, persisted as JSON in
//! `hhd.jsonc` (the shared config name for both frontends):
//! portable mode beside the exe when `hhd.jsonc` (or the legacy
//! `hhd-win32.json`) exists there or `HHD_PORTABLE` is set, else
//! `%APPDATA%\HHD\hhd.jsonc`. On load, when both `hhd.jsonc`
//! and the legacy per-frontend file exist, the newer one wins
//! (a stale `hhd.jsonc` must not shadow current
//! settings); saves always go to `hhd.jsonc`. Keys mirror the
//! shared config keys where
//! they exist (fmt_*, inspector_*, export_*, font_*, theme,
//! config_mode) so portable configs stay usable across builds.

use hhd_core::document::OffsetBase;
use hhd_core::encoding::TextCharset;
use hhd_core::inspector::Endian;
use hhd_core::search::FloatKind;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisibleColumns {
    Both,
    TextOnly,
    HexOnly,
}

pub type Rgba = [u8; 4];

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub ask_on_size_change: bool,
    pub offset_base: OffsetBase,
    pub bytes_per_row: usize,
    pub charset: TextCharset,
    pub show_inspector: bool,
    pub show_results: bool,
    pub adapt_width: bool,
    pub visible_columns: VisibleColumns,
    pub byte_group: usize,
    pub recent_files: Vec<PathBuf>,
    pub hex_upper: bool,
    pub create_backup: bool,
    pub endian: Endian,
    pub hex_basis: bool,
    pub inspector_w: i32,
    pub results_h: i32,
    // main window placement, physical px (w/h 0 = not set yet)
    pub window_x: i32,
    pub window_y: i32,
    pub window_w: i32,
    pub window_h: i32,
    pub window_maximized: bool,
    // last find/replace dialog state (HxD keeps these)
    pub find_text: String,
    pub replace_text: String,
    pub find_tab: usize, // 0 text, 1 hex, 2 integer, 3 float
    pub find_case_insensitive: bool,
    pub find_direction: usize, // 0 all, 1 forward, 2 backward
    pub find_utf16: bool,
    pub find_int_text: String,
    pub find_int_bits: u32,
    pub find_endian: Endian,
    pub find_float_text: String,
    pub find_float_kind: FloatKind,
    pub replace_prompt: bool,
    // Options dialog (HxD tabs; keys mirror the shared config keys where they exist)
    pub open_maximized: bool,
    pub parallel_instances: bool,
    pub config_mode: String, // "preserve" | "preserve_readonly" | "reset"
    pub theme: String,       // "default" | "light" | "dark" (stored; win32 applies light default)
    pub warn_disk_write: bool,
    pub open_disks_readonly: bool,
    pub notify_clipboard_filtered: bool,
    pub notify_text_filtered: bool,
    pub explorer_open: bool,
    pub explorer_readonly: bool,
    pub font_family: String,
    pub font_size: f32, // points; 0 = automatic (9pt)
    pub font_path: String,
    pub last_template: String, // last loaded template path (shared key with hhd-wayland)
    pub fmt_offset_fg: Rgba,
    pub fmt_data_fg: Rgba,
    pub fmt_data_odd_fg: Rgba,
    pub fmt_modified_fg: Rgba,
    pub fmt_sel_bg: Rgba,
    pub fmt_sel_fg: Rgba,
    pub fmt_offset_bg: Rgba, // alpha 0 = window background (none)
    pub fmt_data_bg: Rgba,
    pub fmt_data_odd_bg: Rgba,
    pub fmt_modified_bg: Rgba,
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
    // Generate-checksums dialog state (HxD stores the custom CRC
    // settings in its config file; last algorithm likewise kept).
    pub checksum_algo: i32, // index into the 17-entry dialog list, -1 = none yet
    pub checksum_result_bits: u32,
    pub checksum_addend_bits: u32,
    pub checksum_big_endian: bool,
    pub checksum_crc_width: u32,
    pub checksum_crc_poly: u32,
    pub checksum_crc_init: u32,
    pub checksum_crc_refin: bool,
    pub checksum_crc_refout: bool,
    pub checksum_crc_xorout: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ask_on_size_change: true,
            offset_base: OffsetBase::Hex,
            bytes_per_row: 16,
            charset: TextCharset::WindowsAnsi,
            show_inspector: true,
            show_results: false,
            adapt_width: false,
            visible_columns: VisibleColumns::Both,
            byte_group: 1,
            recent_files: Vec::new(),
            hex_upper: true,
            create_backup: true,
            endian: Endian::Little,
            hex_basis: false,
            inspector_w: 280,
            results_h: 150,
            window_x: 0,
            window_y: 0,
            window_w: 0,
            window_h: 0,
            window_maximized: false,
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
            find_float_kind: FloatKind::F32,
            replace_prompt: false,
            open_maximized: false,
            parallel_instances: false,
            config_mode: "preserve".into(),
            theme: "default".into(),
            warn_disk_write: true,
            open_disks_readonly: true,
            notify_clipboard_filtered: true,
            notify_text_filtered: true,
            explorer_open: false,
            explorer_readonly: false,
            font_family: String::new(),
            font_size: 0.0,
            font_path: String::new(),
            last_template: String::new(),
            fmt_offset_fg: [0, 0, 180, 255],
            fmt_data_fg: [0, 0, 0, 255],
            fmt_data_odd_fg: [128, 96, 96, 255],
            fmt_modified_fg: [200, 0, 0, 255],
            fmt_sel_bg: [66, 140, 255, 255],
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
            export_intel_bpl: 32,
            export_srecord_bpl: 32,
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
        }
    }
}

pub fn settings_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let portable = dir.join("hhd.jsonc");
            let legacy = dir.join("hhd-win32.json");
            let portable_env = std::env::var_os("HHD_PORTABLE")
                .map(|v| v != "0")
                .unwrap_or(false);
            if portable.exists() || legacy.exists() || portable_env {
                return portable;
            }
        }
    }
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("hhd"));
    base.join("HHD").join("hhd.jsonc")
}

/// Legacy per-frontend config name, sibling of `path`.
fn legacy_sibling(path: &Path) -> PathBuf {
    path.with_file_name("hhd-win32.json")
}

pub fn load_settings(path: &Path) -> Settings {
    let Some(text) = read_config(path) else {
        return Settings::default();
    };
    match serde_json::from_str::<serde_json::Value>(&strip_jsonc(&text)) {
        Ok(v) => settings_from_json(&v),
        Err(_) => Settings::default(),
    }
}

/// Read the config at `path`, honouring the legacy sibling for
/// the canonical hhd.jsonc name: whichever of the two exists
/// newer (mtime) wins, so a stale hhd.jsonc does not
/// shadow a newer hhd-win32.json (and vice versa).
fn read_config(path: &Path) -> Option<String> {
    if path.file_name() != Some(std::ffi::OsStr::new("hhd.jsonc")) {
        return std::fs::read_to_string(path).ok();
    }
    let legacy = legacy_sibling(path);
    let mtime = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let use_legacy = matches!((mtime(path), mtime(&legacy)), (Some(c), Some(l)) if l > c)
        || (mtime(path).is_none() && mtime(&legacy).is_some());
    let (first, second) = if use_legacy { (legacy.as_path(), path) } else { (path, legacy.as_path()) };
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



/// Set/clear the readonly attribute (HxD "configuration readonly" modes).
pub fn set_readonly(path: &Path, on: bool) {
    if let Ok(md) = std::fs::metadata(path) {
        let mut p = md.permissions();
        p.set_readonly(on);
        let _ = std::fs::set_permissions(path, p);
    }
}

fn rgba_json(c: &Rgba) -> serde_json::Value {
    serde_json::json!([c[0], c[1], c[2], c[3]])
}

pub fn save_settings_to(path: &Path, s: &Settings) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A readonly config file (preserve_readonly / discard modes) must
    // be made writable first or the write silently fails.
    set_readonly(path, false);
    let v = serde_json::json!({
        "ask_on_size_change": s.ask_on_size_change,
        "offset_base": match s.offset_base { OffsetBase::Hex => "hex", OffsetBase::Decimal => "dec", OffsetBase::Octal => "oct" },
        "bytes_per_row": s.bytes_per_row,
        "charset": s.charset.label(),
        "show_inspector": s.show_inspector,
        "show_results": s.show_results,
        "adapt_width": s.adapt_width,
        "visible_columns": match s.visible_columns { VisibleColumns::Both => "both", VisibleColumns::TextOnly => "text", VisibleColumns::HexOnly => "hex" },
        "byte_group": s.byte_group,
        "recent_files": s.recent_files.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        "hex_upper_case": s.hex_upper,
        "create_backups": s.create_backup,
        "inspector_endian": match s.endian { Endian::Little => "little", Endian::Big => "big" },
        "hex_basis": s.hex_basis,
        "inspector_w": s.inspector_w,
        "results_h": s.results_h,
        "window_x": s.window_x,
        "window_y": s.window_y,
        "window_w": s.window_w,
        "window_h": s.window_h,
        "window_maximized": s.window_maximized,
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
        "find_float_kind": match s.find_float_kind { FloatKind::F32 => "f32", FloatKind::Real48 => "real48", FloatKind::F64 => "f64", FloatKind::Float80 => "f80" },
        "replace_prompt": s.replace_prompt,
        "open_maximized": s.open_maximized,
        "parallel_instances": s.parallel_instances,
        "config_mode": s.config_mode,
        "theme": s.theme,
        "warn_disk_write": s.warn_disk_write,
        "open_disks_readonly": s.open_disks_readonly,
        "notify_clipboard_filtered": s.notify_clipboard_filtered,
        "notify_text_filtered": s.notify_text_filtered,
        "explorer_open": s.explorer_open,
        "explorer_readonly": s.explorer_readonly,
        "font_family": s.font_family,
        "font_size": s.font_size,
        "font_path": s.font_path,
        "last_template": s.last_template,
        "fmt_offset_fg": rgba_json(&s.fmt_offset_fg),
        "fmt_data_fg": rgba_json(&s.fmt_data_fg),
        "fmt_data_odd_fg": rgba_json(&s.fmt_data_odd_fg),
        "fmt_modified_fg": rgba_json(&s.fmt_modified_fg),
        "fmt_sel_bg": rgba_json(&s.fmt_sel_bg),
        "fmt_sel_fg": rgba_json(&s.fmt_sel_fg),
        "fmt_offset_bg": rgba_json(&s.fmt_offset_bg),
        "fmt_data_bg": rgba_json(&s.fmt_data_bg),
        "fmt_data_odd_bg": rgba_json(&s.fmt_data_odd_bg),
        "fmt_modified_bg": rgba_json(&s.fmt_modified_bg),
        "fmt_offset_bold": s.fmt_offset_bold,
        "fmt_data_bold": s.fmt_data_bold,
        "fmt_data_odd_bold": s.fmt_data_odd_bold,
        "fmt_modified_bold": s.fmt_modified_bold,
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
        "export_intel_bytes_per_line": s.export_intel_bpl,
        "export_srecord_bytes_per_line": s.export_srecord_bpl,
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
    });
    let body = serde_json::to_string_pretty(&v).unwrap_or_default();
    std::fs::write(path, format!("// HHD settings (JSONC: comments and trailing commas are OK)\n{body}\n"))
}

fn settings_from_json(v: &serde_json::Value) -> Settings {
    let mut s = Settings::default();
    let get = |k: &str| v.get(k);
    if let Some(b) = get("ask_on_size_change").and_then(|x| x.as_bool()) { s.ask_on_size_change = b; }
    if let Some(t) = get("offset_base").and_then(|x| x.as_str()) {
        s.offset_base = match t { "dec" | "decimal" => OffsetBase::Decimal, "oct" | "octal" => OffsetBase::Octal, _ => OffsetBase::Hex };
    }
    if let Some(n) = get("bytes_per_row").and_then(|x| x.as_u64()) {
        if (1..=4096).contains(&n) { s.bytes_per_row = n as usize; }
    }
    if let Some(t) = get("charset").and_then(|x| x.as_str()) {
        if let Some(cs) = TextCharset::ALL.iter().find(|c| c.label() == t) { s.charset = *cs; }
    }
    if let Some(b) = get("show_inspector").and_then(|x| x.as_bool()) { s.show_inspector = b; }
    if let Some(b) = get("show_results").and_then(|x| x.as_bool()) { s.show_results = b; }
    if let Some(b) = get("adapt_width").and_then(|x| x.as_bool()) { s.adapt_width = b; }
    if let Some(t) = get("visible_columns").and_then(|x| x.as_str()) {
        s.visible_columns = match t { "text" => VisibleColumns::TextOnly, "hex" => VisibleColumns::HexOnly, _ => VisibleColumns::Both };
    }
    if let Some(n) = get("byte_group").and_then(|x| x.as_u64()) {
        if [1u64, 2, 4, 8, 16].contains(&n) { s.byte_group = n as usize; }
    }
    if let Some(arr) = get("recent_files").and_then(|x| x.as_array()) {
        s.recent_files = arr.iter().filter_map(|x| x.as_str()).map(PathBuf::from).take(10).collect();
    }
    let bool_key = |k: &str, dst: &mut bool| {
        if let Some(b) = get(k).and_then(|x| x.as_bool()) { *dst = b; }
    };
    bool_key("hex_upper_case", &mut s.hex_upper);
    bool_key("create_backups", &mut s.create_backup);
    bool_key("hex_basis", &mut s.hex_basis);
    bool_key("find_utf16", &mut s.find_utf16);
    bool_key("replace_prompt", &mut s.replace_prompt);
    bool_key("open_maximized", &mut s.open_maximized);
    bool_key("parallel_instances", &mut s.parallel_instances);
    bool_key("warn_disk_write", &mut s.warn_disk_write);
    bool_key("open_disks_readonly", &mut s.open_disks_readonly);
    bool_key("notify_clipboard_filtered", &mut s.notify_clipboard_filtered);
    bool_key("notify_text_filtered", &mut s.notify_text_filtered);
    bool_key("explorer_open", &mut s.explorer_open);
    bool_key("explorer_readonly", &mut s.explorer_readonly);
    bool_key("fmt_offset_bold", &mut s.fmt_offset_bold);
    bool_key("fmt_data_bold", &mut s.fmt_data_bold);
    bool_key("fmt_data_odd_bold", &mut s.fmt_data_odd_bold);
    bool_key("fmt_modified_bold", &mut s.fmt_modified_bold);
    bool_key("fmt_offset_italic", &mut s.fmt_offset_italic);
    bool_key("fmt_data_italic", &mut s.fmt_data_italic);
    bool_key("fmt_data_odd_italic", &mut s.fmt_data_odd_italic);
    bool_key("fmt_modified_italic", &mut s.fmt_modified_italic);
    bool_key("fmt_offset_underline", &mut s.fmt_offset_underline);
    bool_key("fmt_data_underline", &mut s.fmt_data_underline);
    bool_key("fmt_data_odd_underline", &mut s.fmt_data_odd_underline);
    bool_key("fmt_modified_underline", &mut s.fmt_modified_underline);
    bool_key("export_src_chars_mode", &mut s.export_src_chars_mode);
    if let Some(t) = get("inspector_endian").and_then(|x| x.as_str()) {
        s.endian = if t == "big" { Endian::Big } else { Endian::Little };
    }
    if let Some(t) = get("find_endian").and_then(|x| x.as_str()) {
        s.find_endian = if t == "big" { Endian::Big } else { Endian::Little };
    }
    if let Some(n) = get("inspector_w").and_then(|x| x.as_i64()) { s.inspector_w = n.clamp(120, 2000) as i32; }
    if let Some(n) = get("results_h").and_then(|x| x.as_i64()) { s.results_h = n.clamp(60, 1200) as i32; }
    if let Some(n) = get("window_x").and_then(|x| x.as_i64()) { s.window_x = n.clamp(-20000, 20000) as i32; }
    if let Some(n) = get("window_y").and_then(|x| x.as_i64()) { s.window_y = n.clamp(-20000, 20000) as i32; }
    if let Some(n) = get("window_w").and_then(|x| x.as_i64()) { s.window_w = n.clamp(0, 20000) as i32; }
    if let Some(n) = get("window_h").and_then(|x| x.as_i64()) { s.window_h = n.clamp(0, 20000) as i32; }
    bool_key("window_maximized", &mut s.window_maximized);
    let str_key = |k: &str, dst: &mut String| {
        if let Some(t) = get(k).and_then(|x| x.as_str()) { *dst = t.to_string(); }
    };
    str_key("find_text", &mut s.find_text);
    str_key("replace_text", &mut s.replace_text);
    str_key("find_int_text", &mut s.find_int_text);
    str_key("find_float_text", &mut s.find_float_text);
    str_key("config_mode", &mut s.config_mode);
    str_key("theme", &mut s.theme);
    str_key("font_family", &mut s.font_family);
    str_key("font_path", &mut s.font_path);
    str_key("last_template", &mut s.last_template);
    if let Some(n) = get("font_size").and_then(|x| x.as_f64()) {
        if (0.0..=72.0).contains(&n) { s.font_size = n as f32; }
    }
    if let Some(n) = get("find_tab").and_then(|x| x.as_u64()) { s.find_tab = (n as usize).min(3); }
    if let Some(b) = get("find_case_insensitive").and_then(|x| x.as_bool()) { s.find_case_insensitive = b; }
    if let Some(n) = get("find_direction").and_then(|x| x.as_u64()) { s.find_direction = (n as usize).min(2); }
    if let Some(n) = get("find_int_bits").and_then(|x| x.as_u64()) { s.find_int_bits = n as u32; }
    if let Some(t) = get("find_float_kind").and_then(|x| x.as_str()) {
        s.find_float_kind = match t { "real48" => FloatKind::Real48, "f64" => FloatKind::F64, "f80" => FloatKind::Float80, _ => FloatKind::F32 };
    }
    let color_key = |k: &str, dst: &mut Rgba| {
        if let Some(arr) = get(k).and_then(|x| x.as_array()) {
            if arr.len() == 4 {
                for (i, v) in arr.iter().enumerate() {
                    if let Some(n) = v.as_u64().filter(|&n| n <= 255) {
                        dst[i] = n as u8;
                    }
                }
            }
        }
    };
    color_key("fmt_offset_fg", &mut s.fmt_offset_fg);
    color_key("fmt_data_fg", &mut s.fmt_data_fg);
    color_key("fmt_data_odd_fg", &mut s.fmt_data_odd_fg);
    color_key("fmt_modified_fg", &mut s.fmt_modified_fg);
    color_key("fmt_sel_bg", &mut s.fmt_sel_bg);
    color_key("fmt_sel_fg", &mut s.fmt_sel_fg);
    color_key("fmt_offset_bg", &mut s.fmt_offset_bg);
    color_key("fmt_data_bg", &mut s.fmt_data_bg);
    color_key("fmt_data_odd_bg", &mut s.fmt_data_odd_bg);
    color_key("fmt_modified_bg", &mut s.fmt_modified_bg);
    if let Some(arr) = get("inspector_hidden").and_then(|x| x.as_array()) {
        s.inspector_hidden = arr.iter().filter_map(|x| x.as_str().map(String::from)).collect();
    }
    if let Some(arr) = get("inspector_order").and_then(|x| x.as_array()) {
        s.inspector_order = arr.iter().filter_map(|x| x.as_str().map(String::from)).collect();
    }
    if let Some(obj) = get("inspector_renames").and_then(|x| x.as_object()) {
        s.inspector_renames = obj
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|name| (k.clone(), name.to_string())))
            .collect();
    }
    let usize_key = |k: &str, dst: &mut usize, lo: u64, hi: u64| {
        if let Some(n) = get(k).and_then(|x| x.as_u64()) {
            if (lo..=hi).contains(&n) { *dst = n as usize; }
        }
    };
    usize_key("export_intel_bytes_per_line", &mut s.export_intel_bpl, 1, 255);
    usize_key("export_srecord_bytes_per_line", &mut s.export_srecord_bpl, 1, 250);
    usize_key("export_src_chars_per_line", &mut s.export_src_chars, 1, 100_000);
    usize_key("export_src_bytes_per_line", &mut s.export_src_bytes, 1, 4096);
    if let Some(n) = get("checksum_algo").and_then(|x| x.as_i64()) {
        if (-1..=16).contains(&n) { s.checksum_algo = n as i32; }
    }
    if let Some(n) = get("checksum_result_bits").and_then(|x| x.as_u64()) {
        if [8, 16, 32, 64].contains(&n) { s.checksum_result_bits = n as u32; }
    }
    if let Some(n) = get("checksum_addend_bits").and_then(|x| x.as_u64()) {
        if [8, 16, 32, 64].contains(&n) { s.checksum_addend_bits = n as u32; }
    }
    bool_key("checksum_big_endian", &mut s.checksum_big_endian);
    if let Some(n) = get("checksum_crc_width").and_then(|x| x.as_u64()) {
        if [8, 16, 24, 32].contains(&n) { s.checksum_crc_width = n as u32; }
    }
    // CRC values are clamped to the configured width (HxD clamps the
    // hex length when the bitwidth changes).
    let crc_mask: u32 = if s.checksum_crc_width >= 32 { u32::MAX } else { (1u32 << s.checksum_crc_width) - 1 };
    if let Some(n) = get("checksum_crc_poly").and_then(|x| x.as_u64()) { s.checksum_crc_poly = (n as u32) & crc_mask; }
    if let Some(n) = get("checksum_crc_init").and_then(|x| x.as_u64()) { s.checksum_crc_init = (n as u32) & crc_mask; }
    if let Some(n) = get("checksum_crc_xorout").and_then(|x| x.as_u64()) { s.checksum_crc_xorout = (n as u32) & crc_mask; }
    bool_key("checksum_crc_refin", &mut s.checksum_crc_refin);
    bool_key("checksum_crc_refout", &mut s.checksum_crc_refout);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join("hhd-win32-settings-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hhd.jsonc");
        let _ = std::fs::remove_file(&path);
        let mut s = Settings::default();
        s.ask_on_size_change = false;
        s.offset_base = OffsetBase::Decimal;
        s.bytes_per_row = 32;
        s.charset = TextCharset::DosOem;
        s.find_text = "Hello".into();
        s.recent_files = vec![PathBuf::from(r"C:\data\file.bin")];
        s.fmt_offset_fg = [1, 2, 3, 255];
        s.fmt_data_italic = true;
        s.inspector_hidden = vec!["GUID".into()];
        s.inspector_order = vec!["UInt32".into(), "Int8".into()];
        s.inspector_renames = vec![("Int8".into(), "Byte".into())];
        s.export_intel_bpl = 16;
        s.font_family = "Consolas".into();
        s.last_template = r"C:\templates\png.ksy".into();
        s.font_size = 11.0;
        s.window_x = -120;
        s.window_y = 240;
        s.window_w = 1800;
        s.window_h = 1000;
        s.window_maximized = true;
        s.checksum_algo = 9;
        s.checksum_result_bits = 32;
        s.checksum_addend_bits = 16;
        s.checksum_big_endian = false;
        s.checksum_crc_width = 24;
        s.checksum_crc_poly = 0x864CFB;
        s.checksum_crc_init = 0xB704CE;
        s.checksum_crc_refin = true;
        s.checksum_crc_refout = false;
        s.checksum_crc_xorout = 0x123456;
        save_settings_to(&path, &s).unwrap();
        assert_eq!(load_settings(&path), s);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn legacy_file_migrates_to_jsonc() {
        // Own temp dir: tests run in parallel and roundtrip()
        // writes hhd.jsonc in the shared one.
        let dir = std::env::temp_dir().join("hhd-win32-settings-test-legacy");
        std::fs::create_dir_all(&dir).unwrap();
        let legacy = dir.join("hhd-win32.json");
        let canonical = dir.join("hhd.jsonc");
        let _ = std::fs::remove_file(&legacy);
        let _ = std::fs::remove_file(&canonical);
        let mut s = Settings::default();
        s.bytes_per_row = 24;
        save_settings_to(&legacy, &s).unwrap();
        // Canonical absent: legacy migrates in.
        assert_eq!(load_settings(&canonical), s);
        // Once hhd.jsonc is written (newer), it wins.
        let mut newer = s.clone();
        newer.bytes_per_row = 32;
        save_settings_to(&canonical, &newer).unwrap();
        assert_eq!(load_settings(&canonical), newer);
        let _ = std::fs::remove_file(&legacy);
        let _ = std::fs::remove_file(&canonical);
    }

    #[test]
    fn jsonc_comments_and_trailing_commas() {
        let good = strip_jsonc("// hi\n{\"a\": 1, /* x */ \"b\": \"//not a comment\",}\n");
        let v: serde_json::Value = serde_json::from_str(&good).unwrap();
        assert_eq!(v["b"], "//not a comment");
    }

    #[test]
    fn garbage_yields_defaults() {
        let dir = std::env::temp_dir().join("hhd-win32-settings-test");
        assert_eq!(load_settings(&dir.join("nope.json")), Settings::default());
    }
}
