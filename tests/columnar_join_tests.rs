//! W6: FFX 列式 JOIN 集成测试
//!
//! 测试覆盖：
//! 1. columnar_hash_join_i64 — INNER JOIN 正确性
//! 2. columnar_hash_join_str — 字符串 key JOIN
//! 3. columnar_left_hash_join_i64 — LEFT JOIN NULL 侧
//! 4. FFX 位图预过滤选择性
//! 5. execute_vectorized_join 集成（含位图预过滤）

use pks_db::execution::ffx_engine::batch_evaluate_hashmap;
use pks_db::executor::DsqpExecutor;
use pks_db::executor::columnar_ops::columnar_join::{
    columnar_hash_join_i64, columnar_hash_join_str, columnar_left_hash_join_i64,
};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// 辅助：从 (&str, Value) 对构建 HashMap<String, Value>
fn row(pairs: &[(&str, Value)]) -> HashMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

// ── 列式 Hash Join 算法测试 ─────────────────────────────────────

#[test]
fn columnar_hash_join_i64_basic_match() {
    let left = [1, 2, 3, 4];
    let right = [3, 4, 5, 6];
    let matches = columnar_hash_join_i64(&left, &right);
    assert_eq!(matches.len(), 2);
    assert!(matches.contains(&(2, 0))); // left[2]=3 ↔ right[0]=3
    assert!(matches.contains(&(3, 1))); // left[3]=4 ↔ right[1]=4
}

#[test]
fn columnar_hash_join_i64_no_match() {
    let left = [1, 2, 3];
    let right = [4, 5, 6];
    let matches = columnar_hash_join_i64(&left, &right);
    assert!(matches.is_empty());
}

#[test]
fn columnar_hash_join_i64_duplicate_keys() {
    let left = [1, 1, 2];
    let right = [1, 1, 3];
    let matches = columnar_hash_join_i64(&left, &right);
    assert_eq!(matches.len(), 4);
}

#[test]
fn columnar_hash_join_str_basic() {
    let left: Vec<String> = vec!["alice".into(), "bob".into(), "carol".into()];
    let right: Vec<String> = vec!["bob".into(), "carol".into(), "dave".into()];
    let matches = columnar_hash_join_str(&left, &right);
    assert_eq!(matches.len(), 2);
    assert!(matches.contains(&(1, 0))); // bob
    assert!(matches.contains(&(2, 1))); // carol
}

#[test]
fn columnar_left_hash_join_i64_with_nulls() {
    let left = [1, 2, 3, 4];
    let right = [2, 4];
    let matches = columnar_left_hash_join_i64(&left, &right);
    assert_eq!(matches.len(), 4);
    assert!(matches.contains(&(0, usize::MAX)));
    assert!(matches.contains(&(1, 0)));
    assert!(matches.contains(&(2, usize::MAX)));
    assert!(matches.contains(&(3, 1)));
}

#[test]
fn columnar_left_hash_join_all_matched() {
    let left = [10, 20];
    let right = [10, 20];
    let matches = columnar_left_hash_join_i64(&left, &right);
    assert_eq!(matches.len(), 2);
    assert!(!matches.iter().any(|&(_, r)| r == usize::MAX));
}

// ── FFX 位图预过滤测试 ──────────────────────────────────────────

#[test]
fn ffx_bitmap_selectivity_eq_filter() {
    let rows = vec![
        row(&[("id", json!(1)), ("status", json!("active"))]),
        row(&[("id", json!(2)), ("status", json!("inactive"))]),
        row(&[("id", json!(3)), ("status", json!("active"))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("status".to_string(), json!("active"));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.count(), 2);
    assert!(bitmap.is_set(0));
    assert!(!bitmap.is_set(1));
    assert!(bitmap.is_set(2));
}

#[test]
fn ffx_bitmap_materialize_filters_correctly() {
    let rows = vec![
        row(&[("id", json!(1)), ("dept", json!("eng"))]),
        row(&[("id", json!(2)), ("dept", json!("sales"))]),
        row(&[("id", json!(3)), ("dept", json!("eng"))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("dept".to_string(), json!("eng"));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);
    let filtered = bitmap.materialize_hashmap_rows(&rows);

    assert_eq!(filtered.len(), 2);
    assert_eq!(filtered[0].get("id"), Some(&json!(1)));
    assert_eq!(filtered[1].get("id"), Some(&json!(3)));
}

#[test]
fn ffx_bitmap_missing_field_no_match() {
    let rows = vec![row(&[("id", json!(1))])]; // 无 status 字段

    let mut filters = HashMap::new();
    filters.insert("status".to_string(), json!("active"));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.count(), 0);
}

// ── execute_vectorized_join 集成测试 ────────────────────────────

fn make_executor() -> DsqpExecutor {
    let backend = BitcaskBackend::open_memory().expect("创建内存后端失败");
    let backend: Arc<dyn StorageBackend> = Arc::new(backend);
    DsqpExecutor::new(backend)
}

fn make_rows(data: &[(i64, &str)]) -> Vec<HashMap<String, Value>> {
    data.iter()
        .map(|(id, name)| row(&[("id", json!(id)), ("name", json!(name))]))
        .collect()
}

#[test]
fn vectorized_join_inner_basic() {
    let executor = make_executor();
    let main = make_rows(&[(1, "alice"), (2, "bob"), (3, "carol")]);
    let target = make_rows(&[(1, "Eng"), (3, "Sales")]);

    let filters = HashMap::new();
    let result = executor.execute_vectorized_join(
        &main,
        &target,
        &pks_db::executor::JoinSpec {
            join_key: "id",
            target_key: "id",
            target_prefix: "dept",
            target_fields: None,
            target_filters: &filters,
            is_left_join: false,
        },
    );

    assert_eq!(result.len(), 2);
    assert!(
        result
            .iter()
            .any(|r| r.get("name") == Some(&json!("alice")))
    );
    assert!(
        result
            .iter()
            .any(|r| r.get("name") == Some(&json!("carol")))
    );
}

#[test]
fn vectorized_join_left_with_nulls() {
    let executor = make_executor();
    let main = make_rows(&[(1, "alice"), (2, "bob"), (3, "carol")]);
    let target = make_rows(&[(1, "Eng")]);

    let filters = HashMap::new();
    let result = executor.execute_vectorized_join(
        &main,
        &target,
        &pks_db::executor::JoinSpec {
            join_key: "id",
            target_key: "id",
            target_prefix: "dept",
            target_fields: None,
            target_filters: &filters,
            is_left_join: true,
        },
    );

    assert_eq!(result.len(), 3);
    let bob = result
        .iter()
        .find(|r| r.get("name") == Some(&json!("bob")))
        .unwrap();
    assert!(bob.get("dept.id").map(|v| v.is_null()).unwrap_or(true));
}

#[test]
fn vectorized_join_with_target_filters() {
    let executor = make_executor();
    let main = make_rows(&[(1, "alice"), (2, "bob")]);
    let target = vec![
        row(&[
            ("id", json!(1)),
            ("name", json!("Eng")),
            ("active", json!(true)),
        ]),
        row(&[
            ("id", json!(2)),
            ("name", json!("Sales")),
            ("active", json!(false)),
        ]),
    ];

    let mut filters = HashMap::new();
    filters.insert("active".to_string(), json!(true));

    let result = executor.execute_vectorized_join(
        &main,
        &target,
        &pks_db::executor::JoinSpec {
            join_key: "id",
            target_key: "id",
            target_prefix: "dept",
            target_fields: None,
            target_filters: &filters,
            is_left_join: false,
        },
    );

    assert_eq!(result.len(), 1);
    assert_eq!(result[0].get("name"), Some(&json!("alice")));
}
