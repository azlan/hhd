# ICO - Windows icon/cursor directory (ICONDIR + ICONDIRENTRY array)
meta:
  id: ico
  endian: le
  encoding: ASCII
seq:
  - id: reserved
    type: bytes
    size: 2
    contents: [0x00, 0x00]
  - id: resource_type
    type: u2
    valid: {min: 1, max: 2}
  - id: count
    type: u2
  - id: entries
    type: dir_entry
    repeat: expr
    repeat-expr: count
  - id: image_data
    type: bytes
    size-eos: true
types:
  dir_entry:
    seq:
      - id: width
        type: u1
      - id: height
        type: u1
      - id: color_count
        type: u1
      - id: reserved
        type: u1
      - id: planes
        type: u2
      - id: bit_count
        type: u2
      - id: bytes_in_res
        type: u4
      - id: image_offset
        type: u4
    instances:
      actual_width:
        value: width == 0 ? 256 : width
      actual_height:
        value: height == 0 ? 256 : height
