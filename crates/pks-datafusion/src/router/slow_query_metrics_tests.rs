//! slow_query_metrics_tests — BATCH-109：路由层监控埋点。
//!
//! 覆盖：DataFusion 路径（JOIN 等复杂读）必须进 SlowQueryLog（此前只有
//! DSQP 直译路径有生产者，读负载在 Dashboard 慢查询页近似空白）；
//! DSQP 路径不重复记账（由 executor 自身埋点）。

#![cfg(test)]
use super::*;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

#[tokio::test]
async fn datafusion_route_records_slow_query_with_table_and_type() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    // 1ms 判定线：让执行必然入慢查询日志（不依赖机器速度）
    db.executor.metrics.set_slow_query_threshold(1);

    router
        .execute("CREATE TABLE sq_metrics (id INTEGER, v INTEGER)")
        .await
        .expect("create table");
    // 建表流程也可能入日志——先清空，只留被测查询
    db.executor.metrics.slow_query_log().clear();

    // 灌数据（自连接规模足够保证 >1ms）
    for id in 0..200i64 {
        let mut row = HashMap::new();
        row.insert("id".to_string(), json!(id));
        row.insert("v".to_string(), json!(id * 2));
        db.storage().insert("sq_metrics", id, row).expect("insert");
    }

    // 自连接 = 复杂查询 → DataFusion 路径
    let r = router
        .execute("SELECT a.id FROM sq_metrics a JOIN sq_metrics b ON a.id = b.id")
        .await
        .expect("join query");
    assert!(
        matches!(
            r,
            RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_)
        ),
        "自连接必须走 DataFusion 路径（否则本测试测错对象）"
    );

    let snap = db.executor.metrics.slow_query_log().snapshot();
    assert!(
        !snap.is_empty(),
        "DataFusion 路径必须产出慢查询记录（BATCH-109 前为空白）"
    );
    let rec = snap
        .iter()
        .find(|r| r.table == "sq_metrics")
        .expect("慢查询记录应带目标表");
    assert_eq!(rec.query_type, "Select");
    assert!(rec.success);
    assert!(rec.latency_us >= 1000, "判定线 1ms，记录延迟 {}", rec.latency_us);
}

#[tokio::test]
async fn dsqp_route_is_not_double_counted() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    db.executor.metrics.set_slow_query_threshold(1);

    router
        .execute("CREATE TABLE sq_point (id INTEGER, v INTEGER)")
        .await
        .expect("create table");
    db.executor.metrics.slow_query_log().clear();

    // 点查走 DSQP 直译：记录由 executor.execute 产出，路由层不得再记一条
    let r = router
        .execute("SELECT v FROM sq_point WHERE id = 7")
        .await
        .expect("point query");
    assert!(matches!(r, RouteResult::Dsqp(_)), "点查应走 DSQP 直译路径");

    let snap = db.executor.metrics.slow_query_log().snapshot();
    // 点查可能快于 1ms 判定线（0 条合法）；关键是**不得出现 2 条**——
    // 路由层若不过滤 Dsqp 变体，executor 那条之外会再多一条 = 双计。
    assert!(
        snap.len() <= 1,
        "DSQP 路径最多只有 executor 的一条记录（路由层不得重复埋点）: {snap:?}"
    );
}

/// 过滤判定的单元面：只有 DataFusion 形态（含 Multi 内嵌）才记账。
#[test]
fn route_has_datafusion_filters_dsqp() {
    use super::route::route_has_datafusion;
    use datafusion::arrow::record_batch::RecordBatch;
    let empty: Vec<RecordBatch> = Vec::new();
    assert!(route_has_datafusion(&RouteResult::DataFusion(empty.clone())));
    assert!(route_has_datafusion(&RouteResult::DataFusionCacheHit(empty.clone())));
    let dsqp = || RouteResult::Dsqp(crate::protocol::DsqpResponse::default());
    assert!(!route_has_datafusion(&dsqp()));
    // Multi 递归：任一内嵌 DataFusion 即记账
    assert!(route_has_datafusion(&RouteResult::Multi(vec![
        RouteResult::DataFusion(empty.clone()),
        dsqp(),
    ])));
    assert!(!route_has_datafusion(&RouteResult::Multi(vec![dsqp()])));
}
