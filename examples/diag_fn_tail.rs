//! BATCH-35 探针：函数长尾批量收编端到端（11 函数形态）。
#[cfg(feature = "sql-full")]
#[tokio::main]
async fn main() {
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

    let db = PksDb::open_memory().expect("open_memory");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));
    for s in [
        "SELECT sec_to_time(3020399), sec_to_time(-3020399), sec_to_time(3661)",
        "SELECT LAST_INSERT_ID()",
        "SELECT bit_count(7), bit_count(0), bit_count(255)",
        "SELECT microsecond('1997-12-31 23:59:59.000001')",
        "SELECT CHAR(65,66,67)",
        "SELECT elt(1,'a','b','c'), elt(0,'a','b'), elt(5,'a')",
        "SELECT make_set(3,'a','b','c'), make_set(5,'a','b','c')",
        "SELECT CONV('e251273eb74a8ee3', 16, 10), CONV(255, 10, 16), CONV('a', 16, 2)",
        "SELECT TIMESTAMPADD(SECOND, 1, CAST('2020-01-01 00:00:00' AS TIMESTAMP))",
        "SELECT STR_TO_DATE('01,5,2013','%d,%m,%Y')",
        "SELECT JSON_ARRAY(), JSON_ARRAY('a', 1, NULL)",
    ] {
        match run(&router, s).await {
            Ok(rows) => println!("[OK  ] {s} -> {:?}", rows),
            Err(e) => println!("[ERR ] {s} -> {}", e.chars().take(130).collect::<String>()),
        }
    }
}
