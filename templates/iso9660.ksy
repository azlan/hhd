# ISO9660 - primary volume descriptor at sector 16 (0x8000)
meta:
  id: iso9660
  endian: le
  encoding: ASCII
seq:
  - id: system_area
    type: bytes
    size: 0x8000
  - id: pvd
    type: volume_descriptor
    size: 2048
types:
  volume_descriptor:
    seq:
      - id: type
        type: u1
        valid: 1
      - id: identifier
        type: str
        size: 5
        contents: 'CD001'
      - id: version
        type: u1
        valid: 1
      - id: unused0
        type: u1
      - id: system_id
        type: str
        size: 32
      - id: volume_id
        type: str
        size: 32
      - id: unused1
        type: bytes
        size: 8
      - id: volume_space_size_le
        type: u4
      - id: volume_space_size_be
        type: u4be
      - id: unused2
        type: bytes
        size: 4
      - id: volume_set_size_le
        type: u2
      - id: volume_set_size_be
        type: u2be
      - id: volume_sequence_number_le
        type: u2
      - id: volume_sequence_number_be
        type: u2be
      - id: logical_block_size_le
        type: u2
      - id: logical_block_size_be
        type: u2be
      - id: path_table_size_le
        type: u4
      - id: path_table_size_be
        type: u4be
      - id: location_l_path_table
        type: u4
      - id: location_optional_l_path_table
        type: u4
      - id: location_m_path_table
        type: u4
      - id: location_optional_m_path_table
        type: u4
      - id: root_directory_record
        type: bytes
        size: 34
      - id: volume_set_id
        type: str
        size: 128
      - id: publisher_id
        type: str
        size: 128
      - id: data_preparer_id
        type: str
        size: 128
      - id: application_id
        type: str
        size: 128
      - id: copyright_file_id
        type: str
        size: 37
      - id: abstract_file_id
        type: str
        size: 37
      - id: bibliographic_file_id
        type: str
        size: 37
      - id: creation_date
        type: bytes
        size: 17
      - id: modification_date
        type: bytes
        size: 17
      - id: expiration_date
        type: bytes
        size: 17
      - id: effective_date
        type: bytes
        size: 17
      - id: file_structure_version
        type: u1
      - id: unused3
        type: u1
      - id: application_data
        type: bytes
        size: 512
      - id: reserved
        type: bytes
        size: 681
