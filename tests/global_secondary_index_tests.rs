//! GlobalSecondaryIndex 覆盖率驱动测试
//!
//! 测试覆盖所有公开 API 和核心逻辑路径
//! 遵循铁律 16（测试分离）和铁律 17（Rust 测试编写规范）

use pks_db::storage::secondary_index::{GlobalSecondaryIndex, RecordPtr};

/// 创建 RecordPtr 的辅助函数
fn make_record_ptr(region_id: u16, offset: u64) -> RecordPtr {
    ((region_id as u64) << 48) | (offset & 0xFFFF_FFFF_FFFF)
}

#[test]
fn global_secondary_index_creates_empty_instance() {
    // Arrange — 准备测试数据
    // Act — 执行被测行为
    let index = GlobalSecondaryIndex::new();

    // Assert — 精确断言
    assert_eq!(index.total_entries(), 0, "新创建的索引应该有 0 条记录");
    assert_eq!(index.memory_usage(), 0, "空索引的内存占用应为 0");
}

#[test]
fn global_secondary_index_default_creates_empty_instance() {
    // Arrange — 准备测试数据
    // Act — 执行被测行为
    let index = GlobalSecondaryIndex::default();

    // Assert — 精确断言
    assert_eq!(index.total_entries(), 0, "Default 实现应该创建空索引");
    assert_eq!(index.memory_usage(), 0, "Default 索引的内存占用应为 0");
}

#[test]
fn table_initialization_tracking_works() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();
    let table_name = "test_table";

    // Act — 执行被测行为
    assert!(
        !index.is_table_initialized(table_name),
        "表应该初始为未初始化状态"
    );

    index.mark_table_initialized(table_name);

    // Assert — 精确断言
    assert!(
        index.is_table_initialized(table_name),
        "表应该被标记为已初始化"
    );
}

#[test]
fn multiple_tables_can_be_tracked_independently() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();
    let table1 = "table1";
    let table2 = "table2";

    // Act — 执行被测行为
    index.mark_table_initialized(table1);

    // Assert — 精确断言
    assert!(index.is_table_initialized(table1), "table1 应该被初始化");
    assert!(
        !index.is_table_initialized(table2),
        "table2 应该保持未初始化"
    );

    index.mark_table_initialized(table2);

    assert!(
        index.is_table_initialized(table1),
        "table1 应该仍然被初始化"
    );
    assert!(index.is_table_initialized(table2), "table2 应该被初始化");
}

#[test]
fn build_from_records_populates_both_indexes() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();
    let records = vec![
        (
            "field1".to_string(),
            "value1".to_string(),
            Some(100.0),
            make_record_ptr(1, 100),
        ),
        (
            "field1".to_string(),
            "value2".to_string(),
            Some(200.0),
            make_record_ptr(1, 200),
        ),
        (
            "field2".to_string(),
            "value3".to_string(),
            None,
            make_record_ptr(2, 300),
        ),
        (
            "field2".to_string(),
            "value4".to_string(),
            Some(400.0),
            make_record_ptr(2, 400),
        ),
    ];

    // Act — 执行被测行为
    index.build_from_records(records);

    // Assert — 精确断言
    // 等值索引应该包含所有 4 条记录
    // 范围索引应该包含 3 条有数值的记录
    assert_eq!(
        index.total_entries(),
        7,
        "总条目数应该是等值索引(4) + 范围索引(3)"
    );
    assert!(index.memory_usage() > 0, "有数据的索引应该有内存占用");
}

#[test]
fn build_from_records_with_empty_iterator() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();
    let empty_records: Vec<(String, String, Option<f64>, RecordPtr)> = vec![];

    // Act — 执行被测行为
    index.build_from_records(empty_records);

    // Assert — 精确断言
    assert_eq!(index.total_entries(), 0, "空记录不应该产生索引条目");
    assert_eq!(index.memory_usage(), 0, "空索引应该无内存占用");
}

#[test]
fn build_from_records_with_only_string_values() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();
    let records = vec![
        (
            "field1".to_string(),
            "value1".to_string(),
            None,
            make_record_ptr(1, 100),
        ),
        (
            "field2".to_string(),
            "value2".to_string(),
            None,
            make_record_ptr(2, 200),
        ),
    ];

    // Act — 执行被测行为
    index.build_from_records(records);

    // Assert — 精确断言
    assert_eq!(
        index.total_entries(),
        2,
        "只有字符串值应该只产生等值索引条目"
    );
    assert!(index.memory_usage() > 0, "索引应该有内存占用");
}

#[test]
fn build_from_records_with_only_numeric_values() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();
    let records = vec![
        (
            "field1".to_string(),
            "value1".to_string(),
            Some(100.0),
            make_record_ptr(1, 100),
        ),
        (
            "field2".to_string(),
            "value2".to_string(),
            Some(200.0),
            make_record_ptr(2, 200),
        ),
    ];

    // Act — 执行被测行为
    index.build_from_records(records);

    // Assert — 精确断言
    assert_eq!(
        index.total_entries(),
        4,
        "数值记录应该同时产生等值和范围索引条目"
    );
}

#[test]
fn remove_ptr_deletes_from_both_indexes() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();
    let ptr1 = make_record_ptr(1, 100);
    let ptr2 = make_record_ptr(2, 200);

    let records = vec![
        (
            "field1".to_string(),
            "value1".to_string(),
            Some(100.0),
            ptr1,
        ),
        (
            "field1".to_string(),
            "value2".to_string(),
            Some(200.0),
            ptr2,
        ),
    ];

    index.build_from_records(records);
    let initial_count = index.total_entries();

    // Act — 执行被测行为
    index.remove_ptr(ptr1);

    // Assert — 精确断言
    assert_eq!(
        index.total_entries(),
        initial_count - 2,
        "删除 ptr1 应该从等值和范围索引各移除 1 条"
    );
}

#[test]
fn remove_ptr_with_nonexistent_pointer() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();
    let nonexistent_ptr = make_record_ptr(99, 999);

    let records = vec![(
        "field1".to_string(),
        "value1".to_string(),
        Some(100.0),
        make_record_ptr(1, 100),
    )];

    index.build_from_records(records);
    let initial_count = index.total_entries();

    // Act — 执行被测行为
    index.remove_ptr(nonexistent_ptr);

    // Assert — 精确断言
    assert_eq!(
        index.total_entries(),
        initial_count,
        "删除不存在的指针不应该改变索引状态"
    );
}

#[test]
fn remove_region_deletes_all_records_in_region() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();

    let records = vec![
        (
            "field1".to_string(),
            "value1".to_string(),
            Some(100.0),
            make_record_ptr(1, 100),
        ),
        (
            "field1".to_string(),
            "value2".to_string(),
            Some(200.0),
            make_record_ptr(1, 200),
        ),
        (
            "field2".to_string(),
            "value3".to_string(),
            None,
            make_record_ptr(2, 300),
        ),
        (
            "field1".to_string(),
            "value4".to_string(),
            Some(400.0),
            make_record_ptr(2, 400),
        ),
        (
            "field3".to_string(),
            "value5".to_string(),
            Some(500.0),
            make_record_ptr(1, 500),
        ),
    ];

    index.build_from_records(records);
    let initial_count = index.total_entries();

    // Act — 执行被测行为
    index.remove_region(1);

    // Assert — 精确断言
    // region 1 有 3 条记录，全部有数值 → 删除 3 等值 + 3 范围 = 6 条
    assert_eq!(
        index.total_entries(),
        initial_count - 6,
        "删除 region 1 应该移除该区域的所有记录"
    );
}

#[test]
fn remove_region_with_nonexistent_region() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();

    let records = vec![(
        "field1".to_string(),
        "value1".to_string(),
        Some(100.0),
        make_record_ptr(1, 100),
    )];

    index.build_from_records(records);
    let initial_count = index.total_entries();

    // Act — 执行被测行为
    index.remove_region(99);

    // Assert — 精确断言
    assert_eq!(
        index.total_entries(),
        initial_count,
        "删除不存在的区域不应该改变索引状态"
    );
}

#[test]
fn remove_region_with_multiple_regions() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();

    let records = vec![
        (
            "field1".to_string(),
            "value1".to_string(),
            Some(100.0),
            make_record_ptr(1, 100),
        ),
        (
            "field2".to_string(),
            "value2".to_string(),
            Some(200.0),
            make_record_ptr(2, 200),
        ),
        (
            "field3".to_string(),
            "value3".to_string(),
            Some(300.0),
            make_record_ptr(3, 300),
        ),
        (
            "field1".to_string(),
            "value4".to_string(),
            Some(400.0),
            make_record_ptr(1, 400),
        ),
    ];

    index.build_from_records(records);

    // Act — 执行被测行为
    index.remove_region(2);

    // Assert — 精确断言
    // 删除 region 2 后，应该只剩 region 1 和 3 的记录
    // region 1: 2 条记录，都有数值，产生 4 条索引
    // region 3: 1 条记录，有数值，产生 2 条索引
    assert_eq!(
        index.total_entries(),
        6,
        "删除 region 2 后应该有 6 条索引条目"
    );
}

#[test]
fn memory_usage_calculation_is_consistent() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();

    let records = vec![
        (
            "field1".to_string(),
            "value1".to_string(),
            Some(100.0),
            make_record_ptr(1, 100),
        ),
        (
            "field2".to_string(),
            "value2".to_string(),
            None,
            make_record_ptr(2, 200),
        ),
        (
            "field3".to_string(),
            "value3".to_string(),
            Some(300.0),
            make_record_ptr(3, 300),
        ),
    ];

    // Act — 执行被测行为
    index.build_from_records(records.clone());

    let first_memory = index.memory_usage();

    // 添加更多记录
    let additional_records = vec![
        (
            "field1".to_string(),
            "value4".to_string(),
            Some(400.0),
            make_record_ptr(4, 400),
        ),
        (
            "field2".to_string(),
            "value5".to_string(),
            Some(500.0),
            make_record_ptr(5, 500),
        ),
    ];
    index.build_from_records(additional_records);

    let second_memory = index.memory_usage();

    // Assert — 精确断言
    assert!(second_memory > first_memory, "添加更多记录应该增加内存占用");
    assert!(first_memory > 0, "有数据的索引应该有内存占用");
}

#[test]
fn total_entries_includes_both_indexes() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();

    let records = vec![
        (
            "field1".to_string(),
            "value1".to_string(),
            Some(100.0),
            make_record_ptr(1, 100),
        ),
        (
            "field1".to_string(),
            "value2".to_string(),
            None,
            make_record_ptr(2, 200),
        ),
        (
            "field2".to_string(),
            "value3".to_string(),
            Some(300.0),
            make_record_ptr(3, 300),
        ),
    ];

    // Act — 执行被测行为
    index.build_from_records(records);

    // Assert — 精确断言
    // 3 条记录产生等值索引条目
    // 2 条有数值的记录额外产生范围索引条目
    assert_eq!(index.total_entries(), 5, "总条目数应该包括等值和范围索引");
}

#[test]
fn consecutive_remove_operations_work_correctly() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();

    let records = vec![
        (
            "field1".to_string(),
            "value1".to_string(),
            Some(100.0),
            make_record_ptr(1, 100),
        ),
        (
            "field2".to_string(),
            "value2".to_string(),
            Some(200.0),
            make_record_ptr(2, 200),
        ),
        (
            "field3".to_string(),
            "value3".to_string(),
            Some(300.0),
            make_record_ptr(3, 300),
        ),
    ];

    index.build_from_records(records);

    // Act — 执行被测行为
    index.remove_ptr(make_record_ptr(1, 100));
    let count_after_first = index.total_entries();

    index.remove_ptr(make_record_ptr(2, 200));
    let count_after_second = index.total_entries();

    index.remove_ptr(make_record_ptr(3, 300));
    let count_after_third = index.total_entries();

    // Assert — 精确断言
    assert!(
        count_after_first > count_after_second,
        "连续删除应该逐步减少条目数"
    );
    assert!(
        count_after_second > count_after_third,
        "连续删除应该逐步减少条目数"
    );
    assert_eq!(count_after_third, 0, "删除所有记录后应该为空");
}

#[test]
fn table_initialization_survives_index_operations() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();
    let table_name = "test_table";

    index.mark_table_initialized(table_name);

    let records = vec![(
        "field1".to_string(),
        "value1".to_string(),
        Some(100.0),
        make_record_ptr(1, 100),
    )];

    // Act — 执行被测行为
    index.build_from_records(records);
    index.remove_region(1);

    // Assert — 精确断言
    assert!(
        index.is_table_initialized(table_name),
        "索引操作不应该影响表初始化状态"
    );
}

#[test]
fn duplicate_records_are_handled_correctly() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();
    let ptr = make_record_ptr(1, 100);

    let records = vec![
        ("field1".to_string(), "value1".to_string(), Some(100.0), ptr),
        ("field1".to_string(), "value1".to_string(), Some(100.0), ptr), // 完全相同的记录
    ];

    // Act — 执行被测行为
    index.build_from_records(records);

    // Assert — 精确断言
    // 重复的记录会在索引中产生多个条目（这是底层索引的行为）
    assert_eq!(index.total_entries(), 4, "重复记录应该被单独索引");
}

#[test]
fn build_from_records_with_special_characters() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();

    let records = vec![
        (
            "field:with:colons".to_string(),
            "value:with:special:chars".to_string(),
            Some(100.5),
            make_record_ptr(1, 100),
        ),
        (
            "field\twith\ttabs".to_string(),
            "value\nwith\nnewlines".to_string(),
            None,
            make_record_ptr(2, 200),
        ),
        (
            "field_with_unicode_🎉".to_string(),
            "value_with_unicode_🚀".to_string(),
            Some(300.3),
            make_record_ptr(3, 300),
        ),
    ];

    // Act — 执行被测行为
    index.build_from_records(records);

    // Assert — 精确断言
    assert_eq!(index.total_entries(), 5, "特殊字符应该被正确处理");
}

#[test]
fn extreme_values_in_numeric_index() {
    // Arrange — 准备测试数据
    let mut index = GlobalSecondaryIndex::new();

    let records = vec![
        (
            "field1".to_string(),
            "min".to_string(),
            Some(f64::MIN),
            make_record_ptr(1, 100),
        ),
        (
            "field2".to_string(),
            "max".to_string(),
            Some(f64::MAX),
            make_record_ptr(2, 200),
        ),
        (
            "field3".to_string(),
            "nan".to_string(),
            Some(f64::NAN),
            make_record_ptr(3, 300),
        ),
        (
            "field4".to_string(),
            "inf".to_string(),
            Some(f64::INFINITY),
            make_record_ptr(4, 400),
        ),
        (
            "field5".to_string(),
            "neg_inf".to_string(),
            Some(f64::NEG_INFINITY),
            make_record_ptr(5, 500),
        ),
    ];

    // Act — 执行被测行为
    index.build_from_records(records);

    // Assert — 精确断言
    // 所有数值都应该被正确索引，包括极端值
    assert_eq!(index.total_entries(), 10, "极端数值应该被正确索引");
}
