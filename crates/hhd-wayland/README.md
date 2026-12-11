# hhd-wayland (experimental)

A second HHD frontend built directly on the Wayland protocols +
Cairo — no egui, no winit, no glow. The same `hhd-core` backend
(piece-table document, search, inspector data, encodings) drives it;
all platform code lives in this one `main.rs` (~1100 lines).

Dependencies: `wayland-client`, `wayland-protocols`, `cairo-rs`
(system Cairo library), `xkbcommon` (system libxkbcommon for keymap
handling). Window decorations are server-side (negotiated via
`zxdg-decoration-v1`), the app_id is `hhd` (same desktop file/icon
as the main frontend), and buffers are double-buffered SHM pools
painted with Cairo's toy font API.

```sh
cargo build --release -p hhd-wayland
./target/release/hhd-wayland path/to/file.bin
```

## Scope (v1)

Implemented (feature parity with the egui frontend, on a custom
immediate-mode widget toolkit in `ui.rs` — buttons, text fields,
combos, checkboxes, menu bar with submenus, tabs, dialogs,
splitter): full HxD-layout menus (File/Edit/Search/View/Analysis/
Tools/Extras/Window/Help), toolbar, multi-tab editing with recent
files, hex/text view (modified/odd-column colours, byte groups,
adapt-to-width, visible-columns, offset bases, charsets), nibble
caret + ghost, keyboard navigation (arrows by byte, Ctrl+arrows
by nibble, Home/End/PgUp/PgDn, Ctrl+Home/End), hex typing per
nibble with per-nibble undo, insert mode, text typing, Delete/
Backspace, size-change confirmation (with "do not ask again"),
Ctrl+S/O/N/W/Q/Z/Y/A/C/X/V/B/F/H/G/E, F3/Shift+F3, Ctrl+Alt+D/C/O/S,
clipboard copy/paste/copy-as/copy-offset (wl_data_device), data
inspector (endian/hex-basis, row select, go-to links, resizable
splitter), dialogs: Go to, Select block, Fill, Insert bytes,
Find (Text/Hex/Integer/Float tabs, direction, case-insensitive,
UTF-16LE), Replace (prompt-on-replace, replace-all), Search
results list, Checksums, Statistics, Options (persisted to
`~/.config/hhd/hhd-wayland.json`), About, file tools (Split/
Concatenate/Wipe), import/export (Intel HEX/S-Record/ETL/C),
save selection, data comparison (F6/Shift+F6 diff cycling;
single-pane, no dual view), Open/Save dialogs via the xdg portal
(rfd). Output scaling (HiDPI via `wl_output.scale` + buffer
scale), server-side decorations.

Not yet: caret blinking (steady bar), inspector inline value
editing, bookmarks, drag scrolling/selection extension by drag,
dual-pane comparison view, printing (Windows-only stub, same
message as the egui build on Linux), theme/font customization.
Preferences live in `hhd-wayland.json`, separate from the egui
frontend's `hhd.jsonc`.
