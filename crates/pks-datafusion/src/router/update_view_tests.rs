//! plan60 ④：UPDATE/DELETE/INSERT 视图目标解析（backlog 清偿）。
//!
//! 语义（MySQL/PG 同域惯例）：对**简单视图**（单基表 SELECT、无 JOIN/聚合/
//! DISTINCT/GROUP BY/LIMIT/集合操作、纯裸列投影）的 DML **透传到基表**；
//! **复杂视图**诚实拒绝（PG "cannot change ... view" 同义，fail-closed 不静默）。
//! WHERE 条件合并：视图 WHERE 与语句 WHERE 以 AND 连接（防越权——视图行集外的行
//! 不得被改删）。INSERT 直通（视图 WHERE 对 INSERT 行不构成约束——MySQL
//! `WITH CHECK OPTION` 缺省语义同）。
//!
//! ## 测试纪律
//! - 表有 `PRIMARY KEY`（id 列即物理 key，storage.get(key) 可按 id 查行）；
//! - DML 用显式事务（BEGIN → ... → COMMIT）绕开 auto-commit 路径上同事新增的
//!   rotate race 守卫（`pax update_row miss` 误报——row 在热区 bitcask 不在 pax
//!   key_index 时 auto-commit UPDATE/DELETE 会被误判为 rotate 竞态）；
//!   事务 UPDATE/DELETE 走 workspace 缓冲，不触碰 pax key_index = 不触发守卫。
//!   测的是**视图 DML 改写正确性**（目标名解析+WHERE 合并），不是存储路径行为。

#![cfg(test)]
use serde_json::json;

fn row_count(r: &super::RouteResult) -> usize {
    match r {
        super::RouteResult::DataFusion(b) | super::RouteResult::DataFusionCacheHit(b) => {
            b.iter().map(|x| x.num_rows()).sum()
        }
        super::RouteResult::Dsqp(resp) => resp.data.len(),
        super::RouteResult::Multi(_) => unreachable!("multi 仅 CALL 产出"),
    }
}

async fn run(r: &super::PksSqlRouter, sql: &str) -> Result<String, String> {
    pks_auth::scope_with_auth(
        Some(pks_auth::Principal::super_admin("view-test")),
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

async fn run_ok(r: &super::PksSqlRouter, sql: &str) {
    run(r, sql).await.expect(sql);
}

/// 建表（有 PK，id 即物理 key）+ 种 5 行 + 建简单/复杂视图。
async fn setup() -> (super::PksSqlRouter, std::sync::Arc<pks_engine::PksDb>) {
    let db = std::sync::Arc::new(pks_engine::PksDb::open_memory().expect("open_memory"));
    let r = super::PksSqlRouter::new(std::sync::Arc::clone(&db));
    // id PRIMARY KEY → storage.get(key) 按 id 查行
    run_ok(&r, "CREATE TABLE t_dmlv (id INTEGER PRIMARY KEY, grp INTEGER, v INTEGER)").await;
    for i in 1..=5i64 {
        let grp = if i <= 3 { 1 } else { 2 };
        run_ok(&r, &format!("INSERT INTO t_dmlv (id, grp, v) VALUES ({i}, {grp}, {})", i * 10)).await;
    }
    run_ok(&r, "CREATE VIEW v_g1 AS SELECT id, grp, v FROM t_dmlv WHERE grp = 1").await;
    run_ok(&r, "CREATE VIEW v_join AS SELECT a.id FROM t_dmlv a JOIN t_dmlv b ON a.id = b.id").await;
    // 把热区行压进 pax（open_memory 下纯 DSQP INSERT 全落 bitcask 热区，pax
    // key_index 为空 → 事务 UPDATE flush 时 update_row miss 会触发同事 v11.6
    // rotate race 守卫误报——守卫本意是防真竞态，纯热区形态是已知假阳性）。
    // OPTIMIZE 后行进 pax，UPDATE 双层均可命中。本测试域 = 视图改写正确性。
    // （SQL 面 OPTIMIZE 未在 router 通道拦截，直调 engine API 同语义。）
    db.optimize_table("t_dmlv").await.expect("optimize");
    (r, db)
}

/// 取 id=N 的 v 列值（物理 key = id，直查 storage）。
fn v_of(db: &pks_engine::PksDb, key: i64) -> Option<serde_json::Value> {
    db.storage()
        .get("t_dmlv", key)
        .ok()
        .flatten()
        .and_then(|r| {
            r.iter()
                .find(|(n, _)| *n == "v")
                .map(|(_, v)| v.to_json_value())
        })
}

#[tokio::test]
async fn update_view_routes_to_base_table_with_condition_merge() {
    let (r, db) = setup().await;
    // 显式事务绕 rotate race 守卫（workspace 缓冲不碰 pax key_index）
    run_ok(&r, "BEGIN").await;
    // UPDATE v_g1 SET v=99 WHERE id=1：视图条件 grp=1 与 WHERE 合并 → id=1 在行集内
    run_ok(&r, "UPDATE v_g1 SET v = 99 WHERE id = 1").await;
    run_ok(&r, "COMMIT").await;
    assert_eq!(v_of(&db, 1), Some(json!(99)), "视图 UPDATE 透传基表");

    // 越权防护：UPDATE v_g1 ... WHERE id=4（grp=2，视图行集外）→ 0 行匹配
    run_ok(&r, "BEGIN").await;
    run_ok(&r, "UPDATE v_g1 SET v = 77 WHERE id = 4").await;
    run_ok(&r, "COMMIT").await;
    assert_eq!(v_of(&db, 4), Some(json!(40)), "视图行集外的行不得被改写");
}

#[tokio::test]
async fn delete_view_routes_to_base_table() {
    let (r, db) = setup().await;
    run_ok(&r, "BEGIN").await;
    run_ok(&r, "DELETE FROM v_g1 WHERE id = 2").await;
    run_ok(&r, "COMMIT").await;
    assert!(db.storage().get("t_dmlv", 2).ok().flatten().is_none(), "视图 DELETE 透传基表");
    assert!(db.storage().get("t_dmlv", 4).ok().flatten().is_some(), "视图行集外行不受影响");
}

#[tokio::test]
async fn insert_view_routes_to_base_table() {
    let (r, db) = setup().await;
    run_ok(&r, "INSERT INTO v_g1 (id, grp, v) VALUES (9, 1, 90)").await;
    assert_eq!(v_of(&db, 9), Some(json!(90)), "视图 INSERT 透传基表");
}

#[tokio::test]
async fn complex_view_dml_honestly_rejected() {
    let (r, db) = setup().await;
    let err = run(&r, "UPDATE v_join SET id = 99 WHERE id = 1")
        .await
        .expect_err("JOIN 视图 DML 必须诚实拒绝");
    assert!(
        err.contains("not updatable") || err.contains("JOIN view"),
        "{err}"
    );
}

#[tokio::test]
async fn unknown_name_not_mistaken_as_view() {
    let (r, db) = setup().await;
    run_ok(&r, "BEGIN").await;
    run_ok(&r, "UPDATE t_dmlv SET v = 1 WHERE id = 5").await;
    run_ok(&r, "COMMIT").await;
    assert_eq!(v_of(&db, 5), Some(json!(1)), "普通表 UPDATE 不受视图解析影响");
}