# Ogg - OggS page header (capture pattern, lacing values and page body)
meta:
  id: ogg
  endian: le
  encoding: ASCII
seq:
  - id: capture_pattern
    type: str
    size: 4
    contents: 'OggS'
  - id: version
    type: u1
    valid: 0
  - id: header_type
    type: u1
  - id: granule_position
    type: s8
  - id: serial_number
    type: u4
  - id: page_sequence
    type: u4
  - id: checksum
    type: u4
  - id: num_segments
    type: u1
  - id: segment_table
    type: u1
    repeat: expr
    repeat-expr: num_segments
  - id: page_data
    type: bytes
    size-eos: true
instances:
  is_continued:
    value: (header_type & 0x01) != 0
  is_bos:
    value: (header_type & 0x02) != 0
  is_eos:
    value: (header_type & 0x04) != 0
