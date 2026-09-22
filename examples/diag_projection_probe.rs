//! BATCH-28 归因探针：pks-native sweep 23 条 mismatch 的最小复现。
//!
//! 症状群（target/slt-ledger-pks-native/slt-ledger-latest.json）：
//! - A 投影裁剪失灵：`SELECT id, tf FROM types_t` 返回全列（types:48/v2:298/316/basis:29）
//! - B COUNT 错值/窗口末行 NULL：types:83 `[4,3,3,2]`（7-🔴-4 前科）、v2:196/207
//!
//! 归因三分：本批改动（写侧 I64 矫正/UDF/TIME 改写）/ 同事 zone-hint WIP
//! （pks_provider +3 行调试打印、pax_io_v5/zone_map 未提交）/ 预存。
//! 本探针在干净单进程环境复刻 types_t 两条路径，钉死症状是否常驻。
//!
//! 运行：`cargo run --example diag_projection_probe --features sql-full`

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
        "DROP TABLE IF EXISTS types_t",
        "CREATE TABLE types_t (id BIGINT PRIMARY KEY, ti BIGINT, tf DOUBLE, ts VARCHAR, tb BOOLEAN)",
        "INSERT INTO types_t VALUES (1, 100, 1.5, 'hello', true)",
        "INSERT INTO types_t VALUES (2, -200, -2.25, 'world', false)",
        "INSERT INTO types_t VALUES (3, 0, NULL, NULL, NULL)",
        "INSERT INTO types_t VALUES (4, NULL, 7.5, 'x', true)",
        "DROP TABLE IF EXISTS users",
        "CREATE TABLE users (id BIGINT PRIMARY KEY, name VARCHAR, age INT)",
        "INSERT INTO users VALUES (1, 'alice', 30), (3, 'carol', 35), (2, 'bob', 22)",
    ] {
        if let Err(e) = run(&router, s).await {
            println!("SETUP 失败 {s}: {e}");
            return;
        }
    }

    let probes: &[(&str, &str)] = &[
        ("P1 投影两列", "SELECT id, tf FROM types_t WHERE tf < 0"),
        ("P2 投影单列+过滤", "SELECT name FROM users WHERE age > 26"),
        ("P3 四列 COUNT", "SELECT COUNT(ti), COUNT(tf), COUNT(ts), COUNT(tb) FROM types_t"),
        ("P3b 单列 COUNT", "SELECT COUNT(ti) FROM types_t"),
        ("P3c 两列 COUNT", "SELECT COUNT(ti), COUNT(tb) FROM types_t"),
        ("P4 负数过滤投影", "SELECT code FROM hetero_probe WHERE qty = -3"),
    ];
    for (tag, sql) in probes {
        if sql.starts_with("SELECT code") {
            // hetero_probe 表先建
            let _ = run(&router, "CREATE TABLE hetero_probe (code VARCHAR PRIMARY KEY, qty INT, neg INT, note VARCHAR)").await;
            let _ = run(&router, "INSERT INTO hetero_probe VALUES ('k7', -3, -3, NULL)").await;
        }
        match run(&router, sql).await {
            Ok(rows) => println!("[{tag}] OK {} 行: {:?}", rows.len(), rows),
            Err(e) => println!("[{tag}] ERR: {}", e.chars().take(150).collect::<String>()),
        }
    }
}
