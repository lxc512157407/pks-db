//! plan55 Phase 4a mismatch 归因诊断：DSQP 通道行重复 + NULL 错位的最小复现。
//!
//! 变体对跑批实锤（2026-09-20，examples/codd_variant_pairs.rs 51 对中 3 对 mismatch）：
//! - `SELECT id, val FROM upd_split WHERE grp = 'b'` 第一次 2 行（对），同文第二次 4 行（翻倍）；
//! - `SELECT id, val FROM upd_split WHERE grp = 'a' AND val >= 10` 输出 3 行（id=1 重复，应 2 行）；
//! - `SELECT id, ti FROM types_t` 全表投影：id=4 行 ti=NULL 渲染成 4（值错位）。
//!
//! 本诊断固定证据链：同文重复执行是否行数递增（缓存累积形状）？
//! NULL 错位的原始 JSON 行形态？执行几次、何时开始错？
//!
//! 运行：`cargo run --example diag_dsqp_rows --features sql-full`

use pks_db::auth::{scope_principal, Principal};
use pks_db::PksDb;
use serde_json::Value;
use std::sync::Arc;

async fn run(router: &pks_db::datafusion::PksSqlRouter, sql: &str) -> Vec<Value> {
    let sql_owned = sql.to_string();
    scope_principal(Some(Principal::super_admin("diag")), async move {
        router.execute_rows(&sql_owned).await
    })
    .await
    .unwrap_or_else(|e| panic!("{sql} 执行失败: {e}"))
}

fn dump(tag: &str, rows: &[Value]) {
    println!("{tag}: {} 行", rows.len());
    for r in rows {
        println!("    {r}");
    }
}

#[tokio::main]
async fn main() {
    let db = PksDb::open_memory().expect("open_memory");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));

    for s in [
        "CREATE TABLE upd_split (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT, val2 BIGINT)",
        "INSERT INTO upd_split VALUES (1, 'a', 10, 10), (2, 'b', 20, 20), (3, 'b', 30, 30), (4, 'a', 20, 20)",
        "INSERT INTO upd_split VALUES (5, 'c', NULL, NULL), (6, 'c', 40, 40)",
        "CREATE TABLE types_t (id BIGINT PRIMARY KEY, ti BIGINT, tf DOUBLE, ts VARCHAR, tb BOOLEAN)",
        "INSERT INTO types_t VALUES (1, 100, 1.5, 'hello', true)",
        "INSERT INTO types_t VALUES (2, -200, -2.25, 'world', false)",
        "INSERT INTO types_t VALUES (3, 0, 0.0, '', NULL)",
        "INSERT INTO types_t VALUES (4, NULL, NULL, NULL, true)",
        "CREATE TABLE users_t (id BIGINT PRIMARY KEY, age BIGINT)",
        "INSERT INTO users_t VALUES (1, 30), (2, 25), (3, 35)",
    ] {
        run(&router, s).await;
    }

    println!("== 实验 1：同文 SELECT 重复 6 次（grp='b' 应恒 2 行） ==");
    for i in 1..=6 {
        let rows = run(&router, "SELECT id, val FROM upd_split WHERE grp = 'b'").await;
        dump(&format!("  第{i}次"), &rows);
    }

    println!("\n== 实验 2：AND 复合谓词（grp='a' AND val>=10 应 2 行）重复 3 次 ==");
    for i in 1..=3 {
        let rows = run(
            &router,
            "SELECT id, val FROM upd_split WHERE grp = 'a' AND val >= 10",
        )
        .await;
        dump(&format!("  第{i}次"), &rows);
    }

    println!("\n== 实验 3：types_t 全表投影（ti 列含 NULL，应 4 行） ==");
    let rows = run(&router, "SELECT id, ti FROM types_t").await;
    dump("  首次", &rows);
    let rows = run(&router, "SELECT id, ti FROM types_t").await;
    dump("  二次", &rows);

    println!("\n== 实验 4：无 NULL 列表对照（users 全表投影应恒 3 行） ==");
    for i in 1..=3 {
        let rows = run(&router, "SELECT id, age FROM users_t").await;
        dump(&format!("  第{i}次"), &rows);
    }

    println!("\n== 实验 5：单列投影 vs 双列投影（NULL 行为差异隔离） ==");
    let rows = run(&router, "SELECT ti FROM types_t WHERE id = 4").await;
    dump("  单列 NULL 行（应 1 行 [NULL]）", &rows);
    let rows = run(&router, "SELECT id, ti FROM types_t WHERE id = 4").await;
    dump("  双列 NULL 行（应 1 行 [4, NULL]）", &rows);
    let rows = run(&router, "SELECT id, ti FROM types_t WHERE id = 1").await;
    dump("  对照非 NULL 行（应 1 行 [1, 100]）", &rows);

    println!("\n== 实验 6：生成器对 8→9 序列重放（DF 混跑后跨表同构 DSQP） ==");
    for s in [
        "CREATE TABLE upd_t (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO upd_t VALUES (1, 'a', 10), (2, 'b', 20), (3, 'b', 30)",
    ] {
        run(&router, s).await;
    }
    let rows = run(&router, "SELECT id, val FROM upd_t WHERE grp = 'b'").await;
    dump("  对8A upd_t DSQP（应 2 行）", &rows);
    let rows = run(
        &router,
        "SELECT id, val + 0 AS v FROM upd_t WHERE grp = 'b'",
    )
    .await;
    dump("  对8B upd_t DF（应 2 行）", &rows);
    let rows = run(&router, "SELECT id, val FROM upd_split WHERE grp = 'b'").await;
    dump("  对9A upd_split DSQP（应 2 行，翻倍即复现）", &rows);
    let rows = run(&router, "SELECT id, val FROM upd_split WHERE grp = 'b'").await;
    dump("  对9A 同文重跑（观察是否稳定）", &rows);

    println!("\n== 实验 7：生成器对 5 序列重放（users 全表后 types_t 全表投影） ==");
    let rows = run(&router, "SELECT id, age FROM users_t").await;
    dump("  对4A users DSQP（应 3 行）", &rows);
    let rows = run(&router, "SELECT id, age + 0 AS a FROM users_t").await;
    dump("  对4B users DF（应 3 行）", &rows);
    let rows = run(&router, "SELECT id, ti FROM types_t").await;
    dump("  对5A types_t DSQP（应 4 行，行4 ti 缺失）", &rows);

    println!("\n== 实验 8：COUNT(tb) 双入口对比（BATCH-6 终验分歧：sweep 2 vs 生成器 3） ==");
    // SLT runner 同款入口：router.execute → RouteResult（打印走哪个臂）
    let route = {
        let sql = "SELECT COUNT(ti), COUNT(tf), COUNT(ts), COUNT(tb) FROM types_t".to_string();
        let r = &router;
        scope_principal(Some(Principal::super_admin("diag")), async move {
            r.execute(&sql).await
        })
        .await
        .expect("execute")
    };
    match &route {
        pks_db::datafusion::RouteResult::Dsqp(resp) => {
            println!("  execute 入口 → DSQP 臂，{} 行: {:?}", resp.data.len(), resp.data)
        }
        pks_db::datafusion::RouteResult::DataFusion(batches)
        | pks_db::datafusion::RouteResult::DataFusionCacheHit(batches) => {
            let hit = matches!(route, pks_db::datafusion::RouteResult::DataFusionCacheHit(_));
            println!(
                "  execute 入口 → DF 臂（cache_hit={hit}），{} batch: {:?}",
                batches.len(),
                batches.iter().map(|b| b.num_rows()).collect::<Vec<_>>()
            );
            let rows = pks_db::datafusion::arrow_conv::record_batches_to_rows(batches);
            println!("  DF 臂行数据: {rows:?}");
        }
    }
    let rows = run(
        &router,
        "SELECT COUNT(ti), COUNT(tf), COUNT(ts), COUNT(tb) FROM types_t",
    )
    .await;
    println!("  execute_rows 入口: {rows:?}");
    let rows = run(&router, "SELECT COUNT(tb) FROM types_t").await;
    println!("  单聚合 COUNT(tb): {rows:?}（BATCH-6 修复后标准语义应 3）");

    println!("\n== 实验 9：UPDATE SET 主键换值（BATCH-7 7-🟠-5 复现 + 前置条件隔离） ==");
    // 版本 A：复刻 update_delete.slt 前置序列（含 SUM 聚合 SELECT——守卫后换通道）
    for s in [
        "CREATE TABLE upd_a (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO upd_a VALUES (1, 'a', 11), (2, 'b', 20), (3, 'b', 130), (4, 'b', 140)",
    ] {
        run(&router, s).await;
    }
    let rows = run(&router, "SELECT SUM(val) FROM upd_a").await;
    println!("  A 前置 SUM: {rows:?}（应 301）");
    run(&router, "UPDATE upd_a SET id = 50 WHERE id = 4").await;
    let rows = run(&router, "SELECT id, grp FROM upd_a WHERE id > 3").await;
    println!("  A 版（带 SUM 前置）PK 换值后: {rows:?}（应 [50 b]，空=失败）");

    // 版本 B：干净环境直接 PK 换值（无任何前置 SELECT）
    for s in [
        "CREATE TABLE upd_b (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO upd_b VALUES (1, 'a', 11), (4, 'b', 140)",
    ] {
        run(&router, s).await;
    }
    run(&router, "UPDATE upd_b SET id = 50 WHERE id = 4").await;
    let rows = run(&router, "SELECT id, grp FROM upd_b").await;
    println!("  B 版（无前置）PK 换值后: {rows:?}（应含 50）");

    // 版本 C：非主键 SET 对照（应正常）
    for s in [
        "CREATE TABLE upd_c (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO upd_c VALUES (4, 'b', 140)",
    ] {
        run(&router, s).await;
    }
    run(&router, "UPDATE upd_c SET val = 99 WHERE id = 4").await;
    let rows = run(&router, "SELECT id, val FROM upd_c").await;
    println!("  C 版非主键 SET 对照: {rows:?}（应 [4 99]）");

    println!("\n== 实验 10：DF 多聚合错乱模式定位（BATCH-7 7-🔴-4） ==");
    // 变体 1：四聚合无布尔列对照（3 列表 agg_t 同款在 types_t 前四列上）
    let rows = run(
        &router,
        "SELECT COUNT(id), COUNT(ti), COUNT(tf), COUNT(ts) FROM types_t",
    )
    .await;
    println!("  四聚合无 tb（应 4,3,3,3——id 无 NULL）: {rows:?}");
    // 变体 2：三聚合（ti,tf,ts）
    let rows = run(&router, "SELECT COUNT(ti), COUNT(tf), COUNT(ts) FROM types_t").await;
    println!("  三聚合（应 3,3,3）: {rows:?}");
    // 变体 3：含 tb 的双聚合
    let rows = run(&router, "SELECT COUNT(ts), COUNT(tb) FROM types_t").await;
    println!("  双聚合 ts,tb（应 3,3）: {rows:?}");
    // 变体 4：tb 打头的四聚合
    let rows = run(
        &router,
        "SELECT COUNT(tb), COUNT(ti), COUNT(tf), COUNT(ts) FROM types_t",
    )
    .await;
    println!("  tb 打头四聚合（应 3,3,3,3）: {rows:?}");
    println!("\n== 实验 12：UPDATE SET 主键的原始响应形态（7-🟠-5 修复定位） ==");
    {
        let r = &router;
        let sql = "UPDATE upd_a SET id = 77 WHERE id = 4".to_string();
        let route = scope_principal(Some(Principal::super_admin("diag")), async move {
            r.execute(&sql).await
        })
        .await
        .expect("update execute");
        match &route {
            pks_db::datafusion::RouteResult::Dsqp(resp) => println!(
                "  DSQP 臂 status={} error={:?} total={:?}",
                resp.status,
                resp.error,
                resp.total
            ),
            pks_db::datafusion::RouteResult::DataFusion(_) => {
                println!("  DF 臂（provider.update 链）")
            }
            pks_db::datafusion::RouteResult::DataFusionCacheHit(_) => println!("  缓存命中"),
        }
    }
    let rows = run(&router, "SELECT id FROM upd_a WHERE id > 3").await;
    println!("  UPDATE 后 id>3: {rows:?}（若 [77] 则生效、[4] 则 no-op）");

    println!("\n== 实验 13：UPDATE SET 主键走 DF 链（转译失败形态 OR 谓词） ==");
    {
        let r = &router;
        let sql = "UPDATE upd_a SET id = 88 WHERE id = 4 OR grp = 'zzz'".to_string();
        let route = scope_principal(Some(Principal::super_admin("diag")), async move {
            r.execute(&sql).await
        })
        .await;
        match route {
            Ok(pks_db::datafusion::RouteResult::Dsqp(resp)) => println!(
                "  DSQP 臂 status={} error={:?}",
                resp.status, resp.error
            ),
            Ok(pks_db::datafusion::RouteResult::DataFusion(_)) => {
                println!("  DF 臂（provider.update 链——守卫若生效应已 Err）")
            }
            Ok(pks_db::datafusion::RouteResult::DataFusionCacheHit(_)) => println!("  缓存命中"),
            Err(e) => println!("  Err（fail-closed 生效）: {e}"),
        }
    }
    let rows = run(&router, "SELECT id FROM upd_a WHERE id > 3").await;
    println!("  UPDATE 后 id>3: {rows:?}");

    println!("\n== 实验 14：DF 臂列直出路径的类型还原面（7-🔴-4 假设验证） ==");
    // 别名投影强制 DF；全表走列直出（scan_columns），点查走 scan_filtered 行化
    let rows = run(&router, "SELECT tb AS b FROM types_t").await;
    println!("  tb 全表（应 T,F,null,T——验证 false→null）: {rows:?}");
    let rows = run(&router, "SELECT ti AS t FROM types_t").await;
    println!("  ti 全表（应 100,-200,0,null——验证 null→0）: {rows:?}");
    let rows = run(&router, "SELECT ts AS s FROM types_t").await;
    println!("  ts 全表（应 hello,world,'',null——验证 null→''）: {rows:?}");
    let rows = run(&router, "SELECT tf AS f FROM types_t").await;
    println!("  tf 全表（应 1.5,-2.25,0.0,null）: {rows:?}");
    let rows = run(&router, "SELECT ts AS s FROM types_t WHERE id = 3").await;
    println!("  ts 点查 id=3（行化路径对照，应 ['' 或 null]）: {rows:?}");
    let rows = run(&router, "SELECT tb AS b FROM types_t WHERE id = 2").await;
    println!("  tb 点查 id=2（行化路径对照，应 [false]）: {rows:?}");

    println!("\n== 实验 15：多列 DF 投影值对位 + 物理计划（7-🔴-4 错位源） ==");
    // 表达式谓词强制 DF；多列别名投影看每行值对位是否窜列
    let rows = run(&router, "SELECT id AS i, tb AS b, ti AS t FROM types_t WHERE id + 0 >= 1").await;
    println!("  三列值对位（应 [1,T,100],[2,F,-200],[3,N,0],[4,T,N]）:");
    for r in &rows { println!("    {r}"); }
    let rows = run(
        &router,
        "SELECT COUNT(id) AS c1, COUNT(tb) AS c2, COUNT(ti) AS c3, COUNT(tf) AS c4 FROM types_t",
    )
    .await;
    println!("  四聚合 id,tb,ti,tf（应 4,3,3,3）: {rows:?}");
    let rows = run(
        &router,
        "SELECT COUNT(tb) AS c1, COUNT(id) AS c2 FROM types_t",
    )
    .await;
    println!("  双聚合 tb,id（应 3,4）: {rows:?}");

    println!("\n== 实验 16：EXPLAIN 物理计划（聚合引用列 + nullability） ==");
    let plan = run(&router, "EXPLAIN SELECT COUNT(ti), COUNT(tb) FROM types_t").await;
    for r in &plan {
        println!("  {r}");
    }

    println!("\n== 实验 17：最小 Bool COUNT 复现（7-🔴-4 第二源：真执行错数） ==");
    for s in [
        "CREATE TABLE bt (id BIGINT PRIMARY KEY, b BOOLEAN)",
        "INSERT INTO bt VALUES (1, true)",
        "INSERT INTO bt VALUES (2, false)",
        "INSERT INTO bt VALUES (3, NULL)",
        "INSERT INTO bt VALUES (4, true)",
    ] {
        run(&router, s).await;
    }
    let rows = run(&router, "SELECT b AS b FROM bt").await;
    println!("  b 投影（应 T,F,N,T）: {rows:?}");
    let rows = run(&router, "SELECT COUNT(b) FROM bt").await;
    println!("  COUNT(b) 单聚合（应 3）: {rows:?}");
    let rows = run(&router, "SELECT COUNT(id), COUNT(b) FROM bt").await;
    println!("  COUNT(id),COUNT(b)（应 4,3）: {rows:?}");
    let rows = run(&router, "SELECT COUNT(b), COUNT(id) FROM bt").await;
    println!("  COUNT(b),COUNT(id)（应 3,4）: {rows:?}");
    let rows = run(&router, "SELECT COUNT(*), COUNT(b) FROM bt").await;
    println!("  COUNT(*),COUNT(b)（应 4,3）: {rows:?}");
    // 二行最小：true,false
    for s in [
        "CREATE TABLE bt2 (id BIGINT PRIMARY KEY, b BOOLEAN)",
        "INSERT INTO bt2 VALUES (1, true)",
        "INSERT INTO bt2 VALUES (2, false)",
    ] {
        run(&router, s).await;
    }
    let rows = run(&router, "SELECT COUNT(b) FROM bt2").await;
    println!("  bt2 COUNT(b) 无 NULL（应 2）: {rows:?}");
    let rows = run(&router, "SELECT COUNT(*), COUNT(b) FROM bt2").await;
    println!("  bt2 COUNT(*),COUNT(b)（应 2,2）: {rows:?}");

    println!("\n== 实验 18：types_t 同款形态复现（BulkInsert + 5 列 + 空串） ==");
    for s in [
        "CREATE TABLE bt3 (id BIGINT PRIMARY KEY, ti BIGINT, tf DOUBLE, ts VARCHAR, tb BOOLEAN)",
        "INSERT INTO bt3 VALUES (1, 100, 1.5, 'hello', true), (2, -200, -2.25, 'world', false)",
        "INSERT INTO bt3 VALUES (3, 0, 0.0, '', NULL), (4, NULL, NULL, NULL, true)",
    ] {
        run(&router, s).await;
    }
    let rows = run(&router, "SELECT COUNT(ti), COUNT(tb) FROM bt3").await;
    println!("  COUNT(ti),COUNT(tb)（应 3,3）: {rows:?}");
    let rows = run(&router, "SELECT COUNT(ts), COUNT(tb) FROM bt3").await;
    println!("  COUNT(ts),COUNT(tb)（应 3,3）: {rows:?}");
    let rows = run(&router, "SELECT COUNT(*), COUNT(tb) FROM bt3").await;
    println!("  COUNT(*),COUNT(tb)（应 4,3）: {rows:?}");
    let rows = run(&router, "SELECT COUNT(tf), COUNT(ts) FROM bt3").await;
    println!("  COUNT(tf),COUNT(ts) 无 tb（应 3,3）: {rows:?}");

    println!("\n== 实验 19：Arrow 层 mask 语义探针（bt3） ==");
    let rows = run(&router, "SELECT COUNT(*) FROM bt3 WHERE tb IS NULL").await;
    println!("  COUNT(*) WHERE b IS NULL（应 1）: {rows:?}");
    let rows = run(&router, "SELECT COUNT(*) FROM bt3 WHERE ti IS NULL").await;
    println!("  COUNT(*) WHERE ti IS NULL（应 1）: {rows:?}");
    let rows = run(&router, "SELECT id AS i, ti AS t, tb AS b FROM bt3 WHERE id + 0 >= 1").await;
    println!("  bt3 投影对位: ");
    for r in &rows { println!("    {r}"); }
    let rows = run(&router, "SELECT COUNT(tb) FROM bt3 WHERE tb = false").await;
    println!("  COUNT(b) WHERE b=false（应 1）: {rows:?}");
    let rows = run(&router, "SELECT COUNT(*) FROM bt3 WHERE tb = false").await;
    println!("  COUNT(*) WHERE b=false（应 1）: {rows:?}");

    println!("\n== 实验 20：末行 Bool 丢失——写丢还是读丢（点查 vs 列直出） ==");
    let rows = run(&router, "SELECT tb AS b FROM bt3 WHERE id = 4").await;
    println!("  bt3 行4 点查 tb（写入 true；null=写丢）: {rows:?}");
    let rows = run(&router, "SELECT tb AS b FROM bt3 WHERE id = 3").await;
    println!("  bt3 行3 点查 tb（写入 NULL）: {rows:?}");
    let rows = run(&router, "SELECT id AS i, tb AS b FROM bt3 WHERE id + 0 >= 1").await;
    println!("  bt3 列直出全表 tb: {rows:?}");
    let rows = run(&router, "SELECT ti AS t FROM bt3 WHERE id = 4").await;
    println!("  bt3 行4 点查 ti（写入 NULL）: {rows:?}");

    println!("\n== 实验 21：投影矩阵 × 逐单元格值级探针（7-🔴-4 模式钉死） ==");
    for s in [
        "CREATE TABLE m (id BIGINT PRIMARY KEY, ti BIGINT, tf DOUBLE, ts VARCHAR, tb BOOLEAN)",
        "INSERT INTO m VALUES (1, 100, 1.5, 'hello', true), (2, -200, -2.25, 'world', false)",
        "INSERT INTO m VALUES (3, 0, 0.0, '', NULL), (4, NULL, NULL, NULL, true)",
    ] {
        run(&router, s).await;
    }
    // m 表期望唯一坐标：ti=[100,-200,0,N] tf=[1.5,-2.25,0.0,N]
    // ts=[hello,world,'',N] tb=[T,F,N,T]
    for (label, proj) in [
        ("2列 id,tb", "SELECT id, tb"),
        ("2列 ti,tb", "SELECT ti, tb"),
        ("2列 ts,tb", "SELECT ts, tb"),
        ("2列 tb,ts", "SELECT tb, ts"),
        ("3列 id,ti,tb", "SELECT id, ti, tb"),
        ("3列 id,ts,tb", "SELECT id, ts, tb"),
        ("3列 id,tf,tb", "SELECT id, tf, tb"),
        ("3列 id,ti,ts", "SELECT id, ti, ts"),
        ("4列 id,ti,tf,tb", "SELECT id, ti, tf, tb"),
        ("4列 id,ti,ts,tb", "SELECT id, ti, ts, tb"),
        ("4列 id,tf,ts,tb", "SELECT id, tf, ts, tb"),
        ("3列 ti,tf,tb", "SELECT ti, tf, tb"),
        ("5列 全列", "SELECT id, ti, tf, ts, tb"),
    ] {
        let sql = format!("{proj} FROM m WHERE id + 0 >= 1");
        let r = run(&router, &sql).await;
        println!("-- {label}");
        for row in &r {
            println!("   {row}");
        }
    }

    println!("\n== 实验 23：翻倍最小化（建表→BulkInsert→首查，无任何前置） ==");
    for s in [
        "CREATE TABLE dbl (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO dbl VALUES (1, 'a', 10), (2, 'b', 20), (3, 'b', 30)",
    ] {
        run(&router, s).await;
    }
    let rows = run(&router, "SELECT id, val FROM dbl WHERE grp = 'b'").await;
    println!("  首查 grp='b'（应 2 行，翻倍即复现）: {} 行", rows.len());
    for r in &rows { println!("    {r}"); }
    let rows = run(&router, "SELECT COUNT(*) AS n FROM dbl").await;
    println!("  COUNT(*)（应 3）: {rows:?}");
    // 单行 INSERT 对照
    for s in [
        "CREATE TABLE dbl2 (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO dbl2 VALUES (1, 'a', 10)",
        "INSERT INTO dbl2 VALUES (2, 'b', 20)",
        "INSERT INTO dbl2 VALUES (3, 'b', 30)",
    ] {
        run(&router, s).await;
    }
    let rows = run(&router, "SELECT COUNT(*) AS n FROM dbl2").await;
    println!("  单行 INSERT×3 COUNT(*)（应 3）: {rows:?}");
    // BulkInsert 无谓词全表
    let rows = run(&router, "SELECT id, val FROM dbl").await;
    println!("  BulkInsert 全表投影（应 3 行）: {} 行", rows.len());
    for r in &rows { println!("    {r}"); }

    println!("\n== 实验 24：热区物理重复验证（行数 vs 唯一 key 数 vs 点查） ==");
    let rows = run(&router, "SELECT id, val FROM dbl WHERE grp = 'b'").await;
    let keys: std::collections::BTreeSet<i64> =
        rows.iter().filter_map(|r| r.get("id").and_then(|v| v.as_i64())).collect();
    println!("  grp='b' 行数={} 唯一 key={:?}（行数>key 数=物理重复）", rows.len(), keys);
    let rows2 = run(&router, "SELECT id, val FROM dbl WHERE grp = 'b'").await;
    println!("  紧接第二查行数={}（再涨=每次查询追加写入）", rows2.len());
    let rows3 = run(&router, "SELECT id, val FROM dbl WHERE id = 2").await;
    println!("  点查 id=2 行数={}（应 1）", rows3.len());

    println!("\n== 实验 25：写入侧对拍（新表只 INSERT 不查询，直接看重复） ==");
    for s in [
        "CREATE TABLE w (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO w VALUES (1, 'a', 10), (2, 'b', 20), (3, 'b', 30)",
    ] {
        run(&router, s).await;
    }
    // 不做任何前置查询，首次谓词查询
    let rows = run(&router, "SELECT id, val FROM w WHERE grp = 'b'").await;
    let keys: std::collections::BTreeSet<i64> =
        rows.iter().filter_map(|r| r.get("id").and_then(|v| v.as_i64())).collect();
    println!("  首查 grp='b' 行数={} 唯一 key={:?}", rows.len(), keys);
    // DF 臂对照（同数据别名投影）
    let rows = run(&router, "SELECT id AS i, val AS v FROM w WHERE grp = 'b'").await;
    println!("  DF 臂行数={}（DF 侧不重复则写入正常，读侧问题）", rows.len());

    println!("\n== 实验 26：storage 层二分（scan_filtered vs scan_filtered_projected） ==");
    let storage = db.storage();
    let mut filters = std::collections::HashMap::new();
    filters.insert("grp".to_string(), serde_json::json!("b"));
    let rows_a = storage.scan_filtered("w", &filters).expect("scan_filtered");
    println!("  scan_filtered（无投影）行数={}（应 2）", rows_a.len());
    let fields = vec!["id".to_string(), "val".to_string()];
    let rows_b = storage
        .scan_filtered_projected("w", &filters, &fields)
        .expect("scan_filtered_projected");
    println!("  scan_filtered_projected 行数={}（应 2；膨胀= pax_table_scan.rs:285 嫌疑）", rows_b.len());
    let rows_c = storage.scan("w").expect("scan");
    println!("  scan 全表行数={}（应 3）", rows_c.len());
    // 再跑一次同款，观察膨胀是否随 storage 层调用增长
    let rows_b2 = storage
        .scan_filtered_projected("w", &filters, &fields)
        .expect("scan_filtered_projected 2nd");
    println!("  scan_filtered_projected 第二次行数={}", rows_b2.len());
    let rows_a2 = storage.scan_filtered("w", &filters).expect("scan_filtered 2nd");
    println!("  scan_filtered 第二次行数={}", rows_a2.len());
}
