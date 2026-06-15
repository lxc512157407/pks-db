//! v3.8 增量检查点 + 双缓冲 PaxBlock
//!
//! 两大创意：
//!
//! 1. 增量检查点 (Incremental Checkpoint)
//!    - 传统：save() 每次重写整个 .pax 文件，1000 块全量刷
//!    - 我们：block_dirty[block_id] 标记脏块，只写脏块到增量文件 (.pax_delta)
//!    - 合并时机：脏块超过阈值或显式调用 compact()
//!    - 收益：update 只改 1 块时，IO 从 1000 块降到 1 块
//!
//! 2. 双缓冲 PaxBlock (Double Buffer)
//!    - 传统：update 持写锁，scan 持读锁，互相阻塞
//!    - 我们：写操作在 Active 缓冲区修改（clone 块），读操作读 Stable 快照
//!    - 原子 swap：checkpoint 时 Active → Stable，读操作永远无锁
//!    - 收益：读写零竞争，写密集场景吞吐量提升 2-5x

pub mod block_dirty_map;
pub mod double_buffer;
pub mod incremental_checkpoint;
pub mod stats;

pub use block_dirty_map::BlockDirtyMap;
pub use double_buffer::{DoubleBuffer, DoubleBufferState};
pub use incremental_checkpoint::IncrementalCheckpoint;
pub use stats::IncrementalStats;

// ========================================================================
// 测试
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn test_block_dirty_map_basic() {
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
    fn test_block_dirty_map_all() {
        let map = BlockDirtyMap::new();
        map.mark_all_dirty(10);
        assert_eq!(map.dirty_count(), 10);
        assert_eq!(map.dirty_blocks().len(), 10);
    }

    #[test]
    fn test_block_dirty_map_extended() {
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
    fn test_block_dirty_map_clear_extended() {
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
    fn test_incremental_checkpoint_basic() {
        let ckpt = IncrementalCheckpoint::new();

        // 模拟：5 块中块 2、4 脏
        ckpt.mark_block_dirty(2);
        ckpt.mark_block_dirty(4);

        let dirty = ckpt.dirty_blocks();
        assert_eq!(dirty, vec![2, 4]);
        assert_eq!(ckpt.dirty_count(), 2);
        assert!(!ckpt.should_merge()); // 2 < 64
    }

    #[test]
    fn test_incremental_checkpoint_merge_threshold() {
        let ckpt = IncrementalCheckpoint::new().with_merge_threshold(3);

        ckpt.mark_block_dirty(0);
        ckpt.mark_block_dirty(1);
        assert!(!ckpt.should_merge());

        ckpt.mark_block_dirty(2);
        assert!(ckpt.should_merge());
    }

    #[test]
    fn test_delta_file_write_read() {
        let dir = std::env::temp_dir().join("pks_delta_test");
        let _ = std::fs::create_dir_all(&dir);
        let pax_path = dir.join("test.pax");

        let ckpt = IncrementalCheckpoint::new();
        ckpt.mark_block_dirty(1);
        ckpt.mark_block_dirty(3);

        // 写增量文件
        ckpt.write_delta(&pax_path, 5, |w, block_idx| {
            w.write_all(&[0xAB])?;
            w.write_all(&(block_idx as u32).to_le_bytes())?;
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
                read_blocks.push(block_idx);
                Ok(5) // 1 字节标记 + 4 字节索引
            })
            .unwrap();

        assert_eq!(dirty, vec![1, 3]);
        assert_eq!(read_blocks, vec![1, 3]);

        // 清理
        ckpt.remove_delta(&pax_path).unwrap();
        assert!(!ckpt.has_delta_file(&pax_path));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_double_buffer_normal() {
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
    fn test_double_buffer_checkpoint() {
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
    fn test_double_buffer_checkpoint_count() {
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
    fn test_incremental_stats() {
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
    fn test_block_dirty_map_mark_all_extended() {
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
}
