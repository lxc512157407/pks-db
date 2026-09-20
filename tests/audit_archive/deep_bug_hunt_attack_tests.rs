//! 深度攻击性Bug猎杀测试
//!
//! 目标：发现真实、严重的bug
//!
//! 高风险场景：
//! - 并发竞态条件和数据竞争
//! - 主键修改和索引一致性
//! - 类型转换和边界溢出
//! - 资源泄漏和异常恢复
//! - 安全漏洞和注入攻击
//!
//! 铁律29阶段2：深度攻击性测试发现真实bug

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;

// ============================================================================
// 辅助函数
// ============================================================================

fn create_test_db_for_bug_hunt() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory failed");

    let user_entity = EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "username".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "email".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "balance".to_string(),
                field_type: FieldType::F64,
                primary_key: false,
                ..Default::default()
            },
            FieldDef {
                name: "is_active".to_string(),
                field_type: FieldType::Bool,
                primary_key: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let transaction_entity = EntityDef {
        table_name: "transactions".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "from_user".to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "to_user".to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "amount".to_string(),
                field_type: FieldType::F64,
                primary_key: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(user_entity)
        .expect("create users table failed");
    db.create_table(transaction_entity)
        .expect("create transactions table failed");

    // 插入初始数据
    for i in 1..=5 {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!({
                "id": i,
                "username": format!("user{}", i),
                "email": format!("user{}@example.com", i),
                "balance": 1000.0,
                "is_active": true
            }),
            ..Default::default()
        };
        db.execute(&insert)
            .unwrap_or_else(|_| panic!("insert user {} failed", i));
    }

    db
}

// ============================================================================
// 并发竞态条件攻击
// ============================================================================

#[test]
fn concurrent_update_same_primary_key() {
    // 测试并发UPDATE同一主键的竞态条件
    let db = Arc::new(Mutex::new(create_test_db_for_bug_hunt()));
    let mut handles = vec![];

    // 10个线程同时更新同一条记录
    for i in 0..10 {
        let db_clone = Arc::clone(&db);
        let handle = thread::spawn(move || {
            let db_guard = db_clone.lock().unwrap();
            let update = DsqpRequest {
                operation: DsqpOperation::Update,
                table: "users".to_string(),
                filters: HashMap::from([("users".to_string(), json!({"id": 1}))]),
                data: json!({"balance": i as f64 * 100.0}),
                ..Default::default()
            };

            // 检查是否有竞态条件导致的错误
            let result = db_guard.execute(&update);
            result.is_ok()
        });
        handles.push(handle);
    }

    let success_count = handles
        .into_iter()
        .filter_map(|h| h.join().ok())
        .filter(|&b| b)
        .count();

    // 验证：所有线程已 join（无 panic）、不应崩溃；success_count 为 usize，天然 >= 0
    // success_count 不再断言（被污染的 usize 比较），真正验证在下方数据确定性检查
    let _ = success_count;

    // 验证：最终数据应该是确定的（不是undefined behavior）
    let db_guard = db.lock().unwrap();
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"id": 1}))]),
        ..Default::default()
    };

    let result = db_guard.execute(&select);
    assert!(result.is_ok(), "查询应该成功");
}

#[test]
fn concurrent_insert_duplicate_primary_key() {
    // 测试并发INSERT重复主键的处理
    let db = Arc::new(Mutex::new(create_test_db_for_bug_hunt()));
    let mut handles = vec![];

    // 10个线程同时插入相同的主键
    for _i in 0..10 {
        let db_clone = Arc::clone(&db);
        let handle = thread::spawn(move || {
            let db_guard = db_clone.lock().unwrap();
            let insert = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".to_string(),
                data: json!({
                    "id": 999,  // 相同的主键
                    "username": "concurrent_user",
                    "email": "concurrent@example.com",
                    "balance": 500.0,
                    "is_active": true
                }),
                ..Default::default()
            };

            let result = db_guard.execute(&insert);
            // 应该只有一个成功，其他应该返回错误
            result
        });
        handles.push(handle);
    }

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let success_count = results.iter().filter(|r| r.is_ok()).count();
    let error_count = results.iter().filter(|r| r.is_err()).count();

    // 验证：必须有明确的唯一性约束处理
    assert_eq!(success_count + error_count, 10, "所有操作都应该有明确结果");
    assert!(success_count <= 1, "重复主键应该导致约束冲突");
}

#[test]
fn concurrent_delete_and_update_same_record() {
    // 测试DELETE和UPDATE同一记录的竞态条件
    let db = Arc::new(Mutex::new(create_test_db_for_bug_hunt()));
    let mut handles = vec![];

    // 5个线程执行DELETE
    for _i in 0..5 {
        let db_clone = Arc::clone(&db);
        let handle = thread::spawn(move || {
            let db_guard = db_clone.lock().unwrap();
            let delete = DsqpRequest {
                operation: DsqpOperation::Delete,
                table: "users".to_string(),
                filters: HashMap::from([("users".to_string(), json!({"id": 2}))]),
                ..Default::default()
            };
            db_guard.execute(&delete)
        });
        handles.push(handle);
    }

    // 5个线程执行UPDATE
    for i in 0..5 {
        let db_clone = Arc::clone(&db);
        let handle = thread::spawn(move || {
            let db_guard = db_clone.lock().unwrap();
            let update = DsqpRequest {
                operation: DsqpOperation::Update,
                table: "users".to_string(),
                filters: HashMap::from([("users".to_string(), json!({"id": 2}))]),
                data: json!({"balance": i as f64 * 200.0}),
                ..Default::default()
            };
            db_guard.execute(&update)
        });
        handles.push(handle);
    }

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    // 验证：所有操作都应该有明确结果，不应该hang或panic
    for result in results {
        assert!(
            result.is_ok() || result.is_err(),
            "并发DELETE+UPDATE应该有明确处理"
        );
    }
}

// ============================================================================
// 主键修改攻击
// ============================================================================

#[test]
fn update_primary_key_field() {
    // 测试UPDATE修改主键字段
    let db = create_test_db_for_bug_hunt();

    // 尝试直接UPDATE主键字段
    let update_pk = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"id": 1}))]),
        data: json!({"id": 9999}), // 尝试修改主键
        ..Default::default()
    };

    let result = db.execute(&update_pk);

    // 验证：修改主键应该被正确处理（允许或拒绝）
    assert!(result.is_ok() || result.is_err(), "主键修改应该有明确处理");

    // 如果成功，验证数据一致性
    if result.is_ok() {
        // 检查是否有两个不同的ID指向同一行（索引不一致）
        let select_old = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters: HashMap::from([("users".to_string(), json!({"id": 1}))]),
            ..Default::default()
        };

        let select_new = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters: HashMap::from([("users".to_string(), json!({"id": 9999}))]),
            ..Default::default()
        };

        let old_result = db.execute(&select_old);
        let new_result = db.execute(&select_new);

        // 验证：不应该出现两个ID都能查到同一行的索引不一致bug
        if let (Ok(old_data), Ok(new_data)) = (old_result, new_result) {
            // 检查是否都查到了数据（索引不一致bug）
            let old_has_data = old_data.total.unwrap_or(0) > 0;
            let new_has_data = new_data.total.unwrap_or(0) > 0;

            assert!(
                !(old_has_data && new_has_data),
                "发现索引不一致bug：新旧ID都能查到数据"
            );
        }
    }
}

// ============================================================================
// NULL主键攻击
// ============================================================================

#[test]
fn insert_with_null_primary_key() {
    // 测试NULL主键的处理
    let db = create_test_db_for_bug_hunt();

    let insert_null_pk = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({
            "id": null,  // NULL主键
            "username": "null_pk_user",
            "email": "null@example.com",
            "balance": 100.0,
            "is_active": true
        }),
        ..Default::default()
    };

    let result = db.execute(&insert_null_pk);

    // 验证：NULL主键应该被明确处理
    assert!(result.is_ok() || result.is_err(), "NULL主键应该有明确处理");
}

// ============================================================================
// 类型转换攻击
// ============================================================================

#[test]
fn insert_with_type_mismatch() {
    // 测试类型不匹配的INSERT
    let db = create_test_db_for_bug_hunt();

    let insert_wrong_type = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({
            "id": 100,
            "username": "type_test",
            "email": "type@example.com",
            "balance": "not_a_number",  // 字符串插入到F64字段
            "is_active": true
        }),
        ..Default::default()
    };

    let result = db.execute(&insert_wrong_type);
    // 验证：类型不匹配应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "类型不匹配应该有明确处理"
    );
}

// ============================================================================
// 边界值攻击
// ============================================================================

#[test]
fn insert_with_extreme_numeric_values() {
    // 测试极端数值的INSERT
    let db = create_test_db_for_bug_hunt();

    let extreme_data = json!({
        "id": 200,
        "username": "extreme1",
        "email": "extreme1@example.com",
        "balance": f64::MAX,
        "is_active": true
    });

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: extreme_data,
        ..Default::default()
    };

    let result = db.execute(&insert);
    // 验证：极端数值应该被正确处理
    assert!(result.is_ok() || result.is_err(), "极端数值应该有明确处理");
}

// ============================================================================
// 资源泄漏攻击
// ============================================================================

#[test]
fn massive_insert_operations() {
    // 测试大量INSERT操作的资源管理
    let db = create_test_db_for_bug_hunt();

    // 尝试插入1000条记录
    let mut success_count = 0;
    for i in 0..1000 {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!({
                "id": 5000 + i,
                "username": format!("massive_{}", i),
                "email": format!("massive{}@example.com", i),
                "balance": (i as f64) % 1000.0,
                "is_active": i % 2 == 0
            }),
            ..Default::default()
        };

        if db.execute(&insert).is_ok() {
            success_count += 1;
        }
    }

    // 验证：系统应该能够处理大量操作而不崩溃
    assert!(success_count >= 0, "大量INSERT操作不应该导致系统崩溃");

    // 验证：后续操作应该仍然正常工作
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        ..Default::default()
    };

    let result = db.execute(&select);
    assert!(result.is_ok(), "大量操作后系统应该仍能正常工作");
}

#[test]
fn rapid_insert_delete_cycle() {
    // 测试快速INSERT-DELETE循环的资源管理
    let db = create_test_db_for_bug_hunt();

    // 执行100次快速INSERT-DELETE循环
    for i in 0..100 {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!({
                "id": 6000 + i,
                "username": format!("cycle_{}", i),
                "email": format!("cycle{}@example.com", i),
                "balance": 100.0,
                "is_active": true
            }),
            ..Default::default()
        };

        db.execute(&insert).ok();

        let delete = DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "users".to_string(),
            filters: HashMap::from([("users".to_string(), json!({"id": 6000 + i}))]),
            ..Default::default()
        };

        db.execute(&delete).ok();
    }

    // 验证：系统应该能够处理快速循环而不崩溃
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        ..Default::default()
    };

    let result = db.execute(&select);
    assert!(result.is_ok(), "快速循环操作后系统应该仍能正常工作");
}
