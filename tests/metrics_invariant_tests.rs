//! src/metrics.rs Proptest 不变量测试
//!
//! 不变量：
//! - record_query 总是递增 query_count 恰好 1
//! - error_count 仅在 success=false 时递增
//! - total_latency_us 恰好累加传入的 latency_us
//! - avg_latency_us 永不 panic（query_count=0 返回 0）
//! - snapshot 连续调用（无并发修改时）结果一致
use pks_db::metrics::{MetricsSnapshot, PksMetrics};
use proptest::prelude::*;

// ============================================================================
// 不变量 1: record_query 恰好递增 query_count 1
// ============================================================================

proptest! {
    /// 无论 success 和 latency 取何值，record_query 后 query_count 恰好 +1
    #[test]
    fn prop_record_query_increments_count_exactly_one(
        success in any::<bool>(),
        latency in 0u64..u64::MAX
    ) {
        // Arrange
        let metrics = PksMetrics::new();
        let before = metrics.snapshot();

        // Act
        metrics.record_query(success, latency);

        // Assert — 不变量：query_count 恰好 +1
        let after = metrics.snapshot();
        prop_assert_eq!(
            after.query_count,
            before.query_count + 1,
            "record_query 应使 query_count 恰好 +1"
        );
    }
}

// ============================================================================
// 不变量 2: error_count 仅在 success=false 时递增
// ============================================================================

proptest! {
    /// success=true 时 error_count 不变
    #[test]
    fn prop_success_does_not_increment_error(latency in 0u64..u64::MAX) {
        // Arrange
        let metrics = PksMetrics::new();

        // Act
        metrics.record_query(true, latency);

        // Assert — 不变量：success=true 时 error_count 保持 0
        let snap = metrics.snapshot();
        prop_assert_eq!(snap.error_count, 0, "success=true 不应递增 error_count");
    }

    /// success=false 时 error_count 恰好 +1
    #[test]
    fn prop_failure_increments_error_exactly_one(latency in 0u64..u64::MAX) {
        // Arrange
        let metrics = PksMetrics::new();

        // Act
        metrics.record_query(false, latency);

        // Assert — 不变量：success=false 时 error_count = 1
        let snap = metrics.snapshot();
        prop_assert_eq!(snap.error_count, 1, "success=false 应使 error_count=1");
    }
}

// ============================================================================
// 不变量 3: total_latency_us 恰好累加
// ============================================================================

proptest! {
    /// record_query 后 total_latency_us 恰好增加传入的 latency_us 值
    #[test]
    fn prop_total_latency_accumulates_exactly(
        latency1 in 0u64..1_000_000,
        latency2 in 0u64..1_000_000
    ) {
        // Arrange
        let metrics = PksMetrics::new();

        // Act
        metrics.record_query(true, latency1);
        metrics.record_query(false, latency2);

        // Assert — 不变量：total = latency1 + latency2（无丢失）
        let snap = metrics.snapshot();
        prop_assert_eq!(
            snap.total_latency_us,
            latency1.saturating_add(latency2),
            "total_latency 应精确等于两次延迟之和"
        );
    }
}

// ============================================================================
// 不变量 4: avg_latency_us 永不 panic
// ============================================================================

proptest! {
    /// avg_latency_us 在任何合法 MetricsSnapshot 上都不应 panic
    #[test]
    fn prop_avg_latency_never_panics(
        query_count in 0u64..1_000_000,
        total_latency_us in 0u64..1_000_000_000
    ) {
        // Arrange
        let snap = MetricsSnapshot {
            query_count,
            error_count: 0,
            total_latency_us,
        
        replication_lag: Vec::new(),};

        // Act — 不应 panic
        let avg = snap.avg_latency_us();

        // Assert — 不变量：query_count=0 时返回 0；否则 <= total_latency_us
        if query_count == 0 {
            prop_assert_eq!(avg, 0, "query_count=0 时 avg 必须 0");
        } else {
            prop_assert!(
                avg <= total_latency_us,
                "avg ({}) 不应超过 total ({})",
                avg,
                total_latency_us
            );
        }
    }
}

// ============================================================================
// 不变量 5: snapshot 一致性（无并发修改）
// ============================================================================

proptest! {
    /// 无并发修改时，连续两次 snapshot 应返回相同结果
    #[test]
    fn prop_snapshot_idempotent_without_concurrent_modification(
        n in 1u32..100,
        latency in 0u64..10_000
    ) {
        // Arrange
        let metrics = PksMetrics::new();
        for _ in 0..n {
            metrics.record_query(true, latency);
        }

        // Act
        let snap1 = metrics.snapshot();
        let snap2 = metrics.snapshot();

        // Assert — 不变量：无并发修改时 snapshot 稳定
        prop_assert_eq!(snap1.query_count, n as u64);
        prop_assert_eq!(snap1, snap2, "连续 snapshot 应一致");
    }
}

// ============================================================================
// 不变量 6: 批量 record_query 的聚合一致性
// ============================================================================

proptest! {
    /// N 次成功 + M 次失败后，计数器精确匹配
    #[test]
    fn prop_batch_record_counts_match(
        n_success in 0u32..200,
        n_failure in 0u32..200,
        latency in 0u64..5_000
    ) {
        // Arrange
        let metrics = PksMetrics::new();

        // Act
        for _ in 0..n_success {
            metrics.record_query(true, latency);
        }
        for _ in 0..n_failure {
            metrics.record_query(false, latency);
        }

        // Assert — 不变量：计数器精确匹配
        let snap = metrics.snapshot();
        let total_queries = n_success as u64 + n_failure as u64;
        prop_assert_eq!(
            snap.query_count,
            total_queries,
            "query_count 应等于 success+failure 总数"
        );
        prop_assert_eq!(
            snap.error_count,
            n_failure as u64,
            "error_count 应等于 failure 数"
        );
        let expected_latency = total_queries.saturating_mul(latency);
        prop_assert_eq!(
            snap.total_latency_us,
            expected_latency,
            "total_latency 应等于 total_queries × latency"
        );
    }
}
