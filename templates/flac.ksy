# FLAC - Free Lossless Audio Codec (fLaC marker + metadata block headers)
meta:
  id: flac
  endian: le
  encoding: ASCII
seq:
  - id: magic
    type: str
    size: 4
    contents: 'fLaC'
  - id: metadata_blocks
    type: metadata_block
    repeat: until
    repeat-until: (_.flags_type & 0x80) != 0
  - id: audio_data
    type: bytes
    size-eos: true
types:
  metadata_block:
    seq:
      - id: flags_type
        type: u1
      - id: length_hi
        type: u1
      - id: length_mid
        type: u1
      - id: length_lo
        type: u1
      - id: block_data
        type: bytes
        size: (length_hi << 16) | (length_mid << 8) | length_lo
    instances:
      is_last:
        value: (flags_type & 0x80) != 0
      block_type:
        value: flags_type & 0x7F
      block_length:
        value: (length_hi << 16) | (length_mid << 8) | length_lo
