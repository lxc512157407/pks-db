//! G-19：PIVOT / UNPIVOT 测试。
//!
//! 契约：sqlparser 能解析但 DataFusion 55 没有对应计划，透传必死；翻译层把它
//! 展开成 DF 已支持的形态后必须**结果正确**（不是"能跑就行"）：PIVOT 的分组
//! 与聚合值对、UNPIVOT 的行展开与 NULL 口径，各自都要对得上手工算的期望值。

#![cfg(test)]
use super::*;
use crate::auth::{Principal, scope_principal};
use serde_json::json;
use std::sync::Arc;

async fn exec(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, RouterError> {
    scope_principal(
        Some(Principal::super_admin("pivot")),
        async { router.execute(sql).await },
    )
    .await
}

/// 返回 JSON 行（统一 DSQP / DataFusion 结果形态）。
async fn rows(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    scope_principal(
        Some(Principal::super_admin("pivot")),
        async { router.execute_rows(sql).await },
    )
    .await
    .expect("execute_rows")
}

fn new_pair() -> (Arc<PksDb>, PksSqlRouter) {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    (db, router)
}

/// 建 sales(region, month, amount) 并插 4 行：北部两月各有一笔，南部只有一月。
async fn setup_sales(router: &PksSqlRouter) {
    exec(
        router,
        "CREATE TABLE sales (region TEXT, month TEXT, amount INTEGER)",
    )
    .await
    .expect("create");
    for (r, m, a) in [
        ("north", "jan", 10),
        ("north", "feb", 20),
        ("south", "jan", 30),
        ("north", "jan", 5),
    ] {
        exec(
            router,
            &format!("INSERT INTO sales (region, month, amount) VALUES ('{r}', '{m}', {a})"),
        )
        .await
        .expect("insert");
    }
}

#[tokio::test]
async fn pivot_aggregates_per_group_into_value_columns() {
    let (_db, router) = new_pair();
    setup_sales(&router).await;

    let got = rows(
        &router,
        "SELECT * FROM sales PIVOT (SUM(amount) FOR month IN ('jan', 'feb'))",
    )
    .await;
    assert_eq!(got.len(), 2, "按 region 分组应有 2 行: {got:?}");

    // 归集成 region → (jan, feb)，避免列序/行序耦合
    let mut m: std::collections::HashMap<String, (i64, Option<i64>)> =
        std::collections::HashMap::new();
    for r in &got {
        let region = r["region"].as_str().unwrap_or_default().to_string();
        let jan = r.get("jan").and_then(|v| v.as_i64()).unwrap_or_default();
        let feb = r.get("feb").and_then(|v| v.as_i64());
        m.insert(region, (jan, feb));
    }
    // north: jan 10+5=15, feb 20
    assert_eq!(m.get("north").map(|v| v.0), Some(15), "north jan 合计: {got:?}");
    assert_eq!(m.get("north").and_then(|v| v.1), Some(20), "north feb 合计: {got:?}");
    // south: jan 30, feb 无数据 → NULL
    assert_eq!(m.get("south").map(|v| v.0), Some(30), "south jan 合计: {got:?}");
    assert_eq!(m.get("south").and_then(|v| v.1), None, "south feb 应为 NULL: {got:?}");
}

#[tokio::test]
async fn pivot_honors_explicit_alias() {
    let (_db, router) = new_pair();
    setup_sales(&router).await;

    let got = rows(
        &router,
        "SELECT p.region, p.jan FROM sales PIVOT (SUM(amount) FOR month IN ('jan')) AS p",
    )
    .await;
    assert_eq!(got.len(), 2, "带别名的派生表仍按 region 分组: {got:?}");
    for r in &got {
        assert!(
            r.get("jan").is_some(),
            "别名限定的透视列必须可取: {got:?}"
        );
    }
}

#[tokio::test]
async fn pivot_with_default_on_null_fills_missing() {
    let (_db, router) = new_pair();
    setup_sales(&router).await;

    let got = rows(
        &router,
        "SELECT * FROM sales PIVOT (SUM(amount) FOR month IN ('feb') DEFAULT ON NULL (0))",
    )
    .await;
    for r in &got {
        let feb = r.get("feb").and_then(|v| v.as_i64());
        assert!(
            feb.is_some(),
            "DEFAULT ON NULL 必须把缺失透视值补成 0（不得留 NULL）: {got:?}"
        );
    }
    let south = got
        .iter()
        .find(|r| r["region"].as_str() == Some("south"))
        .expect("south 行");
    assert_eq!(south["feb"], json!(0), "south 无 feb 数据 → 补 0: {got:?}");
}

#[tokio::test]
async fn unpivot_expands_columns_into_rows() {
    let (_db, router) = new_pair();
    exec(&router, "CREATE TABLE t (id INTEGER, c1 INTEGER, c2 INTEGER)")
        .await
        .expect("create");
    exec(&router, "INSERT INTO t (id, c1, c2) VALUES (1, 10, 20)")
        .await
        .expect("insert");

    let got = rows(
        &router,
        "SELECT * FROM t UNPIVOT (val FOR key IN (c1, c2))",
    )
    .await;
    assert_eq!(got.len(), 2, "两列各展开一行: {got:?}");
    let mut pairs: Vec<(String, i64)> = got
        .iter()
        .map(|r| {
            (
                r["key"].as_str().unwrap_or_default().to_string(),
                r["val"].as_i64().unwrap_or_default(),
            )
        })
        .collect();
    pairs.sort();
    assert_eq!(
        pairs,
        vec![("c1".to_string(), 10), ("c2".to_string(), 20)],
        "UNPIVOT 应产出 (c1,10) 与 (c2,20)"
    );
}

#[tokio::test]
async fn unpivot_excludes_nulls_by_default() {
    let (_db, router) = new_pair();
    exec(&router, "CREATE TABLE t (id INTEGER, c1 INTEGER, c2 INTEGER)")
        .await
        .expect("create");
    exec(&router, "INSERT INTO t (id, c1, c2) VALUES (1, 10, NULL)")
        .await
        .expect("insert");

    // 默认 EXCLUDE NULLS（DuckDB/Snowflake 口径）：c2 为 NULL → 不产出行
    let got = rows(
        &router,
        "SELECT * FROM t UNPIVOT (val FOR key IN (c1, c2))",
    )
    .await;
    assert_eq!(got.len(), 1, "默认排除 NULL，只应剩 c1 一行: {got:?}");
    assert_eq!(got[0]["key"], json!("c1"));

    // INCLUDE NULLS 显式保留
    let inc = rows(
        &router,
        "SELECT * FROM t UNPIVOT INCLUDE NULLS (val FOR key IN (c1, c2))",
    )
    .await;
    assert_eq!(inc.len(), 2, "INCLUDE NULLS 应两行都在: {inc:?}");
}

#[tokio::test]
async fn pivot_dynamic_subquery_is_honestly_rejected() {
    let (_db, router) = new_pair();
    setup_sales(&router).await;

    // 动态 PIVOT（值列表来自子查询）需要运行时先取 DISTINCT 值再改写计划，
    // 本层不做半吊子实现——明确报错，而不是静默返回错误结果或假装成功。
    // （注：`IN ANY` 形态 sqlparser 0.62 尚不解析，故用可解析的子查询形态举证）
    let e = exec(
        &router,
        "SELECT * FROM sales PIVOT (SUM(amount) FOR month IN (SELECT month FROM sales))",
    )
    .await
    .expect_err("动态 PIVOT 必须诚实拒绝");
    let msg = e.to_string();
    assert!(
        msg.to_uppercase().contains("PIVOT"),
        "错误信息须点明 PIVOT: {msg}"
    );
}

#[tokio::test]
async fn pivot_over_derived_source_uses_inferred_columns() {
    let (_db, router) = new_pair();
    setup_sales(&router).await;

    // 派生表源：分组列经 DataFusion 逻辑规划推断（`SELECT * FROM (<源>)` 只
    // 规划不执行）。`s` 只暴露 region/month/amount 三列 → 分组列 = region。
    let got = rows(
        &router,
        "SELECT * FROM (SELECT * FROM sales) AS s PIVOT (SUM(amount) FOR month IN ('jan', 'feb'))",
    )
    .await;
    assert_eq!(got.len(), 2, "派生表源按推断列 region 分组应有 2 行: {got:?}");
    let mut m: std::collections::HashMap<String, (i64, Option<i64>)> =
        std::collections::HashMap::new();
    for r in &got {
        let region = r["region"].as_str().unwrap_or_default().to_string();
        let jan = r.get("jan").and_then(|v| v.as_i64()).unwrap_or_default();
        let feb = r.get("feb").and_then(|v| v.as_i64());
        m.insert(region, (jan, feb));
    }
    // 与直接表源的同款期望值：north 15/20，south 30/NULL
    assert_eq!(m.get("north").map(|v| v.0), Some(15), "north jan: {got:?}");
    assert_eq!(m.get("north").and_then(|v| v.1), Some(20), "north feb: {got:?}");
    assert_eq!(m.get("south").map(|v| v.0), Some(30), "south jan: {got:?}");
    assert_eq!(m.get("south").and_then(|v| v.1), None, "south feb NULL: {got:?}");
}

#[tokio::test]
async fn pivot_over_derived_source_with_projection_and_aggregation() {
    let (_db, router) = new_pair();
    setup_sales(&router).await;

    // 派生表内层带投影 + 聚合（物化月合计再透视）：推断列 = region, month, total
    // → 分组列 = region（total 是聚合参数列，被排除）。
    let got = rows(
        &router,
        "SELECT * FROM (SELECT region, month, SUM(amount) AS total FROM sales GROUP BY region, month) AS s \
         PIVOT (SUM(total) FOR month IN ('jan', 'feb'))",
    )
    .await;
    assert_eq!(got.len(), 2, "内层聚合后仍按 region 分组: {got:?}");
    let north = got
        .iter()
        .find(|r| r["region"].as_str() == Some("north"))
        .expect("north 行");
    assert_eq!(north["jan"], json!(15), "north jan = 10+5: {got:?}");
    assert_eq!(north["feb"], json!(20), "north feb = 20: {got:?}");
}

#[tokio::test]
async fn pivot_over_values_with_rename_uses_alias_not_ordinal() {
    let (_db, router) = new_pair();
    setup_sales(&router).await;

    // VALUES 源 + 列别名：推断列名须是显式别名 a/b/c，而不是 DF 的 column_1  序号名
    // ——序号名对用户不可引用，分组列 = {a, b, c} − 透视列 b − 聚合列 c = a。
    let got = rows(
        &router,
        "SELECT * FROM (SELECT * FROM (VALUES ('x', 'jan', 1), ('x', 'feb', 2)) AS t(a, b, c)) AS s \
         PIVOT (SUM(c) FOR b IN ('jan', 'feb'))",
    )
    .await;
    assert_eq!(got.len(), 1, "按别名列 a 分组应 1 行: {got:?}");
    assert_eq!(got[0]["a"], json!("x"));
    assert_eq!(got[0]["jan"], json!(1));
    assert_eq!(got[0]["feb"], json!(2));
}

#[tokio::test]
async fn unpivot_over_derived_source_expands_rows() {
    let (_db, router) = new_pair();
    setup_sales(&router).await;

    // UNPIVOT 派生表源：推断列 = region/month/amount → 保留列 = region, month
    let got = rows(
        &router,
        "SELECT * FROM (SELECT region, month, amount FROM sales WHERE region = 'north') AS s \
         UNPIVOT (v FOR k IN (amount))",
    )
    .await;
    assert_eq!(got.len(), 3, "north 三行各展开一行: {got:?}");
    assert!(
        got.iter().all(|r| r["region"] == json!("north")),
        "保留列 region 须透传: {got:?}"
    );
    assert!(got.iter().all(|r| r.get("v").is_some()), "值列 v 须存在: {got:?}");
}

#[tokio::test]
async fn pivot_derived_source_nested_pivot_is_expanded() {
    let (_db, router) = new_pair();
    setup_sales(&router).await;

    // PIVOT 套 PIVOT：内层先展开成派生表，外层再对其 PIVOT——列推断拿到的是
    // 内层展开结果的列（region, jan, feb），分组列 = region。
    let got = rows(
        &router,
        "SELECT * FROM (SELECT * FROM sales PIVOT (SUM(amount) FOR month IN ('jan', 'feb'))) AS s \
         PIVOT (MAX(jan) FOR feb IN (20))",
    )
    .await;
    assert!(!got.is_empty(), "嵌套 PIVOT 应可展开: {got:?}");
}

#[tokio::test]
async fn pivot_over_lateral_derived_source_is_honestly_rejected() {
    let (_db, router) = new_pair();
    setup_sales(&router).await;

    // 关联（lateral）派生源引用外层列，无法独立规划 → 诚实拒绝而非猜列。
    // 外层表别名 x 在内层引用：任何独立规划必报"找不到 x"。
    let e = exec(
        &router,
        "SELECT * FROM sales x PIVOT (SUM(amount) FOR month IN \
         ((SELECT month FROM sales s2 WHERE s2.region = x.region)))",
    )
    .await
    .expect_err("lateral 关联形态必须诚实拒绝");
    let msg = e.to_string();
    assert!(
        msg.to_uppercase().contains("PIVOT"),
        "错误信息须点明 PIVOT: {msg}"
    );
}

#[tokio::test]
async fn pivot_value_list_with_double_paren_subquery_is_rejected() {
    let (_db, router) = new_pair();
    setup_sales(&router).await;

    // 双括号 `IN ((SELECT …))` 绕过 parser 的 Subquery 分支、以嵌套表达式身份
    // 进入值列表——若放任会被嵌进 CASE WHEN 当标量比较（语义错误，多行子查询
    // 执行期才爆）。必须在展开点按动态 PIVOT 拒绝。
    let e = exec(
        &router,
        "SELECT * FROM sales PIVOT (SUM(amount) FOR month IN ((SELECT month FROM sales)))",
    )
    .await
    .expect_err("双括号子查询值源必须拒绝");
    let msg = e.to_string();
    assert!(
        msg.contains("PIVOT"),
        "错误信息须点明 PIVOT: {msg}"
    );
    assert!(
        msg.contains("IN (SELECT"),
        "错误信息须点明动态 PIVOT 语义: {msg}"
    );
}

#[tokio::test]
async fn non_pivot_queries_are_untouched() {
    // 无 PIVOT/UNPIVOT 的语句：翻译层必须整段跳过（零改写）
    let (_db, router) = new_pair();
    setup_sales(&router).await;
    let sql = "SELECT region, SUM(amount) AS s FROM sales GROUP BY region";
    let got = rows(&router, sql).await;
    assert_eq!(got.len(), 2, "普通聚合不受翻译层影响: {got:?}");

    let parsed = crate::sql_compat::parser::parse_sql(sql).expect("parse");
    assert!(
        !super::pivot::has_pivot_or_unpivot(&parsed[0]),
        "普通查询不得被判定为含 PIVOT"
    );
}

