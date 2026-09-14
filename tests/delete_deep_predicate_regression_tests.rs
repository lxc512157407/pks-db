// SLT index/delete/10 深水区最小复现（2026-09-09，plan41 残留 285→10 条定性）：
// DELETE 带 5 层嵌套 OR/AND 复杂谓词时，DataFusion 路径行级复核 row_matches_expr
// 对不可求值形态返回 false（宁不删）——首分支 col0 > 17 全部 10 行为 true 的
// 语句只删了 1 行（SQLite 语义：全删）。本测试锁该语句的正确语义。
#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::datafusion::PksSqlRouter;
use std::sync::Arc;

async fn run(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    let sql_owned = sql.to_string();
    pks_db::auth::scope_principal(
        Some(pks_db::auth::Principal::super_admin("slt-delete-deep")),
        async move { router.execute_rows(&sql_owned).await },
    )
    .await
    .expect(sql)
}

/// slt_good_0.test:21008-21038 的 tab0 数据（10 行，mismatch 处的现场）。
async fn setup_tab0(router: &PksSqlRouter) {
    for s in [
        "CREATE TABLE tab0(pk INTEGER PRIMARY KEY, col0 INTEGER, col1 FLOAT, col2 VARCHAR, col3 INTEGER, col4 FLOAT, col5 VARCHAR)",
        "INSERT INTO tab0 VALUES(0,70,61.31,'xoktv',99,49.38,'owxzu')",
        "INSERT INTO tab0 VALUES(1,44,68.30,'audoo',33,80.80,'fggde')",
        "INSERT INTO tab0 VALUES(2,81,99.72,'wheij',6,38.57,'viequ')",
        "INSERT INTO tab0 VALUES(3,64,18.22,'yipxm',85,39.77,'onito')",
        "INSERT INTO tab0 VALUES(4,34,19.48,'ouftr',75,84.88,'hrppb')",
        "INSERT INTO tab0 VALUES(5,51,37.93,'vyxih',80,73.40,'awnso')",
        "INSERT INTO tab0 VALUES(6,55,69.30,'zbpxp',67,22.48,'qyfsg')",
        "INSERT INTO tab0 VALUES(7,31,72.30,'izlzr',31,65.52,'kdqwe')",
        "INSERT INTO tab0 VALUES(8,71,91.20,'lsxgr',50,79.83,'utprq')",
        "INSERT INTO tab0 VALUES(9,35,60.49,'geyvy',56,86.22,'trzrb')",
    ] {
        run(router, s).await;
    }
}

/// 谓词（slt_good_0.test:21242 原文）：首分支 col0 > 17 对全部 10 行为 true，
/// SQLite 语义 = 全删（label-empty 期望 0 行）。
const COMPLEX_PREDICATE: &str = "col0 > 17 OR (((((col3 = 13)) OR col3 = 96 AND col1 > 97.52 OR col0 < 44 OR col3 IN (86,57,72,38) AND col0 < 5 AND col1 >= 7.92 AND col0 <= 30 AND (col0 < 4) AND ((((((col4 > 8.68) OR col3 IS NULL))) AND (col3 >= 21) OR (col3 = 7 OR col3 >= 74 OR col4 < 16.60))) OR col0 < 31 AND (col0 <= 92) AND (col3 = 81) AND col0 < 80 AND col4 > 12.94 OR (((col1 > 88.3) OR col4 BETWEEN 68.2 AND 45.20 AND ((col3 >= 21)) AND col1 > 95.62))))) AND col3 >= 43 AND (col1 > 74.82 OR ((col0 > 17)))";

#[tokio::test]
async fn complex_or_delete_deletes_all_matching() {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let router = PksSqlRouter::new(db);
    setup_tab0(&router).await;

    run(&router, &format!("DELETE FROM tab0 WHERE {COMPLEX_PREDICATE}")).await;

    let remaining = run(&router, "SELECT pk FROM tab0 ORDER BY pk").await;
    assert!(
        remaining.is_empty(),
        "全部 10 行 col0>17 均为 true，DELETE 应全删；实际残留：{remaining:?}"
    );
}

/// 控制组：同谓词的 SELECT 应返回全部 10 行（读路径语义已正确）。
#[tokio::test]
async fn complex_or_select_matches_all_rows() {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let router = PksSqlRouter::new(db);
    setup_tab0(&router).await;

    let rows = run(&router, &format!("SELECT pk FROM tab0 WHERE {COMPLEX_PREDICATE} ORDER BY pk")).await;
    assert_eq!(rows.len(), 10, "SELECT 应命中全部 10 行（col0>17 恒真）");
}

/// 子集控制组：仅首分支（可下推形态）删除正确性。
#[tokio::test]
async fn simple_gt_delete_works() {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let router = PksSqlRouter::new(db);
    setup_tab0(&router).await;

    run(&router, "DELETE FROM tab0 WHERE col0 > 70").await;

    let remaining = run(&router, "SELECT pk FROM tab0 ORDER BY pk").await;
    // col0>70：pk=2(81) 与 pk=8(71) 两行被删
    assert_eq!(remaining.len(), 8, "col0>70 应删 pk=2/8 两行");
}

/// P3 验证：UPDATE SET 非常量表达式（DSQP 转译器报错）应回退 DataFusion
/// 完整求值，而非整条失败。
#[tokio::test]
async fn update_set_expression_falls_back_to_datafusion() {
    let db = Arc::new(pks_db::PksDb::open_memory().unwrap());
    let router = PksSqlRouter::new(db);
    setup_tab0(&router).await;

    // 列引用算术：col0 = col0 + 1
    run(&router, "UPDATE tab0 SET col0 = col0 + 1 WHERE pk = 0").await;
    let rows = run(&router, "SELECT col0 FROM tab0 WHERE pk = 0").await;
    assert_eq!(
        rows[0]["col0"], serde_json::json!(71),
        "col0+1 应从 70 变 71（DF 回退求值）"
    );

    // 常量运算：col3 = 7 * 6
    run(&router, "UPDATE tab0 SET col3 = 7 * 6 WHERE pk = 1").await;
    let rows = run(&router, "SELECT col3 FROM tab0 WHERE pk = 1").await;
    assert_eq!(rows[0]["col3"], serde_json::json!(42), "常量算术应正确求值");

    // 列间引用：col3 = col0（把 col0 的值抄给 col3）
    run(&router, "UPDATE tab0 SET col3 = col0 WHERE pk = 2").await;
    let rows = run(&router, "SELECT col3 FROM tab0 WHERE pk = 2").await;
    assert_eq!(rows[0]["col3"], serde_json::json!(81), "列间引用应正确求值");
}
