//! Q7 形状税归因（2026-09-23）：bench 版 SQL（JOIN ON 链、无 shipdate WHERE）
//! vs 探针版（逗号 join + BETWEEN）计划对比——两形式实测 112.1ms vs 50.8ms，
//! 同数据同 SF=10 新帧。输出两版物理计划关键差异。
//! 用法：cargo run --release --example diag_q7_form --features manual-bench,datafusion-integration -- benches/tpch_data/10
use std::time::Instant;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "benches/tpch_data/10".into());
    let db = pks_db::engine::PksDb::open_path_lazy(std::path::Path::new(&dir))
        .unwrap_or_else(|e| panic!("open 失败: {e:?}"));
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    let ctx = pks_db::datafusion::PksSessionContext::new(&db);

    // bench 版（benches/tpch_bench.rs Q7_SQL 原文）
    let bench_form = "SELECT supp_nation, cust_nation, l_year, \
SUM(volume) AS revenue \
FROM ( \
    SELECT n1.n_name AS supp_nation, \
           n2.n_name AS cust_nation, \
           EXTRACT(YEAR FROM l_shipdate) AS l_year, \
           l_extendedprice * (1 - l_discount) AS volume \
    FROM supplier \
    JOIN lineitem ON s_suppkey = l_suppkey \
    JOIN orders ON l_orderkey = o_orderkey \
    JOIN customer ON o_custkey = c_custkey \
    JOIN nation n1 ON s_nationkey = n1.n_nationkey \
    JOIN nation n2 ON c_nationkey = n2.n_nationkey \
    WHERE (n1.n_name = 'FRANCE' AND n2.n_name = 'GERMANY') \
       OR (n1.n_name = 'GERMANY' AND n2.n_name = 'FRANCE') \
) AS shipping \
GROUP BY supp_nation, cust_nation, l_year \
ORDER BY supp_nation, cust_nation, l_year";

    for (label, sql) in [
        ("bench 形式（现状，无日期谓词）", bench_form.to_string()),
        (
            "规范 Q7（补日期谓词）",
            bench_form.replace(
                "OR (n1.n_name = 'GERMANY' AND n2.n_name = 'FRANCE')",
                "OR (n1.n_name = 'GERMANY' AND n2.n_name = 'FRANCE') \
       AND l_shipdate BETWEEN DATE '1995-01-01' AND DATE '1996-12-31'",
            ),
        ),
        (
            "规范 Q7 + OR→UNION ALL 改写",
            // 互斥分支拆 UNION ALL：FRANCE→GERMANY 与 GERMANY→FRANCE 各自下推
            format!(
                "SELECT supp_nation, cust_nation, l_year, SUM(volume) AS revenue \
FROM ( \
    SELECT n1.n_name AS supp_nation, n2.n_name AS cust_nation, \
           EXTRACT(YEAR FROM l_shipdate) AS l_year, \
           l_extendedprice * (1 - l_discount) AS volume \
    FROM supplier \
    JOIN lineitem ON s_suppkey = l_suppkey \
    JOIN orders ON l_orderkey = o_orderkey \
    JOIN customer ON o_custkey = c_custkey \
    JOIN nation n1 ON s_nationkey = n1.n_nationkey \
    JOIN nation n2 ON c_nationkey = n2.n_nationkey \
    WHERE (n1.n_name = 'FRANCE' AND n2.n_name = 'GERMANY') \
      AND l_shipdate BETWEEN DATE '1995-01-01' AND DATE '1996-12-31' \
) AS shipping \
GROUP BY supp_nation, cust_nation, l_year \
UNION ALL \
SELECT supp_nation, cust_nation, l_year, SUM(volume) AS revenue \
FROM ( \
    SELECT n1.n_name AS supp_nation, n2.n_name AS cust_nation, \
           EXTRACT(YEAR FROM l_shipdate) AS l_year, \
           l_extendedprice * (1 - l_discount) AS volume \
    FROM supplier \
    JOIN lineitem ON s_suppkey = l_suppkey \
    JOIN orders ON l_orderkey = o_orderkey \
    JOIN customer ON o_custkey = c_custkey \
    JOIN nation n1 ON s_nationkey = n1.n_nationkey \
    JOIN nation n2 ON c_nationkey = n2.n_nationkey \
    WHERE (n1.n_name = 'GERMANY' AND n2.n_name = 'FRANCE') \
      AND l_shipdate BETWEEN DATE '1995-01-01' AND DATE '1996-12-31' \
) AS shipping2 \
GROUP BY supp_nation, cust_nation, l_year \
ORDER BY supp_nation, cust_nation, l_year"
            ),
        ),
    ] {
        println!("════════ {label} ════════");
        let t0 = Instant::now();
        let df = rt
            .block_on(ctx.sql_dataframe(sql.as_str()))
            .unwrap_or_else(|e| panic!("plan 失败: {e}"));
        let physical = rt
            .block_on(df.create_physical_plan())
            .unwrap_or_else(|e| panic!("物理计划失败: {e}"));
        let plan_str = format!(
            "{}",
            datafusion::physical_plan::displayable(physical.as_ref()).indent(false)
        );
        // 只留算子树骨架（每行截 160 列）
        for line in plan_str.lines().take(80) {
            println!("{}", &line.chars().take(160).collect::<String>());
        }
        let batches = rt
            .block_on(df.collect())
            .unwrap_or_else(|e| panic!("执行失败: {e}"));
        let n: usize = batches.iter().map(|b| b.num_rows()).sum();
        println!("── {label} 端到端: {:.1}ms (返回 {n} 行)", t0.elapsed().as_secs_f64() * 1000.0);
    }
}
