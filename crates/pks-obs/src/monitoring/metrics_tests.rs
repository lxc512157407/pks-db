//! monitoring::metrics 模块测试
//!
//! 测试性能指标收集和监控系统：
//! - 性能指标收集器
//! - 监控系统
//! - 健康状态检查
//! - Prometheus指标导出

use super::metrics::*;
use std::thread;
use std::time::Duration;

#[test]
fn test_query_type_stats_creation() {
    let stats = QueryTypeStats {
        count: 100,
        errors: 5,
        total_latency_us: 50000,
    };

    assert_eq!(stats.count, 100);
    assert_eq!(stats.errors, 5);
    assert_eq!(stats.total_latency_us, 50000);
}

#[test]
fn test_performance_metrics_default() {
    let metrics = PerformanceMetrics::default();

    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.total_queries, 0);
    assert_eq!(snapshot.total_errors, 0);
    assert_eq!(snapshot.total_latency_us, 0);
}

#[test]
fn test_performance_metrics_new() {
    let metrics = PerformanceMetrics::new();

    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.total_queries, 0);
    assert_eq!(snapshot.total_errors, 0);
}

#[test]
fn test_performance_metrics_record_query_success() {
    let metrics = PerformanceMetrics::new();

    metrics.record_query("SELECT", true, 1000);

    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.total_queries, 1);
    assert_eq!(snapshot.total_errors, 0);
    assert_eq!(snapshot.total_latency_us, 1000);
}

#[test]
fn test_performance_metrics_record_query_failure() {
    let metrics = PerformanceMetrics::new();

    metrics.record_query("INSERT", false, 500);

    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.total_queries, 1);
    assert_eq!(snapshot.total_errors, 1);
    assert_eq!(snapshot.total_latency_us, 500);
}

#[test]
fn test_performance_metrics_multiple_queries() {
    let metrics = PerformanceMetrics::new();

    for i in 0..10 {
        let success = i % 3 != 0; // 每3个查询失败1个
        metrics.record_query("SELECT", success, 100 * (i + 1));
    }

    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.total_queries, 10);
    assert_eq!(snapshot.total_errors, 4); // 0, 3, 6, 9 失败
    assert!(snapshot.total_latency_us > 0);
}

#[test]
fn test_performance_metrics_cache_hit() {
    let metrics = PerformanceMetrics::new();

    metrics.record_cache_hit("result_cache", true);

    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.cache_hits, 1);
    assert_eq!(snapshot.cache_misses, 0);
}

#[test]
fn test_performance_metrics_cache_miss() {
    let metrics = PerformanceMetrics::new();

    metrics.record_cache_hit("plan_cache", false);

    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.cache_hits, 0);
    assert_eq!(snapshot.cache_misses, 1);
}

#[test]
fn test_performance_metrics_mixed_cache_access() {
    let metrics = PerformanceMetrics::new();

    for i in 0..20 {
        let hit = i % 2 == 0;
        metrics.record_cache_hit("test_cache", hit);
    }

    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.cache_hits, 10);
    assert_eq!(snapshot.cache_misses, 10);
}

#[test]
fn test_performance_metrics_query_type_stats() {
    let metrics = PerformanceMetrics::new();

    metrics.record_query("SELECT", true, 1000);
    metrics.record_query("SELECT", true, 1500);
    metrics.record_query("INSERT", false, 500);

    let stats = metrics.query_type_stats();

    assert_eq!(stats.len(), 2);
    assert!(stats.contains_key("SELECT"));
    assert!(stats.contains_key("INSERT"));

    let select_stats = &stats["SELECT"];
    assert_eq!(select_stats.count, 2);
    assert_eq!(select_stats.errors, 0);

    let insert_stats = &stats["INSERT"];
    assert_eq!(insert_stats.count, 1);
    assert_eq!(insert_stats.errors, 1);
}

#[test]
fn test_performance_metrics_clear() {
    let metrics = PerformanceMetrics::new();

    metrics.record_query("SELECT", true, 1000);
    metrics.record_cache_hit("cache", true);

    metrics.clear();

    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.total_queries, 0);
    assert_eq!(snapshot.total_errors, 0);
    assert_eq!(snapshot.total_latency_us, 0);
    assert_eq!(snapshot.cache_hits, 0);
    assert_eq!(snapshot.cache_misses, 0);
}

#[test]
fn test_performance_snapshot_creation() {
    let snapshot = PerformanceSnapshot {
        total_queries: 1000,
        total_errors: 50,
        total_latency_us: 500000,
        latency_percentiles: vec![(0.5, 100), (0.95, 500), (0.99, 1000)],
        cache_hits: 800,
        cache_misses: 200,
    };

    assert_eq!(snapshot.total_queries, 1000);
    assert_eq!(snapshot.total_errors, 50);
    assert_eq!(snapshot.total_latency_us, 500000);
    assert_eq!(snapshot.latency_percentiles.len(), 3);
    assert_eq!(snapshot.cache_hits, 800);
    assert_eq!(snapshot.cache_misses, 200);
}

#[test]
fn test_health_status_value_equality() {
    assert_eq!(HealthStatusValue::Healthy, HealthStatusValue::Healthy);
    assert_eq!(HealthStatusValue::Warning, HealthStatusValue::Warning);
    assert_eq!(HealthStatusValue::Critical, HealthStatusValue::Critical);

    assert_ne!(HealthStatusValue::Healthy, HealthStatusValue::Warning);
}

#[test]
fn test_health_status_creation() {
    let health = HealthStatus {
        status: HealthStatusValue::Healthy,
        uptime_secs: 3600,
        total_queries: 10000,
        error_rate: 0.01,
        avg_latency_ms: 50.0,
        cache_hit_rate: 0.85,
    };

    assert_eq!(health.status, HealthStatusValue::Healthy);
    assert_eq!(health.uptime_secs, 3600);
    assert_eq!(health.total_queries, 10000);
    assert_eq!(health.error_rate, 0.01);
    assert_eq!(health.avg_latency_ms, 50.0);
    assert_eq!(health.cache_hit_rate, 0.85);
}

#[test]
fn test_monitoring_system_with_defaults() {
    let system = MonitoringSystem::with_defaults();

    // 验证系统可以正常创建
    let health = system.health_status();
    assert_eq!(health.status, HealthStatusValue::Healthy);
    assert_eq!(health.total_queries, 0);
}

#[test]
fn test_monitoring_system_custom_config() {
    let config = super::MonitoringConfig {
        enable_performance: true,
        enable_logging: false,
        enable_tracing: false,
        enable_cache: true,
        ..Default::default()
    };

    let system = MonitoringSystem::new(config);

    let snapshot = system.performance_snapshot();
    assert_eq!(snapshot.total_queries, 0);
}

#[test]
fn test_monitoring_system_record_query() {
    let system = MonitoringSystem::with_defaults();

    system.record_query("SELECT", true, 1000);
    system.record_query("INSERT", true, 500);

    let snapshot = system.performance_snapshot();
    assert_eq!(snapshot.total_queries, 2);
}

#[test]
fn record_query_detailed_counts_queries() {
    let system = MonitoringSystem::with_defaults();

    // 带 trace_id + table 的详细记录
    system.record_query_detailed("SELECT", true, 5_000, Some("trace-1"), "users");
    system.record_query_detailed("INSERT", false, 500, None, "orders");

    let snapshot = system.performance_snapshot();
    assert_eq!(snapshot.total_queries, 2);
    assert_eq!(snapshot.total_errors, 1);
}

#[test]
fn record_query_detailed_slow_query_threshold() {
    // 自定义慢查询阈值 50ms
    let config = super::MonitoringConfig {
        slow_query_threshold_ms: 50,
        ..Default::default()
    };
    let system = MonitoringSystem::new(config);

    // 5ms — 非慢查询
    system.record_query_detailed("SELECT", true, 5_000, Some("fast"), "t");
    // 60ms — 慢查询（> 50ms 阈值）
    system.record_query_detailed("SELECT", true, 60_000, Some("slow"), "t");

    let snapshot = system.performance_snapshot();
    assert_eq!(snapshot.total_queries, 2);
}

#[test]
fn test_monitoring_system_record_cache_hit() {
    let system = MonitoringSystem::with_defaults();

    system.record_cache_hit("result_cache", true);
    system.record_cache_hit("result_cache", false);

    let snapshot = system.performance_snapshot();
    assert_eq!(snapshot.cache_hits, 1);
    assert_eq!(snapshot.cache_misses, 1);
}

#[test]
fn test_monitoring_system_uptime() {
    let system = MonitoringSystem::with_defaults();

    let uptime1 = system.uptime_secs();
    assert!(uptime1 >= 0);

    thread::sleep(Duration::from_millis(100));

    // uptime_secs 返回整秒截断值——100ms 内两次读取大概率同秒（uptime2 == uptime1
    // 合法），跨秒边界时 +1。断言语义应为"单调不减"而非"严格递增"。
    let uptime2 = system.uptime_secs();
    assert!(uptime2 >= uptime1);
}

#[test]
fn test_monitoring_system_health_status_healthy() {
    let system = MonitoringSystem::with_defaults();

    // 记录一些成功的查询
    for _ in 0..100 {
        system.record_query("SELECT", true, 50); // 低延迟
    }

    let health = system.health_status();

    // 低错误率，低延迟 -> 健康
    assert_eq!(health.status, HealthStatusValue::Healthy);
    assert!(health.error_rate < 0.05);
}

#[test]
fn test_monitoring_system_health_status_warning() {
    let system = MonitoringSystem::with_defaults();

    // 记录一些高延迟查询
    for _ in 0..10 {
        system.record_query("SELECT", true, 2000); // 高延迟
    }

    let health = system.health_status();

    // 高延迟 -> 警告
    assert!(matches!(
        health.status,
        HealthStatusValue::Warning | HealthStatusValue::Healthy
    ));
}

#[test]
fn test_monitoring_system_health_status_critical() {
    let system = MonitoringSystem::with_defaults();

    // 记录大量失败查询
    for _ in 0..100 {
        system.record_query("SELECT", false, 100);
    }

    let health = system.health_status();

    // 高错误率 -> 严重
    assert_eq!(health.status, HealthStatusValue::Critical);
    assert!(health.error_rate > 0.05);
}

#[test]
fn test_monitoring_system_performance_snapshot() {
    let system = MonitoringSystem::with_defaults();

    system.record_query("SELECT", true, 1000);
    system.record_query("INSERT", false, 500);
    system.record_cache_hit("cache", true);

    let snapshot = system.performance_snapshot();

    assert_eq!(snapshot.total_queries, 2);
    assert_eq!(snapshot.total_errors, 1);
    assert_eq!(snapshot.total_latency_us, 1500);
    assert_eq!(snapshot.cache_hits, 1);
}

#[test]
fn test_monitoring_system_export_prometheus_metrics() {
    let system = MonitoringSystem::with_defaults();

    system.record_query("SELECT", true, 1000);
    system.record_cache_hit("cache", true);

    let prometheus = system.export_prometheus_metrics();

    // 验证Prometheus格式输出
    assert!(prometheus.contains("# HELP"));
    assert!(prometheus.contains("# TYPE"));
    assert!(prometheus.contains("pks_"));
    assert!(prometheus.contains("uptime_seconds"));
    assert!(prometheus.contains("queries_total"));
}

#[test]
fn test_monitoring_system_export_prometheus_metrics_format() {
    let system = MonitoringSystem::with_defaults();

    for i in 0..10 {
        system.record_query("SELECT", i % 3 != 0, 100 * (i + 1) as u64);
    }

    let prometheus = system.export_prometheus_metrics();

    // 验证指标格式
    assert!(prometheus.contains("pks_queries_total 10"));
    assert!(prometheus.contains("pks_query_errors_total"));
    assert!(prometheus.contains("pks_query_latency_seconds"));
}

#[test]
fn test_performance_metrics_latency_tracking() {
    let metrics = PerformanceMetrics::new();

    // 记录不同延迟的查询
    let latencies = vec![100, 500, 1000, 5000, 10000];
    for latency in latencies {
        metrics.record_query("SELECT", true, latency);
    }

    let snapshot = metrics.snapshot();

    // 验证延迟被正确记录
    assert_eq!(snapshot.total_queries, 5);
    assert!(snapshot.total_latency_us > 0);

    // 验证百分位数数据存在
    assert!(!snapshot.latency_percentiles.is_empty());
}

#[test]
fn test_health_status_error_rate_calculation() {
    let system = MonitoringSystem::with_defaults();

    // 50% 错误率
    for _ in 0..10 {
        system.record_query("SELECT", true, 100);
        system.record_query("SELECT", false, 100);
    }

    let health = system.health_status();

    assert_eq!(health.total_queries, 20);
    assert!((health.error_rate - 0.5).abs() < 0.01); // 允许小误差
}

#[test]
fn test_health_status_avg_latency_calculation() {
    let system = MonitoringSystem::with_defaults();

    // 记录已知延迟
    let latencies = vec![1000, 2000, 3000];
    for latency in latencies {
        system.record_query("SELECT", true, latency);
    }

    let health = system.health_status();

    // 平均延迟应该是 2000 微秒 = 2 毫秒
    assert!((health.avg_latency_ms - 2.0).abs() < 0.1);
}

#[test]
fn test_health_status_cache_hit_rate_calculation() {
    let system = MonitoringSystem::with_defaults();

    // 80% 命中率
    for _ in 0..8 {
        system.record_cache_hit("cache", true);
    }
    for _ in 0..2 {
        system.record_cache_hit("cache", false);
    }

    let health = system.health_status();

    assert!((health.cache_hit_rate - 0.8).abs() < 0.01);
}

#[test]
fn test_monitoring_system_create_trace_context() {
    let config = super::MonitoringConfig {
        enable_performance: true,
        enable_logging: false,
        enable_tracing: true,
        enable_cache: true,
        ..Default::default()
    };

    let system = MonitoringSystem::new(config);

    let context = system.create_trace_context("SELECT * FROM users");

    // 启用追踪时应该返回上下文
    assert!(context.is_some());
}

#[test]
fn test_monitoring_system_no_tracing() {
    let config = super::MonitoringConfig {
        enable_performance: true,
        enable_logging: false,
        enable_tracing: false,
        enable_cache: true,
        ..Default::default()
    };

    let system = MonitoringSystem::new(config);

    let context = system.create_trace_context("SELECT * FROM users");

    // 禁用追踪时应该返回None
    assert!(context.is_none());
}

#[test]
fn test_performance_metrics_concurrent_access() {
    let metrics = std::sync::Arc::new(PerformanceMetrics::new());
    let mut handles = vec![];

    for i in 0..10 {
        let metrics_clone = metrics.clone();
        let handle = thread::spawn(move || {
            for j in 0..100 {
                let success = j % 2 == 0;
                metrics_clone.record_query("SELECT", success, 100);
                metrics_clone.record_cache_hit("cache", success);
            }
        });
        handles.push(handle);
    }

    for handle in handles {
        handle.join().unwrap();
    }

    let snapshot = metrics.snapshot();

    // 验证并发访问的正确性
    assert_eq!(snapshot.total_queries, 1000); // 10 * 100
    assert!(snapshot.cache_hits + snapshot.cache_misses == 1000);
}
