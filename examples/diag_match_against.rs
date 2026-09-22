//! BATCH-29 探针：MATCH...AGAINST 改写 + match_against UDF 引擎端到端。
//! 语料契约（fulltext_order_by 23 ok 块）：投影分数/WHERE 过滤/ORDER BY 排序
//! 均不报错；error 块（UNION+ORDER BY MATCH 组合）保持报错。
//! 运行：`cargo run --example diag_match_against --features sql-full`

use pks_db::auth::{scope_principal, Principal};
use pks_db::PksDb;
use serde_json::Value;
use std::sync::Arc;

async fn run(router: &pks_db::datafusion::PksSqlRouter, sql: &str) -> Result<Vec<Value>, String> {
    let sql_owned = sql.to_string();
    scope_principal(Some(Principal::super_admin("diag")), async move {
        router.execute_rows(&sql_owned).await
    })
    .await
    .map_err(|e| e.to_string())
}

#[tokio::main]
async fn main() {
    let db = PksDb::open_memory().expect("open_memory");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));

    for s in [
        "CREATE TABLE t1 (a INT PRIMARY KEY, message VARCHAR(200))",
        "INSERT INTO t1 VALUES (1,'Testing'),(2,'table'),(3,'testbug'),(4,'steve'),(5,'is'),(6,'cool'),(7,'steve is cool')",
        "CREATE TABLE t3 (id INT PRIMARY KEY, name VARCHAR(100), betreff VARCHAR(100))",
        "INSERT INTO t3 VALUES (1,'string one','abc castle'),(2,'string two','xyz'),(3,'other','abc abcd')",
    ] {
        if let Err(e) = run(&router, s).await {
            println!("SETUP 失败 {s}: {e}");
            return;
        }
    }

    let probes: &[(&str, &str)] = &[
        // 语料原型：投影分数
        ("M1 投影自然语言", "SELECT a, MATCH (message) AGAINST ('steve') FROM t1 WHERE MATCH (message) AGAINST ('steve')"),
        ("M2 投影布尔", "SELECT a, MATCH (message) AGAINST ('steve' IN BOOLEAN MODE) FROM t1 WHERE MATCH (message) AGAINST ('steve' IN BOOLEAN MODE)"),
        ("M3 WHERE+ORDER BY", "SELECT a FROM t1 WHERE MATCH (message) AGAINST ('steve') ORDER BY a"),
        ("M4 前缀通配", "SELECT a, MATCH (message) AGAINST ('test*' IN BOOLEAN MODE) FROM t1 WHERE MATCH (message) AGAINST ('test*' IN BOOLEAN MODE)"),
        ("M5 多列布尔", "SELECT id FROM t3 WHERE MATCH(name, betreff) AGAINST('string' IN BOOLEAN MODE)"),
        ("M6 加号必含", "SELECT id, betreff FROM t3 WHERE MATCH(betreff) AGAINST('+castle' IN BOOLEAN MODE)"),
        // FORMAT 组合（语料 ok 块形态）
        ("M7 FORMAT 包裹", "SELECT a, FORMAT(MATCH (message) AGAINST ('steve'),6) FROM t1 WHERE MATCH (message) AGAINST ('steve') ORDER BY a DESC"),
    ];
    for (tag, sql) in probes {
        match run(&router, sql).await {
            Ok(rows) => println!("[{tag}] OK {} 行: {:?}", rows.len(), rows),
            Err(e) => println!("[{tag}] ERR: {}", e.chars().take(160).collect::<String>()),
        }
    }
}
