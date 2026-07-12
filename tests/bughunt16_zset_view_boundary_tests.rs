//! ROUND-BugHunt-16：zset_view.rs 边界/异常 bug 猎杀
//!
//! 目标：i64 权重溢出、空集合、apply_change 净权重、diff 等。

use pks_db::storage::zset_view::{Weight, ZSet, ZSetView};
use pks_db::storage::ChangeOp;
use std::panic::{catch_unwind, AssertUnwindSafe};

// ──────────────────────────────────────────────
// 1. ZSet 基础不变量（回归守护）
// ──────────────────────────────────────────────

#[test]
fn zero_is_empty() {
    let z: ZSet<i32> = ZSet::zero();
    assert!(z.is_zero());
    assert!(z.is_empty());
    assert_eq!(z.len(), 0);
    assert_eq!(z.weight(&1), 0);
}

#[test]
fn singleton_has_weight_one() {
    let z = ZSet::singleton(7_i32);
    assert_eq!(z.weight(&7), 1);
    assert_eq!(z.len(), 1);
    assert!(!z.is_zero());
}

#[test]
fn from_iter_accumulates_duplicates() {
    // from_iter 对相同 key 多次加入 +1
    let z = ZSet::from_iter(vec![1_i32, 1, 2, 2, 2]);
    assert_eq!(z.weight(&1), 2);
    assert_eq!(z.weight(&2), 3);
    assert_eq!(z.len(), 2);
}

#[test]
fn add_weight_zero_delta_is_noop_on_missing_key() {
    let mut z: ZSet<i32> = ZSet::zero();
    z.add_weight(5, 0);
    assert!(z.is_zero(), "delta=0 不应插入新键");
}

#[test]
fn add_weight_cancels_to_canonical_form() {
    // +1 再 -1 → 净 0 → 自动清理
    let mut z: ZSet<i32> = ZSet::zero();
    z.add_weight(1, 1);
    z.add_weight(1, -1);
    assert!(z.is_zero());
    assert_eq!(z.weight(&1), 0);
}

#[test]
fn add_sub_neg_roundtrip() {
    let a = ZSet::from_iter(vec![1_i32, 2, 3]);
    let b = ZSet::from_iter(vec![2_i32, 3]);
    let diff = a.sub(&b);
    assert_eq!(diff.weight(&1), 1);
    assert_eq!(diff.weight(&2), 0);
    assert_eq!(diff.weight(&3), 0);
}

#[test]
fn neg_neg_is_identity() {
    let z = ZSet::from_iter(vec![1_i32, 2]);
    let nn = z.neg().neg();
    assert_eq!(nn.weight(&1), 1);
    assert_eq!(nn.weight(&2), 1);
}

#[test]
fn positive_keys_filters_negative() {
    let mut z = ZSet::from_iter(vec![1_i32, 2]);
    z.add_weight(2, -3); // 2 的权重变为 -2
    let pos = z.positive_keys();
    assert_eq!(pos.len(), 1);
    assert_eq!(*pos[0], 1);
}

#[test]
fn integrate_differentiate_semantics() {
    let base = ZSet::from_iter(vec![1_i32, 2]);
    let delta = ZSet::singleton(3_i32);
    let integrated = base.integrate(&delta);
    assert_eq!(integrated.weight(&3), 1);
    let diff = integrated.differentiate(&base);
    assert_eq!(diff.weight(&3), 1);
}

// ──────────────────────────────────────────────
// 2. i64 溢出 bug 猎杀（核心目标）
// ──────────────────────────────────────────────

/// BUG-1 修复验证：add_weight 中 `*w += delta` 在 w 接近 i64::MAX 时溢出 panic。
///
/// 修复：使用 `w.saturating_add(delta)`，饱和到 i64::MAX。
/// 本测试验证修复：不 panic，且权重饱和为 i64::MAX。
#[test]
fn add_weight_overflow_at_i64_max() {
    let mut z = ZSet::singleton(1_i32);
    // 先把权重推到 i64::MAX
    z.add_weight(1, Weight::MAX - 1); // 1 + (MAX-1) = MAX
    assert_eq!(z.weight(&1), Weight::MAX);

    // 再加 1 → 修复后应饱和为 i64::MAX（不 panic）
    let result = catch_unwind(AssertUnwindSafe(|| {
        z.add_weight(1, 1);
    }));
    assert!(
        result.is_ok(),
        "BUG-1：add_weight 在 i64::MAX+1 时溢出 panic，应使用 saturating_add"
    );
    // 饱和后权重仍为 MAX
    assert_eq!(
        z.weight(&1),
        Weight::MAX,
        "BUG-1：add_weight 溢出应饱和为 i64::MAX"
    );
}

/// BUG-1b 修复验证：add_weight 在权重接近 i64::MIN 时下溢。
/// 修复：saturating_add 会饱和到 i64::MIN（不 panic）。
#[test]
fn add_weight_underflow_at_i64_min() {
    let mut z: ZSet<i32> = ZSet::zero();
    z.add_weight(1, Weight::MIN + 1); // 权重 = MIN+1
    assert_eq!(z.weight(&1), Weight::MIN + 1);

    let result = catch_unwind(AssertUnwindSafe(|| {
        z.add_weight(1, -2);
    }));
    assert!(
        result.is_ok(),
        "BUG-1b：add_weight 下溢 panic，应使用 saturating_add"
    );
    // 饱和后权重为 i64::MIN
    assert_eq!(
        z.weight(&1),
        Weight::MIN,
        "BUG-1b：add_weight 下溢应饱和为 i64::MIN"
    );
}

/// BUG-2 修复验证：neg() 中 `-w` 在 w = i64::MIN 时溢出 panic。
/// 修复：使用 `w.saturating_neg()`，i64::MIN → i64::MAX（不 panic）。
#[test]
fn neg_overflow_at_i64_min() {
    let mut z: ZSet<i32> = ZSet::zero();
    z.add_weight(1, Weight::MIN);
    assert_eq!(z.weight(&1), Weight::MIN);

    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = z.neg();
    }));
    assert!(
        result.is_ok(),
        "BUG-2：neg() 在 w=i64::MIN 时 -w 溢出 panic，应使用 saturating_neg"
    );
    let neg = z.neg();
    // i64::MIN 的饱和取反为 i64::MAX
    assert_eq!(
        neg.weight(&1),
        Weight::MAX,
        "BUG-2：neg(i64::MIN) 应饱和为 i64::MAX"
    );
}

/// BUG-2 回归：neg() 对正常负权重的行为。
#[test]
fn neg_normal_negative_weight() {
    let mut z: ZSet<i32> = ZSet::zero();
    z.add_weight(1, -5);
    let neg = z.neg();
    assert_eq!(neg.weight(&1), 5);
}

// ──────────────────────────────────────────────
// 3. ZSetView apply_change 净权重与 diff
// ──────────────────────────────────────────────

#[test]
fn apply_change_insert_delete_net_zero() {
    let mut view = ZSetView::new();
    view.apply_change("t1", b"k1", ChangeOp::Insert);
    assert!(view.contains("t1", b"k1"));
    view.apply_change("t1", b"k1", ChangeOp::Delete);
    // Insert+Delete 净权重 0 → 规范形式下不存在
    assert!(!view.contains("t1", b"k1"));
    assert_eq!(view.cardinality("t1"), 0);
}

#[test]
fn apply_change_update_net_zero_same_key() {
    let mut view = ZSetView::new();
    view.apply_change("t1", b"k1", ChangeOp::Update);
    // Update = Delete + Insert，同 key 净权重 0
    assert!(!view.contains("t1", b"k1"));
    assert_eq!(view.cardinality("t1"), 0);
}

#[test]
fn snapshot_missing_table_is_zero() {
    let view = ZSetView::new();
    let snap = view.snapshot("nonexistent");
    assert!(snap.is_zero());
}

#[test]
fn contains_missing_table_is_false() {
    let view = ZSetView::new();
    assert!(!view.contains("none", b"x"));
    assert_eq!(view.cardinality("none"), 0);
}

#[test]
fn diff_identical_views_is_empty() {
    let mut a = ZSetView::new();
    let b = ZSetView::new();
    a.apply_change("t1", b"k1", ChangeOp::Insert);
    let mut b = b;
    b.apply_change("t1", b"k1", ChangeOp::Insert);
    let d = a.diff(&b);
    assert!(d.is_empty());
}

#[test]
fn diff_adds_and_removes() {
    let mut a = ZSetView::new();
    let mut b = ZSetView::new();
    a.apply_change("t1", b"k1", ChangeOp::Insert);
    a.apply_change("t1", b"k2", ChangeOp::Insert);
    b.apply_change("t1", b"k2", ChangeOp::Insert);
    // a - b 应只含 k1（权重 +1）
    let d = a.diff(&b);
    let z = d.get("t1").expect("t1 应在 diff 中");
    assert_eq!(z.weight(&b"k1".to_vec()), 1);
    assert_eq!(z.weight(&b"k2".to_vec()), 0);
}

#[test]
fn apply_changes_batch() {
    let mut view = ZSetView::new();
    let changes: Vec<(&[u8], ChangeOp)> = vec![
        (b"k1", ChangeOp::Insert),
        (b"k2", ChangeOp::Insert),
        (b"k1", ChangeOp::Delete),
    ];
    view.apply_changes("t1", changes.into_iter());
    assert!(!view.contains("t1", b"k1"));
    assert!(view.contains("t1", b"k2"));
    assert_eq!(view.cardinality("t1"), 1);
}

#[test]
fn diff_empty_views_is_empty() {
    let a = ZSetView::new();
    let b = ZSetView::new();
    assert!(a.diff(&b).is_empty());
}
