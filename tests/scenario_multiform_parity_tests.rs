//! plan66 S5 场景 6/6：多形态（嵌入式 vs HTTP 双入口）——同一 SQL 结果一致。
//!
//! 对拍口径：同一条 SQL 分别经
//! ① 嵌入式 `PksSqlRouter::execute_rows`（进程内）；
//! ② HTTP `/api/sql` 入口 `handle_sql_post`（`mcp::sql_http_handler`，服务形态）
//! 执行，结果多重集必须逐行一致（行按 JSON 键序规范化后排序比较）。
//!
//! 人核验锚点（手工推导，不跑引擎取输出）：
//! - 聚合锚点：5 行员工、SUM(salary)=100+90+80+70+NULL=340（SUM 忽略 NULL）。
//! - MySQL 方言语句（反引号）在两入口同样可解析（方言 fallback 不依赖部署形态）。
//! - LIMIT / JOIN / GROUP BY / IFNULL 在双入口同语义。

#![cfg(feature = "datafusion-integration")]

use std::sync::Arc;

use pks_db::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth;
use pks_db::datafusion::PksSqlRouter;
use pks_db::engine::PksDbBuilder;
use pks_db::mcp::sql_http_handler::handle_sql_post;
use pks_db::sql_compat::{SqlRequest, SqlResponse};

async fn http_sql(db: &Arc<PksDb>, sql: &str) -> SqlResponse {
    let db = Arc::clone(db);
    let sql = sql.to_string();
    scope_with_auth(Some(Principal::super_admin("scenario-s5f")), None, async move {
        handle_sql_post(SqlRequest { sql, transaction_id: None }, &db).await
    })
    .await
}

/// 多重集规范化：行内按 key 排序，再对行排序（消除键序/行序噪声，
/// 但保留行内容精确性——比 JSON 字符串直接比较严格）。
fn canon(rows: &[serde_json::Value]) -> Vec<String> {
    let mut out: Vec<String> = rows
        .iter()
        .map(|r| {
            let map: std::collections::BTreeMap<String, serde_json::Value> = r
                .as_object()
                .unwrap_or_else(|| panic!("行不是 JSON 对象: {r}"))
                .clone()
                .into_iter()
                .collect();
            serde_json::to_string(&map).expect("行序列化")
        })
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn embedded_and_http_agree_on_same_sql() {
    let db = Arc::new(PksDbBuilder::memory().build().expect("build memory db"));

    // 种子数据（走 HTTP 入口，等价于服务形态建库；期望值按 SQL 语义手工推导）
    for sql in [
        "CREATE TABLE mf_dept (id BIGINT PRIMARY KEY, name VARCHAR)",
        "CREATE TABLE mf_emp (id BIGINT PRIMARY KEY, name VARCHAR, dept_id BIGINT, salary BIGINT)",
        "INSERT INTO mf_dept VALUES (1, 'eng'), (2, 'sales')",
        "INSERT INTO mf_emp VALUES (1, 'alice', 1, 100), (2, 'bob', 1, 90), (3, 'carol', 2, 80), (4, 'dave', 2, 70), (5, 'eve', 2, NULL)",
    ] {
        let resp = http_sql(&db, sql).await;
        assert!(resp.success, "种子语句失败（{sql}）: {:?}", resp.message);
    }

    let router = PksSqlRouter::new(Arc::clone(&db));
    let battery = [
        // 投影 + 过滤 + 排序
        "SELECT id, name FROM mf_emp WHERE salary >= 90 ORDER BY id",
        // 聚合（含 NULL 忽略语义）
        "SELECT COUNT(*) AS n, SUM(salary) AS total FROM mf_emp",
        // JOIN + GROUP BY + 别名
        "SELECT d.name AS dept, COUNT(*) AS n FROM mf_emp e JOIN mf_dept d ON e.dept_id = d.id GROUP BY d.name ORDER BY dept",
        // LIMIT 下推
        "SELECT name FROM mf_emp WHERE dept_id = 2 ORDER BY name LIMIT 1",
        // IFNULL（MySQL 函数）
        "SELECT name, IFNULL(salary, 0) AS s FROM mf_emp WHERE id = 5",
        // MySQL 方言标识符（反引号）——两入口共用同一 parser fallback
        "SELECT `name` FROM `mf_emp` WHERE `id` = 1",
        // 无表表达式
        "SELECT 'x' AS tag, 1 + 1 AS two",
    ];

    for sql in battery {
        let embedded: Vec<serde_json::Value> = {
            let router = &router;
            scope_with_auth(
                Some(Principal::super_admin("scenario-s5f")),
                None,
                async move { router.execute_rows(sql).await },
            )
            .await
            .unwrap_or_else(|e| panic!("嵌入式入口失败（{sql}）: {e:?}"))
        };
        let http = http_sql(&db, sql).await;
        assert!(http.success, "HTTP 入口失败（{sql}）: {:?}", http.message);
        assert_eq!(
            canon(&embedded),
            canon(&http.rows),
            "同一 SQL 双入口结果必须一致: {sql}"
        );
    }

    // 人核验锚点：聚合绝对值（手工推导：5 行、100+90+80+70=340，NULL 不参与 SUM）
    let aggregate = http_sql(
        &db,
        "SELECT COUNT(*) AS n, SUM(salary) AS total FROM mf_emp",
    )
    .await;
    assert!(aggregate.success);
    assert_eq!(aggregate.rows.len(), 1);
    assert_eq!(
        aggregate.rows[0].get("n").and_then(|v| v.as_i64()),
        Some(5),
        "COUNT(*) 锚点"
    );
    assert_eq!(
        aggregate.rows[0].get("total").and_then(|v| v.as_i64()),
        Some(340),
        "SUM(salary) 锚点（NULL 忽略）"
    );
}
