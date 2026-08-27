//! plan37 ②c 排障：v4d 数据集 lazy 扫描失败的最小复现。
//! 直接 lazy open 指定目录，扫 lineitem，打出完整错误链。

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "benches/tpch_data_v4d/50".into());
    let db = pks_db::engine::PksDb::open_path_lazy(std::path::Path::new(&dir))
        .unwrap_or_else(|e| panic!("open 失败: {e:?}"));
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    let ctx = pks_db::datafusion::PksSessionContext::new(&db);
    let out = rt.block_on(async {
        let df = ctx
            .sql_dataframe("SELECT l_returnflag, COUNT(*), SUM(l_quantity) FROM lineitem GROUP BY l_returnflag")
            .await?;
        df.collect().await
    });
    match out {
        Ok(batches) => {
            println!("batches: {}", batches.len());
            println!("✅ lineitem lazy 扫描通过");
        }
        Err(e) => {
            println!("❌ 扫描失败，完整错误链：");
            let mut src: Option<&dyn std::error::Error> = Some(&e);
            let mut depth = 0;
            while let Some(err) = src {
                println!("  {depth:>2}. {err}");
                src = err.source();
                depth += 1;
            }
            std::process::exit(1);
        }
    }
}
