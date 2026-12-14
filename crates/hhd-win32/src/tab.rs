//! Per-document editor state (caret/selection/scroll) implementing
//! the HxD caret model exactly:
//! selection is the byte interval overlapped by anchor..caret slots
//! (end-exclusive), plain arrows move by byte, Ctrl+arrows by nibble.

use hhd_core::document::{HexDocument, Offset};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Hex,
    Text,
}

pub struct Tab {
    /// Unique per-tab identity (stable across index shifts on
    /// close): lets the app notice active-document changes
    /// (checksum pane invalidation) on every activation path.
    pub id: u64,
    pub doc: HexDocument,
    pub caret: Offset,
    pub anchor: Option<Offset>,
    pub anchor_nibble: u8,
    pub nibble_pos: u8,
    /// A doc undo group is open for the nibble pair being typed.
    pub edit_group_open: bool,
    pub column: Column,
    /// RAM view: defined-section starts the user has folded
    /// (header row only; all sections expanded by default).
    pub collapsed_sections: Vec<Offset>,
    pub scroll_row: u64,
    pub visible_rows: u64,
    pub hscroll_bytes: i64,
    pub insert_mode: bool,
    pub bookmarks: [Option<Offset>; 10],
    pub title_override: Option<String>,
    pub editor_focused: bool,
    /// Opened read-only (via --readonly): saves go through Save As.
    pub readonly: bool,
    /// Binary template loaded for this document (Results > Template
    /// pane); the tree is a snapshot flagged `stale` on edits.
    pub template: Option<crate::template_pane::TemplateState>,
}

impl Tab {
    pub fn new(doc: HexDocument) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            doc,
            caret: 0,
            anchor: None,
            anchor_nibble: 0,
            nibble_pos: 0,
            edit_group_open: false,
            column: Column::Hex,
            collapsed_sections: Vec::new(),
            scroll_row: 0,
            visible_rows: 24,
            hscroll_bytes: 0,
            insert_mode: false,
            bookmarks: [None; 10],
            title_override: None,
            editor_focused: true,
            readonly: false,
            template: None,
        }
    }

    pub fn title(&self) -> String {
        let base = if let Some(t) = &self.title_override {
            t.clone()
        } else {
            match self.doc.path() {
                Some(p) => p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Untitled".into()),
                None => "Untitled".into(),
            }
        };
        if self.readonly {
            format!("{base} (read-only)")
        } else {
            base
        }
    }

    /// Window-menu label: HxD lists the full path for file-backed docs
    /// (tab labels stay basename-only via `title()`).
    pub fn menu_title(&self) -> String {
        if self.title_override.is_none() {
            if let Some(p) = self.doc.path() {
                return p.display().to_string();
            }
        }
        self.title()
    }

    pub fn column_label(&self) -> &'static str {
        match self.column {
            Column::Hex => "Hex",
            Column::Text => "Text",
        }
    }

    /// (start, end_exclusive) selection, HxD caret-position model.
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
            self.caret = end_exclusive - 1;
            self.nibble_pos = 1;
        } else {
            self.caret = start;
            self.nibble_pos = 0;
        }
    }

    /// Like `select_range` but the caret rests at the range start
    /// (anchor at the end) — HxD's resting caret for find hits,
    /// select-all/select-block, and word selection.
    pub fn select_range_caret_first(&mut self, start: Offset, end_exclusive: Offset) {
        self.close_nibble_group();
        self.anchor_nibble = 0;
        self.nibble_pos = 0;
        self.caret = start;
        if end_exclusive > start {
            self.anchor = Some(end_exclusive);
        } else {
            self.anchor = None;
        }
    }

    pub fn close_nibble_group(&mut self) {
        if self.edit_group_open {
            self.doc.end_group();
            self.edit_group_open = false;
        }
    }

    pub fn slot(&self) -> i128 {
        self.caret as i128 * 2 + self.nibble_pos as i128
    }

    fn apply_slot_move(&mut self, new_caret: Offset, new_pos: u8, extend: bool, bpr: usize) {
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
        self.ensure_visible(bpr);
    }

    fn set_slot(&mut self, slot: i128, extend: bool, bpr: usize) {
        let max_slot = self.doc.len() as i128 * 2;
        let slot = slot.clamp(0, max_slot);
        self.apply_slot_move((slot / 2) as u64, (slot % 2) as u8, extend, bpr);
    }

    pub fn move_to(&mut self, offset: Offset, bpr: usize, extend: bool) {
        self.apply_slot_move(offset, 0, extend, bpr);
    }

    /// Move caret to `offset` and centre its row in the viewport
    /// (Go-to behaviour), clamped to the document's scroll range.
    pub fn move_to_centered(&mut self, offset: Offset, bpr: usize) {
        self.move_to(offset, bpr, false);
        let vis = self.visible_rows.max(1);
        let row = self.disp_row_of(bpr, self.caret);
        let total = self.disp_total_rows(bpr).max(1);
        let max_scroll = total.saturating_sub(vis);
        self.scroll_row = row.saturating_sub(vis / 2).min(max_scroll);
    }

    // RAM view helpers: next/prev byte that is not inside an
    // undefined run (unmapped VA is never shown or walked).
    fn ram_skipped(&self, pos: Offset) -> bool {
        self.doc.is_undefined(pos)
    }

    pub fn section_expanded(&self, run_start: Offset) -> bool {
        !self.collapsed_sections.contains(&run_start)
    }

    /// Toggle one mapped section folded/unfolded. `pos` may be
    /// any offset inside the section. Returns true when toggled.
    pub fn toggle_section_at(&mut self, pos: Offset, bpr: usize) -> bool {
        let Some((s, _)) = self.doc.defined_range_at(pos) else {
            return false;
        };
        if let Some(i) = self.collapsed_sections.iter().position(|&g| g == s) {
            self.collapsed_sections.remove(i);
        } else {
            self.collapsed_sections.push(s);
            self.collapsed_sections.sort_unstable();
        }
        // Collapsing can shrink the total below the scroll row.
        let total = self.disp_total_rows(bpr);
        let max_scroll = total.saturating_sub(self.visible_rows.max(1));
        if self.scroll_row > max_scroll {
            self.scroll_row = max_scroll;
        }
        self.ensure_visible(bpr);
        true
    }

    fn ram_next_defined(&self, from: Offset) -> Offset {
        let len = self.doc.len();
        let mut t = from.saturating_add(1);
        while t < len && self.ram_skipped(t) {
            t += 1;
        }
        t
    }

    fn ram_prev_defined(&self, from: Offset) -> Offset {
        let mut t = from;
        while t > 0 {
            t -= 1;
            if !self.ram_skipped(t) {
                return t;
            }
        }
        0
    }

    pub fn plain_right(&mut self, bpr: usize, extend: bool) {
        if self.doc.is_ram() {
            let t = self.ram_next_defined(self.caret);
            self.apply_slot_move(t, 0, extend, bpr);
            return;
        }
        self.apply_slot_move(self.caret + 1, 0, extend, bpr);
    }

    pub fn plain_left(&mut self, bpr: usize, extend: bool) {
        if self.doc.is_ram() {
            if self.nibble_pos == 1 {
                self.apply_slot_move(self.caret, 0, extend, bpr);
            } else {
                let t = self.ram_prev_defined(self.caret);
                self.apply_slot_move(t, 0, extend, bpr);
            }
            return;
        }
        if self.nibble_pos == 1 {
            self.apply_slot_move(self.caret, 0, extend, bpr);
        } else {
            self.apply_slot_move(self.caret.saturating_sub(1), 0, extend, bpr);
        }
    }

    pub fn ctrl_right(&mut self, bpr: usize, extend: bool) {
        if self.doc.is_ram() {
            if self.nibble_pos == 0 && !self.ram_skipped(self.caret) {
                self.apply_slot_move(self.caret, 1, extend, bpr);
            } else {
                let t = self.ram_next_defined(self.caret);
                self.apply_slot_move(t, 0, extend, bpr);
            }
            return;
        }
        let s = self.slot() + 1;
        self.set_slot(s, extend, bpr);
    }

    pub fn ctrl_left(&mut self, bpr: usize, extend: bool) {
        if self.doc.is_ram() {
            if self.nibble_pos == 1 {
                self.apply_slot_move(self.caret, 0, extend, bpr);
            } else {
                let t = self.ram_prev_defined(self.caret);
                self.apply_slot_move(t, 1, extend, bpr);
            }
            return;
        }
        let s = self.slot() - 1;
        self.set_slot(s, extend, bpr);
    }

    /// RAM view: move by display rows (unmapped VA has no rows;
    /// folded sections contribute only their header row).
    fn ram_move_display_rows(&mut self, delta_rows: i64, bpr: usize, extend: bool) {
        let bpru = bpr.max(1) as u64;
        let total = self.disp_total_rows(bpr);
        if total == 0 {
            return;
        }
        let cur = self.disp_row_of(bpr, self.caret);
        let target_disp = (cur as i64 + delta_rows).clamp(0, total.saturating_sub(1) as i64) as u64;
        if let Some(row_start) = self.doc.display_row_offset_exp(bpru, target_disp, &self.collapsed_sections) {
            let col = self.caret % bpru;
            let mut target = row_start + col;
            // Clamp into the defined range overlapping this row.
            if let Some((s, l)) = self
                .doc
                .defined_ranges()
                .into_iter()
                .find(|(s, l)| row_start >= *s && row_start < s + l)
            {
                target = target.min(s + l);
            }
            let pos = self.nibble_pos;
            self.apply_slot_move(target, pos, extend, bpr);
        }
    }

    pub fn move_vertical(&mut self, down: bool, bpr: usize, extend: bool) {
        if self.doc.is_ram() {
            self.ram_move_display_rows(if down { 1 } else { -1 }, bpr, extend);
            return;
        }
        let bpru = bpr.max(1) as u64;
        let target = if down {
            self.caret + bpru
        } else {
            self.caret.saturating_sub(bpru)
        };
        let pos = self.nibble_pos;
        self.apply_slot_move(target, pos, extend, bpru as usize);
    }

    pub fn move_home(&mut self, bpr: usize, extend: bool) {
        if self.doc.is_ram() {
            let disp = self.disp_row_of(bpr, self.caret);
            let row_start = self.va_row_start(bpr, disp);
            self.apply_slot_move(row_start, 0, extend, bpr);
            return;
        }
        let bpru = bpr.max(1) as u64;
        let row_start = (self.caret / bpru) * bpru;
        self.apply_slot_move(row_start, 0, extend, bpr);
    }

    /// HxD End: caret moves to *after* the last byte of the row.
    pub fn move_end(&mut self, bpr: usize, extend: bool) {
        if self.doc.is_ram() {
            let bpru = bpr.max(1) as u64;
            let disp = self.disp_row_of(bpr, self.caret);
            let row_start = self.va_row_start(bpr, disp);
            let mut target = row_start + bpru;
            if let Some((s, l)) = self
                .doc
                .defined_ranges()
                .into_iter()
                .find(|(s, l)| row_start >= *s && row_start < s + l)
            {
                target = target.min(s + l);
            }
            self.apply_slot_move(target, 0, extend, bpr);
            return;
        }
        let bpru = bpr.max(1) as u64;
        let row_start = (self.caret / bpru) * bpru;
        self.apply_slot_move(row_start + bpru, 0, extend, bpr);
    }

    pub fn move_page(&mut self, down: bool, bpr: usize, extend: bool) {
        if self.doc.is_ram() {
            let delta = self.visible_rows.max(1) as i64;
            self.ram_move_display_rows(if down { delta } else { -delta }, bpr, extend);
            return;
        }
        let bpru = bpr.max(1) as u64;
        let delta = bpru * self.visible_rows.max(1);
        let target = if down {
            self.caret + delta
        } else {
            self.caret.saturating_sub(delta)
        };
        let pos = self.nibble_pos;
        self.apply_slot_move(target, pos, extend, bpr);
    }

    /// Display row for a VA offset (RAM docs fold undefined rows:
    /// display rows count defined VA rows only; file docs: VA row).
    pub fn disp_row_of(&self, bpr: usize, off: Offset) -> u64 {
        if self.doc.is_ram() {
            self.doc
                .offset_display_row_exp(bpr.max(1) as u64, off, &self.collapsed_sections)
        } else {
            off / bpr.max(1) as u64
        }
    }

    /// VA start of a display row.
    pub fn va_row_start(&self, bpr: usize, disp_row: u64) -> Offset {
        if self.doc.is_ram() {
            self.doc
                .display_row_offset_exp(bpr.max(1) as u64, disp_row, &self.collapsed_sections)
                .unwrap_or(self.doc.len())
        } else {
            disp_row * bpr.max(1) as u64
        }
    }

    /// True when display row `disp_row` is a folded-range header.
    pub fn is_header_row(&self, bpr: usize, disp_row: u64) -> bool {
        self.doc.is_ram()
            && self
                .doc
                .display_row_is_header_exp(bpr.max(1) as u64, disp_row, &self.collapsed_sections)
    }

    pub fn disp_total_rows(&self, bpr: usize) -> u64 {
        if self.doc.is_ram() {
            self.doc
                .display_row_count_exp(bpr.max(1) as u64, &self.collapsed_sections)
        } else if self.doc.len() == 0 {
            1
        } else {
            self.doc.len().div_ceil(bpr.max(1) as u64)
        }
    }

    pub fn ensure_visible(&mut self, bpr: usize) {
        let row = self.disp_row_of(bpr, self.caret);
        let vis = self.visible_rows.max(1);
        if row < self.scroll_row {
            self.scroll_row = row;
        } else if row >= self.scroll_row + vis {
            self.scroll_row = row + 1 - vis;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_model_matches_hxd() {
        let mut t = Tab::new(HexDocument::from_memory(b"Hello".to_vec()));
        assert_eq!(t.selection_range(), None);
        t.ctrl_right(16, true); // extend onto fresh byte at nibble 0? slot 1
        // anchor 0@slot0, caret slot1 -> selection covers byte 0
        assert_eq!(t.selection_range(), Some((0, 1)));
        let mut t2 = Tab::new(HexDocument::from_memory(b"Hello".to_vec()));
        t2.plain_right(16, true);
        assert_eq!(t2.selection_range(), Some((0, 1)));
    }

    #[test]
    fn move_to_centered_scrolls_target_mid_viewport() {
        let mut t = Tab::new(HexDocument::from_memory(vec![0u8; 0x10000]));
        t.visible_rows = 10;
        t.move_to_centered(0x800, 16);
        assert_eq!(t.caret, 0x800);
        assert_eq!(t.scroll_row, 0x80 - 5);
        // clamped at the start...
        t.move_to_centered(0x10, 16);
        assert_eq!(t.scroll_row, 0);
        // ...and at EOF (total rows 0x1000, max scroll 0x1000-10)
        t.move_to_centered(0x10000, 16);
        assert_eq!(t.scroll_row, 0x1000 - 10);
    }

    #[test]
    fn menu_title_is_full_path_for_file_docs() {
        // Window menu lists full paths (HxD); tab labels stay basename.
        let p = std::env::temp_dir().join("hhd-tab-menu-title-test.bin");
        std::fs::write(&p, b"hello").unwrap();
        let doc = HexDocument::open_path(&p).unwrap();
        let t = Tab::new(doc);
        assert_eq!(t.title(), "hhd-tab-menu-title-test.bin");
        assert_eq!(t.menu_title(), p.display().to_string());
        let _ = std::fs::remove_file(&p);
        // Untitled docs fall back to the tab title.
        let mut t2 = Tab::new(HexDocument::new_empty());
        assert_eq!(t2.menu_title(), t2.title());
        t2.title_override = Some("Untitled-1".into());
        assert_eq!(t2.menu_title(), "Untitled-1");
    }

    #[test]
    fn plain_left_from_nibble1_stays_in_byte() {
        let mut t = Tab::new(HexDocument::from_memory(b"Hello".to_vec()));
        t.caret = 2;
        t.nibble_pos = 1;
        t.plain_left(16, false);
        assert_eq!((t.caret, t.nibble_pos), (2, 0));
        t.plain_left(16, false);
        assert_eq!((t.caret, t.nibble_pos), (1, 0));
    }

    #[test]
    fn select_range_caret_first_rests_at_start() {
        let mut t = Tab::new(HexDocument::from_memory(b"Hello".to_vec()));
        t.select_range_caret_first(1, 4);
        assert_eq!(t.selection_range(), Some((1, 4)));
        assert_eq!((t.caret, t.nibble_pos), (1, 0));
        assert_eq!(t.anchor, Some(4));
        // Full range (select-all shape): caret at 0, anchor at EOF.
        t.select_range_caret_first(0, 5);
        assert_eq!(t.selection_range(), Some((0, 5)));
        assert_eq!(t.caret, 0);
    }
}
