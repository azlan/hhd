# DEX - Dalvik Executable header (DEX 035)
meta:
  id: dex
  endian: le
  encoding: ASCII
enums:
  endian_tag:
    0x12345678: little_endian
    0x78563412: big_endian
seq:
  - id: magic
    type: bytes
    size: 8
    contents: [0x64, 0x65, 0x78, 0x0A, 0x30, 0x33, 0x35, 0x00]
  - id: checksum
    type: u4
  - id: signature
    type: bytes
    size: 20
  - id: file_size
    type: u4
  - id: header_size
    type: u4
  - id: endian_tag
    type: u4
    enum: endian_tag
  - id: link_size
    type: u4
  - id: link_offset
    type: u4
  - id: map_offset
    type: u4
  - id: string_ids_size
    type: u4
  - id: string_ids_offset
    type: u4
  - id: type_ids_size
    type: u4
  - id: type_ids_offset
    type: u4
  - id: proto_ids_size
    type: u4
  - id: proto_ids_offset
    type: u4
  - id: field_ids_size
    type: u4
  - id: field_ids_offset
    type: u4
  - id: method_ids_size
    type: u4
  - id: method_ids_offset
    type: u4
  - id: class_defs_size
    type: u4
  - id: class_defs_offset
    type: u4
  - id: data_size
    type: u4
  - id: data_offset
    type: u4
  - id: rest
    type: bytes
    size-eos: true
