//! 57-🔴-9 回归锚（router 层）：索引在场的 SELECT 投影列丢失（2026-10-11）。
//!
//! 现象（sqlite index/view/10000/slt_good_0.test:30155，v6 账本 50 条）：
//! `SELECT pk FROM tab0 WHERE col3 > 34542` 引擎返回整行 7 列
//! （45,780 值 = 6,540 行 × 7）。executor 直连路径（select_index_projection_tests）
//! 投影正常——本文件走 SQL 文本入口（PksSqlRouter.execute，与 SLT runner
//! 同路径），钉死丢失发生在 router→executor 之间。

use pks_auth::{scope_with_auth, Principal};
use pks_datafusion::{PksSqlRouter, RouteResult};
use pks_engine::PksDb;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

async fn exec(r: &PksSqlRouter, sql: &str) {
    scope_with_auth(Some(Principal::super_admin("idx-proj-reg")), None, async {
        r.execute(sql).await.expect("exec");
    })
    .await;
}

async fn select_rows(
    r: &PksSqlRouter,
    sql: &str,
) -> Vec<HashMap<String, Value>> {
    let rows: Vec<HashMap<String, Value>> = scope_with_auth(
        Some(Principal::super_admin("idx-proj-reg")),
        None,
        async {
            match r.execute(sql).await.expect("select") {
                RouteResult::Dsqp(resp) => resp.data,
                other => panic!("意外通道: {other:?} | SQL: {sql}"),
            }
        },
    )
    .await;
    rows
}

/// SLT index/view 形态复刻：7 列表 + idx(c3) + `WHERE c3 > K` + 单列投影。
/// 200 行（pk=c3=0..199），阈值取 190 → 命中 9 行。
async fn setup(r: &PksSqlRouter) {
    exec(r, "CREATE TABLE tab (pk INTEGER PRIMARY KEY, c0 INTEGER, c1 DOUBLE, c2 TEXT, c3 INTEGER, c4 DOUBLE, c5 TEXT)").await;
    exec(r, "CREATE INDEX idx_tab_c3 ON tab (c3)").await;
    for i in 0..200 {
        exec(r, &format!(
            "INSERT INTO tab VALUES ({i}, {i0}, {i1}.5, 's{i}', {i}, {i1}.25, 't{i}')",
            i0 = i * 10,
            i1 = i,
        ))
        .await;
    }
}

/// 大表 + 冷区形态（逼近 SLT index/view/10000 真实场景：1 万行 + 索引 +
/// 60% 范围命中）：SLT 账本 50 条在此形态下投影丢失，executor/router 小表
/// 直连路径均正常——本测试钉死量级/存储形态差异是否是触发条件。
async fn setup_large(r: &PksSqlRouter) {
    exec(r, "CREATE TABLE big (pk INTEGER PRIMARY KEY, c0 INTEGER, c1 DOUBLE, c2 TEXT, c3 INTEGER, c4 DOUBLE, c5 TEXT)").await;
    exec(r, "CREATE INDEX idx_big_c3 ON big (c3)").await;
    // 批量 INSERT（SLT 语料用 statement ok 多值插入；此处 200 行/批 × 50 批 = 1 万行）
    for b in 0..50i64 {
        let mut vals = Vec::with_capacity(200);
        for i in (b * 200)..((b + 1) * 200) {
            vals.push(format!("({i}, {}, {i}.5, 's{i}', {i}, {i}.25, 't{i}')", i * 10));
        }
        exec(r, &format!("INSERT INTO big VALUES {}", vals.join(", "))).await;
    }
}

#[tokio::test]
async fn indexed_range_large_table_single_column_keeps_projection() {
    let db = Arc::new(PksDb::open_memory().expect("memory db"));
    let r = PksSqlRouter::new(Arc::clone(&db));
    setup_large(&r).await;

    // 窄范围对照（15% 命中 < 30% cost gate）：索引点查路径（index-only 覆盖
    // 或 storage.get 回退）投影应正常——隔离"过宽命中"与"窄命中"两分支。
    let rows = select_rows(&r, "SELECT pk FROM big WHERE c3 > 9500").await;
    assert_eq!(rows.len(), 499, "c3>9500 命中 9501..9999 共 499 行");
    for row in &rows {
        assert_eq!(row.len(), 1, "窄命中分支投影丢失：应单列 pk，实得 {:?}",
                   row.keys().collect::<Vec<_>>());
        assert!(row.contains_key("pk"));
    }
}

#[tokio::test]
async fn indexed_range_wide_hit_projection_lost_boundary() {
    let db = Arc::new(PksDb::open_memory().expect("memory db"));
    let r = PksSqlRouter::new(Arc::clone(&db));
    setup_large(&r).await;

    // 6540/10000 = 65% 命中（SLT 同款高命中范围）——超过 cost gate 30% 时
    // 引擎应放弃索引下推回全扫（投影经 scan_projected 正常生效）。
    let rows = select_rows(&r, "SELECT pk FROM big WHERE c3 > 3459").await;
    assert_eq!(rows.len(), 6540, "c3>3459 命中 3460..9999 共 6540 行");
    for row in &rows {
        assert_eq!(row.len(), 1, "57-🔴-9 大表投影丢失复现：应单列 pk，实得 {:?}",
                   row.keys().collect::<Vec<_>>());
        assert!(row.contains_key("pk"));
    }
}

/// 主锚：`SELECT pk FROM tab WHERE c3 > 190` —— 每行只应含 pk 一个键。
#[tokio::test]
async fn indexed_range_select_single_column_keeps_projection_router() {
    let db = Arc::new(PksDb::open_memory().expect("memory db"));
    let r = PksSqlRouter::new(Arc::clone(&db));
    setup(&r).await;

    let rows = select_rows(&r, "SELECT pk FROM tab WHERE c3 > 190").await;
    assert_eq!(rows.len(), 9, "c3>190 命中 191..199 共 9 行");
    for row in &rows {
        assert_eq!(row.len(), 1, "57-🔴-9 投影丢失复现：应单列 pk，实得 {row:?}");
        assert!(row.contains_key("pk"), "行键应含 pk：{row:?}");
    }
    let mut pks: Vec<i64> = rows
        .iter()
        .map(|m| m.get("pk").and_then(|v| v.as_i64()).unwrap_or(-1))
        .collect();
    pks.sort_unstable();
    assert_eq!(pks, (191..200).collect::<Vec<_>>(), "pk 值集 = 命中行 key");
}

/// 双列形态（32 条同根因）：`SELECT pk, c0 FROM tab WHERE c3 > 190`。
#[tokio::test]
async fn indexed_range_select_two_columns_keeps_projection_router() {
    let db = Arc::new(PksDb::open_memory().expect("memory db"));
    let r = PksSqlRouter::new(Arc::clone(&db));
    setup(&r).await;

    let rows = select_rows(&r, "SELECT pk, c0 FROM tab WHERE c3 > 190").await;
    assert_eq!(rows.len(), 9);
    for row in &rows {
        assert_eq!(row.len(), 2, "应恰为 pk+c0 两列，实得 {row:?}");
        assert!(row.contains_key("pk") && row.contains_key("c0"), "行键应恰为 pk+c0：{row:?}");
    }
}

/// 对照（无索引）：投影正常——钉死缺陷只在索引在场时触发。
#[tokio::test]
async fn unindexed_range_select_single_column_projection_baseline() {
    let db = Arc::new(PksDb::open_memory().expect("memory db"));
    let r = PksSqlRouter::new(Arc::clone(&db));
    exec(&r, "CREATE TABLE tab2 (pk INTEGER PRIMARY KEY, c0 INTEGER, c3 INTEGER)").await;
    for i in 0..50 {
        exec(&r, &format!("INSERT INTO tab2 VALUES ({i}, {i0}, {i})", i0 = i * 10)).await;
    }
    let rows = select_rows(&r, "SELECT pk FROM tab2 WHERE c3 > 40").await;
    assert_eq!(rows.len(), 9);
    for row in &rows {
        assert_eq!(row.len(), 1, "无索引基线应单列：{row:?}");
    }
}
