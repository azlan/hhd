//! Settings for the Win32 frontend, persisted as JSON in
//! `hhd-win32.json` (separate from the egui frontend's `hhd.jsonc`,
//! like `hhd-wayland`'s file): portable mode beside the exe when the
//! file exists there or `HHD_PORTABLE` is set, else
//! `%APPDATA%\HHD\hhd-win32.json`.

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
}

impl Default for Settings {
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
            recent_files: Vec::new(),
            hex_upper: true,
            create_backup: true,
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
            find_float_kind: FloatKind::F32,
            replace_prompt: false,
        }
    }
}

pub fn settings_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let portable = dir.join("hhd-win32.json");
            let portable_env = std::env::var_os("HHD_PORTABLE")
                .map(|v| v != "0")
                .unwrap_or(false);
            if portable.exists() || portable_env {
                return portable;
            }
        }
    }
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("hhd"));
    base.join("HHD").join("hhd-win32.json")
}

pub fn load_settings(path: &Path) -> Settings {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Settings::default();
    };
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(v) => settings_from_json(&v),
        Err(_) => Settings::default(),
    }
}

pub fn save_settings_to(path: &Path, s: &Settings) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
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
    });
    std::fs::write(path, serde_json::to_string_pretty(&v).unwrap_or_default() + "\n")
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
    if let Some(t) = get("inspector_endian").and_then(|x| x.as_str()) {
        s.endian = if t == "big" { Endian::Big } else { Endian::Little };
    }
    if let Some(t) = get("find_endian").and_then(|x| x.as_str()) {
        s.find_endian = if t == "big" { Endian::Big } else { Endian::Little };
    }
    if let Some(n) = get("inspector_w").and_then(|x| x.as_i64()) { s.inspector_w = n.clamp(120, 2000) as i32; }
    if let Some(n) = get("results_h").and_then(|x| x.as_i64()) { s.results_h = n.clamp(60, 1200) as i32; }
    let str_key = |k: &str, dst: &mut String| {
        if let Some(t) = get(k).and_then(|x| x.as_str()) { *dst = t.to_string(); }
    };
    str_key("find_text", &mut s.find_text);
    str_key("replace_text", &mut s.replace_text);
    str_key("find_int_text", &mut s.find_int_text);
    str_key("find_float_text", &mut s.find_float_text);
    if let Some(n) = get("find_tab").and_then(|x| x.as_u64()) { s.find_tab = (n as usize).min(3); }
    if let Some(b) = get("find_case_insensitive").and_then(|x| x.as_bool()) { s.find_case_insensitive = b; }
    if let Some(n) = get("find_direction").and_then(|x| x.as_u64()) { s.find_direction = (n as usize).min(2); }
    if let Some(n) = get("find_int_bits").and_then(|x| x.as_u64()) { s.find_int_bits = n as u32; }
    if let Some(t) = get("find_float_kind").and_then(|x| x.as_str()) {
        s.find_float_kind = match t { "real48" => FloatKind::Real48, "f64" => FloatKind::F64, "f80" => FloatKind::Float80, _ => FloatKind::F32 };
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join("hhd-win32-settings-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hhd-win32.json");
        let _ = std::fs::remove_file(&path);
        let mut s = Settings::default();
        s.ask_on_size_change = false;
        s.offset_base = OffsetBase::Decimal;
        s.bytes_per_row = 32;
        s.charset = TextCharset::DosOem;
        s.find_text = "Hello".into();
        s.recent_files = vec![PathBuf::from(r"C:\data\file.bin")];
        save_settings_to(&path, &s).unwrap();
        assert_eq!(load_settings(&path), s);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn garbage_yields_defaults() {
        let dir = std::env::temp_dir().join("hhd-win32-settings-test");
        assert_eq!(load_settings(&dir.join("nope.json")), Settings::default());
    }
}
