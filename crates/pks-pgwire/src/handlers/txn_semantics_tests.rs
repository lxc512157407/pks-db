//! G-17 pgwire v2：事务语义测试（route_and_execute 层，不起 socket）。
//!
//! 覆盖（plan60 §10.4 G-17 ①验收对齐）：
//! - BEGIN; INSERT; ROLLBACK → 数据不变（写缓冲挂 txn_workspace，回滚真撤写）
//! - BEGIN; INSERT; COMMIT → 数据可见（工作集落盘）
//! - SAVEPOINT / ROLLBACK TO → 嵌套回滚到保存点
//! - 事务外 SAVEPOINT → 25P01 拒绝
//! - 自动提交路径回归守护：不 BEGIN 直接写立即生效
//! - ROLLBACK TO 标签语义：Execution（连接保持事务态），非 TransactionEnd
//!
//! 数据可见性经 `PksSqlRouter::execute_rows` 断言（pub API，DSQP/DataFusion
//! 双路统一 JSON 行）；协议层标签断言用 matches!（Response 变体 + Tag 文本）。

#![cfg(test)]

use super::*;
use std::sync::Arc;

type TestHandles = (Arc<PksSessionContext>, Arc<PksDb>, Arc<PksSqlRouter>);

fn new_handles() -> TestHandles {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let ctx = Arc::new(PksSessionContext::new(&db));
    let router = Arc::new(PksSqlRouter::with_context(Arc::clone(&db), Arc::clone(&ctx)));
    (ctx, db, router)
}

/// 以 super_admin 跑 pgwire 分型路由（与 wire 层同入口，含事务命令拦截）。
async fn exec(
    (ctx, db, router): &TestHandles,
    sql: &str,
) -> PgWireResult<Vec<Response>> {
    route_and_execute(ctx, db, router, sql, 10_000).await
}

/// 读取当前行数（execute_rows 走 router 公共面；super_admin 作用域防匿名门）。
async fn row_count(router: &Arc<PksSqlRouter>, sql: &str) -> usize {
    crate::auth::principal_context::scope_with_auth(
        Some(Principal::super_admin("pgwire-test")),
        None,
        router.execute_rows(sql),
    )
    .await
    .expect("execute_rows")
    .len()
}

/// 断言 Response 变体携带的 CommandComplete 标签（经框架同款 From<Tag> 转换，
/// with_rows 产物带行数后缀，如 "INSERT 1"）。
fn expect_tag(resps: Vec<Response>, want: &str) {
    let resp = resps.into_iter().next().expect("single response");
    let tag = match resp {
        Response::Execution(t) => t,
        Response::TransactionStart(t) => t,
        Response::TransactionEnd(t) => t,
        other => panic!("expected Execution/Txn response, got {other:?}"),
    };
    let cc: pgwire::messages::response::CommandComplete = tag.into();
    assert_eq!(cc.tag, want, "CommandComplete tag mismatch");
}

// ── 验收①：BEGIN; INSERT; ROLLBACK → 数据不变 ──

#[tokio::test]
async fn g17_begin_insert_rollback_data_absent() {
    let h = new_handles();
    exec(&h, "CREATE TABLE t (id INT, v INT)").await.expect("create");

    expect_tag(exec(&h, "BEGIN").await.expect("begin"), "BEGIN");
    assert!(h.2.active_txn().is_some(), "router 应持有活跃事务 id");

    let ins = exec(&h, "INSERT INTO t VALUES (1, 10)").await.expect("insert");
    // 事务内写仍回 INSERT 标签（rows_affected 来自 DsqpResponse）
    expect_tag(ins, "INSERT 1");

    expect_tag(exec(&h, "ROLLBACK").await.expect("rollback"), "ROLLBACK");
    assert!(h.2.active_txn().is_none(), "回滚后活跃事务应清空");
    assert_eq!(row_count(&h.2, "SELECT * FROM t").await, 0, "ROLLBACK 必须真撤写");
}

// ── 验收②：BEGIN; INSERT; COMMIT → 数据可见 ──

#[tokio::test]
async fn g17_begin_insert_commit_data_present() {
    let h = new_handles();
    exec(&h, "CREATE TABLE t (id INT, v INT)").await.expect("create");

    expect_tag(exec(&h, "BEGIN").await.expect("begin"), "BEGIN");
    exec(&h, "INSERT INTO t VALUES (1, 10)").await.expect("insert");
    expect_tag(exec(&h, "COMMIT").await.expect("commit"), "COMMIT");
    assert!(h.2.active_txn().is_none(), "提交后活跃事务应清空");
    assert_eq!(row_count(&h.2, "SELECT * FROM t").await, 1, "COMMIT 后数据可见");
}

// ── 验收③：SAVEPOINT 嵌套回滚 ──

#[tokio::test]
async fn g17_savepoint_rollback_to_keeps_earlier_writes() {
    let h = new_handles();
    exec(&h, "CREATE TABLE t (id INT, v INT)").await.expect("create");

    exec(&h, "BEGIN").await.expect("begin");
    exec(&h, "INSERT INTO t VALUES (1, 10)").await.expect("insert a");
    expect_tag(exec(&h, "SAVEPOINT s1").await.expect("savepoint"), "SAVEPOINT");
    exec(&h, "INSERT INTO t VALUES (2, 20)").await.expect("insert b");
    // ROLLBACK TO 保留 a、撤销 b——连接保持事务态（Execution 标签，非终结）
    expect_tag(
        exec(&h, "ROLLBACK TO SAVEPOINT s1").await.expect("rollback to"),
        "ROLLBACK",
    );
    assert!(h.2.active_txn().is_some(), "ROLLBACK TO 后事务仍在");
    expect_tag(exec(&h, "COMMIT").await.expect("commit"), "COMMIT");
    assert_eq!(
        row_count(&h.2, "SELECT * FROM t").await,
        1,
        "ROLLBACK TO 只保留保存点前的写"
    );
}

#[tokio::test]
async fn g17_savepoint_without_txn_rejected_25p01() {
    let h = new_handles();
    let err = exec(&h, "SAVEPOINT orphan").await.expect_err("must reject");
    let msg = format!("{err}");
    assert!(msg.contains("25P01"), "事务外 SAVEPOINT 应 25P01: {msg}");
    assert!(msg.contains("no active transaction"), "错误须指明无活跃事务: {msg}");
}

#[tokio::test]
async fn g17_release_savepoint_within_txn() {
    let h = new_handles();
    exec(&h, "CREATE TABLE t (id INT, v INT)").await.expect("create");

    exec(&h, "BEGIN").await.expect("begin");
    exec(&h, "SAVEPOINT s1").await.expect("savepoint");
    expect_tag(exec(&h, "RELEASE SAVEPOINT s1").await.expect("release"), "RELEASE");
    exec(&h, "INSERT INTO t VALUES (1, 10)").await.expect("insert");
    exec(&h, "COMMIT").await.expect("commit");
    assert_eq!(row_count(&h.2, "SELECT * FROM t").await, 1);
}

// ── 回归守护：自动提交路径不受事务改造影响 ──

#[tokio::test]
async fn g17_autocommit_write_still_immediate() {
    let h = new_handles();
    exec(&h, "CREATE TABLE t (id INT, v INT)").await.expect("create");
    // 事务外直接写 → 立即落库（不进任何工作集）
    exec(&h, "INSERT INTO t VALUES (1, 10)").await.expect("insert");
    assert!(h.2.active_txn().is_none(), "自动提交不应留下活跃事务");
    assert_eq!(row_count(&h.2, "SELECT * FROM t").await, 1);
}

#[tokio::test]
async fn g17_autocommit_rollback_without_begin_is_noop_success() {
    let h = new_handles();
    exec(&h, "CREATE TABLE t (id INT, v INT)").await.expect("create");
    exec(&h, "INSERT INTO t VALUES (1, 10)").await.expect("insert");
    // 无活跃事务 ROLLBACK：PG 语义为 warning + 成功（ROLLBACK tag），不报错
    expect_tag(exec(&h, "ROLLBACK").await.expect("rollback noop"), "ROLLBACK");
    assert_eq!(row_count(&h.2, "SELECT * FROM t").await, 1, "数据不受无事务 ROLLBACK 影响");
}

// ── 协议面：SET 空回不受影响；事务命令在 begin/commit 前缀族全覆盖 ──

#[tokio::test]
async fn g17_start_transaction_and_end_forms() {
    let h = new_handles();
    exec(&h, "CREATE TABLE t (id INT, v INT)").await.expect("create");
    // START TRANSACTION 等价 BEGIN
    expect_tag(exec(&h, "START TRANSACTION").await.expect("start txn"), "BEGIN");
    exec(&h, "INSERT INTO t VALUES (1, 10)").await.expect("insert");
    // END 等价 COMMIT
    expect_tag(exec(&h, "END").await.expect("end"), "COMMIT");
    assert_eq!(row_count(&h.2, "SELECT * FROM t").await, 1);
}

#[tokio::test]
async fn g17_set_session_command_still_accepted() {
    let h = new_handles();
    expect_tag(
        exec(&h, "SET statement_timeout = 5000").await.expect("set"),
        "SET",
    );
}

/// plan64 切片3b：事务内 JOIN 读己写（DF 通道 overlay）——此前复杂查询/
/// JOIN 走 DF 原路读不到本事务未提交写，切片 3b 经 ctx overlay 通道合并。
#[tokio::test]
async fn s3b_join_reads_uncommitted_writes() {
    let h = new_handles();
    exec(&h, "CREATE TABLE t_ord (id INT PRIMARY KEY, cust_id INT, amt INT)")
        .await
        .expect("create");
    exec(&h, "CREATE TABLE t_cust (cid INT PRIMARY KEY, name TEXT)")
        .await
        .expect("create");
    // 存量数据：cust 1 已提交；订单表空
    exec(&h, "INSERT INTO t_cust (cid, name) VALUES (1, 'alice')").await.expect("seed cust");
    exec(&h, "BEGIN").await.expect("begin");
    // 事务内写订单 + 新客户（均未提交）
    exec(&h, "INSERT INTO t_ord (id, cust_id, amt) VALUES (100, 1, 500)").await.expect("insert ord");
    exec(&h, "INSERT INTO t_cust (cid, name) VALUES (2, 'bob')").await.expect("insert cust");
    // JOIN 必须读到两表的未提交写
    let n = row_count(
        &h.2,
        "SELECT o.id, c.name FROM t_ord o JOIN t_cust c ON o.cust_id = c.cid",
    )
    .await;
    assert_eq!(n, 1, "事务内 JOIN 必须读到本事务未提交订单（与已提交客户 join）");
    let n2 = row_count(&h.2, "SELECT * FROM t_cust WHERE cid = 2").await;
    assert_eq!(n2, 1, "事务内 WHERE 查询必须读到未提交新客户");
    // ROLLBACK 后 JOIN 归零
    exec(&h, "ROLLBACK").await.expect("rollback");
    let after = row_count(
        &h.2,
        "SELECT o.id, c.name FROM t_ord o JOIN t_cust c ON o.cust_id = c.cid",
    )
    .await;
    assert_eq!(after, 0, "ROLLBACK 后 JOIN 必须不可见未提交写");
}

/// plan64 切片3（读己写）：事务内 SELECT 读己写全链验收。
/// 根因链（探针定位）：executor 工作集读完整（merge_workspace_rows），但
/// router 层 `SELECT *` 被 complexity.rs Wildcard 判复杂落 DF（列序防护）+
/// 无 WHERE 大表落成本仲裁 → DF 原路读存储快照，读不到未提交写。
/// 修复：活跃事务内单表 SELECT 例外放行进 DSQP + 仲裁强制 DSQP。
#[tokio::test]
async fn s3_read_your_writes_full_chain() {
    let h = new_handles();
    exec(&h, "CREATE TABLE t_probe (a INT PRIMARY KEY, b TEXT)").await.expect("create");
    exec(&h, "BEGIN").await.expect("begin");
    exec(&h, "INSERT INTO t_probe (a, b) VALUES (1, 'uncommitted')").await.expect("insert");
    // 全表 SELECT *（修复前 0 行——Wildcard 判复杂落 DF）
    let rows = row_count(&h.2, "SELECT * FROM t_probe").await;
    assert_eq!(rows, 1, "事务内 SELECT * 必须读到本事务未提交写");
    // WHERE PK 点查（既有路径回归守护）
    let rows2 = row_count(&h.2, "SELECT a, b FROM t_probe WHERE a = 1").await;
    assert_eq!(rows2, 1, "事务内 WHERE-PK 读己写");
    // 列显式投影（无 *）
    let rows3 = row_count(&h.2, "SELECT a, b FROM t_probe").await;
    assert_eq!(rows3, 1, "事务内显式列投影读己写");
    // ROLLBACK 后不可见（读己写不能泄漏到事务外）
    exec(&h, "ROLLBACK").await.expect("rollback");
    let after = row_count(&h.2, "SELECT * FROM t_probe").await;
    assert_eq!(after, 0, "ROLLBACK 后未提交行必须不可见");
}

/// plan64 切片3：读己写含 UPDATE/DELETE 合并语义（pending 覆盖存储行）。
#[tokio::test]
async fn s3_read_your_writes_update_delete_visibility() {
    let h = new_handles();
    exec(&h, "CREATE TABLE t_ud (a INT PRIMARY KEY, b TEXT)").await.expect("create");
    exec(&h, "INSERT INTO t_ud (a, b) VALUES (1, 'base')").await.expect("seed");
    exec(&h, "BEGIN").await.expect("begin");
    // UPDATE 后读新值
    exec(&h, "UPDATE t_ud SET b = 'updated' WHERE a = 1").await.expect("update");
    let rows = row_count(&h.2, "SELECT * FROM t_ud WHERE b = 'updated'").await;
    assert_eq!(rows, 1, "事务内必须读到 UPDATE 后的新值");
    // DELETE 后读不到
    exec(&h, "DELETE FROM t_ud WHERE a = 1").await.expect("delete");
    let gone = row_count(&h.2, "SELECT * FROM t_ud").await;
    assert_eq!(gone, 0, "事务内 DELETE 后行必须不可见");
    exec(&h, "ROLLBACK").await.expect("rollback");
    let restored = row_count(&h.2, "SELECT * FROM t_ud").await;
    assert_eq!(restored, 1, "ROLLBACK 恢复被删行");
}
