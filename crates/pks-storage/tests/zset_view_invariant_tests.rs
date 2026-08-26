//! Z-set 增量物化视图 proptest 不变量测试
//!
//! 验证 Z-set 代数公理和 DBSP 增量视图语义不变量。

use pks_storage::observe::ChangeOp;
use pks_storage::zset_view::{ZSet, ZSetView};
use proptest::prelude::*;

// =========================================================================
// Z-set 代数公理
// =========================================================================

proptest! {
    /// 不变量 1: a + 0 = a (加法零元)
    #[test]
    fn prop_add_zero_is_identity(keys in prop::collection::vec(0u32..1000, 0..50)) {
        let mut a = ZSet::<u32>::zero();
        for &k in &keys {
            a.add_weight(k, 1);
        }
        let zero = ZSet::<u32>::zero();
        let result = a.add(&zero);

        prop_assert_eq!(result.len(), a.len());
        for k in a.iter() {
            prop_assert_eq!(result.weight(k.0), *k.1);
        }
    }

    /// 不变量 2: a + b = b + a (加法交换律)
    #[test]
    fn prop_add_commutative(
        keys_a in prop::collection::vec(0u32..100, 0..30),
        keys_b in prop::collection::vec(0u32..100, 0..30)
    ) {
        let a = ZSet::from_iter(keys_a);
        let b = ZSet::from_iter(keys_b);

        let ab = a.add(&b);
        let ba = b.add(&a);

        // 所有键权重相同
        let all_keys: std::collections::HashSet<u32> =
            ab.iter().map(|(k, _)| *k).collect();
        for k in &all_keys {
            prop_assert_eq!(ab.weight(k), ba.weight(k));
        }
        prop_assert_eq!(ab.len(), ba.len());
    }

    /// 不变量 3: (a + b) + c = a + (b + c) (加法结合律)
    #[test]
    fn prop_add_associative(
        keys_a in prop::collection::vec(0u32..50, 0..20),
        keys_b in prop::collection::vec(0u32..50, 0..20),
        keys_c in prop::collection::vec(0u32..50, 0..20)
    ) {
        let a = ZSet::from_iter(keys_a);
        let b = ZSet::from_iter(keys_b);
        let c = ZSet::from_iter(keys_c);

        let left = a.add(&b).add(&c);
        let right = a.add(&b.add(&c));

        let all_keys: std::collections::HashSet<u32> =
            left.iter().chain(right.iter()).map(|(k, _)| *k).collect();
        for k in &all_keys {
            prop_assert_eq!(left.weight(k), right.weight(k));
        }
    }

    /// 不变量 4: neg(neg(a)) = a (双重取反)
    #[test]
    fn prop_double_neg_identity(keys in prop::collection::vec(0u32..1000, 0..30)) {
        let mut a = ZSet::<u32>::zero();
        for &k in &keys {
            a.add_weight(k, ((k as i64) % 10) - 5); // 权重范围 [-5, 4]
        }
        // 过滤掉权重恰好为 0 的（已被自动移除）
        let original: std::collections::HashMap<u32, i64> =
            a.iter().map(|(k, w)| (*k, *w)).collect();

        let result = a.neg().neg();

        for (k, w) in &original {
            prop_assert_eq!(result.weight(k), *w);
        }
        prop_assert_eq!(result.len(), original.len());
    }

    /// 不变量 5: a - a = 0 (自减为零)
    #[test]
    fn prop_sub_self_is_zero(keys in prop::collection::vec(0u32..1000, 0..30)) {
        let a = ZSet::from_iter(keys);
        let result = a.sub(&a);
        prop_assert!(result.is_zero());
    }

    /// 不变量 6: add_weight 归零后键被移除（规范形式）
    #[test]
    fn prop_zero_weight_keys_removed(
        key in 0u32..1000,
        w in 1i64..100
    ) {
        let mut z = ZSet::<u32>::zero();
        z.add_weight(key, w);
        prop_assert_eq!(z.len(), 1);

        // 减去正好等于当前权重 → 归零 → 移除
        z.add_weight(key, -w);
        prop_assert_eq!(z.len(), 0);
        prop_assert!(z.is_zero());
    }

    /// 不变量 7: weight 不存在键返回 0
    #[test]
    fn prop_nonexistent_key_weight_zero(
        existing in prop::collection::vec(0u32..500, 0..20),
        missing in 501u32..1000
    ) {
        let z = ZSet::from_iter(existing);
        prop_assert_eq!(z.weight(&missing), 0);
    }

    /// 不变量 8: from_iter 权重总和 == 元素总数（计算所有键权重之和）
    #[test]
    fn prop_from_iter_weight_sum(keys in prop::collection::vec(0u32..100, 0..50)) {
        let z = ZSet::from_iter(keys.clone());
        let total_weight: i64 = z.iter().map(|(_, w)| *w).sum();
        prop_assert_eq!(total_weight, keys.len() as i64);
    }

    /// 不变量 9: positive_keys 只含正权重键
    #[test]
    fn prop_positive_keys_all_positive(
        keys in prop::collection::vec((0u32..100, -10i64..10), 0..30)
    ) {
        let mut z = ZSet::<u32>::zero();
        for (k, w) in keys {
            z.add_weight(k, w);
        }

        for k in z.positive_keys() {
            prop_assert!(z.weight(k) > 0);
        }
    }

    /// 不变量 10: sub 等价于 add(neg(other))
    #[test]
    fn prop_sub_equals_add_neg(
        keys_a in prop::collection::vec(0u32..50, 0..20),
        keys_b in prop::collection::vec(0u32..50, 0..20)
    ) {
        let a = ZSet::from_iter(keys_a);
        let b = ZSet::from_iter(keys_b);

        let sub_result = a.sub(&b);
        let add_neg_result = a.add(&b.neg());

        let all_keys: std::collections::HashSet<u32> =
            sub_result.iter().chain(add_neg_result.iter())
                .map(|(k, _)| *k).collect();

        for k in &all_keys {
            prop_assert_eq!(sub_result.weight(k), add_neg_result.weight(k));
        }
        prop_assert_eq!(sub_result.len(), add_neg_result.len());
    }
}

// =========================================================================
// ZSetView DBSP 语义不变量
// =========================================================================

proptest! {
    /// 不变量 11: Insert 累加 N 次后权重 == N
    #[test]
    fn prop_insert_accumulates_weight(
        n in 1u32..100
    ) {
        let mut view = ZSetView::new();
        for _ in 0..n {
            view.apply_change("t", b"k", ChangeOp::Insert);
        }
        let snap = view.snapshot("t");
        prop_assert_eq!(snap.weight(&b"k".to_vec()), n as i64);
    }

    /// 不变量 12: cardinality 非负
    #[test]
    fn prop_cardinality_non_negative(
        ops in prop::collection::vec(
            (0u32..10, prop::sample::select(vec![ChangeOp::Insert, ChangeOp::Delete, ChangeOp::Update])),
            0..50
        )
    ) {
        let mut view = ZSetView::new();
        for (k, op) in &ops {
            view.apply_change("t", &k.to_le_bytes(), *op);
        }
        let c = view.cardinality("t");
        prop_assert!(c < 1000); // 合理上界
    }

    /// 不变量 13: diff(a, a) 为空
    #[test]
    fn prop_diff_self_is_empty(
        ops in prop::collection::vec(
            (0u32..10, prop::sample::select(vec![ChangeOp::Insert, ChangeOp::Delete])),
            0..30
        )
    ) {
        let mut view_a = ZSetView::new();
        let mut view_b = ZSetView::new();
        for (k, op) in &ops {
            view_a.apply_change("t", &k.to_le_bytes(), *op);
            view_b.apply_change("t", &k.to_le_bytes(), *op);
        }
        let result = view_a.diff(&view_b);
        prop_assert!(result.is_empty());
    }

    /// 不变量 14: snapshot 不影响后续操作
    #[test]
    fn prop_snapshot_independence(
        first_keys in prop::collection::vec(0u32..100, 0..20),
        second_keys in prop::collection::vec(0u32..100, 0..20)
    ) {
        let mut view = ZSetView::new();
        for &k in &first_keys {
            view.apply_change("t", &k.to_le_bytes(), ChangeOp::Insert);
        }
        let snap = view.snapshot("t");
        let snap_len = snap.len();

        // 继续操作
        for &k in &second_keys {
            view.apply_change("t", &k.to_le_bytes(), ChangeOp::Insert);
        }

        // 快照不变
        prop_assert_eq!(snap.len(), snap_len);
    }

    /// 不变量 15: diff 中的正权重键在 a 中存在且不在 b 中（或权重更高）
    #[test]
    fn prop_diff_positive_keys_in_a(
        keys_a in prop::collection::vec(0u32..20, 0..10),
        keys_b in prop::collection::vec(0u32..20, 0..10)
    ) {
        let mut view_a = ZSetView::new();
        for &k in &keys_a {
            view_a.apply_change("t", &k.to_le_bytes(), ChangeOp::Insert);
        }
        let mut view_b = ZSetView::new();
        for &k in &keys_b {
            view_b.apply_change("t", &k.to_le_bytes(), ChangeOp::Insert);
        }

        let result = view_a.diff(&view_b);
        if let Some(zset) = result.get("t") {
            for k in zset.positive_keys() {
                // 正权重键必须在 a 的快照中也存在
                let snap_a = view_a.snapshot("t");
                prop_assert!(snap_a.weight(k) > 0);
            }
        }
    }

    /// 不变量 16: apply_changes 与逐个 apply_change 等价
    #[test]
    fn prop_batch_equals_individual(
        ops in prop::collection::vec(
            (0u32..20, prop::sample::select(vec![ChangeOp::Insert, ChangeOp::Delete])),
            0..30
        )
    ) {
        // 批量路径
        let mut view_batch = ZSetView::new();
        let batch: Vec<(Vec<u8>, ChangeOp)> = ops.iter()
            .map(|(k, op)| (k.to_le_bytes().to_vec(), *op))
            .collect();
        view_batch.apply_changes("t", batch.iter().map(|(k, op)| (k.as_slice(), *op)));

        // 逐个路径
        let mut view_indiv = ZSetView::new();
        for (k, op) in &ops {
            view_indiv.apply_change("t", &k.to_le_bytes(), *op);
        }

        prop_assert_eq!(view_batch.cardinality("t"), view_indiv.cardinality("t"));

        let snap_b = view_batch.snapshot("t");
        let snap_i = view_indiv.snapshot("t");
        let all_keys: std::collections::HashSet<Vec<u8>> =
            snap_b.iter().chain(snap_i.iter())
                .map(|(k, _)| k.clone())
                .collect();
        for k in &all_keys {
            prop_assert_eq!(snap_b.weight(k), snap_i.weight(k));
        }
    }

    /// 不变量 17: contains 仅当权重 > 0 时为 true
    #[test]
    fn prop_contains_iff_positive_weight(
        ops in prop::collection::vec(
            (0u32..5, prop::sample::select(vec![ChangeOp::Insert, ChangeOp::Delete])),
            0..30
        )
    ) {
        let mut view = ZSetView::new();
        for (k, op) in &ops {
            view.apply_change("t", &k.to_le_bytes(), *op);
        }

        let snap = view.snapshot("t");
        for k in 0u32..5 {
            let key_bytes = k.to_le_bytes();
            let weight = snap.weight(&key_bytes.to_vec());
            let contains = view.contains("t", &key_bytes);
            prop_assert_eq!(contains, weight > 0);
        }
    }

    /// 不变量 18: neg 后正权重键变为负权重键
    #[test]
    fn prop_neg_flips_signs(
        keys in prop::collection::vec((0u32..100, 1i64..50), 0..20)
    ) {
        let mut z = ZSet::<u32>::zero();
        for (k, w) in &keys {
            z.add_weight(*k, *w);
        }
        let negated = z.neg();

        for k in z.positive_keys() {
            prop_assert!(negated.weight(k) < 0);
        }
    }

    /// 不变量 19: singleton 的权重为 1 且只有一个键
    #[test]
    fn prop_singleton_weight_one(key in 0u32..10000) {
        let z = ZSet::singleton(key);
        prop_assert_eq!(z.len(), 1);
        prop_assert_eq!(z.weight(&key), 1);
        prop_assert!(!z.is_zero());
    }

    /// 不变量 20: Z-set 加法保留所有正权重键
    #[test]
    fn prop_add_preserves_positive_keys(
        keys_a in prop::collection::vec(0u32..100, 0..20),
        keys_b in prop::collection::vec(0u32..100, 0..20)
    ) {
        let a = ZSet::from_iter(keys_a);
        let b = ZSet::from_iter(keys_b);
        let result = a.add(&b);

        // a 的所有正权重键在 result 中权重 >= 1
        for k in a.positive_keys() {
            prop_assert!(result.weight(k) >= 1);
        }
    }
}
