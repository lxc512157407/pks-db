//! BATCH-141 定层探针 + 回归锚：`Utf8 函数列 + 多字节字面量列同句` 的
//! Latin-1 宽化 bug（octet_length 6→12 / hex 串变宽化形态）。
//!
//! 定层链（2026-10-27 破案实录，BATCH-141 回填）：
//! - 纯 DF SessionContext：不复现（tests/mojibake_repro.rs 三断言绿）；
//! - pks ctx 内层（无 rewrite 链）：不复现；
//! - pks `sql_dataframe`（全量 rewrite 链）：复现 → 逐规则二分锁定
//!   `rewrite_mysql_dialect_expressions`；
//! - 根因：触发词门 `upper.contains("B'")` 被任何**以 b/B 结尾的字符串
//!   字面量**（`'ab'` 的 B+闭引号构成字面 `B'` 子串）误中进慢路径；慢路径
//!   字符串跳过循环逐字节 `push(b as char)` 把 UTF-8 多字节按 Latin-1 宽化。
//!   （`UPPER('ab')` 与 `'中文'` 同句即触发——BATCH-141 现象矩阵全解。）
//! - 修复：两处字符串跳过循环改字节区间搬运（`&sql[start..i]`）。

use crate::context::PksSessionContext;
use crate::engine::PksDb;
use std::sync::Arc;

async fn utf8_col(c: &PksSessionContext, sql: &str, idx: usize) -> String {
    let df = c.sql_dataframe(sql).await.expect("sql");
    let batches = df.collect().await.expect("collect");
    let a = batches[0]
        .column(idx)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::StringArray>()
        .expect("utf8 col");
    format!("{:02X?}", a.value(0).as_bytes().to_vec())
}

/// 回归锚 1：'ab' 字面量（B+闭引号=B' 触发形态）+ 中文字面量同句——
/// 经 sql_dataframe 全量链后字面量列字节保真。
#[tokio::test]
async fn pks_context_utf8_fn_vs_multibyte_literal() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let c = PksSessionContext::new(&db);
    let mixed = utf8_col(&c, "SELECT upper('ab'), '中文'", 1).await;
    assert_eq!(
        mixed, "[E4, B8, AD, E6, 96, 87]",
        "BATCH-141 回归锚：'ab' 触发形态下字面量列保真（实测 {mixed}）"
    );
}

/// 回归锚 2：BATCH-141 原始复现形——upper + octet_length('中文') 同句 = 6。
#[tokio::test]
async fn pks_context_octet_length_pair() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let c = PksSessionContext::new(&db);
    let df = c
        .sql_dataframe("SELECT upper('ab'), octet_length('中文')")
        .await
        .expect("sql");
    let batches = df.collect().await.expect("collect");
    match batches[0]
        .column(1)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::Int32Array>()
    {
        Some(a) => assert_eq!(a.value(0), 6, "octet_length('中文') 应为 6（bug 实测 12）"),
        None => panic!("col1 非 Int32：{:?}", batches[0].column(1).data_type()),
    }
}

// affected 计数探针：DF 回退面 INSERT 的 collect 产物 schema 是否含 count 列。
#[tokio::test]
async fn df_fallback_insert_count_plan_shape() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let c = PksSessionContext::new(&db);
    c.sql_dataframe("CREATE TABLE t(id INT, name VARCHAR(20), score INT)")
        .await
        .expect("create")
        .collect()
        .await
        .expect("create collect");
    let df = c
        .sql_dataframe("INSERT INTO t VALUES (1, (75), 80)")
        .await
        .expect("insert plan");
    let batches = df.collect().await.expect("insert collect");
    let schema = batches[0].schema();
    eprintln!(
        "insert fallback batch: cols={:?} rows={}",
        schema
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect::<Vec<_>>(),
        batches[0].num_rows()
    );
}
