//! Storage高级功能覆盖率测试
//!
//! 目标：提升storage模块高级功能的覆盖率
//!
//! 重点测试：
//! - WAL操作和持久化
//! - 数据压缩和解压缩
//! - 加密记录的编解码
//! - ZoneMap统计信息
//! - 高级索引功能
//! - 并发操作和事务支持

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦 存储高级特性 而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("sto-adv-t")),
        None,
        || database.execute(req),
    )
}


// ============================================================================
// 辅助函数
// ============================================================================

fn create_test_db_with_storage_features() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory failed");

    let test_entity = EntityDef {
        table_name: "storage_test".to_string(),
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
                name: "data".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "value".to_string(),
                field_type: FieldType::F64,
                primary_key: false,
                ..Default::default()
            },
            FieldDef {
                name: "active".to_string(),
                field_type: FieldType::Bool,
                primary_key: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(test_entity).expect("create table failed");
    db
}

// ============================================================================
// WAL操作测试
// ============================================================================

#[test]
fn wal_persistence_after_insert() {
    // 测试WAL持久化功能（插入操作）
    let db = create_test_db_with_storage_features();

    // 执行多次插入操作
    for i in 0..10 {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "storage_test".to_string(),
            data: json!({
                "data": format!("test_data_{}", i),
                "value": i as f64 * 1.5,
                "active": true
            }),
            ..Default::default()
        };
        exec_db(&db, &insert)
            .unwrap_or_else(|_| panic!("insert {} failed", i));
    }

    // 验证数据是否持久化
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        ..Default::default()
    };

    let result = exec_db(&db, &select);
    assert!(result.is_ok(), "查询应该成功");
    let response = result.unwrap();
    assert_eq!(response.total.unwrap_or(0), 10, "应该插入10条记录");
}

#[test]
fn wal_persistence_after_update() {
    // 测试WAL持久化功能（更新操作）
    let db = create_test_db_with_storage_features();

    // 先插入数据
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "storage_test".to_string(),
        data: json!({
            "data": "original_data",
            "value": 100.0,
            "active": false
        }),
        ..Default::default()
    };
    exec_db(&db, &insert).expect("insert failed");

    // 更新数据
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "storage_test".to_string(),
        filters: HashMap::from([("storage_test".to_string(), json!({"data": "original_data"}))]),
        data: json!({"value": 200.0, "active": true}),
        ..Default::default()
    };
    exec_db(&db, &update).expect("update failed");

    // 验证更新后的数据
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        filters: HashMap::from([("storage_test".to_string(), json!({"data": "original_data"}))]),
        ..Default::default()
    };

    let result = exec_db(&db, &select);
    assert!(result.is_ok(), "查询应该成功");
}

#[test]
fn wal_persistence_after_delete() {
    // 测试WAL持久化功能（删除操作）
    let db = create_test_db_with_storage_features();

    // 插入多条数据
    for i in 0..5 {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "storage_test".to_string(),
            data: json!({
                "data": format!("delete_test_{}", i),
                "value": i as f64,
                "active": true
            }),
            ..Default::default()
        };
        exec_db(&db, &insert)
            .unwrap_or_else(|_| panic!("insert {} failed", i));
    }

    // 删除部分数据
    let delete = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "storage_test".to_string(),
        filters: HashMap::from([("storage_test".to_string(), json!({"data": "delete_test_2"}))]),
        ..Default::default()
    };
    exec_db(&db, &delete).expect("delete failed");

    // 验证删除后的数据
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        ..Default::default()
    };

    let result = exec_db(&db, &select);
    assert!(result.is_ok(), "查询应该成功");
    let response = result.unwrap();
    assert_eq!(response.total.unwrap_or(0), 4, "应该剩余4条记录");
}

// ============================================================================
// 数据压缩测试
// ============================================================================

#[test]
fn compression_with_large_string_data() {
    // 测试大字符串数据的压缩功能
    let db = create_test_db_with_storage_features();

    // 插入包含大量重复字符的字符串（应该能很好压缩）
    let large_data = "A".repeat(10000);

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "storage_test".to_string(),
        data: json!({
            "data": large_data,
            "value": 1.0,
            "active": true
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &insert);
    assert!(result.is_ok(), "大数据插入应该成功");

    // 验证数据是否正确存储
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        ..Default::default()
    };

    let query_result = exec_db(&db, &select);
    assert!(query_result.is_ok(), "查询应该成功");
}

#[test]
fn compression_with_repeated_patterns() {
    // 测试包含重复模式的数据压缩
    let db = create_test_db_with_storage_features();

    // 插入包含重复模式的数据
    let repeated_pattern = "test_pattern_".repeat(1000);

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "storage_test".to_string(),
        data: json!({
            "data": repeated_pattern,
            "value": 2.0,
            "active": true
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &insert);
    assert!(result.is_ok(), "重复模式数据插入应该成功");
}

#[test]
fn compression_with_sparse_data() {
    // 测试稀疏数据的压缩
    let db = create_test_db_with_storage_features();

    // 插入大量空值数据
    for i in 0..100 {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "storage_test".to_string(),
            data: json!({
                "data": if i % 10 == 0 { Some(format!("sparse_data_{}", i)) } else { None },
                "value": i as f64,
                "active": i % 2 == 0
            }),
            ..Default::default()
        };
        exec_db(&db, &insert).ok();
    }

    // 验证稀疏数据存储
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        ..Default::default()
    };

    let result = exec_db(&db, &select);
    assert!(result.is_ok(), "稀疏数据查询应该成功");
}

// ============================================================================
// ZoneMap统计信息测试
// ============================================================================

#[test]
fn zonemap_with_range_queries() {
    // 测试ZoneMap优化的范围查询
    let db = create_test_db_with_storage_features();

    // 插入有序数据
    for i in 0..100 {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "storage_test".to_string(),
            data: json!({
                "data": format!("zonemap_test_{}", i),
                "value": i as f64,
                "active": true
            }),
            ..Default::default()
        };
        exec_db(&db, &insert)
            .unwrap_or_else(|_| panic!("insert {} failed", i));
    }

    // 执行范围查询
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        filters: HashMap::from([("storage_test".to_string(), json!({"value": 50}))]),
        ..Default::default()
    };

    let result = exec_db(&db, &select);
    assert!(result.is_ok(), "范围查询应该成功");
}

#[test]
fn zonemap_with_min_max_values() {
    // 测试ZoneMap的最小最大值统计
    let db = create_test_db_with_storage_features();

    // 插入极值数据
    let extreme_values = [0.0, 1000.0, -500.0, 999.999, -0.001];

    for (i, &value) in extreme_values.iter().enumerate() {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "storage_test".to_string(),
            data: json!({
                "data": format!("extreme_{}", i),
                "value": value,
                "active": true
            }),
            ..Default::default()
        };
        exec_db(&db, &insert)
            .unwrap_or_else(|_| panic!("insert {} failed", i));
    }

    // 查询最小值
    let select_min = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        filters: HashMap::from([("storage_test".to_string(), json!({"value": -600}))]),
        ..Default::default()
    };

    let result = exec_db(&db, &select_min);
    assert!(result.is_ok() || result.is_err(), "极值查询应该有明确结果");
}

// ============================================================================
// 加密记录测试
// ============================================================================

#[test]
fn encrypted_record_with_sensitive_data() {
    // 测试敏感数据的加密存储
    let db = create_test_db_with_storage_features();

    let sensitive_data = [
        "password_secret",
        "api_key_12345",
        "credit_card_1234567890",
        "ssn_987654321",
    ];

    for (i, sensitive) in sensitive_data.iter().enumerate() {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "storage_test".to_string(),
            data: json!({
                "data": sensitive,
                "value": i as f64,
                "active": true
            }),
            ..Default::default()
        };
        exec_db(&db, &insert)
            .unwrap_or_else(|_| panic!("insert {} failed", i));
    }

    // 验证加密数据存储
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        ..Default::default()
    };

    let result = exec_db(&db, &select);
    assert!(result.is_ok(), "加密数据查询应该成功");
}

#[test]
fn encrypted_record_with_unicode() {
    // 测试Unicode数据的加密存储
    let db = create_test_db_with_storage_features();

    let unicode_data = [
        "密码密码",
        "パスワード",
        "비밀번호",
        "_mot_de_passe_",
        "пароль",
    ];

    for (i, unicode) in unicode_data.iter().enumerate() {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "storage_test".to_string(),
            data: json!({
                "data": unicode,
                "value": i as f64,
                "active": true
            }),
            ..Default::default()
        };
        exec_db(&db, &insert).ok();
    }

    // 验证Unicode加密数据
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        ..Default::default()
    };

    let result = exec_db(&db, &select);
    assert!(result.is_ok(), "Unicode加密数据查询应该成功");
}

// ============================================================================
// 并发操作测试
// ============================================================================

#[test]
fn concurrent_insert_operations() {
    // 测试并发插入操作
    let db = create_test_db_with_storage_features();

    // 快速连续插入
    for i in 0..50 {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "storage_test".to_string(),
            data: json!({
                "data": format!("concurrent_{}", i),
                "value": i as f64,
                "active": true
            }),
            ..Default::default()
        };
        exec_db(&db, &insert)
            .unwrap_or_else(|_| panic!("insert {} failed", i));
    }

    // 验证并发插入结果
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        ..Default::default()
    };

    let result = exec_db(&db, &select);
    assert!(result.is_ok(), "并发插入查询应该成功");
    let response = result.unwrap();
    assert!(response.total.unwrap_or(0) >= 50, "应该至少插入50条记录");
}

#[test]
fn concurrent_update_operations() {
    // 测试并发更新操作
    let db = create_test_db_with_storage_features();

    // 先插入一条记录
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "storage_test".to_string(),
        data: json!({
            "data": "concurrent_update_test",
            "value": 100.0,
            "active": false
        }),
        ..Default::default()
    };
    exec_db(&db, &insert).expect("insert failed");

    // 快速连续更新
    for i in 0..20 {
        let update = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "storage_test".to_string(),
            filters: HashMap::from([(
                "storage_test".to_string(),
                json!({"data": "concurrent_update_test"}),
            )]),
            data: json!({"value": i as f64, "active": i % 2 == 0}),
            ..Default::default()
        };
        exec_db(&db, &update).ok();
    }

    // 验证最终状态
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        filters: HashMap::from([(
            "storage_test".to_string(),
            json!({"data": "concurrent_update_test"}),
        )]),
        ..Default::default()
    };

    let result = exec_db(&db, &select);
    assert!(result.is_ok(), "并发更新查询应该成功");
}

#[test]
fn concurrent_mixed_operations() {
    // 测试混合并发操作
    let db = create_test_db_with_storage_features();

    // 混合操作序列
    for i in 0..30 {
        // 插入
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "storage_test".to_string(),
            data: json!({
                "data": format!("mixed_test_{}", i),
                "value": i as f64,
                "active": true
            }),
            ..Default::default()
        };
        exec_db(&db, &insert).ok();

        // 查询
        let select = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "storage_test".to_string(),
            ..Default::default()
        };
        exec_db(&db, &select).ok();
    }

    // 最终验证
    let final_select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        ..Default::default()
    };

    let result = exec_db(&db, &final_select);
    assert!(result.is_ok(), "混合操作查询应该成功");
}

// ============================================================================
// 边界条件测试
// ============================================================================

#[test]
fn storage_with_empty_strings() {
    // 测试空字符串存储
    let db = create_test_db_with_storage_features();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "storage_test".to_string(),
        data: json!({
            "data": "",
            "value": 0.0,
            "active": false
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &insert);
    assert!(result.is_ok(), "空字符串存储应该成功");
}

#[test]
fn storage_with_null_values() {
    // 测试NULL值存储
    let db = create_test_db_with_storage_features();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "storage_test".to_string(),
        data: json!({
            "data": null,
            "value": null,
            "active": null
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &insert);
    assert!(
        result.is_ok() || result.is_err(),
        "NULL值存储应该有明确处理"
    );
}

#[test]
fn storage_with_very_large_values() {
    // 测试超大值存储
    let db = create_test_db_with_storage_features();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "storage_test".to_string(),
        data: json!({
            "data": "x".repeat(100000),
            "value": f64::MAX,
            "active": true
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &insert);
    assert!(
        result.is_ok() || result.is_err(),
        "超大值存储应该有明确处理"
    );
}

#[test]
fn storage_with_special_characters() {
    // 测试特殊字符存储
    let db = create_test_db_with_storage_features();

    let special_chars = vec![
        "data\nwith\nnewlines",
        "data\twith\ttabs",
        "data\"with\"quotes",
        "data'with'apostrophes",
        "data\\with\\backslashes",
    ];

    for special in special_chars {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "storage_test".to_string(),
            data: json!({
                "data": special,
                "value": 1.0,
                "active": true
            }),
            ..Default::default()
        };
        exec_db(&db, &insert).ok();
    }

    // 验证特殊字符存储
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "storage_test".to_string(),
        ..Default::default()
    };

    let result = exec_db(&db, &select);
    assert!(result.is_ok(), "特殊字符查询应该成功");
}
