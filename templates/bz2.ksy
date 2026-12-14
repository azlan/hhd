# BZIP2 - bzip2 stream header and first block magic (RFC-style BZh format)
meta:
  id: bz2
  endian: be
  encoding: ASCII
seq:
  - id: magic
    type: str
    size: 3
    contents: 'BZh'
  - id: block_size_level
    type: u1
  - id: block_magic
    type: bytes
    size: 6
    contents: [0x31, 0x41, 0x59, 0x26, 0x53, 0x59]
  - id: block_crc
    type: u4
  - id: huffman_data_and_eos
    type: bytes
    size-eos: true
instances:
  block_size_bytes:
    value: 100000 * (block_size_level - 48)
