//! b49r_cast_bisect2_tests（自 mysql_type_bridge.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use crate::context::PksSessionContext;
use crate::engine::PksDb;
use std::sync::Arc;

#[tokio::test]
async fn cast_bisect2() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let c = PksSessionContext::new(&db);
    for sql in [
        "select CAST(CONV('31',16,10) AS BIGINT)+1;",
        "select CAST(CONV('31', 16, 10) AS BIGINT)+1;",
    ] {
        let r = c.sql(sql).await;
        eprintln!("B2 [{sql}] => {:?}", r.as_ref().map(|b| b.len()).map_err(|e| e.to_string().chars().take(100).collect::<String>()));
    }
}
