//! 7-🔴-1 行翻倍最小化定位（2026-09-20）。
//! 已锁定：写入正常（DF 臂 2 行正确），DSQP 臂膨胀且倍数疑似随查询次数增长。
//! 本测试在无干扰环境下精确测量倍数序列：K 次同款谓词查询的行数序列。
#![cfg(feature = "sql-full")]

use pks_db::auth::{scope_principal, Principal};
use pks_db::PksDb;
use serde_json::Value;
use std::sync::Arc;

async fn rows(router: &pks_db::datafusion::PksSqlRouter, sql: &str) -> Vec<Value> {
    let sql_owned = sql.to_string();
    let r = router;
    scope_principal(Some(Principal::super_admin("dbl-probe")), async move {
        r.execute_rows(&sql_owned).await
    })
    .await
    .unwrap_or_else(|e| panic!("{sql} 失败: {e}"))
}

#[tokio::test]
async fn doubling_sequence_probe() {
    let db = PksDb::open_memory().expect("db");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));
    // 复刻 diag SETUP 完整前缀（upd_split/types_t/upd_t/users_t + 实验 1-5 的
    // 查询与写操作），再建新表看首查是否翻倍——全局状态触发器定位
    for s in [
        "CREATE TABLE upd_split (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT, val2 BIGINT)",
        "INSERT INTO upd_split VALUES (1, 'a', 10, 10), (2, 'b', 20, 20), (3, 'b', 30, 30), (4, 'a', 20, 20)",
        "INSERT INTO upd_split VALUES (5, 'c', NULL, NULL), (6, 'c', 40, 40)",
        "CREATE TABLE types_t (id BIGINT PRIMARY KEY, ti BIGINT, tf DOUBLE, ts VARCHAR, tb BOOLEAN)",
        "INSERT INTO types_t VALUES (1, 100, 1.5, 'hello', true)",
        "INSERT INTO types_t VALUES (2, -200, -2.25, 'world', false)",
        "INSERT INTO types_t VALUES (3, 0, 0.0, '', NULL)",
        "INSERT INTO types_t VALUES (4, NULL, NULL, NULL, true)",
        "CREATE TABLE upd_t (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO upd_t VALUES (1, 'a', 10), (2, 'b', 20), (3, 'b', 30)",
        "CREATE TABLE users_t (id BIGINT PRIMARY KEY, age BIGINT)",
        "INSERT INTO users_t VALUES (1, 30), (2, 25), (3, 35)",
    ] {
        rows(&router, s).await;
    }
    // diag 实验 1-5 的查询前缀——环境变量开关做二分：
    //   Q1=upd_split grp='b' ×3 / Q2=types_t 全表 ×3 / Q3=upd_t grp='b' ×1
    let sw = |k: &str| std::env::var(k).is_ok();
    if sw("Q1") {
        for _ in 0..3 {
            let _ = rows(&router, "SELECT id, val FROM upd_split WHERE grp = 'b'").await;
        }
    }
    if sw("Q2") {
        for _ in 0..3 {
            let _ = rows(&router, "SELECT id, ti FROM types_t").await;
        }
    }
    if sw("Q3") {
        let _ = rows(&router, "SELECT id, val FROM upd_t WHERE grp = 'b'").await;
    }

    // 主角：全新表，首查即测
    for s in [
        "CREATE TABLE t (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
        "INSERT INTO t VALUES (1, 'a', 10), (2, 'b', 20), (3, 'b', 30)",
    ] {
        rows(&router, s).await;
    }
    let r = rows(&router, "SELECT id, val FROM t WHERE grp = 'b'").await;
    eprintln!(
        "前缀[Q1={} Q2={} Q3={}] 新表首查行数={}（应 2）",
        sw("Q1"), sw("Q2"), sw("Q3"), r.len()
    );
    // 7-🔴-1 回归锚点：GSI 表维度隔离后，跨表同名字段查询不得互相污染
    // （修复前 Q1+Q3 前缀下此查询返回 6 行 = 3 表 keys 各一份）
    assert_eq!(r.len(), 2, "7-🔴-1 回归：行数 {}（应 2）", r.len());
    // GSI 命中路径本身仍须工作（本表 grp='b' 索引命中 2 行）
    let r2 = rows(&router, "SELECT id, val FROM t WHERE grp = 'b'").await;
    assert_eq!(r2.len(), 2, "GSI 命中路径回归");
}
