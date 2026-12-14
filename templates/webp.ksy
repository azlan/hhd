# WebP - RIFF container (VP8, VP8L and VP8X chunk headers)
meta:
  id: webp
  endian: le
  encoding: ASCII
seq:
  - id: riff
    type: str
    size: 4
    contents: 'RIFF'
  - id: riff_size
    type: u4
  - id: form_type
    type: str
    size: 4
    contents: 'WEBP'
  - id: chunks
    type: chunk
    repeat: eos
instances:
  file_size:
    value: riff_size + 8
types:
  chunk:
    seq:
      - id: chunk_id
        type: str
        size: 4
      - id: chunk_size
        type: u4
      - id: body
        type: {switch-on: chunk_id, cases: {'VP8 ': vp8_chunk, 'VP8L': vp8l_chunk, 'VP8X': vp8x_chunk, _: bytes}}
        size: chunk_size
      - id: padding
        type: u1
        if: chunk_size % 2 == 1
  vp8_chunk:
    seq:
      - id: frame_tag
        type: b24
      - id: start_code
        type: bytes
        size: 3
        contents: [0x9D, 0x01, 0x2A]
      - id: width_raw
        type: u2
      - id: height_raw
        type: u2
      - id: frame_data
        type: bytes
        size-eos: true
    instances:
      keyframe:
        value: frame_tag >> 23
      version:
        value: (frame_tag >> 21) & 0x07
      show_frame:
        value: (frame_tag >> 20) & 0x01
      first_partition_size:
        value: frame_tag & 0x07FFFF
      width:
        value: width_raw & 0x3FFF
      height:
        value: height_raw & 0x3FFF
  vp8l_chunk:
    seq:
      - id: signature
        type: u1
        contents: [0x2F]
      - id: packed_header
        type: u4
      - id: image_data
        type: bytes
        size-eos: true
    instances:
      width:
        value: (packed_header & 0x3FFF) + 1
      height:
        value: ((packed_header >> 14) & 0x3FFF) + 1
      alpha_is_used:
        value: (packed_header >> 28) & 0x01
      version:
        value: (packed_header >> 29) & 0x07
  vp8x_chunk:
    seq:
      - id: flags
        type: u1
      - id: reserved
        type: bytes
        size: 3
      - id: width_lo
        type: u1
      - id: width_mid
        type: u1
      - id: width_hi
        type: u1
      - id: height_lo
        type: u1
      - id: height_mid
        type: u1
      - id: height_hi
        type: u1
      - id: extension_data
        type: bytes
        size-eos: true
    instances:
      canvas_width:
        value: width_lo + (width_mid << 8) + (width_hi << 16) + 1
      canvas_height:
        value: height_lo + (height_mid << 8) + (height_hi << 16) + 1
      has_alpha:
        value: (flags & 0x10) != 0
      is_animated:
        value: (flags & 0x02) != 0
