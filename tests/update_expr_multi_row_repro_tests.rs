// plan55 Phase 3c 修复回归：多行 UPDATE（表达式 SET + 非主键 WHERE）双根因。
//
// 根因 ①（写侧静默 no-op）：provider.update/delete_from 的行级复核
// row_matches_expr 只走 row_value_f64（纯数值）——VARCHAR 谓词 `grp = 'b'`
// 复核恒 false → 行集被清空 → 多行 UPDATE/DELETE statement ok 但 storage
// 不变。修复：pks_provider.rs row_matches_json（数值/字符串/布尔双轨）。
//
// 根因 ②（读侧陈旧缓存）：DF 通道 DML（provider.update 直写 storage）不经
// DSQP dispatch 的 handle_write_side_effects——executor result_cache 不失效、
// generation 不 bump → 写前预热过的同文 SELECT 命中陈旧缓存回放旧值
// （storage 已新、DSQP 读旧的双源不一致）。修复：router.rs DF fallback 写
// 路径成功后调 executor.invalidate_table_external（表名取
// write_invalidation_for_stmt 口径——statement_table_names 对写语句恒空）。
//
// 复现语料：corpus/pks-native/pax/update_split_repro.slt / update_multi_repro.slt。
#![cfg(feature = "sql-full")]

use pks_db::auth::{scope_principal, Principal};
use pks_db::PksDb;
use std::sync::Arc;

async fn run(router: &pks_db::datafusion::PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    let sql_owned = sql.to_string();
    scope_principal(Some(Principal::super_admin("upd-repro")), async move {
        router.execute_rows(&sql_owned).await
    })
    .await
    .expect(sql)
}

#[tokio::test]
async fn multi_row_expr_update_silent_noop_repro() {
    let db = PksDb::open_memory().expect("db");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));

    for s in [
        "CREATE TABLE upd_t (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO upd_t VALUES (1, 'a', 10), (2, 'b', 20), (3, 'b', 30)",
    ] {
        run(&router, s).await;
    }

    // 基准：更新前 b 组两行
    let before = run(&router, "SELECT id, val FROM upd_t WHERE grp = 'b'").await;
    assert_eq!(before.len(), 2, "b 组 2 行");

    // 受测语句：表达式 SET + 非主键 WHERE（多行 UPDATE，双根因都在此链路上）
    run(&router, "UPDATE upd_t SET val = val + 100 WHERE grp = 'b'").await;

    // 断言 1：同文 SELECT（根因 ② 的回归锚点：写后不得命中陈旧缓存）
    let by_grp = run(&router, "SELECT id, val FROM upd_t WHERE grp = 'b'").await;
    let vals_grp: Vec<(i64, i64)> = by_grp
        .iter()
        .filter_map(|r| Some((r.get("id")?.as_i64()?, r.get("val")?.as_i64()?)))
        .collect();
    assert_eq!(vals_grp, vec![(2, 120), (3, 130)], "多行表达式 UPDATE 后同文读应为新值");

    // 断言 2：DF 聚合读（别名投影强制 DataFusion 路径）
    let sum = run(&router, "SELECT SUM(val) AS s FROM upd_t").await;
    assert_eq!(
        sum.first().and_then(|v| v.get("s").and_then(|s| s.as_i64())),
        Some(260),
        "DF 聚合读应为 10+120+130=260"
    );
}

#[tokio::test]
async fn stale_read_after_update_by_varchar_predicate() {
    // 根因 ② 专项：UPDATE 前预热同文 SELECT，写后同文重查不得回放旧值；
    // VARCHAR 谓词（走 executor result_cache 键）与数值谓词（不同键）必须同视图
    let db = PksDb::open_memory().expect("db");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));

    for s in [
        "CREATE TABLE upd_t (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO upd_t VALUES (1, 'a', 10), (2, 'b', 20), (3, 'b', 30)",
    ] {
        run(&router, s).await;
    }
    // UPDATE 前同文 SELECT（预热 executor result_cache）
    let _ = run(&router, "SELECT id, val FROM upd_t WHERE grp = 'b'").await;

    run(&router, "UPDATE upd_t SET val = val + 100 WHERE grp = 'b'").await;

    // 同文重查（VARCHAR 谓词路径，修复前命中陈旧缓存返回 20/30）
    let by_grp = run(&router, "SELECT id, val FROM upd_t WHERE grp = 'b'").await;
    let vals_grp: Vec<(i64, i64)> = by_grp
        .iter()
        .filter_map(|r| Some((r.get("id")?.as_i64()?, r.get("val")?.as_i64()?)))
        .collect();
    // 数值谓词路径（不同缓存键，天然真执行）
    let by_id = run(&router, "SELECT id, val FROM upd_t WHERE id >= 2").await;
    let vals_id: Vec<(i64, i64)> = by_id
        .iter()
        .filter_map(|r| Some((r.get("id")?.as_i64()?, r.get("val")?.as_i64()?)))
        .collect();

    assert_eq!(
        vals_grp, vals_id,
        "VARCHAR 谓词与数值谓词应看到同一份新数据（双源不一致即失败）"
    );
    assert_eq!(vals_grp, vec![(2, 120), (3, 130)]);
}

#[tokio::test]
async fn delete_by_varchar_predicate_works() {
    // 根因 ① 的 DELETE 面：delete_from 共用 row_matches_expr——VARCHAR 谓词
    // 删除同样被清空行集静默 no-op，修复后应正常删除
    let db = PksDb::open_memory().expect("db");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));

    for s in [
        "CREATE TABLE upd_t (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO upd_t VALUES (1, 'a', 10), (2, 'b', 20), (3, 'b', 30)",
    ] {
        run(&router, s).await;
    }

    run(&router, "DELETE FROM upd_t WHERE grp = 'b'").await;

    let after = run(&router, "SELECT id, val FROM upd_t").await;
    assert_eq!(after.len(), 1, "VARCHAR 谓词 DELETE 应删掉 b 组两行，剩 a 组 1 行");
}

#[tokio::test]
async fn single_row_expr_update_works() {
    // 对照组：单行（主键 WHERE）表达式 UPDATE 正常——证明表达式求值本身没坏
    let db = PksDb::open_memory().expect("db");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db));

    for s in [
        "CREATE TABLE upd_t (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO upd_t VALUES (1, 'a', 10), (2, 'b', 20)",
    ] {
        run(&router, s).await;
    }

    run(&router, "UPDATE upd_t SET val = val + 100 WHERE id = 2").await;

    let after = run(&router, "SELECT id, val FROM upd_t WHERE id = 2 AND val >= 0").await;
    let vals: Vec<(i64, i64)> = after
        .iter()
        .filter_map(|r| Some((r.get("id")?.as_i64()?, r.get("val")?.as_i64()?)))
        .collect();
    assert_eq!(
        vals,
        vec![(2, 120)],
        "单行表达式 UPDATE 应生效（update_min_repro.slt 实证过）"
    );
}
