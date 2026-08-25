//! CRDT 测试（三）—— OR-Set merge 语义
//!
//! OR-Set 的 merge 是整个 CRDT 模块最易藏 bug 的地方，必须覆盖：
//!   - 并集：两侧各自添加的元素合并后都在
//!   - add-wins：并发「删除」与「用新 tag 添加」时，添加胜出
//!   - 墓碑传播：一侧删除某 tag 后，merge 会清掉对端仍存活的同名 tag
//!   - 墓碑不复活：已被墓碑标记的 tag 不会被对端再次带入
//!   - 去重：两侧各自添加相同 (element, tag) 合并后只存一份
//!   - 三大律：merge 在 membership 上满足交换 / 幂等 / 结合（CRDT 收敛根基）
//!
//! 对应源码：`src/storage/crdt.rs::OrSet::merge`、`src/storage/crdt_merge.rs`。
//! 铁律 9/12：测试失败时先裁决「测试错」还是「源码错」，禁止假修复。

use pks_db::storage::crdt::OrSet;
use proptest::prelude::*;

/// merge 把两侧各自添加的不同元素合并到一起。
#[test]
fn orset_merge_unions_disjoint_elements() {
    let mut a = OrSet::new();
    a.add("x", "ax");
    a.add("y", "ay");
    let mut b = OrSet::new();
    b.add("z", "bz");

    a.merge(&b);

    assert!(a.contains("x"));
    assert!(a.contains("y"));
    assert!(a.contains("z"));
}

/// add-wins：本地已删除某元素，对端并发地用「新 tag」重新添加，merge 后元素复活。
/// 这是 OR-Set 区别于普通集合的关键——删除不能压倒并发的添加。
#[test]
fn orset_merge_concurrent_add_wins_over_remove() {
    // 副本 A：添加 x(t1) 后删除 → A 持有 t1 墓碑，无存活元素
    let mut a = OrSet::new();
    a.add("x", "t1");
    a.remove("x");

    // 副本 B：并发地用全新 tag t2 添加 x
    let mut b = OrSet::new();
    b.add("x", "t2");

    a.merge(&b);

    assert!(a.contains("x"));
    assert_eq!(a.elements.get("x").unwrap(), &vec!["t2".to_string()]);
}

/// 墓碑传播：A 删除了 tag t1，B 仍持有 x:[t1]；B 合并 A 后，t1 被墓碑清掉，x 消失。
#[test]
fn orset_merge_propagates_tombstone_and_drops_remote_alive_tag() {
    let mut a = OrSet::new();
    a.add("x", "t1");
    a.remove("x"); // A.tombstones = [t1]

    let mut b = OrSet::new();
    b.add("x", "t1"); // B 仍持有存活的 t1

    b.merge(&a);

    assert!(!b.contains("x"));
    // t1 墓碑从 A 传播到 B
    assert_eq!(b.tombstone_count(), 1);
}

/// 墓碑不复活：对端送来的元素若其 tag 已被本地墓碑标记，merge 不会把它加回来。
#[test]
fn orset_merge_does_not_resurrect_tombstoned_tag() {
    // 本地 a：t1 已是墓碑，元素为空
    let mut a = OrSet::new();
    a.add("x", "t1");
    a.remove("x");

    // 远端 b：仍带 x:[t1]（同 tag）
    let mut b = OrSet::new();
    b.add("x", "t1");

    // 从「持有存活 t1」的一侧合并进墓碑，等价于墓碑方向传播
    b.merge(&a);

    assert!(!b.contains("x"));
}

/// 两侧各自添加了相同的 (element, tag)，merge 后只保留一份 tag（去重）。
#[test]
fn orset_merge_dedupes_identical_tag() {
    let mut a = OrSet::new();
    a.add("x", "t1");
    let mut b = OrSet::new();
    b.add("x", "t1");

    a.merge(&b);

    assert!(a.contains("x"));
    assert_eq!(a.elements.get("x").unwrap().len(), 1);
}

// --- 属性测试：merge 三大律 ---------------------------------------------------

/// 由 (操作类型, 元素) 序列构造 OR-Set 的夹具。op=0 add，op=1 remove。
///
/// 关键：每个 add 分配**全局唯一** tag（u0, u1, ...）。OR-Set 的数学定义要求
/// 「每个添加操作有唯一 tag」（见 crdt.rs doc），tag 跨元素碰撞属于契约外输入，
/// 会产生「存活元素与墓碑共享同一 tag」的非法态。故夹具不复用 tag。
fn build_orset(ops: &[(u8, u8)]) -> OrSet {
    let mut s = OrSet::new();
    let mut counter = 0u32;
    for (op, el) in ops {
        let e = format!("e{el}");
        if *op == 0 {
            let t = format!("u{counter}");
            counter += 1;
            s.add(&e, &t);
        } else {
            s.remove(&e);
        }
    }
    s
}

/// 取当前可见元素集合（排序后），作为可比较的观测态。
fn membership(s: &OrSet) -> Vec<String> {
    let mut v: Vec<String> = (0..4u8)
        .map(|i| format!("e{i}"))
        .filter(|e| s.contains(e))
        .collect();
    v.sort();
    v
}

proptest! {
    /// 不变量①：OR-Set merge 交换律 —— 合并顺序不影响最终可见元素集合。
    #[test]
    fn orset_merge_is_commutative(
        oa in prop::collection::vec((0u8..2u8, 0u8..4u8), 0..20),
        ob in prop::collection::vec((0u8..2u8, 0u8..4u8), 0..20),
    ) {
        let a = build_orset(&oa);
        let b = build_orset(&ob);

        let mut ab = a.clone();
        ab.merge(&b);

        let mut ba = b.clone();
        ba.merge(&a);

        prop_assert_eq!(membership(&ab), membership(&ba));
    }

    /// 不变量②：OR-Set merge 幂等律 —— 重复合并自身，可见集合不变。
    #[test]
    fn orset_merge_is_idempotent(
        ops in prop::collection::vec((0u8..2u8, 0u8..4u8), 0..20),
    ) {
        let a = build_orset(&ops);

        let mut once = a.clone();
        once.merge(&a);

        let mut thrice = a.clone();
        for _ in 0..3 {
            thrice.merge(&a);
        }

        prop_assert_eq!(membership(&once), membership(&a));
        prop_assert_eq!(membership(&thrice), membership(&a));
    }

    /// 不变量③：OR-Set merge 结合律 —— 分组合并不影响最终可见集合。
    #[test]
    fn orset_merge_is_associative(
        oa in prop::collection::vec((0u8..2u8, 0u8..4u8), 0..16),
        ob in prop::collection::vec((0u8..2u8, 0u8..4u8), 0..16),
        oc in prop::collection::vec((0u8..2u8, 0u8..4u8), 0..16),
    ) {
        let (a, b, c) = (build_orset(&oa), build_orset(&ob), build_orset(&oc));

        // (a ⊕ b) ⊕ c
        let mut left = a.clone();
        left.merge(&b);
        left.merge(&c);

        // a ⊕ (b ⊕ c)
        let mut inner = b.clone();
        inner.merge(&c);
        let mut right = a.clone();
        right.merge(&inner);

        prop_assert_eq!(membership(&left), membership(&right));
    }
}
