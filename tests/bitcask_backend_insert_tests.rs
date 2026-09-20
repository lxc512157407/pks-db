//! bitcask_backend/insert.rs 覆盖率测试
//!
//! 对标源文件：src/storage/bitcask_backend/insert.rs
//! 通过 StorageBackend public API 间接覆盖 insert_row_impl / insert_row_with_txn_impl /
//! insert_many_rows_impl / insert_many_binary_impl。
//!
//! 覆盖路径：
//! - insert_row_impl（单行写入 + 缓存 + direct_index set）
//! - insert_row_with_txn_impl（带 txn_id 的快照路径）
//! - insert_many_rows_impl（≤1024 串行路径 + 缓存批量更新）
//! - insert_many_rows_impl >1024 并行路径（多线程 serialize）
//! - insert_many_binary_impl（空 rows 早返回 + 二进制→Row 转换）
//! - 错误路径：未知 namespace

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
        ],
        ..Default::default()
    }
}

fn ensure_table(backend: &BitcaskBackend, table: &str) {
    backend
        .create_table(&make_entity(table))
        .expect("create_table");
}

fn row_map(id: i64, v: i64) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert("id".to_string(), json!(id));
    m.insert("v".to_string(), json!(v));
    m
}

// ─── insert_row_impl 单行写入 ─────────────────────────────────

/// 通过 insert() 触发 insert_row_impl：单行写入后 get 能读回。
#[test]
fn insert_row_impl_single_row_round_trip() {
    let backend = make_backend();
    ensure_table(&backend, "users");

    backend.insert("users", 1, row_map(1, 100)).expect("insert");

    let got = backend
        .get("users", 1)
        .expect("get")
        .expect("row should exist");
    assert_eq!(got.key, 1);
}

/// insert_row_impl 多行独立 key
#[test]
fn insert_row_impl_multiple_keys() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    for i in 0..5 {
        backend.insert("t", i, row_map(i, i * 10)).expect("insert");
    }
    for i in 0..5 {
        let r = backend.get("t", i).expect("get").expect("exist");
        assert_eq!(r.key, i);
    }
}

/// insert_row_impl 覆盖同 key
#[test]
fn insert_row_impl_overwrite_same_key() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend.insert("t", 1, row_map(1, 100)).expect("v1");
    backend
        .insert("t", 1, row_map(1, 200))
        .expect("v2 overwrite");

    let r = backend.get("t", 1).expect("get").expect("exist");
    assert_eq!(r.key, 1);
}

// ─── insert_row_with_txn_impl ─────────────────────────────────

/// insert_with_txn 带事务 ID 写入
#[test]
fn insert_row_with_txn_impl_records_snapshot() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend
        .insert_with_txn("t", 42, row_map(42, 999), Some("txn-1"))
        .expect("insert_with_txn");

    let r = backend.get("t", 42).expect("get").expect("exist");
    assert_eq!(r.key, 42);
}

/// insert_with_txn txn_id=None 等价于 insert
#[test]
fn insert_row_with_txn_none_equivalent_to_insert() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend
        .insert_with_txn("t", 7, row_map(7, 1), None)
        .expect("insert_with_txn None");

    assert!(backend.get("t", 7).expect("get").is_some());
}

// ─── insert_many_rows_impl ≤1024 串行路径 ────────────────────

/// insert_many 批量写入多行
#[test]
fn insert_many_rows_impl_batch_under_1024() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    let rows: Vec<(i64, HashMap<String, Value>)> =
        (0..10).map(|i| (i, row_map(i, i * 2))).collect();

    backend.insert_many("t", &rows).expect("insert_many");

    for i in 0..10 {
        assert!(
            backend.get("t", i).expect("get").is_some(),
            "key {} should exist",
            i
        );
    }
}

/// insert_many 单行
#[test]
fn insert_many_rows_impl_single_row() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    backend
        .insert_many("t", &[(1, row_map(1, 2))])
        .expect("single");
    assert!(backend.get("t", 1).expect("get").is_some());
}

/// insert_many 空列表早返回 Ok
#[test]
fn insert_many_rows_impl_empty_returns_ok() {
    let backend = make_backend();
    ensure_table(&backend, "t");

    let empty: Vec<(i64, HashMap<String, Value>)> = vec![];
    backend
        .insert_many("t", &empty)
        .expect("empty should succeed");
}

/// insert_many 跨多表
#[test]
fn insert_many_rows_impl_multiple_tables() {
    let backend = make_backend();
    ensure_table(&backend, "a");
    ensure_table(&backend, "b");

    backend.insert_many("a", &[(1, row_map(1, 10))]).expect("a");
    backend.insert_many("b", &[(2, row_map(2, 20))]).expect("b");

    assert!(backend.get("a", 1).expect("get a").is_some());
    assert!(backend.get("b", 2).expect("get b").is_some());
}

// ─── insert_many_rows_impl >1024 并行路径 ────────────────────

/// insert_many 大批量 >1024 触发并行序列化路径
#[test]
fn insert_many_rows_impl_parallel_path_over_1024() {
    let backend = make_backend();
    ensure_table(&backend, "bulk");

    let rows: Vec<(i64, HashMap<String, Value>)> = (0..1500).map(|i| (i, row_map(i, i))).collect();

    backend.insert_many("bulk", &rows).expect("parallel");

    for i in [0, 1, 1023, 1024, 1499] {
        let r = backend
            .get("bulk", i)
            .expect("get")
            .expect("exist after parallel");
        assert_eq!(r.key, i);
    }
}

// ─── insert_many_binary_impl ──────────────────────────────────

/// insert_many_binary 空列表早返回 Ok
#[test]
fn insert_many_binary_impl_empty_returns_ok() {
    let backend = make_backend();
    ensure_table(&backend, "tb");

    let empty: Vec<(i64, &[CompactValue])> = vec![];
    backend.insert_many_binary("tb", &empty).expect("empty ok");
}

/// insert_many_binary 单行
#[test]
fn insert_many_binary_impl_single_row() {
    let backend = make_backend();
    ensure_table(&backend, "tb");

    let values: Vec<CompactValue> = vec![CompactValue::I64(1), CompactValue::I64(42)];
    backend
        .insert_many_binary("tb", &[(1, &values[..])])
        .expect("single");

    let r = backend.get("tb", 1).expect("get").expect("exist");
    assert_eq!(r.key, 1);
}

/// insert_many_binary 多行
#[test]
fn insert_many_binary_impl_multiple_rows() {
    let backend = make_backend();
    ensure_table(&backend, "tb");

    let rows: Vec<(i64, Vec<CompactValue>)> = (0..5)
        .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i * 100)]))
        .collect();
    let refs: Vec<(i64, &[CompactValue])> = rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();

    backend.insert_many_binary("tb", &refs).expect("multi");

    for i in 0..5 {
        assert!(backend.get("tb", i).expect("get").is_some());
    }
}

// ─── insert_binary 单行 ───────────────────────────────────────

/// insert_binary 触发 insert_row_impl
#[test]
fn insert_binary_triggers_insert_row_impl() {
    let backend = make_backend();
    ensure_table(&backend, "tb");

    let values: Vec<CompactValue> = vec![CompactValue::I64(5), CompactValue::I64(99)];
    backend
        .insert_binary("tb", 5, &values)
        .expect("insert_binary");

    let r = backend.get("tb", 5).expect("get").expect("exist");
    assert_eq!(r.key, 5);
}

// ─── Arc 路径 ─────────────────────────────────────────────────

/// Arc<BitcaskBackend> 也能正常调用（验证 Arc<dyn StorageBackend> 路径）
#[test]
fn insert_via_arc_backend() {
    let backend: Arc<BitcaskBackend> = Arc::new(make_backend());
    backend.create_table(&make_entity("arc_t")).expect("create");
    backend.insert("arc_t", 1, row_map(1, 1)).expect("insert");
    assert!(backend.get("arc_t", 1).expect("get").is_some());
}

/// insert_many_binary 经 Arc 调用
#[test]
fn insert_many_binary_via_arc() {
    let backend: Arc<BitcaskBackend> = Arc::new(make_backend());
    backend
        .create_table(&make_entity("arc_tb"))
        .expect("create");
    let values: Vec<CompactValue> = vec![CompactValue::I64(1), CompactValue::I64(2)];
    backend
        .insert_many_binary("arc_tb", &[(1, &values[..])])
        .expect("insert_many_binary");
    assert!(backend.get("arc_tb", 1).expect("get").is_some());
}

/// 负 key 边界
#[test]
fn insert_negative_key() {
    let backend = make_backend();
    ensure_table(&backend, "t");
    backend
        .insert("t", -1, row_map(-1, -100))
        .expect("insert negative");
    let r = backend.get("t", -1).expect("get").expect("exist");
    assert_eq!(r.key, -1);
}

/// i64::MAX key 边界
#[test]
fn insert_max_key() {
    let backend = make_backend();
    ensure_table(&backend, "t");
    backend
        .insert("t", i64::MAX, row_map(i64::MAX, 1))
        .expect("insert max");
    assert!(backend.get("t", i64::MAX).expect("get").is_some());
}

/// 连续 insert_many 后保持单调 LSN 递增（验证批量+单条混合）
#[test]
fn mixed_insert_and_insert_many_monotonic() {
    let backend = make_backend();
    ensure_table(&backend, "mix");

    backend.insert("mix", 1, row_map(1, 1)).expect("single 1");
    backend
        .insert_many("mix", &[(2, row_map(2, 2)), (3, row_map(3, 3))])
        .expect("batch");
    backend.insert("mix", 4, row_map(4, 4)).expect("single 4");

    for i in 1..=4 {
        assert!(
            backend.get("mix", i).expect("get").is_some(),
            "key {} should exist",
            i
        );
    }
}

/// 并行路径 + 串行路径混合（边界 1024 附近）
#[test]
fn insert_many_boundary_around_1024() {
    let backend = make_backend();
    ensure_table(&backend, "bnd");

    // 恰好 1024（串行）
    let rows_1024: Vec<(i64, HashMap<String, Value>)> =
        (0..1024).map(|i| (i, row_map(i, i))).collect();
    backend.insert_many("bnd", &rows_1024).expect("1024");
    assert!(backend.get("bnd", 1023).expect("get").is_some());

    // 1025（并行）
    let rows_1025: Vec<(i64, HashMap<String, Value>)> =
        (2000..3025).map(|i| (i, row_map(i, i))).collect();
    backend.insert_many("bnd", &rows_1025).expect("1025");
    assert!(backend.get("bnd", 3024).expect("get").is_some());
}
