/// 覆盖率驱动测试：协议模块最终全面覆盖
///
/// 补充任何剩余的测试缺口，确保100%覆盖率
use pks_db::protocol::*;
use serde_json::json;

// =========================================================================
// Default 实现测试
// =========================================================================

#[test]
fn dsqp_request_default_impl() {
    // 测试 DsqpRequest 的 Default 实现
    let request = DsqpRequest::default();

    assert_eq!(request.operation, DsqpOperation::Select);
    assert_eq!(request.table, "");
    assert!(request.filters.is_empty());
    assert!(request.fields.is_empty());
    assert_eq!(request.data, json!({}));
    assert!(request.via.is_empty());
    assert!(request.pagination.is_none());
    assert!(request.order_by.is_empty());
    assert!(request.sensitive.is_empty());
    assert!(request.response_template.is_none());
    assert!(!request.distinct);
    assert!(request.aggregate.is_none());
    assert!(request.vector.is_none());
    assert!(request.vector_normalized.is_none());
    assert!(request.top_k.is_none());
    assert!(request.score_threshold.is_none());
    assert!(request.filter_id.is_none());
    assert!(request.query_text.is_none());
    assert!(request.rrf_k.is_none());
    assert!(request.since.is_none());
    assert!(request.ttl.is_none());
    assert!(request.steps.is_empty());
    assert!(request.compensations.is_empty());
    assert!(request.error_policy.is_none());
    assert!(request.on_error.is_empty());
    assert!(request.pipeline_steps.is_empty());
    assert!(request.pipeline_steps_parallel.is_none());
    assert!(request.dedup_threshold.is_none());
    assert!(request.src.is_none());
    assert!(request.dst.is_none());
    assert!(request.weight.is_none());
    assert!(request.node.is_none());
    assert!(request.key.is_none());
    assert!(request.value.is_none());
    assert!(request.tune_rounds.is_none());
    assert!(request.subject.is_none());
    assert!(request.predicate.is_none());
    assert!(request.object.is_none());
    assert!(request.predicates.is_none());
    assert!(request.max_depth.is_none());
    assert!(request.column.is_none());
    assert!(request.agg_type.is_none());
    assert!(request.filter_op.is_none());
    assert!(request.filter_value.is_none());
    assert!(request.backup_path.is_none());
    assert!(request.vector_field.is_none());
    assert!(request.join_type.is_none());
    assert!(request.dry_run.is_none());
    assert!(request.explain.is_none());
    assert!(request.trace_id.is_none());
    assert!(request.idempotency_key.is_none());
    assert!(request.scope.is_none());
    assert!(request.budget.is_none());
}

#[test]
fn dsqp_response_default_impl() {
    // 测试 DsqpResponse 的 Default 实现
    let response = DsqpResponse::default();

    assert_eq!(response.status, "success");
    assert!(response.data.is_empty());
    assert!(response.total.is_none());
    assert_eq!(response.operation, "");
    assert_eq!(response.table, "");
    assert!(response.integrity_hash.is_none());
    assert!(response.page.is_none());
    assert!(response.page_size.is_none());
    assert!(response.error.is_none());
    assert!(response.error_code.is_none());
    assert!(response.retryable.is_none());
    assert!(response.suggestion.is_none());
    assert!(response.warnings.is_empty());
    assert!(response.explain.is_none());
    assert!(response.valid.is_none());
    assert!(response.trace_id.is_none());
    assert!(response.has_more.is_none());
    assert!(response.search_mode.is_none());
}

// =========================================================================
// RequestBudget Default 测试
// =========================================================================

#[test]
fn request_budget_default_impl() {
    // 测试 RequestBudget 的 Default 实现
    let budget = pks_db::protocol::request::RequestBudget::default();

    assert!(budget.max_nodes.is_none());
    assert!(budget.max_ms.is_none());
}

// =========================================================================
// 聚合功能边界测试
// =========================================================================

#[test]
fn aggregate_spec_with_empty_fields() {
    // 测试空聚合字段列表
    let aggregate_spec = types::AggregateSpec {
        aggregates: vec![],
        group_by: vec!["category".to_string()],
        having: std::collections::HashMap::new(),
    };

    assert!(aggregate_spec.aggregates.is_empty());
    assert_eq!(aggregate_spec.group_by.len(), 1);
}

#[test]
fn aggregate_field_without_alias() {
    // 测试没有别名的聚合字段
    let field = types::AggregateField {
        function: types::AggregateFunction::Count,
        field: Some("count".to_string()),
        alias: None,
    };

    assert_eq!(field.field.as_deref(), Some("count"));
    assert!(field.alias.is_none());
}

#[test]
fn aggregate_function_variants() {
    // 测试所有聚合函数变体的存在性
    let functions = vec![
        types::AggregateFunction::Count,
        types::AggregateFunction::Sum,
        types::AggregateFunction::Avg,
        types::AggregateFunction::Min,
        types::AggregateFunction::Max,
        types::AggregateFunction::CountDistinct,
    ];

    for func in functions {
        // 确保每个变体都能正常构造
        let _ = format!("{:?}", func);
    }
}

// =========================================================================
// OrderBy 和 SortDirection 测试
// =========================================================================

#[test]
fn orderby_with_asc_direction() {
    // 测试 ASC 排序方向
    let orderby = types::OrderBy {
        field: "created_at".to_string(),
        direction: types::SortDirection::Asc,
    };

    assert_eq!(orderby.field, "created_at");
}

#[test]
fn orderby_with_desc_direction() {
    // 测试 DESC 排序方向
    let orderby = types::OrderBy {
        field: "price".to_string(),
        direction: types::SortDirection::Desc,
    };

    assert_eq!(orderby.field, "price");
}

// =========================================================================
// Pagination 边界测试
// =========================================================================

#[test]
fn pagination_with_zero_values() {
    // 测试分页参数为零的情况
    let pagination = types::Pagination {
        limit: 0,
        offset: 0,
    };

    assert_eq!(pagination.limit, 0);
    assert_eq!(pagination.offset, 0);
}

#[test]
fn pagination_with_max_values() {
    // 测试分页参数为最大值
    let pagination = types::Pagination {
        limit: u64::MAX,
        offset: u64::MAX,
    };

    assert_eq!(pagination.limit, u64::MAX);
    assert_eq!(pagination.offset, u64::MAX);
}

// =========================================================================
// UpdateOperation 变体测试
// =========================================================================

#[test]
fn update_operation_set_variant() {
    // 测试 SET 操作（Set 为元组变体 Set(Value)）
    let update_op = types::UpdateOperation::Set(json!("active"));

    match update_op {
        types::UpdateOperation::Set(value) => {
            assert_eq!(value, json!("active"));
        }
        _ => panic!("Expected Set variant"),
    }
}

#[test]
fn update_operation_increment_variant() {
    // 测试 INCREMENT 操作
    let update_op = types::UpdateOperation::Inc;

    match update_op {
        types::UpdateOperation::Inc => { /* 自增 1 */ }
        _ => panic!("Expected Inc variant"),
    }
}

#[test]
fn update_operation_delete_variant() {
    // 测试 DELETE_FIELD 操作
    let update_op = types::UpdateOperation::Unset;

    match update_op {
        types::UpdateOperation::Unset => { /* 字段已移除 */ }
        _ => panic!("Expected Unset variant"),
    }
}

// =========================================================================
// DsqpOperation requires_table() 方法测试
// =========================================================================

#[test]
fn operation_requires_table_all_operations() {
    // 测试所有操作的 requires_table() 方法
    let requires_table_ops = vec![
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::Upsert,
        DsqpOperation::Update,
        DsqpOperation::Delete,
        DsqpOperation::BulkInsert,
        DsqpOperation::BulkUpsert,
        DsqpOperation::Aggregate,
        DsqpOperation::VectorSearch,
        DsqpOperation::TextSearch,
        DsqpOperation::HybridSearch,
        DsqpOperation::Observe,
        DsqpOperation::Actuate,
        DsqpOperation::Subscribe,
        DsqpOperation::Remember,
        DsqpOperation::Recall,
        DsqpOperation::Forget,
        DsqpOperation::Saga,
        DsqpOperation::Pipeline,
        DsqpOperation::Call,
        DsqpOperation::DedupCheck,
        DsqpOperation::DedupFind,
        DsqpOperation::GraphAddEdge,
        DsqpOperation::GraphQueryEdge,
        DsqpOperation::GraphQueryDegree,
        DsqpOperation::GraphTopNodes,
        DsqpOperation::AltIndexBuild,
        DsqpOperation::AltIndexLookup,
        DsqpOperation::AltIndexStats,
        DsqpOperation::CamalTune,
        DsqpOperation::CamalStatus,
        DsqpOperation::KgAddTriple,
        DsqpOperation::KgQuery,
        DsqpOperation::KgPathQuery,
        DsqpOperation::KgTransitiveClosure,
        DsqpOperation::KgForwardReason,
        DsqpOperation::KgStats,
        DsqpOperation::ColumnarCreate,
        DsqpOperation::ColumnarInsert,
        DsqpOperation::ColumnarScan,
        DsqpOperation::ColumnarAggregate,
        DsqpOperation::ColumnarFilter,
        DsqpOperation::AutoEmbedConfig,
        DsqpOperation::AutoEmbedStatus,
        DsqpOperation::AutoEmbed,
        DsqpOperation::GraphRagInsert,
        DsqpOperation::GraphRagSearch,
        DsqpOperation::GraphRagCommunities,
        DsqpOperation::GraphRagBatchSearch,
        DsqpOperation::DiskAnnSearch,
        DsqpOperation::VectorCompact,
        DsqpOperation::VectorRangeSearch,
        DsqpOperation::DedupVector,
        DsqpOperation::BatchVectorSearch,
        DsqpOperation::VectorMerge,
        DsqpOperation::VectorStats,
        DsqpOperation::CreateView,
        DsqpOperation::DropView,
        DsqpOperation::QueryView,
    ];

    for op in requires_table_ops {
        assert!(op.requires_table(), "{:?} should require table", op);
    }
}

#[test]
fn operation_does_not_require_table() {
    // 测试不需要表名的操作
    let no_table_ops = vec![
        DsqpOperation::Begin,
        DsqpOperation::Commit,
        DsqpOperation::Rollback,
        DsqpOperation::Backup,
        DsqpOperation::Restore,
        DsqpOperation::Metrics,
        DsqpOperation::DropTable,
    ];

    for op in no_table_ops {
        assert!(!op.requires_table(), "{:?} should not require table", op);
    }
}

// =========================================================================
// DsqpWarning 构造器测试
// =========================================================================

#[test]
fn warning_ambiguous_field_construction() {
    // 测试歧义字段警告构造
    let warning = DsqpWarning::ambiguous_field("user_id", &["users.user_id", "profiles.user_id"]);

    assert_eq!(warning.code, "AMBIGUOUS_FIELD");
    assert!(warning.message.contains("user_id"));
    assert!(warning.fields.is_some());
    assert_eq!(warning.fields.as_ref().unwrap().len(), 2);
}

#[test]
fn warning_result_truncated_construction() {
    // 测试结果截断警告构造
    let warning = DsqpWarning::result_truncated(1000);

    assert_eq!(warning.code, "RESULT_TRUNCATED");
    assert!(warning.message.contains("1000"));
    assert!(warning.fields.is_none());
}

#[test]
fn warning_custom_construction() {
    // 测试自定义警告构造
    let custom_warning = DsqpWarning {
        code: "CUSTOM_WARNING".to_string(),
        message: "This is a custom warning".to_string(),
        fields: Some(vec!["field1".to_string(), "field2".to_string()]),
    };

    assert_eq!(custom_warning.code, "CUSTOM_WARNING");
    assert!(custom_warning.message.contains("custom warning"));
    assert_eq!(custom_warning.fields.as_ref().unwrap().len(), 2);
}

// =========================================================================
// 序列化/反序列化兼容性测试
// =========================================================================

#[test]
fn serialize_deserialize_request_with_all_fields() {
    // 测试包含所有字段的请求序列化/反序列化
    let request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        filters: {
            let mut map = std::collections::HashMap::new();
            map.insert("status".to_string(), json!("active"));
            map
        },
        pagination: Some(types::Pagination {
            limit: 10,
            offset: 0,
        }),
        vector: Some(vec![0.1, 0.2, 0.3]),
        top_k: Some(5),
        ttl: Some(3600),
        trace_id: Some("trace_123".to_string()),
        idempotency_key: Some("key_456".to_string()),
        ..Default::default()
    };

    let serialized = serde_json::to_string(&request).unwrap();
    let deserialized: DsqpRequest = serde_json::from_str(&serialized).unwrap();

    assert_eq!(deserialized.operation, DsqpOperation::Select);
    assert_eq!(deserialized.table, "test_table");
    assert_eq!(deserialized.pagination.unwrap().limit, 10);
    assert_eq!(deserialized.ttl, Some(3600));
}

#[test]
fn serialize_deserialize_response_with_all_fields() {
    // 测试包含所有字段的响应序列化/反序列化
    let response = DsqpResponse {
        status: "success".to_string(),
        data: vec![{
            let mut map = std::collections::HashMap::new();
            map.insert("id".to_string(), json!(1));
            map
        }],
        total: Some(1),
        operation: "select".to_string(),
        table: "users".to_string(),
        integrity_hash: Some("hash_abc123".to_string()),
        page: Some(1),
        page_size: Some(10),
        error: None,
        error_code: None,
        retryable: Some(false),
        suggestion: None,
        warnings: vec![],
        explain: Some(json!({"plan": "index_scan"})),
        valid: Some(true),
        trace_id: Some("trace_xyz".to_string()),
        has_more: Some(false),
        truncated: Some(false),
        search_mode: Some("hybrid".to_string()),
        new_values: None,
        old_values: None,
        impact: Some(json!({"table": "users", "estimated_rows": 1, "reversibility": "reversible", "delete_mode": false})),
        confirm_token: Some("tok_v16_sample".to_string()),
        expires_at: Some("2026-08-26T12:00:00Z".to_string()),
        // v1.6 S4 fields
        response_format: None,
        data_arrow: None,
    };

    let serialized = serde_json::to_string(&response).unwrap();
    let deserialized: DsqpResponse = serde_json::from_str(&serialized).unwrap();

    assert_eq!(deserialized.status, "success");
    assert_eq!(deserialized.total, Some(1));
    assert_eq!(deserialized.integrity_hash.as_deref(), Some("hash_abc123"));
    assert_eq!(deserialized.search_mode.as_deref(), Some("hybrid"));
    // v1.6 意图闸门字段往返
    assert_eq!(
        deserialized.confirm_token.as_deref(),
        Some("tok_v16_sample")
    );
    assert!(deserialized.impact.is_some(), "impact 字段应往返保留");
}

// =========================================================================
// 错误码特性测试
// =========================================================================

#[test]
fn error_code_clone() {
    // 测试错误码的 Clone 实现
    let code = DsqpErrorCode::TableNotFound;
    let cloned = code.clone();

    assert_eq!(code, cloned);
}

#[test]
fn error_code_partial_eq() {
    // 测试错误码的 PartialEq 实现
    assert_eq!(DsqpErrorCode::TableNotFound, DsqpErrorCode::TableNotFound);
    assert_ne!(DsqpErrorCode::TableNotFound, DsqpErrorCode::FieldNotFound);
}

#[test]
fn error_code_debug_format() {
    // 测试错误码的 Debug 格式
    let code = DsqpErrorCode::InvalidRequest;
    let debug_str = format!("{:?}", code);

    assert!(debug_str.contains("InvalidRequest"));
}

// =========================================================================
// 操作类型特性测试
// =========================================================================

#[test]
fn dsqp_operation_clone() {
    // 测试操作的 Clone 实现
    let op = DsqpOperation::VectorSearch;
    let cloned = op.clone();

    assert_eq!(op, cloned);
}

#[test]
fn dsqp_operation_partial_eq() {
    // 测试操作的 PartialEq 实现
    assert_eq!(DsqpOperation::Select, DsqpOperation::Select);
    assert_ne!(DsqpOperation::Select, DsqpOperation::Insert);
}

#[test]
fn dsqp_operation_debug_format() {
    // 测试操作的 Debug 格式
    let op = DsqpOperation::Backup;
    let debug_str = format!("{:?}", op);

    assert!(debug_str.contains("Backup"));
}
