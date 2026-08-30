//! plan39 后续：Q7/Q8/Q9 计划对比——三题引擎税大头（Q7 182ms / Q9 222ms / Q8 3.4x 地板）。
//! 输出物理计划树 + EXPLAIN ANALYZE 逐算子指标 + 端到端计时。
//! 用法：cargo run --release --example q789_explain --features manual-bench,datafusion-integration -- <data_dir>
use std::time::Instant;

fn print_batches(batches: &[datafusion::arrow::record_batch::RecordBatch]) {
    use datafusion::arrow::array::Array;
    use datafusion::arrow::util::display::array_value_to_string;
    for b in batches {
        for i in 0..b.num_rows() {
            let v = b
                .columns()
                .iter()
                .map(|c| array_value_to_string(c, i).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(" | ");
            println!("  {v}");
        }
    }
}

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "benches/tpch_data/10".into());
    let db = pks_db::engine::PksDb::open_path_lazy(std::path::Path::new(&dir))
        .unwrap_or_else(|e| panic!("open 失败: {e:?}"));
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    let ctx = pks_db::datafusion::PksSessionContext::new(&db);

    let q7 = "SELECT supp_nation, cust_nation, l_year, SUM(volume) AS revenue
FROM (
  SELECT n1.n_name AS supp_nation, n2.n_name AS cust_nation,
         EXTRACT(year FROM l_shipdate) AS l_year,
         l_extendedprice * (1 - l_discount) AS volume
  FROM supplier, lineitem, orders, customer, nation n1, nation n2
  WHERE s_suppkey = l_suppkey
    AND o_orderkey = l_orderkey
    AND c_custkey = o_custkey
    AND s_nationkey = n1.n_nationkey
    AND c_nationkey = n2.n_nationkey
    AND ((n1.n_name = 'FRANCE' AND n2.n_name = 'GERMANY')
      OR (n1.n_name = 'GERMANY' AND n2.n_name = 'FRANCE'))
    AND l_shipdate BETWEEN DATE '1995-01-01' AND DATE '1996-12-31')
GROUP BY supp_nation, cust_nation, l_year
ORDER BY supp_nation, cust_nation, l_year";

    // 字面量与 benches/tpch_bench.rs Q8_SQL 对齐（Type_0，非规范 ECONOMY ANODIZED STEEL）
    let q8 = "SELECT o_year,
       SUM(CASE WHEN nation = 'BRAZIL' THEN volume ELSE 0 END) / SUM(volume) AS mkt_share
FROM (
  SELECT EXTRACT(year FROM o_orderdate) AS o_year,
         l_extendedprice * (1 - l_discount) AS volume,
         n2.n_name AS nation
  FROM part
  JOIN lineitem ON p_partkey = l_partkey
  JOIN supplier ON l_suppkey = l_suppkey
  JOIN orders ON l_orderkey = o_orderkey
  JOIN customer ON o_custkey = c_custkey
  JOIN nation n1 ON c_nationkey = n1.n_nationkey
  JOIN nation n2 ON s_nationkey = n2.n_nationkey
  JOIN region ON n1.n_regionkey = r_regionkey
  WHERE r_name = 'AMERICA'
    AND p_type = 'Type_0'
    AND o_orderdate BETWEEN DATE '1995-01-01' AND DATE '1996-12-31') AS all_nations
GROUP BY o_year
ORDER BY o_year";

    let q9 = "SELECT nation, o_year, SUM(amount) AS sum_profit
FROM (
  SELECT n_name AS nation, EXTRACT(year FROM o_orderdate) AS o_year,
         l_extendedprice * (1 - l_discount) - ps_supplycost * l_quantity AS amount
  FROM part, supplier, lineitem, partsupp, orders, nation
  WHERE s_suppkey = l_suppkey
    AND ps_suppkey = l_suppkey
    AND ps_partkey = l_partkey
    AND p_partkey = l_partkey
    AND o_orderkey = l_orderkey
    AND s_nationkey = n_nationkey) AS profit
GROUP BY nation, o_year
ORDER BY nation, o_year DESC";

    rt.block_on(async {
        for (name, sql) in [("Q7", q7), ("Q8", q8), ("Q9", q9)] {
            println!("════════ {name} 物理计划 ════════");
            let df = ctx.sql_dataframe(sql).await.expect("sql");
            let plan = df.clone().create_physical_plan().await.expect("physical plan");
            println!("{plan:?}");
            let explained = df
                .clone()
                .explain(false, true)
                .expect("explain")
                .collect()
                .await
                .expect("collect explain");
            println!("── EXPLAIN ANALYZE ──");
            print_batches(&explained);
            let t = Instant::now();
            let batches = df.collect().await.expect("run");
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
            println!("── {name} 端到端: {ms:.1}ms (返回 {rows} 行)");
        }
    });
    let _ = db;
}
