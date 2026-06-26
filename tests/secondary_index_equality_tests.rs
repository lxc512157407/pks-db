//! secondary_index::equality 覆盖率驱动集成测试
//!
//! 覆盖目标：EqualityIndex（HashMap 等值索引）。
//! 重点：remove_region 清空字段后的空字段清理一致性回归（与 RangeIndex 同源缺陷，
//! 铁律 8 全局修复），以及 remove_ptr / lookup / 元信息方法的行为锁定。
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言 + 命名规范）。

use pks_db::storage::secondary_index::{EqualityIndex, RecordPtr};

/// 构造 `(region_id << 48) | offset` 记录指针，与生产编码一致。
fn make_ptr(region_id: u16, offset: u64) -> RecordPtr {
    ((region_id as u64) << 48) | (offset & 0x0000_FFFF_FFFF_FFFF)
}

/// insert + lookup 基本路径：同值累积，缺失字段/值返回空切片。
#[test]
fn equality_index_insert_and_lookup() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("status", "active", make_ptr(0, 1));
    idx.insert("status", "active", make_ptr(0, 2));
    idx.insert("status", "inactive", make_ptr(0, 3));

    // Act + Assert
    assert_eq!(
        idx.lookup("status", "active"),
        &[make_ptr(0, 1), make_ptr(0, 2)]
    );
    assert_eq!(idx.lookup("status", "inactive"), &[make_ptr(0, 3)]);
    assert!(idx.lookup("status", "banned").is_empty());
    assert!(idx.lookup("ghost", "x").is_empty());
    assert_eq!(idx.total_entries(), 3);
}

/// remove_ptr 清空某字段全部记录后，该字段被移除（has_field=false）。
#[test]
fn equality_index_remove_ptr_cleans_emptied_field() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("status", "active", make_ptr(0, 1));
    idx.insert("role", "admin", make_ptr(0, 2));

    // Act
    idx.remove_ptr(make_ptr(0, 1));

    // Assert — "status" 清空后被移除，"role" 保留
    assert!(!idx.has_field("status"));
    assert!(idx.has_field("role"));
    assert_eq!(idx.total_entries(), 1);
}

/// remove_region 仅删匹配 region，保留其它 region。
#[test]
fn equality_index_remove_region_keeps_other_regions() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("status", "active", make_ptr(0, 1));
    idx.insert("status", "active", make_ptr(1, 2));
    idx.insert("status", "active", make_ptr(2, 3));

    // Act
    idx.remove_region(0);

    // Assert — 仅剩 region 1/2
    let result = idx.lookup("status", "active");
    assert_eq!(result.len(), 2);
    assert!(!result.contains(&make_ptr(0, 1)));
}

/// remove_region 清空某字段后应与 remove_ptr 一致地移除空字段。
///
/// 回归点：原 remove_region 漏掉 `self.index.retain`，导致空字段残留、has_field
/// 返回过期 true，与 remove_ptr 不一致（与 RangeIndex::remove_region 同源缺陷）。
#[test]
fn equality_index_remove_region_cleans_emptied_field_like_remove_ptr() {
    // Arrange — "status" 仅含 region 0
    let mut idx = EqualityIndex::new();
    idx.insert("status", "active", make_ptr(0, 1));
    idx.insert("status", "inactive", make_ptr(0, 2));

    // Act — 删除唯一 region 0，"status" 完全清空
    idx.remove_region(0);

    // Assert — 空字段应被移除，与 remove_ptr 一致
    assert!(
        !idx.has_field("status"),
        "清空后的字段不应再被 has_field 报告"
    );
    assert!(idx.fields().is_empty());
    assert_eq!(idx.total_entries(), 0);
    assert!(idx.lookup("status", "active").is_empty());
}

/// Default 与 new 等价：空索引。
#[test]
fn equality_index_default_equals_new() {
    let by_new = EqualityIndex::new();
    let by_default = EqualityIndex::default();

    assert_eq!(by_new.total_entries(), 0);
    assert_eq!(by_new.total_entries(), by_default.total_entries());
    assert!(by_default.fields().is_empty());
}
