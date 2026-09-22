//! BATCH-28 27-🔴-2 探针：tinyint NOT NULL 列 INSERT '127.5'（超范围）静默 NULL 化。
//! 语料实锤（round.slt）：INSERT 报 ok、SELECT 崩 "declared as non-nullable but
//! contains null"。MySQL 语义：严格模式拒、非严格截断；静默 NULL 是最坏路径。
//! 运行：`cargo run --example diag_out_of_range_insert --features sql-full`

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
        "CREATE TABLE t1 (sint8 tinyint not null)",
        "INSERT INTO t1 VALUES ('0.1')",
        "INSERT INTO t1 VALUES ('127.5')",
        "INSERT INTO t1 VALUES ('-128.5')",
        "INSERT INTO t1 VALUES ('999')",
        "INSERT INTO t1 VALUES (127)",
        "INSERT INTO t1 VALUES ('300')",
        "SELECT * FROM t1",
    ] {
        match run(&router, s).await {
            Ok(rows) => println!("[OK  ] {s} -> {} 行 {:?}", rows.len(), rows),
            Err(e) => println!("[ERR ] {s} -> {}", e.chars().take(160).collect::<String>()),
        }
    }
}
