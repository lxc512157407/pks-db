//! MCP tools_translate 模块覆盖率补充测试
//!
//! 目标：tools_translate.rs 当前 50.44% 覆盖率（170/343 行）
//! 策略：补充缺失的测试路径，特别是边界情况和错误处理
//!
//! 覆盖目标：
//! - translate_filters 函数的所有分支
//! - translate_filter_value 的边界情况
//! - parse_agg_func 的大小写变体
//! - parse_legacy_operation 的所有操作
//! - parse_select 的复杂场景

use crate::mcp::server::tools_translate::{
    parse_agg_func, parse_legacy_operation, parse_select, translate_filter_value, translate_filters,
};
use crate::protocol::AggregateFunction;
use serde_json::json;
use std::collections::HashMap;

// ============================================================================
// translate_filters 补充测试
// ============================================================================

/// 测试 translate_filters 空输入
#[test]
fn test_translate_filters_empty() {
    let filters = HashMap::new();
    let result = translate_filters(&filters);
    assert_eq!(result.len(), 0);
}

/// 测试 translate_filters 基本数学运算符
#[test]
fn test_translate_filters_basic_math() {
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({">": 18}));
    filters.insert("score".to_string(), json!({"<": 100}));

    let result = translate_filters(&filters);

    assert_eq!(result.get("age"), Some(&json!({"$gt": 18})));
    assert_eq!(result.get("score"), Some(&json!({"$lt": 100})));
}

/// 测试 translate_filters 混合格式
#[test]
fn test_translate_filters_mixed_formats() {
    let mut filters = HashMap::new();
    // 已有 $ 格式，应该保持不变
    filters.insert("status".to_string(), json!({"$eq": "active"}));
    // 数学运算符格式，应该翻译
    filters.insert("count".to_string(), json!({">": 0}));

    let result = translate_filters(&filters);

    assert_eq!(result.get("status"), Some(&json!({"$eq": "active"})));
    assert_eq!(result.get("count"), Some(&json!({"$gt": 0})));
}

/// 测试 translate_filters 嵌套逻辑运算符
#[test]
fn test_translate_filters_nested_logical() {
    let mut filters = HashMap::new();
    filters.insert(
        "condition".to_string(),
        json!({
            "$and": [
                {">": 10},
                {"<": 100}
            ]
        }),
    );

    let result = translate_filters(&filters);

    let expected = json!({
        "$and": [
            {"$gt": 10},
            {"$lt": 100}
        ]
    });

    assert_eq!(result.get("condition"), Some(&expected));
}

/// 测试 translate_filters 非对象值保持不变
#[test]
fn test_translate_filters_non_object_passthrough() {
    let mut filters = HashMap::new();
    filters.insert("simple_value".to_string(), json!(42));
    filters.insert("string_value".to_string(), json!("test"));
    filters.insert("bool_value".to_string(), json!(true));
    filters.insert("null_value".to_string(), json!(null));

    let result = translate_filters(&filters);

    assert_eq!(result.get("simple_value"), Some(&json!(42)));
    assert_eq!(result.get("string_value"), Some(&json!("test")));
    assert_eq!(result.get("bool_value"), Some(&json!(true)));
    assert_eq!(result.get("null_value"), Some(&json!(null)));
}

// ============================================================================
// translate_filter_value 边界补充测试
// ============================================================================

/// 测试 translate_filter_value 空对象
#[test]
fn test_translate_filter_value_empty_object() {
    let result = translate_filter_value(&json!({}), 0);
    assert_eq!(result, json!({}));
}

/// 测试 translate_filter_value $nor 逻辑运算符
#[test]
fn test_translate_filter_value_nor_operator() {
    let input = json!({
        "$nor": [
            {"=": 5},
            {">": 10}
        ]
    });
    let result = translate_filter_value(&input, 0);

    assert_eq!(
        result,
        json!({
            "$nor": [
                {"$eq": 5},
                {"$gt": 10}
            ]
        })
    );
}

/// 测试 translate_filter_value 嵌套 $not 包含数学运算符
#[test]
fn test_translate_filter_value_nested_not_with_math() {
    let input = json!({
        "$not": {
            "$and": [
                {">": 5},
                {"<": 10}
            ]
        }
    });
    let result = translate_filter_value(&input, 0);

    // $not 应该递归翻译其内容
    assert_eq!(
        result,
        json!({
            "$not": {
                "$and": [
                    {"$gt": 5},
                    {"$lt": 10}
                ]
            }
        })
    );
}

/// 测试 translate_filter_value 深层嵌套
#[test]
fn test_translate_filter_value_deep_nesting() {
    let input = json!({
        "$and": [
            {
                "$or": [
                    {">": 1},
                    {"<": 10}
                ]
            },
            {
                "$not": {
                    "=": 5
                }
            }
        ]
    });
    let result = translate_filter_value(&input, 0);

    let expected = json!({
        "$and": [
            {
                "$or": [
                    {"$gt": 1},
                    {"$lt": 10}
                ]
            },
            {
                "$not": {
                    "$eq": 5
                }
            }
        ]
    });

    assert_eq!(result, expected);
}

/// 测试 translate_filter_value 数组保持不变
#[test]
fn test_translate_filter_value_array_passthrough() {
    let input = json!([1, 2, 3, {"a": 5}]);
    let result = translate_filter_value(&input, 0);

    // 非对象数组应该保持不变
    assert_eq!(result, input);
}

/// 测试 translate_filter_value 数字类型边界
#[test]
fn test_translate_filter_value_numeric_boundaries() {
    // 测试大数字
    assert_eq!(
        translate_filter_value(&json!({">": 1000000}), 0),
        json!({"$gt": 1000000})
    );

    // 测试负数
    assert_eq!(
        translate_filter_value(&json!({"<": -100}), 0),
        json!({"$lt": -100})
    );

    // 测试浮点数
    assert_eq!(
        translate_filter_value(&json!({">=": std::f64::consts::PI}), 0),
        json!({"$gte": std::f64::consts::PI})
    );

    // 测试零
    assert_eq!(
        translate_filter_value(&json!({"=": 0}), 0),
        json!({"$eq": 0})
    );
}

/// 测试 translate_filter_value 特殊字符串
#[test]
fn test_translate_filter_value_special_strings() {
    // 空字符串
    assert_eq!(translate_filter_value(&json!(""), 0), json!(""));

    // 带引号的字符串
    assert_eq!(
        translate_filter_value(&json!("\"quoted\""), 0),
        json!("\"quoted\"")
    );

    // Unicode 字符串
    assert_eq!(
        translate_filter_value(&json!("你好世界"), 0),
        json!("你好世界")
    );
}

// ============================================================================
// parse_agg_func 大小写变体测试
// ============================================================================

/// 测试 parse_agg_func 大小写变体
#[test]
fn test_parse_agg_func_case_variants() {
    // COUNT 的各种大小写组合
    assert_eq!(parse_agg_func("count").unwrap(), AggregateFunction::Count);
    assert_eq!(parse_agg_func("COUNT").unwrap(), AggregateFunction::Count);
    assert_eq!(parse_agg_func("Count").unwrap(), AggregateFunction::Count);
    assert_eq!(parse_agg_func("CoUnT").unwrap(), AggregateFunction::Count);

    // COUNT_DISTINCT 变体
    assert_eq!(
        parse_agg_func("count_distinct").unwrap(),
        AggregateFunction::CountDistinct
    );
    assert_eq!(
        parse_agg_func("COUNT_DISTINCT").unwrap(),
        AggregateFunction::CountDistinct
    );

    // AVG 变体
    assert_eq!(parse_agg_func("avg").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("AVG").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("average").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("AVERAGE").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("mean").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("MEAN").unwrap(), AggregateFunction::Avg);

    // 其他函数
    assert_eq!(parse_agg_func("sum").unwrap(), AggregateFunction::Sum);
    assert_eq!(parse_agg_func("SUM").unwrap(), AggregateFunction::Sum);
    assert_eq!(parse_agg_func("max").unwrap(), AggregateFunction::Max);
    assert_eq!(parse_agg_func("MAX").unwrap(), AggregateFunction::Max);
    assert_eq!(parse_agg_func("min").unwrap(), AggregateFunction::Min);
    assert_eq!(parse_agg_func("MIN").unwrap(), AggregateFunction::Min);
}

/// 测试 parse_agg_func 未知函数应返回错误
#[test]
fn test_parse_agg_func_unknown_fallback() {
    assert!(parse_agg_func("unknown").is_err());
    assert!(parse_agg_func("custom").is_err());
    assert!(parse_agg_func("median").is_err());
}

/// 测试 parse_agg_func 空字符串应返回错误
#[test]
fn test_parse_agg_func_empty_string() {
    assert!(parse_agg_func("").is_err());
}

// ============================================================================
// parse_legacy_operation 补充测试
// ============================================================================

/// 测试 parse_legacy_operation 基本操作
#[test]
fn test_parse_legacy_basic_operations() {
    assert_eq!(
        parse_legacy_operation("select").unwrap(),
        crate::protocol::DsqpOperation::Select
    );
    assert_eq!(
        parse_legacy_operation("insert").unwrap(),
        crate::protocol::DsqpOperation::Insert
    );
    assert_eq!(
        parse_legacy_operation("update").unwrap(),
        crate::protocol::DsqpOperation::Update
    );
    assert_eq!(
        parse_legacy_operation("delete").unwrap(),
        crate::protocol::DsqpOperation::Delete
    );
}

/// 测试 parse_legacy_operation 混合大小写
#[test]
fn test_parse_legacy_case_variants() {
    assert_eq!(
        parse_legacy_operation("SELECT").unwrap(),
        crate::protocol::DsqpOperation::Select
    );
    assert_eq!(
        parse_legacy_operation("Select").unwrap(),
        crate::protocol::DsqpOperation::Select
    );
    assert_eq!(
        parse_legacy_operation("SeLeCt").unwrap(),
        crate::protocol::DsqpOperation::Select
    );
}

/// 测试 parse_legacy_operation 别名操作
#[test]
fn test_parse_legacy_alias_operations() {
    // vector_search 别名
    assert_eq!(
        parse_legacy_operation("vector_search").unwrap(),
        crate::protocol::DsqpOperation::VectorSearch
    );
    assert_eq!(
        parse_legacy_operation("vectorsearch").unwrap(),
        crate::protocol::DsqpOperation::VectorSearch
    );

    // text_search 别名
    assert_eq!(
        parse_legacy_operation("text_search").unwrap(),
        crate::protocol::DsqpOperation::TextSearch
    );
    assert_eq!(
        parse_legacy_operation("textsearch").unwrap(),
        crate::protocol::DsqpOperation::TextSearch
    );

    // hybrid_search 别名
    assert_eq!(
        parse_legacy_operation("hybrid_search").unwrap(),
        crate::protocol::DsqpOperation::HybridSearch
    );
    assert_eq!(
        parse_legacy_operation("hybridsearch").unwrap(),
        crate::protocol::DsqpOperation::HybridSearch
    );
}

/// 测试 parse_legacy_operation 所有 AgentMemory 操作
#[test]
fn test_parse_legacy_agent_memory_operations() {
    assert_eq!(
        parse_legacy_operation("remember").unwrap(),
        crate::protocol::DsqpOperation::Remember
    );
    assert_eq!(
        parse_legacy_operation("recall").unwrap(),
        crate::protocol::DsqpOperation::Recall
    );
    assert_eq!(
        parse_legacy_operation("forget").unwrap(),
        crate::protocol::DsqpOperation::Forget
    );
}

/// 测试 parse_legacy_operation 所有 Graph 操作
#[test]
fn test_parse_legacy_graph_operations() {
    assert_eq!(
        parse_legacy_operation("graph_add_edge").unwrap(),
        crate::protocol::DsqpOperation::GraphAddEdge
    );
    assert_eq!(
        parse_legacy_operation("graph_query_edge").unwrap(),
        crate::protocol::DsqpOperation::GraphQueryEdge
    );
    assert_eq!(
        parse_legacy_operation("graph_query_degree").unwrap(),
        crate::protocol::DsqpOperation::GraphQueryDegree
    );
    assert_eq!(
        parse_legacy_operation("graph_top_nodes").unwrap(),
        crate::protocol::DsqpOperation::GraphTopNodes
    );
}

/// 测试 parse_legacy_operation 所有知识图谱操作
#[test]
fn test_parse_legacy_kg_operations() {
    assert_eq!(
        parse_legacy_operation("kg_add_triple").unwrap(),
        crate::protocol::DsqpOperation::KgAddTriple
    );
    assert_eq!(
        parse_legacy_operation("kg_query").unwrap(),
        crate::protocol::DsqpOperation::KgQuery
    );
    assert_eq!(
        parse_legacy_operation("kg_path_query").unwrap(),
        crate::protocol::DsqpOperation::KgPathQuery
    );
    assert_eq!(
        parse_legacy_operation("kg_transitive_closure").unwrap(),
        crate::protocol::DsqpOperation::KgTransitiveClosure
    );
    assert_eq!(
        parse_legacy_operation("kg_forward_reason").unwrap(),
        crate::protocol::DsqpOperation::KgForwardReason
    );
    assert_eq!(
        parse_legacy_operation("kg_stats").unwrap(),
        crate::protocol::DsqpOperation::KgStats
    );
}

/// 测试 parse_legacy_operation 所有向量操作
#[test]
fn test_parse_legacy_vector_operations() {
    assert_eq!(
        parse_legacy_operation("vector_range_search").unwrap(),
        crate::protocol::DsqpOperation::VectorRangeSearch
    );
    assert_eq!(
        parse_legacy_operation("dedup_vector").unwrap(),
        crate::protocol::DsqpOperation::DedupVector
    );
    assert_eq!(
        parse_legacy_operation("batch_vector_search").unwrap(),
        crate::protocol::DsqpOperation::BatchVectorSearch
    );
    assert_eq!(
        parse_legacy_operation("vector_merge").unwrap(),
        crate::protocol::DsqpOperation::VectorMerge
    );
    assert_eq!(
        parse_legacy_operation("vector_compact").unwrap(),
        crate::protocol::DsqpOperation::VectorCompact
    );
    assert_eq!(
        parse_legacy_operation("diskann_search").unwrap(),
        crate::protocol::DsqpOperation::DiskAnnSearch
    );
}

/// 测试 parse_legacy_operation 所有事务操作
#[test]
fn test_parse_legacy_transaction_operations() {
    assert_eq!(
        parse_legacy_operation("begin").unwrap(),
        crate::protocol::DsqpOperation::Begin
    );
    assert_eq!(
        parse_legacy_operation("commit").unwrap(),
        crate::protocol::DsqpOperation::Commit
    );
    assert_eq!(
        parse_legacy_operation("rollback").unwrap(),
        crate::protocol::DsqpOperation::Rollback
    );
    assert_eq!(
        parse_legacy_operation("saga").unwrap(),
        crate::protocol::DsqpOperation::Saga
    );
    assert_eq!(
        parse_legacy_operation("pipeline").unwrap(),
        crate::protocol::DsqpOperation::Pipeline
    );
}

/// 测试 parse_legacy_operation 未知操作
#[test]
fn test_parse_legacy_unknown_operation() {
    assert!(parse_legacy_operation("unknown_op").is_err());
    assert!(parse_legacy_operation("invalid").is_err());
    assert!(parse_legacy_operation("").is_err());

    // 验证错误消息格式
    let result = parse_legacy_operation("foo");
    assert!(result.is_err());
    let error_msg = result.unwrap_err();
    assert!(error_msg.contains("unknown operation"));
    assert!(error_msg.contains("foo"));
}

/// 测试 parse_legacy_operation 所有 Columnar 操作
#[test]
fn test_parse_legacy_columnar_operations() {
    assert_eq!(
        parse_legacy_operation("columnar_create").unwrap(),
        crate::protocol::DsqpOperation::ColumnarCreate
    );
    assert_eq!(
        parse_legacy_operation("columnar_insert").unwrap(),
        crate::protocol::DsqpOperation::ColumnarInsert
    );
    assert_eq!(
        parse_legacy_operation("columnar_scan").unwrap(),
        crate::protocol::DsqpOperation::ColumnarScan
    );
    assert_eq!(
        parse_legacy_operation("columnar_aggregate").unwrap(),
        crate::protocol::DsqpOperation::ColumnarAggregate
    );
    assert_eq!(
        parse_legacy_operation("columnar_filter").unwrap(),
        crate::protocol::DsqpOperation::ColumnarFilter
    );
}

/// 测试 parse_legacy_operation 所有 GraphRAG 操作
#[test]
fn test_parse_legacy_graph_rag_operations() {
    assert_eq!(
        parse_legacy_operation("graph_rag_insert").unwrap(),
        crate::protocol::DsqpOperation::GraphRagInsert
    );
    assert_eq!(
        parse_legacy_operation("graph_rag_search").unwrap(),
        crate::protocol::DsqpOperation::GraphRagSearch
    );
    assert_eq!(
        parse_legacy_operation("graph_rag_communities").unwrap(),
        crate::protocol::DsqpOperation::GraphRagCommunities
    );
    assert_eq!(
        parse_legacy_operation("graph_rag_batch_search").unwrap(),
        crate::protocol::DsqpOperation::GraphRagBatchSearch
    );
}

/// 测试 parse_legacy_operation 所有 AltIndex 操作
#[test]
fn test_parse_legacy_alt_index_operations() {
    assert_eq!(
        parse_legacy_operation("alt_index_build").unwrap(),
        crate::protocol::DsqpOperation::AltIndexBuild
    );
    assert_eq!(
        parse_legacy_operation("alt_index_lookup").unwrap(),
        crate::protocol::DsqpOperation::AltIndexLookup
    );
    assert_eq!(
        parse_legacy_operation("alt_index_stats").unwrap(),
        crate::protocol::DsqpOperation::AltIndexStats
    );
}

/// 测试 parse_legacy_operation 所有 CAMAL 操作
#[test]
fn test_parse_legacy_camal_operations() {
    assert_eq!(
        parse_legacy_operation("camal_tune").unwrap(),
        crate::protocol::DsqpOperation::CamalTune
    );
    assert_eq!(
        parse_legacy_operation("camal_status").unwrap(),
        crate::protocol::DsqpOperation::CamalStatus
    );
}

/// 测试 parse_legacy_operation 所有 View 操作
#[test]
fn test_parse_legacy_view_operations() {
    assert_eq!(
        parse_legacy_operation("create_view").unwrap(),
        crate::protocol::DsqpOperation::CreateView
    );
    assert_eq!(
        parse_legacy_operation("drop_view").unwrap(),
        crate::protocol::DsqpOperation::DropView
    );
    assert_eq!(
        parse_legacy_operation("query_view").unwrap(),
        crate::protocol::DsqpOperation::QueryView
    );
}

// ============================================================================
// parse_select 复杂场景测试
// ============================================================================

/// 测试 parse_select 点号跨表语法
#[test]
fn test_parse_select_dot_notation() {
    let fields = vec![json!("user.name"), json!("user.age")];
    let result = parse_select(&fields, "main", None);

    // 点号语法应该解析为表分组
    assert!(result.contains_key("user"));
    let user_fields = result.get("user").unwrap();
    assert!(user_fields.contains(&"name".to_string()));
    assert!(user_fields.contains(&"age".to_string()));
}

/// 测试 parse_select 空字段列表
#[test]
fn test_parse_select_empty_fields() {
    let fields: Vec<serde_json::Value> = vec![];
    let result = parse_select(&fields, "main", None);

    assert_eq!(result.len(), 0);
}

/// 测试 parse_select 简单字段（无点号）
#[test]
fn test_parse_select_simple_fields() {
    let fields = vec![json!("name"), json!("age")];
    let result = parse_select(&fields, "main", None);

    // 简单字段应该归类到主表键下
    assert!(result.contains_key("main"));
    let main_fields = result.get("main").unwrap();
    assert!(main_fields.contains(&"name".to_string()));
    assert!(main_fields.contains(&"age".to_string()));
}

/// 测试 parse_select 混合点号和简单字段
#[test]
fn test_parse_select_mixed_fields() {
    let fields = vec![
        json!("user.name"),
        json!("age"),
        json!("order.amount"),
        json!("status"),
    ];
    let result = parse_select(&fields, "main", None);

    // 点号字段应该按表分组
    assert!(result.contains_key("user"));
    assert!(result.contains_key("order"));

    // 简单字段应该归类到主表键
    assert!(result.contains_key("main"));

    let main_fields = result.get("main").unwrap();
    assert!(main_fields.contains(&"age".to_string()));
    assert!(main_fields.contains(&"status".to_string()));
}

/// 测试 parse_select 多层级点号
#[test]
fn test_parse_select_multi_level_dot_notation() {
    let fields = vec![
        json!("user.profile.name"),
        json!("user.profile.age"),
        json!("order.items.product"),
    ];
    let result = parse_select(&fields, "main", None);

    // 多层级点号只在第一个点号处分割，剩余部分作为字段名
    assert!(result.contains_key("user"));
    let user_fields = result.get("user").unwrap();
    assert!(user_fields.contains(&"profile.name".to_string()));
    assert!(user_fields.contains(&"profile.age".to_string()));

    assert!(result.contains_key("order"));
    let order_fields = result.get("order").unwrap();
    assert!(order_fields.contains(&"items.product".to_string()));
}

/// 测试 parse_select 空字段
#[test]
fn test_parse_select_empty_field() {
    let fields = vec![json!("")];
    let result = parse_select(&fields, "main", None);

    // 空字段应该被忽略（因为 !s.is_empty() 条件）
    assert_eq!(result.len(), 0);
}

/// 测试 parse_select 字段重复
#[test]
fn test_parse_select_duplicate_fields() {
    let fields = vec![
        json!("name"),
        json!("name"),
        json!("user.name"),
        json!("user.name"),
    ];
    let result = parse_select(&fields, "main", None);

    // 重复字段会被保留（不会去重）
    let main_fields = result.get("main").unwrap();
    assert_eq!(
        main_fields.iter().filter(|x| x.as_str() == "name").count(),
        2
    );

    let user_fields = result.get("user").unwrap();
    assert_eq!(
        user_fields.iter().filter(|x| x.as_str() == "name").count(),
        2
    );
}

/// 测试 parse_select 特殊字符字段名
#[test]
fn test_parse_select_special_characters() {
    let fields = vec![
        json!("user.name_with_underscore"),
        json!("order.field-with-dash"),
        json!("data.field.with.dots"),
    ];
    let result = parse_select(&fields, "main", None);

    // 验证字段名保持原样（在第一个点号后）
    assert!(result.contains_key("user"));
    let user_fields = result.get("user").unwrap();
    assert!(user_fields.contains(&"name_with_underscore".to_string()));

    assert!(result.contains_key("order"));
    let order_fields = result.get("order").unwrap();
    assert!(order_fields.contains(&"field-with-dash".to_string()));

    assert!(result.contains_key("data"));
    let data_fields = result.get("data").unwrap();
    // "field.with.dots" 在第一个点号后变成 "field.with.dots"
    assert!(data_fields.contains(&"field.with.dots".to_string()));
}

/// 测试 parse_select Unicode 字段名
#[test]
fn test_parse_select_unicode_fields() {
    let fields = vec![json!("用户.姓名"), json!("order.商品"), json!("data.数据")];
    let result = parse_select(&fields, "main", None);

    // Unicode 字段名应该正常解析
    assert!(result.contains_key("用户"));
    assert!(result.contains_key("order"));
    assert!(result.contains_key("data"));
}
