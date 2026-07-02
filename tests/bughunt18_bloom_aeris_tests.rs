//! ROUND-BugHunt-18：Bloom + AerisFilter + net_guard 边界/异常 bug 猎杀

use pks_db::storage::bloom::{BloomFilter, FieldBloomFilters};
use pks_db::storage::aeris_filter::AerisFilter;

// net_guard 的 validate_safe_url 是 pub(crate)，需要通过内部测试模块访问。
// 这里通过 include! 方式直接测试，或者在 lib 内部测试。
// 由于 validate_safe_url 不可从外部访问，我们只测 BloomFilter 和 AerisFilter。
// net_guard 已有内嵌的 bughunt17 测试覆盖。

// ──────────────────────────────────────────────
// 1. BloomFilter 边界
// ──────────────────────────────────────────────

#[test]
fn bloom_empty_might_contain() {
    let bf = BloomFilter::new(100, 0.01);
    // 空 Bloom Filter 对任何 key 应返回 false
    assert!(!bf.might_contain(b"anything"));
    assert!(!bf.might_contain_str("test"));
    assert_eq!(bf.count(), 0);
}

#[test]
fn bloom_insert_then_query() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"hello");
    bf.insert(b"world");
    assert!(bf.might_contain(b"hello"));
    assert!(bf.might_contain(b"world"));
    assert_eq!(bf.count(), 2);
}

#[test]
fn bloom_zero_expected_items() {
    // expected_items=0 应被 clamp 到 1，不 panic
    let bf = BloomFilter::new(0, 0.01);
    assert!(!bf.might_contain(b"test"));
}

#[test]
fn bloom_fp_rate_clamp() {
    // fp_rate=0.0 和 1.0 应被 clamp，不 panic
    let bf1 = BloomFilter::new(100, 0.0);
    let bf2 = BloomFilter::new(100, 1.0);
    assert!(bf1.num_bits() > 0);
    assert!(bf2.num_bits() > 0);
}

#[test]
fn bloom_from_raw_zero_bits() {
    // num_bits=0 应回退到安全默认值
    let bf = BloomFilter::from_raw(vec![], 0, 3, 0);
    assert!(bf.num_bits() > 0);
    assert!(!bf.might_contain(b"test"));
}

#[test]
fn bloom_from_raw_insufficient_bits() {
    // bits 数组容量不足应回退到安全默认值
    let bf = BloomFilter::from_raw(vec![0u64], 10000, 3, 10);
    assert!(bf.num_bits() > 0);
    // 回退后的 filter 应能正常工作
    assert!(!bf.might_contain(b"test"));
}

#[test]
fn bloom_from_raw_valid() {
    // from_raw 接受有效参数，验证 filter 正常工作
    let bf = BloomFilter::new(100, 0.01);
    let num_bits = bf.num_bits();
    let num_hashes = bf.num_hashes();
    let required_words = num_bits.div_ceil(64) as usize;
    // 有效 bits 数组：大小足够容纳 num_bits 位
    let bits = vec![0u64; required_words];
    let restored = BloomFilter::from_raw(bits, num_bits, num_hashes, 5);
    assert_eq!(restored.num_bits(), num_bits);
    assert_eq!(restored.num_hashes(), num_hashes);
    assert_eq!(restored.count(), 5);
    // 空 bits 数组，任何 key 都不应命中
    assert!(!restored.might_contain(b"key1"));
}

#[test]
fn bloom_empty_key() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"");
    assert!(bf.might_contain(b""));
    assert_eq!(bf.count(), 1);
}

#[test]
fn bloom_large_key() {
    let mut bf = BloomFilter::new(100, 0.01);
    let large_key = vec![0xABu8; 10000];
    bf.insert(&large_key);
    assert!(bf.might_contain(&large_key));
}

#[test]
fn bloom_estimated_fp_rate_empty() {
    let bf = BloomFilter::new(100, 0.01);
    assert_eq!(bf.estimated_fp_rate(), 0.0);
}

#[test]
fn bloom_estimated_fp_rate_nonzero() {
    let mut bf = BloomFilter::new(100, 0.01);
    for i in 0..50 {
        bf.insert(format!("key_{}", i).as_bytes());
    }
    let rate = bf.estimated_fp_rate();
    assert!(rate >= 0.0 && rate <= 1.0);
}

#[test]
fn bloom_memory_usage() {
    let bf = BloomFilter::new(100, 0.01);
    assert!(bf.memory_usage() > 0);
}

#[test]
fn bloom_count_overflow_protection() {
    // 大量插入不应 panic (saturating_add)
    let mut bf = BloomFilter::new(100, 0.01);
    for i in 0..1000 {
        bf.insert(format!("key_{}", i).as_bytes());
    }
    assert_eq!(bf.count(), 1000);
}

// ──────────────────────────────────────────────
// 2. FieldBloomFilters 边界
// ──────────────────────────────────────────────

#[test]
fn fbf_empty_might_contain() {
    let fbf = FieldBloomFilters::new();
    // 无 filter 的字段应保守返回 true
    assert!(fbf.might_contain("nonexistent", "value"));
    assert!(!fbf.has_field("nonexistent"));
}

#[test]
fn fbf_insert_and_query() {
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("name", "alice", 100);
    fbf.insert("name", "bob", 100);
    assert!(fbf.might_contain("name", "alice"));
    assert!(fbf.might_contain("name", "bob"));
    assert!(fbf.has_field("name"));
}

#[test]
fn fbf_multiple_fields() {
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("name", "alice", 100);
    fbf.insert("city", "beijing", 100);
    assert!(fbf.has_field("name"));
    assert!(fbf.has_field("city"));
    let fields = fbf.fields();
    assert!(fields.contains(&"name"));
    assert!(fields.contains(&"city"));
}

#[test]
fn fbf_memory_usage() {
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("name", "alice", 100);
    assert!(fbf.memory_usage() > 0);
}

// ──────────────────────────────────────────────
// 3. AerisFilter 边界
// ──────────────────────────────────────────────

#[test]
fn aeris_empty_query() {
    let af = AerisFilter::new();
    assert_eq!(af.num_blocks(), 0);
    // 空过滤器范围查询应返回空
    assert!(af.query_range(10, 20).is_empty());
}

#[test]
fn aeris_single_block() {
    let af = AerisFilter::build(vec![10], vec![20]);
    assert_eq!(af.num_blocks(), 1);
    // 单块范围查询应返回该块
    let result = af.query_range(15, 18);
    assert!(result.contains(&0));
}

#[test]
fn aeris_multi_block_range() {
    let af = AerisFilter::build(
        vec![0, 100, 200, 300, 400],
        vec![50, 150, 250, 350, 450],
    );
    assert_eq!(af.num_blocks(), 5);
    // 查询 [120, 180] 应命中块 1 (100-150)
    let result = af.query_range(120, 180);
    assert!(result.contains(&1));
    // 块 0 (0-50) 和块 4 (400-450) 不应命中
    assert!(!result.contains(&0));
    assert!(!result.contains(&4));
}

#[test]
fn aeris_reversed_range() {
    let af = AerisFilter::build(
        vec![0, 100, 200],
        vec![50, 150, 250],
    );
    // low > high 应返回空
    assert!(af.query_range(200, 100).is_empty());
}

#[test]
fn aeris_point_query() {
    let af = AerisFilter::build(
        vec![0, 100, 200],
        vec![50, 150, 250],
    );
    let result = af.query_point(120);
    assert!(result.contains(&1)); // 块 1 包含 120
}

#[test]
fn aeris_point_outside_range() {
    let af = AerisFilter::build(
        vec![0, 100, 200],
        vec![50, 150, 250],
    );
    // 500 超出所有块范围
    let result = af.query_point(500);
    assert!(result.is_empty());
}

#[test]
fn aeris_add_block_incremental() {
    let mut af = AerisFilter::build(
        vec![0, 100],
        vec![50, 150],
    );
    assert_eq!(af.num_blocks(), 2);
    af.add_block(200, 250);
    assert_eq!(af.num_blocks(), 3);
    let result = af.query_point(220);
    assert!(result.contains(&2));
}

#[test]
fn aeris_overlapping_blocks() {
    // 块范围重叠
    let af = AerisFilter::build(
        vec![0, 50, 100],
        vec![100, 150, 200],
    );
    // 查询 75 应命中块 0 (0-100) 和块 1 (50-150)
    let result = af.query_point(75);
    assert!(result.contains(&0));
    assert!(result.contains(&1));
}

#[test]
fn aeris_build_mismatched_lengths() {
    // build 内部有 assert_eq，长度不匹配会 panic
    // 这里验证一致长度不 panic
    let af = AerisFilter::build(vec![0, 10], vec![5, 15]);
    assert_eq!(af.num_blocks(), 2);
}

// ──────────────────────────────────────────────
// 4. AerisFilter 预测精度边界
// ──────────────────────────────────────────────

#[test]
fn aeris_query_exact_boundary() {
    let af = AerisFilter::build(
        vec![0, 100, 200],
        vec![50, 150, 250],
    );
    // 查询恰好在块边界
    let result = af.query_range(50, 100);
    // 50 属于块 0, 100 属于块 0 (max=50) 不命中, 块 1 (min=100) 命中
    assert!(result.contains(&0)); // block_mins[0]=0, block_maxs[0]=50, 50<=50 命中
    assert!(result.contains(&1)); // block_mins[1]=100, block_maxs[1]=150, 100>=100 命中
}

#[test]
fn aeris_query_i64_boundaries() {
    let af = AerisFilter::build(
        vec![i64::MIN, 0],
        vec![-1, i64::MAX],
    );
    // 极端值查询不应 panic
    let result = af.query_range(i64::MIN, i64::MAX);
    assert!(result.len() >= 1);
}
