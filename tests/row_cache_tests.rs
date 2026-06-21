//! row_cache 集成测试 — 从 src/cache/row_cache.rs 迁移（铁律 16）
//!
//! 覆盖行级缓存 put/get/invalidate 行为。注意：全局 ROW_CACHE 在测试间共享，
//! 因此每个用例结束都会调用 invalidate_row 清理自己写入的键，避免污染其他用例。

use pks_db::cache::row_cache::{get_row, invalidate_row, put_row};
use pks_db::storage::pks_backend::{CompactValue, Row};
use std::sync::Arc;

#[test]
fn row_cache_put_and_get() {
    let row = Row {
        key: 42,
        field_names: Arc::new(vec!["name".into(), "age".into()]),
        values: smallvec::smallvec![
            CompactValue::String("Alice".into()),
            CompactValue::I64(30),
        ],
    };
    let arc = put_row("users", 42, row);
    let got = get_row("users", 42);
    assert!(got.is_some());
    let got = got.unwrap();
    assert_eq!(got.key, 42);
    assert!(Arc::ptr_eq(&arc, &got));
    invalidate_row("users", 42);
}

#[test]
fn row_cache_miss() {
    assert!(get_row("nonexistent", 999).is_none());
}

#[test]
fn row_cache_invalidate() {
    let row = Row {
        key: 1,
        field_names: Arc::new(vec!["x".into()]),
        values: smallvec::smallvec![CompactValue::I64(10)],
    };
    put_row("t1", 1, row);
    assert!(get_row("t1", 1).is_some());
    invalidate_row("t1", 1);
    assert!(get_row("t1", 1).is_none());
}

#[test]
fn row_cache_invalidate_table() {
    let row1 = Row {
        key: 1,
        field_names: Arc::new(vec!["a".into()]),
        values: smallvec::smallvec![CompactValue::I64(1)],
    };
    let row2 = Row {
        key: 2,
        field_names: Arc::new(vec!["b".into()]),
        values: smallvec::smallvec![CompactValue::I64(2)],
    };
    put_row("bulk", 1, row1);
    put_row("bulk", 2, row2);
    assert!(get_row("bulk", 1).is_some());
    assert!(get_row("bulk", 2).is_some());
    invalidate_row("bulk", 1);
    invalidate_row("bulk", 2);
    assert!(get_row("bulk", 1).is_none());
    assert!(get_row("bulk", 2).is_none());
}

#[test]
fn row_cache_different_tables() {
    let row = Row {
        key: 1,
        field_names: Arc::new(vec!["v".into()]),
        values: smallvec::smallvec![CompactValue::I64(100)],
    };
    put_row("table_a", 1, row);
    assert!(get_row("table_a", 1).is_some());
    assert!(get_row("table_b", 1).is_none());
    invalidate_row("table_a", 1);
}
