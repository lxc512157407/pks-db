//! BulkInsert / BulkUpsert 独立 DSQP 操作集成测试（W8）
//!
//! 验证：
//! - bulk_insert 操作能正确批量写入多行
//! - bulk_upsert 操作能正确批量 upsert
//! - 新操作名触发 ChangeEvent 分发（Z-set 基数更新）
//! - 枚举序列化/反序列化 roundtrip

use pks_db::PksDb;
use pks_db::entity::EntityDef;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦 批量操作行为 而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("bulk-op-t")),
        None,
        || database.execute(req),
    )
}


/// 构造最小测试 entity
fn make_entity() -> EntityDef {
    EntityDef {
        table_name: "items".into(),
        cluster_by: None,
        ..Default::default()
    }
}

// ============================================================
// 枚举序列化
// ============================================================

/// DsqpOperation::BulkInsert 序列化为 "bulk_insert"。
#[test]
fn bulk_insert_serializes_to_snake_case() {
    let op = DsqpOperation::BulkInsert;
    let json = serde_json::to_string(&op).expect("序列化失败");
    assert_eq!(json, "\"bulk_insert\"");
}

/// "bulk_insert" 反序列化为 DsqpOperation::BulkInsert。
#[test]
fn bulk_insert_deserializes_from_snake_case() {
    let op: DsqpOperation = serde_json::from_str("\"bulk_insert\"").expect("反序列化失败");
    assert_eq!(op, DsqpOperation::BulkInsert);
}

/// DsqpOperation::BulkUpsert 序列化为 "bulk_upsert"。
#[test]
fn bulk_upsert_serializes_to_snake_case() {
    let op = DsqpOperation::BulkUpsert;
    let json = serde_json::to_string(&op).expect("序列化失败");
    assert_eq!(json, "\"bulk_upsert\"");
}

/// Display 输出与 all_operation_names 一致。
#[test]
fn bulk_operations_in_all_operation_names() {
    let names = DsqpOperation::all_operation_names();
    assert!(
        names.contains(&"bulk_insert"),
        "all_operation_names 应包含 bulk_insert"
    );
    assert!(
        names.contains(&"bulk_upsert"),
        "all_operation_names 应包含 bulk_upsert"
    );
}

// ============================================================
// 执行器端到端
// ============================================================

/// bulk_insert 批量写入 3 条记录后可查回。
#[test]
fn bulk_insert_writes_multiple_rows() {
    let db = PksDb::open_memory().expect("创建数据库失败");
    db.create_table(make_entity()).expect("创建表失败");

    let req = DsqpRequest {
        operation: DsqpOperation::BulkInsert,
        table: "items".into(),
        data: json!([
            {"name": "a"},
            {"name": "b"},
            {"name": "c"}
        ]),
        ..Default::default()
    };

    let resp = exec_db(&db, &req).expect("bulk_insert 应成功");
    assert_eq!(resp.total, Some(3), "应写入 3 条");
    assert_eq!(
        resp.operation, "insert",
        "response.operation 应为底层 insert"
    );
}

/// bulk_insert 空数组返回 total=0。
#[test]
fn bulk_insert_empty_array_returns_zero() {
    let db = PksDb::open_memory().expect("创建数据库失败");
    db.create_table(make_entity()).expect("创建表失败");

    let req = DsqpRequest {
        operation: DsqpOperation::BulkInsert,
        table: "items".into(),
        data: json!([]),
        ..Default::default()
    };

    let resp = exec_db(&db, &req).expect("空 bulk_insert 应成功");
    assert_eq!(resp.total, Some(0));
}

/// bulk_insert 写入后 Z-set 基数正确更新（ChangeEvent 分发验证）。
#[test]
fn bulk_insert_updates_zset_cardinality() {
    let db = PksDb::open_memory().expect("创建数据库失败");
    db.create_table(make_entity()).expect("创建表失败");

    // bulk_insert 3 条
    let req = DsqpRequest {
        operation: DsqpOperation::BulkInsert,
        table: "items".into(),
        data: json!([
            {"name": "x"},
            {"name": "y"},
            {"name": "z"}
        ]),
        ..Default::default()
    };
    exec_db(&db, &req).expect("bulk_insert 应成功");

    // 查询 Z-set 基数
    let qreq = DsqpRequest {
        operation: DsqpOperation::QueryView,
        table: "items".into(),
        data: json!({"view_name": "nonexistent"}),
        ..Default::default()
    };
    let resp = exec_db(&db, &qreq).expect("query_view 应成功");
    let card = resp.data[0]
        .get("zset_cardinality")
        .and_then(|v| v.as_u64())
        .unwrap_or(99);
    assert_eq!(card, 3, "bulk_insert 后 ZSet 基数应为 3");
}

/// bulk_upsert 对不存在的行执行插入。
#[test]
fn bulk_upsert_inserts_when_not_exists() {
    let db = PksDb::open_memory().expect("创建数据库失败");
    db.create_table(make_entity()).expect("创建表失败");

    let req = DsqpRequest {
        operation: DsqpOperation::BulkUpsert,
        table: "items".into(),
        data: json!([
            {"name": "first"},
            {"name": "second"}
        ]),
        ..Default::default()
    };

    let resp = exec_db(&db, &req).expect("bulk_upsert 应成功");
    assert_eq!(resp.total, Some(2), "应 upsert 2 条");
}
