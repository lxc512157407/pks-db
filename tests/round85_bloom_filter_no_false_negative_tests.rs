//! Round 85 BloomFilter 零假阴性不变量测试（变异攻击）
//!
//! Bloom filter 核心契约：已插入的键，might_contain 必须返回 true（零假阴性）。
//! 任何假阴性都是严重 bug（数据丢失语义）。
//! 攻击点：bit_index/word_index 计算、num_bits 取模、hash 函数选择——
//! 任一变异破坏插入/查询位置一致性，就会产生假阴性。
//!
//! 铁律 17：精确断言；铁律 29 阶段 3：变异攻击核心契约。

use pks_db::storage::BloomFilter;

// ==================== 零假阴性：规模扫描 ====================

#[test]
fn no_false_negative_small_scale() {
    let mut bf = BloomFilter::new(100, 0.01);
    for i in 0..100u32 {
        bf.insert(&i.to_le_bytes());
    }
    // 零假阴性契约：所有已插键必须查到
    for i in 0..100u32 {
        assert!(
            bf.might_contain(&i.to_le_bytes()),
            "假阴性 bug：已插入的键 {} 未被 might_contain 检测到",
            i
        );
    }
}

#[test]
fn no_false_negative_medium_scale() {
    let n = 1000;
    let mut bf = BloomFilter::new(n, 0.01);
    let keys: Vec<Vec<u8>> = (0..n)
        .map(|i| format!("key_{:06}", i).into_bytes())
        .collect();
    for k in &keys {
        bf.insert(k);
    }
    for k in &keys {
        assert!(
            bf.might_contain(k),
            "假阴性 bug：键 {:?} 丢失",
            String::from_utf8_lossy(k)
        );
    }
}

#[test]
fn no_false_negative_at_capacity() {
    // 容量满载（插入数 == expected_items）不应产生假阴性
    let n = 500u32;
    let mut bf = BloomFilter::new(n, 0.01);
    for i in 0..n {
        bf.insert(&i.to_le_bytes());
    }
    for i in 0..n {
        assert!(bf.might_contain(&i.to_le_bytes()), "满载时假阴性：键 {}", i);
    }
}

#[test]
fn no_false_negative_over_capacity() {
    // 超容量插入（2× expected）：假阳性上升，但已插键仍必须 0 假阴性
    let expected = 100u32;
    let mut bf = BloomFilter::new(expected, 0.01);
    for i in 0..(expected * 2) {
        bf.insert(&i.to_le_bytes());
    }
    for i in 0..(expected * 2) {
        assert!(bf.might_contain(&i.to_le_bytes()), "超容量假阴性：键 {}", i);
    }
}

// ==================== 零假阴性：键边界 ====================

#[test]
fn no_false_negative_empty_key() {
    let mut bf = BloomFilter::new(10, 0.01);
    bf.insert(b"");
    assert!(bf.might_contain(b""), "空键假阴性");
}

#[test]
fn no_false_negative_single_byte_keys() {
    let mut bf = BloomFilter::new(256, 0.01);
    for b in 0u8..=255 {
        bf.insert(&[b]);
    }
    for b in 0u8..=255 {
        assert!(bf.might_contain(&[b]), "单字节键 {} 假阴性", b);
    }
}

#[test]
fn no_false_negative_large_keys() {
    let mut bf = BloomFilter::new(10, 0.01);
    let big = vec![0xABu8; 10000];
    bf.insert(&big);
    assert!(bf.might_contain(&big), "大键假阴性");
}

#[test]
fn no_false_negative_unicode_keys() {
    let mut bf = BloomFilter::new(20, 0.01);
    let keys = ["你好", "世界", "🎉", "key_α", "日本語"];
    for k in &keys {
        bf.insert(k.as_bytes());
    }
    for k in &keys {
        assert!(bf.might_contain(k.as_bytes()), "Unicode 键 {} 假阴性", k);
    }
}

// ==================== 零假阴性：重复插入幂等 ====================

#[test]
fn duplicate_insert_does_not_cause_false_negative() {
    let mut bf = BloomFilter::new(50, 0.01);
    let key = b"repeated_key";
    for _ in 0..100 {
        bf.insert(key);
    }
    assert!(bf.might_contain(key), "重复插入后假阴性");
}

// ==================== 不存在键：允许假阳性，但应可低概率 ====================

#[test]
fn non_inserted_keys_mostly_absent() {
    // 插入偶数键，查奇数键：假阳性率应接近配置的 1%
    let n = 1000u32;
    let mut bf = BloomFilter::new(n, 0.01);
    for i in 0..n {
        if i % 2 == 0 {
            bf.insert(&i.to_le_bytes());
        }
    }
    let mut false_positives = 0u32;
    let mut checked = 0u32;
    for i in 0..n {
        if i % 2 == 1 {
            checked += 1;
            if bf.might_contain(&i.to_le_bytes()) {
                false_positives += 1;
            }
        }
    }
    let fp_rate = false_positives as f64 / checked as f64;
    // 配置 1%，实测应显著低于 10%（宽裕上界避免偶发 flaky）
    assert!(fp_rate < 0.10, "假阳性率 {} 异常高（配置 1%）", fp_rate);
}

// ==================== 容量构造不变量 ====================

#[test]
fn new_min_capacity_floor() {
    // 极小 expected_items 不应导致 num_bits 为 0（会除零 panic）
    let mut bf = BloomFilter::new(1, 0.01);
    bf.insert(b"x");
    assert!(bf.might_contain(b"x"));
}

#[test]
fn new_extreme_fp_rate_no_panic() {
    // 极端误报率不应 panic
    let _ = BloomFilter::new(100, 0.0001);
    let _ = BloomFilter::new(100, 0.5);
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"k");
    assert!(bf.might_contain(b"k"));
}
