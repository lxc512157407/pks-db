//! 独立Bug验证测试 - 避免表名冲突的验证测试
//!
//! 目标：验证8个失败测试的核心逻辑是否存在真实Bug
//!
//! 测试策略：
//! - 每个测试使用独立的表名，避免冲突
//! - 验证事务状态管理、缓存失效、原子操作逻辑
//! - 如果测试通过，则原失败测试为测试隔离问题
//! - 如果测试失败，则发现真实Bug
//!
//! 禁止注水测试 - 每个测试都有明确的Bug验证目标

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

static TABLE_COUNTER: AtomicUsize = AtomicUsize::new(1);

/// 创建独立的内存数据库和表（避免冲突）
fn create_isolated_db(table_name: &str) -> PksDb {
    let db = PksDb::open_memory().expect("open_memory failed");

    let entity = EntityDef {
        table_name: table_name.to_string(),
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
// Bug验证测试 1: 事务状态管理 - commit后不能再commit
// ============================================================================

#[test]
fn bug_verify_commit_after_commit_rejected() {
    // 目标：验证已commit的事务不能再commit（状态管理Bug）
    let unique_table = format!(
        "bug_test_commit_001_{}",
        TABLE_COUNTER.fetch_add(1, Ordering::SeqCst)
    );
    let db = create_isolated_db(&unique_table);

    // Arrange: 创建事务并commit
    let begin_req = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Begin,
        table: unique_table.clone(),
        ..Default::default()
    };

    let begin_result = db.execute(&begin_req);
    assert!(begin_result.is_ok(), "Begin should succeed");
    let txn_id = begin_result
        .unwrap()
        .data
        .first()
        .and_then(|map| map.get("transaction_id"))
        .and_then(|v| v.as_str())
        .expect("transaction_id should exist")
        .to_string();

    // Commit - 正确传递 transaction_id via via 字段
    let mut via1 = std::collections::HashMap::new();
    via1.insert("transaction_id".to_string(), txn_id.clone());
    let commit_req1 = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Commit,
        table: unique_table.clone(),
        via: via1,
        ..Default::default()
    };
    let commit_result1 = db.execute(&commit_req1);
    assert!(commit_result1.is_ok(), "First commit should succeed");

    // Act: 第二次commit - 正确传递 transaction_id
    let mut via2 = std::collections::HashMap::new();
    via2.insert("transaction_id".to_string(), txn_id.clone());
    let commit_req2 = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Commit,
        table: unique_table.clone(),
        via: via2,
        ..Default::default()
    };
    let commit_result2 = db.execute(&commit_req2);

    // Assert: 第二次commit应该被拒绝
    assert!(commit_result2.is_err(), "Second commit should be rejected");
}

#[test]
fn bug_verify_rollback_after_commit_rejected() {
    // 目标：验证已commit的事务不能rollback（状态管理Bug）
    let unique_table = format!(
        "bug_test_commit_002_{}",
        TABLE_COUNTER.fetch_add(1, Ordering::SeqCst)
    );
    let db = create_isolated_db(&unique_table);

    // Arrange: 创建事务并commit
    let begin_req = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Begin,
        table: unique_table.clone(),
        ..Default::default()
    };

    let begin_result = db.execute(&begin_req);
    assert!(begin_result.is_ok());
    let txn_id = begin_result
        .unwrap()
        .data
        .first()
        .and_then(|map| map.get("transaction_id"))
        .and_then(|v| v.as_str())
        .expect("transaction_id should exist")
        .to_string();

    // Commit - 正确传递 transaction_id
    let mut via_commit = std::collections::HashMap::new();
    via_commit.insert("transaction_id".to_string(), txn_id.clone());
    let commit_req = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Commit,
        table: unique_table.clone(),
        via: via_commit,
        ..Default::default()
    };
    let commit_result = db.execute(&commit_req);
    assert!(commit_result.is_ok());

    // Act: 尝试rollback - 正确传递 transaction_id
    let mut via_rollback = std::collections::HashMap::new();
    via_rollback.insert("transaction_id".to_string(), txn_id.clone());
    let rollback_req = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Rollback,
        table: unique_table.clone(),
        via: via_rollback,
        ..Default::default()
    };
    let rollback_result = db.execute(&rollback_req);

    // Assert: Rollback应该被拒绝
    assert!(
        rollback_result.is_err(),
        "Rollback after commit should be rejected"
    );
}

// ============================================================================
// Bug验证测试 2: 事务状态管理 - rollback后不能再rollback
// ============================================================================

#[test]
fn bug_verify_double_rollback_rejected() {
    // 目标：验证已rollback的事务不能再rollback（状态管理Bug）
    let unique_table = format!(
        "bug_test_rollback_001_{}",
        TABLE_COUNTER.fetch_add(1, Ordering::SeqCst)
    );
    let db = create_isolated_db(&unique_table);

    // Arrange: 创建事务
    let begin_req = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Begin,
        table: unique_table.clone(),
        ..Default::default()
    };

    let begin_result = db.execute(&begin_req);
    assert!(begin_result.is_ok());
    let txn_id = begin_result
        .unwrap()
        .data
        .first()
        .and_then(|map| map.get("transaction_id"))
        .and_then(|v| v.as_str())
        .expect("transaction_id should exist")
        .to_string();

    // 第一次rollback - 正确传递 transaction_id
    let mut via1 = std::collections::HashMap::new();
    via1.insert("transaction_id".to_string(), txn_id.clone());
    let rollback_req1 = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Rollback,
        table: unique_table.clone(),
        via: via1,
        ..Default::default()
    };
    let rollback_result1 = db.execute(&rollback_req1);
    assert!(rollback_result1.is_ok(), "First rollback should succeed");

    // Act: 第二次rollback - 正确传递 transaction_id
    let mut via2 = std::collections::HashMap::new();
    via2.insert("transaction_id".to_string(), txn_id.clone());
    let rollback_req2 = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Rollback,
        table: unique_table.clone(),
        via: via2,
        ..Default::default()
    };
    let rollback_result2 = db.execute(&rollback_req2);

    // Assert: 第二次rollback应该被拒绝
    assert!(
        rollback_result2.is_err(),
        "Second rollback should be rejected"
    );
}

// ============================================================================
// Bug验证测试 3: 缓存失效机制 - delete后应清理缓存
// ============================================================================

#[test]
fn bug_verify_delete_clears_cache() {
    // 目标：验证delete操作会清理缓存（缓存失效Bug）
    let unique_table = format!(
        "bug_test_cache_001_{}",
        TABLE_COUNTER.fetch_add(1, Ordering::SeqCst)
    );
    let backend = BitcaskBackend::open_memory().expect("open_memory failed");

    let entity = EntityDef {
        table_name: unique_table.clone(),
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

    // 构造 entity_graph
    let entity_graph = Arc::new(dashmap::DashMap::new());
    entity_graph.insert(entity.table_name.clone(), entity.clone());
    backend.inject_entity_graph(entity_graph);
    backend.create_table(&entity).expect("create_table failed");

    // Arrange: 插入数据并get（填充缓存）
    let values = vec![
        CompactValue::I64(1),
        CompactValue::String("cached_row".into()),
        CompactValue::I64(50),
    ];

    backend
        .insert_binary(&unique_table, 1, &values)
        .expect("insert failed");

    // 预热缓存
    let _warmed = backend
        .get(&unique_table, 1)
        .expect("warmup get failed")
        .expect("row should exist");

    // Act: 删除数据
    backend.delete(&unique_table, 1).expect("delete failed");

    // Assert: 删除后再次get应该找不到（缓存应被清理）
    let after_delete = backend.get(&unique_table, 1);

    assert!(after_delete.is_ok(), "Get after delete should not error");
    assert!(
        after_delete.unwrap().is_none(),
        "Row should not exist (cache cleared)"
    );
}

#[test]
fn bug_verify_delete_specific_key_not_affect_other_cache() {
    // 目标：验证删除特定key不影响其他key的缓存（缓存隔离Bug）
    let unique_table = format!(
        "bug_test_cache_002_{}",
        TABLE_COUNTER.fetch_add(1, Ordering::SeqCst)
    );
    let backend = BitcaskBackend::open_memory().expect("open_memory failed");

    let entity = EntityDef {
        table_name: unique_table.clone(),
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

    let entity_graph = Arc::new(dashmap::DashMap::new());
    entity_graph.insert(entity.table_name.clone(), entity.clone());
    backend.inject_entity_graph(entity_graph);
    backend.create_table(&entity).expect("create_table failed");

    // Arrange: 插入两条数据
    let values1 = vec![
        CompactValue::I64(1),
        CompactValue::String("row1".into()),
        CompactValue::I64(10),
    ];
    backend
        .insert_binary(&unique_table, 1, &values1)
        .expect("insert row1 failed");

    let values2 = vec![
        CompactValue::I64(2),
        CompactValue::String("row2".into()),
        CompactValue::I64(20),
    ];
    backend
        .insert_binary(&unique_table, 2, &values2)
        .expect("insert row2 failed");

    // 预热两个key的缓存
    let _row1 = backend
        .get(&unique_table, 1)
        .expect("get row1 failed")
        .expect("row1 should exist");
    let _row2 = backend
        .get(&unique_table, 2)
        .expect("get row2 failed")
        .expect("row2 should exist");

    // Act: 删除key=1
    backend.delete(&unique_table, 1).expect("delete failed");

    // Assert: key=2应该仍然可访问（缓存隔离）
    let row2_after = backend.get(&unique_table, 2).expect("get row2 failed");

    assert!(
        row2_after.is_some(),
        "Row2 should still exist (cache isolation works)"
    );
    assert_eq!(row2_after.unwrap().key, 2, "Row2 key should still be 2");
}

// ============================================================================
// Bug验证测试 4: 原子操作混合 - $inc与plain value混合
// ============================================================================

#[test]
fn bug_verify_atomic_mixed_inc_and_plain() {
    // 目标：验证原子操作$inc与plain value混合处理（原子操作Bug）
    let unique_table = format!(
        "bug_test_atomic_mixed_001_{}",
        TABLE_COUNTER.fetch_add(1, Ordering::SeqCst)
    );
    let backend = BitcaskBackend::open_memory().expect("open_memory failed");

    let entity = EntityDef {
        table_name: unique_table.clone(),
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
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let entity_graph = Arc::new(dashmap::DashMap::new());
    entity_graph.insert(entity.table_name.clone(), entity.clone());
    backend.inject_entity_graph(entity_graph);
    backend.create_table(&entity).expect("create_table failed");

    // Arrange: 插入初始数据 age=30
    let mut initial = std::collections::HashMap::new();
    initial.insert("id".to_string(), json!(1));
    initial.insert("name".to_string(), json!("Alice"));
    initial.insert("age".to_string(), json!(30));

    backend
        .insert(&unique_table, 1, initial)
        .expect("insert failed");

    // Act: 混合操作 - age使用$inc递增，name使用plain value
    let mut ops = std::collections::HashMap::new();
    ops.insert("age".to_string(), json!({"$inc": null})); // 递增
    ops.insert("name".to_string(), json!("Charlie")); // 直接赋值

    backend
        .update_atomic(&unique_table, 1, &ops)
        .expect("update_atomic failed");

    // Assert: 验证结果
    let row = backend
        .get(&unique_table, 1)
        .expect("get failed")
        .expect("row should exist");

    // age应该从30递增到31
    let age_value = row.get("age").expect("age field should exist");
    assert_eq!(
        age_value,
        &CompactValue::I64(31),
        "Age should be incremented to 31"
    );

    // name应该是"Charlie"
    let name_value = row.get("name").expect("name field should exist");
    assert_eq!(
        name_value,
        &CompactValue::String("Charlie".into()),
        "Name should be updated to Charlie"
    );
}

#[test]
fn bug_verify_atomic_set_operator_and_plain_value() {
    // 目标：验证原子操作$set与plain value混合处理（原子操作Bug）
    let unique_table = format!(
        "bug_test_atomic_set_001_{}",
        TABLE_COUNTER.fetch_add(1, Ordering::SeqCst)
    );
    let backend = BitcaskBackend::open_memory().expect("open_memory failed");

    let entity = EntityDef {
        table_name: unique_table.clone(),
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
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let entity_graph = Arc::new(dashmap::DashMap::new());
    entity_graph.insert(entity.table_name.clone(), entity.clone());
    backend.inject_entity_graph(entity_graph);
    backend.create_table(&entity).expect("create_table failed");

    // Arrange: 插入初始数据
    let mut initial = std::collections::HashMap::new();
    initial.insert("id".to_string(), json!(1));
    initial.insert("name".to_string(), json!("Alice"));
    initial.insert("age".to_string(), json!(40));

    backend
        .insert(&unique_table, 1, initial)
        .expect("insert failed");

    // Act: 混合操作 - age使用$set设置，name保持不变
    let mut ops = std::collections::HashMap::new();
    ops.insert("age".to_string(), json!({"$set": 25}));
    ops.insert("name".to_string(), json!(null)); // name设为null（测试保留逻辑）

    backend
        .update_atomic(&unique_table, 1, &ops)
        .expect("update_atomic failed");

    // Assert: 验证结果
    let row = backend
        .get(&unique_table, 1)
        .expect("get failed")
        .expect("row should exist");

    // age应该被设置为25
    let age_value = row.get("age").expect("age field should exist");
    assert_eq!(age_value, &CompactValue::I64(25), "Age should be set to 25");

    // name应该保持null（$set正确生效）
    let name_value = row.get("name").expect("name field should exist");
    assert_eq!(
        name_value,
        &CompactValue::Null,
        "Name should be null (set operator worked)"
    );
}
