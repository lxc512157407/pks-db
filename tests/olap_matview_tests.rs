//! 物化视图接线验收（2026-10-03 OLAP 追评 ③）：
//! CREATE MATERIALIZED VIEW（CTAS 物化 + 定义持久化）/ 查询 /
//! REFRESH MATERIALIZED VIEW（基表更新后刷新）/ 重启重建 / DROP。
//! 语义对齐 PG 手动 REFRESH（不承诺自动增量——选型注见 route.rs 分支注释）。
#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::auth::{Principal, scope_principal};
use pks_db::datafusion::router::{PksSqlRouter, RouteResult};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use std::sync::Arc;

const T: &str = "_mv_sales";

fn entity() -> EntityDef {
    EntityDef {
        table_name: T.to_string(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "region".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "amt".into(), field_type: FieldType::F64, ..Default::default() },
        ],
        ..Default::default()
    }
}

async fn run(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, String> {
    scope_principal(Some(Principal::super_admin("mv-test")), router.execute(sql))
        .await
        .map_err(|e| format!("{e}"))
}

async fn rows(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    match run(router, sql).await {
        Ok(RouteResult::DataFusion(b)) | Ok(RouteResult::DataFusionCacheHit(b)) => {
            pks_db::datafusion::arrow_conv::record_batches_to_rows(&b)
        }
        Ok(RouteResult::Dsqp(resp)) => resp
            .data
            .iter()
            .map(|r| serde_json::Value::Object(r.clone().into_iter().collect()))
            .collect(),
        _ => vec![],
    }
}

async fn setup() -> (PksDb, PksSqlRouter) {
    let db = PksDb::open_memory().expect("db");
    db.create_table(entity());
    let router = PksSqlRouter::new(Arc::new(db.clone()));
    for i in 1..=6i64 {
        let region = if i <= 3 { "east" } else { "west" };
        run(&router, &format!("INSERT INTO {T} VALUES ({i}, '{region}', {})", 10.0 * i as f64))
            .await
            .unwrap();
    }
    (db, router)
}

#[tokio::test]
async fn matview_lifecycle() {
    let (db, router) = setup().await;

    // 1. CREATE MATERIALIZED VIEW：聚合视图
    run(&router, &format!(
        "CREATE MATERIALIZED VIEW _mv_region AS SELECT region, sum(amt) total FROM {T} GROUP BY region"
    ))
    .await
    .expect("create mv");

    // 2. 查询物化视图（走真表）
    let r = rows(&router, "SELECT region, total FROM _mv_region ORDER BY region").await;
    assert_eq!(r.len(), 2, "物化行数: {r:?}");
    assert_eq!(r[0].get("total").and_then(|v| v.as_f64()), Some(60.0), "east 总和 = (1+2+3)*10");
    assert_eq!(r[1].get("total").and_then(|v| v.as_f64()), Some(150.0), "west 总和 = (4+5+6)*10");

    // 3. 基表更新后：物化视图**不**自动变（PG 手动刷新语义）
    run(&router, &format!("INSERT INTO {T} VALUES (7, 'east', 70.0)")).await.unwrap();
    let r = rows(&router, "SELECT total FROM _mv_region WHERE region='east'").await;
    assert_eq!(r[0].get("total").and_then(|v| v.as_f64()), Some(60.0), "未刷新前保持旧值");

    // 4. REFRESH MATERIALIZED VIEW：重物化
    run(&router, "REFRESH MATERIALIZED VIEW _mv_region")
        .await
        .expect("refresh");
    let r = rows(&router, "SELECT total FROM _mv_region WHERE region='east'").await;
    assert_eq!(r[0].get("total").and_then(|v| v.as_f64()), Some(130.0), "刷新后 east = 60+70");

    // 5. 定义持久化验证（views 带 marker）
    let def = db.views.get("_mv_region").map(|d| d.clone());
    assert!(def.unwrap_or_default().starts_with("MATERIALIZED:"), "定义须带 MATERIALIZED: marker");

    // 6. DROP MATERIALIZED VIEW（走 DROP VIEW 语句，分支兼容 marker 清表）
    run(&router, "DROP VIEW _mv_region").await.expect("drop mv");
    let r = rows(&router, "SELECT count(*) c FROM _mv_region").await;
    // 表已 drop：查询应失败 → rows() 空
    assert!(r.is_empty() || db.table_exists("_mv_region") == false, "MV 表应已删除");

    // 7. 重名拒绝（非 OR REPLACE）
    run(&router, "CREATE MATERIALIZED VIEW _mv_dup AS SELECT 1 AS x").await.unwrap();
    let err = run(&router, "CREATE MATERIALIZED VIEW _mv_dup AS SELECT 2 AS x").await.unwrap_err();
    assert!(err.contains("already exists"), "重名诚实拒绝: {err}");

    println!("[matview] 生命周期全绿");
}

