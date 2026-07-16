//! ROUND-16: 变异攻击测试 - ZSet 深度边界测试
//!
//! 对 zset_view.rs 进行深度边界测试寻找 bug

use crate::storage::ChangeOp;
use crate::storage::zset_view::{ZSet, ZSetView};

// ============================================================================
// ZSet 权重溢出测试
// ============================================================================

/// 变异攻击：i64::MAX + 1 权重溢出
/// wrapping_add 会回绕到 i64::MIN
#[test]
fn mutation_zset_weight_overflow_max() {
    let mut z: ZSet<String> = ZSet::singleton("a".to_string());
    // 设置权重接近 MAX
    z.add_weight("a".to_string(), i64::MAX - 1); // 权重 = 1 + (MAX-1) = MAX
    assert_eq!(z.weight(&"a".to_string()), i64::MAX);

    // 再 +1 会溢出回绕
    z.add_weight("a".to_string(), 1);
    // wrapping_add: MAX + 1 = MIN
    assert_eq!(
        z.weight(&"a".to_string()),
        i64::MIN,
        "权重溢出应回绕到 i64::MIN"
    );
}

/// 变异攻击：i64::MIN 权重
#[test]
fn mutation_zset_weight_min() {
    let mut z: ZSet<String> = ZSet::zero();
    // 直接设置权重为 MIN（避免初始权重1的影响）
    z.add_weight("a".to_string(), i64::MIN);
    assert_eq!(z.weight(&"a".to_string()), i64::MIN);
}

/// 变异攻击：权重归零时自动清理
#[test]
fn mutation_zset_weight_zero_cleanup() {
    let mut z: ZSet<String> = ZSet::singleton("a".to_string());
    assert_eq!(z.len(), 1);

    // 权重减到0，应该自动清理
    z.add_weight("a".to_string(), -1);
    assert_eq!(z.weight(&"a".to_string()), 0);
    assert_eq!(z.len(), 0, "权重归零应自动清理键");
    assert!(z.is_zero(), "权重归零后应为空 Z-set");
}

/// 变异攻击：负权重
#[test]
fn mutation_zset_negative_weight() {
    let mut z: ZSet<String> = ZSet::zero();
    z.add_weight("a".to_string(), -5);
    assert_eq!(z.weight(&"a".to_string()), -5);

    // negative_keys 应该排除负权重
    assert!(
        z.positive_keys().is_empty(),
        "负权重不应该在 positive_keys 中"
    );
}

/// 变异攻击：add 运算的结合律
#[test]
fn mutation_zset_add_associativity() {
    let a = ZSet::singleton("a".to_string());
    let b = ZSet::singleton("b".to_string());
    let c = ZSet::singleton("c".to_string());

    // (a + b) + c == a + (b + c)
    let left = a.add(&b).add(&c);
    let right = a.add(&b.add(&c));

    assert_eq!(
        left.weight(&"a".to_string()),
        right.weight(&"a".to_string())
    );
    assert_eq!(
        left.weight(&"b".to_string()),
        right.weight(&"b".to_string())
    );
    assert_eq!(
        left.weight(&"c".to_string()),
        right.weight(&"c".to_string())
    );
}

/// 变异攻击：neg 运算后 add 应该为零
#[test]
fn mutation_zset_neg_add_zero() {
    let a = ZSet::singleton("a".to_string());
    let neg_a = a.neg();

    // a + (-a) = 0
    let result = a.add(&neg_a);
    assert!(result.is_zero(), "a + (-a) 应该为零");
}

/// 变异攻击：sub 运算
#[test]
fn mutation_zset_sub() {
    let mut a = ZSet::singleton("a".to_string());
    a.add_weight("b".to_string(), 3);
    let b = ZSet::singleton("a".to_string());

    let result = a.sub(&b);
    assert_eq!(result.weight(&"a".to_string()), 0, "a - a = 0");
    assert_eq!(result.weight(&"b".to_string()), 3, "b 权重不变");
}

// ============================================================================
// ZSetView 变更应用测试
// ============================================================================

/// 变异攻击：Insert 操作
#[test]
fn mutation_view_insert() {
    let mut view = ZSetView::new();
    view.apply_change("t1", b"key1", ChangeOp::Insert);

    assert!(view.contains("t1", b"key1"), "Insert 后应该包含 key1");
    assert_eq!(view.cardinality("t1"), 1);
}

/// 变异攻击：Delete 操作
#[test]
fn mutation_view_delete() {
    let mut view = ZSetView::new();
    view.apply_change("t1", b"key1", ChangeOp::Insert);
    view.apply_change("t1", b"key1", ChangeOp::Delete);

    assert!(!view.contains("t1", b"key1"), "Delete 后不应该包含 key1");
    assert_eq!(view.cardinality("t1"), 0);
}

/// 变异攻击：Update 操作
#[test]
fn mutation_view_update() {
    let mut view = ZSetView::new();
    view.apply_change("t1", b"key1", ChangeOp::Insert);
    view.apply_change("t1", b"key1", ChangeOp::Update);

    // Update = Delete + Insert，权重应该保持1
    assert!(view.contains("t1", b"key1"), "Update 后应该仍包含 key1");
}

/// 变异攻击：Update 不存在的 key
#[test]
fn mutation_view_update_nonexistent_key() {
    let mut view = ZSetView::new();
    // 直接对不存在的 key 执行 Update
    view.apply_change("t1", b"key1", ChangeOp::Update);

    // Update = -1 + 1 = 0，权重应该为0
    // contains 检查权重 > 0，所以应该返回 false
    assert!(
        !view.contains("t1", b"key1"),
        "对不存在的 key 执行 Update，权重应该为0"
    );
}

/// 变异攻击：多次 Insert 同一 key
#[test]
fn mutation_view_multiple_insert_same_key() {
    let mut view = ZSetView::new();
    view.apply_change("t1", b"key1", ChangeOp::Insert);
    view.apply_change("t1", b"key1", ChangeOp::Insert);
    view.apply_change("t1", b"key1", ChangeOp::Insert);

    // 三次 Insert，权重应该为3
    let snap = view.snapshot("t1");
    assert_eq!(snap.weight(&b"key1".to_vec()), 3, "三次 Insert 权重应为3");
    assert_eq!(view.cardinality("t1"), 1, "不同 key 数量应为1");
}

/// 变异攻击：不存在的表
#[test]
fn mutation_view_nonexistent_table() {
    let view = ZSetView::new();

    assert!(!view.contains("nonexistent", b"key1"));
    assert_eq!(view.cardinality("nonexistent"), 0);

    let snap = view.snapshot("nonexistent");
    assert!(snap.is_zero(), "不存在的表快照应为空");
}

/// 变异攻击：diff 运算
#[test]
fn mutation_view_diff() {
    let mut view1 = ZSetView::new();
    view1.apply_change("t1", b"key1", ChangeOp::Insert);
    view1.apply_change("t1", b"key2", ChangeOp::Insert);

    let mut view2 = ZSetView::new();
    view2.apply_change("t1", b"key1", ChangeOp::Insert);

    let diff = view1.diff(&view2);

    // view1 - view2：key1 权重为0（被清理），key2 权重为1
    if let Some(zset) = diff.get("t1") {
        assert_eq!(zset.weight(&b"key1".to_vec()), 0, "key1 差异应为0");
        assert_eq!(zset.weight(&b"key2".to_vec()), 1, "key2 差异应为1");
    } else {
        panic!("diff 应该包含 t1 表的差异");
    }
}

/// 变异攻击：批量变更
#[test]
fn mutation_view_apply_changes_batch() {
    let mut view = ZSetView::new();
    let changes = vec![
        (b"key1".as_slice(), ChangeOp::Insert),
        (b"key2".as_slice(), ChangeOp::Insert),
        (b"key3".as_slice(), ChangeOp::Insert),
        (b"key1".as_slice(), ChangeOp::Delete),
    ];

    view.apply_changes("t1", changes.into_iter().map(|(k, op)| (k, op)));

    assert!(!view.contains("t1", b"key1"), "key1 被 Insert 又 Delete");
    assert!(view.contains("t1", b"key2"));
    assert!(view.contains("t1", b"key3"));
    assert_eq!(view.cardinality("t1"), 2);
}
