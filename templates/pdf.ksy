# PDF - Portable Document Format header, first object and xref/trailer
meta:
  id: pdf
  endian: be
  encoding: ASCII
seq:
  - id: header
    type: str
    size: 8
    contents: '%PDF-1.7'
  - id: header_eol
    type: bytes
    size: 1
  - id: binary_comment
    type: str
    terminator: 0x0A
    encoding: Latin-1
  - id: first_object
    type: pdf_object
  - id: xref
    type: xref_section
  - id: trailer
    type: trailer_section
  - id: rest
    type: bytes
    size-eos: true
types:
  pdf_object:
    seq:
      - id: header
        type: str
        terminator: 0x0A
      - id: body
        type: str
        terminator: 0x0A
      - id: end
        type: str
        terminator: 0x0A
        contents: 'endobj'
  xref_section:
    seq:
      - id: marker
        type: str
        terminator: 0x0A
        contents: 'xref'
      - id: subsection
        type: str
        terminator: 0x0A
      - id: entries
        type: str
        terminator: 0x0A
        repeat: expr
        repeat-expr: 2
  trailer_section:
    seq:
      - id: marker
        type: str
        terminator: 0x0A
        contents: 'trailer'
      - id: dictionary
        type: str
        terminator: 0x0A
      - id: startxref_marker
        type: str
        terminator: 0x0A
        contents: 'startxref'
      - id: xref_offset
        type: str
        terminator: 0x0A
      - id: eof
        type: str
        terminator: 0x0A
        contents: '%%EOF'
