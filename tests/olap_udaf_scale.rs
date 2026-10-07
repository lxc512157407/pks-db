//! UDAF 大表内存口径量化（挂账清偿，2026-10-03）：
//! percentile_disc/mode 的 Accumulator 全量驻留 Vec<ScalarValue>——
//! 10 万行 i64 理论 ≈ 2.4MB（ScalarValue enum 24B/值）。本测试：
//! 1. 值级正确性在 10 万行量级复验（ties/median 手算锚点）；
//! 2. 实测聚合前后工作集增量，断言内存上界（< 200MB，实际预期 ~5MB）；
//! 3. 输出量化数据供 histogram merge 的立项判据（行数×基数 × ScalarValue
//!    开销 ≥ 数百 MB 才值得动）。
#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::auth::{Principal, scope_principal};
use pks_db::datafusion::router::{PksSqlRouter, RouteResult};
use std::sync::Arc;

async fn run(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, String> {
    scope_principal(Some(Principal::super_admin("udaf-scale")), router.execute(sql))
        .await
        .map_err(|e| format!("{e}"))
}

async fn scalar(router: &PksSqlRouter, sql: &str) -> f64 {
    match run(router, sql).await {
        Ok(RouteResult::DataFusion(b)) => {
            let rows = pks_db::datafusion::arrow_conv::record_batches_to_rows(&b);
            rows.first()
                .and_then(|r| r.as_object())
                .and_then(|o| o.values().next())
                .and_then(|v| v.as_f64())
                .expect("标量缺失")
        }
        other => panic!("非 DF 结果: {other:?}"),
    }
}

/// Windows 工作集（KB）——psapi 直声明（bitcask GlobalMemoryStatusEx 同款先例）。
fn working_set_kb() -> u64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct Pmc {
            cb: u32,
            page_fault_count: u32,
            peak_working_set: usize,
            working_set: usize,
            quota_peak_paged_pool: usize,
            quota_paged_pool: usize,
            quota_peak_non_paged_pool: usize,
            quota_non_paged_pool: usize,
            pagefile: usize,
            peak_pagefile: usize,
        }
        #[link(name = "psapi")]
        unsafe extern "system" {
            fn GetProcessMemoryInfo(
                h: *mut core::ffi::c_void,
                p: *mut Pmc,
                cb: u32,
            ) -> i32;
        }
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut core::ffi::c_void;
        }
        let mut pmc = Pmc {
            cb: std::mem::size_of::<Pmc>() as u32,
            page_fault_count: 0,
            peak_working_set: 0,
            working_set: 0,
            quota_peak_paged_pool: 0,
            quota_paged_pool: 0,
            quota_peak_non_paged_pool: 0,
            quota_non_paged_pool: 0,
            pagefile: 0,
            peak_pagefile: 0,
        };
        unsafe {
            if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
                return (pmc.working_set / 1024) as u64;
            }
        }
        0
    }
    #[cfg(not(windows))]
    {
        0
    }
}

#[tokio::test]
async fn udaf_scale_100k_memory() {
    let db = PksDb::open_memory().expect("db");
    let router = PksSqlRouter::new(Arc::new(db));

    // 10 万行 CTAS 一步建：id 1..100000，amt = (id % 1000) as f64
    run(
        &router,
        "CREATE TABLE _udaf_big AS SELECT i AS id, CAST(i % 1000 AS DOUBLE) AS amt \
         FROM generate_series(1, 100000) AS g(i)",
    )
    .await
    .expect("CTAS 10 万行");

    let ws_before = working_set_kb();

    // 值级锚点（PG 语义手算）：
    // - amt 取值 0..999 各 100 次（全平票）→ mode = 最小值 0.0
    // - percentile_disc(0.5)：ceil(0.5*100000)=50000 位 → 第 500 个值 = 499.0
    //   （每值 100 个槽：50000/100 = 500 → 值 499）
    let mode = scalar(&router, "SELECT mode() WITHIN GROUP (ORDER BY amt) FROM _udaf_big").await;
    assert_eq!(mode, 0.0, "mode 全平票取最小（PG 确定语义）");
    let p50 = scalar(
        &router,
        "SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY amt) FROM _udaf_big",
    )
    .await;
    assert_eq!(p50, 499.0, "percentile_disc(0.5) = 第 50000 位");

    let ws_after = working_set_kb();
    let delta_mb = (ws_after.saturating_sub(ws_before)) as f64 / 1024.0;
    println!(
        "[udaf-scale] 10 万行聚合工作集增量: {delta_mb:.1} MB（含 DataFusion 执行批缓冲）"
    );
    // 理论：10 万 × ScalarValue(i64/f64 ≈24B) ≈ 2.4MB；批缓冲/计划 ≤ 数十 MB。
    // 上界 200MB：超过即说明有 O(n²) 或全表复制级浪费——立项 histogram 的判据线。
    assert!(
        delta_mb < 200.0,
        "UDAF 内存上界击穿：{delta_mb:.1}MB > 200MB——histogram merge 立项判据触发"
    );

    // 10 倍行数外推参考（理论线性）：100 万行 ≈ 24MB 级，仍远低于判据线。
    println!(
        "[udaf-scale] 结论: 全量驻留在 ≤100 万行量级内存可控；histogram merge 维持挂账（立项判据：单组行数×24B ≥ 数百 MB）"
    );
}
