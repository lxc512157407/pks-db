//! ZSetView 变异测试

use pks_db::storage::zset_view::{Weight, ZSet, ZSetView};

/// 变异：连续 insert 同一 key
#[test]
fn mutation_insert_same_key_twice() {
    let mut view = ZSetView::new();
    view.apply_change("table", b"key1", pks_db::storage::ChangeOp::Insert);
    view.apply_change("table", b"key1", pks_db::storage::ChangeOp::Insert);

    let snapshot = view.snapshot("table");
    // 两次 insert 权重应为 2
    assert_eq!(snapshot.weight(&b"key1".to_vec()), 2);
}

/// 变异：insert 后 delete
#[test]
fn mutation_insert_then_delete() {
    let mut view = ZSetView::new();
    view.apply_change("table", b"key1", pks_db::storage::ChangeOp::Insert);
    view.apply_change("table", b"key1", pks_db::storage::ChangeOp::Delete);

    let snapshot = view.snapshot("table");
    // insert + delete = 0，key 应被清理
    assert_eq!(snapshot.weight(&b"key1".to_vec()), 0);
    assert!(snapshot.is_empty());
}

/// 变异：delete 不存在的 key
#[test]
fn mutation_delete_nonexistent() {
    let mut view = ZSetView::new();
    view.apply_change("table", b"key1", pks_db::storage::ChangeOp::Delete);

    let snapshot = view.snapshot("table");
    // delete 不存在的 key 应产生负权重
    assert_eq!(snapshot.weight(&b"key1".to_vec()), -1);
}

/// 变异：update 不存在的 key
#[test]
fn mutation_update_nonexistent() {
    let mut view = ZSetView::new();
    view.apply_change("table", b"key1", pks_db::storage::ChangeOp::Update);

    let snapshot = view.snapshot("table");
    // update = delete + insert = -1 + 1 = 0
    assert_eq!(snapshot.weight(&b"key1".to_vec()), 0);
}

/// 变异：多表隔离
#[test]
fn mutation_multi_table_isolation() {
    let mut view = ZSetView::new();
    view.apply_change("table1", b"key1", pks_db::storage::ChangeOp::Insert);
    view.apply_change("table2", b"key1", pks_db::storage::ChangeOp::Insert);

    let snap1 = view.snapshot("table1");
    let snap2 = view.snapshot("table2");
    assert_eq!(snap1.weight(&b"key1".to_vec()), 1);
    assert_eq!(snap2.weight(&b"key1".to_vec()), 1);

    // 删除 table1 的 key 不影响 table2
    view.apply_change("table1", b"key1", pks_db::storage::ChangeOp::Delete);
    let snap1 = view.snapshot("table1");
    let snap2 = view.snapshot("table2");
    assert_eq!(snap1.weight(&b"key1".to_vec()), 0);
    assert_eq!(snap2.weight(&b"key1".to_vec()), 1);
}

/// 变异：contains 查询
#[test]
fn mutation_contains() {
    let mut view = ZSetView::new();
    assert!(!view.contains("table", b"key1"));

    view.apply_change("table", b"key1", pks_db::storage::ChangeOp::Insert);
    assert!(view.contains("table", b"key1"));

    view.apply_change("table", b"key1", pks_db::storage::ChangeOp::Delete);
    // delete 后权重为 0，contains 应返回 false
    assert!(!view.contains("table", b"key1"));
}

/// 变异：cardinality 查询
#[test]
fn mutation_cardinality() {
    let mut view = ZSetView::new();
    assert_eq!(view.cardinality("table"), 0);

    view.apply_change("table", b"key1", pks_db::storage::ChangeOp::Insert);
    view.apply_change("table", b"key2", pks_db::storage::ChangeOp::Insert);
    assert_eq!(view.cardinality("table"), 2);

    view.apply_change("table", b"key1", pks_db::storage::ChangeOp::Delete);
    // delete 后 key1 权重为 0，应被清理
    assert_eq!(view.cardinality("table"), 1);
}

/// 变异：diff 两个视图
#[test]
fn mutation_diff_views() {
    let mut view1 = ZSetView::new();
    view1.apply_change("table", b"key1", pks_db::storage::ChangeOp::Insert);
    view1.apply_change("table", b"key2", pks_db::storage::ChangeOp::Insert);

    let mut view2 = ZSetView::new();
    view2.apply_change("table", b"key1", pks_db::storage::ChangeOp::Insert);
    view2.apply_change("table", b"key3", pks_db::storage::ChangeOp::Insert);

    let diff = view1.diff(&view2);
    let table_diff = diff.get("table").unwrap();
    // key1: 1-1=0, key2: 1-0=1, key3: 0-1=-1
    assert_eq!(table_diff.weight(&b"key1".to_vec()), 0);
    assert_eq!(table_diff.weight(&b"key2".to_vec()), 1);
    assert_eq!(table_diff.weight(&b"key3".to_vec()), -1);
}

/// 变异：批量 apply_changes
#[test]
fn mutation_batch_apply() {
    let mut view = ZSetView::new();
    let changes = vec![
        (b"key1".as_slice(), pks_db::storage::ChangeOp::Insert),
        (b"key2".as_slice(), pks_db::storage::ChangeOp::Insert),
        (b"key1".as_slice(), pks_db::storage::ChangeOp::Delete),
    ];
    view.apply_changes("table", changes);

    let snapshot = view.snapshot("table");
    assert_eq!(snapshot.weight(&b"key1".to_vec()), 0); // 已清理
    assert_eq!(snapshot.weight(&b"key2".to_vec()), 1);
}
