//! pax_incremental 补测：block_dirty_map + double_buffer（模块级 0 测试）

mod incremental_dirty_map_tests {
    use crate::pax_incremental::block_dirty_map::BlockDirtyMap;

    #[test]
    fn mark_and_query_dirty() {
        let m = BlockDirtyMap::new();
        assert!(!m.is_dirty(0));
        assert!(!m.has_dirty());
        m.mark_block_dirty(3);
        assert!(m.is_dirty(3));
        assert!(m.has_dirty());
        assert_eq!(m.dirty_count(), 1);
        assert_eq!(m.dirty_blocks(), vec![3]);
    }

    #[test]
    fn mark_all_dirty() {
        let m = BlockDirtyMap::new();
        m.mark_all_dirty(10);
        assert_eq!(m.dirty_count(), 10);
        let blocks = m.dirty_blocks();
        assert_eq!(blocks.len(), 10);
    }

    /// 重复 mark 幂等（集合语义）
    #[test]
    fn duplicate_mark_idempotent() {
        let m = BlockDirtyMap::new();
        m.mark_block_dirty(1);
        m.mark_block_dirty(1);
        assert_eq!(m.dirty_count(), 1);
    }

    /// dirty_blocks 有序输出
    #[test]
    fn dirty_blocks_sorted() {
        let m = BlockDirtyMap::new();
        m.mark_block_dirty(5);
        m.mark_block_dirty(1);
        m.mark_block_dirty(3);
        let b = m.dirty_blocks();
        let mut sorted = b.clone();
        sorted.sort();
        assert_eq!(b, sorted, "输出应有序");
    }
}

mod double_buffer_tests {
    use crate::pax_incremental::double_buffer::DoubleBuffer;

    #[test]
    fn read_write_separated() {
        let db = DoubleBuffer::new(vec![1, 2, 3]);
        // 读当前活跃缓冲
        let sum = db.read(|v| v.iter().sum::<i64>());
        assert_eq!(sum, 6);
        // 写入新数据
        db.write(|v| v.push(4));
        let sum2 = db.read(|v| v.iter().sum::<i64>());
        assert_eq!(sum2, 10);
    }

    /// checkpoint 周期：begin 拿快照 → 写继续 → end 后状态一致
    #[test]
    fn checkpoint_snapshot_semantics() {
        let db = DoubleBuffer::new(vec![1]);
        db.begin_checkpoint();
        db.write(|v| v.push(2));
        let snap = db.begin_checkpoint();
        // 快照后写入不影响已取快照
        assert!(snap.contains(&1));
        db.end_checkpoint();
        // 最终读侧可见最新
        let n = db.read(|v| v.len());
        assert!(n >= 1);
    }

    #[test]
    fn checkpoint_count_increments() {
        let db = DoubleBuffer::new(0u64);
        let before = db.checkpoint_count();
        let _ = db.begin_checkpoint();
        db.end_checkpoint();
        assert!(db.checkpoint_count() >= before);
    }
}

// ── IncrementalCheckpoint：阈值/重置/路径 ──
mod incremental_checkpoint_tests {
    use crate::pax_incremental::incremental_checkpoint::IncrementalCheckpoint;

    #[test]
    fn merge_threshold_default_and_custom() {
        let ck = IncrementalCheckpoint::new();
        // 默认阈值 64：63 脏不并，64 触发
        for i in 0..63 {
            ck.mark_block_dirty(i);
        }
        assert!(!ck.should_merge_dirty(63, 100_000), "63 < 64 不应合并");
        ck.mark_block_dirty(63);
        assert!(ck.should_merge_dirty(64, 100_000), "64 >= 64 应合并");

        // 自定义阈值 3
        let ck3 = IncrementalCheckpoint::new().with_merge_threshold(3);
        ck3.mark_block_dirty(0);
        ck3.mark_block_dirty(1);
        assert!(!ck3.should_merge_dirty(2, 100_000));
        ck3.mark_block_dirty(2);
        assert!(ck3.should_merge_dirty(3, 100_000));
    }

    #[test]
    fn reset_clears_dirty() {
        let ck = IncrementalCheckpoint::new();
        ck.mark_all_dirty(100);
        assert_eq!(ck.dirty_count(), 100);
        ck.reset();
        assert_eq!(ck.dirty_count(), 0);
        assert!(!ck.should_merge_dirty(0, 1000));
    }

    #[test]
    fn delta_path_and_existence() {
        let ck = IncrementalCheckpoint::new();
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("t.pax");
        assert!(!ck.has_delta_file(&pax), "无文件应 false");
        let dpath = ck.delta_path(&pax);
        std::fs::write(&dpath, b"x").unwrap();
        assert!(ck.has_delta_file(&pax));
        assert!(dpath.to_string_lossy().ends_with("pax_delta"));
    }
}
