# TTF - TrueType sfnt version and table directory
meta:
  id: ttf
  endian: be
  encoding: ASCII
seq:
  - id: sfnt_version
    type: bytes
    size: 4
    contents: [0x00, 0x01, 0x00, 0x00]
  - id: num_tables
    type: u2
  - id: search_range
    type: u2
  - id: entry_selector
    type: u2
  - id: range_shift
    type: u2
  - id: table_records
    type: table_record
    repeat: expr
    repeat-expr: num_tables
  - id: table_data
    type: bytes
    size-eos: true
types:
  table_record:
    seq:
      - id: tag
        type: str
        size: 4
      - id: checksum
        type: u4
      - id: offset
        type: u4
      - id: length
        type: u4
