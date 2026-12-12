# HHD

A clean-room Rust clone of the **HxD Hex Editor** workflow — tabs, nibble-caret
hex/text editing, data inspector, find/replace, checksums, import/export,
file tools, comparison and printing — built from observing the real HxD
(2.5.0.0) as a black box. Strict backend/frontend split: `hhd-core` is a
platform-agnostic library with no GUI dependencies (piece-table document,
search, inspector, formats, encodings), `hhd-app` is the egui/eframe frontend
(Windows and Linux/Wayland from the same eframe code), and `hhd-cli`
drives the core headlessly, which also serves as proof the backend needs no GUI.

**Highlights**

- **HxD editing model, probed live:** the caret is a nibble slot in both
  columns — plain blinking vertical bar in the active column, steady dashed
  ghost in the other; hex typing writes per nibble with per-nibble undo
  (`FF` → Ctrl+Z → `F1`); plain arrows move by byte, Ctrl+arrows by nibble;
  Backspace/Delete are ignored between nibbles; modified bytes in red, odd
  hex columns in HxD's mauve-brown, decoded text always in the base colour.
  Every size-changing operation goes through HxD's “This operation changes
  the file-size” confirmation (remembered if you tick “Do not ask again”).

- **Large files stay large:** a piece-table document over a lazy file source —
  opening reads only metadata, rendering reads only the visible rows, search
  streams in 64 KiB chunks, save streams to a temp file + rename. RAM grows
  with edits, not file size; multi-gigabyte images scroll instantly.

- **Data inspector** dock: Binary, Int8–64/UInt8–64, Int24/UInt24,
  LEB128/ULEB128, char8_t/char16_t, UTF-8 code points, float32/64,
  OLETime/FILETIME/DOS date/time/time_t, GUID and x86-16/32/64 disassembly
  (iced-x86), with endian and hex-basis toggles, `go to:` links, array
  navigation, inline editing of the numeric types — and a resizable pane
  that actually stays where you drag it.

- **Find & Replace** as separate HxD-style dialogs: Text/Hex/Integer/Float
  tabs, All/Forward/Backward direction, UTF-16LE text option,
  case-insensitive by default, prompt-on-replace, and a Search-all results
  dock (Ctrl+Alt+S) with hex/text excerpts.

- **Formats in and out:** import Intel HEX, Motorola S-Record and ETL
  Extended (sparse — gaps stay undefined); export Intel HEX, Motorola
  S-Record and C arrays (record lengths configurable); Copy-as for Pascal,
  C, C#, Java, VB.NET, PureBasic, Editor view, HTML, RTF and TeX.

- **Analysis & tools:** checksums (Checksum-8/16/32/64, CRC-16,
  CRC-16/CCITT-FALSE, CRC-32, CRC-32C, MD5, SHA-1/256/384/512) and byte
  statistics with Shannon entropy on background threads; data comparison
  (Ctrl+K, F6/Shift+F6 diff navigation, tiled synchronized panes); file
  tools (Split, Concatenate, secure Wipe/Shredder); printing (Ctrl+P) via
  the system dialog on Windows (on Linux it currently reports unsupported).

- **Encodings:** full Windows-1252, DOS (CP437), MacRoman and EBCDIC (CP037)
  tables — cross-checked against HxD captures.

- **Preferences** (`Extras > Options`, Ctrl+Alt+O): General/View/Format/
  Data-inspector/Export pages editing a draft settings copy, persisted to
  `hhd.jsonc` (JSONC — comments and trailing commas OK). Analysis menu,
  HxD-layout menus throughout (File with Recent/Import/Export submenus,
  Edit with Copy-as, View setting submenus, Window document list).

## Screenshots

Editor with data inspector — offset column, alternating odd hex columns,
decoded text, status bar with Block/Length panels:

![HHD editor](docs/screenshots/hhd-editor.png)

Options dialog (Extras > Options):

![HHD options](docs/screenshots/hhd-options.png)

## Build

Requirements: a stable Rust toolchain (`cargo`). Windows and Linux are
both supported from the same code (printing is Windows-only and reports
so on Linux). On Fedora, the system libraries eframe links against come
with e.g.:

```sh
sudo dnf install gcc pkgconf-pkg-config libxkbcommon-devel \
    wayland-devel libX11-devel libxcb-devel fontconfig-devel freetype-devel
```

On other distros install the equivalents of the pkg-config modules
`xkbcommon`, `wayland-client`, `x11`, `xcb` (+ render/shape/xfixes),
`fontconfig` and `freetype2`.

```powershell
build.bat                                   # release: target\release\hhd.exe + hhd-cli.exe
cargo build -p hhd-app                      # debug frontend
cargo run -p hhd-app -- path\to\file.bin    # run (several files may be given)
cargo test --workspace                      # tests: core logic + frontend logic + settings
```

```sh
./build.sh                                  # release: target/release/hhd + hhd-cli
./build.sh x11                              # X11-only release (no Wayland deps, see below)
cargo build -p hhd-app                      # debug frontend
cargo run -p hhd-app -- path/to/file.bin    # run (several files may be given)
cargo test --workspace
./packaging/install.sh                      # optional: install to ~/.local (menu entry + icon)
```

The Linux build runs natively on Wayland (and X11): the clipboard uses
the Wayland data-control protocol (falling back to X11), and file
dialogs go through the xdg-desktop-portal, so the native KDE/GNOME
dialogs appear. There is also an experimental second frontend
(`crates/hhd-wayland`, package `hhd-wayland`, binary target `hhd`),
built directly on the Wayland protocols + Cairo with no
egui/winit over the same `hhd-core` (see its README for scope). The default build already selects X11 at runtime when
Wayland is unavailable; for systems with no Wayland libraries at all,
`./build.sh x11` builds an X11-only binary (no Wayland window or
clipboard backends, and no Wayland development libraries needed at
compile time — the equivalent cargo invocation is
`cargo build -p hhd-app --no-default-features`).

Running with no argument opens an empty editor; file paths open as tabs and
drag & drop works too. On Windows `hhd.exe` is a GUI-subsystem binary
(no console window); on Linux both are plain ELF binaries and `hhd`
simply opens its window. `hhd-cli` stays a console tool:

```sh
hhd-cli info HxD.exe                        # size + inspector rows at offset 0
hhd-cli checksum big.iso                    # all digests (or one algorithm by name)
hhd-cli find file.bin "DE AD ?F"            # hex pattern, offsets as 0x...
hhd-cli stats file.bin                      # byte frequencies + entropy
hhd-cli dump file.bin [bytes-per-row]       # hex dump of the first 4 KiB
```

## Usage

The window follows HxD: tab bar on top, offset/hex/decoded-text columns,
data inspector dock on the right (resizable, `View > Data inspector` or
Ctrl+Alt+D), status bar below with clickable `Offset(h)` (→ Go to),
`Block(h)`/`Length(h)` (→ Select block), `* Modified *` and Insert/Overwrite.

Editing basics: click rounds to the nearest nibble slot; Shift+click/arrow
extends the selection (HxD end-exclusive model — extending onto a fresh byte
at nibble 0 excludes it); double-click selects a run of printable text;
`Ins` toggles overwrite/insert; typing at EOF inserts (after the size-change
confirmation). `Ctrl+V` is paste-insert, `Ctrl+B` paste-write, as in HxD.

| Key | Action |
|---|---|
| Ctrl+O / Ctrl+S / Ctrl+Shift+S / Ctrl+N | Open / Save / Save As / New |
| Ctrl+Z / Ctrl+Y | Undo / Redo |
| Ctrl+F / Ctrl+H | Find… / Replace… dialogs |
| F3 / Shift+F3 | Find next / previous |
| Ctrl+Alt+S | Toggle Search results dock (fill it via Find's “Search all”) |
| Ctrl+G | Go to offset |
| Ctrl+E | Select block |
| Ctrl+P | Print… |
| Ctrl+K, then F6 / Shift+F6 | Data comparison; next/previous difference |
| Ctrl+Alt+D / Ctrl+Alt+C | Toggle inspector / checksums |
| Ctrl+Alt+O | Options… |
| Ctrl+A / Ctrl+C / Ctrl+X / Ctrl+V / Ctrl+B | Select all / Copy / Cut / Paste insert / Paste write |
| Ctrl+Insert / Shift+Insert / Shift+Delete | Copy / Paste-insert / Cut (HxD) |
| Alt+Ins | Copy caret offset (current base) |
| Tab | Switch hex ↔ text column (nibble slot preserved) |
| Ins | Toggle Overwrite / Insert |
| Ctrl+0–9 / Ctrl+Shift+0–9 | Go to / set bookmark |
| Arrows / Ctrl+Arrows | By byte / by nibble slot (Shift extends selection) |
| PgUp/PgDn, Home/End | Page; row start / after the row's last byte |
| Ctrl+Home / Ctrl+End | Start / EOF |
| F5 | Refresh (reload from disk if unmodified) |
| Esc | Clear selection; from a text field, back to the editor |

Settings live in `hhd.jsonc`: `%APPDATA%\HHD\hhd.jsonc` on Windows,
`~/.config/hhd/hhd.jsonc` on Linux — or beside the executable in portable
mode (a `hhd.jsonc` already there, or `HHD_PORTABLE=1`). Keys cover the
size-change prompt, offset base, bytes-per-row, charset (by label),
inspector visibility, adapt-width, visible columns, byte group, recent
files, hex case, backups, theme, font, format colours and inspector
visibility/order/renames, and export record lengths.

## License

MIT OR Apache-2.0 (see `Cargo.toml`).

“HxD” is a trademark of its respective owner. This project is not affiliated
with, sponsored, or endorsed by the HxD authors; HxD itself is © Maël Hörz.
