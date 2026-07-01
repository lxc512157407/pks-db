//! Quotient Filter 边界/异常驱动测试 — ROUND-BugHunt-05
//!
//! 目标：测出 quotient_filter.rs 的移位溢出 + remainder_bits=0 掩码截断 + 除零 bug。
//! 核心不变量：new() 对任意 quotient_bits/remainder_bits 不应 panic；
//! contains/insert 在合法配置下保持无假阴性。

use pks_db::storage::quotient_filter::QuotientFilter;
use std::panic::{catch_unwind, AssertUnwindSafe};

// ══════════════════════════════════════════════════════════════
// 维度 E（异常·移位溢出）：quotient_bits >= 64 触发 1 << quotient_bits 溢出
// ══════════════════════════════════════════════════════════════

/// new() 中 `1usize << quotient_bits`，当 quotient_bits >= 64（64位平台）
/// 触发移位溢出（debug panic / release UB）。
///
/// 不变量：new() 对任意 u32 quotient_bits 不应 panic。
///
/// BUG-11 修复：quotient_bits clamped to 63，即使 quotient_bits=64 也不应 panic。
#[test]
fn bughunt05_new_quotient_bits_64_must_not_panic() {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = QuotientFilter::new(64, 8);
    }));

    assert!(
        result.is_ok(),
        "BUG-11 修复后：quotient_bits=64 不应 panic，实际 panic: {:?}",
        result.err()
    );
}

/// new() 中 quotient_bits=65 同样溢出（64位平台 1<<63 = i64::MIN as usize，
/// 实际 usize 下 1<<63 是合法的，但会分配 2^63 个 Slot → OOM）。
/// 用 quotient_bits=65 确保溢出。
///
/// BUG-11 修复后：clamped to 63，不应 panic。
#[test]
fn bughunt05_new_quotient_bits_65_must_not_panic() {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = QuotientFilter::new(65, 8);
    }));

    assert!(
        result.is_ok(),
        "BUG-11 修复后：quotient_bits=65 不应 panic，实际 panic: {:?}",
        result.err()
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·掩码截断）：remainder_bits=0 → 掩码=0 → 所有余数截断为 0
// ══════════════════════════════════════════════════════════════

/// decompose 中 `(1u64 << remainder_bits) - 1`，remainder_bits=0 时掩码=0，
/// 所有余数截断为 0。但这不会导致假阴性，因为 quotient 仍然区分元素。
/// 不变量：remainder_bits=0 时不同 key 不应互相覆盖（无假阴性）。
#[test]
fn bughunt05_remainder_bits_zero_no_false_negative() {
    let mut qf = QuotientFilter::new(8, 0); // 256 slots, remainder 全为 0

    qf.insert(b"apple");
    qf.insert(b"banana");

    // 两个不同的 key 都应能查到（无假阴性）
    assert!(
        qf.contains(b"apple"),
        "remainder_bits=0 时 apple 应存在（即使 remainder 被截断，quotient 仍区分）"
    );
    assert!(
        qf.contains(b"banana"),
        "remainder_bits=0 时 banana 应存在"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·空槽位除零）：decompose 在 slots 为空时
// ══════════════════════════════════════════════════════════════

/// decompose 中 `hash % num_slots`，若 slots 为空则 num_slots=0 → 除零。
/// 虽然 new() 保证 slots 非空，但如果有人构造了空 filter（比如用 default），
/// contains/insert 会触发。
///
/// 注意：QuotientFilter 没有 Default，无法直接构造空实例，
/// 但可以测试 with_capacity(0) 的行为。
#[test]
fn bughunt05_with_capacity_zero_no_panic() {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let qf = QuotientFilter::with_capacity(0);
        // with_capacity(0) 用 clamp(4,24) 保护，实际 quotient_bits=8
        assert!(qf.capacity() > 0, "with_capacity(0) 应 clamp 到至少 16 槽");
    }));

    assert!(
        result.is_ok(),
        "with_capacity(0) 不应 panic：{:?}",
        result.err()
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·正常路径回归）
// ══════════════════════════════════════════════════════════════

/// 正常 insert + contains 往返。
#[test]
fn bughunt05_normal_insert_contains() {
    let mut qf = QuotientFilter::new(10, 8);
    qf.insert(b"hello");
    qf.insert(b"world");

    assert!(qf.contains(b"hello"), "hello 应存在");
    assert!(qf.contains(b"world"), "world 应存在");
    assert!(!qf.contains(b"missing"), "missing 不应存在");
}

/// 重复 insert 同一元素不应增加 count。
#[test]
fn bughunt05_duplicate_insert_no_count_increase() {
    let mut qf = QuotientFilter::new(10, 8);
    qf.insert(b"dup");
    qf.insert(b"dup");
    assert_eq!(qf.count(), 1, "重复 insert 不应增加 count");
}

/// delete 后 contains 返回 false。
#[test]
fn bughunt05_delete_then_not_contains() {
    let mut qf = QuotientFilter::new(10, 8);
    qf.insert(b"temp");
    assert!(qf.contains(b"temp"));

    let deleted = qf.delete(b"temp");
    assert!(deleted, "delete 应返回 true");
    assert!(!qf.contains(b"temp"), "delete 后不应存在");
}

/// delete 不存在的元素返回 false。
#[test]
fn bughunt05_delete_nonexistent_returns_false() {
    let mut qf = QuotientFilter::new(10, 8);
    qf.insert(b"exists");

    let deleted = qf.delete(b"ghost");
    assert!(!deleted, "删除不存在的元素应返回 false");
    assert!(qf.contains(b"exists"), "删除 ghost 后 exists 仍应存在");
}

/// load_factor 在空 filter 上为 0。
#[test]
fn bughunt05_empty_load_factor_zero() {
    let qf = QuotientFilter::new(10, 8);
    assert_eq!(qf.load_factor(), 0.0);
}

/// false_positive_rate 在空 filter 上为 0。
#[test]
fn bughunt05_empty_fpr_zero() {
    let qf = QuotientFilter::new(10, 8);
    assert_eq!(qf.false_positive_rate(), 0.0);
}

/// 大量插入触发扩容后仍保持无假阴性。
#[test]
fn bughunt05_mass_insert_no_false_negative() {
    let mut qf = QuotientFilter::with_capacity(64);
    let keys: Vec<Vec<u8>> = (0..200).map(|i| format!("key_{i}").into_bytes()).collect();

    for k in &keys {
        qf.insert(k);
    }

    for k in &keys {
        assert!(qf.contains(k), "扩容后 key 不应丢失（假阴性）：{:?}", k);
    }
}
