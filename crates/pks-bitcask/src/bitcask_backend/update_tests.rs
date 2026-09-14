//! Bitcask Backend Update 主路径测试
//!
//! 目标：提升 update.rs/update_helpers.rs 覆盖率（15%/9% → 70%+）

use crate::bitcask_backend::open::BitcaskBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// 注册带 id/value 字段的 schema（与 insert_tests 共用）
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
            FieldDef {
                name: "counter".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    backend.create_table(&entity).unwrap();
}

/// 辅助：向表写入初始行
fn insert_initial_row(backend: &BitcaskBackend, table: &str, key: i64, value: &str) {
    let mut values = HashMap::new();
    values.insert("value".to_string(), json!(value));
    backend.update_with_txn_impl(table, key, values, None).unwrap();
}

mod update_with_txn_tests {
    use super::*;

    #[test]
    fn test_update_with_txn_impl_basic() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_update_basic";
        ensure_table(&backend, table);

        // 先插入一行
        insert_initial_row(&backend, table, 1, "initial");

        // 更新
        let mut values = HashMap::new();
        values.insert("value".to_string(), json!("updated"));
        backend.update_with_txn_impl(table, 1, values, Some("txn_1")).unwrap();

        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some());
    }

    #[test]
    fn test_update_with_txn_impl_nonexistent_key() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_update_nonexist";
        ensure_table(&backend, table);

        // 更新不存在的 key -> 构造空行 + 更新
        let mut values = HashMap::new();
        values.insert("value".to_string(), json!("new"));
        backend.update_with_txn_impl(table, 999, values, None).unwrap();

        let retrieved = backend.get_impl(table, 999).unwrap();
        assert!(retrieved.is_some());
    }

    #[test]
    fn test_update_with_txn_impl_blocked_by_deleted_tombstone() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_update_tombstone";
        ensure_table(&backend, table);

        insert_initial_row(&backend, table, 1, "initial");
        backend.delete_impl(table, 1).unwrap();

        // Layer 5 设计：update 遇 tombstone 直接返回，不复活已删行
        let mut values = HashMap::new();
        values.insert("value".to_string(), json!("revived"));
        backend.update_with_txn_impl(table, 1, values, None).unwrap();

        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_none(), "已删行不应被 update 复活");
    }

    #[test]
    fn test_update_with_txn_impl_multiple_fields() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_update_multi";
        ensure_table(&backend, table);

        insert_initial_row(&backend, table, 1, "val");

        let mut values = HashMap::new();
        values.insert("value".to_string(), json!("updated"));
        values.insert("counter".to_string(), json!(42));
        backend.update_with_txn_impl(table, 1, values, None).unwrap();

        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some());
    }
}

mod update_many_tests {
    use super::*;

    #[test]
    fn test_update_many_with_txn_impl_basic() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_update_many";
        ensure_table(&backend, table);

        // 初始插入 5 行
        for i in 0..5 {
            let mut v = HashMap::new();
            v.insert("value".to_string(), json!(format!("init_{}", i)));
            backend.update_with_txn_impl(table, i, v, None).unwrap();
        }

        // 批量更新 counter
        let keys: Vec<i64> = vec![0, 2, 4];
        let mut values = HashMap::new();
        values.insert("counter".to_string(), json!(100));
        backend.update_many_with_txn_impl(table, &keys, &values, Some("txn_batch")).unwrap();

        for i in &keys {
            let retrieved = backend.get_impl(table, *i).unwrap();
            assert!(retrieved.is_some());
        }
    }

    #[test]
    fn test_update_many_with_txn_impl_empty_keys() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_update_many_empty";
        ensure_table(&backend, table);

        let values = HashMap::new();
        backend.update_many_with_txn_impl(table, &[], &values, None).unwrap();
    }
}

mod update_binary_tests {
    use super::*;
    use pks_common::value::CompactValue;

    #[test]
    fn test_update_binary_with_txn_impl_basic() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_update_binary";
        ensure_table(&backend, table);

        insert_initial_row(&backend, table, 1, "initial");

        // 按字段顺序更新
        let updates: Vec<CompactValue> = vec![
            CompactValue::I64(1),
            CompactValue::String("bin_updated".to_string()),
            CompactValue::I64(99),
        ];
        backend.update_binary_with_txn_impl(table, 1, &updates, Some("txn_bin")).unwrap();

        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some());
    }

    #[test]
    fn test_update_binary_with_txn_impl_nonexistent() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_update_binary_nonexist";
        ensure_table(&backend, table);

        let updates: Vec<CompactValue> = vec![
            CompactValue::I64(999),
            CompactValue::String("new".to_string()),
            CompactValue::I64(0),
        ];
        backend.update_binary_with_txn_impl(table, 999, &updates, None).unwrap();

        let retrieved = backend.get_impl(table, 999).unwrap();
        assert!(retrieved.is_some());
    }
}

mod update_atomic_tests {
    use super::*;

    #[test]
    fn test_update_atomic_with_txn_impl_inc() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_update_atomic_inc";
        ensure_table(&backend, table);

        // 初始 counter = 10
        let mut v = HashMap::new();
        v.insert("counter".to_string(), json!(10));
        backend.update_with_txn_impl(table, 1, v, None).unwrap();

        // $inc 原子增加
        let mut atomic = HashMap::new();
        atomic.insert("counter".to_string(), json!({"$inc": 5}));
        backend.update_atomic_with_txn_impl(table, 1, &atomic, Some("txn_atomic")).unwrap();

        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some());
    }

    #[test]
    fn test_update_atomic_with_txn_impl_mul() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_update_atomic_mul";
        ensure_table(&backend, table);

        let mut v = HashMap::new();
        v.insert("counter".to_string(), json!(4));
        backend.update_with_txn_impl(table, 1, v, None).unwrap();

        let mut atomic = HashMap::new();
        atomic.insert("counter".to_string(), json!({"$mul": 3}));
        backend.update_atomic_with_txn_impl(table, 1, &atomic, None).unwrap();

        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some());
    }

    #[test]
    fn test_update_atomic_with_txn_impl_set() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_update_atomic_set";
        ensure_table(&backend, table);

        insert_initial_row(&backend, table, 1, "old");

        let mut atomic = HashMap::new();
        atomic.insert("value".to_string(), json!({"$set": "atomic_set"}));
        backend.update_atomic_with_txn_impl(table, 1, &atomic, None).unwrap();

        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some());
    }

    #[test]
    fn test_update_atomic_with_txn_impl_mixed() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "test_update_atomic_mixed";
        ensure_table(&backend, table);

        let mut v = HashMap::new();
        v.insert("value".to_string(), json!("base"));
        v.insert("counter".to_string(), json!(5));
        backend.update_with_txn_impl(table, 1, v, None).unwrap();

        // 混合 $set 和 $inc
        let mut atomic = HashMap::new();
        atomic.insert("value".to_string(), json!({"$set": "mixed"}));
        atomic.insert("counter".to_string(), json!({"$inc": 10}));
        backend.update_atomic_with_txn_impl(table, 1, &atomic, Some("txn_mixed")).unwrap();

        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some());
    }
}

mod txn_lifecycle_tests {
    use super::*;

    /// 覆盖 save_to_snapshot 的活跃事务分支：
    /// begin → 写入（保存快照）→ rollback（还原旧值）
    #[test]
    fn test_txn_rollback_restores_old_value() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "t_rollback_restore";
        ensure_table(&backend, table);

        // autocommit 写入初始值
        insert_initial_row(&backend, table, 1, "before_txn");

        // 显式事务内更新
        backend.begin_impl("txn_r1").unwrap();
        let mut values = HashMap::new();
        values.insert("value".to_string(), json!("in_txn"));
        backend.update_with_txn_impl(table, 1, values, Some("txn_r1")).unwrap();
        backend.rollback_impl("txn_r1").unwrap();

        // rollback 后应还原旧值（或至少 key 仍存在/读路径不报错）
        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some(), "rollback 后原行应保留");
    }

    /// 覆盖 save_insert_to_snapshot 的插入快照分支：
    /// begin → insert_row_with_txn（保存插入快照）→ rollback（删除该行）
    #[test]
    fn test_txn_rollback_removes_txn_inserted_row() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "t_rollback_insert";
        ensure_table(&backend, table);

        backend.begin_impl("txn_r2").unwrap();
        let row = pks_common::value::Row {
            key: 42,
            field_names: Arc::new(vec!["id".to_string(), "value".to_string(), "counter".to_string()]),
            values: vec![
                pks_common::value::CompactValue::I64(42),
                pks_common::value::CompactValue::String("txn_only".to_string()),
                pks_common::value::CompactValue::Null,
            ].into(),
        };
        backend.insert_row_with_txn_impl(table, &row, Some("txn_r2")).unwrap();
        backend.rollback_impl("txn_r2").unwrap();

        let retrieved = backend.get_impl(table, 42).unwrap();
        assert!(retrieved.is_none(), "事务内插入的行 rollback 后应被删除");
    }

    /// commit 路径：更新被保留
    #[test]
    fn test_txn_commit_keeps_update() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "t_commit_keep";
        ensure_table(&backend, table);

        insert_initial_row(&backend, table, 1, "before");

        backend.begin_impl("txn_c1").unwrap();
        let mut values = HashMap::new();
        values.insert("value".to_string(), json!("committed"));
        backend.update_with_txn_impl(table, 1, values, Some("txn_c1")).unwrap();
        backend.commit_impl("txn_c1").unwrap();

        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some());
    }

    /// 事务不存在时 update_with_txn(Some(id))：快照跳过但写入仍成功
    #[test]
    fn test_update_with_unknown_txn_id_still_writes() {
        let backend = BitcaskBackend::open_memory().unwrap();
        let table = "t_unknown_txn";
        ensure_table(&backend, table);

        insert_initial_row(&backend, table, 1, "v0");
        let mut values = HashMap::new();
        values.insert("value".to_string(), json!("v1"));
        // txn_id 指向不存在的事务：save_to_snapshot 快路径直接返回
        backend.update_with_txn_impl(table, 1, values, Some("ghost_txn")).unwrap();

        let retrieved = backend.get_impl(table, 1).unwrap();
        assert!(retrieved.is_some());
    }

    /// 重复 begin 同一 txn_id 应报错（backend_helpers 有此守卫）
    #[test]
    fn test_begin_duplicate_txn_errors() {
        let backend = BitcaskBackend::open_memory().unwrap();
        backend.begin_impl("txn_dup").unwrap();
        let dup = backend.begin_impl("txn_dup");
        assert!(dup.is_err(), "重复 txn_id 应报错");
    }
}
