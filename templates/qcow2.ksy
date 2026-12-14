# QCOW2 - QEMU copy-on-write v2/v3 disk image header
meta:
  id: qcow2
  endian: be
  encoding: ASCII
seq:
  - id: magic
    type: bytes
    size: 4
    contents: [0x51, 0x46, 0x49, 0xFB]
  - id: version
    type: u4
    valid:
      min: 2
      max: 3
  - id: backing_file_offset
    type: u8
  - id: backing_file_size
    type: u4
  - id: cluster_bits
    type: u4
  - id: size
    type: u8
  - id: crypt_method
    type: u4
  - id: l1_size
    type: u4
  - id: l1_table_offset
    type: u8
  - id: refcount_table_offset
    type: u8
  - id: refcount_table_clusters
    type: u4
  - id: nb_snapshots
    type: u4
  - id: snapshots_offset
    type: u8
  - id: incompatible_features
    type: u8
    if: version >= 3
  - id: compatible_features
    type: u8
    if: version >= 3
  - id: autoclear_features
    type: u8
    if: version >= 3
  - id: refcount_order
    type: u4
    if: version >= 3
  - id: header_length
    type: u4
    if: version >= 3
  - id: header_padding
    type: bytes
    size: (version >= 3 ? header_length : 72) - _io.pos
  - id: payload
    type: bytes
    size-eos: true
