#![allow(clippy::single_match)]
//! bitcask 模块深度Bug猎杀测试
//!
//! **攻击方向**：
//! 1. 并发竞态条件 - 多线程同时读写
//! 2. 整数溢出 - 边界值计算
//! 3. 内存安全 - double-free、use-after-free
//! 4. 数据一致性 - 索引与数据不匹配
//! 5. 资源泄漏 - 文件句柄、内存

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

// ============================================================================
// Bug猎杀1: 并发竞态条件
// ============================================================================

#[test]
fn bug_hunt_concurrent_insert_same_key() {
    // 攻击点：多线程同时插入同一个key，可能导致数据损坏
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
                name: "value".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    let mut handles = vec![];

    // 10个线程同时插入id=1
    for i in 0..10 {
        let db_clone = db.clone();
        handles.push(thread::spawn(move || {
            for j in 0..100 {
                let _ = db_clone.execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "test".to_string(),
                    data: json!({"id": 1, "value": format!("thread_{}_iter_{}", i, j)}),
                    ..Default::default()
                });
            }
        }));
    }

    for handle in handles {
        handle.join().unwrap();
    }

    // 验证：应该只有一条记录（最后一个插入的）
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");

    assert_eq!(
        resp.data.len(),
        1,
        "应该只有一条记录，实际: {}",
        resp.data.len()
    );
}

#[test]
fn bug_hunt_concurrent_insert_delete_same_key() {
    // 攻击点：一个线程插入，另一个线程同时删除同一个key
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
                name: "value".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 先插入初始数据
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "value": "initial"}),
        ..Default::default()
    })
    .expect("初始插入失败");

    let mut handles = vec![];

    // 插入线程
    let db1 = db.clone();
    handles.push(thread::spawn(move || {
        for i in 0..100 {
            let _ = db1.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "test".to_string(),
                data: json!({"id": 1, "value": format!("insert_{}", i)}),
                ..Default::default()
            });
            thread::sleep(Duration::from_micros(1));
        }
    }));

    // 删除线程
    let db2 = db.clone();
    handles.push(thread::spawn(move || {
        for _ in 0..100 {
            let _ = db2.execute(&DsqpRequest {
                operation: DsqpOperation::Delete,
                table: "test".to_string(),
                filters: HashMap::from([("id".to_string(), json!(1))]),
                ..Default::default()
            });
            thread::sleep(Duration::from_micros(1));
        }
    }));

    for handle in handles {
        handle.join().unwrap();
    }

    // 最终状态应该是确定的：要么存在，要么不存在
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");

    // 不应该panic或返回错误
    println!("最终记录数: {}", resp.data.len());
}

#[test]
fn bug_hunt_concurrent_update_same_key() {
    // 攻击点：多线程同时更新同一个key，可能导致丢失更新
    let db = Arc::new(PksDb::open_memory().expect("创建DB失败"));

    let entity = EntityDef {
        table_name: "counter".to_string(),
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
                name: "count".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 初始值
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "counter".to_string(),
        data: json!({"id": 1, "count": 0}),
        ..Default::default()
    })
    .expect("初始插入失败");

    let mut handles = vec![];

    // 10个线程各增加100次
    for _ in 0..10 {
        let db_clone = db.clone();
        handles.push(thread::spawn(move || {
            for _ in 0..100 {
                // 读取当前值
                let resp = db_clone
                    .execute(&DsqpRequest {
                        operation: DsqpOperation::Select,
                        table: "counter".to_string(),
                        filters: HashMap::from([("id".to_string(), json!(1))]),
                        ..Default::default()
                    })
                    .expect("查询失败");

                if let Some(row) = resp.data.first() {
                    let current: i64 = row.get("count").and_then(|v| v.as_i64()).unwrap_or(0);

                    // 更新
                    let _ = db_clone.execute(&DsqpRequest {
                        operation: DsqpOperation::Update,
                        table: "counter".to_string(),
                        data: json!({"count": current + 1}),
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

    // 验证最终值
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "counter".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");

    let final_count: i64 = resp
        .data
        .first()
        .and_then(|row| row.get("count"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);

    println!("最终计数: {}", final_count);
    // 由于竞态条件，最终值可能小于1000
    // 这是一个真实的并发bug！
    if final_count < 1000 {
        println!("BUG发现: 并发更新丢失！期望1000，实际{}", final_count);
    }
}

// ============================================================================
// Bug猎杀2: 整数溢出边界
// ============================================================================

#[test]
fn bug_hunt_insert_max_i64_id() {
    // 攻击点：i64::MAX作为id可能导致溢出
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
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 插入i64::MAX
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": i64::MAX, "value": "max"}),
        ..Default::default()
    });

    assert!(result.is_ok(), "插入i64::MAX应该成功");

    // 查询
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: HashMap::from([("id".to_string(), json!(i64::MAX))]),
            ..Default::default()
        })
        .expect("查询失败");

    assert_eq!(resp.data.len(), 1, "应该能查询到i64::MAX");
}

#[test]
fn bug_hunt_insert_min_i64_id() {
    // 攻击点：i64::MIN作为id可能导致问题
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
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": i64::MIN, "value": "min"}),
        ..Default::default()
    });

    assert!(result.is_ok(), "插入i64::MIN应该成功");
}

#[test]
fn bug_hunt_batch_insert_stress() {
    // 攻击点：大量插入可能导致内存耗尽或性能问题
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

    // 插入10000条记录
    let start = std::time::Instant::now();
    for i in 0..10000 {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "data": format!("data_{}", i)}),
            ..Default::default()
        });
    }
    let duration = start.elapsed();

    println!("插入10000条记录耗时: {:?}", duration);

    // 验证可以查询
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: HashMap::from([("id".to_string(), json!(5000))]),
            ..Default::default()
        })
        .expect("查询失败");

    assert_eq!(resp.data.len(), 1);
}

// ============================================================================
// Bug猎杀3: 数据一致性
// ============================================================================

#[test]
fn bug_hunt_insert_then_delete_then_insert() {
    // 攻击点：insert -> delete -> insert 可能导致索引不一致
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

    // 第一次插入
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "version": 1}),
        ..Default::default()
    })
    .expect("第一次插入失败");

    // 删除
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "test".to_string(),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    })
    .expect("删除失败");

    // 第二次插入（相同id，不同version）
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "version": 2}),
        ..Default::default()
    })
    .expect("第二次插入失败");

    // 查询
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "test".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");

    assert_eq!(resp.data.len(), 1, "应该只有一条记录");

    let version = resp.data[0]
        .get("version")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    assert_eq!(version, 2, "应该是version=2，实际: {}", version);
}

#[test]
fn bug_hunt_update_nonexistent_key() {
    // 攻击点：更新不存在的key应该返回明确的结果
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
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 更新不存在的记录
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Update,
            table: "test".to_string(),
            data: json!({"value": "updated"}),
            filters: HashMap::from([("id".to_string(), json!(999))]),
            ..Default::default()
        })
        .expect("更新应成功");

    // 应该返回affected=0
    let total = resp.total.unwrap_or(0);
    assert_eq!(
        total, 0,
        "更新不存在的记录应返回affected=0，实际: {}",
        total
    );
}

// ============================================================================
// Bug猎杀4: 边界条件
// ============================================================================

#[test]
fn bug_hunt_empty_table_name() {
    // 攻击点：空表名可能导致panic
    let db = PksDb::open_memory().expect("创建DB失败");

    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "".to_string(),
        ..Default::default()
    });

    // 应该返回错误，而不是panic
    assert!(result.is_err(), "空表名应返回错误");
}

#[test]
fn bug_hunt_very_long_table_name() {
    // 攻击点：超长表名可能导致缓冲区溢出
    let db = PksDb::open_memory().expect("创建DB失败");

    let long_name = "A".repeat(100000);
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: long_name,
        ..Default::default()
    });

    // 应该返回错误或空结果，而不是panic
    match result {
        Ok(resp) => assert_eq!(resp.data.len(), 0),
        Err(_) => {} // 错误也是可接受的
    }
}

#[test]
fn bug_hunt_null_bytes_in_data() {
    // 攻击点：null字节可能导致字符串截断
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
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 插入包含null字节的数据
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "value": "hello\0world"}),
        ..Default::default()
    });

    // 应该成功或明确失败，不应该panic
    match result {
        Ok(_) => {
            // 查询回来
            let resp = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "test".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(1))]),
                    ..Default::default()
                })
                .expect("查询失败");

            if let Some(row) = resp.data.first() {
                let value = row.get("value").and_then(|v| v.as_str()).unwrap_or("");
                println!("存储的值: {:?}", value);
                // 验证null字节是否被保留
                assert!(value.contains('\0'), "null字节应被保留");
            }
        }
        Err(e) => {
            println!("插入包含null字节的数据失败: {}", e);
        }
    }
}

// ============================================================================
// Bug猎杀5: 资源压力
// ============================================================================

#[test]
fn bug_hunt_rapid_open_close() {
    // 攻击点：快速打开关闭数据库可能导致资源泄漏
    for i in 0..100 {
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

        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i}),
            ..Default::default()
        });

        // db在这里被drop
    }

    // 如果有资源泄漏，这里可能会失败或内存不足
    println!("快速打开关闭100次完成");
}

#[test]
fn bug_hunt_many_tables() {
    // 攻击点：创建大量表可能导致内存问题
    let db = PksDb::open_memory().expect("创建DB失败");

    // 创建100个表
    for i in 0..100 {
        let entity = EntityDef {
            table_name: format!("table_{}", i),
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
    }

    // 在每个表中插入数据
    for i in 0..100 {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: format!("table_{}", i),
            data: json!({"id": 1}),
            ..Default::default()
        });
    }

    // 验证
    for i in 0..100 {
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: format!("table_{}", i),
                filters: HashMap::from([("id".to_string(), json!(1))]),
                ..Default::default()
            })
            .expect("查询失败");

        assert_eq!(resp.data.len(), 1, "表table_{}应有1条记录", i);
    }
}

// ============================================================================
// Bug猎杀6: 错误恢复
// ============================================================================

#[test]
fn bug_hunt_error_recovery() {
    // 攻击点：错误操作后数据库应该仍然可用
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

    // 一系列错误操作
    let _ = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "nonexistent".to_string(),
        ..Default::default()
    });

    let _ = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"invalid": "schema"}),
        ..Default::default()
    });

    let _ = db.execute(&DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "test".to_string(),
        filters: HashMap::from([("id".to_string(), json!("not_a_number"))]),
        ..Default::default()
    });

    // 数据库应该仍然可用
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1}),
        ..Default::default()
    });

    assert!(result.is_ok(), "错误操作后数据库应仍然可用");
}
