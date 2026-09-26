use super::*;



fn record(query_type: &str, success: bool, latency_us: u64) -> SlowQueryRecord {

    SlowQueryRecord {

        finished_at_ms: 0,

        latency_us,

        query_type: query_type.into(),

        table: "t".into(),

        success,

        trace_id: None,

    }

}



#[test]

fn record_query_accumulates_global_counters() {

    let m = PerformanceMetrics::new();

    m.record_query("select", true, 100);

    m.record_query("select", false, 300);

    m.record_query("insert", true, 200);



    let snap = m.snapshot();

    assert_eq!(snap.total_queries, 3);

    assert_eq!(snap.total_errors, 1);

    assert_eq!(snap.total_latency_us, 600);

}



#[test]

fn record_query_aggregates_by_type() {

    let m = PerformanceMetrics::new();

    m.record_query("select", true, 100);

    m.record_query("select", false, 50);

    m.record_query("select", true, 250);



    let stats = m.query_type_stats();

    let sel = stats.get("select").expect("select stats present");

    assert_eq!(sel.count, 3);

    assert_eq!(sel.errors, 1);

    assert_eq!(sel.total_latency_us, 400);

    assert!(stats.get("insert").is_none(), "未记录的类型不出现");

}



#[test]

fn cache_hit_miss_counters_split_by_outcome() {

    let m = PerformanceMetrics::new();

    m.record_cache_hit("result", true);

    m.record_cache_hit("result", true);

    m.record_cache_hit("plan", false);



    let snap = m.snapshot();

    assert_eq!(snap.cache_hits, 2);

    assert_eq!(snap.cache_misses, 1);

}



#[test]

fn clear_resets_all_counters() {

    let m = PerformanceMetrics::new();

    m.record_query("select", false, 100);

    m.record_cache_hit("result", false);

    m.clear();



    let snap = m.snapshot();

    assert_eq!(snap.total_queries, 0);

    assert_eq!(snap.total_errors, 0);

    assert_eq!(snap.total_latency_us, 0);

    assert_eq!(snap.cache_hits, 0);

    assert_eq!(snap.cache_misses, 0);

    assert!(m.query_type_stats().is_empty());

}



#[test]

fn query_type_cardinality_capped_at_256() {

    let m = PerformanceMetrics::new();

    for i in 0..300 {

        m.record_query(&format!("q{i}"), true, 1);

    }

    // 前 256 个类型入账，之后的新类型被拒

    assert_eq!(m.query_type_stats().len(), 256);

    // 已有类型仍可继续累计（不因超限被拒）

    m.record_query("q0", true, 1);

    assert_eq!(m.query_type_stats()["q0"].count, 2);

}



#[test]

fn prometheus_export_contains_core_metric_lines() {

    let sys = MonitoringSystem::new(crate::monitoring::MonitoringConfig::default());

    sys.performance.record_query("select", true, 1_500);

    sys.performance.record_cache_hit("result", true);



    let out = sys.export_prometheus_metrics();

    assert!(out.contains("pks_uptime_seconds"), "uptime 行存在");

    assert!(out.contains("pks_queries_total 1"), "总查询行存在");

    assert!(out.contains("pks_cache_hits_total 1"), "命中计数行存在");

    assert!(out.contains("# TYPE pks_query_latency_seconds histogram"), "直方图 TYPE 行存在");

    assert!(out.contains("pks_cache_hit_rate"), "命中率 gauge 在有访问时输出");

}



#[test]

fn slow_query_record_serializes_with_minimal_fields() {

    let r = record("select", false, 5_000);

    let v = serde_json::to_value(&r).expect("SlowQueryRecord 可序列化");

    assert_eq!(v["query_type"], "select");

    assert_eq!(v["latency_us"], 5_000);

    assert_eq!(v["success"], false);

    assert_eq!(v["trace_id"], serde_json::Value::Null, "trace_id 缺失序列化为 null");

}

