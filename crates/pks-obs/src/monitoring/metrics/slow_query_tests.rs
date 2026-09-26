use super::*;



#[test]

fn slow_query_log_ring_overwrites_oldest() {

    let log = SlowQueryLog::new(3);

    for i in 0..5 {

        log.push(SlowQueryRecord {

            finished_at_ms: i,

            latency_us: 1_000,

            query_type: "select".into(),

            table: format!("t{i}"),

            success: true,

            trace_id: None,

        });

    }

    assert_eq!(log.len(), 3, "ring keeps last 3");

    assert_eq!(log.total_slow(), 5, "total counts evicted too");

    let snap = log.snapshot();

    assert_eq!(snap[0].table, "t4", "newest first");

    assert_eq!(snap[2].table, "t2", "oldest kept is t2");

}



#[test]

fn monitoring_system_records_above_threshold() {

    let sys = MonitoringSystem::new(crate::monitoring::MonitoringConfig {

        enable_logging: false,

        ..Default::default()

    });

    sys.set_slow_query_threshold(1);

    // 500ms 假延迟不可注入（record 用真实 Instant），用阈值 0 = 回落基线不可行——

    // 改为验证判定线联动：阈值 1ms 下手动调用 record_query_detailed，凡 >=1ms 即入队。

    // 本测试机执行耗时通常 >10µs >1ms 阈值，故必入队。

    sys.record_query_detailed("select", true, 2_000, Some("tr-1"), "orders");

    let snap = sys.slow_query_log().snapshot();

    assert_eq!(snap.len(), 1);

    assert_eq!(snap[0].query_type, "select");

    assert_eq!(snap[0].table, "orders");

    assert_eq!(snap[0].trace_id.as_deref(), Some("tr-1"));

    // 低于阈值不入队

    sys.record_query_detailed("select", true, 100, None, "orders");

    assert_eq!(sys.slow_query_log().len(), 1, "below threshold not recorded");

}



/// health_status 阈值矩阵：错误率 >5% Critical / 平均延迟 >1000ms Warning / 其余 Healthy

#[test]

fn health_status_threshold_matrix() {

    // 空系统：零查询 → 全零指标 → Healthy

    let sys = MonitoringSystem::with_defaults();

    let h = sys.health_status();

    assert_eq!(h.status, HealthStatusValue::Healthy, "零流量应为 Healthy");

    assert_eq!(h.total_queries, 0);

    assert_eq!(h.error_rate, 0.0);

    assert_eq!(h.avg_latency_ms, 0.0);

    assert_eq!(h.cache_hit_rate, 0.0);



    // 全成功 + 低延迟 → Healthy

    let sys = MonitoringSystem::with_defaults();

    sys.record_query("select", true, 1_000); // 1ms

    let h = sys.health_status();

    assert_eq!(h.status, HealthStatusValue::Healthy, "低错低延迟应为 Healthy");

    assert_eq!(h.error_rate, 0.0);



    // 错误率 100%（>5%）→ Critical（即便延迟低）

    let sys = MonitoringSystem::with_defaults();

    sys.record_query("select", false, 1_000);

    let h = sys.health_status();

    assert_eq!(h.status, HealthStatusValue::Critical, "错误率超 5% 应 Critical");

    assert_eq!(h.error_rate, 1.0);



    // 错误率恰 5%（1/20）不越线 → 由延迟判定 Healthy

    let sys = MonitoringSystem::with_defaults();

    for _ in 0..19 {

        sys.record_query("select", true, 1_000);

    }

    sys.record_query("select", false, 1_000);

    let h = sys.health_status();

    assert_eq!(h.status, HealthStatusValue::Healthy, "错误率=5% 是边界内（>5% 才 Critical）");



    // 高延迟（>1000ms 平均）且零错误 → Warning

    let sys = MonitoringSystem::with_defaults();

    sys.record_query("select", true, 1_500_000); // 1.5s

    let h = sys.health_status();

    assert_eq!(h.status, HealthStatusValue::Warning, "平均延迟 >1s 应 Warning");

    assert!((h.avg_latency_ms - 1500.0).abs() < 1e-6);

}



/// 缓存命中率口径：hits/(hits+misses)，无缓存流量时 0.0

#[test]

fn health_status_cache_hit_rate_math() {

    let sys = MonitoringSystem::with_defaults();

    // 无缓存记录 → 0.0

    assert_eq!(sys.health_status().cache_hit_rate, 0.0);



    // 3 hit + 1 miss = 0.75

    for hit in [true, true, true, false] {

        sys.record_cache_hit("page", hit);

    }

    let h = sys.health_status();

    assert!((h.cache_hit_rate - 0.75).abs() < 1e-9, "命中率应为 0.75，实际 {}", h.cache_hit_rate);

}



#[test]

fn clear_resets_ring() {

    let log = SlowQueryLog::new(4);

    log.push(SlowQueryRecord {

        finished_at_ms: 0,

        latency_us: 1,

        query_type: "x".into(),

        table: "t".into(),

        success: true,

        trace_id: None,

    });

    log.clear();

    assert!(log.is_empty());

    assert_eq!(log.total_slow(), 1, "total survives clear (cumulative)");

}

