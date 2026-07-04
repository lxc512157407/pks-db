//! ZSet bug 猎杀测试
//!
//! 目标：找出 saturating_neg + saturating_add 的边界 bug

use pks_db::storage::zset_view::ZSet;

/// BUG: i64::MIN 取反后相加不等于零
/// saturating_neg(i64::MIN) = i64::MAX
/// saturating_add(i64::MIN, i64::MAX) = -1 ≠ 0
#[test]
fn bug_saturating_neg_min_breaks_involution() {
    let mut a = ZSet::zero();
    a.add_weight(1, i64::MIN);

    let neg_a = a.neg();
    let result = a.add(&neg_a);

    // 数学上 a + (-a) = zero，但 saturating 算术破坏了这个性质
    // 如果 result 不是 zero，则是 bug
    assert!(
        result.is_zero(),
        "BUG: a + (-a) 应为 zero，但权重为 {:?}",
        result.weight(&1)
    );
}

/// 边界：i64::MAX 取反
#[test]
fn bug_saturating_neg_max() {
    let mut a = ZSet::zero();
    a.add_weight(1, i64::MAX);

    let neg_a = a.neg();
    let result = a.add(&neg_a);

    assert!(
        result.is_zero(),
        "BUG: i64::MAX + (-i64::MAX) 应为 zero，但权重为 {:?}",
        result.weight(&1)
    );
}

/// 边界：MIN + MAX 饱和
#[test]
fn saturating_add_min_max() {
    let mut a = ZSet::zero();
    a.add_weight(1, i64::MIN);
    a.add_weight(1, i64::MAX);

    // saturating_add(MIN, MAX) = -1
    assert_eq!(
        a.weight(&1),
        -1,
        "saturating_add(MIN, MAX) 应为 -1"
    );
}

/// 边界：反复取反
#[test]
fn neg_neg_not_identity() {
    let mut a = ZSet::zero();
    a.add_weight(1, i64::MIN);

    let neg_neg_a = a.neg().neg();

    // 数学上 -(-a) = a，但 saturating 算术可能破坏
    assert_eq!(
        neg_neg_a.weight(&1),
        i64::MIN,
        "BUG: -(-a) 应等于 a"
    );
}

/// 边界：零权重键清理后重新插入
#[test]
fn zero_weight_cleanup_and_reinsert() {
    let mut z = ZSet::from_iter(vec![1]);
    z.add_weight(1, -1); // 归零，应清理
    assert!(z.is_empty(), "归零后应为空");

    z.add_weight(1, 1); // 重新插入
    assert_eq!(z.weight(&1), 1);
    assert_eq!(z.len(), 1);
}

/// 边界：大量 add_weight 不溢出
#[test]
fn massive_add_weight_overflow() {
    let mut z = ZSet::zero();
    for _ in 0..1000 {
        z.add_weight(1, i64::MAX / 1000);
    }
    // 应饱和到 i64::MAX
    assert!(z.weight(&1) > 0, "大量累加后应为正");
}
