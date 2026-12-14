# MP4 - ISO BMFF box tree (recursive container boxes)
meta:
  id: mp4
  endian: be
  encoding: ASCII
seq:
  - id: boxes
    type: mp4_box
    repeat: eos
types:
  mp4_box:
    seq:
      - id: box_size
        type: u4
      - id: box_type
        type: str
        size: 4
      - id: large_size
        type: u8
        if: box_size == 1
      - id: body
        type:
          switch-on: box_type
          cases:
            'moov': container_body
            'trak': container_body
            'mdia': container_body
            'minf': container_body
            'stbl': container_body
            'edts': container_body
            'dinf': container_body
            'udta': container_body
            'mvex': container_body
            'moof': container_body
            'traf': container_body
            _: leaf_body
        size: box_size == 1 ? large_size - 16 : (box_size == 0 ? _io.size - _io.pos : box_size - 8)
  container_body:
    seq:
      - id: children
        type: mp4_box
        repeat: eos
  leaf_body:
    seq:
      - id: data
        type: bytes
        size-eos: true
