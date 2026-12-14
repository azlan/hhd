# WAV - RIFF/WAVE audio (fmt chunk decoded; odd-sized chunks padded)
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
enums:
  audio_format:
    1: pcm
    3: ieee_float
    6: alaw
    7: mulaw
types:
  chunk:
    seq:
      - id: chunk_id
        type: str
        size: 4
      - id: chunk_size
        type: u4
      - id: data
        type:
          switch-on: chunk_id
          cases:
            'fmt ': fmt_chunk
            _: raw_chunk
        size: chunk_size
      - id: padding
        type: u1
        if: chunk_size % 2 == 1
  fmt_chunk:
    seq:
      - id: audio_format
        type: u2
        enum: audio_format
      - id: num_channels
        type: u2
      - id: sample_rate
        type: u4
      - id: byte_rate
        type: u4
      - id: block_align
        type: u2
      - id: bits_per_sample
        type: u2
      - id: extra_bytes
        type: bytes
        size-eos: true
  raw_chunk:
    seq:
      - id: bytes
        type: bytes
        size-eos: true