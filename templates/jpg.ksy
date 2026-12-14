# JPEG - Joint Photographic Experts Group (SOI + marker segments, SOF/SOS headers)
meta:
  id: jpg
  endian: be
  encoding: ASCII
seq:
  - id: soi
    type: soi_marker
  - id: segments
    type: segment
    repeat: eos
types:
  soi_marker:
    seq:
      - id: ff
        type: u1
        contents: [0xFF]
      - id: code
        type: u1
        contents: [0xD8]
  segment:
    seq:
      - id: ff
        type: u1
        contents: [0xFF]
      - id: code
        type: u1
      - id: body
        type:
          switch-on: code
          cases:
            0xC0: sof
            0xC1: sof
            0xC2: sof
            0xC3: sof
            0xDA: sos
            0xD9: eoi
            _: generic
  sof:
    seq:
      - id: length
        type: u2
      - id: frame
        type: sof_fields
        size: length - 2
  sof_fields:
    seq:
      - id: precision
        type: u1
      - id: height
        type: u2
      - id: width
        type: u2
      - id: num_components
        type: u1
      - id: components
        type: component
        repeat: expr
        repeat-expr: num_components
  component:
    seq:
      - id: component_id
        type: u1
      - id: sampling
        type: u1
      - id: quant_table
        type: u1
  sos:
    seq:
      - id: length
        type: u2
      - id: scan_header
        type: sos_fields
        size: length - 2
      - id: entropy_data
        type: bytes
        size-eos: true
  sos_fields:
    seq:
      - id: num_components
        type: u1
      - id: selectors
        type: selector
        repeat: expr
        repeat-expr: num_components
      - id: spectral_start
        type: u1
      - id: spectral_end
        type: u1
      - id: successive_approximation
        type: u1
  selector:
    seq:
      - id: component_id
        type: u1
      - id: huffman_tables
        type: u1
  generic:
    seq:
      - id: length
        type: u2
      - id: payload
        type: bytes
        size: length - 2
  eoi:
    seq: []
