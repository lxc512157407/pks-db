//! executor::kg_reasoning 覆盖率驱动集成测试
//!
//! 覆盖 execute_kg_path_query / execute_kg_transitive_closure /
//! execute_kg_forward_reason / execute_kg_stats（通过 PksDb::execute 间接驱动）：
//! - 路径查询（多跳谓词链）+ 缺失参数错误 + 图谱不存在
//! - 传递闭包（递归推理）+ 缺失参数错误 + 图谱不存在
//! - 前向推理（无规则时 derived=0）+ 图谱不存在
//! - 统计信息查询 + 图谱不存在
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 通过 public API 间接测试）。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;

/// 创建内存 PksDb 并注册 kg 表。
fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory 失败");
    let entity = EntityDef {
        table_name: "kg".to_string(),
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

/// 添加三元组辅助。
fn add_triple(db: &PksDb, subject: &str, predicate: &str, object: &str) {
    let req = DsqpRequest {
        operation: DsqpOperation::KgAddTriple,
        table: "kg".into(),
        subject: Some(subject.into()),
        predicate: Some(predicate.into()),
        object: Some(object.into()),
        ..Default::default()
    };
    db.execute(&req).expect("添加三元组失败");
}

// ─── execute_kg_path_query ───

/// 路径查询成功返回目标列表。
#[test]
fn kg_path_query_returns_targets() {
    // Arrange — alice -knows-> bob -knows-> carol
    let db = make_db();
    add_triple(&db, "alice", "knows", "bob");
    add_triple(&db, "bob", "knows", "carol");

    // Act — 查询 alice 通过 knows->knows 到达的目标
    let req = DsqpRequest {
        operation: DsqpOperation::KgPathQuery,
        table: "kg".into(),
        subject: Some("alice".into()),
        predicates: Some("knows,knows".into()),
        ..Default::default()
    };
    let resp = db.execute(&req).expect("路径查询失败");

    // Assert
    assert_eq!(resp.status, "success");
    let targets = resp.data[0]
        .get("targets")
        .and_then(|v| v.as_array())
        .expect("应包含 targets");
    assert!(
        targets.iter().any(|t| t.as_str() == Some("carol")),
        "应通过两跳到达 carol: {targets:?}"
    );
}

/// 路径查询缺失 subject 返回错误。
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
    let result = db.execute(&req);

    // Assert
    assert!(result.is_err(), "缺失 subject 应返回 Err");
}

/// 路径查询缺失 predicates 返回错误。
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
    let result = db.execute(&req);

    // Assert
    assert!(result.is_err(), "缺失 predicates 应返回 Err");
}

/// 路径查询图谱不存在返回 error。
#[test]
fn kg_path_query_nonexistent_graph_returns_error() {
    // Arrange — 建表但不添加三元组
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::KgPathQuery,
        table: "kg".into(),
        subject: Some("alice".into()),
        predicates: Some("knows".into()),
        ..Default::default()
    };

    // Act
    let resp = db.execute(&req).expect("应返回 Ok(error_response)");

    // Assert — 图谱不存在（未通过 add_triple 触发 get_or_create）
    assert_eq!(resp.status, "error", "图谱不存在应 status=error");
}

// ─── execute_kg_transitive_closure ───

/// 传递闭包查询成功。
#[test]
fn kg_transitive_closure_returns_reachable() {
    // Arrange — alice -knows-> bob -knows-> carol
    let db = make_db();
    add_triple(&db, "alice", "knows", "bob");
    add_triple(&db, "bob", "knows", "carol");

    // Act
    let req = DsqpRequest {
        operation: DsqpOperation::KgTransitiveClosure,
        table: "kg".into(),
        subject: Some("alice".into()),
        predicate: Some("knows".into()),
        ..Default::default()
    };
    let resp = db.execute(&req).expect("传递闭包查询失败");

    // Assert
    assert_eq!(resp.status, "success");
    let closure = resp.data[0]
        .get("closure")
        .and_then(|v| v.as_array())
        .expect("应包含 closure");
    assert!(
        closure.iter().any(|t| t.as_str() == Some("carol")),
        "传递闭包应包含 carol: {closure:?}"
    );
}

/// 传递闭包缺失 subject 返回错误。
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
    let result = db.execute(&req);

    // Assert
    assert!(result.is_err(), "缺失 subject 应返回 Err");
}

/// 传递闭包缺失 predicate 返回错误。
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
    let result = db.execute(&req);

    // Assert
    assert!(result.is_err(), "缺失 predicate 应返回 Err");
}

/// 传递闭包使用自定义 max_depth。
#[test]
fn kg_transitive_closure_custom_max_depth() {
    // Arrange
    let db = make_db();
    add_triple(&db, "alice", "knows", "bob");

    // Act — max_depth=1
    let req = DsqpRequest {
        operation: DsqpOperation::KgTransitiveClosure,
        table: "kg".into(),
        subject: Some("alice".into()),
        predicate: Some("knows".into()),
        max_depth: Some(1),
        ..Default::default()
    };
    let resp = db.execute(&req).expect("查询失败");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(
        resp.data[0].get("max_depth").and_then(|v| v.as_u64()),
        Some(1),
        "max_depth 应透传"
    );
}

// ─── execute_kg_forward_reason ───

/// 前向推理无规则时 derived=0。
#[test]
fn kg_forward_reason_no_rules_derived_zero() {
    // Arrange
    let db = make_db();
    add_triple(&db, "alice", "knows", "bob");

    // Act
    let req = DsqpRequest {
        operation: DsqpOperation::KgForwardReason,
        table: "kg".into(),
        ..Default::default()
    };
    let resp = db.execute(&req).expect("前向推理失败");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(
        resp.data[0].get("derived_triples").and_then(|v| v.as_u64()),
        Some(0),
        "无规则时应 derived=0"
    );
}

/// 前向推理图谱不存在返回 error。
#[test]
fn kg_forward_reason_nonexistent_graph_returns_error() {
    // Arrange — 建表但不添加三元组
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::KgForwardReason,
        table: "kg".into(),
        ..Default::default()
    };

    // Act
    let resp = db.execute(&req).expect("应返回 Ok(error_response)");

    // Assert
    assert_eq!(resp.status, "error", "图谱不存在应 status=error");
}

// ─── execute_kg_stats ───

/// 统计信息查询成功。
#[test]
fn kg_stats_returns_counts() {
    // Arrange
    let db = make_db();
    add_triple(&db, "alice", "knows", "bob");
    add_triple(&db, "carol", "knows", "dave");

    // Act
    let req = DsqpRequest {
        operation: DsqpOperation::KgStats,
        table: "kg".into(),
        ..Default::default()
    };
    let resp = db.execute(&req).expect("统计查询失败");

    // Assert
    assert_eq!(resp.status, "success");
    let num_triples = resp.data[0]
        .get("num_triples")
        .and_then(|v| v.as_u64())
        .expect("应包含 num_triples");
    assert!(num_triples >= 2, "应至少有 2 条三元组: {num_triples}");
}

/// 统计信息图谱不存在返回 error。
#[test]
fn kg_stats_nonexistent_graph_returns_error() {
    // Arrange — 建表但不添加三元组
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::KgStats,
        table: "kg".into(),
        ..Default::default()
    };

    // Act
    let resp = db.execute(&req).expect("应返回 Ok(error_response)");

    // Assert
    assert_eq!(resp.status, "error", "图谱不存在应 status=error");
}
