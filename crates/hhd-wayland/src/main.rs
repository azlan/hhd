//! HHD hex editor -- direct Wayland + Cairo frontend (no egui/winit).
//!
//! A lean second frontend proving the same `hhd-core` backend drives a
//! frontend with nothing but the Wayland protocols (compositor, SHM,
//! seat, xdg-shell), Cairo painting into SHM buffers and xkbcommon for
//! keymap handling. Editing model mirrors the egui frontend (nibble
//! caret `(byte, slot)`, per-nibble undo, byte-wise arrows) in
//! simplified form; see README.md in this crate for the v1 scope.

use std::fs::File;
use std::io::{Read, Seek};
use std::os::unix::fs::FileExt;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::io::AsFd;

use hhd_core::document::HexDocument;
use hhd_core::encoding::{decode_char, encode_char, TextCharset};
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
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use xkbcommon::xkb::{
    self, Context, KeyDirection, Keymap, State, STATE_MODS_DEPRESSED, STATE_MODS_LATCHED,
    STATE_MODS_LOCKED,
};

const BPR: u64 = 16;
const FONT_SIZE: f64 = 14.0;

// ---------------------------------------------------------------- editor

#[derive(Clone, Copy, PartialEq)]
enum Column {
    Hex,
    Text,
}

#[derive(Clone, Copy, Default)]
struct Metrics {
    cw: f64,     // monospace advance
    row_h: f64,  // line height
    header_h: f64, // top header band height
    hex_x0: f64, // x of byte 0's first hex digit
    text_x0: f64, // x of byte 0's text char
    rows: u64,   // visible data rows (last computed)
}

struct Editor {
    doc: HexDocument,
    caret: u64,              // byte index, may == len (EOF slot 0)
    slot: u8,                // 0 = high nibble / before byte, 1 = low nibble
    text_col: bool,
    anchor: Option<u64>,     // selection anchor as global nibble slot
    scroll_row: u64,
    charset: TextCharset,
    metrics: Metrics,
}

impl Editor {
    fn new(doc: HexDocument) -> Self {
        Self {
            doc,
            caret: 0,
            slot: 0,
            text_col: false,
            anchor: None,
            scroll_row: 0,
            charset: TextCharset::WindowsAnsi,
            metrics: Metrics {
                cw: 8.5,
                row_h: 20.0,
                header_h: 24.0,
                hex_x0: 180.0,
                text_x0: 700.0,
                rows: 20,
            },
        }
    }

    fn len(&self) -> u64 {
        self.doc.len()
    }

    /// Global nibble-slot index of the caret (EOF slot 0 == len*2).
    fn caret_g(&self) -> u64 {
        self.caret * 2 + self.slot as u64
    }

    fn set_caret_g(&mut self, g: u64) {
        let g = g.min(self.len() * 2);
        self.caret = g / 2;
        self.slot = (g % 2) as u8;
    }

    /// Selected nibble-slot range `[lo, hi)`, if any.
    fn selection(&self) -> Option<(u64, u64)> {
        let a = self.anchor?;
        let c = self.caret_g();
        if a == c {
            None
        } else {
            Some((a.min(c), a.max(c)))
        }
    }

    fn move_plain(&mut self, delta: i64) {
        // Plain arrows move by byte: right always lands on slot 0 of
        // the next byte; left from slot 1 lands on slot 0, same byte.
        if delta >= 0 {
            let b = (self.caret as i64 + delta).min(self.len() as i64).max(0);
            self.caret = b as u64;
            self.slot = 0;
        } else if self.slot == 1 && delta == -1 {
            self.slot = 0;
        } else {
            let b = (self.caret as i64 + delta).max(0);
            self.caret = b as u64;
            self.slot = 0;
        }
        self.anchor = None;
    }

    fn move_slot(&mut self, delta: i64, extend: bool) {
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

    fn ensure_visible(&mut self) {
        let row = self.caret / BPR;
        let rows = self.metrics.rows.max(1);
        if row < self.scroll_row {
            self.scroll_row = row;
        } else if row >= self.scroll_row + rows {
            self.scroll_row = row + 1 - rows;
        }
    }

    fn delete_selection(&mut self) -> bool {
        let Some((lo, hi)) = self.selection() else {
            return false;
        };
        let start = lo / 2;
        let end = (hi + 1) / 2; // byte count touched by [lo, hi)
        let n = end.saturating_sub(lo / 2).min(self.len() - start);
        if n == 0 {
            self.anchor = None;
            return false;
        }
        let _ = self.doc.delete(start, n);
        self.caret = start;
        self.slot = 0;
        self.anchor = None;
        true
    }

    /// Type a hex digit in the hex column (per-nibble overwrite; at
    /// EOF a slot-0 digit inserts a fresh byte `d0`, mirroring the
    /// egui frontend minus its size-change confirmation).
    fn type_hex_digit(&mut self, d: u8) {
        self.anchor = None;
        if self.caret >= self.len() {
            if self.slot == 0 {
                let _ = self.doc.insert(self.caret, &[d << 4]);
                self.slot = 1;
            }
            return;
        }
        let Ok(Some(b)) = self.doc.byte_at(self.caret) else {
            return;
        };
        if self.slot == 0 {
            let _ = self.doc.overwrite(self.caret, &[(d << 4) | (b & 0x0F)]);
            self.slot = 1;
        } else {
            let _ = self.doc.overwrite(self.caret, &[(b & 0xF0) | d]);
            self.caret += 1;
            self.slot = 0;
        }
    }

    /// Type a character in the text column (whole-byte overwrite).
    fn type_text_char(&mut self, c: char) {
        self.anchor = None;
        if self.caret >= self.len() {
            return;
        }
        if let Some(b) = encode_char(c, self.charset) {
            let _ = self.doc.overwrite(self.caret, &[b]);
            self.caret += 1;
            self.slot = 0;
        }
    }
}

// ---------------------------------------------------------------- drawing

type Rgb = (f64, f64, f64);
const COL_OFFSET: Rgb = (0.0, 0.0, 0.72);
const COL_DATA: Rgb = (0.0, 0.0, 0.0);
const COL_ODD: Rgb = (128.0 / 255.0, 96.0 / 255.0, 96.0 / 255.0);
const COL_MODIFIED: Rgb = (0.78, 0.0, 0.0);
const COL_UNDEFINED: Rgb = (0.55, 0.55, 0.55);
const COL_SEL_BG: Rgb = (66.0 / 255.0, 140.0 / 255.0, 1.0);
const COL_WHITE: Rgb = (1.0, 1.0, 1.0);

fn draw_text(ctx: &cairo::Context, x: f64, baseline: f64, s: &str, rgb: Rgb) {
    ctx.set_source_rgb(rgb.0, rgb.1, rgb.2);
    ctx.move_to(x, baseline);
    let _ = ctx.show_text(s);
}

impl Editor {
    fn draw(&mut self, ctx: &cairo::Context, w: f64, h: f64) {
        ctx.set_font_size(FONT_SIZE);
        ctx.select_font_face("monospace", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
        let cw = ctx.text_extents("0").map(|e| e.x_advance()).unwrap_or(8.5);
        let font_h = ctx.font_extents().map(|e| e.height()).unwrap_or(17.0);
        let row_h = font_h * 1.35;
        let header_h = row_h * 1.25;
        let status_h = row_h * 1.35;
        let digits = {
            let l = self.len();
            let d = if l == 0 {
                1
            } else {
                ((64 - l.leading_zeros()) as usize + 3) / 4
            };
            d.max(8)
        };
        let pad = 10.0;
        let hex_pitch = 3.0 * cw;
        let hex_x0 = pad + (digits as f64 + 1.0) * cw + cw;
        let text_x0 = hex_x0 + BPR as f64 * hex_pitch + 2.0 * cw;
        let rows = (((h - header_h - status_h) / row_h).floor() as i64).max(1) as u64;
        self.metrics = Metrics {
            cw,
            row_h,
            header_h,
            hex_x0,
            text_x0,
            rows,
        };

        // background
        ctx.set_source_rgb(1.0, 1.0, 1.0);
        let _ = ctx.paint();

        // header
        let hy = header_h * 0.72;
        draw_text(ctx, pad, hy, "Offset(h)", COL_OFFSET);
        for i in 0..BPR {
            draw_text(
                ctx,
                hex_x0 + i as f64 * hex_pitch,
                hy,
                &format!("{:02X}", i),
                COL_OFFSET,
            );
        }
        draw_text(ctx, text_x0, hy, "Decoded text", COL_OFFSET);
        ctx.set_source_rgb(0.75, 0.75, 0.75);
        ctx.set_line_width(1.0);
        ctx.move_to(0.0, header_h);
        ctx.line_to(w, header_h);
        let _ = ctx.stroke();

        let sel = self.selection();
        let first_row = self.scroll_row;
        for r in 0..rows {
            let row_idx = first_row + r;
            let row_start = row_idx * BPR;
            if row_start > self.len() {
                break;
            }
            let y_top = header_h + r as f64 * row_h;
            let baseline = y_top + row_h * 0.78;
            draw_text(
                ctx,
                pad,
                baseline,
                &format!("{:0>width$X}", row_start, width = digits),
                COL_OFFSET,
            );
            let infos = match self.doc.read_range_info(row_start, BPR) {
                Ok(v) => v,
                Err(_) => Vec::new(),
            };
            for (i, info) in infos.iter().enumerate() {
                let byte = row_start + i as u64;
                let g = byte * 2;
                let selected = sel.is_some_and(|(lo, hi)| g < hi && g + 2 > lo);
                let bx = hex_x0 + i as f64 * hex_pitch;
                let tx = text_x0 + i as f64 * cw;
                if selected {
                    ctx.set_source_rgb(COL_SEL_BG.0, COL_SEL_BG.1, COL_SEL_BG.2);
                    ctx.rectangle(bx - 1.0, y_top + 2.0, 2.0 * cw + 1.0, row_h - 4.0);
                    let _ = ctx.fill();
                    ctx.rectangle(tx - 1.0, y_top + 2.0, cw + 1.0, row_h - 4.0);
                    let _ = ctx.fill();
                }
                let col = if selected {
                    COL_WHITE
                } else if info.undefined {
                    COL_UNDEFINED
                } else if info.modified {
                    COL_MODIFIED
                } else if i % 2 == 1 {
                    COL_ODD
                } else {
                    COL_DATA
                };
                draw_text(ctx, bx, baseline, &format!("{:02X}", info.value), col);
                let ch = decode_char(info.value, self.charset);
                let ch = if ch.is_control() { '.' } else { ch };
                draw_text(ctx, tx, baseline, &ch.to_string(), col);
            }
        }

        // caret: vertical bar in the active column, dashed ghost rect
        // in the other column (steady, no blink in this frontend).
        let caret_row = self.caret / BPR;
        if caret_row >= first_row && caret_row < first_row + rows {
            let r = (caret_row - first_row) as f64;
            let y_top = header_h + r * row_h;
            let idx = (self.caret % BPR) as f64;
            let hex_cx = hex_x0 + idx * hex_pitch + self.slot as f64 * cw;
            let text_cx = text_x0 + idx * cw + self.slot as f64 * (cw / 2.0);
            let (ax, gx, gw) = if self.text_col {
                (text_cx, hex_x0 + idx * hex_pitch, 2.0 * cw)
            } else {
                (hex_cx, text_x0 + idx * cw, cw)
            };
            ctx.set_source_rgb(0.0, 0.0, 0.0);
            ctx.set_line_width(1.5);
            ctx.move_to(ax - 0.75, y_top + 3.0);
            ctx.line_to(ax - 0.75, y_top + row_h - 3.0);
            let _ = ctx.stroke();
            ctx.set_dash(&[3.0, 2.0], 0.0);
            ctx.set_line_width(1.0);
            ctx.rectangle(gx - 1.0, y_top + 2.0, gw + 1.0, row_h - 4.0);
            let _ = ctx.stroke();
            ctx.set_dash(&[], 0.0);
        }

        // status bar
        let sy = h - status_h;
        ctx.set_source_rgb(0.75, 0.75, 0.75);
        ctx.set_line_width(1.0);
        ctx.move_to(0.0, sy);
        ctx.line_to(w, sy);
        let _ = ctx.stroke();
        let base = sy + status_h * 0.72;
        let mut status = format!("Offset(h): {:X}", self.caret);
        if let Some((lo, hi)) = self.selection() {
            status.push_str(&format!("    Block(h): {:X}-{:X}    Length(h): {:X}", lo / 2, hi / 2, (hi - lo) / 2));
        }
        status.push_str("    Overwrite    ");
        status.push_str(if self.text_col {
            "Text | Windows (ANSI)"
        } else {
            "Hex | Windows (ANSI)"
        });
        if self.doc.is_modified() {
            status.push_str("    * Modified *");
        }
        draw_text(ctx, pad, base, &status, COL_DATA);
    }

    /// Map a surface-local logical position to (caret byte, slot, column).
    fn caret_at(&self, x: f64, y: f64) -> Option<(u64, u8, Column)> {
        let m = &self.metrics;
        if y < m.header_h {
            return None;
        }
        let rowf = (y - m.header_h) / m.row_h;
        if rowf < 0.0 {
            return None;
        }
        let row = self.scroll_row + rowf.floor() as u64;
        let row_start = row * BPR;
        let in_hex = x >= m.hex_x0 && x < m.hex_x0 + BPR as f64 * 3.0 * m.cw;
        let in_text = x >= m.text_x0 && x < m.text_x0 + BPR as f64 * m.cw;
        let (g, col) = if in_hex {
            let local = x - m.hex_x0;
            let g = ((local - m.cw * 0.5) / (m.cw * 1.5)).round();
            (g.max(0.0) as u64, Column::Hex)
        } else if in_text {
            let local = x - m.text_x0;
            let g = ((local - m.cw * 0.5) / (m.cw * 0.5)).round();
            (g.max(0.0) as u64, Column::Text)
        } else {
            return None;
        };
        let byte = (row_start + g / 2).min(self.len());
        let slot = if byte >= self.len() {
            0
        } else {
            (g % 2) as u8
        };
        Some((byte, slot, col))
    }
}

// ------------------------------------------------------------------ state

struct PoolData {
    file: File,
    pool: wl_shm_pool::WlShmPool,
    // double-buffered: a compositor only releases the displayed
    // buffer once a different buffer is attached, so a single
    // buffer would deadlock redraws.
    buffers: [wl_buffer::WlBuffer; 2],
    busy: [bool; 2],
    w: u32,
    h: u32,
}

struct Kbd {
    state: State,
    ctrl_mask: u32,
    shift_mask: u32,
}

struct App {
    running: bool,
    editor: Editor,
    // wayland objects
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    decoration_manager: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    toplevel_decoration: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,
    scale: i32,
    applied_scale: i32,
    size: (u32, u32), // logical surface size
    configured: bool,
    pool: Option<PoolData>,
    pending_redraw: bool,
    dirty: bool,
    title_modified: bool,
    keyboard: Option<Kbd>,
    keyboard_proxy: Option<wl_keyboard::WlKeyboard>,
    pointer_proxy: Option<wl_pointer::WlPointer>,
    pointer_pos: Option<(f64, f64)>,
    serial: u32,
    // clipboard (wl_data_device_manager)
    seat: Option<wl_seat::WlSeat>,
    data_manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    data_device: Option<wl_data_device::WlDataDevice>,
    data_source: Option<wl_data_source::WlDataSource>,
    clipboard_text: String,
    own_clipboard: bool,
    // (offer, mime types, is_our_own_offer)
    data_offer: Option<(wl_data_offer::WlDataOffer, Vec<String>, bool)>,
    // Offer events arrive before the selection event that adopts
    // the offer, so mime types are collected here first.
    pending_offer: Option<(wl_data_offer::WlDataOffer, Vec<String>)>,
    expect_own_offer: bool,
}

impl App {
    fn init_xdg_surface(&mut self, qh: &QueueHandle<Self>) {
        let Some(wm_base) = self.wm_base.as_ref() else {
            return;
        };
        let Some(surface) = self.surface.clone() else {
            return;
        };
        let xs = wm_base.get_xdg_surface(&surface, qh, ());
        let tl = xs.get_toplevel(qh, ());
        tl.set_app_id("hhd".to_string());
        xs.set_window_geometry(0, 0, self.size.0 as i32, self.size.1 as i32);
        self.update_title(&tl);
        // Ask for server-side decorations: without negotiating via
        // zxdg-decoration, KWin leaves the window undecorated.
        if let Some(mgr) = self.decoration_manager.as_ref() {
            let deco = mgr.get_toplevel_decoration(&tl, qh, ());
            deco.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
            self.toplevel_decoration = Some(deco);
        }
        surface.commit();
        self.xdg_surface = Some(xs);
        self.toplevel = Some(tl);
    }

    fn update_title(&self, tl: &xdg_toplevel::XdgToplevel) {
        let name = self
            .editor
            .doc
            .path()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".to_string());
        let star = if self.editor.doc.is_modified() { " *" } else { "" };
        tl.set_title(format!("{name}{star} — HHD Hex Editor"));
    }

    fn redraw(&mut self, qh: &QueueHandle<Self>) {
        if !self.configured || self.surface.is_none() || self.shm.is_none() {
            return;
        }
        let scale = self.scale.max(1) as u32;
        let bw = self.size.0.max(1) * scale;
        let bh = self.size.1.max(1) * scale;
        match &self.pool {
            Some(p) if p.w == bw && p.h == bh && (!p.busy[0] || !p.busy[1]) => {}
            Some(p) if p.w == bw && p.h == bh => {
                self.pending_redraw = true;
                return;
            }
            Some(_) => {
                if self.pool.as_ref().is_some_and(|p| p.busy[0] || p.busy[1]) {
                    self.pending_redraw = true;
                    return;
                }
                self.make_pool(qh, bw, bh);
            }
            None => self.make_pool(qh, bw, bh),
        }
        let Some(pool) = self.pool.as_mut() else {
            return;
        };
        let idx = if !pool.busy[0] { 0 } else { 1 };
        // paint with Cairo into an ARGB32 image, then copy rows into
        // the SHM file (surface stride may exceed width*4).
        let mut img = match cairo::ImageSurface::create(cairo::Format::ARgb32, bw as i32, bh as i32) {
            Ok(s) => s,
            Err(_) => return,
        };
        {
            let ctx = cairo::Context::new(&img).unwrap();
            ctx.scale(scale as f64, scale as f64);
            // clip slightly taller status area is handled in draw()
            self.editor.draw(&ctx, self.size.0 as f64, self.size.1 as f64);
        }
        let stride = img.stride() as usize;
        let row_bytes = bw as usize * 4;
        if let Ok(data) = img.data() {
            for y in 0..bh as usize {
                let off = (idx * bw as usize * bh as usize * 4 + y * row_bytes) as u64;
                let _ = pool.file.write_all_at(&data[y * stride..y * stride + row_bytes], off);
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
        // Attach alone does not damage the surface in KWin's
        // accounting; without this the first frame sticks forever.
        surface.damage_buffer(0, 0, bw as i32, bh as i32);
        surface.commit();
        if std::env::var_os("HHD_WL_DEBUG").is_some() {
            eprintln!("redraw idx={idx} caret={} slot={}", self.editor.caret, self.editor.slot);
        }
        self.pending_redraw = false;
        self.dirty = false;
    }

    fn make_pool(&mut self, qh: &QueueHandle<Self>, bw: u32, bh: u32) {
        let Some(shm) = self.shm.as_ref() else { return };
        if let Some(old) = self.pool.take() {
            old.buffers[0].destroy();
            old.buffers[1].destroy();
            old.pool.destroy();
        }
        let path = std::env::temp_dir().join(format!("hhd-wayland-{}.img", std::process::id()));
        // O_RDWR: the compositor mmaps the pool read/write.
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
        let mk = |qh: &QueueHandle<Self>, off: i32, ud: usize| {
            pool.create_buffer(
                off,
                bw as i32,
                bh as i32,
                (bw * 4) as i32,
                wl_shm::Format::Argb8888,
                qh,
                ud,
            )
        };
        let buffers = [mk(qh, 0, 0), mk(qh, one as i32, 1)];
        self.pool = Some(PoolData {
            file,
            pool,
            buffers,
            busy: [false, false],
            w: bw,
            h: bh,
        });
    }

    fn ensure_data_device(&mut self, qh: &QueueHandle<Self>) {
        if self.data_device.is_some() {
            return;
        }
        if let (Some(mgr), Some(seat)) = (self.data_manager.as_ref(), self.seat.as_ref()) {
            self.data_device = Some(mgr.get_data_device(seat, qh, ()));
        }
    }

    fn copy_selection(&mut self, qh: &QueueHandle<Self>) {
        let Some((lo, hi)) = self.editor.selection() else {
            return;
        };
        let start = lo / 2;
        let end = ((hi + 1) / 2).min(self.editor.len());
        if start >= end {
            return;
        }
        let Ok(bytes) = self.editor.doc.read_range(start, end - start) else {
            return;
        };
        let text = if self.editor.text_col {
            bytes
                .iter()
                .map(|b| decode_char(*b, self.editor.charset))
                .collect()
        } else {
            bytes
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        self.clipboard_text = text;
        self.own_clipboard = true;
        if std::env::var_os("HHD_WL_DEBUG").is_some() {
            eprintln!(
                "copy serial={} dev={} mgr={}",
                self.serial,
                self.data_device.is_some(),
                self.data_manager.is_some()
            );
        }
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

    fn receive_clipboard_text(&mut self, conn: &Connection) -> Option<String> {
        // Own copy: reading it back would deadlock (we are the
        // source and cannot dispatch our own Send event while
        // blocked on the pipe), so serve it from memory.
        if self.own_clipboard
            && self.data_offer.as_ref().is_some_and(|(_, _, own)| *own)
        {
            return Some(self.clipboard_text.clone());
        }
        let (offer, mimes, _) = self.data_offer.as_ref()?;
        if std::env::var_os("HHD_WL_DEBUG").is_some() {
            eprintln!("receive: mimes={mimes:?} own={}", self.own_clipboard);
        }
        let mime = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING"]
            .iter()
            .find(|m| mimes.iter().any(|x| x == *m))?
            .to_string();
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return None;
        }
        // O_NONBLOCK on the read end; poll below bounds the wait.
        unsafe {
            let flags = libc::fcntl(fds[0], libc::F_GETFL);
            libc::fcntl(fds[0], libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        offer.receive(mime.clone(), unsafe { std::os::fd::BorrowedFd::borrow_raw(fds[1]) });
        unsafe { libc::close(fds[1]) };
        // We're blocked inside dispatch polling the pipe: flush now
        // or the request never reaches the compositor.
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
        if std::env::var_os("HHD_WL_DEBUG").is_some() {
            eprintln!("receive: mime={mime} bytes={}", out.len());
        }
        if out.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&out).into_owned())
        }
    }

    fn paste_clipboard(&mut self, conn: &Connection) {
        let Some(text) = self.receive_clipboard_text(conn) else {
            return;
        };
        let bytes: Vec<u8> = if self.editor.text_col {
            text.chars()
                .filter_map(|c| encode_char(c, self.editor.charset))
                .collect()
        } else {
            let mut v = hhd_core::search::parse_hex_dump(&text);
            if v.is_empty() {
                v = hhd_core::search::parse_hex_pattern(text.trim()).unwrap_or_default();
            }
            v
        };
        if bytes.is_empty() {
            return;
        }
        self.editor.delete_selection();
        let at = self.editor.caret.min(self.editor.len());
        if self.editor.doc.insert(at, &bytes).is_ok() {
            self.editor.caret = at + bytes.len() as u64;
            self.editor.slot = 0;
            self.editor.ensure_visible();
            self.dirty = true;
        }
    }

    fn on_key(
        &mut self,
        qh: &QueueHandle<Self>,
        conn: &Connection,
        sym: u32,
        ctrl: bool,
        shift: bool,
        utf8: &str,
    ) {
        use xkbcommon::xkb::keysyms::*;
        if ctrl {
            match sym {
                s if s == KEY_q => {
                    self.running = false;
                    return;
                }
                s if s == KEY_s => {
                    let _ = self.editor.doc.save();
                    self.dirty = true;
                    return;
                }
                s if s == KEY_z && !shift => {
                    if let Some(hint) = self.editor.doc.undo() {
                        if let Some((pos, slot)) = hint {
                            self.editor.caret = pos.min(self.editor.len());
                            self.editor.slot = slot;
                        }
                    }
                    self.editor.anchor = None;
                    self.dirty = true;
                    return;
                }
                s if s == KEY_y || (s == KEY_z && shift) => {
                    if let Some(hint) = self.editor.doc.redo() {
                        if let Some((pos, slot)) = hint {
                            self.editor.caret = pos.min(self.editor.len());
                            self.editor.slot = slot;
                        }
                    }
                    self.editor.anchor = None;
                    self.dirty = true;
                    return;
                }
                s if s == KEY_a => {
                    self.editor.anchor = Some(0);
                    self.editor.caret = self.editor.len();
                    self.editor.slot = 0;
                    self.dirty = true;
                    return;
                }
                s if s == KEY_c => {
                    self.copy_selection(qh);
                    return;
                }
                s if s == KEY_v => {
                    self.paste_clipboard(conn);
                    return;
                }
                s if s == KEY_Home => {
                    self.editor.move_byte_abs(0, 0, shift);
                    self.editor.ensure_visible();
                    self.dirty = true;
                    return;
                }
                s if s == KEY_End => {
                    let l = self.editor.len();
                    self.editor.move_byte_abs(l, 0, shift);
                    self.editor.ensure_visible();
                    self.dirty = true;
                    return;
                }
                s if s == KEY_Left => {
                    self.editor.move_slot(-1, shift);
                    self.editor.ensure_visible();
                    self.dirty = true;
                    return;
                }
                s if s == KEY_Right => {
                    self.editor.move_slot(1, shift);
                    self.editor.ensure_visible();
                    self.dirty = true;
                    return;
                }
                _ => {}
            }
        }
        match sym {
            s if s == KEY_Escape => {
                self.editor.anchor = None;
            }
            s if s == KEY_Tab || s == KEY_ISO_Left_Tab => {
                self.editor.text_col = !self.editor.text_col;
            }
            s if s == KEY_Left || s == KEY_Right => {
                // plain arrows move by byte and clear the anchor;
                // with shift, anchor at the pre-move caret (move_plain
                // clears it, so save/restore around the move).
                let a = if shift {
                    Some(self.editor.anchor.unwrap_or_else(|| self.editor.caret_g()))
                } else {
                    None
                };
                self.editor.move_plain(if s == KEY_Left { -1 } else { 1 });
                self.editor.anchor = a.filter(|_| shift);
                if self.editor.anchor == Some(self.editor.caret_g()) {
                    self.editor.anchor = None;
                }
            }
            s if s == KEY_Up => self.move_rows(-1, shift),
            s if s == KEY_Down => self.move_rows(1, shift),
            s if s == KEY_Prior => self.move_rows(-(self.editor.metrics.rows as i64), shift),
            s if s == KEY_Next => self.move_rows(self.editor.metrics.rows as i64, shift),
            s if s == KEY_Home => {
                self.editor.move_byte_abs(self.editor.caret - self.editor.caret % BPR, 0, shift);
            }
            s if s == KEY_End => {
                let row_start = self.editor.caret - self.editor.caret % BPR;
                let end = (row_start + BPR).min(self.editor.len());
                self.editor.move_byte_abs(end, 0, shift);
            }
            s if s == KEY_BackSpace => {
                if !self.editor.delete_selection() {
                    if self.editor.slot == 1 {
                        self.editor.slot = 0;
                    } else if self.editor.caret > 0 {
                        self.editor.caret -= 1;
                        let _ = self.editor.doc.delete(self.editor.caret, 1);
                    }
                }
            }
            s if s == KEY_Delete => {
                if !self.editor.delete_selection() && self.editor.caret < self.editor.len() {
                    let _ = self.editor.doc.delete(self.editor.caret, 1);
                }
            }
            _ => {
                if let Some(c) = utf8.chars().next() {
                    if self.editor.text_col {
                        if !c.is_control() {
                            self.editor.type_text_char(c);
                        }
                    } else if let Some(d) = c.to_digit(16) {
                        self.editor.type_hex_digit(d as u8);
                    }
                }
            }
        }
        self.editor.ensure_visible();
        self.dirty = true;
    }

    fn move_rows(&mut self, delta: i64, shift: bool) {
        let slot = self.editor.slot;
        let b = (self.editor.caret as i64 + delta * BPR as i64)
            .clamp(0, self.editor.len() as i64) as u64;
        self.editor.move_byte_abs(b, slot, shift);
        self.editor.ensure_visible();
    }
}

delegate_noop!(App: ignore wl_compositor::WlCompositor);
delegate_noop!(App: ignore wl_surface::WlSurface);
delegate_noop!(App: ignore wl_shm::WlShm);
delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(App: ignore zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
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
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match &interface[..] {
                "wl_compositor" => {
                    let comp = registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(5),
                        qh,
                        (),
                    );
                    state.surface = Some(comp.create_surface(qh, ()));
                    state.compositor = Some(comp);
                    if state.wm_base.is_some() && state.xdg_surface.is_none() {
                        state.init_xdg_surface(qh);
                    }
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind::<wl_shm::WlShm, _, _>(name, 1, qh, ()));
                }
                "wl_seat" => {
                    state.seat = Some(registry.bind::<wl_seat::WlSeat, _, _>(
                        name,
                        version.min(7),
                        qh,
                        (),
                    ));
                    state.ensure_data_device(qh);
                }
                "wl_data_device_manager" => {
                    state.data_manager = Some(registry.bind::<
                        wl_data_device_manager::WlDataDeviceManager,
                        _,
                        _,
                    >(name, version.min(3), qh, ()));
                    state.ensure_data_device(qh);
                }
                "wl_output" => {
                    registry.bind::<wl_output::WlOutput, _, _>(name, version.min(2), qh, ());
                }
                "zxdg_decoration_manager_v1" => {
                    state.decoration_manager = Some(registry.bind::<
                        zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
                        _, _,
                    >(name, version.min(1), qh, ()));
                    // toplevel may already exist if globals arrived late
                    if let (Some(tl), None) = (state.toplevel.as_ref(), state.toplevel_decoration.as_ref()) {
                        let deco = state
                            .decoration_manager
                            .as_ref()
                            .unwrap()
                            .get_toplevel_decoration(tl, qh, ());
                        deco.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
                        state.toplevel_decoration = Some(deco);
                    }
                }
                "xdg_wm_base" => {
                    let wm = registry.bind::<xdg_wm_base::XdgWmBase, _, _>(
                        name,
                        version.min(2),
                        qh,
                        (),
                    );
                    state.wm_base = Some(wm);
                    if state.surface.is_some() && state.xdg_surface.is_none() {
                        state.init_xdg_surface(qh);
                    }
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        state: &mut Self,
        xs: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Size arrives via xdg_toplevel::Configure; the surface
        // configure only carries the serial to acknowledge.
        if let xdg_surface::Event::Configure { serial } = event {
            xs.ack_configure(serial);
            state.configured = true;
            state.dirty = true;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Close => state.running = false,
            xdg_toplevel::Event::Configure {
                width,
                height,
                ..
            } => {
                if width > 0 && height > 0 {
                    state.size = (width as u32, height as u32);
                    state.dirty = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, usize> for App {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        idx: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            if let Some(p) = state.pool.as_mut() {
                if *idx < 2 {
                    p.busy[*idx] = false;
                }
            }
            if state.pending_redraw || state.dirty {
                state.redraw(qh);
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Scale { factor } = event {
            if factor > 0 && factor != state.scale {
                state.scale = factor;
                state.dirty = true;
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            // Each new seat device (e.g. a fresh virtual seat per
            // automation invocation) re-announces capabilities;
            // destroy the previous keyboard/pointer objects so key
            // and button events are not delivered once per stale
            // object.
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
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if let WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) = format {
                    let mut bytes = vec![0u8; size as usize];
                    let mut file = File::from(fd);
                    let _ = file.read_exact(&mut bytes);
                    let text = String::from_utf8_lossy(&bytes)
                        .trim_end_matches('\0')
                        .to_string();
                    let _ = file.seek(std::io::SeekFrom::Start(0));
                    let ctx = Context::new(xkb::CONTEXT_NO_FLAGS);
                    let text_len = text.len();
                    if let Some(keymap) = Keymap::new_from_string(
                        &ctx,
                        text,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    ) {
                        let ctrl_idx = keymap.mod_get_index("Control");
                        let shift_idx = keymap.mod_get_index("Shift");
                        let mask = |i: u32| {
                            if i == xkb::MOD_INVALID {
                                0
                            } else {
                                1u32 << i
                            }
                        };
                        if std::env::var_os("HHD_WL_DEBUG").is_some() {
                            eprintln!("keymap ok ctrl_idx={ctrl_idx} shift_idx={shift_idx} len={text_len}");
                        }
                        state.keyboard = Some(Kbd {
                            state: State::new(&keymap),
                            ctrl_mask: mask(ctrl_idx),
                            shift_mask: mask(shift_idx),
                        });
                    }
                }
            }
            wl_keyboard::Event::Enter { serial, .. } => {
                state.serial = serial;
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(kbd) = state.keyboard.as_mut() {
                    kbd.state.update_mask(
                        mods_depressed,
                        mods_latched,
                        mods_locked,
                        group,
                        group,
                        group,
                    );
                }
            }
            wl_keyboard::Event::Key {
                serial,
                key,
                state: key_state,
                ..
            } => {
                // Fresh serials for set_selection (enter serials go stale).
                state.serial = serial;
                if let WEnum::Value(wl_keyboard::KeyState::Pressed) = key_state {
                    let Some(kbd) = state.keyboard.as_mut() else {
                        return;
                    };
                    // wl_keyboard key codes are evdev codes; xkbcommon
                    // wants evdev+8.
                    let kc: xkb::Keycode = (key + 8).into();
                    kbd.state.update_key(kc, KeyDirection::Down);
                    let sym = kbd.state.key_get_one_sym(kc);
                    let mods = kbd
                        .state
                        .serialize_mods(STATE_MODS_DEPRESSED | STATE_MODS_LATCHED | STATE_MODS_LOCKED);
                    let ctrl = kbd.ctrl_mask != 0 && mods & kbd.ctrl_mask != 0;
                    let shift = kbd.shift_mask != 0 && mods & kbd.shift_mask != 0;
                    let utf8 = xkb::keysym_to_utf8(sym);
                    if std::env::var_os("HHD_WL_DEBUG").is_some() {
                        eprintln!("key {key} sym {:#x} ctrl={ctrl} shift={shift} utf8={utf8:?} mods={mods:#x} cmask={:#x}", sym.raw(), kbd.ctrl_mask);
                    }
                    state.on_key(qh, conn, sym.raw(), ctrl, shift, &utf8);
                } else if let Some(kbd) = state.keyboard.as_mut() {
                    kbd.state.update_key((key + 8).into(), KeyDirection::Up);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface_x,
                surface_y,
                ..
            } => {
                state.serial = serial;
                state.pointer_pos = Some((surface_x, surface_y));
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_pos = Some((surface_x, surface_y));
            }
            wl_pointer::Event::Button {
                serial,
                button,
                state: btn_state,
                ..
            } => {
                state.serial = serial;
                if button == 0x110 {
                    if let WEnum::Value(wl_pointer::ButtonState::Pressed) = btn_state {
                        if let Some((x, y)) = state.pointer_pos {
                            if let Some((byte, slot, col)) = state.editor.caret_at(x, y) {
                                state.editor.text_col = col == Column::Text;
                                // shift-click extension is not tracked
                                // from button events; plain click places.
                                state.editor.anchor = None;
                                state.editor.caret = byte;
                                state.editor.slot = slot;
                                state.editor.ensure_visible();
                                state.dirty = true;
                            }
                        }
                    }
                }
            }
            wl_pointer::Event::AxisDiscrete { axis, discrete } => {
                if axis == WEnum::Value(wl_pointer::Axis::VerticalScroll) {
                    let rows = state.editor.metrics.rows.max(1) as i64;
                    let delta = discrete as i64 * 3;
                    let max_row = (state.editor.len() / BPR).saturating_add(1);
                    let cur = state.editor.scroll_row as i64;
                    state.editor.scroll_row = (cur + delta).clamp(0, max_row as i64) as u64;
                    let _ = rows;
                    state.dirty = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for App {
    // data_offer events create WlDataOffer children.
    wayland_client::event_created_child!(App, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ())
    ]);

    fn event(
        state: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => {
                if let Some((old, _)) = state.pending_offer.take() {
                    old.destroy();
                }
                state.pending_offer = Some((id, Vec::new()));
            }
            wl_data_device::Event::Selection { id } => {
                if std::env::var_os("HHD_WL_DEBUG").is_some() {
                    eprintln!("selection event: present={}", id.is_some());
                }
                if let Some((old, _, _)) = state.data_offer.take() {
                    old.destroy();
                }
                // The first selection event after our own set_selection
                // is our own offer; any later one is another client's.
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
    fn event(
        state: &mut Self,
        offer: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_offer::Event::Offer { mime_type } => {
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
            _ => {}
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { fd, .. } => {
                // fd is a pipe: stream the text, then drop (close)
                // to signal EOF to the receiver.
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

fn main() {
    let initial: Vec<std::path::PathBuf> = std::env::args()
        .skip(1)
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
        .collect();
    let doc = match initial.first() {
        Some(p) => match HexDocument::open_path(p) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("hhd-wayland: cannot open {}: {e}", p.display());
                return;
            }
        },
        None => HexDocument::new_empty(),
    };

    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("hhd-wayland: no Wayland display ({e}); run under Wayland or use the X11 (egui) build");
            std::process::exit(1);
        }
    };
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());

    let mut state = App {
        running: true,
        editor: Editor::new(doc),
        compositor: None,
        shm: None,
        wm_base: None,
        surface: None,
        xdg_surface: None,
        toplevel: None,
        decoration_manager: None,
        toplevel_decoration: None,
        scale: 1,
        applied_scale: 0,
        size: (1100, 650),
        configured: false,
        pool: None,
        pending_redraw: false,
        dirty: true,
        title_modified: false,
        keyboard: None,
        keyboard_proxy: None,
        pointer_proxy: None,
        pointer_pos: None,
        serial: 0,
        seat: None,
        data_manager: None,
        data_device: None,
        data_source: None,
        clipboard_text: String::new(),
        own_clipboard: false,
        data_offer: None,
        pending_offer: None,
        expect_own_offer: false,
    };

    while state.running {
        match queue.blocking_dispatch(&mut state) {
            Ok(_) => {}
            Err(e) => {
                eprintln!("hhd-wayland: connection error: {e}");
                break;
            }
        }
        if state.title_modified != state.editor.doc.is_modified() {
            state.title_modified = state.editor.doc.is_modified();
            if let Some(tl) = state.toplevel.as_ref() {
                state.update_title(tl);
            }
        }
        if state.dirty && state.configured {
            state.redraw(&qh);
        }
    }
}
