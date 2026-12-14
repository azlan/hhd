//! Binary-template pane (Results dock -> Template tab) for the
//! Wayland frontend: loads a .ksy or DSL template through hhd_core,
//! flattens the decoded field tree and maps a row back to its byte
//! range for hex-view selection. The data model is GUI-free (the
//! tests below cover flattening and range clamping) and mirrors
//! hhd-win32's template_pane.
//!
//! Display limitation (deliberate MVP divergence from hhd-win32):
//! the custom toolkit has no tree widget, so rows render as a flat
//! pre-order list indented by depth -- no expand/collapse.

use hhd_core::template::{parse_template, FieldNode, Template, TemplateTree, TemplateValue};
use std::path::{Path, PathBuf};

/// Longest row label; the rest of the info goes to the status line.
const LABEL_MAX: usize = 160;

/// Above this size, applying a template needs confirmation: the
/// template engine decodes an in-memory `&[u8]`, so the whole document
/// is materialised in RAM (unlike normal editing through the piece
/// table, whose RAM use grows with edits, not file size).
const LARGE_READ_CONFIRM_THRESHOLD: u64 = 256 * 1024 * 1024;

pub fn needs_large_read_confirm(len: u64) -> bool {
    len > LARGE_READ_CONFIRM_THRESHOLD
}

/// Per-tab template state. The tree is a snapshot of the document at
/// apply time; edits afterwards only set `stale` (no auto re-apply,
/// by design -- the user re-applies explicitly).
#[derive(Debug)]
pub struct TemplateState {
    pub path: PathBuf,
    pub template: Template,
    pub tree: TemplateTree,
    /// Flattened rows in pre-order; row index == list row index, so
    /// selection lookups stay O(1).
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

/// One list row for a FieldNode.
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
}

/// Read, parse (by extension) and apply a template to `data`.
/// `.ksy` goes to the Kaitai front-end; any other extension to the
/// line-oriented DSL.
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

/// Path/status line above the list (also flags decode errors and a
/// stale snapshot -- edits after apply only set `stale`).
pub fn summary_line(state: Option<&TemplateState>) -> String {
    match state {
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
    fn selection_range_clamps_to_document() {
        let row = TemplateRow {
            label: String::new(),
            detail: String::new(),
            offset: 8,
            len: 4,
            depth: 0,
            has_children: false,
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
        let dir = std::env::temp_dir().join("hhd-wayland-template-test");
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
        let dir = std::env::temp_dir().join("hhd-wayland-template-test");
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("bad.tpl");
        std::fs::write(&bad, "seq:\n  - nope x\n").unwrap();
        let err = load_template_file(&bad, &[]).unwrap_err();
        assert!(err.contains("line 2"), "{err}");
        let _ = std::fs::remove_file(&bad);
    }

    #[test]
    fn summary_line_flags_errors_and_stale() {
        assert_eq!(summary_line(None), "No template loaded");
        let dir = std::env::temp_dir().join("hhd-wayland-template-test");
        std::fs::create_dir_all(&dir).unwrap();
        let dsl = dir.join("s.tpl");
        std::fs::write(&dsl, "seq:\n  - u1 a\n").unwrap();
        let mut state = load_template_file(&dsl, &[7]).unwrap();
        assert!(summary_line(Some(&state)).ends_with("s.tpl"));
        state.stale = true;
        assert!(summary_line(Some(&state))
            .contains("(document changed - reload the template to refresh)"));
        let _ = std::fs::remove_file(&dsl);
    }
}
