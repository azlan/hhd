# glTF - GLB binary container (header + JSON/BIN chunks)
meta:
  id: glb
  endian: le
  encoding: UTF-8
seq:
  - id: magic
    type: bytes
    size: 4
    contents: 'glTF'
  - id: version
    type: u4
    valid: 2
  - id: length
    type: u4
  - id: chunks
    type: chunk
    repeat: eos
types:
  chunk:
    seq:
      - id: chunk_length
        type: u4
      - id: chunk_type
        type: u4
      - id: data
        type:
          switch-on: chunk_type
          cases:
            0x4E4F534A: str
            0x004E4942: bytes
            _: bytes
        size: chunk_length
