//! BATCH-38 探针：INSERT DEFAULT VALUES 替代形态在 DF 的接受度。
#[cfg(feature = "sql-full")]
#[tokio::main]
async fn main() {
    use pks_db::auth::{scope_principal, Principal};
    use pks_db::PksDb;
    use std::sync::Arc;

    async fn run(router: &pks_db::datafusion::PksSqlRouter, sql: &str) -> Result<Vec<serde_json::Value>, String> {
        let sql_owned = sql.to_string();
        scope_principal(Some(Principal::super_admin("diag")), async move {
            router.execute_rows(&sql_owned).await
        })
        .await
        .map_err(|e| e.to_string())
    }

    let db = PksDb::open_memory().expect("open_memory");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));
    let _ = run(&router, "CREATE TABLE t1 (a INT)").await;
    for s in [
        "INSERT INTO t1 DEFAULT VALUES",
        "INSERT INTO t1 () VALUES ()",
        "INSERT INTO t1 SELECT * FROM t1 WHERE 1=0",
    ] {
        match run(&router, s).await {
            Ok(_) => println!("[OK  ] {s}"),
            Err(e) => println!("[ERR ] {s} -> {}", e.chars().take(110).collect::<String>()),
        }
    }
}
