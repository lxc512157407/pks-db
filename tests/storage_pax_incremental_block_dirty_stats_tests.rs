//! pax_incremental::block_dirty_map + stats 分支补充覆盖率测试
//!
//! 补充 `pax_incremental_tests.rs`（12 既有测试）未覆盖的边界与 derive：
//! - BlockDirtyMap: mark_all_dirty 边界(0/64/u64::MAX)/clear_block 越界/has_dirty 精确/Default
//! - IncrementalStats: record_merge/io_saved_percent 精确/record_full 不累加dirty/Debug+Clone/total=0 边界
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::storage::pax_incremental::{BlockDirtyMap, IncrementalStats};

// ==================== BlockDirtyMap 补充 ====================

/// Default 等价于 new（无脏块）。
#[test]
fn block_dirty_map_default_equals_new() {
    // Arrange
    let def = BlockDirtyMap::default();

    // Act + Assert
    assert!(!def.has_dirty());
    assert_eq!(def.dirty_count(), 0);
    assert!(def.dirty_blocks().is_empty());
}

/// mark_all_dirty(0) 不标记任何块（mask=0）。
#[test]
fn block_dirty_map_mark_all_zero_blocks_no_op() {
    // Arrange
    let map = BlockDirtyMap::new();

    // Act
    map.mark_all_dirty(0);

    // Assert
    assert!(!map.has_dirty());
    assert_eq!(map.dirty_count(), 0);
}

/// mark_all_dirty(64) 精确边界：前 64 块全脏，使用 !0u64 分支。
#[test]
fn block_dirty_map_mark_all_exactly_64_uses_full_mask() {
    // Arrange
    let map = BlockDirtyMap::new();

    // Act
    map.mark_all_dirty(64);

    // Assert — 前 64 块全脏，extended 为空
    assert_eq!(map.dirty_count(), 64);
    for i in 0..64 {
        assert!(map.is_dirty(i), "块 {} 应为脏", i);
    }
    assert!(!map.is_dirty(64), "块 64 不应存在");
}

/// mark_all_dirty(63) 使用 (1<<63)-1 mask（非 !0u64 分支）。
#[test]
fn block_dirty_map_mark_all_63_uses_partial_mask() {
    // Arrange
    let map = BlockDirtyMap::new();

    // Act
    map.mark_all_dirty(63);

    // Assert — 前 63 块全脏，块 63 不脏
    assert_eq!(map.dirty_count(), 63);
    for i in 0..63 {
        assert!(map.is_dirty(i));
    }
    assert!(!map.is_dirty(63));
}

/// mark_all_dirty(100) 跨 base+extended：base 全 64 + extended 36。
#[test]
fn block_dirty_map_mark_all_100_covers_base_and_extended() {
    // Arrange
    let map = BlockDirtyMap::new();

    // Act
    map.mark_all_dirty(100);

    // Assert
    assert_eq!(map.dirty_count(), 100);
    let dirty = map.dirty_blocks();
    assert_eq!(dirty.len(), 100);
    assert_eq!(dirty[0], 0);
    assert_eq!(dirty[63], 63);
    assert_eq!(dirty[64], 64);
    assert_eq!(dirty[99], 99);
}

/// clear_block 对扩展区域越界索引（未标记过的块）无操作不 panic。
#[test]
fn block_dirty_map_clear_extended_out_of_bounds_no_panic() {
    // Arrange — 标记块 70（extended[6]=true）
    let map = BlockDirtyMap::new();
    map.mark_block_dirty(70);

    // Act — 清除未标记的块 200（ei=136 >> ext.len()=7）
    map.clear_block(200);

    // Assert — 块 70 仍脏，无 panic
    assert!(map.is_dirty(70));
    assert_eq!(map.dirty_count(), 1);
}

/// clear_block 对 base 区域未标记的位无操作。
#[test]
fn block_dirty_map_clear_base_unset_bit_no_op() {
    // Arrange
    let map = BlockDirtyMap::new();
    map.mark_block_dirty(5);

    // Act — 清除未标记的块 10
    map.clear_block(10);

    // Assert — 块 5 仍脏
    assert!(map.is_dirty(5));
    assert!(!map.is_dirty(10));
    assert_eq!(map.dirty_count(), 1);
}

/// has_dirty：仅 base 有脏块返回 true。
#[test]
fn block_dirty_map_has_dirty_base_only() {
    // Arrange
    let map = BlockDirtyMap::new();
    assert!(!map.has_dirty());

    // Act
    map.mark_block_dirty(3);

    // Assert
    assert!(map.has_dirty());
}

/// has_dirty：仅 extended 有脏块返回 true。
#[test]
fn block_dirty_map_has_dirty_extended_only() {
    // Arrange
    let map = BlockDirtyMap::new();

    // Act — 标记扩展区域
    map.mark_block_dirty(70);

    // Assert
    assert!(map.has_dirty());
    assert_eq!(map.dirty_count(), 1);
}

/// reset 后 base 和 extended 都清空。
#[test]
fn block_dirty_map_reset_clears_both_base_and_extended() {
    // Arrange
    let map = BlockDirtyMap::new();
    map.mark_block_dirty(5);
    map.mark_block_dirty(70);
    assert_eq!(map.dirty_count(), 2);

    // Act
    map.reset();

    // Assert
    assert!(!map.has_dirty());
    assert_eq!(map.dirty_count(), 0);
    assert!(!map.is_dirty(5));
    assert!(!map.is_dirty(70));
}

/// 重复标记同一块，dirty_count 不重复计数（位图语义）。
#[test]
fn block_dirty_map_repeat_mark_same_block_no_double_count() {
    // Arrange
    let map = BlockDirtyMap::new();

    // Act — 同一块标记 3 次
    map.mark_block_dirty(3);
    map.mark_block_dirty(3);
    map.mark_block_dirty(3);

    // Assert — 位图语义，只算 1 次
    assert_eq!(map.dirty_count(), 1);
    assert_eq!(map.dirty_blocks(), vec![3]);
}

/// mark_block_dirty(0) 标记最低位。
#[test]
fn block_dirty_map_mark_block_zero() {
    // Arrange
    let map = BlockDirtyMap::new();

    // Act
    map.mark_block_dirty(0);

    // Assert
    assert!(map.is_dirty(0));
    assert_eq!(map.dirty_blocks(), vec![0]);
}

/// mark_block_dirty(63) 标记 base 最高位。
#[test]
fn block_dirty_map_mark_block_63_base_boundary() {
    // Arrange
    let map = BlockDirtyMap::new();

    // Act
    map.mark_block_dirty(63);

    // Assert
    assert!(map.is_dirty(63));
    assert!(!map.is_dirty(62));
    assert!(!map.is_dirty(64));
    assert_eq!(map.dirty_blocks(), vec![63]);
}

/// mark_block_dirty(64) 标记 extended 最低位。
#[test]
fn block_dirty_map_mark_block_64_extended_boundary() {
    // Arrange
    let map = BlockDirtyMap::new();

    // Act
    map.mark_block_dirty(64);

    // Assert
    assert!(map.is_dirty(64));
    assert!(!map.is_dirty(63));
    assert_eq!(map.dirty_blocks(), vec![64]);
}

// ==================== IncrementalStats 补充 ====================

/// record_merge 递增 merges 计数，不影响 checkpoint 计数。
#[test]
fn incremental_stats_record_merge_increments_only_merges() {
    // Arrange
    let mut stats = IncrementalStats::default();

    // Act
    stats.record_merge();
    stats.record_merge();
    stats.record_merge();

    // Assert
    assert_eq!(stats.merges, 3);
    assert_eq!(stats.total_checkpoints, 0, "merge 不影响 checkpoint 计数");
    assert_eq!(stats.incremental_checkpoints, 0);
    assert_eq!(stats.full_checkpoints, 0);
}

/// record_incremental 精确计算 io_saved_percent。
#[test]
fn incremental_stats_io_saved_percent_exact() {
    // Arrange
    let mut stats = IncrementalStats::default();

    // Act — 100 块中 25 块脏 → 节省 75%
    stats.record_incremental(25, 100);

    // Assert
    assert!(
        (stats.io_saved_percent - 75.0).abs() < 0.001,
        "io_saved_percent 应为 75.0，实际 {}",
        stats.io_saved_percent
    );
}

/// record_incremental 全脏（dirty=total）→ io_saved=0%。
#[test]
fn incremental_stats_all_dirty_zero_io_saved() {
    // Arrange
    let mut stats = IncrementalStats::default();

    // Act — 全脏
    stats.record_incremental(100, 100);

    // Assert
    assert!(
        (stats.io_saved_percent - 0.0).abs() < 0.001,
        "全脏时 io_saved 应为 0%"
    );
}

/// record_incremental total=0 边界：不更新 io_saved（if total > 0 保护）。
#[test]
fn incremental_stats_zero_total_skips_io_calculation() {
    // Arrange
    let mut stats = IncrementalStats::default();

    // Act — total=0，不应 panic 也不应更新 io_saved
    stats.record_incremental(0, 0);

    // Assert — io_saved 保持默认 0.0（Default）
    assert_eq!(stats.io_saved_percent, 0.0);
    assert_eq!(stats.total_dirty_blocks, 0);
    assert_eq!(stats.total_blocks, 0);
}

/// record_full 不累加 dirty_blocks（全量无增量概念）。
#[test]
fn incremental_stats_record_full_does_not_add_dirty_blocks() {
    // Arrange
    let mut stats = IncrementalStats::default();
    stats.record_incremental(10, 100); // dirty_blocks=10, blocks=100

    // Act — 全量 checkpoint
    stats.record_full(100);

    // Assert — dirty_blocks 不增加（全量不追踪脏块）
    assert_eq!(
        stats.total_dirty_blocks, 10,
        "record_full 不应累加 dirty_blocks"
    );
    assert_eq!(stats.total_blocks, 200, "但 total_blocks 应累加");
    assert_eq!(stats.full_checkpoints, 1);
    assert_eq!(stats.total_checkpoints, 2);
}

/// Debug derive 不 panic 且输出包含字段名。
#[test]
fn incremental_stats_debug_format() {
    // Arrange
    let mut stats = IncrementalStats::default();
    stats.record_incremental(5, 100);
    stats.record_merge();

    // Act
    let s = format!("{:?}", stats);

    // Assert
    assert!(s.contains("IncrementalStats"), "Debug 应含类型名: {}", s);
    assert!(s.contains("total_checkpoints"));
}

/// Clone 产生独立副本（修改 clone 不影响原）。
#[test]
fn incremental_stats_clone_is_independent() {
    // Arrange
    let mut stats = IncrementalStats::default();
    stats.record_incremental(5, 100);

    // Act — clone 后修改 clone
    let mut cloned = stats.clone();
    cloned.record_merge();

    // Assert — 原实例不受影响
    assert_eq!(stats.merges, 0, "原实例 merges 应为 0");
    assert_eq!(cloned.merges, 1);
    assert_eq!(
        stats.incremental_checkpoints,
        cloned.incremental_checkpoints
    );
}

/// 混合增量+全量+合并场景，所有字段精确。
#[test]
fn incremental_stats_mixed_scenario_all_fields_exact() {
    // Arrange
    let mut stats = IncrementalStats::default();

    // Act — 2 次增量 + 1 次全量 + 2 次合并
    stats.record_incremental(10, 1000); // io_saved=99%
    stats.record_incremental(500, 1000); // io_saved=50%
    stats.record_full(1000);
    stats.record_merge();
    stats.record_merge();

    // Assert
    assert_eq!(stats.incremental_checkpoints, 2);
    assert_eq!(stats.full_checkpoints, 1);
    assert_eq!(stats.total_checkpoints, 3);
    assert_eq!(stats.merges, 2);
    assert_eq!(stats.total_dirty_blocks, 510);
    assert_eq!(stats.total_blocks, 3000);
    // io_saved_percent 是最后一次 record_incremental 的值
    assert!(
        (stats.io_saved_percent - 50.0).abs() < 0.001,
        "io_saved 应为最后一次增量的 50%"
    );
}
