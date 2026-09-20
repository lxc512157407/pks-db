/// 范围查询测试
/// 覆盖 scan_range 的 key 过滤路径，包括负数 key、空范围、边界值等
use pks_db::entity::EntityDef;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use serde_json::json;
use std::collections::HashMap;

fn make_backend() -> BitcaskBackend {
    let backend = BitcaskBackend::open_memory().unwrap();
    backend
        .create_table(&EntityDef {
            table_name: "items".into(),
        cluster_by: None,
            ..Default::default()
        })
        .unwrap();
    backend
}

fn insert_items(backend: &BitcaskBackend, keys: &[i64]) {
    for &key in keys {
        backend
            .insert("items", key, HashMap::from([("value".into(), json!(key))]))
            .unwrap();
    }
}

#[test]
fn test_scan_range_positive_keys() {
    let backend = make_backend();
    insert_items(&backend, &[1, 2, 3, 4, 5]);

    let rows = backend.scan_range("items", 2, 4).unwrap();
    let keys: Vec<i64> = rows.into_iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![2, 3]);
}

#[test]
fn test_scan_range_negative_keys() {
    let backend = make_backend();
    insert_items(&backend, &[-5, -4, -3, -2, -1, 0, 1, 2, 3, 4]);

    let rows = backend.scan_range("items", -2, 3).unwrap();
    let keys: Vec<i64> = rows.into_iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![-2, -1, 0, 1, 2]);
}

#[test]
fn test_scan_range_empty_result() {
    let backend = make_backend();
    insert_items(&backend, &[10, 20, 30]);

    let rows = backend.scan_range("items", 100, 200).unwrap();
    assert!(rows.is_empty());
}

#[test]
fn test_scan_range_single_key() {
    let backend = make_backend();
    insert_items(&backend, &[1, 2, 3]);

    let rows = backend.scan_range("items", 2, 3).unwrap();
    let keys: Vec<i64> = rows.into_iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![2]);
}

#[test]
fn test_scan_range_boundary() {
    let backend = make_backend();
    insert_items(&backend, &[1, 2, 3, 4, 5]);

    // start inclusive, end exclusive
    let rows = backend.scan_range("items", 1, 5).unwrap();
    let keys: Vec<i64> = rows.into_iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![1, 2, 3, 4]);
}

#[test]
fn test_scan_range_full_table() {
    let backend = make_backend();
    insert_items(&backend, &[10, 20, 30]);

    let all = backend.scan("items").unwrap();
    let range = backend.scan_range("items", i64::MIN, i64::MAX).unwrap();
    assert_eq!(all.len(), range.len());
}

#[test]
fn test_scan_range_after_delete() {
    let backend = make_backend();
    insert_items(&backend, &[1, 2, 3, 4, 5]);
    backend.delete("items", 3).unwrap();

    let rows = backend.scan_range("items", 1, 5).unwrap();
    let keys: Vec<i64> = rows.into_iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![1, 2, 4]);
}
