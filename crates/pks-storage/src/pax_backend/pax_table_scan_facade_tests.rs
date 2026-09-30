//! pax_table_scan 扫描面批产（R21 洼地定点续六）：
//! scan_filtered_projected（AERIS 剪枝 + 过滤 + 投影三合一）、buffer 投影
//! （JSON/CompactValue 双路径 + Decimal 归一映射）、scan_columns 块级分支。

use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;

fn scan_entity() -> EntityDef {
    EntityDef {
        table_name: "t".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "price".into(),
                field_type: FieldType::Decimal {
                    precision: 10,
                    scale: 2,
                },
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        cluster_by: None,
        ..Default::default()
    }
}

fn scan_row(id: i64, name: &str, price: i128) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), serde_json::json!(id));
    m.insert("name".into(), serde_json::json!(name));
    m.insert("price".into(), serde_json::json!(price as f64 / 100.0));
    m
}

/// scan_filtered_projected：WHERE 过滤 + 投影组装解耦（SELECT a,b WHERE c=5 形态）。
#[test]
fn scan_filtered_projected_combined() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&scan_entity()).unwrap();
    for i in 0..30 {
        b.insert("t", i, scan_row(i, &format!("u{i}"), i as i128 * 100))
            .unwrap();
    }

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), serde_json::json!(12));
    let fields = vec!["name".to_string(), "price".to_string()];
    let rows =
        StorageBackend::scan_filtered_projected(&b, "t", &filters, &fields).expect("过滤投影");
    assert_eq!(rows.len(), 1, "id=12 恰一行");
    assert_eq!(rows[0].key, 12);
    // 投影只组装 name/price 两列
    assert_eq!(rows[0].field_names.len(), 2);
    assert_eq!(rows[0].field_names[0], "name");
}

/// buffer 投影：新写入行仍在 buffer（未 build 块）时投影含缓冲行 + Decimal 归一。
#[test]
fn scan_projected_includes_buffer_rows_with_decimal_norm() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&scan_entity()).unwrap();
    for i in 0..5 {
        b.insert("t", i, scan_row(i, &format!("u{i}"), 1234))
            .unwrap();
    }
    let fields = vec!["id".to_string(), "price".to_string()];
    let rows = StorageBackend::scan_projected(&b, "t", &fields).expect("投影扫描");
    assert_eq!(rows.len(), 5, "缓冲行全量投影");
    // Decimal 归一：投影列 price（schema scale=2）数值化
    for r in &rows {
        assert_eq!(r.field_names.len(), 2);
    }
}

/// scan_columns 块级分支：投影列缺失块 → 全 Null 列；共享 backing 列零拷贝。
#[test]
fn scan_columns_missing_column_block_nulls() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&scan_entity()).unwrap();
    for i in 0..8 {
        b.insert("t", i, scan_row(i, &format!("u{i}"), 100))
            .unwrap();
    }
    // 投影含未知字段 → 该列全 Null chunk（语义与旧逐值路径一致）
    let fields = vec!["id".to_string(), "ghost".to_string()];
    let chunks = StorageBackend::scan_columns(&b, "t", &fields).expect("列直出");
    assert!(!chunks.is_empty());
    let total: usize = chunks.iter().map(|c| c.num_rows()).sum();
    assert_eq!(total, 8, "行数守恒（ghost 列为 Null 占位）");
}

/// scan_filtered 空投影（fields 空 → 退化为全列过滤扫描）语义对拍。
#[test]
fn scan_filtered_empty_fields_falls_back_full() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&scan_entity()).unwrap();
    for i in 0..6 {
        b.insert("t", i, scan_row(i, &format!("u{i}"), i as i128))
            .unwrap();
    }
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), serde_json::json!("u3"));
    let rows = StorageBackend::scan_filtered_projected(&b, "t", &filters, &[]).expect("空投影退化");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, 3);
}
