# SQLite - SQLite 3 database header (100 bytes)
meta:
  id: sqlite
  endian: be
  encoding: ASCII
enums:
  text_encoding:
    1: UTF-8
    2: UTF-16LE
    3: UTF-16BE
seq:
  - id: magic
    type: str
    size: 16
    contents: "SQLite format 3\0"
  - id: page_size
    type: u2
  - id: write_version
    type: u1
  - id: read_version
    type: u1
  - id: reserved_space
    type: u1
  - id: max_payload_fraction
    type: u1
  - id: min_payload_fraction
    type: u1
  - id: leaf_payload_fraction
    type: u1
  - id: file_change_counter
    type: u4
  - id: page_count
    type: u4
  - id: first_freelist_page
    type: u4
  - id: freelist_page_count
    type: u4
  - id: schema_cookie
    type: u4
  - id: schema_format
    type: u4
  - id: default_page_cache_size
    type: u4
  - id: largest_root_btree_page
    type: u4
  - id: text_encoding
    type: u4
    enum: text_encoding
  - id: user_version
    type: u4
  - id: incremental_vacuum
    type: u4
  - id: application_id
    type: u4
  - id: reserved
    type: bytes
    size: 20
  - id: version_valid_for
    type: u4
  - id: sqlite_version
    type: u4
  - id: pages
    type: bytes
    size-eos: true
