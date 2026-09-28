//! scan 路径测试（basic_scan.rs 基线 22%、get.rs 27.8%）
//!
//! scan_impl 用 deserialize_row_prepared（V2/V3/自描述统一），与 R1 修的
//! range_scan 不同族，需独立验证。

use crate::bitcask_backend::open::BitcaskBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::{CompactValue, Row};
use std::collections::HashMap;
use std::sync::Arc;

fn ensure_table(backend: &BitcaskBackend, table: &str) {
    let entity = EntityDef {
        table_name: table.to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "value".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    backend.create_table(&entity).unwrap();
}

/// 用 insert_row_impl 写入（schema 表 → V3 格式，验证统一解码路径）
fn insert_rows(backend: &BitcaskBackend, table: &str, keys: &[i64]) {
    for &k in keys {
        let row = Row {
            key: k,
            field_names: Arc::new(vec!["id".to_string(), "value".to_string()]),
            values: vec![
                CompactValue::I64(k),
                CompactValue::String(format!("v{}", k)),
            ]
            .into(),
         system_values: std::collections::HashMap::new()};
        backend.insert_row_impl(table, &row).unwrap();
    }
}

mod scan_tests {
    use super::*;

    #[test]
    fn scan_impl_returns_all_rows_sorted() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "scan_all";
        ensure_table(&backend, table);

        // 乱序写入，验证排序输出
        insert_rows(&backend, table, &[5, 1, 3, 2, 4]);

        let rows = backend.scan_impl(table).unwrap();
        assert_eq!(rows.len(), 5);
        let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
        assert_eq!(keys, vec![1, 2, 3, 4, 5]);
        // V3 解码后值正确
        assert_eq!(rows[0].values[1], CompactValue::String("v1".to_string()));
    }

    #[test]
    fn scan_impl_empty_table() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "scan_empty";
        ensure_table(&backend, table);
        let rows = backend.scan_impl(table).unwrap();
        assert!(rows.is_empty());
    }

    #[test]
    fn scan_impl_reflects_delete() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "scan_del";
        ensure_table(&backend, table);
        insert_rows(&backend, table, &[1, 2, 3]);

        backend.delete_impl(table, 2).unwrap();
        let rows = backend.scan_impl(table).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.iter().map(|r| r.key).collect::<Vec<_>>(), vec![1, 3]);
    }

    #[test]
    fn scan_projected_impl_selects_columns() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "scan_proj";
        ensure_table(&backend, table);
        insert_rows(&backend, table, &[1, 2]);

        let rows = backend
            .scan_projected_impl(table, &["value".to_string()])
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].field_names.as_ref(), &["value".to_string()]);
    }

    #[test]
    fn scan_raw_impl_returns_bytes() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "scan_raw";
        ensure_table(&backend, table);
        insert_rows(&backend, table, &[1]);

        let raw = backend.scan_raw_impl(table).unwrap();
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0].0, 1);
        assert!(!raw[0].1.is_empty());

        let fmt = backend.scan_raw_fmt_impl(table).unwrap();
        assert_eq!(fmt.len(), 1);
        assert_eq!(fmt[0].0, 1);
    }

    /// trait 层 scan（走 StorageBackend::scan → scan_impl）
    #[test]
    fn trait_scan_roundtrip() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "trait_scan";
        ensure_table(&backend, table);
        insert_rows(&backend, table, &[1, 2]);

        let rows = backend.scan(table).unwrap();
        assert_eq!(rows.len(), 2);
    }
}

mod get_tests {
    use super::*;

    #[test]
    fn get_impl_hit_and_miss() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "get_hm";
        ensure_table(&backend, table);
        insert_rows(&backend, table, &[1]);

        assert!(backend.get_impl(table, 1).unwrap().is_some());
        assert!(backend.get_impl(table, 999).unwrap().is_none());
    }

    #[test]
    fn get_impl_missing_table_is_none_not_err() {
        let backend = BitcaskBackend::open_memory().unwrap();
        // 从未建过的表 → NamespaceNotFound 被转译为 Ok(None)
        assert!(backend.get_impl("never_created", 1).unwrap().is_none());
    }

    #[test]
    fn get_impl_after_delete_is_none() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "get_del";
        ensure_table(&backend, table);
        insert_rows(&backend, table, &[1]);
        backend.delete_impl(table, 1).unwrap();
        assert!(backend.get_impl(table, 1).unwrap().is_none());
    }

    #[test]
    fn get_raw_impl_returns_sealed_bytes() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "get_raw";
        ensure_table(&backend, table);
        insert_rows(&backend, table, &[7]);

        let raw = backend.get_raw_impl(table, 7).unwrap();
        assert!(raw.is_some());
        assert!(!raw.unwrap().is_empty());
        assert!(backend.get_raw_impl(table, 8).unwrap().is_none());
    }

    /// trait 层 get / get_raw
    #[test]
    fn trait_get_roundtrip() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "trait_get";
        ensure_table(&backend, table);
        insert_rows(&backend, table, &[1]);

        let row = backend.get(table, 1).unwrap().unwrap();
        assert_eq!(row.key, 1);
        assert!(backend.get(table, 2).unwrap().is_none());

        // trait update（HashMap 接口）后 get 能读到
        let mut m = HashMap::new();
        m.insert("value".to_string(), serde_json::json!("upd"));
        backend.update(table, 1, m).unwrap();
        let row2 = backend.get(table, 1).unwrap().unwrap();
        assert_eq!(row2.values[1], CompactValue::String("upd".to_string()));
    }
}
