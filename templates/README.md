# Bundled templates

Self-authored binary templates that ship with HHD, written for our own
template engine (MIT, like the rest of this repo). They are plain
Kaitai-Struct-style `.ksy` files.

## Using them

```sh
hhd-cli template file.png templates/png.ksy    # CLI
```

In the GUI: Analysis > Load template... and pick a file, or the Open...
button in the Template tab of the Results pane. Any extension other than
`.ksy` is parsed as HHD's own line-oriented DSL.

`hhd-cli template <file> --auto [dir]` scans a templates directory (default
`templates`) and picks the template that cleanly decodes the file: by file
extension first (for formats without a magic signature), otherwise by
signature validation and most decoded fields.

## Shipped formats (42)

| Template | Format |
|---|---|
| `7z` | 7z - 7-Zip signature header, packed streams area, and next-header id |
| `avi` | AVI - RIFF AVI container (chunk tree with recursive LIST) |
| `bmp` | BMP - Windows bitmap (BITMAPINFOHEADER, 24/32-bit style) |
| `bz2` | BZIP2 - bzip2 stream header and first block magic (RFC-style BZh format) |
| `dds` | DDS - DirectDraw Surface (DDS magic + header + pixel format) |
| `dex` | DEX - Dalvik Executable header (DEX 035) |
| `dicom` | DICOM - Part 10 preamble, DICM magic and first data element |
| `elf` | ELF - 64-bit little-endian executable header |
| `ext4_superblock` | ext4 - ext2/ext3/ext4 superblock at offset 0x400 |
| `fat_boot` | FAT - FAT16/FAT32 boot sector BIOS parameter block |
| `flac` | FLAC - Free Lossless Audio Codec (fLaC marker + metadata block headers) |
| `gif` | GIF - Graphics Interchange Format (header + logical screen descriptor) |
| `glb` | glTF - GLB binary container (header + JSON/BIN chunks) |
| `gzip` | GZIP - RFC 1952 member header (flags-driven optional fields) |
| `ico` | ICO - Windows icon/cursor directory (ICONDIR + ICONDIRENTRY array) |
| `iso9660` | ISO9660 - primary volume descriptor at sector 16 (0x8000) |
| `java_class` | Java class - JVM .class magic, version and constant-pool entries |
| `jpg` | JPEG - Joint Photographic Experts Group (SOI + marker segments, SOF/SOS headers) |
| `ktx` | KTX - Khronos Texture 1.1 (identifier + header + key/value data) |
| `macho` | Mach-O - 64-bit Mach-O magic and header (big-endian) |
| `mp3` | MP3 - MPEG audio (ID3v2 tag if present + first MPEG frame header) |
| `mp4` | MP4 - ISO BMFF box tree (recursive container boxes) |
| `ntfs_boot` | NTFS - boot sector / BIOS parameter block |
| `ogg` | Ogg - OggS page header (capture pattern, lacing values and page body) |
| `pcap` | PCAP - libpcap capture file (global header and packet records) |
| `pcapng` | PCAPNG - pcap Next Generation (section header, IDB and enhanced packets) |
| `pdf` | PDF - Portable Document Format header, first object and xref/trailer |
| `pe` | PE - Windows portable executable header (DOS stub + COFF + PE32/PE32+ optional header) |
| `png` | PNG - Portable Network Graphics (chunks enumerated; IHDR and PLTE decoded) |
| `qcow2` | QCOW2 - QEMU copy-on-write v2/v3 disk image header |
| `sqlite` | SQLite - SQLite 3 database header (100 bytes) |
| `stl` | STL - binary stereolithography mesh (header + triangles) |
| `tar` | TAR - POSIX ustar archive (512-byte headers, octal sizes, padded data) |
| `tga` | TGA - Truevision Targa image header (v1/v2 footer parsed when present) |
| `ttf` | TTF - TrueType sfnt version and table directory |
| `wasm` | WASM - WebAssembly module magic, version and first section |
| `wav` | WAV - RIFF/WAVE audio (fmt chunk decoded; odd-sized chunks padded) |
| `webp` | WebP - RIFF container (VP8, VP8L and VP8X chunk headers) |
| `woff` | WOFF - Web Open Font Format header and table directory |
| `xz` | XZ - .xz stream header and first block header (little-endian integers) |
| `zip` | ZIP - PKZIP archive (local file headers, central directory, EOCD) |
| `zstd` | ZSTD - Zstandard frame magic and flags-driven frame header |


Each template validates the format signature where possible, decodes the
header/structural metadata with real field names and leaves bulk payloads
as `bytes` so the whole file is consumed.

## Adding one

- First line: `# <Format> - <short description>`; `meta: id:` equals the
  file name without `.ksy`; set `endian:` and `encoding: ASCII` when using `str`.
- Test with a small sample: `hhd-cli template sample.bin templates/<name>.ksy`
  should exit 0 with no `<error>` nodes and `consumed: N of N`.
- Only include templates you wrote yourself (or that are permissively
  licensed and credited) - never GPL pattern files.
