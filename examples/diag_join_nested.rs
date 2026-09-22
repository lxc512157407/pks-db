//! BATCH-28 join 条件空 21 条三簇形态引擎探针：
//! - A 簇（3-JOIN 链）：`t2 LEFT JOIN t3 INNER JOIN t4 INNER JOIN t5 ON cond`
//! - B 簇（LEFT 链中段挂 ON 后接 INNER）：`t5 LEFT JOIN t6 LEFT JOIN t7 ON x INNER JOIN t8 ON y`
//! - C 簇（已是嵌套形仍报错）：`t1 LEFT JOIN (t2 INNER JOIN t3 ON b<3 AND b=c)`
//!
//! 运行：`cargo run --example diag_join_nested --features sql-full`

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
        "CREATE TABLE t1 (a INT, b INT, c INT)",
        "CREATE TABLE t2 (a INT, b INT, c INT)",
        "CREATE TABLE t3 (a INT, b INT, c INT)",
        "CREATE TABLE t4 (a INT, b INT)",
        "CREATE TABLE t5 (a INT, b INT)",
        "CREATE TABLE t6 (a INT, b INT)",
        "CREATE TABLE t7 (a INT, b INT)",
        "CREATE TABLE t8 (a INT, b INT)",
        "INSERT INTO t1 VALUES (1,1,1),(2,2,2)",
        "INSERT INTO t2 VALUES (1,1,1),(2,2,2)",
        "INSERT INTO t3 VALUES (1,1,1)",
        "INSERT INTO t4 VALUES (1,1)",
        "INSERT INTO t5 VALUES (1,1)",
        "INSERT INTO t6 VALUES (1,1)",
        "INSERT INTO t7 VALUES (1,1)",
        "INSERT INTO t8 VALUES (1,1)",
    ] {
        if let Err(e) = run(&router, s).await {
            println!("SETUP 失败 {s}: {e}");
            return;
        }
    }

    let probes: &[(&str, &str)] = &[
        // B28-5 引擎复验：转换器改写后的三种终形态（环境恢复后补跑）
        (
            "K：转换器改写后的 A 簇终形态",
            "SELECT t2.a,t3.a,t4.a,t5.a FROM t2 LEFT JOIN (t3 INNER JOIN t4 ON t2.b=t4.b) ON TRUE",
        ),
        (
            "L：转换器改写后的 B 簇终形态",
            "SELECT t5.a,t6.a,t7.a,t8.a FROM t5 LEFT JOIN t6 ON TRUE LEFT JOIN t7 ON t7.a=1 INNER JOIN t8 ON (t5.b=t8.b)",
        ),
        (
            "M：C 簇终形态（嵌套+ON TRUE）",
            "SELECT a, b, c FROM t1 LEFT JOIN (t2 INNER JOIN t3 ON c < 3 and b = c) ON TRUE",
        ),
    ];

    for (tag, sql) in probes {
        match run(&router, sql).await {
            Ok(rows) => println!("[{tag}] OK {} 行: {:?}", rows.len(), rows),
            Err(e) => println!("[{tag}] ERR: {}", e.chars().take(200).collect::<String>()),
        }
    }
}
