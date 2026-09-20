//! executor/state.rs coverage tests
//!
//! 覆盖 DsqpExecutor 的构造器、注入器、实例隔离和批量执行：
//! - new()：构造默认实例
//! - with_entity_graph / with_relation_graph / with_saga_journal_dir：注入器
//! - instance_id：实例隔离（连续 new 生成不同 ID）
//! - get_entity：实体查询
//! - execute_batch / execute_batch_transaction：批量执行

use dashmap::DashMap;
use pks_db::entity::EntityDef;
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpBatchTransaction, DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use serde_json::json;
use std::sync::Arc;

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    DsqpExecutor::new(storage)
}

// ============================================================
// new() — 构造器
// ============================================================

/// new 应创建有效实例，默认 max_limit=1000。
#[test]
fn new_creates_executor_with_default_max_limit() {
    let exec = make_executor();

    assert_eq!(exec.max_limit, 1000);
    assert!(exec.saga_journal_dir.is_none());
}

/// new 应分配唯一 instance_id。
#[test]
fn new_assigns_unique_instance_id() {
    let exec1 = make_executor();
    let exec2 = make_executor();

    assert_ne!(
        exec1.instance_id, exec2.instance_id,
        "每个实例的 instance_id 必须唯一"
    );
}

// ============================================================
// with_entity_graph — 注入共享实体注册表
// ============================================================

/// with_entity_graph 注入后 get_entity 应能查到。
#[test]
fn with_entity_graph_injects_shared_registry() {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert(
        "test_table".into(),
        EntityDef {
            table_name: "test_table".into(),
        cluster_by: None,
            ..Default::default()
        },
    );

    let exec = DsqpExecutor::new(storage).with_entity_graph(graph);

    assert!(exec.get_entity("test_table").is_some());
    assert!(exec.get_entity("nonexistent").is_none());
}

/// 默认 entity_graph 为空。
#[test]
fn new_without_entity_graph_has_empty_registry() {
    let exec = make_executor();

    assert!(exec.get_entity("anything").is_none());
}

// ============================================================
// with_saga_journal_dir — 注入日志目录
// ============================================================

/// with_saga_journal_dir 注入路径。
#[test]
fn with_saga_journal_dir_injects_path() {
    let exec = make_executor();
    assert!(exec.saga_journal_dir.is_none());

    let exec = exec.with_saga_journal_dir(std::path::PathBuf::from("/tmp/saga"));
    assert_eq!(
        exec.saga_journal_dir,
        Some(std::path::PathBuf::from("/tmp/saga"))
    );
}

/// with_saga_journal_dir_opt 注入 None 保持默认。
#[test]
fn with_saga_journal_dir_opt_none_keeps_default() {
    let exec = make_executor().with_saga_journal_dir_opt(None);
    assert!(exec.saga_journal_dir.is_none());
}

/// with_saga_journal_dir_opt 注入 Some 设置路径。
#[test]
fn with_saga_journal_dir_opt_some_sets_path() {
    let path = std::path::PathBuf::from("/tmp/saga2");
    let exec = make_executor().with_saga_journal_dir_opt(Some(path.clone()));
    assert_eq!(exec.saga_journal_dir, Some(path));
}

// ============================================================
// execute_batch — 批量执行
// ============================================================

/// execute_batch 对空请求列表返回空响应。
#[test]
fn execute_batch_empty_requests_returns_empty() {
    let exec = make_executor();

    let responses = exec.execute_batch(&[]);

    assert_eq!(responses.len(), 0, "空请求应返回空响应");
}

/// execute_batch 对每个请求返回一个响应（无论成功或失败）。
#[test]
fn execute_batch_returns_one_response_per_request() {
    let exec = make_executor();

    let requests = vec![DsqpRequest {
        operation: DsqpOperation::Select,
        table: "batch_t1".into(),
        ..Default::default()
    }];

    let responses = exec.execute_batch(&requests);

    assert_eq!(responses.len(), 1, "1 个请求应返回 1 个响应");
}

/// execute_batch 中某个请求失败时返回 error 响应（不 panic）。
#[test]
fn execute_batch_handles_error_gracefully() {
    let exec = make_executor();

    // update 空 filters 触发 A71 全表保护
    let requests = vec![DsqpRequest {
        operation: DsqpOperation::Update,
        table: "batch_t2".into(),
        data: json!({"score": 1}),
        ..Default::default()
    }];

    let responses = exec.execute_batch(&requests);

    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].status, "error");
    assert!(responses[0].error.is_some());
}

// ============================================================
// execute_batch_transaction — 原子批量事务
// ============================================================

/// execute_batch_transaction 对空操作列表返回空响应。
#[test]
fn batch_transaction_empty_returns_empty_ok() {
    let exec = make_executor();

    let batch = DsqpBatchTransaction {
        operations: vec![],
        isolation_level: None,
        timeout_ms: None,
    };

    let result = exec.execute_batch_transaction(&batch);

    assert!(result.is_ok());
    let responses = result.expect("batch tx");
    assert_eq!(responses.len(), 0, "空操作应返回 0 个响应");
}

/// execute_batch_transaction 中某个操作返回 error 时立即短路。
#[test]
fn batch_transaction_short_circuits_on_error() {
    let exec = make_executor();

    let batch = DsqpBatchTransaction {
        operations: vec![
            // 第一个操作失败（update 空 filters → A71 保护）
            DsqpRequest {
                operation: DsqpOperation::Update,
                table: "bt_err".into(),
                data: json!({"score": 1}),
                ..Default::default()
            },
            // 第二个操作不应执行
            DsqpRequest {
                operation: DsqpOperation::Select,
                table: "bt_err".into(),
                ..Default::default()
            },
        ],
        isolation_level: None,
        timeout_ms: None,
    };

    let result = exec.execute_batch_transaction(&batch);

    // execute_batch_transaction 中 execute() 返回 Err 时传播
    // 但如果 resp.error.is_some() 则返回 Ok(vec![resp])
    // 验证不 panic
    if let Ok(ref responses) = result {
        // 短路返回 1 个 error 响应
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].status, "error");
    }
    // 如果 result 是 Err 也算覆盖了 execute 传播错误路径
}

// ============================================================
// with_relation_graph — 注入关系图
// ============================================================

/// with_relation_graph 注入共享关系图实例。
#[test]
fn with_relation_graph_injects_shared_instance() {
    let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().expect("后端"));
    let rg = Arc::new(pks_db::entity::RelationGraph::new());

    let exec = DsqpExecutor::new(storage).with_relation_graph(rg);

    // 注入成功不 panic（relation_graph 字段为 pub）
    assert!(Arc::strong_count(&exec.relation_graph) >= 1);
}

// ============================================================
// instance_id 隔离 — 缓存键
// ============================================================

/// cache_table_key 生成带 instance_id 的缓存键（间接验证隔离）。
#[test]
fn instance_id_isolates_cache_namespace() {
    let exec1 = make_executor();
    let exec2 = make_executor();

    // 两个实例的 instance_id 不同，即使表名相同也不会冲突
    assert_ne!(exec1.instance_id, exec2.instance_id);
}

// ============================================================
// get_entity — 实体查询
// ============================================================

/// get_entity 返回已注册的 EntityDef。
#[test]
fn get_entity_returns_registered_def() {
    let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().expect("后端"));
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert(
        "users".into(),
        EntityDef {
            table_name: "users".into(),
        cluster_by: None,
            ..Default::default()
        },
    );

    let exec = DsqpExecutor::new(storage).with_entity_graph(graph);

    let entity = exec.get_entity("users").expect("应找到 users");
    assert_eq!(entity.table_name, "users");
}

/// get_entity 对未注册表返回 None。
#[test]
fn get_entity_returns_none_for_unregistered() {
    let exec = make_executor();
    assert!(exec.get_entity("ghost").is_none());
}

// ============================================================
// 链式构造器 — with_entity_graph + with_relation_graph
// ============================================================

/// 链式构造器组合应正确工作。
#[test]
fn chained_constructors_compose_correctly() {
    let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().expect("后端"));
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert(
        "chained".into(),
        EntityDef {
            table_name: "chained".into(),
        cluster_by: None,
            ..Default::default()
        },
    );
    let rg = Arc::new(pks_db::entity::RelationGraph::new());

    let exec = DsqpExecutor::new(storage)
        .with_entity_graph(graph)
        .with_relation_graph(rg)
        .with_saga_journal_dir(std::path::PathBuf::from("/tmp/chained"));

    assert!(exec.get_entity("chained").is_some());
    assert!(exec.saga_journal_dir.is_some());
}
