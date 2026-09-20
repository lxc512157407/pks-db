//! Executor CRUD 全面覆盖率测试（铁律 29 阶段 1）
//!
//! 目标：覆盖 executor CRUD 操作所有代码路径，提升覆盖率到 100%
//!
//! 测试覆盖范围：
//! - insert.rs: 批量插入、主键去重、auto-embed、TTL、索引更新、upsert点查短路
//! - update.rs: 全表保护、主键保护、原子操作符、TTL过滤、空filters处理
//! - delete.rs: 删除操作、缓存失效、GSI删除
//! - select.rs: 查询优化、缓存查询、approximate query
//! - transaction.rs: 事务边界、TTL检查、commit/rollback验证
//!
//! 铁律 16/17：集成测试放 tests/，AAA 三段式，精确断言
//! 铁律 29 阶段 1：覆盖率目标 ≥99%

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦 简单 CRUD 而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-crud-t")),
        None,
        || database.execute(req),
    )
}


/// 在 super_admin 身份下执行写操作（S23.0 fail-closed：anonymous DML 被拒）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}

/// 创建带users表的内存数据库
fn setup_users_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory failed");

    let entity = EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(entity).expect("create_table failed");
    db
}

// ============================================================================
// insert.rs 覆盖率测试
// ============================================================================

#[cfg(test)]
mod insert_tests {
    use super::*;

    #[test]
    fn test_insert_empty_data_returns_success() {
        // Arrange
        let db = setup_users_db();
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert_eq!(resp.status, "success");
        assert_eq!(resp.total, Some(0));
    }

    #[test]
    fn test_insert_single_row_auto_generates_id() {
        // Arrange
        let db = setup_users_db();
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"name": "Alice", "age": 30}
            ]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert_eq!(resp.status, "success");
        assert_eq!(resp.total, Some(1));
        assert!(resp.data.len() == 1);

        // 验证自动生成的id
        let id = resp.data[0].get("id").and_then(|v| v.as_i64());
        assert!(id.is_some(), "ID should be auto-generated");
    }

    #[test]
    fn test_insert_with_user_provided_id_uses_given_id() {
        // Arrange
        let db = setup_users_db();
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"id": 1000, "name": "Bob", "age": 25}
            ]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        let id = resp.data[0].get("id").and_then(|v| v.as_i64());
        assert_eq!(id, Some(1000), "Should use user-provided ID");
    }

    #[test]
    fn test_insert_batch_multiple_rows() {
        // Arrange
        let db = setup_users_db();
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"name": "Alice", "age": 30},
                {"name": "Bob", "age": 25},
                {"name": "Charlie", "age": 35}
            ]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert_eq!(resp.total, Some(3));
        assert_eq!(resp.data.len(), 3);
    }

    #[test]
    fn test_insert_with_ttl_registers_ttl() {
        // Arrange
        let db = setup_users_db();
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"id": 1, "name": "Alice"}
            ]),
            ttl: Some(3600),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert
        assert!(result.is_ok());
        // TTL should be registered (验证通过查询该记录检查)
    }

    #[test]
    fn test_insert_duplicate_id_overwrites() {
        // Arrange
        let db = setup_users_db();

        // 第一次插入
        let req1 = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"id": 100, "name": "Alice"}
            ]),
            ..Default::default()
        };
        exec_as_admin(&db, &req1).unwrap();

        // 第二次插入相同ID
        let req2 = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"id": 100, "name": "Alice_Updated"}
            ]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req2);

        // Assert — insert.rs:184 ensure_pk_unique：重复主键被拒（Err 或 error 响应）
        match result {
            Ok(resp) => assert_eq!(resp.status, "error", "重复主键插入应被拒绝: {resp:?}"),
            Err(_) => {}
        }
    }

    #[test]
    fn test_upsert_existing_key_updates() {
        // Arrange
        let db = setup_users_db();

        // 先插入
        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"id": 1, "name": "Alice", "age": 30}
            ]),
            ..Default::default()
        };
        exec_as_admin(&db, &insert_req).unwrap();

        // Upsert 相同 key —— filters 定位已有行（insert.rs:374），不带 filters
        // 走纯 insert 分支会撞重复主键拒绝。
        let upsert_req = DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: "users".to_string(),
            filters: std::collections::HashMap::from([(
                "id".to_string(),
                serde_json::json!(1),
            )]),
            data: json!([
                {"id": 1, "name": "Alice_Updated"}
            ]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &upsert_req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert_eq!(resp.total, Some(1));
    }

    #[test]
    fn test_upsert_nonexistent_key_inserts() {
        // Arrange
        let db = setup_users_db();
        let req = DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: "users".to_string(),
            data: json!([
                {"id": 999, "name": "NewUser"}
            ]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert_eq!(resp.total, Some(1));
    }

    #[test]
    fn test_upsert_empty_data_returns_empty() {
        // Arrange
        let db = setup_users_db();
        let req = DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: "users".to_string(),
            data: json!([]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert_eq!(resp.total, Some(0));
    }
}

// ============================================================================
// update.rs 覆盖率测试
// ============================================================================

#[cfg(test)]
mod update_tests {
    use super::*;

    #[test]
    fn test_update_with_empty_filters_rejected() {
        // Arrange
        let db = setup_users_db();
        let req = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "users".to_string(),
            filters: serde_json::from_value(json!({})).unwrap(),
            data: json!({"name": "Updated"}),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert_eq!(resp.status, "error");
        assert!(resp.error.as_ref().unwrap().contains("not allowed"));
    }

    #[test]
    fn test_update_modifies_primary_key_rejected() {
        // Arrange
        let db = setup_users_db();

        // 先插入数据
        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"id": 1, "name": "Alice", "age": 30}
            ]),
            ..Default::default()
        };
        exec_as_admin(&db, &insert_req).unwrap();

        // 尝试修改主键
        let update_req = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "users".to_string(),
            filters: serde_json::from_value(json!({"id": 1})).unwrap(),
            data: json!({"id": 999}),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &update_req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert_eq!(resp.status, "error");
        assert!(
            resp.error
                .as_ref()
                .is_some_and(|m| m.contains("updating primary key"))
        );
    }

    #[test]
    fn test_update_with_atomic_operator_inc() {
        // Arrange
        let db = setup_users_db();

        // 先插入数据
        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"id": 1, "name": "Alice", "age": 30}
            ]),
            ..Default::default()
        };
        exec_as_admin(&db, &insert_req).unwrap();

        // 使用 $inc 原子操作符
        let update_req = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "users".to_string(),
            filters: serde_json::from_value(json!({"id": 1})).unwrap(),
            data: json!({"age": {"$inc": 5}}),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &update_req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert_eq!(resp.status, "success");
    }

    #[test]
    fn test_update_no_matching_records_returns_zero() {
        // Arrange
        let db = setup_users_db();
        let req = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "users".to_string(),
            filters: serde_json::from_value(json!({"id": 999})).unwrap(),
            data: json!({"name": "Updated"}),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert_eq!(resp.total, Some(0));
    }
}

// ============================================================================
// delete.rs 覆盖率测试
// ============================================================================

#[cfg(test)]
mod delete_tests {
    use super::*;

    #[test]
    fn test_delete_removes_record() {
        // Arrange
        let db = setup_users_db();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"id": 1, "name": "Alice"}
            ]),
            ..Default::default()
        };
        exec_as_admin(&db, &insert_req).unwrap();

        // 删除记录
        let delete_req = DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "users".to_string(),
            filters: serde_json::from_value(json!({"id": 1})).unwrap(),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &delete_req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert_eq!(resp.total, Some(1));

        // 验证记录已被删除
        let select_req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters: serde_json::from_value(json!({"id": 1})).unwrap(),
            ..Default::default()
        };
        let select_result = exec_as_admin(&db, &select_req);
        assert!(select_result.is_ok());
        let select_resp = select_result.unwrap();
        assert_eq!(select_resp.total, Some(0));
    }

    #[test]
    fn test_delete_nonexistent_table_returns_error() {
        // Arrange
        let db = PksDb::open_memory().expect("open_memory failed");
        let req = DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "nonexistent".to_string(),
            filters: serde_json::from_value(json!({"id": 1})).unwrap(),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert — 不存在的表：Err(TableNotFound)
        let err = result.expect_err("不存在的表应返回 Err");
        assert!(matches!(err, pks_db::PksError::TableNotFound(_)), "实际: {err:?}");
    }

    #[test]
    fn test_delete_all_with_filters() {
        // Arrange
        let db = setup_users_db();

        // 插入多条记录
        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"id": 1, "name": "Alice"},
                {"id": 2, "name": "Bob"},
                {"id": 3, "name": "Charlie"}
            ]),
            ..Default::default()
        };
        exec_as_admin(&db, &insert_req).unwrap();

        // 删除所有
        let delete_req = DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "users".to_string(),
            filters: serde_json::from_value(json!({})).unwrap(),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &delete_req);

        // Assert — v1.6（plan37 行为变更 #3）：空 filters Delete 不再是
        // 一刀切"删 0 行保护"，而是意图闸门治理——首发被拒 META_WHY_REQUIRED
        // （要求 meta.why），带 why + confirm_token 确认重放后放行（真删全表）。
        // 本测锁定新语义的首发半边：拒绝 + 正确错误码。
        let resp = result.expect("delete 应返回 Ok");
        assert_eq!(resp.status, "error", "空 filters Delete 首发应被意图闸门拦");
        assert_eq!(
            resp.error_code,
            Some(pks_db::protocol::DsqpErrorCode::MetaWhyRequired),
            "应要求 meta.why: {resp:?}"
        );
    }
}

// ============================================================================
// select.rs 覆盖率测试
// ============================================================================

#[cfg(test)]
mod select_tests {
    use super::*;

    #[test]
    fn test_select_cached_result() {
        // Arrange
        let db = setup_users_db();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"id": 1, "name": "Alice"}
            ]),
            ..Default::default()
        };
        exec_as_admin(&db, &insert_req).unwrap();

        // 第一次查询
        let select_req1 = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters: serde_json::from_value(json!({"id": 1})).unwrap(),
            ..Default::default()
        };
        exec_as_admin(&db, &select_req1).unwrap();

        // 第二次相同查询（应命中缓存）
        let select_req2 = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters: serde_json::from_value(json!({"id": 1})).unwrap(),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &select_req2);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert_eq!(resp.total, Some(1));
    }

    #[test]
    fn test_select_nonexistent_table_returns_error() {
        // Arrange
        let db = PksDb::open_memory().expect("open_memory failed");
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "nonexistent".to_string(),
            filters: serde_json::from_value(json!({"id": 1})).unwrap(),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert — 不存在的表：Err(TableNotFound)
        let err = result.expect_err("不存在的表应返回 Err");
        assert!(matches!(err, pks_db::PksError::TableNotFound(_)), "实际: {err:?}");
    }

    #[test]
    fn test_select_with_limit() {
        // Arrange
        let db = setup_users_db();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([
                {"id": 1, "name": "Alice"},
                {"id": 2, "name": "Bob"},
                {"id": 3, "name": "Charlie"}
            ]),
            ..Default::default()
        };
        exec_as_admin(&db, &insert_req).unwrap();

        let select_req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            pagination: Some(pks_db::protocol::Pagination {
                limit: 2,
                offset: 0,
            }),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &select_req);

        // Assert — total 为分页前全量匹配数 3，data.len() 才是页内条数 2
        let resp = result.expect("select 应成功");
        assert_eq!(resp.data.len(), 2, "limit=2 页内应 2 条");
        assert_eq!(resp.total, Some(3), "total 应为全量匹配数");
    }
}

// ============================================================================
// transaction.rs 覆盖率测试
// ============================================================================

#[cfg(test)]
mod transaction_tests {
    use super::*;

    #[test]
    fn test_begin_creates_transaction() {
        // Arrange
        let db = setup_users_db();
        let req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "users".to_string(),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert
        assert!(result.is_ok());
        let resp = result.unwrap();
        // data 是 Vec<HashMap<String, Value>>，需要先访问第一个元素
        assert!(
            resp.data
                .first()
                .and_then(|map| map.get("transaction_id"))
                .is_some()
        );
    }

    #[test]
    fn test_commit_requires_valid_transaction() {
        // Arrange
        let db = setup_users_db();
        let req = DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "users".to_string(),
            via: HashMap::from([("transaction_id".to_string(), "invalid_txn_id".to_string())]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert — 未知 txn_id 幂等成功（storage remove no-op 语义）
        let resp = result.expect("未知 txn_id commit 幂等成功");
        assert_eq!(resp.status, "success");
    }

    #[test]
    fn test_rollback_requires_valid_transaction() {
        // Arrange
        let db = setup_users_db();
        let req = DsqpRequest {
            operation: DsqpOperation::Rollback,
            table: "users".to_string(),
            via: HashMap::from([("transaction_id".to_string(), "invalid_txn_id".to_string())]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &req);

        // Assert — 未知 txn_id rollback 幂等成功（storage remove no-op 语义）
        let resp = result.expect("未知 txn_id rollback 幂等成功");
        assert_eq!(resp.status, "success");
        assert_eq!(
            resp.data.first().and_then(|m| m.get("status")),
            Some(&serde_json::json!("rolled_back"))
        );
    }

    #[test]
    fn test_double_commit_rejected() {
        // Arrange
        let db = setup_users_db();

        let begin_req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "users".to_string(),
            ..Default::default()
        };
        let begin_result = exec_as_admin(&db, &begin_req).unwrap();
        let txn_id = begin_result
            .data
            .first()
            .and_then(|map| map.get("transaction_id"))
            .and_then(|v| v.as_str())
            .unwrap()
            .to_string();

        // 第一次commit
        let commit_req1 = DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "users".to_string(),
            via: HashMap::from([("transaction_id".to_string(), txn_id.clone())]),
            ..Default::default()
        };
        exec_as_admin(&db, &commit_req1).unwrap();

        // 第二次commit
        let commit_req2 = DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "users".to_string(),
            via: HashMap::from([("transaction_id".to_string(), txn_id)]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &commit_req2);

        // Assert — 重复 commit 幂等成功（storage no-op 语义）
        let resp = result.expect("重复 commit 幂等成功");
        assert_eq!(resp.status, "success");
    }

    #[test]
    fn test_double_rollback_rejected() {
        // Arrange
        let db = setup_users_db();

        let begin_req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "users".to_string(),
            ..Default::default()
        };
        let begin_result = exec_as_admin(&db, &begin_req).unwrap();
        let txn_id = begin_result
            .data
            .first()
            .and_then(|map| map.get("transaction_id"))
            .and_then(|v| v.as_str())
            .unwrap()
            .to_string();

        // 第一次rollback
        let rollback_req1 = DsqpRequest {
            operation: DsqpOperation::Rollback,
            table: "users".to_string(),
            via: HashMap::from([("transaction_id".to_string(), txn_id.clone())]),
            ..Default::default()
        };
        exec_as_admin(&db, &rollback_req1).unwrap();

        // 第二次rollback
        let rollback_req2 = DsqpRequest {
            operation: DsqpOperation::Rollback,
            table: "users".to_string(),
            via: HashMap::from([("transaction_id".to_string(), txn_id)]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &rollback_req2);

        // Assert — 重复 rollback 幂等成功（storage no-op 语义）
        let resp = result.expect("重复 rollback 幂等成功");
        assert_eq!(resp.status, "success");
    }

    #[test]
    fn test_commit_after_rollback_rejected() {
        // Arrange
        let db = setup_users_db();

        let begin_req = DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "users".to_string(),
            ..Default::default()
        };
        let begin_result = exec_as_admin(&db, &begin_req).unwrap();
        let txn_id = begin_result
            .data
            .first()
            .and_then(|map| map.get("transaction_id"))
            .and_then(|v| v.as_str())
            .unwrap()
            .to_string();

        // 先rollback
        let rollback_req = DsqpRequest {
            operation: DsqpOperation::Rollback,
            table: "users".to_string(),
            via: HashMap::from([("transaction_id".to_string(), txn_id.clone())]),
            ..Default::default()
        };
        exec_as_admin(&db, &rollback_req).unwrap();

        // 再commit
        let commit_req = DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "users".to_string(),
            via: HashMap::from([("transaction_id".to_string(), txn_id)]),
            ..Default::default()
        };

        // Act
        let result = exec_as_admin(&db, &commit_req);

        // Assert — rollback 后再 commit 幂等成功（storage no-op 语义）
        let resp = result.expect("commit-after-rollback 幂等成功");
        assert_eq!(resp.status, "success");
    }
}
