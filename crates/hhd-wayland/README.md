# hhd-wayland (experimental)

The Linux HHD frontend, built directly on the Wayland protocols +
Cairo — no toolkit. The same `hhd-core` backend
(piece-table document, search, inspector data, encodings) drives it;
all platform code lives in `main.rs` plus the `ui.rs` widget toolkit.

Dependencies: `wayland-client`, `wayland-cursor`, `wayland-protocols`, `cairo-rs`
(system Cairo library), `xkbcommon` (system libxkbcommon for keymap
handling). Window decorations are server-side (negotiated via
`zxdg-decoration-v1`), the app_id is `hhd` (same desktop file/icon
as the main frontend), and buffers are double-buffered SHM pools
painted with Cairo's toy font API.

```sh
cargo build --release -p hhd-wayland
./target/release/hhd path/to/file.bin [more files...]
```

The binary target is named `hhd` (same output name as the win32
frontend): if both frontends are built into the same `target/`
directory, the last-built one wins the shared `target/release/hhd`
path — rebuild the frontend you want to run last.

## Scope

Feature parity with the **Windows build** of HHD, implemented
on the custom immediate-mode
widget toolkit in `ui.rs` (buttons, text fields with
click-to-position + Ctrl+C/X/V, combos, checkboxes/radios, menu
bar with submenus, tabs, modal dialogs, splitters, scroll regions):

- Full HxD-layout menus (File/Edit/Search/View/Analysis/Tools/
  Extras/Window/Help), toolbar (bytes/row, charset, offset-base
  combos), multi-tab editing.
- Hex/text view: modified/odd-column colours, byte groups,
  adapt-to-width, visible columns, offset bases, charsets,
  vertical scrollbar, horizontal scrolling (Shift+wheel/trackpad X).
- HxD caret model: blinking nibble caret (530 ms, reset on move)
  + dashed ghost, arrows by byte / Ctrl+arrows by nibble, hex
  typing per nibble with per-nibble undo, insert mode, text
  typing, typing-over-selection deletes first (grouped undo),
  Delete/Backspace ignored between nibbles, size-change
  confirmation ("do not ask again"), bookmarks (Ctrl/Shift+0-9,
  status label + gutter marker), drag selection, double-click
  word-select (text column), right-click context menus
  (editor + inspector, Shift+F10), file drag-and-drop.
- Shortcuts: Ctrl+O/S/Shift+S/N/W/Q/Z/Y/A/C/X/V/B/F/H/R/G/E/P/K,
  F3/Shift+F3 (F3 honors the Find direction), Ctrl+Alt+D/C/O/S,
  F5 Refresh, F6/Shift+F6 comparison cycling, Alt+Ins copy offset.
- Clipboard copy/paste/copy-as/copy-offset (wl_data_device),
  paste gating and the HxD invalid-hex error dialog.
- Data inspector: endian/hex-basis, row select with editor
  byte-range outline, inline value editing (core `encode_value`,
  size-gated when length-changing), array navigation buttons,
  go-to links, resizable splitter, hidden/order/renames prefs.
- Dialogs: Go to (base + relative-to radios), Select block
  (End/Length + base), Insert bytes (pattern repeated to a byte
  count), Fill (multi-pass hex/random with presets), Find
  (Text/Hex/Integer/Float tabs, direction, case-insensitive,
  UTF-16LE), Replace (prompt-on-replace, replace-all), Generate
  checksums (on-demand dialog: 17 algorithms incl. custom
  checksum/CRC, scope, compare) and Statistics (background
  threads, histogram), Options
  (5 pages: General/View/Format/Data-inspector/Export editing a
  draft settings copy), About, file tools (Split with presets +
  prompt-for-name, Concatenate with reorder, Wipe with the
  pick-files-then-passes flow and destructive confirmation),
  import/export (Intel HEX/S-Record/ETL/C), save selection.
- Search-all results dock (bottom panel, Checksum tab with
  per-document combo + single result row (check/cross icon,
  Usage, read-only Expected result, Refresh, row copy/delete),
  Search tab with bold hit excerpts, single-click select /
  double-click jump).
- Data comparison: setup dialog (two sources, tile
  vertical/horizontal, scope All/Selected) with tiled dual
  panes, scroll sync, pane-click activation, F6 cycling and a
  status-bar End-compare button.
- Settings (`~/.config/hhd/hhd.jsonc`, shared config name with
  the Win32 frontend; a legacy `hhd-wayland.json` is still read
  as fallback and migrated on first save): size-change prompt, offset base,
  bytes-per-row, charset, inspector, adapt-width, visible
  columns, byte group, hex case, backups (.bak on save),
  open-maximized, parallel-instances (stored), config reset
  mode, theme (light/dark), editor font family/size, format
  colours/backgrounds + bold/italic/underline flags, inspector hidden/order/renames, export
  record lengths and C-export char/byte mode. The font-*file*
  setting (TTF/OTF path) is loaded via system FreeType +
  Cairo's FT backend (linked directly, no extra crate); the
  file's single face is used for all editor text (bold/italic
  attributes fall back to that same face), and an unreadable
  path silently falls back to the family-name font. Family
  name (resolved via fontconfig) and size apply as before.
- Output scaling (HiDPI via `wl_output.scale` + buffer scale),
  server-side decorations, multiple files from the command line
  and by drag-and-drop, Open/Save dialogs via the xdg portal (rfd).
- Window session restore via `xdg-session-management-v1` where the
  compositor supports it (KWin/Mutter): the compositor-issued session
  id persists in `hhd.jsonc` (`session_id`, flock-guarded against
  parallel instances) and size/position/workspace state is restored
  by the compositor; elsewhere (sway/wlroots) only the saved
  size + maximized state is restored, as before.
