# BMP - Windows bitmap (BITMAPINFOHEADER, 24/32-bit style)
meta:
  id: bmp
  endian: le
  encoding: ASCII
seq:
  - id: file_header
    type: file_header
  - id: info_header
    type: info_header
  - id: pixel_data
    type: bytes
    size-eos: true
types:
  file_header:
    seq:
      - id: magic
        type: str
        size: 2
        contents: 'BM'
      - id: file_size
        type: u4
      - id: reserved1
        type: u2
      - id: reserved2
        type: u2
      - id: pixel_offset
        type: u4
  info_header:
    seq:
      - id: header_size
        type: u4
      - id: width
        type: s4
      - id: height
        type: s4
      - id: planes
        type: u2
      - id: bits_per_pixel
        type: u2
      - id: compression
        type: u4
      - id: image_size
        type: u4
      - id: x_pixels_per_meter
        type: s4
      - id: y_pixels_per_meter
        type: s4
      - id: colors_used
        type: u4
      - id: important_colors
        type: u4
