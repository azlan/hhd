# ZIP - PKZIP archive (local file headers, central directory, EOCD)
meta:
  id: zip
  endian: le
  encoding: ASCII
seq:
  - id: local_files
    type: local_file_entry
    repeat: expr
    repeat-expr: _root.eocd_info.total_entries
  - id: central_directory
    type: central_directory_entry
    repeat: expr
    repeat-expr: _root.eocd_info.total_entries
  - id: end_of_central_directory
    type: eocd
instances:
  comment_length:
    pos: _io.size - 2
    type: u2
  eocd_info:
    pos: _io.size - 22 - _root.comment_length
    type: eocd
types:
  local_file_entry:
    seq:
      - id: signature
        type: bytes
        size: 4
        contents: [0x50, 0x4B, 0x03, 0x04]
      - id: version_needed
        type: u2
      - id: flags
        type: u2
      - id: compression_method
        type: u2
      - id: last_mod_time
        type: u2
      - id: last_mod_date
        type: u2
      - id: crc32
        type: u4
      - id: compressed_size
        type: u4
      - id: uncompressed_size
        type: u4
      - id: file_name_length
        type: u2
      - id: extra_field_length
        type: u2
      - id: file_name
        type: str
        size: file_name_length
      - id: extra_field
        type: bytes
        size: extra_field_length
      - id: compressed_data
        type: bytes
        size: compressed_size
  central_directory_entry:
    seq:
      - id: signature
        type: bytes
        size: 4
        contents: [0x50, 0x4B, 0x01, 0x02]
      - id: version_made_by
        type: u2
      - id: version_needed
        type: u2
      - id: flags
        type: u2
      - id: compression_method
        type: u2
      - id: last_mod_time
        type: u2
      - id: last_mod_date
        type: u2
      - id: crc32
        type: u4
      - id: compressed_size
        type: u4
      - id: uncompressed_size
        type: u4
      - id: file_name_length
        type: u2
      - id: extra_field_length
        type: u2
      - id: file_comment_length
        type: u2
      - id: disk_number_start
        type: u2
      - id: internal_attributes
        type: u2
      - id: external_attributes
        type: u4
      - id: local_header_offset
        type: u4
      - id: file_name
        type: str
        size: file_name_length
      - id: extra_field
        type: bytes
        size: extra_field_length
      - id: file_comment
        type: str
        size: file_comment_length
  eocd:
    seq:
      - id: signature
        type: bytes
        size: 4
        contents: [0x50, 0x4B, 0x05, 0x06]
      - id: disk_number
        type: u2
      - id: central_directory_disk
        type: u2
      - id: entries_this_disk
        type: u2
      - id: total_entries
        type: u2
      - id: central_directory_size
        type: u4
      - id: central_directory_offset
        type: u4
      - id: comment_length
        type: u2
      - id: comment
        type: str
        size: comment_length
