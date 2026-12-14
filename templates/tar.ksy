# TAR - POSIX ustar archive (512-byte headers, octal sizes, padded data)
meta:
  id: tar
  endian: le
  encoding: ASCII
seq:
  - id: entries
    type: ustar_entry
    repeat: until
    repeat-until: _.header.is_end
  - id: trailing_padding
    type: bytes
    size-eos: true
types:
  ustar_entry:
    seq:
      - id: header
        type: ustar_header
      - id: data
        type: bytes
        size: header.byte_count
      - id: block_padding
        type: bytes
        size: (512 - (header.byte_count % 512)) % 512
  ustar_header:
    seq:
      - id: name
        type: str
        size: 100
        terminator: 0
      - id: mode
        type: str
        size: 8
        terminator: 0
      - id: uid
        type: str
        size: 8
        terminator: 0
      - id: gid
        type: str
        size: 8
        terminator: 0
      - id: size
        type: str
        size: 12
      - id: mtime
        type: str
        size: 12
        terminator: 0
      - id: checksum
        type: str
        size: 8
        terminator: 0
      - id: typeflag
        type: str
        size: 1
      - id: link_name
        type: str
        size: 100
        terminator: 0
      - id: magic
        type: bytes
        size: 6
        contents: [0x75, 0x73, 0x74, 0x61, 0x72, 0x00]
        if: name != ''
      - id: version
        type: str
        size: 2
      - id: uname
        type: str
        size: 32
        terminator: 0
      - id: gname
        type: str
        size: 32
        terminator: 0
      - id: dev_major
        type: str
        size: 8
        terminator: 0
      - id: dev_minor
        type: str
        size: 8
        terminator: 0
      - id: prefix
        type: str
        size: 155
        terminator: 0
      - id: header_padding
        type: bytes
        size: 12
    instances:
      byte_count:
        value: >-
          _max(0, size[10]-48) + _max(0, size[9]-48)*8 + _max(0, size[8]-48)*64
          + _max(0, size[7]-48)*512 + _max(0, size[6]-48)*4096
          + _max(0, size[5]-48)*32768 + _max(0, size[4]-48)*262144
          + _max(0, size[3]-48)*2097152 + _max(0, size[2]-48)*16777216
          + _max(0, size[1]-48)*134217728 + _max(0, size[0]-48)*1073741824
      is_end:
        value: name == ''
