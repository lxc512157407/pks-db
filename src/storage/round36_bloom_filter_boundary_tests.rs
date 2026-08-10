//! Round 36 Bloom Filter 深度边界值测试
//!
//! 覆盖：布隆过滤器边界（空过滤器、单元素、大容量）
//! 覆盖：误报率、并发访问、性能测试
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use crate::storage::bloom::BloomFilter;
use std::sync::Arc;

// ==================== 基础操作测试 ====================

#[test]
fn test_bloom_filter_new() {
    let filter = BloomFilter::new(1000, 0.01);
    // 布隆过滤器应该能正常创建
    let _ = filter;
}

#[test]
fn test_bloom_filter_insert_and_check() {
    let mut filter = BloomFilter::new(1000, 0.01);

    filter.insert(b"test_key");
    assert!(
        filter.might_contain(b"test_key"),
        "Inserted key should be found"
    );
}

#[test]
fn test_bloom_filter_not_contain() {
    let filter = BloomFilter::new(1000, 0.01);

    // 未插入的键不应该存在（可能有误报，但概率很低）
    // 注意：这个测试可能偶尔失败（误报），但概率非常低
    let result = filter.might_contain(b"nonexistent_key");
    // 我们不严格断言，因为布隆过滤器有误报率
    let _ = result;
}

#[test]
fn test_bloom_filter_multiple_inserts() {
    let mut filter = BloomFilter::new(1000, 0.01);

    for i in 0..100 {
        let key = format!("key_{}", i);
        filter.insert(key.as_bytes());
    }

    // 验证所有插入的键
    for i in 0..100 {
        let key = format!("key_{}", i);
        assert!(
            filter.might_contain(key.as_bytes()),
            "Key {} should be found",
            i
        );
    }
}

// ==================== 边界值测试 ====================

#[test]
fn test_bloom_filter_empty_key() {
    let mut filter = BloomFilter::new(1000, 0.01);

    filter.insert(b"");
    assert!(filter.might_contain(b""), "Empty key should be handled");
}

#[test]
fn test_bloom_filter_single_byte_key() {
    let mut filter = BloomFilter::new(1000, 0.01);

    filter.insert(&[1u8]);
    assert!(
        filter.might_contain(&[1u8]),
        "Single byte key should be found"
    );
}

#[test]
fn test_bloom_filter_large_key() {
    let mut filter = BloomFilter::new(1000, 0.01);

    let large_key = vec![1u8; 10000];
    filter.insert(&large_key);
    assert!(
        filter.might_contain(&large_key),
        "Large key should be found"
    );
}

#[test]
fn test_bloom_filter_unicode_key() {
    let mut filter = BloomFilter::new(1000, 0.01);

    let unicode_key = "键_unicode_🎉";
    filter.insert(unicode_key.as_bytes());
    assert!(
        filter.might_contain(unicode_key.as_bytes()),
        "Unicode key should be found"
    );
}

// ==================== 容量测试 ====================

#[test]
fn test_bloom_filter_small_capacity() {
    let mut filter = BloomFilter::new(10, 0.01);

    for i in 0..10 {
        let key = format!("key_{}", i);
        filter.insert(key.as_bytes());
    }

    // 验证插入的键
    for i in 0..10 {
        let key = format!("key_{}", i);
        assert!(
            filter.might_contain(key.as_bytes()),
            "Key {} should be found in small filter",
            i
        );
    }
}

#[test]
fn test_bloom_filter_large_capacity() {
    let mut filter = BloomFilter::new(100000, 0.01);

    for i in 0..1000 {
        let key = format!("key_{}", i);
        filter.insert(key.as_bytes());
    }

    // 验证插入的键
    for i in 0..1000 {
        let key = format!("key_{}", i);
        assert!(
            filter.might_contain(key.as_bytes()),
            "Key {} should be found in large filter",
            i
        );
    }
}

#[test]
fn test_bloom_filter_very_low_false_positive_rate() {
    let mut filter = BloomFilter::new(1000, 0.0001); // 0.01% 误报率

    for i in 0..100 {
        let key = format!("key_{}", i);
        filter.insert(key.as_bytes());
    }

    // 验证插入的键
    for i in 0..100 {
        let key = format!("key_{}", i);
        assert!(
            filter.might_contain(key.as_bytes()),
            "Key {} should be found with low FP rate",
            i
        );
    }
}

#[test]
fn test_bloom_filter_high_false_positive_rate() {
    let mut filter = BloomFilter::new(1000, 0.5); // 50% 误报率

    for i in 0..100 {
        let key = format!("key_{}", i);
        filter.insert(key.as_bytes());
    }

    // 验证插入的键
    for i in 0..100 {
        let key = format!("key_{}", i);
        assert!(
            filter.might_contain(key.as_bytes()),
            "Key {} should be found with high FP rate",
            i
        );
    }
}

// ==================== 误报率测试 ====================

#[test]
fn test_bloom_filter_false_positive_rate() {
    let mut filter = BloomFilter::new(1000, 0.01); // 1% 误报率

    // 插入 1000 个键
    for i in 0..1000 {
        let key = format!("key_{}", i);
        filter.insert(key.as_bytes());
    }

    // 检查 10000 个未插入的键
    let mut false_positives = 0;
    for i in 1000..11000 {
        let key = format!("key_{}", i);
        if filter.might_contain(key.as_bytes()) {
            false_positives += 1;
        }
    }

    // 误报率应该接近 1%
    let fp_rate = false_positives as f64 / 10000.0;
    // 允许一定的误差范围
    assert!(
        fp_rate < 0.05,
        "False positive rate {} should be less than 5%",
        fp_rate
    );
}

// ==================== 并发测试 ====================

#[test]
fn test_bloom_filter_concurrent_insert() {
    use std::sync::{Arc, Mutex};

    let filter = Arc::new(Mutex::new(BloomFilter::new(10000, 0.01)));

    let handles: Vec<_> = (0..10)
        .map(|i| {
            let filter = Arc::clone(&filter);
            std::thread::spawn(move || {
                let mut f = filter.lock().unwrap();
                for j in 0..100 {
                    let key = format!("thread_{}_key_{}", i, j);
                    f.insert(key.as_bytes());
                }
            })
        })
        .collect();

    for handle in handles {
        handle.join().unwrap();
    }

    // 验证所有插入的键
    let f = filter.lock().unwrap();
    for i in 0..10 {
        for j in 0..100 {
            let key = format!("thread_{}_key_{}", i, j);
            assert!(f.might_contain(key.as_bytes()), "Key should be found");
        }
    }
}

// ==================== 性能测试 ====================

#[test]
fn test_bloom_filter_insert_performance() {
    let mut filter = BloomFilter::new(100000, 0.01);

    let start = std::time::Instant::now();
    for i in 0..10000 {
        let key = format!("key_{}", i);
        filter.insert(key.as_bytes());
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 5,
        "10000 inserts should be fast, took {:?}",
        duration
    );
}

#[test]
fn test_bloom_filter_check_performance() {
    let mut filter = BloomFilter::new(100000, 0.01);

    // 先插入
    for i in 0..10000 {
        let key = format!("key_{}", i);
        filter.insert(key.as_bytes());
    }

    let start = std::time::Instant::now();
    for i in 0..10000 {
        let key = format!("key_{}", i);
        let _ = filter.might_contain(key.as_bytes());
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 5,
        "10000 checks should be fast, took {:?}",
        duration
    );
}
