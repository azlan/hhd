# AGENTS.md — HHD Hex Editor (project knowledge for coding agents)

## What this is

**HHD** is a clean-room Rust clone of the HxD Hex Editor workflow
(HxD 2.5.0.0 by Maël Hörz). Study reference (do not copy code/assets):
run `C:\Program Files\HxD\HxD.exe`; its install folder has
`readme.txt` / `changelog.txt` / `license.txt` with the full feature list.
All behaviour below was probed live in the real HxD (see
`docs/ARCHITECTURE.md` §5 for the detailed findings log).

## Workspace layout (strict backend/frontend split — do not blur it)

```
crates/hhd-core/   BACKEND, platform-agnostic, zero GUI deps
  document.rs      piece-table HexDocument (ByteSource trait: File/Memory),
                   undo groups + caret hints, save via temp+rename
  search.rs        streaming find/replace, hex-pattern/hex-dump parsing
  inspector.rs     data-inspector types, dates, LEB128, iced-x86 disassembly
  checksum.rs      CRCs (own tables), MD5/SHA via digest crates, statistics
  formats.rs       Intel HEX / S-Record import/export (sparse undefined gaps), C export
  encoding.rs      Windows-1252 full; DOS/Mac/EBCDIC = Latin-1 fallback (TODO: real CP437/Mac/EBCDIC tables)
crates/hhd-cli/    headless CLI over hhd-core (info/checksum/find/stats/dump)
crates/hhd-wayland/ FRONTEND (Linux-only): raw Wayland protocol + Cairo
                   SHM painting, no toolkit; full feature parity via a
                   custom widget toolkit (ui.rs: buttons/text fields/
                   combos/menus/tabs/dialogs). Binary `hhd`.
                   Settings in ~/.config/hhd/hhd-wayland.json.
crates/hhd-win32/  FRONTEND (Windows-only): pure Win32 API via
                   windows-sys (no egui/winit, no .rc resources), GDI
                   painting, native controls/menus/file dialogs. Main
                   window replicates the HxD layout from live screenshots
                   (menu bar, icon toolbar + combos, tabs, hex view,
                   Special editors inspector, bottom Results pane,
                   segmented status bar). Per-monitor DPI aware v2
                   (HxD itself is DPI-unaware/blurry at 200%). Binary
                   `hhd`. Settings in %APPDATA%\HHD\hhd-win32.json.
                   Non-Windows builds stub out.
```

The former egui frontend (`hhd-app`) was removed 2026-12-12; the
remaining frontends are `hhd-win32` (Windows) and `hhd-wayland` (Linux).

Rules: frontend never parses formats or interprets bytes itself — it only
renders `ByteInfo`/inspector rows and calls `HexDocument` ops. Background
checksums/stats use `HexDocument: Clone` snapshots (shares base via Arc).
Future disk/RAM editors = new `ByteSource` impls (platform cfg), core unchanged.

## Build / test / run

```powershell
taskkill /IM hhd.exe /F       # Windows: ALWAYS kill the running app before rebuilding — the linker cannot overwrite a running exe (os error 5 / "Access is denied")
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"   # rustc may not be on PATH in fresh shells
cargo test -p hhd-core -p hhd-cli -p hhd-win32   # core logic + win32 tab/settings tests (hhd-wayland is Linux-only)
cargo build -p hhd-win32      # debug: target\debug\hhd.exe
cargo build --release -p hhd-win32 -p hhd-cli --locked   # production: target\release\hhd.exe
cargo run -p hhd-win32 -- path\to\file.bin
./build.sh                    # Linux release: hhd + hhd-cli (on Linux)
```

Pinned deps (do not casually upgrade): `rfd` 0.15, `iced-x86` 1.21+,
`serde_json` 1 (settings only), digest crates; `windows-sys` 0.59
(win32 frontend), `wayland-client` 0.31 / `cairo-rs` 0.22 (wayland frontend).

## HxD behaviour model (implemented — keep in sync when touching input)

- **Caret** is a nibble slot `(byte, 0|1)` in both columns. Active caret =
  plain **vertical bar** at the slot (no box around the byte — user
  requirement); ghost caret in the inactive column = steady dashed outline.
  Active caret blinks ~530 ms, resets on any caret movement; ghost steady.
  EOF caret = same blinking vertical bar (no box) + dashed ghost.
  Inspector-range highlight (blue outline) only for types with `byte_len > 1`.
- **Clicks** round to nearest nibble slot; offset-column clicks are no-ops;
  clicks clamp to EOF slot. Shift+click extends selection. Double-click
  word-selects an identifier run ([A-Za-z0-9_]) in the TEXT column only
  (re-probed: hex-column double-click just places the caret; caret ends
  at the word start); on a non-word char it leaves just the caret.
- **Arrows:** plain ←/→ by byte (→ always next byte slot 0; ← from slot 1 →
  slot 0 same byte); **Ctrl+←/→ by nibble slot**; ↑/↓ and PgUp/PgDn preserve
  slot; Home = row start; **End = after the row's last byte**; Ctrl+Home/End
  = 0/EOF. Tab switches column preserving slot (blocked if column hidden).
- **Hex typing:** digit at slot 0 replaces high nibble (low preserved,
  written immediately, caret between nibbles); digit at slot 1 replaces low
  and advances. Arrow-away commits. **Each nibble is its own undo step**
  (HxD: `FF` → Ctrl+Z → `F1`); undo restores caret via backend edit hints
  (`set_edit_hint(byte, 1)` for hex digits).
- **Insert mode / EOF:** slot-0 digit inserts new byte `d0` (size-change
  prompt first, see below), caret to its slot 1; next digit completes it.
  Text typing analogous per character. Enter in text column = no-op.
- **Size-change confirmation:** any file-size-changing op (insert typing,
  EOF extension, Delete/Backspace, Cut, paste-insert/overflowing paste,
  Insert-bytes, size-changing replace/inspector edit) goes through
  `confirm_size(Box<dyn FnOnce(&mut Tab)>)` → modal "This operation changes
  the file-size. Do you want to proceed?" + "Do not ask this question
  again". NOTE: HxD's Ctrl+V is Paste **insert**; Ctrl+B is Paste write.
- **Status bar:** `Offset(h|d|o)` (click → Go to), `Block(h): a-b` +
  `Length(h)` when selected (click → Select block), `* Modified *`, mode.
  Global offset base (toolbar combo) drives offset column, status, Goto/
  Select-block dialog defaults, Alt+Ins copy format (bare digits, e.g. `2A`).
- **Shortcuts:** Ctrl+O/S/Shift+S/N/Z/Y/F/R/G/E/A/C/X/V/B, Ctrl+Insert=Copy,
  Shift+Insert=Paste-insert, Shift+Delete=Cut, Alt+Ins=copy offset,
  Ctrl+F4=close tab, Ctrl+Alt+D/C=inspector/checksums, F3/Shift+F3=find,
  F5=Refresh (reload from disk if unmodified), Esc=clear selection / blur
  text field back to editor, Ins=toggle insert, bookmarks Ctrl(+Shift)+0-9.

## Settings persistence (per frontend)

- Windows frontend (`hhd-win32`): `%APPDATA%\HHD\hhd-win32.json`; portable
  beside the exe if `hhd-win32.json` exists there or `HHD_PORTABLE` set.
- Linux frontend (`hhd-wayland`): `$XDG_CONFIG_HOME/hhd/hhd-wayland.json`
  (or `~/.config/hhd/`).
- Keys mirror each other where they exist (`ask_on_size_change`, `offset_base`,
  `bytes_per_row`, `charset` (by label), `show_inspector`, `adapt_width`,
  `visible_columns`, `byte_group`, `recent_files`, …). Saved when "Do not
  ask again" is ticked and on window close; loaded at startup. These files
  are *user prefs* — this AGENTS.md is *developer knowledge*; don't confuse
  them.

## GUI testing lessons (hard-won — read before probing HxD or the app)

- **Unit tests bypass the GUI event system** and gave false confidence twice.
  Always verify GUI behaviour live with PyAutoGUI/pywinauto (Windows;
  installed user-level: pyautogui 0.9.54, pywinauto 0.6.9, Pillow)
  driving the real binary, and assert on saved file bytes where
  possible. (Linux equivalents: wdotool/xdotool/Pillow — see the
  Linux automation bullet below.)
- Screen is 3840×2160 physical @200% scaling. PyAutoGUI uses physical
  pixels; compute clicks as fractions of the pywinauto window rect.
  PrintWindow/PowerShell captures under DPI virtualization are unreliable
  for GPU-composited windows — prefer `pyautogui.screenshot()` (physical).
- For app buttons/menus prefer pywinauto UIA `click_input()` (Invoke) over
  pyautogui clicks at UIA-rect centers: at 200% DPI the latter repeatedly
  only *focused* small buttons (~100px: OK, Replace, Statistics menu item)
  without activating them, while `click_input()` worked every time
  (checkbox tick, Analysis menu, Replace, toolbar Save As). UIA
  `window_text()` returns '' for egui TextEdits — verify field contents by
  screenshot, not UIA text. Shortcuts (Ctrl+Alt+C, Ctrl+Shift+S) are
  swallowed while a text field has focus (focus guard) — press Esc first
  (returns focus to the editor; note Esc also clears the hex selection).
- egui `clicked()`/`double_clicked()` fire on the *release* frame, when
  `is_pointer_button_down_on()` is already false — gating caret placement
  on it silently broke plain clicks (only drags moved the caret; the
  user-reported "can't click to place cursor" bug). Place caret/anchor on
  mouse-down (`pointer.button_pressed(Primary)`) and check
  `double_clicked()` before `pressed` (egui may flag both on the second
  press frame). Verify click placement by asserting the status-bar Offset
  *changed* — typing after a click proves nothing when the caret starts
  at 0 anyway (false confidence twice).
- egui only delivers `Event::Text` to focused text widgets, so the custom
  hexview reads **Key events** (`key_to_char` maps logical keys). Reintroducing
  Event::Text-based typing will silently break editing.
- **Focus-lock filter is load-bearing:** hexview calls
  `set_focus_lock_filter(arrows+tab+escape)` every frame while focused.
  Without it, egui's begin_pass focus navigation moves focus to the
  inspector on the first arrow press and *all* editor keys die (the
  "editing doesn't work at all" bug). Likewise derive Ctrl/Shift from
  event-carried modifiers, not the end-of-frame snapshot (batched
  keydown+keyup loses them), and never early-return after movement
  handling (batched character keys in the same frame get dropped).
- **Linux automation (wdotool + Pillow; xdotool for X11 only):**
  tools on this machine: wdotool 0.5.3, xdotool 4.20260303.1, Pillow
  12.3.0 (pip --user, installed alongside pyautogui 0.9.54 — but
  pyautogui is gated on native Wayland, see below; don't retry it).
  Native Wayland windows cannot be driven by xdotool/pyautogui (KDE
  Remote Control gate; pygetwindow does not support Linux at all).
  Use `wdotool` (KDE libei
  portal; token cached after first Allow) for `key`/`type`/`mousemove`/
  `click`/`windowactivate`/`search`/`getwindowgeometry` in *logical*
  coordinates, and Pillow `ImageGrab.grab()` for screenshots in
  *physical* pixels — at 200% scaling logical = physical/2, and the
  status-bar Offset can be read from a physical crop while clicks use
  logical coords (calibrate the row band once per layout: reset with
  Ctrl+Home, click, read Offset). xdotool (and PyAutoGUI) still work
  for the X11 backend (`WINIT_UNIX_BACKEND=x11`, WAYLAND_DISPLAY
  unset) — window list/activate and keyboard are fine there, but
  XWayland coordinate scaling makes clicks unreliable, so prefer
  native Wayland + wdotool and keep xdotool to X11-backend tests.
  Assert on saved file bytes + wl-paste output, as on Windows.
- The user works on this machine concurrently; foreground can be stolen
  mid-test. Verify with ctypes AttachThreadInput + `GetForegroundWindow`
  before each step and retry; expect occasional flakes, re-run before
  concluding a bug. HxD probing helpers were left in `%TEMP%\opencode`
  (`probe.py` keybd_event DSL, `cap*.ps1`, zoom/montage scripts) — recreate
  equivalents with PyAutoGUI as needed. Never save over the user's files;
  probe on copies in TEMP. HxD itself is often already running — reuse it.
- pywinauto UIA can find egui buttons/checkboxes by name (accesskit) inside
  the main window (e.g. Confirm dialog OK/checkbox) — more reliable than
  pixel-clicking dialogs. Win32 backend finds Delphi dialogs (HxD Goto).

## Status / roadmap

Implemented: full core editor (tabs, hex/text editing, inspector,
find/replace basic, goto/select-block, checksums/stats, import/export
Intel/S-Record/C, insert/fill, bookmarks, paste modes, settings),
HxD-layout menus (File with Recent/Import/Export submenus, Edit with
Copy-as submenu, View setting submenus, Window doc list), Copy-as
formats (Pascal/C/C#/Java/VB.NET/PureBasic/Editor view/HTML/RTF/TeX —
probed byte-exact from HxD, core `copyas.rs`), Save all/selection,
Close all, Find dialog with Text/Hex/Integer/Float tabs, direction
radios (All/Forward/Backward), UTF-16LE text encoding option,
case-insensitive default, Search-all results dock (Ctrl+Alt+S).
Selection follows HxD's caret-position model (end-exclusive:
extending onto a fresh byte at nibble 0 excludes it).
Also implemented since: separate Replace dialog (prompt-on-replace),
File tools (Split/Concatenate/Shredder) + best-effort ETL import,
full DOS/Mac/EBCDIC charset tables, data comparison (Ctrl+K, F6),
printing (Ctrl+P, Win32 PrintDlg+GDI), and the Options dialog
(Extras > Options, Ctrl+Alt+O: General/View/Format/Data-inspector/
Export pages editing a draft Settings copy, persisted per frontend
(hhd-win32.json / hhd-wayland.json)).
Remaining known gap vs HxD: disk/RAM editors (out of scope).

**Linux frontend (`hhd-wayland`, verified live 2026-12-11 on Fedora 45,
KDE Wayland):** `hhd-core` needed no changes (the `FILE_SHARE_*` cfg in
`FileSource::open` is Windows-gated). The frontend speaks raw Wayland
protocol + Cairo SHM painting (no toolkit), app_id `hhd` (matches
`packaging/hhd.desktop` + icon), settings in
`$XDG_CONFIG_HOME/hhd/hhd-wayland.json`. Clipboard via `wl_data_device`;
`rfd` dialogs verified through the xdg portal (native KDE Open dialog).
Deliverables: `build.sh` (release parity with `build.bat`),
`strip = true` in the release profile, `packaging/hhd.desktop` +
`packaging/install.sh` (user-local `~/.local` install: bin + hicolor
256 icon + desktop entry). Printing remains the Windows-only stub
(reports unsupported on Linux; CUPS parity deferrable). System build
deps (Fedora): `gcc pkgconf-pkg-config wayland-devel libxkbcommon-devel
cairo-devel` (pkg-config modules wayland-client, xkbcommon, cairo).
GUI automation on Linux: `wdotool` (KDE libei portal, cached token) for
key/click/window ops + Pillow `ImageGrab` screenshots — see GUI testing
lessons.

## Wayland parity backlog (hhd-wayland vs hhd-win32)

`hhd-win32` is the reference frontend (features land there first and are
live-verified against HxD). `hhd-wayland` (`crates/hhd-wayland/src/main.rs`
+ `ui.rs`) lags it. Work top-to-bottom; verify each item live on KDE
Wayland (wdotool + Pillow screenshots, assert on saved bytes + wl-paste)
and keep settings JSON keys identical to the win32 names in
`hhd-win32/src/settings.rs` so the two files stay interchangeable.

1. **Settings + Options (biggest gap).** `WSettings` (main.rs ~54) has 11
   fields vs ~70 in win32 `Settings`. Port the missing fields/JSON keys:
   `create_backup`, `endian`, `hex_basis`, `inspector_w`, `results_h`,
   `show_results`, find-state (`find_text/replace_text/find_tab/
   find_case_insensitive/find_direction/find_utf16/find_int_text/
   find_int_bits/find_endian/find_float_text/find_float_kind/
   replace_prompt`), `font_family/font_size/font_path`, `fmt_*` (per-element
   fg/bg/bold/italic/underline for offset/data/odd/modified/selection),
   `inspector_hidden/inspector_order/inspector_renames`,
   `export_src_bytes/export_src_chars/export_src_chars_mode`, `notify_*`,
   `warn_disk_write`, `open_disks_readonly`, `config_mode`, `theme`
   (win32 stores it but does not apply it either). Replace the single-page
   Options dialog (main.rs ~3498) with the HxD 5-tab layout mirroring
   win32 `dialogs.rs::options_dialog` — General/Format/View/Data
   inspector/Export. Windows-only bits (Explorer verbs, config
   readonly-file modes) can be stubbed out explicitly, not silently
   half-ported. Format page: element list, fg/bg colour combos with
   swatches (owner-drawn; verify row height ≥ font + descender room —
   win32 needed an explicit item-height fix for clipped g/y), attributes,
   live preview repaint, font choice (no GTK font dialog on Wayland:
   use a fontconfig-discovered family combo + size, and document it).
   Data-inspector page: hide checklist, up/down reorder, rename modal,
   Reset (win32 `OPT_INSP_*` is the reference).
2. **Paint wiring for fmt_*.** Hex paint (main.rs ~636) hardcodes colours
   and `draw_str` (~693) hardcodes Monospace 14. Wire settings colours/
   backgrounds/fonts like win32 `hexview.rs`: element resolution order
   selection > modified > odd > data (undefined stays grey), per-element
   bold/italic/underline (Cairo slant/weight; underline needs a manual
   line or Cairo attr — decide and note it).
3. **Results pane structure.** Win32/HxD have a bottom pane with
   Checksum/Search-result tabs and toggle semantics (View entry hides
   when already showing that tab; checkmarks reflect visible+tab).
   Wayland has Checksums as a modal dialog and a separate
   `search_results_open` bool. Either port the pane (recommended) or
   document the deliberate divergence. Caution from a win32 bug
   (d799492): hiding then re-showing must restore *visibility* of the tab
   control and list, not just their rects.
4. **Editor/input parity.** Caret blink (~530 ms, resets on movement;
   ghost steady — win32 main.rs timer + hexview paint); Go-to centres
   the target row (`scroll_row = row − visible/2` clamped — port
   win32 `Tab::move_to_centered` to `goto_apply` ~4040, which currently
   uses minimal `ensure_visible`); after-dialog focus must return to
   the editor with the caret blinking (win32 fixed this in e296f80 —
   test goto → type immediately); mouse-drag selection extension with
   HxD slot-0 snap semantics (see HxD behaviour model above); bookmarks
   Ctrl(+Shift)+0–9; inspector inline value editing; dual-pane data
   comparison (Ctrl+K/F6). Confirm-dialog tick box must not close the
   dialog on click and must persist `ask_on_size_change=false` (win32
   bug 2572130 — verify, don't assume).
5. **Status bar.** Currently one text run (main.rs ~2893) with no
   segments. If segmented: HxD semantics probed live — Ins key toggles
   overwrite/insert; mode segment single-click = no-op, double-click =
   toggle; Offset segment click → Go to; Block segment → Select block.
6. **Persistence/window.** Wayland compositors own placement (clients
   cannot set x/y) — window_x/y does not port. Doable: initial size +
   maximized request via xdg_toplevel, persisted inspector width
   (drag exists ~2850 but is not saved), results-pane height, `endian`/
   `hex_basis` (exist in memory, reset each launch), find-dialog state,
   `.bak` backup-on-save (`create_backup`, default on in win32),
   `--readonly` launch flag with Save-As gate (win32 parity).
7. **Cleanup.** Remove leftover `eprintln!` debug spam (keymap/loop
   paths ~3098, 4124, 4332+, 4382, 4609) and fix the stale
   "use the X11 (egui) build" fallback message (~4535).
8. **Not applicable — skip deliberately:** Explorer shell verbs,
   PrintDlg/GDI printing (CUPS deferrable; keep the unsupported stub),
   per-monitor-DPI dialog centering (dialogs are embedded in the main
   window already).

Known approximations: adapt-width formula includes text column width
(HxD appears to overflow text under the inspector at 44 cols);
double-click word = identifier run in text column only (one HxD probe
had a left boundary one byte later than the identifier rule predicts);
float Extended/Real search uses standard x87/TP encodings — HxD 2.5
matched neither standard encoding in probing (Single/Double verified
byte-exact).

## Conventions

- Comments concise (`//` why, not what). No emojis in code/UI text.
- Verify with `cargo test -p hhd-core -p hhd-cli -p hhd-win32` **and** a
  live GUI pass for any input/focus/rendering change (Windows:
  PyAutoGUI/pywinauto; Linux: wdotool/Pillow). Logic areas that GUI
  automation covers only flakily (selection model, find directions,
  replace prompt, excerpt layout, pane toggles) have deterministic unit
  tests (`hhd-core`, `hhd-win32/src/tab.rs`, `settings.rs`) — prefer
  adding those over more automation steps; keep one manual GUI smoke
  pass per release (launch, click-caret placement, type+save byte
  assert, open Find/Replace/Search-all, Options). Rebuild
  `target\release` (after `taskkill /IM hhd.exe /F`) before handing off
  a binary for the user to try (debug builds feel sluggish — don't
  judge performance from them). Unit tests must isolate from machine
  state: settings tests use temp-dir paths, never the real config dir.
- Git: repo initialized 2026-12-11 (`851514a` initial commit on `main`,
  identity already configured). Commit proactively at sensible,
  verified checkpoints (tests green + live check for GUI changes);
  keep `target/` uncommitted (.gitignore covers it).
