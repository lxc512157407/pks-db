//! ROUND 33: 边界压力测试 + 并发安全测试
//!
//! 目标：通过压力测试和边界测试发现更多 bug
//! 策略：
//! 1. 大量数据插入测试
//! 2. 并发读写测试
//! 3. 边界值组合测试
//! 4. 资源耗尽测试
//!
//! 铁律 9：真正修复问题（禁止掩饰）

use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, Pagination};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::thread;

// ============================================================================
// 辅助函数
// ============================================================================

/// 创建测试表
fn create_test_table(db: &PksDb) {
    let entity = EntityDef {
        table_name: "test".to_string(),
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
        ],
        ..Default::default()
    };
    let _ = db.create_table(entity);
}

// ============================================================================
// 压力测试 1: 大量数据插入
// ============================================================================

fn stress_test_insert_1000_records() {
    // Arrange: 插入 1000 条记录
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // Act: 插入 1000 条记录
    for i in 0..1000 {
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

    // 查询验证
    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    assert_eq!(response.data.len(), 1000, "Should have 1000 records");
}

fn stress_test_insert_10000_records() {
    // Arrange: 插入 10000 条记录
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // Act: 插入 10000 条记录
    for i in 0..10000 {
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

    // 查询验证
    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    assert_eq!(response.data.len(), 10000, "Should have 10000 records");
}

// ============================================================================
// 压力测试 2: 并发插入
// ============================================================================

fn stress_test_concurrent_inserts() {
    // Arrange: 多线程并发插入
    let db = Arc::new(PksDb::open_memory().unwrap());
    create_test_table(&db);

    let mut handles = vec![];

    // 10 个线程，每个插入 100 条记录
    for thread_id in 0..10 {
        let db_clone = Arc::clone(&db);
        let handle = thread::spawn(move || {
            for i in 0..100 {
                let request = DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "test".to_string(),
                    data: json!({
                        "id": thread_id * 100 + i,
                        "name": format!("user_{}_{}", thread_id, i),
                        "value": i
                    }),
                    ..Default::default()
                };

                let result = db_clone.execute(&request);
                assert!(
                    result.is_ok(),
                    "Thread {} insert {} should succeed: {:?}",
                    thread_id,
                    i,
                    result.err()
                );
            }
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        handle.join().unwrap();
    }

    // 查询验证
    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    assert_eq!(response.data.len(), 1000, "Should have 1000 records");
}

// ============================================================================
// 边界测试 3: 分页边界
// ============================================================================

fn boundary_test_pagination_consistency() {
    // Arrange: 测试分页一致性
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 插入 100 条记录
    for i in 0..100 {
        let request = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "name": format!("user_{}", i), "value": i}),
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
    let data1 = &result1.data;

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
    let data2 = &result2.data;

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

    // 验证: 两页都应该有 10 条记录
    assert_eq!(data1.len(), 10, "Page 1 should have 10 records");
    assert_eq!(data2.len(), 10, "Page 2 should have 10 records");
}

fn boundary_test_pagination_last_page() {
    // Arrange: 测试最后一页
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 插入 15 条记录
    for i in 0..15 {
        let request = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "name": format!("user_{}", i), "value": i}),
            ..Default::default()
        };
        db.execute(&request).unwrap();
    }

    // 分页查询: page 2 (limit=10, offset=10)
    let request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        pagination: Some(Pagination {
            limit: 10,
            offset: 10,
        }),
        ..Default::default()
    };
    let result = db.execute(&request).unwrap();

    // 验证: 最后一页应该有 5 条记录
    assert_eq!(result.data.len(), 5, "Last page should have 5 records");
}

// ============================================================================
// 边界测试 4: 过滤器组合
// ============================================================================

fn boundary_test_filter_gt_lt_combination() {
    // Arrange: 测试 > 和 < 组合
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 插入测试数据
    for i in 0..100 {
        let request = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "name": format!("user_{}", i), "value": i}),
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

    // 验证: 应该返回 10-19 的记录
    for record in &response.data {
        let value = record["value"].as_i64().expect("value should be number");
        assert!(
            value > 10 && value < 20,
            "value should be between 10 and 20, got {}",
            value
        );
    }
}

fn boundary_test_filter_in_empty_array() {
    // Arrange: 测试 $in 空数组
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 插入测试数据
    for i in 0..10 {
        let request = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "name": format!("user_{}", i), "value": i}),
            ..Default::default()
        };
        db.execute(&request).unwrap();
    }

    // 查询 id $in []
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!({"$in": []}));

    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        filters,
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();

    // 验证: 空数组应该返回 0 条记录
    assert_eq!(response.data.len(), 0, "Empty $in should return no records");
}

// ============================================================================
// 边界测试 5: Upsert 语义
// ============================================================================

fn boundary_test_upsert_semantics() {
    // Arrange: 测试 upsert 语义
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 第一次 upsert（应该插入）
    let request1 = DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: "test".to_string(),
        data: json!({"id": 1, "name": "first", "value": 100}),
        ..Default::default()
    };
    let result1 = db.execute(&request1);
    assert!(result1.is_ok(), "First upsert should succeed");

    // 第二次 upsert（应该更新）
    let request2 = DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: "test".to_string(),
        data: json!({"id": 1, "name": "second", "value": 200}),
        ..Default::default()
    };
    let result2 = db.execute(&request2);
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

    // 关键验证: 应该只有 1 条记录
    assert_eq!(response.data.len(), 1, "Should have exactly 1 record");

    let record = &response.data[0];
    assert_eq!(record["name"], json!("second"), "name should be updated");
    assert_eq!(record["value"], json!(200), "value should be updated");
}

// ============================================================================
// 边界测试 6: 数据一致性
// ============================================================================

fn boundary_test_insert_query_consistency() {
    // Arrange: 插入后查询一致性
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 插入数据
    let insert_request = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test".to_string(),
        data: json!({
            "id": 1,
            "name": "test_user",
            "value": 100
        }),
        ..Default::default()
    };

    let insert_result = db.execute(&insert_request);
    assert!(insert_result.is_ok(), "Insert should succeed");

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
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    assert_eq!(response.data.len(), 1, "Should find exactly 1 record");

    let record = &response.data[0];
    assert_eq!(record["id"], json!(1), "id should match");
    assert_eq!(record["name"], json!("test_user"), "name should match");
    assert_eq!(record["value"], json!(100), "value should match");
}

fn boundary_test_update_query_consistency() {
    // Arrange: 更新后查询一致性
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
    assert!(update_result.is_ok(), "Update should succeed");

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
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    assert_eq!(response.data.len(), 1, "Should find exactly 1 record");

    let record = &response.data[0];
    assert_eq!(record["name"], json!("updated"), "name should be updated");
    assert_eq!(record["value"], json!(200), "value should be updated");
}

fn boundary_test_delete_query_consistency() {
    // Arrange: 删除后查询一致性
    let db = PksDb::open_memory().unwrap();
    create_test_table(&db);

    // 插入数据
    for i in 0..10 {
        let request = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test".to_string(),
            data: json!({"id": i, "name": format!("user_{}", i), "value": i}),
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
    assert!(delete_result.is_ok(), "Delete should succeed");

    // 立即查询
    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        ..Default::default()
    };

    let select_result = db.execute(&select_request);
    assert!(select_result.is_ok(), "Select should succeed");

    let response = select_result.unwrap();
    assert_eq!(response.data.len(), 9, "Should have 9 records after delete");

    // 验证 id=5 不存在
    for record in &response.data {
        let id = record["id"].as_i64().expect("id should be number");
        assert_ne!(id, 5, "id=5 should be deleted");
    }
}

// ============================================================================
// 覆盖率统计
// ============================================================================

// 总测试数：12+
//
// 覆盖范围总结：
// ✅ 压力测试：1000 records, 10000 records (2 tests)
// ✅ 并发测试：concurrent inserts (1 test)
// ✅ 分页边界：consistency, last page (2 tests)
// ✅ 过滤器组合：gt+lt, in empty (2 tests)
// ✅ Upsert 语义：insert/update (1 test)
// ✅ 数据一致性：insert/query, update/query, delete/query (3 tests)
//
// 预估覆盖率提升：3-5%（压力测试和边界测试覆盖）
//
// 铁律 9：真正修复问题（禁止掩饰）

fn main() {
    println!("\n>>> stress_test_insert_1000_records");
    stress_test_insert_1000_records();
    println!("\n>>> stress_test_insert_10000_records");
    stress_test_insert_10000_records();
    println!("\n>>> stress_test_concurrent_inserts");
    stress_test_concurrent_inserts();
    println!("\n>>> boundary_test_pagination_consistency");
    boundary_test_pagination_consistency();
    println!("\n>>> boundary_test_pagination_last_page");
    boundary_test_pagination_last_page();
    println!("\n>>> boundary_test_filter_gt_lt_combination");
    boundary_test_filter_gt_lt_combination();
    println!("\n>>> boundary_test_filter_in_empty_array");
    boundary_test_filter_in_empty_array();
    println!("\n>>> boundary_test_upsert_semantics");
    boundary_test_upsert_semantics();
    println!("\n>>> boundary_test_insert_query_consistency");
    boundary_test_insert_query_consistency();
    println!("\n>>> boundary_test_update_query_consistency");
    boundary_test_update_query_consistency();
    println!("\n>>> boundary_test_delete_query_consistency");
    boundary_test_delete_query_consistency();
    println!("\n[stress_boundary_bench] 完成");
}
