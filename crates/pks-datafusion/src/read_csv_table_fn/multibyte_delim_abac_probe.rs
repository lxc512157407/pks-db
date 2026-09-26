#[tokio::test]
async fn abac_copy_from_three_cols() {
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().unwrap());
    let router = crate::router::PksSqlRouter::new(std::sync::Arc::clone(&db));
    router
        .execute("CREATE TABLE abac_tbl (a VARCHAR, b VARCHAR, c VARCHAR)")
        .await
        .expect("create");
    let sql = "COPY abac_tbl FROM 'F:/datachain/pks-db/../pks-corpus/external/duckdb-data/csv/multidelimiter/abac.csv' (DELIMITER 'ABAC', AUTO_DETECT FALSE)";
    if !std::path::Path::new(
        "F:/datachain/pks-db/../pks-corpus/external/duckdb-data/csv/multidelimiter/abac.csv",
    )
    .is_file()
    {
        eprintln!("SKIP（语料缺失）");
        return;
    }
    router.execute_rows(sql).await.expect("copy");
    let rows = router.execute_rows("SELECT * FROM abac_tbl").await.expect("select");
    // DuckDB 期望：AB | ABAB | NULL（3 列，哨兵切分 + auto_detect=false
    // 不吃行）
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["a"], "AB", "{rows:?}");
    assert_eq!(rows[0]["b"], "ABAB", "{rows:?}");
    assert!(rows[0].get("c").map(|v| v.is_null()).unwrap_or(false), "{rows:?}");
}
