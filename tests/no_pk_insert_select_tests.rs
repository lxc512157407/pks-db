// 无 PK 表 INSERT INTO ... SELECT 回归（真 bug #9，2026-09-13）
// 背景：DuckDB/SQLite 语料大量 `CREATE TABLE t(v INT)`（无 PRIMARY KEY）+
// `INSERT INTO t SELECT ...` 形态。DF 通道（pks_provider::insert_into）此前
// 直接拒绝（"无主键字段定义"），而 DSQP 单行路径有 auto_id 兜底——同库两
// 写入通道语义不一致，且 INSERT INTO ... SELECT 只能走 DF 通道。
// 修复：无 PK 时行序续号（表内 max(key)+1..n，与 auto_id "分配即身份"同语义）。
// 跑法：cargo test --test no_pk_insert_select_tests --features sql-full -- --test-threads=1
#![cfg(feature = "sql-full")]

use std::sync::Arc;
use pks_db::auth::{Principal, scope_principal};
use pks_db::datafusion::{PksSqlRouter, RouteResult};
use pks_db::PksDb;

async fn exec(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, pks_db::datafusion::router::RouterError> {
    scope_principal(Some(Principal::super_admin("nopk-regress")), async { router.execute(sql).await })
        .await
}

/// 真_bug #9 探针：无 PK 表的 INSERT INTO ... SELECT 兜底。
/// DuckDB 语料形态：CREATE TABLE t(v INTEGER)（无 PRIMARY KEY）→
/// INSERT INTO t SELECT ... ——DF 通道（pks_provider::insert_into）此前
/// 直接拒绝（"无主键字段定义"），DSQP 单行路径却有 auto_id 兜底——
/// 同库两写入通道语义不一致。修复=行序续号（max(key)+1..n）。
/// 验证后本探针移入正式回归。
#[tokio::test]
async fn no_pk_insert_select_assigns_sequential_keys() {
    let db = Arc::new(PksDb::open_memory().expect("open in-memory db"));
    let router = PksSqlRouter::new(db.clone());

    // 无 PK 建表（语料同款形态）
    exec(&router, "CREATE TABLE nopk_t(v INTEGER)")
        .await
        .expect("create should succeed");

    // INSERT INTO ... SELECT：此前在此被拒（无主键）
    exec(
        &router,
        "INSERT INTO nopk_t SELECT CASE WHEN i % 3 = 0 THEN NULL ELSE i END FROM range(12) tbl(i)",
    )
    .await
    .expect("INSERT INTO SELECT should succeed on no-PK table");

    // 读回：12 行（CASE NULL 占 4：i=0,3,6,9；值行 8）
    let result = exec(&router, "SELECT v FROM nopk_t ORDER BY v NULLS LAST")
        .await
        .expect("select should succeed");
    match result {
        RouteResult::Dsqp(resp) => {
            eprintln!("[nopk] rows={} data={:?}", resp.data.len(), resp.data);
            assert_eq!(resp.total, Some(12), "应插入 12 行（range(12)）");
        }
        RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_) => {
            panic!("预期 DSQP 路径可观察行数，DF 路径请改断言");
        }
    }
}
