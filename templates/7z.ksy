# 7z - 7-Zip signature header, packed streams area, and next-header id
# Plain (unencoded) headers are decoded: PackInfo, folders, and FilesInfo
# properties incl. file names. Encoded headers (0x17, the default) are
# LZMA2-packed and stay opaque. Approximations: bind-pair counts sum at
# most the first four coders of a folder; unpack sizes assume one output
# stream per folder; SubStreamsInfo sizes assume a single folder; CRC
# properties assume AllAreDefined=1 (or are absent).
meta:
  id: sevenzip
  endian: le
  encoding: ASCII
seq:
  - id: signature_header
    type: signature_header
  - id: packed_data
    type: bytes
    size: signature_header.next_header_offset
  - id: next_header
    type: next_header
  - id: trailing_padding
    type: bytes
    size: _io.size - _io.pos
instances:
  next_header_offset_absolute:
    value: 32 + signature_header.next_header_offset
enums:
  header_id_kind:
    0: end
    1: header
    23: encoded_header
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
  uvarint:
    seq:
      - id: first
        type: u1
      - id: extra
        type: bytes
        size: extra_count
    instances:
      extra_count:
        value: first < 0x80 ? 0 : first < 0xC0 ? 1 : first < 0xE0 ? 2 : first < 0xF0 ? 3 : first < 0xF8 ? 4 : first < 0xFC ? 5 : first < 0xFE ? 6 : first == 0xFF ? 8 : 7
      value:
        value: first == 0xFF ? (extra[0] | (extra[1] << 8) | (extra[2] << 16) | (extra[3] << 24) | (extra[4] << 32) | (extra[5] << 40) | (extra[6] << 48) | (extra[7] << 56)) : ((first & ((1 << (7 - extra_count)) - 1)) << (8 * extra_count)) | (extra_count >= 1 ? extra[0] : 0) | (extra_count >= 2 ? extra[1] << 8 : 0) | (extra_count >= 3 ? extra[2] << 16 : 0) | (extra_count >= 4 ? extra[3] << 24 : 0) | (extra_count >= 5 ? extra[4] << 32 : 0) | (extra_count >= 6 ? extra[5] << 40 : 0) | (extra_count >= 7 ? extra[6] << 48 : 0)
  next_header:
    seq:
      - id: header_id
        type: u1
        enum: header_id_kind
      - id: body
        type:
          switch-on: header_id
          cases:
            1: plain_header
            _: raw_body
  raw_body:
    seq:
      - id: data
        type: bytes
        size: _root.signature_header.next_header_size - 1
  plain_header:
    seq:
      - id: main_streams_id
        type: u1
        valid: 4
      - id: pack_info
        type: pack_info
      - id: unpack_info
        type: unpack_info
      - id: sub_streams_or_end
        type: u1
      - id: sub_streams_info
        type: sub_streams_info
        if: sub_streams_or_end == 8
      - id: main_end_id
        type: u1
        if: sub_streams_or_end == 8
      - id: files_info
        type: files_info
  pack_info:
    seq:
      - id: pack_info_id
        type: u1
        valid: 6
      - id: pack_pos
        type: uvarint
      - id: num_pack_streams
        type: uvarint
      - id: size_id
        type: u1
        valid: 9
      - id: pack_sizes
        type: uvarint
        repeat: expr
        repeat-expr: num_pack_streams.value
      - id: next_id
        type: u1
      - id: crc_all_defined
        type: u1
        if: next_id == 0x0A
      - id: pack_crcs
        type: u4
        repeat: expr
        repeat-expr: next_id == 0x0A and crc_all_defined == 1 ? num_pack_streams.value : 0
      - id: pack_end_id
        type: u1
        if: next_id == 0x0A
  unpack_info:
    seq:
      - id: unpack_info_id
        type: u1
        valid: 7
      - id: folder_id
        type: u1
        valid: 0x0B
      - id: num_folders
        type: uvarint
      - id: external
        type: u1
      - id: data_stream_index
        type: uvarint
        if: external == 1
      - id: folders
        type: folder
        repeat: expr
        repeat-expr: external == 0 ? num_folders.value : 0
      - id: coders_unpack_size_id
        type: u1
        valid: 0x0C
      - id: unpack_sizes
        type: uvarint
        repeat: expr
        repeat-expr: num_folders.value
      - id: crc_id
        type: u1
      - id: crc_all_defined
        type: u1
        if: crc_id == 0x0A
      - id: unpack_crcs
        type: u4
        repeat: expr
        repeat-expr: crc_id == 0x0A and crc_all_defined == 1 ? num_folders.value : 0
      - id: unpack_end_id
        type: u1
        if: crc_id == 0x0A
  folder:
    seq:
      - id: num_coders
        type: uvarint
      - id: coders
        type: coder
        repeat: expr
        repeat-expr: num_coders.value
      - id: bind_pairs
        type: bind_pair
        repeat: expr
        repeat-expr: num_bind_pairs
      - id: packed_stream_indexes
        type: uvarint
        repeat: expr
        repeat-expr: num_packed_streams
    instances:
      total_out:
        value: (num_coders.value >= 1 ? coders[0].effective_out : 0) + (num_coders.value >= 2 ? coders[1].effective_out : 0) + (num_coders.value >= 3 ? coders[2].effective_out : 0) + (num_coders.value >= 4 ? coders[3].effective_out : 0)
      total_in:
        value: (num_coders.value >= 1 ? coders[0].effective_in : 0) + (num_coders.value >= 2 ? coders[1].effective_in : 0) + (num_coders.value >= 3 ? coders[2].effective_in : 0) + (num_coders.value >= 4 ? coders[3].effective_in : 0)
      num_bind_pairs:
        value: total_out >= 1 ? total_out - 1 : 0
      num_packed_streams:
        value: total_in - num_bind_pairs > 1 ? total_in - num_bind_pairs : 0
  coder:
    seq:
      - id: flags
        type: u1
      - id: coder_id
        type: bytes
        size: flags & 0x0F
      - id: num_in_streams
        type: uvarint
        if: (flags & 0x10) != 0
      - id: num_out_streams
        type: uvarint
        if: (flags & 0x10) != 0
      - id: properties_size
        type: uvarint
        if: (flags & 0x20) != 0
      - id: properties
        type: bytes
        size: properties_size.value
        if: (flags & 0x20) != 0
    instances:
      effective_in:
        value: (flags & 0x10) != 0 ? num_in_streams.value : 1
      effective_out:
        value: (flags & 0x10) != 0 ? num_out_streams.value : 1
  bind_pair:
    seq:
      - id: in_index
        type: uvarint
      - id: out_index
        type: uvarint
  sub_streams_info:
    seq:
      - id: num_unpack_stream_id
        type: u1
        valid: 0x0D
      - id: num_unpack_streams
        type: uvarint
        repeat: expr
        repeat-expr: _parent.unpack_info.num_folders.value
      - id: size_id
        type: u1
      - id: sub_sizes
        type: uvarint
        repeat: expr
        repeat-expr: size_id == 9 ? num_unpack_streams[0].value - 1 : 0
      - id: crc_id
        type: u1
        if: size_id == 9
      - id: crc_all_defined
        type: u1
        if: crc_id == 0x0A
      - id: sub_crcs
        type: u4
        repeat: expr
        repeat-expr: crc_id == 0x0A and crc_all_defined == 1 ? num_unpack_streams[0].value : 0
      - id: sub_end_id
        type: u1
  files_info:
    seq:
      - id: files_info_id
        type: u1
        valid: 5
      - id: num_files
        type: uvarint
      - id: properties
        type: file_property
        repeat: until _.id == 0
  file_property:
    seq:
      - id: id
        type: u1
      - id: size
        type: uvarint
        if: id != 0
      - id: data
        type:
          switch-on: id
          cases:
            0: empty_body
            0x11: names
            _: raw_property
        size: size.value
        if: id != 0
  empty_body:
    seq:
      - id: _none
        type: bytes
        size: 0
  names:
    seq:
      - id: external
        type: u1
      - id: data_index
        type: uvarint
        if: external != 0
      - id: text
        type: str
        size: _parent.size.value - 1
        encoding: UTF-16LE
        if: external == 0
  raw_property:
    seq:
      - id: data
        type: bytes
        size: _parent.size.value