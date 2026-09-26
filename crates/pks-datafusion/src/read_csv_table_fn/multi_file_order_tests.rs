use super::*;

/// 多文件 read_csv 数组的行序保持（readahead 语料根因回归）。
/// DuckDB 语义：read_csv([f0,f1]) 按数组顺序输出行，row_number() OVER ()
/// 与 i+1 对齐。UDTF 逐文件按序 extend all_batches，任何跨文件重排都会使
/// `i + 1 <> rn` 计数非零——SLT readahead 前置语句同构。
#[cfg(all(test, feature = "sql-compat"))]
#[tokio::test]
async fn multi_file_read_csv_row_order_preserved() {
    let dir = std::env::temp_dir().join("pks_probe_mf_order");
    std::fs::create_dir_all(&dir).unwrap();
    // 语料同构：4 文件由 COPY (SELECT range AS i FROM range(...)) TO 产出
    //（与 SLT 前置语句完全一致——COPY 引擎的输出形态与手写 csv 不同）
    let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open"));
    let router = crate::router::PksSqlRouter::new(std::sync::Arc::clone(&db));
    let mut paths_csv = Vec::new();
    for fi in 0..4 {
        let fname = format!("ra_{fi}.csv");
        let f = dir.join(&fname);
        paths_csv.push(f.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"));
        let sql = format!(
            "COPY (SELECT range AS i FROM range({}, {})) TO '{}' (FORMAT csv)",
            fi * 1_000, (fi + 1) * 1_000,
            paths_csv[fi]
        );
        router.execute(&sql).await.expect("copy to");
    }
    // SLT 同款相对路径形态：count(*) + 子查询 + WHERE（聚合路径）
    let rel_list = (0..4)
        .map(|fi| format!("'target/slt-ext-tmp/probe_ra_{fi}.csv'"))
        .collect::<Vec<_>>()
        .join(", ");
    for fi in 0..4 {
        let src = std::path::Path::new(&paths_csv[fi]);
        let dst = format!("target/slt-ext-tmp/probe_ra_{fi}.csv");
        std::fs::create_dir_all(std::path::Path::new(&dst).parent().unwrap()).unwrap();
        std::fs::copy(src, &dst).unwrap();
    }
    let rel_sql = format!(
        "SELECT count(*) FROM (SELECT i, row_number() OVER () AS rn FROM read_csv([{rel_list}])) WHERE i + 1 <> rn"
    );
    let rel_rows = router.execute_rows(&rel_sql).await.expect("rel sql");
    let bad = rel_rows
        .first()
        .and_then(|r| r.as_object().and_then(|o| o.values().next().cloned()))
        .and_then(|v| v.as_i64())
        .unwrap_or(-1);
    assert_eq!(bad, 0, "row_number 必须与文件序对齐（i+1）");
}

/// readahead 大文件行序（csv_readahead_single_file 语料复现探针）：
/// 50 万行单文件 + row_number() OVER ()，与 SLT 同构的 1/50 采样检查。
/// buffer_size=65536（语料参数）与本参数无关（UDTF 忽略之）——失败机制
/// 待本探针定位（rows 与 batch 划分）。
#[cfg(all(test, feature = "sql-compat"))]
#[tokio::test]
async fn probe_readahead_large_single_file_row_order() {
    use std::io::Write as _;
    use datafusion::catalog::TableFunctionImpl as _;
    let dir = std::env::temp_dir().join("pks_probe_ra_large");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("ra_big.csv");
    {
        let mut w = std::io::BufWriter::new(std::fs::File::create(&f).unwrap());
        writeln!(w, "i").unwrap();
        for i in 0..500_000u64 {
            writeln!(w, "{i}").unwrap();
        }
    }
    let path = f.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    let path2 = path.clone();
    let state = datafusion::execution::session_state::SessionStateBuilder::new()
        .with_default_features()
        .build();
    let exprs = vec![Expr::Literal(
        datafusion::common::ScalarValue::Utf8(Some(path2)),
        None,
    )];
    let provider = ReadCsvFunc
        .call_with_args(TableFunctionArgs::new(&exprs, &state))
        .expect("call");
    let plan = provider.scan(&state, None, &[], None).await.unwrap();
    let batches = datafusion::physical_plan::collect(plan, state.task_ctx())
        .await
        .unwrap();
    // 逐批检查 i 连续递增（批间首尾衔接：期望值跨批连续）
    let mut expect_next: u64 = 0;
    let mut bad_batches = 0usize;
    let mut total: u64 = 0;
    for b in &batches {
        let col = b.column(0);
        let as_i64 = col.as_any().downcast_ref::<datafusion::arrow::array::Int64Array>();
        let as_str = col.as_any().downcast_ref::<datafusion::arrow::array::StringArray>();
        let mut first_bad: Option<u64> = None;
        if let Some(a) = as_i64 {
            for r in 0..a.len() {
                let v = a.value(r) as u64;
                if v != expect_next && first_bad.is_none() {
                    first_bad = Some(v);
                }
                expect_next += 1;
            }
            total += a.len() as u64;
        } else if let Some(a) = as_str {
            use datafusion::arrow::array::Array as _;
            for r in 0..a.len() {
                let v: u64 = a.value(r).parse().unwrap();
                if v != expect_next && first_bad.is_none() {
                    first_bad = Some(v);
                }
                expect_next += 1;
            }
            total += a.len() as u64;
        }
        if first_bad.is_some() {
            bad_batches += 1;
        }
    }
    eprintln!(
        "[PROBE-RA] batches={} total={} bad_batches={bad_batches} final_next={expect_next}",
        batches.len(),
        total
    );
    assert_eq!(bad_batches, 0, "批间行序必须严格递增");
    assert_eq!(total, 500_000);

    eprintln!(
        "[PROBE-RA] batches={} total={} bad_batches={bad_batches} final_next={expect_next}",
        batches.len(),
        total
    );
    assert_eq!(bad_batches, 0, "批间行序必须严格递增");
    assert_eq!(total, 500_000);
}
