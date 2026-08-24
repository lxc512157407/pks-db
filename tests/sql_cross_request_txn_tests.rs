//! 跨请求 SQL 事务集成测试。
//!
//! 验证 `BEGIN/COMMIT/ROLLBACK` 能跨多次 `handle_sql_post` 调用工作。
//! 详见 `src/datafusion/txn_session_registry.rs` 和 `src/sql_compat/handler.rs`。
//!
//! 仅在 `datafusion-integration` feature 下编译（依赖 TxnSessionRegistry）。

#![cfg(feature = "datafusion-integration")]

use pks_db::engine::PksDb;
use pks_db::mcp::sql_http_handler::handle_sql_post;
use pks_db::sql_compat::SqlRequest;

/// 辅助：发一条 SQL，返回 SqlResponse。
async fn exec(
    db: &std::sync::Arc<PksDb>,
    sql: &str,
    txn_id: Option<&str>,
) -> pks_db::sql_compat::SqlResponse {
    handle_sql_post(
        SqlRequest {
            sql: sql.to_string(),
            transaction_id: txn_id.map(String::from),
        },
        db,
    )
    .await
}

/// 从 BEGIN 响应的 message 里提取 txn_id。
/// message format: "transaction started; include {"transaction_id": "txn_sql_N"} ..."
fn extract_txn_id(resp: &pks_db::sql_compat::SqlResponse) -> Option<String> {
    let msg = resp.message.as_ref()?;
    // 找 "txn_sql_" 后跟数字的部分
    let start = msg.find("txn_sql_")?;
    let rest = &msg[start..];
    let end = rest.find('"').unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

#[tokio::test]
async fn begin_returns_txn_id_and_registers_context() {
    let db = std::sync::Arc::new(PksDb::open_memory().unwrap());

    // BEGIN 不应带 transaction_id
    let resp = exec(&db, "BEGIN", None).await;
    assert!(resp.success, "BEGIN 应成功: {:?}", resp.message);

    let txn_id = extract_txn_id(&resp).expect("BEGIN 响应应包含 txn_id");
    assert!(txn_id.starts_with("txn_sql_"), "txn_id 格式不对: {txn_id}");

    // 注册表里应该有 1 个条目
    assert_eq!(
        pks_db::datafusion::txn_session_registry::registry_for(&db).len(),
        1,
        "BEGIN 后注册表应有 1 条"
    );
}

#[tokio::test]
async fn commit_removes_context_from_registry() {
    let db = std::sync::Arc::new(PksDb::open_memory().unwrap());

    let begin_resp = exec(&db, "BEGIN", None).await;
    let txn_id = extract_txn_id(&begin_resp).expect("BEGIN 应返回 txn_id");
    assert_eq!(pks_db::datafusion::txn_session_registry::registry_for(&db).len(), 1);

    // COMMIT 必须带 transaction_id
    let resp = exec(&db, "COMMIT", Some(&txn_id)).await;
    assert!(resp.success, "COMMIT 应成功: {:?}", resp.message);

    // 注册表应清空
    assert_eq!(pks_db::datafusion::txn_session_registry::registry_for(&db).len(), 0, "COMMIT 后注册表应清空");
}

#[tokio::test]
async fn rollback_removes_context_from_registry() {
    let db = std::sync::Arc::new(PksDb::open_memory().unwrap());

    let begin_resp = exec(&db, "BEGIN", None).await;
    let txn_id = extract_txn_id(&begin_resp).expect("BEGIN 应返回 txn_id");

    let resp = exec(&db, "ROLLBACK", Some(&txn_id)).await;
    assert!(resp.success, "ROLLBACK 应成功: {:?}", resp.message);
    assert_eq!(
        pks_db::datafusion::txn_session_registry::registry_for(&db).len(),
        0,
        "ROLLBACK 后注册表应清空"
    );
}

#[tokio::test]
async fn commit_without_txn_id_errors() {
    let db = std::sync::Arc::new(PksDb::open_memory().unwrap());

    // COMMIT 不带 transaction_id 应报错
    let resp = exec(&db, "COMMIT", None).await;
    assert!(!resp.success, "无 txn_id 的 COMMIT 应失败");
    assert!(
        resp.message.as_deref().unwrap_or("").contains("must carry"),
        "error message should mention transaction_id: {:?}",
        resp.message
    );
}

#[tokio::test]
async fn begin_with_existing_txn_id_errors() {
    let db = std::sync::Arc::new(PksDb::open_memory().unwrap());

    // 已有事务时再 BEGIN（带 txn_id）应报错
    let resp = exec(&db, "BEGIN", Some("txn_sql_999")).await;
    assert!(!resp.success, "带 txn_id 的 BEGIN 应失败");
}

#[tokio::test]
async fn unknown_txn_id_errors() {
    let db = std::sync::Arc::new(PksDb::open_memory().unwrap());

    // 用不存在的 txn_id 查询应报错
    let resp = exec(&db, "SELECT 1", Some("txn_sql_nonexistent")).await;
    assert!(!resp.success, "不存在的 txn_id 应失败");
    assert!(
        resp.message.as_deref().unwrap_or("").contains("does not exist"),
        "error message should say txn_id does not exist: {:?}",
        resp.message
    );
}

#[tokio::test]
async fn transaction_control_statement_variants_recognized() {
    let db = std::sync::Arc::new(PksDb::open_memory().unwrap());

    // 各种 BEGIN 变体
    for sql in [
        "BEGIN",
        "begin;",
        "BEGIN TRANSACTION",
        "Start Transaction",
        "BEGIN WORK",
    ] {
        let resp = exec(&db, sql, None).await;
        assert!(resp.success, "{sql} 应被识别为 BEGIN: {:?}", resp.message);
        // 清理掉这个事务（避免注册表堆积影响后续）
        if let Some(txn_id) = extract_txn_id(&resp) {
            let _ = exec(&db, "ROLLBACK", Some(&txn_id)).await;
        }
    }
}
