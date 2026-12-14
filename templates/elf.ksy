# ELF - 64-bit little-endian executable header
meta:
  id: elf
  endian: le
seq:
  - id: ident
    type: ident
  - id: object_type
    type: u2
  - id: machine
    type: u2
  - id: version
    type: u4
  - id: entry_point
    type: u8
  - id: program_header_offset
    type: u8
  - id: section_header_offset
    type: u8
  - id: flags
    type: u4
  - id: header_size
    type: u2
  - id: program_header_entry_size
    type: u2
  - id: program_header_count
    type: u2
  - id: section_header_entry_size
    type: u2
  - id: section_header_count
    type: u2
  - id: section_header_string_index
    type: u2
  - id: rest
    type: bytes
    size-eos: true
types:
  ident:
    seq:
      - id: magic
        type: bytes
        size: 4
        contents: [0x7F, 'ELF']
      - id: class
        type: u1
      - id: data_encoding
        type: u1
      - id: version
        type: u1
      - id: os_abi
        type: u1
      - id: abi_version
        type: u1
      - id: padding
        type: bytes
        size: 7
