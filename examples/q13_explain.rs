//! 二十四期侦察：Q13 计划对比——PKS 37.7ms vs 地板 12.5ms 的 3.02× 税点定位。
//! Q13 形态：双层 GROUP BY（c_custkey 先聚 → c_count 再聚）+ LEFT JOIN +
//! o_comment NOT LIKE '%special%requests%'（中缀 NOT LIKE——plan44 W4 已证
//! 不可字典序剪枝）。输出物理计划树 + 逐算子耗时（EXPLAIN ANALYZE）。
//! 用法：cargo run --release --example q13_explain --features manual-bench,datafusion-integration -- <data_dir>
fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "benches/tpch_data/10".into());
    let db = pks_db::engine::PksDb::open_path_lazy(std::path::Path::new(&dir))
        .unwrap_or_else(|e| panic!("open 失败: {e:?}"));
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    let ctx = pks_db::datafusion::PksSessionContext::new(&db);

    let q13 = "SELECT c_count, COUNT(*) AS custdist
FROM (
    SELECT c_custkey, COUNT(o_orderkey) AS c_count
    FROM customer
    LEFT OUTER JOIN orders ON c_custkey = o_custkey
      AND o_comment NOT LIKE '%special%requests%'
    GROUP BY c_custkey
) AS c_orders
GROUP BY c_count
ORDER BY custdist DESC, c_count DESC";

    rt.block_on(async {
        let df = ctx.sql_dataframe(q13).await.expect("sql");
        let explained = df
            .clone()
            .explain(false, true)
            .expect("explain")
            .collect()
            .await
            .expect("collect explain");
        for b in &explained {
            use datafusion::arrow::array::{Array, StringArray};
            use datafusion::arrow::util::display::array_value_to_string;
            for i in 0..b.num_rows() {
                let v = b
                    .columns()
                    .iter()
                    .map(|c| array_value_to_string(c, i).unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join(" | ");
                println!("{v}");
            }
        }
        println!("═══════════════════════════════════════");
        for round in 0..3 {
            let t = Instant::now();
            let df = ctx.sql_dataframe(q13).await.expect("sql");
            let batches = df.collect().await.expect("run");
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
            println!("Q13 第{round}轮: {ms:.1}ms (返回 {rows} 行)");
        }
    });
    use std::time::Instant;
    let _ = db;
}
