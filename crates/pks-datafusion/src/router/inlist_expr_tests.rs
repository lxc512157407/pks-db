//! BATCH-53 §五 #3 / BATCH-44 残余——InList 表达式元素核验（2026-10-09 勘误）。
//!
//! 挂账原文："DSQP row_matches_expr InList 只认 Literal，`UnaryOp{Plus,Column}`
//! 落 `_ => false`"。**现状已非如此**（本轮实勘）：
//! - 翻译层（translator_filters/entry.rs InList 臂）：非字面量元素 → 诚实
//!   拒绝整条走 DataFusion（"IN list contains a non-constant value"），不静默；
//! - sql_index_expr.rs:133：InList 元素经 eval_expr_value 求值（列/表达式均可）。
//! 即表达式 IN 的正确性由**回退护栏**保证（fail-open 到 DF 而非静默丢行）。
//! 本测试锚定该契约：`+col IN (...)` / `col+5 IN (...)` 形态必须产出正确行集
//! ——防回退护栏被拆除后"静默漏过滤"回潮（回归锚点）。

#![cfg(test)]

async fn run(r: &super::PksSqlRouter, sql: &str) -> Result<String, String> {
    pks_auth::scope_with_auth(
        Some(pks_auth::Principal::super_admin("inlist-test")),
        None,
        async {
            r.execute(sql)
                .await
                .map(|resp| format!("{resp:?}"))
                .map_err(|e| e.to_string())
        },
    )
    .await
}

async fn setup() -> super::PksSqlRouter {
    let db = std::sync::Arc::new(pks_engine::PksDb::open_memory().expect("open_memory"));
    let r = super::PksSqlRouter::new(db);
    run(&r, "CREATE TABLE inl_t (id INTEGER PRIMARY KEY, v INTEGER)").await.expect("create");
    for i in 1..=4i64 {
        run(&r, &format!("INSERT INTO inl_t (id, v) VALUES ({i}, {})", i * 10)).await.expect("seed");
    }
    r
}

#[tokio::test]
async fn unary_plus_in_list_yields_correct_rows() {
    // BATCH-44 原洞形态：`+v IN (10, 30)`（一元 + 修饰列）→ 期望 2 行（id=1,3）
    let r = setup().await;
    let cnt = run(&r, "SELECT COUNT(*) FROM inl_t WHERE +v IN (10, 30)")
        .await
        .expect("unary IN count");
    assert!(
        cnt.contains('2'),
        "+v IN (10,30) 应命中 2 行（id=1,3），静默丢行=回退护栏失效：{cnt}"
    );
}

#[tokio::test]
async fn arithmetic_in_list_yields_correct_rows() {
    // `v+5 IN (15, 35)` → 期望 2 行（id=1,3）；无命中形态 → 0 行
    let r = setup().await;
    let cnt = run(&r, "SELECT COUNT(*) FROM inl_t WHERE v + 5 IN (15, 35)")
        .await
        .expect("arith IN count");
    assert!(
        cnt.contains('2'),
        "v+5 IN (15,35) 应命中 2 行（id=1,3）：{cnt}"
    );
    let cnt0 = run(&r, "SELECT COUNT(*) FROM inl_t WHERE v + 5 IN (999)")
        .await
        .expect("no-hit count");
    assert!(
        cnt0.contains('0'),
        "无命中应 0 行（防恒真回潮）：{cnt0}"
    );
}
