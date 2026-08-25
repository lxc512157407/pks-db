//! Adaptive Quotient Filter —— 覆盖率驱动集成测试
//!
//! 被测模块：`src/storage/quotient_filter.rs` + 扩容辅助
//! `src/storage/quotient_filter/quotient_filter_helpers.rs`。
//!
//! 设计要点（铁律 16/17）：
//! - 全部通过 public API（new/with_capacity/insert/contains/delete/count/
//!   capacity/load_factor/false_positive_rate）间接测试；`pub(crate)` 字段对集成
//!   测试不可见，故不依赖内部状态，符合铁律 17 §4「优先通过 public API 间接测试」。
//! - AAA 三段式 + 行为描述命名（无 `test_` 前缀）+ 精确断言（`assert_eq!`/带消息 `assert!`）。
//! - proptest 锁定 quotient filter 的不变量：无假阴性、计数单调有界、删除后缺席、
//!   负载因子 ∈ [0,1]、容量恒为 2 的幂。
//!
//! 关于 remainder 碰撞（铁律 9/12 预防）：quotient filter 仅存 (quotient, remainder)
//! 指纹，两个互异键可能共享同一指纹槽（第二键被去重）。一旦共享，删除其一会让另一键
//! 也「消失」——这是数据结构本性而非 bug。故凡涉及「删除后断言其它键仍在」的测试，
//! 一律用高 remainder_bits（如 16）使碰撞概率可忽略，并经 `collect_uniquely_inserted`
//! 只保留真正占新槽的键，确保断言不被别名污染。
//!
//! 源码曾含两处真实 bug（多元素 run 假阴性、delete 漏清槽），已按铁律 9/12 用标准
//! 4 位算法重写 insert/contains/find_run_start，并用「重建式」delete 修复（原地左移
//! 紧缩在环绕/密集 cluster 下会破坏导航不变量）。下方含 HashSet 暴力 oracle，锁定
//! 「无假阴性」这一 quotient filter 的定义性不变量。覆盖率由 llvm-cov 实测，见
//! test-willing.md。

use pks_db::storage::quotient_filter::QuotientFilter;
use proptest::prelude::*;

/// 插入键序列，返回真正占用新槽（计数递增）的键子集。
///
/// 剔除 remainder 碰撞被去重的键，使后续删除/成员断言不受别名影响。
fn collect_uniquely_inserted(qf: &mut QuotientFilter, keys: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for k in keys {
        let before = qf.count();
        qf.insert(k);
        if qf.count() == before + 1 {
            out.push(k.clone());
        }
    }
    out
}

/// 复刻源码 FNV-1a 哈希（见 `src/storage/quotient_filter.rs::hash`），仅用于在测试里
/// 构造「同 quotient、不同 remainder」的键对，以覆盖 contains/delete 在「quotient 被占
/// 但目标 remainder 不在 run 内」的真阴性/缺失分支。若源码 hash 变更须同步。
fn fnv1a(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// 离线分解（与源码 decompose 同口径）：quotient = hash % num_slots，remainder = (hash/num_slots) & mask。
fn decompose_offline(hash: u64, num_slots: usize, remainder_bits: u32) -> (usize, u64) {
    let q = (hash as usize) % num_slots;
    let r = (hash / num_slots as u64) & ((1u64 << remainder_bits) - 1);
    (q, r)
}

/// 暴力搜索一个与 `seed` 同 quotient 但不同 remainder 的键（改变内容直到命中）。
/// 用于精确构造 contains/delete 的「同商缺席」场景。
fn key_sharing_quotient_diff_remainder(
    seed: &[u8],
    num_slots: usize,
    remainder_bits: u32,
) -> Vec<u8> {
    let (q, r_seed) = decompose_offline(fnv1a(seed), num_slots, remainder_bits);
    for suffix in 1u32.. {
        let mut candidate = seed.to_vec();
        // 追加一个变化的后缀字节串，制造不同哈希
        candidate.extend_from_slice(&suffix.to_le_bytes());
        let (qc, rc) = decompose_offline(fnv1a(&candidate), num_slots, remainder_bits);
        if qc == q && rc != r_seed {
            return candidate;
        }
    }
    unreachable!("256 个槽下必能找到同商键");
}

// ===========================================================================
// 构造与容量
// ===========================================================================

/// `new` 的槽位数必须等于 2^quotient_bits，初始计数为 0。
#[test]
fn new_capacity_is_power_of_two_with_zero_count() {
    // Arrange — quotient_bits=10 ⇒ 1024 槽位
    let qf = QuotientFilter::new(10, 8);

    // Assert — 容量精确为 2^10，且初始为空
    assert_eq!(qf.capacity(), 1024);
    assert_eq!(qf.count(), 0);
}

/// quotient_bits=0 是下界：恰好 1 个槽位（2^0）。
#[test]
fn new_with_zero_quotient_bits_yields_single_slot() {
    // Arrange & Act
    let qf = QuotientFilter::new(0, 8);

    // Assert — 1<<0 == 1
    assert_eq!(qf.capacity(), 1);
}

/// `with_capacity` 对极小输入会向下钳制到最小商位（4 ⇒ 16 槽）。
#[test]
fn with_capacity_clamps_small_input_to_minimum() {
    // Arrange & Act — expected_items=1 ⇒ log2(1)+1=1，钳制到 4
    let qf = QuotientFilter::with_capacity(1);

    // Assert — 最小允许容量为 2^4 = 16
    assert_eq!(qf.capacity(), 16);
}

/// `with_capacity(0)` 走默认分支（quotient_bits=8 ⇒ 256 槽），不触发除零/log2(0)。
#[test]
fn with_capacity_zero_uses_default_quotient_bits() {
    // Arrange & Act
    let qf = QuotientFilter::with_capacity(0);

    // Assert — 默认 8 位 ⇒ 256 槽
    assert_eq!(qf.capacity(), 256);
}

/// `with_capacity` 对大输入应给出不少于预期的容量。
#[test]
fn with_capacity_grows_for_large_input() {
    // Arrange & Act — 期望 10000 项
    let qf = QuotientFilter::with_capacity(10_000);

    // Assert — log2(10000)≈13.29，ceil+1=15 ⇒ 2^15=32768 ≥ 10000
    assert!(
        qf.capacity() >= 10_000,
        "容量 {} 应不少于期望项数 10000",
        qf.capacity()
    );
    // 容量恒为 2 的幂（不变量）
    assert!(qf.capacity().is_power_of_two());
}

// ===========================================================================
// 插入与查询（无假阴性是 quotient filter 的根本保证）
// ===========================================================================

/// 插入过的元素必须能被查到（无假阴性）。
#[test]
fn inserted_element_is_contained() {
    // Arrange
    let mut qf = QuotientFilter::new(8, 8);

    // Act
    qf.insert(b"hello");

    // Assert — 命中
    assert!(qf.contains(b"hello"));
}

/// 未插入的元素在低负载下不应命中（允许假阳性，但低负载下应为假）。
#[test]
fn absent_element_is_not_contained_under_low_load() {
    // Arrange
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"present");

    // Assert — 不相关键在低负载下不命中
    assert!(!qf.contains(b"absent"));
}

/// 空 filter 对任何查询都返回 false。
#[test]
fn empty_filter_contains_nothing() {
    // Arrange
    let qf = QuotientFilter::new(8, 8);

    // Assert
    assert!(!qf.contains(b"anything"));
    assert!(!qf.contains(b""));
}

/// 空字节串也是合法键，应正确往返。
#[test]
fn empty_byte_key_roundtrips() {
    // Arrange
    let mut qf = QuotientFilter::new(8, 8);

    // Act
    qf.insert(b"");

    // Assert
    assert!(qf.contains(b""));
    assert_eq!(qf.count(), 1);
}

/// 重复插入同一键不应增加计数（run 内同 remainder 去重）。
#[test]
fn duplicate_insert_does_not_increase_count() {
    // Arrange
    let mut qf = QuotientFilter::new(8, 8);

    // Act — 连续插入相同键
    qf.insert(b"dup");
    let count_after_first = qf.count();
    qf.insert(b"dup");
    qf.insert(b"dup");

    // Assert — 去重后计数不变
    assert_eq!(count_after_first, 1);
    assert_eq!(qf.count(), 1);
}

/// 批量互异键插入后，每个键都必须可查（无假阴性，批量版）。
#[test]
fn many_distinct_keys_all_remain_contained() {
    // Arrange
    let mut qf = QuotientFilter::new(11, 8); // 2048 槽
    let keys: Vec<u64> = (0..200).collect();

    // Act
    for k in &keys {
        qf.insert(&k.to_le_bytes());
    }

    // Assert — 无假阴性：每个已插键都必须命中
    for k in &keys {
        assert!(
            qf.contains(&k.to_le_bytes()),
            "键 {} 插入后查询缺失（违反无假阴性）",
            k
        );
    }
}

// ===========================================================================
// 扩容（覆盖 quotient_filter_helpers.rs 的 expand / reinsert_from_hash）
// ===========================================================================

/// 超过 90% 负载时触发 2× 扩容，且扩容后所有既有元素仍可查。
#[test]
fn expansion_preserves_all_elements() {
    // Arrange — 16 槽，阈值 16*90/100=14
    let mut qf = QuotientFilter::new(4, 8);
    let n: u32 = 30;

    // Act
    for i in 0..n {
        qf.insert(&i.to_le_bytes());
    }

    // Assert — 容量已增长，且无假阴性
    assert!(
        qf.capacity() > 16,
        "插入 {} 项后容量 {} 应已扩容超过 16",
        n,
        qf.capacity()
    );
    for i in 0..n {
        assert!(qf.contains(&i.to_le_bytes()), "扩容后元素 {} 丢失", i);
    }
}

/// 扩容使容量翻倍（恒为 2 的幂，且严格大于初始容量）。
#[test]
fn expansion_doubles_capacity_staying_power_of_two() {
    // Arrange
    let mut qf = QuotientFilter::new(4, 8); // 16 槽
    let initial = qf.capacity();

    // Act — 越过 90% 阈值触发扩容
    for i in 0..20u32 {
        qf.insert(&i.to_le_bytes());
    }

    // Assert
    assert!(qf.capacity() > initial);
    assert!(
        qf.capacity().is_power_of_two(),
        "扩容后容量 {} 必须仍是 2 的幂",
        qf.capacity()
    );
}

/// 单槽 filter（quotient_bits=0）首次插入即触发扩容（阈值 1*90/100=0），
/// 验证最小容量边界下的扩容路径与无假阴性。
#[test]
fn single_slot_filter_expands_on_first_insert() {
    // Arrange
    let mut qf = QuotientFilter::new(0, 8);
    assert_eq!(qf.capacity(), 1);

    // Act
    qf.insert(b"only");

    // Assert — 扩容后仍可查
    assert!(qf.capacity() > 1);
    assert!(qf.contains(b"only"));
}

// ===========================================================================
// 删除（覆盖 delete 的集群紧缩分支：中间前移 / run 末尾前移）
// ===========================================================================

/// 删除已存在元素后，该元素不再可查且计数减一。
#[test]
fn delete_removes_element_and_decrements_count() {
    // Arrange
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"item");
    let count_before = qf.count();

    // Act
    let removed = qf.delete(b"item");

    // Assert
    assert!(removed);
    assert!(!qf.contains(b"item"));
    assert_eq!(qf.count(), count_before - 1);
}

/// 删除不存在的元素返回 false，且不影响计数与既有成员。
#[test]
fn delete_nonexistent_returns_false() {
    // Arrange
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"present");

    // Act
    let removed = qf.delete(b"ghost");

    // Assert
    assert!(!removed);
    assert_eq!(qf.count(), 1);
    assert!(qf.contains(b"present"));
}

/// 删除空 filter 的元素返回 false（首个槽即空且非 shifted）。
#[test]
fn delete_on_empty_filter_returns_false() {
    // Arrange
    let mut qf = QuotientFilter::new(8, 8);

    // Act & Assert
    assert!(!qf.delete(b"nothing"));
    assert_eq!(qf.count(), 0);
}

/// 删除后可重新插入同一键。
#[test]
fn delete_then_reinsert_restores_membership() {
    // Arrange
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"key");

    // Act
    assert!(qf.delete(b"key"));
    assert!(!qf.contains(b"key"));
    qf.insert(b"key");

    // Assert
    assert!(qf.contains(b"key"));
    assert_eq!(qf.count(), 1);
}

/// 在集群中删除部分元素后，其余唯一元素仍可查（验证紧缩不破坏邻居）。
#[test]
fn delete_within_cluster_preserves_other_elements() {
    // Arrange — 16 槽制造集群；remainder_bits=12 使 12 键碰撞概率可忽略
    let mut qf = QuotientFilter::new(4, 12);
    let raw: Vec<Vec<u8>> = (0..12u32).map(|i| i.to_le_bytes().to_vec()).collect();
    let keys = collect_uniquely_inserted(&mut qf, &raw);
    // 唯一键数应等于原始数（无碰撞）
    assert_eq!(keys.len(), raw.len());

    // Act — 删除前 4 个
    let deleted: Vec<Vec<u8>> = keys.iter().take(4).cloned().collect();
    for k in &deleted {
        qf.delete(k);
    }

    // Assert — 已删缺席，其余仍在
    for k in &deleted {
        assert!(!qf.contains(k), "已删键 {:?} 不应再命中", k);
    }
    for k in keys.iter().skip(4) {
        assert!(qf.contains(k), "未删键 {:?} 在集群紧缩后丢失", k);
    }
    assert_eq!(qf.count(), keys.len() - deleted.len());
}

/// 逆序逐个删除集群元素，每删一个后断言其余仍在——压力测试紧缩循环
/// （shifted 非 run_ended 元素前移 / run 末尾前移两条分支）。
#[test]
fn delete_in_reverse_keeps_remaining_members_visible() {
    // Arrange — 16 槽集群，高 remainder_bits 杜绝碰撞
    let mut qf = QuotientFilter::new(4, 12);
    let raw: Vec<Vec<u8>> = (0..13u32).map(|i| i.to_le_bytes().to_vec()).collect();
    let keys = collect_uniquely_inserted(&mut qf, &raw);
    assert_eq!(keys.len(), raw.len());
    let mut remaining: Vec<Vec<u8>> = keys.clone();

    // Act — 逆序删除，每次删除后校验幸存键全部可见
    for k in keys.iter().rev() {
        assert!(qf.delete(k), "删除 {:?} 应成功", k);
        remaining.retain(|x| x != k);
        for r in &remaining {
            assert!(
                qf.contains(r),
                "删除 {:?} 后幸存键 {:?} 丢失（紧缩破坏邻居）",
                k,
                r
            );
        }
    }

    // Assert — 全部删除后计数归零
    assert_eq!(qf.count(), 0);
}

/// 连续删除全部元素后，filter 回到「查无不命中」状态，计数归零。
#[test]
fn delete_all_empties_filter() {
    // Arrange — 高 remainder_bits 避免碰撞，使每个键都可独立删除
    let mut qf = QuotientFilter::new(10, 16);
    let raw: Vec<Vec<u8>> = (0..50u32).map(|i| i.to_le_bytes().to_vec()).collect();
    let keys = collect_uniquely_inserted(&mut qf, &raw);
    assert_eq!(keys.len(), raw.len());

    // Act
    for k in &keys {
        assert!(qf.delete(k), "删除 {:?} 应成功", k);
    }

    // Assert
    assert_eq!(qf.count(), 0);
    for k in &keys {
        assert!(!qf.contains(k));
    }
}

// ===========================================================================
// 访问器与度量
// ===========================================================================

/// 负载因子始终落在 [0, 1] 区间。
#[test]
fn load_factor_stays_within_unit_interval() {
    // Arrange
    let mut qf = QuotientFilter::new(8, 8);

    // Assert — 空 filter 负载为 0
    assert_eq!(qf.load_factor(), 0.0);

    // Act — 插入若干
    for i in 0..100u32 {
        qf.insert(&i.to_le_bytes());
    }

    // Assert — 负载 ∈ [0, 1]
    let lf = qf.load_factor();
    assert!((0.0..=1.0).contains(&lf), "负载因子 {} 越界 [0,1]", lf);
}

/// count 精确反映去重后的元素数（高 remainder_bits 杜绝碰撞，逐键递增）。
#[test]
fn count_tracks_distinct_inserts_one_by_one() {
    // Arrange — 2048 槽 × 16 位 remainder，50 键碰撞概率可忽略
    let mut qf = QuotientFilter::new(11, 16);

    // Act & Assert — 每插入一个互异键，计数应恰好 +1
    for i in 0..50u64 {
        let before = qf.count();
        qf.insert(&i.to_le_bytes());
        assert_eq!(
            qf.count(),
            before + 1,
            "插入互异键 {} 时计数未递增（疑似 remainder 碰撞去重）",
            i
        );
    }
    assert_eq!(qf.count(), 50);
}

/// 空 filter 的预估假阳性率为 0。
#[test]
fn false_positive_rate_is_zero_when_empty() {
    // Arrange
    let qf = QuotientFilter::new(8, 8);

    // Assert
    assert_eq!(qf.false_positive_rate(), 0.0);
}

/// 假阳性率公式：FPR == load_factor / 2^remainder_bits（remainder_bits=8 ⇒ /256）。
#[test]
fn false_positive_rate_matches_documented_formula() {
    // Arrange
    let mut qf = QuotientFilter::new(10, 8);
    for i in 0..100u32 {
        qf.insert(&i.to_le_bytes());
    }

    // Act
    let lf = qf.load_factor();
    let fpr = qf.false_positive_rate();
    let expected = lf / 256.0;

    // Assert — 与源码公式 base_fpr(=1/256) * load_factor 精确一致
    assert!(
        (fpr - expected).abs() < 1e-15,
        "FPR {} 应等于 load_factor/256 = {}",
        fpr,
        expected
    );
    assert!(fpr > 0.0);
}

/// 经验假阳性率应远低于查询数（remainder_bits=8 给出很低的基础 FPR）。
#[test]
fn empirical_false_positive_rate_is_low() {
    // Arrange
    let mut qf = QuotientFilter::new(11, 8);
    for i in 0..200u64 {
        qf.insert(&i.to_le_bytes());
    }

    // Act — 查询一批未插入键
    let mut false_positives = 0usize;
    for i in 200..400u64 {
        if qf.contains(&i.to_le_bytes()) {
            false_positives += 1;
        }
    }

    // Assert — 假阳性数远小于查询数
    assert!(
        false_positives < 40,
        "假阳性 {} 过多（200 次查询中应远少于 40）",
        false_positives
    );
}

// ===========================================================================
// 同商不同余数维度（覆盖 contains 真阴性 / delete 缺席的 run 扫描分支）
// ===========================================================================

/// 与已插键「同 quotient、不同 remainder」的缺席键，contains 应扫描整个 run 后返回 false
/// （覆盖 contains 的 run_end→false 分支）。
#[test]
fn absent_key_sharing_quotient_returns_false() {
    // Arrange — new(8,8)：256 槽、8 位余数
    let mut qf = QuotientFilter::new(8, 8);
    let present = b"present".to_vec();
    qf.insert(&present);
    // 构造同商不同余数的缺席键
    let sibling = key_sharing_quotient_diff_remainder(&present, qf.capacity(), 8);
    let (qp, _) = decompose_offline(fnv1a(&present), qf.capacity(), 8);
    let (qs, _) = decompose_offline(fnv1a(&sibling), qf.capacity(), 8);
    assert_eq!(qp, qs, "测试前提：两键须同 quotient");

    // Act & Assert — 缺席键（其 quotient 已被占）扫描 run 未命中 → false
    assert!(!qf.contains(&sibling));
    // 原键仍命中（无假阴性）
    assert!(qf.contains(&present));
}

/// 删除「同 quotient、不同 remainder」的缺席键应返回 false（覆盖 delete 的 !found 分支）。
#[test]
fn delete_absent_key_sharing_quotient_returns_false() {
    // Arrange
    let mut qf = QuotientFilter::new(8, 8);
    let present = b"anchor".to_vec();
    qf.insert(&present);
    let sibling = key_sharing_quotient_diff_remainder(&present, qf.capacity(), 8);
    let count_before = qf.count();

    // Act — 删除一个未插入但同商的键
    let removed = qf.delete(&sibling);

    // Assert — 返回 false，且不影响既有成员与计数
    assert!(!removed);
    assert!(qf.contains(&present));
    assert_eq!(qf.count(), count_before);
}

// ===========================================================================
// proptest 不变量
// ===========================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// 不变量 A（根本保证）：所有已插键都必须可查——无假阴性。
    #[test]
    fn prop_no_false_negatives(keys in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..16), 1..128)) {
        // Arrange
        let mut qf = QuotientFilter::new(12, 8);

        // Act
        for k in &keys {
            qf.insert(k);
        }

        // Assert — 每个已插键必须命中（碰撞去重不影响可见性）
        for k in &keys {
            prop_assert!(qf.contains(k), "已插键 {:?} 缺失（假阴性）", k);
        }
    }

    /// 不变量 B：计数永不超过插入次数与容量（去重只减不增）。
    #[test]
    fn prop_count_bounded_by_inserts(keys in prop::collection::vec(prop::collection::vec(any::<u8>(), 1..16), 0..128)) {
        // Arrange
        let mut qf = QuotientFilter::new(12, 8);

        // Act
        for k in &keys {
            qf.insert(k);
        }

        // Assert — count ∈ [0, 插入次数] 且 ≤ 容量
        prop_assert!(qf.count() <= keys.len());
        prop_assert!(qf.count() <= qf.capacity());
    }

    /// 不变量 C：插同一批键两次，计数与可见性应与插一次相同（幂等 + 去重）。
    #[test]
    fn prop_insert_idempotent_under_duplicates(keys in prop::collection::vec(prop::collection::vec(any::<u8>(), 1..16), 1..64)) {
        // Arrange
        let mut once = QuotientFilter::new(12, 8);
        let mut twice = QuotientFilter::new(12, 8);

        // Act
        for k in &keys { once.insert(k); }
        for _ in 0..2 { for k in &keys { twice.insert(k); } }

        // Assert — 重复插入不增加计数，可见性一致
        prop_assert_eq!(once.count(), twice.count());
        for k in &keys {
            prop_assert_eq!(once.contains(k), twice.contains(k));
        }
    }

    /// 不变量 D：删除返回 true 后，该键不再可见；且计数不增；不可见键删除必返回 false。
    #[test]
    fn prop_delete_makes_key_absent(
        insert_keys in prop::collection::vec(prop::collection::vec(any::<u8>(), 1..16), 1..96),
        delete_idx in 0usize..96,
    ) {
        // Arrange
        let mut qf = QuotientFilter::new(12, 8);
        for k in &insert_keys {
            qf.insert(k);
        }
        let count_before = qf.count();
        let idx = delete_idx % insert_keys.len();
        let target = insert_keys[idx].clone();

        // Act — contains 为权威：仅当可见时删除才应成功
        let was_visible = qf.contains(&target);
        let removed = qf.delete(&target);

        // Assert
        prop_assert!(qf.count() <= count_before, "删除不应增加计数");
        if removed {
            prop_assert!(!qf.contains(&target), "删除后键 {:?} 仍可见", target);
        }
        if !was_visible {
            prop_assert!(!removed, "不可见键删除不应返回 true");
        }
    }

    /// 不变量 E：任意插入序列后，负载因子 ∈ [0,1]、容量恒为 2 的幂、计数 ≤ 容量。
    #[test]
    fn prop_load_factor_and_capacity_invariants(keys in prop::collection::vec(prop::collection::vec(any::<u8>(), 1..16), 0..256)) {
        // Arrange
        let mut qf = QuotientFilter::new(10, 8);

        // Act
        for k in &keys {
            qf.insert(k);
        }

        // Assert
        let lf = qf.load_factor();
        prop_assert!((0.0..=1.0).contains(&lf), "负载因子 {} 越界", lf);
        prop_assert!(qf.capacity().is_power_of_two(), "容量 {} 非 2 的幂", qf.capacity());
        prop_assert!(qf.count() <= qf.capacity());
    }

    /// 不变量 F：插入→删一半→前半缺席、后半仍在（高 remainder_bits 杜绝碰撞别名）。
    #[test]
    fn prop_insert_delete_roundtrip_preserves_membership(n in 4u32..120u32) {
        // Arrange — 1024 槽 × 16 位 remainder，n<120 键碰撞概率可忽略
        let mut qf = QuotientFilter::new(10, 16);
        let keys: Vec<u32> = (0..n).collect();
        for k in &keys {
            qf.insert(&k.to_le_bytes());
        }

        // Act — 删除前一半
        for k in 0..(n / 2) {
            qf.delete(&k.to_le_bytes());
        }

        // Assert — 前半缺席、后半仍在
        for k in 0..(n / 2) {
            prop_assert!(!qf.contains(&k.to_le_bytes()), "已删键 {} 仍可见", k);
        }
        for k in (n / 2)..n {
            prop_assert!(qf.contains(&k.to_le_bytes()), "未删键 {} 丢失（假阴性）", k);
        }
    }

    /// 暴力 oracle：对照 HashSet 验证「无假阴性」——QF 必须是集合的超集。
    /// 这是 quotient filter 的定义性不变量，直接锁定核心算法正确性。
    /// 用高 remainder_bits 杜绝指纹碰撞，使 count 也可与集合大小精确对照。
    #[test]
    fn prop_oracle_no_false_negatives_against_hashset(
        ops in prop::collection::vec(
            (any::<bool>(), prop::collection::vec(any::<u8>(), 1..8)),
            1..200,
        ),
    ) {
        // Arrange — 高熵参数：2048 槽 × 16 位余数，碰撞概率可忽略
        let mut qf = QuotientFilter::new(11, 16);
        let mut present: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();

        // Act — 随机插入/删除序列（true=插，false=删），HashSet 为权威
        for (is_insert, key) in &ops {
            if *is_insert {
                qf.insert(key);
                present.insert(key.clone());
            } else if present.contains(key) {
                // 仅删「当前确实存在」的键；高熵下指纹唯一，删除干净
                let removed = qf.delete(key);
                prop_assert!(removed, "删除现存键 {:?} 应返回 true", key);
                present.remove(key);
            }
        }

        // Assert — 无假阴性：集合中每个键 QF 必须命中
        for k in &present {
            prop_assert!(qf.contains(k), "现存键 {:?} 在 QF 中缺失（假阴性）", k);
        }
        // 计数不超过集合大小（碰撞去重只减不增；高熵下通常相等）
        prop_assert!(qf.count() <= present.len(), "count {} 超过集合大小 {}", qf.count(), present.len());
        prop_assert!(qf.count() <= qf.capacity());
    }
}

// ============================================================================
// 审计21 🔴-3 回归：remainder_bits / quotient_bits 移位溢出防护
// 原代码 new() 只 clamp quotient_bits，remainder_bits 无上界 → decompose 中
// `1u64 << remainder_bits` 在 >=64 时 debug panic / release UB。
// expand() 每次 quotient_bits+=1 无上限 → 连续 ~40 次后 >63 移位溢出。
// ============================================================================

#[test]
fn new_clamps_remainder_bits_above_63_does_not_panic() {
    // remainder_bits=64 在原代码会触发 `1u64 << 64` 移位溢出（panic/UB）。
    // 修复后 clamp 到 63，构造与基本操作正常。
    let mut qf = QuotientFilter::new(4, 64);
    qf.insert(b"audit21-red3-overflow");
    assert!(qf.contains(b"audit21-red3-overflow"));
}

#[test]
fn new_clamps_remainder_bits_huge() {
    // 极端值（u32::MAX）同样不得 panic
    let mut qf = QuotientFilter::new(8, u32::MAX);
    qf.insert(b"remainder-clamp");
    assert!(qf.contains(b"remainder-clamp"));
    assert!(qf.count() >= 1);
}

#[test]
fn new_quotient_bits_clamped_to_24() {
    // 与既有 BUG-11 一致：quotient_bits clamp 到 24（2^24=16M 槽）
    let mut qf = QuotientFilter::new(64, 8);
    qf.insert(b"quotient-clamp");
    assert!(qf.contains(b"quotient-clamp"));
    assert_eq!(qf.capacity(), 1usize << 24);
}
