/// 列存存储引擎测试
use std::collections::HashMap;

use pks_db::storage::columnar_store::{
    Aggregation, BLOCK_SIZE, BlockStats, ColumnBlock, ColumnDef, ColumnType, ColumnValue,
    ColumnarManager, ColumnarSchema, ColumnarTable, Encoding, ZoneMap,
};

fn make_schema(table: &str) -> ColumnarSchema {
    ColumnarSchema {
        table_name: table.into(),
        columns: vec![
            ColumnDef {
                name: "id".into(),
                col_type: ColumnType::I64,
                nullable: false,
                dim: None,
            },
            ColumnDef {
                name: "name".into(),
                col_type: ColumnType::Str,
                nullable: true,
                dim: None,
            },
            ColumnDef {
                name: "score".into(),
                col_type: ColumnType::F64,
                nullable: true,
                dim: None,
            },
            ColumnDef {
                name: "active".into(),
                col_type: ColumnType::Bool,
                nullable: true,
                dim: None,
            },
        ],
    }
}

fn insert_test_data(table: &mut ColumnarTable, n: usize) {
    for i in 0..n {
        let mut row = HashMap::new();
        row.insert("id".into(), ColumnValue::I64(i as i64));
        row.insert("name".into(), ColumnValue::Str(format!("user_{}", i)));
        row.insert("score".into(), ColumnValue::F64(i as f64 * 1.5));
        row.insert("active".into(), ColumnValue::Bool(i % 2 == 0));
        table.insert_row(row);
    }
}

#[test]
fn test_column_value_types() {
    let v = ColumnValue::I64(42);
    assert_eq!(v.as_i64(), Some(42));
    assert!(v.as_str().is_none());

    let v = ColumnValue::Str("hello".into());
    assert_eq!(v.as_str(), Some("hello"));

    assert!(ColumnValue::Null.is_null());
}

#[test]
fn test_insert_and_scan() {
    let mut table = ColumnarTable::new(make_schema("test"));
    insert_test_data(&mut table, 100);

    let ids = table.scan_column("id");
    assert_eq!(ids.len(), 100);
    assert_eq!(ids[0], ColumnValue::I64(0));
    assert_eq!(ids[99], ColumnValue::I64(99));
}

#[test]
fn test_get_row() {
    let mut table = ColumnarTable::new(make_schema("test"));
    insert_test_data(&mut table, 10);

    let row = table.get_row(5).unwrap();
    assert_eq!(row.get("id").unwrap().as_i64(), Some(5));
    assert_eq!(row.get("name").unwrap().as_str(), Some("user_5"));
}

#[test]
fn test_get_row_out_of_bounds() {
    let mut table = ColumnarTable::new(make_schema("test"));
    insert_test_data(&mut table, 5);
    assert!(table.get_row(10).is_none());
}

#[test]
fn test_filter_scan() {
    let mut table = ColumnarTable::new(make_schema("test"));
    insert_test_data(&mut table, 100);

    let filtered = table.filter_scan("id", |v| {
        if let Some(n) = v.as_i64() {
            n >= 50
        } else {
            false
        }
    });
    assert_eq!(filtered.len(), 50);
    assert_eq!(filtered[0], 50);
}

#[test]
fn test_aggregate_count() {
    let mut table = ColumnarTable::new(make_schema("test"));
    insert_test_data(&mut table, 50);

    let count = table.aggregate("id", &Aggregation::Count).unwrap();
    assert_eq!(count.as_i64(), Some(50));
}

#[test]
fn test_aggregate_sum() {
    let mut table = ColumnarTable::new(make_schema("test"));
    insert_test_data(&mut table, 10);

    let sum = table.aggregate("id", &Aggregation::Sum).unwrap();
    assert_eq!(sum.as_f64(), Some(45.0)); // 0+1+...+9
}

#[test]
fn test_aggregate_avg() {
    let mut table = ColumnarTable::new(make_schema("test"));
    insert_test_data(&mut table, 10);

    let avg = table.aggregate("id", &Aggregation::Avg).unwrap();
    assert_eq!(avg.as_f64(), Some(4.5));
}

#[test]
fn test_aggregate_min_max() {
    let mut table = ColumnarTable::new(make_schema("test"));
    insert_test_data(&mut table, 100);

    let min = table.aggregate("score", &Aggregation::Min).unwrap();
    assert_eq!(min.as_f64(), Some(0.0));

    let max = table.aggregate("score", &Aggregation::Max).unwrap();
    assert_eq!(max.as_f64(), Some(148.5));
}

#[test]
fn test_aggregate_count_distinct() {
    let mut table = ColumnarTable::new(make_schema("test"));
    insert_test_data(&mut table, 10);

    let distinct = table
        .aggregate("active", &Aggregation::CountDistinct)
        .unwrap();
    assert_eq!(distinct.as_i64(), Some(2)); // true + false
}

#[test]
fn test_zone_map() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::I64(10));
    block.push(ColumnValue::I64(20));
    block.push(ColumnValue::I64(30));
    block.compute_zone_map();

    let zm = block.zone_map.as_ref().unwrap();
    assert_eq!(zm.min, ColumnValue::I64(10));
    assert_eq!(zm.max, ColumnValue::I64(30));
    assert_eq!(zm.null_count, 0);
    assert_eq!(zm.distinct_count, 3);
}

#[test]
fn test_zone_map_with_nulls() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::I64(5));
    block.push(ColumnValue::Null);
    block.push(ColumnValue::I64(15));
    block.compute_zone_map();

    let zm = block.zone_map.as_ref().unwrap();
    assert_eq!(zm.null_count, 1);
    assert_eq!(zm.distinct_count, 2); // Int64(5) + Int64(15)
}

#[test]
fn test_zone_map_range_check() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::I64(10));
    block.push(ColumnValue::I64(50));
    block.compute_zone_map();

    let zm = block.zone_map.as_ref().unwrap();
    assert!(zm.overlaps_range(&ColumnValue::I64(40), &ColumnValue::I64(60)));
    assert!(!zm.overlaps_range(&ColumnValue::I64(60), &ColumnValue::I64(100)));
}

#[test]
fn test_auto_encoding_rle() {
    let mut block = ColumnBlock::new();
    // 大量重复值 → 应选 RLE
    for _ in 0..100 {
        block.push(ColumnValue::I64(42));
    }
    block.auto_encode();
    assert!(matches!(block.encoding, Encoding::RLE { .. }));
}

#[test]
fn test_auto_encoding_plain() {
    let mut block = ColumnBlock::new();
    // 每个值不同 → 应选 Plain
    for i in 0..100 {
        block.push(ColumnValue::I64(i));
    }
    block.auto_encode();
    assert!(matches!(
        block.encoding,
        Encoding::Plain | Encoding::BitPacked { .. }
    ));
}

#[test]
fn test_auto_encoding_dictionary() {
    let mut block = ColumnBlock::new();
    // 少量不同字符串大量重复 → 应选 Dictionary
    let words = ["hello", "world", "test"];
    for i in 0..100 {
        block.push(ColumnValue::Str(words[i % 3].into()));
    }
    block.auto_encode();
    assert!(matches!(block.encoding, Encoding::Dictionary { .. }));
}

#[test]
fn test_multi_block_data() {
    let mut table = ColumnarTable::new(make_schema("test"));
    // 插入超过 BLOCK_SIZE 的数据
    insert_test_data(&mut table, BLOCK_SIZE + 100);

    assert_eq!(table.row_count(), BLOCK_SIZE + 100);

    // 验证跨块读取
    let row = table.get_row(BLOCK_SIZE + 50).unwrap();
    assert_eq!(
        row.get("id").unwrap().as_i64(),
        Some((BLOCK_SIZE + 50) as i64)
    );
}

#[test]
fn test_finalize() {
    let mut table = ColumnarTable::new(make_schema("test"));
    insert_test_data(&mut table, 50);
    table.finalize();

    let stats = table.column_stats("id");
    assert!(!stats.is_empty());
    assert!(stats[0].zone_map.is_some());
}

#[test]
fn test_columnar_manager() {
    let mut mgr = ColumnarManager::new();
    mgr.create_table(make_schema("users"));
    {
        let table = mgr.get_table_mut("users").unwrap();
        insert_test_data(table, 10);
    }

    assert!(mgr.list_tables().contains(&"users"));
    let table = mgr.get_table("users").unwrap();
    assert_eq!(table.row_count(), 10);
}

#[test]
fn test_null_handling() {
    let mut table = ColumnarTable::new(ColumnarSchema {
        table_name: "nullable".into(),
        columns: vec![ColumnDef {
            name: "val".into(),
            col_type: ColumnType::I64,
            nullable: true,
            dim: None,
        }],
    });
    table.insert_row(HashMap::from([("val".into(), ColumnValue::I64(10))]));
    table.insert_row(HashMap::from([("val".into(), ColumnValue::Null)]));
    table.insert_row(HashMap::from([("val".into(), ColumnValue::I64(30))]));

    let count = table.aggregate("val", &Aggregation::CountNonNull).unwrap();
    assert_eq!(count.as_i64(), Some(2));
}

#[test]
fn test_filter_bool_column() {
    let mut table = ColumnarTable::new(make_schema("test"));
    insert_test_data(&mut table, 10);

    let active_rows = table.filter_scan("active", |v| v.as_bool().unwrap_or(false));
    assert_eq!(active_rows.len(), 5); // 0, 2, 4, 6, 8
}

#[test]
fn test_batch_insert() {
    let mut table = ColumnarTable::new(make_schema("test"));
    let rows: Vec<HashMap<String, ColumnValue>> = (0..50)
        .map(|i| {
            HashMap::from([
                ("id".into(), ColumnValue::I64(i)),
                ("name".into(), ColumnValue::Str(format!("batch_{}", i))),
                ("score".into(), ColumnValue::F64(i as f64)),
                ("active".into(), ColumnValue::Bool(true)),
            ])
        })
        .collect();
    table.insert_batch(rows);
    assert_eq!(table.row_count(), 50);
}

#[test]
fn test_block_stats() {
    let mut table = ColumnarTable::new(make_schema("test"));
    insert_test_data(&mut table, 50);
    table.finalize();

    let stats = table.column_stats("score");
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0].row_count, 50);
    assert!(stats[0].zone_map.is_some());
}
