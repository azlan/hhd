# 7z - 7-Zip signature header and start header
meta:
  id: sevenzip
  endian: le
  encoding: ASCII
seq:
  - id: signature_header
    type: signature_header
  - id: packed_data_and_next_header
    type: bytes
    size-eos: true
instances:
  next_header_offset_absolute:
    value: 32 + signature_header.next_header_offset
types:
  signature_header:
    seq:
      - id: signature
        type: bytes
        size: 6
        contents: [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]
      - id: version_major
        type: u1
      - id: version_minor
        type: u1
      - id: start_header_crc
        type: u4
      - id: next_header_offset
        type: u8
      - id: next_header_size
        type: u8
      - id: next_header_crc
        type: u4
