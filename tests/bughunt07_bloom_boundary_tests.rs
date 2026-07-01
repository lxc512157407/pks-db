//! Bloom Filter 边界/异常驱动测试 — ROUND-BugHunt-07
//!
//! 目标：测出 bloom.rs 的边界值异常 + 精度丢失 bug。
//! 核心不变量：might_contain 零假阴性，from_raw 防御性校验不 panic。

use pks_db::storage::bloom::BloomFilter;
use std::panic::{catch_unwind, AssertUnwindSafe};

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·expected_items 极端值）
// ══════════════════════════════════════════════════════════════

/// new() 中 `expected_items.max(1) as f64`，
/// 当 `expected_items = u32::MAX` 时，f64 精度丢失可能导致 `num_bits` 计算错误。
///
/// 不变量：expected_items 极端值不应 panic，应创建可用 filter。
#[test]
fn bughunt07_new_max_expected_items_no_panic() {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = BloomFilter::new(u32::MAX, 0.01);
    }));

    assert!(
        result.is_ok(),
        "expected_items=u32::MAX 不应 panic：{:?}",
        result.err()
    );
}

/// expected_items=0 时应 clamp 到 1。
/// new(1, 0.01): m=64, k=round(64*ln2)=44→clamp(1,30)=30
#[test]
fn bughunt07_new_zero_expected_items_clamps_to_one() {
    let bf = BloomFilter::new(0, 0.01);

    assert_eq!(bf.num_bits(), 64, "expected_items=0 应 clamp 到 64 位");
    assert_eq!(bf.num_hashes(), 30, "expected_items=0 → k=44→clamp(1,30)=30");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·fp_rate 极端值）
// ══════════════════════════════════════════════════════════════

/// new() 中 `fp_rate.clamp(0.0001, 0.5)`，但原始输入可能是负数或 > 1。
/// new(100, -1.0): p=0.0001, m=1918, k=13
/// 不变量：极端 fp_rate 不应 panic，应 clamp 到安全范围。
#[test]
fn bughunt07_new_negative_fp_rate_clamps() {
    let bf = BloomFilter::new(100, -1.0);

    assert_eq!(bf.num_bits(), 1918, "负 fp_rate → p=0.0001, m=1918");
    assert_eq!(bf.num_hashes(), 13, "负 fp_rate → k=round(19.18*ln2)=13");
}

/// fp_rate=0 应 clamp 到 0.0001。
#[test]
fn bughunt07_new_zero_fp_rate_clamps() {
    let bf = BloomFilter::new(100, 0.0);

    assert!(bf.num_bits() >= 64, "fp_rate=0 应 clamp 到至少 64 位");
}

/// fp_rate > 1 应 clamp 到 0.5。
#[test]
fn bughunt07_new_large_fp_rate_clamps() {
    let bf = BloomFilter::new(100, 100.0);

    assert!(bf.num_bits() >= 64, "fp_rate > 1 应 clamp 到至少 64 位");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·from_raw 防御性校验）
// ══════════════════════════════════════════════════════════════

/// from_raw 中 `num_bits == 0` 时应回退到默认值。
/// 回退到 new(1, 0.01): num_bits=64, num_hashes=30
#[test]
fn bughunt07_from_raw_num_bits_zero_fallback() {
    let bf = BloomFilter::from_raw(vec![0u64], 0, 5, 0);

    assert_eq!(bf.num_bits(), 64, "num_bits=0 应回退到默认 64 位");
    assert_eq!(bf.num_hashes(), 30, "num_bits=0 → 回退 new(1,0.01) → k=30");
}

/// from_raw 中 `bits.len() < required_words` 时应回退到默认值。
/// 回退到 new(1, 0.01): num_bits=64, num_hashes=30
#[test]
fn bughunt07_from_raw_bits_insufficient_fallback() {
    let bf = BloomFilter::from_raw(vec![0u64], 128, 5, 0); // 需要 2 个 word，只给 1 个

    assert_eq!(bf.num_bits(), 64, "bits 不足应回退到默认 64 位");
    assert_eq!(bf.num_hashes(), 30, "bits 不足 → 回退 new(1,0.01) → k=30");
}

/// from_raw 合法参数应正常创建。
#[test]
fn bughunt07_from_raw_valid_params() {
    let bf = BloomFilter::from_raw(vec![0u64; 2], 64, 5, 10);

    assert_eq!(bf.num_bits(), 64, "合法 num_bits 应保留");
    assert_eq!(bf.num_hashes(), 5, "合法 num_hashes 应保留");
    assert_eq!(bf.count(), 10, "合法 count 应保留");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·insert/might_contain 零假阴性）
// ══════════════════════════════════════════════════════════════

/// 不变量：插入的元素必须被 might_contain 识别（零假阴性）。
#[test]
fn bughunt07_insert_then_must_contain() {
    let mut bf = BloomFilter::new(100, 0.01);

    bf.insert(b"test_key");

    assert!(
        bf.might_contain(b"test_key"),
        "插入的元素必须被 might_contain 识别（零假阴性）"
    );
}

/// 大量插入后仍保持零假阴性。
#[test]
fn bughunt07_mass_insert_no_false_negative() {
    let mut bf = BloomFilter::new(1000, 0.01);
    let keys: Vec<Vec<u8>> = (0..200).map(|i| format!("key_{i}").into_bytes()).collect();

    for k in &keys {
        bf.insert(k);
    }

    for k in &keys {
        assert!(
            bf.might_contain(k),
            "大量插入后不应假阴性：{:?}",
            k
        );
    }
}

/// 空键也应正常处理。
#[test]
fn bughunt07_empty_key_no_panic() {
    let mut bf = BloomFilter::new(100, 0.01);

    bf.insert(b"");

    assert!(
        bf.might_contain(b""),
        "空键应被正确插入和查询"
    );
}

/// 超长键（10MB）不应 panic。
#[test]
fn bughunt07_very_long_key_no_panic() {
    let mut bf = BloomFilter::new(100, 0.01);
    let long_key = vec![0xAB; 10_000_000];

    bf.insert(&long_key);

    assert!(
        bf.might_contain(&long_key),
        "超长键应被正确插入和查询"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·count 溢出）
// ══════════════════════════════════════════════════════════════

/// count 是 u32，insert 中 `self.count += 1`（line 92）在 debug 模式
/// （overflow_checks=true）下，count 到达 u32::MAX 后再 insert 会触发
/// 整数溢出 panic。
///
/// 用 from_raw 直接构造 count=u32::MAX 的实例，再做一次 insert 触发溢出。
///
/// 不变量：count 溢出不应 panic（debug 模式下会）。
#[test]
fn bughunt07_count_overflow_no_panic() {
    // 直接构造 count=u32::MAX 的 BloomFilter（合法路径）
    let mut bf = BloomFilter::from_raw(vec![0u64; 2], 64, 5, u32::MAX);

    // 此时再做一次 insert，count += 1 会溢出
    let result = catch_unwind(AssertUnwindSafe(|| {
        bf.insert(b"trigger_overflow");
    }));

    if result.is_err() {
        panic!(
            "BUG 确认：count=u32::MAX 时 insert 中 `count += 1` 在 debug 模式下溢出 panic: {:?}",
            result.err()
        );
    }
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·estimated_fp_rate 极端值）
// ══════════════════════════════════════════════════════════════

/// estimated_fp_rate 在 count=0 时返回 0.0。
#[test]
fn bughunt07_empty_fp_rate_zero() {
    let bf = BloomFilter::new(100, 0.01);

    assert_eq!(bf.estimated_fp_rate(), 0.0, "空 filter 误判率应为 0.0");
}

/// estimated_fp_rate 在大量插入后应 <= 1.0。
#[test]
fn bughunt07_heavy_fp_rate_le_one() {
    let mut bf = BloomFilter::new(100, 0.01);

    for i in 0..5000 {
        bf.insert(format!("key_{}", i).as_bytes());
    }

    let fp_rate = bf.estimated_fp_rate();
    assert!(
        fp_rate >= 0.0 && fp_rate <= 1.0,
        "预估误判率应在 [0,1] 范围内：{}",
        fp_rate
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·正常路径回归）
// ══════════════════════════════════════════════════════════════

/// 正常 insert + might_contain 往返。
#[test]
fn bughunt07_normal_insert_contains() {
    let mut bf = BloomFilter::new(100, 0.01);

    bf.insert(b"hello");
    bf.insert(b"world");

    assert!(bf.might_contain(b"hello"), "hello 应存在");
    assert!(bf.might_contain(b"world"), "world 应存在");
    assert!(!bf.might_contain(b"missing"), "missing 不应存在");
}

/// insert_str + might_contain_str 往返。
#[test]
fn bughunt07_str_api_round_trip() {
    let mut bf = BloomFilter::new(100, 0.01);

    bf.insert_str("中文测试");
    assert!(bf.might_contain_str("中文测试"), "中文字符串应存在");
}

/// count 正确计数。
#[test]
fn bughunt07_count_correct() {
    let mut bf = BloomFilter::new(100, 0.01);

    assert_eq!(bf.count(), 0, "初始 count 应为 0");

    bf.insert(b"key1");
    assert_eq!(bf.count(), 1, "插入 1 个后 count 应为 1");

    bf.insert(b"key2");
    bf.insert(b"key3");
    assert_eq!(bf.count(), 3, "插入 3 个后 count 应为 3");
}

/// num_bits 正确计算。
#[test]
fn bughunt07_num_bits_reasonable() {
    let bf = BloomFilter::new(1000, 0.01);

    // 1000 条记录，1% 误判率，大约需要 9600 位
    assert!(bf.num_bits() >= 9000, "num_bits 应至少 9000");
    assert!(bf.num_bits() <= 12000, "num_bits 应不超过 12000");
}

/// memory_usage 合理计算。
#[test]
fn bughunt07_memory_usage_reasonable() {
    let bf = BloomFilter::new(1000, 0.01);

    let usage = bf.memory_usage();
    assert!(usage > 0, "内存使用应 > 0");
    assert!(usage < 10_000, "1000 条记录内存使用应 < 10KB");
}