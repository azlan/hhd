# PCAP - libpcap capture file (global header and packet records)
meta:
  id: pcap
  endian: le
  encoding: ASCII
seq:
  - id: global_header
    type: global_header
  - id: packets
    type: packet_record
    repeat: eos
types:
  global_header:
    seq:
      - id: magic
        type: bytes
        size: 4
        contents: [0xD4, 0xC3, 0xB2, 0xA1]
      - id: version_major
        type: u2
      - id: version_minor
        type: u2
      - id: timezone_correction
        type: s4
      - id: timestamp_accuracy
        type: u4
      - id: max_packet_length
        type: u4
      - id: link_type
        type: u4
  packet_record:
    seq:
      - id: timestamp_seconds
        type: u4
      - id: timestamp_subseconds
        type: u4
      - id: included_length
        type: u4
      - id: original_length
        type: u4
      - id: packet_data
        type: bytes
        size: included_length
