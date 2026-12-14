# PNG - Portable Network Graphics (chunks enumerated; IHDR and PLTE decoded)
meta:
  id: png
  endian: be
  encoding: ASCII
seq:
  - id: signature
    type: bytes
    size: 8
    contents: [0x89, 'PNG', 0x0D, 0x0A, 0x1A, 0x0A]
  - id: chunks
    type: chunk
    repeat: eos
enums:
  color_type:
    0: grayscale
    2: truecolor
    3: indexed
    4: grayscale_alpha
    6: truecolor_alpha
  interlace_method:
    0: none
    1: adam7
types:
  chunk:
    seq:
      - id: length
        type: u4
      - id: chunk_type
        type: str
        size: 4
      - id: data
        type:
          switch-on: chunk_type
          cases:
            'IHDR': ihdr
            'PLTE': plte
            _: raw_chunk
        size: length
      - id: crc
        type: u4
  ihdr:
    seq:
      - id: width
        type: u4
      - id: height
        type: u4
      - id: bit_depth
        type: u1
      - id: color_type
        type: u1
        enum: color_type
      - id: compression_method
        type: u1
      - id: filter_method
        type: u1
      - id: interlace_method
        type: u1
        enum: interlace_method
  plte:
    seq:
      - id: entries
        type: palette_entry
        repeat: eos
  palette_entry:
    seq:
      - id: red
        type: u1
      - id: green
        type: u1
      - id: blue
        type: u1
  raw_chunk:
    seq:
      - id: bytes
        type: bytes
        size-eos: true