//! Z-set 增量物化视图集成测试（从 src/storage/zset_view.rs 迁出，铁律 16）
//!
//! 覆盖 DBSP Z-set 代数：
//! - zero / singleton / add / neg / sub 运算
//! - 权重归零时自动清理键
//! - ZSetView 增量更新（Insert/Delete/Update）
//! - 多表视图与差异计算

use pks_db::storage::observe::ChangeOp;
use pks_db::storage::zset_view::{ZSet, ZSetView};

/// singleton 应产出权重 1 的 Z-set
#[test]
fn zset_view_singleton_has_weight_one() {
    let z = ZSet::<String>::singleton("alice".into());
    assert_eq!(z.weight(&"alice".into()), 1);
    assert!(!z.is_zero());
}

/// add 运算应合并相同键的权重
#[test]
fn zset_view_add_combines_weights() {
    let a = ZSet::<String>::singleton("x".into());
    let b = ZSet::<String>::singleton("x".into());
    let sum = a.add(&b);
    assert_eq!(sum.weight(&"x".into()), 2);
}

/// 权重相加归零时键应被自动清理
#[test]
fn zset_view_add_cancels_to_zero() {
    let mut a = ZSet::<String>::zero();
    a.add_weight("x".into(), 5);
    let mut b = ZSet::<String>::zero();
    b.add_weight("x".into(), -5);
    let sum = a.add(&b);
    // 权重归零的键应被自动清理
    assert!(sum.is_zero());
    assert_eq!(sum.len(), 0);
}

/// neg 运算翻转所有权重符号
#[test]
fn zset_view_neg_flips_signs() {
    let mut z = ZSet::<String>::zero();
    z.add_weight("a".into(), 3);
    z.add_weight("b".into(), -2);
    let neg = z.neg();
    assert_eq!(neg.weight(&"a".into()), -3);
    assert_eq!(neg.weight(&"b".into()), 2);
}

/// sub 运算应正确返回差集
#[test]
fn zset_view_sub_returns_difference() {
    let mut a = ZSet::<u32>::zero();
    a.add_weight(1, 5);
    a.add_weight(2, 3);
    let mut b = ZSet::<u32>::zero();
    b.add_weight(1, 2);
    let diff = a.sub(&b);
    assert_eq!(diff.weight(&1), 3);
    assert_eq!(diff.weight(&2), 3);
}

/// ZSetView 上 Insert 应累加权重
#[test]
fn zset_view_apply_insert_increments_weight() {
    let mut view = ZSetView::new();
    view.apply_change("users", b"alice", ChangeOp::Insert);
    view.apply_change("users", b"alice", ChangeOp::Insert);
    view.apply_change("users", b"bob", ChangeOp::Insert);
    assert!(view.contains("users", b"alice"));
    assert!(view.contains("users", b"bob"));
    assert_eq!(view.cardinality("users"), 2);
    let snap = view.snapshot("users");
    assert_eq!(snap.weight(&b"alice".to_vec()), 2);
}

/// ZSetView 上 Delete 应扣减权重，归零后视为不存在
#[test]
fn zset_view_apply_delete_decrements_weight() {
    let mut view = ZSetView::new();
    view.apply_change("t", b"k", ChangeOp::Insert);
    view.apply_change("t", b"k", ChangeOp::Insert);
    view.apply_change("t", b"k", ChangeOp::Delete);
    // 两次 insert - 一次 delete = 权重 1，仍存在
    assert!(view.contains("t", b"k"));
    view.apply_change("t", b"k", ChangeOp::Delete);
    // 权重归零，不存在
    assert!(!view.contains("t", b"k"));
}

/// Update = Delete + Insert，对同一 key 净权重不变
#[test]
fn zset_view_update_is_net_zero() {
    let mut view = ZSetView::new();
    view.apply_change("t", b"k", ChangeOp::Insert);
    view.apply_change("t", b"k", ChangeOp::Update);
    // Update = -1 + 1，净权重仍为 1
    assert!(view.contains("t", b"k"));
    let snap = view.snapshot("t");
    assert_eq!(snap.weight(&b"k".to_vec()), 1);
}

/// diff 应检出新增（正权重）与删除（负权重）的键
#[test]
fn zset_view_diff_detects_changes() {
    let mut v1 = ZSetView::new();
    v1.apply_change("t", b"a", ChangeOp::Insert);
    v1.apply_change("t", b"b", ChangeOp::Insert);

    let mut v2 = ZSetView::new();
    v2.apply_change("t", b"a", ChangeOp::Insert);
    v2.apply_change("t", b"c", ChangeOp::Insert);

    let diff = v1.diff(&v2);
    let t_diff = diff.get("t").expect("t 表应有差异");
    // b 在 v1 有、v2 无 → 正权重
    assert_eq!(t_diff.weight(&b"b".to_vec()), 1);
    // c 在 v2 有、v1 无 → 负权重（从 v1 视角看是 -1）
    assert_eq!(t_diff.weight(&b"c".to_vec()), -1);
    // a 两边都有 → 权重 0，不在 diff 中
    assert_eq!(t_diff.weight(&b"a".to_vec()), 0);
}

/// 同一视图应支持多表并存
#[test]
fn zset_view_handles_multiple_tables() {
    let mut view = ZSetView::new();
    view.apply_change("users", b"u1", ChangeOp::Insert);
    view.apply_change("orders", b"o1", ChangeOp::Insert);
    assert_eq!(view.cardinality("users"), 1);
    assert_eq!(view.cardinality("orders"), 1);
    assert_eq!(view.cardinality("nonexistent"), 0);
}

/// positive_keys 应过滤掉负权重和零权重键
#[test]
fn zset_view_positive_keys_filters_negative() {
    let mut z = ZSet::<u32>::zero();
    z.add_weight(1, 3);
    z.add_weight(2, -1);
    z.add_weight(4, 0);
    let pos = z.positive_keys();
    assert_eq!(pos.len(), 1);
    assert!(pos.contains(&&1));
}
