# TGA - Truevision Targa image header (v1/v2 footer parsed when present)
meta:
  id: tga
  endian: le
seq:
  - id: id_length
    type: u1
  - id: color_map_type
    type: u1
  - id: image_type
    type: u1
  - id: color_map_first_index
    type: u2
  - id: color_map_length
    type: u2
  - id: color_map_entry_size
    type: u1
  - id: x_origin
    type: u2
  - id: y_origin
    type: u2
  - id: width
    type: u2
  - id: height
    type: u2
  - id: pixel_depth
    type: u1
  - id: image_descriptor
    type: u1
  - id: image_id
    type: bytes
    size: id_length
  - id: color_map
    type: bytes
    size: color_map_length * (color_map_entry_size + 7) / 8
  - id: pixel_data
    type: bytes
    size-eos: true
