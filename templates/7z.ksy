# 7z - 7-Zip signature header, packed streams area, and next-header id
# The next header itself is not decoded here: plain headers use 7z's
# variable-length UINT64 encodings, and encoded headers (the default) are
# LZMA2-packed streams that need decompression first.
meta:
  id: sevenzip
  endian: le
  encoding: ASCII
seq:
  - id: signature_header
    type: signature_header
  - id: packed_data
    type: bytes
    size: signature_header.next_header_offset
  - id: next_header
    type: next_header
instances:
  next_header_offset_absolute:
    value: 32 + signature_header.next_header_offset
enums:
  header_id_kind:
    0: end
    1: header
    23: encoded_header
types:
  signature_header:
    seq:
      - id: signature
        type: bytes
        size: 6
        contents: [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]
      - id: version_major
        type: u1
      - id: version_minor
        type: u1
      - id: start_header_crc
        type: u4
      - id: next_header_offset
        type: u8
      - id: next_header_size
        type: u8
      - id: next_header_crc
        type: u4
  next_header:
    seq:
      - id: header_id
        type: u1
        enum: header_id_kind
      - id: body
        type: bytes
        size: _root.signature_header.next_header_size - 1
