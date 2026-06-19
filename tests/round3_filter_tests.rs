/// 第3轮：过滤条件测试
use pks_db::entity::{clear_entities, EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::json;
use std::collections::HashMap;

static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn setup_db() -> (PksDb, parking_lot::MutexGuard<'static, ()>) {
    let guard = TEST_LOCK.lock();
    clear_entities();
    let db = PksDb::open_memory().expect("open_memory failed");
    let entity = EntityDef {
        table_name: "users".into(),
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
        ],
        ..Default::default()
    };
    db.create_table(entity).unwrap();
    (db, guard)
}

fn insert_users(db: &PksDb) {
    for i in 1..=20 {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": format!("User{}", i), "age": 18 + i, "score": i as f64 * 5.0}),
            ..Default::default()
        };
        db.execute(&req).unwrap();
    }
}

#[test]
fn test_filter_gt() {
    let (db, _guard) = setup_db();
    insert_users(&db);
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gt": 30}));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };
    let resp = db.execute(&req).unwrap();
    assert_eq!(resp.status, "success");
}

#[test]
fn test_filter_lt() {
    let (db, _guard) = setup_db();
    insert_users(&db);
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$lt": 25}));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };
    let resp = db.execute(&req).unwrap();
    assert_eq!(resp.status, "success");
}

#[test]
fn test_filter_eq() {
    let (db, _guard) = setup_db();
    insert_users(&db);
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("User5"));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };
    let resp = db.execute(&req).unwrap();
    assert_eq!(resp.status, "success");
}

#[test]
fn test_filter_ne() {
    let (db, _guard) = setup_db();
    insert_users(&db);
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!({"$ne": "User1"}));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };
    let resp = db.execute(&req).unwrap();
    assert_eq!(resp.status, "success");
}

#[test]
fn test_filter_gte() {
    let (db, _guard) = setup_db();
    insert_users(&db);
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gte": 20}));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };
    let resp = db.execute(&req).unwrap();
    assert_eq!(resp.status, "success");
}

#[test]
fn test_filter_lte() {
    let (db, _guard) = setup_db();
    insert_users(&db);
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$lte": 25}));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };
    let resp = db.execute(&req).unwrap();
    assert_eq!(resp.status, "success");
}

#[test]
fn test_filter_in() {
    let (db, _guard) = setup_db();
    insert_users(&db);
    let mut filters = HashMap::new();
    filters.insert(
        "name".to_string(),
        json!({"$in": ["User1", "User5", "User10"]}),
    );
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };
    let resp = db.execute(&req).unwrap();
    assert_eq!(resp.status, "success");
}

#[test]
fn test_filter_combined() {
    let (db, _guard) = setup_db();
    insert_users(&db);
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gte": 20, "$lte": 30}));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };
    let resp = db.execute(&req).unwrap();
    assert_eq!(resp.status, "success");
}
