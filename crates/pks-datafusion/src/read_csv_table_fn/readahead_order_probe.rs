#[tokio::test]
async fn single_file_row_number_order() {
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().unwrap());
    let ctx = crate::datafusion::context::PksSessionContext::new(&db);
    // 造 5000 行单列 csv
    let dir = std::env::temp_dir().join("ra_probe");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("ra.csv");
    let body: String = "i\n".to_string()
        + &(0..500_000).map(|i| format!("{i}\n")).collect::<String>();
    std::fs::write(&p, body).unwrap();
    let pstr = p.to_string_lossy().replace(char::from(92), "/");
    let sql = format!(
        "SELECT count(*) FROM (SELECT i, row_number() OVER () AS rn FROM read_csv('{pstr}')) WHERE i + 1 <> rn"
    );
    let df = ctx.session_context().sql(&sql).await.expect("plan");
    let out = ctx.sql(&sql).await.expect("run");
    let s = out
        .first()
        .map(|b| {
            use datafusion::arrow::array::Int64Array;
            let a = b.column(0).as_any().downcast_ref::<Int64Array>().unwrap();
            a.value(0).to_string()
        })
        .unwrap_or_default();
    assert_eq!(s, "0", "空 OVER row_number 必须保持读入序");
}
