//! v14 seg1 回归复现（2026-10-16）：aggregates.slt:232
//! `select sum(null::int4) from generate_series(1,3);`
//! 跑批 60s 硬杀 + 共享库毒化熔断。本文件直连 router 复现并钉死。
//! 根因定位后此文件保留为回归锚（BATCH-79 候选）。

use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sum_null_cast_generate_series_no_hang() {
    let db = Arc::new(pks_datafusion::engine::PksDb::open_memory().expect("open_memory"));
    let router = pks_datafusion::router::PksSqlRouter::new(Arc::clone(&db));

    // 与语料同族的三条形态（int4/int8/numeric cast null + generate_series）
    for sql in [
        "select sum(null::int4) from generate_series(1,3);",
        "select sum(null::int8) from generate_series(1,3);",
        "select sum(null::numeric) from generate_series(1,3);",
    ] {
        let r = tokio::time::timeout(Duration::from_secs(20), router.execute(sql)).await;
        match r {
            // 正常返回（Ok 或 Err 都算"不挂死"——能力差距可以报错，不能挂）
            Ok(_) => {}
            Err(_elapsed) => {
                panic!("HANG REPRODUCED: {sql} 超过 20s 未返回（跑批 60s 硬杀同款）");
            }
        }
    }
}
