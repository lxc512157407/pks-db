//! Plan 9 测试迁移：pax_incremental 集成测试（迁移自 src/storage/pax_incremental/mod.rs）。
//!
//! 覆盖 BlockDirtyMap / IncrementalCheckpoint / DoubleBuffer / IncrementalStats 的对外行为。

// 测试函数含大量 arrange/assert 分支，cognitive_complexity 阈值 10 对测试过严
#![allow(clippy::cognitive_complexity)]

use pks_storage::pax_incremental::{
    BlockDirtyMap, DoubleBuffer, DoubleBufferState, IncrementalCheckpoint, IncrementalStats,
};
use std::io::Write;

#[test]
fn pax_incremental_block_dirty_map_tracks_dirty_state() {
    let map = BlockDirtyMap::new();

    // 初始无脏
    assert!(!map.is_dirty(0));
    assert!(map.dirty_blocks().is_empty());

    // 标记块 3
    map.mark_block_dirty(3);
    assert!(map.is_dirty(3));
    assert!(!map.is_dirty(4));
    assert_eq!(map.dirty_blocks(), vec![3]);
    assert_eq!(map.dirty_count(), 1);

    // 标记块 7
    map.mark_block_dirty(7);
    assert_eq!(map.dirty_blocks(), vec![3, 7]);

    // 清除块 3
    map.clear_block(3);
    assert!(!map.is_dirty(3));
    assert!(map.is_dirty(7));
    assert_eq!(map.dirty_blocks(), vec![7]);

    // 重置
    map.reset();
    assert!(map.dirty_blocks().is_empty());
}

#[test]
fn pax_incremental_block_dirty_map_marks_all_dirty() {
    let map = BlockDirtyMap::new();
    map.mark_all_dirty(10);
    assert_eq!(map.dirty_count(), 10);
    assert_eq!(map.dirty_blocks().len(), 10);
}

#[test]
fn pax_incremental_block_dirty_map_handles_extended_range() {
    let map = BlockDirtyMap::new();

    // 测试超过 64 块的情况
    map.mark_block_dirty(70);
    assert!(map.is_dirty(70));
    assert!(!map.is_dirty(71));

    map.mark_block_dirty(100);
    assert!(map.is_dirty(100));
    assert_eq!(map.dirty_count(), 2);

    let dirty = map.dirty_blocks();
    assert_eq!(dirty, vec![70, 100]);
}

#[test]
fn pax_incremental_block_dirty_map_clears_extended_blocks() {
    let map = BlockDirtyMap::new();
    map.mark_block_dirty(80);
    map.mark_block_dirty(90);
    assert_eq!(map.dirty_count(), 2);

    map.clear_block(80);
    assert!(!map.is_dirty(80));
    assert!(map.is_dirty(90));
    assert_eq!(map.dirty_count(), 1);
}

#[test]
fn pax_incremental_checkpoint_tracks_dirty_blocks() {
    let ckpt = IncrementalCheckpoint::new();

    // 模拟：5 块中块 2、4 脏
    ckpt.mark_block_dirty(2);
    ckpt.mark_block_dirty(4);

    let dirty = ckpt.dirty_blocks();
    assert_eq!(dirty, vec![2, 4]);
    assert_eq!(ckpt.dirty_count(), 2);
    assert!(!ckpt.should_merge_dirty(2, 100_000)); // 2 < 64
}

#[test]
fn pax_incremental_checkpoint_respects_merge_threshold() {
    let ckpt = IncrementalCheckpoint::new().with_merge_threshold(3);

    ckpt.mark_block_dirty(0);
    ckpt.mark_block_dirty(1);
    assert!(!ckpt.should_merge_dirty(2, 100_000));

    ckpt.mark_block_dirty(2);
    assert!(ckpt.should_merge_dirty(3, 100_000));
}

#[test]
fn pax_incremental_delta_file_round_trip() {
    let dir = std::path::PathBuf::from("D:/pks-tmp/pks_delta_test");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let pax_path = dir.join("test.pax");

    let ckpt = IncrementalCheckpoint::new();
    ckpt.mark_block_dirty(1);
    ckpt.mark_block_dirty(3);

    // 写入含长重复段的载荷，确保触发 run-length 编码路径。
    ckpt.write_delta(&pax_path, 5, |w, block_idx| {
        w.write_all(&[0xAB])?;
        w.write_all(&(block_idx as u32).to_le_bytes())?;
        w.write_all(&[0xCD; 32])?;
        Ok(())
    })
    .unwrap();

    // 确认增量文件存在
    assert!(ckpt.has_delta_file(&pax_path));

    // 读增量文件
    let mut read_blocks = Vec::new();
    let dirty = ckpt
        .read_delta(&pax_path, |block_idx, data| {
            assert_eq!(data[0], 0xAB);
            let idx = u32::from_le_bytes(data[1..5].try_into().unwrap());
            assert_eq!(idx as usize, block_idx);
            assert_eq!(&data[5..37], &[0xCD; 32]);
            read_blocks.push(block_idx);
            Ok(37) // 1 字节标记 + 4 字节索引 + 32 字节重复段
        })
        .unwrap();

    assert_eq!(dirty, vec![1, 3]);
    assert_eq!(read_blocks, vec![1, 3]);
    assert!(!pax_path.with_extension("pax_delta.tmp").exists());

    // 清理
    ckpt.remove_delta(&pax_path).unwrap();
    assert!(!ckpt.has_delta_file(&pax_path));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pax_incremental_double_buffer_normal_read_write() {
    let buf = DoubleBuffer::new(vec![1, 2, 3]);

    // 正常读
    let val = buf.read(|v| v.clone());
    assert_eq!(val, vec![1, 2, 3]);

    // 正常写
    buf.write(|v| v.push(4));
    let val = buf.read(|v| v.clone());
    assert_eq!(val, vec![1, 2, 3, 4]);

    assert_eq!(buf.state(), DoubleBufferState::Normal);
}

#[test]
fn pax_incremental_double_buffer_checkpoint_snapshot() {
    let buf = DoubleBuffer::new(vec![1, 2, 3]);

    // 开始 checkpoint — 快照当前数据
    let snapshot = buf.begin_checkpoint();
    assert_eq!(snapshot, vec![1, 2, 3]);
    assert_eq!(buf.state(), DoubleBufferState::Checkpointing);

    // 写入新数据（修改 active）
    buf.write(|v| v.push(99));

    // 读操作应该读快照（stable），不是 active
    let val = buf.read(|v| v.clone());
    assert_eq!(val, vec![1, 2, 3]); // 不包含 99

    // 结束 checkpoint
    buf.end_checkpoint();
    assert_eq!(buf.state(), DoubleBufferState::Normal);

    // 现在读 active（包含 99）
    let val = buf.read(|v| v.clone());
    assert_eq!(val, vec![1, 2, 3, 99]);
}

#[test]
fn pax_incremental_double_buffer_counts_checkpoints() {
    let buf = DoubleBuffer::new(0);
    assert_eq!(buf.checkpoint_count(), 0);

    buf.begin_checkpoint();
    buf.end_checkpoint();
    assert_eq!(buf.checkpoint_count(), 1);

    buf.begin_checkpoint();
    buf.end_checkpoint();
    assert_eq!(buf.checkpoint_count(), 2);
}

#[test]
fn pax_incremental_stats_record_checkpoints() {
    let mut stats = IncrementalStats::default();

    // 记录 3 次增量（100 块中分别 1、2、3 块脏）
    stats.record_incremental(1, 100);
    stats.record_incremental(2, 100);
    stats.record_incremental(3, 100);

    assert_eq!(stats.incremental_checkpoints, 3);
    assert_eq!(stats.total_checkpoints, 3);
    assert_eq!(stats.total_dirty_blocks, 6);
    assert_eq!(stats.total_blocks, 300);

    // 记录 1 次全量
    stats.record_full(100);
    assert_eq!(stats.full_checkpoints, 1);
    assert_eq!(stats.total_checkpoints, 4);
}

#[test]
fn pax_incremental_block_dirty_map_marks_extended_blocks() {
    let map = BlockDirtyMap::new();
    map.mark_all_dirty(100);
    assert_eq!(map.dirty_count(), 100);

    // 前 64 块通过 bits
    for i in 0..64 {
        assert!(map.is_dirty(i));
    }
    // 后 36 块通过 extended
    for i in 64..100 {
        assert!(map.is_dirty(i));
    }
}
