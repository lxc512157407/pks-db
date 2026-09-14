/// protocol/types.rs 覆盖率驱动测试
///
/// 测试范围：
/// - Pagination：serde 序列化/反序列化 + offset 默认值
/// - OrderBy：default_asc 默认方向 + 字段构造
/// - SortDirection：asc/desc lowercase 映射
/// - UpdateOperation：8 变体 lowercase 序列化（Set/Unset/Add/Sub/Mul/Div/Inc/Dec）
/// - AggregateFunction：6 变体 + count_distinct 特殊 rename
/// - AggregateField：Option 默认值
/// - AggregateSpec：group_by/having 默认空集合
use pks_db::protocol::types::{
    AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
    UpdateOperation,
};
use serde_json::json;
use std::collections::HashMap;

// ============================================================================
// Pagination 测试
// ============================================================================

/// 验证 Pagination 完整序列化包含 limit 和 offset
#[test]
fn pagination_serializes_limit_and_offset() {
    // Arrange
    let pagination = Pagination {
        limit: 100,
        offset: 20,
    };

    // Act
    let json_str = serde_json::to_string(&pagination).expect("序列化 Pagination 失败");

    // Assert
    assert!(json_str.contains("\"limit\":100"), "应包含 limit 字段");
    assert!(json_str.contains("\"offset\":20"), "应包含 offset 字段");
}

/// 验证 Pagination 反序列化正确解析
#[test]
fn pagination_deserializes_from_json() {
    // Arrange
    let json_str = r#"{"limit":50,"offset":10}"#;

    // Act
    let pagination: Pagination = serde_json::from_str(json_str).expect("反序列化 Pagination 失败");

    // Assert
    assert_eq!(pagination.limit, 50);
    assert_eq!(pagination.offset, 10);
}

/// 验证 offset 缺失时默认为 0（#[serde(default)]）
#[test]
fn pagination_offset_defaults_to_zero_when_missing() {
    // Arrange — JSON 中只有 limit，无 offset
    let json_str = r#"{"limit":25}"#;

    // Act
    let pagination: Pagination = serde_json::from_str(json_str).expect("反序列化 Pagination 失败");

    // Assert
    assert_eq!(pagination.limit, 25);
    assert_eq!(pagination.offset, 0, "offset 缺失时应默认为 0");
}

/// 验证 Pagination roundtrip 序列化/反序列化保持一致
#[test]
fn pagination_roundtrip_preserves_values() {
    // Arrange
    let original = Pagination {
        limit: 1000,
        offset: 500,
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: Pagination = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored.limit, original.limit);
    assert_eq!(restored.offset, original.offset);
}

/// 验证 Pagination 边界值：limit=0 和 offset=0
#[test]
fn pagination_accepts_zero_values() {
    // Arrange
    let json_str = r#"{"limit":0,"offset":0}"#;

    // Act
    let pagination: Pagination = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(pagination.limit, 0);
    assert_eq!(pagination.offset, 0);
}

/// 验证 Pagination 最大 u64 值
#[test]
fn pagination_accepts_max_u64_values() {
    // Arrange
    let json_str = format!(r#"{{"limit":{},"offset":{}}}"#, u64::MAX, u64::MAX);

    // Act
    let pagination: Pagination = serde_json::from_str(&json_str).expect("反序列化失败");

    // Assert
    assert_eq!(pagination.limit, u64::MAX);
    assert_eq!(pagination.offset, u64::MAX);
}

// ============================================================================
// SortDirection 测试
// ============================================================================

/// 验证 SortDirection::Asc 序列化为 "asc"
#[test]
fn sort_direction_asc_serializes_to_lowercase() {
    // Arrange
    let direction = SortDirection::Asc;

    // Act
    let json_str = serde_json::to_string(&direction).expect("序列化失败");

    // Assert
    assert_eq!(json_str, "\"asc\"", "Asc 应序列化为小写 asc");
}

/// 验证 SortDirection::Desc 序列化为 "desc"
#[test]
fn sort_direction_desc_serializes_to_lowercase() {
    // Arrange
    let direction = SortDirection::Desc;

    // Act
    let json_str = serde_json::to_string(&direction).expect("序列化失败");

    // Assert
    assert_eq!(json_str, "\"desc\"", "Desc 应序列化为小写 desc");
}

/// 验证 "asc" 反序列化为 SortDirection::Asc
#[test]
fn sort_direction_deserializes_asc_from_lowercase() {
    // Arrange
    let json_str = "\"asc\"";

    // Act
    let direction: SortDirection = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(direction, SortDirection::Asc);
}

/// 验证 "desc" 反序列化为 SortDirection::Desc
#[test]
fn sort_direction_deserializes_desc_from_lowercase() {
    // Arrange
    let json_str = "\"desc\"";

    // Act
    let direction: SortDirection = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(direction, SortDirection::Desc);
}

/// 验证大写 "ASC" 反序列化失败（serde rename_all = lowercase）
#[test]
fn sort_direction_rejects_uppercase_asc() {
    // Arrange
    let json_str = "\"ASC\"";

    // Act
    let result: Result<SortDirection, _> = serde_json::from_str(json_str);

    // Assert
    assert!(result.is_err(), "大写 ASC 应反序列化失败");
}

// ============================================================================
// OrderBy 测试
// ============================================================================

/// 验证 OrderBy 带显式 direction 序列化
#[test]
fn order_by_serializes_field_and_direction() {
    // Arrange
    let order_by = OrderBy {
        field: "age".to_string(),
        direction: SortDirection::Desc,
    
            nulls_first: None,};

    // Act
    let json_str = serde_json::to_string(&order_by).expect("序列化失败");

    // Assert
    assert!(json_str.contains("\"field\":\"age\""));
    assert!(json_str.contains("\"direction\":\"desc\""));
}

/// 验证 OrderBy direction 缺失时默认为 Asc（#[serde(default = "default_asc")]）
#[test]
fn order_by_direction_defaults_to_asc_when_missing() {
    // Arrange — JSON 中只有 field，无 direction
    let json_str = r#"{"field":"name"}"#;

    // Act
    let order_by: OrderBy = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(order_by.field, "name");
    assert_eq!(
        order_by.direction,
        SortDirection::Asc,
        "direction 缺失时应默认为 Asc"
    );
}

/// 验证 OrderBy 显式指定 Asc 方向
#[test]
fn order_by_accepts_explicit_asc_direction() {
    // Arrange
    let json_str = r#"{"field":"price","direction":"asc"}"#;

    // Act
    let order_by: OrderBy = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(order_by.field, "price");
    assert_eq!(order_by.direction, SortDirection::Asc);
}

/// 验证 OrderBy roundtrip 保持一致
#[test]
fn order_by_roundtrip_preserves_values() {
    // Arrange
    let original = OrderBy {
        field: "created_at".to_string(),
        direction: SortDirection::Desc,
    
            nulls_first: None,};

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: OrderBy = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored.field, original.field);
    assert_eq!(restored.direction, original.direction);
}

// ============================================================================
// UpdateOperation 测试
// ============================================================================

/// 验证 UpdateOperation::Set 序列化
#[test]
fn update_operation_set_serializes_correctly() {
    // Arrange
    let op = UpdateOperation::Set(json!("new_value"));

    // Act
    let json_str = serde_json::to_string(&op).expect("序列化失败");

    // Assert — lowercase rename，Set 变体名不直接出现
    assert!(json_str.contains("new_value"));
}

/// 验证 UpdateOperation::Unset 反序列化
#[test]
fn update_operation_unset_deserializes() {
    // Arrange — lowercase variant name
    let json_str = "\"unset\"";

    // Act
    let op: UpdateOperation = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert!(matches!(op, UpdateOperation::Unset));
}

/// 验证 UpdateOperation::Inc 反序列化
#[test]
fn update_operation_inc_deserializes() {
    // Arrange
    let json_str = "\"inc\"";

    // Act
    let op: UpdateOperation = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert!(matches!(op, UpdateOperation::Inc));
}

/// 验证 UpdateOperation::Dec 反序列化
#[test]
fn update_operation_dec_deserializes() {
    // Arrange
    let json_str = "\"dec\"";

    // Act
    let op: UpdateOperation = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert!(matches!(op, UpdateOperation::Dec));
}

/// 验证 UpdateOperation::Add 反序列化带数值
#[test]
fn update_operation_add_deserializes_with_value() {
    // Arrange — tagged enum lowercase
    let json_str = r#"{"add":5.5}"#;

    // Act
    let op: UpdateOperation = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    match op {
        UpdateOperation::Add(val) => assert_eq!(val, 5.5),
        _ => panic!("应为 Add 变体"),
    }
}

/// 验证 UpdateOperation::Sub 反序列化带数值
#[test]
fn update_operation_sub_deserializes_with_value() {
    // Arrange
    let json_str = r#"{"sub":3.0}"#;

    // Act
    let op: UpdateOperation = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    match op {
        UpdateOperation::Sub(val) => assert_eq!(val, 3.0),
        _ => panic!("应为 Sub 变体"),
    }
}

/// 验证 UpdateOperation::Mul 反序列化带数值
#[test]
fn update_operation_mul_deserializes_with_value() {
    // Arrange
    let json_str = r#"{"mul":2.0}"#;

    // Act
    let op: UpdateOperation = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    match op {
        UpdateOperation::Mul(val) => assert_eq!(val, 2.0),
        _ => panic!("应为 Mul 变体"),
    }
}

/// 验证 UpdateOperation::Div 反序列化带数值
#[test]
fn update_operation_div_deserializes_with_value() {
    // Arrange
    let json_str = r#"{"div":4.0}"#;

    // Act
    let op: UpdateOperation = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    match op {
        UpdateOperation::Div(val) => assert_eq!(val, 4.0),
        _ => panic!("应为 Div 变体"),
    }
}

/// 验证 UpdateOperation::Set 反序列化带 JSON 值
#[test]
fn update_operation_set_deserializes_with_json_value() {
    // Arrange
    let json_str = r#"{"set":"hello"}"#;

    // Act
    let op: UpdateOperation = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    match op {
        UpdateOperation::Set(val) => assert_eq!(val, json!("hello")),
        _ => panic!("应为 Set 变体"),
    }
}

// ============================================================================
// AggregateFunction 测试
// ============================================================================

/// 验证 AggregateFunction::Count 序列化为 "count"
#[test]
fn aggregate_function_count_serializes_to_lowercase() {
    // Arrange
    let func = AggregateFunction::Count;

    // Act
    let json_str = serde_json::to_string(&func).expect("序列化失败");

    // Assert
    assert_eq!(json_str, "\"count\"");
}

/// 验证 AggregateFunction::CountDistinct 序列化为 "count_distinct"（特殊 rename）
#[test]
fn aggregate_function_count_distinct_serializes_with_rename() {
    // Arrange
    let func = AggregateFunction::CountDistinct;

    // Act
    let json_str = serde_json::to_string(&func).expect("序列化失败");

    // Assert
    assert_eq!(
        json_str, "\"count_distinct\"",
        "CountDistinct 应序列化为 count_distinct"
    );
}

/// 验证 "count_distinct" 反序列化为 AggregateFunction::CountDistinct
#[test]
fn aggregate_function_count_distinct_deserializes_from_rename() {
    // Arrange
    let json_str = "\"count_distinct\"";

    // Act
    let func: AggregateFunction = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(func, AggregateFunction::CountDistinct);
}

/// 验证 AggregateFunction 其余变体序列化（Sum/Avg/Max/Min）
#[test]
fn aggregate_function_other_variants_serialize_correctly() {
    // Arrange & Act & Assert
    let sum_json = serde_json::to_string(&AggregateFunction::Sum).expect("序列化失败");
    assert_eq!(sum_json, "\"sum\"");

    let avg_json = serde_json::to_string(&AggregateFunction::Avg).expect("序列化失败");
    assert_eq!(avg_json, "\"avg\"");

    let max_json = serde_json::to_string(&AggregateFunction::Max).expect("序列化失败");
    assert_eq!(max_json, "\"max\"");

    let min_json = serde_json::to_string(&AggregateFunction::Min).expect("序列化失败");
    assert_eq!(min_json, "\"min\"");
}

/// 验证所有 AggregateFunction 变体的 roundtrip
#[test]
fn aggregate_function_all_variants_roundtrip() {
    // Arrange
    let variants = vec![
        AggregateFunction::Count,
        AggregateFunction::CountDistinct,
        AggregateFunction::Sum,
        AggregateFunction::Avg,
        AggregateFunction::Max,
        AggregateFunction::Min,
    ];

    // Act & Assert
    for variant in variants {
        let json = serde_json::to_string(&variant).expect("序列化失败");
        let restored: AggregateFunction = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored, variant, "roundtrip 应保持一致: {}", json);
    }
}

// ============================================================================
// AggregateField 测试
// ============================================================================

/// 验证 AggregateField 完整序列化
#[test]
fn aggregate_field_serializes_all_fields() {
    // Arrange
    let field = AggregateField {
        function: AggregateFunction::Sum,
        field: Some("price".to_string()),
        alias: Some("total".to_string()),
    };

    // Act
    let json_str = serde_json::to_string(&field).expect("序列化失败");

    // Assert
    assert!(json_str.contains("\"function\":\"sum\""));
    assert!(json_str.contains("\"field\":\"price\""));
    assert!(json_str.contains("\"alias\":\"total\""));
}

/// 验证 AggregateField field 和 alias 缺失时默认为 None
#[test]
fn aggregate_field_optional_fields_default_to_none() {
    // Arrange — 只有 function，无 field/alias
    let json_str = r#"{"function":"count"}"#;

    // Act
    let field: AggregateField = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(field.function, AggregateFunction::Count);
    assert_eq!(field.field, None, "field 缺失时应默认为 None");
    assert_eq!(field.alias, None, "alias 缺失时应默认为 None");
}

/// 验证 AggregateField roundtrip
#[test]
fn aggregate_field_roundtrip_preserves_values() {
    // Arrange
    let original = AggregateField {
        function: AggregateFunction::Avg,
        field: Some("score".to_string()),
        alias: Some("mean_score".to_string()),
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: AggregateField = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored.function, original.function);
    assert_eq!(restored.field, original.field);
    assert_eq!(restored.alias, original.alias);
}

/// 验证 AggregateField with CountDistinct + 无 field（COUNT* 场景）
#[test]
fn aggregate_field_count_distinct_without_field() {
    // Arrange
    let json_str = r#"{"function":"count_distinct"}"#;

    // Act
    let field: AggregateField = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(field.function, AggregateFunction::CountDistinct);
    assert_eq!(field.field, None);
}

// ============================================================================
// AggregateSpec 测试
// ============================================================================

/// 验证 AggregateSpec 完整序列化（含 group_by 和 having）
#[test]
fn aggregate_spec_serializes_with_group_by_and_having() {
    // Arrange
    let mut having = HashMap::new();
    having.insert("total".to_string(), json!(100));
    let spec = AggregateSpec {
        aggregates: vec![AggregateField {
            function: AggregateFunction::Sum,
            field: Some("amount".to_string()),
            alias: Some("total".to_string()),
        }],
        group_by: vec!["category".to_string()],
        having,
    };

    // Act
    let json_str = serde_json::to_string(&spec).expect("序列化失败");

    // Assert
    assert!(json_str.contains("\"aggregates\""));
    assert!(json_str.contains("\"group_by\""));
    assert!(json_str.contains("\"having\""));
    assert!(json_str.contains("category"));
}

/// 验证 AggregateSpec group_by 和 having 缺失时默认为空
#[test]
fn aggregate_spec_group_by_and_having_default_to_empty() {
    // Arrange — 只有 aggregates
    let json_str = r#"{"aggregates":[{"function":"count"}]}"#;

    // Act
    let spec: AggregateSpec = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(spec.aggregates.len(), 1);
    assert_eq!(spec.group_by.len(), 0, "group_by 缺失时应默认为空");
    assert_eq!(spec.having.len(), 0, "having 缺失时应默认为空");
}

/// 验证 AggregateSpec 空 aggregates 列表
#[test]
fn aggregate_spec_accepts_empty_aggregates() {
    // Arrange
    let json_str = r#"{"aggregates":[]}"#;

    // Act
    let spec: AggregateSpec = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(spec.aggregates.len(), 0);
}

/// 验证 AggregateSpec roundtrip
#[test]
fn aggregate_spec_roundtrip_preserves_values() {
    // Arrange
    let mut having = HashMap::new();
    having.insert("avg_score".to_string(), json!(50));
    let original = AggregateSpec {
        aggregates: vec![
            AggregateField {
                function: AggregateFunction::Avg,
                field: Some("score".to_string()),
                alias: Some("avg_score".to_string()),
            },
            AggregateField {
                function: AggregateFunction::Max,
                field: Some("score".to_string()),
                alias: None,
            },
        ],
        group_by: vec!["class".to_string(), "grade".to_string()],
        having,
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: AggregateSpec = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored.aggregates.len(), original.aggregates.len());
    assert_eq!(restored.group_by, original.group_by);
    assert_eq!(restored.having.len(), original.having.len());
}

/// 验证 AggregateSpec 多个聚合字段 + 多个 group_by
#[test]
fn aggregate_spec_multiple_aggregates_and_group_by() {
    // Arrange
    let json_str = r#"{
        "aggregates": [
            {"function": "sum", "field": "amount", "alias": "total"},
            {"function": "count"},
            {"function": "avg", "field": "price", "alias": "avg_price"}
        ],
        "group_by": ["region", "product", "year"]
    }"#;

    // Act
    let spec: AggregateSpec = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(spec.aggregates.len(), 3);
    assert_eq!(spec.group_by.len(), 3);
    assert_eq!(spec.aggregates[0].function, AggregateFunction::Sum);
    assert_eq!(spec.aggregates[1].function, AggregateFunction::Count);
    assert_eq!(spec.aggregates[2].function, AggregateFunction::Avg);
}
