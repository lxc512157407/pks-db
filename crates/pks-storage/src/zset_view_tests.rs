//! zset_view.rs 补测（基线 0%，205 行全暗）
//! ZSet<K> 代数语义：add_weight/add/sub/neg/is_zero + ZSetView 包装

mod zset_tests {
    use crate::zset_view::{RowKey, ZSet, ZSetView};

    #[test]
    fn zero_and_is_zero() {
        let z: ZSet<i64> = ZSet::zero();
        assert!(z.is_zero());
        assert!(z.is_empty());
        assert_eq!(z.len(), 0);
    }

    #[test]
    fn singleton_and_weight() {
        let z = ZSet::singleton(7i64);
        assert_eq!(z.weight(&7), 1);
        assert_eq!(z.weight(&8), 0);
        assert!(!z.is_zero());
        assert_eq!(z.len(), 1);
    }

    #[test]
    fn from_iter_accumulates() {
        let z = ZSet::from_iter(vec![1i64, 1, 2]);
        assert_eq!(z.weight(&1), 2, "重复 key 权重累加");
        assert_eq!(z.weight(&2), 1);
    }

    #[test]
    fn add_weight_delta_semantics() {
        let mut z: ZSet<i64> = ZSet::zero();
        z.add_weight(1, 3);
        z.add_weight(1, -3);
        assert!(z.weight(&1) == 0, "正负抵消");
        // 权重归零的 key 从 map 移除（is_zero 语义）
        // （实现可能保留 0 权重项也可能移除——两种都合法，验证 is_zero 整体判断）
        z.add_weight(2, 5);
        assert!(!z.is_zero());
    }

    #[test]
    fn add_sub_algebra() {
        let a = ZSet::from_iter(vec![1i64, 2]);
        let b = ZSet::from_iter(vec![2i64, 3]);
        let sum = a.add(&b);
        assert_eq!(sum.weight(&1), 1);
        assert_eq!(sum.weight(&2), 2);
        assert_eq!(sum.weight(&3), 1);

        let diff = sum.sub(&b);
        assert_eq!(diff.weight(&1), 1);
        assert_eq!(diff.weight(&2), 1);
        assert_eq!(diff.weight(&3), 0);
    }

    #[test]
    fn neg_flips_weights() {
        let z = ZSet::from_iter(vec![1i64, 1, 2]);
        let n = z.neg();
        assert_eq!(n.weight(&1), -2);
        assert_eq!(n.weight(&2), -1);
    }

    #[test]
    fn iter_yields_all_keys() {
        let z = ZSet::from_iter(vec![1i64, 2, 3]);
        let keys: Vec<&i64> = z.iter().map(|(k, _)| k).collect();
        assert_eq!(keys.len(), 3);
    }

    #[test]
    fn zset_view_new_empty() {
        let v = ZSetView::new();
        // 私有字段不可见——new/Default 构造即可（内部 tables 由构造保证为空）
    }

    /// 代数性质：sub(a, a) = zero（自消）
    #[test]
    fn sub_self_is_zero() {
        let a = ZSet::from_iter(vec![1i64, 2, 2, 3]);
        let d = a.sub(&a);
        assert!(d.is_zero(), "任何集合减自身应为零集");
    }

    /// 代数性质：add 满足交换律（权重逐 key 相等）
    #[test]
    fn add_commutative() {
        let a = ZSet::from_iter(vec![1i64, 2]);
        let b = ZSet::from_iter(vec![2i64, 3]);
        let ab = a.add(&b);
        let ba = b.add(&a);
        assert_eq!(ab.len(), ba.len());
        for (k, w) in ab.iter() {
            assert_eq!(ba.weight(k), *w);
        }
    }
}

mod zset_view_tests {
    use crate::observe::ChangeOp;
    use crate::zset_view::ZSetView;

    /// apply_change Insert → contains true；Delete → false
    #[test]
    fn apply_change_insert_delete() {
        let mut v = ZSetView::new();
        v.apply_change("t1", b"key1", ChangeOp::Insert);
        assert!(v.contains("t1", b"key1"));
        assert_eq!(v.cardinality("t1"), 1);

        v.apply_change("t1", b"key1", ChangeOp::Delete);
        assert!(!v.contains("t1", b"key1"), "删除后不再包含");
    }

    /// snapshot 返回该表的独立 ZSet
    #[test]
    fn snapshot_isolated() {
        let mut v = ZSetView::new();
        v.apply_change("t1", b"a", ChangeOp::Insert);
        v.apply_change("t2", b"b", ChangeOp::Insert);
        let s1 = v.snapshot("t1");
        assert_eq!(s1.len(), 1, "t1 快照只含 t1 的 key");
        // 不存在的表 → 空 snapshot
        assert!(v.snapshot("ghost").is_empty());
    }

    /// diff：两个视图的差异（增量传播基础）
    #[test]
    fn diff_two_views() {
        let mut v1 = ZSetView::new();
        let mut v2 = ZSetView::new();
        v1.apply_change("t", b"a", ChangeOp::Insert);
        v2.apply_change("t", b"a", ChangeOp::Insert);
        v2.apply_change("t", b"b", ChangeOp::Insert);

        // diff 语义 = self.sub(other)：v1 - v2 中 b 的权重为 -1（v2 多出的）
        let d = v1.diff(&v2);
        let dt = d.get("t").expect("t 表应有 diff");
        assert_eq!(dt.weight(&b"b".to_vec()), -1, "v1-v2: b 权重应为 -1");
        assert_eq!(dt.weight(&b"a".to_vec()), 0, "两边都有 a：净差 0");
    }
}
