//! BATCH-32 探针：ST_* 空间函数族端到端（gis-rtree 形态）。
//! - INSERT 构造落库（ST_GeomFromText → GEOMETRY/Bytes 列）
//! - 谓词过滤（ST_Within / ST_Disjoint）
//! - 投影回显（ST_AsText）
//! 运行：`cargo run --example diag_spatial --features sql-full`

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
        "CREATE TABLE t1 (fid INT NOT NULL AUTO_INCREMENT PRIMARY KEY, g GEOMETRY NOT NULL)",
        "INSERT INTO t1 (g) VALUES (ST_GeomFromText('LineString(1 1, 2 2)'))",
        "INSERT INTO t1 (g) VALUES (ST_GeomFromText('Polygon((140 140,160 140,160 160,140 160,140 140))'))",
        "INSERT INTO t1 (g) VALUES (ST_PointFromText('POINT(10 10)'))",
        "INSERT INTO t1 (g) VALUES (ST_PolygonFromText('POLYGON((0 0,1 0,1 1,0 0))'))",
        "SELECT fid, ST_AsText(g) FROM t1",
        "SELECT COUNT(*) FROM t1 WHERE ST_Within(g, ST_GeomFromText('Polygon((140 140,160 140,160 160,140 160,140 140))'))",
        "SELECT COUNT(*) FROM t1 WHERE ST_Disjoint(g, ST_GeomFromText('POINT(0 0)'))",
        // 大小写变体（语料 23 处 ST_GEOMFROMTEXT）
        "INSERT INTO t1 (g) VALUES (ST_GEOMFROMTEXT('LINESTRING(5 5, 6 6)'))",
        "SELECT COUNT(*) FROM t1",
    ] {
        match run(&router, s).await {
            Ok(rows) => {
                let show: Vec<String> = rows
                    .iter()
                    .take(3)
                    .map(|r| r.to_string())
                    .collect();
                println!("[OK  ] {} -> {} 行 {}", s, rows.len(), show.join(" | "));
            }
            Err(e) => println!("[ERR ] {s} -> {}", e.chars().take(150).collect::<String>()),
        }
    }
}
