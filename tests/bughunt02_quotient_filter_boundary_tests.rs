//! QuotientFilter 边界/异常驱动测试 — ROUND-BugHunt-02
//!
//! 目标：验证 QuotientFilter 零假阴性不变量、扩容正确性、删除正确性、去重。
//! QuotientFilter 字段为 pub(crate)，全部通过 public API 测试。

use pks_db::storage::quotient_filter::QuotientFilter;

// ────────────────────── 零假阴性不变量 ──────────────────────

/// 空 filter 查询任何元素都返回 false
#[test]
fn empty_filter_contains_returns_false() {
    let qf = QuotientFilter::new(8, 8);
    assert!(!qf.contains(b"hello"));
    assert!(!qf.contains(b""));
    assert!(!qf.contains(b"any data"));
}

/// 插入后 contains 必须返回 true（零假阴性核心不变量）
#[test]
fn insert_then_contains_returns_true() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"hello");
    qf.insert(b"world");
    qf.insert(b"test");

    assert!(qf.contains(b"hello"), "零假阴性：已插入元素必须可查");
    assert!(qf.contains(b"world"));
    assert!(qf.contains(b"test"));
}

/// 大规模零假阴性验证：插入 N 个元素后全部可查
#[test]
fn large_scale_no_false_negatives() {
    let mut qf = QuotientFilter::with_capacity(100);
    let n = 200;
    for i in 0..n {
        qf.insert(format!("key_{:04}", i).as_bytes());
    }
    assert_eq!(qf.count(), n, "插入 {} 个元素后 count 应等于 {}", n, n);

    for i in 0..n {
        let key = format!("key_{:04}", i);
        assert!(
            qf.contains(key.as_bytes()),
            "零假阴性违反：key_{} 未找到",
            i
        );
    }
}

/// 未插入的元素不应被 contains 误报（关注高负载下的假阳性率）
#[test]
fn not_inserted_elements_absent_at_low_load() {
    let mut qf = QuotientFilter::new(10, 16); // 1024 slots, 16-bit remainder
    for i in 0..50 {
        qf.insert(format!("inserted_{:04}", i).as_bytes());
    }
    // 未插入的元素在低负载 + 高余数位下，假阳性概率极低
    for i in 0..50 {
        let key = format!("not_inserted_{:04}", i);
        assert!(
            !qf.contains(key.as_bytes()),
            "低负载下假阳性：未插入的 {} 被误报存在",
            key
        );
    }
}

// ────────────────────── 去重 ──────────────────────

/// 相同数据插入两次，count 只增一次
#[test]
fn duplicate_insert_does_not_increment_count() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"dup");
    assert_eq!(qf.count(), 1);
    qf.insert(b"dup");
    assert_eq!(qf.count(), 1, "重复插入不应增加 count");
    assert!(qf.contains(b"dup"));
}

/// 大规模去重验证
#[test]
fn large_scale_dedup() {
    let mut qf = QuotientFilter::with_capacity(100);
    for _ in 0..10 {
        for i in 0..50 {
            qf.insert(format!("key_{:03}", i).as_bytes());
        }
    }
    assert_eq!(qf.count(), 50, "50个唯一键插入10次，count 应为50");
}

// ────────────────────── 删除 ──────────────────────

/// 删除已存在元素后 contains 返回 false
#[test]
fn delete_makes_element_absent() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"target");
    qf.insert(b"other1");
    qf.insert(b"other2");

    assert!(qf.delete(b"target"), "删除已存在元素应返回 true");
    assert!(!qf.contains(b"target"), "删除后不应再包含该元素");
    assert!(qf.contains(b"other1"), "其他元素不受影响");
    assert!(qf.contains(b"other2"));
    assert_eq!(qf.count(), 2);
}

/// 删除不存在的元素返回 false
#[test]
fn delete_nonexistent_returns_false() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"exists");

    assert!(!qf.delete(b"not_exists"), "删除不存在的元素应返回 false");
    assert!(qf.contains(b"exists"), "删除不存在元素不影响其他元素");
    assert_eq!(qf.count(), 1);
}

/// 删除空 filter 的元素返回 false
#[test]
fn delete_from_empty_filter_returns_false() {
    let mut qf = QuotientFilter::new(8, 8);
    assert!(!qf.delete(b"anything"));
}

/// 删除所有元素后 filter 恢复空状态
#[test]
fn delete_all_elements_restores_empty_state() {
    let mut qf = QuotientFilter::new(8, 8);
    for i in 0..20 {
        qf.insert(format!("item_{:02}", i).as_bytes());
    }
    assert_eq!(qf.count(), 20);

    for i in 0..20 {
        let key = format!("item_{:02}", i);
        assert!(qf.delete(key.as_bytes()), "删除 item_{} 应成功", i);
    }
    assert_eq!(qf.count(), 0, "删除所有元素后 count 应为 0");

    for i in 0..20 {
        let key = format!("item_{:02}", i);
        assert!(!qf.contains(key.as_bytes()), "删除后不应包含 item_{}", i);
    }
}

/// 删除后重新插入——元素可查
#[test]
fn reinsert_after_delete() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"recycle");
    assert!(qf.delete(b"recycle"));
    assert!(!qf.contains(b"recycle"));

    qf.insert(b"recycle");
    assert!(qf.contains(b"recycle"), "删除后重新插入应可查");
    assert_eq!(qf.count(), 1);
}

/// 交替插入删除后零假阴性
#[test]
fn interleaved_insert_delete_no_false_negatives() {
    // 使用 16 位余数降低假阳性率（1/65536），避免干扰断言
    let mut qf = QuotientFilter::new(10, 16);

    // 插入 0-99
    for i in 0..100 {
        qf.insert(format!("k{:03}", i).as_bytes());
    }
    // 删除偶数
    for i in (0..100).step_by(2) {
        qf.delete(format!("k{:03}", i).as_bytes());
    }
    // 奇数必须可查
    for i in (1..100).step_by(2) {
        assert!(
            qf.contains(format!("k{:03}", i).as_bytes()),
            "交替删除后零假阴性：k{} 应存在",
            i
        );
    }
    // 偶数不应可查（低假阳性率下）
    for i in (0..100).step_by(2) {
        let key = format!("k{:03}", i);
        assert!(
            !qf.contains(key.as_bytes()),
            "已删除的 k{} 被误报存在",
            i
        );
    }
}

// ────────────────────── 扩容 ──────────────────────

/// 超过 90% 负载时自动扩容，元素保持可查
#[test]
fn expansion_preserves_elements() {
    let mut qf = QuotientFilter::with_capacity(16);
    let initial_capacity = qf.capacity();
    let n = 50; // 远超初始容量

    for i in 0..n {
        qf.insert(format!("expand_{:04}", i).as_bytes());
    }
    assert!(qf.capacity() > initial_capacity, "应已扩容");
    assert_eq!(qf.count(), n);

    // 扩容后所有元素可查
    for i in 0..n {
        assert!(
            qf.contains(format!("expand_{:04}", i).as_bytes()),
            "扩容后零假阴性：expand_{} 丢失",
            i
        );
    }
}

/// 扩容后负载因子下降
#[test]
fn expansion_reduces_load_factor() {
    let mut qf = QuotientFilter::with_capacity(16);
    for i in 0..30 {
        qf.insert(format!("lf_{:04}", i).as_bytes());
    }
    let lf = qf.load_factor();
    assert!(
        lf < 0.91,
        "扩容后负载因子应 < 90%，实际 {:.1}%",
        lf * 100.0
    );
}

// ────────────────────── 空数据/边界输入 ──────────────────────

/// 插入空字节切片
#[test]
fn insert_empty_slice() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"");
    assert!(qf.contains(b""), "空字节切片插入后应可查");
    assert_eq!(qf.count(), 1);
}

/// 插入单字节
#[test]
fn insert_single_byte() {
    let mut qf = QuotientFilter::new(8, 8);
    for b in 0u8..=255 {
        qf.insert(&[b]);
    }
    for b in 0u8..=255 {
        assert!(qf.contains(&[b]), "单字节 {} 应可查", b);
    }
}

/// with_capacity(0) 不 panic
#[test]
fn with_capacity_zero_no_panic() {
    let qf = QuotientFilter::with_capacity(0);
    assert!(qf.capacity() > 0);
    assert_eq!(qf.count(), 0);
    assert!(!qf.contains(b"anything"));
}

/// with_capacity(1) 不 panic
#[test]
fn with_capacity_one_no_panic() {
    let qf = QuotientFilter::with_capacity(1);
    assert!(qf.capacity() > 0);
}

// ────────────────────── 统计方法 ──────────────────────

/// load_factor 正确计算
#[test]
fn load_factor_calculation() {
    let mut qf = QuotientFilter::new(8, 8); // 256 slots
    assert!((qf.load_factor() - 0.0).abs() < 1e-9);

    qf.insert(b"a");
    qf.insert(b"b");
    let expected = 2.0 / 256.0;
    assert!(
        (qf.load_factor() - expected).abs() < 1e-9,
        "load_factor 应为 {:.6}，实际 {:.6}",
        expected,
        qf.load_factor()
    );
}

/// false_positive_rate 为 0 当 count 为 0
#[test]
fn false_positive_rate_zero_when_empty() {
    let qf = QuotientFilter::new(8, 8);
    assert!((qf.false_positive_rate() - 0.0).abs() < 1e-9);
}

/// count 和 capacity 一致
#[test]
fn count_and_capacity_consistency() {
    let mut qf = QuotientFilter::new(8, 8);
    let cap = qf.capacity();
    for i in 0..10 {
        qf.insert(format!("c_{:02}", i).as_bytes());
    }
    assert_eq!(qf.count(), 10);
    assert!(qf.capacity() >= cap, "capacity 不应缩小");
}

/// 大规模哈希冲突场景——不同数据产生不同哈希时无假阴性
#[test]
fn hash_collision_scenario_no_false_negatives() {
    let mut qf = QuotientFilter::new(8, 8);
    // 使用会产生不同哈希的变长数据
    let keys: Vec<Vec<u8>> = (0..100).map(|i| format!("collision_test_{:08}", i).into_bytes()).collect();
    for k in &keys {
        qf.insert(k);
    }
    for k in &keys {
        assert!(qf.contains(k), "哈希冲突场景零假阴性");
    }
    assert_eq!(qf.count(), keys.len());
}
