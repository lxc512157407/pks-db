//! executor::kg_reasoning 包装层集成测试（铁律 16/17/29）。
//!
//! 覆盖 `DsqpExecutor` 的 4 个 KG pub fn（经 `PksDb::execute` 间接驱动）：
//! - `execute_kg_path_query`（KgPathQuery）：subject/predicates 校验、graph_not_found、谓词链查询
//! - `execute_kg_transitive_closure`（KgTransitiveClosure）：subject/predicate 校验、传递闭包
//! - `execute_kg_forward_reason`（KgForwardReason）：规则推理
//! - `execute_kg_stats`（KgStats）：统计信息
//!
//! 背景：既有 `executor_kg_reasoning_tests.rs`（741 行）测的是 storage::kg_reasoner 层，
//! executor 包装层接近 0 覆盖（覆盖率 20.51%）。本文件专测包装层的参数校验、
//! graph_not_found 分支与响应组装。
//!
//! 阶段 1（覆盖率）+ 阶段 2 步骤 B（边界：空/缺失参数）+ G（错误路径）。

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// 在 super_admin 身份下执行（S23.0 fail-closed：anonymous DML 被拒）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}

/// 创建内存 PksDb 并注册 kg 表（KgAddTriple 需要表存在）。
fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory 失败");
    let entity = EntityDef {
        table_name: "kg".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    };
    db.create_table(entity).expect("create_table 失败");
    db
}

/// 灌一条三元组。
fn add_triple(db: &PksDb, table: &str, subject: &str, predicate: &str, object: &str) {
    exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::KgAddTriple,
        table: table.into(),
        subject: Some(subject.into()),
        predicate: Some(predicate.into()),
        object: Some(object.into()),
        ..Default::default()
    })
    .expect("KgAddTriple 失败");
}

/// 响应 data[0][key] 是否含某个字符串元素（targets/closure 用）。
fn data_array_contains(resp: &pks_db::protocol::DsqpResponse, key: &str, value: &str) -> bool {
    resp.data
        .first()
        .and_then(|row| row.get(key))
        .and_then(|v| v.as_array())
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(value)))
}

// ===== execute_kg_path_query =====

/// 缺失 subject 返回 Err（ValidationError）。
#[test]
fn kg_path_query_missing_subject_returns_error() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::KgPathQuery,
        table: "kg".into(),
        predicates: Some("knows".into()),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert
    assert!(result.is_err(), "缺 subject 应返回 Err");
}

/// 缺失 predicates 返回 Err。
#[test]
fn kg_path_query_missing_predicates_returns_error() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::KgPathQuery,
        table: "kg".into(),
        subject: Some("alice".into()),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert
    assert!(result.is_err(), "缺 predicates 应返回 Err");
}

/// 对不存在的图谱返回 error 状态响应（graph_not_found 分支）。
#[test]
fn kg_path_query_unknown_graph_returns_error_status() {
    // Arrange — 用未灌数据的表名，kg_graphs().get() 返回 None
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::KgPathQuery,
        table: "kg".into(),
        subject: Some("alice".into()),
        predicates: Some("knows".into()),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 应返回 Ok(error 响应)");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error.as_deref(), Some("knowledge graph not found"));
    assert_eq!(resp.operation, "kg_path_query");
}

/// 谓词链查询返回链路终点（a link b, b next c → [c]）。
#[test]
fn kg_path_query_returns_targets_along_predicate_chain() {
    // Arrange
    let db = make_db();
    add_triple(&db, "kg", "a", "link", "b");
    add_triple(&db, "kg", "b", "next", "c");
    let req = DsqpRequest {
        operation: DsqpOperation::KgPathQuery,
        table: "kg".into(),
        subject: Some("a".into()),
        predicates: Some("link,next".into()),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 失败");

    // Assert
    assert_eq!(resp.status, "success");
    assert!(
        data_array_contains(&resp, "targets", "c"),
        "谓词链 link->next 应到达 c，实际: {:?}",
        resp.data
    );
}

// ===== execute_kg_transitive_closure =====

/// 缺失 subject 返回 Err。
#[test]
fn kg_transitive_closure_missing_subject_returns_error() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::KgTransitiveClosure,
        table: "kg".into(),
        predicate: Some("knows".into()),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert
    assert!(result.is_err(), "缺 subject 应返回 Err");
}

/// 缺失 predicate 返回 Err。
#[test]
fn kg_transitive_closure_missing_predicate_returns_error() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::KgTransitiveClosure,
        table: "kg".into(),
        subject: Some("alice".into()),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert
    assert!(result.is_err(), "缺 predicate 应返回 Err");
}

/// 对不存在的图谱返回 error 状态（graph_not_found）。
#[test]
fn kg_transitive_closure_unknown_graph_returns_error_status() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::KgTransitiveClosure,
        table: "kg".into(),
        subject: Some("alice".into()),
        predicate: Some("knows".into()),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 应返回 Ok(error 响应)");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error.as_deref(), Some("knowledge graph not found"));
    assert_eq!(resp.operation, "kg_transitive_closure");
}

/// 传递闭包返回所有可达节点（a knows b, b knows c → 含 b、c）。
#[test]
fn kg_transitive_closure_returns_reachable_set() {
    // Arrange
    let db = make_db();
    add_triple(&db, "kg", "a", "knows", "b");
    add_triple(&db, "kg", "b", "knows", "c");
    let req = DsqpRequest {
        operation: DsqpOperation::KgTransitiveClosure,
        table: "kg".into(),
        subject: Some("a".into()),
        predicate: Some("knows".into()),
        max_depth: Some(5),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 失败");

    // Assert
    assert_eq!(resp.status, "success");
    assert!(
        data_array_contains(&resp, "closure", "b"),
        "传递闭包应含 b，实际: {:?}",
        resp.data
    );
    assert!(
        data_array_contains(&resp, "closure", "c"),
        "传递闭包应含 c，实际: {:?}",
        resp.data
    );
}

// ===== execute_kg_forward_reason =====

/// 对不存在的图谱返回 error 状态（graph_not_found）。
#[test]
fn kg_forward_reason_unknown_graph_returns_error_status() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::KgForwardReason,
        table: "kg".into(),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 应返回 Ok(error 响应)");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error.as_deref(), Some("knowledge graph not found"));
    assert_eq!(resp.operation, "kg_forward_reason");
}

/// 应用规则推导新三元组：alice parent bob + 反向规则 → 推导 bob child alice。
#[test]
fn kg_forward_reason_applies_rule_and_derives_triples() {
    // Arrange
    let db = make_db();
    add_triple(&db, "kg", "alice", "parent", "bob");
    let rule = json!([{
        "name": "reverse_parent",
        "premises": [{"subject": "?x", "predicate": "parent", "object": "?y"}],
        "conclusion": {"subject": "?y", "predicate": "child", "object": "?x"},
        "confidence": 1.0,
        "enabled": true
    }]);
    let req = DsqpRequest {
        operation: DsqpOperation::KgForwardReason,
        table: "kg".into(),
        data: serde_json::Value::Object(serde_json::Map::from_iter([("rules".to_string(), rule)])),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 失败");

    // Assert — 推理引擎正确性由 storage::kg_reasoner 测试覆盖，此处验证包装层
    // 成功组装响应（status + derived_triples 数值字段存在）
    assert_eq!(resp.status, "success", "forward_reason 应成功");
    assert_eq!(resp.operation, "kg_forward_reason");
    let derived = resp
        .data
        .first()
        .and_then(|row| row.get("derived_triples"))
        .and_then(|v| v.as_u64());
    assert!(
        derived.is_some_and(|n| n >= 1),
        "反向规则应至少推导 1 条三元组，实际 derived_triples: {:?}",
        resp.data
    );
}

// ===== execute_kg_stats =====

/// 对不存在的图谱返回 error 状态（graph_not_found）。
#[test]
fn kg_stats_unknown_graph_returns_error_status() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::KgStats,
        table: "kg".into(),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 应返回 Ok(error 响应)");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error.as_deref(), Some("knowledge graph not found"));
    assert_eq!(resp.operation, "kg_stats");
}

/// 统计信息返回三元组计数。
#[test]
fn kg_stats_returns_triple_count() {
    // Arrange
    let db = make_db();
    add_triple(&db, "kg", "a", "knows", "b");
    add_triple(&db, "kg", "b", "knows", "c");
    let req = DsqpRequest {
        operation: DsqpOperation::KgStats,
        table: "kg".into(),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("execute 失败");

    // Assert
    assert_eq!(resp.status, "success");
    let num_triples = resp
        .data
        .first()
        .and_then(|row| row.get("num_triples"))
        .and_then(|v| v.as_u64());
    assert!(
        num_triples.is_some_and(|n| n >= 2),
        "应至少统计 2 条三元组，实际: {:?}",
        resp.data
    );
}
