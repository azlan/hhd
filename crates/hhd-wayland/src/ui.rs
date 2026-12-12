//! Minimal immediate-mode widget toolkit drawn with Cairo.
//!
//! The egui frontend gets its widgets from egui; this frontend
//! (raw Wayland + Cairo) draws its own: buttons, text fields,
//! combos, checkboxes/radios, menu bar with submenus, tabs,
//! dialogs, splitters and scroll regions. Input routing model:
//! App queues pointer/key events into `UiState` between frames;
//! during the draw pass widgets *claim* presses inside their
//! rects (topmost UI is drawn last and the editor checks
//! `press_claimed` / block rects before taking a press for
//! caret placement). Clicks fire on release for buttons and on
//! press for menu items, matching their egui counterparts.

use std::collections::{HashMap, VecDeque};

pub type Rgb = (f64, f64, f64);

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn inset(&self, m: f64) -> Rect {
        Rect::new(self.x + m, self.y + m, (self.w - 2.0 * m).max(0.0), (self.h - 2.0 * m).max(0.0))
    }
}

// Theme palettes (light = egui defaults; dark selectable in
// Options > General, like the Windows build's theme setting).
#[derive(Clone, Copy, PartialEq)]
pub struct Palette {
    pub window: Rgb,
    pub panel: Rgb,
    pub button: Rgb,
    pub button_hover: Rgb,
    pub button_down: Rgb,
    pub border: Rgb,
    pub border_strong: Rgb,
    pub text: Rgb,
    pub text_dim: Rgb,
    pub accent: Rgb,
    pub sel_bg: Rgb,
    pub surface: Rgb,
    pub on_accent: Rgb,
    pub field_bg: Rgb,
    pub field_disabled: Rgb,
}

pub const PALETTE_LIGHT: Palette = Palette {
    window: (0.945, 0.945, 0.945),
    panel: (0.98, 0.98, 0.98),
    button: (0.98, 0.98, 0.98),
    button_hover: (0.90, 0.93, 0.98),
    button_down: (0.78, 0.85, 0.95),
    border: (0.65, 0.65, 0.68),
    border_strong: (0.45, 0.45, 0.5),
    text: (0.05, 0.05, 0.05),
    text_dim: (0.45, 0.45, 0.48),
    accent: (0.25, 0.55, 0.95),
    sel_bg: (66.0 / 255.0, 140.0 / 255.0, 1.0),
    surface: (1.0, 1.0, 1.0),
    on_accent: (1.0, 1.0, 1.0),
    field_bg: (1.0, 1.0, 1.0),
    field_disabled: (0.92, 0.92, 0.92),
};

pub const PALETTE_DARK: Palette = Palette {
    window: (0.16, 0.16, 0.18),
    panel: (0.20, 0.20, 0.22),
    button: (0.24, 0.24, 0.27),
    button_hover: (0.32, 0.36, 0.44),
    button_down: (0.30, 0.38, 0.55),
    border: (0.35, 0.35, 0.38),
    border_strong: (0.55, 0.55, 0.60),
    text: (0.92, 0.92, 0.92),
    text_dim: (0.62, 0.62, 0.62),
    accent: (0.35, 0.60, 0.98),
    sel_bg: (66.0 / 255.0, 140.0 / 255.0, 1.0),
    surface: (0.25, 0.25, 0.28),
    on_accent: (1.0, 1.0, 1.0),
    field_bg: (0.14, 0.14, 0.16),
    field_disabled: (0.20, 0.20, 0.22),
};

impl Default for Palette {
    fn default() -> Self {
        PALETTE_LIGHT
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum FontKind {
    Sans,
    SansBold,
    Mono,
    MonoBold,
}

#[derive(Clone)]
pub struct KeyEv {
    pub sym: u32,
    pub ctrl: bool,
    pub shift: bool,
    pub utf8: String,
}

#[derive(Default, Clone)]
struct FieldState {
    cursor: usize, // byte index into the string
    anchor: Option<usize>,
}

#[derive(Default)]
pub struct UiState {
    pub pointer: (f64, f64),
    pub press: Option<(f64, f64)>,
    pub right_press: Option<(f64, f64)>,
    pub release: Option<(f64, f64)>,
    pub press_claimed: bool,
    pub active: Option<String>,
    pub wheel: i64,
    pub wheel_x: i64,
    /// Fractional horizontal-axis accumulator (smooth scroll).
    pub wheel_x_acc: f64,
    pub keys: VecDeque<KeyEv>,
    pub focus: Option<String>,
    pub submitted: Option<String>,
    pub open_menu: Option<String>,
    pub open_submenu: Option<String>,
    pub open_combo: Option<String>,
    /// Overlay widgets (menus, combo lists, dialogs) claim presses
    /// ahead of widgets drawn earlier beneath them.
    pub claim_priority: bool,
    /// Combo dropdown registered by `combo()` this frame, drawn
    /// late by `combo_overlay()`: (id, header rect, options, current).
    pub combo_overlay: Option<(String, Rect, Vec<String>, String)>,
    pub block_rects: Vec<Rect>,
    /// Text-field rects drawn this frame (pointer cursor shape).
    pub text_rects: Vec<Rect>,
    pub scroll_regions: Vec<(String, Rect)>,
    pub palette: Palette,
    /// Editor font family override (empty = "Monospace").
    pub font_family: String,
    /// Editor font size override (0 = per-widget default).
    pub font_size: f64,
    /// Custom font-file face (canon font_path); Mono kinds use it
    /// when set instead of the toy family name.
    pub font_face: Option<cairo::FontFace>,
    /// Text copied with Ctrl+C/X in a field (drained by the app).
    pub clipboard_out: Option<String>,
    /// Field id requesting a paste (Ctrl+V in a field).
    pub paste_request: Option<String>,
    /// Clipboard text to splice into a field (set by the app).
    pub pending_paste: Option<(String, String)>,
    fields: HashMap<String, FieldState>,
}

impl UiState {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn on_press(&mut self, x: f64, y: f64) {
        self.press = Some((x, y));
        self.press_claimed = false;
        self.pointer = (x, y);
    }
    pub fn on_release(&mut self, x: f64, y: f64) {
        self.release = Some((x, y));
        self.pointer = (x, y);
    }
    pub fn on_right_press(&mut self, x: f64, y: f64) {
        self.right_press = Some((x, y));
        self.pointer = (x, y);
    }
    pub fn on_move(&mut self, x: f64, y: f64) {
        self.pointer = (x, y);
    }
    pub fn on_wheel(&mut self, steps: i64) {
        self.wheel += steps;
    }
    pub fn on_wheel_x(&mut self, steps: i64) {
        self.wheel_x += steps;
    }
    pub fn push_key(&mut self, key: KeyEv) {
        self.keys.push_back(key);
    }
    pub fn blocked(&self, x: f64, y: f64) -> bool {
        self.block_rects.iter().any(|r| r.contains(x, y))
    }
    /// Region (latest registered) containing the pointer, if any.
    pub fn scroll_region_at_pointer(&self) -> Option<String> {
        self.scroll_regions
            .iter()
            .rev()
            .find(|(_, r)| r.contains(self.pointer.0, self.pointer.1))
            .map(|(id, _)| id.clone())
    }
}

pub enum FieldOutcome {
    None,
    Changed,
    Submitted,
    Cancelled,
}

pub struct MenuHit {
    pub path: Vec<String>,
}

pub enum MenuItem {
    Action {
        label: String,
        shortcut: &'static str,
        enabled: bool,
        check: Option<bool>,
    },
    Separator,
    Submenu {
        label: String,
        items: Vec<MenuItem>,
    },
}

pub struct MenuDef {
    pub label: &'static str,
    pub items: Vec<MenuItem>,
}

impl MenuItem {
    pub fn action(label: &str, shortcut: &'static str) -> MenuItem {
        MenuItem::Action {
            label: label.to_string(),
            shortcut,
            enabled: true,
            check: None,
        }
    }
    pub fn action_enabled(label: &str, sc: &'static str, enabled: bool) -> MenuItem {
        MenuItem::Action {
            label: label.to_string(),
            shortcut: sc,
            enabled,
            check: None,
        }
    }
    pub fn check(label: &str, on: bool) -> MenuItem {
        MenuItem::Action {
            label: label.to_string(),
            shortcut: "",
            enabled: true,
            check: Some(on),
        }
    }
    pub fn check_sc(label: &str, shortcut: &'static str, on: bool) -> MenuItem {
        MenuItem::Action {
            label: label.to_string(),
            shortcut,
            enabled: true,
            check: Some(on),
        }
    }
    pub fn radio(label: &str, on: bool) -> MenuItem {
        MenuItem::Action {
            label: label.to_string(),
            shortcut: "",
            enabled: true,
            check: Some(on),
        }
    }
    pub fn sep() -> MenuItem {
        MenuItem::Separator
    }
    pub fn sub(label: &str, items: Vec<MenuItem>) -> MenuItem {
        MenuItem::Submenu {
            label: label.to_string(),
            items,
        }
    }
}

pub struct Ui<'a> {
    pub ctx: &'a cairo::Context,
    pub st: &'a mut UiState,
}

const ITEM_H: f64 = 24.0;

impl<'a> Ui<'a> {
    pub fn new(ctx: &'a cairo::Context, st: &'a mut UiState) -> Self {
        Self { ctx, st }
    }

    pub fn begin_frame(&mut self) {
        self.st.block_rects.clear();
        self.st.scroll_regions.clear();
        self.st.text_rects.clear();
        self.st.press_claimed = false;
        self.st.claim_priority = false;
    }

    pub fn end_frame(&mut self) {
        self.st.press = None;
        self.st.right_press = None;
        self.st.release = None;
        self.st.wheel = 0;
        self.st.wheel_x = 0;
        self.st.keys.clear();
    }

    // ---- drawing primitives ----

    fn set_font(&self, kind: FontKind, size: f64) {
        match kind {
            FontKind::Sans => {
                self.ctx.set_font_size(size);
                self.ctx.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal)
            }
            FontKind::SansBold => {
                self.ctx.set_font_size(size);
                self.ctx.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold)
            }
            FontKind::Mono => {
                let sz = if self.st.font_size > 0.0 {
                    self.st.font_size
                } else {
                    size
                };
                self.ctx.set_font_size(sz);
                if let Some(face) = &self.st.font_face {
                    self.ctx.set_font_face(face);
                } else {
                    let fam: &str = if self.st.font_family.is_empty() {
                        "Monospace"
                    } else {
                        &self.st.font_family
                    };
                    self.ctx.select_font_face(fam, cairo::FontSlant::Normal, cairo::FontWeight::Normal)
                }
            }
            FontKind::MonoBold => {
                let sz = if self.st.font_size > 0.0 {
                    self.st.font_size
                } else {
                    size
                };
                self.ctx.set_font_size(sz);
                if let Some(face) = &self.st.font_face {
                    // Single face from the file; no synthetic bold
                    // in Cairo's FT backend.
                    self.ctx.set_font_face(face);
                } else {
                    let fam: &str = if self.st.font_family.is_empty() {
                        "Monospace"
                    } else {
                        &self.st.font_family
                    };
                    self.ctx.select_font_face(fam, cairo::FontSlant::Normal, cairo::FontWeight::Bold)
                }
            }
        }
    }

    pub fn measure(&self, s: &str, kind: FontKind, size: f64) -> f64 {
        self.set_font(kind, size);
        self.ctx.text_extents(s).map(|e| e.x_advance()).unwrap_or(0.0)
    }

    pub fn fill(&self, r: Rect, rgb: Rgb) {
        self.ctx.set_source_rgb(rgb.0, rgb.1, rgb.2);
        self.ctx.rectangle(r.x, r.y, r.w, r.h);
        let _ = self.ctx.fill();
    }

    pub fn fill_rgba(&self, r: Rect, rgba: (f64, f64, f64, f64)) {
        self.ctx.set_source_rgba(rgba.0, rgba.1, rgba.2, rgba.3);
        self.ctx.rectangle(r.x, r.y, r.w, r.h);
        let _ = self.ctx.fill();
    }

    pub fn stroke(&self, r: Rect, rgb: Rgb, width: f64) {
        self.ctx.set_source_rgb(rgb.0, rgb.1, rgb.2);
        self.ctx.set_line_width(width);
        self.ctx.rectangle(r.x + width / 2.0, r.y + width / 2.0, (r.w - width).max(0.0), (r.h - width).max(0.0));
        let _ = self.ctx.stroke();
    }

    pub fn hline(&self, x0: f64, x1: f64, y: f64, rgb: Rgb) {
        self.ctx.set_source_rgb(rgb.0, rgb.1, rgb.2);
        self.ctx.set_line_width(1.0);
        self.ctx.move_to(x0, y);
        self.ctx.line_to(x1, y);
        let _ = self.ctx.stroke();
    }

    /// Draw text with its top at `y` (baseline computed from font height).
    pub fn text(&self, x: f64, y: f64, s: &str, kind: FontKind, size: f64, rgb: Rgb) {
        self.set_font(kind, size);
        let h = self.ctx.font_extents().map(|e| e.height()).unwrap_or(size * 1.2);
        self.ctx.set_source_rgb(rgb.0, rgb.1, rgb.2);
        self.ctx.move_to(x, y + h * 0.82);
        let _ = self.ctx.show_text(s);
    }

    // ---- interaction core ----

    pub fn hovered(&self, r: Rect) -> bool {
        r.contains(self.st.pointer.0, self.st.pointer.1)
    }

    /// Claim a queued press inside `r` for `id` (once per frame,
    /// unless overlay priority is active).
    fn claim_press(&mut self, id: &str, r: Rect) -> bool {
        if self.st.press_claimed && !self.st.claim_priority {
            return false;
        }
        if let Some((px, py)) = self.st.press {
            if r.contains(px, py) {
                self.st.press_claimed = true;
                self.st.active = Some(id.to_string());
                return true;
            }
        }
        false
    }

    fn released_inside(&self, id: &str, r: Rect) -> bool {
        self.st.active.as_deref() == Some(id)
            && self
                .st
                .release
                .is_some_and(|(px, py)| r.contains(px, py))
    }

    /// Invisible clickable area; returns true on click (release).
    pub fn clickable(&mut self, id: &str, r: Rect) -> bool {
        self.claim_press(id, r);
        if self.released_inside(id, r) {
            self.st.active = None;
            return true;
        }
        false
    }

    /// Register `r` as blocking editor clicks beneath (checked
    /// post-frame via `blocked()`). Deliberately does NOT claim
    /// the press: widgets drawn inside the rect (dialog content,
    /// menu items) must still receive it.
    pub fn block_press(&mut self, r: Rect) {
        self.st.block_rects.push(r);
    }

    pub fn register_scroll(&mut self, id: &str, r: Rect) {
        self.st.scroll_regions.push((id.to_string(), r));
    }

    // ---- widgets ----

    pub fn button(&mut self, id: &str, r: Rect, label: &str, enabled: bool) -> bool {
        let hovered = enabled && self.hovered(r);
        let pressed = enabled && self.st.active.as_deref() == Some(id);
        let claimed = enabled && self.claim_press(id, r);
        let _ = claimed;
        let bg = if !enabled {
            self.st.palette.button
        } else if pressed {
            self.st.palette.button_down
        } else if hovered {
            self.st.palette.button_hover
        } else {
            self.st.palette.button
        };
        self.fill(r, bg);
        self.stroke(r, self.st.palette.border, 1.0);
        let fg = if enabled { self.st.palette.text } else { self.st.palette.text_dim };
        // Close glyphs (tab ×, dialog ×): larger, and centred on
        // the ink box rather than the generic 16px label shift.
        let (fs, ty) = if label == "×" {
            let fs = 17.0;
            self.set_font(FontKind::Sans, fs);
            let fh = self.ctx.font_extents().map(|e| e.height()).unwrap_or(fs * 1.2);
            let ink_cy = self
                .ctx
                .text_extents(label)
                .map(|e| e.y_bearing() + e.height() / 2.0)
                .unwrap_or(0.0);
            (fs, r.y + r.h / 2.0 - fh * 0.82 - ink_cy)
        } else {
            (13.0, r.y + (r.h - 16.0) / 2.0)
        };
        let tw = self.measure(label, FontKind::Sans, fs);
        self.text(r.x + (r.w - tw) / 2.0, ty, label, FontKind::Sans, fs, fg);
        if enabled && self.released_inside(id, r) {
            self.st.active = None;
            self.st.focus = None;
            return true;
        }
        false
    }

    pub fn checkbox(&mut self, id: &str, r: Rect, label: &str, value: &mut bool) -> bool {
        // Claim the press (sets active); the click fires on
        // release-inside in a later frame, like buttons. Gating
        // on this frame's claim broke slow (human) clicks.
        self.claim_press(id, r);
        let box_r = Rect::new(r.x + 1.0, r.y + (r.h - 14.0) / 2.0, 14.0, 14.0);
        self.fill(box_r, self.st.palette.surface);
        self.stroke(box_r, self.st.palette.border_strong, 1.0);
        if *value {
            let c = self.st.palette.text;
            self.ctx.set_source_rgb(c.0, c.1, c.2);
            self.ctx.set_line_width(1.6);
            self.ctx.move_to(box_r.x + 3.0, box_r.y + 7.0);
            self.ctx.line_to(box_r.x + 6.0, box_r.y + 10.0);
            self.ctx.line_to(box_r.x + 11.0, box_r.y + 3.5);
            let _ = self.ctx.stroke();
        }
        self.text(r.x + 20.0, r.y + (r.h - 16.0) / 2.0, label, FontKind::Sans, 13.0, self.st.palette.text);
        let clicked = self.released_inside(id, r);
        if clicked {
            *value = !*value;
            self.st.active = None;
        }
        clicked
    }

    #[allow(dead_code)]
    pub fn radio(&mut self, id: &str, r: Rect, label: &str, selected: bool) -> bool {
        // Fire on release-inside (see checkbox note).
        self.claim_press(id, r);
        let c = (r.x + 8.0, r.y + r.h / 2.0);
        let surf = self.st.palette.surface;
        self.ctx.set_source_rgb(surf.0, surf.1, surf.2);
        self.ctx.arc(c.0, c.1, 7.0, 0.0, std::f64::consts::TAU);
        let _ = self.ctx.fill();
        self.ctx.set_source_rgb(self.st.palette.border_strong.0, self.st.palette.border_strong.1, self.st.palette.border_strong.2);
        self.ctx.set_line_width(1.0);
        self.ctx.arc(c.0, c.1, 7.0, 0.0, std::f64::consts::TAU);
        let _ = self.ctx.stroke();
        if selected {
            let tc = self.st.palette.text;
            self.ctx.set_source_rgb(tc.0, tc.1, tc.2);
            self.ctx.arc(c.0, c.1, 3.2, 0.0, std::f64::consts::TAU);
            let _ = self.ctx.fill();
        }
        self.text(r.x + 20.0, r.y + (r.h - 16.0) / 2.0, label, FontKind::Sans, 13.0, self.st.palette.text);
        let clicked = self.released_inside(id, r);
        if clicked {
            self.st.active = None;
        }
        clicked
    }

    /// Single-line text field. Keyboard edits are applied when the
    /// field has focus (focus set by clicking it). Returns outcome.
    pub fn text_field(&mut self, id: &str, r: Rect, value: &mut String, enabled: bool) -> FieldOutcome {
        use xkbcommon::xkb::keysyms::*;
        self.st.text_rects.push(r);
        if enabled {
            self.claim_press(id, r);
            if self.st.active.as_deref() == Some(id) {
                self.st.focus = Some(id.to_string());
                // Click-to-position: cursor at the char boundary
                // nearest the press X (accounting for scroll dx).
                // Computed before borrowing the field state.
                let mut new_cursor = value.len();
                if let Some((px, _)) = self.st.press {
                    let avail0 = (r.w - 10.0).max(10.0);
                    let w_before = self.measure(value, FontKind::Sans, 13.0);
                    let dx = if w_before > avail0 { avail0 - w_before } else { 0.0 };
                    let target = (px - r.x - 5.0 - dx).max(0.0);
                    let mut bestd = f64::MAX;
                    let mut idx = 0usize;
                    loop {
                        let d = (self.measure(&value[..idx], FontKind::Sans, 13.0) - target).abs();
                        if d < bestd {
                            bestd = d;
                            new_cursor = idx;
                        }
                        if idx >= value.len() {
                            break;
                        }
                        idx = next_char_boundary(value, idx);
                    }
                }
                let st = self.st.fields.entry(id.to_string()).or_default();
                st.cursor = new_cursor;
                st.anchor = None;
                self.st.active = None;
            }
        }
        let focused = enabled && self.st.focus.as_deref() == Some(id);
        let bg = if enabled { self.st.palette.field_bg } else { self.st.palette.field_disabled };
        self.fill(r, bg);
        self.stroke(r, if focused { self.st.palette.accent } else { self.st.palette.border }, if focused { 1.6 } else { 1.0 });

        let mut outcome = FieldOutcome::None;
        if focused {
            // Extract app-delivered paste text before borrowing st.
            let paste_text = if self
                .st
                .pending_paste
                .as_ref()
                .is_some_and(|(fid, _)| fid == id)
            {
                Some(self.st.pending_paste.take().unwrap().1)
            } else {
                None
            };
            let st = self.st.fields.entry(id.to_string()).or_default();
            if st.cursor > value.len() {
                st.cursor = value.len();
            }
            if st.anchor.is_some_and(|a| a > value.len()) {
                st.anchor = Some(value.len());
            }
            let sel_range = |st: &FieldState, len: usize| -> (usize, usize) {
                match st.anchor {
                    Some(a) => (a.min(st.cursor).min(len), a.max(st.cursor).min(len)),
                    None => (st.cursor.min(len), st.cursor.min(len)),
                }
            };
            // Splice clipboard text delivered by the app (Ctrl+V).
            if let Some(text) = paste_text {
                let (lo, hi) = sel_range(st, value.len());
                value.replace_range(lo..hi, &text);
                st.cursor = lo + text.len();
                st.anchor = None;
                outcome = FieldOutcome::Changed;
            }
            let mut keys: Vec<KeyEv> = Vec::new();
            while let Some(k) = self.st.keys.pop_front() {
                keys.push(k);
            }
            let mut clip_out: Option<String> = None;
            let mut paste_req = false;
            for k in keys {
                if k.ctrl {
                    match k.sym {
                        s if s == KEY_a => {
                            st.anchor = Some(0);
                            st.cursor = value.len();
                        }
                        s if s == KEY_c => {
                            let (lo, hi) = sel_range(st, value.len());
                            if lo < hi {
                                clip_out = Some(value[lo..hi].to_string());
                            }
                        }
                        s if s == KEY_x => {
                            let (lo, hi) = sel_range(st, value.len());
                            if lo < hi {
                                clip_out = Some(value[lo..hi].to_string());
                                value.replace_range(lo..hi, "");
                                st.cursor = lo;
                                st.anchor = None;
                                outcome = FieldOutcome::Changed;
                            }
                        }
                        s if s == KEY_v => {
                            paste_req = true;
                        }
                        _ => {}
                    }
                    continue;
                }
                match k.sym {
                    s if s == KEY_Escape => {
                        self.st.focus = None;
                        outcome = FieldOutcome::Cancelled;
                    }
                    s if s == KEY_Return || s == KEY_KP_Enter => {
                        outcome = FieldOutcome::Submitted;
                    }
                    s if s == KEY_BackSpace => {
                        let (lo, hi) = sel_range(st, value.len());
                        if lo < hi {
                            value.replace_range(lo..hi, "");
                            st.cursor = lo;
                        } else if st.cursor > 0 {
                            let prev = prev_char_boundary(value, st.cursor);
                            value.replace_range(prev..st.cursor, "");
                            st.cursor = prev;
                        }
                        st.anchor = None;
                        outcome = FieldOutcome::Changed;
                    }
                    s if s == KEY_Delete => {
                        let (lo, hi) = sel_range(st, value.len());
                        if lo < hi {
                            value.replace_range(lo..hi, "");
                            st.cursor = lo;
                        } else if st.cursor < value.len() {
                            let next = next_char_boundary(value, st.cursor);
                            value.replace_range(st.cursor..next, "");
                        }
                        st.anchor = None;
                        outcome = FieldOutcome::Changed;
                    }
                    s if s == KEY_Left => {
                        if k.shift {
                            if st.anchor.is_none() {
                                st.anchor = Some(st.cursor);
                            }
                            st.cursor = prev_char_boundary(value, st.cursor);
                        } else if st.anchor.is_some() {
                            let (lo, _) = sel_range(st, value.len());
                            st.cursor = lo;
                            st.anchor = None;
                        } else {
                            st.cursor = prev_char_boundary(value, st.cursor);
                        }
                    }
                    s if s == KEY_Right => {
                        if k.shift {
                            if st.anchor.is_none() {
                                st.anchor = Some(st.cursor);
                            }
                            st.cursor = next_char_boundary(value, st.cursor);
                        } else if st.anchor.is_some() {
                            let (_, hi) = sel_range(st, value.len());
                            st.cursor = hi;
                            st.anchor = None;
                        } else {
                            st.cursor = next_char_boundary(value, st.cursor);
                        }
                    }
                    s if s == KEY_Home => {
                        if k.shift && st.anchor.is_none() {
                            st.anchor = Some(st.cursor);
                        }
                        st.cursor = 0;
                        if !k.shift {
                            st.anchor = None;
                        }
                    }
                    s if s == KEY_End => {
                        if k.shift && st.anchor.is_none() {
                            st.anchor = Some(st.cursor);
                        }
                        st.cursor = value.len();
                        if !k.shift {
                            st.anchor = None;
                        }
                    }
                    _ => {
                        if let Some(c) = k.utf8.chars().next() {
                            if !c.is_control() {
                                let (lo, hi) = sel_range(st, value.len());
                                value.replace_range(lo..hi, &c.to_string());
                                st.cursor = lo + c.len_utf8();
                                st.anchor = None;
                                outcome = FieldOutcome::Changed;
                            }
                        }
                    }
                }
            }
            if let Some(t) = clip_out {
                self.st.clipboard_out = Some(t);
            }
            if paste_req {
                self.st.paste_request = Some(id.to_string());
            }
            if matches!(outcome, FieldOutcome::Submitted) {
                self.st.submitted = Some(id.to_string());
            }
        }

        // draw text with horizontal scrolling to keep cursor visible
        let avail = (r.w - 10.0).max(10.0);
        let (cursor, anchor) = {
            let st = self.st.fields.entry(id.to_string()).or_default();
            (st.cursor.min(value.len()), st.anchor)
        };
        let w_before = self.measure(&value[..cursor], FontKind::Sans, 13.0);
        let w_total = self.measure(value, FontKind::Sans, 13.0);
        let mut dx = 0.0f64;
        if w_before > avail {
            dx = avail - w_before;
        }
        if w_total + dx < avail && w_total > avail {
            dx = (avail - w_total).max(dx);
        }
        // selection highlight
        if let Some(a) = anchor {
            let (lo, hi) = (a.min(cursor), a.max(cursor).min(value.len()));
            if lo < hi {
                let x0 = r.x + 5.0 + self.measure(&value[..lo], FontKind::Sans, 13.0) + dx;
                let x1 = r.x + 5.0 + self.measure(&value[..hi], FontKind::Sans, 13.0) + dx;
                self.fill(Rect::new(x0.max(r.x + 1.0), r.y + 2.0, (x1 - x0.max(r.x + 1.0)).max(0.0), r.h - 4.0), self.st.palette.sel_bg);
            }
        }
        let _ = self.ctx.save();
        self.ctx.rectangle(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0);
        let _ = self.ctx.clip();
        let fg = if enabled { self.st.palette.text } else { self.st.palette.text_dim };
        self.text(r.x + 5.0 + dx, r.y + (r.h - 16.0) / 2.0, value, FontKind::Sans, 13.0, fg);
        if focused {
            let cx = r.x + 5.0 + w_before + dx;
            self.ctx.set_source_rgb(0.1, 0.1, 0.1);
            self.ctx.set_line_width(1.2);
            self.ctx.move_to(cx, r.y + 4.0);
            self.ctx.line_to(cx, r.bottom() - 4.0);
            let _ = self.ctx.stroke();
        }
        let _ = self.ctx.restore();
        outcome
    }

    /// Width a combo header needs to fit its longest option
    /// (text + left pad + dropdown-arrow zone), so the
    /// current value never clips.
    pub fn combo_fit_width(&self, options: &[String]) -> f64 {
        options
            .iter()
            .map(|o| self.measure(o, FontKind::Sans, 13.0))
            .fold(0.0f64, f64::max)
            + 28.0
    }

    /// Dropdown combo header. When open, registers an overlay
    /// list drawn later by `combo_overlay` (topmost layer);
    /// selection is reported by `combo_overlay` as (id, index).
    pub fn combo(&mut self, id: &str, r: Rect, current: &str, options: &[String]) {
        let _ = self.claim_press(id, r);
        let hovered = self.hovered(r);
        self.fill(r, if hovered { self.st.palette.button_hover } else { self.st.palette.button });
        self.stroke(r, self.st.palette.border, 1.0);
        self.text(r.x + 6.0, r.y + (r.h - 16.0) / 2.0, current, FontKind::Sans, 13.0, self.st.palette.text);
        // drawn dropdown arrow (the ▾ glyph is missing in some fonts)
        let ax = r.right() - 14.0;
        let ay = r.y + r.h / 2.0;
        self.ctx.set_source_rgb(self.st.palette.text_dim.0, self.st.palette.text_dim.1, self.st.palette.text_dim.2);
        self.ctx.move_to(ax - 4.0, ay - 2.5);
        self.ctx.line_to(ax + 4.0, ay - 2.5);
        self.ctx.line_to(ax, ay + 3.0);
        self.ctx.close_path();
        let _ = self.ctx.fill();

        let is_open = self.st.open_combo.as_deref() == Some(id);
        if self.released_inside(id, r) {
            self.st.active = None;
            self.st.open_combo = if is_open { None } else { Some(id.to_string()) };
        }
        if self.st.open_combo.as_deref() == Some(id) {
            self.st.combo_overlay = Some((
                id.to_string(),
                r,
                options.to_vec(),
                current.to_string(),
            ));
        }
    }

    /// Draw the registered combo dropdown (call after dialogs).
    /// Returns (combo_id, chosen_index) on selection.
    pub fn combo_overlay(&mut self) -> Option<(String, usize)> {
        let (id, r, options, current) = self.st.combo_overlay.take()?;
        if self.st.open_combo.as_deref() != Some(id.as_str()) {
            return None;
        }
        let item_h = 23.0;
        let list_w = r.w.max(options.iter().map(|o| self.measure(o, FontKind::Sans, 13.0)).fold(0.0f64, f64::max) + 24.0);
        let list = Rect::new(r.x, r.bottom() + 1.0, list_w, item_h * options.len() as f64);
        self.block_press(list);
        self.fill(list, self.st.palette.panel);
        self.stroke(list, self.st.palette.border_strong, 1.2);
        let saved_priority = self.st.claim_priority;
        self.st.claim_priority = true;
        let mut chosen = None;
        for (i, opt) in options.iter().enumerate() {
            let ir = Rect::new(list.x, list.y + i as f64 * item_h, list.w, item_h);
            let hov = self.hovered(ir);
            if hov {
                self.fill(ir, self.st.palette.sel_bg);
            }
            let fg = if hov { self.st.palette.on_accent } else { self.st.palette.text };
            if *opt == current {
                self.draw_check(ir.x + 5.0, ir.y + ir.h / 2.0, fg);
            }
            self.text(ir.x + 16.0, ir.y + (ir.h - 16.0) / 2.0, opt, FontKind::Sans, 13.0, fg);
            if self.claim_press(&format!("{id}#{i}"), ir) {
                chosen = Some(i);
            }
        }
        self.st.claim_priority = saved_priority;
        chosen.map(|i| {
            self.st.open_combo = None;
            self.st.active = None;
            (id, i)
        })
    }

    /// Menu bar titles across `x..x+w` at `y`. The dropdown itself
    /// is drawn later by `menu_dropdown` so it sits on top of the
    /// toolbar/editor (menus are drawn after everything else).
    pub fn menu_bar(&mut self, x: f64, y: f64, w: f64, menus: &[MenuDef]) -> Option<MenuHit> {
        let bar_h = 26.0;
        self.fill(Rect::new(x, y, w, bar_h), self.st.palette.panel);
        self.hline(x, x + w, y + bar_h - 0.5, self.st.palette.border);
        let hit: Option<MenuHit> = None;
        let mut cx = x + 4.0;
        let open_title = self.st.open_menu.clone();
        for menu in menus {
            let tw = self.measure(menu.label, FontKind::Sans, 13.0) + 16.0;
            let r = Rect::new(cx, y, tw, bar_h);
            let is_open = open_title.as_deref() == Some(menu.label);
            if is_open {
                self.fill(r, self.st.palette.button_hover);
            }
            // hover-switch while a menu is open
            if open_title.is_some() && !is_open && self.hovered(r) {
                self.st.open_menu = Some(menu.label.to_string());
                self.st.open_submenu = None;
            }
            self.text(r.x + 8.0, y + (bar_h - 16.0) / 2.0 + 1.0, menu.label, FontKind::Sans, 13.0, self.st.palette.text);
            if let Some((px, py)) = self.st.press {
                if !self.st.press_claimed && r.contains(px, py) {
                    self.st.press_claimed = true;
                    self.st.open_menu = if is_open { None } else { Some(menu.label.to_string()) };
                    self.st.open_submenu = None;
                }
            }
            cx += tw;
        }
        hit
    }

    /// Draw the currently open menu dropdown (call late in the
    /// frame, after editor/panels, before dialogs). `bar_bottom`
    /// is the y just below the menu bar; titles start at x=4.
    pub fn menu_dropdown(&mut self, menus: &[MenuDef], bar_bottom: f64) -> Option<MenuHit> {
        let open = self.st.open_menu.clone()?;
        let menu = menus.iter().find(|m| m.label == open)?;
        let mut tx = 4.0;
        for m in menus {
            if m.label == open {
                break;
            }
            tx += self.measure(m.label, FontKind::Sans, 13.0) + 16.0;
        }
        let saved = self.st.claim_priority;
        self.st.claim_priority = true;
        let hit = self.draw_menu_items(tx, bar_bottom, &menu.items, vec![menu.label.to_string()]);
        self.st.claim_priority = saved;
        hit
    }

    fn draw_menu_items(
        &mut self,
        x: f64,
        y: f64,
        items: &[MenuItem],
        path: Vec<String>,
    ) -> Option<MenuHit> {
        fn item_width(ui: &Ui, item: &MenuItem) -> f64 {
            match item {
                MenuItem::Separator => 120.0,
                MenuItem::Action { label, shortcut, .. } => {
                    30.0 + ui.measure(label, FontKind::Sans, 13.0)
                        + if shortcut.is_empty() { 0.0 } else { 12.0 + ui.measure(shortcut, FontKind::Sans, 13.0) }
                }
                MenuItem::Submenu { label, items } => {
                    let _ = items;
                    42.0 + ui.measure(label, FontKind::Sans, 13.0)
                }
            }
        }
        let width = items.iter().map(|i| item_width(self, i)).fold(140.0f64, f64::max);
        let height: f64 = items
            .iter()
            .map(|i| if matches!(i, MenuItem::Separator) { 9.0 } else { ITEM_H })
            .sum();
        // Start 1px above `y` so the top edge sits on (and
        // covers) the menu-bar underline: a single normal
        // top line instead of a doubled one.
        let rect = Rect::new(x, y - 1.0, width, height + 1.0);
        self.block_press(rect);
        self.fill(rect, self.st.palette.surface);
        self.stroke(rect, self.st.palette.border_strong, 1.2);

        let mut hit = None;
        let mut iy = y;
        for item in items {
            match item {
                MenuItem::Separator => {
                    self.hline(x + 8.0, x + width - 8.0, iy + 4.5, self.st.palette.border);
                    iy += 9.0;
                }
                MenuItem::Action { label, shortcut, enabled, check } => {
                    let r = Rect::new(x, iy, width, ITEM_H);
                    let hov = *enabled && self.hovered(r);
                    if hov {
                        self.fill(r, self.st.palette.sel_bg);
                    }
                    let fg = if !enabled {
                        self.st.palette.text_dim
                    } else if hov {
                        self.st.palette.on_accent
                    } else {
                        self.st.palette.text
                    };
                    if let Some(on) = check {
                        if *on {
                            self.draw_check(x + 7.0, iy + ITEM_H / 2.0, fg);
                        }
                    }
                    self.text(x + 28.0, iy + (ITEM_H - 16.0) / 2.0, label, FontKind::Sans, 13.0, fg);
                    if !shortcut.is_empty() {
                        let sw = self.measure(shortcut, FontKind::Sans, 13.0);
                        self.text(x + width - sw - 10.0, iy + (ITEM_H - 16.0) / 2.0, shortcut, FontKind::Sans, 13.0, fg);
                    }
                    if *enabled {
                        if let Some((px, py)) = self.st.press {
                            if r.contains(px, py) {
                                self.st.press_claimed = true;
                                self.st.active = None;
                                let mut p = path.clone();
                                p.push(label.clone());
                                hit = Some(MenuHit { path: p });
                            }
                        }
                    }
                    iy += ITEM_H;
                }
                MenuItem::Submenu { label, items: sub } => {
                    let r = Rect::new(x, iy, width, ITEM_H);
                    let id = format!("{}/{}", path.join("/"), label);
                    let hov = self.hovered(r);
                    if hov && self.st.open_submenu.as_deref() != Some(id.as_str()) {
                        self.st.open_submenu = Some(id.clone());
                    }
                    if self.st.open_submenu.as_deref() == Some(id.as_str()) {
                        self.fill(r, self.st.palette.sel_bg);
                    }
                    let fg = if self.st.open_submenu.as_deref() == Some(id.as_str()) { self.st.palette.on_accent } else { self.st.palette.text };
                    self.text(x + 28.0, iy + (ITEM_H - 16.0) / 2.0, label, FontKind::Sans, 13.0, fg);
                    // submenu arrow (drawn; ▶ may be missing in some fonts)
                    let ax = x + width - 13.0;
                    let ay = iy + ITEM_H / 2.0;
                    self.ctx.set_source_rgb(fg.0, fg.1, fg.2);
                    self.ctx.move_to(ax - 3.0, ay - 4.0);
                    self.ctx.line_to(ax - 3.0, ay + 4.0);
                    self.ctx.line_to(ax + 3.5, ay);
                    self.ctx.close_path();
                    let _ = self.ctx.fill();
                    if self.st.open_submenu.as_deref() == Some(id.as_str()) {
                        let mut p = path.clone();
                        p.push(label.clone());
                        if let Some(h) = self.draw_menu_items(x + width, iy, sub, p) {
                            hit = Some(h);
                        }
                    }
                    iy += ITEM_H;
                }
            }
        }
        hit
    }

    /// Remove and report the first queued key with this keysym
    /// (used by dialogs for Escape/Return defaults).
    pub fn take_key(&mut self, sym: u32) -> bool {
        if let Some(pos) = self.st.keys.iter().position(|k| k.sym == sym) {
            self.st.keys.remove(pos);
            true
        } else {
            false
        }
    }

    fn draw_check(&self, cx: f64, cy: f64, rgb: Rgb) {
        self.ctx.set_source_rgb(rgb.0, rgb.1, rgb.2);
        self.ctx.set_line_width(1.6);
        self.ctx.move_to(cx - 4.0, cy + 0.5);
        self.ctx.line_to(cx - 1.0, cy + 3.5);
        self.ctx.line_to(cx + 4.5, cy - 3.5);
        let _ = self.ctx.stroke();
    }

    pub fn close_menus(&mut self) {
        self.st.open_menu = None;
        self.st.open_submenu = None;
    }

    pub fn close_combo(&mut self) {
        self.st.open_combo = None;
    }

    /// Horizontal splitter: while dragged, returns Some(pointer_y).
    pub fn h_splitter(&mut self, id: &str, r: Rect) -> Option<f64> {
        self.claim_press(id, r);
        if self.st.active.as_deref() == Some(id) {
            if self.st.release.is_some() {
                self.st.active = None;
                return None;
            }
            return Some(self.st.pointer.1);
        }
        None
    }

    /// Vertical splitter: while dragged, returns Some(pointer_x).
    pub fn v_splitter(&mut self, id: &str, r: Rect) -> Option<f64> {
        self.claim_press(id, r);
        if self.st.active.as_deref() == Some(id) {
            if self.st.release.is_some() {
                self.st.active = None;
                return None;
            }
            return Some(self.st.pointer.0);
        }
        None
    }

    /// Modal dialog: dims the whole window, draws a centered panel
    /// with title bar + close button. Returns (content_rect, closed).
    /// Presses are blocked for the editor while open (block rects).
    pub fn dialog(&mut self, win: Rect, title: &str, w: f64, h: f64) -> (Rect, bool) {
        self.st.claim_priority = true;
        self.block_press(win);
        self.fill_rgba(win, (0.0, 0.0, 0.0, 0.32));
        let panel = Rect::new(
            win.x + ((win.w - w) / 2.0).max(0.0),
            win.y + ((win.h - h) / 2.0).max(0.0),
            w.min(win.w),
            h.min(win.h),
        );
        self.fill(panel, self.st.palette.panel);
        self.stroke(panel, self.st.palette.border_strong, 1.4);
        let title_h = 28.0;
        self.fill(Rect::new(panel.x, panel.y, panel.w, title_h), self.st.palette.button_hover);
        self.text(panel.x + 10.0, panel.y + (title_h - 16.0) / 2.0 + 1.0, title, FontKind::SansBold, 13.0, self.st.palette.text);
        let close_r = Rect::new(panel.right() - 30.0, panel.y + 3.0, 24.0, 22.0);
        let closed = self.button("__dialog_close", close_r, "×", true);
        self.hline(panel.x, panel.right(), panel.y + title_h, self.st.palette.border);
        (panel.inset(12.0).with_top(panel.y + title_h + 10.0), closed)
    }
}

impl Rect {
    fn with_top(&self, top: f64) -> Rect {
        Rect::new(self.x, top, self.w, (self.bottom() - top).max(0.0))
    }
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    if idx == 0 {
        return 0;
    }
    let mut i = idx - 1;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let mut i = idx + 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// xkbcommon keysym codes used by dialogs (values from keysyms.h).
pub mod keys {
    pub const ESCAPE: u32 = 0xff1b;
    pub const RETURN: u32 = 0xff0d;
}
