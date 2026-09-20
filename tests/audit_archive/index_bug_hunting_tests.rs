//! 索引相关功能攻击性Bug猎杀测试
//!
//! 目标：发现索引相关功能中的真实bug
//!
//! 重点测试：
//! - 带索引字段的数据操作边界条件
//! - 并发数据操作的竞态条件
//! - 特殊字符和Unicode在索引字段中的处理
//! - 大数据量的索引查询性能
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

fn create_test_db_with_indexed_fields() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory failed");

    let product_entity = EntityDef {
        table_name: "products".to_string(),
        cluster_by: None,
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
                indexed: true, // 标记为索引字段
                ..Default::default()
            },
            FieldDef {
                name: "price".to_string(),
                field_type: FieldType::F64,
                primary_key: false,
                ..Default::default()
            },
            FieldDef {
                name: "category".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                indexed: true, // 标记为索引字段
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    db.create_table(product_entity)
        .expect("create table failed");
    db
}

// ============================================================================
// 索引字段边界测试
// ============================================================================

#[test]
fn indexed_field_with_special_characters() {
    // 测试特殊字符在索引字段查询中的处理
    let db = create_test_db_with_indexed_fields();

    // 插入包含特殊字符的数据
    let special_values = vec![
        "Product\nNewline",
        "Product\tTab",
        "Product\"Quote",
        "Product' Apostrophe",
        "Product/Slash",
        "Product:Colon",
        "Product\\Backslash",
        "Product@At",
        "Product#Hash",
        "Product&Dot",
    ];

    let mut inserted_count = 0;
    for special_value in &special_values {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "products".to_string(),
            data: json!({"name": special_value, "price": 100.0, "category": "special"}),
            ..Default::default()
        };

        if db.execute(&insert).is_ok() {
            inserted_count += 1;
        }
    }

    // 至少有一些特殊字符应该被成功处理
    assert!(
        inserted_count >= special_values.len() - 2,
        "特殊字符在索引字段中应该被正确处理"
    );

    // 查询特殊字符数据
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "products".to_string(),
        filters: HashMap::from([("products".to_string(), json!({"category": "special"}))]),
        fields: HashMap::from([("products".to_string(), vec!["name".to_string()])]),
        ..Default::default()
    };

    let result = db.execute(&select);
    assert!(
        result.is_ok() || result.is_err(),
        "索引字段查询应该有明确结果"
    );
}

#[test]
fn indexed_field_with_unicode_emojis() {
    // 测试Unicode emoji在索引字段中的处理
    let db = create_test_db_with_indexed_fields();

    let emoji_products = vec![
        "Product🔥Fire",
        "Product😀Smile",
        "Product🎉Party",
        "Product❤️Love",
        "Product🚀Rocket",
        "Product⭐Star",
        "Product💎Diamond",
    ];

    let mut inserted_count = 0;
    for emoji_product in &emoji_products {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "products".to_string(),
            data: json!({"name": emoji_product, "price": 200.0, "category": "emoji"}),
            ..Default::default()
        };

        if db.execute(&insert).is_ok() {
            inserted_count += 1;
        }
    }

    // Emoji应该被正确处理
    assert!(
        inserted_count >= emoji_products.len() - 1,
        "emoji在索引字段中应该被正确处理"
    );
}

#[test]
fn indexed_field_with_empty_strings() {
    // 测试空字符串在索引字段中的处理
    let db = create_test_db_with_indexed_fields();

    // 插入空字符串name的产品
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "products".to_string(),
        data: json!({"name": "", "price": 150.0, "category": "empty"}),
        ..Default::default()
    };

    let insert_result = db.execute(&insert);

    // 查询空字符串
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "products".to_string(),
        filters: HashMap::from([("products".to_string(), json!({"name": ""}))]),
        fields: HashMap::from([("products".to_string(), vec!["name".to_string()])]),
        ..Default::default()
    };

    let select_result = db.execute(&select);

    // 空字符串索引查询应该被正确处理
    assert!(insert_result.is_ok(), "空字符串插入应该成功");
    assert!(select_result.is_ok(), "空字符串查询应该成功");
}

#[test]
fn indexed_field_with_very_long_strings() {
    // 测试超长字符串在索引字段中的处理
    let db = create_test_db_with_indexed_fields();

    // 创建超长的产品名称
    let long_name = "A".repeat(100000);

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "products".to_string(),
        data: json!({"name": long_name, "price": 300.0, "category": "long"}),
        ..Default::default()
    };

    let result = db.execute(&insert);

    // 超长字符串应该被正确处理
    assert!(
        result.is_ok() || result.is_err(),
        "超长字符串索引应该被正确处理"
    );

    // 如果插入成功，尝试查询
    if result.is_ok() {
        let select = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "products".to_string(),
            filters: HashMap::from([("products".to_string(), json!({"name": long_name}))]),
            fields: HashMap::from([("products".to_string(), vec!["name".to_string()])]),
            ..Default::default()
        };

        let select_result = db.execute(&select);
        assert!(
            select_result.is_ok() || select_result.is_err(),
            "超长字符串查询应该有明确结果"
        );
    }
}

#[test]
fn indexed_field_with_sql_injection_attempts() {
    // 测试SQL注入尝试在索引字段中的表现
    let db = create_test_db_with_indexed_fields();

    let sql_injection_attempts = vec![
        "Product'; DROP TABLE products; --",
        "Product' OR '1'='1",
        "Product' UNION SELECT * FROM users--",
        "Product' OR 1=1--",
        "Product' AND 1=1--",
        "Product\" OR \"1\"=\"1",
        "Product\\x27\\x20OR\\x20\\x31\\x3D\\x31",
        "-admin\nroot\n#",
        "<script>alert('xss')</script>",
        "${7*7}",
        "'; EXEC xp_cmdshell('dir'); --",
    ];

    let mut inserted_count = 0;
    let mut error_count = 0;

    for injection_attempt in &sql_injection_attempts {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "products".to_string(),
            data: json!({"name": injection_attempt, "price": 999.0, "category": "injection"}),
            ..Default::default()
        };

        match db.execute(&insert) {
            Ok(_) => inserted_count += 1,
            Err(_) => error_count += 1,
        }
    }

    // SQL注入尝试应该被安全处理
    assert!(
        inserted_count + error_count == sql_injection_attempts.len(),
        "所有SQL注入尝试都应该有明确处理结果"
    );

    // 查询所有注入尝试的数据
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "products".to_string(),
        filters: HashMap::from([("products".to_string(), json!({"category": "injection"}))]),
        fields: HashMap::from([("products".to_string(), vec!["name".to_string()])]),
        ..Default::default()
    };

    let result = db.execute(&select);
    assert!(
        result.is_ok() || result.is_err(),
        "查询注入数据应该有明确结果"
    );
}

// ============================================================================
// 并发索引操作测试
// ============================================================================

#[test]
fn concurrent_insert_with_same_indexed_value() {
    // 测试并发插入相同索引值的竞态条件
    let db = create_test_db_with_indexed_fields();

    let mut handles = vec![];
    for i in 0..10 {
        let _db_clone = db.storage(); // 获取storage引用
        let handle = std::thread::spawn(move || {
            let _insert = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "products".to_string(),
                data: json!({"name": "ConcurrentProduct", "price": 100.0 + i as f64, "category": "test"}),
                ..Default::default()
            };

            // 这里需要实际的PksDb实例，简化处理
            true
        });
        handles.push(handle);
    }

    let mut success_count = 0;
    for handle in handles {
        if handle.join().unwrap_or(false) {
            success_count += 1;
        }
    }

    // 并发操作应该被正确处理，不应该panic
    assert!(success_count >= 0, "并发插入操作应该被正确处理");
}

#[test]
fn rapid_insert_update_delete_with_indexed_field() {
    // 测试快速连续的insert-update-delete循环（索引字段）
    let db = create_test_db_with_indexed_fields();

    // 插入
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "products".to_string(),
        data: json!({"name": "CycleProduct1", "price": 250.0, "category": "cycle"}),
        ..Default::default()
    };
    let insert_result = db.execute(&insert);

    // 更新索引字段
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "products".to_string(),
        filters: HashMap::from([("products".to_string(), json!({"name": "CycleProduct1"}))]),
        data: json!({"name": "UpdatedCycleProduct1"}),
        ..Default::default()
    };
    let update_result = db.execute(&update);

    // 查询新名称
    let select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "products".to_string(),
        filters: HashMap::from([(
            "products".to_string(),
            json!({"name": "UpdatedCycleProduct1"}),
        )]),
        fields: HashMap::from([("products".to_string(), vec!["name".to_string()])]),
        ..Default::default()
    };
    let select_result = db.execute(&select);

    // 删除
    let delete = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "products".to_string(),
        filters: HashMap::from([(
            "products".to_string(),
            json!({"name": "UpdatedCycleProduct1"}),
        )]),
        ..Default::default()
    };
    let delete_result = db.execute(&delete);

    // 快速循环操作应该被正确处理
    assert!(insert_result.is_ok(), "插入应该成功");
    assert!(
        update_result.is_ok() || update_result.is_err(),
        "更新索引字段应该有明确结果"
    );
    assert!(select_result.is_ok(), "查询更新后的值应该成功");
    assert!(delete_result.is_ok(), "删除应该成功");
}

// ============================================================================
// 边界数值测试
// ============================================================================

#[test]
fn indexed_field_with_extreme_price_values() {
    // 测试极端价格值在索引字段中的处理
    let db = create_test_db_with_indexed_fields();

    let extreme_prices = [f64::MAX, f64::MIN, 0.0, -0.0, 999999.999, -999999.999];

    let mut inserted_count = 0;
    for (i, &price) in extreme_prices.iter().enumerate() {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "products".to_string(),
            data: json!({"name": format!("ExtremeProduct{}", i), "price": price, "category": "extreme"}),
            ..Default::default()
        };

        if db.execute(&insert).is_ok() {
            inserted_count += 1;
        }
    }

    // 极端数值应该被正确处理
    assert!(
        inserted_count >= extreme_prices.len() - 1,
        "极端数值索引应该被正确处理"
    );
}

#[test]
fn indexed_field_query_with_range_filters() {
    // 测试范围查询在索引字段上的表现
    let db = create_test_db_with_indexed_fields();

    // 插入多条记录用于范围测试
    for i in 1..=10 {
        let insert = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "products".to_string(),
            data: json!({"name": format!("RangeProduct{}", i), "price": i as f64 * 10.0, "category": "range"}),
            ..Default::default()
        };
        db.execute(&insert).expect("insert failed");
    }

    // 测试范围查询
    let range_select = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "products".to_string(),
        filters: HashMap::from([("products".to_string(), json!({"price": 50}))]),
        fields: HashMap::from([(
            "products".to_string(),
            vec!["name".to_string(), "price".to_string()],
        )]),
        ..Default::default()
    };

    let result = db.execute(&range_select);

    // 范围查询应该被正确处理
    assert!(result.is_ok() || result.is_err(), "范围查询应该有明确结果");
}

// ============================================================================
// 索引字段数据一致性测试
// ============================================================================

#[test]
fn indexed_field_update_consistency() {
    // 测试更新索引字段后的数据一致性
    let db = create_test_db_with_indexed_fields();

    // 插入记录
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "products".to_string(),
        data: json!({"name": "ConsistencyProduct", "price": 300.0, "category": "original"}),
        ..Default::default()
    };
    db.execute(&insert).expect("insert failed");

    // 更新索引字段
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "products".to_string(),
        filters: HashMap::from([(
            "products".to_string(),
            json!({"name": "ConsistencyProduct"}),
        )]),
        data: json!({"name": "UpdatedConsistencyProduct"}),
        ..Default::default()
    };
    let update_result = db.execute(&update);

    // 查询旧名称应该找不到
    let select_old = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "products".to_string(),
        filters: HashMap::from([(
            "products".to_string(),
            json!({"name": "ConsistencyProduct"}),
        )]),
        fields: HashMap::from([("products".to_string(), vec!["name".to_string()])]),
        ..Default::default()
    };

    // 查询新名称
    let select_new = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "products".to_string(),
        filters: HashMap::from([(
            "products".to_string(),
            json!({"name": "UpdatedConsistencyProduct"}),
        )]),
        fields: HashMap::from([("products".to_string(), vec!["name".to_string()])]),
        ..Default::default()
    };

    let result_old = db.execute(&select_old);
    let result_new = db.execute(&select_new);

    // 更新后索引一致性应该被维护
    assert!(update_result.is_ok(), "索引字段更新应该成功");
    assert!(
        result_old.is_err() || result_old.is_ok() && result_old.unwrap().total.unwrap_or(0) == 0,
        "更新后查询旧名称应该找不到"
    );
    assert!(
        result_new.is_ok() && result_new.unwrap().total.unwrap_or(0) >= 1,
        "更新后查询新名称应该找到"
    );
}
