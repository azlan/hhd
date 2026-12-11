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
