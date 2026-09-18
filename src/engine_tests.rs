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


/// async 版 [`exec_as_admin`]：tokio 测试里以超管身份跑 execute_async 系。
/// （scope_with_auth 直接吃 Future，不包闭包）
async fn exec_as_admin_async<F, R>(fut: F) -> R
where
    F: std::future::Future<Output = R>,
{
    crate::auth::principal_context::scope_with_auth(
        Some(crate::auth::Principal::super_admin("engine-tests")),
        None,
        fut,
    )
    .await
}

/// 以超管身份执行 DSQP（测试侧身份注入）。
/// 614c28b0〔sha 验伪 2026-09-18〕 起 public 角色 fail-closed（匿名仅 Select），engine_tests 的
/// DML 断言是 RBAC 之前写的——不注入身份则 anonymous lacks permission。
/// 产品语义不动（匿名仍受 RBAC 拘束），这里只是让测试表达"授权主体"。
fn exec_as_admin(
    db: &PksDb,
    req: &DsqpRequest,
) -> crate::protocol::DsqpResponse {
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("engine-tests")),
        None,
        || db.execute(req),
    )
    .expect("execute should succeed")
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
    // open_memory 预注册内置系统表（__audit_log 等）——"空"指无用户表
    let user_tables: Vec<_> = db.list_tables().into_iter()
        .filter(|t| !t.starts_with("__") && !t.starts_with("_pks_"))
        .collect();
    assert!(user_tables.is_empty(), "no user tables expected, got {user_tables:?}");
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
    let res = exec_as_admin(&db, &insert_req);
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
    let res = exec_as_admin(&db, &req);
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
    exec_as_admin(&db, &insert);

    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters: HashMap::from([("users".into(), json!({"name": "Bob"}))]),
        fields: HashMap::from([("users".into(), vec!["name".into(), "age".into()])]),
        ..Default::default()
    };
    let res = exec_as_admin(&db, &select);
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
    exec_as_admin(&db, &insert);

    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".into(),
        filters: HashMap::from([("users".into(), json!({"name": "Charlie"}))]),
        data: json!({"age": 21}),
        ..Default::default()
    };
    let res = exec_as_admin(&db, &update);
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
    exec_as_admin(&db, &insert);

    let delete = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "users".into(),
        filters: HashMap::from([("users".into(), json!({"name": "Dave"}))]),
        ..Default::default()
    };
    let res = exec_as_admin(&db, &delete);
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
    let res = exec_as_admin_async(db.execute_async(req))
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
    let results = exec_as_admin_async(db.execute_batch_async(requests)).await;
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
        exec_as_admin(&db, &req);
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
    let responses = exec_as_admin_async(db.execute_batch_transaction_async(batch))
        .await
        .expect("transaction batch should succeed");
    assert!(
        !responses.is_empty(),
        "transaction should return at least 1 response"
    );
}
