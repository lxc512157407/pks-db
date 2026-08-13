#![allow(clippy::cognitive_complexity)]
//! PKS-DB PaxDoubleBuffer 覆盖率测试
//!
//! 覆盖 DirtyBitmap 位图操作、BufferState 枚举、CheckpointPolicy 配置。

use pks_db::storage::pax_double_buffer::BufferState;
use pks_db::storage::pax_double_buffer::CheckpointPolicy;
use pks_db::storage::pax_double_buffer::DirtyBitmap;

// ==================== DirtyBitmap ====================

/// 零列位图：所有操作应无 panic
#[test]
fn dirty_bitmap_zero_columns() {
    let bm = DirtyBitmap::new(0);

    // 标记 OOB 不应 panic
    bm.mark_dirty(0);
    bm.mark_dirty(100);

    // 全标记不应 panic
    bm.mark_all_dirty();

    // 检查 OOB 返回 false
    assert!(!bm.is_dirty(0));

    // 脏列列表为空
    assert!(bm.dirty_columns().is_empty());

    // has_dirty 为 false
    assert!(!bm.has_dirty());

    // write_count 仍会递增
    bm.write_count();
}

/// 单列位图基本操作
#[test]
fn dirty_bitmap_single_column() {
    let bm = DirtyBitmap::new(1);

    // 初始状态全干净
    assert!(!bm.is_dirty(0));
    assert!(!bm.has_dirty());
    assert!(bm.dirty_columns().is_empty());
    assert_eq!(bm.write_count(), 0);

    // 标记脏列
    bm.mark_dirty(0);
    assert!(bm.is_dirty(0));
    assert!(bm.has_dirty());
    assert_eq!(bm.dirty_columns(), vec![0]);
    assert_eq!(bm.write_count(), 1);

    // OOB 访问（col_idx >= num_columns）
    assert!(!bm.is_dirty(1));
    bm.mark_dirty(1); // 不 panic，但 write_count 递增
    assert_eq!(bm.write_count(), 2);

    // reset 后全干净
    bm.reset();
    assert!(!bm.is_dirty(0));
    assert!(!bm.has_dirty());
    assert_eq!(bm.write_count(), 0);
}

/// 恰好 64 列边界（单 word）
#[test]
fn dirty_bitmap_exactly_64_columns() {
    let bm = DirtyBitmap::new(64);

    // 初始状态
    assert!(!bm.is_dirty(0));
    assert!(!bm.is_dirty(63));
    assert!(!bm.has_dirty());
    assert_eq!(bm.write_count(), 0);

    // 标记首尾列
    bm.mark_dirty(0);
    bm.mark_dirty(63);
    assert!(bm.is_dirty(0));
    assert!(bm.is_dirty(63));
    assert_eq!(bm.dirty_columns(), vec![0, 63]);

    // OOB（col 64 >= 64）
    assert!(!bm.is_dirty(64));

    // 标记中间列
    bm.mark_dirty(32);
    assert_eq!(bm.dirty_columns(), vec![0, 32, 63]);
    assert_eq!(bm.write_count(), 3);
}

/// 跨 word 边界（65 列 → 2 words）
#[test]
fn dirty_bitmap_multi_word_65_columns() {
    let bm = DirtyBitmap::new(65);

    // word 0 的最后一列
    bm.mark_dirty(63);
    assert!(bm.is_dirty(63));

    // word 1 的第一列（bit 0 of word 1）
    bm.mark_dirty(64);
    assert!(bm.is_dirty(64));

    assert_eq!(bm.dirty_columns(), vec![63, 64]);
    assert!(bm.has_dirty());
    assert_eq!(bm.write_count(), 2);

    // reset
    bm.reset();
    assert!(!bm.is_dirty(63));
    assert!(!bm.is_dirty(64));
    assert!(!bm.has_dirty());
}

/// 128 列边界（2 words 满）
#[test]
fn dirty_bitmap_exactly_128_columns() {
    let bm = DirtyBitmap::new(128);

    for i in 0..128 {
        assert!(!bm.is_dirty(i));
    }
    assert!(!bm.has_dirty());

    // 标记 word 0 bit 0 和 word 1 bit 0
    bm.mark_dirty(0);
    bm.mark_dirty(64);
    assert!(bm.is_dirty(0));
    assert!(bm.is_dirty(64));
    assert!(!bm.is_dirty(63));

    // 标记 word 1 边界
    bm.mark_dirty(127);
    assert!(bm.is_dirty(127));

    assert_eq!(bm.dirty_columns(), vec![0, 64, 127]);
}

/// mark_all_dirty 全标记
#[test]
fn dirty_bitmap_mark_all_dirty() {
    let bm = DirtyBitmap::new(10);

    bm.mark_all_dirty();

    // 所有列都脏
    for i in 0..10 {
        assert!(bm.is_dirty(i), "第 {} 列应为脏", i);
    }
    assert!(bm.has_dirty());

    // 脏列列表包含全部
    assert_eq!(bm.dirty_columns(), (0..10).collect::<Vec<_>>());

    // write_count = 1（一次 mark_all_dirty 只加 1）
    assert_eq!(bm.write_count(), 1);
}

/// 多次标记同一列，脏列不重复
#[test]
fn dirty_bitmap_repeat_mark_same_column() {
    let bm = DirtyBitmap::new(10);

    bm.mark_dirty(3);
    bm.mark_dirty(3);
    bm.mark_dirty(3);

    assert!(bm.is_dirty(3));
    assert_eq!(bm.dirty_columns(), vec![3]);
    assert_eq!(bm.write_count(), 3); // 每次 mark_dirty 都递增
}

/// mark_dirty 与 mark_all_dirty 混合，dirty_columns 正确性
#[test]
fn dirty_bitmap_mixed_mark() {
    let bm = DirtyBitmap::new(10);

    bm.mark_dirty(1);
    bm.mark_dirty(5);
    bm.mark_all_dirty(); // 全部变脏

    // 全部列脏
    assert_eq!(bm.dirty_columns(), (0..10).collect::<Vec<_>>());
    assert_eq!(bm.write_count(), 3);

    // reset
    bm.reset();
    assert!(bm.dirty_columns().is_empty());
    assert_eq!(bm.write_count(), 0);
}

/// 大量列（1024 列，16 words）
#[test]
fn dirty_bitmap_large_column_count() {
    let bm = DirtyBitmap::new(1024);

    // 标记 word 0, word 7, word 15 的首列
    bm.mark_dirty(0);
    bm.mark_dirty(7 * 64); // 448
    bm.mark_dirty(15 * 64); // 960

    assert!(bm.is_dirty(0));
    assert!(bm.is_dirty(448));
    assert!(bm.is_dirty(960));

    assert_eq!(bm.dirty_columns(), vec![0, 448, 960]);

    // 标记最后一列
    bm.mark_dirty(1023);
    assert!(bm.is_dirty(1023));

    bm.reset();
    assert!(!bm.has_dirty());
}

/// is_dirty OOB 始终返回 false
#[test]
fn dirty_bitmap_oob_is_dirty() {
    let bm = DirtyBitmap::new(5);

    assert!(!bm.is_dirty(5));
    assert!(!bm.is_dirty(100));
    assert!(!bm.is_dirty(usize::MAX));
}

/// write_count 独立于 dirty flag 正确计数
#[test]
fn dirty_bitmap_write_count_persistence() {
    let bm = DirtyBitmap::new(10);

    // mark_dirty 递增
    for i in 0..5 {
        bm.mark_dirty(i);
    }
    assert_eq!(bm.write_count(), 5);

    // mark_all_dirty 也递增
    bm.mark_all_dirty();
    assert_eq!(bm.write_count(), 6);

    // 再次 mark_dirty 仍递增
    bm.mark_dirty(0);
    assert_eq!(bm.write_count(), 7);

    // reset 归零
    bm.reset();
    assert_eq!(bm.write_count(), 0);
}

/// 仅有 mark_all_dirty 时 has_dirty 返回 true
#[test]
fn dirty_bitmap_has_dirty_only_mark_all() {
    let bm = DirtyBitmap::new(10);
    assert!(!bm.has_dirty());
    bm.mark_all_dirty();
    assert!(bm.has_dirty());
    bm.reset();
    assert!(!bm.has_dirty());
}

/// 密集标记：所有列逐个标记
#[test]
fn dirty_bitmap_dense_mark_all_one_by_one() {
    let bm = DirtyBitmap::new(100);

    for i in 0..100 {
        bm.mark_dirty(i);
    }

    assert!(bm.has_dirty());
    assert_eq!(bm.dirty_columns(), (0..100).collect::<Vec<_>>());
    assert_eq!(bm.write_count(), 100);
}

// ==================== BufferState ====================

/// BufferState 枚举变体克隆与比较
#[test]
fn buffer_state_normal_and_checkpointing() {
    let normal = BufferState::Normal;
    let checkpointing = BufferState::Checkpointing;

    // PartialEq
    assert_eq!(normal, BufferState::Normal);
    assert_eq!(checkpointing, BufferState::Checkpointing);
    assert_ne!(normal, checkpointing);

    // Clone
    assert_eq!(normal.clone(), normal);
    assert_eq!(checkpointing.clone(), checkpointing);

    // Copy（编译期验证——此处仅做行为确认）
    let copied = normal;
    assert_eq!(copied, normal);
    assert_eq!(normal, BufferState::Normal); // original still valid
}

/// BufferState Debug 输出包含变体名
#[test]
fn buffer_state_debug_output() {
    assert!(format!("{:?}", BufferState::Normal).contains("Normal"));
    assert!(format!("{:?}", BufferState::Checkpointing).contains("Checkpointing"));
}

// ==================== CheckpointPolicy ====================

/// Default 策略：1000 writes / 5000ms / 列级 checkpoint 开
#[test]
fn checkpoint_policy_default() {
    let p = CheckpointPolicy::default();
    assert_eq!(p.min_writes, 1000);
    assert_eq!(p.interval_ms, 5000);
    assert!(p.columnar_checkpoint);
}

/// 嵌入式策略：低频 checkpoint
#[test]
fn checkpoint_policy_embedded() {
    let p = CheckpointPolicy::embedded();
    assert_eq!(p.min_writes, 5000);
    assert_eq!(p.interval_ms, 30000);
    assert!(p.columnar_checkpoint);
}

/// 服务器策略：高频 checkpoint
#[test]
fn checkpoint_policy_server() {
    let p = CheckpointPolicy::server();
    assert_eq!(p.min_writes, 500);
    assert_eq!(p.interval_ms, 2000);
    assert!(p.columnar_checkpoint);
}

/// 三种预设不互相干扰
#[test]
fn checkpoint_policy_presets_distinct() {
    let def = CheckpointPolicy::default();
    let emb = CheckpointPolicy::embedded();
    let srv = CheckpointPolicy::server();

    assert_ne!(def.min_writes, emb.min_writes);
    assert_ne!(def.min_writes, srv.min_writes);
    assert_ne!(def.interval_ms, emb.interval_ms);
    assert_ne!(def.interval_ms, srv.interval_ms);
    assert_ne!(emb.min_writes, srv.min_writes);

    // columnar_checkpoint 三种都开启
    assert!(def.columnar_checkpoint);
    assert!(emb.columnar_checkpoint);
    assert!(srv.columnar_checkpoint);
}

/// 字段直接赋值访问
#[test]
fn checkpoint_policy_field_access() {
    let p = CheckpointPolicy {
        min_writes: 42,
        interval_ms: 999,
        columnar_checkpoint: false,
    };
    assert_eq!(p.min_writes, 42);
    assert_eq!(p.interval_ms, 999);
    assert!(!p.columnar_checkpoint);
}
