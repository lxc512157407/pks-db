//! CRDT 无冲突复制数据类型 — 集成测试
//!
//! 验证 PKS-DB 多副本共享数据结构的核心不变量。CRDT 的 merge 语义必须满足
//! 三大代数律，否则多副本最终一致性会被破坏：
//!   - 交换律：merge(a, b) == merge(b, a)
//!   - 结合律：merge(merge(a, b), c) == merge(a, merge(b, c))
//!   - 幂等律：merge(a, a) == a
//!
//! 对应源码：`src/storage/crdt.rs`、`src/storage/crdt_merge.rs`
//! 遵循铁律 16（集成测试置于 tests/）与铁律 17（AAA 三段式、行为描述命名、精确断言）。

use pks_db::storage::crdt::{GCounter, VectorClock};
use proptest::prelude::*;

// =============================================================================
// G-Counter（增长计数器）
// =============================================================================

/// 新建的 G-Counter 总值必须为 0，无任何副本计数。
#[test]
fn gcounter_starts_at_zero() {
    let counter = GCounter::new();

    assert_eq!(counter.value(), 0);
    assert!(counter.counts.is_empty());
}

/// 单副本递增：返回值等于该副本当前计数，且单调递增。
#[test]
fn gcounter_increment_returns_monotonic_count() {
    let mut counter = GCounter::new();

    let c1 = counter.increment("replica-a");
    let c2 = counter.increment("replica-a");
    let c3 = counter.increment("replica-a");

    assert_eq!([c1, c2, c3], [1, 2, 3]);
    assert_eq!(counter.value(), 3);
}

/// 不同副本独立递增，总值为各副本计数之和。
#[test]
fn gcounter_value_sums_across_replicas() {
    let mut counter = GCounter::new();
    counter.increment("a");
    counter.increment("a");
    counter.increment("b");
    counter.increment("c");
    counter.increment("c");
    counter.increment("c");

    // a=2, b=1, c=3 → 总值 6
    assert_eq!(counter.value(), 6);
}

/// merge 取各副本计数的最大值（而非累加），这是幂等性的来源。
#[test]
fn gcounter_merge_takes_componentwise_max() {
    let mut a = GCounter::new();
    a.increment("a");
    for _ in 0..5 {
        a.increment("x");
    }

    let mut b = GCounter::new();
    for _ in 0..3 {
        b.increment("x");
    }
    b.increment("y");

    a.merge(&b);

    // x: max(5,3)=5, y: max(0,1)=1, a:1 → 总值 7
    assert_eq!(a.value(), 7);
    assert_eq!(*a.counts.get("x").unwrap(), 5);
    assert_eq!(*a.counts.get("y").unwrap(), 1);
    assert_eq!(*a.counts.get("a").unwrap(), 1);
}

proptest! {
    /// 不变量①：G-Counter merge 交换律 —— 合并顺序不影响总值。
    #[test]
    fn gcounter_merge_is_commutative(
        ops_a in prop::collection::vec((0u8..3u8, 0u8..6u8), 0..12),
        ops_b in prop::collection::vec((0u8..3u8, 0u8..6u8), 0..12),
    ) {
        let mut a = build_gcounter(&ops_a);
        let b = build_gcounter(&ops_b);
        a.merge(&b);
        let ab = a.value();

        let mut b2 = build_gcounter(&ops_b);
        b2.merge(&build_gcounter(&ops_a));
        let ba = b2.value();

        prop_assert_eq!(ab, ba);
    }

    /// 不变量②：G-Counter merge 幂等律 —— 重复合并自身状态不变。
    #[test]
    fn gcounter_merge_is_idempotent(
        ops in prop::collection::vec((0u8..3u8, 0u8..6u8), 0..12),
    ) {
        let base = build_gcounter(&ops);

        let mut once = base.clone();
        once.merge(&base);

        let mut thrice = base.clone();
        for _ in 0..3 {
            thrice.merge(&base);
        }

        prop_assert_eq!(once.value(), base.value());
        prop_assert_eq!(thrice.value(), base.value());
    }

    /// 不变量③：G-Counter merge 结合律 —— 分组不影响结果。
    #[test]
    fn gcounter_merge_is_associative(
        oa in prop::collection::vec((0u8..3u8, 0u8..6u8), 0..10),
        ob in prop::collection::vec((0u8..3u8, 0u8..6u8), 0..10),
        oc in prop::collection::vec((0u8..3u8, 0u8..6u8), 0..10),
    ) {
        let (a, b, c) = (build_gcounter(&oa), build_gcounter(&ob), build_gcounter(&oc));

        // (a ⊕ b) ⊕ c
        let mut left = a.clone();
        left.merge(&b);
        left.merge(&c);

        // a ⊕ (b ⊕ c)
        let mut inner = b.clone();
        inner.merge(&c);
        let mut right = a.clone();
        right.merge(&inner);

        prop_assert_eq!(left.value(), right.value());
    }
}

/// 从 (副本ID, 递增次数) 序列构造 G-Counter 的测试夹具。
fn build_gcounter(ops: &[(u8, u8)]) -> GCounter {
    let mut g = GCounter::new();
    for (replica, count) in ops {
        let id = format!("r{replica}");
        for _ in 0..*count {
            g.increment(&id);
        }
    }
    g
}

// =============================================================================
// VectorClock（向量时钟 —— 因果关系追踪）
// =============================================================================

/// 新建的向量时钟不含任何副本计数。
#[test]
fn vectorclock_new_is_empty() {
    let vc = VectorClock::new();

    assert!(vc.clocks.is_empty());
}

/// 递增按副本独立累加，返回该副本当前计数。
#[test]
fn vectorclock_increment_tracks_per_replica() {
    let mut vc = VectorClock::new();

    assert_eq!(vc.increment("a"), 1);
    assert_eq!(vc.increment("a"), 2);
    assert_eq!(vc.increment("b"), 1);

    assert_eq!(*vc.clocks.get("a").unwrap(), 2);
    assert_eq!(*vc.clocks.get("b").unwrap(), 1);
}

/// merge 对每个副本取分量最大值。
#[test]
fn vectorclock_merge_takes_componentwise_max() {
    let mut a = VectorClock::new();
    a.increment("a");
    a.increment("x");
    a.increment("x");

    let mut b = VectorClock::new();
    for _ in 0..3 {
        b.increment("x");
    }
    b.increment("y");

    a.merge(&b);

    assert_eq!(*a.clocks.get("a").unwrap(), 1);
    assert_eq!(*a.clocks.get("x").unwrap(), 3);
    assert_eq!(*a.clocks.get("y").unwrap(), 1);
}

/// 被严格支配的时钟 happen-before 支配者，反向不成立。
#[test]
fn vectorclock_happens_before_requires_strict_domination() {
    let mut earlier = VectorClock::new();
    earlier.increment("a");

    let mut later = VectorClock::new();
    later.increment("a");
    later.increment("a");

    assert!(earlier.happens_before(&later));
    assert!(!later.happens_before(&earlier));
}

/// 相等的时钟互不 happen-before（无因果关系）。
#[test]
fn vectorclock_equal_clocks_have_no_causality() {
    let mut a = VectorClock::new();
    a.increment("a");
    let mut b = VectorClock::new();
    b.increment("a");

    assert!(!a.happens_before(&b));
    assert!(!b.happens_before(&a));
}

/// 不同副本上的独立事件互为并发（无因果关系）。
#[test]
fn vectorclock_independent_replicas_are_concurrent() {
    let mut a = VectorClock::new();
    a.increment("a");
    let mut b = VectorClock::new();
    b.increment("b");

    assert!(a.is_concurrent(&b));
    assert!(b.is_concurrent(&a));
}

/// 存在因果关系（严格支配）时，两个时钟不是并发关系。
#[test]
fn vectorclock_ordered_clocks_are_not_concurrent() {
    let mut earlier = VectorClock::new();
    earlier.increment("a");
    let mut later = VectorClock::new();
    later.increment("a");
    later.increment("a");

    assert!(!earlier.is_concurrent(&later));
    assert!(!later.is_concurrent(&earlier));
}
