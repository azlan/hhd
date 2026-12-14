# ZSTD - Zstandard frame magic and flags-driven frame header
meta:
  id: zstd
  endian: le
  encoding: ASCII
seq:
  - id: magic
    type: bytes
    size: 4
    contents: [0x28, 0xB5, 0x2F, 0xFD]
  - id: frame_header_descriptor
    type: u1
  - id: window_descriptor
    type: u1
    if: (frame_header_descriptor & 0x20) == 0
  - id: dictionary_id_1
    type: u1
    if: (frame_header_descriptor & 0x03) == 1
  - id: dictionary_id_2
    type: u2
    if: (frame_header_descriptor & 0x03) == 2
  - id: dictionary_id_4
    type: u4
    if: (frame_header_descriptor & 0x03) == 3
  - id: content_size_1
    type: u1
    if: (frame_header_descriptor & 0xC0) == 0 and (frame_header_descriptor & 0x20) != 0
  - id: content_size_2
    type: u2
    if: (frame_header_descriptor & 0xC0) == 0x40
  - id: content_size_4
    type: u4
    if: (frame_header_descriptor & 0xC0) == 0x80
  - id: content_size_8
    type: u8
    if: (frame_header_descriptor & 0xC0) == 0xC0
  - id: blocks_and_checksum
    type: bytes
    size-eos: true
instances:
  has_content_checksum:
    value: (frame_header_descriptor & 0x04) != 0
  single_segment:
    value: (frame_header_descriptor & 0x20) != 0
