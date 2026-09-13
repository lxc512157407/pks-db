// 临时验证：CTAS IF NOT EXISTS 短路 + 行数守卫
// 跑法：cargo test --test verify_ctas_fix --features sql-full -- --nocapture --test-threads=1
// 验证后删除此文件
#![cfg(feature = "sql-full")]

use std::sync::Arc;
use pks_db::auth::{Principal, scope_principal};
use pks_db::datafusion::{PksSqlRouter, RouteResult};
use pks_db::PksDb;

/// 以 super_admin 身份执行（与 SLT runner 同模式——RBAC fail-closed，
/// 匿名身份会被 BulkInsert 权限门拦截）
async fn exec(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, pks_db::datafusion::router::RouterError> {
    scope_principal(Some(Principal::super_admin("ctas-verify")), async { router.execute(sql).await })
        .await
}

#[tokio::test]
async fn verify_ctas_short_circuit() {
    let db = Arc::new(PksDb::open_memory().expect("open in-memory db"));
    let router = PksSqlRouter::new(db.clone());

    // 1. 建空表
    eprintln!("[1] CREATE TABLE integers(i INTEGER)");
    exec(&router, "CREATE TABLE integers(i INTEGER)")
        .await
        .expect("step 1 should succeed");

    // 2. IF NOT EXISTS + 表已存在 → 应提前短路，不执行 range(10^16)
    eprintln!("[2] CREATE TABLE IF NOT EXISTS integers AS SELECT i1.i FROM range(10000000000000000) i1(i)");
    let start = std::time::Instant::now();
    let result = exec(
        &router,
        "CREATE TABLE IF NOT EXISTS integers AS SELECT i1.i FROM range(10000000000000000) i1(i)",
    )
    .await;
    let elapsed = start.elapsed();
    eprintln!("[2] elapsed: {:?}", elapsed);

    assert!(result.is_ok(), "IF NOT EXISTS should short-circuit, got: {:?}", result);
    assert!(elapsed.as_millis() < 500, "short-circuit should be fast, got {}ms", elapsed.as_millis());

    // 3. 无 IF NOT EXISTS + 表已存在 → 应报错
    eprintln!("[3] CREATE TABLE integers AS SELECT i1.i FROM range(100) i1(i)");
    let result2 = exec(
        &router,
        "CREATE TABLE integers AS SELECT i1.i FROM range(100) i1(i)",
    )
    .await;
    assert!(result2.is_err(), "should error on duplicate table");
    let err_msg = result2.unwrap_err().to_string();
    eprintln!("[3] error: {}", err_msg);
    assert!(err_msg.contains("Catalog Error") && err_msg.contains("already exists"));
}

#[tokio::test]
async fn verify_ctas_row_limit_guard() {
    let db = Arc::new(PksDb::open_memory().expect("open in-memory db"));
    let router = PksSqlRouter::new(db.clone());

    // 行数守卫：新表 CTAS 物化 200 万行 > 100 万上限 → 应中止
    eprintln!("[guard] CREATE TABLE big AS SELECT i1.i FROM range(2000000) i1(i)");
    let result = exec(
        &router,
        "CREATE TABLE big AS SELECT i1.i FROM range(2000000) i1(i)",
    )
    .await;
    assert!(result.is_err(), "row-limit guard should abort");
    let guard_msg = result.unwrap_err().to_string();
    eprintln!("[guard] error: {}", guard_msg);
    assert!(guard_msg.contains("exceeds limit"), "guard error should mention limit");

    // 正常路径回归：range(100) CTAS 到新表应成功
    eprintln!("[normal] CREATE TABLE ok AS SELECT i1.i FROM range(100) i1(i)");
    let result2 = exec(
        &router,
        "CREATE TABLE ok AS SELECT i1.i FROM range(100) i1(i)",
    )
    .await;
    assert!(result2.is_ok(), "normal CTAS should work: {:?}", result2);
    eprintln!("[normal] ok - {} rows inserted", 100);
}
