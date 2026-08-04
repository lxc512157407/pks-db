//! zset_view 边界值与异常值测试
//!
//! 覆盖 ZSet 的边界条件：
//! - zero: 空 Z-set
//! - from_iter: 空迭代 / 单元素 / 多元素
//! - singleton: 单元素
//! - add_weight: 正权重 / 负权重 / 归零清理
//! - add: 并集 / 重叠 / 空
//! - neg: 取反
//! - sub: 减法
//! - weight: 存在 / 不存在
//! - is_zero / len / is_empty
//! - positive_keys: 正权重键
//! - integrate / differentiate: 增量 / 微分
//!
//! Proptest 不变量（≥3）：
//! - add 交换律：a + b == b + a
//! - add 结合律：(a + b) + c == a + (b + c)
//! - neg + add = zero：a + (-a) == zero

use crate::storage::zset_view::{Weight, ZSet};
use proptest::prelude::*;
use rstest::rstest;

// ============================================================
// Section 1: zero / from_iter / singleton 构造测试
// ============================================================

/// zero() 创建空 Z-set
#[test]
fn zset_zero_creates_empty() {
    // Arrange & Act
    let z = ZSet::<i32>::zero();

    // Assert
    assert!(z.is_zero());
    assert_eq!(z.len(), 0);
    assert!(z.is_empty());
}

/// from_iter 空迭代创建空 Z-set
#[test]
fn zset_from_iter_empty() {
    // Arrange & Act
    let z = ZSet::from_iter(Vec::<i32>::new());

    // Assert
    assert!(z.is_zero());
}

/// from_iter 单元素
#[test]
fn zset_from_iter_single() {
    // Arrange & Act
    let z = ZSet::from_iter(vec![42]);

    // Assert
    assert_eq!(z.len(), 1);
    assert_eq!(z.weight(&42), 1);
}

/// from_iter 多元素
#[test]
fn zset_from_iter_multiple() {
    // Arrange & Act
    let z = ZSet::from_iter(vec![1, 2, 3, 4, 5]);

    // Assert
    assert_eq!(z.len(), 5);
    for i in 1..=5 {
        assert_eq!(z.weight(&i), 1);
    }
}

/// from_iter 重复元素累加权重
#[test]
fn zset_from_iter_duplicates() {
    // Arrange & Act
    let z = ZSet::from_iter(vec![1, 2, 1, 2, 1]);

    // Assert
    assert_eq!(z.len(), 2);
    assert_eq!(z.weight(&1), 3);
    assert_eq!(z.weight(&2), 2);
}

/// singleton 创建单元素 Z-set
#[test]
fn zset_singleton() {
    // Arrange & Act
    let z = ZSet::singleton(42);

    // Assert
    assert_eq!(z.len(), 1);
    assert_eq!(z.weight(&42), 1);
}

// ============================================================
// Section 2: add_weight 边界测试
// ============================================================

/// add_weight 正权重
#[test]
fn zset_add_weight_positive() {
    // Arrange
    let mut z = ZSet::zero();

    // Act
    z.add_weight(1, 5);

    // Assert
    assert_eq!(z.weight(&1), 5);
}

/// add_weight 负权重
#[test]
fn zset_add_weight_negative() {
    // Arrange
    let mut z = ZSet::from_iter(vec![1]);

    // Act
    z.add_weight(1, -1);

    // Assert
    assert_eq!(z.weight(&1), 0);
    assert!(z.is_empty()); // 权重归零自动清理
}

/// add_weight 归零清理
#[test]
fn zset_add_weight_zero_removes_key() {
    // Arrange
    let mut z = ZSet::from_iter(vec![1]);

    // Act
    z.add_weight(1, -1);

    // Assert
    assert_eq!(z.len(), 0);
    assert_eq!(z.weight(&1), 0);
}

/// add_weight 零增量不插入
#[test]
fn zset_add_weight_zero_delta_no_insert() {
    // Arrange
    let mut z = ZSet::zero();

    // Act
    z.add_weight(1, 0);

    // Assert
    assert_eq!(z.len(), 0);
}

/// add_weight wrapping 加法（修复：使用 wrapping_add 替代 saturating_add）
#[test]
fn zset_add_weight_wrapping() {
    // Arrange
    let mut z = ZSet::zero();

    // Act
    z.add_weight(1, i64::MAX);
    z.add_weight(1, 1); // wrapping: MAX + 1 = MIN

    // Assert
    assert_eq!(z.weight(&1), i64::MIN);
}

// ============================================================
// Section 3: add / neg / sub 运算测试
// ============================================================

/// add 并集（无重叠）
#[test]
fn zset_add_disjoint() {
    // Arrange
    let a = ZSet::from_iter(vec![1, 2]);
    let b = ZSet::from_iter(vec![3, 4]);

    // Act
    let c = a.add(&b);

    // Assert
    assert_eq!(c.len(), 4);
}

/// add 重叠累加
#[test]
fn zset_add_overlap() {
    // Arrange
    let a = ZSet::from_iter(vec![1, 2]);
    let b = ZSet::from_iter(vec![2, 3]);

    // Act
    let c = a.add(&b);

    // Assert
    assert_eq!(c.len(), 3);
    assert_eq!(c.weight(&2), 2);
}

/// add 空 Z-set
#[test]
fn zset_add_with_zero() {
    // Arrange
    let a = ZSet::from_iter(vec![1, 2]);
    let zero = ZSet::zero();

    // Act
    let c = a.add(&zero);

    // Assert
    assert_eq!(c.len(), 2);
}

/// neg 取反
#[test]
fn zset_neg() {
    // Arrange
    let a = ZSet::from_iter(vec![1, 2]);

    // Act
    let b = a.neg();

    // Assert
    assert_eq!(b.weight(&1), -1);
    assert_eq!(b.weight(&2), -1);
}

/// sub 减法
#[test]
fn zset_sub() {
    // Arrange
    let a = ZSet::from_iter(vec![1, 2, 3]);
    let b = ZSet::from_iter(vec![2]);

    // Act
    let c = a.sub(&b);

    // Assert
    assert_eq!(c.len(), 2);
    assert_eq!(c.weight(&1), 1);
    assert_eq!(c.weight(&2), 0);
    assert_eq!(c.weight(&3), 1);
}

// ============================================================
// Section 4: weight / is_zero / len / is_empty 测试
// ============================================================

/// weight 不存在的键返回 0
#[test]
fn zset_weight_nonexistent() {
    // Arrange
    let z = ZSet::from_iter(vec![1, 2]);

    // Act & Assert
    assert_eq!(z.weight(&3), 0);
}

/// is_zero 空 Z-set
#[test]
fn zset_is_zero_empty() {
    // Arrange
    let z = ZSet::<i32>::zero();

    // Act & Assert
    assert!(z.is_zero());
}

/// is_zero 非空 Z-set
#[test]
fn zset_is_zero_nonempty() {
    // Arrange
    let z = ZSet::from_iter(vec![1]);

    // Act & Assert
    assert!(!z.is_zero());
}

/// len 空 Z-set
#[test]
fn zset_len_empty() {
    // Arrange
    let z = ZSet::<i32>::zero();

    // Act & Assert
    assert_eq!(z.len(), 0);
}

/// is_empty 非空 Z-set
#[test]
fn zset_is_empty_nonempty() {
    // Arrange
    let z = ZSet::from_iter(vec![1]);

    // Act & Assert
    assert!(!z.is_empty());
}

// ============================================================
// Section 5: positive_keys 测试
// ============================================================

/// positive_keys 全正权重
#[test]
fn zset_positive_keys_all_positive() {
    // Arrange
    let z = ZSet::from_iter(vec![1, 2, 3]);

    // Act
    let keys = z.positive_keys();

    // Assert
    assert_eq!(keys.len(), 3);
}

/// positive_keys 含负权重
#[test]
fn zset_positive_keys_with_negative() {
    // Arrange
    let mut z = ZSet::from_iter(vec![1, 2, 3]);
    z.add_weight(2, -2); // 权重变为 -1

    // Act
    let keys = z.positive_keys();

    // Assert
    assert_eq!(keys.len(), 2); // 只有 1 和 3
}

/// positive_keys 空 Z-set
#[test]
fn zset_positive_keys_empty() {
    // Arrange
    let z = ZSet::<i32>::zero();

    // Act
    let keys = z.positive_keys();

    // Assert
    assert!(keys.is_empty());
}

// ============================================================
// Section 6: integrate / differentiate 测试
// ============================================================

/// integrate 累加增量
#[test]
fn zset_integrate() {
    // Arrange
    let current = ZSet::from_iter(vec![1, 2]);
    let delta = ZSet::from_iter(vec![2, 3]);

    // Act
    let result = current.integrate(&delta);

    // Assert
    assert_eq!(result.len(), 3);
    assert_eq!(result.weight(&2), 2);
}

/// differentiate 计算差分（prev - curr）
#[test]
fn zset_differentiate() {
    // Arrange
    let prev = ZSet::from_iter(vec![1, 2]);
    let curr = ZSet::from_iter(vec![2, 3]);

    // Act
    let result = prev.differentiate(&curr);

    // Assert
    // differentiate = prev.sub(curr) = prev + neg(curr)
    // prev = {1:1, 2:1}, curr = {2:1, 3:1}
    // result = {1:1, 2:0, 3:-1}
    assert_eq!(result.weight(&1), 1); // 在 prev 中有，curr 中无 → 1
    assert_eq!(result.weight(&2), 0); // 两边都有 → 0
    assert_eq!(result.weight(&3), -1); // 在 prev 中无，curr 中有 → -1
}

// ============================================================
// Section 7: iter 测试
// ============================================================

/// iter 遍历所有键值对
#[test]
fn zset_iter() {
    // Arrange
    let z = ZSet::from_iter(vec![1, 2, 3]);

    // Act
    let pairs: Vec<_> = z.iter().collect();

    // Assert
    assert_eq!(pairs.len(), 3);
}

/// iter 空 Z-set
#[test]
fn zset_iter_empty() {
    // Arrange
    let z = ZSet::<i32>::zero();

    // Act
    let pairs: Vec<_> = z.iter().collect();

    // Assert
    assert!(pairs.is_empty());
}

// ============================================================
// Section 8: rstest 参数化测试（铁律 22）
// ============================================================

#[rstest]
#[case(vec![], 0)]
#[case(vec![1], 1)]
#[case(vec![1, 2, 3], 3)]
#[case(vec![1, 1, 1], 1)] // 重复元素只算一个键
fn zset_from_iter_len(#[case] items: Vec<i32>, #[case] expected_len: usize) {
    // Arrange & Act
    let z = ZSet::from_iter(items);

    // Assert
    assert_eq!(z.len(), expected_len);
}

#[rstest]
#[case(0, 1, 1)] // 0 + 1 = 1
#[case(1, -1, 0)] // 1 + (-1) = 0
#[case(1, -2, -1)] // 1 + (-2) = -1
#[case(5, 3, 8)] // 5 + 3 = 8
fn zset_add_weight_various(
    #[case] initial: Weight,
    #[case] delta: Weight,
    #[case] expected: Weight,
) {
    // Arrange
    let mut z = ZSet::zero();
    if initial != 0 {
        z.add_weight(1, initial);
    }

    // Act
    z.add_weight(1, delta);

    // Assert
    assert_eq!(z.weight(&1), expected);
}

// ============================================================
// Section 9: Proptest 不变量（≥3，铁律 29 步骤 C）
// ============================================================

proptest! {
    /// add 交换律：a + b == b + a
    #[test]
    fn proptest_add_commutative(
        a_keys in proptest::collection::vec(0i32..100, 0..20),
        b_keys in proptest::collection::vec(0i32..100, 0..20),
    ) {
        let a = ZSet::from_iter(a_keys);
        let b = ZSet::from_iter(b_keys);

        let ab = a.add(&b);
        let ba = b.add(&a);

        prop_assert_eq!(ab.len(), ba.len());
        for k in 0..100 {
            prop_assert_eq!(ab.weight(&k), ba.weight(&k));
        }
    }

    /// add 结合律：(a + b) + c == a + (b + c)
    #[test]
    fn proptest_add_associative(
        a_keys in proptest::collection::vec(0i32..50, 0..10),
        b_keys in proptest::collection::vec(0i32..50, 0..10),
        c_keys in proptest::collection::vec(0i32..50, 0..10),
    ) {
        let a = ZSet::from_iter(a_keys);
        let b = ZSet::from_iter(b_keys);
        let c = ZSet::from_iter(c_keys);

        let ab_c = a.add(&b).add(&c);
        let a_bc = a.add(&b.add(&c));

        for k in 0..50 {
            prop_assert_eq!(ab_c.weight(&k), a_bc.weight(&k));
        }
    }

    /// neg + add = zero：a + (-a) == zero
    #[test]
    fn proptest_neg_add_zero(
        keys in proptest::collection::vec(0i32..100, 1..20),
    ) {
        let a = ZSet::from_iter(keys);
        let neg_a = a.neg();
        let result = a.add(&neg_a);

        prop_assert!(result.is_zero(), "a + (-a) 应为 zero");
    }

    /// sub = add(neg)：a - b == a + (-b)
    #[test]
    fn proptest_sub_equals_add_neg(
        a_keys in proptest::collection::vec(0i32..50, 0..10),
        b_keys in proptest::collection::vec(0i32..50, 0..10),
    ) {
        let a = ZSet::from_iter(a_keys);
        let b = ZSet::from_iter(b_keys);

        let sub_result = a.sub(&b);
        let add_neg_result = a.add(&b.neg());

        for k in 0..50 {
            prop_assert_eq!(sub_result.weight(&k), add_neg_result.weight(&k));
        }
    }

    /// len <= 所有键数（含负权重）
    #[test]
    fn proptest_len_non_negative(
        keys in proptest::collection::vec(0i32..100, 0..50),
    ) {
        let z = ZSet::from_iter(keys);
        prop_assert!(z.len() <= 100, "len 应非负且有界");
    }
}
