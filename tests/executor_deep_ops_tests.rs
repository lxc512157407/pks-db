//! executor 深面补充测试：spatial_ops / graph_query / agent_memory（plan41 §11.50 批13）
//!
//! 集成侧触达图（tests/ 全扫实锤）：
//! - graph_match/khop/shortest_path/pagerank 零覆盖
//! - spatial_build_index/search/knn/persist 零覆盖
//! - subscribe 零覆盖（observe/remember/recall/forget 已有 comprehensive 覆盖）
//! 全部经 executor.execute() 统一分发入口（dispatch.rs:955/977）。

use pks_db::engine::PksDb;
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use tempfile::TempDir;

fn setup_executor() -> (PksDb, DsqpExecutor, TempDir) {
    let temp_dir = TempDir::new().unwrap();
    let db = PksDb::open_path(&temp_dir.path().join("t.db")).unwrap();
    let executor = DsqpExecutor::new(db.storage())
        .with_entity_graph(db.entity_graph())
        .with_authorizer(std::sync::Arc::new(pks_db::auth::RbacAuthorizer::new(
            std::sync::Arc::new(pks_db::auth::RoleRegistry::default()),
        )));
    (db, executor, temp_dir)
}

fn exec_as_admin<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("deep-test")),
        None,
        f,
    )
}

fn req(op: DsqpOperation, table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.to_string(),
        ..Default::default()
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  spatial_ops 四算子
// ═══════════════════════════════════════════════════════════════════════

/// build_index 幽灵表：显式错误（列提取失败路径）
#[test]
fn spatial_build_index_ghost_table_rejected() {
    let (_db, executor, _t) = setup_executor();
    let r = exec_as_admin(|| executor.execute(&req(DsqpOperation::SpatialBuildIndex, "ghost_pois")));
    assert!(r.is_err(), "幽灵表必须显式错误");
}

/// build_index 缺 column：parse_column 校验路径
#[test]
fn spatial_build_index_missing_column_rejected() {
    let (_db, executor, _t) = setup_executor();
    let r = exec_as_admin(|| executor.execute(&req(DsqpOperation::SpatialBuildIndex, "pois")));
    assert!(r.is_err(), "缺 column 应被 parse_column 拒绝");
}

/// search 未建索引的表：索引缺失错误路径
#[test]
fn spatial_search_without_index_rejected() {
    let (_db, executor, _t) = setup_executor();
    let out = exec_as_admin(|| executor.execute(&req(DsqpOperation::SpatialSearch, "pois")));
    assert!(out.is_err(), "未建索引的 spatial_search 应显式错误");
}

/// knn 未建索引：同上错误路径
#[test]
fn spatial_knn_without_index_rejected() {
    let (_db, executor, _t) = setup_executor();
    let r = exec_as_admin(|| executor.execute(&req(DsqpOperation::SpatialKnn, "pois")));
    assert!(r.is_err(), "未建索引的 spatial_knn 应显式错误");
}

/// persist 未建索引：错误路径
#[test]
fn spatial_persist_without_index_rejected() {
    let (_db, executor, _t) = setup_executor();
    let r = exec_as_admin(|| executor.execute(&req(DsqpOperation::SpatialPersist, "pois")));
    assert!(r.is_err(), "未建索引的 spatial_persist 应显式错误");
}

// ═══════════════════════════════════════════════════════════════════════
//  graph_query 四算子
// ═══════════════════════════════════════════════════════════════════════

/// graph_match 幽灵表：显式错误（表校验前置）
#[test]
fn graph_match_ghost_table_rejected() {
    let (_db, executor, _t) = setup_executor();
    let r = exec_as_admin(|| executor.execute(&req(DsqpOperation::GraphMatch, "ghost_graph")));
    assert!(r.is_err(), "幽灵表 graph_match 显式错误");
}

/// graph_khop 缺参数：校验路径
#[test]
fn graph_khop_missing_params_rejected() {
    let (_db, executor, _t) = setup_executor();
    let r = exec_as_admin(|| executor.execute(&req(DsqpOperation::GraphKhop, "nodes")));
    assert!(r.is_err(), "缺 src/k 参数应拒绝");
}

/// graph_shortest_path 缺参数：校验路径
#[test]
fn graph_shortest_path_missing_params_rejected() {
    let (_db, executor, _t) = setup_executor();
    let r = exec_as_admin(|| executor.execute(&req(DsqpOperation::GraphShortestPath, "nodes")));
    assert!(r.is_err(), "缺 src/dst 参数应拒绝");
}

/// graph_pagerank 幽灵表：DSQP error 信封（Ok 载荷 error 态 + TableNotFound 码——非 Err 抛出）
#[test]
fn graph_pagerank_ghost_table_error_envelope() {
    let (_db, executor, _t) = setup_executor();
    let r = exec_as_admin(|| executor.execute(&req(DsqpOperation::GraphPageRank, "ghost_graph")));
    let resp = r.expect("pagerank 幽灵表走 DSQP error 信封非 Err");
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(pks_db::protocol::DsqpErrorCode::TableNotFound));
    assert!(resp.error.as_deref().is_some_and(|e| e.contains("not found")));
}

// ═══════════════════════════════════════════════════════════════════════
//  agent_memory::execute_subscribe
// ═══════════════════════════════════════════════════════════════════════

/// subscribe 无 watch_action：默认 Pull 模式（since=0 拉取，Ok 空结果——产品语义）
#[test]
fn agent_memory_subscribe_defaults_to_pull() {
    let (_db, executor, _t) = setup_executor();
    let r = exec_as_admin(|| executor.execute(&req(DsqpOperation::Subscribe, "events")));
    let resp = r.expect("无 watch_action 默认走 Pull 路径返回 Ok");
    assert_ne!(resp.status, "error", "Pull 空订阅应成功（空事件集）");
}
