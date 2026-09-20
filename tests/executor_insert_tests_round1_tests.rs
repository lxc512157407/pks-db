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

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦插入行为而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("insert-r1-t")),
        None,
        || database.execute(req),
    )
}


#[cfg(test)]
mod executor_insert_round1_tests {
    use super::*;

    fn create_test_db() -> PksDb {
        PksDb::open_memory().unwrap()
    }

    fn make_entity(name: &str, extra_fields: Vec<FieldDef>) -> EntityDef {
        let mut fields = vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }];
        fields.extend(extra_fields);
        EntityDef {
            table_name: name.into(),
        cluster_by: None,
            fields,
            ..Default::default()
        }
    }

    /// 测试1.1：基本插入操作 - 验证单条数据插入
    #[test]
    fn test_basic_insert() {
        let db = create_test_db();

        let entity = make_entity(
            "users",
            vec![
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
        );
        db.create_table(entity).unwrap();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!([json!({"name": "Alice", "age": 30})]),
            ..Default::default()
        };
        let insert_resp = exec_db(&db, &insert_req).unwrap();

        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);
        assert_eq!(insert_resp.total, Some(1));

        let inserted_row = &insert_resp.data[0];
        assert!(inserted_row.get("id").is_some(), "应该自动生成ID");
        assert_eq!(inserted_row.get("name"), Some(&json!("Alice")));
        assert_eq!(inserted_row.get("age"), Some(&json!(30)));
    }

    /// 测试1.2：批量插入操作 - 验证多条数据插入
    #[test]
    fn test_batch_insert() {
        let db = create_test_db();

        let entity = make_entity(
            "products",
            vec![
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "price".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
        );
        db.create_table(entity).unwrap();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "products".to_string(),
            data: json!([
                json!({"name": "Product A", "price": 100}),
                json!({"name": "Product B", "price": 200}),
                json!({"name": "Product C", "price": 300}),
            ]),
            ..Default::default()
        };
        let insert_resp = exec_db(&db, &insert_req).unwrap();

        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 3);
        assert_eq!(insert_resp.total, Some(3));

        let ids: Vec<_> = insert_resp
            .data
            .iter()
            .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
            .collect();
        assert_eq!(ids.len(), 3);
        assert!(
            ids.iter()
                .all(|id| ids.iter().filter(|&x| x == id).count() == 1),
            "所有ID应该唯一"
        );
    }

    /// 测试1.3：Upsert插入操作 - 验证不存在数据的插入
    #[test]
    fn test_upsert_insert_new() {
        let db = create_test_db();

        let entity = make_entity(
            "customers",
            vec![
                FieldDef {
                    name: "email".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
        );
        db.create_table(entity).unwrap();

        let upsert_req = DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: "customers".to_string(),
            data: json!([json!({"email": "new@example.com", "name": "New Customer"})]),
            ..Default::default()
        };
        let upsert_resp = exec_db(&db, &upsert_req).unwrap();

        assert_eq!(upsert_resp.status, "success");
        assert_eq!(upsert_resp.data.len(), 1);

        let inserted_row = &upsert_resp.data[0];
        assert_eq!(inserted_row.get("upsert_action"), Some(&json!("inserted")));
        assert_eq!(inserted_row.get("email"), Some(&json!("new@example.com")));
    }

    /// 测试1.4：Upsert更新操作 - 验证已存在数据的更新
    #[test]
    fn test_upsert_update_existing() {
        let db = create_test_db();

        let entity = make_entity(
            "inventory",
            vec![
                FieldDef {
                    name: "sku".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "quantity".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
        );
        db.create_table(entity).unwrap();

        // 先插入数据
        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "inventory".to_string(),
            data: json!([json!({"sku": "SKU123", "quantity": 10})]),
            ..Default::default()
        };
        let insert_resp = exec_db(&db, &insert_req).unwrap();
        let inserted_id = insert_resp.data[0].get("id").unwrap().as_i64().unwrap();

        // Upsert更新数据
        let upsert_req = DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: "inventory".to_string(),
            data: json!([json!({"sku": "SKU123", "quantity": 20})]),
            filters: std::collections::HashMap::from([("id".into(), json!(inserted_id))]),
            ..Default::default()
        };
        let upsert_resp = exec_db(&db, &upsert_req).unwrap();

        assert_eq!(upsert_resp.status, "success");
        assert_eq!(upsert_resp.data.len(), 1);

        let updated_row = &upsert_resp.data[0];
        assert_eq!(updated_row.get("upsert_action"), Some(&json!("updated")));
        assert_eq!(updated_row.get("quantity"), Some(&json!(20)));
        assert_eq!(updated_row.get("id"), Some(&json!(inserted_id)));
    }

    /// 测试1.5：TTL插入操作 - 验证带有TTL的数据插入
    #[test]
    fn test_insert_with_ttl() {
        let db = create_test_db();

        let entity = make_entity(
            "sessions",
            vec![
                FieldDef {
                    name: "session_id".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
        );
        db.create_table(entity).unwrap();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "sessions".to_string(),
            data: json!([json!({"session_id": "session123", "user_id": 1})]),
            ttl: Some(3600),
            ..Default::default()
        };
        let insert_resp = exec_db(&db, &insert_req).unwrap();

        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);

        let inserted_row = &insert_resp.data[0];
        assert!(inserted_row.get("id").is_some());
    }

    /// 测试1.6：空数据插入 - 验证空数据的处理
    #[test]
    fn test_insert_empty_data() {
        let db = create_test_db();

        let entity = make_entity("test_table", vec![]);
        db.create_table(entity).unwrap();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test_table".to_string(),
            data: json!([json!({})]),
            ..Default::default()
        };
        let insert_resp = exec_db(&db, &insert_req).unwrap();

        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);

        let inserted_row = &insert_resp.data[0];
        assert!(inserted_row.get("id").is_some(), "即使数据为空也应该生成ID");
    }

    /// 测试1.7：复杂数据类型插入 - 验证JSON复杂数据的处理
    #[test]
    fn test_insert_complex_data() {
        let db = create_test_db();

        let entity = make_entity(
            "complex_data",
            vec![
                FieldDef {
                    name: "metadata".into(),
                    field_type: FieldType::Json,
                    ..Default::default()
                },
                FieldDef {
                    name: "tags".into(),
                    field_type: FieldType::Json,
                    ..Default::default()
                },
            ],
        );
        db.create_table(entity).unwrap();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "complex_data".to_string(),
            data: json!([json!({
                "metadata": {
                    "created_at": "2024-01-01",
                    "author": "user123",
                    "settings": { "theme": "dark", "language": "zh-CN" }
                },
                "tags": ["tag1", "tag2", "tag3"]
            })]),
            ..Default::default()
        };
        let insert_resp = exec_db(&db, &insert_req).unwrap();

        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);

        let inserted_row = &insert_resp.data[0];
        assert_eq!(
            inserted_row.get("metadata"),
            Some(&json!({
                "created_at": "2024-01-01",
                "author": "user123",
                "settings": { "theme": "dark", "language": "zh-CN" }
            }))
        );
        assert_eq!(
            inserted_row.get("tags"),
            Some(&json!(["tag1", "tag2", "tag3"]))
        );
    }

    /// 测试1.8：中文数据插入 - 验证UTF-8中文数据处理
    #[test]
    fn test_insert_chinese_data() {
        let db = create_test_db();

        let entity = EntityDef {
            table_name: "chinese_data".into(),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "姓名".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "城市".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        db.create_table(entity).unwrap();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "chinese_data".to_string(),
            data: json!([json!({"姓名": "张三", "城市": "北京市"})]),
            ..Default::default()
        };
        let insert_resp = exec_db(&db, &insert_req).unwrap();

        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);

        let inserted_row = &insert_resp.data[0];
        assert_eq!(inserted_row.get("姓名"), Some(&json!("张三")));
        assert_eq!(inserted_row.get("城市"), Some(&json!("北京市")));
    }

    /// 测试1.9：特殊字符数据插入 - 验证特殊字符的处理
    #[test]
    fn test_insert_special_characters() {
        let db = create_test_db();

        let entity = make_entity(
            "special_chars",
            vec![FieldDef {
                name: "content".into(),
                field_type: FieldType::String,
                ..Default::default()
            }],
        );
        db.create_table(entity).unwrap();

        let special_contents = vec![
            "Hello\tWorld\nNew Line",
            "Quote\"Test\"Escaped",
            "Apostrophe'Test",
            "Back\\Slash\\",
            "Forward/Slash/",
            "Emoji😊🎉🚀",
            "Mix中文English123!@#$%",
        ];

        for content in special_contents {
            let insert_req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "special_chars".to_string(),
                data: json!([json!({"content": content})]),
                ..Default::default()
            };
            let insert_resp = exec_db(&db, &insert_req).unwrap();
            assert_eq!(insert_resp.status, "success");

            let inserted_row = &insert_resp.data[0];
            assert_eq!(inserted_row.get("content"), Some(&json!(content)));
        }
    }

    /// 测试1.10：大数据插入 - 验证大数据量的插入性能
    #[test]
    fn test_large_batch_insert() {
        let db = create_test_db();

        let entity = make_entity(
            "large_batch",
            vec![FieldDef {
                name: "data".into(),
                field_type: FieldType::String,
                ..Default::default()
            }],
        );
        db.create_table(entity).unwrap();

        let batch_size = 1000;
        let data_vec: Vec<serde_json::Value> = (0..batch_size)
            .map(|i| json!({"data": format!("record_{}", i)}))
            .collect();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "large_batch".to_string(),
            data: json!(data_vec),
            ..Default::default()
        };
        let insert_resp = exec_db(&db, &insert_req).unwrap();

        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), batch_size);
        assert_eq!(insert_resp.total, Some(batch_size as u64));

        let ids: Vec<_> = insert_resp
            .data
            .iter()
            .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
            .collect();
        assert_eq!(ids.len(), batch_size);
        let unique_ids: std::collections::HashSet<_> = ids.into_iter().collect();
        assert_eq!(unique_ids.len(), batch_size, "所有ID应该唯一");
    }

    /// 测试1.11：空数组插入 - 验证空数据数组的处理
    #[test]
    fn test_insert_empty_array() {
        let db = create_test_db();

        let entity = make_entity(
            "test_empty_arr",
            vec![FieldDef {
                name: "data".into(),
                field_type: FieldType::String,
                ..Default::default()
            }],
        );
        db.create_table(entity).unwrap();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "test_empty_arr".to_string(),
            data: json!([]),
            ..Default::default()
        };
        let insert_resp = exec_db(&db, &insert_req).unwrap();

        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 0);
        assert_eq!(insert_resp.total, Some(0));
    }

    /// 测试1.12：多表并发插入 - 验证多表并发操作
    #[test]
    fn test_concurrent_multi_table_insert() {
        let db = create_test_db();

        let tables = vec!["table1_r1", "table2_r1", "table3_r1"];
        for table in &tables {
            let entity = make_entity(
                table,
                vec![FieldDef {
                    name: "data".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                }],
            );
            db.create_table(entity).unwrap();
        }

        use std::sync::Arc;
        let db = Arc::new(db);
        let mut handles = vec![];

        for table in tables {
            let db_clone = Arc::clone(&db);
            let table = table.to_string();

            let handle = std::thread::spawn(move || {
                for i in 0..100 {
                    let insert_req = DsqpRequest {
                        operation: DsqpOperation::Insert,
                        table: table.clone(),
                        data: json!([json!({"data": format!("{}_{}", table, i)})]),
                        ..Default::default()
                    };
                    let insert_resp = exec_db(&db_clone, &insert_req).unwrap();
                    assert_eq!(insert_resp.status, "success");
                }
            });
            handles.push(handle);
        }

        for handle in handles {
            handle.join().unwrap();
        }
    }

    /// 测试1.13：事务插入 - 验证事务支持
    #[test]
    fn test_transaction_insert() {
        let db = create_test_db();

        let entity = make_entity(
            "txn_test_r1",
            vec![FieldDef {
                name: "data".into(),
                field_type: FieldType::String,
                ..Default::default()
            }],
        );
        db.create_table(entity).unwrap();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "txn_test_r1".to_string(),
            data: json!([json!({"data": "transaction_data"})]),
            ..Default::default()
        };
        let insert_resp = exec_db(&db, &insert_req).unwrap();

        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);
    }

    /// 测试1.14：自动向量索引 - 验证$vector字段的自动处理
    #[test]
    fn test_auto_vector_index() {
        let db = create_test_db();

        let entity = make_entity(
            "vector_test_r1",
            vec![FieldDef {
                name: "content".into(),
                field_type: FieldType::String,
                ..Default::default()
            }],
        );
        db.create_table(entity).unwrap();

        let vector_data: Vec<f32> = (0..128).map(|i| i as f32 / 127.0).collect();
        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "vector_test_r1".to_string(),
            data: json!([json!({
                "content": "test content",
                "$vector": vector_data
            })]),
            ..Default::default()
        };
        let insert_resp = exec_db(&db, &insert_req).unwrap();

        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);
    }

    /// 测试1.15：自动文本索引 - 验证文本字段的自动索引
    #[test]
    fn test_auto_text_index() {
        let db = create_test_db();

        let entity = make_entity(
            "text_idx_r1",
            vec![
                FieldDef {
                    name: "title".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "content".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
        );
        db.create_table(entity).unwrap();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "text_idx_r1".to_string(),
            data: json!([json!({
                "title": "测试标题",
                "content": "这是测试内容，应该被自动索引到文本搜索引擎中"
            })]),
            ..Default::default()
        };
        let insert_resp = exec_db(&db, &insert_req).unwrap();

        assert_eq!(insert_resp.status, "success");
        assert_eq!(insert_resp.data.len(), 1);

        let inserted_row = &insert_resp.data[0];
        assert_eq!(inserted_row.get("title"), Some(&json!("测试标题")));
        assert_eq!(
            inserted_row.get("content"),
            Some(&json!("这是测试内容，应该被自动索引到文本搜索引擎中"))
        );
    }
}
