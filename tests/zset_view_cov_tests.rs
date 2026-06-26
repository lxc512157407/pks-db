//! Z-set 增量物化视图覆盖率驱动测试
//!
//! 覆盖 src/storage/zset_view.rs 全部公开 API：
//! - ZSet<K>: zero / from_iter / singleton / add_weight / add / neg / sub /
//!   weight / is_zero / len / is_empty / iter / positive_keys
//! - ZSetView: new / default / apply_change / apply_changes / snapshot /
//!   contains / cardinality / diff
//!
//! 每个测试遵循 AAA (Arrange-Act-Assert) 模式 + 精确断言。

use pks_db::storage::ChangeOp;
use pks_db::storage::zset_view::{ZSet, ZSetView};

// =========================================================================
// ZSet<K> 基础构造
// =========================================================================

#[test]
fn zset_zero_creates_empty_zset() {
    // Arrange: 无前置条件

    // Act
    let z = ZSet::<String>::zero();

    // Assert: 空集
    assert!(z.is_zero());
    assert!(z.is_empty());
    assert_eq!(z.len(), 0);
}

#[test]
fn zset_default_equals_zero() {
    // Arrange
    let z = ZSet::<i32>::zero();

    // Act
    let d = ZSet::<i32>::default();

    // Assert: zero() 与 Default::default() 等价
    assert_eq!(z.len(), d.len());
    assert!(z.is_zero() && d.is_zero());
}

#[test]
fn zset_from_iter_assigns_weight_one_to_each_element() {
    // Arrange
    let keys = vec!["a", "b", "c"];

    // Act
    let z = ZSet::from_iter(keys);

    // Assert: 每个元素权重为 1
    assert_eq!(z.len(), 3);
    assert_eq!(z.weight(&"a"), 1);
    assert_eq!(z.weight(&"b"), 1);
    assert_eq!(z.weight(&"c"), 1);
}

#[test]
fn zset_from_iter_deduplicates_duplicate_keys() {
    // Arrange: 重复键应累加权重
    let keys = vec!["x", "x", "x"];

    // Act
    let z = ZSet::from_iter(keys);

    // Assert: 同键 3 次出现 → 权重 3
    assert_eq!(z.len(), 1);
    assert_eq!(z.weight(&"x"), 3);
}

#[test]
fn zset_from_iter_empty_iterator_produces_zero() {
    // Arrange
    let keys: Vec<&str> = vec![];

    // Act
    let z = ZSet::from_iter(keys);

    // Assert
    assert!(z.is_zero());
}

#[test]
fn zset_singleton_has_single_key_with_weight_one() {
    // Arrange
    let key = 42i32;

    // Act
    let z = ZSet::singleton(key);

    // Assert
    assert_eq!(z.len(), 1);
    assert_eq!(z.weight(&42), 1);
    assert!(!z.is_zero());
}

// =========================================================================
// ZSet<K> add_weight 分支覆盖
// =========================================================================

#[test]
fn add_weight_new_key_nonzero_delta_inserts() {
    // Arrange
    let mut z = ZSet::<&str>::zero();

    // Act: 新键 + 非零 delta
    z.add_weight("hello", 5);

    // Assert
    assert_eq!(z.weight(&"hello"), 5);
    assert_eq!(z.len(), 1);
}

#[test]
fn add_weight_new_key_zero_delta_is_noop() {
    // Arrange
    let mut z = ZSet::<&str>::zero();

    // Act: 新键 + delta=0 → 不插入
    z.add_weight("ghost", 0);

    // Assert: 键不存在
    assert_eq!(z.weight(&"ghost"), 0);
    assert_eq!(z.len(), 0);
    assert!(z.is_zero());
}

#[test]
fn add_weight_existing_key_accumulates_weight() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("k", 3);

    // Act: 已有键 + 正 delta
    z.add_weight("k", 4);

    // Assert: 3 + 4 = 7
    assert_eq!(z.weight(&"k"), 7);
}

#[test]
fn add_weight_existing_key_negative_delta_subtracts() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("k", 10);

    // Act: 已有键 + 负 delta
    z.add_weight("k", -3);

    // Assert: 10 - 3 = 7
    assert_eq!(z.weight(&"k"), 7);
}

#[test]
fn add_weight_existing_key_weight_to_zero_removes_key() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("doomed", 5);

    // Act: 权重归零 → 自动移除
    z.add_weight("doomed", -5);

    // Assert
    assert_eq!(z.weight(&"doomed"), 0);
    assert_eq!(z.len(), 0);
    assert!(z.is_zero());
}

#[test]
fn add_weight_existing_key_crosses_zero_becomes_negative() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("k", 2);

    // Act: 权重穿过零变为负（不归零，负权重保留）
    z.add_weight("k", -5);

    // Assert: 2 - 5 = -3（负权重保留）
    assert_eq!(z.weight(&"k"), -3);
    assert_eq!(z.len(), 1);
}

#[test]
fn add_weight_existing_negative_key_to_zero_removes() {
    // Arrange: 从负权重到零
    let mut z = ZSet::<&str>::zero();
    z.add_weight("k", -3);

    // Act
    z.add_weight("k", 3);

    // Assert: -3 + 3 = 0 → 移除
    assert_eq!(z.weight(&"k"), 0);
    assert!(z.is_zero());
}

// =========================================================================
// ZSet<K> add (加法运算)
// =========================================================================

#[test]
fn zset_add_disjoint_keys_merges() {
    // Arrange
    let a = ZSet::from_iter(vec!["a", "b"]);
    let b = ZSet::from_iter(vec!["c", "d"]);

    // Act
    let result = a.add(&b);

    // Assert
    assert_eq!(result.len(), 4);
    assert_eq!(result.weight(&"a"), 1);
    assert_eq!(result.weight(&"d"), 1);
}

#[test]
fn zset_add_overlapping_keys_sums_weights() {
    // Arrange
    let mut a = ZSet::<&str>::zero();
    a.add_weight("x", 3);
    let mut b = ZSet::<&str>::zero();
    b.add_weight("x", 5);

    // Act
    let result = a.add(&b);

    // Assert: 3 + 5 = 8
    assert_eq!(result.weight(&"x"), 8);
}

#[test]
fn zset_add_cancelling_weights_removes_key() {
    // Arrange
    let mut a = ZSet::<&str>::zero();
    a.add_weight("x", 5);
    let mut b = ZSet::<&str>::zero();
    b.add_weight("x", -5);

    // Act: 5 + (-5) = 0 → 自动移除
    let result = a.add(&b);

    // Assert
    assert_eq!(result.weight(&"x"), 0);
    assert!(result.is_zero());
}

#[test]
fn zset_add_does_not_modify_operands() {
    // Arrange
    let a = ZSet::from_iter(vec!["a"]);
    let b = ZSet::from_iter(vec!["b"]);

    // Act
    let _result = a.add(&b);

    // Assert: 原始 Z-set 未被修改
    assert_eq!(a.len(), 1);
    assert_eq!(a.weight(&"a"), 1);
    assert_eq!(b.len(), 1);
    assert_eq!(b.weight(&"b"), 1);
}

#[test]
fn zset_add_with_zero_is_identity() {
    // Arrange
    let a = ZSet::from_iter(vec!["a", "b"]);
    let zero = ZSet::<&str>::zero();

    // Act
    let result = a.add(&zero);

    // Assert: a + 0 = a
    assert_eq!(result.len(), 2);
    assert_eq!(result.weight(&"a"), 1);
    assert_eq!(result.weight(&"b"), 1);
}

#[test]
fn zset_add_zero_to_zero_is_zero() {
    // Arrange
    let z1 = ZSet::<&str>::zero();
    let z2 = ZSet::<&str>::zero();

    // Act
    let result = z1.add(&z2);

    // Assert
    assert!(result.is_zero());
}

// =========================================================================
// ZSet<K> neg (取反运算)
// =========================================================================

#[test]
fn zset_neg_flips_all_weights() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("pos", 5);
    z.add_weight("neg", -3);

    // Act
    let result = z.neg();

    // Assert
    assert_eq!(result.weight(&"pos"), -5);
    assert_eq!(result.weight(&"neg"), 3);
}

#[test]
fn zset_neg_of_zero_is_zero() {
    // Arrange
    let z = ZSet::<i32>::zero();

    // Act
    let result = z.neg();

    // Assert
    assert!(result.is_zero());
}

#[test]
fn zset_neg_does_not_modify_original() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("k", 7);

    // Act
    let _result = z.neg();

    // Assert: 原始未变
    assert_eq!(z.weight(&"k"), 7);
}

#[test]
fn zset_double_neg_is_identity() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("a", 3);
    z.add_weight("b", -2);

    // Act: neg(neg(z)) = z
    let result = z.neg().neg();

    // Assert
    assert_eq!(result.weight(&"a"), 3);
    assert_eq!(result.weight(&"b"), -2);
}

// =========================================================================
// ZSet<K> sub (减法运算)
// =========================================================================

#[test]
fn zset_sub_disjoint_keys() {
    // Arrange
    let a = ZSet::from_iter(vec!["a", "b"]);
    let b = ZSet::from_iter(vec!["c"]);

    // Act: a - b
    let result = a.sub(&b);

    // Assert
    assert_eq!(result.weight(&"a"), 1);
    assert_eq!(result.weight(&"b"), 1);
    assert_eq!(result.weight(&"c"), -1);
}

#[test]
fn zset_sub_same_zset_is_zero() {
    // Arrange
    let a = ZSet::from_iter(vec!["x", "y", "z"]);

    // Act: a - a = 0
    let result = a.sub(&a);

    // Assert
    assert!(result.is_zero());
}

#[test]
fn zset_sub_overlapping_keys() {
    // Arrange
    let mut a = ZSet::<&str>::zero();
    a.add_weight("k", 10);
    let mut b = ZSet::<&str>::zero();
    b.add_weight("k", 3);

    // Act: 10 - 3 = 7
    let result = a.sub(&b);

    // Assert
    assert_eq!(result.weight(&"k"), 7);
}

// =========================================================================
// ZSet<K> weight / is_zero / len / is_empty / iter
// =========================================================================

#[test]
fn weight_nonexistent_key_returns_zero() {
    // Arrange
    let z = ZSet::from_iter(vec!["a"]);

    // Act & Assert
    assert_eq!(z.weight(&"nonexistent"), 0);
}

#[test]
fn weight_existing_key_returns_stored_value() {
    // Arrange
    let mut z = ZSet::<i32>::zero();
    z.add_weight(100, 42);

    // Act & Assert
    assert_eq!(z.weight(&100), 42);
}

#[test]
fn is_zero_true_for_empty_zset() {
    // Arrange
    let z = ZSet::<String>::zero();

    // Act & Assert
    assert!(z.is_zero());
}

#[test]
fn is_zero_false_for_non_empty_zset() {
    // Arrange
    let z = ZSet::singleton(1i32);

    // Act & Assert
    assert!(!z.is_zero());
}

#[test]
fn len_counts_distinct_keys() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("a", 1);
    z.add_weight("b", 1);
    z.add_weight("c", 1);

    // Act & Assert
    assert_eq!(z.len(), 3);
}

#[test]
fn len_excludes_zero_weight_keys() {
    // Arrange: 权重归零后自动移除
    let mut z = ZSet::<&str>::zero();
    z.add_weight("a", 1);
    z.add_weight("a", -1); // 归零移除
    z.add_weight("b", 2);

    // Act & Assert
    assert_eq!(z.len(), 1);
}

#[test]
fn iter_yields_all_key_weight_pairs() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("a", 1);
    z.add_weight("b", -2);
    z.add_weight("c", 3);

    // Act
    let pairs: std::collections::HashMap<&&str, i64> = z.iter().map(|(k, w)| (k, *w)).collect();

    // Assert
    assert_eq!(pairs.len(), 3);
    assert_eq!(pairs[&&"a"], 1);
    assert_eq!(pairs[&&"b"], -2);
    assert_eq!(pairs[&&"c"], 3);
}

#[test]
fn iter_on_empty_zset_yields_nothing() {
    // Arrange
    let z = ZSet::<i32>::zero();

    // Act
    let count = z.iter().count();

    // Assert
    assert_eq!(count, 0);
}

// =========================================================================
// ZSet<K> positive_keys
// =========================================================================

#[test]
fn positive_keys_returns_only_positive_weight_keys() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("pos1", 3);
    z.add_weight("pos2", 1);
    z.add_weight("neg1", -5);
    z.add_weight("neg2", -1);

    // Act
    let mut keys: Vec<&&str> = z.positive_keys();
    keys.sort();

    // Assert
    assert_eq!(keys, vec![&"pos1", &"pos2"]);
}

#[test]
fn positive_keys_empty_when_all_negative() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("neg", -1);

    // Act
    let keys = z.positive_keys();

    // Assert
    assert!(keys.is_empty());
}

#[test]
fn positive_keys_empty_for_zero_zset() {
    // Arrange
    let z = ZSet::<i32>::zero();

    // Act
    let keys = z.positive_keys();

    // Assert
    assert!(keys.is_empty());
}

// =========================================================================
// ZSetView 基础
// =========================================================================

#[test]
fn zsetview_new_creates_empty_view() {
    // Arrange & Act
    let view = ZSetView::new();

    // Assert
    assert_eq!(view.cardinality("any_table"), 0);
    assert!(!view.contains("any_table", b"any_key"));
}

#[test]
fn zsetview_default_equals_new() {
    // Arrange & Act
    let view = ZSetView::default();

    // Assert
    assert_eq!(view.cardinality("t"), 0);
}

// =========================================================================
// ZSetView apply_change (Insert / Delete / Update)
// =========================================================================

#[test]
fn apply_change_insert_adds_weight_one() {
    // Arrange
    let mut view = ZSetView::new();

    // Act
    view.apply_change("users", b"alice", ChangeOp::Insert);

    // Assert
    assert!(view.contains("users", b"alice"));
    assert_eq!(view.cardinality("users"), 1);
}

#[test]
fn apply_change_delete_subtracts_weight_one() {
    // Arrange
    let mut view = ZSetView::new();
    view.apply_change("users", b"alice", ChangeOp::Insert);

    // Act
    view.apply_change("users", b"alice", ChangeOp::Delete);

    // Assert: 权重归零，key 被移除
    assert!(!view.contains("users", b"alice"));
    assert_eq!(view.cardinality("users"), 0);
}

#[test]
fn apply_change_delete_nonexistent_key_creates_negative_weight() {
    // Arrange
    let mut view = ZSetView::new();

    // Act: 删除不存在的 key → 权重 -1
    view.apply_change("users", b"ghost", ChangeOp::Delete);

    // Assert: weight = -1，contains 返回 false（权重不 > 0）
    assert!(!view.contains("users", b"ghost"));
    assert_eq!(view.cardinality("users"), 1); // 负权重 key 仍在 Z-set 中
}

#[test]
fn apply_change_update_is_delete_then_insert() {
    // Arrange
    let mut view = ZSetView::new();
    view.apply_change("users", b"alice", ChangeOp::Insert);

    // Act: Update = Delete(-1) + Insert(+1) → 净权重不变
    view.apply_change("users", b"alice", ChangeOp::Update);

    // Assert: 权重仍为 1
    assert!(view.contains("users", b"alice"));
    assert_eq!(view.cardinality("users"), 1);
}

#[test]
fn apply_change_update_on_nonexistent_key() {
    // Arrange
    let mut view = ZSetView::new();

    // Act: 对不存在 key 做 Update → -1 + 1 = 0 → key 被移除
    view.apply_change("users", b"ghost", ChangeOp::Update);

    // Assert: 权重归零，key 不存在
    assert!(!view.contains("users", b"ghost"));
    assert_eq!(view.cardinality("users"), 0);
}

#[test]
fn apply_change_creates_table_on_first_use() {
    // Arrange
    let mut view = ZSetView::new();

    // Act: 第一次引用表名 → 自动创建
    view.apply_change("new_table", b"key1", ChangeOp::Insert);

    // Assert
    assert_eq!(view.cardinality("new_table"), 1);
}

// =========================================================================
// ZSetView apply_changes (批量)
// =========================================================================

#[test]
fn apply_changes_batch_applies_multiple_changes() {
    // Arrange
    let mut view = ZSetView::new();
    let changes = vec![
        (b"k1".as_slice(), ChangeOp::Insert),
        (b"k2".as_slice(), ChangeOp::Insert),
        (b"k3".as_slice(), ChangeOp::Insert),
        (b"k1".as_slice(), ChangeOp::Delete),
    ];

    // Act
    view.apply_changes("table1", changes);

    // Assert: k1 被 Insert(+1) 然后 Delete(-1) → 归零移除
    assert!(!view.contains("table1", b"k1"));
    assert!(view.contains("table1", b"k2"));
    assert!(view.contains("table1", b"k3"));
    assert_eq!(view.cardinality("table1"), 2);
}

#[test]
fn apply_changes_empty_iterator_is_noop() {
    // Arrange
    let mut view = ZSetView::new();
    let changes: Vec<(&[u8], ChangeOp)> = vec![];

    // Act
    view.apply_changes("t", changes);

    // Assert
    assert_eq!(view.cardinality("t"), 0);
}

// =========================================================================
// ZSetView snapshot
// =========================================================================

#[test]
fn snapshot_returns_clone_of_table_zset() {
    // Arrange
    let mut view = ZSetView::new();
    view.apply_change("users", b"alice", ChangeOp::Insert);
    view.apply_change("users", b"bob", ChangeOp::Insert);

    // Act
    let snap = view.snapshot("users");

    // Assert
    assert_eq!(snap.len(), 2);
    assert_eq!(snap.weight(&b"alice".to_vec()), 1);
    assert_eq!(snap.weight(&b"bob".to_vec()), 1);
}

#[test]
fn snapshot_nonexistent_table_returns_zero() {
    // Arrange
    let view = ZSetView::new();

    // Act
    let snap = view.snapshot("nonexistent");

    // Assert
    assert!(snap.is_zero());
}

#[test]
fn snapshot_is_independent_of_view() {
    // Arrange
    let mut view = ZSetView::new();
    view.apply_change("t", b"k1", ChangeOp::Insert);
    let snap = view.snapshot("t");

    // Act: 修改 view 不影响快照
    view.apply_change("t", b"k2", ChangeOp::Insert);

    // Assert: 快照仍是旧的 1 个 key
    assert_eq!(snap.len(), 1);
    assert_eq!(view.cardinality("t"), 2);
}

// =========================================================================
// ZSetView contains
// =========================================================================

#[test]
fn contains_true_for_positive_weight_key() {
    // Arrange
    let mut view = ZSetView::new();
    view.apply_change("t", b"key", ChangeOp::Insert);

    // Act & Assert
    assert!(view.contains("t", b"key"));
}

#[test]
fn contains_false_for_zero_or_negative_weight() {
    // Arrange
    let mut view = ZSetView::new();
    view.apply_change("t", b"key", ChangeOp::Delete); // 权重 -1

    // Act & Assert: 权重 < 0 → contains 返回 false
    assert!(!view.contains("t", b"key"));
}

#[test]
fn contains_false_for_nonexistent_table() {
    // Arrange
    let view = ZSetView::new();

    // Act & Assert
    assert!(!view.contains("no_table", b"no_key"));
}

#[test]
fn contains_false_for_nonexistent_key_in_existing_table() {
    // Arrange
    let mut view = ZSetView::new();
    view.apply_change("t", b"k1", ChangeOp::Insert);

    // Act & Assert
    assert!(!view.contains("t", b"k2"));
}

// =========================================================================
// ZSetView cardinality
// =========================================================================

#[test]
fn cardinality_returns_key_count() {
    // Arrange
    let mut view = ZSetView::new();
    view.apply_change("t", b"k1", ChangeOp::Insert);
    view.apply_change("t", b"k2", ChangeOp::Insert);
    view.apply_change("t", b"k3", ChangeOp::Insert);

    // Act & Assert
    assert_eq!(view.cardinality("t"), 3);
}

#[test]
fn cardinality_zero_for_nonexistent_table() {
    // Arrange
    let view = ZSetView::new();

    // Act & Assert
    assert_eq!(view.cardinality("ghost"), 0);
}

#[test]
fn cardinality_counts_negative_weight_keys() {
    // Arrange
    let mut view = ZSetView::new();
    view.apply_change("t", b"k1", ChangeOp::Insert); // +1
    view.apply_change("t", b"k2", ChangeOp::Delete); // -1

    // Act & Assert: k1 权重 1，k2 权重 -1，都是非零 → len = 2
    assert_eq!(view.cardinality("t"), 2);
}

// =========================================================================
// ZSetView diff
// =========================================================================

#[test]
fn diff_identical_views_produces_empty_result() {
    // Arrange
    let mut view = ZSetView::new();
    view.apply_change("t", b"k1", ChangeOp::Insert);
    view.apply_change("t", b"k2", ChangeOp::Insert);

    // 构造另一个 ZSetView with same data
    let mut view2 = ZSetView::new();
    view2.apply_change("t", b"k1", ChangeOp::Insert);
    view2.apply_change("t", b"k2", ChangeOp::Insert);

    // Act
    let result = view.diff(&view2);

    // Assert: 相同 → 无差异
    assert!(result.is_empty());
}

#[test]
fn diff_returns_added_keys_with_positive_weight() {
    // Arrange
    let mut view_a = ZSetView::new();
    view_a.apply_change("t", b"k1", ChangeOp::Insert);
    view_a.apply_change("t", b"k2", ChangeOp::Insert);

    let mut view_b = ZSetView::new();
    view_b.apply_change("t", b"k1", ChangeOp::Insert);
    // view_b 没有 k2

    // Act: a - b → k2 权重 +1
    let result = view_a.diff(&view_b);

    // Assert
    assert_eq!(result.len(), 1);
    let zset = &result["t"];
    assert_eq!(zset.weight(&b"k2".to_vec()), 1);
}

#[test]
fn diff_returns_removed_keys_with_negative_weight() {
    // Arrange
    let mut view_a = ZSetView::new();
    view_a.apply_change("t", b"k1", ChangeOp::Insert);

    let mut view_b = ZSetView::new();
    view_b.apply_change("t", b"k1", ChangeOp::Insert);
    view_b.apply_change("t", b"k2", ChangeOp::Insert); // b 有 k2，a 没有

    // Act: a - b → k2 权重 -1
    let result = view_a.diff(&view_b);

    // Assert
    assert_eq!(result.len(), 1);
    let zset = &result["t"];
    assert_eq!(zset.weight(&b"k2".to_vec()), -1);
}

#[test]
fn diff_includes_all_tables_from_both_views() {
    // Arrange
    let mut view_a = ZSetView::new();
    view_a.apply_change("table_a", b"k1", ChangeOp::Insert);

    let mut view_b = ZSetView::new();
    view_b.apply_change("table_b", b"k2", ChangeOp::Insert);

    // Act
    let result = view_a.diff(&view_b);

    // Assert: 两个表都有差异
    assert!(result.contains_key("table_a"));
    assert!(result.contains_key("table_b"));
}

#[test]
fn diff_with_empty_view_returns_all_as_positive() {
    // Arrange
    let mut view_a = ZSetView::new();
    view_a.apply_change("t", b"k1", ChangeOp::Insert);
    view_a.apply_change("t", b"k2", ChangeOp::Insert);

    let view_b = ZSetView::new();

    // Act: a - 0 = a
    let result = view_a.diff(&view_b);

    // Assert
    assert_eq!(result.len(), 1);
    let zset = &result["t"];
    assert_eq!(zset.len(), 2);
    assert_eq!(zset.weight(&b"k1".to_vec()), 1);
}

#[test]
fn diff_empty_view_minus_nonempty_returns_negatives() {
    // Arrange
    let view_a = ZSetView::new();

    let mut view_b = ZSetView::new();
    view_b.apply_change("t", b"k1", ChangeOp::Insert);

    // Act: 0 - b → k1 权重 -1
    let result = view_a.diff(&view_b);

    // Assert
    assert_eq!(result.len(), 1);
    let zset = &result["t"];
    assert_eq!(zset.weight(&b"k1".to_vec()), -1);
}

// =========================================================================
// 多表场景
// =========================================================================

#[test]
fn multiple_tables_are_independent() {
    // Arrange
    let mut view = ZSetView::new();

    // Act
    view.apply_change("table1", b"key", ChangeOp::Insert);
    view.apply_change("table2", b"key", ChangeOp::Insert);

    // Assert: 同名 key 在不同表中独立
    assert!(view.contains("table1", b"key"));
    assert!(view.contains("table2", b"key"));
    assert_eq!(view.cardinality("table1"), 1);
    assert_eq!(view.cardinality("table2"), 1);
}

#[test]
fn different_key_types_work_with_zset() {
    // Arrange & Act: 测试 ZSet<i32>
    let mut z = ZSet::<i32>::zero();
    z.add_weight(42, 1);
    z.add_weight(-1, 2);

    // Assert
    assert_eq!(z.weight(&42), 1);
    assert_eq!(z.weight(&-1), 2);
    assert_eq!(z.len(), 2);
}

#[test]
fn zset_clone_produces_equal_copy() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("a", 1);
    z.add_weight("b", -1);

    // Act
    let cloned = z.clone();

    // Assert
    assert_eq!(cloned.len(), z.len());
    assert_eq!(cloned.weight(&"a"), z.weight(&"a"));
    assert_eq!(cloned.weight(&"b"), z.weight(&"b"));
}

#[test]
fn zset_debug_format_does_not_panic() {
    // Arrange
    let mut z = ZSet::<&str>::zero();
    z.add_weight("a", 1);

    // Act
    let debug_str = format!("{:?}", z);

    // Assert: Debug 输出包含 ZSet 标识
    assert!(debug_str.contains("ZSet"));
}
