//! protocol::operation + protocol::request + protocol::types 异常路径测试
//! （铁律 29 阶段 2 步骤 G：错误路径深度断言）。
//!
//! 聚焦 serde 反序列化错误路径和边界盲区：
//! - DsqpOperation 非 JSON 字符串反序列化失败
//! - DsqpOperation 大小写敏感
//! - DsqpRequest 完整 serde 往返 + 缺失必需字段
//! - Pagination/OrderBy/SortDirection/AggregateFunction 缺字段/非法值
//! - transaction_id / data_map / data_array 边界组合

use pks_db::protocol::types::{
    AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

// ===========================================================================
// DsqpOperation — 非 JSON 字符串反序列化失败
// ===========================================================================

/// 从 JSON 数字反序列化 DsqpOperation 应失败（期望字符串）。
#[test]
fn dsqp_operation_deserialize_from_number_fails() {
    let result: Result<DsqpOperation, _> = serde_json::from_str("42");

    assert!(result.is_err(), "数字不应能反序列化为 DsqpOperation");
}

/// 从 JSON null 反序列化 DsqpOperation 应失败。
#[test]
fn dsqp_operation_deserialize_from_null_fails() {
    let result: Result<DsqpOperation, _> = serde_json::from_str("null");

    assert!(result.is_err(), "null 不应能反序列化为 DsqpOperation");
}

/// 从 JSON 对象反序列化 DsqpOperation 应失败。
#[test]
fn dsqp_operation_deserialize_from_object_fails() {
    let result: Result<DsqpOperation, _> = serde_json::from_str(r#"{"key":"value"}"#);

    assert!(result.is_err(), "对象不应能反序列化为 DsqpOperation");
}

/// 从 JSON 数组反序列化 DsqpOperation 应失败。
#[test]
fn dsqp_operation_deserialize_from_array_fails() {
    let result: Result<DsqpOperation, _> = serde_json::from_str("[1,2,3]");

    assert!(result.is_err(), "数组不应能反序列化为 DsqpOperation");
}

// ===========================================================================
// DsqpOperation — 大小写敏感
// ===========================================================================

/// 大写 "SELECT" 反序列化应失败（serde rename_all snake_case/lowercase 不匹配大写）。
#[test]
fn dsqp_operation_uppercase_select_fails() {
    let result: Result<DsqpOperation, _> = serde_json::from_str("\"SELECT\"");

    assert!(
        result.is_err(),
        "大写 \"SELECT\" 不应匹配 snake_case rename"
    );
}

/// 首字母大写 "Select" 反序列化应失败。
#[test]
fn dsqp_operation_capitalized_select_fails() {
    let result: Result<DsqpOperation, _> = serde_json::from_str("\"Select\"");

    assert!(result.is_err(), "\"Select\" 不应匹配 lowercase rename");
}

/// 带前后空白的 "select " 反序列化应失败（serde 不自动 trim）。
#[test]
fn dsqp_operation_trailing_whitespace_fails() {
    let result: Result<DsqpOperation, _> = serde_json::from_str("\"select \"");

    assert!(
        result.is_err(),
        "serde 不自动 trim，\"select \" 应失败"
    );
}

/// "VectorSearch"（PascalCase）反序列化应失败。
#[test]
fn dsqp_operation_pascal_case_vector_search_fails() {
    let result: Result<DsqpOperation, _> = serde_json::from_str("\"VectorSearch\"");

    assert!(result.is_err());
}

// ===========================================================================
// DsqpOperation — Clone 一致性
// ===========================================================================

/// Clone 后的变体应与原始相等。
#[test]
fn dsqp_operation_clone_preserves_equality() {
    let original = DsqpOperation::VectorSearch;
    let cloned = original.clone();

    assert_eq!(original, cloned);
    assert_eq!(original.to_string(), cloned.to_string());
}

// ===========================================================================
// DsqpRequest — 完整 serde 往返
// ===========================================================================

/// 最小合法 JSON 反序列化为 DsqpRequest，operation/table 正确解析。
#[test]
fn dsqp_request_deserialize_minimal_json() {
    let json_str = r#"{"operation":"select","table":"users"}"#;

    let req: DsqpRequest =
        serde_json::from_str(json_str).expect("最小 JSON 应成功反序列化");

    assert_eq!(req.operation, DsqpOperation::Select);
    assert_eq!(req.table, "users");
}

/// JSON 中含未知字段时应被忽略（DsqpRequest 无 deny_unknown_fields）。
#[test]
fn dsqp_request_deserialize_ignores_unknown_fields() {
    let json_str =
        r#"{"operation":"insert","table":"t","unknown_future_field":"ignored"}"#;

    let req: DsqpRequest =
        serde_json::from_str(json_str).expect("未知字段应被忽略");

    assert_eq!(req.operation, DsqpOperation::Insert);
    assert_eq!(req.table, "t");
}

/// operation 使用规范名 "vectorsearch"（无下划线）反序列化。
#[test]
fn dsqp_request_deserialize_vectorsearch_canonical() {
    let json_str = r#"{"operation":"vectorsearch","table":"vec"}"#;

    let req: DsqpRequest = serde_json::from_str(json_str).expect("应成功");

    assert_eq!(req.operation, DsqpOperation::VectorSearch);
}

/// operation 使用旧别名 "vector_search"（带下划线）反序列化。
#[test]
fn dsqp_request_deserialize_vector_search_alias() {
    let json_str = r#"{"operation":"vector_search","table":"vec"}"#;

    let req: DsqpRequest = serde_json::from_str(json_str).expect("别名应成功");

    assert_eq!(req.operation, DsqpOperation::VectorSearch);
}

/// 缺失 operation 字段应反序列化失败（无 #[serde(default)]）。
#[test]
fn dsqp_request_missing_operation_fails() {
    let json_str = r#"{"table":"users"}"#;

    let result: Result<DsqpRequest, _> = serde_json::from_str(json_str);

    assert!(result.is_err(), "缺失 operation 应失败");
}

/// 缺失 table 字段应反序列化失败（table 无 #[serde(default)]）。
#[test]
fn dsqp_request_missing_table_fails() {
    let json_str = r#"{"operation":"select"}"#;

    let result: Result<DsqpRequest, _> = serde_json::from_str(json_str);

    assert!(
        result.is_err(),
        "table 字段无 serde default，缺失应失败"
    );
}

/// 完整 DsqpRequest 序列化后反序列化应保持 operation 和 table。
#[test]
fn dsqp_request_serde_roundtrip_preserves_core_fields() {
    let original = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "products".into(),
        ..Default::default()
    };

    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: DsqpRequest =
        serde_json::from_str(&json).expect("反序列化失败");

    assert_eq!(restored.operation, original.operation);
    assert_eq!(restored.table, original.table);
}

// ===========================================================================
// DsqpRequest — transaction_id / data 边界组合
// ===========================================================================

/// via 中 transaction_id 为空字符串时返回 Some("")。
#[test]
fn request_transaction_id_empty_string_via() {
    let mut req = DsqpRequest::default();
    req.via.insert("transaction_id".into(), String::new());

    assert_eq!(req.transaction_id(), Some(""));
}

/// data 中 transaction_id 为对象（非字符串）时 via 也无 → None。
#[test]
fn request_transaction_id_data_object_returns_none() {
    let mut req = DsqpRequest::default();
    req.data = json!({"transaction_id": {"nested": "obj"}});

    assert_eq!(
        req.transaction_id(),
        None,
        "data.transaction_id 为对象时 as_str 返回 None"
    );
}

/// via 有非 transaction_id 的键时，data.transaction_id 仍可作为 fallback。
#[test]
fn request_transaction_id_other_via_key_falls_back_to_data() {
    let mut req = DsqpRequest::default();
    req.via.insert("other_key".into(), "value".into());
    req.data = json!({"transaction_id": "tx-from-data"});

    assert_eq!(req.transaction_id(), Some("tx-from-data"));
}

/// data_map 从数组的首元素为数组（嵌套）时返回空。
#[test]
fn request_data_map_array_first_element_array_returns_empty() {
    let mut req = DsqpRequest::default();
    req.data = json!([[1, 2], {"a": 1}]);

    let map = req.data_map();
    assert!(
        map.is_empty(),
        "首元素为数组时 as_object 返回 None → 空 map"
    );
}

/// data_array 从嵌套数组的 Object 元素中提取。
#[test]
fn request_data_array_nested_objects_in_array() {
    let mut req = DsqpRequest::default();
    req.data = json!([
        {"outer": {"inner": 1}},
        {"list": [1, 2, 3]}
    ]);

    let arr = req.data_array();
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0].get("outer"), Some(&json!({"inner": 1})));
}

// ===========================================================================
// Pagination — 缺必需字段失败
// ===========================================================================

/// Pagination 缺 limit 字段应反序列化失败（limit 无 #[serde(default)]）。
#[test]
fn pagination_missing_limit_field_fails() {
    let json_str = r#"{"offset":10}"#;

    let result: Result<Pagination, _> = serde_json::from_str(json_str);

    assert!(result.is_err(), "缺失 limit 应失败");
}

/// Pagination 空对象应失败（limit 必需）。
#[test]
fn pagination_empty_object_fails() {
    let result: Result<Pagination, _> = serde_json::from_str("{}");

    assert!(result.is_err(), "空对象缺 limit 应失败");
}

/// Pagination limit 为字符串（类型不匹配）应失败。
#[test]
fn pagination_limit_string_type_fails() {
    let json_str = r#"{"limit":"not_a_number"}"#;

    let result: Result<Pagination, _> = serde_json::from_str(json_str);

    assert!(result.is_err(), "limit 为字符串应失败");
}

/// Pagination limit 为负数应失败（u64 不接受负数）。
#[test]
fn pagination_limit_negative_fails() {
    let json_str = r#"{"limit":-1}"#;

    let result: Result<Pagination, _> = serde_json::from_str(json_str);

    assert!(result.is_err(), "u64 不接受负数");
}

/// Pagination limit 为 null 应失败。
#[test]
fn pagination_limit_null_fails() {
    let json_str = r#"{"limit":null}"#;

    let result: Result<Pagination, _> = serde_json::from_str(json_str);

    assert!(result.is_err(), "limit 为 null 应失败");
}

/// Pagination 从数组反序列化：serde_json 支持按字段声明顺序从序列构造结构体，
/// `[1,2]` → limit=1, offset=2。这是 serde_json 的行为，需文档化以避免误解。
#[test]
fn pagination_from_array_succeeds_positionally() {
    let json_str = r#"[100, 50]"#;

    let pagination: Pagination =
        serde_json::from_str(json_str).expect("serde_json 支持数组→结构体位置映射");

    assert_eq!(pagination.limit, 100, "第一个元素映射到 limit");
    assert_eq!(pagination.offset, 50, "第二个元素映射到 offset");
}

// ===========================================================================
// SortDirection — 非法值
// ===========================================================================

/// SortDirection 非法值 "invalid" 反序列化应失败。
#[test]
fn sort_direction_invalid_value_fails() {
    let result: Result<SortDirection, _> = serde_json::from_str("\"invalid\"");

    assert!(result.is_err());
}

/// SortDirection 空字符串反序列化应失败。
#[test]
fn sort_direction_empty_string_fails() {
    let result: Result<SortDirection, _> = serde_json::from_str("\"\"");

    assert!(result.is_err());
}

/// SortDirection 混合大小写 "Asc" 反序列化应失败。
#[test]
fn sort_direction_mixed_case_fails() {
    let result: Result<SortDirection, _> = serde_json::from_str("\"Asc\"");

    assert!(result.is_err(), "rename_all=lowercase 不匹配 \"Asc\"");
}

/// SortDirection 从数字反序列化应失败。
#[test]
fn sort_direction_from_number_fails() {
    let result: Result<SortDirection, _> = serde_json::from_str("1");

    assert!(result.is_err());
}

// ===========================================================================
// OrderBy — 缺必需字段
// ===========================================================================

/// OrderBy 缺 field 字段应失败。
#[test]
fn order_by_missing_field_fails() {
    let json_str = r#"{"direction":"asc"}"#;

    let result: Result<OrderBy, _> = serde_json::from_str(json_str);

    assert!(result.is_err(), "缺失 field 应失败");
}

/// OrderBy 空对象应失败（field 必需）。
#[test]
fn order_by_empty_object_fails() {
    let result: Result<OrderBy, _> = serde_json::from_str("{}");

    assert!(result.is_err());
}

/// OrderBy field 为空字符串应成功（无校验）。
#[test]
fn order_by_empty_field_string_succeeds() {
    let json_str = r#"{"field":""}"#;

    let order_by: OrderBy =
        serde_json::from_str(json_str).expect("空 field 字符串应成功");

    assert_eq!(order_by.field, "");
    assert_eq!(order_by.direction, SortDirection::Asc);
}

/// OrderBy direction 为非法值应失败。
#[test]
fn order_by_invalid_direction_fails() {
    let json_str = r#"{"field":"age","direction":"sideways"}"#;

    let result: Result<OrderBy, _> = serde_json::from_str(json_str);

    assert!(result.is_err());
}

/// OrderBy field 为数字（类型不匹配）应失败。
#[test]
fn order_by_field_number_type_fails() {
    let json_str = r#"{"field":123}"#;

    let result: Result<OrderBy, _> = serde_json::from_str(json_str);

    assert!(result.is_err());
}

// ===========================================================================
// AggregateFunction — 非法值
// ===========================================================================

/// AggregateFunction 非法值反序列化应失败。
#[test]
fn aggregate_function_invalid_value_fails() {
    let result: Result<AggregateFunction, _> = serde_json::from_str("\"median\"");

    assert!(result.is_err(), "\"median\" 不是合法聚合函数");
}

/// AggregateFunction 大写 "COUNT" 反序列化应失败。
#[test]
fn aggregate_function_uppercase_fails() {
    let result: Result<AggregateFunction, _> = serde_json::from_str("\"COUNT\"");

    assert!(result.is_err(), "rename_all=lowercase 不匹配大写");
}

/// AggregateFunction 从数字反序列化应失败。
#[test]
fn aggregate_function_from_number_fails() {
    let result: Result<AggregateFunction, _> = serde_json::from_str("0");

    assert!(result.is_err());
}

/// AggregateFunction 旧形式 "countdistinct"（无下划线）应失败。
#[test]
fn aggregate_function_no_underscore_fails() {
    let result: Result<AggregateFunction, _> = serde_json::from_str("\"countdistinct\"");

    assert!(
        result.is_err(),
        "CountDistinct 的 rename 是 \"count_distinct\"，无下划线形式应失败"
    );
}

// ===========================================================================
// AggregateField / AggregateSpec — 缺必需字段
// ===========================================================================

/// AggregateField 缺 function 字段应失败。
#[test]
fn aggregate_field_missing_function_fails() {
    let json_str = r#"{"field":"price"}"#;

    let result: Result<AggregateField, _> = serde_json::from_str(json_str);

    assert!(result.is_err(), "缺失 function 应失败");
}

/// AggregateField function 为非法值应失败。
#[test]
fn aggregate_field_invalid_function_fails() {
    let json_str = r#"{"function":"invalid_func"}"#;

    let result: Result<AggregateField, _> = serde_json::from_str(json_str);

    assert!(result.is_err());
}

/// AggregateSpec 缺 aggregates 字段应失败。
#[test]
fn aggregate_spec_missing_aggregates_fails() {
    let json_str = r#"{"group_by":["category"]}"#;

    let result: Result<AggregateSpec, _> = serde_json::from_str(json_str);

    assert!(result.is_err(), "缺失 aggregates 应失败");
}

/// AggregateSpec aggregates 为 null 应失败。
#[test]
fn aggregate_spec_aggregates_null_fails() {
    let json_str = r#"{"aggregates":null}"#;

    let result: Result<AggregateSpec, _> = serde_json::from_str(json_str);

    assert!(result.is_err(), "aggregates 为 null 应失败");
}

/// AggregateSpec aggregates 含非法 function 元素应失败。
#[test]
fn aggregate_spec_invalid_element_function_fails() {
    let json_str = r#"{"aggregates":[{"function":"bogus"}]}"#;

    let result: Result<AggregateSpec, _> = serde_json::from_str(json_str);

    assert!(result.is_err());
}

/// AggregateSpec aggregates 为字符串（类型不匹配）应失败。
#[test]
fn aggregate_spec_aggregates_string_type_fails() {
    let json_str = r#"{"aggregates":"not_an_array"}"#;

    let result: Result<AggregateSpec, _> = serde_json::from_str(json_str);

    assert!(result.is_err());
}
