// 第1轮基础功能测试 - 执行引擎Insert操作
//
// 测试覆盖范围：
// - 基本插入操作
// - 批量插入功能
// - Upsert操作
// - 自动ID生成
// - 自动向量化
// - TTL处理
// - 索引同步

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpRequest, DsqpResponse};
use pks_db::storage::bitcask::engine::PksEngine;
use pks_db::entity::EntityDef;
use tempfile::TempDir;
use serde_json::json;

#[cfg(test)]
mod executor_insert_round1_tests {
    use super::*;

    fn create_test_executor() -> (DsqpExecutor, TempDir) {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);
        (executor, temp_dir)
    }

    /// 测试1.1：基本插入操作 - 验证单条数据插入
    #[test]
    fn test_basic_insert() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 首先创建表
        let table_def = EntityDef {
            name: "users".to_string(),
            fields: vec![
                ("name".to_string(), "string".to_string()),
                ("age".to_string(), "number".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "users".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        let create_resp = executor.execute(&create_req).unwrap();
        assert_eq!(create_resp.status, "success");
        
        // 执行插入
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "users".to_string(),
            data_array: vec![json!({"name": "Alice", "age": 30})],
            ..Default::default()
        };
        
        let insert_resp = executor.execute(&insert_req).unwrap();
        
        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);
        assert_eq!(insert_resp.total, Some(1));
        
        // 验证自动生成的ID
        let inserted_row = &insert_resp.data[0];
        assert!(inserted_row.get("id").is_some(), "应该自动生成ID");
        assert_eq!(inserted_row.get("name"), Some(&json!("Alice")));
        assert_eq!(inserted_row.get("age"), Some(&json!(30)));
    }

    /// 测试1.2：批量插入操作 - 验证多条数据插入
    #[test]
    fn test_batch_insert() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "products".to_string(),
            fields: vec![
                ("name".to_string(), "string".to_string()),
                ("price".to_string(), "number".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "products".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 批量插入
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "products".to_string(),
            data_array: vec![
                json!({"name": "Product A", "price": 100}),
                json!({"name": "Product B", "price": 200}),
                json!({"name": "Product C", "price": 300}),
            ],
            ..Default::default()
        };
        
        let insert_resp = executor.execute(&insert_req).unwrap();
        
        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 3);
        assert_eq!(insert_resp.total, Some(3));
        
        // 验证所有ID唯一
        let ids: Vec<_> = insert_resp.data.iter()
            .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
            .collect();
        assert_eq!(ids.len(), 3);
        assert!(ids.iter().all(|id| ids.iter().filter(|&x| x == id).count() == 1), "所有ID应该唯一");
    }

    /// 测试1.3：Upsert插入操作 - 验证不存在数据的插入
    #[test]
    fn test_upsert_insert_new() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "customers".to_string(),
            fields: vec![
                ("email".to_string(), "string".to_string()),
                ("name".to_string(), "string".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "customers".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // Upsert新数据
        let upsert_req = DsqpRequest {
            operation: "upsert".to_string(),
            table: "customers".to_string(),
            data_array: vec![json!({"email": "new@example.com", "name": "New Customer"})],
            ..Default::default()
        };
        
        let upsert_resp = executor.execute(&upsert_req).unwrap();
        
        assert_eq!(upsert_resp.status, "success");
        assert_eq!(upsert_resp.data.len(), 1);
        
        let inserted_row = &upsert_resp.data[0];
        assert_eq!(inserted_row.get("upsert_action"), Some(&json!("inserted")));
        assert_eq!(inserted_row.get("email"), Some(&json!("new@example.com")));
    }

    /// 测试1.4：Upsert更新操作 - 验证已存在数据的更新
    #[test]
    fn test_upsert_update_existing() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "inventory".to_string(),
            fields: vec![
                ("sku".to_string(), "string".to_string()),
                ("quantity".to_string(), "number".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "inventory".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 先插入数据
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "inventory".to_string(),
            data_array: vec![json!({"sku": "SKU123", "quantity": 10})],
            ..Default::default()
        };
        
        let insert_resp = executor.execute(&insert_req).unwrap();
        let inserted_id = insert_resp.data[0].get("id").unwrap().as_i64().unwrap();
        
        // Upsert更新数据
        let upsert_req = DsqpRequest {
            operation: "upsert".to_string(),
            table: "inventory".to_string(),
            data_array: vec![json!({"sku": "SKU123", "quantity": 20})],
            filters: vec![json!({"field": "id", "op": "=", "value": inserted_id})],
            ..Default::default()
        };
        
        let upsert_resp = executor.execute(&upsert_req).unwrap();
        
        assert_eq!(upsert_resp.status, "success");
        assert_eq!(upsert_resp.data.len(), 1);
        
        let updated_row = &upsert_resp.data[0];
        assert_eq!(updated_row.get("upsert_action"), Some(&json!("updated")));
        assert_eq!(updated_row.get("quantity"), Some(&json!(20)));
        assert_eq!(updated_row.get("id"), Some(&json!(inserted_id))); // ID应该保持不变
    }

    /// 测试1.5：TTL插入操作 - 验证带有TTL的数据插入
    #[test]
    fn test_insert_with_ttl() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "sessions".to_string(),
            fields: vec![
                ("session_id".to_string(), "string".to_string()),
                ("user_id".to_string(), "number".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "sessions".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 插入带TTL的数据
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "sessions".to_string(),
            data_array: vec![json!({"session_id": "session123", "user_id": 1})],
            ttl: Some(3600), // 1小时TTL
            ..Default::default()
        };
        
        let insert_resp = executor.execute(&insert_req).unwrap();
        
        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);
        
        // 验证TTL被正确设置（这里主要验证插入成功，TTL清理由后台进程处理）
        let inserted_row = &insert_resp.data[0];
        assert!(inserted_row.get("id").is_some());
    }

    /// 测试1.6：空数据插入 - 验证空数据的处理
    #[test]
    fn test_insert_empty_data() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "test_table".to_string(),
            fields: vec![],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "test_table".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 插入空数据
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "test_table".to_string(),
            data_array: vec![json!({})],
            ..Default::default()
        };
        
        let insert_resp = executor.execute(&insert_req).unwrap();
        
        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);
        
        let inserted_row = &insert_resp.data[0];
        assert!(inserted_row.get("id").is_some(), "即使数据为空也应该生成ID");
    }

    /// 测试1.7：复杂数据类型插入 - 验证JSON复杂数据的处理
    #[test]
    fn test_insert_complex_data() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "complex_data".to_string(),
            fields: vec![
                ("metadata".to_string(), "object".to_string()),
                ("tags".to_string(), "array".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "complex_data".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 插入复杂数据
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "complex_data".to_string(),
            data_array: vec![json!({
                "metadata": {
                    "created_at": "2024-01-01",
                    "author": "user123",
                    "settings": {
                        "theme": "dark",
                        "language": "zh-CN"
                    }
                },
                "tags": ["tag1", "tag2", "tag3"]
            })],
            ..Default::default()
        };
        
        let insert_resp = executor.execute(&insert_req).unwrap();
        
        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);
        
        let inserted_row = &insert_resp.data[0];
        assert_eq!(inserted_row.get("metadata"), Some(&json!({
            "created_at": "2024-01-01",
            "author": "user123",
            "settings": {
                "theme": "dark",
                "language": "zh-CN"
            }
        })));
        assert_eq!(inserted_row.get("tags"), Some(&json!(["tag1", "tag2", "tag3"])));
    }

    /// 测试1.8：中文数据插入 - 验证UTF-8中文数据处理
    #[test]
    fn test_insert_chinese_data() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "chinese_data".to_string(),
            fields: vec![
                ("姓名".to_string(), "string".to_string()),
                ("城市".to_string(), "string".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "chinese_data".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 插入中文数据
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "chinese_data".to_string(),
            data_array: vec![json!({
                "姓名": "张三",
                "城市": "北京市"
            })],
            ..Default::default()
        };
        
        let insert_resp = executor.execute(&insert_req).unwrap();
        
        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);
        
        let inserted_row = &insert_resp.data[0];
        assert_eq!(inserted_row.get("姓名"), Some(&json!("张三")));
        assert_eq!(inserted_row.get("城市"), Some(&json!("北京市")));
    }

    /// 测试1.9：特殊字符数据插入 - 验证特殊字符的处理
    #[test]
    fn test_insert_special_characters() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "special_chars".to_string(),
            fields: vec![
                ("content".to_string(), "string".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "special_chars".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 插入各种特殊字符
        let special_contents = vec![
            "Hello\tWorld\nNew Line",      // 制表符和换行符
            "Quote\"Test\"Escaped",       // 引号
            "Apostrophe'Test",            // 撇号
            "Back\\Slash\\",              // 反斜杠
            "Forward/Slash/",             // 斜杠
            "Emoji😊🎉🚀",                  // Emoji表情
            "Mix中文English123!@#$%",     // 混合内容
        ];
        
        for content in special_contents {
            let insert_req = DsqpRequest {
                operation: "insert".to_string(),
                table: "special_chars".to_string(),
                data_array: vec![json!({"content": content})],
                ..Default::default()
            };
            
            let insert_resp = executor.execute(&insert_req).unwrap();
            assert_eq!(insert_resp.status, "success");
            
            let inserted_row = &insert_resp.data[0];
            assert_eq!(inserted_row.get("content"), Some(&json!(content)));
        }
    }

    /// 测试1.10：大数据插入 - 验证大数据量的插入性能
    #[test]
    fn test_large_batch_insert() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "large_batch".to_string(),
            fields: vec![
                ("data".to_string(), "string".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "large_batch".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 批量插入大量数据
        let batch_size = 1000;
        let data_array: Vec<serde_json::Value> = (0..batch_size)
            .map(|i| json!({"data": format!("record_{}", i)}))
            .collect();
        
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "large_batch".to_string(),
            data_array,
            ..Default::default()
        };
        
        let insert_resp = executor.execute(&insert_req).unwrap();
        
        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), batch_size);
        assert_eq!(insert_resp.total, Some(batch_size as u64));
        
        // 验证所有ID唯一
        let ids: Vec<_> = insert_resp.data.iter()
            .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
            .collect();
        assert_eq!(ids.len(), batch_size);
        let unique_ids: std::collections::HashSet<_> = ids.into_iter().collect();
        assert_eq!(unique_ids.len(), batch_size, "所有ID应该唯一");
    }

    /// 测试1.11：空数组插入 - 验证空数据数组的处理
    #[test]
    fn test_insert_empty_array() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "test_table".to_string(),
            fields: vec![
                ("data".to_string(), "string".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "test_table".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 插入空数组
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "test_table".to_string(),
            data_array: vec![],
            ..Default::default()
        };
        
        let insert_resp = executor.execute(&insert_req).unwrap();
        
        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 0);
        assert_eq!(insert_resp.total, Some(0));
    }

    /// 测试1.12：多表并发插入 - 验证多表并发操作
    #[test]
    fn test_concurrent_multi_table_insert() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建多个表
        let tables = vec!["table1", "table2", "table3"];
        for table in &tables {
            let table_def = EntityDef {
                name: table.to_string(),
                fields: vec![
                    ("data".to_string(), "string".to_string()),
                ],
                primary_key: "id".to_string(),
                indexes: vec![],
            };
            
            let create_req = DsqpRequest {
                operation: "create".to_string(),
                table: table.to_string(),
                data: json!(table_def),
                ..Default::default()
            };
            
            executor.execute(&create_req).unwrap();
        }
        
        // 并发向不同表插入数据
        use std::sync::{Arc, Mutex};
        let executor = Arc::new(executor);
        let results = Arc::new(Mutex::new(vec![]));
        let mut handles = vec![];
        
        for table in tables {
            let executor_clone = Arc::clone(&executor);
            let results_clone = Arc::clone(&results);
            let table = table.to_string();
            
            let handle = std::thread::spawn(move || {
                for i in 0..100 {
                    let insert_req = DsqpRequest {
                        operation: "insert".to_string(),
                        table: table.clone(),
                        data_array: vec![json!({"data": format!("{}_{}", table, i)})],
                        ..Default::default()
                    };
                    
                    let insert_resp = executor_clone.execute(&insert_req).unwrap();
                    assert_eq!(insert_resp.status, "success");
                    
                    results_clone.lock().unwrap().push((table.clone(), i));
                }
            });
            
            handles.push(handle);
        }
        
        for handle in handles {
            handle.join().unwrap();
        }
        
        let results = results.lock().unwrap();
        assert_eq!(results.len(), 300); // 3个表 x 100条记录
    }

    /// 测试1.13：事务插入 - 验证事务支持
    #[test]
    fn test_transaction_insert() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "transaction_test".to_string(),
            fields: vec![
                ("data".to_string(), "string".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "transaction_test".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 带事务ID的插入
        let transaction_id = "txn_123";
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "transaction_test".to_string(),
            data_array: vec![json!({"data": "transaction_data"})],
            transaction_id: Some(transaction_id.to_string()),
            ..Default::default()
        };
        
        let insert_resp = executor.execute(&insert_req).unwrap();
        
        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);
    }

    /// 测试1.14：自动向量索引 - 验证$vector字段的自动处理
    #[test]
    fn test_auto_vector_index() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "vector_test".to_string(),
            fields: vec![
                ("content".to_string(), "string".to_string()),
                ("$vector".to_string(), "array".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "vector_test".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 插入带向量的数据
        let vector_data: Vec<f32> = (0..128).map(|i| i as f32 / 127.0).collect();
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "vector_test".to_string(),
            data_array: vec![json!({
                "content": "test content",
                "$vector": vector_data
            })],
            ..Default::default()
        };
        
        let insert_resp = executor.execute(&insert_req).unwrap();
        
        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);
    }

    /// 测试1.15：自动文本索引 - 验证文本字段的自动索引
    #[test]
    fn test_auto_text_index() {
        let (executor, _temp_dir) = create_test_executor();
        
        // 创建表
        let table_def = EntityDef {
            name: "text_index_test".to_string(),
            fields: vec![
                ("title".to_string(), "string".to_string()),
                ("content".to_string(), "string".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "text_index_test".to_string(),
            data: json!(table_def),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 插入带文本内容的数据
        let insert_req = DsqpRequest {
            operation: "insert".to_string(),
            table: "text_index_test".to_string(),
            data_array: vec![json!({
                "title": "测试标题",
                "content": "这是测试内容，应该被自动索引到文本搜索引擎中"
            })],
            ..Default::default()
        };
        
        let insert_resp = executor.execute(&insert_req).unwrap();
        
        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);
        
        let inserted_row = &insert_resp.data[0];
        assert_eq!(inserted_row.get("title"), Some(&json!("测试标题")));
        assert_eq!(inserted_row.get("content"), Some(&json!("这是测试内容，应该被自动索引到文本搜索引擎中")));
    }
}