//! 回归锚：select1.test:4593 列值互换（2026-10-11 定位）。
//!
//! 现象：`SELECT d, c FROM t1 ORDER BY 2,1` 引擎返回 {d:102, c:101}——
//! 值↔列名错配（真值 d=101, c=102）。SLT 侧 10-05 绿 → 10-09 红引入。
//!
//! 对照矩阵：全列/自然序/无 ORDER BY/无索引 四组，隔离交换发生的层。

use pks_auth::{Principal, scope_with_auth};
use pks_datafusion::{PksSqlRouter, RouteResult};
use pks_engine::PksDb;
use serde_json::json;
use std::sync::Arc;

async fn exec(r: &PksSqlRouter, sql: &str) {
    scope_with_auth(Some(Principal::super_admin("colswap-reg")), None, async {
        r.execute(sql).await.expect("exec");
    })
    .await
}

async fn select_rows(
    r: &PksSqlRouter,
    sql: &str,
) -> Vec<std::collections::HashMap<String, serde_json::Value>> {
    scope_with_auth(Some(Principal::super_admin("colswap-reg")), None, async {
        match r.execute(sql).await.expect("select") {
            RouteResult::Dsqp(resp) => resp.data,
            other => panic!("意外通道: {other:?} | SQL: {sql}"),
        }
    })
    .await
}

async fn setup(r: &PksSqlRouter, with_index: bool) {
    exec(r, "CREATE TABLE t1(a INTEGER, b INTEGER, c INTEGER, d INTEGER, e INTEGER)").await;
    // select1.test 首行（乱序列插入）：a=104 b=100 c=102 d=101 e=103
    exec(r, "INSERT INTO t1(e,c,b,d,a) VALUES(103,102,100,101,104)").await;
    if with_index {
        exec(r, "CREATE INDEX idx_t1_cd ON t1(c, d)").await;
    }
}

/// 主形态：SELECT d, c（投影序 ≠ 字母序）+ ORDER BY 位置引用 + 覆盖索引。
#[tokio::test]
async fn colswap_select_dc_order_by_position() {
    let db = Arc::new(PksDb::open_memory().expect("memory db"));
    let r = PksSqlRouter::new(Arc::clone(&db));
    setup(&r, true).await;

    let rows = select_rows(&r, "SELECT d,        c   FROM t1\n ORDER BY 2,1").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["d"], json!(101), "d 真值 101（引擎给了 c 的值=值列错配）");
    assert_eq!(rows[0]["c"], json!(102), "c 真值 102（引擎给了 d 的值）");
}

/// 对照 1：全列投影 —— 存储落盘本身是否已互换。
#[tokio::test]
async fn colswap_full_columns_baseline() {
    let db = Arc::new(PksDb::open_memory().expect("memory db"));
    let r = PksSqlRouter::new(Arc::clone(&db));
    setup(&r, true).await;

    let rows = select_rows(&r, "SELECT a, b, c, d, e FROM t1").await;
    assert_eq!(rows[0]["c"], json!(102), "全列 c 真值 102");
    assert_eq!(rows[0]["d"], json!(101), "全列 d 真值 101");
}

/// 对照 2：字母序投影（SELECT c, d）—— 交换是否只在"投影序≠字母序"出现。
#[tokio::test]
async fn colswap_natural_order_projection() {
    let db = Arc::new(PksDb::open_memory().expect("memory db"));
    let r = PksSqlRouter::new(Arc::clone(&db));
    setup(&r, true).await;

    let rows = select_rows(&r, "SELECT c, d FROM t1").await;
    assert_eq!(rows[0]["c"], json!(102), "自然序 c 真值 102");
    assert_eq!(rows[0]["d"], json!(101), "自然序 d 真值 101");
}

/// 对照 3：无索引 —— 隔离 index-only 合成路径。
#[tokio::test]
async fn colswap_without_index() {
    let db = Arc::new(PksDb::open_memory().expect("memory db"));
    let r = PksSqlRouter::new(Arc::clone(&db));
    setup(&r, false).await;

    let rows = select_rows(&r, "SELECT d, c FROM t1 ORDER BY 2,1").await;
    assert_eq!(rows[0]["d"], json!(101), "无索引 d 真值 101");
    assert_eq!(rows[0]["c"], json!(102), "无索引 c 真值 102");
}

/// 对照 4：无 ORDER BY —— 隔离排序层。
#[tokio::test]
async fn colswap_without_order_by() {
    let db = Arc::new(PksDb::open_memory().expect("memory db"));
    let r = PksSqlRouter::new(Arc::clone(&db));
    setup(&r, true).await;

    let rows = select_rows(&r, "SELECT d, c FROM t1").await;
    assert_eq!(rows[0]["d"], json!(101), "无 ORDER BY d 真值 101");
    assert_eq!(rows[0]["c"], json!(102), "无 ORDER BY c 真值 102");
}

/// 存储层直查（绕过 executor）：分割 存储层交换 vs 执行层交换。
#[tokio::test]
async fn colswap_storage_layer_direct() {
    let db = Arc::new(PksDb::open_memory().expect("memory db"));
    let r = PksSqlRouter::new(Arc::clone(&db));
    setup(&r, true).await;

    let storage = db.storage();
    // 全行扫描：field_names 与 values 的原始配对
    let full = storage.scan("t1").expect("scan");
    for row in &full {
        let pairs: Vec<(String, String)> = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .map(|(n, v)| (n.clone(), format!("{v:?}")))
            .collect();
        eprintln!("[STORE-scan] key={} pairs={pairs:?}", row.key);
    }
    // 投影扫描 [d, c]
    let proj = storage
        .scan_projected("t1", &["d".to_string(), "c".to_string()])
        .expect("scan_projected");
    for row in &proj {
        let pairs: Vec<(String, String)> = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .map(|(n, v)| (n.clone(), format!("{v:?}")))
            .collect();
        eprintln!("[STORE-proj] key={} pairs={pairs:?}", row.key);
        for (n, v) in row.field_names.iter().zip(row.values.iter()) {
            let j = v.to_json_value();
            if n == "d" {
                assert_eq!(j, json!(101), "存储层投影 d 应=101");
            }
            if n == "c" {
                assert_eq!(j, json!(102), "存储层投影 c 应=102");
            }
        }
    }
    assert!(!proj.is_empty(), "投影扫描应有行");
}
