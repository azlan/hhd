# WOFF - Web Open Font Format header and table directory
meta:
  id: woff
  endian: be
  encoding: ASCII
seq:
  - id: signature
    type: bytes
    size: 4
    contents: [0x77, 0x4F, 0x46, 0x46]
  - id: flavor
    type: u4
  - id: length
    type: u4
  - id: num_tables
    type: u2
  - id: reserved
    type: u2
  - id: total_sfnt_size
    type: u4
  - id: major_version
    type: u2
  - id: minor_version
    type: u2
  - id: meta_offset
    type: u4
  - id: meta_length
    type: u4
  - id: meta_orig_length
    type: u4
  - id: priv_offset
    type: u4
  - id: priv_length
    type: u4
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
      - id: offset
        type: u4
      - id: comp_length
        type: u4
      - id: orig_length
        type: u4
      - id: orig_checksum
        type: u4
