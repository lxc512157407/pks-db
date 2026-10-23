//! plan69 项 A/B 运行时探针（2026-10-23）：
//! - A：pg_catalog 视图族（pg_indexes/pg_amop/pg_opclass/pg_trigger/pg_enum/
//!   pg_roles）诚实空表语义——引擎无对应目录面，按 PG 列集返回 0 行 + 正确
//!   schema，保 join/计数断言不炸、不伪绿（同 pg_operator/pg_cast 口径）。
//! - B：justify_* UDF 经 router 全链路（注册→解析→调用）冒烟；区间归一化
//!   语义由 pks-sql-compat 单元测试按语料 interval.slt 七条钉定，此处只验
//!   全链路可达（渲染形态属 plan65 S1 IntervalStyle 面，另轨）。
use std::sync::Arc;

use pks_datafusion::PksSqlRouter;
use pks_datafusion::engine::PksDb;

const VIEWS: [&str; 6] = [
    "pg_indexes",
    "pg_amop",
    "pg_opclass",
    "pg_trigger",
    "pg_enum",
    "pg_roles",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pg_catalog_view_family_honest_empty() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    // 1) SELECT * → 0 行（诚实空表：schema 对、无数据、不报错）
    for view in VIEWS {
        let rows = router
            .execute_rows(&format!("SELECT * FROM {view}"))
            .await
            .unwrap_or_else(|e| panic!("SELECT * FROM {view} failed: {e}"));
        assert!(
            rows.is_empty(),
            "{view} should be honest-empty (0 rows), got {} rows: {rows:?}",
            rows.len()
        );
    }

    // 2) count(*) 形态（语料常见 on pg_* 视图）→ 恒 0
    for view in VIEWS {
        let rows = router
            .execute_rows(&format!("SELECT count(*) AS n FROM {view}"))
            .await
            .unwrap_or_else(|e| panic!("count(*) on {view} failed: {e}"));
        assert_eq!(rows.len(), 1, "count(*) on {view} should return 1 row");
        assert_eq!(
            rows[0]["n"].as_i64(),
            Some(0),
            "count(*) from {view} should be 0, got {:?}",
            rows[0]["n"]
        );
    }

    // 3) join 不丢行：诚实空表视图与保底左行左连，左行存活、不报错。
    // （pg_class 是用户表目录、空内存库下恒 0 行，故左侧用 VALUES 保底——
    // 设计目的就是"保 join/计数断言不炸"，非依赖 pg_class 内容。）
    let rows = router
        .execute_rows(
            "SELECT v.x FROM (VALUES (1)) AS v(x) \
             LEFT JOIN pg_indexes i ON i.tablename = 'v'",
        )
        .await
        .expect("left join with empty pg_indexes should not error");
    assert_eq!(
        rows.len(),
        1,
        "left row must survive the left join with honest-empty pg_indexes"
    );
    assert_eq!(rows[0]["x"].as_i64(), Some(1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn justify_udf_full_stack_smoke() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    // 全链路可达：router 注册 → SQL 解析 interval 字面量 → UDF 调用成功。
    // 语义正确性（三元组）由 pks-sql-compat 单元测试按语料钉定。
    for (sql, expect_ok) in [
        ("SELECT justify_hours(interval '25 hours')", true),
        ("SELECT justify_days(interval '45 days')", true),
        ("SELECT justify_interval(interval '1 month -1 hour')", true),
        // PG 同款报错（interval out of range）：全链路必须传播错误而非静默钳值
        (
            "SELECT justify_hours(interval '2147483647 days 24 hrs')",
            false,
        ),
    ] {
        match router.execute_rows(sql).await {
            Ok(rows) => {
                assert!(expect_ok, "{sql} should have errored, got rows: {rows:?}");
                assert_eq!(rows.len(), 1, "{sql} should return exactly 1 row");
            }
            Err(e) => {
                assert!(!expect_ok, "{sql} should have succeeded, got error: {e}");
                let msg = e.to_string();
                assert!(
                    msg.contains("out of range"),
                    "{sql} error should mention out-of-range, got: {msg}"
                );
            }
        }
    }
}
