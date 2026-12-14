# WASM - WebAssembly module magic, version and first section
meta:
  id: wasm
  endian: le
  encoding: ASCII
enums:
  section_id:
    0: custom
    1: type
    2: import
    3: function
    4: table
    5: memory
    6: global
    7: export
    8: start
    9: element
    10: code
    11: data
seq:
  - id: magic
    type: bytes
    size: 4
    contents: [0x00, 0x61, 0x73, 0x6D]
  - id: version
    type: u4
  - id: first_section_id
    type: u1
    enum: section_id
  - id: first_section_size
    type: u1
  - id: first_section_payload
    type: bytes
    size: first_section_size
    if: first_section_size > 0
  - id: rest
    type: bytes
    size-eos: true
