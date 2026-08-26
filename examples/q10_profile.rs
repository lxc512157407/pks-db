//! Q10/Q19 剖析工具（plan37 P1-1 前置）——对已物化数据集跑 EXPLAIN ANALYZE，
//! 拿到 join 构建/聚合/扫描的逐算子耗时分解，定位 SF 大档下的真实瓶颈。
//!
//! 用法（夜间窗口）：
//!   cargo run --release --example q10_profile --features manual-bench -- <数据集目录>
//!   例：cargo run --release --example q10_profile --features manual-bench -- benches/tpch_data/50
//!
//! 说明：不依赖 tpch_bench.rs（plan25 禁触），独立开库（lazy）直接走
//! PksSessionContext；输出 DataFusion EXPLAIN ANALYZE 文本 + 各查询墙钟。
//! Q10/Q19 的 SQL 与 bench 口径一致（TPC-H 等价改写版）。

use pks_db::datafusion::PksSessionContext;
use pks_db::engine::PksDb;

const Q10: &str = r#"
SELECT c_custkey, c_name,
       SUM(l_extendedprice * (1 - l_discount)) AS revenue
FROM customer
JOIN orders ON c_custkey = o_custkey
JOIN lineitem ON l_orderkey = o_orderkey
JOIN nation ON c_nationkey = n_nationkey
WHERE l_returnflag = 'R'
  AND o_orderdate >= '1994-01-01'
GROUP BY c_custkey, c_name
ORDER BY revenue DESC
LIMIT 20"#;

const Q19: &str = r#"
SELECT SUM(l_extendedprice * (1 - l_discount)) AS revenue
FROM lineitem
JOIN part ON l_partkey = p_partkey
WHERE (p_brand = 'Brand#01' AND p_container IN ('Container_00','Container_01')
       AND l_quantity >= 1 AND l_quantity <= 11 AND p_size BETWEEN 1 AND 5
       AND l_shipmode IN ('TRUCK','MAIL') AND l_shipinstruct = 'DELIVER IN PERSON')
   OR (p_brand = 'Brand#02' AND p_container IN ('Container_02','Container_03')
       AND l_quantity >= 10 AND l_quantity <= 20 AND p_size BETWEEN 1 AND 10
       AND l_shipmode IN ('TRUCK','MAIL') AND l_shipinstruct = 'DELIVER IN PERSON')
   OR (p_brand = 'Brand#03' AND p_container IN ('Container_04','Container_00')
       AND l_quantity >= 20 AND l_quantity <= 30 AND p_size BETWEEN 1 AND 15
       AND l_shipmode IN ('TRUCK','MAIL') AND l_shipinstruct = 'DELIVER IN PERSON')"#;

#[tokio::main]
async fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "benches/tpch_data/50".to_string());
    let db = PksDb::open_path_lazy(std::path::Path::new(&dir)).expect("open dataset (lazy)");
    let ctx = PksSessionContext::new(&db);

    for (name, sql) in [("Q10", Q10), ("Q19", Q19)] {
        println!("════════ {name} ════════");
        let t0 = std::time::Instant::now();
        match ctx.sql(sql).await {
            Ok(batches) => {
                let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
                println!("  结果 {rows} 行 in {:.2}s", t0.elapsed().as_secs_f64());
            }
            Err(e) => println!("  执行失败: {e}"),
        }
        // EXPLAIN（逻辑+物理两档）
        for mode in ["", "ANALYZE"] {
            let stmt = format!("EXPLAIN {mode} {sql}");
            if let Ok(batches) = ctx.sql(&stmt).await {
                {
                    for b in batches {
                        let col = b.column(0);
                        for i in 0..b.num_rows() {
                            let v = datafusion::arrow::util::display::array_value_to_string(
                                col, i,
                            )
                            .unwrap_or_default();
                            println!("  {v}");
                        }
                    }
                }
            }
        }
        println!();
    }
}
