//! PG OLAP 功能面支持矩阵探针（决策文档组合路线 `通用 OLTP × 强多模态` 的分析侧）。
//!
//! 方法：一张分析型表灌固定数据，逐条执行 PG 的核心分析语句，经**真实 router
//! 分发**（PksSqlRouter::execute，DSQP/DataFusion 双路由仲裁后的路径）取结果。
//! 输出 OK/ERR 矩阵，作为 gap 清单事实底座。
//!
//! 运行：cargo test --test olap_pg_matrix --features sql-full -- --nocapture

#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::auth::{Principal, scope_principal};
use pks_db::datafusion::router::{PksSqlRouter, RouteResult};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use std::sync::Arc;

const T: &str = "_olap_sales";

fn entity() -> EntityDef {
    EntityDef {
        table_name: T.to_string(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "region".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "cat".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "amt".into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: "qty".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    }
}

/// 从 RouteResult 提取行（DataFusion 批 → JSON 行）；返回 (行, 错误)。
fn rows_of(res: &Result<RouteResult, pks_db::datafusion::router::RouterError>) -> (Vec<serde_json::Value>, String) {
    match res {
        Ok(RouteResult::Dsqp(resp)) if resp.status == "error" => {
            (Vec::new(), resp.error.clone().unwrap_or_default())
        }
        Ok(RouteResult::Dsqp(resp)) => {
            // DSQP 行是 Vec<Row JSON>；聚合查询不会走这里，保守转 array 形态
            (resp.data.iter().map(|r| serde_json::Value::Object(r.clone().into_iter().collect())).collect(), String::new())
        }
        Ok(RouteResult::DataFusion(batches)) | Ok(RouteResult::DataFusionCacheHit(batches)) => {
            (pks_db::datafusion::arrow_conv::record_batches_to_rows(batches), String::new())
        }
        Ok(RouteResult::Multi(sets)) => {
            // 多结果集：取首个（与客户端逐集消费口径一致）
            match sets.first() {
                Some(RouteResult::DataFusion(batches)) | Some(RouteResult::DataFusionCacheHit(batches)) =>
                    (pks_db::datafusion::arrow_conv::record_batches_to_rows(batches), String::new()),
                Some(RouteResult::Dsqp(resp)) => (resp.data.iter().map(|r| serde_json::Value::Object(r.clone().into_iter().collect())).collect(), String::new()),
                _ => (Vec::new(), "empty multi".into()),
            }
        }
        Err(e) => (Vec::new(), format!("{e}")),
    }
}

async fn setup() -> (PksDb, PksSqlRouter) {
    let db = PksDb::open_memory().expect("open_memory");
    db.create_table(entity());
    let router = PksSqlRouter::new(Arc::new(db.clone()));

    let mut id = 0i64;
    for r in ["east", "west", "north"] {
        for c in ["toy", "food"] {
            for _k in 0..4 {
                id += 1;
                let sql = format!(
                    "INSERT INTO {T} VALUES ({id}, '{r}', '{c}', {amt}, {qty})",
                    amt = 10.0 * id as f64,
                    qty = id % 3,
                );
                let res = scope_principal(
                    Some(Principal::super_admin("olap-matrix")),
                    router.execute(&sql),
                )
                .await;
                let (rows, err) = rows_of(&res);
                assert!(err.is_empty(), "insert {id} 失败: {err} (rows={rows:?})");
            }
        }
    }
    (db, router)
}

/// 矩阵主测试：逐特性执行，断言"可执行 + 行形状合理"（值级正确性归 DataFusion
/// 与后续 pg-regress 对拍，此处验收 PKS 侧受理面）。
#[tokio::test]
async fn olap_pg_matrix() {
    let (_db, router) = setup().await;

    // (特性, SQL, 期望最小行数, 期望列数或 None=不查)
    let cases: Vec<(&str, &str, usize, Option<usize>)> = vec![
        // ── 聚合增强 ──
        ("GROUP BY + HAVING", "SELECT region, sum(amt) s FROM _olap_sales GROUP BY region HAVING sum(amt) > 100 ORDER BY region", 3, Some(2)),
        ("FILTER 聚合子句", "SELECT region, sum(amt) FILTER (WHERE qty > 1) AS f FROM _olap_sales GROUP BY region ORDER BY region", 3, Some(2)),
        // 期望行数按 PG 语义手算：GS=3(region组)+2(cat组)+1(空分组)=6；
        // ROLLUP=6(明细)+3(region小计)+1(总计)=10；CUBE=6+3+2+1=12
        ("GROUPING SETS", "SELECT region, cat, sum(amt) FROM _olap_sales GROUP BY GROUPING SETS ((region), (cat), ())", 6, Some(3)),
        ("ROLLUP", "SELECT region, cat, sum(amt) FROM _olap_sales GROUP BY ROLLUP (region, cat)", 10, Some(3)),
        ("CUBE", "SELECT region, cat, sum(amt) FROM _olap_sales GROUP BY CUBE (region, cat)", 12, Some(3)),
        ("DISTINCT ON（PG 特有）", "SELECT DISTINCT ON (region) region, cat, amt FROM _olap_sales ORDER BY region, amt DESC", 3, Some(3)),
        ("ORDER BY 聚合内", "SELECT array_agg(amt ORDER BY amt DESC) FROM _olap_sales", 1, Some(1)),
        // ── 窗口函数 ──
        ("ROW_NUMBER", "SELECT id, row_number() OVER (PARTITION BY region ORDER BY amt DESC) rn FROM _olap_sales", 24, Some(2)),
        ("RANK/GAP", "SELECT id, rank() OVER (ORDER BY qty), dense_rank() OVER (ORDER BY qty) FROM _olap_sales", 24, Some(3)),
        ("LAG/LEAD", "SELECT id, lag(amt, 1) OVER (ORDER BY id), lead(amt, 1) OVER (ORDER BY id) FROM _olap_sales", 24, Some(3)),
        ("滑动窗 FRAME", "SELECT id, sum(amt) OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND CURRENT ROW) FROM _olap_sales", 24, Some(2)),
        ("RANGE 帧累计", "SELECT id, sum(amt) OVER (ORDER BY id RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM _olap_sales", 24, Some(2)),
        ("GROUPS 帧", "SELECT id, sum(amt) OVER (ORDER BY qty GROUPS BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM _olap_sales", 24, Some(2)),
        ("NTILE", "SELECT id, ntile(4) OVER (ORDER BY amt) FROM _olap_sales", 24, Some(2)),
        ("命名 WINDOW 复用", "SELECT id, sum(amt) OVER w FROM _olap_sales WINDOW w AS (ORDER BY id)", 24, Some(2)),
        ("FIRST/LAST_VALUE", "SELECT id, first_value(amt) OVER (PARTITION BY region ORDER BY id) FROM _olap_sales", 24, Some(2)),
        // ── 子查询/CTE ──
        ("CTE(WITH)", "WITH r AS (SELECT region, sum(amt) s FROM _olap_sales GROUP BY region) SELECT * FROM r ORDER BY region", 3, Some(2)),
        ("递归 CTE", "WITH RECURSIVE cnt(x) AS (VALUES (1) UNION ALL SELECT x+1 FROM cnt WHERE x < 5) SELECT sum(x) FROM cnt", 1, Some(1)),
        ("LATERAL", "SELECT r.region, t.mx FROM (SELECT DISTINCT region FROM _olap_sales) r, LATERAL (SELECT max(amt) mx FROM _olap_sales WHERE region = r.region) t ORDER BY r.region", 3, Some(2)),
        ("标量子查询", "SELECT id, (SELECT max(amt) FROM _olap_sales) m FROM _olap_sales WHERE id <= 3", 3, Some(2)),
        ("EXISTS 子查询", "SELECT region FROM _olap_sales s WHERE EXISTS (SELECT 1 FROM _olap_sales WHERE region = s.region AND qty = 2) GROUP BY region", 3, Some(1)),
        ("INTERSECT", "SELECT region FROM _olap_sales WHERE cat='toy' INTERSECT SELECT region FROM _olap_sales WHERE cat='food'", 3, Some(1)),
        // ── 统计聚合 ──
        ("统计聚合族", "SELECT stddev_samp(amt), var_pop(amt), corr(amt, qty) FROM _olap_sales", 1, Some(3)),
        ("percentile_cont", "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY amt) FROM _olap_sales", 1, Some(1)),
        ("percentile_disc", "SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY amt) FROM _olap_sales", 1, Some(1)),
        ("mode()", "SELECT mode() WITHIN GROUP (ORDER BY qty) FROM _olap_sales", 1, Some(1)),
        ("top-k LIMIT", "SELECT region, count(*) FROM _olap_sales GROUP BY region ORDER BY count(*) DESC, region LIMIT 2", 2, Some(2)),
        // ── CASE/透视图 ──
        ("CASE 透视", "SELECT region, sum(CASE WHEN cat='toy' THEN amt ELSE 0 END) toy_amt FROM _olap_sales GROUP BY region", 3, Some(2)),
        ("CASE + ROLLUP", "SELECT region, sum(CASE WHEN cat='toy' THEN amt ELSE 0 END) FROM _olap_sales GROUP BY ROLLUP(region)", 4, Some(2)),
        ("EXISTS 计数", "SELECT count(*) FROM _olap_sales s WHERE EXISTS (SELECT 1 FROM _olap_sales WHERE region = s.region AND cat='toy')", 1, Some(1)),
        ("自 JOIN 聚合", "SELECT a.region, b.cat, count(*) FROM _olap_sales a JOIN _olap_sales b ON a.region=b.region GROUP BY a.region, b.cat", 6, Some(3)),
        ("UNION ALL 叠加", "SELECT region, sum(amt) FROM _olap_sales GROUP BY region UNION ALL SELECT 'TOTAL', sum(amt) FROM _olap_sales", 4, Some(2)),
    ];

    let mut pass = 0;
    let mut fail: Vec<String> = Vec::new();
    for (name, sql, min_rows, cols) in &cases {
        let res = scope_principal(
            Some(Principal::super_admin("olap-matrix")),
            router.execute(sql),
        )
        .await;
        let (rows, err) = rows_of(&res);
        let n = rows.len();
        let cols_ok = cols.map(|c| rows.first()
            .and_then(|r| r.as_object())
            .map(|o| o.len() == c)
            .unwrap_or(false))
            .unwrap_or(true);
        if err.is_empty() && n >= *min_rows && cols_ok {
            pass += 1;
            println!("[matrix] OK   {name:<24} rows={n}");
        } else if err.is_empty() {
            fail.push(format!("{name}: shape 不符 rows={n} want>={min_rows} cols={cols:?}"));
            println!("[matrix] BAD  {name:<24} rows={n} (shape)");
        } else {
            fail.push(format!("{name}: {err}"));
            println!("[matrix] ERR  {name:<24} {err}");
        }
    }
    println!("[matrix] ===== {pass}/{}/{} =====", pass + fail.len(), fail.len());
    for f in &fail {
        println!("[matrix] FAIL {f}");
    }
    // ── 自 JOIN ParserError 二分定位：同形变体逐个试 ──
    if fail.iter().any(|f| f.contains("自 JOIN")) {
        for (tag, sql) in [
            ("v1 裸别名自join+GROUP BY 别名列", "SELECT a.region, b.cat, count(*) FROM _olap_sales a JOIN _olap_sales b ON a.region=b.region GROUP BY a.region, b.cat"),
            ("v2 AS 别名同上", "SELECT a.region, b.cat, count(*) FROM _olap_sales AS a JOIN _olap_sales AS b ON a.region=b.region GROUP BY a.region, b.cat"),
            ("v3 不同表别名 join", "SELECT a.region, b.cat, count(*) FROM _olap_sales a JOIN _olap_sales2 b ON a.region=b.region GROUP BY a.region, b.cat"),
            ("v4 自join 无 GROUP", "SELECT count(*) FROM _olap_sales a JOIN _olap_sales b ON a.region=b.region"),
            ("v5 自join GROUP 裸列", "SELECT count(*) FROM _olap_sales a JOIN _olap_sales b ON a.region=b.region GROUP BY region, cat"),
            ("v6 自join 两表别名不同名", "SELECT count(*) FROM _olap_sales x JOIN _olap_sales y ON x.region=y.region GROUP BY x.region"),
        ] {
            let (_, err) = rows_of(&scope_principal(
                Some(Principal::super_admin("olap-matrix")),
                router.execute(sql),
            ).await);
            println!("[matrix][bisect] {tag}: {}", if err.is_empty() { "OK" } else { &err });
        }
    }
    // ── GROUPING SETS/ROLLUP 缺行深挖：打印实际返回（诊断空分组行去哪了）──
    for name in ["GROUPING SETS", "ROLLUP"] {
        let sql = cases.iter().find(|(n, _, _, _)| *n == name).map(|(_, s, _, _)| *s).unwrap();
        let (rows, err) = rows_of(&scope_principal(
            Some(Principal::super_admin("olap-matrix")),
            router.execute(sql),
        ).await);
        println!("[matrix][probe] {name}: err={err} rows={}", rows.len());
        for r in rows.iter().take(14) {
            println!("[matrix][probe]   {r}");
        }
    }
    // 基线：过半防整体退化；gap 清单按输出人工裁决
    assert!(
        pass * 2 >= (pass + fail.len()),
        "OLAP 受理面通过率 <50%：{pass}/{}",
        pass + fail.len()
    );
}
