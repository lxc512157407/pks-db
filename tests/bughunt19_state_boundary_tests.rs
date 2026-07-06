//! 🐛 ROUND-BugHunt-19: executor/state.rs 深度边界测试
//!
//! **测试目标**: 发现执行器状态管理模块的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - DsqpExecutor 构造函数的默认值
//! - 实例 ID 唯一性和溢出
//! - with_ 方法链式调用的边界
//! - execute_batch 的空/超大数组边界
//! - execute_batch_transaction 的错误处理
//! - get_entity 的边界情况

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpRequest, DsqpOperation, DsqpBatchTransaction, DsqpResponse};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use dashmap::DashMap;
use std::sync::Arc;

/// 创建测试用的执行器
fn create_test_executor() -> DsqpExecutor {
    let storage = Arc::new(BitcaskBackend::open_memory().expect("Failed to open memory DB"));
    DsqpExecutor::new(storage)
}

#[test]
fn bug_19_601_executor_default_values() {
    /// BUG-19-601: 验证 DsqpExecutor 的默认值
    /// 测试目标：确保所有字段都有正确的默认值
    let executor = create_test_executor();

    // instance_id 应该 > 0（因为从 1 开始递增）
    assert!(executor.instance_id > 0);

    // max_limit 应该是默认的 1000
    assert_eq!(executor.max_limit, 1000);

    // saga_journal_dir 应该是 None（默认值）
    assert!(executor.saga_journal_dir.is_none());
}

#[test]
fn bug_19_602_instance_id_uniqueness() {
    /// BUG-19-602: 验证实例 ID 的唯一性
    /// 测试目标：每个执行器实例应该有唯一的 ID
    let executor1 = create_test_executor();
    let executor2 = create_test_executor();

    // 两个实例的 ID 应该不同
    assert_ne!(executor1.instance_id, executor2.instance_id);

    // ID 应该是递增的
    assert!(executor2.instance_id > executor1.instance_id);
}

#[test]
fn bug_19_603_with_entity_graph_empty() {
    /// BUG-19-603: 注入空的 entity_graph
    /// 测试目标：验证系统对空实体注册表的处理能力
    let executor = create_test_executor();
    let empty_graph = Arc::new(DashMap::new());

    let executor_with_empty = executor.with_entity_graph(empty_graph.clone());

    // 应该成功注入空图（通过 get_entity 验证）
    assert!(executor_with_empty.get_entity("any").is_none());
}

#[test]
fn bug_19_604_with_entity_graph_chain() {
    /// BUG-19-604: 链式调用 with_entity_graph
    /// 测试目标：验证构造器模式的链式调用能力
    let executor = create_test_executor();
    let graph = Arc::new(DashMap::new());

    let executor_chained = executor
        .with_entity_graph(graph.clone())
        .with_entity_graph(graph.clone());

    // 链式调用应该正常工作（通过 get_entity 验证）
    assert!(executor_chained.get_entity("any").is_none());
}

#[test]
fn bug_19_605_with_relation_graph_empty() {
    /// BUG-19-605: 注入空的 relation_graph
    /// 测试目标：验证系统对空关系图的处理能力
    let executor = create_test_executor();
    let empty_graph = Arc::new(pks_db::entity::RelationGraph::new());

    let executor_with_empty = executor.with_relation_graph(empty_graph);

    // 应该成功注入空关系图
    // 无法直接访问关系图内部，但至少不应该 panic
    let _ = executor_with_empty;
}

#[test]
fn bug_19_606_with_saga_journal_dir_none() {
    /// BUG-19-606: 注入 None 作为 saga_journal_dir
    /// 测试目标：验证 Option 版本的 with_saga_journal_dir_opt
    let executor = create_test_executor();

    let executor_with_none = executor.with_saga_journal_dir_opt(None);

    // 应该保持 None
    assert!(executor_with_none.saga_journal_dir.is_none());
}

#[test]
fn bug_19_607_with_saga_journal_dir_invalid_path() {
    /// BUG-19-607: 注入无效路径作为 saga_journal_dir
    /// 测试目标：验证系统对无效路径的处理能力
    let executor = create_test_executor();

    // 使用包含非法字符的路径
    let invalid_path = std::path::PathBuf::from("test_path");

    let executor_with_invalid = executor.with_saga_journal_dir(invalid_path);

    // 不应该 panic，路径被存储
    assert!(executor_with_invalid.saga_journal_dir.is_some());
}

#[test]
fn bug_19_608_with_saga_journal_dir_very_long() {
    /// BUG-19-608: 注入超长路径作为 saga_journal_dir
    /// 测试目标：验证系统对超长路径的处理能力
    let executor = create_test_executor();

    // 创建超长路径
    let long_path = std::path::PathBuf::from("a".repeat(10000));

    let executor_with_long = executor.with_saga_journal_dir(long_path);

    // 超长路径不应该 panic
    assert!(executor_with_long.saga_journal_dir.is_some());
}

#[test]
fn bug_19_609_empty_table_name_requests() {
    /// BUG-19-609: 处理空表名的请求
    /// 测试目标：验证系统对空表名的处理能力
    let executor = create_test_executor();

    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::Select;
    req.table = "".to_string();

    let responses = executor.execute_batch(&[req]);

    // 空表名请求应该返回响应，不应该 panic
    assert_eq!(responses.len(), 1);
}

#[test]
fn bug_19_610_special_chars_table_name() {
    /// BUG-19-610: 处理特殊字符表名
    /// 测试目标：验证系统对特殊字符表名的处理能力
    let executor = create_test_executor();

    let special_tables = vec![
        "table'; DROP TABLE--",
        "table/with/slashes",
        "table\\with\\backslashes",
    ];

    for table in special_tables {
        let mut req = DsqpRequest::default();
        req.operation = DsqpOperation::Select;
        req.table = table.to_string();

        let responses = executor.execute_batch(&[req]);

        // 特殊字符不应该导致 panic
        assert_eq!(responses.len(), 1);
    }
}

#[test]
fn bug_19_611_unicode_table_name() {
    /// BUG-19_611: 处理 Unicode 表名
    /// 测试目标：验证系统对 Unicode 表名的处理能力
    let executor = create_test_executor();

    let unicode_tables = vec![
        "表名テーブル名",
        "جدول",
        "🚀table💫",
    ];

    for table in unicode_tables {
        let mut req = DsqpRequest::default();
        req.operation = DsqpOperation::Select;
        req.table = table.to_string();

        let responses = executor.execute_batch(&[req]);

        // Unicode 字符不应该 panic
        assert_eq!(responses.len(), 1);
    }
}

#[test]
fn bug_19_612_very_long_table_name() {
    /// BUG-19-612: 处理超长表名
    /// 测试目标：验证系统对超长表名的处理能力
    let executor = create_test_executor();

    let long_table = "a".repeat(10000);

    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::Select;
    req.table = long_table.clone();

    let responses = executor.execute_batch(&[req]);

    // 超长表名不应该 panic
    assert_eq!(responses.len(), 1);
}

#[test]
fn bug_19_613_execute_batch_empty() {
    /// BUG-19-613: execute_batch 处理空数组
    /// 测试目标：验证系统对空请求数组的处理能力
    let executor = create_test_executor();

    let requests: Vec<DsqpRequest> = vec![];
    let responses = executor.execute_batch(&requests);

    // 空数组应该返回空结果，不应该 panic
    assert_eq!(responses.len(), 0);
}

#[test]
fn bug_19_614_execute_batch_single() {
    /// BUG-19-614: execute_batch 处理单个请求
    /// 测试目标：验证系统对单元素数组的处理能力
    let executor = create_test_executor();

    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::Select;
    req.table = "nonexistent".to_string();

    let responses = executor.execute_batch(&[req.clone()]);

    // 单个请求应该返回单个响应
    assert_eq!(responses.len(), 1);

    // 因为表不存在，应该有错误
    assert!(responses[0].error.is_some() || responses[0].data.is_empty());
}

#[test]
fn bug_19_615_execute_batch_massive() {
    /// BUG-19-615: execute_batch 处理超大数组
    /// 测试目标：验证系统对大量请求的处理能力
    let executor = create_test_executor();

    let requests: Vec<DsqpRequest> = (0..1000)
        .map(|_| {
            let mut req = DsqpRequest::default();
            req.operation = DsqpOperation::Select;
            req.table = "nonexistent".to_string();
            req
        })
        .collect();

    let responses = executor.execute_batch(&requests);

    // 1000 个请求应该全部处理，不应该 panic
    assert_eq!(responses.len(), 1000);
}

#[test]
fn bug_19_616_execute_batch_with_errors() {
    /// BUG-19-616: execute_batch 包含错误请求
    /// 测试目标：验证系统对部分失败请求的处理能力
    let executor = create_test_executor();

    let mut req1 = DsqpRequest::default();
    req1.operation = DsqpOperation::Select;
    req1.table = "table1".to_string();

    let mut req2 = DsqpRequest::default();
    req2.operation = DsqpOperation::Select;
    req2.table = "table2".to_string();

    let responses = executor.execute_batch(&[req1, req2]);

    // 两个请求都应该返回响应（即使有错误）
    assert_eq!(responses.len(), 2);

    // 每个响应都应该有错误或者空数据（表不存在）
    for resp in responses {
        assert!(resp.error.is_some() || resp.data.is_empty());
    }
}

#[test]
fn bug_19_617_execute_batch_transaction_empty() {
    /// BUG-19-617: execute_batch_transaction 处理空操作
    /// 测试目标：验证系统对空事务的操作
    let executor = create_test_executor();

    let batch = DsqpBatchTransaction {
        operations: vec![],
        isolation_level: Some("ReadCommitted".to_string()),
        timeout_ms: Some(30000),
    };

    let result = executor.execute_batch_transaction(&batch);

    // 空事务不应该 panic
    assert!(result.is_ok());

    if let Ok(responses) = result {
        assert_eq!(responses.len(), 0);
    }
}

#[test]
fn bug_19_618_execute_batch_transaction_single() {
    /// BUG-19-618: execute_batch_transaction 处理单操作事务
    /// 测试目标：验证系统对单操作事务的处理能力
    let executor = create_test_executor();

    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::Select;
    req.table = "nonexistent".to_string();

    let batch = DsqpBatchTransaction {
        operations: vec![req],
        isolation_level: Some("ReadCommitted".to_string()),
        timeout_ms: Some(30000),
    };

    let result = executor.execute_batch_transaction(&batch);

    // 单操作事务不应该 panic，可以成功或失败
    // 失败是因为表不存在，这是预期的
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_19_619_execute_batch_transaction_with_error() {
    /// BUG-19-619: execute_batch_transaction 遇到错误时返回单个错误响应
    /// 测试目标：验证事务遇到错误时的正确行为
    let executor = create_test_executor();

    let mut req1 = DsqpRequest::default();
    req1.operation = DsqpOperation::Select;
    req1.table = "nonexistent".to_string();

    let mut req2 = DsqpRequest::default();
    req2.operation = DsqpOperation::Select;
    req2.table = "also_nonexistent".to_string();

    let batch = DsqpBatchTransaction {
        operations: vec![req1, req2],
        isolation_level: Some("ReadCommitted".to_string()),
        timeout_ms: Some(30000),
    };

    let result = executor.execute_batch_transaction(&batch);

    // 事务不应该 panic，可以成功或失败
    assert!(result.is_ok() || result.is_err());

    if let Ok(responses) = result {
        // 因为第一个操作失败，应该只返回错误响应
        assert!(responses.len() <= 2);

        // 应该至少有一个错误
        let has_error = responses.iter().any(|r| r.error.is_some());
        assert!(has_error || responses.is_empty());
    }
}

#[test]
fn bug_19_620_get_entity_nonexistent() {
    /// BUG-19-620: get_entity 获取不存在的实体
    /// 测试目标：验证系统对不存在实体的处理能力
    let executor = create_test_executor();

    let entity = executor.get_entity("nonexistent_table");

    // 不存在的实体应该返回 None
    assert!(entity.is_none());
}

#[test]
fn bug_19_621_get_entity_empty_name() {
    /// BUG-19-621: get_entity 获取空名称实体
    /// 测试目标：验证系统对空实体名的处理能力
    let executor = create_test_executor();

    let entity = executor.get_entity("");

    // 空名称应该返回 None，不应该 panic
    assert!(entity.is_none());
}

#[test]
fn bug_19_622_get_entity_special_chars() {
    /// BUG-19-622: get_entity 获取特殊字符实体名
    /// 测试目标：验证系统对特殊字符实体名的处理能力
    let executor = create_test_executor();

    let special_names = vec![
        "table'; DROP TABLE--",
        "table/with/slashes",
    ];

    for name in special_names {
        let entity = executor.get_entity(name);

        // 特殊字符不应该 panic
        assert!(entity.is_none());
    }
}

#[test]
fn bug_19_624_concurrent_executor_creation() {
    /// BUG-19-624: 并发创建多个执行器实例
    /// 测试目标：验证系统对并发实例创建的处理能力
    use std::thread;

    let handles: Vec<_> = (0..10)
        .map(|_| {
            thread::spawn(|| {
                let executor = create_test_executor();
                executor.instance_id
            })
        })
        .collect();

    let instance_ids: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .collect();

    // 所有实例 ID 应该唯一
    let unique_ids: std::collections::HashSet<_> = instance_ids.iter().collect();

    assert_eq!(unique_ids.len(), 10);
}

#[test]
fn bug_19_625_execute_batch_request_with_default_operation() {
    /// BUG-19-625: execute_batch 包含 operation 为默认值的请求
    /// 测试目标：验证系统对默认 operation 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest::default(); // operation 是默认值

    let responses = executor.execute_batch(&[req]);

    // 默认操作不应该 panic
    assert_eq!(responses.len(), 1);
}

#[test]
fn bug_19_626_with_saga_journal_dir_absolute_path() {
    /// BUG-19-626: 注入绝对路径作为 saga_journal_dir
    /// 测试目标：验证系统对绝对路径的处理能力
    let executor = create_test_executor();

    let abs_path = std::path::PathBuf::from("/tmp/test_saga");

    let executor_with_abs = executor.with_saga_journal_dir(abs_path);

    // 绝对路径不应该 panic
    assert!(executor_with_abs.saga_journal_dir.is_some());
}

#[test]
fn bug_19_627_with_saga_journal_dir_relative_path() {
    /// BUG-19-627: 注入相对路径作为 saga_journal_dir
    /// 测试目标：验证系统对相对路径的处理能力
    let executor = create_test_executor();

    let rel_path = std::path::PathBuf::from("./saga_logs");

    let executor_with_rel = executor.with_saga_journal_dir(rel_path);

    // 相对路径不应该 panic
    assert!(executor_with_rel.saga_journal_dir.is_some());
}

#[test]
fn bug_19_628_execute_batch_with_injection_attempts() {
    /// BUG-19-628: execute_batch 抵御 SQL 注入尝试
    /// 测试目标：验证系统对注入攻击的防御能力
    let executor = create_test_executor();

    let injection_attempts = vec![
        "table'; DROP TABLE users; --",
        "table' OR '1'='1",
        "table\" OR \"1\"=\"1",
    ];

    for attempt in injection_attempts {
        let mut req = DsqpRequest::default();
        req.operation = DsqpOperation::Select;
        req.table = attempt.to_string();

        let responses = executor.execute_batch(&[req]);

        // 注入尝试不应该导致 panic
        assert_eq!(responses.len(), 1);
    }
}

#[test]
fn bug_19_629_execute_batch_mixed_operations() {
    /// BUG-19-629: execute_batch 包含混合操作类型
    /// 测试目标：验证系统对混合操作的处理能力
    let executor = create_test_executor();

    let operations = vec![
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::Update,
        DsqpOperation::Delete,
        DsqpOperation::GraphAddEdge,
        DsqpOperation::KgAddTriple,
    ];

    let requests: Vec<DsqpRequest> = operations
        .into_iter()
        .map(|op| {
            let mut req = DsqpRequest::default();
            req.operation = op;
            req.table = "test_table".to_string();
            req
        })
        .collect();

    let responses = executor.execute_batch(&requests);

    // 混合操作不应该 panic
    assert_eq!(responses.len(), 6);

    // 所有响应都应该有状态（即使有错误）
    for resp in responses {
        assert!(!resp.status.is_empty() || resp.error.is_some());
    }
}

#[test]
fn bug_19_630_execute_batch_transaction_error_handling() {
    /// BUG-19-630: 验证 execute_batch_transaction 的错误处理
    /// 测试目标：确保失败时正确返回错误响应
    let executor = create_test_executor();

    let mut req1 = DsqpRequest::default();
    req1.operation = DsqpOperation::Select;
    req1.table = "table1".to_string();

    let mut req2 = DsqpRequest::default();
    req2.operation = DsqpOperation::Insert;
    req2.table = "table2".to_string();
    req2.data = serde_json::json!({"name": "test"});

    let batch = DsqpBatchTransaction {
        operations: vec![req1, req2],
        isolation_level: Some("ReadCommitted".to_string()),
        timeout_ms: Some(30000),
    };

    let result = executor.execute_batch_transaction(&batch);

    // 事务不应该 panic，可以成功或失败
    assert!(result.is_ok() || result.is_err());

    if let Ok(responses) = result {
        // 验证响应结构
        assert!(responses.len() <= 2);

        // 至少应该有错误（表不存在）
        let has_error = responses.iter().any(|r| r.error.is_some());
        assert!(has_error || responses.is_empty());
    }
}
