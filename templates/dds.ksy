# DDS - DirectDraw Surface (DDS magic + header + pixel format)
meta:
  id: dds
  endian: le
  encoding: ASCII
seq:
  - id: magic
    type: str
    size: 4
    contents: 'DDS '
  - id: header
    type: dds_header
  - id: dx10_header
    type: dx10_header
    if: header.pixel_format.four_cc == 'DX10'
  - id: surface_data
    type: bytes
    size-eos: true
types:
  dds_header:
    seq:
      - id: size
        type: u4
        valid: 124
      - id: flags
        type: u4
      - id: height
        type: u4
      - id: width
        type: u4
      - id: pitch
        type: u4
      - id: depth
        type: u4
      - id: mip_map_count
        type: u4
      - id: reserved1
        type: bytes
        size: 44
      - id: pixel_format
        type: pixel_format
      - id: caps
        type: u4
      - id: caps2
        type: u4
      - id: caps3
        type: u4
      - id: caps4
        type: u4
      - id: reserved2
        type: u4
  pixel_format:
    seq:
      - id: size
        type: u4
        valid: 32
      - id: flags
        type: u4
      - id: four_cc
        type: str
        size: 4
      - id: rgb_bit_count
        type: u4
      - id: red_mask
        type: u4
      - id: green_mask
        type: u4
      - id: blue_mask
        type: u4
      - id: alpha_mask
        type: u4
    instances:
      has_alpha:
        value: (flags & 0x01) != 0
      is_compressed:
        value: (flags & 0x04) != 0
  dx10_header:
    seq:
      - id: dxgi_format
        type: u4
      - id: resource_dimension
        type: u4
      - id: misc_flag
        type: u4
      - id: array_size
        type: u4
      - id: misc_flags2
        type: u4
