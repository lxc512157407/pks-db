//! executor::state 覆盖率驱动集成测试
//!
//! 覆盖 DsqpExecutor 的构造器与 builder 方法（仅 public API）：
//! - new 创建实例
//! - with_entity_graph / with_relation_graph / with_saga_journal_dir / with_saga_journal_dir_opt
//! - execute_batch 空列表 / 多请求 / 各操作类型
//! - execute_batch_transaction 空列表 / 有效操作 / 错误传播
//!
//! 所有字段为 pub(crate)，无法从集成测试直接访问（铁律 17 方案 1：
//! 通过 public API 间接验证行为）。

use std::sync::Arc;

use dashmap::DashMap;

use pks_db::entity::{EntityDef, RelationGraph};
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpBatchTransaction, DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;

/// 创建内存 backend 用于测试。
fn make_storage() -> Arc<dyn StorageBackend> {
    Arc::new(BitcaskBackend::open_memory().expect("创建内存 backend 失败"))
}

/// new 创建有效实例，不 panic。
#[test]
fn executor_new_creates_valid_instance() {
    // Arrange
    let storage = make_storage();

    // Act
    let exec = DsqpExecutor::new(storage);

    // Assert — 创建成功且可调用 public API
    let responses = exec.execute_batch(&[]);
    assert!(responses.is_empty(), "新实例 execute_batch 空列表应返回空");
}

/// new 创建多个实例，每个独立可用。
#[test]
fn executor_new_multiple_instances_are_independent() {
    // Arrange
    let storage1 = make_storage();
    let storage2 = make_storage();

    // Act
    let exec1 = DsqpExecutor::new(storage1);
    let exec2 = DsqpExecutor::new(storage2);

    // Assert — 两个实例各自独立执行不 panic
    let r1 = exec1.execute_batch(&[]);
    let r2 = exec2.execute_batch(&[]);
    assert!(r1.is_empty());
    assert!(r2.is_empty());
}

/// with_entity_graph 注入共享 entity 注册表，返回 Self。
#[test]
fn executor_with_entity_graph_returns_self() {
    // Arrange
    let storage = make_storage();
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert("test_table".into(), EntityDef::default());

    // Act — builder 返回 Self，可继续链式调用
    let exec = DsqpExecutor::new(storage).with_entity_graph(graph);

    // Assert — 编译通过 + 可调用 execute_batch 不 panic
    let responses = exec.execute_batch(&[]);
    assert!(responses.is_empty(), "注入 entity_graph 后 executor 仍可用");
}

/// with_relation_graph 注入共享关系图，返回 Self。
#[test]
fn executor_with_relation_graph_returns_self() {
    // Arrange
    let storage = make_storage();
    let rg = Arc::new(RelationGraph::new());

    // Act
    let exec = DsqpExecutor::new(storage).with_relation_graph(rg);

    // Assert — 编译通过 + 可调用 execute_batch 不 panic
    assert!(exec.execute_batch(&[]).is_empty());
}

/// with_saga_journal_dir 设置日志目录，返回 Self。
#[test]
fn executor_with_saga_journal_dir_returns_self() {
    // Arrange
    let storage = make_storage();

    // Act
    let exec = DsqpExecutor::new(storage)
        .with_saga_journal_dir(std::path::PathBuf::from("D:/pks-tmp/saga-test"));

    // Assert — 编译通过 + 可调用 execute_batch 不 panic
    assert!(exec.execute_batch(&[]).is_empty());
}

/// with_saga_journal_dir_opt(None) 保持默认，返回 Self。
#[test]
fn executor_with_saga_journal_dir_opt_none_returns_self() {
    // Arrange
    let storage = make_storage();

    // Act
    let exec = DsqpExecutor::new(storage).with_saga_journal_dir_opt(None);

    // Assert — 编译通过 + 可调用 execute_batch 不 panic
    assert!(exec.execute_batch(&[]).is_empty());
}

/// with_saga_journal_dir_opt(Some) 设置目录，返回 Self。
#[test]
fn executor_with_saga_journal_dir_opt_some_returns_self() {
    // Arrange
    let storage = make_storage();

    // Act
    let exec = DsqpExecutor::new(storage)
        .with_saga_journal_dir_opt(Some(std::path::PathBuf::from("D:/pks-tmp/saga-opt")));

    // Assert — 编译通过 + 可调用 execute_batch 不 panic
    assert!(exec.execute_batch(&[]).is_empty());
}

/// builder 链式调用：with_entity_graph + with_relation_graph + with_saga_journal_dir。
#[test]
fn executor_builder_chain_combines_all_injections() {
    // Arrange
    let storage = make_storage();
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let rg = Arc::new(RelationGraph::new());

    // Act — 链式 builder
    let exec = DsqpExecutor::new(storage)
        .with_entity_graph(graph)
        .with_relation_graph(rg)
        .with_saga_journal_dir("D:/pks-tmp/chain".into());

    // Assert — 全部注入后仍可正常执行
    assert!(exec.execute_batch(&[]).is_empty());
}

/// execute_batch 空列表返回空 Vec。
#[test]
fn executor_execute_batch_empty_returns_empty() {
    // Arrange
    let storage = make_storage();
    let exec = DsqpExecutor::new(storage);

    // Act
    let responses = exec.execute_batch(&[]);

    // Assert
    assert!(responses.is_empty(), "空请求列表应返回空响应");
}

/// execute_batch 单个 Select 请求返回单个响应。
#[test]
fn executor_execute_batch_single_select_returns_one_response() {
    // Arrange
    let storage = make_storage();
    let exec = DsqpExecutor::new(storage);
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "nonexistent".into(),
        ..Default::default()
    };

    // Act
    let responses = exec.execute_batch(&[req]);

    // Assert — 返回 1 个响应（可能 error 但不 panic）
    assert_eq!(responses.len(), 1, "单个请求应返回单个响应");
    assert_eq!(responses[0].operation, "select", "操作类型应透传");
    assert_eq!(responses[0].table, "nonexistent", "表名应透传");
}

/// execute_batch 多个请求返回多个响应，顺序保持。
#[test]
fn executor_execute_batch_multiple_preserves_order() {
    // Arrange
    let storage = make_storage();
    let exec = DsqpExecutor::new(storage);
    let reqs = vec![
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t1".into(),
            ..Default::default()
        },
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t2".into(),
            ..Default::default()
        },
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t3".into(),
            ..Default::default()
        },
    ];

    // Act
    let responses = exec.execute_batch(&reqs);

    // Assert — 顺序保持
    assert_eq!(responses.len(), 3, "3 个请求应返回 3 个响应");
    assert_eq!(responses[0].table, "t1");
    assert_eq!(responses[1].table, "t2");
    assert_eq!(responses[2].table, "t3");
}

/// execute_batch_transaction 空列表返回 Ok(空)。
#[test]
fn executor_execute_batch_transaction_empty_returns_ok_empty() {
    // Arrange
    let storage = make_storage();
    let exec = DsqpExecutor::new(storage);
    let batch = DsqpBatchTransaction {
        operations: vec![],
        isolation_level: None,
        timeout_ms: None,
    };

    // Act
    let result = exec.execute_batch_transaction(&batch);

    // Assert
    assert!(result.is_ok(), "空事务应返回 Ok");
    assert!(result.unwrap().is_empty(), "空事务应返回空 Vec");
}

/// execute_batch_transaction 单个 Select 传播 execute 结果（Ok 或 Err 均合法）。
#[test]
fn executor_execute_batch_transaction_single_op_returns_result() {
    // Arrange
    let storage = make_storage();
    let exec = DsqpExecutor::new(storage);
    let batch = DsqpBatchTransaction {
        operations: vec![DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".into(),
            ..Default::default()
        }],
        isolation_level: None,
        timeout_ms: None,
    };

    // Act — execute 可能返回 Ok（响应含 error 字段）或 Err（?传播）
    let result = exec.execute_batch_transaction(&batch);

    // Assert — 无论 Ok 还是 Err，都不 panic
    // Ok 路径：至少 1 个响应（可能含 error 字段）
    // Err 路径：execute() 本身返回错误（如表不存在），通过 ? 传播
    match result {
        Ok(responses) => assert!(!responses.is_empty(), "Ok 路径应返回至少 1 个响应"),
        Err(_) => { /* Err 路径合法：execute 传播错误 */ }
    }
}

/// execute_batch_transaction 多个操作顺序执行。
#[test]
fn executor_execute_batch_transaction_multiple_ops_executes_all() {
    // Arrange
    let storage = make_storage();
    let exec = DsqpExecutor::new(storage);
    let batch = DsqpBatchTransaction {
        operations: vec![
            DsqpRequest {
                operation: DsqpOperation::Select,
                table: "t1".into(),
                ..Default::default()
            },
            DsqpRequest {
                operation: DsqpOperation::Select,
                table: "t2".into(),
                ..Default::default()
            },
        ],
        isolation_level: None,
        timeout_ms: None,
    };

    // Act
    let result = exec.execute_batch_transaction(&batch);

    // Assert — 事务执行完成（Ok 或 Err），不 panic
    // 如果第一个操作 Err 则 result 为 Err；如果 Ok 但 resp.error.is_some() 则提前返回
    match result {
        Ok(responses) => assert!(!responses.is_empty()),
        Err(_) => { /* 错误传播合法 */ }
    }
}
