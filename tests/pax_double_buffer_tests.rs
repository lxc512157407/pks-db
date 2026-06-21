//! 双缓冲脏标记集成测试（从 src/storage/pax_double_buffer.rs 迁出，铁律 16）
//!
//! 覆盖：
//! - DirtyBitmap 基本操作（mark_dirty / is_dirty / dirty_columns / reset）
//! - mark_all_dirty 全量置脏
//! - write_count 计数
//! - 超过 64 列（多 word）边界（B108）
//! - mark_all_dirty 对 >64 列正确工作（B108）

use pks_db::storage::pax_double_buffer::DirtyBitmap;

/// 单列 mark_dirty 后应被识别为脏，reset 后清空
#[test]
fn pax_double_buffer_dirty_bitmap_basic() {
    let bm = DirtyBitmap::new(10);
    assert!(!bm.has_dirty());

    bm.mark_dirty(3);
    assert!(bm.is_dirty(3));
    assert!(!bm.is_dirty(4));
    assert!(bm.has_dirty());

    let dirty = bm.dirty_columns();
    assert_eq!(dirty, vec![3]);

    bm.mark_dirty(7);
    let dirty = bm.dirty_columns();
    assert_eq!(dirty, vec![3, 7]);

    bm.reset();
    assert!(!bm.has_dirty());
    assert!(bm.dirty_columns().is_empty());
}

/// mark_all_dirty 应将所有列标记为脏
#[test]
fn pax_double_buffer_dirty_bitmap_all() {
    let bm = DirtyBitmap::new(5);
    bm.mark_all_dirty();
    assert!(bm.has_dirty());
    assert_eq!(bm.dirty_columns().len(), 5);
}

/// write_count 应跟随 mark 操作递增，reset 后归零
#[test]
fn pax_double_buffer_write_count_tracks_marks() {
    let bm = DirtyBitmap::new(5);
    assert_eq!(bm.write_count(), 0);
    bm.mark_dirty(0);
    bm.mark_dirty(1);
    assert_eq!(bm.write_count(), 2);
    bm.mark_all_dirty();
    assert_eq!(bm.write_count(), 3);
    bm.reset();
    assert_eq!(bm.write_count(), 0);
}

/// B108: 超过 64 列（跨 word 边界）时脏标记仍正确
#[test]
fn pax_double_buffer_dirty_bitmap_over_64_columns() {
    let bm = DirtyBitmap::new(128);
    // 标记第 0、63、64、127 列
    bm.mark_dirty(0);
    bm.mark_dirty(63);
    bm.mark_dirty(64);
    bm.mark_dirty(127);

    assert!(bm.is_dirty(0));
    assert!(bm.is_dirty(63));
    assert!(bm.is_dirty(64));
    assert!(bm.is_dirty(127));
    assert!(!bm.is_dirty(1));
    assert!(!bm.is_dirty(65));

    let dirty = bm.dirty_columns();
    assert_eq!(dirty, vec![0, 63, 64, 127]);

    bm.reset();
    assert!(!bm.has_dirty());
}

/// B108: mark_all_dirty 对 >64 列（非整 word）也应全量置脏
#[test]
fn pax_double_buffer_dirty_bitmap_all_over_64() {
    let bm = DirtyBitmap::new(100);
    bm.mark_all_dirty();
    assert!(bm.has_dirty());
    let dirty = bm.dirty_columns();
    assert_eq!(dirty.len(), 100);
}
