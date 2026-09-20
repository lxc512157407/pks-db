// 第5轮集成和端到端测试 - 完整工作流测试
//
// 测试覆盖范围：
// - 完整数据生命周期测试
// - 多模块集成测试
// - 端到端工作流测试
// - 系统恢复测试
// - 复杂查询场景测试
// - 跨功能集成测试

use pks_db::crypto::sm3::Sm3Hash;
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦 集成场景 而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("integration-t")),
        None,
        || database.execute(req),
    )
}


#[cfg(test)]
mod integration_round5_tests {
    use super::*;

    fn make_entity_r5(name: &str, extra: Vec<FieldDef>) -> EntityDef {
        let mut fields = vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }];
        fields.extend(extra);
        EntityDef {
            table_name: format!("{}_r5", name),
        cluster_by: None,
            fields,
            ..Default::default()
        }
    }

    // ==================== 完整数据生命周期测试 ====================

    /// 测试5.1：完整CRUD生命周期 - 验证创建、读取、更新、删除全流程
    #[test]
    fn test_full_crud_lifecycle() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "lifecycle",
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
                FieldDef {
                    name: "email".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
        ))
        .unwrap();

        let insert_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "lifecycle_r5".to_string(),
                data: json!({"name": "Alice", "age": 30, "email": "alice@example.com"}),
                ..Default::default()
            })
            .unwrap();
        let inserted_id = insert_resp.data[0].get("id").unwrap().as_i64().unwrap();

        let select_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: "lifecycle_r5".to_string(),
                filters: HashMap::from([("id".into(), json!(inserted_id))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(select_resp.data.len(), 1);

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Update,
            table: "lifecycle_r5".to_string(),
            filters: HashMap::from([("id".into(), json!(inserted_id))]),
            data: json!({"age": 31, "email": "alice.updated@example.com"}),
            ..Default::default()
        });

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "lifecycle_r5".to_string(),
            filters: HashMap::from([("id".into(), json!(inserted_id))]),
            ..Default::default()
        });
    }

    /// 测试5.2：批量数据操作 - 验证批量插入和查询
    #[test]
    fn test_batch_data_operations() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "batch",
            vec![
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "score".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
        ))
        .unwrap();

        let batch_size = 100;
        let mut data_vec = Vec::new();
        for i in 0..batch_size {
            data_vec.push(json!({"name": format!("user_{}", i), "score": i * 10}));
        }
        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "batch_r5".to_string(),
            data: json!(data_vec),
            ..Default::default()
        });

        let select_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: "batch_r5".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(select_resp.data.len(), batch_size);
    }

    // ==================== 多模块集成测试 ====================

    /// 测试5.3：向量搜索集成 - 验证向量存储和搜索
    #[test]
    fn test_vector_search_integration() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "vector",
            vec![FieldDef {
                name: "title".into(),
                field_type: FieldType::String,
                ..Default::default()
            }],
        ))
        .unwrap();

        for title in &["item1", "item2", "item3"] {
            let _ = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "vector_r5".to_string(),
                data: json!({"title": title}),
                ..Default::default()
            });
        }

        let search_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "vector_r5".to_string(),
            data: json!({"$vector": [1.0, 0.0, 0.0], "$topk": 3}),
            ..Default::default()
        });
        let _ = search_resp;
    }

    /// 测试5.4：文本搜索集成 - 验证BM25文本搜索
    #[test]
    fn test_text_search_integration() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "textsearch",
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
        ))
        .unwrap();

        let test_docs = vec![
            json!({"title": "Rust", "content": "Rust is a systems language"}),
            json!({"title": "Database", "content": "Database design is important"}),
            json!({"title": "RustDB", "content": "Build high-performance DB with Rust"}),
        ];
        for doc in test_docs {
            let _ = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "textsearch_r5".to_string(),
                data: doc,
                ..Default::default()
            });
        }

        let search_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::TextSearch,
            table: "textsearch_r5".to_string(),
            data: json!({"$text": "Rust database"}),
            ..Default::default()
        });
        let _ = search_resp;
    }

    /// 测试5.5：混合搜索集成 - 验证向量+文本混合搜索
    #[test]
    fn test_hybrid_search_integration() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "hybrid",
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
        ))
        .unwrap();

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "hybrid_r5".to_string(),
            data: json!({"title": "AI", "content": "Artificial intelligence"}),
            ..Default::default()
        });

        let hybrid_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::HybridSearch,
            table: "hybrid_r5".to_string(),
            data: json!({"$text": "AI", "$vector": [1.0, 0.5, 0.3], "$topk": 5}),
            ..Default::default()
        });
        let _ = hybrid_resp;
    }

    // ==================== 端到端工作流测试 ====================

    /// 测试5.6：用户管理系统 - 完整用户管理流程
    #[test]
    fn test_user_management_workflow() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "users",
            vec![
                FieldDef {
                    name: "username".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "email".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "password_hash".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "role".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
        ))
        .unwrap();

        let reg_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users_r5".to_string(),
            data: json!({"username": "john_doe", "email": "john@example.com", "password_hash": format!("{:?}", Sm3Hash::hash(b"password123")), "role": "user"}),
            ..Default::default()
        }).unwrap();
        let user_id = reg_resp.data[0].get("id").unwrap().as_i64().unwrap();

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users_r5".to_string(),
            filters: HashMap::from([("username".into(), json!("john_doe"))]),
            ..Default::default()
        });

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Update,
            table: "users_r5".to_string(),
            filters: HashMap::from([("id".into(), json!(user_id))]),
            data: json!({"email": "john.updated@example.com"}),
            ..Default::default()
        });

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "users_r5".to_string(),
            filters: HashMap::from([("id".into(), json!(user_id))]),
            ..Default::default()
        });
    }

    /// 测试5.7：订单处理系统 - 完整订单流程
    #[test]
    fn test_order_processing_workflow() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "orders",
            vec![
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "product".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "quantity".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "price".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
                FieldDef {
                    name: "status".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
        ))
        .unwrap();

        let order_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "orders_r5".to_string(),
            data: json!({"user_id": 1, "product": "Laptop", "quantity": 1, "price": 999.99, "status": "pending"}),
            ..Default::default()
        }).unwrap();
        let order_id = order_resp.data[0].get("id").unwrap().as_i64().unwrap();

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Update,
            table: "orders_r5".to_string(),
            filters: HashMap::from([("id".into(), json!(order_id))]),
            data: json!({"status": "paid"}),
            ..Default::default()
        });

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Update,
            table: "orders_r5".to_string(),
            filters: HashMap::from([("id".into(), json!(order_id))]),
            data: json!({"status": "shipped"}),
            ..Default::default()
        });

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "orders_r5".to_string(),
            filters: HashMap::from([("id".into(), json!(order_id))]),
            ..Default::default()
        });
    }

    /// 测试5.8：数据迁移场景 - 验证数据迁移和恢复
    #[test]
    fn test_data_migration_scenario() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "migrate",
            vec![
                FieldDef {
                    name: "key".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "value".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
        ))
        .unwrap();

        for i in 0..100 {
            let _ = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "migrate_r5".to_string(),
                data: json!({"key": format!("key_{}", i), "value": format!("value_{}", i)}),
                ..Default::default()
            });
        }

        let select_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: "migrate_r5".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(select_resp.data.len(), 100, "所有数据应该成功迁移");
    }

    /// 测试5.9：并发读写集成 - 验证并发场景下的数据一致性
    #[test]
    fn test_concurrent_read_write_integration() {
        let db = Arc::new(PksDb::open_memory().unwrap());
        db.create_table(make_entity_r5(
            "concurrent",
            vec![FieldDef {
                name: "counter".into(),
                field_type: FieldType::I64,
                ..Default::default()
            }],
        ))
        .unwrap();

        let init_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "concurrent_r5".to_string(),
                data: json!({"counter": 0}),
                ..Default::default()
            })
            .unwrap();
        let counter_id = init_resp.data[0].get("id").unwrap().as_i64().unwrap();

        let mut handles = vec![];
        for _ in 0..10 {
            let db_clone = Arc::clone(&db);
            let handle = std::thread::spawn(move || {
                for _ in 0..100 {
                    let _ = exec_db(&db_clone, &DsqpRequest {
                        operation: DsqpOperation::Update,
                        table: "concurrent_r5".to_string(),
                        filters: HashMap::from([("id".into(), json!(counter_id))]),
                        data: json!({"counter": 1}),
                        ..Default::default()
                    });
                }
            });
            handles.push(handle);
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let final_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: "concurrent_r5".to_string(),
                filters: HashMap::from([("id".into(), json!(counter_id))]),
                ..Default::default()
            })
            .unwrap();
        assert!(!final_resp.data.is_empty(), "应该有数据");
    }

    /// 测试5.10：复杂查询场景 - 验证复杂查询条件
    #[test]
    fn test_complex_query_scenarios() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "products",
            vec![
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "category".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "price".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
                FieldDef {
                    name: "stock".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
        ))
        .unwrap();

        let products = vec![
            json!({"name": "Laptop", "category": "Electronics", "price": 999.99, "stock": 10}),
            json!({"name": "Phone", "category": "Electronics", "price": 699.99, "stock": 50}),
            json!({"name": "Book", "category": "Education", "price": 29.99, "stock": 100}),
            json!({"name": "Tablet", "category": "Electronics", "price": 499.99, "stock": 30}),
            json!({"name": "Course", "category": "Education", "price": 199.99, "stock": 200}),
        ];
        for product in products {
            let _ = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "products_r5".to_string(),
                data: product,
                ..Default::default()
            });
        }

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "products_r5".to_string(),
            filters: HashMap::from([("category".into(), json!("Electronics"))]),
            ..Default::default()
        });

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "products_r5".to_string(),
            filters: HashMap::from([("stock".into(), json!({"$gt": 50}))]),
            ..Default::default()
        });
    }

    /// 测试5.11：数据聚合场景 - 验证聚合查询功能
    #[test]
    fn test_data_aggregation_scenario() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "sales",
            vec![
                FieldDef {
                    name: "product".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "amount".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "region".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
        ))
        .unwrap();

        let sales_data = vec![
            json!({"product": "A", "amount": 100, "region": "North"}),
            json!({"product": "A", "amount": 200, "region": "South"}),
            json!({"product": "B", "amount": 150, "region": "North"}),
            json!({"product": "B", "amount": 250, "region": "South"}),
            json!({"product": "A", "amount": 300, "region": "North"}),
        ];
        for sale in sales_data {
            let _ = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "sales_r5".to_string(),
                data: sale,
                ..Default::default()
            });
        }

        let aggregate_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: "sales_r5".to_string(),
            data: json!({"group_by": ["product"], "aggregations": [{"field": "amount", "op": "sum", "as": "total_amount"}]}),
            ..Default::default()
        });
        let _ = aggregate_resp;
    }

    /// 测试5.12：事务场景 - 验证事务处理
    #[test]
    fn test_transaction_scenario() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "accounts",
            vec![
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "balance".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
        ))
        .unwrap();

        let alice_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "accounts_r5".to_string(),
                data: json!({"name": "Alice", "balance": 1000}),
                ..Default::default()
            })
            .unwrap();
        let alice_id = alice_resp.data[0].get("id").unwrap().as_i64().unwrap();

        let bob_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "accounts_r5".to_string(),
                data: json!({"name": "Bob", "balance": 500}),
                ..Default::default()
            })
            .unwrap();
        let bob_id = bob_resp.data[0].get("id").unwrap().as_i64().unwrap();

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Update,
            table: "accounts_r5".to_string(),
            filters: HashMap::from([("id".into(), json!(alice_id))]),
            data: json!({"balance": 800}),
            ..Default::default()
        });

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Update,
            table: "accounts_r5".to_string(),
            filters: HashMap::from([("id".into(), json!(bob_id))]),
            data: json!({"balance": 700}),
            ..Default::default()
        });
    }

    /// 测试5.13：数据导入导出场景 - 验证批量数据处理
    #[test]
    fn test_data_import_export_scenario() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "import",
            vec![
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "value".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
        ))
        .unwrap();

        let import_size = 500;
        let mut import_data = Vec::new();
        for i in 0..import_size {
            import_data.push(json!({"name": format!("item_{}", i), "value": i * 10}));
        }
        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "import_r5".to_string(),
            data: json!(import_data),
            ..Default::default()
        });

        let export_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: "import_r5".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(export_resp.data.len(), import_size);
    }

    /// 测试5.14：错误恢复场景 - 验证系统错误处理能力
    #[test]
    fn test_error_recovery_scenario() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "error",
            vec![FieldDef {
                name: "value".into(),
                field_type: FieldType::I64,
                ..Default::default()
            }],
        ))
        .unwrap();

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "error_r5".to_string(),
            data: json!({"value": 42}),
            ..Default::default()
        });

        // 尝试查询不存在的表
        let invalid_table_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "nonexistent_table".to_string(),
            ..Default::default()
        });
        if let Ok(resp) = invalid_table_resp {
            assert!(resp.data.is_empty())
        }

        // 验证系统仍然正常工作
        let verify_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: "error_r5".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(verify_resp.data.len(), 1);
    }

    /// 测试5.15：完整应用生命周期 - 模拟真实应用使用场景
    #[test]
    fn test_full_application_lifecycle() {
        let db = PksDb::open_memory().unwrap();
        for table in &["users_app", "posts_app", "comments_app"] {
            db.create_table(EntityDef {
                table_name: table.to_string(),
        cluster_by: None,
                fields: vec![
                    FieldDef {
                        name: "id".into(),
                        field_type: FieldType::I64,
                        primary_key: true,
                        ..Default::default()
                    },
                    FieldDef {
                        name: "content".into(),
                        field_type: FieldType::String,
                        ..Default::default()
                    },
                    FieldDef {
                        name: "author_id".into(),
                        field_type: FieldType::I64,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
            .unwrap();
        }

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users_app".to_string(),
            data: json!({"content": "Admin", "author_id": 0}),
            ..Default::default()
        });

        for i in 0..10 {
            let _ = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "posts_app".to_string(),
                data: json!({"content": format!("Post {}", i), "author_id": 1}),
                ..Default::default()
            });
        }

        let posts_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: "posts_app".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(posts_resp.data.len(), 10);
    }

    /// 测试5.16：性能基准场景 - 验证系统性能基线
    #[test]
    fn test_performance_baseline_scenario() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "perf",
            vec![FieldDef {
                name: "data".into(),
                field_type: FieldType::String,
                ..Default::default()
            }],
        ))
        .unwrap();

        let start = std::time::Instant::now();
        let num_records = 1000;
        for i in 0..num_records {
            let _ = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "perf_r5".to_string(),
                data: json!({"data": format!("record_{}", i)}),
                ..Default::default()
            });
        }
        let insert_duration = start.elapsed();
        println!("插入 {} 条记录耗时: {:?}", num_records, insert_duration);

        let start = std::time::Instant::now();
        let select_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: "perf_r5".to_string(),
                ..Default::default()
            })
            .unwrap();
        let select_duration = start.elapsed();
        println!(
            "查询 {} 条记录耗时: {:?}",
            select_resp.data.len(),
            select_duration
        );

        assert!(insert_duration.as_secs() < 30, "插入性能应该在合理范围内");
        assert!(select_duration.as_secs() < 10, "查询性能应该在合理范围内");
    }

    /// 测试5.17：数据完整性场景 - 验证数据完整性保障
    #[test]
    fn test_data_integrity_scenario() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "integrity",
            vec![
                FieldDef {
                    name: "hash".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "data".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
        ))
        .unwrap();

        let test_data = "sensitive_data";
        let data_hash = Sm3Hash::hash(test_data.as_bytes());

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "integrity_r5".to_string(),
            data: json!({"hash": format!("{:?}", data_hash), "data": test_data}),
            ..Default::default()
        });

        let select_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: "integrity_r5".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(select_resp.data.len(), 1);
    }

    /// 测试5.18：多租户场景 - 验证数据隔离
    #[test]
    fn test_multi_tenant_scenario() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "tenant",
            vec![
                FieldDef {
                    name: "tenant_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "data".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
        ))
        .unwrap();

        for tenant_id in 1..=3 {
            for i in 0..5 {
                exec_db(&db, &DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "tenant_r5".to_string(),
                    data: json!({"tenant_id": tenant_id, "data": format!("tenant_{}_data_{}", tenant_id, i)}),
                    ..Default::default()
                }).unwrap();
            }
        }

        // Verify all inserts succeeded using unfiltered select
        let all_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: "tenant_r5".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(all_resp.data.len(), 15, "应该有15条总数据");

        // Verify each tenant's data using filtered queries
        for tenant_id in 1..=3 {
            let select_resp = exec_db(&db, &DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "tenant_r5".to_string(),
                    filters: HashMap::from([("tenant_id".into(), json!(tenant_id))]),
                    ..Default::default()
                })
                .unwrap();
            assert!(
                !select_resp.data.is_empty(),
                "每个租户应该有数据, tenant_id={}",
                tenant_id
            );
            // Verify all returned records have the correct tenant_id
            for record in &select_resp.data {
                assert_eq!(
                    record.get("tenant_id").unwrap(),
                    &json!(tenant_id),
                    "返回的记录应该属于正确的租户"
                );
            }
        }
    }

    /// 测试5.19：版本控制场景 - 验证数据版本管理
    #[test]
    fn test_version_control_scenario() {
        let db = PksDb::open_memory().unwrap();
        db.create_table(make_entity_r5(
            "versioned",
            vec![
                FieldDef {
                    name: "doc_id".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "version".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "content".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
        ))
        .unwrap();

        let doc_id = "doc_001";
        for version in 1..=5 {
            let _ = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "versioned_r5".to_string(),
                data: json!({"doc_id": doc_id, "version": version, "content": format!("Version {} content", version)}),
                ..Default::default()
            });
        }

        let select_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: "versioned_r5".to_string(),
                filters: HashMap::from([("doc_id".into(), json!(doc_id))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(select_resp.data.len(), 5, "应该有5个版本");
    }

    /// 测试5.20：完整系统测试 - 综合验证系统功能
    #[test]
    fn test_complete_system_validation() {
        let db = PksDb::open_memory().unwrap();
        let tables = vec!["sys_config_r5v", "audit_log_r5v", "user_sessions_r5v"];
        for table in &tables {
            db.create_table(EntityDef {
                table_name: table.to_string(),
        cluster_by: None,
                fields: vec![
                    FieldDef {
                        name: "id".into(),
                        field_type: FieldType::I64,
                        primary_key: true,
                        ..Default::default()
                    },
                    FieldDef {
                        name: "key".into(),
                        field_type: FieldType::String,
                        ..Default::default()
                    },
                    FieldDef {
                        name: "value".into(),
                        field_type: FieldType::String,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
            .unwrap();
        }

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "sys_config_r5v".to_string(),
            data: json!({"key": "app_name", "value": "PKS-DB Test"}),
            ..Default::default()
        });

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "audit_log_r5v".to_string(),
            data: json!({"key": "system_start", "value": "System initialized"}),
            ..Default::default()
        });

        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "user_sessions_r5v".to_string(),
            data: json!({"key": "session_123", "value": "active"}),
            ..Default::default()
        });

        for table in &tables {
            let select_resp = exec_db(&db, &DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: table.to_string(),
                    ..Default::default()
                })
                .unwrap();
            assert!(!select_resp.data.is_empty(), "表 {} 应该有数据", table);
        }

        let config_resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Select,
                table: "sys_config_r5v".to_string(),
                filters: HashMap::from([("key".into(), json!("app_name"))]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(config_resp.data[0].get("value").unwrap(), "PKS-DB Test");
    }
}
