# hhd-win32 (experimental)

A third HHD frontend built directly on the Windows API —
no winit, no resource script. The same `hhd-core` backend
(piece-table document, search, inspector, encodings, checksums,
formats) drives it; platform code is hand-written Win32 hosted by
the `windows-sys` bindings (window classes, GDI painting, native
controls, comdlg32 file dialogs, clipboard, printing).

The layout/glyphs replicate the real HxD 2.5 window (probed with
live screenshots of `C:\Program Files\HxD\HxD.exe`): menu bar
(File…Help), icon toolbar with bytes-per-row / charset / offset-base
combos, document tabs, blue offset + header columns, red modified
bytes, mauve odd columns, decoded-text column, nibble caret bar
with dashed ghost, right-hand "Special editors" data inspector
(`go to:` links, byte-order radios, hex-basis), bottom Results
pane (Checksum / Search tabs; checksums generated on demand via
Analysis > Checksums...), and the
segmented status bar (Offset / Block / Length / * Modified * /
Overwrite|Insert / column+charset), whose panels are clickable
like HxD's.

Unlike HxD (which is DPI-unaware and blurry at 200% scaling), this
frontend is per-monitor DPI aware (v2): fonts, row metrics and all
layout scale with the window DPI and are rebuilt on
`WM_DPICHANGED`.

```powershell
cargo build --release -p hhd-win32
.\target\release\hhd.exe path\to\file.bin
```

## Scope (v1)

Implemented: multi-tab editing (recent files, drag-and-drop),
hex/text caret model identical to HxD (per-nibble
typing + per-nibble undo, insert mode, size-change confirmation
with "do not ask again"), keyboard navigation, click/drag/double-
click word selection, wheel + scrollbar scrolling, clipboard
(copy hex/text, copy-as Pascal/C/C#/Java/VB.NET/PureBasic/
Editor-view/HTML/RTF/TeX, copy offset, paste insert/write),
full HxD-layout menus, Find (Text/Hex/Integer/Float tabs,
directions, case-insensitive, UTF-16LE) + Replace (prompt-on-
replace, replace-all) + Search-all results, Go to, Select block,
Insert bytes, multi-pass Fill, data inspector (string-navigate
buttons, double-click inline value editing), Generate checksums
dialog (Analysis > Checksums...: 17 algorithms incl. custom
checksum/CRC sub-dialogs, All/Selected scope, optional compare)
+ Checksums pane (per-document combo, single result row with
check/cross icon + Usage, Refresh, read-only Expected result),
Statistics dialog,
Options dialog, import/export (Intel HEX / S-Record / ETL / C
array), save selection, file tools (Split / Concatenate /
Shredder), data comparison (diff cycling with F6/Shift+F6),
printing (PrintDlg + GDI hex dump), bookmarks (Ctrl+0-9),
context menus (editor + inspector). Settings persist to
`%APPDATA%\HHD\hhd.jsonc` (shared config name with the Wayland
frontend; a legacy `hhd-win32.json` is still read as fallback).

Not yet: dual-pane comparison view (F6 cycling only), disk/RAM
editors (out of scope, menu items show an explanation), tiled
document windows (tabs are used), statistics histogram bars
(summary + top bytes as text), custom fonts/themes/colours from
the Options dialog (subset only).
