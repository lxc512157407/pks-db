use super::*;
use std::collections::HashMap as Map;

fn schema() -> ColumnarSchema {
    ColumnarSchema {
        table_name: "t".into(),
        columns: vec![
            ColumnDef { name: "id".into(), col_type: ColumnType::I64, nullable: false, dim: None},
            ColumnDef { name: "score".into(), col_type: ColumnType::F64, nullable: true, dim: None},
        ],
    }
}

fn row(id: i64, score: f64) -> Map<String, ColumnValue> {
    Map::from([
        ("id".to_string(), ColumnValue::I64(id)),
        ("score".to_string(), ColumnValue::F64(score)),
    ])
}

#[test]
fn insert_row_then_scan_column() {
    let mut t = ColumnarTable::new(schema());
    t.insert_row(row(1, 0.5));
    t.insert_row(row(2, 1.5));
    t.insert_row(row(3, 2.5));

    let ids = t.scan_column("id");
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[0], ColumnValue::I64(1));
    assert_eq!(t.scan_column("nope").len(), 0, "未知列空");
}

#[test]
fn get_row_roundtrip_and_bounds() {
    let mut t = ColumnarTable::new(schema());
    for i in 0..5 {
        t.insert_row(row(i, i as f64));
    }
    let r2 = t.get_row(2).unwrap();
    assert_eq!(r2["id"], ColumnValue::I64(2));
    assert_eq!(r2["score"], ColumnValue::F64(2.0));
    assert!(t.get_row(5).is_none(), "越界 None");
    assert!(t.get_row(999).is_none());
}

/// 缺失字段补 Null（schema 对齐语义）
#[test]
fn missing_field_becomes_null() {
    let mut t = ColumnarTable::new(schema());
    t.insert_row(Map::from([("id".to_string(), ColumnValue::I64(1))]));
    let r = t.get_row(0).unwrap();
    assert_eq!(r["score"], ColumnValue::Null, "缺省字段按 Null 填充");
}

/// insert_batch 批量 + get_row 跨块定位
#[test]
fn insert_batch_multi_block_layout() {
    let mut t = ColumnarTable::new(schema());
    let rows: Vec<_> = (0..10).map(|i| row(i, i as f64)).collect();
    t.insert_batch(rows);

    assert_eq!(t.scan_column("id").len(), 10);
    // 跨块定位正确（块行数不均匀时按首列前缀定位）
    assert_eq!(t.get_row(7).unwrap()["id"], ColumnValue::I64(7));
}

/// filter_scan 任意谓词返回全局行号
#[test]
fn filter_scan_global_row_numbers() {
    let mut t = ColumnarTable::new(schema());
    for i in 0..10 {
        t.insert_row(row(i, if i % 2 == 0 { 1.0 } else { 9.0 }));
    }
    let hits = t.filter_scan("score", |v| v.as_f64() == Some(9.0));
    assert_eq!(hits, vec![1, 3, 5, 7, 9], "奇数行命中");
}

/// filter_scan_with_range：闭区间语义
#[test]
fn filter_scan_with_range_closed_interval() {
    let mut t = ColumnarTable::new(schema());
    for i in 0..10 {
        t.insert_row(row(i, i as f64));
    }
    let hits = t.filter_scan_with_range("score", &ColumnValue::F64(2.0), &ColumnValue::F64(4.0));
    assert_eq!(hits, vec![2, 3, 4], "含两端");
}

/// multi_column_filter 交集语义
#[test]
fn multi_column_filter_intersection() {
    let mut t = ColumnarTable::new(schema());
    for i in 0..10 {
        t.insert_row(row(i, i as f64));
    }
    let filters: Vec<ColumnFilter> = vec![
        (
            "id".to_string(),
            Box::new(|v: &ColumnValue| v.as_i64().is_some_and(|n| n >= 3)),
        ),
        (
            "score".to_string(),
            Box::new(|v: &ColumnValue| v.as_f64().is_some_and(|f| f < 6.0)),
        ),
    ];
    let hits = t.multi_column_filter(&filters);
    assert_eq!(hits, vec![3, 4, 5], "id>=3 AND score<6");
}

/// get_column 返回块列表访问器
#[test]
fn get_column_block_accessor() {
    let mut t = ColumnarTable::new(schema());
    t.insert_row(row(1, 1.0));
    let blocks = t.get_column("id").unwrap();
    assert!(!blocks.is_empty());
    assert!(t.get_column("nope").is_none());
}
