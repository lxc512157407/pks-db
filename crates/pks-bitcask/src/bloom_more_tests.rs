//! bloom.rs 补测（plan41.1 P1，2026-09-18）
//!
//! 缺口出处：9/12 llvm-cov 基线 70.37%——from_raw 校验回退分支、
//! murmur3 16 字节块主循环（旧测试全是短键）、k1/k2 尾部全分支、
//! estimated_fp_rate 非零路径、FieldBloomFilters 全家、serde 往返、count 饱和。

use crate::bloom::{murmur3_64, BloomFilter, FieldBloomFilters};

// ── from_raw 校验回退（#36 / BugHunt-R2 修复分支钉死） ────────────────

/// num_bits=0 → 回退安全默认（防 %0 除零 panic）
#[test]
fn from_raw_zero_num_bits_falls_back_to_safe_default() {
    let b = BloomFilter::from_raw(vec![0u64; 4], 0, 3, 0);
    assert_eq!(b.count(), 0);
    assert!(b.num_bits() >= 64, "回退后至少 1 个 u64 字");
    assert!(!b.might_contain(b"anything"));
}

/// bits 容量不足 → 回退安全默认（防假阴性）
#[test]
fn from_raw_short_bits_falls_back_to_safe_default() {
    // 需要 4 个 word，只给 2 个
    let b = BloomFilter::from_raw(vec![0u64; 2], 256, 3, 5);
    assert_eq!(b.count(), 0, "回退后是新过滤器");
    assert!(b.num_bits() >= 64);
    assert_eq!(b.num_bits() % 64, 0, "回退位数对齐 u64 字");
}

/// count=u32::MAX 时 insert 走 saturating_add（BUG-12 契约，不 panic）
#[test]
fn insert_at_count_max_saturates() {
    let num_bits = 512u32;
    let bits = vec![0u64; num_bits as usize / 64];
    let mut b = BloomFilter::from_raw(bits, num_bits, 2, u32::MAX);
    b.insert(b"overflow-key");
    assert_eq!(b.count(), u32::MAX, "count 必须饱和而非溢出 panic");
}

// ── murmur3 分支覆盖 ─────────────────────────────────────────────────

/// 16 字节块主循环：len=16（纯块）、len=32（双块）、len=33（块+1 尾）
#[test]
fn murmur3_full_block_paths_deterministic() {
    for len in [16usize, 32, 33] {
        let key: Vec<u8> = (0..len as u8).collect();
        let h1 = murmur3_64(&key, 0);
        let h2 = murmur3_64(&key, 0);
        assert_eq!(h1, h2, "len={len} 确定性");
        assert_ne!(h1, 0, "len={len} 非零");
        assert_ne!(h1, murmur3_64(&key, 7), "len={len} 种子区分");
    }
    // 长键雪崩：同前缀不同末字节
    let mut a = vec![7u8; 48];
    let mut b = a.clone();
    a[47] = 1;
    b[47] = 2;
    assert_ne!(murmur3_64(&a, 0), murmur3_64(&b, 0));
}

/// 尾部全分支：remaining 0..16 每种长度产出稳定且互异哈希
#[test]
fn murmur3_tail_lengths_all_branches() {
    let mut seen = std::collections::HashSet::new();
    for len in 0..24usize {
        let key: Vec<u8> = (0..len as u8).map(|x| x.wrapping_mul(31).wrapping_add(1)).collect();
        let h = murmur3_64(&key, 0x1234);
        assert!(seen.insert(h), "len={len} 哈希碰撞（不同长度应互异）");
    }
}

/// 空键：finalize 固定常量保证非零
#[test]
fn murmur3_empty_key_nonzero() {
    assert_ne!(murmur3_64(b"", 0), 0);
    assert_ne!(murmur3_64(b"", u64::MAX), 0);
}

// ── fp_rate 参数钳制 / 估计 ──────────────────────────────────────────

/// fp_rate 钳制 [0.0001, 0.5]；expected_items 下限 1
#[test]
fn new_clamps_parameters() {
    // 超界 fp_rate 不 panic，产出合法过滤器
    for fp in [0.0_f64, 1.0, 5.0, -0.5] {
        let b = BloomFilter::new(100, fp);
        assert!(b.num_bits() >= 64);
        assert!((1..=30).contains(&b.num_hashes()));
    }
    // 大容量：不 OOM 且位数按公式扩展（48M bits ≈ 6MB，安全）
    let big = BloomFilter::new(5_000_000, 0.01);
    assert!(big.num_bits() > 10_000_000);
}

/// estimated_fp_rate：空集 0.0；插入后单调为正且 <1；满载逼近 1
#[test]
fn estimated_fp_rate_paths() {
    let mut b = BloomFilter::new(1000, 0.01);
    assert_eq!(b.estimated_fp_rate(), 0.0, "空集");
    b.insert(b"x");
    let p1 = b.estimated_fp_rate();
    assert!(p1 > 0.0 && p1 < 1.0);
    for i in 0..2000u32 {
        b.insert(&i.to_le_bytes());
    }
    let p2 = b.estimated_fp_rate();
    assert!(p2 > p1, "负载升高误判率应上升");
}

// ── serde 往返 / FieldBloomFilters ───────────────────────────────────

/// serde 往返：位图与计数无损（持久化到 Region meta 的契约）
#[test]
fn serde_roundtrip_preserves_filter() {
    let mut b = BloomFilter::new(64, 0.01);
    for i in 0..10u32 {
        b.insert_str(&format!("val-{i}"));
    }
    let json = serde_json::to_string(&b).expect("serialize");
    let back: BloomFilter = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back.count(), b.count());
    assert_eq!(back.num_bits(), b.num_bits());
    assert_eq!(back.num_hashes(), b.num_hashes());
    for i in 0..10u32 {
        assert!(
            back.might_contain_str(&format!("val-{i}")),
            "往返后零假阴性 val-{i}"
        );
    }
}

/// FieldBloomFilters：insert/查询/未知字段保守 true/has_field/fields/memory
#[test]
fn field_bloom_filters_contract() {
    let mut fb = FieldBloomFilters::default();
    assert!(fb.fields().is_empty());
    assert!(!fb.has_field("age"));

    fb.insert("age", "30", 16);
    fb.insert("age", "40", 16);
    fb.insert("city", "beijing", 16);

    assert!(fb.has_field("age") && fb.has_field("city"));
    assert!(fb.might_contain("age", "30"));
    assert!(fb.might_contain("age", "40"));
    // 布隆允许假阳性：未插入值只保证「可能存在」，不断言方向
    let _ = fb.might_contain("age", "99999");
    // 未知字段：保守放行（true）
    assert!(fb.might_contain("no-such-field", "anything"));
    assert!(fb.get("age").is_some());
    assert!(fb.get("no-such-field").is_none());
    assert!(fb.memory_usage() > 0);
    assert_eq!(fb.fields().len(), 2);

    // get_or_create 幂等：同字段复用同一过滤器
    let before = fb.get("age").map(|bf| bf.count()).unwrap_or(0);
    let _ = fb.get_or_create("age", 16);
    assert_eq!(fb.get("age").map(|bf| bf.count()), Some(before));
}

/// insert_str / might_contain_str 包装与 bytes 路径等价
#[test]
fn str_wrappers_equivalent_to_bytes() {
    let mut b = BloomFilter::new(16, 0.01);
    b.insert_str("hello");
    assert!(b.might_contain(b"hello"));
    assert!(b.might_contain_str("hello"));
}
