# WAV - RIFF/WAVE audio (chunks enumerated, odd sizes padded)
meta:
  id: wav
  endian: le
  encoding: ASCII
seq:
  - id: riff
    type: str
    size: 4
    contents: 'RIFF'
  - id: file_size
    type: u4
  - id: wave
    type: str
    size: 4
    contents: 'WAVE'
  - id: chunks
    type: chunk
    repeat: eos
types:
  chunk:
    seq:
      - id: chunk_id
        type: str
        size: 4
      - id: chunk_size
        type: u4
      - id: data
        type: bytes
        size: chunk_size
      - id: padding
        type: u1
        if: chunk_size % 2 == 1
