//! Q18 100vs58 分歧探针（2026-09-23）：
//! bench 值对拍臂（PksSessionContext 直查，SF=0.01/10 持久化库）Q18 恒 100 行
//! = LIMIT 打满；TPCH_DIFF 臂（router DSQP Insert 装载）58 行正确。
//! 本探针手造 3 订单 × 明细行，HAVING SUM(l_quantity)>300 只应放行 1 单：
//! - 订单 1：4 行 × qty 100 = 400（过阈值）
//! - 订单 2：2 行 × qty 50  = 100（不过）
//! - 订单 3：3 行 × qty 120 = 360（过阈值）
//! 期望：Q18 形态查询返回 2 行。若返回 3 行 = HAVING 失效实锤。
//!
//! 运行：cargo run --example diag_q18_having --features sql-full

use pks_db::auth::{scope_principal, Principal};
use pks_db::PksDb;
use serde_json::Value;
use std::sync::Arc;

async fn run(router: &pks_db::datafusion::PksSqlRouter, sql: &str) -> Result<Vec<Value>, String> {
    let sql_owned = sql.to_string();
    scope_principal(Some(Principal::super_admin("diag")), async move {
        router.execute_rows(&sql_owned).await
    })
    .await
    .map_err(|e| e.to_string())
}

#[tokio::main]
async fn main() {
    let db = PksDb::open_memory().expect("open_memory");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));

    for s in [
        "CREATE TABLE customer (c_custkey BIGINT, c_name VARCHAR)",
        "CREATE TABLE orders (o_orderkey BIGINT, o_custkey BIGINT, o_totalprice DECIMAL(15,2), o_orderdate DATE)",
        "CREATE TABLE lineitem (l_orderkey BIGINT, l_quantity DECIMAL(15,2))",
        "INSERT INTO customer VALUES (1,'Alice'),(2,'Bob'),(3,'Carol')",
        "INSERT INTO orders VALUES (1,1,1000.00,'1996-05-01'),(2,2,2000.00,'1996-06-01'),(3,3,3000.00,'1996-07-01')",
        // 订单1: 400 过阈值；订单2: 100 不过；订单3: 360 过阈值
        "INSERT INTO lineitem VALUES (1,100.00),(1,100.00),(1,100.00),(1,100.00),(2,50.00),(2,50.00),(3,120.00),(3,120.00),(3,120.00)",
    ] {
        if let Err(e) = run(&router, s).await {
            println!("SETUP 失败 {s}: {e}");
            return;
        }
    }

    // 探针 1：HAVING 子查询本体——期望 2 行（订单 1、3）
    match run(&router,
        "SELECT l_orderkey FROM lineitem GROUP BY l_orderkey HAVING SUM(l_quantity) > 300 ORDER BY l_orderkey",
    ).await {
        Ok(rows) => println!("P1 子查询本体: {} 行 {:?}（期望 2）", rows.len(), rows),
        Err(e) => println!("P1 失败: {e}"),
    }

    // 探针 2：Q18 完整形态——期望 2 行
    match run(&router, "\
SELECT c_name, c_custkey, o_orderkey, o_totalprice, SUM(l_quantity) AS qty
FROM customer
JOIN orders ON c_custkey = o_custkey
JOIN lineitem ON l_orderkey = o_orderkey
WHERE o_orderkey IN (
    SELECT l_orderkey FROM lineitem GROUP BY l_orderkey HAVING SUM(l_quantity) > 300
)
GROUP BY c_name, c_custkey, o_orderkey, o_totalprice
ORDER BY o_totalprice DESC
LIMIT 100").await {
        Ok(rows) => println!("P2 Q18 完整: {} 行 {:?}（期望 2）", rows.len(), rows),
        Err(e) => println!("P2 失败: {e}"),
    }

    // 探针 3：DEC vs INT 字面量——阈值写成整数，排除类型改写差异
    match run(&router,
        "SELECT l_orderkey FROM lineitem GROUP BY l_orderkey HAVING SUM(l_quantity) > 300.0 ORDER BY l_orderkey",
    ).await {
        Ok(rows) => println!("P3 阈值 300.0: {} 行（期望 2）", rows.len()),
        Err(e) => println!("P3 失败: {e}"),
    }

    // P4/P5：sql()（含跨类型 IN 短路 fold_cross_type_in_subqueries）vs
    // sql_dataframe()（无短路，DF 原生 InSubquery）——bench 值对拍臂走后者，
    // router/TPCH_DIFF 走前者。Q18 含 " IN "，两路径对 InSubquery 处理不同。
    let ctx = pks_db::datafusion::PksSessionContext::new(&db);
    let q18 = "\
SELECT c_name, c_custkey, o_orderkey, o_totalprice, SUM(l_quantity) AS qty
FROM customer
JOIN orders ON c_custkey = o_custkey
JOIN lineitem ON l_orderkey = o_orderkey
WHERE o_orderkey IN (
    SELECT l_orderkey FROM lineitem GROUP BY l_orderkey HAVING SUM(l_quantity) > 300
)
GROUP BY c_name, c_custkey, o_orderkey, o_totalprice
ORDER BY o_totalprice DESC
LIMIT 100";
    match ctx.sql(q18).await {
        Ok(batches) => println!(
            "P4 ctx.sql(): {} 行（期望 2）",
            batches.iter().map(|b| b.num_rows()).sum::<usize>()
        ),
        Err(e) => println!("P4 失败: {e}"),
    }
    {
        use futures::StreamExt;
        let df = match ctx.sql_dataframe(q18).await {
            Ok(df) => df,
            Err(e) => {
                println!("P5 计划失败: {e}");
                return;
            }
        };
        let mut n = 0usize;
        let mut stream = match df.execute_stream().await {
            Ok(s) => s,
            Err(e) => {
                println!("P5 流失败: {e}");
                return;
            }
        };
        while let Some(item) = stream.next().await {
            match item {
                Ok(b) => n += b.num_rows(),
                Err(e) => {
                    println!("P5 batch 失败: {e}");
                    break;
                }
            }
        }
        println!("P5 sql_dataframe 流式: {n} 行（期望 2；bench 值对拍臂即此路径）");
    }

    // P6：lazy 持久化库（bench 主路径 open_path_lazy + open_memory 的对照）。
    // SF=0.01 数据集（benches/tpch_data/0，指纹已物化）上直查 Q18 ——
    // bench 值对拍臂在该数据集实测 100 行（LIMIT 打满）。若此处复现即锁死
    // 分叉 = lazy 持久化装载形态；若 2 行则分叉在 bench 进程内别的状态。
    let dir = std::path::Path::new("benches/tpch_data/0");
    if dir.join("lineitem.pax").exists() {
        match PksDb::open_path_lazy(dir) {
            Ok(lazy_db) => {
                let lctx = pks_db::datafusion::PksSessionContext::new(&lazy_db);
                // SF=0.01 是 6 千行小数据集，HAVING SUM>300 应远少于 100 行
                match lctx.sql(q18).await {
                    Ok(batches) => println!(
                        "P6 lazy 持久化 SF=0.01: {} 行（bench 同数据集实测 100；正确值应 <100）",
                        batches.iter().map(|b| b.num_rows()).sum::<usize>()
                    ),
                    Err(e) => println!("P6 失败: {e}"),
                }
                // P6b：子查询本体行数——直接看 HAVING 过滤后剩几单
                match lctx
                    .sql("SELECT l_orderkey FROM lineitem GROUP BY l_orderkey HAVING SUM(l_quantity) > 300")
                    .await
                {
                    Ok(batches) => println!(
                        "P6b HAVING 子查询本体: {} 行",
                        batches.iter().map(|b| b.num_rows()).sum::<usize>()
                    ),
                    Err(e) => println!("P6b 失败: {e}"),
                }
                // P6c：SUM 分布——看值域是否被 scale 错位放大
                match lctx
                    .sql("SELECT MIN(s) AS mn, MAX(s) AS mx FROM (SELECT SUM(l_quantity) AS s FROM lineitem GROUP BY l_orderkey) t")
                    .await
                {
                    Ok(batches) => {
                        use datafusion::arrow::util::display::array_value_to_string;
                        let flat: Vec<String> = batches
                            .iter()
                            .flat_map(|b| {
                                (0..b.num_rows()).map(move |r| {
                                    b.columns()
                                        .iter()
                                        .map(|c| array_value_to_string(c.as_ref(), r).unwrap_or_default())
                                        .collect::<Vec<_>>()
                                        .join(",")
                                })
                            })
                            .collect();
                        println!("P6c SUM(l_quantity) per-order min,max: {:?}（生成器 qty∈[1,50]、1~7 行/单 → 理论 max≈350、典型 <200）", flat);
                    }
                    Err(e) => println!("P6c 失败: {e}"),
                }
                // P6d：原始值直读——判"数据帧错"还是"仅 zone 帧错"：
                // l_quantity 理论值 ∈ [1,50]（.00 两位小数）。若直读 >50 即
                // 数据帧 scale 也坏（九期修复不完整）；若 ∈[1,50] 则 SUM 放大
                // 出在聚合/读取链路的另一环节。
                match lctx
                    .sql("SELECT l_quantity FROM lineitem ORDER BY l_pk LIMIT 3")
                    .await
                {
                    Ok(batches) => {
                        use datafusion::arrow::util::display::array_value_to_string;
                        let flat: Vec<String> = batches
                            .iter()
                            .flat_map(|b| {
                                (0..b.num_rows()).map(move |r| {
                                    b.columns()
                                        .iter()
                                        .map(|c| array_value_to_string(c.as_ref(), r).unwrap_or_default())
                                        .collect::<Vec<_>>()
                                        .join(",")
                                })
                            })
                            .collect();
                        println!("P6d l_quantity 原始值前 3: {:?}（理论 ∈[1,50].00；>50 即数据帧 scale 也坏）", flat);
                    }
                    Err(e) => println!("P6d 失败: {e}"),
                }
            }
            Err(e) => println!("P6 open_path_lazy 失败: {e}"),
        }
    } else {
        println!("P6 跳过：benches/tpch_data/0 不存在（先跑一次 TPCH_SF=0.01 bench 物化）");
    }
}
