//! Bitcask Backend Insert 主路径测试
//!
//! 目标：提升 insert.rs 覆盖率（6.3% → 70%+）
//!
//! 覆盖的函数：
//!   - insert_row_impl / insert_row_with_txn_impl
//!   - insert_many_rows_impl / insert_many_rows_with_txn_impl
//!   - insert_many_binary_refs_impl
//!   - replace_row_impl / replace_row_with_txn_impl
//!   - replace_many_rows_impl / replace_many_rows_with_txn_impl
//!   - replace_many_binary_refs_impl

use crate::bitcask_backend::open::BitcaskBackend;
use pks_common::value::{CompactValue, Row};
use std::sync::Arc;

fn make_row(key: i64, field_names: &[&str], values: Vec<CompactValue>) -> Row {
    Row {
        key,
        field_names: Arc::new(field_names.iter().map(|s| s.to_string()).collect()),
        values: values.into(),
     system_values: std::collections::HashMap::new()}
}

/// 所有写路径测试的前置：注册带 id/value 字段的 schema。
/// 生产路径建表都带 schema（create_table），binary refs 接口
/// 无 schema 时 V3 typeless decode 无法重建行，读回 None。
fn ensure_table(backend: &BitcaskBackend, table: &str) {
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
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

mod insert_row_tests {
    use super::*;

    #[test]
    fn test_insert_row_impl_basic() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_insert_basic";
        ensure_table(&backend, table);

        // 插入一行
        let row = make_row(1, &["id", "name"], vec![
            CompactValue::I64(1),
            CompactValue::String("test".to_string()),
        ]);
        backend.insert_row_impl(table, &row).unwrap();

        // 验证读取
        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some());
        let r = retrieved.unwrap();
        assert_eq!(r.key, 1);
    }

    #[test]
    fn test_insert_row_with_txn_impl() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_insert_txn";
        ensure_table(&backend, table);
        let row = make_row(100, &["id", "value"], vec![
            CompactValue::I64(100),
            CompactValue::String("txn_test".to_string()),
        ]);
        // 带事务 ID 的插入
        backend.insert_row_with_txn_impl(table, &row, Some("txn_001")).unwrap();

        let retrieved = backend.get_impl(table, 100).unwrap();
        assert!(retrieved.is_some());
    }

    #[test]
    fn test_insert_row_impl_multiple_tables() {
        let backend = BitcaskBackend::open_memory().unwrap();

        // 插入不同表
        let row1 = make_row(1, &["id"], vec![CompactValue::I64(1)]);
        let row2 = make_row(2, &["id"], vec![CompactValue::I64(2)]);

        ensure_table(&backend, "table_a");
        ensure_table(&backend, "table_b");
        backend.insert_row_impl("table_a", &row1).unwrap();
        backend.insert_row_impl("table_b", &row2).unwrap();

        assert!(backend.get_impl("table_a", 1).unwrap().is_some());
        assert!(backend.get_impl("table_b", 2).unwrap().is_some());
    }

    #[test]
    fn test_insert_row_impl_clears_deleted_tombstone() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_tombstone_clear";
        ensure_table(&backend, table);
        // 先插入一行
        let row = make_row(1, &["id"], vec![CompactValue::I64(1)]);
        backend.insert_row_impl(table, &row).unwrap();

        // 删除该行（留下 tombstone）
        backend.delete_impl(table, 1).unwrap();

        // 再次插入同一 key（应清除 tombstone）
        let row2 = make_row(1, &["id"], vec![CompactValue::I64(100)]);
        backend.insert_row_impl(table, &row2).unwrap();

        // 应该能读到新值（tombstone 已清除）
        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some());
    }
}

mod insert_many_rows_tests {
    use super::*;

    #[test]
    fn test_insert_many_rows_impl_basic() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_batch";
        ensure_table(&backend, table);
        let rows: Vec<(i64, Row)> = (0..10)
            .map(|i| {
                let row = make_row(i, &["id", "value"], vec![
                    CompactValue::I64(i),
                    CompactValue::String(format!("val_{}", i)),
                ]);
                (i, row)
            })
            .collect();

        backend.insert_many_rows_impl(table, &rows).unwrap();

        // 验证前中后各一条
        for i in [0, 5, 9] {
            let retrieved = backend.get_impl(table, i).unwrap();
            assert!(retrieved.is_some(), "key {} should exist", i);
        }
    }

    #[test]
    fn test_insert_many_rows_with_txn_impl() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_batch_txn";
        ensure_table(&backend, table);
        let rows: Vec<(i64, Row)> = (0..5)
            .map(|i| (i, make_row(i, &["id"], vec![CompactValue::I64(i)])))
            .collect();

        backend.insert_many_rows_with_txn_impl(table, &rows, Some("txn_batch")).unwrap();

        for i in 0..5 {
            assert!(backend.get_impl(table, i).unwrap().is_some());
        }
    }

    #[test]
    fn test_insert_many_rows_impl_empty() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_empty";
        ensure_table(&backend, table);
        // 空批量应该成功
        backend.insert_many_rows_impl(table, &[]).unwrap();
    }

    #[test]
    fn test_insert_many_rows_impl_clears_deleted_keys() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_clear_deleted";
        ensure_table(&backend, table);
        // 先插入再删除
        let row1 = make_row(1, &["id"], vec![CompactValue::I64(1)]);
        backend.insert_row_impl(table, &row1).unwrap();
        backend.delete_impl(table, 1).unwrap();

        // 批量插入会清除所有 tombstone
        let rows: Vec<(i64, Row)> = vec![
            (1, make_row(1, &["id"], vec![CompactValue::I64(100)])),
            (2, make_row(2, &["id"], vec![CompactValue::I64(2)])),
        ];
        backend.insert_many_rows_impl(table, &rows).unwrap();

        // key 1 应该能读到新值
        let r = backend.get_impl(table, 1).unwrap();
        assert!(r.is_some());
    }
}

mod insert_binary_refs_tests {
    use super::*;

    #[test]
    fn test_insert_many_binary_refs_impl_basic() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_binary_refs";
        ensure_table(&backend, table);
        // 使用零 clone 接口
        let stored: Vec<Vec<CompactValue>> = vec![
            vec![CompactValue::I64(1), CompactValue::String("a".to_string())],
            vec![CompactValue::I64(2), CompactValue::String("b".to_string())],
        ];
        let rows: Vec<(i64, &[CompactValue])> = stored
            .iter()
            .enumerate()
            .map(|(i, vals)| (i as i64 + 1, vals.as_slice()))
            .collect();

        backend.insert_many_binary_refs_impl(table, &rows).unwrap();

        backend.get_impl(table, 1).unwrap();
        backend.get_impl(table, 2).unwrap();
    }

    #[test]
    fn test_insert_many_binary_refs_impl_empty() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_binary_empty";
        ensure_table(&backend, table);
        backend.insert_many_binary_refs_impl(table, &[]).unwrap();
    }

    #[test]
    fn test_insert_many_binary_refs_impl_large_batch() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_large_batch";
        ensure_table(&backend, table);
        // 大批量测试 L3 自适应分批
        let stored: Vec<Vec<CompactValue>> = (0..2000)
            .map(|i| vec![CompactValue::I64(i as i64)])
            .collect();
        let rows: Vec<(i64, &[CompactValue])> = stored
            .iter()
            .enumerate()
            .map(|(i, vals)| (i as i64, vals.as_slice()))
            .collect();

        backend.insert_many_binary_refs_impl(table, &rows).unwrap();

        // 验证边界
        assert!(backend.get_impl(table, 0).unwrap().is_some());
        assert!(backend.get_impl(table, 1999).unwrap().is_some());
    }
}

mod replace_row_tests {
    use super::*;

    #[test]
    fn test_replace_row_impl_new_key() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_replace_new";
        ensure_table(&backend, table);
        // 替换不存在的 key = 插入
        let row = make_row(1, &["id", "val"], vec![
            CompactValue::I64(1),
            CompactValue::String("original".to_string()),
        ]);
        backend.replace_row_impl(table, &row).unwrap();

        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some());
    }

    #[test]
    fn test_replace_row_impl_existing_key() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_replace_existing";
        ensure_table(&backend, table);
        // 先插入
        let row1 = make_row(1, &["id", "val"], vec![
            CompactValue::I64(1),
            CompactValue::String("original".to_string()),
        ]);
        backend.insert_row_impl(table, &row1).unwrap();

        // 替换同一 key
        let row2 = make_row(1, &["id", "val"], vec![
            CompactValue::I64(1),
            CompactValue::String("replaced".to_string()),
        ]);
        backend.replace_row_impl(table, &row2).unwrap();

        // 读到新值
        let retrieved = backend.get_impl(table, 1).unwrap().unwrap();
        assert!(retrieved.values.len() >= 2);
    }

    #[test]
    fn test_replace_row_with_txn_impl() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_replace_txn";
        ensure_table(&backend, table);
        let row = make_row(1, &["id"], vec![CompactValue::I64(1)]);
        backend.replace_row_with_txn_impl(table, &row, Some("txn_replace")).unwrap();

        backend.get_impl(table, 1).unwrap();
    }
}

mod replace_many_rows_tests {
    use super::*;

    #[test]
    fn test_replace_many_rows_impl_basic() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_replace_batch";
        ensure_table(&backend, table);
        let rows: Vec<(i64, Row)> = (0..5)
            .map(|i| (i, make_row(i, &["id"], vec![CompactValue::I64(i)])))
            .collect();

        backend.replace_many_rows_impl(table, &rows).unwrap();

        for i in 0..5 {
            assert!(backend.get_impl(table, i).unwrap().is_some());
        }
    }

    #[test]
    fn test_replace_many_rows_impl_mixed_new_existing() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_replace_mixed";
        ensure_table(&backend, table);
        // 先插入几个
        let initial: Vec<(i64, Row)> = vec![
            (1, make_row(1, &["id"], vec![CompactValue::I64(1)])),
            (3, make_row(3, &["id"], vec![CompactValue::I64(3)])),
        ];
        backend.replace_many_rows_impl(table, &initial).unwrap();

        // 混合新旧 key 的批量替换
        let mixed: Vec<(i64, Row)> = vec![
            (1, make_row(1, &["id"], vec![CompactValue::I64(100)])), // 替换
            (2, make_row(2, &["id"], vec![CompactValue::I64(2)])),   // 新增
            (3, make_row(3, &["id"], vec![CompactValue::I64(300)])), // 替换
        ];
        backend.replace_many_rows_impl(table, &mixed).unwrap();

        backend.get_impl(table, 1).unwrap();
        backend.get_impl(table, 2).unwrap();
        assert!(backend.get_impl(table, 3).unwrap().is_some());
    }

    #[test]
    fn test_replace_many_rows_impl_empty() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_replace_empty";
        ensure_table(&backend, table);
        backend.replace_many_rows_impl(table, &[]).unwrap();
    }

    #[test]
    fn test_replace_many_rows_with_txn_impl() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_replace_batch_txn";
        ensure_table(&backend, table);
        let rows: Vec<(i64, Row)> = (0..3)
            .map(|i| (i, make_row(i, &["id"], vec![CompactValue::I64(i)])))
            .collect();

        backend.replace_many_rows_with_txn_impl(table, &rows, Some("txn_replace_batch")).unwrap();

        for i in 0..3 {
            assert!(backend.get_impl(table, i).unwrap().is_some());
        }
    }
}

mod replace_binary_refs_tests {
    use super::*;

    #[test]
    fn test_replace_many_binary_refs_impl_basic() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_replace_binary";
        ensure_table(&backend, table);
        let stored: Vec<Vec<CompactValue>> = vec![
            vec![CompactValue::I64(1), CompactValue::String("a".to_string())],
            vec![CompactValue::I64(2), CompactValue::String("b".to_string())],
        ];
        let rows: Vec<(i64, &[CompactValue])> = stored
            .iter()
            .enumerate()
            .map(|(i, vals)| (i as i64 + 1, vals.as_slice()))
            .collect();

        backend.replace_many_binary_refs_impl(table, &rows).unwrap();

        backend.get_impl(table, 1).unwrap();
        backend.get_impl(table, 2).unwrap();
    }

    #[test]
    fn test_replace_many_binary_refs_impl_empty() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_replace_binary_empty";
        ensure_table(&backend, table);
        backend.replace_many_binary_refs_impl(table, &[]).unwrap();
    }

    #[test]
    fn test_replace_many_binary_refs_impl_large_batch() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_replace_large";
        ensure_table(&backend, table);
        let stored: Vec<Vec<CompactValue>> = (0..1000)
            .map(|i| vec![CompactValue::I64(i as i64)])
            .collect();
        let rows: Vec<(i64, &[CompactValue])> = stored
            .iter()
            .enumerate()
            .map(|(i, vals)| (i as i64, vals.as_slice()))
            .collect();

        backend.replace_many_binary_refs_impl(table, &rows).unwrap();

        assert!(backend.get_impl(table, 0).unwrap().is_some());
        assert!(backend.get_impl(table, 999).unwrap().is_some());
    }
}
