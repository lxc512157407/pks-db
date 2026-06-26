//! GlobalSecondaryIndex 不变量测试（proptest）
//!
//! 测试核心不变量和边界条件
//! 遵循铁律 17（Rust 测试编写规范）的 proptest 要求

use pks_db::storage::secondary_index::{GlobalSecondaryIndex, RecordPtr};
use proptest::prelude::*;

/// 创建 RecordPtr 的辅助函数
fn make_record_ptr(region_id: u16, offset: u64) -> RecordPtr {
    ((region_id as u64) << 48) | (offset & 0xFFFF_FFFF_FFFF)
}

/// 生成测试记录的策略
fn record_strategy() -> impl Strategy<Value = (String, String, Option<f64>, RecordPtr)> {
    (
        "[a-z]{1,10}",                           // field name
        "[a-z0-9]{1,20}",                        // string value
        proptest::option::of(-1e10f64..1e10f64), // numeric value
        (0u16..100u16, 0u64..10000u64),          // record ptr (region, offset)
    )
        .prop_map(|(field, str_val, num_val, (region, offset))| {
            (field, str_val, num_val, make_record_ptr(region, offset))
        })
}

/// 生成记录集合的策略
fn records_strategy() -> impl Strategy<Value = Vec<(String, String, Option<f64>, RecordPtr)>> {
    proptest::collection::vec(record_strategy(), 0..100)
}

proptest! {
    /// 不变量：空索引的总条目数为 0
    #[test]
    fn prop_empty_index_has_zero_entries(
        records in records_strategy()
    ) {
        let mut index = GlobalSecondaryIndex::new();

        // 先添加再删除所有记录，应该回到空状态
        index.build_from_records(records.clone());

        for (_, _, _, ptr) in &records {
            index.remove_ptr(*ptr);
        }

        prop_assert_eq!(index.total_entries(), 0, "删除所有记录后索引应该为空");
    }

    /// 不变量：删除后总条目数不会增加
    #[test]
    fn prop_remove_never_increases_total_entries(
        records in records_strategy(),
        remove_indices in proptest::collection::vec(0usize..100usize, 0..50)
    ) {
        let mut index = GlobalSecondaryIndex::new();

        // 添加记录
        index.build_from_records(records.clone());
        let before_removal = index.total_entries();

        // 删除一些记录（可能会重复删除同一个）
        for &idx in &remove_indices {
            if idx < records.len() {
                let ptr = records[idx].3;
                index.remove_ptr(ptr);
            }
        }

        let after_removal = index.total_entries();
        prop_assert!(after_removal <= before_removal, "删除操作不应该增加总条目数");
    }

    /// 不变量：删除整个 region 后，该 region 的记录应该消失
    #[test]
    fn prop_remove_region_clears_all_region_records(
        records in records_strategy(),
        region_to_remove in 0u16..100u16
    ) {
        let mut index = GlobalSecondaryIndex::new();

        // 只添加属于特定 region 的记录
        let region_records: Vec<_> = records.iter()
            .filter(|(_, _, _, ptr)| (*ptr >> 48) as u16 == region_to_remove)
            .cloned()
            .collect();

        index.build_from_records(region_records.clone());
        let before_removal = index.total_entries();

        // 删除整个 region
        index.remove_region(region_to_remove);
        let after_removal = index.total_entries();

        prop_assert_eq!(after_removal, 0, "删除整个 region 后应该没有剩余记录");
        prop_assert!(before_removal >= after_removal, "删除 region 不应该增加条目数");
    }

    /// 不变量：内存占用与总条目数正相关
    #[test]
    fn prop_memory_usage_correlates_with_entries(
        records1 in records_strategy(),
        records2 in records_strategy()
    ) {
        let mut index = GlobalSecondaryIndex::new();

        index.build_from_records(records1);
        let memory1 = index.memory_usage();
        let entries1 = index.total_entries();

        index.build_from_records(records2);
        let memory2 = index.memory_usage();
        let entries2 = index.total_entries();

        if entries2 > entries1 {
            prop_assert!(memory2 >= memory1, "更多条目不应该减少内存占用");
        }
    }

    /// 不变量：重复添加相同记录应该增加索引大小
    #[test]
    fn prop_duplicate_records_increase_index_size(
        field in "[a-z]{1,10}",
        value in "[a-z0-9]{1,20}",
        num_val in proptest::option::of(-1e10f64..1e10f64),
        ptr in (0u16..100u16, 0u64..10000u64),
        count in 1usize..10usize
    ) {
        let mut index = GlobalSecondaryIndex::new();
        let record_ptr = make_record_ptr(ptr.0, ptr.1);

        let record = (field.clone(), value.clone(), num_val, record_ptr);

        // 重复添加相同记录多次
        for _ in 0..count {
            index.build_from_records(vec![record.clone()]);
        }

        let total_entries = index.total_entries();

        // 每次添加都会增加索引条目（等值索引 + 可选的范围索引）
        let expected_multiplier = if num_val.is_some() { 2 } else { 1 };
        prop_assert_eq!(total_entries, count as usize * expected_multiplier,
                       "重复添加相同记录应该线性增加索引大小");
    }

    /// 不变量：表初始化状态独立于索引内容
    #[test]
    fn prop_table_init_independent_of_index_content(
        table_name in "[a-z]{1,10}",
        records in records_strategy()
    ) {
        let mut index = GlobalSecondaryIndex::new();

        // 先标记表初始化
        index.mark_table_initialized(&table_name);
        prop_assert!(index.is_table_initialized(&table_name));

        // 添加记录
        index.build_from_records(records.clone());
        prop_assert!(index.is_table_initialized(&table_name));

        // 删除记录
        for (_, _, _, ptr) in &records {
            index.remove_ptr(*ptr);
        }
        prop_assert!(index.is_table_initialized(&table_name));
    }

    /// 不变量：删除不存在的记录不影响索引状态
    #[test]
    fn prop_removing_nonexistent_records_noop(
        records in records_strategy(),
        nonexistent_ptrs in proptest::collection::vec((100u16..200u16, 0u64..10000u64), 0..20)
    ) {
        let mut index = GlobalSecondaryIndex::new();

        index.build_from_records(records.clone());
        let before = index.total_entries();

        // 删除不存在的记录
        for (region, offset) in nonexistent_ptrs {
            let ptr = make_record_ptr(region, offset);
            index.remove_ptr(ptr);
        }

        let after = index.total_entries();
        prop_assert_eq!(before, after, "删除不存在的记录不应该改变索引状态");
    }

    /// 不变量：删除不存在的 region 不影响索引状态
    #[test]
    fn prop_removing_nonexistent_region_noop(
        records in records_strategy(),
        nonexistent_region in 100u16..200u16
    ) {
        let mut index = GlobalSecondaryIndex::new();

        index.build_from_records(records.clone());
        let before = index.total_entries();

        // 删除不存在的 region
        index.remove_region(nonexistent_region);

        let after = index.total_entries();
        prop_assert_eq!(before, after, "删除不存在的 region 不应该改变索引状态");
    }

    /// 不变量：多个表的初始化状态互不影响
    #[test]
    fn prop_multiple_tables_independent(
        table_names in proptest::collection::vec("[a-z]{1,10}", 1..10)
    ) {
        let mut index = GlobalSecondaryIndex::new();

        // 随机标记一些表为初始化
        for name in &table_names {
            if name.len() % 2 == 0 {  // 简单的随机选择
                index.mark_table_initialized(name);
            }
        }

        // 验证每个表的状态
        for name in &table_names {
            let expected = name.len() % 2 == 0;
            prop_assert_eq!(index.is_table_initialized(name), expected,
                           "表初始化状态应该与标记一致");
        }
    }

    /// 不变量：总条目数 = 等值索引条目 + 范围索引条目
    #[test]
    fn prop_total_entries_equals_sum_of_sub_indexes(
        records in records_strategy()
    ) {
        // 由于 GlobalSecondaryIndex 不暴露子索引，我们只能通过间接方式验证
        let mut index = GlobalSecondaryIndex::new();

        index.build_from_records(records.clone());

        // 计算预期的总条目数
        let expected_entries: usize = records.iter()
            .map(|(_, _, num_val, _)| {
                // 每条记录至少产生一个等值索引条目
                // 如果有数值，还产生一个范围索引条目
                1 + if num_val.is_some() { 1 } else { 0 }
            })
            .sum();

        prop_assert_eq!(index.total_entries(), expected_entries,
                       "总条目数应该等于等值和范围索引条目之和");
    }

    /// 不变量：连续删除同一个记录不会出错
    #[test]
    fn prop_repeated_remove_same_record_safe(
        field in "[a-z]{1,10}",
        value in "[a-z0-9]{1,20}",
        num_val in proptest::option::of(-1e10f64..1e10f64),
        ptr in (0u16..100u16, 0u64..10000u64),
        removal_count in 1usize..20usize
    ) {
        let mut index = GlobalSecondaryIndex::new();
        let record_ptr = make_record_ptr(ptr.0, ptr.1);

        let record = (field, value, num_val, record_ptr);
        index.build_from_records(vec![record]);

        let _initial_count = index.total_entries();

        // 连续删除同一个记录多次
        for _ in 0..removal_count {
            index.remove_ptr(record_ptr);
        }

        // 最终应该为空（第一次删除就清空了）
        prop_assert_eq!(index.total_entries(), 0,
                       "第一次删除后索引应该为空，后续删除应该无效果");
    }

    /// 不变量：region 边界值测试
    #[test]
    fn prop_region_boundary_values(
        records in records_strategy(),
        region in 0u16..=u16::MAX
    ) {
        let mut index = GlobalSecondaryIndex::new();

        // 只创建指定 region 的记录
        let region_records: Vec<_> = records.iter()
            .map(|(f, v, n, _)| (f.clone(), v.clone(), *n, make_record_ptr(region, 123)))
            .collect();

        index.build_from_records(region_records);
        let _before = index.total_entries();

        // 删除该 region
        index.remove_region(region);
        let after = index.total_entries();

        prop_assert_eq!(after, 0, "删除边界 region 值应该正确工作");
    }

    /// 不变量：空记录迭代器不改变索引状态
    #[test]
    fn prop_empty_iterator_noop(
        mut index in proptest::strategy::Just(GlobalSecondaryIndex::new())
    ) {
        let before = index.total_entries();
        let before_memory = index.memory_usage();

        index.build_from_records(vec![]);

        prop_assert_eq!(index.total_entries(), before, "空迭代器不应该改变条目数");
        prop_assert_eq!(index.memory_usage(), before_memory, "空迭代器不应该改变内存占用");
    }

    /// 不变量：数值精度不影响索引行为
    #[test]
    fn prop_numeric_precision(
        field in "[a-z]{1,10}",
        base_value in -1e6f64..1e6f64,
        offset in 0.0f64..1e-6f64
    ) {
        let mut index = GlobalSecondaryIndex::new();

        let value1 = base_value;
        let value2 = base_value + offset;

        let records = vec![
            (field.clone(), "val1".to_string(), Some(value1), make_record_ptr(1, 100)),
            (field.clone(), "val2".to_string(), Some(value2), make_record_ptr(2, 200)),
        ];

        index.build_from_records(records);

        // 两个接近的数值应该都能被正确索引
        prop_assert_eq!(index.total_entries(), 4, "接近的数值应该都能被正确索引");
    }
}
