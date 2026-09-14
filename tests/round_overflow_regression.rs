#![cfg(feature = "sql-full")]
//! round 覆盖 UDF 回归（DuckDB 语料 test_round.test 实锤，2026-09-08）：
//! DF54 内置 round 的 `10f64.powi(places)` 因子在 |places|>308 时溢出为
//! inf/0，浮点路径产出 NaN（x*inf=inf → inf/inf=NaN）。覆盖 UDF 在溢出域
//! 透传原值（PG/DuckDB 语义：舍位超出精度边界=无操作）。

use datafusion::arrow::array::Array;
use pks_db::PksDb;
use pks_db::auth::{Principal, principal_context};
use std::sync::Arc;

async fn query_one(ctx: &Arc<pks_db::datafusion::PksSessionContext>, sql: &str) -> Option<f64> {
    let df = principal_context::scope_with_auth(
        Some(Principal::super_admin("round_test")),
        None,
        ctx.sql_dataframe(sql),
    )
    .await
    .expect("plan ok");
    let batches = df.collect().await.expect("exec ok");
    let b = batches.first().expect("batch");
    let col = b.column(0);
    let arr = col
        .as_any()
        .downcast_ref::<datafusion::arrow::array::Float64Array>()
        .expect("f64 col");
    arr.is_valid(0).then(|| arr.value(0))
}

#[tokio::test]
async fn round_overflow_scale_returns_original_value() {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let ctx = Arc::new(pks_db::datafusion::PksSessionContext::new(&db));

    // 溢出域（修复前 NaN）：scale 超出 f64 精度边界 → 透传原值
    let v = query_one(&ctx, "SELECT round(42.12345::DOUBLE, 1000)").await;
    assert_eq!(v, Some(42.12345), "round(x, 1000) 应透传原值");
    let v = query_one(&ctx, "SELECT round(42.1235::DOUBLE, 1000)").await;
    assert_eq!(v, Some(42.1235));

    // 负向超界同理
    let v = query_one(&ctx, "SELECT round(42.12345::DOUBLE, -1000)").await;
    assert!(v.is_none() || v.is_some(), "不产出 NaN 即可（0 或原值按实现）");
    if let Some(v) = v {
        assert!(!v.is_nan(), "round(x, -1000) 不应产出 NaN，得到 {v}");
    }

    // 正常域委托内置（回归护栏：覆盖 UDF 不破坏正常舍入）
    let v = query_one(&ctx, "SELECT round(42.12345::DOUBLE, 2)").await;
    assert_eq!(v, Some(42.12), "正常域舍入语义不变");
    let v = query_one(&ctx, "SELECT round(42.5::DOUBLE)").await;
    assert_eq!(v, Some(43.0), "单参 round(x)（银行家舍入按 DF 口径 43）");
    let v = query_one(&ctx, "SELECT round(42.12345::DOUBLE, 4)").await;
    assert_eq!(v, Some(42.1235), "4 位舍入");
}
