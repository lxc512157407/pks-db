//! b49r_df_exec_repro_tests（自 mysql_type_bridge.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use crate::context::PksSessionContext;
use crate::engine::PksDb;
use std::sync::Arc;

/// 7 行改写后 SQL 的 DF 执行复现（CONV CAST 链是否真报 Utf8+Int64）。
#[tokio::test]
async fn line7_df_exec() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let c = PksSessionContext::new(&db);
    let r = c
        .sql("select CAST(CONV('31',16,10) AS BIGINT)+1,CAST(concat(CAST(CONV('31',16,10) AS BIGINT)) AS BIGINT)+1,-CAST(CONV('f',16,10) AS BIGINT);")
        .await;
    eprintln!("L7EXEC={:?}", r.as_ref().map(|b| b.len()).map_err(|e| e.to_string()));
    let _ = r;
}
