# MP3 - MPEG audio (ID3v2 tag if present + first MPEG frame header)
meta:
  id: mp3
  endian: be
  encoding: ASCII
seq:
  - id: id3
    type: id3v2
    if: lead == 'ID3'
  - id: frame
    type: mpeg_frame
instances:
  lead:
    pos: 0
    type: str
    size: 3
types:
  id3v2:
    seq:
      - id: magic
        type: str
        size: 3
        contents: 'ID3'
      - id: major_version
        type: u1
      - id: revision
        type: u1
      - id: flags
        type: u1
      - id: size_s0
        type: u1
      - id: size_s1
        type: u1
      - id: size_s2
        type: u1
      - id: size_s3
        type: u1
      - id: ext_s0
        type: u1
        if: (flags & 0x40) != 0
      - id: ext_s1
        type: u1
        if: (flags & 0x40) != 0
      - id: ext_s2
        type: u1
        if: (flags & 0x40) != 0
      - id: ext_s3
        type: u1
        if: (flags & 0x40) != 0
      - id: extended_header
        type: bytes
        size: ((ext_s0 & 0x7F) << 21) | ((ext_s1 & 0x7F) << 14) | ((ext_s2 & 0x7F) << 7) | (ext_s3 & 0x7F)
        if: (flags & 0x40) != 0
      - id: tag_data
        type: bytes
        size: ((size_s0 & 0x7F) << 21) | ((size_s1 & 0x7F) << 14) | ((size_s2 & 0x7F) << 7) | (size_s3 & 0x7F)
      - id: footer
        type: bytes
        size: 10
        if: (flags & 0x10) != 0
    instances:
      tag_size:
        value: ((size_s0 & 0x7F) << 21) | ((size_s1 & 0x7F) << 14) | ((size_s2 & 0x7F) << 7) | (size_s3 & 0x7F)
      has_footer:
        value: (flags & 0x10) != 0
  mpeg_frame:
    seq:
      - id: sync
        type: b11
        valid: 0x7FF
      - id: version_id
        type: b2
      - id: layer_id
        type: b2
      - id: protection_bit
        type: b1
      - id: bitrate_index
        type: b4
      - id: sampling_rate_index
        type: b2
      - id: padding_bit
        type: b1
      - id: private_bit
        type: b1
      - id: channel_mode
        type: b2
      - id: mode_extension
        type: b2
      - id: copyright
        type: b1
      - id: original
        type: b1
      - id: emphasis
        type: b2
      - id: frame_data
        type: bytes
        size-eos: true
    instances:
      is_mpeg1:
        value: version_id == 3
      layer:
        value: 4 - layer_id
      has_crc:
        value: protection_bit == 0
