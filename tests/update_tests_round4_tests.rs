use pks_db::PksDb;
/// 第4轮：更新和删除高级测试
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, OrderBy, Pagination, SortDirection};
use serde_json::json;
use std::collections::HashMap;

/// DSQP 管道带权限闸门（anonymous 缺 Insert/Update/Delete 授权），本文件聚焦
/// 更新删除行为而非认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("update-r4-t")),
        None,
        || database.execute(req),
    )
}

static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn setup_db() -> (PksDb, parking_lot::MutexGuard<'static, ()>) {
    let guard = TEST_LOCK.lock();
    let db = PksDb::open_memory().expect("open_memory failed");
    let entity = EntityDef {
        table_name: "test".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "idx".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).unwrap();
    (db, guard)
}

fn insert_row(db: &PksDb, data: serde_json::Value) -> i64 {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".into(),
        data,
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    resp.data[0]["id"].as_i64().unwrap()
}

#[test]
fn test_update_set_field() {
    let (db, _guard) = setup_db();
    let id = insert_row(&db, json!({"name": "Alice", "age": 30}));
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(id));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "test".into(),
        filters,
        data: json!({"age": 31}),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.status, "success");
}

#[test]
fn test_update_inc_field() {
    let (db, _guard) = setup_db();
    let id = insert_row(&db, json!({"name": "Alice", "score": 100.0}));
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(id));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "test".into(),
        filters,
        data: json!({"$inc": {"score": 10}}),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.status, "success");
}

#[test]
fn test_delete_multiple() {
    let (db, _guard) = setup_db();
    for i in 0..5 {
        insert_row(&db, json!({"name": format!("User{}", i)}));
    }
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!({"$like": "User%"}));
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "test".into(),
        filters,
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.status, "success");
}

#[test]
fn test_upsert_update_existing() {
    let (db, _guard) = setup_db();
    insert_row(&db, json!({"name": "Alice", "age": 30}));
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("Alice"));
    let req = DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: "test".into(),
        filters,
        data: json!({"name": "Alice", "age": 31}),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.status, "success");
}

#[test]
fn test_select_with_limit() {
    let (db, _guard) = setup_db();
    for i in 0..100 {
        insert_row(&db, json!({"name": "item", "idx": i}));
    }
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".into(),
        pagination: Some(Pagination {
            limit: 10,
            offset: 0,
        }),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.status, "success");
}

#[test]
fn test_select_with_order() {
    let (db, _guard) = setup_db();
    for i in 0..10 {
        insert_row(&db, json!({"name": "item", "idx": 10 - i}));
    }
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".into(),
        order_by: vec![OrderBy {
            field: "idx".into(),
            direction: SortDirection::Asc,
        
            nulls_first: None,}],
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.status, "success");
}
