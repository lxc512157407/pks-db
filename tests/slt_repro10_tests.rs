// 复现#10：DELETE FROM tab0 WHERE col4 > 74.32（FLOAT 列纯范围单条件）多删行
// slt_good_4:110 实锤：col4=[17.76,53.1,23.3,51.61,82.26,44.1,14.24,79.0,96.23,58.78]
// >74.32 应删 {4,7,8}；我们多删 1,2,9 → 剩 [0,3,5,6] 而非 [0,1,2,3,5,6,9]
#![cfg(feature = "sql-full")]

use std::sync::Arc;
use pks_db::PksDb;
use pks_db::datafusion::PksSqlRouter;

async fn run(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    let sql_owned = sql.to_string();
    let r = &router;
    pks_db::auth::scope_principal(
        Some(pks_db::auth::Principal::super_admin("repro")),
        async move { r.execute_rows(&sql_owned).await },
    )
    .await
    .expect(sql)
}

fn pks(rows: &[serde_json::Value]) -> Vec<i64> {
    let mut v: Vec<i64> = rows.iter().filter_map(|r| r.get("pk").and_then(|x| x.as_i64())).collect();
    v.sort_unstable();
    v
}

#[tokio::test]
async fn delete_float_range_repro() {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let router = PksSqlRouter::new(db);
    for s in [
        "CREATE TABLE tab0(pk INTEGER PRIMARY KEY, col0 INTEGER, col1 FLOAT, col2 VARCHAR, col3 INTEGER, col4 FLOAT, col5 VARCHAR)",
        "INSERT INTO tab0 VALUES(0,18,80.27,'pxjqd',62,17.76,'guokq')",
        "INSERT INTO tab0 VALUES(1,60,79.57,'wszfy',16,53.1,'tshsr')",
        "INSERT INTO tab0 VALUES(2,70,90.52,'qcckm',52,23.30,'kfjfo')",
        "INSERT INTO tab0 VALUES(3,16,86.59,'ndqkq',22,51.61,'fvkll')",
        "INSERT INTO tab0 VALUES(4,87,81.5,'uxrfz',3,82.26,'heuek')",
        "INSERT INTO tab0 VALUES(5,4,89.3,'bpzth',11,44.1,'kbmsa')",
        "INSERT INTO tab0 VALUES(6,31,96.72,'tqozd',15,14.24,'mopba')",
        "INSERT INTO tab0 VALUES(7,90,11.45,'aulcn',44,79.0,'hdxvw')",
        "INSERT INTO tab0 VALUES(8,75,37.81,'zgfop',5,96.23,'dvron')",
        "INSERT INTO tab0 VALUES(9,58,29.82,'swohd',94,58.78,'liawv')",
    ] {
        run(&router, s).await;
    }

    // SELECT 对照（删前）
    let before = pks(&run(&router, "SELECT pk FROM tab0 WHERE col4 > 74.32").await);
    println!("[repro10] SELECT col4 > 74.32 → {:?}（期望 [4,7,8]）", before);
    assert_eq!(before, vec![4, 7, 8]);

    run(&router, "DELETE FROM tab0 WHERE col4 > 74.32").await;

    let after = pks(&run(&router, "SELECT pk FROM tab0").await);
    println!("[repro10] DELETE 后余量 → {:?}（期望 [0,1,2,3,5,6,9]）", after);
    assert_eq!(after, vec![0, 1, 2, 3, 5, 6, 9]);
}
