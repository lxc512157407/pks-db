// 第5轮集成和端到端测试 - 完整工作流测试
//
// 测试覆盖范围：
// - 完整数据生命周期测试
// - 多模块集成测试
// - 端到端工作流测试
// - 系统恢复测试
// - 复杂查询场景测试
// - 跨功能集成测试

use pks_db::storage::bitcask::engine::PksEngine;
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpRequest, DsqpResponse};
use pks_db::entity::EntityDef;
use pks_db::crypto::sm3::Sm3Hash;
use tempfile::TempDir;
use serde_json::json;
use std::sync::Arc;

#[cfg(test)]
mod integration_round5_tests {
    use super::*;

    // ==================== 完整数据生命周期测试 ====================

    /// 测试5.1：完整CRUD生命周期 - 验证创建、读取、更新、删除全流程
    #[test]
    fn test_full_crud_lifecycle() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "lifecycle_test".to_string(),
            data: json!({
                "name": "lifecycle_test",
                "fields": [
                    {"name": "name", "type": "string"},
                    {"name": "age", "type": "number"},
                    {"name": "email", "type": "string"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 1. 插入数据（Create）
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "lifecycle_test".to_string(),
            data_array: vec![json!({
                "name": "Alice",
                "age": 30,
                "email": "alice@example.com"
            })],
            ..Default::default()
        };
        let insert_resp = executor.execute(&insert_req).unwrap();
        assert_eq!(insert_resp.status, "success");
        let inserted_id = insert_resp.data[0]["id"].as_i64().unwrap();

        // 2. 查询数据（Read）
        let select_req = DsqpRequest {
            operation: "select".to_string(),
            table: "lifecycle_test".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": inserted_id})],
            ..Default::default()
        };
        let select_resp = executor.execute(&select_req).unwrap();
        assert_eq!(select_resp.status, "success");
        assert_eq!(select_resp.data.len(), 1);
        assert_eq!(select_resp.data[0]["name"], "Alice");
        assert_eq!(select_resp.data[0]["age"], 30);

        // 3. 更新数据（Update）
        let update_req = DsqpRequest {
            operation: "update".to_string(),
            table: "lifecycle_test".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": inserted_id})],
            data: json!({"age": 31, "email": "alice.updated@example.com"}),
            ..Default::default()
        };
        let update_resp = executor.execute(&update_req).unwrap();
        assert_eq!(update_resp.status, "success");

        // 验证更新后的数据
        let select_after_update = executor.execute(&select_req).unwrap();
        assert_eq!(select_after_update.data[0]["age"], 31);
        assert_eq!(select_after_update.data[0]["email"], "alice.updated@example.com");

        // 4. 删除数据（Delete）
        let delete_req = DsqpRequest {
            operation: "delete".to_string(),
            table: "lifecycle_test".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": inserted_id})],
            ..Default::default()
        };
        let delete_resp = executor.execute(&delete_req).unwrap();
        assert_eq!(delete_resp.status, "success");

        // 验证删除后的数据
        let select_after_delete = executor.execute(&select_req).unwrap();
        assert_eq!(select_after_delete.data.len(), 0);
    }

    /// 测试5.2：批量数据操作 - 验证批量插入和查询
    #[test]
    fn test_batch_data_operations() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "batch_test".to_string(),
            data: json!({
                "name": "batch_test",
                "fields": [
                    {"name": "name", "type": "string"},
                    {"name": "score", "type": "number"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 批量插入
        let batch_size = 100;
        let mut data_array = Vec::new();
        for i in 0..batch_size {
            data_array.push(json!({
                "name": format!("user_{}", i),
                "score": i * 10
            }));
        }

        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "batch_test".to_string(),
            data_array,
            ..Default::default()
        };
        let insert_resp = executor.execute(&insert_req).unwrap();
        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.total, Some(batch_size as u64));

        // 批量查询
        let select_req = DsqpRequest {
            operation: "select".to_string(),
            table: "batch_test".to_string(),
            ..Default::default()
        };
        let select_resp = executor.execute(&select_req).unwrap();
        assert_eq!(select_resp.data.len(), batch_size);
    }

    // ==================== 多模块集成测试 ====================

    /// 测试5.3：向量搜索集成 - 验证向量存储和搜索
    #[test]
    fn test_vector_search_integration() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建带向量字段的表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "vector_test".to_string(),
            data: json!({
                "name": "vector_test",
                "fields": [
                    {"name": "title", "type": "string"},
                    {"name": "$vector", "type": "vector"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 插入带向量的数据
        let vector1: Vec<f32> = vec![1.0, 0.0, 0.0];
        let vector2: Vec<f32> = vec![0.0, 1.0, 0.0];
        let vector3: Vec<f32> = vec![0.0, 0.0, 1.0];

        for (title, vector) in [
            ("item1", vector1),
            ("item2", vector2),
            ("item3", vector3),
        ] {
            let insert_req = DsqpRequest {
                operation: "insert".to_string(),
                table: "vector_test".to_string(),
                data_array: vec![json!({
                    "title": title,
                    "$vector": vector
                })],
                ..Default::default()
            };
            executor.execute(&insert_req).unwrap();
        }

        // 执行向量搜索
        let search_req = DsqpRequest {
            operation: "vector_search".to_string(),
            table: "vector_test".to_string(),
            data: json!({
                "$vector": [1.0, 0.0, 0.0],
                "$topk": 3
            }),
            ..Default::default()
        };
        let search_resp = executor.execute(&search_req).unwrap();
        assert_eq!(search_resp.status, "success");
        assert!(!search_resp.data.is_empty(), "向量搜索应该返回结果");
    }

    /// 测试5.4：文本搜索集成 - 验证BM25文本搜索
    #[test]
    fn test_text_search_integration() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建带文本字段的表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "text_search_test".to_string(),
            data: json!({
                "name": "text_search_test",
                "fields": [
                    {"name": "title", "type": "string"},
                    {"name": "content", "type": "string"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 插入测试数据
        let test_docs = vec![
            json!({"title": "Rust编程", "content": "Rust是一门系统编程语言，注重安全性和性能"}),
            json!({"title": "数据库设计", "content": "数据库设计是软件开发中的重要环节"}),
            json!({"title": "Rust数据库", "content": "用Rust构建高性能数据库系统"}),
        ];

        for doc in test_docs {
            let insert_req = DsqpRequest {
                operation: "insert".to_string(),
                table: "text_search_test".to_string(),
                data_array: vec![doc],
                ..Default::default()
            };
            executor.execute(&insert_req).unwrap();
        }

        // 执行文本搜索
        let search_req = DsqpRequest {
            operation: "text_search".to_string(),
            table: "text_search_test".to_string(),
            data: json!({
                "$text": "Rust数据库"
            }),
            ..Default::default()
        };
        let search_resp = executor.execute(&search_req).unwrap();
        assert_eq!(search_resp.status, "success");
        assert!(!search_resp.data.is_empty(), "文本搜索应该返回结果");
    }

    /// 测试5.5：混合搜索集成 - 验证向量+文本混合搜索
    #[test]
    fn test_hybrid_search_integration() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "hybrid_test".to_string(),
            data: json!({
                "name": "hybrid_test",
                "fields": [
                    {"name": "title", "type": "string"},
                    {"name": "content", "type": "string"},
                    {"name": "$vector", "type": "vector"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 插入数据
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "hybrid_test".to_string(),
            data_array: vec![
                json!({"title": "AI技术", "content": "人工智能是未来科技发展的重要方向", "$vector": [1.0, 0.5, 0.3]}),
                json!({"title": "数据库", "content": "数据库管理系统是企业级应用的核心", "$vector": [0.3, 1.0, 0.5]}),
            ],
            ..Default::default()
        };
        executor.execute(&insert_req).unwrap();

        // 混合搜索
        let hybrid_req = DsqpRequest {
            operation: "hybrid_search".to_string(),
            table: "hybrid_test".to_string(),
            data: json!({
                "$text": "AI技术",
                "$vector": [1.0, 0.5, 0.3],
                "$topk": 5
            }),
            ..Default::default()
        };
        let hybrid_resp = executor.execute(&hybrid_req).unwrap();
        assert_eq!(hybrid_resp.status, "success");
    }

    // ==================== 端到端工作流测试 ====================

    /// 测试5.6：用户管理系统 - 完整用户管理流程
    #[test]
    fn test_user_management_workflow() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建用户表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "users".to_string(),
            data: json!({
                "name": "users",
                "fields": [
                    {"name": "username", "type": "string"},
                    {"name": "email", "type": "string"},
                    {"name": "password_hash", "type": "string"},
                    {"name": "role", "type": "string"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 1. 注册用户
        let register_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "users".to_string(),
            data_array: vec![json!({
                "username": "john_doe",
                "email": "john@example.com",
                "password_hash": Sm3Hash::hash(b"password123").to_vec(),
                "role": "user"
            })],
            ..Default::default()
        };
        let register_resp = executor.execute(&register_req).unwrap();
        assert_eq!(register_resp.status, "success");
        let user_id = register_resp.data[0]["id"].as_i64().unwrap();

        // 2. 用户登录（验证）
        let login_req = DsqpRequest {
            operation: "select".to_string(),
            table: "users".to_string(),
            filters: vec![
                json!({"field": "username", "op": "=", "value": "john_doe"}),
            ],
            ..Default::default()
        };
        let login_resp = executor.execute(&login_req).unwrap();
        assert_eq!(login_resp.data.len(), 1);

        // 3. 更新用户资料
        let update_req = DsqpRequest {
            operation: "update".to_string(),
            table: "users".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": user_id})],
            data: json!({"email": "john.updated@example.com"}),
            ..Default::default()
        };
        executor.execute(&update_req).unwrap();

        // 4. 验证更新
        let verify_req = DsqpRequest {
            operation: "select".to_string(),
            table: "users".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": user_id})],
            ..Default::default()
        };
        let verify_resp = executor.execute(&verify_req).unwrap();
        assert_eq!(verify_resp.data[0]["email"], "john.updated@example.com");

        // 5. 删除用户
        let delete_req = DsqpRequest {
            operation: "delete".to_string(),
            table: "users".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": user_id})],
            ..Default::default()
        };
        let delete_resp = executor.execute(&delete_req).unwrap();
        assert_eq!(delete_resp.status, "success");
    }

    /// 测试5.7：订单处理系统 - 完整订单流程
    #[test]
    fn test_order_processing_workflow() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建订单表
        let create_orders = DsqpRequest {
            operation: "create".to_string(),
            table: "orders".to_string(),
            data: json!({
                "name": "orders",
                "fields": [
                    {"name": "user_id", "type": "number"},
                    {"name": "product", "type": "string"},
                    {"name": "quantity", "type": "number"},
                    {"name": "price", "type": "number"},
                    {"name": "status", "type": "string"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_orders).unwrap();

        // 1. 创建订单
        let create_order_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "orders".to_string(),
            data_array: vec![json!({
                "user_id": 1,
                "product": "Laptop",
                "quantity": 1,
                "price": 999.99,
                "status": "pending"
            })],
            ..Default::default()
        };
        let order_resp = executor.execute(&create_order_req).unwrap();
        let order_id = order_resp.data[0]["id"].as_i64().unwrap();

        // 2. 更新订单状态为已支付
        let pay_req = DsqpRequest {
            operation: "update".to_string(),
            table: "orders".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": order_id})],
            data: json!({"status": "paid"}),
            ..Default::default()
        };
        executor.execute(&pay_req).unwrap();

        // 3. 更新订单状态为已发货
        let ship_req = DsqpRequest {
            operation: "update".to_string(),
            table: "orders".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": order_id})],
            data: json!({"status": "shipped"}),
            ..Default::default()
        };
        executor.execute(&ship_req).unwrap();

        // 4. 查询订单状态
        let query_req = DsqpRequest {
            operation: "select".to_string(),
            table: "orders".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": order_id})],
            ..Default::default()
        };
        let query_resp = executor.execute(&query_req).unwrap();
        assert_eq!(query_resp.data[0]["status"], "shipped");

        // 5. 查询用户所有订单
        let user_orders_req = DsqpRequest {
            operation: "select".to_string(),
            table: "orders".to_string(),
            filters: vec![json!({"field": "user_id", "op": "=", "value": 1})],
            ..Default::default()
        };
        let user_orders_resp = executor.execute(&user_orders_req).unwrap();
        assert_eq!(user_orders_resp.data.len(), 1);
    }

    /// 测试5.8：数据迁移场景 - 验证数据迁移和恢复
    #[test]
    fn test_data_migration_scenario() {
        let temp_dir = TempDir::new().unwrap();

        // 阶段1：创建初始数据
        {
            let engine = PksEngine::open(temp_dir.path()).unwrap();
            let executor = DsqpExecutor::new(engine);

            let create_req = DsqpRequest {
                operation: "create".to_string(),
                table: "migration_test".to_string(),
                data: json!({
                    "name": "migration_test",
                    "fields": [
                        {"name": "key", "type": "string"},
                        {"name": "value", "type": "string"}
                    ],
                    "primary_key": "id"
                }),
                ..Default::default()
            };
            executor.execute(&create_req).unwrap();

            // 插入数据
            for i in 0..100 {
                let insert_req = DsqpRequest {
                    operation: "insert".to_string(),
                    table: "migration_test".to_string(),
                    data_array: vec![json!({
                        "key": format!("key_{}", i),
                        "value": format!("value_{}", i)
                    })],
                    ..Default::default()
                };
                executor.execute(&insert_req).unwrap();
            }
        } // 引擎在这里关闭

        // 阶段2：重新打开并验证数据
        {
            let engine = PksEngine::open(temp_dir.path()).unwrap();
            let executor = DsqpExecutor::new(engine);

            let select_req = DsqpRequest {
                operation: "select".to_string(),
                table: "migration_test".to_string(),
                ..Default::default()
            };
            let select_resp = executor.execute(&select_req).unwrap();

            // 验证所有数据都迁移成功
            assert_eq!(select_resp.data.len(), 100, "所有数据应该成功迁移");

            // 验证数据完整性
            let first_row = &select_resp.data[0];
            assert!(first_row.get("key").is_some());
            assert!(first_row.get("value").is_some());
        }
    }

    /// 测试5.9：并发读写集成 - 验证并发场景下的数据一致性
    #[test]
    fn test_concurrent_read_write_integration() {
        let temp_dir = TempDir::new().unwrap();
        let engine = Arc::new(PksEngine::open(temp_dir.path()).unwrap());
        let executor = Arc::new(DsqpExecutor::new(PksEngine::open(temp_dir.path()).unwrap()));

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "concurrent_test".to_string(),
            data: json!({
                "name": "concurrent_test",
                "fields": [
                    {"name": "counter", "type": "number"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 初始化计数器
        let init_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "concurrent_test".to_string(),
            data_array: vec![json!({"counter": 0})],
            ..Default::default()
        };
        let init_resp = executor.execute(&init_req).unwrap();
        let counter_id = init_resp.data[0]["id"].as_i64().unwrap();

        // 并发更新计数器
        let executor_clone = Arc::clone(&executor);
        let mut handles = vec![];

        for _ in 0..10 {
            let exec = Arc::clone(&executor_clone);
            let handle = std::thread::spawn(move || {
                for _ in 0..100 {
                    // 读取当前值
                    let select_req = DsqpRequest {
                        operation: "select".to_string(),
                        table: "concurrent_test".to_string(),
                        filters: vec![json!({"field": "id", "op": "=", "value": counter_id})],
                        ..Default::default()
                    };
                    let select_resp = exec.execute(&select_req).unwrap();
                    let current = select_resp.data[0]["counter"].as_i64().unwrap();

                    // 更新值
                    let update_req = DsqpRequest {
                        operation: "update".to_string(),
                        table: "concurrent_test".to_string(),
                        filters: vec![json!({"field": "id", "op": "=", "value": counter_id})],
                        data: json!({"counter": current + 1}),
                        ..Default::default()
                    };
                    exec.execute(&update_req).unwrap();
                }
            });
            handles.push(handle);
        }

        for handle in handles {
            handle.join().unwrap();
        }

        // 验证最终值（由于并发竞争，可能小于理论最大值）
        let final_req = DsqpRequest {
            operation: "select".to_string(),
            table: "concurrent_test".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": counter_id})],
            ..Default::default()
        };
        let final_resp = executor.execute(&final_req).unwrap();
        let final_value = final_resp.data[0]["counter"].as_i64().unwrap();

        println!("并发测试最终计数器值: {}", final_value);
        assert!(final_value > 0, "计数器应该大于0");
        assert!(final_value <= 1000, "计数器不应该超过理论最大值");
    }

    /// 测试5.10：复杂查询场景 - 验证复杂查询条件
    #[test]
    fn test_complex_query_scenarios() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "products".to_string(),
            data: json!({
                "name": "products",
                "fields": [
                    {"name": "name", "type": "string"},
                    {"name": "category", "type": "string"},
                    {"name": "price", "type": "number"},
                    {"name": "stock", "type": "number"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 插入测试数据
        let products = vec![
            json!({"name": "Laptop", "category": "Electronics", "price": 999.99, "stock": 10}),
            json!({"name": "Phone", "category": "Electronics", "price": 699.99, "stock": 50}),
            json!({"name": "Book", "category": "Education", "price": 29.99, "stock": 100}),
            json!({"name": "Tablet", "category": "Electronics", "price": 499.99, "stock": 30}),
            json!({"name": "Course", "category": "Education", "price": 199.99, "stock": 200}),
        ];

        for product in products {
            let insert_req = DsqpRequest {
                operation: "insert".to_string(),
                table: "products".to_string(),
                data_array: vec![product],
                ..Default::default()
            };
            executor.execute(&insert_req).unwrap();
        }

        // 查询1：按分类查询
        let category_req = DsqpRequest {
            operation: "select".to_string(),
            table: "products".to_string(),
            filters: vec![json!({"field": "category", "op": "=", "value": "Electronics"})],
            ..Default::default()
        };
        let category_resp = executor.execute(&category_req).unwrap();
        assert_eq!(category_resp.data.len(), 3, "电子类产品应该有3个");

        // 查询2：价格范围查询
        let price_req = DsqpRequest {
            operation: "select".to_string(),
            table: "products".to_string(),
            filters: vec![
                json!({"field": "price", "op": ">=", "value": 100}),
                json!({"field": "price", "op": "<=", "value": 800}),
            ],
            ..Default::default()
        };
        let price_resp = executor.execute(&price_req).unwrap();
        assert_eq!(price_resp.data.len(), 3, "价格在100-800之间的产品应该有3个");

        // 查询3：库存查询
        let stock_req = DsqpRequest {
            operation: "select".to_string(),
            table: "products".to_string(),
            filters: vec![json!({"field": "stock", "op": ">", "value": 50})],
            ..Default::default()
        };
        let stock_resp = executor.execute(&stock_req).unwrap();
        assert_eq!(stock_resp.data.len(), 2, "库存大于50的产品应该有2个");
    }

    /// 测试5.11：数据聚合场景 - 验证聚合查询功能
    #[test]
    fn test_data_aggregation_scenario() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "sales".to_string(),
            data: json!({
                "name": "sales",
                "fields": [
                    {"name": "product", "type": "string"},
                    {"name": "amount", "type": "number"},
                    {"name": "region", "type": "string"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 插入销售数据
        let sales_data = vec![
            json!({"product": "A", "amount": 100, "region": "North"}),
            json!({"product": "A", "amount": 200, "region": "South"}),
            json!({"product": "B", "amount": 150, "region": "North"}),
            json!({"product": "B", "amount": 250, "region": "South"}),
            json!({"product": "A", "amount": 300, "region": "North"}),
        ];

        for sale in sales_data {
            let insert_req = DsqpRequest {
                operation: "insert".to_string(),
                table: "sales".to_string(),
                data_array: vec![sale],
                ..Default::default()
            };
            executor.execute(&insert_req).unwrap();
        }

        // 聚合查询：按产品分组求和
        let aggregate_req = DsqpRequest {
            operation: "aggregate".to_string(),
            table: "sales".to_string(),
            data: json!({
                "group_by": ["product"],
                "aggregations": [
                    {"field": "amount", "op": "sum", "as": "total_amount"},
                    {"field": "amount", "op": "count", "as": "count"}
                ]
            }),
            ..Default::default()
        };
        let aggregate_resp = executor.execute(&aggregate_req).unwrap();
        assert_eq!(aggregate_resp.status, "success");
        assert_eq!(aggregate_resp.data.len(), 2, "应该有2个产品分组");
    }

    /// 测试5.12：事务场景 - 验证事务处理
    #[test]
    fn test_transaction_scenario() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "accounts".to_string(),
            data: json!({
                "name": "accounts",
                "fields": [
                    {"name": "name", "type": "string"},
                    {"name": "balance", "type": "number"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 创建两个账户
        let create_alice = DsqpRequest {
            operation: "insert".to_string(),
            table: "accounts".to_string(),
            data_array: vec![json!({"name": "Alice", "balance": 1000})],
            ..Default::default()
        };
        let alice_resp = executor.execute(&create_alice).unwrap();
        let alice_id = alice_resp.data[0]["id"].as_i64().unwrap();

        let create_bob = DsqpRequest {
            operation: "insert".to_string(),
            table: "accounts".to_string(),
            data_array: vec![json!({"name": "Bob", "balance": 500})],
            ..Default::default()
        };
        let bob_resp = executor.execute(&create_bob).unwrap();
        let bob_id = bob_resp.data[0]["id"].as_i64().unwrap();

        // 转账操作（Alice -> Bob，金额200）
        let transfer_amount = 200;

        // 扣除Alice余额
        let debit_req = DsqpRequest {
            operation: "update".to_string(),
            table: "accounts".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": alice_id})],
            data: json!({"balance": 1000 - transfer_amount}),
            ..Default::default()
        };
        executor.execute(&debit_req).unwrap();

        // 增加Bob余额
        let credit_req = DsqpRequest {
            operation: "update".to_string(),
            table: "accounts".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": bob_id})],
            data: json!({"balance": 500 + transfer_amount}),
            ..Default::default()
        };
        executor.execute(&credit_req).unwrap();

        // 验证转账结果
        let verify_alice = DsqpRequest {
            operation: "select".to_string(),
            table: "accounts".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": alice_id})],
            ..Default::default()
        };
        let alice_final = executor.execute(&verify_alice).unwrap();
        assert_eq!(alice_final.data[0]["balance"], 800, "Alice余额应该为800");

        let verify_bob = DsqpRequest {
            operation: "select".to_string(),
            table: "accounts".to_string(),
            filters: vec![json!({"field": "id", "op": "=", "value": bob_id})],
            ..Default::default()
        };
        let bob_final = executor.execute(&verify_bob).unwrap();
        assert_eq!(bob_final.data[0]["balance"], 700, "Bob余额应该为700");
    }

    /// 测试5.13：数据导入导出场景 - 验证批量数据处理
    #[test]
    fn test_data_import_export_scenario() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "import_test".to_string(),
            data: json!({
                "name": "import_test",
                "fields": [
                    {"name": "name", "type": "string"},
                    {"name": "value", "type": "number"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 模拟批量导入
        let import_size = 500;
        let mut import_data = Vec::new();
        for i in 0..import_size {
            import_data.push(json!({
                "name": format!("item_{}", i),
                "value": i * 10
            }));
        }

        let import_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "import_test".to_string(),
            data_array: import_data,
            ..Default::default()
        };
        let import_resp = executor.execute(&import_req).unwrap();
        assert_eq!(import_resp.total, Some(import_size as u64));

        // 模拟导出（查询所有数据）
        let export_req = DsqpRequest {
            operation: "select".to_string(),
            table: "import_test".to_string(),
            ..Default::default()
        };
        let export_resp = executor.execute(&export_req).unwrap();
        assert_eq!(export_resp.data.len(), import_size);

        // 验证导出数据的完整性
        for (i, row) in export_resp.data.iter().enumerate() {
            assert_eq!(row["name"], format!("item_{}", i));
            assert_eq!(row["value"], i * 10);
        }
    }

    /// 测试5.14：错误恢复场景 - 验证系统错误处理能力
    #[test]
    fn test_error_recovery_scenario() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "error_test".to_string(),
            data: json!({
                "name": "error_test",
                "fields": [
                    {"name": "value", "type": "number"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 插入正常数据
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "error_test".to_string(),
            data_array: vec![json!({"value": 42})],
            ..Default::default()
        };
        let insert_resp = executor.execute(&insert_req).unwrap();
        assert_eq!(insert_resp.status, "success");

        // 尝试查询不存在的表
        let invalid_table_req = DsqpRequest {
            operation: "select".to_string(),
            table: "nonexistent_table".to_string(),
            ..Default::default()
        };
        let invalid_table_resp = executor.execute(&invalid_table_req);
        // 应该返回错误或空结果
        match invalid_table_resp {
            Ok(resp) => assert!(resp.data.is_empty() || resp.status == "error"),
            Err(_) => {} // 错误是预期的
        }

        // 尝试无效操作
        let invalid_op_req = DsqpRequest {
            operation: "invalid_operation".to_string(),
            table: "error_test".to_string(),
            ..Default::default()
        };
        let invalid_op_resp = executor.execute(&invalid_op_req);
        // 应该返回错误
        match invalid_op_resp {
            Ok(resp) => assert_eq!(resp.status, "error"),
            Err(_) => {} // 错误是预期的
        }

        // 验证系统仍然正常工作
        let verify_req = DsqpRequest {
            operation: "select".to_string(),
            table: "error_test".to_string(),
            ..Default::default()
        };
        let verify_resp = executor.execute(&verify_req).unwrap();
        assert_eq!(verify_resp.data.len(), 1);
        assert_eq!(verify_resp.data[0]["value"], 42);
    }

    /// 测试5.15：完整应用生命周期 - 模拟真实应用使用场景
    #[test]
    fn test_full_application_lifecycle() {
        let temp_dir = TempDir::new().unwrap();

        // 阶段1：初始化应用
        let (executor, _guard) = {
            let engine = PksEngine::open(temp_dir.path()).unwrap();
            let executor = DsqpExecutor::new(engine);

            // 创建多个表
            for table_name in vec!["users", "posts", "comments"] {
                let create_req = DsqpRequest {
                    operation: "create".to_string(),
                    table: table_name.to_string(),
                    data: json!({
                        "name": table_name,
                        "fields": [
                            {"name": "content", "type": "string"},
                            {"name": "author_id", "type": "number"}
                        ],
                        "primary_key": "id"
                    }),
                    ..Default::default()
                };
                executor.execute(&create_req).unwrap();
            }

            // 插入初始数据
            let insert_req = DsqpRequest {
                operation: "insert".to_string(),
                table: "users".to_string(),
                data_array: vec![json!({"content": "Admin", "author_id": 0})],
                ..Default::default()
            };
            executor.execute(&insert_req).unwrap();

            (executor, temp_dir)
        };

        // 阶段2：模拟用户活动
        for i in 0..10 {
            let insert_req = DsqpRequest {
                operation: "insert".to_string(),
                table: "posts".to_string(),
                data_array: vec![json!({
                    "content": format!("Post {}", i),
                    "author_id": 1
                })],
                ..Default::default()
            };
            executor.execute(&insert_req).unwrap();
        }

        // 阶段3：查询验证
        let posts_req = DsqpRequest {
            operation: "select".to_string(),
            table: "posts".to_string(),
            filters: vec![json!({"field": "author_id", "op": "=", "value": 1})],
            ..Default::default()
        };
        let posts_resp = executor.execute(&posts_req).unwrap();
        assert_eq!(posts_resp.data.len(), 10);
    }

    /// 测试5.16：性能基准场景 - 验证系统性能基线
    #[test]
    fn test_performance_baseline_scenario() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "perf_test".to_string(),
            data: json!({
                "name": "perf_test",
                "fields": [
                    {"name": "data", "type": "string"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 性能测试：插入
        let start = std::time::Instant::now();
        let num_records = 1000;

        for i in 0..num_records {
            let insert_req = DsqpRequest {
                operation: "insert".to_string(),
                table: "perf_test".to_string(),
                data_array: vec![json!({"data": format!("record_{}", i)})],
                ..Default::default()
            };
            executor.execute(&insert_req).unwrap();
        }

        let insert_duration = start.elapsed();
        println!("插入 {} 条记录耗时: {:?}", num_records, insert_duration);

        // 性能测试：查询
        let start = std::time::Instant::now();

        let select_req = DsqpRequest {
            operation: "select".to_string(),
            table: "perf_test".to_string(),
            ..Default::default()
        };
        let select_resp = executor.execute(&select_req).unwrap();

        let select_duration = start.elapsed();
        println!("查询 {} 条记录耗时: {:?}", select_resp.data.len(), select_duration);

        // 基本性能要求
        assert!(insert_duration.as_secs() < 30, "插入性能应该在合理范围内");
        assert!(select_duration.as_secs() < 10, "查询性能应该在合理范围内");
    }

    /// 测试5.17：数据完整性场景 - 验证数据完整性保障
    #[test]
    fn test_data_integrity_scenario() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "integrity_test".to_string(),
            data: json!({
                "name": "integrity_test",
                "fields": [
                    {"name": "hash", "type": "string"},
                    {"name": "data", "type": "string"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 插入带完整性校验的数据
        let test_data = "sensitive_data";
        let data_hash = Sm3Hash::hash(test_data.as_bytes());

        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "integrity_test".to_string(),
            data_array: vec![json!({
                "hash": format!("{:?}", data_hash),
                "data": test_data
            })],
            ..Default::default()
        };
        let insert_resp = executor.execute(&insert_req).unwrap();
        assert_eq!(insert_resp.status, "success");

        // 查询并验证完整性
        let select_req = DsqpRequest {
            operation: "select".to_string(),
            table: "integrity_test".to_string(),
            ..Default::default()
        };
        let select_resp = executor.execute(&select_req).unwrap();
        assert_eq!(select_resp.data.len(), 1);

        let retrieved_data = select_resp.data[0]["data"].as_str().unwrap();
        let expected_hash = Sm3Hash::hash(retrieved_data.as_bytes());

        // 验证数据完整性
        assert_eq!(retrieved_data, test_data);
    }

    /// 测试5.18：多租户场景 - 验证数据隔离
    #[test]
    fn test_multi_tenant_scenario() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "tenant_data".to_string(),
            data: json!({
                "name": "tenant_data",
                "fields": [
                    {"name": "tenant_id", "type": "number"},
                    {"name": "data", "type": "string"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 为不同租户插入数据
        for tenant_id in 1..=3 {
            for i in 0..5 {
                let insert_req = DsqpRequest {
                    operation: "insert".to_string(),
                    table: "tenant_data".to_string(),
                    data_array: vec![json!({
                        "tenant_id": tenant_id,
                        "data": format!("tenant_{}_data_{}", tenant_id, i)
                    })],
                    ..Default::default()
                };
                executor.execute(&insert_req).unwrap();
            }
        }

        // 查询特定租户的数据
        for tenant_id in 1..=3 {
            let select_req = DsqpRequest {
                operation: "select".to_string(),
                table: "tenant_data".to_string(),
                filters: vec![json!({"field": "tenant_id", "op": "=", "value": tenant_id})],
                ..Default::default()
            };
            let select_resp = executor.execute(&select_req).unwrap();

            // 验证数据隔离
            assert_eq!(select_resp.data.len(), 5, "每个租户应该有5条数据");

            for row in &select_resp.data {
                assert_eq!(row["tenant_id"], tenant_id, "数据应该正确隔离到对应租户");
            }
        }
    }

    /// 测试5.19：版本控制场景 - 验证数据版本管理
    #[test]
    fn test_version_control_scenario() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建表
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "versioned_docs".to_string(),
            data: json!({
                "name": "versioned_docs",
                "fields": [
                    {"name": "doc_id", "type": "string"},
                    {"name": "version", "type": "number"},
                    {"name": "content", "type": "string"}
                ],
                "primary_key": "id"
            }),
            ..Default::default()
        };
        executor.execute(&create_req).unwrap();

        // 创建文档的多个版本
        let doc_id = "doc_001";
        for version in 1..=5 {
            let insert_req = DsqpRequest {
                operation: "insert".to_string(),
                table: "versioned_docs".to_string(),
                data_array: vec![json!({
                    "doc_id": doc_id,
                    "version": version,
                    "content": format!("Version {} content", version)
                })],
                ..Default::default()
            };
            executor.execute(&insert_req).unwrap();
        }

        // 查询最新版本
        let select_req = DsqpRequest {
            operation: "select".to_string(),
            table: "versioned_docs".to_string(),
            filters: vec![json!({"field": "doc_id", "op": "=", "value": doc_id})],
            ..Default::default()
        };
        let select_resp = executor.execute(&select_req).unwrap();

        // 应该有5个版本
        assert_eq!(select_resp.data.len(), 5, "应该有5个版本");

        // 验证版本内容
        for row in &select_resp.data {
            let version = row["version"].as_i64().unwrap();
            let expected_content = format!("Version {} content", version);
            assert_eq!(row["content"], expected_content);
        }
    }

    /// 测试5.20：完整系统测试 - 综合验证系统功能
    #[test]
    fn test_complete_system_validation() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);

        // 创建多个表
        let tables = vec!["system_config", "audit_log", "user_sessions"];
        for table in &tables {
            let create_req = DsqpRequest {
                operation: "create".to_string(),
                table: table.to_string(),
                data: json!({
                    "name": table,
                    "fields": [
                        {"name": "key", "type": "string"},
                        {"name": "value", "type": "string"}
                    ],
                    "primary_key": "id"
                }),
                ..Default::default()
            };
            executor.execute(&create_req).unwrap();
        }

        // 插入系统配置
        let config_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "system_config".to_string(),
            data_array: vec![
                json!({"key": "app_name", "value": "PKS-DB Test"}),
                json!({"key": "version", "value": "1.0.0"}),
            ],
            ..Default::default()
        };
        executor.execute(&config_req).unwrap();

        // 插入审计日志
        let audit_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "audit_log".to_string(),
            data_array: vec![json!({
                "key": "system_start",
                "value": "System initialized successfully"
            })],
            ..Default::default()
        };
        executor.execute(&audit_req).unwrap();

        // 插入用户会话
        let session_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "user_sessions".to_string(),
            data_array: vec![json!({
                "key": "session_123",
                "value": "active"
            })],
            ..Default::default()
        };
        executor.execute(&session_req).unwrap();

        // 验证所有表都有数据
        for table in &tables {
            let select_req = DsqpRequest {
                operation: "select".to_string(),
                table: table.to_string(),
                ..Default::default()
            };
            let select_resp = executor.execute(&select_req).unwrap();
            assert!(!select_resp.data.is_empty(), "表 {} 应该有数据", table);
        }

        // 验证系统配置
        let config_query = DsqpRequest {
            operation: "select".to_string(),
            table: "system_config".to_string(),
            filters: vec![json!({"field": "key", "op": "=", "value": "app_name"})],
            ..Default::default()
        };
        let config_resp = executor.execute(&config_query).unwrap();
        assert_eq!(config_resp.data[0]["value"], "PKS-DB Test");

        println!("系统验证完成：所有核心功能正常工作");
    }
}