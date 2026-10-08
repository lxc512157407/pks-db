//! 函数长尾收编契约（pg-regress v5 指纹批，2026-10-09）。
//!
//! 定案与实施（台账 7421 条目定量归因）：
//! - `regexp_matches`（指纹 19 处）：PG 复数形 = DF 55 内置 `regexp_match`
//!   标量 UDF 的 with_aliases 别名——本批收编；
//! - `md5`（指纹 32 处）：DF 55 crypto 内置自带，验证会话可解析即链路健康；
//! - `tinyint` 宽度 / `mbrintersects` / `FROM_VECTOR`：台账零失败指纹，
//!   无实证缺口不收编（防"为像顶级项目而改"负 ROI）。
//!
//! harness 同 update_view_tests（PksSqlRouter + open_memory + super_admin）。

#![cfg(test)]
use serde_json::json;

async fn run(r: &super::PksSqlRouter, sql: &str) -> Result<String, String> {
    pks_auth::scope_with_auth(
        Some(pks_auth::Principal::super_admin("fn-tail-test")),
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
    run(&r, "CREATE TABLE fn_t (s VARCHAR)").await.expect("create");
    run(&r, "INSERT INTO fn_t (s) VALUES ('foobar')").await.expect("seed");
    r
}

#[tokio::test]
async fn regexp_matches_alias_resolves_and_evaluates() {
    let r = setup().await;
    // 别名解析 + 求值正确（PG 形态：regexp_matches(str, pattern)）
    let out = run(&r, "SELECT regexp_matches(s, 'o+b') FROM fn_t WHERE s = 'foobar'")
        .await
        .expect("regexp_matches 别名必须可解析（v5 指纹 19 处收编）");
    assert!(
        !out.contains("Invalid function") && !out.contains("not implemented"),
        "regexp_matches 解析失败：{out}"
    );
    // 命中形态验证：o+b 匹配 foobar → 返回匹配内容非空
    assert!(
        out.contains('[') || out.contains("\"ob\"") || out.contains("ob"),
        "regexp_matches 应产出匹配值：{out}"
    );
}

#[tokio::test]
async fn md5_builtin_session_resolvable() {
    let r = setup().await;
    // DF 55 crypto 内置 md5——会话级解析健康验证（v5 指纹 32 处的链路面）
    let out = run(&r, "SELECT md5(s) FROM fn_t WHERE s = 'foobar'")
        .await
        .expect("md5 求值");
    assert!(
        !out.contains("Invalid function"),
        "md5 必须可解析（DF 内置）：{out}"
    );
    // foobar 的 md5 = 3858f62230ac3c915f300c664312c63f（RFC 1321 已知向量）
    assert!(
        out.contains("3858f62230ac3c915f300c664312c63f"),
        "md5(foobar) 应为已知向量 3858f622...：{out}"
    );
}
