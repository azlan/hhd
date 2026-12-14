# PE - Windows portable executable header (DOS stub + COFF + PE32/PE32+ optional header)
meta:
  id: pe
  endian: le
  encoding: ASCII
seq:
  - id: dos_magic
    type: str
    size: 2
    contents: 'MZ'
  - id: dos_stub
    type: bytes
    size: 0x3A
  - id: pe_offset
    type: u4
  - id: pe_padding
    type: bytes
    size: pe_offset - 0x40
  - id: pe_signature
    type: str
    size: 4
    contents: 'PE'
  - id: coff_header
    type: coff_header
  - id: magic
    type: u2
  - id: optional_header
    type:
      switch-on: magic
      cases:
        0x10B: optional_header32
        0x20B: optional_header64
        _: bytes
    size: coff_header.size_of_optional_header - 2
  - id: section_headers
    type: section_header
    repeat: expr
    repeat-expr: coff_header.number_of_sections
  - id: rest
    type: bytes
    size-eos: true
types:
  coff_header:
    seq:
      - id: machine
        type: u2
      - id: number_of_sections
        type: u2
      - id: time_date_stamp
        type: u4
      - id: pointer_to_symbol_table
        type: u4
      - id: number_of_symbols
        type: u4
      - id: size_of_optional_header
        type: u2
      - id: characteristics
        type: u2
  optional_header32:
    seq:
      - id: major_linker_version
        type: u1
      - id: minor_linker_version
        type: u1
      - id: size_of_code
        type: u4
      - id: size_of_initialized_data
        type: u4
      - id: size_of_uninitialized_data
        type: u4
      - id: address_of_entry_point
        type: u4
      - id: base_of_code
        type: u4
      - id: base_of_data
        type: u4
      - id: image_base
        type: u4
      - id: section_alignment
        type: u4
      - id: file_alignment
        type: u4
      - id: major_os_version
        type: u2
      - id: minor_os_version
        type: u2
      - id: major_image_version
        type: u2
      - id: minor_image_version
        type: u2
      - id: major_subsystem_version
        type: u2
      - id: minor_subsystem_version
        type: u2
      - id: win32_version_value
        type: u4
      - id: size_of_image
        type: u4
      - id: size_of_headers
        type: u4
      - id: checksum
        type: u4
      - id: subsystem
        type: u2
      - id: dll_characteristics
        type: u2
      - id: stack_reserve_size
        type: u4
      - id: stack_commit_size
        type: u4
      - id: heap_reserve_size
        type: u4
      - id: heap_commit_size
        type: u4
      - id: loader_flags
        type: u4
      - id: number_of_rva_and_sizes
        type: u4
      - id: data_directories
        type: data_directory
        repeat: expr
        repeat-expr: number_of_rva_and_sizes
  optional_header64:
    seq:
      - id: major_linker_version
        type: u1
      - id: minor_linker_version
        type: u1
      - id: size_of_code
        type: u4
      - id: size_of_initialized_data
        type: u4
      - id: size_of_uninitialized_data
        type: u4
      - id: address_of_entry_point
        type: u4
      - id: base_of_code
        type: u4
      - id: image_base
        type: u8
      - id: section_alignment
        type: u4
      - id: file_alignment
        type: u4
      - id: major_os_version
        type: u2
      - id: minor_os_version
        type: u2
      - id: major_image_version
        type: u2
      - id: minor_image_version
        type: u2
      - id: major_subsystem_version
        type: u2
      - id: minor_subsystem_version
        type: u2
      - id: win32_version_value
        type: u4
      - id: size_of_image
        type: u4
      - id: size_of_headers
        type: u4
      - id: checksum
        type: u4
      - id: subsystem
        type: u2
      - id: dll_characteristics
        type: u2
      - id: stack_reserve_size
        type: u8
      - id: stack_commit_size
        type: u8
      - id: heap_reserve_size
        type: u8
      - id: heap_commit_size
        type: u8
      - id: loader_flags
        type: u4
      - id: number_of_rva_and_sizes
        type: u4
      - id: data_directories
        type: data_directory
        repeat: expr
        repeat-expr: number_of_rva_and_sizes
  data_directory:
    seq:
      - id: virtual_address
        type: u4
      - id: size
        type: u4
  section_header:
    seq:
      - id: name
        type: str
        size: 8
      - id: virtual_size
        type: u4
      - id: virtual_address
        type: u4
      - id: size_of_raw_data
        type: u4
      - id: pointer_to_raw_data
        type: u4
      - id: pointer_to_relocations
        type: u4
      - id: pointer_to_line_numbers
        type: u4
      - id: number_of_relocations
        type: u2
      - id: number_of_line_numbers
        type: u2
      - id: characteristics
        type: u4
