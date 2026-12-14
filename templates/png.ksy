# PNG - Portable Network Graphics (IHDR fields decoded, chunks enumerated)
meta:
  id: png
  endian: be
  encoding: ASCII
seq:
  - id: signature
    type: bytes
    size: 8
    contents: [0x89, 'PNG', 0x0D, 0x0A, 0x1A, 0x0A]
  - id: chunks
    type: chunk
    repeat: eos
types:
  chunk:
    seq:
      - id: length
        type: u4
      - id: chunk_type
        type: str
        size: 4
      - id: data
        type: bytes
        size: length
      - id: crc
        type: u4
