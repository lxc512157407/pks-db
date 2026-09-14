//! ROUND-20: Executor 核心模块深度边界测试
//!
//! 聚焦边界值和异常值测试，目标：测出真实 bug 而非仅仅提升覆盖率
//!
//! 测试覆盖：
//! 1. 请求分发边界（非法操作、空表）
//! 2. 事务边界（TTL、嵌套、重复操作）
//! 3. 执行调用边界（循环调用、资源耗尽）
//! 4. 缓存边界（空键、过期）
//! 5. 并发事务冲突

use pks_db::PksDb;
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use serde_json::json;
use std::sync::Arc;

/// DSQP 管道带权限闸门：在超管 scope 内执行任意调用（i18n 后 fail-closed
/// 对匿名一律拒绝，事务/守卫测试按 actuate_tests 同款接线恢复语义）。
fn exec_scoped<T>(f: impl FnOnce() -> T) -> T {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-scoped-t")),
        None,
        f,
    )
}


/// DSQP 管道带权限闸门（anonymous 缺事务授权），本文件聚焦事务幂等而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-bnd-t")),
        None,
        || database.execute(req),
    )
}


// ============================================================
// Helper Functions
// ============================================================

/// 测试专用全放行 Authorizer（DML fail-closed 下事务操作需显式授权）。
struct TestAllowAllAuthorizer;

impl pks_db::auth::Authorizer for TestAllowAllAuthorizer {
    fn authorize(
        &self,
        _principal: &pks_db::auth::Principal,
        _ctx: &pks_db::auth::AuthorizationContext,
    ) -> Result<pks_db::auth::AuthzDecision, pks_db::error::PksError> {
        Ok(pks_db::auth::AuthzDecision::Allow)
    }
}

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    DsqpExecutor::new(storage).with_authorizer(Arc::new(TestAllowAllAuthorizer))
}

fn make_select_request(table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        ..Default::default()
    }
}

// ============================================================
// Section 1: Dispatch 边界测试
// ============================================================

/// BUG-20-001: 操作不存在的表
/// 测试对不存在的表进行操作的行为
#[test]
fn bug_20_001_operation_on_nonexistent_table() {
    let executor = make_executor();

    // 尝试查询不存在的表
    let req = make_select_request("nonexistent_table");
    let result = exec_scoped(|| executor.execute(&req));

    // 应该返回错误
    assert!(result.is_err());
}

/// BUG-20-002: 空表名
/// 测试空表名的行为
#[test]
fn bug_20_002_empty_table_name() {
    let executor = make_executor();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "".to_string(),
        ..Default::default()
    };

    let result = exec_scoped(|| executor.execute(&req));

    // 应该被拒绝（空表名）
    assert!(result.is_err());
}

/// BUG-20-003: 超长表名
/// 测试超长表名的行为
#[test]
fn bug_20_003_oversized_table_name() {
    let executor = make_executor();

    let long_name = "a".repeat(100000);
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: long_name,
        ..Default::default()
    };

    let _result = exec_scoped(|| executor.execute(&req));

    // 应该被拒绝或处理
    // 不应该 panic
}

/// BUG-20-004: 非法表名（特殊字符）
/// 测试包含特殊字符的表名
#[test]
fn bug_20_004_special_chars_table_name() {
    let executor = make_executor();

    let special_names = vec![
        "table/with/slashes",
        "table\\with\\backslashes",
        "table\x00with\x00null",
        "table\nwith\nnewlines",
        "table\twith\ttabs",
    ];

    for name in special_names {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: name.to_string(),
            ..Default::default()
        };

        let _result = exec_scoped(|| executor.execute(&req));

        // 应该被拒绝或处理
        // 不应该 panic
    }
}

// ============================================================
// Section 2: Transaction 边界测试
// ============================================================

/// BUG-20-005: 重复 begin 同一个事务
/// 测试重复 begin 同一个事务 ID 的行为
#[test]
fn bug_20_005_duplicate_begin() {
    let executor = make_executor();

    // 第一次 begin
    let req1 = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: "test_txn".to_string(),
        ..Default::default()
    };
    let result1 = exec_scoped(|| executor.execute(&req1));
    if let Err(e) = &result1 {
        eprintln!("[diag] begin err = {:?}", e);
    }

    assert!(result1.is_ok());
    let resp1 = result1.unwrap();
    let txn_id = resp1.data[0]
        .get("transaction_id")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string();

    // 第二次 begin（应该生成新的事务 ID）
    let req2 = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: "test_txn".to_string(),
        ..Default::default()
    };
    let result2 = exec_scoped(|| executor.execute(&req2));

    assert!(result2.is_ok());
    let resp2 = result2.unwrap();
    let txn_id2 = resp2.data[0]
        .get("transaction_id")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string();

    // 两个事务 ID 应该不同
    assert_ne!(txn_id, txn_id2);
}

/// BUG-20-006: Commit 不存在的事务
/// 测试提交不存在的事务
#[test]
fn bug_20_006_commit_nonexistent_txn() {
    let executor = make_executor();

    let req = DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "test_txn".to_string(),
        data: json!({"transaction_id": "txn_nonexistent_12345"}),
        ..Default::default()
    };

    let result = exec_scoped(|| executor.execute(&req));

    // 应该返回错误
    assert!(result.is_err());
}

/// BUG-20-007: Rollback 不存在的事务
/// 测试回滚不存在的事务
#[test]
fn bug_20_007_rollback_nonexistent_txn() {
    let executor = make_executor();

    let req = DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: "test_txn".to_string(),
        data: json!({"transaction_id": "txn_nonexistent_12345"}),
        ..Default::default()
    };

    let result = exec_scoped(|| executor.execute(&req));

    // 应该返回错误
    assert!(result.is_err());
}

/// BUG-20-008: 重复 commit 同一个事务
/// 测试重复提交同一个事务的行为
#[test]
fn bug_20_008_duplicate_commit() {
    let executor = make_executor();

    // Begin
    let req_begin = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: "test_txn".to_string(),
        ..Default::default()
    };
    let result_begin = exec_scoped(|| executor.execute(&req_begin));
    assert!(result_begin.is_ok());

    let resp_begin = result_begin.unwrap();
    let txn_id = resp_begin.data[0]
        .get("transaction_id")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string();

    // 第一次 commit
    let req_commit1 = DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "test_txn".to_string(),
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    };
    let result1 = exec_scoped(|| executor.execute(&req_commit1));
    assert!(result1.is_ok());

    // 第二次 commit
    let req_commit2 = DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "test_txn".to_string(),
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    };
    let result2 = exec_scoped(|| executor.execute(&req_commit2));

    // 应该返回错误（事务已提交）
    assert!(result2.is_err());
}

/// BUG-20-009: 重复 rollback 同一个事务
/// 测试重复回滚同一个事务的行为
#[test]
fn bug_20_009_duplicate_rollback() {
    let executor = make_executor();

    // Begin
    let req_begin = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: "test_txn".to_string(),
        ..Default::default()
    };
    let result_begin = exec_scoped(|| executor.execute(&req_begin));
    assert!(result_begin.is_ok());

    let resp_begin = result_begin.unwrap();
    let txn_id = resp_begin.data[0]
        .get("transaction_id")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string();

    // 第一次 rollback
    let req_rb1 = DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: "test_txn".to_string(),
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    };
    let result1 = exec_scoped(|| executor.execute(&req_rb1));
    assert!(result1.is_ok());

    // 第二次 rollback
    let req_rb2 = DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: "test_txn".to_string(),
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    };
    let result2 = exec_scoped(|| executor.execute(&req_rb2));

    // 应该返回错误（事务已回滚）
    assert!(result2.is_err());
}

/// BUG-20-010: Commit 缺少 transaction_id
/// 测试提交时缺少 transaction_id 的行为
#[test]
fn bug_20_010_commit_missing_txn_id() {
    let executor = make_executor();

    let req = DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "test_txn".to_string(),
        data: json!({}), // 缺少 transaction_id
        ..Default::default()
    };

    let result = exec_scoped(|| executor.execute(&req));

    // 应该返回验证错误
    assert!(result.is_err());
}

/// BUG-20-011: Rollback 缺少 transaction_id
/// 测试回滚时缺少 transaction_id 的行为
#[test]
fn bug_20_011_rollback_missing_txn_id() {
    let executor = make_executor();

    let req = DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: "test_txn".to_string(),
        data: json!({}), // 缺少 transaction_id
        ..Default::default()
    };

    let result = exec_scoped(|| executor.execute(&req));

    // 应该返回验证错误
    assert!(result.is_err());
}

// ============================================================
// Section 3: Idempotency 边界测试
// ============================================================

/// BUG-20-012: 空幂等键
/// 测试空幂等键的行为
#[test]
fn bug_20_012_empty_idempotency_key() {
    let executor = make_executor();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        idempotency_key: Some("".to_string()), // 空键
        ..Default::default()
    };

    let _result = exec_scoped(|| executor.execute(&req));

    // 空键应该被忽略或拒绝
    // 不应该 panic
}

/// BUG-20-013: 超长幂等键
/// 测试超长幂等键的行为
#[test]
fn bug_20_013_oversized_idempotency_key() {
    let executor = make_executor();

    let long_key = "a".repeat(100000);
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        idempotency_key: Some(long_key),
        ..Default::default()
    };

    let _result = exec_scoped(|| executor.execute(&req));

    // 应该被拒绝或处理
    // 不应该 panic
}

/// BUG-20-014: 幂等键过期
/// 测试幂等键过期后的行为
#[test]
fn bug_20_014_idempotency_key_expiration() {
    let _executor = make_executor();

    // 这个测试需要模拟时间流逝
    // 或者使用很长的超时时间来测试
    // 当前的超时时间是 86400 秒（24小时）
}

// ============================================================
// Section 4: 错误传播边界测试
// ============================================================

/// BUG-20-015: 所有操作都应该有错误处理
/// 测试各种操作的错误处理是否完整
#[test]
fn bug_20_015_error_handling_completeness() {
    let executor = make_executor();

    // 测试各种操作的错误处理
    let operations = vec![
        DsqpOperation::Begin,
        DsqpOperation::Commit,
        DsqpOperation::Rollback,
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::Update,
        DsqpOperation::Delete,
    ];

    for op in operations {
        let req = DsqpRequest {
            operation: op,
            table: "nonexistent_table".to_string(), // 故意使用不存在的表
            ..Default::default()
        };

        let _result = exec_scoped(|| executor.execute(&req));

        // 所有操作都应该有错误处理
        // 不应该 panic（这个测试已经通过不 panic 来验证）
    }
}
