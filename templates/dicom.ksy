# DICOM - Part 10 preamble, DICM magic and first data element
meta:
  id: dicom
  endian: le
  encoding: ASCII
seq:
  - id: preamble
    type: bytes
    size: 128
  - id: magic
    type: bytes
    size: 4
    contents: 'DICM'
  - id: first_element
    type: element
  - id: rest
    type: bytes
    size-eos: true
types:
  element:
    seq:
      - id: group
        type: u2
        valid: 0x0002
      - id: element_number
        type: u2
      - id: vr
        type: str
        size: 2
      - id: length
        type: u2
      - id: value
        type: bytes
        size: length
