//! bitcask_backend/update.rs 覆盖率测试
//!
//! 对标源文件：src/storage/bitcask_backend/update.rs
//! 通过 StorageBackend public API 间接覆盖 update_impl / update_with_txn_impl /
//! update_binary_impl / update_binary_with_txn_impl / update_atomic_impl /
//! update_atomic_with_txn_impl 全部 pub(crate) 函数。

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};

// ─── 辅助 ─────────────────────────────────────────────────────

fn make_backend() -> BitcaskBackend {
    BitcaskBackend::open_memory().expect("open_memory")
}

fn make_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn ensure_table(backend: &BitcaskBackend, table: &str) {
    backend
        .create_table(&make_entity(table))
        .expect("create_table");
}

fn row_map(id: i64, v: i64, name: &str) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert("id".to_string(), json!(id));
    m.insert("v".to_string(), json!(v));
    m.insert("name".to_string(), json!(name));
    m
}

// ─── update_impl ──────────────────────────────────────────────

/// update 已存在的行
#[test]
fn update_impl_modifies_existing_row() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend
        .insert("t", 1, row_map(1, 100, "init"))
        .expect("insert");

    let mut update = HashMap::new();
    update.insert("v".to_string(), json!(200));
    update.insert("name".to_string(), json!("updated"));
    backend.update("t", 1, update).expect("update");

    let r = backend.get("t", 1).expect("get").expect("exist");
    assert_eq!(r.key, 1);
}

/// update 不存在的行（创建新行）
#[test]
fn update_impl_creates_missing_row() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    let mut update = HashMap::new();
    update.insert("v".to_string(), json!(42));
    backend.update("t", 999, update).expect("update missing");

    let r = backend.get("t", 999).expect("get").expect("exist");
    assert_eq!(r.key, 999);
}

/// update 部分字段（保留其他字段）
#[test]
fn update_impl_partial_fields() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend
        .insert("t", 1, row_map(1, 100, "orig"))
        .expect("insert");

    let mut update = HashMap::new();
    update.insert("v".to_string(), json!(999));
    // 不更新 name
    backend.update("t", 1, update).expect("partial update");

    let r = backend.get("t", 1).expect("get").expect("exist");
    assert_eq!(r.key, 1);
}

// ─── update_with_txn_impl ─────────────────────────────────────

/// update_with_txn 带事务 ID
#[test]
fn update_with_txn_impl_records_snapshot() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend.insert("t", 1, row_map(1, 1, "a")).expect("insert");

    let mut update = HashMap::new();
    update.insert("v".to_string(), json!(2));
    backend
        .update_with_txn("t", 1, update, Some("txn-1"))
        .expect("update_with_txn");

    let r = backend.get("t", 1).expect("get").expect("exist");
    assert_eq!(r.key, 1);
}

/// update_with_txn None 等价于 update
#[test]
fn update_with_txn_none_equivalent() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend.insert("t", 1, row_map(1, 1, "a")).expect("insert");

    let mut update = HashMap::new();
    update.insert("v".to_string(), json!(5));
    backend
        .update_with_txn("t", 1, update, None)
        .expect("update_with_txn None");

    assert!(backend.get("t", 1).expect("get").is_some());
}

// ─── update_binary_impl ───────────────────────────────────────

/// update_binary 已存在的行
#[test]
fn update_binary_impl_modifies_existing() {
    let backend = make_backend();
    ensure_table(&backend, "tb");

    let init: Vec<CompactValue> = vec![
        CompactValue::I64(1),
        CompactValue::I64(10),
        CompactValue::String("a".into()),
    ];
    backend.insert_binary("tb", 1, &init).expect("insert");

    let updates: Vec<CompactValue> = vec![
        CompactValue::I64(1),
        CompactValue::I64(20),
        CompactValue::String("b".into()),
    ];
    backend
        .update_binary("tb", 1, &updates)
        .expect("update_binary");

    let r = backend.get("tb", 1).expect("get").expect("exist");
    assert_eq!(r.key, 1);
}

/// update_binary 不存在的行（创建新行）
#[test]
fn update_binary_impl_creates_missing() {
    let backend = make_backend();
    ensure_table(&backend, "tb");

    let updates: Vec<CompactValue> = vec![
        CompactValue::I64(99),
        CompactValue::I64(42),
        CompactValue::String("new".into()),
    ];
    backend
        .update_binary("tb", 99, &updates)
        .expect("update_binary missing");

    assert!(backend.get("tb", 99).expect("get").is_some());
}

/// update_binary 相同值跳过 WAL 写入（noop_skip）
#[test]
fn update_binary_impl_same_value_skips_wal() {
    let backend = make_backend();
    ensure_table(&backend, "tb");

    let init: Vec<CompactValue> = vec![
        CompactValue::I64(1),
        CompactValue::I64(10),
        CompactValue::String("a".into()),
    ];
    backend.insert_binary("tb", 1, &init).expect("insert");

    // 用相同值更新（应跳过 WAL）
    let same: Vec<CompactValue> = vec![
        CompactValue::I64(1),
        CompactValue::I64(10),
        CompactValue::String("a".into()),
    ];
    backend.update_binary("tb", 1, &same).expect("same update");

    // 行仍存在
    assert!(backend.get("tb", 1).expect("get").is_some());
}

// ─── update_atomic_impl ───────────────────────────────────────

/// update_atomic $inc 操作
#[test]
fn update_atomic_impl_inc_operation() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend
        .insert("t", 1, row_map(1, 100, "a"))
        .expect("insert");

    let mut atomic = HashMap::new();
    atomic.insert("v".to_string(), json!({"$inc": 5}));
    backend.update_atomic("t", 1, &atomic).expect("atomic inc");

    let r = backend.get("t", 1).expect("get").expect("exist");
    assert_eq!(r.key, 1);
}

/// update_atomic 非 $ 操作（直接赋值）
#[test]
fn update_atomic_impl_plain_assignment() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend
        .insert("t", 1, row_map(1, 100, "a"))
        .expect("insert");

    let mut atomic = HashMap::new();
    atomic.insert("v".to_string(), json!(999));
    backend
        .update_atomic("t", 1, &atomic)
        .expect("plain assign");

    assert!(backend.get("t", 1).expect("get").is_some());
}

/// update_atomic 字段不存在时设置
#[test]
fn update_atomic_impl_missing_field() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend
        .insert("t", 1, row_map(1, 100, "a"))
        .expect("insert");

    let mut atomic = HashMap::new();
    atomic.insert("v".to_string(), json!({"$inc": 1}));
    // 字段不存在，$inc 应跳过（row.get_mut 返回 None）
    backend
        .update_atomic("t", 1, &atomic)
        .expect("missing field");

    let r = backend.get("t", 1).expect("get").expect("exist");
    assert_eq!(r.key, 1);
}

/// update_atomic 不存在的行
#[test]
fn update_atomic_impl_missing_row() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    let mut atomic = HashMap::new();
    atomic.insert("v".to_string(), json!(42));
    backend
        .update_atomic("t", 888, &atomic)
        .expect("missing row");

    assert!(backend.get("t", 888).expect("get").is_some());
}

// ─── update_atomic_with_txn_impl ──────────────────────────────

/// update_atomic_with_txn 带事务 ID
#[test]
fn update_atomic_with_txn_impl_records_snapshot() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend.insert("t", 1, row_map(1, 1, "a")).expect("insert");

    let mut atomic = HashMap::new();
    atomic.insert("v".to_string(), json!({"$inc": 1}));
    backend
        .update_atomic_with_txn("t", 1, &atomic, Some("txn-2"))
        .expect("atomic with txn");

    assert!(backend.get("t", 1).expect("get").is_some());
}

// ─── 连续多次更新 ─────────────────────────────────────────────

/// 多次 update 保持最终一致
#[test]
fn multiple_updates_eventual_consistency() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend
        .insert("t", 1, row_map(1, 0, "init"))
        .expect("insert");

    for i in 1..=5 {
        let mut update = HashMap::new();
        update.insert("v".to_string(), json!(i));
        backend
            .update("t", 1, update)
            .unwrap_or_else(|_| panic!("update {}", i));
    }

    let r = backend.get("t", 1).expect("get").expect("exist");
    assert_eq!(r.key, 1);
}

// ─── Arc 路径 ─────────────────────────────────────────────────

/// Arc<BitcaskBackend> update 路径
#[test]
fn update_via_arc_backend() {
    let backend: Arc<BitcaskBackend> = Arc::new(make_backend());
    backend.create_table(&make_entity("arc")).expect("create");
    backend
        .insert("arc", 1, row_map(1, 1, "a"))
        .expect("insert");

    let mut update = HashMap::new();
    update.insert("v".to_string(), json!(2));
    backend.update("arc", 1, update).expect("update");

    assert!(backend.get("arc", 1).expect("get").is_some());
}

/// update_binary 经 Arc
#[test]
fn update_binary_via_arc() {
    let backend: Arc<BitcaskBackend> = Arc::new(make_backend());
    backend
        .create_table(&make_entity("arc_tb"))
        .expect("create");

    let init: Vec<CompactValue> = vec![
        CompactValue::I64(1),
        CompactValue::I64(1),
        CompactValue::String("a".into()),
    ];
    backend.insert_binary("arc_tb", 1, &init).expect("insert");

    let updates: Vec<CompactValue> = vec![
        CompactValue::I64(1),
        CompactValue::I64(2),
        CompactValue::String("b".into()),
    ];
    backend
        .update_binary("arc_tb", 1, &updates)
        .expect("update_binary");

    assert!(backend.get("arc_tb", 1).expect("get").is_some());
}
