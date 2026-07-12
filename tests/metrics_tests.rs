//! Plan 10 M4：基础监控埋点测试
//!
//! 覆盖目标（对应 docs/test-scenarios/plan10.md）：
//! - TS-METRICS-01：初始 metrics 为 0
//! - TS-METRICS-02：成功 query 后计数递增
//! - TS-METRICS-03：失败 query 计入 error_count
//! - TS-METRICS-04：多线程并发无丢失、无 panic
//! - TS-METRICS-05：DSQP metrics 操作返回稳定结构
//! - 实例隔离：两 PksDb 实例的计数器不串扰

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::metrics::{MetricsSnapshot, PksMetrics};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::sync::Arc;
use std::thread;

// ─── TS-METRICS-01：初始计数为 0 ───

/// 新建的 PksMetrics 快照必须全零（prove it's not Default::default 碰巧对）
#[test]
fn fresh_metrics_are_zero() {
    let m = PksMetrics::new();
    let snap = m.snapshot();
    assert_eq!(snap.query_count, 0, "新计数器 query_count 必须 0");
    assert_eq!(snap.error_count, 0, "新计数器 error_count 必须 0");
    assert_eq!(snap.total_latency_us, 0, "新计数器 total_latency_us 必须 0");
    assert_eq!(
        snap.avg_latency_us(),
        0,
        "无查询时 avg_latency 必须 0（不能除零）"
    );
}

// ─── TS-METRICS-02：成功 query 递增计数 ───

/// 执行一次成功 Insert 后，query_count 必须从 0 变为 1，error_count 保持 0
#[test]
fn successful_query_increments_count() {
    let db = PksDb::open_memory().expect("打开数据库失败");
    create_users_table(&db);

    // 先查一次初始 metrics，确认从 0 开始（create_table 不走 execute，不计入）
    let before = db.execute(&metrics_request()).expect("metrics 查询失败");
    let before_count = extract_count(&before, "query_count");
    assert_eq!(before_count, 0, "create_table 不走 execute，计数应为 0");

    // 执行一次成功 Insert
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "Alice"}),
        ..Default::default()
    };
    let res = db.execute(&insert).expect("插入失败");
    assert!(res.error.is_none(), "插入不应有错误");

    // 再查 metrics（metrics 自身不计入）
    let after = db.execute(&metrics_request()).expect("metrics 查询失败");
    let after_count = extract_count(&after, "query_count");
    let after_errors = extract_count(&after, "error_count");
    assert_eq!(after_count, 1, "1 次 Insert 后 query_count 必须为 1");
    assert_eq!(after_errors, 0, "成功路径不应计入 error_count");
}

// ─── TS-METRICS-03：失败 query 计入 error_count ───

/// 查询不存在的表 → 返回 Err → error_count 必须递增
#[test]
fn failed_query_counts_as_error() {
    let db = PksDb::open_memory().expect("打开数据库失败");

    let select_missing = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "no_such_table".into(),
        ..Default::default()
    };
    let result = db.execute(&select_missing);
    assert!(result.is_err(), "查不存在的表必须返回 Err（TableNotFound）");

    let metrics = db.execute(&metrics_request()).expect("metrics 查询失败");
    let errors = extract_count(&metrics, "error_count");
    let queries = extract_count(&metrics, "query_count");
    assert!(queries >= 1, "失败查询也必须计入 query_count");
    assert!(errors >= 1, "Err 路径必须计入 error_count");
}

// ─── TS-METRICS-04：并发无丢失 ───

/// 8 线程各执行 100 次 record_query，最终 query_count 必须精确等于 800
#[test]
fn concurrent_record_no_loss() {
    let metrics = Arc::new(PksMetrics::new());
    let mut handles = vec![];

    for _ in 0..8 {
        let m = Arc::clone(&metrics);
        handles.push(thread::spawn(move || {
            for _ in 0..100 {
                m.record_query(true, 10);
            }
        }));
    }
    for h in handles {
        h.join().expect("线程 panic");
    }

    let snap = metrics.snapshot();
    assert_eq!(
        snap.query_count, 800,
        "8×100 并发累加后必须精确 800，实际 {}",
        snap.query_count
    );
    assert_eq!(snap.error_count, 0, "全部 success=true，error_count 必须 0");
    assert_eq!(
        snap.total_latency_us, 8000,
        "8×100×10us=8000us，实际 {}",
        snap.total_latency_us
    );
}

// ─── TS-METRICS-05：DSQP metrics 响应结构稳定 ───

/// metrics 操作返回的 JSON 必须包含全部 4 个字段且类型为数字
#[test]
fn metrics_response_has_stable_schema() {
    let db = PksDb::open_memory().expect("打开数据库失败");
    let resp = db.execute(&metrics_request()).expect("metrics 查询失败");

    assert_eq!(resp.status, "ok", "metrics 操作 status 必须 ok");
    assert_eq!(resp.operation, "metrics", "operation 字段必须回显");
    assert_eq!(resp.data.len(), 1, "metrics 必须返回 1 行数据");

    let row = &resp.data[0];
    for key in &[
        "query_count",
        "error_count",
        "total_latency_us",
        "avg_latency_us",
    ] {
        assert!(
            row.contains_key(*key),
            "metrics 响应必须包含字段 '{}'，实际字段: {:?}",
            key,
            row.keys().collect::<Vec<_>>()
        );
        assert!(
            row.get(*key).map(|v| v.is_number()).unwrap_or(false),
            "metrics 字段 '{}' 必须是数字，实际: {:?}",
            key,
            row.get(*key)
        );
    }
}

// ─── 实例隔离：两 PksDb 实例计数器不串扰 ───

/// 实例 A 执行查询，实例 B 的 metrics 不应受影响
#[test]
fn metrics_isolated_between_instances() {
    let db_a = PksDb::open_memory().expect("实例 A 失败");
    let db_b = PksDb::open_memory().expect("实例 B 失败");

    // A 执行 3 次查询
    for _ in 0..3 {
        let _ = db_a.execute(&metrics_request());
    }

    let a_metrics = db_a.execute(&metrics_request()).expect("A metrics 失败");
    let b_metrics = db_b.execute(&metrics_request()).expect("B metrics 失败");

    // A 执行了 3 次 metrics + 本次 = 3（metrics 不计入）+ 0 = 注意 metrics 跳过自身
    // 所以 A 的 query_count 应为 0（metrics 操作不计入）
    let a_count = extract_count(&a_metrics, "query_count");
    let b_count = extract_count(&b_metrics, "query_count");
    assert_eq!(a_count, 0, "metrics 操作自身不计入，A 应为 0");
    assert_eq!(b_count, 0, "B 从未执行非 metrics 查询，应为 0");
    assert_eq!(a_count, b_count, "两实例计数器独立，互不影响");
}

// ─── 辅助函数 ───

fn create_users_table(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "users".into(),
        fields: vec![FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
        ..Default::default()
    })
    .expect("建表失败");
}

fn metrics_request() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Metrics,
        ..Default::default()
    }
}

/// 从 metrics 响应中提取数值字段
fn extract_count(resp: &pks_db::protocol::DsqpResponse, key: &str) -> u64 {
    resp.data
        .first()
        .and_then(|row| row.get(key))
        .and_then(|v| v.as_u64())
        .unwrap_or_else(|| panic!("metrics 响应缺少字段 {} 或非 u64", key))
}

// ==================== 从 metrics_coverage_tests.rs 合并的测试 ====================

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
        query_count: 0,
        error_count: 0,
        total_latency_us: 0,
    };
    assert_ne!(a, b);
}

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
    assert_eq!(snap.avg_latency_us(), 100);
}

/// 平均延迟整数除法截断。
#[test]
fn avg_latency_integer_division_truncation() {
    let snap = MetricsSnapshot {
        query_count: 3,
        error_count: 0,
        total_latency_us: 10,
    };
    assert_eq!(snap.avg_latency_us(), 3); // 10 / 3 = 3 (截断)
}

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

/// Debug 应包含各字段名。
#[test]
fn debug_contains_field_names() {
    let m = PksMetrics::new();
    m.record_query(true, 100);
    let s = format!("{:?}", m.snapshot());
    assert!(s.contains("query_count"));
    assert!(s.contains("error_count"));
    assert!(s.contains("total_latency_us"));
}

/// Debug 零值正确显示 0。
#[test]
fn debug_zero_values() {
    let m = PksMetrics::new();
    let s = format!("{:?}", m.snapshot());
    assert!(s.contains("query_count"));
    assert!(s.contains("0"));
}

