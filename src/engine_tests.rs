#![allow(clippy::await_holding_lock)]
/// PKS-DB 引擎核心测试
use super::*;
use crate::engine::PksDbBuilder;
use crate::entity::*;
use crate::protocol::*;
use serde_json::json;
use std::collections::HashMap;

#[path = "engine_admin_tests.rs"]
mod engine_admin_tests;
#[path = "engine_plan4_tests.rs"]
mod engine_plan4_tests;

/// 全局锁，序列化操作全局实体注册表的测试。
// STATIC_OK: 测试串行锁，防止多测试并行操作共享状态
static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 创建内存 PksDb 并注册测试表（users / orders），返回 (db, guard)。
fn setup_memory_db() -> (PksDb, parking_lot::MutexGuard<'static, ()>) {
    let guard = TEST_LOCK.lock();
    // Plan 4 P4.R1：ENTITY_GRAPH 已实例化到 PksDb，open_memory 自带空 entity_graph
    let db = PksDb::open_memory().expect("open_memory failed");
    db.create_table(user_entity())
        .expect("create users table failed");
    db.create_table(order_entity())
        .expect("create orders table failed");
    (db, guard)
}

fn user_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        fields: vec![
            field("id", FieldType::I64, true),
            field("name", FieldType::String, false),
            field("age", FieldType::I64, false),
        ],
        ..Default::default()
    }
}

fn order_entity() -> EntityDef {
    EntityDef {
        table_name: "orders".into(),
        fields: vec![
            field("id", FieldType::I64, true),
            field("user_id", FieldType::I64, false),
            field("product", FieldType::String, false),
            field("amount", FieldType::F64, false),
        ],
        ..Default::default()
    }
}

fn field(name: &str, field_type: FieldType, primary_key: bool) -> FieldDef {
    FieldDef {
        name: name.into(),
        field_type,
        primary_key,
        ..Default::default()
    }
}

#[test]
fn test_open_memory() {
    let guard = TEST_LOCK.lock();
    // Plan 4 P4.R1：实例隔离，open_memory 自带空 entity_graph
    let db = PksDb::open_memory().expect("open_memory should succeed");
    assert!(db.list_tables().is_empty());
    drop(guard);
}

#[test]
fn test_open_path() {
    let guard = TEST_LOCK.lock();
    // Plan 4 P4.R1：实例隔离，open_path 自带空 entity_graph
    // Windows 兼容性：Bitcask 在临时目录会遇到 os error 5，改用 target/pks-test-dirs
    let base = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("pks-test-dirs");
    std::fs::create_dir_all(&base).expect("创建基目录失败");
    let dir = base.join(format!(
        "test_open_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("创建测试目录失败");

    // 用 PAX 引擎避免 Windows Bitcask 权限问题（os error 5）
    let db = PksDbBuilder::persistent(&dir)
        .with_engine("pax")
        .build()
        .expect("open_path should succeed");
    let entity = EntityDef {
        table_name: "persist_test".into(),
        fields: vec![field("id", FieldType::I64, true)],
        ..Default::default()
    };
    db.create_table(entity).expect("create table failed");

    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "persist_test".into(),
        data: json!({"id": 1}),
        ..Default::default()
    };
    let res = db.execute(&insert_req).expect("insert failed");
    assert_eq!(res.operation, "insert");
    db.flush().expect("flush failed");

    let entries: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
    assert!(
        !entries.is_empty(),
        "persistent directory should contain data files"
    );
    drop(guard);
}

#[test]
fn test_create_table() {
    let guard = TEST_LOCK.lock();
    // Plan 4 P4.R1：实例隔离，open_memory 自带空 entity_graph
    let db = PksDb::open_memory().expect("open_memory failed");
    let entity = EntityDef {
        table_name: "products".into(),
        fields: vec![
            field("id", FieldType::I64, true),
            field("name", FieldType::String, false),
            field("price", FieldType::F64, false),
        ],
        ..Default::default()
    };
    db.create_table(entity)
        .expect("create_table should succeed");
    assert!(db.list_tables().contains(&"products".to_string()));
    drop(guard);
}

#[test]
fn test_execute_insert() {
    let (db, _guard) = setup_memory_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "Alice", "age": 30}),
        ..Default::default()
    };
    let res = db.execute(&req).expect("insert should succeed");
    assert_eq!(res.operation, "insert");
    assert!(res.error.is_none(), "no error expected on insert");
}

#[test]
fn test_execute_select() {
    let (db, _guard) = setup_memory_db();
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "Bob", "age": 25}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters: HashMap::from([("users".into(), json!({"name": "Bob"}))]),
        fields: HashMap::from([("users".into(), vec!["name".into(), "age".into()])]),
        ..Default::default()
    };
    let res = db.execute(&select).expect("select should succeed");
    assert_eq!(res.operation, "select");
    assert!(res.total.unwrap_or(0) >= 1, "should find at least 1 record");
}

#[test]
fn test_execute_update() {
    let (db, _guard) = setup_memory_db();
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "Charlie", "age": 20}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".into(),
        filters: HashMap::from([("users".into(), json!({"name": "Charlie"}))]),
        data: json!({"age": 21}),
        ..Default::default()
    };
    let res = db.execute(&update).expect("update should succeed");
    assert_eq!(res.operation, "update");
}

#[test]
fn test_execute_delete() {
    let (db, _guard) = setup_memory_db();
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "Dave", "age": 40}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    let delete = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "users".into(),
        filters: HashMap::from([("users".into(), json!({"name": "Dave"}))]),
        ..Default::default()
    };
    let res = db.execute(&delete).expect("delete should succeed");
    assert_eq!(res.operation, "delete");
    assert!(
        res.total.unwrap_or(0) >= 1,
        "should delete at least 1 record"
    );
}

#[tokio::test]
async fn test_execute_async() {
    let (db, _guard) = setup_memory_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "Eve", "age": 28}),
        ..Default::default()
    };
    let res = db
        .execute_async(req)
        .await
        .expect("execute_async should succeed");
    assert_eq!(res.operation, "insert");
    assert!(res.error.is_none());
}

#[tokio::test]
async fn test_execute_batch_async() {
    let (db, _guard) = setup_memory_db();
    let requests = vec![
        DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "User1", "age": 20}),
            ..Default::default()
        },
        DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "User2", "age": 22}),
            ..Default::default()
        },
        DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "orders".into(),
            data: json!({"product": "Widget", "amount": 99.9}),
            ..Default::default()
        },
    ];
    let results = db.execute_batch_async(requests).await;
    assert_eq!(results.len(), 3, "should return 3 results");
    for res in &results {
        assert!(
            res.error.is_none(),
            "each batch item should succeed, got: {:?}",
            res.error
        );
    }
}

#[tokio::test]
async fn test_execute_batch_transaction_async() {
    let (db, _guard) = setup_memory_db();
    for i in 1..=2 {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "orders".into(),
            data: json!({"product": format!("Item{}", i), "amount": 100.0 * i as f64}),
            ..Default::default()
        };
        db.execute(&req).expect("seed insert failed");
    }

    let batch = DsqpBatchTransaction {
        operations: vec![DsqpRequest {
            operation: DsqpOperation::Select,
            table: "orders".into(),
            ..Default::default()
        }],
        isolation_level: Some("serializable".into()),
        timeout_ms: Some(5000),
    };
    let responses = db
        .execute_batch_transaction_async(batch)
        .await
        .expect("transaction batch should succeed");
    assert!(
        !responses.is_empty(),
        "transaction should return at least 1 response"
    );
}
