#[tokio::test]
async fn many_bytes_rows() {
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().unwrap());
    let ctx = crate::datafusion::context::PksSessionContext::new(&db);
    let sql = "FROM read_csv('F:/datachain/pks-db/../pks-corpus/external/duckdb-data/csv/multidelimiter/many_bytes.csv', delim = '\\|', header = False)";
    if !std::path::Path::new(
        "F:/datachain/pks-db/../pks-corpus/external/duckdb-data/csv/multidelimiter/many_bytes.csv",
    )
    .is_file()
    {
        eprintln!("SKIP");
        return;
    }
    match ctx.sql(sql).await {
        Ok(b) => {
            let rows: usize = b.iter().map(|x| x.num_rows()).sum();
            let cols = b.first().map(|x| x.num_columns()).unwrap_or(0);
            // DuckDB 期望：8 行 4 列（trailing delimiter 末列 NULL；
            // header=False 大小写不敏感，首行是数据）
            assert_eq!((rows, cols), (8, 4), "many_bytes 行列数");
        }
        Err(e) => panic!("many_bytes 不应报错: {e}"),
    }
}
