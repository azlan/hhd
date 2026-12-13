# Architecture & HxD study notes

## 1. What we studied in HxD 2.5.0.0

Ran `C:\Program Files\HxD\HxD.exe`, opened it empty and with a test file
(bytes 0x00–0xFF plus `"Hello HxD clone\nThe quick brown fox 0123456789"`),
and read `readme.txt`, `changelog.txt`, `license.txt` from the install
folder. Observable layout that this clone reproduces:

- Menu bar: File / Edit / Search / View / Analysis / Tools / Window / Help;
  toolbar with New/Open/Save…, **bytes-per-row combo (16)**, **charset combo
  (Windows (ANSI))**, hex-mode combo.
- Editor header row: `Offset(h)` | `00 01 … 0F` | `Decoded text`.
- Caret in the active column, **ghost caret** (hollow rectangle) in the
  inactive column; modified bytes shown red/bold; alternating hex-column
  colours; tabs for open files; status bar `Offset(h): 0 … Overwrite`.
- Right dock "Special editors → Data inspector": rows Binary (8 bit),
  Int8, UInt8, Int16, UInt16, Int24, UInt24, Int32, UInt32, Int64, UInt64,
  LEB128, ULEB128, AnsiChar/char8_t, WideChar/char16_t, UTF-8 code point,
  Single (float32), Double (float64), OLETIME, FILETIME, DOS date,
  DOS time, DOS time & date, time_t (32 bit), time_t (64 bit), GUID,
  Disassembly (x86-16/32/64) — with `go to:` links on integer rows,
  array-navigation buttons (|◀ ◀ ▶ ▶|), Little/Big endian radios,
  "Hexadecimal basis (for integral numbers)" checkbox.
- From readme/changelog (feature inventory): instant opening of >4 GiB
  files with minimal file locking, data folding, unlimited undo,
  search/replace across datatypes (text incl. UTF-16LE, hex, int, float),
  checksums (Checksum-8…64, custom, CRC-16, CRC-16/CCITT-FALSE, CRC-32,
  CRC-32C, SHA-1/256/384/512, MD5…), statistics view, import/export of
  Intel HEX & Motorola S-Records **with undefined gaps**, source-code and
  formatted exports, split/join, shredder, file compare, disk editor,
  RAM editor, bookmarks (Ctrl+Shift+digit / Ctrl+digit),
  converter plugins. Items beyond the core file editor are roadmap here.

## 2. Frontend choice: why not raw Wayland + Cairo?

The prompt asked to consider **Wayland + Cairo** on Linux and suggest a
better alternative. Cairo is a fine CPU 2D drawing API, but it is only the
drawing layer. A Linux frontend also needs: Wayland protocol plumbing
(smithay-client-toolkit / wayland-client), IME (text-input), clipboard
(wl-data-device / primary selection), fractional HiDPI scaling, client-side
decorations that behave across compositors, file dialogs (xdg-portal),
accessibility. That is months of platform code before the first hex byte
renders — and the Windows build would need a *second* implementation
(Win32/GDI or Direct2D), splitting the UI in two.

| Option | Win32 + Wayland/X11 | Custom hex grid perf | Maturity for this app |
|---|---|---|---|
| **eframe (chosen at the time)** | winit handles all three; glow or wgpu renderer | excellent — immediate mode + custom `Painter` for the virtualized grid; framework widgets for panels/dialogs | high; single codebase, `rfd` gives native dialogs (xdg-portal on Wayland) |
| iced | winit + wgpu | good, but custom canvas + widget set is more constrained; Elm-style reboot per frame | good, larger API churn risk for custom widgets |
| Slint | its own backends (skia/femtovg) | declarative .slint UI fights a highly-custom virtualized grid | good for forms, weaker fit here |
| GPUI (Zed) | macOS-first, Windows/Linux improving | excellent perf | API not yet stable for embedding |
| Tauri/WebView | webview per OS | poor fit: DOM table for millions of rows, clipboard/IME quirks | rejected |
| Raw Wayland + Cairo / Win32+GDI | two hand-written frontends | Cairo is CPU-only; must hand-roll everything above | rejected (see above) |

**Decision:** `eframe 0.31.1` (glow renderer by default,
Wayland/X11 features on) + `rfd 0.15` (native file dialogs; on Linux it
uses xdg-desktop-portal, which is the correct Wayland citizen) +
`arboard` for clipboard read (API-driven paste behaves the same everywhere).
The hex view is a custom widget in each frontend: it asks the backend
only for the visible rows' `ByteInfo`s and paints offset/hex/text
columns — the same virtualization trick HxD uses for flicker-free
multi-GiB scrolling. The Windows frontend (`hhd-win32`) paints with GDI;
the Linux frontend (`hhd-wayland`) with Cairo over Wayland SHM buffers.

## 3. Backend/frontend split

```
┌──────────────────── hhd-win32 / hhd-wayland (frontends) ────────────────────┐
│ menus/toolbar/tabs · hexview painter · inspector pane · dialogs · status bar    │
│ subscribes to: ByteInfo rows, InspectorRow[], checksum results (mpsc thread)    │
└───────▲──────────────────────────────────────────────┬───────────────────────────┘
        │ read_range_info / inspect / find / compute   │ overwrite/insert/delete…
┌───────┴──────────────────────────── hhd-core (backend) ─────────────────────────┐
│ HexDocument (piece table) · search · inspector · checksum/stats · formats     │
│ ByteSource trait ── FileSource (seek reads, Windows FILE_SHARE_*)               │
│                   └─ MemorySource        (future: DiskSource, ProcessSource)    │
└─────────────────────────────────────────────────────────────────────────────────┘
        hhd-cli (headless) uses ONLY hhd-core — the split is exercised by tests.
```

Rules: `hhd-core` has no GUI/OS-window dependencies (only `iced-x86` for
disassembly and digest crates). The frontend never parses file formats or
interprets bytes itself. Background work (checksums/statistics over large
ranges) runs on a cloned document snapshot (`HexDocument: Clone` shares the
file source via `Arc`, copies only edit buffers) and returns over `mpsc`.

### Document model (`hhd-core::document`)

Piece table over buffer 0 (the untouched base source) plus append-only edit
buffers; pieces carry `modified` / `undefined` flags (red paint / sparse
gaps for Intel HEX, S-Record and future RAM-editor holes). Opening a file
only stats it — reads are short seek+reads for visible rows and 64 KiB
search chunks, so >4 GiB files open instantly. Undo snapshots are just the
piece list (small), hence unlimited undo; `begin_group`/`end_group` folds
replace-all/paste into one step. Save writes via temp-file + rename
(Windows: our handle is dropped before renaming over the target); a save
re-bases the piece table on the saved file and clears undo. `ByteSource`
is the seam for the RAM editor (probed live in HxD 2.5, not yet
implemented; disk editor not planned): a `ProcessSource` built from
the target's region map (Windows `VirtualQueryEx` +
`ReadProcessMemory`/`WriteProcessMemory`; Linux `/proc/<pid>/maps` +
`/proc/<pid>/mem`, the latter needing ptrace attach) with document
offsets = virtual addresses, unreadable ranges as undefined/folded
pieces, edits buffered in the piece table, and save = flush modified
pieces to the process (after HxD's direct-write warning; undo
cleared). Platform code lives behind `cfg(windows)`/`cfg(unix)` —
core document/search/inspector unchanged; frontends add only the
process-picker dialog and tab plumbing.

## 4. Testing

- `hhd-core`: 26 unit tests — document ops/undo/groups/save-roundtrip,
  goto-expr parser, chunk-boundary search, CRC/MD5/SHA known-answer vectors
  (CRC catalogue `"123456789"` values), inspector rows at offset 0 against
  HxD's own output for the same bytes, LEB128 round-trips, Intel HEX /
  S-Record round-trips with gaps, hex-dump paste parsing.
- `hhd-win32`: logic tests (no window needed) for the tab/selection model
  and the settings round-trip.
- Manual: launch the frontend on the same binary as HxD and compare views;
  `hhd-cli checksum` vs `certutil -hashfile` / Python hashlib.

## 5. Navigation & editing model (probed in the real HxD)

Probed by driving HxD 2.5.0.0 with synthetic input on a 64 KiB pattern
file and reading back the status bar (`Offset(h)`, `Block(h)`, `Length(h)`,
`* Modified *`, Overwrite/Insert), on-screen bytes, and caret/ghost-caret
pixels. Findings now implemented in the frontends:

- **Caret blink:** the active caret toggles ~530 ms (measured by pixel
  counts in the caret cell); the ghost caret in the inactive column is
  steady. Any caret movement restarts the visible phase.
- **Click placement:** clicking anywhere in the hex or text field places
  the caret at the clicked byte; in the hex field the click rounds to the
  nearest *nibble slot* (clicking a byte's trailing space goes to the next
  byte's slot 0). Clicking the offset column does nothing. Clicks beyond
  the data clamp to the EOF slot.
- **Nibble slots:** the caret is `(byte, slot 0|1)` in both columns
  (Ctrl+arrows move slot±1, also in the text column where the hex ghost
  caret mirrors the slot). Plain Right always lands byte+1/slot 0;
  plain Left from slot 1 goes to slot 0 of the same byte, from slot 0 to
  the previous byte slot 0. Up/Down preserve the slot; PgUp/PgDn move one
  screen page preserving column+slot; Home = row start (slot 0);
  End = *after* the row's last byte; Ctrl+Home/End = 0 / EOF (`len`).
  Tab switches column preserving the slot.
- **Hex typing:** digit at slot 0 replaces the high nibble immediately
  (low nibble preserved, byte shown modified at once) and moves between
  the nibbles; digit at slot 1 replaces the low nibble and advances.
  Arrowing away commits the half-typed byte. A byte pair is one undo step;
  undo returns the caret into the pair (backend `set_edit_hint`).
- **Insert mode & EOF:** a slot-0 digit in Insert mode (or at EOF in
  Overwrite) inserts a new byte `d0` at the caret — after confirmation
  (below) — caret between its nibbles; the next digit completes it.
- **Size-change confirmation:** any operation that changes the file size
  (insert-mode typing, EOF extension, Delete/Backspace, cut, paste-insert,
  Insert-bytes, size-changing replace/inspector edit) first shows the
  modal *"This operation changes the file-size. Do you want to proceed?"*
  with *"Do not ask this question again"*. OK applies the pending op
  (e.g. the inserted `C0` appears with caret between nibbles); Cancel
  aborts it (already-applied prefixes, e.g. a replaced selection, commit
  as their own undo step). Our clone gates the same operations through
  `confirm_size` with a pending-op closure; ticking "Do not ask again"
  persists `ask_on_size_change: false` in `hhd.jsonc` (per-user config
  dir, or beside the exe in portable mode — see `settings.rs`).
- **Delete/Backspace:** both prompt (size change), then delete the
  selection or the byte at/before the caret, shifting data. In the text
  column, printable characters (including Space) overwrite/insert per
  mode; Enter is a no-op. Typing over a selection deletes it first,
  grouped into one undo step with the typed character/digit.
- **Selection & scrolling:** drag and Shift+click/arrows extend from the
  anchor; status shows `Block(h): first-last` + `Length(h)`. Double-click
  in the text column selects a document-wide run of non-control bytes
  (observed `Block(h): 20-7D`, `Length(h): 5E`). Mouse wheel scrolls the
  view only (caret/status unchanged, ~3 rows per notch); Shift+wheel /
  trackpad X scrolls horizontally. Status-bar Offset panel click opens
  Go-to; Block/Length panels open Select-block (From/To or Length).
