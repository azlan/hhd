# ext4 - ext2/ext3/ext4 superblock at offset 0x400
meta:
  id: ext4_superblock
  endian: le
  encoding: ASCII
seq:
  - id: boot_area
    type: bytes
    size: 0x400
  - id: superblock
    type: ext4_sb
    size: 0x400
types:
  ext4_sb:
    seq:
      - id: s_inodes_count
        type: u4
      - id: s_blocks_count_lo
        type: u4
      - id: s_r_blocks_count_lo
        type: u4
      - id: s_free_blocks_count_lo
        type: u4
      - id: s_free_inodes_count
        type: u4
      - id: s_first_data_block
        type: u4
      - id: s_log_block_size
        type: u4
      - id: s_log_cluster_size
        type: u4
      - id: s_blocks_per_group
        type: u4
      - id: s_clusters_per_group
        type: u4
      - id: s_inodes_per_group
        type: u4
      - id: s_mtime
        type: u4
      - id: s_wtime
        type: u4
      - id: s_mnt_count
        type: u2
      - id: s_max_mnt_count
        type: u2
      - id: s_magic
        type: u2
        valid: 0xEF53
      - id: s_state
        type: u2
      - id: s_errors
        type: u2
      - id: s_minor_rev_level
        type: u2
      - id: s_lastcheck
        type: u4
      - id: s_checkinterval
        type: u4
      - id: s_creator_os
        type: u4
      - id: s_rev_level
        type: u4
      - id: s_def_resuid
        type: u2
      - id: s_def_resgid
        type: u2
      - id: s_first_ino
        type: u4
      - id: s_inode_size
        type: u2
      - id: s_block_group_nr
        type: u2
      - id: s_feature_compat
        type: u4
      - id: s_feature_incompat
        type: u4
      - id: s_feature_ro_compat
        type: u4
      - id: s_uuid
        type: bytes
        size: 16
      - id: s_volume_name
        type: str
        size: 16
      - id: s_last_mounted
        type: str
        size: 64
      - id: s_algorithm_usage_bitmap
        type: u4
      - id: s_prealloc_blocks
        type: u1
      - id: s_prealloc_dir_blocks
        type: u1
      - id: s_reserved_gdt_blocks
        type: u2
      - id: s_journal_uuid
        type: bytes
        size: 16
      - id: s_journal_inum
        type: u4
      - id: s_journal_dev
        type: u4
      - id: s_last_orphan
        type: u4
      - id: s_hash_seed
        type: bytes
        size: 16
      - id: s_def_hash_version
        type: u1
      - id: s_jnl_backup_type
        type: u1
      - id: s_desc_size
        type: u2
      - id: s_default_mount_opts
        type: u4
      - id: s_first_meta_bg
        type: u4
      - id: s_mkfs_time
        type: u4
      - id: s_jnl_blocks
        type: bytes
        size: 68
      - id: s_blocks_count_hi
        type: u4
      - id: s_r_blocks_count_hi
        type: u4
      - id: s_free_blocks_count_hi
        type: u4
      - id: s_min_extra_isize
        type: u2
      - id: s_want_extra_isize
        type: u2
      - id: s_flags
        type: u4
      - id: s_raid_stride
        type: u4
      - id: s_remaining
        type: bytes
        size-eos: true
