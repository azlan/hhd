# AVI - RIFF AVI container (chunk tree with recursive LIST)
meta:
  id: avi
  endian: le
  encoding: ASCII
seq:
  - id: riff
    type: bytes
    size: 4
    contents: 'RIFF'
  - id: file_size
    type: u4
  - id: form_type
    type: bytes
    size: 4
    contents: 'AVI '
  - id: chunks
    type: riff_chunk
    repeat: eos
types:
  riff_chunk:
    seq:
      - id: chunk_id
        type: str
        size: 4
      - id: chunk_size
        type: u4
      - id: body
        type:
          switch-on: chunk_id
          cases:
            'LIST': list_body
            _: raw_body
        size: chunk_size
      - id: padding
        type: u1
        if: chunk_size % 2 == 1
  list_body:
    seq:
      - id: list_type
        type: str
        size: 4
      - id: children
        type: riff_chunk
        repeat: eos
  raw_body:
    seq:
      - id: data
        type: bytes
        size-eos: true
