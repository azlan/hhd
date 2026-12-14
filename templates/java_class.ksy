# Java class - JVM .class magic, version and constant-pool entries
meta:
  id: java_class
  endian: be
  encoding: ASCII
seq:
  - id: magic
    type: bytes
    size: 4
    contents: [0xCA, 0xFE, 0xBA, 0xBE]
  - id: minor_version
    type: u2
  - id: major_version
    type: u2
  - id: constant_pool_count
    type: u2
  - id: constant_pool
    type: cp_entry
    repeat: expr
    repeat-expr: constant_pool_count - 1
  - id: rest
    type: bytes
    size-eos: true
types:
  cp_entry:
    seq:
      - id: tag
        type: u1
      - id: info
        type:
          switch-on: tag
          cases:
            1: utf8_info
            3: integer_info
            4: float_info
            5: long_info
            6: double_info
            7: class_info
            8: string_info
            9: ref_info
            10: ref_info
            11: ref_info
            12: name_and_type_info
            15: method_handle_info
            16: method_type_info
            17: ref_info
            18: ref_info
            19: module_info
            20: package_info
            _: unknown_info
  utf8_info:
    seq:
      - id: length
        type: u2
      - id: text
        type: str
        size: length
        encoding: UTF-8
  integer_info:
    seq:
      - id: value
        type: s4
  float_info:
    seq:
      - id: value
        type: f4
  long_info:
    seq:
      - id: high_bytes
        type: u4
      - id: low_bytes
        type: u4
  double_info:
    seq:
      - id: high_bytes
        type: u4
      - id: low_bytes
        type: u4
  class_info:
    seq:
      - id: name_index
        type: u2
  string_info:
    seq:
      - id: string_index
        type: u2
  ref_info:
    seq:
      - id: class_index
        type: u2
      - id: name_and_type_index
        type: u2
  name_and_type_info:
    seq:
      - id: name_index
        type: u2
      - id: descriptor_index
        type: u2
  method_handle_info:
    seq:
      - id: reference_kind
        type: u1
      - id: reference_index
        type: u2
  method_type_info:
    seq:
      - id: descriptor_index
        type: u2
  module_info:
    seq:
      - id: name_index
        type: u2
  package_info:
    seq:
      - id: name_index
        type: u2
  unknown_info:
    seq: []
