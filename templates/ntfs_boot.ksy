# NTFS - boot sector / BIOS parameter block
meta:
  id: ntfs_boot
  endian: le
  encoding: ASCII
seq:
  - id: jump
    type: bytes
    size: 3
  - id: oem_id
    type: str
    size: 8
    contents: 'NTFS    '
  - id: bytes_per_sector
    type: u2
    valid: 512
  - id: sectors_per_cluster
    type: u1
  - id: reserved_sectors
    type: u2
  - id: number_of_fats
    type: u1
  - id: root_entries
    type: u2
  - id: total_sectors_16
    type: u2
  - id: media_descriptor
    type: u1
    valid: 0xF8
  - id: fat_size_16
    type: u2
  - id: sectors_per_track
    type: u2
  - id: number_of_heads
    type: u2
  - id: hidden_sectors
    type: u4
  - id: total_sectors_32
    type: u4
  - id: mft_lcn
    type: u8
  - id: mftmirr_lcn
    type: u8
  - id: clusters_per_mft_record
    type: s4
  - id: clusters_per_index_buffer
    type: s4
  - id: volume_serial
    type: u8
  - id: checksum
    type: u4
  - id: boot_code
    type: bytes
    size: 0x1FE - _io.pos
  - id: signature
    type: bytes
    size: 2
    contents: [0x55, 0xAA]
