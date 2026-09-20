//! Protocol 零覆盖率模块补充测试
//!
//! 目标模块：
//! - protocol/operation_helpers.rs: 0.00%
//! - protocol/event.rs: 0.00%
//! - entity/schema.rs: 0.00%
//!
//! 专注于：
//! 1. operation_helpers 的 FromStr 实现
//! 2. event 的数据结构和序列化
//! 3. schema 的序列化和反序列化

use pks_db::entity::entity_def::EntityDef;
use pks_db::entity::field::{FieldDef, FieldType};
use pks_db::entity::schema::{deserialize_entity, serialize_entity};
use pks_db::protocol::event::{ChangeEvent, ChangeEventType};
use pks_db::protocol::operation::DsqpOperation;
use serde_json::json;
use std::collections::HashMap;
use std::str::FromStr;

// ========================================
// operation_helpers.rs 测试 (FromStr for DsqpOperation)
// ========================================

#[test]
fn test_operation_from_str_basic_crud() {
    // 基础 CRUD 操作
    assert_eq!(
        DsqpOperation::from_str("select").unwrap(),
        DsqpOperation::Select
    );
    assert_eq!(
        DsqpOperation::from_str("insert").unwrap(),
        DsqpOperation::Insert
    );
    assert_eq!(
        DsqpOperation::from_str("upsert").unwrap(),
        DsqpOperation::Upsert
    );
    assert_eq!(
        DsqpOperation::from_str("update").unwrap(),
        DsqpOperation::Update
    );
    assert_eq!(
        DsqpOperation::from_str("delete").unwrap(),
        DsqpOperation::Delete
    );
}

#[test]
fn test_operation_from_str_bulk_operations() {
    // 批量操作
    assert_eq!(
        DsqpOperation::from_str("bulk_insert").unwrap(),
        DsqpOperation::BulkInsert
    );
    assert_eq!(
        DsqpOperation::from_str("bulk_upsert").unwrap(),
        DsqpOperation::BulkUpsert
    );
    assert_eq!(
        DsqpOperation::from_str("aggregate").unwrap(),
        DsqpOperation::Aggregate
    );
}

#[test]
fn test_operation_from_str_search_operations() {
    // 搜索操作（支持 snake_case 和 camelCase 别名）
    assert_eq!(
        DsqpOperation::from_str("vectorsearch").unwrap(),
        DsqpOperation::VectorSearch
    );
    assert_eq!(
        DsqpOperation::from_str("vector_search").unwrap(),
        DsqpOperation::VectorSearch
    );

    assert_eq!(
        DsqpOperation::from_str("textsearch").unwrap(),
        DsqpOperation::TextSearch
    );
    assert_eq!(
        DsqpOperation::from_str("text_search").unwrap(),
        DsqpOperation::TextSearch
    );

    assert_eq!(
        DsqpOperation::from_str("hybridsearch").unwrap(),
        DsqpOperation::HybridSearch
    );
    assert_eq!(
        DsqpOperation::from_str("hybrid_search").unwrap(),
        DsqpOperation::HybridSearch
    );
}

#[test]
fn test_operation_from_str_agent_memory() {
    // Agent Memory 操作
    assert_eq!(
        DsqpOperation::from_str("observe").unwrap(),
        DsqpOperation::Observe
    );
    assert_eq!(
        DsqpOperation::from_str("actuate").unwrap(),
        DsqpOperation::Actuate
    );
    assert_eq!(
        DsqpOperation::from_str("subscribe").unwrap(),
        DsqpOperation::Subscribe
    );
    assert_eq!(
        DsqpOperation::from_str("remember").unwrap(),
        DsqpOperation::Remember
    );
    assert_eq!(
        DsqpOperation::from_str("recall").unwrap(),
        DsqpOperation::Recall
    );
    assert_eq!(
        DsqpOperation::from_str("forget").unwrap(),
        DsqpOperation::Forget
    );
}

#[test]
fn test_operation_from_str_transaction_workflow() {
    // 事务和工作流操作
    assert_eq!(
        DsqpOperation::from_str("saga").unwrap(),
        DsqpOperation::Saga
    );
    assert_eq!(
        DsqpOperation::from_str("pipeline").unwrap(),
        DsqpOperation::Pipeline
    );
    assert_eq!(
        DsqpOperation::from_str("call").unwrap(),
        DsqpOperation::Call
    );
    assert_eq!(
        DsqpOperation::from_str("begin").unwrap(),
        DsqpOperation::Begin
    );
    assert_eq!(
        DsqpOperation::from_str("commit").unwrap(),
        DsqpOperation::Commit
    );
    assert_eq!(
        DsqpOperation::from_str("rollback").unwrap(),
        DsqpOperation::Rollback
    );
}

#[test]
fn test_operation_from_str_dedup_operations() {
    // 去重操作
    assert_eq!(
        DsqpOperation::from_str("dedup_check").unwrap(),
        DsqpOperation::DedupCheck
    );
    assert_eq!(
        DsqpOperation::from_str("dedup_find").unwrap(),
        DsqpOperation::DedupFind
    );
}

#[test]
fn test_operation_from_str_graph_operations() {
    // 图操作
    assert_eq!(
        DsqpOperation::from_str("graph_add_edge").unwrap(),
        DsqpOperation::GraphAddEdge
    );
    assert_eq!(
        DsqpOperation::from_str("graph_query_edge").unwrap(),
        DsqpOperation::GraphQueryEdge
    );
    assert_eq!(
        DsqpOperation::from_str("graph_query_degree").unwrap(),
        DsqpOperation::GraphQueryDegree
    );
    assert_eq!(
        DsqpOperation::from_str("graph_top_nodes").unwrap(),
        DsqpOperation::GraphTopNodes
    );
}

#[test]
fn test_operation_from_str_alt_index_camal() {
    // ALT-Index 和 CAMAL 操作
    assert_eq!(
        DsqpOperation::from_str("alt_index_build").unwrap(),
        DsqpOperation::AltIndexBuild
    );
    assert_eq!(
        DsqpOperation::from_str("alt_index_lookup").unwrap(),
        DsqpOperation::AltIndexLookup
    );
    assert_eq!(
        DsqpOperation::from_str("alt_index_stats").unwrap(),
        DsqpOperation::AltIndexStats
    );
    assert_eq!(
        DsqpOperation::from_str("camal_tune").unwrap(),
        DsqpOperation::CamalTune
    );
    assert_eq!(
        DsqpOperation::from_str("camal_status").unwrap(),
        DsqpOperation::CamalStatus
    );
}

#[test]
fn test_operation_from_str_knowledge_graph() {
    // 知识图谱操作
    assert_eq!(
        DsqpOperation::from_str("kg_add_triple").unwrap(),
        DsqpOperation::KgAddTriple
    );
    assert_eq!(
        DsqpOperation::from_str("kg_query").unwrap(),
        DsqpOperation::KgQuery
    );
    assert_eq!(
        DsqpOperation::from_str("kg_path_query").unwrap(),
        DsqpOperation::KgPathQuery
    );
    assert_eq!(
        DsqpOperation::from_str("kg_transitive_closure").unwrap(),
        DsqpOperation::KgTransitiveClosure
    );
    assert_eq!(
        DsqpOperation::from_str("kg_forward_reason").unwrap(),
        DsqpOperation::KgForwardReason
    );
    assert_eq!(
        DsqpOperation::from_str("kg_stats").unwrap(),
        DsqpOperation::KgStats
    );
}

#[test]
fn test_operation_from_str_columnar_operations() {
    // 列存引擎操作
    assert_eq!(
        DsqpOperation::from_str("columnar_create").unwrap(),
        DsqpOperation::ColumnarCreate
    );
    assert_eq!(
        DsqpOperation::from_str("columnar_insert").unwrap(),
        DsqpOperation::ColumnarInsert
    );
    assert_eq!(
        DsqpOperation::from_str("columnar_scan").unwrap(),
        DsqpOperation::ColumnarScan
    );
    assert_eq!(
        DsqpOperation::from_str("columnar_aggregate").unwrap(),
        DsqpOperation::ColumnarAggregate
    );
    assert_eq!(
        DsqpOperation::from_str("columnar_filter").unwrap(),
        DsqpOperation::ColumnarFilter
    );
}

#[test]
fn test_operation_from_str_auto_embed_operations() {
    // Auto-Embed 和 GraphRAG 操作
    assert_eq!(
        DsqpOperation::from_str("auto_embed_config").unwrap(),
        DsqpOperation::AutoEmbedConfig
    );
    assert_eq!(
        DsqpOperation::from_str("auto_embed_status").unwrap(),
        DsqpOperation::AutoEmbedStatus
    );
    assert_eq!(
        DsqpOperation::from_str("auto_embed").unwrap(),
        DsqpOperation::AutoEmbed
    );
    assert_eq!(
        DsqpOperation::from_str("graph_rag_insert").unwrap(),
        DsqpOperation::GraphRagInsert
    );
    assert_eq!(
        DsqpOperation::from_str("graph_rag_search").unwrap(),
        DsqpOperation::GraphRagSearch
    );
    assert_eq!(
        DsqpOperation::from_str("graph_rag_communities").unwrap(),
        DsqpOperation::GraphRagCommunities
    );
    assert_eq!(
        DsqpOperation::from_str("graph_rag_batch_search").unwrap(),
        DsqpOperation::GraphRagBatchSearch
    );
}

#[test]
fn test_operation_from_str_diskann_alternative_name() {
    // DiskANN 支持别名
    assert_eq!(
        DsqpOperation::from_str("diskann_search").unwrap(),
        DsqpOperation::DiskAnnSearch
    );
    assert_eq!(
        DsqpOperation::from_str("disk_ann_search").unwrap(),
        DsqpOperation::DiskAnnSearch
    );
}

#[test]
fn test_operation_from_str_backup_restore() {
    // 备份和恢复操作
    assert_eq!(
        DsqpOperation::from_str("backup").unwrap(),
        DsqpOperation::Backup
    );
    assert_eq!(
        DsqpOperation::from_str("restore").unwrap(),
        DsqpOperation::Restore
    );
}

#[test]
fn test_operation_from_str_index_maintenance() {
    // 索引维护操作
    assert_eq!(
        DsqpOperation::from_str("vector_compact").unwrap(),
        DsqpOperation::VectorCompact
    );
    assert_eq!(
        DsqpOperation::from_str("vector_range_search").unwrap(),
        DsqpOperation::VectorRangeSearch
    );
    assert_eq!(
        DsqpOperation::from_str("dedup_vector").unwrap(),
        DsqpOperation::DedupVector
    );
}

#[test]
fn test_operation_from_str_v3_paper_operations() {
    // v3.8 论文优化操作
    assert_eq!(
        DsqpOperation::from_str("batch_vector_search").unwrap(),
        DsqpOperation::BatchVectorSearch
    );
    assert_eq!(
        DsqpOperation::from_str("vector_merge").unwrap(),
        DsqpOperation::VectorMerge
    );
    assert_eq!(
        DsqpOperation::from_str("vector_stats").unwrap(),
        DsqpOperation::VectorStats
    );
}

#[test]
fn test_operation_from_str_view_operations() {
    // 视图操作
    assert_eq!(
        DsqpOperation::from_str("create_view").unwrap(),
        DsqpOperation::CreateView
    );
    assert_eq!(
        DsqpOperation::from_str("drop_view").unwrap(),
        DsqpOperation::DropView
    );
    assert_eq!(
        DsqpOperation::from_str("query_view").unwrap(),
        DsqpOperation::QueryView
    );
    assert_eq!(
        DsqpOperation::from_str("drop_table").unwrap(),
        DsqpOperation::DropTable
    );
    assert_eq!(
        DsqpOperation::from_str("metrics").unwrap(),
        DsqpOperation::Metrics
    );
}

#[test]
fn test_operation_from_str_case_insensitive() {
    // 大小写不敏感
    assert_eq!(
        DsqpOperation::from_str("SELECT").unwrap(),
        DsqpOperation::Select
    );
    assert_eq!(
        DsqpOperation::from_str("Select").unwrap(),
        DsqpOperation::Select
    );
    assert_eq!(
        DsqpOperation::from_str("InSeRt").unwrap(),
        DsqpOperation::Insert
    );
    assert_eq!(
        DsqpOperation::from_str("UPDATE").unwrap(),
        DsqpOperation::Update
    );
}

#[test]
fn test_operation_from_str_invalid_operations() {
    // 无效操作应该返回错误
    assert!(DsqpOperation::from_str("invalid_operation").is_err());
    assert!(DsqpOperation::from_str("unknown").is_err());
    assert!(DsqpOperation::from_str("").is_err());
    assert!(DsqpOperation::from_str("selct").is_err()); // 拼写错误
    assert!(DsqpOperation::from_str("VECTORSEARCH").is_ok()); // 大小写不敏感
}

#[test]
fn test_operation_from_str_error_messages_contain_operation_name() {
    // 错误消息应该包含操作名称
    let result = DsqpOperation::from_str("foo_bar");
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.contains("foo_bar"));
    assert!(error.contains("unknown operation"), "错误应说明未知操作（i18n 后）");
}

// ========================================
// event.rs 测试
// ========================================

#[test]
fn test_change_event_type_variants() {
    // 测试所有 ChangeEventType 变体
    let insert_type = ChangeEventType::Insert;
    let update_type = ChangeEventType::Update;
    let delete_type = ChangeEventType::Delete;

    // 验证它们是不同的
    assert_ne!(insert_type, update_type);
    assert_ne!(update_type, delete_type);
    assert_ne!(insert_type, delete_type);

    // 验证它们可以克隆
    let _ = insert_type.clone();
    let _ = update_type.clone();
    let _ = delete_type.clone();
}

#[test]
fn test_change_event_basic_construction() {
    // 测试基本的事件构造
    let mut data = HashMap::new();
    data.insert("name".to_string(), json!("Alice"));
    data.insert("age".to_string(), json!(30));

    let event = ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "users".to_string(),
        id: 123,
        data: data.clone(),
        timestamp: 1234567890,
    };

    assert_eq!(event.event_type, ChangeEventType::Insert);
    assert_eq!(event.table, "users");
    assert_eq!(event.id, 123);
    assert_eq!(event.data, data);
    assert_eq!(event.timestamp, 1234567890);
}

#[test]
fn test_change_event_to_value_insert() {
    // 测试 Insert 事件的序列化
    let mut data = HashMap::new();
    data.insert("name".to_string(), json!("Bob"));

    let event = ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "test".to_string(),
        id: 1,
        data: data.clone(),
        timestamp: 1000,
    };

    let value = event.to_value();

    assert_eq!(value["event_type"], "insert");
    assert_eq!(value["table"], "test");
    assert_eq!(value["id"], 1);
    assert_eq!(value["data"], json!(data));
    assert_eq!(value["timestamp"], 1000);
}

#[test]
fn test_change_event_to_value_update() {
    // 测试 Update 事件的序列化
    let mut data = HashMap::new();
    data.insert("status".to_string(), json!("updated"));

    let event = ChangeEvent {
        event_type: ChangeEventType::Update,
        table: "tasks".to_string(),
        id: 42,
        data: data.clone(),
        timestamp: 2000,
    };

    let value = event.to_value();

    assert_eq!(value["event_type"], "update");
    assert_eq!(value["table"], "tasks");
    assert_eq!(value["id"], 42);
    assert_eq!(value["data"], json!(data));
    assert_eq!(value["timestamp"], 2000);
}

#[test]
fn test_change_event_to_value_delete() {
    // 测试 Delete 事件的序列化
    let mut data = HashMap::new();
    data.insert("deleted".to_string(), json!(true));

    let event = ChangeEvent {
        event_type: ChangeEventType::Delete,
        table: "logs".to_string(),
        id: 999,
        data: data.clone(),
        timestamp: 3000,
    };

    let value = event.to_value();

    assert_eq!(value["event_type"], "delete");
    assert_eq!(value["table"], "logs");
    assert_eq!(value["id"], 999);
    assert_eq!(value["data"], json!(data));
    assert_eq!(value["timestamp"], 3000);
}

#[test]
fn test_change_event_with_empty_data() {
    // 测试空数据的事件
    let data = HashMap::new();

    let event = ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "empty".to_string(),
        id: 1,
        data: data.clone(),
        timestamp: 4000,
    };

    let value = event.to_value();

    assert_eq!(value["event_type"], "insert");
    assert_eq!(value["data"], json!({})); // 空对象
}

#[test]
fn test_change_event_with_complex_data() {
    // 测试复杂数据结构
    let mut data = HashMap::new();
    data.insert(
        "metadata".to_string(),
        json!({
            "tags": ["important", "urgent"],
            "priority": 1
        }),
    );
    data.insert(
        "nested".to_string(),
        json!({
            "level1": {
                "level2": "deep_value"
            }
        }),
    );

    let event = ChangeEvent {
        event_type: ChangeEventType::Update,
        table: "complex".to_string(),
        id: 777,
        data: data.clone(),
        timestamp: 5000,
    };

    let value = event.to_value();

    assert_eq!(value["event_type"], "update");
    assert_eq!(value["table"], "complex");
    assert_eq!(value["id"], 777);
    assert_eq!(value["data"], json!(data));
    assert_eq!(value["timestamp"], 5000);
}

#[test]
fn test_change_event_clone() {
    // 测试事件克隆功能
    let mut data = HashMap::new();
    data.insert("field".to_string(), json!("value"));

    let event = ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "clone_test".to_string(),
        id: 100,
        data: data.clone(),
        timestamp: 6000,
    };

    let cloned_event = event.clone();

    // 逐个字段比较
    assert_eq!(event.event_type, cloned_event.event_type);
    assert_eq!(event.table, cloned_event.table);
    assert_eq!(event.id, cloned_event.id);
    assert_eq!(event.data.len(), cloned_event.data.len());
    assert_eq!(event.timestamp, cloned_event.timestamp);
}

#[test]
fn test_change_event_boundary_values() {
    // 测试边界值
    let test_cases: Vec<(i64, &str)> = vec![
        (0, "min_id"),
        (i64::MAX, "max_id"),
        (-1, "negative_id"),
        (1000, "normal_id"),
    ];

    for (id, table_name) in test_cases {
        let event = ChangeEvent {
            event_type: ChangeEventType::Insert,
            table: table_name.to_string(),
            id,
            data: HashMap::new(),
            timestamp: 7000,
        };

        let value = event.to_value();
        assert_eq!(value["id"], id);
        assert_eq!(value["table"], table_name);
    }
}

// ========================================
// entity/schema.rs 测试
// ========================================

#[test]
fn test_serialize_entity_basic() {
    // 测试基本实体定义的序列化
    let entity_def = EntityDef {
        table_name: "test_entity".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                nullable: false,
                primary_key: true,
                default: None,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                nullable: false,
                primary_key: false,
                default: None,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let result = serialize_entity(&entity_def);
    assert!(result.is_ok());

    let serialized = result.unwrap();
    assert!(!serialized.is_empty());
    assert!(serialized.len() > 10); // 应该有实际内容
}

#[test]
fn test_deserialize_entity_basic() {
    // 测试基本实体定义的反序列化
    let entity_def = EntityDef {
        table_name: "test_deserialize".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "key".to_string(),
            field_type: FieldType::I64,
            nullable: false,
            primary_key: true,
            default: None,
            indexed: true,
            ..Default::default()
        }],
        ..Default::default()
    };

    // 先序列化
    let serialized = serialize_entity(&entity_def).unwrap();

    // 再反序列化
    let result = deserialize_entity(&serialized);
    assert!(result.is_ok());

    let deserialized = result.unwrap();
    assert_eq!(deserialized.table_name, "test_deserialize");
    assert_eq!(deserialized.fields.len(), 1);
    assert_eq!(deserialized.fields[0].name, "key");
    assert_eq!(deserialized.fields[0].field_type, FieldType::I64);
}

#[test]
fn test_serialize_deserialize_roundtrip() {
    // 测试序列化/反序列化的往返一致性
    let original_entity = EntityDef {
        table_name: "roundtrip_test".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                nullable: false,
                primary_key: true,
                default: None,
                ..Default::default()
            },
            FieldDef {
                name: "email".to_string(),
                field_type: FieldType::String,
                nullable: true,
                primary_key: false,
                default: None,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "score".to_string(),
                field_type: FieldType::F64,
                nullable: false,
                primary_key: false,
                default: None,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    // 序列化
    let serialized = serialize_entity(&original_entity).unwrap();

    // 反序列化
    let restored = deserialize_entity(&serialized).unwrap();

    // 验证所有属性
    assert_eq!(restored.table_name, original_entity.table_name);
    assert_eq!(restored.fields.len(), original_entity.fields.len());

    for (i, field) in restored.fields.iter().enumerate() {
        assert_eq!(field.name, original_entity.fields[i].name);
        assert_eq!(field.field_type, original_entity.fields[i].field_type);
        assert_eq!(field.nullable, original_entity.fields[i].nullable);
        assert_eq!(field.primary_key, original_entity.fields[i].primary_key);
        assert_eq!(field.indexed, original_entity.fields[i].indexed);
    }
}

#[test]
fn test_deserialize_entity_invalid_data() {
    // 测试无效数据的反序列化
    let invalid_data = vec![0xFF, 0xFF, 0xFF, 0xFF]; // 无效的二进制数据

    let result = deserialize_entity(&invalid_data);
    assert!(result.is_err());

    if let Err(e) = result {
        assert!(matches!(e, pks_db::PksError::Internal(_)));
        let error_msg = format!("{}", e);
        assert!(error_msg.contains("schema deserialization failed"));
    }
}

#[test]
fn test_deserialize_entity_empty_data() {
    // 测试空数据的反序列化
    let empty_data = vec![];

    let result = deserialize_entity(&empty_data);
    assert!(result.is_err());

    if let Err(e) = result {
        assert!(matches!(e, pks_db::PksError::Internal(_)));
    }
}

#[test]
fn test_serialize_entity_complex_fields() {
    // 测试复杂字段的序列化
    let entity_def = EntityDef {
        table_name: "complex_entity".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                nullable: false,
                primary_key: true,
                default: None,
                indexed: true,
                sensitive: true,
                ..Default::default()
            },
            FieldDef {
                name: "secret".to_string(),
                field_type: FieldType::String,
                nullable: true,
                primary_key: false,
                default: None,
                hidden: true,
                ..Default::default()
            },
            FieldDef {
                name: "score".to_string(),
                field_type: FieldType::F64,
                nullable: false,
                primary_key: false,
                default: None,
                zone_map: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let serialized = serialize_entity(&entity_def).unwrap();
    let restored = deserialize_entity(&serialized).unwrap();

    assert_eq!(restored.table_name, "complex_entity");
    assert_eq!(restored.fields.len(), 3);
    assert_eq!(restored.fields[0].field_type, FieldType::I64);
    assert!(restored.fields[0].indexed);
    assert!(restored.fields[0].sensitive);
    assert!(restored.fields[1].hidden);
    assert_eq!(restored.fields[2].field_type, FieldType::F64);
    assert!(restored.fields[2].zone_map);
}

#[test]
fn test_serialize_entity_empty_fields() {
    // 测试空字段列表的序列化
    let entity_def = EntityDef {
        table_name: "empty_fields".to_string(),
        cluster_by: None,
        fields: vec![],
        ..Default::default()
    };

    let serialized = serialize_entity(&entity_def).unwrap();
    let restored = deserialize_entity(&serialized).unwrap();

    assert_eq!(restored.table_name, "empty_fields");
    assert_eq!(restored.fields.len(), 0);
}

#[test]
fn test_serialize_entity_various_field_types() {
    // 测试所有字段类型的序列化
    let field_types = [
        FieldType::I64,
        FieldType::F64,
        FieldType::String,
        FieldType::Bool,
        FieldType::Json,
        FieldType::Bytes,
    ];

    for (i, field_type) in field_types.iter().enumerate() {
        let entity_def = EntityDef {
            table_name: format!("type_test_{}", i),
        cluster_by: None,
            fields: vec![FieldDef {
                name: format!("field_{}", i),
                field_type: field_type.clone(),
                nullable: i % 2 == 0,
                primary_key: i == 0,
                default: None,
                indexed: i % 2 == 0,
                ..Default::default()
            }],
            ..Default::default()
        };

        let serialized = serialize_entity(&entity_def).unwrap();
        let restored = deserialize_entity(&serialized).unwrap();

        assert_eq!(restored.fields[0].field_type, *field_type);
    }
}

#[test]
fn test_schema_namespace_constant() {
    // 测试 SCHEMA_NAMESPACE 常量
    use pks_db::entity::schema::SCHEMA_NAMESPACE;
    assert_eq!(SCHEMA_NAMESPACE, "__schema");
}
