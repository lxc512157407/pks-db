//! 极限爆破测试 - 挖掘深层Bug
//!
//! **攻击策略**：
//! 1. 内存压力 - 大量数据直到OOM
//! 2. 并发风暴 - 100+线程同时操作
//! 3. 死锁检测 - 循环等待
//! 4. 资源耗尽 - 文件描述符、内存
//! 5. 极端值 - NaN、Infinity、负零
//! 6. 恶意输入 - 超长字符串、特殊字符
//! 7. 快速创建销毁 - 资源泄漏检测

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

// ============================================================================
// 爆破1: 内存压力测试
// ============================================================================

fn blast_memory_pressure_insert_until_oom() {
    // 攻击点：不断插入直到内存耗尽
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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

    let mut count = 0;
    let big_data = "X".repeat(1024 * 1024); // 1MB

    // 插入直到失败
    loop {
        let result = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": count, "data": big_data}),
            ..Default::default()
        });

        match result {
            Ok(_) => {
                count += 1;
                if count % 100 == 0 {
                    println!("已插入 {} MB", count);
                }
            }
            Err(e) => {
                println!("插入失败（预期行为）: {}，已插入 {} 条", e, count);
                break;
            }
        }

        // 安全阀：最多插入10GB
        if count > 10000 {
            println!("安全阀触发：已插入10GB，停止测试");
            break;
        }
    }

    // 验证数据库仍然可用
    let resp = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters: HashMap::from([("id".to_string(), json!(0))]),
        ..Default::default()
    });

    assert!(resp.is_ok(), "OOM后数据库应仍然可用");
}

fn blast_many_small_inserts() {
    // 攻击点：大量小插入可能导致碎片
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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

    let start = Instant::now();

    // 插入100万条记录
    for i in 0..1_000_000 {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "value": i % 1000}),
            ..Default::default()
        });
    }

    let duration = start.elapsed();
    println!("插入100万条记录耗时: {:?}", duration);

    // 验证随机查询
    for i in [0, 500_000, 999_999] {
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "test".to_string(),
                filters: HashMap::from([("id".to_string(), json!(i))]),
                ..Default::default()
            })
            .expect("查询失败");

        assert_eq!(resp.data.len(), 1, "id={}应存在", i);
    }
}

// ============================================================================
// 爆破2: 并发风暴测试
// ============================================================================

fn blast_100_threads_concurrent_insert() {
    // 攻击点：100个线程同时插入，测试并发极限
    let db = Arc::new(PksDb::open_memory().expect("创建DB失败"));

    let entity = EntityDef {
        table_name: "test".to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "thread_id".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "iteration".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    let barrier = Arc::new(Barrier::new(100));
    let mut handles = vec![];

    // 100个线程，每个插入100条
    for thread_id in 0..100 {
        let db_clone = db.clone();
        let barrier_clone = barrier.clone();

        handles.push(thread::spawn(move || {
            // 等待所有线程就绪
            barrier_clone.wait();

            for iter in 0..100 {
                let global_id = thread_id * 1000 + iter;
                let _ = db_clone.execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "test".to_string(),
                    data: json!({
                        "id": global_id,
                        "thread_id": thread_id,
                        "iteration": iter
                    }),
                    ..Default::default()
                });
            }
        }));
    }

    for handle in handles {
        handle.join().unwrap();
    }

    // 验证总数
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            ..Default::default()
        })
        .expect("查询失败");

    println!("100线程并发插入后总记录数: {}", resp.data.len());
    // 由于并发，可能有重复插入失败，但不应该panic
}

fn blast_concurrent_read_write_mixed() {
    // 攻击点：读写混合并发，测试一致性
    let db = Arc::new(PksDb::open_memory().expect("创建DB失败"));

    let entity = EntityDef {
        table_name: "test".to_string(),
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
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 初始化10条记录
    for i in 0..10 {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "counter": 0}),
            ..Default::default()
        })
        .expect("初始化失败");
    }

    let mut handles = vec![];

    // 50个写线程
    for i in 0..50 {
        let db_clone = db.clone();
        handles.push(thread::spawn(move || {
            for j in 0..100 {
                let id = (i + j) % 10;
                let _ = db_clone.execute(&DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "test".to_string(),
                    data: json!({"counter": j}),
                    filters: HashMap::from([("id".to_string(), json!(id))]),
                    ..Default::default()
                });
            }
        }));
    }

    // 50个读线程
    for _ in 0..50 {
        let db_clone = db.clone();
        handles.push(thread::spawn(move || {
            for _ in 0..100 {
                let id = rand::random::<i64>() % 10;
                let _ = db_clone.execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "test".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(id))]),
                    ..Default::default()
                });
            }
        }));
    }

    for handle in handles {
        handle.join().unwrap();
    }

    // 验证数据库一致性
    for i in 0..10 {
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "test".to_string(),
                filters: HashMap::from([("id".to_string(), json!(i))]),
                ..Default::default()
            })
            .expect("查询失败");

        assert_eq!(resp.data.len(), 1, "id={}应存在且唯一", i);
    }
}

// ============================================================================
// 爆破3: 快速创建销毁
// ============================================================================

fn blast_rapid_db_create_drop() {
    // 攻击点：快速创建销毁数据库，检测资源泄漏
    let start = Instant::now();

    for i in 0..1000 {
        let db = PksDb::open_memory().expect("创建DB失败");

        let entity = EntityDef {
            table_name: "test".to_string(),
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

        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i}),
            ..Default::default()
        });

        // db在这里被drop
    }

    let duration = start.elapsed();
    println!("快速创建销毁1000次耗时: {:?}", duration);

    // 如果有资源泄漏，内存会持续增长
    // 这里我们只验证不panic
}

fn blast_rapid_table_create_drop() {
    // 攻击点：快速创建销毁表，检测元数据泄漏
    let db = PksDb::open_memory().expect("创建DB失败");

    for i in 0..1000 {
        let entity = EntityDef {
            table_name: format!("temp_table_{}", i),
            fields: vec![FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            }],
            ..Default::default()
        };

        let _ = db.create_table(entity);

        // 插入数据
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: format!("temp_table_{}", i),
            data: json!({"id": 1}),
            ..Default::default()
        });

        // 注意：没有drop table API，所以表会一直存在
    }

    println!("创建1000个表完成");
}

// ============================================================================
// 爆破4: 极端值测试
// ============================================================================

fn blast_insert_nan_infinity_values() {
    // 攻击点：NaN和Infinity可能导致比较运算异常
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "float_val".to_string(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 尝试插入各种特殊浮点值
    let special_values = vec![
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        0.0,
        -0.0,
        f64::MIN,
        f64::MAX,
        f64::EPSILON,
    ];

    for (i, val) in special_values.iter().enumerate() {
        let result = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i as i64, "float_val": val}),
            ..Default::default()
        });

        match result {
            Ok(_) => println!("插入成功: {} = {}", i, val),
            Err(e) => println!("插入失败（可能预期）: {} = {}，错误: {}", i, val, e),
        }
    }
}

fn blast_insert_very_long_strings() {
    // 攻击点：超长字符串可能导致缓冲区溢出
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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

    // 尝试插入不同长度的字符串
    let lengths = vec![0, 1, 255, 256, 1024, 65535, 65536, 1048576]; // 1MB

    for (i, len) in lengths.iter().enumerate() {
        let data = "A".repeat(*len);
        let result = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i as i64, "data": data}),
            ..Default::default()
        });

        match result {
            Ok(_) => println!("插入成功: {}字节字符串", len),
            Err(e) => println!("插入失败: {}字节字符串，错误: {}", len, e),
        }
    }
}

fn blast_insert_special_characters() {
    // 攻击点：特殊字符可能导致解析错误
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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

    let special_strings = vec![
        "",
        "\0",
        "\n",
        "\r\n",
        "\t",
        "\"",
        "'",
        "\\",
        "/",
        "<script>alert('xss')</script>",
        "'; DROP TABLE test; --",
        "日本語テスト",
        "🚀🎉🎊",
        "\x00\x01\x02\x03",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    ];

    for (i, data) in special_strings.iter().enumerate() {
        let result = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i as i64, "data": data}),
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
                    let read_back = row.get("data").and_then(|v| v.as_str()).unwrap_or("");
                    assert_eq!(read_back, *data, "数据不匹配: {:?}", data);
                }
            }
            Err(e) => println!("插入失败（可能预期）: {:?}，错误: {}", data, e),
        }
    }
}

// ============================================================================
// 爆破5: 批量操作压力
// ============================================================================

fn blast_large_batch_select() {
    // 攻击点：大量记录的查询可能耗尽内存
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "group_id".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 插入10000条记录
    for i in 0..10000 {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "group_id": i % 10}),
            ..Default::default()
        });
    }

    // 查询所有记录
    let start = Instant::now();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            ..Default::default()
        })
        .expect("查询失败");
    let duration = start.elapsed();

    println!(
        "查询10000条记录耗时: {:?}，返回{}条",
        duration,
        resp.data.len()
    );
    assert_eq!(resp.data.len(), 10000);
}

fn blast_complex_filter_query() {
    // 攻击点：复杂过滤条件可能导致性能问题
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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

    // 插入数据
    for i in 0..1000 {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "value": i % 100}),
            ..Default::default()
        });
    }

    // 复杂过滤：多个OR条件
    let complex_filter = json!({
        "$or": [
            {"value": {"$gt": 90}},
            {"value": {"$lt": 10}},
            {"value": {"$eq": 50}}
        ]
    });

    let start = Instant::now();
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters: HashMap::from([("complex".to_string(), complex_filter)]),
        ..Default::default()
    });
    let duration = start.elapsed();

    println!("复杂过滤查询耗时: {:?}", duration);
    // 不管成功失败，都不应该panic
}

// ============================================================================
// 爆破6: 删除压力测试
// ============================================================================

fn blast_insert_delete_cycle() {
    // 攻击点：反复插入删除可能导致碎片或泄漏
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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

    let big_data = "X".repeat(10000); // 10KB

    // 100轮插入删除
    for round in 0..100 {
        // 插入100条
        for i in 0..100 {
            let _ = db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "test".to_string(),
                data: json!({"id": round * 100 + i, "data": big_data}),
                ..Default::default()
            });
        }

        // 删除所有
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "test".to_string(),
            filters: HashMap::from([("id".to_string(), json!(round * 100))]),
            ..Default::default()
        });
    }

    // 验证数据库仍然可用
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            ..Default::default()
        })
        .expect("查询失败");

    println!("100轮插入删除后剩余记录数: {}", resp.data.len());
}

// ============================================================================
// 爆破7: 边界ID值
// ============================================================================

fn blast_boundary_id_values() {
    // 攻击点：边界ID值可能导致溢出
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    let boundary_ids = vec![i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX];

    for id in boundary_ids {
        let result = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": id, "value": format!("val_{}", id)}),
            ..Default::default()
        });

        assert!(result.is_ok(), "插入id={}应该成功", id);

        // 验证可以查询
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "test".to_string(),
                filters: HashMap::from([("id".to_string(), json!(id))]),
                ..Default::default()
            })
            .expect("查询失败");

        assert_eq!(resp.data.len(), 1, "id={}应存在", id);
    }
}

// ============================================================================
// 爆破8: 快速连续操作
// ============================================================================

fn blast_rapid_operations() {
    // 攻击点：快速连续操作可能暴露时序问题
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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

    // 快速执行10000次操作
    let start = Instant::now();
    for i in 0..10000 {
        match i % 4 {
            0 => {
                let _ = db.execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "test".to_string(),
                    data: json!({"id": i / 4}),
                    ..Default::default()
                });
            }
            1 => {
                let _ = db.execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "test".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(i / 4))]),
                    ..Default::default()
                });
            }
            2 => {
                let _ = db.execute(&DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "test".to_string(),
                    data: json!({"id": i / 4 + 1000}),
                    filters: HashMap::from([("id".to_string(), json!(i / 4))]),
                    ..Default::default()
                });
            }
            3 => {
                let _ = db.execute(&DsqpRequest {
                    operation: DsqpOperation::Delete,
                    table: "test".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(i / 4))]),
                    ..Default::default()
                });
            }
            _ => unreachable!(),
        }
    }
    let duration = start.elapsed();

    println!("10000次混合操作耗时: {:?}", duration);
}

// ============================================================================
// 爆破9: 错误恢复压力
// ============================================================================

fn blast_error_recovery_stress() {
    // 攻击点：大量错误操作后数据库应仍然可用
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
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

    // 1000次错误操作
    for i in 0..1000 {
        // 查询不存在的表
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: format!("nonexistent_{}", i),
            ..Default::default()
        });

        // 插入无效数据
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"invalid_field": i}),
            ..Default::default()
        });

        // 更新不存在的记录
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Update,
            table: "test".to_string(),
            data: json!({"id": i}),
            filters: HashMap::from([("id".to_string(), json!(i + 1000000))]),
            ..Default::default()
        });
    }

    // 验证数据库仍然可用
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1}),
        ..Default::default()
    });

    assert!(result.is_ok(), "1000次错误操作后数据库应仍然可用");
}

// ============================================================================
// 爆破10: 混合类型压力
// ============================================================================

fn blast_mixed_type_operations() {
    // 攻击点：混合不同类型的操作可能暴露类型转换问题
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "test".to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "str_val".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "int_val".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "float_val".to_string(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 插入各种类型
    for i in 0..100 {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({
                "id": i,
                "str_val": format!("str_{}", i),
                "int_val": i * 100,
                "float_val": i as f64 * 1.5
            }),
            ..Default::default()
        });
    }

    // 更新各种类型
    for i in 0..100 {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Update,
            table: "test".to_string(),
            data: json!({
                "str_val": format!("updated_{}", i),
                "int_val": i * 200,
                "float_val": i as f64 * 2.5
            }),
            filters: HashMap::from([("id".to_string(), json!(i))]),
            ..Default::default()
        });
    }

    // 验证
    for i in 0..100 {
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "test".to_string(),
                filters: HashMap::from([("id".to_string(), json!(i))]),
                ..Default::default()
            })
            .expect("查询失败");

        assert_eq!(resp.data.len(), 1);
    }
}

fn main() {
    println!("\n>>> blast_many_small_inserts");
    blast_many_small_inserts();
    println!("\n>>> blast_100_threads_concurrent_insert");
    blast_100_threads_concurrent_insert();
    println!("\n>>> blast_concurrent_read_write_mixed");
    blast_concurrent_read_write_mixed();
    println!("\n>>> blast_rapid_db_create_drop");
    blast_rapid_db_create_drop();
    println!("\n>>> blast_rapid_table_create_drop");
    blast_rapid_table_create_drop();
    println!("\n>>> blast_insert_nan_infinity_values");
    blast_insert_nan_infinity_values();
    println!("\n>>> blast_insert_very_long_strings");
    blast_insert_very_long_strings();
    println!("\n>>> blast_insert_special_characters");
    blast_insert_special_characters();
    println!("\n>>> blast_large_batch_select");
    blast_large_batch_select();
    println!("\n>>> blast_complex_filter_query");
    blast_complex_filter_query();
    println!("\n>>> blast_insert_delete_cycle");
    blast_insert_delete_cycle();
    println!("\n>>> blast_boundary_id_values");
    blast_boundary_id_values();
    println!("\n>>> blast_rapid_operations");
    blast_rapid_operations();
    println!("\n>>> blast_error_recovery_stress");
    blast_error_recovery_stress();
    println!("\n>>> blast_mixed_type_operations");
    blast_mixed_type_operations();
    println!("\n[stress_blast_bench] 完成");
}
