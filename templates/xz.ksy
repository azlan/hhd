# XZ - .xz stream header and first block header (little-endian integers)
meta:
  id: xz
  endian: le
  encoding: ASCII
seq:
  - id: stream_header
    type: xz_stream_header
  - id: first_block_header
    type: xz_block_header
  - id: compressed_data_and_index
    type: bytes
    size-eos: true
types:
  xz_stream_header:
    seq:
      - id: magic
        type: bytes
        size: 6
        contents: [0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00]
      - id: stream_flags
        type: bytes
        size: 2
        contents: [0x00, 0x04]
      - id: crc32
        type: u4
  xz_block_header:
    seq:
      - id: header_size_byte
        type: u1
      - id: block_flags
        type: u1
      - id: header_remainder
        type: bytes
        size: header_size_byte * 4 + 2
    instances:
      compressed_size_present:
        value: (block_flags & 0x80) != 0
      uncompressed_size_present:
        value: (block_flags & 0x40) != 0
      filter_count:
        value: (block_flags & 0x03) + 1
