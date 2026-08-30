//! plan38 后续：Q18 计划对比——PKS 262ms vs 地板 167ms 的税点定位。
//! 输出物理计划树 + 分相计时（scan/子查询 hash agg/join/最终 agg）。
//! 用法：cargo run --release --example q18_explain --features manual-bench,datafusion-integration -- <data_dir>
use std::time::Instant;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "benches/tpch_data/10".into());
    let db = pks_db::engine::PksDb::open_path_lazy(std::path::Path::new(&dir))
        .unwrap_or_else(|e| panic!("open 失败: {e:?}"));
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    let ctx = pks_db::datafusion::PksSessionContext::new(&db);

    let q18 = "SELECT c_name, c_custkey, o_orderkey, o_orderdate, o_totalprice,
       SUM(l_quantity) AS qty
FROM customer
JOIN orders ON c_custkey = o_custkey
JOIN lineitem ON l_orderkey = o_orderkey
WHERE o_orderkey IN (
    SELECT l_orderkey FROM lineitem
    GROUP BY l_orderkey HAVING SUM(l_quantity) > 300
)
GROUP BY c_name, c_custkey, o_orderkey, o_orderdate, o_totalprice
ORDER BY o_totalprice DESC, o_orderdate
LIMIT 100";

    rt.block_on(async {
        // EXPLAIN ANALYZE：逐算子耗时（定位 262ms vs 地板 167ms 的税点）
        // 注意：sql 通道不认聚合函数——走 DataFrame::explain（同解析器路径）
        let df = ctx.sql_dataframe(q18).await.expect("sql");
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
        let t = Instant::now();
        let df = ctx.sql_dataframe(q18).await.expect("sql");
        let batches = df.collect().await.expect("run");
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
        println!("全 Q18: {ms:.1}ms (返回 {rows} 行)");
    });
    let _ = db;
}
