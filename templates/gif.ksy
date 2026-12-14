# GIF - Graphics Interchange Format (header + logical screen descriptor)
meta:
  id: gif
  endian: le
  encoding: ASCII
seq:
  - id: signature
    type: str
    size: 3
    contents: 'GIF'
  - id: version
    type: str
    size: 3
  - id: width
    type: u2
  - id: height
    type: u2
  - id: packed
    type: u1
  - id: background_color_index
    type: u1
  - id: pixel_aspect_ratio
    type: u1
  - id: global_color_table
    type: bytes
    size: (packed & 0x80) != 0 ? 3 * (1 << ((packed & 0x07) + 1)) : 0
  - id: image_and_extension_blocks
    type: bytes
    size-eos: true
