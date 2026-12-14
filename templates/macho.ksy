# Mach-O - 64-bit Mach-O magic and header (big-endian)
meta:
  id: macho
  endian: be
  encoding: ASCII
enums:
  file_type:
    1: object
    2: executable
    3: fixed_vm_library
    4: core
    5: preloaded_executable
    6: dynamic_library
    7: bundle
    8: shared_cache
seq:
  - id: magic
    type: bytes
    size: 4
    contents: [0xFE, 0xED, 0xFA, 0xCF]
  - id: cpu_type
    type: s4
  - id: cpu_subtype
    type: s4
  - id: file_type
    type: u4
    enum: file_type
  - id: command_count
    type: u4
  - id: commands_size
    type: u4
  - id: flags
    type: u4
  - id: reserved
    type: u4
  - id: load_commands
    type: bytes
    size-eos: true
