//! GlobalSecondaryIndex derive trait 与边界补充覆盖率测试
//!
//! 补充 `global_secondary_index_tests.rs`（20 AAA）与
//! `global_secondary_index_invariant_tests.rs`（15 proptest）未覆盖的点：
//! - Clone derive 深拷贝独立性
//! - Debug derive 格式输出含类型名
//! - mark_table_initialized 重复标记幂等
//! - 公共字段 equality/range 直接访问与子索引联动
//! - 多次 build_from_records 累积语义
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::storage::secondary_index::{GlobalSecondaryIndex, RecordPtr};

/// 构造 `(region_id << 48) | offset` 记录指针，与生产编码一致。
fn make_ptr(region_id: u16, offset: u64) -> RecordPtr {
    ((region_id as u64) << 48) | (offset & 0x0000_FFFF_FFFF_FFFF)
}

/// Clone 产生独立深拷贝：修改 clone 不影响原实例，子索引状态隔离。
#[test]
fn global_clone_is_independent_deep_copy() {
    // Arrange
    let mut idx = GlobalSecondaryIndex::new();
    idx.build_from_records(vec![(
        "f".to_string(),
        "v".to_string(),
        Some(1.0),
        make_ptr(0, 1),
    )]);
    let before = idx.total_entries();

    // Act — clone 后对 clone 追加数据
    let mut cloned = idx.clone();
    cloned.build_from_records(vec![(
        "g".to_string(),
        "w".to_string(),
        Some(2.0),
        make_ptr(1, 2),
    )]);

    // Assert — 原实例不受影响
    assert_eq!(idx.total_entries(), before, "原实例条目数不应改变");
    assert_eq!(
        cloned.total_entries(),
        before + 2,
        "clone 追加 1 条带数值记录应增加 2 条（等值+范围）"
    );
}

/// Debug derive 不 panic 且输出包含类型名。
#[test]
fn global_debug_format_contains_type_name() {
    // Arrange
    let mut idx = GlobalSecondaryIndex::new();
    idx.build_from_records(vec![(
        "f".to_string(),
        "v".to_string(),
        None,
        make_ptr(0, 1),
    )]);

    // Act
    let s = format!("{:?}", idx);

    // Assert
    assert!(
        s.contains("GlobalSecondaryIndex"),
        "Debug 输出应包含类型名，实际: {}",
        s
    );
}

/// mark_table_initialized 重复标记同一表是幂等的（HashSet 语义）。
#[test]
fn global_mark_table_initialized_is_idempotent() {
    // Arrange
    let mut idx = GlobalSecondaryIndex::new();
    idx.mark_table_initialized("t");

    // Act — 重复标记多次
    idx.mark_table_initialized("t");
    idx.mark_table_initialized("t");

    // Assert — 仍为已初始化，且不影响其他表
    assert!(idx.is_table_initialized("t"));
    assert!(!idx.is_table_initialized("other"));
}

/// 公共字段 equality/range 可直接访问，且与 build_from_records 联动。
#[test]
fn global_public_fields_accessible_and_linked_to_build() {
    // Arrange — 仅字符串值（不进 range）
    let mut idx = GlobalSecondaryIndex::new();
    idx.build_from_records(vec![
        ("f1".to_string(), "v1".to_string(), None, make_ptr(0, 1)),
        ("f1".to_string(), "v2".to_string(), None, make_ptr(0, 2)),
    ]);

    // Act + Assert — equality 字段可访问且含数据
    assert!(idx.equality.has_field("f1"));
    assert_eq!(idx.equality.lookup("f1", "v1"), &[make_ptr(0, 1)]);
    assert_eq!(idx.equality.lookup("f1", "v2"), &[make_ptr(0, 2)]);
    // range 字段可访问且为空（无数值记录）
    assert_eq!(idx.range.total_entries(), 0);
}

/// 公共字段 range 与数值记录联动。
#[test]
fn global_range_field_linked_to_numeric_records() {
    // Arrange — 带数值记录
    let mut idx = GlobalSecondaryIndex::new();
    idx.build_from_records(vec![(
        "price".to_string(),
        "label".to_string(),
        Some(99.5),
        make_ptr(0, 1),
    )]);

    // Act + Assert — range 含数据
    assert!(idx.range.total_entries() > 0, "数值记录应进入 range 索引");
    assert_eq!(idx.equality.total_entries(), 1);
}

/// 多次 build_from_records 累积，不重置已有索引。
#[test]
fn global_build_from_records_accumulates_across_calls() {
    // Arrange
    let mut idx = GlobalSecondaryIndex::new();
    idx.build_from_records(vec![(
        "f1".to_string(),
        "v1".to_string(),
        Some(1.0),
        make_ptr(0, 1),
    )]);
    let first = idx.total_entries();

    // Act — 第二次 build 不同记录
    idx.build_from_records(vec![(
        "f2".to_string(),
        "v2".to_string(),
        Some(2.0),
        make_ptr(1, 2),
    )]);

    // Assert — 累积而非重置
    assert_eq!(idx.total_entries(), first + 2, "第二次 build 应累加");
    assert!(idx.equality.has_field("f1"));
    assert!(idx.equality.has_field("f2"));
}

/// memory_usage 精确公式：total_entries * (8 + 32)。
#[test]
fn global_memory_usage_exact_formula() {
    // Arrange — 2 条记录，1 条带数值
    let mut idx = GlobalSecondaryIndex::new();
    idx.build_from_records(vec![
        ("f1".to_string(), "v1".to_string(), None, make_ptr(0, 1)),
        (
            "f2".to_string(),
            "v2".to_string(),
            Some(1.0),
            make_ptr(0, 2),
        ),
    ]);

    // total_entries = 2 (equality) + 1 (range) = 3
    let total = idx.total_entries();
    assert_eq!(total, 3);

    // Act + Assert — 公式 total * 40
    assert_eq!(idx.memory_usage(), total * (8 + 32));
}

/// remove_region 后表初始化状态保留（initialized_tables 独立于索引数据）。
#[test]
fn global_remove_region_preserves_table_init_state() {
    // Arrange
    let mut idx = GlobalSecondaryIndex::new();
    idx.mark_table_initialized("t1");
    idx.build_from_records(vec![(
        "f".to_string(),
        "v".to_string(),
        Some(1.0),
        make_ptr(0, 1),
    )]);

    // Act — 删除 region 0 清空所有索引数据
    idx.remove_region(0);

    // Assert — 表初始化状态不受影响
    assert!(
        idx.is_table_initialized("t1"),
        "索引数据删除不应影响表初始化状态"
    );
    assert_eq!(idx.total_entries(), 0);
}
