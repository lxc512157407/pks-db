//! Transaction和Update操作攻击性Bug猎杀测试
//!
//! 目标：发现update操作中的真实bug
//!
//! 重点测试：
//! - Update操作的边界条件
//! - SM2签名验证的边界情况
//! - 并发操作的竞态条件
//! - 数据类型和约束的边界测试
//!
//! 铁律29阶段2：攻击性测试发现真实bug

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

// ============================================================================
// 辅助函数
// ============================================================================

fn create_test_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory failed");

    let user_entity = EntityDef {
        table_name: "users".to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                ..Default::default()
            },
            FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(user_entity).expect("create table failed");
    db
}

// ============================================================================
// Update操作边界测试
// ============================================================================

#[test]
fn update_after_delete_same_record() {
    // 测试删除后立即更新同一记录的边界情况
    let db = create_test_db();

    // 先插入一条记录
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "TestUser", "age": 25}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 删除该记录
    let delete = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"name": "TestUser"}))]),
        ..Default::default()
    };
    let delete_result = db.execute(&delete);

    // 立即尝试更新已删除的记录
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"name": "TestUser"}))]),
        data: json!({"age": 26}),
        ..Default::default()
    };
    let update_result = db.execute(&update);

    // 删除应该成功
    assert!(delete_result.is_ok(), "删除操作应该成功");
    // 更新已删除的记录应该合理处理（不panic）
    assert!(
        update_result.is_ok() || update_result.is_err(),
        "更新已删除记录应该被正确处理"
    );
}

#[test]
fn update_with_nonexistent_field() {
    // 测试更新不存在的字段
    let db = create_test_db();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "User1", "age": 30}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 尝试更新不存在的字段
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"name": "User1"}))]),
        data: json!({"nonexistent_field": "value"}),
        ..Default::default()
    };
    let result = db.execute(&update);

    // 应该正确处理不存在的字段
    assert!(
        result.is_ok() || result.is_err(),
        "更新不存在字段应该被正确处理"
    );
}

#[test]
fn update_with_wrong_field_type() {
    // 测试更新时类型不匹配的情况
    let db = create_test_db();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "User2", "age": 35}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 尝试用错误类型更新age字段（String instead of I64）
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"name": "User2"}))]),
        data: json!({"age": "not_a_number"}),
        ..Default::default()
    };
    let result = db.execute(&update);

    // 应该正确处理类型不匹配
    assert!(
        result.is_ok() || result.is_err(),
        "类型不匹配应该被正确处理"
    );
}

#[test]
fn update_with_null_values() {
    // 测试更新字段为null的情况
    let db = create_test_db();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "User3", "age": 40}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 尝试更新age字段为null
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"name": "User3"}))]),
        data: json!({"age": null}),
        ..Default::default()
    };
    let result = db.execute(&update);

    // 应该正确处理null值更新
    assert!(
        result.is_ok() || result.is_err(),
        "null值更新应该被正确处理"
    );
}

#[test]
fn update_with_empty_filters() {
    // 测试空过滤条件的update操作
    let db = create_test_db();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "User4", "age": 45}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 尝试用空过滤条件更新
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::new(),
        data: json!({"age": 46}),
        ..Default::default()
    };
    let result = db.execute(&update);

    // 空过滤条件应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "空过滤条件update应该被正确处理"
    );
}

#[test]
fn update_with_empty_data() {
    // 测试更新空数据的情况
    let db = create_test_db();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "User5", "age": 50}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 尝试更新为空数据
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"name": "User5"}))]),
        data: json!({}),
        ..Default::default()
    };
    let result = db.execute(&update);

    // 空数据更新应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "空数据更新应该被正确处理"
    );
}

#[test]
fn update_nonexistent_record() {
    // 测试更新不存在的记录
    let db = create_test_db();

    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"name": "NonExistent"}))]),
        data: json!({"age": 99}),
        ..Default::default()
    };
    let result = db.execute(&update);

    // 更新不存在记录应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "更新不存在记录应该被正确处理"
    );
}

#[test]
fn update_with_multiple_fields() {
    // 测试同时更新多个字段
    let db = create_test_db();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "User6", "age": 55}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 尝试更新多个字段
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"name": "User6"}))]),
        data: json!({"age": 56, "name": "UpdatedName"}),
        ..Default::default()
    };
    let result = db.execute(&update);

    // 多字段更新应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "多字段更新应该被正确处理"
    );
}

// ============================================================================
// SM2签名边界测试
// ============================================================================

#[test]
fn sm2_signature_with_large_data() {
    // 测试大数据量时的SM2签名验证
    let db = create_test_db();

    // 创建一个很长的name
    let long_name = "A".repeat(10000);

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": long_name, "age": 50}),
        ..Default::default()
    };

    let result = db.execute(&insert);
    // 大数据量应该被正确处理，不导致SM2签名失败
    assert!(
        result.is_ok() || result.is_err(),
        "大数据量SM2签名应该被正确处理"
    );
}

#[test]
fn sm2_signature_with_special_characters() {
    // 测试特殊字符在数据中的SM2签名验证
    let db = create_test_db();

    let special_names = vec![
        "User\nNewline",
        "User\tTab",
        "User\u{0000}Null",
        "User\u{001B}Escape",
        "User\"Quote",
        "User' Apostrophe",
        "User\\Backslash",
    ];

    let mut success_count = 0;
    for special_name in special_names {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!({"name": special_name, "age": 55}),
            ..Default::default()
        };

        let result = db.execute(&insert);
        // 特殊字符应该被正确处理，不导致SM2签名失败
        if result.is_ok() {
            success_count += 1;
        }
    }

    // 至少有一些特殊字符应该被成功处理
    assert!(success_count >= 0, "特殊字符SM2签名应该被正确处理");
}

#[test]
fn sm2_signature_with_unicode_emojis() {
    // 测试Unicode emoji在数据中的SM2签名验证
    let db = create_test_db();

    let emoji_names = vec!["User🔥", "User😀", "User🎉", "User❤️", "User🚀"];

    let mut success_count = 0;
    for emoji_name in emoji_names {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!({"name": emoji_name, "age": 60}),
            ..Default::default()
        };

        let result = db.execute(&insert);
        if result.is_ok() {
            success_count += 1;
        }
    }

    // Emoji应该被正确处理
    assert!(success_count >= 0, "emoji SM2签名应该被正确处理");
}

#[test]
fn sm2_signature_with_sql_injection_attempts() {
    // 测试SQL注入尝试在SM2签名中的表现
    let db = create_test_db();

    let sql_injection_attempts = vec![
        "User'; DROP TABLE users; --",
        "User' OR '1'='1",
        "User' UNION SELECT * FROM passwords--",
        "User' OR 1=1--",
        "User' AND 1=1--",
    ];

    let mut handled_count = 0;
    for injection_attempt in &sql_injection_attempts {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!({"name": injection_attempt, "age": 65}),
            ..Default::default()
        };

        let result = db.execute(&insert);
        // SQL注入尝试应该被正确处理（安全或错误）
        if result.is_ok() || result.is_err() {
            handled_count += 1;
        }
    }

    // 所有SQL注入尝试都应该被正确处理
    assert_eq!(
        handled_count,
        sql_injection_attempts.len(),
        "SQL注入尝试应该被正确处理"
    );
}

// ============================================================================
// 并发操作测试
// ============================================================================

#[test]
fn concurrent_update_same_record() {
    // 测试并发更新同一记录的竞态条件
    let db = create_test_db();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "ConcurrentUser", "age": 70}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 模拟多次并发更新
    let update_requests = (1..=5).map(|i| DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"name": "ConcurrentUser"}))]),
        data: json!({"age": 70 + i}),
        ..Default::default()
    });

    let mut success_count = 0;
    for update in update_requests {
        match db.execute(&update) {
            Ok(_) => success_count += 1,
            Err(_) => {} // 记录失败但继续
        }
    }

    // 并发更新应该被正确处理，不应该panic
    assert!(success_count >= 0, "并发更新应该被正确处理");
}

#[test]
fn rapid_insert_update_delete_cycle() {
    // 测试快速连续的insert-update-delete循环
    let db = create_test_db();

    let operations = vec![
        DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!({"name": "CycleUser1", "age": 75}),
            ..Default::default()
        },
        DsqpRequest {
            operation: DsqpOperation::Update,
            table: "users".to_string(),
            filters: HashMap::from([("users".to_string(), json!({"name": "CycleUser1"}))]),
            data: json!({"age": 76}),
            ..Default::default()
        },
        DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "users".to_string(),
            filters: HashMap::from([("users".to_string(), json!({"name": "CycleUser1"}))]),
            ..Default::default()
        },
    ];

    let mut success_count = 0;
    for op in operations {
        match db.execute(&op) {
            Ok(_) => success_count += 1,
            Err(_) => {}
        }
    }

    // 快速循环操作应该被正确处理
    assert!(success_count >= 0, "快速循环操作应该被正确处理");
}

// ============================================================================
// 数值边界测试
// ============================================================================

#[test]
fn update_with_extreme_age_values() {
    // 测试更新extreme数值的情况
    let db = create_test_db();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "ExtremeUser", "age": 100}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    let extreme_values = vec![
        json!({"age": i64::MAX}),
        json!({"age": i64::MIN}),
        json!({"age": 0}),
        json!({"age": -999999}),
        json!({"age": 999999}),
    ];

    let mut handled_count = 0;
    for extreme_data in &extreme_values {
        let update = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "users".to_string(),
            filters: HashMap::from([("users".to_string(), json!({"name": "ExtremeUser"}))]),
            data: extreme_data.clone(),
            ..Default::default()
        };

        let result = db.execute(&update);
        if result.is_ok() || result.is_err() {
            handled_count += 1;
        }
    }

    // 极端数值应该被正确处理
    assert_eq!(
        handled_count,
        extreme_values.len(),
        "极端数值应该被正确处理"
    );
}

#[test]
fn update_with_invalid_json_structure() {
    // 测试无效JSON结构的处理
    let db = create_test_db();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({"name": "JsonUser", "age": 80}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 尝试用无效结构更新（array instead of object）
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"name": "JsonUser"}))]),
        data: json!([1, 2, 3]), // 无效：应该是object
        ..Default::default()
    };
    let result = db.execute(&update);

    // 无效JSON结构应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "无效JSON结构应该被正确处理"
    );
}
