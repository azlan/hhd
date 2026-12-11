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

Implemented: hex/text view with offset column, modified/odd-column
colours, caret + ghost caret, keyboard navigation (arrows by byte,
Ctrl+arrows by nibble, Home/End/PgUp/PgDn, Ctrl+Home/End), hex
typing per nibble with per-nibble undo, text-column typing,
Delete/Backspace, Ctrl+S save, Ctrl+Z/Y undo/redo, Ctrl+A select
all, Ctrl+C/V clipboard (wl_data_device source + pipe receive;
hex paste parses via hhd-core's hex-dump/pattern parsers), mouse
click-to-place, wheel scrolling, window resize, output scaling
(HiDPI via `wl_output.scale` + buffer scale), server-side window
decorations.

Not yet: menus/dialogs (open/save-as/find/inspector/checksums),
size-change confirmation prompts, insert mode (except typing at
EOF), caret blinking, scrolling by drag, adapt-width (fixed 16
bytes/row), settings persistence. The egui frontend (`hhd-app`)
remains the full-featured one; this crate is the proof that the
backend needs nothing but Wayland + Cairo.
