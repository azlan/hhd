# FAT - FAT16/FAT32 boot sector BIOS parameter block
meta:
  id: fat_boot
  endian: le
  encoding: ASCII
seq:
  - id: jump
    type: bytes
    size: 3
  - id: oem_name
    type: str
    size: 8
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
  - id: fat32
    type: fat32_ext
    if: fat_size_16 == 0
  - id: drive_number
    type: u1
  - id: reserved1
    type: u1
  - id: boot_signature
    type: u1
    valid: 0x29
  - id: volume_id
    type: u4
  - id: volume_label
    type: str
    size: 11
  - id: fs_type
    type: str
    size: 8
  - id: boot_code
    type: bytes
    size: 0x1FE - _io.pos
  - id: signature
    type: bytes
    size: 2
    contents: [0x55, 0xAA]
types:
  fat32_ext:
    seq:
      - id: fat_size_32
        type: u4
      - id: ext_flags
        type: u2
      - id: fs_version
        type: u2
      - id: root_cluster
        type: u4
      - id: fsinfo_sector
        type: u2
      - id: backup_boot_sector
        type: u2
      - id: reserved
        type: bytes
        size: 12
