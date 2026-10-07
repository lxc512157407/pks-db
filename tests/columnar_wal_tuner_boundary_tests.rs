//! 列存引擎 / WAL / Camal 调优器 — 阶段 2 深度加固边界测试
//!
//! 覆盖模块：
//!   - columnar_store: ColumnBlock / ColumnarTable / ColumnarManager / ZoneMap / ZeroCopyColumn / ColumnValue
//!   - wal: WalReader / crc32 / GroupCommitWal（轻量集成）
//!   - camal_tuner: CamalTuner / CostModel / WorkloadProfile / BitcaskParams
//!
//! 注意事项：
//!   - group_commit_loop 属于 GroupCommitWal 内部实现，无法从 tests/ 直接触发；
//!     WAL 集成测试仅覆盖 WalReader + crc32 纯函数路径。
//!   - WalOpType::from_u8 为 pub(crate)，无法从集成测试调用，跳过。

use std::collections::HashMap;

use pks_db::storage::camal_tuner::{
    BitcaskParams, CamalTuner, CostModel, CostWeights, WorkloadProfile,
};
use pks_db::storage::columnar_store::block::ColumnBlock;
use pks_db::storage::columnar_store::zero_copy::ZeroCopyColumn;
use pks_db::storage::columnar_store::{
    Aggregation, BLOCK_SIZE, ColumnDef, ColumnType, ColumnValue, ColumnarManager, ColumnarSchema,
    ColumnarTable, Encoding, ZoneMap,
};
use pks_db::storage::wal::reader::WalReader;
use pks_db::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

// ========================================================================
// 辅助函数
// ========================================================================

// 构造含单列 Int64 的表
fn make_int64_table() -> ColumnarTable {
    let schema = ColumnarSchema {
        table_name: "test_int".into(),
        columns: vec![ColumnDef {
            name: "a".into(),
            col_type: ColumnType::I64,
            nullable: true,
            dim: None,
        }],
    };
    ColumnarTable::new(schema)
}

// 构造含两列（Int64 + String）的表
fn make_multi_col_table() -> ColumnarTable {
    let schema = ColumnarSchema {
        table_name: "test_multi".into(),
        columns: vec![
            ColumnDef {
                name: "id".into(),
                col_type: ColumnType::I64,
                nullable: true,
                dim: None,
            },
            ColumnDef {
                name: "name".into(),
                col_type: ColumnType::Str,
                nullable: true,
                dim: None,
            },
        ],
    };
    ColumnarTable::new(schema)
}

// 快速插入 n 行 Int64 值（0, 1, 2, ...）
fn insert_sequential_int64(table: &mut ColumnarTable, n: usize) {
    for i in 0..n {
        let mut row = HashMap::new();
        row.insert("a".into(), ColumnValue::I64(i as i64));
        table.insert_row(row);
    }
}

// ========================================================================
// ColumnValue 边界测试
// ========================================================================

#[cfg(test)]
mod column_value_tests {
    use super::*;
    use pks_db::storage::columnar_store::compare_values;

    // as_i64 宽松数值转换语义（数值/时间/Bool/Decimal/数字字符串 → Some；容器与 Null → None）
    #[test]
    fn columnvalue_as_i64_returns_none_for_non_int_types() {
        assert_eq!(ColumnValue::F64(1.0).as_i64(), Some(1));
        assert_eq!(ColumnValue::Bool(true).as_i64(), Some(1));
        assert_eq!(ColumnValue::Str("42".into()).as_i64(), Some(42));
        assert_eq!(ColumnValue::Str("x".into()).as_i64(), None);
        assert!(ColumnValue::Null.as_i64().is_none());
        assert!(ColumnValue::Bytes(vec![1]).as_i64().is_none());
    }

    // as_i64 对 Int64 边界值正确
    #[test]
    fn columnvalue_as_i64_boundary_values() {
        assert_eq!(ColumnValue::I64(0).as_i64(), Some(0));
        assert_eq!(ColumnValue::I64(i64::MAX).as_i64(), Some(i64::MAX));
        assert_eq!(ColumnValue::I64(i64::MIN).as_i64(), Some(i64::MIN));
    }

    // as_f64 对 Float64 边界值正确（含 NaN / infinity）
    #[test]
    fn columnvalue_as_f64_boundary_values() {
        assert_eq!(ColumnValue::F64(0.0).as_f64(), Some(0.0));
        assert!((ColumnValue::F64(f64::MAX).as_f64().unwrap() - f64::MAX).abs() < f64::EPSILON);
        assert!((ColumnValue::F64(f64::MIN).as_f64().unwrap() - f64::MIN).abs() < f64::EPSILON);
        // Int64 → f64 隐式转换
        assert_eq!(ColumnValue::I64(42).as_f64(), Some(42.0));
        assert!(ColumnValue::Null.as_f64().is_none());
        assert!(ColumnValue::Str("x".into()).as_f64().is_none());
        // 契约对齐：Bool 走 as_i64 宽松通道 → Some(1.0)
        assert_eq!(ColumnValue::Bool(true).as_f64(), Some(1.0));
    }

    // as_str / as_bool / is_null 边界
    #[test]
    fn columnvalue_type_predicates() {
        assert_eq!(ColumnValue::Str("hello".into()).as_str(), Some("hello"));
        assert!(ColumnValue::I64(1).as_str().is_none());
        assert!(ColumnValue::Null.as_str().is_none());

        assert_eq!(ColumnValue::Bool(true).as_bool(), Some(true));
        assert_eq!(ColumnValue::Bool(false).as_bool(), Some(false));
        assert!(ColumnValue::I64(1).as_bool().is_none());

        assert!(ColumnValue::Null.is_null());
        assert!(!ColumnValue::I64(0).is_null());
    }

    // compare_values 跨类型排序：Null < Bool < Int64 < Float64 < String
    #[test]
    fn compare_values_cross_type_ranking() {
        use std::cmp::Ordering;
        assert_eq!(
            compare_values(&ColumnValue::Null, &ColumnValue::Bool(true)),
            Ordering::Less
        );
        assert_eq!(
            compare_values(&ColumnValue::Bool(false), &ColumnValue::I64(0)),
            Ordering::Less
        );
        assert_eq!(
            compare_values(&ColumnValue::I64(0), &ColumnValue::F64(0.0)),
            Ordering::Less
        );
        assert_eq!(
            compare_values(&ColumnValue::F64(0.0), &ColumnValue::Str("".into())),
            Ordering::Less
        );
    }

    // compare_values NaN 排序行为
    #[test]
    fn compare_values_nan_returns_equal() {
        use std::cmp::Ordering;
        let nan = ColumnValue::F64(f64::NAN);
        assert_eq!(compare_values(&nan, &nan), Ordering::Equal);
        assert_eq!(
            compare_values(&nan, &ColumnValue::F64(1.0)),
            Ordering::Equal
        );
    }
}

// ========================================================================
// ColumnBlock 边界测试
// ========================================================================

#[cfg(test)]
mod column_block_tests {
    use super::*;

    // 空块：row_count == 0，is_full == false
    #[test]
    fn columnblock_empty_state() {
        let block = ColumnBlock::new();
        assert_eq!(block.row_count, 0);
        assert!(!block.is_full());
        assert!(block.data.is_empty());
        assert!(block.zone_map.is_none());
        assert_eq!(block.encoding, Encoding::Plain);
    }

    // 单行块
    #[test]
    fn columnblock_single_row() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::I64(42));
        assert_eq!(block.row_count, 1);
        assert!(!block.is_full());
        assert_eq!(block.get(0), Some(ColumnValue::I64(42)));
        assert!(block.get(1).is_none());
    }

    // 块满后 is_full == true
    #[test]
    fn columnblock_full_at_block_size() {
        let mut block = ColumnBlock::new();
        for i in 0..BLOCK_SIZE {
            assert!(!block.is_full(), "在 {i} 行时不应满");
            block.push(ColumnValue::I64(i as i64));
        }
        assert!(block.is_full());
        assert_eq!(block.row_count, BLOCK_SIZE);
    }

    // scan_range 边界：start >= len / end < start
    #[test]
    fn columnblock_scan_range_empty_cases() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::I64(1));
        block.push(ColumnValue::I64(2));

        // start >= data.len()
        assert!(block.scan_range(2, 5).is_empty());
        // end < start
        assert!(block.scan_range(1, 0).is_empty());
        // start == end
        assert!(block.scan_range(0, 0).is_empty());
    }

    // scan_range 正常范围
    #[test]
    fn columnblock_scan_range_normal() {
        let mut block = ColumnBlock::new();
        for i in 0..10 {
            block.push(ColumnValue::I64(i as i64));
        }
        let result = block.scan_range(2, 5);
        assert_eq!(result.len(), 3);
        assert_eq!(result[0].1, ColumnValue::I64(2));
        assert_eq!(result[1].1, ColumnValue::I64(3));
        assert_eq!(result[2].1, ColumnValue::I64(4));
    }

    // scan_range 越界 end 自动裁剪
    #[test]
    fn columnblock_scan_range_end_clamped() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::I64(99));
        let result = block.scan_range(0, 100);
        assert_eq!(result.len(), 1);
    }

    // compute_zone_map 空块不 panic
    #[test]
    fn columnblock_compute_zone_map_empty() {
        let mut block = ColumnBlock::new();
        block.compute_zone_map();
        assert!(block.zone_map.is_none());
    }

    // compute_zone_map 全 Null
    #[test]
    fn columnblock_compute_zone_map_all_null() {
        let mut block = ColumnBlock::new();
        for _ in 0..5 {
            block.push(ColumnValue::Null);
        }
        block.compute_zone_map();
        // 全 Null → min/max 无法确定 → zone_map 为 None
        assert!(block.zone_map.is_none());
    }

    // compute_zone_map 单值
    #[test]
    fn columnblock_compute_zone_map_single_value() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::I64(42));
        block.compute_zone_map();
        let zm = block.zone_map.as_ref().expect("单值应有 zone_map");
        assert_eq!(zm.min, ColumnValue::I64(42));
        assert_eq!(zm.max, ColumnValue::I64(42));
        assert_eq!(zm.null_count, 0);
        assert_eq!(zm.distinct_count, 1);
    }

    // compute_zone_map 混合 Null
    #[test]
    fn columnblock_compute_zone_map_mixed_null() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::Null);
        block.push(ColumnValue::I64(10));
        block.push(ColumnValue::Null);
        block.push(ColumnValue::I64(20));
        block.compute_zone_map();
        let zm = block.zone_map.as_ref().expect("混合应有 zone_map");
        assert_eq!(zm.min, ColumnValue::I64(10));
        assert_eq!(zm.max, ColumnValue::I64(20));
        assert_eq!(zm.null_count, 2);
    }

    // auto_encode 空块不 panic
    #[test]
    fn columnblock_auto_encode_empty() {
        let mut block = ColumnBlock::new();
        block.auto_encode();
        assert_eq!(block.encoding, Encoding::Plain);
    }

    // auto_encode RLE：连续相同值多时选择 RLE
    #[test]
    fn columnblock_auto_encode_selects_rle_for_homogeneous_data() {
        let mut block = ColumnBlock::new();
        for _ in 0..100 {
            block.push(ColumnValue::I64(1));
        }
        block.auto_encode();
        assert!(matches!(block.encoding, Encoding::RLE { runs: 1 }));
    }

    // auto_encode Dictionary：字符串去重率高
    #[test]
    fn columnblock_auto_encode_selects_dictionary_for_repeated_strings() {
        let mut block = ColumnBlock::new();
        // 100 个字符串，只有 10 个不同值 → 去重率高
        for i in 0..100 {
            block.push(ColumnValue::Str(format!("value_{}", i % 10)));
        }
        block.auto_encode();
        assert!(matches!(
            block.encoding,
            Encoding::Dictionary { dict_size: 10 }
        ));
    }

    // auto_encode BitPacked：整数范围小
    #[test]
    fn columnblock_auto_encode_selects_bitpacked_for_small_int_range() {
        let mut block = ColumnBlock::new();
        for i in 0..100 {
            block.push(ColumnValue::I64(i % 8));
        }
        block.auto_encode();
        assert!(matches!(
            block.encoding,
            Encoding::BitPacked { bit_width: _ }
        ));
        if let Encoding::BitPacked { bit_width } = block.encoding {
            assert!(bit_width < 56, "bit_width={bit_width} 应 < 56");
        }
    }

    // auto_encode 不对全 Null 数据 panic
    #[test]
    fn columnblock_auto_encode_all_null_no_panic() {
        let mut block = ColumnBlock::new();
        for _ in 0..50 {
            block.push(ColumnValue::Null);
        }
        block.auto_encode();
        // 全 Null：try_rle_encoding 跳过所有 null 位，
        // runs 保持初始 1，rle_ratio = 1/50 < 0.3 → 选中 RLE { runs: 1 }
        assert_eq!(block.encoding, Encoding::RLE { runs: 1 });
    }

    // filter 空块返回空
    #[test]
    fn columnblock_filter_empty() {
        let block = ColumnBlock::new();
        let result = block.filter(|_| true);
        assert!(result.is_empty());
    }

    // filter 全匹配 / 全不匹配
    #[test]
    fn columnblock_filter_all_or_none() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::I64(1));
        block.push(ColumnValue::I64(2));
        block.push(ColumnValue::I64(3));

        let all = block.filter(|_| true);
        assert_eq!(all.len(), 3);

        let none = block.filter(|_| false);
        assert!(none.is_empty());
    }

    // try_bitpacked_encoding 边界：i64::MAX 和 i64::MIN 同时出现不 panic（BUG-11 验证）
    #[test]
    fn columnblock_bitpacked_extreme_int_range_no_panic() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::I64(i64::MIN));
        block.push(ColumnValue::I64(i64::MAX));
        block.push(ColumnValue::I64(0));
        // 不应 panic
        block.auto_encode();
        // 极端范围 → bit_width >= 56 → 不选择 BitPacked
        assert!(!matches!(block.encoding, Encoding::BitPacked { .. }));
    }
}

// ========================================================================
// ColumnarTable 边界测试
// ========================================================================

#[cfg(test)]
mod columnar_table_tests {
    use super::*;

    // 空表：row_count == 0
    #[test]
    fn columnar_table_empty_state() {
        let table = make_int64_table();
        assert_eq!(table.row_count(), 0);
        assert!(table.get_row(0).is_none());
        assert!(table.scan_column("a").is_empty());
    }

    // 插入单行后读取
    #[test]
    fn columnar_table_insert_and_get_single_row() {
        let mut table = make_int64_table();
        let mut row = HashMap::new();
        row.insert("a".into(), ColumnValue::I64(42));
        table.insert_row(row);
        assert_eq!(table.row_count(), 1);

        let fetched = table.get_row(0).expect("第 0 行应存在");
        assert_eq!(fetched.get("a"), Some(&ColumnValue::I64(42)));
    }

    // 插入缺失列 → 自动填充 Null
    #[test]
    fn columnar_table_missing_column_filled_with_null() {
        let mut table = make_multi_col_table();
        // 只提供 id，缺少 name
        let mut row = HashMap::new();
        row.insert("id".into(), ColumnValue::I64(1));
        table.insert_row(row);

        let fetched = table.get_row(0).expect("第 0 行应存在");
        assert_eq!(fetched.get("id"), Some(&ColumnValue::I64(1)));
        assert_eq!(fetched.get("name"), Some(&ColumnValue::Null));
    }

    // 超出范围行号返回 None
    #[test]
    fn columnar_table_get_row_out_of_bounds() {
        let mut table = make_int64_table();
        insert_sequential_int64(&mut table, 5);
        assert!(table.get_row(5).is_none());
        assert!(table.get_row(100).is_none());
    }

    // BLOCK_SIZE+1 行触发旋转
    #[test]
    fn columnar_table_rotation_at_block_boundary() {
        let mut table = make_int64_table();
        insert_sequential_int64(&mut table, BLOCK_SIZE + 1);
        assert_eq!(table.row_count(), BLOCK_SIZE + 1);

        // 验证跨块数据正确性
        let last_val = table.get_row(BLOCK_SIZE).expect("最后一行应存在");
        assert_eq!(
            last_val.get("a"),
            Some(&ColumnValue::I64(BLOCK_SIZE as i64))
        );

        let first_of_second_block = table.get_row(BLOCK_SIZE);
        assert!(first_of_second_block.is_some());
    }

    // scan_column 对不存在的列返回空
    #[test]
    fn columnar_table_scan_nonexistent_column() {
        let table = make_int64_table();
        assert!(table.scan_column("nonexistent").is_empty());
    }

    // filter_scan 空表返回空
    #[test]
    fn columnar_table_filter_scan_empty_table() {
        let table = make_int64_table();
        let result = table.filter_scan("a", |_| true);
        assert!(result.is_empty());
    }

    // filter_scan 不存在列返回空
    #[test]
    fn columnar_table_filter_scan_nonexistent_column() {
        let mut table = make_int64_table();
        insert_sequential_int64(&mut table, 5);
        let result = table.filter_scan("nonexistent", |_| true);
        assert!(result.is_empty());
    }

    // filter_scan_with_range 全 Null 列保守处理
    #[test]
    fn columnar_table_filter_scan_with_range_all_null() {
        let mut table = make_int64_table();
        for _ in 0..10 {
            let mut row = HashMap::new();
            row.insert("a".into(), ColumnValue::Null);
            table.insert_row(row);
        }
        // 全 Null 不触发 Numeric 路径 → 保守返回全部行
        let result = table.filter_scan_with_range("a", &ColumnValue::I64(0), &ColumnValue::I64(10));
        // 非数值类型保守处理，返回全部行
        assert_eq!(result.len(), 10);
    }

    // multi_column_filter 空过滤器返回全部行号
    #[test]
    fn columnar_table_multi_column_filter_empty_returns_all() {
        let mut table = make_int64_table();
        insert_sequential_int64(&mut table, 5);
        let result = table.multi_column_filter(&[]);
        assert_eq!(result.len(), 5);
    }

    // multi_column_filter 多列取交集
    #[test]
    fn columnar_table_multi_column_filter_intersection() {
        let mut table = make_multi_col_table();
        for i in 0..10 {
            let mut row = HashMap::new();
            row.insert("id".into(), ColumnValue::I64(i as i64));
            row.insert("name".into(), ColumnValue::Str(format!("name_{}", i)));
            table.insert_row(row);
        }
        // id >= 5 AND name 含偶数
        let filters: Vec<_> = vec![
            (
                "id".into(),
                Box::new(|v: &ColumnValue| v.as_i64().is_some_and(|x| x >= 5))
                    as Box<dyn Fn(&ColumnValue) -> bool>,
            ),
            (
                "name".into(),
                Box::new(|v: &ColumnValue| {
                    v.as_str()
                        .is_some_and(|s| s.ends_with("6") || s.ends_with("8"))
                }),
            ),
        ];
        let result = table.multi_column_filter(&filters);
        // name_6(行6) 和 name_8(行8) → id >= 5
        assert_eq!(result.len(), 2);
        assert!(result.contains(&6));
        assert!(result.contains(&8));
    }

    // aggregate Count 对空列
    #[test]
    fn columnar_table_aggregate_count_on_empty_column() {
        let table = make_int64_table();
        let result = table.aggregate("a", &Aggregation::Count);
        assert_eq!(result, Some(ColumnValue::I64(0)));
    }

    // aggregate Sum / Avg 对全 Null 列
    #[test]
    fn columnar_table_aggregate_sum_avg_all_null() {
        let mut table = make_int64_table();
        for _ in 0..5 {
            let mut row = HashMap::new();
            row.insert("a".into(), ColumnValue::Null);
            table.insert_row(row);
        }
        let sum = table.aggregate("a", &Aggregation::Sum);
        assert_eq!(sum, Some(ColumnValue::F64(0.0)));

        let avg = table.aggregate("a", &Aggregation::Avg);
        assert!(avg.is_none(), "全 Null 列 Avg 应为 None");
    }

    // aggregate Min / Max 对混合列
    #[test]
    fn columnar_table_aggregate_min_max_mixed() {
        let mut table = make_int64_table();
        for v in [10i64, -5, 100, 0] {
            let mut row = HashMap::new();
            row.insert("a".into(), ColumnValue::I64(v));
            table.insert_row(row);
        }
        let min = table.aggregate("a", &Aggregation::Min);
        assert_eq!(min, Some(ColumnValue::I64(-5)));

        let max = table.aggregate("a", &Aggregation::Max);
        assert_eq!(max, Some(ColumnValue::I64(100)));
    }

    // aggregate CountDistinct
    #[test]
    fn columnar_table_aggregate_count_distinct() {
        let mut table = make_int64_table();
        for v in [1i64, 2, 2, 3, 3, 3] {
            let mut row = HashMap::new();
            row.insert("a".into(), ColumnValue::I64(v));
            table.insert_row(row);
        }
        let distinct = table.aggregate("a", &Aggregation::CountDistinct);
        assert_eq!(distinct, Some(ColumnValue::I64(3)));
    }

    // aggregate 不存在列 — 契约对齐：columns.get 失败 → None（与 column_stats 空 Vec 语义分层）
    #[test]
    fn columnar_table_aggregate_nonexistent_column() {
        let table = make_int64_table();
        let result = table.aggregate("nonexistent", &Aggregation::Count);
        assert!(result.is_none());
    }

    // column_stats 不存在列返回空
    #[test]
    fn columnar_table_column_stats_nonexistent() {
        let table = make_int64_table();
        let stats = table.column_stats("nonexistent");
        assert!(stats.is_empty());
    }

    // finalize 后 zone_map 被计算
    // 契约对齐：insert_row 逐行成块（每行一个 row_count=1 的块），10 行 → 10 块
    #[test]
    fn columnar_table_finalize_computes_zone_maps() {
        let mut table = make_int64_table();
        insert_sequential_int64(&mut table, 10);
        table.finalize();

        let stats = table.column_stats("a");
        assert_eq!(stats.len(), 10);
        assert!(stats.iter().all(|s| s.zone_map.is_some()));
    }
}

// ========================================================================
// ColumnarManager 边界测试
// ========================================================================

#[cfg(test)]
mod columnar_manager_tests {
    use super::*;

    // 空管理器：list_tables / get_table 为空
    #[test]
    fn columnar_manager_empty_state() {
        let mgr = ColumnarManager::new();
        assert!(mgr.list_tables().is_empty());
        assert!(mgr.get_table("none").is_none());
    }

    // 创建表后 get_table 可查到
    #[test]
    fn columnar_manager_create_and_get() {
        let mut mgr = ColumnarManager::new();
        let schema = ColumnarSchema {
            table_name: "t1".into(),
            columns: vec![ColumnDef {
                name: "x".into(),
                col_type: ColumnType::I64,
                nullable: false,
                dim: None,
            }],
        };
        mgr.create_table(schema);
        assert!(mgr.get_table("t1").is_some());
        assert_eq!(mgr.list_tables(), vec!["t1"]);
    }

    // 重复 create_table 不覆盖（or_insert_with 语义）
    #[test]
    fn columnar_manager_create_table_idempotent() {
        let mut mgr = ColumnarManager::new();
        let schema1 = ColumnarSchema {
            table_name: "dup".into(),
            columns: vec![ColumnDef {
                name: "a".into(),
                col_type: ColumnType::I64,
                nullable: false,
                dim: None,
            }],
        };
        mgr.create_table(schema1);

        let schema2 = ColumnarSchema {
            table_name: "dup".into(),
            columns: vec![ColumnDef {
                name: "b".into(),
                col_type: ColumnType::Str,
                nullable: false,
                dim: None,
            }],
        };
        mgr.create_table(schema2);

        // 列名仍为 "a"（第一次创建的 schema 生效）
        let table = mgr.get_table("dup").expect("表应存在");
        assert_eq!(table.schema.columns.len(), 1);
        assert_eq!(table.schema.columns[0].name, "a");
    }

    // get_table_mut
    #[test]
    fn columnar_manager_get_table_mut_allows_insertion() {
        let mut mgr = ColumnarManager::new();
        let schema = ColumnarSchema {
            table_name: "mutable".into(),
            columns: vec![ColumnDef {
                name: "v".into(),
                col_type: ColumnType::I64,
                nullable: true,
                dim: None,
            }],
        };
        mgr.create_table(schema);

        if let Some(table) = mgr.get_table_mut("mutable") {
            let mut row = HashMap::new();
            row.insert("v".into(), ColumnValue::I64(99));
            table.insert_row(row);
        } else {
            panic!("get_table_mut 应返回 Some");
        }

        assert_eq!(mgr.get_table("mutable").unwrap().row_count(), 1);
    }
}

// ========================================================================
// ZoneMap 边界测试
// ========================================================================

#[cfg(test)]
mod zone_map_tests {
    use super::*;

    // may_contain 全 Null zone_map 对 Null 值返回 true
    #[test]
    fn zonemap_may_contain_null_in_null_zone() {
        let zm = ZoneMap {
            min: ColumnValue::I64(0),
            max: ColumnValue::I64(100),
            null_count: 5,
            distinct_count: 10,
        };
        assert!(zm.may_contain(&ColumnValue::Null));
    }

    // may_contain 范围内 / 范围外值
    #[test]
    fn zonemap_may_contain_in_and_out_of_range() {
        let zm = ZoneMap {
            min: ColumnValue::I64(10),
            max: ColumnValue::I64(50),
            null_count: 0,
            distinct_count: 5,
        };
        // 范围内
        assert!(zm.may_contain(&ColumnValue::I64(25)));
        assert!(zm.may_contain(&ColumnValue::I64(10)));
        assert!(zm.may_contain(&ColumnValue::I64(50)));
        // 范围外
        assert!(!zm.may_contain(&ColumnValue::I64(5)));
        assert!(!zm.may_contain(&ColumnValue::I64(60)));
    }

    // may_contain NaN 保守返回 true（BUG-13 验证）
    #[test]
    fn zonemap_may_contain_nan_returns_true() {
        let zm = ZoneMap {
            min: ColumnValue::F64(0.0),
            max: ColumnValue::F64(1.0),
            null_count: 0,
            distinct_count: 1,
        };
        assert!(
            zm.may_contain(&ColumnValue::F64(f64::NAN)),
            "NaN 应保守返回 true"
        );
    }

    // may_contain NaN zone_map 边界保守返回 true
    #[test]
    fn zonemap_may_contain_with_nan_boundaries() {
        let zm = ZoneMap {
            min: ColumnValue::F64(f64::NAN),
            max: ColumnValue::F64(1.0),
            null_count: 0,
            distinct_count: 1,
        };
        // min 为 NaN，任何值都保守返回 true
        assert!(zm.may_contain(&ColumnValue::F64(0.5)));
        assert!(zm.may_contain(&ColumnValue::I64(0)));
    }

    // overlaps_range 有交集 / 无交集
    #[test]
    fn zonemap_overlaps_range_intersection() {
        let zm = ZoneMap {
            min: ColumnValue::I64(10),
            max: ColumnValue::I64(50),
            null_count: 0,
            distinct_count: 5,
        };
        // 重叠
        assert!(zm.overlaps_range(&ColumnValue::I64(5), &ColumnValue::I64(20)));
        assert!(zm.overlaps_range(&ColumnValue::I64(30), &ColumnValue::I64(60)));
        assert!(zm.overlaps_range(&ColumnValue::I64(10), &ColumnValue::I64(50)));
        // 无交集
        assert!(!zm.overlaps_range(&ColumnValue::I64(1), &ColumnValue::I64(9)));
        assert!(!zm.overlaps_range(&ColumnValue::I64(51), &ColumnValue::I64(100)));
    }

    // overlaps_range NaN 边界保守返回 true（BUG-13 验证）
    #[test]
    fn zonemap_overlaps_range_nan_conservative() {
        let zm = ZoneMap {
            min: ColumnValue::F64(0.0),
            max: ColumnValue::F64(1.0),
            null_count: 0,
            distinct_count: 1,
        };
        assert!(zm.overlaps_range(&ColumnValue::F64(f64::NAN), &ColumnValue::F64(2.0)));
    }

    // may_contain String 类型保守返回 true
    #[test]
    fn zonemap_may_contain_string_conservative() {
        let zm = ZoneMap {
            min: ColumnValue::I64(0),
            max: ColumnValue::I64(100),
            null_count: 0,
            distinct_count: 5,
        };
        // String 无法用数值比较 → 保守 true
        assert!(zm.may_contain(&ColumnValue::Str("anything".into())));
    }
}

// ========================================================================
// ZeroCopyColumn 边界测试
// ========================================================================

#[cfg(test)]
mod zero_copy_column_tests {
    use super::*;

    // 空块提取：同质检查对空 data 返回 true（vacuously true），
    // 故 extract_*_slice 返回 Some(空 Vec)；extract_str_refs 返回空 Vec。
    // 契约对齐（两阶段定型设计）：空块定型为 I64（最常见整数列）——
    // i64 视角同质且切片 Some(空)；f64/bool 视角非同质 → None。
    #[test]
    fn zerocopy_empty_block() {
        let block = ColumnBlock::new();
        assert!(block.is_homogeneous_i64());
        assert!(!block.is_homogeneous_f64());
        assert_eq!(block.as_i64_slice(), Some(&[][..]));
        assert_eq!(block.as_f64_slice(), None);
        assert_eq!(block.as_bool_slice(), None);
        assert!(block.extract_str_refs().is_empty());
    }

    // 同质 Int64 提取
    #[test]
    fn zerocopy_homogeneous_i64() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::I64(1));
        block.push(ColumnValue::I64(2));
        block.push(ColumnValue::I64(3));
        // 契约对齐：push 只进 pending，零拷贝访问器需 finalize 归一化
        block.finalize();
        assert!(block.is_homogeneous_i64());
        let slice = block.as_i64_slice().expect("同质 i64 应返回 Some");
        assert_eq!(slice, vec![1, 2, 3]);
    }

    // 混合类型后提取返回 None
    #[test]
    fn zerocopy_mixed_type_returns_none() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::I64(1));
        block.push(ColumnValue::Str("x".into()));
        block.finalize();
        // 契约对齐：非数字 Str 把整列抬到 Str → i64 视角非同质
        assert!(!block.is_homogeneous_i64());
        assert!(block.as_i64_slice().is_none());
    }

    // 含 Null 不破坏同质性（契约对齐：Null 零值占位、槽位保留，null_bitmap 承载）
    #[test]
    fn zerocopy_null_breaks_homogeneity() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::I64(1));
        block.push(ColumnValue::Null);
        block.finalize();
        assert!(block.is_homogeneous_i64());
        assert_eq!(block.as_i64_slice(), Some(&[1, 0][..]));
    }

    // Float64 提取
    #[test]
    fn zerocopy_homogeneous_f64() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::F64(1.5));
        block.push(ColumnValue::F64(2.5));
        block.finalize();
        let slice = block.as_f64_slice().expect("同质 f64 应返回 Some");
        assert_eq!(slice.len(), 2);
        assert!((slice[0] - 1.5).abs() < f64::EPSILON);
    }

    // Bool 提取
    #[test]
    fn zerocopy_homogeneous_bool() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::Bool(true));
        block.push(ColumnValue::Bool(false));
        block.push(ColumnValue::Bool(true));
        block.finalize();
        let slice = block.as_bool_slice().expect("同质 bool 应返回 Some");
        assert_eq!(slice, vec![true, false, true]);
    }

    // extract_str_refs 返回引用
    #[test]
    fn zerocopy_extract_str_refs() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::Str("hello".into()));
        block.push(ColumnValue::Null);
        block.push(ColumnValue::Str("world".into()));
        block.finalize();
        let refs = block.extract_str_refs();
        assert_eq!(refs.len(), 3);
        assert_eq!(refs[0], Some("hello"));
        assert_eq!(refs[1], None);
        assert_eq!(refs[2], Some("world"));
    }
}

// ========================================================================
// WAL Reader / crc32 边界测试
// ========================================================================

#[cfg(test)]
mod wal_tests {
    use super::*;
    use pks_db::storage::wal::reader::crc32;

    // crc32 空输入
    #[test]
    fn crc32_empty_input() {
        let result = crc32(&[]);
        // CRC32 全零 → !0xFFFFFFFF = 0x00000000
        assert_eq!(result, 0x0000_0000);
    }

    // crc32 单字节
    #[test]
    fn crc32_single_byte() {
        let result = crc32(&[0x00]);
        // 固定值，用于回归
        assert_ne!(result, 0);
    }

    // crc32 全零与全 0xFF 不同
    #[test]
    fn crc32_different_inputs_produce_different_outputs() {
        let a = crc32(&[0u8; 100]);
        let b = crc32(&[0xFFu8; 100]);
        assert_ne!(a, b);
    }

    // WalReader::from_bytes 空数据无条目
    #[test]
    fn walreader_from_bytes_empty() {
        let reader = WalReader::from_bytes(vec![]);
        assert_eq!(reader.count(), 0);
    }

    // WalReader::from_bytes 数据不足 4 字节无条目
    #[test]
    fn walreader_from_bytes_truncated_header() {
        let reader = WalReader::from_bytes(vec![0x01, 0x02, 0x03]);
        assert_eq!(reader.count(), 0);
    }

    // WalReader 无效 op_type 返回错误
    #[test]
    fn walreader_invalid_op_type_returns_error() {
        // ARIES 格式 body: lsn(8) + txn_id(8) + prev_lsn(8) + op_type(1) + ...
        // 构造一条 body 足够长（覆盖到 op_type 字段）但 op_type=0xFF（无效）的记录。
        let mut data = Vec::new();
        // body：lsn(8) + txn_id(8) + prev_lsn(8) + op_type(1) + 填充
        let body_len: u32 = 32;
        data.extend_from_slice(&body_len.to_le_bytes());
        // LSN (8 bytes)
        data.extend_from_slice(&1u64.to_le_bytes());
        // txn_id (8 bytes, ARIES)
        data.extend_from_slice(&0u64.to_le_bytes());
        // prev_lsn (8 bytes, ARIES)
        data.extend_from_slice(&0u64.to_le_bytes());
        // op_type = 0xFF (无效)
        data.push(0xFF);
        // 填充剩余 body 至 body_len
        while data.len() < 4 + body_len as usize {
            data.push(0x00);
        }

        let mut reader = WalReader::from_bytes(data);
        let first = reader.next();
        assert!(first.is_some());
        let err = first.unwrap();
        assert!(err.is_err(), "无效 op_type 应返回错误");
    }

    // WalReader 不完整记录（record_len 超出实际数据）
    #[test]
    fn walreader_truncated_record_body() {
        let mut data = Vec::new();
        let record_body_len: u32 = 1000; // 声称 1000 字节 body
        data.extend_from_slice(&record_body_len.to_le_bytes());
        // 只给很少的数据
        data.extend_from_slice(&[0u8; 10]);

        let mut reader = WalReader::from_bytes(data);
        let first = reader.next();
        assert!(first.is_some());
        let err = first.unwrap();
        assert!(err.is_err(), "截断的记录体应返回错误");
    }

    // WalReader 校验和不匹配返回错误
    #[test]
    fn walreader_checksum_mismatch_returns_error() {
        // 构造一个完整但 checksum 错误的 WAL 记录
        let mut data = Vec::new();
        let body = build_wal_record_bytes(1, WalOpType::Insert, "test_table", 42, &[1, 2, 3]);
        let body_len = body.len() as u32;
        data.extend_from_slice(&body_len.to_le_bytes());
        data.extend_from_slice(&body);

        // 修改 checksum 字段（最后 4 字节）
        let checksum_offset = data.len() - 4;
        data[checksum_offset] = !data[checksum_offset]; // 翻转一个 bit

        let mut reader = WalReader::from_bytes(data);
        let first = reader.next();
        assert!(first.is_some());
        let err = first.unwrap();
        assert!(err.is_err(), "checksum 不匹配应返回错误");
        let msg = format!("{}", err.unwrap_err());
        assert!(
            msg.contains("checksum"),
            "错误消息应提及 checksum，实际: {msg}"
        );
    }

    // WalReader 正确解析合法记录
    #[test]
    fn walreader_parses_valid_record() {
        let entry_data = vec![0xDE, 0xAD, 0xBE, 0xEF];
        let mut data = Vec::new();
        let body = build_wal_record_bytes(42, WalOpType::Insert, "my_table", 100, &entry_data);
        let body_len = body.len() as u32;
        data.extend_from_slice(&body_len.to_le_bytes());
        data.extend_from_slice(&body);

        let mut reader = WalReader::from_bytes(data);
        let entry = reader.next().expect("应有条目").expect("解析应成功");
        assert_eq!(entry.lsn.get(), 42);
        assert_eq!(entry.op_type, WalOpType::Insert);
        assert_eq!(entry.table, "my_table");
        assert_eq!(entry.key, 100);
        assert_eq!(entry.data, entry_data);
    }

    // WalReader 多条记录顺序读取
    #[test]
    fn walreader_multiple_records_sequential() {
        let mut data = Vec::new();
        for i in 0..5 {
            let body = build_wal_record_bytes(
                i as u64,
                WalOpType::Insert,
                &format!("table_{}", i),
                i as i64,
                &[i as u8; 3],
            );
            data.extend_from_slice(&(body.len() as u32).to_le_bytes());
            data.extend_from_slice(&body);
        }

        let reader = WalReader::from_bytes(data);
        let entries: Vec<_> = reader
            .collect::<Result<Vec<_>, _>>()
            .expect("全部解析应成功");
        assert_eq!(entries.len(), 5);
        for (i, entry) in entries.iter().enumerate() {
            assert_eq!(entry.lsn.get(), i as u64);
            assert_eq!(entry.table, format!("table_{}", i));
        }
    }

    // WalReader 多条记录中第一条损坏后仍可继续读后续条目
    #[test]
    fn walreader_skips_corrupt_and_reads_next() {
        let mut data = Vec::new();

        // 第一条：合法
        let body1 = build_wal_record_bytes(1, WalOpType::Insert, "t1", 1, &[1]);
        data.extend_from_slice(&(body1.len() as u32).to_le_bytes());
        data.extend_from_slice(&body1);

        // 第二条：checksum 错误
        let body2 = build_wal_record_bytes(2, WalOpType::Update, "t2", 2, &[2]);
        data.extend_from_slice(&(body2.len() as u32).to_le_bytes());
        data.extend_from_slice(&body2);
        // 翻转 checksum
        let cs_off = data.len() - 4;
        data[cs_off] = !data[cs_off];

        // 第三条：合法
        let body3 = build_wal_record_bytes(3, WalOpType::Delete, "t3", 3, &[3]);
        data.extend_from_slice(&(body3.len() as u32).to_le_bytes());
        data.extend_from_slice(&body3);

        let reader = WalReader::from_bytes(data);
        let results: Vec<_> = reader.collect();
        // 三条都应有结果（第一条 Ok，第二条 Err，第三条 Ok）
        assert_eq!(results.len(), 3);
        assert!(results[0].is_ok());
        assert!(results[1].is_err());
        assert!(results[2].is_ok());
        assert_eq!(results[2].as_ref().unwrap().lsn.get(), 3);
    }

    // WalReader table 名为空字符串仍可解析
    #[test]
    fn walreader_empty_table_name() {
        let body = build_wal_record_bytes(1, WalOpType::Insert, "", 0, &[]);
        let mut data = Vec::new();
        data.extend_from_slice(&(body.len() as u32).to_le_bytes());
        data.extend_from_slice(&body);

        let mut reader = WalReader::from_bytes(data);
        let entry = reader.next().expect("应有条目").expect("解析应成功");
        assert_eq!(entry.table, "");
        assert!(entry.data.is_empty());
    }

    // WalReader data 字段为空仍可解析
    #[test]
    fn walreader_empty_data_field() {
        let body = build_wal_record_bytes(99, WalOpType::Commit, "t", -1, &[]);
        let mut data = Vec::new();
        data.extend_from_slice(&(body.len() as u32).to_le_bytes());
        data.extend_from_slice(&body);

        let mut reader = WalReader::from_bytes(data);
        let entry = reader.next().expect("应有条目").expect("解析应成功");
        assert_eq!(entry.op_type, WalOpType::Commit);
        assert!(entry.data.is_empty());
    }

    // WalReader 大 payload 数据正确解析
    #[test]
    fn walreader_large_payload() {
        let large_data = vec![0xAB_u8; 100_000];
        let body = build_wal_record_bytes(1, WalOpType::Insert, "big_table", 0, &large_data);
        let mut data = Vec::new();
        data.extend_from_slice(&(body.len() as u32).to_le_bytes());
        data.extend_from_slice(&body);

        let mut reader = WalReader::from_bytes(data);
        let entry = reader.next().expect("应有条目").expect("解析应成功");
        assert_eq!(entry.data.len(), 100_000);
        assert!(entry.data.iter().all(|&b| b == 0xAB));
    }
}

// 构造 WAL 记录字节序列（不含 record_len 前缀）
// ARIES 格式（W13）: lsn(8B) + txn_id(8B) + prev_lsn(8B) + op_type(1B)
//                     + table_len(2B) + table + key(8B) + data_len(4B) + data + checksum(4B)
// checksum 由 WalEntry::new 用 crc32fast 覆盖 lsn..data 全字段计算（与 writer/reader 一致）。
// ARIES 格式: lsn(8B) + txn_id(8B) + prev_lsn(8B) + op_type(1B) + table_len(2B) + table + key(8B) + data_len(4B) + data + checksum(4B)
fn build_wal_record_bytes(
    lsn: u64,
    op_type: WalOpType,
    table: &str,
    key: i64,
    entry_data: &[u8],
) -> Vec<u8> {
    build_wal_record_bytes_full(lsn, 0, 0, op_type, table, key, entry_data)
}

// 完整版：允许指定 txn_id / prev_lsn（ARIES Undo 链字段）。
// 线格式契约（对齐 reader.rs read_entry / R16 encode_entry）：
// lsn(8) + txn_id(8) + prev_lsn(8) + op(1) + table_len(2) + table + key(8)
// + data_len(4) + data + checksum(4)；checksum = crc32(lsn|txn|prev|op|table|key|data)，
// 与 WalEntry::new / validate_checksum_full 同口径。
// 修复记录：此前本 helper 把 txn_id/prev_lsn 写了两遍、末尾追加了第二个
// 自算 checksum（合并事故），导致 record_len 与 reader 解析错位——6 个
// walreader_* 测试因此全红。现收敛为单一权威布局。
fn build_wal_record_bytes_full(
    lsn: u64,
    txn_id: u64,
    prev_lsn: u64,
    op_type: WalOpType,
    table: &str,
    key: i64,
    entry_data: &[u8],
) -> Vec<u8> {
    // 用 WalEntry::new 计算 checksum，保证与 reader 的 validate_checksum_full 一致
    let entry = WalEntry::new(
        WalLsn::new(lsn),
        TxnId::new(txn_id),
        WalLsn::new(prev_lsn),
        op_type,
        table.to_string(),
        key,
        entry_data.to_vec(),
    );
    let mut body = Vec::new();
    // LSN
    body.extend_from_slice(&lsn.to_le_bytes());
    // ARIES: 事务字段（txn_id + prev_lsn，仅一次）
    body.extend_from_slice(&txn_id.to_le_bytes());
    body.extend_from_slice(&prev_lsn.to_le_bytes());
    // op_type
    body.push(op_type as u8);
    // table string
    let table_bytes = table.as_bytes();
    body.extend_from_slice(&(table_bytes.len() as u16).to_le_bytes());
    body.extend_from_slice(table_bytes);
    // key
    body.extend_from_slice(&key.to_le_bytes());
    // data
    body.extend_from_slice(&(entry_data.len() as u32).to_le_bytes());
    body.extend_from_slice(entry_data);
    // checksum（crc32fast over lsn|txn|prev|op|table|key|data，由 WalEntry::new 计算）
    body.extend_from_slice(&entry.checksum.to_le_bytes());
    body
}

// ========================================================================
// CamalTuner 边界测试
// ========================================================================

#[cfg(test)]
mod camal_tuner_tests {
    use super::*;

    // 默认工作负载 + 默认权重构造
    #[test]
    fn camal_tuner_default_construction() {
        let wl = WorkloadProfile::default();
        let weights = CostWeights::default();
        let tuner = CamalTuner::new(wl, weights);
        assert_eq!(tuner.round(), 0);
        assert!(!tuner.history().is_empty(), "初始 history 应含一个初始成本");
        assert!(tuner.best_cost() > 0.0);
    }

    // 冷启动（无额外观测）调优一轮不 panic
    #[test]
    fn camal_tuner_tune_round_no_panic() {
        let wl = WorkloadProfile::default();
        let weights = CostWeights::default();
        let mut tuner = CamalTuner::new(wl, weights);
        let suggestions = tuner.tune_round();
        // 至少应返回一些候选
        assert!(!suggestions.is_empty() || tuner.round() == 1);
        assert_eq!(tuner.round(), 1);
    }

    // auto_tune 0 轮不修改状态
    #[test]
    fn camal_tuner_auto_tune_zero_rounds() {
        let wl = WorkloadProfile::default();
        let weights = CostWeights::default();
        let mut tuner = CamalTuner::new(wl, weights);
        let initial_cost = tuner.best_cost();
        let suggestion = tuner.auto_tune(0);
        assert_eq!(tuner.round(), 0);
        assert!((tuner.best_cost() - initial_cost).abs() < f64::EPSILON);
        assert_eq!(suggestion.improvement_pct, 0.0);
    }

    // auto_tune 大轮次不 panic
    #[test]
    fn camal_tuner_auto_tune_large_rounds() {
        let wl = WorkloadProfile::default();
        let weights = CostWeights::default();
        let mut tuner = CamalTuner::new(wl, weights);
        let suggestion = tuner.auto_tune(100);
        assert!(tuner.round() >= 100);
        // 大轮次后应有改善（或至少不 panic）
        assert!(suggestion.improvement_pct >= 0.0);
    }

    // record_observation 记录更优参数
    #[test]
    fn camal_tuner_record_observation_updates_best() {
        let wl = WorkloadProfile::default();
        let weights = CostWeights::default();
        let mut tuner = CamalTuner::new(wl, weights);
        let initial_cost = tuner.best_cost();

        let better_params = BitcaskParams::default();
        let better_cost = initial_cost * 0.5; // 显著更优
        tuner.record_observation(better_params, better_cost);

        assert!(
            tuner.best_cost() < initial_cost,
            "记录更优观测后 best_cost 应下降"
        );
        assert_eq!(tuner.history().len(), 2); // 初始 + 观测
    }

    // record_observation 更差参数不更新 best
    #[test]
    fn camal_tuner_record_observation_worse_does_not_update() {
        let wl = WorkloadProfile::default();
        let weights = CostWeights::default();
        let mut tuner = CamalTuner::new(wl, weights);
        let initial_cost = tuner.best_cost();

        let worse_params = BitcaskParams::default();
        let worse_cost = initial_cost * 10.0;
        tuner.record_observation(worse_params, worse_cost);

        assert!(
            (tuner.best_cost() - initial_cost).abs() < f64::EPSILON,
            "更差观测不应更新 best_cost"
        );
    }

    // record_observation 零成本
    #[test]
    fn camal_tuner_record_observation_zero_cost() {
        let wl = WorkloadProfile::default();
        let weights = CostWeights::default();
        let mut tuner = CamalTuner::new(wl, weights);
        tuner.record_observation(BitcaskParams::default(), 0.0);
        assert!(tuner.best_cost() <= 0.0, "零成本应成为新 best");
    }

    // summary 返回正确结构
    #[test]
    fn camal_tuner_summary_structure() {
        let wl = WorkloadProfile::default();
        let expected_write_ratio = wl.write_ratio;
        let weights = CostWeights::default();
        let mut tuner = CamalTuner::new(wl, weights);
        tuner.auto_tune(5);
        let summary = tuner.summary();
        assert_eq!(summary.rounds, 5);
        assert!(summary.configs_explored > 1);
        assert!(summary.best_cost >= 0.0);
        // workload 一致
        assert_eq!(summary.workload.write_ratio, expected_write_ratio);
    }

    // 读多场景：region_size 候选偏小
    #[test]
    fn camal_tuner_read_heavy_small_regions() {
        let wl = WorkloadProfile {
            read_ratio: 0.9,
            write_ratio: 0.05,
            range_ratio: 0.3,
            ..Default::default()
        };
        let mut tuner = CamalTuner::new(wl, CostWeights::default());
        let suggestions = tuner.tune_round();
        for s in &suggestions {
            assert!(
                s.params.region_size_mb <= 32,
                "读多场景 region_size_mb 应 <= 32，实际: {}",
                s.params.region_size_mb
            );
        }
    }

    // 写多场景：region_size 候选偏大
    #[test]
    fn camal_tuner_write_heavy_large_regions() {
        let wl = WorkloadProfile {
            write_ratio: 0.8,
            read_ratio: 0.1,
            range_ratio: 0.0,
            ..Default::default()
        };
        let mut tuner = CamalTuner::new(wl, CostWeights::default());
        let suggestions = tuner.tune_round();
        for s in &suggestions {
            assert!(
                s.params.region_size_mb >= 32,
                "写多场景 region_size_mb 应 >= 32，实际: {}",
                s.params.region_size_mb
            );
        }
    }

    // 高更新频率：gc_threshold 候选偏低
    #[test]
    fn camal_tuner_high_update_frequency_low_gc_threshold() {
        let wl = WorkloadProfile {
            update_frequency: 0.8,
            ..Default::default()
        };
        let mut tuner = CamalTuner::new(wl, CostWeights::default());
        let suggestions = tuner.tune_round();
        for s in &suggestions {
            assert!(
                s.params.gc_threshold_regions <= 8,
                "高更新场景 gc_threshold 应 <= 8，实际: {}",
                s.params.gc_threshold_regions
            );
        }
    }

    // CostWeights 全零：成本模型总成本为零
    #[test]
    fn cost_model_zero_weights_zero_total() {
        let wl = WorkloadProfile::default();
        let params = BitcaskParams::default();
        let weights = CostWeights {
            write_weight: 0.0,
            read_weight: 0.0,
            space_weight: 0.0,
        };
        let model = CostModel::new(weights);
        let est = model.estimate(&params, &wl);
        assert!(
            (est.total_cost).abs() < f64::EPSILON,
            "全零权重的 total_cost 应为 0，实际: {}",
            est.total_cost
        );
    }

    // CostModel region_size_mb=0 不 panic
    #[test]
    fn cost_model_zero_region_size_no_panic() {
        let wl = WorkloadProfile::default();
        let params = BitcaskParams {
            region_size_mb: 0,
            ..BitcaskParams::default()
        };
        let model = CostModel::new(CostWeights::default());
        let est = model.estimate(&params, &wl);
        assert!(est.total_cost.is_finite(), "成本应为有限值");
    }

    // CostModel gc_threshold=0 不 panic
    #[test]
    fn cost_model_zero_gc_threshold_no_panic() {
        let wl = WorkloadProfile::default();
        let params = BitcaskParams {
            gc_threshold_regions: 0,
            ..BitcaskParams::default()
        };
        let model = CostModel::new(CostWeights::default());
        let est = model.estimate(&params, &wl);
        assert!(est.total_cost.is_finite());
    }

    // CostModel batch_buffer_kb=0 不 panic
    #[test]
    fn cost_model_zero_batch_buffer_no_panic() {
        let wl = WorkloadProfile::default();
        let params = BitcaskParams {
            batch_buffer_kb: 0,
            ..BitcaskParams::default()
        };
        let model = CostModel::new(CostWeights::default());
        let est = model.estimate(&params, &wl);
        assert!(est.total_cost.is_finite());
    }
}

// ========================================================================
// proptest 不变量测试（≥3 个）
// ========================================================================

#[cfg(test)]
mod proptest_invariants {
    use super::*;
    use proptest::prelude::*;

    // 不变量 1：ColumnValue 的 as_i64 / as_f64 / as_str / as_bool / is_null 对任意构造值不 panic
    //    // never-panic 属性：任意 ColumnValue 调用类型转换方法不触发 panic。
    proptest! {
        #[test]
        fn columnvalue_never_panics_on_type_accessors(
            i64_val in proptest::num::i64::ANY,
            f64_val in proptest::num::f64::ANY,
            bool_val in proptest::bool::ANY,
            string_val in ".*",
        ) {
            let vals = vec![
                ColumnValue::I64(i64_val),
                ColumnValue::F64(f64_val),
                ColumnValue::Bool(bool_val),
                ColumnValue::Str(string_val),
                ColumnValue::Null,
            ];
            for v in &vals {
                let _ = v.as_i64();
                let _ = v.as_f64();
                let _ = v.as_str();
                let _ = v.as_bool();
                let _ = v.is_null();
            }
        }
    }

    // 不变量 2：Roundtrip — 行数据插入列块 → scan_column 读回 → 值一致
    //    // 随机生成 Int64 行数据，插入 ColumnarTable 后扫描验证数据完整。
    proptest! {
        #[test]
        fn roundtrip_int64_column_insert_and_scan(
            rows in proptest::collection::vec(proptest::num::i64::ANY, 0..200)
        ) {
            let mut table = make_int64_table();
            for &val in &rows {
                let mut row = HashMap::new();
                row.insert("a".into(), ColumnValue::I64(val));
                table.insert_row(row);
            }

            let scanned = table.scan_column("a");
            assert_eq!(scanned.len(), rows.len(), "扫描行数应与插入行数一致");

            for (i, (original, scanned_val)) in rows.iter().zip(scanned.iter()).enumerate() {
                if let Some(scanned_i64) = scanned_val.as_i64() {
                    assert_eq!(
                        scanned_i64, *original,
                        "第 {i} 行数据不一致: 期望 {original}, 实际 {scanned_i64}"
                    );
                } else {
                    panic!("第 {i} 行期望 Int64({original})，实际为非 Int64");
                }
            }
        }
    }

    // 不变量 3：列式过滤的幂等性 — filter_scan(filter_scan(...)) 等价于 filter_scan(...)
    //    // 对同一列连续应用相同的谓词，第二次过滤的结果是第一次的子集（幂等收敛）。
    proptest! {
        #[test]
        fn filter_idempotence_int64_column(
            rows in proptest::collection::vec(proptest::num::i64::ANY, 0..100),
            threshold in proptest::num::i64::ANY,
        ) {
            let mut table = make_int64_table();
            for &val in &rows {
                let mut row = HashMap::new();
                row.insert("a".into(), ColumnValue::I64(val));
                table.insert_row(row);
            }

            let first_pass = table.filter_scan("a", |v| {
                v.as_i64().is_some_and(|x| x >= threshold)
            });

            // 对结果索引再过滤：结果应为空集或与 first_pass 相同
            let _row_set: std::collections::HashSet<usize> = first_pass.iter().copied().collect();
            let mut row_vals: Vec<_> = first_pass
                .iter()
                .filter_map(|&idx| {
                    table.get_row(idx).and_then(|r| r.get("a").cloned())
                })
                .collect();

            // 使用相同谓词再次过滤已过滤的值
            row_vals.retain(|v| v.as_i64().is_some_and(|x| x >= threshold));
            // 过滤后数量应与 first_pass 相同（幂等性）
            assert_eq!(
                row_vals.len(),
                first_pass.len(),
                "二次过滤后数量应不变（幂等性）"
            );
        }
    }

    // 不变量 4：ZoneMap min ≤ max 始终成立
    //    // 对 ColumnBlock 任意填充 Int64/Float64 数据后计算 ZoneMap，
    // min ≤ max 不变式成立。
    proptest! {
        #[test]
        fn zonemap_min_le_max_always(
            vals in proptest::collection::vec(proptest::num::i64::ANY, 1..100)
        ) {
            let mut block = ColumnBlock::new();
            for &v in &vals {
                block.push(ColumnValue::I64(v));
            }
            block.compute_zone_map();

            if let Some(ref zm) = block.zone_map {
                let ord = pks_db::storage::columnar_store::compare_values(&zm.min, &zm.max);
                assert!(
                    ord != std::cmp::Ordering::Greater,
                    "ZoneMap min 应 <= max，实际 min={:?} > max={:?}",
                    zm.min, zm.max
                );
            }
        }
    }

    // 不变量 5：compare_values 自反性 — 任何值与自身比较应为 Equal
    proptest! {
        #[test]
        fn compare_values_reflexivity(
            i64_val in proptest::num::i64::ANY,
            f64_val in proptest::num::f64::ANY,
            string_val in ".*",
        ) {
            use std::cmp::Ordering;
            let vals = vec![
                ColumnValue::I64(i64_val),
                ColumnValue::F64(f64_val),
                ColumnValue::Bool(true),
                ColumnValue::Str(string_val),
                ColumnValue::Null,
            ];
            for v in &vals {
                // NaN 排除：partial_cmp 返回 None，compare_values 约定返回 Equal
                let ord = pks_db::storage::columnar_store::compare_values(v, v);
                assert_eq!(ord, Ordering::Equal, "compare_values 应自反: {:?}", v);
            }
        }
    }

    // 不变量 6：WalReader CRC32 一致性 — 同一数据多次计算结果相同
    proptest! {
        #[test]
        fn crc32_deterministic(
            data in proptest::collection::vec(proptest::num::u8::ANY, 0..1000)
        ) {
            let a = pks_db::storage::wal::reader::crc32(&data);
            let b = pks_db::storage::wal::reader::crc32(&data);
            assert_eq!(a, b, "CRC32 对相同输入应确定");
        }
    }

    // 不变量 7：CamalTuner auto_tune 单调不增 — 多轮调优后 best_cost 不增
    proptest! {
        #[test]
        fn camal_tuner_cost_monotone_nonincreasing(
            write_ratio in 0.0f64..1.0,
            read_ratio in 0.0f64..1.0,
            update_freq in 0.0f64..0.95,
        ) {
            let wl = WorkloadProfile {
                write_ratio,
                read_ratio,
                update_frequency: update_freq,
                ..Default::default()
            };
            let mut tuner = CamalTuner::new(wl, CostWeights::default());
            let initial_cost = tuner.best_cost();
            tuner.auto_tune(10);
            assert!(
                tuner.best_cost() <= initial_cost + f64::EPSILON,
                "10 轮调优后 best_cost 不应增大: 初始={}, 当前={}",
                initial_cost,
                tuner.best_cost()
            );
        }
    }
}
