# HHD — a hex editor clone (inspired by HxD)

A clean-room Rust clone of the **HxD Hex Editor** workflow (HxD 2.5.0.0 by
Maël Hörz, studied by running `C:\Program Files\HxD\HxD.exe` and reading the
`readme.txt` / `changelog.txt` / `license.txt` in its install folder).
No HxD code, assets, or translations are used — only the observable
behaviour and documented feature list informed this implementation.

## Layout (backend / frontend separation)

```
crates/
  hhd-core/   BACKEND — platform-agnostic, no GUI dependencies
              piece-table document (instant open of >4 GiB files), undo,
              search/replace, data inspector, checksums, statistics,
              Intel HEX / S-Record / C import & export, encodings
  hhd-app/    FRONTEND — egui/eframe hex editor UI (Windows today;
              same binary builds for Linux/Wayland — see docs/ARCHITECTURE.md)
  hhd-cli/    headless CLI over hhd-core (proves the backend needs no GUI)
```

## Running

```sh
cargo run -p hhd-app                       # empty editor
cargo run -p hhd-app -- path/to/file.bin   # open a file (drag & drop works too)
cargo run -p hhd-cli -- checksum big.iso sha256
cargo run -p hhd-cli -- info HxD.exe
cargo test --workspace                     # 30 backend + frontend-logic tests
```

## Implemented (HxD parity for the core file-editing workflow)

- Tabs (open several files, `*` marks modified, close prompts to save),
  New / Open / Save / Save As / recent files, drag & drop of files.
- Hex view like HxD: `Offset(h)` column, hex columns (00–0F header),
  decoded-text column, **blinking caret** (~530 ms; ghost caret in the
  inactive column stays steady), modified bytes in red, alternating
  8-byte column bands, custom scrollbar, mouse-wheel scrolling
  (Shift+wheel scrolls horizontally), bytes-per-row 8/16/32/48/64/128.
- Editing (HxD nibble-caret model, probed in the real HxD): click anywhere
  in the hex or text field to place the caret (clicks round to the nearest
  nibble slot); a hex digit replaces the nibble under the caret and moves
  between the nibbles, the next digit completes the byte — a typed byte
  is one undo step and undo returns the caret into the pair. Plain arrows
  move by byte, Ctrl+arrows by nibble, Up/Down preserve the nibble slot,
  Home = row start, End = *after* the row's last byte, PgUp/PgDn = one
  screen page. Overwrite/Insert mode (`Ins` key or status-bar button);
  selection by mouse drag / Shift+arrows / Shift+click / double-click word
  (document-wide). Any operation that changes the file size (insert-mode
  typing, typing at EOF, Delete/Backspace, cut, paste-insert, insert
  bytes, size-changing replace/edit) first shows HxD's
  *"This operation changes the file-size. Do you want to proceed?"*
  confirmation, with a session-scoped "Do not ask this question again".
  Unlimited undo/redo, grouped where HxD groups (replace-all, paste,
  typing over a selection), restoring the caret to the edit location.
- Clipboard: copy text / copy as hex dump, paste overwrite / paste insert
  (accepts hex dumps with offset columns), cut.
- Find & replace: text or hex pattern, case-insensitive text search,
  find next/previous (F3 / Shift+F3), replace, replace all. Streaming
  search — works on multi-gigabyte files.
- Go to offset (`Ctrl+G`): hex or decimal, absolute or relative (`+10`, `-12`).
- Bookmarks: `Ctrl+Shift+0-9` set, `Ctrl+0-9` go (HxD semantics), `▶` marker.
- **Data inspector** dock (right): Binary, Int8–64/UInt8–64, Int24/UInt24,
  LEB128/ULEB128, char8_t/char16_t, UTF-8 code point, float32/64,
  OLETime/FILETIME/DOS date/time/time_t, GUID, x86-16/32/64 disassembly —
  with HxD's `go to:` links, first/prev/next/last array navigation,
  little/big-endian toggle, hex-basis toggle, and inline editing of the
  numeric types.
- Analysis: checksums/digests over the selection or whole file
  (Checksum-8/16/32/64, CRC-16, CRC-16/CCITT-FALSE, CRC-32, CRC-32C,
  MD5, SHA-1/256/384/512; custom-width checksum in the backend),
  statistics histogram + Shannon entropy.
- File/Edit: Insert bytes, Fill selection, recent files, Save all /
  Save selection, import Intel HEX / Motorola S-Record (sparse, gaps
  become undefined regions), export Intel HEX / S-Record / C array
  (gaps preserved as record breaks), Edit > Copy as (Pascal, C, C#,
  Java, Visual Basic .NET and PureBasic source arrays, plus Editor
  view / HTML / RTF / TeX formatted copies of the selection).
- Status bar like HxD: `Offset(h)` (click → Go to), `Block(h): a-b` +
  `Length(h)` when selected (click → Select block dialog: From/To or
  Length), `* Modified *`, Insert/Overwrite.

### Shortcuts

| Key | Action |
|---|---|
| Ctrl+O / Ctrl+S / Ctrl+Shift+S / Ctrl+N | Open / Save / Save As / New |
| Ctrl+Z / Ctrl+Y (or Ctrl+Shift+Z) | Undo / Redo |
| Ctrl+F or Ctrl+H | Find & replace dialog |
| F3 / Shift+F3 | Find next / previous (honors the dialog's direction) |
| Ctrl+Alt+S | Toggle Search results dock |
| Ctrl+G | Go to offset |
| Ctrl+A / Ctrl+C / Ctrl+X / Ctrl+V | Select all / Copy / Cut / Paste |
| Ctrl+Insert / Shift+Insert / Shift+Delete | Copy / Paste-insert / Cut (HxD) |
| Tab | Switch hex ↔ text column (nibble slot preserved) |
| Ins | Toggle Overwrite / Insert |
| Ctrl+0-9 / Ctrl+Shift+0-9 | Go to / set bookmark |
| Arrows / Ctrl+Arrows | By byte / by nibble slot (Shift extends selection) |
| Up/Down, PgUp/PgDn | Row / page (nibble slot preserved) |
| Home / End | Row start / after the row's last byte |
| Ctrl+Home / Ctrl+End | Start / EOF position |
| Esc | Clear selection; close Find dialog; from a text field, back to editor |

## Platform plan (Windows now, Linux/Wayland later)

**Do not hand-roll Wayland + Cairo.** The frontend uses `eframe`/`egui`
(winit + glow/wgpu under the hood), which already targets Win32, Wayland
and X11 through one API — the Linux build is a recompile, not a rewrite.
Raw Wayland would mean hand-implementing fractional scaling, IME, clipboard
and decorations on top of Cairo's CPU 2D canvas. Full comparison in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Known limitations / roadmap

Deliberately not yet implemented (HxD has them; see its readme):
disk editor, RAM/process-memory editor, file compare, split/concatenate,
shredder (secure delete), printing, data-type-converter plugins,
custom-checksum settings UI (backend supports it), ETL import,
preferences dialog,
multiple floating windows. Also: charsets beyond Windows (ANSI) currently
fall back to Latin-1 behaviour in the text column; saving clears undo
history; double-click word boundaries approximate HxD's
(control-character delimited). Settings (including "Do not ask again" for
size-change prompts, offset base, bytes-per-row, charset, recent files)
persist in `hhd.jsonc` — `%APPDATA%\HHD\hhd.jsonc` on Windows,
`~/.config/hhd/hhd.jsonc` on Linux, or beside the exe in portable mode
(existing `hhd.jsonc` there, or `HHD_PORTABLE=1`).

## License

MIT OR Apache-2.0 (see `Cargo.toml`). HxD itself is © Maël Hörz —
this project is an independent clone for study, not a copy of its code.
