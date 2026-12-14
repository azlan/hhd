# GZIP - RFC 1952 member header (flags-driven optional fields)
meta:
  id: gzip
  endian: le
  encoding: ASCII
seq:
  - id: magic
    type: bytes
    size: 2
    contents: [0x1F, 0x8B]
  - id: compression_method
    type: u1
  - id: flags
    type: u1
  - id: modification_time
    type: u4
  - id: extra_flags
    type: u1
  - id: os
    type: u1
  - id: extra_length
    type: u2
    if: (flags & 0x04) != 0
  - id: extra
    type: bytes
    size: extra_length
    if: (flags & 0x04) != 0
  - id: file_name
    type: strz
    encoding: Latin-1
    if: (flags & 0x08) != 0
  - id: comment
    type: strz
    encoding: Latin-1
    if: (flags & 0x10) != 0
  - id: header_crc16
    type: u2
    if: (flags & 0x02) != 0
  - id: compressed_data
    type: bytes
    size-eos: true
