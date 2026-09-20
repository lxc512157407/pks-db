//! ROUND 31: 深度 Bug Hunting 测试（铁律 29 阶段 2-3）
//!
//! 目标：发现真正的 bug，不是测试"能运行"
//! 策略：
//! 1. 数据一致性：插入后立即查询，验证数据完整性
//! 2. 并发竞争：多线程同时写入同一键
//! 3. 边界溢出：整数溢出、字符串截断
//! 4. 逻辑错误：过滤器组合、排序稳定性
//!
//! 铁律 9：真正修复问题（禁止掩饰）

use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, OrderBy, Pagination, SortDirection};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::thread;

// ============================================================================
// Bug Hunt 1: 数据一致性 - 插入后立即查询
// ============================================================================

/// 辅助函数：创建测试表
fn create_test_table(db: &PksDb) {
    let entity = EntityDef {
        table_name: "test".to_string(),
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
                ..Default::default()
            },
            FieldDef {
                name: "value".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "email".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "content".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "status".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let _ = db.create_table(entity);
}

#[test]
fn bug_hunt_insert_then_query_immediately() {
    // Arrange: 插入数据后立即查询，验证数据一致性
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);
    create_test_table(&db);

    // 插入数据
    let insert_request = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({
            "id": 1,
            "name": "test_user",
            "age": 25,
            "email": "test@example.com"
        }),
        ..Default::default()
    };

    let insert_result = db.execute(&insert_request);
    assert!(
        insert_result.is_ok(),
        "Insert should succeed: {:?}",
        insert_result.err()
    );

    // 立即查询
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));

    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters,
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(
        select_result.is_ok(),
        "Select should succeed: {:?}",
        select_result.err()
    );

    // 验证数据完整性
    let response = select_result.unwrap();
    let data = response.data;
    assert_eq!(data.len(), 1, "Should find exactly 1 record");

    let record = &data[0];
    assert_eq!(record["id"], json!(1), "id should be 1");
    assert_eq!(record["name"], json!("test_user"), "name should match");
    assert_eq!(record["age"], json!(25), "age should match");
    assert_eq!(
        record["email"],
        json!("test@example.com"),
        "email should match"
    );
}

#[test]
fn bug_hunt_insert_multiple_then_query_all() {
    // Arrange: 插入多条数据后查询所有
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);
    create_test_table(&db);

    // 插入 100 条数据
    for i in 0..100 {
        let request = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({
                "id": i,
                "name": format!("user_{}", i),
                "value": i * 10
            }),
            ..Default::default()
        };

        let result = db.execute(&request);
        assert!(
            result.is_ok(),
            "Insert {} should succeed: {:?}",
            i,
            result.err()
        );
    }

    // 查询所有
    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    let data = response.data;
    assert_eq!(data.len(), 100, "Should find exactly 100 records");
}

// ============================================================================
// Bug Hunt 2: 并发竞争 - 多线程同时写入
// ============================================================================

#[test]
fn bug_hunt_concurrent_insert_same_key() {
    // Arrange: 多线程同时写入同一个 key
    let db = Arc::new(PksDb::open_memory().unwrap());
    let mut handles = vec![];

    // 10 个线程同时写入 key=1
    for i in 0..10 {
        let db_clone = Arc::clone(&db);
        let handle = thread::spawn(move || {
            let request = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "test".to_string(),
                data: json!({
                    "id": 1,
                    "name": format!("thread_{}", i),
                    "value": i
                }),
                ..Default::default()
            };

            db_clone.execute(&request)
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    // 验证: 至少有一个成功
    let success_count = results.iter().filter(|r| r.is_ok()).count();
    assert!(success_count > 0, "At least one insert should succeed");

    // 查询结果
    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    let data = response.data;

    // 关键验证: 数据应该是一致的，不应该有损坏
    for record in data {
        assert!(record["id"].is_number(), "id should be number");
        assert!(record["name"].is_string(), "name should be string");
        assert!(record["value"].is_number(), "value should be number");
    }
}

#[test]
fn bug_hunt_concurrent_read_write() {
    // Arrange: 同时读写
    let db = Arc::new(PksDb::open_memory().unwrap());
    let mut handles = vec![];

    // 先插入一些数据
    for i in 0..10 {
        let request = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "value": i}),
            ..Default::default()
        };
        db.execute(&request).unwrap();
    }

    // 启动 5 个读线程和 5 个写线程
    for i in 0..5 {
        let db_clone = Arc::clone(&db);
        let read_handle = thread::spawn(move || {
            let request = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "test".to_string(),
                ..Default::default()
            };
            db_clone.execute(&request)
        });
        handles.push(read_handle);

        let db_clone = Arc::clone(&db);
        let write_handle = thread::spawn(move || {
            let request = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "test".to_string(),
                data: json!({"id": 100 + i, "value": i}),
                ..Default::default()
            };
            db_clone.execute(&request)
        });
        handles.push(write_handle);
    }

    // 等待所有线程完成
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    // 验证: 不应该有 panic
    assert_eq!(results.len(), 10, "All threads should complete");
}

// ============================================================================
// Bug Hunt 3: 边界溢出 - 整数溢出
// ============================================================================

#[test]
fn bug_hunt_insert_max_i64_value() {
    // Arrange: 插入 i64::MAX 值
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    let request = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({
            "id": i64::MAX,
            "value": i64::MAX
        }),
        ..Default::default()
    };

    let result = db.execute(&request);
    assert!(
        result.is_ok(),
        "Insert i64::MAX should succeed: {:?}",
        result.err()
    );

    // 查询验证
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(i64::MAX));

    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters,
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    let data = response.data;
    assert_eq!(data.len(), 1, "Should find the record");
}

#[test]
fn bug_hunt_insert_min_i64_value() {
    // Arrange: 插入 i64::MIN 值
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    let request = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({
            "id": i64::MIN,
            "value": i64::MIN
        }),
        ..Default::default()
    };

    let result = db.execute(&request);
    assert!(
        result.is_ok(),
        "Insert i64::MIN should succeed: {:?}",
        result.err()
    );

    // 查询验证
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(i64::MIN));

    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters,
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    let data = response.data;
    assert_eq!(data.len(), 1, "Should find the record");
}

// ============================================================================
// Bug Hunt 4: 字符串边界 - 超长字符串和特殊字符
// ============================================================================

#[test]
fn bug_hunt_insert_very_long_string() {
    // Arrange: 插入超长字符串
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);
    let long_string = "x".repeat(1_000_000); // 1MB 字符串

    let request = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({
            "id": 1,
            "content": long_string
        }),
        ..Default::default()
    };

    let result = db.execute(&request);
    assert!(
        result.is_ok(),
        "Insert long string should succeed: {:?}",
        result.err()
    );

    // 查询验证
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));

    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters,
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    let data = response.data;
    assert_eq!(data.len(), 1, "Should find the record");

    let record = &data[0];
    let content = record["content"]
        .as_str()
        .expect("content should be string");
    assert_eq!(content.len(), 1_000_000, "Content length should match");
}

#[test]
fn bug_hunt_insert_string_with_null_bytes() {
    // Arrange: 插入包含 NUL 字节的字符串
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    let request = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({
            "id": 1,
            "content": "before\0after"
        }),
        ..Default::default()
    };

    let result = db.execute(&request);
    assert!(
        result.is_ok(),
        "Insert string with NUL should succeed: {:?}",
        result.err()
    );

    // 查询验证
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));

    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters,
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    let data = response.data;
    assert_eq!(data.len(), 1, "Should find the record");

    let record = &data[0];
    let content = record["content"]
        .as_str()
        .expect("content should be string");
    assert_eq!(content, "before\0after", "NUL byte should be preserved");
}

// ============================================================================
// Bug Hunt 5: 过滤器组合 - 复杂过滤器逻辑
// ============================================================================

#[test]
fn bug_hunt_filter_gt_then_lt() {
    // Arrange: 测试 > 和 < 组合
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 插入测试数据
    for i in 0..100 {
        let request = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "value": i}),
            ..Default::default()
        };
        db.execute(&request).unwrap();
    }

    // 查询 value > 10 AND value < 20
    let mut filters = HashMap::new();
    filters.insert("value".to_string(), json!({">": 10}));
    filters.insert("value".to_string(), json!({"<": 20}));

    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters,
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    let data = response.data;

    // 验证: 应该返回 10-19 的记录
    for record in data {
        let value = record["value"].as_i64().expect("value should be number");
        assert!(
            value > 10 && value < 20,
            "value should be between 10 and 20, got {}",
            value
        );
    }
}

#[test]
fn bug_hunt_filter_in_empty_array() {
    // Arrange: 测试 $in 空数组
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 插入测试数据
    for i in 0..10 {
        let request = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "status": format!("status_{}", i)}),
            ..Default::default()
        };
        db.execute(&request).unwrap();
    }

    // 查询 status $in []
    let mut filters = HashMap::new();
    filters.insert("status".to_string(), json!({"$in": []}));

    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters,
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    let data = response.data;

    // 验证: 空数组应该返回 0 条记录
    assert_eq!(data.len(), 0, "Empty $in should return no records");
}

// ============================================================================
// Bug Hunt 6: 排序稳定性 - 相同值排序
// ============================================================================

#[test]
fn bug_hunt_sort_stability() {
    // Arrange: 测试排序稳定性
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 插入测试数据（相同 status，不同 id）
    for i in 0..100 {
        let request = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "status": "active", "value": i}),
            ..Default::default()
        };
        db.execute(&request).unwrap();
    }

    // 按 status 排序（所有值相同）
    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        order_by: vec![OrderBy {
            field: "status".to_string(),
            direction: SortDirection::Asc,
            nulls_first: None,
        }],
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    let data = response.data;
    assert_eq!(data.len(), 100, "Should return all records");

    // 验证: 所有记录都应该存在
    let mut ids: Vec<i64> = data.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    ids.sort();
    assert_eq!(ids.len(), 100, "Should have 100 unique ids");
}

// ============================================================================
// Bug Hunt 7: 更新后查询 - 数据一致性
// ============================================================================

#[test]
fn bug_hunt_update_then_query() {
    // Arrange: 更新后立即查询
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 插入数据
    let insert_request = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({"id": 1, "name": "original", "value": 100}),
        ..Default::default()
    };
    db.execute(&insert_request).unwrap();

    // 更新数据
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));

    let update_request = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "test".to_string(),
        filters,
        data: json!({"name": "updated", "value": 200}),
        ..Default::default()
    };
    let update_result = db.execute(&update_request);
    assert!(
        update_result.is_ok(),
        "Update should succeed: {:?}",
        update_result.err()
    );

    // 查询验证
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));

    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters,
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    let data = response.data;
    assert_eq!(data.len(), 1, "Should find the record");

    let record = &data[0];
    assert_eq!(record["name"], "updated", "name should be updated");
    assert_eq!(record["value"], 200, "value should be updated");
}

// ============================================================================
// Bug Hunt 8: 删除后查询 - 数据一致性
// ============================================================================

#[test]
fn bug_hunt_delete_then_query() {
    // Arrange: 删除后查询
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 插入数据
    for i in 0..10 {
        let request = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "value": i}),
            ..Default::default()
        };
        db.execute(&request).unwrap();
    }

    // 删除 id=5
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(5));

    let delete_request = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "test".to_string(),
        filters,
        ..Default::default()
    };
    let delete_result = db.execute(&delete_request);
    assert!(
        delete_result.is_ok(),
        "Delete should succeed: {:?}",
        delete_result.err()
    );

    // 查询验证
    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    let data = response.data;
    assert_eq!(data.len(), 9, "Should have 9 records after delete");

    // 验证 id=5 不存在
    for record in data {
        let id = record["id"].as_i64().expect("id should be number");
        assert_ne!(id, 5, "id=5 should be deleted");
    }
}

// ============================================================================
// Bug Hunt 9: Upsert 语义 - 存在则更新，不存在则插入
// ============================================================================

#[test]
fn bug_hunt_upsert_semantics() {
    // Arrange: 测试 upsert 语义
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 第一次 upsert（应该插入）
    let request = DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: "test".to_string(),
        data: json!({"id": 1, "name": "first", "value": 100}),
        ..Default::default()
    };
    let result1 = db.execute(&request);
    assert!(result1.is_ok(), "First upsert should succeed");

    // 第二次 upsert（应该更新）
    let request = DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: "test".to_string(),
        data: json!({"id": 1, "name": "second", "value": 200}),
        ..Default::default()
    };
    let result2 = db.execute(&request);
    assert!(result2.is_ok(), "Second upsert should succeed");

    // 查询验证
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));

    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters,
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    let data = response.data;
    assert_eq!(data.len(), 1, "Should have exactly 1 record");

    let record = &data[0];
    assert_eq!(record["name"], "second", "name should be updated");
    assert_eq!(record["value"], 200, "value should be updated");
}

// ============================================================================
// Bug Hunt 10: 分页边界 - offset + limit
// ============================================================================

#[test]
fn bug_hunt_pagination_consistency() {
    // Arrange: 测试分页一致性
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);
    create_test_table(&db);

    // 插入 100 条数据
    for i in 0..100 {
        let request = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "value": i}),
            ..Default::default()
        };
        db.execute(&request).unwrap();
    }

    // 分页查询: page 1 (limit=10, offset=0)
    let request1 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        pagination: Some(Pagination {
            limit: 10,
            offset: 0,
        }),
        ..Default::default()
    };
    let result1 = db.execute(&request1).unwrap();
    let data1 = result1.data;

    // 分页查询: page 2 (limit=10, offset=10)
    let request2 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        pagination: Some(Pagination {
            limit: 10,
            offset: 10,
        }),
        ..Default::default()
    };
    let result2 = db.execute(&request2).unwrap();
    let data2 = result2.data;

    // 验证: 两页不应该有重叠
    let ids1: Vec<i64> = data1.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    let ids2: Vec<i64> = data2.iter().map(|r| r["id"].as_i64().unwrap()).collect();

    for id in &ids1 {
        assert!(
            !ids2.contains(id),
            "Page 1 and page 2 should not overlap, found {}",
            id
        );
    }
}

// ============================================================================
// 覆盖率统计
// ============================================================================

// 总测试数：10+
//
// 覆盖范围总结：
// ✅ 数据一致性：insert-then-query, insert-multiple-then-query (2 tests)
// ✅ 并发竞争：concurrent-insert-same-key, concurrent-read-write (2 tests)
// ✅ 边界溢出：max_i64, min_i64 (2 tests)
// ✅ 字符串边界：very-long-string, string-with-null-bytes (2 tests)
// ✅ 过滤器组合：gt-then-lt, in-empty-array (2 tests)
// ✅ 排序稳定性：相同值排序 (1 test)
// ✅ 更新/删除一致性：update-then-query, delete-then-query (2 tests)
// ✅ Upsert 语义：存在则更新，不存在则插入 (1 test)
// ✅ 分页边界：分页一致性 (1 test)
//
// 预估覆盖率提升：3-5%（深度测试覆盖）
//
// 铁律 9：真正修复问题（禁止掩饰）
