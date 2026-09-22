//! BATCH-31 探针：AUTO_INCREMENT 三路语义验证（archive.slt 形态）。
//! - R1 显式 NULL（MySQL = 请求自增分配）：INSERT INTO t5 VALUES (NULL, 'foo')
//! - R2 缺列（部分列 INSERT）：INSERT INTO t5 (b) VALUES ('foo')
//! - R3 显式值（不干预）：INSERT INTO t5 VALUES (5, 'foo') → id=5
//! - R4 读回：SELECT * 自增列无 NULL、值单调
//! 运行：`cargo run --example diag_auto_increment --features sql-full`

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
        "CREATE TABLE t5 (`a` int(11) NOT NULL auto_increment, b char(12), PRIMARY KEY (`a`))",
        // schema 直查：确认 router 识别是否置位（B31 归因）
        "__SCHEMA_DUMP__",
        "INSERT INTO t5 VALUES (NULL, 'foo')",
        "INSERT INTO t5 (b) VALUES ('bar')",
        "INSERT INTO t5 VALUES (5, 'explicit')",
        "INSERT INTO t5 VALUES (NULL, 'baz')",
        "SELECT a, b FROM t5 ORDER BY a",
        // 非 PK 自增（UNIQUE 自增列）辅助形态
        "CREATE TABLE t6 (id INT PRIMARY KEY, seq INT NOT NULL AUTO_INCREMENT, v VARCHAR(10))",
        "INSERT INTO t6 (id, v) VALUES (1, 'x')",
        "INSERT INTO t6 (id, seq, v) VALUES (2, 100, 'y')",
        "INSERT INTO t6 (id, v) VALUES (3, 'z')",
        "SELECT id, seq, v FROM t6 ORDER BY id",
        // R5：无 PK 自增表（archive.slt:4123 残留 5 条的形态）
        "CREATE TABLE t7 (a INT NOT NULL AUTO_INCREMENT, b BLOB)",
        "INSERT INTO t7 VALUES (NULL, NULL), (NULL, NULL)",
        "INSERT INTO t7 VALUES (NULL, 'x')",
        "SELECT a, b FROM t7 ORDER BY a",
    ] {
        if s == "__SCHEMA_DUMP__" {
            for t in ["t5", "t7"] {
                if let Some(e) = db.get_entity(t) {
                    let flags: Vec<String> = e
                        .fields
                        .iter()
                        .map(|f| format!("{}(ai={},pk={},null={})", f.name, f.auto_increment, f.primary_key, f.nullable))
                        .collect();
                    println!("[SCHEMA] {t}: {}", flags.join(", "));
                } else {
                    println!("[SCHEMA] {t}: <未注册>");
                }
            }
            continue;
        }
        match run(&router, s).await {
            Ok(rows) => println!("[OK  ] {s} -> {} 行 {:?}", rows.len(), rows),
            Err(e) => println!("[ERR ] {s} -> {}", e.chars().take(150).collect::<String>()),
        }
    }
}
