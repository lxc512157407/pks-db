//! storage/zset_view.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/zset_view.rs（233 行）。
//! 覆盖 Z-set 代数（zero/add/neg/sub）与增量物化视图 ZSetView。
//!
//! 覆盖分支：
//! - **ZSet**：zero / from_iter / singleton / add_weight(存在键累加/归零清理/新键非零插入/新键零不插入)
//!   / add / neg / sub / weight(存在/缺失) / is_zero / len / is_empty / iter / positive_keys
//! - **ZSetView**：new / Default / apply_change(Insert/Delete/Update) / apply_changes
//!   / snapshot(存在表/缺失表) / contains(正权重/表缺失) / cardinality(存在/缺失) / diff

use pks_db::storage::ChangeOp;
use pks_db::storage::zset_view::{ZSet, ZSetView};

// ====================================================================
// ZSet：构造
// ====================================================================

/// zero() 创建空 Z-set。
#[test]
fn zset_zero_is_empty() {
    let z: ZSet<String> = ZSet::zero();
    assert!(z.is_zero());
    assert!(z.is_empty());
    assert_eq!(z.len(), 0);
}

/// from_iter() 每个元素权重 1。
#[test]
fn zset_from_iter_weights_one() {
    let z = ZSet::from_iter(vec!["a".to_string(), "b".to_string(), "c".to_string()]);
    assert_eq!(z.len(), 3);
    assert_eq!(z.weight(&"a".to_string()), 1);
    assert_eq!(z.weight(&"b".to_string()), 1);
    assert_eq!(z.weight(&"c".to_string()), 1);
}

/// singleton() 单元素权重 1。
#[test]
fn zset_singleton() {
    let z = ZSet::singleton("key".to_string());
    assert_eq!(z.len(), 1);
    assert_eq!(z.weight(&"key".to_string()), 1);
}

// ====================================================================
// ZSet::add_weight：核心分支
// ====================================================================

/// add_weight：新键 delta != 0 → 插入。
#[test]
fn add_weight_new_key_nonzero_inserts() {
    let mut z: ZSet<String> = ZSet::zero();
    z.add_weight("a".into(), 5);
    assert_eq!(z.weight(&"a".into()), 5);
    assert_eq!(z.len(), 1);
}

/// add_weight：新键 delta == 0 → 不插入。
#[test]
fn add_weight_new_key_zero_no_insert() {
    let mut z: ZSet<String> = ZSet::zero();
    z.add_weight("a".into(), 0);
    assert_eq!(z.len(), 0, "delta=0 的新键不应插入");
    assert!(z.is_zero());
}

/// add_weight：存在键累加后非零 → 保留。
#[test]
fn add_weight_existing_key_nonzero_keeps() {
    let mut z: ZSet<String> = ZSet::zero();
    z.add_weight("a".into(), 3);
    z.add_weight("a".into(), 2);
    assert_eq!(z.weight(&"a".into()), 5);
}

/// add_weight：存在键累加后归零 → 自动移除。
#[test]
fn add_weight_existing_key_zero_removes() {
    let mut z: ZSet<String> = ZSet::zero();
    z.add_weight("a".into(), 3);
    assert_eq!(z.len(), 1);
    z.add_weight("a".into(), -3);
    assert_eq!(z.len(), 0, "权重归零应自动移除键");
    assert_eq!(z.weight(&"a".into()), 0);
}

// ====================================================================
// ZSet：add / neg / sub
// ====================================================================

/// add：同键权重相加。
#[test]
fn zset_add_merges_weights() {
    let mut a: ZSet<String> = ZSet::zero();
    a.add_weight("x".into(), 2);
    a.add_weight("y".into(), 1);
    let mut b: ZSet<String> = ZSet::zero();
    b.add_weight("x".into(), 3);
    b.add_weight("z".into(), 1);
    let c = a.add(&b);
    assert_eq!(c.weight(&"x".into()), 5, "x: 2+3=5");
    assert_eq!(c.weight(&"y".into()), 1);
    assert_eq!(c.weight(&"z".into()), 1);
    // 原始 a/b 不变
    assert_eq!(a.weight(&"x".into()), 2);
    assert_eq!(b.weight(&"x".into()), 3);
}

/// add：权重抵消归零的键被清理。
#[test]
fn zset_add_cancels_to_zero() {
    let mut a: ZSet<String> = ZSet::zero();
    a.add_weight("x".into(), 3);
    let mut b: ZSet<String> = ZSet::zero();
    b.add_weight("x".into(), -3);
    let c = a.add(&b);
    assert!(c.is_zero(), "3 + (-3) = 0 → 空 Z-set");
}

/// neg：所有权重取反。
#[test]
fn zset_neg_negates_weights() {
    let mut z: ZSet<String> = ZSet::zero();
    z.add_weight("a".into(), 5);
    z.add_weight("b".into(), -3);
    let neg = z.neg();
    assert_eq!(neg.weight(&"a".into()), -5);
    assert_eq!(neg.weight(&"b".into()), 3);
}

/// sub：self - other = self + (-other)。
#[test]
fn zset_sub() {
    let mut a: ZSet<String> = ZSet::zero();
    a.add_weight("x".into(), 5);
    let mut b: ZSet<String> = ZSet::zero();
    b.add_weight("x".into(), 2);
    let diff = a.sub(&b);
    assert_eq!(diff.weight(&"x".into()), 3, "5 - 2 = 3");
}

// ====================================================================
// ZSet：weight / iter / positive_keys
// ====================================================================

/// weight：缺失键返回 0。
#[test]
fn zset_weight_missing_returns_zero() {
    let z: ZSet<String> = ZSet::zero();
    assert_eq!(z.weight(&"absent".into()), 0);
}

/// iter：遍历所有 (key, weight) 对。
#[test]
fn zset_iter() {
    let z = ZSet::from_iter(vec!["a".to_string(), "b".to_string()]);
    let pairs: std::collections::HashMap<&String, &i64> = z.iter().collect();
    assert_eq!(pairs.len(), 2);
    assert_eq!(*pairs[&"a".to_string()], 1);
}

/// positive_keys：仅保留正权重键。
#[test]
fn zset_positive_keys() {
    let mut z: ZSet<String> = ZSet::zero();
    z.add_weight("pos".into(), 3);
    z.add_weight("neg".into(), -2);
    z.add_weight("zero".into(), 0); // 不会插入
    let pos = z.positive_keys();
    assert_eq!(pos.len(), 1);
    assert_eq!(*pos[0], "pos");
}

// ====================================================================
// ZSetView：构造与 apply_change
// ====================================================================

/// new() / Default 创建空视图。
#[test]
fn zset_view_new_and_default() {
    let v = ZSetView::new();
    assert_eq!(v.cardinality("any"), 0);
    let v2 = ZSetView::default();
    assert_eq!(v2.cardinality("any"), 0);
}

/// apply_change Insert → 权重 +1。
#[test]
fn apply_change_insert() {
    let mut v = ZSetView::new();
    v.apply_change("users", b"alice", ChangeOp::Insert);
    assert!(v.contains("users", b"alice"));
    assert_eq!(v.cardinality("users"), 1);
}

/// apply_change Delete → 权重 -1。
#[test]
fn apply_change_delete() {
    let mut v = ZSetView::new();
    v.apply_change("users", b"alice", ChangeOp::Insert);
    v.apply_change("users", b"alice", ChangeOp::Delete);
    assert!(!v.contains("users", b"alice"), "权重归零后 contains=false");
    assert_eq!(v.cardinality("users"), 0, "权重归零后 cardinality=0");
}

/// apply_change Update → -1 +1 净权重不变。
#[test]
fn apply_change_update_net_zero() {
    let mut v = ZSetView::new();
    v.apply_change("users", b"alice", ChangeOp::Insert);
    v.apply_change("users", b"alice", ChangeOp::Update);
    // Insert(+1) + Update(-1+1) = +1 净权重
    assert!(v.contains("users", b"alice"));
    assert_eq!(v.cardinality("users"), 1);
}

/// apply_changes 批量应用。
#[test]
fn apply_changes_batch() {
    let mut v = ZSetView::new();
    let changes: Vec<(&[u8], ChangeOp)> = vec![
        (b"a", ChangeOp::Insert),
        (b"b", ChangeOp::Insert),
        (b"c", ChangeOp::Insert), // c: +1
        (b"c", ChangeOp::Delete), // c: 0 → 归零清理
    ];
    v.apply_changes("t", changes);
    assert!(v.contains("t", b"a"));
    assert!(v.contains("t", b"b"));
    assert!(!v.contains("t", b"c"), "c 权重归零后 contains=false");
    assert_eq!(v.cardinality("t"), 2, "a+b 存在，c 归零清理");
}

// ====================================================================
// ZSetView：snapshot / contains / cardinality
// ====================================================================

/// snapshot：存在表返回克隆，缺失表返回 zero。
#[test]
fn snapshot_existing_and_missing() {
    let mut v = ZSetView::new();
    v.apply_change("users", b"k", ChangeOp::Insert);
    let snap = v.snapshot("users");
    assert_eq!(snap.len(), 1);
    let empty = v.snapshot("nonexistent");
    assert!(empty.is_zero(), "缺失表返回空 Z-set");
}

/// contains：表缺失 → false。
#[test]
fn contains_missing_table_returns_false() {
    let v = ZSetView::new();
    assert!(!v.contains("nonexistent", b"k"));
}

/// cardinality：表缺失 → 0。
#[test]
fn cardinality_missing_table_returns_zero() {
    let v = ZSetView::new();
    assert_eq!(v.cardinality("nonexistent"), 0);
}

// ====================================================================
// ZSetView::diff
// ====================================================================

/// diff：返回 self - other 的差异（正权重新增，负权重删除）。
#[test]
fn diff_returns_positive_and_negative() {
    let mut a = ZSetView::new();
    a.apply_change("t", b"new", ChangeOp::Insert); // a 有 new
    a.apply_change("t", b"shared", ChangeOp::Insert); // a 有 shared

    let mut b = ZSetView::new();
    b.apply_change("t", b"shared", ChangeOp::Insert); // b 有 shared
    b.apply_change("t", b"old", ChangeOp::Insert); // b 有 old

    let diff = a.diff(&b);
    let t_diff = diff.get("t").expect("表 t 应有差异");
    assert_eq!(t_diff.weight(&b"new".to_vec()), 1, "new 仅 a 有 → +1");
    assert_eq!(
        t_diff.weight(&b"shared".to_vec()),
        0,
        "shared 双方都有 → 0（清理）"
    );
    assert_eq!(t_diff.weight(&b"old".to_vec()), -1, "old 仅 b 有 → -1");
}

/// diff：相同视图无差异。
#[test]
fn diff_identical_views_no_difference() {
    let mut a = ZSetView::new();
    a.apply_change("t", b"k", ChangeOp::Insert);
    let b = a.snapshot("t"); // 不用于 diff
    let mut bv = ZSetView::new();
    bv.apply_change("t", b"k", ChangeOp::Insert);
    let _ = b; // 避免 unused
    let diff = a.diff(&bv);
    assert!(diff.is_empty(), "相同视图无差异");
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：add 满足交换律 add(a,b) == add(b,a)。
    #[test]
    fn zset_add_commutative(
        av in -10i64..10,
        bv in -10i64..10
    ) {
        let mut a: ZSet<String> = ZSet::zero();
        a.add_weight("k".into(), av);
        let mut b: ZSet<String> = ZSet::zero();
        b.add_weight("k".into(), bv);
        let ab = a.add(&b);
        let ba = b.add(&a);
        prop_assert_eq!(ab.weight(&"k".into()), ba.weight(&"k".into()));
    }

    /// 不变量：neg(neg(z)) == z（双重取反复原）。
    #[test]
    fn zset_double_neg_identity(w in -100i64..100) {
        let mut z: ZSet<String> = ZSet::zero();
        z.add_weight("k".into(), w);
        let nn = z.neg().neg();
        prop_assert_eq!(nn.weight(&"k".into()), w);
    }
}
