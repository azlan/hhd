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
  template.rs      declarative binary-format templates (line-oriented DSL) -> field tree
  expr.rs          Kaitai expression subset (AST + scope-stack evaluation)
  ksy.rs           Kaitai Struct .ksy front-end (YAML subset -> template AST)
  hexpat.rs        ImHex .hexpat front-end (clean-room C-like subset -> template AST)
  checksum.rs      CRCs (own tables), MD5/SHA via digest crates, statistics
  formats.rs       Intel HEX / S-Record import/export (sparse undefined gaps), C export
  encoding.rs      Windows-1252 plus full CP437/MacRoman/EBCDIC tables
                   (encoding_tables.rs, cross-checked against HxD)
crates/hhd-cli/    headless CLI over hhd-core (info/checksum/find/stats/dump)
crates/hhd-wayland/ FRONTEND (Linux-only): raw Wayland protocol + Cairo
                   SHM painting, no toolkit; feature parity with
                   hhd-win32 via the shared waygui widget toolkit
                   (ui.rs here is a re-export shim; the crate lives
                   in ../waypaint/crates/waygui and is shared with
                   waypad + waypaint — a waypaint checkout must sit
                   next to this repo for the path dep to resolve):
                   buttons/text fields/combos/menus/tabs/dialogs).
                   Binary `hhd`. Settings in
                   ~/.config/hhd/hhd.jsonc (shared config name
                   with hhd-win32; legacy hhd-wayland.json /
                   hhd-win32.json still read as fallback).
                   Event loop wakes via prepare_read +
                   poll timeout (caret blink; wl_surface.frame is NOT
                   delivered periodically on KWin). Known gaps: see "Wayland parity backlog
                   (remaining)" in Status/roadmap below.
crates/hhd-win32/  FRONTEND (Windows-only): pure Win32 API via
                   windows-sys (no .rc resources), GDI
                   painting, native controls/menus/file dialogs. Main
                   window replicates the HxD layout from live screenshots
                   (menu bar, icon toolbar + combos, tabs, hex view,
                   Special editors inspector, bottom Results pane,
                   segmented status bar). Per-monitor DPI aware v2
                   (HxD itself is DPI-unaware/blurry at 200%). Binary
                   `hhd`. Settings in %APPDATA%\HHD\hhd.jsonc.
                   Non-Windows builds stub out.
```

A former frontend (`hhd-app`) was removed 2026-12-12; the
remaining frontends are `hhd-win32` (Windows) and `hhd-wayland` (Linux).

Rules: frontend never parses formats or interprets bytes itself — it only
renders `ByteInfo`/inspector rows and calls `HexDocument` ops. Background
checksums/stats use `HexDocument: Clone` snapshots (shares base via Arc).
Future RAM editor = new `ByteSource` impl (platform cfg), core unchanged;
disk editor not planned (RAM behaviour probed — see HxD behaviour model).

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

### Releasing on GitHub (manual `gh` flow — no CI workflow)

1. Check what exists first: `gh release list`,
   `gh release view vX --json assets,body`, and
   `git rev-parse vX^{commit} HEAD` (build the tagged commit; v0.1 was
   published Windows-only, the Linux asset was added afterwards).
2. Test + build both frontends from that commit:
   `cargo test -p hhd-core -p hhd-cli -p hhd-win32` (Windows) /
   `-p hhd-wayland` (Linux), then `build.bat` and `./build.sh`
   (Windows: `taskkill /IM hhd.exe /F` before rebuilding).
3. One archive per platform — `hhd-vX-windows-x64.zip` and
   `hhd-vX-linux-x64.tar.gz` — each containing only the frontend
   binary, `hhd-cli`, `README.md`, `LICENSE-MIT` and the `templates/`
   folder (our own .ksy templates + its README)
   (Linux tarball: files under a top-level `hhd-vX-linux-x64/` folder,
   binaries mode 755 so exec bits survive). Do **not** also upload
   `README.md`/`LICENSE-*` as standalone release assets — they are
   already inside every archive (v0.1 cleanup).
4. Upload/edit with `gh release upload vX <archives>` and
   `gh release edit vX --notes-file <notes>`; notes get a section per
   platform (contents, settings path, how to run). For Linux, state
   the build distro and the binary's floor: check the max `GLIBC_*`
   symbol (`objdump -T`) and `NEEDED` libs (`objdump -p`) — v0.1
   (Fedora 45) needs glibc ≥ 2.39 + wayland-client/xkbcommon/cairo/
   freetype at runtime.
5. Verify before handing off: `gh release view vX --json assets`
   (names/sizes/digests), re-download each asset with
   `gh release download`, `sha256sum` must match the local archive,
   list the archive contents, and smoke-run the extracted `hhd-cli`.

## HxD behaviour model (implemented — keep in sync when touching input)

- **Caret** is a nibble slot `(byte, 0|1)` in both columns. Active caret =
  plain **vertical bar** at the slot (no box around the byte — user
  requirement); ghost caret in the inactive column = steady dashed outline.
  Active caret blinks ~530 ms, resets on any caret movement; ghost steady.
  EOF caret = same blinking vertical bar (no box) + dashed ghost.
  Inspector-range highlight (blue outline) only for types with `byte_len > 1`.
- **Clicks** round to nearest nibble slot; offset-column clicks are no-ops;
  clicks clamp to EOF slot. Shift+click extends selection. Double-click
  word-selects a printable run (decoded char > space, != DEL) in the
  TEXT column only — verified live 2026-12-13 including punctuation
  ('.' selects ".qux."), DEL/NUL boundaries and high bytes
  ("hi\x80\xe4" as one word); hex-column double-click just places
  the caret; caret ends at the word start; on a non-word char it
  leaves just the caret.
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
- **RAM editor (HxD behaviour probed live 2026-12-13; implemented in
  both frontends over core `ProcessSource`):**
  Tools > Open main memory... (Shift+Ctrl+M) → process list dialog
  (name + PID columns, "Hide unreadable memory regions" checked by
  default) → tab titled `<Exe> (<PID>)`. Document offsets are process
  **virtual addresses** over the full user VA space; unreadable ranges
  fold into single header rows (`<start> - <end>`, [+] expand) when
  hide is on. Edits buffer like a file doc (red + `* Modified *`);
  Ctrl+S prompts "The data will be written directly without a backup
  and changes cannot be undone. Save anyway?" (Yes/No), then writes
  modified bytes through (undo cleared); closing a modified RAM tab
  prompts "was changed. Save changes?". No auto-refresh: external
  memory changes appear only after F5 (re-reads without marking
  modified). Process death collapses the doc to one folded range
  `0 - 7FFFFFFFFFFF`, inspector all Invalid. Our view diverges
  from HxD here: unmapped VA is never shown at all (no folded
  unmapped headers, no `--` rows) — only mapped sections appear,
  each with a header row carrying a boxed +/- fold button in
  the gap before the hex column (click it, or Enter with caret
  in the section) that collapses the section to its header.
  Which sections get mapped is chosen at open time in a
  sections step after the process picker (all selected by
  default; unselected sections are absent from the document).
  Deliberate
  divergence: Save As on RAM docs is refused with an info dialog
  (HxD's creates an empty file then fails with System Error 87,
  live-probed 2026-12-13). Disk editor: not planned.

## Settings persistence (per frontend)

- Windows frontend (`hhd-win32`): `%APPDATA%\HHD\hhd.jsonc`; portable
  beside the exe if `hhd.jsonc` (or legacy `hhd-win32.json`) exists
  there or `HHD_PORTABLE` set.
- Linux frontend (`hhd-wayland`): `$XDG_CONFIG_HOME/hhd/hhd.jsonc`
  (or `~/.config/hhd/`).
- Both loaders pick the newer (mtime) of `hhd.jsonc` and the
  legacy per-frontend file (`hhd-win32.json` /
  `hhd-wayland.json`) — a stale `hhd.jsonc` must not
  shadow current settings; saves always write `hhd.jsonc`
  (first save migrates). Content is JSONC: loaders tolerate
  `//`/`/* */` comments and trailing commas, saves write a
  `// HHD settings` header line.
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
  `window_text()` returns '' for some custom text fields — verify field contents by
  screenshot, not UIA text. Shortcuts (Ctrl+Alt+C, Ctrl+Shift+S) are
  swallowed while a text field has focus (focus guard) — press Esc first
  (returns focus to the editor; note Esc also clears the hex selection).
- Place caret/anchor on mouse-down, not on click-release: gating
  caret placement on release-frame clicks silently broke plain
  clicks (only drags moved the caret; the user-reported "can't
  click to place cursor" bug). Check double-click before plain
  press (both may flag on the second press frame). Verify click
  placement by asserting the status-bar Offset *changed* — typing
  after a click proves nothing when the caret starts at 0 anyway
  (false confidence twice).
- The custom hexviews read **key events** (logical keysyms/keydown),
  not text-input events — text events only reach focused text
  widgets, so routing editor typing through them will silently
  break editing.
- **Keyboard routing is load-bearing:** editor keys must keep
  reaching the hexview while panels/fields exist — if focus
  navigation steals arrows/tab to a side panel, *all* editor keys
  die (the "editing doesn't work at all" bug). Likewise derive
  Ctrl/Shift from event-carried modifiers, not the end-of-frame
  snapshot (batched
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
- **GNOME VM control (Fedora 41 guest, verified 2026-12-13):**
  a Fedora VMware Workstation guest on this host (NAT; rediscover its
  IP with `vmrun getGuestIPAddress`), dedicated guest user account,
  key SSH from host (sshd+firewall on; passwordless sudo scoped to
  dnf/systemctl/firewall-cmd only — anything else needs the user at
  the guest console). Guest login shell is **fish**: ssh one-liners
  must be fish-compatible or ship a bash script file via scp and run
  `bash script.sh` (inline bash loops fail). Put ALL scratch
  (scripts/screenshots/logs) in guest `~/tmp`, never home root.
  Launch the app from ssh with the graphical-session env
  (`WAYLAND_DISPLAY=wayland-0 XDG_RUNTIME_DIR=/run/user/1000
  DISPLAY=:0 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus`,
  setsid + redirect to `~/tmp/hhd.log`); screenshots with
  `gnome-screenshot -f ~/tmp/shot-*.png` (reliable; the pointer is
  NOT captured — the static white pill at the top-left of captures
  is a top-bar artifact, not the cursor). Input: **wdotool** (RPM
  0.5.3, libei RemoteDesktop portal; first run needs the user to
  click Allow in the guest, token cached after) for clicks/keys —
  absolute `mousemove` takes *logical* compositor coords (this VM:
  scale 1, logical == screenshot pixels) and
  `getmouselocation` readback verifies landing spots exactly;
  **ydotool** (per-user `ydotoold`, needs uinput ACL/group plus
  `DISPLAY=:0` in the daemon env or its absolute device size is
  wrong) for typing/keys (evdev codes: Up103 Down108 Home102
  End107 Return28 Delete111 Ctrl29 A30 — one `type` call per field,
  no portal reconnects). **Drags (button held across moves):**
  wdotool `mousedown`/`mousemove`/`mouseup` in separate invocations
  does NOT hold a drag (fresh libei device per call; the app sees
  press+release, so only press-jump fires). For real drags use
  **python-evdev** (`sudo dnf install python3-evdev` — dnf is in the
  passwordless scope; guest user is in the `input` group): one
  python process creates a `UInput` absolute pointer (ABS_X
  0..1919, ABS_Y 0..1079 for this VM's 1920x1080 logical screen,
  BTN_LEFT), then move/press/step-move/release with `syn()` between
  steps — button state persists within the process. Proven
  2026-12-13 for the scrollbar thumb-drag test (press thumb, steps
  to y=540, release → view scrolled proportionally, persisted).
  Wrap every wdotool call in `timeout 20`
  and `pkill -x wdotool` between phases: repeated invocations can
  stall on portal reconnects and leave zombie wdotool processes
  that wedge later calls; keep chains short (one action +
  screenshot per ssh round trip). Window ops (`search`/
  `getwindowgeometry`/`getmouselocation`) need wdotool's GNOME
  Shell extension (not in the RPM): clone
  github.com/cushycush/wdotool, copy
  `packaging/gnome-extension/wdotool@wdotool.github.io` to
  `~/.local/share/gnome-shell/extensions/`, log out/in (Wayland
  shell restart), `gnome-extensions enable
  wdotool@wdotool.github.io`, and export
  `XDG_CURRENT_DESKTOP=GNOME` in ssh sessions; then compute click
  targets from the extension's exact logical geometry (or a
  PIL-measured dialog-panel bbox on the host) instead of eyeballing
  scaled screenshots. Pitfalls: synthetic moves landing at (0,0)
  trigger Activities overview (Esc twice exits, Super toggles);
  ydotool absolute moves are wrong if its daemon was started
  without DISPLAY; the app draws its own CSD titlebar on GNOME
  (no server decorations — drag/maximize buttons work, Super+Up
  also maximizes). If mouse calibration stalls, cooperative clicks
  by the user at the VM console + keyboard driving by the agent
  (arrows/type/Enter in dialogs) is the proven fallback.
- **Windows 10 VM testing (verified 2026-12-13):** a Windows 10
  (1809) VMware guest on this host (NAT; IP via
  `vmrun getGuestIPAddress`), dedicated guest admin account.
  Workflow: build on the host (`cargo build --release -p hhd-win32
  -p hhd-cli --locked`), `scp` the exes in, verify SHA256s match.
  Guest automation stack is preinstalled (Python + pyautogui/
  pywinauto/pillow). SSH server was enabled by serving a setup.ps1
  over a host HTTP server and running it once in the guest admin
  console (one cooperative paste; host-driven SendInput into a
  *grabbed* VMware guest is filtered and never lands — don't debug
  DPI/focus there, just use the console paste once). Key auth for
  the admin account goes in
  `C:\ProgramData\ssh\administrators_authorized_keys`, and that
  file must NOT retain the default `Authenticated Users:(RX)` ACE
  (`icacls ... /remove:g *S-1-5-11`) or sshd refuses the key.
  ssh sessions land in session 0 (no desktop: screenshots fail,
  GUI windows invisible), so run GUI automation via a Scheduled
  Task with InteractiveToken pointing at a python script; trigger
  with `schtasks /run`, pull logs/screenshots back with `scp`,
  assert on saved file bytes. In-guest scripts must call
  `SetProcessDPIAware()` before importing pyautogui or coordinates
  virtualize at >100% scaling. Owned dialogs don't appear in
  pywinauto's top-level `windows()` — close them via
  pixel-measured button clicks from a screenshot. First launch
  defaults to a 1920x1080 window, which overflows a 1920x1080
  guest screen (maximize in scripts). Verified smoke pass:
  launch/render, caret click (status Offset assert), hex-type +
  Ctrl+S byte assert, Find + Options dialogs, `hhd-cli checksum`.
- The user works on this machine concurrently; foreground can be stolen
  mid-test. Verify with ctypes AttachThreadInput + `GetForegroundWindow`
  before each step and retry; expect occasional flakes, re-run before
  concluding a bug. HxD probing helpers were left in `%TEMP%\opencode`
  (`probe.py` keybd_event DSL, `cap*.ps1`, zoom/montage scripts) — recreate
  equivalents with PyAutoGUI as needed. Never save over the user's files;
  probe on copies in TEMP. HxD itself is often already running — reuse it.
- pywinauto UIA can find native buttons/checkboxes by name inside
  the main window (e.g. Confirm dialog OK/checkbox) — more reliable than
  pixel-clicking dialogs. Win32 backend finds Delphi dialogs (HxD Goto).

## Status / roadmap

Implemented: full core editor (tabs, hex/text editing, inspector,
find/replace basic, goto/select-block, checksums/stats (on-demand
Generate-checksums dialog, Analysis > Checksums...: 17 algorithms
incl. custom checksum/CRC, scope + compare; Results Checksum tab =
per-document combo + one recomputed row with check/cross icon and
read-only Expected), import/export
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
and the Options dialog
(Extras > Options, Ctrl+Alt+O: General/View/Format/Data-inspector/
Export pages editing a draft Settings copy, persisted per frontend
(hhd.jsonc)). Binary templates: own line-oriented DSL plus a Kaitai
Struct `.ksy` front-end (YAML subset, expression subset) in hhd-core,
exposed as `hhd-cli template <file> <template>`; GUI tree pane in hhd-win32.
Remaining known gap vs HxD: disk editor (not planned). RAM editor
is implemented in both frontends (see HxD behaviour model).

**Linux frontend (`hhd-wayland`, verified live 2026-12-11 on Fedora 45,
KDE Wayland; brought to parity with `hhd-win32` 2026-12-12):**
`hhd-core` needed no changes (the `FILE_SHARE_*` cfg in
`FileSource::open` is Windows-gated). The frontend speaks raw Wayland
protocol + Cairo SHM painting (no toolkit), app_id `hhd` (matches
`packaging/hhd.desktop` + icon), settings in
`$XDG_CONFIG_HOME/hhd/hhd.jsonc`. Clipboard via `wl_data_device`;
`rfd` dialogs verified through the xdg portal (native KDE Open dialog).
Deliverables: `build.sh` (release parity with `build.bat`),
`strip = true` in the release profile, `packaging/hhd.desktop` +
`packaging/install.sh` (user-local `~/.local` install: bin + hicolor
256 icon + desktop entry). System build deps (Fedora):
`gcc pkgconf-pkg-config wayland-devel libxkbcommon-devel
cairo-devel freetype-devel` (pkg-config modules wayland-client,
xkbcommon, cairo, freetype2; the frontend links libfreetype
directly for font_path loading).
GUI automation on Linux: `wdotool` (KDE libei portal, cached token) for
key/click/window ops + Pillow `ImageGrab` screenshots — see GUI testing
lessons. The Windows build also cross-compiles from Linux (verified:
PE32+ GUI exe, icon embedded via windres, runs under Wine) with
`rustup target add x86_64-pc-windows-gnu` + mingw64-gcc:
`RC=x86_64-w64-mingw32-windres
CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
RUSTFLAGS="-C target-feature=+crt-static" cargo build
--target x86_64-pc-windows-gnu -p hhd-win32` (see build.rs).

## Wayland parity backlog (remaining, hhd-wayland vs hhd-win32)

`hhd-win32` is the reference frontend (features land there first and
are live-verified against HxD). The 2026-12-12 parity batches (A–K,
L1–L3) closed the original backlog: full Settings + 5-tab Options
dialog with canon JSON keys, fmt_* paint wiring (fg/bg/bold/italic/
underline), bottom Results pane with toggle semantics, caret blink,
centred Go-to, drag selection, bookmarks, double-click word select,
context menus, inspector inline editing, dual-pane comparison,
canon menu bar (labels/shortcuts/order, stub items, Bytes-per-row
dialog, Alt+F7 tool-window cycling),
status-bar segment semantics (mode double-click toggles),
size/maximized restore, scrollbar + horizontal scrolling,
text-field click-to-position + Ctrl+C/X/V, file drag-and-drop,
`--readonly` tabs, debug-print cleanup, and font_path loading
(system FreeType + Cairo FT backend via direct FFI — no
freetype-rs crate; bold/italic use the same single face).
Remaining gaps: none known.

Deliberate divergences: window position restore only where the
compositor supports xdg-session-management-v1 (KWin/Mutter; hhd-wayland
binds it optionally, persists the compositor session id in hhd.jsonc
`session_id`, flock-guarded so a second instance runs ephemeral —
elsewhere sway/wlroots: size + maximized restore only), Explorer shell verbs (stored-only
prefs), per-monitor-DPI dialog centring (dialogs are embedded in
the main window), native control chrome (custom toolkit draws its
own widgets).

Verify each item live on KDE Wayland (wdotool + Pillow screenshots,
assert on saved bytes + wl-paste).

Known approximations: adapt-width overhead is fitted to live HxD
probes (2cw gutter + offset + 2cw gap + hex/text gap + 24px
reproduces HxD's bpr at 7 window widths exactly; at maximized
44 cols the text fits exactly to the inspector edge — the older
"overflow under inspector" note did not reproduce);
float search deliberately uses standard x87/TP encodings: HxD 2.5's
Extended search emits the float64 pattern and its Real search emits an
exp-first, implicit-bit-dropped pattern that decodes to wrong values
(both live-probed in the Win10 VM; Single/Double verified byte-exact,
and HxD float search always encodes little-endian).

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
