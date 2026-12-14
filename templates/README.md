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

## Shipped formats

png, bmp, gif, jpg, wav, tga, gzip, elf, pe, zip, tar, bz2, xz, zstd, 7z,
pcap, pcapng, webp, ico, dds, ktx, mp3, ogg, flac, macho, wasm, dex,
java_class, pdf, sqlite, ttf, woff, ext4_superblock, ntfs_boot, fat_boot,
iso9660, qcow2, glb, stl, dicom, avi, mp4.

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
