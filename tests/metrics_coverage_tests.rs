//! metrics 基础监控计数器覆盖测试
//!
//! 覆盖 `src/metrics.rs` 全部 pub API：
//!   - `MetricsSnapshot` 结构体（query_count / error_count / total_latency_us）
//!   - `MetricsSnapshot::avg_latency_us()` — 平均延迟（含除零防护）
//!   - `PksMetrics::new()` + `Default` — 零值初始化
//!   - `PksMetrics::record_query(success, latency_us)` — 记录查询
//!   - `PksMetrics::snapshot()` — 获取瞬时快照
//!   - `PksMetrics::Debug` — 非原子一致快照输出
//!
//! 覆盖维度：
//!   1. MetricsSnapshot 字段构造 + Default
//!   2. avg_latency_us() 除零/正常/边界
//!   3. PksMetrics 零值初始化
//!   4. record_query 成功/失败 计数各别递增
//!   5. 多次 record 后 snapshot 反映累计
//!   6. Debug 格式

use pks_db::metrics::{MetricsSnapshot, PksMetrics};

// =============================================================================
// 一、MetricsSnapshot
// =============================================================================

/// MetricsSnapshot 字段可构造与读取。
#[test]
fn metrics_snapshot_fields_accessible() {
    let snap = MetricsSnapshot {
        query_count: 100,
        error_count: 5,
        total_latency_us: 50_000,
    };
    assert_eq!(snap.query_count, 100);
    assert_eq!(snap.error_count, 5);
    assert_eq!(snap.total_latency_us, 50_000);
}

/// Default 为全零。
#[test]
fn metrics_snapshot_default_is_all_zero() {
    let snap = MetricsSnapshot::default();
    assert_eq!(snap.query_count, 0);
    assert_eq!(snap.error_count, 0);
    assert_eq!(snap.total_latency_us, 0);
}

/// PartialEq 应生效。
#[test]
fn metrics_snapshot_partial_eq() {
    let a = MetricsSnapshot {
        query_count: 1,
        error_count: 0,
        total_latency_us: 100,
    };
    let b = MetricsSnapshot {
        query_count: 1,
        error_count: 0,
        total_latency_us: 100,
    };
    assert_eq!(a, b);
}

/// 不同值不相等。
#[test]
fn metrics_snapshot_partial_eq_different() {
    let a = MetricsSnapshot {
        query_count: 1,
        error_count: 0,
        total_latency_us: 0,
    };
    let b = MetricsSnapshot {
        query_count: 2,
        error_count: 0,
        total_latency_us: 0,
    };
    assert_ne!(a, b);
}

// =============================================================================
// 二、MetricsSnapshot::avg_latency_us()
// =============================================================================

/// 除零防护：无查询时返回 0。
#[test]
fn avg_latency_no_queries_returns_zero() {
    let snap = MetricsSnapshot::default();
    assert_eq!(snap.avg_latency_us(), 0);
}

/// 正常平均延迟。
#[test]
fn avg_latency_normal_calculation() {
    let snap = MetricsSnapshot {
        query_count: 10,
        error_count: 0,
        total_latency_us: 1000,
    };
    assert_eq!(snap.avg_latency_us(), 100); // 1000 / 10
}

/// 平均延迟整数除法截断。
#[test]
fn avg_latency_integer_division_truncation() {
    let snap = MetricsSnapshot {
        query_count: 3,
        error_count: 0,
        total_latency_us: 10,
    };
    assert_eq!(snap.avg_latency_us(), 3); // 10/3 = 3
}

// =============================================================================
// 三、PksMetrics 初始化
// =============================================================================

/// new() 创建全零计数器。
#[test]
fn pks_metrics_new_is_zero() {
    let m = PksMetrics::new();
    let snap = m.snapshot();
    assert_eq!(snap.query_count, 0);
    assert_eq!(snap.error_count, 0);
    assert_eq!(snap.total_latency_us, 0);
}

/// Default 等于 new()。
#[test]
fn pks_metrics_default_equals_new() {
    let a = PksMetrics::new();
    let b = PksMetrics::default();
    assert_eq!(a.snapshot(), b.snapshot());
}

// =============================================================================
// 四、PksMetrics::record_query
// =============================================================================

/// 成功查询仅增加 query_count 和 latency。
#[test]
fn record_query_success_increments_query_count_only() {
    let m = PksMetrics::new();
    m.record_query(true, 500);
    let snap = m.snapshot();
    assert_eq!(snap.query_count, 1);
    assert_eq!(snap.error_count, 0);
    assert_eq!(snap.total_latency_us, 500);
}

/// 失败查询同时增加 error_count。
#[test]
fn record_query_failure_increments_both_counts() {
    let m = PksMetrics::new();
    m.record_query(false, 200);
    let snap = m.snapshot();
    assert_eq!(snap.query_count, 1);
    assert_eq!(snap.error_count, 1);
    assert_eq!(snap.total_latency_us, 200);
}

/// 多次记录后 snapshot 反映累计值。
#[test]
fn record_query_multiple_accumulates() {
    let m = PksMetrics::new();
    m.record_query(true, 100);
    m.record_query(false, 200);
    m.record_query(true, 300);
    let snap = m.snapshot();
    assert_eq!(snap.query_count, 3);
    assert_eq!(snap.error_count, 1);
    assert_eq!(snap.total_latency_us, 600);
    // 验证平均
    assert_eq!(snap.avg_latency_us(), 200);
}

// =============================================================================
// 五、Debug
// =============================================================================

/// Debug 应包含各字段名。
#[test]
fn debug_contains_field_names() {
    let m = PksMetrics::new();
    m.record_query(true, 100);
    let s = format!("{:?}", m);
    assert!(s.contains("query_count"), "Debug 应包含字段名");
    assert!(s.contains("error_count"), "Debug 应包含字段名");
    assert!(s.contains("total_latency_us"), "Debug 应包含字段名");
}

/// Debug 零值正确显示 0。
#[test]
fn debug_zero_values() {
    let m = PksMetrics::new();
    let s = format!("{:?}", m);
    assert!(s.contains("0"), "Debug 零值应显示 0, 实际: {}", s);
}
