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

        println!("\n═══ eq 过滤器丢弃检查 ═══\n");
        // nation 固定 25 行：CANADA=1。计数=25 → $eq 被声明 Exact 但 lazy 路径未执行（丢弃）。
        match ctx
            .sql_dataframe("SELECT COUNT(*) FROM nation WHERE n_name = 'CANADA'")
            .await
        {
            Ok(df) => match df.collect().await {
                Ok(batches) => {
                    let v = datafusion::arrow::util::display::array_value_to_string(
                        batches[0].column(0),
                        0,
                    )
                    .unwrap_or_default();
                    println!("CANADA count = {v}（期望 1；25 = $eq 过滤器丢失）");
                }
                Err(e) => println!("❌ {e}"),
            },
            Err(e) => println!("❌ {e}"),
        }

        println!("\n═══ 执行到失败点（变体隔离）═══\n");
        let variants: &[(&str, String)] = &[
            // A：只有 JOIN 链 + 过滤 + 聚合（无半/反连接）
            ("A: joins-only",
                "SELECT s_name, COUNT(*) AS numwait FROM supplier JOIN lineitem l1 ON s_suppkey = l1.l_suppkey JOIN orders ON l1.l_orderkey = o_orderkey JOIN nation ON s_nationkey = n_nationkey WHERE o_orderstatus = 'F' AND l1.l_receiptdate > l1.l_commitdate AND n_name = 'CANADA' GROUP BY s_name".into()),
            // B：加 EXISTS（LeftSemi）
            ("B: +EXISTS",
                "SELECT s_name, COUNT(*) AS numwait FROM supplier JOIN lineitem l1 ON s_suppkey = l1.l_suppkey JOIN orders ON l1.l_orderkey = o_orderkey JOIN nation ON s_nationkey = n_nationkey WHERE o_orderstatus = 'F' AND l1.l_receiptdate > l1.l_commitdate AND n_name = 'CANADA' AND EXISTS (SELECT 1 FROM lineitem l2 WHERE l2.l_orderkey = l1.l_orderkey AND l2.l_suppkey <> l1.l_suppkey) GROUP BY s_name".into()),
            // C：加 NOT EXISTS（LeftAnti）
            ("C: +NOT-EXISTS",
                "SELECT s_name, COUNT(*) AS numwait FROM supplier JOIN lineitem l1 ON s_suppkey = l1.l_suppkey JOIN orders ON l1.l_orderkey = o_orderkey JOIN nation ON s_nationkey = n_nationkey WHERE o_orderstatus = 'F' AND l1.l_receiptdate > l1.l_commitdate AND n_name = 'CANADA' AND NOT EXISTS (SELECT 1 FROM lineitem l3 WHERE l3.l_orderkey = l1.l_orderkey AND l3.l_suppkey <> l1.l_suppkey AND l3.l_receiptdate > l3.l_commitdate) GROUP BY s_name".into()),
            // D：完整 Q21
            ("D: full-Q21", q21.to_string()),
            // E：Q11 外层无 HAVING（GERMANY partsupp 行数 + 总值）
            ("E: Q11-outer-no-having",
                "SELECT COUNT(*) AS n, SUM(ps_supplycost * ps_availqty) AS total FROM partsupp JOIN supplier ON ps_suppkey = s_suppkey JOIN nation ON s_nationkey = n_nationkey WHERE n_name = 'GERMANY'".into()),
            // F：Q11 标量子查询单独取值（阈值）
            ("F: Q11-threshold",
                "SELECT SUM(ps_supplycost * ps_availqty) * 0.0001 FROM partsupp, supplier, nation WHERE ps_suppkey = s_suppkey AND s_nationkey = n_nationkey AND n_name = 'GERMANY'".into()),
            // G：Q11 完整（含 HAVING）
            ("G: Q11-full",
                "SELECT COUNT(*) FROM (SELECT ps_partkey, SUM(ps_supplycost * ps_availqty) AS value FROM partsupp JOIN supplier ON ps_suppkey = s_suppkey JOIN nation ON s_nationkey = n_nationkey WHERE n_name = 'GERMANY' GROUP BY ps_partkey HAVING SUM(ps_supplycost * ps_availqty) > (SELECT SUM(ps_supplycost * ps_availqty) * 0.0001 FROM partsupp, supplier, nation WHERE ps_suppkey = s_suppkey AND s_nationkey = n_nationkey AND n_name = 'GERMANY'))".into()),
        ];
        for (label, sql) in variants {
            print!("── {label}: ");
            match ctx.sql_dataframe(sql).await {
                Ok(df) => match df.collect().await {
                    Ok(batches) => {
                        let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
                        let head = batches
                            .first()
                            .filter(|b| b.num_rows() > 0)
                            .map(|b| {
                                (0..b.num_columns())
                                    .map(|c| {
                                        datafusion::arrow::util::display::array_value_to_string(
                                            b.column(c), 0,
                                        )
                                        .unwrap_or_default()
                                    })
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                            .unwrap_or_default();
                        println!("✅ {rows} 行 | 首行: [{head}]");
                    }
                    Err(e) => println!("❌ {e}"),
                },
                Err(e) => println!("❌ plan 失败: {e}"),
            }
        }
    });
}
