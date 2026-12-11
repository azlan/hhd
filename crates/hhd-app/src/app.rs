//! Frontend application state and chrome (menus, toolbar, tabs, inspector
//! pane, dialogs, status bar). Everything that reads/writes bytes goes
//! through `hhd_core`; this module never touches the file format itself.

use crate::hexview::show_hex_view;
use hhd_core::checksum::{byte_frequencies, compute_all, entropy};
use hhd_core::document::{HexDocument, Offset, OffsetBase};
use hhd_core::encoding::{encode_char, TextCharset};
use hhd_core::formats::{export_c_array, export_intel_hex, export_srecord, import_etl, import_intel_hex, import_srecord};
use hhd_core::inspector::{encode_value, inspect, Endian, ValueKind};
use hhd_core::copyas::{format_copy_as, CopyAsFormat};
use hhd_core::filetools::{concatenate_files, split_file, split_part_count, split_part_names, wipe_file, WipePass};
use hhd_core::search::{
    encode_float_pattern, encode_int_patterns, find_all_from, format_hex_dump, parse_hex_dump,
    parse_hex_pattern, replace_all, FloatKind,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Hex,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisibleColumns {
    Both,
    TextOnly,
    HexOnly,
}

/// Find dialog tab (HxD: Text-string / Hex-values / Integer number /
/// Floating point number).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindTab {
    Text,
    Hex,
    Integer,
    Float,
}

/// Find dialog search direction (HxD radios; Forward is the default,
/// All searches from the document start).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindDirection {
    All,
    Forward,
    Backward,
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

/// Active data-comparison state (HxD Analysis > Data comparison):
/// two tiled panes with synchronized carets/scroll, F6 jumps between
/// differing offsets.
#[derive(Debug, Clone)]
pub struct CompareState {
    pub a: usize,
    pub b: usize,
    pub vertical: bool,
    pub diffs: Vec<Offset>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GotoRelative {
    Begin,
    Current,
    End,
}

/// Format an offset in the given base (no prefix/padding — HxD style).
pub fn fmt_offset(v: Offset, base: OffsetBase) -> String {
    fmt_offset_h(v, base, true)
}

/// Like `fmt_offset`, honouring the Options > View hex-case setting.
pub fn fmt_offset_h(v: Offset, base: OffsetBase, upper: bool) -> String {
    match base {
        OffsetBase::Hex => {
            if upper {
                format!("{v:X}")
            } else {
                format!("{v:x}")
            }
        }
        OffsetBase::Decimal => format!("{v}"),
        OffsetBase::Octal => format!("{v:o}"),
    }
}

/// Apply Data-inspector Options preferences (hidden types, custom order,
/// renames) to core rows. Labels in `hidden`/`order`/`renames` are the
/// canonical core labels (before renaming).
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
pub fn inspector_type_labels() -> Vec<String> {
    let doc = HexDocument::new_empty();
    inspect(&doc, 0, Endian::Little, false)
        .into_iter()
        .map(|r| r.label)
        .collect()
}

/// Copy `path` to `path.bak` (Options > General "create backups").
/// Best-effort: failures are ignored so saving never blocks on it.
pub fn backup_file(path: &std::path::Path) {
    if !path.is_file() {
        return;
    }
    let mut bak = path.as_os_str().to_os_string();
    bak.push(".bak");
    let _ = std::fs::copy(path, std::path::PathBuf::from(bak));
}

/// Bytes per line for C-array export from the Export options: either the
/// explicit byte count, or derived from a characters-per-line budget
/// (each byte renders as "0xXX, " = 6 chars, plus indent slack).
/// Preset pass lists for the Fill/Shredder dialogs (HxD probed):
/// Zerobytes = one 00 pass; DoD Sanitizing = 00, FF, random.
pub fn fill_preset_passes(dod: bool) -> Vec<WipePass> {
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

/// Small xorshift RNG for random fill passes (mirrors the core wiper).
struct FillRng(u64);

impl FillRng {
    fn new(seed: u64) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self(nanos ^ ((std::process::id() as u64) << 32) ^ seed.wrapping_mul(0x2545_F491_4F6C_DD1D) | 1)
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

pub fn src_bytes_per_line(chars_mode: bool, chars: usize, bytes: usize) -> usize {
    if chars_mode {
        (chars / 6).max(1)
    } else {
        bytes.max(1)
    }
}

/// Enablement of the editor context menu items, probed from HxD:
/// Cut/Copy/Fill need a selection *at the click point* (right-click
/// outside a selection greys them but preserves the selection);
/// Delete also works at a byte boundary without a selection, but is
/// disabled between nibbles (mirrors the keyboard rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CtxMenuState {
    pub undo: bool,
    pub cut: bool,
    pub copy: bool,
    pub paste_insert: bool,
    pub paste_write: bool,
    pub delete: bool,
    pub fill: bool,
}

pub fn ctx_menu_state(
    can_undo: bool,
    has_selection: bool,
    click_inside_selection: bool,
    nibble_pos: u8,
    clipboard_has_text: bool,
) -> CtxMenuState {
    let sel_active = has_selection && click_inside_selection;
    CtxMenuState {
        undo: can_undo,
        cut: sel_active,
        copy: sel_active,
        paste_insert: clipboard_has_text,
        paste_write: clipboard_has_text,
        delete: sel_active || nibble_pos == 0,
        fill: sel_active,
    }
}

/// HxD hex-column copy format: `11 22 33 FF` -- uppercase/lowercase
/// follows the hex-case option, single line, no trailing space.
pub fn format_copy_hex(data: &[u8], upper: bool) -> String {
    if upper {
        data.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    } else {
        data.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
    }
}

/// HxD text-column copy format: the decoded characters as-is
/// (control characters raw, no row breaks inserted).
pub fn format_copy_text(data: &[u8], charset: TextCharset) -> String {
    data.iter()
        .map(|&b| hhd_core::encoding::decode_char(b, charset))
        .collect()
}

/// Whether the system clipboard currently holds (non-empty) text --
/// HxD enables both Paste items for any text, hex or plain.
/// Add a system symbol font (Segoe UI Symbol on Windows) as the last
/// fallback family so glyphs missing from the bundled fonts (e.g.
/// U+FFFD in warning dialogs) render instead of tofu. Best-effort.
pub fn install_symbol_fallback(defs: &mut egui::FontDefinitions) {
    // Windows: Segoe UI Symbol first, DejaVu Sans second (the latter
    // is not stock Windows, but present on many dev machines and its
    // coverage certainly includes U+FFFD). Other platforms: best
    // broad-coverage system fonts (DejaVu Sans / Noto Sans).
    #[cfg(windows)]
    let paths: Vec<std::path::PathBuf> = {
        let windir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
        let fonts_dir = std::path::PathBuf::from(windir).join("Fonts");
        ["seguisym.ttf", "DejaVuSans.ttf"]
            .iter()
            .map(|f| fonts_dir.join(f))
            .collect()
    };
    #[cfg(not(windows))]
    let paths: Vec<std::path::PathBuf> = ["DejaVuSans.ttf", "NotoSans-Regular.ttf"]
        .iter()
        .filter_map(|f| find_system_font(f))
        .collect();
    for (i, path) in paths.iter().enumerate() {
        if let Ok(bytes) = std::fs::read(path) {
            let name = format!("sys-symbol-{i}");
            defs.font_data.insert(
                name.clone(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                defs.families.entry(fam).or_default().push(name.clone());
            }
        }
    }
}

/// Editor context-menu rows in HxD order: (label, shortcut, enabled,
/// action). Separators sit before indices 1, 6 and 7 when painted.
pub fn ctx_menu_items(st: CtxMenuState) -> [(&'static str, &'static str, bool, Option<Action>); 10] {
    [
        ("Undo", "Ctrl+Z", st.undo, Some(Action::Undo)),
        ("Cut", "Ctrl+X", st.cut, Some(Action::Cut)),
        ("Copy", "Ctrl+C", st.copy, Some(Action::CopyText)),
        ("Paste insert", "Ctrl+V", st.paste_insert, Some(Action::PasteInsert)),
        ("Paste write", "Ctrl+B", st.paste_write, Some(Action::PasteOverwrite)),
        ("Delete", "Del", st.delete, Some(Action::DeleteByteForward)),
        ("Fill selection...", "", st.fill, Some(Action::FillSelection)),
        ("Select block...", "Ctrl+E", true, Some(Action::SelectBlock)),
        ("Select all", "Ctrl+A", true, Some(Action::SelectAll)),
        ("Copy offset", "Alt+Ins", true, Some(Action::CopyOffset)),
    ]
}

pub const CTX_MENU_COUNT: usize = 10;

/// Arrow-key highlight movement in the context menu (wraps; greyed
/// items stay focusable like HxD's owner-drawn popup).
pub fn ctx_menu_move(current: Option<usize>, delta: i32, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match current {
        None => Some(if delta < 0 { count - 1 } else { 0 }),
        Some(i) => Some(((i as i32 + delta).rem_euclid(count as i32)) as usize),
    }
}

/// Known font-family -> font-file mapping for the Options font-family
/// name when no font file was picked (best-effort, by Windows Fonts
/// filenames). Returns the file name inside the Fonts directory.
pub fn font_file_name_for_family(name: &str) -> Option<&'static str> {
    let n = name.to_lowercase();
    const MAP: [(&str, &str); 11] = [
        ("consolas", "consola.ttf"),
        ("courier new", "cour.ttf"),
        ("lucida console", "lucon.ttf"),
        ("cascadia mono", "CascadiaMono.ttf"),
        ("cascadia code", "CascadiaCode.ttf"),
        ("jetbrains mono", "JetBrainsMono-Regular.ttf"),
        ("fira code", "FiraCode-Regular.ttf"),
        ("dejavu sans mono", "DejaVuSansMono.ttf"),
        ("liberation mono", "LiberationMono-Regular.ttf"),
        ("noto sans mono", "NotoSansMono-Regular.ttf"),
        ("hack", "Hack-Regular.ttf"),
    ];
    MAP.iter().find(|(pat, _)| n.contains(pat)).map(|(_, f)| *f)
}

/// Find a font file by name under the usual system/user font dirs
/// (non-Windows). Depth-limited walk so distro layouts
/// (`/usr/share/fonts/truetype/dejavu/...`,
/// `/usr/share/fonts/dejavu-sans-fonts/...`) both work. Falls back to
/// a stem match so a `.ttf` mapping finds an `.otf` install.
#[cfg(not(windows))]
fn find_system_font(file: &str) -> Option<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, file: &str, stem: &str, depth: u32) -> Option<std::path::PathBuf> {
        if depth == 0 {
            return None;
        }
        let mut stem_hit = None;
        for entry in std::fs::read_dir(dir).ok()? {
            let p = entry.ok()?.path();
            if p.is_dir() {
                if let Some(hit) = walk(&p, file, stem, depth - 1) {
                    return Some(hit);
                }
            } else if p.file_name().is_some_and(|n| n == file) {
                return Some(p);
            } else if p.file_stem().is_some_and(|s| s == stem) {
                stem_hit = Some(p);
            }
        }
        stem_hit
    }
    let stem = std::path::Path::new(file).file_stem()?.to_str()?;
    let mut roots: Vec<std::path::PathBuf> = [
        "/usr/share/fonts",
        "/usr/local/share/fonts",
        "/System/Library/Fonts",
        "/Library/Fonts",
    ]
    .iter()
    .map(std::path::PathBuf::from)
    .collect();
    if let Some(home) = std::env::var_os("HOME") {
        let home = std::path::PathBuf::from(home);
        roots.push(home.join(".local/share/fonts"));
        roots.push(home.join(".fonts"));
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        roots.push(std::path::PathBuf::from(xdg).join("fonts"));
    }
    roots.iter().find_map(|r| walk(r, file, stem, 3))
}

pub(crate) fn clipboard_has_text() -> bool {
    match arboard::Clipboard::new() {
        Ok(mut cb) => cb.get_text().map(|t| !t.is_empty()).unwrap_or(false),
        Err(_) => false,
    }
}

pub fn offset_letter(base: OffsetBase) -> &'static str {
    match base {
        OffsetBase::Hex => "h",
        OffsetBase::Decimal => "d",
        OffsetBase::Octal => "o",
    }
}

/// Width of the offset column for a document of `len` bytes.
pub fn offset_width(len: Offset, base: OffsetBase) -> usize {
    fmt_offset(len, base).len().max(8)
}

/// 32-byte excerpt around a search hit, split into (pre, match, post)
/// hex and text parts for the Search results dock (HxD layout: match
/// centred at byte 16 of the window, clamped at the document edges).
/// Offsets whose bytes differ between two documents (missing bytes past
/// a document's end count as differing), optionally scoped to a range.
fn compute_diffs(a: &Tab, b: &Tab, scope: Option<(Offset, Offset)>) -> Vec<Offset> {
    let (s, e) = scope.unwrap_or((0, a.doc.len().max(b.doc.len())));
    let mut out = Vec::new();
    let mut off = s;
    while off < e {
        let chunk = (64 * 1024u64).min(e - off);
        let da = a.doc.read_range(off, chunk).unwrap_or_default();
        let db = b.doc.read_range(off, chunk).unwrap_or_default();
        for i in 0..chunk as usize {
            if da.get(i).copied() != db.get(i).copied() {
                out.push(off + i as u64);
            }
        }
        off += chunk;
    }
    out
}

fn search_excerpt(
    doc: &HexDocument,
    hit: Offset,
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
    let hex_part = |b: &[u8]| b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ");
    let txt_part = |b: &[u8]| {
        b.iter()
            .map(|&x| hhd_core::encoding::display_char(x, charset))
            .collect::<String>()
    };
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

/// Local wall-clock stamp for Copy-as headers ("11/12/2026 3:04:06 PM",
/// HxD's format). Windows uses GetLocalTime; other platforms currently
/// fall back to UTC.
fn local_stamp_now() -> String {
    #[cfg(windows)]
    {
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
        let mut st = SystemTime {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            milliseconds: 0,
        };
        unsafe { GetLocalTime(&mut st) };
        hhd_core::copyas::format_stamp(
            st.year as i64,
            st.month as u32,
            st.day as u32,
            st.hour as u32,
            st.minute as u32,
            st.second as u32,
        )
    }
    #[cfg(not(windows))]
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        hhd_core::copyas::format_stamp_from_unix(secs, 0)
    }
}

/// Parse an unsigned magnitude in `base` (optional 0x / h suffix for hex).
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

pub struct Tab {
    pub doc: HexDocument,
    pub caret: Offset,
    /// Selection anchor; selection is anchor..=caret (inclusive byte caret).
    pub anchor: Option<Offset>,
    /// Nibble slot (0 or 1) of the anchor caret position.
    pub anchor_nibble: u8,
    /// Caret position within the byte: 0 = before high nibble, 1 = between
    /// the nibbles (HxD's nibble-caret model; applies in both columns).
    pub nibble_pos: u8,
    /// A doc undo group is open for the current nibble pair being typed.
    pub edit_group_open: bool,
    pub column: Column,
    pub scroll_row: u64,
    pub visible_rows: u64,
    /// Horizontal scroll offset in bytes (Shift+wheel / trackpad X).
    pub hscroll_bytes: i64,
    pub scroll_frac: f32,
    pub insert_mode: bool,
    pub bookmarks: [Option<Offset>; 10],
    pub title_override: Option<String>,
    pub drag_anchor: Option<Offset>,
    pub editor_focused: bool,
    pub focus_requested: bool,
}

impl Tab {
    pub fn new(doc: HexDocument) -> Self {
        Self {
            doc,
            caret: 0,
            anchor: None,
            anchor_nibble: 0,
            nibble_pos: 0,
            edit_group_open: false,
            column: Column::Hex,
            scroll_row: 0,
            visible_rows: 24,
            hscroll_bytes: 0,
            scroll_frac: 0.0,
            insert_mode: false,
            bookmarks: [None; 10],
            title_override: None,
            drag_anchor: None,
            editor_focused: true,
            focus_requested: false,
        }
    }
    pub fn title(&self) -> String {
        if let Some(t) = &self.title_override {
            return t.clone();
        }
        match self.doc.path() {
            Some(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Untitled".into()),
            None => "Untitled".into(),
        }
    }
    /// (start, end_exclusive) of the current selection, if any. HxD's
    /// caret-position model: the selection covers the bytes overlapped by
    /// the interval between anchor and caret slot positions, so extending
    /// onto a fresh byte at nibble 0 does not include that byte yet
    /// (Shift+Right once from a fresh caret selects exactly one byte).
    pub fn selection_range(&self) -> Option<(Offset, Offset)> {
        let a = self.anchor?;
        let apos = a as i128 * 2 + self.anchor_nibble as i128;
        let cpos = self.slot();
        let (lo, hi) = if apos <= cpos { (apos, cpos) } else { (cpos, apos) };
        if lo == hi {
            return None;
        }
        let lo_byte = (lo / 2) as u64;
        let hi_byte = ((hi - 1) / 2 + 1) as u64;
        let hi_byte = hi_byte.min(self.doc.len());
        if lo_byte < hi_byte {
            Some((lo_byte, hi_byte))
        } else {
            None
        }
    }
    pub fn select_range(&mut self, start: Offset, end_exclusive: Offset) {
        self.close_nibble_group();
        self.anchor = Some(start);
        self.anchor_nibble = 0;
        if end_exclusive > start {
            // caret at nibble 1 of the last byte = selection end position
            self.caret = end_exclusive - 1;
            self.nibble_pos = 1;
        } else {
            self.caret = start;
            self.nibble_pos = 0;
        }
    }
    /// Commit an in-progress nibble-pair undo group (typing a byte).
    pub fn close_nibble_group(&mut self) {
        if self.edit_group_open {
            self.doc.end_group();
            self.edit_group_open = false;
        }
    }
    fn slot(&self) -> i128 {
        self.caret as i128 * 2 + self.nibble_pos as i128
    }
    fn apply_slot_move(&mut self, new_caret: Offset, new_pos: u8, extend: bool, bytes_per_row: usize) {
        self.close_nibble_group();
        let len = self.doc.len();
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.caret);
                self.anchor_nibble = self.nibble_pos;
            }
        } else {
            self.anchor = None;
        }
        self.caret = new_caret.min(len);
        self.nibble_pos = if self.caret >= len { 0 } else { new_pos.min(1) };
        self.ensure_visible(bytes_per_row);
    }
    fn set_slot(&mut self, slot: i128, extend: bool, bytes_per_row: usize) {
        let max_slot = self.doc.len() as i128 * 2;
        let slot = slot.clamp(0, max_slot);
        self.apply_slot_move((slot / 2) as u64, (slot % 2) as u8, extend, bytes_per_row);
    }
    pub fn move_to(&mut self, offset: Offset, bytes_per_row: usize, extend: bool) {
        self.apply_slot_move(offset, 0, extend, bytes_per_row);
    }
    /// Plain Right (HxD): next byte, nibble 0 (from either nibble position).
    pub fn plain_right(&mut self, bytes_per_row: usize, extend: bool) {
        self.apply_slot_move(self.caret + 1, 0, extend, bytes_per_row);
    }
    /// Plain Left (HxD): nibble1 -> nibble0 of same byte; nibble0 -> previous
    /// byte nibble0.
    pub fn plain_left(&mut self, bytes_per_row: usize, extend: bool) {
        if self.nibble_pos == 1 {
            self.apply_slot_move(self.caret, 0, extend, bytes_per_row);
        } else {
            self.apply_slot_move(self.caret.saturating_sub(1), 0, extend, bytes_per_row);
        }
    }
    /// Ctrl+Right/Left: move by one nibble slot.
    pub fn ctrl_right(&mut self, bytes_per_row: usize, extend: bool) {
        let s = self.slot() + 1;
        self.set_slot(s, extend, bytes_per_row);
    }
    pub fn ctrl_left(&mut self, bytes_per_row: usize, extend: bool) {
        let s = self.slot() - 1;
        self.set_slot(s, extend, bytes_per_row);
    }
    /// Up/Down by one row, preserving the nibble position.
    pub fn move_vertical(&mut self, down: bool, bytes_per_row: usize, extend: bool) {
        let bpr = bytes_per_row.max(1) as u64;
        let target = if down {
            self.caret + bpr
        } else {
            self.caret.saturating_sub(bpr)
        };
        let pos = self.nibble_pos;
        self.apply_slot_move(target, pos, extend, bytes_per_row);
    }
    pub fn move_home(&mut self, bytes_per_row: usize, extend: bool) {
        let bpr = bytes_per_row.max(1) as u64;
        let row_start = (self.caret / bpr) * bpr;
        self.apply_slot_move(row_start, 0, extend, bytes_per_row);
    }
    /// HxD End: caret moves to *after* the last byte of the row.
    pub fn move_end(&mut self, bytes_per_row: usize, extend: bool) {
        let bpr = bytes_per_row.max(1) as u64;
        let row_start = (self.caret / bpr) * bpr;
        self.apply_slot_move(row_start + bpr, 0, extend, bytes_per_row);
    }
    /// PageUp/PageDown by one visible page, preserving column + nibble.
    pub fn move_page(&mut self, down: bool, bytes_per_row: usize, extend: bool) {
        let bpr = bytes_per_row.max(1) as u64;
        let delta = bpr * self.visible_rows.max(1);
        let target = if down {
            self.caret + delta
        } else {
            self.caret.saturating_sub(delta)
        };
        let pos = self.nibble_pos;
        self.apply_slot_move(target, pos, extend, bytes_per_row);
    }
    pub fn ensure_visible(&mut self, bytes_per_row: usize) {
        let bpr = bytes_per_row.max(1) as u64;
        let row = self.caret / bpr;
        let vis = self.visible_rows.max(1);
        if row < self.scroll_row {
            self.scroll_row = row;
        } else if row >= self.scroll_row + vis {
            self.scroll_row = row + 1 - vis;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmKind {
    Tab(usize),
    All,
    CloseAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    New,
    Open,
    Save,
    SaveAs,
    CloseTab,
    Quit,
    Undo,
    Redo,
    Cut,
    CopyText,
    CopyAs(CopyAsFormat),
    PasteInsert,
    PasteOverwrite,
    SelectAll,
    DeleteSel,
    DeleteByteForward,
    InsertBytes,
    FillSelection,
    FindOpen,
    FindNext,
    FindPrev,
    ReplaceOpen,
    Goto,
    Checksums,
    Statistics,
    ExportIntel,
    ExportSRecord,
    ExportC,
    ImportIntel,
    ImportSRecord,
    SelectBlock,
    Refresh,
    About,
    SaveAll,
    CloseAll,
    SaveSelection,
    SwitchTab(usize),
    OpenRecent(usize),
    CopyOffset,
    SplitOpen,
    ConcatOpen,
    ShredderOpen,
    ImportEtL,
    CompareOpen,
    Print,
    Options,
}

pub struct App {
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub bytes_per_row: usize,
    pub charset: TextCharset,
    pub endian: Endian,
    pub hex_basis: bool,
    pub offset_base: OffsetBase,
    pub adapt_width: bool,
    pub visible_columns: VisibleColumns,
    pub byte_group: usize,
    pub inspector_highlight: Option<(Offset, usize)>,
    pub show_inspector: bool,
    pub untitled_counter: usize,
    pub recent_files: Vec<PathBuf>,
    pub status_message: String,

    // find / replace dialog
    pub find_open: bool,
    pub find_text: String,
    pub replace_text: String,
    pub find_tab: FindTab,
    pub find_case_insensitive: bool,
    pub find_direction: FindDirection,
    pub find_utf16: bool,
    pub find_int_text: String,
    pub find_int_bits: u32,
    pub find_endian: Endian,
    pub find_float_text: String,
    pub find_float_kind: FloatKind,
    pub find_status: String,
    pub replace_open: bool,
    pub replace_prompt: bool,
    pub replace_pending: Option<(Offset, Offset, Vec<u8>)>,

    // file tools dialogs (Tools > File tools)
    pub split_open: bool,
    pub split_src: String,
    pub split_base: String,
    pub split_numbered: bool,
    pub split_preset: usize,
    pub split_custom: String,
    pub split_unit: usize,
    pub concat_open: bool,
    pub concat_files: Vec<PathBuf>,
    pub concat_selected: Option<usize>,
    pub concat_output: String,
    pub shredder_open: bool,
    pub shredder_files: Vec<PathBuf>,
    pub shredder_passes: Vec<WipePass>,
    pub shredder_pass_selected: Option<usize>,
    pub shred_random: bool,
    pub shred_hex: String,
    pub shred_lo: String,
    pub shred_hi: String,
    pub shredder_confirm_open: bool,

    // data comparison (Analysis > Data comparison, Ctrl+K)
    pub compare_open: bool,
    pub compare_src1: String,
    pub compare_src2: String,
    pub compare_vertical: bool,
    pub compare_scope_selected: bool,
    pub compare: Option<CompareState>,
    pub pending_hex_focus: bool,

    // goto dialog
    pub goto_open: bool,
    pub goto_text: String,
    pub goto_base: OffsetBase,
    pub goto_relative: GotoRelative,
    pub goto_error: String,

    // insert-bytes / fill dialog
    pub insert_open: bool,
    pub fill_open: bool,
    pub pattern_text: String,
    pub insert_count_text: String,
    pub pattern_error: String,
    // Fill dialog multi-pass state (HxD: Passes list + per-pass pattern;
    // same WipePass model as the Shredder, persistent across opens)
    pub fill_passes: Vec<WipePass>,
    pub fill_pass_selected: Option<usize>,
    pub fill_random: bool,
    pub fill_hex: String,
    pub fill_lo: String,
    pub fill_hi: String,

    // checksums / statistics (background threads)
    pub checksums_open: bool,
    pub checksum_results: Vec<(String, String)>,
    pub checksum_scope: String,
    pub checksum_rx: Option<Receiver<Result<Vec<(String, String)>, String>>>,
    pub stats_open: bool,
    pub stats_freq: Option<[u64; 256]>,
    pub stats_scope: String,
    pub stats_rx: Option<Receiver<[u64; 256]>>,

    pub about_open: bool,
    pub error_text: Option<String>,
    pub warning_text: Option<String>,
    pub confirm: Option<ConfirmKind>,

    // data inspector editing
    pub inspector_texts: HashMap<String, String>,
    pub inspector_caret: Option<Offset>,
    pub inspector_selected: usize,

    // caret blink (HxD: active caret blinks ~530 ms, ghost caret steady)
    pub caret_blink_on: bool,
    pub blink_last: Option<std::time::Instant>,
    pub blink_state: Option<(usize, Offset, u8, Column, Option<Offset>)>,

    // size-change confirmation (HxD "operation changes the file-size" prompt)
    /// egui id of the hex view widget (so the keyboard guard can tell it
    /// apart from a focused text field).
    pub hexview_id: Option<egui::Id>,

    pub confirm_size_open: bool,
    pub confirm_size_suppress: bool,
    pub confirm_size_dont_ask: bool,
    pub pending_size_op: Option<Box<dyn FnOnce(&mut Tab)>>,

    // select-block dialog (status-bar Block/Length panels)
    pub search_results_open: bool,
    pub search_row: Option<usize>,
    pub search_results: Vec<(Offset, usize)>,
    // Results dock tab: 0 = Checksum, 1 = Search (HxD dock order)
    pub search_dock_tab: usize,
    pub checksum_expected: String,

    pub select_block_open: bool,
    pub block_from: String,
    pub block_to: String,
    pub block_use_length: bool,
    pub block_base: OffsetBase,
    pub block_error: String,

    // Options dialog (Extras > Options, Ctrl+Alt+O) -- live settings
    // mirrored into `settings::Settings` on OK/close.
    pub hex_upper: bool,
    pub create_backup: bool,
    pub open_maximized: bool,
    pub parallel_instances: bool,
    pub config_mode: String,
    pub theme: String,
    pub font_family: String,
    pub font_size: f32,
    pub font_path: String,
    /// Path whose font bytes are already registered with egui (runtime).
    pub font_loaded_path: String,
    /// Memoised family->file resolution for `font_family` (runtime).
    pub font_resolved_path: String,
    pub font_resolved_for: String,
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
    pub options_open: bool,
    pub options_page: usize,
    /// Working copy edited by the Options dialog; applied on OK.
    pub options_draft: Option<crate::settings::Settings>,

    // Editor/inspector context menus (HxD right-click menus): painted as
    // foreground Areas by hexview.rs / the inspector panel; item clicks
    // land in `ctx_menu_action`, consumed in update().
    pub ctx_menu_open: bool,
    pub ctx_menu_pos: egui::Pos2,
    pub ctx_menu_rect: egui::Rect,
    pub ctx_menu_state: CtxMenuState,
    pub ctx_menu_action: Option<Action>,
    pub ctx_menu_highlight: Option<usize>,
    pub insp_ctx_open: bool,
    pub insp_ctx_pos: egui::Pos2,
    pub insp_ctx_rect: egui::Rect,
    /// Screen position of the active caret (updated while painting);
    /// Shift+F10 opens the context menu there.
    pub caret_screen_pos: Option<egui::Pos2>,
    /// Last frame's OS-window focus state (refocus editor on regain).
    pub viewport_was_focused: bool,

    styled: bool,
    /// Theme string last applied via `ctx.set_visuals` (runtime).
    applied_theme: String,
}

impl App {
    pub fn new(initial_files: Vec<PathBuf>) -> Self {
        let saved = crate::settings::load_settings(&crate::settings::settings_path());
        let mut app = Self {
            tabs: Vec::new(),
            active: 0,
            bytes_per_row: saved.bytes_per_row,
            charset: saved.charset,
            endian: Endian::Little,
            hex_basis: false,
            offset_base: saved.offset_base,
            adapt_width: saved.adapt_width,
            visible_columns: saved.visible_columns,
            byte_group: saved.byte_group,
            inspector_highlight: None,
            show_inspector: saved.show_inspector,
            untitled_counter: 1,
            recent_files: saved.recent_files,
            status_message: String::new(),
            find_open: false,
            find_text: String::new(),
            replace_text: String::new(),
            find_tab: FindTab::Text,
            find_case_insensitive: true,
            find_direction: FindDirection::Forward,
            find_utf16: false,
            find_int_text: String::new(),
            find_int_bits: 0,
            find_endian: Endian::Little,
            find_float_text: String::new(),
            find_float_kind: FloatKind::F32,
            find_status: String::new(),
            replace_open: false,
            replace_prompt: false,
            replace_pending: None,
            split_open: false,
            split_src: String::new(),
            split_base: String::new(),
            split_numbered: true,
            split_preset: 0,
            split_custom: "1".into(),
            split_unit: 1,
            concat_open: false,
            concat_files: Vec::new(),
            concat_selected: None,
            concat_output: String::new(),
            shredder_open: false,
            shredder_files: Vec::new(),
            shredder_passes: vec![WipePass::Hex(vec![0])],
            shredder_pass_selected: Some(0),
            shred_random: false,
            shred_hex: "00".into(),
            shred_lo: "0".into(),
            shred_hi: "255".into(),
            shredder_confirm_open: false,
            compare_open: false,
            compare_src1: String::new(),
            compare_src2: String::new(),
            compare_vertical: true,
            compare_scope_selected: false,
            compare: None,
            pending_hex_focus: false,
            goto_open: false,
            goto_text: String::new(),
            goto_base: OffsetBase::Hex,
            goto_relative: GotoRelative::Begin,
            goto_error: String::new(),
            insert_open: false,
            fill_open: false,
            pattern_text: "00".into(),
            insert_count_text: "256".into(),
            pattern_error: String::new(),
            fill_passes: vec![WipePass::Hex(vec![0])],
            fill_pass_selected: Some(0),
            fill_random: false,
            fill_hex: "00".into(),
            fill_lo: "0".into(),
            fill_hi: "255".into(),
            checksums_open: false,
            checksum_results: Vec::new(),
            checksum_scope: String::new(),
            checksum_rx: None,
            stats_open: false,
            stats_freq: None,
            stats_scope: String::new(),
            stats_rx: None,
            about_open: false,
            error_text: None,
            warning_text: None,
            confirm: None,
            inspector_texts: HashMap::new(),
            inspector_caret: None,
            inspector_selected: 0,
            caret_blink_on: true,
            blink_last: None,
            blink_state: None,
            hexview_id: None,
            confirm_size_open: false,
            confirm_size_suppress: !saved.ask_on_size_change,
            confirm_size_dont_ask: false,
            pending_size_op: None,
            search_results_open: false,
            search_row: None,
            search_results: Vec::new(),
            search_dock_tab: 1,
            checksum_expected: String::new(),
            select_block_open: false,
            block_from: String::new(),
            block_to: String::new(),
            block_use_length: false,
            block_base: OffsetBase::Hex,
            block_error: String::new(),
            hex_upper: saved.hex_upper,
            create_backup: saved.create_backup,
            open_maximized: saved.open_maximized,
            parallel_instances: saved.parallel_instances,
            config_mode: saved.config_mode.clone(),
            theme: saved.theme.clone(),
            font_family: saved.font_family.clone(),
            font_size: saved.font_size,
            font_path: saved.font_path.clone(),
            font_loaded_path: String::new(),
            font_resolved_path: String::new(),
            font_resolved_for: String::new(),
            fmt_offset_fg: saved.fmt_offset_fg,
            fmt_data_fg: saved.fmt_data_fg,
            fmt_data_odd_fg: saved.fmt_data_odd_fg,
            fmt_modified_fg: saved.fmt_modified_fg,
            fmt_sel_bg: saved.fmt_sel_bg,
            fmt_sel_fg: saved.fmt_sel_fg,
            fmt_offset_bold: saved.fmt_offset_bold,
            fmt_data_bold: saved.fmt_data_bold,
            fmt_data_odd_bold: saved.fmt_data_odd_bold,
            fmt_modified_bold: saved.fmt_modified_bold,
            inspector_hidden: saved.inspector_hidden.clone(),
            inspector_order: saved.inspector_order.clone(),
            inspector_renames: saved.inspector_renames.clone(),
            export_intel_bpl: saved.export_intel_bpl,
            export_srecord_bpl: saved.export_srecord_bpl,
            export_src_chars_mode: saved.export_src_chars_mode,
            export_src_chars: saved.export_src_chars,
            export_src_bytes: saved.export_src_bytes,
            options_open: false,
            options_page: 0,
            options_draft: None,
            ctx_menu_open: false,
            ctx_menu_pos: egui::Pos2::ZERO,
            ctx_menu_rect: egui::Rect::ZERO,
            ctx_menu_state: CtxMenuState::default(),
            ctx_menu_action: None,
            ctx_menu_highlight: None,
            insp_ctx_open: false,
            insp_ctx_pos: egui::Pos2::ZERO,
            insp_ctx_rect: egui::Rect::ZERO,
            caret_screen_pos: None,
            viewport_was_focused: false,
            styled: false,
            applied_theme: String::new(),
        };
        for p in &initial_files {
            app.open_path(p.clone(), None);
        }
        if app.tabs.is_empty() {
            app.new_tab(HexDocument::new_empty(), None);
        }
        app
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }
    pub fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    fn new_tab(&mut self, doc: HexDocument, title_override: Option<String>) {
        let mut tab = Tab::new(doc);
        if title_override.is_none() && tab.doc.path().is_none() {
            tab.title_override = Some(format!("Untitled-{}", self.untitled_counter));
        } else {
            tab.title_override = title_override;
        }
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
    }

    fn open_path(&mut self, path: PathBuf, title_override: Option<String>) {
        // already open? just activate it
        if title_override.is_none() {
            if let Some(i) = self.tabs.iter().position(|t| t.doc.path() == Some(path.as_path())) {
                self.active = i;
                return;
            }
        }
        match HexDocument::open_path(&path) {
            Ok(doc) => {
                self.recent_files.retain(|p| p != &path);
                self.recent_files.insert(0, path.clone());
                self.recent_files.truncate(10);
                self.new_tab(doc, title_override);
            }
            Err(e) => {
                self.error_text = Some(format!("Cannot open {}:\n{e}", path.display()));
            }
        }
    }

    fn open_file_dialog(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Open file")
            .add_filter("All files", &["*"])
            .pick_file();
        if let Some(p) = picked {
            self.open_path(p, None);
        }
    }

    fn save_active(&mut self) -> bool {
        let do_backup = self.create_backup;
        let Some(tab) = self.active_tab_mut() else { return false };
        if tab.doc.path().is_none() {
            return self.save_as_active();
        }
        if do_backup {
            if let Some(p) = tab.doc.path().map(|p| p.to_path_buf()) {
                backup_file(&p);
            }
        }
        match tab.doc.save() {
            Ok(()) => {
                self.status_message = "Saved".into();
                true
            }
            Err(e) => {
                self.error_text = Some(format!("Cannot save:\n{e}"));
                false
            }
        }
    }

    fn save_as_active(&mut self) -> bool {
        let current_name = self
            .active_tab()
            .and_then(|t| t.doc.path().map(|p| p.to_path_buf()));
        let dialog = rfd::FileDialog::new().set_title("Save as");
        let dialog = match &current_name {
            Some(p) => dialog.set_file_name(&*p.to_string_lossy()),
            None => dialog.set_file_name("untitled.bin"),
        };
        let Some(path) = dialog.save_file() else { return false };
        if self.create_backup {
            backup_file(&path);
        }
        let Some(tab) = self.active_tab_mut() else { return false };
        match tab.doc.save_as(&path) {
            Ok(()) => {
                tab.title_override = None;
                self.status_message = format!("Saved as {}", path.display());
                self.recent_files.retain(|p| p != &path);
                self.recent_files.insert(0, path);
                true
            }
            Err(e) => {
                self.error_text = Some(format!("Cannot save:\n{e}"));
                false
            }
        }
    }

    fn request_close_tab(&mut self, idx: usize) {
        if let Some(tab) = self.tabs.get(idx) {
            if tab.doc.is_modified() {
                self.confirm = Some(ConfirmKind::Tab(idx));
                return;
            }
        }
        self.close_tab_now(idx);
    }

    fn close_tab_now(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        // keep compare indices pointing at the same documents
        let mut cmp_action = 0u8; // 1 = clear, 2 = shift indexes
        if let Some(cmp) = &self.compare {
            if idx == cmp.a || idx == cmp.b {
                cmp_action = 1;
            } else if idx < cmp.a || idx < cmp.b {
                cmp_action = 2;
            }
        }
        if cmp_action == 1 {
            self.compare = None;
        } else if cmp_action == 2 {
            if let Some(cmp) = &mut self.compare {
                if idx < cmp.a {
                    cmp.a -= 1;
                }
                if idx < cmp.b {
                    cmp.b -= 1;
                }
            }
        }
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            self.untitled_counter += 1;
            let doc = HexDocument::new_empty();
            self.tabs.push(Tab::new(doc));
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
    }

    /// Save every modified tab (untitled ones go through Save As, like the
    /// quit-confirmation loop). Returns false on the first failure.
    fn save_all_tabs(&mut self) -> bool {
        let mut all = true;
        for i in 0..self.tabs.len() {
            if self.tabs[i].doc.is_modified() {
                let prev = self.active;
                self.active = i;
                if !self.save_active() {
                    all = false;
                }
                self.active = prev;
            }
        }
        all
    }

    fn request_close_all(&mut self) {
        if self.tabs.iter().any(|t| t.doc.is_modified()) {
            self.confirm = Some(ConfirmKind::CloseAll);
        } else {
            self.close_all_now();
        }
    }

    fn close_all_now(&mut self) {
        self.tabs.clear();
        self.active = 0;
        self.untitled_counter += 1;
        self.new_tab(HexDocument::new_empty(), None);
    }

    /// Print the document (or selection) as an Editor-view hex dump via
    /// the system print dialog (Windows/GDI; see print.rs).
    fn print_active(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        let sel = tab.selection_range();
        let len = tab.doc.len();
        if len > 64 * 1024 * 1024 && sel.is_none() {
            self.error_text = Some("Document too large to print (64 MiB limit for whole-document printing).".into());
            return;
        }
        let title = tab
            .doc
            .path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| tab.title());
        let make_lines = |doc: &HexDocument, s: Offset, e: Offset, bpr: usize, charset: TextCharset| -> Vec<String> {
            let data = doc.read_range(s, e - s).unwrap_or_default();
            let text = format_copy_as(CopyAsFormat::EditorView, &data, s, "", "", bpr, charset);
            let mut lines: Vec<String> = text.split("\r\n").map(String::from).collect();
            while lines.last().map(|l| l.is_empty()).unwrap_or(false) {
                lines.pop();
            }
            lines
        };
        let lines = make_lines(&tab.doc, 0, len, self.bytes_per_row, self.charset);
        let selection_lines = sel.map(|(s, e)| make_lines(&tab.doc, s, e, self.bytes_per_row, self.charset));
        let job = crate::print::PrintJob {
            title,
            lines,
            selection_lines,
        };
        match crate::print::run_print(&job) {
            Ok(()) => self.status_message = "Printed".into(),
            Err(e) => {
                if e == "print cancelled" {
                    self.status_message = "Print cancelled".into();
                } else {
                    self.error_text = Some(format!("Print failed:\n{e}"));
                }
            }
        }
    }

    /// Save just the selected bytes to a new file (HxD: Save selection).
    fn save_selection(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        let Some((s, e)) = tab.selection_range() else {
            self.status_message = "No selection to save".into();
            return;
        };
        let data = tab.doc.read_range(s, e - s).unwrap_or_default();
        let stem = tab
            .doc
            .path()
            .and_then(|p| p.file_stem())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".into());
        let Some(path) = rfd::FileDialog::new()
            .set_title("Save selection")
            .set_file_name(format!("{stem}-selection.bin"))
            .save_file()
        else {
            return;
        };
        match std::fs::write(&path, &data) {
            Ok(()) => self.status_message = format!("Saved selection to {}", path.display()),
            Err(e) => self.error_text = Some(format!("Cannot save selection:\n{e}")),
        }
    }

    /// Copy the selection (or the caret byte) in a Copy-as format.
    fn copy_selection_as(&mut self, ctx: &egui::Context, fmt: CopyAsFormat) {
        let Some(tab) = self.active_tab() else { return };
        let (s, e) = match tab.selection_range() {
            Some(r) => r,
            None => (tab.caret, (tab.caret + 1).min(tab.doc.len())),
        };
        if s >= e {
            return;
        }
        let data = tab.doc.read_range(s, e - s).unwrap_or_default();
        let title = tab
            .doc
            .path()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| tab.title());
        let text = format_copy_as(fmt, &data, s, &title, &local_stamp_now(), self.bytes_per_row, self.charset);
        ctx.copy_text(text.clone());
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let _ = cb.set_text(text);
        }
        self.status_message = format!("Copied {} byte(s)", e - s);
    }

    /// Alt+Ins / Edit > Copy offset: caret offset in the current base.
    fn copy_caret_offset(&mut self, ctx: &egui::Context) {
        if let Some(t) = self.active_tab() {
            let s = fmt_offset_h(t.caret, self.offset_base, self.hex_upper);
            ctx.copy_text(s.clone());
            if let Ok(mut cb) = arboard::Clipboard::new() {
                let _ = cb.set_text(s);
            }
        }
    }

    // -- editing helpers ---------------------------------------------------

    /// HxD asks before any operation that changes the file size
    /// ("This operation changes the file-size. Do you want to proceed?")
    /// unless the user ticked "Do not ask this question again".
    /// Returns true if `op` was applied immediately.
    fn confirm_size(&mut self, op: Box<dyn FnOnce(&mut Tab)>) -> bool {
        if self.confirm_size_suppress {
            if let Some(tab) = self.active_tab_mut() {
                op(tab);
            }
            true
        } else {
            self.pending_size_op = Some(op);
            self.confirm_size_open = true;
            self.confirm_size_dont_ask = false;
            false
        }
    }

    fn current_settings(&self) -> crate::settings::Settings {
        crate::settings::Settings {
            ask_on_size_change: !self.confirm_size_suppress,
            offset_base: self.offset_base,
            bytes_per_row: self.bytes_per_row,
            charset: self.charset,
            show_inspector: self.show_inspector,
            adapt_width: self.adapt_width,
            visible_columns: self.visible_columns,
            byte_group: self.byte_group,
            recent_files: self.recent_files.clone(),
            hex_upper: self.hex_upper,
            create_backup: self.create_backup,
            open_maximized: self.open_maximized,
            parallel_instances: self.parallel_instances,
            config_mode: self.config_mode.clone(),
            theme: self.theme.clone(),
            font_family: self.font_family.clone(),
            font_size: self.font_size,
            font_path: self.font_path.clone(),
            fmt_offset_fg: self.fmt_offset_fg,
            fmt_data_fg: self.fmt_data_fg,
            fmt_data_odd_fg: self.fmt_data_odd_fg,
            fmt_modified_fg: self.fmt_modified_fg,
            fmt_sel_bg: self.fmt_sel_bg,
            fmt_sel_fg: self.fmt_sel_fg,
            fmt_offset_bold: self.fmt_offset_bold,
            fmt_data_bold: self.fmt_data_bold,
            fmt_data_odd_bold: self.fmt_data_odd_bold,
            fmt_modified_bold: self.fmt_modified_bold,
            inspector_hidden: self.inspector_hidden.clone(),
            inspector_order: self.inspector_order.clone(),
            inspector_renames: self.inspector_renames.clone(),
            export_intel_bpl: self.export_intel_bpl,
            export_srecord_bpl: self.export_srecord_bpl,
            export_src_chars_mode: self.export_src_chars_mode,
            export_src_chars: self.export_src_chars,
            export_src_bytes: self.export_src_bytes,
        }
    }

    /// Push a settings set (Options OK) into the live app state.
    fn apply_settings(&mut self, s: &crate::settings::Settings) {
        self.confirm_size_suppress = !s.ask_on_size_change;
        self.offset_base = s.offset_base;
        self.bytes_per_row = s.bytes_per_row.clamp(1, 4096);
        self.charset = s.charset;
        self.show_inspector = s.show_inspector;
        self.adapt_width = s.adapt_width;
        self.visible_columns = s.visible_columns;
        self.byte_group = s.byte_group;
        self.hex_upper = s.hex_upper;
        self.create_backup = s.create_backup;
        self.open_maximized = s.open_maximized;
        self.parallel_instances = s.parallel_instances;
        self.config_mode = s.config_mode.clone();
        self.theme = s.theme.clone();
        self.font_family = s.font_family.clone();
        self.font_size = s.font_size;
        self.font_path = s.font_path.clone();
        self.fmt_offset_fg = s.fmt_offset_fg;
        self.fmt_data_fg = s.fmt_data_fg;
        self.fmt_data_odd_fg = s.fmt_data_odd_fg;
        self.fmt_modified_fg = s.fmt_modified_fg;
        self.fmt_sel_bg = s.fmt_sel_bg;
        self.fmt_sel_fg = s.fmt_sel_fg;
        self.fmt_offset_bold = s.fmt_offset_bold;
        self.fmt_data_bold = s.fmt_data_bold;
        self.fmt_data_odd_bold = s.fmt_data_odd_bold;
        self.fmt_modified_bold = s.fmt_modified_bold;
        self.inspector_hidden = s.inspector_hidden.clone();
        self.inspector_order = s.inspector_order.clone();
        self.inspector_renames = s.inspector_renames.clone();
        self.export_intel_bpl = s.export_intel_bpl.clamp(1, 255);
        self.export_srecord_bpl = s.export_srecord_bpl.clamp(1, 250);
        self.export_src_chars_mode = s.export_src_chars_mode;
        self.export_src_chars = s.export_src_chars.max(1);
        self.export_src_bytes = s.export_src_bytes.max(1);
        self.inspector_selected = 0;
        self.inspector_texts.clear();
    }

    /// Effective custom-font file: the picked file, else the system
    /// font resolved from the configured family name (memoised).
    fn effective_font_path(&mut self) -> String {
        if !self.font_path.is_empty() {
            return self.font_path.clone();
        }
        if self.font_resolved_for != self.font_family {
            self.font_resolved_for = self.font_family.clone();
            self.font_resolved_path = font_file_name_for_family(&self.font_family)
                .and_then(|_file| {
                    #[cfg(windows)]
                    {
                        let windir =
                            std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
                        let p = std::path::PathBuf::from(windir).join("Fonts").join(_file);
                        if p.is_file() {
                            return Some(p.display().to_string());
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        if let Some(p) = find_system_font(_file) {
                            return Some(p.display().to_string());
                        }
                    }
                    None
                })
                .unwrap_or_default();
        }
        self.font_resolved_path.clone()
    }

    /// Editor font: configured size (0 = default 15) and family. A custom
    /// TTF/OTF from Options > Format is registered as "hhd-custom" by
    /// `ensure_custom_font`; without one we fall back to egui monospace.
    pub fn mono_font(&self) -> egui::FontId {
        let size = if self.font_size > 0.0 { self.font_size } else { 15.0 };
        let eff = if !self.font_path.is_empty() {
            self.font_path.as_str()
        } else {
            self.font_resolved_path.as_str()
        };
        if !eff.is_empty() && self.font_loaded_path == eff {
            egui::FontId::new(size, egui::FontFamily::Name("hhd-custom".into()))
        } else {
            egui::FontId::monospace(size)
        }
    }

    /// Register the configured custom font file with egui (once per path).
    fn ensure_custom_font(&mut self, ctx: &egui::Context) {
        let path = self.effective_font_path();
        if path.is_empty() || path == self.font_loaded_path {
            return;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            self.font_loaded_path = path;
            return;
        };
        // egui 0.31 has no fonts_mut; set_fonts replaces the definitions
        // wholesale, so start from the defaults and add our font.
        let mut defs = egui::FontDefinitions::default();
        install_symbol_fallback(&mut defs);
        defs.font_data.insert(
            "hhd-custom".into(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        defs.families
            .insert(egui::FontFamily::Name("hhd-custom".into()), vec!["hhd-custom".into()]);
        ctx.set_fonts(defs);
        self.font_loaded_path = path;
    }

    fn save_settings(&self) {
        let _ = crate::settings::save_settings_to(
            &crate::settings::settings_path(),
            &self.current_settings(),
        );
    }

    /// Open the editor context menu at `pos` (screen coords). HxD:
    /// right-click never moves the caret or collapses the selection;
    /// `click_inside` is whether the click landed in the selection
    /// (keyboard-open passes `has_selection`).
    pub fn open_ctx_menu(&mut self, pos: egui::Pos2, click_inside: bool) {
        let (can_undo, has_sel, nibble_pos) = match self.active_tab() {
            Some(t) => (t.doc.can_undo(), t.selection_range().is_some(), t.nibble_pos),
            None => (false, false, 0),
        };
        self.ctx_menu_state = ctx_menu_state(
            can_undo,
            has_sel,
            click_inside,
            nibble_pos,
            clipboard_has_text(),
        );
        self.ctx_menu_pos = pos;
        self.ctx_menu_open = true;
        self.ctx_menu_highlight = None;
        self.insp_ctx_open = false;
    }

    /// Open Extras > Options with a draft copy; OK applies + persists,
    /// Cancel (or closing the window) discards the draft.
    fn open_options(&mut self) {
        if self.options_draft.is_none() {
            self.options_draft = Some(self.current_settings());
        }
        self.options_open = true;
    }

    fn apply_pending_size(&mut self) {
        if self.confirm_size_dont_ask {
            self.confirm_size_suppress = true;
            self.save_settings();
        }
        if let Some(op) = self.pending_size_op.take() {
            if let Some(tab) = self.active_tab_mut() {
                op(tab);
            }
        }
        self.confirm_size_open = false;
    }

    fn cancel_pending_size(&mut self) {
        self.pending_size_op = None;
        self.confirm_size_open = false;
        // Commit any already-applied part of the pending edit (e.g. the
        // selection deletion that preceded a cancelled insert-digit) as
        // its own undo step.
        if let Some(tab) = self.active_tab_mut() {
            tab.close_nibble_group();
            tab.doc.clear_edit_hint();
        }
    }

    /// Delete `[start, start+len)` after the size-change confirmation.
    fn request_delete(&mut self, start: Offset, len: u64, caret_after: Offset) {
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
        self.confirm_size(op);
        let bpr = self.bytes_per_row;
        if let Some(t) = self.active_tab_mut() {
            t.ensure_visible(bpr);
        }
    }

    fn delete_selection(&mut self) -> bool {
        let sel = self.active_tab().and_then(|t| t.selection_range());
        match sel {
            Some((s, e)) => {
                self.request_delete(s, e - s, s);
                true
            }
            None => false,
        }
    }

    /// Backspace/Delete without a selection delete one byte before/at
    /// the caret -- but only at a byte boundary: HxD ignores both keys
    /// while the caret sits between the nibbles of a byte.
    fn delete_byte_fallback(&mut self, forward: bool) {
        let Some(t) = self.active_tab() else { return };
        if t.nibble_pos != 0 {
            return;
        }
        let (caret, len) = (t.caret, t.doc.len());
        if forward {
            if caret < len {
                self.request_delete(caret, 1, caret);
            }
        } else if caret > 0 {
            self.request_delete(caret - 1, 1, caret - 1);
        }
    }

    fn type_byte(&mut self, byte: u8) {
        let (caret, insert_mode, sel, len) = match self.active_tab() {
            Some(t) => (t.caret, t.insert_mode, t.selection_range(), t.doc.len()),
            None => return,
        };
        if insert_mode || caret >= len {
            // Inserting a byte changes the file size: HxD confirmation.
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
            self.confirm_size(op);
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
        let bpr = self.bytes_per_row;
        if let Some(t) = self.active_tab_mut() {
            t.ensure_visible(bpr);
        }
    }

    /// HxD nibble-caret hex typing (probed in the real HxD):
    /// - digit at nibble 0 replaces the high nibble (low preserved) and
    ///   moves the caret between the nibbles; the byte is written at once.
    /// - digit at nibble 1 replaces the low nibble and advances a byte.
    /// - in Insert mode (or at EOF) a nibble-0 digit inserts a new byte
    ///   (high nibble = digit, low = 0) after the size-change confirmation.
    /// - typing over a selection deletes it first, grouped with that digit.
    /// Each nibble is its own undo step (probed: `FF` -> one Ctrl+Z -> `F1`,
    /// caret back inside the pair); only the selection deletion shares the
    /// first digit's step.
    fn type_hex_digit(&mut self, d: u8) {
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
            self.confirm_size(op);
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
        let bpr = self.bytes_per_row;
        if let Some(t) = self.active_tab_mut() {
            t.ensure_visible(bpr);
        }
    }

    fn copy_selection(&mut self, ctx: &egui::Context, as_hex_dump: bool) {
        let Some(tab) = self.active_tab() else { return };
        // HxD: copy acts on the selection only -- with no selection the
        // clipboard is left untouched (the caret byte is NOT copied).
        let Some((s, e)) = tab.selection_range() else { return };
        if s >= e {
            return;
        }
        let data = tab.doc.read_range(s, e - s).unwrap_or_default();
        // HxD: copy format follows the active column -- hex column
        // copies `11 22 33 FF`, text column copies the decoded text.
        let text = if as_hex_dump {
            format_hex_dump(&data, s, self.bytes_per_row)
        } else if tab.column == Column::Hex {
            format_copy_hex(&data, self.hex_upper)
        } else {
            format_copy_text(&data, self.charset)
        };
        // HxD text-copy NUL filtering: NUL chars in the copied text are
        // replaced by U+FFFD on the system clipboard, with a warning.
        let warn_nul = !as_hex_dump
            && tab.column == Column::Text
            && data.contains(&0)
            && text.contains('\0');
        let clip_text = if warn_nul {
            text.replace('\0', "\u{FFFD}")
        } else {
            text
        };
        ctx.copy_text(clip_text.clone());
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let _ = cb.set_text(clip_text);
        }
        if warn_nul {
            self.warning_text = Some(
                "The text copied to the clipboard was filtered. It contained null \
                 characters (00h), which are interpreted in Windows' clipboard as \
                 text termination, and therefore they were replaced by \u{FFFD}.\n\n\
                 This limitation only affects exchange with other applications, \
                 internally HxD uses its own clipboard that never filters."
                    .into(),
            );
        }
        self.status_message = format!("Copied {} byte(s)", e - s);
    }

    fn paste(&mut self, insert_mode: bool) {
        let text = match arboard::Clipboard::new().and_then(|mut cb| cb.get_text()) {
            Ok(t) if !t.is_empty() => t,
            _ => {
                self.status_message = "Clipboard contains no text".into();
                return;
            }
        };
        let charset = self.charset;
        let (column, sel, caret) = match self.active_tab() {
            Some(t) => (t.column, t.selection_range(), t.caret),
            None => return,
        };
        let data: Vec<u8> = if column == Column::Text {
            text.chars()
                .filter_map(|c| encode_char(c, charset).or(Some(0)))
                .collect()
        } else {
            let mut v = parse_hex_dump(&text);
            if v.is_empty() {
                if let Ok(v2) = parse_hex_pattern(text.trim()) {
                    v = v2;
                }
            }
            if v.is_empty() {
                // HxD: plain text pasted from the hex column is an error
                // dialog (verbatim wording probed live).
                self.error_text = Some(
                    "Pasting is not possible, as the text in the clipboard contains \
                     invalid hex-values.\n\n\
                     If you want to paste text, move to the text-column."
                        .into(),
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
        // anything that changes the file size goes through the HxD prompt
        let gated = insert_mode
            || sel.is_some()
            || start + data_len > doc_len;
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
                // Paste-overwrite: replace existing bytes; grows the
                // document at EOF if the pasted data runs past the end.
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
            self.confirm_size(Box::new(apply));
        } else if let Some(tab) = self.active_tab_mut() {
            apply(tab);
        }
        let bpr = self.bytes_per_row;
        if let Some(t) = self.active_tab_mut() {
            t.ensure_visible(bpr);
        }
    }

    // -- find / replace ----------------------------------------------------

    fn find_display_text(&self) -> &str {
        match self.find_tab {
            FindTab::Text | FindTab::Hex => &self.find_text,
            FindTab::Integer => &self.find_int_text,
            FindTab::Float => &self.find_float_text,
        }
    }

    /// Search byte patterns for the active tab (one pattern, except
    /// Integer "(any)" which yields one per width).
    fn find_patterns(&self) -> Result<Vec<Vec<u8>>, String> {
        match self.find_tab {
            FindTab::Text => {
                let t = self.find_text.trim();
                if t.is_empty() {
                    return Err("Enter a search pattern first".into());
                }
                if self.find_utf16 {
                    let mut out = Vec::new();
                    for u in t.encode_utf16() {
                        out.extend_from_slice(&u.to_le_bytes());
                    }
                    return Ok(vec![out]);
                }
                if self.find_case_insensitive || t.is_ascii() {
                    // ASCII text encodes identically in every supported charset
                    Ok(vec![t.bytes().collect()])
                } else {
                    let charset = self.charset;
                    let mut out = Vec::new();
                    for c in t.chars() {
                        match encode_char(c, charset) {
                            Some(b) => out.push(b),
                            None => return Err(format!("character {c:?} cannot be searched in this encoding")),
                        }
                    }
                    Ok(vec![out])
                }
            }
            FindTab::Hex => {
                let t = self.find_text.trim();
                if t.is_empty() {
                    return Err("Enter a search pattern first".into());
                }
                Ok(vec![parse_hex_pattern(t)?])
            }
            FindTab::Integer => {
                let bits = if self.find_int_bits == 0 { None } else { Some(self.find_int_bits) };
                encode_int_patterns(self.find_int_text.trim(), bits, self.find_endian)
            }
            FindTab::Float => Ok(vec![encode_float_pattern(
                self.find_float_kind,
                &self.find_float_text,
                self.find_endian,
            )?]),
        }
    }

    /// Replacement bytes for a match of `sel_len` bytes (integer widths
    /// follow the matched width).
    fn replacement_bytes_for(&self, sel_len: usize) -> Result<Vec<u8>, String> {
        match self.find_tab {
            FindTab::Hex => {
                let t = self.replace_text.trim_end_matches(['\r', '\n']);
                if t.trim().is_empty() {
                    Ok(Vec::new())
                } else {
                    parse_hex_pattern(t)
                }
            }
            FindTab::Text => {
                let t = self.replace_text.trim_end_matches(['\r', '\n']);
                if self.find_utf16 {
                    let mut out = Vec::new();
                    for u in t.encode_utf16() {
                        out.extend_from_slice(&u.to_le_bytes());
                    }
                    Ok(out)
                } else {
                    Ok(t.bytes().collect())
                }
            }
            FindTab::Integer => {
                let bits = sel_len as u32 * 8;
                if ![8, 16, 24, 32, 64].contains(&bits) {
                    return Err("selection size does not match an integer width".into());
                }
                let pats = encode_int_patterns(self.replace_text.trim(), Some(bits), self.find_endian)?;
                Ok(pats.into_iter().next().unwrap_or_default())
            }
            FindTab::Float => encode_float_pattern(self.find_float_kind, &self.replace_text, self.find_endian),
        }
    }

    /// First hit of any pattern at or after `from` (forward), or the last
    /// hit at or before `limit` (backward) / first from 0 (All).
    fn search_hit(
        &self,
        tab: &Tab,
        pats: &[Vec<u8>],
        ci: bool,
        dir: FindDirection,
        inclusive: bool,
    ) -> Option<(Offset, usize)> {
        let doc = &tab.doc;
        let first_from = |from: Offset| -> Option<(Offset, usize)> {
            pats.iter()
                .filter_map(|p| {
                    find_all_from(doc, p, from, ci, Some(1))
                        .ok()
                        .and_then(|mut h| h.pop())
                        .map(|h| (h, p.len()))
                })
                .min_by_key(|&(h, _)| h)
        };
        match dir {
            FindDirection::All => first_from(0),
            FindDirection::Forward => {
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
                        Some((h, _)) if h == tab.caret && tab.selection_range().is_none() && start > 0 => {
                            first_from(h + 1)
                        }
                        other => other,
                    }
                })
            }
            FindDirection::Backward => {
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
                    .filter_map(|p| {
                        find_all_from(doc, p, 0, ci, None)
                            .ok()
                            .and_then(|all| all.into_iter().rev().next().map(|h| (h, p.len())))
                    })
                    .max_by_key(|&(h, _)| h)
            }
        }
    }

    fn finish_find(&mut self, found: Option<(Offset, usize)>) -> bool {
        match found {
            Some((hit, len)) => {
                let bpr = self.bytes_per_row;
                if let Some(tab) = self.active_tab_mut() {
                    tab.select_range(hit, hit + len as u64);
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

    fn do_find(&mut self, forward: bool, inclusive_prompt: bool) {
        let pats = match self.find_patterns() {
            Ok(p) => p,
            Err(e) => {
                self.find_status = e;
                return;
            }
        };
        let ci = self.find_case_insensitive && self.find_tab == FindTab::Text;
        let dir = if forward { FindDirection::Forward } else { FindDirection::Backward };
        let found = {
            let Some(tab) = self.active_tab() else { return };
            self.search_hit(tab, &pats, ci, dir, inclusive_prompt)
        };
        self.finish_find(found);
    }

    /// Find honoring the dialog's direction radios (All = from doc start).
    /// Returns true when a hit was selected; on failure also raises the
    /// HxD-style info popup (`Can't find "…".`).
    fn do_find_direction(&mut self) -> bool {
        let pats = match self.find_patterns() {
            Ok(p) => p,
            Err(e) => {
                self.find_status = e;
                return false;
            }
        };
        let ci = self.find_case_insensitive && self.find_tab == FindTab::Text;
        let dir = self.find_direction;
        let found = {
            let Some(tab) = self.active_tab() else { return false };
            self.search_hit(tab, &pats, ci, dir, true)
        };
        let ok = self.finish_find(found);
        if !ok {
            let disp = self.find_display_text().to_string();
            self.error_text = Some(format!("Can't find \"{disp}\"."));
        }
        ok
    }

    /// HxD "Search all": collect every hit, open the results dock, and
    /// leave the caret on the last hit.
    fn do_search_all(&mut self) {
        let pats = match self.find_patterns() {
            Ok(p) => p,
            Err(e) => {
                self.find_status = e;
                return;
            }
        };
        let ci = self.find_case_insensitive && self.find_tab == FindTab::Text;
        let bpr = self.bytes_per_row;
        let mut hits: Vec<(Offset, usize)> = Vec::new();
        if let Some(tab) = self.active_tab() {
            for p in &pats {
                if let Ok(all) = find_all_from(&tab.doc, p, 0, ci, None) {
                    hits.extend(all.into_iter().map(|h| (h, p.len())));
                }
            }
        }
        hits.sort();
        hits.dedup();
        self.search_results = hits.clone();
        self.search_row = None;
        self.search_results_open = true;
        self.search_dock_tab = 1;
        if let Some(&(h, l)) = hits.last() {
            if let Some(tab) = self.active_tab_mut() {
                tab.select_range(h, h + l as u64);
                tab.ensure_visible(bpr);
            }
        }
        self.find_status = if hits.is_empty() {
            format!("Can't find \"{}\"", self.find_display_text())
        } else {
            format!("{} hit(s)", hits.len())
        };
    }

    fn open_compare_dialog(&mut self) {
        if let Some(p) = self.active_tab().and_then(|t| t.doc.path()) {
            self.compare_src1 = p.display().to_string();
        }
        if self.compare_src2.is_empty() {
            if let Some(t) = self
                .tabs
                .iter()
                .enumerate()
                .find(|(i, t)| *i != self.active && t.doc.path().is_some())
            {
                self.compare_src2 = t.1.doc.path().unwrap().display().to_string();
            }
        }
        self.compare_open = true;
    }

    fn find_or_open_tab(&mut self, path: &std::path::Path) -> Option<usize> {
        if let Some(i) = self.tabs.iter().position(|t| t.doc.path() == Some(path)) {
            return Some(i);
        }
        self.open_path(path.to_path_buf(), None);
        self.tabs.iter().position(|t| t.doc.path() == Some(path))
    }

    fn start_compare(&mut self) {
        let p1 = PathBuf::from(&self.compare_src1);
        let p2 = PathBuf::from(&self.compare_src2);
        let Some(a) = self.find_or_open_tab(&p1) else { return };
        let Some(b) = self.find_or_open_tab(&p2) else { return };
        let scope = if self.compare_scope_selected {
            self.tabs[a].selection_range()
        } else {
            None
        };
        let diffs = compute_diffs(&self.tabs[a], &self.tabs[b], scope);
        self.compare = Some(CompareState {
            a,
            b,
            vertical: self.compare_vertical,
            diffs,
        });
        self.active = a;
        self.compare_open = false;
        self.pending_hex_focus = true;
        match self.compare.as_ref().and_then(|c| c.diffs.first().copied()) {
            Some(d0) => self.compare_select(d0),
            None => self.status_message = "No differences".into(),
        }
    }

    fn compare_select(&mut self, target: Offset) {
        let Some(cmp) = self.compare.clone() else { return };
        let bpr = self.bytes_per_row;
        for idx in [cmp.a, cmp.b] {
            if let Some(t) = self.tabs.get_mut(idx) {
                if target < t.doc.len() {
                    t.select_range(target, target + 1);
                } else {
                    t.caret = t.doc.len();
                    t.anchor = None;
                    t.nibble_pos = 0;
                }
                t.ensure_visible(bpr);
            }
        }
    }

    fn compare_jump(&mut self, forward: bool) {
        let Some(cmp) = self.compare.clone() else { return };
        if cmp.diffs.is_empty() {
            self.status_message = "No differences".into();
            return;
        }
        let cur = self.tabs.get(cmp.a).map(|t| t.caret).unwrap_or(0);
        let target = if forward {
            cmp.diffs.iter().find(|&&d| d > cur).copied().unwrap_or(cmp.diffs[0])
        } else {
            cmp.diffs
                .iter()
                .rev()
                .find(|&&d| d < cur)
                .copied()
                .unwrap_or(*cmp.diffs.last().unwrap())
        };
        self.compare_select(target);
    }

    /// Replace the current selection if it matches the search pattern.
    /// Returns true when a replacement was applied (or queued behind the
    /// size-change confirmation).
    fn do_replace(&mut self) -> bool {
        let pats = match self.find_patterns() {
            Ok(p) => p,
            Err(e) => {
                self.find_status = e;
                return false;
            }
        };
        let ci = self.find_case_insensitive && self.find_tab == FindTab::Text;
        let sel = self.active_tab().and_then(|t| t.selection_range());
        let sel_ok = match sel {
            Some((s, e)) => {
                let cur = self
                    .active_tab()
                    .map(|t| t.doc.read_range(s, e - s).unwrap_or_default())
                    .unwrap_or_default();
                pats.iter().any(|p| {
                    p.len() as u64 == e - s
                        && if ci {
                            cur.iter().zip(p).all(|(a, b)| a.eq_ignore_ascii_case(b))
                        } else {
                            &cur == p
                        }
                })
            }
            None => false,
        };
        if !sel_ok {
            self.find_status = "Nothing to replace here (find first)".into();
            self.do_find(true, false);
            return false;
        }
        let (s, e) = sel.unwrap();
        let repl = match self.replacement_bytes_for((e - s) as usize) {
            Ok(r) => r,
            Err(err) => {
                self.find_status = err;
                return false;
            }
        };
        if self.replace_prompt {
            self.replace_pending = Some((s, e, repl));
            return false;
        }
        self.apply_replace_range(s, e, repl);
        true
    }

    fn apply_replace_range(&mut self, s: Offset, e: Offset, repl: Vec<u8>) {
        let bpr = self.bytes_per_row;
        if repl.len() as u64 != e - s {
            // replacement changes the file size: HxD confirmation
            self.find_status = "Confirm the size change to proceed".into();
            let repl_len = repl.len() as u64;
            let op: Box<dyn FnOnce(&mut Tab)> = Box::new(move |t: &mut Tab| {
                t.doc.set_edit_hint(s, 0);
                let _ = t.doc.replace(s, e - s, &repl);
                t.select_range(s, s + repl_len);
            });
            self.confirm_size(op);
            return;
        }
        if let Some(tab) = self.active_tab_mut() {
            tab.doc.set_edit_hint(s, 1);
            let _ = tab.doc.replace(s, e - s, &repl);
            tab.select_range(s, s + repl.len() as u64);
            tab.ensure_visible(bpr);
        }
        self.find_status = "Replaced".into();
        self.do_find(true, false);
    }

    fn do_replace_all(&mut self) {
        let pats = match self.find_patterns() {
            Ok(p) => p,
            Err(e) => {
                self.find_status = e;
                return;
            }
        };
        let mut pairs: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        for p in &pats {
            match self.replacement_bytes_for(p.len()) {
                Ok(r) => pairs.push((p.clone(), r)),
                Err(e) => {
                    self.find_status = e;
                    return;
                }
            }
        }
        let ci = self.find_case_insensitive && self.find_tab == FindTab::Text;
        if pairs.iter().any(|(p, r)| r.len() != p.len()) {
            // replacement changes the file size: HxD confirmation
            self.find_status = "Confirm the size change to replace all".into();
            let op: Box<dyn FnOnce(&mut Tab)> = Box::new(move |t: &mut Tab| {
                t.doc.set_edit_hint(0, 0);
                for (p, r) in &pairs {
                    let _ = replace_all(&mut t.doc, p, r, ci);
                }
                t.anchor = None;
                t.caret = t.caret.min(t.doc.len());
                t.nibble_pos = 0;
            });
            self.confirm_size(op);
            return;
        }
        let Some(tab) = self.active_tab_mut() else { return };
        tab.doc.set_edit_hint(0, 0);
        let mut total = 0usize;
        let mut last_err: Option<String> = None;
        for (p, r) in &pairs {
            match replace_all(&mut tab.doc, p, r, ci) {
                Ok(n) => total += n,
                Err(e) => last_err = Some(e.to_string()),
            }
        }
        tab.anchor = None;
        tab.caret = tab.caret.min(tab.doc.len());
        tab.nibble_pos = 0;
        if let Some(e) = last_err {
            self.find_status = format!("Replace failed: {e}");
        } else {
            self.find_status = format!("Replaced {total} occurrence(s)");
        }
    }

    // -- checksums / statistics -------------------------------------------

    fn ops_range(tab: &Tab) -> (Offset, u64, String) {
        match tab.selection_range() {
            Some((s, e)) => (s, e - s, format!("Selection 0x{s:X}..0x{e:X} ({} bytes)", e - s)),
            None => (0, tab.doc.len(), format!("Whole file ({} bytes)", tab.doc.len())),
        }
    }

    fn spawn_checksums(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        let (s, l, scope) = Self::ops_range(tab);
        let snapshot = tab.doc.clone();
        self.checksum_scope = scope;
        self.checksum_results.clear();
        let (tx, rx) = mpsc::channel();
        self.checksum_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(compute_all(&snapshot, s, l).map_err(|e| e.to_string()));
        });
    }

    fn spawn_stats(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        let (s, l, scope) = Self::ops_range(tab);
        let snapshot = tab.doc.clone();
        self.stats_scope = scope;
        self.stats_freq = None;
        let (tx, rx) = mpsc::channel();
        self.stats_rx = Some(rx);
        std::thread::spawn(move || {
            if let Ok(f) = byte_frequencies(&snapshot, s, l) {
                let _ = tx.send(f);
            }
        });
    }

    // -- import / export -----------------------------------------------------

    fn import_etl_file(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Import")
            .add_filter("ETL Extended Format", &["eef", "*"])
            .pick_file()
        else {
            return;
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                self.error_text = Some(format!("Cannot read {}:\n{e}", path.display()));
                return;
            }
        };
        match import_etl(&text) {
            Ok(doc) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.new_tab(doc, Some(format!("{name} (imported)")));
            }
            Err(e) => {
                self.error_text = Some(format!(
                    "Parse error while importing \"{}\"\n{e}",
                    path.display()
                ));
            }
        }
    }

    fn import_file(&mut self, intel: bool) {
        let Some(path) = rfd::FileDialog::new()
            .set_title(if intel { "Import Intel HEX" } else { "Import Motorola S-Record" })
            .add_filter(if intel { "Intel HEX" } else { "S-Record" }, &[if intel { "hex" } else { "s19" }, "*"])
            .pick_file()
        else {
            return;
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                self.error_text = Some(format!("Cannot read {}:\n{e}", path.display()));
                return;
            }
        };
        let result = if intel { import_intel_hex(&text) } else { import_srecord(&text) };
        match result {
            Ok(doc) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.new_tab(doc, Some(format!("{name} (imported)")));
            }
            Err(e) => self.error_text = Some(format!("Import failed:\n{e}")),
        }
    }

    fn export_file(&mut self, kind: &str) {
        let (ext, title) = match kind {
            "intel" => ("hex", "Export Intel HEX"),
            "srecord" => ("s19", "Export Motorola S-Record"),
            _ => ("h", "Export C array"),
        };
        let Some(path) = rfd::FileDialog::new()
            .set_title(title)
            .add_filter(title, &[ext])
            .set_file_name(format!("export.{ext}"))
            .save_file()
        else {
            return;
        };
        let Some(tab) = self.active_tab() else { return };
        let (s, l, _) = Self::ops_range(tab);
        let result: Result<(), String> = (|| {
            let mut f = std::fs::File::create(&path).map_err(|e| e.to_string())?;
            match kind {
                "intel" => export_intel_hex(&tab.doc, s, l, s, self.export_intel_bpl, &mut f).map_err(|e| e.to_string()),
                "srecord" => export_srecord(&tab.doc, s, l, s, self.export_srecord_bpl, &mut f).map_err(|e| e.to_string()),
                _ => {
                    let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "data".into());
                    let bpl = src_bytes_per_line(self.export_src_chars_mode, self.export_src_chars, self.export_src_bytes);
                    export_c_array(&tab.doc, s, l, &stem, bpl, &mut f).map_err(|e| e.to_string())
                }
            }
        })();
        match result {
            Ok(()) => self.status_message = format!("Exported to {}", path.display()),
            Err(e) => self.error_text = Some(format!("Export failed:\n{e}")),
        }
    }

    fn apply_inspector_edit(&mut self, kind: ValueKind, text: String, caret: Offset, byte_len: usize) {
        let bytes = match encode_value(kind, &text, self.endian, self.hex_basis) {
            Ok(b) => b,
            Err(e) => {
                self.error_text = Some(e);
                return;
            }
        };
        if bytes.len() == byte_len {
            if let Some(tab) = self.active_tab_mut() {
                tab.doc.set_edit_hint(caret, 0);
                let _ = tab.doc.overwrite(caret, &bytes);
                tab.caret = caret;
                tab.nibble_pos = 0;
            }
        } else {
            // length-changing inspector edit: size-change confirmation
            let op: Box<dyn FnOnce(&mut Tab)> = Box::new(move |t: &mut Tab| {
                t.doc.set_edit_hint(caret, 0);
                let _ = t.doc.replace(caret, byte_len as u64, &bytes);
                t.caret = caret;
                t.nibble_pos = 0;
            });
            self.confirm_size(op);
        }
        self.inspector_texts.clear();
    }

    // -- actions -------------------------------------------------------------

    fn handle_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::New => {
                self.untitled_counter += 1;
                self.new_tab(HexDocument::new_empty(), None);
            }
            Action::Open => self.open_file_dialog(),
            Action::Save => {
                self.save_active();
            }
            Action::Print => self.print_active(),
            Action::Options => self.open_options(),
            Action::SaveAs => {
                self.save_as_active();
            }
            Action::SaveAll => {
                if self.save_all_tabs() {
                    self.status_message = "Saved all".into();
                }
            }
            Action::SaveSelection => self.save_selection(),
            Action::CloseAll => self.request_close_all(),
            Action::SwitchTab(i) => {
                if i < self.tabs.len() {
                    self.active = i;
                }
            }
            Action::OpenRecent(i) => {
                if let Some(p) = self.recent_files.get(i).cloned() {
                    self.open_path(p, None);
                }
            }
            Action::SplitOpen => {
                if self.split_src.is_empty() {
                    if let Some(p) = self.active_tab().and_then(|t| t.doc.path()) {
                        self.split_src = p.display().to_string();
                    }
                }
                self.split_open = true;
            }
            Action::ConcatOpen => {
                self.concat_open = true;
            }
            Action::CompareOpen => self.open_compare_dialog(),
            Action::ShredderOpen => {
                if let Some(picked) = rfd::FileDialog::new()
                    .set_title("Delete files (IRREVOCABLY)")
                    .pick_files()
                {
                    if !picked.is_empty() {
                        self.shredder_files = picked;
                        if self.shredder_passes.is_empty() {
                            self.shredder_passes = vec![WipePass::Hex(vec![0])];
                            self.shredder_pass_selected = Some(0);
                        }
                        self.shredder_open = true;
                    }
                }
            }
            Action::CloseTab => {
                let i = self.active;
                self.request_close_tab(i);
            }
            Action::Quit => {
                if self.tabs.iter().any(|t| t.doc.is_modified()) {
                    self.confirm = Some(ConfirmKind::All);
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Action::Undo => {
                let bpr = self.bytes_per_row;
                if let Some(t) = self.active_tab_mut() {
                    t.close_nibble_group();
                    if let Some(hint) = t.doc.undo() {
                        if let Some((pos, nib)) = hint {
                            t.caret = pos.min(t.doc.len());
                            t.nibble_pos = if t.caret >= t.doc.len() { 0 } else { nib };
                        } else {
                            t.caret = t.caret.min(t.doc.len());
                            t.nibble_pos = 0;
                        }
                        t.anchor = None;
                        t.ensure_visible(bpr);
                    }
                }
            }
            Action::Redo => {
                let bpr = self.bytes_per_row;
                if let Some(t) = self.active_tab_mut() {
                    t.close_nibble_group();
                    if let Some(hint) = t.doc.redo() {
                        if let Some((pos, nib)) = hint {
                            t.caret = pos.min(t.doc.len());
                            t.nibble_pos = if t.caret >= t.doc.len() { 0 } else { nib };
                        } else {
                            t.caret = t.caret.min(t.doc.len());
                            t.nibble_pos = 0;
                        }
                        t.anchor = None;
                        t.ensure_visible(bpr);
                    }
                }
            }
            Action::Cut => {
                self.copy_selection(ctx, false);
                self.delete_selection();
            }
            Action::CopyText => self.copy_selection(ctx, false),
            Action::CopyAs(fmt) => self.copy_selection_as(ctx, fmt),
            Action::CopyOffset => self.copy_caret_offset(ctx),
            Action::PasteOverwrite => self.paste(false),
            Action::PasteInsert => self.paste(true),
            Action::SelectAll => {
                if let Some(t) = self.active_tab_mut() {
                    t.close_nibble_group();
                    if t.doc.len() > 0 {
                        t.anchor = Some(0);
                        t.anchor_nibble = 0;
                        t.caret = t.doc.len() - 1;
                        t.nibble_pos = 1;
                    }
                }
            }
            Action::DeleteSel => {
                self.delete_selection();
            }
            Action::DeleteByteForward => {
                if !self.delete_selection() {
                    self.delete_byte_fallback(true);
                }
            }
            Action::InsertBytes => {
                self.pattern_error.clear();
                self.insert_open = true;
            }
            Action::FillSelection => {
                self.pattern_error.clear();
                self.fill_open = true;
            }
            Action::FindOpen => {
                self.find_open = true;
            }
            Action::ReplaceOpen => {
                self.replace_open = true;
            }
            Action::FindNext => self.do_find(true, false),
            Action::FindPrev => self.do_find(false, false),
            Action::Goto => {
                self.goto_base = self.offset_base;
                self.goto_error.clear();
                self.goto_open = true;
            }
            Action::Checksums => {
                self.checksums_open = true;
                if self.checksum_results.is_empty() && self.checksum_rx.is_none() {
                    self.spawn_checksums();
                }
            }
            Action::Statistics => {
                self.stats_open = true;
                if self.stats_freq.is_none() && self.stats_rx.is_none() {
                    self.spawn_stats();
                }
            }
            Action::ExportIntel => self.export_file("intel"),
            Action::ExportSRecord => self.export_file("srecord"),
            Action::ExportC => self.export_file("c"),
            Action::ImportIntel => self.import_file(true),
            Action::ImportSRecord => self.import_file(false),
            Action::ImportEtL => self.import_etl_file(),
            Action::SelectBlock => {
                self.block_base = self.offset_base;
                if let Some(t) = self.active_tab() {
                    let (s, e) = t.selection_range().unwrap_or((t.caret, t.caret));
                    self.block_from = fmt_offset_h(s, self.offset_base, self.hex_upper);
                    self.block_to = fmt_offset_h(e.saturating_sub(1).max(s), self.offset_base, self.hex_upper);
                    self.block_use_length = false;
                    self.block_error.clear();
                    self.select_block_open = true;
                }
            }
            Action::Refresh => {
                // F5: reload from disk (HxD Refresh), preserving the caret
                let path = self.active_tab().and_then(|t| t.doc.path().map(|p| p.to_path_buf()));
                let modified = self.active_tab().map(|t| t.doc.is_modified()).unwrap_or(false);
                if modified {
                    self.status_message = "Refresh skipped: unsaved changes".into();
                } else if let Some(p) = path {
                    match HexDocument::open_path(&p) {
                        Ok(doc) => {
                            let bpr = self.bytes_per_row;
                            if let Some(t) = self.active_tab_mut() {
                                let caret = t.caret.min(doc.len());
                                t.doc = doc;
                                t.caret = caret;
                                t.anchor = None;
                                t.nibble_pos = 0;
                                t.scroll_row = 0;
                                t.ensure_visible(bpr);
                            }
                            self.status_message = "Refreshed".into();
                        }
                        Err(e) => self.error_text = Some(format!("Refresh failed:\n{e}")),
                    }
                }
            }
            Action::About => self.about_open = true,
        }
    }
}

fn consume(ctx: &egui::Context, mods: egui::Modifiers, key: egui::Key) -> bool {
    ctx.input_mut(|i| i.consume_key(mods, key))
}

/// Map a key press to the character it types (US layout; layout-specific
/// dead keys / IME composition are not covered -- acceptable for a hex
/// editor whose text column is single-byte encoded anyway).
fn key_to_char(key: egui::Key, shift: bool) -> Option<char> {
    use egui::Key::*;
    Some(match key {
        A => if shift { 'A' } else { 'a' },
        B => if shift { 'B' } else { 'b' },
        C => if shift { 'C' } else { 'c' },
        D => if shift { 'D' } else { 'd' },
        E => if shift { 'E' } else { 'e' },
        F => if shift { 'F' } else { 'f' },
        G => if shift { 'G' } else { 'g' },
        H => if shift { 'H' } else { 'h' },
        I => if shift { 'I' } else { 'i' },
        J => if shift { 'J' } else { 'j' },
        K => if shift { 'K' } else { 'k' },
        L => if shift { 'L' } else { 'l' },
        M => if shift { 'M' } else { 'm' },
        N => if shift { 'N' } else { 'n' },
        O => if shift { 'O' } else { 'o' },
        P => if shift { 'P' } else { 'p' },
        Q => if shift { 'Q' } else { 'q' },
        R => if shift { 'R' } else { 'r' },
        S => if shift { 'S' } else { 's' },
        T => if shift { 'T' } else { 't' },
        U => if shift { 'U' } else { 'u' },
        V => if shift { 'V' } else { 'v' },
        W => if shift { 'W' } else { 'w' },
        X => if shift { 'X' } else { 'x' },
        Y => if shift { 'Y' } else { 'y' },
        Z => if shift { 'Z' } else { 'z' },
        // egui keys are logical: shifted symbols arrive as their own keys
        Num0 => '0',
        Num1 => '1',
        Num2 => '2',
        Num3 => '3',
        Num4 => '4',
        Num5 => '5',
        Num6 => '6',
        Num7 => '7',
        Num8 => '8',
        Num9 => '9',
        Space => ' ',
        Minus => if shift { '_' } else { '-' },
        Equals => '=',
        Plus => '+',
        OpenBracket => '[',
        CloseBracket => ']',
        OpenCurlyBracket => '{',
        CloseCurlyBracket => '}',
        Semicolon => ';',
        Colon => ':',
        Quote => if shift { '"' } else { '\'' },
        Backslash => '\\',
        Pipe => '|',
        Comma => if shift { '<' } else { ',' },
        Period => if shift { '>' } else { '.' },
        Slash => if shift { '?' } else { '/' },
        Questionmark => '?',
        Exclamationmark => '!',
        Backtick => if shift { '~' } else { '`' },
        _ => return None,
    })
}

impl App {
    /// HxD caret blink: the active caret toggles every ~530 ms and resets
    /// to visible on any caret movement; the ghost caret stays steady.
    fn update_blink(&mut self, ctx: &egui::Context) {
        let state = self
            .active_tab()
            .map(|t| (self.active, t.caret, t.nibble_pos, t.column, t.anchor));
        let focused = self.active_tab().map(|t| t.editor_focused).unwrap_or(false);
        if !focused {
            self.blink_state = state;
            return;
        }
        let now = std::time::Instant::now();
        if self.blink_state != state {
            self.blink_state = state;
            self.caret_blink_on = true;
            self.blink_last = Some(now);
        } else if let Some(last) = self.blink_last {
            if now.duration_since(last) >= std::time::Duration::from_millis(530) {
                self.caret_blink_on = !self.caret_blink_on;
                self.blink_last = Some(now);
            }
        } else {
            self.blink_last = Some(now);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(530));
    }

    fn handle_editor_keys(&mut self, ctx: &egui::Context) {
        let focused = self.active_tab().map(|t| t.editor_focused).unwrap_or(false);
        if !focused {
            return;
        }
        if self.confirm_size_open {
            return; // modal size-change confirmation owns the keyboard
        }
        // Regaining OS-window focus after alt-tab/steal: egui focus may
        // have landed on a toolbar/menu widget, which would dead-end
        // all editor shortcuts below. Hand focus back to the hex view.
        let vw_focused = ctx.input(|i| i.viewport().focused.unwrap_or(false));
        if vw_focused && !self.viewport_was_focused {
            if let Some(id) = self.hexview_id {
                ctx.memory_mut(|m| m.request_focus(id));
            }
        }
        self.viewport_was_focused = vw_focused;
        // A focused text field (inspector editor, dialog input) owns the
        // keyboard; the hex view widget itself does not count.
        if let Some(fid) = ctx.memory(|m| m.focused()) {
            if Some(fid) != self.hexview_id {
                // Esc returns focus to the hex editor (HxD behaviour)
                if consume(ctx, egui::Modifiers::NONE, egui::Key::Escape) {
                    ctx.memory_mut(|m| m.stop_text_input());
                }
                return;
            }
        }
        use egui::{Key, Modifiers};
        // egui-winit translates Ctrl+C/X/V into semantic Copy/Cut/Paste
        // events (no Key event is emitted), so the consume() branches
        // below never see them. Handle the semantic events here --
        // the focus guard above already let text fields keep theirs.
        let (ev_copy, ev_cut, ev_paste) = ctx.input(|i| {
            let (mut c, mut x, mut v) = (false, false, false);
            for ev in &i.events {
                match ev {
                    egui::Event::Copy => c = true,
                    egui::Event::Cut => x = true,
                    egui::Event::Paste(_) => v = true,
                    _ => {}
                }
            }
            (c, x, v)
        });
        if ev_copy {
            self.copy_selection(ctx, false);
            return;
        }
        if ev_cut {
            self.handle_action(ctx, Action::Cut);
            return;
        }
        if ev_paste {
            self.paste(true);
            return;
        }
        // Context-menu arrow navigation (HxD popup: Up/Down move the
        // highlight incl. greyed items, Enter/Space activates).
        if self.ctx_menu_open {
            if consume(ctx, Modifiers::NONE, Key::ArrowDown) {
                self.ctx_menu_highlight =
                    ctx_menu_move(self.ctx_menu_highlight, 1, CTX_MENU_COUNT);
                return;
            }
            if consume(ctx, Modifiers::NONE, Key::ArrowUp) {
                self.ctx_menu_highlight =
                    ctx_menu_move(self.ctx_menu_highlight, -1, CTX_MENU_COUNT);
                return;
            }
            if consume(ctx, Modifiers::NONE, Key::Enter)
                || consume(ctx, Modifiers::NONE, Key::Space)
            {
                if let Some(i) = self.ctx_menu_highlight {
                    let items = ctx_menu_items(self.ctx_menu_state);
                    if let Some((_, _, enabled, action)) = items.get(i) {
                        if *enabled {
                            if let Some(a) = *action {
                                self.ctx_menu_action = Some(a);
                            }
                            self.ctx_menu_open = false;
                        }
                    }
                }
                return;
            }
        }
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        };

        // shortcuts first (most specific modifier combos first)
        if consume(ctx, ctrl_shift, Key::S) {
            self.save_as_active();
            return;
        }
        // HxD tool-window toggles: Ctrl+Alt+D/C/S (View menu)
        let ctrl_alt = Modifiers {
            ctrl: true,
            alt: true,
            ..Default::default()
        };
        if consume(ctx, ctrl_alt, Key::D) {
            self.show_inspector = !self.show_inspector;
            return;
        }
        if consume(ctx, ctrl_alt, Key::C) {
            self.handle_action(ctx, Action::Checksums);
            return;
        }
        if consume(ctx, ctrl_alt, Key::S) {
            self.search_results_open = !self.search_results_open;
            return;
        }
        if consume(ctx, ctrl_alt, Key::O) {
            self.handle_action(ctx, Action::Options);
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::F4) {
            self.handle_action(ctx, Action::CloseTab);
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::E) {
            self.handle_action(ctx, Action::SelectBlock);
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::O) {
            self.open_file_dialog();
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::S) {
            self.save_active();
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::P) {
            self.print_active();
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::N) {
            self.handle_action(ctx, Action::New);
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::Z) {
            self.handle_action(ctx, Action::Undo);
            return;
        }
        if consume(ctx, ctrl_shift, Key::Z) || consume(ctx, Modifiers::CTRL, Key::Y) {
            self.handle_action(ctx, Action::Redo);
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::F) {
            self.find_open = true;
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::R) {
            self.replace_open = true;
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::K) {
            self.open_compare_dialog();
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::G) {
            self.goto_base = self.offset_base;
            self.goto_open = true;
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::A) {
            self.handle_action(ctx, Action::SelectAll);
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::C) {
            self.copy_selection(ctx, false);
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::X) {
            self.handle_action(ctx, Action::Cut);
            return;
        }
        // HxD: Ctrl+V = Paste insert, Ctrl+B = Paste write (overwrite)
        if consume(ctx, Modifiers::CTRL, Key::V) {
            self.paste(true);
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::B) {
            self.paste(false);
            return;
        }
        // HxD extras: Ctrl+Insert = copy, Shift+Insert = paste-insert,
        // Shift+Delete = cut
        if consume(ctx, Modifiers::CTRL, Key::Insert) {
            self.copy_selection(ctx, false);
            return;
        }
        if consume(ctx, Modifiers::SHIFT, Key::Insert) {
            self.paste(true);
            return;
        }
        if consume(ctx, Modifiers::SHIFT, Key::Delete) {
            self.handle_action(ctx, Action::Cut);
            return;
        }
        // Alt+Ins: copy current offset (in the offset base, e.g. "2A")
        if consume(ctx, Modifiers::ALT, Key::Insert) {
            self.copy_caret_offset(ctx);
            return;
        }

        // bookmarks: Ctrl+Shift+0-9 set, Ctrl+0-9 go
        let digits = [
            Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4,
            Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9,
        ];
        for (i, &k) in digits.iter().enumerate() {
            if consume(ctx, ctrl_shift, k) {
                if let Some(t) = self.active_tab_mut() {
                    t.bookmarks[i] = Some(t.caret);
                    self.status_message = format!("Bookmark {i} set at 0x{:X}", t.caret);
                }
                return;
            }
            if consume(ctx, Modifiers::CTRL, k) {
                let bmrk = self.active_tab().and_then(|t| t.bookmarks[i]);
                let bpr = self.bytes_per_row;
                if let (Some(t), Some(off)) = (self.active_tab_mut(), bmrk) {
                    t.move_to(off, bpr, false);
                }
                return;
            }
        }

        if consume(ctx, Modifiers::NONE, Key::F5) {
            self.handle_action(ctx, Action::Refresh);
            return;
        }
        if consume(ctx, Modifiers::SHIFT, Key::F6) {
            self.compare_jump(false);
            return;
        }
        if consume(ctx, Modifiers::NONE, Key::F6) {
            self.compare_jump(true);
            return;
        }
        if consume(ctx, Modifiers::SHIFT, Key::F3) || consume(ctx, Modifiers::SHIFT, Key::F3) {
            self.do_find(false, false);
            return;
        }
        if consume(ctx, Modifiers::NONE, Key::F3) {
            self.do_find_direction();
            return;
        }
        if consume(ctx, Modifiers::SHIFT, Key::F10) {
            // HxD: context menu at the caret (selection counts as
            // clicked-inside for keyboard-opened menus).
            if let Some(pos) = self.caret_screen_pos {
                let inside = self.active_tab().map(|t| t.selection_range().is_some()).unwrap_or(false);
                self.open_ctx_menu(pos, inside);
            }
            return;
        }
        if consume(ctx, Modifiers::NONE, Key::Escape) {
            if self.ctx_menu_open || self.insp_ctx_open {
                self.ctx_menu_open = false;
                self.insp_ctx_open = false;
                return;
            }
            if self.find_open {
                // HxD: Esc closes the Find dialog (one Esc first blurs a
                // focused text field back to the editor, via the focus guard)
                self.find_open = false;
                return;
            }
            if self.replace_open {
                self.replace_open = false;
                return;
            }
            if let Some(t) = self.active_tab_mut() {
                t.close_nibble_group();
                t.anchor = None;
            }
            return;
        }
        if consume(ctx, Modifiers::NONE, Key::Tab) {
            let vis = self.visible_columns;
            if let Some(t) = self.active_tab_mut() {
                t.close_nibble_group();
                let target = match t.column {
                    Column::Hex => Column::Text,
                    Column::Text => Column::Hex,
                };
                let allowed = !matches!(
                    (target, vis),
                    (Column::Text, VisibleColumns::HexOnly) | (Column::Hex, VisibleColumns::TextOnly)
                );
                if allowed {
                    t.column = target;
                }
            }
            return;
        }
        if consume(ctx, Modifiers::NONE, Key::Insert) {
            if let Some(t) = self.active_tab_mut() {
                t.insert_mode = !t.insert_mode;
            }
            return;
        }

        // movement / editing keys. Snapshot modifiers for shift/ctrl variants.
        // HxD semantics (probed): plain Left/Right move by byte (Right always
        // lands on nibble 0 of the next byte; Left from nibble 1 lands on
        // nibble 0 of the same byte), Ctrl+Left/Right move by one nibble
        // slot, Up/Down preserve the nibble slot, Home = row start,
        // End = after the last byte of the row, PgUp/PgDn = one screen page.
        let mods = ctx.input(|i| i.modifiers);
        let bpr = self.bytes_per_row;
        // Derive Ctrl/Shift from the events themselves, not the end-of-frame
        // modifier snapshot: when a keydown+keyup pair batches into one
        // frame, the snapshot has already lost the modifier (probed live:
        // Ctrl+Right degraded to plain Right).
        let (evt_ctrl, evt_shift) = ctx.input(|i| {
            let (mut c, mut s) = (false, false);
            for e in &i.events {
                if let egui::Event::Key { modifiers, .. } = e {
                    c |= modifiers.ctrl || modifiers.command;
                    s |= modifiers.shift;
                }
            }
            (c, s)
        });
        let extend = evt_shift;
        let ctrl = evt_ctrl;
        if self.active_tab().is_none() {
            return;
        }

        let mut handled = false;
        if consume(ctx, ctrl_shift, Key::ArrowLeft) || consume(ctx, Modifiers::CTRL, Key::ArrowLeft)
            || consume(ctx, Modifiers::NONE, Key::ArrowLeft) || consume(ctx, Modifiers::SHIFT, Key::ArrowLeft)
        {
            let t = self.active_tab_mut().unwrap();
            if ctrl { t.ctrl_left(bpr, extend) } else { t.plain_left(bpr, extend) }
            handled = true;
        } else if consume(ctx, ctrl_shift, Key::ArrowRight) || consume(ctx, Modifiers::CTRL, Key::ArrowRight)
            || consume(ctx, Modifiers::NONE, Key::ArrowRight) || consume(ctx, Modifiers::SHIFT, Key::ArrowRight)
        {
            let t = self.active_tab_mut().unwrap();
            if ctrl { t.ctrl_right(bpr, extend) } else { t.plain_right(bpr, extend) }
            handled = true;
        } else if consume(ctx, Modifiers::NONE, Key::ArrowUp) || consume(ctx, Modifiers::SHIFT, Key::ArrowUp) {
            self.active_tab_mut().unwrap().move_vertical(false, bpr, extend);
            handled = true;
        } else if consume(ctx, Modifiers::NONE, Key::ArrowDown) || consume(ctx, Modifiers::SHIFT, Key::ArrowDown) {
            self.active_tab_mut().unwrap().move_vertical(true, bpr, extend);
            handled = true;
        } else if consume(ctx, Modifiers::NONE, Key::Home) || consume(ctx, Modifiers::SHIFT, Key::Home)
            || consume(ctx, Modifiers::CTRL, Key::Home)
        {
            let t = self.active_tab_mut().unwrap();
            if ctrl {
                t.move_to(0, bpr, extend);
            } else {
                t.move_home(bpr, extend);
            }
            handled = true;
        } else if consume(ctx, Modifiers::NONE, Key::End) || consume(ctx, Modifiers::SHIFT, Key::End)
            || consume(ctx, Modifiers::CTRL, Key::End)
        {
            let t = self.active_tab_mut().unwrap();
            if ctrl {
                let len = t.doc.len();
                t.move_to(len, bpr, extend);
            } else {
                t.move_end(bpr, extend);
            }
            handled = true;
        } else if consume(ctx, Modifiers::NONE, Key::PageUp) || consume(ctx, Modifiers::SHIFT, Key::PageUp) {
            self.active_tab_mut().unwrap().move_page(false, bpr, extend);
            handled = true;
        } else if consume(ctx, Modifiers::NONE, Key::PageDown) || consume(ctx, Modifiers::SHIFT, Key::PageDown) {
            self.active_tab_mut().unwrap().move_page(true, bpr, extend);
            handled = true;
        } else if consume(ctx, Modifiers::NONE, Key::Delete) {
            handled = true;
            if !self.delete_selection() {
                self.delete_byte_fallback(true);
            }
        } else if consume(ctx, Modifiers::NONE, Key::Backspace) {
            handled = true;
            if !self.delete_selection() {
                self.delete_byte_fallback(false);
            }
        }
        // Fall through (no early return): character keys batched in the
        // same frame after an arrow press must still be processed --
        // returning here silently dropped them (probed live).
        let _ = handled;

        // Typed characters: read Key events directly. (egui only delivers
        // Event::Text to focused text widgets, and the custom hex view is
        // not one -- relying on Event::Text made typing dead in practice.)
        if evt_ctrl || mods.alt {
            return;
        }
        let events: Vec<egui::Event> = ctx.input(|i| i.events.clone());
        let column = self.active_tab().map(|t| t.column);
        for ev in events {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = ev
            {
                if modifiers.ctrl || modifiers.command || modifiers.alt {
                    continue;
                }
                let Some(c) = key_to_char(key, modifiers.shift) else {
                    continue;
                };
                match column {
                    Some(Column::Hex) => {
                        if let Some(d) = c.to_digit(16) {
                            self.type_hex_digit(d as u8);
                        }
                    }
                    Some(Column::Text) => {
                        if !c.is_control() {
                            if let Some(b) = encode_char(c, self.charset) {
                                self.type_byte(b);
                            }
                        }
                    }
                    None => {}
                }
            }
            // Event::Paste is ignored here: Ctrl+V reads the system
            // clipboard via arboard above (custom widget gets no focus paste).
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ensure_custom_font(ctx);
        if self.applied_theme != self.theme {
            ctx.set_visuals(match self.theme.as_str() {
                "dark" => egui::Visuals::dark(),
                // "default" keeps the historical light chrome.
                _ => egui::Visuals::light(),
            });
            self.applied_theme = self.theme.clone();
            self.styled = true;
        }
        self.update_blink(ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.config_mode == "reset" {
                let latter = crate::settings::Settings {
                    recent_files: self.recent_files.clone(),
                    ..crate::settings::Settings::default()
                };
                let _ = crate::settings::save_settings_to(&crate::settings::settings_path(), &latter);
            } else {
                self.save_settings();
            }
        }

        // dropped files
        let dropped: Vec<PathBuf> = ctx
            .input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        for p in dropped {
            self.open_path(p, None);
        }

        // background threads
        if let Some(rx) = &self.checksum_rx {
            match rx.try_recv() {
                Ok(Ok(results)) => {
                    self.checksum_results = results;
                    self.checksum_rx = None;
                }
                Ok(Err(e)) => {
                    self.error_text = Some(format!("Checksum failed:\n{e}"));
                    self.checksum_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => ctx.request_repaint(),
                Err(mpsc::TryRecvError::Disconnected) => self.checksum_rx = None,
            }
        }
        if let Some(rx) = &self.stats_rx {
            match rx.try_recv() {
                Ok(freq) => {
                    self.stats_freq = Some(freq);
                    self.stats_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => ctx.request_repaint(),
                Err(mpsc::TryRecvError::Disconnected) => self.stats_rx = None,
            }
        }

        let mut actions: Vec<Action> = Vec::new();
        let mut pending_goto: Option<Offset> = None;
        let mut pending_search_hit: Option<(Offset, usize)> = None;
        let mut pending_edit: Option<(ValueKind, String, Offset, usize)> = None;
        let mut pending_inspector_nav: Option<Offset> = None;

        // ---- menu + toolbar -------------------------------------------------
        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                let a = &mut actions;
                let can_undo = self
                    .tabs
                    .get(self.active)
                    .map(|t| t.doc.can_undo())
                    .unwrap_or(false);
                ui.menu_button("File", |ui| {
                    if ui.button("New").clicked() { a.push(Action::New); ui.close_menu(); }
                    if ui.button("Open...").clicked() { a.push(Action::Open); ui.close_menu(); }
                    if ui.button("Close").clicked() { a.push(Action::CloseTab); ui.close_menu(); }
                    if ui.button("Save").clicked() { a.push(Action::Save); ui.close_menu(); }
                    if ui.button("Save as...").clicked() { a.push(Action::SaveAs); ui.close_menu(); }
                    ui.separator();
                    if ui.button("Save all").clicked() { a.push(Action::SaveAll); ui.close_menu(); }
                    if ui.button("Close all").clicked() { a.push(Action::CloseAll); ui.close_menu(); }
                    ui.separator();
                    if ui.button("Save selection...").clicked() { a.push(Action::SaveSelection); ui.close_menu(); }
                    ui.separator();
                    ui.menu_button("Import", |ui| {
                        if ui.button("Motorola S-Record...").clicked() { a.push(Action::ImportSRecord); ui.close_menu(); }
                        if ui.button("Intel Hex...").clicked() { a.push(Action::ImportIntel); ui.close_menu(); }
                        if ui.button("ETL Extended...").clicked() { a.push(Action::ImportEtL); ui.close_menu(); }
                    });
                    ui.menu_button("Export", |ui| {
                        if ui.button("Intel HEX...").clicked() { a.push(Action::ExportIntel); ui.close_menu(); }
                        if ui.button("Motorola S-Record...").clicked() { a.push(Action::ExportSRecord); ui.close_menu(); }
                        if ui.button("C array...").clicked() { a.push(Action::ExportC); ui.close_menu(); }
                    });
                    ui.separator();
                    if ui.button("Print...").clicked() { a.push(Action::Print); ui.close_menu(); }
                    ui.separator();
                    ui.menu_button("Recent files", |ui| {
                        if self.recent_files.is_empty() {
                            ui.label("(none)");
                        }
                        for (i, p) in self.recent_files.iter().enumerate() {
                            if ui.button(p.display().to_string()).clicked() {
                                a.push(Action::OpenRecent(i));
                                ui.close_menu();
                            }
                        }
                    });
                    ui.separator();
                    if ui.button("Exit").clicked() { a.push(Action::Quit); ui.close_menu(); }
                });
                ui.menu_button("Edit", |ui| {
                    if ui.add_enabled(can_undo, egui::Button::new("Undo")).clicked() { a.push(Action::Undo); ui.close_menu(); }
                    if ui.button("Cut").clicked() { a.push(Action::Cut); ui.close_menu(); }
                    if ui.button("Copy").clicked() { a.push(Action::CopyText); ui.close_menu(); }
                    if ui.button("Paste insert").clicked() { a.push(Action::PasteInsert); ui.close_menu(); }
                    if ui.button("Paste write").clicked() { a.push(Action::PasteOverwrite); ui.close_menu(); }
                    if ui.button("Delete").clicked() { a.push(Action::DeleteSel); ui.close_menu(); }
                    ui.separator();
                    ui.menu_button("Copy as", |ui| {
                        for (label, fmt) in [
                            ("Pascal", CopyAsFormat::Pascal),
                            ("C", CopyAsFormat::C),
                            ("C#", CopyAsFormat::CSharp),
                            ("Java", CopyAsFormat::Java),
                            ("Visual Basic .NET", CopyAsFormat::VbNet),
                            ("PureBasic", CopyAsFormat::PureBasic),
                        ] {
                            if ui.button(label).clicked() { a.push(Action::CopyAs(fmt)); ui.close_menu(); }
                        }
                        ui.separator();
                        for (label, fmt) in [
                            ("Editor view", CopyAsFormat::EditorView),
                            ("HTML", CopyAsFormat::Html),
                            ("Richtext", CopyAsFormat::Rtf),
                            ("TeX", CopyAsFormat::Tex),
                        ] {
                            if ui.button(label).clicked() { a.push(Action::CopyAs(fmt)); ui.close_menu(); }
                        }
                    });
                    if ui.button("Insert bytes...").clicked() { a.push(Action::InsertBytes); ui.close_menu(); }
                    if ui.button("Fill selection...").clicked() { a.push(Action::FillSelection); ui.close_menu(); }
                    ui.separator();
                    if ui.button("Select block...").clicked() { a.push(Action::SelectBlock); ui.close_menu(); }
                    if ui.button("Select all").clicked() { a.push(Action::SelectAll); ui.close_menu(); }
                    if ui.button("Copy offset").clicked() { a.push(Action::CopyOffset); ui.close_menu(); }
                });
                ui.menu_button("Search", |ui| {
                    if ui.button("Find...").clicked() { a.push(Action::FindOpen); ui.close_menu(); }
                    if ui.button("Replace...").clicked() { a.push(Action::ReplaceOpen); ui.close_menu(); }
                    ui.separator();
                    if ui.button("Find next").clicked() { a.push(Action::FindNext); ui.close_menu(); }
                    if ui.button("Find previous").clicked() { a.push(Action::FindPrev); ui.close_menu(); }
                    ui.separator();
                    if ui.button("Go to offset...").clicked() { a.push(Action::Goto); ui.close_menu(); }
                });
                ui.menu_button("View", |ui| {
                    ui.checkbox(&mut self.show_inspector, "Data inspector");
                    ui.checkbox(&mut self.adapt_width, "Adapt to window width");
                    ui.separator();
                    ui.menu_button("Bytes per row", |ui| {
                        for v in [8usize, 16, 32, 48, 64, 128] {
                            ui.radio_value(&mut self.bytes_per_row, v, format!("{v}"));
                        }
                    });
                    ui.menu_button("Text encoding", |ui| {
                        for cs in TextCharset::ALL {
                            ui.radio_value(&mut self.charset, cs, cs.label());
                        }
                    });
                    ui.menu_button("Offset base", |ui| {
                        ui.radio_value(&mut self.offset_base, OffsetBase::Hex, "Hexadecimal");
                        ui.radio_value(&mut self.offset_base, OffsetBase::Decimal, "Decimal");
                        ui.radio_value(&mut self.offset_base, OffsetBase::Octal, "Octal");
                    });
                    ui.menu_button("Visible columns", |ui| {
                        ui.radio_value(&mut self.visible_columns, VisibleColumns::Both, "Hex and text");
                        ui.radio_value(&mut self.visible_columns, VisibleColumns::HexOnly, "Hex only");
                        ui.radio_value(&mut self.visible_columns, VisibleColumns::TextOnly, "Text only");
                    });
                    ui.menu_button("Byte group size", |ui| {
                        for v in [1usize, 2, 4, 8, 16] {
                            ui.radio_value(&mut self.byte_group, v, format!("{v}"));
                        }
                    });
                    ui.separator();
                    if ui.button("Refresh").clicked() { a.push(Action::Refresh); ui.close_menu(); }
                    ui.checkbox(&mut self.search_results_open, "Search results");
                });
                ui.menu_button("Analysis", |ui| {
                    if ui.button("Checksums...").clicked() { a.push(Action::Checksums); ui.close_menu(); }
                    if ui.button("Statistics...").clicked() { a.push(Action::Statistics); ui.close_menu(); }
                    if ui.button("Data comparison...").clicked() { a.push(Action::CompareOpen); ui.close_menu(); }
                });
                ui.menu_button("Tools", |ui| {
                    ui.menu_button("File tools", |ui| {
                        if ui.button("Concatenate...").clicked() { a.push(Action::ConcatOpen); ui.close_menu(); }
                        if ui.button("Split...").clicked() { a.push(Action::SplitOpen); ui.close_menu(); }
                        ui.separator();
                        if ui.button("Wipe securely (Shredder)...").clicked() { a.push(Action::ShredderOpen); ui.close_menu(); }
                    });
                });
                ui.menu_button("Extras", |ui| {
                    if ui.button("Options...").clicked() { a.push(Action::Options); ui.close_menu(); }
                });
                ui.menu_button("Window", |ui| {
                    for i in 0..self.tabs.len() {
                        let title = self.tabs[i].title();
                        if ui.selectable_label(i == self.active, title).clicked() {
                            a.push(Action::SwitchTab(i));
                            ui.close_menu();
                        }
                    }
                });
                ui.menu_button("Help", |ui| {
                    if ui.button("About HHD").clicked() { a.push(Action::About); ui.close_menu(); }
                });
            });
            // toolbar row
            ui.horizontal(|ui| {
                if ui.button("New").clicked() { actions.push(Action::New); }
                if ui.button("Open").clicked() { actions.push(Action::Open); }
                if ui.button("Save").clicked() { actions.push(Action::Save); }
                if ui.button("Save As").clicked() { actions.push(Action::SaveAs); }
                ui.separator();
                let (can_undo, can_redo) = self
                    .active_tab()
                    .map(|t| (t.doc.can_undo(), t.doc.can_redo()))
                    .unwrap_or((false, false));
                if ui.add_enabled(can_undo, egui::Button::new("Undo")).clicked() { actions.push(Action::Undo); }
                if ui.add_enabled(can_redo, egui::Button::new("Redo")).clicked() { actions.push(Action::Redo); }
                ui.separator();
                ui.label("Bytes/row:");
                egui::ComboBox::from_id_salt("bpr")
                    .selected_text(format!("{}", self.bytes_per_row))
                    .show_ui(ui, |ui| {
                        for v in [8usize, 16, 32, 48, 64, 128] {
                            ui.selectable_value(&mut self.bytes_per_row, v, format!("{v}"));
                        }
                    });
                egui::ComboBox::from_id_salt("charset")
                    .selected_text(self.charset.label())
                    .show_ui(ui, |ui| {
                        for cs in TextCharset::ALL {
                            ui.selectable_value(&mut self.charset, cs, cs.label());
                        }
                    });
                egui::ComboBox::from_id_salt("offbase")
                    .selected_text(match self.offset_base {
                        OffsetBase::Hex => "hex",
                        OffsetBase::Decimal => "dec",
                        OffsetBase::Octal => "oct",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.offset_base, OffsetBase::Hex, "hex");
                        ui.selectable_value(&mut self.offset_base, OffsetBase::Decimal, "dec");
                        ui.selectable_value(&mut self.offset_base, OffsetBase::Octal, "oct");
                    });
                ui.separator();
                if ui.button("Find").clicked() { actions.push(Action::FindOpen); }
                if ui.button("Go to").clicked() { actions.push(Action::Goto); }
                if ui.checkbox(&mut self.show_inspector, "Inspector").clicked() {
                    // state already flipped by checkbox; keep in sync
                }
            });
            // recent files quick-open row (HxD has this in the File menu)
            if !self.recent_files.is_empty() {
                ui.horizontal(|ui| {
                    ui.label("Recent:");
                    for p in self.recent_files.clone() {
                        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        if ui.small_button(name).clicked() {
                            self.open_path(p, None);
                        }
                    }
                });
            }
        });

        // ---- tab bar ---------------------------------------------------------
        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let mut to_activate: Option<usize> = None;
                let mut to_close: Option<usize> = None;
                for (i, tab) in self.tabs.iter().enumerate() {
                    let label = format!("{}{}", tab.title(), if tab.doc.is_modified() { " *" } else { "" });
                    if ui.selectable_label(i == self.active, label).clicked() {
                        to_activate = Some(i);
                    }
                    if ui.small_button("x").clicked() {
                        to_close = Some(i);
                    }
                }
                if let Some(i) = to_activate {
                    self.active = i;
                }
                if let Some(i) = to_close {
                    self.request_close_tab(i);
                }
            });
        });

        // ---- status bar -------------------------------------------------------
        let status_info = self.active_tab().map(|tab| {
            (
                tab.caret,
                tab.selection_range(),
                tab.doc.len(),
                tab.doc.is_modified(),
                tab.insert_mode,
                tab.column_label().to_string(),
                tab.bookmarks
                    .iter()
                    .enumerate()
                    .find_map(|(i, b)| b.map(|v| (i, v))),
            )
        });
        let mut toggle_insert = false;
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                match &status_info {
                    Some((caret, selection, _len, modified, insert_mode, column_label, bookmark)) => {
                        // HxD: clicking the offset panel opens Go to;
                        // clicking Block/Length opens Select block.
                        if ui
                            .button(format!(
                                "Offset({}): {}",
                                offset_letter(self.offset_base),
                                fmt_offset_h(*caret, self.offset_base, self.hex_upper)
                            ))
                            .clicked()
                        {
                            actions.push(Action::Goto);
                        }
                        ui.separator();
                        match selection {
                            Some((s, e)) => {
                                let letter = offset_letter(self.offset_base);
                                if ui
                                    .button(format!(
                                        "Block({letter}): {}-{}",
                                        fmt_offset_h(*s, self.offset_base, self.hex_upper),
                                        fmt_offset_h(*e - 1, self.offset_base, self.hex_upper)
                                    ))
                                    .clicked()
                                {
                                    actions.push(Action::SelectBlock);
                                }
                                ui.separator();
                                if ui
                                    .button(format!(
                                        "Length({letter}): {}",
                                        fmt_offset_h(*e - *s, self.offset_base, self.hex_upper)
                                    ))
                                    .clicked()
                                {
                                    actions.push(Action::SelectBlock);
                                }
                            }
                            None => {
                                ui.label("");
                                ui.separator();
                                ui.label("");
                            }
                        };
                        ui.separator();
                        ui.label(if *modified { "* Modified *" } else { "" });
                        if self.compare.is_some() {
                            ui.separator();
                            if ui.button("End compare").clicked() {
                                self.compare = None;
                                self.pending_hex_focus = true;
                            }
                        }
                        ui.separator();
                        if ui.button(if *insert_mode { "Insert" } else { "Overwrite" }).clicked() {
                            toggle_insert = true;
                        }
                        ui.separator();
                        ui.label(format!("{column_label} | {}", self.charset.label()));
                        if !self.status_message.is_empty() {
                            ui.separator();
                            ui.label(&self.status_message);
                        }
                        if let Some((i, v)) = bookmark {
                            ui.separator();
                            ui.label(if self.hex_upper {
                                format!("Bookmark {i}: 0x{v:X}")
                            } else {
                                format!("Bookmark {i}: 0x{v:x}")
                            });
                        }
                    }
                    None => {
                        ui.label("No document");
                    }
                }
            });
        });
        if toggle_insert {
            if let Some(t) = self.active_tab_mut() {
                t.insert_mode = !t.insert_mode;
            }
        }

        // ---- data inspector ---------------------------------------------------
        if self.show_inspector {
            let raw_rows = self
                .active_tab()
                .map(|t| inspect(&t.doc, t.caret, self.endian, self.hex_basis))
                .unwrap_or_default();
            let rows = apply_inspector_prefs(
                raw_rows,
                &self.inspector_hidden.clone(),
                &self.inspector_order.clone(),
                &self.inspector_renames.clone(),
            );
            if self.inspector_selected >= rows.len() && !rows.is_empty() {
                self.inspector_selected = rows.len() - 1;
            }
            let caret_now = self.active_tab().map(|t| t.caret);
            if self.inspector_caret != caret_now {
                self.inspector_texts.clear();
                self.inspector_caret = caret_now;
            }
            // HxD only outlines multi-byte inspector types in the editor;
            // a 1-byte row would just box the caret byte itself.
            self.inspector_highlight = rows
                .get(self.inspector_selected)
                .filter(|r| r.byte_len > 1)
                .map(|r| (caret_now.unwrap_or(0), r.byte_len));
            egui::SidePanel::right("inspector")
                .default_width(360.0)
                // HxD lets the inspector shrink far below its content
                // width (values simply clip); keep the floor low.
                .width_range(egui::Rangef::new(110.0, 1600.0))
                .resizable(true)
                .show(ctx, |ui| {
                    // egui stores the frame response rect as the panel
                    // width; seed it to the full panel rect so a dragged
                    // width persists instead of snapping back to the
                    // (wider) content width on mouse release.
                    let full = ui.max_rect();
                    ui.expand_to_include_rect(full);
                    ui.heading("Data inspector");
                    ui.horizontal(|ui| {
                        let step = rows
                            .get(self.inspector_selected)
                            .map(|r| r.byte_len.max(1) as u64)
                            .unwrap_or(1);
                        let caret = caret_now.unwrap_or(0);
                        let doc_len = self.active_tab().map(|t| t.doc.len()).unwrap_or(0);
                        let bpr = self.bytes_per_row;
                        if ui.button("|<").clicked() {
                            pending_inspector_nav = Some(0);
                            let _ = bpr;
                        }
                        if ui.button("<").clicked() {
                            pending_inspector_nav = Some(caret.saturating_sub(step));
                        }
                        if ui.button(">").clicked() {
                            pending_inspector_nav = Some((caret + step).min(doc_len));
                        }
                        if ui.button(">|").clicked() {
                            pending_inspector_nav = Some(doc_len);
                        }
                    });
                    // Both-directions scroll: when the pane is dragged
                    // narrower than the grid, values scroll instead of
                    // widening the frame (which snapped the pane back).
                    egui::ScrollArea::both().show(ui, |ui| {
                        egui::Grid::new("inspector_grid")
                            .num_columns(3)
                            .striped(true)
                            .show(ui, |ui| {
                                for (i, row) in rows.iter().enumerate() {
                                    let selected = i == self.inspector_selected;
                                    if ui.selectable_label(selected, &row.label).clicked() {
                                        self.inspector_selected = i;
                                    }
                                    if let Some(target) = row.goto_offset {
                                        if ui.small_button("go to:").clicked() {
                                            pending_goto = Some(target);
                                        }
                                    } else {
                                        ui.label("");
                                    }
                                    if row.editable {
                                        let key = format!("{}@{}", row.label, caret_now.unwrap_or(0));
                                        let buf = self
                                            .inspector_texts
                                            .entry(key)
                                            .or_insert_with(|| row.display.clone());
                                        let resp = ui.add(
                                            egui::TextEdit::singleline(buf).desired_width(140.0),
                                        );
                                        if resp.lost_focus() {
                                            pending_edit = Some((
                                                row.kind,
                                                buf.clone(),
                                                caret_now.unwrap_or(0),
                                                row.byte_len,
                                            ));
                                        }
                                    } else {
                                        ui.label(&row.display);
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                    ui.separator();
                    ui.label("Byte order");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.endian, Endian::Little, "Little endian");
                        ui.radio_value(&mut self.endian, Endian::Big, "Big endian");
                    });
                    ui.checkbox(&mut self.hex_basis, "Hexadecimal basis (for integral numbers)");

                    // HxD inspector context menu: single "Options..."
                    // item (opens Options at the Data inspector page).
                    // Right-click anywhere in the pane opens it; a press
                    // outside closes it (same pattern as the editor menu).
                    let panel_rect = ui.max_rect();
                    let (sec_pressed, ptr_pos) = ui.input(|i| {
                        (
                            i.pointer.button_pressed(egui::PointerButton::Secondary),
                            i.pointer.interact_pos(),
                        )
                    });
                    if self.insp_ctx_open {
                        let any_pressed = sec_pressed
                            || ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary));
                        let outside = ptr_pos.map(|p| !self.insp_ctx_rect.contains(p)).unwrap_or(false);
                        if any_pressed && outside {
                            self.insp_ctx_open = false;
                        }
                    }
                    if sec_pressed {
                        if let Some(p) = ptr_pos {
                            if panel_rect.contains(p) {
                                self.insp_ctx_open = true;
                                self.insp_ctx_pos = p;
                                self.ctx_menu_open = false;
                            }
                        }
                    }
                    if self.insp_ctx_open {
                        let screen = ui.ctx().screen_rect();
                        let mut pos = self.insp_ctx_pos;
                        pos.x = pos.x.min(screen.max.x - 180.0).max(screen.min.x);
                        pos.y = pos.y.min(screen.max.y - 90.0).max(screen.min.y);
                        let area = egui::Area::new(egui::Id::new("hhd_insp_ctx_menu"))
                            .fixed_pos(pos)
                            .order(egui::Order::Foreground)
                            .show(ui.ctx(), |ui| {
                                egui::Frame::popup(ui.style()).show(ui, |ui| {
                                    ui.set_min_width(130.0);
                                    if ui.button("Options...").clicked() {
                                        self.options_page = 3;
                                        self.ctx_menu_action = Some(Action::Options);
                                        self.insp_ctx_open = false;
                                    }
                                });
                            });
                        self.insp_ctx_rect = area.response.rect;
                    }
                });
        }

        // keyboard (before painting so caret moves appear this frame)
        self.handle_editor_keys(ctx);

        // ---- search results dock (HxD bottom panel) --------------------------
        if self.search_results_open {
            let charset = self.charset;
            let offset_base = self.offset_base;
            let hex_upper = self.hex_upper;
            let results = self.search_results.clone();
            let excerpts: Vec<(String, String, String, String, String, String)> =
                match self.active_tab() {
                    Some(tab) => results
                        .iter()
                        .map(|&(hit, plen)| search_excerpt(&tab.doc, hit, plen, charset))
                        .collect(),
                    None => Vec::new(),
                };
            egui::TopBottomPanel::bottom("search_results_panel")
                .resizable(true)
                .default_height(190.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if ui.selectable_label(self.search_dock_tab == 0, "Checksum").clicked() {
                            self.search_dock_tab = 0;
                            if self.checksum_results.is_empty() && self.checksum_rx.is_none() {
                                self.spawn_checksums();
                            }
                        }
                        if ui
                            .selectable_label(
                                self.search_dock_tab == 1,
                                format!("Search ({} hits)", results.len()),
                            )
                            .clicked()
                        {
                            self.search_dock_tab = 1;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("x").clicked() {
                                self.search_results_open = false;
                            }
                        });
                    });
                    ui.separator();
                    if self.search_dock_tab == 0 {
                        ui.horizontal(|ui| {
                            ui.label(if self.checksum_scope.is_empty() {
                                "Selection, or whole file if nothing is selected"
                            } else {
                                &self.checksum_scope
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("Refresh").clicked() {
                                    self.spawn_checksums();
                                }
                            });
                        });
                        if self.checksum_rx.is_some() {
                            ui.label("Calculating...");
                        }
                        egui::ScrollArea::both().show(ui, |ui| {
                            egui::Grid::new("dock_checksums").num_columns(2).striped(true).show(ui, |ui| {
                                ui.label("Algorithm");
                                ui.label("Checksum");
                                ui.end_row();
                                for (algo, val) in self.checksum_results.clone() {
                                    ui.label(algo);
                                    ui.add(egui::Label::new(val).selectable(true));
                                    ui.end_row();
                                }
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.label("Expected result:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.checksum_expected)
                                    .desired_width(300.0),
                            );
                            let exp = self.checksum_expected.trim().to_string();
                            if !exp.is_empty() {
                                match self
                                    .checksum_results
                                    .iter()
                                    .find(|(_, v)| v.eq_ignore_ascii_case(&exp))
                                {
                                    Some((algo, _)) => {
                                        ui.label(format!("Matches {algo}"));
                                    }
                                    None if self.checksum_rx.is_none()
                                        && !self.checksum_results.is_empty() =>
                                    {
                                        ui.label("No match");
                                    }
                                    _ => {}
                                }
                            }
                        });
                    } else {
                    egui::ScrollArea::both().show(ui, |ui| {
                        egui::Grid::new("search_results_grid").num_columns(3).striped(true).show(ui, |ui| {
                            ui.label("Offset");
                            ui.label("Excerpt (hex)");
                            ui.label("Excerpt (text)");
                            ui.end_row();
                            for (idx, &(hit, plen)) in results.iter().enumerate() {
                                let (pre_h, main_h, post_h, pre_t, main_t, post_t) =
                                    &excerpts[idx];
                                let selected = self.search_row == Some(idx);
                                let off = ui.selectable_label(selected, fmt_offset_h(hit, offset_base, hex_upper));
                                if off.clicked() {
                                    self.search_row = Some(idx);
                                }
                                if off.double_clicked() {
                                    pending_search_hit = Some((hit, plen));
                                }
                                let hex_resp = ui
                                    .horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        if !pre_h.is_empty() {
                                            ui.label(pre_h.as_str());
                                        }
                                        if !pre_h.is_empty() && !main_h.is_empty() {
                                            ui.label(" ");
                                        }
                                        if !main_h.is_empty() {
                                            ui.label(egui::RichText::new(main_h.as_str()).strong());
                                        }
                                        if !main_h.is_empty() && !post_h.is_empty() {
                                            ui.label(" ");
                                        }
                                        if !post_h.is_empty() {
                                            ui.label(post_h.as_str());
                                        }
                                    })
                                    .response;
                                let txt_resp = ui
                                    .horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        if !pre_t.is_empty() {
                                            ui.label(pre_t.as_str());
                                        }
                                        if !main_t.is_empty() {
                                            ui.label(egui::RichText::new(main_t.as_str()).strong());
                                        }
                                        if !post_t.is_empty() {
                                            ui.label(post_t.as_str());
                                        }
                                    })
                                    .response;
                                for resp in [hex_resp, txt_resp] {
                                    if resp.clicked() {
                                        self.search_row = Some(idx);
                                    }
                                    if resp.double_clicked() {
                                        pending_search_hit = Some((hit, plen));
                                    }
                                }
                                ui.end_row();
                            }
                        });
                    });
                    }
                });
        }

        // ---- central hex view --------------------------------------------------
        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(cmp) = self.compare.clone() {
                if cmp.vertical {
                    ui.columns(2, |cols| {
                        crate::hexview::show_hex_view_for(self, &mut cols[0], cmp.a);
                        crate::hexview::show_hex_view_for(self, &mut cols[1], cmp.b);
                    });
                } else {
                    let avail = ui.available_size();
                    let half = egui::vec2(avail.x, avail.y * 0.5);
                    ui.allocate_ui(half, |ui| {
                        crate::hexview::show_hex_view_for(self, ui, cmp.a);
                    });
                    ui.allocate_ui(half, |ui| {
                        crate::hexview::show_hex_view_for(self, ui, cmp.b);
                    });
                }
                // keep both panes' vertical scroll in sync (HxD compare)
                if let Some(s) = self.tabs.get(self.active).map(|t| t.scroll_row) {
                    for idx in [cmp.a, cmp.b] {
                        if let Some(t) = self.tabs.get_mut(idx) {
                            t.scroll_row = s;
                        }
                    }
                }
            } else {
                show_hex_view(self, ui);
            }
        });

        // apply deferred inspector/tab actions
        if let Some((hit, plen)) = pending_search_hit {
            let bpr = self.bytes_per_row;
            if let Some(t) = self.active_tab_mut() {
                t.select_range(hit, hit + plen as u64);
                t.ensure_visible(bpr);
            }
        }
        if let Some(target) = pending_goto.or(pending_inspector_nav) {
            let bpr = self.bytes_per_row;
            if let Some(t) = self.active_tab_mut() {
                t.move_to(target, bpr, false);
            }
        }
        if let Some((kind, text, caret, byte_len)) = pending_edit {
            self.apply_inspector_edit(kind, text, caret, byte_len);
        }
        if let Some(a) = self.ctx_menu_action.take() {
            self.handle_action(ctx, a);
        }

        for a in actions {
            self.handle_action(ctx, a);
        }

        // ---- dialogs -------------------------------------------------------------
        self.show_dialogs(ctx);
    }
}

impl Tab {
    pub fn column_label(&self) -> &'static str {
        match self.column {
            Column::Hex => "Hex",
            Column::Text => "Text",
        }
    }
}

impl App {
    /// Shared tab/options UI for the Find and Replace windows (HxD layout).
    fn find_tabs_ui(&mut self, ui: &mut egui::Ui, with_replace_field: bool) {
        ui.horizontal(|ui| {
            for (label, tab) in [
                ("Text-string", FindTab::Text),
                ("Hex-values", FindTab::Hex),
                ("Integer number", FindTab::Integer),
                ("Floating point number", FindTab::Float),
            ] {
                if ui.selectable_label(self.find_tab == tab, label).clicked() {
                    self.find_tab = tab;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("Search for:");
            match self.find_tab {
                FindTab::Integer => {
                    ui.add(egui::TextEdit::singleline(&mut self.find_int_text).desired_width(260.0));
                }
                FindTab::Float => {
                    ui.add(egui::TextEdit::singleline(&mut self.find_float_text).desired_width(260.0));
                }
                _ => {
                    ui.add(egui::TextEdit::singleline(&mut self.find_text).desired_width(260.0));
                }
            }
        });
        if self.find_tab == FindTab::Hex {
            ui.label("Hex pattern e.g. DE AD BE EF");
        }
        if with_replace_field {
            ui.horizontal(|ui| {
                ui.label("Replace with:");
                ui.add(egui::TextEdit::singleline(&mut self.replace_text).desired_width(240.0));
            });
        }
        match self.find_tab {
            FindTab::Text => {
                ui.horizontal(|ui| {
                    ui.label("Text encoding:");
                    egui::ComboBox::from_id_salt("find_enc")
                        .selected_text(if self.find_utf16 {
                            "Unicode (UTF-16 little endian)"
                        } else {
                            "(Editor encoding)"
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.find_utf16, false, "(Editor encoding)");
                            ui.selectable_value(&mut self.find_utf16, true, "Unicode (UTF-16 little endian)");
                        });
                    let mut case_sensitive = !self.find_case_insensitive;
                    if ui.checkbox(&mut case_sensitive, "Case sensitive").clicked() {
                        self.find_case_insensitive = !case_sensitive;
                    }
                });
            }
            FindTab::Integer => {
                ui.horizontal(|ui| {
                    ui.label("Bitwidth:");
                    egui::ComboBox::from_id_salt("find_bits")
                        .selected_text(if self.find_int_bits == 0 {
                            "(any)".to_string()
                        } else {
                            format!("(U)Int{}", self.find_int_bits)
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.find_int_bits, 0, "(any)");
                            for b in [8u32, 16, 24, 32, 64] {
                                ui.selectable_value(&mut self.find_int_bits, b, format!("(U)Int{b}"));
                            }
                        });
                    ui.label("Byte order:");
                    egui::ComboBox::from_id_salt("find_endian")
                        .selected_text(if self.find_endian == Endian::Little {
                            "Little endian (Intel, AMD64, ...)"
                        } else {
                            "Big endian (Motorola, SPARC, ...)"
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.find_endian, Endian::Little, "Little endian (Intel, AMD64, ...)");
                            ui.selectable_value(&mut self.find_endian, Endian::Big, "Big endian (Motorola, SPARC, ...)");
                        });
                });
            }
            FindTab::Float => {
                ui.horizontal(|ui| {
                    ui.label("Floating point type:");
                    for (kind, label) in [
                        (FloatKind::F32, "Single (float32), 4 bytes"),
                        (FloatKind::Real48, "Real, 6 bytes"),
                        (FloatKind::F64, "Double (float64), 8 bytes"),
                        (FloatKind::Float80, "Extended (float80), 10 bytes"),
                    ] {
                        ui.radio_value(&mut self.find_float_kind, kind, label);
                    }
                });
            }
            FindTab::Hex => {}
        }
        ui.horizontal(|ui| {
            ui.label("Search direction:");
            ui.radio_value(&mut self.find_direction, FindDirection::All, "All");
            ui.radio_value(&mut self.find_direction, FindDirection::Forward, "Forward");
            ui.radio_value(&mut self.find_direction, FindDirection::Backward, "Backward");
        });
    }

    fn show_dialogs(&mut self, ctx: &egui::Context) {
        // Find / Replace
        if self.find_open {
            let mut open = true;
            egui::Window::new("Find")
                .open(&mut open)
                .show(ctx, |ui| {
                    self.find_tabs_ui(ui, false);
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            if self.do_find_direction() {
                                self.find_open = false;
                            }
                        }
                        if ui.button("Search all").clicked() {
                            self.do_search_all();
                        }
                        if ui.button("Cancel").clicked() {
                            self.find_open = false;
                        }
                    });
                    if !self.find_status.is_empty() {
                        ui.label(&self.find_status);
                    }
                });
            if !open {
                self.find_open = false;
            }
        }

        // Replace
        if self.replace_open {
            let mut open = true;
            egui::Window::new("Replace")
                .open(&mut open)
                .show(ctx, |ui| {
                    self.find_tabs_ui(ui, true);
                    ui.checkbox(&mut self.replace_prompt, "Prompt on replace");
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            if self.do_replace() {
                                self.replace_open = false;
                            }
                        }
                        if ui.button("Replace all").clicked() {
                            self.do_replace_all();
                        }
                        if ui.button("Cancel").clicked() {
                            self.replace_open = false;
                        }
                    });
                    if !self.find_status.is_empty() {
                        ui.label(&self.find_status);
                    }
                });
            if !open {
                self.replace_open = false;
            }
        }

        // Prompt-on-replace confirmation
        if let Some((s, e, repl)) = self.replace_pending.clone() {
            egui::Window::new("Replace?")
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label(format!("Replace the occurrence at offset 0x{s:X}?"));
                    ui.horizontal(|ui| {
                        if ui.button("Replace").clicked() {
                            self.replace_pending = None;
                            self.apply_replace_range(s, e, repl.clone());
                        }
                        if ui.button("Skip").clicked() {
                            self.replace_pending = None;
                            self.do_find_direction();
                        }
                        if ui.button("Cancel").clicked() {
                            self.replace_pending = None;
                        }
                    });
                });
        }

        // File tools: Split
        if self.split_open {
            let mut open = true;
            egui::Window::new("Split file").open(&mut open).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("File to split:");
                    ui.add(egui::TextEdit::singleline(&mut self.split_src).desired_width(320.0));
                    if ui.button("...").clicked() {
                        if let Some(p) = rfd::FileDialog::new().set_title("File to split").pick_file() {
                            self.split_src = p.display().to_string();
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Base name for partial files (incl. path):");
                    ui.add(egui::TextEdit::singleline(&mut self.split_base).desired_width(320.0));
                    if ui.button("...").clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .set_title("Base name for partial files")
                            .set_file_name("part")
                            .save_file()
                        {
                            self.split_base = p.display().to_string();
                        }
                    }
                });
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.label("Naming pattern for partial files");
                    ui.radio_value(&mut self.split_numbered, true, "Number consecutively");
                    ui.radio_value(&mut self.split_numbered, false, "Prompt for name");
                });
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.label("Size of partial files");
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("split_preset")
                            .selected_text(if self.split_preset == 0 {
                                "Custom".to_string()
                            } else {
                                SPLIT_PRESETS[self.split_preset - 1].0.to_string()
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.split_preset, 0, "Custom");
                                for (i, (label, _)) in SPLIT_PRESETS.iter().enumerate() {
                                    ui.selectable_value(&mut self.split_preset, i + 1, *label);
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        let enabled = self.split_preset == 0;
                        ui.add_enabled(enabled, egui::TextEdit::singleline(&mut self.split_custom).desired_width(120.0));
                        egui::ComboBox::from_id_salt("split_unit")
                            .selected_text(SPLIT_UNITS[self.split_unit].0)
                            .show_ui(ui, |ui| {
                                for (i, (label, _)) in SPLIT_UNITS.iter().enumerate() {
                                    ui.selectable_value(&mut self.split_unit, i, *label);
                                }
                            });
                    });
                });
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        let src = std::path::PathBuf::from(&self.split_src);
                        let part_size = if self.split_preset == 0 {
                            let v: u64 = self.split_custom.trim().parse().unwrap_or(0);
                            v.saturating_mul(SPLIT_UNITS[self.split_unit].1)
                        } else {
                            SPLIT_PRESETS[self.split_preset - 1].1
                        };
                        let base = std::path::PathBuf::from(&self.split_base);
                        let len = std::fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
                        if part_size == 0 || len == 0 {
                            self.error_text = Some("Enter a file and a part size greater than zero.".into());
                        } else {
                            let count = split_part_count(len, part_size);
                            let guessed = split_part_names(&base, count);
                            let mut names: Vec<std::path::PathBuf> = Vec::new();
                            let mut cancelled = false;
                            if self.split_numbered {
                                names = guessed;
                            } else {
                                for g in &guessed {
                                    let fname = g.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                                    match rfd::FileDialog::new()
                                        .set_title("Name for partial file")
                                        .set_directory(g.parent().unwrap_or(std::path::Path::new(".")))
                                        .set_file_name(fname)
                                        .save_file()
                                    {
                                        Some(p) => names.push(p),
                                        None => {
                                            cancelled = true;
                                            break;
                                        }
                                    }
                                }
                            }
                            if cancelled {
                                self.status_message = "Split cancelled".into();
                            } else {
                                match split_file(&src, part_size, &names) {
                                    Ok(written) => {
                                        self.status_message = format!("Split into {} part(s)", written.len());
                                        self.split_open = false;
                                    }
                                    Err(e) => self.error_text = Some(format!("Split failed:\n{e}")),
                                }
                            }
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.split_open = false;
                    }
                });
            });
            if !open {
                self.split_open = false;
            }
        }

        // File tools: Concatenate
        if self.concat_open {
            let mut open = true;
            egui::Window::new("Concatenate files").open(&mut open).show(ctx, |ui| {
                ui.label("File list (in order of concatenation)");
                ui.horizontal(|ui| {
                    egui::ScrollArea::vertical()
                        .max_width(460.0)
                        .max_height(150.0)
                        .show(ui, |ui| {
                            for (i, p) in self.concat_files.clone().iter().enumerate() {
                                if ui
                                    .selectable_label(self.concat_selected == Some(i), p.display().to_string())
                                    .clicked()
                                {
                                    self.concat_selected = Some(i);
                                }
                            }
                        });
                    ui.vertical(|ui| {
                        let sel = self.concat_selected;
                        let can_up = sel.map(|i| i > 0).unwrap_or(false);
                        let can_down = sel.map(|i| i + 1 < self.concat_files.len()).unwrap_or(false);
                        if ui.add_enabled(can_up, egui::Button::new("Up")).clicked() {
                            if let Some(i) = sel {
                                self.concat_files.swap(i - 1, i);
                                self.concat_selected = Some(i - 1);
                            }
                        }
                        if ui.add_enabled(can_down, egui::Button::new("Down")).clicked() {
                            if let Some(i) = sel {
                                self.concat_files.swap(i, i + 1);
                                self.concat_selected = Some(i + 1);
                            }
                        }
                    });
                });
                ui.horizontal(|ui| {
                    if ui.button("Add...").clicked() {
                        if let Some(picked) = rfd::FileDialog::new().set_title("Add files").pick_files() {
                            self.concat_files.extend(picked);
                        }
                    }
                    if ui
                        .add_enabled(self.concat_selected.is_some(), egui::Button::new("Delete"))
                        .clicked()
                    {
                        if let Some(i) = self.concat_selected.take() {
                            if i < self.concat_files.len() {
                                self.concat_files.remove(i);
                            }
                        }
                    }
                    if ui.button("Clear").clicked() {
                        self.concat_files.clear();
                        self.concat_selected = None;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Output file name:");
                    ui.add(egui::TextEdit::singleline(&mut self.concat_output).desired_width(320.0));
                    if ui.button("...").clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .set_title("Output file name")
                            .set_file_name("concatenated.bin")
                            .save_file()
                        {
                            self.concat_output = p.display().to_string();
                        }
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        match concatenate_files(
                            &self.concat_files,
                            std::path::Path::new(&self.concat_output),
                        ) {
                            Ok(n) => {
                                self.status_message = format!("Concatenated into {} ({n} bytes)", self.concat_output);
                                self.concat_open = false;
                            }
                            Err(e) => self.error_text = Some(format!("Concatenate failed:\n{e}")),
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.concat_open = false;
                    }
                });
            });
            if !open {
                self.concat_open = false;
            }
        }

        // File tools: Shredder (passes configuration)
        if self.shredder_open {
            let mut open = true;
            egui::Window::new("Wipe securely (Shredder)").open(&mut open).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label("Passes");
                        egui::ScrollArea::vertical().max_height(110.0).show(ui, |ui| {
                            for (i, p) in self.shredder_passes.clone().iter().enumerate() {
                                let label = match p {
                                    WipePass::Hex(bytes) => bytes
                                        .iter()
                                        .map(|b| format!("{b:02X}"))
                                        .collect::<Vec<_>>()
                                        .join(" "),
                                    WipePass::Random(lo, hi) => format!("Random bytes ({lo}-{hi})"),
                                };
                                if ui
                                    .selectable_label(self.shredder_pass_selected == Some(i), label)
                                    .clicked()
                                {
                                    self.shredder_pass_selected = Some(i);
                                    match p {
                                        WipePass::Hex(bytes) => {
                                            self.shred_random = false;
                                            self.shred_hex = bytes
                                                .iter()
                                                .map(|b| format!("{b:02X}"))
                                                .collect::<Vec<_>>()
                                                .join(" ");
                                        }
                                        WipePass::Random(lo, hi) => {
                                            self.shred_random = true;
                                            self.shred_lo = lo.to_string();
                                            self.shred_hi = hi.to_string();
                                        }
                                    }
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            if ui.button("Add").clicked() {
                                let parsed = if self.shred_random {
                                    let lo: u8 = self.shred_lo.trim().parse().unwrap_or(0);
                                    let hi: u8 = self.shred_hi.trim().parse().unwrap_or(255);
                                    if lo <= hi {
                                        Ok(WipePass::Random(lo, hi))
                                    } else {
                                        Err("random range minimum must not exceed maximum".to_string())
                                    }
                                } else {
                                    parse_hex_pattern(self.shred_hex.trim())
                                        .map(WipePass::Hex)
                                        .map_err(|e| e)
                                };
                                match parsed {
                                    Ok(pass) => {
                                        self.shredder_passes.push(pass);
                                        self.shredder_pass_selected =
                                            Some(self.shredder_passes.len() - 1);
                                    }
                                    Err(e) => self.error_text = Some(format!("Invalid pass pattern:\n{e}")),
                                }
                            }
                            if ui
                                .add_enabled(self.shredder_pass_selected.is_some(), egui::Button::new("Delete"))
                                .clicked()
                            {
                                if let Some(i) = self.shredder_pass_selected.take() {
                                    if i < self.shredder_passes.len() {
                                        self.shredder_passes.remove(i);
                                    }
                                }
                            }
                        });
                    });
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.label("Fill pattern of pass");
                        ui.radio_value(&mut self.shred_random, false, "Hex-values:");
                        ui.add_enabled(
                            !self.shred_random,
                            egui::TextEdit::singleline(&mut self.shred_hex).desired_width(160.0),
                        );
                        ui.radio_value(&mut self.shred_random, true, "Random bytes:");
                        ui.horizontal(|ui| {
                            ui.label("Range (decimal):");
                            ui.add_enabled(
                                self.shred_random,
                                egui::TextEdit::singleline(&mut self.shred_lo).desired_width(50.0),
                            );
                            ui.label("-");
                            ui.add_enabled(
                                self.shred_random,
                                egui::TextEdit::singleline(&mut self.shred_hi).desired_width(50.0),
                            );
                        });
                    });
                });
                ui.label("Preset deletion methods");
                ui.horizontal(|ui| {
                    if ui.button("Zerobytes").clicked() {
                        self.shredder_passes = vec![WipePass::Hex(vec![0x00])];
                        self.shredder_pass_selected = Some(0);
                    }
                    if ui.button("DoD Sanitizing").clicked() {
                        self.shredder_passes = vec![
                            WipePass::Hex(vec![0x00]),
                            WipePass::Hex(vec![0xFF]),
                            WipePass::Random(0, 255),
                        ];
                        self.shredder_pass_selected = Some(0);
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        if self.shredder_passes.is_empty() {
                            self.error_text = Some("No passes configured.".into());
                        } else {
                            self.shredder_confirm_open = true;
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.shredder_open = false;
                    }
                });
            });
            if !open {
                self.shredder_open = false;
            }
        }

        // Shredder destructive confirmation
        if self.shredder_confirm_open {
            let mut open = true;
            egui::Window::new("Delete files (IRREVOCABLY)")
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Delete {} file(s) irrevocably, overwriting them with {} pass(es) first?",
                        self.shredder_files.len(),
                        self.shredder_passes.len()
                    ));
                    ui.horizontal(|ui| {
                        if ui.button("Delete").clicked() {
                            let mut errs = Vec::new();
                            for f in self.shredder_files.clone() {
                                if let Err(e) = wipe_file(&f, &self.shredder_passes) {
                                    errs.push(format!("{}: {e}", f.display()));
                                }
                            }
                            self.shredder_confirm_open = false;
                            self.shredder_open = false;
                            if errs.is_empty() {
                                self.status_message = "Files wiped securely".into();
                            } else {
                                self.error_text = Some(errs.join("\n"));
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            self.shredder_confirm_open = false;
                        }
                    });
                });
            if !open {
                self.shredder_confirm_open = false;
            }
        }

        // Data comparison setup
        if self.compare_open {
            let mut open = true;
            egui::Window::new("Compare").open(&mut open).show(ctx, |ui| {
                ui.label("1. Data source:");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.compare_src1).desired_width(340.0));
                    if ui.button("...").clicked() {
                        if let Some(p) = rfd::FileDialog::new().set_title("1. Data source").pick_file() {
                            self.compare_src1 = p.display().to_string();
                        }
                    }
                });
                ui.label("2. Data source:");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.compare_src2).desired_width(340.0));
                    if ui.button("...").clicked() {
                        if let Some(p) = rfd::FileDialog::new().set_title("2. Data source").pick_file() {
                            self.compare_src2 = p.display().to_string();
                        }
                    }
                });
                ui.horizontal(|ui| {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.label("Window arrangement");
                        ui.radio_value(&mut self.compare_vertical, true, "Tile vertically");
                        ui.radio_value(&mut self.compare_vertical, false, "Tile horizontally");
                    });
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.label("Scope");
                        ui.radio_value(&mut self.compare_scope_selected, false, "All");
                        ui.radio_value(&mut self.compare_scope_selected, true, "Selected data");
                    });
                });
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        self.start_compare();
                    }
                    if ui.button("Cancel").clicked() {
                        self.compare_open = false;
                    }
                });
            });
            if !open {
                self.compare_open = false;
            }
        }

        // Go to offset
        if self.goto_open {
            let mut open = true;
            egui::Window::new("Go to")
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Offset:");
                        let resp = ui.add(egui::TextEdit::singleline(&mut self.goto_text).desired_width(220.0));
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            self.do_goto();
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.goto_base, OffsetBase::Hex, "hex");
                        ui.radio_value(&mut self.goto_base, OffsetBase::Decimal, "dec");
                        ui.radio_value(&mut self.goto_base, OffsetBase::Octal, "oct");
                    });
                    ui.label("Offset relative to");
                    ui.radio_value(&mut self.goto_relative, GotoRelative::Begin, "begin");
                    ui.radio_value(&mut self.goto_relative, GotoRelative::Current, "current offset");
                    ui.radio_value(&mut self.goto_relative, GotoRelative::End, "end (backwards)");
                    ui.label(&self.goto_error);
                    if ui.button("OK").clicked() {
                        self.do_goto();
                    }
                });
            if !open {
                self.goto_open = false;
            }
        }

        // Insert bytes
        if self.insert_open {
            let mut open = true;
            egui::Window::new("Insert bytes")
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.label("Pattern (hex), repeated to reach the byte count:");
                    ui.add(egui::TextEdit::singleline(&mut self.pattern_text).desired_width(260.0));
                    ui.horizontal(|ui| {
                        ui.label("Byte count:");
                        ui.add(egui::TextEdit::singleline(&mut self.insert_count_text).desired_width(120.0));
                    });
                    ui.label(&self.pattern_error);
                    if ui.button("Insert").clicked() {
                        self.do_insert_bytes();
                    }
                });
            if !open {
                self.insert_open = false;
            }
        }

        // Fill selection (HxD: multi-pass dialog, same pass model as
        // the Shredder; field edits commit live into the selected pass)
        if self.fill_open {
            let mut open = true;
            let mut do_ok = false;
            egui::Window::new("Fill selection")
                .open(&mut open)
                .default_width(540.0)
                .default_height(240.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(175.0);
                            ui.label("Passes");
                            egui::ScrollArea::vertical().max_height(110.0).show(ui, |ui| {
                                for (i, _p) in self.fill_passes.clone().iter().enumerate() {
                                    if ui
                                        .selectable_label(
                                            self.fill_pass_selected == Some(i),
                                            format!("{}. pass", i + 1),
                                        )
                                        .clicked()
                                    {
                                        let _ = self.commit_fill_fields();
                                        self.fill_pass_selected = Some(i);
                                        self.load_fill_fields();
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                if ui.button("Add").clicked() {
                                    if self.commit_fill_fields().is_ok() {
                                        let new_pass = self
                                            .fill_pass_selected
                                            .and_then(|i| self.fill_passes.get(i).cloned())
                                            .unwrap_or(WipePass::Hex(vec![0]));
                                        self.fill_passes.push(new_pass);
                                        self.fill_pass_selected =
                                            Some(self.fill_passes.len() - 1);
                                        self.load_fill_fields();
                                    }
                                }
                                let can_delete = self.fill_pass_selected.is_some()
                                    && self.fill_passes.len() > 1;
                                if ui
                                    .add_enabled(can_delete, egui::Button::new("Delete"))
                                    .clicked()
                                {
                                    if let Some(i) = self.fill_pass_selected.take() {
                                        if i < self.fill_passes.len() {
                                            self.fill_passes.remove(i);
                                        }
                                        self.fill_pass_selected = if self.fill_passes.is_empty() {
                                            None
                                        } else {
                                            Some(i.min(self.fill_passes.len() - 1))
                                        };
                                        self.load_fill_fields();
                                    }
                                }
                            });
                        });
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                          ui.vertical(|ui| {
                            ui.label("Fill pattern of pass");
                            let r_hex = ui.radio_value(&mut self.fill_random, false, "Hex-values:");
                            let resp_hex = ui.add_enabled(
                                !self.fill_random,
                                egui::TextEdit::singleline(&mut self.fill_hex).desired_width(220.0),
                            );
                            let r_rnd = ui.radio_value(&mut self.fill_random, true, "Random bytes:");
                            let mut resp_lo = None;
                            let mut resp_hi = None;
                            ui.horizontal(|ui| {
                                ui.label("Range (decimal):");
                                resp_lo = Some(ui.add_enabled(
                                    self.fill_random,
                                    egui::TextEdit::singleline(&mut self.fill_lo).desired_width(50.0),
                                ));
                                ui.label("-");
                                resp_hi = Some(ui.add_enabled(
                                    self.fill_random,
                                    egui::TextEdit::singleline(&mut self.fill_hi).desired_width(50.0),
                                ));
                            });
                            if r_hex.changed()
                                || r_rnd.changed()
                                || resp_hex.changed()
                                || resp_lo.map(|r| r.changed()).unwrap_or(false)
                                || resp_hi.map(|r| r.changed()).unwrap_or(false)
                            {
                                let _ = self.commit_fill_fields();
                            }
                            if let Err(e) = self.parse_fill_fields() {
                                ui.label(egui::RichText::new(e).color(egui::Color32::RED));
                            }
                          });
                        });
                    });
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_min_width(500.0);
                        ui.label("Preset deletion methods");
                        ui.horizontal(|ui| {
                            if ui.button("Zerobytes").clicked() {
                                self.fill_passes = fill_preset_passes(false);
                                self.fill_pass_selected = Some(0);
                                self.load_fill_fields();
                            }
                            if ui.button("DoD Sanitizing").clicked() {
                                self.fill_passes = fill_preset_passes(true);
                                self.fill_pass_selected = Some(0);
                                self.load_fill_fields();
                            }
                        });
                    });
                    if !self.pattern_error.is_empty() {
                        ui.label(egui::RichText::new(self.pattern_error.clone()).color(egui::Color32::RED));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Cancel").clicked() {
                            self.fill_open = false;
                        }
                        if ui.button("OK").clicked() {
                            do_ok = true;
                        }
                    });
                });
            if !open {
                self.fill_open = false;
            } else if do_ok {
                self.do_fill_passes();
            }
        }

        // Checksums
        if self.checksums_open {
            let mut open = true;
            egui::Window::new("Checksums")
                .open(&mut open)
                .default_width(520.0)
                .show(ctx, |ui| {
                    ui.label(if self.checksum_scope.is_empty() {
                        "Selection, or whole file if nothing is selected".to_string()
                    } else {
                        self.checksum_scope.clone()
                    });
                    if self.checksum_rx.is_some() {
                        ui.label("Calculating...");
                    } else if ui.button("Calculate").clicked() {
                        self.spawn_checksums();
                    }
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        egui::Grid::new("checksums").num_columns(2).striped(true).show(ui, |ui| {
                            for (label, value) in &self.checksum_results {
                                ui.label(label);
                                ui.add(egui::Label::new(value.clone()).selectable(true));
                                ui.end_row();
                            }
                        });
                    });
                });
            if !open {
                self.checksums_open = false;
            }
        }

        // Statistics
        if self.stats_open {
            let mut open = true;
            egui::Window::new("Statistics")
                .open(&mut open)
                .default_width(560.0)
                .show(ctx, |ui| {
                    ui.label(if self.stats_scope.is_empty() {
                        "Selection, or whole file if nothing is selected".to_string()
                    } else {
                        self.stats_scope.clone()
                    });
                    match &self.stats_freq {
                        None => {
                            ui.label(if self.stats_rx.is_some() { "Calculating..." } else { "No data yet" });
                        }
                        Some(freq) => {
                            let ent = entropy(freq);
                            ui.label(format!("Shannon entropy: {ent:.4} bits/byte"));
                            let (rect, _resp) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 180.0),
                                egui::Sense::hover(),
                            );
                            let painter = ui.painter_at(rect);
                            let max = *freq.iter().max().unwrap_or(&0) as f32;
                            let bw = rect.width() / 256.0;
                            for (i, &c) in freq.iter().enumerate() {
                                if c == 0 || max == 0.0 {
                                    continue;
                                }
                                let h = (c as f32 / max) * rect.height();
                                let x = rect.min.x + i as f32 * bw;
                                let r = egui::Rect::from_min_max(
                                    egui::pos2(x, rect.max.y - h),
                                    egui::pos2(x + bw.max(1.0), rect.max.y),
                                );
                                painter.rect_filled(r, 0.0, egui::Color32::from_rgb(40, 90, 200));
                            }
                            painter.rect_stroke(
                                rect,
                                0.0,
                                egui::Stroke::new(1.0_f32, egui::Color32::GRAY),
                                egui::StrokeKind::Inside,
                            );
                            // top 10
                            let mut pairs: Vec<(usize, u64)> = freq
                                .iter()
                                .enumerate()
                                .filter(|(_, &c)| c > 0)
                                .map(|(i, &c)| (i, c))
                                .collect();
                            pairs.sort_by_key(|&(_, c)| std::cmp::Reverse(c));
                            for (b, c) in pairs.iter().take(10) {
                                let ch = hhd_core::encoding::display_char(*b as u8, self.charset);
                                ui.label(format!("0x{b:02X} '{ch}'  {c}"));
                            }
                        }
                    }
                    if ui.button("Recalculate").clicked() {
                        self.spawn_stats();
                    }
                });
            if !open {
                self.stats_open = false;
            }
        }

        // Confirm size change (HxD modal prompt)
        if self.confirm_size_open {
            let mut open = true;
            egui::Window::new("Confirm")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("?").strong().size(28.0).color(egui::Color32::WHITE).background_color(egui::Color32::from_rgb(30, 100, 200)));
                        ui.label("This operation changes the file-size. Do you want to proceed?");
                    });
                    ui.checkbox(&mut self.confirm_size_dont_ask, "Do not ask this question again");
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            self.apply_pending_size();
                        }
                        if ui.button("Cancel").clicked() {
                            self.cancel_pending_size();
                        }
                    });
                    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.cancel_pending_size();
                    }
                    // Enter activates the default (OK) button, like HxD
                    if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                        self.apply_pending_size();
                    }
                });
            if !open {
                self.cancel_pending_size();
            }
        }

        // Select block (status-bar Block/Length panels / Edit menu)
        if self.select_block_open {
            let mut open = true;
            egui::Window::new("Select block")
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Start-offset:");
                        ui.add(egui::TextEdit::singleline(&mut self.block_from).desired_width(160.0));
                    });
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.block_use_length, false, "End-offset:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.block_to)
                                .desired_width(140.0)
                                .hint_text("FF"),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.block_use_length, true, "Length:");
                        ui.label("(in the selected base)");
                    });
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.block_base, OffsetBase::Hex, "hex");
                        ui.radio_value(&mut self.block_base, OffsetBase::Decimal, "dec");
                        ui.radio_value(&mut self.block_base, OffsetBase::Octal, "oct");
                    });
                    ui.label(&self.block_error);
                    if ui.button("Select").clicked() {
                        self.do_select_block();
                    }
                });
            if !open {
                self.select_block_open = false;
            }
        }

        // About
        if self.about_open {
            let mut open = true;
            egui::Window::new("About HHD")
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.heading("HHD Hex Editor");
                    ui.label("A clean-room clone of the HxD hex editor workflow, written in Rust.");
                    ui.label("Backend: hhd-core (document/search/inspector/checksums/formats).");
                    ui.label("Frontend: hhd-app (egui/eframe). No HxD code or assets are used.");
                    ui.label("Study reference: HxD 2.5.0.0 by Maël Hörz (readme/changelog in its install folder).");
                    ui.label("Shortcuts: Ctrl+O open, Ctrl+S save, Ctrl+Shift+S save as, Ctrl+Z/Y undo/redo,");
                    ui.label("Ctrl+F find, F3 / Shift+F3 next/previous, Ctrl+G go to, Ctrl+A select all,");
                    ui.label("Tab switch hex/text column, Ins toggle overwrite/insert,");
                    ui.label("Ctrl+0-9 go to bookmark, Ctrl+Shift+0-9 set bookmark.");
                });
            if !open {
                self.about_open = false;
            }
        }

        // Options (Extras > Options): edits a draft Settings copy;
        // OK applies + persists, Cancel/close discards.
        if self.options_open {
            if self.options_draft.is_none() {
                self.options_draft = Some(self.current_settings());
            }
            let mut open = true;
            let mut apply = false;
            let mut discard = false;
            egui::Window::new("Options")
                .open(&mut open)
                .default_width(700.0)
                .show(ctx, |ui| {
                    let Some(draft) = self.options_draft.as_mut() else { return };
                    ui.horizontal(|ui| {
                        for (i, label) in ["General", "View", "Format", "Data inspector", "Export"].iter().enumerate() {
                            if ui.selectable_label(self.options_page == i, *label).clicked() {
                                self.options_page = i;
                            }
                        }
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                        match self.options_page {
                            0 => {
                                ui.label("Theme:");
                                ui.horizontal(|ui| {
                                    ui.selectable_value(&mut draft.theme, "default".to_string(), "Default");
                                    ui.selectable_value(&mut draft.theme, "light".to_string(), "Light");
                                    ui.selectable_value(&mut draft.theme, "dark".to_string(), "Dark");
                                });
                                ui.checkbox(&mut draft.open_maximized, "Open maximized (applies at next launch)");
                                ui.checkbox(&mut draft.parallel_instances, "Allow parallel instances (stored; multiple HHD processes are permitted)");
                                ui.checkbox(&mut draft.create_backup, "Create backup (.bak) before overwriting a file");
                                ui.checkbox(&mut draft.ask_on_size_change, "Ask before operations that change the file size");
                                ui.label("Configuration file:");
                                ui.horizontal(|ui| {
                                    ui.selectable_value(&mut draft.config_mode, "preserve".to_string(), "Preserve configuration");
                                    ui.selectable_value(&mut draft.config_mode, "reset".to_string(), "Reset configuration on exit");
                                });
                            }
                            1 => {
                                ui.checkbox(&mut draft.adapt_width, "Adapt to window width");
                                ui.checkbox(&mut draft.show_inspector, "Show data inspector");
                                ui.horizontal(|ui| {
                                    ui.label("Bytes per row:");
                                    ui.add(egui::DragValue::new(&mut draft.bytes_per_row).range(1..=4096));
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Byte group size:");
                                    for v in [1usize, 2, 4, 8, 16] {
                                        ui.selectable_value(&mut draft.byte_group, v, format!("{v}"));
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Text encoding:");
                                    egui::ComboBox::from_id_salt("opt_charset")
                                        .selected_text(draft.charset.label())
                                        .show_ui(ui, |ui| {
                                            for cs in TextCharset::ALL {
                                                ui.selectable_value(&mut draft.charset, cs, cs.label());
                                            }
                                        });
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Offset base:");
                                    ui.selectable_value(&mut draft.offset_base, OffsetBase::Hex, "Hexadecimal");
                                    ui.selectable_value(&mut draft.offset_base, OffsetBase::Decimal, "Decimal");
                                    ui.selectable_value(&mut draft.offset_base, OffsetBase::Octal, "Octal");
                                });
                                ui.checkbox(&mut draft.hex_upper, "Uppercase hex digits");
                                ui.horizontal(|ui| {
                                    ui.label("Visible columns:");
                                    ui.selectable_value(&mut draft.visible_columns, VisibleColumns::Both, "Hex and text");
                                    ui.selectable_value(&mut draft.visible_columns, VisibleColumns::HexOnly, "Hex only");
                                    ui.selectable_value(&mut draft.visible_columns, VisibleColumns::TextOnly, "Text only");
                                });
                            }
                            2 => {
                                fn color_row(ui: &mut egui::Ui, label: &str, col: &mut [u8; 4], bold: Option<&mut bool>) {
                                    ui.horizontal(|ui| {
                                        ui.label(label);
                                        let mut c = egui::Color32::from_rgba_unmultiplied(col[0], col[1], col[2], col[3]);
                                        if ui.color_edit_button_srgba(&mut c).changed() {
                                            *col = [c.r(), c.g(), c.b(), c.a()];
                                        }
                                        if let Some(b) = bold {
                                            ui.checkbox(b, "Bold");
                                        }
                                    });
                                }
                                color_row(ui, "Offsets and header:", &mut draft.fmt_offset_fg, Some(&mut draft.fmt_offset_bold));
                                color_row(ui, "Hex & text:", &mut draft.fmt_data_fg, Some(&mut draft.fmt_data_bold));
                                color_row(ui, "Hex (odd columns):", &mut draft.fmt_data_odd_fg, Some(&mut draft.fmt_data_odd_bold));
                                color_row(ui, "Modified data:", &mut draft.fmt_modified_fg, Some(&mut draft.fmt_modified_bold));
                                color_row(ui, "Selection background:", &mut draft.fmt_sel_bg, None);
                                color_row(ui, "Selection foreground:", &mut draft.fmt_sel_fg, None);
                                ui.separator();
                                ui.horizontal(|ui| {
                                    ui.label("Font size (0 = automatic):");
                                    ui.add(egui::DragValue::new(&mut draft.font_size).range(0.0..=32.0).speed(0.5));
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Font family name (info):");
                                    ui.add(egui::TextEdit::singleline(&mut draft.font_family).desired_width(220.0));
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Font file (TTF/OTF, optional):");
                                    ui.add(egui::TextEdit::singleline(&mut draft.font_path).desired_width(300.0));
                                    if ui.button("...").clicked() {
                                        if let Some(p) = rfd::FileDialog::new()
                                            .set_title("Font file")
                                            .add_filter("Font", &["ttf", "otf"])
                                            .pick_file()
                                        {
                                            draft.font_path = p.display().to_string();
                                        }
                                    }
                                });
                                ui.label("Leave the font file empty to use the built-in monospace font.");
                            }
                            3 => {
                                let labels = inspector_type_labels();
                                // Effective order: saved order first, then the rest canonically.
                                let mut effective: Vec<String> = draft
                                    .inspector_order
                                    .iter()
                                    .filter(|l| labels.contains(l))
                                    .cloned()
                                    .collect();
                                for l in &labels {
                                    if !effective.contains(l) {
                                        effective.push(l.clone());
                                    }
                                }
                                ui.horizontal(|ui| {
                                    ui.label("Visible");
                                    ui.label("Type");
                                    ui.label("Display name");
                                    ui.label("Order");
                                });
                                ui.separator();
                                let mut swap: Option<(usize, usize)> = None;
                                for (i, label) in effective.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        let mut visible = !draft.inspector_hidden.iter().any(|h| h == label);
                                        if ui.checkbox(&mut visible, "").changed() {
                                            if visible {
                                                draft.inspector_hidden.retain(|h| h != label);
                                            } else if !draft.inspector_hidden.contains(label) {
                                                draft.inspector_hidden.push(label.clone());
                                            }
                                        }
                                        ui.label(label.as_str());
                                        let ridx = match draft.inspector_renames.iter().position(|(k, _)| k == label) {
                                            Some(p) => p,
                                            None => {
                                                draft.inspector_renames.push((label.clone(), String::new()));
                                                draft.inspector_renames.len() - 1
                                            }
                                        };
                                        ui.add(
                                            egui::TextEdit::singleline(&mut draft.inspector_renames[ridx].1)
                                                .desired_width(150.0)
                                                .hint_text("default name"),
                                        );
                                        if ui.small_button("Up").clicked() && i > 0 {
                                            swap = Some((i, i - 1));
                                        }
                                        if ui.small_button("Down").clicked() && i + 1 < effective.len() {
                                            swap = Some((i, i + 1));
                                        }
                                    });
                                }
                                if let Some((a, b)) = swap {
                                    effective.swap(a, b);
                                    draft.inspector_order = effective.clone();
                                }
                                if ui.button("Reset data inspector").clicked() {
                                    draft.inspector_hidden.clear();
                                    draft.inspector_order.clear();
                                    draft.inspector_renames.clear();
                                }
                            }
                            _ => {
                                ui.horizontal(|ui| {
                                    ui.label("Intel HEX bytes per line:");
                                    ui.add(egui::DragValue::new(&mut draft.export_intel_bpl).range(1..=255));
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Motorola S-Record bytes per line:");
                                    ui.add(egui::DragValue::new(&mut draft.export_srecord_bpl).range(1..=250));
                                });
                                ui.checkbox(&mut draft.export_src_chars_mode, "Limit C-array export by characters per line (otherwise by bytes)");
                                ui.horizontal(|ui| {
                                    ui.label("C export characters per line:");
                                    ui.add_enabled(
                                        draft.export_src_chars_mode,
                                        egui::DragValue::new(&mut draft.export_src_chars).range(6..=100_000).speed(4.0),
                                    );
                                });
                                ui.horizontal(|ui| {
                                    ui.label("C export bytes per line:");
                                    ui.add_enabled(
                                        !draft.export_src_chars_mode,
                                        egui::DragValue::new(&mut draft.export_src_bytes).range(1..=4096),
                                    );
                                });
                            }
                        }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            apply = true;
                        }
                        if ui.button("Cancel").clicked() {
                            discard = true;
                        }
                    });
                });
            if apply {
                if let Some(d) = self.options_draft.take() {
                    self.apply_settings(&d);
                    self.save_settings();
                }
                self.options_open = false;
            } else if discard || !open {
                self.options_draft = None;
                self.options_open = false;
            }
        }

        // Error
        if let Some(err) = self.error_text.clone() {
            let mut open = true;
            egui::Window::new("HxD")
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label(err);
                    if ui.button("OK").clicked() {
                        self.error_text = None;
                    }
                });
            if !open {
                self.error_text = None;
            }
        }

        // Warning (e.g. clipboard NUL filtering on text copy)
        if let Some(warn) = self.warning_text.clone() {
            let mut open = true;
            egui::Window::new("Warning")
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.set_max_width(430.0);
                    ui.label(warn);
                    if ui.button("OK").clicked() {
                        self.warning_text = None;
                    }
                });
            if !open {
                self.warning_text = None;
            }
        }

        // Confirm close / quit
        if let Some(kind) = self.confirm {
            let mut open = true;
            let title = match kind {
                ConfirmKind::Tab(_) => "Save changes?",
                ConfirmKind::All => "Exit HHD?",
                ConfirmKind::CloseAll => "Close all documents?",
            };
            let msg = match kind {
                ConfirmKind::Tab(_) => "This document has unsaved changes. Save before closing?",
                ConfirmKind::All => "Some documents have unsaved changes. Save before exiting?",
                ConfirmKind::CloseAll => "Some documents have unsaved changes. Save before closing all?",
            };
            egui::Window::new(title)
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label(msg);
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() {
                            self.confirm = None;
                            let ok = match kind {
                                ConfirmKind::Tab(i) => {
                                    let saved = if self.active == i {
                                        self.save_active()
                                    } else {
                                        // save that tab by activating it temporarily
                                        let prev = self.active;
                                        self.active = i;
                                        let r = self.save_active();
                                        self.active = prev;
                                        r
                                    };
                                    if saved {
                                        self.close_tab_now(i);
                                        true
                                    } else {
                                        false
                                    }
                                }
                                ConfirmKind::All => self.save_all_tabs(),
                                ConfirmKind::CloseAll => {
                                    if self.save_all_tabs() {
                                        self.close_all_now();
                                        true
                                    } else {
                                        false
                                    }
                                }
                            };
                            if ok && matches!(kind, ConfirmKind::All) {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                        if ui.button("Discard").clicked() {
                            self.confirm = None;
                            match kind {
                                ConfirmKind::Tab(i) => self.close_tab_now(i),
                                ConfirmKind::All => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                                ConfirmKind::CloseAll => self.close_all_now(),
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            self.confirm = None;
                        }
                    });
                });
            if !open {
                self.confirm = None;
            }
        }
    }

    fn do_select_block(&mut self) {
        let len = self.active_tab().map(|t| t.doc.len()).unwrap_or(0);
        let base = self.block_base;
        let from = match parse_base_value(&self.block_from, base) {
            Ok(v) if v <= len => v,
            Ok(_) => {
                self.block_error = format!("start offset is past the end (length {})", fmt_offset(len, base));
                return;
            }
            Err(e) => {
                self.block_error = e;
                return;
            }
        };
        let end_excl = if self.block_use_length {
            match parse_base_value(&self.block_to, base) {
                Ok(n) if n > 0 => (from + n).min(len),
                _ => {
                    self.block_error = "Enter a positive length".into();
                    return;
                }
            }
        } else {
            match parse_base_value(&self.block_to, base) {
                Ok(to) => (to + 1).min(len),
                Err(e) => {
                    self.block_error = e;
                    return;
                }
            }
        };
        if end_excl <= from {
            self.block_error = "End is before the start".into();
            return;
        }
        let bpr = self.bytes_per_row;
        if let Some(t) = self.active_tab_mut() {
            t.select_range(from, end_excl);
            t.ensure_visible(bpr);
        }
        self.select_block_open = false;
    }

    fn do_goto(&mut self) {
        let (caret, len) = self
            .active_tab()
            .map(|t| (t.caret, t.doc.len()))
            .unwrap_or((0, 0));
        let base = self.goto_base;
        let raw = self.goto_text.trim();
        let (sign, digits) = if let Some(r) = raw.strip_prefix('-') {
            (-1i128, r.trim())
        } else if let Some(r) = raw.strip_prefix('+') {
            (1i128, r.trim())
        } else {
            (1i128, raw)
        };
        let target: Result<Offset, String> = (|| {
            let mag = parse_base_value(digits, base)?;
            let t: i128 = match self.goto_relative {
                GotoRelative::Begin => {
                    if sign < 0 {
                        return Err(format!(
                            "offset -{} is before the start (absolute {})",
                            fmt_offset(mag, base),
                            fmt_offset(mag, base)
                        ));
                    }
                    mag as i128
                }
                GotoRelative::Current => caret as i128 + sign * mag as i128,
                // HxD probed: end-relative counts back from the LAST
                // byte (End+0 -> len-1, End+0x10 -> len-1-0x10).
                GotoRelative::End => len as i128 - 1 - mag as i128,
            };
            if !(0..=len as i128).contains(&t) {
                return Err(format!(
                    "computed offset {} is outside the data (length {}); relative {}, absolute {}",
                    fmt_offset(t.max(0) as u64, base),
                    fmt_offset(len, base),
                    fmt_offset(mag, base),
                    fmt_offset(t.max(0) as u64, base)
                ));
            }
            Ok(t as u64)
        })();
        match target {
            Ok(off) => {
                let bpr = self.bytes_per_row;
                if let Some(t) = self.active_tab_mut() {
                    t.move_to(off, bpr, false);
                }
                self.goto_open = false;
            }
            Err(e) => self.goto_error = e,
        }
    }

    fn do_insert_bytes(&mut self) {
        let pat = match parse_hex_pattern(self.pattern_text.trim()) {
            Ok(p) if !p.is_empty() => p,
            _ => {
                self.pattern_error = "Enter a valid hex pattern, e.g. DE AD".into();
                return;
            }
        };
        let count: u64 = match self.insert_count_text.trim().parse() {
            Ok(v) if v > 0 => v,
            _ => {
                self.pattern_error = "Byte count must be greater than 0".into();
                return;
            }
        };
        if count > 16 * 1024 * 1024 {
            self.pattern_error = "Byte count is too large for this operation".into();
            return;
        }
        let mut data = Vec::with_capacity(count as usize);
        while (data.len() as u64) < count {
            let take = (pat.len() as u64).min(count - data.len() as u64) as usize;
            data.extend_from_slice(&pat[..take]);
        }
        let (sel, caret_pos) = match self.active_tab() {
            Some(t) => (t.selection_range(), t.caret.min(t.doc.len())),
            None => return,
        };
        let start = sel.map(|(s, _)| s).unwrap_or(caret_pos);
        let op: Box<dyn FnOnce(&mut Tab)> = Box::new(move |t: &mut Tab| {
            t.close_nibble_group();
            t.doc.set_edit_hint(start, 0);
            t.doc.begin_group();
            if let Some((s, e)) = sel {
                let _ = t.doc.delete(s, e - s);
            }
            let pos = start.min(t.doc.len());
            let _ = t.doc.insert(pos, &data);
            t.doc.end_group();
            t.caret = pos;
            t.anchor = None;
            t.nibble_pos = 0;
        });
        self.confirm_size(op);
        self.insert_open = false;
    }

    /// Parse the Fill dialog's current pattern fields into a pass.
    fn parse_fill_fields(&self) -> Result<WipePass, String> {
        if self.fill_random {
            let lo: u8 = self
                .fill_lo
                .trim()
                .parse()
                .map_err(|_| "Random range bounds must be numbers (0-255)".to_string())?;
            let hi: u8 = self
                .fill_hi
                .trim()
                .parse()
                .map_err(|_| "Random range bounds must be numbers (0-255)".to_string())?;
            if lo > hi {
                return Err("Random range minimum must not exceed maximum".into());
            }
            Ok(WipePass::Random(lo, hi))
        } else {
            let p = parse_hex_pattern(self.fill_hex.trim())?;
            if p.is_empty() {
                return Err("Enter a valid hex pattern, e.g. 00 FF".into());
            }
            Ok(WipePass::Hex(p))
        }
    }

    /// Write the dialog fields back into the selected pass (when valid).
    fn commit_fill_fields(&mut self) -> Result<(), String> {
        let pass = self.parse_fill_fields()?;
        if let Some(i) = self.fill_pass_selected {
            if i < self.fill_passes.len() {
                self.fill_passes[i] = pass;
            }
        }
        Ok(())
    }

    /// Load the selected pass's values into the dialog fields.
    fn load_fill_fields(&mut self) {
        let Some(i) = self.fill_pass_selected else { return };
        let Some(p) = self.fill_passes.get(i).cloned() else { return };
        match p {
            WipePass::Hex(bytes) => {
                self.fill_random = false;
                self.fill_hex = bytes
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            WipePass::Random(lo, hi) => {
                self.fill_random = true;
                self.fill_lo = lo.to_string();
                self.fill_hi = hi.to_string();
            }
        }
    }

    /// Apply all Fill passes sequentially over the selection as one
    /// undo group (HxD multi-pass fill).
    fn do_fill_passes(&mut self) {
        if let Err(e) = self.commit_fill_fields() {
            self.pattern_error = e;
            return;
        }
        if self.fill_passes.is_empty() {
            self.pattern_error = "No passes configured".into();
            return;
        }
        let passes = self.fill_passes.clone();
        let Some(tab) = self.active_tab_mut() else { return };
        match tab.selection_range() {
            Some((s, e)) => {
                tab.close_nibble_group();
                tab.doc.set_edit_hint(s, 0);
                tab.doc.begin_group();
                let mut rng = FillRng::new(s);
                for pass in &passes {
                    match pass {
                        WipePass::Hex(pat) => {
                            let _ = tab.doc.fill(s, e - s, pat);
                        }
                        WipePass::Random(lo, hi) => {
                            let mut pos = s;
                            let mut remaining = e - s;
                            while remaining > 0 {
                                let want = remaining.min(64 * 1024);
                                let buf: Vec<u8> =
                                    (0..want).map(|_| rng.byte(*lo, *hi)).collect();
                                let _ = tab.doc.overwrite(pos, &buf);
                                pos += want;
                                remaining -= want;
                            }
                        }
                    }
                }
                tab.doc.end_group();
                // HxD probed: selection cleared, caret at the range end.
                tab.caret = e.min(tab.doc.len());
                tab.anchor = None;
                tab.nibble_pos = 0;
                self.fill_open = false;
            }
            None => {
                self.pattern_error = "Select a block first (click-drag or Shift+arrows)".into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_with(data: &[u8]) -> App {
        let mut app = App::new(Vec::new());
        // App::new loads machine settings (hhd.jsonc) -- tests must not
        // depend on the developer machine's persisted preferences.
        app.confirm_size_suppress = false;
        app.tabs[0].doc = HexDocument::from_memory(data.to_vec());
        app.tabs[0].caret = 0;
        app
    }

    #[test]
    fn hex_typing_overwrites_and_advances() {
        let mut app = app_with(&[0x00, 0x11, 0x22]);
        app.type_hex_digit(0xF);
        // HxD: first digit writes the high nibble immediately (low nibble
        // preserved), caret moves between the nibbles
        assert_eq!(app.tabs[0].caret, 0);
        assert_eq!(app.tabs[0].nibble_pos, 1);
        assert_eq!(app.tabs[0].doc.byte_at(0).unwrap(), Some(0xF0));
        app.type_hex_digit(0xF);
        assert_eq!(app.tabs[0].doc.read_range(0, 3).unwrap(), vec![0xFF, 0x11, 0x22]);
        assert_eq!(app.tabs[0].caret, 1);
        assert_eq!(app.tabs[0].nibble_pos, 0);
        assert!(app.tabs[0].doc.is_modified());
        // HxD undo is per nibble: FF -> F0 -> 00, hint inside the pair
        assert_eq!(app.tabs[0].doc.undo(), Some(Some((0, 1))));
        assert_eq!(app.tabs[0].doc.read_range(0, 3).unwrap(), vec![0xF0, 0x11, 0x22]);
        assert_eq!(app.tabs[0].doc.undo(), Some(Some((0, 1))));
        assert_eq!(app.tabs[0].doc.read_range(0, 3).unwrap(), vec![0x00, 0x11, 0x22]);
    }

    #[test]
    fn hex_typing_preserves_other_nibble() {
        let mut app = app_with(&[0x1B, 0x22]);
        app.type_hex_digit(0x5);
        assert_eq!(app.tabs[0].doc.byte_at(0).unwrap(), Some(0x5B));
        app.type_hex_digit(0x7);
        assert_eq!(app.tabs[0].doc.byte_at(0).unwrap(), Some(0x57));
        assert_eq!(app.tabs[0].caret, 1);
    }

    #[test]
    fn insert_mode_hex_typing_is_gated() {
        let mut app = app_with(&[0x00, 0x11, 0x22]);
        app.tabs[0].insert_mode = true;
        app.type_hex_digit(0xC);
        // first digit in Insert mode asks about the size change (HxD)
        assert!(app.confirm_size_open);
        assert_eq!(app.tabs[0].doc.len(), 3);
        app.apply_pending_size();
        assert_eq!(app.tabs[0].doc.read_range(0, 4).unwrap(), vec![0xC0, 0x00, 0x11, 0x22]);
        assert_eq!((app.tabs[0].caret, app.tabs[0].nibble_pos), (0, 1));
        app.type_hex_digit(0xC);
        assert_eq!(app.tabs[0].doc.read_range(0, 4).unwrap(), vec![0xCC, 0x00, 0x11, 0x22]);
        assert_eq!((app.tabs[0].caret, app.tabs[0].nibble_pos), (1, 0));
        // per-nibble undo: CC -> C0 (inserted byte stays), then byte removed
        assert_eq!(app.tabs[0].doc.undo(), Some(Some((0, 1))));
        assert_eq!(app.tabs[0].doc.read_range(0, 4).unwrap(), vec![0xC0, 0x00, 0x11, 0x22]);
        assert_eq!(app.tabs[0].doc.undo(), Some(Some((0, 1))));
        assert_eq!(app.tabs[0].doc.read_range(0, 3).unwrap(), vec![0x00, 0x11, 0x22]);
    }

    #[test]
    fn delete_is_gated_by_size_confirmation() {
        let mut app = app_with(b"abc");
        app.request_delete(1, 1, 1);
        assert!(app.confirm_size_open);
        assert_eq!(app.tabs[0].doc.read_range(0, 3).unwrap(), b"abc");
        app.apply_pending_size();
        assert_eq!(app.tabs[0].doc.read_range(0, 2).unwrap(), b"ac");
        assert_eq!(app.tabs[0].caret, 1);
    }

    #[test]
    fn backspace_delete_ignored_between_nibbles() {
        // HxD: with the caret between the nibbles of a byte, plain
        // Backspace/Delete (no selection) do nothing.
        let mut app = app_with(b"abcd");
        app.tabs[0].caret = 1;
        app.tabs[0].nibble_pos = 1;
        app.delete_byte_fallback(true);
        app.delete_byte_fallback(false);
        assert!(!app.confirm_size_open);
        assert_eq!(app.tabs[0].doc.read_range(0, 4).unwrap(), b"abcd");
        assert_eq!(app.tabs[0].caret, 1);
        // At a byte boundary both keys delete (size-change gated).
        app.tabs[0].nibble_pos = 0;
        app.delete_byte_fallback(true);
        assert!(app.confirm_size_open);
        app.apply_pending_size();
        assert_eq!(app.tabs[0].doc.read_range(0, 3).unwrap(), b"acd");
        app.tabs[0].caret = 1;
        app.tabs[0].nibble_pos = 0;
        app.delete_byte_fallback(false);
        assert!(app.confirm_size_open);
        app.apply_pending_size();
        assert_eq!(app.tabs[0].doc.read_range(0, 2).unwrap(), b"cd");
    }

    #[test]
    fn slot_navigation_matches_hxd() {
        let mut app = app_with(&vec![0u8; 4096]);
        let t = &mut app.tabs[0];
        t.ctrl_right(16, false);
        assert_eq!((t.caret, t.nibble_pos), (0, 1));
        t.ctrl_right(16, false);
        assert_eq!((t.caret, t.nibble_pos), (1, 0));
        t.ctrl_left(16, false);
        assert_eq!((t.caret, t.nibble_pos), (0, 1));
        t.plain_left(16, false); // nibble1 -> nibble0, same byte
        assert_eq!((t.caret, t.nibble_pos), (0, 0));
        t.plain_right(16, false);
        assert_eq!((t.caret, t.nibble_pos), (1, 0));
        t.ctrl_right(16, false);
        assert_eq!((t.caret, t.nibble_pos), (1, 1));
        t.plain_right(16, false); // nibble1 -> next byte nibble0
        assert_eq!((t.caret, t.nibble_pos), (2, 0));
        t.move_vertical(true, 16, false);
        assert_eq!((t.caret, t.nibble_pos), (18, 0));
        t.ctrl_right(16, false);
        t.move_vertical(true, 16, false); // preserves nibble slot
        assert_eq!((t.caret, t.nibble_pos), (34, 1));
        t.move_home(16, false);
        assert_eq!((t.caret, t.nibble_pos), (32, 0));
        t.move_end(16, false); // after the last byte of the row
        assert_eq!((t.caret, t.nibble_pos), (48, 0));
        t.move_to(0, 16, false);
        t.move_page(true, 16, false);
        assert_eq!(t.caret, 16 * t.visible_rows);
    }

    #[test]
    fn text_typing_and_insert_mode() {
        let mut app = app_with(b"abc");
        app.tabs[0].column = Column::Text;
        app.type_byte(b'X');
        assert_eq!(app.tabs[0].doc.read_range(0, 3).unwrap(), b"Xbc");
        app.tabs[0].insert_mode = true;
        app.tabs[0].caret = 1;
        app.type_byte(b'Y');
        // inserting changes the file size: gated by the confirmation
        assert!(app.confirm_size_open);
        assert_eq!(app.tabs[0].doc.read_range(0, 3).unwrap(), b"Xbc");
        app.apply_pending_size();
        assert_eq!(app.tabs[0].doc.read_range(0, 4).unwrap(), b"XYbc");
    }

    #[test]
    fn typing_over_selection_replaces_it() {
        let mut app = app_with(b"abcdef");
        app.tabs[0].select_range(2, 5); // "cde"
        app.type_byte(b'Z');
        // overwrite mode: selection is deleted, then 'Z' overwrites at caret
        assert_eq!(app.tabs[0].doc.read_range(0, 3).unwrap(), b"abZ");
        // one undo restores the whole group
        let _ = app.tabs[0].doc.undo();
        assert_eq!(app.tabs[0].doc.read_range(0, 6).unwrap(), b"abcdef");
    }

    #[test]
    fn shift_movement_selects() {
        // HxD caret-position semantics: extending onto byte 9 at nibble 0
        // selects bytes 5..9 (the caret byte is not included yet).
        let mut app = app_with(&[0u8; 64]);
        app.tabs[0].move_to(5, 16, false);
        app.tabs[0].move_to(9, 16, true);
        assert_eq!(app.tabs[0].selection_range(), Some((5, 9)));
        app.tabs[0].move_to(2, 16, true);
        assert_eq!(app.tabs[0].selection_range(), Some((2, 5)));
        app.tabs[0].move_to(0, 16, false);
        assert_eq!(app.tabs[0].selection_range(), None);
    }

    #[test]
    fn find_selects_match() {
        let mut app = app_with(b"hello world hello");
        app.find_text = "world".into();
        app.find_tab = FindTab::Text;
        app.do_find(true, true);
        assert_eq!(app.tabs[0].selection_range(), Some((6, 11)));
        assert!(app.find_status.contains("Found"));
    }

    #[test]
    fn find_utf16_and_integer_float_tabs() {
        // UTF-16LE text search
        let mut data = b"xx".to_vec();
        data.extend("quick".encode_utf16().flat_map(|u| u.to_le_bytes()));
        let mut app = app_with(&data);
        app.find_tab = FindTab::Text;
        app.find_text = "quick".into();
        app.find_utf16 = true;
        app.do_find(true, true);
        assert_eq!(app.tabs[0].selection_range(), Some((2, 12)));

        // Integer (any): value 10 matches the Int8 byte 0x0A at offset 10
        let mut app = app_with(&(0u8..=255).collect::<Vec<u8>>());
        app.find_tab = FindTab::Integer;
        app.find_int_text = "10".into();
        app.find_int_bits = 0;
        app.do_find(true, true);
        assert_eq!(app.tabs[0].selection_range(), Some((10, 11)));

        // Float64 1.5 (little endian)
        let mut data: Vec<u8> = (0u8..=255).collect();
        data.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xF8, 0x3F]);
        let mut app = app_with(&data);
        app.find_tab = FindTab::Float;
        app.find_float_text = "1.5".into();
        app.find_float_kind = FloatKind::F64;
        app.do_find(true, true);
        assert_eq!(app.tabs[0].selection_range(), Some((256, 264)));
    }

    #[test]
    fn replace_prompt_defers_until_confirmed() {
        let mut app = app_with(b"the quick brown");
        app.find_tab = FindTab::Text;
        app.find_text = "quick".into();
        app.replace_text = "slow".into();
        app.replace_prompt = true;
        app.do_find(true, true);
        assert_eq!(app.tabs[0].selection_range(), Some((4, 9)));
        // Prompt on: do_replace defers instead of applying
        assert!(!app.do_replace());
        let (s, e, repl) = app.replace_pending.take().unwrap();
        assert_eq!((s, e), (4, 9));
        app.apply_replace_range(s, e, repl);
        // 5->4 byte replacement goes through the size-change confirmation
        app.apply_pending_size();
        assert_eq!(app.tabs[0].doc.read_range(0, 15).unwrap(), b"the slow brown");
    }

    #[test]
    fn replace_integer_and_float_tabs() {
        // Integer (any): 10 -> 20 at offset 0x0A (pattern 0..=255)
        let mut app = app_with(&(0u8..=255).collect::<Vec<u8>>());
        app.find_tab = FindTab::Integer;
        app.find_int_text = "10".into();
        app.replace_text = "20".into();
        app.do_find(true, true);
        assert_eq!(app.tabs[0].selection_range(), Some((10, 11)));
        assert!(app.do_replace());
        assert_eq!(app.tabs[0].doc.byte_at(10).unwrap(), Some(20));

        // Float64: 1.5 -> 2.5
        let mut data: Vec<u8> = (0u8..=255).collect();
        data.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xF8, 0x3F]);
        let mut app = app_with(&data);
        app.find_tab = FindTab::Float;
        app.find_float_text = "1.5".into();
        app.find_float_kind = FloatKind::F64;
        app.replace_text = "2.5".into();
        app.do_find(true, true);
        assert_eq!(app.tabs[0].selection_range(), Some((256, 264)));
        assert!(app.do_replace());
        assert_eq!(
            app.tabs[0].doc.read_range(256, 8).unwrap(),
            vec![0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x40]
        );
    }

    #[test]
    fn search_all_collects_and_selects_last() {
        let mut app = app_with(b"aXbXcX");
        app.find_tab = FindTab::Text;
        app.find_text = "X".into();
        app.do_search_all();
        assert_eq!(app.search_results, vec![(1, 1), (3, 1), (5, 1)]);
        assert!(app.search_results_open);
        assert_eq!(app.tabs[0].selection_range(), Some((5, 6)));
    }

    #[test]
    fn selection_slot_edges() {
        // Caret-position interval model: extending by half-byte slots
        // grows the selection byte-wise at slot boundaries.
        let mut app = app_with(&[0u8; 64]);
        let t = &mut app.tabs[0];
        t.move_to(5, 16, false);
        t.ctrl_right(16, true); // caret (5,1): selects byte 5
        assert_eq!(t.selection_range(), Some((5, 6)));
        t.ctrl_right(16, true); // caret (6,0): boundary, still byte 5 only
        assert_eq!(t.selection_range(), Some((5, 6)));
        t.ctrl_right(16, true); // caret (6,1): bytes 5..7
        assert_eq!(t.selection_range(), Some((5, 7)));
        t.ctrl_left(16, true); // back to (6,0)
        assert_eq!(t.selection_range(), Some((5, 6)));
        t.ctrl_left(16, true); // (5,1)
        assert_eq!(t.selection_range(), Some((5, 6)));
        t.ctrl_left(16, true); // (5,0) == anchor: empty
        assert_eq!(t.selection_range(), None);
    }

    #[test]
    fn find_direction_all_and_backward() {
        let mut app = app_with(b"aXbXcX");
        app.find_tab = FindTab::Text;
        app.find_text = "X".into();
        app.tabs[0].caret = 6;
        app.find_direction = FindDirection::Backward;
        assert!(app.do_find_direction());
        assert_eq!(app.tabs[0].selection_range(), Some((5, 6)));
        app.find_direction = FindDirection::All;
        assert!(app.do_find_direction());
        assert_eq!(app.tabs[0].selection_range(), Some((1, 2)));
    }

    #[test]
    fn search_excerpt_windows() {
        let doc = HexDocument::from_memory((0u8..=255).collect());
        let (pre, main, post, _, _, _) =
            search_excerpt(&doc, 0x80, 1, TextCharset::WindowsAnsi);
        assert_eq!(pre.split(' ').count(), 16);
        assert_eq!(main, "80");
        assert_eq!(post.split(' ').count(), 15);
        let (pre, main, post, _, _, _) =
            search_excerpt(&doc, 2, 1, TextCharset::WindowsAnsi);
        assert_eq!(pre, "00 01");
        assert_eq!(main, "02");
        assert_eq!(post.split(' ').count(), 29);
    }

    #[test]
    fn save_all_and_close_all() {
        let dir = std::env::temp_dir().join("hhd-app-test-saveall");
        std::fs::create_dir_all(&dir).unwrap();
        let p1 = dir.join("a.bin");
        let p2 = dir.join("b.bin");
        std::fs::write(&p1, b"aaaa").unwrap();
        std::fs::write(&p2, b"bbbb").unwrap();
        let mut app = app_with(b"");
        app.tabs.clear();
        app.open_path(p1.clone(), None);
        app.open_path(p2.clone(), None);
        assert_eq!(app.tabs.len(), 2);
        let _ = app.tabs[0].doc.overwrite(0, b"AA");
        let _ = app.tabs[1].doc.overwrite(0, b"BB");
        assert!(app.save_all_tabs());
        assert_eq!(std::fs::read(&p1).unwrap(), b"AAaa");
        assert_eq!(std::fs::read(&p2).unwrap(), b"BBbb");
        app.close_all_now();
        assert_eq!(app.tabs.len(), 1);
        assert!(!app.tabs[0].doc.is_modified());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compare_diffs_and_jump() {
        let mut app = app_with(b"hello world");
        app.tabs.push(Tab::new(HexDocument::from_memory(b"heLLo worLd!".to_vec())));
        let diffs = compute_diffs(&app.tabs[0], &app.tabs[1], None);
        assert_eq!(diffs, vec![2, 3, 9, 11]);
        app.compare = Some(CompareState {
            a: 0,
            b: 1,
            vertical: true,
            diffs,
        });
        app.tabs[0].caret = 0;
        app.compare_jump(true);
        assert_eq!(app.tabs[0].selection_range(), Some((2, 3)));
        assert_eq!(app.tabs[1].selection_range(), Some((2, 3)));
        app.compare_jump(true);
        assert_eq!(app.tabs[0].selection_range(), Some((3, 4)));
        app.compare_jump(false);
        assert_eq!(app.tabs[0].selection_range(), Some((2, 3)));
        // close_tab_now shifts compare indices and clears on involved close
        app.request_close_tab(0);
        // modified? docs are unmodified in memory; close proceeds directly
        assert!(app.compare.is_none() || app.tabs.len() == 1);
    }

    #[test]
    fn goto_end_counts_back_from_last_byte() {
        // HxD probed on a 512-byte file: End+0 -> 0x1FF, End+0x10 ->
        // 0x1EF, End+0x20 -> 0x1DF (i.e. (len-1) - magnitude).
        let mut app = app_with(&vec![0u8; 512]);
        app.goto_base = OffsetBase::Hex;
        app.goto_relative = GotoRelative::End;
        app.goto_text = "0".into();
        app.do_goto();
        assert_eq!(app.tabs[0].caret, 511);
        app.goto_text = "10".into();
        app.do_goto();
        assert_eq!(app.tabs[0].caret, 495);
        app.goto_relative = GotoRelative::Begin;
        app.goto_text = "10".into();
        app.do_goto();
        assert_eq!(app.tabs[0].caret, 16);
    }

    #[test]
    fn font_family_mapping() {
        assert_eq!(font_file_name_for_family("Consolas"), Some("consola.ttf"));
        assert_eq!(font_file_name_for_family("Courier New"), Some("cour.ttf"));
        assert_eq!(font_file_name_for_family("Lucida Console"), Some("lucon.ttf"));
        assert_eq!(
            font_file_name_for_family("Cascadia Code"),
            Some("CascadiaCode.ttf")
        );
        assert_eq!(font_file_name_for_family(""), None);
        assert_eq!(font_file_name_for_family("No Such Font XYZ"), None);
    }

    #[test]
    fn fill_presets_and_field_commit() {
        assert_eq!(fill_preset_passes(false), vec![WipePass::Hex(vec![0x00])]);
        assert_eq!(
            fill_preset_passes(true),
            vec![
                WipePass::Hex(vec![0x00]),
                WipePass::Hex(vec![0xFF]),
                WipePass::Random(0, 255)
            ]
        );
        let mut app = app_with(&[1, 2, 3, 4]);
        app.fill_passes = vec![WipePass::Hex(vec![0])];
        app.fill_pass_selected = Some(0);
        app.fill_random = false;
        app.fill_hex = "FF 00".into();
        app.commit_fill_fields().unwrap();
        assert_eq!(app.fill_passes[0], WipePass::Hex(vec![0xFF, 0x00]));
        // Invalid hex leaves the pass unchanged and errors.
        app.fill_hex = "ZZ".into();
        assert!(app.commit_fill_fields().is_err());
        assert_eq!(app.fill_passes[0], WipePass::Hex(vec![0xFF, 0x00]));
        // Random with lo > hi errors.
        app.fill_random = true;
        app.fill_lo = "10".into();
        app.fill_hi = "5".into();
        assert!(app.commit_fill_fields().is_err());
        app.fill_hi = "20".into();
        app.commit_fill_fields().unwrap();
        assert_eq!(app.fill_passes[0], WipePass::Random(10, 20));
        // load_fill_fields round-trips into the text fields.
        app.fill_pass_selected = Some(0);
        app.load_fill_fields();
        assert!(app.fill_random);
        assert_eq!((app.fill_lo.as_str(), app.fill_hi.as_str()), ("10", "20"));
    }

    #[test]
    fn fill_passes_apply_sequentially_one_undo() {
        let mut app = app_with(&[1, 2, 3, 4, 5]);
        app.tabs[0].select_range(0, 4);
        app.fill_passes = vec![WipePass::Hex(vec![0xFF]), WipePass::Hex(vec![0x00])];
        app.fill_pass_selected = Some(0);
        app.fill_random = false;
        app.fill_hex = "FF".into();
        app.do_fill_passes();
        assert!(!app.fill_open);
        assert_eq!(app.tabs[0].doc.read_range(0, 5).unwrap(), vec![0, 0, 0, 0, 5]);
        assert_eq!(app.tabs[0].caret, 4); // range end, selection cleared (HxD)
        assert!(app.tabs[0].selection_range().is_none());
        // One undo restores the original bytes (single group).
        let _ = app.tabs[0].doc.undo();
        assert_eq!(app.tabs[0].doc.read_range(0, 5).unwrap(), vec![1, 2, 3, 4, 5]);
        // Random pass with lo == hi is deterministic.
        let mut app = app_with(&[9, 9, 9, 9]);
        app.tabs[0].select_range(1, 3);
        app.fill_passes = vec![WipePass::Random(7, 7)];
        app.fill_pass_selected = Some(0);
        app.fill_random = true;
        app.fill_lo = "7".into();
        app.fill_hi = "7".into();
        app.do_fill_passes();
        assert_eq!(app.tabs[0].doc.read_range(0, 4).unwrap(), vec![9, 7, 7, 9]);
    }

    #[test]
    fn copy_format_by_column() {
        assert_eq!(format_copy_hex(&[0xAB, 0x00, 0xFF], true), "AB 00 FF");
        assert_eq!(format_copy_hex(&[0xAB], false), "ab");
        assert_eq!(format_copy_hex(&[], true), "");
        // Text copy: decoded chars raw, controls included as-is.
        assert_eq!(
            format_copy_text(&[0x41, 0x01, 0x80], TextCharset::WindowsAnsi),
            "A\u{1}\u{20AC}"
        );
    }

    #[test]
    fn copy_selection_uses_active_column_and_skips_no_selection() {
        // Clipboard payload is covered by the format_* unit tests; here
        // we assert routing side-effects (status / NUL warning) only --
        // ctx.copy_text retains nothing outside a running egui pass.
        let ctx = egui::Context::default();
        let mut app = app_with(&[0xAB, 0xCD, 0x00, 0x41]);
        // No selection: HxD leaves the clipboard untouched (no caret copy).
        app.copy_selection(&ctx, false);
        assert!(app.status_message.is_empty());
        assert!(app.warning_text.is_none());
        // Hex column copy of 2 bytes: no warning even though data has
        // no NUL in range; status reports the byte count.
        app.tabs[0].select_range(0, 2);
        app.copy_selection(&ctx, false);
        assert_eq!(app.status_message, "Copied 2 byte(s)");
        assert!(app.warning_text.is_none());
        // Text column including a NUL byte: warning dialog is raised.
        app.tabs[0].column = Column::Text;
        app.tabs[0].select_range(0, 4);
        app.copy_selection(&ctx, false);
        assert!(app.warning_text.is_some());
        // Text column without NUL: no warning.
        app.warning_text = None;
        app.tabs[0].select_range(3, 4);
        app.copy_selection(&ctx, false);
        assert!(app.warning_text.is_none());
    }

    #[test]
    fn ctx_menu_move_wraps_and_items_map() {
        assert_eq!(ctx_menu_move(None, 1, 10), Some(0));
        assert_eq!(ctx_menu_move(None, -1, 10), Some(9));
        assert_eq!(ctx_menu_move(Some(0), -1, 10), Some(9));
        assert_eq!(ctx_menu_move(Some(9), 1, 10), Some(0));
        assert_eq!(ctx_menu_move(Some(3), 1, 10), Some(4));
        assert_eq!(ctx_menu_move(Some(3), -1, 10), Some(2));
        assert_eq!(ctx_menu_move(None, 1, 0), None);
        let st = CtxMenuState {
            undo: true,
            cut: false,
            copy: true,
            paste_insert: false,
            paste_write: true,
            delete: true,
            fill: false,
        };
        let items = ctx_menu_items(st);
        assert_eq!(items.len(), CTX_MENU_COUNT);
        assert_eq!(items[0].0, "Undo");
        assert!(items[0].2);
        assert!(!items[1].2); // Cut disabled
        assert!(items[2].2); // Copy enabled
        assert!(!items[3].2 && items[4].2); // paste flags independent
        assert_eq!(items[5].0, "Delete");
        assert!(!items[6].2); // Fill disabled
        assert!(items[7].2 && items[8].2 && items[9].2);
    }

    #[test]
    fn ctx_menu_enablement_matches_hxd_matrix() {
        // No selection, nibble 0, empty clipboard, nothing to undo.
        let s = ctx_menu_state(false, false, false, 0, false);
        assert!(!s.undo && !s.cut && !s.copy && !s.paste_insert && !s.paste_write && !s.fill);
        assert!(s.delete);
        // Between nibbles: Delete disabled (mirrors keyboard rule).
        let s = ctx_menu_state(false, false, false, 1, false);
        assert!(!s.delete);
        // Selection clicked inside: Cut/Copy/Fill/Delete on.
        let s = ctx_menu_state(true, true, true, 1, true);
        assert!(s.undo && s.cut && s.copy && s.fill && s.delete && s.paste_insert && s.paste_write);
        // Selection exists but click outside it: Cut/Copy/Fill off,
        // Delete still on (byte at caret / selection anchor rules).
        let s = ctx_menu_state(true, true, false, 0, false);
        assert!(!s.cut && !s.copy && !s.fill && s.delete);
        let s = ctx_menu_state(true, true, false, 1, false);
        assert!(!s.delete);
    }

    #[test]
    fn inspector_prefs_hide_reorder_rename() {
        let doc = HexDocument::from_memory(vec![1, 2, 3, 4]);
        let rows = inspect(&doc, 0, Endian::Little, false);
        let labels: Vec<String> = rows.iter().map(|r| r.label.clone()).collect();
        assert!(labels.contains(&"GUID".to_string()));
        let mut prefs = apply_inspector_prefs(
            rows.clone(),
            &["GUID".to_string()],
            &["UInt32".to_string(), "Int8".to_string()],
            &[("Int8".to_string(), "Byte".to_string())],
        );
        assert!(!prefs.iter().any(|r| r.label == "GUID"));
        assert_eq!(prefs[0].label, "UInt32");
        assert_eq!(prefs[1].label, "Byte");
        // empty rename keeps the canonical label
        prefs = apply_inspector_prefs(rows, &[], &[], &[("Int8".to_string(), String::new())]);
        assert!(prefs.iter().any(|r| r.label == "Int8"));
    }

    #[test]
    fn offset_hex_case_and_export_line_lengths() {
        assert_eq!(fmt_offset_h(0x2A, OffsetBase::Hex, true), "2A");
        assert_eq!(fmt_offset_h(0x2A, OffsetBase::Hex, false), "2a");
        assert_eq!(fmt_offset(0x2A, OffsetBase::Hex), "2A");
        assert_eq!(fmt_offset_h(42, OffsetBase::Decimal, false), "42");
        assert_eq!(src_bytes_per_line(true, 80, 16), 13);
        assert_eq!(src_bytes_per_line(true, 3, 16), 1);
        assert_eq!(src_bytes_per_line(false, 80, 16), 16);
    }

    #[test]
    fn options_draft_apply_roundtrip() {
        let mut app = app_with(&[1, 2, 3]);
        // isolate from machine settings loaded by App::new
        app.hex_upper = true;
        app.theme = "default".into();
        app.export_intel_bpl = 32;
        app.open_options();
        assert!(app.options_open && app.options_draft.is_some());
        {
            let d = app.options_draft.as_mut().unwrap();
            d.hex_upper = false;
            d.theme = "dark".into();
            d.export_intel_bpl = 7;
            d.inspector_hidden = vec!["GUID".into()];
        }
        // Cancel discards: live state untouched
        app.options_draft = None;
        app.options_open = false;
        assert!(app.hex_upper);
        assert_eq!(app.theme, "default");
        // OK path: apply draft then read back via current_settings
        app.open_options();
        {
            let d = app.options_draft.as_mut().unwrap();
            d.hex_upper = false;
            d.theme = "dark".into();
            d.export_intel_bpl = 7;
            d.inspector_hidden = vec!["GUID".into()];
        }
        let d = app.options_draft.take().unwrap();
        app.apply_settings(&d);
        assert!(!app.hex_upper);
        assert_eq!(app.theme, "dark");
        let back = app.current_settings();
        assert!(!back.hex_upper);
        assert_eq!(back.export_intel_bpl, 7);
        assert_eq!(back.inspector_hidden, vec!["GUID".to_string()]);
        app.options_open = false;
    }
}
