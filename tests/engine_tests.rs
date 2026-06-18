#![allow(clippy::await_holding_lock)]
use pks_db::entity::{clear_entities, EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpBatchTransaction, DsqpOperation, DsqpRequest};
/// PKS-DB 引擎测试
use pks_db::PksDb;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// 全局锁，序列化操作全局实体注册表的测试
static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 创建内存 PksDb 并注册测试表（users / orders），返回 (db, guard)
fn setup_memory_db() -> (PksDb, parking_lot::MutexGuard<'static, ()>) {
    let guard = TEST_LOCK.lock();
    clear_entities();

    let db = PksDb::open_memory().expect("open_memory failed");

    let user_entity = EntityDef {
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
        ],
        ..Default::default()
    };
    db.create_table(user_entity)
        .expect("create users table failed");

    let order_entity = EntityDef {
        table_name: "orders".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "user_id".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "product".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "amount".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(order_entity)
        .expect("create orders table failed");

    (db, guard)
}

// =====================================================================
// 1. open_memory 基本初始化
// =====================================================================
#[test]
fn test_open_memory() {
    let db = PksDb::open_memory().expect("open_memory should succeed");
    let tables = db.list_tables();
    // 刚创建时没有注册任何表
    assert!(tables.is_empty());
}

// =====================================================================
// 2. open_path 持久化初始化
// =====================================================================
#[test]
fn test_open_path() {
    let guard = TEST_LOCK.lock();
    clear_entities();
    let dir = tempfile::tempdir().expect("tempdir failed");
    let db_path = dir.path().join("test_open.pksdb");
    let db = PksDb::open_path(&db_path).expect("open_path should succeed");

    let entity = EntityDef {
        table_name: "persist_test".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    db.create_table(entity).expect("create table failed");

    // 写入数据
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "persist_test".into(),
        data: json!({"id": 1}),
        ..Default::default()
    };
    let res = db.execute(&insert_req).expect("insert failed");
    assert_eq!(res.operation, "insert");

    // flush 保证持久化
    db.flush().expect("flush failed");

    // 数据目录应该存在文件（journal 文件等）
    let entries: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert!(
        !entries.is_empty(),
        "persistent directory should contain data files"
    );
    drop(guard);
}

// =====================================================================
// 3. create_table 创建表
// =====================================================================
#[test]
fn test_create_table() {
    let guard = TEST_LOCK.lock();
    clear_entities();
    let db = PksDb::open_memory().expect("open_memory failed");

    let entity = EntityDef {
        table_name: "products".into(),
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
                name: "price".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(entity)
        .expect("create_table should succeed");

    let tables = db.list_tables();
    assert!(
        tables.contains(&"products".to_string()),
        "products table should be registered"
    );
    drop(guard);
}

// =====================================================================
// 4. execute Insert
// =====================================================================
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

// =====================================================================
// 5. execute Select
// =====================================================================
#[test]
fn test_execute_select() {
    let (db, _guard) = setup_memory_db();

    // 先插入
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "Bob", "age": 25}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 查询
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

// =====================================================================
// 6. execute Update
// =====================================================================
#[test]
fn test_execute_update() {
    let (db, _guard) = setup_memory_db();

    // 插入
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "Charlie", "age": 20}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 更新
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

// =====================================================================
// 7. execute Delete
// =====================================================================
#[test]
fn test_execute_delete() {
    let (db, _guard) = setup_memory_db();

    // 插入
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "Dave", "age": 40}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 删除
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

// =====================================================================
// 8. execute_async 异步执行
// =====================================================================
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

// =====================================================================
// 9. execute_batch_async 批量异步执行
// =====================================================================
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

// =====================================================================
// 10. execute_batch_transaction_async 事务批量执行
// =====================================================================
#[tokio::test]
async fn test_execute_batch_transaction_async() {
    let (db, _guard) = setup_memory_db();

    // 先插入两条订单
    for i in 1..=2 {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "orders".into(),
            data: json!({"product": format!("Item{}", i), "amount": 100.0 * i as f64}),
            ..Default::default()
        };
        db.execute(&req).expect("seed insert failed");
    }

    // 事务：批量更新
    let batch = DsqpBatchTransaction {
        operations: vec![DsqpRequest {
            operation: DsqpOperation::Select,
            table: "orders".into(),
            ..Default::default()
        }],
        isolation_level: Some("serializable".into()),
        timeout_ms: Some(5000),
    };

    let result = db.execute_batch_transaction_async(batch).await;
    assert!(
        result.is_ok(),
        "transaction batch should succeed: {:?}",
        result.err()
    );
    let responses = result.unwrap();
    assert!(
        !responses.is_empty(),
        "transaction should return at least 1 response"
    );
}

// =====================================================================
// 11. list_tables 列出表
// =====================================================================
#[test]
fn test_list_tables() {
    let guard = TEST_LOCK.lock();
    clear_entities();
    let db = PksDb::open_memory().expect("open_memory failed");

    let entity_a = EntityDef {
        table_name: "alpha".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let entity_b = EntityDef {
        table_name: "beta".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    db.create_table(entity_a).expect("create alpha failed");
    db.create_table(entity_b).expect("create beta failed");

    let tables = db.list_tables();
    assert!(tables.contains(&"alpha".to_string()));
    assert!(tables.contains(&"beta".to_string()));
    assert_eq!(tables.len(), 2, "should have exactly 2 tables");
    drop(guard);
}

// =====================================================================
// 12. cache_stats 缓存统计
// =====================================================================
#[test]
fn test_cache_stats() {
    let (db, _guard) = setup_memory_db();

    // 先清除缓存，确保从干净状态开始
    db.clear_cache();

    let stats = db.cache_stats();
    // 清空后 entries 应为 0
    assert_eq!(stats.entries, 0, "cache should be empty after clear");

    // 执行一次查询以填充缓存
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    };
    let _ = db.execute(&req);

    let stats_after = db.cache_stats();
    let _ = stats_after.entries;
    let _ = stats_after.total_hits;
}

// =====================================================================
// 13. clear_cache 清除缓存
// =====================================================================
#[test]
fn test_clear_cache() {
    let (db, _guard) = setup_memory_db();

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    };
    let _ = db.execute(&req);

    db.clear_cache();
    let stats = db.cache_stats();
    assert_eq!(stats.entries, 0, "cache should be empty after clear_cache");
}

// =====================================================================
// 14. storage 获取存储后端
// =====================================================================
#[test]
fn test_storage() {
    let (db, _guard) = setup_memory_db();

    let backend = db.storage();
    let entity = EntityDef {
        table_name: "via_storage".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    backend
        .create_table(&entity)
        .expect("storage.create_table should work");

    let backend2 = db.storage();
    assert!(
        Arc::ptr_eq(&backend, &backend2),
        "multiple storage() calls should return same Arc"
    );
}

// =====================================================================
// 15. flush 刷盘
// =====================================================================
#[test]
fn test_flush() {
    let guard = TEST_LOCK.lock();
    clear_entities();
    let dir = tempfile::tempdir().expect("tempdir failed");
    let db_path = dir.path().join("test_flush.pksdb");
    let db = PksDb::open_path(&db_path).expect("open_path failed");

    let entity = EntityDef {
        table_name: "flush_test".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    db.create_table(entity).expect("create table failed");

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "flush_test".into(),
        data: json!({"id": 42}),
        ..Default::default()
    };
    db.execute(&req).expect("insert failed");

    db.flush().expect("flush should succeed");
    drop(guard);
}
