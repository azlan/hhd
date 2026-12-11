//! Persistent user settings, stored as JSONC (comments + trailing commas
//! tolerated) in `hhd.jsonc`:
//! - installed mode: per-user config dir
//!   (Windows `%APPDATA%\HHD`, Linux `$XDG_CONFIG_HOME/hhd` or
//!   `~/.config/hhd`, macOS `~/Library/Application Support/HHD`)
//! - portable mode: next to the executable when a `hhd.jsonc` already
//!   exists there, or when `HHD_PORTABLE` is set (mirrors HxD's portable
//!   edition keeping its INI beside the exe)

use crate::app::VisibleColumns;
use hhd_core::document::OffsetBase;
use hhd_core::encoding::TextCharset;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub ask_on_size_change: bool,
    pub offset_base: OffsetBase,
    pub bytes_per_row: usize,
    pub charset: TextCharset,
    pub show_inspector: bool,
    pub adapt_width: bool,
    pub visible_columns: VisibleColumns,
    pub byte_group: usize,
    pub recent_files: Vec<PathBuf>,
    pub hex_upper: bool,
    pub create_backup: bool,
    pub open_maximized: bool,
    pub parallel_instances: bool,
    pub config_mode: String,
    pub theme: String,
    pub font_family: String,
    pub font_size: f32,
    pub font_path: String,
    pub fmt_offset_fg: [u8; 4],
    pub fmt_data_fg: [u8; 4],
    pub fmt_data_odd_fg: [u8; 4],
    pub fmt_modified_fg: [u8; 4],
    pub fmt_sel_bg: [u8; 4],
    pub fmt_sel_fg: [u8; 4],
    pub fmt_offset_bold: bool,
    pub fmt_data_bold: bool,
    pub fmt_data_odd_bold: bool,
    pub fmt_modified_bold: bool,
    pub inspector_hidden: Vec<String>,
    pub inspector_order: Vec<String>,
    pub inspector_renames: Vec<(String, String)>,
    pub export_intel_bpl: usize,
    pub export_srecord_bpl: usize,
    pub export_src_chars_mode: bool,
    pub export_src_chars: usize,
    pub export_src_bytes: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ask_on_size_change: true,
            offset_base: OffsetBase::Hex,
            bytes_per_row: 16,
            charset: TextCharset::WindowsAnsi,
            show_inspector: true,
            adapt_width: false,
            visible_columns: VisibleColumns::Both,
            byte_group: 1,
            recent_files: Vec::new(),
            hex_upper: true,
            create_backup: true,
            open_maximized: false,
            parallel_instances: false,
            config_mode: "preserve".into(),
            theme: "default".into(),
            font_family: String::new(),
            font_size: 0.0,
            font_path: String::new(),
            fmt_offset_fg: [0, 0, 180, 255],
            fmt_data_fg: [0, 0, 0, 255],
            // HxD default for "Hex (odd columns)": muted mauve-brown.
            fmt_data_odd_fg: [128, 96, 96, 255],
            fmt_modified_fg: [200, 0, 0, 255],
            fmt_sel_bg: [66, 140, 255, 255],
            fmt_sel_fg: [255, 255, 255, 255],
            fmt_offset_bold: false,
            fmt_data_bold: false,
            fmt_data_odd_bold: false,
            fmt_modified_bold: false,
            inspector_hidden: Vec::new(),
            inspector_order: Vec::new(),
            inspector_renames: Vec::new(),
            export_intel_bpl: 32,
            export_srecord_bpl: 32,
            export_src_chars_mode: true,
            export_src_chars: 80,
            export_src_bytes: 16,
        }
    }
}

pub fn settings_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let portable = dir.join("hhd.jsonc");
            let portable_env = std::env::var_os("HHD_PORTABLE")
                .map(|v| v != "0")
                .unwrap_or(false);
            if portable.exists() || portable_env {
                return portable;
            }
        }
    }
    config_dir().join("hhd.jsonc")
}

fn config_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("HHD");
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local).join("HHD");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library/Application Support/HHD");
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("hhd");
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".config/hhd");
        }
    }
    std::env::temp_dir().join("hhd")
}

pub fn load_settings(path: &Path) -> Settings {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Settings::default();
    };
    let cleaned = strip_jsonc(&text);
    match serde_json::from_str::<serde_json::Value>(&cleaned) {
        Ok(v) => settings_from_json(&v),
        Err(_) => Settings::default(),
    }
}

pub fn save_settings_to(path: &Path, settings: &Settings) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut text = String::from("// HHD settings (JSONC: comments and trailing commas are OK)\n");
    text.push_str(&serde_json::to_string_pretty(&settings_to_json(settings)).unwrap_or_default());
    text.push('\n');
    std::fs::write(path, text)
}

fn settings_to_json(s: &Settings) -> serde_json::Value {
    serde_json::json!({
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
        "recent_files": s.recent_files.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        "hex_upper_case": s.hex_upper,
        "create_backups": s.create_backup,
        "open_maximized": s.open_maximized,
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
        "inspector_hidden": s.inspector_hidden,
        "inspector_order": s.inspector_order,
        "inspector_renames": s.inspector_renames.iter().cloned().collect::<std::collections::HashMap<_, _>>(),
        "export_intel_bytes_per_line": s.export_intel_bpl,
        "export_srecord_bytes_per_line": s.export_srecord_bpl,
        "export_src_chars_mode": s.export_src_chars_mode,
        "export_src_chars_per_line": s.export_src_chars,
        "export_src_bytes_per_line": s.export_src_bytes,
    })
}

fn settings_from_json(v: &serde_json::Value) -> Settings {
    let mut s = Settings::default();
    let get = |k: &str| v.get(k);
    if let Some(b) = get("ask_on_size_change").and_then(|x| x.as_bool()) {
        s.ask_on_size_change = b;
    }
    if let Some(t) = get("offset_base").and_then(|x| x.as_str()) {
        s.offset_base = match t {
            "dec" | "decimal" => OffsetBase::Decimal,
            "oct" | "octal" => OffsetBase::Octal,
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
    if let Some(arr) = get("recent_files").and_then(|x| x.as_array()) {
        s.recent_files = arr
            .iter()
            .filter_map(|x| x.as_str())
            .map(PathBuf::from)
            .take(10)
            .collect();
    }
    // Options-dialog keys (added later; missing keys keep defaults).
    let bool_key = |k: &str, dst: &mut bool| {
        if let Some(b) = get(k).and_then(|x| x.as_bool()) {
            *dst = b;
        }
    };
    bool_key("hex_upper_case", &mut s.hex_upper);
    bool_key("create_backups", &mut s.create_backup);
    bool_key("open_maximized", &mut s.open_maximized);
    bool_key("parallel_instances", &mut s.parallel_instances);
    bool_key("fmt_offset_bold", &mut s.fmt_offset_bold);
    bool_key("fmt_data_bold", &mut s.fmt_data_bold);
    bool_key("fmt_data_odd_bold", &mut s.fmt_data_odd_bold);
    bool_key("fmt_modified_bold", &mut s.fmt_modified_bold);
    bool_key("export_src_chars_mode", &mut s.export_src_chars_mode);
    if let Some(t) = get("config_mode").and_then(|x| x.as_str()) {
        s.config_mode = t.to_string();
    }
    if let Some(t) = get("theme").and_then(|x| x.as_str()) {
        s.theme = t.to_string();
    }
    if let Some(t) = get("font_family").and_then(|x| x.as_str()) {
        s.font_family = t.to_string();
    }
    if let Some(t) = get("font_path").and_then(|x| x.as_str()) {
        s.font_path = t.to_string();
    }
    if let Some(n) = get("font_size").and_then(|x| x.as_f64()) {
        if (0.0..=72.0).contains(&n) {
            s.font_size = n as f32;
        }
    }
    let color_key = |k: &str, dst: &mut [u8; 4]| {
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
    // Migration: files written before the odd-column default was set
    // carry plain black (= data colour); upgrade to the HxD default.
    if s.fmt_data_odd_fg == [0, 0, 0, 255] && s.fmt_data_fg == [0, 0, 0, 255] {
        s.fmt_data_odd_fg = [128, 96, 96, 255];
    }
    color_key("fmt_modified_fg", &mut s.fmt_modified_fg);
    color_key("fmt_sel_bg", &mut s.fmt_sel_bg);
    color_key("fmt_sel_fg", &mut s.fmt_sel_fg);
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
            if (lo..=hi).contains(&n) {
                *dst = n as usize;
            }
        }
    };
    usize_key("export_intel_bytes_per_line", &mut s.export_intel_bpl, 1, 255);
    usize_key("export_srecord_bytes_per_line", &mut s.export_srecord_bpl, 1, 250);
    usize_key("export_src_chars_per_line", &mut s.export_src_chars, 1, 100_000);
    usize_key("export_src_bytes_per_line", &mut s.export_src_bytes, 1, 4096);
    s
}

/// Strip `//` line comments, `/* … */` block comments and trailing commas,
/// respecting string literals. Output is strict JSON.
pub fn strip_jsonc(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut i = 0;
    let mut in_str = false;
    let mut escaped = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
        } else if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
        } else if c == ',' {
            // drop trailing commas (next non-space char is ] or })
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == ']' || chars[j] == '}') {
                i += 1;
            } else {
                out.push(c);
                i += 1;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_comments_and_trailing_commas() {
        let src = r#"{
            // line comment with "quotes" and http://example.com
            "a": "http://not-a-comment", /* block */ "b": [1, 2,],
        }"#;
        let cleaned = strip_jsonc(src);
        let v: serde_json::Value = serde_json::from_str(&cleaned).unwrap();
        assert_eq!(v["a"], "http://not-a-comment");
        assert_eq!(v["b"], serde_json::json!([1, 2]));
    }

    #[test]
    fn roundtrip_through_file() {
        let dir = std::env::temp_dir().join("hhd-settings-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hhd.jsonc");
        let _ = std::fs::remove_file(&path);
        let mut s = Settings::default();
        s.ask_on_size_change = false;
        s.offset_base = OffsetBase::Decimal;
        s.bytes_per_row = 32;
        s.recent_files = vec![PathBuf::from(r"C:\data\file.bin")];
        save_settings_to(&path, &s).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("// HHD settings"));
        let loaded = load_settings(&path);
        assert_eq!(loaded, s);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn options_keys_roundtrip() {
        let dir = std::env::temp_dir().join("hhd-settings-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("options.jsonc");
        let _ = std::fs::remove_file(&path);
        let mut s = Settings::default();
        s.hex_upper = false;
        s.create_backup = false;
        s.open_maximized = true;
        s.parallel_instances = true;
        s.config_mode = "reset".into();
        s.theme = "dark".into();
        s.font_family = "Consolas".into();
        s.font_size = 18.0;
        s.font_path = r"C:\fonts\Hack.ttf".into();
        s.fmt_offset_fg = [1, 2, 3, 255];
        s.fmt_data_fg = [10, 20, 30, 255];
        s.fmt_data_odd_fg = [40, 50, 60, 255];
        s.fmt_modified_fg = [70, 80, 90, 255];
        s.fmt_sel_bg = [100, 110, 120, 255];
        s.fmt_sel_fg = [130, 140, 150, 255];
        s.fmt_offset_bold = true;
        s.fmt_modified_bold = true;
        s.inspector_hidden = vec!["GUID".into()];
        s.inspector_order = vec!["UInt32".into(), "Int8".into()];
        s.inspector_renames = vec![("Int8".into(), "Byte".into())];
        s.export_intel_bpl = 16;
        s.export_srecord_bpl = 24;
        s.export_src_chars_mode = false;
        s.export_src_chars = 120;
        s.export_src_bytes = 24;
        save_settings_to(&path, &s).unwrap();
        assert_eq!(load_settings(&path), s);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn odd_column_black_migrates_to_hxd_default() {
        // Files saved before the odd-column default was set carry
        // fmt_data_odd_fg == fmt_data_fg == black; loading upgrades
        // the odd colour to the HxD mauve-brown default.
        let dir = std::env::temp_dir().join("hhd-settings-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("migrate.jsonc");
        std::fs::write(
            &path,
            r#"{"fmt_data_fg":[0,0,0,255],"fmt_data_odd_fg":[0,0,0,255]}"#,
        )
        .unwrap();
        let loaded = load_settings(&path);
        assert_eq!(loaded.fmt_data_odd_fg, [128, 96, 96, 255]);
        // An explicitly customised odd colour is left alone.
        std::fs::write(
            &path,
            r#"{"fmt_data_fg":[0,0,0,255],"fmt_data_odd_fg":[10,20,30,255]}"#,
        )
        .unwrap();
        assert_eq!(load_settings(&path).fmt_data_odd_fg, [10, 20, 30, 255]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn garbage_yields_defaults() {
        let dir = std::env::temp_dir().join("hhd-settings-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.jsonc");
        std::fs::write(&path, "not json {{{").unwrap();
        assert_eq!(load_settings(&path), Settings::default());
        let _ = std::fs::remove_file(&path);
        // missing file also defaults
        assert_eq!(load_settings(&dir.join("nope.jsonc")), Settings::default());
    }
}
