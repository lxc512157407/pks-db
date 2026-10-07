//! 传统 OLAP 覆盖率补测（矩阵 32 项之外的清单项）。
#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::auth::{Principal, scope_principal};
use pks_db::datafusion::router::{PksSqlRouter, RouteResult};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use std::sync::Arc;

async fn setup() -> PksSqlRouter {
    let db = PksDb::open_memory().expect("db");
    db.create_table(EntityDef {
        table_name: "_cov".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "g".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    });
    let router = PksSqlRouter::new(Arc::new(db));
    for i in 1..=8i64 {
        let g = if i <= 4 { "a" } else { "b" };
        run(&router, &format!("INSERT INTO _cov VALUES ({i}, '{g}', {i})")).await.unwrap();
    }
    router
}

async fn run_raw(r: &PksSqlRouter, sql: &str) -> Result<RouteResult, String> {
    scope_principal(Some(Principal::super_admin("cov")), r.execute(sql))
        .await
        .map_err(|e| format!("{e}"))
}

async fn run(r: &PksSqlRouter, sql: &str) -> Result<usize, String> {
    scope_principal(Some(Principal::super_admin("cov")), r.execute(sql))
        .await
        .map(|res| match res {
            RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
                pks_db::datafusion::arrow_conv::record_batches_to_rows(&b).len()
            }
            RouteResult::Dsqp(resp) if resp.status != "error" => resp.data.len(),
            RouteResult::Multi(sets) => sets.len(),
            _ => 0,
        })
        .map_err(|e| format!("{e}"))
}

#[tokio::test]
async fn traditional_olap_coverage_extra() {
    let router = setup().await;
    let cases: Vec<(&str, &str)> = vec![
        // 分组扩展边角
        ("GROUPING() 函数", "SELECT region_g, GROUPING(region_g) FROM (SELECT g AS region_g, sum(v) s FROM _cov GROUP BY ROLLUP(g)) t GROUP BY region_g"),
        // 窗口排名函数
        ("percent_rank/cume_dist", "SELECT id, percent_rank() OVER (ORDER BY v), cume_dist() OVER (ORDER BY v) FROM _cov"),
        // 窗口帧 EXCLUDE（SQL:2011）
        ("帧 EXCLUDE TIES", "SELECT id, sum(v) OVER (ORDER BY g ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW EXCLUDE TIES) FROM _cov"),
        // EXCEPT 集合差
        ("EXCEPT", "SELECT g FROM _cov WHERE id<=4 EXCEPT SELECT g FROM _cov WHERE id>6"),
        // CUBE 多维
        ("CUBE 3 列", "SELECT g, v, count(*) FROM _cov GROUP BY CUBE (g, v)"),
        // ROLLUP + HAVING + GROUPING 组合
        ("ROLLUP+HAVING", "SELECT g, sum(v) FROM _cov GROUP BY ROLLUP(g) HAVING sum(v) > 10"),
        // TABLESAMPLE（SQL:2003）
        ("TABLESAMPLE", "SELECT count(*) FROM _cov TABLESAMPLE BERNOULLI (50)"),
        // EXPLAIN 前缀
        ("EXPLAIN", "EXPLAIN SELECT g, sum(v) FROM _cov GROUP BY g"),
        // PIVOT 语法（SQL Server/Oracle 传统 OLAP 口径）
        ("PIVOT", "SELECT * FROM (SELECT g, v FROM _cov) PIVOT (sum(v) FOR g IN ('a','b'))"),
        // MERGE（SQL:2003 upsert 标准）
        ("MERGE", "MERGE INTO _cov t USING (SELECT 1 AS id, 'a' AS g, 99 AS v) s ON t.id = s.id WHEN MATCHED THEN UPDATE SET v = s.v"),
        // 数值 grouping sets 空组
        ("GROUPING SETS 空组", "SELECT g, count(*) FROM _cov GROUP BY GROUPING SETS ((g), ())"),
    ];
    let mut ok = 0;
    for (name, sql) in &cases {
        match run(&router, sql).await {
            Ok(n) => {
                ok += 1;
                println!("[cov2] OK   {name:<22} rows={n}");
            }
            Err(e) => println!("[cov2] MISS {name:<22} {}", e.chars().take(90).collect::<String>()),
        }
    }
    println!("[cov2] ===== 补测 {ok}/{} =====", cases.len());
}

fn variant_name(r: &RouteResult) -> &'static str {
    match r {
        RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_) => "DataFusion",
        RouteResult::Dsqp(_) => "Dsqp",
        RouteResult::Multi(_) => "Multi",
        _ => "other",
    }
}

/// 时间戳时区渲染探针（格式层二波定位）。
#[tokio::test]
async fn timestamp_tz_probe() {
    let router = setup().await;
    for (tag, sql) in [
        ("tstz", "SELECT '2006-08-13 12:34:56-07'::timestamptz"),
        ("ts", "SELECT '2006-08-13 12:34:56'::timestamp"),
        ("date", "SELECT '2006-08-13'::date"),
    ] {
        match run(&router, sql).await {
            Ok(n) => println!("[ts] OK   {tag} rows={n}"),
            Err(e) => println!("[ts] MISS {tag} {}", e.chars().take(70).collect::<String>()),
        }
        // 注意：run() 已执行过同一 SQL，二次执行命中执行缓存 → CacheHit 变体
        if let Ok(RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b)) = run_raw(&router, sql).await {
            println!("[ts] {tag} arrow_type = {:?}", b[0].column(0).data_type());
            let rows = pks_db::datafusion::arrow_conv::record_batches_to_rows(&b);
            let v = rows[0].as_object().and_then(|o| o.values().next().cloned());
            println!("[ts] {tag} value = {:?}", v);
        }
    }
}

/// PG 建表子句受理探针：INHERITS / TABLESPACE / LOCATION。
#[tokio::test]
async fn pg_create_clause_probe() {
    let router = setup().await;
    for (tag, sql) in [
        ("INHERITS", "CREATE TABLE _ic1 (x int4) INHERITS (_cov)"),
        ("TABLESPACE", "CREATE TABLE _ic2 (x int4) TABLESPACE regress_tblspace"),
    ] {
        match run(&router, sql).await {
            Ok(_) => println!("[ic] OK   {tag}"),
            Err(e) => println!("[ic] MISS {tag:<12} {}", e.chars().take(70).collect::<String>()),
        }
    }
}

/// PG 类型别名受理探针（fixture 根修二阶段定位）。
#[tokio::test]
async fn pg_type_alias_probe() {
    let router = setup().await;
    for ty in ["int2", "int4", "int8", "float4", "float8", "name", "text", "path", "point", "oid", "char(16)", "varchar"] {
        let tname: String = ty.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let sql = format!("CREATE TABLE _probe_{tname} (c {ty})");
        let _ = &sql;
        match run(&router, &sql).await {
            Ok(_) => println!("[tp] OK   {ty}"),
            Err(e) => println!("[tp] MISS {ty:<10} {}", e.chars().take(70).collect::<String>()),
        }
    }
}
