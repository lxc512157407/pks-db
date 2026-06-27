//! Quotient Filter 覆盖率测试
//!
//! 覆盖 src/storage/quotient_filter.rs（373 行）全部公开 API。

use pks_db::storage::quotient_filter::QuotientFilter;

// ═══════════════════════════════════════════════════════════════════
// 构造测试
// ═══════════════════════════════════════════════════════════════════

/// new 创建正确容量的 filter
#[test]
fn quotient_filter_new_creates_correct_capacity() {
    let qf = QuotientFilter::new(8, 8);
    assert_eq!(qf.capacity(), 256); // 2^8
    assert_eq!(qf.count(), 0);
    assert!((qf.load_factor() - 0.0).abs() < f64::EPSILON);
    assert!((qf.false_positive_rate() - 0.0).abs() < f64::EPSILON);
}

/// new 不同 quotient_bits
#[test]
fn quotient_filter_new_various_quotient_bits() {
    for bits in [4, 6, 10, 12] {
        let qf = QuotientFilter::new(bits, 8);
        assert_eq!(qf.capacity(), 1usize << bits);
        assert_eq!(qf.count(), 0);
    }
}

/// with_capacity(0) 使用默认 8 bit（clamp 4..=24）
#[test]
fn quotient_filter_with_capacity_zero_defaults_to_8() {
    let qf = QuotientFilter::with_capacity(0);
    assert_eq!(qf.capacity(), 256); // 2^8
    assert_eq!(qf.count(), 0);
}

/// with_capacity(1) → ceil(log2(1)) + 1 = 1，clamp 到 4 → 2^4=16
#[test]
fn quotient_filter_with_capacity_one() {
    let qf = QuotientFilter::with_capacity(1);
    assert_eq!(qf.capacity(), 16);
}

/// with_capacity(100) → ceil(log2(100)) = 7，+1 = 8 → 2^8=256
#[test]
fn quotient_filter_with_capacity_100() {
    let qf = QuotientFilter::with_capacity(100);
    assert_eq!(qf.capacity(), 256);
}

/// with_capacity 大值 clamp 到 24 → 2^24
#[test]
fn quotient_filter_with_capacity_large_clamped() {
    let qf = QuotientFilter::with_capacity(100_000_000);
    assert_eq!(qf.capacity(), 1usize << 24);
}

// ═══════════════════════════════════════════════════════════════════
// insert / contains 基础测试
// ═══════════════════════════════════════════════════════════════════

/// insert 后 contains 返回 true
#[test]
fn quotient_filter_insert_then_contains() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"hello");
    assert!(qf.contains(b"hello"));
    assert_eq!(qf.count(), 1);
}

/// contains 对未插入数据返回 false
#[test]
fn quotient_filter_contains_not_inserted() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"hello");
    assert!(!qf.contains(b"world"));
}

/// 空 filter contains 返回 false
#[test]
fn quotient_filter_empty_contains_always_false() {
    let qf = QuotientFilter::new(8, 8);
    assert!(!qf.contains(b"anything"));
    assert!(!qf.contains(b""));
}

/// 插入多个元素
#[test]
fn quotient_filter_insert_multiple_elements() {
    let mut qf = QuotientFilter::new(8, 8);
    for i in 0..50 {
        let key = format!("key-{}", i);
        qf.insert(key.as_bytes());
    }
    assert_eq!(qf.count(), 50);
    for i in 0..50 {
        let key = format!("key-{}", i);
        assert!(qf.contains(key.as_bytes()), "key-{} 应存在", i);
    }
}

/// 插入相同元素去重（count 不增）
#[test]
fn quotient_filter_insert_duplicate_does_not_increase_count() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"dup");
    qf.insert(b"dup");
    qf.insert(b"dup");
    assert_eq!(qf.count(), 1);
    assert!(qf.contains(b"dup"));
}

/// 插入空数据
#[test]
fn quotient_filter_insert_empty_data() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"");
    assert!(qf.contains(b""));
    assert_eq!(qf.count(), 1);
}

// ═══════════════════════════════════════════════════════════════════
// 容量指标测试
// ═══════════════════════════════════════════════════════════════════

/// load_factor 反映填充比例
#[test]
fn quotient_filter_load_factor_increases_with_inserts() {
    let mut qf = QuotientFilter::new(10, 8);
    assert!((qf.load_factor() - 0.0).abs() < f64::EPSILON);

    for i in 0..100 {
        qf.insert(format!("k{}", i).as_bytes());
    }
    let expected_lf = 100.0 / qf.capacity() as f64;
    assert!((qf.load_factor() - expected_lf).abs() < 0.01);
}

/// capacity 返回槽位总数
#[test]
fn quotient_filter_capacity_matches_constructor() {
    let qf = QuotientFilter::new(7, 8);
    assert_eq!(qf.capacity(), 128);
    let qf2 = QuotientFilter::new(9, 8);
    assert_eq!(qf2.capacity(), 512);
}

/// count 精确追踪元素数
#[test]
fn quotient_filter_count_tracks_unique_elements() {
    let mut qf = QuotientFilter::new(8, 8);
    assert_eq!(qf.count(), 0);
    qf.insert(b"a");
    assert_eq!(qf.count(), 1);
    qf.insert(b"b");
    assert_eq!(qf.count(), 2);
    qf.insert(b"a"); // 重复
    assert_eq!(qf.count(), 2);
}

// ═══════════════════════════════════════════════════════════════════
// 假阳性率测试
// ═══════════════════════════════════════════════════════════════════

/// 空 filter FPR = 0
#[test]
fn quotient_filter_fpr_empty_is_zero() {
    let qf = QuotientFilter::new(8, 8);
    assert!((qf.false_positive_rate() - 0.0).abs() < f64::EPSILON);
}

/// 有元素后 FPR 大于 0
#[test]
fn quotient_filter_fpr_positive_after_inserts() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"a");
    let fpr = qf.false_positive_rate();
    assert!(fpr > 0.0, "插入后 FPR 应 > 0");
    assert!(fpr < 1.0, "FPR 应 < 1");
}

/// FPR 受 remainder_bits 影响：更高 bits 更低 FPR
#[test]
fn quotient_filter_fpr_lower_with_more_remainder_bits() {
    let mut qf8 = QuotientFilter::new(8, 8);
    let mut qf16 = QuotientFilter::new(8, 16);

    // 填充到相同负载
    for i in 0..50 {
        let k = format!("k{}", i);
        qf8.insert(k.as_bytes());
        qf16.insert(k.as_bytes());
    }

    assert!(
        qf16.false_positive_rate() < qf8.false_positive_rate(),
        "更多 remainder bits 应产生更低的 FPR"
    );
}

// ═══════════════════════════════════════════════════════════════════
// 扩容测试
// ═══════════════════════════════════════════════════════════════════

/// 达到 90% 负载自动扩容
#[test]
fn quotient_filter_auto_expands_at_90_percent() {
    let mut qf = QuotientFilter::new(8, 8);
    let initial_cap = qf.capacity(); // 256

    // 插入到刚好 230 个（< 90% of 256 = 230.4）
    // 230 去重元素后 count=230, load=230/256 ≈ 0.898 < 0.9 不扩容
    for i in 0..230 {
        qf.insert(format!("k{}", i).as_bytes());
    }
    assert_eq!(qf.capacity(), initial_cap, "负载 < 90% 不应扩容");

    // 第 231 个触发扩容
    qf.insert(b"trigger");
    assert!(qf.capacity() > initial_cap, "达到 90% 负载应自动扩容");
    // 扩容后原有数据仍可查询
    for i in 0..230 {
        assert!(
            qf.contains(format!("k{}", i).as_bytes()),
            "扩容后 key-{} 应仍可查",
            i
        );
    }
    assert!(qf.contains(b"trigger"));
}

/// 扩容后数据完整性
#[test]
fn quotient_filter_expansion_preserves_data() {
    let mut qf = QuotientFilter::new(6, 8); // 64 槽，约 57 个触发扩容
    let data: Vec<Vec<u8>> = (0..60)
        .map(|i| format!("item-{:03}", i).into_bytes())
        .collect();

    for d in &data {
        qf.insert(d);
    }

    // 扩容应已发生
    assert!(qf.capacity() > 64);

    // 全部数据可查
    for d in &data {
        assert!(qf.contains(d), "扩容后数据应完整");
    }
}

// ═══════════════════════════════════════════════════════════════════
// 删除测试
// ═══════════════════════════════════════════════════════════════════

/// delete 移除已插入元素
#[test]
fn quotient_filter_delete_removes_element() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"target");
    assert!(qf.contains(b"target"));

    let result = qf.delete(b"target");
    assert!(result, "delete 应返回 true");
    assert!(!qf.contains(b"target"), "删除后 contains 应返回 false");
    assert_eq!(qf.count(), 0);
}

/// delete 未插入元素返回 false
#[test]
fn quotient_filter_delete_nonexistent_returns_false() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"a");
    assert!(!qf.delete(b"nonexistent"));
    assert_eq!(qf.count(), 1);
    assert!(qf.contains(b"a"));
}

/// delete 空 filter 返回 false
#[test]
fn quotient_filter_delete_empty_returns_false() {
    let mut qf = QuotientFilter::new(8, 8);
    assert!(!qf.delete(b"anything"));
}

/// 删除后其他元素不受影响
#[test]
fn quotient_filter_delete_preserves_other_elements() {
    let mut qf = QuotientFilter::new(8, 8);
    for i in 0..20 {
        qf.insert(format!("k{}", i).as_bytes());
    }
    qf.delete(b"k5");
    assert!(!qf.contains(b"k5"));
    assert_eq!(qf.count(), 19);
    for i in 0..20 {
        if i != 5 {
            assert!(qf.contains(format!("k{}", i).as_bytes()));
        }
    }
}

/// delete 后可重新插入
#[test]
fn quotient_filter_delete_then_reinsert() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"x");
    qf.delete(b"x");
    qf.insert(b"x");
    assert!(qf.contains(b"x"));
    assert_eq!(qf.count(), 1);
}

/// delete 后重建状态正确（load_factor 更新）
#[test]
fn quotient_filter_delete_updates_load_factor() {
    let mut qf = QuotientFilter::new(8, 8);
    for i in 0..10 {
        qf.insert(format!("k{}", i).as_bytes());
    }
    let lf_before = qf.load_factor();
    qf.delete(b"k0");
    assert!(qf.load_factor() < lf_before, "删除后 load_factor 应降低");
}

// ═══════════════════════════════════════════════════════════════════
// 边界与综合测试
// ═══════════════════════════════════════════════════════════════════

/// 二进制数据支持
#[test]
fn quotient_filter_supports_binary_data() {
    let mut qf = QuotientFilter::new(8, 8);
    let binary: [u8; 4] = [0x00, 0xFF, 0xAB, 0x12];
    qf.insert(&binary);
    assert!(qf.contains(&binary));
    assert!(!qf.contains(&[0x00, 0xFF, 0xAB, 0x13]));
}

/// 插入超过默认容量的大量元素（多次扩容）
#[test]
fn quotient_filter_massive_insert_with_multiple_expansions() {
    let mut qf = QuotientFilter::new(4, 8); // 16 槽，很快扩容
    for i in 0..2000 {
        qf.insert(format!("massive-{}", i).as_bytes());
    }
    assert_eq!(qf.count(), 2000);
    // 随机抽查
    assert!(qf.contains(b"massive-0"));
    assert!(qf.contains(b"massive-999"));
    assert!(qf.contains(b"massive-1999"));
    assert!(!qf.contains(b"not-there"));
}

/// contains 对空数据
#[test]
fn quotient_filter_contains_empty_data() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"");
    assert!(qf.contains(b""));
    assert!(!qf.contains(b"x"));
}

/// with_capacity 边界：刚好需要扩容的值
#[test]
fn quotient_filter_with_capacity_exact_power_of_two() {
    let qf = QuotientFilter::with_capacity(128);
    // ceil(log2(128)) = 7, +1 = 8, clamped 不变
    assert_eq!(qf.capacity(), 256);
}

/// with_capacity 钳位下限
#[test]
fn quotient_filter_with_capacity_zero_clamped() {
    let qf = QuotientFilter::with_capacity(0);
    // quotient_bits = max(ceil(log2(0))=0 +1=1, 4) = 4  → 16
    // Wait: expected_items=0 → quotient_bits = (0.log2().ceil() + 1).clamp(4,24)
    // log2(0) is problematic... let me re-read: if expected_items == 0 { 8 }
    // So quotient_bits = 8 → 2^8 = 256
    assert_eq!(qf.capacity(), 256);
}

/// 连续 insert/delete 循环
#[test]
fn quotient_filter_insert_delete_cycle() {
    let mut qf = QuotientFilter::new(8, 8);
    for cycle in 0..5 {
        qf.insert(b"cycled");
        assert!(qf.contains(b"cycled"), "cycle {} insert", cycle);
        qf.delete(b"cycled");
        assert!(!qf.contains(b"cycled"), "cycle {} delete", cycle);
        assert_eq!(qf.count(), 0, "cycle {} count", cycle);
    }
}

/// 同余数碰撞不触发假阳性（contains 精确匹配 remainder）
#[test]
fn quotient_filter_no_false_positive_within_remainder_bits() {
    let mut qf = QuotientFilter::new(8, 16); // 16 bit remainder for low collision
    let items: Vec<Vec<u8>> = (0..100)
        .map(|i| format!("item-{}", i).into_bytes())
        .collect();
    for item in &items {
        qf.insert(item);
    }
    // 未插入的数据应返回 false（高余数位下 FPR 极低）
    let mut fp_count = 0;
    for i in 100..500 {
        if qf.contains(format!("item-{}", i).as_bytes()) {
            fp_count += 1;
        }
    }
    let fpr = fp_count as f64 / 400.0;
    assert!(
        fpr < 0.05,
        "16 bit remainder 下 FPR 应 < 5%，实际 {:.4}",
        fpr
    );
}

// QuotientFilter 未实现 Debug，跳过格式测试
