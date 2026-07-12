//! secondary_index::equality 分支补充覆盖率测试
//!
//! 补充 `secondary_index_equality_tests.rs`（5 测试，主干路径）未覆盖的分支：
//! - insert 已存在 field/value 的 or_default 追加路径
//! - remove_ptr 不匹配无操作 / 部分清空保留 field / 跨 field 清理
//! - remove_region 不存在无操作 / 部分清空保留 field / u16::MAX 边界
//! - 元信息方法精确性（fields 多字段 / total_entries 跨字段累加）
//! - Clone 深拷贝独立性 + Debug 格式 + 重复 ptr 行为 + 空字符串键
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言 + 命名规范）。

use pks_db::storage::secondary_index::{EqualityIndex, RecordPtr};

/// 构造 `(region_id << 48) | offset` 记录指针，与生产编码一致。
fn make_ptr(region_id: u16, offset: u64) -> RecordPtr {
    ((region_id as u64) << 48) | (offset & 0x0000_FFFF_FFFF_FFFF)
}

/// insert 对已存在 field + 已存在 value 追加，vec 单调递增（push 语义）。
#[test]
fn equality_insert_appends_to_existing_field_value() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("f", "v", make_ptr(0, 1));

    // Act — 同 field 同 value 再次 insert
    idx.insert("f", "v", make_ptr(0, 2));
    idx.insert("f", "v", make_ptr(0, 3));

    // Assert — 追加而非替换
    assert_eq!(
        idx.lookup("f", "v"),
        &[make_ptr(0, 1), make_ptr(0, 2), make_ptr(0, 3)]
    );
    assert_eq!(idx.total_entries(), 3);
}

/// insert 对已存在 field 下的新 value 创建新 vec（or_default 路径）。
#[test]
fn equality_insert_creates_new_value_under_existing_field() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("f", "v1", make_ptr(0, 1));

    // Act — 同 field 新 value
    idx.insert("f", "v2", make_ptr(0, 2));

    // Assert — 两 value 各自独立
    assert_eq!(idx.lookup("f", "v1"), &[make_ptr(0, 1)]);
    assert_eq!(idx.lookup("f", "v2"), &[make_ptr(0, 2)]);
    assert_eq!(idx.total_entries(), 2);
}

/// remove_ptr 对未插入的 ptr 是无操作。
#[test]
fn equality_remove_ptr_nonexistent_is_noop() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("f", "v", make_ptr(0, 1));

    // Act — 删除未插入的 ptr
    idx.remove_ptr(make_ptr(0, 999));

    // Assert — 数据不变
    assert_eq!(idx.lookup("f", "v"), &[make_ptr(0, 1)]);
    assert_eq!(idx.total_entries(), 1);
    assert!(idx.has_field("f"));
}

/// remove_ptr 清空某 value 后，若 field 仍有其他 value，field 被保留。
#[test]
fn equality_remove_ptr_keeps_field_when_other_values_remain() {
    // Arrange — field "f" 下有 v1/v2 两个 value
    let mut idx = EqualityIndex::new();
    idx.insert("f", "v1", make_ptr(0, 1));
    idx.insert("f", "v2", make_ptr(0, 2));

    // Act — 仅删除 v1 的 ptr
    idx.remove_ptr(make_ptr(0, 1));

    // Assert — v1 清空移除，v2 保留，field "f" 保留
    assert!(idx.lookup("f", "v1").is_empty());
    assert_eq!(idx.lookup("f", "v2"), &[make_ptr(0, 2)]);
    assert!(idx.has_field("f"));
    assert_eq!(idx.total_entries(), 1);
}

/// remove_ptr 跨 field 清理：同一 ptr 在多 field 出现时全部删除。
#[test]
fn equality_remove_ptr_across_multiple_fields() {
    // Arrange — 同一 ptr 在两个字段下
    let mut idx = EqualityIndex::new();
    idx.insert("f1", "v", make_ptr(0, 1));
    idx.insert("f2", "v", make_ptr(0, 1));

    // Act
    idx.remove_ptr(make_ptr(0, 1));

    // Assert — 两字段均清空移除
    assert!(!idx.has_field("f1"));
    assert!(!idx.has_field("f2"));
    assert_eq!(idx.total_entries(), 0);
}

/// remove_region 对不存在的 region 是无操作。
#[test]
fn equality_remove_region_nonexistent_is_noop() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("f", "v", make_ptr(0, 1));

    // Act — 删除不存在的 region
    idx.remove_region(99);

    // Assert — 数据不变
    assert_eq!(idx.lookup("f", "v"), &[make_ptr(0, 1)]);
    assert_eq!(idx.total_entries(), 1);
}

/// remove_region 部分清空：某 value 仅剩其他 region 的 ptr，field 保留。
#[test]
fn equality_remove_region_partial_cleanup_keeps_field() {
    // Arrange — status→active 跨 region 0/1，status→inactive 仅 region 0
    let mut idx = EqualityIndex::new();
    idx.insert("status", "active", make_ptr(0, 1));
    idx.insert("status", "active", make_ptr(1, 2));
    idx.insert("status", "inactive", make_ptr(0, 3));

    // Act — 删除 region 0
    idx.remove_region(0);

    // Assert — active 保留 region 1 的 ptr；inactive 清空；field 保留
    assert_eq!(idx.lookup("status", "active"), &[make_ptr(1, 2)]);
    assert!(idx.lookup("status", "inactive").is_empty());
    assert!(idx.has_field("status"));
    assert_eq!(idx.total_entries(), 1);
}

/// remove_region 在 u16::MAX 边界正确匹配高位编码。
#[test]
fn equality_remove_region_max_u16_boundary() {
    // Arrange — region u16::MAX
    let mut idx = EqualityIndex::new();
    let max_region = u16::MAX;
    idx.insert("f", "v", make_ptr(max_region, 1));
    idx.insert("f", "v", make_ptr(0, 2));

    // Act
    idx.remove_region(max_region);

    // Assert — 仅删 region MAX，保留 region 0
    let result = idx.lookup("f", "v");
    assert_eq!(result, &[make_ptr(0, 2)]);
    assert!(!result.contains(&make_ptr(max_region, 1)));
}

/// fields 返回所有已索引字段名（精确集合比较）。
#[test]
fn equality_fields_returns_all_indexed_field_names() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("alpha", "x", make_ptr(0, 1));
    idx.insert("beta", "y", make_ptr(0, 2));
    idx.insert("gamma", "z", make_ptr(0, 3));

    // Act
    let mut names = idx.fields();
    names.sort_unstable();

    // Assert
    assert_eq!(names, vec!["alpha", "beta", "gamma"]);
}

/// total_entries 跨多 field 多 value 精确累加。
#[test]
fn equality_total_entries_sums_across_fields_and_values() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("f1", "a", make_ptr(0, 1));
    idx.insert("f1", "a", make_ptr(0, 2));
    idx.insert("f1", "b", make_ptr(0, 3));
    idx.insert("f2", "c", make_ptr(0, 4));
    idx.insert("f3", "d", make_ptr(0, 5));

    // Act + Assert — 5 条记录
    assert_eq!(idx.total_entries(), 5);
}

/// lookup 多次调用返回一致切片（无副作用、幂等）。
#[test]
fn equality_lookup_is_idempotent() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("f", "v", make_ptr(0, 1));
    idx.insert("f", "v", make_ptr(0, 2));

    // Act + Assert — 两次 lookup 完全一致
    let first = idx.lookup("f", "v");
    let second = idx.lookup("f", "v");
    assert_eq!(first.len(), 2);
    assert_eq!(first, second);
}

/// Clone 产生独立深拷贝：修改 clone 不影响原实例。
#[test]
fn equality_clone_is_independent_deep_copy() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("f", "v", make_ptr(0, 1));

    // Act — clone 后修改 clone
    let mut cloned = idx.clone();
    cloned.insert("f", "v", make_ptr(0, 2));
    cloned.insert("other", "x", make_ptr(0, 3));

    // Assert — 原实例不受影响
    assert_eq!(idx.lookup("f", "v"), &[make_ptr(0, 1)]);
    assert_eq!(idx.total_entries(), 1);
    assert!(!idx.has_field("other"));
    // clone 自身数据正确
    assert_eq!(cloned.lookup("f", "v"), &[make_ptr(0, 1), make_ptr(0, 2)]);
    assert_eq!(cloned.total_entries(), 3);
}

/// Debug derive 不 panic 且输出包含类型名。
#[test]
fn equality_debug_format_contains_type_name() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("f", "v", make_ptr(0, 1));

    // Act
    let s = format!("{:?}", idx);

    // Assert
    assert!(
        s.contains("EqualityIndex"),
        "Debug 输出应包含类型名，实际: {}",
        s
    );
}

/// insert 重复 ptr 不去重（行为锁定：push 语义），remove_ptr 一次删除全部匹配。
#[test]
fn equality_insert_duplicate_ptr_then_remove_all_at_once() {
    // Arrange
    let mut idx = EqualityIndex::new();
    let ptr = make_ptr(0, 42);

    // Act — 同一 ptr 插入两次
    idx.insert("f", "v", ptr);
    idx.insert("f", "v", ptr);

    // Assert — vec 含两个相同 ptr
    assert_eq!(idx.lookup("f", "v"), &[ptr, ptr]);
    assert_eq!(idx.total_entries(), 2);

    // Act — remove_ptr 一次删除全部匹配（retain 语义）
    idx.remove_ptr(ptr);
    assert!(idx.lookup("f", "v").is_empty());
    assert_eq!(idx.total_entries(), 0);
}

/// offset 超过 48 位时被掩码截断，region 解码保持一致。
#[test]
fn equality_high_offset_masked_to_48_bits() {
    // Arrange — offset 全 1（超过 48 位），region 0
    let over_offset: u64 = 0xFFFF_FFFF_FFFF_FFFF;
    let ptr = make_ptr(0, over_offset);

    // Act — 用掩码后 ptr 插入并查询
    let mut idx = EqualityIndex::new();
    idx.insert("f", "v", ptr);

    // Assert — 掩码后的 ptr 一致，lookup 命中
    assert_eq!(idx.lookup("f", "v"), &[ptr]);
    assert_eq!(ptr & 0x0000_FFFF_FFFF_FFFF, 0x0000_FFFF_FFFF_FFFF);
    assert_eq!((ptr >> 48) as u16, 0);
}

/// 空字符串 field/value 作为合法键。
#[test]
fn equality_empty_string_field_and_value() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("", "", make_ptr(0, 1));

    // Act + Assert
    assert_eq!(idx.lookup("", ""), &[make_ptr(0, 1)]);
    assert!(idx.has_field(""));
    assert_eq!(idx.fields(), vec![""]);
    assert_eq!(idx.total_entries(), 1);
}

/// 综合场景：多 field 多 region 交错，remove_region 后状态精确。
#[test]
fn equality_complex_multi_field_multi_region_remove_region() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("name", "alice", make_ptr(0, 10));
    idx.insert("name", "alice", make_ptr(1, 20));
    idx.insert("name", "bob", make_ptr(2, 30));
    idx.insert("city", "bj", make_ptr(0, 40));
    assert_eq!(idx.total_entries(), 4);

    // Act — 删除 region 0
    idx.remove_region(0);

    // Assert — name 保留（alice region1 / bob region2），city 完全清空移除
    assert_eq!(idx.lookup("name", "alice"), &[make_ptr(1, 20)]);
    assert_eq!(idx.lookup("name", "bob"), &[make_ptr(2, 30)]);
    assert!(idx.lookup("city", "bj").is_empty());
    assert!(!idx.has_field("city"));
    assert!(idx.has_field("name"));
    assert_eq!(idx.total_entries(), 2);
}
