//! plan36 §10.5 后续：Q1 分相诊断——5.4s（地板 86ms）的构成拆账。
//!
//! 拆三相：① 逻辑计划构建 ② 物理计划优化 ③ 执行（扫描+聚合）。
//! 怀疑大头：`LazyChunkStream::partitions()` = 29297（一 chunk 一分区），
//! DataFusion 对 29K 个微 task 的调度税。
//!
//! 用法：cargo run --release --example q1_breakdown --features manual-bench,datafusion-integration -- <data_dir>

use std::time::Instant;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "benches/tpch_data_v4d/50".into());
    let db = pks_db::engine::PksDb::open_path_lazy(std::path::Path::new(&dir))
        .unwrap_or_else(|e| panic!("open 失败: {e:?}"));
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    let ctx = pks_db::datafusion::PksSessionContext::new(&db);

    let q1 = "SELECT l_returnflag, l_linestatus,
        SUM(l_quantity) AS sum_qty,
        SUM(l_extendedprice) AS sum_base_price,
        SUM(l_extendedprice * (1 - l_discount)) AS sum_disc_price,
        SUM(l_extendedprice * (1 - l_discount) * (1 + l_tax)) AS sum_charge,
        AVG(l_quantity) AS avg_qty,
        AVG(l_extendedprice) AS avg_price,
        AVG(l_discount) AS avg_disc,
        COUNT(*) AS count_order
      FROM lineitem
      WHERE l_shipdate <= '1998-09-02'
      GROUP BY l_returnflag, l_linestatus
      ORDER BY l_returnflag, l_linestatus";

    // 变量隔离：① COUNT(*) = 纯扫描（空投影，行数由 chunk 钉住，零列转换）
    // ② SUM 单列+过滤 = 扫描+1列转换+Filter+聚合  ③ 全 Q1 = 7列转换全链
    let count_star = "SELECT COUNT(*) FROM lineitem WHERE l_shipdate <= '1998-09-02'";
    let sum_one = "SELECT SUM(l_quantity) FROM lineitem WHERE l_shipdate <= '1998-09-02'";
    // 真·零投影（无 WHERE）：keys-only 流——全列跳帧不解压，只数行
    let count_star_plain = "SELECT COUNT(*) FROM lineitem";

    rt.block_on(async {
        // 相 1+2：逻辑计划 + 物理优化 + 物理化
        let t0 = Instant::now();
        let df = ctx.sql_dataframe(q1).await.expect("sql plan");
        let t1 = Instant::now();
        let logical = df.clone().into_optimized_plan().expect("optimized plan");
        let t2 = Instant::now();
        let physical = df.clone().create_physical_plan().await.expect("physical plan");
        let t3 = Instant::now();
        println!(
            "逻辑计划: {:.1}ms | 逻辑优化: {:.1}ms | 物理化: {:.1}ms",
            (t1 - t0).as_secs_f64() * 1000.0,
            (t2 - t1).as_secs_f64() * 1000.0,
            (t3 - t2).as_secs_f64() * 1000.0
        );
        let plan_text = format!("{logical:?}");
        println!("── 物理计划 ──");
        for line in plan_text.lines() {
            println!("  {line}");
        }

        // 物理计划分区观察（Q1）
        let physical = df.clone().create_physical_plan().await.expect("physical plan");
        use datafusion::physical_plan::ExecutionPlan;
        fn walk_partitions(p: &dyn ExecutionPlan, depth: usize) {
            let part = p.properties().output_partitioning();
            println!("  {}{} partitions={}", "  ".repeat(depth), p.name(), part.partition_count());
            for c in p.children() {
                walk_partitions(&**c, depth + 1);
            }
        }
        println!("── Q1 各物理节点分区数 ──");
        walk_partitions(&*physical, 0);

        // 变量隔离执行
        for (name, sql) in [
            ("COUNT(*)无WHERE(纯数行)", count_star_plain),
            ("COUNT(*)+过滤", count_star),
            ("SUM单列", sum_one),
            ("全Q1", q1),
        ] {
            let t = Instant::now();
            let df = ctx.sql_dataframe(sql).await.expect("sql");
            let mut stream = df.execute_stream().await.expect("execute");
            use futures::StreamExt;
            let mut rows = 0usize;
            while let Some(b) = stream.next().await {
                rows += b.expect("batch").num_rows();
            }
            println!("  {name}: {:.0}ms (返回 {rows} 行)", t.elapsed().as_secs_f64() * 1000.0);
        }
    });
}
