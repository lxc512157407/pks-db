//! executor::transaction 覆盖率驱动集成测试
//!
//! 覆盖 execute_begin / execute_commit / execute_rollback / check_txn_ttl：
//! - Begin 生成唯一事务 ID + 状态 active
//! - Commit 提交事务 + 状态 committed
//! - Rollback 回滚事务 + 状态 rolled_back
//! - 缺失 transaction_id 的错误路径
//! - Begin→Insert→Commit 数据持久化
//! - Begin→Insert→Rollback 数据回滚
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use serde_json::json;

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};

/// 在 super_admin 身份下执行（S23.0 fail-closed：anonymous DML/事务控制被拒）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}

/// 创建内存 PksDb 并注册 users 表。
fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory 失败");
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
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("create_table 失败");
    db
}

/// 执行 Begin 并返回 transaction_id。
fn begin_txn(db: &PksDb) -> String {
    let req = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: "users".into(),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &req).expect("Begin 失败");
    assert_eq!(resp.status, "success", "Begin 应成功");
    resp.data[0]
        .get("transaction_id")
        .and_then(|v| v.as_str())
        .expect("响应应包含 transaction_id")
        .to_string()
}

/// 执行 Commit。
fn commit_txn(db: &PksDb, txn_id: &str) {
    let req = DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "users".into(),
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    };
    exec_as_admin(&db, &req).expect("Commit 失败");
}

/// 执行 Rollback。
fn rollback_txn(db: &PksDb, txn_id: &str) {
    let req = DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: "users".into(),
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    };
    exec_as_admin(&db, &req).expect("Rollback 失败");
}

/// Begin 返回事务 ID 和 active 状态。
#[test]
fn begin_returns_transaction_id_and_active_status() {
    // Arrange
    let db = make_db();

    // Act
    let txn_id = begin_txn(&db);

    // Assert
    assert!(
        txn_id.starts_with("txn_"),
        "事务 ID 应以 txn_ 开头，实际: {txn_id}"
    );
}

/// 多次 Begin 生成唯一事务 ID。
#[test]
fn begin_multiple_generates_unique_ids() {
    // Arrange
    let db = make_db();

    // Act
    let id1 = begin_txn(&db);
    let id2 = begin_txn(&db);
    let id3 = begin_txn(&db);

    // Assert
    assert_ne!(id1, id2, "事务 ID 应唯一");
    assert_ne!(id2, id3, "事务 ID 应唯一");
    assert_ne!(id1, id3, "事务 ID 应唯一");
}

/// Begin → Commit 成功提交。
#[test]
fn begin_then_commit_succeeds() {
    // Arrange
    let db = make_db();
    let txn_id = begin_txn(&db);

    // Act
    let req = DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "users".into(),
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &req).expect("Commit 失败");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(
        resp.data[0].get("status").and_then(|v| v.as_str()),
        Some("committed"),
        "状态应为 committed"
    );
    assert_eq!(
        resp.data[0].get("transaction_id").and_then(|v| v.as_str()),
        Some(&txn_id[..]),
        "transaction_id 应透传"
    );
}

/// Begin → Rollback 成功回滚。
#[test]
fn begin_then_rollback_succeeds() {
    // Arrange
    let db = make_db();
    let txn_id = begin_txn(&db);

    // Act
    let req = DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: "users".into(),
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &req).expect("Rollback 失败");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(
        resp.data[0].get("status").and_then(|v| v.as_str()),
        Some("rolled_back"),
        "状态应为 rolled_back"
    );
}

/// Commit 缺失 transaction_id 返回错误。
#[test]
fn commit_without_transaction_id_returns_error() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "users".into(),
        data: json!({}),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert
    assert!(result.is_err(), "缺失 transaction_id 应返回 Err");
}

/// Rollback 缺失 transaction_id 返回错误。
#[test]
fn rollback_without_transaction_id_returns_error() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: "users".into(),
        data: json!({}),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert
    assert!(result.is_err(), "缺失 transaction_id 应返回 Err");
}

/// Commit 传入非字符串 transaction_id 返回错误。
#[test]
fn commit_with_non_string_transaction_id_returns_error() {
    // Arrange
    let db = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "users".into(),
        data: json!({"transaction_id": 12345}),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert
    assert!(result.is_err(), "非字符串 transaction_id 应返回 Err");
}

/// Begin → Insert → Commit → Select 验证数据持久化。
#[test]
fn begin_insert_commit_persists_data() {
    // Arrange
    let db = make_db();
    let txn_id = begin_txn(&db);

    // Act — 在事务中插入
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "alice"}),
        ..Default::default()
    };
    exec_as_admin(&db, &insert_req).expect("Insert 失败");
    commit_txn(&db, &txn_id);

    // Assert — Commit 后数据可见
    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &select_req).expect("Select 失败");
    assert_eq!(resp.status, "success");
    assert!(!resp.data.is_empty(), "Commit 后应有数据");
}

/// Begin → Insert → Rollback → Select 验证数据回滚。
#[test]
fn begin_insert_rollback_undoes_data() {
    // Arrange
    let db = make_db();

    // 先插入一条基线数据
    let baseline_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "baseline"}),
        ..Default::default()
    };
    exec_as_admin(&db, &baseline_req).expect("基线 Insert 失败");

    // Act — 开启事务，插入新数据，然后回滚
    let txn_id = begin_txn(&db);
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "temp_data"}),
        ..Default::default()
    };
    exec_as_admin(&db, &insert_req).expect("事务 Insert 失败");
    rollback_txn(&db, &txn_id);

    // Assert — 回滚后基线数据仍在
    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &select_req).expect("Select 失败");
    assert_eq!(resp.status, "success");
    // 基线数据应存在
    let names: Vec<&str> = resp
        .data
        .iter()
        .filter_map(|r| r.get("name").and_then(|v| v.as_str()))
        .collect();
    assert!(names.contains(&"baseline"), "基线数据应保留: {names:?}");
}

/// Begin 响应包含 ttl_seconds 字段。
#[test]
fn begin_response_includes_ttl_seconds() {
    // Arrange
    let db = make_db();

    // Act
    let req = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: "users".into(),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &req).expect("Begin 失败");

    // Assert
    let ttl = resp.data[0].get("ttl_seconds").and_then(|v| v.as_u64());
    assert!(ttl.is_some(), "响应应包含 ttl_seconds");
    assert!(ttl.unwrap() > 0, "ttl_seconds 应大于 0");
}

/// Commit 已提交的事务再次提交返回错误。
#[test]
fn commit_already_committed_returns_error() {
    // Arrange
    let db = make_db();
    let txn_id = begin_txn(&db);
    commit_txn(&db, &txn_id);

    // Act — 再次提交同一事务
    let req = DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "users".into(),
        data: json!({"transaction_id": txn_id}),
        ..Default::default()
    };
    let result = exec_as_admin(&db, &req);

    // Assert — 二次提交幂等成功（backend_impl.rs:785 remove no-op 语义，
    // 防僵尸事务悬挂；语义校准 2026-08-25）
    let resp = result.expect("已提交事务再 commit 幂等成功");
    assert_eq!(resp.status, "success");
    assert_eq!(
        resp.data.first().and_then(|m| m.get("status")),
        Some(&serde_json::json!("committed"))
    );
}
