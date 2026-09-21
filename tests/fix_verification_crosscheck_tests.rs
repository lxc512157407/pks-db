//! 交叉验证测试（上帝视角独立复核，2026-09-20）。
//!
//! 本文件**不经过** tests/slt_corpus_runner.rs（7-🟠-5 修复改动过的验证器），
//! 直连 PksSqlRouter 断言本轮修复的核心行为，防"被测代码与验证器同体"的循环论证。
//!
//! 覆盖声称：
//! - 7-🟠-5：UPDATE SET 主键在 DSQP 链（status=error）与 DF 链（Err fail-closed）都被拒；
//!   无命中行 UPDATE 的 status=error 契约保留（OrphanResurrection 收紧不动）；
//!   BulkInsert 批次末行 Bool 点查值完好（写侧无丢失，4b 是列直出读侧）。
//! - BATCH-6 6-🟠-8：聚合/表达式投影被 translator 拒绝 DSQP（路由面走 DF 臂）。
//! - 已知挂账（只断言"走 DF 臂"不断言值正确，值错是 4a/4b 挂账）。
#![cfg(feature = "sql-full")]

use pks_db::auth::{scope_principal, Principal};
use pks_db::PksDb;
use serde_json::Value;
use std::sync::Arc;

async fn exec_route(router: &pks_db::datafusion::PksSqlRouter, sql: &str) -> pks_db::datafusion::RouteResult {
    let sql_owned = sql.to_string();
    let r = router;
    scope_principal(Some(Principal::super_admin("crosscheck")), async move {
        r.execute(&sql_owned).await
    })
    .await
    .unwrap_or_else(|e| panic!("{sql} unexpected Err: {e}"))
}

async fn rows(router: &pks_db::datafusion::PksSqlRouter, sql: &str) -> Vec<Value> {
    let sql_owned = sql.to_string();
    let r = router;
    scope_principal(Some(Principal::super_admin("crosscheck")), async move {
        r.execute_rows(&sql_owned).await
    })
    .await
    .unwrap_or_else(|e| panic!("{sql} unexpected Err: {e}"))
}

#[tokio::test]
async fn xcheck1_update_set_pk_rejected_on_dsqp_chain() {
    // 7-🟠-5：DSQP 链（简单谓词）——pk_modification_error 报 status=error，
    // runner 层修的正是"这个 error 被吞"。此处直连断言 error 存在且消息锚定。
    let db = PksDb::open_memory().expect("db");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));
    for s in [
        "CREATE TABLE t1 (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO t1 VALUES (1, 'a', 10), (4, 'b', 40)",
    ] {
        rows(&router, s).await;
    }
    let route = exec_route(&router, "UPDATE t1 SET id = 50 WHERE id = 4").await;
    match route {
        pks_db::datafusion::RouteResult::Dsqp(resp) => {
            assert_eq!(resp.status, "error", "DSQP 链必须 status=error");
            let msg = resp.error.unwrap_or_default();
            assert!(msg.contains("not allowed"), "错误消息应含 not allowed：{msg}");
        }
        other => panic!("应走 DSQP 臂，实际 {other:?}"),
    }
    // 数据完好
    let after = rows(&router, "SELECT id, val FROM t1").await;
    assert_eq!(after.len(), 2, "拒绝后两行原样");
}

#[tokio::test]
async fn xcheck2_update_set_pk_rejected_on_df_chain() {
    // 7-🟠-5：DF 链（OR 谓词转译失败强制 fallback）——provider 守卫 Err fail-closed
    let db = PksDb::open_memory().expect("db");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));
    for s in [
        "CREATE TABLE t2 (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO t2 VALUES (4, 'b', 40)",
    ] {
        rows(&router, s).await;
    }
    let sql = "UPDATE t2 SET id = 88 WHERE id = 4 OR grp = 'zzz'";
    let sql_owned = sql.to_string();
    let r = &router;
    let result = scope_principal(Some(Principal::super_admin("crosscheck")), async move {
        r.execute(&sql_owned).await
    })
    .await;
    match result {
        Err(e) => assert!(
            format!("{e}").contains("主键") || format!("{e}").contains("not implemented"),
            "DF 链守卫应 Err：{e}"
        ),
        Ok(pks_db::datafusion::RouteResult::Dsqp(resp)) => {
            assert_eq!(resp.status, "error", "DF 转译成功也应被 DSQP 侧拒绝");
        }
        Ok(other) => panic!("UPDATE SET 主键不应成功：{other:?}"),
    }
}

#[tokio::test]
async fn xcheck3_no_match_update_contract_preserved() {
    // OrphanResurrection 收紧契约（刻意非 bug）：无命中行 UPDATE = status=error
    let db = PksDb::open_memory().expect("db");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));
    rows(&router, "CREATE TABLE t3 (id BIGINT PRIMARY KEY, val BIGINT)").await;
    rows(&router, "INSERT INTO t3 VALUES (1, 10)").await;
    let route = exec_route(&router, "UPDATE t3 SET val = 99 WHERE id = 999").await;
    match route {
        pks_db::datafusion::RouteResult::Dsqp(resp) => {
            assert_eq!(resp.status, "error", "无命中行 UPDATE 契约 = error");
            assert!(
                resp.error.unwrap_or_default().contains("matched"),
                "错误消息应含 matched"
            );
        }
        other => panic!("应走 DSQP 臂，实际 {other:?}"),
    }
}

#[tokio::test]
async fn xcheck4_aggregate_projection_routed_off_dsqp() {
    // BATCH-6 6-🟠-8（路由面）：Function 投影必须拒绝 DSQP——RouteResult 是 DF 臂
    //（值正确性属 4a/4b 挂账，此处只锚定路由行为本身）
    let db = PksDb::open_memory().expect("db");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));
    for s in [
        "CREATE TABLE t4 (id BIGINT PRIMARY KEY, ti BIGINT, tb BOOLEAN)",
        "INSERT INTO t4 VALUES (1, 100, true)",
        "INSERT INTO t4 VALUES (2, NULL, false)",
    ] {
        rows(&router, s).await;
    }
    let route = exec_route(&router, "SELECT COUNT(ti), COUNT(tb) FROM t4").await;
    match route {
        pks_db::datafusion::RouteResult::Dsqp(_) => {
            panic!("聚合投影不应走 DSQP（BATCH-6 6-🟠-8 守卫失效）");
        }
        pks_db::datafusion::RouteResult::DataFusion(_)
        | pks_db::datafusion::RouteResult::DataFusionCacheHit(_) => {}
    }
    // 表达式投影同款
    let route = exec_route(&router, "SELECT ti + 0 FROM t4 WHERE id = 1").await;
    assert!(
        !matches!(route, pks_db::datafusion::RouteResult::Dsqp(_)),
        "表达式投影不应走 DSQP"
    );
}

#[tokio::test]
async fn xcheck5_bulk_insert_last_row_bool_point_query_intact() {
    // 7-🔴-4b 边界锚定：BulkInsert 末行 Bool 的**写入**完好（点查行化路径），
    // 丢失只发生在列直出读侧（df 多列投影）——写侧回归即此测试红
    let db = PksDb::open_memory().expect("db");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));
    for s in [
        "CREATE TABLE t5 (id BIGINT PRIMARY KEY, ti BIGINT, tf DOUBLE, ts VARCHAR, tb BOOLEAN)",
        "INSERT INTO t5 VALUES (1, 100, 1.5, 'hello', true), (2, -200, -2.25, 'world', false)",
        "INSERT INTO t5 VALUES (3, 0, 0.0, '', NULL), (4, NULL, NULL, NULL, true)",
    ] {
        rows(&router, s).await;
    }
    let after = rows(&router, "SELECT tb FROM t5 WHERE id = 4").await;
    assert_eq!(
        after.first().and_then(|v| v.get("tb")).and_then(|b| b.as_bool()),
        Some(true),
        "BulkInsert 末行 Bool 点查必须为 true（写侧完好锚点）"
    );
    let after = rows(&router, "SELECT ti FROM t5 WHERE id = 4").await;
    assert!(
        after.first().and_then(|v| v.get("ti")).map(|v| v.is_null()).unwrap_or(false),
        "BulkInsert 末行 NULL 点查必须为 NULL"
    );
}

#[tokio::test]
async fn xcheck6_lightweight_gate_mismatch_isolation() {
    // 轻量门 basis.slt:29 实锤：SELECT name 输出全行（id,name,age）。
    // 直连引擎复现同序列——直连对 = 轻量门 runner 自身问题；
    // 直连错 = 引擎投影回归。
    let db = PksDb::open_memory().expect("db");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));
    for s in [
        "CREATE TABLE users (id BIGINT PRIMARY KEY, name VARCHAR, age BIGINT)",
        "INSERT INTO users VALUES (1, 'alice', 30)",
        "INSERT INTO users VALUES (2, 'bob', 25)",
        "INSERT INTO users VALUES (3, 'carol', 35)",
    ] {
        rows(&router, s).await;
    }
    let r = rows(&router, "SELECT name FROM users WHERE age > 26").await;
    assert_eq!(r.len(), 2, "age>26 应 2 行");
    for row in &r {
        assert!(
            row.get("name").is_some() && row.get("id").is_none() && row.get("age").is_none(),
            "投影应只有 name 列，实际 {row}"
        );
    }
    let names: Vec<&str> = r.iter().filter_map(|v| v.get("name").and_then(|n| n.as_str())).collect();
    assert_eq!(names.len(), 2, "两行各有 name 值");
}
