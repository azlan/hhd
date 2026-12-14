# STL - binary stereolithography mesh (header + triangles)
meta:
  id: stl
  endian: le
  encoding: ASCII
seq:
  - id: header
    type: str
    size: 80
  - id: triangle_count
    type: u4
  - id: triangles
    type: triangle
    repeat: expr
    repeat-expr: triangle_count
  - id: trailing
    type: bytes
    size-eos: true
types:
  triangle:
    seq:
      - id: normal
        type: f4
        repeat: expr
        repeat-expr: 3
      - id: vertex1
        type: f4
        repeat: expr
        repeat-expr: 3
      - id: vertex2
        type: f4
        repeat: expr
        repeat-expr: 3
      - id: vertex3
        type: f4
        repeat: expr
        repeat-expr: 3
      - id: attribute_byte_count
        type: u2
