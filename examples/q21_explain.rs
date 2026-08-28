//! SF=300 Q21 归因探针：打物理计划 + 跑失败点捕获，零修改核心代码。
//!
//! 归因结论（2026-08-28，plan36 §11.4）：Offset overflow 出自 arrow-select
//! `take` 内核的 i32 offset 域——物理计划证实 l_comment 等长文本列已被投影
//! 下推正确裁剪，真凶是 lineitem 日期列（l_commitdate/l_receiptdate）以
//! Utf8 串（10B/行）存在：`CollectLeft` LeftSemi/LeftAnti 把 filter 输出
//! （~3600 万行 × 日期串）整侧驻留 build 侧，take 输出 values 累积 > 2GB
//! （两次运行溢出值 2147575104/2147625990 不同 = batch 波动）。
//! 修复方向（单独立项）：日期列改 FieldType::Date + 生成器写 i32 + 重物化
//! （10B 串 → 4B 定宽，join 内存 -60%，根治 2GB 界）。
//!
//! 用法：cargo run --example q21_explain --features datafusion-integration --
//!       [data_dir]   默认 benches/tpch_data/300

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "benches/tpch_data/300".into());
    let db = pks_db::engine::PksDb::open_path_lazy(std::path::Path::new(&dir))
        .unwrap_or_else(|e| panic!("open 失败: {e:?}"));
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    let ctx = pks_db::datafusion::PksSessionContext::new(&db);

    let q21 = "\
SELECT s_name, COUNT(*) AS numwait
FROM supplier
JOIN lineitem l1 ON s_suppkey = l1.l_suppkey
JOIN orders ON l1.l_orderkey = o_orderkey
JOIN nation ON s_nationkey = n_nationkey
WHERE o_orderstatus = 'F'
  AND l1.l_receiptdate > l1.l_commitdate
  AND EXISTS (
      SELECT 1 FROM lineitem l2
      WHERE l2.l_orderkey = l1.l_orderkey
        AND l2.l_suppkey <> l1.l_suppkey
  )
  AND NOT EXISTS (
      SELECT 1 FROM lineitem l3
      WHERE l3.l_orderkey = l1.l_orderkey
        AND l3.l_suppkey <> l1.l_suppkey
        AND l3.l_receiptdate > l3.l_commitdate
  )
  AND n_name = 'CANADA'
GROUP BY s_name
ORDER BY numwait DESC, s_name
LIMIT 100";

    rt.block_on(async {
        println!("═══ EXPLAIN VERBOSE ═══\n");
        match ctx.sql_dataframe(&format!("EXPLAIN VERBOSE {q21}")).await {
            Ok(df) => match df.collect().await {
                Ok(batches) => {
                    for b in &batches {
                        for r in 0..b.num_rows() {
                            for c in 0..b.num_columns() {
                                let v = datafusion::arrow::util::display::array_value_to_string(
                                    b.column(c), r,
                                )
                                .unwrap_or_else(|_| "<disp fail>".into());
                                print!("{v}
---
");
                            }
                        }
                    }
                }
                Err(e) => println!("collect 失败: {e:?}"),
            },
            Err(e) => println!("sql_dataframe 失败: {e:?}"),
        }

        println!("\n═══ 执行到失败点 ═══\n");
        match ctx.sql_dataframe(q21).await {
            Ok(df) => match df.collect().await {
                Ok(_) => println!("✅ Q21 通过"),
                Err(e) => {
                    println!("❌ Q21 失败: {e}");
                    let mut src = std::error::Error::source(&e);
                    let mut depth = 1;
                    while let Some(err) = src {
                        println!("  {depth:>2}. {err}");
                        src = err.source();
                        depth += 1;
                    }
                }
            },
            Err(e) => println!("sql_dataframe 失败: {e:?}"),
        }
    });
}
