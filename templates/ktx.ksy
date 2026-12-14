# KTX - Khronos Texture 1.1 (identifier + header + key/value data)
meta:
  id: ktx
  endian: le
  encoding: ASCII
seq:
  - id: identifier
    type: bytes
    size: 12
    contents: [0xAB, 'KTX', 0x20, 0x31, 0x31, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A]
  - id: header
    type: ktx_header
  - id: key_value_data
    type: bytes
    size: header.key_value_data_size
  - id: image_data
    type: bytes
    size-eos: true
types:
  ktx_header:
    seq:
      - id: endianness
        type: u4
        valid: 0x04030201
      - id: gl_type
        type: u4
      - id: gl_type_size
        type: u4
      - id: gl_format
        type: u4
      - id: gl_internal_format
        type: u4
      - id: gl_base_internal_format
        type: u4
      - id: pixel_width
        type: u4
      - id: pixel_height
        type: u4
      - id: pixel_depth
        type: u4
      - id: number_of_array_elements
        type: u4
      - id: number_of_faces
        type: u4
      - id: number_of_mipmap_levels
        type: u4
      - id: key_value_data_size
        type: u4
