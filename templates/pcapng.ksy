# PCAPNG - pcap Next Generation (section header, IDB and enhanced packets)
meta:
  id: pcapng
  endian: le
  encoding: ASCII
seq:
  - id: section_header
    type: section_header_block
  - id: blocks
    type: block
    repeat: eos
types:
  section_header_block:
    seq:
      - id: block_type
        type: u4
        contents: [0x0A, 0x0D, 0x0D, 0x0A]
      - id: block_total_length
        type: u4
      - id: byte_order_magic
        type: u4
        contents: [0x4D, 0x3C, 0x2B, 0x1A]
      - id: major_version
        type: u2
      - id: minor_version
        type: u2
      - id: section_length
        type: s8
      - id: options
        type: bytes
        size: block_total_length - 28
      - id: trailing_length
        type: u4
  block:
    seq:
      - id: block_type
        type: u4
      - id: block_total_length
        type: u4
      - id: body
        type:
          switch-on: block_type
          cases:
            0x00000001: interface_description_body
            0x00000006: enhanced_packet_body
            _: bytes
        size: block_total_length - 12
      - id: trailing_length
        type: u4
  interface_description_body:
    seq:
      - id: link_type
        type: u2
      - id: reserved
        type: u2
  enhanced_packet_body:
    seq:
      - id: interface_id
        type: u4
      - id: timestamp_high
        type: u4
      - id: timestamp_low
        type: u4
      - id: captured_length
        type: u4
      - id: original_length
        type: u4
      - id: packet_data
        type: bytes
        size: captured_length
      - id: padding
        type: bytes
        size: (4 - (captured_length % 4)) % 4
