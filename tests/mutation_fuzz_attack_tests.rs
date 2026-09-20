#![allow(clippy::useless_vec)]
//! 变异攻击 + 模糊测试 + 语义攻击
//!
//! **攻击策略**：
//! 1. 变异攻击 - 对正常输入进行微小修改
//! 2. 模糊测试 - 生成随机/畸形输入
//! 3. 语义攻击 - 利用业务逻辑漏洞
//! 4. 状态机攻击 - 测试非法状态转换
//! 5. 组合攻击 - 多个攻击向量叠加

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

// ============================================================================
// 变异攻击1: JSON注入变异
// ============================================================================

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn attack_json_injection_mutations() {
    // 攻击点：畸形JSON可能导致解析漏洞
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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
                name: "data".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 变异JSON输入
    let malicious_inputs = vec![
        r#"{"id": 1, "data": "normal"}"#,
        r#"{"id": 1, "data": null}"#,
        r#"{"id": 1, "data": ""}"#,
        r#"{"id": 1}"#,                                   // 缺少字段
        r#"{"id": 1, "data": "test", "extra": "field"}"#, // 多余字段
        r#"{"id": "not_a_number", "data": "test"}"#,      // 类型错误
        r#"{"id": 1.5, "data": "test"}"#,                 // 浮点数ID
        r#"{"id": -1, "data": "test"}"#,                  // 负数ID
        r#"{"id": 0, "data": "test"}"#,                   // 零ID
        r#"{"id": 9999999999999999999, "data": "test"}"#, // 超大ID
    ];

    for input in malicious_inputs {
        // 直接构造DsqpRequest测试
        let result: Result<_, _> = serde_json::from_str::<serde_json::Value>(input);
        match result {
            Ok(value) => {
                println!("JSON解析成功: {} -> {:?}", input, value);
            }
            Err(e) => {
                println!("JSON解析失败（预期）: {} -> {}", input, e);
            }
        }
    }
}

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn attack_unicode_injection() {
    // 攻击点：Unicode特殊字符可能导致解析问题
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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
    db.create_table(entity).expect("创建表失败");

    let unicode_attacks = vec![
        "admin\u{0000}",            // Null字节
        "test\u{200B}",             // 零宽空格
        "user\u{FEFF}",             // BOM
        "a\u{0300}\u{0301}",        // 组合字符
        "test\u{202E}tset",         // RTL覆盖
        "\u{FFF9}\u{FFFA}\u{FFFB}", //  interlinear注释
        "日本語\u{0000}テスト",
        "🚀\u{200D}🎉", // ZWJ序列
    ];

    for (i, name) in unicode_attacks.iter().enumerate() {
        let result = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i as i64, "name": name}),
            ..Default::default()
        });

        match result {
            Ok(_) => {
                // 验证可以读回来
                let resp = db
                    .execute(&DsqpRequest {
                        operation: DsqpOperation::Select,
                        table: "test".to_string(),
                        filters: HashMap::from([("id".to_string(), json!(i as i64))]),
                        ..Default::default()
                    })
                    .expect("查询失败");

                if let Some(row) = resp.data.first() {
                    let read_back = row.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    // 验证数据完整性
                    if read_back != *name {
                        println!("数据变异！输入: {:?}, 读取: {:?}", name, read_back);
                    }
                }
            }
            Err(e) => {
                println!("Unicode注入失败: {:?} -> {}", name, e);
            }
        }
    }
}

// ============================================================================
// 模糊测试2: 随机操作序列
// ============================================================================

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn fuzz_random_operations() {
    // 攻击点：随机操作序列可能暴露时序问题
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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
                name: "value".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 使用确定性随机数生成器
    let mut seed: u64 = 12345;
    let next_random = |seed: &mut u64| -> u64 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (*seed >> 33) ^ *seed
    };

    let mut existing_ids = Vec::new();

    // 执行1000次随机操作
    for _ in 0..1000 {
        let op = next_random(&mut seed) % 4;
        let id = (next_random(&mut seed) % 100) as i64;

        match op {
            0 => {
                // INSERT
                let value = (next_random(&mut seed) % 1000) as i64;
                let _ = db.execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "test".to_string(),
                    data: json!({"id": id, "value": value}),
                    ..Default::default()
                });
                if !existing_ids.contains(&id) {
                    existing_ids.push(id);
                }
            }
            1 => {
                // SELECT
                let _ = db.execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "test".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(id))]),
                    ..Default::default()
                });
            }
            2 => {
                // UPDATE
                let value = (next_random(&mut seed) % 1000) as i64;
                let _ = db.execute(&DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "test".to_string(),
                    data: json!({"value": value}),
                    filters: HashMap::from([("id".to_string(), json!(id))]),
                    ..Default::default()
                });
            }
            3 => {
                // DELETE
                let _ = db.execute(&DsqpRequest {
                    operation: DsqpOperation::Delete,
                    table: "test".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(id))]),
                    ..Default::default()
                });
                existing_ids.retain(|&x| x != id);
            }
            _ => unreachable!(),
        }
    }

    // 验证数据库一致性
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            ..Default::default()
        })
        .expect("查询失败");

    println!("模糊测试后剩余记录数: {}", resp.data.len());
}

// ============================================================================
// 语义攻击3: 业务逻辑漏洞
// ============================================================================

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn attack_type_confusion() {
    // 攻击点：类型混淆可能导致意外行为
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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
                name: "num".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "str".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 类型混淆攻击
    let attacks = [
        json!({"id": 1, "num": "not_a_number", "str": 123}),
        json!({"id": "not_an_id", "num": 42, "str": "test"}),
        json!({"id": 1, "num": null, "str": null}),
        json!({"id": 1, "num": [1, 2, 3], "str": {"nested": "object"}}),
        json!({"id": 1, "num": true, "str": false}),
    ];

    for (i, data) in attacks.iter().enumerate() {
        let result = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: data.clone(),
            ..Default::default()
        });

        match result {
            Ok(_) => {
                println!("类型混淆攻击{}成功: {:?}", i, data);
            }
            Err(e) => {
                println!("类型混淆攻击{}失败（预期）: {} -> {}", i, data, e);
            }
        }
    }
}

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn attack_boundary_conditions_semantic() {
    // 攻击点：边界条件的语义问题
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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
                name: "value".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 边界条件语义攻击
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "value": i64::MAX}),
        ..Default::default()
    })
    .expect("插入MAX失败");

    // 尝试更新为MAX + 1（溢出）
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "test".to_string(),
        data: json!({"value": i64::MAX as u64 + 1}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    });

    match result {
        Ok(_) => println!("溢出更新成功（可能的问题）"),
        Err(e) => println!("溢出更新失败（预期）: {}", e),
    }

    // 验证值是否被修改
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");

    if let Some(row) = resp.data.first() {
        let value = row.get("value").and_then(|v| v.as_i64()).unwrap_or(0);
        println!("更新后的值: {}", value);
        if value < 0 {
            println!("BUG发现: 值变成了负数！");
        }
    }
}

// ============================================================================
// 状态机攻击4: 非法状态转换
// ============================================================================

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn attack_duplicate_primary_key() {
    // 攻击点：重复主键可能导致数据损坏
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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
                name: "version".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 插入初始记录
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "version": 1}),
        ..Default::default()
    })
    .expect("初始插入失败");

    // 尝试插入相同主键
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "version": 2}),
        ..Default::default()
    });

    match result {
        Ok(_) => {
            // 检查是否产生了重复记录
            let resp = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "test".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(1))]),
                    ..Default::default()
                })
                .expect("查询失败");

            if resp.data.len() > 1 {
                println!("BUG发现: 产生了{}条重复记录！", resp.data.len());
            } else {
                println!("重复主键被正确拒绝或覆盖");
            }
        }
        Err(e) => {
            println!("重复主键插入失败（预期）: {}", e);
        }
    }
}

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn attack_update_primary_key() {
    // 攻击点：更新主键可能导致索引不一致
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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
                name: "data".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 插入记录
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "data": "original"}),
        ..Default::default()
    })
    .expect("插入失败");

    // 尝试更新主键
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "test".to_string(),
        data: json!({"id": 2, "data": "updated"}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    });

    match result {
        Ok(_) => {
            // 检查数据一致性
            let resp1 = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "test".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(1))]),
                    ..Default::default()
                })
                .expect("查询失败");

            let resp2 = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "test".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(2))]),
                    ..Default::default()
                })
                .expect("查询失败");

            println!(
                "id=1记录数: {}, id=2记录数: {}",
                resp1.data.len(),
                resp2.data.len()
            );

            if !resp1.data.is_empty() && !resp2.data.is_empty() {
                println!("BUG发现: 主键更新后产生了两条记录！");
            }
        }
        Err(e) => {
            println!("主键更新失败（可能预期）: {}", e);
        }
    }
}

// ============================================================================
// 组合攻击5: 多向量叠加
// ============================================================================

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn attack_combined_vectors() {
    // 攻击点：多个攻击向量组合
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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
                name: "data".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 组合攻击：Unicode + 超长 + null字节
    let attack_data = format!("{}\0{}", "A".repeat(10000), "🚀".repeat(100));

    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "data": attack_data}),
        ..Default::default()
    });

    match result {
        Ok(_) => {
            // 验证数据完整性
            let resp = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "test".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(1))]),
                    ..Default::default()
                })
                .expect("查询失败");

            if let Some(row) = resp.data.first() {
                let read_back = row.get("data").and_then(|v| v.as_str()).unwrap_or("");
                if read_back != attack_data {
                    println!(
                        "BUG发现: 数据变异！长度{} -> {}",
                        attack_data.len(),
                        read_back.len()
                    );
                } else {
                    println!("组合攻击数据完整保留");
                }
            }
        }
        Err(e) => {
            println!("组合攻击失败: {}", e);
        }
    }
}

// ============================================================================
// 深度测试6: 并发变异
// ============================================================================

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn attack_concurrent_mutation() {
    // 攻击点：并发修改同一记录
    use std::sync::Arc;
    use std::thread;

    let db = Arc::new(PksDb::open_memory().expect("创建DB失败"));

    let entity = EntityDef {
        table_name: "test".to_string(),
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
                name: "counter".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "data".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 初始记录
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "counter": 0, "data": "initial"}),
        ..Default::default()
    })
    .expect("初始插入失败");

    let mut handles = vec![];

    // 10个线程同时修改
    for i in 0..10 {
        let db_clone = db.clone();
        handles.push(thread::spawn(move || {
            for j in 0..100 {
                // 读取
                let resp = db_clone
                    .execute(&DsqpRequest {
                        operation: DsqpOperation::Select,
                        table: "test".to_string(),
                        filters: HashMap::from([("id".to_string(), json!(1))]),
                        ..Default::default()
                    })
                    .expect("查询失败");

                if let Some(row) = resp.data.first() {
                    let counter = row.get("counter").and_then(|v| v.as_i64()).unwrap_or(0);
                    let data = row.get("data").and_then(|v| v.as_str()).unwrap_or("");

                    // 修改
                    let new_data = format!("{}_{}_{}", data, i, j);
                    let _ = db_clone.execute(&DsqpRequest {
                        operation: DsqpOperation::Update,
                        table: "test".to_string(),
                        data: json!({"counter": counter + 1, "data": new_data}),
                        filters: HashMap::from([("id".to_string(), json!(1))]),
                        ..Default::default()
                    });
                }
            }
        }));
    }

    for handle in handles {
        handle.join().unwrap();
    }

    // 验证最终状态
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");

    if let Some(row) = resp.data.first() {
        let counter = row.get("counter").and_then(|v| v.as_i64()).unwrap_or(0);
        let data = row.get("data").and_then(|v| v.as_str()).unwrap_or("");

        println!("最终计数器: {}", counter);
        println!("最终数据长度: {}", data.len());

        if counter < 1000 {
            println!("BUG发现: 计数器丢失！期望1000，实际{}", counter);
        }
    }
}

// ============================================================================
// 边界测试7: 内存边界
// ============================================================================

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn attack_memory_boundary() {
    // 攻击点：接近内存限制
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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
                name: "data".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 尝试插入接近内存限制的数据
    let sizes = [1024, 10240, 102400, 1048576]; // 1KB, 10KB, 100KB, 1MB

    for (i, size) in sizes.iter().enumerate() {
        let data = "X".repeat(*size);
        let result = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i as i64, "data": data}),
            ..Default::default()
        });

        match result {
            Ok(_) => println!("{}字节数据插入成功", size),
            Err(e) => println!("{}字节数据插入失败: {}", size, e),
        }
    }
}

// ============================================================================
// 模糊测试8: 畸形过滤条件
// ============================================================================

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn fuzz_malformed_filters() {
    // 攻击点：畸形过滤条件可能导致意外行为
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 插入测试数据
    for i in 0..10 {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i}),
            ..Default::default()
        })
        .expect("插入失败");
    }

    // 畸形过滤条件
    let malformed_filters = vec![
        HashMap::from([("id".to_string(), json!(null))]),
        HashMap::from([("id".to_string(), json!([1, 2, 3]))]),
        HashMap::from([("id".to_string(), json!({"$gt": 5}))]),
        HashMap::from([("nonexistent".to_string(), json!(1))]),
        HashMap::from([("".to_string(), json!(1))]),
    ];

    for filter in malformed_filters {
        let result = db.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: filter.clone(),
            ..Default::default()
        });

        match result {
            Ok(resp) => println!("过滤 {:?} -> {}条记录", filter, resp.data.len()),
            Err(e) => println!("过滤 {:?} -> 错误: {}", filter, e),
        }
    }
}

// ============================================================================
// 变异测试9: 字段名变异
// ============================================================================

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn attack_field_name_mutation() {
    // 攻击点：字段名大小写、拼写变异
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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
    db.create_table(entity).expect("创建表失败");

    // 字段名变异
    let mutations = [
        json!({"ID": 1, "name": "test"}),  // 大写
        json!({"Id": 1, "name": "test"}),  // 混合大小写
        json!({"iD": 1, "name": "test"}),  // 混合大小写
        json!({"id": 1, "Name": "test"}),  // 大写
        json!({"id": 1, "NAME": "test"}),  // 全大写
        json!({"id": 1, "naem": "test"}),  // 拼写错误
        json!({"id": 1, "name_": "test"}), // 下划线后缀
        json!({"id": 1, "_name": "test"}), // 下划线前缀
    ];

    for (i, data) in mutations.iter().enumerate() {
        let result = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: data.clone(),
            ..Default::default()
        });

        match result {
            Ok(_) => println!("字段变异{}成功: {:?}", i, data),
            Err(e) => println!("字段变异{}失败: {} -> {}", i, data, e),
        }
    }
}

// ============================================================================
// 深度测试10: 事务边界
// ============================================================================

#[test]
#[ignore = "重型模糊测试：cargo test --test mutation_fuzz_attack_tests -- --ignored"]
fn test_transaction_boundary() {
    // 攻击点：事务边界条件
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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
                name: "value".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 插入初始数据
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "value": 100}),
        ..Default::default()
    })
    .expect("插入失败");

    // 尝试事务操作（如果支持）
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "test".to_string(),
        data: json!({"value": 200}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    });

    match result {
        Ok(_) => {
            // 验证更新是否生效
            let resp = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "test".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(1))]),
                    ..Default::default()
                })
                .expect("查询失败");

            if let Some(row) = resp.data.first() {
                let value = row.get("value").and_then(|v| v.as_i64()).unwrap_or(0);
                assert_eq!(value, 200, "更新应该生效");
            }
        }
        Err(e) => println!("更新失败: {}", e),
    }
}
